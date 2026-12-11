//! #6193: lines copied from a page whose style sheet keeps line feeds (`white-space: pre-wrap`)
//! stay separate lines. Firefox copies the HTML without that style; the payloads here have the
//! shape it writes.

use serde_json::json;
use wordcraft_doc::{Document, StoryRef};

use crate::Session;

/// The text of a new document after `command` pasted `html` and the plain text of the same copy.
fn pasted(command: &str, text: &str, html: &str) -> String {
    let mut s = Session::new(Document::new());
    let mut params = json!({"text": text, "html": html, "privateClipboard": false});
    if command == "edit.pasteSpecial" {
        params["as"] = json!("html");
    }
    s.run(command, &params).unwrap();
    s.doc.plain_text(StoryRef::Body)
}

#[test]
fn every_html_paste_keeps_the_line_breaks_the_plain_text_has() {
    let text = "A long title\nover two & more\n\nlines";
    let html = "<p class=\"t\">A <b>long</b> title\n<i>over two</i> &amp; more\n\nlines</p>";
    for command in ["edit.paste", "edit.pasteMerge", "edit.pasteNestedTable", "edit.pasteSpecial"] {
        assert_eq!(pasted(command, text, html), text, "{command}");
    }
}

#[test]
fn line_feeds_of_the_page_source_stay_spaces_beside_kept_ones() {
    let text = "wrapped in source\n\nkept\nline";
    let html = "<p>wrapped\n  in source</p>\n<p class=\"t\">kept\nline</p>";
    assert_eq!(pasted("edit.paste", text, html), "wrapped in source\nkept\nline");
}

#[test]
fn html_source_copied_as_text_is_not_its_own_plain_text() {
    let mut s = Session::new(Document::new());
    s.run("edit.pasteSpecial", &json!({"as": "html", "text": "<p>\nwrapped\nsource\n</p>"})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "wrapped source");
}
