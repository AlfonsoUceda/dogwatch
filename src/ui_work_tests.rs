//! What an agent is busy with, on a screen with a made-up transcript.

use super::*;
use crate::transcript::work::{Seen, Watcher};
use serde_json::json;
use std::io::Write;

/// The first agent, with these lines at the end of its transcript, each with its age in seconds.
fn busy(state: Option<&str>, width: u16, lines: &[(i64, serde_json::Value)]) -> Screen {
    let mut s = Screen::new(width, 34, true, true);
    s.app.set_agents(Ok(vec![s.app.agents[0].clone()])).unwrap();
    s.first_is("working", "busy");
    let mut agents = s.app.agents.clone();
    agents[0].state = state.map(Into::into);
    if state.is_none() {
        agents[0].id = None;
    }
    s.app.set_agents(Ok(agents)).unwrap();
    add(&s, "refund.jsonl", lines);
    look(&mut s);
    s
}

fn add(s: &Screen, file: &str, lines: &[(i64, serde_json::Value)]) {
    let path = s._dir.path().join("projects/p").join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut file = fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
    for (ago, line) in lines {
        let mut line = line.clone();
        line["timestamp"] = (now() - Duration::seconds(*ago)).to_rfc3339().into();
        writeln!(file, "{line}").unwrap();
    }
}

/// What the event loop does after an event.
fn look(s: &mut Screen) -> Seen {
    let seen = Watcher::default().look(&s.app.wanted_work().unwrap());
    s.app.set_work(seen.clone()).unwrap();
    seen
}

fn call(answer: &str, id: &str, name: &str, input: serde_json::Value) -> serde_json::Value {
    let content = json!([{"type": "tool_use", "id": id, "name": name, "input": input}]);
    json!({"type": "assistant",
        "message": {"id": answer, "stop_reason": "tool_use", "content": content}})
}

fn result(id: &str, about: serde_json::Value) -> serde_json::Value {
    let content = json!([{"type": "tool_result", "tool_use_id": id, "content": "ok"}]);
    json!({"type": "user", "toolUseResult": about, "message": {"content": content}})
}

fn end_of_turn() -> serde_json::Value {
    let content = json!([{"type": "text", "text": "The server is up."}]);
    json!({"type": "assistant", "message": {"id": "end", "stop_reason": "end_turn", "content": content}})
}

fn server(ago: i64) -> Vec<(i64, serde_json::Value)> {
    let command = json!({"command": "npm run dev", "run_in_background": true});
    vec![(ago, call("m1", "t1", "Bash", command)), (ago, result("t1", json!({"backgroundTaskId": "b1"})))]
}

fn last(text: &str, start: &str) -> String {
    from_line(text, start).trim_end_matches(['\n', '━', '┹', '─']).lines().collect::<Vec<_>>().join("\n")
}

#[test]
fn says_which_command_runs_and_for_how_long() {
    let mut s =
        busy(Some("working"), 90, &[(130, call("m1", "t1", "Bash", json!({"command": "cargo test"})))]);
    let text = s.text();
    assert!(text.contains("claude ⠋ Running cargo test  2m 10s") && s.view.spinning, "{text}");
    // The list has it too, in place of the last step.
    assert!(text.lines().any(|l| l.starts_with("▌   cargo test  2m")), "{text}");
    s.app.now += Duration::seconds(1);
    assert!(s.text().contains("Running cargo test  2m 11s"));
    // The time stays when the command is too long.
    let long = json!({"command": "cargo test a_very_long_name_of_a_test_that_does_not_fit_in_the_pane"});
    add(&s, "refund.jsonl", &[(5, result("t1", json!({}))), (5, call("m2", "t2", "Bash", long))]);
    look(&mut s);
    let text = s.text();
    assert!(text.contains("…  6s"), "{text}");
}

