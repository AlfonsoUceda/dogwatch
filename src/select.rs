//! Choosing a message, some lines or any piece of the conversation on screen, to copy it.
//!
//! What is chosen is kept as places in the messages, not on the screen. It stays put when the
//! conversation grows or the window changes, and copies come out without the added line breaks.

use super::{Action, App, Dialog};
use crate::index::Message;
use crate::markdown;
use crate::transcript::Role;
use crate::ui::SPEAKER;
use anyhow::Result;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// How far one step of the wheel goes.
const WHEEL: isize = 3;

/// A place in the conversation: a message, and a byte of its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub message: i64,
    pub at: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    /// Whole messages without the tools between them. Without a mark, only one.
    Messages { mark: Option<i64>, at: i64 },
    /// Whole rows. Without a mark, only the one with the cursor.
    Lines { mark: Option<Place>, cursor: Place },
    /// What the mouse was dragged over, from one character to another.
    Text { from: (Place, Place), to: (Place, Place) },
}

/// The part of a message that one row shows. A long conversation has many of these, so what is
/// needed only for the rows on screen is not in here.
#[derive(Debug, Clone)]
pub struct Row {
    pub message: i64,
    /// Which of the rows of its message this is.
    pub line: usize,
    pub text: Range<usize>,
    pub tool: bool,
    /// The row was too narrow to show all of it.
    pub cut: bool,
}

/// A character of a message on the screen. What is only drawn, such as a border, has none.
#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    /// The bytes of the message, without the Markdown signs around them.
    pub source: Range<usize>,
    pub columns: Range<usize>,
}

/// Where the conversation is on the screen, for the keys and the mouse to find things in it.
#[derive(Default)]
pub struct Shown {
    /// One for each line of the conversation; `None` where there is no message.
    pub rows: Vec<Option<Row>>,
    /// How wide the conversation was laid out.
    pub width: usize,
    /// Empty while no conversation is on screen.
    pub area: Rect,
    pub top: usize,
}

impl Shown {
    pub fn rows_of(&self, message: i64) -> Range<usize> {
        let is = |r: &Option<Row>| r.as_ref().is_some_and(|r| r.message == message);
        let start = self.rows.iter().position(is).unwrap_or(0);
        start..start + self.rows[start..].iter().take_while(|r| is(r)).count()
    }

    /// The rows that show a place. More than one if they all show the same row of a table.
    pub fn rows_at(&self, place: Place) -> Option<Range<usize>> {
        let starts = |r: &Row| Place { message: r.message, at: r.text.start };
        let last = self.rows.iter().rposition(|r| r.as_ref().is_some_and(|r| starts(r) <= place))?;
        let start = self.rows[last].as_ref().map(starts);
        let same = self.rows[..last].iter().rev().take_while(|r| r.as_ref().map(starts) == start);
        Some(last - same.count()..last + 1)
    }

    fn is_visible(&self, rows: &Range<usize>) -> bool {
        rows.start < self.top + self.area.height as usize && rows.end > self.top
    }
}

/// The characters of a text that is shown as it is. It starts at a byte of its message.
pub fn cells(text: &str, start: usize) -> Vec<Cell> {
    let mut column = 0;
    let cell = |(at, c): (usize, &str)| {
        // Line breaks in a tool call are shown as spaces.
        let width = if c == "\n" { 1 } else { c.width() };
        column += width;
        Cell { source: start + at..start + at + c.len(), columns: column - width..column }
    };
    text.grapheme_indices(true).map(cell).collect()
}

impl App {
    /// The characters of a row. Lays out its message again, which is quick for a single one.
    pub fn cells(&self, row: &Row) -> Vec<Cell> {
        let Some(message) = self.message(row.message) else { return Vec::new() };
        let mut rows = crate::ui::message(message, self.query(), self.shown.width);
        if row.line < rows.len() { rows.swap_remove(row.line).cells } else { Vec::new() }
    }

    fn message(&self, id: i64) -> Option<&Message> {
        self.preview.messages.iter().find(|m| m.id == id)
    }

    /// The message that is chosen, or the one that holds the chosen line or text.
    pub fn chosen_message(&self) -> Option<&Message> {
        self.message(match self.selection.as_ref()? {
            Selection::Messages { at, .. } => *at,
            Selection::Lines { cursor, .. } => cursor.message,
            Selection::Text { to, .. } => to.0.message,
        })
    }

