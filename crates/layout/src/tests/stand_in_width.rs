//! Text in Calibri Light drawn in Carlito takes Calibri Light's width, so it breaks as in Word.

use wordcraft_doc::{CharProps, Document, Paragraph, para_block};

use super::times_twin_fallback::test_env;
use crate::fields::FieldCtx;
use crate::para::layout_para_in;

/// Fonts with Source Sans 3 under the family name "Carlito", so the test needs no installed font.
fn fonts() -> wordcraft_fonts::FontDb {
    let db = wordcraft_fonts::FontDb::with_font_dirs(Vec::new());
    db.set_system_fallback(false);
    let sans = wordcraft_fonts::word::resolve_in(&db, "Source Sans 3", false, false).face.data().to_vec();
    assert_eq!(db.add_document_fonts(vec![(sans, "Carlito".to_owned())]), 1);
    db
}

/// The letters' width on the first line, and the number of lines, of `text` in `font` at `scale` %.
fn laid(db: &wordcraft_fonts::FontDb, text: &str, font: &str, scale: Option<f32>) -> (f32, usize) {
    let p = Paragraph::with_text(text, CharProps { font: Some(font.into()), size: Some(12.0), scale, ..Default::default() });
    let mut doc = Document::new();
    doc.body = vec![para_block(p.clone())];
    let fields = FieldCtx::default();
    let pl = layout_para_in(&p, &test_env(&doc, &fields), db);
    let line = &pl.lines[0];
    (pl.clusters[line.c0..line.c1].iter().map(|c| c.adv).sum(), pl.lines.len())
}

#[test]
fn calibri_light_takes_its_own_width_in_carlito() {
    let db = fonts();
    let (calibri, _) = laid(&db, "stimulation", "Calibri", None);
    let (light, _) = laid(&db, "stimulation", "Calibri Light", None);
    assert!((light / calibri - 0.988).abs() < 1e-4, "{light} of {calibri}");
    // With the run's own character scale on top.
    let (wide, _) = laid(&db, "stimulation", "Calibri Light", Some(150.0));
    assert!((wide / light - 1.5).abs() < 1e-4, "{wide} of {light}");
}

/// A line that just fits in Calibri Light stays one line; in Calibri it takes two.
#[test]
fn a_line_that_fits_in_calibri_light_stays_whole() {
    let db = fonts();
    let mut text = "i".to_string();
    while laid(&db, &format!("{text} i"), "Calibri", None).1 == 1 {
        text.push_str(" i");
    }
    text.push_str(" i");
    let fits = |font| laid(&db, &text, font, None).1;
    assert_eq!((fits("Calibri"), fits("Calibri Light")), (2, 1), "{} characters", text.len());
}
