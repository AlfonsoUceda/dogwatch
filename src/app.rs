//! What the screen shows and how keys change it. Nothing here touches the terminal.

use crate::agents::{self, Agent, Phase};
use crate::ask::{self, Answer, Step};
use crate::changes::{Changes, Target};
use crate::index::{Index, Message, Session};
use crate::open;
use crate::pins::{self, Pin};
use crate::prompts;
use crate::pulls::{Pull, Wanted};
use crate::reply::{self, Next, Reply};
use crate::skills::{self, Skill};
use crate::transcript::{Role, without_worktree};
use crate::ui::folder;
use crate::usage::Screen;
use anyhow::{Context, Result};
use chrono::{DateTime, Local, TimeZone};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "select.rs"]
pub mod select;

use select::{Place, Selection, Shown};

/// This file exists next to the index while the agents are grouped by project.
const BY_PROJECT: &str = "by-project";
/// Id of a message that only its pin still has. The index counts from one.
const PIN_ONLY: i64 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    NeedsYou,
    Working,
    Idle,
    Elsewhere,
    Finished,
    History,
}

/// One entry of the left pane.
#[derive(Debug, Clone)]
pub struct Item {
    /// Same for an agent and for its session in the history, so that the selection
    /// stays on a conversation while it moves between groups.
    pub key: String,
    pub group: Group,
    /// Title of the project it is listed under, when the agents are grouped by project.
    pub project: Option<String>,
    pub name: String,
    pub cwd: String,
    pub time: String,
    pub hits: usize,
    pub agent: Option<Agent>,
    pub session: Option<Session>,
    /// The message it stands for, on the screen with the pinned messages.
    pub pin: Option<Pin>,
}

pub struct Search {
    pub query: String,
    /// Only sessions of this directory.
    pub project: Option<String>,
}

pub enum Dialog {
    None,
    Help,
    /// Holds the agent itself: the list can move while the question is open.
    Stop {
        id: String,
        name: String,
    },
    /// Holds the pin itself, for the same reason.
    Unpin(Pin),
    NewAgent {
        prompt: String,
        dirs: Vec<String>,
        dir: usize,
        saved: Vec<String>,
        /// What was typed before going through the saved prompts.
        draft: String,
        /// Position among the suggested skills.
        skill: usize,
    },
    Reply(Box<Reply>),
    Logs {
        id: String,
        name: String,
        /// `None` until Claude Code has given them.
        text: Option<Result<String, String>>,
        /// First visible line. The view keeps it within the text.
        top: usize,
    },
}

#[derive(Default)]
pub struct Preview {
    pub messages: Vec<Message>,
    pub matches: Vec<i64>,
    /// Position in `matches` of the one being looked at.
    pub current: usize,
    /// Claude Code deleted this session, and the archive has it.
    pub archived: bool,
    /// The ones that are pinned.
    pub pinned: Vec<i64>,
    /// Only the pin still has this message, not the conversation.
    pub pin_only: bool,
}

/// One question and what came of it.
pub struct Exchange {
    pub question: String,
    pub steps: Vec<String>,
    /// The answer as Claude wrote it, which a follow-up question sends back.
    pub raw: String,
    /// `None` while Claude is still looking.
    pub answer: Option<Result<Answer, String>>,
}

/// The conversation about the history. It stays when the screen is left.
#[derive(Default)]
pub struct Ask {
    pub input: String,
    pub talk: Vec<Exchange>,
    /// First visible line; `None` shows the latest question and what follows.
    pub scroll: Option<usize>,
}

impl Ask {
    pub fn running(&self) -> bool {
        self.talk.last().is_some_and(|e| e.answer.is_none())
    }

    /// Sessions behind the latest answer.
    fn sources(&self) -> &[String] {
        match self.talk.last().map(|e| &e.answer) {
            Some(Some(Ok(answer))) => &answer.sources,
            _ => &[],
        }
    }
}

/// Work for the event loop, which owns the terminal.
pub enum Action {
    None,
    Quit,
    Stop(String),
    /// With the past session that it continues, if it is for one.
    Reply(reply::Answer, Option<Session>),
    /// Start a background agent, with the prompt to give back if that fails.
    Start(Command, String),
    Logs(String),
    Ask {
        question: String,
        earlier: Vec<(String, String)>,
    },
    StopAsking,
    Copy(String),
    /// Show an address in the browser.
    Browse(String),
    /// Lend the terminal to Claude Code. Only the key for that leads here.
    Open(Command),
}

pub struct App {
    pub claude: PathBuf,
    pub index: Index,
    pub now: DateTime<Local>,
    pub home: String,
    pub launch_dir: String,
    /// The file with the saved prompts.
    pub prompts: Option<PathBuf>,
    /// The file with the pinned messages, and what it holds.
    pub pins_file: Option<PathBuf>,
    pub pins: Vec<Pin>,
    /// The skills read last, and the folder they are for.
    skills: Option<(String, Result<Vec<Skill>, String>)>,

    pub agents: Vec<Agent>,
    pub agents_error: Option<String>,
    /// The pull requests of the agents that have one, by the key of the agent.
    pub pulls: HashMap<String, Pull>,
    pub indexing: bool,
    pub items: Vec<Item>,
    pub past: usize,
    pub selected: usize,
    /// Whether the agents have been listed, or failed to be.
    pub listed: bool,
    /// Whether the agents are grouped by project instead of by state.
    pub by_project: bool,
    /// Whether the left pane lists the past sessions instead of the agents.
    pub history: bool,
    /// Whether the left pane lists the pinned messages. It can be above the history.
    pub pinned: bool,
    /// The past session continued last. Once it runs, it is found among the agents.
    opened: Option<String>,
    /// What was selected on each screen that the current one covers.
    covered: Vec<Option<String>>,
    pub search: Option<Search>,
    /// Whether the screen shows the questions instead of a conversation.
    pub asking: bool,
    pub ask: Ask,
    /// Set while the usage screen is shown.
    pub usage: Option<Screen>,
    /// The list below the usage, which can change to show a session: whether it is the
    /// history, what is selected, and what it covers.
    below_usage: (bool, Option<String>, Vec<Option<String>>),
    pub dialog: Dialog,
    /// An answer that could not be delivered, and the session it was for.
    pub unsent: Option<(String, String)>,
    /// The prompt of an agent that could not be started.
    unstarted: Option<String>,
    /// Whether to select the agent being started. Any key in the meantime turns it off.
    follow: bool,
    /// The id of that agent, until it is in the list.
    awaited: Option<String>,
    /// Whether the keys go to the conversation in the right pane. Works on every screen.
    pub reading: bool,
    pub notice: Option<String>,

