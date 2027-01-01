//! Runs the real binary against a stand-in `claude`, which records how it was called.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        let work = work.canonicalize().unwrap();
        fs::create_dir_all(root.join("config/projects/p")).unwrap();
        for (id, text) in [("past", "Fix the flaky login test"), ("live", "Upgrade the database")] {
            let line = serde_json::json!({"type": "user", "cwd": work, "gitBranch": "main",
                "timestamp": "2026-12-31T10:00:00Z", "message": {"content": text}});
            fs::write(root.join(format!("config/projects/p/{id}.jsonl")), format!("{line}\n")).unwrap();
        }
        // macOS has its own cache folder, and does not look at XDG_CACHE_HOME.
        let own =
            root.join(if cfg!(target_os = "macos") { "Library/Caches" } else { "cache" }).join("dogwatch");
        fs::create_dir_all(&own).unwrap();
        let agents = serde_json::json!([
            {"id": "bg1", "sessionId": "live", "cwd": work, "kind": "background", "startedAt": 1,
             "state": "blocked", "waitingFor": "permission prompt", "name": "db-upgrade", "pid": 1},
            {"cwd": own.canonicalize().unwrap(), "name": "own-asker",
             "kind": "interactive", "startedAt": 2, "status": "busy", "pid": 2}]);
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = agents ]; then echo '{agents}'; elif [ \"$1\" = -p ]; then echo \"$*\" > \"$HOME/args\"; \
             cat > \"$HOME/prompt\"; cat \"$HOME/reply\"; echo 'went wrong' >&2; else echo \"$PWD|$*\"; fi\n"
        );
        let world = World { dir };
        fs::write(world.claude(), script).unwrap();
        fs::set_permissions(world.claude(), fs::Permissions::from_mode(0o755)).unwrap();
        world
    }

    fn claude(&self) -> PathBuf {
        self.dir.path().join("claude")
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_dogwatch"))
            .args(args)
            .env("DOGWATCH_CLAUDE", self.claude())
            .env("CLAUDE_CONFIG_DIR", self.dir.path().join("config"))
            .env("HOME", self.dir.path())
            .env("XDG_CACHE_HOME", self.dir.path().join("cache"))
            .env("XDG_DATA_HOME", self.dir.path().join("data"))
            .output()
            .unwrap()
    }

    fn stdout(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }
}

#[test]
fn lists_agents_and_searches_history() {
    let w = World::new();
    let agents = w.stdout(&["agents"]);
    assert!(agents.starts_with("needs input") && agents.contains("permission prompt"));
    assert!(!agents.contains("own-asker"));
    let found = w.stdout(&["history", "flaky", "log"]);
    assert!(found.contains("past") && !found.contains("Upgrade"));
    assert!(w.stdout(&["show", "past"]).contains("[user] Fix the flaky login test"));
    // Agents are listed with the start of the id of their conversation.
    let folder = w.dir.path().join("config/projects/p");
    fs::copy(folder.join("past.jsonl"), folder.join("0a1b2c3d-1111-4111-8111-111111111111.jsonl")).unwrap();
    assert!(w.stdout(&["show", "0a1b2c3d"]).contains("[user] Fix the flaky login test"));
    assert!(!w.run(&["show", "0a1b2c3e"]).status.success());
}

#[test]
fn opens_live_sessions_by_attaching_and_past_ones_by_resuming_in_place() {
    let w = World::new();
    let work = w.dir.path().join("work").canonicalize().unwrap();
    assert_eq!(w.stdout(&["open", "past"]), format!("{}|--resume past\n", work.display()));
    assert!(w.stdout(&["open", "live"]).ends_with("|attach bg1\n"));
    assert!(w.stdout(&["open", "bg1"]).ends_with("|attach bg1\n"));
    assert!(!w.run(&["open", "nope"]).status.success());
}

