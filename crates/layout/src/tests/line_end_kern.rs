//! A long word broken by letters: the letter ending the line is measured without its kerning
//! pair with the letter that goes on to the next line (Word, a line's width swept a twip at a
//! time: the letters before a broken kerning pair fit only where they fit on their own).

use super::*;

#[test]
fn a_word_broken_by_letters_ends_without_its_kerning_pair() {
    let text = "AVAVAVAVAVAVAVAVAVAV";
    let doc = |indent_right: f32| {
        let mut d = Document::from_text(text);
        Arc::make_mut(&mut d.styles).default_chr.kern = Some(1.0);
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p| p.indent_right = Some(indent_right)).unwrap();
        d
    };
    // The word on one line: the first five letters' width with the "AV" pair after the fifth
    // and without it.
    let l = lay(&doc(0.0));
    let para = l.pages[0].items.iter().find_map(|it| if let Placed::Lines { para, .. } = it { Some(para.clone()) } else { None }).unwrap();
    let paired: f32 = para.clusters[..5].iter().map(|c| c.adv).sum();
    let alone = paired - para.clusters[4].kern;
    assert!(alone - paired > 0.1, "the test font kerns \"AV\": {paired} vs {alone}");
    // A line between the two takes four letters, as in Word; with the pair it took five.
    let got = body_lines(&lay(&doc(468.0 - (paired + alone) / 2.0)), text);
    assert_eq!(got.first().map(String::as_str), Some("AVAV"), "{got:?}");
    // A line as wide as the five letters alone takes them.
    let got = body_lines(&lay(&doc(468.0 - alone - 0.004)), text);
    assert_eq!(got.first().map(String::as_str), Some("AVAVA"), "{got:?}");
}

/// Inter under the family name "Kernx" with its `GPOS` hidden and an old-style `kern` table that
/// kerns "AV" by `units` (and nothing else): a shaper splits such a pair between the two letters,
/// half in the first one's advance and half in the second one's advance and offset.
fn legacy_kern_family(units: i16) -> &'static str {
    const FAMILY: &str = "Kernx";
    let inter = wordcraft_fonts::word::resolve("Inter", false, false).face;
    let (a, v) = (inter.glyph_for('A') as u16, inter.glyph_for('V') as u16);
    let src = inter.data().to_vec();
    let u16_at = |d: &[u8], o: usize| u16::from_be_bytes([d[o], d[o + 1]]) as usize;
    let u32_at = |d: &[u8], o: usize| u32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]) as usize;
    // The tables, `GPOS` renamed so no shaper reads it, and the new `kern` table.
    let mut tables: Vec<([u8; 4], Vec<u8>)> = (0..u16_at(&src, 4))
        .map(|i| {
            let r = 12 + 16 * i;
            let tag: [u8; 4] = src[r..r + 4].try_into().unwrap();
            let tag = if &tag == b"GPOS" { *b"XPOS" } else { tag };
            (tag, src[u32_at(&src, r + 8)..u32_at(&src, r + 8) + u32_at(&src, r + 12)].to_vec())
        })
        .collect();
    let mut kern = Vec::new();
    for x in [0u16, 1, 0, 20, 0x0001, 1, 6, 0, 0, a, v] {
        kern.extend(x.to_be_bytes());
    }
    kern.extend(units.to_be_bytes());
    tables.push((*b"kern", kern));
    tables.sort_by_key(|t| t.0);
    // The font file again: its header, the table records, then the tables (4-byte aligned).
    let n = tables.len();
    let mut data = src[..12].to_vec();
    data[4..6].copy_from_slice(&(n as u16).to_be_bytes());
    let mut at = 12 + 16 * n;
    let mut body = Vec::new();
    for (tag, t) in &tables {
        data.extend(tag);
        data.extend(0u32.to_be_bytes());
        data.extend((at as u32).to_be_bytes());
        data.extend((t.len() as u32).to_be_bytes());
        body.extend(t);
        while body.len() % 4 != 0 {
            body.push(0);
        }
        at = 12 + 16 * n + body.len();
    }
    data.extend(body);
    // The family name, in the name table's UTF-16 and single-byte records alike.
    let name = tables.iter().take_while(|t| &t.0 != b"name").map(|t| t.1.len().div_ceil(4) * 4).sum::<usize>() + 12 + 16 * n;
    let len = tables.iter().find(|t| &t.0 == b"name").map_or(0, |t| t.1.len());
    let wide = |s: &str| s.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
    for (from, to) in [(wide("Inter"), wide(FAMILY)), (b"Inter".to_vec(), FAMILY.as_bytes().to_vec())] {
        for i in name..name + len - from.len() {
            if data[i..i + from.len()] == from[..] {
                data[i..i + from.len()].copy_from_slice(&to);
            }
        }
    }
    wordcraft_fonts::FontDb::global().add_font(data);
    FAMILY
}

