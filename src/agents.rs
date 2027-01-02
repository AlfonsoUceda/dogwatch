//! Live sessions, read from `claude agents --json`. That command is the documented
//! interface; the state files behind it are not stable, so they are never read here.

use crate::app::Task;
use crate::tool::Tool;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::num::NonZero;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

/// How long Claude Code may take. Listing usually takes less than a second.
pub const LIST_TIMEOUT: Duration = Duration::from_secs(10);
const STOP_TIMEOUT: Duration = Duration::from_secs(30);
/// Starting can include starting Claude Code's background service.
pub const START_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Agent {
    /// Whose agent it is. Claude Code does not say, and the other tools fill it in.
    #[serde(skip)]
    pub tool: Tool,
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
    /// Why it failed, if its tool says so. Claude Code has logs for that.
    #[serde(skip)]
    pub problem: Option<String>,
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
        // The other tools have one process for all of their agents.
        let at_work = matches!(self.phase(), Phase::Working | Phase::NeedsInput);
        self.pid.is_some() || self.tool != Tool::Claude && at_work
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
    agents.iter_mut().for_each(find_project);
    crate::reply::attach_requests(&mut agents, began);
    Ok(agents)
}

pub fn find_project(agent: &mut Agent) {
    agent.project = project(Path::new(&agent.cwd)).to_string_lossy().into_owned();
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

/// Stops an agent that is to start again, and waits until its process is gone. `claude stop`
/// can return a moment earlier, and resuming a session that still runs starts a copy of it.
pub fn stop_to_resume(claude: &Path, id: &str) -> Result<()> {
    stop(claude, id)?;
    let deadline = Instant::now() + STOP_TIMEOUT;
    while list(claude)?.iter().any(|a| a.id.as_deref() == Some(id) && a.is_running()) {
        if Instant::now() >= deadline {
            bail!("the agent does not stop");
        }
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// The command that starts a background agent of Claude Code.
pub fn new_agent(claude: &Path, task: &Task) -> Command {
    let mut command = Command::new(claude);
    command.arg("--bg").current_dir(&task.dir);
    if let Some(settings) = crate::reply::settings() {
        command.args(["--settings", &settings]);
    }
    // After `--`, a prompt that starts with a dash is not read as an option.
    command.args(["--", &task.prompt]);
    command
}

/// Runs a command that starts a background agent. Returns the id of the agent.
pub fn start(command: &mut Command) -> Result<Option<String>> {
    let out = run(command, START_TIMEOUT)?;
    if !out.status.success() {
        let why = first_line(&out.stderr);
        // It asks about this in a terminal of its own only.
        if why.contains("not trusted") {
            bail!("Claude Code does not trust this folder yet. Run `claude` there once to allow it.");
        }
        bail!(why);
    }
    let said = String::from_utf8_lossy(&out.stdout);
    let id = said.lines().find_map(|l| l.strip_prefix("backgrounded · "));
    Ok(id.and_then(|l| l.split(' ').next()).map(Into::into))
}

/// This program, for Claude Code to start. Looked up once, when dogwatch starts: an update
/// can replace or remove the file while it runs.
pub fn program() -> Option<&'static Path> {
    static PROGRAM: OnceLock<Option<PathBuf>> = OnceLock::new();
    let find = || {
        let path = std::env::var_os("PATH").unwrap_or_default();
        Some(lasting(std::env::current_exe().ok()?, std::env::split_paths(&path)))
    };
    PROGRAM.get_or_init(find).as_deref()
}

/// The name that `program` has in one of the folders of the `PATH`, if any. Package managers
/// keep a link there that outlives the version it points to.
fn lasting(program: PathBuf, folders: impl Iterator<Item = PathBuf>) -> PathBuf {
    let (Some(name), Ok(real)) = (program.file_name(), program.canonicalize()) else { return program };
    let mut named = folders.filter(|f| f.is_absolute()).map(|f| f.join(name));
    named.find(|p| p.canonicalize().is_ok_and(|p| p == real)).unwrap_or(program)
}

/// What an agent printed lately, as it would look in a terminal.
pub fn logs(claude: &Path, id: &str) -> Result<String> {
    let out = run(Command::new(claude).args(["logs", id]), LIST_TIMEOUT)?;
    if !out.status.success() {
        bail!("{}", first_line(&out.stderr));
    }
    Ok(rendered(&out.stdout))
}

/// The output can move the cursor around, so that leaving out the codes would garble it.
fn rendered(output: &[u8]) -> String {
    const ROWS: NonZero<u16> = NonZero::new(2000).unwrap();
    const COLUMNS: NonZero<u16> = NonZero::new(200).unwrap();
    let mut screen = vt100::Parser::new(ROWS, COLUMNS, 0);
    for line in output.split_inclusive(|b| *b == b'\n') {
        screen.process(line);
        if line.ends_with(b"\n") {
            screen.process(b"\r");
        }
    }
    let text = screen.screen().contents();
    // Claude Code keeps its input at the bottom of the terminal, below rows that are still empty.
    let mut blank = 0;
    let lines = text.lines().filter(|line| {
        blank = if line.trim().is_empty() { blank + 1 } else { 0 };
        blank < 3
    });
    let text = lines.collect::<Vec<_>>().join("\n");
    text.trim_matches('\n').trim_end().to_string()
}

/// Runs a command to its end, or stops it when it takes too long: a Claude Code that hangs
/// must not freeze the interface.
pub fn run(command: &mut Command, timeout: Duration) -> Result<Output> {
    run_with(command, "", timeout)
}

/// Like `run`, for a command that reads a few lines of input.
pub fn run_with(command: &mut Command, input: &str, timeout: Duration) -> Result<Output> {
    let deadline = Instant::now() + timeout;
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // Closing the terminal would end it too, between stopping an agent and starting it again.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    let mut child = loop {
        match command.spawn() {
            // The program is being written, as in an update or a test. That takes a moment.
            Err(e) if e.kind() == ErrorKind::ExecutableFileBusy && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5));
            }
            child => break child?,
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        // A command that ends without reading it says why in its own output.
        let _ = stdin.write_all(input.as_bytes());
    }
    let stdout = read(child.stdout.take());
    let stderr = read(child.stderr.take());
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("it did not answer within {} seconds", timeout.as_secs());
        }
        thread::sleep(Duration::from_millis(5));
    };
    Ok(Output { status, stdout: stdout.finish(), stderr: stderr.finish() })
}

