//! Dragging selected cells onto another cell moves their contents there (#6397).

use std::sync::Arc;

use serde_json::json;
use wordcraft_doc::{Block, Cell, Document, Paragraph, Path, Pos, StoryRef, Table, para_block};

use crate::cmd::table::cell_text;
use crate::{Selection, Session};

/// A 3×2 table, cells `d11`…`d32`, with the cells of column `col` from row `r0` to `r1` selected.
fn selected(col: usize, r0: usize, r1: usize) -> Session {
    let mut t = Table::new(3, 2, 200.0);
    for (r, rw) in t.rows.iter_mut().enumerate() {
        for (c, cell) in rw.cells.iter_mut().enumerate() {
            cell.blocks = Cell::with_text(&format!("d{}{}", r + 1, c + 1)).blocks;
        }
    }
    let mut d = Document::new();
    d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
    let mut s = Session::new(d);
    s.sel = Selection::caret(cell(r0, col));
    crate::cmd::table::extend_selection(&mut s, cell(r1, col));
    assert!(s.cell_range().is_some());
    s
}

fn cell(row: usize, col: usize) -> Pos {
    Pos::new(StoryRef::Body, Path(vec![0, row as u32, col as u32, 0]), 0)
}

fn grid(s: &Session) -> Vec<Vec<String>> {
    let t = s.doc.body[0].as_table().unwrap();
    t.rows.iter().map(|r| r.cells.iter().map(cell_text).collect()).collect()
}

#[test]
fn a_column_dragged_to_the_next_column_moves_each_cell_into_its_neighbour() {
    let mut s = selected(0, 0, 2);
    s.run("table.moveCells", &json!({"to": cell(0, 1)})).unwrap();
    assert_eq!(grid(&s), vec![vec!["", "d11"], vec!["", "d21"], vec!["", "d31"]]);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(grid(&s)[0], vec!["d11", "d12"]);
}

#[test]
fn ctrl_drag_copies_and_keeps_the_source() {
    let mut s = selected(0, 0, 1);
    s.run("table.moveCells", &json!({"to": cell(0, 1), "copy": true})).unwrap();
    assert_eq!(grid(&s), vec![vec!["d11", "d11"], vec!["d21", "d21"], vec!["d31", "d32"]]);
}

#[test]
fn a_drag_down_its_own_column_keeps_the_moved_text() {
    let mut s = selected(1, 0, 1);
    s.run("table.moveCells", &json!({"to": cell(1, 1)})).unwrap();
    assert_eq!(grid(&s), vec![vec!["d11", ""], vec!["d21", "d12"], vec!["d31", "d22"]]);
}

#[test]
fn a_drop_on_the_selection_itself_changes_nothing() {
    let mut s = selected(0, 0, 1);
    let before = grid(&s);
    s.run("table.moveCells", &json!({"to": cell(0, 0)})).unwrap();
    assert_eq!(grid(&s), before);
}

#[test]
fn a_drop_outside_a_table_is_refused_and_changes_nothing() {
    let mut s = selected(0, 0, 1);
    let before = grid(&s);
    assert!(s.run("table.moveCells", &json!({"to": Pos::new(StoryRef::Body, Path(vec![1]), 0)})).is_err());
    assert_eq!(grid(&s), before);
}

#[test]
fn a_drop_in_a_table_nested_in_a_selected_cell_is_refused_and_changes_nothing() {
    let mut s = selected(0, 0, 1);
    // A one-cell table nested in cell (0, 1), and the two cells of row 0 selected.
    let mut outer = s.doc.body[0].as_table().unwrap().clone();
    outer.rows[0].cells[1].blocks.push(Arc::new(Block::Table(Table::new(1, 1, 50.0))));
    outer.rows[0].cells[1].blocks.push(para_block(Paragraph::new()));
    s.doc.body[0] = Arc::new(Block::Table(outer));
    s.sel = Selection::caret(cell(0, 0));
    crate::cmd::table::extend_selection(&mut s, cell(0, 1));
    assert!(s.cell_range().is_some());
    let before = grid(&s);
    let inner = Pos::new(StoryRef::Body, Path(vec![0, 0, 1, 1, 0, 0, 0]), 0);
    let res = s.run("table.moveCells", &json!({"to": inner}));
    assert!(res.is_err(), "{res:?}");
    assert_eq!(grid(&s), before);
}
