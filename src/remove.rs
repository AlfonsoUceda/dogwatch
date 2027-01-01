//! Removes an agent that has finished from Claude Code's list, with the git worktree that Claude
//! Code made for it. The conversation stays.
//!
//! `claude rm` refuses when that loses work, and says why. It has no option to lose uncommitted
//! changes, so once you agreed to that, they are undone here and Claude Code removes the rest.

use crate::agents::{self, Agent, Phase};
use crate::changes;
use crate::transcript::clean;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// A worktree can have many files to delete.
const PATIENCE: Duration = Duration::from_secs(60);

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
    pub files: Vec<String>,
    /// The commits that no other branch has, each with its title.
    pub commits: Vec<String>,
}

impl Loss {
    #[cfg(test)]
    pub fn sample(files: Vec<String>, commits: Vec<String>) -> Loss {
        Loss { folder: PathBuf::new(), head: String::new(), status: Vec::new(), files, commits }
    }

    pub fn describe(&self) -> String {
        let count = |n: usize, one: &str, more: &str| match n {
            0 => None,
            1 => Some(format!("1 {one}")),
            n => Some(format!("{n} {more}")),
        };
        let files = count(self.files.len(), "file that is not committed", "files that are not committed");
        let commits = count(self.commits.len(), "commit that is not pushed", "commits that are not pushed");
        let parts: Vec<String> = files.into_iter().chain(commits).collect();
        if parts.is_empty() { "commits that are not pushed".into() } else { parts.join(" and ") }
    }
}

pub fn has_finished(agent: &Agent) -> bool {
    matches!(agent.phase(), Phase::Failed | Phase::Done | Phase::Stopped)
}

/// Removes an agent, unless that loses work.
pub fn remove(claude: &Path, id: &str) -> Result<Removed> {
    check(claude, id, None)?;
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
fn check(claude: &Path, id: &str, folder: Option<&Path>) -> Result<()> {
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
    Ok(())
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
    if !why.contains("has uncommitted changes") && unpushed(why).is_none() {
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
    let status = changes::git(folder, &["status", "--porcelain=v1", "-z", "--untracked-files=all"])?;
    // Git lists every new file, and ends only other repositories with a slash.
    if status.split(|b| *b == 0).any(|e| e.starts_with(b"?? ") && e.ends_with(b"/")) {
        bail!("there is another git repository in its folder. Move it away first.");
    }
    let files = changes::uncommitted(&status);
    let mut log = vec!["log".to_string(), "--format=%h %s".into(), "HEAD".into(), "--not".into()];
    // Its own branch goes with the worktree.
    let branch = changes::text(folder, &["symbolic-ref", "--quiet", "--short", "HEAD"]);
    log.extend(branch.map(|b| format!("--exclude={b}")));
    log.extend(["--branches", "--remotes", "--tags"].map(String::from));
    let log: Vec<&str> = log.iter().map(String::as_str).collect();
    let commits = String::from_utf8_lossy(&changes::git(folder, &log)?).lines().map(clean).collect();
    Ok(Loss { folder: folder.into(), head, status, files, commits })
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
