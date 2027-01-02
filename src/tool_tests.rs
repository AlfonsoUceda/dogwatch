//! The screens with agents of several tools, and what goes to which of them.

use super::*;
use crate::app::{Action, App};
use crate::fake;
use crate::index::Index;
use crate::ui::{View, draw};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::{Value, json};
use std::fs;

struct Screen {
    _dir: tempfile::TempDir,
    app: App,
}

fn agent(tool: Tool, id: &str, state: &str) -> Agent {
    Agent {
        tool,
        id: Some(id.into()),
        session_id: Some(id.into()),
        name: Some(format!("work-of-{id}")),
        cwd: "/work/shop".into(),
        kind: tool.name().into(),
        state: Some(state.into()),
        ..Default::default()
    }
}

impl Screen {
    /// One session of Codex in the history, and the three tools installed.
    fn new() -> Screen {
        let dir = tempfile::tempdir().unwrap();
        let sessions = dir.path().join("codex/sessions");
        fs::create_dir_all(&sessions).unwrap();
        let id = "01a2d391-e88d-7980-b467-9590b6784bf4";
        let lines = [
            json!({"type": "session_meta", "payload": {"cwd": "/work/shop", "source": "cli"}}),
            json!({"type": "turn_context", "payload": {"cwd": "/work/blog", "model": "made-up",
                "collaboration_mode": {"mode": "default"}}}),
            json!({"type": "response_item", "payload": {"type": "message", "role": "user",
                "content": [{"type": "input_text", "text": "Fix the rounding"}]}}),
            json!({"type": "response_item", "payload": {"type": "message", "role": "assistant",
                "content": [{"type": "output_text", "text": "Rounded once."}]}}),
        ];
        let at = chrono::Utc::now().to_rfc3339();
        let text = |mut line: Value| {
            line["timestamp"] = json!(at);
            format!("{line}\n")
        };
        let text: String = lines.into_iter().map(text).collect();
        fs::write(sessions.join(format!("rollout-x-{id}.jsonl")), text).unwrap();
        let mut tools = Tools::from("/no/such/claude");
        tools.codex = Codex::new("/no/such/codex".into(), Some(dir.path().join("codex")));
        let index = Index::open(&dir.path().join("i.db"), &dir.path().join("projects")).unwrap();
        let mut index = index.with_tools(tools.clone());
        index.refresh().unwrap();
        let mut app = App::new(tools, index, "/home/me".into(), "/work/shop".into());
        app.installed = Tool::ALL.to_vec();
        app.indexing = false;
        Screen { _dir: dir, app }
    }

    fn list(&mut self, agents: Vec<Agent>) {
        self.app.set_listing(Listing { agents, failed: Vec::new() }).unwrap();
    }

    fn text(&mut self) -> String {
        let mut terminal = Terminal::new(TestBackend::new(110, 24)).unwrap();
        terminal.draw(|f| draw(f, &mut self.app, &mut View::default())).unwrap();
        let buffer = terminal.backend().buffer();
        let rows = buffer.content.chunks(buffer.area.width as usize);
        rows.map(|r| r.iter().map(|c| c.symbol()).collect::<String>() + "\n").collect()
    }

    fn press(&mut self, code: KeyCode) -> Action {
        self.app.key(KeyEvent::new(code, KeyModifiers::NONE), 10, 0).unwrap()
    }

    fn write(&mut self, text: &str) {
        text.chars().for_each(|c| drop(self.press(KeyCode::Char(c))));
    }
}

const CODEX: &str = "01a2d391-e88d-7980-b467-9590b6784bf4";

#[test]
fn a_conversation_names_the_tool_that_speaks() {
    let mut s = Screen::new();
    s.list(vec![agent(Tool::Codex, CODEX, "done")]);
    let text = s.text();
    assert!(text.contains("codex  Rounded once."), "{text}");
    assert!(text.contains("made-up · default mode") && text.contains("c Codex"), "{text}");
    // Its daemon says where it began, and the history where it is.
    assert!(text.contains("/work/blog") && !text.contains("/work/shop"), "{text}");
    let Action::Open(tool, key, Some(past)) = s.press(KeyCode::Char('c')) else { panic!("did not open") };
    assert_eq!((tool, key.as_str(), past.cwd.as_str()), (Tool::Codex, CODEX, "/work/blog"));
}

