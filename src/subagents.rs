//! What agents are busy with, and the conversation of a subagent in the place of its agent's.

use super::{Action, App};
use crate::agents::{Agent, Phase};
use crate::index::{Message, PREVIEW_LIMIT};
use crate::transcript::Role;
use crate::transcript::work::{Conversation, Job, Seen, Subagent, Wanted, Work};
use anyhow::Result;
use std::path::PathBuf;

/// The ids of its messages, which are not in the index, are never those of other messages.
const FIRST: i64 = i64::MIN / 2;

/// The subagent whose conversation is on screen.
pub struct Opened {
    /// As it was last seen, because it leaves the work of its agent some time after it ended.
    pub of: Subagent,
    /// Its number among the subagents of the agent, and how many there are.
    pub place: (usize, usize),
    /// Empty until it has been read.
    conversation: Conversation,
    /// Whether the keys went to the conversation before.
    was_reading: bool,
}

/// What a list entry says below the name of an agent: what it does, and since when.
#[derive(Debug, Clone, PartialEq)]
pub struct Doing {
    pub what: String,
    pub since: Option<i64>,
}

impl App {
    /// Whose transcripts to follow, for the event loop to do that.
    pub fn wanted_work(&self) -> Result<Wanted> {
        let transcript = |agent: &Agent| -> Result<Option<(String, PathBuf)>> {
            let session = agent.session_id.as_ref().map_or(Ok(None), |id| self.index.by_id(id))?;
            session.map(|s| Ok((agent.key(), self.index.transcript(s.row)?))).transpose()
        };
        let busy = |a: &&Agent| a.phase() == Phase::Working || is_busy(a);
        let agents = self.agents.iter().filter(busy).filter_map(|a| transcript(a).transpose());
        let selected = self.current().and_then(|i| i.agent.as_ref()).filter(|a| !busy(a));
        let selected = selected.map_or(Ok(None), transcript)?;
        Ok(Wanted { agents: agents.collect::<Result<_>>()?, selected, open: self.opened_path() })
    }

    pub fn opened_path(&self) -> Option<PathBuf> {
        self.subagent.as_ref().map(|s| s.of.path.clone())
    }

    pub fn set_work(&mut self, seen: Seen) -> Result<()> {
        self.work = seen.work;
        self.preview_version += 1;
        let work = self.current().and_then(|i| self.work.get(&i.key));
        let mut seen_again = None;
        if let (Some(work), Some(opened)) = (work, &self.subagent) {
            let at = work.subagents.iter().position(|s| s.path == opened.of.path);
            seen_again = at.map(|at| (work.subagents[at].clone(), (at + 1, work.subagents.len())));
        }
        if let Some(opened) = &mut self.subagent {
            match seen_again {
                Some((of, place)) => (opened.of, opened.place) = (of, place),
                // Claude went on without it.
                None => opened.of.ended = opened.of.ended.or(Some(self.now.timestamp_millis())),
            }
            if let Some(open) = seen.open.filter(|open| open.path == opened.of.path) {
                opened.conversation = open;
            }
        }
        self.reload()
    }

    /// What an agent is busy with, as far as it is known.
    fn work_of(&self, agent: &Agent) -> Option<&Work> {
        self.work.get(&agent.key())
    }

    /// The commands that go on in the background of an agent that has finished.
    pub fn left_running(&self, agent: &Agent) -> Option<&[Job]> {
        // Claude Code says so itself when Claude goes on after them, but only for its own agents.
        let finished = matches!(agent.phase(), Phase::Done | Phase::Working)
            && agent.state.as_deref() != Some("working");
        let work = self.work_of(agent).filter(|w| finished && is_busy(agent) && w.left_running())?;
        Some(&work.shells)
    }

    /// The same for the selected agent, while its own conversation is on screen.
    pub fn left_here(&self) -> Option<&[Job]> {
        let agent = self.current()?.agent.as_ref().filter(|_| self.preview.to_end)?;
        if self.subagent.is_some() || self.is_sending(&agent.key()) {
            return None;
        }
        self.left_running(agent)
    }