#[test]
fn answers_a_question_with_its_sources_and_read_only_tools() {
    let w = World::new();
    let reply = |lines: &[serde_json::Value]| {
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        fs::write(w.dir.path().join("reply"), text).unwrap();
    };
    let init = serde_json::json!({"type": "system", "subtype": "init",
        "tools": ["mcp__dogwatch__search_history", "mcp__dogwatch__read_session"]});
    let step = serde_json::json!({"type": "assistant", "message": {"content": [{"type": "tool_use",
        "name": "mcp__dogwatch__search_history", "input": {"query": "login"}}]}});
    let result = serde_json::json!({"type": "result", "is_error": false,
        "result": "You fixed the test [session:past]."});
    reply(&[init.clone(), step, result]);
    let out = w.run(&["ask", "how", "did I fix it?"]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text, "You fixed the test [1].\n\n[1] past  Fix the flaky login test\n");
    assert!(String::from_utf8(out.stderr).unwrap().contains("Searching for login"));
    let read = |name: &str| fs::read_to_string(w.dir.path().join(name)).unwrap();
    assert!(read("prompt").ends_with("Question: how did I fix it?"));
    let args = read("args");
    assert!(args.contains("--tools  --strict-mcp-config") && !args.contains("how did I"), "{args}");
    // Without the archive's folder, the tools would drop archived sessions from the index.
    assert!(args.contains("XDG_DATA_HOME"), "{args}");

    // No answer, or no tools to look with, is a failure.
    for lines in [vec![init], vec![serde_json::json!({"type": "system", "subtype": "init", "tools": []})]] {
        reply(&lines);
        assert!(!w.run(&["ask", "x"]).status.success());
    }
}

#[test]
fn archived_sessions_can_be_found_and_resumed_after_they_are_deleted() {
    let w = World::new();
    assert!(w.stdout(&["archive"]).starts_with("The archive is off. It holds 0 sessions"));
    let transcript = w.dir.path().join("config/projects/p/past.jsonl");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(29 * 86400);
    fs::OpenOptions::new().append(true).open(&transcript).unwrap().set_modified(old).unwrap();
    assert!(w.stdout(&["archive", "on"]).starts_with("The archive is on. It holds 1 session ("));

    let original = fs::read(&transcript).unwrap();
    fs::remove_file(&transcript).unwrap();
    assert!(w.stdout(&["history", "flaky"]).contains("past"));
    assert!(w.stdout(&["show", "past"]).contains("[user] Fix the flaky login test"));
    assert!(!transcript.exists());
    assert!(w.stdout(&["open", "past"]).ends_with("|--resume past\n"));
    assert_eq!(fs::read(&transcript).unwrap(), original);
}

/// Closing a terminal ends the programs in it. Reading a terminal that is gone never returns.
#[test]
fn ends_when_its_terminal_is_closed() {
    use portable_pty::{CommandBuilder, PtySize, native_pty_system};
    use std::io::Read;
    use std::time::{Duration, Instant};
    let world = World::new();
    let pair = native_pty_system().openpty(PtySize { rows: 24, cols: 80, ..Default::default() }).unwrap();
    let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_dogwatch"));
    command.env("DOGWATCH_CLAUDE", world.claude());
    command.env("CLAUDE_CONFIG_DIR", world.dir.path().join("config"));
    command.env("HOME", world.dir.path());
    command.env("XDG_CACHE_HOME", world.dir.path().join("cache"));
    command.env("XDG_DATA_HOME", world.dir.path().join("data"));
    command.env("TERM", "xterm-256color");
    command.cwd(world.dir.path());
    let mut child = pair.slave.spawn_command(command).unwrap();
    drop(pair.slave);
    let mut screen = pair.master.try_clone_reader().unwrap();
    let (mut seen, mut part) = (Vec::new(), [0; 4096]);
    while !String::from_utf8_lossy(&seen).contains("db-upgrade") {
        let n = screen.read(&mut part).unwrap();
        assert!(n > 0, "it ended early");
        seen.extend_from_slice(&part[..n]);
    }
    drop((screen, pair.master));
    let deadline = Instant::now() + Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            child.kill().unwrap();
            panic!("it still runs without a terminal");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
