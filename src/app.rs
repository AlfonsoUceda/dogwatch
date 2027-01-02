//! What the screen shows and how keys change it. Nothing here touches the terminal.

use crate::agents::{Agent, Phase};
use crate::archive;
use crate::ask::{self, Answer, Step};
use crate::changes::{Changes, Target};
use crate::index::{Index, Message, PREVIEW_LIMIT, Session, Stamp};
use crate::modes::{self, Mode, Switched};
use crate::projects::{self, Picker, Project};
use crate::prompts;
use crate::pulls::{Pull, Wanted};
use crate::relocate::{Move, Moved};
use crate::remove::{Loss, Removed};
use crate::reply::{self, Next, Reply};
use crate::skills::{self, Skill};
use crate::transcript::work::Work;
use crate::transcript::{Role, Settings, without_worktree};
use crate::ui::folder;
use crate::usage::Screen;
use anyhow::{Context, Result};
use chrono::{DateTime, Local, TimeZone};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::Style;
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;

#[path = "chat.rs"]
mod chat;
#[path = "line.rs"]
pub mod line;
#[path = "review.rs"]
pub mod review;
#[path = "select.rs"]
pub mod select;
#[path = "sent.rs"]
mod sent;
#[path = "subagents.rs"]
mod subagents;

use line::Line;
use review::{Choice, Comment};
use select::{Place, Selection, Shown};
use sent::Sent;
use subagents::Doing;
pub use subagents::Opened;

/// This file exists next to the index while the agents are grouped by project.
const BY_PROJECT: &str = "by-project";

/// The same for while conversations show the tools.
const SHOW_TOOLS: &str = "show-tools";

/// How long the list keeps an agent after it finished, in milliseconds.
const KEPT: i64 = 24 * 60 * 60 * 1000;

/// What a notice is about, which gives it its colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Plain,
    /// What you asked for is done.
    Done,
    Failed,
    /// Something waits for you.
    NeedsYou,
}

/// A line that takes the place of the keys at the bottom, until the next key or its time is up.
#[derive(Debug)]
pub struct Notice {
    pub text: String,
    pub tone: Tone,
    /// `None` for something still going on, whose end brings another notice.
    until: Option<Instant>,
}

impl Notice {
    /// Whether you have to know it, so that other news does not take its place.
    fn matters(&self) -> bool {
        matches!(self.tone, Tone::Failed | Tone::NeedsYou)
    }

    pub fn ongoing(text: &str) -> Notice {
        Notice { text: text.into(), tone: Tone::Plain, until: None }
    }

    pub fn brief(text: impl Into<String>) -> Notice {
        Notice::lasting(4, Tone::Plain, text)
    }

    pub fn done(text: impl Into<String>) -> Notice {
        Notice::lasting(4, Tone::Done, text)
    }

    /// Stays longer, because errors take longer to read.
    pub fn error(text: impl Into<String>) -> Notice {
        Notice::long(Tone::Failed, text)
    }

    /// Stays as long as an error.
    pub fn long(tone: Tone, text: impl Into<String>) -> Notice {
        Notice::lasting(10, tone, text)
    }

    fn lasting(seconds: u64, tone: Tone, text: impl Into<String>) -> Notice {
        Notice { text: text.into(), tone, until: Some(Instant::now() + Duration::from_secs(seconds)) }
    }
}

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
    /// What an agent is doing, or else what it said last.
    pub step: Option<Doing>,
}

pub struct Search {
    pub query: String,
    /// Only sessions of this directory.
    pub project: Option<String>,
}

pub enum Dialog {
    None,
    Help {
        /// First visible line, and how many are below the visible ones. The view sets both.
        top: usize,
        below: usize,
    },
    /// Holds the agent itself: the list can move while the question is open.
    Stop {
        id: String,
        /// Its key in the list.
        key: String,
        name: String,
    },
    /// Removes an agent that has finished, unless that loses work.
    Remove(Removal),
    /// Asks again, with what is lost.
    Discard {
        of: Removal,
        loss: Loss,
    },
    Mode {
        /// The agent, and its conversation.
        id: String,
        session: String,
        name: String,
        /// The one it is in, if that is known.
        now: Option<Mode>,
        /// Position in `Mode::CHOICES`.
        at: usize,
    },
    NewAgent {
        prompt: String,
        /// The folder that it starts in.
        dir: String,
        /// Set while another folder is being picked.
        picker: Option<Picker>,
        saved: Vec<String>,
        /// What was typed before going through the saved prompts, latest last.
        drafts: Vec<String>,
        /// Position among the suggested skills.
        skill: usize,
    },
    Reply(Box<Reply>),
    /// Writes a comment on some lines of the diff, below them.
    Comment {
        comment: Box<Comment>,
        /// What it was before, if it is not a new one.
        before: Option<Box<Comment>>,
    },
    /// Picks the project that an agent moves to.
    Move {
        moving: Move,
        name: String,
        picker: Picker,
    },
    /// Asks first, because moving the agent interrupts it.
    ConfirmMove {
        moving: Move,
        to: String,
    },
    Logs {
        id: String,
        name: String,
        /// `None` until Claude Code has given them.
        text: Option<Result<String, String>>,
        /// First visible line. The view keeps it within the text.
        top: usize,
    },
}

/// The agent to remove, which can leave the list while the question is open.
#[derive(Debug, Clone, PartialEq)]
pub struct Removal {
    pub id: String,
    /// Its key in the list.
    pub key: String,
    pub name: String,
    pub transcript: Option<PathBuf>,
}

#[derive(Default)]
pub struct Preview {
    pub messages: Vec<Message>,
    pub matches: Vec<i64>,
    /// Position in `matches` of the one being looked at.
    pub current: usize,
    /// Claude Code deleted this session, and the archive has it.
    pub archived: bool,
    pub settings: Settings,
    /// Whether the messages go on to the end of the conversation.
    pub to_end: bool,
    /// What the messages were read for: the session, the match, whether with the tools, and the
    /// state of the index.
    read: Option<(i64, Option<i64>, bool, Stamp)>,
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

/// What a new agent is to do, and in which folder.
pub struct Task {
    pub prompt: String,
    pub dir: String,
}

/// Work for the event loop, which owns the terminal.
pub enum Action {
    None,
    Quit,
    /// Stop an agent, with its id and its key in the list.
    Stop(String, String),
    /// Remove an agent, along with the work that you agreed to lose.
    Remove(Removal, Option<Loss>),
    /// With the past session that it continues, if it is for one.
    Reply(reply::Answer, Option<Session>),
    /// Start a background agent, with the task to give back if that fails.
    Start(Command, Task),
    /// Move an agent to this folder.
    Move(Move, String),
    Logs(String),
    /// Switch an agent, with its id and its conversation, to a mode.
    Switch {
        id: String,
        session: String,
        to: Mode,
    },
    Ask {
        question: String,
        earlier: Vec<(String, String)>,
    },
    StopAsking,
    Copy(String),
    /// Show an address in the browser.
    Browse(String),
    /// Lend the terminal to Claude Code. Only the key for that leads here.
    /// Opens the conversation with this key, which is this past session if it is no agent.
    Open(String, Option<Session>),
}

pub struct App {
    pub claude: PathBuf,
    pub index: Index,
    pub now: DateTime<Local>,
    pub home: String,
    pub launch_dir: String,
    /// The file with the saved prompts.
    pub prompts: Option<PathBuf>,
    /// The skills read last, and the folder they are for.
    skills: Option<(String, Result<Vec<Skill>, String>)>,

