//! #10857: an automation edit has its own target, separate from the reader's selection.

use serde_json::json;
use wordcraft_doc::{Document, Pos, StoryRef};
use wordcraft_engine::{Selection, Session};

#[test]
fn replacement_before_a_backwards_selection_keeps_the_selected_text_through_history() {
    let mut s = Session::new(Document::from_text("old word"));
    s.sel = Selection { anchor: Pos::body(0, 8), focus: Pos::body(0, 4) };
    let before = s.sel.clone();
    let args = json!({"anchor": Pos::body(0, 3), "focus": Pos::body(0, 0), "text": "étoile"});
    let result = s.run("text.replaceRange", &args).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "étoile word");
    assert_eq!(s.selected_text(), "word");
    assert!(s.sel.anchor > s.sel.focus);
    assert_eq!(result["focus"], json!(s.sel.focus));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.sel, before);
    assert_eq!(s.doc.plain_text(StoryRef::Body), "old word");
    s.run("edit.redo", &json!({})).unwrap();
    assert_eq!(s.selected_text(), "word");
}

#[test]
fn tracked_replacement_keeps_the_reader_on_the_same_text_and_resolves_both_ways() {
    for (command, expected) in [("review.rejectAll", "old word"), ("review.acceptAll", "new word")] {
        let mut s = Session::new(Document::from_text("old word"));
        s.doc.settings.track_changes = true;
        s.sel = Selection { anchor: Pos::body(0, 4), focus: Pos::body(0, 8) };
        s.run("text.replaceRange", &json!({"anchor":{"block":0,"off":0}, "focus":{"block":0,"off":3}, "text":"new"})).unwrap();
        assert_eq!(s.selected_text(), "word");
        s.run(command, &json!({})).unwrap();
        assert_eq!(s.doc.plain_text(StoryRef::Body), expected);
    }
}

#[test]
fn inserting_at_an_explicit_position_leaves_pending_bold_at_the_readers_caret() {
    let mut s = Session::new(Document::from_text("one\ntwo"));
    s.sel = Selection::caret(Pos::body(1, 3));
    s.run("format.bold", &json!({"value":true})).unwrap();
    let at = Pos::body(0, 0);
    s.run("text.replaceRange", &json!({"anchor":at, "focus":at, "text":"X"})).unwrap();
    assert_eq!(s.sel.focus, Pos::body(1, 3));
    s.run("text.insert", &json!({"text":"Y"})).unwrap();
    let first = s.doc.para_at(&at).unwrap();
    let second = s.doc.para_at(&s.sel.focus).unwrap();
    assert_eq!(first.text, "Xone");
    assert_ne!(first.props_of_char(0).bold, Some(true));
    assert_eq!(second.text, "twoY");
    assert_eq!(second.props_of_char(3).bold, Some(true));
}

#[test]
fn inserting_at_either_edge_keeps_the_insert_outside_the_selection() {
    let mut s = Session::new(Document::from_text("word"));
    s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 4) };
    for (off, text) in [(0, "a "), (6, "!")] {
        let at = Pos::body(0, off);
        s.run("text.replaceRange", &json!({"anchor":at, "focus":at, "text":text})).unwrap();
        assert_eq!(s.selected_text(), "word");
    }
    assert_eq!(s.doc.plain_text(StoryRef::Body), "a word!");
}

#[test]
fn invalid_or_protected_targets_do_not_fall_back_to_the_caret() {
    let mut s = Session::new(Document::from_text("école"));
    s.sel = Selection::caret(Pos::body(0, "école".len()));
    let before = s.sel.clone();
    let at = Pos::body(0, 0);
    for end in [json!({"block":0,"off":1}), json!({"block":0,"off":-1}), json!({"block":4294967296u64,"off":0}), json!(Pos::body(2, 0))] {
        assert!(s.run("text.replaceRange", &json!({"anchor":at, "focus":end, "text":"X"})).is_err());
    }
    s.doc.settings.protection = Some("readOnly".into());
    assert!(s.run("text.replaceRange", &json!({"anchor":at, "focus":at, "text":"Y"})).is_err());
    assert_eq!(s.doc.plain_text(StoryRef::Body), "école");
    assert_eq!(s.sel, before);
    assert_eq!(s.undo_depth(), 0);
}
