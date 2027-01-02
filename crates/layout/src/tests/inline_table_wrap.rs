//! Synthetic cover-page geometry for #10727. The pictures are layout markers with no image asset.
use super::lay;
use crate::{Arc, Block, DocLayout, Document, HfSlot, Path, Placed, Rect, StoryRef};
use wordcraft_doc::para::{Anchor, Float, InlineObject, LINE_BREAK, ShapeKind, Wrap, WrapText};
use wordcraft_doc::props::{Align, Border, BorderStyle, Borders, HeightRule, LineSpacing, Rgb, TableFloat, VMerge};
use wordcraft_doc::wrap::WrapPolygon;
use wordcraft_doc::{Paragraph, PartKind, Table, para_block};

const GAP: f32 = 6.0;
const EPS: f32 = 0.01;

fn text(value: &str) -> Paragraph {
    let mut p = Paragraph::with_text(value, Default::default());
    p.props.line_spacing = Some(LineSpacing::Exactly(14.0));
    p.props.space_before = Some(0.0);
    p.props.space_after = Some(0.0);
    p
}

fn cover(wrap: Wrap, side: WrapText, textbox: bool) -> Document {
    let mut d = Document::new();
    d.last_section.page_w = 612.0;
    d.last_section.page_h = 792.0;
    d.last_section.margin_left = 36.0;
    d.last_section.margin_right = 36.0;
    d.last_section.margin_top = 36.0;
    d.last_section.margin_bottom = 113.4;
    let mut float = Float { h_rel: Anchor::Margin, v_rel: Anchor::Margin, wrap, wrap_text: side, dist: GAP, ..Default::default() };
    if wrap == Wrap::Tight {
        // The upper third's half-width outline gives back space the rectangular frame occupies.
        let points = [(0.0, 0.0), (0.5, 0.0), (0.5, 0.33), (1.0, 0.33), (1.0, 1.0), (0.0, 1.0)];
        float.wrap_polygon = WrapPolygon::from_unit(true, &points).map(Arc::new);
    }
    let object = if textbox {
        let story = d.add_part(PartKind::TextBox, vec![para_block(text("Inside the cover text box"))]);
        InlineObject::Shape {
            kind: ShapeKind::TextBox,
            w: 204.0,
            h: 640.0,
            fill: None,
            stroke: None,
            stroke_width: 0.0,
            float,
            story: Some(story),
            effects: Default::default(),
            freeform: None,
            extra: Default::default(),
        }
    } else {
        InlineObject::Image {
            media: "synthetic-cover-marker".into(),
            w: 204.0,
            h: 640.0,
            alt: "Cover picture".into(),
            float,
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        }
    };
    let mut headline = text("Cover");
    headline.insert_object(0, object, &Default::default()).unwrap();
    d.body = vec![para_block(headline), para_block(text("Following paragraph"))];
    d
}

fn table(d: &mut Document, width: f32, rows: usize) -> &mut Table {
    let mut table = Table::new(rows, 1, width);
    table.props.style = None;
    table.props.width = Some(width);
    table.props.fixed = true;
    for row in &mut table.rows {
        row.cells[0].blocks = vec![para_block(text("Cell"))];
    }
    d.insert_block(StoryRef::Body, &Path::top(1), Block::Table(table)).unwrap();
    let Block::Table(table) = Arc::make_mut(&mut d.body[1]) else { panic!("expected inserted inline table at body block 1") };
    table
}

fn drawing(l: &DocLayout) -> Rect {
    l.pages[0]
        .items
        .iter()
        .find_map(|item| match item {
            Placed::Image { rect, .. } | Placed::Object { rect, text_box: Some(_), .. } => Some(*rect),
            _ => None,
        })
        .expect("cover drawing")
}

fn paragraph(l: &DocLayout, block: u32) -> (usize, f32, f32) {
    l.pages
        .iter()
        .enumerate()
        .find_map(|(page, layout)| {
            layout.items.iter().find_map(|item| match item {
                Placed::Lines { story: StoryRef::Body, path, para, x, y, l0, .. } if path.0 == [block] => Some((page, x + para.lines[*l0].left, *y)),
                _ => None,
            })
        })
        .expect("body paragraph")
}

fn cells(l: &DocLayout, page: usize) -> Vec<(usize, Rect)> {
    l.pages[page]
        .items
        .iter()
        .filter_map(|item| match item {
            Placed::Cell { story: StoryRef::Body, table, row, rect, .. } if table.0 == [1] => Some((*row, *rect)),
            _ => None,
        })
        .collect()
}

#[test]
fn inline_table_and_following_paragraph_use_the_space_beside_a_square_body_drawing() {
    for textbox in [false, true] {
        let mut doc = cover(Wrap::Square, WrapText::BothSides, textbox);
        let control = lay(&doc);
        let (page, control_x, control_y) = paragraph(&control, 1);
        assert_eq!(page, 0);
        assert!(control_x >= drawing(&control).right() + GAP - EPS);

        table(&mut doc, 150.0, 1);
        let l = lay(&doc);
        assert_eq!(l.pages.len(), 1, "textbox={textbox}");
        let picture = drawing(&l);
        let cell = cells(&l, 0)[0].1;
        assert!(cell.x >= picture.right() + GAP - EPS && cell.right() <= l.pages[0].body.right() + EPS);
        assert!(cell.y < picture.bottom());
        let (page, x, y) = paragraph(&l, 2);
        assert_eq!(page, 0);
        assert!((x - control_x).abs() < EPS && y > control_y && y >= cell.bottom() - EPS && y < picture.bottom());
    }
}

#[test]
fn inline_table_goes_below_a_drawing_if_its_side_is_too_narrow_or_forbidden() {
    for (wrap, side, width) in
        [(Wrap::Square, WrapText::BothSides, 360.0), (Wrap::Square, WrapText::Left, 150.0), (Wrap::TopAndBottom, WrapText::BothSides, 150.0)]
    {
        let mut doc = cover(wrap, side, false);
        // Leave room below the picture here so the test distinguishes the clearance decision
        // from pagination. A full-height blocked picture is covered by the DOCX replay.
        let Block::Para(p) = Arc::make_mut(&mut doc.body[0]) else { panic!("expected cover paragraph at body block 0") };
        let InlineObject::Image { h, .. } = &mut p.objects[0] else { panic!("expected cover picture in the first inline object") };
        *h = 250.0;
        table(&mut doc, width, 1);
        let l = lay(&doc);
        assert_eq!(l.pages.len(), 1);
        let cell = cells(&l, 0)[0].1;
        assert!(cell.y >= drawing(&l).bottom() - EPS, "wrap={wrap:?}, side={side:?}, width={width}");
        assert!(paragraph(&l, 2).2 >= cell.bottom() - EPS);
    }
}

#[test]
fn inline_table_uses_the_tight_contour_for_its_whole_row_height() {
    let mut doc = cover(Wrap::Tight, WrapText::BothSides, false);
    table(&mut doc, 400.0, 1);
    let l = lay(&doc);
    assert_eq!(l.pages.len(), 1);
    let picture = drawing(&l);
    let cell = cells(&l, 0)[0].1;
    assert!(cell.x >= picture.x + picture.w / 2.0 + GAP - EPS && cell.x < picture.right());
    assert!(cell.bottom() < picture.y + picture.h / 3.0 && cell.right() <= l.pages[0].body.right() + EPS);
}

