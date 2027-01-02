use crate::fake;
use crate::index::{Index, Session};
use crate::tool::{Tool, Tools};
use crate::transcript::Role;
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

const ID: &str = "01a2d391-e88d-7980-b467-9590b6784bf4";

fn index(dir: &Path, tools: Tools) -> Index {
    Index::open(&dir.join("i.db"), &dir.join("projects")).unwrap().with_tools(tools)
}

fn codex(home: &Path) -> Tools {
    let mut tools = Tools::from("/no/such/claude");
    tools.codex = crate::codex::Codex::new("/no/such/codex".into(), Some(home.into()));
    tools
}

fn write(home: &Path, id: &str, lines: &[Value]) -> PathBuf {
    let folder = home.join("sessions/2026/12/31");
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join(format!("rollout-2026-12-31T10-00-00-{id}.jsonl"));
    let mut file = fs::OpenOptions::new().create(true).append(true).open(&path).unwrap();
    for line in lines {
        let mut line = line.clone();
        line["timestamp"] = json!("2026-12-31T10:00:00.000Z");
        writeln!(file, "{line}").unwrap();
    }
    path
}

fn meta(cwd: &str, source: Value) -> Value {
    json!({"type": "session_meta", "payload": {"cwd": cwd, "source": source, "git": {"branch": "main"}}})
}

fn said(role: &str, text: &str) -> Value {
    let kind = if role == "user" { "input_text" } else { "output_text" };
    json!({"type": "response_item", "payload": {"type": "message", "role": role, "content": [{"type": kind, "text": text}]}})
}

fn tokens(thread: &str, sum: i64) -> Value {
    json!({"type": "token_usage_record", "payload": {"thread_id": thread, "model": "made-up",
        "usage": {"input_tokens": 100, "cached_input_tokens": 60, "output_tokens": 5}, "thread_token_usage": {"total_tokens": sum}}})
}

fn messages(index: &Index, session: &Session) -> Vec<(Role, String)> {
    index.messages(session.row, None).unwrap().into_iter().map(|m| (m.role, m.text)).collect()
}

fn used(index: &Index, session: &Session) -> i64 {
    let sum = "SELECT sum(input + output + cache_write + cache_read) FROM usage WHERE session = ?";
    index.db.query_row(sum, [session.row], |r| r.get(0)).unwrap()
}

#[test]
fn reads_the_conversations_of_codex() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("codex");
    let call = |name: &str, input: Value| json!({"type": "response_item", "payload": {"type": "function_call", "name": name, "arguments": input.to_string()}});
    write(
        &home,
        ID,
        &[
            meta("/work/shop", json!("cli")),
            json!({"type": "turn_context", "payload": {"cwd": "/work/shop", "model": "made-up", "effort": "high",
            "collaboration_mode": {"mode": "default"}, "approval_policy": "on-request"}}),
            said("user", "<environment_context>\n  <cwd>/work/shop</cwd>\n</environment_context>"),
            said("user", "Fix the \u{1b}[31mrounding"),
            json!({"type": "something_new", "payload": {}}),
            call("exec_command", json!({"cmd": "cargo test"})),
            call(
                "exec_command",
                json!({"cmd": "apply_patch <<'EOF'\n*** Begin Patch\n*** Update File: src/a.rs\n-x\n+y\n*** End Patch\nEOF"}),
            ),
            said("assistant", "Rounded once."),
            tokens(ID, 105),
        ],
    );
    let mut index = index(dir.path(), codex(&home));
    index.refresh().unwrap();
    let session = index.by_id(ID).unwrap().unwrap();
    assert_eq!(
        (session.tool, session.cwd.as_str(), session.branch.as_str()),
        (Tool::Codex, "/work/shop", "main")
    );
    assert_eq!(session.title, "Fix the rounding");
    let expected = [
        (Role::User, "Fix the rounding"),
        (Role::Tool, "shell  cargo test"),
        (Role::Tool, "apply_patch  src/a.rs"),
        (Role::Assistant, "Rounded once."),
    ];
    assert_eq!(messages(&index, &session), expected.map(|(r, t)| (r, t.to_string())));
    assert!(index.messages(session.row, None).unwrap().iter().all(|m| m.tool == Tool::Codex));
    assert_eq!(index.search("rounded").unwrap().len(), 1);

    // It goes on in another folder, in plan mode, and gets a name.
    write(
        &home,
        ID,
        &[
            json!({"type": "event_msg", "payload": {"type": "thread_settings_applied",
            "thread_settings": {"cwd": "/work/blog", "collaboration_mode": {"mode": "plan"}}}}),
            json!({"type": "event_msg", "payload": {"type": "thread_name_updated", "thread_name": "Rounding"}}),
            said("user", "And the blog"),
        ],
    );
    assert!(index.refresh().unwrap());
    let session = index.by_id(ID).unwrap().unwrap();
    assert_eq!((session.cwd.as_str(), session.title.as_str()), ("/work/blog", "Rounding"));
    assert_eq!(messages(&index, &session).len(), 5);
}

#[test]
fn a_session_stays_one_when_codex_archives_it_and_goes_when_it_is_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("codex");
    let path = write(&home, ID, &[meta("/work/shop", json!("cli")), said("user", "Fix it")]);
    let mut index = index(dir.path(), codex(&home));
    index.refresh().unwrap();
    let archived = home.join("archived_sessions");
    fs::create_dir_all(&archived).unwrap();
    let moved = archived.join(path.file_name().unwrap());
    fs::rename(&path, &moved).unwrap();
    index.refresh().unwrap();
    let found = index.search("fix").unwrap();
    assert_eq!(found.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), [ID]);
    fs::remove_file(moved).unwrap();
    index.refresh().unwrap();
    assert!(index.search("").unwrap().is_empty());
}

