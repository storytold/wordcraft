//! #7728: a body floating table is painted over later body paragraphs' opaque shading so the
//! shading does not cover its cell text, while staying below foreground floating pictures (even
//! those anchored earlier) and above behind-text pictures, keeping each table as a whole group
//! and preserving reading order.

use super::lay;
use crate::{Block, Document, Page, Path, Placed, StoryRef};
use wordcraft_doc::para::{Anchor, Float, InlineObject, Wrap};
use wordcraft_doc::props::{Border, Borders, Rgb, TableFloat};
use wordcraft_doc::{Paragraph, Pos, Table, para_block};
use wordcraft_geom::Rect;

const PARA_SHADE: Rgb = Rgb(0xE8, 0xEE, 0xF5);
const TABLE_A_SHADE: Rgb = Rgb(0xFA, 0xF0, 0xD8);
const TABLE_B_SHADE: Rgb = Rgb(0xE0, 0xF2, 0xE9);

fn floating_table(rows: &[&str], width: f32, x: f32, y: f32, fill: Rgb) -> Block {
    let mut t = Table::new(rows.len(), 1, width);
    t.props.style = None;
    t.props.fixed = true;
    let edge = Some(Border::single(0.5));
    let borders = Borders { top: edge, bottom: edge, left: edge, right: edge, ..Borders::default() };
    for (row, text) in t.rows.iter_mut().zip(rows) {
        let cell = &mut row.cells[0];
        cell.props.shading = Some(fill);
        cell.props.borders = Some(borders);
        cell.blocks = vec![para_block(Paragraph::with_text(text, Default::default()))];
    }
    t.props.float = Some(TableFloat { h_rel: Anchor::Column, v_rel: Anchor::Paragraph, x, y, dist: [9.0, 0.0, 9.0, 0.0], ..Default::default() });
    Block::Table(t)
}

fn picture(media: &str, w: f32, h: f32, wrap: Wrap, x: f32, y: f32) -> InlineObject {
    InlineObject::Image {
        media: media.into(),
        w,
        h,
        alt: String::new(),
        float: Float { wrap, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, x, y, ..Default::default() },
        crop: [0.0; 4],
        ole: None,
        fx: Default::default(),
    }
}

fn table_area(page: &Page, block: u32) -> Rect {
    page.items
        .iter()
        .filter_map(|it| match it {
            Placed::Cell { story: StoryRef::Body, table, rect, .. } if table.0 == [block] => Some(*rect),
            _ => None,
        })
        .reduce(|a, b| a.union(&b))
        .expect("floating table has laid-out cells")
}

/// Indices of every item belonging to table `block` (its cell fills, cell lines, borders and cell
/// hit boxes) and indices of its cell text lines alone.
fn table_items(page: &Page, block: u32, fill: Rgb) -> (Vec<usize>, Vec<usize>, Rect) {
    let area = table_area(page, block);
    let bounds = area.expand(2.0);
    let mut all = Vec::new();
    let mut lines = Vec::new();
    for (idx, it) in page.items.iter().enumerate() {
        match it {
            Placed::Fill { color, .. } if *color == fill => all.push(idx),
            Placed::Lines { story: StoryRef::Body, path, .. } if path.0.first() == Some(&block) && path.0.len() > 1 => {
                all.push(idx);
                lines.push(idx);
            }
            Placed::Cell { story: StoryRef::Body, table, .. } if table.0 == [block] => all.push(idx),
            Placed::Rule { x0, y0, x1, y1, .. }
                if bounds.contains(wordcraft_geom::Point::new(*x0, *y0)) && bounds.contains(wordcraft_geom::Point::new(*x1, *y1)) =>
            {
                all.push(idx);
            }
            _ => {}
        }
    }
    assert!(!all.is_empty(), "table {block} produced items");
    assert!(!lines.is_empty(), "table {block} produced cell text lines");
    (all, lines, area)
}

fn assert_contiguous_group(indices: &[usize], label: &str) {
    let first = *indices.first().expect("non-empty group");
    let last = *indices.last().expect("non-empty group");
    assert_eq!(last - first + 1, indices.len(), "{label}: items must stay together as one contiguous group: {indices:?}");
}

fn assert_reading_permutation(page: &Page) {
    assert_eq!(page.reading.len(), page.items.len(), "reading map covers every page item");
    let mut ranks = page.reading.clone();
    ranks.sort_unstable();
    assert!(ranks.iter().copied().eq(0..page.items.len()), "reading map is a permutation of 0..{}", page.items.len());
}

fn body_line_index(page: &Page, block: u32) -> usize {
    page.items
        .iter()
        .position(|it| matches!(it, Placed::Lines { story: StoryRef::Body, path, .. } if path.0 == [block]))
        .unwrap_or_else(|| panic!("body line for block {block}"))
}

