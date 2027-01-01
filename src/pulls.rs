//! The pull request of each agent, read with the user's own `gh`. Without `gh`, or when it is
//! not signed in, there is simply none to show.

use crate::agents::Agent;
use crate::changes::{self, Target};
use crate::transcript;
use anyhow::{Result, bail};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const FIELDS: &str = "number,url,title,state,isDraft,closedAt,statusCheckRollup";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Draft,
    Open,
    Merged,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checks {
    None,
    Running,
    Failed,
    Passed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pull {
    pub number: u64,
    pub url: String,
    pub title: String,
    pub stage: Stage,
    pub checks: Checks,
}

impl Pull {
    pub fn label(&self) -> String {
        format!("#{} {}", self.number, self.status())
    }

    /// Whether its checks failed, and that still matters.
    pub fn needs_fix(&self) -> bool {
        matches!(self.stage, Stage::Draft | Stage::Open) && self.checks == Checks::Failed
    }

    pub fn status(&self) -> String {
        let stage = match self.stage {
            Stage::Draft => "draft",
            Stage::Open => "open",
            Stage::Merged => return "merged".into(),
            Stage::Closed => return "closed".into(),
        };
        let checks = match self.checks {
            Checks::None => "",
            Checks::Running => " · checks running",
            Checks::Failed => " · checks failed",
            Checks::Passed => " · checks passed",
        };
        format!("{stage}{checks}")
    }
}

/// The agent whose pull request to look for.
#[derive(Debug, Clone)]
pub struct Wanted {
    pub target: Target,
    pub started_at: i64,
}

impl Wanted {
    pub fn new(agent: &Agent, transcript: Option<PathBuf>) -> Wanted {
        let target = Target { key: agent.key(), cwd: agent.cwd.clone(), transcript };
        Wanted { target, started_at: agent.started_at }
    }
}

/// What is known about one agent.
#[derive(Default)]
struct Known {
    /// When to ask again; `None` for right away.
    due: Option<Instant>,
    /// Size of the transcript when it was last searched for `link`.
    size: u64,
    /// Up to where it was searched.
    searched: u64,
    link: Option<String>,
    pull: Option<Pull>,
}

pub struct Watcher {
    gh: PathBuf,
    known: HashMap<String, Known>,
}

/// `gh` is not installed.
#[derive(Debug, PartialEq)]
pub struct Missing;

impl Watcher {
    pub fn new(gh: PathBuf) -> Watcher {
        Watcher { gh, known: HashMap::new() }
    }

    pub fn forget_all_but(&mut self, wanted: &[Wanted]) {
        let keys: HashSet<&str> = wanted.iter().map(|w| w.target.key.as_str()).collect();
        self.known.retain(|key, _| keys.contains(key.as_str()));
    }

    pub fn pulls(&self) -> HashMap<String, Pull> {
        let found = self.known.iter().filter_map(|(key, k)| Some((key.clone(), k.pull.clone()?)));
        found.collect()
    }

    /// Asks GitHub about one agent if it is time to. Returns whether the answer is a new one.
    pub fn check(&mut self, wanted: &Wanted) -> Result<bool, Missing> {
        let known = self.known.entry(wanted.target.key.clone()).or_default();
        if let Some(path) = &wanted.target.transcript {
            let size = path.metadata().map_or(0, |m| m.len());
            if size != known.size {
                if size < known.size {
                    // It was written anew.
                    (known.searched, known.link, known.due) = (0, None, None);
                }
                known.size = size;
                // A long conversation takes a while to read, so each part is read only once.
                let link = transcript::last_pull_request(path, &mut known.searched);
                if link.is_some() && link != known.link {
                    (known.link, known.due) = (link, None);
                }
            }
        }
        if known.due.is_some_and(|due| Instant::now() < due) {
            return Ok(false);
        }
        let answer = match &known.link {
            Some(url) => ask(&self.gh, None, Some(url)),
            None => match changes::own_branch(&wanted.target) {
                // Names of branches get used again. What ended before the agent started is not its own.
                Some(top) => ask(&self.gh, Some(top), None).map(|found| {
                    found.filter(|(_, closed)| closed.is_none_or(|closed| closed >= wanted.started_at))
                }),
                None => Ok(None),
            },
        };
        let before = known.pull.clone();
        match answer {
            Ok(found) => known.pull = found.map(|(pull, _)| pull),
            Err(Failure::Missing) => return Err(Missing),
            // Offline, most likely. Keep what was known.
            Err(Failure::Other) => {}
        }
        let wait = match &known.pull {
            Some(Pull { stage: Stage::Merged | Stage::Closed, .. }) => 600,
            Some(Pull { checks: Checks::Running, .. }) => 20,
            Some(_) => 60,
            None => 120,
        };
        known.due = Some(Instant::now() + Duration::from_secs(wait));
        Ok(known.pull != before)
    }
}

/// Shows a pull request in the browser that the user's `gh` is set up for.
pub fn open(gh: &Path, url: &str) -> Result<()> {
    let opened = Command::new(gh)
        .args(["pr", "view", url, "--web"])
        .env("GH_PROMPT_DISABLED", "1")
        .stdin(Stdio::null())
        .output();
    match opened {
        Ok(out) if out.status.success() => Ok(()),
        _ => bail!("Can't open the browser. It is at {url}"),
    }
}

/// `gh`, set up to ask nothing.
pub fn quiet(gh: &Path) -> Command {
    let mut command = Command::new(gh);
    command.env("GH_PROMPT_DISABLED", "1").env("GH_NO_UPDATE_NOTIFIER", "1");
    // These would point at another repository than the agent's.
    for name in ["GH_REPO", "GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_PREFIX"] {
        command.env_remove(name);
    }
    command
}

#[derive(Debug)]
enum Failure {
    Missing,
    Other,
}

/// The pull request at an address, or the one of the branch checked out in a folder. Comes
/// with the time it was merged or closed, in Unix milliseconds.
fn ask(
    gh: &Path,
    folder: Option<PathBuf>,
    url: Option<&str>,
) -> Result<Option<(Pull, Option<i64>)>, Failure> {
    let mut command = quiet(gh);
    command.args(["pr", "view"]).args(url).args(["--json", FIELDS]);
    if let Some(folder) = folder {
        command.current_dir(folder);
    }
    let out = command.stdin(Stdio::null()).output().map_err(|e| match e.kind() {
        ErrorKind::NotFound => Failure::Missing,
        _ => Failure::Other,
    })?;
    if out.status.success() {
        parse(&out.stdout).map(Some).ok_or(Failure::Other)
    } else if String::from_utf8_lossy(&out.stderr).contains("no pull requests found") {
        Ok(None)
    } else {
        Err(Failure::Other)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Answer {
    number: u64,
    url: String,
    title: String,
    state: String,
    #[serde(default)]
    is_draft: bool,
    closed_at: Option<String>,
    status_check_rollup: Option<Vec<Check>>,
}

/// Either a check run, with a status and a conclusion, or a commit status, with a state.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[derive(Default)]
pub struct Check {
    pub name: String,
    pub context: String,
    pub workflow_name: String,
    started_at: Option<String>,
    status: String,
    conclusion: String,
    state: String,
    pub details_url: String,
    pub target_url: String,
}

impl Check {
    /// How it ended, in GitHub's words. Empty while it runs.
    pub fn ended(&self) -> &str {
        if self.state.is_empty() && self.status == "COMPLETED" { &self.conclusion } else { &self.state }
    }

    pub fn result(&self) -> Checks {
        match self.ended() {
            "SUCCESS" | "NEUTRAL" | "SKIPPED" => Checks::Passed,
            "" | "PENDING" | "EXPECTED" | "STALE" => Checks::Running,
            _ => Checks::Failed,
        }
    }
}

/// A check that ran twice is listed twice, and only the last run counts.
pub fn last_runs(mut all: Vec<Check>) -> Vec<Check> {
    all.sort_by(|a, b| b.started_at.cmp(&a.started_at));
    let mut seen = HashSet::new();
    all.retain(|c| seen.insert((c.workflow_name.clone(), c.name.clone(), c.context.clone())));
    all
}

fn parse(json: &[u8]) -> Option<(Pull, Option<i64>)> {
    let answer: Answer = serde_json::from_slice(json).ok()?;
    let stage = match answer.state.as_str() {
        "MERGED" => Stage::Merged,
        "CLOSED" => Stage::Closed,
        _ if answer.is_draft => Stage::Draft,
        _ => Stage::Open,
    };
    let closed = answer.closed_at.and_then(|at| chrono::DateTime::parse_from_rfc3339(&at).ok());
    let pull = Pull {
        number: answer.number,
        url: transcript::clean(&answer.url),
        title: transcript::clean(&answer.title).replace('\n', " "),
        stage,
        checks: checks(answer.status_check_rollup.unwrap_or_default()),
    };
    Some((pull, closed.map(|at| at.timestamp_millis())))
}

fn checks(all: Vec<Check>) -> Checks {
    let results: Vec<Checks> = last_runs(all).iter().map(Check::result).collect();
    // One failure settles it, whatever is still running.
    let first = [Checks::Failed, Checks::Running, Checks::Passed].into_iter().find(|r| results.contains(r));
    first.unwrap_or(Checks::None)
}

#[cfg(test)]
#[path = "pulls_tests.rs"]
mod tests;
