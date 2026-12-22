//! #7874: Home › Paragraph › Borders with whole table cells selected borders the cells as a
//! block, as Word does, instead of each paragraph in them.

use std::sync::Arc;

use serde_json::json;
use wordcraft_doc::props::{Border, Borders};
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

fn table(s: &Session) -> &Table {
    s.doc.body.iter().find_map(|b| b.as_table()).unwrap()
}

fn cell_borders(s: &Session, r: usize, c: usize) -> Borders {
    table(s).rows[r].cells[c].props.borders.unwrap_or_default()
}

/// Which sides of cell (`r`, `c`) the layout draws a line on, the table style's lines included:
/// top, left, bottom, right.
fn drawn(s: &Session, r: usize, c: usize) -> [bool; 4] {
    let b = wordcraft_layout::cell_borders(&s.doc, table(s), r, c);
    [b.top, b.left, b.bottom, b.right].map(|x| x.is_some_and(|x| x.is_visible()))
}

/// Which sides of cell (`r`, `c`) show a line: top, left, bottom, right.
fn shown(s: &Session, r: usize, c: usize) -> [bool; 4] {
    let b = cell_borders(s, r, c);
    [b.top, b.left, b.bottom, b.right].map(|x| x.is_some_and(|x| x.is_visible()))
}

/// Whether any paragraph in the table has borders of its own.
fn para_borders(s: &Session) -> bool {
    table(s).rows.iter().flat_map(|r| &r.cells).flat_map(|c| &c.blocks).filter_map(|b| b.as_para()).any(|p| p.props.borders.is_some())
}

fn borders(s: &mut Session, kind: &str) {
    s.run("para.borders", &json!({"kind": kind})).unwrap();
}

/// Select whole cells: rows `rows` and grid columns `cols` of the table.
fn select(s: &mut Session, rows: (usize, usize), cols: (usize, usize)) {
    crate::cmd::table::select_range(s, StoryRef::Body, &Path(vec![0]), rows, cols).unwrap();
}

#[test]
fn all_borders_on_a_selected_table_borders_every_cell() {
    let mut s = doc();
    s.run("table.selectTable", &json!({})).unwrap();
    borders(&mut s, "all");
    for r in 0..3 {
        for c in 0..3 {
            assert_eq!(shown(&s, r, c), [true; 4], "cell ({r}, {c}) has a line on every side");
        }
    }
    assert!(!para_borders(&s), "the paragraphs in the cells get no borders of their own");
    // The line is the one asked for, with no paragraph spacing.
    let top = cell_borders(&s, 1, 1).top.unwrap();
    assert_eq!((top.width, top.space), (0.5, 0.0));
}

#[test]
fn outside_and_inside_borders_follow_the_selected_block() {
    let mut s = doc();
    // The top-left 2 x 2 cells.
    select(&mut s, (0, 1), (0, 1));
    borders(&mut s, "outside");
    assert_eq!(shown(&s, 0, 0), [true, true, false, false]);
    assert_eq!(shown(&s, 0, 1), [true, false, false, true]);
    assert_eq!(shown(&s, 1, 0), [false, true, true, false]);
    assert_eq!(shown(&s, 1, 1), [false, false, true, true]);
    assert_eq!(table(&s).rows[2].cells[2].props.borders, None, "a cell outside the selection is left alone");
    // The cells beyond the block share its edge lines: their facing sides get the same line.
    assert_eq!(shown(&s, 0, 2), [false, true, false, false]);
    assert_eq!(shown(&s, 2, 0), [true, false, false, false]);
    borders(&mut s, "inside");
    assert_eq!(shown(&s, 0, 0), [true; 4]);
    assert_eq!(shown(&s, 1, 1), [true; 4]);
    assert_eq!(shown(&s, 0, 2), [false, true, false, false], "Inside leaves the cells beyond the block alone");
    assert!(!para_borders(&s));
}

#[test]
fn no_border_on_a_row_clears_the_lines_it_shares_with_the_rows_around_it() {
    let mut s = doc();
    s.run("table.selectTable", &json!({})).unwrap();
    borders(&mut s, "all");
    select(&mut s, (1, 1), (0, 2));
    borders(&mut s, "none");
    for c in 0..3 {
        // Each cell draws its own sides, so the rows above and below must not keep the lines.
        assert_eq!(shown(&s, 0, c), [true, true, false, true], "the row above keeps its other lines, cell (0, {c})");
        assert_eq!(shown(&s, 1, c), [false; 4], "cell (1, {c})");
        assert_eq!(shown(&s, 2, c), [false, true, true, true], "the row below keeps its other lines, cell (2, {c})");
    }
}