fn image_index(page: &Page, media: &str) -> usize {
    page.items.iter().position(|it| matches!(it, Placed::Image { media: m, .. } if m == media)).unwrap_or_else(|| panic!("placed image {media:?}"))
}

#[test]
fn floating_table_is_drawn_over_overlapping_later_paragraph_shading_preserving_reading_order() {
    crate::test_fonts();
    let mut d = Document::from_text("Before\nBeside one\nBeside two\nBeside three\nBeside four");
    d.insert_block(StoryRef::Body, &Path::top(1), floating_table(&["Float row 1", "Float row 2"], 150.0, 0.0, 0.0, TABLE_A_SHADE)).unwrap();
    for block in 2..=5 {
        let p = d.para_mut(StoryRef::Body, &Path::top(block)).unwrap();
        p.props.shading = Some(PARA_SHADE);
        p.props.space_before = Some(0.0);
        p.props.space_after = Some(0.0);
    }

    let l = lay(&d);
    assert_eq!(l.pages.len(), 1);
    let page = &l.pages[0];
    assert_eq!(page.float_tables, [Path::top(1)]);

    let (tbl_items, tbl_lines, tbl_rect) = table_items(page, 1, TABLE_A_SHADE);
    assert_eq!(tbl_lines.len(), 2, "both rows' cell text are laid out");
    assert_contiguous_group(&tbl_items, "floating table");

    let overlapping_fills: Vec<(usize, Rect)> = page
        .items
        .iter()
        .enumerate()
        .filter_map(|(k, it)| match it {
            Placed::Fill { rect, color } if *color == PARA_SHADE && rect.intersects(&tbl_rect) => Some((k, *rect)),
            _ => None,
        })
        .collect();
    assert!(!overlapping_fills.is_empty(), "later paragraph shading overlaps the narrow floating table: {tbl_rect:?}");

    let first_table_item = *tbl_items.first().unwrap();
    for (fill_idx, fill_rect) in &overlapping_fills {
        assert!(
            *fill_idx < first_table_item,
            "shading at {fill_idx} ({fill_rect:?}) must paint before floating table at {first_table_item} ({tbl_rect:?})"
        );
    }

    assert_reading_permutation(page);
    let before_idx = body_line_index(page, 0);
    let after_idx = body_line_index(page, 2);
    assert!(page.reading[before_idx] < page.reading[tbl_lines[0]], "table reads after preceding paragraph");
    assert!(page.reading[tbl_lines[0]] < page.reading[tbl_lines[1]], "table rows keep reading order");
    assert!(page.reading[tbl_lines[1]] < page.reading[after_idx], "table reads before following shaded paragraph");
}

#[test]
fn floating_table_sits_between_behind_and_foreground_pictures() {
    crate::test_fonts();
    for fg_wrap in [Wrap::InFrontOfText, Wrap::Square] {
        let mut d = Document::from_text("Anchor\nBeside one\nBeside two\nBeside three\nBeside four");
        d.insert_object(&Pos::body(0, 0), picture("behind_early", 120.0, 40.0, Wrap::BehindText, 10.0, 10.0), &Default::default()).unwrap();
        d.insert_object(&Pos::body(0, 0), picture("front_early", 80.0, 30.0, fg_wrap, 20.0, 20.0), &Default::default()).unwrap();
        d.insert_block(StoryRef::Body, &Path::top(1), floating_table(&["Cell alpha", "Cell beta"], 150.0, 0.0, 0.0, TABLE_A_SHADE)).unwrap();
        for block in 2..=5 {
            let p = d.para_mut(StoryRef::Body, &Path::top(block)).unwrap();
            p.props.shading = Some(PARA_SHADE);
            p.props.space_before = Some(0.0);
            p.props.space_after = Some(0.0);
        }
        d.insert_object(&Pos::body(3, 0), picture("behind_late", 120.0, 40.0, Wrap::BehindText, 10.0, 0.0), &Default::default()).unwrap();

        let l = lay(&d);
        assert_eq!(l.pages.len(), 1, "{fg_wrap:?}");
        let page = &l.pages[0];
        assert_eq!(page.float_tables, [Path::top(1)], "{fg_wrap:?}");

        let (tbl_items, tbl_lines, tbl_rect) = table_items(page, 1, TABLE_A_SHADE);
        assert_contiguous_group(&tbl_items, "floating table");
        let tbl_first = *tbl_items.first().unwrap();
        let tbl_last = *tbl_items.last().unwrap();

        let behind_early = image_index(page, "behind_early");
        let behind_late = image_index(page, "behind_late");
        let front_early = image_index(page, "front_early");
        let shading_indices: Vec<usize> = page
            .items
            .iter()
            .enumerate()
            .filter_map(|(k, it)| match it {
                Placed::Fill { rect, color } if *color == PARA_SHADE && rect.intersects(&tbl_rect) => Some(k),
                _ => None,
            })
            .collect();
        assert!(!shading_indices.is_empty(), "{fg_wrap:?}: paragraph shading overlaps floating table");

        assert!(behind_early < tbl_first, "{fg_wrap:?}: early behind-text picture stays under floating table");
        assert!(behind_late < tbl_first, "{fg_wrap:?}: late behind-text picture stays under floating table");
        for shade_idx in shading_indices {
            assert!(behind_early < shade_idx && behind_late < shade_idx, "{fg_wrap:?}: behind-text pictures stay under shading");
            assert!(shade_idx < tbl_first, "{fg_wrap:?}: shading stays under floating table");
        }
        assert!(tbl_last < front_early, "{fg_wrap:?}: earlier-anchored foreground picture ({front_early}) stays over floating table ({tbl_last})");

        assert_reading_permutation(page);
        let anchor_idx = body_line_index(page, 0);
        let after_idx = body_line_index(page, 2);
        assert!(page.reading[anchor_idx] < page.reading[front_early], "{fg_wrap:?}: foreground picture reads after its anchor");
        assert!(page.reading[front_early] < page.reading[tbl_lines[0]], "{fg_wrap:?}: earlier foreground picture reads before table");
        assert!(page.reading[tbl_lines[1]] < page.reading[after_idx], "{fg_wrap:?}: table reads before later body paragraph");
    }
}

