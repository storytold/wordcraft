//! A line with a check box is as tall as the box's font makes it, whichever face draws the box.

use super::diagram_test_font;
use super::times_twin_fallback::test_env;
use crate::Document;
use crate::fields::FieldCtx;
use crate::para::{Grid, Line, ParaEnv, layout_para_in};
use wordcraft_doc::props::LineSpacing;
use wordcraft_doc::{CharProps, Paragraph};
use wordcraft_fonts::FontDb;

/// Has no check box characters.
const INTER: &[u8] = include_bytes!("../../../../assets/fonts/Inter-Regular.ttf");

/// The bundled test fonts and `font`, installed as `family`.
fn fonts_and(font: Vec<u8>, family: &str) -> FontDb {
    let db = FontDb::test_fonts();
    assert_eq!(db.add_document_fonts(vec![(font, family.into())]), 1);
    db
}

/// Where the table `tag` of `font` starts.
fn table(font: &[u8], tag: &[u8; 4]) -> usize {
    let entry = font.windows(4).position(|w| w == tag).unwrap();
    u32::from_be_bytes(font[entry + 8..entry + 12].try_into().unwrap()) as usize
}

/// A font with the East Asian character U+3FF21 and the Japanese code page.
fn east_asian_font() -> Vec<u8> {
    let (mut font, _) = diagram_test_font("", 0x3FF21, 0x3FF22);
    let os2 = table(&font, b"OS/2");
    font[os2 + 78..os2 + 82].copy_from_slice(&(1u32 << 17).to_be_bytes());
    font
}

/// The bundled test fonts with MS Gothic installed as `name`: an East Asian face that is one em
/// tall, as that font is, by its hhea ascender and descender.
fn with_ms_gothic(name: &str) -> FontDb {
    let mut font = east_asian_font();
    let hhea = table(&font, b"hhea");
    font[hhea + 4..hhea + 6].copy_from_slice(&860i16.to_be_bytes());
    font[hhea + 6..hhea + 8].copy_from_slice(&(-140i16).to_be_bytes());
    fonts_and(font, name)
}

fn chars(font: &str) -> CharProps {
    CharProps { font: Some(font.into()), size: Some(11.0), ..Default::default() }
}

fn first_line(db: &FontDb, para: &Paragraph) -> Line {
    let doc = Document::new();
    let fields = FieldCtx::default();
    layout_para_in(para, &test_env(&doc, &fields), db).lines[0].clone()
}

/// The line of "Item" in Inter, after a check box in MS Gothic if `boxed`.
fn item(db: &FontDb, spacing: LineSpacing, boxed: bool) -> Line {
    let mut para = Paragraph::with_text("Item", chars("Inter"));
    if boxed {
        para.insert_text(0, "☐ ", &chars("MS Gothic")).unwrap();
    }
    para.props.line_spacing = Some(spacing);
    first_line(db, &para)
}

#[test]
fn a_check_boxs_line_is_as_tall_whichever_face_draws_the_box() {
    crate::test_fonts();
    let installed = with_ms_gothic("MS Gothic");
    // Without the font the run resolves to a substitute, or to Calibri where that is installed. That
    // Calibri lacks the box, so a third face draws it.
    let missing = FontDb::test_fonts();
    let missing_beside_calibri = fonts_and(INTER.to_vec(), "Calibri");
    for multiple in [1.0, 1.15] {
        let spacing = LineSpacing::Multiple(multiple);
        let want = item(&installed, spacing, true);
        assert!(want.height > item(&installed, spacing, false).height + 0.5, "the box makes its line taller than the text's");
        assert!((want.height - 1.3 * 11.0 * multiple).abs() < 0.01, "1.3 em at {multiple}: {}", want.height);
        for (db, case) in [(&missing, "missing"), (&missing_beside_calibri, "missing, with Calibri installed")] {
            let got = item(db, spacing, true);
            assert!((got.height - want.height).abs() < 0.01, "{case}: a line of {} pt, {} pt with the font", got.height, want.height);
            assert!((got.baseline - want.baseline).abs() < 0.01, "{case}: a baseline at {} pt, {} pt with the font", got.baseline, want.baseline);
        }
    }
}

