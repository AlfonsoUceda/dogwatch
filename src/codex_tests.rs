use super::*;
use crate::agents::Phase;
use crate::fake;

fn thread(id: &str, status: Value) -> Value {
    let now = chrono::Utc::now().timestamp();
    json!({"id": id, "preview": format!("Prompt of {id}"), "name": null, "cwd": "/work/shop", "status": status,
        "createdAt": 5, "updatedAt": now, "parentThreadId": null, "ephemeral": false})
}

fn waiting() -> Value {
    json!({"type": "active", "activeFlags": ["waitingOnApproval"]})
}

/// A daemon with one agent that asks, which repeats `said` to who joins it.
fn asking(said: Vec<Value>) -> fake::Codex {
    fake::Codex::new(move |method, params| match method {
        "thread/list" => (json!({"data": [thread("t1", waiting())]}), vec![]),
        "thread/resume" => {
            assert_eq!(params["excludeTurns"], true);
            (json!({"cwd": "/work/shop", "model": "made-up", "reasoningEffort": "high"}), said.clone())
        }
        "thread/turns/list" => (json!({"data": [{"id": "turn", "status": "inProgress"}]}), vec![]),
        _ => (json!({}), vec![]),
    })
}

fn asks(method: &str, mut params: Value) -> Value {
    params["threadId"] = json!("t1");
    params["turnId"] = json!("turn");
    params["itemId"] = json!("i1");
    json!({"id": 7, "method": method, "params": params})
}

fn request_of(fake: &fake::Codex) -> Request {
    let agents = fake.tool().list().unwrap();
    assert_eq!(agents[0].phase(), Phase::NeedsInput);
    agents[0].request.clone().expect("no request")
}

