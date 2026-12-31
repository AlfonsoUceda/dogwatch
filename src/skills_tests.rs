use super::*;

fn skill(name: &str) -> Skill {
    Skill { name: name.into(), ..Default::default() }
}

fn names<'a>(skills: impl IntoIterator<Item = &'a Skill>) -> Vec<&'a str> {
    skills.into_iter().map(|s| s.name.as_str()).collect()
}

#[test]
fn keeps_the_commands_that_can_start_an_agent() {
    let output = br#"{"type":"system","subtype":"ui_invalidate"}
{"type":"control_response","response":{"subtype":"success","response":{"commands":[
{"name":"clear","description":"Start over","argumentHint":"","builtin":true},
{"name":"code-review","description":"Long","menuDescription":"Review","argumentHint":"[pr]","builtin":true},
{"name":"init","description":"Write CLAUDE.md","argumentHint":"","builtin":true},
{"name":"fix-issue","description":"Fix\n an issue (project)","argumentHint":"[issue]","new":1}]}}}"#;
    let mut lines = output.splitn(2, |b| *b == b'\n');
    let (first, second) = (lines.next().unwrap(), lines.next().unwrap());
    let second: Vec<u8> = second.iter().copied().filter(|b| *b != b'\n').collect();
    let skills = parse(&[first, b"\n", &second].concat()).unwrap();
    assert_eq!(names(&skills), ["fix-issue", "code-review", "init"]);
    assert_eq!(skills[0].description, "Fix an issue (project)");
    assert_eq!((skills[1].description.as_str(), skills[1].argument_hint.as_str()), ("Review", "[pr]"));
    assert!(parse(b"Error: unknown option").is_err());
}

#[test]
fn better_matches_come_first() {
    let skills = ["my-review", "review-all", "review", "deploy"].map(skill);
    assert_eq!(names(matching(&skills, "Review")), ["review", "review-all", "my-review"]);
    assert_eq!(matching(&skills, "").len(), 4);
    assert_eq!(typing("/rev"), Some("rev"));
    assert_eq!(typing("/review 12"), None);
    assert_eq!(typing("see /review"), None);
    assert_eq!(named(&skills, "/review 12").unwrap().name, "review");
    assert!(named(&skills, "/rev").is_none());
}

#[test]
fn looks_in_the_project_up_to_its_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let shop = tmp.path().join("shop");
    let web = shop.join("web/app");
    for dir in [tmp.path().join(".claude"), shop.join(".git"), shop.join(".claude"), web.join(".claude")] {
        fs::create_dir_all(dir).unwrap();
    }
    assert_eq!(folders(&web), [web.clone(), shop.clone()]);

    let settings = r#"{"skillOverrides":{"deploy":"off","notes":"name-only"}}"#;
    fs::write(shop.join(".claude/settings.json"), settings).unwrap();
    let off = |name| is_off(&folders(&web), &skill(name));
    assert!(off("deploy") && !off("notes") && !off("other"));

    // `shop:notes` is only the name of a second `notes`, and `db:notes` is a name of its own.
    let skills = ["notes", "shop:notes", "db:notes", "shop:only"].map(skill).to_vec();
    assert_eq!(names(&without_clashes(skills, &folders(&web))), ["notes", "db:notes", "shop:only"]);
}

/// The project must not get to run anything just because its skills are listed.
#[cfg(unix)]
#[test]
fn runs_claude_outside_of_the_project() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let (neutral, shop) = (root.join("neutral"), root.join("shop"));
    fs::create_dir_all(shop.join(".claude")).unwrap();
    fs::create_dir_all(&neutral).unwrap();
    let claude = root.join("claude");
    let script = r#"#!/bin/sh
{ pwd; cat; printf '\n%s ' "$@"; } > "$(dirname "$0")/log"
echo '{"type":"control_response","response":{"response":{"commands":[{"name":"deploy"}]}}}'
"#;
    fs::write(&claude, script).unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(names(&list(&claude, &neutral, &shop).unwrap()), ["deploy"]);
    let log = fs::read_to_string(root.join("log")).unwrap();
    assert!(log.starts_with(&format!("{}\n{REQUEST}", neutral.display())), "{log}");
    assert!(log.contains("disableAllHooks") && log.contains("--strict-mcp-config"), "{log}");
    assert!(log.contains(&format!("--add-dir \n{} ", shop.display())), "{log}");
}
