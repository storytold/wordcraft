//! Synthetic letterhead geometry. No external documents or image assets are used.
use super::*;
use wordcraft_doc::para::{Anchor, Float, Wrap};
use wordcraft_doc::props::VAlign;
use wordcraft_doc::{Paragraph, PartKind};

fn picture(name: &str, w: f32, h: f32, x: f32, y: f32, wrap: Wrap, dist: f32) -> InlineObject {
    InlineObject::Image {
        media: name.into(),
        w,
        h,
        alt: name.into(),
        float: Float { wrap, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, x, y, dist, ..Default::default() },
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    }
}

fn cell_rect(items: &[Placed]) -> Rect {
    items.iter().find_map(|p| if let Placed::Cell { rect, .. } = p { Some(*rect) } else { None }).unwrap()
}

/// A body-table letterhead: a central front-of-text box and two pictures close to the cell's
/// outer edges. Both picture boxes fit; neither their offsets nor the box may move inward.
#[test]
fn cell_letterhead_keeps_picture_offsets_inside_the_outer_edges() {
    let mut d = Document::from_text("Synthetic body");
    d.last_section.page_w = 612.0;
    d.last_section.page_h = 792.0;
    d.last_section.margin_left = 70.9;
    d.last_section.margin_right = 31.5;
    d.last_section.margin_top = 31.2;
    let mut t = Table::new(1, 1, 453.6);
    t.props.style = None;
    t.props.width = Some(453.6);
    t.props.indent = Some(21.05);
    let border = Some(Border { style: BorderStyle::Single, width: 0.5, ..Default::default() });
    t.props.borders = Some(Borders { top: border, left: border, bottom: border, right: border, ..Default::default() });
    t.rows[0].props.height = Some(63.75);
    let mut p = Paragraph::default();
    let box_story = d.add_part(PartKind::TextBox, vec![wordcraft_doc::para_block(Paragraph::with_text("Synthetic letterhead", Default::default()))]);
    let mut central = rect_shape(332.25, 52.5, Float { wrap: Wrap::InFrontOfText, x: 59.9, y: 5.8, dist: 9.0, ..Default::default() });
    if let InlineObject::Shape { story, .. } = &mut central {
        *story = Some(box_story);
    }
    p.insert_object(0, central, &Default::default()).unwrap();
    p.insert_object(0, picture("right", 47.25, 61.6, 395.95, 1.4, Wrap::Through, 9.0), &Default::default()).unwrap();
    p.insert_object(0, picture("left", 63.75, 56.25, -5.15, 2.0, Wrap::Through, 9.0), &Default::default()).unwrap();
    t.rows[0].cells[0].blocks = vec![wordcraft_doc::para_block(p)];
    d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
    let layout = lay(&d);
    let items = &layout.pages[0].items;
    let cell = cell_rect(items);
    let mut checked = 0;
    for item in items {
        if let Placed::Object { rect, origin, text_box, .. } = item {
            let (x, y) = if text_box.is_some() {
                (59.9, 5.8)
            } else if rect.w > 60.0 {
                (-5.15, 2.0)
            } else {
                (395.95, 1.4)
            };
            assert!(rect.x >= cell.x - 0.01 && rect.right() <= cell.right() + 0.01, "the original box fits the outer cell: {rect:?}, {cell:?}");
            assert!((rect.x - origin.x - x).abs() < 0.5, "offset {x} was moved: {rect:?}, origin {origin:?}");
            assert!((rect.y - origin.y - y).abs() < 0.01, "vertical placement is unchanged");
            checked += 1;
        }
    }
    assert_eq!(checked, 3, "two pictures and one central text box");
}

/// A centred header table wider than the text column, with a picture anchored far to its left.
/// The picture touches the outer cell edge, not the text inset or the wrap-distance boundary.
#[test]
fn cell_letterhead_pulls_an_outside_picture_to_the_outer_left_edge() {
    for dist in [0.0, 9.0, 24.0] {
        let mut d = Document::from_text("Synthetic body");
        d.last_section.page_w = 612.0;
        d.last_section.page_h = 792.0;
        d.last_section.margin_left = 70.85;
        d.last_section.margin_right = 70.85;
        d.last_section.header = 5.65;
        let mut t = Table::new(1, 1, 498.05);
        t.props.style = None;
        t.props.width_pct = Some(105.9);
        t.props.align = Some(Align::Center);
        t.rows[0].props.height = Some(67.95);
        t.rows[0].cells[0].props.valign = Some(VAlign::Center);
        let mut p = Paragraph::with_text("Synthetic header", Default::default());
        p.insert_object(0, picture("logo", 79.0, 47.55, -94.7, 2.3, Wrap::BehindText, dist), &Default::default()).unwrap();
        t.rows[0].cells[0].blocks = vec![wordcraft_doc::para_block(p)];
        let header = d.add_part(PartKind::Header, vec![Arc::new(Block::Table(t))]);
        d.last_section.headers.default = Some(header);
        let layout = lay(&d);
        let items = &layout.pages[0].header;
        let cell = cell_rect(items);
        assert!((cell.x - 56.976).abs() < 0.5, "the centred outer cell begins at {cell:?}");
        let objects: Vec<_> =
            items.iter().filter_map(|p| if let Placed::Object { rect, origin, .. } = p { Some((*rect, *origin)) } else { None }).collect();
        assert_eq!(objects.len(), 1);
        let (rect, origin) = objects[0];
        assert!((rect.x - cell.x).abs() < 0.5, "wrap distance {dist}: picture {rect:?}, outer cell {cell:?}");
        assert!((rect.y - origin.y - 2.3).abs() < 0.01, "vertical placement is unchanged");
    }
}

/// Confinement follows the particular cell, including asymmetric margins and RTL column
/// mirroring (cell margins themselves stay on the sides they name).
#[test]
fn cell_float_outer_edges_include_asymmetric_and_mirrored_margins() {
    for rtl in [false, true] {
        for (offset, at_left) in [(-100.0, true), (300.0, false)] {
            let mut d = Document::from_text("Body");
            let mut t = Table::new(1, 2, 468.0);
            t.props.bidi_visual = rtl;
            t.props.cell_margins = Some([0.0, 12.0, 0.0, 3.0]);
            let mut p = Paragraph::default();
            p.insert_object(0, picture("logo", 40.0, 20.0, offset, 2.0, Wrap::BehindText, 9.0), &Default::default()).unwrap();
            t.rows[0].cells[1].blocks = vec![wordcraft_doc::para_block(p)];
            d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
            let layout = lay(&d);
            let items = &layout.pages[0].items;
            let cell = items.iter().find_map(|p| if let Placed::Cell { rect, cell: 1, .. } = p { Some(*rect) } else { None }).unwrap();
            let picture = items.iter().find_map(|p| if let Placed::Image { rect, .. } = p { Some(*rect) } else { None }).unwrap();
            let edge = if at_left { picture.x - cell.x } else { picture.right() - cell.right() };
            assert!(edge.abs() < 0.5, "rtl {rtl}, offset {offset}: picture {picture:?}, cell {cell:?}");
        }
    }
}

/// Measured in Word for Windows: where a page ends between two rows, the table closes with its own bottom border and
/// opens on the next page with its top one, whatever runs between its rows; a cell's own border, even none, stays.
#[test]
fn a_table_broken_by_a_page_closes_and_opens_with_its_own_borders() {
    use wordcraft_doc::props::{Border, BorderStyle, Borders};
    let line = |r, g, b| Border { color: Some(wordcraft_doc::Rgb(r, g, b)), width: 1.5, style: BorderStyle::Single, ..Default::default() };
    let (top, bottom, between, own) = (line(255, 0, 0), line(0, 0, 255), line(0, 192, 0), line(255, 144, 0));
    let none = Border { style: BorderStyle::None, ..Default::default() };
    // The own bottom border of the last row on page 1, then the colours Word closes page 1 and opens page 2 with.
    for (inside, cell, closes, opens) in [
        (None, None, Some(bottom), Some(top)),
        (Some(between), None, Some(bottom), Some(top)),
        (None, Some(own), Some(own), Some(top)),
        (None, Some(none), None, Some(top)),
    ] {
        let mut d = Document::from_text("");
        let mut t = Table::new(3, 1, 200.0);
        t.props.borders = Some(Borders { top: Some(top), bottom: Some(bottom), between: inside, ..Default::default() });
        for row in &mut t.rows {
            row.props.height = Some(300.0);
            row.props.cant_split = true;
        }
        t.rows[1].cells[0].props.borders = cell.map(|b| Borders { bottom: Some(b), ..Default::default() });
        d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
        let layout = lay(&d);
        let edges = |page: usize| {
            let mut rules: Vec<(f32, Border)> = layout.pages[page]
                .items
                .iter()
                .filter_map(|p| if let Placed::Rule { y0, y1, border, .. } = p { ((y0 - y1).abs() < 0.01).then_some((*y0, *border)) } else { None })
                .collect();
            rules.sort_by(|a, b| a.0.total_cmp(&b.0));
            rules
        };
        let (first, second) = (edges(0), edges(1));
        let page_end = first.first().unwrap().0 + 590.0;
        assert_eq!(
            first.iter().rev().find(|r| r.0 > page_end).map(|r| r.1.color),
            closes.map(|b| b.color),
            "page 1 ends, inside {inside:?}, own {cell:?}"
        );
        assert_eq!(second.first().map(|r| r.1.color), opens.map(|b| b.color), "page 2 starts, inside {inside:?}, own {cell:?}");
        assert_eq!(second.last().map(|r| r.1.color), Some(bottom.color), "the table ends with its bottom border");
    }
}

