//! Right-to-left editing commands: paragraph direction, alignment as seen on the page, font
//! commands on Persian text, arrow keys in bidirectional text, DOCX save and open.

use serde_json::json;
use std::sync::Arc;
use wordcraft_doc::props::Align;
use wordcraft_doc::{Path, Pos, StoryRef};

use crate::Session;

fn run(s: &mut Session, id: &str, v: serde_json::Value) -> serde_json::Value {
    s.run(id, &v).unwrap_or_else(|e| panic!("{id}: {e}"))
}

/// A session with `text` (paragraphs split on `\n`), every paragraph right to left when `rtl`.
fn session(text: &str, rtl: bool) -> Session {
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "document.setText", json!({"text": text}));
    if rtl {
        run(&mut s, "select.all", json!({}));
        run(&mut s, "para.rtl", json!({}));
        run(&mut s, "caret.docStart", json!({}));
    }
    s
}

fn props(s: &Session, i: usize) -> wordcraft_doc::props::ParaProps {
    s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(i)).unwrap().props.clone()
}

fn caret_x(s: &mut Session) -> f32 {
    let l = s.layout();
    l.caret(&s.sel.focus).unwrap().x
}

#[test]
fn right_arrow_moves_right_across_cells_with_rtl_text_without_bouncing() {
    let mut s = session("", false);
    run(&mut s, "insert.table", json!({"rows": 4, "cols": 4}));
    run(&mut s, "text.tab", json!({}));
    run(&mut s, "text.insert", json!({"text": "אבג"}));
    let mut x = caret_x(&mut s);
    let mut cols = Vec::new();
    for step in 0..4 {
        run(&mut s, "caret.right", json!({}));
        let next = caret_x(&mut s);
        assert!(next >= x - 0.01, "Right moved left at step {step}: {x:.1} -> {next:.1}, at {:?}", s.sel.focus);
        x = next;
        cols.push(s.sel.focus.path.cell().map(|(_, _, c)| c));
    }
    assert_eq!(cols, [Some(1), Some(1), Some(1), Some(2)], "Right crosses into the cell to the right");
}

fn cell_col(s: &Session) -> Option<usize> {
    s.sel.focus.path.cell().map(|(_, _, c)| c)
}

#[test]
fn left_arrow_moves_left_across_cells_with_rtl_text_without_bouncing() {
    let mut s = session("", false);
    run(&mut s, "insert.table", json!({"rows": 4, "cols": 4}));
    run(&mut s, "text.tab", json!({}));
    run(&mut s, "text.tab", json!({}));
    run(&mut s, "text.insert", json!({"text": "אבג"}));
    let mut x = caret_x(&mut s);
    for step in 0..2 {
        run(&mut s, "caret.left", json!({}));
        let next = caret_x(&mut s);
        assert!(next <= x + 0.01, "Left moved right at step {step}: {x:.1} -> {next:.1}, at {:?}", s.sel.focus);
        x = next;
        let expected = 1 - step;
        assert_eq!(cell_col(&s), Some(expected), "Left crosses into the cell to the left");
    }
}

#[test]
fn shift_right_extends_across_the_visual_cell_edge() {
    let mut s = session("", false);
    run(&mut s, "insert.table", json!({"rows": 4, "cols": 4}));
    run(&mut s, "text.tab", json!({}));
    run(&mut s, "text.insert", json!({"text": "אבג"}));
    for _ in 0..3 {
        run(&mut s, "caret.right", json!({}));
    }
    assert_eq!(s.sel.focus.off, 0, "at the start edge");
    let anchor = s.sel.focus.clone();
    run(&mut s, "caret.right", json!({"extend": true}));
    assert_eq!(s.sel.anchor, anchor, "Shift keeps the anchor in the cell");
    assert!(s.sel.focus.off > 0, "Shift+Right takes the cell through its end mark, at {:?}", s.sel.focus);
    assert_eq!(cell_col(&s), Some(1), "still the cell it started in, at {:?}", s.sel.focus);
}

#[test]
fn right_arrow_gets_past_a_merged_cell_with_a_hidden_rtl_continuation() {
    use wordcraft_doc::props::VMerge;
    use wordcraft_doc::{Block, CharProps, Document, Paragraph, Table};

    let make = |bidi_visual: bool, row1_text: &str, row1_bidi: bool| {
        let mut t = Table::new(3, 2, 420.0);
        t.props.bidi_visual = bidi_visual;
        let para = |text: &str, bidi: bool| {
            let mut p = Paragraph::with_text(text, CharProps::default());
            if bidi {
                p.props.bidi = Some(true);
            }
            vec![Arc::new(Block::Para(p))]
        };
        t.rows[0].cells[0].blocks = para("top", false);
        t.rows[0].cells[1].blocks = para("אבג", true);
        t.rows[0].cells[1].props.vmerge = VMerge::Restart;
        t.rows[1].cells[0].blocks = para(row1_text, row1_bidi);
        t.rows[1].cells[1].blocks = para("", true);
        t.rows[1].cells[1].props.vmerge = VMerge::Continue;
        t.rows[2].cells[0].blocks = para("next", false);
        t.rows[2].cells[1].blocks = para("end", false);
        let mut d = Document::new();
        d.body = vec![Arc::new(Block::Table(t))];
        Session::new(d)
    };

    // LTR table: Right at the end of row 1 col 0 steps onto the requested side (the covered
    // continuation in col 1) and the next Right reaches row 2 col 0 instead of sticking.
    let mut s = make(false, "en", false);
    run(&mut s, "caret.set", json!({"pos": {"story": "body", "path": [0, 1, 0, 0], "off": 2}}));
    run(&mut s, "caret.right", json!({}));
    assert_eq!(s.sel.focus.path.0, [0, 1, 1, 0], "Right does not get held beside the covered continuation");
    run(&mut s, "caret.right", json!({}));
    assert_eq!((s.sel.focus.path.0.as_slice(), s.sel.focus.off), (&[0, 2, 0, 0][..], 0), "next Right reaches the next row");

    // RTL table: Left at the logical end of RTL text in row 1 col 0 steps onto the requested side
    // (the covered continuation in col 1) instead of being held as a wrong-side step.
    let mut s = make(true, "אבג", true);
    run(&mut s, "caret.set", json!({"pos": {"story": "body", "path": [0, 1, 0, 0], "off": "אבג".len()}}));
    run(&mut s, "caret.left", json!({}));
    assert_eq!(s.sel.focus.path.0, [0, 1, 1, 0], "Left does not get held beside the covered continuation");
}

