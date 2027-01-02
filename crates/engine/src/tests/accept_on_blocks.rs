//! Review › Accept and Reject on cells that aren't one run of the text and on a column selection: the
//! tracked changes in every piece of the block, as in a row.

use super::run;
use crate::Session;
use serde_json::json;
use wordcraft_doc::{Document, Path, Pos, StoryRef};

fn cell(r: u32, c: u32) -> Pos {
    Pos::new(StoryRef::Body, Path(vec![0, r, c, 0]), 0)
}

/// A table with `rows` of cells.
fn table(rows: &[&[&str]]) -> Session {
    let mut s = super::s();
    run(&mut s, "insert.table", json!({"rows": rows.len(), "cols": rows[0].len()}));
    for (r, row) in rows.iter().enumerate() {
        for (c, text) in row.iter().enumerate() {
            run(&mut s, "caret.set", json!({"pos": cell(r as u32, c as u32)}));
            run(&mut s, "text.insert", json!({"text": text, "raw": true, "paragraphs": true}));
        }
    }
    s
}

fn drag(s: &mut Session, from: Pos, to: Pos) {
    run(s, "caret.set", json!({"pos": from}));
    run(s, "caret.set", json!({"pos": to, "extend": true}));
}

/// In every paragraph that has a "-", that letter deleted and a "+" typed behind it, both tracked.
fn track(s: &mut Session) {
    run(s, "review.trackChanges", json!({"value": true}));
    for path in s.doc.para_paths(StoryRef::Body) {
        let at = |off| Pos::new(StoryRef::Body, path.clone(), off);
        if let Some(off) = s.doc.para_at(&at(0)).unwrap().text.find('-') {
            run(s, "select.range", json!({"anchor": at(off), "focus": at(off + 1)}));
            run(s, "text.delete", json!({}));
            run(s, "caret.set", json!({"pos": at(off + 1)}));
            run(s, "text.insert", json!({"text": "+", "raw": true}));
        }
    }
    run(s, "review.trackChanges", json!({"value": false}));
}

/// The paragraphs of the body with {insertions} and ~deletions~ to review, and ¶ for a mark that has one.
fn written(s: &Session) -> String {
    let paths = s.doc.para_paths(StoryRef::Body);
    let shown = paths.iter().map(|path| {
        let p = s.doc.para(StoryRef::Body, path).unwrap();
        let runs = p.run_ranges().map(|(r, c)| match (c.ins, c.del) {
            (Some(_), _) => format!("{{{}}}", &p.text[r]),
            (None, Some(_)) => format!("~{}~", &p.text[r]),
            (None, None) => p.text[r].to_string(),
        });
        runs.collect::<String>() + if p.mark.ins.or(p.mark.del).is_some() { "¶" } else { "" }
    });
    shown.collect::<Vec<_>>().join("|")
}

