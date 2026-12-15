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
use craft::platform::clock::monotonic_ms;
// PLAN(app-hub): craft facade path of the framework's clipboard handle, and the craft-platform dependency
use craft::ui::runtime::commands::{ClipItem, ClipboardHandle};
use serde_json::Value;
use wordcraft_engine::cmd::paste::{MAX_PASTE_BYTES, MAX_PICTURE_BYTES};

use crate::{WordApp, paste_picture};

/// Longest side of a copied picture, in pixels.
const MAX_SIDE: usize = 16_000;
/// Most pixels in a copied picture (200 MB of RGBA).
const MAX_PIXELS: usize = 50_000_000;
/// Longest side of a copied picture bitmap that is decoded and offered on the UI thread, in pixels.
const MAX_BITMAP_SIDE: usize = 4_096;
/// Most pixels in a copied picture bitmap that is decoded and offered on the UI thread (~16 MB of RGBA).
///
/// The platform encodes the bitmap as PNG synchronously inside `ClipboardHandle::offer` (arboard on
/// X11 and Windows, the Wayland offer), which froze the window for multi-megapixel photos (#7137).
/// A larger picture is therefore decoded, PNG-encoded, and offered on a dedicated background
/// publisher off the UI thread and outside craft's clipboard mutex, at its full size: it is not
/// shrunk, because on X11 (and when the HTML is over [`MAX_PASTE_BYTES`]) the bitmap is all other
/// programs get. Where there is no background publisher (the web build or direct test clipboards)
/// it is offered at once.
const MAX_BITMAP_PIXELS: usize = 4_000_000;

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
    let Some(ctx) = app.ctx.clone() else {
        // No clipboard to read: the event's text is all there is to paste.
        if let Some(t) = event_text
            && !o.contains_key("text")
        {
            o.insert("text".into(), Value::String(t));
        }
        return PasteFill::Continue;
    };
    let explicit = ["text", "html", "rtf", "picture"].iter().any(|k| o.contains_key(*k));
    if !explicit && !o.contains_key("privateClipboard") {
        settle_pending(app, &ctx);
    }
    let clip = ClipboardHandle::of(&ctx);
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
        let own = app.clipboard_published && holds_ours(&ctx, &clip);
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
    let merge_bitmap = id == "edit.pasteMerge" && !explicit && !owned;
    if (ordinary || merge_bitmap) && o.get("text").is_none() && o.get("html").is_none() && !o.contains_key("rtf") {
        // `insert.picture` doesn't leave an equation being edited the way the paste commands do
        // (the caret sits at its start), so leave it first: the picture lands after it.
        if app.session.math.is_some() {
            let _ = app.run("equation.exit", serde_json::json!({}));
        }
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
    if matches!(result, Ok(Written::Fenced)) {
        cancel_pending(ctx);
    }
    matches!(result, Ok(Written::Written))
}

#[cfg(not(target_arch = "wasm32"))]
mod async_offer {
    use std::path::PathBuf;
    use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

    use craft::platform::clipboard::{
        Clipboard, ClipboardBackend, ClipboardError, ClipboardImage, Flavor, HTML, LaterRead, PNG, TryLaterRead, Written,
    };

    /// What a background offer left for the UI thread: the generation it served, whether native
    /// ownership was published, any plain-text fallback when unavailable, and any error.
    pub(super) struct Done {
        pub(super) generation: u64,
        pub(super) published: bool,
        pub(super) fallback_text: Option<Arc<str>>,
        pub(super) error: Option<String>,
    }

    struct PictureJob {
        generation: u64,
        ctx: egui::Context,
        bytes: Arc<Vec<u8>>,
        html: Option<Arc<str>>,
        text: Arc<str>,
    }

    #[derive(Default)]
    struct Publication {
        latest_gen: u64,
        pending_gen: Option<u64>,
        queued: Option<PictureJob>,
        done: Option<Done>,
        worker: Option<std::thread::JoinHandle<()>>,
        shutdown: bool,
    }

    /// Thread-safe clipboard publication service registered on desktop contexts (#7137).
    ///
    /// Lock order is strictly `clipboard` before `pub_state`. `AsyncBackend::take_arrived` never
    /// locks either, so per-frame `clipboard::begin_frame` never stalls while a picture encodes.
    pub(super) struct AsyncState {
        clipboard: Mutex<Clipboard>,
        pub_state: Mutex<Publication>,
        wake_worker: Condvar,
        wake_settled: Condvar,
    }

