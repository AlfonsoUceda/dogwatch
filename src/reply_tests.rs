use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

fn waiting(request: Option<Request>) -> Agent {
    Agent {
        id: Some("a1".into()),
        session_id: Some("s1".into()),
        state: Some("blocked".into()),
        waiting_for: request.is_some().then(|| "permission prompt".into()),
        request,
        ..Default::default()
    }
}

fn request(tool: &str, input: Value) -> Request {
    Request {
        session_id: "s1".into(),
        tool_name: tool.into(),
        tool_input: input,
        transcript_path: PathBuf::new(),
        agent_id: None,
        file: PathBuf::new(),
        asked: SystemTime::UNIX_EPOCH,
    }
}

/// Opens the dialog as if all of the request had been on screen.
fn open(request: Option<Request>) -> Reply {
    let mut reply = Reply::new("x", &waiting(request), vec![]).unwrap();
    reply.below = 0;
    reply
}

fn press(reply: &mut Reply, keys: &str) -> Option<Answer> {
    let mut sent = None;
    for c in keys.chars() {
        let code = if c == '\n' { KeyCode::Enter } else { KeyCode::Char(c) };
        if let Next::Send(answer) = reply.key(code, false) {
            sent = Some(*answer);
        }
    }
    sent
}

fn decision(answer: Option<Answer>) -> Value {
    match answer.expect("nothing was sent").to {
        To::Hook { output, .. } => output["hookSpecificOutput"]["decision"].clone(),
        _ => panic!("went to the agent"),
    }
}

struct Output(Arc<Mutex<Vec<u8>>>);
impl Write for Output {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(data)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_request_reaches_the_list_and_its_answer_the_hook() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("requests");
    let out = Arc::new(Mutex::new(Vec::new()));
    let wanted = Arc::new(AtomicBool::new(true));
    let start = || {
        let (folder, out, wanted) = (folder.clone(), Output(out.clone()), wanted.clone());
        let input = json!({"session_id": "s1", "hook_event_name": "PermissionRequest",
            "tool_name": "Bash", "tool_input": {"command": "git push"}, "new": 1});
        thread::spawn(move || {
            hook(&folder, input.to_string().as_bytes(), out, || wanted.load(Ordering::Relaxed)).unwrap()
        })
    };
    let listed = |mut agent: Agent, at: SystemTime| {
        agent.request = None;
        let mut agents = [agent];
        attach_requests_in(&folder, &mut agents, at);
        let [agent] = agents;
        agent.request
    };
    let arrives = || {
        for _ in 0..100 {
            if let Some(r) = listed(waiting(None), SystemTime::now()) {
                return r;
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("the request did not arrive");
    };

    let running = start();
    let asked = arrives();
    assert_eq!(asked.tool_input["command"], "git push");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&asked.file).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(&folder).unwrap().permissions().mode() & 0o777, 0o700);
    }
    let answer = press(&mut open(Some(asked)), "y").unwrap();
    answer.send(Path::new("/no/such/claude"), None).unwrap();
    running.join().unwrap();
    let said: Value = serde_json::from_slice(&out.lock().unwrap()).unwrap();
    assert_eq!(said["hookSpecificOutput"]["decision"], json!({"behavior": "allow"}));
    // The same answer cannot be given twice.
    assert!(answer.send(Path::new("/no/such/claude"), None).is_err());
    out.lock().unwrap().clear();

    // Answered inside the agent, which is working again.
    let running = start();
    arrives();
    let busy = Agent { state: Some("working".into()), status: Some("busy".into()), ..waiting(None) };
    assert_eq!(listed(busy.clone(), SystemTime::now()), None);
    assert!(!running.is_finished());
    listed(busy, SystemTime::now() + Duration::from_secs(60));
    running.join().unwrap();

    // Claude Code is gone.
    let running = start();
    arrives();
    wanted.store(false, Ordering::Relaxed);
    running.join().unwrap();
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
    assert!(out.lock().unwrap().is_empty());

    // The hook was killed, so nothing holds its file.
    let left = folder.join("1.json");
    fs::write(&left, r#"{"session_id":"s1","tool_name":"Bash"}"#).unwrap();
    assert_eq!(listed(waiting(None), SystemTime::now()), None);
    assert!(!left.exists());
}

#[test]
fn allows_only_what_was_on_screen_and_says_no_with_a_reason() {
    let ask = || Some(request("Bash", json!({"command": "git push"})));
    let mut reply = Reply::new("x", &waiting(ask()), vec![]).unwrap();
    assert!(press(&mut reply, "y").is_none());
    reply.below = 3;
    assert!(press(&mut reply, "y\n").is_none());
    reply.below = 0;
    assert!(press(&mut reply, "\n").is_none());
    assert_eq!(decision(press(&mut reply, "y")), json!({"behavior": "allow"}));

    let no = decision(press(&mut open(ask()), "nyes, but later\n"));
    assert_eq!(no, json!({"behavior": "deny", "message": "yes, but later"}));
    let no = decision(press(&mut open(ask()), "n\n"));
    assert_eq!(no["message"], "The user said no to this.");
}

