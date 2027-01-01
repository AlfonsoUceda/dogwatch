//! Lets dogwatch answer agents that it did not start: adds its hook to the user's own Claude Code
//! settings, and takes it out again. Only the text of the hook changes, never the rest of the file,
//! because people write that by hand and keep it in git.

use crate::archive::replace;
use crate::reply;
use anyhow::{Context, Result, bail, ensure};
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

const EVENT: &str = "PermissionRequest";

#[derive(Debug, PartialEq)]
pub enum State {
    Off,
    On,
    /// The hook is there, and starts another dogwatch than this one.
    Other(String),
}

/// The settings that Claude Code reads for every session of this user.
pub fn default_path(projects: &Path) -> PathBuf {
    projects.with_file_name("settings.json")
}

pub fn state(path: &Path) -> Result<State> {
    let settings = parse(&read(path)?)?;
    let ours = find(&settings).map(|place| &settings["hooks"][EVENT][place.0]["hooks"][place.1]);
    Ok(match ours {
        None => State::Off,
        Some(hook) if Some(hook) == reply::handler().as_ref() => State::On,
        Some(hook) => State::Other(hook["command"].as_str().unwrap_or_default().into()),
    })
}

/// Whether turning it on would let you answer more agents.
pub fn is_offered() -> bool {
    crate::projects().is_ok_and(|projects| matches!(state(&default_path(&projects)), Ok(State::Off)))
}

/// Whether the settings keep every hook from running.
pub fn are_hooks_off(path: &Path) -> bool {
    read(path).and_then(|text| parse(&text)).is_ok_and(|settings| settings["disableAllHooks"] == true)
}

pub fn turn_on(path: &Path) -> Result<()> {
    let hook = reply::handler().context("dogwatch does not know where it is installed")?;
    change(path, |text| add(&remove(text)?, &hook))
}

pub fn turn_off(path: &Path) -> Result<()> {
    change(path, remove)
}

fn read(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok("{}\n".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok("{}\n".into()),
        text => text.with_context(|| format!("could not read {}", path.display())),
    }
}

fn change(path: &Path, edit: impl FnOnce(&str) -> Result<String>) -> Result<()> {
    // Writing replaces the file, which should not turn a link to it into a copy.
    let path = &fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let before = read(path)?;
    let after = edit(&before).with_context(|| format!("did not change {}", path.display()))?;
    if after == before {
        return Ok(());
    }
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let permissions = fs::metadata(path).ok().map(|m| m.permissions());
    replace(path, |file| {
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        file.write_all(after.as_bytes())
    })
}

fn parse(text: &str) -> Result<Value> {
    let settings: Value = serde_json::from_str(text).context("the settings are not valid JSON")?;
    ensure!(settings.is_object(), "the settings are not a JSON object");
    Ok(settings)
}

/// Where the hook is: the number of its group, and its number in there.
fn find(settings: &Value) -> Option<(usize, usize)> {
    // By its folder, because the program can have another name or place.
    let is_ours = |hook: &Value| {
        let folder = Path::new(hook["args"][1].as_str().unwrap_or_default());
        hook["args"][0] == "hook" && folder.ends_with("dogwatch/requests")
    };
    let groups = settings["hooks"][EVENT].as_array()?;
    groups.iter().enumerate().find_map(|(i, group)| {
        let at = group["hooks"].as_array()?.iter().position(is_ours)?;
        Some((i, at))
    })
}

