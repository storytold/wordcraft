//! The system clipboard for the Paste and Copy commands (#584, #687, #833).
//!
//! Everything goes through the installed clipboard, reached with `ClipboardHandle::of(ctx)`:
//! another program's formatted copy as HTML or RTF (Paste keeps its formatting, Merge Formatting
//! its emphasis), a picture for Paste Special, and the names of the formats there so a paste that
//! finds nothing usable says what the clipboard holds instead of "empty". Everything read here
//! comes from other programs: the platform read bounds every size, and the text payloads are
//! capped again before they reach the engine.

use std::sync::Arc;

use craft::platform::clipboard::{ClipboardError, HTML, RTF, Written};
// PLAN(app-hub): craft facade path of the framework's clipboard handle, and the craft-platform dependency
use craft::ui::runtime::commands::{ClipItem, ClipboardHandle};
use serde_json::Value;
use wordcraft_engine::cmd::paste::{MAX_PASTE_BYTES, MAX_PICTURE_BYTES};

use crate::{WordApp, paste_picture};

/// Longest side of a copied picture, in pixels.
const MAX_SIDE: usize = 16_000;
/// Most pixels in a copied picture (200 MB of RGBA).
const MAX_PIXELS: usize = 50_000_000;

/// The commands that paste the clipboard.
pub(crate) fn is_paste(id: &str) -> bool {
    matches!(id, "edit.paste" | "edit.pasteText" | "edit.pasteMerge" | "edit.pasteNestedTable" | "edit.pasteSpecial")
}

/// Most format names an error lists.
const MAX_NAMES: usize = 6;
/// Longest format name shown.
const MAX_NAME_CHARS: usize = 60;

/// The clipboard of the app's window; `None` before the app has a context.
pub(crate) fn handle(app: &WordApp) -> Option<ClipboardHandle> {
    app.ctx.as_ref().map(ClipboardHandle::of)
}

/// The text of the `mime` flavour of the clipboard when it is there, not blank and within
/// [`MAX_PASTE_BYTES`].
fn read_markup(clip: &ClipboardHandle, mime: &str) -> Option<String> {
    let flavor = clip.read(&[mime]).ok().flatten()?;
    if flavor.data.len() > MAX_PASTE_BYTES {
        return None;
    }
    Some(String::from_utf8_lossy(&flavor.data).into_owned()).filter(|t| !t.trim().is_empty())
}

/// A browser image copy can carry a source address or the image's alt text alongside the bitmap.
fn single_image_offer(html: &str, text: Option<&str>) -> bool {
    use craft_html::{Lexer, Token, srcset_urls, unescape};
    use wordcraft_engine::cmd::paste::html_fragment;

    let fragment = html_fragment(html);
    if fragment.len() > 64 << 10 {
        return false;
    }
    let mut image = None;
    let wrapper = |name: &str| matches!(name, "html" | "body" | "head" | "div" | "span" | "p");
    for token in Lexer::new(fragment) {
        match token {
            Token::Start(tag) if tag.name == "img" && image.is_none() => {
                image = Some((
                    tag.attr("src").unwrap_or_default(),
                    tag.attr("alt").unwrap_or_default(),
                    tag.attr("title").unwrap_or_default(),
                    tag.attr("srcset").unwrap_or_default(),
                ));
            }
            Token::Start(tag) if wrapper(&tag.name) && tag.attrs.is_empty() => {}
            Token::Start(tag) if tag.name == "meta" && tag.attrs.len() == 1 && tag.has("charset") => {}
            Token::Start(tag)
                if tag.name == "meta"
                    && tag.attrs.len() == 2
                    && tag.raw_attr("http-equiv").is_some_and(|value| value.eq_ignore_ascii_case("content-type"))
                    && tag.has("content") => {}
            Token::End(name) if wrapper(&name) => {}
            Token::Text(text) if unescape(text).trim().is_empty() => {}
            _ => return false,
        }
    }
    let Some((src, alt, title, srcset)) = image else { return false };
    let text = text.unwrap_or_default().trim();
    let alt = alt.trim();
    let src = src.trim();
    let title = title.trim();
    let srcset = srcset.trim();
    text.is_empty()
        || text == alt
        || text == title
        || text == src
        || srcset_urls(srcset).any(|url| url.trim() == text)
        || text.split_once('\n').is_some_and(|(address, description)| address.trim() == src && description.trim() == alt)
}

pub(crate) enum PasteFill {
    Continue,
    BitmapIfEmpty,
    Handled(Result<Value, String>),
}

/// Internal `edit.paste` param: the text of the platform's paste event, used by [`fill`] only to detect
/// a clipboard that changed since the event. `fill` removes it; it is never explicit paste content.
pub(crate) const PASTE_EVENT_TEXT: &str = "pasteEventText";

