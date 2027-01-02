//! #2859: Table Design › Borders draws the lines between rows or between columns on their own,
//! and borders the selected whole cells instead of always the whole table.

use std::sync::Arc;

use serde_json::{Value, json};
use wordcraft_doc::{Block, Cell, Document, Paragraph, Path, Pos, StoryRef, Table, para_block};

use crate::{Selection, Session};

/// A document of a 3 x 3 table with text in every cell, the caret in the first cell.
fn doc() -> Session {
    let mut t = Table::new(3, 3, 300.0);
    for (r, row) in t.rows.iter_mut().enumerate() {
        for (c, cell) in row.cells.iter_mut().enumerate() {
            cell.blocks = Cell::with_text(&format!("c{r}{c}")).blocks;
        }
    }
    let mut d = Document::new();
    d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
    let mut s = Session::new(d);
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0]), 0));
    s
}

fn table(d: &Document) -> &Table {
    d.body.iter().find_map(|b| b.as_table()).unwrap()
}

/// Which sides of every cell the layout draws a line on (top, left, bottom, right), row by row.
fn drawn(d: &Document) -> Vec<Vec<[bool; 4]>> {
    let t = table(d);
    (0..t.rows.len())
        .map(|r| {
            (0..t.rows[r].cells.len())
                .map(|c| {
                    let b = wordcraft_layout::cell_borders(d, t, r, c);
                    [b.top, b.left, b.bottom, b.right].map(|x| x.is_some_and(|x| x.is_visible()))
                })
                .collect()
        })
        .collect()
}

fn borders(s: &mut Session, params: Value) {
    s.run("table.borders", &params).unwrap();
}

/// Select whole cells: rows `rows` and grid columns `cols` of the table.
fn select(s: &mut Session, rows: (usize, usize), cols: (usize, usize)) {
    crate::cmd::table::select_range(s, StoryRef::Body, &Path(vec![0]), rows, cols).unwrap();
}

/// The document after a DOCX save and reopen.
fn reopened(s: &Session) -> Document {
    wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap()
}

#[test]
fn inside_horizontal_and_vertical_draw_only_their_own_lines_on_the_table() {
    for (kind, between_rows) in [("insideH", true), ("insideV", false)] {
        let mut s = doc();
        borders(&mut s, json!({"kind": "none"}));
        borders(&mut s, json!({"kind": kind}));
        let d = drawn(&s.doc);
        // The middle cell has a neighbour on every side: only the asked-for pair of lines shows.
        assert_eq!(d[1][1], [between_rows, !between_rows, between_rows, !between_rows], "{kind}: the middle cell");
        // The table's frame stays without a line.
        assert_eq!((d[0][0][0], d[0][0][1], d[2][2][2], d[2][2][3]), (false, false, false, false), "{kind}: the frame");
        assert_eq!(drawn(&reopened(&s)), d, "{kind} survives a DOCX save and reopen");
    }
}

#[test]
fn one_direction_on_the_table_keeps_the_cells_other_borders() {
    use wordcraft_doc::props::{Border, BorderStyle, Borders};
    let line = Border { style: BorderStyle::Single, width: 2.0, color: None, space: 0.0 };
    // Per kind: the own sides (top, left, bottom, right) left on the middle cell and on the
    // top-left corner cell, when every cell starts with a line of its own on every side.
    let cases = [
        ("insideH", [false, true, false, true], [true, true, false, true]),
        ("insideV", [true, false, true, false], [true, true, true, false]),
        ("top", [true; 4], [false, true, true, true]),
        ("left", [true; 4], [true, false, true, true]),
    ];
    for (kind, middle, corner) in cases {
        let mut s = doc();
        for row in &mut s.doc.table_mut(StoryRef::Body, &Path(vec![0])).unwrap().rows {
            for cell in &mut row.cells {
                cell.props.borders = Some(Borders::all(line));
            }
        }
        borders(&mut s, json!({"kind": kind}));
        let own = |r: usize, c: usize| {
            let b = table(&s.doc).rows[r].cells[c].props.borders.unwrap_or_default();
            [b.top, b.left, b.bottom, b.right].map(|x| x.is_some())
        };
        assert_eq!(own(1, 1), middle, "{kind}: the middle cell");
        assert_eq!(own(0, 0), corner, "{kind}: the corner cell");
    }
    // A cell left with no border of its own has none recorded.
    let mut s = doc();
    s.doc.table_mut(StoryRef::Body, &Path(vec![0])).unwrap().rows[1].cells[1].props.borders = Some(Borders { top: Some(line), ..Borders::default() });
    borders(&mut s, json!({"kind": "insideH"}));
    assert_eq!(table(&s.doc).rows[1].cells[1].props.borders, None);
}