    pub preview: Preview,
    /// Changes whenever the preview does, so the view knows when to lay it out again.
    pub preview_version: u64,
    /// First visible line; `None` follows the end of the conversation.
    pub scroll: Option<usize>,
    /// Set to make the view scroll to the current match.
    pub jump: bool,
    /// What is chosen in the conversation, to copy it.
    pub selection: Option<Selection>,
    /// Set to make the view scroll to what is chosen.
    pub reveal: bool,
    pub shown: Shown,
    /// The character where the mouse button went down, until it goes up.
    pub pressed: Option<(Place, Place)>,
    /// Where the mouse was dragged to.
    pointer: (u16, u16),
    /// A message outside of the usual part of a conversation that was asked for.
    around: Option<i64>,

    /// Whether the right pane shows what an agent changed instead of what it said.
    pub diff: bool,
    /// The changes read last, and whose they are.
    changes: Option<(Target, Result<Changes, String>)>,
    pub changes_version: u64,
    pub changes_top: usize,
    /// Set to make the view go to the next or the previous file.
    pub file_step: Option<isize>,
}

impl App {
    pub fn new(claude: PathBuf, index: Index, home: String, launch_dir: String) -> App {
        let by_project = index.folder.join(BY_PROJECT).exists();
        App {
            claude,
            index,
            now: Local::now(),
            home,
            launch_dir,
            prompts: None,
            pins_file: None,
            pins: Vec::new(),
            skills: None,
            agents: Vec::new(),
            agents_error: None,
            pulls: HashMap::new(),
            indexing: true,
            items: Vec::new(),
            past: 0,
            selected: 0,
            listed: false,
            by_project,
            history: false,
            pinned: false,
            opened: None,
            covered: Vec::new(),
            search: None,
            asking: false,
            ask: Ask::default(),
            usage: None,
            below_usage: Default::default(),
            dialog: Dialog::None,
            unsent: None,
            unstarted: None,
            follow: false,
            awaited: None,
            reading: false,
            notice: None,
            preview: Preview::default(),
            preview_version: 0,
            scroll: None,
            jump: false,
            selection: None,
            reveal: false,
            shown: Shown::default(),
            pressed: None,
            pointer: (0, 0),
            around: None,
            diff: false,
            changes: None,
            changes_version: 0,
            changes_top: 0,
            file_step: None,
        }
    }

    pub fn current(&self) -> Option<&Item> {
        self.items.get(self.selected)
    }

    pub fn query(&self) -> &str {
        self.search.as_ref().map_or("", |s| &s.query)
    }

    pub fn count(&self, phase: Phase) -> usize {
        self.agents.iter().filter(|a| a.phase() == phase).count()
    }

    pub fn set_agents(&mut self, listed: Result<Vec<Agent>>) -> Result<()> {
        self.listed = true;
        match listed {
            Ok(agents) => {
                self.agents = agents;
                self.agents_error = None;
                let new = self.agents.iter().find(|a| a.id.is_some() && a.id == self.awaited);
                if let Some(key) = new.map(Agent::key) {
                    self.awaited = None;
                    // It was started from the history, but it is listed with the agents.
                    if std::mem::take(&mut self.history) {
                        self.covered.pop();
                    }
                    return self.reload_at(Some(key));
                }
            }
            // Keep the last known agents, and say that they may be out of date.
            Err(e) => self.agents_error = Some(format!("{e:#}")),
        }
        self.reload()
    }

    /// Rebuilds the list from the agents and the index, keeping the selection.
    pub fn reload(&mut self) -> Result<()> {
        if let Some(usage) = &mut self.usage {
            usage.load(&self.index, &self.agents)?;
        }
        let key = self.current().map(|i| i.key.clone());
        self.reload_at(key)
    }

    fn reload_at(&mut self, key: Option<String>) -> Result<()> {
        let query = self.query().to_string();
        let sessions = self.index.search(&query)?;
        let mut by_id: HashMap<&str, &Agent> = HashMap::new();
        for a in self.agents.iter().rev() {
            if let Some(id) = &a.session_id {
                by_id.insert(id, a);
            }
        }

        // A past session that was continued is an agent now, so follow it there.
        let browsing = self.history && self.search.is_none() && !self.asking && !self.pinned;
        if browsing
            && self.opened.as_ref().is_some_and(|o| key.as_ref() == Some(o) && by_id.contains_key(o.as_str()))
        {
            self.history = false;
            self.opened = None;
            self.covered.pop();
        }

        let mut items = Vec::new();
        if self.asking {
            for id in self.ask.sources() {
                if let Some(s) = self.index.by_id(id)? {
                    items.push(self.session_item(s, by_id.get(id.as_str()).copied(), 0));
                }
            }
        } else if self.pinned {
            for pin in self.pins.iter().rev() {
                let time = self.date(pin.at);
                let item = match self.index.by_id(&pin.session)? {
                    Some(s) => self.session_item(s, by_id.get(pin.session.as_str()).copied(), 0),
                    None => Item {
                        key: pin.session.clone(),
                        group: Group::History,
                        project: None,
                        name: pin.title.clone(),
                        cwd: pin.cwd.clone(),
                        time: String::new(),
                        hits: 0,
                        agent: None,
                        session: None,
                        pin: None,
                    },
                };
                items.push(Item { time, pin: Some(pin.clone()), ..item });
            }
        } else if let Some(search) = &self.search {
            let hits = self.index.hits(&query)?;
            for s in sessions {
                if search.project.as_ref().is_some_and(|p| p != without_worktree(&s.cwd)) {
                    continue;
                }
                let agent = by_id.get(s.id.as_str()).copied();
                let hits = hits.get(&s.row).copied().unwrap_or(0);
                items.push(self.session_item(s, agent, hits));
            }
        } else {
            let mut seen: HashMap<String, Session> = HashMap::new();
            let mut past = Vec::new();
            for s in sessions {
                if by_id.contains_key(s.id.as_str()) {
                    seen.entry(s.id.clone()).or_insert(s);
                } else {
                    past.push(s);
                }
            }
            self.past = past.len();
            if self.history {
                items.extend(past.into_iter().map(|s| self.session_item(s, None, 0)));
            }
            for a in self.agents.iter().filter(|_| !self.history) {
                let session = a.session_id.as_ref().and_then(|id| seen.get(id)).cloned();
                let title = session.as_ref().map(|s| s.title.clone()).filter(|t| !t.is_empty());
                items.push(Item {
                    key: a.key(),
                    group: group(a),
                    project: None,
                    name: a.name.clone().or(title).unwrap_or_else(|| "(unnamed)".into()),
                    cwd: a.cwd.clone(),
                    time: self.since(a.started_at),
                    hits: 0,
                    agent: Some(a.clone()),
                    session,
                    pin: None,
                });
            }
            if self.by_project {
                group_by_project(&mut items);
            } else {
                items.sort_by_key(|i| i.group);
            }
        }
        // A conversation can have several pins, so its key is not enough to tell them apart.
        let pin = self.current().and_then(|i| i.pin.clone());
        self.items = items;
        let find = |pin: Option<&Pin>| {
            let same_pin = |i: &Item| match (pin, &i.pin) {
                (Some(a), Some(b)) => a.same(b),
                _ => pin.is_none(),
            };
            key.as_ref().and_then(|k| self.items.iter().position(|i| i.key == *k && same_pin(i)))
        };
        // Once it is unpinned, the next one takes its place instead of another of its conversation.
        let same = find(pin.as_ref().filter(|_| self.pinned));
        self.selected = same.unwrap_or(self.selected.min(self.items.len().saturating_sub(1)));
        self.load_preview(same.is_some())
    }

