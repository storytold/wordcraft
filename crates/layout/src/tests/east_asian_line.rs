//! The line height of an East Asian font that isn't installed.

use crate::{Document, LayoutCache, LayoutOptions, Path, Placed, StoryRef, layout};
use wordcraft_doc::props::LineSpacing;

/// The height of the first line of `text`, 20 pt, in `font` and with the East Asian font `ea`.
fn line_height(text: &str, font: &str, ea: Option<&str>) -> f32 {
    line_heights(text, font, ea, &[])[0]
}

/// The heights of the lines of `text`, with the font table alternates `alternates`.
fn line_heights(text: &str, font: &str, ea: Option<&str>, alternates: &[(&str, &str)]) -> Vec<f32> {
    crate::test_fonts();
    let mut d = Document::from_text("");
    d.settings.font_alt_names = alternates.iter().map(|(f, alt)| (f.to_string(), alt.to_string())).collect();
    let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.insert_text(0, text, &Default::default()).unwrap();
    for props in p.runs.iter_mut().map(|r| &mut r.props).chain([&mut p.mark]) {
        (props.font, props.font_ea, props.size) = (Some(font.into()), ea.map(Into::into), Some(20.0));
    }
    p.props.line_spacing = Some(LineSpacing::Multiple(1.0));
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let line = |i: &Placed| if let Placed::Lines { para, .. } = i { Some(para.lines.iter().map(|l| l.height).collect()) } else { None };
    l.pages[0].items.iter().find_map(line).unwrap()
}

#[test]
fn a_missing_east_asian_font_keeps_its_own_line_height() {
    // Text, and an empty paragraph, in a font that has the East Asian scripts: Word's line for
    // the font, not the line of the face drawn instead (Arial's or a sans).
    for (font, em) in [("Arial Unicode MS", 1.742), ("SimSun", 1.3), ("宋体", 1.3), ("游明朝", 1.673)] {
        for text in ["Text", ""] {
            let h = line_height(text, font, None);
            assert!((h - 20.0 * em).abs() < 0.05, "{font} {text:?}: {h}");
        }
    }
    assert!((line_height("Text", "Arial", None) - line_height("Text", "Arial Unicode MS", None)).abs() > 1.0);
}

#[test]
fn east_asian_text_takes_the_line_of_its_own_font() {
    // The face standing in for the missing fonts.
    let _face = add_face(&["LineProbeGothic"], 0x3FF31, 0x3FF31);

    // Microsoft YaHei's line is much taller than SimSun's, whatever face stands in for both.
    let height = |ea: &str| line_height("\u{3FF31}", "Arial", Some(ea));
    assert!(height("Microsoft YaHei") > height("SimSun") * 1.2, "{} and {}", height("Microsoft YaHei"), height("SimSun"));
}

/// Installs, until dropped, a face with characters nothing else here has and an OS/2 table (its
/// code pages at byte 78) that says it is a Simplified Chinese font.
fn add_face(name: &'static [&'static str; 1], first: u32, last: u32) -> super::CleanupDocumentFonts<'static> {
    crate::test_fonts();
    let (mut face, family) = super::diagram_test_font(name[0], first, last);
    let entry = face.windows(4).position(|w| w == b"OS/2").unwrap();
    let os2 = u32::from_be_bytes(face[entry + 8..entry + 12].try_into().unwrap()) as usize;
    face[os2 + 78..os2 + 82].copy_from_slice(&(1u32 << 18).to_be_bytes());
    let db = wordcraft_fonts::FontDb::global();
    let cleanup = super::CleanupDocumentFonts(db, name);
    db.add_document_fonts(vec![(face, family)]);
    cleanup
}

#[test]
fn a_font_standing_in_for_a_missing_east_asian_one_does_not_size_its_line() {
    // Calibri and Cambria, which stand in for a missing font, are installed or not.
    crate::test_fonts();
    let db = wordcraft_fonts::FontDb::test_fonts();
    let height = |text: &str| super::times_twin_fallback::line_height(&db, text, "SimSun");
    let without = ["Text", ""].map(height);
    db.add_document_fonts(["Calibri", "Cambria"].map(|f| super::diagram_test_font(f, 0x3FF31, 0x3FF31)).into());
    assert!(!wordcraft_fonts::word::resolve_in(&db, "Calibri", false, false).substituted);
    assert_eq!(["Text", ""].map(height), without);
}

#[test]
fn text_in_a_font_table_alternate_takes_its_line() {
    // A missing font's `w:altName` is the font that draws the text, East Asian and other.
    let _face = add_face(&["LineProbeAlternate"], 0x3FF32, 0x3FF32);
    let alternates = [("SimSun", "LineProbeAlternate")];
    assert_eq!(line_heights("Text", "SimSun", None, &alternates), line_heights("Text", "LineProbeAlternate", None, &[]));
    let ea = |ea, alternates| line_heights("\u{3FF32}", "Arial", Some(ea), alternates);
    assert_eq!(ea("SimSun", &alternates), ea("LineProbeAlternate", &[]));
    // One without the characters doesn't draw them, so they keep the missing font's line.
    assert_eq!(ea("SimSun", &[("SimSun", "Inter")]), ea("SimSun", &[]));
    let run = |alternates| line_heights("\u{3FF32}", "SimSun", None, alternates);
    assert_eq!(run(&[("SimSun", "Inter")]), run(&[]));
}

#[test]
fn only_east_asian_text_takes_the_line_of_the_east_asian_font() {
    // An East Asian character and one that isn't, both missing in Arial and drawn in the same East
    // Asian face, on a line each.
    let _face = add_face(&["LineProbeEdge"], 0x3FFFF, 0x40000);
    let text = ["\u{3FFFF}", "\u{40000}"].join(&wordcraft_doc::para::LINE_BREAK.to_string());
    let lines = |ea| line_heights(&text, "Arial", Some(ea), &[]);
    let (yahei, simsun) = (lines("Microsoft YaHei"), lines("SimSun"));
    assert!(yahei[0] > simsun[0] * 1.2, "{yahei:?} and {simsun:?}");
    assert_eq!(yahei[1], simsun[1]);
}

#[test]
fn a_missing_east_asian_font_moves_no_text_in_a_line_of_exact_height() {
    // Meiryo's line reaches much further below the baseline than SimSun's; one face draws both.
    crate::test_fonts();
    let db = wordcraft_fonts::FontDb::test_fonts();
    let baseline = |font: &str, spacing| {
        let chr = wordcraft_doc::CharProps { font: Some(font.into()), size: Some(8.0), ..Default::default() };
        let mut p = wordcraft_doc::Paragraph::with_text("Text", chr);
        p.props.line_spacing = Some(spacing);
        let (doc, fields) = (Document::new(), crate::fields::FieldCtx::default());
        crate::para::layout_para_in(&p, &super::times_twin_fallback::test_env(&doc, &fields), &db).lines[0].baseline
    };
    let (single, exact) = (LineSpacing::Multiple(1.0), LineSpacing::Exactly(10.0));
    assert!(baseline("Meiryo", single) > baseline("SimSun", single) + 1.0);
    assert_eq!(baseline("Meiryo", exact), baseline("SimSun", exact));
}
