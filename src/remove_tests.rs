use super::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;

/// A project with an agent in a worktree of its own, and a stand-in for Claude Code that refuses
/// to remove it with the words of the real one.
struct Stub {
    _dir: tempfile::TempDir,
    root: PathBuf,
    worktree: PathBuf,
    claude: PathBuf,
}

const DONE: &str = r#"{"id":"a1","cwd":"ROOT/shop","kind":"background","state":"done"}"#;

impl Stub {
    fn new() -> Stub {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (shop, claude) = (root.join("shop"), root.join("claude"));
        let worktree = shop.join(".claude/worktrees/brave-fox");
        fs::create_dir(&shop).unwrap();
        let script = r#"#!/bin/sh
cd 'ROOT/shop' || exit
[ "$1" = agents ] && exec cat ../list
echo "$*" >> ../calls
w='ROOT/shop/.claude/worktrees/brave-fox'
kept() { printf 'kept a1 — its worktree is still at “%s”\n  %s\n' "$w" "$1"; exit 1; }
[ -f ../hook ] && kept 'The WorktreeRemove hook failed.'
[ -n "$(git -C "$w" status --porcelain)" ] && kept 'The worktree has uncommitted changes. Deleting it would lose them.'
head=$(git -C "$w" rev-parse HEAD)
[ "$head" = "$(git rev-parse HEAD)" ] || [ "$4" = "$head@f00d" ] || kept "1 unpushed commit.
  push them, or discard them: claude rm a1 --discard-unpushed $head@f00d"
git worktree remove "$w" && echo 'removed a1'
"#;
        fs::write(&claude, script.replace("ROOT", root.to_str().unwrap())).unwrap();
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
        let stub = Stub { _dir: dir, root, worktree, claude };
        stub.list(DONE);
        git(&shop, &["init", "-q", "-b", "main"]);
        fs::write(shop.join("old.txt"), "old").unwrap();
        git(&shop, &["add", "old.txt"]);
        git(&shop, &["commit", "-q", "-m", "Start"]);
        git(&shop, &["worktree", "add", "-q", "-b", "fox", stub.worktree.to_str().unwrap()]);
        stub
    }

    fn list(&self, agents: &str) {
        let agents = agents.replace("ROOT", self.root.to_str().unwrap());
        fs::write(self.root.join("list"), format!("[{agents}]")).unwrap();
    }

    fn change(&self) {
        fs::write(self.worktree.join("old.txt"), "new").unwrap();
        fs::write(self.worktree.join("new file.txt"), "new").unwrap();
    }

    fn commit(&self, file: &str) {
        fs::write(self.worktree.join(file), "new").unwrap();
        git(&self.worktree, &["add", file]);
        git(&self.worktree, &["commit", "-q", "-m", "Round once"]);
    }

    fn loses(&self) -> Loss {
        match remove(&self.claude, "a1").unwrap() {
            Removed::Loses(loss) => loss,
            Removed::Gone => panic!("removed without asking"),
        }
    }

    fn error(&self, result: Result<Removed>) -> String {
        assert!(self.worktree.is_dir());
        result.unwrap_err().to_string()
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.root.join("calls")).unwrap_or_default()
    }
}

fn git(dir: &Path, args: &[&str]) {
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
    let out = Command::new("git").args(who).args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn removes_an_agent_that_loses_nothing() {
    let stub = Stub::new();
    assert_eq!(remove(&stub.claude, "a1").unwrap(), Removed::Gone);
    assert_eq!(stub.calls(), "rm a1\n");
    assert!(!stub.worktree.exists());
}

#[test]
fn uncommitted_changes_are_lost_only_when_agreed() {
    let stub = Stub::new();
    stub.change();
    let loss = stub.loses();
    assert_eq!(loss.files, ["old.txt", "new file.txt"]);
    assert_eq!(loss.describe(), "2 files that are not committed");
    assert!(stub.worktree.join("new file.txt").exists());
    assert_eq!(discard(&stub.claude, "a1", &loss).unwrap(), Removed::Gone);
    assert!(!stub.worktree.exists());
    // The project itself is left alone.
    assert_eq!(fs::read_to_string(stub.root.join("shop/old.txt")).unwrap(), "old");
}

#[test]
fn commits_that_are_not_pushed_are_lost_only_when_agreed() {
    let stub = Stub::new();
    stub.commit("fix.txt");
    let loss = stub.loses();
    assert!(loss.commits.len() == 1 && loss.commits[0].ends_with(" Round once"), "{loss:?}");
    assert_eq!(loss.describe(), "1 commit that is not pushed");
    stub.change();
    let both = stub.loses();
    assert_eq!(both.describe(), "2 files that are not committed and 1 commit that is not pushed");
    assert_eq!(discard(&stub.claude, "a1", &both).unwrap(), Removed::Gone);
    assert!(stub.calls().contains(" --discard-unpushed ") && !stub.worktree.exists());
}

#[test]
fn what_came_after_the_question_is_kept() {
    let stub = Stub::new();
    stub.change();
    let loss = stub.loses();
    stub.commit("fix.txt");
    assert!(stub.error(discard(&stub.claude, "a1", &loss)).contains("no longer the same"));
    let loss = stub.loses();
    fs::write(stub.worktree.join("later.txt"), "").unwrap();
    assert!(stub.error(discard(&stub.claude, "a1", &loss)).contains("no longer the same"));
    assert!(stub.worktree.join("later.txt").exists());
}

#[test]
fn an_agent_that_works_or_shares_its_folder_is_kept() {
    let stub = Stub::new();
    stub.change();
    let loss = stub.loses();
    let calls = stub.calls();
    let other = r#"{"id":"b2","cwd":"ROOT/shop/.claude/worktrees/brave-fox/src","state":"done"}"#;
    stub.list(&format!("{DONE},{other}"));
    assert!(stub.error(discard(&stub.claude, "a1", &loss)).contains("another agent"));
    stub.list(&DONE.replace("}", r#","status":"busy"}"#));
    assert!(stub.error(remove(&stub.claude, "a1")).contains("working again"));
    assert!(stub.error(discard(&stub.claude, "a1", &loss)).contains("working again"));
    stub.list("");
    assert!(stub.error(remove(&stub.claude, "a1")).contains("no longer there"));
    assert_eq!(stub.calls(), calls);
    assert!(stub.worktree.join("new file.txt").exists());
}

#[test]
fn other_reasons_and_repositories_are_left_to_you() {
    let stub = Stub::new();
    fs::write(stub.root.join("hook"), "").unwrap();
    assert_eq!(stub.error(remove(&stub.claude, "a1")), "The WorktreeRemove hook failed.");
    fs::remove_file(stub.root.join("hook")).unwrap();
    let inner = stub.worktree.join("inner");
    fs::create_dir(&inner).unwrap();
    git(&inner, &["init", "-q"]);
    git(&inner, &["commit", "-q", "--allow-empty", "-m", "x"]);
    assert!(stub.error(remove(&stub.claude, "a1")).contains("another git repository"));
}
