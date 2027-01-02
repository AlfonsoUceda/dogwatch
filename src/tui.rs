//! The event loop: owns the terminal, and keeps the slow work on other threads.

use crate::agents::{self, Agent, Phase};
use crate::app::line::{self, Line};
use crate::app::{Action, App, Notice, Removal, Task, Tone};
use crate::archive;
use crate::ask::{self, Running, Step};
use crate::changes::{self, Changes, Target};
use crate::clipboard;
use crate::everywhere;
use crate::index::{self, Index, Session};
use crate::modes::{self, Mode, Switched};
use crate::notify::{self, Channel, Route, Watch};
use crate::open;
use crate::prompts;
use crate::pulls::{self, Pull, Wanted, Watcher};
use crate::relocate::Moved;
use crate::remove::{self, Removed};
use crate::reply::Answer;
use crate::skills::{self, Skill};
use crate::transcript::work;
use crate::ui::{self, View};
use anyhow::{Context, Result, bail};
use chrono::Local;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, Event, KeyEventKind,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{EnterAlternateScreen, enable_raw_mode};
use std::collections::HashMap;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const GH: &str = "gh";
const REFRESH: Duration = Duration::from_secs(2);
/// How long dogwatch counts as in use after a key, a click or a change of focus.
const IN_USE: Duration = Duration::from_secs(60);
/// How often to list the agents while dogwatch is not in use. Each time starts Claude Code, which
/// takes far more of the processor than dogwatch itself.
const REFRESH_WORKING: Duration = Duration::from_secs(5);
const REFRESH_QUIET: Duration = Duration::from_secs(10);
/// The longest that the screen stays as it is when nothing happens.
const REDRAW: Duration = Duration::from_secs(1);
/// How often to look at what the agents do, while dogwatch is in use.
const FOLLOW: Duration = Duration::from_secs(1);
/// How long changes to agents can go on after dogwatch was told to end.
const LAST_JOBS: Duration = Duration::from_secs(60);
/// Asks for clicks, drags and the wheel. Crossterm's own command also asks for every movement,
/// which would draw the screen all the time.
const TAKE_MOUSE: &str = "\x1b[?1000h\x1b[?1002h\x1b[?1006h";

enum Update {
    /// With the time the listing began, because listings can arrive out of order.
    Agents(Instant, Result<Vec<Agent>>),
    /// A pass over the transcripts ended; says whether it changed anything.
    Indexed(Result<bool>),
    Archive(Option<archive::Summary>),
    /// Whether `dogwatch answers on` would let you answer more agents.
    Answers(bool),
    ArchiveFailed(anyhow::Error),
    /// The agent with this key was stopped, or not.
    Stopped(String, Result<()>),
    Removed(Removal, Result<Removed>),
    Replied(Answer, Result<()>),
    /// The conversation with this key can be opened, or not.
    Opens(String, Result<Command>),
    /// An agent was started with this task, or not.
    Started(Task, Result<Option<String>>),
    /// The agent with this conversation was moved to this folder, or not.
    Moved(String, String, Result<Moved>),
    Logs(String, Result<String>),
    /// The agent with this conversation was switched to another mode, or not.
    Switched(String, Switched),
    SawMode(String, Mode),
    /// The desktop could not show an alert.
    AlertFailed,
    /// News about a question, with its number.
    AskStep(u64, Step),
    Answered(u64, Result<String>),
    Changes(Target, Result<Changes>),
    Skills(String, Result<Vec<Skill>>),
    Pulls(HashMap<String, Pull>),
    /// What the agents do has changed.
    Work(work::Seen),
    BrowserFailed(anyhow::Error),
    /// The text went to the clipboard, or no command could do that.
    Copied(String, bool),
}

