//! Runs real git, and a stand-in for `gh`.

use super::*;
use std::fs;
use std::path::Path;

fn with_checks(checks: &str) -> String {
    format!(
        r#"{{"number":7,"url":"https://github.com/acme/shop/pull/7","title":"Round \u001b[31monce","state":"OPEN","isDraft":false,"closedAt":null,
            "statusCheckRollup":[{checks}]}}"#
    )
}

#[test]
fn sums_up_the_checks() {
    let run = |name: &str, at: u8, status: &str, conclusion: &str| {
        format!(
            r#"{{"__typename":"CheckRun","name":"{name}","workflowName":"CI","status":"{status}",
                "conclusion":"{conclusion}","startedAt":"2026-12-31T10:0{at}:00Z"}}"#
        )
    };
    let status = |state: &str| {
        format!(r#"{{"__typename":"StatusContext","context":"deploy","state":"{state}","startedAt":null}}"#)
    };
    let passed = run("test", 1, "COMPLETED", "SUCCESS");
    let failed = run("test", 1, "COMPLETED", "FAILURE");
    let running = run("lint", 1, "IN_PROGRESS", "");
    for (checks, expected) in [
        (vec![], Checks::None),
        (vec![passed.clone(), run("docs", 1, "COMPLETED", "SKIPPED"), status("SUCCESS")], Checks::Passed),
        (vec![passed.clone(), running.clone()], Checks::Running),
        (vec![passed.clone(), status("PENDING")], Checks::Running),
        (vec![running, failed.clone()], Checks::Failed),
        (vec![passed.clone(), status("ERROR")], Checks::Failed),
        // Ran again after it failed.
        (vec![failed, run("test", 2, "COMPLETED", "SUCCESS")], Checks::Passed),
        (vec![passed, run("test", 2, "QUEUED", "")], Checks::Running),
    ] {
        let (pull, _) = parse(with_checks(&checks.join(",")).as_bytes()).unwrap();
        assert_eq!(pull.checks, expected, "{checks:?}");
        assert_eq!(pull.title, "Round once");
    }
}

