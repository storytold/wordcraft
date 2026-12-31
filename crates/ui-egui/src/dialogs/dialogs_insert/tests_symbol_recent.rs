//! Symbol dialog: a recently used symbol picked in an ASCII from: mode stays selected.

use super::symbol::SymbolFrom;
use super::*;

fn app() -> WordApp {
    WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default())
}

#[test]
fn picking_a_recent_symbol_in_ascii_mode_keeps_it_selected() {
    let a = app();
    let mut f = SymbolForm::new(&a, 0);
    f.set_from(SymbolFrom::AsciiDecimal);
    // Ā has no Windows-1252 byte: the mode switches to Unicode (hex) and Ā stays selected.
    // (Ā is in every Latin text font, so the test needs no symbol font installed.)
    f.pick_recent("Arial", 'Ā');
    assert_eq!(f.selected, Some('Ā'));
    assert_eq!(f.from, SymbolFrom::UnicodeHex);
    // Same font, ASCII mode again: Ā still switches the mode back to Unicode (hex).
    f.set_from(SymbolFrom::AsciiDecimal);
    f.pick_recent("Arial", 'Ā');
    assert_eq!((f.selected, f.from), (Some('Ā'), SymbolFrom::UnicodeHex));
    // ½ has an ASCII code: the mode stays.
    f.set_from(SymbolFrom::AsciiDecimal);
    f.pick_recent("", '½');
    assert_eq!(f.from, SymbolFrom::AsciiDecimal);
    assert_eq!(f.selected, Some('½'));
    assert_eq!(f.code, "189");
    // The grid follows the mode: a character outside the code page can be selected again by its code.
    f.set_from(SymbolFrom::AsciiDecimal);
    f.pick_recent("Arial", 'Ā');
    f.select_code("0101");
    assert_eq!(f.selected, Some('ā'));
}

/// A recent symbol its font can't draw (or whose font is gone) stays the one Insert inserts, not
/// the first glyph of the grid.
#[test]
fn a_recent_symbol_its_font_lacks_stays_selected() {
    for from in [SymbolFrom::UnicodeHex, SymbolFrom::AsciiDecimal] {
        let mut f = SymbolForm::new(&app(), 0);
        f.set_from(from);
        f.pick_recent("Missing Recent Font", '\u{E999}');
        assert_eq!((f.selected, f.code.as_str()), (Some('\u{E999}'), "E999"), "{from:?}");
    }
}
