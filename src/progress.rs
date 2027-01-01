//! Shows that a command is still at work. Everything here goes to the error stream, and the
//! spinner only to a terminal, so that scripts and pipes get the result and nothing else.

use ratatui::crossterm::terminal;
use std::io::{self, IsTerminal, Write};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// A dot that runs around in a circle.
pub const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
/// How long each of them is shown.
pub const STEP: Duration = Duration::from_millis(100);
/// What ends sooner than this needs no spinner, which would only flicker.
const DELAY: Duration = Duration::from_millis(200);

/// A spinner on the last line of the terminal. Dropping it takes it away.
pub struct Progress {
    line: Arc<(Mutex<Line>, Condvar)>,
    /// Draws the spinner. There is none outside of a terminal.
    drawing: Option<JoinHandle<()>>,
}

struct Line {
    what: String,
    /// How much is done, and of how much.
    count: Option<(usize, usize)>,
    shown: bool,
    ended: bool,
}

impl Progress {
    pub fn start(what: impl Into<String>) -> Progress {
        let line = Line { what: what.into(), count: None, shown: false, ended: false };
        let line = Arc::new((Mutex::new(line), Condvar::new()));
        let drawing = io::stderr().is_terminal().then(|| {
            let line = line.clone();
            thread::spawn(move || draw(&line))
        });
        Progress { line, drawing }
    }

    fn line(&self) -> MutexGuard<'_, Line> {
        self.line.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn count(&self, done: usize, total: usize) {
        self.line().count = Some((done, total));
    }

    /// Prints a line that stays, above the spinner.
    pub fn say(&self, text: &str) {
        let mut line = self.line();
        line.clear();
        let _ = writeln!(io::stderr(), "{text}");
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        self.line().ended = true;
        self.line.1.notify_all();
        if let Some(drawing) = self.drawing.take() {
            let _ = drawing.join();
        }
    }
}

impl Line {
    fn text(&self, width: usize) -> String {
        let count = self.count.map(|(done, total)| format!(" {done} of {total}")).unwrap_or_default();
        // A line that wraps could not be drawn over.
        format!("{}…{count}", self.what).chars().take(width).collect()
    }

    fn clear(&mut self) {
        if std::mem::take(&mut self.shown) {
            let _ = write!(io::stderr(), "\r\x1b[K");
        }
    }
}

fn draw((line, ended): &(Mutex<Line>, Condvar)) {
    let mut line = line.lock().unwrap_or_else(PoisonError::into_inner);
    let mut wait = DELAY;
    for frame in FRAMES.iter().cycle() {
        line = ended.wait_timeout_while(line, wait, |l| !l.ended).unwrap_or_else(PoisonError::into_inner).0;
        if line.ended {
            break;
        }
        // Some terminals say that they have no width at all.
        let width = terminal::size().map_or(0, |(width, _)| width as usize);
        let width = if width == 0 { 80 } else { width };
        let _ = write!(io::stderr(), "\r{frame} {}\x1b[K", line.text(width.saturating_sub(3)));
        line.shown = true;
        wait = STEP;
    }
    line.clear();
}
