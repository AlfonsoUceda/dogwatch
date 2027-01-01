//! Draws what an agent changed: its branch, and the diff of each file.

use super::{bold, dim, ends, fit, folder, hints, plain};
use crate::app::App;
use crate::app::review::{self, Comment};
use crate::changes::{Changes, DiffLine, FileChange, Kind};
use crate::theme::theme;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// From this width on there is room for line numbers.
const NUMBERED: usize = 70;

/// Layout kept between frames.
#[derive(Default)]
pub struct Layout {
    /// What `lines` was made from: the version of the changes, whose they are, how many
    /// other agents share the folder, and the width.
    laid_out: Option<(u64, Option<String>, usize, usize)>,
    lines: Vec<Line<'static>>,
    /// The line of code that each of `lines` shows: the position of its file, and its own in there.
    code: Vec<Option<(usize, usize)>>,
    /// First line of each file.
    files: Vec<usize>,
}

/// Lines on screen, each with the code that it shows, if any.
type Part<'a> = (&'a [Line<'static>], &'a [Option<(usize, usize)>]);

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
        (layout.lines, layout.code, layout.files) = match changes {
            Some(Ok(c)) => lines(c, app.neighbours(), width),
            Some(Err(why)) => (wrap(why, width), vec![], vec![]),
            None => (wrap("Reading the changes…", width), vec![], vec![]),
        };
        layout.laid_out = made_from;
    }

    let page = area.height.saturating_sub(3) as usize;
    let boxes = boxes(app, layout, width);
    // Where a line is once the comments above it have their place.
    let place =
        |line: usize| line + boxes.iter().take_while(|b| b.0 <= line).map(|b| b.1.len()).sum::<usize>();
    let total = layout.lines.len() + boxes.iter().map(|b| b.1.len()).sum::<usize>();
    let files: Vec<usize> = layout.files.iter().map(|f| place(*f)).collect();
    let last = total.saturating_sub(page);
    let mut top = app.changes_top.min(last);
    if let Some(step) = app.file_step.take() {
        let to = if step > 0 {
            files.iter().find(|f| **f > top).copied()
        } else {
            Some(files.iter().rev().find(|f| **f < top).copied().unwrap_or(0))
        };
        top = to.unwrap_or(top).min(last);
    }

    let chosen = app.chosen_lines().filter(|_| app.reading);
    if std::mem::take(&mut app.show_choice) {
        let open = boxes.iter().position(|b| b.2).map(|i| {
            let start = boxes[i].0 + boxes[..i].iter().map(|b| b.1.len()).sum::<usize>();
            start..start + boxes[i].1.len()
        });
        let cursor = chosen.as_ref().and_then(|(file, _, cursor)| {
            let is_it = |c: &Option<(usize, usize)>| *c == Some((*file, *cursor));
            let start = layout.code.iter().position(is_it)?;
            let rows = layout.code[start..].iter().take_while(|c| is_it(c)).count();
            Some(place(start)..place(start + rows - 1) + 1)
        });
        if let Some(rows) = open.or(cursor) {
            // The end matters most: that is where you type.
            top = top.min(rows.start).max(rows.end.saturating_sub(page)).min(last);
        }
    }
    app.changes_top = top;

    // Keep the name of the file in view while its lines scroll by.
    if let Some(i) = files.iter().rposition(|f| *f <= top).filter(|i| files[*i] < top) {
        let name = layout.lines[layout.files[i]].clone();
        frame.render_widget(Paragraph::new(name), Rect { y: area.y + 2, height: 1, ..area });
    }

    // The lines with the comments between them, each with the code that it shows.
    let mut parts: Vec<Part> = Vec::new();
    let mut from = 0;
    for (line, comment, _) in &boxes {
        parts.push((&layout.lines[from..*line], layout.code.get(from..*line).unwrap_or_default()));
        parts.push((comment, &[]));
        from = *line;
    }
    parts.push((&layout.lines[from..], layout.code.get(from..).unwrap_or_default()));
    let (mut y, mut skip) = (0, top);
    let mut first = None;
    for (lines, code) in parts {
        for (i, line) in lines.iter().enumerate().skip(skip).take(page - y) {
            let row = Rect { y: area.y + 3 + y as u16, height: 1, ..area };
            let code = code.get(i).copied().flatten();
            first = first.or(code);
            frame.render_widget(line, row);
            if chosen.as_ref().is_some_and(|(file, lines, _)| {
                code.is_some_and(|(f, line)| f == *file && lines.contains(&line))
            }) {
                let t = theme();
                frame.buffer_mut().set_style(row, Style::new().bg(t.selected));
                // There is always an empty column before the changes.
                let bar = Rect { x: row.x - 1, width: 1, ..row };
                frame.render_widget(Span::styled("▌", Style::new().fg(t.working).bg(t.selected)), bar);
            }
            y += 1;
        }
        skip = skip.saturating_sub(lines.len());
    }
    app.first_line = first.unwrap_or_default();
    (top, page)
}

