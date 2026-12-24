//! Turned drawings in a table row that breaks across pages. Word leaves a drawing on the page of
//! its anchor, cut off at the edge of the paper, whatever its turn (measured in Word for Windows
//! 16.0.20625, modes 14 and 15, with these tables: lines of exactly 20 pt, pictures and shapes).
use super::*;
use wordcraft_doc::para::{Anchor, Float, GroupChild, Wrap};
use wordcraft_doc::props::{LineSpacing, Rgb};
use wordcraft_doc::{Row, para_block};

/// A row of `n` lines of exactly 20 pt, a paragraph each.
pub(super) fn row(label: &str, n: usize) -> Row {
    let mut t = Table::new(1, 1, 400.0);
    t.rows[0].cells[0].blocks = (1..=n)
        .map(|i| {
            let mut p = Paragraph::with_text(&format!("{label}{i}"), Default::default());
            p.props.space_before = Some(0.0);
            p.props.space_after = Some(0.0);
            p.props.widow_control = Some(false);
            p.props.line_spacing = Some(LineSpacing::Exactly(20.0));
            para_block(p)
        })
        .collect();
    t.rows.remove(0)
}

/// A table that starts the page (648 pt of text on 792 pt paper, the body 72 pt down).
pub(super) fn table(mode: u32, rows: Vec<Row>) -> Document {
    let mut d = Document::from_text("");
    d.settings.compat_mode = Some(mode);
    let mut t = Table::new(1, 1, 400.0);
    t.rows = rows;
    d.body.insert(0, Arc::new(Block::Table(t)));
    d
}

/// Five header lines above a "can't split" row of 28 lines, 12 pt more than fits under them.
/// Before Word 2013 layout Word lets such a row run into the bottom margin.
pub(super) fn under_header(mode: u32) -> Document {
    let mut header = row("H", 5);
    header.props.header = true;
    let mut body = row("B", 28);
    body.props.cant_split = true;
    table(mode, vec![header, body])
}

/// Line `line` of the table's last row.
pub(super) fn at(d: &Document, line: u32) -> Pos {
    let Some(Block::Table(t)) = d.body.first().map(|b| &**b) else { panic!() };
    Pos { story: StoryRef::Body, path: Path(vec![0, t.rows.len() as u32 - 1, 0, line]), off: 0 }
}

/// In front of the text, `y` below its paragraph's top.
pub(super) fn turned(y: f32, rot: f32) -> Float {
    Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, x: 40.0, y, rot, ..Default::default() }
}

fn with(mut d: Document, obj: InlineObject) -> DocLayout {
    let pos = at(&d, 0);
    d.insert_object(&pos, obj, &Default::default()).unwrap();
    lay(&d)
}

/// The page and turned bounds of everything drawn, and of the objects' own areas last.
fn drawn(l: &DocLayout) -> Vec<(usize, Rect)> {
    let of = |objects: bool| {
        l.pages.iter().enumerate().flat_map(move |(n, pg)| {
            pg.items.iter().filter_map(move |it| match it {
                Placed::Image { rect, spin, .. }
                | Placed::Shape { rect, spin, .. }
                | Placed::Graphic { rect, spin, .. }
                | Placed::Clip { rect, spin, .. }
                    if !objects =>
                {
                    Some((n, spin.bounds(*rect)))
                }
                Placed::Object { rect, spin, .. } if objects => Some((n, spin.bounds(*rect))),
                _ => None,
            })
        })
    };
    of(false).chain(of(true)).collect()
}

/// The page of the line that says `text`.
fn page_of(d: &Document, l: &DocLayout, text: &str) -> usize {
    let on = |pg: &Page| {
        pg.items.iter().any(|it| matches!(it, Placed::Lines { story, path, .. } if d.para(*story, path).is_some_and(|p| p.text.contains(text))))
    };
    l.pages.iter().position(on).unwrap()
}

pub(super) fn image(w: f32, h: f32, float: Float) -> InlineObject {
    InlineObject::Image { media: "m".into(), w, h, alt: String::new(), float, crop: [0.0; 4], ole: None, fx: Default::default() }
}

fn graphic(w: f32, h: f32, float: Float) -> InlineObject {
    InlineObject::Graphic { w, h, alt: String::new(), float, graphic: Arc::new(Default::default()) }
}