    /// A session from the history, or found by searching or asking, which can also be a live agent.
    fn session_item(&self, s: Session, agent: Option<&Agent>, hits: usize) -> Item {
        let live = agent.is_some_and(Agent::is_running);
        Item {
            key: s.id.clone(),
            group: agent.map_or(Group::History, group),
            project: None,
            name: agent.and_then(|a| a.name.clone()).unwrap_or_else(|| s.title.clone()),
            cwd: s.cwd.clone(),
            time: if live { "now".into() } else { self.date(s.updated_at) },
            hits,
            agent: agent.cloned(),
            session: Some(s),
            pin: None,
        }
    }

    /// Goes back to the screen below this one. What was selected here stays selected if it is
    /// listed there too.
    fn uncover(&mut self) -> Result<()> {
        let here = self.current().map(|i| i.key.clone());
        let before = self.covered.pop().flatten();
        self.scroll = None;
        self.reload_at(here.clone())?;
        if here.is_none() || self.current().map(|i| &i.key) != here.as_ref() {
            self.selected = 0;
            self.reload_at(before)?;
        }
        Ok(())
    }

    fn toggle_pinned(&mut self) -> Result<()> {
        self.pinned = !self.pinned;
        if !self.pinned {
            self.reading = false;
            return self.uncover();
        }
        self.cover();
        self.read_pins();
        self.search_again()
    }

    /// Another dogwatch can change the pins, so this also runs when their screen opens.
    pub fn read_pins(&mut self) {
        match self.pins_file.as_deref().map_or(Ok(Vec::new()), pins::read) {
            Ok(pins) => self.pins = pins,
            Err(e) => self.notice = Some(format!("{e:#}")),
        }
    }

    /// Which of these messages of the selected conversation are pinned.
    fn pinned_among(&self, messages: &[Message]) -> Result<Vec<i64>> {
        let Some(session) = self.current().and_then(|i| i.session.as_ref()) else { return Ok(Vec::new()) };
        pins::among(&self.pins, &self.index, &session.id, session.row, messages)
    }

    /// Pins the chosen message, or unpins it.
    fn pin_message(&mut self) -> Result<()> {
        if self.preview.pin_only {
            self.ask_to_unpin();
            return Ok(());
        }
        let Some((item, session)) = self.current().and_then(|i| Some((i, i.session.as_ref()?))) else {
            return Ok(());
        };
        let Some(message) = self.chosen_message() else {
            self.say("Choose one of Claude's messages with ← and → first.".into());
            return Ok(());
        };
        if message.role != Role::Assistant {
            self.say("Only Claude's messages can be pinned.".into());
            return Ok(());
        }
        let alike = self.index.same_text(session.row, &message.text)?;
        let pin = Pin {
            session: session.id.clone(),
            text: message.text.clone(),
            repeat: alike.iter().position(|id| *id == message.id).unwrap_or(0),
            title: item.name.clone(),
            cwd: item.cwd.clone(),
            at: self.now.timestamp_millis(),
        };
        if self.preview.pinned.contains(&message.id) {
            return self.unpin(&pin);
        }
        if self.change_pins(|path| pins::add(path, &pin))? {
            self.say("Pinned. Press m in the list to see your pinned messages.".into());
        }
        Ok(())
    }

