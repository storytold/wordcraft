//! A footer in a document of Word 2007 to Word 2010's layout (compatibility modes 12 to 14) keeps
//! its text where it is beside its own floating objects, which wrap nothing there. An object that
//! would run off the page is moved up to end at the page's edge, and only a top and bottom object
//! starting above the footer's text makes the footer reach higher, up to its top less its distance
//! above (#6805). From Word 2013's layout (mode 15) the text goes below such an object.
//!
//! Measured in Word for Windows 16.0.20625 (Microsoft 365, 64-bit) on synthetic files exported to
//! PDF (A4, Arial 10 pt, single spacing, no paragraph spacing, bottom margin 20 pt, footer 17.3 pt
//! from the edge; a 451.65 x 29.55 pt picture anchored to the footer's paragraph, 31.6 pt from the
//! column; 90 body lines). Without an object the footer line's text runs 814.9–824.9 pt down the
//! page and the body's last line on page 1 is the 65th. At modes 12 and 14 a top and bottom
//! picture set 7.2 pt (or 78 pt) below the paragraph's top leaves the line and the 65 body lines
//! as they are and is drawn at 812.35–841.9, ending at the page's edge; a 14.4 pt distance below it
//! changes nothing. At mode 15 the 7.2 pt picture takes room above the line (783.55–813.1) and the
//! body ends at line 62. Set 40 pt above the paragraph the picture stays there (773.1) and the
//! body ends at line 62 at modes 14 and 15; 15 pt above (798.1), at line 64 at mode 14; 40 pt
//! above with a 14.4 pt distance above, at line 61 at both. A picture set 14 pt down a paragraph
//! with 24 pt space after starts below the text's top (790.9) and takes no room (line 63, as the
//! text alone). With three paragraphs and the picture 6 pt below the second's top, no paragraph
//! moves at mode 14 and the body ends where the text alone puts it. A 60 pt logo with Square,
//! Tight or Through wrap leaves three short footer paragraphs at the margin at mode 14 (moved up
//! to end at the page's edge) and pushes them right of it at mode 15. Mode 11 (Word 2003's layout)
//! places the picture otherwise (12.24 pt above the text's top, the body ending above it) and is
//! not modelled; neither are footer table cells.

use super::{lay, rect_shape, shapes};
use crate::{DocLayout, Placed, StoryRef};
use wordcraft_doc::para::{Anchor, Float, Wrap};
use wordcraft_doc::props::LineSpacing;
use wordcraft_doc::{Document, ParaProps, Paragraph, PartKind, Path, para_block};

const PAGE_H: f32 = 841.89;
const BOX_H: f32 = 29.55;

/// A footer paragraph: its text, the object anchored to it and its space after.
type FooterPara<'a> = (&'a str, Option<Float>, f32);

fn tb(y: f32) -> Float {
    Float { wrap: Wrap::TopAndBottom, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, x: 31.6, y, ..Default::default() }
}

/// An A4 page of `mode` with a full page of body lines and a footer of `paras`; a paragraph's
/// object is the text-box-sized picture, or a 60 pt logo when `logo` is set.
fn page(mode: u32, paras: &[FooterPara], logo: bool) -> DocLayout {
    crate::test_fonts();
    let text: Vec<String> = (1..=90).map(|i| format!("Body line {i}.")).collect();
    let mut d = Document::from_text(&text.join("\n"));
    d.settings.compat_mode = Some(mode);
    // Single spacing, as measured: the leading of multiple spacing may run past the footer's top.
    for i in 0..text.len() {
        let p = d.para_mut(StoryRef::Body, &Path::top(i)).unwrap();
        p.props.line_spacing = Some(LineSpacing::Multiple(1.0));
        p.props.space_after = Some(0.0);
    }
    d.last_section.page_h = PAGE_H;
    d.last_section.footer = 17.3;
    d.last_section.margin_bottom = 20.0;
    let mut blocks = Vec::new();
    for (t, float, after) in paras {
        let mut p = Paragraph::with_text(t, Default::default());
        p.props = ParaProps { space_before: Some(0.0), space_after: Some(*after), ..Default::default() };
        if let Some(float) = float {
            let (w, h) = if logo { (60.0, 60.0) } else { (451.65, BOX_H) };
            p.insert_object(0, rect_shape(w, h, float.clone()), &Default::default()).unwrap();
        }
        blocks.push(para_block(p));
    }
    let id = d.add_part(PartKind::Footer, blocks);
    d.last_section.footers.default = Some(id);
    lay(&d)
}

fn line(mode: u32, float: Option<Float>) -> DocLayout {
    page(mode, &[("Footer line", float, 0.0)], false)
}

/// Where each footer line starts: (x, y).
fn footer_lines(l: &DocLayout) -> Vec<(f32, f32)> {
    l.pages[0]
        .footer
        .iter()
        .filter_map(|i| match i {
            Placed::Lines { x, y, para, l0, .. } => para.lines.get(*l0).map(|li| (x + li.left, *y)),
            _ => None,
        })
        .collect()
}

