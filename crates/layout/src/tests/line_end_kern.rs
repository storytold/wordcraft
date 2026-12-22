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

/// Inter under `family` (a 5-byte name) with its `GPOS` hidden and an old-style `kern` table
/// that kerns `(left, right)` by `units` (and nothing else): a shaper splits such a pair between
/// the two glyphs, half in the first one's advance and half in the second one's advance and offset.
fn legacy_kern_family(family: &'static str, left: char, right: char, units: i16) -> &'static str {
    assert_eq!(family.len(), "Inter".len());
    let inter = wordcraft_fonts::word::resolve("Inter", false, false).face;
    let (a, v) = (inter.glyph_for(left) as u16, inter.glyph_for(right) as u16);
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
    for (from, to) in [(wide("Inter"), wide(family)), (b"Inter".to_vec(), family.as_bytes().to_vec())] {
        for i in name..name + len - from.len() {
            if data[i..i + from.len()] == from[..] {
                data[i..i + from.len()].copy_from_slice(&to);
            }
        }
    }
    wordcraft_fonts::FontDb::global().add_font(data);
    family
}

/// A letter ending a line whose kerning pair with the letter before it the shaper split between
/// them keeps that pair: only its pair with the letter going on to the next line is dropped
/// (Word for Windows, a font with only an old-style `kern` table: "...3Vy" of a base64 token on
/// one line, where the "y" carrying half the "Vy" pair measured it wider and moved it on).
#[test]
fn a_letter_ending_a_line_keeps_its_pair_with_the_letter_before() {
    crate::test_fonts();
    let text = "AVAVAVAVAVAVAVAVAVAV";
    let family = legacy_kern_family("Kernx", 'A', 'V', -300);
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

fn first_para(d: &Document) -> Arc<ParaLayout> {
    lay(d).pages.into_iter().flat_map(|p| p.items).find_map(|it| if let Placed::Lines { para, .. } = it { Some(para) } else { None }).unwrap()
}

#[test]
fn a_wrapped_line_end_caret_and_alignment_drop_the_line_end_pair() {
    let text = "AVAVAVAVAVAVAVAVAVAV";
    let doc = |indent_right: f32, align: Align| {
        let mut d = Document::from_text(text);
        Arc::make_mut(&mut d.styles).default_chr.kern = Some(1.0);
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p| {
            p.indent_right = Some(indent_right);
            p.align = Some(align);
        })
        .unwrap();
        d
    };
    let base = first_para(&doc(0.0, Align::Left));
    let kern = base.clusters[4].kern;
    assert!(kern < -0.1, "the test font kerns \"AV\": {kern}");
    let paired: f32 = base.clusters[..5].iter().map(|c| c.adv).sum();
    let alone = paired - kern;
    let unkerned_last = base.clusters[4].adv - kern;
    // Slight slack past the five unkerned letters so right and centre alignments move the line.
    let slack = 6.0;
    let indent_right = 468.0 - (alone + slack);

    let left = first_para(&doc(indent_right, Align::Left));
    let l0 = &left.lines[0];
    assert_eq!(l0.c1, 5);
    assert!((l0.end_x() - alone).abs() < 0.01, "end_x {} should match unkerned {alone}, not {paired}", l0.end_x());
    assert!((left.x_of(0, l0.stop).unwrap() - alone).abs() < 0.01);

    let right = first_para(&doc(indent_right, Align::Right));
    let r0 = &right.lines[0];
    assert_eq!(r0.c1, 5);
    let r_end = r0.cl_left(4).unwrap() + unkerned_last;
    assert!((r_end - r0.right).abs() < 0.01, "right-aligned unkerned end {r_end} should sit at right edge {}", r0.right);

    let center = first_para(&doc(indent_right, Align::Center));
    let c0 = &center.lines[0];
    assert_eq!(c0.c1, 5);
    let left_gap = c0.cl_left(0).unwrap() - c0.left;
    let right_gap = c0.right - (c0.cl_left(4).unwrap() + unkerned_last);
    assert!((left_gap - right_gap).abs() < 0.01, "centred gaps differ: left {left_gap} vs right {right_gap}");
}

#[test]
fn a_positive_kerning_pair_at_line_end_stays_inside_the_right_edge() {
    crate::test_fonts();
    let text = "AVAVAVAVAVAVAVAVAVAV";
    let family = legacy_kern_family("Kernp", 'A', 'V', 300);
    let doc = |indent_right: f32, align: Align| {
        let mut d = Document::from_text(text);
        let st = Arc::make_mut(&mut d.styles);
        st.default_chr.kern = Some(1.0);
        st.default_chr.font = Some(family.into());
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p| {
            p.indent_right = Some(indent_right);
            p.align = Some(align);
        })
        .unwrap();
        d
    };
    let base = first_para(&doc(0.0, Align::Left));
    let kern = base.clusters[4].kern;
    assert!(kern > 0.5, "the test font positively kerns \"AV\": {kern}");
    let paired: f32 = base.clusters[..5].iter().map(|c| c.adv).sum();
    let alone = paired - kern;
    let unkerned_last = base.clusters[4].adv - kern;
    let width = (paired + alone) / 2.0;
    let indent_right = 468.0 - width;

    let left = first_para(&doc(indent_right, Align::Left));
    let l0 = &left.lines[0];
    assert_eq!(l0.c1, 5);
    assert!(l0.end_x() <= l0.right + 0.01, "end_x {} ran past right edge {}", l0.end_x(), l0.right);
    assert!((l0.end_x() - alone).abs() < 0.01);

    let right = first_para(&doc(indent_right, Align::Right));
    let r0 = &right.lines[0];
    assert_eq!(r0.c1, 5);
    assert!(r0.cl_left(0).unwrap() > 0.01, "right-aligned line failed to shift right");
    assert!((r0.cl_left(4).unwrap() + unkerned_last - r0.right).abs() < 0.01);

    let center = first_para(&doc(indent_right, Align::Center));
    let c0 = &center.lines[0];
    assert_eq!(c0.c1, 5);
    let left_gap = c0.cl_left(0).unwrap() - c0.left;
    let right_gap = c0.right - (c0.cl_left(4).unwrap() + unkerned_last);
    assert!(left_gap > 0.01 && (left_gap - right_gap).abs() < 0.01, "centred gaps: left {left_gap} vs right {right_gap}");
}

