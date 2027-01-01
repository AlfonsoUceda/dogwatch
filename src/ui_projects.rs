//! Draws the search for the project that an agent starts in or moves to.

use super::{bold, dim, ends, fit, plain, tail, theme};
use crate::app::{App, Dialog};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

pub fn draw(frame: &mut Frame, app: &App, area: Rect) {
    let (picker, title, note) = match &app.dialog {
        Dialog::NewAgent { picker: Some(picker), .. } => (picker, "Project of the new agent".into(), None),
        Dialog::Move { picker, name, moving } => {
            let note = if moving.copy {
                "It has a worktree of its own. A copy of it continues in the other project, and this \
                 one stays here, stopped and with its changes."
            } else {
                "Its conversation goes with it. Files that it changed stay where they are."
            };
            (picker, format!("Move {name} to"), Some(note))
        }
        _ => return,
    };
    let width = area.width as usize;
    let mut field = vec![Span::raw(format!(" {}█", tail(&picker.typed, width.saturating_sub(3))))];
    if picker.typed.is_empty() {
        field.push(Span::styled(" part of a name, or a path", dim()));
    }
    let field = ends(field, vec![], width).style(plain().bg(theme().field));
    let title = fit(vec![Span::styled(title, bold(plain()))], width);
    let mut lines = vec![Line::from(title), field, Line::default()];
    if let Some(note) = note {
        let wrapped = textwrap::wrap(note, width.max(10));
        lines.extend(wrapped.into_iter().map(|l| Line::styled(l.into_owned(), dim())));
        lines.push(Line::default());
    }

    let found = app.found_projects();
    let rows = (area.height as usize).saturating_sub(lines.len()).max(1);
    let selected = picker.at.min(found.len().saturating_sub(1));
    let names = found.iter().map(|p| Span::raw(p.name()).width()).max().unwrap_or(0).min(width / 2);
    for (i, project) in found.iter().enumerate().skip((selected + 1).saturating_sub(rows)).take(rows) {
        let chosen = i == selected;
        let (bar, style) = if chosen { ("▌ ", bold(plain())) } else { ("  ", plain()) };
        let faint = if chosen { Style::new().fg(theme().selected_dim) } else { dim() };
        let name = fit(vec![Span::styled(project.name(), style)], names);
        let gap = names.saturating_sub(name.iter().map(Span::width).sum()) + 2;
        let mut left = vec![Span::styled(bar, Style::new().fg(theme().working))];
        left.extend(name);
        left.push(Span::raw(" ".repeat(gap)));
        left.push(Span::styled(project.parent().to_string(), faint));
        let used = project.used.map(|at| Span::styled(app.date(at), faint));
        let line = ends(left, used.into_iter().collect(), width);
        lines.push(if chosen { line.style(Style::new().bg(theme().selected)) } else { line });
    }
    if found.is_empty() {
        let why = if picker.typed.trim_start().starts_with(['/', '~']) {
            "There is no folder with this path."
        } else {
            "No project found. For one that you have not used yet, type its path, such as ~/code/new."
        };
        let wrapped = textwrap::wrap(why, width.max(10));
        lines.extend(wrapped.into_iter().map(|l| Line::styled(l.into_owned(), dim())));
    }
    frame.render_widget(Paragraph::new(lines), area);
}
