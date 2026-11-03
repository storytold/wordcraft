//! A character Times New Roman's metric twin lacks ("‒", "₽" in Liberation Serif) is drawn from
//! a fallback face, but the line is as tall as the twin's: Times New Roman has those characters,
//! so Word's line is as tall as Times New Roman's, not the taller UI sans.

use crate::{Document, LayoutCache, LayoutOptions, Placed, layout};

/// Inter under the family name "Tinos" (a metric twin of Times New Roman), from the bundled font
/// so the test needs no installed font. Inter lacks "☐"; Source Sans 3 (the fallback) has it and
/// its line is taller (1.326 em against 1.21).
fn fake_tinos() -> &'static str {
    const FAMILY: &str = "Tinos";
    let inter = wordcraft_fonts::word::resolve("Inter", false, false).face;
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
    wordcraft_fonts::FontDb::global().add_font(data);
    FAMILY
}

fn line_height(text: &str, font: &str) -> f32 {
    let chr = wordcraft_doc::CharProps { font: Some(font.into()), size: Some(14.0), ..Default::default() };
    let mut d = Document::new();
    d.body = vec![wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text(text, chr))];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    l.pages.iter().flat_map(|p| &p.items).find_map(|it| if let Placed::Lines { para, .. } = it { Some(para.lines[0].height) } else { None }).unwrap()
}

#[test]
fn a_twin_fallback_keeps_the_twins_line_height() {
    crate::test_fonts();
    let tinos = fake_tinos();
    assert_eq!(wordcraft_fonts::word::resolve(tinos, false, false).face.family, tinos, "the test font is installed under its own name");
    let plain = line_height("Aa", tinos);
    let boxed = line_height("A☐a", tinos);
    assert!((boxed - plain).abs() < 0.01, "a line with a fallback character is {boxed} pt, without it {plain} pt");
    // Other fonts keep the fallback's taller line.
    assert!(line_height("A☐a", "Inter") > line_height("Aa", "Inter") + 1.0);
}
