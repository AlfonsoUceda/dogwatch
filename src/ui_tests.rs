//! Draws the chosen design's sample data at 80x24 and compares the text on screen.

use super::*;
use crate::agents::Agent;
use crate::app::Action;
use crate::archive::Summary;
use crate::changes::{Changes, DiffLine, FileChange, Kind};
use crate::index::Index;
use chrono::{DateTime, Duration, Local, TimeZone};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use std::fs;
use std::path::Path;

struct Screen {
    _dir: tempfile::TempDir,
    app: App,
    view: View,
    terminal: Terminal<TestBackend>,
}

fn now() -> DateTime<Local> {
    Local.with_ymd_and_hms(2026, 12, 31, 14, 32, 0).unwrap()
}

type Turn = (&'static str, &'static str);

const REFUND: &[Turn] = &[
    ("user", "Refunds are a cent off on split payments. Find out why and fix it."),
    ("assistant", "Each line is rounded, then the sum is rounded again. I will round once, at the end."),
    ("Edit", "src/refund.rs"),
    ("Bash", "cargo test refund"),
    ("assistant", "Tests pass. Pushing the branch."),
    ("Bash", "git push origin fix/refund"),
];
const CURRENCY: &[Turn] = &[
    ("user", "Fix currency totals"),
    ("assistant", "The invoice. Our rounding happens before the discount is applied."),
    ("Grep", "\"rounding\" src/"),
    ("assistant", "I moved Rounding after the discount."),
];

impl Screen {
    fn new(width: u16, height: u16, agents: bool, sessions: bool) -> Screen {
        let dir = tempfile::tempdir().unwrap();
        let projects = dir.path().join("projects");
        let folder = projects.join("p");
        fs::create_dir_all(&folder).unwrap();
        let write = |id: &str, cwd: &str, ago: Duration, turns: &[Turn]| {
            let at = (now() - ago).to_rfc3339();
            let lines: String = turns
                .iter()
                .map(|(who, text)| {
                    let (kind, content) = match *who {
                        "user" | "assistant" => (*who, serde_json::json!(text)),
                        tool => (
                            "assistant",
                            serde_json::json!([{"type": "tool_use", "name": tool, "input": {"command": text}}]),
                        ),
                    };
                    let line = serde_json::json!({"type": kind, "cwd": cwd, "gitBranch": "main",
                        "permissionMode": (*who == "user").then_some("default"), "timestamp": at, "message": {"content": content}});
                    let line = if *who == "assistant" { with_usage(line, id, text) } else { line };
                    format!("{line}\n")
                })
                .collect();
            fs::write(folder.join(format!("{id}.jsonl")), lines).unwrap();
        };
        if sessions {
            write("refund", "/home/me/code/checkout-api", Duration::zero(), REFUND);
            write("webhook", "/home/me/code/api", Duration::days(1), &[("user", "Add webhook retries")]);
            write("billing", "/home/me/code/api", Duration::days(2), &[("user", "Split the billing module")]);
            write("currency", "/home/me/code/checkout-api", Duration::days(9), CURRENCY);
        }
        let mut index = Index::open(&dir.path().join("i.db"), &projects).unwrap();
        index.refresh().unwrap();
        let mut app = App::new("/no/such/claude".into(), index, "/home/me".into(), "/home/me".into());
        app.now = now();
        app.prompts = Some(dir.path().join("data/prompts.txt"));
        app.indexing = false;
        // Most tests are about conversations with everything in them.
        app.show_tools = true;
        let listed = if agents { sample_agents() } else { "[]".into() };
        app.set_agents(crate::agents::parse(listed.as_bytes())).unwrap();
        let terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        Screen { _dir: dir, app, view: View::default(), terminal }
    }

    fn text(&mut self) -> String {
        self.terminal.draw(|f| draw(f, &mut self.app, &mut self.view)).unwrap();
        let buffer = self.terminal.backend().buffer();
        let rows = buffer.content().chunks(buffer.area.width as usize);
        rows.map(|r| r.iter().map(|c| c.symbol()).collect::<String>().trim_end().to_string() + "\n").collect()
    }

    fn press(&mut self, code: KeyCode) -> Action {
        self.press_with(code, KeyModifiers::NONE)
    }

    fn press_with(&mut self, code: KeyCode, modifiers: KeyModifiers) -> Action {
        self.text();
        self.app.key(KeyEvent::new(code, modifiers), self.view.page, self.view.top).unwrap()
    }

    fn write(&mut self, text: &str) {
        for c in text.chars() {
            self.press(KeyCode::Char(c));
        }
    }

    /// Makes folders in a home directory that exists, for the first agents to be in. Returns it.
    fn with_folders(&mut self, folders: &[&str]) -> String {
        let home = self._dir.path().canonicalize().unwrap().join("home");
        let mut agents = self.app.agents.clone();
        for (i, folder) in folders.iter().enumerate() {
            fs::create_dir_all(home.join(folder)).unwrap();
            agents[i].cwd = home.join(folder).to_str().unwrap().into();
        }
        let home = home.to_str().unwrap().to_string();
        (self.app.home, self.app.launch_dir) = (home.clone(), home.clone());
        self.app.set_agents(Ok(agents)).unwrap();
        self.press(KeyCode::Home);
        home
    }

    fn highlighted(&self) -> Vec<String> {
        let buffer = self.terminal.backend().buffer();
        let mut out = vec![String::new()];
        for cell in buffer.content() {
            if cell.bg == theme().attention {
                out.last_mut().unwrap().push_str(cell.symbol());
            } else if !out.last().unwrap().is_empty() {
                out.push(String::new());
            }
        }
        out.pop();
        out
    }
}

fn with_usage(mut line: serde_json::Value, session: &str, text: &str) -> serde_json::Value {
    line["message"]["id"] = format!("{session} {text}").into();
    line["message"]["model"] = "claude-opus-5-6".into();
    line["effort"] = "high".into();
    let size = if session == "refund" { 1000 } else { 250 };
    line["message"]["usage"] = serde_json::json!({"input_tokens": size, "output_tokens": 2 * size,
        "cache_creation_input_tokens": 7 * size, "cache_read_input_tokens": 90 * size});
    line
}

fn sample_agents() -> String {
    let at = |minutes: i64| (now() - Duration::minutes(minutes)).timestamp_millis();
    serde_json::json!([
        {"id": "a1", "sessionId": "refund", "name": "fix-refund-rounding", "kind": "background",
         "cwd": "/home/me/code/checkout-api", "startedAt": at(12), "pid": 1, "state": "blocked",
         "waitingFor": "permission prompt"},
        {"id": "a2", "name": "upgrade-postgres-16", "kind": "background", "cwd": "/home/me/infra",
         "startedAt": at(41), "pid": 2, "state": "blocked", "waitingFor": "input needed"},
        {"id": "a3", "name": "search-index-rebuild", "kind": "background", "cwd": "/x", "startedAt": at(8),
         "pid": 3, "state": "working"},
        {"name": "docs-rewrite", "kind": "interactive", "cwd": "/x", "startedAt": at(60), "pid": 4,
         "status": "busy", "sessionId": "docs"},
        {"id": "a5", "name": "import-csv-orders", "kind": "background", "cwd": "/x", "startedAt": at(120),
         "state": "failed"},
        {"id": "a6", "name": "rename-env-vars", "kind": "background", "cwd": "/x", "startedAt": at(180),
         "state": "done"},
    ])
    .to_string()
}

#[test]
fn live_screen_matches_the_design() {
    let mut s = Screen::new(80, 24, true, true);
    let expected = r#"
 dogwatch   2 need you   2 working                              3 past sessions
━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┱──────────────────────────────────────────────
 NEEDS YOU          p by project ┃ fix-refund-rounding               background
▌ ! fix-refund-rounding      12m ┃ ~/code/checkout-api · main · started 14:20
▌   permission · checkout-api    ┃ Opus 5.6 · high effort · manual mode
  ! upgrade-postgres-16      41m ┃
    question · infra             ┃        payments. Find out why and fix it.
 WORKING                         ┃
  ● search-index-rebuild      8m ┃ claude Each line is rounded, then the sum is
 OPEN IN ANOTHER TERMINAL        ┃        rounded again. I will round once, at
  ◇ docs-rewrite              1h ┃        the end.
 FINISHED                        ┃
  ✕ import-csv-orders         2h ┃ tool   Edit  src/refund.rs
  ✓ rename-env-vars           3h ┃ tool   Bash  cargo test refund
                                 ┃
                                 ┃ claude Tests pass. Pushing the branch.
                                 ┃
                                 ┃ tool   Bash  git push origin fix/refund
                                 ┃
                                 ┃  ! Waiting for permission
                                 ┃  Only Claude Code can show what it asks.
                                 ┃  Press c to open it, and ctrl+z to return.
━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┹──────────────────────────────────────────────
 enter read   d diff   x stop   n new   / search   h history   a ask   ? help
"#
    .trim_start_matches('\n');
    let text = s.text();
    assert_eq!(text, expected, "\n{text}");
}

#[test]
fn groups_agents_by_project() {
    let mut s = Screen::new(80, 24, true, true);
    let mut agents = s.app.agents.clone();
    let mut set = |name: &str, cwd: &str, project: &str| {
        let a = agents.iter_mut().find(|a| a.name.as_deref() == Some(name)).unwrap();
        (a.cwd, a.project) = (cwd.into(), project.into());
    };
    set(
        "search-index-rebuild",
        "/home/me/code/checkout-api/.claude/worktrees/s",
        "/home/me/code/checkout-api",
    );
    set("docs-rewrite", "/home/me/code/web", "/home/me/code/web");
    set("import-csv-orders", "/home/me/old/web", "/home/me/old/web");
    set("rename-env-vars", "/home/me/infra", "/home/me/infra");
    s.app.set_agents(Ok(agents)).unwrap();
    s.press(KeyCode::Down);
    s.press(KeyCode::Char('p'));
    let expected = r#"
 checkout-api         p by state
  ! fix-refund-rounding      12m
    permission
  ● search-index-rebuild      8m
 infra
▌ ! upgrade-postgres-16      41m
▌   question
  ✓ rename-env-vars           3h
 code/web
  ◇ docs-rewrite              1h
 old/web
  ✕ import-csv-orders         2h
"#
    .trim_start_matches('\n');
    let text = s.text();
    let list: Vec<&str> = text.lines().skip(2).take(12).map(|l| l.split('┃').next().unwrap()).collect();
    let list: String = list.iter().map(|l| format!("{}\n", l.trim_end())).collect();
    assert_eq!(list, expected, "\n{text}");

    // Remembered by the next start, until it is switched back.
    let start = |s: &Screen| {
        let index = Index::open(&s._dir.path().join("i.db"), &s._dir.path().join("projects")).unwrap();
        App::new("/no/such/claude".into(), index, "/home/me".into(), "/home/me".into()).by_project
    };
    assert!(start(&s));
    s.press(KeyCode::Char('p'));
    assert!(s.text().contains("NEEDS YOU") && !start(&s));
    assert_eq!(s.app.current().unwrap().name, "upgrade-postgres-16");
}

#[test]
fn searches_highlights_and_steps_through_matches() {
    let mut s = Screen::new(80, 24, true, true);
    s.press(KeyCode::Char('/'));
    s.write("round");
    s.press(KeyCode::Down);
    let text = s.text();
    assert!(text.contains("2 sessions") && text.contains("history · all projects"), "{text}");
    assert!(text.contains("match 1 of 3") && text.contains("3 hits"), "{text}");
    assert!(s.highlighted().iter().filter(|h| h.eq_ignore_ascii_case("round")).count() >= 4);
    s.press_with(KeyCode::Char('p'), KeyModifiers::CONTROL);
    assert!(s.text().contains("match 3 of 3"));
    s.press(KeyCode::Esc);
    // A past session is not among the agents, so the one from before is selected again.
    assert_eq!(s.app.current().unwrap().key, "refund");
    // In the history, the session that was found stays selected.
    s.press(KeyCode::Char('h'));
    s.press(KeyCode::Char('/'));
    s.write("discount");
    s.press(KeyCode::Esc);
    assert!(s.app.history);
    assert_eq!(s.app.current().unwrap().key, "currency");
    s.press(KeyCode::Char('/'));
    s.write("zzz");
    assert!(s.text().contains("Nothing found."));
}

#[test]
fn asks_a_question_and_leads_to_its_sources() {
    let mut s = Screen::new(80, 24, true, true);
    s.press(KeyCode::Char('a'));
    assert!(s.text().contains("Ask about your past sessions"));
    assert!(matches!(s.press(KeyCode::Enter), Action::None));
    s.write("Why were totals off?");
    let Action::Ask { question, earlier } = s.press(KeyCode::Enter) else { panic!("did not ask") };
    assert_eq!((question.as_str(), earlier.len()), ("Why were totals off?", 0));
    s.app.asking_step(&crate::ask::Step::Read("currency".into()));
    assert!(s.text().contains("Reading Fix currency totals"));
    assert!(s.text().contains("claude ⠋ Looking…") && s.view.spinning);
    let answer = "Rounding came before the discount [session:currency]. Refunds too [session:refund].";
    s.app.finish_asking(Ok(answer.into())).unwrap();
    let text = s.text();
    assert!(text.contains(" 1 Fix currency totals") && text.contains("[1]. Refunds too [2]."), "{text}");
    assert!(text.contains("  2 fix-refund-rounding") && !text.contains("session:"), "{text}");

    s.write("When?");
    let Action::Ask { earlier, .. } = s.press(KeyCode::Enter) else { panic!("did not ask") };
    assert_eq!(earlier, [("Why were totals off?".to_string(), answer.to_string())]);
    assert!(matches!(s.press(KeyCode::Esc), Action::StopAsking));
    assert!(s.text().contains("Stopped."));
    // A late answer to a stopped question changes nothing.
    s.app.finish_asking(Ok("late".into())).unwrap();
    assert!(!s.text().contains("late"));
    s.press(KeyCode::Esc);
    assert!(s.text().contains("NEEDS YOU"));
    assert_eq!(s.app.current().unwrap().key, "refund");
}

#[test]
fn a_source_stays_selected_after_asking() {
    let mut s = Screen::new(80, 24, true, true);
    s.press(KeyCode::Char('h'));
    s.press(KeyCode::Char('a'));
    s.write("x");
    s.press(KeyCode::Enter);
    s.app.finish_asking(Ok("A [session:billing] b [session:currency]".into())).unwrap();
    s.press(KeyCode::Down);
    s.press(KeyCode::Esc);
    assert_eq!(s.app.current().unwrap().key, "currency");
}

#[test]
fn stop_asks_first_and_keeps_its_target() {
    let mut s = Screen::new(80, 24, true, true);
    s.press(KeyCode::Char('x'));
    assert!(s.text().contains("Stop fix-refund-rounding?"));
    assert!(matches!(s.press(KeyCode::Char('n')), Action::None));
    s.press(KeyCode::Char('x'));
    // The agent leaves the list while the question is open.
    let agents: Vec<Agent> = s.app.agents.drain(1..).collect();
    s.app.set_agents(Ok(agents)).unwrap();
    assert!(matches!(s.press(KeyCode::Char('y')), Action::Stop(id, _) if id == "a1"));
}

/// Selects an agent that is done, in a worktree with work that is nowhere else, and removes it.
fn removing(s: &mut Screen) -> (crate::app::Removal, crate::remove::Loss) {
    s.press(KeyCode::End);
    s.press(KeyCode::Char('x'));
    assert!(s.text().contains("Remove rename-env-vars from the list?"));
    let Action::Remove(of, None) = s.press(KeyCode::Char('y')) else { panic!("did not remove") };
    assert_eq!(of.id, "a6");
    let files = (1..30).map(|i| format!("src/part{i}.rs")).collect();
    (of, crate::remove::Loss::sample(files, vec![".env".into()], vec!["0a8236f Rename the variables".into()]))
}

#[test]
fn removing_a_finished_agent_asks_first() {
    let mut s = Screen::new(80, 24, true, true);
    s.press(KeyCode::End);
    assert!(s.text().contains("x remove"));
    s.press(KeyCode::Char('x'));
    assert!(matches!(s.press(KeyCode::Char('n')), Action::None));
    let (of, _) = removing(&mut s);
    // Not twice at once.
    s.press(KeyCode::Char('x'));
    assert!(s.text().contains("still going on"));
    s.app.removed(of, Ok(crate::remove::Removed::Gone));
    assert!(s.text().contains("Removed. Its conversation stays in your history."));
}

#[test]
fn work_is_deleted_only_with_a_key_of_its_own() {
    use crate::remove::Removed;
    let mut s = Screen::new(80, 24, true, true);
    for key in [KeyCode::Char('y'), KeyCode::Char('x'), KeyCode::Enter, KeyCode::Esc] {
        let (of, loss) = removing(&mut s);
        s.app.removed(of, Ok(Removed::Loses(loss)));
        let text = s.text();
        for part in ["you lose 29", "git ignores", "src/part1.rs", "and more", "ctrl+x delete for good"] {
            assert!(text.contains(part), "{part}: {text}");
        }
        assert!(matches!(s.press(key), Action::None));
        assert!(!s.text().contains("you lose"));
    }
    let (of, loss) = removing(&mut s);
    s.app.removed(of, Ok(Removed::Loses(loss.clone())));
    let action = s.press_with(KeyCode::Char('x'), KeyModifiers::CONTROL);
    assert!(matches!(action, Action::Remove(of, Some(agreed)) if of.id == "a6" && agreed == loss));
}

#[test]
fn the_question_about_lost_work_does_not_interrupt() {
    use crate::remove::Removed;
    let mut s = Screen::new(120, 24, true, true);
    let (of, loss) = removing(&mut s);
    s.press(KeyCode::Char('n'));
    s.app.removed(of, Ok(Removed::Loses(loss)));
    s.write("Fix it");
    assert!(s.text().contains("Fix it"));
    assert!(s.text().contains("rename-env-vars stays: it has 29 files"));
}

#[test]
fn new_agent_prompt_is_passed_as_text() {
    let mut s = Screen::new(80, 24, true, true);
    let home = s.with_folders(&["code/checkout-api"]);
    s.press(KeyCode::Char('n'));
    assert!(matches!(s.press(KeyCode::Enter), Action::None));
    s.write("--help ");
    s.app.paste("two\nlines").unwrap();
    for key in [KeyCode::Tab, KeyCode::Down, KeyCode::Enter] {
        s.press(key);
    }
    assert!(s.text().contains("in ~/code/checkout-api"));
    let Action::Start(command, _) = s.press(KeyCode::Enter) else { panic!("did not start") };
    let args: Vec<_> = command.get_args().map(|a| a.to_str().unwrap()).collect();
    let [first, "--settings", settings, "--", prompt] = args[..] else { panic!("{args:?}") };
    assert_eq!((first, prompt), ("--bg", "--help two\nlines"));
    let settings: serde_json::Value = serde_json::from_str(settings).unwrap();
    assert_eq!(settings["hooks"]["PermissionRequest"][0]["hooks"][0]["args"][0], "hook");
    assert_eq!(command.get_current_dir().unwrap(), Path::new(&home).join("code/checkout-api"));
}