#[test]
fn a_row_with_fewer_cells_than_the_grid_has_its_right_edge_where_layout_puts_it() {
    use wordcraft_doc::props::{Border, BorderStyle, Borders};
    let line = Border { style: BorderStyle::Single, width: 2.0, color: None, space: 0.0 };
    for kind in ["insideV", "right"] {
        let mut s = doc();
        let t = s.doc.table_mut(StoryRef::Body, &Path(vec![0])).unwrap();
        // Delete Cells in row 1 leaves two cells over three grid columns, with no `gridAfter`.
        t.rows[1].cells.pop();
        for row in &mut t.rows {
            for cell in &mut row.cells {
                cell.props.borders = Some(Borders::all(line));
            }
        }
        borders(&mut s, json!({"kind": kind}));
        let right = |r: usize, c: usize| table(&s.doc).rows[r].cells[c].props.borders.and_then(|b| b.right).is_some();
        // For `right`, row 0's last cell is on the table's edge and gives its own line up, while
        // row 1's last cell is not and keeps it; `insideV` is the other way round.
        let expect = if kind == "right" { [false, true] } else { [true, false] };
        assert_eq!([right(0, 2), right(1, 1)], expect, "{kind}: the last cell of a full row and of a short row");
    }
}

#[test]
fn borders_go_on_the_selected_cells_and_survive_a_docx_round_trip() {
    let mut s = doc();
    borders(&mut s, json!({"kind": "none"}));
    let table_borders = table(&s.doc).props.borders;
    // The top-left 2 x 2 cells.
    select(&mut s, (0, 1), (0, 1));
    borders(&mut s, json!({"kind": "insideH"}));
    let d = drawn(&s.doc);
    assert_eq!(d[0][0], [false, false, true, false], "the line between the block's two rows");
    assert_eq!(d[1][1], [true, false, false, false]);
    assert_eq!(d[0][2], [false; 4], "a cell beside the block is left alone");
    assert_eq!(d[2][0], [false; 4], "a cell under the block is left alone");
    assert_eq!(table(&s.doc).props.borders, table_borders, "the table's own borders are untouched");
    borders(&mut s, json!({"kind": "insideV"}));
    let d = drawn(&s.doc);
    assert_eq!(d[0][0], [false, false, true, true], "the line between the block's two columns joins it");
    assert_eq!(d[1][1], [true, true, false, false]);
    assert_eq!(d[2][2], [false; 4]);
    assert_eq!(drawn(&reopened(&s)), d, "the cells' borders survive a DOCX save and reopen");
    // One undo step per command.
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(drawn(&s.doc)[0][0], [false, false, true, false], "undo takes back the last border only");
}

#[test]
fn apply_to_overrides_what_the_selection_would_pick() {
    // A caret borders the whole table; `applyTo: "cells"` borders the caret's cell alone.
    let mut s = doc();
    borders(&mut s, json!({"kind": "none"}));
    borders(&mut s, json!({"kind": "all", "applyTo": "cells"}));
    let d = drawn(&s.doc);
    assert_eq!(d[0][0], [true; 4], "the caret's cell");
    assert_eq!(d[1][1], [false; 4], "a cell that doesn't touch it");
    assert_eq!(d[2][2], [false; 4]);
    // Selected cells are bordered alone; `applyTo: "table"` borders the table all the same.
    let mut s = doc();
    borders(&mut s, json!({"kind": "none"}));
    select(&mut s, (0, 0), (0, 0));
    borders(&mut s, json!({"kind": "all", "applyTo": "table"}));
    assert!(drawn(&s.doc).iter().flatten().all(|x| *x == [true; 4]), "every cell of the table is bordered");
    // Border Painter restyles the whole table, whatever is selected.
    borders(&mut s, json!({"kind": "none", "applyTo": "table"}));
    select(&mut s, (0, 0), (0, 0));
    s.run("table.borderPainter", &json!({})).unwrap();
    assert_eq!(drawn(&s.doc)[2][2], [true; 4]);
}

#[test]
fn a_border_kind_that_cannot_be_drawn_is_refused_and_changes_nothing() {
    let mut s = doc();
    let before = s.doc.body.clone();
    for kind in ["diagonalDown", "diagonalUp", "sideways"] {
        assert!(s.run("table.borders", &json!({"kind": kind})).is_err(), "`{kind}` is refused, not reported as done");
        select(&mut s, (0, 1), (0, 1));
        assert!(s.run("table.borders", &json!({"kind": kind})).is_err(), "`{kind}` is refused on selected cells too");
        s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0]), 0));
    }
    for params in [json!({"kind": 3}), json!({"kind": "all", "applyTo": 1}), json!({"kind": "all", "applyTo": ["table"]})] {
        assert!(s.run("table.borders", &params).is_err(), "{params} is refused, not read as the default");
    }
    assert!(s.run("table.borderPainter", &json!({"kind": 3})).is_err(), "the painter refuses a non-string kind too");
    assert_eq!(s.doc.body, before);
}
