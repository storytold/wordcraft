//! Page-wide stacking of floating objects (#1993), using synthetic documents.
use super::*;
use wordcraft_doc::para::{Anchor, Float, Wrap};

fn in_front() -> Float {
    Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, ..Default::default() }
}

/// Indices of the body text lines and the first shape among `items`.
fn lines_and_shape(items: &[Placed]) -> (Vec<usize>, usize) {
    let lines = items.iter().enumerate().filter(|(_, i)| matches!(i, Placed::Lines { story: StoryRef::Body, .. })).map(|(k, _)| k).collect();
    (lines, items.iter().position(|i| matches!(i, Placed::Shape { .. })).unwrap())
}

/// #1993: a picture In Front of Text was drawn over its own paragraph only. Later paragraphs on
/// the page were drawn after it, so their text showed through. It now goes over every line of
/// the page, its frame (for hit testing) with it; Behind Text stays under them all.
#[test]
fn in_front_of_text_is_drawn_over_the_paragraphs_after_it() {
    for wrap in [Wrap::InFrontOfText, Wrap::BehindText] {
        let mut d = Document::from_text("Anchor paragraph\nSecond paragraph\nThird paragraph");
        let f = Float { wrap, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, ..Default::default() };
        d.insert_object(&Pos::body(0, 0), rect_shape(300.0, 200.0, f), &Default::default()).unwrap();
        let l = lay(&d);
        let items = &l.pages[0].items;
        let r = shapes(items)[0];
        let c = l.caret(&Pos::body(2, 0)).unwrap();
        assert!(r.contains(wordcraft_geom::Point::new(c.x + 2.0, c.top + 2.0)), "{wrap:?}: the shape covers the third paragraph");
        let (lines, shape) = lines_and_shape(items);
        assert_eq!(lines.len(), 3, "{wrap:?}");
        if wrap == Wrap::InFrontOfText {
            assert!(lines.iter().all(|&k| k < shape), "in front: drawn after every line {lines:?} {shape}");
            let frame = items.iter().rposition(|i| matches!(i, Placed::Object { .. })).unwrap();
            assert!(frame > shape, "its frame comes with it");
        } else {
            assert!(lines.iter().all(|&k| k > shape), "behind: drawn before every line {lines:?} {shape}");
        }
    }
}

/// #1993: the same in a table cell (laid out as a box): over the cell's later paragraphs.
#[test]
fn in_front_of_text_in_a_cell_is_drawn_over_the_cell_text() {
    let mut d = Document::from_text("Anchor paragraph\nSecond paragraph\nThird paragraph");
    let f = in_front();
    d.insert_object(&Pos::body(0, 0), rect_shape(300.0, 200.0, f), &Default::default()).unwrap();
    let mut table = Table::new(1, 1, 468.0);
    table.rows[0].cells[0].blocks = std::mem::take(&mut d.body);
    d.body = vec![std::sync::Arc::new(wordcraft_doc::Block::Table(table))];
    let l = lay(&d);
    let (lines, shape) = lines_and_shape(&l.pages[0].items);
    assert_eq!(lines.len(), 3);
    assert!(lines.iter().all(|&k| k < shape), "drawn after the cell's lines {lines:?} {shape}");
}

/// #1993: one anchored in a table cell goes over the whole page, as in Word for Windows
/// 16.0.17932: over the rows below its own and the paragraph after the table too, not only its
/// cell's text.
#[test]
fn in_front_of_text_in_a_cell_is_drawn_over_the_rows_and_text_after_the_table() {
    let mut d = Document::from_text("Anchor row\nSecond row\nThird row\nAfter the table");
    let f = in_front();
    d.insert_object(&Pos::body(0, 0), rect_shape(300.0, 200.0, f), &Default::default()).unwrap();
    let mut table = Table::new(3, 1, 468.0);
    for (row, block) in table.rows.iter_mut().zip(d.body.drain(..3)) {
        row.cells[0].blocks = vec![block];
    }
    d.body.insert(0, std::sync::Arc::new(wordcraft_doc::Block::Table(table)));
    let l = lay(&d);
    let items = &l.pages[0].items;
    let (lines, shape) = lines_and_shape(items);
    assert_eq!(lines.len(), 4, "three rows and the paragraph after the table");
    // Tagged PDF reads the picture at its anchor even though it is drawn last.
    let reading = &l.pages[0].reading;
    assert!(reading[lines[0]] < reading[shape] && reading[shape] < reading[lines[1]]);
    assert!(lines.iter().all(|&k| k < shape), "drawn after every line of the page {lines:?} {shape}");
    let frame = items.iter().rposition(|i| matches!(i, Placed::Object { .. })).unwrap();
    assert!(frame > shape, "its frame comes with it");
    let r = shapes(items)[0];
    let c = l.caret(&Pos::body(1, 0)).unwrap();
    assert!(r.contains(wordcraft_geom::Point::new(c.x + 20.0, c.top + 2.0)), "the shape covers the paragraph after the table");
}

