//! Text boxes in a table row that breaks across pages: the text, what is nested in the box and the
//! areas for clicks are on the page the box is drawn on.
use super::turned_drawings_in_rows::{at, image, row, table, turned, under_header};
use super::*;
use wordcraft_doc::para::{Float, GroupChild, Wrap};
use wordcraft_doc::para_block;
use wordcraft_doc::props::{LineSpacing, Rgb};

fn red() -> Rgb {
    Rgb::parse("C80A0A").unwrap()
}

/// `n` shaded paragraphs of 15 pt lines, `label`1 and on.
fn text(label: &str, n: usize) -> Vec<Arc<Block>> {
    (1..=n)
        .map(|i| {
            let mut p = Paragraph::with_text(&format!("{label}{i}"), Default::default());
            p.props.space_before = Some(0.0);
            p.props.space_after = Some(0.0);
            p.props.line_spacing = Some(LineSpacing::Exactly(15.0));
            p.props.shading = Some(red());
            para_block(p)
        })
        .collect()
}

fn boxed(id: u32, w: f32, h: f32, float: Float) -> InlineObject {
    InlineObject::Shape {
        kind: wordcraft_doc::para::ShapeKind::TextBox,
        w,
        h,
        fill: None,
        stroke: None,
        stroke_width: 0.75,
        float,
        story: Some(id),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    }
}

fn add_text(d: &mut Document, label: &str, n: usize) -> u32 {
    d.add_part(wordcraft_doc::PartKind::TextBox, text(label, n))
}

/// The pages of what `of` finds on them, once for each find.
fn found(l: &DocLayout, of: impl Fn(&Placed) -> bool) -> Vec<usize> {
    l.pages.iter().enumerate().flat_map(|(n, p)| p.items.iter().filter(|it| of(it)).map(move |_| n).collect::<Vec<_>>()).collect()
}

/// The pages of the lines of text box `id`.
fn text_pages(l: &DocLayout, id: u32) -> Vec<usize> {
    found(l, |it| matches!(it, Placed::Lines { story, .. } if *story == StoryRef::Part(id)))
}

/// The page of the paragraph at `pos`.
fn line_page(l: &DocLayout, pos: &Pos) -> usize {
    found(l, |it| matches!(it, Placed::Lines { story: StoryRef::Body, path, .. } if *path == pos.path))[0]
}

/// The pages and frames of the areas of text box `id`, on its own or in a group.
fn areas(l: &DocLayout, id: u32) -> Vec<(usize, Rect)> {
    let mut out = Vec::new();
    for (n, p) in l.pages.iter().enumerate() {
        for it in &p.items {
            let Placed::Object { rect, text_box, group_boxes, .. } = it else { continue };
            out.extend(text_box.filter(|b| *b == id).map(|_| (n, *rect)));
            out.extend(group_boxes.iter().filter(|(_, b)| *b == id).map(|(r, _)| (n, Rect::new(rect.x + r.x, rect.y + r.y, r.w, r.h))));
        }
    }
    out
}

/// Check that text box `id` of `lines` lines is whole, and return its page.
fn whole_box(l: &DocLayout, id: u32, lines: usize, name: &str) -> usize {
    let on = areas(l, id);
    assert_eq!(on.len(), 1, "{name}: one area, not {on:?}");
    let (page, frame) = on[0];
    assert_eq!(text_pages(l, id), vec![page; lines], "{name}: the text's pages, the box is on {page}");
    for it in &l.pages[page].items {
        if let Placed::Lines { story: StoryRef::Part(s), y, .. } = it
            && *s == id
        {
            assert!(*y >= frame.y && *y <= frame.bottom(), "{name}: a line at {y} in {frame:?}");
        }
    }
    let (x, y) = (frame.x + frame.w / 2.0, frame.y + frame.h / 2.0);
    assert_eq!(l.story_at(page, x, y), Some(StoryRef::Part(id)), "{name}: a click in the box");
    page
}

/// The page of the one drawn shape as big as `w` × `h`.
fn shape_page(l: &DocLayout, w: f32, h: f32) -> usize {
    let on = found(l, |it| matches!(it, Placed::Shape { rect, .. } if (rect.w - w).abs() < 0.01 && (rect.h - h).abs() < 0.01));
    assert_eq!(on.len(), 1);
    on[0]
}

/// Two tables with a row that breaks, and how far down the row: one Word breaks too, and a "can't
/// split" one under a header row, which only breaks here before Word 2013 layout.
fn rows(mode: u32) -> [(Document, f32, String); 2] {
    let mut kept = under_header(mode);
    let Some(Block::Table(t)) = kept.body.first_mut().map(Arc::make_mut) else { panic!() };
    t.rows[1] = row("B", 40);
    t.rows[1].props.cant_split = true;
    let mut probe = kept.clone();
    probe.settings.compat_mode = Some(mode);
    let pos = at(&probe, 0);
    let l = lay(&probe);
    let first = line_page(&l, &pos);
    let lines = l.pages[first].items.iter().filter(|it| matches!(it, Placed::Lines { path, .. } if path.0.get(1) == Some(&1))).count();
    // The row's lines on that page end up to 20 pt above the break: 548 or 648 pt down.
    let cut = if lines == 27 { 548.0 } else { 648.0 };
    [(table(mode, vec![row("B", 40)]), 648.0, format!("mode {mode}")), (kept, cut, format!("mode {mode}, can't split"))]
}