#[test]
fn a_row_that_skips_grid_columns_has_its_first_cell_on_the_outside() {
    let mut s = doc();
    // The middle row starts at grid column 1 (`w:gridBefore`): two cells.
    let tb = s.doc.table_mut(StoryRef::Body, &Path(vec![0])).unwrap();
    tb.rows[1].cells.remove(0);
    tb.rows[1].props.grid_before = 1;
    s.run("table.selectTable", &json!({})).unwrap();
    borders(&mut s, "none");
    borders(&mut s, "outside");
    assert_eq!(shown(&s, 1, 0), [false, true, false, false], "the row's first cell is on the table's left edge");
    assert_eq!(shown(&s, 1, 1), [false, false, false, true]);
    borders(&mut s, "none");
    borders(&mut s, "inside");
    assert_eq!(shown(&s, 1, 0), [true, false, true, true], "Inside leaves the row's outer edge without a line");
}

/// #5764: a width-0 edge (`w:sz="0"`, or a table border without `w:sz`) is drawn as a hairline, so
/// toggling that side takes it off instead of putting a thicker line over it.
#[test]
fn a_side_drawn_as_a_hairline_toggles_off() {
    let mut s = doc();
    select(&mut s, (1, 1), (0, 2));
    borders(&mut s, "none");
    for cell in &mut s.doc.table_mut(StoryRef::Body, &Path(vec![0])).unwrap().rows[1].cells {
        cell.props.borders = Some(Borders { bottom: Some(Border::single(0.0)), ..cell.props.borders.unwrap_or_default() });
    }
    let bottom_drawn = |s: &Session, c: usize| cell_borders(s, 1, c).bottom.is_some_and(|b| b.is_drawn());
    assert!((0..3).all(|c| bottom_drawn(&s, c)));
    borders(&mut s, "bottom");
    assert!((0..3).all(|c| !bottom_drawn(&s, c)), "{:?}", cell_borders(&s, 1, 0).bottom);
}

#[test]
fn one_side_toggles_along_the_block_edge_and_no_border_clears_the_cells() {
    let mut s = doc();
    // The middle row, with no line on it or around it.
    select(&mut s, (1, 1), (0, 2));
    borders(&mut s, "none");
    borders(&mut s, "bottom");
    for c in 0..3 {
        assert_eq!(shown(&s, 1, c), [false, false, true, false], "cell (1, {c})");
    }
    borders(&mut s, "bottom");
    for c in 0..3 {
        assert_eq!(shown(&s, 1, c), [false; 4], "the second press takes the bottom line off cell (1, {c})");
    }
    borders(&mut s, "all");
    borders(&mut s, "none");
    let nil = |x: Option<Border>| x.is_some_and(|x| !x.is_visible());
    for c in 0..3 {
        let b = cell_borders(&s, 1, c);
        assert!(
            nil(b.top) && nil(b.left) && nil(b.bottom) && nil(b.right),
            "No Border writes no line on every side of cell (1, {c}), over the table's own borders"
        );
    }
}

#[test]
fn a_caret_in_a_cell_still_borders_its_paragraph() {
    let mut s = doc();
    borders(&mut s, "all");
    assert!(para_borders(&s), "without whole cells selected, the paragraph is bordered as before");
    assert_eq!(table(&s).rows[0].cells[0].props.borders, None);
}

/// A line the table's style draws counts as shown: the first press of one side takes it off,
/// from the cells along the edge and the ones beyond it, and the second puts it back.
#[test]
fn one_side_takes_off_a_line_the_table_style_draws() {
    let mut s = doc();
    assert!(table(&s).rows[1].cells.iter().all(|c| c.props.borders.is_none()), "no cell has borders of its own");
    assert!((0..3).all(|c| drawn(&s, 1, c)[2]), "Table Grid draws the middle row's bottom line");
    select(&mut s, (1, 1), (0, 2));
    borders(&mut s, "bottom");
    for c in 0..3 {
        assert!(!drawn(&s, 1, c)[2] && !drawn(&s, 2, c)[0], "the first press takes the line off cell (1, {c})");
        assert!(drawn(&s, 1, c)[0], "the other sides keep the style's lines, cell (1, {c})");
    }
    borders(&mut s, "bottom");
    assert!((0..3).all(|c| drawn(&s, 1, c)[2]), "the second press puts it back");
}

