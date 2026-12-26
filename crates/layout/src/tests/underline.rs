//! Underline and strikethrough lines.

use wordcraft_doc::props::Underline;
use wordcraft_doc::{CharProps, Document, Paragraph, para_block};

use crate::display::{DisplayOptions, Draw, page_display};
use crate::{LayoutCache, LayoutOptions, layout};

/// The underline and strikethrough of a struck, underlined 20 pt word: how far each line's top is
/// below the baseline, and its thickness.
fn lines(font: &str, bold: bool) -> [(f32, f32); 2] {
    crate::test_fonts();
    let look = CharProps {
        font: Some(font.into()),
        size: Some(20.0),
        bold: Some(bold),
        underline: Some(Underline::Single),
        strike: Some(true),
        ..Default::default()
    };
    let mut d = Document::new();
    d.body = vec![para_block(Paragraph::with_text("Ruled", look))];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let draws = page_display(&d, &l.pages[0], &DisplayOptions::default());
    let base = draws.iter().find_map(|d| if let Draw::Glyphs { glyphs, .. } = d { glyphs.first().map(|g| g.2) } else { None }).unwrap();
    let lines = draws.iter().filter_map(|d| if let Draw::Line { y0, width, .. } = d { Some((y0 - width / 2.0 - base, *width)) } else { None });
    lines.collect::<Vec<_>>().try_into().unwrap()
}

/// Word draws the plain underline and strikethrough where the font's own tables put them: Inter's
/// underline is lower than Source Sans 3's, and Inter Bold's lines are thicker than Inter's.
#[test]
fn a_plain_line_goes_where_the_font_says() {
    let [(inter, thin), (strike, thin_strike)] = lines("Inter", false);
    let [(sans, _), (sans_strike, _)] = lines("Source Sans 3", false);
    let [(_, thick), (_, thick_strike)] = lines("Inter", true);
    assert!(inter > sans && sans > 0.0, "underlines {inter} and {sans} below the baseline");
    assert!(strike < sans_strike && sans_strike < 0.0, "strikethroughs {strike} and {sans_strike} above it");
    assert!(thick > thin && thick_strike > thin_strike, "bold lines {thick}, {thick_strike}; regular {thin}, {thin_strike}");
}

/// A letter the font lacks is drawn from another one, but the lines go on as they were, as Word's do.
#[test]
fn a_fallback_letter_keeps_the_fonts_lines() {
    crate::test_fonts();
    let look = CharProps {
        font: Some("Source Sans 3".into()),
        size: Some(20.0),
        underline: Some(Underline::Single),
        strike: Some(true),
        ..Default::default()
    };
    let face = |family| wordcraft_fonts::word::resolve(family, false, false).face;
    let (own, other) = (face("Source Sans 3"), face("Inter"));
    let lacking = ('\u{2190}'..'\u{2c00}').find(|c| other.covers(*c) && !own.covers(*c)).unwrap();
    let mut d = Document::new();
    d.body = vec![para_block(Paragraph::with_text(&format!("Press {lacking} now"), look))];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let draws = page_display(&d, &l.pages[0], &DisplayOptions::default());
    let faces: Vec<u32> = draws.iter().filter_map(|d| if let Draw::Glyphs { face, .. } = d { Some(face.id()) } else { None }).collect();
    let mut lines: Vec<_> = draws.iter().filter_map(|d| if let Draw::Line { y0, width, .. } = d { Some((*y0, *width)) } else { None }).collect();
    assert!(faces.len() == 3 && faces[0] != faces[1] && lines.len() == 6, "{faces:?} {lines:?}");
    lines.sort_by(|a, b| a.0.total_cmp(&b.0));
    lines.dedup();
    assert_eq!(lines.len(), 2, "one height and thickness each: {lines:?}");
}
