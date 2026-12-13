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
fn words_that_come_twice_are_matched_in_their_own_place() {
    // The second one has the line break, after a paragraph or a `<pre>` with the same words.
    let html = "<p>same words</p><p class=\"t\">same\nwords</p>";
    assert_eq!(pasted("edit.paste", "same words\n\nsame\nwords", html), "same words\nsame\nwords");
    let html = "<pre>same words</pre><p class=\"t\">same\nwords</p>";
    assert_eq!(pasted("edit.paste", "same words\n\nsame\nwords", html), "same words\nsame\nwords");
    // Only the `<pre>` has it: the line feed after it wraps the page's source.
    let html = "<pre>same\nwords</pre><p>same\nwords</p>";
    let got = pasted("edit.paste", "same\nwords\n\nsame words", html);
    assert!(got.ends_with("\nsame words"), "{got:?}");
}

#[test]
fn plain_text_with_crlf_keeps_its_line_breaks() {
    let text = "wrapped in source\r\n\r\nkept\r\nline";
    let html = "<p>wrapped\nin source</p><p class=\"t\">kept\nline</p>";
    assert_eq!(pasted("edit.paste", text, html), "wrapped in source\nkept\nline");
}

#[test]
fn plain_text_over_the_paste_limit_is_not_compared() {
    let text = format!("kept\nline{}", " ".repeat(crate::cmd::paste::MAX_PASTE_BYTES));
    assert_eq!(pasted("edit.paste", &text, "<p>kept\nline</p>"), "kept line");
}

#[test]
fn html_source_copied_as_text_is_not_its_own_plain_text() {
    let mut s = Session::new(Document::new());
    s.run("edit.pasteSpecial", &json!({"as": "html", "text": "<p>\nwrapped\nsource\n</p>"})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "wrapped source");
}

#[test]
fn extra_line_feeds_in_the_source_do_not_become_blank_lines() {
    let html = "<a class=\"b\">Title one</a>\n\n\n  <a class=\"b\">Title two</a>";
    assert_eq!(pasted("edit.paste", "Title one\nTitle two", html), "Title one\nTitle two");
}

#[test]
fn crlf_in_the_html_is_one_break() {
    let styled = "<p style=\"white-space:pre-wrap\">kept\r\nline</p>";
    assert_eq!(pasted("edit.paste", "kept\r\nline", styled), "kept\nline");
    let plain = "<p class=\"t\">kept\r\nline</p>";
    assert_eq!(pasted("edit.paste", "kept\r\nline", plain), "kept\nline");
}
