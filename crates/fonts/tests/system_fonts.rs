//! A new session finds the installed system fonts by family name (#22). One test in its own
//! process, so the process-wide database starts fresh, as it does when the app starts.

use wordcraft_fonts::{FontDb, system_font_dirs};

#[test]
fn a_fresh_session_finds_installed_fonts_by_name() {
    let bundled = FontDb::with_font_dirs(vec![]).families();
    let probe = FontDb::with_font_dirs(system_font_dirs());
    probe.load_system_fonts();
    // An installed family that isn't bundled and that loads.
    let installed = probe.families();
    let Some(family) = installed.iter().filter(|f| !bundled.contains(f)).find(|f| probe.face(f, "Regular").family == **f) else {
        eprintln!("no system fonts installed: nothing to check");
        return;
    };
    // The first lookup in the session: nothing has scanned the font folders yet.
    assert!(FontDb::global().has_family(family));
    assert_eq!(&FontDb::global().face(family, "Regular").family, family);
    assert!(FontDb::global().families().contains(family));
}

#[cfg(feature = "test-support")]
#[test]
fn test_initialization_cannot_replace_an_application_database() {
    let db = FontDb::global();
    assert!(!FontDb::init_test_fonts());
    assert!(std::ptr::eq(db, FontDb::global()));
}

/// Exercise the library as a downstream application builds it. Unit tests link
/// the fixed faces as fixtures even when the application doesn't bundle them.
#[cfg(not(feature = "bundled-fonts"))]
#[test]
fn unbundled_lookup_uses_installed_fonts_and_reports_missing_glyphs_without_any() {
    use wordcraft_fonts::{bundled, bundled_inter, shape};
    assert!(bundled().is_empty());
    assert!(bundled_inter().is_empty());
    let empty = FontDb::with_font_dirs(vec![]);
    let missing = empty.face("Unavailable", "Regular");
    assert!(missing.data().is_empty());
    assert!(!missing.covers('A'));
    let glyphs = shape(&missing, "Aé", &[], |c| c);
    assert_eq!(glyphs.len(), 2);
    assert!(glyphs.iter().all(|g| g.gid == 0 && g.x_advance > 0));
    assert!(empty.families().is_empty());

    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
    let installed = FontDb::with_font_dirs(vec![dir]);
    let fallback = installed.face("Unavailable", "Regular");
    assert!(fallback.covers('A'));
    assert!(installed.loaded_font_bytes() > 0);
    assert_eq!(installed.face("Inter", "Regular").family, "Inter");
}
