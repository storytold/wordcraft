//! Paragraph borders and shading: where the box stands, which paragraphs share one, and the room a
//! line takes (measured in Word's PDFs).

use crate::{DocLayout, Document, LayoutCache, LayoutOptions, Placed, layout};
use wordcraft_doc::props::{Border, BorderStyle, Borders, ParaProps, Rgb};
use wordcraft_geom::Rect;

const BLUE: Rgb = Rgb(0, 0, 0xC0);

fn line(width: f32) -> Border {
    Border { color: Some(BLUE), space: 1.0, ..Border::single(width) }
}

/// Lays out one paragraph per item of `props`.
fn lay(props: &[ParaProps]) -> DocLayout {
    lay_in(false, props)
}

fn lay_in(odf: bool, props: &[ParaProps]) -> DocLayout {
    crate::test_fonts();
    let mut d = Document::from_text(&vec!["Text"; props.len()].join("\n"));
    d.settings.odf = odf.then(Default::default);
    for (i, p) in props.iter().enumerate() {
        d.para_mut(crate::StoryRef::Body, &crate::Path::top(i)).unwrap().props = p.clone();
    }
    layout(&d, &mut LayoutCache::new(), &LayoutOptions::default())
}

/// The blue rules, as boxes (left, right, top and bottom edges of the ink).
fn rules(l: &DocLayout) -> Vec<Rect> {
    let rule = |i: &Placed| match i {
        Placed::Rule { x0, y0, x1, y1, border } if border.color == Some(BLUE) => {
            let h = border.width / 2.0;
            let (dx, dy) = if x0 == x1 { (h, 0.0) } else { (0.0, h) };
            Some(Rect::new(x0 - dx, y0 - dy, x1 - x0 + 2.0 * dx, y1 - y0 + 2.0 * dy))
        }
        _ => None,
    };
    l.pages[0].items.iter().filter_map(rule).collect()
}

fn text_top(l: &DocLayout, i: usize) -> f32 {
    l.caret(&wordcraft_doc::Pos::body(i, 0)).unwrap().top
}

/// Word draws shading and top and bottom lines a little out past the text on both sides, by the
/// same amount whatever the line's width; side lines stand their distance from the text further out,
/// and the lines meet at the corners.
#[test]
fn a_paragraphs_box_stands_out_past_its_text() {
    let page = Document::from_text("").last_section;
    let (left, right) = (page.margin_left, page.page_w - page.margin_right);
    let under = |w: f32| ParaProps { borders: Some(Borders { bottom: Some(line(w)), ..Default::default() }), ..Default::default() };
    let (thin, thick) = (rules(&lay(&[under(0.5)]))[0], rules(&lay(&[under(3.0)]))[0]);
    assert!(thin.x < left && thin.right() > right, "{thin:?}");
    assert!((thin.x - thick.x).abs() < 0.01 && (thin.right() - thick.right()).abs() < 0.01, "{thin:?} {thick:?}");

    let shaded = lay(&[ParaProps { shading: Some(BLUE), ..Default::default() }]);
    let fill = shaded.pages[0].items.iter().find_map(|i| if let Placed::Fill { rect, .. } = i { Some(*rect) } else { None }).unwrap();
    assert!((fill.x - thin.x).abs() < 0.01 && (fill.right() - thin.right()).abs() < 0.01, "{fill:?} {thin:?}");

    let boxed = rules(&lay(&[ParaProps { borders: Some(Borders::box_(line(2.0))), ..Default::default() }]));
    let [top, bottom, l, r] = boxed[..] else { panic!("{boxed:?}") };
    assert!((l.right() - (thin.x - 1.0)).abs() < 0.01 && (r.x - (thin.right() + 1.0)).abs() < 0.01, "{boxed:?}");
    for t in [top, bottom] {
        assert!((t.x - l.x).abs() < 0.01 && (t.right() - r.right()).abs() < 0.01, "{boxed:?}");
    }
    assert!((l.y - top.y).abs() < 0.01 && (l.bottom() - bottom.bottom()).abs() < 0.01, "{boxed:?}");
}

/// The size of a double line is each of its two lines', with a gap as wide between them. In an ODF
/// document it is the whole line's.
#[test]
fn a_double_border_takes_the_room_of_its_lines_and_gap() {
    let next = |odf: bool, style: BorderStyle, width: f32| {
        let b = Border { style, ..line(width) };
        let l =
            lay_in(odf, &[ParaProps { borders: Some(Borders { bottom: Some(b), ..Default::default() }), ..Default::default() }, Default::default()]);
        text_top(&l, 1)
    };
    assert!((next(false, BorderStyle::Double, 1.5) - next(false, BorderStyle::Single, 4.5)).abs() < 0.01);
    assert!((next(true, BorderStyle::Double, 4.5) - next(true, BorderStyle::Single, 4.5)).abs() < 0.01);
}

/// ODF's shading and lines take in the padding of a side without a line (XSL's box model).
#[test]
fn an_odf_paragraphs_box_takes_in_its_padding() {
    let page = Document::from_text("").last_section;
    let padding = Border { space: 12.0, ..Default::default() };
    let p = ParaProps {
        shading: Some(Rgb(0xEE, 0xEE, 0)),
        borders: Some(Borders { top: Some(line(1.0)), left: Some(padding), ..Default::default() }),
        ..Default::default()
    };
    let l = lay_in(true, &[p]);
    let fill = l.pages[0].items.iter().find_map(|i| if let Placed::Fill { rect, .. } = i { Some(*rect) } else { None }).unwrap();
    let top = rules(&l)[0];
    assert!((fill.x - page.margin_left).abs() < 0.01 && (top.x - page.margin_left).abs() < 0.01, "{fill:?} {top:?}");
    assert!(l.caret(&wordcraft_doc::Pos::body(0, 0)).unwrap().x > fill.x + 11.0);
}

