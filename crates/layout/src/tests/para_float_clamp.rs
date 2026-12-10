//! Synthetic regressions for body paragraph/line-relative wrapping float clamping against
//! `page_top` in Word 2013+ (`compat_mode >= 15`) vs legacy compatibility modes.

use super::lay;
use crate::Placed;
use wordcraft_doc::para::{Anchor, Float, InlineObject, Wrap};
use wordcraft_doc::{Document, Paragraph, para_block};

fn float_picture(w: f32, h: f32, float: Float) -> InlineObject {
    InlineObject::Image { media: "synthetic-float".into(), w, h, alt: "synthetic".into(), float, crop: [0.0; 4], fx: Default::default(), ole: None }
}

/// In Word 2013+ (`compat_mode >= 15`), a body wrapping float positioned relative to its
/// paragraph with a negative offset is clamped to `page_top` (72 pt), both on its anchor
/// paragraph's first piece and when placed as a late float after an explicit page break.
#[test]
fn body_wrapping_paragraph_float_clamps_to_page_top_in_modern_compat() {
    let margin_top = 72.0;

    // 1. First-piece anchor on page 1.
    let mut doc = Document::new();
    doc.settings.compat_mode = 15;
    let mut p = Paragraph::with_text("Body", Default::default());
    let float = Float { wrap: Wrap::Square, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, x: 0.0, y: -72.0, ..Default::default() };
    p.insert_object(0, float_picture(72.0, 72.0, float), &Default::default()).unwrap();
    doc.body = vec![para_block(p)];

    let laid = lay(&doc);
    let img_y = laid.pages[0]
        .items
        .iter()
        .find_map(|it| match it {
            Placed::Image { rect, .. } => Some(rect.y),
            _ => None,
        })
        .expect("image placed on page 1");
    assert!((img_y - margin_top).abs() < 0.01, "expected clamped y={margin_top}, got {img_y}");

    // 2. Late float anchored after an explicit page break on page 2.
    let mut doc2 = Document::new();
    doc2.settings.compat_mode = 15;
    let mut p2 = Paragraph::with_text(&format!("{}A", wordcraft_doc::para::PAGE_BREAK), Default::default());
    let float2 = Float { wrap: Wrap::Square, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, x: 0.0, y: -72.0, ..Default::default() };
    p2.insert_object(p2.text.len(), float_picture(72.0, 72.0, float2), &Default::default()).unwrap();
    doc2.body = vec![para_block(p2)];

    let laid2 = lay(&doc2);
    assert!(laid2.pages.len() >= 2, "page break should create page 2");
    let img2_y = laid2.pages[1]
        .items
        .iter()
        .find_map(|it| match it {
            Placed::Image { rect, .. } => Some(rect.y),
            _ => None,
        })
        .expect("late image placed on page 2");
    assert!((img2_y - margin_top).abs() < 0.01, "expected clamped late y={margin_top}, got {img2_y}");
}

/// In Word 2013+ (`compat_mode >= 15`), a body wrapping float positioned relative to its line
/// (`Anchor::Line`) with a negative offset is also clamped to `page_top`.
#[test]
fn body_wrapping_line_float_clamps_to_page_top_in_modern_compat() {
    let margin_top = 72.0;
    let mut doc = Document::new();
    doc.settings.compat_mode = 15;
    let mut p = Paragraph::with_text("Body", Default::default());
    let float = Float { wrap: Wrap::Square, h_rel: Anchor::Column, v_rel: Anchor::Line, x: 0.0, y: -72.0, ..Default::default() };
    p.insert_object(0, float_picture(72.0, 72.0, float), &Default::default()).unwrap();
    doc.body = vec![para_block(p)];

    let laid = lay(&doc);
    let img_y = laid.pages[0]
        .items
        .iter()
        .find_map(|it| match it {
            Placed::Image { rect, .. } => Some(rect.y),
            _ => None,
        })
        .expect("image placed on page 1");
    assert!((img_y - margin_top).abs() < 0.01, "expected clamped y={margin_top}, got {img_y}");
}

