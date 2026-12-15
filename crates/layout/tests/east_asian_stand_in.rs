//! A separate process with the pinned test fonts and the build's craft-fonts Japanese faces
//! (`FontDb::init_test_fonts_with_scripts`): a missing Japanese Mincho or Gothic font is drawn in
//! an installed face of its kind, not both in the one face fallback finds first. CI builds with
//! craft-fonts, whose Japanese faces include Mincho (BIZ UDMincho, Shippori Mincho) and Gothic
//! (BIZ UDPGothic) families; a build without craft-fonts has no Japanese face and skips.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use wordcraft_doc::{Document, Pos};
use wordcraft_fonts::FontDb;
use wordcraft_layout::{LayoutCache, LayoutOptions, Placed, layout};

#[test]
fn a_missing_japanese_font_is_drawn_in_a_face_of_its_kind() {
    assert!(FontDb::init_test_fonts_with_scripts(&["Jpan"]), "this integration process must initialize its fonts first");
    if wordcraft_fonts::japanese_fonts().next().is_none() {
        eprintln!("skipped: built without craft-fonts (CRAFT_FONTS_DIR), so no Japanese face");
        return;
    }
    let (serif, sans) = ("ＭＳ 明朝", "ＭＳ ゴシック");
    let stand_in = |f: &str| wordcraft_fonts::word::east_asian_stand_in(f, false, false).map(|r| r.face.id());
    let missing = |f: &str| wordcraft_fonts::word::resolve(f, false, false).substituted;
    assert!(missing(serif) && missing(sans), "the fonts asked for aren't installed here");
    let serif_face = stand_in(serif).expect("craft-fonts has a Japanese Mincho face to stand in");
    let sans_face = stand_in(sans).expect("craft-fonts has a Japanese Gothic face to stand in");
    assert_ne!(serif_face, sans_face, "a Mincho and a Gothic each stand in by their kind");
    let text = "今期の売上";
    // As the run's East Asian font, and as its only font, as Japanese documents often set it.
    let body = wordcraft_doc::styles::BODY_FONT;
    let cases = [(body, serif, serif_face), (body, sans, sans_face), (serif, serif, serif_face), (sans, sans, sans_face)];
    // Each also with the fonts in the font table, as Word writes them.
    for (latin, font, want, table) in cases.into_iter().flat_map(|(l, f, w)| [(l, f, w, false), (l, f, w, true)]) {
        let mut d = Document::from_text(text);
        if table {
            // As Word's font table classes them: a Mincho roman, a Gothic modern.
            d.settings.roman_fonts = vec![serif.into()];
            d.settings.modern_fonts = vec![sans.into()];
        }
        d.format_range(&Pos::body(0, 0), &Pos::body(0, text.len()), &|c| {
            c.font = Some(latin.into());
            c.font_ea = Some(font.into());
        })
        .unwrap();
        let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
        let para =
            l.pages.iter().flat_map(|p| p.items.iter()).find_map(|it| if let Placed::Lines { para, .. } = it { Some(para) } else { None }).unwrap();
        for c in &para.clusters {
            assert_eq!(para.styles[c.style as usize].face.id(), want, "{font} (table {table}): {:?}", text.get(c.start..c.end));
        }
        // Drawn in a face standing in for it, the font asked for is still missing.
        assert!(l.substituted_fonts().iter().any(|(f, _)| f == font), "{font}");
    }
}
