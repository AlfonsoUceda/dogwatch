//! Tokens used, by session and by project: what the usage screen shows and its keys.

use crate::agents::Agent;
use crate::index::{Index, Session, Stamp};
use crate::transcript::{self, Tokens};
use anyhow::Result;
use chrono::{Days, NaiveDate};
use ratatui::crossterm::event::KeyCode;
use std::collections::{BTreeMap, HashMap};

/// Tokens of one session on one day with one model.
#[derive(Debug, Clone)]
pub struct Used {
    pub session: i64,
    pub day: NaiveDate,
    pub model: String,
    pub subagent: bool,
    pub tokens: Tokens,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Period {
    Today,
    Week,
    #[default]
    Month,
    All,
}

impl Period {
    const ORDER: [Period; 4] = [Period::Today, Period::Week, Period::Month, Period::All];

    pub fn label(self) -> &'static str {
        match self {
            Period::Today => "today",
            Period::Week => "last 7 days",
            Period::Month => "last 30 days",
            Period::All => "all history",
        }
    }

    pub fn first_day(self, today: NaiveDate) -> Option<NaiveDate> {
        let back = match self {
            Period::Today => 0,
            Period::Week => 6,
            Period::Month => 29,
            Period::All => return None,
        };
        today.checked_sub_days(Days::new(back))
    }

    fn step(self, by: usize) -> Period {
        let at = Period::ORDER.iter().position(|p| *p == self).unwrap_or(0);
        Period::ORDER[(at + by) % 4]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum Key {
    /// Everything in the list together.
    #[default]
    All,
    Session(i64),
    /// The directory of the project.
    Project(String),
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub key: Key,
    pub name: String,
    pub cwd: String,
    pub sessions: usize,
    pub tokens: i64,
}

/// What the right pane says about the selected entry.
#[derive(Debug, Default)]
pub struct Summary {
    pub tokens: Tokens,
    pub subagents: i64,
    /// Most used first.
    pub models: Vec<(String, i64)>,
    pub days: BTreeMap<NaiveDate, i64>,
}

#[derive(Default)]
pub struct Screen {
    used: Vec<Used>,
    /// The state of the index that these are from.
    read: Option<Stamp>,
    sessions: HashMap<i64, Session>,
    pub by_project: bool,
    /// Only the sessions of this directory.
    pub project: Option<String>,
    pub period: Period,
    pub selected: Key,
    pub offset: usize,
}

impl Screen {
    pub fn load(&mut self, index: &Index, agents: &[Agent]) -> Result<()> {
        // Asked before reading, so that what comes in between is read next time.
        let stamp = index.stamp()?;
        if self.read != Some(stamp) {
            self.used = index.usage()?;
            self.read = Some(stamp);
        }
        self.sessions = index.sessions()?.into_iter().map(|s| (s.row, s)).collect();
        // Call a live session what the list of agents calls it.
        let names: HashMap<&str, &str> =
            agents.iter().filter_map(|a| Some((a.session_id.as_deref()?, a.name.as_deref()?))).collect();
        for s in self.sessions.values_mut() {
            if let Some(name) = names.get(s.id.as_str()) {
                s.title = name.to_string();
            }
        }
        Ok(())
    }

    fn cwd(&self, session: i64) -> &str {
        self.sessions.get(&session).map_or("", |s| &s.cwd)
    }

    fn project_of(&self, session: i64) -> &str {
        transcript::without_worktree(self.cwd(session))
    }

    fn in_view(&self, today: NaiveDate) -> impl Iterator<Item = &Used> {
        let from = self.period.first_day(today);
        self.used.iter().filter(move |u| {
            from.is_none_or(|from| u.day >= from)
                && self.project.as_ref().is_none_or(|p| p == self.project_of(u.session))
        })
    }

    /// The total, then each session or project, the ones that used most first.
    pub fn entries(&self, today: NaiveDate) -> Vec<Entry> {
        let mut by_session: HashMap<i64, i64> = HashMap::new();
        for u in self.in_view(today) {
            *by_session.entry(u.session).or_default() += u.tokens.total();
        }
        let all = Entry {
            key: Key::All,
            name: if self.project.is_some() { "All its sessions" } else { "All projects" }.into(),
            cwd: self.project.clone().unwrap_or_default(),
            sessions: by_session.len(),
            tokens: by_session.values().sum(),
        };
        let mut rest: Vec<Entry> = if self.by_project && self.project.is_none() {
            let mut projects: HashMap<&str, (usize, i64)> = HashMap::new();
            for (session, tokens) in &by_session {
                let p = projects.entry(self.project_of(*session)).or_default();
                *p = (p.0 + 1, p.1 + tokens);
            }
            let entry = |(cwd, (sessions, tokens)): (&str, (usize, i64))| Entry {
                key: Key::Project(cwd.into()),
                name: crate::ui::folder(cwd),
                cwd: cwd.into(),
                sessions,
                tokens,
            };
            projects.into_iter().map(entry).collect()
        } else {
            let entry = |(session, tokens): (i64, i64)| Entry {
                key: Key::Session(session),
                name: match self.sessions.get(&session).map(|s| s.title.replace('\n', " ")) {
                    Some(title) if !title.is_empty() => title,
                    _ => "(untitled)".into(),
                },
                cwd: self.cwd(session).into(),
                sessions: 1,
                tokens,
            };
            by_session.into_iter().map(entry).collect()
        };
        rest.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| (&a.name, &a.cwd).cmp(&(&b.name, &b.cwd))));
        rest.insert(0, all);
        rest
    }

