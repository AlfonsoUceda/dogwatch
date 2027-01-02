//! Draws the split view: agents or history on the left, the conversation on the right.

use crate::agents::Phase;
use crate::app::select::{Cell, Row, Selection, cells};
use crate::app::{App, Dialog, Group, Item, Tone, chosen};
use crate::index::{Message, terms};
use crate::markdown;
use crate::modes::Mode;
use crate::pulls::{Checks, Pull, Stage};
use crate::theme::theme;
use crate::transcript::{Role, without_worktree};
use crate::usage::model_name;
use crate::usage_ui;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use unicode_normalization::char::decompose_canonical;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[path = "ui_changes.rs"]
mod changes;
#[path = "ui_chat.rs"]
mod chat;
#[path = "ui_focus.rs"]
mod focus;
#[path = "ui_help.rs"]
mod help;
#[path = "ui_modes.rs"]
mod modes;
#[path = "ui_projects.rs"]
mod projects;
#[path = "ui_remove.rs"]
mod remove;
#[path = "ui_reply.rs"]
mod reply;
#[path = "ui_select.rs"]
mod select;
#[path = "ui_skills.rs"]
mod skills;
#[path = "ui_work.rs"]
mod work;

/// Below this width the two panes do not fit side by side, so one is shown at a time.
const NARROW: u16 = 64;
/// A project with this many agents shows their states as titles. In smaller ones the symbols
/// are enough, and titles would take as much room as the agents.
const STATE_TITLES: usize = 4;
/// Below this width, reading a diff takes the whole window.
const DIFF_ALONE: u16 = 140;
/// How long a spinner takes for each step, in milliseconds.
pub const SPIN: i64 = 100;
/// Width of the speaker column in the conversation.
pub const SPEAKER: usize = 7;
/// How many lines of a message in line show below the conversation.
const NEXT_LINES: usize = 5;

/// Layout kept between frames.
#[derive(Default)]
pub struct View {
    list_offset: usize,
    /// The entries of the list that are above and below the visible ones.
    hidden: [Hidden; 2],
    /// First conversation line shown, and how many fit.
    pub top: usize,
    pub page: usize,
    /// The version, the width, and whether the agent goes on by itself, which typing can change.
    /// The seconds are for how long everything has been going on.
    laid_out: Option<(u64, usize, bool, Option<i64>)>,
    conversation: Conversation,
    /// Whether the last of these lines has a spinner.
    waiting: bool,
    /// Whether a spinner is on screen, which needs drawing more often.
    pub spinning: bool,
    changes: changes::Layout,
}

/// The conversation as it was laid out last. Only the messages on screen have their lines here,
/// because those of a long conversation take a lot of memory.
#[derive(Default)]
struct Conversation {
    /// What the messages were laid out for: their version, the width, the words searched for and
    /// the match being looked at.
    made_from: Option<(u64, usize, String, Option<i64>)>,
    blocks: Vec<Placed>,
    /// How many lines the messages take.
    length: usize,
    /// How many of the lines at the end are below the one with the spinner.
    below_progress: usize,
    /// The lines below the messages, such as what the agent is waiting for.
    end: Vec<Line<'static>>,
    match_line: Option<usize>,
    /// The lines of the messages on screen.
    drawn: HashMap<i64, Vec<Line<'static>>>,
}

/// One message of the conversation.
struct Placed {
    message: i64,
    role: Role,
    /// Of the text, to notice another one with the same id.
    hash: u64,
    /// Its first line.
    start: usize,
}

/// Entries of the list that are out of sight: how many need you, and how many others.
#[derive(Default, Clone, Copy)]
struct Hidden {
    need_you: usize,
    others: usize,
}

pub fn plain() -> Style {
    Style::new().fg(theme().text)
}
pub fn dim() -> Style {
    Style::new().fg(theme().dim)
}
pub fn bold(style: Style) -> Style {
    style.add_modifier(Modifier::BOLD)
}

/// A dot that runs around in a circle. Goes by the clock, so keys do not make it faster.
fn spinner(app: &App) -> &'static str {
    use crate::progress::FRAMES;
    FRAMES[app.now.timestamp_millis().div_euclid(SPIN).rem_euclid(FRAMES.len() as i64) as usize]
}

pub fn draw(frame: &mut Frame, app: &mut App, view: &mut View) {
    view.spinning = false;
    view.hidden = Default::default();
    app.shown.area = Rect::ZERO;
    let area = frame.area();
    frame.render_widget(Block::new().style(plain().bg(theme().background)), area);
    if area.width < 30 || area.height < 8 {
        frame.render_widget("dogwatch needs a larger window", area);
        return;
    }
    let (w, h) = (area.width, area.height);
    let body = Rect::new(0, 2, w, h - 4);
    let rule = Style::new().fg(theme().rule);
    let line = "─".repeat(w as usize);
    if app.usage.is_some() {
        usage_ui::header(frame, app, Rect::new(1, 0, w - 2, 1));
    } else {
        header(frame, app, Rect::new(1, 0, w - 2, 1));
    }
    frame.render_widget(Line::styled(line.clone(), rule), Rect::new(0, 1, w, 1));
    frame.render_widget(Line::styled(line, rule), Rect::new(0, h - 2, w, 1));

    if w < NARROW || (w < DIFF_ALONE && app.reading && app.showing_changes()) {
        let conversation = Rect::new(1, body.y, w - 2, body.height);
        let help = matches!(app.dialog, Dialog::Help { .. });
        if app.usage.is_some() && !help && !app.reading {
            usage_ui::narrow(frame, app, conversation);
        } else if app.reading
            || app.asking
            || !matches!(
                app.dialog,
                Dialog::None | Dialog::Stop { .. } | Dialog::Remove(_) | Dialog::ConfirmMove { .. }
            )
        {
            right(frame, app, view, conversation);
        } else {
            list(frame, app, view, body);
            out_of_sight(frame, view, w);
        }
    } else {
        let left = match w {
            // Past sessions are told apart by their titles, so those get more room.
            100.. if app.history && app.usage.is_none() => (w * 2 / 5).clamp(40, 64),
            100.. => 40,
            _ => 33,
        };
        let pane = Rect::new(0, body.y, left, body.height);
        if app.usage.is_some() {
            usage_ui::list(frame, app, pane);
        } else {
            list(frame, app, view, pane);
        }
        right(frame, app, view, Rect::new(left + 2, body.y, w - left - 3, body.height));
        focus::draw(frame, app, left);
        out_of_sight(frame, view, left);
    }
    footer(frame, app, Rect::new(1, h - 1, w - 2, 1));
}

/// Says on the lines around the list what it has above and below, so that an agent that needs
/// you is never out of sight without a word.
fn out_of_sight(frame: &mut Frame, view: &View, width: u16) {
    let attention = bold(Style::new().fg(theme().attention));
    for (hidden, y, arrow) in [(view.hidden[0], 1, "↑"), (view.hidden[1], frame.area().height - 2, "↓")] {
        let mut parts = Vec::new();
        if hidden.need_you > 0 {
            let verb = if hidden.need_you == 1 { "needs" } else { "need" };
            parts.push(Span::styled(format!(" {arrow} {} {verb} you ", hidden.need_you), attention));
        }
        if hidden.others > 0 {
            let arrow = if parts.is_empty() { format!(" {arrow}") } else { "·".into() };
            parts.push(Span::styled(format!("{arrow} {} more ", hidden.others), dim()));
        }
        let line = Line::from(parts);
        let area = Rect::new(2, y, (line.width() as u16).min(width.saturating_sub(3)), 1);
        frame.render_widget(line, area);
    }
}

/// One row with text on both ends. The right end wins when they do not fit.
pub fn ends(left: Vec<Span<'static>>, right: Vec<Span<'static>>, width: usize) -> Line<'static> {
    let right_width: usize = right.iter().map(Span::width).sum();
    let mut spans = fit(left, width.saturating_sub(right_width + usize::from(right_width > 0)));
    let used: usize = spans.iter().map(Span::width).sum();
    spans.push(Span::raw(" ".repeat(width.saturating_sub(used + right_width))));
    spans.extend(right);
    Line::from(spans)
}

