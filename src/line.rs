//! Messages that wait in line: dogwatch sends each one when its agent has finished.
//!
//! Every message is a file of its own, so that it is still there after quitting. A lock on the
//! file keeps another dogwatch from sending it while it is being sent or changed here.

use super::{Action, App, Dialog, Notice};
use crate::agents::{Agent, Phase};
use crate::archive::{create_private_dir, replace};
use crate::index::Message;
use crate::reply::{self, Answer, Busy};
use crate::transcript::Role;
use anyhow::{Context, Result};
use chrono::{DateTime, Duration, Local};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// How long an agent has to be done. Claude Code calls it done for a moment before it notices
/// that the agent asked something at the end. It also leaves you time to change the message.
const SETTLED: Duration = Duration::seconds(5);

struct Waiting {
    /// The key of its conversation.
    to: String,
    text: String,
    /// Since when the agent has been done.
    done: Option<DateTime<Local>>,
    /// Why it could not be sent. It is not tried again by itself.
    failed: Option<String>,
    /// Whether it has a file.
    saved: bool,
}

/// The messages in line, one for each conversation at most.
#[derive(Default)]
pub struct Line {
    /// `None` keeps them only until dogwatch quits.
    folder: Option<PathBuf>,
    waiting: Vec<Waiting>,
    /// The ones being sent or changed here, with their locked files.
    held: HashMap<String, Option<File>>,
}

pub fn default_folder() -> Option<PathBuf> {
    Some(dirs::data_dir()?.join("dogwatch").join("waiting"))
}

impl Line {
    pub fn open(folder: Option<PathBuf>) -> Line {
        let mut line = Line { folder, ..Default::default() };
        line.refresh();
        line
    }

    fn file(&self, to: &str) -> Option<PathBuf> {
        // The name comes from Claude Code, and must not lead out of the folder.
        let plain = !to.is_empty() && to.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        Some(self.folder.as_ref().filter(|_| plain)?.join(format!("{to}.txt")))
    }

    fn get(&self, to: &str) -> Option<&Waiting> {
        self.waiting.iter().find(|w| w.to == to)
    }

    fn is_held(&self, to: &str) -> bool {
        self.held.contains_key(to)
    }

    /// Takes in what another dogwatch added, changed or sent.
    fn refresh(&mut self) {
        let Some(Ok(files)) = self.folder.as_ref().map(fs::read_dir) else { return };
        let mut found = HashMap::new();
        for path in files.flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "txt")) {
            if let (Some(to), Ok(text)) =
                (path.file_stem().and_then(|n| n.to_str()), fs::read_to_string(&path))
                && !text.trim().is_empty()
            {
                found.insert(to.to_string(), text);
            }
        }
        let held = &self.held;
        self.waiting.retain(|w| !w.saved || held.contains_key(&w.to) || found.contains_key(&w.to));
        for (to, text) in found {
            match self.waiting.iter_mut().find(|w| w.to == to) {
                Some(w) if held.contains_key(&to) || w.text == text => {}
                Some(w) => (w.text, w.done, w.failed, w.saved) = (text, None, None, true),
                None => self.waiting.push(Waiting { to, text, done: None, failed: None, saved: true }),
            }
        }
    }

    /// Puts a message in line, in the place of the one that is there. It waits even if that
    /// cannot be saved.
    fn put(&mut self, to: &str, text: &str) -> Result<()> {
        self.waiting.retain(|w| w.to != to);
        let saved = match (self.file(to), &self.folder) {
            (Some(file), Some(folder)) => create_private_dir(folder)
                .and_then(|()| replace(&file, |f| f.write_all(text.as_bytes())))
                .map(|()| true),
            _ => Ok(false),
        };
        // Only now, so that no other dogwatch gets the old message in between.
        self.held.remove(to);
        let is_saved = matches!(saved, Ok(true));
        let (to, text) = (to.to_string(), text.to_string());
        self.waiting.push(Waiting { to, text, done: None, failed: None, saved: is_saved });
        saved.map(|_| ())
    }

    /// Takes a message to send or change it here. Returns whether that worked: another
    /// dogwatch can have it.
    fn hold(&mut self, to: &str) -> bool {
        let Some(w) = self.get(to) else { return false };
        if self.is_held(to) {
            return true;
        }
        let file = match self.file(to).filter(|_| w.saved) {
            Some(path) => match lock(&path, &w.text) {
                Some(file) => Some(file),
                None => return false,
            },
            None => None,
        };
        self.held.insert(to.to_string(), file);
        true
    }

    /// Lets go of a message, which stays in line.
    fn release(&mut self, to: &str, failed: Option<String>) {
        self.held.remove(to);
        if let Some(w) = self.waiting.iter_mut().find(|w| w.to == to) {
            (w.done, w.failed) = (None, failed);
        }
    }

    /// Takes a message out of the line for good.
    fn remove(&mut self, to: &str) {
        // Another message can have come in its place, which was not sent.
        let same = |path: &PathBuf| {
            self.get(to).is_none_or(|w| fs::read_to_string(path).is_ok_and(|now| now == w.text))
        };
        if let Some(path) = self.file(to).filter(same) {
            let _ = fs::remove_file(path);
        }
        self.held.remove(to);
        self.waiting.retain(|w| w.to != to);
    }
}

