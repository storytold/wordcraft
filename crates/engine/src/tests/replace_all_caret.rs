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

/// Replace All also splits the paragraph above the table. Bold must follow the selected
/// cells to their new position and reach both the new paragraphs and the untouched text.
#[test]
fn replace_all_keeps_a_table_column_selected() {
    let mut s = doc("one|");
    run(&mut s, "insert.table", json!({"rows": 2, "cols": 2}));
    run(&mut s, "text.insert", json!({"text": "one"}));
    for text in ["beside", "one more", "beside"] {
        run(&mut s, "text.tab", json!({}));
        run(&mut s, "text.insert", json!({"text": text, "raw": true}));
    }
    run(&mut s, "text.backTab", json!({}));
    run(&mut s, "table.selectColumn", json!({}));
    assert_eq!(s.selected_text(), "one\none more");
    let before = s.doc.body.clone();
    let column = s.cell_range().unwrap().clone();
    let result = run(&mut s, "edit.replaceAll", json!({"text": "one", "with": "first^p1"}));
    assert_eq!(result["replaced"], 3);
    assert_eq!(s.doc.body[0].as_para().unwrap().text, "first");
    assert_eq!(s.doc.body[1].as_para().unwrap().text, "1");
    let cells = s.cell_range().expect("the column is still selected").clone();
    assert_eq!(cells.cells(s.doc.table(cells.story, &cells.table).unwrap()), [(0, 0), (1, 0)]);
    assert_eq!(s.selected_text(), "first\n1\nfirst\n1 more");

    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.body, before);
    assert_eq!(s.cell_range(), Some(&column));
    assert_eq!(s.selected_text(), "one\none more");
    run(&mut s, "edit.redo", json!({}));
    assert_eq!(s.cell_range(), Some(&cells));
    assert_eq!(s.selected_text(), "first\n1\nfirst\n1 more");

    run(&mut s, "format.bold", json!({}));
    for path in s.doc.para_paths(cells.story) {
        let selected = matches!(path.cell(), Some((_, _, 0)));
        let p = s.doc.para(cells.story, &path).unwrap();
        for (off, _) in p.text.char_indices() {
            assert_eq!(p.props_of_char(off).bold == Some(true), selected, "{path} at {off}");
        }
    }
}

/// Return the start of the top left cell and leave the caret at the end of the lower one.
fn insert_two_rows(s: &mut Session) -> Pos {
    run(s, "insert.table", json!({"rows": 2, "cols": 2}));
    let top = s.sel.focus.clone();
    run(s, "text.insert", json!({"text": "one", "raw": true}));
    run(s, "text.tab", json!({}));
    run(s, "text.tab", json!({}));
    run(s, "text.insert", json!({"text": "one", "raw": true}));
    top
}

#[test]
fn removing_a_text_box_with_a_selected_column_leaves_no_body_text_selected() {
    let mut s = doc("outside|");
    run(&mut s, "insert.textBox", json!({}));
    insert_two_rows(&mut s);
    run(&mut s, "table.selectColumn", json!({}));
    let story = s.cell_range().unwrap().story;
    run(&mut s, "edit.replaceAll", json!({"text": "^g", "with": ""}));
    assert!(s.doc.story(story).is_none());
    assert!(s.sel.is_collapsed());
    assert!(s.cell_range().is_none());
    run(&mut s, "format.bold", json!({}));
    let p = s.doc.body[0].as_para().unwrap();
    assert_eq!(p.text, "outside");
    assert!(p.text.char_indices().all(|(i, _)| p.props_of_char(i).bold != Some(true)));
}

#[test]
fn replace_all_keeps_the_start_of_a_backwards_cell_selection() {
    let check = |steps: &[&str], word: &str| {
        let mut s = doc("|");
        let top = insert_two_rows(&mut s);
        let start = s.sel.focus.clone();
        run(&mut s, "caret.set", json!({"pos": top, "extend": true}));
        assert_eq!(s.selected_text(), "one\none");
        run(&mut s, "edit.replaceAll", json!({"text": "one", "with": "first"}));
        for step in steps {
            run(&mut s, step, json!({}));
        }
        // Shift-click the start of the same cell that the drag began in.
        run(&mut s, "caret.set", json!({"pos": Pos { off: 0, ..start.clone() }, "extend": true}));
        assert_eq!(s.selected_text(), word);
        assert_eq!(s.sel.anchor, Pos { off: word.len(), ..start });
    };
    check(&[], "first");
    check(&["edit.undo"], "one");
    check(&["edit.undo", "edit.redo"], "first");
}

/// The corners of the selected cells don't move, but the paragraph at the focus disappears.
#[test]
fn shift_down_after_replace_all_starts_in_the_joined_paragraph() {
    let mut s = doc("|after");
    run(&mut s, "insert.table", json!({"rows": 2, "cols": 2}));
    run(&mut s, "text.insert", json!({"text": "A\nB", "paragraphs": true}));
    let top = s.sel.focus.clone();
    run(&mut s, "text.tab", json!({}));
    run(&mut s, "text.tab", json!({}));
    run(&mut s, "text.insert", json!({"text": "AB", "raw": true}));
    let start = s.sel.clone();
    run(&mut s, "caret.set", json!({"pos": top, "extend": true}));
    run(&mut s, "edit.replaceAll", json!({"text": "^p", "with": ""}));
    run(&mut s, "caret.down", json!({"extend": true}));
    assert_eq!(s.sel, start);
}

#[test]
fn undoing_replace_all_keeps_the_goal_column_for_shift_down() {
    let mut s = doc("|");
    insert_two_rows(&mut s);
    run(&mut s, "text.insert", json!({"text": " two three", "raw": true}));
    let start = s.sel.clone();
    // The short line above cannot reach the caret's horizontal position.
    run(&mut s, "caret.up", json!({"extend": true}));
    assert_eq!(s.selected_text(), "one\none two three");
    run(&mut s, "edit.replaceAll", json!({"text": "one", "with": "first"}));
    run(&mut s, "edit.undo", json!({}));
    run(&mut s, "caret.down", json!({"extend": true}));
    assert_eq!(s.sel, start);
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