#[test]
fn a_subagent_counts_for_its_session() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("codex");
    let child = "01a2d391-0000-7980-b467-9590b6784bf4";
    let spawned = json!({"subagent": {"thread_spawn": {"parent_thread_id": ID}}});
    write(&home, child, &[meta("/work/shop", spawned), said("user", "Look around"), tokens(child, 105)]);
    write(&home, ID, &[meta("/work/shop", json!("cli")), said("user", "Fix it"), tokens(ID, 105)]);
    let mut index = index(dir.path(), codex(&home));
    index.refresh().unwrap();
    let found = index.search("").unwrap();
    assert_eq!(found.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["Fix it"]);
    assert_eq!(used(&index, &found[0]), 2 * 105);
}

fn message(id: &str, kind: &str, text: &str, done: bool) -> Value {
    let time = json!({"created": 1_798_700_000_000i64, "completed": done.then_some(1_798_700_001_000i64)});
    if kind == "user" {
        return json!({"id": id, "type": "user", "text": text, "time": time});
    }
    json!({"id": id, "type": "assistant", "time": time, "agent": "plan", "model": {"id": "made-up"},
        "tokens": {"input": 10, "output": 2, "reasoning": 3, "cache": {"read": 100, "write": 0}},
        "content": [{"type": "text", "text": text},
            {"type": "tool", "name": "shell", "state": {"input": {"command": "make"}}}]})
}

#[test]
fn reads_the_conversations_of_opencode() {
    use std::sync::{Arc, Mutex};
    let dir = tempfile::tempdir().unwrap();
    let state = Arc::new(Mutex::new((
        1,
        vec![message("m1", "user", "Fix the rounding", true), message("m2", "assistant", "Half", false)],
    )));
    let shared = state.clone();
    let fake = fake::OpenCode::new(move |what, _| {
        let (updated, messages) = shared.lock().unwrap().clone();
        let path = what.strip_prefix("GET ")?;
        Some(if path.starts_with("/api/session?") {
            let list = if updated == 0 {
                json!([])
            } else {
                json!([{"id": "ses_1", "title": "Rounding", "agent": "plan", "location": {"directory": "/work/shop"}, "time": {"updated": updated}}])
            };
            json!({"data": list, "cursor": {}})
        } else if path.starts_with("/api/session/ses_1/message?") {
            // The cursor is how many were read.
            let from = path.split_once("cursor=").map_or(0, |(_, n)| n.parse().unwrap());
            let page: Vec<Value> = messages.iter().skip(from).take(50).cloned().collect();
            let next = from + page.len();
            json!({"data": page, "cursor": {"next": next.to_string()}})
        } else {
            return None;
        })
    });
    let mut tools = Tools::from("/no/such/claude");
    tools.opencode = fake.tool();
    let mut index = index(dir.path(), tools);
    assert!(index.refresh().unwrap());
    let session = index.by_id("ses_1").unwrap().unwrap();
    assert_eq!(
        (session.tool, session.cwd.as_str(), session.title.as_str()),
        (Tool::OpenCode, "/work/shop", "Rounding")
    );
    let text = |index: &Index| messages(index, &session).into_iter().map(|(_, t)| t).collect::<Vec<_>>();
    assert_eq!(text(&index), ["Fix the rounding", "Half", "shell  make"]);

    // The answer grows, and the message before it keeps its number.
    let first = index.messages(session.row, None).unwrap()[0].id;
    *state.lock().unwrap() = (
        2,
        vec![message("m1", "user", "Fix the rounding", true), message("m2", "assistant", "Half done", true)],
    );
    assert!(index.refresh().unwrap());
    assert_eq!(text(&index), ["Fix the rounding", "Half done", "shell  make"]);
    assert_eq!(index.messages(session.row, None).unwrap()[0].id, first);
    // The tokens of an answer count once.
    assert_eq!(used(&index, &session), 115);

    // A long one comes in pages, and what was read is not asked for again.
    let many: Vec<Value> =
        (0..120).map(|i| message(&format!("n{i}"), "user", &format!("Number {i}"), true)).collect();
    let mut all = state.lock().unwrap().1.clone();
    all.extend(many);
    *state.lock().unwrap() = (3, all.clone());
    index.refresh().unwrap();
    assert_eq!(text(&index).len(), 123);
    all.push(message("last", "user", "The last one", true));
    *state.lock().unwrap() = (4, all);
    let before = fake.asked("GET /api/session/ses_1/message").len();
    index.refresh().unwrap();
    assert_eq!(fake.asked("GET /api/session/ses_1/message").len(), before + 1);
    assert_eq!((text(&index).len(), text(&index).last().unwrap().as_str()), (124, "The last one"));
    // Nothing changed, so nothing is read.
    assert!(!index.refresh().unwrap());
    assert_eq!(fake.asked("GET /api/session/ses_1/message").len(), before + 1);

    // While the server is off, the index keeps what it has. A session that was deleted goes.
    let mut off = self::index(dir.path(), Tools::from("/no/such/claude"));
    off.refresh().unwrap();
    assert_eq!(off.search("").unwrap().len(), 1);
    state.lock().unwrap().0 = 0;
    let mut tools = Tools::from("/no/such/claude");
    tools.opencode = fake.tool();
    let mut again = self::index(dir.path(), tools);
    again.refresh().unwrap();
    assert!(again.search("").unwrap().is_empty());
}
