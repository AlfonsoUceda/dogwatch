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
    Message(i64),
    /// Whole rows. Without a mark, only the one with the cursor.
    Lines {
        mark: Option<Place>,
        cursor: Place,
    },
    /// What the mouse was dragged over, from one character to another.
    Text {
        from: (Place, Place),
        to: (Place, Place),
    },
}

/// The part of a message that one row shows.
#[derive(Debug, Clone)]
pub struct Row {
    pub message: i64,
    pub text: Range<usize>,
    pub cells: Vec<Cell>,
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
    fn message(&self, id: i64) -> Option<&Message> {
        self.preview.messages.iter().find(|m| m.id == id)
    }

    /// The message that is chosen, or the one that holds the chosen line or text.
    pub fn chosen_message(&self) -> Option<&Message> {
        self.message(match self.selection.as_ref()? {
            Selection::Message(id) => *id,
            Selection::Lines { cursor, .. } => cursor.message,
            Selection::Text { to, .. } => to.0.message,
        })
    }

    /// Chooses a message of the selected conversation and scrolls to it. Returns whether the
    /// conversation has it.
    // Opening a pinned message needs this.
    #[allow(dead_code)]
    pub fn choose_message(&mut self, id: i64) -> Result<bool> {
        if self.message(id).is_none() {
            self.around = Some(id);
            self.load_messages()?;
            if self.message(id).is_none() {
                self.around = None;
                self.load_messages()?;
                return Ok(false);
            }
        }
        (self.reading, self.diff, self.jump) = (true, false, false);
        self.choose(Selection::Message(id));
        Ok(true)
    }

    fn choose(&mut self, selection: Selection) {
        // Hold the conversation still, also when it grows.
        self.scroll.get_or_insert(self.shown.top);
        self.selection = Some(selection);
        self.reveal = true;
    }

    /// Keys for choosing in the conversation being read. `None` leaves the key to others.
    pub(super) fn select_key(&mut self, code: KeyCode, ctrl: bool, page: usize) -> Option<Action> {
        if !self.reading || ctrl || self.showing_changes() {
            return None;
        }
        let page = page.max(2) as isize - 1;
        match (code, self.selection) {
            (KeyCode::Left, _) => self.next_message(-1),
            (KeyCode::Right, _) => self.next_message(1),
            (KeyCode::Char('y'), None) => {
                self.say("Choose a message with ← and → first, or lines with v.".into());
            }
            (KeyCode::Char('y'), Some(_)) => return Some(self.copy()),
            (KeyCode::Char('v'), Some(Selection::Lines { mark, cursor })) => {
                let mark = if mark.is_none() { Some(cursor) } else { None };
                self.selection = Some(Selection::Lines { mark, cursor });
            }
            (KeyCode::Char('v'), _) => self.choose_line(),
            (KeyCode::Esc, Some(_)) => self.selection = None,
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

    /// The chosen message, unless it was scrolled out of view.
    fn chosen_in_view(&self) -> Option<i64> {
        let id = self.chosen_message()?.id;
        (self.reveal || self.shown.is_visible(&self.shown.rows_of(id))).then_some(id)
    }

    /// Goes to the message before or after the chosen one. Starts at the last one on screen.
    /// Skips the tools, of which there can be dozens between two messages.
    fn next_message(&mut self, step: isize) {
        let said: Vec<i64> =
            self.preview.messages.iter().filter(|m| m.role != Role::Tool).map(|m| m.id).collect();
        let to = match self.chosen_in_view() {
            Some(id) if step < 0 => said.iter().rev().find(|m| **m < id),
            Some(id) => said.iter().find(|m| **m > id),
            None => {
                let rows = |id: &&i64| self.shown.rows_of(**id);
                let starts = |id: &&i64| rows(id).start >= self.shown.top && self.shown.is_visible(&rows(id));
                let last = said.iter().rev().find(starts);
                last.or_else(|| said.iter().rev().find(|id| self.shown.is_visible(&rows(id)))).or(said.last())
            }
        };
        // At either end, the one it is on stays chosen.
        if let Some(id) = to.copied().or_else(|| self.chosen_in_view()) {
            self.choose(Selection::Message(id));
        }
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
            Selection::Message(message) => {
                let end = self.message(message)?.text.len();
                (Place { message, at: 0 }, Place { message, at: end })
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
        if message.id < from.message || message.id > to.message {
            return None;
        }
        let start = if message.id == from.message { from.at } else { 0 };
        let end = if message.id == to.message { to.at } else { message.text.len() };
        Some(start..end)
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
                self.scroll_by(if up { -WHEEL } else { WHEEL });
                if self.pressed.is_some() {
                    self.drag_to(x, y);
                }
            }
            MouseEventKind::Down(MouseButton::Left) if area.contains((x, y).into()) => {
                self.notice = None;
                self.reading = true;
                self.selection = None;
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
                if self.selection.is_some() {
                    return Ok(self.copy());
                }
                // A click chooses the message.
                let row = self.shown.rows.get(self.shown.top + y.saturating_sub(area.y) as usize);
                if let Some(Some(row)) = row.filter(|_| area.contains((x, y).into()))
                    && !row.tool
                {
                    self.selection = Some(Selection::Message(row.message));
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

    fn scroll_by(&mut self, lines: isize) {
        let last = self.shown.rows.len().saturating_sub(self.shown.area.height.into());
        // Changed here too, because more of the mouse can arrive before the next drawing.
        self.shown.top = self.shown.top.saturating_add_signed(lines).min(last);
        self.scroll = Some(self.shown.top);
    }

    fn drag_to(&mut self, x: u16, y: u16) {
        let (Some(from), Some(to)) = (self.pressed, self.character(x, y)) else { return };
        self.selection = (from != to).then_some(Selection::Text { from, to });
    }

    /// Where the character at a point of the screen starts and ends. Next to a row, that is the
    /// closest end of it.
    fn character(&self, x: u16, y: u16) -> Option<(Place, Place)> {
        let Shown { rows, area, top } = &self.shown;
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
        let after = row.cells.partition_point(|c| c.columns.start <= column);
        Some(match after.checked_sub(1).map(|i| &row.cells[i]) {
            Some(cell) if cell.columns.contains(&column) => {
                (place(cell.source.start), place(cell.source.end))
            }
            Some(_) if after == row.cells.len() => (end, end),
            Some(before) => (place(before.source.end), place(before.source.end)),
            None => (start, start),
        })
    }
}