pub fn run(claude: PathBuf, alerts: Channel, open_index: impl Fn() -> Result<Index>) -> Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        bail!("the interface needs a terminal; see `dogwatch --help` for commands that do not");
    }
    let home = dirs::home_dir().unwrap_or_default().to_string_lossy().into_owned();
    let here = std::env::current_dir().context("the current directory is gone")?;
    let index = open_index()?;
    let writer = open_index()?;
    let mut app = App::new(claude.clone(), index, home, here.to_string_lossy().into_owned());
    app.prompts = prompts::default_path();
    app.line = Line::open(line::default_folder());
    app.reload()?;

    // While Claude Code has the terminal, ctrl+c there must not end dogwatch. A handler
    // is reset to the default in child processes, unlike an ignored signal.
    let quit = Arc::new(AtomicBool::new(false));
    let jobs = Arc::new(AtomicUsize::new(0));
    #[cfg(unix)]
    {
        use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
        signal_hook::flag::register(SIGINT, Arc::new(AtomicBool::new(false)))?;
        signal_hook::flag::register(SIGTERM, quit.clone())?;
        signal_hook::flag::register(SIGHUP, quit.clone())?;
        let closed = Arc::new(AtomicBool::new(false));
        signal_hook::flag::register(SIGHUP, closed.clone())?;
        end_without_terminal(closed, jobs.clone());
    }

    let paused = Arc::new(AtomicBool::new(false));
    let (send, updates) = mpsc::channel();
    let pace = Arc::new(Mutex::new(REFRESH));
    let (hurry, hurried) = mpsc::channel();
    watch_agents(claude.clone(), send.clone(), paused.clone(), pace.clone(), hurried);
    watch_history(writer, send.clone(), paused.clone());
    let wanted_pulls = Arc::new(Mutex::new(Vec::new()));
    watch_pulls(wanted_pulls.clone(), send.clone(), paused.clone());
    let (follow, followed) = mpsc::channel();
    watch_work(followed, send.clone(), paused.clone(), pace.clone());

    // Otherwise a shell would get the mouse as typed text after a crash.
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(io::stdout(), DisableMouseCapture);
        report(info);
    }));
    let mut terminal = ratatui::init();
    let _ = execute!(io::stdout(), EnableBracketedPaste, EnableFocusChange);
    let mut context = Loop {
        app,
        view: View::default(),
        updates,
        send,
        paused,
        quit,
        listed_at: None,
        watch: Watch::default(),
        route: Route::choose(alerts),
        focused: false,
        question: 0,
        running: None,
        changes: None,
        skills: None,
        wanted_pulls,
        wanted_work: None,
        follow,
        mouse: false,
        jobs: jobs.clone(),
        leaving: false,
        used: Instant::now(),
        pace,
        hurry,
    };
    let result = context.run(&mut terminal);
    let _ = execute!(io::stdout(), DisableBracketedPaste, DisableFocusChange, DisableMouseCapture);
    ratatui::restore();
    if context.quit.load(Ordering::Relaxed) {
        wait_for(&jobs);
    }
    let waiting = match context.app.in_line_count() {
        0 => String::new(),
        1 => "1 message waits in line. dogwatch sends it once you open it again.\n".into(),
        n => format!("{n} messages wait in line. dogwatch sends them once you open it again.\n"),
    };
    // The terminal can be gone by now.
    let _ = io::stdout().write_all(waiting.as_bytes());
    result
}

/// Ends dogwatch when its terminal was closed. Crossterm never returns from reading a terminal
/// that is gone, so the event loop would go on for good, with a busy processor.
#[cfg(unix)]
fn end_without_terminal(closed: Arc<AtomicBool>, jobs: Arc<AtomicUsize>) {
    thread::spawn(move || {
        while !closed.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(250));
        }
        wait_for(&jobs);
        // The event loop ends by itself if it still can.
        thread::sleep(Duration::from_secs(1));
        std::process::exit(0);
    });
}

/// Lets changes to agents end. One of them can be stopped, to start again with a message.
fn wait_for(jobs: &AtomicUsize) {
    let deadline = Instant::now() + LAST_JOBS;
    while jobs.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
}

/// How long to wait before listing the agents again.
fn pace(unused: Duration, agents: &[Agent]) -> Duration {
    if unused < IN_USE {
        REFRESH
    } else if agents.iter().any(|a| a.phase() == Phase::Working) {
        REFRESH_WORKING
    } else {
        REFRESH_QUIET
    }
}