    fn choose(&mut self, selection: Selection) {
        // Hold the conversation still, also when it grows.
        self.scroll.get_or_insert(self.shown.top);
        self.selection = Some(selection);
        (self.reveal, self.held) = (true, true);
    }

    /// Keys for choosing in the conversation being read. `None` leaves the key to others.
    pub(super) fn select_key(&mut self, key: KeyEvent, page: usize) -> Option<Action> {
        if !self.reading || key.modifiers.contains(KeyModifiers::CONTROL) || self.showing_changes() {
            return None;
        }
        let page = page.max(2) as isize - 1;
        let arrow = matches!(key.code, KeyCode::Up | KeyCode::Down | KeyCode::Left | KeyCode::Right);
        if arrow && key.modifiers.contains(KeyModifiers::SHIFT) {
            match self.selection {
                None | Some(Selection::Messages { mark: None, .. }) => self.mark_message(),
                Some(Selection::Lines { mark: None, cursor }) => {
                    self.selection = Some(Selection::Lines { mark: Some(cursor), cursor });
                }
                _ => {}
            }
        }
        match (key.code, self.selection) {
            (KeyCode::Left, _) => self.next_message(-1),
            (KeyCode::Right, _) => self.next_message(1),
            (KeyCode::Char(' '), Some(Selection::Messages { mark: Some(_), at })) => {
                self.selection = Some(Selection::Messages { mark: None, at });
            }
            (KeyCode::Char(' '), _) => self.mark_message(),
            (KeyCode::Char('y'), selection)
                if selection.is_none() || self.mark().is_none() && self.is_out_of_view() =>
            {
                self.say("Choose a message with ← and → first, or lines with v.".into());
            }
            (KeyCode::Char('y'), Some(_)) => return Some(self.copy()),
            (KeyCode::Char('v'), Some(Selection::Lines { mark, cursor })) => {
                let mark = if mark.is_none() { Some(cursor) } else { None };
                self.selection = Some(Selection::Lines { mark, cursor });
            }
            (KeyCode::Char('v'), _) => self.choose_line(),
            (KeyCode::Esc, Some(Selection::Messages { mark: Some(_), at })) => {
                self.selection = Some(Selection::Messages { mark: None, at });
            }
            // One message is always chosen after scrolling, so that is no step to go back from.
            (KeyCode::Esc | KeyCode::Home | KeyCode::End, Some(Selection::Messages { mark: None, .. }))
            | (KeyCode::Char('g' | 'G'), Some(Selection::Messages { mark: None, .. })) => {
                self.selection = None;
                return None;
            }
            (KeyCode::Home | KeyCode::Char('g'), Some(Selection::Messages { mark, .. })) => {
                let at = self.neighbour(i64::MIN, 1)?;
                self.choose(Selection::Messages { mark, at });
            }
            (KeyCode::End | KeyCode::Char('G'), Some(Selection::Messages { mark, .. })) => {
                let at = self.neighbour(i64::MAX, -1)?;
                self.choose(Selection::Messages { mark, at });
            }
            (KeyCode::Esc, Some(_)) => self.selection = None,
            (KeyCode::Up | KeyCode::Char('k'), None | Some(Selection::Messages { .. })) => {
                self.scroll_messages(-1);
            }
            (KeyCode::Down | KeyCode::Char('j'), None | Some(Selection::Messages { .. })) => {
                self.scroll_messages(1);
            }
            (KeyCode::PageUp, None | Some(Selection::Messages { .. })) => self.scroll_messages(-page),
            (KeyCode::PageDown, None | Some(Selection::Messages { .. })) => self.scroll_messages(page),
            (KeyCode::Up | KeyCode::Char('k'), Some(Selection::Lines { .. })) => self.move_line(-1),
            (KeyCode::Down | KeyCode::Char('j'), Some(Selection::Lines { .. })) => self.move_line(1),
            (KeyCode::PageUp, Some(Selection::Lines { .. })) => self.move_line(-page),
            (KeyCode::PageDown, Some(Selection::Lines { .. })) => self.move_line(page),
            (KeyCode::Home | KeyCode::Char('g'), Some(Selection::Lines { .. })) => self.move_line(isize::MIN),
            (KeyCode::End | KeyCode::Char('G'), Some(Selection::Lines { .. })) => self.move_line(isize::MAX),
            _ => return None,
        }
        Some(Action::None)
    }

    fn is_out_of_view(&self) -> bool {
        matches!(self.selection, Some(Selection::Messages { .. })) && self.chosen_in_view().is_none()
    }

