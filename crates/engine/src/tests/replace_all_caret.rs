//! Replace All leaves the caret and a selection at their text, however long the new text is (#11901).

use super::run;
use crate::Session;
use serde_json::json;
use wordcraft_doc::para::OBJ;
use wordcraft_doc::{Document, Pos};

/// A document with the selection written into the text: `[` at its anchor and `]` at its focus, or
/// `|` for a caret.
fn doc(written: &str) -> Session {
    let marks = ['[', ']', '|'];
    let end = |mark: char| {
        let before = &written[..written.find([mark, '|']).unwrap()];
        let line = before.rsplit('\n').next().unwrap();
        Pos::body(before.matches('\n').count(), line.replace(marks, "").len())
    };
    let mut s = Session::new(Document::from_text(&written.replace(marks, "")));
    run(&mut s, "select.range", json!({"anchor": end('['), "focus": end(']')}));
    s
}

/// The body the way [`doc`] reads it.
fn written(s: &Session) -> String {
    let mut paras: Vec<String> = s.doc.body.iter().filter_map(|b| b.as_para()).map(|p| p.text.clone()).collect();
    let mut ends = if s.sel.is_collapsed() { vec![(&s.sel.focus, '|')] } else { vec![(&s.sel.anchor, '['), (&s.sel.focus, ']')] };
    ends.sort();
    for (at, mark) in ends.into_iter().rev() {
        paras[at.path.last()].insert(at.off, mark);
    }
    paras.join("\n")
}

#[test]
fn the_caret_and_a_selection_stay_at_their_text() {
    for (text, find, with, result) in [
        // Shorter, longer and no new text in front of the caret, and a match on each side of it.
        ("one two| three", "one", "1", "1 two| three"),
        ("one two| three", "one", "first", "first two| three"),
        ("one one two|", "one ", "", "two|"),
        ("one two| one", "one", "1", "1 two| 1"),
        // Right behind a match, right in front of one, and inside one: from there it goes behind the new text.
        ("one| two", "one", "first", "first| two"),
        ("two |one", "one", "first", "two |first"),
        ("o|ne two", "one", "first", "first| two"),
        // Both ends of a selection, also of one made backwards.
        ("[one two one]", "one", "first", "[first two first]"),
        ("one ]two[ x", "one", "1", "1 ]two[ x"),
        // A paragraph mark in the new text, one in the match, and one less in an earlier paragraph.
        ("one two| x", "one ", "1^p", "1\ntwo| x"),
        ("one\ntwo| x", "one^pt", "T", "Two| x"),
        ("a\n\nb\nc| x\ny", "^p^p", "^p", "a\nb\nc| x\ny"),
    ] {
        let mut s = doc(text);
        run(&mut s, "edit.replaceAll", json!({"text": find, "with": with}));
        assert_eq!(written(&s), result, "{text:?}, {find:?} by {with:?}");
    }
}

/// A match that reaches into a content control leaves the control's mark behind the new text.
#[test]
fn the_caret_stays_at_its_text_in_a_content_control() {
    let mut s = doc("one [two] three");
    run(&mut s, "developer.richText", json!({}));
    let behind_two = s.doc.body[0].as_para().unwrap().text.find("two").unwrap() + 3;
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, behind_two)}));
    run(&mut s, "edit.replaceAll", json!({"text": "one*t", "with": "1", "wildcards": true}));
    assert_eq!(written(&s).replace(OBJ, ""), "1wo| three");
}

/// Whole cells count as selected while the selection is the one that they were selected with.
#[test]
fn selected_cells_stay_selected() {
    let mut s = doc("one|");
    run(&mut s, "insert.table", json!({"rows": 2, "cols": 1}));
    run(&mut s, "text.insert", json!({"text": "one"}));
    run(&mut s, "table.selectRow", json!({}));
    // The table goes one paragraph down, and the text in the cell gets longer.
    run(&mut s, "edit.replaceAll", json!({"text": "one", "with": "first^p1"}));
    let cells = s.cell_range().expect("the row is still selected").clone();
    assert_eq!(s.doc.table(cells.story, &cells.table).map(|t| t.rows.len()), Some(2));
    assert_eq!(s.selected_text(), "first\n1");
}

