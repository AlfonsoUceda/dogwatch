use super::*;
use crate::changes::Kind;

fn file(path: &str, lines: &[&str]) -> FileChange {
    let mut number = 0;
    let lines = lines.iter().map(|line| {
        let (sign, text) = line.split_at(1);
        number += usize::from(sign != "-");
        match sign {
            "-" => DiffLine::Removed(text.into()),
            "+" => DiffLine::Added(number, text.into()),
            _ => DiffLine::Same(number, text.into()),
        }
    });
    FileChange { path: path.into(), kind: Kind::Changed, lines: lines.collect(), ..Default::default() }
}

fn changes(files: &[FileChange]) -> Changes {
    Changes { files: files.to_vec(), ..Default::default() }
}

fn comment(on: Anchor, text: &str) -> Comment {
    Comment { agent: "a".into(), on, text: text.into(), draft: false }
}

#[test]
fn names_the_place_of_lines() {
    let f = file("a.rs", &[" one", "-two", "+2", "+3", "-four"]);
    assert_eq!(place(&f, &(0..1)), "line 1");
    assert_eq!(place(&f, &(1..4)), "lines 2 to 3");
    assert_eq!(place(&f, &(1..2)), "removed before line 2");
    assert_eq!(place(&f, &(4..5)), "removed after line 3");
    assert_eq!(place(&file("b.rs", &["-gone"]), &(0..1)), "removed");
}

#[test]
fn comments_stay_with_their_code() {
    let old = file("a.rs", &[" {", "+let a = 1;", " }", " {", "+let b = 2;", " }"]);
    let mut b = Anchor::new(&old, 4..5);
    let mut bracket = Anchor::new(&old, 5..6);
    // Lines were added above, and the agent committed.
    let new = file("a.rs", &["+use x;", "+", " {", "+let a = 1;", " }", " {", " let b = 2;", " }"]);
    b.follow(&changes(std::slice::from_ref(&new)));
    bracket.follow(&changes(&[new]));
    assert_eq!((b.at, b.place().as_str(), b.lost), (6, "line 7", false));
    assert_eq!((bracket.at, bracket.lost), (7, false));

    // A bracket with nothing around it that agrees is another one.
    let other = changes(&[file("a.rs", &["+while x {", "+y()", " }", "+z()"])]);
    bracket.follow(&other);
    b.follow(&other);
    assert!(bracket.lost && b.lost);
    assert_eq!(b.find(&other), Some((0, 3..4)));
    assert_eq!(b.place(), "line 7 before you changed it again");

    // The code can come back, under another name.
    let back = FileChange { from: Some("a.rs".into()), ..file("b.rs", &["+let b = 2;"]) };
    b.follow(&changes(&[back]));
    assert_eq!((b.path.as_str(), b.place().as_str()), ("b.rs", "line 1"));
    b.follow(&changes(&[]));
    assert!(b.lost && b.find(&changes(&[])).is_none());
}

#[test]
fn the_message_has_the_code_of_each_comment() {
    let f = file("a.rs", &[" fn a() {", "-  old", "+  new"]);
    let text =
        message(&[comment(Anchor::new(&f, 1..3), " Why?\nTell me. "), comment(Anchor::new(&f, 0..1), "B")]);
    let expected = "I have some comments on your changes.\n\n\
        a.rs, line 2:\n> -   old\n> +   new\nWhy?\nTell me.\n\n\
        a.rs, line 1:\n>   fn a() {\nB";
    assert_eq!(text, expected);

    let long: Vec<String> = (0..25).map(|n| format!("+{n}")).collect();
    let long = file("b.rs", &long.iter().map(String::as_str).collect::<Vec<_>>());
    let text = message(&[comment(Anchor::new(&long, 0..25), "Too long")]);
    assert!(text.starts_with("I have a comment on your changes.\n\nb.rs, lines 1 to 25:\n> + 0\n"), "{text}");
    assert!(text.ends_with("> + 19\n> … 5 more lines\nToo long"), "{text}");
}
