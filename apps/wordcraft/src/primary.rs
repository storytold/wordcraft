//! Publish the document's selection to the X11/Wayland primary selection (#6473).
//!
//! On X11 (and Wayland compositors with data-control), other apps such as middle-click paste
//! targets and selection-lookup tools (thesaurus/dictionary popups) read `PRIMARY`.

use std::cell::RefCell;

thread_local! {
    /// Kept alive between writes: on X11, `arboard::Clipboard` owns the background thread that
    /// serves `SelectionRequest` events for `PRIMARY`.
    static WRITER: RefCell<Option<arboard::Clipboard>> = const { RefCell::new(None) };
}

/// Same plain-text cap as `wordcraft_engine::cmd::paste::MAX_PASTE_BYTES`.
const MAX_PRIMARY_BYTES: usize = 16 << 20;

/// Publish `text` to the primary selection. Returns `false` when empty, over the cap, or
/// unavailable.
pub fn set(text: &str) -> bool {
    use arboard::{LinuxClipboardKind, SetExtLinux};

    if text.is_empty() || text.len() > MAX_PRIMARY_BYTES {
        return false;
    }
    WRITER.with(|w| {
        let Ok(mut slot) = w.try_borrow_mut() else { return false };
        if slot.is_none() {
            *slot = arboard::Clipboard::new().ok();
        }
        match slot.as_mut().map(|c| c.set().clipboard(LinuxClipboardKind::Primary).text(text)) {
            Some(Ok(())) => true,
            Some(Err(e)) => {
                log::warn!("primary selection: {e}");
                *slot = None;
                false
            }
            None => false,
        }
    })
}

/// The primary selection's (mouse selection) text, for a middle click paste (#1934). arboard
/// reads it over X11 when the compositor has no data-control protocol, so this works on plain
/// X11 sessions too. `None` when there is nothing there, or it is too large to be pasted.
pub fn text() -> Option<String> {
    use arboard::{GetExtLinux, LinuxClipboardKind};

    let mut clipboard = arboard::Clipboard::new().ok()?;
    let text = clipboard.get().clipboard(LinuxClipboardKind::Primary).text().ok()?;
    (text.len() <= MAX_PRIMARY_BYTES).then_some(text)
}