/// Locks a message, unless another dogwatch has it or changed it.
fn lock(path: &Path, text: &str) -> Option<File> {
    let mut file = File::open(path).ok()?;
    file.try_lock().ok()?;
    // It can have been sent or replaced before the lock was there.
    let mut locked = String::new();
    file.read_to_string(&mut locked).ok()?;
    (locked == text && fs::read_to_string(path).is_ok_and(|now| now == text)).then_some(file)
}

impl App {
    /// Sends a message to an agent, by its key in the list: now if the agent is free, and when it
    /// has finished otherwise. It goes after a message that waits there already.
    pub fn write(&mut self, key: &str, text: String) -> Action {
        let text = text.trim().to_string();
        if text.is_empty() {
            return Action::None;
        }
        // You are changing the message that waits there, or writing one.
        if let Dialog::Reply(reply) = &mut self.dialog
            && reply.session() == key
            && reply.is_message()
        {
            join(&mut reply.text, &text);
            return self.say("Added to what you are writing.".into());
        }
        let answer = match self.agent(key) {
            Some(agent) => match Answer::message(agent, text) {
                Some(answer) => answer,
                None => return self.fail("It is open in another terminal. Write to it there.".into()),
            },
            None => Answer::past(key.to_string(), text),
        };
        self.send(answer)
    }

    fn agent(&self, key: &str) -> Option<&Agent> {
        self.agents.iter().find(|a| a.key() == key)
    }

    /// Puts a message in line if its agent is not free. Returns whether to send it now.
    pub(super) fn line_up(&mut self, answer: &mut Answer) -> bool {
        if answer.is_reply() {
            return true;
        }
        let key = answer.session.clone();
        // One that is held is being changed, or is on its way already.
        let held = self.line.is_held(&key);
        if !held && self.line.get(&key).is_some() {
            // Another dogwatch can have sent or changed it, or be sending it now.
            self.line.refresh();
            if self.line.get(&key).is_some() && !self.line.hold(&key) {
                self.keep(&key, &answer.typed);
                self.fail(
                    "Not sent: another dogwatch is sending a message to it. Press r to try again.".into(),
                );
                return false;
            }
        }
        let waits_already = self.line.get(&key).map(|w| w.text.clone());
        let known = waits_already.is_some();
        if let Some(mut first) = waits_already.filter(|_| !held) {
            join(&mut first, &answer.typed);
            answer.typed = first;
        }
        let asleep = |a: &Agent| !matches!(a.phase(), Phase::Working | Phase::NeedsInput);
        let free = self.agent(&key).is_none_or(asleep) && !self.is_sending(&key) && !self.busy.contains(&key);
        if free && !known {
            return true;
        }
        let saved = self.line.put(&key, &answer.typed);
        self.preview_version += 1;
        if let Err(e) = saved {
            self.tell(Notice::error(format!("It waits, but only until you quit: {e:#}")));
        } else if !free {
            self.tell(Notice::done("In line. It goes out when the agent finishes."));
        }
        if free && !self.line.hold(&key) {
            self.say("Another dogwatch is sending the message that waits.".into());
            return false;
        }
        free
    }

    /// Sends the next message whose agent has finished.
    pub fn next_in_line(&mut self) -> Action {
        let mut next = None;
        for i in 0..self.line.waiting.len() {
            let w = &self.line.waiting[i];
            let agent = self.agent(&w.to).filter(|a| reply::has_finished(a) && reply::can_take(a));
            // One that you are changing is held. What you write next goes out after this one.
            let taken = self.is_answering(&w.to)
                || w.failed.is_some()
                || self.line.is_held(&w.to)
                || self.is_sending(&w.to)
                || self.busy.contains(&w.to);
            let agent = agent.filter(|_| !taken);
            let since = agent.map(|_| w.done.unwrap_or(self.now));
            if let (None, Some(agent), Some(since)) = (&next, agent, since)
                && self.now - since >= SETTLED
            {
                next = Answer::message(agent, w.text.clone()).map(Answer::once_done);
            }
            self.line.waiting[i].done = since;
        }
        let Some(answer) = next.filter(|a| self.line.hold(&a.session)) else { return Action::None };
        if let Err(e) = self.show_sent(&answer) {
            self.replied(answer, Err(e));
            return Action::None;
        }
        // What you type from now on no longer answers the question that this one followed.
        self.refresh_chat();
        Action::Reply(answer, None)
    }

