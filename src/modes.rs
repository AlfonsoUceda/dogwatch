//! The permission mode of an agent. Claude Code has one way to change it in a session that
//! exists: the key shift+tab, which goes to the next mode. Options on `--resume` would start a
//! copy of the agent. So this attaches to the agent in a terminal that is never shown, presses
//! that key, and reads the name of the mode below the prompt after each time.

use crate::agents::{self, Agent, Phase};
use crate::reply;
use crate::tool::Tool;
use anyhow::{Context, Result, anyhow, bail};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::io::{Read, Write};
use std::num::NonZero;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

/// An agent whose process ended has to start again first.
const OPEN_TIMEOUT: Duration = Duration::from_secs(20);
const KEY_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the name of a mode must stay before it counts. Opening replays older output.
const OPEN_SETTLED: Duration = Duration::from_millis(500);
const KEY_SETTLED: Duration = Duration::from_millis(150);
/// In a wider terminal, Claude Code can open its plans in a sidebar instead of plan mode.
const COLUMNS: NonZero<u16> = NonZero::new(100).unwrap();
const ROWS: NonZero<u16> = NonZero::new(40).unwrap();
const SHIFT_TAB: &[u8] = b"\x1b[Z";
/// More than there are modes.
const MOST_KEYS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Manual,
    AcceptEdits,
    Plan,
    Auto,
    DontAsk,
    Bypass,
    /// Of OpenCode, next to its plan mode.
    Build,
    /// Of Codex, next to its plan mode.
    Work,
}

impl Mode {
    const ALL: [Mode; 6] =
        [Mode::Manual, Mode::AcceptEdits, Mode::Plan, Mode::Auto, Mode::DontAsk, Mode::Bypass];
    /// The ones to choose from, in the order of Claude Code. It allows the others only in
    /// sessions that were started for them.
    pub const CHOICES: [Mode; 4] = [Mode::Manual, Mode::AcceptEdits, Mode::Plan, Mode::Auto];

    /// The ones to choose from for an agent of this tool.
    pub fn choices(tool: Tool) -> &'static [Mode] {
        match tool {
            Tool::Claude => &Mode::CHOICES,
            Tool::OpenCode => &[Mode::Build, Mode::Plan],
            Tool::Codex => &[Mode::Work, Mode::Plan],
        }
    }

    /// The name in settings and transcripts.
    pub fn id(self) -> &'static str {
        match self {
            Mode::Manual => "default",
            Mode::AcceptEdits => "acceptEdits",
            Mode::Plan => "plan",
            Mode::Auto => "auto",
            Mode::DontAsk => "dontAsk",
            Mode::Bypass => "bypassPermissions",
            Mode::Build => "build",
            Mode::Work => "work",
        }
    }

    /// `None` for a mode that is not known here.
    pub fn parse(id: &str) -> Option<Mode> {
        if id == "manual" {
            return Some(Mode::Manual);
        }
        Mode::ALL.into_iter().chain([Mode::Build, Mode::Work]).find(|m| m.id() == id)
    }

    /// The name that Claude Code shows.
    pub fn label(self) -> &'static str {
        match self {
            Mode::Manual => "manual mode",
            Mode::AcceptEdits => "accept edits",
            Mode::Plan => "plan mode",
            Mode::Auto => "auto mode",
            Mode::DontAsk => "don't ask",
            Mode::Bypass => "bypass permissions",
            Mode::Build => "build mode",
            Mode::Work => "default mode",
        }
    }

    pub fn meaning(self) -> &'static str {
        match self {
            Mode::Manual => "asks before each change",
            Mode::AcceptEdits => "edits without asking",
            Mode::Plan => "reads and proposes a plan",
            Mode::Auto => "checks instead of asking",
            Mode::DontAsk => "refuses instead of asking",
            Mode::Bypass => "does everything without asking",
            Mode::Build | Mode::Work => "asks as you set it up",
        }
    }

    /// How much it allows without asking.
    fn freedom(self) -> u8 {
        match self {
            Mode::Plan => 0,
            Mode::Manual | Mode::DontAsk | Mode::Build | Mode::Work => 1,
            Mode::AcceptEdits => 2,
            Mode::Auto => 3,
            Mode::Bypass => 4,
        }
    }

    /// The mode on the way to another one, if any, that allows more than both of them. An agent
    /// at work could use that moment to do something that you would have been asked about.
    pub fn detour(self, to: Mode) -> Option<Mode> {
        if self == to {
            return None;
        }
        let place = |mode| Mode::CHOICES.iter().position(|m| *m == mode);
        // The other modes come between plan and auto, or are not in the cycle.
        let from = place(self).unwrap_or(2);
        let to_place = place(to)?;
        let between = (1..Mode::CHOICES.len()).map(|n| Mode::CHOICES[(from + n) % Mode::CHOICES.len()]);
        let between = between.take((to_place + Mode::CHOICES.len() - from - 1) % Mode::CHOICES.len());
        between.max_by_key(|m| m.freedom()).filter(|m| m.freedom() > self.freedom().max(to.freedom()))
    }
}

