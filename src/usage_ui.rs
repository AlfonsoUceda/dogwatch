//! Draws the usage screen: sessions or projects on the left, what they used on the right.

use crate::app::App;
use crate::theme::theme;
use crate::ui::{bold, dim, ends, fit, folder, hints, name_and_waiting, plain};
use crate::usage::{Entry, Key, Period, Summary, percent, short};
use chrono::{Days, NaiveDate};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

/// Rows an entry takes in the list: its name, a bar, and an empty one.
const ENTRY: usize = 3;

pub fn header(frame: &mut Frame, app: &App, area: Rect) {
    let Some(usage) = &app.usage else { return };
    let mut left = name_and_waiting(app);
    left.push(Span::styled("   usage", plain()));
    if let Some(project) = &usage.project {
        left.push(Span::styled(format!(" · {}", folder(project)), plain()));
    }
    let right = if app.indexing {
        "reading history…".into()
    } else {
        let total = usage.entries(app.now.date_naive())[0].tokens;
        let tokens = format!("{} tokens", short(total));
        let all = format!("{} · {tokens}", usage.period.label());
        // In a narrow window, what needs you matters more than the period.
        let used: usize = left.iter().take(2).map(Span::width).sum();
        if used + 1 + Span::raw(&all).width() > area.width as usize { tokens } else { all }
    };
    frame.render_widget(ends(left, vec![Span::styled(right, dim())], area.width as usize), area);
}

pub fn keys(app: &App) -> Vec<Span<'static>> {
    let Some(usage) = &app.usage else { return Vec::new() };
    let mut keys = match usage.selected {
        Key::All => Vec::new(),
        Key::Session(_) => vec![("enter", "read")],
        Key::Project(_) => vec![("enter", "its sessions")],
    };
    let other = if usage.project.is_some() || !usage.by_project { "by project" } else { "by session" };
    keys.extend([("tab", other), ("t", "period"), ("?", "help"), ("esc", "back")]);
    hints(&keys)
}

/// Both panes above each other, for windows that are too narrow to have them side by side.
pub fn narrow(frame: &mut Frame, app: &mut App, area: Rect) {
    let top = area.height / 2;
    list(frame, app, Rect { x: 0, width: area.width + 2, height: top, ..area });
    detail(frame, app, Rect { y: area.y + top, height: area.height - top, ..area });
}

fn bar(part: i64, whole: i64, width: usize) -> usize {
    let cells = (part as f64 / whole.max(1) as f64 * width as f64).round() as usize;
    cells.clamp(usize::from(part > 0), width)
}