#[test]
fn a_check_box_leaves_exactly_spaced_lines_evenly_spaced() {
    crate::test_fonts();
    let db = with_ms_gothic("MS Gothic");
    let spacing = LineSpacing::Exactly(14.0);
    let (text, boxed) = (item(&db, spacing, false), item(&db, spacing, true));
    assert_eq!((boxed.height, boxed.baseline), (text.height, text.baseline), "the box moves neither the line nor its text");
}

#[test]
fn text_in_another_east_asian_font_keeps_that_fonts_line() {
    crate::test_fonts();
    let family = "Other Gothic";
    let db = fonts_and(east_asian_font(), family);
    // A run that names MS Gothic for its Latin text only, and one that names the other font for all.
    let latin_only = CharProps { font_ea: Some(family.into()), ..chars("MS Gothic") };
    let line = |chr: CharProps| first_line(&db, &Paragraph::with_text("\u{3FF21}", chr));
    assert_eq!(line(latin_only).height, line(chars(family)).height);
}

#[test]
fn east_asian_text_in_the_boxs_own_font_shares_its_line() {
    crate::test_fonts();
    let db = with_ms_gothic("MS Gothic");
    // The font has two names here: the font table gives MS Gothic as the alternate of the other.
    let mut doc = Document::new();
    doc.settings.font_alt_names = vec![("ＭＳ ゴシック".into(), "MS Gothic".into())];
    let fields = FieldCtx::default();
    for (font, font_ea) in [("MS Gothic", "ＭＳ ゴシック"), ("ＭＳ ゴシック", "MS Gothic")] {
        let chr = CharProps { font_ea: Some(font_ea.into()), ..chars(font) };
        let height = |text: &str| {
            let mut para = Paragraph::with_text("Item", chars("Inter"));
            para.insert_text(0, text, &chr).unwrap();
            layout_para_in(&para, &test_env(&doc, &fields), &db).lines[0].height
        };
        // In either order: the pieces of a run that one face draws share the first one's style (or
        // the paragraph mark's, where that has the run's format).
        for text in ["\u{3FF21}☐", "☐\u{3FF21}"] {
            assert_eq!(height(text), height("☐"), "{text:?} in {font}, its East Asian text in {font_ea}");
        }
    }
}

#[test]
fn the_boxs_font_has_the_same_line_by_its_other_names() {
    crate::test_fonts();
    let height = |db: &FontDb, font: &str| first_line(db, &Paragraph::with_text("☐", chars(font))).height;
    let want = height(&with_ms_gothic("MS Gothic"), "MS Gothic");
    // Its Japanese name, and a charset name, which stands for the font itself.
    for (font, installed) in [("ＭＳ ゴシック", "ＭＳ ゴシック"), ("MS Gothic Cyr", "MS Gothic")] {
        for (db, case) in [(with_ms_gothic(installed), "installed"), (FontDb::test_fonts(), "missing")] {
            let got = height(&db, font);
            assert!((got - want).abs() < 0.01, "{font}, {case}: a line of {got} pt, {want} pt as MS Gothic");
        }
    }
}

/// Japanese documents set body text and headings in the font too, often on a document grid.
#[test]
fn plain_text_in_the_boxs_font_has_the_boxs_line() {
    crate::test_fonts();
    let db = with_ms_gothic("ＭＳ ゴシック");
    let (doc, fields) = (Document::new(), FieldCtx::default());
    let height = |text: &str, font: &str, size: f32, grid: Grid| {
        let mut para = Paragraph::with_text(text, CharProps { size: Some(size), ..chars(font) });
        para.props.line_spacing = Some(LineSpacing::Multiple(1.0));
        layout_para_in(&para, &ParaEnv { grid, ..test_env(&doc, &fields) }, &db).lines[0].height
    };
    let row = 18.0;
    // On the grid a line takes whole rows. The font's one em would fit in one row at both sizes.
    for (size, rows) in [(11.0, 1.0), (14.0, 2.0)] {
        let text = |grid| height("\u{3FF21}", "ＭＳ ゴシック", size, grid);
        assert_eq!(text(Grid::default()), height("☐", "MS Gothic", size, Grid::default()), "{size} pt");
        assert_eq!(text(Grid { line: Some(row), ..Default::default() }), rows * row, "{size} pt, on a grid with rows of {row} pt");
    }
}
