//! Comments on what an agent changed: choosing lines of the diff, writing below them, and
//! sending all of it to the agent as one message.
//!
//! The agent can go on editing in the meantime. Comments stay with the code that they are
//! about, not with its line number, and say so when that code is gone.

use super::{Action, App, Dialog, edit};
use crate::changes::{Changes, DiffLine, FileChange};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::ops::Range;

/// How many lines around the chosen ones help to find them again.
const AROUND: usize = 3;
/// Most lines of code that one comment repeats to the agent.
const QUOTED: usize = 20;

/// Some lines of a file in the diff.
#[derive(Debug, Clone, PartialEq)]
pub struct Anchor {
    pub path: String,
    /// The first of them, as a position in the lines of its file.
    at: usize,
    lines: Vec<DiffLine>,
    before: Vec<DiffLine>,
    after: Vec<DiffLine>,
    /// Where they are in the file, in words.
    place: String,
    /// Whether they are not in the diff any more.
    pub lost: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Comment {
    /// The key of the agent.
    agent: String,
    pub on: Anchor,
    pub text: String,
    /// Left before it was finished, so it is not sent.
    pub draft: bool,
}

/// The lines chosen in the diff. Without a mark, only the one with the cursor.
#[derive(Debug, Clone)]
pub struct Choice {
    agent: String,
    mark: Option<Anchor>,
    cursor: Anchor,
}

/// Whether two lines have the same code. An added line is no longer one once it is committed.
fn same(a: &DiffLine, b: &DiffLine) -> bool {
    use DiffLine::*;
    match (a, b) {
        (Part(_), Part(_)) => true,
        (Same(_, a) | Added(_, a), Same(_, b) | Added(_, b)) | (Removed(a), Removed(b)) => a == b,
        _ => false,
    }
}

fn number(line: &DiffLine) -> Option<usize> {
    match line {
        DiffLine::Same(n, _) | DiffLine::Added(n, _) => Some(*n),
        _ => None,
    }
}

fn is_code(line: &DiffLine) -> bool {
    !matches!(line, DiffLine::Part(_))
}

fn place(file: &FileChange, range: &Range<usize>) -> String {
    let mut numbers = file.lines[range.clone()].iter().filter_map(number);
    if let Some(first) = numbers.next() {
        return match numbers.next_back() {
            Some(last) => format!("lines {first} to {last}"),
            None => format!("line {first}"),
        };
    }
    let next = file.lines[range.end..].iter().find_map(number);
    let previous = || file.lines[..range.start].iter().rev().find_map(number);
    match (next, previous()) {
        (Some(n), _) => format!("removed before line {n}"),
        (None, Some(n)) => format!("removed after line {n}"),
        (None, None) => "removed".into(),
    }
}

impl Anchor {
    fn new(file: &FileChange, range: Range<usize>) -> Anchor {
        let lines = &file.lines;
        Anchor {
            path: file.path.clone(),
            at: range.start,
            before: lines[range.start.saturating_sub(AROUND)..range.start].to_vec(),
            after: lines[range.end..(range.end + AROUND).min(lines.len())].to_vec(),
            place: place(file, &range),
            lines: lines[range].to_vec(),
            lost: false,
        }
    }

    /// The position of its file, and its lines in there. Code that is gone leaves one line near
    /// it, which is code too: the cursor goes nowhere else.
    pub fn find(&self, changes: &Changes) -> Option<(usize, Range<usize>)> {
        let i = changes.files.iter().position(|f| f.path == self.path)?;
        let lines = &changes.files[i].lines;
        let at = self.at.min(lines.len().checked_sub(1)?);
        if !self.lost {
            return Some((i, at..(at + self.lines.len()).min(lines.len())));
        }
        let code = (0..lines.len()).filter(|n| is_code(&lines[*n]));
        code.min_by_key(|n| n.abs_diff(at)).map(|at| (i, at..at + 1))
    }