/// #1993: drawn last, an In Front of Text object still moves with its paragraph when the page is
/// aligned vertically (centred, or justified with the blocks spread apart).
#[test]
fn in_front_of_text_moves_with_its_paragraph_under_vertical_alignment() {
    use wordcraft_doc::section::PageVAlign;
    let laid = |va: PageVAlign| {
        let mut d = Document::from_text("One\nTwo\nThree");
        let f = in_front();
        // In the second paragraph: justified alignment moves it with that block, not the last.
        d.insert_object(&Pos::body(1, 0), rect_shape(50.0, 20.0, f), &Default::default()).unwrap();
        d.last_section.valign = va;
        let l = lay(&d);
        let line = l.caret(&Pos::body(1, 0)).unwrap().top;
        (shapes(&l.pages[0].items)[0].y, line)
    };
    let (top_y, top_line) = laid(PageVAlign::Top);
    for va in [PageVAlign::Center, PageVAlign::Justify] {
        let (y, line) = laid(va);
        assert!(line - top_line > 50.0, "{va:?}: the paragraph moved down");
        assert!(((y - top_y) - (line - top_line)).abs() < 0.05, "{va:?}: the shape moved as far as its paragraph");
    }
}

/// #1993: footnotes are page text too, so an In Front of Text object over the note area is drawn
/// after them.
#[test]
fn in_front_of_text_is_drawn_over_the_footnotes() {
    let mut d = Document::from_text("Anchor paragraph");
    let id = footnote(&mut d, &Pos::body(0, 6), "The note under the picture.");
    let f = Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Page, v_rel: Anchor::Page, x: 72.0, y: 640.0, ..Default::default() };
    d.insert_object(&Pos::body(0, 0), rect_shape(300.0, 80.0, f), &Default::default()).unwrap();
    let l = lay(&d);
    let items = &l.pages[0].items;
    let note = items.iter().position(|i| matches!(i, Placed::Lines { story: StoryRef::Part(p), .. } if *p == id)).unwrap();
    let shape = items.iter().position(|i| matches!(i, Placed::Shape { .. })).unwrap();
    assert!(note < shape, "the note {note} is drawn before the shape {shape}");
}

/// #1993 review: one anchored in a footnote goes over the notes after it on the page too.
#[test]
fn in_front_of_text_in_a_footnote_is_drawn_over_the_later_notes() {
    let mut d = Document::from_text("Anchor paragraph with two notes");
    let second = footnote(&mut d, &Pos::body(0, 20), "The second note, under the picture.");
    let first = footnote(&mut d, &Pos::body(0, 6), "The first note holds the picture.");
    let f = in_front();
    d.insert_object(&Pos { story: StoryRef::Part(first), path: Path::top(0), off: 0 }, rect_shape(300.0, 40.0, f), &Default::default()).unwrap();
    let l = lay(&d);
    let items = &l.pages[0].items;
    let note = |id: u32| items.iter().position(|i| matches!(i, Placed::Lines { story: StoryRef::Part(p), .. } if *p == id)).unwrap();
    assert!(note(first) < note(second), "the notes in order");
    let shape = items.iter().position(|i| matches!(i, Placed::Shape { .. })).unwrap();
    assert!(note(second) < shape, "the second note {} is drawn before the shape {shape}", note(second));
    let r = shapes(items)[0];
    assert!(r.bottom() > 600.0, "the shape is still at its note, at the bottom of the page: {r:?}");
}

