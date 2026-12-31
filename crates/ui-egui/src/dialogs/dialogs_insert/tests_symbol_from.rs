//! Symbol dialog, Symbols tab: Word's "from:" list (Unicode (hex), ASCII (decimal), ASCII (hex)),
//! the Shortcut key line and the AutoCorrect… button.

use super::symbol::{SymbolFrom, char_from_code, code_text, from_showing, grid_chars, special_command, symbol_autocorrect, symbol_shortcut};
use super::*;
use crate::dialogs::host::testing;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;

use SymbolFrom::{AsciiDecimal, AsciiHex, UnicodeHex};

fn app() -> WordApp {
    WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default())
}

fn code(c: char, from: SymbolFrom) -> Option<String> {
    code_text(c, from)
}

#[test]
fn the_from_list_is_words() {
    let labels: Vec<&str> = SymbolFrom::ALL.iter().map(|f| f.label()).collect();
    assert_eq!(labels, ["Unicode (hex)", "ASCII (decimal)", "ASCII (hex)"]);
    assert_eq!(SymbolFrom::default(), UnicodeHex);
    let a = app();
    assert_eq!(SymbolForm::new(&a, 0).from, UnicodeHex);
}

#[test]
fn character_codes_by_mode() {
    assert_eq!((code('©', UnicodeHex), code('©', AsciiDecimal), code('©', AsciiHex)), (Some("00A9".into()), Some("169".into()), Some("A9".into())));
    assert_eq!((code('€', UnicodeHex), code('€', AsciiDecimal), code('€', AsciiHex)), (Some("20AC".into()), Some("128".into()), Some("80".into())));
    assert_eq!((code('A', AsciiDecimal), code('A', AsciiHex)), (Some("65".into()), Some("41".into())));
    assert_eq!((code('♥', AsciiDecimal), code('♥', AsciiHex)), (None, None), "♥ is not in the code page");
    assert_eq!(code('😀', UnicodeHex), Some("1F600".into()));
}

#[test]
fn typed_codes_select_by_mode() {
    assert_eq!(char_from_code("169", AsciiDecimal), Some('©'));
    assert_eq!(char_from_code("0169", AsciiDecimal), Some('©'));
    assert_eq!(char_from_code("80", AsciiHex), Some('€'));
    assert_eq!(char_from_code("81", AsciiHex), None, "0x81 is undefined in Windows-1252");
    assert_eq!(char_from_code("300", AsciiDecimal), None);
    for t in ["2665", "U+2665", " 2665 "] {
        assert_eq!(char_from_code(t, UnicodeHex), Some('♥'), "{t:?}");
    }
}

/// Reading a code, showing one and the grid take the same bytes of the shared Windows-1252 table: every
/// byte from 0x20 that is not a control character (DEL) and not undefined in the code page.
#[test]
fn every_ascii_mode_path_takes_the_same_bytes() {
    let all: Vec<char> = (0..=0xFFFF).filter_map(char::from_u32).collect();
    let mut shown = Vec::new();
    for b in 0..=u8::MAX {
        let c = char_from_code(&b.to_string(), AsciiDecimal);
        assert_eq!(char_from_code(&format!("{b:02X}"), AsciiHex), c, "{b:#04X}: both modes read it alike");
        let refused = b < 0x20 || [0x7F, 0x81, 0x8D, 0x8F, 0x90, 0x9D].contains(&b);
        assert_eq!(c.is_none(), refused, "{b:#04X} reads as {c:?}");
        if let Some(c) = c {
            assert_eq!(c, craft::codepage::cp1252(b), "{b:#04X}");
            assert_eq!(code(c, AsciiDecimal), Some(b.to_string()), "{b:#04X} round-trips");
            shown.push(c);
        }
    }
    assert_eq!(grid_chars(&all, AsciiDecimal), shown, "the grid shows exactly those, in byte order");
    for (b, c) in [(0x7E, '~'), (0x80, '€'), (0x9F, 'Ÿ'), (0xA0, '\u{A0}'), (0xE9, 'é'), (0xFF, 'ÿ')] {
        assert_eq!(char_from_code(&format!("{b:02X}"), AsciiHex), Some(c), "{b:#04X}");
    }
    for c in ['\u{7F}', '\u{81}', '\u{9D}'] {
        assert_eq!((code(c, AsciiDecimal), code(c, AsciiHex)), (None, None), "{c:?} has no code");
    }
}