#[test]
fn multiple_floating_tables_keep_groups_and_relative_order() {
    crate::test_fonts();
    let mut d = Document::from_text("Anchor\nMiddle one\nMiddle two\nAfter one\nAfter two");
    d.insert_object(&Pos::body(0, 0), picture("front_top", 80.0, 30.0, Wrap::InFrontOfText, 10.0, 10.0), &Default::default()).unwrap();
    d.insert_block(StoryRef::Body, &Path::top(1), floating_table(&["First A", "First B"], 140.0, 0.0, 0.0, TABLE_A_SHADE)).unwrap();
    d.insert_block(StoryRef::Body, &Path::top(4), floating_table(&["Second A", "Second B"], 140.0, 0.0, 0.0, TABLE_B_SHADE)).unwrap();
    for block in [2usize, 3, 5, 6] {
        let p = d.para_mut(StoryRef::Body, &Path::top(block)).unwrap();
        p.props.shading = Some(PARA_SHADE);
        p.props.space_before = Some(0.0);
        p.props.space_after = Some(0.0);
    }

    let l = lay(&d);
    assert_eq!(l.pages.len(), 1);
    let page = &l.pages[0];
    assert_eq!(page.float_tables, [Path::top(1), Path::top(4)]);

    let (t1_items, t1_lines, t1_rect) = table_items(page, 1, TABLE_A_SHADE);
    let (t2_items, t2_lines, t2_rect) = table_items(page, 4, TABLE_B_SHADE);
    assert_contiguous_group(&t1_items, "first floating table");
    assert_contiguous_group(&t2_items, "second floating table");
    assert!(*t1_items.last().unwrap() < *t2_items.first().unwrap(), "first floating table paints before second");

    let front_top = image_index(page, "front_top");
    assert!(*t2_items.last().unwrap() < front_top, "earlier-anchored foreground picture paints over both floating tables");

    let max_shade = page
        .items
        .iter()
        .enumerate()
        .filter_map(|(k, it)| match it {
            Placed::Fill { rect, color } if *color == PARA_SHADE && (rect.intersects(&t1_rect) || rect.intersects(&t2_rect)) => Some(k),
            _ => None,
        })
        .max()
        .expect("overlapping paragraph shading exists");
    assert!(max_shade < *t1_items.first().unwrap(), "all overlapping shading paints before both floating tables");

    assert_reading_permutation(page);
    let mid_idx = body_line_index(page, 2);
    let after_idx = body_line_index(page, 5);
    assert!(page.reading[t1_lines[1]] < page.reading[mid_idx]);
    assert!(page.reading[mid_idx] < page.reading[t2_lines[0]]);
    assert!(page.reading[t2_lines[1]] < page.reading[after_idx]);
}

#[test]
fn normal_inline_table_paint_order_is_unchanged() {
    crate::test_fonts();
    let mut d = Document::from_text("Before\nAfter");
    let mut t = Table::new(1, 1, 150.0);
    t.props.style = None;
    t.props.fixed = true;
    t.rows[0].cells[0].props.shading = Some(TABLE_A_SHADE);
    t.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("Inline cell", Default::default()))];
    d.insert_block(StoryRef::Body, &Path::top(1), Block::Table(t)).unwrap();
    d.para_mut(StoryRef::Body, &Path::top(2)).unwrap().props.shading = Some(PARA_SHADE);

    let l = lay(&d);
    assert_eq!(l.pages.len(), 1);
    let page = &l.pages[0];
    assert!(page.float_tables.is_empty());
    assert!(page.reading.is_empty(), "pages without raised floats keep empty reading map");

    let (tbl_items, _, _) = table_items(page, 1, TABLE_A_SHADE);
    let after_fill =
        page.items.iter().position(|it| matches!(it, Placed::Fill { color, .. } if *color == PARA_SHADE)).expect("after paragraph shading");
    assert!(*tbl_items.last().unwrap() < after_fill, "normal table stays in body order before following paragraph");
}

