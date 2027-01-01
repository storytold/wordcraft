//! Formatting picked at the caret (Bold with nothing selected) is for typing there. Find and Replace
//! don't take it to the text that they find.

use super::{run, s};
use serde_json::json;
use wordcraft_doc::{Path, Pos, StoryRef};

use crate::Session;

/// "caret", then "one two one" in italics, under the header "head". Bold is picked after "caret".
fn bold_picked(tracked: bool) -> Session {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "caret\none two one"}));
    run(&mut s, "select.range", json!({"anchor": Pos::body(1, 0), "focus": Pos::body(1, 11)}));
    run(&mut s, "format.italic", json!({}));
    run(&mut s, "insert.header", json!({"text": "head"}));
    run(&mut s, "review.trackChanges", json!({"value": tracked}));
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 5)}));
    run(&mut s, "format.bold", json!({}));
    s
}

/// The runs of the second paragraph: text, bold, italic.
fn runs(s: &Session) -> Vec<(&str, bool, bool)> {
    let p = s.doc.para(StoryRef::Body, &Path::top(1)).unwrap();
    p.run_ranges().map(|(r, c)| (&p.text[r], c.bold == Some(true), c.italic == Some(true))).collect()
}

#[test]
fn a_replacement_has_the_formatting_of_its_match() {
    for tracked in [false, true] {
        for (command, presses) in [("edit.replaceAll", 1), ("edit.replace", 3)] {
            let mut s = bold_picked(tracked);
            for _ in 0..presses {
                run(&mut s, command, json!({"text": "one", "with": "1"}));
            }
            if tracked {
                run(&mut s, "review.acceptAll", json!({}));
            }
            assert_eq!(runs(&s), [("1 two 1", false, true)], "{command}, tracked: {tracked}");
        }
    }
}

#[test]
fn text_typed_over_a_found_match_has_its_formatting() {
    for command in ["edit.find", "edit.findNext", "edit.findPrevious"] {
        let mut s = bold_picked(false);
        run(&mut s, command, json!({"text": "two"}));
        for _ in 0..2 {
            run(&mut s, "text.insert", json!({"text": "2", "raw": true}));
        }
        assert_eq!(runs(&s), [("one 22 one", false, true)], "{command}");
    }
}

/// Picked at the caret, or carried over by Backspace: it waits on where Replace All leaves the caret.
#[test]
fn replace_all_keeps_waiting_formatting_only_if_the_caret_stays() {
    for (tracked, find, with, stays) in [
        (false, "one", "1", true),
        (true, "head", "1", true),
        (true, "one", "1", false),
        // The new text ends at the caret's old offset, and the caret has moved there all the same.
        (true, "caret", "other", false),
    ] {
        for carried in [false, true] {
            let mut s = bold_picked(tracked);
            if carried {
                run(&mut s, "text.insert", json!({"text": "b", "raw": true}));
                run(&mut s, "text.backspace", json!({}));
            }
            let before = (s.pending.clone(), s.pending_at.clone());
            assert_eq!((before.0.is_some(), before.1.is_some()), (true, carried));
            run(&mut s, "edit.replaceAll", json!({"text": find, "with": with}));
            let after = (s.pending.clone(), s.pending_at.clone());
            assert_eq!(after, if stays { before } else { (None, None) }, "{find}, tracked: {tracked}, carried: {carried}");
        }
    }
}