    /// Whether you are answering an agent. An empty text field is no answer yet.
    fn is_answering(&self, key: &str) -> bool {
        matches!(&self.dialog, Dialog::Reply(reply) if reply.session() == key
            && !reply.is_message()
            && !(reply.is_open_to(key) && reply.text.trim().is_empty()))
    }

    /// Takes in how a message fared that was to be sent. Returns whether it was one of the line.
    pub(super) fn line_moved(&mut self, answer: &Answer, result: &Result<()>) -> bool {
        let key = &answer.session;
        let again = result.as_ref().is_err_and(|e| e.is::<Busy>()) && !answer.is_reply();
        if !self.line.is_held(key) {
            let later = self.line.get(key).map(|w| w.text.clone());
            if result.is_ok() || answer.is_reply() || !again && later.is_none() {
                return false;
            }
            let mut text = answer.typed.clone();
            if let Some(later) = later {
                join(&mut text, &later);
            }
            let _ = self.line.put(key, &text);
            if let Err(e) = result.as_ref().map_err(|e| format!("{e:#}"))
                && !again
            {
                self.line.release(key, Some(e.clone()));
                self.tell(Notice::error(format!("Not sent: {e}")));
                return true;
            }
            // It was free on screen, and got work in the meantime.
            self.tell(Notice::brief("It is at work again, so your message waits in line."));
            return true;
        }
        match result {
            Ok(()) => {
                self.line.remove(key);
                let name = self.items.iter().find(|i| i.key == *key).map(|i| i.name.replace('\n', " "));
                self.tell(Notice::done(format!("Sent to {}.", name.as_deref().unwrap_or("the agent"))));
            }
            Err(_) if again => self.line.release(key, None),
            Err(e) => {
                self.line.release(key, Some(format!("{e:#}")));
                self.tell(Notice::error(format!("Not sent: {e:#}")));
            }
        }
        true
    }

    pub(super) fn refresh_line(&mut self) {
        self.line.refresh();
    }

    /// Takes the message that waits for a conversation, to change it. `Err` if another
    /// dogwatch has it.
    pub(super) fn take_from_line(&mut self, key: &str) -> Result<Option<String>> {
        let Some(text) = self.line.get(key).map(|w| w.text.clone()) else { return Ok(None) };
        self.line
            .hold(key)
            .then_some(Some(text))
            .context("Another dogwatch is sending the message that waits.")
    }

    /// Takes the message that you were changing out of the line.
    pub(super) fn leave_line(&mut self, key: &str) -> bool {
        let was_there = self.line.is_held(key);
        if was_there {
            self.line.remove(key);
            self.preview_version += 1;
        }
        was_there
    }

    /// The message that waits for a conversation, unless it is on its way.
    pub fn in_line(&self, key: &str) -> Option<&str> {
        self.line.get(key).filter(|_| !self.line.is_held(key)).map(|w| w.text.as_str())
    }

    /// Whether an agent that finished goes on by itself, with a message that waits for it.
    pub fn goes_on(&self, agent: &Agent) -> bool {
        let key = agent.key();
        reply::has_finished(agent)
            && self.line.get(&key).is_some_and(|w| w.failed.is_none())
            && (!self.line.is_held(&key) || self.is_sending(&key))
            && !self.is_answering(&key)
    }

    /// How many messages wait for agents.
    pub fn in_line_count(&self) -> usize {
        self.agents.iter().filter(|a| self.line.get(&a.key()).is_some()).count()
    }

    /// The message that waits for the selected conversation, and what it waits for.
    pub fn next_here(&self) -> Option<(Message, String)> {
        let item = self.current().filter(|_| self.preview.to_end)?;
        let text = self.in_line(&item.key)?.to_string();
        let phase = item.agent.as_ref().map(Agent::phase);
        let goes_on = item.agent.as_ref().is_some_and(|a| self.goes_on(a));
        let r = if self.chatting() { "esc, then r" } else { "r" };
        let failed = self.line.get(&item.key).and_then(|w| w.failed.as_ref());
        let why = match (failed, phase) {
            (Some(e), _) => format!("Not sent: {e}. Press {r} to try again."),
            (_, Some(Phase::Working)) => format!("Sent when Claude finishes. Press {r} to change it."),
            _ if goes_on => format!("Sent in a moment. Press {r} to change it."),
            (_, Some(Phase::NeedsInput)) => "Waits until Claude has your answer and finishes.".into(),
            _ => format!("Not sent yet. Press {r} to send it."),
        };
        Some((Message { id: i64::MAX, role: Role::User, text }, why))
    }
}

/// Adds to a message, as a paragraph of its own.
pub(super) fn join(text: &mut String, more: &str) {
    text.truncate(text.trim_end().len());
    if !text.is_empty() {
        text.push_str("\n\n");
    }
    text.push_str(more);
}

#[cfg(test)]
#[path = "line_tests.rs"]
mod tests;