/// #1993 review: one in a turned cell turns with it and still goes over the text after the table.
#[test]
fn in_front_of_text_in_a_turned_cell_is_drawn_over_the_text_after_the_table() {
    for grows in [false, true] {
        let mut d = turned_table(TextDirection::Down, "Turned", None);
        let f = in_front();
        d.insert_object(&Pos { story: StoryRef::Body, path: Path(vec![1, 0, 1, 0]), off: 0 }, rect_shape(20.0, 20.0, f), &Default::default())
            .unwrap();
        if grows {
            // Another cell makes the row taller: the turned text is laid out again.
            let Some(Block::Table(t)) = d.body.get_mut(1).map(Arc::make_mut) else { panic!("table") };
            t.rows[0].cells[0].blocks =
                (0..12).map(|_| wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text("plain", Default::default()))).collect();
        }
        let l = lay(&d);
        let items = &l.pages[0].items;
        let (lines, shape) = lines_and_shape(items);
        assert!(lines.iter().all(|&k| k < shape), "grows {grows}: drawn after every line of the page {lines:?} {shape}");
        let cell = items
            .iter()
            .find_map(|i| match i {
                Placed::Cell { table, cell: 1, rect, .. } if *table == Path::top(1) => Some(*rect),
                _ => None,
            })
            .unwrap();
        let r = shapes(items)[0];
        assert!(
            r.x >= cell.x - 0.5 && r.right() <= cell.right() + 0.5 && r.y >= cell.y - 0.5,
            "grows {grows}: turned into its cell: {r:?} in {cell:?}"
        );
    }
}

/// #1993: turned cell text laid out again for a taller row keeps its In Front of Text objects.
#[test]
fn in_front_of_text_in_a_turned_cell_stays_when_the_row_grows() {
    let mut d = turned_table(TextDirection::Down, "Turned", None);
    let f = in_front();
    d.insert_object(&Pos { story: StoryRef::Body, path: Path(vec![1, 0, 1, 0]), off: 0 }, rect_shape(20.0, 20.0, f), &Default::default()).unwrap();
    let Some(Block::Table(t)) = d.body.get_mut(1).map(Arc::make_mut) else { panic!("table") };
    // Another cell makes the row taller than the turned text needs.
    t.rows[0].cells[0].blocks =
        (0..12).map(|_| wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text("plain", Default::default()))).collect();
    let l = lay(&d);
    let b = turned_lines(&l).turned_bounds().unwrap();
    assert!(b.h > 100.0, "the turned text runs the taller row: {b:?}");
    assert_eq!(shapes(&l.pages[0].items).len(), 1, "the shape is still drawn");
}

/// #1993: when a row splits across pages, an In Front of Text object goes with its paragraph:
/// one anchored in a paragraph that starts on the next page goes there too.
#[test]
fn in_front_of_text_goes_with_its_paragraph_when_a_row_splits() {
    let mut d = Document::from_text("before\nafter");
    let mut t = Table::new(1, 1, 468.0);
    let long = "Row text that keeps going and going so the cell grows taller than a page. ".repeat(120);
    t.rows[0].cells[0].blocks = vec![
        wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text(&long, Default::default())),
        wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text("Anchor paragraph", Default::default())),
    ];
    d.insert_block(StoryRef::Body, &Path::top(1), wordcraft_doc::Block::Table(t)).unwrap();
    let f = in_front();
    let cell_para = |k| Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, k]), off: 0 };
    d.insert_object(&cell_para(0), rect_shape(50.0, 20.0, f.clone()), &Default::default()).unwrap();
    d.insert_object(&cell_para(1), rect_shape(80.0, 20.0, f), &Default::default()).unwrap();
    let l = lay(&d);
    let anchor = l.caret(&cell_para(1)).unwrap();
    assert!(anchor.page > 0, "the second paragraph starts on a later page");
    let widths = |p: usize| shapes(&l.pages[p].items).iter().map(|r| r.w).collect::<Vec<_>>();
    assert_eq!(widths(0), [50.0], "the first paragraph's shape stays where it starts");
    assert_eq!(widths(anchor.page), [80.0], "the second's goes on with it");
    let r = shapes(&l.pages[anchor.page].items)[0];
    assert!((r.y - anchor.top).abs() < 5.0, "at its paragraph: {r:?} {anchor:?}");
}