#[test]
fn names_every_stage() {
    let label = |state: &str, draft: bool| {
        let json = with_checks(r#"{"name":"a","status":"COMPLETED","conclusion":"SUCCESS"}"#)
            .replace("OPEN", state)
            .replace(r#""isDraft":false"#, &format!(r#""isDraft":{draft}"#));
        parse(json.as_bytes()).unwrap().0.label()
    };
    assert_eq!(label("OPEN", false), "#7 open · checks passed");
    assert_eq!(label("OPEN", true), "#7 draft · checks passed");
    assert_eq!(label("MERGED", false), "#7 merged");
    assert_eq!(label("CLOSED", false), "#7 closed");
    assert!(parse(b"{}").is_none());
}

struct Desk {
    dir: tempfile::TempDir,
}

impl Desk {
    /// A repository on `main`, and a `gh` that prints `answer` and notes how it was called.
    fn new() -> Desk {
        let desk = Desk { dir: tempfile::tempdir().unwrap() };
        fs::create_dir(desk.path("repo")).unwrap();
        desk.git(&["init", "-q", "-b", "main"]);
        desk.git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "x",
        ]);
        let script = format!(
            "#!/bin/sh\necho \"$PWD $*\" >> '{0}/calls'\n[ -f '{0}/answer' ] && exec cat '{0}/answer'\n\
             cat '{0}/error' >&2\nexit 1\n",
            desk.dir.path().display()
        );
        // Written by another process: a file that this one has open for writing could be held
        // by the git of another test, and then not be run.
        let make = "printf %s \"$1\" > \"$2\" && chmod +x \"$2\"";
        let made = Command::new("sh").args(["-c", make, "sh", &script]).arg(desk.path("gh")).status();
        assert!(made.unwrap().success());
        desk.fails("no pull requests found for branch \"x\"");
        desk
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn git(&self, args: &[&str]) {
        assert!(Command::new("git").args(args).current_dir(self.path("repo")).status().unwrap().success());
    }

    fn answers(&self, json: &str) {
        fs::write(self.path("answer"), json).unwrap();
    }

    fn fails(&self, error: &str) {
        let _ = fs::remove_file(self.path("answer"));
        fs::write(self.path("error"), error).unwrap();
    }

    fn calls(&self) -> Vec<String> {
        let calls = fs::read_to_string(self.path("calls")).unwrap_or_default();
        let _ = fs::remove_file(self.path("calls"));
        calls.lines().map(String::from).collect()
    }

    fn agent(&self, transcript: Option<&Path>) -> Wanted {
        let cwd = self.path("repo").to_string_lossy().into_owned();
        let target = Target { key: "k".into(), cwd, transcript: transcript.map(Path::to_path_buf) };
        Wanted { target, started_at: 1_798_700_000_000 }
    }
}

/// Makes the watcher ask again without the wait.
fn again(watcher: &mut Watcher, wanted: &Wanted) -> Option<String> {
    watcher.known.values_mut().for_each(|k| k.due = None);
    watcher.check(wanted).unwrap();
    watcher.pulls().get("k").map(Pull::label)
}

#[test]
fn finds_the_pull_request_of_the_branch() {
    let desk = Desk::new();
    let wanted = desk.agent(None);
    let mut watcher = Watcher::new(desk.path("gh"));
    desk.answers(&with_checks(""));
    // The main branch has no pull request of its own, so GitHub is not asked.
    assert_eq!(again(&mut watcher, &wanted), None);
    assert!(desk.calls().is_empty());

    desk.git(&["switch", "-q", "-c", "fix"]);
    assert_eq!(again(&mut watcher, &wanted).as_deref(), Some("#7 open"));
    let calls = desk.calls();
    assert_eq!(calls, [format!("{} pr view --json {FIELDS}", desk.path("repo").display())]);
    // Not again right away.
    assert_eq!(watcher.check(&wanted), Ok(false));
    assert!(desk.calls().is_empty());

    // Being offline does not make it disappear, and GitHub saying so does.
    desk.fails("error connecting to api.github.com");
    assert_eq!(again(&mut watcher, &wanted).as_deref(), Some("#7 open"));
    desk.fails("no pull requests found for branch \"fix\"");
    assert_eq!(again(&mut watcher, &wanted), None);

    // An earlier branch with the same name was merged before the agent started.
    let merged = |at: &str| {
        with_checks("")
            .replace("OPEN", "MERGED")
            .replace(r#""closedAt":null"#, &format!(r#""closedAt":"{at}""#))
    };
    desk.answers(&merged("2025-01-01T00:00:00Z"));
    assert_eq!(again(&mut watcher, &wanted), None);
    desk.answers(&merged("2026-12-31T20:00:00Z"));
    assert_eq!(again(&mut watcher, &wanted).as_deref(), Some("#7 merged"));

    watcher.forget_all_but(&[]);
    assert!(watcher.pulls().is_empty());
}

#[test]
fn prefers_the_pull_request_that_the_transcript_names() {
    let desk = Desk::new();
    desk.git(&["switch", "-q", "-c", "fix"]);
    let transcript = desk.path("t.jsonl");
    fs::write(&transcript, "{}\n").unwrap();
    let wanted = desk.agent(Some(&transcript));
    let mut watcher = Watcher::new(desk.path("gh"));
    assert_eq!(watcher.check(&wanted), Ok(false));
    desk.calls();

    // A new link is followed without waiting.
    let url = "https://github.com/acme/shop/pull/7";
    let link = format!(r#"{{"type":"pr-link","prNumber":7,"prUrl":"{url}","prRepository":"acme/shop"}}"#);
    fs::write(&transcript, format!("{{}}\n{link}\n{{}}\n")).unwrap();
    desk.answers(&with_checks(""));
    assert_eq!(watcher.check(&wanted), Ok(true));
    let calls = desk.calls();
    assert!(calls.len() == 1 && calls[0].ends_with(&format!("pr view {url} --json {FIELDS}")), "{calls:?}");

    // The conversation goes on, and a later link wins. Half a line is left for the next time.
    let later = link.replace("pull/7", "pull/8");
    let (half, rest) = later.split_at(30);
    let write = |text: &str| {
        let mut file = fs::OpenOptions::new().append(true).open(&transcript).unwrap();
        std::io::Write::write_all(&mut file, text.as_bytes()).unwrap();
    };
    write(half);
    assert_eq!(watcher.check(&wanted), Ok(false));
    write(&format!("{rest}\n"));
    watcher.check(&wanted).unwrap();
    let calls = desk.calls();
    assert!(calls.len() == 1 && calls[0].contains("/pull/8 "), "{calls:?}");
}

#[test]
fn opens_the_browser() {
    let desk = Desk::new();
    let url = "https://github.com/acme/shop/pull/7";
    let error = open(&desk.path("gh"), url).unwrap_err().to_string();
    assert!(error.contains(url), "{error}");
    desk.calls();
    desk.answers("");
    open(&desk.path("gh"), url).unwrap();
    assert!(desk.calls()[0].ends_with(&format!(" pr view {url} --web")));
}

#[test]
fn does_without_gh() {
    let desk = Desk::new();
    desk.git(&["switch", "-q", "-c", "fix"]);
    let mut watcher = Watcher::new(desk.path("no-such-gh"));
    assert_eq!(watcher.check(&desk.agent(None)), Err(Missing));
}
