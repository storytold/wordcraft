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

/// The lines of a comment, after saving as .docx and opening again.
fn saved_comment_lines(s: &Session, id: u32) -> Vec<String> {
    let bytes = crate::io::save_bytes("c.docx", &s.doc).unwrap();
    let doc = crate::io::open_bytes("c.docx", &bytes).unwrap();
    let part = doc.comments[&id].part;
    doc.plain_text(StoryRef::Part(part)).split('\n').map(str::to_string).collect()
}

#[test]
fn a_comment_keeps_a_pasted_line_break_through_a_docx_save() {
    let (mut s, text) = copied();
    assert!(text.contains('\u{B}'), "the copy writes the break as a vertical tab: {text:?}");
    let first = text.split('\n').next().unwrap().to_string();
    run(&mut s, "select.all", json!({}));
    let id = run(&mut s, "review.newComment", json!({"text": first}))["id"].as_u64().unwrap() as u32;
    assert_eq!(saved_comment_lines(&s, id), ["one", "two"], "new comment");
    let reply = run(&mut s, "review.reply", json!({"id": id, "text": first}))["id"].as_u64().unwrap() as u32;
    assert_eq!(saved_comment_lines(&s, reply), ["one", "two"], "reply");
    run(&mut s, "review.editComment", json!({"id": id, "text": "x\u{B}y\u{B}z"}));
    assert_eq!(saved_comment_lines(&s, id), ["x", "y", "z"], "edit");
}

#[test]
fn a_comment_edit_over_the_line_limit_is_refused_not_cut() {
    let (mut s, _) = copied();
    let id = run(&mut s, "review.newComment", json!({"text": "keep"}))["id"].as_u64().unwrap() as u32;
    let long = "x\u{B}".repeat(10_000) + "tail";
    assert!(s.run("review.editComment", &json!({"id": id, "text": long})).is_err(), "the lines past the limit would be dropped");
    assert_eq!(saved_comment_lines(&s, id), ["keep"]);
}

#[test]
fn the_web_apps_line_feed_copy_is_still_the_sessions_own() {
    let (mut s, text) = copied();
    let web = text.replace('\u{B}', "\n");
    assert_ne!(web, text);
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "text.newParagraph", json!({}));
    let html = s.clipboard_html.clone();
    assert!(crate::cmd::paste::matches_session_clipboard(&s, &json!({"text": web, "html": html, "privateClipboard": true})));
    run(&mut s, "edit.paste", json!({"text": web, "privateClipboard": true}));
    let pasted: Vec<_> = paragraphs(&s).split_off(2);
    assert_eq!(pasted, ["one\ntwo", "three"], "the formatted copy, not three paragraphs");
    // A paste of text that is not the copy is not taken for it.
    assert!(!crate::cmd::paste::matches_session_clipboard(&s, &json!({"text": web.replace("one", "uno")})));
}
