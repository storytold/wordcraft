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