#[test]
fn inline_table_keeps_rows_above_and_resumes_below_an_interior_contour_step() {
    for wrap in [Wrap::Tight, Wrap::Through] {
        let mut doc = cover(wrap, WrapText::BothSides, false);
        let Block::Para(p) = Arc::make_mut(&mut doc.body[0]) else { panic!("expected cover paragraph") };
        let InlineObject::Image { float, .. } = &mut p.objects[0] else { panic!("expected cover picture") };
        let points = [(0.0, 0.0), (0.5, 0.0), (0.5, 0.33), (1.0, 0.33), (1.0, 0.53), (0.5, 0.53), (0.5, 1.0), (0.0, 1.0)];
        float.wrap_polygon = WrapPolygon::from_unit(true, &points).map(Arc::new);
        float.dist_top = 3.0;
        float.dist_bottom = 4.0;
        let t = table(&mut doc, 400.0, 20);
        for row in &mut t.rows {
            row.props.height = Some(20.0);
            row.props.height_rule = HeightRule::Exact;
        }

        let layout = lay(&doc);
        assert_eq!(layout.pages.len(), 1, "{wrap:?}");
        let picture = drawing(&layout);
        let rows = cells(&layout, 0);
        let widened_top = picture.y + picture.h * 0.33 - 3.0;
        let widened_bottom = picture.y + picture.h * 0.53 + 4.0;
        let transition = rows.iter().position(|(_, cell)| cell.y >= widened_bottom - EPS).expect("table resumes below the step");
        let (above, below) = rows.split_at(transition);
        let first = above.first().expect("leading rows beside the upper contour").1;
        let last = below.last().expect("rows beside the lower contour").1;
        assert!(rows.iter().map(|(row, _)| *row).eq(0..20));
        assert!(above.len() >= 8, "{wrap:?}: usable leading rows stay above the wide band");
        assert!(above.iter().all(|(_, cell)| cell.bottom() <= widened_top + EPS));
        assert!(below.iter().all(|(_, cell)| cell.y >= widened_bottom - EPS));
        assert!(last.bottom() < picture.bottom(), "the continuation fits before the drawing ends");
        assert!(first.x >= picture.x + picture.w / 2.0 + GAP - EPS && first.x < picture.right());
        assert!(rows.iter().all(|(_, cell)| (cell.x - first.x).abs() < EPS && cell.right() <= layout.pages[0].body.right() + EPS));
        let (page, _, y) = paragraph(&layout, 2);
        assert_eq!(page, 0);
        assert!(y >= last.bottom() - EPS);
    }
}

#[test]
fn inline_table_repositions_repeated_headers_and_kept_rows_together_on_the_next_page() {
    let mut doc = cover(Wrap::Square, WrapText::BothSides, false);
    let table = table(&mut doc, 150.0, 18);
    table.rows[0].props.header = true;
    for row in &mut table.rows {
        row.props.height = Some(55.0);
        row.props.height_rule = HeightRule::Exact;
    }
    let Block::Para(p) = Arc::make_mut(&mut table.rows[10].cells[0].blocks[0]) else { panic!("expected fixture paragraph in row 10") };
    p.props.keep_next = Some(true);
    let l = lay(&doc);
    assert_eq!(l.pages.len(), 2);
    let first = cells(&l, 0);
    let second = cells(&l, 1);
    let x1 = first[0].1.x;
    let x2 = second[0].1.x;
    assert!(x1 >= drawing(&l).right() + GAP - EPS && x2 < drawing(&l).right());
    assert_eq!(second[0].0, 0, "the first row repeats");
    assert_eq!(first.last().unwrap().0, 9);
    assert_eq!((second[1].0, second[2].0), (10, 11), "row 10 stays with row 11");
    assert!(first.iter().all(|(_, cell)| (cell.x - x1).abs() < EPS));
    assert!(second.iter().all(|(_, cell)| (cell.x - x2).abs() < EPS));
    let (page, _, y) = paragraph(&l, 2);
    assert_eq!(page, 1);
    assert!(y >= second.last().unwrap().1.bottom() - EPS);
}

#[test]
fn inline_table_repositions_the_rest_of_a_split_row_on_the_next_page() {
    let mut doc = cover(Wrap::Square, WrapText::BothSides, false);
    let content = std::iter::repeat_n("Cell line", 56).collect::<Vec<_>>().join(&LINE_BREAK.to_string());
    table(&mut doc, 150.0, 1).rows[0].cells[0].blocks = vec![para_block(text(&content))];
    let l = lay(&doc);
    assert_eq!(l.pages.len(), 2);
    let (row, first) = cells(&l, 0)[0];
    let (continuation, second) = cells(&l, 1)[0];
    assert_eq!((row, continuation), (0, 0));
    assert!(first.x >= drawing(&l).right() + GAP - EPS);
    assert!(second.x < drawing(&l).right());
    let (page, _, y) = paragraph(&l, 2);
    assert_eq!(page, 1);
    assert!(y >= second.bottom() - EPS);
}

#[test]
fn inline_table_uses_each_columns_own_position_on_the_same_page() {
    let mut doc = cover(Wrap::Square, WrapText::BothSides, false);
    doc.last_section.columns.count = 2;
    let Block::Para(p) = Arc::make_mut(&mut doc.body[0]) else { panic!("expected cover paragraph at body block 0") };
    let InlineObject::Image { w, .. } = &mut p.objects[0] else { panic!("expected cover picture in the first inline object") };
    *w = 72.0;
    let table = table(&mut doc, 150.0, 18);
    for row in &mut table.rows {
        row.props.height = Some(55.0);
        row.props.height_rule = HeightRule::Exact;
    }
    let l = lay(&doc);
    assert_eq!(l.pages.len(), 1);
    let page = &l.pages[0];
    let cells = cells(&l, 0);
    let column_boundary = page.body.x + page.body.w / 2.0;
    assert!(cells.iter().map(|(row, _)| *row).eq(0..18), "each row appears once, in order");
    let transition = cells.iter().position(|(_, rect)| rect.x > column_boundary).expect("table continues in the right column");
    let (left, right) = cells.split_at(transition);
    let last_left = left.last().expect("rows beside the drawing in the left column").1;
    let first_right = right.first().expect("first row in the right column").1;
    let last_right = right.last().expect("last row in the right column").1;
    let drawing_right = drawing(&l).right() + GAP;
    let right_x = page.body.x + doc.last_section.column_boxes()[1].0;
    assert!(left.iter().all(|(_, rect)| rect.x >= drawing_right - EPS && rect.right() < column_boundary));
    assert!(right.iter().all(|(_, rect)| (rect.x - right_x).abs() < EPS && rect.right() <= page.body.right() + EPS));
    // The first row after the transition starts at the column top. Later rows can be lower
    // than the start of the table in the left column.
    assert!((first_right.y - page.body.y).abs() < EPS && first_right.y < last_left.bottom());
    let (page, x, y) = paragraph(&l, 2);
    assert_eq!(page, 0);
    assert!(x > column_boundary && y >= last_right.bottom() - EPS);
}

