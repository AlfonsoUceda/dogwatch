//! Moves an agent to another project, with its conversation.
//!
//! Claude Code's `/cd` command moves a session, and a session that is resumed in the background
//! takes it as its prompt. Resuming it from the new folder is not enough: an agent always wakes
//! up where it was. One in a worktree that Claude Code made goes back there even after `/cd`, so
//! a copy of it continues in the new project instead.

use crate::agents::{self, Agent, Phase};
use crate::reply;
use crate::tool::Tool;
use crate::transcript;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

/// How long the agent may take to start again and move.
const PATIENCE: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(300);

/// An agent that is to move.
#[derive(Debug, Clone, PartialEq)]
pub struct Move {
    pub tool: Tool,
    id: String,
    session: String,
    cwd: String,
    /// Whether it leaves the agent where it is, and continues in a copy.
    pub copy: bool,
    /// Whether moving it interrupts something, which was agreed to.
    pub interrupts: bool,
    /// What a copy is called. Without this it has no name until it gets a message.
    pub name: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum Moved {
    There,
    /// The id of the copy.
    Copied(Option<String>),
    /// Claude Code asks first whether the folder can be trusted.
    Asks,
}

pub fn interrupts(agent: &Agent) -> bool {
    agent.phase() == Phase::Working || reply::is_prompt(agent)
}

impl Move {
    pub fn new(agent: &Agent, transcript: Option<&Path>) -> Result<Move> {
        let Some(id) = agent.id.clone() else {
            bail!("It is open in another terminal. Type /cd and the folder there.");
        };
        let session = agent.session_id.clone().context("It has no conversation to move.")?;
        let by_path = || transcript::without_worktree(&agent.cwd) != agent.cwd;
        // Only Claude Code goes back to a worktree.
        let copy = agent.tool == Tool::Claude
            && transcript.and_then(transcript::in_worktree).unwrap_or_else(by_path);
        let (cwd, name) = (agent.cwd.clone(), agent.name.clone());
        Ok(Move { tool: agent.tool, id, session, cwd, copy, interrupts: interrupts(agent), name })
    }

    pub fn session(&self) -> &str {
        &self.session
    }

    /// The project that it is in now.
    pub fn from(&self) -> &str {
        transcript::without_worktree(&self.cwd)
    }

    pub fn run(&self, claude: &Path, to: &str) -> Result<Moved> {
        // The list on screen can be seconds old, and only what was agreed to may be interrupted.
        let agents = agents::list(claude)?;
        let agent = self.find(&agents)?;
        if interrupts(agent) && !self.interrupts {
            bail!("the agent is working again.");
        }
        if self.copy {
            return self.copy_to(claude, to, agent.is_running());
        }
        reply::check_folder(&self.cwd)?;
        // Claude Code would continue a running session in a copy, and leave it running.
        if agent.is_running() {
            agents::stop_to_resume(claude, &self.id)?;
        }
        let mut command = Command::new(claude);
        command.args(["--resume", &self.session]);
        // Any other option here would start a copy.
        command.args(["--bg", "--", &format!("/cd {to}")]).current_dir(&self.cwd);
        if let Some(other) = agents::start(&mut command)?.filter(|other| *other != self.id) {
            bail!("Claude Code continued in a copy of the agent, {other}.");
        }
        self.wait(claude, to)
    }

    /// Starts the copy first. When Claude Code refuses it, for example in a folder that it was
    /// not told to trust yet, the agent goes on where it is.
    fn copy_to(&self, claude: &Path, to: &str, running: bool) -> Result<Moved> {
        let mut command = Command::new(claude);
        command.args(["--resume", &self.session, "--fork-session", "--bg"]).current_dir(to);
        if let Some(name) = &self.name {
            command.arg(format!("--name={name}"));
        }
        // A copy does not keep the settings that the agent was started with.
        if let Some(settings) = reply::settings() {
            command.args(["--settings", &settings]);
        }
        let copy = agents::start(&mut command)?;
        if running {
            agents::stop(claude, &self.id)
                .context("a copy was started there, but the original still runs")?;
        }
        Ok(Moved::Copied(copy))
    }

    fn find<'a>(&self, agents: &'a [Agent]) -> Result<&'a Agent> {
        agents.iter().find(|a| a.id.as_ref() == Some(&self.id)).context("the agent is gone.")
    }

    fn wait(&self, claude: &Path, to: &str) -> Result<Moved> {
        let real = |path: &str| Path::new(path).canonicalize().unwrap_or_else(|_| PathBuf::from(path));
        let (to, deadline) = (real(to), Instant::now() + PATIENCE);
        loop {
            let agents = agents::list(claude)?;
            let agent = self.find(&agents)?;
            if real(&agent.cwd) == to {
                return Ok(Moved::There);
            }
            if reply::is_prompt(agent) {
                return Ok(Moved::Asks);
            }
            if Instant::now() >= deadline {
                bail!("Claude Code left it where it was. Press c to see why.");
            }
            thread::sleep(POLL);
        }
    }
}

#[cfg(all(test, unix))]
#[path = "relocate_tests.rs"]
mod tests;