/// Formatting that Backspace carried over waits at the caret, so it goes along.
#[test]
fn carried_formatting_goes_along_with_the_caret() {
    let mut s = doc("one two[X] three");
    run(&mut s, "format.bold", json!({}));
    run(&mut s, "select.collapse", json!({"end": true}));
    run(&mut s, "text.backspace", json!({}));
    run(&mut s, "edit.replaceAll", json!({"text": "one", "with": "1"}));
    run(&mut s, "text.insert", json!({"text": "y", "raw": true}));
    let p = s.doc.body[0].as_para().unwrap();
    assert_eq!((p.text.as_str(), p.props_of_char(5).bold), ("1 twoy three", Some(true)));
}

/// #11938: while the header or footer is open the original selection is out of sight, but Replace
/// All still edits the body. Typing on return must not land inside a different word.
#[test]
fn closing_the_header_returns_to_the_replaced_body_text() {
    for tracked in [false, true] {
        let mut s = doc("one two| three");
        run(&mut s, "insert.editHeader", json!({}));
        run(&mut s, "text.insert", json!({"text": "one", "raw": true}));
        run(&mut s, "review.trackChanges", json!({"value": tracked}));
        let replaced = run(&mut s, "edit.replaceAll", json!({"text": "one", "with": "1"}));
        assert_eq!(replaced["replaced"], 2);
        assert!(s.in_header_footer());
        run(&mut s, "insert.closeHeader", json!({}));
        run(&mut s, "text.insert", json!({"text": "X", "raw": true}));
        if tracked {
            run(&mut s, "review.acceptAll", json!({}));
        }
        assert_eq!(s.doc.body[0].as_para().unwrap().text, "1 twoX three");
    }
}

#[test]
fn closing_the_footer_restores_both_ends_across_paragraph_edits() {
    for (tracked, before, find, with, after) in [
        (false, "one ]two[ three", "one ", "first^p", "first\n]two[ three"),
        (false, "x\none ]two[ three", "x^pone", "first^pnew", "first\nnew ]two[ three"),
        (true, "one ]two[ three", "one ", "first^p", "first\none ]two[ three"),
        // A tracked paragraph mark stays until accepted. The text after the match is still
        // in the second paragraph, even though the replacement ends in the first.
        (true, "x\none ]two[ three", "x^pone", "first", "firstx\none ]two[ three"),
    ] {
        let mut s = doc(before);
        run(&mut s, "insert.editFooter", json!({}));
        run(&mut s, "review.trackChanges", json!({"value": tracked}));
        run(&mut s, "edit.replaceAll", json!({"text": find, "with": with}));
        run(&mut s, "insert.closeHeader", json!({}));
        assert_eq!(written(&s), after);
    }
}

#[test]
fn undo_and_redo_restore_the_header_return_position() {
    for redo in [false, true] {
        let mut s = doc("one two| three");
        run(&mut s, "insert.editHeader", json!({}));
        run(&mut s, "text.insert", json!({"text": "heading"}));
        run(&mut s, "edit.replaceAll", json!({"text": "one", "with": "1"}));
        run(&mut s, "insert.closeHeader", json!({}));
        run(&mut s, "edit.undo", json!({}));
        if redo {
            run(&mut s, "edit.redo", json!({}));
        } else {
            run(&mut s, "insert.closeHeader", json!({}));
        }
        assert_eq!(written(&s), if redo { "1 two| three" } else { "one two| three" });
    }
}

#[test]
fn a_reverted_replace_all_restores_the_body_selection() {
    let mut s = doc("one [two] three");
    run(&mut s, "insert.editHeader", json!({}));
    let snapshot = s.edit_snapshot();
    run(&mut s, "edit.replaceAll", json!({"text": "one", "with": "longer"}));
    s.restore(snapshot);
    run(&mut s, "insert.closeHeader", json!({}));
    assert_eq!(written(&s), "one [two] three");
}

#[test]
fn a_tracked_replacement_can_remove_the_authors_own_text() {
    let mut s = doc("| next");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "text.insert", json!({"text": "café", "raw": true}));
    run(&mut s, "insert.editFooter", json!({}));
    run(&mut s, "edit.replaceAll", json!({"text": "café", "with": "茶"}));
    run(&mut s, "insert.closeHeader", json!({}));
    assert_eq!(written(&s), "茶| next");
}