/// The bottom of the body's last line on the first page.
fn body_bottom(l: &DocLayout) -> f32 {
    l.pages[0]
        .items
        .iter()
        .filter_map(|i| match i {
            Placed::Lines { y, story: StoryRef::Body, para, l0, l1, .. } => crate::page::item_bottom(*y, para, *l0, *l1),
            _ => None,
        })
        .fold(0.0, f32::max)
}

fn footer_shape(l: &DocLayout) -> crate::Rect {
    shapes(&l.pages[0].footer)[0]
}

fn assert_same_lines(a: &DocLayout, b: &DocLayout, what: &str) {
    let (a, b) = (footer_lines(a), footer_lines(b));
    assert_eq!(a.len(), b.len(), "{what}: {a:?} against {b:?}");
    for (&(x, y), &(bx, by)) in a.iter().zip(&b) {
        assert!((x - bx).abs() < 0.5 && (y - by).abs() < 0.5, "{what}: line at ({x}, {y}), ({bx}, {by}) without the object");
    }
}

#[test]
fn legacy_footer_text_stays_and_an_object_below_it_ends_at_the_page_edge() {
    for mode in [12, 14] {
        let plain = line(mode, None);
        for (what, float) in [("7.2 pt down", tb(7.2)), ("78 pt down", tb(78.0)), ("a distance below", Float { dist_bottom: 14.4, ..tb(7.2) })] {
            let l = line(mode, Some(float));
            let what = format!("mode {mode}, {what}");
            assert_same_lines(&l, &plain, &what);
            let r = footer_shape(&l);
            assert!((r.bottom() - PAGE_H).abs() < 0.5, "{what}: object ends at {}", r.bottom());
            assert!((body_bottom(&l) - body_bottom(&plain)).abs() < 0.5, "{what}: body ends at {}, {} without", body_bottom(&l), body_bottom(&plain));
        }
    }
    // Mode 15 keeps the object below the paragraph's top and the body above it.
    let modern = line(15, Some(tb(7.2)));
    assert!(body_bottom(&modern) < footer_shape(&modern).y + 0.5 && body_bottom(&modern) < body_bottom(&line(15, None)) - 5.0);
}

#[test]
fn legacy_footer_object_set_above_the_text_takes_room_up_to_its_top() {
    let plain = line(14, None);
    let text_top = footer_lines(&plain)[0].1;
    for (what, float, above) in
        [("40 pt up", tb(-40.0), 0.0), ("15 pt up", tb(-15.0), 0.0), ("40 pt up, 14.4 pt distance", Float { dist_top: 14.4, ..tb(-40.0) }, 14.4)]
    {
        let l = line(14, Some(float));
        assert_same_lines(&l, &plain, what);
        let r = footer_shape(&l);
        assert!(r.y < text_top, "{what}: object at {}", r.y);
        // The body ends above the object and its distance, and lower down without it.
        assert!(body_bottom(&l) <= r.y - above + 0.5, "{what}: body ends at {}, object at {}", body_bottom(&l), r.y);
        assert!(body_bottom(&l) < body_bottom(&plain) - 0.5, "{what}: body ends at {}", body_bottom(&l));
    }
}

#[test]
fn legacy_footer_object_starting_below_the_text_top_takes_no_room() {
    // In the space after the footer's only paragraph.
    let spaced = |float| page(14, &[("Footer line", float, 24.0)], false);
    let (plain, with) = (spaced(None), spaced(Some(tb(14.0))));
    assert_same_lines(&with, &plain, "space after");
    assert!(
        (body_bottom(&with) - body_bottom(&plain)).abs() < 0.5,
        "space after: body ends at {}, {} without",
        body_bottom(&with),
        body_bottom(&plain)
    );
    // Anchored in the second of three paragraphs.
    let three = |float| page(14, &[("First paragraph", None, 0.0), ("Second paragraph", float, 0.0), ("Third paragraph", None, 0.0)], false);
    let (plain, with) = (three(None), three(Some(tb(6.0))));
    assert_same_lines(&with, &plain, "three paragraphs");
    assert!(
        (body_bottom(&with) - body_bottom(&plain)).abs() < 0.5,
        "three paragraphs: body ends at {}, {} without",
        body_bottom(&with),
        body_bottom(&plain)
    );
}

#[test]
fn mode_14_footer_text_ignores_a_logo_with_square_tight_or_through_wrap() {
    let three = |mode, float| page(mode, &[("First", float, 0.0), ("Second", None, 0.0), ("Third", None, 0.0)], true);
    for wrap in [Wrap::Square, Wrap::Tight, Wrap::Through] {
        let float = Float { wrap, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, ..Default::default() };
        let l = three(14, Some(float.clone()));
        assert_same_lines(&l, &three(14, None), &format!("{wrap:?}"));
        assert!(footer_shape(&l).bottom() <= PAGE_H + 0.5, "{wrap:?}: logo ends at {}", footer_shape(&l).bottom());
        let modern = three(15, Some(float));
        assert!(footer_lines(&modern).iter().all(|(x, _)| *x > footer_lines(&l)[0].0 + 59.5), "{wrap:?}: mode 15 lines {:?}", footer_lines(&modern));
    }
}

