//! Lays out Claude's Markdown for the terminal. Each row knows which part of the original text it
//! came from, so that copying gives the original and not what was drawn.

use crate::app::select::Cell;
use crate::theme::theme;
use crate::ui::{bold, dim};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Table columns are not made narrower than this. A table that needs more room is drawn as a list.
const COLUMN: usize = 8;
const BETWEEN: &str = " │ ";

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub spans: Vec<Span<'static>>,
    /// The bytes of the text that this row shows, with their Markdown signs. Empty for rows
    /// that only separate others. Starts and ends never go backwards from one row to the next.
    pub source: Range<usize>,
    /// Where its characters are in the text.
    pub cells: Vec<Cell>,
}

/// A character to draw.
#[derive(Clone)]
struct Glyph {
    c: char,
    style: Style,
    /// The bytes of the text that it stands for. `None` if it is not in the text.
    source: Option<Range<usize>>,
    /// The same, with the Markdown signs next to it.
    with_signs: Range<usize>,
}

/// What goes in front of the rows of a list item or a quote.
struct Margin {
    /// Only for the first row.
    sign: Option<Vec<Glyph>>,
    rest: Vec<Glyph>,
}

#[derive(Default)]
struct Table {
    alignments: Vec<Alignment>,
    /// The first one is the header.
    rows: Vec<(Vec<Vec<Glyph>>, Range<usize>)>,
}

struct Layout<'a> {
    text: &'a str,
    width: usize,
    rows: Vec<Row>,
    margins: Vec<Margin>,
    /// The next number of each open list, if it has numbers.
    lists: Vec<Option<u64>>,
    styles: Vec<Style>,
    line: Vec<Glyph>,
    /// Where the signs before the next character start, such as `**`.
    opened: Option<usize>,
    /// Address and first character of the open links.
    links: Vec<(String, usize)>,
    code: bool,
    table: Option<Table>,
    /// Link definitions, which the parser leaves out.
    definitions: Vec<Range<usize>>,
    /// The text up to here is laid out.
    done: usize,
}

pub fn rows(text: &str, width: usize, style: Style) -> Vec<Row> {
    let parser = Parser::new_ext(text, options());
    let mut definitions: Vec<_> =
        parser.reference_definitions().iter().map(|(_, d)| d.span.clone()).collect();
    definitions.sort_by_key(|d| std::cmp::Reverse(d.start));
    let mut layout = Layout {
        text,
        width,
        rows: Vec::new(),
        margins: Vec::new(),
        lists: Vec::new(),
        styles: vec![style],
        line: Vec::new(),
        opened: None,
        links: Vec::new(),
        code: false,
        table: None,
        definitions,
        done: 0,
    };
    for (event, source) in parser.into_offset_iter() {
        layout.event(event, source);
    }
    layout.flush();
    layout.define(text.len());
    layout.rows
}

