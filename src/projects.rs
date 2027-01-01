//! The projects that an agent can start in or move to: those of past sessions, or any folder by its path.

use crate::app::edit;
use crate::ui::folder;
use ratatui::crossterm::event::KeyCode;
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct Project {
    pub path: String,
    /// The path as it is shown, with `~` for the home directory.
    pub short: String,
    /// When a session there was last active.
    pub used: Option<i64>,
}

impl Project {
    pub fn name(&self) -> String {
        Some(folder(&self.short)).filter(|name| !name.is_empty()).unwrap_or_else(|| self.short.clone())
    }

    /// The folder that it is in, to tell projects with the same name apart.
    pub fn parent(&self) -> &str {
        match self.short.trim_end_matches('/').rsplit_once('/') {
            Some(("", _)) => "/",
            Some((parent, _)) => parent,
            None => "",
        }
    }
}

/// The search for the project of an agent.
pub struct Picker {
    pub typed: String,
    /// Position among the projects that fit what is typed.
    pub at: usize,
    pub projects: Vec<Project>,
}

impl Picker {
    pub fn chosen<'a>(&self, found: &'a [Project]) -> Option<&'a Project> {
        found.get(self.at.min(found.len().saturating_sub(1)))
    }

    /// Goes through the projects that were found, or changes what is typed.
    pub fn key(&mut self, code: KeyCode, ctrl: bool, found: usize) {
        match code {
            KeyCode::Down => self.at = (self.at + 1).min(found.saturating_sub(1)),
            KeyCode::Up => self.at = self.at.saturating_sub(1),
            _ => {
                if edit(&mut self.typed, code, ctrl) {
                    self.at = 0;
                }
            }
        }
    }
}

/// The folder that was typed as a path, if it exists.
pub fn typed_folder(typed: &str, home: &str) -> Option<String> {
    let typed = typed.trim();
    let path = match typed.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{home}{rest}"),
        _ if typed.starts_with('/') => typed.to_string(),
        _ => return None,
    };
    // Claude Code goes by the real path too, so this finds the project if it is known.
    let real = Path::new(&path).canonicalize().ok().filter(|p| p.is_dir())?;
    real.to_str().map(str::to_string)
}

/// The projects with every typed word in their path, those with a better match in the name first.
pub fn matching<'a>(projects: &'a [Project], typed: &str) -> Vec<&'a Project> {
    let typed = typed.trim().to_lowercase();
    let words: Vec<&str> = typed.split_whitespace().collect();
    let within = |text: &str| words.iter().all(|w| text.contains(w));
    let rank = |p: &Project| {
        let name = p.name().to_lowercase();
        let path = if typed.starts_with('/') { &p.path } else { &p.short };
        match () {
            _ if name == typed => Some(0),
            _ if name.starts_with(&typed) => Some(1),
            _ if within(&name) => Some(2),
            _ if within(&path.to_lowercase()) => Some(3),
            _ => None,
        }
    };
    let mut found: Vec<(u8, &Project)> = projects.iter().filter_map(|p| Some((rank(p)?, p))).collect();
    // The sort is stable, so the order stays the same among equally good matches.
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, p)| p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(short: &str) -> Project {
        Project { path: short.replacen('~', "/home/me", 1), short: short.into(), used: None }
    }

    #[test]
    fn better_matches_come_first() {
        let all = ["~/shop/docs", "~/code/my-shop", "~/code/shop-api", "~/code/Shop", "~/infra"].map(project);
        let found = |typed| matching(&all, typed).iter().map(|p| p.short.as_str()).collect::<Vec<_>>();
        assert_eq!(found("shop"), ["~/code/Shop", "~/code/shop-api", "~/code/my-shop", "~/shop/docs"]);
        assert_eq!(found("api shop"), ["~/code/shop-api"]);
        assert_eq!(found("~/inf"), ["~/infra"]);
        assert_eq!(found("/home/me/inf"), ["~/infra"]);
        // The home directory is in every path, so it only counts when it is typed as a path.
        assert!(found("home").is_empty());
        assert_eq!(found(" ").len(), 5);
    }

    #[test]
    fn names_and_parents() {
        let parts = |short| (project(short).name(), project(short).parent().to_string());
        assert_eq!(parts("~/code/shop"), ("shop".into(), "~/code".into()));
        assert_eq!(parts("~"), ("~".into(), "".into()));
        assert_eq!(parts("/srv"), ("srv".into(), "/".into()));
        assert_eq!(parts("/"), ("/".into(), "".into()));
    }

    #[test]
    fn a_path_must_be_a_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap().to_str().unwrap().to_string();
        std::fs::create_dir_all(format!("{home}/my code/new")).unwrap();
        std::fs::write(format!("{home}/file"), "").unwrap();
        let new = Some(format!("{home}/my code/new"));
        for typed in ["~/my code/new", " ~/my code/new/ ", "~/my code/../my code/new"] {
            assert_eq!(typed_folder(typed, &home), new, "{typed}");
        }
        assert_eq!(typed_folder(&format!("{home}/my code/new"), "/else"), new);
        assert_eq!(typed_folder("~", &home), Some(home.clone()));
        for typed in ["", "new", "~/file", "~/missing", "~other"] {
            assert_eq!(typed_folder(typed, &home), None, "{typed}");
        }
    }
}