/// Cuts styled text to a width, ending it with an ellipsis when something is lost.
pub fn fit(spans: Vec<Span<'static>>, width: usize) -> Vec<Span<'static>> {
    if spans.iter().map(Span::width).sum::<usize>() <= width {
        return spans;
    }
    let mut out = Vec::new();
    let mut left = width.saturating_sub(1);
    for span in spans {
        if span.width() <= left {
            left -= span.width();
            out.push(span);
            continue;
        }
        let mut text = String::new();
        for c in span.content.chars() {
            let cw = c.width().unwrap_or(0);
            if cw > left {
                break;
            }
            left -= cw;
            text.push(c);
        }
        if width > 0 {
            text.push('…');
        }
        out.push(Span::styled(text, span.style));
        break;
    }
    out
}

/// The start of the top line on every screen, so that an agent that needs you is never missed.
pub fn name_and_waiting(app: &App) -> Vec<Span<'static>> {
    let mut out = vec![Span::styled("dogwatch", bold(plain()))];
    let waiting = app.count(Phase::NeedsInput);
    if waiting > 0 {
        let verb = if waiting == 1 { "needs" } else { "need" };
        let style = bold(Style::new().fg(theme().attention));
        out.push(Span::styled(format!("   {waiting} {verb} you"), style));
    }
    out
}

fn header(frame: &mut Frame, app: &App, area: Rect) {
    let mut left = name_and_waiting(app);
    let finished = |a: &&crate::agents::Agent| a.phase() == Phase::Working && app.left_running(a).is_some();
    let working = app.count(Phase::Working) - app.agents.iter().filter(finished).count();
    if working > 0 && app.search.is_none() && !app.asking {
        left.push(Span::styled(format!("   {working} working"), Style::new().fg(theme().working)));
    }
    let right = match &app.search {
        _ if app.asking => "ask your history".into(),
        Some(s) => match &s.project {
            Some(p) => format!("history · {}", folder(p)),
            None => "history · all projects".into(),
        },
        None if app.indexing => "reading history…".into(),
        None if app.history => format!("history · {}", sessions(app.past)),
        None if app.past == 1 => "1 past session".into(),
        None => format!("{} past sessions", app.past),
    };
    frame.render_widget(ends(left, vec![Span::styled(right, dim())], area.width as usize), area);
}

fn sessions(n: usize) -> String {
    format!("{n} session{}", if n == 1 { "" } else { "s" })
}

fn footer(frame: &mut Frame, app: &App, area: Rect) {
    let attention = bold(Style::new().fg(theme().attention));
    if let Dialog::Stop { name, .. } = &app.dialog {
        let question = vec![Span::styled(format!("Stop {name}?"), attention)];
        let keys = hints(&[("y", "stop"), ("any key", "keep it running")]);
        frame.render_widget(ends(question, keys, area.width as usize), area);
        return;
    }
    if let Dialog::Remove(of) = &app.dialog {
        let agent = app.agents.iter().find(|a| a.key() == of.key);
        let question = match agent.and_then(|a| app.left_running(a)) {
            Some([only]) => format!("Remove {}, and end {}?", of.name, only.what.replace('\n', " ")),
            Some(more) => format!("Remove {}, and end the {} commands it left?", of.name, more.len()),
            None => format!("Remove {} from the list?", of.name),
        };
        let question = vec![Span::styled(question, attention)];
        let keys = hints(&[("y", "remove"), ("any key", "keep it")]);
        frame.render_widget(ends(question, keys, area.width as usize), area);
        return;
    }
    if let Dialog::ConfirmMove { moving, to } = &app.dialog {
        let (to, copy) = (folder(&app.short_path(to)), if moving.copy { "copy it" } else { "move it" });
        let question = vec![Span::styled(format!("Interrupt it and {copy} to {to}?"), attention)];
        let keys = hints(&[("y", "yes"), ("any key", "no")]);
        frame.render_widget(ends(question, keys, area.width as usize), area);
        return;
    }
    if let Some(notice) = &app.notice {
        // Yellow is for what needs you.
        let (sign, style) = match notice.tone {
            Tone::Plain => ("", plain()),
            Tone::Done => ("✓ ", Style::new().fg(theme().done)),
            Tone::Failed => ("✕ ", Style::new().fg(theme().failed)),
            Tone::NeedsYou => ("! ", attention),
        };
        let line = fit(vec![Span::styled(format!("{sign}{}", notice.text), style)], area.width as usize);
        frame.render_widget(Line::from(line), area);
        return;
    }
    let keys = match (&app.dialog, &app.search) {
        (Dialog::NewAgent { picker: Some(_), .. } | Dialog::Move { .. }, _) => {
            let moves = matches!(app.dialog, Dialog::Move { .. });
            let mut keys = vec![("esc", if moves { "cancel" } else { "back" })];
            if !app.found_projects().is_empty() {
                keys.splice(0..0, [("enter", if moves { "move" } else { "pick" }), ("↑↓", "projects")]);
            }
            hints(&keys)
        }
        (Dialog::NewAgent { prompt, saved, .. }, _) => {
            let picking = !app.suggested().is_empty();
            let mut keys = vec![("enter", if picking { "pick" } else { "start" })];
            if picking {
                keys.push(("↑↓", "skills"));
            } else if !saved.is_empty() {
                keys.push(("↑↓", "saved"));
            }
            if chosen(saved, prompt).is_some() {
                keys.push(("ctrl+d", "forget"));
            } else if !picking && !prompt.trim().is_empty() {
                keys.push(("ctrl+s", "save"));
            }
            keys.extend([("tab", "project"), ("esc", "cancel")]);
            hints(&keys)
        }
        (Dialog::Reply(reply), _) if app.chatting() => chat::keys(reply, !app.suggested().is_empty()),
        (Dialog::Reply(reply), _) => reply::keys(reply),
        (Dialog::Discard { of, loss }, _) => {
            let mut keys = vec![("ctrl+x", "delete for good"), ("any other key", "keep it")];
            // The diff leaves out what git ignores.
            if app.can_look(of) && !(loss.files.is_empty() && loss.commits.is_empty()) {
                keys.insert(1, ("d", "see the changes"));
            }
            hints(&keys)
        }
        (Dialog::Comment { comment, before }, _) => {
            let removes = before.is_some() && comment.text.trim().is_empty();
            hints(&[("enter", if removes { "remove" } else { "keep" }), ("esc", "cancel")])
        }
        (Dialog::Mode { .. }, _) => hints(&[("enter", "switch"), ("↑↓", "mode"), ("esc", "cancel")]),
        (Dialog::Help { top: 0, below: 0 }, _) => hints(&[("any key", "close")]),
        (Dialog::Help { .. }, _) => hints(&[("↑↓", "scroll"), ("any other key", "close")]),
        (Dialog::Logs { .. }, _) => hints(&[("↑↓", "scroll"), ("g/G", "start, end"), ("esc", "back")]),
        _ if app.reading && !app.showing_changes() => {
            let mut keys = vec![("↑↓", "scroll"), ("←→", "message"), ("v", "lines")];
            match app.selection {
                Some(Selection::Lines { mark, .. }) => {
                    let mark = if mark.is_some() { "unmark" } else { "mark from here" };
                    return bar(
                        frame,
                        &[("↑↓", "line"), ("v", mark), ("y", "copy"), ("esc", "let go")],
                        area,
                    );
                }
                Some(Selection::Messages { mark: Some(_), .. }) => {
                    let chosen = app.chosen_count();
                    let count = format!("{chosen} message{}   ", if chosen == 1 { "" } else { "s" });
                    let mut line = vec![Span::styled(count, attention)];
                    line.extend(hints(&[
                        ("↑↓", "scroll to choose more"),
                        ("←→", "one by one"),
                        ("y", "copy"),
                        ("esc", "only one"),
                    ]));
                    frame.render_widget(Line::from(fit(line, area.width as usize)), area);
                    return;
                }
                Some(Selection::Messages { .. }) => {
                    keys = vec![
                        ("←→", "message"),
                        ("space", "choose more"),
                        ("y", "copy"),
                        ("v", "lines"),
                        ("esc", "back"),
                    ];
                }
                Some(Selection::Text { .. }) if app.pressed.is_some() => {
                    return bar(frame, &[("release", "the button to copy")], area);
                }
                Some(Selection::Text { .. }) => keys = vec![("y", "copy again"), ("esc", "let go")],
                None => {}
            }
            if app.subagent.is_some() {
                if app.selection.is_none() {
                    keys = vec![
                        ("s", "next subagent"),
                        ("esc", "back to Claude"),
                        ("↑↓", "scroll"),
                        ("t", if app.show_tools { "hide tools" } else { "show tools" }),
                        ("←→", "message"),
                        ("v", "lines"),
                    ];
                }
                return bar(frame, &keys, area);
            }
            keys.extend(app.can_reply().map(|what| ("r", what)));
            if app.has_subagents() && app.selection.is_none() {
                keys.push(("s", "subagents"));
            }
            keys.push(("c", "Claude Code"));
            if !matches!(app.selection, Some(Selection::Text { .. })) {
                keys.push(("t", if app.show_tools { "hide tools" } else { "show tools" }));
            }
            if app.can_switch() && app.selection.is_none() {
                keys.push(("shift+tab", "mode"));
            }
            if !app.query().is_empty() {
                keys.push(("ctrl+n/p", "match"));
            }
            if app.selection.is_none() {
                keys.extend([("esc", "back"), ("g/G", "start, end")]);
            }
            hints(&keys)
        }
        _ if app.asking && app.ask.running() => hints(&[("esc", "stop looking")]),
        _ if app.asking => {
            let mut keys = vec![("enter", "ask")];
            if app.ask.input.trim().is_empty() && !app.items.is_empty() {
                keys = vec![("enter", "read"), ("↑↓", "sources")];
            }
            if !app.ask.talk.is_empty() {
                keys.extend([("pgup/dn", "scroll"), ("ctrl+n", "new topic")]);
            }
            keys.push(("esc", "back"));
            hints(&keys)
        }
        _ if app.usage.is_some() => usage_ui::keys(app),
        (_, Some(s)) => hints(&[
            ("enter", "read"),
            ("ctrl+n/p", "next, previous match"),
            ("tab", if s.project.is_some() { "all projects" } else { "this project" }),
            ("esc", "clear"),
        ]),
        _ if app.reading && app.showing_changes() => changes::keys(app),
        _ if app.history => hints(&[
            ("enter", "read"),
            ("r", "continue"),
            ("←→", "day"),
            ("/", "search"),
            ("a", "ask"),
            ("?", "help"),
            ("esc", "agents"),
        ]),
        _ => {
            let mut keys = vec![
                ("enter", "read"),
                ("r", app.can_reply().unwrap_or_default()),
                ("d", "diff"),
                ("x", app.can_end().unwrap_or_default()),
                ("n", "new"),
                ("/", "search"),
                ("h", "history"),
                ("a", "ask"),
                ("u", "usage"),
            ];
            if app.current().is_some_and(|i| app.pulls.contains_key(&i.key)) {
                keys.insert(3, ("o", "browser"));
            }
            if app.has_subagents() {
                keys.insert(2, ("s", "subagents"));
            }
            if app.can_reply().is_none() {
                keys.remove(1);
            }
            keys.extend([
                ("l", "logs"),
                ("c", "Claude Code"),
                ("shift+tab", "mode"),
                ("tab", "pane"),
                ("?", "help"),
            ]);
            if !app.can_switch() {
                keys.retain(|(key, _)| *key != "shift+tab");
            }
            if app.can_end().is_none() {
                keys.retain(|(key, _)| *key != "x");
            }
            // The logs of an agent that failed can tell why.
            let failed = |i: &Item| i.agent.as_ref().is_some_and(|a| a.phase() == Phase::Failed);
            let failed = app.current().is_some_and(failed);
            if failed {
                keys.retain(|(key, _)| *key != "l");
                keys.insert(1, ("l", "logs"));
            }
            // At 80 columns not every key fits. The help lists these too.
            for spare in ["tab", "shift+tab", "c", "l", "u", "a", "n", "h"] {
                if (spare, failed) != ("l", true)
                    && hints(&keys).iter().map(Span::width).sum::<usize>() > area.width as usize
                {
                    keys.retain(|(key, _)| *key != spare);
                }
            }
            hints(&keys)
        }
    };
    frame.render_widget(Line::from(fit(keys, area.width as usize)), area);
}