/// The mode that Claude Code shows below its prompt. It shows none while it asks something, and
/// there the same key would approve it, so only the last rows count.
fn on_screen(text: &str) -> Option<Mode> {
    let rows = text.lines().rev().map(str::trim).filter(|l| !l.is_empty()).take(3);
    let mut names = rows.filter_map(|row| row.strip_prefix('⏸').or_else(|| row.strip_prefix("⏵⏵")));
    names.find_map(|row| {
        Mode::ALL.into_iter().find(|m| {
            row.trim_start().strip_prefix(m.label()).is_some_and(|rest| rest.trim_start().starts_with("on"))
        })
    })
}

/// Whether the mode of an agent can be switched, and why not.
pub fn check(agent: &Agent) -> Result<()> {
    if agent.id.is_none() {
        bail!("It is open in another terminal. Press shift+tab there.");
    }
    if agent.session_id.is_none() {
        bail!("It has no conversation yet.");
    }
    if reply::is_prompt(agent) {
        bail!("It waits for your answer. Answer it first, then switch its mode.");
    }
    Ok(())
}

/// What came of looking at an agent's mode, or switching it.
pub struct Switched {
    /// The mode it is in now, as far as it was seen.
    pub mode: Option<Mode>,
    pub result: Result<()>,
}

/// Switches an agent to a mode. Takes a few seconds, and uses no tokens.
pub fn switch(claude: &Path, id: &str, to: Mode) -> Switched {
    let mut mode = None;
    let result = (|| {
        // The list on screen can be seconds old.
        let agents = agents::list(claude)?;
        let agent = agents.iter().find(|a| a.id.as_deref() == Some(id)).context("the agent is gone")?;
        check(agent)?;
        let result = press_until(claude, agent, to, &mut mode);
        // Opening it started its process again. It can have got work since, from another window.
        if agent.phase() == Phase::Stopped && !agent.is_running() {
            let agents = agents::list(claude)?;
            let now = agents.iter().find(|a| a.id.as_deref() == Some(id));
            if now.is_some_and(|a| a.phase() != Phase::Working && !reply::is_prompt(a)) {
                agents::stop(claude, id)?;
            }
        }
        result
    })();
    Switched { mode, result }
}

/// Reads the mode of an agent that runs, after you could have changed it in Claude Code.
pub fn look(claude: &Path, agent: &Agent) -> Option<Mode> {
    if check(agent).is_err() || !agent.is_running() {
        return None;
    }
    Attached::open(claude, agent).ok()?.settled(None, OPEN_TIMEOUT, OPEN_SETTLED).ok()
}

fn press_until(claude: &Path, agent: &Agent, to: Mode, mode: &mut Option<Mode>) -> Result<()> {
    let mut terminal = Attached::open(claude, agent)?;
    let first = terminal.settled(None, OPEN_TIMEOUT, OPEN_SETTLED)?;
    *mode = Some(first);
    if agent.phase() == Phase::Working
        && let Some(detour) = first.detour(to)
    {
        bail!("{}", in_the_way(detour));
    }
    let mut now = first;
    for _ in 0..MOST_KEYS {
        if now == to {
            return Ok(());
        }
        terminal.press(now)?;
        now = terminal.settled(Some(now), KEY_TIMEOUT, KEY_SETTLED)?;
        *mode = Some(now);
        if now == first {
            break;
        }
    }
    bail!("Claude Code does not offer {} to this agent", to.label())
}