/// Measured in Word for Windows: the part of a split row left on a page closes under its last line, not at the page's
/// end, and a row with a minimum height keeps at least that on every page it runs over.
#[test]
fn a_split_row_closes_under_its_last_line() {
    use wordcraft_doc::props::{Border, BorderStyle, Borders, LineSpacing};
    let line = Border { width: 1.5, style: BorderStyle::Single, ..Default::default() };
    // The heights of the row's parts for a minimum height, with forty 22 pt lines on a 648 pt page.
    let parts = |least: Option<f32>| -> Vec<f32> {
        let mut d = Document::from_text("");
        let mut t = Table::new(1, 1, 300.0);
        t.props.borders = Some(Borders { top: Some(line), bottom: Some(line), ..Default::default() });
        t.rows[0].props.height = least;
        t.rows[0].cells[0].blocks = (0..40)
            .map(|_| {
                let mut p = Paragraph::with_text("Line", Default::default());
                p.props.space_after = Some(0.0);
                p.props.line_spacing = Some(LineSpacing::Exactly(22.0));
                wordcraft_doc::para_block(p)
            })
            .collect();
        d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
        lay(&d).pages.iter().flat_map(|p| &p.items).filter_map(|p| if let Placed::Cell { rect, .. } = p { Some(rect.h) } else { None }).collect()
    };
    let near =
        |got: Vec<f32>, want: [f32; 2]| assert!(got.len() == 2 && got.iter().zip(want).all(|(g, w)| (g - w).abs() < 3.1), "{got:?}, want {want:?}");
    // Twenty-nine lines fit on the first page, eleven go on.
    near(parts(None), [29.0 * 22.0, 11.0 * 22.0]);
    near(parts(Some(100.0)), [29.0 * 22.0, 11.0 * 22.0]);
    near(parts(Some(400.0)), [29.0 * 22.0, 400.0]);
    near(parts(Some(900.0)), [648.0, 648.0]);
}

/// The horizontal rules on `page`, top down: their `y` and border.
fn page_rules(layout: &DocLayout, page: usize) -> Vec<(f32, Border)> {
    let mut rules: Vec<(f32, Border)> = layout.pages[page]
        .items
        .iter()
        .filter_map(|p| if let Placed::Rule { y0, y1, border, .. } = p { ((y0 - y1).abs() < 0.01).then_some((*y0, *border)) } else { None })
        .collect();
    rules.sort_by(|a, b| a.0.total_cmp(&b.0));
    rules
}

fn coloured(r: u8, g: u8, b: u8, width: f32) -> Border {
    Border { color: Some(wordcraft_doc::Rgb(r, g, b)), width, style: wordcraft_doc::props::BorderStyle::Single, ..Default::default() }
}

/// A table without a style of `rows` 300 pt rows of `cols` cells that can't split, so each page holds two.
fn tall_rows(rows: usize, cols: usize) -> Table {
    let mut t = Table::new(rows, cols, 400.0);
    t.props.style = None;
    for row in &mut t.rows {
        row.props.height = Some(300.0);
        row.props.cant_split = true;
    }
    t
}

#[test]
fn a_row_opening_a_page_keeps_its_cells_own_top_border_and_background_at_its_top() {
    // A thick table top border opens page 2 and makes the row taller there. The cell with a top border of its own
    // keeps it at the row's top, beside the table's, and a cell's stretched background picture still covers it.
    use wordcraft_doc::props::{Borders, CellPicture, PictureRepeat};
    let (top, own) = (coloured(255, 0, 0, 6.0), coloured(128, 0, 128, 1.5));
    let mut d = Document::from_text("");
    let media = d.add_media(vec![0u8; 8], "png");
    let mut t = tall_rows(3, 2);
    t.props.borders = Some(Borders { top: Some(top), ..Default::default() });
    t.rows[2].cells[1].props.borders = Some(Borders { top: Some(own), ..Default::default() });
    t.rows[2].cells[0].props.picture = Some(Box::new(CellPicture { media, size: [30.0, 6.0], repeat: PictureRepeat::Stretch, align: [0.0; 2] }));
    d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
    let layout = lay(&d);
    let rules = page_rules(&layout, 1);
    let at = |b: Border| rules.iter().find(|r| r.1.color == b.color).map(|r| r.0);
    assert_eq!(at(top), Some(rules[0].0), "{rules:?}");
    assert_eq!(at(own), Some(rules[0].0), "the cell's own border stays at the top: {rules:?}");
    let cells: Vec<Rect> =
        layout.pages[1].items.iter().filter_map(|it| if let Placed::Cell { rect, .. } = it { Some(*rect) } else { None }).collect();
    let (clip, image) = layout.pages[1]
        .items
        .iter()
        .find_map(|it| match it {
            Placed::Clip { rect, items, .. } => {
                items.iter().find_map(|i| if let Placed::Image { rect: r, .. } = i { Some((*rect, *r)) } else { None })
            }
            _ => None,
        })
        .expect("the background picture");
    assert!(cells.iter().any(|c| (c.y - clip.y).abs() < 0.01 && (c.h - clip.h).abs() < 0.01), "{clip:?} in {cells:?}");
    assert_eq!(image, clip, "a stretched picture covers its cell");
}

#[test]
fn a_merge_running_onto_a_page_is_shaded_down_the_whole_taller_row() {
    // The merge in the first column runs from row 1 onto page 2, where the table's thick top border makes row 2
    // taller: the merge's shading still reaches the row's bottom.
    use wordcraft_doc::props::{Borders, VMerge};
    let shade = wordcraft_doc::Rgb(200, 200, 255);
    let mut d = Document::from_text("");
    let mut t = tall_rows(3, 2);
    t.props.borders = Some(Borders { top: Some(coloured(255, 0, 0, 6.0)), ..Default::default() });
    t.rows[1].cells[0].props.vmerge = VMerge::Restart;
    t.rows[1].cells[0].props.shading = Some(shade);
    t.rows[2].cells[0].props.vmerge = VMerge::Continue;
    d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
    let layout = lay(&d);
    let page = &layout.pages[1].items;
    let fill =
        page.iter().find_map(|it| if let Placed::Fill { rect, color } = it { (*color == shade).then_some(*rect) } else { None }).expect("shading");
    let other = page
        .iter()
        .filter_map(|it| if let Placed::Cell { rect, covered: false, .. } = it { (rect.x > fill.x + 1.0).then_some(*rect) } else { None })
        .next()
        .expect("the second cell");
    assert!((fill.y - other.y).abs() < 0.01 && (fill.bottom() - other.bottom()).abs() < 0.01, "{fill:?} beside {other:?}");
}