/// Add what the system clipboard holds to a paste command's params: its text (the ribbon and
/// context-menu Paste send none), its HTML and RTF, and for Paste Special its picture. Params a
/// caller already gave are kept. For ordinary desktop Paste, unusable rich formats may leave
/// a bitmap to try after the engine checks the content.
pub(crate) fn fill(app: &mut WordApp, id: &str, params: &mut Value) -> PasteFill {
    if !is_paste(id) {
        return PasteFill::Continue;
    }
    let Some(o) = params.as_object_mut() else { return PasteFill::Continue };
    // Taken out first so the internal key never reaches the engine, whatever happens below.
    let event_text = o.remove(PASTE_EVENT_TEXT).and_then(|v| v.as_str().map(|t| t.replace("\r\n", "\n")));
    let Some(clip) = handle(app) else {
        // No clipboard to read: the event's text is all there is to paste.
        if let Some(t) = event_text
            && !o.contains_key("text")
        {
            o.insert("text".into(), Value::String(t));
        }
        return PasteFill::Continue;
    };
    let explicit = ["text", "html", "rtf", "picture"].iter().any(|k| o.contains_key(*k));
    if let Some(event_text) = event_text {
        let live_text = clip.read_text().ok().flatten().map(|t| t.replace("\r\n", "\n"));
        if live_text.as_deref() != Some(event_text.as_str()) {
            // The clipboard changed (e.g. an external tool restored the prior clipboard) after
            // `Event::Paste` captured its text: paste that text and attach nothing stale (HTML,
            // RTF, ownership, pictures) from the clipboard.
            if !o.contains_key("privateClipboard") {
                o.insert("privateClipboard".into(), Value::Bool(false));
            }
            if !o.contains_key("text") {
                o.insert("text".into(), Value::String(event_text));
            }
            return PasteFill::Continue;
        }
    }
    // A caller that captured ownership already (Paste Special's dialog) keeps that value.
    if !o.contains_key("privateClipboard") {
        let own = app.clipboard_published && clip.holds_ours();
        o.insert("privateClipboard".into(), Value::Bool(own));
    }
    let owned = app.session.clipboard.is_some() && o.get("privateClipboard").and_then(Value::as_bool) == Some(true);
    let ordinary = id == "edit.paste" && !explicit && !owned;
    if !o.contains_key("text")
        && let Some(text) = clip.read_text().ok().flatten().filter(|t| !t.is_empty())
    {
        if ordinary
            && app.session.math.is_none()
            && paste_picture::names_picture_files(&text)
            && let Some(r) = paste_picture::paste(app, true)
        {
            return PasteFill::Handled(r);
        }
        o.insert("text".into(), Value::String(text));
    }
    // Keep Text Only needs nothing more; a caller that passed formats of its own (an agent, Paste
    // Special's OK) has them already.
    if id == "edit.pasteText" || ["html", "rtf", "picture"].iter().any(|k| o.contains_key(*k)) {
        return PasteFill::Continue;
    }
    if let Some(html) = read_markup(&clip, HTML) {
        o.insert("html".into(), Value::String(html));
    }
    if let Some(rtf) = read_markup(&clip, RTF) {
        o.insert("rtf".into(), Value::String(rtf));
    }
    if ordinary {
        let text = o.get("text").and_then(Value::as_str);
        let html = o.get("html").and_then(Value::as_str);
        if text.is_none() && html.is_none() && !o.contains_key("rtf") {
            return paste_picture::paste(app, true).map_or(PasteFill::Continue, PasteFill::Handled);
        }
        if text.is_none()
            && app.session.math.is_none()
            && let Some(r) = paste_picture::paste(app, false)
        {
            return PasteFill::Handled(r);
        }
        if app.session.math.is_none()
            && !cfg!(target_arch = "wasm32")
            && html.is_some_and(|html| single_image_offer(html, text))
            && let Ok(Some(png)) = paste_picture::bitmap_png(&clip)
        {
            return PasteFill::Handled(paste_picture::insert_bitmap(app, &png));
        }
        if text.is_none() && app.session.math.is_none() && !cfg!(target_arch = "wasm32") {
            return PasteFill::BitmapIfEmpty;
        }
    }
    // Native bitmap/image formats are for other programs. Our own paste keeps the original
    // fragment (size, cropping and floating-picture properties), while its owner mark lasts.
    if owned {
        o.insert("text".into(), Value::String(app.session.clipboard_text.clone()));
    }
    if id == "edit.pasteSpecial"
        && let Some(png) = paste_picture::clipboard_png(app)
    {
        let data = wordcraft_engine::cmd::insert::base64_encode(&png);
        if data.len() <= MAX_PICTURE_BYTES {
            o.insert("picture".into(), Value::String(data));
        }
    }
    PasteFill::Continue
}

/// Return whether the command result `r` contains any copied payload (text, HTML, RTF, or MathML).
fn has_copied_content(r: &Value) -> bool {
    let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("");
    !s("text").is_empty() || !s("html").is_empty() || !s("rtf").is_empty() || !s("mathml").is_empty()
}

/// Offer `items` to the system clipboard, falling back to `ctx.copy_text` with `plain_text` when
/// the system clipboard is unreachable (e.g. Linux Wayland/Flatpak without `data-control` or X11
/// access, #10254). Returns whether native clipboard ownership was published.
pub(crate) fn offer_or_copy_text(ctx: &egui::Context, items: &[ClipItem], plain_text: &str) -> bool {
    let result = ClipboardHandle::of(ctx).offer(items);
    if let Err(e) = &result {
        log::warn!("clipboard: {e}");
    }
    if matches!(result, Err(ClipboardError::Unavailable)) && !plain_text.is_empty() {
        ctx.copy_text(plain_text.to_owned());
    }
    matches!(result, Ok(Written::Written))
}

