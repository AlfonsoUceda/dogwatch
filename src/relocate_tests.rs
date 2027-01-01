use super::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;

/// A stand-in for Claude Code with one agent. `after` is how it is listed once it was resumed.
/// As in the real one, an agent that was stopped is listed as running for a moment.
struct Stub {
    dir: tempfile::TempDir,
    claude: PathBuf,
}

impl Stub {
    fn new(before: &str, after: &str, id: &str) -> Stub {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for project in ["old", "new shop"] {
            fs::create_dir(root.join(project)).unwrap();
        }
        let list = |fields: &str| {
            let text = format!(r#"[{{"id":"a1","sessionId":"s1","kind":"background",{fields}}}]"#);
            text.replace("ROOT", root.to_str().unwrap())
        };
        fs::write(root.join("list"), list(before)).unwrap();
        fs::write(root.join("after"), list(after)).unwrap();
        let claude = root.join("claude");
        let script = format!(
            "#!/bin/sh\ncd_was=$(pwd); cd '{}'\n[ \"$1\" = agents ] && cat list && {{ [ ! -f ended ] || mv ended list; }} && exit\n\
             [ \"$1\" = stop ] && sed 's/\"pid\":1,//' list > ended\n\
             echo \"$(basename \"$cd_was\"): $*\" >> calls\n\
             [ \"$1\" = --resume ] && mv after list && echo 'backgrounded · {id}'\nexit 0\n",
            root.display()
        );
        fs::write(&claude, script).unwrap();
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
        Stub { dir, claude }
    }

    fn agent(&self) -> Agent {
        agents::list(&self.claude).unwrap().remove(0)
    }

    fn run(&self, moving: &Move) -> Result<Moved> {
        let to = self.dir.path().canonicalize().unwrap().join("new shop");
        moving.run(&self.claude, to.to_str().unwrap())
    }

    fn calls(&self) -> Vec<String> {
        let root = self.dir.path().canonicalize().unwrap();
        let calls = fs::read_to_string(root.join("calls")).unwrap_or_default();
        calls.replace(root.to_str().unwrap(), "ROOT").lines().map(String::from).collect()
    }
}

const IDLE: &str = r#""cwd":"ROOT/old","pid":1,"status":"idle","state":"working""#;
const THERE: &str = r#""cwd":"ROOT/new shop","pid":2,"status":"idle","state":"working""#;

#[test]
fn a_waiting_agent_is_stopped_and_told_to_move() {
    let stub = Stub::new(IDLE, THERE, "a1");
    let moving = Move::new(&stub.agent(), None).unwrap();
    assert!(!moving.copy && !moving.interrupts);
    assert_eq!(stub.run(&moving).unwrap(), Moved::There);
    let calls = stub.calls();
    assert!(calls[0].ends_with(": stop a1"), "{calls:?}");
    assert_eq!(calls[1..], ["old: --resume s1 --bg -- /cd ROOT/new shop"]);
}

#[test]
fn a_folder_without_trust_is_left_to_claude_code() {
    let asks = r#""cwd":"ROOT/old","pid":2,"status":"waiting","waitingFor":"dialog open","state":"blocked""#;
    let stub = Stub::new(IDLE, asks, "a1");
    assert_eq!(stub.run(&Move::new(&stub.agent(), None).unwrap()).unwrap(), Moved::Asks);
}

#[test]
fn an_agent_in_a_worktree_continues_in_a_copy() {
    let tree = r#""cwd":"ROOT/old/.claude/worktrees/fix","state":"done""#;
    let stub = Stub::new(tree, tree, "b2");
    let moving = Move::new(&stub.agent(), None).unwrap();
    assert!(moving.copy && moving.from().ends_with("/old"));
    assert_eq!(stub.run(&moving).unwrap(), Moved::Copied(Some("b2".into())));
    let calls = stub.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].starts_with("new shop: --resume s1 --fork-session --bg --settings {"), "{calls:?}");

    // A running one is stopped only once the copy is there, and the copy has its name.
    let running = r#""cwd":"ROOT/old/.claude/worktrees/fix","name":"Fix it","pid":1,"status":"waiting","state":"blocked""#;
    let stub = Stub::new(running, running, "b2");
    assert_eq!(stub.run(&Move::new(&stub.agent(), None).unwrap()).unwrap(), Moved::Copied(Some("b2".into())));
    let calls = stub.calls();
    assert!(
        calls[0].contains("--bg --name=Fix it --settings") && calls[1].ends_with(": stop a1"),
        "{calls:?}"
    );
    let stub = Stub::new(running, running, "b2");
    let moving = Move::new(&stub.agent(), None).unwrap();
    let script = fs::read_to_string(&stub.claude).unwrap();
    fs::write(&stub.claude, script.replace("mv after list", "echo not trusted >&2 && exit 1")).unwrap();
    assert!(stub.run(&moving).unwrap_err().to_string().contains("does not trust"));
    assert_eq!(stub.calls().len(), 1);

    // The transcript knows better than the path: `/cd` alone does not leave the worktree.
    let transcript = stub.dir.path().join("s1.jsonl");
    let mut lines = r#"{"type":"worktree-state","worktreeSession":{"worktreePath":"/w"}}"#.to_string();
    fs::write(&transcript, &lines).unwrap();
    let elsewhere = Agent { cwd: "/else".into(), ..stub.agent() };
    assert!(Move::new(&elsewhere, Some(&transcript)).unwrap().copy);
    lines += "\n{\"type\":\"worktree-state\",\"worktreeSession\":null}\n";
    fs::write(&transcript, &lines).unwrap();
    assert!(!Move::new(&stub.agent(), Some(&transcript)).unwrap().copy);
}

#[test]
fn only_interrupts_what_was_agreed_to() {
    let busy = r#""cwd":"ROOT/old","pid":1,"status":"busy","state":"working""#;
    let stub = Stub::new(busy, THERE, "a1");
    let moving = Move::new(&stub.agent(), None).unwrap();
    assert!(moving.interrupts);
    let before = Move { interrupts: false, ..moving.clone() };
    assert!(stub.run(&before).unwrap_err().to_string().contains("working again"));
    assert!(stub.calls().is_empty());
    assert_eq!(stub.run(&moving).unwrap(), Moved::There);
}

#[test]
fn says_when_claude_code_made_a_copy_after_all() {
    let stub = Stub::new(IDLE, IDLE, "c3");
    let e = stub.run(&Move::new(&stub.agent(), None).unwrap()).unwrap_err();
    assert!(e.to_string().contains("copy of the agent, c3"), "{e}");
    let elsewhere = Agent { id: None, ..stub.agent() };
    assert!(Move::new(&elsewhere, None).unwrap_err().to_string().contains("another terminal"));
}
