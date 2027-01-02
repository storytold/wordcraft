//! #11402: Table Layout › Distribute Columns and Distribute Rows act on the selection, as in
//! Word ("Distribute the width of the selected columns evenly between them"): with cells
//! selected only those cells share the width (or rows the height) they had, and the rest of the
//! table stays; with just the caret in the table the whole table is distributed.

use std::sync::Arc;

use serde_json::json;
use wordcraft_doc::props::{Border, Borders, HeightRule, VMerge};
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

/// Exact rows 20, 40 and 80 points high, as in Word's measurements (the Table Grid's half-point
/// borders, no top or bottom cell margins).
fn rows_20_40_80(s: &mut Session) {
    if let Some(Block::Table(t)) = s.doc.body.first_mut().map(Arc::make_mut) {
        for (row, h) in t.rows.iter_mut().zip([20.0, 40.0, 80.0]) {
            row.props.height = Some(h);
            row.props.height_rule = HeightRule::Exact;
        }
    }
}

/// Each row's height and rule.
fn heights(s: &Session) -> Vec<(Option<f32>, HeightRule)> {
    table(s).rows.iter().map(|r| (r.props.height, r.props.height_rule)).collect()
}

/// Distribute Rows evens the selected rows only, and with the caret alone every row, to the
/// "at least" height Word gives them (measured): their drawn heights evened out, less the half
/// point of top border such a row adds, in twentieths of a point rounded down. Rows 20 and 40
/// points high: 29.5 each; all three (20, 40, 80): 46.15.
#[test]
fn distribute_rows_follows_the_selection() {
    let mut s = doc();
    rows_20_40_80(&mut s);
    select(&mut s, (0, 1), (0, 2));
    run(&mut s, "table.distributeRows");
    let at_least = |h: f32| (Some(h), HeightRule::AtLeast);
    assert_eq!(heights(&s), vec![at_least(29.5), at_least(29.5), (Some(80.0), HeightRule::Exact)], "the third row isn't selected");
    run(&mut s, "edit.undo");
    s.sel = Selection::caret(cell_pos(0, 0));
    run(&mut s, "table.distributeRows");
    assert_eq!(heights(&s), vec![at_least(46.15); 3]);
}

/// The last two rows of 20, 40 and 80: 59.5 each (Word), the last row's bottom border not taken
/// off.
#[test]
fn distribute_rows_with_the_last_row_leaves_out_its_bottom_border() {
    let mut s = doc();
    rows_20_40_80(&mut s);
    select(&mut s, (1, 2), (0, 2));
    run(&mut s, "table.distributeRows");
    assert_eq!(heights(&s), vec![(Some(20.0), HeightRule::Exact), (Some(59.5), HeightRule::AtLeast), (Some(59.5), HeightRule::AtLeast)]);
}

/// Without borders nothing is taken off (Word: 46.65); a three-point top border on the second
/// row takes off a third of the borders' 4 points (Word: 45.3); five-point top and bottom cell
/// margins add their bottom margin to each exact row's drawn height and come off whole (Word:
/// 41.15).
#[test]
fn distribute_rows_takes_off_the_rows_borders_and_margins_as_word() {
    let cases: [(&str, fn(&mut Table), f32); 3] = [
        (
            "no borders",
            |t| {
                t.props.style = None;
                t.props.borders = None;
            },
            46.65,
        ),
        (
            "a 3pt top border on the second row",
            |t| {
                for c in &mut t.rows[1].cells {
                    c.props.borders = Some(Borders { top: Some(Border::single(3.0)), ..Borders::default() });
                }
            },
            45.3,
        ),
        ("5pt top and bottom margins", |t| t.props.cell_margins = Some([5.0, 5.4, 5.0, 5.4]), 41.15),
    ];
    for (name, tweak, want) in cases {
        let mut s = doc();
        rows_20_40_80(&mut s);
        if let Some(Block::Table(t)) = s.doc.body.first_mut().map(Arc::make_mut) {
            tweak(t);
        }
        run(&mut s, "table.distributeRows");
        assert_eq!(heights(&s), vec![(Some(want), HeightRule::AtLeast); 3], "{name}");
    }
}

/// Each row's drawn height in the layout.
fn drawn_heights(s: &mut Session) -> Vec<f32> {
    let l = s.layout();
    let n = table(s).rows.len();
    (0..n)
        .map(|r| {
            l.pages
                .iter()
                .flat_map(|p| &p.items)
                .filter_map(|it| match it {
                    wordcraft_layout::Placed::Cell { rect, row, story: StoryRef::Body, .. } if *row == r => Some(rect.h),
                    _ => None,
                })
                .fold(f32::INFINITY, f32::min)
        })
        .collect()
}