fn bar(frame: &mut Frame, keys: &[(&'static str, &'static str)], area: Rect) {
    frame.render_widget(Line::from(fit(hints(keys), area.width as usize)), area);
}

pub fn hints(keys: &[(&'static str, &'static str)]) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    for (i, (key, what)) in keys.iter().enumerate() {
        if i > 0 {
            out.push(Span::raw("   "));
        }
        out.push(Span::styled(*key, bold(plain())));
        out.push(Span::styled(format!(" {what}"), dim()));
    }
    out
}

fn mark(item: &Item) -> (&'static str, Style) {
    let t = theme();
    let Some(agent) = &item.agent else { return (" ", plain()) };
    match (item.group, agent.phase()) {
        (Group::NeedsYou, _) => ("!", bold(Style::new().fg(t.attention))),
        (Group::Elsewhere, _) => ("◇", dim()),
        (_, Phase::Working) => ("●", Style::new().fg(t.working)),
        (_, Phase::Failed) => ("✕", Style::new().fg(t.failed)),
        (_, Phase::Done) => ("✓", Style::new().fg(t.done)),
        (_, Phase::Stopped) => ("-", dim()),
        _ => ("○", dim()),
    }
}

/// Short reason for the list, and a full sentence for the conversation.
fn waiting(item: &Item) -> (String, String) {
    let reason = item.agent.as_ref().and_then(|a| a.waiting_for.as_deref());
    match reason {
        Some("permission prompt") => ("permission".into(), "Waiting for permission".into()),
        Some("input needed") => ("question".into(), "Waiting for your answer".into()),
        Some("sandbox request") => ("sandbox".into(), "Waiting for sandbox access".into()),
        Some(other) => (other.into(), format!("Waiting: {other}")),
        None => ("waiting".into(), "Waiting for you".into()),
    }
}

/// Says below the history whether old sessions are kept, how much they take up, and where they
/// are. Returns the area that is left for the list.
fn archive_state(frame: &mut Frame, app: &App, area: Rect) -> Rect {
    /// Rows that the list keeps, whatever there is to say below it.
    const LIST: u16 = 10;
    let Some(archive) = app.archive.as_ref().filter(|_| app.history && app.search.is_none() && !app.asking)
    else {
        return area;
    };
    let mut state = format!("archive {}", if archive.on { "on" } else { "off" });
    if archive.on || archive.sessions > 0 {
        let size = archive.bytes as f64 / 1e6;
        state += &format!(" · {} · {size:.1} MB", sessions(archive.sessions));
    }
    let width = area.width.saturating_sub(2) as usize;
    let mut lines = vec![state];
    if let Some(root) = &archive.root {
        // Whole, over as many lines as it takes, because it is there to be used.
        let options = textwrap::Options::new(width)
            .word_separator(textwrap::WordSeparator::AsciiSpace)
            .word_splitter(textwrap::WordSplitter::NoHyphenation);
        let path = app.short_path(&root.to_string_lossy());
        lines.extend(textwrap::wrap(&path, options).into_iter().map(|l| l.into_owned()));
    }
    let room = area.height.saturating_sub(LIST + 1) as usize;
    if lines.len() > room {
        lines.truncate(1);
    }
    if lines.len() > room {
        return area;
    }
    let height = lines.len() as u16;
    let list = Rect { height: area.height - height - 1, ..area };
    let below = Rect { x: area.x + 1, y: area.bottom() - height, width: width as u16, height };
    let lines: Vec<Line> =
        lines.into_iter().map(|l| Line::from(fit(vec![Span::styled(l, dim())], width))).collect();
    frame.render_widget(Paragraph::new(lines), below);
    list
}

pub fn folder(path: &str) -> String {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path).to_string()
}

