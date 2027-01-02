//! Pasting a picture from the system clipboard (#45).
//!
//! A clipboard holding just a picture (a screenshot, a browser's Copy Image) or a copied picture
//! file pastes nothing through egui's text-only paste. The picture is read through the installed
//! clipboard, whose reads are bounded by its limits (the clipboard comes from other programs);
//! this module keeps WordCraft's own rules for copied files and inserts the result with
//! `insert.picture`, one undoable step like any inserted picture.

use std::path::{Path, PathBuf};

// PLAN(app-hub): the `craft` facade dependency of ui-egui (`craft::platform` = craft-platform), as in system_clipboard.rs
use craft::platform::clipboard::ClipboardError;
use craft::ui::runtime::commands::ClipboardHandle;
use serde_json::{Value, json};

use crate::{WordApp, system_clipboard};

/// Largest picture file pasted (as `insert.picture` allows).
pub(crate) const MAX_FILE_BYTES: u64 = 200 << 20;
/// Most picture files one paste inserts.
const MAX_FILES: usize = 20;

/// PNG bytes for clipboard pixels, or why they can't be pasted. The platform read has checked the
/// size already.
pub fn png_from_rgba(width: usize, height: usize, rgba: Vec<u8>) -> Result<Vec<u8>, String> {
    let (Ok(w), Ok(h)) = (u32::try_from(width), u32::try_from(height)) else {
        return Err("the clipboard picture is too large to paste".into());
    };
    let img = image::RgbaImage::from_raw(w, h, rgba).ok_or("the clipboard picture is damaged (its size doesn't match its pixels)")?;
    wordcraft_geom::picture::encode_png(&image::DynamicImage::ImageRgba8(img)).map_err(|e| format!("couldn't read the clipboard picture: {e}"))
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

fn check_picture_file(path: &Path) -> Result<(), String> {
    // A clipboard path can name a pipe or device that reports no length and never ends.
    let md = std::fs::metadata(path).ok();
    let size = md.as_ref().map_or(0, |m| m.len());
    if md.as_ref().is_some_and(|m| !m.is_file()) {
        Err(format!("{} is not a regular file", path.display()))
    } else if size > MAX_FILE_BYTES {
        Err(format!("{} is larger than 200 MB", path.display()))
    } else {
        Ok(())
    }
}

/// The clipboard's copied picture files, when `text` is only their names, as Finder puts them
/// beside the files. `None` for any other text beside files: that is text to paste (#6609).
pub(crate) fn names_copied_pictures(clip: &ClipboardHandle, text: &str) -> Option<Vec<PathBuf>> {
    // Spaces at the ends of a line can belong to a file name, so each line stays as it is; a line of
    // nothing but white space is no name.
    let names: Vec<&str> = text.split(['\r', '\n']).filter(|l| !l.trim().is_empty()).take(MAX_FILES + 1).collect();
    if names.is_empty() || names.len() > MAX_FILES {
        return None;
    }
    let files = clip.read_files().ok().flatten()?;
    if files.len() > MAX_FILES || !files.iter().all(|f| is_picture_file(f)) {
        return None;
    }
    let fits = |name: &str, file: &Path| is_name_of(name, file) || is_name_of(name.trim(), file);
    // On macOS each copied file is an item of its own, and the clipboard's text is that of the first item alone.
    if let ([name], [first, _, ..]) = (&names[..], &files[..]) {
        return fits(name, first).then_some(files);
    }
    if files.len() != names.len() {
        return None;
    }
    // Each name is of one file and each file has one name: two files that share a stem don't let
    // one bare name stand for both and leave another line of the text unaccounted for.
    let of: Vec<Vec<usize>> = files.iter().map(|f| (0..names.len()).filter(|&i| fits(names[i], f)).collect()).collect();
    let mut file_of_name = vec![None; names.len()];
    (0..files.len()).all(|f| assign(f, &of, &mut file_of_name, &mut vec![false; names.len()])).then_some(files)
}

/// Give file `f` a name of its own, moving the names already given where that frees one
/// (augmenting-path matching). `of[f]` lists the names that fit file `f`.
fn assign(f: usize, of: &[Vec<usize>], file_of_name: &mut [Option<usize>], seen: &mut [bool]) -> bool {
    for &n in &of[f] {
        if std::mem::replace(&mut seen[n], true) {
            continue;
        }
        if file_of_name[n].is_none_or(|other| assign(other, of, file_of_name, seen)) {
            file_of_name[n] = Some(f);
            return true;
        }
    }
    false
}

/// Whether `name` is the name of `file`, with or without its extension (Finder can hide it). The file
/// system is asked too, as it can take another spelling of an accent for the same name.
fn is_name_of(name: &str, file: &Path) -> bool {
    let name = std::ffi::OsStr::new(name);
    if file.file_name() == Some(name) || file.file_stem() == Some(name) {
        return true;
    }
    let Ok(own) = std::fs::canonicalize(file) else { return false };
    let mut with_extension = name.to_owned();
    with_extension.push(".");
    with_extension.push(file.extension().unwrap_or_default());
    // One name in the file's own folder, never a path to somewhere else.
    [name, &with_extension]
        .into_iter()
        .any(|n| Path::new(n).file_name() == Some(n) && std::fs::canonicalize(file.with_file_name(n)).is_ok_and(|p| p == own))
}

/// Insert the picture files among `files`. `None` when none of them is a picture, so the usual
/// paste applies.
fn paste_files(app: &mut WordApp, files: Vec<PathBuf>) -> Option<Result<Value, String>> {
    let files: Vec<PathBuf> = files.into_iter().filter(|p| is_picture_file(p)).take(MAX_FILES).collect();
    if files.is_empty() {
        return None;
    }
    leave_equation(app);
    let mut r = Err(String::new());
    for path in files {
        r = match check_picture_file(&path) {
            Ok(()) => app.execute("insert.picture", json!({"path": path.to_string_lossy()})),
            Err(e) => {
                app.status(e.clone());
                Err(e)
            }
        };
        if r.is_err() {
            break;
        }
    }
    Some(r)
}

/// Preview inserting the captured picture files on a cloned [`wordcraft_engine::Session`].
/// Stops at the first validation or insertion failure while keeping any earlier insertions.
pub(crate) fn preview_captured_files(session: &mut wordcraft_engine::Session, files: &[PathBuf]) -> bool {
    let mut inserted = false;
    for path in files.iter().filter(|p| is_picture_file(p)).take(MAX_FILES) {
        if check_picture_file(path).is_err() || session.run("insert.picture", &json!({"path": path.to_string_lossy()})).is_err() {
            break;
        }
        inserted = true;
    }
    inserted
}

/// The picture files on the clipboard, for a menu to capture when it opens.
pub(crate) fn clipboard_picture_files(app: &WordApp) -> Vec<PathBuf> {
    let Some(clip) = system_clipboard::handle(app) else { return Vec::new() };
    let files = clip.read_files().ok().flatten().unwrap_or_default();
    files.into_iter().filter(|p| is_picture_file(p)).take(MAX_FILES).collect()
}

/// `insert.picture` doesn't leave an equation being edited the way the paste commands do (the
/// caret sits at its start), so leave it once there is a picture to insert: it lands after it.
fn leave_equation(app: &mut WordApp) {
    if app.session.math.is_some() {
        let _ = app.run("equation.exit", json!({}));
    }
}

/// Paste copied picture files, or the bitmap if allowed and there are no copied files.
pub(crate) fn paste(app: &mut WordApp, allow_bitmap: bool) -> Option<Result<Value, String>> {
    let clip = system_clipboard::handle(app)?;
    match clip.read_files().ok().flatten().filter(|f| !f.is_empty()) {
        Some(files) => paste_copied_files(app, files),
        None if !allow_bitmap => None,
        None => match bitmap_png(&clip) {
            Ok(Some(png)) => {
                leave_equation(app);
                Some(insert_bitmap(app, &png))
            }
            Ok(None) => None,
            Err(e) => {
                log::warn!("clipboard picture: {e}");
                app.status(e.clone());
                Some(Err(e))
            }
        },
    }
}

/// Paste the picture files among `files`, a list already read from the clipboard: a caller that has
/// checked it pastes that list, whatever the clipboard holds by now.
pub(crate) fn paste_copied_files(app: &mut WordApp, files: Vec<PathBuf>) -> Option<Result<Value, String>> {
    let r = paste_files(app, files)?;
    // Selected once, after the last picture: a selected picture is replaced by the next insert.
    app.select_inserted_picture(&r);
    Some(r)
}

/// Encode the bounded native bitmap through the same path for ordinary and mixed clipboard pastes.
pub(crate) fn bitmap_png(clip: &ClipboardHandle) -> Result<Option<Vec<u8>>, String> {
    let image = clip.read_image().map_err(|e| match e {
        ClipboardError::TooLarge { .. } => "the clipboard picture is too large to paste".to_string(),
        e => crate::i18n::fmt(tl!("The picture on the clipboard couldn't be read: {error}"), &[("error", &e.to_string())]),
    })?;
    image.map(|image| png_from_rgba(image.width as usize, image.height as usize, image.rgba)).transpose()
}

pub(crate) fn insert_bitmap(app: &mut WordApp, png: &[u8]) -> Result<Value, String> {
    let r = app.execute("insert.picture", json!({"data": wordcraft_engine::cmd::insert::base64_encode(png)}));
    app.select_inserted_picture(&r);
    r
}

/// The picture on the system clipboard as PNG (or the first copied picture file's bytes), for
/// Paste Special to offer. `None` when there is none, or it is too large or unreadable.
pub(crate) fn clipboard_png(clip: &ClipboardHandle) -> Option<Vec<u8>> {
    if let Some(image) = clip.read_image().ok().flatten() {
        return png_from_rgba(image.width as usize, image.height as usize, image.rgba).ok();
    }
    let path = clip.read_files().ok().flatten()?.into_iter().take(MAX_FILES).find(|p| is_picture_file(p))?;
    read_picture_file(&path, MAX_FILE_BYTES.min(wordcraft_engine::cmd::paste::MAX_PICTURE_BYTES as u64 / 4 * 3))
}

/// The bytes of the regular file at `path` when it holds at most `limit` of them; `None` for
/// anything else, such as a device like `/dev/zero` that never ends (#3692). A file that says it
/// is larger is refused before any of it is read.
fn read_picture_file(path: &Path, limit: u64) -> Option<Vec<u8>> {
    wordcraft_engine::io::read_regular_file_within(path, limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_clipboard::testing::{app_holding, app_holding_with_image_error, rgba8};
    use craft::platform::clipboard::{Flavor, RGBA8, URI_LIST};

    fn pictures(a: &mut WordApp) -> usize {
        a.session.run("arrange.selectionPane", &json!({})).unwrap().as_array().map(|x| x.len()).unwrap_or(0)
    }

    fn uri_list(paths: &[PathBuf]) -> Flavor {
        let lines: Vec<String> = paths.iter().map(|p| format!("file://{}\r\n", p.display())).collect();
        Flavor::new(URI_LIST, lines.concat().into_bytes())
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

    #[test]
    fn bitmap_only_paste_inserts_a_picture_during_equation_editing() {
        let mut app = app_holding(&[rgba8(4, 4, 200)]);
        app.run("insert.equation", json!({"linear": "abc"})).unwrap();
        assert!(app.session.math.is_some());
        app.run("edit.paste", json!({})).unwrap();
        let objects = app.session.run("arrange.selectionPane", &json!({})).unwrap();
        assert!(objects.as_array().is_some_and(|objects| objects.iter().any(|object| object["kind"] == "picture")));
    }

    /// Paste as Nested Table and Merge Formatting insert a bitmap-only clipboard like Paste does,
    /// also while an equation is being edited.
    #[test]
    fn bitmap_fallback_covers_merge_and_nested_table() {
        for id in ["edit.pasteMerge", "edit.pasteNestedTable"] {
            let mut app = app_holding(&[rgba8(4, 4, 200)]);
            app.run(id, json!({})).unwrap();
            assert_eq!(pictures(&mut app), 1, "{id}");

            let mut in_equation = app_holding(&[rgba8(4, 4, 200)]);
            in_equation.run("insert.equation", json!({"linear": "abc"})).unwrap();
            in_equation.run(id, json!({})).unwrap();
            assert_eq!(pictures(&mut in_equation), 1, "{id} in an equation");
        }
    }

    /// With nothing to insert, the picture paste leaves an equation being edited alone.
    #[test]
    fn picture_paste_keeps_the_equation_when_there_is_no_picture() {
        let mut empty = app_holding(&[]);
        empty.run("insert.equation", json!({"linear": "abc"})).unwrap();
        assert!(paste(&mut empty, true).is_none());
        assert!(empty.session.math.is_some());

        let mut unreadable = app_holding_with_image_error(&[rgba8(4, 4, 200)], Some("malformed bitmap"));
        unreadable.run("insert.equation", json!({"linear": "abc"})).unwrap();
        assert!(paste(&mut unreadable, true).is_some_and(|r| r.is_err()));
        assert!(unreadable.session.math.is_some());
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

    #[test]
    fn ordinary_paste_prefers_pixels_for_a_single_image_offer() {
        use craft::platform::clipboard::HTML;

        let url = "https://example.test/picture.png";
        let html = format!(r#"<meta http-equiv="content-type" content="text/html; charset=utf-8"><img src="{url}" alt="A &amp; B">"#);
        let url_and_alt = format!("{url}\r\nA & B");
        let title = "Picture title";
        let first_srcset_url = "https://example.test/picture-1x.png";
        let srcset_url = "https://example.test/picture-2x.png";
        let comma_srcset_url = "https://example.test/a,b.png";
        // A srcset URL with a space that is not ASCII whitespace is read whole (#8940).
        let nbsp_srcset_url = "https://example.test/a\u{a0}b.png";
        let offers = [
            (url, html.clone()),
            ("A & B", html.clone()),
            (&url_and_alt, html.clone()),
            (title, format!(r#"<img src="{url}" title="{title}">"#)),
            (srcset_url, format!(r#"<img src="{url}" srcset="{srcset_url} 2x">"#)),
            (srcset_url, format!(r#"<img src="{url}" srcset="{first_srcset_url} 1x, {srcset_url} 2x">"#)),
            (srcset_url, format!(r#"<img src="{url}" srcset="{first_srcset_url}, {srcset_url} 2x">"#)),
            (srcset_url, format!(r#"<img src="{url}" srcset="{comma_srcset_url} 1x, {srcset_url} 2x">"#)),
            (comma_srcset_url, format!(r#"<img src="{url}" srcset="{comma_srcset_url} 1x, {srcset_url} 2x">"#)),
            (nbsp_srcset_url, format!(r#"<img src="{url}" srcset="https://example.test/a&nbsp;b.png">"#)),
            // A srcset URL that ends with a non-breaking space, like the clipboard text beside it.
            ("https://example.test/a\u{a0}", format!(r#"<img src="{url}" srcset="https://example.test/a&nbsp; 2x">"#)),
        ];
        for (text, html) in offers {
            let mut app = app_holding(&[Flavor::text(text), Flavor::new(HTML, html.as_bytes().to_vec()), rgba8(4, 4, 200)]);
            app.run("edit.paste", json!({})).unwrap();
            assert_eq!(pictures(&mut app), 1, "clipboard text {text:?}");
            assert!(!app.session.doc.plain_text(wordcraft_doc::StoryRef::Body).contains(text));
            app.run("edit.undo", json!({})).unwrap();
            assert_eq!(pictures(&mut app), 0);
        }

        let false_matches = [
            ("b.png", format!(r#"<img src="{url}" srcset="{comma_srcset_url} 2x">"#)),
            ("1x", format!(r#"<img src="{url}" srcset="{first_srcset_url} 1x, {srcset_url} 2x">"#)),
            ("2x", format!(r#"<img src="{url}" srcset="{first_srcset_url} 1x, {srcset_url} 2x">"#)),
        ];
        for (false_match, html) in false_matches {
            let mut app = app_holding(&[Flavor::text(false_match), Flavor::new(HTML, html.into_bytes()), rgba8(4, 4, 200)]);
            app.run("edit.paste", json!({})).unwrap();
            assert_eq!(pictures(&mut app), 0, "clipboard text {false_match:?}");
            assert_eq!(app.session.doc.plain_text(wordcraft_doc::StoryRef::Body), false_match);
        }
    }

    #[test]
    fn single_image_offer_with_rtf_prefers_readable_pixels() {
        use craft::platform::clipboard::{HTML, RGBA8, RTF};

        let url = "https://example.test/picture.png";
        let html = Flavor::new(HTML, format!(r#"<img src="{url}">"#).into_bytes());
        let rtf = Flavor::new(RTF, br"{\rtf1\ansi Image fallback}".to_vec());
        let malformed = Flavor::new(RGBA8, vec![1, 0, 0, 0, 1, 0, 0, 0]);
        let paste = |bitmap| {
            let mut app = app_holding(&[Flavor::text(url), html.clone(), rtf.clone(), bitmap]);
            app.run("edit.paste", json!({})).unwrap();
            app
        };

        assert_eq!(pictures(&mut paste(rgba8(4, 4, 200))), 1);

        let mut app = paste(malformed);
        assert_eq!(pictures(&mut app), 0);
        assert_eq!(app.session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Image fallback");
    }

    #[test]
    fn ordinary_paste_falls_back_to_pixels_when_rich_formats_have_no_content() {
        use craft::platform::clipboard::{HTML, RTF};

        let linked_image = br#"<a href="https://example.test/"><img src="https://example.test/picture.png"></a>"#;
        for markup in [Flavor::new(HTML, linked_image.to_vec()), Flavor::new(RTF, br"{\rtf1\ansi}".to_vec())] {
            let mut app = app_holding(&[rgba8(4, 4, 200), markup]);
            let before = app.session.undo_depth();
            app.run("edit.paste", json!({})).unwrap();
            assert_eq!(pictures(&mut app), 1);
            assert_eq!(wordcraft_render::image_size(app.session.doc.media.values().next().unwrap()), Some((4, 4)));
            assert_eq!(app.session.undo_depth(), before + 1);
            app.run("edit.undo", json!({})).unwrap();
            assert_eq!(pictures(&mut app), 0);
            assert_eq!(app.session.undo_depth(), before);
        }
    }

    #[test]
    fn empty_rich_paste_distinguishes_unreadable_and_absent_bitmaps() {
        use craft::platform::clipboard::RTF;
        use wordcraft_doc::StoryRef;

        let empty_rtf = Flavor::new(RTF, br"{\rtf1\ansi}".to_vec());
        let malformed = Flavor::new(RGBA8, vec![1, 0, 0, 0, 1, 0, 0, 0]);
        let mut absent = app_holding(std::slice::from_ref(&empty_rtf));
        let before = absent.session.undo_depth();
        let nothing = system_clipboard::nothing_to_paste(&absent);
        assert_eq!(absent.run("edit.paste", json!({})).unwrap_err(), nothing);
        assert_eq!(absent.session.undo_depth(), before);

        let mut unreadable = app_holding_with_image_error(&[empty_rtf.clone(), malformed.clone()], Some("malformed bitmap"));
        let before = unreadable.session.undo_depth();
        let error = unreadable.run("edit.paste", json!({})).unwrap_err();
        assert!(error.contains("malformed bitmap"), "{error}");
        assert_eq!(unreadable.status_message().unwrap().text.as_str(), error);
        assert_eq!(unreadable.session.undo_depth(), before);
        assert_eq!(pictures(&mut unreadable), 0);

        let mut with_text = app_holding_with_image_error(&[empty_rtf, malformed, Flavor::text("usable text")], Some("malformed bitmap"));
        with_text.run("edit.paste", json!({})).unwrap();
        assert_eq!(with_text.session.doc.plain_text(StoryRef::Body), "usable text");
        assert_eq!(pictures(&mut with_text), 0);
    }

    #[test]
    fn fallback_pixels_do_not_override_rich_content_or_a_refused_paste() {
        use craft::platform::clipboard::{HTML, RTF};
        use wordcraft_doc::StoryRef;

        let empty_rtf = Flavor::new(RTF, br"{\rtf1\ansi}".to_vec());
        let rich_html = Flavor::new(HTML, b"<p><strong>Rich content</strong></p>".to_vec());
        let mut app = app_holding(&[rgba8(4, 4, 200), rich_html]);
        app.run("edit.paste", json!({})).unwrap();
        assert_eq!(app.session.doc.plain_text(StoryRef::Body), "Rich content");
        assert_eq!(pictures(&mut app), 0);

        let mut app = app_holding(&[rgba8(4, 4, 200), empty_rtf.clone()]);
        app.session.doc.settings.protection = Some("readOnly".into());
        let err = app.run("edit.paste", json!({})).unwrap_err();
        assert!(err.contains("edit.paste:") && err.contains("read only"), "{err}");
        assert_eq!(pictures(&mut app), 0);

        let mut app = app_holding(&[rgba8(4, 4, 200), empty_rtf]);
        app.run("insert.equation", json!({"linear": "abc"})).unwrap();
        assert!(app.session.math.is_some());
        assert!(app.run("edit.paste", json!({})).is_err());
        assert_eq!(pictures(&mut app), 0);
    }

    #[test]
    fn ordinary_paste_preserves_urls_rich_selections_and_unreadable_images() {
        use craft::platform::clipboard::{HTML, RGBA8};

        let url = "https://example.test/picture.png";
        let img = format!(r#"<img src="{url}">"#);
        let rich = format!("<p><strong>Caption</strong>{img}</p>");
        let good = rgba8(4, 4, 200);
        let bad = Flavor::new(RGBA8, vec![1, 0, 0, 0, 1, 0, 0, 0]);
        for (markup, bitmap, text, expected) in
            [(None, good.clone(), url, url), (Some(rich.as_str()), good, "Caption", "Caption"), (Some(img.as_str()), bad, url, url)]
        {
            let mut flavors = vec![Flavor::text(text), bitmap];
            if let Some(markup) = markup {
                flavors.push(Flavor::new(HTML, markup.as_bytes().to_vec()));
            }
            let mut app = app_holding(&flavors);
            app.run("edit.paste", json!({})).unwrap();
            assert_eq!(pictures(&mut app), 0);
            assert_eq!(app.session.doc.plain_text(wordcraft_doc::StoryRef::Body), expected);
        }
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

    /// Finder's Copy puts the names of the files beside them as text: Paste inserts the pictures.
    /// Text that is more than their names is pasted, and so is the name of a file that is no picture.
    #[test]
    fn copied_picture_files_win_over_their_names() {
        use craft::platform::clipboard::TEXT;
        let dir = std::env::temp_dir().join(format!("wc-copied-names-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (shot, scan, notes) = (dir.join("Screenshot 13.08.png"), dir.join("scan.jpg"), dir.join("notes.txt"));
        for f in [&shot, &scan, &notes] {
            std::fs::write(f, png_from_rgba(4, 4, vec![200; 64]).unwrap()).unwrap();
        }
        // Another name for the same file, as an accent spelled in another way is on macOS.
        #[cfg(unix)]
        std::os::unix::fs::symlink(&shot, dir.join("other.png")).unwrap();
        let one = std::slice::from_ref(&shot);
        let both = [shot.clone(), scan.clone()];
        let mut cases: Vec<(&[PathBuf], &str, usize)> = vec![
            (one, "Screenshot 13.08.png", 1),
            (one, "Screenshot 13.08", 1),
            (&both, "Screenshot 13.08.png\nscan.jpg", 2),
            (&both, "scan\rScreenshot 13.08\r", 2),
            // What the macOS read gives for both: the text of the first.
            (&both, "Screenshot 13.08.png", 2),
            (one, "See Screenshot 13.08.png", 0),
            (one, "Screenshot 13.08.png\nfrom Monday", 0),
            (&both, "scan.jpg", 0),
            (&[], "Screenshot 13.08.png", 0),
        ];
        #[cfg(unix)]
        cases.extend([(one, "other.png", 1), (one, "other", 1)]);
        // More files than one paste inserts stay their names, instead of being cut short.
        let many: Vec<PathBuf> = std::iter::once(shot.clone()).chain((0..MAX_FILES).map(|i| dir.join(format!("{i}.png")))).collect();
        cases.push((&many, "Screenshot 13.08.png", 0));
        let (no_picture, mixed) = ([notes.clone()], [shot.clone(), notes.clone()]);
        cases.extend([(&no_picture[..], "notes.txt", 0), (&mixed[..], "Screenshot 13.08.png\nnotes.txt", 0)]);
        let results: Vec<_> = cases
            .iter()
            .flat_map(|(files, text, want)| [(files, text, want, json!({})), (files, text, want, json!({system_clipboard::PASTE_EVENT_TEXT: text}))])
            .map(|(files, text, want, params)| {
                let mut flavors = vec![Flavor::new(TEXT, text.as_bytes().to_vec())];
                if !files.is_empty() {
                    flavors.push(uri_list(files));
                }
                let mut a = app_holding(&flavors);
                let r = a.run("edit.paste", params);
                let body = a.session.doc.plain_text(wordcraft_doc::StoryRef::Body);
                (r.is_ok(), pictures(&mut a), body.contains(&text[..4]), *want, *text)
            })
            .collect();
        let _ = std::fs::remove_dir_all(&dir);
        for (ok, inserted, as_text, want, text) in results {
            assert_eq!((ok, inserted, as_text), (true, want, want == 0), "{text:?}");
        }
    }

    /// Names match the copied files one to one, keep the spaces of a file name, and fall back to
    /// text, with no picture left behind, when one can't be inserted.
    #[test]
    fn copied_names_match_files_one_to_one() {
        use craft::platform::clipboard::TEXT;
        let dir = std::env::temp_dir().join(format!("wc-copied-names-1-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = png_from_rgba(4, 4, vec![200; 64]).unwrap();
        let (a_png, a_jpg, spaced, broken) = (dir.join("a.png"), dir.join("a.jpg"), dir.join(" shot.png"), dir.join("broken.png"));
        for f in [&a_png, &a_jpg, &spaced] {
            std::fs::write(f, &png).unwrap();
        }
        std::fs::write(&broken, b"not a picture").unwrap();
        let ab = [a_png.clone(), a_jpg.clone()];
        let (one, bad, half) = ([spaced.clone()], [broken.clone()], [a_png.clone(), broken.clone()]);
        let cases: [(&[PathBuf], &str, usize); 6] = [
            (&ab, "a.png\na.jpg", 2),
            (&ab, "a\na", 2),
            (&ab, "a\ncaption", 0),
            (&one, " shot.png", 1),
            (&bad, "broken.png", 0),
            (&half, "a.png\nbroken.png", 0),
        ];
        let results: Vec<_> = cases
            .iter()
            .map(|(files, text, want)| {
                let mut a = app_holding(&[Flavor::new(TEXT, text.as_bytes().to_vec()), uri_list(files)]);
                a.status("earlier message");
                a.session.recording = Some(("macro".into(), Vec::new()));
                let r = a.run("edit.paste", json!({}));
                let body = a.session.doc.plain_text(wordcraft_doc::StoryRef::Body);
                let status = a.status.as_ref().map(|s| s.text.clone());
                let recorded = a.session.recording.iter().flat_map(|(_, steps)| steps).any(|(id, _)| id == "insert.picture");
                (r.is_ok(), pictures(&mut a), body.contains(text.lines().last().unwrap().trim()), recorded, status, *want, *text)
            })
            .collect();
        let _ = std::fs::remove_dir_all(&dir);
        for (ok, inserted, as_text, recorded, status, want, text) in results {
            assert_eq!((ok, inserted, as_text), (true, want, want == 0), "{text:?}");
            // A macro doesn't replay a picture that was taken back.
            assert_eq!(recorded, want > 0, "{text:?}");
            // The error of a picture that wouldn't go in doesn't stay beside the pasted names.
            assert_eq!(status.as_deref(), Some("earlier message"), "{text:?}");
        }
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

    #[test]
    fn preview_captured_files_stops_at_first_failure_and_keeps_earlier_insertions() {
        let dir = std::env::temp_dir().join(format!("wc-preview-captured-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let good1 = dir.join("good1.png");
        let good2 = dir.join("good2.png");
        let bad_png = dir.join("bad.png");
        let notes = dir.join("notes.txt");
        let png_bytes = png_from_rgba(4, 4, vec![200; 64]).unwrap();
        std::fs::write(&good1, &png_bytes).unwrap();
        std::fs::write(&good2, &png_bytes).unwrap();
        std::fs::create_dir_all(&bad_png).unwrap();
        std::fs::write(&notes, "notes").unwrap();

        let count_pictures =
            |session: &mut wordcraft_engine::Session| session.run("arrange.selectionPane", &json!({})).unwrap().as_array().map_or(0, Vec::len);

        // No picture files -> no preview.
        let mut session = wordcraft_engine::Session::new(wordcraft_doc::Document::from_text(""));
        assert!(!preview_captured_files(&mut session, std::slice::from_ref(&notes)));
        assert_eq!(count_pictures(&mut session), 0);

        // First picture file fails -> no preview, even if a later file is valid.
        let mut session = wordcraft_engine::Session::new(wordcraft_doc::Document::from_text(""));
        assert!(!preview_captured_files(&mut session, &[bad_png.clone(), good1.clone()]));
        assert_eq!(count_pictures(&mut session), 0);

        // Earlier insertion succeeds, later file fails -> keeps earlier insertion and stops.
        let mut session = wordcraft_engine::Session::new(wordcraft_doc::Document::from_text(""));
        assert!(preview_captured_files(&mut session, &[notes, good1.clone(), bad_png, good2.clone()]));
        assert_eq!(count_pictures(&mut session), 1);

        // All picture files succeed -> inserts all of them.
        let mut session = wordcraft_engine::Session::new(wordcraft_doc::Document::from_text(""));
        assert!(preview_captured_files(&mut session, &[good1, good2]));
        assert_eq!(count_pictures(&mut session), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
