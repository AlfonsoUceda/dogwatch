//! Draws the answer to an agent in the right pane.

use super::{bold, close, dim, filled, fit, hints, message, plain};
use crate::reply::{Kind, Reply, describe, exposed};
use crate::theme::theme;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

pub fn draw(frame: &mut Frame, reply: &mut Reply, area: Rect) {
    let t = theme();
    let width = area.width as usize;
    let attention = bold(Style::new().fg(t.attention));
    let wrap = |text: &str, indent: &str, style: Style| -> Vec<Line<'static>> {
        let options = textwrap::Options::new(width.max(10)).subsequent_indent(indent);
        let lines = text.split('\n').flat_map(|l| textwrap::wrap(l, &options));
        lines.map(|l| Line::styled(l.into_owned(), style)).collect()
    };

    // `body` can scroll, `bottom` always shows. It starts with what led to the question.
    let mut body: Vec<Line> = Vec::new();
    for (i, m) in reply.earlier.iter().enumerate() {
        if i > 0 && !close(reply.earlier[i - 1].role, m.role) {
            body.push(Line::default());
        }
        body.extend(message(m, "", width).into_iter().map(|l| l.line));
    }
    if !body.is_empty() && !matches!(reply.kind, Kind::Open) {
        body.push(Line::default());
    }
    let asks = body.len();
    let mut bottom = Vec::new();
    match &reply.kind {
        Kind::Permission { refusing } => {
            if let Some(request) = &reply.request {
                let (title, what) = describe(request);
                let boxed = Style::new().bg(t.waiting).fg(t.waiting_text);
                let parts = textwrap::wrap(&title, width.saturating_sub(4).max(10));
                body.extend(parts.iter().enumerate().map(|(i, part)| {
                    let sign = if i == 0 { "!" } else { " " };
                    filled(&format!("{sign} {part}"), width, bold(boxed.fg(t.attention)))
                }));
                body.extend(what.trim_end().split('\n').flat_map(|line| {
                    let parts = textwrap::wrap(line, width.saturating_sub(2).max(10));
                    parts.into_iter().map(|l| filled(&l, width, boxed)).collect::<Vec<_>>()
                }));
                if let Some(why) = request.tool_input["description"].as_str() {
                    body.push(Line::default());
                    body.extend(wrap(&exposed(why), "", dim()));
                }
            }
            if *refusing {
                bottom.push(Line::styled("No. What should it do instead?", bold(plain())));
            } else {
                bottom.push(Line::from(hints(&[("y", "allow it once"), ("n", "say no")])));
            }
        }
        Kind::Choices { questions, answers, picked } => {
            let question = &questions[answers.len()];
            if questions.len() > 1 {
                let count = format!("Question {} of {}", answers.len() + 1, questions.len());
                body.push(Line::styled(count, dim()));
            }
            body.extend(wrap(&exposed(&question.question), "", attention));
            body.push(Line::default());
            for (i, choice) in question.options.iter().enumerate() {
                let chosen = picked.contains(&i);
                let sign = if chosen { "✓" } else { " " };
                let style = if chosen { bold(Style::new().fg(t.done)) } else { plain() };
                body.extend(wrap(&format!("{sign} {} {}", i + 1, exposed(&choice.label)), "    ", style));
                if !choice.description.is_empty() {
                    body.extend(wrap(&format!("    {}", exposed(&choice.description)), "    ", dim()));
                }
            }
            let hint = if question.multi_select {
                "Press the numbers you want, or type an answer."
            } else {
                "Press a number, or type an answer."
            };
            bottom.push(Line::styled(hint, dim()));
        }
        Kind::Open => bottom.extend(reply.waits.iter().flat_map(|why| wrap(why, "", dim()))),
    }
    if reply.typing() {
        // The block at the end is the cursor.
        let text = format!("{}█", reply.text);
        let typed = textwrap::wrap(&text, width.saturating_sub(2).max(10));
        let rows = (area.height as usize / 3).max(1);
        let field = plain().bg(t.field);
        bottom.extend(typed.iter().skip(typed.len().saturating_sub(rows)).map(|l| filled(l, width, field)));
    }

    let title = fit(vec![Span::styled(reply.title.clone(), bold(plain()))], width);
    frame.render_widget(Line::from(title), Rect { height: 1, ..area });
    let below = (bottom.len() as u16).min(area.height.saturating_sub(3));
    let room = Rect { y: area.y + 2, height: area.height.saturating_sub(below + 3), ..area };
    let last = body.len().saturating_sub(room.height as usize);
    // A long request starts at its first line. Above a short one there is room for what led to it.
    let start = if matches!(reply.kind, Kind::Open) { last } else { asks.min(last) };
    reply.above = reply.top.map_or(start, |top| top.min(last));
    if reply.above == start {
        // Stay there when what you type takes more rows.
        reply.top = None;
    }
    if matches!(reply.kind, Kind::Permission { .. }) {
        // Keys can move further than the lines that fit, and nothing may be skipped unseen.
        // At another width the lines are other ones.
        if reply.width != area.width {
            (reply.seen, reply.width) = (asks, area.width);
        }
        reply.above = reply.above.min(reply.seen);
        reply.seen = reply.seen.max(reply.above + room.height as usize);
    }
    // Nothing counts as read where there is no room to show it.
    reply.below = (last - reply.above).max(usize::from(room.height == 0));
    let used = body.len().min(room.height.into()) as u16;
    frame.render_widget(Paragraph::new(body.into_iter().skip(reply.above).collect::<Vec<_>>()), room);
    let gap = u16::from(used > 0);
    if reply.below > 0 {
        let more = format!("↓ {} more line{}", reply.below, if reply.below == 1 { "" } else { "s" });
        frame.render_widget(Line::styled(more, attention), Rect { y: room.y + used, height: 1, ..area });
    }
    frame.render_widget(Paragraph::new(bottom), Rect { y: room.y + used + gap, height: below, ..area });
}

pub fn keys(reply: &Reply) -> Vec<Span<'static>> {
    let mut keys = match &reply.kind {
        Kind::Permission { refusing: false } if reply.below > 0 => {
            vec![("↓", "read the rest first"), ("n", "say no"), ("esc", "cancel")]
        }
        Kind::Permission { refusing: false } => vec![("y", "allow"), ("n", "say no"), ("esc", "cancel")],
        Kind::Permission { .. } => vec![("enter", "say no"), ("esc", "back")],
        Kind::Choices { questions, answers, .. } if answers.len() + 1 < questions.len() => {
            vec![("enter", "next question"), ("esc", "cancel")]
        }
        _ => {
            let send = if reply.waits.is_some() { "send when it finishes" } else { "send" };
            vec![("enter", send), ("esc", if reply.waited { "take it out of the line" } else { "cancel" })]
        }
    };
    if reply.above > 0 && reply.below == 0 {
        keys.push(("↑", "read what came before"));
    }
    hints(&keys)
}
