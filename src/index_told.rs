//! Keeps the conversations of OpenCode in the index. It has them in a database of its own, and
//! its server hands them out, so this asks for what changed since last time. While that server
//! does not run, nothing can change, and the index keeps what it has.

use super::{Facts, Index, add_messages, add_usage, rollout};
use crate::opencode::{Server, encoded};
use crate::skills::one_line;
use crate::transcript::{Role, Settings, Tokens, Usage, clean, describe_tool};
use anyhow::{Context, Result};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How many messages are asked for at once.
const PAGE: usize = 50;
/// How often to look for sessions that were deleted, which needs the whole list.
const ALL: Duration = Duration::from_secs(120);

/// What is known between two looks.
#[derive(Default)]
pub struct Told {
    /// The sessions as they were read, with the time of their last change.
    read: HashMap<String, i64>,
    whole: Option<Instant>,
    /// For each file of Codex, the session that it is part of.
    parents: HashMap<PathBuf, Option<String>>,
}

impl Index {
    /// The files of Codex. One of a subagent comes with the file of the session that it works for.
    pub(super) fn rollouts(&mut self) -> Vec<(PathBuf, Option<PathBuf>)> {
        let Some(home) = self.tools.as_ref().and_then(|t| t.codex.home.as_ref()) else { return Vec::new() };
        let files = rollout::files(home);
        let parents = &mut self.told.parents;
        parents.retain(|path, _| files.binary_search(path).is_ok());
        for path in &files {
            if !parents.contains_key(path)
                && let Some(parent) = rollout::parent(path)
            {
                parents.insert(path.clone(), parent);
            }
        }
        let name = |path: &PathBuf| path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let by_id: HashMap<String, &PathBuf> =
            files.iter().map(|p| (rollout::id(&name(p)).to_string(), p)).collect();
        let mut out = Vec::new();
        for path in &files {
            let Some(mut parent) = parents.get(path).cloned() else { continue };
            let is_subagent = parent.is_some();
            let mut root = path;
            let mut seen = HashSet::new();
            while let Some(up) = parent.as_ref().and_then(|id| by_id.get(id)).filter(|p| seen.insert(**p)) {
                root = up;
                parent = parents.get(*up).cloned().flatten();
            }
            // Without the session, nothing says what the subagent was for.
            if !is_subagent || root != path {
                out.push((path.clone(), is_subagent.then(|| root.clone())));
            }
        }
        // A session has to be there before what its subagents used.
        out.sort_by_key(|(_, parent)| parent.is_some());
        out
    }

    /// Takes in what OpenCode says. Its server can end at any moment, which is no error.
    pub(super) fn refresh_told(&mut self) -> Result<bool> {
        let server = match self.tools.as_ref().map(|t| t.opencode.running()) {
            Some(Ok(Some(server))) => server,
            _ => return Ok(false),
        };
        let whole = self.told.whole.is_none_or(|at| at.elapsed() > ALL);
        let Ok(sessions) = self.changed(&server, whole) else { return Ok(false) };
        let mut changed = false;
        // A subagent counts for its session, which has to be there first.
        let (roots, children): (Vec<&Value>, Vec<&Value>) =
            sessions.iter().partition(|s| s["parentID"].is_null());
        for session in roots.into_iter().chain(children) {
            let id = session["id"].as_str().unwrap_or_default();
            let updated = session["time"]["updated"].as_i64().unwrap_or(0);
            if self.told.read.get(id) == Some(&updated) {
                continue;
            }
            match self.take_in(&server, session, updated) {
                Ok(new) => changed |= new,
                // The index itself failed.
                Err(e) if e.is::<rusqlite::Error>() => return Err(e),
                Err(_) => continue,
            }
            self.told.read.insert(id.into(), updated);
        }
        if whole {
            let there: HashSet<&str> = sessions.iter().filter_map(|s| s["id"].as_str()).collect();
            let known: Vec<(i64, String)> = {
                let mut q = self.db.prepare("SELECT row, id FROM sessions WHERE tool = 'opencode'")?;
                q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?
            };
            for (row, _) in known.iter().filter(|(_, id)| !there.contains(id.as_str())) {
                self.forget(*row)?;
                changed = true;
            }
            self.told.whole = Some(Instant::now());
        }
        Ok(changed)
    }

