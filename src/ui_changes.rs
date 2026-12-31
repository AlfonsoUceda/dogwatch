//! Draws what an agent changed: its branch, and the diff of each file.

use super::{bold, dim, ends, fit, folder, plain};
use crate::app::App;
use crate::changes::{Changes, DiffLine, FileChange, Kind};
use crate::theme::theme;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthChar;

/// From this width on there is room for line numbers.
const NUMBERED: usize = 70;

/// Layout kept between frames.
#[derive(Default)]
pub struct Layout {
    /// What `lines` was made from: the version of the changes, whose they are, how many
    /// other agents share the folder, and the width.
    laid_out: Option<(u64, Option<String>, usize, usize)>,
    lines: Vec<Line<'static>>,
    /// First line of each file.
    files: Vec<usize>,
}

/// Draws the changes, and returns the first line shown and how many fit.
pub fn draw(frame: &mut Frame, app: &mut App, layout: &mut Layout, area: Rect) -> (usize, usize) {
    let Some(item) = app.current() else { return (0, 0) };
    let width = area.width as usize;
    let changes = app.changes();

    let title = Span::styled(item.name.replace('\n', " "), bold(plain()));
    let corner = match changes {
        Some(Ok(c)) if !c.files.is_empty() => {
            let count = |n: fn(&FileChange) -> usize| c.files.iter().map(n).sum();
            let mut corner = vec![Span::styled(format!("{}  ", plural(c.files.len(), "file")), dim())];
            corner.extend(counts(count(|f| f.added), count(|f| f.removed)));
            corner
        }
        _ => vec![],
    };
    frame.render_widget(ends(vec![title], corner, width), Rect { height: 1, ..area });

    let mut facts = Vec::new();
    match changes {
        Some(Ok(c)) => {
            facts.push(Span::styled(c.branch.clone(), Style::new().fg(theme().working)));
            let mut more = String::new();
            if let Some(base) = &c.base {
                let commits = if c.commits == 0 { "no commits".into() } else { plural(c.commits, "commit") };
                more += &format!(" · {commits} since {base}");
            }
            if c.uncommitted > 0 {
                more += &format!(" · {} not committed", plural(c.uncommitted, "file"));
            }
            more += &format!(" · {}", app.short_path(&c.folder));
            facts.push(Span::styled(more, dim()));
        }
        _ => facts.push(Span::styled(app.short_path(&item.cwd), dim())),
    }
    frame.render_widget(Line::from(fit(facts, width)), Rect { y: area.y + 1, height: 1, ..area });

    let whose = changes.map(|_| item.key.clone());
    let made_from = Some((app.changes_version, whose, app.neighbours(), width));
    if layout.laid_out != made_from {
        (layout.lines, layout.files) = match changes {
            Some(Ok(c)) => lines(c, app.neighbours(), width),
            Some(Err(why)) => (wrap(why, width), vec![]),
            None => (wrap("Reading the changes…", width), vec![]),
        };
        layout.laid_out = made_from;
    }

    let page = area.height.saturating_sub(3) as usize;
    let last = layout.lines.len().saturating_sub(page);
    let mut top = app.changes_top.min(last);
    if let Some(step) = app.file_step.take() {
        let to = if step > 0 {
            layout.files.iter().find(|f| **f > top).copied()
        } else {
            Some(layout.files.iter().rev().find(|f| **f < top).copied().unwrap_or(0))
        };
        top = to.unwrap_or(top).min(last);
    }
    app.changes_top = top;

    // Keep the name of the file in view while its lines scroll by.
    if let Some(start) = layout.files.iter().rev().find(|f| **f <= top).filter(|f| **f < top) {
        let name = layout.lines[*start].clone();
        frame.render_widget(Paragraph::new(name), Rect { y: area.y + 2, height: 1, ..area });
    }
    let shown: Vec<Line> = layout.lines.iter().skip(top).take(page).cloned().collect();
    frame.render_widget(Paragraph::new(shown), Rect { y: area.y + 3, height: page as u16, ..area });
    (top, page)
}

fn plural(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

fn counts(added: usize, removed: usize) -> Vec<Span<'static>> {
    vec![
        Span::styled(format!("+{added}"), Style::new().fg(theme().done)),
        Span::raw(" "),
        Span::styled(format!("-{removed}"), Style::new().fg(theme().failed)),
    ]
}