    /// Looks for its lines in newer changes.
    fn follow(&mut self, changes: &Changes) {
        let is_it = |f: &&FileChange| f.path == self.path || f.from.as_ref() == Some(&self.path);
        let Some(file) = changes.files.iter().find(is_it) else {
            self.lost = true;
            return;
        };
        let around = |at: usize| {
            let before = file.lines[..at].iter().rev().zip(self.before.iter().rev());
            let after = file.lines[at + self.lines.len()..].iter().zip(&self.after);
            before.take_while(|(a, b)| same(a, b)).count() + after.take_while(|(a, b)| same(a, b)).count()
        };
        let equal = |w: &[DiffLine]| w.iter().zip(&self.lines).all(|(a, b)| same(a, b));
        let found: Vec<usize> = file
            .lines
            .windows(self.lines.len())
            .enumerate()
            .filter(|(_, window)| equal(window))
            .map(|(at, _)| at)
            .collect();
        let best = found.iter().max_by_key(|at| (around(**at), std::cmp::Reverse(at.abs_diff(self.at))));
        // A lone bracket is everywhere, so what is next to it has to agree.
        let telling = found.len() == 1 && self.lines.iter().any(|l| text(l).contains(char::is_alphanumeric));
        match best.filter(|at| telling || around(**at) > 0) {
            Some(&at) => *self = Anchor::new(file, at..at + self.lines.len()),
            None => (self.lost, self.path) = (true, file.path.clone()),
        }
    }

    /// Where it is, in words: "line 4", or where that was when the code is gone.
    pub fn place(&self) -> String {
        match self.lost {
            true => format!("{} before you changed it again", self.place),
            false => self.place.clone(),
        }
    }
}

fn text(line: &DiffLine) -> &str {
    match line {
        DiffLine::Part(t) | DiffLine::Same(_, t) | DiffLine::Added(_, t) | DiffLine::Removed(t) => t,
    }
}

/// What the agent gets: each comment with its place and its code.
fn message(comments: &[Comment]) -> String {
    let one = comments.len() == 1;
    let mut out = if one { "I have a comment" } else { "I have some comments" }.to_string();
    out += " on your changes.";
    for c in comments {
        out += &format!("\n\n{}, {}:\n", c.on.path, c.on.place());
        for line in c.on.lines.iter().take(QUOTED) {
            let sign = match line {
                DiffLine::Part(_) => "⋯",
                DiffLine::Same(..) => " ",
                DiffLine::Added(..) => "+",
                DiffLine::Removed(_) => "-",
            };
            let text = if is_code(line) { text(line) } else { "" };
            out += format!("> {sign} {text}").trim_end();
            out.push('\n');
        }
        if let Some(more) = c.on.lines.len().checked_sub(QUOTED).filter(|n| *n > 0) {
            out += &format!("> … {more} more line{}\n", if more == 1 { "" } else { "s" });
        }
        out += c.text.trim();
    }
    out
}

pub fn count(n: usize) -> String {
    format!("{n} comment{}", if n == 1 { "" } else { "s" })
}

impl App {
    /// The lines chosen in the changes on screen: the position of the file, its lines, and the
    /// line with the cursor.
    pub fn chosen_lines(&self) -> Option<(usize, Range<usize>, usize)> {
        let choice = self.choice.as_ref().filter(|c| self.current().is_some_and(|i| i.key == c.agent))?;
        let Some(Ok(changes)) = self.changes() else { return None };
        let (file, cursor) = choice.cursor.find(changes)?;
        let cursor = cursor.start;
        let mark = choice.mark.as_ref().and_then(|m| m.find(changes)).map_or(cursor, |(_, m)| m.start);
        Some((file, mark.min(cursor)..mark.max(cursor) + 1, cursor))
    }

    pub fn has_mark(&self) -> bool {
        self.choice.as_ref().is_some_and(|c| c.mark.is_some())
    }

