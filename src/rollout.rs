//! Reads the files in which Codex keeps its conversations. Like the transcripts of Claude Code,
//! their format is internal, so only this file knows it, and skips what it does not recognise.

use crate::transcript::{Entry, Role, Settings, Tokens, Usage, clean};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

/// The id of a session, which ends the name of its file: `rollout-<time>-<id>`.
pub fn id(name: &str) -> &str {
    name.get(name.len().saturating_sub(36)..).unwrap_or(name)
}

/// All files: by year, month and day, and those of the sessions that were archived.
pub fn files(home: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut folders = vec![home.join("sessions"), home.join("archived_sessions")];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                folders.push(path);
            } else if path.extension().is_some_and(|e| e == "jsonl") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// What the first line of a file says: the session that a subagent works for, if it is from one.
/// `None` when it has no first line yet.
pub fn parent(path: &Path) -> Option<Option<String>> {
    let mut line = String::new();
    BufReader::new(File::open(path).ok()?).read_line(&mut line).ok()?;
    let v: Value = serde_json::from_str(line.strip_suffix('\n')?).ok()?;
    let source = &v["payload"]["source"];
    // The name has changed between versions.
    let sub = ["subagent", "sub_agent", "subAgent"].iter().map(|name| &source[*name]).find(|s| !s.is_null());
    let Some(sub) = sub else { return Some(None) };
    // A review or a summary does not say whom it is for.
    Some(Some(sub["thread_spawn"]["parent_thread_id"].as_str().unwrap_or_default().into()))
}

pub fn parse_line(line: &str) -> Option<Entry> {
    let v: Value = serde_json::from_str(line).ok()?;
    let at = v["timestamp"].as_str().and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok());
    let at = at.map(|t| t.timestamp_millis());
    let payload = &v["payload"];
    let mut entry = Entry { at, ..Default::default() };
    match v["type"].as_str()? {
        "session_meta" => {
            entry.cwd = text(&payload["cwd"]);
            entry.branch = text(&payload["git"]["branch"]);
        }
        "turn_context" => {
            entry.cwd = text(&payload["cwd"]);
            entry.settings = settings(payload, &payload["sandbox_policy"]["type"]);
        }
        "response_item" => entry.messages.extend(message(payload)),
        "token_usage_record" => {
            let thread = payload["thread_id"].as_str().unwrap_or_default();
            entry.usage = usage(thread, &payload["thread_token_usage"], &payload["usage"]);
            if let Some(usage) = &mut entry.usage {
                usage.model = text(&payload["model"]).unwrap_or_default();
            }
        }
        "event_msg" => match payload["type"].as_str()? {
            "thread_name_updated" => entry.title = text(&payload["thread_name"]),
            "thread_settings_applied" => {
                let new = &payload["thread_settings"];
                entry.cwd = text(&new["cwd"]);
                entry.settings = settings(new, &new["sandbox_policy"]["type"]);
            }
            _ => return None,
        },
        _ => return None,
    }
    Some(entry)
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(clean).filter(|s| !s.is_empty())
}

fn settings(of: &Value, sandbox: &Value) -> Settings {
    let free = of["approval_policy"] == "never"
        && (sandbox == "danger-full-access" || of["permission_profile"]["type"] == "disabled");
    let mode = match of["collaboration_mode"]["mode"].as_str() {
        _ if free => Some("bypassPermissions"),
        Some("plan") => Some("plan"),
        Some(_) => Some("work"),
        None => None,
    };
    let effort = text(&of["effort"]).or_else(|| text(&of["reasoning_effort"]));
    Settings { model: text(&of["model"]), effort, mode: mode.map(Into::into) }
}

/// The tokens of one answer. The sum up to there tells it apart, also in a copy of the session.
fn usage(thread: &str, sum: &Value, last: &Value) -> Option<Usage> {
    let count = |key: &str| last[key].as_i64().unwrap_or(0).max(0);
    let (cached, written) = (count("cached_input_tokens"), count("cache_write_input_tokens"));
    let tokens = Tokens {
        // Codex counts the cached tokens as input too.
        input: (count("input_tokens") - cached - written).max(0),
        output: count("output_tokens"),
        cache_write: written,
        cache_read: cached,
    };
    let sum = sum["total_tokens"].as_i64()?;
    (tokens.total() > 0).then(|| Usage { id: format!("{thread}:{sum}"), model: String::new(), tokens })
}

fn message(item: &Value) -> Option<(Role, String)> {
    let said = |kind: &str| {
        let parts = item["content"].as_array().into_iter().flatten();
        let words: Vec<&str> =
            parts.filter(|p| p["type"] == *kind).filter_map(|p| p["text"].as_str()).collect();
        clean(&words.join("\n\n"))
    };
    let (role, text) = match item["type"].as_str()? {
        "message" if item["role"] == "user" => {
            let text = said("input_text");
            if is_injected(&text) {
                return None;
            }
            (Role::User, text)
        }
        "message" if item["role"] == "assistant" => (Role::Assistant, said("output_text")),
        "function_call" => {
            let input: Value = serde_json::from_str(item["arguments"].as_str()?).unwrap_or_default();
            (Role::Tool, call(item["name"].as_str()?, &input))
        }
        "custom_tool_call" => {
            let input = Value::from(item["input"].as_str().unwrap_or_default());
            (Role::Tool, call(item["name"].as_str()?, &input))
        }
        "web_search_call" => {
            (Role::Tool, format!("web_search  {}", item["action"]["query"].as_str().unwrap_or_default()))
        }
        _ => return None,
    };
    (!text.is_empty()).then_some((role, text))
}

/// Text that Codex adds to your messages by itself.
fn is_injected(text: &str) -> bool {
    const OWN: [&str; 9] = [
        "<environment_context>",
        "<user_instructions>",
        "<permissions",
        "<turn_aborted>",
        "<skill>",
        "<subagent_notification>",
        "<user_shell_command>",
        "<collaboration_mode>",
        "# AGENTS.md instructions",
    ];
    OWN.iter().any(|start| text.starts_with(start))
}

fn call(name: &str, input: &Value) -> String {
    let command = match (&input["cmd"], &input["command"]) {
        (Value::String(command), _) | (_, Value::String(command)) => Some(command.clone()),
        // Older versions have the words of the command apart.
        (_, Value::Array(words)) => words.last().and_then(Value::as_str).map(Into::into),
        _ => None,
    };
    let whole = command.as_deref().or_else(|| input.as_str());
    let detail = match whole {
        Some(patch) if patch.contains("*** Begin Patch") => {
            let files = ["*** Add File: ", "*** Update File: ", "*** Delete File: "];
            let names = patch.lines().filter_map(|l| files.iter().find_map(|f| l.strip_prefix(f)));
            return clean(&format!("apply_patch  {}", names.collect::<Vec<_>>().join(", ")));
        }
        Some(command) => command.to_string(),
        None => {
            let keys = ["path", "query", "message", "objective"];
            keys.iter().find_map(|k| input[*k].as_str()).unwrap_or_default().to_string()
        }
    };
    let name = if matches!(name, "exec_command" | "shell_command") { "shell" } else { name };
    let detail: String = detail.chars().take(400).collect();
    clean(&format!("{name}  {detail}"))
}

#[cfg(test)]
#[path = "rollout_tests.rs"]
mod tests;