    /// What `m` does to the chosen message, if anything.
    pub fn pin_hint(&self) -> Option<&'static str> {
        let id = self.chosen_message().filter(|m| m.role == Role::Assistant)?.id;
        Some(if self.preview.pinned.contains(&id) { "unpin" } else { "pin" })
    }

    fn ask_to_unpin(&mut self) {
        if let Some(pin) = self.current().and_then(|i| i.pin.clone()) {
            self.dialog = Dialog::Unpin(pin);
        }
    }

    fn unpin(&mut self, pin: &Pin) -> Result<()> {
        // On the screen with the pins, it leaves the list, so go back there.
        if self.current().and_then(|i| i.pin.as_ref()).is_some_and(|p| p.same(pin)) {
            self.reading = false;
        }
        if self.change_pins(|path| pins::remove(path, pin))? {
            self.say("Unpinned.".into());
        }
        Ok(())
    }

    /// Returns whether it worked. If not, the notice says why.
    fn change_pins(&mut self, change: impl FnOnce(&Path) -> Result<Vec<Pin>>) -> Result<bool> {
        let path = self.pins_file.as_deref().context("no data directory for this user");
        match path.and_then(change) {
            Ok(pins) => self.pins = pins,
            Err(e) => {
                self.say(format!("{e:#}"));
                return Ok(false);
            }
        }
        self.reload()?;
        Ok(true)
    }

    fn cover(&mut self) {
        self.covered.push(self.current().map(|i| i.key.clone()));
        self.reading = false;
    }

    fn toggle_history(&mut self) -> Result<()> {
        self.history = !self.history;
        self.opened = None;
        if !self.history {
            self.reading = false;
            return self.uncover();
        }
        self.cover();
        self.search_again()
    }

    /// Selects a session on the screen that lists it: with the agents, or in the history.
    /// Returns whether there is one.
    pub fn show(&mut self, id: &str) -> Result<bool> {
        let find = |app: &App| app.items.iter().position(|i| i.session.as_ref().is_some_and(|s| s.id == id));
        if find(self).is_none() {
            self.toggle_history()?;
            if find(self).is_none() {
                self.toggle_history()?;
                return Ok(false);
            }
        }
        if let Some(i) = find(self) {
            self.select(i)?;
        }
        Ok(true)
    }

    /// Selects the first session of the next day in the history, or of this or the previous one.
    fn select_day(&mut self, forward: bool) -> Result<()> {
        let day = |i: usize| self.items[i].session.as_ref().map(|s| self.day(s.updated_at));
        let at = self.selected;
        let to = if forward {
            (at + 1..self.items.len()).find(|&i| day(i) != day(at)).unwrap_or(at)
        } else {
            let last = at.saturating_sub(1);
            (0..last).rev().find(|&i| day(i) != day(last)).map_or(0, |i| i + 1)
        };
        self.select(to)
    }

    fn load_preview(&mut self, same: bool) -> Result<()> {
        let row = self.current().and_then(|i| i.session.as_ref()).map(|s| s.row);
        let matches = match row {
            Some(row) => self.index.matches(row, self.query())?,
            None => Vec::new(),
        };
        if !same {
            self.scroll = None;
            (self.selection, self.pressed, self.around) = (None, None, None);
        }
        // Stay on the match being looked at while the conversation grows.
        let current =
            if same && matches.starts_with(&self.preview.matches) && !self.preview.matches.is_empty() {
                self.preview.current
            } else {
                self.jump = !matches.is_empty();
                0
            };
        let pin = self.current().and_then(|i| i.pin.as_ref());
        let target = match (pin, row) {
            (Some(pin), Some(row)) => pin.find(&self.index, row)?,
            _ => None,
        };
        let pin_only = pin.is_some() && target.is_none();
        let arrived = pin.is_some() && (!same || self.preview.pin_only != pin_only);
        let archived = row.map_or(Ok(false), |row| self.index.is_archived(row))?;
        self.preview = Preview { matches, current, archived, pin_only, ..Preview::default() };
        self.load_messages()?;
        if arrived { self.choose_pinned() } else { Ok(()) }
    }

    /// Chooses the message that the selected pin is for, without going to the conversation.
    fn choose_pinned(&mut self) -> Result<()> {
        let (pin, row) = match self.current() {
            Some(Item { pin: Some(pin), session, .. }) => (pin, session.as_ref().map(|s| s.row)),
            _ => return Ok(()),
        };
        let id = row.map_or(Ok(None), |row| pin.find(&self.index, row))?;
        let reading = self.reading;
        self.choose_message(id.unwrap_or(PIN_ONLY))?;
        self.reading = reading;
        Ok(())
    }

    /// Reads the end of the conversation, or the part around what is being looked at.
    fn load_messages(&mut self) -> Result<()> {
        let around = self.around.or(self.preview.matches.get(self.preview.current).copied());
        let item = self.current();
        let pin = item.and_then(|i| i.pin.as_ref()).filter(|_| self.preview.pin_only);
        let messages = match (pin, item.and_then(|i| i.session.as_ref())) {
            (Some(pin), _) => vec![Message { id: PIN_ONLY, role: Role::Assistant, text: pin.text.clone() }],
            (None, Some(session)) => self.index.messages(session.row, around)?,
            (None, None) => Vec::new(),
        };
        self.preview.pinned = if pin.is_some() { vec![PIN_ONLY] } else { self.pinned_among(&messages)? };
        self.preview.messages = messages;
        self.preview_version += 1;
        Ok(())
    }

    fn scroll_to_end(&mut self) -> Result<Action> {
        if self.around.take().is_some() {
            self.load_messages()?;
        }
        self.scroll = Some(usize::MAX);
        Ok(Action::None)
    }

    pub fn showing_changes(&self) -> bool {
        self.diff
            && !self.asking
            && self.usage.is_none()
            && self.search.is_none()
            && !self.pinned
            && self.current().is_some_and(|i| i.agent.is_some())
    }

    /// Whose changes the screen needs, for the event loop to read them.
    pub fn wanted_changes(&self) -> Option<Target> {
        let item = self.current().filter(|_| self.showing_changes())?;
        let transcript = item.session.as_ref().and_then(|s| self.index.transcript(s.row).ok());
        let cwd = item.agent.as_ref()?.cwd.clone();
        Some(Target { key: item.key.clone(), cwd, transcript })
    }

    /// The agents whose pull requests to look for.
    pub fn wanted_pulls(&self) -> Result<Vec<Wanted>> {
        let wanted = self.agents.iter().map(|a| {
            let session = a.session_id.as_ref().map_or(Ok(None), |id| self.index.by_id(id))?;
            Ok(Wanted::new(a, session.and_then(|s| self.index.transcript(s.row).ok())))
        });
        wanted.collect()
    }

    pub fn set_changes(&mut self, target: Target, result: Result<Changes, String>) {
        let same = self.changes.as_ref().is_some_and(|(t, _)| t.key == target.key);
        if !same {
            self.changes_top = 0;
        }
        let new = Some((target, result));
        if self.changes != new {
            self.changes = new;
            self.changes_version += 1;
        }
    }

    /// The changes of the selected agent, once they have been read.
    pub fn changes(&self) -> Option<&Result<Changes, String>> {
        let key = &self.current()?.key;
        self.changes.as_ref().filter(|(target, _)| target.key == *key).map(|(_, result)| result)
    }

    /// How many other agents may have edited the folder that is being compared.
    pub fn neighbours(&self) -> usize {
        let (Some(item), Some(Ok(changes))) = (self.current(), self.changes()) else { return 0 };
        // An agent that moved into a worktree has it for itself.
        if !std::path::Path::new(&item.cwd).starts_with(&changes.folder) {
            return 0;
        }
        self.agents.iter().filter(|a| a.key() != item.key && a.cwd == item.cwd).count()
    }

    fn toggle_changes(&mut self) {
        if self.current().is_some_and(|i| i.agent.is_none()) {
            self.say("Only agents have changes to show, not past sessions.".into());
            return;
        }
        self.diff = !self.diff;
        self.reading = self.diff;
        self.changes_top = 0;
    }

    fn toggle_projects(&mut self) -> Result<()> {
        self.by_project = !self.by_project;
        // Remembered for the next start. If that fails, it still works until then.
        let file = self.index.folder.join(BY_PROJECT);
        let _ = if self.by_project { fs::write(file, "") } else { fs::remove_file(file) };
        self.reload()
    }

    fn select(&mut self, to: usize) -> Result<()> {
        let to = to.min(self.items.len().saturating_sub(1));
        if to != self.selected {
            self.selected = to;
            self.preview = Preview::default();
            self.load_preview(false)?;
        }
        Ok(())
    }

    /// Starts from the top of the results after the query or its scope changed.
    fn search_again(&mut self) -> Result<()> {
        self.items.clear();
        self.selected = 0;
        self.reload()
    }

    fn next_match(&mut self, step: isize) -> Result<()> {
        let n = self.preview.matches.len() as isize;
        if n > 0 {
            self.preview.current = (self.preview.current as isize + step).rem_euclid(n) as usize;
            self.jump = true;
            (self.selection, self.around) = (None, None);
            self.load_messages()?;
        }
        Ok(())
    }

    /// Pasted text never counts as keys, so a newline in it cannot start or open anything.
    pub fn paste(&mut self, text: &str) -> Result<()> {
        // Terminals send the line breaks of a paste as carriage returns.
        let lines = text.replace("\r\n", "\n").replace('\r', "\n");
        let text = crate::transcript::printable(lines.trim_matches('\n')).replace('\n', " ");
        if let Dialog::NewAgent { prompt, skill, .. } = &mut self.dialog {
            prompt.push_str(&text);
            *skill = 0;
        } else if let Dialog::Reply(reply) = &mut self.dialog {
            if reply.typing() {
                reply.text.push_str(&text);
            }
        } else if self.reading {
            // There is no text field next to a conversation.
        } else if let (Dialog::None, true) = (&self.dialog, self.asking) {
            self.ask.input.push_str(&text);
        } else if let (Dialog::None, Some(search)) = (&self.dialog, &mut self.search) {
            search.query.push_str(&text);
            self.search_again()?;
        }
        Ok(())
    }

    /// `page` is how many lines of conversation fit on the screen, `top` the first one shown.
    pub fn key(&mut self, key: KeyEvent, page: usize, top: usize) -> Result<Action> {
        self.notice = None;
        (self.follow, self.awaited) = (false, None);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            return Ok(Action::Quit);
        }
        if !matches!(self.dialog, Dialog::None) {
            return self.dialog_key(key.code, ctrl);
        }

        if let Some(action) = self.select_key(key.code, ctrl, page) {
            return Ok(action);
        }
        if self.reading && (self.asking || self.usage.is_some() || self.search.is_some() || self.pinned) {
            return self.reading_key(key.code, ctrl, page, top);
        }
        if self.asking {
            return self.ask_key(key.code, ctrl, page, top);
        }
        if self.usage.is_some() {
            return self.usage_key(key.code);
        }

        // The same everywhere.
        match key.code {
            KeyCode::PageUp => return Ok(self.scroll_to(top.saturating_sub(page.max(2) - 1))),
            KeyCode::PageDown => return Ok(self.scroll_to(top + page.max(2) - 1)),
            KeyCode::Enter => return self.read(),
            _ => {}
        }
        if self.pinned {
            return self.pins_key(key.code);
        }
        if self.search.is_some() {
            return self.search_key(key.code, ctrl);
        }
        if ctrl {
            return Ok(Action::None);
        }

        match key.code {
            KeyCode::Char('q') => return Ok(Action::Quit),
            KeyCode::Char('?') => self.dialog = Dialog::Help,
            KeyCode::Char('/') => {
                self.cover();
                self.search = Some(Search { query: String::new(), project: None });
                self.search_again()?;
            }
            KeyCode::Char('a') => {
                self.cover();
                self.asking = true;
                self.reload()?;
            }
            KeyCode::Char('u') => {
                let mut usage = Screen::default();
                usage.load(&self.index, &self.agents)?;
                self.usage = Some(usage);
                let selected = self.current().map(|i| i.key.clone());
                self.below_usage = (self.history, selected, self.covered.clone());
                self.reading = false;
            }
            KeyCode::Char('h') => self.toggle_history()?,
            KeyCode::Char('m') if self.reading && !self.showing_changes() => self.pin_message()?,
            KeyCode::Char('m') => self.toggle_pinned()?,
            KeyCode::Tab => self.reading = !self.reading,
            KeyCode::Esc if self.history && !self.reading => self.toggle_history()?,
            KeyCode::Esc if self.history => self.reading = false,
            KeyCode::Esc => (self.reading, self.diff) = (false, false),
            KeyCode::Char('d') => self.toggle_changes(),
            KeyCode::Char('p') if !self.history => self.toggle_projects()?,
            KeyCode::Right if self.showing_changes() => self.file_step = Some(1),
            KeyCode::Left if self.showing_changes() => self.file_step = Some(-1),
            KeyCode::Right if self.history && !self.reading => self.select_day(true)?,
            KeyCode::Left if self.history && !self.reading => self.select_day(false)?,
            KeyCode::Up | KeyCode::Char('k') if self.reading => {
                return Ok(self.scroll_to(top.saturating_sub(1)));
            }
            KeyCode::Down | KeyCode::Char('j') if self.reading => return Ok(self.scroll_to(top + 1)),
            KeyCode::Home | KeyCode::Char('g') if self.reading => return Ok(self.scroll_to(0)),
            KeyCode::End | KeyCode::Char('G') if self.reading && self.showing_changes() => {
                self.changes_top = usize::MAX;
            }
            KeyCode::End | KeyCode::Char('G') if self.reading => return self.scroll_to_end(),
            KeyCode::Up | KeyCode::Char('k') => self.select(self.selected.saturating_sub(1))?,
            KeyCode::Down | KeyCode::Char('j') => self.select(self.selected + 1)?,
            KeyCode::Home | KeyCode::Char('g') => self.select(0)?,
            KeyCode::End | KeyCode::Char('G') => self.select(usize::MAX)?,
            KeyCode::Char('l') => return Ok(self.logs()),
            KeyCode::Char('c') => return Ok(self.open()),
            KeyCode::Char('o') => return Ok(self.browse()),
            KeyCode::Char('x') => self.ask_to_stop(),
            KeyCode::Char('r') => self.reply(),
            KeyCode::Char('n') => {
                let mut dirs = vec![self.launch_dir.clone()];
                dirs.extend(
                    self.current()
                        .map(|i| without_worktree(&i.cwd).to_string())
                        .filter(|d| *d != self.launch_dir),
                );
                let saved = self.prompts.as_deref().map_or(Ok(Vec::new()), prompts::read);
                let saved = saved.unwrap_or_else(|e| {
                    self.notice = Some(format!("{e:#}"));
                    Vec::new()
                });
                let (prompt, draft) = (self.unstarted.take().unwrap_or_default(), String::new());
                self.dialog = Dialog::NewAgent { prompt, dirs, dir: 0, saved, draft, skill: 0 };
            }
            _ => {}
        }
        Ok(Action::None)
    }

    /// Keys for a conversation that was opened from a search, an answer or the usage.
    fn reading_key(&mut self, code: KeyCode, ctrl: bool, page: usize, top: usize) -> Result<Action> {
        match code {
            KeyCode::Char('n') if ctrl => self.next_match(1)?,
            KeyCode::Char('p') if ctrl => self.next_match(-1)?,
            _ if ctrl => {}
            KeyCode::Esc | KeyCode::Tab => self.reading = false,
            KeyCode::Up | KeyCode::Char('k') => return Ok(self.scroll_to(top.saturating_sub(1))),
            KeyCode::Down | KeyCode::Char('j') => return Ok(self.scroll_to(top + 1)),
            KeyCode::PageUp => return Ok(self.scroll_to(top.saturating_sub(page.max(2) - 1))),
            KeyCode::PageDown => return Ok(self.scroll_to(top + page.max(2) - 1)),
            KeyCode::Home | KeyCode::Char('g') => return Ok(self.scroll_to(0)),
            KeyCode::End | KeyCode::Char('G') => return self.scroll_to_end(),
            KeyCode::Char('m') => self.pin_message()?,
            KeyCode::Char('r') => self.reply(),
            KeyCode::Char('c') => return Ok(self.open()),
            KeyCode::Char('?') => self.dialog = Dialog::Help,
            KeyCode::Char('q') => return Ok(Action::Quit),
            _ => {}
        }
        Ok(Action::None)
    }

    /// Shows the selected conversation in the right pane, for the keys to scroll it.
    fn read(&mut self) -> Result<Action> {
        if self.current().is_some() {
            (self.reading, self.diff) = (true, false);
            if self.selection.is_none() {
                self.choose_pinned()?;
            }
        }
        Ok(Action::None)
    }

    fn pins_key(&mut self, code: KeyCode) -> Result<Action> {
        match code {
            KeyCode::Char('q') => return Ok(Action::Quit),
            KeyCode::Char('?') => self.dialog = Dialog::Help,
            KeyCode::Esc | KeyCode::Char('m') => self.toggle_pinned()?,
            KeyCode::Tab => return self.read(),
            KeyCode::Up | KeyCode::Char('k') => self.select(self.selected.saturating_sub(1))?,
            KeyCode::Down | KeyCode::Char('j') => self.select(self.selected + 1)?,
            KeyCode::Home | KeyCode::Char('g') => self.select(0)?,
            KeyCode::End | KeyCode::Char('G') => self.select(usize::MAX)?,
            KeyCode::Char('x') => self.ask_to_unpin(),
            KeyCode::Char('r') => self.reply(),
            KeyCode::Char('c') => return Ok(self.open()),
            _ => {}
        }
        Ok(Action::None)
    }

    fn usage_key(&mut self, code: KeyCode) -> Result<Action> {
        let today = self.now.date_naive();
        let Some(usage) = &mut self.usage else { return Ok(Action::None) };
        match code {
            KeyCode::Char('q') => return Ok(Action::Quit),
            KeyCode::Char('?') => self.dialog = Dialog::Help,
            KeyCode::Esc | KeyCode::Char('u') => {
                if code == KeyCode::Char('u') || !usage.back() {
                    self.usage = None;
                    let (history, selected, covered) = std::mem::take(&mut self.below_usage);
                    if history != self.history {
                        (self.history, self.covered) = (history, covered);
                        self.reload_at(selected)?;
                    }
                }
            }
            KeyCode::Enter => {
                let Some(id) = usage.enter(today) else { return Ok(Action::None) };
                if self.show(&id)? {
                    return self.read();
                }
                return Ok(self.say("It has no conversation to show.".into()));
            }
            _ => usage.key(code, today),
        }
        Ok(Action::None)
    }

    fn search_key(&mut self, code: KeyCode, ctrl: bool) -> Result<Action> {
        let of_selected = self.current().map(|i| without_worktree(&i.cwd).to_string());
        let Some(search) = &mut self.search else { return Ok(Action::None) };
        match code {
            KeyCode::Esc => {
                self.search = None;
                self.uncover()?;
                return Ok(Action::None);
            }
            KeyCode::Tab => search.project = if search.project.is_some() { None } else { of_selected },
            KeyCode::Char('n') if ctrl => return self.next_match(1).map(|()| Action::None),
            KeyCode::Char('p') if ctrl => return self.next_match(-1).map(|()| Action::None),
            KeyCode::Up => return self.select(self.selected.saturating_sub(1)).map(|()| Action::None),
            KeyCode::Down => return self.select(self.selected + 1).map(|()| Action::None),
            _ => {
                if !edit(&mut search.query, code, ctrl) {
                    return Ok(Action::None);
                }
            }
        }
        self.search_again()?;
        Ok(Action::None)
    }

    fn ask_key(&mut self, code: KeyCode, ctrl: bool, page: usize, top: usize) -> Result<Action> {
        let running = self.ask.running();
        match code {
            KeyCode::Esc if running => {
                self.finish_asking(Err("Stopped.".into()))?;
                return Ok(Action::StopAsking);
            }
            KeyCode::Esc => {
                self.asking = false;
                self.uncover()?;
            }
            KeyCode::PageUp => self.ask.scroll = Some(top.saturating_sub(page.max(2) - 1)),
            KeyCode::PageDown => self.ask.scroll = Some(top + page.max(2) - 1),
            KeyCode::Up => self.select(self.selected.saturating_sub(1))?,
            KeyCode::Down => self.select(self.selected + 1)?,
            KeyCode::Char('n') if ctrl && !running => {
                self.ask = Ask::default();
                self.reload()?;
            }
            KeyCode::Enter if running => return Ok(self.say("Still looking. Press esc to stop.".into())),
            KeyCode::Enter if self.ask.input.trim().is_empty() => return self.read(),
            KeyCode::Enter => {
                let question = std::mem::take(&mut self.ask.input).trim().to_string();
                let answered = self.ask.talk.iter().filter(|e| matches!(e.answer, Some(Ok(_))));
                let earlier = answered.map(|e| (e.question.clone(), e.raw.clone())).collect();
                self.ask.talk.push(Exchange {
                    question: question.clone(),
                    steps: Vec::new(),
                    raw: String::new(),
                    answer: None,
                });
                self.ask.scroll = None;
                self.reload()?;
                return Ok(Action::Ask { question, earlier });
            }
            _ => {
                edit(&mut self.ask.input, code, ctrl);
            }
        }
        Ok(Action::None)
    }

    pub fn asking_step(&mut self, step: &Step) {
        let step = step.describe(&self.index);
        if let Some(e) = self.ask.talk.last_mut().filter(|e| e.answer.is_none()) {
            e.steps.push(step);
        }
    }

    pub fn finish_asking(&mut self, result: Result<String, String>) -> Result<()> {
        let Some(e) = self.ask.talk.last_mut().filter(|e| e.answer.is_none()) else { return Ok(()) };
        e.answer = Some(result.map(|raw| {
            let answer = ask::number_sources(&raw, |id| matches!(self.index.by_id(id), Ok(Some(_))));
            e.raw = raw;
            answer
        }));
        if self.asking { self.reload() } else { Ok(()) }
    }

    /// The folder whose skills the screen needs, for the event loop to read them.
    pub fn wanted_skills(&self) -> Option<String> {
        let Dialog::NewAgent { prompt, dirs, dir, .. } = &self.dialog else { return None };
        prompt.starts_with('/').then(|| dirs[*dir].clone())
    }

    pub fn set_skills(&mut self, folder: String, result: Result<Vec<Skill>, String>) {
        self.skills = Some((folder, result));
    }

    /// The skills for the new agent, once they have been read.
    pub fn skills(&self) -> Option<&Result<Vec<Skill>, String>> {
        let folder = self.wanted_skills()?;
        self.skills.as_ref().filter(|(of, _)| *of == folder).map(|(_, result)| result)
    }

    /// The skills that fit what is typed. Empty unless the prompt is the start of a skill's name.
    pub fn suggested(&self) -> Vec<&Skill> {
        let Dialog::NewAgent { prompt, saved, .. } = &self.dialog else { return Vec::new() };
        match (skills::typing(prompt), self.skills()) {
            (Some(typed), Some(Ok(all))) if chosen(saved, prompt).is_none() => skills::matching(all, typed),
            _ => Vec::new(),
        }
    }

    /// Keys that go through the suggested skills. Returns whether the key was one.
    fn skill_key(&mut self, code: KeyCode) -> bool {
        let names: Vec<String> = self.suggested().iter().map(|s| format!("/{}", s.name)).collect();
        let Dialog::NewAgent { prompt, skill, .. } = &mut self.dialog else { return false };
        let Some(last) = names.len().checked_sub(1) else { return false };
        match code {
            KeyCode::Down => *skill = (*skill + 1).min(last),
            KeyCode::Up => *skill = skill.saturating_sub(1),
            // A name that is complete starts the agent.
            KeyCode::Enter if names[(*skill).min(last)] != *prompt => {
                *prompt = format!("{} ", names[(*skill).min(last)]);
                *skill = 0;
            }
            _ => return false,
        }
        true
    }

    fn dialog_key(&mut self, code: KeyCode, ctrl: bool) -> Result<Action> {
        if self.skill_key(code) {
            return Ok(Action::None);
        }
        match &mut self.dialog {
            Dialog::Stop { id, .. } => {
                let id = id.clone();
                self.dialog = Dialog::None;
                if code == KeyCode::Char('y') {
                    return Ok(Action::Stop(id));
                }
            }
            Dialog::Unpin(pin) => {
                let pin = pin.clone();
                self.dialog = Dialog::None;
                if code == KeyCode::Char('y') {
                    self.unpin(&pin)?;
                }
            }
            Dialog::NewAgent { prompt, dirs, dir, saved, draft, skill } => match code {
                KeyCode::Esc => self.dialog = Dialog::None,
                KeyCode::Tab => (*dir, *skill) = ((*dir + 1) % dirs.len(), 0),
                KeyCode::Enter if !prompt.trim().is_empty() => {
                    let mut command = Command::new(&self.claude);
                    // After `--`, a prompt that starts with a dash is not read as an option.
                    command.arg("--bg").current_dir(&dirs[*dir]);
                    if let Some(settings) = reply::settings() {
                        command.args(["--settings", &settings]);
                    }
                    let prompt = prompt.trim().to_string();
                    command.args(["--", &prompt]);
                    self.dialog = Dialog::None;
                    self.follow = true;
                    return Ok(Action::Start(command, prompt));
                }
                KeyCode::Down => match chosen(saved, prompt) {
                    Some(i) => *prompt = saved[(i + 1).min(saved.len() - 1)].clone(),
                    None if saved.is_empty() => {}
                    None => *draft = std::mem::replace(prompt, saved[0].clone()),
                },
                KeyCode::Up => match chosen(saved, prompt) {
                    Some(0) => *prompt = std::mem::take(draft),
                    Some(i) => *prompt = saved[i - 1].clone(),
                    None => {}
                },
                KeyCode::Char(key @ ('s' | 'd')) if ctrl => {
                    let is_saved = chosen(saved, prompt).is_some();
                    if prompt.trim().is_empty() || is_saved == (key == 's') {
                        return Ok(Action::None);
                    }
                    let change = if is_saved { prompts::forget } else { prompts::save };
                    let path = self.prompts.as_deref().context("no data directory for this user");
                    match path.and_then(|path| change(path, prompt.trim())) {
                        Ok(now) => *saved = now,
                        Err(e) => self.notice = Some(format!("{e:#}")),
                    }
                    if is_saved && self.notice.is_none() {
                        self.notice = Some("Forgotten. Press ctrl+s to save it again.".into());
                    }
                }
                _ => {
                    if edit(prompt, code, ctrl) {
                        *skill = 0;
                    }
                }
            },
            Dialog::Reply(reply) => match reply.key(code, ctrl) {
                Next::Stay => {}
                Next::Close => self.dialog = Dialog::None,
                Next::Send(answer) => {
                    self.dialog = Dialog::None;
                    return Ok(self.send(answer));
                }
            },
            Dialog::Logs { top, .. } => match code {
                KeyCode::Up | KeyCode::Char('k') => *top = top.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => *top = top.saturating_add(1),
                KeyCode::PageUp => *top = top.saturating_sub(10),
                KeyCode::PageDown => *top = top.saturating_add(10),
                KeyCode::Home | KeyCode::Char('g') => *top = 0,
                KeyCode::End | KeyCode::Char('G') => *top = usize::MAX,
                KeyCode::Esc | KeyCode::Char('l' | 'q') => self.dialog = Dialog::None,
                _ => {}
            },
            Dialog::Help | Dialog::None => self.dialog = Dialog::None,
        }
        Ok(Action::None)
    }

    fn scroll_to(&mut self, line: usize) -> Action {
        if self.showing_changes() {
            self.changes_top = line;
        } else {
            self.scroll = Some(line);
        }
        Action::None
    }

    /// Hands the terminal to Claude Code, for what only it can show.
    fn open(&mut self) -> Action {
        let Some(item) = self.current().cloned() else { return Action::None };
        // List again right before opening: the list on screen can be seconds old.
        let command = agents::list(&self.claude).and_then(|agents| {
            let live = agents.iter().find(|a| a.key() == item.key);
            match (&item.session, live) {
                (_, Some(agent)) => open::attach(&self.claude, agent),
                (Some(session), None) => {
                    let command = open::session(&self.claude, session, &agents)?;
                    self.index.restore(session.row)?;
                    Ok(open::in_background(&self.claude, session)?.unwrap_or(command))
                }
                (None, None) if item.pin.is_some() => anyhow::bail!("only the pinned message is left"),
                (None, None) => anyhow::bail!("this agent is no longer there"),
            }
        });
        match command {
            Ok(command) => {
                self.opened = Some(item.key);
                Action::Open(command)
            }
            Err(e) => self.say(format!("Can't open it: {e:#}")),
        }
    }

    fn logs(&mut self) -> Action {
        let Some(item) = self.current() else { return Action::None };
        let Some(id) = item.agent.as_ref().and_then(|a| a.id.clone()) else {
            return self.say("Only background agents have logs.".into());
        };
        let name = item.name.replace('\n', " ");
        // Starts at the end, where the latest output is.
        self.dialog = Dialog::Logs { id: id.clone(), name, text: None, top: usize::MAX };
        Action::Logs(id)
    }

    pub fn set_logs(&mut self, of: &str, result: Result<String, String>) {
        if let Dialog::Logs { id, text, .. } = &mut self.dialog
            && id == of
        {
            *text = Some(result);
        }
    }

    /// An agent was started, or not.
    pub fn launched(&mut self, prompt: String, result: Result<Option<String>>) {
        match result {
            Ok(id) => {
                self.awaited = id.filter(|_| self.follow);
                self.say("Started.".into());
            }
            Err(e) => {
                self.unstarted = Some(prompt);
                self.say(format!("Not started: {e:#} Press n to try again."));
            }
        }
    }

    fn browse(&mut self) -> Action {
        match self.current().and_then(|i| self.pulls.get(&i.key)) {
            Some(pull) => {
                let (number, url) = (pull.number, pull.url.clone());
                self.say(format!("Opening #{number} in the browser…"));
                Action::Browse(url)
            }
            None => self.say("It has no pull request to open.".into()),
        }
    }

    fn ask_to_stop(&mut self) {
        let Some(item) = self.current() else { return };
        match item.agent.as_ref().map(|a| (a.id.clone(), item.group)) {
            Some((Some(_), Group::Finished)) | None => {
                self.say("It is not running.".into());
            }
            Some((Some(id), _)) => self.dialog = Dialog::Stop { id, name: item.name.clone() },
            Some((None, _)) => {
                self.say("It is open in another terminal. Stop it there.".into());
            }
        }
    }

    /// What `r` does to the selected conversation, if anything.
    pub fn can_reply(&self) -> Option<&'static str> {
        let item = self.current()?;
        match &item.agent {
            Some(agent) if reply::can_answer(agent) => Some("answer"),
            Some(agent) => reply::can_write(agent).then_some("write"),
            None => item.session.as_ref().map(|_| "continue"),
        }
    }

    fn send(&mut self, answer: reply::Answer) -> Action {
        if !answer.is_past() {
            return Action::Reply(answer, None);
        }
        let session = self.index.by_id(&answer.session).and_then(|s| s.context("the session is gone"));
        // Claude Code may have deleted it, and the archive still have it.
        match session.and_then(|s| self.index.restore(s.row).map(|_| s)) {
            Ok(session) => {
                self.opened = Some(session.id.clone());
                Action::Reply(answer, Some(session))
            }
            Err(e) => {
                self.replied(answer, Err(e));
                Action::None
            }
        }
    }

    fn reply(&mut self) {
        let Some(item) = self.current() else { return };
        let said = self.preview.messages.iter().rev().find(|m| m.role == Role::Assistant);
        let said = said.map_or("", |m| m.text.as_str());
        let name = item.name.replace('\n', " ");
        let reply = match (&item.agent, &item.session) {
            (Some(agent), _) => Reply::new(&name, agent, said),
            (None, Some(session)) => Ok(Reply::past(&name, session, said)),
            (None, None) => return,
        };
        match reply {
            Ok(mut reply) => {
                if let Some((_, text)) = self.unsent.take_if(|(session, _)| session == reply.session()) {
                    reply.text = text;
                }
                self.dialog = Dialog::Reply(Box::new(reply));
            }
            Err(e) => {
                self.say(e.to_string());
            }
        }
    }

    pub fn replied(&mut self, answer: reply::Answer, result: Result<()>) {
        let text = match result {
            Ok(()) => "Sent.".into(),
            Err(e) => {
                if !answer.typed.is_empty() {
                    self.unsent = Some((answer.session, answer.typed));
                }
                format!("Not sent: {e:#}")
            }
        };
        self.say(text);
    }

    fn say(&mut self, text: String) -> Action {
        self.notice = Some(text);
        Action::None
    }

    /// Time since an agent started, short enough for the list.
    fn since(&self, at_ms: i64) -> String {
        match (self.now.timestamp_millis() - at_ms).max(0) / 60_000 {
            0 => "now".into(),
            m @ 1..60 => format!("{m}m"),
            m @ 60..1440 => format!("{}h", m / 60),
            m => format!("{}d", m / 1440),
        }
    }

    pub fn date(&self, at_ms: i64) -> String {
        let Some(at) = Local.timestamp_millis_opt(at_ms).single() else { return String::new() };
        let days = (self.now.date_naive() - at.date_naive()).num_days();
        let format = match days {
            ..=0 => return self.since(at_ms),
            1..7 => "%a",
            7..300 => "%b %-d",
            _ => "%b %Y",
        };
        at.format(format).to_string()
    }

    /// Title of the day, or for old sessions the month, that a session is listed under.
    pub fn day(&self, at_ms: i64) -> String {
        let Some(at) = Local.timestamp_millis_opt(at_ms).single() else { return String::new() };
        let format = match (self.now.date_naive() - at.date_naive()).num_days() {
            ..=0 => "TODAY",
            1 => "YESTERDAY",
            2..7 => "%A",
            7..300 => "%b %-d",
            _ => "%b %Y",
        };
        at.format(format).to_string().to_uppercase()
    }

    pub fn started(&self, at_ms: i64) -> String {
        let Some(at) = Local.timestamp_millis_opt(at_ms).single() else { return String::new() };
        let today = at.date_naive() == self.now.date_naive();
        at.format(if today { "%H:%M" } else { "%b %-d %H:%M" }).to_string()
    }

    pub fn short_path(&self, path: &str) -> String {
        match path.strip_prefix(&self.home) {
            Some(rest) if !self.home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
                format!("~{rest}")
            }
            _ => path.to_string(),
        }
    }
}

