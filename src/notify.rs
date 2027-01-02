//! Tells you when an agent needs you or has finished, while you are looking elsewhere.

use crate::agents::{Agent, Phase};
use crate::transcript::{clean, without_worktree};
use clap::ValueEnum;
use std::collections::HashMap;
use std::io::{self, Write};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Channel {
    /// The best of the others for this terminal
    Auto,
    /// Ask the terminal to show a notification; also works over SSH
    Terminal,
    /// Run `osascript` on macOS, or `notify-send` elsewhere
    Desktop,
    /// Ring the terminal bell
    Bell,
    /// No alerts
    Off,
}

/// Remembers what each agent was doing, to notice when that changes.
#[derive(Default)]
pub struct Watch {
    /// `None` until the first listing, which only says where things stand.
    phases: Option<HashMap<String, Phase>>,
}

impl Watch {
    /// Returns the alert that a new listing calls for, one for all agents that changed.
    /// Agents that go on by themselves need no alert when they finish.
    pub fn update(&mut self, agents: &[Agent], goes_on: impl Fn(&Agent) -> bool) -> Option<String> {
        let first = self.phases.is_none();
        let phases = self.phases.get_or_insert_default();
        let mut changed = Vec::new();
        for agent in agents {
            let phase = agent.phase();
            let before = phases.insert(agent.key(), phase);
            // A session in another terminal is one you are typing in, and Claude Code
            // alerts you there itself.
            if matches!(phase, Phase::Done | Phase::NeedsInput) && goes_on(agent) {
                continue;
            }
            if !first && agent.id.is_some() && before != Some(phase) && verb(phase).is_some() {
                changed.push(agent);
            }
        }
        match changed.as_slice() {
            [] => None,
            [agent] => Some(describe(agent)),
            [agent, rest @ ..] => {
                let s = if rest.len() == 1 { "" } else { "s" };
                Some(format!("{}, and {} other agent{s} changed", describe(agent), rest.len()))
            }
        }
    }
}

/// `None` for changes that need no alert.
fn verb(phase: Phase) -> Option<&'static str> {
    match phase {
        Phase::NeedsInput => Some("needs you"),
        Phase::Failed => Some("failed"),
        Phase::Done => Some("finished"),
        Phase::Working | Phase::Idle | Phase::Stopped => None,
    }
}

fn describe(agent: &Agent) -> String {
    let folder = without_worktree(&agent.cwd).trim_end_matches('/').rsplit('/').next().unwrap_or_default();
    let who = match &agent.name {
        Some(name) => name.clone(),
        None => format!("An agent in {folder}"),
    };
    let mut text = format!("{who} {}", verb(agent.phase()).unwrap_or_default());
    if let (Phase::NeedsInput, Some(reason)) = (agent.phase(), &agent.waiting_for) {
        text = format!("{text}: {reason}");
    }
    // Names are not ours: nothing in them may end the escape sequence that carries them.
    clean(&text).chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// How an alert leaves dogwatch, once `Auto` is settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// OSC 9, which iTerm2 introduced and Ghostty and WezTerm also understand.
    Osc9,
    /// OSC 99, kitty's own.
    Osc99,
    Desktop,
    Bell,
    Off,
}

impl Route {
    pub fn choose(channel: Channel) -> Route {
        choose(channel, |name| std::env::var(name).unwrap_or_default())
    }

    /// Writes the alert to the terminal. `Desktop` alerts go through `send_to_desktop`.
    pub fn write(self, out: &mut impl Write, text: &str) -> io::Result<()> {
        match self {
            Route::Osc9 => write!(out, "\x1b]9;{text}\x07")?,
            Route::Osc99 => write!(out, "\x1b]99;;{text}\x1b\\")?,
            Route::Bell => write!(out, "\x07")?,
            Route::Desktop | Route::Off => {}
        }
        out.flush()
    }
}

fn choose(channel: Channel, env: impl Fn(&str) -> String) -> Route {
    let (term, program) = (env("TERM"), env("TERM_PROGRAM"));
    // tmux drops these sequences by default, and hides which terminal it is in.
    let tmux = !env("TMUX").is_empty();
    let kitty = term == "xterm-kitty";
    match channel {
        Channel::Off => Route::Off,
        Channel::Bell => Route::Bell,
        Channel::Desktop => Route::Desktop,
        Channel::Terminal if kitty => Route::Osc99,
        Channel::Terminal => Route::Osc9,
        Channel::Auto if !tmux && kitty => Route::Osc99,
        Channel::Auto
            if !tmux && (term == "xterm-ghostty" || ["ghostty", "WezTerm"].contains(&program.as_str())) =>
        {
            Route::Osc9
        }
        // The desktop here is not the one you are sitting at.
        Channel::Auto if !env("SSH_CONNECTION").is_empty() => Route::Bell,
        // Includes iTerm2, which ignores OSC 9 until you turn it on in its settings.
        Channel::Auto => Route::Desktop,
    }
}