fn pull_style(pull: &Pull) -> Style {
    let t = theme();
    Style::new().fg(match (pull.stage, pull.checks) {
        (Stage::Merged, _) => t.merged,
        (Stage::Closed, _) | (_, Checks::None) => t.dim,
        (_, Checks::Running) => t.working,
        (_, Checks::Failed) => t.failed,
        (_, Checks::Passed) => t.done,
    })
}

fn state_title(group: Group) -> (&'static str, Style) {
    let t = theme();
    match group {
        Group::NeedsYou => ("NEEDS YOU", Style::new().fg(t.attention)),
        Group::Working => ("WORKING", Style::new().fg(t.working)),
        Group::Idle => ("IDLE", dim()),
        Group::Elsewhere => ("OPEN IN ANOTHER TERMINAL", dim()),
        Group::Finished => ("FINISHED", dim()),
        Group::History => ("HISTORY", dim()),
    }
}

/// Whether the project of an agent is large and mixed enough to title the states in it.
fn has_state_titles(app: &App, item: &Item) -> bool {
    let Some(project) = &item.project else { return false };
    let states = || app.items.iter().filter(|i| i.project.as_ref() == Some(project)).map(|i| i.group);
    states().count() >= STATE_TITLES && states().any(|group| group != item.group)
}

fn list(frame: &mut Frame, app: &App, view: &mut View, area: Rect) {
    let t = theme();
    let width = area.width as usize;
    let mut area = area;
    let mut rows: Vec<Line> = Vec::new();
    let mut chosen = 0..0;
    let indent = |line: Line<'static>| {
        let mut spans = vec![Span::raw(" ")];
        spans.extend(line.spans);
        Line::from(spans)
    };

    if app.asking {
        let title = if app.items.is_empty() { "" } else { " SOURCES" };
        rows.push(Line::styled(title, bold(dim())));
    } else if let Some(search) = &app.search {
        let field = vec![
            Span::styled(" / ", bold(Style::new().fg(t.working))),
            Span::styled(tail(&search.query, width - 5), bold(plain())),
            Span::styled(" ", Style::new().bg(t.text)),
        ];
        let top = Rect { height: 1, ..area };
        frame.render_widget(Paragraph::new(Line::from(field)).style(Style::new().bg(t.field)), top);
        let count = sessions(app.items.len());
        let line =
            ends(vec![Span::styled(count, dim())], vec![Span::styled("newest first", dim())], width - 2);
        frame.render_widget(indent(line), Rect { y: area.y + 1, height: 1, ..area });
        area.y += 3;
        area.height = area.height.saturating_sub(3);
    } else if let Some(error) = &app.agents_error {
        rows.push(Line::styled(" Can't list agents", bold(Style::new().fg(t.failed))));
        let wrapped = textwrap::wrap(error, width - 2);
        rows.extend(wrapped.into_iter().take(4).map(|l| Line::styled(format!(" {l}"), dim())));
    }

    area = archive_state(frame, app, area);

    // Where each entry starts, and the rows that say what an agent is doing.
    let mut starts = Vec::new();
    let mut steps = Vec::new();
    let mut section = None;
    let mut state = None;
    for (i, item) in app.items.iter().enumerate() {
        let start = rows.len();
        let day = item.session.as_ref().filter(|_| app.history).map(|s| app.day(s.updated_at));
        let state_here = (item.project.is_none() && day.is_none()).then_some(item.group);
        let here = Some((state_here, item.project.as_ref(), day.clone()));
        if app.search.is_none() && !app.asking && section != here {
            let first = section.is_none();
            section = here;
            let (title, style) = match (&item.project, &day) {
                (Some(project), _) => (project.as_str(), plain()),
                (_, Some(day)) => (day.as_str(), dim()),
                _ => state_title(item.group),
            };
            let hint = match item.group {
                _ if !first || app.history => "",
                _ if app.by_project => "p by state",
                _ => "p by project",
            };
            // The title matters more than the hint.
            let hint = if title.width() + hint.width() + 3 > width { "" } else { hint };
            let title = Span::styled(title.to_string(), bold(style));
            rows.push(indent(ends(vec![title], vec![Span::styled(hint, dim())], width - 2)));
            state = None;
        }
        if app.search.is_none() && !app.asking && state != Some(item.group) && has_state_titles(app, item) {
            state = Some(item.group);
            let (title, style) = state_title(item.group);
            rows.push(Line::from(vec![Span::raw("  "), Span::styled(title.to_lowercase(), style)]));
        }

        starts.push(rows.len());
        let selected = i == app.selected;
        let faint = if selected { Style::new().fg(t.selected_dim) } else { dim() };
        let number = (i + 1).to_string();
        let (symbol, symbol_style) = if app.asking { (number.as_str(), dim()) } else { mark(item) };
        let bar_color = match (focus::on_right(app), item.group) {
            (true, _) => t.dim,
            (_, Group::NeedsYou) => t.attention,
            _ => t.working,
        };
        let bar = if selected { Span::styled("▌", Style::new().fg(bar_color)) } else { Span::raw(" ") };
        let name = if selected { bold(plain()) } else { plain() };
        let inner = width.saturating_sub(5);
        // The history has its dates in the titles, which leaves room for the project.
        let side = match app.history && app.search.is_none() && !app.asking {
            true if width < 40 => String::new(),
            true => fit_text(&folder(without_worktree(&item.cwd)), inner * 2 / 5),
            false => item.time.clone(),
        };
        let mut first =
            vec![bar.clone(), Span::raw(" "), Span::styled(symbol.to_string(), symbol_style), Span::raw(" ")];
        first.extend(
            ends(
                highlight(&item.name.replace('\n', " "), app.query(), name),
                vec![Span::styled(side, faint)],
                inner,
            )
            .spans,
        );
        first.push(Span::raw(" "));
        let mut lines = vec![Line::from(first)];

        let detail = if app.search.is_some() || app.asking {
            let hits = match item.hits {
                0 => String::new(),
                1 => "1 hit".into(),
                n => format!("{n} hits"),
            };
            Some((folder(without_worktree(&item.cwd)), hits))
        } else if item.group == Group::NeedsYou {
            let reason = waiting(item).0;
            let place = item.project.is_none().then(|| format!(" · {}", folder(without_worktree(&item.cwd))));
            Some((reason + &place.unwrap_or_default(), String::new()))
        } else {
            None
        };
        if let (None, Some(step)) = (&detail, &item.step) {
            let mut second = vec![bar.clone(), Span::raw("   ")];
            let since = step.since.map(|at| format!("  {}", app.since(at))).unwrap_or_default();
            let what = fit_text(&step.what.replace('\n', " "), inner.saturating_sub(since.width()));
            second.extend(ends(vec![Span::styled(what + &since, faint)], vec![], inner).spans);
            second.push(Span::raw(" "));
            steps.push(rows.len() + lines.len());
            lines.push(Line::from(second));
        }
        if let Some((left, right)) = detail {
            let mut second = vec![bar.clone(), Span::raw("   ")];
            let left = vec![Span::styled(left, faint)];
            second.extend(ends(left, vec![Span::styled(right, faint)], inner).spans);
            second.push(Span::raw(" "));
            lines.push(Line::from(second));
        }
        let live = app.search.is_none() && !app.asking;
        if let Some(text) = app.in_line(&item.key).filter(|_| live) {
            let mut row = vec![bar.clone(), Span::raw("   ")];
            let next = Span::styled("next: ", Style::new().fg(t.working));
            row.extend(ends(vec![next, Span::styled(text.replace('\n', " "), faint)], vec![], inner).spans);
            row.push(Span::raw(" "));
            steps.push(rows.len() + lines.len());
            lines.push(Line::from(row));
        }
        if let Some(pull) = app.pulls.get(&item.key).filter(|_| live) {
            let mut row = vec![bar, Span::raw("   ")];
            row.extend(ends(vec![Span::styled(pull.label(), pull_style(pull))], vec![], inner).spans);
            row.push(Span::raw(" "));
            lines.push(Line::from(row));
        }
        if selected {
            lines = lines.into_iter().map(|l| l.style(Style::new().bg(t.selected))).collect();
        }
        rows.extend(lines);
        if selected {
            // Keep the group title in view along with the first entry of the group.
            chosen = start..rows.len();
        }
        if app.search.is_some() || app.asking {
            rows.push(Line::default());
        }
    }

    if app.items.is_empty() {
        let text: &[&str] = match &app.search {
            _ if app.asking => &["The sessions behind an answer", "show up here."],
            Some(_) if app.indexing => &["Still reading your history…"],
            Some(_) => &["Nothing found.", "Try fewer words, or the start", "of a word."],
            None if app.history && app.indexing => &["Reading your history…"],
            None if app.history => &["No past sessions yet."],
            None if !app.listed => &["Looking for agents…"],
            None if app.agents_error.is_some() => &[],
            None if app.older > 0 => &["No agents from the last day.", "", "Press n to start one."],
            None => &["No agents yet.", "", "Press n to start one, or h", "to see your past sessions."],
        };
        rows.extend(text.iter().map(|l| Line::styled(format!(" {l}"), dim())));
    }

    if app.older > 0 && !app.history && app.search.is_none() && !app.asking {
        let what = if app.show_older { "hide" } else { "show" };
        rows.push(Line::default());
        rows.push(Line::from(vec![
            Span::styled(" f", bold(plain())),
            Span::styled(format!(" {what} {} older finished", app.older), dim()),
        ]));
        // No key goes further down than the last agent.
        if app.selected + 1 >= app.items.len() {
            chosen.end = rows.len();
        }
    }

    let height = area.height as usize;
    if rows.len() > height {
        // To see more agents is worth more than what each is doing.
        for at in steps.into_iter().rev() {
            rows.remove(at);
            let up = |row: &mut usize| *row -= usize::from(*row > at);
            starts.iter_mut().for_each(up);
            up(&mut chosen.start);
            up(&mut chosen.end);
        }
    }
    let last = rows.len().saturating_sub(height);
    view.list_offset = view.list_offset.min(last);
    if chosen.end > view.list_offset + height {
        view.list_offset = chosen.end - height;
    }
    if chosen.start < view.list_offset {
        view.list_offset = chosen.start;
    }
    for (item, start) in app.items.iter().zip(starts) {
        let side = match start {
            _ if start < view.list_offset => &mut view.hidden[0],
            _ if start >= view.list_offset + height => &mut view.hidden[1],
            _ => continue,
        };
        match item.group {
            Group::NeedsYou => side.need_you += 1,
            _ => side.others += 1,
        }
    }
    let shown: Vec<Line> = rows.into_iter().skip(view.list_offset).take(height).collect();
    frame.render_widget(Paragraph::new(shown), area);
}

