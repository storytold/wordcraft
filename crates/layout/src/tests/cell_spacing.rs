//! Space between a table's cells (`w:tblCellSpacing`, #6764), as measured in the PDFs Word for Mac
//! made of public documents: every cell is a box with borders of its own, one spacing in from the
//! grid lines around it and two from the table's edges, and its outer borders stand around them all.
use crate::*;
use wordcraft_doc::props::{Border, Borders, CellSpacing, LineSpacing, ParaProps};
use wordcraft_doc::{Table, para_block};

const GAP: f32 = 3.0;
const LINE: f32 = 14.0;

fn table(rows: usize, cols: usize, gap: Option<f32>) -> Table {
    let mut t = Table::new(rows, cols, 100.0 * cols as f32);
    t.props.fixed = true;
    t.props.width = Some(100.0 * cols as f32);
    t.props.cell_margins = Some([0.0, 4.0, 0.0, 4.0]);
    t.props.style = None;
    t.props.cell_spacing = gap.map(CellSpacing::points);
    for cell in t.rows.iter_mut().flat_map(|r| &mut r.cells) {
        let mut p = Paragraph::with_text("x", Default::default());
        p.props = ParaProps { line_spacing: Some(LineSpacing::Exactly(LINE)), space_before: Some(0.0), space_after: Some(0.0), ..Default::default() };
        cell.blocks = vec![para_block(p)];
    }
    t
}

fn border(width: f32) -> Option<Border> {
    Some(Border::single(width))
}

fn lay(t: Table) -> DocLayout {
    let mut doc = Document::new();
    doc.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::new())];
    layout(&doc, &mut LayoutCache::new(), &LayoutOptions::default())
}

/// The box of cell `(row, cell)` on the first page.
fn cell(l: &DocLayout, at: (usize, usize)) -> Rect {
    let found = l.pages[0].items.iter().find_map(|i| match i {
        Placed::Cell { rect, row, cell, .. } if (*row, *cell) == at => Some(*rect),
        _ => None,
    });
    found.unwrap_or_else(|| panic!("no cell {at:?}"))
}

fn rules(l: &DocLayout, width: f32) -> Vec<(f32, f32, f32, f32)> {
    let of = |i: &Placed| match i {
        Placed::Rule { x0, y0, x1, y1, border } if border.width == width => Some((*x0, *y0, *x1, *y1)),
        _ => None,
    };
    l.pages[0].items.iter().filter_map(of).collect()
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.05
}

#[test]
fn cells_stand_two_spacings_apart_and_from_the_edges() {
    let (plain, l) = (lay(table(2, 2, None)), lay(table(2, 2, Some(GAP))));
    let (edge, a, b, below) = (cell(&plain, (0, 0)), cell(&l, (0, 0)), cell(&l, (0, 1)), cell(&l, (1, 0)));
    assert!(near(a.x - edge.x, 2.0 * GAP) && near(a.y - edge.y, 2.0 * GAP), "{a:?} in {edge:?}");
    assert!(near(b.x - a.right(), 2.0 * GAP), "{a:?} {b:?}");
    assert!(near(below.y - a.bottom(), 2.0 * GAP), "{a:?} {below:?}");
    // The columns keep their places and the table its width.
    assert!(near(cell(&plain, (0, 1)).right() - b.right(), 2.0 * GAP));
    // Every row is two spacings taller; the first and last have one more at the table's edge.
    let after =
        |l: &DocLayout| l.pages[0].items.iter().filter_map(|i| if let Placed::Lines { y, .. } = i { Some(*y) } else { None }).fold(0.0, f32::max);
    assert!(near(after(&l) - after(&plain), 6.0 * GAP), "{} {}", after(&l), after(&plain));
}

#[test]
fn every_cell_has_its_own_borders_inside_the_tables() {
    let mut t = table(2, 2, Some(GAP));
    t.props.borders =
        Some(Borders { top: border(2.0), bottom: border(2.0), left: border(2.0), right: border(2.0), between: border(1.0), inside_v: border(1.0) });
    let l = lay(t);
    // Four sides of four cells, and one outline (its sides in a piece for each row).
    assert_eq!(rules(&l, 1.0).len(), 16);
    let (inner, outer) = (rules(&l, 1.0), rules(&l, 2.0));
    let min = |v: &[(f32, f32, f32, f32)], f: fn(&(f32, f32, f32, f32)) -> f32| v.iter().map(f).fold(f32::MAX, f32::min);
    let max = |v: &[(f32, f32, f32, f32)], f: fn(&(f32, f32, f32, f32)) -> f32| v.iter().map(f).fold(f32::MIN, f32::max);
    assert!(min(&outer, |r| r.0) < min(&inner, |r| r.0) && min(&outer, |r| r.1) < min(&inner, |r| r.1));
    assert!(max(&outer, |r| r.2) > max(&inner, |r| r.2) && max(&outer, |r| r.3) > max(&inner, |r| r.3));
    // Between the rows: both cells' borders and two spacings, edge to edge.
    let (a, below) = (cell(&l, (0, 0)), cell(&l, (1, 0)));
    assert!(near(below.y - a.bottom(), 2.0 * GAP + 1.0), "{a:?} {below:?}");
    // The text clears its cell's whole left border and the margin.
    let text = l.pages[0].items.iter().find_map(|i| if let Placed::Lines { x, .. } = i { Some(*x) } else { None }).unwrap();
    assert!(near(text - a.x, 0.5 + 4.0), "{text} in {a:?}");
}

#[test]
fn an_outline_alone_gives_the_cells_no_borders() {
    let mut t = table(2, 2, Some(GAP));
    t.props.borders = Some(Borders { top: border(2.0), bottom: border(2.0), left: border(2.0), right: border(2.0), ..Default::default() });
    let l = lay(t);
    let a = cell(&l, (0, 0));
    assert!(!rules(&l, 2.0).is_empty() && rules(&l, 2.0).iter().all(|r| r.0 < a.x || r.2 > a.right()));
}

#[test]
fn a_merged_cell_covers_the_spacing_between_its_rows() {
    use wordcraft_doc::props::VMerge;
    let mut t = table(3, 2, Some(GAP));
    t.rows[1].cells[0].props.vmerge = VMerge::Restart;
    t.rows[2].cells[0].props.vmerge = VMerge::Continue;
    let l = lay(t);
    let (merged, second, third) = (cell(&l, (1, 0)), cell(&l, (1, 1)), cell(&l, (2, 1)));
    assert!(near(merged.y, second.y) && near(merged.bottom(), third.bottom()), "{merged:?} {second:?} {third:?}");
}

#[test]
fn spacing_survives_a_page_break_between_rows() {
    let l = lay(table(60, 1, Some(GAP)));
    assert!(l.pages.len() > 1);
    for p in &l.pages {
        let boxes: Vec<Rect> = p.items.iter().filter_map(|i| if let Placed::Cell { rect, .. } = i { Some(*rect) } else { None }).collect();
        assert!(boxes.windows(2).all(|w| near(w[1].y - w[0].bottom(), 2.0 * GAP)));
    }
}