#[test]
fn a_justified_line_adjusts_spaces_without_the_line_end_pair() {
    crate::test_fonts();
    // Distributed alignment stretches gaps across clusters directly using `content_end`.
    let text = "AVAVAVAVAVAVAVAVAVAV";
    for (family, units) in [("Kerdn", -300i16), ("Kerdp", 300i16)] {
        let family = legacy_kern_family(family, 'A', 'V', units);
        let doc = |indent_right: f32| {
            let mut d = Document::from_text(text);
            let st = Arc::make_mut(&mut d.styles);
            st.default_chr.kern = Some(1.0);
            st.default_chr.font = Some(family.into());
            d.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p| {
                p.indent_right = Some(indent_right);
                p.align = Some(Align::Distribute);
            })
            .unwrap();
            d
        };
        let base = first_para(&doc(0.0));
        let kern = base.clusters[4].kern;
        assert!((kern.signum() as i16) == units.signum(), "{family}: {kern}");
        let paired: f32 = base.clusters[..5].iter().map(|c| c.adv).sum();
        let alone = paired - kern;
        let unkerned_last = base.clusters[4].adv - kern;
        let width = if units < 0 { alone + 4.0 } else { (paired + alone) / 2.0 };
        let para = first_para(&doc(468.0 - width));
        let l0 = &para.lines[0];
        assert_eq!(l0.c1, 5, "{family}: expected wrap after 5th letter");
        assert!(l0.cl_left(4).unwrap() > base.clusters[..4].iter().map(|c| c.adv).sum::<f32>() + 0.01);
        let end = l0.cl_left(4).unwrap() + unkerned_last;
        assert!((end - l0.right).abs() < 0.01, "{family}: distributed end {end} should meet right edge {}", l0.right);
        assert!((l0.end_x() - l0.right).abs() < 0.01);
    }

    // Justified line with spaces breaking mid-word (`word_wrap = false`): both stretching and
    // shrinking adjust spaces against the unkerned line end.
    let j_text = "a b AVAVAVAVAVAVAVAVAVAV";
    for (family, units) in [("Kerjn", -300i16), ("Kerjp", 300i16)] {
        let family = legacy_kern_family(family, 'A', 'V', units);
        let doc = |indent_right: f32| {
            let mut d = Document::from_text(j_text);
            d.settings.compat_mode = Some(wordcraft_doc::COMPAT_MODE_CURRENT);
            let st = Arc::make_mut(&mut d.styles);
            st.default_chr.kern = Some(1.0);
            st.default_chr.font = Some(family.into());
            d.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p| {
                p.indent_right = Some(indent_right);
                p.align = Some(Align::Justify);
                p.word_wrap = Some(false);
            })
            .unwrap();
            d
        };
        let base = first_para(&doc(0.0));
        // "a b AVAVA" is clusters 0..9; cluster 8 is 'A', cluster 9 is 'V'.
        let kern = base.clusters[8].kern;
        assert!((kern.signum() as i16) == units.signum(), "{family}: {kern}");
        let paired: f32 = base.clusters[..9].iter().map(|c| c.adv).sum();
        let alone = paired - kern;
        let unkerned_a = base.clusters[8].adv - kern;
        let width = if units < 0 { alone + 4.0 } else { (paired + alone) / 2.0 };
        let para = first_para(&doc(468.0 - width));
        let l0 = &para.lines[0];
        assert_eq!(l0.c1, 9, "{family}: expected wrap after 9th cluster");
        let space_w = l0.cl_left(2).unwrap() - l0.cl_left(1).unwrap();
        assert!(space_w > base.clusters[1].adv + 0.01, "{family}: spaces should widen, got {space_w} vs {}", base.clusters[1].adv);
        let end = l0.cl_left(8).unwrap() + unkerned_a;
        assert!((end - l0.right).abs() < 0.01, "{family}: justified end {end} should meet right edge {}", l0.right);
        assert!((l0.end_x() - l0.right).abs() < 0.01);

        if units < 0 {
            let shrunk = first_para(&doc(468.0 - (alone - 0.5)));
            let s0 = &shrunk.lines[0];
            assert_eq!(s0.c1, 9, "{family}: expected shrunk wrap after 9th cluster");
            let s_space = s0.cl_left(2).unwrap() - s0.cl_left(1).unwrap();
            assert!(s_space < base.clusters[1].adv - 0.01, "{family}: spaces should shrink, got {s_space} vs {}", base.clusters[1].adv);
            let s_end = s0.cl_left(8).unwrap() + unkerned_a;
            assert!((s_end - s0.right).abs() < 0.01, "{family}: shrunk end {s_end} should meet right edge {}", s0.right);
        }
    }
}