    /// The comments on the selected agent, and the one being written last.
    pub fn comments_here(&self) -> Vec<(&Comment, bool)> {
        let Some(key) = self.current().map(|i| &i.key) else { return Vec::new() };
        let kept = self.comments.iter().map(|c| (c, false));
        let open = match &self.dialog {
            Dialog::Comment { comment, .. } => Some((&**comment, true)),
            _ => None,
        };
        kept.chain(open).filter(|(c, _)| c.agent == *key).collect()
    }

    /// How many comments on the selected agent can be sent.
    pub fn finished_comments(&self) -> usize {
        self.comments_here().iter().filter(|(c, open)| !open && !c.draft).count()
    }

    /// The comment that `enter` goes on with: the one on the chosen line. Without one chosen, a
    /// comment whose file is gone, because no line leads to it.
    fn comment_here(&self) -> Option<usize> {
        let key = &self.current()?.key;
        let changes = self.changes()?.as_ref().ok()?;
        let chosen = self.chosen_lines();
        self.comments.iter().rposition(|c| {
            c.agent == *key
                && match (&chosen, c.on.find(changes)) {
                    (Some((file, _, cursor)), Some((i, lines))) => i == *file && lines.contains(cursor),
                    (None, None) => true,
                    _ => false,
                }
        })
    }

    /// What `enter` does in the diff, if anything.
    pub fn can_comment(&self) -> Option<&'static str> {
        if !self.has_mark() && self.comment_here().is_some() {
            return Some("edit");
        }
        self.chosen_lines().map(|_| "comment")
    }

    /// Keeps the comments and the cursor with their code after the changes were read again.
    pub(super) fn follow_changes(&mut self) {
        let Some((target, Ok(changes))) = &self.changes else { return };
        let open = match &mut self.dialog {
            Dialog::Comment { comment, .. } => Some(&mut **comment),
            _ => None,
        };
        for comment in self.comments.iter_mut().chain(open).filter(|c| c.agent == target.key) {
            comment.on.follow(changes);
        }
        if let Some(choice) = self.choice.as_mut().filter(|c| c.agent == target.key) {
            choice.cursor.follow(changes);
            choice.mark.iter_mut().for_each(|m| m.follow(changes));
            choice.mark.take_if(|m| m.lost || m.path != choice.cursor.path);
            if choice.cursor.lost {
                // Stay close to where the line was.
                match choice.cursor.find(changes) {
                    Some((file, lines)) => choice.cursor = Anchor::new(&changes.files[file], lines),
                    None => self.choice = None,
                }
            }
        }
    }

