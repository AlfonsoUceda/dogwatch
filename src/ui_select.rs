//! Marks what is chosen in the conversation.

use crate::app::App;
use crate::app::select::{Selection, columns};
use crate::theme::theme;
use crate::ui::SPEAKER;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Span;

/// The lines to keep in view: the chosen message, or the line with the cursor.
pub fn wanted(app: &App) -> Option<std::ops::Range<usize>> {
    match app.selection? {
        Selection::Message(id) => Some(app.shown.rows_of(id)),
        Selection::Lines { cursor, .. } => app.shown.row_at(cursor).map(|row| row..row + 1),
        Selection::Text { .. } => None,
    }
}

pub fn draw(frame: &mut Frame, app: &App) {
    // The pins show which message they are for before the conversation is opened.
    let Some(selection) = app.selection.filter(|_| app.reading || app.pinned) else { return };
    let t = theme();
    let area = app.shown.area;
    let chosen = wanted(app).unwrap_or_default();
    let marked = !matches!(selection, Selection::Message(_) | Selection::Lines { mark: None, .. });
    for (i, row) in app.shown.rows.iter().enumerate().skip(app.shown.top).take(area.height as usize) {
        let Some(row) = row else { continue };
        let line = Rect { y: area.y + (i - app.shown.top) as u16, height: 1, ..area };
        if chosen.contains(&i) {
            for at in line.positions() {
                // Words that the search matched are dark on their own colour.
                let cell = &mut frame.buffer_mut()[at];
                if cell.bg != t.attention {
                    cell.set_bg(t.selected);
                }
            }
            // There is always an empty column before the conversation.
            let bar = Rect { x: area.x - 1, width: 1, ..line };
            frame.render_widget(Span::styled("▌", Style::new().fg(t.working).bg(t.selected)), bar);
        }
        let message = app.preview.messages.iter().find(|m| m.id == row.message).filter(|_| marked);
        let Some((message, part)) = message.and_then(|m| Some((m, app.chosen_part(m)?))) else { continue };
        let (start, end) = (part.start.max(row.text.start), part.end.min(row.text.end));
        if start < end {
            let text = &message.text[row.text.clone()];
            let columns = columns(text, start - row.text.start..end - row.text.start);
            let room = area.width as usize;
            let (left, right) = ((SPEAKER + columns.start).min(room), (SPEAKER + columns.end).min(room));
            let cells = Rect { x: area.x + left as u16, width: (right - left) as u16, ..line };
            frame.buffer_mut().set_style(cells, Style::new().fg(t.background).bg(t.working));
        }
    }
}