#[test]
fn arrows_follow_visual_order_in_a_right_to_left_table() {
    let mut s = session("مرحبا", true);
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "insert.table", json!({"rows": 1, "cols": 4}));
    let rtl = s.doc.body.iter().find_map(|b| b.as_table()).is_some_and(|t| t.props.bidi_visual);
    assert!(rtl, "a table inserted in right-to-left text is right to left");
    run(&mut s, "text.tab", json!({}));
    assert_eq!(cell_col(&s), Some(1));
    run(&mut s, "caret.left", json!({}));
    assert_eq!(cell_col(&s), Some(2), "Left moves to the cell visually on the left");
    run(&mut s, "caret.right", json!({}));
    assert_eq!(cell_col(&s), Some(1), "Right returns to the middle cell");
    run(&mut s, "caret.right", json!({}));
    assert_eq!(cell_col(&s), Some(0), "Right moves to the cell visually on the right");
    run(&mut s, "caret.right", json!({}));
    assert_eq!(cell_col(&s), Some(0), "no cell lies right of the first visual cell");
}

/// The first and last paragraphs have no logical neighbour in one direction. That
/// doesn't mean there is no cell on the side the arrow points to, also around a table
/// that is alone in its cell.
#[test]
fn arrows_can_leave_the_first_and_last_rtl_paragraphs_of_a_story() {
    use wordcraft_doc::{Block, CharProps, Document, Paragraph, Table};

    for nested in [false, true] {
        let mut t = Table::new(1, 3, 420.0);
        for (col, cell) in t.rows[0].cells.iter_mut().enumerate() {
            let mut p = Paragraph::with_text("אבג", CharProps::default());
            p.props.bidi = Some(true);
            cell.blocks = vec![Arc::new(Block::Para(p))];
            if nested && col != 1 {
                let mut inner = Table::new(1, 1, 120.0);
                inner.rows[0].cells[0].blocks = std::mem::take(&mut cell.blocks);
                cell.blocks = vec![Arc::new(Block::Table(inner))];
            }
        }
        let mut d = Document::new();
        d.body = vec![Arc::new(Block::Table(t))];
        let mut s = Session::new(d);
        let end = "אבג".len();
        for (col, off, key, to) in [(0, 0, "caret.right", end), (2, end, "caret.left", 0)] {
            let path = if nested { vec![0, 0, col, 0, 0, 0, 0] } else { vec![0, 0, col, 0] };
            run(&mut s, "caret.set", json!({"pos": {"story": "body", "path": path, "off": off}}));
            assert_eq!(s.sel.focus.path.0, path);
            run(&mut s, key, json!({}));
            assert_eq!((cell_col(&s), s.sel.focus.off), (Some(1), to), "{key} enters the facing edge of the middle cell, nested: {nested}");
        }
    }
}

#[test]
fn ordinary_cell_steps_do_not_skip_paragraphs_in_the_next_cell() {
    let mut s = session("", false);
    run(&mut s, "insert.table", json!({"rows": 1, "cols": 2}));
    for i in 0..2 {
        if i > 0 {
            run(&mut s, "text.tab", json!({}));
        }
        run(&mut s, "text.insert", json!({"text":"first"}));
        run(&mut s, "text.newParagraph", json!({}));
        run(&mut s, "text.insert", json!({"text":"last"}));
    }
    run(&mut s, "caret.set", json!({"pos": {"story":"body", "path":[0,0,0,1], "off":4}}));
    let before = s.sel.focus.clone();
    run(&mut s, "caret.right", json!({}));
    assert_eq!(s.sel.focus.path.0, [0, 0, 1, 0]);
    assert_eq!(s.sel.focus.off, 0);
    run(&mut s, "caret.left", json!({}));
    assert_eq!(s.sel.focus, before);
}

#[test]
fn right_arrow_steps_between_paragraphs_inside_one_cell() {
    let mut s = session("", false);
    run(&mut s, "insert.table", json!({"rows": 1, "cols": 3}));
    run(&mut s, "text.tab", json!({}));
    run(&mut s, "text.insert", json!({"text": "אבג"}));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "text.insert", json!({"text": "דהו"}));
    let cell = s.sel.focus.path.cell();
    for _ in 0..3 {
        run(&mut s, "caret.right", json!({}));
    }
    assert_eq!(s.sel.focus.path.0, [0, 0, 1, 1], "at the second paragraph's start edge");
    run(&mut s, "caret.right", json!({}));
    assert_eq!(s.sel.focus.path.cell(), cell, "Right stays in the cell");
    assert_eq!(s.sel.focus.path.0, [0, 0, 1, 0], "and moves to the paragraph before it");
}

#[test]
fn right_arrow_crosses_wrapped_lines_before_leaving_a_cell() {
    let text = "אבגדהוזחטיכלמנסעפצקרשת אבגדהוזחטיכלמנסעפצקרשת";
    let mut s = session("", false);
    run(&mut s, "insert.table", json!({"rows": 1, "cols": 3}));
    run(&mut s, "text.tab", json!({}));
    run(&mut s, "text.insert", json!({"text": text}));
    run(&mut s, "table.columnWidth", json!({"width": 40.0}));
    let cell = s.sel.focus.path.cell();
    for _ in 0..200 {
        if s.sel.focus.off == 0 {
            break;
        }
        run(&mut s, "caret.right", json!({}));
        assert_eq!(s.sel.focus.path.cell(), cell, "wrapped lines keep the caret in its cell");
    }
    assert_eq!(s.sel.focus.off, 0, "Right traversed the wrapped paragraph to its start");
    run(&mut s, "caret.right", json!({}));
    assert_eq!(cell_col(&s), Some(2), "past the paragraph start edge Right enters the cell on the right");
}