/// Content taller than the even share: Word gives every row the height the tallest content
/// needs (an exact 20-point row holding four paragraphs, measured 90.6), so no row cuts its
/// text off and all are as tall.
#[test]
fn distribute_rows_makes_room_for_the_tallest_content() {
    let mut s = doc();
    rows_20_40_80(&mut s);
    if let Some(Block::Table(t)) = s.doc.body.first_mut().map(Arc::make_mut) {
        t.rows[0].cells[0].blocks = Cell::with_text("one\ntwo\nthree\nfour").blocks;
    }
    run(&mut s, "table.distributeRows");
    let h = heights(&s);
    let (Some(each), HeightRule::AtLeast) = h[0] else { panic!("{h:?}") };
    assert!(h.iter().all(|x| *x == h[0]), "{h:?}");
    assert!(each > 46.15, "the content needs more than the even share: {each}");
    let drawn = drawn_heights(&mut s);
    assert!((drawn[0] - (each + 0.5)).abs() < 0.06, "the first row holds its content at that height: {drawn:?}, {each}");
    assert!((drawn[1] - drawn[0]).abs() < 0.06, "{drawn:?}");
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

/// Rows that all leave their last two grid columns empty: both columns keep their own widths
/// (the line between them stays), not one column as wide as the two.
#[test]
fn trailing_empty_grid_columns_each_keep_their_width() {
    let mut t = Table::new(2, 4, 400.0);
    t.grid = vec![60.0, 140.0, 100.0, 100.0];
    for row in &mut t.rows {
        row.cells.truncate(2);
        row.props.grid_after = 2;
    }
    crate::cmd::table::sync_cell_widths(&mut t);
    let mut s = session_with(t);
    select(&mut s, (0, 0), (0, 1));
    run(&mut s, "table.distributeColumns");
    let t = table(&s);
    assert_eq!(t.grid, vec![60.0, 40.0, 100.0, 100.0, 100.0]);
    assert!(t.rows.iter().all(|r| r.props.grid_after == 2), "{:?}", t.rows.iter().map(|r| r.props.grid_after).collect::<Vec<_>>());
    assert!(near(&grid_widths(&s), &[vec![100.0, 100.0], vec![60.0, 140.0]]), "{:?}", grid_widths(&s));
}

/// A session with table `t` and the caret in its first cell.
fn session_with(t: Table) -> Session {
    let mut d = Document::new();
    d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
    let mut s = Session::new(d);
    s.sel = Selection::caret(cell_pos(0, 0));
    s
}

/// The selected cells (row, cell) as the selection now holds them.
fn selected(s: &Session) -> Vec<(usize, usize)> {
    s.cell_range().expect("still whole cells").cells(table(s))
}

/// Grid lines at 0, 100, 150 and 200 points: the first row has cells 0-100 (A) and 100-200 (B),
/// the second 0-150 (C) and 150-200 (D). The selection's columns run from 100 to 200: B, C and
/// D. C and D share 200 points, so C now ends at 100, where the selection's columns start: as in
/// Word (measured), C drops out of the selection and A, which never was selected, stays out.
#[test]
fn a_selected_cell_distributed_out_of_the_selections_columns_drops_out() {
    let mut t = Table::new(2, 3, 200.0);
    t.grid = vec![100.0, 50.0, 50.0];
    t.rows[0].cells.pop();
    t.rows[0].cells[1].props.span = 2;
    t.rows[1].cells.pop();
    t.rows[1].cells[0].props.span = 2;
    crate::cmd::table::sync_cell_widths(&mut t);
    let mut s = session_with(t);
    select(&mut s, (0, 1), (1, 2));
    assert_eq!(selected(&s), vec![(0, 1), (1, 0), (1, 1)]);
    run(&mut s, "table.distributeColumns");
    assert!(near(&grid_widths(&s), &[vec![100.0, 100.0], vec![100.0, 100.0]]), "{:?}", grid_widths(&s));
    assert_eq!(selected(&s), vec![(0, 1), (1, 1)], "B and D stay selected, A doesn't come in");
}

/// The same with the first row starting at 100 points (B alone in it): grid columns could still
/// pick B, C and D after, but Word keeps the selection on the part of the table it covered, so
/// C drops out here too.
#[test]
fn the_selection_keeps_its_columns_rather_than_its_cells() {
    let mut t = Table::new(2, 3, 200.0);
    t.grid = vec![100.0, 50.0, 50.0];
    t.rows[0].cells.truncate(1);
    t.rows[0].cells[0].props.span = 2;
    t.rows[0].props.grid_before = 1;
    t.rows[1].cells.pop();
    t.rows[1].cells[0].props.span = 2;
    crate::cmd::table::sync_cell_widths(&mut t);
    let mut s = session_with(t);
    select(&mut s, (0, 1), (1, 2));
    assert_eq!(selected(&s), vec![(0, 0), (1, 0), (1, 1)]);
    run(&mut s, "table.distributeColumns");
    assert!(near(&grid_widths(&s), &[vec![100.0], vec![100.0, 100.0]]), "{:?}", grid_widths(&s));
    assert_eq!(selected(&s), vec![(0, 0), (1, 1)]);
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
/// across their rows), the selection keeps its columns, as in Word: the first row's first cell
/// now ends before them and drops out, and no other cell comes in.
#[test]
fn a_cell_that_no_longer_reaches_the_selections_columns_drops_out() {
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
    assert_eq!(selected(&s), vec![(0, 1), (1, 1), (1, 2)]);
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

/// One whole cell selected (Word measured: "You must select multiple columns" / "... rows"):
/// neither command changes the table. The caret, or text inside that cell, still distributes the
/// whole table.
#[test]
fn one_selected_cell_is_not_distributed_but_text_in_it_is_the_whole_table() {
    let mut s = doc();
    if let Some(Block::Table(t)) = s.doc.body.first_mut().map(Arc::make_mut) {
        t.rows[0].props.height = Some(20.0);
        t.rows[1].props.height = Some(40.0);
    }
    let before = table(&s).clone();
    select(&mut s, (1, 1), (1, 1));
    assert_eq!(selected(&s), vec![(1, 1)]);
    assert_eq!(refused(&mut s, "table.distributeColumns"), "select two or more columns first");
    assert_eq!(table(&s), &before, "Distribute Columns left the table");
    assert_eq!(refused(&mut s, "table.distributeRows"), "select two or more rows first");
    assert_eq!(table(&s), &before, "Distribute Rows left the table");
    // Text inside the cell is not a whole cell: the whole table, as with the caret.
    s.sel = Selection { anchor: cell_pos(1, 1), focus: Pos::new(StoryRef::Body, Path(vec![0, 1, 1, 0]), 2) };
    run(&mut s, "table.distributeColumns");
    assert_eq!(table(&s).grid, vec![100.0; 3]);
    run(&mut s, "table.distributeRows");
    assert!(table(&s).rows.iter().all(|r| r.props.height_rule == HeightRule::AtLeast && r.props.height == table(&s).rows[0].props.height));
}

/// One row of a one-column table selected: Word distributes nothing (one row, one column), so
/// the other rows keep their heights.
#[test]
fn one_selected_row_of_a_one_column_table_is_not_distributed() {
    let mut t = Table::new(3, 1, 100.0);
    t.rows[0].props.height = Some(20.0);
    t.rows[1].props.height = Some(40.0);
    t.rows[2].props.height = Some(80.0);
    let mut s = session_with(t);
    let before = table(&s).clone();
    select(&mut s, (1, 1), (0, 0));
    assert_eq!(refused(&mut s, "table.distributeRows"), "select two or more rows first");
    assert_eq!(table(&s), &before, "Distribute Rows left the table");
    assert_eq!(refused(&mut s, "table.distributeColumns"), "select two or more columns first");
    assert_eq!(table(&s), &before, "Distribute Columns left the table");
}

/// One column selected, or cells of one row for Distribute Rows: refused, as in Word.
#[test]
fn one_selected_column_or_row_is_refused() {
    let mut s = doc();
    let before = table(&s).clone();
    select(&mut s, (0, 2), (1, 1));
    assert_eq!(refused(&mut s, "table.distributeColumns"), "select two or more columns first");
    select(&mut s, (1, 1), (1, 2));
    assert_eq!(refused(&mut s, "table.distributeRows"), "select two or more rows first");
    assert_eq!(table(&s), &before);
}

/// The message a refused command gives (shown on the status bar as "not available: …").
fn refused(s: &mut Session, id: &str) -> String {
    match s.run(id, &json!({})) {
        Err(crate::CmdError::Disabled(m)) => m,
        r => panic!("{id} wasn't refused: {r:?}"),
    }
}

/// Grid 20, 80, 200; the first row has three cells, the other two a cell over the first two
/// columns (merged down) and one over the last. Rows 0-1 and columns 1-2 selected: the merge
/// would break, so the selected grid columns are evened (to 100 each), which moves the first
/// row's first cell's border into the old extent of the selection. The selection keeps its grid
/// columns, so that cell, never selected, stays out.
#[test]
fn evening_the_grid_columns_keeps_the_selection_on_its_columns() {
    let mut t = Table::new(3, 3, 300.0);
    t.grid = vec![20.0, 80.0, 200.0];
    for row in &mut t.rows[1..3] {
        row.cells.pop();
        row.cells[0].props.span = 2;
    }
    t.rows[1].cells[0].props.vmerge = VMerge::Restart;
    t.rows[2].cells[0].props.vmerge = VMerge::Continue;
    crate::cmd::table::sync_cell_widths(&mut t);
    let mut s = session_with(t);
    select(&mut s, (0, 1), (1, 2));
    let picked = selected(&s);
    assert!(!picked.contains(&(0, 0)), "{picked:?}");
    run(&mut s, "table.distributeColumns");
    assert_eq!(table(&s).grid, vec![100.0; 3]);
    assert_eq!(selected(&s), picked, "no unselected cell came in");
    s.run("table.shading", &json!({"color": "FF0000"})).unwrap();
    assert!(table(&s).rows[0].cells[0].props.shading.is_none(), "the first row's first cell isn't shaded");
}

/// A table without borders or margins whose rows are `heights` points high, exactly, each cell
/// holding a short line; columns 100 points wide.
fn plain_table(heights: &[f32], cols: usize) -> Table {
    let mut t = Table::new(heights.len(), cols, 100.0 * cols as f32);
    t.props.style = None;
    t.props.borders = None;
    t.grid = vec![100.0; cols];
    crate::cmd::table::sync_cell_widths(&mut t);
    for (r, (row, h)) in t.rows.iter_mut().zip(heights).enumerate() {
        row.props.height = Some(*h);
        row.props.height_rule = HeightRule::Exact;
        for (c, cell) in row.cells.iter_mut().enumerate() {
            cell.blocks = Cell::with_text(&format!("c{r}{c}")).blocks;
        }
    }
    t
}

/// Two 100-point rows, every cell of the first merged down into the second: each cell box of
/// the first row runs over both rows, but the row itself is 100 points high, so both stay 100.
#[test]
fn a_row_of_merged_cells_is_measured_by_the_row_not_the_merge() {
    let mut t = plain_table(&[100.0, 100.0], 2);
    for c in 0..2 {
        t.rows[0].cells[c].props.vmerge = VMerge::Restart;
        t.rows[1].cells[c].props.vmerge = VMerge::Continue;
    }
    let mut s = session_with(t);
    run(&mut s, "table.distributeRows");
    assert_eq!(heights(&s), vec![(Some(100.0), HeightRule::AtLeast); 2]);
}

/// A header row repeated at the top of the next page counts once, as in Word (measured: a 20
/// and a 40-point row, the first a repeated header, get 29.5 with half-point borders; 30 here,
/// without borders).
#[test]
fn a_repeated_header_row_counts_once() {
    let mut heights_set = vec![20.0, 40.0];
    heights_set.extend([30.0; 38]);
    let mut t = plain_table(&heights_set, 2);
    t.rows[0].props.header = true;
    let mut s = session_with(t);
    let pages = s.layout().pages.len();
    assert!(pages > 1, "the table runs over {pages} page(s)");
    select(&mut s, (0, 1), (0, 1));
    run(&mut s, "table.distributeRows");
    assert_eq!(heights(&s)[..3], [(Some(30.0), HeightRule::AtLeast), (Some(30.0), HeightRule::AtLeast), (Some(30.0), HeightRule::Exact)]);
}

/// Rows 610 points high, ten lines and 400 points high, exactly, at the top of the page: the
/// second row starts near the bottom and breaks into the next column of the page (two text
/// columns) or the next page (one). The rows' average is above what the ten lines need, so the
/// drawn heights decide; the second row's two parts count in both cases, so both give the same.
#[test]
fn a_row_split_across_columns_counts_both_parts() {
    let distributed = |columns: u32| {
        let mut t = plain_table(&[610.0, 20.0, 400.0], 2);
        t.rows[1].props.height = None;
        t.rows[1].props.height_rule = HeightRule::Auto;
        t.rows[1].cells[0].blocks = Cell::with_text(&(1..=10).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n")).blocks;
        let mut d = Document::new();
        d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
        d.last_section.columns.count = columns;
        let mut s = Session::new(d);
        s.sel = Selection::caret(cell_pos(0, 0));
        let parts =
            s.layout().pages.iter().flat_map(|p| &p.items).filter(|it| matches!(it, wordcraft_layout::Placed::Cell { row: 1, cell: 0, .. })).count();
        assert_eq!(parts, 2, "the second row breaks in {columns} column(s)");
        run(&mut s, "table.distributeRows");
        table(&s).rows[0].props.height.unwrap()
    };
    let (one, two) = (distributed(1), distributed(2));
    assert!(one > 340.0, "the rows' average decides: {one}");
    assert!((one - two).abs() < 0.06, "one column {one}, two columns {two}");
}

/// An outer one-cell table holding a table whose first row, a header row, has fifty lines: the
/// outer row breaks across pages through that header row. Its part on the next page is the
/// row going on, not a repeated copy, so it counts: Distribute Rows in the inner table gives the
/// same height as when the row isn't a header row.
#[test]
fn a_header_row_breaking_across_pages_counts_all_its_parts() {
    let distributed = |header: bool| {
        let mut inner = plain_table(&[20.0, 20.0], 2);
        for row in &mut inner.rows {
            row.props.height = None;
            row.props.height_rule = HeightRule::Auto;
        }
        inner.rows[0].props.header = header;
        inner.rows[0].cells[0].blocks = Cell::with_text(&(1..=50).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n")).blocks;
        let mut outer = plain_table(&[20.0], 1);
        outer.grid = vec![300.0];
        crate::cmd::table::sync_cell_widths(&mut outer);
        outer.rows[0].props.height = None;
        outer.rows[0].props.height_rule = HeightRule::Auto;
        outer.rows[0].cells[0].blocks = vec![Arc::new(Block::Table(inner)), para_block(Paragraph::new())];
        let mut s = session_with(outer);
        s.sel = Selection::caret(Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0, 0, 0, 0]), 0));
        let inner_path = Path(vec![0, 0, 0, 0]);
        let pages = s
            .layout()
            .pages
            .iter()
            .filter(|p| p.items.iter().any(|it| matches!(it, wordcraft_layout::Placed::Cell { table, row: 0, cell: 0, .. } if *table == inner_path)))
            .count();
        assert!(pages > 1, "the inner header row breaks across pages: {pages}");
        run(&mut s, "table.distributeRows");
        let outer = table(&s);
        let Some(Block::Table(inner)) = outer.rows[0].cells[0].blocks.first().map(|b| &**b) else { panic!("the inner table") };
        inner.rows[0].props.height.unwrap()
    };
    let (plain, header) = (distributed(false), distributed(true));
    assert!(plain > 500.0, "fifty lines: {plain}");
    assert!((plain - header).abs() < 0.06, "not a header row {plain}, a header row {header}");
}

/// Before Word 2013 layout a header row can stay alone at the foot of a page and repeat at the top
/// of the next, above the first row below it: that copy isn't counted either. The rows get the
/// height they get when the first isn't a header row.
#[test]
fn a_header_row_alone_on_a_page_before_its_repeat_counts_once() {
    let distributed = |header: bool, columns: u32| {
        let mut t = plain_table(&[600.0, 60.0, 60.0], 2);
        t.rows[0].props.header = header;
        let mut d = Document::new();
        d.settings.compat_mode = Some(14);
        d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
        d.last_section.columns.count = columns;
        let mut s = Session::new(d);
        s.sel = Selection::caret(cell_pos(0, 0));
        let copies =
            s.layout().pages.iter().flat_map(|p| &p.items).filter(|it| matches!(it, wordcraft_layout::Placed::Cell { row: 0, cell: 0, .. })).count();
        assert_eq!(copies, if header { 3 } else { 1 }, "the header row alone, then above each of the two rows");
        run(&mut s, "table.distributeRows");
        table(&s).rows[0].props.height.unwrap()
    };
    for columns in [1, 2] {
        let (plain, header) = (distributed(false, columns), distributed(true, columns));
        assert!((plain - header).abs() < 0.06, "{columns} column(s): not a header row {plain}, a header row {header}");
    }
}
