//! Live sessions, read from `claude agents --json`. That command is the documented
//! interface; the state files behind it are not stable, so they are never read here.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// How long Claude Code may take. Listing usually takes less than a second.
pub const LIST_TIMEOUT: Duration = Duration::from_secs(10);
const STOP_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Agent {
    /// Present for background sessions only; what `claude attach|logs|stop` take.
    pub id: Option<String>,
    pub session_id: Option<String>,
    pub name: Option<String>,
    pub cwd: String,
    pub kind: String,
    pub state: Option<String>,
    pub status: Option<String>,
    pub waiting_for: Option<String>,
    pub started_at: i64,
    pub pid: Option<u32>,
    /// Main folder of the repository that `cwd` is in, or `cwd` itself outside of one.
    /// Filled in by `list`, because Claude Code does not report it.
    #[serde(skip)]
    pub project: String,
    /// What it asks, when it can be answered from here. Filled in by `list` too.
    #[serde(skip)]
    pub request: Option<crate::reply::Request>,
}

/// Ordered by how much the session wants your attention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Phase {
    NeedsInput,
    Working,
    Idle,
    Failed,
    Done,
    Stopped,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Phase::NeedsInput => "needs input",
            Phase::Working => "working",
            Phase::Idle => "idle",
            Phase::Failed => "failed",
            Phase::Done => "done",
            Phase::Stopped => "stopped",
        }
    }
}

impl Agent {
    pub fn phase(&self) -> Phase {
        match (self.state.as_deref(), self.status.as_deref()) {
            (Some("failed"), _) => Phase::Failed,
            (Some("stopped"), _) => Phase::Stopped,
            (Some("blocked"), _) | (_, Some("waiting")) => Phase::NeedsInput,
            (_, Some("busy")) => Phase::Working,
            (Some("done"), _) => Phase::Done,
            (_, Some("idle")) => Phase::Idle,
            (Some("working"), _) => Phase::Working,
            _ => Phase::Idle,
        }
    }

    /// Stable identity: the conversation when known, so that it survives moving to the background.
    pub fn key(&self) -> String {
        let known = self.session_id.clone().or_else(|| self.id.clone());
        known.unwrap_or_else(|| format!("pid-{}", self.pid.unwrap_or(0)))
    }

    /// Whether some process currently has this conversation open.
    pub fn is_running(&self) -> bool {
        self.pid.is_some()
    }
}

pub fn parse(json: &[u8]) -> Result<Vec<Agent>> {
    let mut agents: Vec<Agent> =
        serde_json::from_slice(json).context("unexpected output from `claude agents --json`")?;
    for a in &mut agents {
        // Claude Code calls a session that was opened again by its id. Its title says more.
        a.name.take_if(|name| Some(&*name) == a.id.as_ref());
    }
    agents.sort_by_key(|a| (a.phase(), std::cmp::Reverse(a.started_at)));
    Ok(agents)
}

pub fn list(claude: &Path) -> Result<Vec<Agent>> {
    let began = std::time::SystemTime::now();
    let out = run(Command::new(claude).args(["agents", "--json", "--all"]), LIST_TIMEOUT)
        .with_context(|| format!("could not run {}", claude.display()))?;
    if !out.status.success() {
        bail!("`claude agents` failed: {}", first_line(&out.stderr));
    }
    let mut agents = parse(&out.stdout)?;
    // Claude Code also lists the agent that `ask.rs` runs, which is not one of the user's.
    if let Some(own) = crate::index::default_folder() {
        let own = own.canonicalize().unwrap_or(own);
        agents.retain(|a| Path::new(&a.cwd) != own);
    }
    for a in &mut agents {
        a.project = project(Path::new(&a.cwd)).to_string_lossy().into_owned();
    }
    crate::reply::attach_requests(&mut agents, began);
    Ok(agents)
}

/// The project a folder belongs to. All worktrees of a repository are one project. Reads the
/// files that git keeps for this instead of running git, as it happens on every refresh.
fn project(cwd: &Path) -> PathBuf {
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    // The folder of a finished agent can be gone, and its repository still be there.
    let Some(top) = cwd.ancestors().find(|dir| dir.join(".git").exists()) else { return real(cwd) };
    main_checkout(top).unwrap_or_else(|| real(top))
}

/// For a linked worktree, the folder of the repository that it belongs to.
fn main_checkout(top: &Path) -> Option<PathBuf> {
    // `.git` is a folder in a main checkout, and a file in a worktree or a submodule.
    let file = fs::read_to_string(top.join(".git")).ok()?;
    let git_dir = top.join(file.strip_prefix("gitdir:")?.trim());
    // Only worktrees have this file. A submodule is a project of its own.
    let common = fs::read_to_string(git_dir.join("commondir")).ok()?;
    let common = git_dir.join(common.trim()).canonicalize().ok()?;
    let hidden = common.file_name()?.to_string_lossy().starts_with('.');
    // A bare repository can have worktrees too, and no checkout around it.
    if hidden { common.parent().map(Path::to_path_buf) } else { Some(common) }
}