#[test]
fn arrows_skip_hidden_deletions_when_crossing_a_cell_edge() {
    let mut s = session("", false);
    run(&mut s, "insert.table", json!({"rows": 1, "cols": 3}));
    run(&mut s, "text.tab", json!({}));
    run(&mut s, "text.insert", json!({"text": "אבגד"}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.text", json!({"text": "בג"}));
    run(&mut s, "text.delete", json!({}));
    run(&mut s, "review.markup", json!({"value": "noMarkup"}));
    let cell0 = json!({"story": "body", "path": [0, 0, 0, 0], "off": 0});
    run(&mut s, "caret.set", json!({"pos": cell0}));
    let mut reached = false;
    for _ in 0..12 {
        run(&mut s, "caret.right", json!({}));
        let off = s.sel.focus.off;
        // The hidden deletion ("בג") is bytes 2..6 of the paragraph.
        assert!(off <= 2 || off >= 6, "caret stopped inside the hidden deletion at {off}");
        if cell_col(&s) == Some(2) {
            reached = true;
            break;
        }
    }
    assert!(reached, "Right crosses the cell holding the hidden deletion: {:?}", s.sel.focus);
}

#[test]
fn arrows_cross_a_row_boundary_past_a_hidden_vertical_merge() {
    use wordcraft_doc::{Block, Document, Paragraph, Table, para_block};

    for (rtl, text, next, back) in [(false, "end", "caret.right", "caret.left"), (true, "סוף", "caret.left", "caret.right")] {
        let mut table = Table::new(3, 2, 360.0);
        table.props.bidi_visual = rtl;
        table.merge(0, 1, 1, 1);
        let paragraph = |text, bidi| {
            let mut p = Paragraph::with_text(text, Default::default());
            p.props.bidi = Some(bidi);
            para_block(p)
        };
        table.rows[1].cells[0].blocks = vec![paragraph(text, rtl)];
        table.rows[1].cells[1].blocks = vec![paragraph("", true)];
        table.rows[2].cells[0].blocks = vec![paragraph(text, rtl)];
        let mut doc = Document::new();
        doc.body = vec![Arc::new(Block::Table(table))];
        let mut s = Session::new(doc);
        run(&mut s, "caret.set", json!({"pos": {"story":"body", "path":[0,1,0,0], "off":text.len()}}));
        let before = s.sel.focus.clone();
        run(&mut s, next, json!({}));
        assert_eq!(s.sel.focus.path.0, [0, 2, 0, 0], "{next} must reach the next visible row");
        assert_eq!(s.sel.focus.off, 0);
        run(&mut s, back, json!({}));
        assert_eq!(s.sel.focus, before, "{back} must return to the last visible text");
    }
}

#[test]
fn arrows_cross_visual_neighbours_of_a_merged_cell() {
    let cell = |r: u32, c: u32| json!({"story": "body", "path": [0, r, c, 0], "off": 0});
    let mut s = session("", false);
    run(&mut s, "insert.table", json!({"rows": 1, "cols": 4}));
    run(&mut s, "select.range", json!({"anchor": cell(0, 1), "focus": cell(0, 2)}));
    run(&mut s, "table.merge", json!({}));
    run(&mut s, "caret.set", json!({"pos": cell(0, 1)}));
    run(&mut s, "text.insert", json!({"text": "אבג"}));
    for _ in 0..3 {
        run(&mut s, "caret.right", json!({}));
    }
    run(&mut s, "caret.right", json!({}));
    assert_eq!(cell_col(&s), Some(2), "Right leaves the merged cell for the cell to its right");
    run(&mut s, "caret.set", json!({"pos": json!({"story": "body", "path": [0, 0, 1, 0], "off": 6})}));
    run(&mut s, "caret.left", json!({}));
    assert_eq!(cell_col(&s), Some(0), "Left leaves the merged cell for the cell to its left");
}

#[test]
fn arrow_keys_cross_into_a_rotated_cell() {
    let mut s = session("", false);
    run(&mut s, "insert.table", json!({"rows": 1, "cols": 3}));
    run(&mut s, "text.tab", json!({}));
    run(&mut s, "text.insert", json!({"text": "אבג"}));
    run(&mut s, "text.tab", json!({}));
    run(&mut s, "table.textDirection", json!({"value": "down"}));
    run(&mut s, "text.insert", json!({"text": "xy"}));
    run(&mut s, "caret.set", json!({"pos": json!({"story": "body", "path": [0, 0, 1, 0], "off": 0})}));
    run(&mut s, "caret.right", json!({}));
    assert_eq!(cell_col(&s), Some(2), "Right enters the rotated cell: {:?}", s.sel.focus);
}

/// A table of one row and three columns, right to left: the first column is at the right.
fn rtl_row() -> (Session, u32) {
    let mut s = session("مرحبا", true);
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "insert.table", json!({"rows": 1, "cols": 3}));
    let table = s.sel.focus.path.0[0];
    (s, table)
}

/// Up and Down in turned text go along it, so at the end of a cell they go on in document order.
#[test]
fn up_and_down_in_turned_text_leave_a_cell_of_a_right_to_left_table() {
    let (mut s, table) = rtl_row();
    let at = |col: u32, off: usize| json!({"pos": {"story": "body", "path": [table, 0, col, 0], "off": off}});
    for col in 0..3 {
        run(&mut s, "caret.set", at(col, 0));
        run(&mut s, "para.ltr", json!({}));
        run(&mut s, "table.textDirection", json!({"value": "down"}));
        run(&mut s, "text.insert", json!({"text": "xy"}));
    }
    for (key, col, off) in [("caret.up", 2, 0), ("caret.down", 0, 2)] {
        run(&mut s, "caret.set", at(col, off));
        run(&mut s, key, json!({}));
        assert_eq!(cell_col(&s), Some(1), "{key}: {:?}", s.sel.focus);
    }
}

/// The text of a table in a cell is in that cell too.
#[test]
fn arrows_go_by_the_cell_that_holds_a_table() {
    let (mut s, table) = rtl_row();
    let at = |col: u32, off: usize| json!({"pos": {"story": "body", "path": [table, 0, col, 0], "off": off}});
    for (col, text) in [(0, "one"), (1, ""), (2, "two")] {
        run(&mut s, "caret.set", at(col, 0));
        run(&mut s, "para.ltr", json!({}));
        if !text.is_empty() {
            run(&mut s, "text.insert", json!({"text": text}));
        }
        if col > 0 {
            run(&mut s, "insert.table", json!({"rows": 1, "cols": 2}));
        }
    }
    let press = |s: &mut Session, col: u32, off: usize, key: &str| {
        run(s, "caret.set", at(col, off));
        run(s, key, json!({}));
        s.sel.focus.path.0.clone()
    };
    assert_eq!(press(&mut s, 0, 3, "caret.right"), [table, 0, 0, 0], "no cell is to the right, though the next one in the document holds a table");
    assert_eq!(press(&mut s, 0, 0, "caret.left"), [table, 0, 1, 0, 0, 1, 0], "Left goes to the right column of the table in the cell on the left");
    assert_eq!(press(&mut s, 2, 3, "caret.right"), [table, 0, 2, 1, 0, 0, 0], "Right goes from the text to the table below it in the same cell");
    // The first cell of the table in the middle: the step leaves that table and the cell that holds it.
    run(&mut s, "caret.set", json!({"pos": {"story": "body", "path": [table, 0, 1, 0, 0, 0, 0], "off": 0}}));
    run(&mut s, "caret.left", json!({}));
    assert_eq!((s.sel.focus.path.0.as_slice(), s.sel.focus.off), (&[table, 0, 2, 0][..], 3), "Left goes out to the text of the cell on the left");
    // A file can have a cell that ends with a table.
    s.doc.table_mut(StoryRef::Body, &Path(vec![table])).unwrap().rows[0].cells[1].blocks.pop();
    run(&mut s, "caret.set", json!({"pos": {"story": "body", "path": [table, 0, 1, 0, 0, 1, 0], "off": 0}}));
    run(&mut s, "caret.right", json!({}));
    assert_eq!(s.sel.focus.path.0, [table, 0, 0, 0], "Right goes out to the cell on the right");
}

/// The columns of a table in the next cell lie side by side. The caret enters the one that faces the old cell, also where its text ends a
/// line higher than the text of the other one.
#[test]
fn an_arrow_enters_the_facing_column_of_a_table_in_the_next_cell() {
    // The second line of the columns is beside the caret in the large text.
    for (lines, size) in [((1, 1), 11), ((1, 2), 36), ((2, 1), 36)] {
        let (mut s, table) = rtl_row();
        let at = |path: &[u32], off: usize| Pos { story: StoryRef::Body, path: Path([&[table, 0], path].concat()), off };
        for outer in [2, 0] {
            run(&mut s, "caret.set", json!({"pos": at(&[outer, 0], 0)}));
            run(&mut s, "para.ltr", json!({}));
            run(&mut s, "insert.table", json!({"rows": 1, "cols": 2}));
            for (inner, text, count) in [(0, "aa", lines.0), (1, "bb", lines.1)] {
                run(&mut s, "caret.set", json!({"pos": at(&[outer, 0, 0, inner, 0], 0)}));
                run(&mut s, "text.insert", json!({"text": text}));
                for _ in 1..count {
                    run(&mut s, "text.newParagraph", json!({}));
                    run(&mut s, "text.insert", json!({"text": text}));
                }
            }
        }
        run(&mut s, "caret.set", json!({"pos": at(&[1, 0], 0)}));
        run(&mut s, "para.ltr", json!({}));
        run(&mut s, "format.size", json!({"size": size}));
        run(&mut s, "text.insert", json!({"text": "x"}));
        let line = |count: u32| if size > 11 { count - 1 } else { 0 };
        for (key, off, to) in [("caret.left", 0, at(&[2, 0, 0, 1, line(lines.1)], 2)), ("caret.right", 1, at(&[0, 0, 0, 0, line(lines.0)], 0))] {
            run(&mut s, "caret.set", json!({"pos": at(&[1, 0], off)}));
            run(&mut s, key, json!({}));
            assert_eq!(s.sel.focus, to, "{key}, with {lines:?} lines in the columns");
        }
    }
}

/// A line can be lower than a point, and the caret still enters that line and not the one above it.
#[test]
fn an_arrow_enters_a_line_of_less_than_a_point() {
    let (mut s, table) = rtl_row();
    let at = |col: u32, para: u32, off: usize| Pos { story: StoryRef::Body, path: Path(vec![table, 0, col, para]), off };
    run(&mut s, "caret.set", json!({"pos": at(0, 0, 0)}));
    run(&mut s, "para.ltr", json!({}));
    run(&mut s, "text.insert", json!({"text": "one"}));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "text.insert", json!({"text": "two"}));
    run(&mut s, "para.lineSpacing", json!({"exactly": 0.7}));
    // The middle of the large text is below both lines, so the last one is the nearest.
    run(&mut s, "caret.set", json!({"pos": at(1, 0, 0)}));
    run(&mut s, "para.ltr", json!({}));
    run(&mut s, "format.size", json!({"size": 48}));
    run(&mut s, "text.insert", json!({"text": "x"}));
    run(&mut s, "caret.right", json!({}));
    assert_eq!(s.sel.focus, at(0, 1, 0));
}

