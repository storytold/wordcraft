//! Reading U+000B, a manual line break in clipboard text, and telling a line break from a paragraph
//! mark when a paste is compared with a tracked cut (#3383).

use serde_json::{Value, json};
use wordcraft_doc::edit::Fragment;
use wordcraft_doc::{Document, StoryRef};

use crate::Session;

fn run(s: &mut Session, id: &str, v: Value) -> Value {
    s.run(id, &v).unwrap_or_else(|e| panic!("{id}: {e}"))
}

#[test]
fn a_text_paste_reads_a_vertical_tab_as_a_line_break() {
    for id in ["edit.paste", "edit.pasteText", "edit.pasteMerge"] {
        for text in ["one\u{B}two\nthree", "one\u{B}two\r\nthree"] {
            let mut s = Session::new(Document::new());
            run(&mut s, id, json!({"text": text, "privateClipboard": false}));
            let paras: Vec<_> = s.doc.para_paths(StoryRef::Body).iter().map(|p| s.doc.para(StoryRef::Body, p).unwrap().text.clone()).collect();
            assert_eq!(paras, ["one\ntwo", "three"], "{id} {text:?}");
        }
    }
}

/// Cut the first `end` of `typed` paragraphs under Track Changes, paste what `paste` makes of the
/// cut at the end, and count the revisions that are ends of a move.
fn moved(typed: &[(&str, &str)], end: (u32, u32), paste: impl Fn(&Session) -> Fragment) -> usize {
    moved_by(typed, end, |s| {
        let frag = paste(s);
        crate::cmd::paste::insert_as_is(s, frag).unwrap();
    })
}

/// [`moved`] with the paste done by `paste`, which may run a command.
fn moved_by(typed: &[(&str, &str)], end: (u32, u32), paste: impl Fn(&mut Session)) -> usize {
    let mut s = Session::new(Document::new());
    for (i, (text, font)) in typed.iter().enumerate() {
        if i > 0 {
            run(&mut s, "text.newParagraph", json!({}));
        }
        run(&mut s, "format.font", json!({"name": font}));
        run(&mut s, "text.insert", json!({"text": text}));
    }
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": end.0, "off": end.1}}));
    run(&mut s, "edit.cut", json!({}));
    run(&mut s, "caret.docEnd", json!({}));
    paste(&mut s);
    s.doc.revisions.iter().filter(|r| r.move_name.is_some()).count()
}

#[test]
fn a_line_break_never_matches_a_paragraph_mark_in_a_move() {
    let typed = [("one", "Calibri"), ("two", "Calibri"), ("three", "Calibri")];
    assert_eq!(moved(&typed, (1, 3), |s| s.clipboard.clone().unwrap()), 2);
    // The same characters from the same document, but one paragraph with a manual line break.
    let own = |s: &Session, text: &str| {
        let mut copy = Fragment::from_text(text);
        copy.source = s.clipboard.as_ref().unwrap().source;
        copy
    };
    assert_eq!(moved(&typed, (1, 3), |s| own(s, &s.clipboard_text)), 2);
    assert_eq!(moved(&typed, (1, 3), |s| own(s, &s.clipboard_text.replace('\n', "\u{B}"))), 0);
}

/// Another program's copy with the cut's own text is a new insertion, not the move's destination.
#[test]
fn a_paste_from_another_program_is_never_a_move() {
    let typed = [("Hello world. Next", "Calibri"), ("abc", "Wingdings")];
    let other = [
        ("edit.paste", json!({"html": "<p>Hello world.</p>", "text": "Hello world.", "privateClipboard": false})),
        ("edit.pasteMerge", json!({"html": "<p>Hello world.</p>", "text": "Hello world.", "privateClipboard": false})),
        ("edit.pasteMerge", json!({"text": "Hello world.", "privateClipboard": false})),
    ];
    for (id, v) in other {
        assert_eq!(moved_by(&typed, (0, 12), |s| drop(run(s, id, v.clone()))), 0, "{id} {v}");
    }
    // Its own copy, by the same commands, is.
    assert_eq!(moved_by(&typed, (0, 12), |s| drop(run(s, "edit.paste", json!({})))), 2);
    // So is its own copy by Paste Special, also when the clipboard gives it back as HTML or RTF.
    for format in ["html", "rtf"] {
        let special = |own: bool| {
            moved_by(&typed, (0, 12), |s| {
                let copy = if format == "html" { &s.clipboard_html } else { &s.clipboard_rtf };
                let v = json!({"as": format, format: copy.clone(), "privateClipboard": own});
                run(s, "edit.pasteSpecial", v);
            })
        };
        assert_eq!((special(true), special(false)), (2, 0), "{format}");
    }
}

#[test]
fn a_move_is_recognised_whatever_the_paste_does_to_symbol_fonts() {
    let typed = [("Hello world. Next", "Calibri"), ("abc", "Wingdings")];
    // As copied, and merged into the symbol font at the caret, as Merge Formatting does it.
    assert_eq!(moved(&typed, (0, 12), |s| s.clipboard.clone().unwrap()), 2);
    let merged = |s: &Session| {
        let mut f = s.clipboard.clone().unwrap();
        crate::cmd::paste::merge_formatting(s, &mut f);
        assert_ne!(f.clipboard_text(), s.clipboard_text, "the symbol font changes how the text reads");
        f
    };
    assert_eq!(moved(&typed, (0, 12), merged), 2);
    // The same through the command, which must keep the cut's move for the paste that follows.
    assert_eq!(moved_by(&typed, (0, 12), |s| drop(run(s, "edit.pasteMerge", json!({})))), 2);
    // Cut from a symbol font, where the clipboard text is not the stored characters.
    assert_eq!(moved(&[("abc", "Wingdings"), ("x", "Calibri")], (1, 0), |s| s.clipboard.clone().unwrap()), 2);
}
