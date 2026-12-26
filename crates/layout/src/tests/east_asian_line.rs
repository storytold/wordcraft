//! The line height of an East Asian font that isn't installed.

use crate::{Document, LayoutCache, LayoutOptions, Path, Placed, StoryRef, layout};

/// The height of the first line of `text`, 20 pt, in `font` and with the East Asian font `ea`.
fn line_height(text: &str, font: &str, ea: Option<&str>) -> f32 {
    crate::test_fonts();
    let mut d = Document::from_text(text);
    let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    for props in p.runs.iter_mut().map(|r| &mut r.props).chain([&mut p.mark]) {
        (props.font, props.font_ea, props.size) = (Some(font.into()), ea.map(Into::into), Some(20.0));
    }
    p.props.line_spacing = Some(wordcraft_doc::props::LineSpacing::Multiple(1.0));
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let line = |i: &Placed| if let Placed::Lines { para, .. } = i { Some(para.lines[0].height) } else { None };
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
    // The face standing in for the missing fonts: a character nothing else here has, and an OS/2
    // table (its code pages at byte 78) that says it is a Simplified Chinese font.
    crate::test_fonts();
    let (mut face, family) = super::diagram_test_font("LineProbeGothic", 0x3FF31, 0x3FF31);
    let entry = face.windows(4).position(|w| w == b"OS/2").unwrap();
    let os2 = u32::from_be_bytes(face[entry + 8..entry + 12].try_into().unwrap()) as usize;
    face[os2 + 78..os2 + 82].copy_from_slice(&(1u32 << 18).to_be_bytes());
    let db = wordcraft_fonts::FontDb::global();
    let _cleanup = super::CleanupDocumentFonts(db, &["LineProbeGothic"]);
    db.add_document_fonts(vec![(face, family)]);

    // Microsoft YaHei's line is much taller than SimSun's, whatever face stands in for both.
    let height = |ea: &str| line_height("\u{3FF31}", "Arial", Some(ea));
    assert!(height("Microsoft YaHei") > height("SimSun") * 1.2, "{} and {}", height("Microsoft YaHei"), height("SimSun"));
}