/// Every kind of block, and a row, which is one run of the text: the selection made, and which of
/// the paragraphs with changes it holds, counted from 0.
fn blocks() -> [(Session, &'static [usize]); 5] {
    let cells = |from, to| {
        let mut s = table(&[&["a-", "b-", "c-"], &["d-", "e-", "f-"], &["g-", "h-", "i-"]]);
        track(&mut s);
        drag(&mut s, from, to);
        s
    };
    let mut column = cells(cell(1, 1), cell(1, 1));
    run(&mut column, "table.selectColumn", json!({}));
    let mut text = Session::new(Document::from_text("ab-cd\nab-cd\nab-cd"));
    track(&mut text);
    run(&mut text, "select.column", json!({"anchor": Pos::body(0, 1), "focus": Pos::body(1, 5)}));
    [
        (column, &[1, 4, 7]),
        (cells(cell(0, 1), cell(1, 1)), &[1, 4]),
        (cells(cell(0, 0), cell(1, 1)), &[0, 1, 3, 4]),
        (text, &[0, 1]),
        (cells(cell(1, 0), cell(1, 2)), &[3, 4, 5]),
    ]
}

#[test]
fn accept_and_reject_go_on_every_piece_of_a_block() {
    const CHANGES: &str = "~-~{+}";
    for (command, left) in [("review.accept", "+"), ("review.reject", "-"), ("review.acceptAndNext", "+"), ("review.rejectAndNext", "-")] {
        for (mut s, held) in blocks() {
            let (before, selected, start) = (written(&s), s.selected_text(), s.sel.ordered().0);
            run(&mut s, command, json!({}));
            let mut expected = String::new();
            for (i, text) in before.split(CHANGES).enumerate() {
                if i > 0 {
                    expected += if held.contains(&(i - 1)) { left } else { CHANGES };
                }
                expected += text;
            }
            assert_eq!(written(&s), expected, "{command}");
            if command.ends_with("Next") {
                // The next change after the start of the block: the first deletion that is left there.
                let next = (held[0]..).find(|i| !held.contains(i)).unwrap();
                assert_eq!(s.selected_text(), "-", "{command}");
                let path = &s.doc.para_paths(StoryRef::Body)[next];
                assert_eq!(&s.sel.anchor.path, path, "{command}");
            } else {
                assert_eq!((&s.sel.anchor, &s.sel.focus), (&start, &start), "{command}: a caret at the start of the block");
            }
            run(&mut s, "edit.undo", json!({}));
            assert_eq!((written(&s), s.selected_text()), (before, selected), "one step back from {command}");
        }
    }
}

/// The cells of the last column have what a cell can have to review: changes in the text, a paragraph
/// mark inside a cell and at the end of one, changed formatting of a paragraph without text. The other
/// column has nothing, so the whole table, which is one run of the text, holds the same changes.
#[test]
fn a_block_of_cells_is_resolved_like_the_same_cells_in_rows() {
    let doc = || {
        let mut s = table(&[&["1", "2-"], &["3", "4-\n5-"], &["6", ""], &["7", "8-"]]);
        track(&mut s);
        run(&mut s, "review.trackChanges", json!({"value": true}));
        run(&mut s, "caret.set", json!({"pos": cell(2, 1)}));
        run(&mut s, "para.align", json!({"value": "center"}));
        run(&mut s, "review.trackChanges", json!({"value": false}));
        // The marks of "4" and, at the ends of their cells, of "5" and "8".
        let ins = s.doc.para(StoryRef::Body, &cell(0, 1).path).unwrap().runs.last().unwrap().props.ins;
        for path in [vec![0, 1, 1, 0], vec![0, 1, 1, 1], vec![0, 3, 1, 0]] {
            s.doc.para_mut(StoryRef::Body, &Path(path)).unwrap().mark.ins = ins;
        }
        s
    };
    assert_eq!(written(&doc()), "1|2~-~{+}|3|4~-~{+}¶|5~-~{+}¶|6||7|8~-~{+}¶|");
    for (command, result) in [("review.accept", "1|2+|3|4+|5+|6||7|8+¶|"), ("review.reject", "1|2-|3|4-5-|6||7|8-¶|")] {
        let (mut block, mut rows) = (doc(), doc());
        run(&mut block, "caret.set", json!({"pos": cell(0, 1)}));
        run(&mut block, "table.selectColumn", json!({}));
        run(&mut rows, "table.selectTable", json!({}));
        for s in [&mut block, &mut rows] {
            run(s, command, json!({}));
            assert_eq!(written(s), result, "{command}");
            let align = |s: &Session| s.doc.para(StoryRef::Body, &cell(2, 1).path).unwrap().props.fmt_change.is_some();
            assert!(!align(s), "{command} takes the empty cell's formatting too");
        }
        assert_eq!(serde_json::to_value(&block.doc.body).unwrap(), serde_json::to_value(&rows.doc.body).unwrap(), "{command}");
    }
}

#[test]
fn a_block_takes_the_last_empty_cells_paragraph_formatting_but_not_its_mark() {
    let mut s = table(&[&["1", ""], &["2", ""]]);
    let last = cell(1, 1);
    let original = s.doc.para_at(&last).unwrap().props.align;
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "table.selectColumn", json!({}));
    run(&mut s, "para.align", json!({"value": "center"}));
    run(&mut s, "format.bold", json!({"value": true}));
    let p = s.doc.para_at(&last).unwrap();
    assert!(p.props.fmt_change.is_some() && p.mark.fmt_change.is_some());
    for (command, align) in [("review.accept", p.props.align), ("review.reject", original)] {
        run(&mut s, command, json!({}));
        let p = s.doc.para_at(&last).unwrap();
        assert!(p.props.fmt_change.is_none(), "{command} left the last cell's alignment tracked");
        assert_eq!(p.props.align, align);
        assert!(p.mark.fmt_change.is_some());
        run(&mut s, "edit.undo", json!({}));
    }
    // Whole rows are a stream ending at the start of the empty paragraph.
    run(&mut s, "table.selectTable", json!({}));
    run(&mut s, "review.reject", json!({}));
    assert!(s.doc.para_at(&last).unwrap().props.fmt_change.is_some());
}