#[test]
fn legacy_footer_page_or_margin_object_set_above_the_text_takes_room() {
    let plain = line(14, None);
    let text_top = footer_lines(&plain)[0].1;
    // Default `margin_top` is 72 pt, so `Margin` at 708 pt lands at 780 pt down the page, and
    // `BottomMargin` with `margin_bottom = 20 pt` at -50 pt lands at 771.89 pt.
    for (what, float, above) in [
        ("page, 780 pt", Float { v_rel: Anchor::Page, ..tb(780.0) }, 0.0),
        ("page, 780 pt, 14.4 pt distance", Float { v_rel: Anchor::Page, dist_top: 14.4, ..tb(780.0) }, 14.4),
        ("margin, 708 pt", Float { v_rel: Anchor::Margin, ..tb(708.0) }, 0.0),
        ("bottom margin, -50 pt", Float { v_rel: Anchor::BottomMargin, ..tb(-50.0) }, 0.0),
    ] {
        let l = line(14, Some(float));
        assert_same_lines(&l, &plain, what);
        let r = footer_shape(&l);
        assert!(r.y < text_top, "{what}: object at {}", r.y);
        assert!(body_bottom(&l) <= r.y - above + 0.5, "{what}: body ends at {}, object at {}", body_bottom(&l), r.y);
        assert!(body_bottom(&l) < body_bottom(&plain) - 0.5, "{what}: body ends at {}", body_bottom(&l));
    }
}

#[test]
fn page_anchored_footer_table_does_not_advance_body_list_counters() {
    use crate::Arc;
    use wordcraft_doc::props::{NumRef, TableFloat};
    use wordcraft_doc::{Block, ListKind, Table};

    crate::test_fonts();
    let mut d = Document::from_text("First\nSecond");
    let num = Arc::make_mut(&mut d.numbering).add_list(ListKind::Numbered);
    for i in 0..2 {
        d.para_mut(StoryRef::Body, &Path::top(i)).unwrap().props.numbering = Some(NumRef { num, level: 0 });
    }
    let mut p = Paragraph::with_text("Footer item", Default::default());
    p.props.numbering = Some(NumRef { num, level: 0 });
    let mut t = Table::new(1, 1, 200.0);
    t.props.float = Some(TableFloat { h_rel: Anchor::Page, v_rel: Anchor::Page, x: 72.0, y: 760.0, ..Default::default() });
    t.rows[0].cells[0].blocks = vec![para_block(p)];
    let id = d.add_part(PartKind::Footer, vec![Arc::new(Block::Table(t))]);
    d.last_section.footers.default = Some(id);
    let l = lay(&d);
    let labels: Vec<&str> = l.pages[0]
        .items
        .iter()
        .filter_map(|item| match item {
            Placed::Lines { story: StoryRef::Body, para, l0: 0, .. } => para.label.as_ref().map(|label| label.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(labels, ["1.", "2."]);
}

#[test]
fn footer_equation_does_not_shift_body_equation_numbers() {
    use crate::Arc;
    use crate::math::MItem;
    use wordcraft_doc::math::{Math, parse_linear};
    use wordcraft_doc::props::TableFloat;
    use wordcraft_doc::{Block, InlineObject, Table};

    let eq_para = || {
        let mut p = Paragraph::new();
        p.insert_object(
            0,
            InlineObject::Equation { linear: "a=b#".into(), display: true, math: Math { nodes: parse_linear("a=b#"), ..Default::default() } },
            &Default::default(),
        )
        .unwrap();
        p
    };

    crate::test_fonts();
    let mut d = Document::from_text("Body");
    d.body.push(para_block(eq_para()));
    let mut t = Table::new(1, 1, 200.0);
    t.props.float = Some(TableFloat { h_rel: Anchor::Page, v_rel: Anchor::Page, x: 72.0, y: 760.0, ..Default::default() });
    t.rows[0].cells[0].blocks = vec![para_block(eq_para())];
    let id = d.add_part(PartKind::Footer, vec![para_block(eq_para()), Arc::new(Block::Table(t))]);
    d.last_section.footers.default = Some(id);
    let l = lay(&d);
    let numbers: Vec<String> = l.pages[0]
        .items
        .iter()
        .filter_map(|item| match item {
            Placed::Lines { story: StoryRef::Body, para, l0: 0, .. } => Some(para),
            _ => None,
        })
        .flat_map(|para| para.maths.iter())
        .filter_map(|(_, m)| {
            let all: String = m.items.iter().filter_map(|it| if let MItem::Glyphs { text, .. } = it { Some(text.as_str()) } else { None }).collect();
            all.rfind('(').map(|at| all[at..].to_string())
        })
        .collect();
    assert_eq!(numbers, ["(1)"]);
}