#[test]
fn lists_what_is_at_work_and_how_the_others_ended() {
    let fake = fake::Codex::new(|method, params| {
        let idle = || json!({"type": "notLoaded"});
        let mut old = thread("old", idle());
        old["updatedAt"] = json!(1000);
        let mut child = thread("child", waiting());
        child["parentThreadId"] = json!("parent");
        let mut aside = thread("aside", idle());
        aside["ephemeral"] = json!(true);
        let result = match method {
            "thread/list" => json!({"data": [thread("busy", json!({"type": "active", "activeFlags": []})),
                thread("done", idle()), thread("failed", json!({"type": "systemError"})), thread("stopped", idle()),
                thread("parent", json!({"type": "active", "activeFlags": []})), child, aside, old]}),
            "thread/turns/list" => match params["threadId"].as_str().unwrap() {
                "done" => json!({"data": [{"id": "x", "status": "completed"}]}),
                "failed" => json!({"data": [{"id": "x", "status": "failed",
                    "error": {"message": r#"{"error": {"message": "No more credit"}}"#}}]}),
                _ => json!({"data": [{"id": "x", "status": "interrupted"}]}),
            },
            "thread/resume" => {
                let asked = json!({"id": 1, "method": "item/commandExecution/requestApproval",
                    "params": {"threadId": "child", "turnId": "u", "itemId": "i", "command": "make"}});
                return (json!({"cwd": "/work/shop"}), vec![asked]);
            }
            _ => json!({}),
        };
        (result, vec![])
    });
    let tool = fake.tool();
    let agents = tool.list().unwrap();
    let all: Vec<_> = agents.iter().map(|a| (a.id.as_deref().unwrap(), a.phase())).collect();
    assert_eq!(
        all,
        [
            ("busy", Phase::Working),
            ("done", Phase::Done),
            ("failed", Phase::Failed),
            ("stopped", Phase::Stopped),
            ("parent", Phase::NeedsInput)
        ]
    );
    assert_eq!(agents[0].name.as_deref(), Some("Prompt of busy"));
    assert_eq!(agents[2].problem.as_deref(), Some("No more credit"));
    // What a subagent asks is asked by the agent that it works for.
    assert_eq!(agents[4].request.as_ref().unwrap().session_id, "parent");
    // How an agent ended is asked once.
    tool.list().unwrap();
    assert_eq!(fake.asked("thread/turns/list").len(), 3);
}

#[test]
fn looking_without_a_daemon_finds_nothing_and_starts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let tool = Codex::new("/no/such/codex".into(), Some(dir.path().into()));
    assert!(tool.list().unwrap().is_empty());
    assert!(tool.start("/work", "hi").unwrap_err().to_string().contains("/no/such/codex"));
}

/// A Mac allows about 100 letters in the path of a socket.
#[test]
fn a_folder_with_a_long_path_has_no_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let tool = Codex::new("/no/such/codex".into(), Some(dir.path().join("long".repeat(40))));
    assert!(tool.list().unwrap().is_empty());
}

#[test]
fn a_command_is_shown_with_all_that_comes_with_it() {
    let ask = asks(
        "item/commandExecution/requestApproval",
        json!({
        "command": "/bin/bash -lc 'make deploy'", "reason": "Deploys", "cwd": "/work/shop", "startedAtMs": 1,
        "proposedExecpolicyAmendment": ["make"], "availableDecisions": ["accept"], "kind": "command",
        "networkApprovalContext": {"host": "example.invalid"}}),
    );
    let fake = asking(vec![ask]);
    let request = request_of(&fake);
    let (title, body) = crate::reply::describe(&request);
    assert_eq!(title, "Wants to run a command");
    assert!(body.starts_with("make deploy\n") && body.contains("example.invalid"), "{body}");
    // The folder of the agent is on screen already. Another one is not.
    assert!(!body.contains("/work/shop"), "{body}");
    let ask = asks("item/commandExecution/requestApproval", json!({"command": "ls", "cwd": "/etc"}));
    assert!(crate::reply::describe(&request_of(&asking(vec![ask]))).1.contains("/etc"));

    fake.tool().answer(&request, &Decision::Allow).unwrap();
    assert_eq!(fake.asked("answer"), [json!({"id": 7, "result": {"decision": "accept"}})]);
}

#[test]
fn a_no_can_say_what_to_do_instead() {
    let fake = asking(vec![asks("item/commandExecution/requestApproval", json!({"command": "rm x"}))]);
    fake.tool().answer(&request_of(&fake), &Decision::Deny(Some("use make".into()))).unwrap();
    assert_eq!(fake.asked("answer"), [json!({"id": 7, "result": {"decision": "decline"}})]);
    let steer = &fake.asked("turn/steer")[0];
    assert_eq!((&steer["expectedTurnId"], &steer["input"][0]["text"]), (&json!("turn"), &json!("use make")));
}

#[test]
fn allows_only_what_was_on_screen() {
    let seen =
        request_of(&asking(vec![asks("item/commandExecution/requestApproval", json!({"command": "ls"}))]));
    let other = asking(vec![asks("item/commandExecution/requestApproval", json!({"command": "rm -r ."}))]);
    assert!(
        other.tool().answer(&seen, &Decision::Allow).unwrap_err().to_string().contains("already answered")
    );
    assert!(other.asked("answer").is_empty());
    let silent = asking(vec![]);
    assert!(silent.tool().answer(&seen, &Decision::Allow).is_err());
}

#[test]
fn a_change_of_files_shows_its_lines() {
    let started = json!({"method": "item/started", "params": {"threadId": "t1", "item": {"id": "i1", "changes": [
        {"path": "/work/new.txt", "kind": {"type": "add"}, "diff": "one\ntwo\n"},
        {"path": "/work/old.txt", "kind": {"type": "delete"}, "diff": "gone\n"},
        {"path": "/work/a.txt", "kind": {"type": "update", "move_path": "/work/b.txt"}, "diff": "@@ -1 +1 @@\n-x\n+y\n"}]}}});
    let ask = asks("item/fileChange/requestApproval", json!({"grantRoot": "/work"}));
    let request = request_of(&asking(vec![started, ask.clone()]));
    let (title, body) = crate::reply::describe(&request);
    assert_eq!(title, "Wants to change 3 files");
    for part in [
        "+++ /work/new.txt\n+one\n+two",
        "--- /work/old.txt\n-gone",
        "+++ /work/b.txt\n@@",
        "all later changes in",
    ] {
        assert!(body.contains(part), "{part} is not in {body}");
    }
    // Without the changes there is nothing to decide on.
    let agents = asking(vec![ask]).tool().list().unwrap();
    assert_eq!((agents[0].phase(), agents[0].request.is_some()), (Phase::NeedsInput, false));
}

#[test]
fn answers_questions_but_never_shows_a_secret() {
    let question = |secret: bool| {
        asks(
            "item/tool/requestUserInput",
            json!({"questions": [{"id": "q0", "header": "DB", "question": "Which?",
            "isOther": true, "isSecret": secret, "options": [{"label": "Postgres", "description": "Use it"}]}]}),
        )
    };
    let fake = asking(vec![question(false)]);
    let request = request_of(&fake);
    fake.tool().answer(&request, &Decision::Answers(vec![vec!["my own".into()]])).unwrap();
    let said = json!({"id": 7, "result": {"answers": {"q0": {"answers": ["my own"]}}}});
    assert_eq!(fake.asked("answer"), [said]);
    assert!(asking(vec![question(true)]).tool().list().unwrap()[0].request.is_none());
}

#[test]
fn gives_permissions_or_none_of_them() {
    let permissions = json!({"network": {"enabled": true}});
    let ask = asks(
        "item/permissions/requestApproval",
        json!({"permissions": permissions, "cwd": "/work", "reason": "To fetch"}),
    );
    let fake = asking(vec![ask]);
    let request = request_of(&fake);
    assert!(crate::reply::describe(&request).1.contains("network"));
    fake.tool().answer(&request, &Decision::Allow).unwrap();
    fake.tool().answer(&request, &Decision::Deny(None)).unwrap();
    let said: Vec<Value> = fake.asked("answer").iter().map(|a| a["result"]["permissions"].clone()).collect();
    assert_eq!(said, [permissions, json!({})]);
}

#[test]
fn writes_stops_and_changes_settings() {
    let fake = fake::Codex::new(|method, _| {
        let result = match method {
            "thread/start" => json!({"thread": {"id": "t1"}}),
            "thread/resume" => json!({"cwd": "/work/shop", "model": "made-up", "reasoningEffort": "high"}),
            "thread/turns/list" => json!({"data": [{"id": "turn", "status": "inProgress"}]}),
            "skills/list" => json!({"data": [{"skills": [
                {"name": "make", "scope": "system", "enabled": true, "path": "/x"},
                {"name": "tidy", "scope": "repo", "enabled": true, "path": "/work/SKILL.md", "description": "Tidies"},
                {"name": "off", "scope": "repo", "enabled": false}]}]}),
            _ => json!({}),
        };
        (result, vec![])
    });
    let tool = fake.tool();
    let skills = tool.skills(Path::new("/work/shop")).unwrap();
    assert_eq!(skills.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["tidy", "make"]);
    assert_eq!(tool.start("/work/shop", "plain").unwrap(), "t1");
    tool.send("t1", "/tidy now").unwrap();
    let turns = fake.asked("turn/start");
    assert_eq!(turns[0]["input"], json!([{"type": "text", "text": "plain"}]));
    let skill = json!({"type": "skill", "name": "tidy", "path": "/work/SKILL.md"});
    assert_eq!(turns[1]["input"], json!([{"type": "text", "text": "$tidy now"}, skill]));
    tool.stop("t1").unwrap();
    assert_eq!(fake.asked("turn/interrupt"), [json!({"threadId": "t1", "turnId": "turn"})]);
    tool.switch("t1", Mode::Plan).unwrap();
    tool.move_to("t1", "/work/blog").unwrap();
    let settings = fake.asked("thread/settings/update");
    assert_eq!(settings[0]["collaborationMode"]["mode"], "plan");
    assert_eq!(settings[0]["collaborationMode"]["settings"]["model"], "made-up");
    assert_eq!(settings[1]["cwd"], "/work/blog");
}
