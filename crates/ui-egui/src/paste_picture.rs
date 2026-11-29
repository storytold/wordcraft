//! Pasting a picture from the system clipboard (#45).
//!
//! egui's paste event only carries text, so a clipboard holding just a picture (a screenshot, a
//! browser's Copy Image) or a copied picture file used to paste nothing. The host reads the
//! clipboard through [`crate::Services::clipboard_picture`] where the framework's own read is not
//! enough (Windows' DIB decoder, #3623); this module checks what it got — the clipboard comes from
//! other programs, so sizes are hostile — and inserts it with `insert.picture`, one undoable step
//! like any inserted picture.

use std::path::{Path, PathBuf};

// PLAN(app-hub): the `craft` facade dependency of ui-egui (`craft::platform` = craft-platform), as in system_clipboard.rs
use craft::platform::clipboard::ClipboardError;
use serde_json::{Value, json};

use crate::{WordApp, system_clipboard};

/// Largest picture file pasted (as `insert.picture` allows).
pub const MAX_FILE_BYTES: u64 = 200 << 20;
/// Most picture files one paste inserts.
const MAX_FILES: usize = 20;
/// Longest side of a pasted picture, in pixels.
pub const MAX_SIDE: usize = 16_000;
/// Most pixels in a pasted picture (200 MB of RGBA).
pub const MAX_PIXELS: usize = 50_000_000;

/// What the host found on the system clipboard.
#[derive(Debug)]
pub enum ClipboardPicture {
    /// Straight (not premultiplied) RGBA8 pixels, row by row.
    Pixels { width: usize, height: usize, rgba: Vec<u8> },
    /// An encoded picture (PNG, JPEG, GIF, WebP, BMP) as another program offered it.
    Encoded(Vec<u8>),
    /// Copied files (a file manager's Copy); the pictures among them are inserted.
    Files(Vec<PathBuf>),
    /// A picture that is there but can't be read, and why — said instead of "the clipboard is
    /// empty" (#833).
    Unreadable(String),
}

/// Whether a paste takes a `width` × `height` picture: the sides and pixels [`png_from_rgba`]
/// allows.
fn pastes(width: u32, height: u32) -> bool {
    let (w, h) = (width as usize, height as usize);
    w <= MAX_SIDE && h <= MAX_SIDE && w.checked_mul(h).is_some_and(|n| n <= MAX_PIXELS)
}

fn too_large_to_paste(width: u32, height: u32) -> ClipboardPicture {
    ClipboardPicture::Unreadable(format!("the clipboard picture is too large to paste ({width} × {height} pixels)"))
}

/// Whether the renderer can decode `bytes` within its budget (a 16-bit picture takes more than its pixel count says).
fn probe_fits(bytes: &[u8]) -> bool {
    wordcraft_geom::picture::probe(bytes).is_ok_and(|p| p.fits(wordcraft_geom::MAX_DECODED_BYTES))
}

/// An encoded picture the host read from the clipboard (the Windows "PNG" format), refused from
/// its header when a paste can't take its size, then decoded within the budget so a PNG with a
/// valid header but unusable pixels cannot hide a good DIB beside it (#3623).
pub fn encoded_picture(bytes: Vec<u8>) -> ClipboardPicture {
    let probe = match wordcraft_geom::picture::probe(&bytes) {
        Ok(probe) => probe,
        Err(e) => return ClipboardPicture::Unreadable(e.to_string()),
    };
    if !pastes(probe.width, probe.height) {
        return too_large_to_paste(probe.width, probe.height);
    }
    if !probe_fits(&bytes) {
        return ClipboardPicture::Unreadable("the clipboard picture is damaged".into());
    }
    if let Err(e) = probe.decode(wordcraft_geom::MAX_DECODED_BYTES) {
        return ClipboardPicture::Unreadable(e.to_string());
    }
    ClipboardPicture::Encoded(bytes)
}

/// A DIB from the Windows clipboard (`CF_DIBV5`, `CF_DIB`) as pixels: its size is checked from
/// its header, then it is decoded within the decode budget. The framework's arboard read decodes
/// it with no limits and rejects bit-field DIBs whose colour masks aren't copied after the header
/// (#3623).
pub fn dib_picture(dib: Vec<u8>) -> ClipboardPicture {
    let p = match wordcraft_geom::picture::probe_dib(dib) {
        Ok(p) => p,
        Err(e) => return ClipboardPicture::Unreadable(e.to_string()),
    };
    if !pastes(p.width, p.height) {
        return too_large_to_paste(p.width, p.height);
    }
    match p.decode(wordcraft_geom::MAX_DECODED_BYTES) {
        Ok(img) => {
            let rgba = img.into_rgba8();
            ClipboardPicture::Pixels { width: rgba.width() as usize, height: rgba.height() as usize, rgba: rgba.into_raw() }
        }
        Err(e) => ClipboardPicture::Unreadable(e.to_string()),
    }
}

