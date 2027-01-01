//! A character Times New Roman's metric twin lacks ("‒", "₽" in Liberation Serif) is drawn from
//! a fallback face, keeping the twin's line height when Times New Roman covers it, while
//! characters Times New Roman lacks too (such as "☐") and real Times New Roman keep the fallback
//! face's height.

use crate::fields::FieldCtx;
use crate::para::{Grid, ParaEnv, layout_para_in};
use crate::{Document, LayoutCache, LayoutOptions, NumeralMode, Placed, layout};

/// Inter under the family name "Tinos" (a metric twin of Times New Roman), from the bundled font
/// so the test needs no installed font, with "₽" (U+20BD) and "‒" (U+2012) unmapped to match a
/// real twin's gaps alongside "Ϸ" (U+03F7) and "☐" (U+2610). Source Sans 3 (the fallback) covers
/// all of them and has a taller line (1.326 em against Inter's 1.21 em).
///
/// Installed into a private [`wordcraft_fonts::FontDb`] rather than `FontDb::global()` so other
/// tests resolving Times New Roman keep the bundled Source Serif 4.
fn fake_tinos(db: &wordcraft_fonts::FontDb) -> &'static str {
    const FAMILY: &str = "Tinos";
    let inter = wordcraft_fonts::word::resolve_in(db, "Inter", false, false).face;
    assert!(!inter.covers('☐'));
    assert!(!inter.covers('Ϸ'));
    let mut data = inter.data().to_vec();
    let u16_at = |d: &[u8], o: usize| u16::from_be_bytes([d[o], d[o + 1]]) as usize;
    let u32_at = |d: &[u8], o: usize| u32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]) as usize;
    let table = |d: &[u8], tag: &[u8; 4]| {
        (0..u16_at(d, 4)).map(|i| 12 + 16 * i).find(|&r| &d[r..r + 4] == tag).map(|r| (u32_at(d, r + 8), u32_at(d, r + 12))).unwrap()
    };
    let (name, len) = table(&data, b"name");
    let wide = |s: &str| s.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
    for (from, to) in [(wide("Inter"), wide(FAMILY)), (b"Inter".to_vec(), FAMILY.as_bytes().to_vec())] {
        for i in name..name + len - from.len() {
            if data[i..i + from.len()] == from[..] {
                data[i..i + from.len()].copy_from_slice(&to);
            }
        }
    }
    // Unmap U+1DCD (combining double circumflex), U+2012 ('‒') and U+20BD ('₽') in cmap format 4 and format 12 subtables.
    let (cmap, _) = table(&data, b"cmap");
    let num_sub = u16_at(&data, cmap + 2);
    for s in 0..num_sub {
        let t = cmap + u32_at(&data, cmap + 4 + 8 * s + 4);
        match u16_at(&data, t) {
            4 => {
                let seg_count = u16_at(&data, t + 6) / 2;
                let end_base = t + 14;
                let start_base = end_base + 2 * seg_count + 2;
                let range_base = start_base + 4 * seg_count;
                for i in 0..seg_count {
                    let s_cp = u16_at(&data, start_base + 2 * i);
                    let e_cp = u16_at(&data, end_base + 2 * i);
                    let r_off_pos = range_base + 2 * i;
                    let r_off = u16_at(&data, r_off_pos);
                    if r_off != 0 {
                        for target in [0x1DCDusize, 0x2012, 0x20BD] {
                            if (s_cp..=e_cp).contains(&target) {
                                let gid_pos = r_off_pos + r_off + 2 * (target - s_cp);
                                data[gid_pos..gid_pos + 2].copy_from_slice(&[0, 0]);
                            }
                        }
                    }
                }
            }
            12 => {
                let mut n = u32_at(&data, t + 12);
                let mut g = 0;
                while g < n {
                    let g_off = t + 16 + 12 * g;
                    let s_cp = u32_at(&data, g_off);
                    let e_cp = u32_at(&data, g_off + 4);
                    if s_cp == e_cp && (s_cp == 0x2012 || s_cp == 0x20BD) {
                        let tail = t + 16 + 12 * n;
                        data.copy_within(g_off + 12..tail, g_off);
                        n -= 1;
                    } else if (s_cp..=e_cp).contains(&0x1DCD) {
                        data[g_off + 4..g_off + 8].copy_from_slice(&0x1DCCu32.to_be_bytes());
                        g += 1;
                    } else {
                        g += 1;
                    }
                }
                data[t + 12..t + 16].copy_from_slice(&(n as u32).to_be_bytes());
            }
            _ => {}
        }
    }
    db.add_font(data);
    FAMILY
}