/// A move goes with whichever of its ends is in the block, also if the other end is in another piece.
#[test]
fn a_move_with_an_end_in_a_block_is_resolved_at_both_ends() {
    for to in [cell(2, 1), cell(1, 0), Pos::body(1, 0)] {
        let moved = || {
            let mut s = table(&[&["1", "2 It moved."], &["3", "4"], &["5", "6"]]);
            run(&mut s, "review.trackChanges", json!({"value": true}));
            run(&mut s, "select.text", json!({"text": "It moved."}));
            run(&mut s, "edit.cut", json!({}));
            run(&mut s, "caret.set", json!({"pos": to}));
            run(&mut s, "edit.paste", json!({}));
            run(&mut s, "review.trackChanges", json!({"value": false}));
            assert_eq!(s.doc.revisions.iter().filter(|r| r.move_name.is_some()).count(), 2, "both ends of a move");
            run(&mut s, "caret.set", json!({"pos": cell(0, 1)}));
            run(&mut s, "table.selectColumn", json!({}));
            s
        };
        for command in ["review.accept", "review.reject"] {
            let (mut block, mut all) = (moved(), moved());
            run(&mut block, command, json!({}));
            run(&mut all, &format!("{command}All"), json!({}));
            assert_eq!(written(&block), written(&all), "{command}, moved to {to:?}");
            assert_eq!(written(&block).matches("It moved.").count(), 1);
        }
    }
}

/// Move the sentence across the slash, then select just the last word of the second copy.
/// The dash after it and another in the next paragraph have changes outside the block.
fn block_on_move(forward: bool) -> Session {
    let (text, to) = if forward { ("Café now. /- more text\n-", "Café now. /".len()) } else { (" /Café now.- more text\n-", 0) };
    let mut s = Session::new(Document::from_text(text));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.text", json!({"text": "Café now."}));
    run(&mut s, "edit.cut", json!({}));
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, to)}));
    run(&mut s, "edit.paste", json!({}));
    track(&mut s);
    let anchor = Pos::body(0, "Café now. /Café now.".len());
    let focus = Pos::body(0, "Café now. /Café ".len());
    let block = run(&mut s, "select.column", json!({"anchor": anchor, "focus": focus}));
    assert_eq!(block["rows"], json!(["now."]));
    s
}

#[test]
fn resolving_a_move_keeps_the_caret_at_the_block_start() {
    for (command, forward) in [("review.accept", true), ("review.reject", false)] {
        let mut s = block_on_move(forward);
        let (doc, sel) = (s.doc.clone(), s.sel.clone());
        let pieces = s.column_segments().unwrap().to_vec();
        run(&mut s, command, json!({}));
        assert_eq!(written(&s), " /Café now.~-~{+} more text|~-~{+}");
        assert_eq!(s.sel, crate::Selection::caret(Pos::body(0, " /Café ".len())), "{command}");
        let (after, caret) = (s.doc.clone(), s.sel.clone());
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.doc, doc);
        assert_eq!(s.sel, sel);
        assert_eq!(s.column_segments().unwrap(), pieces);
        run(&mut s, "edit.redo", json!({}));
        assert_eq!(s.doc, after);
        assert_eq!(s.sel, caret);
        assert!(s.column_segments().is_none());
    }
}

#[test]
fn move_to_next_does_not_skip_the_change_just_after_the_block() {
    for (command, forward) in [("review.rejectAndNext", false), ("review.acceptAndNext", true)] {
        let mut s = block_on_move(forward);
        run(&mut s, command, json!({}));
        assert_eq!(s.sel.anchor, Pos::body(0, " /Café now.".len()), "{command}");
        assert_eq!(s.selected_text(), "-");
    }
}

#[test]
fn a_move_in_a_later_piece_can_join_the_first_piece_to_the_paragraph_before_it() {
    let mut s = Session::new(Document::from_text("éCut\nabc\nlast"));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, "é".len()), "focus": Pos::body(1, 0)}));
    run(&mut s, "edit.cut", json!({}));
    run(&mut s, "caret.set", json!({"pos": Pos::body(2, 0)}));
    run(&mut s, "edit.paste", json!({}));
    run(&mut s, "select.column", json!({"anchor": Pos::body(1, 1), "focus": Pos::body(2, 3)}));
    run(&mut s, "review.accept", json!({}));
    assert_eq!(written(&s), "éabc|Cut|last");
    assert_eq!(s.sel, crate::Selection::caret(Pos::body(0, "éa".len())));
}

