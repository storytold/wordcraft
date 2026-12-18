//! #11402: Table Layout › Distribute Columns and Distribute Rows act on the selection, as in
//! Word ("Distribute the width of the selected columns evenly between them"): with cells
//! selected only those cells share the width (or rows the height) they had, and the rest of the
//! table stays; with just the caret in the table the whole table is distributed.

use std::sync::Arc;

use serde_json::json;
use wordcraft_doc::props::VMerge;
use wordcraft_doc::{Block, Cell, Document, Paragraph, Path, Pos, StoryRef, Table, para_block};

use crate::{Selection, Session};

/// A 3 x 3 table with columns 60, 90 and 150 points wide, the caret in the first cell.
fn doc() -> Session {
    let mut t = Table::new(3, 3, 300.0);
    t.grid = vec![60.0, 90.0, 150.0];
    crate::cmd::table::sync_cell_widths(&mut t);
    for (r, row) in t.rows.iter_mut().enumerate() {
        for (c, cell) in row.cells.iter_mut().enumerate() {
            cell.blocks = Cell::with_text(&format!("c{r}{c}")).blocks;
        }
    }
    let mut d = Document::new();
    d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
    let mut s = Session::new(d);
    s.sel = Selection::caret(cell_pos(0, 0));
    s
}

fn cell_pos(r: u32, c: u32) -> Pos {
    Pos::new(StoryRef::Body, Path(vec![0, r, c, 0]), 0)
}

fn table(s: &Session) -> &Table {
    s.doc.body.iter().find_map(|b| b.as_table()).unwrap()
}

/// Each row's cell widths, as saved.
fn cell_widths(s: &Session) -> Vec<Vec<f32>> {
    table(s).rows.iter().map(|r| r.cells.iter().map(|c| c.props.width.unwrap_or(0.0)).collect()).collect()
}

/// Each row's cell widths as the grid gives them (what the layout draws).
fn grid_widths(s: &Session) -> Vec<Vec<f32>> {
    let t = table(s);
    t.rows
        .iter()
        .enumerate()
        .map(|(r, row)| {
            (0..row.cells.len())
                .map(|c| {
                    let g = t.grid_col(r, c);
                    t.grid[g..g + row.cells[c].span()].iter().sum()
                })
                .collect()
        })
        .collect()
}

fn near(a: &[Vec<f32>], b: &[Vec<f32>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.len() == y.len() && x.iter().zip(y).all(|(p, q)| (p - q).abs() < 0.01))
}

/// Select whole cells: rows `rows` and grid columns `cols` of the table.
fn select(s: &mut Session, rows: (usize, usize), cols: (usize, usize)) {
    crate::cmd::table::select_range(s, StoryRef::Body, &Path(vec![0]), rows, cols).unwrap();
}

fn run(s: &mut Session, id: &str) {
    s.run(id, &json!({})).unwrap();
}

/// The caret alone in the table: every column gets an equal share of the table's width.
#[test]
fn with_the_caret_distribute_columns_evens_the_whole_table() {
    let mut s = doc();
    run(&mut s, "table.distributeColumns");
    assert_eq!(table(&s).grid, vec![100.0; 3]);
    assert!(near(&cell_widths(&s), &[vec![100.0; 3], vec![100.0; 3], vec![100.0; 3]]));
}

/// The issue: the last two columns selected. They share the 240 points they had; the first
/// column keeps its 60.
#[test]
fn selected_columns_share_their_own_width_and_the_others_stay() {
    let mut s = doc();
    select(&mut s, (0, 2), (1, 2));
    let before = table(&s).clone();
    run(&mut s, "table.distributeColumns");
    assert_eq!(table(&s).grid, vec![60.0, 120.0, 120.0]);
    let want = vec![vec![60.0, 120.0, 120.0]; 3];
    assert!(near(&cell_widths(&s), &want), "{:?}", cell_widths(&s));
    run(&mut s, "edit.undo");
    assert_eq!(table(&s), &before, "one undo step");
}