impl Layout<'_> {
    fn style(&self) -> Style {
        *self.styles.last().expect("the base style stays")
    }

    fn event(&mut self, event: Event, source: Range<usize>) {
        match event {
            Event::Start(tag) => self.start(tag, source),
            Event::End(tag) => self.end(tag, source),
            Event::Text(text) if self.code => self.code(&text, source),
            Event::Text(text) | Event::InlineHtml(text) => self.push(&text, source, self.style()),
            Event::Code(text) => self.push(&text, source, self.style().fg(theme().working)),
            Event::Html(text) => self.push(&text, source, dim()),
            // Claude breaks lines on purpose, so they stay, as in Claude Code.
            Event::SoftBreak | Event::HardBreak if self.table.is_none() => {
                self.push("\n", source, self.style())
            }
            Event::Rule => {
                self.begin(source.start);
                let line = "─".repeat(self.room());
                self.row(drawn(&line, Style::new().fg(theme().rule)), source.clone());
                self.done = source.end;
            }
            Event::TaskListMarker(done) => {
                if let Some(sign) = self.margins.last_mut().and_then(|m| m.sign.as_mut()) {
                    *sign = drawn(if done { "✓ " } else { "○ " }, dim());
                }
                self.opened.get_or_insert(source.start);
            }
            // The other kinds are not turned on.
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag, source: Range<usize>) {
        let style = self.style();
        match tag {
            Tag::Strong => self.open(source, bold(style)),
            Tag::Emphasis => self.open(source, style.add_modifier(Modifier::ITALIC)),
            Tag::Strikethrough if self.text[source.start..].starts_with("~~") => {
                self.open(source, style.add_modifier(Modifier::CROSSED_OUT));
            }
            Tag::Strikethrough => {
                // One tilde mostly means "about", as in ~5.
                self.push("~", source.start..source.start + 1, style);
                self.styles.push(style);
            }
            Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                self.links.push((dest_url.to_string(), self.line.len()));
                self.open(source, style.add_modifier(Modifier::UNDERLINED));
            }
            Tag::TableHead | Tag::TableRow => {
                if let Some(table) = &mut self.table {
                    table.rows.push((Vec::new(), source));
                }
            }
            Tag::TableCell => self.opened = None,
            // The blocks.
            tag => {
                self.flush();
                match tag {
                    Tag::Heading { .. } => {
                        self.begin(source.start);
                        self.open(source, bold(style).add_modifier(Modifier::UNDERLINED));
                    }
                    Tag::CodeBlock(kind) => {
                        self.begin(source.start);
                        self.code = true;
                        if let CodeBlockKind::Fenced(_) = kind {
                            let first =
                                self.text[source.clone()].find('\n').map_or(source.end, |n| source.start + n);
                            self.done = first;
                        }
                    }
                    Tag::BlockQuote(_) => {
                        self.begin(source.start);
                        let bar = drawn("│ ", Style::new().fg(theme().rule));
                        self.margins.push(Margin { sign: None, rest: bar });
                        self.styles.push(dim());
                    }
                    Tag::List(first) => self.lists.push(first),
                    Tag::Item => {
                        self.begin(source.start);
                        let sign = match self.lists.last_mut() {
                            Some(Some(n)) => {
                                *n += 1;
                                format!("{}. ", *n - 1)
                            }
                            _ => "• ".into(),
                        };
                        let rest = drawn(&" ".repeat(sign.width()), Style::new());
                        self.margins.push(Margin { sign: Some(drawn(&sign, dim())), rest });
                        self.opened = Some(source.start);
                    }
                    Tag::Table(alignments) => {
                        self.begin(source.start);
                        self.table = Some(Table { alignments, rows: Vec::new() });
                    }
                    _ => self.begin(source.start),
                }
            }
        }
    }

    fn end(&mut self, tag: TagEnd, source: Range<usize>) {
        match tag {
            TagEnd::Strikethrough if !self.text[source.clone()].starts_with("~~") => {
                self.styles.pop();
                self.push("~", source.end - 1..source.end, self.style());
            }
            TagEnd::Link | TagEnd::Image => {
                self.close(&source);
                let Some((address, first)) = self.links.pop() else { return };
                let shown: String = self.line.get(first..).unwrap_or_default().iter().map(|g| g.c).collect();
                // An image inside a link starts before the link does, if it has no text.
                if shown.is_empty() {
                    self.opened = None;
                }
                if !address.is_empty() && shown != address && address.strip_prefix("mailto:") != Some(&shown)
                {
                    let address = if shown.is_empty() { address } else { format!(" ({address})") };
                    self.line.extend(
                        drawn(&address, dim())
                            .into_iter()
                            .map(|g| Glyph { with_signs: source.end..source.end, ..g }),
                    );
                }
            }
            TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough => self.close(&source),
            TagEnd::TableCell => {
                let cell = std::mem::take(&mut self.line);
                if let Some((cells, _)) = self.table.as_mut().and_then(|t| t.rows.last_mut()) {
                    cells.push(cell);
                }
            }
            TagEnd::TableHead | TagEnd::TableRow => {}
            TagEnd::Table => {
                if let Some(table) = self.table.take() {
                    self.table(table);
                }
                self.finish(source);
            }
            tag => {
                if matches!(tag, TagEnd::Heading(_)) {
                    self.close(&source);
                }
                self.flush();
                match tag {
                    TagEnd::CodeBlock => self.code = false,
                    TagEnd::BlockQuote(_) => {
                        self.margins.pop();
                        self.styles.pop();
                    }
                    TagEnd::List(_) => drop(self.lists.pop()),
                    TagEnd::Item => {
                        if self.margins.last().is_some_and(|m| m.sign.is_some()) {
                            // Nothing was in it.
                            self.row(
                                Vec::new(),
                                source.start..source.start + self.text[source.clone()].trim_end().len(),
                            );
                        }
                        self.margins.pop();
                    }
                    _ => {}
                }
                self.finish(source);
            }
        }
    }

    fn open(&mut self, source: Range<usize>, style: Style) {
        self.opened.get_or_insert(source.start);
        self.styles.push(style);
    }

    /// The signs at the end belong to the last character before them.
    fn close(&mut self, source: &Range<usize>) {
        self.styles.pop();
        let end = source.start + self.text[source.clone()].trim_end().len();
        if let Some(last) = self.line.last_mut() {
            last.with_signs.end = last.with_signs.end.max(end);
        }
    }

    fn push(&mut self, text: &str, source: Range<usize>, style: Style) {
        // Codes such as `&amp;`, and the signs around code, differ from what they stand for.
        let whole = &self.text[source.clone()];
        let skipped = whole.find(text);
        let count = text.chars().count();
        for (i, (at, c)) in text.char_indices().enumerate() {
            let mut from = match skipped {
                Some(skipped) => source.start + skipped + at..source.start + skipped + at + c.len_utf8(),
                None => source.clone(),
            };
            let inside = from.clone();
            if i == 0 {
                from.start = self.opened.take().unwrap_or(source.start).min(source.start);
            }
            if i + 1 == count {
                from.end = source.end;
            }
            // `&#27;` would otherwise reach the terminal as an escape character.
            if c == '\n' || !c.is_control() {
                self.line.push(Glyph { c, style, source: Some(inside), with_signs: from });
            }
        }
    }

    fn code(&mut self, text: &str, source: Range<usize>) {
        let style = self.styles[0].bg(theme().field);
        let mut at = source.start;
        for line in text.split_inclusive('\n') {
            let start = at;
            at = (at + line.len()).min(source.end);
            self.opened = None;
            let line = line.trim_end_matches('\n');
            self.push(line, start..(start + line.len()).min(at), style);
            let (glyphs, room) = (std::mem::take(&mut self.line), self.room());
            let mut before = start;
            for part in wrap(&glyphs, room - 2) {
                let mut padded = drawn(" ", style);
                padded.extend_from_slice(part);
                let used = width_of(&padded);
                padded.extend(drawn(&" ".repeat(room.saturating_sub(used)), style));
                let source = span_of(part).unwrap_or(before..before);
                before = source.end;
                self.row(padded, source);
            }
        }
    }

    /// Room for text next to the margins.
    fn room(&self) -> usize {
        let used: usize = self.margins.iter().map(|m| width_of(&m.rest)).sum();
        self.width.saturating_sub(used).max(10)
    }

    fn row(&mut self, glyphs: Vec<Glyph>, source: Range<usize>) {
        let mut all = Vec::new();
        for margin in &mut self.margins {
            all.extend(margin.sign.take().unwrap_or_else(|| margin.rest.clone()));
        }
        all.extend(glyphs);
        self.rows.push(Row { spans: styled(&all), cells: cells(&all), source });
    }

    /// Starts a block. An empty line before it stays, and more than one become one.
    fn begin(&mut self, at: usize) {
        self.define(at);
        let gap = self.text.get(self.done..at).unwrap_or_default();
        if !self.rows.is_empty() && gap.matches('\n').count() > 1 {
            self.row(Vec::new(), self.done..self.done);
        }
        self.done = self.done.max(at);
    }

    fn finish(&mut self, source: Range<usize>) {
        let end = source.start + self.text[source].trim_end().len();
        self.done = self.done.max(end);
    }

    /// Shows the link definitions before a position. They hold text that a search can find.
    fn define(&mut self, before: usize) {
        while let Some(next) = self.definitions.pop_if(|d| d.start < before) {
            self.begin(next.start);
            self.push(&self.text[next.clone()], next.clone(), dim());
            self.flush();
            self.finish(next);
        }
    }

    fn flush(&mut self) {
        let line = std::mem::take(&mut self.line);
        let mut lines: Vec<&[Glyph]> = line.split(|g| g.c == '\n').collect();
        while lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        for glyphs in lines {
            for part in wrap(glyphs, self.room()) {
                let source = span_of(part).unwrap_or(self.done..self.done);
                self.done = self.done.max(source.end);
                self.row(part.to_vec(), source);
            }
        }
    }

    fn table(&mut self, table: Table) {
        let room = self.room();
        let columns = table.alignments.len();
        let mut widths = vec![1; columns];
        for (cells, _) in &table.rows {
            for (width, cell) in widths.iter_mut().zip(cells) {
                *width = (*width).max(width_of(cell));
            }
        }
        let between = BETWEEN.width() * columns.saturating_sub(1);
        while widths.iter().sum::<usize>() + between > room {
            match widths.iter_mut().max() {
                Some(widest) if *widest > COLUMN => *widest -= 1,
                _ => return self.narrow_table(table),
            }
        }
        let rule = Style::new().fg(theme().rule);
        for (i, (cells, source)) in table.rows.into_iter().enumerate() {
            let source = source.start..source.start + self.text[source].trim_end().len();
            let parts: Vec<Vec<&[Glyph]>> =
                cells.iter().zip(&widths).map(|(cell, width)| wrap(cell, *width)).collect();
            for line in 0..parts.iter().map(Vec::len).max().unwrap_or(1) {
                let mut glyphs = Vec::new();
                for (column, width) in widths.iter().enumerate() {
                    if column > 0 {
                        glyphs.extend(drawn(BETWEEN, rule));
                    }
                    let part = parts.get(column).and_then(|p| p.get(line)).copied().unwrap_or_default();
                    let spare = width.saturating_sub(width_of(part));
                    let left = match table.alignments[column] {
                        Alignment::Right => spare,
                        Alignment::Center => spare / 2,
                        _ => 0,
                    };
                    glyphs.extend(drawn(&" ".repeat(left), Style::new()));
                    let style = |g: &Glyph| if i == 0 { bold(g.style) } else { g.style };
                    glyphs.extend(part.iter().map(|g| Glyph { style: style(g), ..g.clone() }));
                    glyphs.extend(drawn(&" ".repeat(spare - left), Style::new()));
                }
                self.row(glyphs, source.clone());
            }
            if i == 0 {
                let line: Vec<String> = widths.iter().map(|w| "─".repeat(*w)).collect();
                // It goes with the header when lines are chosen.
                self.row(drawn(&line.join("─┼─"), rule), source);
            }
        }
    }

    /// Each row of the table as a few lines, with the titles of the columns in front.
    fn narrow_table(&mut self, table: Table) {
        let mut rows = table.rows.into_iter();
        let Some((titles, _)) = rows.next() else { return };
        for (i, (cells, source)) in rows.enumerate() {
            let source = source.start..source.start + self.text[source].trim_end().len();
            if i > 0 {
                let end = self.rows.last().map_or(source.start, |r| r.source.end);
                self.row(Vec::new(), end..end);
            }
            for (title, cell) in titles.iter().zip(&cells) {
                let mut line = title.clone();
                line.iter_mut().for_each(|g| g.style = bold(g.style));
                let gap = if title.is_empty() { "" } else { ": " };
                // The title belongs to another row of the text.
                line.iter_mut().for_each(|g| g.source = None);
                line.extend(drawn(gap, dim()));
                line.extend(cell.iter().cloned());
                for part in wrap(&line, self.room()) {
                    self.row(part.to_vec(), source.clone());
                }
            }
        }
    }
}