fn watch_agents(
    claude: PathBuf,
    send: Sender<Update>,
    paused: Arc<AtomicBool>,
    pace: Arc<Mutex<Duration>>,
    hurried: Receiver<()>,
) {
    thread::spawn(move || {
        loop {
            // Claude Code does not start in a folder that is gone, like a removed git worktree.
            if std::env::current_dir().is_err() {
                let _ = std::env::set_current_dir(dirs::home_dir().unwrap_or_else(|| "/".into()));
            }
            if !paused.load(Ordering::Relaxed) && send.send(list_agents(&claude)).is_err() {
                return;
            }
            let wait = pace.lock().map_or(REFRESH, |pace| *pace);
            if hurried.recv_timeout(wait) == Err(RecvTimeoutError::Disconnected) {
                return;
            }
        }
    });
}

fn list_agents(claude: &Path) -> Update {
    let began = Instant::now();
    Update::Agents(began, agents::list(claude))
}

fn watch_history(mut index: Index, send: Sender<Update>, paused: Arc<AtomicBool>) {
    thread::spawn(move || {
        loop {
            if !paused.load(Ordering::Relaxed) {
                let _ = send.send(Update::Archive(index.archive_summary()));
                let _ = send.send(Update::Answers(everywhere::is_offered()));
                if send.send(Update::Indexed(index.refresh())).is_err() {
                    return;
                }
                if let Err(e) = index.save_transcripts() {
                    let _ = send.send(Update::ArchiveFailed(e));
                }
            }
            thread::sleep(REFRESH);
        }
    });
}

/// Asks GitHub about one agent at a time, on a thread of its own because the network is slow.
fn watch_pulls(wanted: Arc<Mutex<Vec<Wanted>>>, send: Sender<Update>, paused: Arc<AtomicBool>) {
    thread::spawn(move || {
        let mut watcher = Watcher::new(GH.into());
        loop {
            let agents = wanted.lock().map(|w| w.clone()).unwrap_or_default();
            watcher.forget_all_but(&agents);
            for agent in &agents {
                if paused.load(Ordering::Relaxed) {
                    break;
                }
                match watcher.check(agent) {
                    Ok(false) => {}
                    Ok(true) if send.send(Update::Pulls(watcher.pulls())).is_ok() => {}
                    // Without `gh` there is nothing to look for.
                    _ => return,
                }
            }
            thread::sleep(REFRESH);
        }
    });
}