fn refused(s: &mut Session, command: &str, tag: &str) {
    // Review must refuse the same edit as Delete, without resolving the rest of the selection.
    let field = s.doc.control_ranges(StoryRef::Body).into_iter().find(|r| r.control.tag == tag).unwrap();
    let (anchor, focus) = if field.control.lock.can_delete() {
        (field.content_start(), field.end)
    } else {
        (field.start, Pos { off: field.end.off + wordcraft_doc::para::OBJ.len_utf8(), ..field.end })
    };
    let mut direct = Session::new(s.doc.clone());
    run(&mut direct, "select.range", json!({"anchor": anchor, "focus": focus}));
    let error = direct.run("text.delete", &json!({})).unwrap_err();
    assert_eq!(direct.doc, s.doc);
    let (sel, undo, redo) = (s.sel.clone(), s.undo_depth(), s.can_redo());
    let pieces = s.column_segments().map(<[_]>::to_vec);
    let before = written(s);
    assert_eq!(s.run(command, &json!({})), Err(error), "{command}: {before} became {}", written(s));
    assert_eq!(s.doc, direct.doc);
    assert_eq!(s.sel, sel);
    assert_eq!(s.column_segments(), pieces.as_deref());
    assert_eq!((s.undo_depth(), s.can_redo()), (undo, redo));
}

/// Model a field whose markers belong to the first letter's insertion, deletion or move.
/// Wrapping the text alone need not put either marker in that revision.
fn wrap_tracked_field(s: &mut Session, tag: &str) {
    run(s, "developer.plainText", json!({"tag": tag}));
    let field = s.doc.control_ranges(StoryRef::Body).into_iter().find(|r| r.control.tag == tag).unwrap();
    let start = field.content_start();
    let first = s.doc.para_at(&start).unwrap().props_of_char(start.off);
    let revision = (first.ins, first.del);
    assert!(matches!(revision, (Some(_), None) | (None, Some(_))), "expected a single revision at the start of {tag}");
    for marker in [field.start, field.end] {
        let para = s.doc.para_mut(marker.story, &marker.path).unwrap();
        para.format(marker.off, marker.off + wordcraft_doc::para::OBJ.len_utf8(), &|c| (c.ins, c.del) = revision).unwrap();
    }
}

/// Both markers share the revision of a, but bc is untracked. The last
/// cell has a change that the reverse pass would resolve before reaching the field.
fn split_field(insertion: bool) -> Session {
    let mut s = table(&[&["1", "first"], &["2", if insertion { "bc" } else { "abc" }], &["3", "xyz"]]);
    run(&mut s, "review.trackChanges", json!({"value": true}));
    for row in [1, 2] {
        let start = cell(row, 1);
        if insertion {
            run(&mut s, "caret.set", json!({"pos": start}));
            run(&mut s, "text.insert", json!({"text": "a", "raw": true}));
        } else {
            run(&mut s, "select.range", json!({"anchor": start, "focus": Pos { off: 1, ..start.clone() }}));
            run(&mut s, "text.delete", json!({}));
        }
    }
    run(&mut s, "review.trackChanges", json!({"value": false}));
    run(&mut s, "select.range", json!({"anchor": cell(1, 1), "focus": Pos { off: 3, ..cell(1, 1) }}));
    wrap_tracked_field(&mut s, "field");
    run(&mut s, "developer.properties", json!({"control": "field", "lockDelete": true}));
    run(&mut s, "caret.set", json!({"pos": cell(0, 1)}));
    run(&mut s, "table.selectColumn", json!({}));
    s
}

#[test]
fn rejecting_disjoint_insertions_cannot_strip_a_delete_locked_field() {
    let mut s = split_field(true);
    refused(&mut s, "review.reject", "field");
    run(&mut s, "review.accept", json!({}));
    let kept = run(&mut s, "developer.control", json!({"control": "field"}));
    assert_eq!(kept["text"], "abc");
    assert_eq!(kept["lockDelete"], true);
    assert_eq!(run(&mut s, "review.changes", json!({})), json!([]));
}

#[test]
fn accepting_disjoint_deletions_cannot_strip_a_delete_locked_field() {
    let mut s = split_field(false);
    let before = s.doc.clone();
    run(&mut s, "review.reject", json!({}));
    let kept = s.doc.clone();
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc, before);
    refused(&mut s, "review.accept", "field");
    run(&mut s, "edit.redo", json!({}));
    assert_eq!(s.doc, kept);
}