    impl AsyncState {
        pub(super) fn new(backend: impl ClipboardBackend + 'static) -> Self {
            Self {
                clipboard: Mutex::new(Clipboard::new(backend)),
                pub_state: Mutex::new(Publication::default()),
                wake_worker: Condvar::new(),
                wake_settled: Condvar::new(),
            }
        }

        fn clipboard(&self) -> MutexGuard<'_, Clipboard> {
            self.clipboard.lock().unwrap_or_else(PoisonError::into_inner)
        }

        fn pub_state(&self) -> MutexGuard<'_, Publication> {
            self.pub_state.lock().unwrap_or_else(PoisonError::into_inner)
        }

        /// Advance the generation and discard any pending or unpolled background picture copy.
        pub(super) fn begin_sync_write(&self) -> u64 {
            let mut s = self.pub_state();
            s.latest_gen += 1;
            s.pending_gen = None;
            s.queued = None;
            s.done = None;
            self.wake_settled.notify_all();
            s.latest_gen
        }

        fn is_current(&self, generation: u64) -> bool {
            self.pub_state().latest_gen == generation
        }

        /// Store `done` only when its generation is still current, preserving newer results.
        pub(super) fn store_done(&self, done: Done) {
            let mut s = self.pub_state();
            if s.latest_gen == done.generation {
                s.pending_gen = None;
                s.done = Some(done);
                self.wake_settled.notify_all();
            }
        }

        pub(super) fn take_done(&self) -> Option<Done> {
            let mut s = self.pub_state();
            let done = s.done.take()?;
            (done.generation == s.latest_gen).then_some(done)
        }

        pub(super) fn wait_settled(&self) {
            let mut s = self.pub_state();
            while s.pending_gen.is_some() && !s.shutdown {
                s = self.wake_settled.wait(s).unwrap_or_else(PoisonError::into_inner);
            }
        }

        pub(super) fn holds_ours(&self) -> bool {
            self.clipboard().holds_ours()
        }

        pub(super) fn enqueue_picture(self: &Arc<Self>, ctx: &egui::Context, bytes: Arc<Vec<u8>>, html: Option<Arc<str>>, text: Arc<str>) -> bool {
            let mut s = self.pub_state();
            if s.shutdown {
                return false;
            }
            if s.worker.is_none() {
                let state = Arc::clone(self);
                let Ok(handle) = std::thread::Builder::new().name("wordcraft-clipboard-offer".into()).spawn(move || state.worker_loop()) else {
                    return false;
                };
                s.worker = Some(handle);
            }
            s.latest_gen += 1;
            let generation = s.latest_gen;
            s.pending_gen = Some(generation);
            s.done = None;
            s.queued = Some(PictureJob { generation, ctx: ctx.clone(), bytes, html, text });
            self.wake_worker.notify_one();
            true
        }

        fn worker_loop(self: Arc<Self>) {
            struct Guard<'a>(&'a AsyncState);
            impl Drop for Guard<'_> {
                fn drop(&mut self) {
                    let mut s = self.0.pub_state();
                    if !s.shutdown {
                        s.worker = None;
                        s.pending_gen = None;
                        s.queued = None;
                        self.0.wake_settled.notify_all();
                    }
                }
            }
            let _guard = Guard(&self);
            loop {
                let job = {
                    let mut s = self.pub_state();
                    loop {
                        if let Some(job) = s.queued.take() {
                            break job;
                        }
                        if s.shutdown {
                            return;
                        }
                        s = self.wake_worker.wait(s).unwrap_or_else(PoisonError::into_inner);
                    }
                };
                // Decode and PNG-encode off-lock so frames and other clipboard operations never stall.
                let prepared = prepare_picture(&job.bytes);
                if !self.is_current(job.generation) {
                    continue;
                }
                let (flavors, error) = picture_flavors(prepared, job.html, &job.text);
                let mut inner = self.clipboard();
                if !self.is_current(job.generation) {
                    continue;
                }
                let (published, fallback_text) = if flavors.is_empty() {
                    (false, None)
                } else {
                    match inner.write(&flavors) {
                        Ok(Written::Written) => (true, None),
                        Ok(Written::Fenced) => (false, None),
                        Err(e) => {
                            log::warn!("clipboard: {e}");
                            let fallback =
                                matches!(e, ClipboardError::Unavailable).then(|| (!job.text.is_empty()).then(|| job.text.clone())).flatten();
                            (false, fallback)
                        }
                    }
                };
                self.store_done(Done { generation: job.generation, published, fallback_text, error });
                drop(inner);
                job.ctx.request_repaint();
            }
        }
    }

    struct AsyncBackend {
        state: Arc<AsyncState>,
        readable_any_time: bool,
    }

    impl Drop for AsyncBackend {
        fn drop(&mut self) {
            let worker = {
                let mut s = self.state.pub_state();
                s.shutdown = true;
                s.queued = None;
                s.pending_gen = None;
                self.state.wake_worker.notify_all();
                self.state.wake_settled.notify_all();
                s.worker.take()
            };
            if let Some(worker) = worker {
                let _ = worker.join();
            }
        }
    }

    impl ClipboardBackend for AsyncBackend {
        fn write(&mut self, flavors: &[Flavor]) -> Result<usize, ClipboardError> {
            let generation = self.state.begin_sync_write();
            let mut inner = self.state.clipboard();
            if !self.state.is_current(generation) {
                return Ok(0);
            }
            let _ = inner.write(flavors)?;
            Ok(0)
        }

        fn read(&mut self, mimes: &[&str], limit: u64) -> Result<Option<Flavor>, ClipboardError> {
            self.state.clipboard().backend_mut().read(mimes, limit)
        }

        fn read_image(&mut self, limit: u64) -> Result<Option<ClipboardImage>, ClipboardError> {
            self.state.clipboard().backend_mut().read_image(limit)
        }

        fn read_files(&mut self, limit: usize) -> Result<Option<Vec<PathBuf>>, ClipboardError> {
            self.state.clipboard().backend_mut().read_files(limit)
        }

        fn has(&mut self, mimes: &[&str]) -> bool {
            self.state.clipboard().backend_mut().has(mimes)
        }

        fn has_in_background(&mut self, mimes: &[&str]) -> bool {
            self.state.clipboard().backend_mut().has_in_background(mimes)
        }

        fn read_later(&mut self, mimes: &[&str], limit: u64) -> Result<Option<LaterRead>, ClipboardError> {
            self.state.clipboard().backend_mut().read_later(mimes, limit)
        }

        fn try_read_later(&mut self, mimes: &[&str], limit: u64) -> Result<Option<TryLaterRead>, ClipboardError> {
            self.state.clipboard().backend_mut().try_read_later(mimes, limit)
        }

        fn readable_any_time(&self) -> bool {
            self.readable_any_time
        }

        fn offer(&mut self, flavors: Vec<Flavor>) {
            self.state.clipboard().backend_mut().offer(flavors);
        }

        fn formats(&mut self) -> Vec<String> {
            self.state.clipboard().backend_mut().formats()
        }

        fn owns(&mut self) -> Option<bool> {
            Some(self.state.clipboard().holds_ours())
        }

        fn take_arrived(&mut self) -> bool {
            false
        }
    }

    fn state_id() -> egui::Id {
        egui::Id::unique("wordcraft-clipboard-offers")
    }

    pub(super) fn state(ctx: &egui::Context) -> Option<Arc<AsyncState>> {
        ctx.data(|d| d.get_temp::<Arc<AsyncState>>(state_id()))
    }

    pub(super) fn wrap(ctx: &egui::Context, backend: impl ClipboardBackend + 'static) -> Clipboard {
        let readable_any_time = backend.readable_any_time();
        let state = Arc::new(AsyncState::new(backend));
        ctx.data_mut(|d| d.insert_temp(state_id(), Arc::clone(&state)));
        Clipboard::new(AsyncBackend { state, readable_any_time })
    }

    /// Decode and PNG-encode a large raster picture off-lock before acquiring the clipboard mutex.
    fn prepare_picture(bytes: &[u8]) -> Result<(ClipboardImage, Option<Vec<u8>>), String> {
        let img = super::decode_dynamic(bytes)?;
        let png = wordcraft_geom::picture::encode_png(&img).ok();
        let rgba = img.into_rgba8();
        let image = ClipboardImage { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() };
        if !image.is_whole() {
            return Err("the picture's size doesn't match its pixels".into());
        }
        Ok((image, png))
    }

    fn picture_flavors(
        prepared: Result<(ClipboardImage, Option<Vec<u8>>), String>,
        html: Option<Arc<str>>,
        text: &str,
    ) -> (Vec<Flavor>, Option<String>) {
        let rest = [html.map(|h| Flavor::new(HTML, h.as_bytes().to_vec())), (!text.is_empty()).then(|| Flavor::text(text))].into_iter().flatten();
        match prepared {
            Ok((image, png)) => {
                let flavors = std::iter::once(Flavor::rgba8(&image)).chain(png.map(|p| Flavor::new(PNG, p))).chain(rest).collect();
                (flavors, None)
            }
            Err(e) => (rest.collect(), Some(format!("Couldn't copy the picture to the system clipboard: {e}"))),
        }
    }
}

