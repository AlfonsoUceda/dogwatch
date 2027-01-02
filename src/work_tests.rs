use super::*;
use serde_json::json;
use std::io::Write;

/// A made-up transcript, and a clock that goes on by a second with each line.
struct Session {
    dir: tempfile::TempDir,
    watcher: Watcher,
    wanted: Wanted,
    second: i64,
}

impl Session {
    fn new() -> Session {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("one.jsonl");
        fs::write(&path, "").unwrap();
        let wanted = Wanted { agents: vec![("one".into(), path)], ..Default::default() };
        Session { dir, watcher: Watcher::default(), wanted, second: 0 }
    }

    fn add(&mut self, file: &str, mut line: Value) {
        line["timestamp"] = at(self.second).into();
        self.second += 1;
        let path = self.dir.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
        writeln!(file, "{line}").unwrap();
    }

    fn says(&mut self, line: Value) {
        self.add("one.jsonl", line);
    }

    fn subagent(&mut self, id: &str, about: Value, lines: &[Value]) {
        for line in lines {
            self.add(&format!("one/subagents/agent-{id}.jsonl"), line.clone());
        }
        fs::create_dir_all(self.dir.path().join("one/subagents")).unwrap();
        fs::write(self.dir.path().join(format!("one/subagents/agent-{id}.meta.json")), about.to_string())
            .unwrap();
    }

    fn output(&self, name: &str) -> String {
        let path = self.dir.path().join(name);
        fs::write(&path, "").unwrap();
        path.to_str().unwrap().into()
    }

    fn work(&mut self) -> Work {
        self.watcher.look(&self.wanted).work["one"].clone()
    }
}

fn at(second: i64) -> String {
    chrono::DateTime::from_timestamp(second, 0).unwrap().to_rfc3339()
}

fn call(answer: &str, id: &str, name: &str, input: Value) -> Value {
    let content = json!([{"type": "tool_use", "id": id, "name": name, "input": input}]);
    json!({"type": "assistant",
        "message": {"id": answer, "stop_reason": "tool_use", "content": content}})
}

fn result(id: &str, about: Value) -> Value {
    let content = json!([{"type": "tool_result", "tool_use_id": id, "content": "ok"}]);
    json!({"type": "user", "toolUseResult": about, "message": {"content": content}})
}

fn end_of_turn(answer: &str) -> Value {
    let content = json!([{"type": "text", "text": "Done."}]);
    json!({"type": "assistant", "message": {"id": answer, "stop_reason": "end_turn", "content": content}})
}

fn ended(task: &str) -> String {
    format!(
        "<task-notification>\n<task-id>{task}</task-id>\n<status>completed</status>\n</task-notification>"
    )
}

fn what(jobs: &[Job]) -> Vec<&str> {
    jobs.iter().map(|j| j.what.as_str()).collect()
}

#[test]
fn a_tool_runs_from_its_call_to_its_result() {
    let mut s = Session::new();
    s.says(json!({"type": "user", "message": {"content": "Fix it"}}));
    s.says(call("m1", "t1", "Bash", json!({"command": "cargo test"})));
    s.says(call("m1", "t2", "Read", json!({"file_path": "src/a.rs"})));
    let work = s.work();
    assert_eq!(what(&work.calls), ["cargo test", "Read  src/a.rs"]);
    assert_eq!((work.calls[0].is_command, work.calls[0].since), (true, 1000));
    assert!(!work.calls[1].is_command && !work.over);
    s.says(result("t1", json!({})));
    assert_eq!(what(&s.work().calls), ["Read  src/a.rs"]);
    // The next answer means that nothing of the last one still runs, whatever is missing.
    s.says(end_of_turn("m2"));
    let work = s.work();
    assert!(work.calls.is_empty() && work.over && !work.left_running());
    assert_eq!(work.last, Some(4000));
}

#[test]
fn a_command_in_the_background_goes_on_after_the_turn() {
    let mut s = Session::new();
    for (shell, command) in [("b1", "npm run dev"), ("b2", "sleep 9")] {
        let output = s.output(shell);
        s.says(call(shell, shell, "Bash", json!({"command": command, "run_in_background": true})));
        s.says(result(shell, json!({"backgroundTaskId": shell, "backgroundOutputPath": output})));
    }
    s.says(end_of_turn("m3"));
    let work = s.work();
    assert_eq!(what(&work.shells), ["npm run dev", "sleep 9"]);
    assert!(work.left_running());
    // It says so itself when one ends, here or as the next message.
    s.says(json!({"type": "queue-operation", "operation": "enqueue", "content": ended("b2")}));
    assert_eq!(what(&s.work().shells), ["npm run dev"]);
    // Claude Code keeps the output only while the computer runs.
    fs::remove_file(s.dir.path().join("b1")).unwrap();
    assert!(!s.work().left_running());
}

