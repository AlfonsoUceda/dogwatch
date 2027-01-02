//! Draws what an agent is busy with, at the end of its conversation.

use super::{SPEAKER, bold, dim, fit, plain};
use crate::app::{App, Opened};
use crate::theme::theme;
use crate::transcript::Role;
use crate::transcript::work::{Job, Subagent};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

/// How many subagents, and how many commands in the background, have lines of their own.
const MOST: usize = 6;

/// How long something has been going on, or took.
pub fn lasted(from: i64, to: i64) -> String {
    let seconds = (to - from).max(0) / 1000;
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {:02}s", seconds / 60, seconds % 60),
        3600..86400 => format!("{}h {:02}m", seconds / 3600, seconds / 60 % 60),
        _ => format!("{}d {}h", seconds / 86400, seconds / 3600 % 24),
    }
}

/// Some words, what it is about, and a time that stays when there is little room.
fn row(before: &str, what: &str, style: Style, time: &str, width: usize) -> Vec<Span<'static>> {
    let time = if time.is_empty() { String::new() } else { format!("  {time}") };
    let what = Span::styled(what.replace('\n', " "), style);
    let mut spans =
        fit(vec![Span::styled(before.to_string(), dim()), what], width.saturating_sub(time.width()));
    spans.push(Span::styled(time, dim()));
    spans
}

fn job(before: &str, job: &Job, now: i64, width: usize) -> Vec<Span<'static>> {
    // The name of another tool says what it does.
    let before = if before == "Running " && !job.is_command { "" } else { before };
    row(before, &job.what, plain(), &lasted(job.since, now), width)
}

/// What the conversation on screen ends with while its agent is busy. The spinner belongs to the
/// first line. `text` is for when no more is known.
pub fn lines(app: &App, text: Option<&str>, width: usize) -> Vec<Line<'static>> {
    let now = app.now.timestamp_millis();
    let room = width.saturating_sub(SPEAKER + 2);
    let simple = |text: &str| vec![row("", text, dim(), "", room)];
    let rows = match (&app.subagent, app.left_here(), text) {
        (Some(opened), ..) => match &opened.of.step {
            Some(step) => vec![job("Running ", step, now, room)],
            None => simple("Thinking…"),
        },
        (None, Some(shells), _) => {
            let text = "Finished. Still running:";
            // One that fits goes on the same line.
            match shells {
                [s] if format!("{text} {}  {}", s.what, lasted(s.since, now)).width() <= room => {
                    vec![job(&format!("{text} "), s, now, room)]
                }
                _ => {
                    let mut rows = vec![row(text, "", dim(), "", room)];
                    rows.extend(others(shells, "", now, room));
                    rows
                }
            }
        }
        (None, None, Some("Working…")) => working(app, now, room).unwrap_or_else(|| simple("Working…")),
        (None, None, text) => simple(text.unwrap_or_default()),
    };
    let t = theme();
    let (speaker, color) = if app.subagent.is_some() { ("agent", t.working) } else { ("claude", t.done) };
    // The view draws the spinner itself in the space before the text. Without one there is none.
    let gap = if text.is_some() { "  " } else { "" };
    let lines = rows.into_iter().enumerate().map(|(i, row)| {
        let who = if i == 0 { speaker } else { "" };
        let mut spans = vec![Span::styled(format!("{who:<SPEAKER$}{gap}"), bold(Style::new().fg(color)))];
        spans.extend(row);
        Line::from(fit(spans, width))
    });
    lines.collect()
}

/// Who speaks in the conversation of a subagent: Claude is the one who asks there.
pub fn name_speaker(role: Role, name: &mut Span<'static>) {
    let (speaker, color) = match role {
        Role::User => ("claude", theme().done),
        Role::Assistant => ("agent", theme().working),
        Role::Tool => return,
    };
    *name = Span::styled(format!("{speaker:<SPEAKER$}"), bold(Style::new().fg(color)));
}

/// What to know about the subagent on screen.
pub fn facts(opened: &Opened, now: i64) -> Vec<String> {
    let of = &opened.of;
    let time = lasted(of.since, of.ended.unwrap_or(now));
    let mut facts = vec![
        format!("subagent {} of {}", opened.place.0, opened.place.1),
        if of.ended.is_some() { format!("finished after {time}") } else { time },
    ];
    if !of.kind.is_empty() {
        facts.insert(0, of.kind.clone());
    }
    facts
}

fn working(app: &App, now: i64, room: usize) -> Option<Vec<Vec<Span<'static>>>> {
    let work = app.work_here()?;
    let mut shells = &work.shells[..];
    let mut rows: Vec<Vec<Span>> = work.calls.iter().map(|c| job("Running ", c, now, room)).collect();
    let running = work.running();
    if rows.is_empty() {
        rows.push(match (running, shells) {
            (1, _) => row("Waiting for 1 subagent", "", dim(), "", room),
            (2.., _) => row(&format!("Waiting for {running} subagents"), "", dim(), "", room),
            (_, [first, rest @ ..]) if work.over => {
                shells = rest;
                job("Waiting for ", first, now, room)
            }
            // It goes on in a moment, or with something that leaves no trace here.
            _ if work.over => return None,
            _ => row("Thinking…", "", dim(), &lasted(work.last?, now), room),
        });
    }
    if running > 0 {
        // Those that still run come first if not all of them fit.
        let mut shown: Vec<usize> = (0..work.subagents.len()).collect();
        shown.sort_by_key(|&i| work.subagents[i].ended.is_some());
        shown.truncate(MOST);
        shown.sort();
        rows.extend(shown.iter().flat_map(|&i| subagent(&work.subagents[i], now, room)));
        if let Some(more) = work.subagents.len().checked_sub(MOST).filter(|n| *n > 0) {
            rows.push(row(&format!("  … and {more} more"), "", dim(), "", room));
        }
    }
    rows.extend(others(shells, "Background: ", now, room));
    Some(rows)
}

fn others(shells: &[Job], before: &str, now: i64, room: usize) -> Vec<Vec<Span<'static>>> {
    let mut rows: Vec<_> = shells.iter().take(MOST).map(|s| job(before, s, now, room)).collect();
    if let Some(more) = shells.len().checked_sub(MOST).filter(|n| *n > 0) {
        rows.push(row(&format!("… and {more} more"), "", dim(), "", room));
    }
    rows
}

/// A subagent, and below it what it does now.
fn subagent(s: &Subagent, now: i64, room: usize) -> Vec<Vec<Span<'static>>> {
    let t = theme();
    // Deeper ones would leave no room for the text.
    let indent = "  ".repeat(s.depth.min(3));
    let inner = room.saturating_sub(indent.len() + 2);
    let (sign, color, style) =
        if s.ended.is_some() { ("✓ ", t.done, dim()) } else { ("● ", t.working, plain()) };
    let mut first = vec![Span::raw(indent.clone()), Span::styled(sign, Style::new().fg(color))];
    first.extend(row("", &s.task, style, &lasted(s.since, s.ended.unwrap_or(now)), inner));
    let mut rows = vec![first];
    if s.ended.is_none() {
        let step = s.step.as_ref().map_or("Thinking…", |step| &step.what);
        let mut second = vec![Span::raw(format!("{indent}  "))];
        second.extend(row(step, "", dim(), "", inner));
        rows.push(second);
    }
    rows
}
