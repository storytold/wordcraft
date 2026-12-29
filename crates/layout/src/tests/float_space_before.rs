//! An empty paragraph at the top of a page, with space before, anchoring a floating object as
//! tall as the page's text: the object wraps its line below the page, and the paragraph stays on
//! its page instead of leaving that page blank (#7468).

use super::{lay, rect_shape};
use crate::{DocLayout, Placed, StoryRef};
use wordcraft_doc::para::{Anchor, Float, Wrap};
use wordcraft_doc::{Document, Paragraph, para_block};

/// The page body block `block`'s lines are on.
fn page_of(l: &DocLayout, block: u32) -> usize {
    l.pages
        .iter()
        .position(|pg| pg.items.iter().any(|i| matches!(i, Placed::Lines { story: StoryRef::Body, path, .. } if path.0 == [block])))
        .unwrap_or_else(|| panic!("no lines laid out for body block {block}"))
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