#[test]
fn a_gap_in_a_removed_field_still_requires_permission_to_edit_its_text() {
    let mut s = split_field(true);
    run(&mut s, "developer.properties", json!({"control": "field", "lockDelete": false, "lockEdit": true}));
    run(&mut s, "table.selectColumn", json!({}));
    refused(&mut s, "review.reject", "field");
    run(&mut s, "developer.properties", json!({"control": "field", "lockEdit": false}));
    run(&mut s, "table.selectColumn", json!({}));
    run(&mut s, "review.reject", json!({}));
    assert!(s.doc.control_ranges(StoryRef::Body).is_empty());
    assert_eq!(s.doc.para_at(&cell(1, 1)).unwrap().text, "bc");
}

#[test]
fn reviewing_only_the_letter_keeps_the_delete_locked_field() {
    let mut s = split_field(true);
    let field = s.doc.control_ranges(StoryRef::Body).pop().unwrap();
    let a = field.content_start();
    let b = Pos { off: a.off + 1, ..a.clone() };
    let mut direct = Session::new(s.doc.clone());
    run(&mut direct, "select.range", json!({"anchor": a, "focus": b}));
    run(&mut direct, "text.delete", json!({}));
    run(&mut s, "select.range", json!({"anchor": a, "focus": b}));
    let (before, sel) = (s.doc.clone(), s.sel.clone());
    run(&mut s, "review.reject", json!({}));
    assert_eq!(s.doc, direct.doc);
    let kept = s.doc.control_ranges(StoryRef::Body).pop().unwrap();
    assert_eq!(kept.control, field.control);
    assert_eq!(s.doc.control_text(&kept), "bc");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc, before);
    assert_eq!(s.sel, sel);
}

#[test]
fn rejecting_a_move_cannot_strip_its_destination_field_outside_the_column() {
    let mut s = table(&[&["1", "2"], &["Move me. here", "there"]]);
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.text", json!({"text": "Move me."}));
    run(&mut s, "edit.cut", json!({}));
    run(&mut s, "caret.set", json!({"pos": cell(1, 1)}));
    run(&mut s, "edit.paste", json!({}));
    run(&mut s, "review.trackChanges", json!({"value": false}));
    assert_eq!(s.doc.revisions.iter().filter(|r| r.move_name.is_some()).count(), 2);
    let text = s.doc.para_at(&cell(1, 1)).unwrap().text.clone();
    run(&mut s, "select.range", json!({"anchor": cell(1, 1), "focus": Pos { off: text.len(), ..cell(1, 1) }}));
    wrap_tracked_field(&mut s, "to");
    run(&mut s, "developer.properties", json!({"control": "to", "lockDelete": true}));
    run(&mut s, "caret.set", json!({"pos": cell(0, 0)}));
    run(&mut s, "table.selectColumn", json!({}));
    refused(&mut s, "review.rejectAndNext", "to");
    run(&mut s, "review.accept", json!({}));
    assert_eq!(run(&mut s, "developer.control", json!({"control": "to"}))["text"], text);
    assert_eq!(run(&mut s, "review.changes", json!({})), json!([]));
}

#[test]
fn resolving_at_just_one_marker_cannot_orphan_a_delete_locked_field() {
    let mut s = split_field(true);
    let field = s.doc.control_ranges(StoryRef::Body).pop().unwrap();
    let a = field.content_start();
    let after = Pos { off: field.end.off + wordcraft_doc::para::OBJ.len_utf8(), ..field.end.clone() };
    for (anchor, focus) in [(field.start, Pos { off: a.off + 1, ..a }), (field.end, after)] {
        run(&mut s, "select.range", json!({"anchor": anchor, "focus": focus}));
        refused(&mut s, "review.reject", "field");
    }
}

/// Two changes inside plain text fields. The middle field may be locked against editing;
/// the last can be filled but not deleted. The locked first field has no change at all.
fn field_column(insertion: bool, locked: bool) -> Session {
    let mut s = table(&[&["1", "fixed"], &["2", "abc"], &["3", "xyz"]]);
    for text in ["fixed", "abc", "xyz"] {
        run(&mut s, "select.text", json!({"text": text}));
        run(&mut s, "developer.plainText", json!({"tag": text}));
    }
    run(&mut s, "review.trackChanges", json!({"value": true}));
    for letter in ["b", "y"] {
        run(&mut s, "select.text", json!({"text": letter}));
        if insertion {
            run(&mut s, "select.collapse", json!({}));
            run(&mut s, "text.insert", json!({"text": "+", "raw": true}));
        } else {
            run(&mut s, "text.delete", json!({}));
        }
    }
    run(&mut s, "review.trackChanges", json!({"value": false}));
    run(&mut s, "developer.properties", json!({"control": "fixed", "lockEdit": true}));
    run(&mut s, "developer.properties", json!({"control": "abc", "lockEdit": locked}));
    run(&mut s, "developer.properties", json!({"control": "xyz", "lockDelete": true}));
    if !locked {
        run(&mut s, "review.restrict", json!({"mode": "forms"}));
    }
    run(&mut s, "caret.set", json!({"pos": cell(0, 1)}));
    run(&mut s, "table.selectColumn", json!({}));
    s
}

