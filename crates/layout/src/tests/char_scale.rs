//! Character scaling (`w:w`) measures as Word does: the face is scaled by its average character
//! width rounded down to whole font units, `floor(scale × xAvgCharWidth) / xAvgCharWidth`, and
//! each scaled advance is rounded to whole font units (docxide-pdf `char-scale-widths`).

use crate::{Document, LayoutCache, LayoutOptions, Placed, layout};

/// The first paragraph of `text` in Source Sans 3 at `size` with character scale `scale`, kerned
/// from 1pt when `kern` is set.
fn para(text: &str, size: f32, scale: Option<f32>, kern: bool) -> std::sync::Arc<crate::ParaLayout> {
    let chr =
        wordcraft_doc::CharProps { font: Some("Source Sans 3".into()), size: Some(size), scale, kern: kern.then_some(1.0), ..Default::default() };
    let mut d = Document::new();
    d.body = vec![wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text(text, chr))];
    let l = layout(&d, &mut LayoutCache::new(), &LayoutOptions::default());
    l.pages.iter().flat_map(|p| &p.items).find_map(|it| if let Placed::Lines { para, .. } = it { Some(para.clone()) } else { None }).unwrap()
}

/// The width of the first line of `text` in Source Sans 3 at 12pt with character scale `scale`.
fn line_width(text: &str, scale: Option<f32>) -> f32 {
    let xs = &para(text, 12.0, scale, false).lines[0].xs;
    xs[xs.len() - 1] - xs[0]
}

#[test]
fn scaled_advances_follow_the_rounded_average_width() {
    crate::test_fonts();
    let face = wordcraft_fonts::word::resolve("Source Sans 3", false, false).face;
    assert_eq!(face.family, "Source Sans 3");
    // 20 "n" (advance 547 of 1000 units, OS/2 average width 519) at 12pt: Word's rule gives
    // 86.4, 111.6 and 196.8 pt; plain scale × advance 86.645, 111.588 and 196.92 pt.
    assert_eq!((face.upem, face.avg_char_width, face.advance(face.glyph_for('n'))), (1000.0, 519.0, 547.0), "the test font's metrics");
    for (pct, word) in [(66.0, 86.4), (85.0, 111.6), (150.0, 196.8)] {
        let got = line_width(&"n".repeat(20), Some(pct));
        assert!((got - word).abs() < 0.01, "{pct}%: {got} pt, Word's rule gives {word} pt");
    }
}

/// A scaled kerned letter ending a line measures as the letter does on its own: the kerning it
/// loses there is the difference between its rounded advances with and without the pair.
#[test]
fn a_scaled_kerned_letter_ending_a_line_measures_as_it_does_alone() {
    crate::test_fonts();
    for pct in [66.0, 150.0] {
        let pair = para("To", 72.0, Some(pct), true);
        let t = &pair.clusters[0];
        assert!(t.kern < -1.0, "{pct}%: Source Sans 3 kerns \"To\": {}", t.kern);
        let alone = para("T", 72.0, Some(pct), true).clusters[0].adv;
        assert!((t.adv - t.kern - alone).abs() < 1e-3, "{pct}%: line-ending T {} pt, alone {alone} pt", t.adv - t.kern);
    }
}
