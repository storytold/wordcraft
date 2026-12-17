//! The font catalog the font picker lists.
//!
//! The picker (the framework's) lists the catalog's families, and it lists none until the
//! catalog's first scan has finished: until then the font box shows "Loading fonts…" and its
//! list is disabled (#8836). On the desktop the scan runs on a background thread and finds the
//! installed fonts. The browser build has no thread to run that scan on, so the catalog never
//! finished scanning and the font box stayed disabled for good.
//!
//! There the catalog is scanned inline — the browser has no installed fonts to read — and given
//! the faces the app ships, so the box lists the fonts a document can use.

use craft::font_manager::Catalog;
use craft::font_manager::craft_font_catalog::{Limits, Source};

/// Let the font picker list fonts.
///
/// The browser build: the catalog's scan has no background thread to run on, so it is scanned
/// inline here, and the faces the app ships are added to it, since the browser has no installed
/// fonts for the scan to find. On the desktop the catalog scans the installed fonts on a
/// background thread and lists them, so nothing is added there.
pub fn register_app_fonts() {
    let catalog = Catalog::global();
    if cfg!(target_arch = "wasm32") {
        register_browser_fonts(catalog);
    }
}

/// Add a font the user has in the browser to the catalog the picker lists, so the box lists it
/// like the fonts the app ships.
pub fn add_user_font(bytes: &[u8]) -> Result<(), String> {
    let catalog = Catalog::global();
    catalog.add_bytes(bytes.to_vec(), Source::User, &Limits::default()).map(|_| ()).map_err(|e| e.to_string())
}

/// The browser build: scan the catalog inline and give it the faces the app ships.
fn register_browser_fonts(catalog: &Catalog) {
    // A lookup scans the catalog inline. Without it the picker waits for a scan that never ends.
    let _ = catalog.families();
    add_bundled_faces(catalog);
}

/// The faces the app ships, added to the catalog as bytes: the browser has no installed fonts
/// for the catalog to find, so these are the families the picker can list.
fn add_bundled_faces(catalog: &Catalog) {
    for bytes in wordcraft_fonts::bundled() {
        if let Err(e) = catalog.add_bytes(bytes.to_vec(), Source::Bundled, &Limits::default()) {
            log::warn!("couldn't add a bundled font to the catalog: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The browser build: the catalog finishes its scan, so the picker lists its families, and
    /// the faces the app ships are among them (#8836).
    ///
    /// The catalog here has no installed fonts for a scan to find, as the browser has none, so
    /// every family it lists is one this module added.
    #[test]
    fn the_browser_build_lists_the_app_faces() {
        let catalog = Catalog::of_files(Vec::new());
        register_browser_fonts(&catalog);
        assert!(catalog.is_ready(), "the catalog finished scanning, so the picker lists its families");
        assert!(catalog.scanned_faces().is_empty(), "no installed font is listed: {:?}", catalog.scanned_faces());
        let families = catalog.families();
        for family in ["Inter", "JetBrains Mono", "Source Sans 3", "Source Serif 4", "WordCraft Math Symbols"] {
            assert!(families.iter().any(|f| f == family), "{family} is listed: {families:?}");
        }
        let faces = catalog.faces();
        assert!(faces.iter().all(|f| f.source == Source::Bundled), "every face is one the app ships: {faces:?}");
    }
}