    /// The chosen message, unless it was scrolled out of view.
    fn chosen_in_view(&self) -> Option<i64> {
        let id = self.chosen_message()?.id;
        (self.reveal || self.shown.is_visible(&self.shown.rows_of(id))).then_some(id)
    }

    /// The last message that starts on screen, or that is on screen at all.
    fn message_on_screen(&self) -> Option<i64> {
        let Shown { rows, area, top, .. } = &self.shown;
        let said = |r: &&Row| !r.tool;
        let mut shown = rows.iter().skip(*top).take(area.height.into()).flatten().filter(said).rev();
        let last = shown.clone().next();
        shown.find(|r| r.text.start == 0).or(last).map(|r| r.message)
    }

    /// The message before or after another one. Skips the tools, of which there can be dozens
    /// between two messages.
    fn neighbour(&self, id: i64, step: isize) -> Option<i64> {
        let mut said = self.preview.messages.iter().filter(|m| m.role != Role::Tool).map(|m| m.id);
        if step < 0 { said.rfind(|m| *m < id) } else { said.find(|m| *m > id) }
    }

    /// The line that stays in place when the tools go or come back: the chosen message, or else the
    /// first line on screen that is not from a tool, or the last one above.
    pub(super) fn line_to_keep(&self) -> Option<(i64, usize, usize)> {
        let Shown { rows, area, top, .. } = &self.shown;
        let said = |at: &usize| rows[*at].as_ref().is_some_and(|r| !r.tool);
        let visible = *top..(top + area.height as usize).min(rows.len());
        let chosen = self.chosen_in_view();
        let is_chosen = |at: &usize| said(at) && rows[*at].as_ref().map(|r| r.message) == chosen;
        let at = visible.clone().find(is_chosen).or_else(|| visible.clone().find(said));
        let at = at.or_else(|| (0..visible.start.min(rows.len())).rev().find(said))?;
        rows[at].as_ref().map(|r| (r.message, r.line, at.saturating_sub(*top)))
    }

    /// Whether the chosen lines or text start or end in a tool, and not in what was said.
    pub(super) fn chosen_ends_in_tool(&self) -> bool {
        let is_tool = |id| self.message(id).is_some_and(|m| m.role == Role::Tool);
        self.chosen_span().is_some_and(|(from, to)| is_tool(from.message) || is_tool(to.message))
    }

    fn mark(&self) -> Option<i64> {
        match self.selection {
            Some(Selection::Messages { mark, .. }) => mark,
            _ => None,
        }
    }

    /// Marks the chosen message, so that going to others chooses all of them up to there.
    fn mark_message(&mut self) {
        let last = || self.preview.messages.iter().rev().find(|m| m.role != Role::Tool).map(|m| m.id);
        if let Some(at) = self.chosen_in_view().or_else(|| self.message_on_screen()).or_else(last) {
            self.choose(Selection::Messages { mark: Some(at), at });
        }
    }

    /// Goes to the message before or after the chosen one. Starts at the last one on screen.
    fn next_message(&mut self, step: isize) {
        let mark = self.mark();
        let to = match self.chosen_in_view() {
            // At either end, the one it is on stays chosen.
            Some(id) => self.neighbour(id, step).or(Some(id)),
            None => self.message_on_screen().or_else(|| self.neighbour(i64::MAX, -1)),
        };
        if let Some(at) = to {
            self.choose(Selection::Messages { mark, at });
        }
    }

    /// Scrolls, and takes the chosen message along: one message for each line until it is at the
    /// edge of the screen. One that does not fit is read to its end first.
    fn scroll_messages(&mut self, lines: isize) {
        let step = lines.signum();
        let mark = self.mark();
        let mut chosen = self.chosen_message().map(|m| m.id).filter(|_| mark.is_some());
        chosen = chosen.or(self.chosen_in_view());
        for _ in 0..lines.unsigned_abs() {
            self.scroll_by(step);
            let Some((at, to)) = chosen.and_then(|at| Some((at, self.neighbour(at, step)?))) else {
                continue;
            };
            let (at, next) = (self.shown.rows_of(at), self.shown.rows_of(to));
            let (top, bottom) = (self.shown.top, self.shown.top + self.shown.area.height as usize);
            let reached = if step < 0 {
                at.start >= top && next.end > top
            } else {
                at.end <= bottom && next.start < bottom
            };
            if reached {
                chosen = Some(to);
            }
        }
        if mark.is_none() {
            chosen = chosen.filter(|id| self.shown.is_visible(&self.shown.rows_of(*id)));
            chosen = chosen.or_else(|| self.message_on_screen());
        }
        self.selection = chosen.map(|at| Selection::Messages { mark, at });
        // Without a mark, the end of the conversation is followed as it grows.
        self.held = mark.is_some();
        self.reveal = false;
    }