#[test]
fn the_shortcut_key_line() {
    assert_eq!(symbol_shortcut('♥', UnicodeHex, None, Some("Alt+X")), "2665, Alt+X");
    assert_eq!(symbol_shortcut('½', UnicodeHex, None, Some("Alt+X")), "00BD, Alt+X");
    assert_eq!(symbol_shortcut('½', AsciiDecimal, None, Some("Alt+X")), "Alt+0189");
    assert_eq!(symbol_shortcut('½', AsciiHex, None, Some("Alt+X")), "Alt+0189");
    assert_eq!(symbol_shortcut('€', AsciiHex, None, Some("Alt+X")), "Alt+0128");
    assert_eq!(symbol_shortcut('©', UnicodeHex, Some("Ctrl+Alt+C"), Some("Alt+X")), "Ctrl+Alt+C", "a command's own key wins");
    assert_eq!(symbol_shortcut('♥', AsciiDecimal, None, Some("Alt+X")), "");
}

#[test]
fn ascii_modes_show_the_code_page_in_byte_order() {
    let chars = ['A', '©', 'Ÿ', '€', '♥'];
    assert_eq!(grid_chars(&chars, AsciiDecimal), vec!['A', '€', 'Ÿ', '©']);
    assert_eq!(grid_chars(&chars, AsciiHex), vec!['A', '€', 'Ÿ', '©']);
    assert_eq!(grid_chars(&chars, UnicodeHex), chars.to_vec());
}

#[test]
fn autocorrect_opens_with_the_symbol_in_with() {
    let mut a = app();
    let id = symbol_autocorrect(&mut a, '♥').expect("AutoCorrect opens");
    let host =
        a.dialog_host.get_mut_by_id::<crate::dialogs::host::FormHost<crate::dialogs_review::AutoCorrectForm>>(id).expect("the AutoCorrect form");
    let f = host.form();
    assert_eq!((f.tab, f.from.as_str(), f.to.as_str()), (0, "", "♥"));
}

#[test]
fn a_recent_symbol_with_no_ascii_code_switches_to_unicode() {
    assert_eq!(from_showing('♥', AsciiDecimal), UnicodeHex);
    assert_eq!(from_showing('♥', AsciiHex), UnicodeHex);
    assert_eq!(from_showing('½', AsciiDecimal), AsciiDecimal);
    assert_eq!(from_showing('€', AsciiHex), AsciiHex);
    assert_eq!(from_showing('♥', UnicodeHex), UnicodeHex);
}

#[test]
fn the_unicode_line_names_the_toggle_unicode_key() {
    assert_eq!(symbol_shortcut('♥', UnicodeHex, None, Some("Alt+X")), "2665, Alt+X");
    assert_eq!(symbol_shortcut('♥', UnicodeHex, None, Some("Ctrl+Shift+U")), "2665, Ctrl+Shift+U");
    assert_eq!(symbol_shortcut('♥', UnicodeHex, None, None), "");
    assert_eq!(symbol_shortcut('½', AsciiDecimal, None, None), "Alt+0189");
    assert_eq!(symbol_shortcut('♥', UnicodeHex, Some("Ctrl+Alt+H"), None), "Ctrl+Alt+H");
}

/// Only the from: list says how the Character code box reads: a fixed "from Unicode (hex)" beside
/// the box was wrong in the ASCII modes.
#[test]
fn only_the_from_list_names_the_code_mode() {
    use egui::accesskit::Role;
    let mut h = testing::harness(app());
    let id = crate::dialogs::open(h.state_mut(), "symbol", &json!({})).expect("symbol dialog opens");
    h.run_steps(3);
    for (mode, name) in [(json!("asciiDecimal"), "ASCII (decimal)"), (json!("asciiHex"), "ASCII (hex)"), (json!("unicodeHex"), "Unicode (hex)")] {
        let ctx = h.ctx.clone();
        h.state_mut().dialog_host.set_json_field(&ctx, id, "from", mode).expect("the from field is settable");
        h.run_steps(3);
        let shown = h.get_by_role_and_label(Role::ComboBox, "from:").accesskit_node().value();
        assert_eq!(shown.as_deref(), Some(name));
        assert!(h.query_by_label("from Unicode (hex)").is_none(), "{name}: no fixed mode beside the box");
    }
}

/// Every special character with an insert command names that command, so its own key is shown.
#[test]
fn special_characters_find_their_insert_command() {
    let mut a = app();
    let found: Vec<(char, &str)> =
        ['©', '®', '™', '…', '—', '\u{2011}', '\u{00AD}', '\u{00A0}'].into_iter().filter_map(|c| Some((c, special_command(c)?))).collect();
    assert_eq!(found.len(), 8, "{found:?}");
    for (c, command) in found {
        a.run("select.all", json!({})).expect("select");
        a.run(command, json!({})).unwrap_or_else(|e| panic!("{command}: {e}"));
        let text = a.session.doc.plain_text(wordcraft_doc::StoryRef::Body);
        assert_eq!(text.chars().next(), Some(c), "{command}");
    }
}