/// Wrap `backend` in an ordered background-capable clipboard and register its publisher on `ctx`.
#[cfg(not(target_arch = "wasm32"))]
pub fn async_clipboard(
    ctx: &egui::Context,
    backend: impl craft::platform::clipboard::ClipboardBackend + 'static,
) -> craft::platform::clipboard::Clipboard {
    async_offer::wrap(ctx, backend)
}

fn holds_ours(ctx: &egui::Context, clip: &ClipboardHandle) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(state) = async_offer::state(ctx) {
        return state.holds_ours();
    }
    #[cfg(target_arch = "wasm32")]
    let _ = ctx;
    clip.holds_ours()
}

fn cancel_pending(ctx: &egui::Context) {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(state) = async_offer::state(ctx) {
        let _ = state.begin_sync_write();
    }
    #[cfg(target_arch = "wasm32")]
    let _ = ctx;
}

/// Wait for any pending background picture offer to settle, then apply its completion.
fn settle_pending(app: &mut WordApp, ctx: &egui::Context) {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(state) = async_offer::state(ctx) {
        state.wait_settled();
        poll(app, ctx);
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (app, ctx);
}

/// Take what a finished background offer left: ownership, any fallback copy, and any error,
/// unless a newer copy has started since. Runs every frame.
pub(crate) fn poll(app: &mut WordApp, ctx: &egui::Context) {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(done) = async_offer::state(ctx).and_then(|s| s.take_done()) {
        app.clipboard_published = done.published;
        if let Some(text) = done.fallback_text {
            ctx.copy_text(text.to_string());
        }
        if let Some(e) = done.error {
            app.status(e);
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (app, ctx);
}

/// Offer a copied picture (or why it couldn't be decoded) with its HTML and text on the UI thread.
fn offer_picture(ctx: &egui::Context, image: Result<egui::ColorImage, String>, html: Option<Arc<str>>, text: Arc<str>) -> (bool, Option<String>) {
    let rest = [html.map(ClipItem::Html), (!text.is_empty()).then(|| ClipItem::Text(text.clone()))].into_iter().flatten();
    match image {
        Ok(image) => {
            let items: Vec<ClipItem> = std::iter::once(ClipItem::Image(Arc::new(image))).chain(rest).collect();
            (offer_or_copy_text(ctx, &items, &text), None)
        }
        Err(e) => {
            let error = Some(format!("Couldn't copy the picture to the system clipboard: {e}"));
            let items: Vec<ClipItem> = rest.collect();
            // An empty offer would clear the system clipboard; leave it alone instead.
            if items.is_empty() {
                cancel_pending(ctx);
                (false, error)
            } else {
                (offer_or_copy_text(ctx, &items, &text), error)
            }
        }
    }
}

/// Put what Copy or Cut returned on the system clipboard: a lone picture as an image with its
/// HTML and text; anything else as text, HTML and RTF (equations as MathML, #816; a lone
/// equation in the MathML formats too, #1297; formatting for other programs, #1523).
///
/// A large raster picture is decoded, PNG-encoded, and offered on the background publisher, at
/// full size, so encoding doesn't freeze the window (#7137); [`poll`] takes the outcome.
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
    let html = (!s("html").is_empty() && s("html").len() <= MAX_PASTE_BYTES).then(|| Arc::<str>::from(s("html")));
    let items: Vec<ClipItem> = match copied_image(app) {
        #[cfg(not(target_arch = "wasm32"))]
        Some(Copied::Large(bytes))
            if async_offer::state(ctx).is_some_and(|state| state.enqueue_picture(ctx, bytes.clone(), html.clone(), Arc::from(s("text")))) =>
        {
            app.clipboard_published = false;
            return;
        }
        Some(picture) => {
            let image = match picture {
                Copied::Rendered(image) => Ok(image),
                Copied::Large(bytes) | Copied::Small(bytes) => decode_image(&bytes),
                Copied::Failed(e) => Err(e),
            };
            let (published, error) = offer_picture(ctx, image, html, Arc::from(s("text")));
            if let Some(e) = error {
                app.status(e);
            }
            app.clipboard_published = published;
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

/// The single copied picture, ready to offer or, for a raster one, still to decode.
enum Copied {
    /// A metafile, already drawn.
    Rendered(egui::ColorImage),
    /// A raster picture small enough to decode and offer on the UI thread.
    Small(Arc<Vec<u8>>),
    /// A raster picture over [`MAX_BITMAP_SIDE`] or [`MAX_BITMAP_PIXELS`]: decoded and offered off the UI thread.
    Large(Arc<Vec<u8>>),
    /// A picture that couldn't be drawn, and why.
    Failed(String),
}

/// Extract the single copied image from the clipboard fragment, if that is all that was copied.
fn copied_image(app: &WordApp) -> Option<Copied> {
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
            match color_image(image.width as usize, image.height as usize, &image.to_straight()) {
                Ok(image) => Copied::Rendered(image),
                Err(e) => Copied::Failed(e),
            }
        }
        None if wordcraft_geom::picture::dimensions(bytes).is_none_or(|(w, h)| is_large_bitmap(w, h)) => Copied::Large(bytes.clone()),
        None => Copied::Small(bytes.clone()),
    })
}

/// Whether a bitmap exceeds [`MAX_BITMAP_SIDE`] or [`MAX_BITMAP_PIXELS`].
fn is_large_bitmap(w: u32, h: u32) -> bool {
    w as usize > MAX_BITMAP_SIDE || h as usize > MAX_BITMAP_SIDE || (w as usize).checked_mul(h as usize).is_none_or(|n| n > MAX_BITMAP_PIXELS)
}

/// Decode raster image bytes under bounded size limits.
fn decode_dynamic(bytes: &[u8]) -> Result<image::DynamicImage, String> {
    if bytes.len() as u64 > paste_picture::MAX_FILE_BYTES {
        return Err("the picture file is larger than 200 MB".into());
    }
    let (w, h) = wordcraft_geom::picture::dimensions(bytes).ok_or_else(|| "unsupported or unreadable picture".to_string())?;
    let pixels = (w as usize).checked_mul(h as usize);
    if w == 0 || h == 0 || w as usize > MAX_SIDE || h as usize > MAX_SIDE || pixels.is_none_or(|n| n > MAX_PIXELS) {
        return Err(format!("the picture is too large to copy ({w} × {h} pixels)"));
    }
    let budget = (MAX_PIXELS as u64).saturating_mul(8);
    wordcraft_geom::picture::decode_for_drawing(bytes, budget, MAX_SIDE as u32).map_err(|e| e.to_string())
}

/// Decode raster image bytes into an unpremultiplied RGBA8 image under bounded size limits.
fn decode_image(bytes: &[u8]) -> Result<egui::ColorImage, String> {
    let rgba = decode_dynamic(bytes)?.into_rgba8();
    let (w, h) = (rgba.width() as usize, rgba.height() as usize);
    color_image(w, h, &rgba.into_raw())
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

    #[cfg(target_arch = "wasm32")]
    use craft::platform::clipboard::Clipboard;
    use craft::platform::clipboard::{ClipboardBackend, ClipboardError, ClipboardImage, Flavor, MemoryClipboard, RGBA8, URI_LIST};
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
        let mut backend = FilesClipboard(MemoryClipboard::default(), image_error);
        if !flavors.is_empty() {
            let _ = backend.write(flavors).unwrap();
        }
        let ctx = egui::Context::default();
        #[cfg(not(target_arch = "wasm32"))]
        let clipboard = super::async_clipboard(&ctx, backend);
        #[cfg(target_arch = "wasm32")]
        let clipboard = Clipboard::new(backend);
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

    /// Wait for a background picture offer to finish and take its outcome, as the frame loop does.
    fn settle(a: &mut WordApp) {
        let ctx = a.ctx.clone().unwrap();
        settle_pending(a, &ctx);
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
    fn copying_and_pasting_large_jpeg_offers_full_size_off_the_ui_thread_and_preserves_original_jpeg() {
        let mut a = app_holding(&[]);
        // 3000x2000 = 6,000,000 pixels > MAX_BITMAP_PIXELS (4,000,000): decoded and offered on a
        // background thread (#7137), at full size.
        let rgb = vec![120u8; 3000 * 2000 * 3];
        let jpg = wordcraft_geom::picture::encode_jpeg(&rgb, 3000, 2000, 80).unwrap();
        let data = wordcraft_engine::cmd::insert::base64_encode(&jpg);
        a.run("insert.picture", json!({"data": data})).unwrap();
        a.run("select.all", json!({})).unwrap();
        a.run("edit.copy", json!({})).unwrap();
        settle(&mut a);
        assert!(a.clipboard_published);

        let clip = handle(&a).unwrap();
        let image = clip.read_image().unwrap().unwrap();
        assert!((image.width as usize) * (image.height as usize) > MAX_BITMAP_PIXELS);

        let html = clip.read(&[HTML]).unwrap().unwrap();
        assert!(String::from_utf8_lossy(&html.data).contains("<img src=\"data:image/jpeg;base64,"));

        // Pasting inside Wordcraft keeps the original JPEG bytes.
        a.run("document.setText", json!({"text": ""})).unwrap();
        let mut params = json!({});
        fill(&mut a, "edit.paste", &mut params);
        assert_eq!(params.get("privateClipboard"), Some(&Value::Bool(true)));
        a.run("edit.paste", params).unwrap();
        assert_eq!(a.session.doc.media.len(), 1);
        let pasted_bytes = a.session.doc.media.values().next().unwrap();
        assert_eq!(pasted_bytes.as_slice(), jpg.as_slice());
    }

    /// Without the HTML (over the paste limit) the bitmap is all other programs get, so it keeps
    /// its full size.
    #[test]
    fn copying_large_jpeg_without_html_offers_full_size_bitmap() {
        let mut a = app_holding(&[]);
        let rgb = vec![120u8; 3000 * 2000 * 3];
        let jpg = wordcraft_geom::picture::encode_jpeg(&rgb, 3000, 2000, 80).unwrap();
        let data = wordcraft_engine::cmd::insert::base64_encode(&jpg);
        a.run("insert.picture", json!({"data": data})).unwrap();
        a.run("select.all", json!({})).unwrap();
        let ctx = a.ctx.clone().unwrap();
        let mut r = a.run("edit.copy", json!({})).unwrap();
        r["html"] = Value::String("x".repeat(MAX_PASTE_BYTES + 1));
        put_result(&mut a, &ctx, &r);
        assert!(!a.clipboard_published, "the offer is still to finish");
        settle(&mut a);
        assert!(a.clipboard_published);
        let clip = handle(&a).unwrap();
        let image = clip.read_image().unwrap().unwrap();
        assert!((image.width as usize) * (image.height as usize) > MAX_BITMAP_PIXELS);
        assert!(image.width > 2449 && image.height > 1632, "not shrunk");
        assert!(clip.read(&[HTML]).unwrap().is_none());
    }

    /// A refused picture with oversized HTML and no text leaves the system clipboard alone.
    #[test]
    fn refused_picture_with_nothing_to_offer_leaves_clipboard_alone() {
        let mut a = app_holding(&[]);
        let png = paste_picture::png_from_rgba(MAX_SIDE + 1, 1, vec![255; (MAX_SIDE + 1) * 4]).unwrap();
        let data = wordcraft_engine::cmd::insert::base64_encode(&png);
        a.run("insert.picture", json!({"data": data})).unwrap();
        a.run("select.all", json!({})).unwrap();
        let ctx = a.ctx.clone().unwrap();
        let mut r = a.run("edit.copy", json!({})).unwrap();
        r["html"] = Value::String("x".repeat(MAX_PASTE_BYTES + 1));
        r["text"] = Value::String(String::new());
        // `edit.copy` already published; put something else there before the copy under test.
        let _ = handle(&a).unwrap().offer(&[ClipItem::Text(Arc::from("before"))]).unwrap();
        a.clipboard_published = true;
        put_result(&mut a, &ctx, &r);
        settle(&mut a);
        assert!(!a.clipboard_published);
        assert!(a.status.as_ref().is_some_and(|s| s.text.contains("too large")));
        let clip = handle(&a).unwrap();
        let text = clip.read(&[TEXT]).unwrap().unwrap();
        assert_eq!(text.data, b"before");
    }

    #[cfg(not(target_arch = "wasm32"))]
    mod async_tests {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Condvar, Mutex};

        use super::*;
        use craft::platform::clipboard::{ClipboardBackend, ClipboardError, ClipboardImage, Flavor, MemoryClipboard, PNG, TEXT};

        struct BlockingClipboard {
            inner: MemoryClipboard,
            gate: Arc<(Mutex<bool>, Condvar)>,
            entered: Arc<(Mutex<bool>, Condvar)>,
            saw_png: Arc<AtomicBool>,
        }

        impl ClipboardBackend for BlockingClipboard {
            fn write(&mut self, flavors: &[Flavor]) -> Result<usize, ClipboardError> {
                if flavors.iter().any(|f| f.mime == PNG) {
                    self.saw_png.store(true, Ordering::SeqCst);
                }
                {
                    let (lock, cv) = &*self.entered;
                    *lock.lock().unwrap() = true;
                    cv.notify_all();
                }
                let (lock, cv) = &*self.gate;
                let mut blocked = lock.lock().unwrap();
                while *blocked {
                    blocked = cv.wait(blocked).unwrap();
                }
                self.inner.write(flavors)
            }
            fn read(&mut self, mimes: &[&str], limit: u64) -> Result<Option<Flavor>, ClipboardError> {
                self.inner.read(mimes, limit)
            }
            fn read_image(&mut self, limit: u64) -> Result<Option<ClipboardImage>, ClipboardError> {
                self.inner.read_image(limit)
            }
            fn read_files(&mut self, limit: usize) -> Result<Option<Vec<std::path::PathBuf>>, ClipboardError> {
                self.inner.read_files(limit)
            }
            fn has(&mut self, mimes: &[&str]) -> bool {
                self.inner.has(mimes)
            }
            fn formats(&mut self) -> Vec<String> {
                self.inner.formats()
            }
        }

        fn blocking_app(initial: &[Flavor]) -> (WordApp, Arc<(Mutex<bool>, Condvar)>, Arc<(Mutex<bool>, Condvar)>, Arc<AtomicBool>) {
            let mut inner = MemoryClipboard::default();
            if !initial.is_empty() {
                let _ = inner.write(initial).unwrap();
            }
            let gate = Arc::new((Mutex::new(true), Condvar::new()));
            let entered = Arc::new((Mutex::new(false), Condvar::new()));
            let saw_png = Arc::new(AtomicBool::new(false));
            let ctx = egui::Context::default();
            let clipboard = async_clipboard(
                &ctx,
                BlockingClipboard { inner, gate: Arc::clone(&gate), entered: Arc::clone(&entered), saw_png: Arc::clone(&saw_png) },
            );
            craft::ui::install(&ctx, crate::test_harness::install_spec().clipboard(clipboard)).unwrap();
            let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
            a.ctx = Some(ctx);
            (a, gate, entered, saw_png)
        }

        fn large_jpeg() -> Vec<u8> {
            let rgb = vec![120u8; 3000 * 2000 * 3];
            wordcraft_geom::picture::encode_jpeg(&rgb, 3000, 2000, 80).unwrap()
        }

        fn wait_flag(flag: &(Mutex<bool>, Condvar)) {
            let (lock, cv) = flag;
            let mut v = lock.lock().unwrap();
            while !*v {
                v = cv.wait(v).unwrap();
            }
        }

        fn release_gate(gate: &(Mutex<bool>, Condvar)) {
            let (lock, cv) = gate;
            *lock.lock().unwrap() = false;
            cv.notify_all();
        }

        /// While a large picture offer is writing on the worker thread, per-frame `before_input`
        /// (`clipboard::begin_frame` -> `take_arrived_paste`) and UI passes neither block nor
        /// trip pass-state checks, and PNG encoding is already prepared before the write lock.
        #[test]
        fn large_picture_background_write_does_not_block_frames_or_touch_pass_state() {
            let (mut a, gate, entered, saw_png) = blocking_app(&[]);
            let jpg = large_jpeg();
            let data = wordcraft_engine::cmd::insert::base64_encode(&jpg);
            a.run("insert.picture", json!({"data": data})).unwrap();
            a.run("select.all", json!({})).unwrap();
            a.run("edit.copy", json!({})).unwrap();
            assert!(!a.clipboard_published, "unfinished native offer must not be marked published");

            wait_flag(&entered);
            assert!(saw_png.load(Ordering::SeqCst), "PNG should be pre-encoded before acquiring the write lock");

            // A full frame setup (`embed::before_input` -> `clipboard::begin_frame`) must not block
            // while the worker holds the backend write lock.
            let ctx = a.ctx.clone().unwrap();
            craft::ui::shell::embed::before_input(&ctx, |out| a.frame_input(out));
            // Completing the worker write during an active UI pass must not access pass_state or fence.
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                release_gate(&gate);
                settle_pending(&mut a, ui.ctx());
            });
            out.textures_delta.clear();
            assert!(a.clipboard_published);
            assert!(handle(&a).unwrap().read_image().unwrap().is_some());
        }

        /// Pasting while a large picture offer is still in flight settles the offer and pastes the
        /// newly copied private fragment rather than the previous system clipboard contents.
        #[test]
        fn paste_during_pending_large_picture_uses_new_fragment_not_previous_clipboard() {
            let (mut a, gate, entered, _) = blocking_app(&[Flavor::text("before")]);
            let jpg = large_jpeg();
            let data = wordcraft_engine::cmd::insert::base64_encode(&jpg);
            a.run("insert.picture", json!({"data": data})).unwrap();
            a.run("select.all", json!({})).unwrap();
            a.run("edit.copy", json!({})).unwrap();
            assert!(!a.clipboard_published);
            wait_flag(&entered);

            // Release the worker shortly after Paste starts so Paste must wait for it to settle.
            let gate_bg = Arc::clone(&gate);
            let releaser = std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(25));
                release_gate(&gate_bg);
            });
            a.run("document.setText", json!({"text": ""})).unwrap();
            a.run("edit.paste", json!({})).unwrap();
            releaser.join().unwrap();

            assert!(a.clipboard_published);
            assert_eq!(a.session.doc.media.len(), 1);
            assert_eq!(a.session.doc.media.values().next().unwrap().as_slice(), jpg.as_slice());
        }

        /// A newer synchronous text copy ordered against an in-flight background picture wins on
        /// the clipboard, and a stale completion cannot overwrite a newer completion or its error.
        #[test]
        fn newer_copy_wins_over_in_flight_picture_and_stale_done_is_rejected() {
            let (mut a, gate, entered, _) = blocking_app(&[]);
            let jpg = large_jpeg();
            let data = wordcraft_engine::cmd::insert::base64_encode(&jpg);
            a.run("insert.picture", json!({"data": data})).unwrap();
            a.run("select.all", json!({})).unwrap();
            a.run("edit.copy", json!({})).unwrap();
            wait_flag(&entered);

            let gate_bg = Arc::clone(&gate);
            let releaser = std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(25));
                release_gate(&gate_bg);
            });
            a.run("document.setText", json!({"text": "newer"})).unwrap();
            a.run("select.all", json!({})).unwrap();
            a.run("edit.copy", json!({})).unwrap();
            releaser.join().unwrap();

            let ctx = a.ctx.clone().unwrap();
            poll(&mut a, &ctx);
            assert!(a.clipboard_published);
            assert_eq!(handle(&a).unwrap().read(&[TEXT]).unwrap().unwrap().data, b"newer");

            // Direct check: a stale Done must not replace the current generation's Done or error.
            let state = async_offer::state(&ctx).unwrap();
            let older = state.begin_sync_write();
            let newer = state.begin_sync_write();
            state.store_done(async_offer::Done { generation: newer, published: false, fallback_text: None, error: Some("newer error".into()) });
            state.store_done(async_offer::Done { generation: older, published: true, fallback_text: None, error: None });
            let kept = state.take_done().expect("current completion preserved");
            assert_eq!(kept.generation, newer);
            assert!(!kept.published);
            assert_eq!(kept.error.as_deref(), Some("newer error"));
        }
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