pub(super) fn test_env<'a>(doc: &'a Document, fields: &'a FieldCtx) -> ParaEnv<'a> {
    ParaEnv {
        doc,
        hyphenate_last_word: doc.hyphenate_last_word(),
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

fn para_layout(db: &wordcraft_fonts::FontDb, text: &str, font: &str) -> std::sync::Arc<crate::para::ParaLayout> {
    let chr = wordcraft_doc::CharProps { font: Some(font.into()), size: Some(14.0), ..Default::default() };
    let p = wordcraft_doc::Paragraph::with_text(text, chr);
    let mut doc = Document::new();
    doc.body = vec![wordcraft_doc::para_block(p.clone())];
    let fields = FieldCtx::default();
    let env = test_env(&doc, &fields);
    std::sync::Arc::new(layout_para_in(&p, &env, db))
}

fn line_heights(db: &wordcraft_fonts::FontDb, text: &str, font: &str) -> Vec<f32> {
    para_layout(db, text, font).lines.iter().map(|l| l.height).collect()
}

fn line_height(db: &wordcraft_fonts::FontDb, text: &str, font: &str) -> f32 {
    line_heights(db, text, font)[0]
}

fn field_line_height(db: &wordcraft_fonts::FontDb, result: &str, font: &str) -> f32 {
    let chr = wordcraft_doc::CharProps { font: Some(font.into()), size: Some(14.0), ..Default::default() };
    let mut para = wordcraft_doc::Paragraph::default();
    let obj = wordcraft_doc::para::InlineObject::Field {
        instr: "MERGEFIELD v".into(),
        result: result.into(),
        locked: false,
        dirty: false,
        code: false,
        form: String::new(),
    };
    para.insert_object(0, obj, &chr).unwrap();
    let mut doc = Document::new();
    doc.body = vec![wordcraft_doc::para_block(para.clone())];
    let fields = FieldCtx::default();
    let env = test_env(&doc, &fields);
    layout_para_in(&para, &env, db).lines[0].height
}

#[test]
fn a_twin_fallback_keeps_the_twins_line_height() {
    crate::test_fonts();
    let db = wordcraft_fonts::FontDb::test_fonts();
    let tinos = fake_tinos(&db);
    let face = wordcraft_fonts::word::resolve_in(&db, tinos, false, false).face;
    assert_eq!(face.family, tinos, "the test font is installed under its own name");
    assert_eq!(
        wordcraft_fonts::word::resolve_in(&db, "Times New Roman", false, false).face.family,
        tinos,
        "Times New Roman resolves to its twin in the private database"
    );
    assert!(!wordcraft_fonts::FontDb::global().has_family(tinos), "the shared font database must not gain the test's Tinos clone");
    assert!(!face.covers('₽') && !face.covers('‒') && !face.covers('Ϸ') && !face.covers('☐') && !face.covers('\u{1DCD}') && !face.covers('\u{0305}'));

    let plain = line_height(&db, "Aa", tinos);
    // Characters Times New Roman covers keep the twin's line height.
    for ch in ['₽', '‒', 'Ϸ'] {
        let h = line_height(&db, &format!("A{ch}a"), tinos);
        assert!((h - plain).abs() < 0.01, "a line with Times-covered '{ch}' is {h} pt, without it {plain} pt");
    }

    // Characters Times New Roman also lacks (such as Misc Symbols ☐) take the fallback face's height.
    let boxed = line_height(&db, "A☐a", tinos);
    assert!(boxed > plain + 1.0, "a line with uncovered '☐' is {boxed} pt, expected taller than {plain} pt");
    assert!((line_height(&db, "A☐a", "Times New Roman") - boxed).abs() < 0.01);

    // A covered fallback and an uncovered fallback sharing the same fallback face do not merge or
    // share a cached StyleRun across lines in either order.
    let forward = line_heights(&db, "A₽\nA☐\nA₽", tinos);
    assert!((forward[0] - plain).abs() < 0.01);
    assert!(forward[1] > plain + 1.0);
    assert!((forward[2] - plain).abs() < 0.01);

    let reverse = line_heights(&db, "A☐\nA₽", tinos);
    assert!(reverse[0] > plain + 1.0);
    assert!((reverse[1] - plain).abs() < 0.01);

    // Adjacent in one line: the uncovered character still raises the line.
    assert!(line_height(&db, "A₽☐a", tinos) > plain + 1.0);

    // A covered fallback base carrying a covered combining mark stays at twin height; with an
    // uncovered combining mark in the same fallback face, the whole cluster stays together for
    // shaping and takes the fallback face's height.
    let covered_cluster = para_layout(&db, "AϷ\u{0305}a", tinos);
    assert!((covered_cluster.lines[0].height - plain).abs() < 0.01, "covered base+mark keeps twin height");
    let mixed_cluster = para_layout(&db, "AϷ\u{1DCD}a", tinos);
    assert!(mixed_cluster.lines[0].height > plain + 1.0, "covered base + uncovered mark takes fallback height");
    assert_eq!(mixed_cluster.clusters.iter().filter(|c| c.start == 1 && c.end == "AϷ\u{1DCD}".len()).count(), 1, "base and mark stay in one cluster");

    // Atomic field results keep twin height when covered-only and retain taller fallback metrics
    // when any component is uncovered.
    assert!((field_line_height(&db, "₽", tinos) - plain).abs() < 0.01);
    assert!(field_line_height(&db, "₽☐", tinos) > plain + 1.0);

    // Real Times New Roman is not a twin, and non-twin fonts always take the fallback's height.
    assert!(!crate::para::is_times_twin("Times New Roman"));
    assert!(crate::para::is_times_twin("Liberation Serif") && crate::para::is_times_twin("Tinos"));
    assert!(line_height(&db, "AϷa", "Inter") > line_height(&db, "Aa", "Inter") + 1.0);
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

#[test]
fn atomic_field_multiple_spacing_uses_tallest_component_height() {
    crate::test_fonts();
    let chr = wordcraft_doc::CharProps { font: Some("JetBrains Mono".into()), size: Some(10.0), ..Default::default() };
    let mut text_para = wordcraft_doc::Paragraph::with_text("Aƀ", chr.clone());
    text_para.props.line_spacing = Some(wordcraft_doc::props::LineSpacing::Multiple(1.5));
    let mut text_doc = Document::new();
    text_doc.body = vec![wordcraft_doc::para_block(text_para)];

    let mut field_para = wordcraft_doc::Paragraph::default();
    field_para.props.line_spacing = Some(wordcraft_doc::props::LineSpacing::Multiple(1.5));
    field_para
        .insert_object(
            0,
            wordcraft_doc::para::InlineObject::Field {
                instr: "MERGEFIELD v".into(),
                result: "Aƀ".into(),
                locked: false,
                dirty: false,
                code: false,
                form: String::new(),
            },
            &chr,
        )
        .unwrap();
    let mut field_doc = Document::new();
    field_doc.body = vec![wordcraft_doc::para_block(field_para)];

    let first_height = |doc: &Document| {
        let laid = layout(doc, &mut LayoutCache::new(), &LayoutOptions::default());
        laid.pages
            .iter()
            .flat_map(|p| &p.items)
            .find_map(|it| if let Placed::Lines { para, .. } = it { Some(para.lines[0].height) } else { None })
            .unwrap()
    };

    let text_h = first_height(&text_doc);
    let field_h = first_height(&field_doc);
    assert!((field_h - text_h).abs() < 0.01, "expected 1.5x atomic field height {field_h} to match plain text {text_h}");
}

#[test]
fn atomic_field_spaces_do_not_raise_the_line() {
    crate::test_fonts();
    // Small complex-script text with a leading or trailing space, which takes the larger Latin
    // size: the space makes neither plain text nor a field result taller.
    let chr = wordcraft_doc::CharProps {
        font: Some("Inter".into()),
        font_cs: Some("Inter".into()),
        size: Some(24.0),
        size_cs: Some(8.0),
        ..Default::default()
    };
    let first_height = |para: wordcraft_doc::Paragraph| {
        let mut doc = Document::new();
        doc.body = vec![wordcraft_doc::para_block(para)];
        let laid = layout(&doc, &mut LayoutCache::new(), &LayoutOptions::default());
        laid.pages
            .iter()
            .flat_map(|p| &p.items)
            .find_map(|it| if let Placed::Lines { para, .. } = it { Some(para.lines[0].height) } else { None })
            .unwrap()
    };
    let latin_h = first_height(wordcraft_doc::Paragraph::with_text("A", chr.clone()));

    for text in ["\u{5E9}\u{5DC}\u{5D5}\u{5DD} ", " \u{5E9}\u{5DC}\u{5D5}\u{5DD}"] {
        let text_h = first_height(wordcraft_doc::Paragraph::with_text(text, chr.clone()));
        assert!(text_h + 1.0 < latin_h, "the complex-script size {text_h} is set apart from the Latin size {latin_h} in {text:?}");

        let mut field_para = wordcraft_doc::Paragraph::default();
        field_para
            .insert_object(
                0,
                wordcraft_doc::para::InlineObject::Field {
                    instr: "MERGEFIELD v".into(),
                    result: text.into(),
                    locked: false,
                    dirty: false,
                    code: false,
                    form: String::new(),
                },
                &chr,
            )
            .unwrap();
        let field_h = first_height(field_para);
        assert!((field_h - text_h).abs() < 0.01, "a field line {field_h} matches the same text {text:?} outside a field {text_h}");
    }
}

#[test]
fn arabic_extended_and_presentation_forms_keep_twin_height_and_lam_alef_cluster() {
    crate::test_fonts();
    let db = wordcraft_fonts::FontDb::test_fonts();
    let tinos = fake_tinos(&db);
    let plain = line_height(&db, "Aa", tinos);

    // Arabic Presentation Forms-A (ﷺ U+FDFA, ﷼ U+FDFC) are covered by Times New Roman, so a
    // metric twin keeps its own line height rather than taking the fallback face's height.
    for ch in ['\u{FDFA}', '\u{FDFC}'] {
        let h = line_height(&db, &format!("A{ch}a"), tinos);
        assert!((h - plain).abs() < 0.01, "expected twin height {plain} for {ch:?}, got {h}");
    }

    // lam + U+08F0 (Arabic Extended-A open fathatan) + alef stays in a single twin-height segment
    // so lam and alef shape together without splitting at U+08F0.
    let lam_alef = para_layout(&db, "\u{0644}\u{08F0}\u{0627}", tinos);
    assert!((lam_alef.lines[0].height - plain).abs() < 0.01, "expected twin height {plain}, got {}", lam_alef.lines[0].height);
    assert_eq!(
        lam_alef.clusters[0].style, lam_alef.clusters[1].style,
        "lam + U+08F0 + alef stays in a single style segment instead of splitting at U+08F0"
    );
}