#[test]
fn a_waiting_agent_names_its_tool_in_the_list() {
    let mut s = Screen::new();
    let mut asks = agent(Tool::OpenCode, "ses_1", "blocked");
    asks.waiting_for = Some("permission prompt".into());
    let mut own = agent(Tool::Claude, "a1", "blocked");
    own.waiting_for = Some("permission prompt".into());
    s.list(vec![asks, own]);
    let text = s.text();
    let named = |tool: &str| {
        text.lines().any(|l| l.contains("permission · shop ") && l.split('┃').next().unwrap().contains(tool))
    };
    assert!(named("OpenCode") && !named("Claude"), "{text}");
    assert!(text.contains("Only OpenCode can show what it asks."), "{text}");
}

#[test]
fn a_failed_agent_says_why_where_it_has_no_logs() {
    let mut s = Screen::new();
    let mut failed = agent(Tool::OpenCode, "ses_1", "failed");
    failed.problem = Some("No more credit".into());
    s.list(vec![failed]);
    let text = s.text();
    assert!(text.contains("No more credit") && !text.contains("logs"), "{text}");
    assert!(matches!(s.press(KeyCode::Char('l')), Action::None));
    assert!(s.text().contains("keeps no logs"));
}

#[test]
fn a_new_agent_can_be_of_each_tool_that_is_installed() {
    let mut s = Screen::new();
    s.app.installed = vec![Tool::Claude, Tool::Codex];
    s.press(KeyCode::Char('n'));
    s.write("Fix it");
    assert!(s.text().contains("Claude Code in /work/shop"));
    s.press(KeyCode::BackTab);
    let text = s.text();
    assert!(text.contains("Codex in /work/shop") && text.contains("shift+tab tool"), "{text}");
    let Action::Start(task) = s.press(KeyCode::Enter) else { panic!("did not start") };
    assert_eq!((task.tool, task.prompt.as_str()), (Tool::Codex, "Fix it"));
    // A failed start keeps the tool with the prompt.
    s.app.launched(task, Err(anyhow::anyhow!("no room.")));
    s.press(KeyCode::Char('n'));
    assert!(s.text().contains("Codex in /work/shop"));
    s.press(KeyCode::Esc);

    let mut one = Screen::new();
    one.app.installed = vec![Tool::Claude];
    one.press(KeyCode::Char('n'));
    let text = one.text();
    assert!(text.contains(" in /work/shop") && !text.contains("Claude Code in"), "{text}");
    assert!(!text.contains("shift+tab"), "{text}");
}

#[test]
fn each_tool_has_its_own_modes() {
    let mut s = Screen::new();
    s.list(vec![agent(Tool::Codex, CODEX, "done")]);
    s.press(KeyCode::BackTab);
    let text = s.text();
    assert!(
        text.contains("✓ default mode") && text.contains("plan mode") && !text.contains("manual"),
        "{text}"
    );
    s.press(KeyCode::Down);
    let Action::Switch { tool, to, .. } = s.press(KeyCode::Enter) else { panic!("did not switch") };
    assert_eq!((tool, to), (Tool::Codex, Mode::Plan));
}

#[test]
fn a_tool_that_fails_does_not_hide_the_others() {
    let mut s = Screen::new();
    let all = vec![agent(Tool::Claude, "a1", "working"), agent(Tool::Codex, "t1", "working")];
    s.list(all);
    let failed = vec![(Tool::Codex, "Codex: it did not answer".to_string())];
    s.app.set_listing(Listing { agents: vec![agent(Tool::Claude, "a1", "done")], failed }).unwrap();
    let text = s.text();
    assert!(text.contains("Codex: it did not answer"), "{text}");
    assert!(text.contains("work-of-a1") && text.contains("work-of-t1"), "{text}");
}

#[test]
fn nothing_is_asked_of_a_tool_that_is_turned_off() {
    let listing = Tools::from("/no/such/claude").list();
    assert!(listing.agents.is_empty());
    assert_eq!(listing.failed.iter().map(|(t, _)| *t).collect::<Vec<_>>(), [Tool::Claude]);
}