pub fn stop(claude: &Path, id: &str) -> Result<()> {
    let out = run(Command::new(claude).args(["stop", id]), STOP_TIMEOUT)?;
    if !out.status.success() {
        bail!("could not stop {id}: {}", first_line(&out.stderr));
    }
    Ok(())
}

/// Runs a command to its end, or stops it when it takes too long: a Claude Code that hangs
/// must not freeze the interface.
pub fn run(command: &mut Command, timeout: Duration) -> Result<Output> {
    run_with(command, "", timeout)
}

/// Like `run`, for a command that reads a few lines of input.
pub fn run_with(command: &mut Command, input: &str, timeout: Duration) -> Result<Output> {
    let deadline = Instant::now() + timeout;
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        // A command that ends without reading it says why in its own output.
        let _ = stdin.write_all(input.as_bytes());
    }
    let stdout = read(child.stdout.take());
    let stderr = read(child.stderr.take());
    let left = || deadline.saturating_duration_since(Instant::now());
    if let (Ok(stdout), Ok(stderr)) = (stdout.recv_timeout(left()), stderr.recv_timeout(left())) {
        // Both ends are closed, so it is ending, unless it closed them itself.
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(Output { status, stdout, stderr });
            }
            if left().is_zero() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    bail!("it did not answer within {} seconds", timeout.as_secs())
}

fn read(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<Vec<u8>> {
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut out);
        }
        let _ = send.send(out);
    });
    receive
}

pub fn first_line(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let line = text.lines().find(|l| !l.trim().is_empty());
    line.unwrap_or("no error message").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_by_attention_and_tolerates_unknown_fields() {
        let json = br#"[
          {"cwd":"/a","kind":"background","startedAt":1,"id":"d1","state":"done"},
          {"cwd":"/b","kind":"interactive","startedAt":2,"pid":9,"status":"busy","new":{"x":1}},
          {"cwd":"/c","kind":"background","startedAt":3,"id":"w1","state":"working","pid":7,
           "status":"waiting","waitingFor":"permission prompt"},
          {"cwd":"/d","kind":"background","startedAt":4,"id":"x1","state":"brand-new-state"}
        ]"#;
        let agents = parse(json).unwrap();
        let phases: Vec<_> = agents.iter().map(Agent::phase).collect();
        assert_eq!(phases, [Phase::NeedsInput, Phase::Working, Phase::Idle, Phase::Done]);
        assert_eq!(agents[0].waiting_for.as_deref(), Some("permission prompt"));
    }

    #[test]
    fn replied_to_session_counts_as_working() {
        let a = Agent { state: Some("done".into()), status: Some("busy".into()), ..Default::default() };
        assert_eq!(a.phase(), Phase::Working);
    }

    #[test]
    fn a_name_that_is_only_the_id_is_no_name() {
        let json = br#"[{"id":"0b194811","name":"0b194811"},{"id":"1","name":"Fix it"}]"#;
        let agents = parse(json).unwrap();
        let names: Vec<_> = agents.iter().map(|a| a.name.as_deref()).collect();
        assert_eq!(names, [None, Some("Fix it")]);
    }

    #[cfg(unix)]
    #[test]
    fn gives_up_on_a_command_that_hangs() {
        let began = Instant::now();
        let e = run(Command::new("sleep").arg("60"), Duration::from_millis(100)).unwrap_err();
        assert!(e.to_string().contains("did not answer") && began.elapsed() < Duration::from_secs(20));
        let out = run(Command::new("sh").args(["-c", "echo hi; exit 3"]), LIST_TIMEOUT).unwrap();
        assert_eq!((out.status.code(), out.stdout.as_slice()), (Some(3), b"hi\n".as_slice()));
    }

    #[test]
    fn worktrees_and_subfolders_belong_to_their_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let shop = root.join("shop");
        fs::create_dir_all(shop.join("src/api")).unwrap();
        fs::create_dir_all(root.join("notes")).unwrap();
        let git = |args: &[&str]| {
            let who = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
            let out = Command::new("git").args(who).args(args).current_dir(&shop).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        };
        git(&["init", "-q"]);
        git(&["commit", "-q", "--allow-empty", "-m", "x"]);
        git(&["worktree", "add", "-q", ".claude/worktrees/a"]);
        git(&["worktree", "add", "-q", "../elsewhere"]);
        for dir in ["shop", "shop/src/api", "shop/.claude/worktrees/a", "elsewhere", "shop/deleted/b"] {
            assert_eq!(project(&root.join(dir)), shop, "{dir}");
        }
        assert_eq!(project(&root.join("notes")), root.join("notes"));

        let submodule = shop.join("vendor/lib");
        fs::create_dir_all(&submodule).unwrap();
        fs::write(submodule.join(".git"), "gitdir: ../../.git/modules/lib\n").unwrap();
        assert_eq!(project(&submodule), submodule);
    }

    #[test]
    fn rejects_non_json() {
        assert!(parse(b"Please log in").is_err());
    }
}