    pub agents: Vec<Agent>,
    pub agents_error: Option<String>,
    /// The pull requests of the agents that have one, by the key of the agent.
    pub pulls: HashMap<String, Pull>,
    /// What the agents that are busy do, by the key of the agent.
    work: HashMap<String, Work>,
    /// Set while the conversation of a subagent is in the place of its agent's.
    pub subagent: Option<Opened>,
    pub indexing: bool,
    pub items: Vec<Item>,
    pub past: usize,
    /// The state of the archive, once it has been looked at.
    pub archive: Option<archive::Summary>,
    /// Whether `dogwatch answers on` would let you answer more agents.
    offers_answers: bool,
    pub selected: usize,
    /// Whether the agents have been listed, or failed to be.
    pub listed: bool,
    /// Whether the agents are grouped by project instead of by state.
    pub by_project: bool,
    /// Whether conversations show each tool that Claude used, and not only what was said.
    pub show_tools: bool,
    /// How many agents finished too long ago for the list. The history has them.
    pub older: usize,
    /// Whether the list has those too.
    pub show_older: bool,
    /// Whether the left pane lists the past sessions instead of the agents.
    pub history: bool,
    /// The conversation continued last. Once it runs, the list of agents has it.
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
    /// What you typed to a session and was not delivered, by the session.
    drafts: HashMap<String, String>,
    /// The same for answers to a request or a question, which would mean something else later.
    unanswered: HashMap<String, String>,
    /// The conversation that Claude Code is about to open, unless you go on with something else.
    opening: Option<String>,
    /// The agents that are being stopped, moved or switched, by their keys. Each of these can
    /// stop an agent and start it again, so two at once would undo each other.
    busy: Vec<String>,
    /// What waits for agents that are still at work.
    pub line: Line,
    /// What was sent and is not in the transcript yet, or has no reaction yet.
    sent: Vec<Sent>,
    /// The tasks of agents that were not started, latest last.
    unstarted: Vec<Task>,
    /// Whether to select the agent being started. Any key in the meantime turns it off.
    follow: bool,
    /// Whether the question about what is lost can take the screen. Any key turns this off.
    removing: bool,
    /// The id of that agent, until it is in the list.
    awaited: Option<String>,
    /// Whether the keys go to the conversation in the right pane. Works on every screen.
    pub reading: bool,
    pub notice: Option<Notice>,

    pub preview: Preview,
    /// Changes whenever the preview does, so the view knows when to lay it out again.
    pub preview_version: u64,
    /// Changes only when its messages were read again.
    pub messages_version: u64,
    /// First visible line; `None` follows the end of the conversation.
    pub scroll: Option<usize>,
    /// Set to make the view keep a line in its place: its message, which of the lines of that it
    /// is, and how far down the screen it was.
    pub anchor: Option<(i64, usize, usize)>,
    /// Set to make the view scroll to the current match.
    pub jump: bool,
    /// What is chosen in the conversation, to copy it.
    pub selection: Option<Selection>,
    /// Set to make the view scroll to what is chosen.
    pub reveal: bool,
    /// Whether the conversation stays in place for what is chosen, also when it grows.
    pub held: bool,
    pub shown: Shown,
    /// The character where the mouse button went down, until it goes up.
    pub pressed: Option<(Place, Place)>,
    /// Where the mouse was dragged to.
    pointer: (u16, u16),