#[test]
fn picks_the_project_of_a_new_agent() {
    let mut s = Screen::new(80, 24, true, true);
    let home = s.with_folders(&["code/checkout-api", "infra", "code/storefront", "old/storefront"]);
    fs::create_dir_all(format!("{home}/code/brand new")).unwrap();
    let list = |s: &mut Screen| {
        let text = s.text();
        let right = text.lines().skip(5).map(|l| l.split('┃').nth(1).unwrap_or("").trim().to_string());
        right.take_while(|l| !l.is_empty()).collect::<Vec<_>>()
    };
    s.press(KeyCode::Char('n'));
    s.write("Fix it");
    s.press(KeyCode::Tab);
    // Where it would start now, the project of the selected agent, and then the last used. The
    // folders of the other agents and sessions are gone.
    let all = list(&mut s);
    let names: Vec<_> = all.iter().map(|l| l.split_whitespace().take(3).collect::<Vec<_>>()).collect();
    assert_eq!(names[0], ["▌", "~"], "{all:?}");
    assert_eq!(names[1], ["checkout-api", "~/code", "12m"]);
    assert_eq!(names[2], ["storefront", "~/code", "8m"]);
    assert_eq!(names[3], ["infra", "~", "41m"]);
    assert_eq!(names[4], ["storefront", "~/old", "1h"]);
    assert_eq!(names.len(), 5);

    // Going back changes nothing.
    s.press(KeyCode::Down);
    s.press(KeyCode::Esc);
    assert!(s.text().contains("in ~\n") && s.text().contains("Fix it█"), "{}", s.text());

    s.press(KeyCode::Tab);
    s.write("store");
    assert_eq!(list(&mut s).len(), 2);
    s.press(KeyCode::Down);
    s.press(KeyCode::Enter);
    assert!(s.text().contains("in ~/old/storefront\n") && s.text().contains("Fix it█"), "{}", s.text());

    // A project without sessions is found by its path only.
    s.press(KeyCode::Tab);
    s.write("brand");
    assert!(s.text().contains("No project found") && !s.text().contains("enter pick"), "{}", s.text());
    assert!(matches!(s.press(KeyCode::Enter), Action::None));
    s.press_with(KeyCode::Char('u'), KeyModifiers::CONTROL);
    s.app.paste("~/code/brand ne").unwrap();
    assert!(s.text().contains("no folder with this path"), "{}", s.text());
    s.app.paste("w/\n").unwrap();
    assert!(s.text().contains("▌ brand new  ~/code"), "{}", s.text());
    s.press(KeyCode::Enter);
    let Action::Start(command, task) = s.press(KeyCode::Enter) else { panic!("did not start") };
    let new = Path::new(&home).join("code/brand new");
    assert_eq!(command.get_current_dir().unwrap(), new);

    // One that could not start, because the folder is not trusted yet, keeps its folder.
    s.app.launched(task, Err(anyhow::anyhow!("not trusted.")));
    s.press(KeyCode::Char('n'));
    assert!(s.text().contains("in ~/code/brand new\n"), "{}", s.text());
    // Closing it keeps them too, unless the field is empty.
    s.press(KeyCode::Esc);
    assert!(s.text().contains("Kept what you typed. Press n"), "{}", s.text());
    s.press(KeyCode::Char('n'));
    assert!(s.text().contains("in ~/code/brand new\n"), "{}", s.text());
    s.press_with(KeyCode::Char('u'), KeyModifiers::CONTROL);
    s.press(KeyCode::Esc);
    s.press(KeyCode::Char('n'));
    assert!(s.text().contains("in ~\n"), "{}", s.text());
}

#[test]
fn many_projects_fit_a_small_window() {
    for (w, h) in [(30, 8), (64, 12), (80, 24)] {
        let mut s = Screen::new(w, h, true, true);
        let home = s.with_folders(&["code"]);
        let mut agents = s.app.agents.clone();
        for n in 1..=40 {
            let cwd = format!("{home}/{n}-{}", "x".repeat(n * 3));
            fs::create_dir_all(&cwd).unwrap();
            agents.push(Agent { cwd, started_at: -(n as i64), ..Default::default() });
        }
        s.app.set_agents(Ok(agents)).unwrap();
        s.press(KeyCode::Char('n'));
        s.press(KeyCode::Tab);
        for _ in 0..45 {
            s.press(KeyCode::Down);
        }
        let text = s.text();
        assert!(text.contains("▌ 40-x"), "{text}");
        s.write(&"long ".repeat(30));
        s.text();
    }
}

#[test]
fn starts_an_agent_from_a_saved_prompt() {
    let mut s = Screen::new(80, 24, true, true);
    let ctrl = |s: &mut Screen, c| s.press_with(KeyCode::Char(c), KeyModifiers::CONTROL);
    s.press(KeyCode::Char('n'));
    assert!(s.text().contains("ctrl+s keeps a prompt"));
    for prompt in ["Fix the failing tests", "Update the dependencies"] {
        ctrl(&mut s, 'u');
        s.write(prompt);
        assert!(s.text().contains("ctrl+s save"));
        ctrl(&mut s, 's');
    }
    s.press(KeyCode::Esc);

    // Going through the saved prompts keeps what was typed.
    s.press(KeyCode::Char('n'));
    s.write("Half a thought");
    s.press(KeyCode::Down);
    s.press(KeyCode::Down);
    s.press(KeyCode::Down);
    assert!(s.text().contains("▌ Update the dependencies"), "{}", s.text());
    s.press(KeyCode::Up);
    assert!(s.text().contains("▌ Fix the failing tests"), "{}", s.text());
    s.press(KeyCode::Up);
    assert!(s.text().contains(" Half a thought█"), "{}", s.text());

    // A saved prompt can be completed before it starts, which does not change the saved one.
    s.press(KeyCode::Down);
    s.write(" in billing");
    assert!(!s.text().contains("▌ Fix"), "{}", s.text());
    let Action::Start(command, _) = s.press(KeyCode::Enter) else { panic!("did not start") };
    assert_eq!(command.get_args().last().unwrap(), "Fix the failing tests in billing");

    // What is forgotten stays in the field, so it can be saved again.
    let file = s._dir.path().join("data/prompts.txt");
    s.press(KeyCode::Char('n'));
    s.press(KeyCode::Down);
    ctrl(&mut s, 'd');
    assert_eq!(fs::read_to_string(&file).unwrap(), "Update the dependencies\n");
    assert!(s.text().contains("Forgotten"));
    ctrl(&mut s, 's');
    assert_eq!(fs::read_to_string(&file).unwrap(), "Update the dependencies\nFix the failing tests\n");
}

#[test]
fn saved_prompts_survive_other_editors() {
    let mut s = Screen::new(80, 24, true, true);
    let file = s._dir.path().join("data/prompts.txt");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    s.press(KeyCode::Char('n'));
    // Written by hand while the dialog was open, without a line break at the end.
    fs::write(&file, "One\n\n  Two").unwrap();
    s.write("Three");
    s.press_with(KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert_eq!(fs::read_to_string(&file).unwrap(), "One\nTwo\nThree\n");

    // A file that cannot be read is never replaced.
    fs::write(&file, b"\xff\xfe").unwrap();
    s.write("!");
    s.press_with(KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert!(s.text().contains("could not read"), "{}", s.text());
    assert_eq!(fs::read(&file).unwrap(), b"\xff\xfe");
}

#[test]
fn starts_an_agent_with_a_skill() {
    let mut s = Screen::new(80, 24, true, true);
    s.with_folders(&["code/checkout-api"]);
    s.press(KeyCode::Char('n'));
    assert_eq!(s.app.wanted_skills(), None);
    s.write("/");
    assert!(s.text().contains("Looking for skills"), "{}", s.text());
    let folder = s.app.wanted_skills().unwrap();
    let skill = |name: &str, hint: &str| crate::skills::Skill {
        name: name.into(),
        description: format!("About {name}"),
        argument_hint: hint.into(),
        ..Default::default()
    };
    let skills = vec![skill("deploy", ""), skill("fix-issue", "[issue]"), skill("fix-tests", "")];
    s.app.set_skills(folder, Ok(skills.clone()));
    assert!(s.text().contains("▌ /deploy     About deploy"), "{}", s.text());

    // Enter picks the skill first, so that it can be told more.
    s.write("fi");
    s.press(KeyCode::Down);
    assert!(s.text().contains("▌ /fix-tests"), "{}", s.text());
    s.press(KeyCode::Up);
    assert!(matches!(s.press(KeyCode::Enter), Action::None));
    assert!(s.text().contains(" /fix-issue █"), "{}", s.text());
    assert!(
        s.text().contains(" [issue] About fix-issue") && s.text().contains("enter start"),
        "{}",
        s.text()
    );
    s.write("42");
    let Action::Start(command, _) = s.press(KeyCode::Enter) else { panic!("did not start") };
    assert_eq!(command.get_args().last().unwrap(), "/fix-issue 42");

    // A name typed in full starts at once, and so does something that is no skill.
    for prompt in ["/deploy", "/etc/hosts is wrong"] {
        s.press(KeyCode::Char('n'));
        s.write(prompt);
        let Action::Start(command, _) = s.press(KeyCode::Enter) else { panic!("did not start") };
        assert_eq!(command.get_args().last().unwrap(), prompt);
    }

    // Another project has other skills.
    s.press(KeyCode::Char('n'));
    s.write("/");
    for key in [KeyCode::Tab, KeyCode::Down, KeyCode::Enter] {
        s.press(key);
    }
    assert!(s.text().contains("Looking for skills"), "{}", s.text());
    let folder = s.app.wanted_skills().unwrap();
    s.app.set_skills(folder.clone(), Err("no answer".into()));
    assert!(s.text().contains("Can't list skills: no answer"), "{}", s.text());

    // A saved prompt can be a skill too.
    s.app.set_skills(folder, Ok(skills));
    s.write("deploy");
    s.press_with(KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert!(s.text().contains("▌ /deploy") && s.text().contains("SAVED PROMPTS"), "{}", s.text());
}

#[test]
fn many_skills_fit_a_small_window() {
    for (w, h) in [(30, 8), (64, 12), (80, 24)] {
        let mut s = Screen::new(w, h, true, true);
        s.press(KeyCode::Char('n'));
        s.write("/");
        let skills = (1..=40).map(|n| crate::skills::Skill {
            name: format!("skill-{n}-{}", "x".repeat(n)),
            description: "long ".repeat(50),
            ..Default::default()
        });
        s.app.set_skills(s.app.wanted_skills().unwrap(), Ok(skills.collect()));
        for _ in 0..45 {
            s.press(KeyCode::Down);
        }
        let text = s.text();
        assert!(h < 12 || text.contains("▌ /skill-40-x"), "{text}");
    }
}

#[test]
fn many_saved_prompts_fit_a_small_window() {
    for (w, h) in [(30, 8), (64, 12), (80, 24)] {
        let mut s = Screen::new(w, h, true, true);
        let file = s._dir.path().join("data/prompts.txt");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let prompts: String = (1..=40).map(|n| format!("{n} {}\n", "long prompt ".repeat(30))).collect();
        fs::write(&file, prompts).unwrap();
        s.press(KeyCode::Char('n'));
        for _ in 0..40 {
            s.press(KeyCode::Down);
        }
        let text = s.text();
        assert!(h < 12 || text.contains("▌ 40 long"), "{text}");
    }
}

#[test]
fn titles_states_in_large_projects() {
    let mut s = Screen::new(80, 24, true, true);
    let mut agents = s.app.agents.clone();
    for a in &mut agents {
        let small = a.name.as_deref() == Some("upgrade-postgres-16");
        a.project = if small { "/home/me/infra" } else { "/home/me/code/shop" }.into();
    }
    s.app.set_agents(Ok(agents.clone())).unwrap();
    s.press(KeyCode::Char('p'));
    let list = |s: &mut Screen| -> String {
        let text = s.text();
        let rows = text.lines().skip(2).map(|l| l.split('┃').next().unwrap().trim_end());
        rows.take_while(|l| !l.is_empty()).map(|l| format!("{l}\n")).collect()
    };
    let expected = r#"
 infra                p by state
  ! upgrade-postgres-16      41m
    question
 shop
  needs you
▌ ! fix-refund-rounding      12m
▌   permission
  working
  ● search-index-rebuild      8m
  open in another terminal
  ◇ docs-rewrite              1h
  finished
  ✕ import-csv-orders         2h
  ✓ rename-env-vars           3h
"#
    .trim_start_matches('\n');
    let text = list(&mut s);
    assert_eq!(text, expected, "\n{text}");

    // Below four agents the symbols are enough.
    agents.retain(|a| !matches!(a.name.as_deref(), Some("import-csv-orders" | "docs-rewrite")));
    s.app.set_agents(Ok(agents)).unwrap();
    let text = list(&mut s);
    assert!(!text.contains("  working\n") && !text.contains("  finished\n"), "{text}");
}

#[test]
fn selection_follows_a_conversation_between_groups() {
    let mut s = Screen::new(80, 24, true, true);
    let mut agents = s.app.agents.clone();
    agents.retain(|a| a.id.as_deref() != Some("a1"));
    s.app.set_agents(Ok(agents)).unwrap();
    assert_eq!(s.app.current().unwrap().name, "upgrade-postgres-16");
    s.press(KeyCode::Char('h'));
    let item = s.app.current().unwrap();
    assert_eq!((item.key.as_str(), item.group), ("refund", Group::History));
}

#[test]
fn history_has_a_screen_of_its_own() {
    let mut s = Screen::new(100, 24, true, true);
    s.press(KeyCode::Down);
    assert!(!s.text().contains("Fix currency totals"));
    s.press(KeyCode::Char('h'));
    let expected = r#"
 YESTERDAY
▌   Add webhook retries             api
 TUESDAY
    Split the billing module        api
 DEC 22
    Fix currency totals    checkout-api
"#
    .trim_start_matches('\n');
    let text = s.text();
    let list = text.lines().skip(2).take(6).map(|l| l.split('┃').next().unwrap().trim_end());
    let list: String = list.map(|l| format!("{l}\n")).collect();
    assert_eq!(list, expected, "\n{text}");
    assert!(text.contains("history · 3 sessions") && text.contains("esc agents"), "{text}");

    for (key, selected) in [
        (KeyCode::Left, "webhook"),
        (KeyCode::Right, "billing"),
        (KeyCode::Right, "currency"),
        (KeyCode::Right, "currency"),
        (KeyCode::Left, "billing"),
    ] {
        s.press(key);
        assert_eq!(s.app.current().unwrap().key, selected);
    }

    // The first esc leaves the conversation, and the next one the history.
    s.press(KeyCode::Tab);
    s.press(KeyCode::Esc);
    assert!(s.app.history);
    s.press(KeyCode::Esc);
    assert!(s.text().contains("NEEDS YOU"));
    assert_eq!(s.app.current().unwrap().name, "upgrade-postgres-16");
}

#[test]
fn a_resumed_session_is_followed_to_the_agents() {
    let mut s = Screen::new(80, 24, true, true);
    s.press(KeyCode::Char('h'));
    s.press(KeyCode::Right);
    // Opening it needs a `claude` to list the agents with.
    let claude = s._dir.path().join("claude");
    let listed =
        r#"[{"id":"b9","sessionId":"billing","kind":"background","cwd":"/tmp","startedAt":0,"pid":9}]"#;
    let script = format!(
        "#!/bin/sh\ncase $1 in\nagents) cat {0}.json 2>/dev/null || echo '[]' ;;\n*) echo '{listed}' > {0}.json; echo 'backgrounded · b9' ;;\nesac\n",
        claude.display()
    );
    fs::write(&claude, script).unwrap();
    fs::set_permissions(&claude, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    s.app.claude = claude;
    s.app.items[1].session.as_mut().unwrap().cwd = "/tmp".into();
    let action = s.press(KeyCode::Char('c'));
    let Action::Open(key, past) = action else { panic!("{:?}", s.app.notice) };
    let command = crate::open::prepare(&s.app.claude, &key, past.as_ref());
    let command = s.app.ready_to_open(key, command).unwrap();
    assert_eq!(command.get_args().collect::<Vec<_>>(), ["attach", "b9"]);
    let mut agents = s.app.agents.clone();
    agents[2].session_id = Some("billing".into());
    s.app.set_agents(Ok(agents)).unwrap();
    assert!(!s.app.history);
    assert_eq!(s.app.current().unwrap().key, "billing");
}

impl Screen {
    /// Adds agents that finished 2 and 9 days ago, and one of 9 days ago without a conversation.
    fn with_old_agents(&mut self) {
        let mut agents = self.app.agents.clone();
        let old = [
            ("b1", Some("billing"), "done", 2),
            ("b2", Some("currency"), "failed", 9),
            ("b3", None, "done", 9),
        ];
        agents.extend(old.map(|(id, session, state, days)| Agent {
            id: Some(id.into()),
            session_id: session.map(Into::into),
            name: Some(format!("old-{id}")),
            kind: "background".into(),
            cwd: "/home/me/code/api".into(),
            state: Some(state.into()),
            started_at: (now() - Duration::days(days)).timestamp_millis(),
            ..Default::default()
        }));
        self.app.set_agents(Ok(agents)).unwrap();
    }

    fn keys(&self) -> Vec<&str> {
        self.app.items.iter().map(|i| i.key.as_str()).collect()
    }
}

#[test]
fn agents_that_finished_long_ago_are_only_in_the_history() {
    let mut s = Screen::new(80, 30, true, true);
    assert!(!s.text().contains("older finished"));
    s.press(KeyCode::Char('f'));
    assert!(s.text().contains("No agent finished more than a day ago.") && !s.app.show_older);

    s.with_old_agents();
    let text = s.text();
    assert!(text.contains(" f show 2 older finished") && text.contains("3 past sessions"), "{text}");
    // The history could not show the one without a conversation, so it stays.
    assert!(!text.contains("old-b1") && !text.contains("old-b2") && text.contains("old-b3"), "{text}");

    s.press(KeyCode::Char('h'));
    assert_eq!(s.keys(), ["webhook", "billing", "currency"]);
    let text = s.text();
    assert!(text.contains("✓ old-b1") && text.contains("✕ old-b2"), "{text}");
    assert!(!text.contains("older finished"), "{text}");
    s.press(KeyCode::Esc);

    s.press(KeyCode::Char('f'));
    let text = s.text();
    assert!(text.contains("old-b1") && text.contains("old-b2") && text.contains(" f hide 2 older"), "{text}");
    s.press(KeyCode::End);
    s.press(KeyCode::Up);
    assert_eq!(s.app.current().unwrap().key, "currency");
    s.press(KeyCode::Char('f'));
    assert!(!s.text().contains("old-b2"));
    // By project as well.
    s.press(KeyCode::Char('p'));
    assert!(s.text().contains(" f show 2 older finished") && !s.text().contains("old-b1"));
    s.press(KeyCode::Char('h'));
    assert_eq!(s.keys(), ["webhook", "billing", "currency"]);
    assert!(s.text().contains(" YESTERDAY"));
    s.press(KeyCode::Esc);
    // The usage still finds them.
    assert!(s.app.show("billing").unwrap() && s.app.history);
}

#[test]
fn keys_of_the_list_do_nothing_on_the_right_side() {
    let mut s = Screen::new(120, 30, true, true);
    s.with_old_agents();
    // In a conversation, and in what an agent changed.
    for side in [KeyCode::Enter, KeyCode::Char('d')] {
        s.press(side);
        let before = (s.app.current().unwrap().key.clone(), s.app.diff);
        for key in ['f', 'p'] {
            s.press(KeyCode::Char(key));
            assert!(s.text().contains(&format!("{key} works in the list. Press tab first.")), "{}", s.text());
            assert!(s.app.reading && !s.app.show_older && !s.app.by_project);
            assert_eq!((s.app.current().unwrap().key.clone(), s.app.diff), before);
        }
    }
    s.press(KeyCode::Tab);
    s.press(KeyCode::Char('f'));
    s.press(KeyCode::Char('p'));
    assert!(!s.app.reading && s.app.show_older && s.app.by_project);
}

#[test]
fn agents_stay_for_a_day_after_their_last_message() {
    let mut s = Screen::new(80, 30, true, true);
    let mut agent = s.app.agents.pop().unwrap();
    // Its last message is a day old, to the second.
    (agent.session_id, agent.started_at) = (Some("webhook".into()), 0);
    s.app.set_agents(Ok(vec![agent.clone()])).unwrap();
    assert_eq!(s.app.older, 0);
    s.app.now += Duration::seconds(1);
    s.app.reload().unwrap();
    assert_eq!((s.app.older, s.app.items.len()), (1, 0));
    let text = s.text();
    assert!(text.contains("No agents from the last day.") && text.contains(" f show 1 older"), "{text}");
    // Only those that finished go.
    for state in ["working", "blocked"] {
        agent.state = Some(state.into());
        s.app.set_agents(Ok(vec![agent.clone()])).unwrap();
        assert_eq!((s.app.older, s.app.items.len()), (0, 1), "{state}");
    }
}

#[test]
fn an_old_agent_that_continues_is_followed_to_the_list() {
    let mut s = Screen::new(80, 30, true, true);
    s.with_old_agents();
    s.press(KeyCode::Char('h'));
    s.press(KeyCode::Right);
    assert_eq!(s.app.current().unwrap().key, "billing");
    // The history is for conversations.
    s.press(KeyCode::Char('d'));
    assert!(!s.app.diff && s.text().contains("Only agents have changes"));
    s.press(KeyCode::Char('r'));
    s.write("Go on");
    assert!(matches!(s.press(KeyCode::Enter), Action::Reply(_, None)));
    // It stays in place until Claude Code says that it works again.
    s.app.reload().unwrap();
    assert!(s.app.history);
    let mut agents = s.app.agents.clone();
    let agent = agents.iter_mut().find(|a| a.id.as_deref() == Some("b1")).unwrap();
    (agent.state, agent.pid) = (Some("working".into()), Some(9));
    s.app.set_agents(Ok(agents)).unwrap();
    assert!(!s.app.history);
    assert_eq!(s.app.current().unwrap().key, "billing");
}

#[test]
fn the_line_about_older_agents_can_be_reached() {
    let mut s = Screen::new(80, 12, true, true);
    s.with_old_agents();
    assert!(!s.text().contains("older finished"));
    s.press(KeyCode::End);
    assert!(s.text().contains(" f show 2 older finished"), "{}", s.text());
}

#[test]
fn usage_leads_to_past_sessions_and_agents() {
    let mut s = Screen::new(80, 24, true, true);
    assert!(s.app.show("currency").unwrap() && s.app.history);
    assert_eq!(s.app.current().unwrap().key, "currency");
    assert!(s.app.show("refund").unwrap() && !s.app.history);
    assert_eq!(s.app.current().unwrap().key, "refund");
    assert!(!s.app.show("gone").unwrap() && !s.app.history);
}

#[test]
fn starts_at_the_top_until_a_key_is_pressed() {
    let s = Screen::new(80, 24, true, true);
    let agents = s.app.agents.clone();
    let Screen { _dir, app, .. } = s;
    let start = |index| {
        let mut app = App::new("/no/such/claude".into(), index, "/home/me".into(), "/home/me".into());
        // As when it opens: the agents come after the first picture.
        app.reload().unwrap();
        assert!(app.items.is_empty());
        app
    };
    let mut app = start(app.index);
    app.set_agents(Ok(agents.clone())).unwrap();
    assert_eq!((app.selected, app.current().unwrap().group), (0, Group::NeedsYou));

    let mut app = start(app.index);
    app.key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE), 10, 0).unwrap();
    app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), 10, 0).unwrap();
    let chosen = app.current().unwrap().key.clone();
    app.set_agents(Ok(agents)).unwrap();
    assert_eq!(app.current().unwrap().key, chosen);
}