/// Breaks a line where the rest of dogwatch would.
fn wrap(line: &[Glyph], width: usize) -> Vec<&[Glyph]> {
    let text: String = line.iter().map(|g| g.c).collect();
    let options = textwrap::Options::new(width).wrap_algorithm(textwrap::WrapAlgorithm::FirstFit);
    let (mut byte, mut at) = (0, 0);
    let parts = textwrap::wrap(&text, options).into_iter().map(|part| {
        // Only spaces are left out between the parts.
        let skipped = text[byte..].find(part.as_ref()).unwrap_or(0);
        at += text[byte..byte + skipped].chars().count();
        byte += skipped + part.len();
        let first = at;
        at += part.chars().count();
        &line[first..at]
    });
    parts.collect()
}

fn width_of(glyphs: &[Glyph]) -> usize {
    glyphs.iter().map(|g| g.c.width().unwrap_or(0)).sum()
}

fn span_of(glyphs: &[Glyph]) -> Option<Range<usize>> {
    Some(glyphs.first()?.with_signs.start..glyphs.last()?.with_signs.end)
}

/// Text that is not in the message.
fn drawn(text: &str, style: Style) -> Vec<Glyph> {
    text.chars().map(|c| Glyph { c, style, source: None, with_signs: 0..0 }).collect()
}