/// PNG bytes for clipboard pixels, or why they can't be pasted. The size has been checked by the
/// caller; the platform read has checked its own limits.
pub fn png_from_rgba(width: usize, height: usize, rgba: Vec<u8>) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err("the clipboard picture is empty".into());
    }
    let pixels = width.checked_mul(height).filter(|&n| width <= MAX_SIDE && height <= MAX_SIDE && n <= MAX_PIXELS);
    let Some(pixels) = pixels else {
        return Err(format!("the clipboard picture is too large to paste ({width} × {height} pixels)"));
    };
    if Some(rgba.len()) != pixels.checked_mul(4) {
        return Err("the clipboard picture is damaged (its size doesn't match its pixels)".into());
    }
    let (Ok(w), Ok(h)) = (u32::try_from(width), u32::try_from(height)) else {
        return Err("the clipboard picture is too large to paste".into());
    };
    let img = image::RgbaImage::from_raw(w, h, rgba).ok_or("the clipboard picture is damaged")?;
    let mut png = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).map_err(|e| format!("couldn't read the clipboard picture: {e}"))?;
    Ok(png)
}

fn is_picture_file(path: &Path) -> bool {
    path.extension().and_then(std::ffi::OsStr::to_str).is_some_and(|e| crate::file_dialogs::PICTURES.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

/// Pasted text that is only paths or `file://` addresses of picture files — what file managers
/// put on the clipboard as text when files are copied.
pub fn names_picture_files(text: &str) -> bool {
    if text.len() > 64 << 10 {
        return false;
    }
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).peekable();
    lines.peek().is_some()
        && lines.take(MAX_FILES + 1).enumerate().all(|(i, l)| {
            let path = l.strip_prefix("file://").unwrap_or(l);
            i < MAX_FILES && (l.starts_with("file://") || Path::new(path).is_absolute()) && is_picture_file(Path::new(path))
        })
}

/// Insert the picture files among `files`. `None` when none of them is a picture, so the usual
/// paste applies.
fn paste_files(app: &mut WordApp, files: Vec<PathBuf>) -> Option<Result<Value, String>> {
    let files: Vec<PathBuf> = files.into_iter().filter(|p| is_picture_file(p)).take(MAX_FILES).collect();
    if files.is_empty() {
        return None;
    }
    let mut r = Err(String::new());
    for path in files {
        // A clipboard path can name a pipe or device that reports no length and never ends.
        let md = std::fs::metadata(&path).ok();
        let size = md.as_ref().map_or(0, |m| m.len());
        r = if md.as_ref().is_some_and(|m| !m.is_file()) {
            let e = format!("{} is not a regular file", path.display());
            app.status(e.clone());
            Err(e)
        } else if size > MAX_FILE_BYTES {
            let e = format!("{} is larger than 200 MB", path.display());
            app.status(e.clone());
            Err(e)
        } else {
            app.execute("insert.picture", json!({"path": path.to_string_lossy()}))
        };
        if r.is_err() {
            break;
        }
    }
    Some(r)
}

/// Read the picture through the host's clipboard service when there is one, falling back to the
/// framework's clipboard read (web, tests, and platforms where arboard reads pictures well).
fn host_picture(app: &WordApp) -> Option<ClipboardPicture> {
    // A copied file list is a separate clipboard flavour from a bitmap. Take it first so a host
    // bitmap reader that finds no PNG/DIB cannot swallow file-only clipboard content, but only when
    // it actually names a picture: a text file beside a bitmap must not hide that bitmap from
    // Paste Special.
    let clip = system_clipboard::handle(app);
    let files = clip.as_ref().and_then(|c| c.read_files().ok().flatten());
    if let Some(files) = files.filter(|f| f.iter().any(|p| is_picture_file(p))) {
        return Some(ClipboardPicture::Files(files));
    }
    if let Some(read) = app.services.clipboard_picture.as_ref() {
        return read();
    }
    // The framework's clipboard, used when the host has no picture service: the bitmap arboard decodes.
    let clip = clip?;
    match clip.read_image() {
        Ok(Some(image)) => {
            let (w, h) = (image.width as usize, image.height as usize);
            if !pastes(image.width, image.height) {
                return Some(too_large_to_paste(image.width, image.height));
            }
            if w.checked_mul(h).and_then(|n| n.checked_mul(4)) != Some(image.rgba.len()) {
                return Some(ClipboardPicture::Unreadable("the clipboard picture is damaged".into()));
            }
            Some(ClipboardPicture::Pixels { width: w, height: h, rgba: image.rgba })
        }
        Ok(None) => None,
        Err(ClipboardError::TooLarge { .. }) => Some(ClipboardPicture::Unreadable("the clipboard picture is too large to paste".into())),
        Err(e) => Some(ClipboardPicture::Unreadable(e.to_string())),
    }
}

/// Paste the picture on the system clipboard: copied picture files, else its bitmap. `None` when
/// there is none (or no clipboard): the caller pastes as usual.
pub(crate) fn paste(app: &mut WordApp) -> Option<Result<Value, String>> {
    let picture = host_picture(app)?;
    let r = match picture {
        ClipboardPicture::Pixels { width, height, rgba } => match png_from_rgba(width, height, rgba) {
            Ok(png) => app.execute("insert.picture", json!({"data": wordcraft_engine::cmd::insert::base64_encode(&png)})),
            Err(e) => {
                log::warn!("clipboard picture: {e}");
                app.status(e.clone());
                Err(e)
            }
        },
        ClipboardPicture::Encoded(bytes) if bytes.len() as u64 > MAX_FILE_BYTES => {
            let e = "the clipboard picture is larger than 200 MB".to_string();
            app.status(e.clone());
            Err(e)
        }
        ClipboardPicture::Encoded(bytes) => app.execute("insert.picture", json!({"data": wordcraft_engine::cmd::insert::base64_encode(&bytes)})),
        ClipboardPicture::Unreadable(why) => {
            let e = crate::i18n::fmt(tl!("The picture on the clipboard couldn't be read: {error}"), &[("error", &why)]);
            log::warn!("clipboard picture: {e}");
            app.status(e.clone());
            Err(e)
        }
        ClipboardPicture::Files(files) => paste_files(app, files)?,
    };
    // Selected once, after the last picture: a selected picture is replaced by the next insert.
    app.select_inserted_picture(&r);
    Some(r)
}

/// The picture on the system clipboard as PNG (or the first copied picture file's bytes), for
/// Paste Special to offer. `None` when there is none, or it is too large or unreadable.
pub(crate) fn clipboard_png(app: &WordApp) -> Option<Vec<u8>> {
    match host_picture(app)? {
        ClipboardPicture::Pixels { width, height, rgba } => png_from_rgba(width, height, rgba).ok(),
        ClipboardPicture::Encoded(bytes) => Some(bytes),
        ClipboardPicture::Files(files) => {
            let path = files.into_iter().take(MAX_FILES).find(|p| is_picture_file(p))?;
            read_picture_file(&path, MAX_FILE_BYTES.min(wordcraft_engine::cmd::paste::MAX_PICTURE_BYTES as u64 / 4 * 3))
        }
        ClipboardPicture::Unreadable(_) => None,
    }
}

/// The bytes of the regular file at `path` when it holds at most `limit` of them; `None` for
/// anything else, such as a device like `/dev/zero` that never ends (#3692). A file that says it
/// is larger is refused before any of it is read.
fn read_picture_file(path: &Path, limit: u64) -> Option<Vec<u8>> {
    wordcraft_engine::io::read_regular_file_within(path, limit)
}

/// Paste text naming copied picture files: insert the pictures when the clipboard holds those
/// files. False leaves the text to the usual paste.
pub(crate) fn paste_named_files(app: &mut WordApp, text: &str) -> bool {
    names_picture_files(text) && paste(app).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Services,
        system_clipboard::testing::{app_holding, rgba8},
    };
    use craft::platform::clipboard::{Flavor, RGBA8, URI_LIST};

    fn pictures(a: &mut WordApp) -> usize {
        a.session.run("arrange.selectionPane", &json!({})).unwrap().as_array().map(|x| x.len()).unwrap_or(0)
    }

    fn app_with(picture: impl Fn() -> Option<ClipboardPicture> + 'static) -> WordApp {
        let services = Services { clipboard_picture: Some(Box::new(picture)), ..Default::default() };
        WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), services)
    }

    /// A text file in the copied list must not hide a bitmap beside it from Paste Special (#8098).
    #[test]
    fn a_nonpicture_file_list_does_not_hide_the_clipboard_bitmap() {
        let files = Flavor::new(URI_LIST, b"file:///notes.txt\r\n".to_vec());
        let a = app_holding(&[files, rgba8(2, 2, 90)]);
        assert!(clipboard_png(&a).is_some(), "the bitmap is still offered when no copied file is a picture");
    }

    /// A BITMAPV5HEADER DIB of 32-bit pixels (bottom-up) with `alpha_mask`: `BI_RGB`, or with
    /// `bitfields` the usual masks and `BI_BITFIELDS`, their copy after the header when `copy`.
    fn dib(w: i32, h: i32, alpha_mask: u32, bitfields: bool, copy: bool, pixels: &[[u8; 4]]) -> Vec<u8> {
        let mut d = vec![0u8; 124];
        d[0..4].copy_from_slice(&124u32.to_le_bytes());
        d[4..8].copy_from_slice(&w.to_le_bytes());
        d[8..12].copy_from_slice(&h.to_le_bytes());
        d[12..14].copy_from_slice(&1u16.to_le_bytes());
        d[14..16].copy_from_slice(&32u16.to_le_bytes());
        d[16..20].copy_from_slice(&(if bitfields { 3u32 } else { 0u32 }).to_le_bytes());
        d[40..44].copy_from_slice(&0x00FF_0000u32.to_le_bytes());
        d[44..48].copy_from_slice(&0x0000_FF00u32.to_le_bytes());
        d[48..52].copy_from_slice(&0x0000_00FFu32.to_le_bytes());
        d[52..56].copy_from_slice(&alpha_mask.to_le_bytes());
        if copy {
            let masks = d[40..52].to_vec();
            d.extend(masks);
        }
        d.extend(pixels.iter().flatten());
        d
    }

    /// Hostile or damaged clipboard pictures and non-picture files are refused without panicking.
    #[test]
    fn hostile_clipboard_pictures_are_refused() {
        assert!(png_from_rgba(usize::MAX, 2, Vec::new()).is_err());
        assert!(png_from_rgba(10_000, 10_000, Vec::new()).is_err());
        assert!(png_from_rgba(4, 4, vec![0; 63]).is_err());
        assert!(png_from_rgba(0, 4, Vec::new()).is_err());

        // Damaged RGBA8 pixels buffer on the clipboard.
        let mut damaged = Vec::new();
        damaged.extend_from_slice(&(4u32).to_le_bytes());
        damaged.extend_from_slice(&(4u32).to_le_bytes());
        damaged.extend_from_slice(&[0u8; 10]);
        let mut a = app_holding(&[Flavor::new(RGBA8, damaged)]);
        assert!(a.run("edit.paste", json!({})).is_err());
        assert_eq!(pictures(&mut a), 0);

        // Copied files that aren't pictures leave Paste to the usual clipboard.
        let mut a = app_holding(&[uri_list(&[PathBuf::from("/tmp/notes.txt")])]);
        assert_eq!(a.run("edit.paste", json!({})).unwrap_err(), system_clipboard::nothing_to_paste(&a));
        assert_eq!(pictures(&mut a), 0);
    }

    /// Paste with only a picture on the clipboard inserts it at its natural size, one undo step.
    #[test]
    fn paste_inserts_clipboard_pixels() {
        let mut a = app_holding(&[rgba8(40, 20, 200)]);
        let r = a.run("edit.paste", json!({})).unwrap();
        // 96 ppi: 40 × 20 px is 30 × 15 pt.
        assert_eq!((r["width"].as_f64(), r["height"].as_f64()), (Some(30.0), Some(15.0)));
        assert_eq!(pictures(&mut a), 1);
        let media = a.session.doc.media.values().next().unwrap();
        assert_eq!(wordcraft_render::image_size(media), Some((40, 20)));
        a.run("edit.undo", json!({})).unwrap();
        assert_eq!(pictures(&mut a), 0);
        // `/tmp/…` has no drive, so it isn't absolute on Windows.
        let abs = if cfg!(windows) { r"C:\tmp\b.JPG" } else { "/tmp/b.JPG" };
        assert!(names_picture_files(&format!("file:///home/me/shot%201.png\n{abs}\n")));
        assert!(!names_picture_files("see /tmp/b.png") && !names_picture_files("notes.txt") && !names_picture_files(""));
    }

    /// #3623: a V4/V5 bit-field DIB whose colour masks aren't copied after the header — arboard's
    /// decoder skips those 12 bytes and rejects the picture — pastes through the host's reader.
    #[test]
    fn windows_bitfields_dib_pastes_without_a_mask_copy() {
        // BGRA in memory: a half-transparent red pixel and an opaque blue one. sRGB colour space,
        // BI_BITFIELDS, no copy of the masks after the 124-byte header: the clipboard snapshot
        // that arboard refuses with `ConversionFailure`.
        let d = dib(2, 1, 0xFF00_0000, true, false, &[[0, 0, 255, 128], [255, 0, 0, 255]]);
        let ClipboardPicture::Pixels { width, height, rgba } = dib_picture(d) else { panic!("the DIB is a picture") };
        assert_eq!((width, height, rgba), (2, 1, vec![255, 0, 0, 128, 0, 0, 255, 255]));
        let mut a = app_with(|| Some(dib_picture(dib(2, 2, 0xFF00_0000, true, false, &[[9, 9, 9, 255]; 4]))));
        a.run("edit.paste", json!({})).unwrap();
        assert_eq!(pictures(&mut a), 1, "the DIB pastes as a picture");
    }

    /// Text on the clipboard wins over a picture beside it (#584).
    #[test]
    fn paste_without_text_reads_the_system_clipboard() {
        let mut a = app_holding(&[Flavor::text("outside"), rgba8(4, 4, 200)]);
        a.run("edit.paste", json!({})).unwrap();
        a.run("edit.pasteText", json!({})).unwrap();
        a.run("edit.pasteMerge", json!({})).unwrap();
        assert_eq!(pictures(&mut a), 0);
        let focus = a.session.sel.focus.clone();
        assert_eq!(a.session.doc.para_at(&focus).map(|p| p.text.clone()), Some("outside".repeat(3)));
        let r = a.run("edit.pasteSpecial", json!({})).unwrap();
        assert!(r["formats"].as_array().is_some_and(|f| f.iter().any(|x| x["id"] == "text")), "{r}");
    }

    /// Copied picture files insert as pictures, not as their paths; a folder entry and a
    /// non-picture file are skipped, and files that aren't pictures leave Paste to the usual path.
    #[test]
    fn ribbon_paste_of_copied_picture_files_inserts_them() {
        let dir = std::env::temp_dir().join(format!("wc-ribbon-paste-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        let png = dir.join("wc-ribbon-paste.png");
        std::fs::write(&png, png_from_rgba(4, 4, vec![200; 64]).unwrap()).unwrap();
        let notes = dir.join("notes.txt");
        std::fs::write(&notes, "notes").unwrap();
        let mut a = app_holding(&[uri_list(&[dir.join("folder"), notes.clone(), png.clone()])]);
        let r = a.run("edit.paste", json!({}));
        let mut b = app_holding(&[uri_list(&[notes])]);
        let none = b.run("edit.paste", json!({}));
        let _ = std::fs::remove_dir_all(&dir);
        r.unwrap();
        assert_eq!(pictures(&mut a), 1);
        let focus = a.session.sel.focus.clone();
        assert_eq!(a.session.doc.para_at(&focus).map(|p| p.text.contains("wc-ribbon-paste")), Some(false));
        assert_eq!(none.unwrap_err(), system_clipboard::nothing_to_paste(&b));
    }

    /// A pasted picture is selected, with handles (#965); several copied files are all kept and
    /// the last is selected.
    #[test]
    fn pasted_pictures_are_selected() {
        let mut a = app_holding(&[rgba8(4, 4, 200)]);
        a.run("edit.paste", json!({})).unwrap();
        assert!(!a.session.sel.is_collapsed() && crate::objects::selected(&a).is_some(), "pixels: the pasted picture is selected");
        let dir = std::env::temp_dir().join(format!("wc-paste-965-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let files: Vec<PathBuf> = (0..2).map(|i| dir.join(format!("{i}.png"))).collect();
        for f in &files {
            std::fs::write(f, png_from_rgba(4, 4, vec![200; 64]).unwrap()).unwrap();
        }
        let mut a = app_holding(&[uri_list(&files)]);
        let r = a.run("edit.paste", json!({}));
        let _ = std::fs::remove_dir_all(&dir);
        r.unwrap();
        assert_eq!(pictures(&mut a), 2, "files: both pictures are kept");
        assert!(!a.session.sel.is_collapsed() && crate::objects::selected(&a).is_some(), "files: the last picture is selected");
    }

    fn uri_list(paths: &[PathBuf]) -> Flavor {
        let lines: Vec<String> = paths.iter().map(|p| format!("file://{}\r\n", p.display())).collect();
        Flavor::new(URI_LIST, lines.concat().into_bytes())
    }
}
