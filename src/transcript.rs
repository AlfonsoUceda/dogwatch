//! Reads Claude Code transcript lines. The JSONL format is internal to Claude Code and
//! changes between versions, so everything that knows about it lives in this file and
//! anything unrecognised is skipped instead of failing.

use serde_json::Value;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

#[path = "work.rs"]
pub mod work;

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
    pub settings: Settings,
    pub usage: Option<Usage>,
}

/// What a session runs with, as far as a line says. An empty text means that it has none.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings {
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The permission mode, by its name in the settings of Claude Code.
    pub mode: Option<String>,
}

/// What one answer from the model used. Claude Code writes an answer as several lines that
/// repeat its id and usage, and copies them when a session is forked, so count each id once.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Usage {
    pub id: String,
    pub model: String,
    pub tokens: Tokens,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tokens {
    pub input: i64,
    pub output: i64,
    pub cache_write: i64,
    pub cache_read: i64,
}

impl Tokens {
    pub fn total(&self) -> i64 {
        self.input + self.output + self.cache_write + self.cache_read
    }
}

impl std::ops::AddAssign for Tokens {
    fn add_assign(&mut self, o: Tokens) {
        self.input += o.input;
        self.output += o.output;
        self.cache_write += o.cache_write;
        self.cache_read += o.cache_read;
    }
}

pub fn parse_line(line: &str) -> Option<Entry> {
    parse(line, false)
}

/// Reads a line of a session, or of the transcript that a subagent has for itself.
fn parse(line: &str, of_subagent: bool) -> Option<Entry> {
    let v: Value = serde_json::from_str(line).ok()?;
    let kind = v["type"].as_str()?;
    let text = |key: &str| v[key].as_str().filter(|s| !s.is_empty()).map(str::to_string);

    match kind {
        "custom-title" | "ai-title" | "summary" => {
            let title = text("customTitle").or_else(|| text("aiTitle")).or_else(|| text("summary"))?;
            return Some(Entry { title: Some(clean(&title)), ..Default::default() });
        }
        "permission-mode" => {
            let settings = Settings { mode: Some(text("permissionMode")?), ..Default::default() };
            return Some(Entry { settings, ..Default::default() });
        }
        "user" | "assistant" => {}
        _ => return None,
    }
    let at = v["timestamp"]
        .as_str()
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.timestamp_millis());
    let usage = usage(&v["message"]);
    if v["isSidechain"] == true && !of_subagent {
        // The words of a subagent are left out, but its tokens count.
        return usage.map(|u| Entry { at, usage: Some(u), ..Default::default() });
    }

    // Messages that Claude Code writes itself have a model of this name.
    let synthetic = v["message"]["model"] == "<synthetic>";
    let model = text_of(&v["message"]["model"]).filter(|_| !synthetic);
    // A model without effort levels has none, so this must not keep the one of an earlier model.
    let effort = model.as_ref().map(|_| text_of(&v["effort"]).unwrap_or_default());
    let settings = Settings { model, effort, mode: text("permissionMode") };

    let mut entry =
        Entry { cwd: text("cwd"), branch: text("gitBranch"), at, usage, settings, ..Default::default() };
    let hidden = v["isMeta"] == true || v["isCompactSummary"] == true;
    if hidden || synthetic {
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

/// The directory that a worktree made by Claude Code belongs to, or the directory itself. Goes by
/// the path alone, because the worktrees of past sessions are often gone.
pub fn without_worktree(cwd: &str) -> &str {
    cwd.split_once("/.claude/worktrees/").map_or(cwd, |(project, _)| project)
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

/// Whether the session belongs to a worktree that Claude Code made, which it goes back to when it
/// is resumed. `None` if it never entered one.
pub fn in_worktree(path: &Path) -> Option<bool> {
    last_worktree(path).map(|session| !session.is_null())
}

/// The worktree that Claude Code made for the session, if it is still in one.
pub fn worktree(path: &Path) -> Option<PathBuf> {
    last_worktree(path)?["worktreePath"].as_str().map(PathBuf::from)
}

fn last_worktree(path: &Path) -> Option<Value> {
    const MARK: &[u8] = b"\"worktree-state\"";
    let lines = BufReader::new(File::open(path).ok()?).split(b'\n').map_while(Result::ok);
    let states = lines.filter(|line| line.windows(MARK.len()).take(200).any(|w| w == MARK));
    let sessions = states.filter_map(|line| {
        let mut v: Value = serde_json::from_slice(&line).ok()?;
        (v["type"] == "worktree-state").then(|| v["worktreeSession"].take())
    });
    sessions.last()
}

/// The complete lines after `start`, which moves along with them.
fn lines_after<'a>(path: &Path, start: &'a mut u64) -> Option<impl Iterator<Item = Vec<u8>> + use<'a>> {
    let mut file = File::open(path).ok()?;
    file.seek(SeekFrom::Start(*start)).ok()?;
    let mut reader = BufReader::new(file);
    Some(std::iter::from_fn(move || {
        let mut line = Vec::new();
        reader.read_until(b'\n', &mut line).ok()?;
        line.ends_with(b"\n").then(|| *start += line.len() as u64)?;
        Some(line)
    }))
}

/// A tool that waits for a permission, followed in its transcript.
pub struct Call {
    path: PathBuf,
    tool: String,
    input: Value,
    read: u64,
    /// The calls of this tool with this input that have no result yet.
    open: Vec<String>,
}

impl Call {
    pub fn new(path: PathBuf, tool: String, input: Value) -> Call {
        const TAIL: u64 = 1 << 20;
        let read = path.metadata().map_or(0, |m| m.len().saturating_sub(TAIL));
        let mut call = Call { path, tool, input, read, open: Vec::new() };
        // The same call can have been made before, and have its result.
        call.is_over();
        call
    }

