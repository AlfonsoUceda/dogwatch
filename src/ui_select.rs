//! Marks what is chosen in the conversation.

use crate::app::App;
use crate::app::select::Selection;
use crate::theme::theme;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Span;

/// The lines to keep in view: the chosen message, or the line with the cursor.
pub fn wanted(app: &App) -> Option<std::ops::Range<usize>> {
    match app.selection? {
        Selection::Messages { at, .. } => Some(app.shown.rows_of(at)),
        Selection::Lines { cursor, .. } => app.shown.rows_at(cursor),
        Selection::Text { .. } => None,
    }
}

pub fn draw(frame: &mut Frame, app: &App) {
    let Some(selection) = app.selection.filter(|_| app.reading) else { return };
    let t = theme();
    let area = app.shown.area;
    let chosen = wanted(app).unwrap_or_default();
    let messages = matches!(selection, Selection::Messages { .. });
    let marked = !matches!(selection, Selection::Messages { .. } | Selection::Lines { mark: None, .. });
    for (i, row) in app.shown.rows.iter().enumerate().skip(app.shown.top).take(area.height as usize) {
        let Some(row) = row else { continue };
        let line = Rect { y: area.y + (i - app.shown.top) as u16, height: 1, ..area };
        let message = app.preview.messages.iter().find(|m| m.id == row.message);
        let whole = messages && message.is_some_and(|m| app.chosen_part(m).is_some());
        if whole || !messages && chosen.contains(&i) {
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
        let Some(part) = message.filter(|_| marked).and_then(|m| app.chosen_part(m)) else { continue };
        let cells = app.cells(row);
        let mut cells = cells.iter().filter(|c| c.source.start < part.end && c.source.end > part.start);
        if let Some(first) = cells.next() {
            let last = cells.next_back().unwrap_or(first);
            let room = area.width as usize;
            let gutter = app.tool().gutter();
            let (left, right) =
                ((gutter + first.columns.start).min(room), (gutter + last.columns.end).min(room));
            let cells = Rect { x: area.x + left as u16, width: (right - left) as u16, ..line };
            frame
                .buffer_mut()
                .set_style(cells, Style::new().fg(t.background).bg(t.working).add_modifier(t.marked));
        }
    }
}
