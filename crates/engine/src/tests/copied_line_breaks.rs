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

#[test]
fn a_tracked_cut_of_two_paragraphs_pasted_as_one_with_a_line_break_is_not_a_move() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "text.insert", json!({"text": "one"}));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "text.insert", json!({"text": "two"}));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "text.insert", json!({"text": "three"}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 1, "off": 3}}));
    run(&mut s, "edit.cut", json!({}));
    run(&mut s, "caret.docEnd", json!({}));
    // The same characters, but one paragraph with a manual line break.
    let mut frag = s.clipboard.clone().unwrap();
    frag.blocks = wordcraft_doc::edit::Fragment::from_text(&s.clipboard_text.replace('\n', "\u{B}")).blocks;
    crate::cmd::paste::insert_as_is(&mut s, frag).unwrap();
    assert!(s.doc.revisions.iter().all(|r| r.move_name.is_none()), "{:?}", s.doc.revisions);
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

#[test]
fn an_address_copied_with_a_line_break_is_lines_on_an_envelope_and_a_label() {
    let (_, text) = copied();
    let text = text.split('\n').next().unwrap().to_string();
    assert!(text.contains('\u{B}'));
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "mailings.envelopes", json!({"delivery": text, "return": text}));
    let lines: Vec<String> = paragraphs(&s).into_iter().filter(|l| !l.is_empty()).collect();
    assert_eq!(lines, ["one", "two", "one", "two"]);
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "mailings.labels", json!({"text": text}));
    let all = s.doc.plain_text(StoryRef::Body);
    assert!(!all.contains('\u{B}'), "{all:?}");
    assert!(all.contains("one") && all.contains("two") && !all.contains("onetwo"), "{all:?}");
}

#[test]
fn a_document_property_with_a_pasted_line_break_is_as_if_typed_with_a_line_feed() {
    let saved = |title: &str| {
        let mut s = Session::new(wordcraft_doc::Document::new());
        run(&mut s, "file.properties", json!({"title": title, "keywords": title, "custom": {"Note": title}}));
        let bytes = crate::io::save_bytes("p.docx", &s.doc).unwrap();
        let doc = crate::io::open_bytes("p.docx", &bytes).unwrap();
        (doc.core.title, doc.core.keywords, doc.custom_props.iter().map(|p| p.value.clone()).collect::<Vec<_>>())
    };
    let pasted = saved("Annual\u{B}Report");
    assert_eq!(pasted, saved("Annual\nReport"));
    assert!(pasted.0.contains("Annual") && pasted.0.contains("Report") && !pasted.0.contains("AnnualReport"), "{:?}", pasted.0);
}

#[test]
fn alt_text_with_a_pasted_line_break_has_a_line_feed() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "insert.table", json!({"rows": 1, "cols": 1}));
    run(&mut s, "table.altText", json!({"title": "a\u{B}b", "text": "c\u{B}d"}));
    let t = s.doc.body.iter().find_map(|b| if let wordcraft_doc::Block::Table(t) = &**b { Some(t.clone()) } else { None }).unwrap();
    assert_eq!((t.props.caption.as_deref(), t.props.description.as_deref()), (Some("a\nb"), Some("c\nd")));
    run(&mut s, "insert.shape", json!({"kind": "ellipse"}));
    run(&mut s, "object.altText", json!({"text": "x\u{B}y", "title": "p\u{B}q"}));
    let (_, o) = crate::cmd::objects::selected(&s).unwrap();
    assert_eq!((o.alt_text(), o.frame().map(|f| f.2.alt.title.as_str())), ("x\ny", Some("p\nq")));
}

#[test]
fn keep_text_only_of_the_web_apps_copy_keeps_line_breaks() {
    for (id, params) in [("edit.pasteText", json!({})), ("edit.pasteSpecial", json!({"as": "text"}))] {
        let (mut s, text) = copied();
        let mut params = params;
        params["text"] = json!(text.replace('\u{B}', "\n"));
        params["privateClipboard"] = json!(true);
        run(&mut s, "caret.docEnd", json!({}));
        run(&mut s, "text.newParagraph", json!({}));
        run(&mut s, id, params);
        assert_eq!(paragraphs(&s).split_off(2), ["one\ntwo", "three"], "{id}");
    }
}

#[test]
fn a_tracked_cut_pasted_with_merge_formatting_into_a_symbol_font_is_still_a_move() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "text.insert", json!({"text": "Hello world. Next"}));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "format.font", json!({"name": "Wingdings"}));
    run(&mut s, "text.insert", json!({"text": "abc"}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 12}}));
    run(&mut s, "edit.cut", json!({}));
    run(&mut s, "caret.docEnd", json!({}));
    // The merge is made before the paste is taken for a move, as Merge Formatting does it.
    let mut frag = s.clipboard.clone().unwrap();
    crate::cmd::paste::merge_formatting(&s, &mut frag);
    assert_ne!(frag.clipboard_text(), s.clipboard_text, "the symbol font changes the clipboard text");
    crate::cmd::paste::insert_as_is(&mut s, frag).unwrap();
    let moved = s.doc.revisions.iter().filter(|r| r.move_name.is_some()).count();
    assert_eq!(moved, 2, "{:?}", s.doc.revisions);
}