    /// Whether the right pane shows what an agent changed instead of what it said.
    pub diff: bool,
    /// The changes read last, and whose they are.
    changes: Option<(Target, Result<Changes, String>)>,
    pub changes_version: u64,
    pub changes_top: usize,
    /// Set to make the view go to the next or the previous file.
    pub file_step: Option<isize>,
    /// The first line of code on screen: the position of its file, and its own in there.
    pub first_line: (usize, usize),
    /// What is chosen in the changes, to comment on it.
    choice: Option<Choice>,
    /// Set to make the view scroll to it.
    pub show_choice: bool,
    /// The comments that were not sent yet, for all agents.
    comments: Vec<Comment>,
    /// Whether quitting was held back once because of them.
    warned: bool,
}

/// The first words of a message, for one row of the list.
fn in_short(role: Role, text: &str) -> Option<String> {
    let line = match role {
        // Without the signs of its Markdown.
        Role::Assistant => crate::markdown::rows(text, 80, Style::new())
            .into_iter()
            .map(|row| row.spans.iter().map(|s| s.content.as_ref()).collect::<String>())
            .find(|line| !line.trim().is_empty())?,
        _ => text.replace('\n', " "),
    };
    Some(line.trim().to_string()).filter(|l| !l.is_empty())
}

impl App {
    pub fn new(claude: PathBuf, index: Index, home: String, launch_dir: String) -> App {
        let by_project = index.folder.join(BY_PROJECT).exists();
        let show_tools = index.folder.join(SHOW_TOOLS).exists();
        App {
            claude,
            index,
            now: Local::now(),
            home,
            launch_dir,
            prompts: None,
            skills: None,
            agents: Vec::new(),
            agents_error: None,
            pulls: HashMap::new(),
            indexing: true,
            items: Vec::new(),
            past: 0,
            archive: None,
            offers_answers: false,
            selected: 0,
            listed: false,
            by_project,
            show_tools,
            older: 0,
            show_older: false,
            history: false,
            opened: None,
            covered: Vec::new(),
            search: None,
            asking: false,
            ask: Ask::default(),
            usage: None,
            below_usage: Default::default(),
            dialog: Dialog::None,
            drafts: HashMap::new(),
            unanswered: HashMap::new(),
            opening: None,
            busy: Vec::new(),
            line: Line::default(),
            sent: Vec::new(),
            unstarted: Vec::new(),
            follow: false,
            removing: false,
            awaited: None,
            reading: false,
            notice: None,
            work: HashMap::new(),
            subagent: None,
            preview: Preview::default(),
            preview_version: 0,
            messages_version: 0,
            scroll: None,
            anchor: None,
            jump: false,
            selection: None,
            reveal: false,
            held: false,
            shown: Shown::default(),
            pressed: None,
            pointer: (0, 0),
            diff: false,
            changes: None,
            changes_version: 0,
            changes_top: 0,
            file_step: None,
            first_line: (0, 0),
            choice: None,
            show_choice: false,
            comments: Vec::new(),
            warned: false,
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
        self.refresh_line();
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
        self.settle_sent()?;
        let query = self.query().to_string();
        let sessions = self.index.search(&query)?;
        let mut by_id: HashMap<&str, &Agent> = HashMap::new();
        for a in self.agents.iter().rev() {
            if let Some(id) = &a.session_id {
                by_id.insert(id, a);
            }
        }

        // The sessions of agents that finished long ago. Without a session, the history could
        // not show an agent, so that one is never old.
        let mut old: HashSet<String> = HashSet::new();
        for s in &sessions {
            if by_id.get(s.id.as_str()).is_some_and(|a| self.is_old(a, s)) {
                old.insert(s.id.clone());
            }
        }

        // A past session that was continued is an agent at work now, so follow it there.
        let browsing = self.history && self.search.is_none() && !self.asking;
        if browsing
            && let Some(opened) = &self.opened
            && key.as_ref() == Some(opened)
            && by_id.contains_key(opened.as_str())
            && !old.contains(opened)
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
                let agent = by_id.get(s.id.as_str()).copied();
                if agent.is_some() {
                    seen.entry(s.id.clone()).or_insert_with(|| s.clone());
                }
                if agent.is_none() || old.contains(&s.id) {
                    past.push((s, agent));
                }
            }
            self.past = past.len();
            let is_old = |a: &&Agent| a.session_id.as_ref().is_some_and(|id| old.contains(id));
            self.older = self.agents.iter().filter(is_old).count();
            if self.history {
                items.extend(past.into_iter().map(|(s, agent)| self.session_item(s, agent, 0)));
            }
            let listed = self.agents.iter().filter(|a| !self.history && (self.show_older || !is_old(a)));
            for a in listed {
                let session = a.session_id.as_ref().and_then(|id| seen.get(id)).cloned();
                let title = session.as_ref().map(|s| s.title.clone()).filter(|t| !t.is_empty());
                let step = match (self.doing(a), &session) {
                    (Some(doing), _) => Some(doing),
                    (None, Some(s)) if a.phase() == Phase::Working => {
                        let latest = self.index.latest(s.row)?;
                        let what = latest.and_then(|(role, text)| in_short(role, &text));
                        what.map(|what| Doing { what, since: None })
                    }
                    _ => None,
                };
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
                    step,
                });
            }
            // The history goes by day.
            if self.by_project && !self.history {
                group_by_project(&mut items);
            } else if !self.history {
                items.sort_by_key(|i| i.group);
            }
        }
        self.items = items;
        let same = key.as_ref().and_then(|k| self.items.iter().position(|i| i.key == *k));
        self.selected = same.unwrap_or(self.selected.min(self.items.len().saturating_sub(1)));
        self.refresh_chat();
        self.load_preview(same.is_some())
    }

    /// Whether an agent finished too long ago for the list. Claude Code does not say when it
    /// finished, but the conversation ends there.
    fn is_old(&self, agent: &Agent, session: &Session) -> bool {
        let last = session.updated_at.max(agent.started_at);
        // A command that it left running is worth seeing.
        group(agent) == Group::Finished
            && self.left_running(agent).is_none()
            && self.now.timestamp_millis() - last > KEPT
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
            step: None,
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
            self.subagent = None;
            self.scroll = None;
            (self.selection, self.pressed) = (None, None);
        }
        // Stay on the match being looked at while the conversation grows.
        let current =
            if same && matches.starts_with(&self.preview.matches) && !self.preview.matches.is_empty() {
                self.preview.current
            } else {
                self.jump = !matches.is_empty();
                0
            };
        let archived = row.map_or(Ok(false), |row| self.index.is_archived(row))?;
        let settings = row.map_or(Ok(Settings::default()), |row| self.index.settings(row))?;
        // These stay if the index has nothing new.
        let Preview { messages, read, .. } = std::mem::take(&mut self.preview);
        self.preview = Preview { messages, matches, current, archived, to_end: true, settings, read };
        self.load_messages()
    }

    /// Reads the end of the conversation, or the part around what is being looked at.
    fn load_messages(&mut self) -> Result<()> {
        if self.load_subagent() {
            return Ok(());
        }
        // You write at the end of a conversation, also when a search found something further up.
        let around = self.preview.matches.get(self.preview.current).copied().filter(|_| !self.chatting());
        let row = self.current().and_then(|i| i.session.as_ref()).map(|s| s.row);
        // Asked before reading, so that what comes in between is read next time.
        let wanted = match row {
            Some(row) => Some((row, around, self.show_tools, self.index.stamp()?)),
            None => None,
        };
        if wanted.is_none() || self.preview.read != wanted {
            self.preview.messages = match row {
                Some(row) => self.index.messages(row, around, self.show_tools)?,
                None => Vec::new(),
            };
            self.preview.read = wanted;
            self.messages_version += 1;
        }
        self.preview.to_end = around.is_none() || self.preview.messages.len() < PREVIEW_LIMIT as usize;
        self.preview_version += 1;
        Ok(())
    }

    pub fn showing_changes(&self) -> bool {
        self.diff
            && !self.history
            && !self.asking
            && self.usage.is_none()
            && self.search.is_none()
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
            self.follow_changes();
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
        if self.history || self.current().is_some_and(|i| i.agent.is_none()) {
            self.say("Only agents have changes to show, not past sessions.".into());
            return;
        }
        if self.diff {
            self.leave_review();
        }
        self.diff = !self.diff;
        // Closing them shows the conversation in their place, and the keys stay where they are.
        self.reading |= self.diff;
        self.changes_top = 0;
    }

    fn toggle_projects(&mut self) -> Result<()> {
        self.by_project = !self.by_project;
        // Remembered for the next start. If that fails, it still works until then.
        let file = self.index.folder.join(BY_PROJECT);
        let _ = if self.by_project { fs::write(file, "") } else { fs::remove_file(file) };
        self.reload()
    }

    fn toggle_tools(&mut self) -> Result<()> {
        // First, while it is known where everything is on the screen.
        self.anchor = self.scroll.and_then(|_| self.line_to_keep());
        self.show_tools = !self.show_tools;
        let file = self.index.folder.join(SHOW_TOOLS);
        let _ = if self.show_tools { fs::write(file, "") } else { fs::remove_file(file) };
        self.pressed = None;
        if !self.show_tools && self.chosen_ends_in_tool() {
            self.selection = None;
        }
        self.load_messages()
    }

    fn toggle_older(&mut self) -> Result<()> {
        if self.older == 0 {
            self.say("No agent finished more than a day ago.".into());
            return Ok(());
        }
        self.show_older = !self.show_older;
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
            self.selection = None;
            self.load_messages()?;
        }
        Ok(())
    }

    /// Pasted text never counts as keys, so a newline in it cannot start or open anything.
    pub fn paste(&mut self, text: &str) -> Result<()> {
        // Terminals send the line breaks of a paste as carriage returns.
        let lines = text.replace("\r\n", "\n").replace('\r', "\n");
        let lines = crate::transcript::printable(lines.trim_matches('\n'));
        if let Some(message) = self.message_field() {
            message.push_str(&lines);
            return Ok(());
        }
        let text = lines.replace('\n', " ");
        if let Dialog::NewAgent { picker: Some(picker), .. } | Dialog::Move { picker, .. } = &mut self.dialog
        {
            picker.typed.push_str(&text);
            picker.at = 0;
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

    /// The field with a message to an agent, if the keys go to one. It can have several lines.
    fn message_field(&mut self) -> Option<&mut String> {
        match &mut self.dialog {
            Dialog::NewAgent { prompt, skill, picker: None, .. } => {
                *skill = 0;
                Some(prompt)
            }
            Dialog::Reply(reply) if reply.typing() => {
                reply.skill = 0;
                Some(&mut reply.text)
            }
            Dialog::Comment { comment, .. } => Some(&mut comment.text),
            _ => None,
        }
    }

    /// `page` is how many lines of conversation fit on the screen, `top` the first one shown.
    pub fn key(&mut self, key: KeyEvent, page: usize, top: usize) -> Result<Action> {
        // Typing must not take away an error that nobody had the time to read.
        let typing = self.typing() && !(self.chatting() && key.code == KeyCode::Esc);
        self.notice.take_if(|n| !(typing && n.matters()));
        (self.follow, self.removing, self.awaited) = (false, false, None);
        self.opening = None;
        self.warned &= key.code == KeyCode::Char('q');
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            return Ok(Action::Quit);
        }
        // The keys for a new line in Claude Code. Most terminals report shift+enter as enter.
        let new_line = match key.code {
            KeyCode::Enter => key.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT),
            code => ctrl && code == KeyCode::Char('j'),
        };
        if new_line && let Some(message) = self.message_field() {
            message.push('\n');
            return Ok(Action::None);
        }
        if !matches!(self.dialog, Dialog::None) {
            return Ok(self.dialog_key(key.code, ctrl));
        }

        if let Some(action) = self.select_key(key, page).or_else(|| self.review_key(key, page)) {
            return Ok(action);
        }
        if self.subagent.is_some() && !ctrl {
            match key.code {
                KeyCode::Esc => return self.leave_subagent().map(|()| Action::None),
                // These are about the agent, or leave its conversation.
                KeyCode::BackTab
                | KeyCode::Char('r' | 'c' | 'd' | 'l' | 'x' | 'm' | 'o' | 'n' | '/' | 'a' | 'u' | 'h') => {
                    self.leave_subagent()?;
                }
                _ => {}
            }
        }
        if self.reading && (self.asking || self.usage.is_some() || self.search.is_some()) {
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
            KeyCode::Enter => return Ok(self.read()),
            _ => {}
        }
        if self.search.is_some() {
            return self.search_key(key.code, ctrl);
        }
        if ctrl {
            return Ok(Action::None);
        }

        match key.code {
            KeyCode::Char('q') => return Ok(self.quit()),
            KeyCode::Char('?') => self.dialog = Dialog::Help { top: 0, below: 0 },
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
            KeyCode::Tab => self.reading = !self.reading,
            KeyCode::BackTab => self.choose_mode(),
            KeyCode::Esc if self.history && !self.reading => self.toggle_history()?,
            KeyCode::Esc if self.history => self.reading = false,
            KeyCode::Esc => {
                if self.diff {
                    self.leave_review();
                }
                (self.reading, self.diff) = (false, false);
            }
            KeyCode::Char('d') => self.toggle_changes(),
            // These change only the list, which is not what you look at on the right side.
            KeyCode::Char(key @ ('p' | 'f')) if self.reading && !self.history => {
                self.say(format!("{key} works in the list. Press tab first."));
            }
            KeyCode::Char('p') if !self.history => self.toggle_projects()?,
            KeyCode::Char('f') if !self.history => self.toggle_older()?,
            KeyCode::Char('t') if !self.showing_changes() => self.toggle_tools()?,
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
            KeyCode::End | KeyCode::Char('G') if self.reading => self.scroll = None,
            KeyCode::Up | KeyCode::Char('k') => self.select(self.selected.saturating_sub(1))?,
            KeyCode::Down | KeyCode::Char('j') => self.select(self.selected + 1)?,
            KeyCode::Home | KeyCode::Char('g') => self.select(0)?,
            KeyCode::End | KeyCode::Char('G') => self.select(usize::MAX)?,
            KeyCode::Char('l') => return Ok(self.logs()),
            KeyCode::Char('c') => return Ok(self.open()),
            KeyCode::Char('o') => return Ok(self.browse()),
            KeyCode::Char('x') => self.ask_to_stop(),
            KeyCode::Char('r') => self.reply(),
            KeyCode::Char('m') => self.pick_move(),
            KeyCode::Char('s') => return self.next_subagent(),
            KeyCode::Char('n') => {
                let saved = self.prompts.as_deref().map_or(Ok(Vec::new()), prompts::read);
                let saved = saved.unwrap_or_else(|e| {
                    self.notice = Some(Notice::error(format!("{e:#}")));
                    Vec::new()
                });
                let new = || Task { prompt: String::new(), dir: self.launch_dir.clone() };
                let Task { prompt, dir } = self.unstarted.pop().unwrap_or_else(new);
                self.dialog =
                    Dialog::NewAgent { prompt, dir, picker: None, saved, drafts: Vec::new(), skill: 0 };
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
            KeyCode::End | KeyCode::Char('G') => return Ok(self.scroll_to(usize::MAX)),
            KeyCode::Char('r') => self.reply(),
            KeyCode::Char('t') => self.toggle_tools()?,
            KeyCode::BackTab => self.choose_mode(),
            KeyCode::Char('c') => return Ok(self.open()),
            KeyCode::Char('?') => self.dialog = Dialog::Help { top: 0, below: 0 },
            KeyCode::Char('q') => return Ok(self.quit()),
            _ => {}
        }
        Ok(Action::None)
    }

    /// Shows the selected conversation in the right pane, for the keys to scroll it.
    fn read(&mut self) -> Action {
        if self.current().is_some() {
            (self.reading, self.diff) = (true, false);
        }
        Action::None
    }

    fn usage_key(&mut self, code: KeyCode) -> Result<Action> {
        let today = self.now.date_naive();
        let Some(usage) = &mut self.usage else { return Ok(Action::None) };
        match code {
            KeyCode::Char('q') => return Ok(self.quit()),
            KeyCode::Char('?') => self.dialog = Dialog::Help { top: 0, below: 0 },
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
                    return Ok(self.read());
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
            KeyCode::Enter if self.ask.input.trim().is_empty() => return Ok(self.read()),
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
        let folder = match &self.dialog {
            Dialog::NewAgent { dir, .. } => dir,
            _ => &self.chat()?.folder,
        };
        self.skill_field()?.0.starts_with('/').then(|| folder.clone())
    }

    /// The text that can start with a skill, and the position among the suggested ones.
    pub fn skill_field(&self) -> Option<(&str, usize)> {
        match &self.dialog {
            Dialog::NewAgent { prompt, skill, .. } => Some((prompt, *skill)),
            _ => self.chat().map(|reply| (reply.text.as_str(), reply.skill)),
        }
    }

    /// The projects to pick from: the folder chosen now, if any, the project of what is selected in the
    /// list and the folder that dogwatch started in, then the others, last used first.
    fn projects(&self, dir: Option<&str>) -> Result<Vec<Project>> {
        let mut used: HashMap<String, i64> = HashMap::new();
        let sessions = self.index.search("")?.into_iter().map(|s| (s.cwd, s.updated_at));
        for (cwd, at) in sessions.chain(self.agents.iter().map(|a| (a.cwd.clone(), a.started_at))) {
            let last = used.entry(without_worktree(&cwd).to_string()).or_insert(at);
            *last = at.max(*last);
        }
        let mut others: Vec<(&String, &i64)> = used.iter().collect();
        others.sort_by_key(|(path, at)| (Reverse(**at), *path));

        let selected = self.current().map(|i| without_worktree(&i.cwd));
        // An agent that moves has no folder yet, and the last used project is the best guess.
        let launch_dir = dir.map(|_| self.launch_dir.as_str());
        let first = [dir, selected, launch_dir].into_iter().flatten();
        let mut out: Vec<Project> = Vec::new();
        for path in first.chain(others.into_iter().map(|(path, _)| path.as_str())) {
            // Nothing can start in a folder that is gone.
            if out.iter().all(|p| p.path != path) && Path::new(path).is_dir() {
                out.push(self.project(path, used.get(path).copied()));
            }
        }
        Ok(out)
    }

    fn project(&self, path: &str, used: Option<i64>) -> Project {
        Project { path: path.into(), short: self.short_path(path), used }
    }

    /// The projects that fit what is typed, after the folder with exactly the typed path.
    pub fn found_projects(&self) -> Vec<Project> {
        let (picker, without) = match &self.dialog {
            Dialog::NewAgent { picker: Some(picker), .. } => (picker, None),
            Dialog::Move { picker, moving, .. } => (picker, Some(moving.from())),
            _ => return Vec::new(),
        };
        let exact = projects::typed_folder(&picker.typed, &self.home);
        let mut found: Vec<Project> =
            projects::matching(&picker.projects, &picker.typed).into_iter().cloned().collect();
        if let Some(path) = exact {
            let known = picker.projects.iter().find(|p| p.path == path).cloned();
            found.retain(|p| p.path != path);
            found.insert(0, known.unwrap_or_else(|| self.project(&path, None)));
        }
        // An agent cannot move to where it is.
        found.retain(|p| Some(p.path.as_str()) != without);
        found
    }

    /// Keys for the search for a project. Returns whether it is open.
    fn picker_key(&mut self, code: KeyCode, ctrl: bool) -> bool {
        let found = self.found_projects();
        let Dialog::NewAgent { dir, picker: open, skill, .. } = &mut self.dialog else { return false };
        let Some(picker) = open else { return false };
        match code {
            KeyCode::Esc => *open = None,
            KeyCode::Enter => {
                if let Some(project) = picker.chosen(&found) {
                    (*dir, *skill) = (project.path.clone(), 0);
                    *open = None;
                }
            }
            _ => picker.key(code, ctrl, found.len()),
        }
        true
    }

    /// Starts to move the selected agent, with the search for its new project.
    fn pick_move(&mut self) {
        if self.is_taken() {
            return;
        }
        let Some(item) = self.current() else { return };
        let Some(agent) = &item.agent else {
            self.say("Only agents can move. Press r to continue this one first.".into());
            return;
        };
        let transcript = item.session.as_ref().and_then(|s| self.index.transcript(s.row).ok());
        let name = item.name.replace('\n', " ");
        let title = item.session.as_ref().map(|s| &s.title).filter(|t| !t.is_empty());
        let called = agent.name.as_ref().or(title).map(|n| n.replace('\n', " "));
        let moving = Move::new(agent, transcript.as_deref()).map(|mut moving| {
            moving.name = called;
            moving
        });
        match moving.and_then(|moving| Ok((moving, self.projects(None)?))) {
            Ok((moving, projects)) => {
                let picker = Picker { typed: String::new(), at: 0, projects };
                self.dialog = Dialog::Move { moving, name, picker };
            }
            Err(e) => {
                self.fail(format!("{e:#}"));
            }
        }
    }

    fn start_move(&mut self, moving: Move, to: String) -> Action {
        self.dialog = Dialog::None;
        if self.is_getting_message(moving.session()) {
            return self.say("Not moved: it is getting a message.".into());
        }
        self.follow = true;
        self.busy.push(moving.session().to_string());
        self.opened = Some(moving.session().to_string());
        Action::Move(moving, to)
    }

    /// An agent was moved to this folder, or not.
    pub fn moved(&mut self, session: &str, to: &str, result: Result<Moved>) {
        self.freed(session);
        let name = folder(&self.short_path(to));
        let notice = match result {
            Ok(Moved::There) => Notice::done(format!("Moved to {name}. Press r to go on there.")),
            Ok(Moved::Copied(id)) => {
                self.awaited = id.filter(|_| self.follow);
                Notice::long(Tone::Done, format!("A copy continues in {name}. The original is stopped."))
            }
            Ok(Moved::Asks) => {
                let text = format!("Claude Code asks if you trust {name}. Press c to answer.");
                Notice::long(Tone::NeedsYou, text)
            }
            Err(e) => Notice::error(format!("Not moved: {e:#}")),
        };
        self.tell(notice);
    }

    fn pick_project(&mut self) {
        let Dialog::NewAgent { dir, .. } = &self.dialog else { return };
        match self.projects(Some(dir)) {
            Ok(projects) => {
                if let Dialog::NewAgent { picker, .. } = &mut self.dialog {
                    *picker = Some(Picker { typed: String::new(), at: 0, projects });
                }
            }
            Err(e) => self.notice = Some(Notice::error(format!("{e:#}"))),
        }
    }

    pub fn set_skills(&mut self, folder: String, result: Result<Vec<Skill>, String>) {
        self.skills = Some((folder, result));
    }

    /// The skills for the new agent or the conversation, once they have been read.
    pub fn skills(&self) -> Option<&Result<Vec<Skill>, String>> {
        let folder = self.wanted_skills()?;
        self.skills.as_ref().filter(|(of, _)| *of == folder).map(|(_, result)| result)
    }

    /// The skills that fit what is typed. Empty unless the text is the start of a skill's name.
    pub fn suggested(&self) -> Vec<&Skill> {
        let Some((text, _)) = self.skill_field() else { return Vec::new() };
        let is_saved =
            matches!(&self.dialog, Dialog::NewAgent { saved, .. } if chosen(saved, text).is_some());
        match (skills::typing(text), self.skills()) {
            (Some(typed), Some(Ok(all))) if !is_saved => skills::matching(all, typed),
            _ => Vec::new(),
        }
    }

    /// Keys that go through the suggested skills. Returns whether the key was one.
    fn skill_key(&mut self, code: KeyCode) -> bool {
        let names: Vec<String> = self.suggested().iter().map(|s| format!("/{}", s.name)).collect();
        let chatting = self.chatting();
        let (text, skill) = match &mut self.dialog {
            Dialog::NewAgent { prompt, skill, .. } => (prompt, skill),
            Dialog::Reply(reply) if chatting => (&mut reply.text, &mut reply.skill),
            _ => return false,
        };
        let Some(last) = names.len().checked_sub(1) else { return false };
        let name = &names[(*skill).min(last)];
        match code {
            KeyCode::Down => *skill = (*skill + 1).min(last),
            KeyCode::Up => *skill = skill.saturating_sub(1),
            // Tab picks the project of a new agent. A name that is complete is sent by enter.
            KeyCode::Tab if chatting => (*text, *skill) = (format!("{name} "), 0),
            KeyCode::Enter if name != text => (*text, *skill) = (format!("{name} "), 0),
            _ => return false,
        }
        true
    }

    fn dialog_key(&mut self, code: KeyCode, ctrl: bool) -> Action {
        if self.picker_key(code, ctrl) || self.skill_key(code) {
            return Action::None;
        }
        let found = self.found_projects();
        if self.chatting() && self.scrolls_chat(code) {
            return Action::None;
        }
        if let Dialog::Reply(reply) = &mut self.dialog {
            reply.skill = 0;
        }
        match &mut self.dialog {
            Dialog::Stop { id, key, .. } => {
                let (id, key) = (id.clone(), key.clone());
                self.dialog = Dialog::None;
                if code == KeyCode::Char('y') {
                    if self.is_getting_message(&key) {
                        return self.say("Not stopped: it is getting a message.".into());
                    }
                    self.busy.push(key.clone());
                    return Action::Stop(id, key);
                }
            }
            Dialog::Remove(of) => {
                let of = of.clone();
                self.dialog = Dialog::None;
                if code == KeyCode::Char('y') {
                    return self.start_removal(of, None);
                }
            }
            Dialog::Discard { of, loss } => {
                let (of, loss) = (of.clone(), loss.clone());
                self.dialog = Dialog::None;
                // Not `y`, which could be meant for the question before this one.
                if ctrl && code == KeyCode::Char('x') {
                    return self.start_removal(of, Some(loss));
                }
                if code == KeyCode::Char('d') && self.can_look(&of) {
                    (self.diff, self.reading, self.changes_top) = (true, true, 0);
                }
            }
            Dialog::Mode { id, session, now, at, .. } => {
                let count = Mode::CHOICES.len();
                match code {
                    KeyCode::Down | KeyCode::Char('j') => *at = (*at + 1).min(count - 1),
                    KeyCode::Up | KeyCode::Char('k') => *at = at.saturating_sub(1),
                    // The key that goes around in Claude Code does it here too.
                    KeyCode::BackTab | KeyCode::Tab => *at = (*at + 1) % count,
                    KeyCode::Esc => self.dialog = Dialog::None,
                    KeyCode::Enter => {
                        let (id, session, now) = (id.clone(), session.clone(), *now);
                        let to = Mode::CHOICES[*at];
                        self.dialog = Dialog::None;
                        if now == Some(to) {
                            return self.say(format!("It is already in {}.", to.label()));
                        }
                        if self.is_getting_message(&session) {
                            return self.say("Not switched: it is getting a message.".into());
                        }
                        self.busy.push(session.clone());
                        return Action::Switch { id, session, to };
                    }
                    _ => {}
                }
            }
            Dialog::Move { moving, picker, .. } => match code {
                KeyCode::Esc => self.dialog = Dialog::None,
                KeyCode::Enter => {
                    let Some(project) = picker.chosen(&found) else { return Action::None };
                    let (moving, to) = (moving.clone(), project.path.clone());
                    if !moving.interrupts {
                        return self.start_move(moving, to);
                    }
                    self.dialog = Dialog::ConfirmMove { moving, to };
                }
                _ => picker.key(code, ctrl, found.len()),
            },
            Dialog::ConfirmMove { moving, to } => {
                let (moving, to) = (moving.clone(), std::mem::take(to));
                self.dialog = Dialog::None;
                if code == KeyCode::Char('y') {
                    return self.start_move(moving, to);
                }
            }
            Dialog::NewAgent { prompt, dir, saved, drafts, skill, .. } => match code {
                KeyCode::Esc => {
                    if !prompt.trim().is_empty() && chosen(saved, prompt).is_none() {
                        drafts.push(std::mem::take(prompt));
                    }
                    let kept = drafts.drain(..).map(|prompt| Task { prompt, dir: dir.clone() });
                    let before = self.unstarted.len();
                    self.unstarted.extend(kept);
                    self.dialog = Dialog::None;
                    if self.unstarted.len() > before {
                        return self.say("Kept what you typed. Press n to go on with it.".into());
                    }
                }
                KeyCode::Tab => self.pick_project(),
                KeyCode::Enter if !prompt.trim().is_empty() => {
                    let mut command = Command::new(&self.claude);
                    // After `--`, a prompt that starts with a dash is not read as an option.
                    command.arg("--bg").current_dir(&*dir);
                    if let Some(settings) = reply::settings() {
                        command.args(["--settings", &settings]);
                    }
                    let prompt = prompt.trim().to_string();
                    command.args(["--", &prompt]);
                    // Starting a saved prompt does not take away what was typed before it.
                    self.unstarted.extend(drafts.drain(..).map(|prompt| Task { prompt, dir: dir.clone() }));
                    let task = Task { prompt, dir: std::mem::take(dir) };
                    self.dialog = Dialog::None;
                    self.follow = true;
                    return Action::Start(command, task);
                }
                KeyCode::Down => match chosen(saved, prompt) {
                    Some(i) => *prompt = saved[(i + 1).min(saved.len() - 1)].clone(),
                    None if saved.is_empty() => {}
                    None => {
                        let typed = std::mem::replace(prompt, saved[0].clone());
                        drafts.extend(Some(typed).filter(|t| !t.trim().is_empty()));
                    }
                },
                KeyCode::Up => match chosen(saved, prompt) {
                    Some(0) => *prompt = drafts.pop().unwrap_or_default(),
                    Some(i) => *prompt = saved[i - 1].clone(),
                    None if prompt.is_empty() => *prompt = drafts.pop().unwrap_or_default(),
                    None => {}
                },
                KeyCode::Char(key @ ('s' | 'd')) if ctrl => {
                    let is_saved = chosen(saved, prompt).is_some();
                    if prompt.trim().is_empty() || is_saved == (key == 's') {
                        return Action::None;
                    }
                    let change = if is_saved { prompts::forget } else { prompts::save };
                    let path = self.prompts.as_deref().context("no data directory for this user");
                    match path.and_then(|path| change(path, &one_line(prompt))) {
                        Ok(now) => *saved = now,
                        Err(e) => self.notice = Some(Notice::error(format!("{e:#}"))),
                    }
                    if is_saved && self.notice.is_none() {
                        self.notice = Some(Notice::brief("Forgotten. Press ctrl+s to save it again."));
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
                Next::Close => {
                    let (session, text) = (reply.session().to_string(), std::mem::take(&mut reply.text));
                    let waited = reply.waited;
                    let drafts = match reply.kind {
                        reply::Kind::Open => &mut self.drafts,
                        _ => &mut self.unanswered,
                    };
                    if !text.trim().is_empty() {
                        line::join(drafts.entry(session.clone()).or_default(), &text);
                    }
                    let was_chatting = self.chatting();
                    self.dialog = Dialog::None;
                    if was_chatting && let Err(e) = self.leave_chat() {
                        self.fail(format!("{e:#}"));
                    }
                    let left = waited && self.leave_line(&session);
                    if !text.trim().is_empty() {
                        let kept = "Kept what you typed. Press r to go on with it.";
                        return self.say(if left {
                            format!("It no longer waits. {kept}")
                        } else {
                            kept.into()
                        });
                    }
                    if left {
                        return self.say("Deleted the message that waited.".into());
                    }
                }
                Next::Send(answer) => {
                    if !reply.go_on() {
                        self.dialog = Dialog::None;
                        return self.send(*answer);
                    }
                    self.scroll = None;
                    let action = self.send(*answer);
                    self.refresh_chat();
                    return action;
                }
            },
            Dialog::Comment { .. } => return self.comment_key(code, ctrl),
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
            Dialog::Help { top, .. } if code == KeyCode::Up => *top = top.saturating_sub(1),
            Dialog::Help { top, below } if code == KeyCode::Down => *top += (*below).min(1),
            Dialog::Help { top, .. } if code == KeyCode::PageUp => *top = top.saturating_sub(10),
            Dialog::Help { top, below } if code == KeyCode::PageDown => *top += (*below).min(10),
            Dialog::Help { .. } | Dialog::None => self.dialog = Dialog::None,
        }
        Action::None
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
        if self.is_taken() {
            return Action::None;
        }
        let Some(item) = self.current().cloned() else { return Action::None };
        if let Some(session) = &item.session
            && let Err(e) = self.index.restore(session.row)
        {
            return self.fail(format!("Can't open it: {e:#}"));
        }
        self.busy.push(item.key.clone());
        self.opening = Some(item.key.clone());
        Action::Open(item.key, item.session)
    }

    /// Claude Code can open a conversation now, or not. Returns the command that does it, unless
    /// you went on with something else in the meantime.
    pub fn ready_to_open(&mut self, key: String, result: Result<Command>) -> Option<Command> {
        self.freed(&key);
        let waits = self.opening.take_if(|opening| *opening == key).is_some();
        match result {
            Ok(command) if waits => {
                self.notice.take_if(|n| !n.matters());
                self.opened = Some(key);
                return Some(command);
            }
            Ok(_) => self.tell(Notice::done("It is ready. Press c on it to open it.")),
            Err(e) => self.tell(Notice::error(format!("Can't open it: {e:#}"))),
        }
        None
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
    pub fn launched(&mut self, task: Task, result: Result<Option<String>>) {
        match result {
            Ok(id) => {
                if let Some(id) = &id {
                    self.show_task(id.clone(), &task.prompt);
                }
                self.awaited = id.filter(|_| self.follow);
                self.tell(Notice::done("Started."));
            }
            Err(e) => {
                self.unstarted.push(task);
                self.fail(format!("Not started: {e:#} Press n to try again."));
            }
        }
    }

    /// The mode of the selected conversation, if Claude Code reported one that is known here.
    pub fn mode(&self) -> Option<Mode> {
        Mode::parse(self.preview.settings.mode.as_deref()?)
    }

    /// Whether the mode of the selected agent can be switched.
    pub fn can_switch(&self) -> bool {
        let free = self.current().filter(|i| !self.busy.contains(&i.key));
        free.and_then(|i| i.agent.as_ref()).is_some_and(|a| modes::check(a).is_ok())
    }

    fn choose_mode(&mut self) {
        if self.is_taken() {
            return;
        }
        let Some(item) = self.current() else { return };
        let Some(agent) = &item.agent else {
            self.say("Only agents can switch modes. Continue this session with r first.".into());
            return;
        };
        if let Err(e) = modes::check(agent) {
            self.say(e.to_string());
            return;
        }
        // The agent may not have begun with it yet.
        if self.is_sending(&item.key) {
            self.say("Your last message is still on its way.".into());
            return;
        }
        let (Some(id), Some(session)) = (agent.id.clone(), agent.session_id.clone()) else { return };
        let (name, now) = (item.name.replace('\n', " "), self.mode());
        let at = Mode::CHOICES.iter().position(|m| Some(*m) == now).unwrap_or(0);
        self.dialog = Dialog::Mode { id, session, name, now, at };
    }

    /// Notes the mode that an agent was seen in.
    pub fn saw_mode(&mut self, session: &str, mode: Mode) -> Result<()> {
        self.index.set_mode(session, mode.id())?;
        self.reload()
    }

    /// An agent was switched to another mode, or not.
    pub fn switched(&mut self, session: &str, done: Switched) -> Result<()> {
        self.freed(session);
        if let Some(mode) = done.mode {
            self.saw_mode(session, mode)?;
        }
        match (done.result, done.mode) {
            (Ok(()), Some(mode)) => {
                self.tell(Notice::done(format!("Switched to {}.", mode.label())));
                Action::None
            }
            (Ok(()), None) => Action::None,
            (Err(e), Some(mode)) => self.fail(format!("It is in {}: {e:#}.", mode.label())),
            (Err(e), None) => self.fail(format!("Not switched: {e:#}.")),
        };
        Ok(())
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

    /// An agent was stopped, or not.
    pub fn stopped(&mut self, key: &str, result: Result<()>) {
        self.freed(key);
        match result {
            Ok(()) => self.tell(Notice::done("Stopped. Its conversation is kept.")),
            Err(e) => self.tell(Notice::error(format!("{e:#}"))),
        }
    }

    fn start_removal(&mut self, of: Removal, loss: Option<Loss>) -> Action {
        // A message that waited for it can have gone out while the question was open.
        if self.busy.contains(&of.key) || self.is_sending(&of.key) {
            return self.say("Not removed: it is getting a message.".into());
        }
        self.busy.push(of.key.clone());
        self.removing = true;
        Action::Remove(of, loss)
    }

    /// Whether `d` can show what an agent changed.
    pub fn can_look(&self, of: &Removal) -> bool {
        !self.history && self.current().is_some_and(|i| i.key == of.key)
    }

    /// An agent was removed, or not.
    pub fn removed(&mut self, of: Removal, result: Result<Removed>) {
        self.freed(&of.key);
        match result {
            Ok(Removed::Gone) => {
                if self.current().is_some_and(|i| i.key == of.key) && !self.history {
                    // The keys would go to the conversation of another agent.
                    self.reading = false;
                }
                let comments = self.take_comments(&of.key);
                let text = if comments.is_some() {
                    "Removed. Your comments are in its conversation in the history: press r."
                } else if self.in_line(&of.key).is_some() {
                    "Removed. Your message still waits in the history: press r on it."
                } else {
                    "Removed. Its conversation stays in your history."
                };
                if let Some(comments) = comments {
                    self.keep(&of.key, &comments);
                }
                self.tell(Notice::done(text));
            }
            Ok(Removed::Loses(loss)) if self.removing && matches!(self.dialog, Dialog::None) => {
                self.notice.take_if(|n| !n.matters());
                self.dialog = Dialog::Discard { of, loss };
            }
            Ok(Removed::Loses(loss)) => {
                let text = format!("{} stays: it has {}. Press x on it to decide.", of.name, loss.describe());
                self.tell(Notice::long(Tone::NeedsYou, text));
            }
            Err(e) => self.tell(Notice::error(format!("Not removed: {e:#}"))),
        }
    }

    /// Whether something is being done to the selected agent, which has to end first. Says so.
    fn is_taken(&mut self) -> bool {
        let Some(key) = self.current().map(|i| i.key.clone()) else { return false };
        if self.busy.contains(&key) {
            self.say("Your last change to it is still going on.".into());
            return true;
        }
        if self.is_delivering(&key) {
            self.say("Your last message is still on its way.".into());
            return true;
        }
        false
    }

    /// Whether a message goes to an agent, or something else is done to it. One that waited can
    /// have gone out while a question about the agent was open.
    fn is_getting_message(&self, key: &str) -> bool {
        self.busy.iter().any(|k| k == key) || self.is_delivering(key)
    }

    fn freed(&mut self, key: &str) {
        if let Some(i) = self.busy.iter().position(|k| k == key) {
            self.busy.remove(i);
        }
    }

    fn ask_to_stop(&mut self) {
        if self.is_taken() {
            return;
        }
        let Some(item) = self.current() else { return };
        match item.agent.as_ref().map(|a| (a.id.clone(), item.group)) {
            Some((Some(id), Group::Finished)) => {
                let name = item.name.replace('\n', " ");
                let transcript = item.session.as_ref().and_then(|s| self.index.transcript(s.row).ok());
                self.dialog = Dialog::Remove(Removal { id, key: item.key.clone(), name, transcript });
            }
            None => {
                self.say("It is not running.".into());
            }
            Some((Some(id), _)) => {
                self.dialog = Dialog::Stop { id, key: item.key.clone(), name: item.name.clone() };
            }
            Some((None, _)) => {
                self.say("It is open in another terminal. Stop it there.".into());
            }
        }
    }

    /// What `x` does to the selected agent, if anything.
    pub fn can_end(&self) -> Option<&'static str> {
        let item = self.current().filter(|i| i.agent.as_ref().is_some_and(|a| a.id.is_some()))?;
        Some(if item.group == Group::Finished { "remove" } else { "stop" })
    }

    /// What `r` does to the selected conversation, if anything.
    pub fn can_reply(&self) -> Option<&'static str> {
        let item = self.current().filter(|i| !self.is_sending(&i.key) && !self.busy.contains(&i.key))?;
        match &item.agent {
            Some(agent) if reply::asks_in_words(agent) && self.in_line(&item.key).is_some() => {
                Some("send message")
            }
            Some(agent) if reply::can_answer(agent) => Some("answer"),
            Some(agent) if !reply::can_write(agent) => None,
            Some(agent) if self.in_line(&item.key).is_some() => {
                Some(if agent.phase() == Phase::Working { "change message" } else { "send message" })
            }
            Some(_) => Some("write"),
            None => Some("continue"),
        }
    }

    fn send(&mut self, mut answer: reply::Answer) -> Action {
        if answer.request().is_none() && !self.line_up(&mut answer) {
            return Action::None;
        }
        if !answer.is_past() {
            if let Err(e) = self.show_sent(&answer) {
                self.replied(answer, Err(e));
                return Action::None;
            }
            self.opened = Some(answer.session.clone());
            return Action::Reply(answer, None);
        }
        let session = self.index.by_id(&answer.session).and_then(|s| s.context("the session is gone"));
        // Claude Code may have deleted it, and the archive still have it.
        let session = session.and_then(|s| self.index.restore(s.row).map(|_| s));
        match session.and_then(|s| self.show_sent(&answer).map(|_| s)) {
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
        if self.is_taken() {
            return;
        }
        let Some(item) = self.current() else { return };
        if self.is_sending(&item.key) {
            self.say("Your last message is still on its way.".into());
            return;
        }
        // Around a match in a long conversation, its end is not loaded.
        let end = match &item.session {
            Some(session) if !self.preview.to_end => {
                self.index.messages(session.row, None, self.show_tools).ok()
            }
            _ => None,
        };
        let messages = end.as_ref().unwrap_or(&self.preview.messages);
        // More than fits on a screen, and little enough to draw again with every key.
        let earlier = messages[messages.len().saturating_sub(20)..].to_vec();
        let name = item.name.replace('\n', " ");
        // The message that waits is next, also after a question that the agent ended with.
        let next = item.agent.as_ref().is_some_and(reply::asks_in_words) && self.in_line(&item.key).is_some();
        let reply = match (&item.agent, &item.session) {
            (Some(agent), _) => Reply::new(&name, agent, earlier),
            (None, Some(session)) => Ok(Reply::past(&name, session, earlier)),
            (None, None) => return,
        };
        match reply {
            Ok(mut reply) => {
                reply.asked &= !next;
                let session = reply.session().to_string();
                // Its agent was removed elsewhere, so there is no diff to show them in.
                if reply.is_past()
                    && let Some(comments) = self.take_comments(&session)
                {
                    self.keep(&session, &comments);
                }
                if reply.is_message() {
                    match self.take_from_line(&session) {
                        Ok(Some(text)) => (reply.text, reply.waited) = (text, true),
                        Ok(None) => {}
                        Err(e) => {
                            self.say(e.to_string());
                            return;
                        }
                    }
                }
                // A message that you kept is no answer, and a request would not even show it.
                let drafts = match reply.kind {
                    reply::Kind::Open => &mut self.drafts,
                    _ => &mut self.unanswered,
                };
                if !reply.waited
                    && let Some(text) = drafts.remove(&session)
                {
                    reply.text = text;
                }
                self.dialog = Dialog::Reply(Box::new(reply));
                self.refresh_chat();
                if self.chatting()
                    && let Err(e) = self.enter_chat()
                {
                    self.fail(format!("{e:#}"));
                }
            }
            Err(e) => {
                self.say(e.to_string());
            }
        }
    }

    pub fn offers_answers(&self) -> bool {
        self.offers_answers
    }

    pub fn set_offers_answers(&mut self, offers: bool) {
        self.preview_version += u64::from(self.offers_answers != offers);
        self.offers_answers = offers;
    }

    /// How many texts you typed are kept only until dogwatch quits.
    pub(super) fn kept(&self) -> usize {
        self.drafts.len() + self.unanswered.len() + self.unstarted.len()
    }

    /// Keeps a text for when you write to a conversation again. It goes back to the text field if
    /// that is still open, before what you typed since.
    pub(super) fn keep(&mut self, session: &str, text: &str) {
        if let Dialog::Reply(reply) = &mut self.dialog
            && reply.is_open_to(session)
        {
            let since = std::mem::replace(&mut reply.text, text.to_string());
            if !since.trim().is_empty() {
                line::join(&mut reply.text, &since);
            }
            return;
        }
        line::join(self.drafts.entry(session.into()).or_default(), text);
    }

    pub fn replied(&mut self, answer: reply::Answer, result: Result<()>) {
        self.sent_arrived(&answer.session, result.is_ok());
        if self.line_moved(&answer, &result) {
            return self.refresh_chat();
        }
        match result {
            Ok(()) => self.tell(Notice::done("Sent.")),
            Err(e) => {
                if answer.request().is_none() {
                    self.keep(&answer.session, &answer.typed);
                    self.answers_again(&answer);
                } else if !answer.typed.is_empty() {
                    line::join(self.unanswered.entry(answer.session).or_default(), &answer.typed);
                }
                self.notice = Some(Notice::error(format!("Not sent: {e:#}")));
            }
        }
    }

    /// Shows news. Good news from one agent does not take the place of bad news from another.
    pub fn tell(&mut self, notice: Notice) {
        if notice.matters() || self.notice.as_ref().is_none_or(|n| !n.matters()) {
            self.notice = Some(notice);
        }
    }

    fn say(&mut self, text: String) -> Action {
        self.tell(Notice::brief(text));
        Action::None
    }

    fn fail(&mut self, text: String) -> Action {
        self.tell(Notice::error(text));
        Action::None
    }

    /// Whether the keys go into a text field.
    fn typing(&self) -> bool {
        match &self.dialog {
            Dialog::NewAgent { .. } | Dialog::Move { .. } | Dialog::Comment { .. } => true,
            Dialog::Reply(reply) => reply.typing(),
            Dialog::None => !self.reading && (self.asking || self.search.is_some()),
            _ => false,
        }
    }

    pub fn expire_notice(&mut self, now: Instant) {
        self.notice.take_if(|n| n.until.is_some_and(|until| until <= now));
    }

    /// Time since an agent started, short enough for the list.
    pub fn since(&self, at_ms: i64) -> String {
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
    saved.iter().position(|s| *s == one_line(prompt))
}

/// A prompt as it is saved: the file has one on each line.
fn one_line(prompt: &str) -> String {
    prompt.trim().replace('\n', " ")
}

/// Applies a key to the end of a text field. Returns whether the text changed.
pub fn edit(text: &mut String, code: KeyCode, ctrl: bool) -> bool {
    let before = text.len();
    match code {
        KeyCode::Backspace => {
            // What looks like one character can be several, such as an accent after its letter.
            let last = text.grapheme_indices(true).next_back().map_or(0, |(i, _)| i);
            text.truncate(last);
        }
        KeyCode::Char('u') if ctrl => text.clear(),
        KeyCode::Char('w') if ctrl => {
            let kept = text.trim_end().rfind([' ', '\n']).map_or(0, |i| i + 1);
            text.truncate(kept);
        }
        KeyCode::Char(c) if !ctrl => text.push(c),
        _ => {}
    }
    text.len() != before
}