#[test]
fn pasted_lines_stay_apart() {
    let mut s = Screen::new(80, 24, true, true);
    s.press(KeyCode::Char('/'));
    for pasted in ["currency\rtotals\r", "currency\r\ntotals\r\n", "currency\ntotals"] {
        s.press_with(KeyCode::Char('u'), KeyModifiers::CONTROL);
        s.app.paste(pasted).unwrap();
        assert_eq!(s.app.query(), "currency totals");
    }
}

#[test]
fn a_message_can_have_several_lines() {
    let mut s = Screen::new(80, 24, true, true);
    s.app.prompts = Some(s._dir.path().join("prompts.txt"));
    s.press(KeyCode::Char('n'));
    s.app.paste("def f():\r    return 1\r").unwrap();
    s.press_with(KeyCode::Enter, KeyModifiers::ALT);
    s.write("Fix");
    s.press_with(KeyCode::Char('j'), KeyModifiers::CONTROL);
    s.write("it");
    let text = s.text();
    for line in ["def f():", "    return 1", "Fix", "it█"] {
        assert!(text.lines().any(|l| l.ends_with(&format!("┃  {line}"))), "{line}\n{text}");
    }
    // A saved prompt takes one line of its file.
    s.press_with(KeyCode::Char('s'), KeyModifiers::CONTROL);
    let saved = fs::read_to_string(s.app.prompts.as_ref().unwrap()).unwrap();
    assert_eq!(saved, "def f():     return 1 Fix it\n");
    let Action::Start(command, _) = s.press(KeyCode::Enter) else { panic!("did not start") };
    assert_eq!(command.get_args().last().unwrap(), "def f():\n    return 1\nFix\nit");

    // The same in an answer. Elsewhere a new line is the enter key.
    let mut agents = s.app.agents.clone();
    agents[0].waiting_for = None;
    s.app.set_agents(Ok(agents)).unwrap();
    s.press(KeyCode::Char('r'));
    s.app.paste("one\ntwo").unwrap();
    s.press_with(KeyCode::Enter, KeyModifiers::ALT);
    s.write("three");
    let Action::Reply(answer, None) = s.press(KeyCode::Enter) else { panic!("did not answer") };
    assert_eq!(answer.typed, "one\ntwo\nthree");
}

#[test]
fn a_worktree_counts_as_its_project() {
    let mut s = Screen::new(80, 24, true, true);
    s.with_folders(&["code/checkout-api/.claude/worktrees/brave-fox"]);
    assert!(s.text().contains("permission · checkout-api"), "{}", s.text());
    for key in [KeyCode::Char('n'), KeyCode::Tab, KeyCode::Down, KeyCode::Enter] {
        s.press(key);
    }
    assert!(s.text().contains("in ~/code/checkout-api\n"), "{}", s.text());
}

#[test]
fn explains_empty_and_failing_states() {
    let mut s = Screen::new(80, 24, false, false);
    assert!(s.text().contains("No agents yet."));
    s.press(KeyCode::Char('h'));
    assert!(s.text().contains("No past sessions yet."));
    s.press(KeyCode::Char('h'));
    s.app.set_agents(Err(anyhow::anyhow!("could not run claude"))).unwrap();
    assert!(s.text().contains("Can't list agents"));
    for key in ["x", "l", "j", "G", "g"] {
        s.write(key);
    }
    s.press(KeyCode::Enter);
}

fn sample_changes() -> Changes {
    let refund = FileChange {
        path: "src/refund.rs".into(),
        added: 1,
        removed: 1,
        lines: vec![
            DiffLine::Part("fn refund".into()),
            DiffLine::Same(8, "    let parts = split(total);".into()),
            DiffLine::Removed("    parts.map(round).sum()".into()),
            DiffLine::Added(9, "    round(parts.sum())".into()),
        ],
        ..Default::default()
    };
    let lines = (1..=40).map(|n| DiffLine::Added(n, format!("line {n}"))).collect();
    let test =
        FileChange { path: "tests/refund.rs".into(), kind: Kind::Added, added: 40, lines, ..refund.clone() };
    Changes {
        folder: "/home/me/code/checkout-api".into(),
        branch: "fix/refund".into(),
        base: Some("main".into()),
        commits: 1,
        uncommitted: 1,
        files: vec![refund, FileChange { removed: 0, ..test }],
        cut: false,
    }
}

#[test]
fn shows_what_an_agent_changed() {
    let mut s = Screen::new(80, 24, true, true);
    assert_eq!(s.app.wanted_changes(), None);
    s.press(KeyCode::Char('d'));
    assert!(s.text().contains("Reading the changes…"));
    let target = s.app.wanted_changes().unwrap();
    assert!(target.transcript.as_ref().unwrap().ends_with("refund.jsonl"));
    s.app.set_changes(target, Ok(sample_changes()));
    let expected = r#"
 fix-refund-rounding                                            2 files  +41 -1
 fix/refund · 1 commit since main · 1 file not committed · ~/code/checkout-api

 M src/refund.rs                                                          +1 -1
 A tests/refund.rs                                                       +40 -0

 M src/refund.rs                                                          +1 -1
     8       let parts = split(total);
       -     parts.map(round).sum()
     9 +     round(parts.sum())

 A tests/refund.rs                                                       +40 -0
     1 + line 1
"#
    .trim_start_matches('\n');
    let text = s.text();
    let body: String = text.lines().skip(2).take(13).map(|l| format!("{l}\n")).collect();
    assert_eq!(body, expected, "\n{text}");

    // The name of the file stays in view while its lines scroll by.
    s.press(KeyCode::Right);
    s.press(KeyCode::Right);
    s.press(KeyCode::Down);
    let text = s.text();
    assert!(text.lines().nth(4).unwrap().contains("tests/refund.rs"), "{text}");
    assert!(text.lines().nth(5).unwrap().ends_with("+ line 1"), "{text}");
    s.press(KeyCode::Char('G'));
    assert!(s.text().contains("line 40"));

    // Next to the list, moving on shows the next agent, and never this diff under its name.
    s.press(KeyCode::Tab);
    s.press(KeyCode::Down);
    let text = s.text();
    assert!(text.contains("NEEDS YOU") && text.contains("Reading the changes…"), "{text}");
    let target = s.app.wanted_changes().unwrap();
    s.app.set_changes(target, Err("Its folder is not in a git repository.".into()));
    assert!(s.text().contains("not in a git"));
    s.press(KeyCode::Esc);
    assert_eq!(s.app.wanted_changes(), None);

    s.press(KeyCode::Char('h'));
    s.press(KeyCode::Char('d'));
    assert!(s.text().contains("Only agents have changes to show"));
}

#[test]
fn closing_the_changes_keeps_the_keys_on_their_side() {
    let mut s = Screen::new(140, 24, true, true);
    s.press(KeyCode::Char('d'));
    assert!(s.app.reading && s.app.showing_changes());
    s.press(KeyCode::Char('d'));
    // The conversation takes their place, and the keys scroll it.
    assert!(s.app.reading && !s.app.showing_changes());
    let selected = s.app.selected;
    s.press(KeyCode::Down);
    assert_eq!(s.app.selected, selected);

    // From the list, they close without leaving it.
    s.press(KeyCode::Char('d'));
    s.press(KeyCode::Tab);
    s.press(KeyCode::Char('d'));
    assert!(!s.app.reading && !s.app.showing_changes());

    // `esc` still goes back to the list.
    s.press(KeyCode::Char('d'));
    s.press(KeyCode::Esc);
    assert!(!s.app.reading && !s.app.showing_changes());
}

#[test]
fn warns_when_agents_share_a_folder() {
    let mut s = Screen::new(80, 24, true, true);
    s.app.agents[1].cwd = "/home/me/code/checkout-api".into();
    s.press(KeyCode::Char('d'));
    let target = s.app.wanted_changes().unwrap();
    s.app.set_changes(target.clone(), Ok(sample_changes()));
    assert!(s.text().contains("1 other agent started in this folder"));
    let folder = "/home/me/code/checkout-api/.claude/worktrees/x".into();
    s.app.set_changes(target, Ok(Changes { folder, ..sample_changes() }));
    assert!(!s.text().contains("other agent"));
}

#[test]
fn usage_by_session_and_project() {
    let mut s = Screen::new(80, 24, true, true);
    s.press(KeyCode::Char('u'));
    let text = s.text();
    // Two answers of 100K in one session, and two of 25K in the other.
    assert!(text.contains("last 30 days · 250K tokens"), "{text}");
    assert!(text.contains("cache reads      225K") && text.contains("Opus 5.6         250K"), "{text}");
    assert!(text.contains("tokens per day · most: 200K today"), "{text}");
    s.press(KeyCode::Down);
    let text = s.text();
    // A session goes by the name of its live agent.
    assert!(text.contains("▌ fix-refund-rounding       200K") && text.contains("80% of the list"), "{text}");

    s.press(KeyCode::Char('t'));
    s.press(KeyCode::Char('t'));
    assert!(s.text().contains("today · 200K tokens"));
    s.press(KeyCode::Left);
    s.press(KeyCode::Left);
    s.press(KeyCode::Tab);
    s.press(KeyCode::Down);
    let text = s.text();
    assert!(text.contains("PROJECTS") && text.contains("~/code/checkout-api · 2 sessions\n"), "{text}");
    assert!(matches!(s.press(KeyCode::Enter), Action::None));
    // Agents that need you are counted here too, also in a narrow window.
    assert!(s.text().contains("dogwatch   2 need you   usage · checkout-api"));
    s.terminal = Terminal::new(TestBackend::new(40, 24)).unwrap();
    assert!(s.text().contains("2 need you"));
    s.terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    s.press(KeyCode::Esc);
    assert!(s.text().contains("▌ checkout-api"));
    s.press(KeyCode::Esc);
    assert!(s.text().contains("NEEDS YOU"));
}

#[test]
fn frames_the_side_that_the_keys_go_to() {
    let mut s = Screen::new(80, 24, true, true);
    // The top line on both sides, and the colours of an agent that needs you and its name.
    let look = |s: &mut Screen| {
        let text = s.text();
        let top: Vec<char> = text.lines().nth(1).unwrap().chars().collect();
        let buffer = s.terminal.backend().buffer();
        let colour = |x: u16| buffer[(x, 3)].fg;
        // The title of the right side is one line up.
        (top[0], top[33], top[79], colour(2), colour(4), buffer[(35, 2)].fg)
    };
    let t = theme();
    let faded = |percent| crate::theme::fade(t.text, percent);
    let list = ('━', '┱', '─', t.attention, t.text, faded(30));
    let right = ('─', '┲', '━', t.attention, faded(40), t.text);
    assert_eq!(look(&mut s), list);
    s.press(KeyCode::Enter);
    assert_eq!(look(&mut s), right);
    s.press(KeyCode::Tab);
    assert_eq!(look(&mut s), list);
    // What you type goes to the right side, except for a search.
    let help = (right.0, right.1, right.2, right.3, right.4, t.working);
    for (key, side) in [('n', right), ('?', help), ('x', list)] {
        s.press(KeyCode::Char(key));
        assert_eq!(look(&mut s), side, "{key}");
        s.press(KeyCode::Esc);
        assert_eq!(look(&mut s), list, "after {key}");
    }
    s.press(KeyCode::Char('a'));
    assert_eq!(look(&mut s).1, '┲');
    s.press(KeyCode::Esc);
    s.press(KeyCode::Char('/'));
    assert_eq!(look(&mut s).1, '┱');
}

#[test]
fn draws_at_every_size() {
    for (w, h) in [(1, 1), (29, 8), (30, 8), (63, 10), (64, 10), (100, 30), (200, 60)] {
        let mut s = Screen::new(w, h, true, true);
        for key in ["", "?", "q", "n", "text"] {
            s.write(key);
            s.text();
        }
        s.press(KeyCode::Esc);
        for key in ["u", "t", "t", "t", "j", "?", "q", "u"] {
            s.write(key);
            s.text();
        }
        for key in [KeyCode::Char('h'), KeyCode::Right, KeyCode::Tab, KeyCode::Char('/'), KeyCode::Esc] {
            s.press(key);
            s.text();
        }
        s.press(KeyCode::Char('h'));
        s.press(KeyCode::Char('p'));
        s.text();
        s.press(KeyCode::Tab);
        s.text();
        s.press(KeyCode::PageUp);
        s.press(KeyCode::Char('d'));
        if let Some(target) = s.app.wanted_changes() {
            s.app.set_changes(target, Ok(sample_changes()));
        }
        for key in [KeyCode::Right, KeyCode::Tab, KeyCode::Left, KeyCode::PageDown] {
            s.press(key);
            s.text();
        }
        s.press(KeyCode::Char('/'));
        s.write("round");
        s.text();
        s.press(KeyCode::Esc);
        s.press(KeyCode::Char('a'));
        s.text();
        s.write(&"a long question ".repeat(20));
        s.press(KeyCode::Enter);
        s.text();
        s.app.finish_asking(Ok("a long answer [session:billing]\n\n".repeat(20))).unwrap();
        s.press(KeyCode::PageDown);
        s.text();
    }
}

#[test]
fn says_when_a_session_is_only_in_the_archive() {
    let mut s = Screen::new(80, 24, false, true);
    s.press(KeyCode::Char('h'));
    assert!(!s.text().contains("from your archive"));
    fs::remove_file(s._dir.path().join("projects/p/refund.jsonl")).unwrap();
    s.app.reload().unwrap();
    assert!(s.text().contains("from your archive"));
}

#[test]
fn history_shows_the_state_of_the_archive() {
    let mut s = Screen::new(100, 24, true, true);
    let root = "/home/me/.local/share/dogwatch/archive/-home-me--claude-projects";
    s.app.archive = Some(Summary { on: true, sessions: 244, bytes: 218_900_000, root: Some(root.into()) });
    assert!(!s.text().contains("archive on"), "only the history has it");
    s.press(KeyCode::Char('h'));
    let text = s.text();
    let left: Vec<String> = text.lines().map(|l| l.chars().take(40).collect::<String>()).collect();
    let at = left.iter().position(|l| l.contains("archive on · 244 sessions · 218.9 MB")).expect(&text);
    let path: String = left[at + 1..22].iter().map(|l| l.trim()).collect();
    assert_eq!(path, root.replacen("/home/me", "~", 1), "{text}");

    // A search covers it, and a small window keeps its rows for the list.
    s.press(KeyCode::Char('/'));
    assert!(!s.text().contains("archive on"));
    s.press(KeyCode::Esc);
    s.terminal = Terminal::new(TestBackend::new(100, 16)).unwrap();
    let text = s.text();
    assert!(text.contains("archive on") && !text.contains("~/.local"), "{text}");
    s.terminal = Terminal::new(TestBackend::new(100, 12)).unwrap();
    assert!(!s.text().contains("archive on"));

    s.terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
    s.app.archive = Some(Summary { on: false, sessions: 0, bytes: 0, root: None });
    let text = s.text();
    assert!(text.contains("archive off") && !text.contains("0 sessions"), "{text}");
}

