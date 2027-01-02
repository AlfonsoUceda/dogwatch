//! Runs the real binary against a stand-in `claude`, which records how it was called.
#![cfg(unix)]

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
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
            "#!/bin/sh\nif [ \"$1\" = agents ]; then [ ! -e \"$HOME/slow\" ] || sleep 1; echo '{agents}'; elif [ \"$1\" = -p ]; then echo \"$*\" > \"$HOME/args\"; \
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

    /// Starts the interface in a terminal.
    fn interface(&self, folder: &Path) -> (Box<dyn Child + Send + Sync>, Box<dyn MasterPty + Send>) {
        self.terminal(folder, &[])
    }

    /// Starts a command in a terminal.
    fn terminal(
        &self,
        folder: &Path,
        args: &[&str],
    ) -> (Box<dyn Child + Send + Sync>, Box<dyn MasterPty + Send>) {
        let pair = native_pty_system().openpty(PtySize { rows: 24, cols: 80, ..Default::default() }).unwrap();
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_dogwatch"));
        command.args(args);
        command.env("DOGWATCH_CLAUDE", self.claude());
        command.env("DOGWATCH_CODEX", self.dir.path().join("codex"));
        command.env("DOGWATCH_OPENCODE", "/no/such/opencode");
        command.env("CLAUDE_CONFIG_DIR", self.dir.path().join("config"));
        command.env("HOME", self.dir.path());
        // So that it can never find the real agents of who runs the tests.
        command.env_remove("CODEX_HOME");
        command.env_remove("XDG_STATE_HOME");
        command.env("XDG_CACHE_HOME", self.dir.path().join("cache"));
        command.env("XDG_DATA_HOME", self.dir.path().join("data"));
        command.env("TERM", "xterm-256color");
        command.cwd(folder);
        (pair.slave.spawn_command(command).unwrap(), pair.master)
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_dogwatch"))
            .args(args)
            .env("DOGWATCH_CLAUDE", self.claude())
            .env("DOGWATCH_CODEX", self.dir.path().join("codex"))
            .env("DOGWATCH_OPENCODE", "/no/such/opencode")
            .env("CLAUDE_CONFIG_DIR", self.dir.path().join("config"))
            .env("HOME", self.dir.path())
            .env_remove("CODEX_HOME")
            .env_remove("XDG_STATE_HOME")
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
fn a_damaged_index_is_made_again() {
    let w = World::new();
    assert!(w.stdout(&["history", "flaky"]).contains("past"));
    let folders = [w.dir.path().join("Library/Caches/dogwatch"), w.dir.path().join("cache/dogwatch")];
    let files = folders.iter().filter_map(|f| fs::read_dir(f).ok()).flatten().map(|f| f.unwrap().path());
    let index = files.into_iter().find(|f| f.extension().is_some_and(|e| e == "db")).unwrap();
    let good = fs::read(&index).unwrap();
    let mut holes = good.clone();
    holes[4096..].fill(7);
    for bad in [&b"not an index".repeat(1000)[..], &good[..9000], &holes] {
        fs::write(&index, bad).unwrap();
        assert!(w.stdout(&["history", "flaky"]).contains("past"));
        assert!(w.stdout(&["history", "database"]).contains("live"));
    }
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

#[test]
fn answers_everywhere_can_be_turned_on_and_off() {
    use std::io::Write;
    let w = World::new();
    let settings = w.dir.path().join("config/settings.json");
    let own = "{\n  \"model\": \"opus\"\n}\n";
    fs::write(&settings, own).unwrap();
    assert!(w.stdout(&["answers"]).starts_with("Off."));
    assert!(w.stdout(&["answers", "on"]).starts_with("On."));
    assert!(w.stdout(&["answers"]).starts_with("On."));
    let text = fs::read_to_string(&settings).unwrap();
    let hook = serde_json::from_str::<serde_json::Value>(&text).unwrap();
    let hook = &hook["hooks"]["PermissionRequest"][0]["hooks"][0];

    // Claude Code without a screen would wait for the hook, and a script that uses it would hang.
    let args = hook["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap());
    for entrypoint in ["sdk-cli", ""] {
        let mut child = Command::new(hook["command"].as_str().unwrap())
            .args(args.clone())
            .env("CLAUDE_CODE_ENTRYPOINT", entrypoint)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let ask = br#"{"session_id":"s1","tool_name":"Bash","tool_input":{}}"#;
        let _ = child.stdin.take().unwrap().write_all(ask);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while child.try_wait().unwrap().is_none() {
            if std::time::Instant::now() > deadline {
                child.kill().unwrap();
                panic!("it waits for an answer");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    assert!(w.stdout(&["answers", "off"]).starts_with("Off."));
    assert_eq!(fs::read_to_string(&settings).unwrap(), own);
}

#[test]
fn a_slow_command_shows_a_spinner_in_a_terminal_only() {
    let w = World::new();
    fs::write(w.dir.path().join("slow"), "").unwrap();
    let (mut child, terminal) = w.terminal(w.dir.path(), &["agents"]);
    let mut screen = terminal.try_clone_reader().unwrap();
    wait_for(&mut screen, "⠋ Looking for agents…");
    // It is gone before the result shows.
    wait_for(&mut screen, "\r\x1b[Kneeds input");
    assert!(child.wait().unwrap().success());

    let out = w.run(&["agents"]);
    assert!(out.stdout.starts_with(b"needs input") && out.stderr.is_empty());
}

#[test]
fn turning_the_archive_off_deletes_the_saved_sessions_only_after_a_yes() {
    use std::io::Write;
    let w = World::new();
    let projects = w.dir.path().join("config/projects/p");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(29 * 86400);
    for id in ["past", "live"] {
        let file = fs::OpenOptions::new().append(true).open(projects.join(format!("{id}.jsonl"))).unwrap();
        file.set_modified(old).unwrap();
    }
    let on = w.stdout(&["archive", "on"]);
    assert!(on.starts_with("The archive is on. It holds 2 sessions ("));
    let root = PathBuf::from(on.lines().nth(1).unwrap());

    // Nobody can answer here.
    assert!(w.stdout(&["archive", "off"]).starts_with("The archive is off. It holds 2 sessions ("));

    let answer = |question: &str, answer: &str, result: &str| {
        let (mut child, terminal) = w.terminal(w.dir.path(), &["archive", "off"]);
        let mut screen = terminal.try_clone_reader().unwrap();
        wait_for(&mut screen, question);
        terminal.take_writer().unwrap().write_all(answer.as_bytes()).unwrap();
        wait_for(&mut screen, result);
        assert!(child.wait().unwrap().success());
    };
    answer("The originals of all of them are still there. [y/N] ", "\r", "Nothing was deleted.");
    assert!(w.stdout(&["archive"]).contains("It holds 2 sessions"));

    fs::remove_file(projects.join("past.jsonl")).unwrap();
    fs::write(root.join("p/past.jsonl.1.tmp"), "half").unwrap();
    answer(
        "1 of them is the only copy left, and would be lost for good. [y/N] ",
        "y\r",
        "Deleted 2 saved sessions.",
    );
    assert!(!root.exists());
    assert!(w.stdout(&["archive"]).starts_with("The archive is off. It holds 0 sessions"));
    assert!(projects.join("live.jsonl").exists());
}

/// Waits until the interface in a terminal shows `text`.
fn wait_for(screen: &mut impl std::io::Read, text: &str) {
    let (mut seen, mut part) = (Vec::new(), [0; 4096]);
    while !String::from_utf8_lossy(&seen).contains(text) {
        let n = screen.read(&mut part).unwrap();
        assert!(n > 0, "it ended early: {}", String::from_utf8_lossy(&seen));
        seen.extend_from_slice(&part[..n]);
    }
}

/// Closing a terminal ends the programs in it. Reading a terminal that is gone never returns.
#[test]
fn ends_when_its_terminal_is_closed() {
    use std::time::{Duration, Instant};
    let world = World::new();
    let (mut child, terminal) = world.interface(world.dir.path());
    let mut screen = terminal.try_clone_reader().unwrap();
    wait_for(&mut screen, "db-upgrade");
    drop((screen, terminal));
    let deadline = Instant::now() + Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            child.kill().unwrap();
            panic!("it still runs without a terminal");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Claude Code does not start in a folder that is gone, like a git worktree that was removed.
#[test]
fn goes_on_when_the_folder_it_was_started_in_is_deleted() {
    let world = World::new();
    let folder = world.dir.path().join("worktree");
    fs::create_dir(&folder).unwrap();
    let (mut child, terminal) = world.interface(&folder);
    let mut screen = terminal.try_clone_reader().unwrap();
    wait_for(&mut screen, "db-upgrade");
    fs::remove_dir(&folder).unwrap();
    let script = fs::read_to_string(world.claude()).unwrap().replace("db-upgrade", "renamed");
    let script = script.replacen('\n', "\n/bin/pwd > /dev/null 2>&1 || exit 1\n", 1);
    let new = world.dir.path().join("new");
    fs::write(&new, script).unwrap();
    fs::set_permissions(&new, fs::Permissions::from_mode(0o755)).unwrap();
    fs::rename(new, world.claude()).unwrap();
    // A watchdog, because reading the terminal waits for as long as nothing changes.
    let mut stop = child.clone_killer();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(20));
        let _ = stop.kill();
    });
    wait_for(&mut screen, "renamed");
    child.kill().unwrap();
}

/// Codex suspends itself on ctrl+z, where Claude Code ends.
#[test]
fn comes_back_from_a_tool_that_suspends_itself() {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    let world = World::new();
    let id = "01a2d391-e88d-7980-b467-9590b6784bf4";
    let sessions = world.dir.path().join(".codex/sessions");
    fs::create_dir_all(&sessions).unwrap();
    let work = world.dir.path().join("work").canonicalize().unwrap();
    let meta = serde_json::json!({"timestamp": "2026-12-31T11:00:00Z", "type": "session_meta", "payload": {"cwd": work}});
    let said = serde_json::json!({"timestamp": "2026-12-31T11:00:00Z", "type": "response_item", "payload": {"type": "message",
        "role": "user", "content": [{"type": "input_text", "text": "Tidy the shelves"}]}});
    fs::write(sessions.join(format!("rollout-x-{id}.jsonl")), format!("{meta}\n{said}\n")).unwrap();
    let codex = world.dir.path().join("codex");
    fs::write(&codex, "#!/bin/sh\necho \"opened $*\"\nread line\nkill -STOP $$\necho went on\n").unwrap();
    fs::set_permissions(&codex, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(world.stdout(&["history", "shelves"]).contains(id));

    let (mut child, terminal) = world.interface(world.dir.path());
    let mut screen = terminal.try_clone_reader().unwrap();
    let mut keys = terminal.take_writer().unwrap();
    // Read to the end: on a Mac, a program only ends once all that it wrote was read.
    let (send, parts) = mpsc::channel();
    std::thread::spawn(move || {
        let mut part = [0; 4096];
        while let Ok(n @ 1..) = screen.read(&mut part) {
            let _ = send.send(part[..n].to_vec());
        }
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut stop = child.clone_killer();
    let mut wait_for = |text: &str| {
        let mut seen = Vec::new();
        while !String::from_utf8_lossy(&seen).contains(text) {
            let Ok(part) = parts.recv_timeout(deadline.saturating_duration_since(Instant::now())) else {
                let _ = stop.kill();
                panic!("no {text:?} in {:?}", String::from_utf8_lossy(&seen));
            };
            seen.extend(part);
        }
    };
    wait_for("db-upgrade");
    keys.write_all(b"h").unwrap();
    wait_for("shelves");
    keys.write_all(b"c").unwrap();
    wait_for(&format!("opened resume {id}"));
    // It reads from the terminal, which only the program in front may do.
    keys.write_all(b"\n").unwrap();
    // Back in dogwatch, which asks the terminal where the cursor is.
    wait_for("\x1b[6n");
    keys.write_all(b"\x1b[1;1R").unwrap();
    wait_for("shelves");
    keys.write_all(b"q").unwrap();
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            child.kill().unwrap();
            panic!("it still runs after q");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
