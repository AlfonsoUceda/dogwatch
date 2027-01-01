//! Runs real git in temporary repositories.

use super::*;

struct Repo {
    dir: tempfile::TempDir,
}

impl Repo {
    fn new() -> Repo {
        let repo = Repo { dir: tempfile::tempdir().unwrap() };
        fs::create_dir(repo.top()).unwrap();
        repo.git(&["init", "-q", "-b", "main"]);
        repo
    }

    fn with_commit() -> Repo {
        let repo = Repo::new();
        repo.write("a.txt", "one\ntwo\nthree\n");
        repo.commit("first");
        repo
    }

    fn top(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("repo")
    }

    fn git(&self, args: &[&str]) {
        self.git_in(&self.top(), args);
    }

    fn git_in(&self, dir: &Path, args: &[&str]) {
        let out = command(dir, args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .envs([("GIT_AUTHOR_NAME", "t"), ("GIT_AUTHOR_EMAIL", "t@example.com")])
            .envs([("GIT_COMMITTER_NAME", "t"), ("GIT_COMMITTER_EMAIL", "t@example.com")])
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    fn write(&self, path: &str, content: &str) {
        fs::write(self.top().join(path), content).unwrap();
    }

    fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    fn read(&self) -> Changes {
        read(&self.target(&self.top())).unwrap()
    }

    fn target(&self, cwd: &Path) -> Target {
        Target { key: "k".into(), cwd: cwd.to_string_lossy().into_owned(), transcript: None }
    }
}

fn summary(changes: &Changes) -> Vec<(&str, Kind, usize, usize)> {
    changes.files.iter().map(|f| (f.path.as_str(), f.kind, f.added, f.removed)).collect()
}

#[test]
fn shows_commits_edits_and_new_files_since_main() {
    let repo = Repo::with_commit();
    repo.write("old name.txt", "a\nb\nc\nd\ne\n");
    repo.write("gone.txt", "x\n");
    repo.commit("second");
    repo.git(&["switch", "-q", "-c", "fix/refund"]);
    repo.write("a.txt", "one\n2\nthree\n");
    repo.commit("on the branch");
    // Main moves on, which is not the agent's doing.
    repo.git(&["switch", "-q", "main"]);
    repo.write("other.txt", "someone else\n");
    repo.commit("elsewhere");
    repo.git(&["switch", "-q", "fix/refund"]);
    repo.write("a.txt", "one\n2\nthree\nfour\n");
    repo.write("ñ new.txt", "\thello\x1b[31m\n");
    fs::remove_file(repo.top().join("gone.txt")).unwrap();
    repo.git(&["mv", "old name.txt", "new name.txt"]);

    let c = repo.read();
    assert_eq!((c.branch.as_str(), c.base.as_deref()), ("fix/refund", Some("main")));
    assert_eq!((c.commits, c.uncommitted, c.cut), (1, 4, false));
    assert_eq!(
        summary(&c),
        [
            ("a.txt", Kind::Changed, 2, 1),
            ("gone.txt", Kind::Deleted, 0, 1),
            ("new name.txt", Kind::Renamed, 0, 0),
            ("ñ new.txt", Kind::Added, 1, 0),
        ]
    );
    assert_eq!(
        c.files[0].lines,
        [
            DiffLine::Part(String::new()),
            DiffLine::Same(1, "one".into()),
            DiffLine::Removed("two".into()),
            DiffLine::Added(2, "2".into()),
            DiffLine::Same(3, "three".into()),
            DiffLine::Added(4, "four".into()),
        ]
    );
    assert_eq!(c.files[2].from.as_deref(), Some("old name.txt"));
    // Escape sequences in a file must not reach the terminal, and indentation must stay.
    assert_eq!(c.files[3].lines, [DiffLine::Added(1, "    hello".into())]);
}

#[test]
fn on_main_shows_what_is_not_pushed() {
    let repo = Repo::with_commit();
    repo.write("a.txt", "changed\n");
    let c = repo.read();
    assert_eq!((c.base.as_deref(), c.commits), (None, 0));
    assert_eq!(summary(&c), [("a.txt", Kind::Changed, 1, 3)]);

    repo.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    repo.commit("not pushed");
    let c = repo.read();
    assert_eq!((c.base.as_deref(), c.commits, c.uncommitted), (Some("origin/main"), 1, 0));
    assert_eq!(c.files.len(), 1);

    // A branch from the newer local main does not include what main itself has.
    repo.git(&["switch", "-q", "-c", "topic"]);
    let c = repo.read();
    assert_eq!((c.base.as_deref(), c.files.len()), (Some("main"), 0));
}

#[test]
fn follows_an_agent_into_its_worktree_only() {
    let repo = Repo::with_commit();
    let tree = repo.top().join(".claude/worktrees/fix");
    repo.git(&["worktree", "add", "-q", "-b", "worktree-fix", tree.to_str().unwrap()]);
    fs::write(tree.join("a.txt"), "edited\n").unwrap();
    fs::create_dir(tree.join("sub")).unwrap();

    let transcript = repo.dir.path().join("t.jsonl");
    let at = |cwd: &Path| {
        let line = |cwd: &Path| serde_json::json!({"type": "assistant", "cwd": cwd}).to_string() + "\n";
        fs::write(&transcript, line(&repo.top()) + &line(cwd) + "{\"half\": ").unwrap();
        read(&Target { transcript: Some(transcript.clone()), ..repo.target(&repo.top()) }).unwrap()
    };
    let c = at(&tree.join("sub"));
    assert_eq!((c.branch.as_str(), c.files.len()), ("worktree-fix", 1));
    assert_eq!(Path::new(&c.folder), tree);

    // The main checkout does not list the worktree as a new file.
    assert_eq!(repo.read().files, []);
    // A look at an unrelated repository is not a move.
    let other = Repo::with_commit();
    assert_eq!(at(&other.top()).branch, "main");
}

#[test]
fn copes_with_unusual_files_and_repositories() {
    let repo = Repo::new();
    repo.write("staged.txt", "s\n");
    repo.git(&["add", "-A"]);
    repo.write("new.txt", "n\n");
    assert_eq!(repo.read().files.len(), 2, "before the first commit");

    repo.write("removed.txt", "-- a/not-a-header\n");
    repo.commit("first");
    repo.write("removed.txt", "++ b/nor-this\n");
    repo.write("binary", "a\0b");
    repo.write("empty", "");
    repo.write("long.txt", &"x\n".repeat(MAX_LINES + 5));
    // Settings that change what git prints.
    repo.git(&["config", "diff.noprefix", "true"]);
    repo.git(&["config", "color.ui", "always"]);
    repo.git(&["config", "diff.external", "false"]);
    #[cfg(unix)]
    std::os::unix::fs::symlink("/dev/zero", repo.top().join("link")).unwrap();
    let c = repo.read();
    let get = |path: &str| c.files.iter().find(|f| f.path == path).unwrap();
    assert_eq!((get("removed.txt").added, get("removed.txt").removed), (1, 1));
    assert_eq!(get("binary").note, Some("binary file"));
    assert_eq!(get("empty").note, Some("empty file"));
    assert_eq!((get("long.txt").added, get("long.txt").hidden), (MAX_LINES + 5, 5));
    #[cfg(unix)]
    assert_eq!(get("link").note, Some("not a regular file"));

    repo.git(&["switch", "-q", "--detach"]);
    assert!(repo.read().branch.starts_with("no branch, at "));
}

#[test]
fn says_why_there_is_nothing_to_compare() {
    let dir = tempfile::tempdir().unwrap();
    let target =
        |cwd: PathBuf| Target { key: "k".into(), cwd: cwd.to_string_lossy().into_owned(), transcript: None };
    let error = |cwd| read(&target(cwd)).unwrap_err().to_string();
    assert_eq!(error(dir.path().join("missing")), "Its folder no longer exists.");
    assert_eq!(error(dir.path().into()), "Its folder is not in a git repository.");
}

#[cfg(unix)]
#[test]
fn a_diff_that_never_ends_is_given_up() {
    let mut slow = Command::new("sleep");
    slow.arg("60");
    let began = std::time::Instant::now();
    let error = read_diff(slow, Duration::from_millis(100)).unwrap_err().to_string();
    assert!(error.contains("did not answer") && began.elapsed() < Duration::from_secs(10), "{error}");
}