/// Turned text in a table of the next cell is beside the caret too, also with upright text elsewhere in that cell.
#[test]
fn an_arrow_enters_turned_text_beside_the_caret_in_a_table_of_the_next_cell() {
    let (mut s, table) = rtl_row();
    let at = |path: &[u32], off: usize| Pos { story: StoryRef::Body, path: Path([&[table, 0], path].concat()), off };
    for (outer, facing) in [(2, 1), (0, 0)] {
        run(&mut s, "caret.set", json!({"pos": at(&[outer, 0], 0)}));
        run(&mut s, "para.ltr", json!({}));
        run(&mut s, "insert.table", json!({"rows": 1, "cols": 2}));
        for inner in 0..2 {
            run(&mut s, "caret.set", json!({"pos": at(&[outer, 0, 0, inner, 0], 0)}));
            if inner == facing {
                run(&mut s, "table.textDirection", json!({"value": "down"}));
            }
            run(&mut s, "text.insert", json!({"text": "ab"}));
        }
    }
    run(&mut s, "caret.set", json!({"pos": at(&[1, 0], 0)}));
    run(&mut s, "para.ltr", json!({}));
    run(&mut s, "text.insert", json!({"text": "x"}));
    let mut went = Vec::new();
    for (key, off) in [("caret.left", 0), ("caret.right", 1)] {
        run(&mut s, "caret.set", json!({"pos": at(&[1, 0], off)}));
        run(&mut s, key, json!({}));
        went.push((s.sel.focus.path.0.clone(), s.sel.focus.off));
    }
    assert_eq!((went[0].0.as_slice(), went[1].0.as_slice()), (&at(&[2, 0, 0, 1, 0], 0).path.0[..], &at(&[0, 0, 0, 0, 0], 0).path.0[..]), "{went:?}");
}

/// A row can go on over pages, and the cell beside the caret may have no text on the caret's page. The caret enters that cell's
/// nearest line at the edge that faces the old cell.
#[test]
fn an_arrow_enters_a_cell_with_text_on_another_page_only() {
    let (mut s, table) = rtl_row();
    let at = |col: u32, para: u32, off: usize| json!({"pos": {"story": "body", "path": [table, 0, col, para], "off": off}});
    for (col, lines) in [(0, 2), (1, 60), (2, 2)] {
        run(&mut s, "caret.set", at(col, 0, 0));
        run(&mut s, "para.ltr", json!({}));
        for line in 0..lines {
            if line > 0 {
                run(&mut s, "text.newParagraph", json!({}));
            }
            run(&mut s, "text.insert", json!({"text": "text"}));
        }
    }
    let page = |s: &mut Session| s.layout().caret_on(&s.sel.focus, s.page_hint).map(|c| c.page);
    run(&mut s, "caret.set", at(1, 59, 4));
    assert_eq!(page(&mut s), Some(1), "the row is on two pages");
    run(&mut s, "caret.right", json!({}));
    assert_eq!((s.sel.focus.path.0.as_slice(), s.sel.focus.off), (&[table, 0, 0, 1][..], 0), "the left end of the last line on the right");
    // The left end of a right-to-left paragraph is its last position.
    run(&mut s, "caret.set", at(1, 59, 4));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "para.rtl", json!({}));
    run(&mut s, "text.insert", json!({"text": "אבג"}));
    assert_eq!(page(&mut s), Some(1));
    run(&mut s, "caret.left", json!({}));
    assert_eq!((s.sel.focus.path.0.as_slice(), s.sel.focus.off), (&[table, 0, 2, 1][..], 4), "the right end of the last line on the left");
}

/// An indented line begins at some distance from the edge where the caret comes in, and a line above or below it can be nearer.
#[test]
fn an_arrow_enters_a_cell_at_the_line_beside_the_caret() {
    let (mut s, table) = rtl_row();
    let at = |col: u32, para: u32, off: usize| Pos { story: StoryRef::Body, path: Path(vec![table, 0, col, para]), off };
    let plain = json!({"left": 0, "right": 0});
    for (col, first, second) in [(0, plain.clone(), json!({"left": 36})), (1, plain.clone(), plain.clone()), (2, json!({"right": 36}), plain)] {
        run(&mut s, "caret.set", json!({"pos": at(col, 0, 0)}));
        run(&mut s, "para.ltr", json!({}));
        run(&mut s, "text.insert", json!({"text": "one"}));
        run(&mut s, "text.newParagraph", json!({}));
        run(&mut s, "text.insert", json!({"text": "two"}));
        run(&mut s, "para.indents", second);
        run(&mut s, "caret.set", json!({"pos": at(col, 0, 0)}));
        run(&mut s, "para.indents", first);
    }
    for (key, start, to) in [("caret.right", at(1, 1, 3), at(0, 1, 0)), ("caret.left", at(1, 0, 0), at(2, 0, 3))] {
        run(&mut s, "caret.set", json!({"pos": start}));
        run(&mut s, key, json!({}));
        assert_eq!(s.sel.focus, to, "{key}");
    }
}