#[test]
fn rejecting_an_insertion_in_a_locked_field_refuses_the_whole_column() {
    refused(&mut field_column(true, true), "review.reject", "abc");
}

#[test]
fn accepting_a_deletion_in_a_locked_field_refuses_the_whole_column() {
    refused(&mut field_column(false, true), "review.accept", "abc");
}

#[test]
fn a_locked_change_can_still_be_visited_and_kept() {
    let mut s = field_column(true, true);
    run(&mut s, "caret.set", json!({"pos": cell(0, 1)}));
    run(&mut s, "review.nextChange", json!({}));
    assert_eq!(s.sel.anchor.path, cell(1, 1).path);
    refused(&mut s, "review.reject", "abc");
    run(&mut s, "review.acceptAndNext", json!({}));
    assert_eq!(s.sel.anchor.path, cell(2, 1).path);
    assert_eq!(s.selected_text(), "+");
}

#[test]
fn review_can_keep_locked_text_and_remove_text_in_fillable_fields() {
    for (insertion, command, locked, expected) in [
        (true, "review.accept", true, ["fixed", "a+bc", "x+yz"]),
        (false, "review.reject", true, ["fixed", "abc", "xyz"]),
        (true, "review.reject", false, ["fixed", "abc", "xyz"]),
        (false, "review.accept", false, ["fixed", "ac", "xz"]),
    ] {
        let mut s = field_column(insertion, locked);
        let before = s.doc.clone();
        run(&mut s, command, json!({}));
        let fields = s.doc.control_ranges(StoryRef::Body);
        assert_eq!(fields.iter().map(|r| s.doc.control_text(r)).collect::<Vec<_>>(), expected);
        assert_eq!(run(&mut s, "review.changes", json!({})), json!([]));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.doc, before);
    }
}