#[test]
fn under_a_repeated_header_a_merge_running_on_keeps_the_border_between_rows() {
    use wordcraft_doc::props::{Borders, VMerge};
    let (top, between) = (coloured(255, 0, 0, 1.5), coloured(0, 192, 0, 1.5));
    let mut d = Document::from_text("");
    let mut t = tall_rows(4, 2);
    t.props.borders = Some(Borders { top: Some(top), between: Some(between), ..Default::default() });
    t.rows[0].props.header = true;
    t.rows[0].props.height = Some(50.0);
    t.rows[1].cells[0].props.vmerge = VMerge::Restart;
    t.rows[2].cells[0].props.vmerge = VMerge::Continue;
    t.rows[3].cells[0].props.vmerge = VMerge::Continue;
    d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
    let layout = lay(&d);
    let rules = page_rules(&layout, 1);
    let first = rules[0].0;
    let red: Vec<f32> = rules.iter().filter(|r| r.1.color == top.color).map(|r| r.0).collect();
    assert!(red.iter().all(|y| (y - first).abs() < 0.01), "only the repeated header opens with the table's top border: {rules:?}");
    // The merge's own border between rows, across the first column where the body starts under the header.
    let column = layout.pages[1]
        .items
        .iter()
        .find_map(|it| if let Placed::Cell { rect, covered: true, .. } = it { Some(*rect) } else { None })
        .expect("the merge running on");
    let spans = layout.pages[1].items.iter().any(|it| {
        matches!(it, Placed::Rule { x0, x1, y0, y1, border }
            if border.color == between.color && (y0 - y1).abs() < 0.01 && (y0 - column.y).abs() < 0.01
                && *x0 <= column.x + 0.01 && *x1 >= column.right() - 0.01)
    });
    assert!(spans, "the merge in {column:?} keeps the border between rows: {rules:?}");
}

#[test]
fn the_border_opening_a_page_counts_in_whether_the_rest_of_a_row_fits() {
    // A row split over three pages: on page 2 its rest opens with a 12 pt top border and must still end on the page.
    use wordcraft_doc::props::{Borders, LineSpacing};
    let mut d = Document::from_text("");
    let mut t = tall_rows(2, 1);
    t.props.borders = Some(Borders { top: Some(coloured(255, 0, 0, 12.0)), ..Default::default() });
    t.rows[1].props.cant_split = false;
    t.rows[1].props.height = None;
    t.rows[1].cells[0].blocks = (0..60)
        .map(|i| {
            let mut p = Paragraph::with_text(&format!("line {i}"), Default::default());
            p.props.line_spacing = Some(LineSpacing::Exactly(20.0));
            p.props.space_after = Some(0.0);
            wordcraft_doc::para_block(p)
        })
        .collect();
    d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
    let bottom = d.last_section.page_h - d.last_section.margin_bottom;
    let layout = lay(&d);
    assert!(layout.pages.len() >= 3);
    for (n, page) in layout.pages.iter().enumerate() {
        for it in &page.items {
            if let Placed::Cell { rect, .. } = it {
                assert!(rect.bottom() <= bottom + 0.01, "page {}: {rect:?} below {bottom}", n + 1);
            }
        }
    }
}

#[test]
fn a_nested_tables_border_on_the_cells_edge_stays_where_the_row_opens_a_page() {
    // No outer borders and no cell margins: the nested table's top border lies on its cell's top edge. Opening page
    // 2 with the outer table's (missing) top border leaves it there.
    use wordcraft_doc::props::Borders;
    let cyan = coloured(0, 255, 255, 1.0);
    let mut d = Document::from_text("");
    let mut t = tall_rows(3, 1);
    t.props.cell_margins = Some([0.0; 4]);
    let mut nested = Table::new(1, 1, 400.0);
    nested.props.style = None;
    nested.props.cell_margins = Some([0.0; 4]);
    nested.props.borders = Some(Borders { top: Some(cyan), ..Default::default() });
    t.rows[2].cells[0].blocks = vec![std::sync::Arc::new(Block::Table(nested)), wordcraft_doc::para_block(Paragraph::new())];
    d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
    let rules = page_rules(&lay(&d), 1);
    assert!(rules.iter().any(|r| r.1.color == cyan.color), "{rules:?}");
}

#[test]
fn a_split_row_of_an_exact_height_keeps_that_height_on_both_sides_of_the_cut() {
    // Word never splits such a row (measured: one taller than the page moves to the next and is cut off at its
    // end). Where `split_row` is asked to all the same, the part left fills the room to the cut and the rest runs on
    // to the row's end, as before parts closed under their text: neither shrinks to its line.
    use crate::table::{CellPart, MergeEdges, RowLayout, split_row};
    let d = Document::from_text("Line");
    let l = lay(&d);
    let Some(Placed::Lines { story, path, para, .. }) = l.pages[0].items.iter().find(|i| matches!(i, Placed::Lines { .. })).cloned() else {
        panic!("no line")
    };
    let line = |y: f32| Placed::Lines { story, path: path.clone(), para: para.clone(), l0: 0, l1: 1, x: 0.0, y, turn: TextDirection::Horizontal };
    let row = RowLayout {
        edge: 0.0,
        height: 300.0,
        items: vec![line(0.0), line(150.0)],
        bottom: 0.0,
        cells: vec![CellPart { top: 0.0, items: 0..2, content: 0..2, end: Some(170.0), align: None }],
        merge: MergeEdges { exact: true, ..Default::default() },
    };
    let (first, rest) = split_row(&row, 100.0).expect("splits");
    assert!((first.height - 100.0).abs() < 0.01, "{}", first.height);
    assert!((rest.height - 150.0).abs() < 0.01, "{}", rest.height);
}

/// A table of three rows whose middle one holds `blocks` and splits over pages 1 and 2, its paragraphs' lines
/// exactly 22 pt, with a 3 pt top and bottom border and a thin one between rows.
fn split_middle_row(blocks: Vec<std::sync::Arc<Block>>) -> (Document, DocLayout) {
    use wordcraft_doc::props::Borders;
    let mut d = Document::from_text("");
    let mut t = Table::new(3, 1, 400.0);
    t.props.style = None;
    t.props.borders = Some(Borders {
        top: Some(coloured(255, 0, 0, 3.0)),
        bottom: Some(coloured(0, 0, 255, 3.0)),
        between: Some(coloured(0, 160, 0, 0.75)),
        ..Default::default()
    });
    t.rows[0].cells[0].blocks = vec![wordcraft_doc::para_block(exact_line("row one"))];
    t.rows[1].cells[0].blocks = blocks;
    t.rows[2].cells[0].blocks = vec![wordcraft_doc::para_block(exact_line("row three"))];
    d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
    let l = lay(&d);
    (d, l)
}

fn exact_line(text: &str) -> Paragraph {
    let mut p = Paragraph::with_text(text, Default::default());
    p.props.line_spacing = Some(wordcraft_doc::props::LineSpacing::Exactly(22.0));
    p.props.space_after = Some(0.0);
    p.props.space_before = Some(0.0);
    p
}

/// The bottom of the lowest line on `page` above `y`.
fn lowest_line(l: &DocLayout, page: usize, y: f32) -> f32 {
    l.pages[page]
        .items
        .iter()
        .filter_map(|it| if let Placed::Lines { para, l0, l1, y, .. } = it { crate::item_bottom(*y, para, *l0, *l1) } else { None })
        .filter(|bottom| *bottom <= y)
        .fold(f32::MIN, f32::max)
}

#[test]
fn the_border_closing_a_split_row_lies_below_its_last_line_as_at_the_tables_end() {
    // Measured in Word for Windows: where the row splits, the table's 3 pt bottom border starts at the bottom of the
    // last line left on the page, as it does under the last line of the table.
    let (_, l) = split_middle_row((0..45).map(|i| wordcraft_doc::para_block(exact_line(&format!("line {i}")))).collect());
    let blue = |page: usize| page_rules(&l, page).iter().rev().find(|r| r.1.color == Some(wordcraft_doc::Rgb(0, 0, 255))).map(|r| r.0).unwrap();
    let (cut, end) = (blue(0) - lowest_line(&l, 0, blue(0)), blue(1) - lowest_line(&l, 1, blue(1)));
    assert!((cut - end).abs() < 0.01, "below the line at the cut {cut}, at the table's end {end}");
}

#[test]
fn a_nested_table_moving_on_whole_leaves_the_part_closed_under_the_last_line() {
    // Measured in Word for Windows: twenty lines, then a nested table whose row can't split and doesn't fit under
    // them. The part on page 1 closes under the twentieth line, not at the page's end.
    use wordcraft_doc::props::HeightRule;
    let mut nested = Table::new(1, 1, 200.0);
    nested.rows[0].props.cant_split = true;
    nested.rows[0].props.height = Some(400.0);
    nested.rows[0].props.height_rule = HeightRule::AtLeast;
    let mut blocks: Vec<_> = (0..20).map(|i| wordcraft_doc::para_block(exact_line(&format!("line {i}")))).collect();
    blocks.push(std::sync::Arc::new(Block::Table(nested)));
    blocks.push(wordcraft_doc::para_block(exact_line("after")));
    let (_, l) = split_middle_row(blocks);
    let blue = page_rules(&l, 0).iter().rev().find(|r| r.1.color == Some(wordcraft_doc::Rgb(0, 0, 255))).map(|r| r.0).unwrap();
    let line = lowest_line(&l, 0, blue);
    assert!(blue - line < 3.5, "the part closes at {blue}, its last line ends at {line}");
}

