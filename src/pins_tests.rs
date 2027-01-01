use super::*;
use crate::pins as store;
use crate::transcript::Role;

impl Screen {
    /// Opens the selected conversation and chooses a message in it.
    fn choose(&mut self, text: &str) {
        self.press(KeyCode::Enter);
        self.text();
        let id = self.app.preview.messages.iter().find(|m| m.text.contains(text)).unwrap().id;
        assert!(self.app.choose_message(id).unwrap());
    }

    fn pins(&self) -> Vec<String> {
        let saved = store::read(self.app.pins_file.as_ref().unwrap()).unwrap();
        saved.into_iter().map(|p| p.text).collect()
    }
}

fn screen(width: u16) -> Screen {
    Screen::new(width, 24, true, true)
}

#[test]
fn pins_messages_and_opens_them_in_their_conversation() {
    let mut s = screen(80);
    s.press(KeyCode::Char('m'));
    assert!(s.text().contains("No pinned messages yet."));
    s.press(KeyCode::Esc);

    s.choose("rounded again");
    assert!(s.text().contains("m pin"));
    s.press(KeyCode::Char('m'));
    let text = s.text();
    assert!(text.contains("Pinned. Press m") && text.contains("│▌pinned Each line is rounded"), "{text}");
    s.press(KeyCode::Esc);
    while s.app.reading {
        s.press(KeyCode::Esc);
    }
    s.press(KeyCode::Char('h'));
    s.press(KeyCode::End);
    assert_eq!(s.app.current().unwrap().key, "currency");
    s.choose("after the discount");
    s.press(KeyCode::Char('m'));
    assert_eq!(s.pins().len(), 2);
    while s.app.reading {
        s.press(KeyCode::Esc);
    }

    // The latest pin comes first, and both show where they are from.
    s.press(KeyCode::Char('m'));
    let text = s.text();
    let order = ["I moved Rounding", "Fix currency totals  ", "Each line is rounded", "fix-refund-rounding "];
    let at: Vec<_> = order.iter().map(|t| text.find(t).unwrap_or_else(|| panic!("{t}\n{text}"))).collect();
    assert!(text.contains("│▌pinned I moved Rounding"), "{text}");
    assert!(at.is_sorted() && text.contains("2 pinned messages"), "{text}");
    assert_eq!(s.app.chosen_message().unwrap().text, "I moved Rounding after the discount.");
    s.press(KeyCode::Down);
    assert!(s.app.chosen_message().unwrap().text.starts_with("Each line"));
    assert!(s.text().contains("Refunds are a cent off"));

    // It asks first, because the message can be the last copy.
    s.press(KeyCode::Char('x'));
    assert!(s.text().contains("Unpin this message?"));
    s.press(KeyCode::Char('n'));
    assert_eq!(s.pins().len(), 2);
    s.press(KeyCode::Char('x'));
    s.press(KeyCode::Char('y'));
    assert_eq!(s.pins(), ["I moved Rounding after the discount."]);
    s.press(KeyCode::Enter);
    s.press(KeyCode::Char('m'));
    assert!(s.pins().is_empty() && !s.app.reading);
    s.press(KeyCode::Esc);
    assert!(s.app.history && !s.app.pinned);
}

#[test]
fn only_messages_of_claude_can_be_pinned() {
    let mut s = screen(80);
    s.choose("Refunds are a cent off");
    assert!(!s.text().contains("m pin"));
    s.press(KeyCode::Char('m'));
    assert!(s.text().contains("Only Claude's messages can be pinned."));
    assert!(s.pins().is_empty());
}

#[test]
fn a_pin_outlives_its_conversation_and_the_index() {
    let mut s = screen(100);
    s.choose("Tests pass");
    s.press(KeyCode::Char('m'));
    while s.app.reading {
        s.press(KeyCode::Esc);
    }
    let root = s._dir.path().to_path_buf();
    let open = |name: &str| {
        let mut index = Index::open(&root.join(name), &root.join("projects")).unwrap();
        index.refresh().unwrap();
        index
    };
    // A new index gives messages other ids.
    fs::write(root.join("projects/p/aaa.jsonl"), fs::read(root.join("projects/p/currency.jsonl")).unwrap())
        .unwrap();
    s.app.index = open("new.db");
    s.app.reload().unwrap();
    assert!(s.text().contains("pinned Tests pass"));
    s.press(KeyCode::Char('m'));
    assert_eq!(s.app.chosen_message().unwrap().text, "Tests pass. Pushing the branch.");

    fs::remove_file(root.join("projects/p/refund.jsonl")).unwrap();
    s.app.index = open("new.db");
    s.app.reload().unwrap();
    let text = s.text();
    assert!(text.contains("only the pin is left") && text.contains("pinned Tests pass"), "{text}");
    s.press(KeyCode::Enter);
    assert!(!s.text().contains("r continue"));
    s.press(KeyCode::Char('m'));
    assert!(s.text().contains("Unpin this message?"));
    s.press(KeyCode::Char('y'));
    assert!(s.pins().is_empty() && s.text().contains("No pinned messages yet."));
}

#[test]
fn messages_that_say_the_same_are_told_apart() {
    let mut s = screen(80);
    let path = s._dir.path().join("projects/p/refund.jsonl");
    let twice = fs::read_to_string(&path).unwrap().repeat(2);
    fs::write(&path, twice).unwrap();
    s.app.index.refresh().unwrap();
    s.app.reload().unwrap();
    s.press(KeyCode::Enter);
    let same = |s: &Screen| -> Vec<i64> {
        let same = s.app.preview.messages.iter().filter(|m| m.role == Role::Assistant);
        same.filter(|m| m.text.starts_with("Tests pass")).map(|m| m.id).collect()
    };
    let ids = same(&s);
    assert_eq!(ids.len(), 2);
    s.app.choose_message(ids[1]).unwrap();
    s.press(KeyCode::Char('m'));
    assert_eq!(s.app.preview.pinned, [ids[1]]);
}

#[test]
fn a_damaged_file_is_left_alone() {
    let mut s = screen(80);
    let path = s.app.pins_file.clone().unwrap();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "not json\n").unwrap();
    s.choose("Tests pass");
    s.press(KeyCode::Char('m'));
    assert!(s.text().contains("could not read"));
    assert_eq!(fs::read_to_string(&path).unwrap(), "not json\n");
}
