//! Reading a picture off the system clipboard past the framework's arboard read (#3623).
//!
//! arboard decodes the registered `PNG` format and `CF_DIB`/`CF_DIBV5` itself, with no size
//! limits, and its DIB decoder rejects a common Windows clipboard picture: a V4/V5 `BI_BITFIELDS`
//! DIB whose colour masks aren't copied after the header (the decoder skips twelve bytes there).
//! A screenshot copied with Snipping Tool or mspaint is exactly that, so Ctrl+V pasted nothing.
//! Here the host reads the raw formats and lets `paste_picture` check their headers and decode
//! them within the app's budgets.

use wordcraft_ui_egui::paste_picture::{self, ClipboardPicture};

#[cfg(target_os = "windows")]
pub fn picture() -> Option<ClipboardPicture> {
    use clipboard_win::{Clipboard, formats, raw};

    let _open = Clipboard::new_attempts(10).ok()?;
    // A program that copied an encoded picture alongside a bitmap: prefer the PNG as it is, but
    // some owners register "PNG" with bytes the decoder can't use (or an oversized header). Never
    // let that bad copy hide a perfectly good DIB beside it — fall through to the bitmap instead.
    if let Some(png) = raw::register_format("PNG").map(|f| f.get()).filter(|&f| raw::is_format_avail(f))
        && let Ok(bytes) = read(png)
    {
        let picture = paste_picture::encoded_picture(bytes);
        if !matches!(picture, ClipboardPicture::Unreadable(_)) {
            return Some(picture);
        }
        log::debug!("clipboard: the PNG flavour is unusable; trying the bitmap beside it");
    }
    // Snipping Tool, mspaint and browsers give a DIB (V5, or DIB for older programs), often with
    // no text and no PNG. `probe_dib` normalises the bit-field mask layout arboard can't read.
    let dib = [formats::CF_DIBV5, formats::CF_DIB].into_iter().find(|&f| raw::is_format_avail(f))?;
    Some(read(dib).map_or_else(ClipboardPicture::Unreadable, paste_picture::dib_picture))
}

/// The clipboard format's bytes, refused past the largest picture a paste takes, before anything
/// decodes them. A hostile owner's declared size never becomes an unbounded allocation.
#[cfg(target_os = "windows")]
fn read(format: u32) -> Result<Vec<u8>, String> {
    use clipboard_win::raw;

    match raw::size(format) {
        Some(n) if n.get() as u64 <= paste_picture::MAX_FILE_BYTES => {}
        Some(_) => return Err("the clipboard picture is larger than 200 MB".into()),
        None => return Err("the clipboard picture is empty".into()),
    }
    let mut out = Vec::new();
    raw::get_vec(format, &mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// Other platforms keep the framework's clipboard read; `None` leaves that path in place.
#[cfg(not(target_os = "windows"))]
pub fn picture() -> Option<ClipboardPicture> {
    None
}