#[test]
fn a_picture_left_on_the_page_stays_inside_the_part_of_the_row() {
    // A picture the text wraps around stays above the cut beside a line that stays, while the next paragraph moves
    // on: the part left on the page holds the picture, which ends far below the line.
    use crate::table::{CellPart, RowLayout, split_row};
    let d = Document::from_text("Line");
    let l = lay(&d);
    let Some(Placed::Lines { story, path, para, .. }) = l.pages[0].items.iter().find(|i| matches!(i, Placed::Lines { .. })).cloned() else {
        panic!("no line")
    };
    let line = |y: f32| Placed::Lines { story, path: path.clone(), para: para.clone(), l0: 0, l1: 1, x: 0.0, y, turn: TextDirection::Horizontal };
    let rect = Rect::new(200.0, 0.0, 100.0, 120.0);
    let object = |wrap| Placed::Object {
        rect,
        spin: Default::default(),
        story: StoryRef::Body,
        path: Path::top(0),
        off: 0,
        text_box: None,
        wrap,
        origin: wordcraft_geom::Point::new(0.0, 0.0),
        group_boxes: Vec::new(),
    };
    let part = |wrap| {
        let row = RowLayout {
            edge: 0.0,
            height: 300.0,
            items: vec![line(0.0), object(wrap), line(150.0)],
            bottom: 0.0,
            cells: vec![CellPart { top: 0.0, items: 0..3, content: 0..3, end: Some(170.0), align: None }],
            merge: Default::default(),
        };
        split_row(&row, 140.0).expect("splits").0.height
    };
    assert!(part(Wrap::Square) >= rect.bottom() - 0.01, "{}", part(Wrap::Square));
    // One behind the text doesn't hold the part open, as it doesn't the cell.
    assert!(part(Wrap::BehindText) < rect.bottom() - 1.0, "{}", part(Wrap::BehindText));
}

#[test]
fn a_row_ends_a_page_only_where_the_border_closing_the_table_fits_below_it() {
    // Measured in Word for Windows: rows of 300, 339 to 347 and 100 pt that can't split, a 6 pt bottom border and
    // thin borders between rows, on a 648 pt page. The second row stays on page 1 while its bottom and the 6 pt
    // border fit there (339, 341 pt), and moves to page 2 when only its bottom and the thin border do (343 pt on).
    use wordcraft_doc::props::Borders;
    for (second, page) in [(339.0, 0), (343.0, 1), (345.0, 1)] {
        let mut d = Document::from_text("");
        let mut t = tall_rows(3, 1);
        t.props.cell_margins = Some([0.0; 4]);
        let thin = coloured(0, 160, 0, 0.5);
        t.props.borders = Some(Borders { top: Some(thin), bottom: Some(coloured(0, 0, 255, 6.0)), between: Some(thin), ..Default::default() });
        t.rows[1].props.height = Some(second);
        t.rows[2].props.height = Some(100.0);
        d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
        let l = lay(&d);
        let on = l.pages.iter().position(|p| p.items.iter().any(|it| matches!(it, Placed::Cell { row: 1, covered: false, .. })));
        assert_eq!(on, Some(page), "a {second} pt second row");
    }
}

#[test]
fn a_cell_opened_at_a_page_top_ends_its_items_with_its_area_and_moves_a_nested_table_whole() {
    // The table's top border added to a cell goes before the cell's area, which the cell's items end with
    // (`merged_content_span` reads them so). A nested table's shading at the cell's top moves down with the text;
    // the cell's own shading still starts at the row's top.
    use crate::table::{CellPart, MergeEdges, PageEdge, RowLayout, at_page_top};
    let colour = |c| wordcraft_doc::Rgb(c, c, c);
    let row = RowLayout {
        edge: 0.0,
        height: 100.0,
        items: vec![
            Placed::Fill { rect: Rect::new(0.0, 0.0, 200.0, 100.0), color: colour(200) },
            Placed::Fill { rect: Rect::new(0.0, 0.0, 200.0, 40.0), color: colour(100) },
            Placed::Cell {
                rect: Rect::new(0.0, 0.0, 200.0, 100.0),
                covered: false,
                table: Path::top(0),
                row: 0,
                cell: 0,
                story: StoryRef::Body,
                clip: false,
            },
        ],
        bottom: 0.0,
        cells: vec![CellPart { top: 0.0, items: 0..3, content: 1..2, end: Some(40.0), align: None }],
        merge: MergeEdges { page: vec![PageEdge::opening(0.0, 200.0, Some(coloured(255, 0, 0, 6.0)))], ..Default::default() },
    };
    let opened = at_page_top(&row).expect("opens");
    let cell = &opened.cells[0];
    assert!(
        matches!(opened.items[cell.items.end - 1], Placed::Cell { .. }),
        "{:?}",
        opened.items.iter().map(std::mem::discriminant).collect::<Vec<_>>()
    );
    assert!(opened.items[cell.items.clone()].iter().any(|it| matches!(it, Placed::Rule { .. })), "the added border is the cell's");
    let fill =
        |c| opened.items.iter().find_map(|it| if let Placed::Fill { rect, color } = it { (*color == colour(c)).then_some(*rect) } else { None });
    assert_eq!(fill(200), Some(Rect::new(0.0, 0.0, 200.0, 106.0)), "the cell's own shading");
    assert_eq!(fill(100), Some(Rect::new(0.0, 6.0, 200.0, 40.0)), "the nested table's");
}

#[test]
fn a_cells_picture_shown_once_or_tiled_is_laid_out_again_where_the_row_grows() {
    // A thick table top border opens page 2 and makes the row taller. A picture shown once stays one picture at its
    // size; tiles cover the taller cell, or (more than are drawn) one picture stretched over it.
    use wordcraft_doc::props::{Borders, CellPicture, PictureRepeat};
    let clip = |repeat, size: [f32; 2]| {
        let mut d = Document::from_text("");
        let media = d.add_media(vec![0u8; 8], "png");
        let mut t = tall_rows(3, 1);
        t.props.borders = Some(Borders { top: Some(coloured(255, 0, 0, 6.0)), ..Default::default() });
        t.rows[2].cells[0].props.picture = Some(Box::new(CellPicture { media, size, repeat, align: [0.0; 2] }));
        d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
        lay(&d).pages[1]
            .items
            .iter()
            .find_map(|it| match it {
                Placed::Clip { rect, items, .. } => Some((
                    *rect,
                    items.iter().filter_map(|i| if let Placed::Image { rect, .. } = i { Some(*rect) } else { None }).collect::<Vec<_>>(),
                )),
                _ => None,
            })
            .expect("the picture")
    };
    let (_, once) = clip(PictureRepeat::None, [30.0, 20.0]);
    assert_eq!(once.len(), 1, "{once:?}");
    assert!((once[0].w - 30.0).abs() < 0.01 && (once[0].h - 20.0).abs() < 0.01, "{once:?}");
    // Tiles 20 pt wide, about as many as are drawn at most.
    for tenth in 140..=160 {
        let (cell, tiles) = clip(PictureRepeat::Tile, [20.0, tenth as f32 / 10.0]);
        assert!(tiles.len() <= 400, "{} tiles", tiles.len());
        let low = tiles.iter().map(|r| r.bottom()).fold(f32::MIN, f32::max);
        assert!(low >= cell.bottom() - 0.01, "tiles {tenth}: down to {low} in {cell:?}");
    }
}

#[test]
fn a_last_row_kept_to_the_page_ends_as_low_as_its_closing_border_still_paints_there() {
    // The table's last row: its room below holds its 5 pt bottom border, which needs no more (close). Its text ends
    // at 645 pt of 648; the border's
    // line can be at 645.5 pt, its stroke ending on the page, so the row is cut to the page there.
    use crate::table::{CellPart, MergeEdges, RowLayout, kept_to_page};
    let row = RowLayout {
        edge: 0.0,
        height: 700.0,
        items: Vec::new(),
        bottom: 5.0,
        cells: vec![CellPart { top: 0.0, items: 0..0, content: 0..0, end: Some(640.0), align: None }],
        merge: MergeEdges { least: 700.0, close: 0.0, reach: 2.5, ..Default::default() },
    };
    let kept = kept_to_page(&row, 648.0).expect("cut to the page");
    assert!((kept.height - 645.5).abs() < 0.01, "{}", kept.height);
}