/// Two anchors in one paragraph can belong to different pages. Space before the
/// paragraph applies once, even when the row splits more than once.
#[test]
fn late_cell_picture_follows_its_anchor_line_across_row_splits() {
    let mut d = Document::from_text("Before\nAfter");
    let text = "A coastal walk past the harbour and the lighthouse. ".repeat(150);
    let mut para = wordcraft_doc::Paragraph::with_text(&text, Default::default());
    para.props.space_before = Some(24.0);
    let mut table = Table::new(1, 1, 360.0);
    table.rows[0].cells[0].blocks = vec![wordcraft_doc::para_block(para)];
    d.insert_block(StoryRef::Body, &Path::top(1), Block::Table(table)).unwrap();
    let first = Pos::new(StoryRef::Body, Path(vec![1, 0, 0, 0]), 0);
    // Draw the earlier anchor last to exercise the two groups in reverse order.
    d.insert_object(&first, rect_shape(40.0, 20.0, Float { z: 20, ..in_front() }), &Default::default()).unwrap();
    let late = Pos { off: text.len() - 10 + wordcraft_doc::para::OBJ.len_utf8(), ..first.clone() };
    let picture = InlineObject::Image {
        media: "coast".into(),
        w: 80.0,
        h: 35.0,
        alt: String::new(),
        float: Float { x: 70.0, y: 18.0, z: 10, ..in_front() },
        crop: [0.0; 4],
        ole: None,
        fx: Default::default(),
    };
    d.insert_object(&late, picture, &Default::default()).unwrap();
    let l = lay(&d);
    let page = l.caret(&late).unwrap().page;
    assert!(page >= 2);
    assert_eq!(l.object(&first, 0).unwrap().page, 0);
    let hit = l.object(&late, 0).unwrap();
    assert_eq!(hit.page, page);
    let top = first_line_top(&l.pages[page].items);
    assert!((hit.origin.y - top).abs() < 0.1);
    assert!((hit.rect.y - top - 18.0).abs() < 0.1);
    assert_eq!(l.object_at(page, hit.rect.x + 5.0, hit.rect.y + 5.0, 0.0).unwrap().pos(), late);
    for (i, p) in l.pages.iter().enumerate() {
        let mut images = p.items.iter().filter_map(|it| if let Placed::Image { rect, .. } = it { Some(*rect) } else { None });
        assert_eq!(images.next(), (i == page).then_some(hit.rect));
        assert!(images.next().is_none());
    }
}

#[test]
fn late_cell_text_box_moves_with_its_contents_to_the_continuation() {
    let mut d = Document::from_text("Before\nAfter");
    let text = "A walk along the coast leads to the lighthouse and the beach. ".repeat(32);
    let mut table = Table::new(1, 2, 468.0);
    table.rows[0].cells[0].blocks = vec![wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text(&text, Default::default()))];
    d.insert_block(StoryRef::Body, &Path::top(1), Block::Table(table)).unwrap();
    let pos = Pos::new(StoryRef::Body, Path(vec![1, 0, 0, 0]), text.len() - 5);
    let id = text_box_at(&mut d, &pos, "Label", 90.0, 40.0, Float { x: 60.0, y: 8.0, ..in_front() });
    let l = lay(&d);
    let page = l.caret(&pos).unwrap().page;
    assert!(page > 0);
    let hit = l.object(&pos, 0).unwrap();
    assert_eq!(hit.page, page);
    let inside = l.caret(&Pos::new(StoryRef::Part(id), Path::top(0), 0)).unwrap();
    assert_eq!(inside.page, page);
    assert!(hit.rect.contains(wordcraft_geom::Point::new(inside.x, inside.top)));
    assert_eq!(l.story_at(page, hit.rect.x + 10.0, hit.rect.y + 10.0), Some(StoryRef::Part(id)));
}

/// #1993 review: a turned cell's paragraphs move on separately when its row splits; each In
/// Front of Text object goes with its own paragraph, not with the cell's first.
#[test]
fn in_front_of_text_in_a_turned_cell_goes_with_its_paragraph_when_the_row_splits() {
    let mut d = turned_table(TextDirection::Down, "Short", None);
    let Some(Block::Table(t)) = d.body.get_mut(1).map(Arc::make_mut) else { panic!("table") };
    let long = "Row text that keeps going and going so the cell grows taller than a page. ".repeat(120);
    t.rows[0].cells[0].blocks = vec![wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text(&long, Default::default()))];
    // Turned text runs the row's whole height, past the page, but the first paragraph's right
    // indent ends it on the first page; the second paragraph moves on.
    let Some(Block::Para(p)) = t.rows[0].cells[1].blocks.first_mut().map(Arc::make_mut) else { panic!("paragraph") };
    p.props.indent_right = Some(1450.0);
    let turned = "Turned text that runs along the cell. ".repeat(60);
    t.rows[0].cells[1].blocks.push(wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text(&turned, Default::default())));
    let f = in_front();
    d.insert_object(&Pos { story: StoryRef::Body, path: Path(vec![1, 0, 1, 0]), off: 0 }, rect_shape(20.0, 20.0, f), &Default::default()).unwrap();
    let l = lay(&d);
    assert!(l.pages.len() > 1, "the row splits");
    let page =
        |k: u32| l.pages.iter().position(|p| p.items.iter().any(|i| matches!(i, Placed::Lines { path, .. } if path.0 == [1, 0, 1, k]))).unwrap();
    assert_eq!(page(0), 0, "the short paragraph stays on the first page");
    assert!(page(1) > 0, "the long one moves on");
    assert_eq!(shapes(&l.pages[0].items).len(), 1, "the short paragraph's shape stays with it");
}