    /// What the selected agent is busy with, unless it just got a message.
    pub fn work_here(&self) -> Option<&Work> {
        let agent = self.current()?.agent.as_ref()?;
        self.work_of(agent).filter(|_| !self.is_sending(&agent.key()))
    }

    /// One line about what an agent does. `None` if its last message says more.
    pub(super) fn doing(&self, agent: &Agent) -> Option<Doing> {
        let about =
            |before: &str, job: &Job| Doing { what: format!("{before}{}", job.what), since: Some(job.since) };
        if let Some(shells) = self.left_running(agent) {
            return shells.first().map(|job| about("running ", job));
        }
        let work = self.work_of(agent).filter(|_| agent.phase() == Phase::Working)?;
        match (work.calls.first(), work.running()) {
            (Some(job), _) => Some(about("", job)),
            (None, 0) if work.over => work.shells.first().map(|job| about("waiting for ", job)),
            (None, 0) => None,
            (None, 1) => Some(Doing { what: "1 subagent".into(), since: None }),
            (None, n) => Some(Doing { what: format!("{n} subagents"), since: None }),
        }
    }

    /// Whether `s` shows a subagent of the selected agent.
    pub fn has_subagents(&self) -> bool {
        let alone = !self.history && !self.asking && self.search.is_none() && self.usage.is_none();
        alone && self.work_here().is_some_and(|w| !w.subagents.is_empty())
    }

    /// Opens the conversation of the first subagent, or of the one after the open one.
    pub(super) fn next_subagent(&mut self) -> Result<Action> {
        if !self.has_subagents() {
            if self.subagent.is_none() {
                self.say("It has no subagents to show.".into());
            }
            return Ok(Action::None);
        }
        let subagents = self.work_here().map(|w| w.subagents.clone()).unwrap_or_default();
        let open = self.opened_path().and_then(|path| subagents.iter().position(|s| s.path == path));
        let at = open.map_or(0, |at| (at + 1) % subagents.len());
        if open == Some(at) {
            self.say("It is the only subagent.".into());
            return Ok(Action::None);
        }
        let was_reading = self.subagent.as_ref().map_or(self.reading, |s| s.was_reading);
        if self.diff {
            self.leave_review();
        }
        (self.reading, self.diff) = (true, false);
        let (of, place) = (subagents[at].clone(), (at + 1, subagents.len()));
        self.subagent = Some(Opened { of, place, conversation: Conversation::default(), was_reading });
        self.show_other_conversation()?;
        Ok(Action::None)
    }

    /// Goes back to the conversation of the agent.
    pub(super) fn leave_subagent(&mut self) -> Result<()> {
        let Some(opened) = self.subagent.take() else { return Ok(()) };
        self.reading = opened.was_reading;
        self.show_other_conversation()
    }

    fn show_other_conversation(&mut self) -> Result<()> {
        (self.scroll, self.selection, self.pressed, self.anchor) = (None, None, None, None);
        self.preview = Default::default();
        self.load_preview(true)
    }

    /// Puts the conversation of the open subagent in the place of the agent's. Returns whether
    /// there is one.
    pub(super) fn load_subagent(&mut self) -> bool {
        let Some(opened) = &self.subagent else { return false };
        let all = opened.conversation.messages.iter().zip(FIRST..);
        let shown = all.filter(|((role, _), _)| self.show_tools || *role != Role::Tool);
        let mut messages: Vec<Message> =
            shown.map(|((role, text), id)| Message { id, role: *role, text: text.clone() }).collect();
        messages.drain(..messages.len().saturating_sub(PREVIEW_LIMIT as usize));
        self.preview.settings = opened.conversation.settings.clone();
        self.preview.read = None;
        // A message that waits, or is on its way, belongs to the conversation of the agent.
        self.preview.to_end = false;
        if self.preview.messages != messages {
            self.preview.messages = messages;
        }
        self.messages_version += 1;
        self.preview_version += 1;
        true
    }

    /// Whether the conversation of the subagent has been read.
    pub fn is_subagent_read(&self) -> bool {
        self.subagent.as_ref().is_some_and(|s| s.conversation.path == s.of.path)
    }
}

/// Whether anything goes on in the process of an agent, also in the background.
fn is_busy(agent: &Agent) -> bool {
    agent.status.as_deref() == Some("busy")
}