#[test]
fn says_when_claude_is_thinking() {
    let asked = json!({"type": "user", "message": {"content": "Go on"}});
    let mut s = busy(Some("working"), 90, &[(0, end_of_turn()), (0, asked)]);
    s.app.now += Duration::seconds(25);
    let text = s.text();
    assert!(text.contains("claude ⠋ Thinking…  25s"), "{text}");
    // Nothing is known yet about an agent that has no transcript.
    s.app.set_work(Seen::default()).unwrap();
    assert!(s.text().contains("claude ⠋ Working…"));
}

#[test]
fn shows_the_commands_in_the_background_below_what_runs() {
    let mut lines = server(720);
    lines.push((3, call("m2", "t2", "Read", json!({"file_path": "src/a.rs"}))));
    let mut s = busy(Some("working"), 90, &lines);
    let text = s.text();
    let end = last(&text, "claude ⠋");
    assert!(end.starts_with("claude ⠋ Read  src/a.rs  3s\nBackground: npm run dev  12m 00s"), "{text}");
}

#[test]
fn a_finished_agent_says_what_it_left_running() {
    // Claude Code calls an agent done. In another terminal, only the transcript tells.
    for state in [Some("done"), None] {
        let mut lines = server(720);
        lines.push((600, end_of_turn()));
        let mut s = busy(state, 90, &lines);
        let text = s.text();
        assert!(text.contains("claude Finished. Still running: npm run dev  12m 00s"), "{text}");
        assert!(!text.contains("Working…") && !s.view.spinning, "{text}");
        assert!(!text.contains("1 working"), "{text}");
        assert!(text.contains("   running npm run dev  12m"), "{text}");
    }
}

#[test]
fn names_all_commands_that_are_left_when_they_need_lines_of_their_own() {
    let mut lines = server(720);
    lines.push((600, end_of_turn()));
    let mut s = busy(Some("done"), 76, &lines);
    let text = s.text();
    let end = last(&text, "claude Finished");
    assert!(end.starts_with("claude Finished. Still running:\nnpm run dev  12m 00s"), "{text}");
}

#[test]
fn an_agent_with_a_command_left_stays_in_the_list_and_asks_before_it_ends_it() {
    let mut lines = server(720);
    lines.push((600, end_of_turn()));
    let mut s = busy(Some("done"), 110, &lines);
    s.press(KeyCode::Char('x'));
    let text = s.text();
    assert!(text.contains("Remove fix-refund-rounding, and end npm run dev?"), "{text}");
    s.press(KeyCode::Esc);
    s.app.now += Duration::days(30);
    s.app.reload().unwrap();
    assert!(s.app.items.iter().any(|i| i.key == "refund"));
}

/// An agent that waits for two subagents, and the first has one of its own.
fn with_subagents() -> Screen {
    let agent = |id: &str, task: &str| {
        call("m1", id, "Agent", json!({"description": task, "subagent_type": "Explore"}))
    };
    let lines = [(190, agent("t1", "Find the callers")), (190, agent("t2", "Read the docs"))];
    let mut s = busy(Some("working"), 110, &lines);
    let about = |id: &str, about: serde_json::Value| {
        let folder = s._dir.path().join("projects/p/refund/subagents");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(format!("agent-{id}.meta.json")), about.to_string()).unwrap();
    };
    about("a1", json!({"toolUseId": "t1"}));
    about("a2", json!({"toolUseId": "t2"}));
    about("a3", json!({"parentAgentId": "a1", "description": "Check one file"}));
    let asked = |text: &str| json!({"type": "user", "isSidechain": true, "message": {"content": text}});
    let mut grep = call("s1", "u1", "Grep", json!({"pattern": "rounding"}));
    grep["isSidechain"] = true.into();
    add(&s, "refund/subagents/agent-a1.jsonl", &[(190, asked("List every caller.")), (4, grep)]);
    add(&s, "refund/subagents/agent-a2.jsonl", &[(190, asked("Sum up the docs."))]);
    add(&s, "refund/subagents/agent-a3.jsonl", &[(20, asked("Look at one file."))]);
    add(&s, "refund.jsonl", &[(142, result("t2", json!({})))]);
    look(&mut s);
    s
}

