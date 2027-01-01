//! Removes an agent that has finished from Claude Code's list, with the git worktree that Claude
//! Code made for it. The conversation stays.
//!
//! `claude rm` refuses when that loses work, and says why. It has no option to lose uncommitted
//! changes, so once you agreed to that, they are undone here and Claude Code removes the rest.
//! It deletes files that git ignores without a word, so those are looked for before asking it.

use crate::agents::{self, Agent, Phase};
use crate::changes;
use crate::transcript::{self, clean};
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// A worktree can have many files to delete.
const PATIENCE: Duration = Duration::from_secs(60);
/// What Claude Code says about a worktree with such changes.
const UNCOMMITTED: &str = "has uncommitted changes";

#[derive(Debug, PartialEq)]
pub enum Removed {
    Gone,
    /// Nothing was removed yet, because this would be lost.
    Loses(Loss),
}

/// Work that is nowhere but in the worktree of an agent.
#[derive(Debug, Clone, PartialEq)]
pub struct Loss {
    folder: PathBuf,
    head: String,
    /// What git says about the files. Anything else there was not agreed to.
    status: Vec<u8>,
    /// What these files held. Work that was added to them later was not agreed to either.
    contents: u64,
    pub files: Vec<String>,
    /// What git ignores and no tool makes again, such as `.env`.
    pub ignored: Vec<String>,
    /// The commits that no other branch has, each with its title.
    pub commits: Vec<String>,
}

impl Loss {
    #[cfg(test)]
    pub fn sample(files: Vec<String>, ignored: Vec<String>, commits: Vec<String>) -> Loss {
        let (folder, head, status) = Default::default();
        Loss { folder, head, status, contents: 0, files, ignored, commits }
    }

    pub fn describe(&self) -> String {
        let count = |n: usize, one: &str, more: &str| match n {
            0 => None,
            1 => Some(format!("1 {one}")),
            n => Some(format!("{n} {more}")),
        };
        let files = count(self.files.len(), "file that is not committed", "files that are not committed");
        let ignored = count(self.ignored.len(), "file that git ignores", "files that git ignores");
        let commits = count(self.commits.len(), "commit that is not pushed", "commits that are not pushed");
        let parts: Vec<String> = [files, ignored, commits].into_iter().flatten().collect();
        match parts.split_last() {
            None => "commits that are not pushed".into(),
            Some((last, [])) => last.clone(),
            Some((last, others)) => format!("{} and {last}", others.join(", ")),
        }
    }
}

pub fn has_finished(agent: &Agent) -> bool {
    matches!(agent.phase(), Phase::Failed | Phase::Done | Phase::Stopped)
}

/// Removes an agent, unless that loses work. The worktree of another agent is left to Claude Code,
/// which keeps it, and refuses while that agent runs.
pub fn remove(claude: &Path, id: &str, transcript: Option<&Path>) -> Result<Removed> {
    let agent = check(claude, id, None)?;
    let worktree = match transcript.filter(|t| t.is_file()) {
        Some(transcript) => transcript::worktree(transcript),
        None => Some(PathBuf::from(&agent.cwd)),
    };
    let worktree = worktree.and_then(|w| w.canonicalize().ok()).filter(|w| changes::is_own_worktree(w));
    // The list does not always have the worktree of a stopped agent.
    if worktree.is_none()
        && !transcript.is_some_and(Path::is_file)
        && changes::has_worktrees(Path::new(&agent.cwd))
    {
        bail!(
            "its conversation was not found, so files that git ignores could be lost unseen. \
             Look in its worktree, then run `claude rm {id}`."
        );
    }
    if let Some(worktree) = worktree
        && !changes::ignored(&worktree)?.is_empty()
    {
        return look(&worktree).map(Removed::Loses);
    }
    match run(claude, id, None)? {
        None => Ok(Removed::Gone),
        Some(why) => match loss(&why)? {
            Some(loss) => Ok(Removed::Loses(loss)),
            None => bail!(reason(&why)),
        },
    }
}

/// Removes an agent and the work that you agreed to lose, but nothing else.
pub fn discard(claude: &Path, id: &str, agreed: &Loss) -> Result<Removed> {
    check(claude, id, Some(&agreed.folder))?;
    if look(&agreed.folder)? != *agreed {
        bail!("its changes are no longer the same. Press x to look again.");
    }
    if !agreed.status.is_empty() {
        // It can refuse for another reason, and then nothing should be lost.
        match run(claude, id, None)? {
            None => return Ok(Removed::Gone),
            Some(why) if !why.contains(UNCOMMITTED) => bail!(reason(&why)),
            Some(_) => {}
        }
        changes::git(&agreed.folder, &["reset", "--quiet", "--hard"])?;
        changes::git(&agreed.folder, &["clean", "--quiet", "-d", "--force"])?;
    }
    let Some(why) = run(claude, id, None)? else { return Ok(Removed::Gone) };
    // Claude Code gives a value that is only good for the commit it saw.
    let value = unpushed(&why).filter(|v| v.split('@').next() == Some(&agreed.head));
    let Some(value) = value else { bail!(reason(&why)) };
    match run(claude, id, Some(value))? {
        None => Ok(Removed::Gone),
        Some(why) => bail!(reason(&why)),
    }
}