#[test]
fn a_row_with_a_minimum_height_opening_a_page_is_still_cut_to_it() {
    // A last row of at least 900 pt with one line, on a page of 648 pt, opening page 2 with a 6 pt table top border
    // in place of none between rows: the row ends with page 2, not 6 pt below where the minimum alone would.
    use wordcraft_doc::props::{Borders, HeightRule};
    let mut d = Document::from_text("");
    let mut t = tall_rows(2, 1);
    t.props.borders = Some(Borders { top: Some(coloured(255, 0, 0, 6.0)), bottom: Some(coloured(0, 0, 255, 1.0)), ..Default::default() });
    t.rows[1].props.cant_split = false;
    t.rows[1].props.height = Some(900.0);
    t.rows[1].props.height_rule = HeightRule::AtLeast;
    d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
    let bottom = d.last_section.page_h - d.last_section.margin_bottom;
    let layout = lay(&d);
    for (n, page) in layout.pages.iter().enumerate() {
        for it in &page.items {
            if let Placed::Cell { rect, .. } = it {
                assert!(rect.bottom() <= bottom + 0.01, "page {}: {rect:?} below {bottom}", n + 1);
            }
        }
    }
}

#[test]
fn a_triple_border_closing_a_split_row_keeps_clear_of_its_last_line() {
    // A triple border paints well beyond its width; where it closes the part of a row left on a page, its upper line
    // still stays below the last line there.
    use wordcraft_doc::props::{BorderStyle, Borders};
    let triple = Border { color: Some(wordcraft_doc::Rgb(0, 0, 255)), width: 4.0, style: BorderStyle::Triple, ..Default::default() };
    let mut d = Document::from_text("");
    let mut t = Table::new(3, 1, 400.0);
    t.props.style = None;
    t.props.borders = Some(Borders { bottom: Some(triple), between: Some(coloured(0, 160, 0, 0.5)), ..Default::default() });
    t.rows[0].cells[0].blocks = vec![wordcraft_doc::para_block(exact_line("row one"))];
    t.rows[1].cells[0].blocks = (0..45).map(|i| wordcraft_doc::para_block(exact_line(&format!("line {i}")))).collect();
    t.rows[2].cells[0].blocks = vec![wordcraft_doc::para_block(exact_line("row three"))];
    d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
    let l = lay(&d);
    let blue = page_rules(&l, 0).iter().rev().find(|r| r.1.color == triple.color).map(|r| r.0).expect("the closing border");
    let reach = crate::table::border_axis_outset(&triple, 1.0);
    let gap = blue - lowest_line(&l, 0, blue);
    assert!(gap >= reach - 0.01, "the border's line is {gap} below the text, its upper line reaches {reach} above it");
}

#[test]
fn a_triple_border_closing_a_split_last_row_keeps_clear_of_its_last_line() {
    // As above with the table's last row split: its room below holds the border's width, and the part keeps the room
    // the border paints beyond that too.
    use wordcraft_doc::props::{BorderStyle, Borders};
    let triple = Border { color: Some(wordcraft_doc::Rgb(0, 0, 255)), width: 4.0, style: BorderStyle::Triple, ..Default::default() };
    let mut d = Document::from_text("");
    let mut t = Table::new(2, 1, 400.0);
    t.props.style = None;
    t.props.borders = Some(Borders { bottom: Some(triple), between: Some(coloured(0, 160, 0, 0.5)), ..Default::default() });
    t.rows[0].cells[0].blocks = vec![wordcraft_doc::para_block(exact_line("row one"))];
    t.rows[1].cells[0].blocks = (0..45).map(|i| wordcraft_doc::para_block(exact_line(&format!("line {i}")))).collect();
    d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
    let l = lay(&d);
    assert!(l.pages.len() >= 2);
    let blue = page_rules(&l, 0).iter().rev().find(|r| r.1.color == triple.color).map(|r| r.0).expect("the closing border");
    let reach = crate::table::border_axis_outset(&triple, 1.0);
    let gap = blue - lowest_line(&l, 0, blue);
    assert!(gap >= reach - 0.01, "the border's line is {gap} below the text, its upper line reaches {reach} above it");
}
#[test]
fn a_cell_aligned_in_a_row_opened_at_a_page_top_is_aligned_over_the_taller_row() {
    // Opening adds 6 pt above the text: the alignment's height grows with the row while its offset stays, so a split
    // of the opened row aligns the cell's part as before.
    use crate::table::{CellAlign, CellPart, MergeEdges, PageEdge, RowLayout, at_page_top};
    use wordcraft_doc::props::VAlign;
    let row = RowLayout {
        edge: 0.0,
        height: 100.0,
        items: vec![Placed::Cell {
            rect: Rect::new(0.0, 0.0, 200.0, 100.0),
            covered: false,
            table: Path::top(0),
            row: 0,
            cell: 0,
            story: StoryRef::Body,
            clip: false,
        }],
        bottom: 0.0,
        cells: vec![CellPart {
            top: 0.0,
            items: 0..1,
            content: 0..0,
            end: Some(70.0),
            align: Some(CellAlign { valign: VAlign::Center, dy: 30.0, height: 40.0 }),
        }],
        merge: MergeEdges { page: vec![PageEdge::opening(0.0, 200.0, Some(coloured(255, 0, 0, 6.0)))], ..Default::default() },
    };
    let opened = at_page_top(&row).expect("opens");
    let align = opened.cells[0].align.as_ref().expect("still aligned");
    assert!((align.height - 46.0).abs() < 0.01 && (align.dy - 30.0).abs() < 0.01, "height {} dy {}", align.height, align.dy);
}

#[test]
fn a_picture_shown_once_stays_one_where_the_row_opens_without_growing() {
    // The table's top border is no thicker than the room the row keeps: opening moves nothing, and the cell's picture,
    // shown once, stays one picture at its size.
    use wordcraft_doc::props::{Borders, CellPicture, PictureRepeat};
    let mut d = Document::from_text("");
    let media = d.add_media(vec![0u8; 8], "png");
    let mut t = tall_rows(3, 1);
    t.props.borders = Some(Borders { top: Some(coloured(255, 0, 0, 0.5)), ..Default::default() });
    t.rows[2].cells[0].props.picture = Some(Box::new(CellPicture { media, size: [30.0, 6.0], repeat: PictureRepeat::None, align: [0.0; 2] }));
    d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
    let images: Vec<Rect> = lay(&d).pages[1]
        .items
        .iter()
        .filter_map(|it| if let Placed::Clip { items, .. } = it { Some(items) } else { None })
        .flatten()
        .filter_map(|i| if let Placed::Image { rect, .. } = i { Some(*rect) } else { None })
        .collect();
    assert_eq!(images.len(), 1, "{images:?}");
}

#[test]
fn a_row_ends_a_page_only_where_the_border_closing_a_merge_running_on_fits_below_it() {
    // As without a merge (`a_row_ends_a_page_only_where_the_border_closing_the_table_fits_below_it`), with the second
    // row continuing a merge that runs on into the third: the 6 pt border closing the merge on page 1 needs its room.
    use wordcraft_doc::props::{Borders, VMerge};
    for (second, page) in [(339.0, 0), (345.0, 1)] {
        let mut d = Document::from_text("");
        let mut t = tall_rows(3, 1);
        t.props.cell_margins = Some([0.0; 4]);
        let thin = coloured(0, 160, 0, 0.5);
        t.props.borders = Some(Borders { top: Some(thin), bottom: Some(coloured(0, 0, 255, 6.0)), between: Some(thin), ..Default::default() });
        t.rows[1].props.height = Some(second);
        t.rows[2].props.height = Some(100.0);
        t.rows[0].cells[0].props.vmerge = VMerge::Restart;
        t.rows[1].cells[0].props.vmerge = VMerge::Continue;
        t.rows[2].cells[0].props.vmerge = VMerge::Continue;
        d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
        let l = lay(&d);
        let on = l.pages.iter().position(|p| p.items.iter().any(|it| matches!(it, Placed::Cell { row: 1, .. })));
        assert_eq!(on, Some(page), "a {second} pt second row");
    }
}

