//! Draws the answer to an agent in the right pane.

use super::{bold, dim, fit, hints, plain};
use crate::reply::{Kind, Reply, describe, exposed};
use crate::theme::theme;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

pub fn draw(frame: &mut Frame, reply: &mut Reply, area: Rect) {
    let t = theme();
    let width = area.width as usize;
    let attention = bold(Style::new().fg(t.attention));
    let wrap = |text: &str, indent: &str, style: Style| -> Vec<Line<'static>> {
        let options = textwrap::Options::new(width.max(10)).subsequent_indent(indent);
        let lines = text.split('\n').flat_map(|l| textwrap::wrap(l, &options));
        lines.map(|l| Line::styled(l.into_owned(), style)).collect()
    };

    // `body` can scroll, `bottom` always shows.
    let mut body = Vec::new();
    let mut bottom = Vec::new();
    match &reply.kind {
        Kind::Permission { refusing } => {
            if let Some(request) = &reply.request {
                let (title, what) = describe(request);
                body.extend(wrap(&title, "", attention));
                body.push(Line::default());
                let boxed = Style::new().bg(t.waiting).fg(t.waiting_text);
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
                bottom.push(Line::from(hints(&[("y", "allow it once")])));
                bottom.push(Line::from(hints(&[("n", "say no")])));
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
        Kind::Open { said } => body.extend(wrap(&exposed(said), "", plain())),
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
    reply.top = reply.top.min(last);
    if matches!(reply.kind, Kind::Permission { .. }) {
        // Keys can move further than the lines that fit, and nothing may be skipped unseen.
        // At another width the lines are other ones.
        if reply.width != area.width {
            (reply.seen, reply.width) = (0, area.width);
        }
        reply.top = reply.top.min(reply.seen);
        reply.seen = reply.seen.max(reply.top + room.height as usize);
    }
    // Nothing counts as read where there is no room to show it.
    reply.below = (last - reply.top).max(usize::from(room.height == 0));
    let used = body.len().min(room.height.into()) as u16;
    frame.render_widget(Paragraph::new(body.into_iter().skip(reply.top).collect::<Vec<_>>()), room);
    let gap = u16::from(used > 0);
    if reply.below > 0 {
        let more = format!("↓ {} more line{}", reply.below, if reply.below == 1 { "" } else { "s" });
        frame.render_widget(Line::styled(more, attention), Rect { y: room.y + used, height: 1, ..area });
    }
    frame.render_widget(Paragraph::new(bottom), Rect { y: room.y + used + gap, height: below, ..area });
}

fn filled(text: &str, width: usize, style: Style) -> Line<'static> {
    let pad = " ".repeat(width.saturating_sub(text.width() + 1));
    Line::styled(format!(" {text}{pad}"), style)
}

pub fn keys(reply: &Reply) -> Vec<Span<'static>> {
    match &reply.kind {
        Kind::Permission { refusing: false } if reply.below > 0 => {
            hints(&[("↓", "read the rest first"), ("n", "say no"), ("esc", "cancel")])
        }
        Kind::Permission { refusing: false } => hints(&[("y", "allow"), ("n", "say no"), ("esc", "cancel")]),
        Kind::Permission { .. } => hints(&[("enter", "say no"), ("esc", "back")]),
        Kind::Choices { questions, answers, .. } if answers.len() + 1 < questions.len() => {
            hints(&[("enter", "next question"), ("esc", "cancel")])
        }
        _ => hints(&[("enter", "send"), ("esc", "cancel")]),
    }
}