#[test]
fn reanchoring_to_a_pushed_first_line_still_clamps_wrapping_float() {
    let mut doc = Document::new();
    let top = doc.last_section.margin_top;
    let mut p = Paragraph::with_text("Body", Default::default());
    let picture = Float { wrap: Wrap::Square, v_rel: Anchor::Paragraph, y: -500.0, ..Default::default() };
    let frame = Float { wrap: Wrap::TopAndBottom, v_rel: Anchor::Page, y: top, ..Default::default() };
    p.insert_object(0, float_picture(36.0, 36.0, picture), &Default::default()).unwrap();
    p.insert_object(wordcraft_doc::para::OBJ.len_utf8(), float_picture(200.0, 100.0, frame), &Default::default()).unwrap();
    doc.body = vec![para_block(p)];

    let laid = lay(&doc);
    let hit = laid.object(&wordcraft_doc::Pos::body(0, 0), 0).expect("picture on the first page");
    assert!(hit.origin.y >= top + 99.0, "the picture should be reanchored to the pushed line: {hit:?}");
    assert!((hit.rect.y - top).abs() < 0.01, "reanchoring should not undo the clamp: {hit:?}");
}

#[test]
fn a_page_anchored_frames_paragraph_float_clamps_where_it_wraps_body_text() {
    use wordcraft_doc::props::TextFrame;
    for modern in [true, false] {
        let mut doc = Document::from_text("Frame\nBody");
        doc.settings.compat_mode = if modern { wordcraft_doc::COMPAT_MODE_CURRENT } else { wordcraft_doc::LEGACY_COMPAT_MODE };
        let body_top = doc.last_section.margin_top;
        let frame =
            TextFrame { x: doc.last_section.margin_left, y: body_top, h_anchor: "page".into(), v_anchor: "page".into(), ..Default::default() };
        doc.para_mut(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.frame = Some(frame);
        let pos = wordcraft_doc::Pos::body(0, 0);
        let float = Float { wrap: Wrap::TopAndBottom, v_rel: Anchor::Paragraph, y: -40.0, ..Default::default() };
        doc.insert_object(&pos, float_picture(60.0, 80.0, float), &Default::default()).unwrap();

        let laid = lay(&doc);
        let hit = laid.object(&pos, 0).unwrap();
        let expected_y = if modern { body_top } else { body_top - 40.0 };
        assert!((hit.rect.y - expected_y).abs() < 0.01, "the drawn float follows its compatibility mode: {hit:?}");
        let body = laid.caret(&wordcraft_doc::Pos::body(1, 0)).unwrap();
        assert_eq!(body.page, 0);
        assert!(body.top >= hit.rect.bottom() - 0.01, "body text wraps below the drawn float: {body:?} vs {hit:?}");
    }
}

/// In legacy Word compatibility modes (`compat_mode < 15`, e.g. Word 2007 compat 12), a
/// paragraph-anchored wrapping float with a negative offset is NOT clamped to `page_top`.
#[test]
fn legacy_compat_paragraph_float_is_not_clamped_to_page_top() {
    let mut doc = Document::new();
    doc.settings.compat_mode = 12;
    let mut p = Paragraph::with_text("Body", Default::default());
    let float = Float { wrap: Wrap::Square, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, x: 0.0, y: -72.0, ..Default::default() };
    p.insert_object(0, float_picture(72.0, 72.0, float), &Default::default()).unwrap();
    doc.body = vec![para_block(p)];

    let laid = lay(&doc);
    let img_y = laid.pages[0]
        .items
        .iter()
        .find_map(|it| match it {
            Placed::Image { rect, .. } => Some(rect.y),
            _ => None,
        })
        .expect("image placed on page 1");
    assert!(img_y.abs() < 0.01, "expected unclamped y=0.0 in compat 12, got {img_y}");
}

/// Margin-anchored wrapping floats and BehindText/InFrontOfText paragraph floats are NOT clamped
/// to `page_top` even in compat 15, and may extend into the top margin.
#[test]
fn margin_and_non_wrapping_floats_are_not_clamped_to_page_top() {
    for (v_rel, wrap) in [
        (Anchor::Margin, Wrap::Square),
        (Anchor::Margin, Wrap::TopAndBottom),
        (Anchor::Paragraph, Wrap::BehindText),
        (Anchor::Paragraph, Wrap::InFrontOfText),
    ] {
        let mut doc = Document::new();
        doc.settings.compat_mode = 15;
        let mut p = Paragraph::with_text("Body", Default::default());
        let float = Float { wrap, h_rel: Anchor::Margin, v_rel, x: 0.0, y: -72.0, ..Default::default() };
        p.insert_object(0, float_picture(72.0, 72.0, float), &Default::default()).unwrap();
        doc.body = vec![para_block(p)];

        let laid = lay(&doc);
        let img_y = laid.pages[0]
            .items
            .iter()
            .find_map(|it| match it {
                Placed::Image { rect, .. } => Some(rect.y),
                _ => None,
            })
            .expect("image placed");
        assert!(img_y.abs() < 0.01, "expected unclamped y=0.0 for ({v_rel:?}, {wrap:?}), got {img_y}");
    }
}
