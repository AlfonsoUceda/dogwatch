//! The coding tools whose agents dogwatch watches, and what it asks of each of them.
//!
//! Claude Code works through its own command, which most of the other files are about. OpenCode
//! and Codex each keep their agents in one program in the background, which answers requests on
//! this computer: `opencode.rs` and `codex.rs` talk to it. Everything that depends on the tool
//! of an agent goes through here.

use crate::agents::{self, Agent};
use crate::app::{Removal, Task};
use crate::codex::Codex;
use crate::index::Session;
use crate::modes::{self, Mode, Switched};
use crate::open;
use crate::opencode::OpenCode;
use crate::relocate::{Move, Moved};
use crate::remove::{self, Loss, Removed};
use crate::reply::{Answer, Decision, Request, When};
use crate::skills::{self, Skill};
use anyhow::{Context, Result, bail};
use std::cmp::Reverse;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

/// How long the agents that finished stay in the list, in milliseconds.
pub const KEPT: i64 = 24 * 60 * 60 * 1000;
/// How long an agent at work may take to stop, before it can move.
const STOPPING: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Tool {
    #[default]
    Claude,
    OpenCode,
    Codex,
}

impl Tool {
    pub const ALL: [Tool; 3] = [Tool::Claude, Tool::OpenCode, Tool::Codex];

    /// Its name in the index, and next to what it says.
    pub fn id(self) -> &'static str {
        match self {
            Tool::Claude => "claude",
            Tool::OpenCode => "opencode",
            Tool::Codex => "codex",
        }
    }

    pub fn parse(id: &str) -> Tool {
        Tool::ALL.into_iter().find(|t| t.id() == id).unwrap_or_default()
    }

    pub fn name(self) -> &'static str {
        match self {
            Tool::Claude => "Claude Code",
            Tool::OpenCode => "OpenCode",
            Tool::Codex => "Codex",
        }
    }

    /// The width of the column that says who speaks in a conversation.
    pub fn gutter(self) -> usize {
        if self == Tool::OpenCode { 9 } else { 7 }
    }
}

/// The programs of the tools. `None` in one of them means that it is left alone.
#[derive(Debug, Clone)]
pub struct Tools {
    pub claude: PathBuf,
    pub opencode: OpenCode,
    pub codex: Codex,
}

/// Claude Code alone.
impl From<PathBuf> for Tools {
    fn from(claude: PathBuf) -> Tools {
        Tools { claude, opencode: OpenCode::default(), codex: Codex::default() }
    }
}

impl From<&str> for Tools {
    fn from(claude: &str) -> Tools {
        PathBuf::from(claude).into()
    }
}

/// What the tools said about their agents. One that fails does not hide the agents of the others.
#[derive(Default)]
pub struct Listing {
    pub agents: Vec<Agent>,
    pub failed: Vec<(Tool, String)>,
}

impl Tools {
    /// The tools that are installed, as far as the `PATH` says. Claude Code is the one to fall
    /// back on, so that what is wrong shows up.
    pub fn installed(&self) -> Vec<Tool> {
        let mut found: Vec<Tool> = Tool::ALL.into_iter().filter(|t| self.has(*t)).collect();
        if found.is_empty() {
            found.push(Tool::Claude);
        }
        found
    }

    /// Leaves alone the tools that are not installed, whatever they once kept on this computer.
    pub fn only_installed(mut self) -> Tools {
        let installed = self.installed();
        if !installed.contains(&Tool::OpenCode) {
            self.opencode.service = None;
        }
        if !installed.contains(&Tool::Codex) {
            self.codex.home = None;
        }
        self
    }

    fn has(&self, tool: Tool) -> bool {
        match tool {
            Tool::Claude => is_program(&self.claude),
            Tool::OpenCode => self.opencode.is_on() && is_program(&self.opencode.program),
            Tool::Codex => self.codex.is_on() && is_program(&self.codex.program),
        }
    }

    pub fn program(&self, tool: Tool) -> &Path {
        match tool {
            Tool::Claude => &self.claude,
            Tool::OpenCode => &self.opencode.program,
            Tool::Codex => &self.codex.program,
        }
    }