fn add(text: &str, hook: &Value) -> Result<String> {
    let settings = parse(text)?;
    let group = json!({"hooks": [hook]});
    let hooks = &settings["hooks"];
    let (inside, key, value): (&[&str], _, _) = if hooks.is_null() {
        ensure!(settings.get("hooks").is_none(), "its hooks are not an object");
        (&[], Some("hooks"), json!({EVENT: [group]}))
    } else if hooks.get(EVENT).is_none() {
        ensure!(hooks.is_object(), "its hooks are not an object");
        (&["hooks"], Some(EVENT), json!([group]))
    } else {
        ensure!(hooks[EVENT].is_array(), "its {EVENT} hooks are not a list");
        (&["hooks", EVENT], None, group)
    };
    let place = span(text, inside).context("could not find the place for the hook")?;

    // Indented like the rest of the file.
    let first = text.lines().skip(1).find(|l| !l.trim().is_empty());
    let unit = first.map(|l| &l[..l.len() - l.trim_start().len()]).filter(|i| !i.is_empty()).unwrap_or("  ");
    let margin = format!("\n{}", unit.repeat(inside.len()));
    let key = key.map(|k| format!("\"{k}\": ")).unwrap_or_default();
    let mut pretty = Vec::new();
    let style = serde_json::ser::PrettyFormatter::with_indent(unit.as_bytes());
    serde::Serialize::serialize(&value, &mut serde_json::Serializer::with_formatter(&mut pretty, style))?;
    let value = String::from_utf8(pretty)?.replace('\n', &format!("{margin}{unit}"));

    let start = place.start + 1;
    let rest = &text[start..place.end - 1];
    let end = if rest.trim().is_empty() { margin.as_str() } else { "," };
    let rest = if rest.trim().is_empty() { "" } else { rest };
    Ok(format!("{}{margin}{unit}{key}{value}{end}{rest}{}", &text[..start], &text[place.end - 1..]))
}

/// Takes out every hook of dogwatch, and what would be left empty around it.
fn remove(text: &str) -> Result<String> {
    let mut text = text.to_string();
    while let Some((group, hook)) = find(&parse(&text)?) {
        let (group, hook) = (group.to_string(), hook.to_string());
        let mut path = vec!["hooks", EVENT, &group, "hooks", &hook];
        // The list of hooks is most of its group, which goes with it.
        loop {
            text = cut(&text, &path).context("could not find the hook")?;
            path.pop();
            if path.last() == Some(&"hooks") && path.len() > 1 && is_empty(&text, &path) {
                path.pop();
            } else if path.is_empty() || !is_empty(&text, &path) {
                break;
            }
        }
    }
    Ok(text)
}

fn is_empty(text: &str, path: &[&str]) -> bool {
    span(text, path).is_some_and(|s| text[s.start + 1..s.end - 1].trim().is_empty())
}

/// Takes out a value, with its key, its comma and the space before it.
fn cut(text: &str, path: &[&str]) -> Option<String> {
    let Range { mut start, end } = span(text, path)?;
    let (key, outside) = path.split_last()?;
    if text[span(text, outside)?].starts_with('{') {
        start = text[..start].rfind(&format!("\"{key}\""))?;
    }
    let before = text[..start].trim_end();
    let after = text[end..].trim_start();
    Some(match (after.strip_prefix(','), before.strip_suffix(',')) {
        (Some(after), _) => format!("{before}{after}"),
        (None, Some(before)) => format!("{before}{}", &text[end..]),
        (None, None) => format!("{before}{after}"),
    })
}

/// The bytes of a value in the text.
fn span(text: &str, path: &[&str]) -> Option<Range<usize>> {
    let mut value = text.trim();
    for step in path {
        let inner: &RawValue = if value.starts_with('{') {
            serde_json::from_str::<BTreeMap<Cow<str>, &RawValue>>(value).ok()?.remove(*step)?
        } else {
            serde_json::from_str::<Vec<&RawValue>>(value).ok()?.get(step.parse::<usize>().ok()?)?
        };
        value = inner.get();
    }
    // `value` is a piece of `text`, so the distance between them is its place.
    let start = value.as_ptr() as usize - text.as_ptr() as usize;
    Some(start..start + value.len())
}

/// What `dogwatch answers` says.
pub fn describe(path: &Path) -> Result<String> {
    let on = match state(path)? {
        State::Off => {
            return Ok("Off. dogwatch answers only the agents that it starts.\n\
                       To answer the ones you start elsewhere too: dogwatch answers on"
                .into());
        }
        State::On => format!("On. dogwatch can answer every agent. Its hook is in {}", path.display()),
        State::Other(program) => {
            bail!(
                "the hook in {} starts {program}. Use this dogwatch instead: dogwatch answers on",
                path.display()
            )
        }
    };
    let off = "\nBut nothing arrives, because disableAllHooks is on in those settings.";
    Ok(on + if are_hooks_off(path) { off } else { "" })
}

#[cfg(test)]
#[path = "everywhere_tests.rs"]
mod tests;