/// A column whose middle row skips it (`w:gridBefore`) is two blocks of cells: the cells above
/// and below the gap face it with an outer edge, not an inside one.
#[test]
fn a_column_with_a_skipped_middle_cell_has_outer_edges_at_the_gap() {
    let mut s = doc();
    let tb = s.doc.table_mut(StoryRef::Body, &Path(vec![0])).unwrap();
    tb.rows[1].cells.remove(0);
    tb.rows[1].props.grid_before = 1;
    s.run("table.selectTable", &json!({})).unwrap();
    borders(&mut s, "none");
    // The first grid column: cells (0, 0) and (2, 0); the middle row has no cell there.
    select(&mut s, (0, 2), (0, 0));
    borders(&mut s, "outside");
    assert_eq!(shown(&s, 0, 0), [true; 4], "Outside draws the bottom of the cell above the gap");
    assert_eq!(shown(&s, 2, 0), [true; 4], "and the top of the cell below it");
    borders(&mut s, "none");
    borders(&mut s, "inside");
    assert_eq!(shown(&s, 0, 0), [false; 4], "Inside has no line between cells that don't meet");
    assert_eq!(shown(&s, 2, 0), [false; 4]);
}

/// A line drawn along only part of an edge isn't shown along it: the press completes it. Here
/// the selected cell spans the three cells below it, and only the first of them draws its top.
#[test]
fn one_side_completes_a_line_drawn_along_part_of_the_edge() {
    let mut s = doc();
    let nil = Border { style: wordcraft_doc::props::BorderStyle::None, width: 0.0, color: None, space: 0.0 };
    let line = Border { style: wordcraft_doc::props::BorderStyle::Single, width: 0.5, color: None, space: 0.0 };
    let tb = s.doc.table_mut(StoryRef::Body, &Path(vec![0])).unwrap();
    tb.rows[0].cells.truncate(1);
    tb.rows[0].cells[0].props.span = 3;
    tb.rows[0].cells[0].props.borders = Some(Borders { bottom: Some(nil), ..Default::default() });
    for (c, cell) in tb.rows[1].cells.iter_mut().enumerate() {
        cell.props.borders = Some(Borders { top: Some(if c == 0 { line } else { nil }), ..Default::default() });
    }
    select(&mut s, (0, 0), (0, 2));
    borders(&mut s, "bottom");
    assert!(drawn(&s, 0, 0)[2], "the line goes all along the selected cell's bottom");
    assert!((0..3).all(|c| drawn(&s, 1, c)[0]), "and along the tops of the cells below");
}

/// A cell merged over two rows is one cell: selected from its first row, No Border clears its
/// outline in the second row too.
#[test]
fn no_border_clears_all_of_a_vertically_merged_cell() {
    use wordcraft_doc::props::VMerge;
    let mut s = doc();
    let tb = s.doc.table_mut(StoryRef::Body, &Path(vec![0])).unwrap();
    tb.rows[0].cells[1].props.vmerge = VMerge::Restart;
    tb.rows[1].cells[1].props.vmerge = VMerge::Continue;
    s.run("table.selectTable", &json!({})).unwrap();
    borders(&mut s, "all");
    // The merged cell, as selecting it from its first row selects it.
    select(&mut s, (0, 0), (1, 1));
    borders(&mut s, "none");
    assert_eq!(shown(&s, 0, 1), [false; 4]);
    assert_eq!(shown(&s, 1, 1), [false; 4], "the merged cell's second row keeps no line");
    assert!(shown(&s, 1, 0)[1] && shown(&s, 2, 1)[2], "the cells around it keep their other lines");
}

/// The cells below draw a line along only part of the edge when their row skips the rest of its
/// columns (`w:gridAfter`): the press completes it.
#[test]
fn one_side_completes_a_line_over_a_row_that_skips_columns() {
    let mut s = doc();
    let nil = Border { style: wordcraft_doc::props::BorderStyle::None, width: 0.0, color: None, space: 0.0 };
    let line = Border { style: wordcraft_doc::props::BorderStyle::Single, width: 0.5, color: None, space: 0.0 };
    let tb = s.doc.table_mut(StoryRef::Body, &Path(vec![0])).unwrap();
    tb.rows[0].cells.truncate(1);
    tb.rows[0].cells[0].props.span = 3;
    tb.rows[0].cells[0].props.borders = Some(Borders { bottom: Some(nil), ..Default::default() });
    tb.rows[1].cells.truncate(1);
    tb.rows[1].props.grid_after = 2;
    tb.rows[1].cells[0].props.borders = Some(Borders { top: Some(line), ..Default::default() });
    select(&mut s, (0, 0), (0, 2));
    borders(&mut s, "bottom");
    assert!(drawn(&s, 0, 0)[2], "the selected cell's bottom gets the line all along it");
}