    pub fn list(&self) -> Listing {
        // Who only uses another tool has nothing to fix.
        let claude = self.installed().contains(&Tool::Claude);
        let results = thread::scope(|scope| {
            let others = [
                (Tool::OpenCode, scope.spawn(|| self.opencode.list())),
                (Tool::Codex, scope.spawn(|| self.codex.list())),
            ];
            let first = if claude { agents::list(&self.claude) } else { Ok(Vec::new()) };
            let others = others.map(|(tool, list)| {
                let listed = list.join().unwrap_or_else(|_| bail!("it gave an unexpected answer"));
                (tool, listed)
            });
            let mut all = vec![(Tool::Claude, first)];
            all.extend(others);
            all
        });
        let mut listing = Listing::default();
        for (tool, result) in results {
            match result {
                Ok(mut agents) => {
                    if tool != Tool::Claude {
                        agents.iter_mut().for_each(agents::find_project);
                    }
                    listing.agents.append(&mut agents);
                }
                Err(e) if tool == Tool::Claude => listing.failed.push((tool, format!("{e:#}"))),
                Err(e) => listing.failed.push((tool, format!("{}: {e:#}", tool.name()))),
            }
        }
        sort(&mut listing.agents);
        listing
    }

    /// The agents of one tool as they are now.
    fn agents(&self, tool: Tool) -> Result<Vec<Agent>> {
        match tool {
            Tool::Claude => agents::list(&self.claude),
            Tool::OpenCode => self.opencode.list(),
            Tool::Codex => self.codex.list(),
        }
    }

    fn agent(&self, tool: Tool, id: &str) -> Result<Agent> {
        let agents = self.agents(tool)?;
        agents.into_iter().find(|a| a.id.as_deref() == Some(id)).context("the agent is gone")
    }

    pub fn start(&self, task: &Task) -> Result<Option<String>> {
        match task.tool {
            Tool::Claude => agents::start(&mut agents::new_agent(&self.claude, task)),
            Tool::OpenCode => self.opencode.start(&task.dir, &task.prompt).map(Some),
            Tool::Codex => self.codex.start(&task.dir, &task.prompt).map(Some),
        }
    }

    pub fn stop(&self, tool: Tool, id: &str) -> Result<()> {
        match tool {
            Tool::Claude => agents::stop(&self.claude, id),
            Tool::OpenCode => self.opencode.stop(id),
            Tool::Codex => self.codex.stop(id),
        }
    }

    /// Takes an agent that finished out of the list. OpenCode and Codex call that archiving, and
    /// make no worktrees, so nothing is lost by it.
    pub fn remove(&self, of: &Removal, loss: Option<&Loss>) -> Result<Removed> {
        match (of.tool, loss) {
            (Tool::Claude, Some(loss)) => remove::discard(&self.claude, &of.id, loss),
            (Tool::Claude, None) => remove::remove(&self.claude, &of.id, of.transcript.as_deref()),
            (tool, _) => {
                // The list on screen can be seconds old.
                if !remove::has_finished(&self.agent(tool, &of.id)?) {
                    bail!("it is at work again");
                }
                match tool {
                    Tool::Codex => self.codex.archive(&of.id, true)?,
                    _ => self.opencode.archive(&of.id, true)?,
                }
                Ok(Removed::Gone)
            }
        }
    }

    pub fn switch(&self, tool: Tool, id: &str, to: Mode) -> Switched {
        let result = match tool {
            Tool::Claude => return modes::switch(&self.claude, id, to),
            Tool::OpenCode => self.opencode.switch(id, to),
            Tool::Codex => self.codex.switch(id, to),
        };
        Switched { mode: result.is_ok().then_some(to), result }
    }