/// The end of a text being typed, so that the cursor stays in view.
fn tail(text: &str, width: usize) -> String {
    let mut used = 0;
    let kept: Vec<char> = text
        .chars()
        .rev()
        .take_while(|c| {
            used += c.width().unwrap_or(0);
            used <= width
        })
        .collect();
    kept.into_iter().rev().collect()
}

fn right(frame: &mut Frame, app: &mut App, view: &mut View, area: Rect) {
    if app.chatting() {
        return chat::draw(frame, app, view, area);
    }
    match &mut app.dialog {
        Dialog::Help { top, below } => return help::draw(frame, top, below, area),
        dialog @ Dialog::Discard { .. } => return remove::draw(frame, dialog, area),
        dialog @ Dialog::Mode { .. } => return modes::draw(frame, dialog, area),
        Dialog::Reply(reply) => return reply::draw(frame, reply, area),
        Dialog::NewAgent { picker: Some(_), .. } | Dialog::Move { .. } => {
            return projects::draw(frame, app, area);
        }
        Dialog::NewAgent { prompt, dir, saved, .. } => {
            let (prompt, dir, saved) = (prompt.clone(), dir.clone(), saved.clone());
            let below = new_agent(frame, &prompt, &app.short_path(&dir), &saved, area);
            return skills::draw(frame, app, below);
        }
        Dialog::Logs { name, text, top, .. } => return logs(frame, name, text.as_ref(), top, area),
        _ => {}
    }
    if app.asking && !app.reading {
        return questions(frame, app, view, area);
    }
    if app.showing_changes() {
        (view.top, view.page) = changes::draw(frame, app, &mut view.changes, area);
        return;
    }
    if app.usage.is_some() && !app.reading {
        return usage_ui::detail(frame, app, area);
    }
    conversation(frame, app, view, area);
}

fn conversation(frame: &mut Frame, app: &mut App, view: &mut View, area: Rect) {
    let Some(item) = app.current() else { return };
    let width = area.width as usize;

    let corner = if !app.preview.matches.is_empty() {
        let text = format!("match {} of {}", app.preview.current + 1, app.preview.matches.len());
        Span::styled(text, Style::new().fg(theme().attention))
    } else if app.preview.archived {
        Span::styled("from your archive", dim())
    } else {
        Span::styled(item.agent.as_ref().map(|a| a.kind.clone()).unwrap_or_default(), dim())
    };
    let mut title = vec![Span::styled(item.name.replace('\n', " "), bold(plain()))];
    let corner = if app.subagent.is_some() { Span::raw("") } else { corner };
    if let Some(opened) = &app.subagent {
        title.push(Span::styled(" › ", dim()));
        title.push(Span::styled(opened.of.task.replace('\n', " "), bold(plain())));
    }
    frame.render_widget(ends(title, vec![corner], width), Rect { height: 1, ..area });

    let mut facts = vec![app.short_path(&item.cwd)];
    // Claude Code says HEAD when the folder is on no branch.
    let branch = item.session.as_ref().map(|s| s.branch.clone());
    facts.extend(branch.filter(|b| !b.is_empty() && b != "HEAD"));
    if let Some(agent) = &item.agent {
        facts.push(format!("started {}", app.started(agent.started_at)));
    } else if let Some(s) = &item.session {
        facts.push(app.started(s.updated_at));
    }
    if let Some(opened) = &app.subagent {
        facts = work::facts(opened, app.now.timestamp_millis());
    }
    let facts = fit(vec![Span::styled(facts.join(" · "), dim())], width);
    frame.render_widget(Line::from(facts), Rect { y: area.y + 1, height: 1, ..area });

    let mut above = 2;
    let settings = settings(app);
    if !settings.is_empty() {
        let row = fit(settings, width);
        frame.render_widget(Line::from(row), Rect { y: area.y + above, height: 1, ..area });
        above += 1;
    }

    let goes_on = app.current().and_then(|i| i.agent.as_ref()).is_some_and(|a| app.goes_on(a));
    let counts = app.progress().is_some() || app.left_here().is_some();
    let second = counts.then(|| app.now.timestamp());
    let made_from = Some((app.preview_version, width, goes_on, second));
    if view.laid_out != made_from {
        let mut rows = std::mem::take(&mut app.shown.rows);
        view.conversation.lay_out(app, width, &mut rows);
        app.shown.rows = rows;
        app.shown.width = width;
        view.waiting = app.progress().is_some();
        view.laid_out = made_from;
    }
    if let Some(pull) =
        app.current().filter(|_| app.subagent.is_none()).and_then(|item| app.pulls.get(&item.key))
    {
        // The title comes first: the list already has the status when there is little room.
        let row = vec![
            Span::styled(format!("#{} ", pull.number), pull_style(pull)),
            Span::styled(pull.title.clone(), plain()),
            Span::styled(format!(" · {}", pull.status()), pull_style(pull)),
        ];
        let row = fit(row, width);
        frame.render_widget(Line::from(row), Rect { y: area.y + above, height: 1, ..area });
        above += 1;
    }
    above += 1;
    let area = Rect { y: area.y + above, height: area.height.saturating_sub(above), ..area };
    app.shown.area = area;
    view.page = area.height as usize;
    let last = app.shown.rows.len().saturating_sub(view.page);
    if std::mem::take(&mut app.jump)
        && !app.chatting()
        && let Some(line) = view.conversation.match_line
    {
        app.scroll = Some(line.saturating_sub(view.page / 3));
    }
    if let Some((message, line, down)) = app.anchor.take() {
        let rows = app.shown.rows_of(message);
        if !rows.is_empty() {
            app.scroll = Some((rows.start + line).saturating_sub(down));
        }
    }
    view.top = app.scroll.unwrap_or(last).min(last);
    if std::mem::take(&mut app.reveal)
        && let Some(lines) = select::wanted(app)
    {
        // The start matters most when not all of it fits.
        view.top = view.top.max(lines.end.saturating_sub(view.page)).min(lines.start);
        app.scroll = Some(view.top);
    }
    let choosing = app.selection.is_some() && app.held || app.pressed.is_some();
    if view.top == last && app.preview.matches.is_empty() && !choosing {
        // Back at the end, so follow the conversation again.
        app.scroll = None;
    }
    app.shown.top = view.top;
    let shown = view.conversation.lines(app, view.top, view.page);
    let end = shown.len();
    frame.render_widget(Paragraph::new(shown), area);
    let below = view.conversation.below_progress + 1;
    if view.waiting && view.top == last && end >= below {
        view.spinning = true;
        let place = Rect::new(area.x + SPEAKER as u16, area.y + (end - below) as u16, 1, 1);
        frame.render_widget(Span::styled(spinner(app), Style::new().fg(theme().working)), place);
    }
    select::draw(frame, app);
}

