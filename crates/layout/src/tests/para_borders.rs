//! Paragraph borders and shading: where the box stands, which paragraphs share one, and the room a
//! line takes (measured in Word's PDFs).

use crate::{DocLayout, Document, LayoutCache, LayoutOptions, Placed, layout};
use wordcraft_doc::props::{Border, Borders, ParaProps, Rgb};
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
