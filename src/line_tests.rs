use super::*;

#[test]
fn messages_outlive_dogwatch_and_go_to_one_of_two() {
    let dir = tempfile::tempdir().unwrap();
    let folder = Some(dir.path().join("waiting"));
    let mut one = Line::open(folder.clone());
    one.put("s1", "Add a test\n\nand the docs").unwrap();
    let mut two = Line::open(folder.clone());
    assert_eq!(two.get("s1").unwrap().text, "Add a test\n\nand the docs");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = dir.path().join("waiting/s1.txt");
        assert_eq!(fs::metadata(file).unwrap().permissions().mode() & 0o777, 0o600);
    }

    assert!(one.hold("s1"));
    assert!(!two.hold("s1"));
    one.release("s1", None);
    // A change that the other one has not seen yet must not go out as it was.
    one.put("s1", "Only the docs").unwrap();
    assert!(!two.hold("s1"));
    two.refresh();
    assert!(two.hold("s1"));
    two.remove("s1");
    one.refresh();
    assert!(one.get("s1").is_none());
    assert!(Line::open(folder).waiting.is_empty());
}

#[test]
fn a_message_that_cannot_be_saved_waits_all_the_same() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("file"), "").unwrap();
    let mut line = Line::open(Some(dir.path().join("file/waiting")));
    assert!(line.put("s1", "Go on").is_err());
    line.refresh();
    assert!(line.hold("s1"));
    // No name leads out of the folder.
    let line = Line::open(Some(dir.path().into()));
    assert!(line.file("../s1").is_none() && line.file("").is_none());
}

#[test]
fn a_message_that_came_in_the_place_of_a_sent_one_stays() {
    let dir = tempfile::tempdir().unwrap();
    let mut line = Line::open(Some(dir.path().into()));
    line.put("s1", "First").unwrap();
    assert!(line.hold("s1"));
    fs::write(dir.path().join("s1.txt"), "Second").unwrap();
    line.remove("s1");
    line.refresh();
    assert_eq!(line.get("s1").unwrap().text, "Second");
}
