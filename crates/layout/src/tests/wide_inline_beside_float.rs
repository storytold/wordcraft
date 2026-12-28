//! An inline object too wide for the gap beside a square-wrapped picture goes below the picture
//! whole, as a word does, when the full line has room for it. Seen in Word: a figure caption in an
//! inline text box, in the paragraph the picture is anchored to. Synthetic shapes only.
use super::{lay, picture, rect_shape};
use crate::{Placed, StoryRef};
use wordcraft_doc::para::{Anchor, Float, Wrap};
use wordcraft_doc::{Document, Paragraph, para_block};

const PICTURE_H: f32 = 170.0;

/// The tops of the first lines of the two body paragraphs, from the top of the text area: the
/// first holds an inline box `box_w` wide and anchors a picture that leaves a 50 pt gap at its
/// right; the second is short text.
fn tops(box_w: f32, compat: u32) -> (f32, f32) {
    let mut d = Document::new();
    d.settings.compat_mode = Some(compat);
    let w = d.last_section.text_width();
    let float = Float { wrap: Wrap::Square, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, ..Default::default() };
    let mut p = Paragraph::new();
    p.insert_object(0, picture(w - 50.0, PICTURE_H, float), &Default::default()).unwrap();
    p.insert_object(0, rect_shape(box_w, 12.0, Float::default()), &Default::default()).unwrap();
    d.body = vec![para_block(p), para_block(Paragraph::with_text("Table", Default::default()))];
    let l = lay(&d);
    let top = |block: u32| {
        l.pages[0]
            .items
            .iter()
            .find_map(|i| match i {
                Placed::Lines { story: StoryRef::Body, path, y, .. } if path.0 == [block] => Some(y - d.last_section.margin_top),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no lines for block {block}"))
    };
    (top(0), top(1))
}

#[test]
fn an_inline_box_wider_than_the_gap_goes_below_the_picture() {
    for compat in [14, 15] {
        let (caption, after) = tops(400.0, compat);
        assert!(caption >= PICTURE_H - 0.5, "mode {compat}: the caption is beside the picture, at {caption}");
        assert!(after > caption, "mode {compat}: the text after the caption is above it: {after} vs {caption}");
    }
}

#[test]
fn an_inline_box_that_fits_the_gap_stays_beside_the_picture() {
    assert!(tops(30.0, 15).0 < PICTURE_H / 2.0);
}