    pub fn run_move(&self, moving: &Move, to: &str) -> Result<Moved> {
        if moving.tool == Tool::Claude {
            return moving.run(&self.claude, to);
        }
        let id = moving.session();
        let agent = self.agent(moving.tool, id)?;
        if crate::relocate::interrupts(&agent) {
            if !moving.interrupts {
                bail!("the agent is working again.");
            }
            self.stop(moving.tool, id)?;
            let deadline = Instant::now() + STOPPING;
            while crate::relocate::interrupts(&self.agent(moving.tool, id)?) {
                if Instant::now() > deadline {
                    bail!("the agent does not stop.");
                }
                thread::sleep(Duration::from_millis(200));
            }
        }
        match moving.tool {
            Tool::Codex => self.codex.move_to(id, to)?,
            _ => self.opencode.move_to(id, to)?,
        }
        Ok(Moved::There)
    }

    /// Finds out how to open a conversation, by its key in the list. Takes up to half a minute.
    pub fn open(&self, tool: Tool, key: &str, past: Option<&Session>) -> Result<Command> {
        let agents = match tool {
            Tool::Claude => return open::prepare(&self.claude, key, past),
            tool => self.agents(tool)?,
        };
        let folder = match (agents.iter().find(|a| a.key() == key), past) {
            (Some(agent), _) if tool != Tool::Codex || past.is_none() => agent.cwd.clone(),
            (_, Some(past)) => past.folder().to_string(),
            _ => bail!("this agent is no longer there"),
        };
        self.command(tool, key, &folder)
    }

    /// The command that shows a conversation of OpenCode or Codex. Leaving it does not stop it.
    pub fn command(&self, tool: Tool, id: &str, folder: &str) -> Result<Command> {
        crate::reply::check_folder(folder)?;
        let mut command = Command::new(self.program(tool));
        command.arg(if tool == Tool::Codex { "resume" } else { "--session" }).arg(id).current_dir(folder);
        Ok(command)
    }

    /// Delivers what you wrote. Takes up to a few seconds.
    pub fn deliver(&self, answer: &Answer, past: Option<&Session>) -> Result<()> {
        if answer.tool == Tool::Claude {
            return answer.send(&self.claude, past);
        }
        if let Some((request, decision)) = answer.decision() {
            return self.decide(answer.tool, request, decision);
        }
        let id = &answer.session;
        if answer.is_past() {
            crate::reply::check_folder(past.context("the session is gone")?.folder())?;
            // A session that was taken out of the list comes back with its next message.
            match answer.tool {
                Tool::Codex => self.codex.archive(id, false)?,
                _ => self.opencode.archive(id, false)?,
            }
        } else {
            let agent = self.agent(answer.tool, id)?;
            answer.check(&agent)?;
        }
        match answer.tool {
            Tool::Codex => self.codex.send(id, &answer.typed),
            _ => self.opencode.send(id, &answer.typed),
        }
    }

    fn decide(&self, tool: Tool, request: &Request, decision: &Decision) -> Result<()> {
        match tool {
            Tool::Codex => self.codex.answer(request, decision),
            _ => self.opencode.answer(request, decision),
        }
    }

    pub fn skills(&self, tool: Tool, neutral: &Path, project: &Path) -> Result<Vec<Skill>> {
        match tool {
            Tool::Claude => skills::list(&self.claude, neutral, project),
            Tool::OpenCode => self.opencode.skills(project),
            Tool::Codex => self.codex.skills(project),
        }
    }
}

pub fn sort(agents: &mut [Agent]) {
    agents.sort_by_key(|a| (a.phase(), Reverse(a.started_at)));
}

/// Whether a message can go to an agent in this state.
pub fn is_ready(when: When, agent: &Agent) -> bool {
    use crate::agents::Phase;
    match when {
        When::Asked => agent.phase() != Phase::Working,
        When::Free => !matches!(agent.phase(), Phase::Working | Phase::NeedsInput),
        When::Done => agent.phase() == Phase::Done,
    }
}

/// Whether a program can be started: a path, or a name in one of the folders of the `PATH`.
fn is_program(name: &Path) -> bool {
    if name.components().count() > 1 {
        return name.is_file();
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|folder| folder.join(name).is_file())
}

#[cfg(all(test, unix))]
#[path = "tool_tests.rs"]
mod tests;
