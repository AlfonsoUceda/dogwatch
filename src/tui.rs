//! The event loop: owns the terminal, and keeps the slow work on other threads.

use crate::agents::{self, Agent};
use crate::app::{Action, App, Pause};
use crate::ask::{self, Running, Step};
use crate::index::Index;
use crate::ui::{self, View};
use anyhow::{Context, Result, bail};
use chrono::Local;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyEventKind};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{EnterAlternateScreen, enable_raw_mode};
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_secs(2);

enum Update {
    Agents(Result<Vec<Agent>>),
    /// A pass over the transcripts ended; says whether it changed anything.
    Indexed(Result<bool>),
    Stopped(Result<()>),
    /// News about a question, with its number.
    AskStep(u64, Step),
    Answered(u64, Result<String>),
}

pub fn run(claude: PathBuf, open_index: impl Fn() -> Result<Index>) -> Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        bail!("the interface needs a terminal; see `dogwatch --help` for commands that do not");
    }
    let home = dirs::home_dir().unwrap_or_default().to_string_lossy().into_owned();
    let here = std::env::current_dir().context("the current directory is gone")?;
    let index = open_index()?;
    let writer = open_index()?;
    let mut app = App::new(claude.clone(), index, home, here.to_string_lossy().into_owned());
    app.reload()?;

    // While Claude Code has the terminal, ctrl+c there must not end dogwatch. A handler
    // is reset to the default in child processes, unlike an ignored signal.
    let quit = Arc::new(AtomicBool::new(false));
    #[cfg(unix)]
    {
        use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
        signal_hook::flag::register(SIGINT, Arc::new(AtomicBool::new(false)))?;
        signal_hook::flag::register(SIGTERM, quit.clone())?;
        signal_hook::flag::register(SIGHUP, quit.clone())?;
    }

    let paused = Arc::new(AtomicBool::new(false));
    let (send, updates) = mpsc::channel();
    watch_agents(claude.clone(), send.clone(), paused.clone());
    watch_history(writer, send.clone(), paused.clone());

    let mut terminal = ratatui::init();
    let _ = execute!(io::stdout(), EnableBracketedPaste);
    let mut context =
        Loop { app, view: View::default(), updates, send, paused, quit, question: 0, running: None };
    let result = context.run(&mut terminal);
    let _ = execute!(io::stdout(), DisableBracketedPaste);
    ratatui::restore();
    result
}

fn watch_agents(claude: PathBuf, send: Sender<Update>, paused: Arc<AtomicBool>) {
    thread::spawn(move || {
        loop {
            if !paused.load(Ordering::Relaxed) && send.send(Update::Agents(agents::list(&claude))).is_err() {
                return;
            }
            thread::sleep(REFRESH);
        }
    });
}

fn watch_history(mut index: Index, send: Sender<Update>, paused: Arc<AtomicBool>) {
    thread::spawn(move || {
        loop {
            if !paused.load(Ordering::Relaxed) && send.send(Update::Indexed(index.refresh())).is_err() {
                return;
            }
            thread::sleep(REFRESH);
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
    /// Number of the latest question, to tell late news about a stopped one apart.
    question: u64,
    running: Option<Running>,
}

impl Loop {
    fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        let mut last_reload = Instant::now();
        let mut stale = false;
        while !self.quit.load(Ordering::Relaxed) {
            while let Ok(update) = self.updates.try_recv() {
                match update {
                    Update::Agents(listed) => self.app.set_agents(listed)?,
                    Update::Indexed(result) => {
                        stale |= self.app.indexing || matches!(result, Ok(true));
                        self.app.indexing = false;
                        if let Err(e) = result {
                            self.app.notice = Some(format!("Can't read the history: {e:#}"));
                        }
                    }
                    Update::Stopped(Ok(())) => {
                        self.app.notice = Some("Stopped. Its conversation is kept.".into())
                    }
                    Update::AskStep(n, step) if n == self.question => self.app.asking_step(&step),
                    Update::Answered(n, answer) if n == self.question => {
                        self.running = None;
                        self.app.finish_asking(answer.map_err(|e| format!("{e:#}")))?;
                    }
                    Update::AskStep(..) | Update::Answered(..) => {}
                    Update::Stopped(Err(e)) => self.app.notice = Some(format!("{e:#}")),
                }
            }
            // The first pass over a long history takes a while, so show it as it arrives.
            let partial = self.app.indexing && last_reload.elapsed() > Duration::from_secs(1);
            self.app.now = Local::now();
            if stale || partial {
                self.app.reload()?;
                last_reload = Instant::now();
                stale = false;
            }
            terminal.draw(|frame| ui::draw(frame, &mut self.app, &mut self.view))?;

            if !event::poll(Duration::from_millis(250))? {
                continue;
            }
            // Take all waiting input before drawing again, so held keys do not lag behind.
            loop {
                let action = match event::read()? {
                    Event::Key(key) if key.kind != KeyEventKind::Release => {
                        self.app.key(key, self.view.page, self.view.top)?
                    }
                    Event::Paste(text) => self.app.paste(&text).map(|()| Action::None)?,
                    _ => Action::None,
                };
                match action {
                    Action::None => {}
                    Action::Quit => return Ok(()),
                    Action::Stop(id) => {
                        self.app.notice = Some("Stopping…".into());
                        let (send, claude) = (self.send.clone(), self.app.claude.clone());
                        thread::spawn(move || {
                            let _ = send.send(Update::Stopped(agents::stop(&claude, &id)));
                            let _ = send.send(Update::Agents(agents::list(&claude)));
                        });
                    }
                    Action::Ask { question, earlier } => self.ask(&question, &earlier)?,
                    Action::StopAsking => {
                        self.question += 1;
                        self.running = None;
                    }
                    Action::Run { command, pause } => {
                        self.hand_over(terminal, command, pause)?;
                        break;
                    }
                }
                if !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
        Ok(())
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

    /// Lends the terminal to a command, and takes it back when the command ends.
    fn hand_over(
        &mut self,
        terminal: &mut DefaultTerminal,
        mut command: Command,
        pause: Pause,
    ) -> Result<()> {
        self.paused.store(true, Ordering::Relaxed);
        let _ = execute!(io::stdout(), DisableBracketedPaste);
        ratatui::restore();
        let status = command.status();
        let failed = !matches!(&status, Ok(s) if s.success());
        if let Err(e) = &status {
            println!("Could not start {}: {e}", self.app.claude.display());
        }
        if (failed || pause == Pause::Always) && !self.quit.load(Ordering::Relaxed) {
            print!("\r\nPress enter to go back to dogwatch ");
            io::stdout().flush()?;
            io::stdin().read_line(&mut String::new())?;
        }
        enable_raw_mode()?;
        execute!(io::stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
        terminal.clear()?;
        self.paused.store(false, Ordering::Relaxed);
        let listed = agents::list(&self.app.claude);
        self.app.set_agents(listed)
    }
}