/// Put what Copy or Cut returned on the system clipboard: a lone picture as an image with its
/// HTML and text; anything else as text, HTML and RTF (equations as MathML, #816; a lone
/// equation in the MathML formats too, #1297; formatting for other programs, #1523).
///
/// When `r` contains no copied content (e.g. Copy on a collapsed selection),
/// this does nothing: it avoids overwriting external clipboard contents with
/// previously-copied fragments or modifying the published ownership state.
pub(crate) fn put_result(app: &mut WordApp, ctx: &egui::Context, r: &Value) {
    if !has_copied_content(r) {
        return;
    }
    let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("");
    let item = |make: fn(Arc<str>) -> ClipItem, text: &str| (!text.is_empty()).then(|| make(Arc::from(text)));
    let items: Vec<ClipItem> = match copied_image(app) {
        Some(Ok(image)) => {
            [Some(ClipItem::Image(Arc::new(image))), item(ClipItem::Html, s("html")), item(ClipItem::Text, s("text"))].into_iter().flatten().collect()
        }
        Some(Err(e)) => {
            app.clipboard_published = false;
            app.status(format!("Couldn't copy the picture: {e}"));
            return;
        }
        None => {
            [item(ClipItem::Text, s("text")), item(ClipItem::Html, s("html")), item(ClipItem::Rtf, s("rtf")), item(ClipItem::MathMl, s("mathml"))]
                .into_iter()
                .flatten()
                .collect()
        }
    };
    app.clipboard_published = offer_or_copy_text(ctx, &items, s("text"));
    // Copy also publishes plain text to PRIMARY when middle-click paste is enabled.
    if app.session.prefs.middle_click_paste
        && let Some(set) = &app.services.set_primary_text
    {
        let _ = set(s("text"));
    }
}

/// The document's selection last put on the primary selection (#1934): which document held it,
/// its revision and the range it covered, so the same selection isn't put there again while an
/// edit under the same range is.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SharedSelection {
    /// Which document the selection was in ([`wordcraft_engine::Session::document_id`]).
    pub doc: u64,
    /// The document's revision then ([`wordcraft_engine::Session::rev`]): an edit or a reformat
    /// under the same range changes the text, so it is published again.
    pub rev: u64,
    /// The selection's range, as the session orders it.
    pub range: (wordcraft_doc::Pos, wordcraft_doc::Pos),
}

/// Put the document's selection on the primary selection (#1934).
///
/// The primary selection is the mouse selection programs share on Linux, and it is what a middle
/// click pastes. The freedesktop clipboard spec makes it "the current selection": selecting text
/// here puts it there, so a middle click in another program pastes what is selected here, as it
/// does with a browser's selection. A copy puts it there too (see [`put_result`]), but that is not
/// enough: a selection made without a copy is the current selection all the same.
///
/// Only with "Use the middle mouse button to paste instead of autoscroll" on: without it
/// WordCraft never reads the primary selection, so it leaves the mouse selection to the programs
/// that share it. The text is plain (a selection carries no formatting) and bounded by
/// [`MAX_PASTE_BYTES`], as a paste from another program is.
///
/// A selection that is still moving isn't published: while a button is down it changes with the
/// pointer, and it settles when the pointer comes up, which is when it is published. The same
/// selection isn't published twice — but a different document, an edit or a reformat under the
/// same range is, since the text changed, and a collapsed selection forgets the record, so a
/// selection made again after another program took the primary selection is published again. A
/// selection too large to paste isn't published at all, and is remembered as skipped so it isn't
/// read afresh on every frame.
pub(crate) fn share_selection(app: &mut WordApp, ctx: &egui::Context) {
    if !app.session.prefs.middle_click_paste {
        return;
    }
    if ctx.input(|i| i.pointer.any_down()) {
        // The selection is still moving.
        return;
    }
    if app.session.sel.is_collapsed() {
        // Nothing is selected: what is on the primary selection stays until the next selection,
        // and the record goes so selecting the same range again publishes it again.
        app.shared_selection = None;
        return;
    }
    let Some(set) = &app.services.set_primary_text else {
        return;
    };
    let doc = app.session.document_id();
    let rev = app.session.rev();
    let range = app.session.sel.ordered();
    if app.shared_selection.as_ref().is_some_and(|s| s.doc == doc && s.rev == rev && s.range == range) {
        return;
    }
    // Recorded before the text is read: a selection too large to publish is not rebuilt on every
    // frame while it stays selected.
    app.shared_selection = Some(SharedSelection { doc, rev, range });
    let text = app.session.selected_text();
    if text.is_empty() || text.len() > MAX_PASTE_BYTES {
        return;
    }
    let _ = set(&text);
}

/// RGBA8 pixels as an egui image, refused when the length doesn't match the size.
fn color_image(width: usize, height: usize, rgba: &[u8]) -> Result<egui::ColorImage, String> {
    if width.checked_mul(height).and_then(|n| n.checked_mul(4)) != Some(rgba.len()) {
        return Err("the picture's size doesn't match its pixels".into());
    }
    Ok(egui::ColorImage::from_rgba_unmultiplied([width, height], rgba))
}