/// Follows what the agents do. Something else to follow ends the wait.
fn watch_work(
    wanted: Receiver<work::Wanted>,
    send: Sender<Update>,
    paused: Arc<AtomicBool>,
    pace: Arc<Mutex<Duration>>,
) {
    thread::spawn(move || {
        let mut watcher = work::Watcher::default();
        let mut follow = work::Wanted::default();
        let mut last = work::Seen::default();
        loop {
            let wait = pace.lock().map_or(REFRESH, |pace| *pace);
            match wanted.recv_timeout(if wait == REFRESH { FOLLOW } else { wait }) {
                Ok(new) => follow = wanted.try_iter().last().unwrap_or(new),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if paused.load(Ordering::Relaxed) {
                continue;
            }
            let seen = watcher.look(&follow);
            if seen != last {
                if send.send(Update::Work(seen.clone())).is_err() {
                    return;
                }
                last = seen;
            }
        }
    });
}

struct Loop {
    app: App,
    view: View,
    updates: Receiver<Update>,
    send: Sender<Update>,
    paused: Arc<AtomicBool>,
    quit: Arc<AtomicBool>,
    /// When the listing on screen began.
    listed_at: Option<Instant>,
    watch: Watch,
    route: Route,
    /// Stays false in terminals that do not report focus, so they always get alerts.
    focused: bool,
    /// Number of the latest question, to tell late news about a stopped one apart.
    question: u64,
    running: Option<Running>,
    /// The changes asked for last. The time is when they came, `None` while git is busy.
    changes: Option<(Target, Option<Instant>)>,
    /// The folder whose skills were asked for last.
    skills: Option<String>,
    /// The agents on screen, for the thread that looks for their pull requests.
    wanted_pulls: Arc<Mutex<Vec<Wanted>>>,
    /// Whose work is being followed, and the thread that does it.
    wanted_work: Option<work::Wanted>,
    follow: Sender<work::Wanted>,
    /// Whether the terminal sends the mouse here instead of selecting text by itself.
    mouse: bool,
    /// How many changes to agents are going on.
    jobs: Arc<AtomicUsize>,
    /// Whether to close once they have ended.
    leaving: bool,
    /// When you last did something here.
    used: Instant,
    /// How long the thread that lists the agents waits between two times.
    pace: Arc<Mutex<Duration>>,
    /// Ends that wait early.
    hurry: Sender<()>,
}

impl Loop {
    fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        let mut last_reload = Instant::now();
        let mut stale = false;
        let mut drawn: Option<Instant> = None;
        while !self.quit.load(Ordering::Relaxed) {
            // Asked before taking in the results, so that none of them is missed.
            let idle = self.jobs.load(Ordering::SeqCst) == 0;
            while let Ok(update) = self.updates.try_recv() {
                drawn = None;
                match update {
                    Update::Agents(began, listed) => self.set_agents(began, listed, !self.focused)?,
                    Update::Indexed(result) => {
                        stale |= self.app.indexing || matches!(result, Ok(true));
                        self.app.indexing = false;
                        if let Err(e) = result {
                            if index::is_damaged(&e) {
                                return Err(e);
                            }
                            self.app.notice = Some(Notice::error(format!("Can't read the history: {e:#}")));
                        }
                    }
                    Update::Archive(summary) => self.app.archive = summary,
                    Update::Answers(offered) => self.app.set_offers_answers(offered),
                    Update::ArchiveFailed(e) => {
                        self.app.notice = Some(Notice::error(format!("Can't save to the archive: {e:#}")));
                    }
                    Update::Stopped(key, result) => {
                        self.leaving &= result.is_ok();
                        self.app.stopped(&key, result);
                    }
                    Update::Removed(of, result) => {
                        self.leaving &= matches!(result, Ok(Removed::Gone));
                        self.app.removed(of, result);
                    }
                    Update::Replied(answer, result) => {
                        self.leaving &= result.is_ok();
                        let alone = answer.is_by_itself() && !self.focused;
                        self.app.replied(answer, result);
                        if let Some(notice) =
                            self.app.notice.as_ref().filter(|n| alone && n.tone == Tone::Failed)
                        {
                            self.alert(notice.text.clone())?;
                        }
                    }
                    Update::Opens(key, result) => {
                        self.leaving &= result.is_ok();
                        if let Some(command) = self.app.ready_to_open(key, result) {
                            self.hand_over(terminal, command)?;
                            self.look_at_mode();
                        }
                    }
                    Update::Started(task, result) => {
                        self.leaving &= result.is_ok();
                        self.app.launched(task, result);
                    }
                    Update::Moved(session, to, result) => {
                        self.leaving &= result.is_ok();
                        self.app.moved(&session, &to, result);
                    }
                    Update::Logs(id, result) => {
                        self.app.set_logs(&id, result.map_err(|e| format!("{e:#}")));
                    }
                    Update::Switched(session, done) => {
                        self.leaving &= done.result.is_ok();
                        self.app.switched(&session, done)?;
                    }
                    Update::SawMode(session, mode) => self.app.saw_mode(&session, mode)?,
                    Update::AlertFailed => Route::Bell.write(&mut io::stdout(), "")?,
                    Update::AskStep(n, step) if n == self.question => self.app.asking_step(&step),
                    Update::Answered(n, answer) if n == self.question => {
                        self.running = None;
                        self.app.finish_asking(answer.map_err(|e| format!("{e:#}")))?;
                    }
                    Update::AskStep(..) | Update::Answered(..) => {}
                    Update::Changes(target, result) => {
                        self.changes = Some((target.clone(), Some(Instant::now())));
                        self.app.set_changes(target, result.map_err(|e| format!("{e:#}")));
                    }
                    Update::Skills(folder, result) => {
                        self.app.set_skills(folder, result.map_err(|e| format!("{e:#}")));
                    }
                    Update::BrowserFailed(e) => self.app.notice = Some(Notice::error(format!("{e:#}"))),
                    Update::Copied(text, done) => {
                        let much = match text.chars().count() {
                            1 => "1 character".into(),
                            n => format!("{n} characters"),
                        };
                        self.app.tell(if done {
                            Notice::done(format!("Copied {much}."))
                        } else {
                            clipboard::ask_terminal(&mut io::stdout(), &text)?;
                            let text =
                                format!("Asked your terminal to copy {much}. Some terminals don't allow it.");
                            Notice::long(Tone::Plain, text)
                        });
                    }
                    Update::Pulls(pulls) => self.app.pulls = pulls,
                    Update::Work(seen) => self.app.set_work(seen)?,
                }
            }
            if self.leaving && idle {
                return Ok(());
            }
            // The first pass over a long history takes a while, so show it as it arrives.
            let partial = self.app.indexing && last_reload.elapsed() > Duration::from_secs(1);
            self.app.now = Local::now();
            if stale || partial {
                self.app.reload()?;
                last_reload = Instant::now();
                stale = false;
                drawn = None;
            }
            if !self.leaving
                && let Action::Reply(answer, past) = self.app.next_in_line()
            {
                self.deliver(answer, past);
                drawn = None;
            }
            self.set_pace();
            if drawn.is_none() {
                self.follow_work()?;
            }
            let had_notice = self.app.notice.is_some();
            self.app.expire_notice(Instant::now());
            self.read_changes();
            self.read_skills();
            // A notice can end at any moment, and a spinner or a drag moves by itself.
            let moving = self.view.spinning || self.app.notice.is_some() || self.app.is_dragging_outside();
            if moving || had_notice || drawn.is_none_or(|at| at.elapsed() >= REDRAW) {
                terminal.draw(|frame| ui::draw(frame, &mut self.app, &mut self.view))?;
                drawn = Some(Instant::now());
            }
            self.take_mouse(!self.app.shown.area.is_empty() && !self.app.chatting())?;

            let wait = match () {
                _ if self.app.is_dragging_outside() => 50,
                _ if self.view.spinning => ui::SPIN as u64,
                _ => 250,
            };
            if !event::poll(Duration::from_millis(wait))? {
                self.app.keep_dragging();
                continue;
            }
            drawn = None;
            self.used = Instant::now();
            // Take all waiting input before drawing again, so held keys do not lag behind.
            loop {
                let event = event::read()?;
                let typed = matches!(event, Event::Key(_) | Event::Paste(_));
                let action = match event {
                    Event::Key(key) if key.kind != KeyEventKind::Release => {
                        self.app.key(key, self.view.page, self.view.top)?
                    }
                    Event::Mouse(mouse) => self.app.mouse(mouse)?,
                    Event::FocusGained | Event::FocusLost => {
                        self.focused = event == Event::FocusGained;
                        Action::None
                    }
                    Event::Paste(text) => self.app.paste(&text).map(|()| Action::None)?,
                    _ => Action::None,
                };
                // Going on with something else means to stay.
                self.leaving &= !typed || matches!(action, Action::Quit);
                match action {
                    Action::None => {}
                    // An agent can be stopped at this moment, to start again with your message.
                    Action::Quit if self.jobs.load(Ordering::SeqCst) > 0 && !self.leaving => {
                        self.leaving = true;
                        let text = "Finishing what you started, then closing. Press again to close now.";
                        self.app.notice = Some(Notice::ongoing(text));
                    }
                    Action::Quit => return Ok(()),
                    Action::Stop(id, key) => {
                        self.app.notice = Some(Notice::ongoing("Stopping…"));
                        self.change(move |claude| Update::Stopped(key, agents::stop(claude, &id)));
                    }
                    Action::Remove(of, loss) => {
                        self.app.notice = Some(Notice::ongoing("Removing…"));
                        self.change(move |claude| {
                            let result = match loss {
                                Some(loss) => remove::discard(claude, &of.id, &loss),
                                None => remove::remove(claude, &of.id, of.transcript.as_deref()),
                            };
                            Update::Removed(of, result)
                        });
                    }
                    Action::Start(mut command, task) => {
                        self.app.notice = Some(Notice::ongoing("Starting…"));
                        self.change(move |_| {
                            let result = agents::start(&mut command);
                            Update::Started(task, result)
                        });
                    }
                    Action::Move(moving, to) => {
                        self.app.notice = Some(Notice::ongoing("Moving…"));
                        self.change(move |claude| {
                            let result = moving.run(claude, &to);
                            Update::Moved(moving.session().into(), to, result)
                        });
                    }
                    Action::Logs(id) => {
                        let (send, claude) = (self.send.clone(), self.app.claude.clone());
                        thread::spawn(move || {
                            let result = agents::logs(&claude, &id);
                            let _ = send.send(Update::Logs(id, result));
                        });
                    }
                    Action::Switch { id, session, to } => {
                        self.app.notice = Some(Notice::ongoing(&format!("Switching to {}…", to.label())));
                        self.change(move |claude| {
                            let done = modes::switch(claude, &id, to);
                            Update::Switched(session, done)
                        });
                    }
                    Action::Reply(answer, past) => self.reply(answer, past),
                    Action::Ask { question, earlier } => self.ask(&question, &earlier)?,
                    Action::Copy(text) => {
                        let send = self.send.clone();
                        thread::spawn(move || {
                            let done = clipboard::copy(&text);
                            let _ = send.send(Update::Copied(text, done));
                        });
                    }
                    Action::Browse(url) => {
                        let send = self.send.clone();
                        thread::spawn(move || {
                            if let Err(e) = pulls::open(Path::new(GH), &url) {
                                let _ = send.send(Update::BrowserFailed(e));
                            }
                        });
                    }
                    Action::StopAsking => {
                        self.question += 1;
                        self.running = None;
                    }
                    Action::Open(key, past) => {
                        self.app.notice = Some(Notice::ongoing("Opening…"));
                        self.change(move |claude| {
                            let result = open::prepare(claude, &key, past.as_ref());
                            Update::Opens(key, result)
                        });
                    }
                }
                if !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
        Ok(())
    }

    fn reply(&mut self, answer: Answer, past: Option<Session>) {
        self.app.notice = Some(Notice::ongoing("Sending…"));
        self.deliver(answer, past);
    }

    fn deliver(&self, answer: Answer, past: Option<Session>) {
        self.change(move |claude| {
            let result = answer.send(claude, past.as_ref());
            Update::Replied(answer, result)
        });
    }

    /// Lists the agents less often while nobody is here, and right away when somebody is back.
    fn set_pace(&self) {
        let new = pace(self.used.elapsed(), &self.app.agents);
        if let Ok(mut pace) = self.pace.lock() {
            if new < *pace {
                let _ = self.hurry.send(());
            }
            *pace = new;
        }
    }

    /// Does something to an agent on another thread, and lists the agents after it.
    fn change(&self, work: impl FnOnce(&Path) -> Update + Send + 'static) {
        self.jobs.fetch_add(1, Ordering::SeqCst);
        let (send, claude, jobs) = (self.send.clone(), self.app.claude.clone(), self.jobs.clone());
        thread::spawn(move || {
            let _ = send.send(work(&claude));
            jobs.fetch_sub(1, Ordering::SeqCst);
            let _ = send.send(list_agents(&claude));
        });
    }

    /// Takes the mouse only while a conversation is on screen. Everywhere else the terminal
    /// selects text by itself, as it would without dogwatch.
    fn take_mouse(&mut self, take: bool) -> Result<()> {
        if self.mouse != take {
            self.mouse = take;
            let mut out = io::stdout();
            if take {
                write!(out, "{TAKE_MOUSE}")?;
                out.flush()?;
            } else {
                execute!(out, DisableMouseCapture)?;
            }
        }
        Ok(())
    }

    fn set_agents(&mut self, began: Instant, listed: Result<Vec<Agent>>, alert: bool) -> Result<()> {
        if self.listed_at.is_some_and(|last| began < last) {
            return Ok(());
        }
        self.listed_at = Some(began);
        if let Ok(agents) = &listed
            && let Some(text) = self.watch.update(agents, |a| self.app.goes_on(a))
            && alert
        {
            self.alert(text)?;
        }
        self.app.set_agents(listed)?;
        if let Ok(mut wanted) = self.wanted_pulls.lock() {
            *wanted = self.app.wanted_pulls()?;
        }
        Ok(())
    }

    fn follow_work(&mut self) -> Result<()> {
        let wanted = self.app.wanted_work()?;
        if self.wanted_work.as_ref() != Some(&wanted) {
            let _ = self.follow.send(wanted.clone());
            self.wanted_work = Some(wanted);
        }
        Ok(())
    }

    fn alert(&self, text: String) -> Result<()> {
        if self.route == Route::Desktop {
            let send = self.send.clone();
            thread::spawn(move || {
                if !notify::send_to_desktop(&text) {
                    let _ = send.send(Update::AlertFailed);
                }
            });
            return Ok(());
        }
        Ok(self.route.write(&mut io::stdout(), &text)?)
    }

    fn ask(&mut self, question: &str, earlier: &[(String, String)]) -> Result<()> {
        self.question += 1;
        let number = self.question;
        match ask::start(&self.app.claude, &self.app.index.folder, question, earlier) {
            Ok((running, output)) => {
                self.running = Some(running);
                let send = self.send.clone();
                thread::spawn(move || {
                    let answer = output.answer(|step| {
                        let _ = send.send(Update::AskStep(number, step));
                    });
                    let _ = send.send(Update::Answered(number, answer));
                });
                Ok(())
            }
            Err(e) => self.app.finish_asking(Err(format!("{e:#}"))),
        }
    }

    /// Reads the changes on screen again every few seconds, one git at a time.
    fn read_changes(&mut self) {
        let Some(target) = self.app.wanted_changes() else { return };
        let due = match &self.changes {
            None => true,
            Some((_, None)) => false,
            Some((last, Some(at))) => {
                // A large diff keeps git busy, so this waits as long as listing the agents does.
                *last != target || at.elapsed() > pace(self.used.elapsed(), &self.app.agents)
            }
        };
        if due {
            self.changes = Some((target.clone(), None));
            let send = self.send.clone();
            thread::spawn(move || {
                let result = changes::read(&target);
                let _ = send.send(Update::Changes(target, result));
            });
        }
    }

    /// Reads the skills once for each prompt that starts with a slash, so that new ones show up.
    fn read_skills(&mut self) {
        let wanted = self.app.wanted_skills();
        if self.skills == wanted {
            return;
        }
        self.skills = wanted.clone();
        if let Some(folder) = wanted {
            let send = self.send.clone();
            let (claude, neutral) = (self.app.claude.clone(), self.app.index.folder.clone());
            thread::spawn(move || {
                let result = skills::list(&claude, &neutral, Path::new(&folder));
                let _ = send.send(Update::Skills(folder, result));
            });
        }
    }

    /// You may have switched the mode in Claude Code, which reports it only with the next turn.
    fn look_at_mode(&self) {
        let Some(agent) = self.app.current().and_then(|i| i.agent.clone()) else { return };
        let Some(session) = agent.session_id.clone() else { return };
        let (send, claude) = (self.send.clone(), self.app.claude.clone());
        thread::spawn(move || {
            if let Some(mode) = modes::look(&claude, &agent) {
                let _ = send.send(Update::SawMode(session, mode));
            }
        });
    }

    /// Lends the terminal to a command, and takes it back when the command ends.
    fn hand_over(&mut self, terminal: &mut DefaultTerminal, mut command: Command) -> Result<()> {
        self.paused.store(true, Ordering::Relaxed);
        self.take_mouse(false)?;
        let _ = execute!(io::stdout(), DisableBracketedPaste, DisableFocusChange);
        ratatui::restore();
        let status = command.status();
        let failed = !matches!(&status, Ok(s) if s.success());
        if let Err(e) = &status {
            println!("Could not start {}: {e}", self.app.claude.display());
        }
        if failed && !self.quit.load(Ordering::Relaxed) {
            print!("\r\nPress enter to go back to dogwatch ");
            io::stdout().flush()?;
            io::stdin().read_line(&mut String::new())?;
        }
        enable_raw_mode()?;
        execute!(io::stdout(), EnterAlternateScreen, EnableBracketedPaste, EnableFocusChange)?;
        self.focused = false;
        self.used = Instant::now();
        terminal.clear()?;
        self.paused.store(false, Ordering::Relaxed);
        // You are back at the list, which shows what changed, so no alert.
        let began = Instant::now();
        let listed = agents::list(&self.app.claude);
        self.set_agents(began, listed, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_the_agents_less_often_while_nobody_is_here() {
        let agent = |status: &str| Agent { status: Some(status.into()), ..Default::default() };
        let (busy, idle) = ([agent("idle"), agent("busy")], [agent("idle")]);
        assert_eq!(pace(Duration::from_secs(5), &idle), REFRESH);
        assert_eq!(pace(IN_USE, &busy), REFRESH_WORKING);
        assert_eq!(pace(IN_USE, &idle), REFRESH_QUIET);
    }
}