    /// Puts the cursor on the first line of the chosen message.
    fn choose_line(&mut self) {
        if self.chosen_in_view().is_none() {
            self.next_message(-1);
        }
        if let Some(message) = self.chosen_message().map(|m| m.id) {
            self.choose(Selection::Lines { mark: None, cursor: Place { message, at: 0 } });
        }
    }

    fn move_line(&mut self, step: isize) {
        let Some(Selection::Lines { mark, cursor }) = self.selection else { return };
        let place = |r: &Row| Place { message: r.message, at: r.text.start };
        let mut places: Vec<Place> = self.shown.rows.iter().flatten().map(place).collect();
        places.dedup();
        let Some(at) = places.iter().rposition(|p| *p <= cursor) else { return };
        let cursor = places[at.saturating_add_signed(step).min(places.len() - 1)];
        self.choose(Selection::Lines { mark, cursor });
    }

    /// Where the chosen text starts and ends.
    pub fn chosen_span(&self) -> Option<(Place, Place)> {
        Some(match self.selection? {
            Selection::Messages { mark, at } => {
                let mark = mark.unwrap_or(at);
                let last = mark.max(at);
                let end = self.message(last)?.text.len();
                (Place { message: mark.min(at), at: 0 }, Place { message: last, at: end })
            }
            Selection::Lines { mark, cursor } => {
                let mark = mark.unwrap_or(cursor);
                let last = mark.max(cursor);
                let row = self.shown.rows[self.shown.rows_at(last)?.start].as_ref()?;
                (mark.min(cursor), Place { message: row.message, at: row.text.end })
            }
            Selection::Text { from, to } => (from.0.min(to.0), from.1.max(to.1)),
        })
    }

    /// The part of a message that is chosen.
    pub fn chosen_part(&self, message: &Message) -> Option<Range<usize>> {
        let (from, to) = self.chosen_span()?;
        let whole = matches!(self.selection, Some(Selection::Messages { .. }));
        if whole && message.role == Role::Tool {
            return None;
        }
        if message.id < from.message || message.id > to.message {
            return None;
        }
        let start = if message.id == from.message { from.at } else { 0 };
        let end = if message.id == to.message { to.at } else { message.text.len() };
        Some(start..end)
    }

    /// How many messages are chosen.
    pub fn chosen_count(&self) -> usize {
        let Some(Selection::Messages { mark, at }) = self.selection else { return 0 };
        let mark = mark.unwrap_or(at);
        let chosen = mark.min(at)..=mark.max(at);
        self.preview.messages.iter().filter(|m| m.role != Role::Tool && chosen.contains(&m.id)).count()
    }

    fn chosen_text(&self) -> String {
        let mut text = String::new();
        let mut previous = None;
        for m in &self.preview.messages {
            let Some(part) = self.chosen_part(m).filter(|p| m.text.get(p.clone()).is_some()) else {
                continue;
            };
            // Apart in the same way as on the screen.
            match previous {
                None => {}
                Some(Role::Tool) if m.role == Role::Tool => text.push('\n'),
                Some(_) => text.push_str("\n\n"),
            }
            previous = Some(m.role);
            match m.role {
                Role::Assistant => text.push_str(&markdown::part(&m.text, part)),
                _ => text.push_str(&m.text[part]),
            }
        }
        text
    }

    fn copy(&mut self) -> Action {
        let text = self.chosen_text();
        if text.trim().is_empty() {
            return self.say("There is no text in there to copy.".into());
        }
        Action::Copy(text)
    }