/// The model, effort and mode of a conversation, as far as Claude Code reported them.
fn settings(app: &App) -> Vec<Span<'static>> {
    let known = |text: &Option<String>| text.clone().filter(|t| !t.is_empty());
    let settings = &app.preview.settings;
    let mut facts = Vec::new();
    facts.extend(known(&settings.model).map(|m| Span::styled(model_name(&m), dim())));
    facts.extend(known(&settings.effort).map(|e| Span::styled(format!("{e} effort"), dim())));
    facts.extend(app.mode().map(|mode| {
        let color = if mode == Mode::Bypass { theme().failed } else { theme().text };
        Span::styled(mode.label(), Style::new().fg(color))
    }));
    let mut out = Vec::new();
    for fact in facts {
        if !out.is_empty() {
            out.push(Span::styled(" · ", dim()));
        }
        out.push(fact);
    }
    out
}

/// Whether two messages follow each other without an empty line.
fn close(one: Role, next: Role) -> bool {
    one == Role::Tool && next == Role::Tool
}

/// One line of a message, and what it shows of it.
pub struct Laid {
    line: Line<'static>,
    text: Range<usize>,
    pub cells: Vec<Cell>,
    cut: bool,
}

/// The wrapped lines of a message.
pub fn message(m: &Message, query: &str, width: usize) -> Vec<Laid> {
    let t = theme();
    let options = textwrap::Options::new(width.saturating_sub(SPEAKER).max(10))
        .wrap_algorithm(textwrap::WrapAlgorithm::FirstFit);
    let (speaker, speaker_style, style) = match m.role {
        Role::User => ("you", bold(Style::new().fg(t.working)), plain()),
        Role::Assistant => ("claude", bold(Style::new().fg(t.done)), plain()),
        Role::Tool => ("tool", bold(dim()), dim()),
    };
    let styled_row = |spans: Vec<Span<'static>>, first: bool| {
        let who = if first { speaker } else { "" };
        let mut all = vec![Span::styled(format!("{who:<SPEAKER$}"), speaker_style)];
        all.extend(highlight_spans(spans, query));
        Line::from(fit(all, width))
    };
    let row = |text: &str, first: bool| styled_row(vec![Span::styled(text.to_string(), style)], first);
    let tool = m.role == Role::Tool;
    if tool && query.is_empty() {
        // One line per tool call keeps the conversation readable.
        let text = m.text.replace('\n', " ");
        let cut = SPEAKER + text.width() > width;
        let cells = cells(&m.text, 0);
        return vec![Laid { line: row(&text, true), text: 0..m.text.len(), cells, cut }];
    }
    if m.role == Role::Assistant {
        let drawn = markdown::rows(&m.text, options.width, style).into_iter().enumerate();
        return drawn
            .map(|(i, row)| {
                let line = styled_row(row.spans, i == 0);
                Laid { line, text: row.source, cells: row.cells, cut: false }
            })
            .collect();
    }
    let lines = wrapped(&m.text, &options).into_iter().enumerate();
    lines
        .map(|(i, (text, source))| {
            let cells = cells(&text, source.start);
            Laid { line: row(&text, i == 0), text: source, cells, cut: false }
        })
        .collect()
}

impl Conversation {
    /// Lays out what changed. Fills `rows` with what each line shows of the messages.
    fn lay_out(&mut self, app: &App, width: usize, rows: &mut Vec<Option<Row>>) {
        let query = app.query();
        let current = app.preview.matches.get(app.preview.current).copied();
        let made_from = (app.messages_version, width, query.to_string(), current);
        rows.truncate(self.length);
        if self.made_from.as_ref() != Some(&made_from) {
            // Most of the time there are only new messages at the end.
            let same_look = self.made_from.as_ref().is_some_and(|m| m.1 == width && m.2.is_empty());
            let hashes: Vec<u64> = app.preview.messages.iter().map(|m| hash(&m.text)).collect();
            if !(same_look && query.is_empty() && self.keep(app, &hashes, rows)) {
                rows.clear();
                self.blocks.clear();
                self.drawn.clear();
                self.match_line = None;
            }
            for (m, hash) in app.preview.messages.iter().zip(hashes).skip(self.blocks.len()) {
                if self.blocks.last().is_some_and(|b| !close(b.role, m.role)) {
                    rows.push(None);
                }
                let start = rows.len();
                self.blocks.push(Placed { message: m.id, role: m.role, hash, start });
                let laid = message(m, query, width);
                if current == Some(m.id) {
                    // Point at the line that holds the match, not only at its message.
                    let marked =
                        |l: &Laid| l.line.spans.iter().any(|s| s.style.bg == Some(theme().attention));
                    self.match_line = Some(start + laid.iter().position(marked).unwrap_or(0));
                }
                let tool = m.role == Role::Tool;
                rows.extend(
                    laid.into_iter()
                        .enumerate()
                        .map(|(line, l)| Some(Row { message: m.id, line, text: l.text, tool, cut: l.cut })),
                );
            }
            self.length = rows.len();
            self.made_from = Some(made_from);
        }
        (self.end, self.below_progress) = match app.current() {
            Some(item) => end(app, item, width, self.blocks.last().map(|b| b.role)),
            None => Default::default(),
        };
        let next = app.next_here().map(|(m, why)| next(&m, &why, width)).unwrap_or_default();
        self.below_progress += next.len();
        self.end.extend(next);
        // These show nothing of a message that could be chosen.
        rows.resize(self.length + self.end.len(), None);
    }

    /// Keeps the lines of the messages that are still there, when these only lost some at the
    /// start and got others at the end. Returns whether that is so.
    fn keep(&mut self, app: &App, hashes: &[u64], rows: &mut Vec<Option<Row>>) -> bool {
        let messages = &app.preview.messages;
        let Some(first) = messages.first() else { return false };
        let Some(gone) = self.blocks.iter().position(|b| b.message == first.id) else { return false };
        let kept = &self.blocks[gone..];
        let same = |(b, (m, hash)): (&Placed, (&Message, &u64))| {
            b.message == m.id && b.role == m.role && b.hash == *hash
        };
        if kept.len() > messages.len() || !kept.iter().zip(messages.iter().zip(hashes)).all(same) {
            return false;
        }
        let lines = kept[0].start;
        rows.drain(..lines);
        self.blocks.drain(..gone);
        self.blocks.iter_mut().for_each(|b| b.start -= lines);
        true
    }

    /// The lines on screen.
    fn lines(&mut self, app: &App, top: usize, page: usize) -> Vec<Line<'static>> {
        let visible = top..(top + page).min(app.shown.rows.len());
        let shown = &app.shown.rows[visible.clone()];
        self.drawn.retain(|id, _| shown.iter().flatten().any(|row| row.message == *id));
        let lines = shown.iter().zip(visible).map(|(row, at)| {
            let Some(row) = row else {
                let end = at.checked_sub(self.length).and_then(|i| self.end.get(i));
                return end.cloned().unwrap_or_default();
            };
            let lines = self.drawn.entry(row.message).or_insert_with(|| {
                let m = app.preview.messages.iter().find(|m| m.id == row.message);
                let laid = m.map(|m| message(m, app.query(), app.shown.width)).unwrap_or_default();
                let mut lines: Vec<Line> = laid.into_iter().map(|l| l.line).collect();
                if app.subagent.is_some()
                    && let (Some(m), Some(name)) = (m, lines.first_mut().and_then(|l| l.spans.first_mut()))
                {
                    work::name_speaker(m.role, name);
                }
                lines
            });
            lines.get(row.line).cloned().unwrap_or_default()
        });
        lines.collect()
    }
}

