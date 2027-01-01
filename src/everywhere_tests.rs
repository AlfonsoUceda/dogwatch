use super::*;

/// Settings as people write them: lists on one line, an odd order, numbers with a zero.
const OWN: [&str; 6] = [
    "{}\n",
    "{\n  \"model\": \"opus\",\n  \"permissions\": {\"allow\": [\"Bash(ls)\", \"Read\"]},\n  \"a\": 1.0\n}\n",
    "{\"z\":1,\"hooks\":{\"Stop\":[{\"hooks\":[{\"type\":\"command\",\"command\":\"say done\"}]}]},\"b\":2}",
    "{\n\t\"hooks\": {\n\t\t\"PermissionRequest\": [\n\t\t\t{ \"matcher\": \"Bash\", \"hooks\": [] }\n\t\t]\n\t}\n}",
    "{\n    \"env\": { \"hooks\": \"é\" },\n    \"hooks\": {\n        \"Stop\": []\n    }\n}\n",
    r#"{"hooks": {"PermissionRequest": [{"hooks": [{"type": "command", "command": "/x/check"}]}]}}"#,
];

#[test]
fn changes_nothing_else_in_the_settings() {
    for own in OWN {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, own).unwrap();
        assert_eq!(state(&path).unwrap(), State::Off);
        turn_on(&path).unwrap();
        let on = fs::read_to_string(&path).unwrap();
        assert_eq!(state(&path).unwrap(), State::On, "{on}");
        // Twice is the same as once.
        turn_on(&path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), on);
        // All that was there still is, and in the same words.
        let (before, mut after) = (parse(own).unwrap(), parse(&on).unwrap());
        after["hooks"][EVENT].as_array_mut().unwrap().remove(0);
        for (key, value) in before.as_object().unwrap().iter().filter(|(key, _)| *key != "hooks") {
            assert_eq!(&after[key], value);
        }
        for (event, groups) in before["hooks"].as_object().into_iter().flatten() {
            assert_eq!(&after["hooks"][event], groups);
        }
        turn_off(&path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), own);
    }
}

#[test]
fn looks_like_the_rest_of_the_file() {
    let hook = json!({"command": "dogwatch", "args": ["hook"]});
    let added = add("{\n    \"model\": \"opus\"\n}\n", &hook).unwrap();
    let wanted = r#"{
    "hooks": {
        "PermissionRequest": [
            {
                "hooks": [
                    {
                        "args": [
                            "hook"
                        ],
                        "command": "dogwatch"
                    }
                ]
            }
        ]
    },
    "model": "opus"
}
"#;
    assert_eq!(added, wanted);
}

#[test]
fn replaces_the_hook_of_an_older_dogwatch_and_keeps_its_neighbours() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let other = r#"{"type": "command", "command": "/x/check"}"#;
    let old =
        r#"{"type": "command", "command": "/old/dogwatch", "args": ["hook", "/tmp/dogwatch/requests"]}"#;
    fs::write(&path, format!(r#"{{"hooks": {{"PermissionRequest": [{{"hooks": [{other}, {old}]}}]}}}}"#))
        .unwrap();
    assert_eq!(state(&path).unwrap(), State::Other("/old/dogwatch".into()));
    assert!(describe(&path).unwrap_err().to_string().contains("/old/dogwatch"));
    turn_on(&path).unwrap();
    assert_eq!(state(&path).unwrap(), State::On);
    assert!(!fs::read_to_string(&path).unwrap().contains("/old/"));
    turn_off(&path).unwrap();
    let left = format!(r#"{{"hooks": {{"PermissionRequest": [{{"hooks": [{other}]}}]}}}}"#);
    assert_eq!(fs::read_to_string(&path).unwrap(), left);
}

#[test]
fn leaves_settings_alone_that_it_cannot_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    for broken in [
        "{\"a\": 1,}",
        "[]",
        "{\"hooks\": 3}",
        "{\"hooks\": null}",
        "{\"hooks\": {\"PermissionRequest\": 1}}",
    ] {
        fs::write(&path, broken).unwrap();
        assert!(turn_on(&path).is_err(), "{broken}");
        assert_eq!(fs::read_to_string(&path).unwrap(), broken);
    }
}

#[cfg(unix)]
#[test]
fn keeps_a_link_and_who_can_read_the_file() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    let (real, link) = (dir.path().join("dotfiles.json"), dir.path().join("settings.json"));
    fs::write(&real, "{}\n").unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o644)).unwrap();
    symlink(&real, &link).unwrap();
    turn_on(&link).unwrap();
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    assert_eq!(state(&real).unwrap(), State::On);
    assert_eq!(fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o644);
}