fn daemon(status: &'static str) -> fake::Codex {
    fake::Codex::new(move |method, _| {
        let now = chrono::Utc::now().timestamp();
        let result: Value = match method {
            "thread/list" => json!({"data": [{"id": "t1", "cwd": "/", "createdAt": 1, "updatedAt": now,
                "status": {"type": status, "activeFlags": []}}]}),
            "thread/resume" => json!({"cwd": "/", "model": "made-up"}),
            "thread/turns/list" => json!({"data": [{"id": "u", "status": "completed"}]}),
            _ => json!({}),
        };
        (result, Vec::new())
    })
}

fn tools(daemon: &fake::Codex) -> Tools {
    let mut tools = Tools::from("/no/such/claude");
    tools.codex = daemon.tool();
    tools
}

#[test]
fn only_an_agent_that_finished_leaves_the_list() {
    let name = String::from("t1");
    let of = Removal { tool: Tool::Codex, id: name.clone(), key: name.clone(), name, transcript: None };
    let busy = daemon("active");
    assert!(tools(&busy).remove(&of, None).is_err());
    assert!(busy.asked("thread/archive").is_empty());
    let idle = daemon("idle");
    tools(&idle).remove(&of, None).unwrap();
    assert_eq!(idle.asked("thread/archive"), [json!({"threadId": "t1"})]);
}

#[test]
fn a_past_session_goes_on_with_its_next_message() {
    let answer = Answer::past(Tool::Codex, "t1".into(), "go on".into());
    let none = String::new;
    let (row, updated_at, cwd) = (1, 0, "/".to_string());
    let past =
        Session { row, id: "t1".into(), cwd, branch: none(), title: none(), updated_at, tool: Tool::Codex };
    let idle = daemon("idle");
    tools(&idle).deliver(&answer, Some(&past)).unwrap();
    // One that left the list comes back.
    assert_eq!(idle.asked("thread/unarchive").len(), 1);
    assert_eq!(idle.asked("turn/start")[0]["input"][0]["text"], "go on");
}

#[test]
fn a_tool_that_is_not_installed_is_nowhere_on_screen() {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("codex");
    fs::write(&program, "").unwrap();
    let all = |codex: &Path| Tools {
        claude: "/no/such/claude".into(),
        opencode: OpenCode { program: "/no/such/opencode".into(), service: Some("/made/up".into()) },
        codex: Codex::new(codex.into(), Some("/made/up".into())),
    };
    // The files of a tool can still be there when it is gone.
    let tools = all(&program).only_installed();
    assert_eq!(tools.installed(), [Tool::Codex]);
    assert!(tools.codex.is_on() && !tools.opencode.is_on());
    // Without any, what is wrong with Claude Code has to show.
    assert_eq!(all(Path::new("/no/such/codex")).only_installed().installed(), [Tool::Claude]);

    let mut s = Screen::new();
    s.app.installed = vec![Tool::Codex];
    for key in [None, Some('?'), Some('x'), Some('h'), Some('x'), Some('n')] {
        key.map(|k| s.press(KeyCode::Char(k)));
        let text = s.text();
        assert!(!text.contains("Claude") && !text.contains("OpenCode"), "{text}");
        assert!(!text.contains("ask your history") && !text.contains("a ask"), "{text}");
        assert!(!text.contains("shift+tab tool") && !text.contains("logs"), "{text}");
    }
}

#[test]
fn the_history_of_a_tool_that_is_not_installed_is_left_out() {
    let s = Screen::new();
    let index = s.app.index;
    assert_eq!((index.search("rounding").unwrap().len(), index.sessions().unwrap().len()), (1, 1));
    let index = index.only(&[Tool::Claude, Tool::OpenCode]);
    assert!(index.search("").unwrap().is_empty() && index.sessions().unwrap().is_empty());
    assert!(index.usage().unwrap().is_empty() && index.by_id(CODEX).unwrap().is_none());
    // It was not deleted, for when the tool is back.
    assert_eq!(index.only(&[Tool::Codex]).sessions().unwrap().len(), 1);
}