#[test]
fn rejecting_a_break_cannot_join_paragraphs_inside_a_locked_field() {
    let mut s = table(&[&["1", "2"], &["3", "alpha beta"]]);
    run(&mut s, "select.text", json!({"text": "alpha beta"}));
    run(&mut s, "developer.richText", json!({"tag": "field"}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.text", json!({"text": "beta"}));
    run(&mut s, "select.collapse", json!({}));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "review.trackChanges", json!({"value": false}));
    run(&mut s, "developer.properties", json!({"control": "field", "lockEdit": true}));
    run(&mut s, "table.selectColumn", json!({}));
    refused(&mut s, "review.reject", "field");
}

#[test]
fn rejecting_a_whole_inserted_control_checks_its_deletion_lock_across_runs() {
    for lock_delete in [false, true] {
        let mut s = table(&[&["1", "2"], &["3", ""]]);
        run(&mut s, "review.trackChanges", json!({"value": true}));
        run(&mut s, "text.insert", json!({"text": "abc", "raw": true}));
        run(&mut s, "review.trackChanges", json!({"value": false}));
        // Bold splits the inserted field into several runs.
        run(&mut s, "select.text", json!({"text": "abc"}));
        wrap_tracked_field(&mut s, "field");
        run(&mut s, "select.text", json!({"text": "b"}));
        run(&mut s, "format.bold", json!({}));
        run(&mut s, "developer.properties", json!({"control": "field", "lockEdit": !lock_delete, "lockDelete": lock_delete}));
        run(&mut s, "table.selectColumn", json!({}));
        if lock_delete {
            refused(&mut s, "review.reject", "field");
        } else {
            let before = s.doc.clone();
            run(&mut s, "review.reject", json!({}));
            assert!(s.doc.control_ranges(StoryRef::Body).is_empty());
            assert!(s.doc.para_at(&cell(1, 1)).unwrap().is_empty());
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(s.doc, before);
        }
    }
}

#[test]
fn reviewing_a_move_checks_the_end_removed_outside_the_column() {
    for (command, column, locked) in [("review.acceptAndNext", 1, "from"), ("review.rejectAndNext", 0, "to")] {
        let mut s = table(&[&["1", "2"], &["a Move this. b", "x yz"]]);
        for (text, tag) in [("a Move this. b", "from"), ("x yz", "to")] {
            run(&mut s, "select.text", json!({"text": text}));
            run(&mut s, "developer.plainText", json!({"tag": tag}));
        }
        run(&mut s, "review.trackChanges", json!({"value": true}));
        run(&mut s, "select.text", json!({"text": "Move this."}));
        run(&mut s, "edit.cut", json!({}));
        run(&mut s, "select.text", json!({"text": "yz"}));
        run(&mut s, "select.collapse", json!({}));
        run(&mut s, "edit.paste", json!({}));
        run(&mut s, "review.trackChanges", json!({"value": false}));
        assert_eq!(s.doc.revisions.iter().filter(|r| r.move_name.is_some()).count(), 2);
        run(&mut s, "developer.properties", json!({"control": locked, "lockEdit": true}));
        run(&mut s, "caret.set", json!({"pos": cell(0, column)}));
        run(&mut s, "table.selectColumn", json!({}));
        refused(&mut s, command, locked);
        // The other decision keeps the locked end. It may remove the selected end.
        let choice = if column == 1 { "review.reject" } else { "review.accept" };
        let before = run(&mut s, "developer.control", json!({"control": locked}));
        run(&mut s, choice, json!({}));
        assert_eq!(run(&mut s, "developer.control", json!({"control": locked})), before);
        assert_eq!(run(&mut s, "review.changes", json!({})), json!([]));
    }
}

/// The corners of this block are the first and the last letter of the text. It is no selection of the
/// whole document all the same, so a changed style stays to be reviewed.
#[test]
fn a_block_from_the_first_to_the_last_letter_is_not_the_whole_document() {
    let changed = |s: &Session| s.doc.styles.styles.iter().any(|st| st.chr_change.is_some() || st.para_change.is_some());
    let restyled = || {
        let mut s = Session::new(Document::from_text("a-b\na-b"));
        track(&mut s);
        run(&mut s, "review.trackChanges", json!({"value": true}));
        run(&mut s, "styles.modify", json!({"style": "Normal", "chr": {"italic": true}}));
        run(&mut s, "review.trackChanges", json!({"value": false}));
        assert!(changed(&s));
        s
    };
    let (mut block, mut all) = (restyled(), restyled());
    run(&mut block, "select.column", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(1, 4)}));
    run(&mut all, "select.all", json!({}));
    assert_eq!(block.sel, all.sel);
    for (mut s, stays) in [(block, true), (all, false)] {
        run(&mut s, "review.accept", json!({}));
        assert_eq!((written(&s).as_str(), changed(&s)), ("a+b|a+b", stays));
    }
}

/// Reject on a block: its pieces in the paragraph at `path`, what it has to leave there (the letters that aren't both
/// inserted and in a piece of the block), and what it leaves.
fn rejected(mut s: Session, story: StoryRef, path: &Path) -> (Vec<std::ops::Range<usize>>, String, String) {
    let pieces: Vec<_> = s.column_segments().unwrap().iter().filter(|(a, _)| a.path == *path).map(|(a, b)| a.off..b.off).collect();
    let before = s.doc.para(story, path).unwrap();
    let inserted: Vec<_> = before.run_ranges().filter(|(_, props)| props.ins.is_some()).map(|(run, _)| run).collect();
    let within = |ranges: &[std::ops::Range<usize>], at| ranges.iter().any(|range| range.contains(&at));
    let left = before.text.char_indices().filter(|&(at, _)| !(within(&pieces, at) && within(&inserted, at))).map(|(_, c)| c).collect();
    run(&mut s, "review.reject", json!({}));
    let text = s.doc.para(story, path).unwrap().text.clone();
    (pieces, left, text)
}

/// A table over several pages whose heading row repeats, with the caret in its first cell.
fn repeated_heading(margins: &str) -> Session {
    let mut s = super::s();
    run(&mut s, "layout.margins", json!({"preset": margins}));
    run(&mut s, "insert.table", json!({"rows": 100, "cols": 2}));
    run(&mut s, "caret.set", json!({"pos": cell(0, 0)}));
    run(&mut s, "table.repeatHeader", json!({"value": true}));
    assert!(s.layout().pages.len() > 1);
    s
}