/// Waits for the system's notification command. Returns whether it worked.
pub fn send_to_desktop(text: &str) -> bool {
    let status =
        desktop_command(text).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    status.is_ok_and(|s| s.success())
}

fn desktop_command(text: &str) -> Command {
    if cfg!(target_os = "macos") {
        let mut command = Command::new("osascript");
        // The text is an argument, never part of the script.
        let show = "display notification (item 1 of argv) with title \"dogwatch\"";
        command.args(["-e", "on run argv", "-e", show, "-e", "end run", "--", text]);
        command
    } else {
        let mut command = Command::new("notify-send");
        // As the title, because some desktops read markup in the body.
        command.args(["--app-name=dogwatch", "--", text]);
        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(id: &str, state: &str) -> Agent {
        Agent {
            id: Some(id.into()),
            name: Some(id.into()),
            cwd: "/code/api".into(),
            state: Some(state.into()),
            ..Default::default()
        }
    }

    #[test]
    fn alerts_once_for_each_change_that_matters() {
        let mut watch = Watch::default();
        assert_eq!(watch.update(&[agent("a", "blocked"), agent("b", "working")], |_| false), None);
        let mut asking = agent("b", "blocked");
        asking.waiting_for = Some("permission prompt".into());
        let now = [agent("a", "blocked"), asking];
        assert_eq!(watch.update(&now, |_| false).as_deref(), Some("b needs you: permission prompt"));
        assert_eq!(watch.update(&now, |_| false), None);
        assert_eq!(watch.update(&[agent("a", "working"), agent("b", "stopped")], |_| false), None);
        assert_eq!(watch.update(&[agent("a", "done")], |_| false).as_deref(), Some("a finished"));
        // Leaving the list and coming back unchanged is not news.
        assert_eq!(watch.update(&[], |_| false), None);
        assert_eq!(watch.update(&[agent("a", "done")], |_| false), None);
        // Started and ended between two listings.
        let both = watch.update(&[agent("c", "failed"), agent("d", "done")], |_| false);
        assert_eq!(both.as_deref(), Some("c failed, and 1 other agent changed"));
    }

    #[test]
    fn leaves_sessions_in_other_terminals_alone() {
        let session = |status: &str| Agent { id: None, status: Some(status.into()), ..agent("a", "") };
        let mut watch = Watch::default();
        watch.update(&[session("busy")], |_| false);
        assert_eq!(watch.update(&[session("waiting")], |_| false), None);
    }

    #[test]
    fn names_cannot_carry_escape_sequences() {
        let mut odd = agent("a", "done");
        odd.name = Some("x\x07\x1b]52;c;aGk=\x07y\u{9c}\nz".into());
        assert!(!describe(&odd).chars().any(char::is_control));
        odd.name = None;
        assert_eq!(describe(&odd), "An agent in api finished");
    }

    #[test]
    fn picks_a_route_that_the_terminal_supports() {
        let route = |vars: &[(&str, &str)]| {
            let value = |name: &str| vars.iter().find(|(n, _)| *n == name).map_or("", |(_, v)| v).to_string();
            choose(Channel::Auto, value)
        };
        assert_eq!(route(&[("TERM_PROGRAM", "ghostty")]), Route::Osc9);
        assert_eq!(route(&[("TERM", "xterm-kitty"), ("SSH_CONNECTION", "x")]), Route::Osc99);
        assert_eq!(route(&[("TERM_PROGRAM", "ghostty"), ("TMUX", "x")]), Route::Desktop);
        assert_eq!(route(&[("TERM_PROGRAM", "Apple_Terminal")]), Route::Desktop);
        assert_eq!(route(&[("TERM", "xterm-256color"), ("SSH_CONNECTION", "x")]), Route::Bell);
    }

    #[test]
    fn an_agent_that_goes_on_by_itself_needs_no_alert() {
        let agent =
            |state: &str| Agent { id: Some("a".into()), state: Some(state.into()), ..Default::default() };
        let mut watch = Watch::default();
        watch.update(&[agent("working")], |_| true);
        assert_eq!(watch.update(&[agent("done")], |_| true), None);
        assert_eq!(watch.update(&[agent("blocked")], |_| true), None);
        assert!(watch.update(&[agent("failed")], |_| true).is_some());
    }
}