/// A page border with no line to meet at a corner runs on by half its width there.
#[test]
fn a_page_border_runs_on_where_a_side_is_missing() {
    crate::test_fonts();
    let mut d = Document::from_text("Text");
    let mut start = |width: f32| {
        d.last_section.page_borders = Some(Borders { top: Some(line(width)), ..Default::default() });
        rules(&layout(&d, &mut LayoutCache::new(), &LayoutOptions::default()))[0].x
    };
    assert!((start(1.0) - start(3.0) - 1.0).abs() < 0.01);
}

/// The top and bottom lines of a double box reach out as far as the ink of its side lines, round a
/// page, a table and characters, drawn from each line's width: ODF gives the whole border's.
/// Thin ones too, whose lines are drawn wider than they are.
#[test]
fn double_boxes_close_at_their_corners() {
    use crate::display::{DisplayOptions, Draw, Stroke, page_display};
    crate::test_fonts();
    for size in [1.5, 0.5] {
        let double = Border { style: BorderStyle::Double, ..line(size) };
        let on_page = |d: &mut Document| d.last_section.page_borders = Some(Borders::box_(double));
        let on_table = |d: &mut Document| {
            let mut t = wordcraft_doc::Table::new(1, 1, 200.0);
            t.props.style = None;
            t.props.borders = Some(Borders::box_(double));
            d.insert_block(crate::StoryRef::Body, &crate::Path::top(1), wordcraft_doc::Block::Table(t)).unwrap();
        };
        let on_text = |d: &mut Document| {
            d.format_range(&wordcraft_doc::Pos::body(0, 0), &wordcraft_doc::Pos::body(0, 4), &|c| c.border = Some(double)).unwrap();
        };
        let boxes: [(&str, &dyn Fn(&mut Document)); 3] = [("page", &on_page), ("table", &on_table), ("text", &on_text)];
        for (what, border) in boxes {
            for odf in [false, true] {
                let mut d = Document::from_text("Text\nAfter");
                d.settings.odf = odf.then(Default::default);
                border(&mut d);
                let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
                // The left ends of the level lines and of the upright ones' ink.
                let (mut level, mut upright) = (f32::MAX, f32::MAX);
                for i in page_display(&d, &l.pages[0], &DisplayOptions::default()) {
                    if let Draw::Line { x0, x1, width, stroke: Stroke::BorderDouble, .. } = i {
                        assert!((width - (size / if odf { 3.0 } else { 1.0 }).max(0.25)).abs() < 0.01, "{what}, {size} pt, ODF {odf}: {width}");
                        if x0 == x1 { upright = upright.min(x0 - 1.5 * width) } else { level = level.min(x0) }
                    }
                }
                assert!(level < f32::MAX && (level - upright).abs() < 0.01, "{what}, {size} pt, ODF {odf}: {level} {upright}");
            }
        }
    }
}

/// A page break in a text frame starts no page, as in a table cell.
#[test]
fn a_page_break_in_a_text_frame_starts_no_page() {
    crate::test_fonts();
    let mut d = Document::from_text("Before\nFramed\u{C}\nAfter");
    let pages = |d: &Document| layout(d, &mut LayoutCache::new(), &LayoutOptions::default()).pages.len();
    assert_eq!(pages(&d), 2, "outside a frame it does");
    let frame = wordcraft_doc::props::TextFrame { w: Some(100.0), ..Default::default() };
    d.para_mut(crate::StoryRef::Body, &crate::Path::top(1)).unwrap().props.frame = Some(frame);
    assert_eq!(pages(&d), 1);
}

/// Nor does it end a keep-with-next chain: one too long for a page is measured from its start, so
/// it breaks at the page bottom instead of moving over from the frame on.
#[test]
fn a_page_break_in_a_text_frame_ends_no_keep_with_next_chain() {
    crate::test_fonts();
    let pages = |framed: &str| -> Vec<usize> {
        let mut d = Document::from_text(&format!("{framed}\nKept\nKept\nKept\nKept\nLast"));
        d.last_section.page_h = d.last_section.margin_top + d.last_section.margin_bottom + 100.0;
        for i in 0..6 {
            let frame = (i == 0).then(|| wordcraft_doc::props::TextFrame { w: Some(100.0), ..Default::default() });
            let height = wordcraft_doc::props::LineSpacing::Exactly(20.0);
            let p = ParaProps {
                space_before: Some(0.0),
                space_after: Some(0.0),
                line_spacing: Some(height),
                keep_next: Some(i < 5),
                frame,
                ..Default::default()
            };
            d.para_mut(crate::StoryRef::Body, &crate::Path::top(i)).unwrap().props = p;
        }
        let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
        (0..6).map(|k| l.caret(&wordcraft_doc::Pos::body(k, 0)).unwrap().page).collect()
    };
    let plain = pages("Framed");
    assert_eq!(plain[1], plain[0], "{plain:?}");
    assert_eq!(pages("Framed\u{C}"), plain);
}