    /// The sessions that changed since the last look, or all of them.
    fn changed(&self, server: &Server, whole: bool) -> Result<Vec<Value>> {
        let mut out: Vec<Value> = Vec::new();
        let mut path = format!("/api/session?limit={}", if whole { 200 } else { 20 });
        loop {
            let page = server.get(&path)?;
            let sessions = page["data"].as_array().context("unexpected list of sessions")?;
            let seen = |s: &Value| {
                let id = s["id"].as_str().unwrap_or_default();
                self.told.read.get(id).is_some_and(|at| s["time"]["updated"] == *at)
            };
            out.extend(sessions.iter().cloned());
            // They come with the last change first.
            if sessions.is_empty() || !whole && sessions.iter().any(seen) {
                return Ok(out);
            }
            let Some(next) = page["cursor"]["next"].as_str() else { return Ok(out) };
            path = format!("/api/session?cursor={}", encoded(next));
        }
    }

    fn take_in(&mut self, server: &Server, session: &Value, updated: i64) -> Result<bool> {
        let id = session["id"].as_str().context("a session without an id")?;
        if let Some(parent) = session["parentID"].as_str() {
            return self.take_in_subagent(server, id, parent);
        }
        let path = format!("opencode:{id}");
        let find = "SELECT row, offset, mark, updated_at FROM sessions WHERE path = ?";
        let known = self
            .db
            .query_row(find, [&path], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?))
            })
            .optional()?;
        // Read before dogwatch was closed.
        if known.as_ref().is_some_and(|(.., at)| *at == updated) {
            return Ok(false);
        }
        let (row, mut kept, mut mark) = match known {
            Some((row, kept, mark, _)) => (Some(row), kept, mark),
            None => (None, 0, String::new()),
        };

        // All that is slow comes before the index is locked.
        let mut pages = Vec::new();
        let start = mark.clone();
        loop {
            let from = if mark.is_empty() {
                format!("order=asc&limit={PAGE}")
            } else {
                format!("limit={PAGE}&cursor={}", encoded(&mark))
            };
            let page = server.get(&format!("/api/session/{}/message?{from}", encoded(id)))?;
            let messages = page["data"].as_array().context("unexpected messages")?.clone();
            let full = messages.len() >= PAGE && messages.iter().all(is_complete);
            let next = page["cursor"]["next"].as_str().unwrap_or_default().to_string();
            pages.push((messages, full.then(|| next.clone())));
            if !full || next.is_empty() {
                break;
            }
            mark = next;
        }

        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row = match row {
            Some(row) => row,
            None => {
                let sql = "INSERT INTO sessions(path, id, tool) VALUES (?, ?, 'opencode')";
                tx.execute(sql, params![path, id])?;
                tx.last_insert_rowid()
            }
        };
        let mark_now: String =
            tx.query_row("SELECT mark FROM sessions WHERE row = ?", [row], |r| r.get(0))?;
        if mark_now != start {
            // Another dogwatch was faster.
            return Ok(true);
        }
        let mut facts = Facts::read(&tx, row)?;
        let mut mark = start;
        for (messages, next) in &pages {
            let mut all = Vec::new();
            for message in messages {
                all.extend(said(message));
                if let Some(usage) = usage(message) {
                    add_usage(&tx, row, message["time"]["created"].as_i64(), &usage, false)?;
                }
            }
            if facts.prompt.is_empty()
                && let Some((_, text)) = all.iter().find(|(role, _)| *role == Role::User)
            {
                facts.prompt = one_line(text).chars().take(200).collect();
            }
            // The end can have changed since it was read. What is the same keeps its number, so that
            // what is chosen on screen stays chosen.
            let old: Vec<(i64, String, String)> = {
                let sql = "SELECT id, role, text FROM messages WHERE session = ? AND id > ? ORDER BY id";
                let mut q = tx.prepare_cached(sql)?;
                q.query_map([row, kept], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                    .collect::<Result<_, _>>()?
            };
            let same = old.iter().zip(&all).take_while(|(o, n)| o.1 == n.0.as_str() && o.2 == n.1).count();
            if let Some((first, ..)) = old.get(same) {
                tx.execute("DELETE FROM messages WHERE session = ? AND id >= ?", [row, *first])?;
            }
            add_messages(&tx, row, &all[same..])?;
            if let Some(next) = next {
                mark = next.clone();
                let last = "SELECT coalesce(max(id), 0) FROM messages WHERE session = ?";
                kept = tx.query_row(last, [row], |r| r.get(0))?;
            }
        }
        if let Some(title) = session["title"].as_str().map(one_line) {
            facts.title = title;
        }
        facts.cwd = session["location"]["directory"].as_str().unwrap_or(&facts.cwd).into();
        let last = pages.iter().flat_map(|(messages, _)| messages).rfind(|m| m["type"] == "assistant");
        let model = last.and_then(|m| m["model"]["id"].as_str()).or_else(|| session["model"]["id"].as_str());
        let effort = session["model"]["variant"].as_str().map(clean);
        let mode = session["agent"].as_str().or_else(|| last.and_then(|m| m["agent"].as_str()));
        facts.settings = Settings {
            model: model.map(clean).or(facts.settings.model),
            effort: effort.or(facts.settings.effort),
            mode: mode.map(clean).or(facts.settings.mode),
        };
        facts.updated_at = updated;
        facts.write(&tx, row, kept)?;
        tx.execute("UPDATE sessions SET mark = ? WHERE row = ?", params![mark, row])?;
        tx.commit()?;
        Ok(true)
    }

    /// The tokens of a subagent count for the session that it works for.
    fn take_in_subagent(&mut self, server: &Server, id: &str, parent: &str) -> Result<bool> {
        // A subagent of a subagent has a parent that is not in the index.
        let mut parent = parent.to_string();
        let row = loop {
            let sql = "SELECT row FROM sessions WHERE path = ?";
            let row =
                self.db.query_row(sql, [format!("opencode:{parent}")], |r| r.get::<_, i64>(0)).optional()?;
            if let Some(row) = row {
                break row;
            }
            let above = server.get(&format!("/api/session/{}", encoded(&parent)))?;
            parent = above["data"]["parentID"].as_str().context("its session is gone")?.into();
        };
        let mut path = format!("/api/session/{}/message?order=asc&limit={PAGE}", encoded(id));
        loop {
            let page = server.get(&path)?;
            let messages = page["data"].as_array().context("unexpected messages")?;
            let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for message in messages {
                if let Some(usage) = usage(message) {
                    add_usage(&tx, row, message["time"]["created"].as_i64(), &usage, true)?;
                }
            }
            tx.commit()?;
            match page["cursor"]["next"].as_str() {
                Some(next) if messages.len() >= PAGE => {
                    path =
                        format!("/api/session/{}/message?limit={PAGE}&cursor={}", encoded(id), encoded(next));
                }
                _ => return Ok(true),
            }
        }
    }
}