#[test]
fn a_floating_text_box_keeps_its_text() {
    for mode in [14, 15] {
        for wrap in [Wrap::InFrontOfText, Wrap::BehindText] {
            // From 40 pt above the break the box goes on. From 110 pt above it, it stays.
            for (above, goes) in [(40.0, 1), (110.0, 0)] {
                for (mut d, cut, name) in rows(mode) {
                    let name = format!("{name}, {wrap:?}, {above} above the break");
                    let id = add_text(&mut d, "T", 5);
                    let pos = at(&d, 0);
                    d.insert_object(&pos, boxed(id, 120.0, 100.0, Float { wrap, ..turned(cut - above, 0.0) }), &Default::default()).unwrap();
                    let l = lay(&d);
                    let page = shape_page(&l, 120.0, 100.0);
                    assert_eq!(page, line_page(&l, &pos) + goes, "{name}: the box's page");
                    // Behind the text a click finds the cell's text first.
                    if wrap == Wrap::InFrontOfText {
                        assert_eq!(whole_box(&l, id, 5, &name), page, "{name}");
                    }
                    assert_eq!(text_pages(&l, id), [page; 5], "{name}");
                    let shading = found(&l, |it| matches!(it, Placed::Fill { color, .. } if *color == red()));
                    assert!(!shading.is_empty() && shading.iter().all(|n| *n == page), "{name}: shading on {shading:?}");
                }
            }
        }
    }
}

/// The text in a box doesn't move the text around it: the rows break as with a picture there.
#[test]
fn a_text_box_breaks_a_row_like_a_picture_in_its_place() {
    let body = |l: &DocLayout| found(l, |it| matches!(it, Placed::Lines { story: StoryRef::Body, .. }));
    for mode in [14, 15] {
        for wrap in [Wrap::InFrontOfText, Wrap::BehindText] {
            for y in (400..=700).step_by(9) {
                for (d, _, name) in rows(mode) {
                    let float = Float { wrap, ..turned(y as f32, 0.0) };
                    let pos = at(&d, 0);
                    let mut with_box = d.clone();
                    let long = "Words that take more than one line in the box, with widow control. ".repeat(3);
                    let id = with_box.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text(&long, Default::default()))]);
                    with_box.insert_object(&pos, boxed(id, 120.0, 100.0, float.clone()), &Default::default()).unwrap();
                    let mut with_picture = d;
                    with_picture.insert_object(&pos, image(120.0, 100.0, float), &Default::default()).unwrap();
                    let (a, b) = (lay(&with_box), lay(&with_picture));
                    assert_eq!(body(&a), body(&b), "{name}, {wrap:?} at {y}");
                    assert_eq!(areas(&a, id)[0].0, found(&b, |it| matches!(it, Placed::Object { .. }))[0], "{name}, {wrap:?} at {y}");
                }
            }
        }
    }
}

/// `obj` in line with the text, in place of line `line` of the last row.
fn in_line(mut d: Document, line: u32, obj: InlineObject) -> (DocLayout, Pos) {
    let pos = at(&d, line);
    let Some(Block::Table(t)) = d.body.first_mut().map(Arc::make_mut) else { panic!() };
    let last = t.rows.len() - 1;
    let Block::Para(p) = Arc::make_mut(&mut t.rows[last].cells[0].blocks[line as usize]) else { panic!() };
    p.props.line_spacing = None;
    d.insert_object(&pos, obj, &Default::default()).unwrap();
    (lay(&d), pos)
}

#[test]
fn a_text_box_in_line_is_on_its_lines_page() {
    for mode in [14, 15] {
        for case in 0..2 {
            let mut pages = Vec::new();
            for h in (100..=260).step_by(4) {
                let (mut d, _, name) = rows(mode)[case].clone();
                let name = format!("{name}, {h} high");
                let id = add_text(&mut d, "T", 5);
                let (l, pos) = in_line(d, 20, boxed(id, 120.0, h as f32, Float::default()));
                let line = line_page(&l, &pos);
                assert_eq!(whole_box(&l, id, 5, &name), line, "{name}");
                assert_eq!(l.object(&pos, 0).unwrap().page, line, "{name}");
                pages.push(line);
            }
            assert!(pages.first() < pages.last(), "it stays, then goes on: {pages:?}");
        }
    }
}

