//! An empty paragraph at the top of a page, with space before, anchoring a floating object as
//! tall as the page's text: the object wraps its line below the page, and the paragraph stays on
//! its page instead of leaving that page blank (#7468).

use super::{lay, rect_shape};
use crate::page::item_bottom;
use crate::{DocLayout, Placed, StoryRef};
use wordcraft_doc::para::{Anchor, Float, Wrap};
use wordcraft_doc::props::{Border, Borders};
use wordcraft_doc::{Document, Paragraph, para_block};

/// The page body block `block`'s lines are on.
fn page_of(l: &DocLayout, block: u32) -> usize {
    l.pages
        .iter()
        .position(|pg| pg.items.iter().any(|i| matches!(i, Placed::Lines { story: StoryRef::Body, path, .. } if path.0 == [block])))
        .unwrap_or_else(|| panic!("no lines laid out for body block {block}"))
}

/// The top and bottom of body block `block`'s lines on `page`.
fn line_bounds_on(l: &DocLayout, page: usize, block: u32) -> (f32, f32) {
    l.pages[page]
        .items
        .iter()
        .find_map(|i| match i {
            Placed::Lines { story: StoryRef::Body, path, y, para, l0, l1, .. } if path.0 == [block] => {
                Some((*y, item_bottom(*y, para, *l0, *l1).expect("non-empty placed lines")))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no lines for body block {block} on page {page}"))
}

/// An empty paragraph with `before` space before, anchoring a floating shape as wide and as tall
/// as the text area, then a paragraph of text.
fn document(before: f32) -> Document {
    let mut d = Document::new();
    let (w, h) = (d.last_section.text_width(), d.last_section.text_height());
    let mut p = Paragraph::new();
    p.props.space_before = Some(before);
    let f = Float { wrap: Wrap::Square, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, ..Default::default() };
    p.insert_object(0, rect_shape(w, h, f), &Default::default()).unwrap();
    d.body = vec![para_block(p), para_block(Paragraph::with_text("After", Default::default()))];
    d
}

#[test]
fn space_before_does_not_push_a_page_top_float_anchor_onto_a_new_page() {
    let (spaced, plain) = (lay(&document(36.0)), lay(&document(0.0)));
    assert_eq!(page_of(&spaced, 0), 0, "the anchor paragraph left the first page blank");
    assert_eq!(spaced.pages.len(), plain.pages.len(), "the space before added a page");
}

#[test]
fn space_before_at_page_top_preserves_widow_orphan_control() {
    crate::test_fonts();
    // Default text height is 648 pt. A 3-line paragraph with a large space_before at page 0 top
    // so only 1 line (orphan) or 2 lines (leaving 1 widow) fit on page 0 must move whole to page 1
    // where space_before is dropped.
    for (label, before) in [("orphan-1-of-3", 625.0), ("widow-2-of-3", 610.0)] {
        let mut d = Document::new();
        let mut p = Paragraph::with_text("Line one.\nLine two.\nLine three.", Default::default());
        p.props.space_before = Some(before);
        d.body = vec![para_block(p)];
        let l = lay(&d);
        assert_eq!(l.pages.len(), 2, "{label}: {l:?}");
        assert_eq!(page_of(&l, 0), 1, "{label}: all lines move together to page 1");
    }

    // Space-before larger than the text height on a 1-line paragraph also moves to page 1
    // instead of overflowing below the bottom margin on page 0.
    let mut d = Document::new();
    let mut p = Paragraph::with_text("Single line.", Default::default());
    p.props.space_before = Some(d.last_section.text_height() + 40.0);
    d.body = vec![para_block(p)];
    let l = lay(&d);
    assert_eq!(page_of(&l, 0), 1, "single line with oversized space_before moves to page 1");
}

#[test]
fn space_before_at_page_top_moves_bordered_single_line() {
    crate::test_fonts();
    let mut d = Document::new();
    let text_h = d.last_section.text_height();
    let margin_bottom = d.last_section.page_h - d.last_section.margin_bottom;
    let mut p = Paragraph::with_text("Bordered line.", Default::default());
    p.props.borders = Some(Borders { top: Some(Border { space: 4.0, ..Border::single(2.0) }), ..Default::default() });
    p.props.space_before = Some(text_h - 5.0);
    d.body = vec![para_block(p)];
    let l = lay(&d);
    assert_eq!(page_of(&l, 0), 1, "bordered single line moves to page 1 when space_before pushes it past bottom");
    let (_, bottom) = line_bounds_on(&l, 1, 0);
    assert!(bottom <= margin_bottom + 0.01, "emitted line bottom {bottom} exceeds margin {margin_bottom}");
}

#[test]
fn space_before_at_page_top_moves_short_top_and_bottom_float_para() {
    crate::test_fonts();
    for (label, float_h, before_fn) in
        [("in-space-band", 20.0, (|h: f32| h - 10.0) as fn(f32) -> f32), ("near-bottom", 612.0, (|_: f32| 40.0) as fn(f32) -> f32)]
    {
        let mut d = Document::new();
        let text_h = d.last_section.text_height();
        let margin_bottom = d.last_section.page_h - d.last_section.margin_bottom;
        let mut p = Paragraph::with_text("After short TopAndBottom float.", Default::default());
        p.props.space_before = Some(before_fn(text_h));
        let f = Float { wrap: Wrap::TopAndBottom, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, ..Default::default() };
        p.insert_object(0, rect_shape(100.0, float_h, f), &Default::default()).unwrap();
        d.body = vec![para_block(p)];
        let l = lay(&d);
        assert_eq!(page_of(&l, 0), 1, "{label}: short TopAndBottom float para must move to page 1");
        let (_, bottom) = line_bounds_on(&l, 1, 0);
        assert!(bottom <= margin_bottom + 0.01, "{label}: line bottom {bottom} exceeds margin {margin_bottom}");
    }
}

#[test]
fn space_before_at_page_top_keeps_oversized_inline_object() {
    crate::test_fonts();
    let mut d = Document::new();
    let text_h = d.last_section.text_height();
    let mut p = Paragraph::new();
    p.props.space_before = Some(36.0);
    p.insert_object(0, rect_shape(100.0, text_h + 40.0, Float::default()), &Default::default()).unwrap();
    d.body = vec![para_block(p)];
    let l = lay(&d);
    assert_eq!(page_of(&l, 0), 0, "tall inline line must stay on page 0 instead of leaving it blank");
    assert_eq!(l.pages.len(), 1, "oversized inline object should not leave a blank page");
}
