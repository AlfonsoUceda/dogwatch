//! Draws the choice of an agent's mode.

use super::{bold, dim, fit, plain, theme};
use crate::app::Dialog;
use crate::modes::Mode;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

pub fn draw(frame: &mut Frame, dialog: &Dialog, area: Rect) {
    let Dialog::Mode { tool, name, now, at, .. } = dialog else { return };
    let width = area.width as usize;
    let title = fit(vec![Span::styled(format!("Mode of {name}"), bold(plain()))], width);
    let mut lines = vec![Line::from(title), Line::default()];
    for (i, mode) in Mode::choices(*tool).iter().copied().enumerate() {
        let chosen = i == *at;
        let (bar, style) = if chosen { ("▌ ", bold(plain())) } else { ("  ", plain()) };
        let faint = if chosen { Style::new().fg(theme().selected_dim) } else { dim() };
        let sign = if *now == Some(mode) { "✓ " } else { "  " };
        let line = fit(
            vec![
                Span::styled(bar, Style::new().fg(theme().working)),
                Span::styled(sign, Style::new().fg(theme().done)),
                Span::styled(format!("{:<14}", mode.label()), style),
                Span::styled(mode.meaning(), faint),
            ],
            width,
        );
        let pad = width.saturating_sub(line.iter().map(Span::width).sum());
        let mut line = Line::from(line);
        line.push_span(" ".repeat(pad));
        lines.push(if chosen { line.style(Style::new().bg(theme().selected)) } else { line });
    }
    if let Some(other) = now.filter(|m| !Mode::choices(*tool).contains(m)) {
        lines.push(Line::default());
        let text = format!("Now it is in {}, which {}.", other.label(), other.meaning());
        lines.extend(textwrap::wrap(&text, width).into_iter().map(|l| Line::styled(l.into_owned(), dim())));
    }
    frame.render_widget(Paragraph::new(lines), area);
}