pub fn list(frame: &mut Frame, app: &mut App, area: Rect) {
    let t = theme();
    let today = app.now.date_naive();
    let Some(usage) = &mut app.usage else { return };
    let entries = usage.entries(today);
    let selected = usage.position(&entries);
    let width = area.width as usize;
    let inner = width.saturating_sub(3);
    let most = entries.iter().skip(1).map(|e| e.tokens).max().unwrap_or(0);
    let total = entries[0].tokens;
    let by_project = usage.by_project && usage.project.is_none();

    let row = |e: &Entry, i: usize| -> Vec<Line<'static>> {
        let chosen = i == selected;
        let edge = if chosen { Span::styled("▌ ", Style::new().fg(t.working)) } else { Span::raw("  ") };
        let name = if chosen || e.key == Key::All { bold(plain()) } else { plain() };
        let faint = if chosen { Style::new().fg(t.selected_dim) } else { dim() };
        let line = |content: Line<'static>| {
            let mut spans = vec![edge.clone()];
            spans.extend(content.spans);
            spans.push(Span::raw(" "));
            Line::from(spans).style(if chosen { Style::new().bg(t.selected) } else { Style::new() })
        };
        let first =
            ends(vec![Span::styled(e.name.clone(), name)], vec![Span::styled(short(e.tokens), name)], inner);
        let sessions = format!("{} session{}", e.sessions, if e.sessions == 1 { "" } else { "s" });
        let (what, share) = match &e.key {
            Key::All => (sessions, String::new()),
            Key::Session(_) if usage.project.is_none() => {
                (folder(crate::transcript::without_worktree(&e.cwd)), percent(e.tokens, total))
            }
            Key::Session(_) => (String::new(), percent(e.tokens, total)),
            Key::Project(_) => (sessions, percent(e.tokens, total)),
        };
        let second = if e.key == Key::All {
            ends(vec![Span::styled(what, faint)], Vec::new(), inner)
        } else {
            // The name of the project or the count, then a bar that all rows start at the same place.
            let label = if usage.project.is_some() { 0 } else { 13.min(inner / 2) };
            let room = inner.saturating_sub(label + 5);
            let text: String = fit(vec![Span::raw(what)], label.saturating_sub(1))
                .iter()
                .map(|s| s.content.as_ref())
                .collect();
            let pad = " ".repeat(label.saturating_sub(unicode_width::UnicodeWidthStr::width(text.as_str())));
            ends(
                vec![
                    Span::styled(text + &pad, faint),
                    Span::styled("━".repeat(bar(e.tokens, most, room)), Style::new().fg(t.working)),
                ],
                vec![Span::styled(share, faint)],
                inner,
            )
        };
        vec![line(first), line(second), Line::default()]
    };

    let title = if by_project { " PROJECTS" } else { " SESSIONS" };
    let heading =
        ends(vec![Span::styled(title, bold(dim()))], vec![Span::styled("most tokens first ", dim())], width);
    frame.render_widget(heading, Rect { height: 1, ..area });
    let area = Rect { y: area.y + 1, height: area.height.saturating_sub(1), ..area };

    // An entry counts as visible without the empty row below it.
    let visible = ((area.height as usize + 1) / ENTRY).max(1);
    let last = entries.len().saturating_sub(visible);
    usage.offset = usage.offset.min(last).min(selected).max((selected + 1).saturating_sub(visible));
    let rows: Vec<Line> = entries
        .iter()
        .enumerate()
        .skip(usage.offset)
        .take(visible + 1)
        .flat_map(|(i, e)| row(e, i))
        .take(area.height as usize)
        .collect();
    frame.render_widget(Paragraph::new(rows), area);
}

pub fn detail(frame: &mut Frame, app: &App, area: Rect) {
    let Some(usage) = &app.usage else { return };
    let today = app.now.date_naive();
    let entries = usage.entries(today);
    let entry = &entries[usage.position(&entries)];
    let summary = usage.summary(today, &entry.key);
    let width = area.width as usize;
    let height = area.height as usize;

    let mut lines = vec![Line::from(fit(vec![Span::styled(entry.name.clone(), bold(plain()))], width))];
    let mut facts = Vec::new();
    if !entry.cwd.is_empty() {
        facts.push(app.short_path(&entry.cwd));
    }
    if !matches!(entry.key, Key::Session(_)) {
        facts.push(format!("{} session{}", entry.sessions, if entry.sessions == 1 { "" } else { "s" }));
    }
    lines.push(Line::from(fit(vec![Span::styled(facts.join(" · "), dim())], width)));
    lines.push(Line::default());

    let total = summary.tokens.total();
    if total == 0 {
        let text = if app.indexing { "Reading your history…" } else { "No tokens used in this period." };
        lines.push(Line::styled(text, dim()));
        frame.render_widget(Paragraph::new(lines), area);
        return;
    }
    let mut headline = vec![Span::styled(format!("{} tokens", short(total)), bold(plain()))];
    if entry.key != Key::All {
        headline.push(Span::styled(format!("   {} of the list", percent(total, entries[0].tokens)), dim()));
    }
    lines.push(Line::from(fit(headline, width)));

    let t = &summary.tokens;
    let kinds = [
        ("cache reads", t.cache_read),
        ("cache writes", t.cache_write),
        ("new input", t.input),
        ("output", t.output),
    ];
    let kinds = kinds.map(|(name, n)| (name.to_string(), n));
    lines.extend(kinds.iter().map(|(name, n)| measure(name, *n, total, width)));

    // The rest is added while there is room for it, the most useful first.
    let mut models = summary.models.clone();
    if models.len() > 3 {
        let others = models.split_off(2);
        models.push((format!("{} other models", others.len()), others.iter().map(|m| m.1).sum()));
    }
    if lines.len() + 1 + models.len() <= height {
        lines.push(Line::default());
        lines.extend(models.iter().map(|(name, n)| measure(name, *n, total, width)));
        if summary.subagents > 0 && lines.len() < height {
            // Without a bar: these tokens are in the ones of the models already.
            let (tokens, part) = (short(summary.subagents), percent(summary.subagents, total));
            let text = format!("of these, {tokens} by subagents ({part})");
            lines.push(Line::from(fit(vec![Span::styled(text, dim())], width)));
        }
    }
    let room = height.saturating_sub(lines.len() + 1);
    if usage.period != Period::Today && room >= 4 {
        lines.push(Line::default());
        lines.extend(per_day(&summary, usage.period, today, width, room.min(11)));
    }
    frame.render_widget(Paragraph::new(lines), area);
}

