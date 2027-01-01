//! Draws what is lost with an agent, before it is removed.

use super::{bold, dim, fit, plain, theme};
use crate::app::Dialog;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

pub fn draw(frame: &mut Frame, dialog: &Dialog, area: Rect) {
    let Dialog::Discard { of, loss } = dialog else { return };
    let (width, height) = (area.width as usize, area.height as usize);
    let attention = bold(Style::new().fg(theme().attention));
    let wrap = |text: String, style: Style| {
        let lines = textwrap::wrap(&text, width).into_iter();
        lines.map(|l| Line::styled(l.into_owned(), style)).collect::<Vec<_>>()
    };
    let mut lines = wrap(format!("If you remove {}, you lose {}.", of.name, loss.describe()), attention);
    let mut rows = Vec::new();
    for (title, entries) in
        [("Not committed", &loss.files), ("Ignored by git", &loss.ignored), ("Not pushed", &loss.commits)]
    {
        if !entries.is_empty() {
            rows.push(Line::default());
            rows.push(Line::styled(title, dim()));
            let entry =
                |text: &String| Line::from(fit(vec![Span::styled(format!("  {text}"), plain())], width));
            rows.extend(entries.iter().map(entry));
        }
    }
    let room = height.saturating_sub(lines.len());
    if rows.len() > room {
        rows.truncate(room.saturating_sub(1));
        rows.push(Line::styled("  … and more", dim()));
    }
    lines.extend(rows);
    frame.render_widget(Paragraph::new(lines), area);
}
