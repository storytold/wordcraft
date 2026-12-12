//! A character Times New Roman's metric twin lacks ("‒", "₽" in Liberation Serif) is drawn from
//! a fallback face, but the line is as tall as the twin's: Times New Roman has those characters,
//! so Word's line is as tall as Times New Roman's, not the taller UI sans.

use crate::fields::FieldCtx;
use crate::para::{Grid, ParaEnv, layout_para_in};
use crate::{Document, NumeralMode};

/// Inter under the family name "Tinos" (a metric twin of Times New Roman), from the bundled font
/// so the test needs no installed font. Inter lacks "☐"; Source Sans 3 (the fallback) has it and
/// its line is taller (1.326 em against 1.21).
///
/// Installed into a private [`wordcraft_fonts::FontDb`] rather than `FontDb::global()` so other
/// tests resolving Times New Roman keep the bundled Source Serif 4.
fn fake_tinos(db: &wordcraft_fonts::FontDb) -> &'static str {
    const FAMILY: &str = "Tinos";
    let inter = wordcraft_fonts::word::resolve_in(db, "Inter", false, false).face;
    assert!(!inter.covers('☐'));
    let mut data = inter.data().to_vec();
    let u16_at = |d: &[u8], o: usize| u16::from_be_bytes([d[o], d[o + 1]]) as usize;
    let u32_at = |d: &[u8], o: usize| u32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]) as usize;
    let (name, len) = (0..u16_at(&data, 4))
        .map(|i| 12 + 16 * i)
        .find(|&r| &data[r..r + 4] == b"name")
        .map(|r| (u32_at(&data, r + 8), u32_at(&data, r + 12)))
        .unwrap();
    let wide = |s: &str| s.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
    for (from, to) in [(wide("Inter"), wide(FAMILY)), (b"Inter".to_vec(), FAMILY.as_bytes().to_vec())] {
        for i in name..name + len - from.len() {
            if data[i..i + from.len()] == from[..] {
                data[i..i + from.len()].copy_from_slice(&to);
            }
        }
    }
    db.add_font(data);
    FAMILY
}

fn test_env<'a>(doc: &'a Document, fields: &'a FieldCtx) -> ParaEnv<'a> {
    ParaEnv {
        doc,
        width: 468.0,
        label: None,
        fields,
        show_hidden: false,
        field_codes: false,
        hide_deleted: Default::default(),
        table: None,
        proofing: None,
        typing_word: None,
        numeral: NumeralMode::default(),
        exclusions: &[],
        space_before: 0.0,
        eq_number: 0,
        read_line_spacing: None,
        grid: Grid::default(),
        fit_objects: false,
        fitted: &[],
        joined: false,
    }
}

fn line_height(db: &wordcraft_fonts::FontDb, text: &str, font: &str) -> f32 {
    let chr = wordcraft_doc::CharProps { font: Some(font.into()), size: Some(14.0), ..Default::default() };
    let p = wordcraft_doc::Paragraph::with_text(text, chr);
    let mut doc = Document::new();
    doc.body = vec![wordcraft_doc::para_block(p.clone())];
    let fields = FieldCtx::default();
    let env = test_env(&doc, &fields);
    layout_para_in(&p, &env, db).lines[0].height
}

#[test]
fn a_twin_fallback_keeps_the_twins_line_height() {
    crate::test_fonts();
    let db = wordcraft_fonts::FontDb::test_fonts();
    let tinos = fake_tinos(&db);
    assert_eq!(wordcraft_fonts::word::resolve_in(&db, tinos, false, false).face.family, tinos, "the test font is installed under its own name");
    assert_eq!(
        wordcraft_fonts::word::resolve_in(&db, "Times New Roman", false, false).face.family,
        tinos,
        "Times New Roman resolves to its twin in the private database"
    );
    assert!(!wordcraft_fonts::FontDb::global().has_family(tinos), "the shared font database must not gain the test's Tinos clone");
    let plain = line_height(&db, "Aa", tinos);
    let boxed = line_height(&db, "A☐a", tinos);
    assert!((boxed - plain).abs() < 0.01, "a line with a fallback character is {boxed} pt, without it {plain} pt");
    assert!((line_height(&db, "A☐a", "Times New Roman") - plain).abs() < 0.01);
    // Other fonts keep the fallback's taller line.
    assert!(line_height(&db, "A☐a", "Inter") > line_height(&db, "Aa", "Inter") + 1.0);
}

#[test]
fn private_db_east_asian_auto_spacing_uses_supplied_db() {
    crate::test_fonts();
    let db = wordcraft_fonts::FontDb::test_fonts();
    let tinos = fake_tinos(&db);
    assert!(!wordcraft_fonts::FontDb::global().has_family(tinos));

    let chr = wordcraft_doc::CharProps { font_ea: Some(tinos.into()), size: Some(16.0), ..Default::default() };
    let mut p_on = wordcraft_doc::Paragraph::with_text("日9", chr.clone());
    p_on.props.auto_space_dn = Some(true);
    let mut p_off = wordcraft_doc::Paragraph::with_text("日9", chr);
    p_off.props.auto_space_dn = Some(false);

    let mut doc = Document::new();
    doc.body = vec![wordcraft_doc::para_block(p_on.clone())];
    let fields = FieldCtx::default();
    let env = test_env(&doc, &fields);

    let on = layout_para_in(&p_on, &env, &db);
    let off = layout_para_in(&p_off, &env, &db);
    assert_eq!(on.clusters[0].adv, off.clusters[0].adv, "Tinos in private db lacks '日', so auto-spacing must be suppressed");
}
