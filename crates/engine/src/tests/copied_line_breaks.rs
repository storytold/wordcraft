//! The plain text of a copy tells manual line breaks (Shift+Enter) from paragraph marks (#3383).

use serde_json::{Value, json};
use wordcraft_doc::StoryRef;

use crate::Session;

fn run(s: &mut Session, id: &str, v: Value) -> Value {
    s.run(id, &v).unwrap_or_else(|e| panic!("{id}: {e}"))
}

/// "one", a manual line break, "two" in one paragraph, then the paragraph "three".
fn copied() -> (Session, String) {
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "text.insert", json!({"text": "one\ntwo"}));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "text.insert", json!({"text": "three"}));
    run(&mut s, "select.all", json!({}));
    let text = run(&mut s, "edit.copy", json!({}))["text"].as_str().unwrap().to_string();
    (s, text)
}

fn paragraphs(s: &Session) -> Vec<String> {
    s.doc.para_paths(StoryRef::Body).iter().map(|p| s.doc.para(StoryRef::Body, p).unwrap().text.clone()).collect()
}

#[test]
fn another_window_pastes_the_copied_text_with_its_line_breaks() {
    let (_, text) = copied();
    // As the clipboard gives it back on Linux and macOS, and on Windows.
    for text in [text.clone(), text.replace('\n', "\r\n")] {
        for id in ["edit.paste", "edit.pasteText", "edit.pasteMerge"] {
            let mut other = Session::new(wordcraft_doc::Document::new());
            run(&mut other, id, json!({"text": text}));
            assert_eq!(paragraphs(&other), ["one\ntwo", "three"], "{id} {text:?}");
        }
    }
}

#[test]
fn keep_text_only_of_the_sessions_own_copy_keeps_line_breaks() {
    for (id, params) in [("edit.pasteText", json!({})), ("edit.pasteSpecial", json!({"as": "text"}))] {
        let (mut s, _) = copied();
        run(&mut s, id, params);
        assert_eq!(paragraphs(&s), ["one\ntwo", "three"], "{id}");
    }
}

#[test]
fn a_line_break_in_a_copied_cell_does_not_split_its_row() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "insert.table", json!({"rows": 1, "cols": 2}));
    run(&mut s, "text.insert", json!({"text": "a\nb"}));
    run(&mut s, "select.all", json!({}));
    let text = run(&mut s, "edit.copy", json!({}))["text"].as_str().unwrap().to_string();
    assert!(text.starts_with("a b\t"), "{text:?}");
}

#[test]
fn a_tracked_cut_with_a_line_break_still_pastes_as_a_move() {
    let (mut s, _) = copied();
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 7}}));
    run(&mut s, "edit.cut", json!({}));
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "edit.paste", json!({}));
    let moved = s.doc.revisions.iter().filter(|r| r.move_name.is_some()).count();
    assert_eq!(moved, 2, "the cut and the paste are the two ends of one move: {:?}", s.doc.revisions);
}