/// The comments: the line that each one goes before, how it looks, and whether it is being written.
fn boxes(app: &App, layout: &Layout, width: usize) -> Vec<(usize, Vec<Line<'static>>, bool)> {
    let Some(Ok(changes)) = app.changes() else { return Vec::new() };
    let mut boxes: Vec<_> = app
        .comments_here()
        .into_iter()
        .map(|(comment, open)| {
            let lines = comment.on.find(changes);
            let last = lines.and_then(|(file, lines)| {
                layout.code.iter().rposition(|c| c.is_some_and(|(f, i)| f == file && lines.contains(&i)))
            });
            (last.map_or(0, |last| last + 1), draw_comment(comment, open, last.is_none(), width), open)
        })
        .collect();
    boxes.sort_by_key(|b| b.0);
    boxes
}

fn draw_comment(comment: &Comment, open: bool, homeless: bool, width: usize) -> Vec<Line<'static>> {
    let t = theme();
    let gutter = if width >= NUMBERED { 6 } else { 0 };
    let room = width.saturating_sub(gutter + 2).max(10);
    let field = plain().bg(t.field);
    let mut rows: Vec<(String, Style)> = Vec::new();
    let mut note = |text: String| {
        let parts = textwrap::wrap(&text, room.saturating_sub(1)).into_iter();
        rows.extend(parts.map(|l| (l.into_owned(), dim().bg(t.field))));
    };
    if homeless {
        note(format!("On {}, which has no changes any more:", comment.on.path));
    } else if comment.on.lost {
        note("The code of this comment changed since:".into());
    }
    if comment.draft && !open {
        note("Not finished, so it is not sent:".into());
    }
    // The block at the end is the cursor.
    let text = if open { format!("{}█", comment.text) } else { comment.text.trim_end().into() };
    rows.extend(textwrap::wrap(&text, room.saturating_sub(1)).into_iter().map(|l| (l.into_owned(), field)));
    let side = Style::new().fg(if open { t.working } else { t.dim }).bg(t.field);
    let draw = |(text, style): (String, Style)| {
        let space = " ".repeat(room.saturating_sub(text.width()));
        Line::from(vec![
            Span::raw(" ".repeat(gutter)),
            Span::styled("▌ ", side),
            Span::styled(text + &space, style),
        ])
    };
    rows.into_iter().map(draw).collect()
}

/// The keys while the changes are being read.
pub fn keys(app: &App) -> Vec<Span<'static>> {
    let ready = app.finished_comments();
    let mut keys = vec![("↑↓", "scroll"), ("←→", "file"), ("v", "comment")];
    if app.chosen_lines().is_some() {
        let mark = if app.has_mark() { "unmark" } else { "mark from here" };
        keys = vec![("↑↓", "line"), ("v", mark), ("esc", "let go")];
    } else if ready == 0 {
        keys.extend([("tab", "list"), ("d", "conversation")]);
    }
    if let Some(what) = app.can_comment() {
        keys.insert(0, ("enter", what));
    }
    if ready == 0 {
        return hints(&keys);
    }
    keys.insert(0, ("s", "send"));
    let mut line =
        vec![Span::styled(format!("{}   ", review::count(ready)), bold(Style::new().fg(theme().working)))];
    line.extend(hints(&keys));
    line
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

/// The lines, the line of code that each one shows, and the line where each file starts.
type Lines = (Vec<Line<'static>>, Vec<Option<(usize, usize)>>, Vec<usize>);

/// Everything below the title.
fn lines(c: &Changes, neighbours: usize, width: usize) -> Lines {
    let (mut out, mut code) = (Vec::new(), Vec::new());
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
    for (f, file) in c.files.iter().enumerate() {
        starts.push(out.len());
        let (sign, style) = sign(file.kind);
        let title = vec![Span::styled(format!("{sign} "), style), Span::styled(name(file), bold(plain()))];
        let title = ends(title, counts(file.added, file.removed), width);
        out.push(title.style(Style::new().bg(theme().selected)));
        if let Some(note) = file.note {
            out.push(Line::styled(format!("  {note}"), dim()));
        }
        for (i, line) in file.lines.iter().enumerate() {
            code.resize(out.len(), None);
            diff_line(line, i == 0, width, &mut out);
            code.resize(out.len(), (!matches!(line, DiffLine::Part(_))).then_some((f, i)));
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
    code.resize(out.len(), None);
    (out, code, starts)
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
