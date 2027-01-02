//! The arrow keys and Page Up/Down leave a footnote or endnote for the text around it (#12779).

use super::run;
use crate::Session;
use serde_json::json;
use wordcraft_doc::para::OBJ;
use wordcraft_doc::{Document, Pos, StoryRef};

/// `body` with a note at the end of each paragraph `notes` names: its command and text.
fn doc(body: &str, notes: &[(usize, &str, &str)]) -> Session {
    let mut s = Session::new(Document::from_text(body));
    for (para, command, text) in notes {
        let off = s.doc.para_at(&Pos::body(*para, 0)).unwrap().len();
        run(&mut s, "caret.set", json!({"pos": Pos::body(*para, off)}));
        run(&mut s, command, json!({"text": text}));
    }
    s
}

/// The document attached to #12779: on one page the body, then two endnotes, then a footnote.
fn issue() -> Session {
    doc(
        "Alpha\nBeta\nGamma",
        &[(0, "references.endnote", "first endnote"), (1, "references.endnote", "second endnote"), (2, "references.footnote", "the footnote")],
    )
}

/// Put the caret at the start or the end of the note with `text`.
fn go(s: &mut Session, text: &str, end: bool) {
    let story = s.doc.parts.keys().map(|k| StoryRef::Part(*k)).find(|p| s.doc.plain_text(*p).contains(text)).unwrap();
    let pos = if end { s.doc.end_of(story) } else { s.doc.start_of(story) };
    run(s, "caret.set", json!({"pos": pos}));
}

/// The text before and after the caret in its paragraph, without the notes' marks.
fn at(s: &Session) -> (String, String) {
    let text = &s.doc.para_at(&s.sel.focus).unwrap().text;
    let (a, b) = text.split_at(s.sel.focus.off);
    let shown = |t: &str| t.replace(OBJ, "").trim().to_string();
    (shown(a), shown(b))
}

/// The whole text of the caret's paragraph.
fn para(s: &Session) -> String {
    let (a, b) = at(s);
    [a, b].iter().filter(|t| !t.is_empty()).cloned().collect::<Vec<_>>().join(" ")
}

#[test]
fn up_and_down_go_through_the_notes_and_the_body_in_page_order() {
    let mut s = issue();
    go(&mut s, "first endnote", false);
    run(&mut s, "caret.down", json!({}));
    assert!(at(&s).1.ends_with("second endnote"), "{:?}", at(&s));
    run(&mut s, "caret.down", json!({}));
    assert!(at(&s).1.ends_with("the footnote"), "{:?}", at(&s));
    // Nothing is below the footnote: its end, as at the end of the body.
    run(&mut s, "caret.down", json!({}));
    assert_eq!(at(&s), ("the footnote".into(), String::new()));
    go(&mut s, "the footnote", false);
    for text in ["second endnote", "first endnote", "Gamma", "Beta", "Alpha"] {
        run(&mut s, "caret.up", json!({}));
        assert_eq!(at(&s), (String::new(), text.into()));
    }
}

#[test]
fn left_and_right_step_over_the_edges_of_a_note() {
    let mut s = issue();
    go(&mut s, "first endnote", true);
    run(&mut s, "caret.right", json!({}));
    assert_eq!(at(&s), (String::new(), "second endnote".into()));
    run(&mut s, "caret.left", json!({}));
    assert_eq!(at(&s), ("first endnote".into(), String::new()));
    go(&mut s, "first endnote", false);
    run(&mut s, "caret.left", json!({}));
    assert_eq!((s.sel.focus.story, at(&s)), (StoryRef::Body, ("Gamma".into(), String::new())));
    // The last text of the page has no neighbour to go to.
    go(&mut s, "the footnote", true);
    let end = s.sel.clone();
    run(&mut s, "caret.right", json!({}));
    assert_eq!(s.sel, end);
}

#[test]
fn arrows_leave_a_right_to_left_note() {
    let mut s = doc("Alpha\nBeta", &[(0, "references.endnote", "אבג"), (1, "references.endnote", "דהו")]);
    for note in ["אבג", "דהו"] {
        go(&mut s, note, false);
        run(&mut s, "para.rtl", json!({}));
    }
    // In right-to-left text Left goes on and Right goes back.
    go(&mut s, "אבג", true);
    run(&mut s, "caret.left", json!({}));
    assert_eq!(at(&s), (String::new(), "דהו".into()));
    run(&mut s, "caret.right", json!({}));
    assert_eq!(at(&s), ("אבג".into(), String::new()));
    go(&mut s, "אבג", false);
    run(&mut s, "caret.right", json!({}));
    assert_eq!((s.sel.focus.story, at(&s)), (StoryRef::Body, ("Beta".into(), String::new())));
}