#[test]
fn matching_paragraph_shading_stays_with_the_floating_cell_above_a_body_border() {
    crate::test_fonts();
    let mut d = Document::from_text("Above\nBeside");
    let above = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    above.props.indent_right = Some(468.0 - 150.0);
    above.props.shading = Some(PARA_SHADE);
    above.props.space_after = Some(0.0);
    let beside = d.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
    beside.props.space_before = Some(0.0);
    beside.props.space_after = Some(0.0);
    beside.props.borders = Some(Borders { bottom: Some(Border::single(1.0)), ..Default::default() });

    // The cell paragraph starts where the equally wide, equally shaded body paragraph ends.
    let mut t = Table::new(1, 1, 150.0);
    t.props.style = None;
    t.props.fixed = true;
    t.props.cell_margins = Some([0.0; 4]);
    t.props.float = Some(TableFloat { h_rel: Anchor::Column, v_rel: Anchor::Paragraph, dist: [9.0, 0.0, 9.0, 0.0], ..Default::default() });
    let mut p = Paragraph::with_text("First\nSecond", Default::default());
    p.props.space_before = Some(0.0);
    p.props.space_after = Some(0.0);
    p.props.shading = Some(PARA_SHADE);
    t.rows[0].cells[0].blocks = vec![para_block(p)];
    d.insert_block(StoryRef::Body, &Path::top(1), Block::Table(t)).unwrap();

    let l = lay(&d);
    let page = &l.pages[0];
    let cell = table_area(page, 1);
    let border = page
        .items
        .iter()
        .position(|it| matches!(it, Placed::Rule { x0, x1, y0, .. } if *x0 < cell.right() && *x1 > cell.x && *y0 > cell.y && *y0 < cell.bottom()));
    let border = border.expect("the body paragraph's border crosses the cell");
    let fill = page.items.iter().position(|it| matches!(it, Placed::Fill { rect, color } if *color == PARA_SHADE && rect.intersects(&cell)));
    assert!(fill.is_some_and(|k| k > border), "cell shading {fill:?} must cover body border {border}");
    assert_reading_permutation(page);
}

#[test]
fn page_reading_items_restores_document_order_and_handles_empty_or_short_map() {
    crate::test_fonts();
    // Empty reading map: direct order without remapping.
    let plain = Document::from_text("One\nTwo");
    let plain_layout = lay(&plain);
    let plain_page = &plain_layout.pages[0];
    assert!(plain_page.reading.is_empty());
    let plain_paths: Vec<Vec<u32>> = plain_page
        .reading_items()
        .filter_map(|it| match it {
            Placed::Lines { story: StoryRef::Body, path, .. } => Some(path.0.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(plain_paths, vec![vec![0], vec![1]]);

    // Raised floating table: paint order moves it after block 2, reading_items restores block 0 -> table -> block 2.
    let mut d = Document::from_text("Before\nAfter");
    d.insert_block(StoryRef::Body, &Path::top(1), floating_table(&["Row 1", "Row 2"], 150.0, 0.0, 0.0, TABLE_A_SHADE)).unwrap();
    let l = lay(&d);
    let mut page = l.pages[0].clone();
    assert!(!page.reading.is_empty());
    let paint_paths: Vec<Vec<u32>> = page
        .items
        .iter()
        .filter_map(|it| match it {
            Placed::Lines { story: StoryRef::Body, path, .. } => Some(path.0.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(paint_paths, vec![vec![0], vec![2], vec![1, 0, 0, 0], vec![1, 1, 0, 0]]);
    let reading_paths: Vec<Vec<u32>> = page
        .reading_items()
        .filter_map(|it| match it {
            Placed::Lines { story: StoryRef::Body, path, .. } => Some(path.0.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(reading_paths, vec![vec![0], vec![1, 0, 0, 0], vec![1, 1, 0, 0], vec![2]]);

    // Items appended past `reading.len()` (e.g. comment balloons) stay at the end in place.
    let tail = Placed::Fill { rect: Rect::new(0.0, 0.0, 4.0, 4.0), color: Rgb(1, 2, 3) };
    page.items.push(tail);
    assert!(matches!(page.reading_items().last(), Some(Placed::Fill { color: Rgb(1, 2, 3), .. })));
}