#[test]
fn shows_the_subagents_and_what_each_does() {
    let mut s = with_subagents();
    let text = s.text();
    let expected = "claude ⠋ Waiting for 2 subagents
● Find the callers  3m 10s
Grep  rounding
● Check one file  20s
Thinking…
✓ Read the docs  48s";
    assert!(last(&text, "claude ⠋").starts_with(expected), "{text}");
    assert!(text.contains("▌   2 subagents") && text.contains("s subagents"), "{text}");
}

#[test]
fn s_opens_one_subagent_after_the_other_and_esc_goes_back() {
    let mut s = with_subagents();
    s.press(KeyCode::Char('s'));
    look(&mut s);
    let text = s.text();
    assert!(text.contains("fix-refund-rounding › Find the callers"), "{text}");
    assert!(text.contains("Explore · subagent 1 of 3 · 3m 10s"), "{text}");
    // Claude is the one who asks here.
    assert!(text.contains("claude List every caller.") && !text.contains("you    "), "{text}");
    assert!(text.contains("agent  ⠋ Grep  rounding  4s") && s.view.spinning, "{text}");
    assert!(text.contains("s next subagent") && text.contains("esc back   "), "{text}");
    assert!(!text.contains("Refunds are a cent off"), "{text}");

    s.press(KeyCode::Char('s'));
    look(&mut s);
    assert!(s.text().contains("› Check one file"));
    s.press(KeyCode::Char('s'));
    look(&mut s);
    let text = s.text();
    assert!(text.contains("› Read the docs") && text.contains("finished after 48s"), "{text}");
    assert!(text.contains("claude Sum up the docs.") && !s.view.spinning, "{text}");
    s.press(KeyCode::Char('s'));
    assert!(s.text().contains("› Find the callers"));

    s.press(KeyCode::Esc);
    let text = s.text();
    assert!(text.contains("Refunds are a cent off") && !text.contains("›"), "{text}");
    // It started in the list, so that has the keys again.
    assert!(!s.app.reading);
}

#[test]
fn esc_goes_back_to_the_agent_after_scrolling_too() {
    let mut s = with_subagents();
    s.press(KeyCode::Enter);
    s.press(KeyCode::Char('s'));
    look(&mut s);
    s.press(KeyCode::Left);
    assert!(s.app.selection.is_some());
    assert!(matches!(s.press(KeyCode::Esc), Action::None));
    let text = s.text();
    assert!(text.contains("Refunds are a cent off") && !text.contains("›"), "{text}");
    assert!(s.app.reading);
}

#[test]
fn a_subagent_leaves_the_screen_with_its_agent() {
    let mut s = with_subagents();
    s.press(KeyCode::Char('s'));
    s.press(KeyCode::Char('r'));
    assert!(s.app.subagent.is_none() && s.app.chatting());
    s.press(KeyCode::Esc);
    s.press(KeyCode::Char('s'));
    s.app.set_agents(Ok(vec![])).unwrap();
    assert!(s.app.subagent.is_none());
}

#[test]
fn a_subagent_stays_open_after_claude_went_on() {
    let mut s = with_subagents();
    s.press(KeyCode::Char('s'));
    add(&s, "refund.jsonl", &[(2, result("t1", json!({}))), (1, end_of_turn())]);
    s.first_is("done", "idle");
    look(&mut s);
    let text = s.text();
    assert!(text.contains("› Find the callers") && text.contains("finished after 3m 08s"), "{text}");
    assert!(text.contains("s next subagent"), "{text}");
}

#[test]
fn a_permission_shows_below_the_conversation_of_a_subagent() {
    let mut s = with_subagents();
    s.press(KeyCode::Char('s'));
    let mut agents = s.app.agents.clone();
    agents[0].state = Some("blocked".into());
    agents[0].waiting_for = Some("permission prompt".into());
    s.app.set_agents(Ok(agents)).unwrap();
    let text = s.text();
    assert!(text.contains("› Find the callers") && text.contains("! Waiting for permission"), "{text}");
}