/// A row that goes on in the next column of text has two parts on one page.
#[test]
fn an_arrow_stays_in_the_part_of_the_row_that_holds_the_caret() {
    let (mut s, table) = rtl_row();
    run(&mut s, "layout.columns", json!({"count": 2}));
    let at = |col: u32, off: usize| Pos { story: StoryRef::Body, path: Path(vec![table, 0, col, 0]), off };
    let lines = ["ab"; 60].join("\n");
    for col in 0..3 {
        run(&mut s, "caret.set", json!({"pos": at(col, 0)}));
        run(&mut s, "para.ltr", json!({}));
        run(&mut s, "text.insert", json!({"text": lines}));
    }
    let place = |s: &mut Session, off: usize| s.layout().caret(&at(1, off)).map(|c| (c.page, c.top)).unwrap();
    let (start, end) = (place(&mut s, 30 * 3), place(&mut s, 59 * 3));
    assert!(start.0 == end.0 && end.1 < start.1, "the row goes on in the next column of the page: {start:?} {end:?}");
    run(&mut s, "caret.set", json!({"pos": at(1, lines.len())}));
    run(&mut s, "caret.right", json!({}));
    assert_eq!(s.sel.focus, at(0, 59 * 3), "the last line of the cell on the right");
}

/// The end of a line on the screen can be in the middle of its text. Where the arrow has nowhere to go, the caret stays there.
#[test]
fn an_arrow_with_nowhere_to_go_leaves_the_caret_in_mixed_text() {
    // In the last cell of a row, whose text before it is on the other side.
    for (rtl_table, dir, text, key, off) in [(false, "para.rtl", "abc אבג", "caret.right", 3), (true, "para.ltr", "אבג abc", "caret.left", 6)] {
        let mut s = session(if rtl_table { "مرحبا" } else { "text" }, rtl_table);
        run(&mut s, "caret.docStart", json!({}));
        run(&mut s, "insert.table", json!({"rows": 1, "cols": 3}));
        let table = s.sel.focus.path.0[0];
        let at = |off: usize| Pos { story: StoryRef::Body, path: Path(vec![table, 0, 2, 0]), off };
        run(&mut s, "caret.set", json!({"pos": at(0)}));
        run(&mut s, dir, json!({}));
        run(&mut s, "text.insert", json!({"text": text}));
        run(&mut s, "caret.set", json!({"pos": at(off)}));
        run(&mut s, key, json!({}));
        assert_eq!(s.sel.focus, at(off), "{key} in a table, right to left: {rtl_table}");
    }
    // At the start of the document.
    let mut s = session("abc אבג", true);
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 3)}));
    run(&mut s, "caret.right", json!({}));
    assert_eq!(s.sel.focus, Pos::body(0, 3));
}