/// Extract the single copied image from the clipboard fragment, if that is all that was copied.
fn copied_image(app: &WordApp) -> Option<Result<egui::ColorImage, String>> {
    use wordcraft_doc::{Block, para::InlineObject};
    let fragment = app.session.clipboard.as_ref()?;
    let [Block::Para(para)] = fragment.blocks.as_slice() else { return None };
    let [InlineObject::Image { media, .. }] = para.objects.as_slice() else { return None };
    if para.text != wordcraft_doc::para::OBJ.to_string() {
        return None;
    }
    let bytes = fragment.media.get(media).or_else(|| app.session.doc.media.get(media))?;
    Some(match wordcraft_render::metafile_size(bytes) {
        Some((w, h, _)) => {
            let rect = wordcraft_geom::Rect::new(0.0, 0.0, w, h);
            let items = [wordcraft_layout::display::Draw::Image {
                rect,
                media: media.clone(),
                crop: [0.0; 4],
                link: None,
                alpha: 1.0,
                alt: String::new(),
                fx: Default::default(),
                decorative: false,
            }];
            let doc = fragment.to_document();
            let image = wordcraft_render::render_items(&doc, &items, rect, 96.0 / 72.0, &Default::default());
            color_image(image.width as usize, image.height as usize, &image.to_straight())
        }
        None => decode_image(bytes),
    })
}

/// Decode raster image bytes into an unpremultiplied RGBA8 image under bounded size limits.
fn decode_image(bytes: &[u8]) -> Result<egui::ColorImage, String> {
    if bytes.len() as u64 > paste_picture::MAX_FILE_BYTES {
        return Err("the picture file is larger than 200 MB".into());
    }
    let (w, h) = wordcraft_geom::picture::dimensions(bytes).ok_or_else(|| "unsupported or unreadable picture".to_string())?;
    let pixels = (w as usize).checked_mul(h as usize);
    if w == 0 || h == 0 || w as usize > MAX_SIDE || h as usize > MAX_SIDE || pixels.is_none_or(|n| n > MAX_PIXELS) {
        return Err(format!("the picture is too large to copy ({w} × {h} pixels)"));
    }
    let budget = (MAX_PIXELS as u64).saturating_mul(8);
    let img = wordcraft_geom::picture::decode_for_drawing(bytes, budget, MAX_SIDE as u32).map_err(|e| e.to_string())?;
    color_image(w as usize, h as usize, &img.into_rgba8().into_raw())
}

/// Format names worth showing: not the clipboard protocol's own bookkeeping targets.
fn shown(name: &str) -> bool {
    let n = name.trim();
    !n.is_empty()
        && !matches!(n, "TARGETS" | "TIMESTAMP" | "MULTIPLE" | "SAVE_TARGETS" | "DELETE" | "INCR")
        && !n.starts_with("chromium/")
        && !n.starts_with("application/x-qt-")
}

/// What to say when a paste found nothing it can use: the formats on the clipboard when it lists
/// them (#833), else that it is empty.
pub(crate) fn nothing_to_paste(app: &WordApp) -> String {
    let names: Vec<String> = handle(app).map(|h| h.formats()).unwrap_or_default();
    let mut shown_names: Vec<String> = Vec::new();
    for n in names.iter().filter(|n| shown(n)) {
        let n: String = n.trim().chars().take(MAX_NAME_CHARS).collect();
        if !shown_names.contains(&n) {
            shown_names.push(n);
        }
    }
    if shown_names.is_empty() {
        return "the clipboard is empty".into();
    }
    let more = shown_names.len().saturating_sub(MAX_NAMES);
    shown_names.truncate(MAX_NAMES);
    let mut list = shown_names.join(", ");
    if more > 0 {
        list.push_str(&format!(" and {more} more"));
    }
    format!("nothing on the clipboard can be pasted here (it holds {list})")
}

/// A paste that found the clipboard empty, explained (#833): the status bar says what is there.
pub(crate) fn explain(app: &mut WordApp, id: &str, r: Result<Value, String>) -> Result<Value, String> {
    match r {
        Err(e) if is_paste(id) && e == "the clipboard is empty" => {
            let e = nothing_to_paste(app);
            app.status(e.clone());
            Err(e)
        }
        r => r,
    }
}

/// An app over an installed in-memory clipboard, for the paste and picture tests.
#[cfg(test)]
pub(crate) mod testing {
    use std::path::PathBuf;

    use craft::platform::clipboard::{Clipboard, ClipboardBackend, ClipboardError, ClipboardImage, Flavor, MemoryClipboard, RGBA8, URI_LIST};
    use wordcraft_engine::Session;

    use crate::{Services, WordApp};