#[test]
fn answers_questions_with_choices_or_your_own_words() {
    let questions = json!([
        {"question": "Which cache?", "options": [{"label": "Redis"}, {"label": "Memory", "description": "d"}]},
        {"question": "Where?", "options": [{"label": "EU"}, {"label": "US"}, {"label": "Asia"}], "multiSelect": true},
        {"question": "How many?", "options": [{"label": "One"}, {"label": "Two"}]}
    ]);
    let input = json!({"questions": questions, "metadata": 1});
    let mut reply = open(Some(request("AskUserQuestion", input)));
    assert!(press(&mut reply, "\n12\n").is_none());
    let sent = decision(press(&mut reply, "132 3\n1about 12\n"));
    assert_eq!(sent["behavior"], "allow");
    assert_eq!(sent["updatedInput"]["questions"], questions);
    let answers = json!({"Which cache?": "Memory", "Where?": "EU, US, Asia, 3", "How many?": "about 12"});
    assert_eq!(sent["updatedInput"]["answers"], answers);
}

#[test]
fn a_question_without_choices_gets_a_message() {
    let mut reply = open(None);
    assert!(press(&mut reply, " \n").is_none());
    let answer = press(&mut reply, "-yes, keep it\n").unwrap();
    assert!(matches!(&answer.to, To::Agent { id } if id == "a1"));
    assert_eq!((answer.session.as_str(), answer.typed.as_str()), ("s1", "-yes, keep it"));
}

#[test]
fn leaves_other_prompts_to_claude_code() {
    let refused = |agent: &Agent| {
        assert!(!can_answer(agent));
        Reply::new("x", agent, vec![]).err().unwrap().to_string()
    };
    let prompt = Agent { waiting_for: Some("sandbox request".into()), ..waiting(None) };
    assert!(refused(&prompt).contains("Press c"));
    assert!(refused(&Agent { id: None, ..waiting(None) }).contains("another terminal"));

    let plan = r#"{"session_id":"s1","tool_name":"ExitPlanMode","tool_input":{"plan":"x"}}"#;
    let dir = tempfile::tempdir().unwrap();
    let mut out = Vec::new();
    // Waiting for a subagent would hide the prompt of Claude Code.
    let subagent = r#"{"session_id":"s1","tool_name":"Bash","tool_input":{},"agent_id":"a"}"#;
    for asks in [plan, subagent] {
        hook(dir.path(), asks.as_bytes(), &mut out, || true).unwrap();
        assert!(out.is_empty());
    }
}

#[test]
fn answers_the_requests_of_an_agent_in_another_terminal_but_sends_no_message() {
    let away = |request| Agent { id: None, state: None, status: Some("waiting".into()), ..waiting(request) };
    let asks = away(Some(request("Bash", json!({"command": "git push"}))));
    assert!(can_answer(&asks) && !can_write(&asks));
    let mut reply = Reply::new("x", &asks, vec![]).unwrap();
    assert!(!reply.is_past());
    assert!(press(&mut reply, "y").is_none());
    reply.below = 0;
    assert_eq!(decision(press(&mut reply, "y")), json!({"behavior": "allow"}));

    let idle = Agent { status: Some("idle".into()), waiting_for: None, ..away(None) };
    assert!(Reply::new("x", &idle, vec![]).err().unwrap().to_string().contains("Write to it there"));
    // It ended its turn with a question, which only a message would answer.
    let open = Agent { state: Some("blocked".into()), status: None, ..idle };
    assert!(Reply::new("x", &open, vec![]).err().unwrap().to_string().contains("Answer it there"));
}

#[test]
fn the_hook_ends_when_the_agent_was_answered_in_its_own_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let transcript = dir.path().join("s1.jsonl");
    let line = |block: Value| {
        let mut file = fs::OpenOptions::new().create(true).append(true).open(&transcript).unwrap();
        writeln!(file, "{}", json!({"type": "user", "message": {"content": [block]}})).unwrap();
    };
    let call =
        |id: &str| line(json!({"type": "tool_use", "id": id, "name": "Bash", "input": {"command": "ls"}}));
    let result = |id: &str| line(json!({"type": "tool_result", "tool_use_id": id, "content": "x"}));
    // The same command ran before.
    call("t1");
    result("t1");
    call("t2");
    let input = json!({"session_id": "s1", "tool_name": "Bash", "tool_input": {"command": "ls"},
            "transcript_path": transcript});
    let folder = dir.path().join("requests");
    let started = folder.clone();
    let running = thread::spawn(move || {
        let mut out = Vec::new();
        hook(&started, input.to_string().as_bytes(), &mut out, || true).unwrap();
        out
    });
    while fs::read_dir(&folder).map_or(0, |files| files.count()) == 0 {
        thread::sleep(Duration::from_millis(10));
    }
    result("other");
    thread::sleep(POLL * 3);
    assert!(!running.is_finished());
    result("t2");
    assert!(running.join().unwrap().is_empty());
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
}

