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
    let outside = |r: &(f32, f32, f32, f32)| r.2 < a.x || r.0 > a.right() || r.3 < a.y || r.1 > a.bottom();
    assert!(!rules(&l, 2.0).is_empty() && rules(&l, 2.0).iter().all(outside));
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

/// A table of `rows` rows whose first column is one merged cell.
fn merged(rows: usize) -> Table {
    use wordcraft_doc::props::VMerge;
    let mut t = table(rows, 2, Some(GAP));
    t.props.borders = Some(Borders { between: border(1.0), inside_v: border(1.0), ..Default::default() });
    for (i, r) in t.rows.iter_mut().enumerate() {
        r.cells[0].props.vmerge = if i == 0 { VMerge::Restart } else { VMerge::Continue };
    }
    t
}

fn lines(text: &str, n: usize) -> Vec<Arc<Block>> {
    let mut p = Paragraph::with_text(&vec![text; n].join("\n"), Default::default());
    p.props = ParaProps {
        line_spacing: Some(LineSpacing::Exactly(LINE)),
        space_before: Some(0.0),
        space_after: Some(0.0),
        widow_control: Some(false),
        ..Default::default()
    };
    vec![para_block(p)]
}

#[test]
fn a_merged_cells_text_ends_inside_it() {
    let mut t = merged(2);
    t.rows[0].cells[0].blocks = lines("x", 6);
    let l = lay(t);
    let a = cell(&l, (0, 0));
    assert!(a.h >= 6.0 * LINE - 0.05, "{a:?}");
}

#[test]
fn shading_stays_behind_a_merged_cells_text() {
    use wordcraft_doc::props::VAlign;
    let mut t = merged(3);
    t.props.shading = Rgb::parse("C8C8C8");
    t.rows[0].cells[0].props.valign = Some(VAlign::Bottom);
    let l = lay(t);
    let items = &l.pages[0].items;
    let at = items.iter().position(|i| matches!(i, Placed::Lines { .. })).unwrap();
    let Placed::Lines { x, y, .. } = &items[at] else { panic!("no text") };
    let over = |i: &Placed| matches!(i, Placed::Fill { rect, .. } if rect.x <= *x && rect.right() > *x && rect.y <= *y && rect.bottom() > *y);
    assert!(items[..at].iter().any(over) && !items[at..].iter().any(over));
}

#[test]
fn a_right_to_left_tables_outline_is_mirrored() {
    let mut t = table(1, 2, Some(GAP));
    t.props.bidi_visual = true;
    t.props.borders = Some(Borders { left: border(2.0), right: border(1.0), ..Default::default() });
    let l = lay(t);
    assert!(rules(&l, 2.0)[0].0 > rules(&l, 1.0)[0].0);
}

/// Every upright border on the pages of `l` ends where a horizontal one is, so the boxes are closed.
fn assert_closed(l: &DocLayout) {
    for (n, p) in l.pages.iter().enumerate() {
        let all: Vec<(f32, f32, f32, f32)> =
            p.items.iter().filter_map(|i| if let Placed::Rule { x0, y0, x1, y1, .. } = i { Some((*x0, *y0, *x1, *y1)) } else { None }).collect();
        let (flat, upright): (Vec<_>, Vec<_>) = all.into_iter().partition(|r| near(r.1, r.3));
        for u in &upright {
            for y in [u.1, u.3] {
                let crosses = flat.iter().any(|f| near(f.1, y) && f.0 <= u.0 && f.2 >= u.0);
                let goes_on = upright.iter().any(|v| near(v.0, u.0) && v != u && v.1 <= y + 0.05 && v.3 >= y - 0.05);
                assert!(crosses || goes_on, "page {n}: {u:?} is open at {y}");
            }
        }
    }
}

#[test]
fn a_merged_cell_closes_on_each_page() {
    let l = lay(merged(60));
    assert!(l.pages.len() > 1);
    assert_closed(&l);
}

#[test]
fn a_merged_cell_is_closed_in_nested_floating_and_header_tables() {
    let mut outer = table(1, 1, None);
    outer.rows[0].cells[0].blocks = vec![Arc::new(Block::Table(merged(3))), para_block(Paragraph::new())];
    let mut floating = merged(3);
    floating.props.float = Some(Default::default());
    let mut headed = table(60, 2, Some(GAP));
    let head = merged(2);
    headed.props.borders = head.props.borders;
    for (row, h) in headed.rows.iter_mut().zip(head.rows) {
        *row = h;
        row.props.header = true;
    }
    for t in [outer, floating, headed] {
        let l = lay(t);
        assert!(!rules(&l, 1.0).is_empty());
        assert_closed(&l);
    }
}

#[test]
fn a_split_rows_cells_close_on_each_page() {
    let mut t = table(1, 2, Some(GAP));
    t.props.borders = Some(Borders { between: border(1.0), inside_v: border(1.0), ..Default::default() });
    t.rows[0].cells[0].blocks = lines("x", 70);
    let l = lay(t);
    assert!(l.pages.len() > 1);
    assert_closed(&l);
    // Text stays inside the boxes.
    for p in &l.pages {
        let boxes: Vec<Rect> = p.items.iter().filter_map(|i| if let Placed::Cell { rect, .. } = i { Some(*rect) } else { None }).collect();
        for i in &p.items {
            if let Placed::Lines { para, l0, l1, x, y, .. } = i
                && let (Some(b), Some(bottom)) = (boxes.iter().find(|b| b.x <= *x && *x <= b.right()), crate::item_bottom(*y, para, *l0, *l1))
            {
                assert!(*y >= b.y && bottom <= b.bottom() + 0.05, "{y}..{bottom} in {b:?}");
            }
        }
    }
}

#[test]
fn a_cell_width_of_nothing_is_none_with_spacing_too() {
    let mut t = table(1, 3, Some(GAP));
    // Without a width of its own it is as wide as its cells ask, or as its grid when they don't.
    t.props.width = None;
    t.rows[0].cells.iter_mut().for_each(|c| c.props.width = Some(0.0));
    let plain = lay(t.clone());
    t.rows[0].cells.iter_mut().for_each(|c| c.props.width = None);
    assert_eq!(cell(&plain, (0, 0)), cell(&lay(t), (0, 0)));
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
