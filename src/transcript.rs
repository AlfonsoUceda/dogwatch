//! Reads Claude Code transcript lines. The JSONL format is internal to Claude Code and
//! changes between versions, so everything that knows about it lives in this file and
//! anything unrecognised is skipped instead of failing.

use serde_json::Value;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
    Tool,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        }
    }
    pub fn parse(s: &str) -> Role {
        match s {
            "user" => Role::User,
            "tool" => Role::Tool,
            _ => Role::Assistant,
        }
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Entry {
    pub cwd: Option<String>,
    pub branch: Option<String>,
    pub title: Option<String>,
    /// Unix milliseconds.
    pub at: Option<i64>,
    pub messages: Vec<(Role, String)>,
}

pub fn parse_line(line: &str) -> Option<Entry> {
    let v: Value = serde_json::from_str(line).ok()?;
    let kind = v["type"].as_str()?;
    let text = |key: &str| v[key].as_str().filter(|s| !s.is_empty()).map(str::to_string);

    match kind {
        "custom-title" | "ai-title" | "summary" => {
            let title = text("customTitle").or_else(|| text("aiTitle")).or_else(|| text("summary"))?;
            return Some(Entry { title: Some(clean(&title)), ..Default::default() });
        }
        "user" | "assistant" => {}
        _ => return None,
    }
    if v["isSidechain"] == true {
        return None;
    }

    let mut entry = Entry {
        cwd: text("cwd"),
        branch: text("gitBranch"),
        at: v["timestamp"]
            .as_str()
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.timestamp_millis()),
        ..Default::default()
    };
    let hidden = v["isMeta"] == true || v["isCompactSummary"] == true;
    if hidden || v["message"]["model"] == "<synthetic>" {
        return Some(entry);
    }

    let role = if kind == "user" { Role::User } else { Role::Assistant };
    let content = &v["message"]["content"];
    let mut push = |role, raw: &str| {
        let text = clean(raw);
        if !text.is_empty() && !(role == Role::User && is_injected(&text)) {
            entry.messages.push((role, text));
        }
    };
    if let Some(s) = content.as_str() {
        push(role, s);
    }
    for block in content.as_array().into_iter().flatten() {
        match block["type"].as_str() {
            Some("text") => push(role, block["text"].as_str().unwrap_or("")),
            Some("tool_use") => push(Role::Tool, &describe_tool(block)),
            _ => {}
        }
    }
    Some(entry)
}

/// The folder a session was last working in, from the end of its transcript.
pub fn last_cwd(path: &Path) -> Option<String> {
    const TAIL: u64 = 512 << 10;
    let mut file = File::open(path).ok()?;
    let start = file.metadata().ok()?.len().saturating_sub(TAIL);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut end = Vec::new();
    file.take(TAIL).read_to_end(&mut end).ok()?;
    String::from_utf8_lossy(&end).lines().rev().find_map(|line| parse_line(line)?.cwd)
}

/// Text Claude Code adds to the user's turn by itself, such as slash command output.
fn is_injected(text: &str) -> bool {
    ["<command-", "<local-command-", "<system-reminder>", "<task-notification>"]
        .iter()
        .any(|p| text.starts_with(p))
}

fn describe_tool(block: &Value) -> String {
    let name = block["name"].as_str().unwrap_or("tool");
    let input = &block["input"];
    let detail = ["command", "file_path", "pattern", "url", "query", "description"]
        .iter()
        .find_map(|k| input[*k].as_str())
        .unwrap_or("");
    let detail: String = detail.chars().take(400).collect();
    format!("{name}  {detail}").trim().to_string()
}

/// Drops terminal escape sequences and control characters, so stored text cannot
/// drive the terminal it is displayed in.
pub fn clean(raw: &str) -> String {
    printable(raw).trim().to_string()
}

/// Like `clean`, but keeps the spaces around the text, which matter in code.
pub fn printable(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('\x40'..='\x7e').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' || (c == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\n' => out.push('\n'),
            '\t' => out.push_str("    "),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // Shape taken from a transcript written by Claude Code 2.1.358.
    const USER: &str = r#"{"parentUuid":null,"isSidechain":false,"type":"user","message":{"role":"user","content":"Fix the export"},"uuid":"1","timestamp":"2026-12-31T18:19:30.479Z","cwd":"/tmp/sample","sessionId":"s","version":"2.1.358","gitBranch":"master"}"#;

    #[test]
    fn reads_user_prompt() {
        let e = parse_line(USER).unwrap();
        assert_eq!(e.messages, [(Role::User, "Fix the export".to_string())]);
        assert_eq!(e.cwd.as_deref(), Some("/tmp/sample"));
        assert_eq!(e.at, Some(1798741170479));
    }

    #[test]
    fn reads_assistant_text_and_tools_but_not_thinking() {
        let e = parse_line(
            r#"{"type":"assistant","message":{"content":[
            {"type":"thinking","thinking":"hmm"},{"type":"text","text":"On it"},
            {"type":"tool_use","name":"Bash","input":{"command":"cargo test"}}]}}"#,
        )
        .unwrap();
        assert_eq!(
            e.messages,
            [(Role::Assistant, "On it".to_string()), (Role::Tool, "Bash  cargo test".to_string()),]
        );
    }

    #[test]
    fn skips_noise() {
        for line in [
            "not json",
            r#"{"type":"queue-operation","content":"x"}"#,
            r#"{"type":"user","isSidechain":true,"message":{"content":"x"}}"#,
        ] {
            assert_eq!(parse_line(line), None);
        }
        for line in [
            r#"{"type":"user","isMeta":true,"message":{"content":"x"}}"#,
            r#"{"type":"user","message":{"content":"<command-name>/clear</command-name>"}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"x"}]}}"#,
        ] {
            assert!(parse_line(line).unwrap().messages.is_empty(), "{line}");
        }
    }

    #[test]
    fn strips_escape_sequences() {
        assert_eq!(clean("\x1b[31mred\x1b[0m \x1b]0;title\x07ok\x08"), "red ok");
        assert_eq!(clean("\x1b]8;;http://x\x1b\\link"), "link");
    }
}