#[test]
fn shows_what_would_happen_in_full() {
    let edit = json!({"file_path": "/a.rs", "old_string": "a\nb", "new_string": "c", "replace_all": true});
    let (title, body) = describe(&request("Edit", edit));
    assert_eq!(
        (title.as_str(), body.as_str()),
        ("Wants to edit /a.rs", "- a\n- b\n+ c\n\nEverywhere in the file.\n")
    );
    let (title, body) = describe(&request("mcp__shop__refund", json!({"order": 7})));
    assert_eq!((title.as_str(), body.as_str()), ("Wants to use mcp__shop__refund", "{\n  \"order\": 7\n}"));
    let (_, body) = describe(&request("Bash", json!({"command": "ls \u{202e}\x1b[8m; rm x\r\n\u{200b}"})));
    assert_eq!(body, "ls <U+202E><U+001B>[8m; rm x<U+000D>\n<U+200B>");

    let free = json!({"command": "ls", "description": "List", "dangerouslyDisableSandbox": true,
                      "run_in_background": true, "other": null});
    let (title, body) = describe(&request("Bash", free));
    assert_eq!(title, "Wants to run a command outside the sandbox");
    assert_eq!(body, "ls\n\nrun_in_background: true");
    let (title, body) =
        describe(&request("Bash", json!({"command": "ls", "dangerouslyDisableSandbox": false})));
    assert_eq!((title.as_str(), body.as_str()), ("Wants to run a command", "ls"));
    let (_, body) = describe(&request("Write", json!({"file_path": "/a", "content": "x", "mode": "777"})));
    assert_eq!(body, "+ x\n\nmode: \"777\"");
}

#[cfg(unix)]
#[test]
fn a_past_session_continues_in_the_background_once() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let claude = dir.path().join("claude");
    let listing = |agents: &str| {
        let args = dir.path().join("args");
        let script = format!(
            "#!/bin/sh\n[ \"$1\" = agents ] && echo '{agents}' && exit\necho \"$*\" > '{}'\necho 'backgrounded · b1'\n",
            args.display()
        );
        fs::write(&claude, script).unwrap();
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
    };
    let past = Session {
        row: 1,
        id: "s1".into(),
        cwd: dir.path().to_string_lossy().into_owned(),
        branch: String::new(),
        title: String::new(),
        updated_at: 0,
    };
    let answer = press(&mut Reply::past("x", &past, vec![]), "go on\n").unwrap();
    listing("[]");
    answer.send(&claude, Some(&past)).unwrap();
    assert_eq!(fs::read_to_string(dir.path().join("args")).unwrap(), "--resume s1 --bg -- go on\n");
    listing(r#"[{"id":"b1","sessionId":"s1","cwd":"/","kind":"background"}]"#);
    assert!(answer.send(&claude, Some(&past)).is_err());
}

#[cfg(unix)]
#[test]
fn a_message_waits_until_the_agent_has_ended() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let claude = dir.path().join("claude");
    let list = r#"[{"id":"a1","sessionId":"s1","cwd":"/","state":"done","pid":1,"kind":"background"}]"#;
    fs::write(dir.path().join("list"), list).unwrap();
    // `claude stop` returns before the process is gone, and a session that still runs is copied.
    let script = format!(
        r#"#!/bin/sh
cd '{}'
case $1 in
agents) cat list; [ ! -f ended ] || mv ended list ;;
stop) sed 's/"pid":1,//' list > ended ;;
*) grep -q pid list && echo 'backgrounded · copy' || echo 'backgrounded · a1' ;;
esac
"#,
        dir.path().display()
    );
    fs::write(&claude, script).unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
    let agent = agents::list(&claude).unwrap().remove(0);
    let answer = press(&mut Reply::new("x", &agent, vec![]).unwrap(), "go on\n").unwrap();
    answer.send(&claude, None).unwrap();

    // One from the line goes only to an agent that has finished.
    for (state, free) in [
        ("done", true),
        ("stopped", false),
        ("working", false),
        // A question in its own words, and a prompt.
        ("blocked", true),
        // A command that it left running goes on after the message.
        (r#"blocked","status":"busy"#, true),
        (r#"done","status":"busy"#, true),
        (r#"working","status":"busy"#, false),
        (r#"blocked","status":"waiting"#, false),
        (r#"blocked","waitingFor":"permission prompt"#, false),
    ] {
        let now = list.replace("done", state).replace(r#""pid":1,"#, "");
        fs::write(dir.path().join("list"), now).unwrap();
        let sent = Answer::message(&agent, "go on".into()).unwrap().once_done().send(&claude, None);
        assert_eq!(sent.as_ref().err().map(|e| e.is::<Busy>()), (!free).then_some(true), "{state}");
    }
}
