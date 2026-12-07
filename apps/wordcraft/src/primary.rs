//! The primary selection — the mouse selection the programs of a Linux session share (#1934).
//!
//! X11 and Wayland keep one selection beside the clipboard: the primary one, which is what a
//! middle click pastes. arboard reaches it over the display server itself, so a copy made here
//! can be pasted with the middle button in another program, as it can from a browser, and what
//! another program selected can be pasted here the same way.
//!
//! Text only: the primary selection carries no formatting.

use std::cell::RefCell;

thread_local! {
    /// The clipboard the primary selection is written through. It is kept between writes: a
    /// write hands the selection over, and it is only complete while the clipboard is alive.
    static WRITER: RefCell<Option<arboard::Clipboard>> = const { RefCell::new(None) };
}

/// The most text a paste should take from another program, in bytes.
const MAX_PASTE_BYTES: usize = 16 << 20;

/// Put `text` on the primary selection, so a middle click pastes it — here or in another
/// program, as it does from a browser. `false` when it couldn't be set, or when `text` is
/// larger than a paste should take from another program.
pub fn set(text: &str) -> bool {
    use arboard::{LinuxClipboardKind, SetExtLinux};

    if text.is_empty() || text.len() > MAX_PASTE_BYTES {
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
    (text.len() <= MAX_PASTE_BYTES).then_some(text)
}