#[test]
fn asking_replaces_an_open_diff() {
    let mut s = Screen::new(80, 24, true, true);
    s.press(KeyCode::Char('d'));
    s.press(KeyCode::Tab);
    assert!(s.app.showing_changes());
    s.press(KeyCode::Char('a'));
    assert!(!s.app.showing_changes() && s.app.wanted_changes().is_none());
    s.press(KeyCode::Esc);
    s.press(KeyCode::Char('u'));
    assert!(!s.app.showing_changes() && s.text().contains("tokens per day"));
}

#[test]
fn shows_the_pull_request_of_an_agent() {
    use crate::pulls::{Checks, Pull, Stage};
    let mut s = Screen::new(80, 24, true, true);
    let pull = |stage, checks| Pull {
        number: 214,
        url: "https://x/pull/214".into(),
        title: "Round refunds once".into(),
        stage,
        checks,
    };
    s.app.pulls.insert("refund".into(), pull(Stage::Open, Checks::Running));
    s.app.pulls.insert("a6".into(), pull(Stage::Merged, Checks::Passed));
    let text = s.text();
    for expected in [
        "▌   permission · checkout-api    ┃ Opus 5.6 · high effort · manual mode\n▌   #214 open · checks running   ┃ #214 Round refunds once · open · checks run…\n",
        "  ✓ rename-env-vars           3h ┃",
        "    #214 merged                  ┃",
    ] {
        assert!(text.contains(expected), "\n{text}");
    }
    assert!(text.contains("d diff   o browser   x stop") && text.contains("? help"), "\n{text}");
    assert!(matches!(s.press(KeyCode::Char('o')), Action::Browse(url) if url == "https://x/pull/214"));
    s.press(KeyCode::Down);
    assert!(matches!(s.press(KeyCode::Char('o')), Action::None));
    assert!(s.text().contains("It has no pull request to open."));
    // With an answer to give as well, the keys that matter most stay.
    let mut agents = s.app.agents.clone();
    agents[0].waiting_for = None;
    s.app.set_agents(Ok(agents)).unwrap();
    s.press(KeyCode::Home);
    let text = s.text();
    let keys = " enter read   r answer   d diff   o browser   x stop   / search   ? help";
    assert_eq!(text.lines().last().unwrap(), keys, "\n{text}");
    // Search results stay about the search.
    s.press(KeyCode::Char('/'));
    assert!(!s.text().lines().any(|l| l.split('┃').next().unwrap().contains("#214")));
}

#[test]
fn answers_a_permission_from_the_list() {
    let mut s = Screen::new(80, 24, true, true);
    s.press(KeyCode::Char('r'));
    assert!(s.text().contains("Only Claude Code can show what it asks."));

    let ask = |command: String| {
        let request = serde_json::json!({"session_id": "refund", "tool_name": "Bash",
            "tool_input": {"command": command, "description": "Push the branch"}});
        Some(serde_json::from_value(request).unwrap())
    };
    let mut agents = s.app.agents.clone();
    agents[0].request = ask("git push origin fix/refund".into());
    s.app.set_agents(Ok(agents.clone())).unwrap();
    s.press(KeyCode::Home);
    let text = s.text();
    assert!(text.contains("Press r to answer it here.") && text.contains("r answer"), "{text}");
    assert!(text.contains("? help"), "{text}");
    s.press(KeyCode::Char('r'));
    let expected = r#"
 Answer fix-refund-rounding

 you    Refunds are a cent off on split
        payments. Find out why and fix it.

 claude Each line is rounded, then the sum is
        rounded again. I will round once, at
        the end.

 tool   Edit  src/refund.rs
 tool   Bash  cargo test refund

 claude Tests pass. Pushing the branch.

  ! Wants to run a command
  git push origin fix/refund

 Push the branch

 y allow it once   n say no
"#
    .trim_start_matches('\n');
    let text = s.text();
    let pane: Vec<&str> = text.lines().skip(2).take(20).map(|l| l.split('┃').nth(1).unwrap()).collect();
    let pane: String = pane.iter().map(|l| format!("{}\n", l.trim_end())).collect();
    assert_eq!(pane, expected, "\n{text}");
    assert!(matches!(s.press(KeyCode::Char('y')), Action::Reply(..)));

    // A long command has to be scrolled through before it can be allowed.
    agents[0].request = ask((1..40).map(|i| format!("echo {i}\n")).collect());
    s.app.set_agents(Ok(agents)).unwrap();
    s.press(KeyCode::Char('r'));
    let text = s.text();
    assert!(text.contains("more lines") && text.contains("read the rest first"), "{text}");
    // It starts at the command, and what led to it is above.
    assert!(text.lines().nth(4).unwrap().contains("! Wants to run a command"), "{text}");
    s.press(KeyCode::Up);
    s.press(KeyCode::Up);
    assert!(s.text().lines().nth(4).unwrap().contains("Pushing the branch."));
    assert!(matches!(s.press(KeyCode::Char('y')), Action::None));
    // No line is skipped, however few fit and however many keys come before the next drawing.
    s.terminal = Terminal::new(TestBackend::new(80, 14)).unwrap();
    let mut seen = text + &s.text();
    while seen.matches("read the rest first").count() < 40 && !seen.contains("echo 39") {
        for _ in 0..3 {
            s.app.key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE), s.view.page, s.view.top).unwrap();
        }
        seen += &s.text();
    }
    for i in 1..40 {
        assert!(seen.contains(&format!("echo {i}\n")), "echo {i} was never on screen");
    }
    // In another width the lines are other ones, and count as unread again.
    s.terminal = Terminal::new(TestBackend::new(70, 14)).unwrap();
    assert!(matches!(s.press(KeyCode::Char('y')), Action::None));
    for _ in 0..40 {
        s.press(KeyCode::PageDown);
    }
    assert!(matches!(s.press(KeyCode::Char('y')), Action::Reply(..)));
}

#[test]
fn an_answer_that_was_not_delivered_can_be_sent_again() {
    let mut s = Screen::new(80, 24, true, true);
    let mut agents = s.app.agents.clone();
    agents[0].waiting_for = None;
    s.app.set_agents(Ok(agents)).unwrap();
    s.press(KeyCode::Char('r'));
    // The question stays in view while you type.
    assert!(s.text().contains("Tests pass. Pushing the branch."));
    s.write("Keep q and y");
    let Action::Reply(answer, None) = s.press(KeyCode::Enter) else { panic!("did not answer") };
    let result = answer.send(&s.app.claude, None);
    s.app.replied(answer, result);
    // It goes back to the field, before what you typed since.
    let text = s.text();
    assert!(text.contains("Not sent: ") && text.contains("Your answer"), "{text}");
    assert!(text.contains("Keep q and y█"), "{text}");
    // Closing it keeps the text for this agent only.
    s.press(KeyCode::Esc);
    assert!(s.text().contains("Kept what you typed. Press r"));
    s.press(KeyCode::Char('h'));
    s.press(KeyCode::Char('r'));
    assert!(!s.text().contains("Keep q and y"));
    s.press(KeyCode::Esc);
    s.press(KeyCode::Char('h'));
    s.press(KeyCode::Home);
    s.press(KeyCode::Char('r'));
    assert!(s.text().contains("Keep q and y█"));
    s.press(KeyCode::Esc);
    s.press(KeyCode::Char('?'));
    let text = s.text();
    assert!(text.contains("answer, or write to it"), "{text}");
}

/// The conversation from a line on, without the list beside it.
fn from_line(text: &str, start: &str) -> String {
    let pane = text.lines().filter_map(|l| l.split('┃').nth(1)).skip_while(|l| !l.contains(start));
    pane.map(|l| format!("{}\n", l.trim())).collect()
}

#[test]
fn a_message_shows_at_once_with_a_spinner_until_claude_answers() {
    let mut s = Screen::new(80, 30, true, true);
    let done = Agent { state: Some("done".into()), waiting_for: None, ..s.app.agents[0].clone() };
    s.app.set_agents(Ok(vec![done.clone()])).unwrap();
    assert!(!s.text().contains("Working…") && !s.view.spinning);
    let send = |s: &mut Screen| {
        s.press(KeyCode::Char('r'));
        s.write("And the docs");
        let Action::Reply(answer, None) = s.press(KeyCode::Enter) else { panic!("did not send") };
        answer
    };
    let answer = send(&mut s);
    let text = s.text();
    assert!(
        from_line(&text, "you    And").starts_with("you    And the docs\n\nclaude ⠋ Sending…\n"),
        "{text}"
    );
    assert!(s.view.spinning && !text.contains("r write"), "{text}");
    s.app.now += Duration::milliseconds(100);
    assert!(s.text().contains("⠙ Sending…"));

    // One that fails does not look sent, and can be sent again.
    s.app.replied(answer, Err(anyhow::anyhow!("no")));
    let text = s.text();
    assert!(text.matches("And the docs").count() == 1 && !text.contains("Sending…"), "{text}");
    assert!(text.contains("And the docs█"), "{text}");
    for _ in 0.."And the docs".len() {
        s.press(KeyCode::Backspace);
    }
    s.press(KeyCode::Esc);

    let answer = send(&mut s);
    s.app.replied(answer, Ok(()));
    assert!(s.text().contains("Working…"));
    // The transcript can have it before the agent is listed as working, and the other way around.
    s.say("refund", &[("user", "And the docs")]);
    let text = s.text();
    assert!(text.matches("And the docs").count() == 1 && text.contains("Working…"), "{text}");
    let busy = Agent { state: Some("working".into()), ..done.clone() };
    s.app.set_agents(Ok(vec![busy])).unwrap();
    s.say("refund", &[("assistant", "Writing them.")]);
    assert!(s.text().contains("Working…"));
    s.app.set_agents(Ok(vec![done])).unwrap();
    let text = s.text();
    assert!(text.contains("Writing them.") && !text.contains("Working…") && !s.view.spinning, "{text}");
}

#[test]
fn a_spinner_ends_when_an_agent_never_starts_or_asks_something() {
    let mut s = Screen::new(80, 30, true, true);
    let done = Agent { state: Some("done".into()), waiting_for: None, ..s.app.agents[0].clone() };
    for (later, waiting_for) in [(11, None), (1, Some("permission prompt".to_string()))] {
        s.app.set_agents(Ok(vec![done.clone()])).unwrap();
        s.press(KeyCode::Char('r'));
        s.write("Go on");
        let Action::Reply(answer, None) = s.press(KeyCode::Enter) else { panic!("did not send") };
        s.app.replied(answer, Ok(()));
        s.app.set_agents(Ok(vec![done.clone()])).unwrap();
        assert!(s.text().contains("Working…"));
        s.app.now += Duration::seconds(later);
        let state = if waiting_for.is_some() { "blocked" } else { "failed" };
        let agent = Agent { state: Some(state.into()), waiting_for, ..done.clone() };
        s.app.set_agents(Ok(vec![agent])).unwrap();
        assert!(!s.text().contains("Working…"), "{state}");
    }
    assert!(s.text().contains("! Waiting for permission"));
}

#[test]
fn a_new_agent_shows_its_task_before_the_transcript_does() {
    let mut s = Screen::new(80, 30, true, true);
    s.press(KeyCode::Char('n'));
    s.write("Tidy up");
    let Action::Start(_, task) = s.press(KeyCode::Enter) else { panic!("did not start") };
    s.app.launched(task, Ok(Some("b9".into())));
    let mut agents = s.app.agents.clone();
    let (id, session_id) = (Some("b9".into()), Some("tidy".into()));
    agents.push(Agent { id, session_id, state: Some("working".into()), ..Default::default() });
    s.app.set_agents(Ok(agents)).unwrap();
    let text = s.text();
    assert!(from_line(&text, "you    Tidy").starts_with("you    Tidy up\n\nclaude ⠋ Working…\n"), "{text}");
    s.say("tidy", &[("user", "Tidy up")]);
    let pane = from_line(&s.text(), "you ");
    assert!(pane.matches("Tidy up").count() == 1 && pane.contains("Working…"), "{pane}");
}

#[test]
fn enter_reads_on_the_right_and_only_c_opens_claude_code() {
    let mut s = Screen::new(80, 26, true, true);
    let stays = |s: &mut Screen| {
        assert!(matches!(s.press(KeyCode::Enter), Action::None));
        let text = s.text();
        assert!(s.app.reading && s.app.notice.is_none() && text.contains("c Claude Code"), "{text}");
        text
    };
    // An agent, and a past session.
    assert!(stays(&mut s).contains("Refunds are a cent off"));
    s.press(KeyCode::Esc);
    assert!(!s.app.reading);
    s.press(KeyCode::Char('h'));
    assert!(stays(&mut s).contains("r continue"));
    s.press(KeyCode::Esc);
    s.press(KeyCode::Esc);

    // A search result. Letters are keys while reading, and text again after that.
    s.press(KeyCode::Char('/'));
    s.write("round");
    s.press(KeyCode::Down);
    assert!(stays(&mut s).contains("match 1 of 3"));
    s.press_with(KeyCode::Char('n'), KeyModifiers::CONTROL);
    s.press(KeyCode::Char('j'));
    s.app.paste("x").unwrap();
    assert!(s.text().contains("match 2 of 3") && s.app.query() == "round");
    s.press(KeyCode::Esc);
    assert_eq!((s.app.query(), s.app.selected), ("round", 1));
    s.press(KeyCode::Esc);

    // A source of an answer. The answer is still there afterwards.
    s.press(KeyCode::Char('a'));
    s.write("Why?");
    s.press(KeyCode::Enter);
    s.app.finish_asking(Ok("Because [session:refund], [session:currency].".into())).unwrap();
    s.press(KeyCode::Down);
    let text = stays(&mut s);
    assert!(text.contains("I moved Rounding") && !text.contains("Because"), "{text}");
    s.press(KeyCode::Esc);
    assert!(s.text().contains("Because [1], [2]."));
    s.press(KeyCode::Esc);

    // A session in the usage.
    s.press(KeyCode::Char('u'));
    s.press(KeyCode::Down);
    assert!(stays(&mut s).contains("Tests pass. Pushing"));
    s.press(KeyCode::Esc);
    assert!(s.text().contains("tokens per day"));
    // One that is not among the agents, which changes nothing below the usage.
    s.press(KeyCode::Down);
    assert!(stays(&mut s).contains("I moved Rounding"));
    s.press(KeyCode::Esc);
    assert!(s.text().contains("tokens per day"));
    s.press(KeyCode::Esc);
    assert!(s.text().contains("NEEDS YOU"));
    assert_eq!(s.app.current().unwrap().key, "refund");

    // The same from the history, for an agent.
    s.press(KeyCode::Char('h'));
    s.press(KeyCode::Right);
    s.press(KeyCode::Char('u'));
    s.press(KeyCode::Down);
    assert!(stays(&mut s).contains("Tests pass. Pushing"));
    s.press(KeyCode::Esc);
    s.press(KeyCode::Esc);
    assert!(s.app.history);
    assert_eq!(s.app.current().unwrap().key, "billing");
    s.press(KeyCode::Esc);
    assert_eq!(s.app.current().unwrap().key, "refund");

    // There is no Claude Code here, and only this key looks for it.
    let Action::Open(key, past) = s.press(KeyCode::Char('c')) else { panic!("{}", s.text()) };
    let result = crate::open::prepare(&s.app.claude, &key, past.as_ref());
    assert!(s.app.ready_to_open(key, result).is_none());
    assert!(s.text().contains("Can't open it"));
}

#[test]
fn opening_does_not_interrupt_what_you_do_next() {
    let mut s = Screen::new(80, 24, true, true);
    let Action::Open(key, _) = s.press(KeyCode::Char('c')) else { panic!("{}", s.text()) };
    // Not twice at once.
    assert!(matches!(s.press(KeyCode::Char('c')), Action::None));
    assert!(s.text().contains("still going on"));
    s.press(KeyCode::Char('n'));
    s.write("Fix");
    assert!(s.app.ready_to_open(key, Ok(std::process::Command::new("claude"))).is_none());
    s.write(" it");
    assert!(s.text().contains("Fix it"));
    s.press(KeyCode::Esc);
    s.press(KeyCode::Home);
    assert!(matches!(s.press(KeyCode::Char('c')), Action::Open(..)));
}

#[test]
fn a_new_agent_is_selected_and_a_failed_one_keeps_its_prompt() {
    let mut s = Screen::new(80, 24, true, true);
    let start = |s: &mut Screen| {
        s.press(KeyCode::Char('n'));
        s.write("Do it");
        let Action::Start(_, prompt) = s.press(KeyCode::Enter) else { panic!("did not start") };
        prompt
    };
    let prompt = start(&mut s);
    s.app.launched(prompt, Err(anyhow::anyhow!("no room.")));
    assert!(s.text().contains("Not started: no room. Press n to try again."));
    s.press(KeyCode::Char('n'));
    assert!(s.text().contains("Do it█"));
    s.press(KeyCode::Esc);

    let listed = |s: &Screen, id: &str| {
        let mut agents = s.app.agents.clone();
        agents.push(Agent { id: Some(id.into()), state: Some("working".into()), ..Default::default() });
        agents
    };
    let prompt = start(&mut s);
    s.app.launched(prompt, Ok(Some("new1".into())));
    let agents = listed(&s, "new1");
    s.app.set_agents(Ok(agents)).unwrap();
    assert_eq!(s.app.current().unwrap().key, "new1");

    // Whoever moved on in the meantime stays where they are.
    let prompt = start(&mut s);
    s.press(KeyCode::Home);
    s.app.launched(prompt, Ok(Some("new2".into())));
    let agents = listed(&s, "new2");
    s.app.set_agents(Ok(agents)).unwrap();
    assert_eq!(s.app.current().unwrap().key, "refund");
}

#[test]
fn shows_logs_in_the_right_pane() {
    let mut s = Screen::new(80, 24, true, true);
    assert!(matches!(s.press(KeyCode::Char('l')), Action::Logs(id) if id == "a1"));
    assert!(s.text().contains("Reading the logs"));
    s.app.set_logs("a2", Ok("of another agent".into()));
    assert!(!s.text().contains("of another"));
    s.app.set_logs("a1", Ok((1..=50).map(|n| format!("line {n}\n")).collect()));
    assert!(s.text().contains("line 50"));
    s.press(KeyCode::Char('g'));
    assert!(s.text().contains("line 1\n") && !s.text().contains("line 50"));
    s.press(KeyCode::Esc);
    assert!(s.text().contains("Waiting for permission"));
}