    /// [`MemoryClipboard`] that also answers `read_files` from a held `text/uri-list`, as the system and event
    /// clipboards do (the framework's memory clipboard answers none, so a test of copied files would find the
    /// clipboard holding only the list's text).
    struct FilesClipboard(MemoryClipboard, Option<&'static str>);

    impl ClipboardBackend for FilesClipboard {
        fn write(&mut self, flavors: &[Flavor]) -> Result<usize, ClipboardError> {
            self.0.write(flavors)
        }

        fn read(&mut self, mimes: &[&str], limit: u64) -> Result<Option<Flavor>, ClipboardError> {
            self.0.read(mimes, limit)
        }

        fn read_image(&mut self, limit: u64) -> Result<Option<ClipboardImage>, ClipboardError> {
            if let Some(error) = self.1 {
                return Err(ClipboardError::Other(error.into()));
            }
            self.0.read_image(limit)
        }

        fn read_files(&mut self, limit: usize) -> Result<Option<Vec<PathBuf>>, ClipboardError> {
            let Some(list) = self.0.read(&[URI_LIST], u64::MAX)? else { return Ok(None) };
            let files: Vec<PathBuf> = String::from_utf8_lossy(&list.data)
                .lines()
                .filter_map(|line| line.trim().strip_prefix("file://").map(PathBuf::from).filter(|path| path.is_absolute()))
                .take(limit.saturating_add(1))
                .collect();
            Ok((!files.is_empty()).then_some(files))
        }

        fn has(&mut self, mimes: &[&str]) -> bool {
            self.0.has(mimes)
        }

        fn formats(&mut self) -> Vec<String> {
            self.0.formats()
        }
    }

    /// An empty document whose window's clipboard holds `flavors`.
    pub(crate) fn app_holding(flavors: &[Flavor]) -> WordApp {
        app_holding_with_image_error(flavors, None)
    }

    /// Supply a backend read error for bitmap offers the memory clipboard would treat as absent.
    pub(crate) fn app_holding_with_image_error(flavors: &[Flavor], image_error: Option<&'static str>) -> WordApp {
        let mut clipboard = Clipboard::new(FilesClipboard(MemoryClipboard::default(), image_error));
        if !flavors.is_empty() {
            let _ = clipboard.write(flavors).unwrap();
        }
        let ctx = egui::Context::default();
        // PLAN: assumed craft::ui::install(&Context, InstallSpec) and craft::ui::testing::install_spec() from craft-ui-contract
        craft::ui::install(&ctx, crate::test_harness::install_spec().clipboard(clipboard)).unwrap();
        let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
        a.ctx = Some(ctx);
        a
    }

    /// A `width` × `height` picture of one grey value, as an `RGBA8` flavour.
    pub(crate) fn rgba8(width: u32, height: u32, value: u8) -> Flavor {
        let mut data = Vec::new();
        data.extend_from_slice(&width.to_le_bytes());
        data.extend_from_slice(&height.to_le_bytes());
        data.extend(std::iter::repeat_n(value, (width * height * 4) as usize));
        Flavor::new(RGBA8, data)
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{app_holding, rgba8};
    use super::*;
    use craft::platform::clipboard::{Flavor, TEXT};
    use serde_json::json;

    fn bold_at(a: &WordApp, off: usize) -> bool {
        let focus = a.session.sel.focus.clone();
        a.session.doc.para_at(&focus).and_then(|p| p.props_of_char(off).bold).unwrap_or(false)
    }

    fn first_para(a: &WordApp) -> String {
        let focus = a.session.sel.focus.clone();
        a.session.doc.para_at(&focus).map(|p| p.text.clone()).unwrap_or_default()
    }

    /// #1934: a copy also reaches the primary selection, so a middle click pastes what was
    /// copied here — here or in another program, as it does from a browser — rather than only
    /// what another program left there. It is plain text: the primary selection carries no
    /// formatting.
    #[test]
    fn copying_also_puts_the_text_on_the_primary_selection() {
        let primary = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let recorder = |primary: std::rc::Rc<std::cell::RefCell<Vec<String>>>| {
            Some(Box::new(move |t: &str| {
                primary.borrow_mut().push(t.to_string());
                true
            }) as Box<dyn Fn(&str) -> bool>)
        };

        let mut a = app_holding(&[]);
        a.services.set_primary_text = recorder(primary.clone());
        a.session.prefs.middle_click_paste = true;
        a.run("document.setText", json!({"text": "Studio"})).unwrap();
        a.run("select.all", json!({})).unwrap();
        // The copy command publishes it (the app's command path calls put_result).
        a.run("edit.copy", json!({})).unwrap();
        assert_eq!(primary.borrow().as_slice(), ["Studio"], "the copy reached the primary selection");

        // With the option off a copy leaves the primary selection alone, so the mouse selection
        // other programs keep stays theirs.
        let mut b = app_holding(&[]);
        b.services.set_primary_text = recorder(primary.clone());
        b.run("document.setText", json!({"text": "Studio"})).unwrap();
        b.run("select.all", json!({})).unwrap();
        b.run("edit.copy", json!({})).unwrap();
        assert_eq!(primary.borrow().len(), 1, "with the option off the copy left the primary selection alone");
    }

    /// #1934: the document's selection goes on the primary selection, so a middle click in
    /// another program pastes what is selected here — no copy needed, as the freedesktop
    /// clipboard spec asks ("the current selection"). With the option off the mouse selection
    /// other programs keep stays theirs.
    #[test]
    fn a_selection_goes_on_the_primary_selection_without_a_copy() {
        let primary = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let mut a = app_holding(&[]);
        a.services.set_primary_text = Some(Box::new({
            let s = primary.clone();
            move |t: &str| {
                s.borrow_mut().push(t.to_string());
                true
            }
        }));
        a.session.prefs.middle_click_paste = true;
        let ctx = a.ctx.clone().unwrap();
        a.run("document.setText", json!({"text": "Studio of text"})).unwrap();

        // No selection yet: nothing to share.
        share_selection(&mut a, &ctx);
        assert!(primary.borrow().is_empty(), "no selection, nothing on the primary selection");

        // A selection, and no copy: it goes on the primary selection all the same.
        a.run("select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 6}})).unwrap();
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().as_slice(), ["Studio"], "the selection is on the primary selection");

        // The same selection isn't put there again.
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().len(), 1, "the same selection isn't put there twice");

        // A different selection replaces it.
        a.run("select.range", json!({"anchor": {"block": 0, "off": 7}, "focus": {"block": 0, "off": 9}})).unwrap();
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().last().map(String::as_str), Some("of"), "the new selection is on it");

        // A collapsed selection forgets the record, so the same range selected again is published
        // again, even when another program took the primary selection in between.
        a.run("select.collapse", json!({})).unwrap();
        share_selection(&mut a, &ctx);
        let after_collapse = primary.borrow().len();
        a.run("select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 6}})).unwrap();
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().len(), after_collapse + 1, "a selection made again after a collapse is published again");
    }