    /// Keys for choosing lines and sending comments. `None` leaves the key to others.
    pub(super) fn review_key(&mut self, key: KeyEvent, page: usize) -> Option<Action> {
        if !self.reading || !self.showing_changes() || key.modifiers.contains(KeyModifiers::CONTROL) {
            return None;
        }
        let code = key.code;
        let chosen = self.chosen_lines();
        if code == KeyCode::Char('s') {
            return Some(self.send_comments());
        }
        if code == KeyCode::Enter {
            self.can_comment()?;
            return Some(self.write_comment());
        }
        if code == KeyCode::Char('v') && chosen.is_none() {
            return Some(self.choose_first());
        }
        chosen?;
        if matches!(code, KeyCode::Up | KeyCode::Down) && key.modifiers.contains(KeyModifiers::SHIFT) {
            self.choice.iter_mut().for_each(|c| {
                c.mark.get_or_insert_with(|| c.cursor.clone());
            });
        }
        let page = page.max(2) as isize - 1;
        match code {
            KeyCode::Char('v') => self.choice.iter_mut().for_each(|c| {
                c.mark = if c.mark.is_none() { Some(c.cursor.clone()) } else { None };
            }),
            KeyCode::Esc => self.choice = None,
            KeyCode::Up | KeyCode::Char('k') => self.move_choice(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_choice(1),
            KeyCode::PageUp => self.move_choice(-page),
            KeyCode::PageDown => self.move_choice(page),
            KeyCode::Home | KeyCode::Char('g') => self.move_choice(isize::MIN),
            KeyCode::End | KeyCode::Char('G') => self.move_choice(isize::MAX),
            KeyCode::Left => self.choose_in_file(-1),
            KeyCode::Right => self.choose_in_file(1),
            _ => return None,
        }
        Some(Action::None)
    }

    fn choose_first(&mut self) -> Action {
        let agent = self.current().and_then(|i| i.agent.as_ref());
        if agent.is_some_and(|a| !crate::reply::can_take(a)) {
            return self.say("It is open in another terminal. Write to it there.".into());
        }
        let from = self.first_line;
        let Some(Ok(changes)) = self.changes() else { return Action::None };
        let lines = code_lines(changes);
        let Some(&at) = lines.iter().find(|l| **l >= from).or(lines.last()) else {
            return self.say("There are no lines to comment on.".into());
        };
        self.choose_at(at, None);
        Action::None
    }

    fn choose_at(&mut self, (file, line): (usize, usize), mark: Option<Anchor>) {
        let (Some(item), Some(Ok(changes))) = (self.current(), self.changes()) else { return };
        let cursor = Anchor::new(&changes.files[file], line..line + 1);
        self.choice = Some(Choice { agent: item.key.clone(), mark, cursor });
        self.show_choice = true;
    }

    fn move_choice(&mut self, step: isize) {
        let Some((file, _, cursor)) = self.chosen_lines() else { return };
        let Some(Ok(changes)) = self.changes() else { return };
        let mark = self.choice.as_ref().and_then(|c| c.mark.clone());
        let mut lines = code_lines(changes);
        // One comment is about one file.
        lines.retain(|(f, _)| mark.is_none() || *f == file);
        let Some(last) = lines.len().checked_sub(1) else { return };
        let at = lines.partition_point(|l| *l < (file, cursor));
        self.choose_at(lines[at.saturating_add_signed(step).min(last)], mark);
    }

    /// Goes to the first line of the file before or after.
    fn choose_in_file(&mut self, step: isize) {
        let Some((file, _, _)) = self.chosen_lines() else { return };
        let Some(Ok(changes)) = self.changes() else { return };
        let mut lines = code_lines(changes);
        lines.dedup_by_key(|(f, _)| *f);
        let to = if step > 0 {
            lines.iter().find(|(f, _)| *f > file)
        } else {
            lines.iter().rfind(|(f, _)| *f < file)
        };
        if let Some(&to) = to {
            self.choose_at(to, None);
        }
    }

    fn write_comment(&mut self) -> Action {
        let existing = if self.has_mark() { None } else { self.comment_here() };
        let (comment, before) = match existing {
            Some(i) => {
                let comment = self.comments.remove(i);
                (comment.clone(), Some(comment))
            }
            None => {
                let (Some((file, lines, _)), Some(item), Some(Ok(changes))) =
                    (self.chosen_lines(), self.current(), self.changes())
                else {
                    return Action::None;
                };
                let on = Anchor::new(&changes.files[file], lines);
                (Comment { agent: item.key.clone(), on, text: String::new(), draft: false }, None)
            }
        };
        self.dialog = Dialog::Comment { comment: Box::new(comment), before: before.map(Box::new) };
        self.show_choice = true;
        Action::None
    }

    /// Keys while a comment is being written.
    pub(super) fn comment_key(&mut self, code: KeyCode, ctrl: bool) -> Action {
        self.show_choice = true;
        if !matches!(code, KeyCode::Enter | KeyCode::Esc) {
            if let Dialog::Comment { comment, .. } = &mut self.dialog {
                edit(&mut comment.text, code, ctrl);
            }
            return Action::None;
        }
        let Dialog::Comment { mut comment, before } = std::mem::replace(&mut self.dialog, Dialog::None)
        else {
            return Action::None;
        };
        let empty = comment.text.trim().is_empty();
        if code == KeyCode::Enter {
            if empty && before.is_some() {
                self.say("Removed the comment.".into());
            } else if !empty {
                comment.draft = false;
                self.comments.push(*comment);
            }
            self.choice.iter_mut().for_each(|c| c.mark = None);
            return Action::None;
        }
        match before {
            Some(before) if empty || before.text == comment.text => {
                self.comments.push(Comment { on: comment.on, ..*before });
            }
            _ if empty => {}
            _ => {
                comment.draft = true;
                self.comments.push(*comment);
                self.choice.iter_mut().for_each(|c| c.mark = None);
                return self.say("Kept what you typed. Press enter on that line to go on with it.".into());
            }
        }
        Action::None
    }

    fn send_comments(&mut self) -> Action {
        let Some(item) = self.current() else { return Action::None };
        let key = item.key.clone();
        if item.agent.as_ref().is_some_and(|a| !crate::reply::can_take(a)) {
            return self.say("It is open in another terminal. Write to it there.".into());
        }
        if self.finished_comments() == 0 {
            let text = match self.comments_here().is_empty() {
                true => "Choose a line with v and comment on it first.",
                false => "Finish your comment first: go to its line and press enter.",
            };
            return self.say(text.into());
        }
        let ready = |c: &mut Comment| c.agent == key && !c.draft;
        let mut ready: Vec<Comment> = self.comments.extract_if(.., ready).collect();
        ready.sort_by(|a, b| (&a.on.path, a.on.at).cmp(&(&b.on.path, b.on.at)));
        self.choice = None;
        self.write(&key, message(&ready))
    }

    /// Makes one message of the comments on an agent that was removed, which has no diff to show
    /// them in any more. Unfinished ones are in there too, as the message is not sent by itself.
    pub(super) fn take_comments(&mut self, key: &str) -> Option<String> {
        let mut left: Vec<Comment> = self.comments.extract_if(.., |c| c.agent == key).collect();
        if matches!(&self.dialog, Dialog::Comment { comment, .. } if comment.agent == key)
            && let Dialog::Comment { comment, .. } = std::mem::replace(&mut self.dialog, Dialog::None)
            && !comment.text.trim().is_empty()
        {
            left.push(*comment);
        }
        left.sort_by(|a, b| (&a.on.path, a.on.at).cmp(&(&b.on.path, b.on.at)));
        (!left.is_empty()).then(|| message(&left))
    }

    /// Says that comments stay when their diff is left.
    pub(super) fn leave_review(&mut self) {
        self.choice = None;
        let n = self.comments_here().len();
        if n > 0 {
            self.say(format!(
                "Kept {}. Press d to go back to {}.",
                count(n),
                if n == 1 { "it" } else { "them" }
            ));
        }
    }

    /// Quits, but asks for the key twice while there are comments and messages that no agent got.
    /// The ones that wait in line are safe.
    pub(super) fn quit(&mut self) -> Action {
        let (comments, messages) = (self.comments.len(), self.kept());
        let n = comments + messages;
        if n == 0 || std::mem::replace(&mut self.warned, true) {
            return Action::Quit;
        }
        self.say(format!(
            "You did not send {}. Press q again to quit without {}.",
            match (comments, messages) {
                (_, 0) => count(comments),
                (0, 1) => "1 message".into(),
                (0, _) => format!("{messages} messages"),
                (_, 1) => format!("{} and 1 message", count(comments)),
                _ => format!("{} and {messages} messages", count(comments)),
            },
            if n == 1 { "it" } else { "them" }
        ));
        Action::None
    }
}

/// Every line that can be commented on: the position of its file, and its own in there.
fn code_lines(changes: &Changes) -> Vec<(usize, usize)> {
    let files = changes.files.iter().enumerate();
    files
        .flat_map(|(f, file)| {
            file.lines.iter().enumerate().filter(|(_, l)| is_code(l)).map(move |(i, _)| (f, i))
        })
        .collect()
}

#[cfg(test)]
#[path = "review_tests.rs"]
mod tests;