    /// Where the selection is. It falls back to the total when its entry left the list.
    pub fn position(&self, entries: &[Entry]) -> usize {
        entries.iter().position(|e| e.key == self.selected).unwrap_or(0)
    }

    pub fn summary(&self, today: NaiveDate, key: &Key) -> Summary {
        let mut out = Summary::default();
        let mut models: HashMap<&str, i64> = HashMap::new();
        for u in self.in_view(today).filter(|u| match key {
            Key::All => true,
            Key::Session(row) => u.session == *row,
            Key::Project(cwd) => self.project_of(u.session) == cwd,
        }) {
            let total = u.tokens.total();
            out.tokens += u.tokens;
            out.subagents += if u.subagent { total } else { 0 };
            *models.entry(&u.model).or_default() += total;
            *out.days.entry(u.day).or_default() += total;
        }
        out.models = models.into_iter().map(|(m, n)| (model_name(m), n)).collect();
        out.models.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        out
    }

    /// Goes from a project to its sessions, or returns the session to open.
    pub fn enter(&mut self, today: NaiveDate) -> Option<String> {
        let entries = self.entries(today);
        match &entries[self.position(&entries)].key {
            Key::All => None,
            Key::Session(row) => self.sessions.get(row).map(|s| s.id.clone()),
            Key::Project(cwd) => {
                self.project = Some(cwd.clone());
                self.selected = Key::All;
                None
            }
        }
    }

    /// Goes from the sessions of a project back to the projects. Returns whether it did.
    pub fn back(&mut self) -> bool {
        match self.project.take() {
            Some(cwd) => {
                self.selected = Key::Project(cwd);
                true
            }
            None => false,
        }
    }

    pub fn key(&mut self, code: KeyCode, today: NaiveDate) {
        let entries = self.entries(today);
        let at = self.position(&entries);
        let to = match code {
            KeyCode::Up | KeyCode::Char('k') => at.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => at + 1,
            KeyCode::PageUp => at.saturating_sub(5),
            KeyCode::PageDown => at + 5,
            KeyCode::Home | KeyCode::Char('g') => 0,
            KeyCode::End | KeyCode::Char('G') => usize::MAX,
            KeyCode::Char('t') | KeyCode::Right => return self.period = self.period.step(1),
            KeyCode::Left => return self.period = self.period.step(3),
            KeyCode::Tab => {
                if !self.back() {
                    self.by_project = !self.by_project;
                    self.selected = Key::All;
                }
                return;
            }
            _ => return,
        };
        self.selected = entries[to.min(entries.len() - 1)].key.clone();
    }
}

/// 950, 12.3K, 4.1M: short enough to compare at a glance.
pub fn short(n: i64) -> String {
    let (value, unit) = match n {
        ..1_000 => return n.to_string(),
        1_000..999_500 => (n as f64 / 1e3, "K"),
        999_500..999_500_000 => (n as f64 / 1e6, "M"),
        _ => (n as f64 / 1e9, "B"),
    };
    if value < 99.95 { format!("{value:.1}{unit}") } else { format!("{value:.0}{unit}") }
}

pub fn percent(part: i64, whole: i64) -> String {
    match part as f64 * 100.0 / whole.max(1) as f64 {
        p if p > 0.0 && p < 1.0 => "<1%".into(),
        p => format!("{p:.0}%"),
    }
}

/// `claude-opus-5-6` as "Opus 5.6". Names of another shape stay as they are.
pub fn model_name(id: &str) -> String {
    let Some(rest) = id.strip_prefix("claude-") else {
        return if id.is_empty() { "unknown model".into() } else { id.into() };
    };
    let is_number = |p: &&str| p.chars().all(|c| c.is_ascii_digit());
    let (numbers, words): (Vec<&str>, Vec<&str>) = rest.split('-').partition(is_number);
    // A long number is the release date.
    let version: Vec<&str> = numbers.into_iter().filter(|n| n.len() < 6).collect();
    let words: Vec<String> = words
        .iter()
        .map(|w| w.chars().take(1).flat_map(char::to_uppercase).chain(w.chars().skip(1)).collect())
        .collect();
    format!("{} {}", words.join(" "), version.join(".")).trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_numbers_and_names() {
        let shown = [0, 999, 1_000, 99_949, 99_950, 999_499, 999_500, 12_345_678, 2_500_000_000].map(short);
        assert_eq!(shown, ["0", "999", "1.0K", "99.9K", "100K", "999K", "1.0M", "12.3M", "2.5B"]);
        assert_eq!([percent(1, 1000), percent(1, 3), percent(0, 0)], ["<1%", "33%", "0%"]);
        let names = ["claude-opus-5-6", "claude-haiku-4-5-20251001", "claude-3-5-sonnet-20241022", "other-1"];
        assert_eq!(names.map(model_name), ["Opus 5.6", "Haiku 4.5", "Sonnet 3.5", "other-1"]);
    }
}