#[test]
fn full_width_inline_table_keeps_rows_above_a_later_drawing() {
    const ROW_HEIGHT: f32 = 20.0;
    for repeat_header in [false, true] {
        let mut doc = cover(Wrap::Square, WrapText::BothSides, false);
        let Block::Para(p) = Arc::make_mut(&mut doc.body[0]) else { panic!("expected cover paragraph at body block 0") };
        let InlineObject::Image { h, float, .. } = &mut p.objects[0] else { panic!("expected cover picture in the first inline object") };
        *h = 238.0;
        float.y = 400.0;

        let width = doc.last_section.text_width();
        let table = table(&mut doc, width, 30);
        table.rows[0].props.header = repeat_header;
        for row in &mut table.rows {
            row.props.height = Some(ROW_HEIGHT);
            row.props.height_rule = HeightRule::Exact;
        }
        let l = lay(&doc);
        assert_eq!(l.pages.len(), 2);
        let first = cells(&l, 0);
        let second = cells(&l, 1);
        let picture = drawing(&l);
        assert!(first.len() >= 15, "leading rows fit above the drawing: {first:?}");
        assert_eq!(first[0].0, 0);
        let last = first.last().unwrap().1;
        assert!(last.bottom() <= picture.y + EPS && picture.y - last.bottom() < last.h + 1.0);
        assert!(l.pages[0].body.bottom() - picture.bottom() < ROW_HEIGHT);
        if repeat_header {
            assert_eq!(second[0].0, 0, "the repeated header follows the column or page break");
        }
        let body = first.iter().chain(second.iter().skip(usize::from(repeat_header))).map(|(row, _)| *row);
        assert!(body.eq(0..30), "each body row remains in order");
        let (page, _, y) = paragraph(&l, 2);
        assert_eq!(page, 1);
        assert!(y >= second.last().unwrap().1.bottom() - EPS);
    }
}

#[test]
fn inline_table_is_not_cut_by_a_drawing_anchored_after_it() {
    for (height, offset) in [(60.0, -10.0), (220.0, -40.0)] {
        let mut doc = cover(Wrap::Square, WrapText::BothSides, false);
        let Block::Para(p) = Arc::make_mut(&mut doc.body[0]) else { panic!("expected cover paragraph at body block 0") };
        let mut picture = p.objects[0].clone();
        let InlineObject::Image { w, h, float, .. } = &mut picture else { panic!("expected cover picture in the first inline object") };
        (*w, *h) = (120.0, height);
        float.v_rel = Anchor::Paragraph;
        float.y = offset;
        let mut anchor = text("Anchor");
        anchor.insert_object(0, picture, &Default::default()).unwrap();
        doc.body = vec![para_block(text("Before the table")), para_block(anchor)];
        let width = doc.last_section.text_width();
        for row in &mut table(&mut doc, width, 3).rows {
            row.props.height = Some(20.0);
            row.props.height_rule = HeightRule::Exact;
        }

        let l = lay(&doc);
        assert_eq!(l.pages.len(), 1, "height={height}");
        let rows = cells(&l, 0);
        assert!(rows.iter().map(|(row, _)| *row).eq(0..3), "height={height}: {rows:?}");
        assert!(rows.windows(2).all(|pair| (pair[0].1.bottom() - pair[1].1.y).abs() < 1.0), "height={height}: {rows:?}");
        assert!(rows[0].1.y >= paragraph(&l, 0).2 && rows[0].1.y < l.pages[0].body.y + 40.0, "height={height}: {rows:?}");
    }
}