/// Claude Code removes agents that are working too, and the list on screen can be seconds old.
fn check(claude: &Path, id: &str, folder: Option<&Path>) -> Result<Agent> {
    let agents = agents::list(claude)?;
    let agent = agents.iter().find(|a| a.id.as_deref() == Some(id)).context("it is no longer there.")?;
    if !has_finished(agent) {
        bail!("it is working again.");
    }
    let within = |a: &Agent| {
        let cwd = Path::new(&a.cwd);
        folder.is_some_and(|f| cwd.canonicalize().unwrap_or_else(|_| cwd.into()).starts_with(f))
    };
    if agents.iter().any(|a| a.id.as_deref() != Some(id) && within(a)) {
        bail!("another agent is in its folder.");
    }
    Ok(agent.clone())
}

/// Returns what Claude Code says when it refuses.
fn run(claude: &Path, id: &str, unpushed: Option<&str>) -> Result<Option<String>> {
    let mut command = Command::new(claude);
    command.args(["rm", id]);
    if let Some(value) = unpushed {
        command.args(["--discard-unpushed", value]);
    }
    let out = agents::run(&mut command, PATIENCE)?;
    let said = [out.stdout, out.stderr].concat();
    Ok((!out.status.success()).then(|| String::from_utf8_lossy(&said).into_owned()))
}

/// The work that Claude Code refused to delete. `None` if it refused for something else.
fn loss(why: &str) -> Result<Option<Loss>> {
    if !why.contains(UNCOMMITTED) && unpushed(why).is_none() {
        return Ok(None);
    }
    // The folder of a stopped agent in `claude agents` is not always its worktree.
    let folder = why.split_once('“').and_then(|(_, rest)| rest.split_once('”'));
    let Some((folder, _)) = folder else { return Ok(None) };
    let folder = Path::new(folder).canonicalize()?;
    if !changes::is_own_worktree(&folder) {
        return Ok(None);
    }
    look(&folder).map(Some)
}

fn look(folder: &Path) -> Result<Loss> {
    let head = changes::text(folder, &["rev-parse", "--verify", "HEAD"]).context("it has no commits")?;
    let status = |format| {
        changes::git(folder, &["status", format, "-z", "--untracked-files=all", "--ignore-submodules=none"])
    };
    // Only this format tells submodules apart. What is in them cannot be undone from here.
    if status("--porcelain=v2")?.split(|b| *b == 0).any(|e| e.get(5) == Some(&b'S') && e[1] == b' ') {
        bail!("there are changes in a git submodule. Commit or undo them first.");
    }
    let status = status("--porcelain=v1")?;
    // Git lists every new file, and ends only other repositories with a slash.
    if status.split(|b| *b == 0).any(|e| e.starts_with(b"?? ") && e.ends_with(b"/")) {
        bail!("there is another git repository in its folder. Move it away first.");
    }
    let mut paths: Vec<PathBuf> = changes::uncommitted(&status).into_iter().map(|(_, path)| path).collect();
    let ignored = changes::ignored(folder)?;
    let names = |paths: &[PathBuf]| paths.iter().map(|p| clean(&p.to_string_lossy())).collect();
    let (files, ignored_names) = (names(&paths), names(&ignored));
    paths.extend(ignored);
    let contents = changes::fingerprint(folder, &paths);
    let mut log = vec!["log".to_string(), "--format=%h %s".into(), "HEAD".into(), "--not".into()];
    // Its own branch goes with the worktree.
    let branch = changes::text(folder, &["symbolic-ref", "--quiet", "--short", "HEAD"]);
    log.extend(branch.map(|b| format!("--exclude={b}")));
    log.extend(["--branches", "--remotes", "--tags"].map(String::from));
    let log: Vec<&str> = log.iter().map(String::as_str).collect();
    let commits = String::from_utf8_lossy(&changes::git(folder, &log)?).lines().map(clean).collect();
    Ok(Loss { folder: folder.into(), head, status, contents, files, ignored: ignored_names, commits })
}

/// The value with which Claude Code deletes commits that are not pushed.
fn unpushed(why: &str) -> Option<&str> {
    let value = why.split_once("--discard-unpushed ")?.1.split_whitespace().next()?;
    let hex = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_hexdigit());
    value.split_once('@').filter(|(commit, folder)| hex(commit) && hex(folder)).map(|_| value)
}

/// Claude Code first says that it kept the agent, and then why.
fn reason(why: &str) -> String {
    let mut lines = why.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next().unwrap_or("Claude Code does not say why.");
    clean(lines.next().unwrap_or(first))
}

#[cfg(all(test, unix))]
#[path = "remove_tests.rs"]
mod tests;