/// The same with the text on the page after, where a hidden deletion comes first.
#[test]
fn an_arrow_skips_a_hidden_paragraph_in_a_cell_that_starts_on_the_next_page() {
    let mut s = session(&["مرحبا"; 26].join("\n"), true);
    run(&mut s, "caret.set", json!({"pos": Pos::body(25, 0)}));
    run(&mut s, "insert.table", json!({"rows": 1, "cols": 3}));
    let at = |col: u32, para: u32, off: usize| Pos { story: StoryRef::Body, path: Path(vec![25, 0, col, para]), off };
    // The lines on both sides are too high for what is left of the first page.
    for col in [0, 2] {
        run(&mut s, "caret.set", json!({"pos": at(col, 0, 0)}));
        run(&mut s, "para.ltr", json!({}));
        run(&mut s, "format.size", json!({"size": 300}));
        run(&mut s, "text.insert", json!({"text": "a"}));
        run(&mut s, "text.newParagraph", json!({}));
        run(&mut s, "text.insert", json!({"text": "b"}));
    }
    run(&mut s, "caret.set", json!({"pos": at(1, 0, 0)}));
    run(&mut s, "para.ltr", json!({}));
    run(&mut s, "text.insert", json!({"text": "text"}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    for col in [0, 2] {
        run(&mut s, "select.range", json!({"anchor": at(col, 0, 0), "focus": at(col, 1, 0)}));
        run(&mut s, "text.delete", json!({}));
    }
    run(&mut s, "review.markup", json!({"value": "noMarkup"}));
    let page = |s: &mut Session, pos: Pos| s.layout().caret(&pos).map(|c| c.page);
    for (key, off, to) in [("caret.right", 4, at(0, 1, 0)), ("caret.left", 0, at(2, 1, 1))] {
        assert_eq!((page(&mut s, at(1, 0, 0)), page(&mut s, to.clone())), (Some(1), Some(2)), "the text beside begins a page later");
        run(&mut s, "caret.set", json!({"pos": at(1, 0, off)}));
        run(&mut s, key, json!({}));
        assert_eq!(s.sel.focus, to, "{key}: the first line that is shown, at the facing edge");
    }
}

#[test]
fn direction_commands_change_only_the_reading_order() {
    let mut s = session("سلام دنیا\nHello", false);
    run(&mut s, "para.alignCenter", json!({}));
    run(&mut s, "para.rtl", json!({}));
    assert_eq!(props(&s, 0).bidi, Some(true));
    assert_eq!(props(&s, 0).align, Some(Align::Center), "direction doesn't touch alignment");
    // Left-to-right again, and `value: false` means the other direction.
    run(&mut s, "para.ltr", json!({}));
    assert_eq!(props(&s, 0).bidi, Some(false));
    run(&mut s, "para.ltr", json!({"value": false}));
    assert_eq!(props(&s, 0).bidi, Some(true));
    // A new right-to-left paragraph starts at the right margin (start-aligned).
    let mut s = session("متن", true);
    assert!((caret_x(&mut s) - 540.0).abs() < 0.5, "caret at {}", caret_x(&mut s));
}

#[test]
fn alignment_buttons_mean_what_they_show_in_rtl_paragraphs() {
    let mut s = session("متن فارسی", true);
    // Align Left in a right-to-left paragraph moves text to the left: its end edge.
    run(&mut s, "para.alignLeft", json!({}));
    assert_eq!(props(&s, 0).align, Some(Align::Right));
    let x_end = s.layout().caret(&Pos::body(0, "متن فارسی".len())).unwrap().x;
    assert!((x_end - 72.0).abs() < 0.5, "text ends at the left margin: {x_end}");
    // Align Right is the start edge; pressing it again keeps it there.
    run(&mut s, "para.alignRight", json!({}));
    assert_eq!(props(&s, 0).align, Some(Align::Left));
    run(&mut s, "para.alignRight", json!({}));
    assert_eq!(props(&s, 0).align, Some(Align::Left));
    // Logical values for scripts.
    run(&mut s, "para.align", json!({"value": "end"}));
    assert_eq!(props(&s, 0).align, Some(Align::Right));
    run(&mut s, "para.align", json!({"value": "right"}));
    assert_eq!(props(&s, 0).align, Some(Align::Left));
}

#[test]
fn para_set_on_page_follows_each_paragraphs_own_direction() {
    // The Paragraph dialog's alignment and indents are as seen on the page (#1346): over a
    // right-to-left and a left-to-right paragraph, Left is each one's own left side.
    let mut s = session("سلام دنیا\nHello", false);
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "para.rtl", json!({}));
    run(&mut s, "select.all", json!({}));
    let depth = s.undo_depth();
    run(&mut s, "para.set", json!({"props": {"spaceAfter": 6}, "onPage": {"align": "left", "left": 36}}));
    assert_eq!(s.undo_depth(), depth + 1, "one undo step");
    let (rtl, ltr) = (props(&s, 0), props(&s, 1));
    assert_eq!((rtl.align, rtl.indent_right, rtl.indent_left, rtl.space_after), (Some(Align::Right), Some(36.0), None, Some(6.0)));
    assert_eq!((ltr.align, ltr.indent_left, ltr.indent_right, ltr.space_after), (Some(Align::Left), Some(36.0), None, Some(6.0)));
    // A direction in `props` comes first: both are right to left now, so Right is their start.
    run(&mut s, "para.set", json!({"props": {"bidi": true}, "onPage": {"right": 18}}));
    assert_eq!((props(&s, 1).bidi, props(&s, 1).indent_left, props(&s, 1).indent_right), (Some(true), Some(18.0), None));
    assert!(s.run("para.set", &json!({"props": {}, "onPage": {"align": "middle"}})).is_err());
    // Undo takes each command back whole.
    run(&mut s, "edit.undo", json!({}));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!((props(&s, 0).align, props(&s, 0).indent_right, props(&s, 1).indent_left), (None, None, None));
}

#[test]
fn font_commands_reach_persian_text() {
    let mut s = session("کتاب خوب", true);
    run(&mut s, "select.all", json!({}));
    run(&mut s, "format.bold", json!({}));
    run(&mut s, "format.size", json!({"size": 18}));
    run(&mut s, "format.font", json!({"name": "Vazirmatn"}));
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let c = p.props_of_char(0).clone();
    let rc = s.doc.styles.resolve_char(None, &c).complex();
    assert_eq!((rc.font.as_str(), rc.size, rc.bold), ("Vazirmatn", 18.0, true), "the complex-script formatting follows");
    // Saved and reopened, Word sees bold and size for the Persian text too.
    let bytes = crate::io::save_bytes("x.docx", &s.doc).unwrap();
    let d = crate::io::open_bytes("x.docx", &bytes).unwrap();
    let c = d.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props_of_char(0).clone();
    let rc = d.styles.resolve_char(None, &c).complex();
    assert_eq!((rc.font.as_str(), rc.size, rc.bold), ("Vazirmatn", 18.0, true));
    assert_eq!(d.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.bidi, Some(true));
}

#[test]
fn font_commands_override_inherited_complex_script_properties_explicitly() {
    use wordcraft_doc::props::CharProps;

    let mut s = session("שלום ABC", true);
    Arc::make_mut(&mut s.doc.styles).default_chr.size_cs = Some(30.0);
    Arc::make_mut(&mut s.doc.styles).default_chr.bold_cs = Some(true);
    Arc::make_mut(&mut s.doc.styles).default_chr.italic_cs = Some(true);
    run(&mut s, "select.all", json!({}));
    run(&mut s, "format.bold", json!({"value": false}));
    run(&mut s, "format.italic", json!({"value": false}));
    run(&mut s, "format.size", json!({"size": 18}));
    for (command, expected_size) in [
        (None, 18.0),
        (Some("format.growFont"), 20.0),
        (Some("format.shrinkFont"), 18.0),
        (Some("format.growFont1"), 19.0),
        (Some("format.shrinkFont1"), 18.0),
    ] {
        if let Some(command) = command {
            run(&mut s, command, json!({}));
        }
        let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
        let c = p.props_of_char(0);
        assert_eq!((c.size_cs, c.bold_cs, c.italic_cs), (Some(expected_size), Some(false), Some(false)));
        let d = crate::io::open_bytes("x.docx", &crate::io::save_bytes("x.docx", &s.doc).unwrap()).unwrap();
        let c = d.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props_of_char(0);
        let cs = d.styles.resolve_char(None, c).complex();
        assert_eq!((cs.size, cs.bold, cs.italic), (expected_size, false, false));
    }
    // The font dialog's command keeps formatting both scripts when given one value.
    run(&mut s, "format.set", json!({"props": {"size": 10, "bold": true, "italic": true}}));
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let c: &CharProps = p.props_of_char(0);
    assert_eq!((c.size_cs, c.bold_cs, c.italic_cs), (Some(10.0), Some(true), Some(true)));
    // Callers can still supply distinct values explicitly, including false.
    run(&mut s, "format.set", json!({"props": {"size": 12, "sizeCs": 18, "bold": true, "boldCs": false, "italic": true, "italicCs": false}}));
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let c = p.props_of_char(0);
    assert_eq!((c.size, c.size_cs, c.bold_cs, c.italic_cs), (Some(12.0), Some(18.0), Some(false), Some(false)));
}

#[test]
fn bold_and_italic_buttons_follow_what_a_complex_script_run_shows() {
    // Thai marked `w:cs` with `w:b`/`w:i` and no `w:bCs`/`w:iCs` is drawn plain, so the buttons
    // are off and the first click makes it bold and italic.
    let mut s = session("ทดสอบ", false);
    let p = s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    for r in &mut p.runs {
        (r.props.cs, r.props.bold, r.props.italic) = (Some(true), Some(true), Some(true));
    }
    run(&mut s, "select.all", json!({}));
    let state = run(&mut s, "format.state", json!({}));
    assert_eq!((state["bold"].as_bool(), state["italic"].as_bool()), (Some(false), Some(false)));
    run(&mut s, "format.bold", json!({}));
    run(&mut s, "format.italic", json!({}));
    let c = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props_of_char(0).clone();
    assert_eq!((c.bold_cs, c.italic_cs), (Some(true), Some(true)));
    let state = run(&mut s, "format.state", json!({}));
    assert_eq!((state["bold"].as_bool(), state["italic"].as_bool()), (Some(true), Some(true)));

    // A right-to-left run is drawn with its complex-script values too.
    let mut s = session("שלום", true);
    let p = s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    for r in &mut p.runs {
        (r.props.rtl, r.props.bold, r.props.bold_cs, r.props.italic, r.props.italic_cs) =
            (Some(true), Some(true), Some(false), Some(true), Some(false));
    }
    run(&mut s, "select.all", json!({}));
    let state = run(&mut s, "format.state", json!({}));
    assert_eq!((state["bold"].as_bool(), state["italic"].as_bool()), (Some(false), Some(false)));
    run(&mut s, "format.bold", json!({}));
    run(&mut s, "format.italic", json!({}));
    let c = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props_of_char(0).clone();
    assert_eq!((c.bold, c.bold_cs, c.italic, c.italic_cs), (Some(true), Some(true), Some(true), Some(true)));
}

#[test]
fn arrow_keys_move_visually_in_rtl_text() {
    let fa = "سلام دنیا";
    let mut s = session(fa, true);
    // From the start (the right edge), Left moves forward through the text.
    let x0 = caret_x(&mut s);
    run(&mut s, "caret.left", json!({}));
    assert!(s.sel.focus.off > 0, "Left moves to the next character in right-to-left text");
    assert!(caret_x(&mut s) < x0, "and the caret moves left on the screen");
    run(&mut s, "caret.right", json!({}));
    assert_eq!(s.sel.focus.off, 0);
    // Right at the start edge goes nowhere in the first paragraph (no previous one).
    run(&mut s, "caret.right", json!({}));
    assert_eq!(s.sel.focus.off, 0);
    // Left all the way reaches the end, then the next paragraph.
    let mut s = session(&format!("{fa}\nبعدی"), true);
    // (Stepping until the paragraph changes: the لا ligature is one caret position for two letters.)
    let mut steps = 0;
    while s.sel.focus.path.last() == 0 && steps < 40 {
        run(&mut s, "caret.left", json!({}));
        steps += 1;
    }
    assert!(steps <= fa.chars().count() + 1, "{steps} steps");
    assert_eq!(s.sel.focus.path.last(), 1, "past the left end of the line: the next paragraph");
    assert_eq!(s.sel.focus.off, 0, "at its start (right edge)");
    // Shift+Left selects forward in logical order.
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "caret.left", json!({"extend": true}));
    let (a, b) = s.sel.ordered();
    assert_eq!((a.off, b.off > 0), (0, true));
    // Left with a selection collapses to its left edge: the logical end.
    run(&mut s, "caret.left", json!({}));
    assert_eq!(s.sel.focus.off, b.off);
}