/// Whether nothing will change in a message any more.
fn is_complete(message: &Value) -> bool {
    !matches!(message["type"].as_str(), Some("assistant" | "shell"))
        || !message["time"]["completed"].is_null()
}

fn said(message: &Value) -> Vec<(Role, String)> {
    let text = |value: &Value| clean(value.as_str().unwrap_or_default());
    let mut out = match message["type"].as_str() {
        Some("user") => vec![(Role::User, text(&message["text"]))],
        // A command that you ran yourself.
        Some("shell") => vec![(Role::Tool, format!("shell  {}", text(&message["command"])))],
        Some("assistant") => {
            let parts = message["content"].as_array().into_iter().flatten();
            let part = |p: &Value| match p["type"].as_str()? {
                "text" => Some((Role::Assistant, text(&p["text"]))),
                "tool" => {
                    let call = json!({"name": p["name"], "input": p["state"]["input"]});
                    Some((Role::Tool, clean(&describe_tool(&call))))
                }
                _ => None,
            };
            parts.filter_map(part).collect()
        }
        _ => Vec::new(),
    };
    out.retain(|(_, text)| !text.is_empty());
    out
}

fn usage(message: &Value) -> Option<Usage> {
    let tokens = &message["tokens"];
    let count = |value: &Value| value.as_i64().unwrap_or(0).max(0);
    let tokens = Tokens {
        input: count(&tokens["input"]),
        // What the model thinks is paid for as output, as in the other tools.
        output: count(&tokens["output"]) + count(&tokens["reasoning"]),
        cache_write: count(&tokens["cache"]["write"]),
        cache_read: count(&tokens["cache"]["read"]),
    };
    let model = clean(message["model"]["id"].as_str().unwrap_or_default());
    (tokens.total() > 0).then_some(())?;
    Some(Usage { id: message["id"].as_str()?.into(), model, tokens })
}
