//! The plain text of a copy tells manual line breaks (Shift+Enter) from paragraph marks (#3383).

use serde_json::{Value, json};
use wordcraft_doc::{Document, StoryRef};

use crate::Session;

fn run(s: &mut Session, id: &str, v: Value) -> Value {
    s.run(id, &v).unwrap_or_else(|e| panic!("{id}: {e}"))
}

/// "one", a manual line break, "two" in one paragraph, then the paragraph "three", copied.
fn copied() -> (Session, String) {
    let mut s = Session::new(Document::new());
    run(&mut s, "text.insert", json!({"text": "one\ntwo"}));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "text.insert", json!({"text": "three"}));
    run(&mut s, "select.all", json!({}));
    let text = run(&mut s, "edit.copy", json!({}))["text"].as_str().unwrap().to_string();
    assert_eq!(text, "one\u{B}two\nthree");
    (s, text)
}

#[test]
fn pasting_the_sessions_own_copy_keeps_its_line_breaks() {
    // The web app's clipboard has a line feed for the vertical tab.
    let web = copied().1.replace('\u{B}', "\n");
    for (id, params) in [
        ("edit.pasteText", json!({})),
        ("edit.pasteSpecial", json!({"as": "text"})),
        ("edit.paste", json!({"text": web})),
        ("edit.pasteText", json!({"text": web})),
        ("edit.pasteSpecial", json!({"as": "text", "text": web})),
    ] {
        let (mut s, _) = copied();
        run(&mut s, "caret.docEnd", json!({}));
        run(&mut s, "text.newParagraph", json!({}));
        run(&mut s, id, params.clone());
        let paras: Vec<_> = s.doc.para_paths(StoryRef::Body).iter().map(|p| s.doc.para(StoryRef::Body, p).unwrap().text.clone()).collect();
        assert_eq!(paras[2..], ["one\ntwo", "three"], "{id} {params}");
    }
    let (s, _) = copied();
    let own = |text: &str| crate::cmd::paste::matches_session_clipboard(&s, &json!({"text": text, "html": s.clipboard_html}));
    assert!(own(&web) && !own(&web.replace("one", "uno")));
}

#[test]
fn a_line_break_in_a_copied_cell_does_not_split_its_row() {
    let mut s = Session::new(Document::new());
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
    assert_eq!(s.doc.revisions.iter().filter(|r| r.move_name.is_some()).count(), 2, "{:?}", s.doc.revisions);
}