fn hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// Your message that waits in line, with the reason.
fn next(m: &Message, why: &str, width: usize) -> Vec<Line<'static>> {
    let mut lines = vec![Line::default()];
    let all = message(m, "", width);
    // A long one leaves room for the conversation. `r` shows all of it.
    let cut = all.len() > NEXT_LINES;
    lines.extend(all.into_iter().take(NEXT_LINES).map(|l| l.line));
    let space = " ".repeat(SPEAKER);
    if cut {
        lines.push(Line::styled(format!("{space}…"), dim()));
    }
    let room = width.saturating_sub(SPEAKER).max(10);
    lines.extend(textwrap::wrap(why, room).iter().map(|l| Line::styled(format!("{space}{l}"), dim())));
    lines
}

/// What is below the messages, of which the last one is from `previous`. Also returns how many of
/// the lines come after the one with the spinner.
fn end(app: &App, item: &Item, width: usize, previous: Option<Role>) -> (Vec<Line<'static>>, usize) {
    let t = theme();
    let mut lines: Vec<Line> = Vec::new();
    // It has no place in the transcript yet, so it cannot be chosen.
    let unsaved = app.unsaved();
    if let Some(m) = &unsaved {
        if previous.is_some_and(|p| !close(p, m.role)) {
            lines.push(Line::default());
        }
        lines.extend(message(m, app.query(), width).into_iter().map(|l| l.line));
    }
    let empty = previous.is_none() && lines.is_empty();
    let progress = app.progress();
    let mut spinner = 0;
    if progress.is_some() || app.left_here().is_some() {
        if !empty {
            lines.push(Line::default());
        }
        spinner = lines.len();
        lines.extend(work::lines(app, progress, width));
    } else if empty && app.subagent.is_some() {
        let read = app.is_subagent_read();
        lines.push(Line::styled(if read { "No conversation to show yet." } else { "Reading it…" }, dim()));
    } else if empty {
        let what = match (&item.session, app.show_tools) {
            (Some(_), false) if app.chatting() => "Only tools so far, which are hidden.",
            (Some(_), false) => "Only tools so far. Press t to show them.",
            _ => "No conversation to show yet.",
        };
        lines.push(Line::styled(what, dim()));
    }

    // An answer that is on its way needs nothing more from you, and neither does one that goes out
    // in a moment.
    let goes_on = item.agent.as_ref().is_some_and(|a| app.goes_on(a));
    if (progress.is_none() || app.subagent.is_some()) && !goes_on && item.group == Group::NeedsYou {
        let away = item.agent.as_ref().is_some_and(|a| a.id.is_none());
        let here = item.agent.as_ref().is_some_and(crate::reply::can_answer);
        let what = match (here, away) {
            (true, _) if app.chat().is_some_and(|c| !c.is_message()) => ["Type your answer below.", ""],
            (true, _) if app.chatting() => ["Press esc, then r to answer it here.", ""],
            (true, _) => ["Press r to answer it here.", ""],
            (_, true) => ["It is open in another terminal.", "Go there to answer."],
            _ if app.chatting() => {
                ["Only Claude Code can show what it asks.", "Press esc, then c to open it."]
            }
            _ => ["Only Claude Code can show what it asks.", "Press c to open it, and ctrl+z to return."],
        };
        // The hook does not carry other prompts, such as network access from the sandbox.
        let permission =
            item.agent.as_ref().is_some_and(|a| a.waiting_for.as_deref() == Some("permission prompt"));
        let offer = (!here && permission && app.offers_answers())
            .then_some("To answer agents like this here from now on, run: dogwatch answers on");
        let boxed = Style::new().bg(t.waiting).fg(t.waiting_text);
        lines.push(Line::default());
        lines.push(filled(&format!("! {}", waiting(item).1), width, bold(boxed.fg(t.attention))));
        lines.extend(what.iter().filter(|w| !w.is_empty()).map(|w| filled(w, width, boxed)));
        let offer = offer.map(|o| textwrap::wrap(o, width.saturating_sub(2).max(10))).unwrap_or_default();
        lines.extend(offer.iter().map(|o| filled(o, width, boxed)));
    }
    let failed = item.agent.as_ref().filter(|a| a.phase() == Phase::Failed);
    if let (None, Some(agent)) = (progress, failed) {
        let boxed = Style::new().bg(t.broken).fg(t.broken_text);
        lines.push(Line::default());
        lines.push(filled("✕ It failed", width, bold(boxed.fg(t.failed))));
        if agent.id.is_some() && !app.chatting() {
            lines.push(filled("Press l to read its logs.", width, boxed));
        }
        if crate::reply::can_write(agent) && !app.chatting() {
            lines.push(filled("Press r to tell it what to do.", width, boxed));
        }
    }
    let below = lines.len().saturating_sub(spinner + 1);
    (lines, below)
}

/// The lines of a message, each with the bytes of the message that it shows.
fn wrapped<'a>(text: &'a str, options: &textwrap::Options<'a>) -> Vec<(Cow<'a, str>, Range<usize>)> {
    let mut lines = Vec::new();
    let mut read = 0;
    for paragraph in text.split('\n') {
        for line in textwrap::wrap(paragraph, options) {
            // Wrapping only leaves out spaces, and the line break before this paragraph.
            let at = read + text[read..].find(&*line).unwrap_or(0);
            read = at + line.len();
            lines.push((line, at..read));
        }
    }
    lines
}

/// The questions and answers, with the field for the next question below them.
fn questions(frame: &mut Frame, app: &App, view: &mut View, area: Rect) {
    view.spinning = app.ask.running();
    let t = theme();
    let width = area.width as usize;
    let ask = &app.ask;

    // The block at the end is the cursor.
    let input = format!("{}█", ask.input);
    let typed = textwrap::wrap(&input, width.saturating_sub(4).max(10));
    let rows = typed.len().min(3).min(area.height as usize / 2);
    let field: Vec<Line> = typed[typed.len() - rows..]
        .iter()
        .enumerate()
        .map(|(i, text)| {
            let sign = if i == 0 { " ? " } else { "   " };
            Line::from(vec![
                Span::styled(sign, bold(Style::new().fg(t.working))),
                Span::raw(text.to_string()),
            ])
        })
        .collect();
    let bottom = Rect { y: area.y + area.height - rows as u16, height: rows as u16, ..area };
    frame.render_widget(Paragraph::new(field).style(plain().bg(t.field)), bottom);

    let mut lines: Vec<Line> = Vec::new();
    let mut latest = 0;
    let room = width.saturating_sub(SPEAKER).max(10);
    let mut add = |speaker: &str, color, rows: Vec<Vec<Span<'static>>>| {
        for (i, row) in rows.into_iter().enumerate() {
            let who = if i == 0 { speaker } else { "" };
            let mut spans = vec![Span::styled(format!("{who:<SPEAKER$}"), bold(Style::new().fg(color)))];
            spans.extend(row);
            lines.push(Line::from(fit(spans, width)));
        }
        lines.len()
    };
    let words = |text: &str, style: Style| {
        let parts = text.split('\n').flat_map(|paragraph| textwrap::wrap(paragraph, room));
        parts.map(|part| vec![Span::styled(part.into_owned(), style)]).collect::<Vec<_>>()
    };
    for e in &ask.talk {
        latest = add("", t.dim, words("", dim())) - 1;
        add("you", t.working, words(&e.question, plain()));
        add("", t.dim, words("", dim()));
        match &e.answer {
            None => {
                for step in e.steps.iter().rev().take(5).rev() {
                    add("", t.dim, words(&fit_text(step, room), dim()));
                }
                let now = if e.steps.is_empty() { "Starting…" } else { "Looking…" };
                let sign = Span::styled(spinner(app), Style::new().fg(t.working));
                add("claude", t.done, vec![vec![sign, Span::styled(format!(" {now}"), dim())]]);
            }
            Some(Ok(answer)) => {
                let rows = markdown::rows(&answer.text, room, plain());
                add("claude", t.done, rows.into_iter().map(|r| r.spans).collect());
            }
            Some(Err(why)) => {
                add("claude", t.failed, words(why, Style::new().fg(t.failed)));
            }
        }
    }
    if ask.talk.is_empty() {
        for (text, style) in [
            ("Ask about your past sessions", bold(plain())),
            ("", dim()),
            ("How did I fix that login bug?", plain()),
            ("What did I work on last week?", plain()),
            ("Why did we drop Redis?", plain()),
            ("", dim()),
            (
                "Claude Code searches your history and reads the parts it needs, on your own sign-in and usage.",
                dim(),
            ),
        ] {
            lines
                .extend(textwrap::wrap(text, width).into_iter().map(|l| Line::styled(l.into_owned(), style)));
        }
    } else {
        // Every question starts with an empty line, which the first one does not need.
        lines.remove(0);
        latest = latest.saturating_sub(1);
    }
    let room = Rect { height: area.height.saturating_sub(rows as u16 + 1), ..area };
    view.page = room.height as usize;
    let last = lines.len().saturating_sub(view.page);
    view.top = ask.scroll.unwrap_or(latest).min(last);
    let shown: Vec<Line> = lines.into_iter().skip(view.top).take(view.page).collect();
    frame.render_widget(Paragraph::new(shown), room);
}