/// The heading is on every page, and the block has its piece once for each of them. The first pass
/// moves the text that stands behind it to the place of the piece.
#[test]
fn a_change_in_a_repeated_heading_row_is_resolved_once() {
    for (command, result) in [("review.accept", "x{+}y"), ("review.reject", "x-{+}y")] {
        let mut s = repeated_heading("normal");
        run(&mut s, "text.insert", json!({"text": "x-y", "raw": true}));
        track(&mut s);
        run(&mut s, "select.column", json!({"anchor": Pos { off: 1, ..cell(0, 0) }, "focus": Pos { off: 2, ..cell(0, 0) }}));
        assert!(s.column_segments().unwrap().len() > 1, "one piece for each page");
        run(&mut s, command, json!({}));
        assert_eq!(written(&s).split('|').next(), Some(result), "{command}");
    }
}

/// With mirrored margins the heading stands at another x on every second page, so its pieces overlap.
#[test]
fn overlapping_pieces_of_a_repeated_heading_row_are_resolved_once() {
    let mut s = repeated_heading("mirrored");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "text.insert", json!({"text": "abcdefghijklmnopqrstuvwxyz", "raw": true}));
    run(&mut s, "select.column", json!({"anchor": Pos { off: 6, ..cell(0, 0) }, "focus": Pos { off: 18, ..cell(0, 0) }}));
    let (pieces, left, text) = rejected(s, StoryRef::Body, &cell(0, 0).path);
    assert!(pieces.iter().any(|p| *p != pieces[0] && p.start < pieces[0].end && pieces[0].start < p.end), "they overlap: {pieces:?}");
    assert_eq!(text, left);
}

#[test]
fn a_column_with_equal_corners_resolves_the_text_in_a_repeated_heading() {
    let mut s = repeated_heading("mirrored");
    let start = cell(0, 0);
    run(&mut s, "text.insert", json!({"text": "x", "raw": true}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "text.insert", json!({"text": "²", "raw": true}));
    let end = s.sel.focus.clone();
    run(&mut s, "caret.set", json!({"pos": cell(0, 1)}));
    run(&mut s, "text.insert", json!({"text": "next", "raw": true}));

    // With no width the block acts like a caret: visit the insertion without rejecting it.
    run(&mut s, "select.column", json!({"anchor": start, "focus": start}));
    run(&mut s, "review.reject", json!({}));
    assert_eq!(s.selected_text(), "²");

    // Alt-drag from the start of the heading to the same place on page two. The second
    // copy stands further left, so the block covers its text but none of the first copy.
    let rects = s.layout().selection_rects(&s.doc, &start, &end, 0);
    let [from, to] = [rects[0], rects[1]].map(|(page, r)| json!({"page": page, "x": r.x, "y": r.y + r.h / 2.0}));
    run(&mut s, "select.column", json!({"from": from, "to": to}));
    assert_eq!(s.sel, crate::Selection::caret(start.clone()));
    assert!(s.selected_text().contains("x²"));
    run(&mut s, "review.rejectAndNext", json!({}));
    assert_eq!(s.doc.para_at(&start).unwrap().text, "x");
    assert_eq!(s.selected_text(), "next");
    run(&mut s, "edit.undo", json!({}));
    assert!(s.selected_text().contains("x²"));

    // The same block includes the cell's formatting as well as the insertion.
    run(&mut s, "caret.set", json!({"pos": start}));
    run(&mut s, "table.shading", json!({"color": "FFFF00"}));
    run(&mut s, "select.column", json!({"from": from, "to": to}));
    run(&mut s, "review.acceptAndNext", json!({}));
    assert_eq!(s.selected_text(), "next");
}

/// With the end of the block on the second page, the lines there come before those of the first page.
#[test]
fn the_lines_of_a_note_over_two_pages_are_resolved_from_the_last_to_the_first() {
    let mut s = super::s();
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "references.footnote", json!({}));
    let words: Vec<String> = (0..1500).map(|i| format!("w{i}")).collect();
    run(&mut s, "text.insert", json!({"text": words.join(" "), "raw": true}));
    let end = s.sel.focus.clone();
    let layout = s.layout();
    // The first letters of every line, from the first line of the note to the last.
    let [(first, x, top), (last, _, bottom)] = [(0, 0), (end.off, 1)].map(|(off, page)| {
        let caret = layout.caret_on(&Pos { off, ..end.clone() }, page).unwrap();
        (caret.page, caret.x, caret.top + caret.height / 2.0)
    });
    assert_eq!((first, last), (0, 1));
    let (from, to) = (json!({"page": first, "x": x, "y": top}), json!({"page": last, "x": x + 60.0, "y": bottom}));
    run(&mut s, "select.column", json!({"from": from, "to": to}));
    let (pieces, left, text) = rejected(s, end.story, &end.path);
    assert!(pieces.windows(2).any(|two| two[0].start > two[1].start), "not in the order of the text");
    assert_eq!(text, left);
}