#[test]
fn arrow_keys_skip_hidden_deletions_in_rtl_text() {
    let text = "אבגדה";
    let mut s = session(text, true);
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.text", json!({"text": "בגד"}));
    run(&mut s, "text.delete", json!({}));
    run(&mut s, "review.markup", json!({"value": "noMarkup"}));

    for (command, from, to, direction) in [("caret.left", 0, text.len(), -1.0), ("caret.right", text.len(), 0, 1.0)] {
        s.sel = crate::Selection::caret(Pos::body(0, from));
        for _ in 0..2 {
            let before = caret_x(&mut s);
            run(&mut s, command, json!({}));
            assert!((caret_x(&mut s) - before) * direction > 0.01, "{command} moves to the next visual stop");
            assert!(s.sel.focus.off <= "א".len() || s.sel.focus.off >= "אבגד".len());
        }
        assert_eq!(s.sel.focus.off, to);
    }
}

#[test]
fn arrow_keys_in_mixed_text_visit_each_position() {
    // A left-to-right paragraph with a Persian word: Right walks across the screen.
    let t = "ab سلام cd";
    let mut s = session(t, false);
    let mut xs = vec![caret_x(&mut s)];
    for _ in 0..30 {
        let before = s.sel.focus.clone();
        run(&mut s, "caret.right", json!({}));
        if s.sel.focus == before {
            break;
        }
        xs.push(caret_x(&mut s));
    }
    assert!(xs.windows(2).all(|w| w[1] > w[0]), "each Right moves right: {xs:?}");
    assert_eq!(s.sel.focus.off, t.len(), "ends at the end of the paragraph");
}

#[test]
fn word_moves_follow_reading_order() {
    let mut s = session("یک دو سه", true);
    run(&mut s, "caret.wordLeft", json!({}));
    assert!(s.sel.focus.off > 0, "Ctrl+Left goes to the next word in right-to-left text");
    run(&mut s, "caret.wordRight", json!({}));
    assert_eq!(s.sel.focus.off, 0);
}

#[test]
fn word_moves_skip_hidden_deletions_in_rtl_text() {
    let mut s = session("אב גדה וז", true);
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.text", json!({"text": "גדה "}));
    run(&mut s, "text.delete", json!({}));
    run(&mut s, "review.markup", json!({"value": "noMarkup"}));

    let third_word = "אב גדה ".len();
    s.sel = crate::Selection::caret(Pos::body(0, 0));
    run(&mut s, "caret.wordLeft", json!({}));
    assert_eq!(s.sel.focus.off, third_word, "Ctrl+Left skips the hidden deleted word in RTL text");
    run(&mut s, "caret.wordRight", json!({}));
    assert_eq!(s.sel.focus.off, 0, "Ctrl+Right skips back across the hidden deleted word in RTL text");
}

#[test]
fn typing_persian_keeps_logical_order() {
    let mut s = session("", true);
    for w in ["سلام", " ", "WordCraft", " ", "۱۴۰۳"] {
        run(&mut s, "text.insert", json!({"text": w}));
    }
    assert_eq!(s.doc.plain_text(StoryRef::Body), "سلام WordCraft ۱۴۰۳");
    // The caret after typing a number at the end sits right after it on the screen.
    let l = s.layout();
    let c = l.caret(&s.sel.focus).unwrap();
    assert!(c.x < 540.0 && c.x > 72.0);
    // select.text finds Persian text.
    run(&mut s, "select.text", json!({"text": "سلام"}));
    assert_eq!(s.selected_text(), "سلام");
}

#[test]
fn explicit_alignment_sets_without_toggling() {
    for rtl in [false, true] {
        let mut s = session("متن", rtl);
        for v in ["center", "center", "right", "right", "left", "left"] {
            run(&mut s, "para.align", json!({"value": v}));
            let shown = props(&s, 0).align.unwrap_or_default().visual(rtl);
            let want = match v {
                "center" => Align::Center,
                "right" => Align::Right,
                _ => Align::Left,
            };
            assert_eq!(shown, want, "{v} twice stays {v} (rtl={rtl})");
        }
    }
}

#[test]
fn typing_kurdish_in_new_document_advances_caret_smoothly() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    let mut first_x = None;
    let mut last_x = 0.0;
    for ch in ["م", "ن", " ", "ن", "ا", "و", "م", " ", "ه", "ێ", "ڤ", "ا", "ر", "ه"] {
        run(&mut s, "text.insert", json!({"text": ch}));
        let l = s.layout();
        let c = l.caret(&s.sel.focus).unwrap();
        if first_x.is_none() {
            first_x = Some(c.x);
        }
        last_x = c.x;
        // The caret must not jump back to the left margin (72.0), but stay near the right margin (540.0).
        assert!(c.x > 400.0, "caret should not be at left margin: {}", c.x);
    }
    assert!(last_x < first_x.unwrap(), "caret should advance leftwards overall");
    assert_eq!(props(&s, 0).bidi, Some(true), "paragraph auto-detected as right-to-left");
}

