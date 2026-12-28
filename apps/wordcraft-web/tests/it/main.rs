//! Native checks of the browser-free parts of the web app.

#[path = "../../src/web/local_font_status.rs"]
mod local_font_status;

use local_font_status::{LocalFontStatus, local_font_status};

#[test]
fn only_a_fully_examined_duplicate_list_is_all_available() {
    // Every listed font looked at, each already available.
    assert_eq!(local_font_status(5, 5, 0, 0), LocalFontStatus::AllAvailable);
    // A limit stopped the scan after a prefix of duplicates: the rest were never looked at.
    assert_eq!(local_font_status(5, 3, 0, 0), LocalFontStatus::NoneLoaded);
}

#[test]
fn skipped_fonts_are_not_all_available_but_a_loaded_font_is_reported() {
    assert_eq!(local_font_status(5, 5, 0, 1), LocalFontStatus::NoneLoaded);
    assert_eq!(local_font_status(5, 3, 2, 1), LocalFontStatus::Loaded(2));
}

#[test]
fn empty_browser_font_list_is_not_all_available() {
    assert_eq!(local_font_status(0, 0, 0, 0), LocalFontStatus::NoneFound);
}

#[path = "../../src/web/caret_line.rs"]
mod caret_line;

#[test]
fn the_live_line_follows_soft_breaks_and_leaves_the_document_with_focus() {
    use serde_json::json;
    use wordcraft_engine::Session;
    let mut s = Session::new(wordcraft_doc::Document::from_text("First"));
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("text.lineBreak", &json!({})).unwrap();
    s.run("text.insert", &json!({"text":"Second"})).unwrap();
    let mut line = caret_line::CaretLine::default();
    assert_eq!(line.update(&mut s, false), None);
    assert_eq!(line.update(&mut s, true).as_deref(), Some("Second"));
    s.run("caret.left", &json!({})).unwrap();
    assert_eq!(line.update(&mut s, true), None, "no repeat within one line");
    s.run("caret.docStart", &json!({})).unwrap();
    assert_eq!(line.update(&mut s, true).as_deref(), Some("First"));
    assert_eq!(line.update(&mut s, false).as_deref(), Some(""));
    assert_eq!(line.update(&mut s, true).as_deref(), Some("First"));
}

#[test]
fn the_live_line_tracks_hidden_text_and_document_changes_at_the_same_position() {
    use serde_json::json;
    use wordcraft_engine::Session;
    let mut s = Session::new(wordcraft_doc::Document::from_text("Blue green"));
    s.run("select.text", &json!({"text":"green"})).unwrap();
    s.run("format.set", &json!({"props":{"hidden":true}})).unwrap();
    s.run("caret.docStart", &json!({})).unwrap();
    let mut line = caret_line::CaretLine::default();
    assert_eq!(line.update(&mut s, true).as_deref(), Some("Blue"));
    s.set_document(wordcraft_doc::Document::from_text("Other"));
    assert_eq!(line.update(&mut s, true).as_deref(), Some("Other"));
}
