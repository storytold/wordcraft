//! Native checks of the browser-free parts of the web app.

#[path = "../../src/web/local_font_status.rs"]
mod local_font_status;

use local_font_status::{LocalFontStatus, local_font_status};

#[test]
fn only_a_fully_examined_duplicate_list_is_all_available() {
    // Every listed font looked at, each already available.
    assert_eq!(local_font_status(5, 5, 0, 0), LocalFontStatus::AllAvailable);
    // A limit stopped the scan after a prefix of duplicates: the rest were never looked at.
    assert_eq!(local_font_status(5, 3, 0, 0), LocalFontStatus::NoneLoaded);
}

#[test]
fn skipped_fonts_are_not_all_available_but_a_loaded_font_is_reported() {
    assert_eq!(local_font_status(5, 5, 0, 1), LocalFontStatus::NoneLoaded);
    assert_eq!(local_font_status(5, 3, 2, 1), LocalFontStatus::Loaded(2));
}

#[test]
fn empty_browser_font_list_is_not_all_available() {
    assert_eq!(local_font_status(0, 0, 0, 0), LocalFontStatus::NoneFound);
}