#[test]
fn the_keys_leave_a_note_for_the_page_beside_it() {
    let mut s = doc("One\nTwo\nThree", &[(1, "references.footnote", "the footnote")]);
    for i in [1, 2] {
        run(&mut s, "caret.set", json!({"pos": Pos::body(i, 0)}));
        run(&mut s, "para.pageBreakBefore", json!({}));
    }
    assert_eq!(s.layout().pages.len(), 3);
    // Up and Left find the text above the note on its own page; nothing is below it there.
    for (key, end, text) in [
        ("caret.pageUp", true, "One"),
        ("caret.pageDown", true, "Three"),
        ("caret.up", false, "Two"),
        ("caret.left", false, "Two"),
        ("caret.down", true, "Three"),
        ("caret.right", true, "Three"),
    ] {
        go(&mut s, "the footnote", end);
        run(&mut s, key, json!({}));
        assert_eq!((s.sel.focus.story, para(&s).as_str()), (StoryRef::Body, text), "{key}");
    }
}

#[test]
fn page_keys_on_the_only_page_go_to_its_first_and_last_text() {
    let mut s = issue();
    go(&mut s, "second endnote", true);
    run(&mut s, "caret.pageUp", json!({}));
    assert_eq!((s.sel.focus.story, at(&s)), (StoryRef::Body, (String::new(), "Alpha".into())));
    go(&mut s, "second endnote", true);
    run(&mut s, "caret.pageDown", json!({}));
    assert_eq!(at(&s), ("the footnote".into(), String::new()));
}

#[test]
fn a_note_that_continues_on_the_next_page_is_read_to_its_end_first() {
    let long = "A long footnote that runs on and on. ".repeat(250);
    let mut s = doc("Alpha\nBeta", &[(0, "references.footnote", &long)]);
    let l = s.layout();
    go(&mut s, "A long footnote", false);
    let note = s.sel.focus.story;
    let end = s.doc.end_of(note);
    let last = l.caret(&end).unwrap().page;
    assert!(last > 0, "the note continues on another page");
    let mut pages = vec![0];
    for _ in 0..500 {
        let before = s.sel.focus.clone();
        run(&mut s, "caret.down", json!({}));
        if s.sel.focus.story != note || s.sel.focus == before || s.sel.focus == end {
            break;
        }
        pages.push(l.caret(&s.sel.focus).unwrap().page);
    }
    assert!(pages.is_sorted() && pages.last() == Some(&last), "Down reads the note through: {pages:?}");
}

#[test]
fn shift_keeps_the_selection_in_the_note() {
    for (key, end) in
        [("caret.up", false), ("caret.left", false), ("caret.pageUp", false), ("caret.down", true), ("caret.right", true), ("caret.pageDown", true)]
    {
        let mut s = issue();
        go(&mut s, "second endnote", end);
        let note = s.sel.focus.story;
        run(&mut s, key, json!({"extend": true}));
        assert_eq!((s.sel.anchor.story, s.sel.focus.story), (note, note), "{key}");
    }
}

#[test]
fn the_keys_stay_in_a_header() {
    let mut s = doc("Alpha", &[(0, "references.footnote", "the footnote")]);
    run(&mut s, "insert.header", json!({"text": "Header"}));
    go(&mut s, "Header", true);
    let header = s.sel.focus.story;
    for key in ["caret.down", "caret.right", "caret.pageDown", "caret.up", "caret.left", "caret.pageUp"] {
        run(&mut s, key, json!({}));
        assert_eq!(s.sel.focus.story, header, "{key}");
    }
}

#[test]
fn up_from_a_note_goes_to_the_column_above_the_caret() {
    let note = "A footnote about as wide as the page is, under both of its columns of text.";
    let mut s = doc("LeftRight", &[(0, "references.footnote", note)]);
    run(&mut s, "layout.columns", json!({"count": 2}));
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 4)}));
    run(&mut s, "text.columnBreak", json!({}));
    for (end, text) in [(false, "Left"), (true, "Right")] {
        go(&mut s, note, end);
        run(&mut s, "caret.up", json!({}));
        let (before, after) = at(&s);
        let line = if end { &before } else { &after };
        assert!(s.sel.focus.story == StoryRef::Body && line.contains(text), "{text}: {:?}", at(&s));
    }
}