fn wrap(text: &str, width: usize) -> Vec<Line<'static>> {
    textwrap::wrap(text, width.max(10)).into_iter().map(|l| Line::styled(l.into_owned(), dim())).collect()
}

/// Everything below the title, and the line where each file starts.
fn lines(c: &Changes, neighbours: usize, width: usize) -> (Vec<Line<'static>>, Vec<usize>) {
    let mut out = Vec::new();
    if neighbours > 0 {
        let who = if neighbours == 1 { "1 other agent".into() } else { format!("{neighbours} other agents") };
        out.extend(wrap(&format!("{who} started in this folder, so some of this may be theirs."), width));
        out.push(Line::default());
    }
    if c.files.is_empty() {
        out.extend(wrap("No changes.", width));
    }
    // An overview first, when there is more than one file to look for.
    if c.files.len() > 1 {
        for file in &c.files {
            let (sign, style) = sign(file.kind);
            let name = vec![Span::styled(format!("{sign} "), style), Span::styled(name(file), plain())];
            out.push(ends(name, counts(file.added, file.removed), width));
        }
        out.push(Line::default());
    }
    let mut starts = Vec::new();
    for file in &c.files {
        starts.push(out.len());
        let (sign, style) = sign(file.kind);
        let title = vec![Span::styled(format!("{sign} "), style), Span::styled(name(file), bold(plain()))];
        let title = ends(title, counts(file.added, file.removed), width);
        out.push(title.style(Style::new().bg(theme().selected)));
        if let Some(note) = file.note {
            out.push(Line::styled(format!("  {note}"), dim()));
        }
        for (i, line) in file.lines.iter().enumerate() {
            diff_line(line, i == 0, width, &mut out);
        }
        if file.hidden > 0 {
            out.push(Line::styled(format!("  {} more", plural(file.hidden, "line")), dim()));
        }
        out.push(Line::default());
    }
    if c.cut {
        out.extend(wrap(
            "There is more than dogwatch can show. Use git in this folder to see the rest.",
            width,
        ));
    }
    while out.last().is_some_and(|l| l.width() == 0) {
        out.pop();
    }
    (out, starts)
}

fn sign(kind: Kind) -> (&'static str, Style) {
    let t = theme();
    match kind {
        Kind::Changed => ("M", Style::new().fg(t.attention)),
        Kind::Added => ("A", Style::new().fg(t.done)),
        Kind::Deleted => ("D", Style::new().fg(t.failed)),
        Kind::Renamed => ("R", Style::new().fg(t.working)),
    }
}

fn name(file: &FileChange) -> String {
    match &file.from {
        Some(from) if folder(from) == folder(&file.path) => format!("{} (from {from})", file.path),
        Some(from) => format!("{} (was {})", file.path, folder(from)),
        None => file.path.clone(),
    }
}

fn diff_line(line: &DiffLine, first: bool, width: usize, out: &mut Vec<Line<'static>>) {
    let t = theme();
    let (number, sign, text, style) = match line {
        DiffLine::Part(place) => {
            if !first {
                let text = if place.is_empty() { "  ⋯".into() } else { format!("  ⋯ {place}") };
                out.push(Line::from(fit(vec![Span::styled(text, dim())], width)));
            }
            return;
        }
        DiffLine::Same(n, text) => (Some(n), ' ', text, dim()),
        DiffLine::Added(n, text) => (Some(n), '+', text, Style::new().fg(t.done)),
        DiffLine::Removed(text) => (None, '-', text, Style::new().fg(t.failed)),
    };
    let gutter = if width >= NUMBERED { 6 } else { 0 };
    let room = width.saturating_sub(gutter + 2).max(10);
    for (i, part) in split(text, room).into_iter().enumerate() {
        let mut spans = Vec::new();
        if gutter > 0 {
            let number = number.filter(|_| i == 0).map(|n| n.to_string()).unwrap_or_default();
            spans.push(Span::styled(format!("{number:>5} "), dim()));
        }
        // The sign repeats, so that every row of a long line can be told apart.
        spans.push(Span::styled(format!("{sign} {part}"), style));
        out.push(Line::from(spans));
    }
}

/// Splits at the exact width: the spaces in code matter, so words are not kept whole.
fn split(text: &str, width: usize) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut used = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > width {
            parts.push(String::new());
            used = 0;
        }
        used += w;
        parts.last_mut().unwrap().push(c);
    }
    parts
}