/// A shape 30 pt high over a text box 60 pt high, or under it, with 10 pt between.
fn group(id: u32, box_first: bool, float: Float) -> InlineObject {
    let (bar, text) = if box_first { (70.0, 0.0) } else { (0.0, 40.0) };
    let children = vec![
        GroupChild { x: 0.0, y: bar, obj: picture(200.0, 30.0, Float::default()) },
        GroupChild { x: 0.0, y: text, obj: boxed(id, 200.0, 60.0, Float::default()) },
    ];
    InlineObject::Group { w: 200.0, h: 100.0, float, ch_w: 200.0, ch_h: 100.0, children, canvas: None }
}

#[test]
fn a_text_box_in_a_group_keeps_its_text() {
    for mode in [14, 15] {
        for (box_first, above, bar_goes, box_goes) in
            [(false, 40.0, 0, 1), (true, 65.0, 1, 0), (false, 20.0, 1, 1), (true, 20.0, 1, 1), (false, 110.0, 0, 0)]
        {
            for (mut d, cut, name) in rows(mode) {
                let name = format!("{name}, box first {box_first}, {above} above the break");
                let id = add_text(&mut d, "T", 3);
                let pos = at(&d, 0);
                d.insert_object(&pos, group(id, box_first, turned(cut - above, 0.0)), &Default::default()).unwrap();
                let l = lay(&d);
                let first = line_page(&l, &pos);
                let (bar, text) = (first + bar_goes, first + box_goes);
                assert_eq!((shape_page(&l, 200.0, 30.0), shape_page(&l, 200.0, 60.0)), (bar, text), "{name}: where they are drawn");
                assert_eq!(whole_box(&l, id, 3, &name), text, "{name}");
                // The group can be clicked on each page it is drawn on.
                let mut drawn = vec![bar.min(text), bar.max(text)];
                drawn.dedup();
                assert_eq!(found(&l, |it| matches!(it, Placed::Object { .. })), drawn, "{name}");
                assert_eq!(l.object(&pos, bar).unwrap().page, bar, "{name}");
            }
        }
    }
}

#[test]
fn a_group_in_line_keeps_its_text() {
    for mode in [14, 15] {
        for line in [28, 20] {
            let mut d = table(mode, vec![row("B", 40)]);
            let id = add_text(&mut d, "T", 3);
            let (l, _) = in_line(d, line, group(id, true, Float::default()));
            assert_eq!(whole_box(&l, id, 3, "in line"), usize::from(line == 28), "mode {mode}, line {line}");
        }
    }
}

/// A Drawing Canvas goes on as one, with the text of a box in its upper part.
#[test]
fn a_text_box_in_a_drawing_canvas_keeps_its_text() {
    for mode in [14, 15] {
        for (above, goes) in [(80.0, 1), (110.0, 0)] {
            for (mut d, cut, name) in rows(mode) {
                let id = add_text(&mut d, "T", 3);
                let pos = at(&d, 0);
                let mut obj = group(id, true, turned(cut - above, 0.0));
                if let InlineObject::Group { canvas, .. } = &mut obj {
                    *canvas = Some(Default::default());
                }
                d.insert_object(&pos, obj, &Default::default()).unwrap();
                let l = lay(&d);
                let page = line_page(&l, &pos) + goes;
                assert_eq!(found(&l, |it| matches!(it, Placed::Clip { .. })), [page], "{name}");
                assert_eq!(whole_box(&l, id, 3, &name), page, "{name}");
            }
        }
    }
}

/// A box and a picture anchored in a box's text go with the outer box, whichever side of the
/// break they are on themselves.
#[test]
fn what_is_nested_in_a_text_box_goes_with_it() {
    for mode in [14, 15] {
        for outer_in_line in [false, true] {
            let mut d = table(mode, vec![row("B", 40)]);
            let (outer, inner) = (add_text(&mut d, "T", 5), add_text(&mut d, "U", 1));
            let nested = Pos { story: StoryRef::Part(outer), path: Path(vec![0]), off: 0 };
            d.insert_object(&nested, boxed(inner, 60.0, 25.0, turned(5.0, 0.0)), &Default::default()).unwrap();
            let nested = Pos { path: Path(vec![1]), ..nested };
            d.insert_object(&nested, image(20.0, 20.0, turned(0.0, 0.0)), &Default::default()).unwrap();
            let l = if outer_in_line {
                in_line(d, 20, boxed(outer, 160.0, 251.0, Float::default())).0
            } else {
                let pos = at(&d, 0);
                d.insert_object(&pos, boxed(outer, 160.0, 100.0, turned(608.0, 0.0)), &Default::default()).unwrap();
                lay(&d)
            };
            let name = format!("mode {mode}, in line {outer_in_line}");
            assert_eq!(text_pages(&l, outer), [1; 5], "{name}");
            assert_eq!(text_pages(&l, inner), [1], "{name}");
            assert_eq!(found(&l, |it| matches!(it, Placed::Object { .. })), [1; 3], "{name}: the areas");
            assert_eq!(found(&l, |it| matches!(it, Placed::Image { .. })), [1], "{name}: the picture");
            assert_eq!(shape_page(&l, 60.0, 25.0), 1, "{name}: the inner box");
        }
    }
}