fn cells(glyphs: &[Glyph]) -> Vec<Cell> {
    let text: String = glyphs.iter().map(|g| g.c).collect();
    let (mut at, mut column) = (0, 0);
    let mut out = Vec::new();
    for c in text.graphemes(true) {
        let parts = &glyphs[at..at + c.chars().count()];
        let columns = column..column + c.width();
        (at, column) = (at + parts.len(), columns.end);
        let sources = || parts.iter().filter_map(|g| g.source.as_ref());
        if let (Some(first), Some(last)) = (sources().next(), sources().next_back()) {
            out.push(Cell { source: first.start..last.end, columns });
        }
    }
    out
}

/// A part of the text to copy. Leaves out signs such as `**` when the ones they belong to are
/// not in it. From inside a code block, the code comes without the indentation of the block.
pub fn part(text: &str, part: Range<usize>) -> String {
    let mut signs: Vec<(Range<usize>, Range<usize>)> = Vec::new();
    // The tags that are open, and what is in them so far.
    let mut open: Vec<(bool, Option<Range<usize>>)> = Vec::new();
    let mut code: Vec<Range<usize>> = Vec::new();
    for (event, source) in Parser::new_ext(text, options()).into_offset_iter() {
        let inside = match &event {
            Event::Start(tag) => {
                code.clear();
                // See `start` for a single tilde.
                let about = *tag == Tag::Strikethrough && !text[source].starts_with("~~");
                open.push((has_signs(tag) && !about, None));
                continue;
            }
            Event::End(TagEnd::CodeBlock) => {
                let (fenced, _) = open.pop().unwrap_or_default();
                let all = code.first().map_or(0, |c| c.start)..code.last().map_or(0, |c| c.end);
                if all.start <= part.start && part.end <= all.end {
                    let lines = code.iter().map(|c| c.start.max(part.start)..c.end.min(part.end));
                    return lines.filter(|c| c.start < c.end).map(|c| &text[c]).collect();
                }
                // The line break at the end goes with the fence.
                let end = all.start + text[all.clone()].trim_end_matches('\n').len();
                (fenced && !code.is_empty()).then_some(all.start..end)
            }
            Event::End(_) => match open.pop() {
                Some((true, inside)) => inside,
                _ => None,
            },
            Event::Code(code) => text[source.clone()].find(&**code).map(|at| {
                let start = source.start + at;
                start..start + code.len()
            }),
            Event::Text(_) => {
                code.push(source.clone());
                None
            }
            _ => None,
        };
        if let Some(inside) = inside {
            signs.push((source.start..inside.start, inside.end..source.end));
        }
        if let Some((_, inside)) = open.last_mut() {
            let start = inside.as_ref().map_or(source.start, |i| i.start);
            *inside = Some(start..source.end);
        }
    }
    let has = |sign: &Range<usize>| part.start <= sign.start && sign.end <= part.end;
    let mut alone: Vec<Range<usize>> = signs
        .into_iter()
        .filter(|(before, after)| !(has(before) && has(after)))
        .flat_map(|(before, after)| [before, after])
        .map(|sign| sign.start.max(part.start)..sign.end.min(part.end))
        .filter(|sign| !sign.is_empty())
        .collect();
    alone.sort_by_key(|sign| sign.start);
    let mut out = String::new();
    let mut at = part.start;
    for sign in alone {
        out.push_str(text.get(at..sign.start).unwrap_or_default());
        at = at.max(sign.end);
    }
    out + &text[at..part.end]
}

fn has_signs(tag: &Tag) -> bool {
    use Tag::{CodeBlock, Emphasis, Image, Link, Strikethrough, Strong};
    matches!(
        tag,
        Strong | Emphasis | Strikethrough | Link { .. } | Image { .. } | CodeBlock(CodeBlockKind::Fenced(_))
    )
}

fn options() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS
}

fn styled(glyphs: &[Glyph]) -> Vec<Span<'static>> {
    glyphs
        .chunk_by(|a, b| a.style == b.style)
        .map(|g| Span::styled(g.iter().map(|g| g.c).collect::<String>(), g[0].style))
        .collect()
}

#[cfg(test)]
#[path = "markdown_tests.rs"]
mod tests;
