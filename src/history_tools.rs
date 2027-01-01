//! The two read-only tools that the answering agent gets, served over MCP on standard
//! input and output. `ask.rs` has Claude Code start this as `dogwatch history-tools`.

use crate::index::{Index, is_damaged};
use crate::transcript::Role;
use anyhow::{Context, Result, bail};
use chrono::{Days, Local, NaiveDate, TimeZone};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::io::{BufRead, Write};

pub const SEARCH: &str = "search_history";
pub const READ: &str = "read_session";

/// Claude Code refuses very large tool results, so longer sessions are read in parts.
const RESULT_CHARS: usize = 24_000;
const MESSAGE_CHARS: usize = 4_000;
const PROTOCOLS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub fn serve(input: impl BufRead, mut output: impl Write, open: impl Fn() -> Result<Index>) -> Result<()> {
    let mut index = None;
    for line in input.lines() {
        let Ok(request) = serde_json::from_str::<Value>(&line?) else { continue };
        // Notifications have no id and get no answer.
        let Some(id) = request.get("id") else { continue };
        let params = &request["params"];
        let result = match request["method"].as_str().unwrap_or("") {
            "initialize" => {
                let asked = params["protocolVersion"].as_str().unwrap_or("");
                let version = PROTOCOLS.iter().find(|v| **v == asked).unwrap_or(&PROTOCOLS[0]);
                Ok(json!({"protocolVersion": version, "capabilities": {"tools": {}},
                    "serverInfo": {"name": "dogwatch", "version": env!("CARGO_PKG_VERSION")}}))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tools()})),
            "tools/call" => {
                // Opened late, because Claude Code limits how long a server may take to start.
                let answer = call(&mut index, &open, params);
                let failed = answer.is_err();
                let text = answer.unwrap_or_else(|e| format!("{e:#}"));
                Ok(json!({"content": [{"type": "text", "text": text}], "isError": failed}))
            }
            _ => Err(json!({"code": -32601, "message": "method not found"})),
        };
        let response = match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
        };
        writeln!(output, "{response}")?;
        output.flush()?;
    }
    Ok(())
}

fn tools() -> Value {
    let read_only = json!({"readOnlyHint": true, "openWorldHint": false});
    json!([
        {
            "name": SEARCH,
            "description": "Search the user's past sessions with Claude Code, OpenCode and Codex, across all their projects. \
                Returns the sessions that match the rarest and the most words first, with excerpts. \
                Words match by prefix, and not every word has to match. \
                Without a query, returns the newest sessions.",
            "inputSchema": {"type": "object", "properties": {
                "query": {"type": "string", "description": "A few distinctive words, separated by spaces"},
                "project": {"type": "string", "description": "Only sessions whose directory contains this text"},
                "since": {"type": "string", "description": "Only sessions last active on or after this day, YYYY-MM-DD"},
                "until": {"type": "string", "description": "Only sessions last active on or before this day, YYYY-MM-DD"},
                "limit": {"type": "integer", "description": "Most sessions to return, 10 by default, at most 30"}}},
            "annotations": read_only
        },
        {
            "name": READ,
            "description": "Read the conversation of one past session: what the user and the agent wrote, and \
                which tools it ran. Tool output is not kept. Long sessions come in parts.",
            "inputSchema": {"type": "object", "properties": {
                "session": {"type": "string", "description": "Session id, from search_history"},
                "around": {"type": "integer", "description": "Start just before this message number"},
                "from": {"type": "integer", "description": "Start at this message number"}},
                "required": ["session"]},
            "annotations": read_only
        }
    ])
}

fn call(index: &mut Option<Index>, open: &impl Fn() -> Result<Index>, params: &Value) -> Result<String> {
    let index = match index {
        Some(index) => index,
        None => {
            let mut opened = open()?;
            // What is in the index can still be searched when a full disk stops it from growing.
            if let Err(e) = opened.refresh()
                && is_damaged(&e)
            {
                return Err(e);
            }
            index.insert(opened)
        }
    };
    let args = &params["arguments"];
    match params["name"].as_str().unwrap_or("") {
        SEARCH => search(index, args),
        READ => read(index, args),
        other => bail!("there is no tool named {other}"),
    }
}