#[test]
fn writes_to_finished_agents_and_past_sessions() {
    let mut s = Screen::new(80, 24, true, true);
    let agents: Vec<Agent> = s.app.agents.clone();
    let done = Agent { state: Some("done".into()), waiting_for: None, ..agents[0].clone() };
    s.app.set_agents(Ok(vec![done])).unwrap();
    assert!(s.text().contains("r write"));
    s.press(KeyCode::Char('r'));
    assert!(s.text().contains("─ Your message ─"));
    s.write("And the docs");
    assert!(matches!(s.press(KeyCode::Enter), Action::Reply(_, None)));
    s.press(KeyCode::Esc);

    s.press(KeyCode::Char('h'));
    s.press(KeyCode::Char('r'));
    let text = s.text();
    assert!(text.contains("┃ Add webhook retries") && text.contains("─ Your message ─"), "{text}");
    s.write("Go on");
    let Action::Reply(_, Some(past)) = s.press(KeyCode::Enter) else { panic!("did not continue") };
    assert_eq!(past.id, "webhook");
    // It is an agent from then on, so that is where it stays selected.
    let mut agents = s.app.agents.clone();
    agents.push(Agent { id: Some("b7".into()), session_id: Some("webhook".into()), ..Default::default() });
    s.app.set_agents(Ok(agents)).unwrap();
    assert!(!s.app.history);
    assert_eq!(s.app.current().unwrap().key, "webhook");
    // The next message goes to that agent.
    assert!(s.app.chatting(), "{}", s.text());
}

#[test]
fn draws_markdown_and_finds_words_in_it() {
    let mut s = Screen::new(100, 24, false, true);
    s.press(KeyCode::Char('h'));
    s.app.preview.messages = vec![crate::index::Message {
        id: 1,
        role: Role::Assistant,
        text: "The **re**fund is `rounded`:\n\n```\nround(sum)\n```".into(),
    }];
    s.app.preview_version += 1;
    s.app.messages_version += 1;
    let text = s.text();
    assert!(text.contains("claude The refund is rounded:") && !text.contains("```"), "{text}");
    let spans = markdown::rows("The **re**fund", 40, plain()).remove(0).spans;
    let found = highlight_spans(spans, "refund");
    assert_eq!(found.iter().map(|s| s.content.as_ref()).collect::<Vec<_>>(), ["The ", "refund"]);

    s.press(KeyCode::Char('a'));
    s.write("why?");
    s.press(KeyCode::Enter);
    s.app.finish_asking(Ok("It was **twice** [session:refund]:\n- `refund.rs`".into())).unwrap();
    let text = s.text();
    assert!(text.contains("claude It was twice [1]:") && text.contains("• refund.rs"), "{text}");
}

const LONG: &[Turn] = &[
    ("user", "How do I run it?"),
    (
        "assistant",
        "Two steps, and the second one takes a while the first time you run it:\n\n    cargo build\n    cargo run -- \"día 日本\" end",
    ),
    ("Bash", "cargo build --release --locked --target x86_64-unknown-linux-musl"),
    ("assistant", "It runs."),
];

impl Screen {
    /// Adds to the conversation of a session.
    fn say(&mut self, session: &str, turns: &[Turn]) {
        let path = self._dir.path().join(format!("projects/p/{session}.jsonl"));
        let mut text = fs::read_to_string(&path).unwrap_or_default();
        for (who, said) in turns {
            let (kind, content) = match *who {
                "user" | "assistant" => (*who, serde_json::json!(said)),
                tool => (
                    "assistant",
                    serde_json::json!([{"type": "tool_use", "name": tool, "input": {"command": said}}]),
                ),
            };
            let line = serde_json::json!({"type": kind, "cwd": "/x", "timestamp": now().to_rfc3339(),
                "message": {"content": content}});
            text += &format!("{line}\n");
        }
        fs::write(path, text).unwrap();
        self.app.index.refresh().unwrap();
        self.app.reload().unwrap();
    }

    fn mouse(&mut self, kind: MouseEventKind, (column, row): (u16, u16)) -> Action {
        self.app.mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE }).unwrap()
    }

    /// Drags from the start of one text on screen to the end of another.
    fn drag(&mut self, from: &str, to: &str) -> Action {
        let text = self.text();
        let find = |wanted: &str| {
            let (y, line) = text.lines().enumerate().find(|(_, l)| l.contains(wanted)).unwrap();
            let x = line[..line.find(wanted).unwrap()].width();
            (x as u16, y as u16)
        };
        let (start, (x, y)) = (find(from), find(to));
        self.mouse(MouseEventKind::Down(MouseButton::Left), start);
        let end = (x + to.width() as u16 - 1, y);
        self.mouse(MouseEventKind::Drag(MouseButton::Left), end);
        self.mouse(MouseEventKind::Up(MouseButton::Left), end)
    }

    fn marked(&self) -> String {
        let buffer = self.terminal.backend().buffer();
        buffer.content().iter().filter(|c| c.bg == theme().working).map(|c| c.symbol()).collect()
    }
}

fn copied(action: Action) -> String {
    let Action::Copy(text) = action else { panic!("nothing was copied") };
    text
}

#[test]
fn copies_what_the_mouse_was_dragged_over() {
    let mut s = Screen::new(80, 26, true, true);
    // Across two rows: no list, no speaker and no line break of the wrapping.
    assert_eq!(copied(s.drag("cent off", "Find")), "cent off on split payments. Find");
    s.text();
    assert_eq!(s.marked(), "cent off on splitpayments. Find");
    // Backwards, and over several messages.
    assert_eq!(copied(s.drag("cargo test", "once, a")), "at the end.\n\nEdit  src/refund.rs\nBash  c");
    assert!(s.text().contains("y copy again"));
    assert_eq!(copied(s.press(KeyCode::Char('y'))), "at the end.\n\nEdit  src/refund.rs\nBash  c");
    s.press(KeyCode::Esc);
    assert!(s.app.selection.is_none() && s.app.reading);

    // The list is not part of it.
    s.mouse(MouseEventKind::Down(MouseButton::Left), (5, 5));
    assert!(s.app.pressed.is_none());
    // Indented code, wide characters, and a row that was cut.
    s.say("docs", LONG);
    s.app.show("docs").unwrap();
    assert_eq!(copied(s.drag("    cargo build", "日")), "cargo build\ncargo run -- \"día 日");
    let Action::Copy(text) = s.drag("Bash  cargo", "…") else { panic!() };
    assert_eq!(text, "Bash  cargo build --release --locked --target x86_64-unknown-linux-musl");
    // A click chooses the message, and copies nothing.
    let text = s.text();
    let y = text.lines().position(|l| l.contains("claude It runs.")).unwrap() as u16;
    s.mouse(MouseEventKind::Down(MouseButton::Left), (50, y));
    assert!(matches!(s.mouse(MouseEventKind::Up(MouseButton::Left), (50, y)), Action::None));
    assert_eq!(s.app.chosen_message().unwrap().text, "It runs.");
}

#[test]
fn chooses_messages_and_lines_with_the_keys() {
    let mut s = Screen::new(80, 24, true, true);
    s.say("docs", LONG);
    s.app.show("docs").unwrap();
    s.press(KeyCode::Enter);
    assert!(matches!(s.press(KeyCode::Char('y')), Action::None));
    assert!(s.text().contains("Choose a message with"));
    s.press(KeyCode::Left);
    assert_eq!(s.app.chosen_message().unwrap().text, "It runs.");
    // Skips the tool.
    s.press(KeyCode::Left);
    let text = s.text();
    assert!(text.contains("┃▌claude Two steps") && text.contains("y copy"), "{text}");
    assert_eq!(copied(s.press(KeyCode::Char('y'))), LONG[1].1);

    s.press(KeyCode::Char('v'));
    assert_eq!(copied(s.press(KeyCode::Char('y'))), "Two steps, and the second one takes a");
    for _ in 0..3 {
        s.press(KeyCode::Down);
    }
    s.press(KeyCode::Char('v'));
    s.press(KeyCode::Down);
    assert!(s.text().contains("v unmark"));
    assert_eq!(copied(s.press(KeyCode::Char('y'))), "cargo build\ncargo run -- \"día 日本\" end");
    // It stays on the same text in another width, and a cut row is copied whole.
    s.terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
    assert_eq!(copied(s.press(KeyCode::Char('y'))), "cargo build\ncargo run -- \"día 日本\" end");
    s.press(KeyCode::End);
    s.press(KeyCode::Up);
    s.press(KeyCode::Char('v'));
    s.press(KeyCode::Char('v'));
    assert_eq!(copied(s.press(KeyCode::Char('y'))), format!("Bash  {}", LONG[2].1));
    // Escape lets go first, and leaves after that.
    s.press(KeyCode::Esc);
    assert!(s.app.reading && s.app.selection.is_none());
    s.press(KeyCode::Esc);
    assert!(!s.app.reading);

    // The same in a search result.
    s.press(KeyCode::Char('/'));
    s.write("discount");
    s.press(KeyCode::Enter);
    s.press(KeyCode::Left);
    s.press(KeyCode::Left);
    assert_eq!(copied(s.press(KeyCode::Char('y'))), CURRENCY[1].1);
    // The matched word keeps its own colour.
    s.text();
    assert!(s.highlighted().contains(&"discount".into()));
}

#[test]
fn what_is_chosen_stays_in_place_while_the_conversation_grows() {
    let mut s = Screen::new(80, 24, true, true);
    let many: Vec<Turn> = vec![("assistant", "more"); 100];
    s.say("docs", &[("user", "start")]);
    s.app.show("docs").unwrap();
    s.press(KeyCode::Enter);
    let first = s.press(KeyCode::Left);
    assert!(matches!(first, Action::None));
    s.say("docs", &many);
    assert!(s.text().contains("▌you    start"));

    // The wheel scrolls the conversation, and moves the selection elsewhere.
    s.mouse(MouseEventKind::ScrollDown, (50, 10));
    s.mouse(MouseEventKind::ScrollDown, (50, 10));
    assert!(s.text().contains("▌claude more"));
    assert_eq!(s.view.top, 6);
    // Choosing goes on from what is on screen.
    s.press(KeyCode::Left);
    s.text();
    assert_eq!(s.view.top, 6);

    // Held below the conversation, the mouse keeps scrolling.
    s.mouse(MouseEventKind::Down(MouseButton::Left), (42, 10));
    s.mouse(MouseEventKind::Drag(MouseButton::Left), (50, 23));
    assert!(s.app.is_dragging_outside());
    for _ in 0..50 {
        s.app.keep_dragging();
        s.text();
    }
    assert_eq!(s.view.top, 57);
    let text = copied(s.mouse(MouseEventKind::Up(MouseButton::Left), (50, 23)));
    assert!(text.matches("more").count() > 30, "{text}");

    s.press(KeyCode::Esc);
    s.press(KeyCode::Char('G'));
    s.text();
    assert!(s.app.scroll.is_none());

    // Everywhere else the terminal keeps the mouse.
    assert!(!s.app.shown.area.is_empty());
    for key in ['n', 'u', 'a', 'd'] {
        s.press(KeyCode::Char(key));
        s.text();
        assert!(s.app.shown.area.is_empty(), "{key}");
        s.press(KeyCode::Esc);
    }
}

#[test]
fn copies_the_original_of_drawn_markdown() {
    let mut s = Screen::new(100, 40, true, true);
    let said = "**Cause:** it *rounds* `twice()`.\n\n- one\n- two\n\n| Name | What it does |\n|-|-|\n| refund | gives the money back to everyone who asked for it in the last thirty days |\n| sum | adds |\n\n```sh\nmake check\n```\n\nEnd.";
    s.say("refund", &[("assistant", said)]);
    let copied = |action| match action {
        Action::Copy(text) => text,
        _ => panic!("did not copy"),
    };
    assert_eq!(copied(s.drag("Cause", "rounds")), "Cause: it rounds");
    assert_eq!(copied(s.drag("twice()", "twice()")), "twice()");
    s.text();
    assert_eq!(s.marked(), "twice()");
    assert_eq!(copied(s.drag("• one", "• two")), "- one\n- two");
    assert_eq!(copied(s.drag("make check", "End")), "make check\n\nEnd");

    // Lines: a row of the table is one line, also when its cells wrap.
    s.press(KeyCode::Char('v'));
    s.press(KeyCode::Char('G'));
    let mut lines = Vec::new();
    for _ in 0..12 {
        let line = match s.press(KeyCode::Char('y')) {
            Action::Copy(text) => text,
            _ => String::new(),
        };
        lines.push(line);
        s.press(KeyCode::Up);
    }
    lines.retain(|l| !l.is_empty());
    let all: Vec<&str> =
        said.lines().filter(|l| !l.is_empty() && !l.contains("```") && !l.contains("|-")).collect();
    lines.reverse();
    assert!(lines.ends_with(&all.iter().map(|l| l.to_string()).collect::<Vec<_>>()), "{lines:#?}");
    s.press(KeyCode::End);
    s.press(KeyCode::Right);
    assert_eq!(copied(s.press(KeyCode::Char('y'))), said);
}

#[test]
fn notices_go_away_on_their_own() {
    use crate::app::Notice;
    use std::time::{Duration, Instant};
    let mut s = Screen::new(80, 24, true, true);
    let keys = s.text();
    let after = |s: &mut Screen, seconds| {
        s.app.expire_notice(Instant::now() + Duration::from_secs(seconds));
        s.text()
    };

    let task = || crate::app::Task { prompt: "Fix it".into(), dir: "/home/me".into() };
    s.app.launched(task(), Ok(None));
    assert!(after(&mut s, 2).contains("Started."));
    assert_eq!(after(&mut s, 5), keys);

    s.app.launched(task(), Err(anyhow::anyhow!("no room.")));
    assert!(after(&mut s, 8).contains("Not started: no room."));
    assert_eq!(after(&mut s, 11), keys);

    // This one waits for its end, however long that takes.
    s.app.notice = Some(Notice::ongoing("Starting…"));
    assert!(after(&mut s, 3600).contains("Starting…"));
}

#[test]
fn chooses_several_messages_while_scrolling() {
    let mut s = Screen::new(80, 24, true, true);
    let numbers: Vec<&'static str> = (0..60).map(|i| &*i.to_string().leak()).collect();
    let mut turns: Vec<Turn> = Vec::new();
    for n in &numbers {
        turns.extend([("assistant", *n), ("Bash", "ls")]);
    }
    s.say("docs", &turns);
    s.app.show("docs").unwrap();
    s.press(KeyCode::Enter);
    let joined = |from: usize, to: usize| numbers[from..=to].join("\n\n");

    // One message comes along with the scrolling, and the end is still followed.
    s.press(KeyCode::Up);
    assert!(s.text().contains("▌claude"));
    s.press(KeyCode::PageDown);
    s.text();
    assert!(s.app.scroll.is_none());
    assert_eq!(copied(s.press(KeyCode::Char('y'))), "59");

    // With a mark, the selection grows past the screen, and shrinks on the way back.
    s.press(KeyCode::Char(' '));
    s.press(KeyCode::Up);
    s.press(KeyCode::Up);
    assert!(s.text().contains("3 messages"));
    assert_eq!(copied(s.press(KeyCode::Char('y'))), joined(57, 59));
    for _ in 0..3 {
        s.press(KeyCode::PageUp);
    }
    let text = s.text();
    let top = text.lines().find_map(|l| l.split("▌claude ").nth(1)).unwrap().trim().parse().unwrap();
    assert!(top < 50, "{text}");
    assert_eq!(copied(s.press(KeyCode::Char('y'))), joined(top, 59));
    s.press(KeyCode::Right);
    assert_eq!(copied(s.press(KeyCode::Char('y'))), joined(top + 1, 59));
    s.press(KeyCode::Home);
    assert_eq!(copied(s.press(KeyCode::Char('y'))), joined(0, 59));

    // Escape goes back to one message, and then to the list.
    s.press(KeyCode::Esc);
    assert_eq!(copied(s.press(KeyCode::Char('y'))), "0");

    // With the wheel, and a click on the last one.
    s.press(KeyCode::Char(' '));
    for _ in 0..20 {
        s.mouse(MouseEventKind::ScrollDown, (50, 10));
    }
    let text = s.text();
    let last = text.lines().filter_map(|l| l.split("▌claude ").nth(1)).next_back().unwrap();
    let last: usize = last.trim().parse().unwrap();
    assert!(last > 15, "{text}");
    assert_eq!(copied(s.press(KeyCode::Char('y'))), joined(0, last));
    let (y, line) = text.lines().enumerate().filter(|(_, l)| l.contains("claude ")).nth(1).unwrap();
    let clicked: usize = line.split("claude ").nth(1).unwrap().trim().parse().unwrap();
    for kind in [MouseEventKind::Down(MouseButton::Left), MouseEventKind::Up(MouseButton::Left)] {
        assert!(matches!(s.mouse(kind, (43, y as u16)), Action::None));
    }
    assert_eq!(copied(s.press(KeyCode::Char('y'))), joined(0, clicked));
    s.press(KeyCode::Esc);
    s.press(KeyCode::Esc);
    assert!(!s.app.reading && s.app.selection.is_none());

    // Shift marks by itself.
    s.press(KeyCode::Enter);
    s.press(KeyCode::Char('G'));
    s.press_with(KeyCode::Up, KeyModifiers::SHIFT);
    assert_eq!(copied(s.press(KeyCode::Char('y'))), joined(58, 59));
}

#[test]
fn m_moves_an_agent_to_another_project() {
    let mut s = Screen::new(80, 24, true, true);
    let home = s.with_folders(&["code/checkout-api", "infra", "code/storefront"]);
    let mut agents = s.app.agents.clone();
    agents.iter_mut().find(|a| a.id.as_deref() == Some("a6")).unwrap().session_id = Some("rename".into());
    s.app.set_agents(Ok(agents)).unwrap();
    s.press(KeyCode::End);
    s.press(KeyCode::Char('m'));
    let text = s.text();
    assert!(
        text.contains("Move rename-env-vars to") && text.contains("Its conversation goes with it"),
        "{text}"
    );
    // It is done, so there is nothing to interrupt.
    s.write("store");
    let Action::Move(moving, to) = s.press(KeyCode::Enter) else { panic!("{}", s.text()) };
    assert_eq!((moving.interrupts, moving.copy, to), (false, false, format!("{home}/code/storefront")));
    s.app.moved("rename", &format!("{home}/code/storefront"), Ok(crate::relocate::Moved::There));
    assert!(s.text().contains("Moved to storefront. Press r"), "{}", s.text());

    // The first agent waits for a permission, and its own project is no choice.
    s.press(KeyCode::Home);
    s.press(KeyCode::Char('m'));
    let found: Vec<_> = s.app.found_projects().into_iter().map(|p| p.path).collect();
    assert_eq!(found[0], format!("{home}/code/storefront"), "last used first: {found:?}");
    assert!(found.contains(&format!("{home}/infra")), "{found:?}");
    assert!(!found.contains(&format!("{home}/code/checkout-api")), "{found:?}");
    s.write("~/code/checkout-api");
    assert!(s.app.found_projects().is_empty());
    assert!(matches!(s.press(KeyCode::Enter), Action::None));
    s.press_with(KeyCode::Char('u'), KeyModifiers::CONTROL);
    s.write("infra");
    assert!(matches!(s.press(KeyCode::Enter), Action::None));
    assert!(s.text().contains("Interrupt it and move it to infra?"), "{}", s.text());
    assert!(s.text().contains('┱'), "the question is about the list: {}", s.text());
    assert!(matches!(s.press(KeyCode::Char('n')), Action::None));
    s.press(KeyCode::Char('m'));
    s.app.paste("infra").unwrap();
    s.press(KeyCode::Enter);
    assert!(matches!(s.press(KeyCode::Char('y')), Action::Move(moving, _) if moving.interrupts));
}