pub fn in_the_way(detour: Mode) -> String {
    format!("it would pass through {} while it works. Wait for it, or stop it with x", detour.label())
}

/// An agent that is open in a terminal of its own, which ends with this.
struct Attached {
    child: Box<dyn Child + Send + Sync>,
    keys: Box<dyn Write + Send>,
    output: Receiver<Vec<u8>>,
    screen: vt100::Parser,
    /// Closing it would end the program in it.
    _terminal: Box<dyn MasterPty + Send>,
}

impl Attached {
    fn open(claude: &Path, agent: &Agent) -> Result<Attached> {
        let id = agent.id.as_ref().context("it is open in another terminal")?;
        let size = PtySize { rows: ROWS.get(), cols: COLUMNS.get(), pixel_width: 0, pixel_height: 0 };
        let pair = native_pty_system().openpty(size)?;
        let mut command = CommandBuilder::new(claude);
        command.args(["attach", id]);
        command.env("TERM", "xterm-256color");
        if Path::new(&agent.cwd).is_dir() {
            command.cwd(&agent.cwd);
        } else {
            command.cwd(std::env::current_dir()?);
        }
        let child = pair.slave.spawn_command(command)?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader()?;
        let (send, output) = mpsc::channel();
        thread::spawn(move || {
            let mut part = [0; 8192];
            while let Ok(n @ 1..) = reader.read(&mut part) {
                if send.send(part[..n].to_vec()).is_err() {
                    return;
                }
            }
        });
        let keys = pair.master.take_writer()?;
        let screen = vt100::Parser::new(ROWS, COLUMNS, 0);
        Ok(Attached { child, keys, output, screen, _terminal: pair.master })
    }

    fn mode(&mut self) -> Option<Mode> {
        while let Ok(part) = self.output.try_recv() {
            self.screen.process(&part);
        }
        on_screen(&self.screen.screen().contents())
    }

    /// Waits until the screen shows a mode, other than `before`, and keeps showing it.
    fn settled(&mut self, before: Option<Mode>, timeout: Duration, quiet: Duration) -> Result<Mode> {
        let began = Instant::now();
        let mut seen: Option<(Mode, Instant)> = None;
        loop {
            let ended = match self.output.recv_timeout(Duration::from_millis(20)) {
                Ok(part) => {
                    self.screen.process(&part);
                    false
                }
                Err(RecvTimeoutError::Timeout) => false,
                Err(RecvTimeoutError::Disconnected) => true,
            };
            match (self.mode().filter(|m| Some(*m) != before), seen) {
                (Some(mode), Some((same, since))) if mode == same => {
                    if since.elapsed() >= quiet {
                        return Ok(mode);
                    }
                }
                (mode, _) => seen = mode.map(|m| (m, Instant::now())),
            }
            if ended {
                let said = self.screen.screen().contents();
                bail!("Claude Code closed it: {}", agents::first_line(said.as_bytes()));
            }
            if began.elapsed() >= timeout {
                return Err(match before {
                    Some(_) => anyhow!("Claude Code did not switch"),
                    None => anyhow!("Claude Code does not show its mode. Press c to see why"),
                });
            }
        }
    }

    /// Presses shift+tab, but only while the prompt is there with this mode below it.
    fn press(&mut self, now: Mode) -> Result<()> {
        if self.mode() != Some(now) {
            bail!("it began to ask something. Answer it first");
        }
        self.keys.write_all(SHIFT_TAB)?;
        Ok(self.keys.flush()?)
    }
}

impl Drop for Attached {
    fn drop(&mut self) {
        // This only ends the view of the agent. The agent itself keeps running.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
#[path = "modes_tests.rs"]
mod tests;