#[test]
fn the_border_opening_a_cell_at_a_page_top_stays_at_its_top_when_the_row_splits() {
    // A centred cell without a top border of its own opens the page with the table's. Split where its content doesn't
    // all fit, the cell runs from its top again: its content moves up, the border opening it stays at the row's top.
    use crate::table::{CellAlign, CellPart, MergeEdges, PageEdge, RowLayout, at_page_top, split_row};
    let mut d = Document::from_text("");
    let media = d.add_media(vec![0u8; 8], "png");
    let image = |y: f32, h: f32| Placed::Image {
        rect: Rect::new(10.0, y, 50.0, h),
        media: media.to_string(),
        crop: [0.0; 4],
        story: StoryRef::Body,
        path: Path::top(0),
        off: usize::MAX,
        spin: Default::default(),
        fx: Default::default(),
    };
    let row = RowLayout {
        edge: 0.0,
        height: 100.0,
        items: vec![
            image(30.0, 10.0),
            image(45.0, 25.0),
            Placed::Cell {
                rect: Rect::new(0.0, 0.0, 200.0, 100.0),
                covered: false,
                table: Path::top(0),
                row: 0,
                cell: 0,
                story: StoryRef::Body,
                clip: false,
            },
        ],
        bottom: 0.0,
        cells: vec![CellPart {
            top: 0.0,
            items: 0..3,
            content: 0..2,
            end: Some(70.0),
            align: Some(CellAlign { valign: VAlign::Center, dy: 30.0, height: 40.0 }),
        }],
        merge: MergeEdges { page: vec![PageEdge::opening(0.0, 200.0, Some(coloured(255, 0, 0, 6.0)))], ..Default::default() },
    };
    let opened = at_page_top(&row).expect("opens");
    let cell = &opened.cells[0];
    assert!(!opened.items[cell.content.clone()].iter().any(|it| matches!(it, Placed::Rule { .. })), "the border isn't content");
    let (part, _) = split_row(&opened, 40.0).expect("splits");
    let rules: Vec<f32> = part.items.iter().filter_map(|it| if let Placed::Rule { y0, .. } = it { Some(*y0) } else { None }).collect();
    assert_eq!(rules, vec![0.0], "the opening border in the part left on the page");
}

/// The background picture's clip and images on page 2 of a table whose second row, of 50 lines, has a `repeat` picture
/// and goes on there, opened with a `top` border (0.5 pt between the rows).
fn split_picture(repeat: wordcraft_doc::props::PictureRepeat, top: f32) -> (Rect, Vec<Rect>) {
    use wordcraft_doc::props::{Borders, CellPicture, LineSpacing};
    let mut d = Document::from_text("");
    let media = d.add_media(vec![0u8; 8], "png");
    let mut t = Table::new(2, 1, 400.0);
    t.props.style = None;
    t.props.borders = Some(Borders { top: Some(coloured(255, 0, 0, top)), between: Some(coloured(0, 160, 0, 0.5)), ..Default::default() });
    t.rows[0].cells[0].blocks = vec![wordcraft_doc::para_block(Paragraph::with_text("row one", Default::default()))];
    t.rows[1].cells[0].props.picture = Some(Box::new(CellPicture { media, size: [30.0, 20.0], repeat, align: [0.0; 2] }));
    t.rows[1].cells[0].blocks = (0..50)
        .map(|i| {
            let mut p = Paragraph::with_text(&format!("line {i}"), Default::default());
            p.props.line_spacing = Some(LineSpacing::Exactly(20.0));
            p.props.space_after = Some(0.0);
            wordcraft_doc::para_block(p)
        })
        .collect();
    d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
    let l = lay(&d);
    assert!(l.pages.len() >= 2);
    l.pages[1]
        .items
        .iter()
        .find_map(|it| match it {
            Placed::Clip { rect, items, .. } => {
                Some((*rect, items.iter().filter_map(|i| if let Placed::Image { rect, .. } = i { Some(*rect) } else { None }).collect()))
            }
            _ => None,
        })
        .expect("the picture's clip")
}

#[test]
fn a_cells_picture_split_over_pages_is_laid_out_in_its_part_where_the_row_opens_a_page() {
    // The row splits from page 1 to page 2, which it opens with the table's top border: 0.5 pt adds nothing to the
    // row (the border between rows is as wide), 6 pt makes it taller. As LibreOffice Writer 26.8 draws a cell split
    // over pages, the part on page 2 has the whole background on its own: a stretched picture is stretched over the
    // part, and a picture shown once at the cell's top is shown again at the part's top. Neither gains copies.
    use wordcraft_doc::props::PictureRepeat;
    for top in [0.5, 6.0] {
        let (clip, images) = split_picture(PictureRepeat::Stretch, top);
        assert_eq!(images.len(), 1, "{top} pt: {images:?}");
        let image = images[0];
        assert!(
            (image.y - clip.y).abs() < 0.01 && (image.h - clip.h).abs() < 0.01,
            "{top} pt: the whole picture over the part: {image:?} in {clip:?}"
        );
        let (clip, images) = split_picture(PictureRepeat::None, top);
        assert_eq!(images.len(), 1, "{top} pt: {images:?}");
        let image = images[0];
        assert!(
            (image.y - clip.y).abs() < 0.01 && (image.w - 30.0).abs() < 0.01 && (image.h - 20.0).abs() < 0.01,
            "{top} pt: shown again at the part's top: {image:?} in {clip:?}"
        );
    }
}

#[test]
fn a_split_cells_picture_is_laid_out_in_the_part_left_on_the_page() {
    // A cell with margins and borders splits over two pages; the part left on page 1 ends below its last line, above
    // the page's bottom. As LibreOffice Writer 26.8 draws the part of a cell on a page, its background is laid out in
    // the part: a stretched picture over all of it, a picture shown once at its bottom right at the part's bottom right.
    use wordcraft_doc::props::{Border, Borders, CellPicture, PictureRepeat};
    for (repeat, size, align) in [(PictureRepeat::Stretch, [30.0, 6.0], [0.0, 0.0]), (PictureRepeat::None, [30.0, 20.0], [1.0, 1.0])] {
        let mut d = Document::from_text("");
        let media = d.add_media(vec![0u8; 8], "png");
        let mut t = Table::new(1, 1, 200.0);
        t.props.style = None;
        let cell = &mut t.rows[0].cells[0];
        cell.props.margins = Some([12.0, 5.0, 12.0, 5.0]);
        let edge = Some(Border::single(3.0));
        cell.props.borders = Some(Borders { top: edge, bottom: edge, left: edge, right: edge, ..Default::default() });
        cell.props.picture = Some(Box::new(CellPicture { media, size, repeat, align }));
        cell.blocks = (0..35).map(|i| wordcraft_doc::para_block(Paragraph::with_text(&format!("Line {i}"), Default::default()))).collect();
        d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
        let l = lay(&d);
        assert!(l.pages.len() >= 2, "the row splits");
        let (clip, images) = l.pages[0]
            .items
            .iter()
            .find_map(|it| match it {
                Placed::Clip { rect, items, .. } => Some((
                    *rect,
                    items.iter().filter_map(|i| if let Placed::Image { rect, .. } = i { Some(*rect) } else { None }).collect::<Vec<_>>(),
                )),
                _ => None,
            })
            .expect("the picture");
        assert_eq!(images.len(), 1, "{repeat:?}: {images:?}");
        let image = images[0];
        let (x, y) = (clip.x + (clip.w - size[0]) * align[0], clip.y + (clip.h - size[1]) * align[1]);
        let (w, h) = if repeat == PictureRepeat::Stretch { (clip.w, clip.h) } else { (size[0], size[1]) };
        assert!(
            (image.x - x).abs() < 0.01 && (image.y - y).abs() < 0.01 && (image.w - w).abs() < 0.01 && (image.h - h).abs() < 0.01,
            "{repeat:?}: {image:?} in {clip:?}"
        );
    }
}