/// The runs of the first paragraph in a saved DOCX: (has `w:rtl`, text).
fn saved_runs(s: &Session) -> Vec<(bool, String)> {
    let bytes = crate::io::save_bytes("x.docx", &s.doc).unwrap();
    let xml = String::from_utf8(
        craft_zip::Archive::open(&bytes, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 })
            .unwrap()
            .read("word/document.xml", 16 << 20)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    let para = xml.split("<w:body>").nth(1).unwrap().split("</w:p>").next().unwrap().to_string();
    para.split("<w:r>")
        .skip(1)
        .map(|r| {
            let r = r.split("</w:r>").next().unwrap();
            let text: String = r.split("<w:t xml:space=\"preserve\">").skip(1).filter_map(|t| t.split("</w:t>").next()).collect();
            (r.contains("<w:rtl/>"), text)
        })
        .collect()
}

#[test]
fn latin_typed_into_reopened_hebrew_is_saved_left_to_right() {
    // #1543: a saved file's Hebrew runs say `w:rtl`. Latin typed next to them after reopening
    // takes its direction from its own letters, as on screen, so it's saved in a run of its own
    // without `w:rtl` (Word would otherwise lay it out right to left again).
    let s = session("לפני אחרי", true);
    let bytes = crate::io::save_bytes("x.docx", &s.doc).unwrap();
    let mut s = Session::new(crate::io::open_bytes("x.docx", &bytes).unwrap());
    assert!(s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().runs.iter().all(|r| r.props.rtl == Some(true)));
    s.sel = crate::Selection::caret(Pos::new(StoryRef::Body, wordcraft_doc::Path::top(0), "לפני ".len()));
    run(&mut s, "text.insert", json!({"text": "Foo Bar 2026 "}));
    let runs = saved_runs(&s);
    assert!(runs.contains(&(false, "Foo Bar 2026".to_string())), "{runs:?}");
    assert!(runs.iter().all(|(rtl, t)| !rtl || !t.chars().any(|c| c.is_ascii_alphanumeric())), "{runs:?}");
    assert_eq!(runs.iter().map(|(_, t)| t.as_str()).collect::<String>(), "לפני Foo Bar 2026 אחרי");
}

#[test]
fn a_latin_link_inserted_into_reopened_hebrew_is_saved_left_to_right() {
    // Other insertions start from the caret's formatting too (#1543): a link's Latin text
    // inserted between reopened Hebrew words isn't saved as right-to-left.
    let s = session("לפני אחרי", true);
    let bytes = crate::io::save_bytes("x.docx", &s.doc).unwrap();
    let mut s = Session::new(crate::io::open_bytes("x.docx", &bytes).unwrap());
    s.sel = crate::Selection::caret(Pos::new(StoryRef::Body, wordcraft_doc::Path::top(0), "לפני ".len()));
    run(&mut s, "insert.link", json!({"url": "https://example.com", "text": "WordCraft site"}));
    let runs = saved_runs(&s);
    assert!(runs.contains(&(false, "WordCraft site".to_string())), "{runs:?}");
    // The caret's own formatting, as Reveal Formatting shows it, still says right to left.
    s.sel = crate::Selection::caret(Pos::new(StoryRef::Body, wordcraft_doc::Path::top(0), "לפ".len()));
    s.pending = None; // moving the caret by hand doesn't drop the link's pending formatting
    assert_eq!(s.caret_props().rtl, Some(true));
    assert_eq!(s.typing_props().rtl, None);
    assert_eq!(s.typing_props().lang_bidi.as_deref(), Some("he-IL"), "the bidi language stays");
}

/// #4198: inserting a styled table, typing Arabic into the header row with `para.rtl` and
/// saving as DOCX keeps `w:bCs` beside `w:b` in the table style's header row and first column.
#[test]
fn arabic_table_header_row_and_modified_styles_carry_complex_script_bold_and_italic() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "insert.table", json!({"rows": 2, "cols": 2, "style": "Grid Table 4 – Blue"}));
    run(&mut s, "para.rtl", json!({"value": true}));
    run(&mut s, "text.insert", json!({"text": "العنوان"}));
    let bytes = crate::io::save_bytes("x.docx", &s.doc).unwrap();
    let reopened = crate::io::open_bytes("x.docx", &bytes).unwrap();
    let blue = reopened.styles.table_style("GridTable4AccentBlue").unwrap();
    assert_eq!((blue.parts.header_chr.bold, blue.parts.header_chr.bold_cs), (Some(true), Some(true)));
    assert_eq!((blue.parts.first_col_chr.bold, blue.parts.first_col_chr.bold_cs), (Some(true), Some(true)));

    // Modifying a style's bold or italic without an explicit complex-script value formats both
    // scripts, while an explicit `boldCs` / `italicCs` still wins.
    run(&mut s, "styles.modify", json!({"style": "Heading 1", "chr": {"bold": true, "italic": true}}));
    let h1 = s.doc.styles.get("Heading1").unwrap();
    assert_eq!((h1.chr.bold, h1.chr.bold_cs, h1.chr.italic, h1.chr.italic_cs), (Some(true), Some(true), Some(true), Some(true)));
    run(&mut s, "styles.modify", json!({"style": "Heading 1", "chr": {"bold": true, "boldCs": false, "italic": false}}));
    let h1 = s.doc.styles.get("Heading1").unwrap();
    assert_eq!((h1.chr.bold, h1.chr.bold_cs, h1.chr.italic, h1.chr.italic_cs), (Some(true), Some(false), Some(false), Some(false)));
    run(&mut s, "styles.modify", json!({"style": "Heading 1", "chr": {"bold": true}}));
    let h1 = s.doc.styles.get("Heading1").unwrap();
    assert_eq!((h1.chr.bold, h1.chr.bold_cs), (Some(true), Some(false)), "omitted boldCs keeps a distinct complex-script override");
    run(&mut s, "styles.modify", json!({"style": "TOC Heading", "chr": {"font": "Georgia", "bold": true}}));
    let toc = s.doc.styles.get("TOCHeading").unwrap();
    assert_eq!(toc.chr.bold_cs, None, "child style keeps inheriting parent's distinct complex-script override");
    let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
    styles.default_chr.italic = Some(true);
    styles.default_chr.italic_cs = Some(false);
    run(&mut s, "styles.modify", json!({"style": "Normal", "chr": {"italic": true}}));
    let normal = s.doc.styles.get("Normal").unwrap();
    assert_eq!(normal.chr.italic_cs, None, "style keeps inheriting document default's distinct complex-script override");
}
