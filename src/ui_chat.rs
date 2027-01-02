//! Draws the text field below a conversation that you write to.

use super::{View, conversation, filled, fit, hints, plain, skills};
use crate::app::App;
use crate::reply::Reply;
use crate::theme::theme;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

pub fn draw(frame: &mut Frame, app: &mut App, view: &mut View, area: Rect) {
    let Some(reply) = app.chat() else { return };
    let t = theme();
    let width = area.width as usize;
    // The block at the end is the cursor.
    let text = format!("{}█", reply.text);
    let typed = textwrap::wrap(&text, width.saturating_sub(4).max(10));
    // What you type last is always there, and the conversation keeps most of the room.
    let most = (area.height as usize / 3).max(1);
    let hidden = typed.len().saturating_sub(most);
    let field: Vec<Line> = typed[hidden..]
        .iter()
        .enumerate()
        .map(|(i, text)| {
            let sign = if i + hidden == 0 { "› " } else { "  " };
            filled(&format!("{sign}{text}"), width, plain().bg(t.field))
        })
        .collect();
    let about = reply.waits.unwrap_or(if reply.is_message() { "Your message" } else { "Your answer" });

    // The skills are between the line and the field, which stays where it is.
    let found = skills::lines(app, most.min(8), width);

    // The line goes from the edge of this side to the other.
    let line = Rect { x: area.x - 1, width: area.width + 2, ..area }.intersection(frame.area());
    let rule = Style::new().fg(t.working);
    let mut title = vec![Span::styled("─ ", rule), Span::styled(about, plain()), Span::styled(" ", rule)];
    let used: usize = title.iter().map(Span::width).sum();
    title.push(Span::styled("─".repeat((line.width as usize).saturating_sub(used)), rule));
    let title = fit(title, line.width.into());

    let rows = field.len() as u16;
    let listed = (found.len() as u16).min(area.height.saturating_sub(rows + 1));
    let above = Rect { height: area.height.saturating_sub(rows + listed + 1), ..area };
    conversation(frame, app, view, above);
    // In a low window the facts about the conversation can reach down to here.
    let line = Rect { y: above.bottom(), height: 1, ..line };
    let list = Rect { y: line.bottom(), height: listed, ..area };
    let below = Rect { y: list.bottom(), height: rows, ..area };
    frame.render_widget(Clear, line);
    frame.render_widget(Line::from(title).style(Style::new().bg(t.background)), line);
    frame.render_widget(Clear, list);
    frame.render_widget(Paragraph::new(found).style(Style::new().bg(t.background)), list);
    frame.render_widget(Paragraph::new(field), below);
}

/// `picking` while the arrows go through the skills.
pub fn keys(reply: &Reply, picking: bool) -> Vec<Span<'static>> {
    let send = if reply.waits.is_some() { "send when it finishes" } else { "send" };
    let esc = if reply.waited { "take it out of the line" } else { "back" };
    if picking {
        return hints(&[("enter", "pick"), ("↑↓", "skills"), ("esc", esc)]);
    }
    hints(&[("enter", send), ("↑↓", "scroll"), ("esc", esc)])
}