/// #1993: a cell aligned to the middle of a row that splits runs from its top on the page; its In
/// Front of Text object goes with its text there.
#[test]
fn in_front_of_text_in_a_centred_cell_goes_with_its_text_when_the_row_splits() {
    use wordcraft_doc::props::VAlign;
    let mut d = Document::from_text("before\nafter");
    let mut t = Table::new(1, 2, 468.0);
    let long = "Row text that keeps going and going so the cell grows taller than a page. ".repeat(60);
    t.rows[0].cells[0].blocks = vec![wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text(&long, Default::default()))];
    t.rows[0].cells[1].blocks = vec![wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text("Anchor", Default::default()))];
    t.rows[0].cells[1].props.valign = Some(VAlign::Center);
    d.insert_block(StoryRef::Body, &Path::top(1), wordcraft_doc::Block::Table(t)).unwrap();
    let f = in_front();
    let anchor_pos = Pos { story: StoryRef::Body, path: Path(vec![1, 0, 1, 0]), off: 0 };
    d.insert_object(&anchor_pos, rect_shape(50.0, 20.0, f), &Default::default()).unwrap();
    let l = lay(&d);
    assert!(l.pages.len() > 1, "the row splits");
    let anchor = l.caret(&anchor_pos).unwrap();
    let r = shapes(&l.pages[anchor.page].items)[0];
    assert!((r.y - anchor.top).abs() < 5.0, "at its paragraph: {r:?} {anchor:?}");
}

/// Across paragraphs, non-behind floats (Square vs In Front of Text) share the over-text stack in
/// `relativeHeight` order while all body lines stay underneath.
#[test]
fn wrapped_float_with_higher_stacking_order_draws_over_in_front_of_text_across_paragraphs() {
    let at = |x: f32, z: u32, wrap| rect_shape(50.0, 50.0, Float { z, wrap, ..page_float(x, 100.0) });
    let mut d = Document::from_text("First\nSecond");
    d.insert_object(&Pos::body(0, 0), at(100.0, 20, Wrap::Square), &Default::default()).unwrap();
    d.insert_object(&Pos::body(1, 0), at(120.0, 10, Wrap::InFrontOfText), &Default::default()).unwrap();
    let off2 = wordcraft_doc::para::OBJ.len_utf8();
    d.insert_object(&Pos::body(1, off2), at(140.0, 0, Wrap::InFrontOfText), &Default::default()).unwrap();
    let l = lay(&d);
    let items = &l.pages[0].items;
    let xs: Vec<f32> = shapes(items).iter().map(|r| r.x).collect();
    assert_eq!(xs, [120.0, 100.0, 140.0], "cross-paragraph z ordering across wraps");
    let last_line = items.iter().rposition(|it| matches!(it, Placed::Lines { .. })).unwrap();
    let first_shape = items.iter().position(|it| matches!(it, Placed::Shape { .. })).unwrap();
    assert!(last_line < first_shape, "body lines stay underneath all non-behind floats");
    assert_eq!(l.object_at(0, 125.0, 125.0, 0.0).expect("Square over InFront").pos(), Pos::body(0, 0));
    assert_eq!(l.object_at(0, 145.0, 125.0, 0.0).expect("unordered z=0 on top").pos(), Pos::body(1, off2));
}