    /// Which flavours each paste command sends: HTML formatting for Paste and Merge Formatting,
    /// none for Keep Text Only, RTF when the HTML is absent or over the cap.
    #[test]
    fn paste_keeps_formatting_from_the_system_clipboard_flavours() {
        let html = Flavor::new(HTML, b"<p>plain <b>strong</b></p>".to_vec());
        for (id, bold) in [("edit.paste", true), ("edit.pasteMerge", true), ("edit.pasteText", false)] {
            let mut a = app_holding(&[Flavor::text("plain strong"), html.clone()]);
            a.run(id, json!({})).unwrap();
            assert_eq!(first_para(&a), "plain strong", "{id}");
            assert_eq!(bold_at(&a, 7), bold, "{id}");
            assert!(!bold_at(&a, 0), "{id}");
        }
        let mut a = app_holding(&[Flavor::text("plain strong"), html.clone()]);
        let r = a.run("edit.pasteSpecial", json!({})).unwrap();
        let ids: Vec<&str> = r["formats"].as_array().unwrap().iter().filter_map(|f| f["id"].as_str()).collect();
        assert_eq!(ids, ["html", "text"]);
        let rtf = Flavor::new(RTF, br"{\rtf1\ansi {\b bold}}".to_vec());
        let huge = Flavor::new(HTML, format!("<b>{}</b>", "x".repeat(MAX_PASTE_BYTES)).into_bytes());
        for flavors in [vec![Flavor::text("bold"), rtf.clone()], vec![Flavor::text("bold"), huge, rtf]] {
            let mut a = app_holding(&flavors);
            a.run("edit.paste", json!({})).unwrap();
            assert_eq!(first_para(&a), "bold");
            assert!(bold_at(&a, 0), "the RTF's bold");
        }
    }

    #[test]
    fn explicit_html_takes_precedence_over_the_system_bitmap() {
        let mut a = app_holding(&[rgba8(4, 4, 200)]);
        a.run("edit.paste", json!({"html": "<b>explicit</b>"})).unwrap();
        assert_eq!(first_para(&a), "explicit");
        assert!(bold_at(&a, 0));
        assert!(a.session.doc.media.is_empty());
    }

    /// Paste Special lists a picture on the system clipboard and pastes it.
    #[test]
    fn paste_special_offers_the_clipboard_picture() {
        let mut a = app_holding(&[rgba8(4, 4, 200)]);
        let r = a.run("edit.pasteSpecial", json!({})).unwrap();
        let ids: Vec<&str> = r["formats"].as_array().unwrap().iter().filter_map(|f| f["id"].as_str()).collect();
        assert_eq!(ids, ["picture"]);
        let r = a.run("edit.pasteSpecial", json!({"as": "picture"})).unwrap();
        assert_eq!(r["pastedAs"], "picture");
        assert_eq!(a.session.doc.media.len(), 1);
    }

    /// A clipboard holding nothing pasteable says what it holds; an empty one says it is empty; a
    /// long list is capped; an unreadable picture says it couldn't be read.
    #[test]
    fn nothing_to_paste_says_what_the_clipboard_holds() {
        let a = app_holding(&[]);
        let empty = nothing_to_paste(&a);
        let mut a = app_holding(&[Flavor::new("text/x-moz-url", b"x".to_vec())]);
        let holds = a.run("edit.paste", json!({})).unwrap_err();
        assert!(holds.contains("text/x-moz-url") && !empty.contains("text/x-moz-url"), "{holds} / {empty}");
        assert_ne!(holds, empty);
        assert_eq!(a.run("edit.pasteMerge", json!({})).unwrap_err(), holds);
        let many: Vec<Flavor> = (0..20).map(|i| Flavor::new(format!("x-f/{i}"), vec![1])).collect();
        let capped = nothing_to_paste(&app_holding(&many));
        assert!(capped.contains("more") && capped.len() < many.iter().map(|f| f.mime.len() + 2).sum::<usize>() + holds.len() + 40, "{capped}");
        // A picture whose pixels don't match its header can't be read.
        let mut broken = 1u32.to_le_bytes().to_vec();
        broken.extend_from_slice(&1u32.to_le_bytes());
        let mut b = app_holding(&[Flavor::new(RGBA8_MIME, broken)]);
        assert!(b.run("edit.paste", json!({})).is_err());
        assert!(b.session.doc.media.is_empty(), "no picture is inserted from an unreadable one");
    }

    const RGBA8_MIME: &str = craft::platform::clipboard::RGBA8;

