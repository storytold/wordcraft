//! A no-break space is laid out as wide as an ordinary space, whatever the font's own U+00A0
//! glyph measures (Lucida Bright draws it twice as wide).

use crate::{Document, LayoutCache, LayoutOptions, Placed, layout};

/// #8393: only the interior U+00A0 shares the extra space in an ODF justified
/// line. Check both document modes through the same paragraph cache.
#[test]
fn justified_odf_lines_stretch_interior_no_break_spaces() {
    use wordcraft_doc::{Align, OdfLayout, Path, StoryRef};

    let text = "\u{a0}a\u{a0}b c\u{a0}\na\u{a0}b c";
    let mut d = Document::new();
    let mut p = wordcraft_doc::Paragraph::with_text(text, Default::default());
    p.props.align = Some(Align::Justify);
    d.body = vec![wordcraft_doc::para_block(p)];
    let mut cache = LayoutCache::new();
    let mut gaps = |odf: bool| {
        d.settings.odf = odf.then(OdfLayout::default);
        let l = layout(&d, &mut cache, &LayoutOptions::default());
        let para = l.pages[0]
            .items
            .iter()
            .find_map(|it| match it {
                Placed::Lines { para, .. } => Some(para),
                _ => None,
            })
            .unwrap();
        let line = &para.lines[0];
        let mut widths = Vec::new();
        for (k, c) in para.clusters.iter().enumerate().take(line.c1).skip(line.c0) {
            let ch = &text[c.start..c.end];
            if ch == "\u{a0}" || ch == " " {
                if ch == "\u{a0}" {
                    assert!(!c.break_after);
                }
                widths.push(line.cl_right(k).unwrap() - line.cl_left(k).unwrap() - c.adv);
            }
        }
        assert_eq!(d.para(StoryRef::Body, &Path::top(0)).unwrap().text, text);
        widths
    };
    let word = gaps(false);
    let odf = gaps(true);
    assert!(word[1].abs() < 0.01 && word[2] > 0.0, "{word:?}");
    assert!(odf[1] > 0.0 && (odf[1] - odf[2]).abs() < 0.01, "{odf:?}");
    assert!(odf[0].abs() < 0.01 && odf[3].abs() < 0.01, "{odf:?}");
}

#[test]
fn word_justification_keeps_spaces_before_a_floating_anchor_in_the_line() {
    use wordcraft_doc::para::{Float, Wrap};
    use wordcraft_doc::{Align, Paragraph};

    let mut p = Paragraph::with_text("a b  \nnext", Default::default());
    p.props.align = Some(Align::Justify);
    let picture = super::picture(20.0, 20.0, Float { wrap: Wrap::InFrontOfText, ..Default::default() });
    p.insert_object("a b  ".len(), picture, &Default::default()).unwrap();
    let mut d = Document::new();
    d.body = vec![wordcraft_doc::para_block(p)];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    let para = l.pages[0]
        .items
        .iter()
        .find_map(|it| match it {
            Placed::Lines { para, .. } => Some(para),
            _ => None,
        })
        .unwrap();
    let line = &para.lines[0];
    let extra = |k: usize| line.cl_right(k).unwrap() - line.cl_left(k).unwrap() - para.clusters[k].adv;
    assert!(extra(3) > 0.0 && (extra(1) - extra(3)).abs() < 0.01);
}

/// Inter with its U+00A0 glyph twice as wide as its space, under the family name "Wnbsp".
/// Built from the bundled font so the test needs no installed font.
fn wide_nbsp_family() -> &'static str {
    crate::test_fonts();
    const FAMILY: &str = "Wnbsp";
    let inter = wordcraft_fonts::word::resolve("Inter", false, false).face;
    let mut data = inter.data().to_vec();
    let gid = inter.glyph_for('\u{a0}') as usize;
    assert_ne!(gid, inter.glyph_for(' ') as usize, "Inter keeps a glyph of its own for U+00A0");
    let u16_at = |d: &[u8], o: usize| u16::from_be_bytes([d[o], d[o + 1]]) as usize;
    let u32_at = |d: &[u8], o: usize| u32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]) as usize;
    let table = |d: &[u8], tag: &[u8; 4]| {
        (0..u16_at(d, 4)).map(|i| 12 + 16 * i).find(|&r| &d[r..r + 4] == tag).map(|r| (u32_at(d, r + 8), u32_at(d, r + 12))).unwrap()
    };
    let (hmtx, _) = table(&data, b"hmtx");
    assert!(gid < u16_at(&data, table(&data, b"hhea").0 + 34), "the glyph has a full metrics record");
    let advance = u16_at(&data, hmtx + 4 * gid);
    data[hmtx + 4 * gid..hmtx + 4 * gid + 2].copy_from_slice(&((advance * 2) as u16).to_be_bytes());
    // The family name, in the name table's UTF-16 and single-byte records alike.
    let (name, len) = table(&data, b"name");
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

/// The width of the first line of `text` set in the wide-nbsp font.
fn line_width(text: &str) -> f32 {
    let chr = wordcraft_doc::CharProps { font: Some(wide_nbsp_family().into()), size: Some(12.0), ..Default::default() };
    let mut d = Document::new();
    d.body = vec![wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text(text, chr))];
    let mut c = LayoutCache::new();
    let l = layout(&d, &mut c, &LayoutOptions::default());
    for p in &l.pages {
        for it in &p.items {
            if let Placed::Lines { para, .. } = it {
                let xs = &para.lines[0].xs;
                return xs[xs.len() - 1] - xs[0];
            }
        }
    }
    panic!("paragraph not laid out");
}

#[test]
fn a_no_break_space_is_as_wide_as_a_space() {
    crate::test_fonts();
    let face = wordcraft_fonts::word::resolve(wide_nbsp_family(), false, false).face;
    assert_eq!(face.family, wide_nbsp_family(), "the test font is installed under its own name");
    assert!(
        face.advance(face.glyph_for('\u{a0}')) > 1.9 * face.advance(face.glyph_for(' ')),
        "the font's own U+00A0 glyph is twice as wide as its space"
    );
    let nbsp = line_width(&format!("|{}|", "\u{a0}".repeat(10)));
    let space = line_width(&format!("|{}|", " ".repeat(10)));
    assert!((nbsp - space).abs() < 0.01, "ten no-break spaces measure {nbsp} pt, ten spaces {space} pt");
}