#[test]
fn auto_hyphenation_uses_the_unkerned_width_before_a_negative_pair() {
    crate::test_fonts();
    let text = "word consideration";
    let family = legacy_kern_family("Kerhy", 'n', 's', -300);
    let doc = |indent_right: f32| {
        let mut d = Document::from_text(text);
        d.settings.auto_hyphenation = true;
        d.settings.hyphenation_zone = 0.0;
        let st = Arc::make_mut(&mut d.styles);
        st.default_chr.kern = Some(1.0);
        st.default_chr.font = Some(family.into());
        d.format_paragraphs(&Pos::body(0, 0), &Pos::body(0, 0), &|p| p.indent_right = Some(indent_right)).unwrap();
        d
    };
    let base = first_para(&doc(0.0));
    let k = *base
        .hyph_after
        .iter()
        .find(|&&k| {
            let i = k as usize;
            text.get(base.clusters[i].start..base.clusters[i].end) == Some("n")
                && base.clusters.get(i + 1).and_then(|c| text.get(c.start..c.end)) == Some("s")
        })
        .expect("expected automatic hyphenation point at \"con-sideration\"");
    let k = k as usize;
    let kern = base.clusters[k].kern;
    assert!(kern < -0.5, "the test font kerns \"ns\": {kern}");
    let paired_no_hyph: f32 = base.clusters[..=k].iter().map(|c| c.adv).sum();
    // Wide enough for "word con-" with room to spare so we can measure the hyphen advance.
    let probe = first_para(&doc(468.0 - (paired_no_hyph + 12.0)));
    assert_eq!(probe.lines[0].c1, k + 1);
    let hyph_w = probe.lines[0].hyphen.expect("probe should hyphenate at \"con-\"").2;
    let paired = paired_no_hyph + hyph_w;
    let alone = paired - kern;

    // Between the kerned and unkerned widths (plus hyphen): "con-" would overrun the margin
    // once the "ns" pair is dropped, so the line must fall back to the earlier space.
    let mid = first_para(&doc(468.0 - (paired + alone) / 2.0));
    let m0 = &mid.lines[0];
    assert!(m0.hyphen.is_none(), "hyphenated line {} overran right edge {}", m0.end_x(), m0.right);
    assert_eq!(m0.stop, "word ".len(), "expected fallback to space break, got {:?}", &text[..m0.stop]);

    // Wide enough for the unkerned letters plus hyphen: the break at "con-" fits inside the margin.
    let fit = first_para(&doc(468.0 - (alone + 0.004)));
    let f0 = &fit.lines[0];
    assert_eq!(f0.c1, k + 1);
    assert!(f0.hyphen.is_some());
    assert!(f0.end_x() <= f0.right + 0.01, "end_x {} ran past right edge {}", f0.end_x(), f0.right);
    assert!((f0.end_x() - alone).abs() < 0.01);
}

#[test]
fn kerning_applies_to_single_glyph_text_clusters_across_segments() {
    let text = "hi x\u{0301}V AVAV";
    let mut d = Document::from_text(text);
    Arc::make_mut(&mut d.styles).default_chr.kern = Some(1.0);
    // Split the paragraph into two styled segments so the second starts with non-zero glyph offset.
    d.format_range(&Pos::body(0, 0), &Pos::body(0, 2), &|c| c.bold = Some(true)).unwrap();
    let l = lay(&d);
    let para = l.pages[0].items.iter().find_map(|it| if let Placed::Lines { para, .. } = it { Some(para.clone()) } else { None }).unwrap();
    // Space and multi-glyph (letter + combining mark) clusters never store kerning.
    let space = para.clusters.iter().find(|c| c.kind == crate::para::ClKind::Space).unwrap();
    assert_eq!(space.kern, 0.0);
    let combining = para.clusters.iter().find(|c| c.g1 > c.g0 + 1).unwrap();
    assert_eq!(combining.kern, 0.0);
    // In the second segment ("AVAV"), the single-glyph 'A' before 'V' keeps its kerning pair.
    let second_a = para.clusters.iter().find(|c| &text[c.start..c.end] == "A" && c.start >= 7).unwrap();
    assert!(second_a.g0 > 0, "second segment starts after earlier glyphs");
    assert!(second_a.kern < -0.1, "expected kerning on 'AV' in later segment, got {}", second_a.kern);
}