#[test]
fn inline_table_continuation_is_not_moved_by_a_drawing_anchored_after_it() {
    for (header, height, offset) in [(true, 220.0, -40.0), (false, 60.0, -40.0)] {
        let build = |with_picture: bool| {
            let mut doc = cover(Wrap::Square, WrapText::BothSides, false);
            let Block::Para(p) = Arc::make_mut(&mut doc.body[0]) else { panic!("expected cover paragraph at body block 0") };
            let mut picture = p.objects[0].clone();
            let InlineObject::Image { w, h, float, .. } = &mut picture else { panic!("expected cover picture in the first inline object") };
            (*w, *h) = (120.0, height);
            float.v_rel = Anchor::Paragraph;
            float.y = offset;
            let mut anchor = text("Anchor");
            if with_picture {
                anchor.insert_object(0, picture, &Default::default()).unwrap();
            }
            let mut body: Vec<_> = (0..42).map(|i| para_block(text(&format!("Line {i}")))).collect();
            let at = body.len();
            body.push(para_block(anchor));
            doc.body = body;
            let width = doc.last_section.text_width();
            let mut t = Table::new(3, 1, width);
            t.props.style = None;
            t.props.width = Some(width);
            t.props.fixed = true;
            for row in &mut t.rows {
                row.cells[0].blocks = vec![para_block(text("Cell"))];
                row.props.height = Some(20.0);
                row.props.height_rule = HeightRule::Exact;
            }
            t.rows[0].props.header = header;
            doc.insert_block(StoryRef::Body, &Path::top(at), Block::Table(t)).unwrap();
            lay(&doc)
        };
        let (control, l) = (build(false), build(true));
        assert_eq!(l.pages.len(), control.pages.len(), "header={header} height={height}");
        for (page, layout) in l.pages.iter().enumerate() {
            let table_rows = |l: &DocLayout| {
                l.pages[page]
                    .items
                    .iter()
                    .filter_map(|item| match item {
                        Placed::Cell { story: StoryRef::Body, table, row, rect, .. } if table.0 == [42] => Some((*row, rect.y)),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            assert!(!layout.items.is_empty(), "page {page} is blank");
            assert_eq!(table_rows(&l), table_rows(&control), "header={header} height={height} page={page}");
        }
    }
}

#[test]
fn inline_table_fits_the_remainder_of_a_side_span_beside_a_footer_table() {
    let mut doc = cover(Wrap::Square, WrapText::BothSides, false);
    let mut anchored = Table::new(1, 1, 75.0);
    anchored.props.style = None;
    anchored.props.width = Some(75.0);
    anchored.props.fixed = true;
    anchored.props.float = Some(TableFloat { x: 260.0, y: 36.0, h_rel: Anchor::Page, v_rel: Anchor::Page, ..Default::default() });
    anchored.rows[0].props.height = Some(120.0);
    anchored.rows[0].props.height_rule = HeightRule::Exact;
    anchored.rows[0].cells[0].blocks = vec![para_block(text("Footer table"))];
    let footer = doc.add_part(PartKind::Footer, vec![para_block(text("Footer")), Arc::new(Block::Table(anchored))]);
    doc.last_section.footers.default = Some(footer);
    table(&mut doc, 150.0, 1);

    let l = lay(&doc);
    assert_eq!(l.pages.len(), 1);
    let page = &l.pages[0];
    let obstacle = page
        .footer
        .iter()
        .find_map(|item| match item {
            Placed::Cell { story: StoryRef::Part(id), rect, .. } if *id == footer => Some(*rect),
            _ => None,
        })
        .expect("page-anchored footer table crossing the body");
    let pic_right = drawing(&l).right() + GAP;
    let cell = cells(&l, 0)[0].1;
    assert!(obstacle.x > pic_right && obstacle.x < pic_right + cell.w);
    assert!(obstacle.y < cell.bottom() && obstacle.bottom() > cell.y);
    assert!(cell.x >= obstacle.right() - EPS && cell.right() <= page.body.right() + EPS);
    let (page, _, y) = paragraph(&l, 2);
    assert_eq!(page, 0);
    assert!(y >= cell.bottom() - EPS);
}

fn page_positioned_footer(rect: Rect, clearance: f32) -> Document {
    let mut doc = Document::from_text("Dispatch schedule");
    doc.settings.compat_mode = Some(15);
    doc.last_section.page_w = 612.0;
    doc.last_section.page_h = 792.0;
    doc.last_section.margin_left = 36.0;
    doc.last_section.margin_right = 36.0;
    doc.last_section.margin_top = 36.0;
    doc.last_section.margin_bottom = 36.0;
    doc.last_section.footer = 20.0;

    let mut anchored = Table::new(1, 1, rect.w);
    anchored.props.float =
        Some(TableFloat { x: rect.x, y: rect.y, h_rel: Anchor::Page, v_rel: Anchor::Page, dist: [0.0, clearance, 0.0, 0.0], ..Default::default() });
    anchored.rows[0].props.height = Some(rect.h);
    anchored.rows[0].props.height_rule = HeightRule::Exact;
    anchored.rows[0].cells[0].blocks = vec![para_block(text("Footer inventory"))];
    doc.last_section.footers.default = Some(doc.add_part(PartKind::Footer, vec![Arc::new(Block::Table(anchored))]));
    doc
}

fn positioned_footer_cell(layout: &DocLayout) -> Rect {
    layout.pages[0]
        .footer
        .iter()
        .find_map(|item| match item {
            Placed::Cell { rect, .. } => Some(*rect),
            _ => None,
        })
        .expect("positioned footer table")
}

fn schedule_rows(doc: &mut Document, width: f32, rows: usize, height: f32) {
    for (i, row) in table(doc, width, rows).rows.iter_mut().enumerate() {
        row.props.height = Some(height);
        row.props.height_rule = HeightRule::Exact;
        row.cells[0].blocks = vec![para_block(text(&format!("Batch {i}")))];
    }
}

#[test]
fn inline_table_rows_stop_above_a_page_positioned_footer_table() {
    const ROWS: usize = 42;
    const ROW_HEIGHT: f32 = 24.0;
    const CLEARANCE: f32 = 22.0;
    let doc = page_positioned_footer(Rect::new(145.0, 699.0, 430.0, 78.0), CLEARANCE);
    let width = doc.last_section.text_width();
    for (width, beside, exact_margin) in [(width, false, false), (80.0, true, false), (width, false, true)] {
        let mut doc = doc.clone();
        if exact_margin {
            doc.last_section.margin_bottom = -doc.last_section.margin_bottom;
        }
        schedule_rows(&mut doc, width, ROWS, ROW_HEIGHT);

        let layout = lay(&doc);
        let first_page_rows = cells(&layout, 0);
        let (_, last_cell) = first_page_rows.last().expect("body table begins on page one");
        let footer_cell = positioned_footer_cell(&layout);
        let boundary = footer_cell.y - CLEARANCE;
        if beside {
            assert!(last_cell.right() <= footer_cell.x && last_cell.bottom() > footer_cell.y);
        } else if exact_margin {
            assert!(last_cell.right() > footer_cell.x && last_cell.bottom() > footer_cell.y);
        } else {
            assert!(last_cell.right() > footer_cell.x && last_cell.x < footer_cell.right());
            assert!(last_cell.bottom() <= boundary + EPS, "last body row {last_cell:?} crosses the clearance at {boundary}");
            assert!(last_cell.bottom() + ROW_HEIGHT > boundary - EPS, "a complete row could still fit above the footer");
        }
        assert_eq!(layout.pages.len(), 2);
        let rows: Vec<_> = first_page_rows.into_iter().chain(cells(&layout, 1)).map(|(row, _)| row).collect();
        assert_eq!(rows, (0..ROWS).collect::<Vec<_>>(), "pagination must keep every row in order");
    }
}

#[test]
fn inline_table_rows_resume_below_a_page_positioned_footer_table() {
    const CLEARANCE: f32 = 22.0;
    let mut doc = page_positioned_footer(Rect::new(145.0, 260.0, 430.0, 80.0), CLEARANCE);
    let width = doc.last_section.text_width();
    schedule_rows(&mut doc, width, 18, 24.0);

    let layout = lay(&doc);
    assert_eq!(layout.pages.len(), 1, "rows have room to resume on the same page");
    let footer = positioned_footer_cell(&layout);
    let rows = cells(&layout, 0);
    assert_eq!(rows.iter().map(|(row, _)| *row).collect::<Vec<_>>(), (0..18).collect::<Vec<_>>());
    let above = |cell: &Rect| cell.bottom() <= footer.y - CLEARANCE + EPS;
    let below = |cell: &Rect| cell.y >= footer.bottom() - EPS;
    assert!(rows.iter().all(|(_, cell)| above(cell) || below(cell)), "rows enter the footer: {rows:?}");
    assert!(rows.iter().any(|(_, cell)| above(cell)) && rows.iter().any(|(_, cell)| below(cell)));
}

#[test]
fn inline_table_rows_make_progress_when_a_repeated_footer_leaves_no_room() {
    let mut doc = page_positioned_footer(Rect::new(145.0, 52.0, 430.0, 725.0), 8.0);
    let width = doc.last_section.text_width();
    schedule_rows(&mut doc, width, 2, 24.0);

    let layout = lay(&doc);
    assert!(layout.pages.len() <= 2, "a footer on every page must not stall pagination");
    let rows: Vec<_> = (0..layout.pages.len()).flat_map(|page| cells(&layout, page)).map(|(row, _)| row).collect();
    assert_eq!(rows, [0, 1], "the fallback must preserve both body rows in order");
}

#[test]
fn inline_table_kept_rows_try_another_footer_before_relaxing_the_keep() {
    const CLEARANCE: f32 = 8.0;
    for slot in [HfSlot::Default, HfSlot::First, HfSlot::Even] {
        let mut doc = page_positioned_footer(Rect::new(145.0, 111.0, 430.0, 666.0), CLEARANCE);
        if slot != HfSlot::Default {
            let mut roomy = page_positioned_footer(Rect::new(145.0, 340.0, 430.0, 437.0), CLEARANCE);
            let id = roomy.last_section.footers.default.unwrap();
            let roomy = doc.add_part(PartKind::Footer, roomy.parts.remove(&id).unwrap().blocks);
            if slot == HfSlot::First {
                doc.last_section.title_page = true;
                doc.last_section.footers.first = doc.last_section.footers.default.replace(roomy);
            } else {
                doc.settings.even_odd_headers = true;
                doc.last_section.footers.even = Some(roomy);
            }
        }

        let width = doc.last_section.text_width();
        schedule_rows(&mut doc, width, 4, 24.0);
        for row in 0..2 {
            doc.para_mut(StoryRef::Body, &Path(vec![1, row, 0, 0])).unwrap().props.keep_next = Some(true);
        }
        let layout = lay(&doc);
        assert!(layout.pages.len() <= 3, "the keep chain stalled under {slot:?} footer");
        let rows: Vec<_> = (0..layout.pages.len()).flat_map(|page| cells(&layout, page)).collect();
        assert_eq!(rows.iter().map(|(row, _)| *row).collect::<Vec<_>>(), [0, 1, 2, 3]);
        assert!(cells(&layout, 0).is_empty(), "give the kept rows a chance to fit on the next page");
        let next_page = cells(&layout, 1);
        if slot == HfSlot::Default {
            let boundary = positioned_footer_cell(&layout).y - CLEARANCE;
            assert!(!next_page.is_empty() && rows.iter().all(|(_, rect)| rect.bottom() <= boundary + EPS));
        } else {
            assert!(next_page.len() >= 3, "preserve the whole keep chain beside the roomier footer");
        }
    }
}

#[test]
fn inline_table_keeps_rows_together_across_column_and_footer_changes() {
    const CLEARANCE: f32 = 9.0;
    for column_count in [2, 3] {
        let two_columns = column_count == 2;
        let footer = if two_columns { Rect::new(322.0, 112.0, 262.0, 675.0) } else { Rect::new(30.0, 112.0, 355.0, 675.0) };
        let mut doc = page_positioned_footer(footer, CLEARANCE);
        doc.last_section.columns.count = column_count;
        if two_columns {
            let heading = doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            heading.props.line_spacing = Some(LineSpacing::Exactly(672.0));
            heading.props.space_before = Some(0.0);
            heading.props.space_after = Some(0.0);
        } else {
            let mut wide = page_positioned_footer(Rect::new(29.0, 112.0, 557.0, 675.0), CLEARANCE);
            let id = wide.last_section.footers.default.unwrap();
            let wide = doc.add_part(PartKind::Footer, wide.parts.remove(&id).unwrap().blocks);
            doc.last_section.title_page = true;
            doc.settings.even_odd_headers = true;
            doc.last_section.footers.first = Some(wide);
            doc.last_section.footers.even = Some(wide);
        }

        let gap = doc.last_section.columns.space;
        let width = (doc.last_section.text_width() - gap * (column_count - 1) as f32) / column_count as f32;
        schedule_rows(&mut doc, width, 4, 24.0);
        for row in 0..2 {
            doc.para_mut(StoryRef::Body, &Path(vec![1, row, 0, 0])).unwrap().props.keep_next = Some(true);
        }

        let layout = lay(&doc);
        let rows: Vec<_> =
            (0..layout.pages.len()).flat_map(|page| cells(&layout, page).into_iter().map(move |(row, rect)| (page, row, rect))).collect();
        assert_eq!(rows.iter().map(|&(_, row, _)| row).collect::<Vec<_>>(), [0, 1, 2, 3]);
        let (page, column) = if two_columns { (1, 0) } else { (2, 2) };
        let column_x = doc.last_section.margin_left + column as f32 * (width + gap);
        assert_eq!(layout.pages.len(), page + 1);
        assert!(
            rows.iter().take(3).all(|(i, _, rect)| *i == page && (rect.x - column_x).abs() < EPS),
            "the keep chain must reach the column that fits it: {rows:?}"
        );
    }
}

#[test]
fn inline_table_resumes_below_a_drawing_without_repeating_its_header() {
    let mut doc = cover(Wrap::BehindText, WrapText::BothSides, false);
    let width = doc.last_section.text_width();
    let tbl = table(&mut doc, width, 10);
    tbl.rows[0].props.header = true;
    for row in &mut tbl.rows {
        row.props.height = Some(20.0);
        row.props.height_rule = HeightRule::Exact;
    }
    let Block::Para(kept) = Arc::make_mut(&mut tbl.rows[7].cells[0].blocks[0]) else { panic!("expected fixture paragraph in row 7") };
    kept.props.keep_next = Some(true);

    let control = lay(&doc);
    // Row seven fits above the drawing by itself. Its next row needs to go below, so
    // before putting the kept row down the table needs to move both to the next fragment.
    let cut = cells(&control, 0)[7].1.bottom() + 1.0;
    let margin_top = doc.last_section.margin_top;
    let Block::Para(p) = Arc::make_mut(&mut doc.body[0]) else { panic!("expected cover paragraph at body block 0") };
    let InlineObject::Image { h, float, .. } = &mut p.objects[0] else { panic!("expected cover picture in the first inline object") };
    *h = 96.0;
    float.wrap = Wrap::Square;
    float.y = cut - margin_top;

    let l = lay(&doc);
    assert_eq!(l.pages.len(), 1, "rows fit above and below the drawing in the same column");
    let picture = drawing(&l);
    let cells = cells(&l, 0);
    assert!(cells.iter().map(|(row, _)| *row).eq(0..10), "one header and each body row in order");
    assert!(cells[6].1.bottom() <= picture.y + EPS);
    assert!(cells[7].1.y >= picture.bottom() - EPS, "kept rows start together below the drawing");
    assert!((cells[7].1.bottom() - cells[8].1.y).abs() < EPS);
    assert!(cells.iter().all(|(_, cell)| (cell.x - cells[0].1.x).abs() < EPS));
    let (page, _, y) = paragraph(&l, 2);
    assert_eq!(page, 0);
    assert!(y >= cells.last().unwrap().1.bottom() - EPS);
}

#[test]
fn inline_table_closes_and_reopens_merged_cell_shading_around_a_drawing_gap() {
    const MERGE_COLOR: Rgb = Rgb(213, 77, 133);
    let mut doc = cover(Wrap::Square, WrapText::BothSides, false);
    let Block::Para(p) = Arc::make_mut(&mut doc.body[0]) else { panic!("expected cover paragraph at body block 0") };
    let InlineObject::Image { h, float, .. } = &mut p.objects[0] else { panic!("expected cover picture in the first inline object") };
    *h = 96.0;
    float.y = 105.0;
    let width = doc.last_section.text_width();
    let mut tbl = Table::new(10, 2, width);
    tbl.props.style = None;
    tbl.props.width = Some(width);
    tbl.props.fixed = true;
    for (i, row) in tbl.rows.iter_mut().enumerate() {
        row.props.height = Some(20.0);
        row.props.height_rule = HeightRule::Exact;
        row.cells[0].props.vmerge = match i {
            2 => VMerge::Restart,
            3..=7 => VMerge::Continue,
            _ => VMerge::None,
        };
    }
    tbl.rows[2].cells[0].props.shading = Some(MERGE_COLOR);
    doc.insert_block(StoryRef::Body, &Path::top(1), Block::Table(tbl)).unwrap();

    let l = lay(&doc);
    assert_eq!(l.pages.len(), 1);
    let picture = drawing(&l);
    let fills: Vec<Rect> = l.pages[0]
        .items
        .iter()
        .filter_map(|item| match item {
            Placed::Fill { rect, color } if *color == MERGE_COLOR => Some(*rect),
            _ => None,
        })
        .collect();
    assert!(fills.iter().any(|rect| rect.bottom() <= picture.y + EPS && rect.h > EPS));
    assert!(fills.iter().any(|rect| rect.y >= picture.bottom() - EPS && rect.h > EPS));
    assert!(fills.iter().all(|rect| rect.bottom() <= picture.y + EPS || rect.y >= picture.bottom() - EPS));
}

fn merged_table_between_drawings(wrap: Wrap, later_height: f32, line_count: usize, repeat_header: bool, restart: usize) -> Document {
    let mut doc = cover(Wrap::Square, WrapText::BothSides, false);
    let Block::Para(p) = Arc::make_mut(&mut doc.body[0]) else { panic!("expected cover paragraph") };
    let InlineObject::Image { float, .. } = &mut p.objects[0] else { panic!("expected left cover picture") };
    float.dist = 0.0;
    let mut later = p.objects[0].clone();
    let InlineObject::Image { float, w, h, .. } = &mut later else { panic!("expected later cover picture") };
    *w = 336.0;
    *h = later_height;
    float.x = 204.0;
    float.y = 114.0;
    float.wrap = wrap;
    p.insert_object(0, later, &Default::default()).unwrap();

    let table = table(&mut doc, 150.0, 11);
    table.rows[0].props.header = repeat_header;
    for (i, row) in table.rows.iter_mut().enumerate() {
        row.props.height = Some(20.0);
        row.props.height_rule = HeightRule::Exact;
        row.cells[0].props.vmerge = match i {
            i if i == restart => VMerge::Restart,
            i if i > restart && i <= 9 => VMerge::Continue,
            _ => VMerge::None,
        };
    }
    let label = (0..line_count).map(|i| format!("Line {i}")).collect::<Vec<_>>().join(&LINE_BREAK.to_string());
    table.rows[restart].cells[0].blocks = vec![para_block(text(&label))];
    doc
}

fn right_cover_drawing(items: &[Placed]) -> Rect {
    items
        .iter()
        .find_map(|item| match item {
            Placed::Image { rect, .. } if rect.x > 200.0 => Some(*rect),
            _ => None,
        })
        .expect("right cover picture")
}

fn merged_label_lines(items: &[Placed], restart: u32) -> impl Iterator<Item = (std::ops::Range<usize>, (f32, f32))> + '_ {
    items.iter().filter_map(move |item| match item {
        Placed::Lines { path, l0, l1, .. } if path.0 == [1, restart, 0, 0] => Some((*l0..*l1, item.vertical_span())),
        _ => None,
    })
}

#[test]
fn inline_table_defers_a_merged_restart_whose_text_would_cross_a_drawing_gap() {
    for (blocks_flow, line_count) in [(true, 8), (true, 2), (false, 8)] {
        let wrap = if blocks_flow { Wrap::Square } else { Wrap::BehindText };
        let doc = merged_table_between_drawings(wrap, 100.0, line_count, false, 2);
        let layout = lay(&doc);
        assert_eq!(layout.pages.len(), 1);
        let items = &layout.pages[0].items;
        let later = right_cover_drawing(items);
        let rows = cells(&layout, 0);
        assert!(rows.iter().map(|(row, _)| *row).eq(0..11));
        assert!(rows[1].1.bottom() <= later.y + EPS, "leading rows stay above the drawing");
        assert!(merged_label_lines(items, 2).flat_map(|(lines, _)| lines).eq(0..line_count), "every merged line appears once, in order");
        if blocks_flow {
            assert!(merged_label_lines(items, 2).all(|(_, (top, bottom))| bottom <= later.y + EPS || top >= later.bottom() - EPS));
            assert!(rows.last().unwrap().1.y >= later.bottom() - EPS);
        }
        if blocks_flow && line_count == 8 {
            assert!(rows[2].1.y >= later.bottom() - EPS, "the restart row moves with its text");
        } else {
            assert!(rows[2].1.y < later.y, "short or unobstructed merge text keeps its start");
        }
    }
}

#[test]
fn inline_table_carries_merged_text_to_the_next_page_when_the_last_drawing_leaves_only_room_for_the_row() {
    const LINE_COUNT: usize = 10;
    for repeat_header in [false, true] {
        let doc = merged_table_between_drawings(Wrap::Square, 507.0, LINE_COUNT, repeat_header, 2);
        let layout = lay(&doc);
        assert_eq!(layout.pages.len(), 2);
        let first = &layout.pages[0];
        let second = &layout.pages[1];
        let later = right_cover_drawing(&first.items);
        let leading = cells(&layout, 0);
        let resumed = cells(&layout, 1);

        assert!(leading.iter().map(|(row, _)| *row).eq(0..2));
        assert!(leading[1].1.bottom() <= later.y + EPS);
        let room = first.body.bottom() - later.bottom();
        assert!((20.0..40.0).contains(&room), "the restart row box would fit below the last drawing");
        assert_eq!(merged_label_lines(&first.items, 2).count(), 0);
        assert!(resumed.iter().map(|(row, _)| *row).eq(repeat_header.then_some(0).into_iter().chain(2..11)));
        assert!(merged_label_lines(&second.items, 2).flat_map(|(lines, _)| lines).eq(0..LINE_COUNT));
        assert!(merged_label_lines(&second.items, 2).all(|(_, (top, bottom))| top >= second.body.y - EPS && bottom <= second.body.bottom() + EPS));
        let (page, _, y) = paragraph(&layout, 2);
        assert_eq!(page, 1);
        assert!(y >= resumed.last().unwrap().1.bottom() - EPS);
    }
}

#[test]
fn inline_table_keeps_its_header_with_the_first_body_rows_merged_text() {
    const LINE_COUNT: usize = 10;
    let current = wordcraft_doc::COMPAT_MODE_CURRENT;
    for (mode, drawing_height, landing_page) in [(current, 100.0, 0), (current, 507.0, 1), (14, 507.0, 1)] {
        let mut doc = merged_table_between_drawings(Wrap::Square, drawing_height, LINE_COUNT, true, 1);
        doc.settings.compat_mode = Some(mode);
        let layout = lay(&doc);
        assert_eq!(layout.pages.len(), landing_page + 1);
        let first = &layout.pages[0];
        let later = right_cover_drawing(&first.items);
        let landing = &layout.pages[landing_page];
        let rows = cells(&layout, landing_page);
        assert!(rows.iter().map(|(row, _)| *row).eq(0..11), "header and all body rows in the landing fragment");
        let header = rows[0].1;
        assert!((header.bottom() - rows[1].1.y).abs() < EPS, "the header stays with the first body row");
        if landing_page == 0 {
            assert!(header.y >= later.bottom() - EPS, "the header moves through the gap with the body");
        } else {
            let earlier = cells(&layout, 0);
            if mode == current {
                assert!(earlier.is_empty(), "current mode leaves no header on its own");
            } else {
                assert!(earlier.iter().map(|(row, _)| *row).eq([0]), "legacy mode can leave its header on the earlier page");
            }
            assert_eq!(merged_label_lines(&first.items, 1).count(), 0);
        }
        assert!(merged_label_lines(&landing.items, 1).flat_map(|(lines, _)| lines).eq(0..LINE_COUNT));
        assert!(
            merged_label_lines(&landing.items, 1).all(|(_, (top, bottom))| top >= header.bottom() - EPS && bottom <= landing.body.bottom() + EPS)
        );
    }
}

#[test]
fn inline_table_fits_the_painted_outer_borders_on_either_side_of_a_drawing() {
    let borders = Borders { left: Some(Border::single(6.0)), right: Some(Border::single(8.0)), ..Borders::default() };
    for drawing_on_right in [false, true] {
        for wrap in [Wrap::Square, Wrap::BehindText] {
            let mut doc = cover(wrap, WrapText::BothSides, false);
            let Block::Para(p) = Arc::make_mut(&mut doc.body[0]) else { panic!("expected cover paragraph") };
            let InlineObject::Image { float, .. } = &mut p.objects[0] else { panic!("expected cover picture") };
            float.dist = 0.0;
            float.x = if drawing_on_right { 336.0 } else { 0.0 };
            let table = table(&mut doc, 150.0, 1);
            table.props.borders = Some(borders);
            table.props.align = drawing_on_right.then_some(Align::Right);
            let layout = lay(&doc);
            assert_eq!(layout.pages.len(), 1);
            let page = &layout.pages[0];
            let picture = drawing(&layout);
            let cell = cells(&layout, 0)[0].1;
            assert!(cell.y < picture.bottom());
            let stroke_edge = |width: f32, side: f32| {
                page.items
                    .iter()
                    .find_map(|item| match item {
                        Placed::Rule { x0, x1, border, .. } if x0 == x1 && border.width == width => Some(*x0 + side * width / 2.0),
                        _ => None,
                    })
                    .expect("painted vertical table border")
            };
            let left = stroke_edge(6.0, -1.0);
            let right = stroke_edge(8.0, 1.0);
            match (wrap, drawing_on_right) {
                (Wrap::Square, true) => assert!((right - picture.x).abs() < EPS && left >= page.body.x - EPS),
                (Wrap::Square, false) => assert!((left - picture.right()).abs() < EPS && right <= page.body.right() + EPS),
                (_, true) => assert!((cell.right() - page.body.right()).abs() < EPS, "ordinary end alignment"),
                (_, false) => assert!((left - page.body.x).abs() < EPS, "ordinary start alignment"),
            }
        }
    }
}

#[test]
fn inline_table_clears_horizontal_wave_caps_beside_a_drawing() {
    for drawing_on_right in [false, true] {
        for horizontal_on_top in [false, true] {
            for (style, cap) in [(BorderStyle::Wave, 1.6), (BorderStyle::Single, 0.0), (BorderStyle::Dashed, 0.0), (BorderStyle::Double, 0.0)] {
                let mut doc = cover(Wrap::Square, WrapText::BothSides, false);
                let Block::Para(p) = Arc::make_mut(&mut doc.body[0]) else { panic!("expected cover paragraph") };
                let InlineObject::Image { float, .. } = &mut p.objects[0] else { panic!("expected cover picture") };
                float.dist = 0.0;
                float.x = if drawing_on_right { 336.0 } else { 0.0 };
                let table = table(&mut doc, 150.0, 1);
                let border = Some(Border { style, ..Border::single(4.0) });
                let (top, bottom) = if horizontal_on_top { (border, None) } else { (None, border) };
                table.props.borders = Some(Borders { top, bottom, ..Borders::default() });
                table.props.align = drawing_on_right.then_some(Align::Right);

                let layout = lay(&doc);
                assert_eq!(layout.pages.len(), 1);
                let picture = drawing(&layout);
                let (left, right, y) = layout.pages[0]
                    .items
                    .iter()
                    .find_map(|item| match item {
                        Placed::Rule { x0, y0, x1, y1, border } if y0 == y1 && x0 != x1 && border.style == style => {
                            Some((x0.min(*x1), x0.max(*x1), *y0))
                        }
                        _ => None,
                    })
                    .expect("the table paints its horizontal rule");
                assert!((picture.y..picture.bottom()).contains(&y), "the table stays beside the picture");
                let gap = if drawing_on_right { picture.x - (right + cap) } else { (left - cap) - picture.right() };
                assert!(gap.abs() < EPS, "{style:?} top={horizontal_on_top} drawing_right={drawing_on_right}: painted gap {gap}");
            }
        }
    }
}

#[test]
fn inline_table_clears_a_drawing_when_only_its_unpainted_grid_fits_beside_it() {
    let mut doc = cover(Wrap::Square, WrapText::BothSides, false);
    let Block::Para(p) = Arc::make_mut(&mut doc.body[0]) else { panic!("expected cover paragraph") };
    let InlineObject::Image { float, h, .. } = &mut p.objects[0] else { panic!("expected cover picture") };
    float.dist = 0.0;
    *h = 240.0;
    let table = table(&mut doc, 336.0, 1);
    table.props.borders = Some(Borders { left: Some(Border::single(6.0)), right: Some(Border::single(8.0)), ..Borders::default() });
    let layout = lay(&doc);
    assert_eq!(layout.pages.len(), 1);
    let picture = drawing(&layout);
    let cell = cells(&layout, 0)[0].1;
    assert!((picture.right() + cell.w - layout.pages[0].body.right()).abs() < EPS, "the bare grid fits the side span");
    assert!(cell.y >= picture.bottom() - EPS, "the painted grid moves below the drawing");
}

const NESTED_BORDER: Rgb = Rgb(27, 121, 194);
const NESTED_BORDER_WIDTH: f32 = 4.0;

fn nested_paint_fixture(height: f32) -> Vec<Arc<Block>> {
    let mut nested = Table::new(1, 1, 95.0);
    nested.props.style = None;
    nested.props.width = Some(95.0);
    nested.props.fixed = true;
    nested.props.borders = Some(Borders::all(Border {
        color: Some(NESTED_BORDER),
        style: wordcraft_doc::props::BorderStyle::Double,
        ..Border::single(NESTED_BORDER_WIDTH)
    }));
    nested.rows[0].props.height = Some(height);
    nested.rows[0].props.height_rule = HeightRule::Exact;
    nested.rows[0].cells[0].blocks = vec![para_block(text("Nested label"))];
    vec![Arc::new(Block::Table(nested)), para_block(text(""))]
}

#[test]
fn inline_table_moves_nested_paint_with_a_merged_restart_without_moving_short_content() {
    const OUTER_BACKGROUND: Rgb = Rgb(213, 77, 133);
    for (height, moves) in [(24.0, false), (138.0, true)] {
        let mut doc = merged_table_between_drawings(Wrap::Square, 100.0, 1, false, 2);
        let Block::Table(outer) = Arc::make_mut(&mut doc.body[1]) else { panic!("expected outer table") };
        let cell = &mut outer.rows[2].cells[0];
        cell.props.shading = Some(OUTER_BACKGROUND);
        cell.blocks = nested_paint_fixture(height);

        let layout = lay(&doc);
        assert_eq!(layout.pages.len(), 1);
        let items = &layout.pages[0].items;
        let later = right_cover_drawing(items);
        let rows = cells(&layout, 0);
        assert!(rows.iter().map(|(row, _)| *row).eq(0..11));
        assert!(rows[1].1.bottom() <= later.y + EPS);
        assert!(rows.iter().all(|(_, cell)| (cell.x - rows[0].1.x).abs() < EPS));
        let content = items.iter().filter(|item| matches!(item, Placed::Lines { path, .. } if path.0 == [1, 2, 0, 0, 0, 0, 0]));
        assert_eq!(content.count(), 1, "the nested label survives once");
        assert!(
            items.iter().any(|item| matches!(item, Placed::Rule { x0, y0, x1, y1, border }
                if border.color == Some(NESTED_BORDER) && y0 == y1 && x0.min(*x1) < later.right() && x0.max(*x1) > later.x)),
            "a nested horizontal stroke actually crosses the drawing's x span"
        );
        let outlines = items.iter().filter_map(|item| match item {
            Placed::Rule { x0, y0, x1, y1, border } if border.color == Some(NESTED_BORDER) => {
                // Double horizontal rules have two outer edges 1.2 widths from the centreline.
                let outset = if (x1 - x0).abs() > EPS { 1.2 * NESTED_BORDER_WIDTH } else { 0.0 };
                Some((y0.min(*y1) - outset, y0.max(*y1) + outset))
            }
            _ => None,
        });
        let outlines: Vec<_> = outlines.collect();
        assert!(!outlines.is_empty(), "the visible nested borders survive");
        if moves {
            assert!(rows[2].1.y >= later.bottom() - EPS);
            assert!(outlines.iter().all(|&(top, _)| top >= later.bottom() - EPS));
        } else {
            assert!(rows[2].1.y < later.y, "outer merge shading alone does not defer a short nested table");
            assert!(outlines.iter().all(|&(_, bottom)| bottom <= later.y + EPS));
            let fills: Vec<Rect> = items
                .iter()
                .filter_map(|item| match item {
                    Placed::Fill { rect, color } if *color == OUTER_BACKGROUND => Some(*rect),
                    _ => None,
                })
                .collect();
            assert!(fills.iter().any(|rect| rect.bottom() <= later.y + EPS && rect.h > EPS));
            assert!(fills.iter().any(|rect| rect.y >= later.bottom() - EPS && rect.h > EPS));
            assert!(fills.iter().all(|rect| rect.bottom() <= later.y + EPS || rect.y >= later.bottom() - EPS));
        }
    }
}

#[test]
fn initial_inline_table_clears_nested_stroke_when_a_drawing_moves_it_down() {
    for wrap in [Wrap::Square, Wrap::BehindText] {
        let mut doc = cover(wrap, WrapText::BothSides, false);
        let Block::Para(p) = Arc::make_mut(&mut doc.body[0]) else { panic!("expected cover paragraph") };
        let InlineObject::Image { h, float, .. } = &mut p.objects[0] else { panic!("expected cover picture") };
        *h = 100.0;
        float.dist = 0.0;
        let width = doc.last_section.text_width();
        let outer = table(&mut doc, width, 3);
        for (row, merge) in outer.rows.iter_mut().zip([VMerge::Restart, VMerge::Continue, VMerge::None]) {
            row.props.height = Some(20.0);
            row.props.height_rule = HeightRule::Exact;
            row.cells[0].props.vmerge = merge;
        }
        outer.rows[0].cells[0].blocks = nested_paint_fixture(24.0);

        let layout = lay(&doc);
        assert_eq!(layout.pages.len(), 1);
        let picture = drawing(&layout);
        let rows = cells(&layout, 0);
        assert!(rows.iter().map(|(row, _)| *row).eq(0..3));
        let painted_top = layout.pages[0]
            .items
            .iter()
            .filter_map(|item| match item {
                Placed::Rule { x0, y0, x1, y1, border }
                    if border.color == Some(NESTED_BORDER) && y0 == y1 && x0.min(*x1) < picture.right() && x0.max(*x1) > picture.x =>
                {
                    Some(y0 - 1.2 * NESTED_BORDER_WIDTH)
                }
                _ => None,
            })
            .reduce(f32::min)
            .expect("nested horizontal strokes cross the picture's x span");
        if wrap == Wrap::Square {
            assert!(rows[0].1.y >= picture.bottom() - EPS);
            assert!(painted_top >= picture.bottom() - EPS);
        } else {
            assert!(rows[0].1.y < picture.bottom() - EPS);
            assert!(painted_top < rows[0].1.y - EPS, "unobstructed placement keeps the ordinary row origin");
        }
    }
}

#[test]
fn inline_table_initial_header_respects_exact_height_but_allows_an_ordinary_row_to_split() {
    let current = wordcraft_doc::COMPAT_MODE_CURRENT;
    for (mode, rule, drawing_height) in
        [(current, HeightRule::Auto, 507.0), (current, HeightRule::Exact, 100.0), (current, HeightRule::Exact, 507.0), (14, HeightRule::Exact, 507.0)]
    {
        let mut doc = merged_table_between_drawings(Wrap::Square, drawing_height, 6, true, 1);
        doc.settings.compat_mode = Some(mode);
        let Block::Table(outer) = Arc::make_mut(&mut doc.body[1]) else { panic!("expected outer table") };
        for row in &mut outer.rows {
            row.cells[0].props.vmerge = VMerge::None;
        }
        outer.rows[1].props.height_rule = rule;
        outer.rows[1].props.height = (rule == HeightRule::Exact).then_some(100.0);
        let layout = lay(&doc);
        let first_page = cells(&layout, 0);
        let later = right_cover_drawing(&layout.pages[0].items);
        if rule == HeightRule::Auto {
            assert!(first_page.iter().map(|(row, _)| *row).eq([0, 1]));
            let room = later.y - first_page[0].1.bottom();
            assert!((28.0..84.0).contains(&room), "some but not all of the six body lines fit below the initial header");
            assert!(first_page[1].1.bottom() <= later.y + EPS);
            assert!(layout.pages.iter().skip(1).flat_map(|page| merged_label_lines(&page.items, 1)).next().is_some());
            continue;
        }
        let landing = if drawing_height < 200.0 {
            assert!(first_page[0].1.y >= later.bottom() - EPS, "the initial header moves below the drawing with the Exact row");
            assert_eq!(first_page.iter().filter(|(row, _)| *row == 0).count(), 1);
            first_page
        } else {
            if mode == current {
                assert!(first_page.is_empty(), "current mode leaves no header alone");
            } else {
                assert!(first_page.iter().map(|(row, _)| *row).eq([0]), "legacy mode may leave its header alone");
            }
            cells(&layout, 1)
        };
        assert_eq!(landing[0].0, 0);
        assert_eq!(landing[1].0, 1);
        assert!((landing[0].1.bottom() - landing[1].1.y).abs() < EPS);
        assert!((landing[1].1.h - 100.0).abs() < EPS, "the Exact row moves whole");
    }
}