#[test]
fn in_front_of_text_below_a_footnote_cut_stays_with_its_anchor() {
    crate::test_fonts();
    let mut d = Document::from_text(&"Body text line.\n".repeat(16));
    let id = footnote(&mut d, &Pos::body(4, 4), &"A long footnote that runs on and on. ".repeat(150));
    let before = lay(&d);
    let pieces = note_pieces(&before, id);
    assert!(pieces.len() > 1);
    let start = pieces[0].3;
    let offset = d.last_section.page_h - d.last_section.margin_bottom - start + 4.0;
    assert!(offset > 0.0 && start + offset + 12.0 < d.last_section.page_h);
    let pos = Pos { story: StoryRef::Part(id), path: Path::top(0), off: 0 };
    let f = Float { y: offset, ..in_front() };
    d.insert_object(&pos, rect_shape(24.0, 12.0, f), &Default::default()).unwrap();
    let l = lay(&d);
    let anchor = l.caret(&pos).unwrap();
    let pages: Vec<_> = l.pages.iter().enumerate().filter_map(|(i, p)| (!shapes(&p.items).is_empty()).then_some(i)).collect();
    assert_eq!(pages, vec![anchor.page], "footnote starts at {}, offset {}, anchor {}. Pieces {:?}", start, offset, anchor.page, note_pieces(&l, id));
}

#[test]
fn in_front_of_text_in_a_continued_footnote_follows_its_anchor_line() {
    let mut d = Document::from_text("Body");
    let text = "A footnote long enough to fill several pages. ".repeat(260);
    let id = footnote(&mut d, &Pos::body(0, 2), &text);
    if let Some(part) = d.parts.get_mut(&id)
        && let Some(Block::Para(p)) = part.blocks.first_mut().map(Arc::make_mut)
    {
        p.props.space_before = Some(24.0);
    }
    let pos = Pos { story: StoryRef::Part(id), path: Path::top(0), off: text.len() - 10 };
    d.insert_object(&pos, rect_shape(30.0, 12.0, Float { y: 10.0, ..in_front() }), &Default::default()).unwrap();
    let l = lay(&d);
    let anchor = l.caret(&pos).unwrap();
    assert!(anchor.page > 0);
    let pages: Vec<_> = l.pages.iter().enumerate().filter_map(|(i, p)| (!shapes(&p.items).is_empty()).then_some(i)).collect();
    assert_eq!(pages, [anchor.page]);
    let piece = note_pieces(&l, id).into_iter().find(|p| p.0 == anchor.page).unwrap();
    assert!((shapes(&l.pages[anchor.page].items)[0].y - (piece.3 + 10.0)).abs() < 1.0);
}

#[test]
fn wrapped_float_in_a_split_footnote_stays_with_its_reserved_space() {
    let mut d = Document::from_text("Body");
    let text = "A footnote long enough to split across two pages. ".repeat(260);
    let id = footnote(&mut d, &Pos::body(0, 2), &text);
    let pos = Pos { story: StoryRef::Part(id), path: Path::top(0), off: text.len() - 10 };
    let square = Float { wrap: Wrap::Square, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, ..Default::default() };
    d.insert_object(&pos, rect_shape(30.0, 12.0, square), &Default::default()).unwrap();
    let l = lay(&d);
    let anchor = l.caret(&pos).unwrap();
    assert!(anchor.page > 0);
    let pages: Vec<_> = l.pages.iter().enumerate().filter_map(|(i, p)| (!shapes(&p.items).is_empty()).then_some(i)).collect();
    assert_eq!(pages, [0], "wrapped float stays on the page where its exclusion was reserved");
}

#[test]
fn stacking_keeps_a_text_box_with_its_frame_and_its_reading_position() {
    let mut d = Document::from_text("First\nSecond\nAfter");
    let id = text_box_at(&mut d, &Pos::body(0, 0), "Box", 120.0, 60.0, Float { z: 20, ..page_float(100.0, 100.0) });
    let lower = rect_shape(120.0, 60.0, Float { z: 10, ..page_float(100.0, 100.0) });
    d.insert_object(&Pos::body(1, 0), lower, &Default::default()).unwrap();
    let l = lay(&d);
    let page = &l.pages[0];
    let frame = page.items.iter().position(|it| matches!(it, Placed::Object { text_box: Some(_), .. })).unwrap();
    let inner = page.items.iter().position(|it| matches!(it, Placed::Lines { story: StoryRef::Part(s), .. } if *s == id)).unwrap();
    let lower = page.items.iter().position(|it| matches!(it, Placed::Object { text_box: None, .. })).unwrap();
    assert!(lower < frame && frame < inner);
    assert!(page.reading[inner] < page.reading[lower]);
    assert_eq!(l.story_at(0, 120.0, 110.0), Some(StoryRef::Part(id)));
}