    pub fn mouse(&mut self, event: MouseEvent) -> Result<Action> {
        if !matches!(self.dialog, Dialog::None) {
            return Ok(Action::None);
        }
        let area = self.shown.area;
        let (x, y) = (event.column, event.row);
        match event.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = event.kind == MouseEventKind::ScrollUp;
                if area.is_empty() || x + 1 < area.x {
                    // What terminals do by themselves for programs that leave the mouse alone.
                    let code = if up { KeyCode::Up } else { KeyCode::Down };
                    return self.key(
                        KeyEvent::new(code, KeyModifiers::NONE),
                        area.height.into(),
                        self.shown.top,
                    );
                }
                let lines = if up { -WHEEL } else { WHEEL };
                let messages = matches!(self.selection, None | Some(Selection::Messages { .. }));
                if self.reading && messages && self.pressed.is_none() {
                    self.scroll_messages(lines);
                } else {
                    self.scroll_by(lines);
                }
                if self.pressed.is_some() {
                    self.drag_to(x, y);
                }
            }
            MouseEventKind::Down(MouseButton::Left) if area.contains((x, y).into()) => {
                self.notice = None;
                (self.follow, self.awaited) = (false, None);
                self.reading = true;
                if self.mark().is_none() {
                    self.selection = None;
                }
                self.scroll = Some(self.shown.top);
                self.pressed = self.character(x, y);
                self.pointer = (x, y);
            }
            MouseEventKind::Drag(MouseButton::Left) if self.pressed.is_some() => {
                self.pointer = (x, y);
                self.keep_dragging();
                self.drag_to(x, y);
            }
            MouseEventKind::Up(MouseButton::Left) if self.pressed.take().is_some() => {
                if matches!(self.selection, Some(Selection::Text { .. })) {
                    return Ok(self.copy());
                }
                // A click chooses the message, or all of them from the mark to there.
                let row = self.shown.rows.get(self.shown.top + y.saturating_sub(area.y) as usize);
                if let Some(Some(row)) = row.filter(|_| area.contains((x, y).into()))
                    && !row.tool
                {
                    self.selection = Some(Selection::Messages { mark: self.mark(), at: row.message });
                    self.held = true;
                }
            }
            _ => {}
        }
        Ok(Action::None)
    }

    /// Whether the mouse is held above or below the conversation, which scrolls it.
    pub fn is_dragging_outside(&self) -> bool {
        let area = self.shown.area;
        self.pressed.is_some() && !(area.y..area.bottom()).contains(&self.pointer.1)
    }

    pub fn keep_dragging(&mut self) {
        if self.is_dragging_outside() {
            let (x, y) = self.pointer;
            self.scroll_by(if y < self.shown.area.y { -1 } else { 1 });
            self.drag_to(x, y);
        }
    }

    pub(super) fn scroll_by(&mut self, lines: isize) {
        let last = self.shown.rows.len().saturating_sub(self.shown.area.height.into());
        // Changed here too, because more of the mouse can arrive before the next drawing.
        self.shown.top = self.shown.top.saturating_add_signed(lines).min(last);
        self.scroll = Some(self.shown.top);
    }

    fn drag_to(&mut self, x: u16, y: u16) {
        let (Some(from), Some(to)) = (self.pressed, self.character(x, y)) else { return };
        if from != to {
            self.selection = Some(Selection::Text { from, to });
        } else if matches!(self.selection, Some(Selection::Text { .. })) {
            self.selection = None;
        }
    }

    /// Where the character at a point of the screen starts and ends. Next to a row, that is the
    /// closest end of it.
    fn character(&self, x: u16, y: u16) -> Option<(Place, Place)> {
        let Shown { rows, area, top, .. } = &self.shown;
        let y = y.clamp(area.y, area.bottom().saturating_sub(1)) - area.y;
        let index = (top + y as usize).min(rows.len().checked_sub(1)?);
        let Some(row) = &rows[index] else {
            let (row, at) = match rows[..index].iter().flatten().next_back() {
                Some(above) => (above, above.text.end),
                None => rows.iter().flatten().next().map(|first| (first, first.text.start))?,
            };
            let place = Place { message: row.message, at };
            return Some((place, place));
        };
        let place = |at: usize| Place { message: row.message, at };
        let (start, end) = (place(row.text.start), place(row.text.end));
        let Some(column) = (x as usize).checked_sub(area.x as usize + SPEAKER) else {
            return Some((start, start));
        };
        if row.cut && column + SPEAKER + 1 >= area.width as usize {
            return Some((end, end));
        }
        // On a border or the sign of a list, that is the character before it.
        let cells = self.cells(row);
        let after = cells.partition_point(|c| c.columns.start <= column);
        Some(match after.checked_sub(1).map(|i| &cells[i]) {
            Some(cell) if cell.columns.contains(&column) => {
                (place(cell.source.start), place(cell.source.end))
            }
            Some(_) if after == cells.len() => (end, end),
            Some(before) => (place(before.source.end), place(before.source.end)),
            None => (start, start),
        })
    }
}
