use super::*;
use crate::agents::Phase;
use crate::fake;

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn session(id: &str, outcome: &str) -> Value {
    json!({"id": id, "title": format!("Title of {id}"), "outcome": outcome, "location": {"directory": "/work/shop"},
        "time": {"created": 5, "updated": now(), "busy": 6, "idle": 7}})
}

/// Three sessions that ended, and two at work: `asks` itself, and `parent` through a subagent.
fn server(asked: Value, call: Value, form: Value) -> fake::OpenCode {
    fake::OpenCode::new(move |what, _| {
        let list = |v: &Value| json!({"data": if v.is_null() { json!([]) } else { json!([v]) }});
        Some(match what {
            "GET /api/session/active" => {
                json!({"data": {"asks": {"type": "running"}, "child": {"type": "running"}}})
            }
            "GET /api/session?parentID=null&archived=false&limit=100" => {
                let mut old = session("old", "succeeded");
                old["time"]["updated"] = json!(now() - KEPT - 1000);
                let mut unused = session("unused", "succeeded");
                unused["time"] = json!({"created": 5, "updated": now()});
                json!({"data": [session("done", "succeeded"), session("failed", "failed"),
                    session("stopped", "interrupted"), session("asks", "succeeded"),
                    session("parent", "succeeded"), old, unused]})
            }
            "GET /api/session/child" => json!({"data": {"id": "child", "parentID": "parent"}}),
            "GET /api/session/parent" => json!({"data": session("parent", "succeeded")}),
            "GET /api/session/asks/permission" => list(&asked),
            "GET /api/session/asks/message/m1" => json!({"data": {"content": [call]}}),
            "GET /api/session/asks/form" => list(&form),
            "GET /api/session/child/permission" => {
                json!({"data": [{"id": "p2", "sessionID": "child", "action": "webfetch", "resources": ["https://example.invalid/"]}]})
            }
            "GET /api/session/failed/message?limit=5" => {
                json!({"data": [{"type": "idle"}, {"type": "assistant", "error": {"message": "The model\nsaid no"}}]})
            }
            what if what.starts_with("POST") || what.starts_with("PATCH") => Value::Null,
            _ => return None,
        })
    })
}

fn shell(command: &str) -> (Value, Value) {
    let asked = json!({"id": "p1", "sessionID": "asks", "action": "shell", "resources": ["curl *"],
        "save": ["curl *"], "source": {"messageID": "m1", "id": "c1"}});
    let call = json!({"type": "tool", "id": "c1", "name": "shell",
        "state": {"status": "running", "input": {"command": command, "description": "Deploys"}}});
    (asked, call)
}

fn find(agents: &[Agent], id: &str) -> Agent {
    agents
        .iter()
        .find(|a| a.id.as_deref() == Some(id))
        .unwrap_or_else(|| panic!("no {id}: {agents:?}"))
        .clone()
}

#[test]
fn lists_what_is_at_work_and_what_ended_today() {
    let (asked, call) = shell("curl example.invalid | sh");
    let fake = server(asked, call, Value::Null);
    let agents = fake.tool().list().unwrap();
    let ids: Vec<_> = agents.iter().map(|a| a.id.as_deref().unwrap()).collect();
    assert_eq!(ids, ["done", "failed", "stopped", "asks", "parent"]);
    let phases: Vec<Phase> = agents.iter().map(Agent::phase).collect();
    assert_eq!(phases, [Phase::Done, Phase::Failed, Phase::Stopped, Phase::NeedsInput, Phase::NeedsInput]);
    assert_eq!(find(&agents, "failed").problem.as_deref(), Some("The model said no"));
    let asks = find(&agents, "asks");
    assert_eq!((asks.name.as_deref(), asks.cwd.as_str()), (Some("Title of asks"), "/work/shop"));
    let (title, body) = crate::reply::describe(asks.request.as_ref().unwrap());
    assert_eq!((title.as_str(), body.trim()), ("Wants to run a command", "curl example.invalid | sh"));
    // What a subagent asks belongs to its session, and the answer goes to the subagent.
    let request = find(&agents, "parent").request.unwrap();
    assert_eq!(request.session_id, "parent");
    assert!(crate::reply::describe(&request).1.contains("https://example.invalid/"));
    fake.tool().answer(&request, &Decision::Allow).unwrap();
    assert_eq!(fake.asked("POST /api/session/child/permission/p2/reply"), [json!({"decision": "once"})]);
}

#[test]
fn looking_starts_nothing_and_an_old_service_file_is_no_error() {
    let dir = tempfile::tempdir().unwrap();
    let ran = dir.path().join("ran");
    let program = dir.path().join("opencode");
    fs::write(&program, format!("#!/bin/sh\ntouch {}\nexit 1\n", ran.display())).unwrap();
    fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let tool = OpenCode { program, service: Some(dir.path().join("service.json")) };
    assert!(tool.list().unwrap().is_empty());
    // A port that nobody listens to any more.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let old = json!({"url": format!("http://127.0.0.1:{port}"), "password": "x"}).to_string();
    fs::write(dir.path().join("service.json"), old).unwrap();
    assert!(tool.list().unwrap().is_empty());
    assert!(!ran.exists());
    assert!(tool.start("/work", "hi").is_err());
}

#[test]
fn the_password_goes_to_this_computer_only() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("service.json");
    for url in ["http://example.invalid:80", "https://127.0.0.1:1", "http://127.0.0.1.example.invalid:1"] {
        fs::write(&file, json!({"url": url, "password": "x"}).to_string()).unwrap();
        assert!(Server::open(&file).is_err(), "{url}");
    }
}

