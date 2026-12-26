//! Markers of text cut off where it is laid out ([`Placed::Overflow`], `document.overflow`): only
//! text nothing draws is marked, with the area of the box or cell that cuts it.

use crate::*;
use wordcraft_doc::props::HeightRule;
use wordcraft_doc::{PartKind, Pos, Table, para_block};

fn lay(doc: &Document) -> DocLayout {
    layout(doc, &mut LayoutCache::new(), &LayoutOptions::default())
}

/// A text box `w` × `h` showing `blocks`, inline at the end of body paragraph `para`; its story id.
fn text_box(d: &mut Document, para: usize, blocks: Vec<Arc<Block>>, w: f32, h: f32) -> u32 {
    let id = d.add_part(PartKind::TextBox, blocks);
    let shape = InlineObject::Shape {
        kind: wordcraft_doc::para::ShapeKind::TextBox,
        w,
        h,
        fill: None,
        stroke: None,
        stroke_width: 1.0,
        float: Default::default(),
        story: Some(id),
        effects: Default::default(),
        freeform: None,
        extra: Default::default(),
    };
    let off = d.para(StoryRef::Body, &Path::top(para)).map_or(0, |p| p.len());
    d.insert_object(&Pos::body(para, off), shape, &Default::default()).unwrap();
    id
}

fn text(s: &str) -> Vec<Arc<Block>> {
    vec![para_block(Paragraph::with_text(s, Default::default()))]
}

/// A one-cell table `width` wide whose row is exactly `height` tall, holding `blocks`.
fn exact_table(width: f32, height: f32, blocks: Vec<Arc<Block>>) -> Table {
    let mut t = Table::new(1, 1, width);
    t.rows[0].props.height = Some(height);
    t.rows[0].props.height_rule = HeightRule::Exact;
    t.rows[0].cells[0].blocks = blocks;
    t
}