#[test]
fn says_what_moving_does_to_a_worktree_and_what_cannot_move() {
    let mut s = Screen::new(80, 24, true, true);
    s.with_folders(&["code/checkout-api/.claude/worktrees/fix", "infra"]);
    s.press(KeyCode::Char('m'));
    let text = s.text();
    assert!(text.contains("A copy of it") && !text.contains("  checkout-api  "), "{text}");
    s.press(KeyCode::Esc);
    let elsewhere = s.app.items.iter().position(|i| i.name == "docs-rewrite").unwrap();
    (0..elsewhere).for_each(|_| drop(s.press(KeyCode::Down)));
    s.press(KeyCode::Char('m'));
    assert!(s.text().contains("It is open in another terminal. Type /cd"), "{}", s.text());
    s.press(KeyCode::Char('h'));
    s.press(KeyCode::Char('m'));
    assert!(s.text().contains("Only agents can move"), "{}", s.text());
}

#[test]
fn switches_the_mode_of_an_agent() {
    use crate::modes::{Mode, Switched};
    let mut s = Screen::new(100, 24, true, true);
    // While it asks something, the key of Claude Code would approve that.
    assert!(matches!(s.press(KeyCode::BackTab), Action::None));
    assert!(s.text().contains("Answer it first") && !s.text().contains("shift+tab mode"));

    let mut agents = s.app.agents.clone();
    agents[0].waiting_for = None;
    s.app.set_agents(Ok(agents)).unwrap();
    s.press(KeyCode::Enter);
    assert!(s.text().contains("shift+tab mode"));
    s.press(KeyCode::BackTab);
    let text = s.text();
    assert!(text.contains("Mode of fix-refund-rounding") && text.contains("▌ ✓ manual mode"), "{text}");
    s.press(KeyCode::Enter);
    assert!(s.text().contains("It is already in manual mode."));
    s.press(KeyCode::BackTab);
    s.press(KeyCode::BackTab);
    s.press(KeyCode::Down);
    let action = s.press(KeyCode::Enter);
    let Action::Switch { id, session, to } = action else { panic!("did not switch") };
    assert_eq!((&*id, &*session, to), ("a1", "refund", Mode::Plan));

    s.app.switched(&session, Switched { mode: Some(Mode::Plan), result: Ok(()) }).unwrap();
    let text = s.text();
    assert!(text.contains("high effort · plan mode") && text.contains("Switched to plan mode."), "{text}");
    let failed = Err(anyhow::anyhow!("Claude Code does not offer auto mode to this agent"));
    s.app.switched(&session, Switched { mode: Some(Mode::Manual), result: failed }).unwrap();
    let text = s.text();
    assert!(text.contains("high effort · manual mode") && text.contains("It is in manual mode: "), "{text}");

    // What was not reported is left out, and a past session has no mode to switch.
    s.press(KeyCode::Esc);
    s.press(KeyCode::Down);
    assert!(!s.text().contains("effort"));
    s.press(KeyCode::Char('h'));
    s.press(KeyCode::BackTab);
    assert!(s.text().contains("Only agents can switch modes."));
}

#[test]
fn an_error_stays_while_you_type_and_good_news_does_not_hide_it() {
    let mut s = Screen::new(80, 24, true, true);
    let done = Agent { state: Some("done".into()), waiting_for: None, ..s.app.agents[0].clone() };
    s.app.set_agents(Ok(vec![done])).unwrap();
    s.press(KeyCode::Char('r'));
    s.write("Go on");
    let Action::Reply(answer, None) = s.press(KeyCode::Enter) else { panic!("did not send") };
    s.press(KeyCode::Char('n'));
    s.app.replied(answer, Err(anyhow::anyhow!("no room")));
    s.write("Something else");
    s.app.stopped("other", Ok(()));
    assert!(s.text().contains("Not sent: no room"), "{}", s.text());
    s.press(KeyCode::Esc);
    s.press(KeyCode::Down);
    assert!(!s.text().contains("Not sent"));
}

#[test]
fn one_change_to_an_agent_at_a_time() {
    use crate::modes::{Mode, Switched};
    let mut s = Screen::new(100, 24, true, true);
    let done = Agent { state: Some("done".into()), waiting_for: None, ..s.app.agents[0].clone() };
    s.app.set_agents(Ok(vec![done])).unwrap();
    s.press(KeyCode::BackTab);
    s.press(KeyCode::Down);
    let Action::Switch { session, .. } = s.press(KeyCode::Enter) else { panic!("did not switch") };
    assert!(!s.text().contains("r write"));
    // Each of these would stop the agent, or open it, while it is being switched.
    for key in
        [KeyCode::Char('r'), KeyCode::Char('m'), KeyCode::Char('c'), KeyCode::Char('x'), KeyCode::BackTab]
    {
        assert!(matches!(s.press(key), Action::None));
        assert!(s.text().contains("Your last change to it is still going on."), "{key:?}");
    }
    s.app.switched(&session, Switched { mode: Some(Mode::AcceptEdits), result: Ok(()) }).unwrap();

    s.press(KeyCode::Char('r'));
    s.write("Go on");
    let Action::Reply(answer, None) = s.press(KeyCode::Enter) else { panic!("did not send") };
    s.press(KeyCode::Esc);
    for key in [KeyCode::Char('m'), KeyCode::Char('c'), KeyCode::Char('x')] {
        assert!(matches!(s.press(key), Action::None));
        assert!(s.text().contains("Your last message is still on its way."), "{key:?}");
    }
    s.app.replied(answer, Ok(()));
    s.press(KeyCode::Char('m'));
    assert!(s.text().contains("Move fix-refund-rounding to"), "{}", s.text());
}

#[test]
fn nothing_is_allowed_where_there_is_no_room_to_show_it() {
    let mut s = Screen::new(40, 8, true, true);
    let mut agents = s.app.agents.clone();
    let input = serde_json::json!({
        "session_id": "refund", "tool_name": "Bash", "tool_input": {"command": "git push --force"}
    });
    agents[0].request = Some(serde_json::from_value(input).unwrap());
    s.app.set_agents(Ok(agents)).unwrap();
    s.press(KeyCode::Char('r'));
    for _ in 0..5 {
        s.press(KeyCode::Down);
    }
    assert!(!s.text().contains("git push"), "{}", s.text());
    assert!(matches!(s.press(KeyCode::Char('y')), Action::None));
    assert!(matches!(s.app.dialog, crate::app::Dialog::Reply(_)));
}

#[test]
fn shows_what_a_working_agent_does_when_there_is_room() {
    let steps = |s: &mut Screen| s.text().lines().filter(|l| l.starts_with("    Bash  cargo bu")).count();
    let mut s = Screen::new(80, 24, true, true);
    let mut agents = s.app.agents.clone();
    agents[2].session_id = Some("search".into());
    s.app.set_agents(Ok(agents.clone())).unwrap();
    s.say("search", &[("user", "Rebuild it"), ("Bash", "cargo build")]);
    assert_eq!(steps(&mut s), 1, "{}", s.text());
    // The list would not fit, and the agents matter more.
    s.terminal = Terminal::new(TestBackend::new(80, 16)).unwrap();
    assert_eq!(steps(&mut s), 0, "{}", s.text());
    // Without the signs of Markdown, and not what you said.
    s.terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    s.say("search", &[("assistant", "**Done** with `it`")]);
    assert!(s.text().contains("    Done with it"));
    s.say("search", &[("user", "Thank you")]);
    assert!(!s.text().contains("    Thank you"));
}

#[test]
fn says_what_is_above_and_below_the_list() {
    let mut s = Screen::new(80, 12, true, true);
    let edge = |s: &mut Screen, y: usize| {
        let text = s.text();
        text.lines().nth(y).unwrap().split(['┱', '┲', '┹', '┺']).next().unwrap().to_string()
    };
    assert_eq!(edge(&mut s, 1), "━".repeat(33));
    assert!(edge(&mut s, 10).contains(" ↓ 3 more "), "{}", s.text());
    s.press(KeyCode::End);
    assert!(edge(&mut s, 1).contains(" ↑ 2 need you "), "{}", s.text());
    assert_eq!(edge(&mut s, 10), "━".repeat(33));
}

#[test]
fn says_that_an_agent_failed() {
    let mut s = Screen::new(80, 24, true, true);
    while s.app.current().unwrap().name != "import-csv-orders" {
        s.press(KeyCode::Down);
    }
    let text = s.text();
    assert!(text.contains("✕ It failed") && text.contains("Press l to read its logs."), "{text}");
    let keys = text.lines().last().unwrap();
    assert!(keys.contains("l logs") && !keys.contains("x stop") && keys.contains("? help"), "{keys}");
}

#[test]
fn every_key_of_the_help_can_be_read() {
    for (w, h) in [(80, 24), (80, 12), (40, 10), (120, 36)] {
        let mut s = Screen::new(w, h, true, true);
        s.press(KeyCode::Char('?'));
        let mut seen = s.text();
        for _ in 0..50 {
            s.press(KeyCode::Down);
            seen += &s.text();
        }
        for what in ["answer, or write to it", "choose lines", "tokens used", "agents keep", "- stopped", "◇"]
        {
            assert!(seen.contains(what), "{what} at {w}x{h}\n{seen}");
        }
        s.press(KeyCode::Char('j'));
        assert!(matches!(s.app.dialog, Dialog::None));
    }
}

#[test]
fn only_what_needs_you_is_yellow_at_the_bottom() {
    use crate::app::Notice;
    let mut s = Screen::new(80, 24, true, true);
    let t = theme();
    for (notice, sign, color) in [
        (Notice::done("Copied."), "✓", t.done),
        (Notice::error("No room."), "✕", t.failed),
        (Notice::long(Tone::NeedsYou, "Do you trust it?"), "!", t.attention),
        (Notice::brief("Nothing to do."), "N", t.text),
    ] {
        s.app.notice = Some(notice);
        s.text();
        let cell = &s.terminal.backend().buffer()[(1, 23)];
        assert_eq!((cell.symbol(), cell.fg), (sign, color));
    }
}

#[test]
fn saved_prompts_do_not_take_away_what_was_typed() {
    let mut s = Screen::new(80, 24, true, true);
    let file = s._dir.path().join("saved.txt");
    std::fs::write(&file, "Saved one\n").unwrap();
    s.app.prompts = Some(file);
    s.press(KeyCode::Char('n'));
    s.write("First");
    s.press(KeyCode::Down);
    s.write(" more");
    s.press(KeyCode::Down);
    assert!(s.text().contains("Saved one█"), "{}", s.text());
    s.press(KeyCode::Esc);
    assert!(s.text().contains("Kept what you typed"), "{}", s.text());
    // The latest comes back first, and each can be started.
    for text in ["Saved one more█", "First█"] {
        s.press(KeyCode::Char('n'));
        assert!(s.text().contains(text), "{}", s.text());
        assert!(matches!(s.press(KeyCode::Enter), Action::Start(..)));
    }

    s.press(KeyCode::Char('n'));
    s.write("Typed");
    s.press(KeyCode::Down);
    assert!(matches!(s.press(KeyCode::Enter), Action::Start(_, task) if task.prompt == "Saved one"));
    s.press(KeyCode::Char('n'));
    assert!(s.text().contains("Typed█"), "{}", s.text());
}

#[test]
fn backspace_takes_a_whole_character() {
    let mut text = "a👨‍👩‍👧e\u{301}".to_string();
    for left in ["a👨‍👩‍👧", "a", "", ""] {
        crate::app::edit(&mut text, KeyCode::Backspace, false);
        assert_eq!(text, left);
    }
}

#[test]
fn a_growing_conversation_looks_as_if_it_was_laid_out_at_once() {
    let message = |id: i64| {
        let (role, text) = match id % 4 {
            0 => (Role::User, format!("Question {id}, which is long enough to need more than one line")),
            1 => (Role::Assistant, format!("Answer **{id}**:\n\n- one\n- two")),
            _ => (Role::Tool, format!("Bash  echo {id}")),
        };
        crate::index::Message { id, role, text }
    };
    let mut s = Screen::new(80, 24, true, true);
    let mut show = |messages: Vec<crate::index::Message>, fresh: bool| {
        s.app.preview.messages = messages;
        (s.app.preview_version, s.app.messages_version) =
            (s.app.preview_version + 1, s.app.messages_version + 1);
        if fresh {
            s.view = View::default();
        }
        let text = s.text();
        let rows: Vec<_> = s.app.shown.rows.iter().map(|r| r.as_ref().map(|r| (r.message, r.line))).collect();
        (text, rows)
    };
    show((1..20).map(message).collect(), false);
    let mut rewritten: Vec<_> = (5..30).map(message).collect();
    rewritten[3].text = "Something else".into();
    // Grows, loses its start, starts right after a tool, is written anew, and gets shorter.
    for messages in [
        (1..24).map(message).collect(),
        (5..30).map(message).collect(),
        (7..31).map(message).collect(),
        rewritten,
        (5..12).map(message).collect(),
        (40..45).map(message).collect(),
        Vec::new(),
    ] {
        let grown = show(messages.clone(), false);
        assert_eq!(grown, show(messages, true));
    }
}

#[test]
fn only_the_messages_on_screen_keep_their_lines() {
    let mut s = Screen::new(80, 24, true, true);
    let text = |id| format!("Answer {id}");
    let messages = (1..500).map(|id| crate::index::Message { id, role: Role::Assistant, text: text(id) });
    s.app.preview.messages = messages.collect();
    (s.app.preview_version, s.app.messages_version) = (100, 100);
    assert!(s.text().contains("Answer 499"));
    assert!(s.view.conversation.drawn.len() < 24);
    s.app.scroll = Some(0);
    let text = s.text();
    assert!(text.contains("Answer 1\n") && !text.contains("Answer 499"), "{text}");
    assert!(s.view.conversation.drawn.len() < 24);
}

#[test]
fn messages_are_read_again_only_when_the_index_changed() {
    let mut s = Screen::new(80, 24, true, true);
    let before = s.app.messages_version;
    s.app.reload().unwrap();
    assert_eq!(s.app.messages_version, before);

    let path = s._dir.path().join("projects/p/refund.jsonl");
    let line = serde_json::json!({"type": "assistant", "message": {"content": "All done here."}});
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    std::io::Write::write_all(&mut file, format!("{line}\n").as_bytes()).unwrap();
    // As the background thread does it, with a connection of its own.
    let projects = s._dir.path().join("projects");
    Index::open(&s._dir.path().join("i.db"), &projects).unwrap().refresh().unwrap();
    s.app.reload().unwrap();
    assert!(s.text().contains("All done here."));
}

impl Screen {
    /// Changes what the first agent is doing, as Claude Code lists it.
    fn first_is(&mut self, state: &str, status: &str) {
        let mut agents = self.app.agents.clone();
        let first = agents.iter_mut().find(|a| a.session_id.as_deref() == Some("refund")).unwrap();
        (first.state, first.status) = (Some(state.into()), Some(status.into()));
        (first.waiting_for, first.request) = (None, None);
        self.app.set_agents(Ok(agents)).unwrap();
    }

    fn later(&mut self, seconds: i64) -> Action {
        self.app.now += Duration::seconds(seconds);
        self.app.next_in_line()
    }

    /// Writes to the first agent while it works.
    fn put_in_line(&mut self, text: &str) {
        self.first_is("working", "busy");
        self.press(KeyCode::Home);
        let at = self.app.items.iter().position(|i| i.key == "refund").unwrap();
        for _ in 0..at {
            self.press(KeyCode::Down);
        }
        self.press(KeyCode::Char('r'));
        assert!(self.text().contains("It is working."), "{}", self.text());
        self.write(text);
        assert!(matches!(self.press(KeyCode::Enter), Action::None));
        self.press(KeyCode::Esc);
    }
}

#[test]
fn a_message_to_a_working_agent_waits_until_it_finishes() {
    let mut s = Screen::new(100, 30, true, true);
    s.put_in_line("And the docs");
    let text = s.text();
    assert!(text.contains("next: And the docs") && text.contains("Sent when Claude finishes."), "{text}");
    assert!(s.view.spinning);
    assert!(matches!(s.later(60), Action::None));

    // Done for a moment only: it turns out to ask for a permission, and this is no answer to that.
    s.first_is("done", "idle");
    assert!(matches!(s.later(0), Action::None));
    s.first_is("blocked", "waiting");
    assert!(matches!(s.later(60), Action::None));
    let text = s.text();
    assert!(text.contains("Waits until Claude has your answer") && text.contains("! Waiting"), "{text}");
    s.first_is("working", "busy");
    s.later(60);

    s.first_is("done", "idle");
    assert!(matches!(s.later(0), Action::None));
    assert!(matches!(s.later(4), Action::None));
    let Action::Reply(answer, None) = s.later(1) else { panic!("did not send") };
    assert_eq!((answer.typed.as_str(), answer.is_by_itself()), ("And the docs", true));
    assert!(!s.text().contains("next:"));
    assert!(matches!(s.later(60), Action::None));
    s.app.replied(answer, Ok(()));
    assert!(s.text().contains("Sent to fix-refund-rounding."));
    assert_eq!(s.app.in_line_count(), 0);
}

#[test]
fn a_message_in_line_follows_a_question_in_words() {
    // With the text field still open, as it is after you send.
    let mut s = Screen::new(100, 30, true, true);
    s.put_in_line("And the docs");
    s.first_is("working", "busy");
    s.app.write("refund", "Please".into());
    s.press(KeyCode::Char('r'));
    s.press(KeyCode::Enter);
    assert!(s.app.chatting());
    s.first_is("blocked", "idle");
    assert!(matches!(s.later(0), Action::None));
    let text = s.text();
    assert!(text.contains("Sent in a moment.") && !text.contains("! Waiting for you"), "{text}");

    // An answer that you began to type goes first.
    s.write("Yes");
    assert!(matches!(s.later(60), Action::None));
    let text = s.text();
    assert!(text.contains("Waits until Claude has your answer") && text.contains("! Waiting"), "{text}");
    for _ in 0..3 {
        s.press(KeyCode::Backspace);
    }
    s.later(0);
    let Action::Reply(answer, None) = s.later(5) else { panic!("did not send") };
    assert_eq!((answer.typed.as_str(), answer.is_by_itself()), ("And the docs\n\nPlease", true));
    let text = s.text();
    assert!(!text.contains("! Waiting for you") && !text.contains("Your answer"), "{text}");
}