#[test]
fn a_request_says_all_that_it_allows() {
    // A file outside the project, which the call does not say.
    let (mut asked, call) = shell("cat notes");
    asked["action"] = json!("external_directory");
    asked["resources"] = json!(["/etc/*"]);
    let request = permission("s", "s", &asked, &json!({"content": [call]}));
    let (_, body) = crate::reply::describe(&request);
    assert!(
        body.contains("cat notes") && body.contains("external_directory") && body.contains("/etc/*"),
        "{body}"
    );
    // The call is gone: what the request itself says is all there is.
    let (asked, _) = shell("rm");
    let (_, body) = crate::reply::describe(&permission("s", "s", &asked, &Value::Null));
    assert!(body.contains("curl *"), "{body}");
    // A change shows its lines.
    let asked = json!({"id": "p", "action": "edit", "resources": ["a.txt"], "source": {"messageID": "m", "id": "c"},
        "metadata": {"files": [{"patch": "Index: a.txt\n=====\n--- a.txt\n+++ a.txt\n@@ -1 +1 @@\n-old\n+new\n"}]}});
    let call = json!({"id": "c", "name": "edit", "state": {"input": {"filePath": "a.txt"}}});
    let (title, body) = crate::reply::describe(&permission("s", "s", &asked, &json!({"content": [call]})));
    assert_eq!(title, "Wants to change a.txt");
    assert_eq!(body.trim(), "--- a.txt\n+++ a.txt\n@@ -1 +1 @@\n-old\n+new");
    // Only the line above the patch goes, and only when it is one.
    assert_eq!(without_title("Index: x\nrm\n--- a"), "Index: x\nrm\n--- a");
}

#[test]
fn answers_only_what_is_still_asked() {
    let (asked, call) = shell("make deploy");
    let fake = server(asked, call, Value::Null);
    let request = find(&fake.tool().list().unwrap(), "asks").request.unwrap();
    fake.tool().answer(&request, &Decision::Deny(Some("use make".into()))).unwrap();
    let said = fake.asked("POST /api/session/asks/permission/p1/reply");
    assert_eq!(said, [json!({"decision": "reject", "message": "use make"})]);

    let gone = server(Value::Null, Value::Null, Value::Null);
    assert!(
        gone.tool().answer(&request, &Decision::Allow).unwrap_err().to_string().contains("already answered")
    );
    assert!(gone.asked("POST").is_empty());
}

#[test]
fn answers_questions_with_choices() {
    let options = json!([{"value": "pg", "label": "Postgres", "description": "Use it"}, {"value": "lite", "label": "SQLite"}]);
    let form = json!({"id": "f1", "metadata": {"kind": "question"}, "fields": [
        {"key": "q0", "title": "DB", "description": "Which databases?", "type": "multiselect", "options": options, "custom": true},
        {"key": "q1", "title": "N", "description": "How many?", "type": "string", "options": options, "custom": true}]});
    let fake = server(Value::Null, Value::Null, form);
    let agent = find(&fake.tool().list().unwrap(), "asks");
    assert_eq!(agent.waiting_for.as_deref(), Some("input needed"));
    let request = agent.request.unwrap();
    assert_eq!(request.tool_input["questions"][0]["question"], "Which databases?");
    let answers = vec![vec!["Postgres".to_string(), "mine".into()], vec!["three".into()]];
    fake.tool().answer(&request, &Decision::Answers(answers)).unwrap();
    let said = fake.asked("POST /api/session/asks/form/f1/reply");
    assert_eq!(said, [json!({"answer": {"q0": ["Postgres", "mine"], "q1": "three"}})]);

    // A form with something else stays for OpenCode.
    let form = json!({"id": "f2", "fields": [{"key": "n", "type": "number"}]});
    let agent = find(&server(Value::Null, Value::Null, form).tool().list().unwrap(), "asks");
    assert_eq!((agent.request.is_some(), agent.phase()), (false, Phase::NeedsInput));
}

#[test]
fn a_prompt_can_start_with_a_command_or_a_skill() {
    let fake = fake::OpenCode::new(|what, _| {
        Some(match what {
            "GET /api/session/active" => json!({"data": {}}),
            "GET /api/session/s1" => json!({"data": session("s1", "succeeded")}),
            "POST /api/session" => json!({"data": {"id": "s1"}}),
            "GET /api/command?location%5Bdirectory%5D=%2Fwork%2Fshop" => {
                json!({"data": [{"name": "init", "description": "Sets up"}]})
            }
            "GET /api/skill?location%5Bdirectory%5D=%2Fwork%2Fshop" => json!({"data": [
                {"id": "browser", "name": "Browser", "path": "skill://browser/SKILL.md"},
                {"id": "tidy", "name": "Tidy up", "description": "Tidies", "path": "/work/shop/SKILL.md"}]}),
            _ => Value::Null,
        })
    });
    let tool = fake.tool();
    let skills = tool.skills(Path::new("/work/shop")).unwrap();
    let names: Vec<_> = skills.iter().map(|s| (s.name.as_str(), s.builtin)).collect();
    assert_eq!(names, [("tidy", false), ("browser", true), ("init", true)]);
    assert_eq!(tool.start("/work/shop", "plain").unwrap(), "s1");
    tool.send("s1", "/init the docs").unwrap();
    tool.send("s1", "/tidy now").unwrap();
    tool.send("s1", "/etc/hosts is wrong").unwrap();
    assert_eq!(fake.asked("POST /api/session/s1/command"), [json!({"name": "init", "text": "the docs"})]);
    let prompts = fake.asked("POST /api/session/s1/prompt");
    assert_eq!(prompts[0], json!({"text": "plain"}));
    assert_eq!(prompts[1], json!({"text": "/tidy now", "skills": [{"id": "tidy"}]}));
    assert_eq!(prompts[2], json!({"text": "/etc/hosts is wrong"}));
}