    /// The flavours written for an equation alone, text around an equation, and plain text.
    #[test]
    fn copying_an_equation_puts_its_html_on_the_system_clipboard() {
        let mut a = app_holding(&[]);
        let ctx = a.ctx.clone().unwrap();
        let clip = ClipboardHandle::of(&ctx);
        let flavor = |mime: &str| clip.read(&[mime]).ok().flatten().map(|f| String::from_utf8_lossy(&f.data).into_owned());
        let has_mathml = || clip.formats().iter().any(|f| f.contains("mathml"));
        a.run("document.setText", json!({"text": "Speed "})).unwrap();
        a.run("caret.docEnd", json!({})).unwrap();
        a.run("insert.equation", json!({"linear": "y=2x_s", "edit": false})).unwrap();
        a.run("select.all", json!({})).unwrap();
        let r = a.run("edit.copy", json!({})).unwrap();
        put_result(&mut a, &ctx, &r);
        assert!(flavor(HTML).is_some_and(|h| h.contains("<math")));
        assert!(flavor(TEXT).is_some_and(|t| t.contains("y=2x_s")));
        assert!(!has_mathml(), "text around an equation has no MathML flavour");
        a.run("select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
        let r = a.run("edit.copy", json!({})).unwrap();
        put_result(&mut a, &ctx, &r);
        assert!(flavor(HTML).is_some_and(|h| h.contains("Speed") && !h.contains("<math")));
        assert_eq!(flavor(TEXT).as_deref(), Some("Speed"));
        assert!(flavor(RTF).is_some_and(|r| r.starts_with("{\\rtf1") && r.contains("Speed")));
        assert!(!has_mathml());
        a.run("select.range", json!({"anchor": {"block": 0, "off": 6}, "focus": {"block": 0, "off": 9}})).unwrap();
        let r = a.run("edit.copy", json!({})).unwrap();
        put_result(&mut a, &ctx, &r);
        assert!(has_mathml(), "the equation alone has a MathML flavour");
        assert_eq!(flavor(TEXT).as_deref(), Some("y=2x_s"));
    }

    fn app_with_copied_picture() -> WordApp {
        let mut a = app_holding(&[]);
        let png = paste_picture::png_from_rgba(2, 2, vec![255; 16]).unwrap();
        let data = wordcraft_engine::cmd::insert::base64_encode(&png);
        a.run("insert.picture", json!({"data": data})).unwrap();
        a.run("select.all", json!({})).unwrap();
        let ctx = a.ctx.clone().unwrap();
        let r = a.run("edit.copy", json!({})).unwrap();
        put_result(&mut a, &ctx, &r);
        a
    }

    #[test]
    fn copying_an_image_publishes_image_and_html_to_system_clipboard() {
        let a = app_with_copied_picture();
        assert!(a.clipboard_published);
        let clip = handle(&a).unwrap();
        let image = clip.read_image().unwrap().unwrap();
        assert_eq!((image.width, image.height), (2, 2));
        let html = clip.read(&[HTML]).unwrap().unwrap();
        assert!(String::from_utf8_lossy(&html.data).contains("<img src=\"data:image/png;base64,"));
    }

    /// After our own copy the paste keeps the fragment, not the clipboard's bitmap.
    #[test]
    fn pasting_own_image_uses_private_clipboard_fragment() {
        let mut a = app_with_copied_picture();
        a.run("document.setText", json!({"text": ""})).unwrap();
        assert!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body).is_empty());
        let mut params = json!({});
        fill(&mut a, "edit.paste", &mut params);
        assert_eq!(params.get("privateClipboard"), Some(&Value::Bool(true)));
        a.run("edit.paste", params).unwrap();
        assert!(!a.session.doc.media.is_empty());
    }

    #[test]
    fn empty_copy_does_not_publish_or_overwrite_clipboard_state() {
        let mut a = app_with_copied_picture();
        assert!(a.clipboard_published);
        let clip = handle(&a).unwrap();
        let image = clip.read_image().unwrap().unwrap();
        assert_eq!((image.width, image.height), (2, 2));

        a.run("caret.docEnd", json!({})).unwrap();
        assert!(a.session.sel.is_collapsed());

        // Copy is greyed with nothing selected (#7675), so the command is refused before it reaches the clipboard.
        assert!(a.run("edit.copy", json!({})).is_err(), "Copy with nothing selected is refused");

        assert!(a.clipboard_published, "empty copy must not change published-copy state");
        let clip = handle(&a).unwrap();
        let image2 = clip.read_image().unwrap().unwrap();
        assert_eq!((image2.width, image2.height), (2, 2), "empty copy must not overwrite clipboard image");

        let mut a2 = app_holding(&[]);
        assert!(!a2.clipboard_published);
        assert!(a2.run("edit.copy", json!({})).is_err(), "Copy with nothing selected is refused");
        assert!(!a2.clipboard_published, "empty copy must not change published-copy state when false");
    }

    /// A srcset candidate URL ends at ASCII whitespace, so a space of another kind stays in the
    /// URL, and a candidate that starts with one is read instead of looped over forever (#8940).
    #[test]
    fn srcset_candidate_urls_end_at_ascii_whitespace() {
        use craft_html::srcset_urls;

        // A candidate that starts with a non-breaking space used to spin in the parser forever, so
        // the reading happens on its own thread and the test waits for it.
        let urls = |srcset: &str| {
            let srcset = srcset.to_string();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(srcset_urls(&srcset).map(str::to_string).collect::<Vec<_>>());
            });
            rx.recv_timeout(std::time::Duration::from_secs(10)).expect("reading a srcset should finish")
        };
        assert_eq!(urls("a.png,\u{a0}b.png"), ["a.png,\u{a0}b.png"]);
        assert_eq!(urls("https://ex.test/a\u{a0}b.png"), ["https://ex.test/a\u{a0}b.png"]);
        assert_eq!(urls("a.png 1x,\u{a0}b.png 2x"), ["a.png", "\u{a0}b.png"]);
        assert_eq!(urls("a.png 1x, b.png 2x"), ["a.png", "b.png"]);
    }

    struct WriteErrorClipboard(fn() -> ClipboardError);

    impl craft::platform::clipboard::ClipboardBackend for WriteErrorClipboard {
        fn write(&mut self, _flavors: &[Flavor]) -> Result<usize, ClipboardError> {
            Err((self.0)())
        }

        fn read(&mut self, _mimes: &[&str], _limit: u64) -> Result<Option<Flavor>, ClipboardError> {
            Ok(None)
        }

        fn read_image(&mut self, _limit: u64) -> Result<Option<craft::platform::clipboard::ClipboardImage>, ClipboardError> {
            Ok(None)
        }

        fn read_files(&mut self, _limit: usize) -> Result<Option<Vec<std::path::PathBuf>>, ClipboardError> {
            Ok(None)
        }

        fn has(&mut self, _mimes: &[&str]) -> bool {
            false
        }
    }

    fn app_with_write_error(error: fn() -> ClipboardError) -> WordApp {
        let clipboard = craft::platform::clipboard::Clipboard::new(WriteErrorClipboard(error));
        let ctx = egui::Context::default();
        craft::ui::install(&ctx, crate::test_harness::install_spec().clipboard(clipboard)).unwrap();
        let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
        a.ctx = Some(ctx);
        a
    }

    fn copied_texts(ctx: &egui::Context) -> Vec<String> {
        ctx.output(|o| {
            o.commands
                .iter()
                .filter_map(|c| match c {
                    egui::OutputCommand::CopyText(t) => Some(t.clone()),
                    _ => None,
                })
                .collect()
        })
    }

    #[test]
    fn unavailable_clipboard_falls_back_to_egui_copy_text_without_publishing() {
        let mut a = app_with_write_error(|| ClipboardError::Unavailable);
        a.run("document.setText", json!({"text": "Hello Wayland"})).unwrap();
        a.run("select.all", json!({})).unwrap();
        a.run("edit.copy", json!({})).unwrap();
        let ctx = a.ctx.clone().unwrap();
        assert_eq!(copied_texts(&ctx), ["Hello Wayland"]);
        assert!(!a.clipboard_published, "fallback copy_text must keep clipboard_published false");

        let mut cut_app = app_with_write_error(|| ClipboardError::Unavailable);
        cut_app.clipboard_published = true;
        cut_app.run("document.setText", json!({"text": "Cut Wayland"})).unwrap();
        cut_app.run("select.all", json!({})).unwrap();
        cut_app.run("edit.cut", json!({})).unwrap();
        let cut_ctx = cut_app.ctx.clone().unwrap();
        assert_eq!(copied_texts(&cut_ctx), ["Cut Wayland"]);
        assert!(!cut_app.clipboard_published, "fallback cut must clear clipboard_published");

        // A lone picture has no plain-text payload, so fallback copy_text must not overwrite with "".
        let mut pic_app = app_with_write_error(|| ClipboardError::Unavailable);
        let png = paste_picture::png_from_rgba(2, 2, vec![255; 16]).unwrap();
        let data = wordcraft_engine::cmd::insert::base64_encode(&png);
        pic_app.run("insert.picture", json!({"data": data})).unwrap();
        pic_app.run("select.all", json!({})).unwrap();
        pic_app.run("edit.copy", json!({})).unwrap();
        let pic_ctx = pic_app.ctx.clone().unwrap();
        assert!(copied_texts(&pic_ctx).is_empty(), "empty text payload must not trigger copy_text");
        assert!(!pic_app.clipboard_published);

        // Non-Unavailable errors should not trigger the copy_text fallback.
        let mut busy_app = app_with_write_error(|| ClipboardError::Busy);
        busy_app.run("document.setText", json!({"text": "Busy error"})).unwrap();
        busy_app.run("select.all", json!({})).unwrap();
        busy_app.run("edit.copy", json!({})).unwrap();
        let busy_ctx = busy_app.ctx.clone().unwrap();
        assert!(copied_texts(&busy_ctx).is_empty(), "non-Unavailable error must not fall back to copy_text");
        assert!(!busy_app.clipboard_published);
    }

    /// When a paste event already carries its text (e.g. an external tool sets the clipboard,
    /// sends Ctrl+V, and restores the previous clipboard before the frame runs), `fill` must not
    /// attach stale HTML/RTF or overwrite `text` from the restored clipboard (#6940).
    #[test]
    fn paste_event_ignores_stale_rich_formats_after_clipboard_restore() {
        let html = Flavor::new(HTML, b"<p><b>old restored</b></p>".to_vec());
        let rtf = Flavor::new(RTF, br"{\rtf1\ansi {\b old restored}}".to_vec());
        for id in ["edit.paste", "edit.pasteMerge"] {
            let mut a = app_holding(&[Flavor::text("old restored"), html.clone(), rtf.clone()]);
            a.run(id, json!({"pasteEventText": "dictated text"})).unwrap();
            assert_eq!(first_para(&a), "dictated text", "{id}");
            assert!(!bold_at(&a, 0), "{id}");
        }

        // Also when the restored clipboard reports WordCraft ownership: `privateClipboard` must be
        // false and `text` must not be overwritten with `session.clipboard_text`.
        let mut a2 = app_holding(&[]);
        a2.run("document.setText", json!({"text": "own copy"})).unwrap();
        a2.run("select.all", json!({})).unwrap();
        a2.run("edit.copy", json!({})).unwrap();
        assert!(a2.clipboard_published);
        a2.run("caret.docEnd", json!({})).unwrap();
        a2.run("edit.paste", json!({"pasteEventText": "dictated text"})).unwrap();
        assert_eq!(first_para(&a2), "own copydictated text");
    }
}