#[test]
fn the_border_closing_a_split_last_row_paints_on_the_page() {
    // A table's only row, with an 18 pt top margin, no bottom one, 22 pt lines and a 4 pt triple bottom border, splits
    // over two pages. The border closing the part on page 1 is centred on the part's bottom and paints 8.4 pt below
    // it: the lines the part keeps leave room for that on the page as well as above it.
    use crate::table::border_outset;
    use wordcraft_doc::props::{Border, BorderStyle, Borders, LineSpacing};
    let mut d = Document::from_text("");
    let mut t = Table::new(1, 1, 300.0);
    t.props.style = None;
    let triple = Border { style: BorderStyle::Triple, width: 4.0, color: None, space: 0.0 };
    t.props.borders = Some(Borders { bottom: Some(triple), ..Default::default() });
    let cell = &mut t.rows[0].cells[0];
    cell.props.margins = Some([18.0, 5.0, 0.0, 5.0]);
    cell.blocks = (0..40)
        .map(|i| {
            let mut p = Paragraph::with_text(&format!("line {i}"), Default::default());
            p.props.line_spacing = Some(LineSpacing::Exactly(22.0));
            p.props.space_before = Some(0.0);
            p.props.space_after = Some(0.0);
            wordcraft_doc::para_block(p)
        })
        .collect();
    d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
    let l = lay(&d);
    assert!(l.pages.len() >= 2, "the row splits");
    let bottom = l.pages[0].h - d.last_section.margin_bottom;
    let (line, lowest) = l.pages[0]
        .items
        .iter()
        .filter_map(|it| match it {
            Placed::Rule { y0, y1, border, .. } if (y0 - y1).abs() < 0.01 && border.style == BorderStyle::Triple => {
                Some((*y0, *y0 + border_outset(Some(*border))))
            }
            _ => None,
        })
        .fold((f32::MIN, f32::MIN), |a, b| if b.1 > a.1 { b } else { a });
    assert!(lowest > f32::MIN, "the closing border");
    assert!(lowest <= bottom + 0.01, "the closing border at {line} paints down to {lowest}, past the page's text area at {bottom}");
    let text = l.pages[0].items.iter().filter_map(|it| if let Placed::Lines { y, .. } = it { Some(*y) } else { None }).fold(f32::MIN, f32::max);
    assert!(text < line, "the text stays above the border");
}

/// The pictures in each clip of `items` whose images show `media`: the clip's area and its images' areas.
fn clips_showing(items: &[Placed], media: &str) -> Vec<(Rect, Vec<Rect>)> {
    items
        .iter()
        .filter_map(|it| match it {
            Placed::Clip { rect, items, .. } => {
                let images: Vec<Rect> = items
                    .iter()
                    .filter_map(|i| if let Placed::Image { rect, media: m, .. } = i { (m.as_str() == media).then_some(*rect) } else { None })
                    .collect();
                (!images.is_empty()).then_some((*rect, images))
            }
            _ => None,
        })
        .collect()
}

/// A zero-margin cell 200 pt wide and `height` pt tall as a row: background picture A (stretched), `count` 20 pt lines
/// and, in front of them, a drawing canvas 200 pt wide at `canvas` (its top and height) holding picture B, so the
/// canvas's clip has the cell's x and width. With the media of A and B.
fn canvas_row(height: f32, count: usize, (top, canvas): (f32, f32)) -> (crate::table::RowLayout, String, String) {
    use crate::table::{CellBackground, CellPart, MergeEdges, RowLayout};
    use wordcraft_doc::props::{CellPicture, LineSpacing, PictureRepeat};
    let mut d = Document::from_text("");
    let a = d.add_media(vec![1u8; 8], "png").to_string();
    let b = d.add_media(vec![2u8; 8], "png").to_string();
    // The lines, laid out on a page tall enough for all of them.
    let mut text = Document::from_text("");
    text.last_section.page_h = 3000.0;
    text.body = (0..count)
        .map(|i| {
            let mut p = Paragraph::with_text(&format!("line {i}"), Default::default());
            p.props.line_spacing = Some(LineSpacing::Exactly(20.0));
            p.props.space_before = Some(0.0);
            p.props.space_after = Some(0.0);
            wordcraft_doc::para_block(p)
        })
        .collect();
    let laid = lay(&text);
    let lines: Vec<Placed> = laid.pages[0].items.iter().filter(|it| matches!(it, Placed::Lines { .. })).cloned().collect();
    assert_eq!(lines.len(), count, "the lines on one page");
    let first = lines.iter().find_map(|it| if let Placed::Lines { y, .. } = it { Some(*y) } else { None }).expect("lines");
    let image = |media: &str, rect: Rect| Placed::Image {
        rect,
        media: media.to_string(),
        crop: [0.0; 4],
        story: StoryRef::Body,
        path: Path::top(0),
        off: usize::MAX,
        spin: Default::default(),
        fx: Default::default(),
    };
    let area = Rect::new(0.0, 0.0, 200.0, height);
    let mut items = vec![Placed::Clip { rect: area, spin: Default::default(), items: vec![image(&a, area)] }];
    items.extend(lines.into_iter().map(|mut it| {
        it.translate(0.0, -first);
        it
    }));
    let at = Rect::new(0.0, top, 200.0, canvas);
    items.push(Placed::Clip { rect: at, spin: Default::default(), items: vec![image(&b, at)] });
    let content = 1..items.len();
    items.push(Placed::Cell { rect: area, covered: false, table: Path::top(0), row: 0, cell: 0, story: StoryRef::Body, clip: false });
    let picture = CellPicture { media: a.clone(), size: [30.0, 20.0], repeat: PictureRepeat::Stretch, align: [0.0; 2] };
    let row = RowLayout {
        edge: 0.0,
        height,
        bottom: 0.0,
        cells: vec![CellPart { top: 0.0, items: 0..items.len(), content, end: Some(count as f32 * 20.0), align: None }],
        items,
        merge: MergeEdges { pictures: vec![CellBackground::new(0.0, 200.0, picture)], ..Default::default() },
    };
    (row, a, b)
}

#[test]
fn a_canvas_over_a_cells_width_keeps_its_picture_where_the_row_is_cut_short() {
    // Where the part of the row left on a page ends above the canvas's bottom, only the cell's background is laid out
    // again: the canvas keeps its area and picture B.
    use crate::table::{kept_to_page, split_row};
    // Split at 648 pt: the part keeps 32 lines and ends under the last, at 640 pt; the 648 pt canvas stays with it.
    let (row, a, b) = canvas_row(1000.0, 50, (0.0, 648.0));
    let (part, _) = split_row(&row, 648.0).expect("splits");
    assert!((part.height - 640.0).abs() < 0.01, "{}", part.height);
    assert_eq!(clips_showing(&part.items, &b), vec![(Rect::new(0.0, 0.0, 200.0, 648.0), vec![Rect::new(0.0, 0.0, 200.0, 648.0)])], "the canvas");
    let area = Rect::new(0.0, 0.0, 200.0, 640.0);
    assert_eq!(clips_showing(&part.items, &a), vec![(area, vec![area])], "the cell's background, laid out in the part");
    // A row of at least 700 pt with 30 lines, cut to a 648 pt page: the canvas runs to the row's bottom.
    let (mut least, a, b) = canvas_row(700.0, 30, (0.0, 700.0));
    least.merge.least = 700.0;
    let kept = kept_to_page(&least, 648.0).expect("cut to the page");
    let canvas = Rect::new(0.0, 0.0, 200.0, 700.0);
    assert_eq!(clips_showing(&kept.items, &b), vec![(canvas, vec![canvas])], "the canvas");
    let area = Rect::new(0.0, 0.0, 200.0, 648.0);
    assert_eq!(clips_showing(&kept.items, &a), vec![(area, vec![area])], "the cell's background, laid out in the part");
}

#[test]
fn a_canvas_over_a_cells_width_keeps_its_picture_in_a_row_split_over_three_pages() {
    // The row of 100 lines opens a page with a 6 pt table top border, which moves its content down 6 pt, and splits at
    // 648 pt there and again on the next two pages. The canvas, 642 pt tall, stays in the first part and ends at the
    // cut. Each part has the cell's background stretched over it alone; the canvas keeps its picture B.
    use crate::table::{PageEdge, at_page_top, split_row};
    let (mut row, a, b) = canvas_row(2000.0, 100, (0.0, 642.0));
    row.merge.page = vec![PageEdge::opening(0.0, 200.0, Some(coloured(255, 0, 0, 6.0)))];
    let opened = at_page_top(&row).expect("opens");
    let (part, rest) = split_row(&opened, 648.0).expect("splits");
    // The part ends under its 32nd line, at 646 pt.
    assert!(part.height < 648.0 - 0.01, "{}", part.height);
    let canvas = Rect::new(0.0, 6.0, 200.0, 642.0);
    assert_eq!(clips_showing(&part.items, &b), vec![(canvas, vec![canvas])], "the canvas");
    let area = Rect::new(0.0, 0.0, 200.0, part.height);
    assert_eq!(clips_showing(&part.items, &a), vec![(area, vec![area])], "the cell's background, laid out in the part");
    let (second, third) = split_row(&rest, 648.0).expect("the rest splits again");
    for (n, p) in [(2, &second), (3, &third)] {
        assert!(clips_showing(&p.items, &b).is_empty(), "part {n}: the canvas stayed on the first page");
        let clips = clips_showing(&p.items, &a);
        assert_eq!(clips.len(), 1, "part {n}: {clips:?}");
        let (clip, images) = &clips[0];
        assert!((clip.y).abs() < 0.01 && (clip.h - p.height).abs() < 0.01, "part {n}: {clip:?} over {}", p.height);
        assert_eq!(images, &vec![*clip], "part {n}: stretched over the part alone");
    }
}