/// The markers on page `page`, clipped groups' too: (kind, area, needed, available).
fn markers(l: &DocLayout, page: usize) -> Vec<(&'static str, Rect, f32, f32)> {
    fn walk(items: &[Placed], out: &mut Vec<(&'static str, Rect, f32, f32)>) {
        for it in items {
            match it {
                Placed::Overflow { rect, kind, needed, available, .. } => out.push((*kind, *rect, *needed, *available)),
                Placed::Clip { items, .. } => walk(items, out),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(&l.pages[page].items, &mut out);
    out
}

/// The frames of the boxes showing story `id` on the first page, in document order.
fn frames(l: &DocLayout, id: u32) -> Vec<Rect> {
    l.pages[0]
        .items
        .iter()
        .filter_map(|it| match it {
            Placed::Object { rect, text_box: Some(s), .. } if *s == id => Some(*rect),
            _ => None,
        })
        .collect()
}

fn same(a: Rect, b: Rect) -> bool {
    (a.x - b.x).abs() < 0.1 && (a.y - b.y).abs() < 0.1 && (a.w - b.w).abs() < 0.1 && (a.h - b.h).abs() < 0.1
}

const LONG: &str = "Words that run on well past the first little box, line after line of them. ";

/// The marker of a box that drops lines is the box's own area, margins and all; a box whose only
/// line is taller than it still draws that line, so nothing is marked.
#[test]
fn a_text_box_is_marked_by_its_frame_only_when_it_drops_lines() {
    crate::test_fonts();
    let mut d = Document::from_text("x");
    let id = text_box(&mut d, 0, text(&LONG.repeat(4)), 144.0, 48.0);
    let l = lay(&d);
    let m = markers(&l, 0);
    assert_eq!(m.len(), 1, "{m:?}");
    let (kind, rect, needed, available) = m[0];
    assert_eq!(kind, "textbox");
    assert!(same(rect, frames(&l, id)[0]), "{rect:?} is not the box {:?}", frames(&l, id));
    assert!(needed > available);

    let mut d = Document::from_text("x");
    let id = text_box(&mut d, 0, text("Hi"), 144.0, 9.0);
    let l = lay(&d);
    let shown = l.pages[0].items.iter().any(|it| matches!(it, Placed::Lines { story: StoryRef::Part(s), .. } if *s == id));
    assert!(shown, "the first line stays");
    assert!(markers(&l, 0).is_empty(), "{:?}", markers(&l, 0));
}

/// Text left after the last linked box is shown nowhere: that box is marked. Text that goes on
/// in the next box is not cut off.
#[test]
fn text_left_after_the_last_linked_box_is_marked_there() {
    crate::test_fonts();
    let chain = |last: f32| {
        let mut d = Document::from_text("one\ntwo");
        let a = text_box(&mut d, 0, text(&LONG.repeat(6)), 144.0, 48.0);
        let b = text_box(&mut d, 1, text(""), 144.0, last);
        d.parts.get_mut(&a).unwrap().body.next = Some(b);
        let l = lay(&d);
        (markers(&l, 0), frames(&l, a))
    };
    let (m, boxes) = chain(48.0);
    assert_eq!(boxes.len(), 2);
    assert_eq!(m.len(), 1, "{m:?}");
    assert_eq!(m[0].0, "textbox");
    assert!(same(m[0].1, boxes[1]), "{:?} is not the last box {:?}", m[0].1, boxes[1]);
    assert!(m[0].2 > m[0].3);
    let (m, _) = chain(600.0);
    assert!(m.is_empty(), "all the text shows: {m:?}");
}

/// A box with room for all it holds keeps the marker of a cell inside it that cuts its own text.
#[test]
fn a_text_box_keeps_the_marker_of_a_cell_inside_it() {
    crate::test_fonts();
    let mut d = Document::from_text("x");
    let story =
        vec![Arc::new(Block::Table(exact_table(200.0, 14.0, text(&LONG.repeat(4))))), para_block(Paragraph::with_text("After", Default::default()))];
    text_box(&mut d, 0, story, 300.0, 200.0);
    let m = markers(&lay(&d), 0);
    assert_eq!(m.iter().map(|m| m.0).collect::<Vec<_>>(), ["cell"], "{m:?}");
}

/// On the turned page of a vertical section a box stands upright, and its marker is still its area.
#[test]
fn a_text_boxs_marker_moves_with_it_on_a_turned_page() {
    crate::test_fonts();
    let mut d = Document::from_text("x");
    d.last_section.text_direction = TextDirection::Down;
    let id = text_box(&mut d, 0, text(&LONG.repeat(4)), 144.0, 48.0);
    let l = lay(&d);
    let m = markers(&l, 0);
    assert_eq!(m.len(), 1, "{m:?}");
    assert!(same(m[0].1, frames(&l, id)[0]), "{:?} is not the box {:?}", m[0].1, frames(&l, id));
}

/// The space after a cell's last paragraph is part of its height and shows nothing: a line that
/// fits the exactly tall row is not cut off, whatever follows it. Lines below the row are.
#[test]
fn space_after_the_last_paragraph_of_an_exact_row_is_not_text_cut_off() {
    crate::test_fonts();
    let cell = |s: &str| {
        let mut p = Paragraph::with_text(s, Default::default());
        p.props.space_after = Some(100.0);
        let mut d = Document::new();
        d.body =
            vec![Arc::new(Block::Table(exact_table(200.0, 40.0, vec![para_block(p)]))), para_block(Paragraph::with_text("Body", Default::default()))];
        markers(&lay(&d), 0)
    };
    assert!(cell("Hi").is_empty(), "{:?}", cell("Hi"));
    let m = cell(&LONG.repeat(6));
    assert_eq!(m.len(), 1, "{m:?}");
    assert_eq!(m[0].0, "cell");
    assert!(m[0].2 > m[0].3);
}

/// A row split across pages through a nested, exactly tall cell that cuts its text: the marker
/// goes with the cell's last part, as that part's area.
#[test]
fn a_split_cells_marker_is_its_last_parts_area() {
    use crate::table::{CellPart, RowLayout, split_row};
    crate::test_fonts();
    let l = lay(&Document::from_text("Line"));
    let Some(line) = l.pages[0].items.iter().find(|it| matches!(it, Placed::Lines { .. })).cloned() else { panic!("no line") };
    let mut above_it = line.clone();
    above_it.translate(0.0, -line.vertical_span().0);
    let cell =
        |rect: Rect, table: Vec<u32>| Placed::Cell { rect, covered: false, table: Path(table), row: 0, cell: 0, story: StoryRef::Body, clip: true };
    let inner = Rect::new(0.0, 20.0, 100.0, 100.0);
    let mark = Placed::Overflow { rect: inner, kind: "cell", needed: 150.0, available: 100.0, text: String::new() };
    let row = RowLayout {
        edge: 0.0,
        height: 200.0,
        items: vec![above_it, cell(inner, vec![0, 0, 0, 0]), mark, cell(Rect::new(0.0, 0.0, 100.0, 200.0), vec![0])],
        bottom: 0.0,
        cells: vec![CellPart { top: 0.0, items: 0..4, content: 0..3, end: None, align: None }],
        merge: Default::default(),
    };
    let (above, below) = split_row(&row, 80.0).expect("splits");
    let nested = |r: &RowLayout| -> Vec<Rect> {
        r.items.iter().filter_map(|it| if let Placed::Cell { rect, table, .. } = it { (table.0.len() > 1).then_some(*rect) } else { None }).collect()
    };
    let marks = |r: &RowLayout| -> Vec<Rect> {
        r.items.iter().filter_map(|it| if let Placed::Overflow { rect, .. } = it { Some(*rect) } else { None }).collect()
    };
    assert_eq!((nested(&above).len(), nested(&below).len()), (1, 1), "the cut runs through the nested cell");
    assert!(marks(&above).is_empty(), "{:?}", marks(&above));
    let m = marks(&below);
    assert_eq!(m.len(), 1, "{m:?}");
    assert!(same(m[0], nested(&below)[0]), "{:?} is not the cell's part {:?}", m[0], nested(&below));
}