/// A letter ending a line whose kerning pair with the letter before it the shaper split between
/// them keeps that pair: only its pair with the letter going on to the next line is dropped
/// (Word for Windows, a font with only an old-style `kern` table: "...3Vy" of a base64 token on
/// one line, where the "y" carrying half the "Vy" pair measured it wider and moved it on).
#[test]
fn a_letter_ending_a_line_keeps_its_pair_with_the_letter_before() {
    crate::test_fonts();
    let text = "AVAVAVAVAVAVAVAVAVAV";
    let family = legacy_kern_family(-300);
    let doc = |indent_right: f32| {
        let mut d = Document::from_text(text);
        let st = Arc::make_mut(&mut d.styles);
        st.default_chr.kern = Some(1.0);
        st.default_chr.font = Some(family.into());
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p| p.indent_right = Some(indent_right)).unwrap();
        d
    };
    let l = lay(&doc(0.0));
    let para = l.pages[0].items.iter().find_map(|it| if let Placed::Lines { para, .. } = it { Some(para.clone()) } else { None }).unwrap();
    // "AVAVAV" on a line: the "AV" pairs in it kerned, the "VA" after it not kerned at all.
    let six: f32 = para.clusters[..6].iter().map(|c| c.adv).sum();
    assert!(para.clusters[0].kern < -0.5, "the test font kerns \"AV\": {}", para.clusters[0].kern);
    let got = body_lines(&lay(&doc(468.0 - six - 0.004)), text);
    assert_eq!(got.first().map(String::as_str), Some("AVAVAV"), "{got:?}");
}

/// A ligature's kerning pair with the letter after it belongs on the ligature's last cluster, not
/// on its head (#8618): a forced character wrap inside the ligature must not subtract the pair
/// after the whole ligature, and a line ending after the ligature drops that pair.
#[test]
fn a_ligatures_kerning_pair_sits_on_its_last_cluster() {
    crate::test_fonts();
    let text = "flYflYflYflY";
    let doc = |indent_right: f32| {
        let mut d = Document::from_text(text);
        let st = Arc::make_mut(&mut d.styles);
        st.default_chr.font = Some("Source Serif 4".into());
        st.default_chr.size = Some(14.0);
        st.default_chr.kern = Some(1.0);
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p| p.indent_right = Some(indent_right)).unwrap();
        d
    };
    let l = lay(&doc(0.0));
    let para = l.pages[0].items.iter().find_map(|it| if let Placed::Lines { para, .. } = it { Some(para.clone()) } else { None }).unwrap();
    assert!(para.clusters[0].g1 > para.clusters[0].g0 && para.clusters[1].g1 == para.clusters[1].g0, "fixture forms an \"fl\" ligature");
    assert_eq!(para.clusters[0].kern, 0.0, "the ligature's head cluster carries no kerning pair");
    assert!(para.clusters[1].kern < -0.3, "the ligature's last cluster carries its pair with \"Y\": {}", para.clusters[1].kern);
    assert_eq!(para.clusters[3].kern, 0.0);
    let paired: f32 = para.clusters[..5].iter().map(|c| c.adv).sum();
    let alone = paired - para.clusters[4].kern;
    assert!(alone - paired > 0.3, "Source Serif 4 kerns \"fl\" + \"Y\": {paired} vs {alone}");
    // Between paired and alone: "flYfl" fits only with its pair with "Y", so "fl" wraps whole.
    let got = body_lines(&lay(&doc(468.0 - (paired + alone) / 2.0)), text);
    assert_eq!(got.first().map(String::as_str), Some("flY"), "{got:?}");
    // Wide enough for "flYfl" without the pair after it.
    let got = body_lines(&lay(&doc(468.0 - alone - 0.004)), text);
    assert_eq!(got.first().map(String::as_str), Some("flYfl"), "{got:?}");

    // A three-letter ligature ("ffi") also puts its pair with "V" only on its last cluster.
    let mut d3 = Document::from_text("ffiV");
    let st3 = Arc::make_mut(&mut d3.styles);
    st3.default_chr.font = Some("Source Serif 4".into());
    st3.default_chr.size = Some(14.0);
    st3.default_chr.kern = Some(1.0);
    let l3 = lay(&d3);
    let p3 = l3.pages[0].items.iter().find_map(|it| if let Placed::Lines { para, .. } = it { Some(para.clone()) } else { None }).unwrap();
    assert!(p3.clusters[0].g1 > p3.clusters[0].g0 && p3.clusters[1].g1 == p3.clusters[1].g0 && p3.clusters[2].g1 == p3.clusters[2].g0);
    assert_eq!(p3.clusters[0].kern, 0.0);
    assert_eq!(p3.clusters[1].kern, 0.0);
    assert!(p3.clusters[2].kern < -0.2, "last cluster of \"ffi\" carries pair with \"V\": {}", p3.clusters[2].kern);
}