/// A selection running from one cell into another (text, not whole cells) counts the cells
/// between its corners, as Word does.
#[test]
fn a_selection_across_cells_distributes_those_cells() {
    let mut s = doc();
    s.sel = Selection { anchor: cell_pos(0, 1), focus: cell_pos(2, 2) };
    run(&mut s, "table.distributeColumns");
    assert!(near(&grid_widths(&s), &[vec![60.0, 120.0, 120.0], vec![60.0, 120.0, 120.0], vec![60.0, 120.0, 120.0]]), "{:?}", grid_widths(&s));
}

/// Cells selected in some rows only: those rows' cells share their width; the other rows keep
/// their borders, and the table its width.
#[test]
fn cells_selected_in_some_rows_change_only_those_rows() {
    let mut s = doc();
    select(&mut s, (1, 2), (1, 2));
    run(&mut s, "table.distributeColumns");
    let want = [vec![60.0, 90.0, 150.0], vec![60.0, 120.0, 120.0], vec![60.0, 120.0, 120.0]];
    assert!(near(&grid_widths(&s), &want), "{:?}", grid_widths(&s));
    assert!(near(&cell_widths(&s), &want), "{:?}", cell_widths(&s));
    assert!((table(&s).grid.iter().sum::<f32>() - 300.0).abs() < 0.01, "{:?}", table(&s).grid);
}

/// A cell merged down past the selected rows keeps one width: then the selected columns are
/// evened in every row instead, which keeps the merge whole and the other columns as they were.
#[test]
fn a_cell_merged_down_past_the_selection_evens_the_selected_columns_everywhere() {
    let mut s = doc();
    if let Some(Block::Table(t)) = s.doc.body.first_mut().map(Arc::make_mut) {
        t.rows[1].cells[1].props.vmerge = VMerge::Restart;
        t.rows[2].cells[1].props.vmerge = VMerge::Continue;
    }
    select(&mut s, (0, 1), (1, 2));
    run(&mut s, "table.distributeColumns");
    assert_eq!(table(&s).grid, vec![60.0, 120.0, 120.0]);
    assert!(near(&cell_widths(&s), &[vec![60.0, 120.0, 120.0], vec![60.0, 120.0, 120.0], vec![60.0, 120.0, 120.0]]));
}

/// Distribute Rows evens the selected rows only, and with the caret alone every row.
#[test]
fn distribute_rows_follows_the_selection() {
    let mut s = doc();
    if let Some(Block::Table(t)) = s.doc.body.first_mut().map(Arc::make_mut) {
        t.rows[0].props.height = Some(20.0);
        t.rows[1].props.height = Some(40.0);
    }
    let heights = |s: &Session| table(s).rows.iter().map(|r| r.props.height).collect::<Vec<_>>();
    select(&mut s, (0, 1), (0, 2));
    run(&mut s, "table.distributeRows");
    assert_eq!(heights(&s), vec![Some(40.0), Some(40.0), None], "the third row isn't selected");
    run(&mut s, "edit.undo");
    s.sel = Selection::caret(cell_pos(0, 0));
    run(&mut s, "table.distributeRows");
    assert_eq!(heights(&s), vec![Some(40.0); 3]);
}

/// Rows that leave their last grid column empty (`w:gridAfter`): their selected cells share
/// their width and that column keeps its own, so the rows still fit the grid.
#[test]
fn a_trailing_empty_grid_column_keeps_its_width() {
    let mut s = doc();
    if let Some(Block::Table(t)) = s.doc.body.first_mut().map(Arc::make_mut) {
        for row in &mut t.rows {
            row.cells.pop();
            row.props.grid_after = 1;
        }
        crate::cmd::table::sync_cell_widths(t);
    }
    select(&mut s, (0, 2), (0, 1));
    run(&mut s, "table.distributeColumns");
    let t = table(&s);
    assert_eq!(t.grid, vec![75.0, 75.0, 150.0]);
    assert_eq!(t.cols(), t.grid.len(), "the rows fit the grid");
    assert!(t.rows.iter().all(|r| r.props.grid_after == 1), "{:?}", t.rows.iter().map(|r| r.props.grid_after).collect::<Vec<_>>());
    assert!(near(&cell_widths(&s), &[vec![75.0, 75.0], vec![75.0, 75.0], vec![75.0, 75.0]]), "{:?}", cell_widths(&s));
}

