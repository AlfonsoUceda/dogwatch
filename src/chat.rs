//! Writing to an agent below its conversation, which goes on while you type and after you send.

use super::{App, Dialog};
use crate::agents::{Agent, Phase};
use crate::reply::{self, Answer, Reply};
use anyhow::Result;
use ratatui::crossterm::event::KeyCode;

impl App {
    /// The text field that is open below the selected conversation. An answer to a request has a
    /// view of its own, and so has a conversation that left the list while you wrote to it.
    pub fn chat(&self) -> Option<&Reply> {
        let Dialog::Reply(reply) = &self.dialog else { return None };
        let key = &self.current()?.key;
        Some(&**reply).filter(|r| r.is_open_to(key))
    }

    pub fn chatting(&self) -> bool {
        self.chat().is_some()
    }

    /// Shows the end of the conversation, unless you are reading further up in it.
    pub(super) fn enter_chat(&mut self) -> Result<()> {
        self.selection = None;
        if !self.preview.matches.is_empty() || self.showing_changes() {
            self.scroll = None;
        }
        self.load_messages()
    }

    /// Goes back to what was there before, such as the match of a search.
    pub(super) fn leave_chat(&mut self) -> Result<()> {
        self.jump = !self.preview.matches.is_empty();
        self.load_messages()
    }

    /// Scrolls the conversation above the text field. Returns whether the key does that.
    pub(super) fn scrolls_chat(&mut self, code: KeyCode) -> bool {
        let page = (self.shown.area.height as isize - 1).max(1);
        let lines = match code {
            KeyCode::Up => -1,
            KeyCode::Down => 1,
            KeyCode::PageUp => -page,
            KeyCode::PageDown => page,
            _ => return false,
        };
        self.scroll_by(lines);
        true
    }

    /// Takes in what the agent does now: whether what you type answers it, and why it would wait.
    pub(super) fn refresh_chat(&mut self) {
        let Dialog::Reply(reply) = &self.dialog else { return };
        let key = reply.session().to_string();
        let sending = self.is_sending(&key);
        let agent = self.agents.iter().find(|a| a.key() == key);
        let phase = agent.map(Agent::phase);
        let id = agent.and_then(|a| a.id.clone());
        let asks = !sending && agent.is_some_and(|a| a.request.is_none() && reply::can_answer(a));
        let in_words = agent.is_some_and(reply::asks_in_words);
        let Dialog::Reply(reply) = &mut self.dialog else { return };
        reply.keep_up(id, asks);
        reply.waits = match phase {
            _ if !reply.is_message() => None,
            _ if sending => Some(WORKING),
            Some(Phase::Working) => Some(WORKING),
            Some(Phase::NeedsInput) if in_words => None,
            Some(Phase::NeedsInput) => Some("It needs your answer first. This waits."),
            _ => None,
        };
    }

    /// After an answer that did not arrive, the text that is back in the field is still that answer.
    pub(super) fn answers_again(&mut self, answer: &Answer) {
        if let Dialog::Reply(reply) = &mut self.dialog
            && reply.is_open_to(&answer.session)
            && answer.is_reply()
        {
            reply.asked = true;
        }
        self.refresh_chat();
    }
}

const WORKING: &str = "It is working. This waits until it is done.";