fn fit_text(text: &str, width: usize) -> String {
    fit(vec![Span::raw(text.to_string())], width).iter().map(|s| s.content.as_ref()).collect()
}

/// Returns the area below the field.
fn new_agent(frame: &mut Frame, prompt: &str, dir: &str, saved: &[String], area: Rect) -> Rect {
    let width = area.width as usize;
    let mut lines = vec![
        Line::styled("New agent", bold(plain())),
        Line::from(fit(vec![Span::styled(format!("in {dir}"), dim())], width)),
        Line::default(),
    ];
    let field = Style::new().bg(theme().field);
    // The block at the end is the cursor.
    let text = format!("{prompt}█");
    let wrapped = textwrap::wrap(&text, width.saturating_sub(2).max(10));
    let height = area.height as usize;
    // Saved prompts keep some rows for themselves, below a field that is large enough for
    // most of them, so that the list stays in place while going through it.
    let (least, list) = if saved.is_empty() { (1, 0) } else { (3, saved.len().min(4) + 2) };
    let room = height.saturating_sub(6 + list).max(1);
    let typed = wrapped.iter().skip(wrapped.len().saturating_sub(room)).map(|l| l.as_ref());
    let blank = least.min(room).saturating_sub(wrapped.len());
    for line in typed.chain(std::iter::repeat_n("", blank)) {
        let pad = width.saturating_sub(line.width() + 1);
        lines.push(Line::styled(format!(" {line}{}", " ".repeat(pad)), field.patch(plain())));
    }
    let used = (lines.len() as u16).min(area.height);
    lines.push(Line::default());
    if saved.is_empty() {
        lines.push(Line::styled("It will run in the background.", dim()));
        lines.push(Line::styled("ctrl+s keeps a prompt to use it again.", dim()));
        lines.push(Line::styled("/ at the start lists your skills.", dim()));
    } else {
        lines.push(Line::styled("SAVED PROMPTS", bold(dim())));
        let chosen = chosen(saved, prompt);
        let rows = height.saturating_sub(lines.len()).max(1);
        let above = chosen.map_or(0, |i| (i + 1).saturating_sub(rows));
        for (i, text) in saved.iter().enumerate().skip(above).take(rows) {
            let (bar, style) = if chosen == Some(i) { ("▌ ", bold(plain())) } else { ("  ", plain()) };
            let bar = Span::styled(bar, Style::new().fg(theme().working));
            let line = ends(vec![bar, Span::styled(text.clone(), style)], vec![], width);
            let line = if chosen == Some(i) { line.style(Style::new().bg(theme().selected)) } else { line };
            lines.push(line);
        }
    }
    frame.render_widget(Paragraph::new(lines), area);
    Rect { y: area.y + used, height: area.height - used, ..area }
}

/// What an agent printed lately.
fn logs(frame: &mut Frame, name: &str, text: Option<&Result<String, String>>, top: &mut usize, area: Rect) {
    let width = area.width as usize;
    let title = fit(vec![Span::styled(format!("Logs of {name}"), bold(plain()))], width);
    frame.render_widget(Line::from(title), Rect { height: 1, ..area });
    let loaded = text.is_some();
    let (text, style) = match text {
        None => ("Reading the logs…", dim()),
        Some(Ok(text)) if text.is_empty() => ("It has not printed anything.", dim()),
        Some(Ok(text)) => (text.as_str(), plain()),
        Some(Err(why)) => (why.as_str(), Style::new().fg(theme().failed)),
    };
    let wrapped = text.split('\n').flat_map(|l| textwrap::wrap(l, width.max(10)));
    let lines: Vec<Line> = wrapped.map(|l| Line::styled(l.into_owned(), style)).collect();
    let area = Rect { y: area.y + 2, height: area.height.saturating_sub(2), ..area };
    let first = (*top).min(lines.len().saturating_sub(area.height as usize));
    if loaded {
        *top = first;
    }
    let shown: Vec<Line> = lines.into_iter().skip(first).take(area.height as usize).collect();
    frame.render_widget(Paragraph::new(shown), area);
}

/// A row with a background from one side to the other.
fn filled(text: &str, width: usize, style: Style) -> Line<'static> {
    let text = fit_text(&format!(" {text}"), width);
    let pad = " ".repeat(width.saturating_sub(text.width()));
    Line::styled(text + &pad, style)
}

/// Marks the words that the search matched: from the start of a word, ignoring case and accents.
fn highlight(text: &str, query: &str, style: Style) -> Vec<Span<'static>> {
    highlight_spans(vec![Span::styled(text.to_string(), style)], query)
}

/// Like `highlight`. A word can be partly bold, so this looks at the text of all spans together.
fn highlight_spans(spans: Vec<Span<'static>>, query: &str) -> Vec<Span<'static>> {
    let wanted: Vec<Vec<char>> = terms(query)
        .flat_map(|t| t.split(|c: char| !c.is_alphanumeric()))
        .filter(|t| !t.is_empty())
        .map(|t| t.chars().map(fold).collect())
        .collect();
    if wanted.is_empty() {
        return spans;
    }
    let hit = bold(Style::new().fg(theme().background).bg(theme().attention)).add_modifier(theme().marked);
    let mut chars: Vec<(char, Style)> =
        spans.iter().flat_map(|s| s.content.chars().map(|c| (c, s.style))).collect();
    let mut i = 0;
    while i < chars.len() {
        let word_start = chars[i].0.is_alphanumeric() && (i == 0 || !chars[i - 1].0.is_alphanumeric());
        let length = wanted
            .iter()
            .filter(|w| {
                word_start
                    && w.len() <= chars.len() - i
                    && w.iter().zip(&chars[i..]).all(|(a, (b, _))| *a == fold(*b))
            })
            .map(Vec::len)
            .max();
        chars[i..i + length.unwrap_or(0)].iter_mut().for_each(|(_, style)| *style = hit);
        i += length.unwrap_or(1);
    }
    let same = chars.chunk_by(|(_, a), (_, b)| a == b);
    same.map(|part| Span::styled(part.iter().map(|(c, _)| c).collect::<String>(), part[0].1)).collect()
}

/// Lower case without accents, the way the index compares words.
fn fold(c: char) -> char {
    let mut base = None;
    decompose_canonical(c, |d| {
        base.get_or_insert(d);
    });
    let base = base.unwrap_or(c);
    base.to_lowercase().next().unwrap_or(base)
}

#[cfg(test)]
#[path = "ui_tests.rs"]
mod tests;