/// Two shapes side by side, in a group or a Drawing Canvas.
fn group(w: f32, h: f32, float: Float, canvas: bool) -> InlineObject {
    let member = |x: f32| GroupChild { x, y: 0.0, obj: picture(w / 2.0, h, Float::default()) };
    InlineObject::Group { w, h, float, ch_w: w, ch_h: h, children: vec![member(0.0), member(w / 2.0)], canvas: canvas.then(Default::default) }
}

/// Before Word 2013 layout a "can't split" row breaks here where Word runs it off the paper, so
/// that all of it can be seen. A drawing whose frame ends above the break but that is drawn past
/// the paper once turned goes on to the next page, onto it as a whole.
#[test]
fn a_row_broken_to_stay_on_the_paper_takes_its_turned_drawings_along() {
    let flipped = Float { flip_h: true, flip_v: true, ..turned(480.0, 90.0) };
    let cases = [
        ("shape", picture(300.0, 50.0, turned(480.0, 90.0))),
        ("picture", image(300.0, 50.0, turned(480.0, 90.0))),
        ("chart", graphic(300.0, 50.0, turned(480.0, 270.0))),
        ("group", group(300.0, 50.0, turned(480.0, 90.0), false)),
        ("canvas", group(300.0, 50.0, turned(480.0, 90.0), true)),
        ("flipped", picture(300.0, 50.0, flipped)),
        ("45 degrees", picture(300.0, 50.0, turned(480.0, 45.0))),
        ("20 degrees", picture(700.0, 50.0, turned(480.0, 20.0))),
    ];
    for (name, obj) in cases {
        let l = with(under_header(14), obj);
        let on = drawn(&l);
        let page = on.last().unwrap().0;
        assert!(on.iter().all(|(n, b)| *n == page && b.y >= 71.9 && b.bottom() <= 792.01), "{name}: {on:?}");
        let lines = l.pages.iter().flat_map(|p| &p.items).filter(|it| matches!(it, Placed::Lines { path, .. } if path.0.get(1) == Some(&1))).count();
        assert_eq!(lines, 28, "{name}");
    }
}

/// Turned, a drawing goes where an unturned one drawn in the same place goes.
#[test]
fn a_turned_drawing_breaks_like_an_unturned_one_drawn_in_the_same_place() {
    let wide = with(under_header(14), picture(300.0, 50.0, turned(480.0, 90.0)));
    let tall = with(under_header(14), picture(50.0, 300.0, Float { x: 165.0, ..turned(355.0, 0.0) }));
    let (wide, tall) = (drawn(&wide), drawn(&tall));
    assert_eq!(wide.len(), tall.len());
    for ((n, a), (m, b)) in wide.iter().zip(&tall) {
        assert!(n == m && (a.x - b.x).abs() < 0.01 && (a.y - b.y).abs() < 0.01 && (a.h - b.h).abs() < 0.01, "{wide:?} {tall:?}");
    }
}

/// Where Word breaks the row itself, in either layout, the drawing stays on its anchor's page: in
/// the bottom margin, off the paper, or well above the break though its unturned frame isn't.
#[test]
fn a_turned_drawing_stays_with_its_anchor_where_word_breaks_the_row() {
    for mode in [14, 15] {
        // (width, height, y, angle) and Word's top and bottom on page 1.
        for (w, h, y, rot, top, bottom) in [
            (150.0, 50.0, 560.0, 90.0, 582.0, 732.0),
            (300.0, 50.0, 590.0, 90.0, 537.0, 837.0),
            (300.0, 50.0, 590.0, 10.0, 636.0, 738.0),
            (50.0, 300.0, 350.0, 90.0, 547.0, 597.0),
        ] {
            for obj in [picture(w, h, turned(y, rot)), image(w, h, turned(y, rot))] {
                let on = drawn(&with(table(mode, vec![row("B", 40)]), obj));
                assert_eq!(on.len(), 2);
                for (n, b) in &on {
                    assert!(*n == 0 && (b.y - top).abs() < 1.5 && (b.bottom() - bottom).abs() < 1.5, "{mode} {w}x{h} at {y}, {rot}: {on:?}");
                }
            }
        }
    }
}

/// One that goes on to the next page is wholly on it, not drawn above the top of its cell.
#[test]
fn a_turned_drawing_that_goes_on_starts_below_the_top_of_its_cell() {
    for mode in [14, 15] {
        let on = drawn(&with(table(mode, vec![row("B", 40)]), picture(300.0, 50.0, turned(610.0, 90.0))));
        assert!(on.iter().all(|(n, b)| *n == 1 && b.y >= 71.9), "{mode}: {on:?}");
    }
}