#[test]
fn a_command_ends_when_claude_stops_it() {
    let mut s = Session::new();
    let output = s.output("b1");
    s.says(call("m1", "t1", "Bash", json!({"command": "npm run dev"})));
    s.says(result("t1", json!({"backgroundTaskId": "b1", "backgroundOutputPath": output})));
    s.says(call("m2", "t2", "TaskStop", json!({"task_id": "b1"})));
    assert!(s.work().shells.is_empty());
}

#[test]
fn an_interrupted_tool_does_not_run() {
    let mut s = Session::new();
    s.says(call("m1", "t1", "Bash", json!({"command": "sleep 100"})));
    let text = json!([{"type": "text", "text": "[Request interrupted by user]"}]);
    s.says(json!({"type": "user", "message": {"content": text}}));
    let work = s.work();
    assert!(work.calls.is_empty() && work.over);
}

#[test]
fn subagents_come_with_what_they_do_and_those_that_they_started() {
    let mut s = Session::new();
    for (id, task) in [("t1", "Find the callers"), ("t2", "Read the docs")] {
        s.says(call("m1", id, "Agent", json!({"description": task, "subagent_type": "Explore"})));
    }
    let asked = json!({"type": "user", "isSidechain": true, "message": {"content": "Look"}});
    let grep = call("s1", "u1", "Grep", json!({"pattern": "rounding"}));
    s.subagent("a1", json!({"toolUseId": "t1", "description": "x"}), &[asked.clone(), grep]);
    s.subagent("a2", json!({"toolUseId": "t2"}), std::slice::from_ref(&asked));
    let below = json!({"parentAgentId": "a1", "description": "Check one file", "agentType": "general"});
    s.subagent("a3", below, &[asked]);
    let work = s.work();
    let tasks: Vec<_> = work.subagents.iter().map(|a| (a.task.as_str(), a.depth)).collect();
    assert_eq!(tasks, [("Find the callers", 0), ("Check one file", 1), ("Read the docs", 0)]);
    assert_eq!(work.subagents[0].step.as_ref().unwrap().what, "Grep  rounding");
    assert_eq!((work.subagents[0].kind.as_str(), work.subagents[0].since), ("Explore", 0));
    assert_eq!(work.running(), 3);

    // Those below one that ended have ended too.
    s.says(result("t1", json!({})));
    assert_eq!(s.work().running(), 1);
    s.says(result("t2", json!({})));
    s.says(end_of_turn("m2"));
    let work = s.work();
    assert_eq!((work.running(), work.subagents.len()), (0, 3));
    // A new round takes their place.
    s.says(call("m3", "t9", "Agent", json!({"description": "Another"})));
    assert!(s.work().subagents.is_empty());
    s.subagent("a9", json!({"toolUseId": "t9"}), &[]);
    assert_eq!(s.work().subagents[0].task, "Another");
}

#[test]
fn a_subagent_in_the_background_ends_with_its_notice() {
    let mut s = Session::new();
    let output = s.output("a1.output");
    s.says(call("m1", "t1", "Agent", json!({"description": "Find them"})));
    s.subagent("a1", json!({"toolUseId": "t1"}), &[]);
    s.says(result("t1", json!({"isAsync": true, "agentId": "a1", "outputFile": output})));
    s.says(end_of_turn("m2"));
    let work = s.work();
    assert!(work.running() == 1 && work.over && !work.left_running());
    s.says(json!({"type": "user", "message": {"content": ended("a1")}}));
    assert_eq!(s.work().subagents[0].ended, Some(3000));
}

#[test]
fn reads_the_conversation_of_the_open_subagent_as_it_grows() {
    let mut s = Session::new();
    let asked = json!({"type": "user", "isSidechain": true, "message": {"content": "Find the callers"}});
    s.subagent("a1", json!({}), &[asked]);
    let path = s.dir.path().join("one/subagents/agent-a1.jsonl");
    s.wanted.open = Some(path.clone());
    let open = s.watcher.look(&s.wanted).open.unwrap();
    assert_eq!(open.messages, [(Role::User, "Find the callers".to_string())]);
    let mut said = end_of_turn("s1");
    said["isSidechain"] = true.into();
    s.subagent("a1", json!({}), &[said]);
    assert_eq!(s.watcher.look(&s.wanted).open.unwrap().messages.len(), 2);
    s.wanted.open = None;
    assert!(s.watcher.look(&s.wanted).open.is_none());
}

#[test]
fn an_agent_that_is_only_selected_is_read_if_it_had_subagents() {
    let mut s = Session::new();
    s.says(end_of_turn("m1"));
    s.wanted.selected = s.wanted.agents.pop();
    assert!(s.watcher.look(&s.wanted).work.is_empty());
    s.subagent("a1", json!({}), &[end_of_turn("s1")]);
    assert_eq!(s.watcher.look(&s.wanted).work.len(), 1);
}