fn search(index: &Index, args: &Value) -> Result<String> {
    let text = |key: &str| args[key].as_str().unwrap_or("").trim();
    let since = day_start(text("since"), 0)?.unwrap_or(i64::MIN);
    let until = day_start(text("until"), 1)?.unwrap_or(i64::MAX);
    let limit = args["limit"].as_u64().unwrap_or(10).clamp(1, 30) as usize;
    let found = index.find(text("query"), text("project"), since..until, limit)?;
    if found.is_empty() {
        return Ok("No sessions found. Try other words, or fewer filters.".into());
    }
    let mut out = String::new();
    for f in found {
        let s = f.session;
        let at = Local.timestamp_millis_opt(s.updated_at).single();
        let at = at.map(|t| t.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
        writeln!(out, "session {}\n  title: {}\n  directory: {}", s.id, cut(&s.title, 200), s.cwd)?;
        writeln!(out, "  with: {}", s.tool.name())?;
        if !s.branch.is_empty() {
            writeln!(out, "  branch: {}", s.branch)?;
        }
        writeln!(out, "  last active: {at}")?;
        for (id, role, excerpt) in f.excerpts {
            writeln!(out, "  message {id}, {}: {}", role.as_str(), excerpt.replace('\n', " "))?;
        }
        out.push('\n');
    }
    Ok(cut(&out, RESULT_CHARS))
}

/// Local midnight at the start of a day, in Unix milliseconds.
fn day_start(day: &str, days_later: u64) -> Result<Option<i64>> {
    if day.is_empty() {
        return Ok(None);
    }
    let date = NaiveDate::parse_from_str(day, "%Y-%m-%d").context("dates are written as YYYY-MM-DD")?;
    let date = date.checked_add_days(Days::new(days_later)).context("date out of range")?;
    // Where clocks change at midnight, the day starts an hour later.
    let start = (0..3)
        .filter_map(|hour| date.and_hms_opt(hour, 0, 0))
        .find_map(|t| Local.from_local_datetime(&t).earliest());
    Ok(start.map(|t| t.timestamp_millis()))
}

fn read(index: &Index, args: &Value) -> Result<String> {
    let id = args["session"].as_str().unwrap_or("");
    let session = index.by_id(id)?.with_context(|| format!("no session {id}"))?;
    let (messages, start) = match (args["around"].as_i64(), args["from"].as_i64()) {
        (Some(around), _) => {
            let messages = index.messages(session.row, Some(around))?;
            let at = messages.iter().position(|m| m.id >= around).unwrap_or(messages.len());
            (messages, at.saturating_sub(4))
        }
        (None, from) => {
            let from = from.unwrap_or(0);
            let messages = index.messages(session.row, Some(from))?;
            let at = messages.iter().position(|m| m.id >= from).unwrap_or(messages.len());
            (messages, at)
        }
    };
    let mut out = format!("{} in {}\n\n", cut(&session.title, 200), session.cwd);
    let mut length = out.chars().count();
    for m in &messages[start..] {
        let limit = if m.role == Role::Tool { 400 } else { MESSAGE_CHARS };
        let next = format!("[{}] {}: {}\n", m.id, m.role.as_str(), cut(&m.text, limit));
        length += next.chars().count();
        if length > RESULT_CHARS {
            write!(out, "\nThe session goes on. To read more, use from: {}", m.id)?;
            return Ok(out);
        }
        out.push_str(&next);
    }
    match messages.last() {
        Some(last) if !index.messages(session.row, Some(last.id + 1))?.iter().any(|m| m.id > last.id) => {
            out.push_str("\nEnd of the session.");
        }
        Some(last) => write!(out, "\nThe session goes on. To read more, use from: {}", last.id + 1)?,
        None => out.push_str("No messages here."),
    }
    Ok(out)
}

fn cut(text: &str, chars: usize) -> String {
    match text.char_indices().nth(chars) {
        Some((at, _)) => format!("{}… (cut)", &text[..at]),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn talk(requests: &[Value]) -> Vec<Value> {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("projects/p");
        fs::create_dir_all(&folder).unwrap();
        let line = |text: &str, day: u32| {
            json!({"type": "user", "cwd": "/work/shop", "timestamp": format!("2026-12-{day:02}T12:00:00Z"),
                "message": {"content": text}})
            .to_string()
                + "\n"
        };
        let long: String = (0..40).map(|i| line(&format!("part{i} {}", "x".repeat(3_000)), 20)).collect();
        fs::write(folder.join("long.jsonl"), long).unwrap();
        fs::write(folder.join("login.jsonl"), line("Fix the login bug", 10)).unwrap();
        fs::write(folder.join("docs.jsonl"), line("Fix the docs", 15)).unwrap();
        let input: String = requests.iter().map(|r| format!("{r}\n")).collect();
        let mut output = Vec::new();
        let open = || Index::open(&dir.path().join("i.db"), &dir.path().join("projects"));
        serve(input.as_bytes(), &mut output, open).unwrap();
        output
            .split(|b| *b == b'\n')
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_slice(l).unwrap())
            .collect()
    }

    fn tool(name: &str, arguments: Value) -> (bool, String) {
        let request =
            json!({"id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}});
        let result = talk(&[request])[0]["result"].clone();
        (result["isError"] == false, result["content"][0]["text"].as_str().unwrap().to_string())
    }

    #[test]
    fn speaks_the_protocol() {
        let got = talk(&[
            json!({"id": "a", "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}),
            json!({"method": "notifications/initialized"}),
            json!({"id": 2, "method": "tools/list"}),
            json!({"id": 3, "method": "server/other"}),
        ]);
        assert_eq!(got.len(), 3);
        assert_eq!(
            (&got[0]["id"], &got[0]["result"]["protocolVersion"]),
            (&json!("a"), &json!("2025-06-18"))
        );
        assert_eq!(got[1]["result"]["tools"][1]["name"], READ);
        assert_eq!(got[2]["error"]["code"], -32601);
    }

    #[test]
    fn searches_with_loose_words_and_dates() {
        let (ok, text) = tool(SEARCH, json!({"query": "fix login problem"}));
        assert!(ok && text.find("session login").unwrap() < text.find("session docs").unwrap(), "{text}");
        assert!(text.contains("user: Fix the login bug"), "{text}");
        let (_, text) = tool(SEARCH, json!({"since": "2026-12-15", "until": "2026-12-15"}));
        assert!(text.contains("session docs") && !text.contains("session lo"), "{text}");
        assert!(tool(SEARCH, json!({"query": "zzz"})).1.contains("No sessions found"));
        assert!(!tool(SEARCH, json!({"since": "yesterday"})).0);
    }

    #[test]
    fn reads_long_sessions_in_parts() {
        let mut from = 0;
        let mut seen = String::new();
        for _ in 0..20 {
            let (ok, text) = tool(READ, json!({"session": "long", "from": from}));
            assert!(ok && text.chars().count() < RESULT_CHARS + 200);
            seen.push_str(&text);
            match text.split_once("use from: ") {
                Some((_, next)) => from = next.parse().unwrap(),
                None => break,
            }
        }
        assert!(seen.ends_with("End of the session."));
        // The title repeats the first message, so look at the message lines only.
        for i in 0..40 {
            assert_eq!(seen.matches(&format!("user: part{i} ")).count(), 1);
        }
        assert!(!tool(READ, json!({"session": "nope"})).0);
    }
}