/// Too tall for any page once turned, it stays, and is there once.
#[test]
fn a_drawing_taller_than_a_page_once_turned_stays() {
    for mode in [14, 15] {
        for d in [under_header(mode), table(mode, vec![row("B", 40)])] {
            let l = with(d, picture(900.0, 50.0, turned(400.0, 90.0)));
            assert!(l.pages.len() <= 4, "{} pages", l.pages.len());
            let on = drawn(&l);
            assert_eq!(on.len(), 2, "{on:?}");
            assert_eq!(on[0].0, on[1].0, "{on:?}");
        }
        for y in [0.0, 200.0] {
            let l = with(under_header(mode), picture(5000.0, 50.0, turned(y, 90.0)));
            assert!(l.pages.len() <= 4 && drawn(&l).len() == 2, "{} pages", l.pages.len());
        }
    }
}

/// A turned text box is drawn with its text: both go on, with the text's shading.
#[test]
fn a_turned_text_box_goes_on_with_its_text() {
    for grouped in [false, true] {
        let mut d = under_header(14);
        let pos = at(&d, 0);
        let id = if grouped {
            let mut other = Document::from_text("");
            text_box(&mut other, 0, "x", 300.0, 50.0, Float::default());
            let Some(Block::Para(p)) = other.body.first().map(|b| &**b) else { panic!() };
            let mut member = p.objects[0].clone();
            let id = d.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Boxed", Default::default()))]);
            if let InlineObject::Shape { story, .. } = &mut member {
                *story = Some(id);
            }
            let children = vec![GroupChild { x: 0.0, y: 0.0, obj: member }];
            let g = InlineObject::Group { w: 300.0, h: 50.0, float: turned(480.0, 90.0), ch_w: 300.0, ch_h: 50.0, children, canvas: None };
            d.insert_object(&pos, g, &Default::default()).unwrap();
            id
        } else {
            text_box_at(&mut d, &pos, "Boxed", 300.0, 50.0, turned(480.0, 90.0))
        };
        let red = Rgb::parse("C80A0A").unwrap();
        if let Some(Block::Para(p)) = d.parts.get_mut(&id).and_then(|p| p.blocks.first_mut()).map(Arc::make_mut) {
            p.props.shading = Some(red);
        }
        let l = lay(&d);
        let on = drawn(&l);
        let page = on.last().unwrap().0;
        assert!(on.iter().all(|(n, b)| *n == page && b.bottom() <= 792.01), "{grouped}: {on:?}");
        assert_eq!(page_of(&d, &l, "Boxed"), page, "{grouped}");
        let shaded: Vec<usize> = l
            .pages
            .iter()
            .enumerate()
            .flat_map(|(n, p)| p.items.iter().filter(|it| matches!(it, Placed::Fill { color, .. } if *color == red)).map(move |_| n))
            .collect();
        assert_eq!(shaded, [page], "{grouped}");
    }
}

/// A turned picture in line with the text is on its line's page, where it is drawn: a click there
/// finds it. Word (modes 14 and 15) breaks the row above the line when its turned height doesn't
/// fit.
#[test]
fn a_turned_picture_in_line_is_found_where_its_line_is() {
    for mode in [14, 15] {
        // Lines 1 to 22 end at 440 pt; the picture's line, 300 pt high, passes 648 pt. Its
        // unturned frame would end at about 615 pt.
        let mut d = table(mode, vec![row("B", 40)]);
        let pos = at(&d, 22);
        let Some(Block::Table(t)) = d.body.first_mut().map(Arc::make_mut) else { panic!() };
        let Block::Para(p) = Arc::make_mut(&mut t.rows[0].cells[0].blocks[22]) else { panic!() };
        p.props.line_spacing = None;
        d.insert_object(&pos, image(300.0, 50.0, Float { rot: 90.0, ..Default::default() }), &Default::default()).unwrap();
        let l = lay(&d);
        assert_eq!(page_of(&d, &l, "B22"), 0);
        assert_eq!(page_of(&d, &l, "B23"), 1);
        let on = drawn(&l);
        assert_eq!(on.len(), 1, "{on:?}");
        assert!(on[0].0 == 1 && (on[0].1.y - 72.0).abs() < 1.0, "{mode}: {on:?}");
    }
}