#[test]
fn a_message_in_line_can_be_changed_after_a_question_in_words() {
    let mut s = Screen::new(100, 30, true, true);
    s.put_in_line("And the docs");
    s.first_is("blocked", "idle");
    s.press(KeyCode::Char('r'));
    let text = s.text();
    assert!(text.contains("And the docs█") && text.contains("Your message"), "{text}");
    s.write(" too");
    assert!(matches!(s.press(KeyCode::Enter), Action::None));
    s.later(0);
    let Action::Reply(answer, None) = s.later(5) else { panic!("did not send") };
    assert_eq!((answer.typed.as_str(), answer.is_reply()), ("And the docs too", false));

    // A command that it left running goes on, so there is nothing to wait for.
    for state in ["blocked", "done"] {
        let mut s = Screen::new(100, 30, true, true);
        s.put_in_line("And the docs");
        s.first_is(state, "busy");
        s.later(0);
        assert!(matches!(s.later(5), Action::Reply(..)), "{state}: {}", s.text());
    }
}

#[test]
fn a_message_in_line_can_be_changed_and_taken_out() {
    let mut s = Screen::new(100, 30, true, true);
    s.put_in_line("And the docs");
    s.press(KeyCode::Char('r'));
    assert!(s.text().contains("And the docs█"));
    // It does not go out while you change it.
    s.first_is("done", "idle");
    s.later(0);
    assert!(matches!(s.later(60), Action::None));
    s.first_is("working", "busy");
    s.write(" too");
    s.press(KeyCode::Enter);
    let text = s.text();
    assert!(text.contains("next: And the docs too") && text.contains("In line."), "{text}");
    s.press(KeyCode::Esc);

    s.press(KeyCode::Char('r'));
    s.press(KeyCode::Esc);
    assert!(s.text().contains("It no longer waits."));
    assert_eq!(s.app.in_line_count(), 0);
    s.press(KeyCode::Char('r'));
    assert!(s.text().contains("And the docs too█"));
}

#[test]
fn a_message_in_line_stays_with_an_agent_that_did_not_finish() {
    let mut s = Screen::new(100, 30, true, true);
    s.put_in_line("And the docs");
    for (state, status) in [("stopped", ""), ("failed", ""), ("working", "idle")] {
        s.first_is(state, status);
        s.later(0);
        assert!(matches!(s.later(60), Action::None), "{state}");
        assert!(s.text().contains("Not sent yet. Press r to send it."), "{}", s.text());
    }
    s.first_is("stopped", "");
    s.press(KeyCode::Char('r'));
    let Action::Reply(answer, None) = s.press(KeyCode::Enter) else { panic!("did not send") };
    // It stays in line until it has arrived, and is not tried again by itself.
    s.app.replied(answer, Err(anyhow::anyhow!("no network")));
    let text = s.text();
    assert!(text.contains("Not sent: no network. Press esc, then r"), "{text}");
    assert!(text.contains("Your message") && !text.contains("It is working."), "{text}");
    s.press(KeyCode::Esc);
    s.first_is("done", "idle");
    s.later(0);
    assert!(matches!(s.later(60), Action::None));
}

#[test]
fn other_features_send_through_the_line_too() {
    let mut s = Screen::new(100, 30, true, true);
    s.put_in_line("And the docs");
    assert!(matches!(s.app.write("refund", "Fix the\nchecks".into()), Action::None));
    assert_eq!(s.app.in_line("refund"), Some("And the docs\n\nFix the\nchecks"));
    s.first_is("done", "idle");
    s.later(0);
    let Action::Reply(first, None) = s.later(60) else { panic!("did not send") };
    // What comes while the first is on its way waits for its own turn, whatever happens to that one.
    assert!(matches!(s.app.write("refund", "Push it".into()), Action::None));
    s.app.replied(first, Err(anyhow::anyhow!("no network")));
    assert_eq!(s.app.in_line("refund"), Some("And the docs\n\nFix the\nchecks\n\nPush it"));

    // A free agent gets it now. One that got work in the meantime gets it later.
    let mut s = Screen::new(100, 30, true, true);
    s.first_is("done", "idle");
    let Action::Reply(answer, None) = s.app.write("refund", "Go on".into()) else { panic!("did not send") };
    s.app.replied(answer, Err(crate::reply::Busy.into()));
    assert_eq!(s.app.in_line("refund"), Some("Go on"));
    assert!(matches!(s.app.write("webhook", "Go on".into()), Action::Reply(_, Some(_))));
}

impl Screen {
    /// The changes of the selected agent, which is done so that it can get a message.
    fn with_changes(width: u16, height: u16) -> Screen {
        let mut s = Screen::new(width, height, true, true);
        let mut agents = s.app.agents.clone();
        let agent = agents.iter_mut().find(|a| a.session_id.as_deref() == Some("refund")).unwrap();
        (agent.state, agent.status, agent.waiting_for) = (Some("done".into()), None, None);
        s.app.set_agents(Ok(agents)).unwrap();
        assert!(s.app.show("refund").unwrap());
        s.press(KeyCode::Char('d'));
        let target = s.app.wanted_changes().unwrap();
        s.app.set_changes(target, Ok(sample_changes()));
        s
    }

    fn change(&mut self, change: impl Fn(&mut Changes)) {
        let mut changes = sample_changes();
        change(&mut changes);
        let target = self.app.wanted_changes().unwrap();
        self.app.set_changes(target, Ok(changes));
    }

    fn last_row(&mut self) -> String {
        self.text().lines().last().unwrap().trim().to_string()
    }
}

#[test]
fn comments_on_lines_of_the_diff_and_sends_them() {
    let mut s = Screen::with_changes(80, 24);
    assert!(s.last_row().contains("v comment"));
    s.press(KeyCode::Char('v'));
    s.press(KeyCode::Down);
    assert!(s.last_row().starts_with("enter comment   ↑↓ line   v mark from here"));
    s.press_with(KeyCode::Down, KeyModifiers::SHIFT);
    s.press(KeyCode::Enter);
    s.write("Why q");
    s.app.paste("?\r\nSay").unwrap();
    let text = s.text();
    let at = text.lines().position(|l| l.contains("round(parts.sum())")).unwrap();
    assert!(text.lines().nth(at + 1).unwrap().contains("▌ Why q?"), "{text}");
    assert!(text.lines().nth(at + 2).unwrap().contains("▌ Say█"), "{text}");
    s.press(KeyCode::Enter);
    assert!(s.last_row().ends_with("enter edit   ↑↓ line   v mark from here   esc let go"));
    assert!(s.last_row().starts_with("1 comment   s send"));

    // One comment is about one file. The next one is further down.
    s.press(KeyCode::Right);
    s.press(KeyCode::Char('G'));
    assert!(s.text().contains("line 40"));
    s.press(KeyCode::Enter);
    s.write("Too many");
    assert!(s.text().contains("Too many█"));
    s.press(KeyCode::Enter);

    let Action::Reply(answer, None) = s.press(KeyCode::Char('s')) else { panic!("{}", s.text()) };
    let expected = "I have some comments on your changes.\n\n\
        src/refund.rs, line 9:\n> -     parts.map(round).sum()\n> +     round(parts.sum())\nWhy q?\nSay\n\n\
        tests/refund.rs, line 40:\n> + line 40\nToo many";
    assert_eq!((answer.session.as_str(), answer.typed.as_str()), ("refund", expected));
    assert!(!s.text().contains("Too many") && s.app.comments_here().is_empty());
}

#[test]
fn a_comment_can_be_edited_removed_and_left_for_later() {
    let mut s = Screen::with_changes(80, 24);
    s.press(KeyCode::Char('v'));
    s.press(KeyCode::Enter);
    s.write("First");
    s.press(KeyCode::Esc);
    assert!(s.text().contains("Kept what you typed"));
    assert!(s.text().contains("Not finished"));
    assert!(matches!(s.press(KeyCode::Char('s')), Action::None));
    assert!(s.last_row().contains("Finish your comment first"));
    s.press(KeyCode::Enter);
    s.write(" one");
    s.press(KeyCode::Enter);
    assert!(s.text().contains("First one") && !s.text().contains("Not finished"));

    // Leaving and quitting keep it.
    s.press(KeyCode::Char('d'));
    assert!(s.last_row().contains("Kept 1 comment"));
    assert!(matches!(s.press(KeyCode::Char('q')), Action::None));
    assert!(s.last_row().contains("You did not send 1 comment"));
    s.press(KeyCode::Char('d'));
    assert!(matches!(s.press(KeyCode::Char('q')), Action::None));
    assert!(matches!(s.press(KeyCode::Char('q')), Action::Quit));

    s.press(KeyCode::Char('v'));
    s.press(KeyCode::Enter);
    s.press_with(KeyCode::Char('u'), KeyModifiers::CONTROL);
    assert!(s.last_row().starts_with("enter remove"));
    s.press(KeyCode::Esc);
    assert!(s.text().contains("First one"));
    s.press(KeyCode::Enter);
    s.press_with(KeyCode::Char('u'), KeyModifiers::CONTROL);
    s.press(KeyCode::Enter);
    assert!(s.app.comments_here().is_empty());
    assert!(matches!(s.press(KeyCode::Char('q')), Action::Quit));
}

#[test]
fn comments_follow_the_code_while_the_agent_works() {
    let mut s = Screen::with_changes(80, 30);
    s.press(KeyCode::Char('v'));
    s.press(KeyCode::Down);
    s.press(KeyCode::Down);
    s.press(KeyCode::Enter);
    s.write("Here");
    s.change(|c| c.files[0].lines.insert(1, DiffLine::Added(7, "// new".into())));
    let text = s.text();
    let at = text.lines().position(|l| l.contains("Here█")).unwrap();
    assert!(text.lines().nth(at - 1).unwrap().contains("round(parts.sum())"), "{text}");
    s.press(KeyCode::Enter);

    s.change(|c| c.files[0].lines.truncate(2));
    assert!(s.text().contains("The code of this comment changed since:"), "{}", s.text());
    s.press(KeyCode::Esc);
    s.change(|c| drop(c.files.remove(0)));
    let text = s.text();
    assert!(text.contains("On src/refund.rs, which has no changes any more:"), "{text}");
    assert!(s.last_row().contains("enter edit"));
    s.press(KeyCode::Enter);
    s.write("!");
    s.press(KeyCode::Enter);
    let Action::Reply(answer, _) = s.press(KeyCode::Char('s')) else { panic!() };
    assert!(answer.typed.contains("line 9 before you changed it again:"), "{}", answer.typed);
    assert!(answer.typed.ends_with("Here!"));
}

#[test]
fn a_long_comment_stays_in_view_in_a_small_window() {
    for (w, h) in [(60, 14), (30, 8), (120, 36)] {
        let mut s = Screen::with_changes(w, h);
        s.press(KeyCode::Char('v'));
        for _ in 0..12 {
            s.press(KeyCode::Down);
        }
        s.press(KeyCode::Enter);
        s.write(&"word ".repeat(60));
        assert!(s.text().contains('█'), "{}", s.text());
    }
}

#[test]
fn comments_for_a_working_agent_wait_in_line() {
    let mut s = Screen::with_changes(100, 30);
    let mut agents = s.app.agents.clone();
    let agent = agents.iter_mut().find(|a| a.session_id.as_deref() == Some("refund")).unwrap();
    (agent.state, agent.status) = (Some("working".into()), Some("busy".into()));
    s.app.set_agents(Ok(agents)).unwrap();
    s.press(KeyCode::Char('v'));
    s.press(KeyCode::Enter);
    s.write("Later");
    s.press(KeyCode::Enter);
    assert!(matches!(s.press(KeyCode::Char('s')), Action::None));
    assert!(s.app.comments_here().is_empty());
    s.press(KeyCode::Char('d'));
    let text = s.text();
    assert!(text.contains("src/refund.rs, line 8:") && text.contains("Later"), "{text}");
}

/// Removes the first agent, which is done, and looks at its conversation in the history.
fn remove_first(s: &mut Screen) -> String {
    s.press(KeyCode::Char('x'));
    let Action::Remove(of, None) = s.press(KeyCode::Char('y')) else { panic!("{}", s.text()) };
    s.app.removed(of, Ok(crate::remove::Removed::Gone));
    let said = s.last_row();
    let agents = s.app.agents.iter().filter(|a| a.session_id.as_deref() != Some("refund")).cloned();
    let agents = agents.collect();
    s.app.set_agents(Ok(agents)).unwrap();
    assert!(s.app.show("refund").unwrap() && s.app.history);
    said
}

#[test]
fn comments_on_a_removed_agent_are_kept_for_its_conversation() {
    let mut s = Screen::with_changes(100, 30);
    for (text, end) in [("Why?", KeyCode::Enter), ("Not done", KeyCode::Esc)] {
        s.press(KeyCode::Char('v'));
        s.press(KeyCode::Down);
        s.press(KeyCode::Enter);
        s.write(text);
        s.press(end);
        s.press(KeyCode::Right);
    }
    assert!(remove_first(&mut s).contains("Your comments are in its conversation"));
    s.press(KeyCode::Char('r'));
    let Action::Reply(answer, Some(_)) = s.press(KeyCode::Enter) else { panic!("{}", s.text()) };
    assert!(answer.typed.contains("Why?") && answer.typed.contains("Not done"), "{}", answer.typed);
}

#[test]
fn a_message_in_line_outlives_its_agent() {
    let mut s = Screen::new(100, 30, true, true);
    s.put_in_line("And the docs");
    s.first_is("stopped", "");
    assert!(s.app.show("refund").unwrap());
    assert!(remove_first(&mut s).contains("Your message still waits"));
    assert!(s.text().contains("And the docs") && s.text().contains("Press r to send it"));
    assert!(matches!(s.later(60), Action::None));
    s.press(KeyCode::Char('r'));
    let Action::Reply(answer, Some(_)) = s.press(KeyCode::Enter) else { panic!("{}", s.text()) };
    assert_eq!(answer.typed, "And the docs");
}

#[test]
fn an_agent_that_gets_a_message_is_not_removed() {
    let mut s = Screen::new(100, 30, true, true);
    s.put_in_line("And the docs");
    s.first_is("done", "idle");
    assert!(s.app.show("refund").unwrap());
    s.press(KeyCode::Char('x'));
    assert!(matches!(s.later(0), Action::None));
    assert!(matches!(s.later(6), Action::Reply(..)));
    assert!(matches!(s.press(KeyCode::Char('y')), Action::None));
    assert!(s.text().contains("it is getting a message"));
}

#[test]
fn an_agent_in_another_terminal_is_answered_from_here_when_its_request_arrives() {
    let mut s = Screen::new(100, 30, true, true);
    s.app.set_offers_answers(true);
    assert!(s.text().contains("dogwatch answers on"), "{}", s.text());
    let mut agents = s.app.agents.clone();
    agents.retain(|a| a.name.as_deref() == Some("fix-refund-rounding"));
    (agents[0].id, agents[0].state, agents[0].status) = (None, None, Some("waiting".into()));
    s.app.set_agents(Ok(agents.clone())).unwrap();
    assert!(s.text().contains("Go there to answer.") && s.text().contains("dogwatch answers on"));
    s.app.set_offers_answers(false);
    assert!(!s.text().contains("dogwatch answers on"));

    let asks = serde_json::json!({"session_id": "refund", "tool_name": "Bash", "tool_input": {"command": "git push"}});
    agents[0].request = Some(serde_json::from_value(asks).unwrap());
    s.app.set_agents(Ok(agents)).unwrap();
    assert!(s.text().contains("Press r to answer it here."), "{}", s.text());
    s.press(KeyCode::Char('r'));
    assert!(s.text().contains("Wants to run a command"), "{}", s.text());
    assert!(matches!(s.press(KeyCode::Char('y')), Action::Reply(..)));
}

#[test]
fn nothing_else_is_done_to_an_agent_that_gets_a_message() {
    let mut s = Screen::new(100, 30, true, true);
    s.with_folders(&["code/checkout-api", "infra", "code/storefront"]);
    for (key, confirm, said) in [
        (KeyCode::Char('x'), KeyCode::Char('y'), "Not stopped: it is getting a message"),
        (KeyCode::BackTab, KeyCode::Enter, "Not switched: it is getting a message"),
        (KeyCode::Char('m'), KeyCode::Enter, "Not moved: it is getting a message"),
    ] {
        // Its dialog opens before the message that waits goes out.
        s.put_in_line("And the docs");
        if key != KeyCode::Char('x') {
            s.first_is("done", "idle");
        }
        assert!(s.app.show("refund").unwrap());
        s.press(key);
        if key == KeyCode::BackTab {
            s.press(KeyCode::Down);
        }
        s.first_is("done", "idle");
        s.later(0);
        let Action::Reply(answer, _) = s.later(6) else { panic!("did not send") };
        assert!(matches!(s.press(confirm), Action::None), "{said}");
        assert!(s.text().contains(said), "{said}: {}", s.text());
        s.app.replied(answer, Err(anyhow::anyhow!("no network")));
        s.press(KeyCode::Char('r'));
        s.press(KeyCode::Esc);
        s.press(KeyCode::Char('r'));
        s.press_with(KeyCode::Char('u'), KeyModifiers::CONTROL);
        s.press(KeyCode::Esc);
    }
}

#[test]
fn a_kept_message_survives_a_permission_and_a_failed_send() {
    let mut s = Screen::with_changes(100, 30);
    s.press(KeyCode::Char('d'));
    s.press(KeyCode::Esc);
    s.press(KeyCode::Char('r'));
    s.write("Also the docs");
    s.press(KeyCode::Esc);
    let sent = s.app.write("refund", "A comment".into());
    let Action::Reply(answer, None) = sent else { panic!("did not send") };
    s.app.replied(answer, Err(anyhow::anyhow!("no network")));
    s.press(KeyCode::Char('r'));
    let text = s.text();
    assert!(text.contains("Also the docs") && text.contains("A comment█"), "{text}");
    s.press(KeyCode::Esc);

    let waiting = |s: &mut Screen| {
        let mut agents = s.app.agents.clone();
        let agent = agents.iter_mut().find(|a| a.session_id.as_deref() == Some("refund")).unwrap();
        (agent.state, agent.waiting_for) = (Some("blocked".into()), Some("permission prompt".into()));
        let request = serde_json::json!({"session_id": "refund", "tool_name": "Bash",
            "tool_input": {"command": "ls"}});
        agent.request = Some(serde_json::from_value(request).unwrap());
        s.app.set_agents(Ok(agents)).unwrap();
        assert!(s.app.show("refund").unwrap());
    };
    waiting(&mut s);
    s.press(KeyCode::Char('r'));
    s.press(KeyCode::Char('n'));
    assert!(!s.text().contains("Also the docs"));
    s.write("Not now");
    s.press(KeyCode::Esc);
    s.press(KeyCode::Esc);
    // What you wrote about the request is there when you answer it again.
    s.press(KeyCode::Char('r'));
    s.press(KeyCode::Char('n'));
    assert!(s.text().contains("Not now█"));
    s.press(KeyCode::Esc);
    let Action::Reply(answer, None) = s.press(KeyCode::Char('y')) else { panic!("{}", s.text()) };
    s.app.replied(answer, Ok(()));

    s.press(KeyCode::Char('q'));
    assert!(s.last_row().contains("You did not send 1 message."), "{}", s.text());
}