/// Output that is collected while the command runs.
struct Pipe {
    text: Arc<Mutex<Vec<u8>>>,
    ended: mpsc::Receiver<()>,
}

impl Pipe {
    /// The output of a command that ended. A service that it left running can hold the pipe
    /// open for hours, so this does not wait for the end of the pipe for long.
    fn finish(self) -> Vec<u8> {
        let _ = self.ended.recv_timeout(Duration::from_millis(500));
        self.text.lock().map(|mut text| std::mem::take(&mut *text)).unwrap_or_default()
    }
}

fn read(pipe: Option<impl Read + Send + 'static>) -> Pipe {
    let (send, ended) = mpsc::channel();
    let text = Arc::new(Mutex::new(Vec::new()));
    let all = text.clone();
    thread::spawn(move || {
        let mut part = [0; 8192];
        if let Some(mut pipe) = pipe {
            while let Ok(n @ 1..) = pipe.read(&mut part) {
                if let Ok(mut all) = all.lock() {
                    all.extend_from_slice(&part[..n]);
                }
            }
        }
        let _ = send.send(());
    });
    Pipe { text, ended }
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

    #[cfg(unix)]
    #[test]
    fn does_not_wait_for_a_service_that_was_left_running() {
        let began = Instant::now();
        let script = "sleep 30 & echo 'backgrounded · 7c5dcf5d · fix-it'";
        let id = start(Command::new("sh").args(["-c", script])).unwrap();
        assert_eq!(id.as_deref(), Some("7c5dcf5d"));
        assert!(began.elapsed() < Duration::from_secs(15));
        let e = start(Command::new("sh").args(["-c", "echo 'Workspace not trusted' >&2; exit 1"]));
        assert!(e.unwrap_err().to_string().contains("Run `claude` there once"));
    }

    #[test]
    fn a_program_goes_by_the_name_that_outlives_an_update() {
        let tmp = tempfile::tempdir().unwrap();
        let (version, bin) = (tmp.path().join("Cellar/1.0"), tmp.path().join("bin"));
        let program = version.join("dogwatch");
        for folder in [&version, &bin] {
            fs::create_dir_all(folder).unwrap();
        }
        fs::write(&program, "").unwrap();
        let find = || lasting(program.clone(), ["other".into(), bin.clone()].into_iter());
        assert_eq!(find(), program);
        // Another dogwatch does not count.
        fs::write(bin.join("dogwatch"), "").unwrap();
        assert_eq!(find(), program);
        fs::remove_file(bin.join("dogwatch")).unwrap();
        std::os::unix::fs::symlink(&program, bin.join("dogwatch")).unwrap();
        assert_eq!(find(), bin.join("dogwatch"));
    }

    #[test]
    fn logs_look_as_in_a_terminal() {
        assert_eq!(rendered(b"one\ntwo\n"), "one\ntwo");
        assert_eq!(rendered(b"\x1b[1mrun\x1b[2Ctests\x1b[0m\r\nold\r\x1b[2Knew\r\n\n"), "run  tests\nnew");
        assert_eq!(rendered(b"failed\x1b[20B\r> \x1b[2B\rfooter"), "failed\n\n\n> \n\nfooter");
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