/// The background picture's clip and images on each page after the first of a table whose second row, of 100 lines
/// (2000 pt), has a `repeat` picture of `size` and `align` and runs over three pages or more, opening each with a 6 pt
/// top border.
fn long_row_pictures(repeat: wordcraft_doc::props::PictureRepeat, size: [f32; 2], align: [f32; 2]) -> Vec<(Rect, Vec<Rect>)> {
    use wordcraft_doc::props::{Borders, CellPicture, LineSpacing};
    let mut d = Document::from_text("");
    let media = d.add_media(vec![0u8; 8], "png");
    let mut t = Table::new(2, 1, 400.0);
    t.props.style = None;
    t.props.borders = Some(Borders { top: Some(coloured(255, 0, 0, 6.0)), between: Some(coloured(0, 160, 0, 0.5)), ..Default::default() });
    t.rows[0].cells[0].blocks = vec![wordcraft_doc::para_block(Paragraph::with_text("row one", Default::default()))];
    t.rows[1].cells[0].props.picture = Some(Box::new(CellPicture { media, size, repeat, align }));
    t.rows[1].cells[0].blocks = (0..100)
        .map(|i| {
            let mut p = Paragraph::with_text(&format!("line {i}"), Default::default());
            p.props.line_spacing = Some(LineSpacing::Exactly(20.0));
            p.props.space_after = Some(0.0);
            wordcraft_doc::para_block(p)
        })
        .collect();
    d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
    let l = lay(&d);
    let parts: Vec<(Rect, Vec<Rect>)> = l
        .pages
        .iter()
        .skip(1)
        .filter_map(|page| {
            page.items.iter().find_map(|it| match it {
                Placed::Clip { rect, items, .. } => {
                    Some((*rect, items.iter().filter_map(|i| if let Placed::Image { rect, .. } = i { Some(*rect) } else { None }).collect()))
                }
                _ => None,
            })
        })
        .collect();
    assert!(parts.len() >= 2, "the row runs over three pages or more: {parts:?}");
    parts
}

#[test]
fn a_cells_picture_split_over_three_pages_is_laid_out_in_each_part() {
    // The rest of the row on page 2 is taller than the page and splits again. As LibreOffice Writer 26.8 draws a cell
    // split over pages, each part has the whole background on its own: laid out over that part, not over all of the
    // rest of the row and cut off at the page's end.
    use wordcraft_doc::props::PictureRepeat;
    let near = |a: f32, b: f32| (a - b).abs() < 0.01;
    for (n, (clip, images)) in long_row_pictures(PictureRepeat::Stretch, [30.0, 20.0], [0.0; 2]).into_iter().enumerate() {
        assert_eq!(images, vec![clip], "part {}: stretched over the part", n + 2);
    }
    for (n, (clip, images)) in long_row_pictures(PictureRepeat::None, [30.0, 20.0], [1.0, 1.0]).into_iter().enumerate() {
        assert_eq!(images.len(), 1, "part {}: one picture {images:?}", n + 2);
        let image = images[0];
        assert!(
            near(image.right(), clip.right()) && near(image.bottom(), clip.bottom()) && near(image.w, 30.0) && near(image.h, 20.0),
            "part {}: at the part's bottom right: {image:?} in {clip:?}",
            n + 2
        );
    }
    for (n, (clip, tiles)) in long_row_pictures(PictureRepeat::Tile, [30.0, 20.0], [0.0; 2]).into_iter().enumerate() {
        let top = tiles.iter().map(|r| r.y).fold(f32::MAX, f32::min);
        let low = tiles.iter().map(|r| r.bottom()).fold(f32::MIN, f32::max);
        assert!(near(top, clip.y) && low >= clip.bottom() - 0.01, "part {}: tiles from {top} to {low} in {clip:?}", n + 2);
        assert!(tiles.iter().all(|r| r.intersects(&clip)), "part {}: only the tiles in the part", n + 2);
    }
}

#[test]
fn a_canvas_over_a_cells_whole_area_keeps_its_picture_where_the_row_splits() {
    // A zero-margin cell 200 pt wide and 1000 pt tall with background picture A, laid out by part, 50 lines of 20 pt
    // and, in front of them, a drawing canvas over the cell's whole area holding picture B: the canvas's clip has the
    // same rectangle as the cell's background. The canvas is the cell's content, not its background: where the row
    // splits it isn't cut with the cell's area and keeps its picture.
    use crate::table::{CellBackground, CellPart, MergeEdges, RowLayout, split_row};
    use wordcraft_doc::props::{CellPicture, LineSpacing, PictureRepeat};
    let mut d = Document::from_text("");
    let a = d.add_media(vec![1u8; 8], "png");
    let b = d.add_media(vec![2u8; 8], "png");
    // The lines, laid out on a page tall enough for all of them.
    let mut text = Document::from_text("");
    text.last_section.page_h = 3000.0;
    text.body = (0..50)
        .map(|i| {
            let mut p = Paragraph::with_text(&format!("line {i}"), Default::default());
            p.props.line_spacing = Some(LineSpacing::Exactly(20.0));
            p.props.space_before = Some(0.0);
            p.props.space_after = Some(0.0);
            wordcraft_doc::para_block(p)
        })
        .collect();
    let laid = lay(&text);
    let lines: Vec<Placed> = laid.pages[0].items.iter().filter(|it| matches!(it, Placed::Lines { .. })).cloned().collect();
    let first = lines.iter().find_map(|it| if let Placed::Lines { y, .. } = it { Some(*y) } else { None }).expect("lines");
    let image = |media: &str, rect: Rect| Placed::Image {
        rect,
        media: media.to_string(),
        crop: [0.0; 4],
        story: StoryRef::Body,
        path: Path::top(0),
        off: usize::MAX,
        spin: Default::default(),
        fx: Default::default(),
    };
    let area = Rect::new(0.0, 0.0, 200.0, 1000.0);
    let mut items = vec![Placed::Clip { rect: area, spin: Default::default(), items: vec![image(&a, area)] }];
    items.extend(lines.iter().map(|it| {
        let mut it = it.clone();
        it.translate(0.0, -first);
        it
    }));
    items.push(Placed::Clip { rect: area, spin: Default::default(), items: vec![image(&b, area)] });
    let content = 1..items.len();
    items.push(Placed::Cell { rect: area, covered: false, table: Path::top(0), row: 0, cell: 0, story: StoryRef::Body, clip: false });
    let picture = CellPicture { media: a.clone(), size: [30.0, 20.0], repeat: PictureRepeat::Stretch, align: [0.0; 2] };
    let row = RowLayout {
        edge: 0.0,
        height: 1000.0,
        bottom: 0.0,
        cells: vec![CellPart { top: 0.0, items: 0..items.len(), content, end: Some(1000.0), align: None }],
        items,
        merge: MergeEdges { pictures: vec![CellBackground::new(0.0, 200.0, picture)], by_part: true, ..Default::default() },
    };
    // Each clip of `items` showing `media`: its area and its images' areas.
    let showing = |items: &[Placed], media: &str| -> Vec<(Rect, Vec<Rect>)> {
        items
            .iter()
            .filter_map(|it| match it {
                Placed::Clip { rect, items, .. } => {
                    let images: Vec<Rect> = items
                        .iter()
                        .filter_map(|i| if let Placed::Image { rect, media: m, .. } = i { (m.as_str() == media).then_some(*rect) } else { None })
                        .collect();
                    (!images.is_empty()).then_some((*rect, images))
                }
                _ => None,
            })
            .collect()
    };
    let (part, rest) = split_row(&row, 648.0).expect("splits");
    // The canvas runs below the cut: it moves on whole, with its picture.
    assert_eq!(showing(&part.items, &b), vec![], "the canvas doesn't stay cut off on the page");
    assert_eq!(showing(&rest.items, &b), vec![(area, vec![area])], "the canvas with its picture");
    // The cell's background is split with its area and laid out over the part.
    let kept = Rect::new(0.0, 0.0, 200.0, part.height);
    assert_eq!(showing(&part.items, &a), vec![(kept, vec![kept])], "the cell's background over the part");
}
