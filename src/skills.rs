//! The skills that a new agent can start with, as Claude Code itself lists them.

use crate::agents;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Asks for what Claude Code can do. It answers without calling the model.
const REQUEST: &str = r#"{"type":"control_request","request_id":"1","request":{"subtype":"initialize"}}"#;

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub argument_hint: String,
    pub builtin: bool,
    /// A short description, which only the skills among the built-in commands have.
    pub menu_description: Option<String>,
}

/// The skills for an agent in `project`: the user's and the project's, then the built-in ones.
///
/// Claude Code runs in `neutral`, a folder without a project, and only gets to know the
/// project's skills. Inside the project it would run commands from the project's settings, even
/// if the user never told Claude Code to trust that folder.
pub fn list(claude: &Path, neutral: &Path, project: &Path) -> Result<Vec<Skill>> {
    let folders = folders(project);
    let mut command = Command::new(claude);
    command.args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"]);
    command.args(["--no-session-persistence", "--strict-mcp-config"]);
    command.args(["--settings", r#"{"disableAllHooks":true}"#]).current_dir(neutral);
    for folder in &folders {
        command.arg("--add-dir").arg(folder);
    }
    let out = agents::run_with(&mut command, REQUEST, agents::LIST_TIMEOUT)
        .with_context(|| format!("could not run {}", claude.display()))?;
    let mut skills = parse(&out.stdout)?;
    skills.retain(|s| !is_off(&folders, s));
    Ok(without_clashes(skills, &folders))
}

/// Where Claude Code looks for the skills of a project: its folder, and those around it up to
/// the top of the repository.
fn folders(project: &Path) -> Vec<PathBuf> {
    let top = project.ancestors().position(|dir| dir.join(".git").exists());
    let around = project.ancestors().take(top.map_or(usize::MAX, |top| top + 1));
    around.filter(|dir| dir.join(".claude").is_dir()).map(Path::to_path_buf).collect()
}

fn parse(output: &[u8]) -> Result<Vec<Skill>> {
    let lines = output.split(|b| *b == b'\n').filter_map(|l| serde_json::from_slice::<Value>(l).ok());
    let answer = lines.into_iter().find(|l| l["type"] == "control_response");
    let Some(commands) = answer.as_ref().and_then(|a| a["response"]["response"]["commands"].as_array())
    else {
        bail!("this version of Claude Code does not list its skills");
    };
    let mut skills: Vec<Skill> =
        commands.iter().filter_map(|c| Skill::deserialize(c).ok()).filter(Skill::starts_an_agent).collect();
    for skill in &mut skills {
        let text = skill.menu_description.take().unwrap_or(std::mem::take(&mut skill.description));
        skill.description = one_line(&text);
        skill.argument_hint = one_line(&skill.argument_hint);
    }
    skills.sort_by_key(|s| s.builtin);
    Ok(skills)
}

pub fn one_line(text: &str) -> String {
    crate::transcript::printable(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Skill {
    /// Most built-in commands, such as `/clear`, only make sense inside a session.
    fn starts_an_agent(&self) -> bool {
        let known = ["init", "security-review"].contains(&self.name.as_str());
        !self.name.is_empty() && (!self.builtin || self.menu_description.is_some() || known)
    }
}

/// Whether the project turned the skill off. Claude Code does not read this setting from
/// folders that are only added.
fn is_off(folders: &[PathBuf], skill: &Skill) -> bool {
    let files = folders.iter().flat_map(|f| ["settings.local.json", "settings.json"].map(|n| (f, n)));
    let state = files
        .filter_map(|(folder, name)| fs::read(folder.join(".claude").join(name)).ok())
        .filter_map(|text| serde_json::from_slice::<Value>(&text).ok())
        .find_map(|settings| settings["skillOverrides"][&skill.name].as_str().map(str::to_string));
    state.as_deref() == Some("off")
}

/// When two skills share a name, Claude Code lists the one from an added folder as
/// `folder:name`. An agent in the project does not know that name.
fn without_clashes(mut skills: Vec<Skill>, folders: &[PathBuf]) -> Vec<Skill> {
    let names: Vec<String> = skills.iter().map(|s| s.name.clone()).collect();
    skills.retain(|s| {
        !s.name.split_once(':').is_some_and(|(prefix, name)| {
            folders.iter().any(|f| f.file_name().is_some_and(|f| f == prefix))
                && names.iter().any(|n| n == name)
        })
    });
    skills
}

/// What is typed of a skill's name, while it is still being typed.
pub fn typing(prompt: &str) -> Option<&str> {
    prompt.strip_prefix('/').filter(|name| !name.contains(char::is_whitespace))
}

/// The skills with `typed` in their name, first the one called that and those that start with it.
pub fn matching<'a>(skills: &'a [Skill], typed: &str) -> Vec<&'a Skill> {
    let typed = typed.to_lowercase();
    let rank = |s: &Skill| match s.name.to_lowercase() {
        name if name == typed => Some(0),
        name if name.starts_with(&typed) => Some(1),
        name if name.contains(&typed) => Some(2),
        _ => None,
    };
    let mut found: Vec<(u8, &Skill)> = skills.iter().filter_map(|s| Some((rank(s)?, s))).collect();
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, s)| s).collect()
}

/// The skill that a complete prompt starts with.
pub fn named<'a>(skills: &'a [Skill], prompt: &str) -> Option<&'a Skill> {
    let name = prompt.strip_prefix('/')?.split_whitespace().next()?;
    skills.iter().find(|s| s.name == name)
}

#[cfg(test)]
#[path = "skills_tests.rs"]
mod tests;
