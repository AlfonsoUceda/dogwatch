//! Draws the skills for a new agent and for a message to one.

use super::{bold, chosen, dim, ends, fit, plain, theme};
use crate::app::{App, Dialog};
use crate::skills::{Skill, named, typing};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

/// Covers the saved prompts while the name of a skill is typed. After that, only the line
/// right below the field says what the skill does.
pub fn draw(frame: &mut Frame, app: &App, area: Rect) {
    let Some((prompt, _)) = app.skill_field() else { return };
    if !prompt.starts_with('/') || area.height == 0 {
        return;
    }
    let width = area.width as usize;
    if !is_open(app) {
        frame.render_widget(Paragraph::new(lines(app, 1, width)), Rect { height: 1, ..area });
        return;
    }
    let mut all = vec![Line::default(), Line::styled("SKILLS", bold(dim()))];
    all.extend(lines(app, (area.height as usize).saturating_sub(all.len()).max(1), width));
    frame.render_widget(Clear, area);
    frame.render_widget(Paragraph::new(all).style(Style::new().bg(theme().background)), area);
}

/// Whether the name of a skill is being typed.
fn is_open(app: &App) -> bool {
    let typing = app.skill_field().is_some_and(|(text, _)| typing(text).is_some());
    typing
        && !matches!(&app.dialog, Dialog::NewAgent { prompt, saved, .. } if chosen(saved, prompt).is_some())
}

/// The skills that fit what is typed, or what the one that was picked does. In at most `rows` lines.
pub fn lines(app: &App, rows: usize, width: usize) -> Vec<Line<'static>> {
    let Some((text, skill)) = app.skill_field().filter(|(text, _)| text.starts_with('/')) else {
        return Vec::new();
    };
    if !is_open(app) {
        let Some(Ok(all)) = app.skills() else { return Vec::new() };
        let about = named(all, text).map(|skill| {
            let hint = Span::styled(format!(" {} ", skill.argument_hint), plain());
            Line::from(fit(vec![hint, Span::styled(skill.description.clone(), dim())], width))
        });
        return about.into_iter().collect();
    }

    let found = app.suggested();
    if found.is_empty() {
        let why = match app.skills() {
            None => "Looking for skills…".into(),
            Some(Ok(_)) => "No skill has this in its name.".into(),
            Some(Err(e)) => format!("Can't list skills: {e}"),
        };
        let why = textwrap::wrap(&why, width.max(10));
        return why.into_iter().take(rows).map(|l| Line::styled(l.into_owned(), dim())).collect();
    }
    let selected = skill.min(found.len() - 1);
    let names = found.iter().map(|s| Line::raw(&s.name).width() + 1).max().unwrap_or(0).min(width / 2);
    let shown = found.iter().enumerate().skip((selected + 1).saturating_sub(rows)).take(rows);
    let line = |(i, skill): (usize, &&Skill)| {
        let (bar, style) = if i == selected { ("▌ ", bold(plain())) } else { ("  ", plain()) };
        let name = fit(vec![Span::styled(format!("/{}", skill.name), style)], names);
        let gap = names.saturating_sub(name.iter().map(Span::width).sum()) + 2;
        let mut line = vec![Span::styled(bar, Style::new().fg(theme().working))];
        line.extend(name);
        line.push(Span::raw(" ".repeat(gap)));
        line.push(Span::styled(skill.description.clone(), dim()));
        let line = ends(line, vec![], width);
        if i == selected { line.style(Style::new().bg(theme().selected)) } else { line }
    };
    shown.map(line).collect()
}
