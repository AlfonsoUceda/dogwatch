use super::*;

#[test]
fn reads_the_mode_only_below_the_prompt() {
    // Taken from the screen of Claude Code 2.1.358.
    let screen = |last: &str| format!("● All done.\n\n────\n❯ \n────\n  {last}\n\n");
    for (last, mode) in [
        ("⏸ manual mode on · ← for agents", Mode::Manual),
        ("⏵⏵ accept edits on (shift+tab to cycle) · ← 1 agent · esc to interrupt", Mode::AcceptEdits),
        ("⏸ plan mode on (shift+tab to cycle) · ← for agents", Mode::Plan),
        ("⏵⏵ auto mode on (shift+tab to cycle) · ← for agents", Mode::Auto),
    ] {
        assert_eq!(on_screen(&screen(last)), Some(mode));
    }
    let asking = "⏵⏵ auto mode on\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n esc to cancel";
    assert_eq!(on_screen(asking), None);
    assert_eq!(on_screen(&screen("auto mode on")), None);
}

#[test]
fn notices_a_detour_through_a_mode_that_allows_more() {
    use Mode::*;
    for (from, to, detour) in [
        (Manual, AcceptEdits, None),
        (Manual, Plan, Some(AcceptEdits)),
        (Manual, Auto, None),
        (AcceptEdits, Manual, Some(Auto)),
        (AcceptEdits, Plan, None),
        (Plan, Manual, Some(Auto)),
        (Plan, AcceptEdits, Some(Auto)),
        (Auto, Manual, None),
        (Auto, Plan, None),
        (Plan, Plan, None),
        (Bypass, Manual, None),
    ] {
        assert_eq!(from.detour(to), detour, "{from:?} to {to:?}");
    }
}

#[cfg(unix)]
mod with_a_stand_in {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    /// A `claude` with one agent, whose modes go around as in the real one. At the mode `ask`
    /// it shows a question. It writes down each key and each `stop`.
    fn claude(dir: &Path, state: &str, modes: &str) -> PathBuf {
        let file = dir.join("claude");
        let script = format!(
            r#"#!/bin/bash
cd "{dir}"
case $1 in
agents) echo '[{{"id":"a1","sessionId":"s1","cwd":"/","kind":"background",{state}}}]' ;;
stop) echo stop >> keys ;;
attach)
    stty raw -echo
    modes=({modes})
    at=0
    while true; do
        printf '\033[2J\033[H> \r\n'
        case ${{modes[at]}} in
        manual) printf '⏸ manual mode on' ;;
        accept) printf '⏵⏵ accept edits on (shift+tab to cycle)' ;;
        plan) printf '⏸ plan mode on (shift+tab to cycle)' ;;
        auto) printf '⏵⏵ auto mode on (shift+tab to cycle)' ;;
        ask) printf 'Do you want to proceed?\r\n 1. Yes\r\n 2. No\r\n esc to cancel' ;;
        esac
        read -rsn3 key || exit
        echo "${{modes[at]}}" >> keys
        at=$(((at + 1) % ${{#modes[@]}}))
    done ;;
esac
"#,
            dir = dir.display()
        );
        fs::write(&file, script).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        file
    }

    fn try_switch(state: &str, modes: &str, to: Mode) -> (Option<Mode>, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let done = switch(&claude(dir.path(), state, modes), "a1", to);
        let problem = done.result.err().map(|e| format!("{e:#}")).unwrap_or_default();
        let keys = fs::read_to_string(dir.path().join("keys")).unwrap_or_default();
        (done.mode, problem, keys.replace('\n', " "))
    }

    const IDLE: &str = r#""state":"done","status":"idle","pid":1"#;
    const BUSY: &str = r#""state":"working","status":"busy","pid":1"#;

    #[test]
    fn presses_the_key_until_it_is_there() {
        let (mode, problem, keys) = try_switch(IDLE, "accept plan auto manual", Mode::Manual);
        assert_eq!((mode, &*problem, &*keys), (Some(Mode::Manual), "", "accept plan auto "));
        let (mode, problem, keys) = try_switch(BUSY, "manual accept plan", Mode::AcceptEdits);
        assert_eq!((mode, &*problem, &*keys), (Some(Mode::AcceptEdits), "", "manual "));
    }

    #[test]
    fn says_when_a_mode_is_not_offered() {
        let (mode, problem, keys) = try_switch(IDLE, "manual accept plan", Mode::Auto);
        assert_eq!((mode, &*keys), (Some(Mode::Manual), "manual accept plan "));
        assert!(problem.contains("does not offer auto mode"), "{problem}");
    }

    #[test]
    fn takes_no_detour_while_it_works() {
        let (mode, problem, keys) = try_switch(BUSY, "accept plan auto manual", Mode::Manual);
        assert_eq!((mode, &*keys), (Some(Mode::AcceptEdits), ""));
        assert!(problem.contains("pass through auto mode"), "{problem}");
    }

    #[test]
    fn never_presses_the_key_on_a_question() {
        let waiting = r#""state":"blocked","status":"waiting","waitingFor":"permission prompt","pid":1"#;
        let (mode, problem, keys) = try_switch(waiting, "ask", Mode::Plan);
        assert_eq!((mode, &*keys), (None, ""));
        assert!(problem.contains("Answer it first"), "{problem}");
        // It can begin to ask after it was listed.
        let (mode, problem, keys) = try_switch(IDLE, "manual ask", Mode::Plan);
        assert_eq!((mode, &*keys), (Some(Mode::Manual), "manual "));
        assert!(problem.contains("did not switch"), "{problem}");
    }

    #[test]
    fn a_stopped_agent_stays_stopped() {
        let (mode, problem, keys) = try_switch(r#""state":"stopped""#, "manual accept", Mode::AcceptEdits);
        assert_eq!((mode, &*problem, &*keys), (Some(Mode::AcceptEdits), "", "manual stop "));
    }
}
