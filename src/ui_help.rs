//! Draws the help: the keys, grouped by what they are for.

use super::{bold, dim, plain};
use crate::theme::theme;
use crate::tool::Tool;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

/// Width of a column, with the space after it. From two of them on, the groups go side by side.
const COLUMN: u16 = 39;

const LOGS: &str = "its logs";
const ASK: &str = "ask your history";
const NEW: &str = "new; tab project, / skills";
const NEW_OF_TOOLS: &str = "new; shift+tab tool, / skills";

type Keys = (&'static str, &'static [(&'static str, &'static str)]);

const AGENTS: Keys = (
    "Agents",
    &[
        ("r", "answer, or write to it"),
        ("c", "open it, ctrl+z returns"),
        ("d", "what it changed, ←→ by file"),
        ("o", "its pull request"),
        ("l", LOGS),
        ("x", "stop it, or remove it after"),
        ("m", "move it to another project"),
        ("shift+tab", "its permission mode"),
        ("n", NEW_OF_TOOLS),
    ],
);
const CONVERSATION: Keys = (
    "In a conversation",
    &[("←→", "choose a message"), ("space", "choose several"), ("v", "choose lines"), ("y", "copy")],
);
const CHANGES: Keys =
    ("In its changes", &[("v", "choose lines"), ("enter", "comment on them"), ("s", "send your comments")]);
const FIND: Keys = (
    "Find",
    &[("/", "search everything"), ("h", "past sessions, ←→ by day"), ("a", ASK), ("u", "tokens used")],
);
const MOVE: Keys = (
    "Move around",
    &[
        ("↑↓  j k", "move or scroll"),
        ("g G", "start, end"),
        ("enter", "read it"),
        ("esc", "back"),
        ("tab", "other side"),
        ("p", "group by project or state"),
        ("f", "older finished agents"),
        ("q", "quit, agents keep running"),
    ],
);

/// `tools` are the installed ones, and the keys that need another one are left out.
pub fn draw(frame: &mut Frame, tools: &[Tool], top: &mut usize, below: &mut usize, area: Rect) {
    let wide = area.width >= 2 * COLUMN - 1;
    let columns: &[&[Keys]] = if wide {
        &[&[AGENTS, CONVERSATION], &[CHANGES, FIND, MOVE]]
    } else {
        &[&[AGENTS, CONVERSATION, CHANGES, FIND, MOVE]]
    };
    let mut columns: Vec<Vec<Line>> = columns.iter().map(|groups| column(groups, tools)).collect();
    // The signs are below the longest column.
    let keys = columns.iter().map(Vec::len).max().unwrap_or(0);
    columns[0].resize(keys, Line::default());
    columns[0].extend(signs());

    let height = area.height as usize;
    let last = columns[0].len().saturating_sub(height);
    *top = (*top).min(last);
    *below = last - *top;
    for (i, lines) in columns.into_iter().enumerate().rev() {
        let x = COLUMN * i as u16;
        let area = Rect { x: area.x + x, width: area.width - x, ..area };
        let shown: Vec<Line> = lines.into_iter().skip(*top).take(height).collect();
        frame.render_widget(Paragraph::new(shown), area);
    }
}

fn title(text: &'static str) -> Line<'static> {
    Line::styled(text, bold(Style::new().fg(theme().working)))
}

fn column(groups: &[Keys], tools: &[Tool]) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for (name, keys) in groups {
        lines.push(title(name));
        let claude = tools.contains(&Tool::Claude);
        let keys = keys.iter().filter(|(_, what)| claude || ![LOGS, ASK].contains(what));
        lines.extend(keys.map(|(key, what)| {
            let what = if *what == NEW_OF_TOOLS && tools.len() < 2 { &NEW } else { what };
            Line::from(vec![Span::styled(format!("{key:<10}"), bold(plain())), Span::styled(*what, dim())])
        }));
        lines.push(Line::default());
    }
    lines
}

fn signs() -> [Line<'static>; 4] {
    let t = theme();
    let row = |signs: &[(&'static str, ratatui::style::Color, &'static str)]| {
        let mut spans = Vec::new();
        for (sign, color, what) in signs {
            spans.push(Span::styled(*sign, Style::new().fg(*color)));
            spans.push(Span::styled(format!(" {what}   "), dim()));
        }
        Line::from(spans)
    };
    [
        title("Signs"),
        row(&[("!", t.attention, "needs you"), ("●", t.working, "working"), ("✓", t.done, "done")]),
        row(&[("✕", t.failed, "failed"), ("○", t.dim, "idle"), ("-", t.dim, "stopped")]),
        row(&[("◇", t.dim, "open in another terminal")]),
    ]
}
