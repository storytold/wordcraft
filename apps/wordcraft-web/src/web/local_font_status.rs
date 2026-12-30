//! Which status line Load System Installed Fonts ends with. Free of browser types, so the crate's
//! integration test includes this file and checks it natively.

/// The outcome Load System Installed Fonts reports.
#[derive(Debug, PartialEq, Eq)]
pub enum LocalFontStatus {
    /// This many fonts were installed.
    Loaded(usize),
    /// None was installed, and some fonts were skipped or never looked at.
    NoneLoaded,
    /// The browser listed no local fonts.
    NoneFound,
    /// None was installed because every font the browser listed was looked at and already available.
    AllAvailable,
}

/// The status after looking at `examined` of the `listed` local fonts (a limit can stop the scan
/// early), installing `loaded` of them and skipping `skipped` for a reason other than being already
/// available (unreadable, over a byte limit, refused by the font database).
pub fn local_font_status(listed: u32, examined: u32, loaded: usize, skipped: usize) -> LocalFontStatus {
    let unexamined = listed.saturating_sub(examined);
    if loaded > 0 {
        LocalFontStatus::Loaded(loaded)
    } else if listed == 0 {
        LocalFontStatus::NoneFound
    } else if skipped > 0 || unexamined > 0 {
        LocalFontStatus::NoneLoaded
    } else {
        LocalFontStatus::AllAvailable
    }
}