    /// Whether the call got its result since the last look: it ran, or was refused.
    pub fn is_over(&mut self) -> bool {
        if self.path.metadata().map_or(0, |m| m.len()) <= self.read {
            return false;
        }
        let mut over = false;
        for line in lines_after(&self.path, &mut self.read).into_iter().flatten() {
            let Ok(v) = serde_json::from_slice::<Value>(&line) else { continue };
            for block in v["message"]["content"].as_array().into_iter().flatten() {
                let id = |key: &str| block[key].as_str().unwrap_or_default();
                if block["type"] == "tool_use" && block["name"] == *self.tool && block["input"] == self.input
                {
                    self.open.push(id("id").into());
                } else if let Some(i) = self.open.iter().position(|open| open == id("tool_use_id")) {
                    self.open.remove(i);
                    over = true;
                }
            }
        }
        over && self.open.is_empty()
    }
}

/// The pull request that Claude Code linked to a session last, looking only at what comes after
/// `start`. Moves that to the end of the last complete line.
pub fn last_pull_request(path: &Path, start: &mut u64) -> Option<String> {
    let lines = lines_after(path, start)?;
    // Reading every line as JSON would be slow in a long session.
    let links = lines.filter(|line| line.windows(9).take(200).any(|w| w == b"\"pr-link\""));
    let urls = links.filter_map(|line| {
        let v: Value = serde_json::from_slice(&line).ok()?;
        let url = v["prUrl"].as_str().filter(|_| v["type"] == "pr-link")?;
        (url.starts_with("https://") && url.contains("/pull/")).then(|| url.to_string())
    });
    urls.last()
}

fn text_of(value: &Value) -> Option<String> {
    value.as_str().map(clean).filter(|s| !s.is_empty())
}

fn usage(message: &Value) -> Option<Usage> {
    let count = |key: &str| message["usage"][key].as_i64().unwrap_or(0).max(0);
    let tokens = Tokens {
        input: count("input_tokens"),
        output: count("output_tokens"),
        cache_write: count("cache_creation_input_tokens"),
        cache_read: count("cache_read_input_tokens"),
    };
    let model = clean(message["model"].as_str().unwrap_or(""));
    (tokens.total() > 0).then_some(())?;
    Some(Usage { id: message["id"].as_str()?.to_string(), model, tokens })
}

/// Text Claude Code adds to the user's turn by itself, such as slash command output.
fn is_injected(text: &str) -> bool {
    ["<command-", "<local-command-", "<system-reminder>", "<task-notification>", "[SYSTEM NOTIFICATION"]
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
    fn a_worktree_belongs_to_its_project() {
        assert_eq!(without_worktree("/code/shop/.claude/worktrees/brave-fox"), "/code/shop");
        assert_eq!(without_worktree("/code/shop/.claude/worktrees/brave-fox/src"), "/code/shop");
        assert_eq!(without_worktree("/code/shop"), "/code/shop");
    }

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
    fn reads_tokens_of_the_session_and_its_subagents() {
        // Shape taken from a transcript written by Claude Code 2.1.358.
        let line = r#"{"isSidechain":false,"type":"assistant","message":{"id":"msg_1","model":"claude-opus-5-6",
            "content":[{"type":"text","text":"hello"}],"usage":{"input_tokens":10,"cache_creation_input_tokens":200,
            "cache_read_input_tokens":3000,"output_tokens":77,"output_tokens_details":{"thinking_tokens":0}}}}"#;
        let tokens = Tokens { input: 10, output: 77, cache_write: 200, cache_read: 3000 };
        let entry = parse_line(line).unwrap();
        assert_eq!(entry.usage, Some(Usage { id: "msg_1".into(), model: "claude-opus-5-6".into(), tokens }));
        let sub = parse_line(&line.replace("false", "true")).unwrap();
        assert!(sub.messages.is_empty());
        assert_eq!(sub.usage.unwrap().tokens.total(), 3287);
    }

    #[test]
    fn reads_model_effort_and_mode() {
        // Shapes taken from a transcript written by Claude Code 2.1.358.
        let settings = |line: &str| {
            let s = parse_line(line).unwrap().settings;
            [s.model, s.effort, s.mode].map(|s| s.unwrap_or("-".into()))
        };
        let answer = r#"{"type":"assistant","isSidechain":false,"effort":"high","message":{"model":"claude-opus-5-6"}}"#;
        assert_eq!(settings(answer), ["claude-opus-5-6", "high", "-"]);
        assert_eq!(settings(&answer.replace(r#""effort":"high","#, "")), ["claude-opus-5-6", "", "-"]);
        assert_eq!(settings(&answer.replace("claude-opus-5-6", "<synthetic>")), ["-", "-", "-"]);
        let mode = r#"{"type":"permission-mode","permissionMode":"acceptEdits","sessionId":"s"}"#;
        assert_eq!(settings(mode), ["-", "-", "acceptEdits"]);
        let prompt = r#"{"type":"user","permissionMode":"plan","message":{"content":"hi"}}"#;
        assert_eq!(settings(prompt), ["-", "-", "plan"]);
        // A subagent can run with another model.
        let sub = answer
            .replace("false", "true")
            .replace(r#""model""#, r#""id":"m","usage":{"input_tokens":1},"model""#);
        assert_eq!(settings(&sub), ["-", "-", "-"]);
    }

    #[test]
    fn strips_escape_sequences() {
        assert_eq!(clean("\x1b[31mred\x1b[0m \x1b]0;title\x07ok\x08"), "red ok");
        assert_eq!(clean("\x1b]8;;http://x\x1b\\link"), "link");
    }
}
