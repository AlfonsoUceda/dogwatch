//! Draws the skills below the prompt of a new agent.

use super::{bold, chosen, dim, ends, fit, plain, theme};
use crate::app::{App, Dialog};
use crate::skills::{named, typing};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

/// Covers the saved prompts while the name of a skill is typed. After that, only the line
/// right below the field says what the skill does.
pub fn draw(frame: &mut Frame, app: &App, area: Rect) {
    let Dialog::NewAgent { prompt, saved, skill, .. } = &app.dialog else { return };
    if !prompt.starts_with('/') || area.height == 0 {
        return;
    }
    let width = area.width as usize;
    if typing(prompt).is_none() || chosen(saved, prompt).is_some() {
        if let Some(Ok(all)) = app.skills()
            && let Some(skill) = named(all, prompt)
        {
            let hint = Span::styled(format!(" {} ", skill.argument_hint), plain());
            let line = fit(vec![hint, Span::styled(skill.description.clone(), dim())], width);
            frame.render_widget(Line::from(line), Rect { height: 1, ..area });
        }
        return;
    }

    let found = app.suggested();
    let mut lines = vec![Line::default(), Line::styled("SKILLS", bold(dim()))];
    let rows = (area.height as usize).saturating_sub(lines.len()).max(1);
    let selected = (*skill).min(found.len().saturating_sub(1));
    let names = found.iter().map(|s| Line::raw(&s.name).width() + 1).max().unwrap_or(0).min(width / 2);
    for (i, skill) in found.iter().enumerate().skip((selected + 1).saturating_sub(rows)).take(rows) {
        let (bar, style) = if i == selected { ("▌ ", bold(plain())) } else { ("  ", plain()) };
        let name = fit(vec![Span::styled(format!("/{}", skill.name), style)], names);
        let gap = names.saturating_sub(name.iter().map(Span::width).sum()) + 2;
        let mut line = vec![Span::styled(bar, Style::new().fg(theme().working))];
        line.extend(name);
        line.push(Span::raw(" ".repeat(gap)));
        line.push(Span::styled(skill.description.clone(), dim()));
        let line = ends(line, vec![], width);
        lines.push(if i == selected { line.style(Style::new().bg(theme().selected)) } else { line });
    }
    if found.is_empty() {
        let why = match app.skills() {
            None => "Looking for skills…".into(),
            Some(Ok(_)) => "No skill has this in its name.".into(),
            Some(Err(e)) => format!("Can't list skills: {e}"),
        };
        lines.extend(
            textwrap::wrap(&why, width.max(10)).into_iter().map(|l| Line::styled(l.into_owned(), dim())),
        );
    }
    frame.render_widget(Clear, area);
    frame.render_widget(Paragraph::new(lines).style(Style::new().bg(theme().background)), area);
}
