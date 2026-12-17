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
    assert!(rules.iter().any(|r| r.1.color == between.color && r.0 > first + 1.0), "{rules:?}");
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