#[test]
fn quitting_asks_twice_while_something_was_not_sent() {
    let mut s = Screen::with_changes(100, 30);
    s.press(KeyCode::Char('v'));
    s.press(KeyCode::Enter);
    s.write("Why?");
    s.press(KeyCode::Enter);
    s.press(KeyCode::Esc);
    s.press(KeyCode::Char('d'));
    // Removed in another terminal.
    let agents = s.app.agents.iter().filter(|a| a.session_id.as_deref() != Some("refund")).cloned();
    let agents = agents.collect();
    s.app.set_agents(Ok(agents)).unwrap();
    assert!(matches!(s.press(KeyCode::Char('q')), Action::None));
    assert!(s.last_row().contains("You did not send 1 comment. Press q again to quit without it."));
    assert!(s.app.show("refund").unwrap() && s.app.history);
    s.press(KeyCode::Char('r'));
    assert!(s.text().contains("Why?█"), "{}", s.text());
    s.press(KeyCode::Esc);
    assert!(matches!(s.press(KeyCode::Char('q')), Action::None));
    assert!(s.last_row().contains("You did not send 1 message."), "{}", s.text());
    assert!(matches!(s.press(KeyCode::Char('q')), Action::Quit));
}

#[test]
fn a_comment_whose_code_became_the_start_of_a_part_can_be_finished() {
    let mut s = Screen::with_changes(80, 30);
    s.press(KeyCode::Char('v'));
    s.press(KeyCode::Down);
    s.press(KeyCode::Down);
    s.press(KeyCode::Enter);
    s.write("Here");
    s.press(KeyCode::Esc);
    s.change(|c| {
        let at = c.files[0].lines.iter().position(|l| matches!(l, DiffLine::Added(..))).unwrap();
        c.files[0].lines[at] = DiffLine::Part("fn other()".into());
    });
    let text = s.text();
    assert!(text.contains("The code of this comment changed since:"), "{text}");
    s.press(KeyCode::Enter);
    s.write(" it is");
    assert!(s.text().contains("Here it is█"), "{}", s.text());
}

#[test]
fn a_message_is_kept_while_another_dogwatch_sends_the_one_before() {
    let mut s = Screen::new(100, 30, true, true);
    let folder = s._dir.path().join("waiting");
    s.app.line = crate::app::line::Line::open(Some(folder.clone()));
    s.put_in_line("And the docs");
    let file = fs::File::open(folder.join("refund.txt")).unwrap();
    file.lock().unwrap();
    assert!(matches!(s.app.write("refund", "Push it".into()), Action::None));
    assert!(s.text().contains("another dogwatch is sending"), "{}", s.text());
    assert_eq!(fs::read_to_string(folder.join("refund.txt")).unwrap(), "And the docs");
    // The other one has sent it.
    fs::remove_file(folder.join("refund.txt")).unwrap();
    drop(file);
    s.first_is("done", "idle");
    s.press(KeyCode::Char('r'));
    let Action::Reply(answer, None) = s.press(KeyCode::Enter) else { panic!("{}", s.text()) };
    assert_eq!(answer.typed, "Push it");
}

/// Opens the text field below the first agent, which is in this state.
fn chat_with_first(state: &str, status: &str) -> Screen {
    let mut s = Screen::new(100, 30, true, true);
    s.first_is(state, status);
    assert!(s.app.show("refund").unwrap());
    s.press(KeyCode::Char('r'));
    assert!(s.app.chatting());
    s
}

#[test]
fn the_conversation_goes_on_above_the_text_field() {
    let mut s = chat_with_first("working", "busy");
    s.write("Also q");
    let text = s.text();
    // What it is about stays at the top, and the field is at the bottom.
    assert!(text.contains("~/code/checkout-api · main") && text.contains("manual mode"), "{text}");
    let rows: Vec<&str> = text.lines().collect();
    assert!(rows[26].contains("─ It is working. This waits until it is done. ─"), "{text}");
    assert!(rows[27].contains("› Also q█"), "{text}");
    s.say("refund", &[("assistant", "Pushed it.")]);
    let text = s.text();
    assert!(text.contains("Pushed it.") && text.contains("Working…") && s.view.spinning, "{text}");

    // Reading further up stays there, with the text as it is.
    for _ in 0..30 {
        s.say("refund", &[("assistant", "One more.")]);
    }
    s.press(KeyCode::PageUp);
    s.press(KeyCode::PageUp);
    s.press(KeyCode::Up);
    let top = s.app.scroll;
    s.say("refund", &[("assistant", "The last one.")]);
    assert!(top.is_some() && s.app.scroll == top);
    let text = s.text();
    let pane = from_line(&text, "fix-refund-rounding");
    assert!(!pane.contains("The last one.") && pane.contains("Also q█"), "{text}");
    s.press(KeyCode::Enter);
    assert!(from_line(&s.text(), "fix-refund").contains("The last one."), "{}", s.text());
}

#[test]
fn several_messages_in_a_row() {
    let mut s = chat_with_first("done", "idle");
    s.write("One");
    let Action::Reply(one, None) = s.press(KeyCode::Enter) else { panic!("did not send") };
    assert!(s.app.chatting() && s.text().contains("› █"), "{}", s.text());
    // The list still says that it is done, and the next one must not interrupt the first.
    s.write("Two");
    assert!(matches!(s.press(KeyCode::Enter), Action::None));
    s.write("Three");
    assert!(matches!(s.press(KeyCode::Enter), Action::None));
    s.app.replied(one, Ok(()));
    assert_eq!(s.app.in_line("refund"), Some("Two\n\nThree"));
    s.say("refund", &[("user", "One")]);
    s.first_is("working", "busy");
    s.say("refund", &[("assistant", "Did one.")]);
    s.first_is("done", "idle");
    // They go out while the field is open, also with something in it.
    s.write("Four");
    s.later(0);
    let Action::Reply(next, None) = s.later(6) else { panic!("{}", s.text()) };
    assert_eq!(next.typed, "Two\n\nThree");
    s.app.replied(next, Ok(()));
    assert!(s.text().contains("Four█"), "{}", s.text());
}

#[test]
fn text_that_was_not_sent_comes_before_what_was_typed_since() {
    let mut s = chat_with_first("done", "idle");
    s.write("One");
    let Action::Reply(one, None) = s.press(KeyCode::Enter) else { panic!("did not send") };
    s.write("Two");
    s.app.replied(one, Err(anyhow::anyhow!("no network")));
    let Action::Reply(both, None) = s.press(KeyCode::Enter) else { panic!("did not send") };
    assert_eq!(both.typed, "One\n\nTwo");
}

#[test]
fn a_question_that_comes_while_you_type_is_not_answered_by_mistake() {
    let mut s = chat_with_first("working", "busy");
    s.write("y");
    s.first_is("blocked", "idle");
    let text = s.text();
    assert!(text.contains("─ Your message ─"), "{text}");
    assert!(text.contains("Press esc, then r to answer it here."), "{text}");
    // It does not go out at once, so that you can still change it.
    assert!(matches!(s.press(KeyCode::Enter), Action::None));
    assert_eq!(s.app.in_line("refund"), Some("y"));

    // What you type with the question on screen is the answer.
    s.app.reload().unwrap();
    assert!(s.text().contains("─ Your answer ─"), "{}", s.text());
    s.write("Yes");
    let Action::Reply(answer, None) = s.press(KeyCode::Enter) else { panic!("did not answer") };
    assert!(answer.is_reply());
    // One that did not arrive is still the answer.
    s.app.replied(answer, Err(anyhow::anyhow!("no network")));
    let Action::Reply(answer, None) = s.press(KeyCode::Enter) else { panic!("did not answer") };
    assert!(answer.is_reply() && answer.typed == "Yes");
}

#[test]
fn a_permission_is_never_given_by_typing_a_message() {
    let mut s = chat_with_first("working", "busy");
    let mut agents = s.app.agents.clone();
    let asks = serde_json::json!({"session_id": "refund", "tool_name": "Bash", "tool_input": {"command": "git push"}});
    let first = agents.iter_mut().find(|a| a.session_id.as_deref() == Some("refund")).unwrap();
    (first.state, first.status) = (Some("blocked".into()), Some("waiting".into()));
    first.request = Some(serde_json::from_value(asks).unwrap());
    s.app.set_agents(Ok(agents)).unwrap();
    assert!(matches!(s.press(KeyCode::Char('y')), Action::None));
    assert!(s.text().contains("y█") && s.text().contains("It needs your answer first."), "{}", s.text());
    s.press(KeyCode::Esc);
    s.press(KeyCode::Char('r'));
    assert!(s.text().contains("Wants to run a command"), "{}", s.text());
    assert!(matches!(s.press(KeyCode::Char('y')), Action::Reply(..)));
    // The next agent can be answered right away.
    assert!(matches!(s.app.dialog, crate::app::Dialog::None));
}

#[test]
fn writes_below_the_end_of_a_conversation_that_a_search_found() {
    let mut s = Screen::new(100, 24, true, true);
    let many: Vec<Turn> = (0..400).map(|_| ("assistant", "More of it.")).collect();
    s.say("currency", &many);
    s.say("currency", &[("assistant", "The very end.")]);
    s.press(KeyCode::Char('/'));
    s.write("discount");
    s.press(KeyCode::Enter);
    let found = s.text();
    assert!(found.contains("match 1 of") && !found.contains("The very end."), "{found}");
    s.press(KeyCode::Char('r'));
    assert!(s.text().contains("The very end.") && s.text().contains("› █"), "{}", s.text());
    s.press(KeyCode::Esc);
    assert_eq!(s.text(), found);
}

#[test]
fn a_message_can_be_finished_when_its_agent_leaves_the_list() {
    let mut s = chat_with_first("working", "busy");
    s.write("And the");
    let agents = s.app.agents.iter().filter(|a| a.session_id.as_deref() != Some("refund")).cloned();
    let agents = agents.collect();
    s.app.set_agents(Ok(agents)).unwrap();
    // No other conversation shows above the text.
    let text = s.text();
    assert!(text.contains("Write to fix-refund-rounding") && text.contains("And the█"), "{text}");
    s.write(" docs");
    s.press(KeyCode::Esc);
    assert!(s.app.show("refund").unwrap() && s.app.history);
    s.press(KeyCode::Char('r'));
    assert!(s.text().contains("And the docs█"), "{}", s.text());
}

#[test]
fn the_text_field_fits_in_any_window() {
    for (width, height) in [(30, 8), (40, 9), (60, 14), (64, 10), (200, 60)] {
        let mut s = chat_with_first("working", "busy");
        s.terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        s.app.paste(&"many words ".repeat(60)).unwrap();
        s.write("end");
        let text = s.text();
        assert!(text.contains("end█") && text.contains("─ It is working."), "{text}");
    }
}

#[test]
fn a_message_can_start_with_a_skill() {
    let skill = |name: &str, hint: &str| crate::skills::Skill {
        name: name.into(),
        description: format!("About {name}"),
        argument_hint: hint.into(),
        ..Default::default()
    };
    let skills = vec![skill("deploy", ""), skill("fix-issue", "[issue]"), skill("fix-tests", "")];
    let mut s = chat_with_first("working", "busy");
    assert_eq!(s.app.wanted_skills(), None);
    s.write("/");
    assert!(s.text().contains("Looking for skills"), "{}", s.text());
    // Those of the agent's folder, not of the one that dogwatch started in.
    let folder = s.app.wanted_skills().unwrap();
    assert_eq!(folder, s.app.current().unwrap().cwd);
    s.app.set_skills(folder, Ok(skills.clone()));
    s.write("fi");
    let text = s.text();
    let rows: Vec<&str> = text.lines().collect();
    assert!(rows[24].contains("─ It is working."), "{text}");
    assert!(rows[25].contains("▌ /fix-issue  About fix-issue"), "{text}");
    assert!(rows[26].contains("  /fix-tests") && rows[27].contains("› /fi█"), "{text}");
    assert!(text.contains("enter pick") && text.contains("↑↓ skills"), "{text}");

    // The arrows go through the skills, and the conversation stays.
    let top = s.app.scroll;
    s.press(KeyCode::Down);
    assert!(s.text().contains("▌ /fix-tests") && s.app.scroll == top, "{}", s.text());
    s.press(KeyCode::Up);
    assert!(matches!(s.press(KeyCode::Enter), Action::None));
    let text = s.text();
    assert!(text.contains("› /fix-issue █") && text.contains(" [issue] About fix-issue"), "{text}");
    assert!(text.contains("enter send when it finishes") && text.contains("↑↓ scroll"), "{text}");
    s.write("42");
    s.press(KeyCode::Enter);
    assert_eq!(s.app.in_line("refund"), Some("/fix-issue 42"));

    // A name typed in full is sent at once, and so is something that is no skill.
    for typed in ["/deploy", "/etc/hosts is wrong"] {
        let mut s = chat_with_first("done", "idle");
        s.write(typed);
        s.app.set_skills(s.app.wanted_skills().unwrap(), Ok(skills.clone()));
        let Action::Reply(answer, None) = s.press(KeyCode::Enter) else { panic!("did not send") };
        assert_eq!(answer.typed, typed);
    }
    let mut s = chat_with_first("done", "idle");
    s.write("/dep");
    s.app.set_skills(s.app.wanted_skills().unwrap(), Ok(skills));
    s.press(KeyCode::Tab);
    assert!(s.text().contains("› /deploy █"), "{}", s.text());
}

#[test]
fn many_skills_fit_above_the_text_field() {
    for (width, height) in [(30, 8), (40, 9), (60, 14), (100, 30)] {
        let mut s = chat_with_first("working", "busy");
        s.terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        s.write("/");
        let skills = (1..=40).map(|n| crate::skills::Skill {
            name: format!("skill-{n}"),
            description: "long ".repeat(50),
            ..Default::default()
        });
        s.app.set_skills(s.app.wanted_skills().unwrap(), Ok(skills.collect()));
        for _ in 0..45 {
            s.press(KeyCode::Down);
        }
        let text = s.text();
        assert!(text.contains("▌ /skill-40") && text.contains("› /█"), "{text}");
        assert!(text.contains("─ It is working."), "{text}");
    }
}

/// A conversation with more tools than fit on the screen between its messages.
const BUSY: &[Turn] = &[
    ("user", "Upgrade the payment library."),
    ("assistant", "I will look at what uses it."),
    ("Bash", "echo 1"),
    ("Bash", "echo 2"),
    ("Bash", "echo 3"),
    ("Bash", "echo 4"),
    ("Bash", "echo 5"),
    ("Bash", "echo 6"),
    ("Bash", "echo 7"),
    ("Bash", "echo 8"),
    ("Bash", "echo 9"),
    ("Bash", "echo 10"),
    ("Bash", "echo 11"),
    ("Bash", "echo 12"),
    ("Bash", "echo 13"),
    ("Bash", "echo 14"),
    ("Bash", "echo 15"),
    ("Bash", "echo 16"),
    ("Bash", "echo 17"),
    ("Bash", "echo 18"),
    ("assistant", "One\n\ntwo\n\nthree\n\nfour\n\nfive\n\nsix\n\nseven\n\neight\n\nnine\n\nten."),
    ("Bash", "make zebra"),
    ("assistant", "All of it is upgraded."),
];

#[test]
fn tools_are_hidden_until_a_key_shows_them() {
    let mut s = Screen::new(80, 24, true, true);
    let another_start = |s: &Screen| {
        let index = Index::open(&s._dir.path().join("i.db"), &s._dir.path().join("projects")).unwrap();
        App::new("/no/such/claude".into(), index, String::new(), String::new()).show_tools
    };
    assert!(!another_start(&s));
    s.app.show_tools = false;
    s.app.reload().unwrap();
    s.press(KeyCode::Enter);
    let text = s.text();
    assert!(!text.contains("tool   ") && text.contains("t show tools"), "{text}");
    assert!(text.contains("claude Each line") && text.contains("claude Tests pass."), "{text}");

    s.press(KeyCode::Char('t'));
    let text = s.text();
    assert!(text.contains("tool   Bash  cargo test refund") && text.contains("t hide tools"), "{text}");
    assert!(another_start(&s));
    s.press(KeyCode::Char('t'));
    assert!(!s.text().contains("tool   ") && !another_start(&s));
}

#[test]
fn hiding_the_tools_keeps_your_place() {
    let mut s = Screen::new(80, 24, true, true);
    s.say("docs", BUSY);
    s.app.show("docs").unwrap();
    s.press(KeyCode::Enter);
    let row = |s: &mut Screen, what: &str| s.text().lines().position(|l| l.contains(what));
    // Choose the long message in the middle.
    s.press(KeyCode::Left);
    s.press(KeyCode::Left);
    let before = row(&mut s, "claude One");
    assert!(before.is_some(), "{}", s.text());
    for _ in 0..2 {
        s.press(KeyCode::Char('t'));
        s.text();
        assert!(s.app.chosen_message().unwrap().text.starts_with("One"));
    }
    assert_eq!(row(&mut s, "claude One"), before);

    // With only tools on screen, it goes to what was said before them.
    s.press(KeyCode::Char('g'));
    s.app.selection = None;
    s.app.scroll = Some(5);
    assert!(!s.text().contains("claude "), "{}", s.text());
    s.press(KeyCode::Char('t'));
    assert!(s.text().contains("claude I will look at"), "{}", s.text());

    // Lines of a tool cannot stay chosen without it.
    s.press(KeyCode::Char('t'));
    s.press(KeyCode::End);
    s.press(KeyCode::Up);
    s.press(KeyCode::Char('v'));
    s.press(KeyCode::Up);
    assert_eq!(copied(s.press(KeyCode::Char('y'))), "Bash  make zebra");
    s.press(KeyCode::Char('t'));
    assert!(s.app.selection.is_none());
    s.text();
}

#[test]
fn a_search_still_shows_what_it_found_in_a_hidden_tool() {
    let mut s = Screen::new(80, 24, true, true);
    s.say("docs", BUSY);
    s.press(KeyCode::Char('t'));
    s.press(KeyCode::Char('/'));
    s.write("zebra");
    let text = s.text();
    assert!(text.contains("make zebra") && !text.contains("echo 18"), "{text}");
    assert!(text.contains("match 1 of 1"), "{text}");
    // In a search, t is a letter until you read the conversation.
    s.press(KeyCode::Enter);
    s.press(KeyCode::Char('t'));
    assert!(s.text().contains("t hide tools") && s.text().contains("make zebra"), "{}", s.text());
    for _ in 0..12 {
        s.press(KeyCode::Up);
    }
    assert!(s.text().contains("echo 18"), "{}", s.text());
}

#[test]
fn says_when_a_conversation_has_nothing_but_hidden_tools() {
    let mut s = Screen::new(80, 24, false, true);
    s.press(KeyCode::Char('h'));
    s.say("docs", &[("Bash", "echo 1")]);
    s.app.show("docs").unwrap();
    s.press(KeyCode::Char('t'));
    assert!(s.text().contains("Only tools so far. Press t to show them."), "{}", s.text());
}

#[path = "ui_work_tests.rs"]
mod work_tests;
