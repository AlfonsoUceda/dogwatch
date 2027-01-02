//! Messages and answers on their way to an agent, shown until the transcript and the list of
//! agents have caught up with them.

use super::App;
use crate::agents::{Agent, Phase};
use crate::index::Message;
use crate::reply::{self, Answer, Request};
use crate::transcript::{Role, clean};
use anyhow::Result;
use chrono::{DateTime, Duration, Local};

/// How long an agent may take to show up as working once it has a message.
const PATIENCE: Duration = Duration::seconds(10);

pub struct Sent {
    /// The key of its conversation, or the id of a new agent until that is listed.
    to: String,
    /// What you wrote, until the transcript has it. `None` for answers that it never shows as yours.
    text: Option<String>,
    /// What the agent asked, if this answers a request.
    request: Option<Request>,
    /// The last message in the index before this one.
    after: i64,
    delivered: Option<DateTime<Local>>,
}

impl Sent {
    /// Takes in what is known now. Returns whether there is still something to wait for.
    fn is_open(&mut self, agent: Option<&Agent>, newer: &[(i64, Role)], now: DateTime<Local>) -> bool {
        if let Some(text) = &self.text {
            // The transcript shows a command only by what Claude does next.
            let command = text.starts_with('/');
            if let Some((id, role)) = newer.iter().find(|(_, role)| *role == Role::User || command) {
                self.after = if *role == Role::User { *id } else { id - 1 };
                self.text = None;
            }
        }
        // A new question from the agent matters more than what was sent before it.
        let asks_again = agent.is_some_and(|a| match &self.request {
            Some(answered) => a.request.as_ref().is_some_and(|r| r != answered),
            None => reply::is_prompt(a),
        });
        if asks_again {
            return false;
        }
        let Some(delivered) = self.delivered else { return true };
        let late = now - delivered > PATIENCE;
        let Some(agent) = agent else { return !late };
        if agent.phase() == Phase::Working {
            return self.text.is_some();
        }
        let replied = newer.iter().any(|(id, role)| *id > self.after && *role == Role::Assistant);
        !(late || self.text.is_none() && replied)
    }
}

impl App {
    /// Shows an answer in its conversation while it is being delivered.
    pub(super) fn show_sent(&mut self, answer: &Answer) -> Result<()> {
        let request = answer.request().cloned();
        let text = request.is_none().then(|| clean(&answer.typed));
        let after = self.index.last_message()?;
        self.sent.push(Sent { to: answer.session.clone(), text, request, after, delivered: None });
        if self.current().is_some_and(|i| i.key == answer.session) {
            (self.scroll, self.selection) = (None, None);
        }
        self.preview_version += 1;
        Ok(())
    }

    /// Shows the task of a new agent, which was started already.
    pub(super) fn show_task(&mut self, id: String, prompt: &str) {
        let (text, delivered) = (Some(clean(prompt)), Some(self.now));
        // All of its conversation is new, and the index can have some of it by now.
        self.sent.push(Sent { to: id, text, request: None, after: 0, delivered });
    }

    pub(super) fn sent_arrived(&mut self, session: &str, delivered: bool) {
        if delivered {
            let now = self.now;
            self.sent.iter_mut().filter(|s| s.to == session).for_each(|s| s.delivered = Some(now));
        } else {
            self.sent.retain(|s| s.to != session);
        }
        self.preview_version += 1;
    }

    pub(super) fn settle_sent(&mut self) -> Result<()> {
        for mut sent in std::mem::take(&mut self.sent) {
            let is_it = |a: &&Agent| a.key() == sent.to || a.id.as_ref() == Some(&sent.to);
            let agent = self.agents.iter().find(is_it);
            if let Some(agent) = agent {
                sent.to = agent.key();
            }
            let newer = self.index.newer(&sent.to, sent.after)?;
            if sent.is_open(agent, &newer, self.now) {
                self.sent.push(sent);
            }
        }
        Ok(())
    }

    pub(super) fn is_sending(&self, key: &str) -> bool {
        self.sent.iter().any(|s| s.to == key)
    }

    /// Whether the agent can be between being stopped and started again with a message.
    pub(super) fn is_delivering(&self, key: &str) -> bool {
        self.sent.iter().any(|s| s.to == key && s.delivered.is_none())
    }

    fn sent_here(&self) -> Option<&Sent> {
        let key = &self.current()?.key;
        self.sent.iter().find(|s| s.to == *key).filter(|_| self.preview.to_end)
    }

    /// Your message to the selected agent, unless the conversation on screen has it already.
    pub fn unsaved(&self) -> Option<Message> {
        let sent = self.sent_here()?;
        let text = sent.text.clone()?;
        let arrived = self.preview.messages.iter().any(|m| m.id > sent.after && m.role == Role::User);
        (!arrived).then_some(Message { id: i64::MAX, role: Role::User, text })
    }

    /// What the end of the conversation waits for, while it is Claude's turn.
    pub fn progress(&self) -> Option<&'static str> {
        if let Some(opened) = &self.subagent {
            return opened.of.ended.is_none().then_some("Working…");
        }
        match self.sent_here() {
            Some(sent) if sent.delivered.is_none() => Some("Sending…"),
            Some(_) => Some("Working…"),
            None => {
                let agent = self.current()?.agent.as_ref()?;
                let working = agent.phase() == Phase::Working && self.left_running(agent).is_none();
                (self.preview.to_end && working).then_some("Working…")
            }
        }
    }
}
