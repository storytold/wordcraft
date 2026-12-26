//! The system clipboard for the Paste and Copy commands (#584, #687, #833).
//!
//! Everything goes through the installed clipboard, reached with `ClipboardHandle::of(ctx)`:
//! another program's formatted copy as HTML or RTF (Paste keeps its formatting, Merge Formatting
//! its emphasis), a picture for Paste Special, and the names of the formats there so a paste that
//! finds nothing usable says what the clipboard holds instead of "empty". Everything read here
//! comes from other programs: the platform read bounds every size, and the text payloads are
//! capped again before they reach the engine.

use std::sync::Arc;

use craft::platform::clipboard::{BITMAP, ClipboardError, HTML, RTF, Written};
use craft::platform::clock::monotonic_ms;
// PLAN(app-hub): craft facade path of the framework's clipboard handle, and the craft-platform dependency
use craft::ui::runtime::commands::{ClipItem, ClipboardHandle};
use craft::ui::runtime::egui::input::INPUT_TEXT_LIMIT;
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

/// Snapshot of the clipboard captured once when the right-click context menu opens, so the menu
/// can choose dynamic Paste Options icons and preview each paste mode without re-reading the OS
/// clipboard on every repaint frame.
#[derive(Clone, Debug, Default)]
pub(crate) struct ClipboardMenuSnapshot {
    pub(crate) owned: bool,
    pub(crate) text: Option<String>,
    pub(crate) html: Option<String>,
    pub(crate) rtf: Option<String>,
    /// Whether the clipboard held a bitmap. Its pixels are read only when they are needed
    /// ([`Self::read_picture`]): opening the menu must not wait for a screenshot to be encoded.
    pub(crate) has_bitmap: bool,
    /// The names of the formats on the clipboard, to tell a later copy from the one captured.
    pub(crate) formats: Vec<String>,
    /// The copied picture files, captured on open so Paste inserts these and not a later clipboard.
    pub(crate) picture_files: Vec<std::path::PathBuf>,
}

impl ClipboardMenuSnapshot {
    /// The captured clipboard's picture as PNG: its bitmap, or its first picture file. `None` when
    /// it has none, or another copy with other formats took its place since the menu opened.
    pub(crate) fn read_picture(&self, clip: &ClipboardHandle) -> Option<Vec<u8>> {
        if !(self.has_bitmap || !self.picture_files.is_empty()) || clip.formats() != self.formats {
            return None;
        }
        paste_picture::clipboard_png(clip)
    }
}