/// Puts the agents of a project together. Projects where an agent needs you come first, and
/// those where all have finished last. Otherwise they go by name, so that they stay in place
/// while their agents work.
fn group_by_project(items: &mut [Item]) {
    let path = |i: &Item| match &i.agent {
        Some(a) if !a.project.is_empty() => a.project.clone(),
        _ => i.cwd.clone(),
    };
    let paths: BTreeSet<String> = items.iter().map(path).collect();
    let mut urgency: HashMap<String, u8> = HashMap::new();
    for item in items.iter() {
        let own = match item.group {
            Group::NeedsYou => 0,
            Group::Finished => 2,
            _ => 1,
        };
        let first = urgency.entry(path(item)).or_insert(own);
        *first = own.min(*first);
    }
    for item in items.iter_mut() {
        let own = path(item);
        let name = folder(&own);
        // Tell projects with the same name apart by the folder they are in.
        let shared = paths.iter().filter(|p| folder(p) == name).count() > 1;
        let parent = own.trim_end_matches('/').rsplit_once('/').map(|(parent, _)| folder(parent));
        item.project = Some(match parent.filter(|p| shared && !p.is_empty()) {
            Some(parent) => format!("{parent}/{name}"),
            None => name,
        });
    }
    items.sort_by_cached_key(|i| {
        let path = path(i);
        (urgency[&path], i.project.as_ref().map(|p| p.to_lowercase()), path, i.group)
    });
}

fn group(agent: &Agent) -> Group {
    match agent.phase() {
        Phase::NeedsInput => Group::NeedsYou,
        Phase::Failed | Phase::Done | Phase::Stopped => Group::Finished,
        _ if agent.id.is_none() => Group::Elsewhere,
        Phase::Working => Group::Working,
        Phase::Idle => Group::Idle,
    }
}

/// Which saved prompt is in the field. Once it is edited, it is a new prompt.
pub fn chosen(saved: &[String], prompt: &str) -> Option<usize> {
    saved.iter().position(|s| s == prompt.trim())
}

/// Applies a key to a one-line text field. Returns whether the text changed.
pub fn edit(text: &mut String, code: KeyCode, ctrl: bool) -> bool {
    let before = text.len();
    match code {
        KeyCode::Backspace => {
            text.pop();
        }
        KeyCode::Char('u') if ctrl => text.clear(),
        KeyCode::Char('w') if ctrl => {
            let kept = text.trim_end().rfind(' ').map_or(0, |i| i + 1);
            text.truncate(kept);
        }
        KeyCode::Char(c) if !ctrl => text.push(c),
        _ => {}
    }
    text.len() != before
}