/// A name, its number, and a bar for its part of the total.
fn measure(name: &str, n: i64, total: i64, width: usize) -> Line<'static> {
    let name: String =
        fit(vec![Span::raw(name.to_string())], 15).iter().map(|s| s.content.as_ref()).collect();
    let mut spans =
        vec![Span::styled(format!("{name:<15}"), dim()), Span::styled(format!("{:>6}  ", short(n)), plain())];
    let room = width.saturating_sub(23);
    if n > 0 && room >= 5 {
        spans.push(Span::styled("━".repeat(bar(n, total, room)), Style::new().fg(theme().working)));
    }
    Line::from(fit(spans, width))
}

/// Columns for each day, with a title above and dates below; `height` rows in all.
fn per_day(
    summary: &Summary,
    period: Period,
    today: NaiveDate,
    width: usize,
    height: usize,
) -> Vec<Line<'static>> {
    let first = period.first_day(today).or(summary.days.keys().next().copied()).unwrap_or(today);
    let count = ((today - first).num_days().max(0) as usize + 1).min(width);
    let days: Vec<(NaiveDate, i64)> = (0..count)
        .rev()
        .filter_map(|back| today.checked_sub_days(Days::new(back as u64)))
        .map(|day| (day, summary.days.get(&day).copied().unwrap_or(0)))
        .collect();
    let (peak_day, peak) = days.iter().copied().max_by_key(|d| d.1).unwrap_or((today, 0));
    let name = |day: NaiveDate| if day == today { "today".into() } else { day.format("%b %-d").to_string() };

    let step = (width / count).clamp(1, 7);
    // Neighbours need a gap to read as separate days, once there is room for one.
    let thick = if step > 1 { step - 1 } else { 1 };
    let rows = height.saturating_sub(2);
    let blocks = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
    let eighths = |n: i64| {
        let full = (n as f64 / peak.max(1) as f64 * (rows * 8) as f64).round() as usize;
        full.max(usize::from(n > 0))
    };
    let title = format!("tokens per day · most: {} {}", short(peak), name(peak_day));
    let mut lines = vec![Line::from(fit(vec![Span::styled(title, dim())], width))];
    for row in (0..rows).rev() {
        let mut spans = Vec::new();
        for (_, n) in &days {
            let (symbol, color) = match eighths(*n).saturating_sub(row * 8).min(8) {
                0 if row == 0 => ("▁", theme().rule),
                level => (blocks[level], theme().working),
            };
            spans.push(Span::styled(symbol.repeat(thick), Style::new().fg(color)));
            spans.push(Span::raw(" ".repeat(step - thick)));
        }
        lines.push(Line::from(spans));
    }
    let left = if count > 1 { name(days[0].0) } else { String::new() };
    lines.push(ends(vec![Span::styled(left, dim())], vec![Span::styled(name(today), dim())], step * count));
    lines
}