/// Captures the current clipboard state for the context menu's dynamic Paste Options and previews.
pub(crate) fn snapshot_for_menu(app: &WordApp) -> ClipboardMenuSnapshot {
    let Some(clip) = handle(app) else {
        let owned = app.session.clipboard.is_some();
        let text = owned.then(|| app.session.clipboard_text.clone()).filter(|t| !t.is_empty());
        return ClipboardMenuSnapshot { owned, text, ..Default::default() };
    };
    let holds_ours = app.clipboard_published && clip.holds_ours();
    let sys_text = if holds_ours { None } else { clip.read_text().ok().flatten().filter(|t| !t.is_empty()) };
    let sys_html = if holds_ours { None } else { read_markup(&clip, HTML) };
    let sys_rtf = if holds_ours { None } else { read_markup(&clip, RTF) };
    let has_bitmap = clip.has(&[BITMAP]);
    let picture_files = if holds_ours { Vec::new() } else { paste_picture::clipboard_picture_files(app) };
    let owned = app.session.clipboard.is_some() && holds_ours;
    let text = if owned { (!app.session.clipboard_text.is_empty()).then(|| app.session.clipboard_text.clone()) } else { sys_text };
    let (html, rtf) = if owned { (None, None) } else { (sys_html, sys_rtf) };
    ClipboardMenuSnapshot { owned, text, html, rtf, has_bitmap, formats: clip.formats(), picture_files }
}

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
pub(crate) fn single_image_offer(html: &str, text: Option<&str>) -> bool {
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
/// Internal paste param set by context-menu paste actions that already captured a full clipboard
/// snapshot on open: `fill` removes it and leaves `params` untouched so a later clipboard value
/// cannot alter or supplement the captured payload.
pub(crate) const CAPTURED_CLIPBOARD: &str = "capturedClipboard";
/// Internal param next to [`CAPTURED_CLIPBOARD`]: the picture file paths captured when the menu opened.
pub(crate) const CAPTURED_FILES: &str = "capturedFiles";
/// Internal param next to [`CAPTURED_CLIPBOARD`]: the base64 PNG of the bitmap captured when the menu opened.
pub(crate) const CAPTURED_BITMAP: &str = "capturedBitmap";

/// Whether the live clipboard text `live` still matches the `Event::Paste` text `event`.
///
/// `craft`'s input filter truncates `Event::Paste` to [`INPUT_TEXT_LIMIT`] Unicode scalar values
/// before the app receives it, while [`ClipboardHandle::read_text`] reads the uncapped clipboard.
/// When `event` hit that cap, a live text that starts with it still counts as matching so long
/// pastes keep their full text, HTML/RTF formatting, and internal clipboard ownership.
fn event_matches_live(live: &str, event: &str) -> bool {
    if live == event {
        return true;
    }
    let capped = event.len() >= INPUT_TEXT_LIMIT && event.chars().take(INPUT_TEXT_LIMIT + 1).count() == INPUT_TEXT_LIMIT;
    if capped && live.starts_with(event) {
        return true;
    }
    let live_norm = live.replace("\r\n", "\n");
    let event_norm = event.replace("\r\n", "\n");
    live_norm == event_norm || (capped && live_norm.starts_with(&event_norm))
}

/// Add what the system clipboard holds to a paste command's params: its text (the ribbon and
/// context-menu Paste send none), its HTML and RTF, and for Paste Special its picture. Params a
/// caller already gave are kept. For ordinary desktop Paste, unusable rich formats may leave
/// a bitmap to try after the engine checks the content.
pub(crate) fn fill(app: &mut WordApp, id: &str, params: &mut Value) -> PasteFill {
    if !is_paste(id) {
        return PasteFill::Continue;
    }
    let Some(o) = params.as_object_mut() else { return PasteFill::Continue };
    // Taken out first so the internal keys never reach the engine, whatever happens below.
    let raw_event_text = o.remove(PASTE_EVENT_TEXT).and_then(|v| v.as_str().map(str::to_owned));
    if o.remove(CAPTURED_CLIPBOARD).and_then(|v| v.as_bool()) == Some(true) {
        let owned = app.session.clipboard.is_some() && o.get("privateClipboard").and_then(Value::as_bool) == Some(true);
        let has_rich_or_pic = ["html", "rtf", "picture"].iter().any(|k| o.contains_key(*k));
        let files: Vec<std::path::PathBuf> = match o.remove(CAPTURED_FILES) {
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(std::path::PathBuf::from).collect(),
            _ => Vec::new(),
        };
        let bitmap = o.remove(CAPTURED_BITMAP).and_then(|v| v.as_str().map(str::to_string));
        if id == "edit.paste" && !owned && !has_rich_or_pic && app.session.math.is_none() && !files.is_empty() {
            let text = o.get("text").and_then(Value::as_str);
            if text.is_none_or(paste_picture::names_picture_files)
                && let Some(r) = paste_picture::paste_copied_files(app, files)
            {
                return PasteFill::Handled(r);
            }
        } else if id == "edit.paste"
            && !owned
            && app.session.math.is_none()
            && !cfg!(target_arch = "wasm32")
            && let Some(data) = bitmap
            && o.get("html").and_then(Value::as_str).is_some_and(|html| single_image_offer(html, o.get("text").and_then(Value::as_str)))
        {
            let r = app.execute("insert.picture", serde_json::json!({"data": data}));
            app.select_inserted_picture(&r);
            return PasteFill::Handled(r);
        }
        return PasteFill::Continue;
    }
    let Some(clip) = handle(app) else {
        // No clipboard to read: the event's text is all there is to paste.
        if let Some(t) = raw_event_text
            && !o.contains_key("text")
        {
            o.insert("text".into(), Value::String(t.replace("\r\n", "\n")));
        }
        return PasteFill::Continue;
    };
    let explicit = ["text", "html", "rtf", "picture"].iter().any(|k| o.contains_key(*k));
    let mut live_text = None;
    if let Some(raw_event_text) = raw_event_text {
        let read = clip.read_text().ok().flatten();
        if !read.as_deref().is_some_and(|live| event_matches_live(live, &raw_event_text)) {
            // The clipboard changed (e.g. an external tool restored the prior clipboard) after
            // `Event::Paste` captured its text: paste that text and attach nothing stale (HTML,
            // RTF, ownership, pictures) from the clipboard.
            if !o.contains_key("privateClipboard") {
                o.insert("privateClipboard".into(), Value::Bool(false));
            }
            if !o.contains_key("text") {
                o.insert("text".into(), Value::String(raw_event_text.replace("\r\n", "\n")));
            }
            return PasteFill::Continue;
        }
        live_text = read;
    }
    // A caller that captured ownership already (Paste Special's dialog) keeps that value.
    if !o.contains_key("privateClipboard") {
        let own = app.clipboard_published && clip.holds_ours();
        o.insert("privateClipboard".into(), Value::Bool(own));
    }
    let owned = app.session.clipboard.is_some() && o.get("privateClipboard").and_then(Value::as_bool) == Some(true);
    let ordinary = id == "edit.paste" && !explicit && !owned;
    if !o.contains_key("text")
        && let Some(text) = live_text.or_else(|| clip.read_text().ok().flatten()).filter(|t| !t.is_empty())
    {
        if ordinary && app.session.math.is_none() {
            let paths = paste_picture::names_picture_files(&text);
            let before = app.session.undo_mark();
            // What Repeat and a macro being recorded hold before the pictures note themselves.
            let repeat = app.session.last_command.clone();
            let recorded = app.session.recording.as_ref().map(|(_, steps)| steps.len());
            // The status bar as it was: a picture that can't go in reports its error there, and
            // that must not stay beside the text pasted in its place.
            let prior_status = app.status.take();
            let pictures = if paths {
                paste_picture::paste(app, true)
            } else {
                // The files that were checked against the names, not a second read of the clipboard.
                paste_picture::names_copied_pictures(&clip, &text).and_then(|files| paste_picture::paste_copied_files(app, files))
            };
            match pictures {
                Some(r) if paths || r.is_ok() => {
                    if app.status.is_none() {
                        app.status = prior_status;
                    }
                    return PasteFill::Handled(r);
                }
                // Names beside copied files are all or nothing: when a picture can't go in, those
                // that did are taken back, also from Repeat and a macro, and the text is pasted.
                Some(_) => {
                    // Only when a step was recorded: reverting empties Redo.
                    if app.session.undo_mark() != before {
                        app.session.revert_since(before);
                    }
                    app.session.last_command = repeat;
                    if let (Some(len), Some((_, steps))) = (recorded, app.session.recording.as_mut()) {
                        steps.truncate(len);
                    }
                }
                None => {}
            }
            app.status = prior_status;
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
    let merge_bitmap = matches!(id, "edit.pasteMerge" | "edit.pasteNestedTable") && !explicit && !owned;
    if (ordinary || merge_bitmap) && o.get("text").is_none() && o.get("html").is_none() && !o.contains_key("rtf") {
        return paste_picture::paste(app, true).map_or(PasteFill::Continue, PasteFill::Handled);
    }
    if ordinary {
        let text = o.get("text").and_then(Value::as_str);
        let html = o.get("html").and_then(Value::as_str);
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
        && let Some(png) = paste_picture::clipboard_png(&clip)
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
    matches!(offer_with_fallback(ctx, items, plain_text), Ok(Written::Written))
}

fn offer_with_fallback(ctx: &egui::Context, items: &[ClipItem], plain_text: &str) -> Result<Written, ClipboardError> {
    let result = ClipboardHandle::of(ctx).offer(items);
    if let Err(e) = &result {
        log::warn!("clipboard: {e}");
    }
    if matches!(result, Err(ClipboardError::Unavailable)) && !plain_text.is_empty() {
        ctx.copy_text(plain_text.to_owned());
    }
    result
}

/// A recent file path replaces the system clipboard with text only. It must not be mistaken
/// for the document fragment from the last Copy, even if the clipboard is still ours.
pub(crate) fn copy_path(app: &mut WordApp, path: &str) -> Result<bool, String> {
    let failed = || tl!("Couldn't copy the document path.").to_string();
    let ctx = app.ctx.as_ref().ok_or_else(failed)?;
    let written = match offer_with_fallback(ctx, &[ClipItem::Text(path.into())], path) {
        Ok(Written::Written) => true,
        Err(ClipboardError::Unavailable) => false,
        Ok(Written::Fenced) | Err(_) => return Err(failed()),
    };
    app.clipboard_published = false;
    Ok(written)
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
    if app.services.set_primary_text.as_ref().is_some_and(|set| set(s("text"))) {
        app.primary_published += 1;
    }
}

/// Soonest a failed publish is tried again, in milliseconds; each further failure doubles it.
const PRIMARY_RETRY_MS: f64 = 500.0;
/// Longest wait between tries of a publish that keeps failing, in milliseconds.
const PRIMARY_RETRY_MAX_MS: f64 = 30_000.0;

/// The selection a window last offered to the primary selection (#6473): which one it was, and
/// whether the write took.
#[derive(Clone)]
pub(crate) struct SharedSelection {
    pub doc: u64,
    pub rev: u64,
    pub range: (wordcraft_doc::Pos, wordcraft_doc::Pos),
    /// The column block's line pieces: a stream and a column selection with the same corners
    /// hold different text, and `select.column` doesn't bump `rev`.
    pub column: Option<Vec<(wordcraft_doc::Pos, wordcraft_doc::Pos)>>,
    /// Writes of this selection that failed in a row; `0` once it is published, skipped, or
    /// superseded by a newer publication.
    pub failures: u32,
    /// The [`monotonic_ms`] reading from which a failed write is tried again.
    pub retry_at: f64,
    /// [`WordApp::primary_published`] when this record was made: once it has moved on, a newer
    /// selection (from any window) holds the primary selection and a failed write isn't retried.
    pub published: u64,
    /// The text this selection last put on the primary selection, once the write took: a newer
    /// revision that selects the same text (after making it bold, say) isn't offered again, as
    /// that would take the primary selection back from another program.
    pub text: Option<String>,
}

impl SharedSelection {
    /// Whether `other` is the same selection of the same document, whatever became of the write.
    fn same(&self, other: &SharedSelection) -> bool {
        (self.doc, self.rev, &self.range, &self.column) == (other.doc, other.rev, &other.range, &other.column)
    }
}

/// Publish the current non-empty selection to the primary selection once it settles (#6473).
pub(crate) fn share_selection(app: &mut WordApp, ctx: &egui::Context) {
    share_selection_at(app, ctx, monotonic_ms());
}

/// [`share_selection`] at time `now` ([`monotonic_ms`]): a write that fails is recorded with a
/// growing wait before the next try, so an unavailable backend isn't written to every frame
/// and a recovered one gets the same selection again.
fn share_selection_at(app: &mut WordApp, ctx: &egui::Context, now: f64) {
    // A press that collapses the selection forgets the record at once, so the same range
    // selected again is published; the publication itself waits for the release.
    if app.session.sel.is_collapsed() {
        app.shared_selection = None;
        return;
    }
    if ctx.input(|i| i.pointer.any_down()) {
        return;
    }
    let Some(set) = &app.services.set_primary_text else {
        return;
    };
    let mut current = SharedSelection {
        doc: app.session.document_id(),
        rev: app.session.rev(),
        range: app.session.sel.ordered(),
        column: app.session.column_segments().map(<[_]>::to_vec),
        failures: 0,
        retry_at: 0.0,
        published: app.primary_published,
        text: None,
    };
    // Every window draws every frame. An edit made in another window (a new revision, perhaps
    // shifting this range) isn't this window's selection change: an unfocused window takes it
    // into its record without publishing, so it doesn't steal the primary selection back.
    let focused = app.windows.active() == Some(app.windows.shown());
    if !focused && let Some(last) = app.shared_selection.as_mut().filter(|l| l.doc == current.doc && l.rev != current.rev) {
        last.rev = current.rev;
        last.range = current.range.clone();
        last.column = current.column.clone();
        // The recorded text follows the revision and range, so a later focused pass compares
        // against what this record now selects, not the text of the older revision.
        if last.text.is_some() {
            last.text = Some(app.session.selected_clipboard_text());
        }
    }
    if let Some(last) = app.shared_selection.as_mut().filter(|s| s.same(&current)) {
        if last.failures == 0 {
            return;
        }
        // A newer selection has been published since: retrying would replace it with this
        // older one. Keep the record, so this selection isn't taken for a fresh one either.
        if last.published != app.primary_published {
            last.failures = 0;
            return;
        }
        if now < last.retry_at {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64((last.retry_at - now) / 1000.0));
            return;
        }
        current.failures = last.failures;
    }
    let text = app.session.selected_clipboard_text();
    // The same range and text as the last write that took, under another revision (made bold,
    // say): not a new selection, so the primary selection stays as it is.
    if let Some(last) = app.shared_selection.as_ref().filter(|l| {
        (l.doc, &l.range, &l.column) == (current.doc, &current.range, &current.column) && l.failures == 0 && l.text.as_deref() == Some(text.as_str())
    }) {
        current.published = last.published;
        current.text = last.text.clone();
        app.shared_selection = Some(current);
        return;
    }
    // Empty and oversized selections are recorded as skipped, so they aren't read every frame.
    let publish = !text.is_empty() && text.len() <= MAX_PASTE_BYTES;
    if publish && !set(&text) {
        current.failures = current.failures.saturating_add(1);
        let wait = (PRIMARY_RETRY_MS * 2f64.powi(i32::try_from(current.failures - 1).unwrap_or(i32::MAX))).min(PRIMARY_RETRY_MAX_MS);
        current.retry_at = now + wait;
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait / 1000.0));
    } else {
        current.failures = 0;
        if publish {
            app.primary_published += 1;
            current.published = app.primary_published;
            current.text = Some(text);
        }
    }
    app.shared_selection = Some(current);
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
    use crate::Services;
    use craft::platform::clipboard::{Flavor, TEXT};
    use serde_json::json;
    use wordcraft_engine::Session;

    fn bold_at(a: &WordApp, off: usize) -> bool {
        let focus = a.session.sel.focus.clone();
        a.session.doc.para_at(&focus).and_then(|p| p.props_of_char(off).bold).unwrap_or(false)
    }

    fn first_para(a: &WordApp) -> String {
        let focus = a.session.sel.focus.clone();
        a.session.doc.para_at(&focus).map(|p| p.text.clone()).unwrap_or_default()
    }

    /// #6473: selecting text publishes it to the primary selection without copying, avoids
    /// redundant writes while unchanged, and republishes on new selections, collapse+reselect,
    /// or edits under the same range.
    #[test]
    fn selection_publishes_to_primary_without_copy() {
        let primary = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let mut a = app_holding(&[]);
        a.services.set_primary_text = Some(Box::new({
            let s = primary.clone();
            move |t: &str| {
                s.borrow_mut().push(t.to_string());
                true
            }
        }));
        let ctx = a.ctx.clone().unwrap();
        a.run("document.setText", json!({"text": "happy world"})).unwrap();

        share_selection(&mut a, &ctx);
        assert!(primary.borrow().is_empty(), "collapsed selection publishes nothing");

        a.run("select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().as_slice(), ["happy"]);

        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().len(), 1, "unchanged selection is not republished");

        a.run("select.range", json!({"anchor": {"block": 0, "off": 6}, "focus": {"block": 0, "off": 11}})).unwrap();
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().last().map(String::as_str), Some("world"));

        a.run("select.collapse", json!({})).unwrap();
        share_selection(&mut a, &ctx);
        a.run("select.range", json!({"anchor": {"block": 0, "off": 6}, "focus": {"block": 0, "off": 11}})).unwrap();
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().len(), 3, "collapse resets deduplication");

        a.run("edit.copy", json!({})).unwrap();
        assert_eq!(primary.borrow().len(), 4, "copy also publishes to primary");
    }

    /// An app whose primary-selection setter records what it is given; it fails while `ok` is
    /// false.
    fn app_with_primary() -> (WordApp, std::rc::Rc<std::cell::RefCell<Vec<String>>>, std::rc::Rc<std::cell::Cell<bool>>) {
        let primary = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let ok = std::rc::Rc::new(std::cell::Cell::new(true));
        let mut a = app_holding(&[]);
        a.services.set_primary_text = Some(Box::new({
            let (s, ok) = (primary.clone(), ok.clone());
            move |t: &str| {
                s.borrow_mut().push(t.to_string());
                ok.get()
            }
        }));
        (a, primary, ok)
    }

    /// #6473: each window keeps its own record, so another window's pass (with no selection, or
    /// its own) doesn't make a window publish again over what another program has since put
    /// in the primary selection.
    #[test]
    fn selection_is_published_once_per_window_not_again_after_other_windows_pass() {
        let (mut a, primary, _) = app_with_primary();
        let ctx = a.ctx.clone().unwrap();
        a.run("document.setText", json!({"text": "happy world"})).unwrap();
        let first = a.windows.shown();
        a.run("select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().as_slice(), ["happy"]);

        // A second window on another document, with nothing selected.
        a.run("file.new", json!({})).unwrap();
        let second = a.windows.shown();
        assert_ne!(first, second);
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().len(), 1, "a collapsed selection publishes nothing");

        // Another program takes the primary selection; the first window passes again.
        assert!(a.enter_window(first));
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().len(), 1, "the other window's pass didn't clear the first one's record");

        // The second window selects its own text, publishes it, and the first still holds its record.
        assert!(a.enter_window(second));
        a.run("document.setText", json!({"text": "other"})).unwrap();
        a.run("select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().len(), 2);
        assert!(a.enter_window(first));
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().len(), 2, "the second window's selection didn't replace the first one's record");
        assert!(a.enter_window(second));
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().len(), 2);
    }

    /// #6473: a stream and a column selection with the same corners are different selections,
    /// though `select.column` leaves the revision alone.
    #[test]
    fn switching_between_stream_and_column_selection_republishes() {
        let (mut a, primary, _) = app_with_primary();
        let ctx = a.ctx.clone().unwrap();
        a.run("document.setText", json!({"text": "abcd\nefgh"})).unwrap();
        let corners = json!({"anchor": {"block": 0, "off": 1}, "focus": {"block": 1, "off": 3}});
        a.run("select.range", corners.clone()).unwrap();
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().as_slice(), ["bcd\nefg"]);

        let rev = a.session.rev();
        a.run("select.column", corners).unwrap();
        assert_eq!(a.session.rev(), rev, "the column selection keeps the revision");
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().as_slice(), ["bcd\nefg", "bc\nfg"]);
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().len(), 2, "an unchanged column selection isn't republished");
    }

    /// #6473: a write that fails isn't recorded as published: the same selection is tried again
    /// once the wait is over (not before, so an unavailable backend isn't written to every
    /// frame), the wait grows, and a skipped (empty or oversized) selection isn't retried.
    #[test]
    fn failed_primary_write_is_retried_with_backoff() {
        let (mut a, primary, ok) = app_with_primary();
        let ctx = a.ctx.clone().unwrap();
        a.run("document.setText", json!({"text": "happy world"})).unwrap();
        a.run("select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
        ok.set(false);

        share_selection_at(&mut a, &ctx, 1_000.0);
        assert_eq!(primary.borrow().len(), 1);
        share_selection_at(&mut a, &ctx, 1_100.0);
        assert_eq!(primary.borrow().len(), 1, "no retry before the wait is over");
        share_selection_at(&mut a, &ctx, 1_000.0 + PRIMARY_RETRY_MS);
        assert_eq!(primary.borrow().len(), 2, "retried after the wait");
        share_selection_at(&mut a, &ctx, 1_000.0 + PRIMARY_RETRY_MS + PRIMARY_RETRY_MS);
        assert_eq!(primary.borrow().len(), 2, "the wait doubled");

        ok.set(true);
        let later = 1_000.0 + 3.0 * PRIMARY_RETRY_MS;
        share_selection_at(&mut a, &ctx, later);
        assert_eq!(primary.borrow().len(), 3, "published once the backend is back");
        assert!(a.shared_selection.as_ref().is_some_and(|s| s.failures == 0));
        share_selection_at(&mut a, &ctx, later + 10.0 * PRIMARY_RETRY_MAX_MS);
        assert_eq!(primary.borrow().len(), 3, "published selections aren't written again");
    }

    /// #6473: a failed write isn't retried once a newer selection (here another window's) has
    /// been published, as that would replace the newer one with the older; the older selection
    /// stays recorded, so it isn't published as a fresh one either. Retries nothing has
    /// superseded are kept, though another window's write failed meanwhile.
    #[test]
    fn failed_primary_write_is_not_retried_over_a_newer_publication() {
        let (mut a, primary, ok) = app_with_primary();
        let ctx = a.ctx.clone().unwrap();
        a.run("document.setText", json!({"text": "happy world"})).unwrap();
        let first = a.windows.shown();
        a.run("select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
        ok.set(false);
        share_selection_at(&mut a, &ctx, 1_000.0);
        assert_eq!(primary.borrow().as_slice(), ["happy"]);

        // The second window's write fails too: the first window's retry isn't superseded.
        a.run("file.new", json!({})).unwrap();
        let second = a.windows.shown();
        a.run("document.setText", json!({"text": "other"})).unwrap();
        a.run("select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
        share_selection_at(&mut a, &ctx, 1_100.0);
        assert_eq!(primary.borrow().len(), 2);
        assert!(a.enter_window(first));
        share_selection_at(&mut a, &ctx, 1_000.0 + PRIMARY_RETRY_MS);
        assert_eq!(primary.borrow().last().map(String::as_str), Some("happy"), "an unsuperseded retry is kept");
        assert_eq!(primary.borrow().len(), 3);

        // The second window publishes; the first one's pending retry is then dropped.
        ok.set(true);
        assert!(a.enter_window(second));
        share_selection_at(&mut a, &ctx, 1_200.0 + PRIMARY_RETRY_MS);
        assert_eq!(primary.borrow().last().map(String::as_str), Some("other"));
        assert_eq!(primary.borrow().len(), 4);
        assert!(a.enter_window(first));
        let later = 1_000.0 + 10.0 * PRIMARY_RETRY_MAX_MS;
        share_selection_at(&mut a, &ctx, later);
        assert_eq!(primary.borrow().len(), 4, "the older selection didn't replace the newer one");
        share_selection_at(&mut a, &ctx, later + PRIMARY_RETRY_MAX_MS);
        assert_eq!(primary.borrow().len(), 4, "the superseded selection isn't taken for a fresh one");

        // A new selection in the first window is still published.
        a.run("select.range", json!({"anchor": {"block": 0, "off": 6}, "focus": {"block": 0, "off": 11}})).unwrap();
        share_selection_at(&mut a, &ctx, later + 2.0 * PRIMARY_RETRY_MAX_MS);
        assert_eq!(primary.borrow().last().map(String::as_str), Some("world"));
    }

    /// #6473: a press that collapses the selection forgets what was published even while the
    /// pointer is down, so the same range selected again after the release is published.
    #[test]
    fn collapse_under_a_pressed_pointer_resets_the_record() {
        let (mut a, primary, _) = app_with_primary();
        let ctx = a.ctx.clone().unwrap();
        a.run("document.setText", json!({"text": "happy world"})).unwrap();
        a.run("select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().as_slice(), ["happy"]);

        let pos = egui::pos2(10.0, 10.0);
        let pass = |a: &mut WordApp, events: Vec<egui::Event>| {
            let raw = egui::RawInput { focused: true, events, ..Default::default() };
            let mut out = ctx.run_ui(raw, |ui| share_selection(a, ui.ctx()));
            out.textures_delta.clear();
        };
        let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        pass(&mut a, vec![egui::Event::PointerMoved(pos)]);
        a.run("select.collapse", json!({})).unwrap();
        pass(&mut a, vec![button(true)]);
        assert!(ctx.input(|i| i.pointer.any_down()), "the pointer is down");
        assert!(a.shared_selection.is_none(), "the press cleared the record");

        // The drag restores the range; nothing is published until the release.
        a.run("select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
        pass(&mut a, Vec::new());
        assert_eq!(primary.borrow().len(), 1, "nothing is published while the pointer is down");
        pass(&mut a, vec![button(false)]);
        assert_eq!(primary.borrow().as_slice(), ["happy", "happy"], "published again on release");
    }

    /// #6473: a window that isn't focused takes another window's edit (a new revision, perhaps
    /// shifting its range) into its record without publishing; a selection change of its own
    /// still publishes, and the focused window publishes on a new revision as before.
    #[test]
    fn unfocused_window_does_not_republish_after_another_windows_edit() {
        let (mut a, primary, _) = app_with_primary();
        let ctx = a.ctx.clone().unwrap();
        a.run("document.setText", json!({"text": "happy world"})).unwrap();
        let first = a.windows.shown();
        a.run("select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
        a.new_window();
        let second = a.windows.shown();
        assert_ne!(first, second);
        assert_eq!(a.windows.active(), Some(second));
        // The new window has the caret of the first; it selects "world" and publishes it.
        a.run("select.range", json!({"anchor": {"block": 0, "off": 6}, "focus": {"block": 0, "off": 11}})).unwrap();
        assert!(a.enter_window(first));
        a.focus_window(first);
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().as_slice(), ["happy"]);

        // The second window appends "!" and publishes "world".
        assert!(a.enter_window(second));
        a.focus_window(second);
        a.run("select.range", json!({"anchor": {"block": 0, "off": 11}, "focus": {"block": 0, "off": 11}})).unwrap();
        a.run("text.insert", json!({"text": "!"})).unwrap();
        a.run("select.range", json!({"anchor": {"block": 0, "off": 6}, "focus": {"block": 0, "off": 11}})).unwrap();
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().as_slice(), ["happy", "world"]);

        // The first window, unfocused, draws: the revision changed, but it doesn't republish.
        assert!(a.enter_window(first));
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().len(), 2, "an unfocused window leaves the primary selection alone");
        // Its record follows the document, so an edit shifting its range doesn't steal either.
        assert!(a.enter_window(second));
        a.run("select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        a.run("text.insert", json!({"text": ">> "})).unwrap();
        assert!(a.enter_window(first));
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().len(), 2, "a shifted range isn't republished by an unfocused window");

        // A selection change of its own is published, focused or not.
        a.run("select.range", json!({"anchor": {"block": 0, "off": 3}, "focus": {"block": 0, "off": 8}})).unwrap();
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().len(), 3, "a genuine change publishes without focus");

        // Focused, a new revision under the same selection publishes again, as before.
        a.focus_window(first);
        assert!(a.enter_window(second));
        a.run("select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        a.run("text.insert", json!({"text": "?"})).unwrap();
        assert!(a.enter_window(first));
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().len(), 4, "the focused window publishes on a new revision");
    }

    /// #6473: the primary selection gets the text a copy would give, so symbol-font characters
    /// (Wingdings) arrive as their Unicode equivalents, not the stored codes.
    #[test]
    fn symbol_font_selection_is_published_as_unicode() {
        let (mut a, primary, _) = app_with_primary();
        let ctx = a.ctx.clone().unwrap();
        a.run("document.setText", json!({"text": "ok J\u{F0FC}"})).unwrap();
        a.session.doc.format_range(&wordcraft_doc::Pos::body(0, 3), &wordcraft_doc::Pos::body(0, 7), &|c| c.font = Some("Wingdings".into())).unwrap();
        a.run("select.all", json!({})).unwrap();
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().as_slice(), ["ok \u{263A}\u{2713}"]);
        assert_ne!(a.session.selected_text(), primary.borrow()[0], "the stored text differs");
    }

    /// #6473: a new revision that leaves the selected text as it was (making it bold) doesn't
    /// take the primary selection back; a different text does publish.
    #[test]
    fn same_text_under_a_new_revision_is_not_republished() {
        let (mut a, primary, _) = app_with_primary();
        let ctx = a.ctx.clone().unwrap();
        a.run("document.setText", json!({"text": "happy world"})).unwrap();
        a.run("select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().as_slice(), ["happy"]);
        let (rev, published) = (a.session.rev(), a.primary_published);

        a.run("format.bold", json!({})).unwrap();
        assert_ne!(a.session.rev(), rev, "formatting is a new revision");
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().len(), 1, "the same text isn't written again");
        assert_eq!(a.primary_published, published);
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().len(), 1);

        a.run("select.range", json!({"anchor": {"block": 0, "off": 6}, "focus": {"block": 0, "off": 11}})).unwrap();
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().as_slice(), ["happy", "world"]);
    }

    /// #6473: View > New Window starts with the source window's record, so the copy of an
    /// already published selection isn't published again.
    #[test]
    fn new_window_does_not_republish_the_selection() {
        let (mut a, primary, _) = app_with_primary();
        let ctx = a.ctx.clone().unwrap();
        a.run("document.setText", json!({"text": "happy world"})).unwrap();
        a.run("select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().as_slice(), ["happy"]);
        let first = a.windows.shown();
        a.new_window();
        assert_ne!(a.windows.shown(), first);
        share_selection(&mut a, &ctx);
        assert_eq!(primary.borrow().len(), 1, "the new window didn't publish the copied selection");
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

    #[derive(Clone, Default)]
    struct SharedMemoryClipboard(std::sync::Arc<std::sync::Mutex<craft::platform::clipboard::MemoryClipboard>>);

    impl craft::platform::clipboard::ClipboardBackend for SharedMemoryClipboard {
        fn write(&mut self, flavors: &[Flavor]) -> Result<usize, ClipboardError> {
            self.0.lock().unwrap().write(flavors)
        }

        fn read(&mut self, mimes: &[&str], limit: u64) -> Result<Option<Flavor>, ClipboardError> {
            self.0.lock().unwrap().read(mimes, limit)
        }

        fn read_image(&mut self, limit: u64) -> Result<Option<craft::platform::clipboard::ClipboardImage>, ClipboardError> {
            self.0.lock().unwrap().read_image(limit)
        }

        fn read_files(&mut self, limit: usize) -> Result<Option<Vec<std::path::PathBuf>>, ClipboardError> {
            self.0.lock().unwrap().read_files(limit)
        }

        fn has(&mut self, mimes: &[&str]) -> bool {
            self.0.lock().unwrap().has(mimes)
        }

        fn formats(&mut self) -> Vec<String> {
            self.0.lock().unwrap().formats()
        }
    }

    fn app_with_shared_clipboard(shared: SharedMemoryClipboard) -> WordApp {
        let clipboard = craft::platform::clipboard::Clipboard::new(shared);
        let ctx = egui::Context::default();
        craft::ui::install(&ctx, crate::test_harness::install_spec().clipboard(clipboard)).unwrap();
        let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
        a.ctx = Some(ctx);
        a
    }

    /// A copied picture whose HTML payload exceeds [`MAX_PASTE_BYTES`] still pastes into another
    /// document via the system clipboard's image flavor (#3263).
    #[test]
    fn large_copied_picture_pastes_into_another_document_via_clipboard_image() {
        let shared = SharedMemoryClipboard::default();
        let mut source = app_with_shared_clipboard(shared.clone());
        let png = paste_picture::png_from_rgba(4, 3, vec![200; 48]).unwrap();
        source.run("insert.picture", json!({"data": wordcraft_engine::cmd::insert::base64_encode(&png)})).unwrap();
        source.run("select.all", json!({})).unwrap();
        let ctx = source.ctx.clone().unwrap();
        let r = source.run("edit.copy", json!({})).unwrap();
        put_result(&mut source, &ctx, &r);

        // Cross-window paste works directly from the copied clipboard image.
        let mut target = app_with_shared_clipboard(shared.clone());
        target.run("edit.paste", json!({})).unwrap();
        assert_eq!(target.session.doc.media.len(), 1);
        let media = target.session.doc.media.values().next().unwrap();
        assert_eq!(wordcraft_render::image_size(media), Some((4, 3)));

        // Even when the clipboard's HTML flavor exceeds MAX_PASTE_BYTES (16 MiB), Paste,
        // Merge Formatting, and Paste Special fall back to the clipboard's image flavor.
        let oversized_html = format!("<img src=\"data:image/png;base64,{}\">", "A".repeat(MAX_PASTE_BYTES + 64));
        let mut large_target = app_holding(&[rgba8(4, 3, 200), Flavor::new(HTML, oversized_html.into_bytes())]);
        large_target.run("edit.paste", json!({})).unwrap();
        assert_eq!(large_target.session.doc.media.len(), 1);

        let mut merge_target =
            app_holding(&[rgba8(4, 3, 200), Flavor::new(HTML, format!("<p>{}</p>", "x".repeat(MAX_PASTE_BYTES + 64)).into_bytes())]);
        merge_target.run("edit.pasteMerge", json!({})).unwrap();
        assert_eq!(merge_target.session.doc.media.len(), 1);

        let mut special_target =
            app_holding(&[rgba8(4, 3, 200), Flavor::new(HTML, format!("<p>{}</p>", "y".repeat(MAX_PASTE_BYTES + 64)).into_bytes())]);
        let r = special_target.run("edit.pasteSpecial", json!({"as": "picture"})).unwrap();
        assert_eq!(r["pastedAs"], "picture");
        assert_eq!(special_target.session.doc.media.len(), 1);
    }

    /// A picture pasted or merged while an equation is being edited lands after the equation,
    /// as pasted text does, not before it where the caret sits.
    #[test]
    fn bitmap_paste_and_merge_during_equation_editing_land_after_the_equation() {
        for id in ["edit.paste", "edit.pasteMerge"] {
            let mut a = app_holding(&[rgba8(4, 3, 200)]);
            a.run("insert.equation", json!({"linear": "abc"})).unwrap();
            let equation = a.session.math.as_ref().expect("the equation is being edited").at.clone();
            a.run(id, json!({})).unwrap();
            assert!(a.session.math.is_none(), "{id} leaves the equation");
            assert_eq!(a.session.doc.media.len(), 1, "{id} inserts the picture");
            let picture = a.session.sel.anchor.off.min(a.session.sel.focus.off);
            assert!(a.session.sel.anchor.path == equation.path && picture > equation.off, "{id}: picture before the equation");
        }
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
        let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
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
    fn copying_a_recent_path_reports_fallback_and_releases_document_clipboard_ownership() {
        let mut a = app_with_write_error(|| ClipboardError::Unavailable);
        let path = "/tmp/report.docx";
        a.ui.recent = vec![path.into()];
        a.clipboard_published = true;
        let result = a.run("ui.recentCopyPath", json!({"path": path})).unwrap();
        assert_eq!(copied_texts(a.ctx.as_ref().unwrap()), [path]);
        assert_eq!(result, json!({"copied": false, "queued": true}));
        assert!(!a.clipboard_published);
        let mut failed = app_with_write_error(|| ClipboardError::Busy);
        failed.ui.recent = a.ui.recent.clone();
        assert!(failed.run("ui.recentCopyPath", json!({"path": path})).is_err());
        assert!(copied_texts(failed.ctx.as_ref().unwrap()).is_empty());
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

    #[test]
    fn snapshot_for_menu_requires_positive_ownership_when_clipboard_handle_exists() {
        use craft::platform::clipboard::{Clipboard, ClipboardBackend, ClipboardImage, MemoryClipboard};
        use std::path::PathBuf;
        use std::sync::Mutex;

        struct SharedClipboard(Arc<Mutex<MemoryClipboard>>);
        impl ClipboardBackend for SharedClipboard {
            fn write(&mut self, flavors: &[Flavor]) -> Result<usize, ClipboardError> {
                self.0.lock().unwrap().write(flavors)
            }
            fn read(&mut self, mimes: &[&str], limit: u64) -> Result<Option<Flavor>, ClipboardError> {
                self.0.lock().unwrap().read(mimes, limit)
            }
            fn read_image(&mut self, limit: u64) -> Result<Option<ClipboardImage>, ClipboardError> {
                self.0.lock().unwrap().read_image(limit)
            }
            fn read_files(&mut self, limit: usize) -> Result<Option<Vec<PathBuf>>, ClipboardError> {
                self.0.lock().unwrap().read_files(limit)
            }
            fn has(&mut self, mimes: &[&str]) -> bool {
                self.0.lock().unwrap().has(mimes)
            }
            fn formats(&mut self) -> Vec<String> {
                self.0.lock().unwrap().formats()
            }
        }

        let backing = Arc::new(Mutex::new(MemoryClipboard::default()));
        let clipboard = Clipboard::new(SharedClipboard(Arc::clone(&backing)));
        let ctx = egui::Context::default();
        craft::ui::install(&ctx, crate::test_harness::install_spec().clipboard(clipboard)).unwrap();
        let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
        a.ctx = Some(ctx);

        a.run("document.setText", json!({"text": "own copy"})).unwrap();
        a.run("select.all", json!({})).unwrap();
        a.run("edit.copy", json!({})).unwrap();
        assert!(a.clipboard_published);
        let owned_snap = snapshot_for_menu(&a);
        assert!(owned_snap.owned);
        assert_eq!(owned_snap.text.as_deref(), Some("own copy"));

        // External app overwrites the underlying clipboard with an unsupported format (no
        // text/HTML/RTF/picture), so `holds_ours()` becomes false: missing supported formats must
        // not be treated as proof of WordCraft ownership.
        backing.lock().unwrap().write(&[Flavor::new("application/x-custom", b"ext".to_vec())]).unwrap();
        let ext_snap = snapshot_for_menu(&a);
        assert!(!ext_snap.owned, "unsupported external clipboard must not classify as owned");
        assert_eq!(ext_snap.text, None);
        assert_eq!(ext_snap.html, None);
        assert_eq!(ext_snap.rtf, None);
        assert!(!ext_snap.has_bitmap);
    }

    #[test]
    fn captured_clipboard_bitmap_and_files_follow_ordinary_paste() {
        // Single-image HTML offer with a captured bitmap pastes the bitmap, not the text.
        let png = paste_picture::png_from_rgba(4, 4, vec![200; 64]).unwrap();
        let mut a = app_holding(&[]);
        let mut params = json!({
            "privateClipboard": false,
            "text": "https://example.test/p.png",
            "html": r#"<img src="https://example.test/p.png">"#,
            CAPTURED_CLIPBOARD: true,
            CAPTURED_BITMAP: wordcraft_engine::cmd::insert::base64_encode(&png),
        });
        assert!(matches!(fill(&mut a, "edit.paste", &mut params), PasteFill::Handled(Ok(_))));
        assert_eq!(a.session.doc.media.len(), 1);
        // Other offers keep the captured text and HTML.
        let mut b = app_holding(&[]);
        let mut params = json!({
            "privateClipboard": false,
            "text": "words",
            "html": "<p>words <b>here</b></p>",
            CAPTURED_CLIPBOARD: true,
            CAPTURED_BITMAP: wordcraft_engine::cmd::insert::base64_encode(&png),
        });
        assert!(matches!(fill(&mut b, "edit.paste", &mut params), PasteFill::Continue));
        assert!(params.get("html").is_some() && params.get(CAPTURED_BITMAP).is_none());
        assert!(b.session.doc.media.is_empty());

        // Every captured picture file is inserted, with no text beside them.
        let dir = std::env::temp_dir().join(format!("wc-captured-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths: Vec<_> = ["a.png", "b.png"].iter().map(|n| dir.join(n)).collect();
        for p in &paths {
            std::fs::write(p, &png).unwrap();
        }
        let mut c = app_holding(&[]);
        let mut params = json!({
            "privateClipboard": false,
            CAPTURED_CLIPBOARD: true,
            CAPTURED_FILES: paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
        });
        let filled = fill(&mut c, "edit.paste", &mut params);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(matches!(filled, PasteFill::Handled(Ok(_))));
        assert_eq!(c.session.run("arrange.selectionPane", &json!({})).unwrap().as_array().map(Vec::len), Some(2));
    }

    #[test]
    fn captured_clipboard_routes_picture_file_paths_and_skips_other_rereads() {
        let dir = std::env::temp_dir().join(format!("wc-captured-pic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png_path = dir.join("shot.png");
        let png_bytes = paste_picture::png_from_rgba(4, 4, vec![200; 64]).unwrap();
        std::fs::write(&png_path, &png_bytes).unwrap();

        // The live clipboard names a different (6 x 6) picture than the one captured (4 x 4).
        let live_path = dir.join("live.png");
        std::fs::write(&live_path, paste_picture::png_from_rgba(6, 6, vec![100; 144]).unwrap()).unwrap();
        let live_uri = format!("file://{}", live_path.display());
        let live = format!("{live_uri}\r\n");
        let file_uri = format!("file://{}", png_path.display());
        let mut a = app_holding(&[Flavor::new(craft::platform::clipboard::URI_LIST, live.as_bytes().to_vec()), Flavor::text(&live_uri)]);
        let mut params = json!({
            "privateClipboard": false,
            "text": file_uri,
            CAPTURED_CLIPBOARD: true,
            CAPTURED_FILES: [png_path.to_string_lossy()],
        });
        let filled = fill(&mut a, "edit.paste", &mut params);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(matches!(filled, PasteFill::Handled(Ok(_))), "captured text naming picture files must paste the picture file");
        assert_eq!(a.session.doc.media.len(), 1);
        let media = a.session.doc.media.values().next().unwrap();
        assert_eq!(wordcraft_render::image_size(media), Some((4, 4)), "the captured picture, not the live one");
        assert!(params.get(CAPTURED_FILES).is_none());

        // Other captured content must not re-read live clipboard formats.
        let mut b = app_holding(&[Flavor::text("LATER"), Flavor::new(HTML, b"<p><b>LATER_HTML</b></p>".to_vec())]);
        let mut plain_params = json!({
            "privateClipboard": false,
            "text": "captured plain",
            CAPTURED_CLIPBOARD: true,
        });
        let plain_filled = fill(&mut b, "edit.paste", &mut plain_params);
        assert!(matches!(plain_filled, PasteFill::Continue));
        assert_eq!(plain_params.get("text").and_then(Value::as_str), Some("captured plain"));
        assert!(plain_params.get("html").is_none(), "captured plain paste must not re-read live HTML");
        assert!(plain_params.get(CAPTURED_CLIPBOARD).is_none());
    }

    #[test]
    fn event_matches_live_handles_input_text_limit_and_line_endings() {
        let full = "a".repeat(INPUT_TEXT_LIMIT + 10);
        let cut = &full[..INPUT_TEXT_LIMIT];
        assert!(event_matches_live(&full, cut), "event cut at INPUT_TEXT_LIMIT matches longer live text");
        assert!(event_matches_live(&full, &full), "exact match above limit");
        assert!(!event_matches_live(&full, &full[..INPUT_TEXT_LIMIT - 1]), "shorter prefix below limit is stale");

        let mut different = full.clone();
        different.replace_range(INPUT_TEXT_LIMIT - 1..INPUT_TEXT_LIMIT, "b");
        assert!(!event_matches_live(&different, cut), "different text at same length is stale");

        // Multi-byte UTF-8: byte len >= INPUT_TEXT_LIMIT with fewer than INPUT_TEXT_LIMIT chars must not match a longer string.
        let multibyte_short = "\u{00e9}".repeat(INPUT_TEXT_LIMIT - 1);
        let multibyte_long = "\u{00e9}".repeat(INPUT_TEXT_LIMIT + 10);
        assert!(multibyte_short.len() >= INPUT_TEXT_LIMIT);
        assert!(!event_matches_live(&multibyte_long, &multibyte_short));
        assert!(event_matches_live(&multibyte_long, &"\u{00e9}".repeat(INPUT_TEXT_LIMIT)));

        // `\r\n` split right at the `INPUT_TEXT_LIMIT` character boundary vs normalized before `cap_text`.
        let crlf_split_live = format!("{}\r\nmore", "a".repeat(INPUT_TEXT_LIMIT - 1));
        let crlf_split_event = format!("{}\r", "a".repeat(INPUT_TEXT_LIMIT - 1));
        assert!(event_matches_live(&crlf_split_live, &crlf_split_event));

        let crlf_norm_live = format!("{}{}", "\r\n".repeat(100), "a".repeat(INPUT_TEXT_LIMIT));
        let crlf_norm_event = format!("{}{}", "\n".repeat(100), "a".repeat(INPUT_TEXT_LIMIT - 100));
        assert!(event_matches_live(&crlf_norm_live, &crlf_norm_event));
    }

    /// A paste event longer than `INPUT_TEXT_LIMIT` is truncated by the framework before reaching
    /// `fill`; when the capped text is a prefix of the live clipboard, `fill` must treat the
    /// clipboard as matching and paste the full live text and rich formatting (#10977).
    #[test]
    fn capped_paste_event_text_keeps_full_text_and_formatting() {
        let full = "a".repeat(INPUT_TEXT_LIMIT + 10);
        let cut = &full[..INPUT_TEXT_LIMIT];
        let html = Flavor::new(HTML, format!("<p><b>{full}</b></p>").into_bytes());
        let mut a = app_holding(&[Flavor::text(&full), html]);
        a.run("edit.paste", json!({"pasteEventText": cut})).unwrap();
        let pasted = first_para(&a);
        assert_eq!(pasted.chars().count(), INPUT_TEXT_LIMIT + 10);
        assert_eq!(pasted, full);
        assert!(bold_at(&a, 0));
        assert!(bold_at(&a, INPUT_TEXT_LIMIT + 5));

        // If the live clipboard changed to a different long document, the stale branch still runs.
        let other = "b".repeat(INPUT_TEXT_LIMIT + 10);
        let other_html = Flavor::new(HTML, format!("<p><b>{other}</b></p>").into_bytes());
        let mut stale = app_holding(&[Flavor::text(&other), other_html]);
        stale.run("edit.paste", json!({"pasteEventText": cut})).unwrap();
        let stale_pasted = first_para(&stale);
        assert_eq!(stale_pasted.chars().count(), INPUT_TEXT_LIMIT);
        assert_eq!(stale_pasted, cut);
        assert!(!bold_at(&stale, 0));
    }
}