/// Distributing cells of some rows splits grid columns, so the same cells are at new grid
/// columns: the selection still holds them, and a command after it (shading) reaches them all.
#[test]
fn the_selected_cells_stay_selected_when_the_grid_changes() {
    let mut s = doc();
    select(&mut s, (1, 2), (1, 2));
    let picked = s.cell_range().unwrap().cells(table(&s));
    run(&mut s, "table.distributeColumns");
    assert_eq!(table(&s).grid, vec![60.0, 90.0, 30.0, 120.0]);
    let range = s.cell_range().expect("still whole cells").clone();
    assert_eq!(range.cells(table(&s)), picked, "{range:?}");
    s.run("table.shading", &json!({"color": "FF0000"})).unwrap();
    let shaded: Vec<(usize, usize)> = table(&s)
        .rows
        .iter()
        .enumerate()
        .flat_map(|(r, row)| row.cells.iter().enumerate().filter(|(_, c)| c.props.shading.is_some()).map(move |(c, _)| (r, c)))
        .collect();
    assert_eq!(shaded, picked);
}
/// When no grid columns pick just the selected cells any more (their borders stop lining up
/// across their rows), the selection still holds every one of them.
#[test]
fn the_selection_keeps_every_cell_when_no_columns_pick_just_them() {
    let mut t = Table::new(2, 3, 300.0);
    t.grid = vec![180.0, 20.0, 40.0, 60.0];
    // The first row: cells 0-200 and 200-300; the second: 0-180, 180-240 and 240-300.
    t.rows[0].cells.pop();
    t.rows[0].cells[0].props.span = 2;
    t.rows[0].cells[1].props.span = 2;
    t.rows[1].cells[1].props.span = 2;
    crate::cmd::table::sync_cell_widths(&mut t);
    let mut d = Document::new();
    d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
    let mut s = Session::new(d);
    s.sel = Selection::caret(cell_pos(0, 0));
    select(&mut s, (0, 1), (1, 3));
    let picked = s.cell_range().unwrap().cells(table(&s));
    assert_eq!(picked, vec![(0, 0), (0, 1), (1, 1), (1, 2)]);
    run(&mut s, "table.distributeColumns");
    assert!(near(&grid_widths(&s), &[vec![150.0, 150.0], vec![180.0, 60.0, 60.0]]), "{:?}", grid_widths(&s));
    let got = s.cell_range().expect("still whole cells").cells(table(&s));
    assert!(picked.iter().all(|c| got.contains(c)), "{got:?}");
}

/// A row whose last selected cell is its last cell (the rest of the row empty, `w:gridAfter`)
/// doesn't hold the selection's right side in: the grid columns that pick just the selected
/// cells are found, and no neighbour is added to the selection.
#[test]
fn a_row_ending_at_its_selected_cell_lets_the_selection_keep_just_its_cells() {
    let mut t = Table::new(2, 3, 80.0);
    t.grid = vec![20.0, 20.0, 40.0];
    // The first row: one cell over the first two columns, the last column empty.
    t.rows[0].cells.truncate(1);
    t.rows[0].cells[0].props.span = 2;
    t.rows[0].props.grid_after = 1;
    crate::cmd::table::sync_cell_widths(&mut t);
    let mut d = Document::new();
    d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
    let mut s = Session::new(d);
    s.sel = Selection::caret(cell_pos(0, 0));
    select(&mut s, (0, 1), (1, 2));
    let picked = s.cell_range().unwrap().cells(table(&s));
    assert_eq!(picked, vec![(0, 0), (1, 1), (1, 2)]);
    run(&mut s, "table.distributeColumns");
    assert_eq!(table(&s).grid, vec![20.0, 20.0, 10.0, 30.0]);
    let range = s.cell_range().expect("still whole cells").clone();
    assert_eq!(range.cells(table(&s)), picked, "{range:?}");
}
