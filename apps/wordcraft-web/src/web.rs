//! The browser shell: the framework host (files, intake, clipboard, print, settings), the
//! unsaved-changes guard and the eframe web runner.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use craft::automation::control::ControlChannel;
use craft::host::{Files, Host, Wake};
use craft::platform::appearance::SystemReader;
use craft::platform::browser_files::BrowserFiles;
use craft::platform::clipboard::{Clipboard, ClipboardError, EventClipboard, Flavor, HTML, LateOffers, TEXT};
use craft::platform::open::{DroppedFile, FileIntake, IntakeSender};
use craft::print::spool::Spool;
use craft::settings::SharedSettings;
use craft::ui::InstallSpec;
use craft::ui::shell::embed;
use craft::window::system::NoWindows;
use wasm_bindgen::JsCast as _;
use wordcraft_engine::Session;
use wordcraft_ui_egui::prefs::Prefs;
use wordcraft_ui_egui::{Services, WordApp};

use crate::copy_formats::{Copy, Writes};

mod font_store;
mod local_font_status;
const CANVAS_ID: &str = "wordcraft_canvas";
const LOADING_ID: &str = "wordcraft_loading";

pub fn start() {
    eframe::WebLogger::init(log::LevelFilter::Info).ok();
    wasm_bindgen_futures::spawn_local(async {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            log::error!("no document");
            return;
        };
        let Some(canvas) = document.get_element_by_id(CANVAS_ID).and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok()) else {
            log::error!("missing <canvas id=\"{CANVAS_ID}\">");
            return;
        };
        // Host modes (`craft-web-host`): `?host=parent`, a same-origin page framing WordCraft, opens documents in
        // it and stores what it saves (`host`); unframed there is no parent, so that URL on its
        // own stays the normal app with downloads. `data-host="page"` on the canvas opts a page
        // in instead: it runs WordCraft in its own document and talks over DOM `CustomEvent`s
        // on the canvas (`host`). The host guards leaving the page, so this one doesn't.
        let bridge = crate::host::Bridge::detect(&canvas);
        let app_bridge = bridge.clone();
        let dirty = Rc::new(Cell::new(false));
        let mut options = eframe::WebOptions::default();
        if query().contains("webgl")
            && let eframe::egui_wgpu::WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup
        {
            create.instance_descriptor.backends = eframe::wgpu::Backends::GL;
        }
        let result = eframe::WebRunner::new()
            .start(
                canvas,
                options,
                Box::new(move |cc| {
                    if let Some(rs) = &cc.wgpu_render_state {
                        log::info!("wordcraft-web: wgpu backend {:?}", rs.adapter.get_info().backend);
                    }
                    let ctx = cc.egui_ctx.clone();
                    // Fonts the user added on an earlier visit (#582); the app notices them arrive.
                    font_store::load_all(ctx.clone());

                    // The clipboard: the browser's paste event feeds it; a late paste (a picture read
                    // asynchronously) arrives through `late_offers`. The pass clock counts frames, so a late
                    // offer is readable in every pass of its frame.
                    let frame_ctx = ctx.clone();
                    let copy_ctx = ctx.clone();
                    let event_clipboard = EventClipboard::new(move || frame_ctx.cumulative_frame_nr(), move |flavors| copy_out(&copy_ctx, flavors))
                        .with_wake(waker(&ctx));
                    let late_offers = event_clipboard.late_offers();
                    if let Err(e) = listen_for_pasted_pictures(late_offers) {
                        log::error!("pasting pictures is unavailable: {e}");
                    }

                    // The browser's locale picks the new document's paper, the units and the
                    // decimal separator (#838).
                    let region = wordcraft_ui_egui::i18n::system_region();

                    // The stored interface language picks the fonts' script coverage, so the settings open first.
                    let (settings, report) = crate::prefs::open();
                    if report.has_problems() {
                        log::warn!("preferences: {report:?}");
                    }
                    let lang = wordcraft_ui_egui::i18n::Lang::from_pref(&settings.lock().get().language);
                    let spec = InstallSpec::new(craft::host::target::ShellInfo::current(), Arc::new(NoWindows))
                        .app_id("wordcraft")
                        .system(SystemReader::start(waker(&ctx)))
                        .clipboard(Clipboard::new(event_clipboard));
                    if let Err(e) = embed::install(&ctx, spec, &wordcraft_ui_egui::ui_fonts(lang)) {
                        log::error!("wordcraft-web: the UI runtime did not install: {e:?}");
                    }

                    // Files: the browser's pickers and downloads; a host page stores what is saved instead.
                    let browser = Arc::new(BrowserFiles::new(waker(&ctx)));
                    if app_bridge.is_none()
                        && let Err(e) = guard_unload(dirty.clone(), browser.clone())
                    {
                        log::error!("no unsaved-changes guard: {e}");
                    }
                    let files: Arc<dyn Files> =
                        if app_bridge.is_some() { Arc::new(crate::host::HostedFiles::new(browser.clone())) } else { browser.clone() };

                    let host = Arc::new(
                        Host::builder(wordcraft_ui_egui::APP)
                            .i18n(wordcraft_ui_egui::i18n::catalogs())
                            .files(files)
                            .settings(Arc::new(settings.clone()))
                            .lang(lang.craft_lang())
                            .build(),
                    );

                    let (intake, sender) = FileIntake::new(Wake::new(waker(&ctx)));

                    // In host mode the parent sends the document to edit; no sample meanwhile.
                    let sample = app_bridge.is_none() && query().contains("sample");
                    // A blank document is made below, once the preferences and the Normal template are in.
                    let doc = if sample { wordcraft_engine::sample::sample_document() } else { wordcraft_engine::doc::Document::new() };
                    let mut session = Session::new(doc);
                    session.system_region = region;
                    session.normal_store = Some(std::sync::Arc::new(NormalStore));
                    let messages = Rc::new(RefCell::new(Vec::new()));
                    let mut services = services(&host, ctx.clone(), dirty, messages.clone(), intake);
                    if let Some(bridge) = &app_bridge {
                        bridge.connect(&mut services, sender.clone());
                    }
                    let requests = crate::api::install(ctx.clone());
                    let mut app =
                        WordApp::new(session, services).with_host(host).with_settings(settings.clone()).with_control(ControlChannel::new(requests));
                    app.autosave = false;
                    app.tell_about_font_downloads();
                    // The first blank document, like every other: the Normal template's formatting
                    // (#4237), on the paper of the region chosen in File › Options, else the
                    // browser's (#838).
                    if !sample {
                        let doc = app.session.normal_document();
                        app.session.set_document(doc);
                    }
                    // No document to show: start on File › Home, as the desktop app does (#766).
                    if !sample {
                        app.start_screen();
                    }
                    // The host's name for the user signs this visit's work, but isn't stored as the
                    // browser's own preference, which a visit outside the host would restore.
                    let mut author = None;
                    if app_bridge.is_some()
                        && let Some(name) = query_param("author")
                    {
                        let own = app.session.author.clone();
                        crate::host::Bridge::set_author(&mut app, &name);
                        author = crate::prefs::HostAuthor::new(&app.session.author, &own);
                    }
                    Ok(Box::new(WebShell {
                        app,
                        sender,
                        messages,
                        settings,
                        author,
                        pending_dropped: Rc::new(Cell::new(0.0)),
                        pushed_dropped: Rc::new(Cell::new(0.0)),
                    }))
                }),
            )
            .await;
        // Ready only once the runner is up: starting can still fail after the app is made.
        if let Some(bridge) = &bridge {
            match &result {
                Ok(()) => bridge.post_ready(),
                Err(e) => bridge.post_failed(&format!("{e:?}")),
            }
        }
        if let Some(el) = document.get_element_by_id(LOADING_ID) {
            match result {
                Ok(()) => el.remove(),
                Err(e) => el.set_inner_html(&format!("<p>WordCraft failed to start: {e:?}</p><p>A browser with WebGPU or WebGL2 is required.</p>")),
            }
        }
    });
}

fn query() -> String {
    web_sys::window().and_then(|w| w.location().search().ok()).unwrap_or_default()
}

fn query_param(key: &str) -> Option<String> {
    web_sys::UrlSearchParams::new_with_str(&query()).ok()?.get(key)
}

/// A wake that asks `ctx` for a frame; callable from any task.
fn waker(ctx: &egui::Context) -> impl Fn() + Send + Sync + Clone + 'static {
    let ctx = ctx.clone();
    move || ctx.request_repaint()
}

thread_local! {
    static WRITES: RefCell<Writes> = RefCell::default();
    /// Set when the last copy reached the clipboard in no form: the next frame tells the user ([`WebShell::logic`]).
    static COPY_FAILED: Cell<bool> = const { Cell::new(false) };
}

/// The clipboard's copy path: the text with its HTML beside it, where eframe's own copy writes text only (#4536). A
/// browser without clipboard items gets the text from eframe. One that refuses the item gets the text written on its
/// own; if that is refused too, the status bar says so, and the user tries again (a new gesture is allowed to write).
fn copy_out(ctx: &egui::Context, flavors: &[Flavor]) -> Result<usize, ClipboardError> {
    let copy = crate::copy_formats::browser_copy(flavors)?;
    if !WRITES.with_borrow_mut(|w| w.start(&copy)) {
        return Ok(copy.index);
    }
    // Started here, while the copy event or the click still allows it.
    let mut write = match write_item(&copy) {
        Ok(write) => write,
        Err(e) => {
            log::warn!("copying text only: {e:?}");
            WRITES.with_borrow_mut(Writes::ended);
            ctx.copy_text(copy.text);
            return Ok(copy.index);
        }
    };
    let ctx = ctx.clone();
    let mut written = copy.clone();
    wasm_bindgen_futures::spawn_local(async move {
        loop {
            let mut result = wasm_bindgen_futures::JsFuture::from(write).await;
            if let Err(e) = &result {
                log::error!("couldn't copy the item: {e:?}");
                // Still the copy under way, so that a newer one waits for the text and is written after it.
                let text = write_text(&written.text).unwrap_or_else(|e| js_sys::Promise::reject(&e));
                result = wasm_bindgen_futures::JsFuture::from(text).await;
            }
            let next = WRITES.with_borrow_mut(Writes::ended);
            // A newer copy replaces this one, whatever became of it.
            if let (Err(e), None) = (&result, &next) {
                log::error!("couldn't copy the text: {e:?}");
                COPY_FAILED.set(true);
                ctx.request_repaint();
            }
            let Some(next) = next else { return };
            write = write_item(&next).unwrap_or_else(|e| js_sys::Promise::reject(&e));
            written = next;
        }
    });
    Ok(copy.index)
}

/// Asks the browser to write `text` alone. An error means that the write did not start.
fn write_text(text: &str) -> Result<js_sys::Promise, wasm_bindgen::JsValue> {
    let window = web_sys::window().filter(|w| w.is_secure_context()).ok_or("the page has no clipboard access")?;
    Ok(window.navigator().clipboard().write_text(text))
}

/// Asks the browser to write `copy` as one clipboard item. An error means that the write did not start.
fn write_item(copy: &Copy) -> Result<js_sys::Promise, wasm_bindgen::JsValue> {
    let window = web_sys::window().filter(|w| w.is_secure_context()).ok_or("the page has no clipboard access")?;
    let formats = js_sys::Object::new();
    for (mime, data) in [(TEXT, Some(&copy.text)), (HTML, copy.html.as_ref())] {
        let Some(data) = data else { continue };
        let options = web_sys::BlobPropertyBag::new();
        options.set_type(mime);
        let blob = web_sys::Blob::new_with_str_sequence_and_options(&js_sys::Array::of1(&data.into()), &options)?;
        js_sys::Reflect::set(&formats, &mime.into(), &blob)?;
    }
    let item = web_sys::ClipboardItem::new_with_record_from_str_to_blob_promise(&formats)?;
    Ok(window.navigator().clipboard().write(&js_sys::Array::of1(&item)))
}

/// Wraps the app to read dropped files asynchronously (browsers can't read them synchronously)
/// and feed them through the intake.
struct WebShell {
    app: WordApp,
    sender: IntakeSender,
    messages: Rc<RefCell<Vec<String>>>,
    settings: SharedSettings<Prefs>,
    /// Set when a host page named the user: its name is not kept in the stored preferences.
    author: Option<crate::prefs::HostAuthor>,
    /// Bytes of the dropped files whose reads are still in flight or that the app has not opened
    /// yet: admission against [`MAX_PENDING_DROPPED_BYTES`] refuses a drop's read before it
    /// begins, so a flood of drops cannot outpace the app opening them (#3684).
    pending_dropped: Rc<Cell<f64>>,
    /// The [`pending_dropped`](Self::pending_dropped) bytes pushed into the intake, released
    /// from the budget once the app's `logic` has opened them.
    pushed_dropped: Rc<Cell<f64>>,
}

impl eframe::App for WebShell {
    /// Runs one browser frame: forwards queued host messages to the status bar, advances the app,
    /// then ticks the settings store, which writes changed preferences to browser storage at once
    /// (a reload or closed tab never runs an exit path). The browser has no window-close path.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let msgs = std::mem::take(&mut *self.messages.borrow_mut());
        for msg in msgs {
            self.app.status(msg);
        }
        if COPY_FAILED.replace(false) {
            self.app.status(wordcraft_ui_egui::i18n::t("Couldn't copy to the clipboard. Try again; after a Cut, undo it first.").to_string());
        }
        self.app.logic(ctx);
        // The app opened what the last frame's drops queued (its `logic` drains the intake), so
        // those bytes leave the drop budget again (#3684).
        let opened = self.pushed_dropped.replace(0.0);
        self.pending_dropped.set((self.pending_dropped.get() - opened).max(0.0));
        if let Some(author) = &self.author {
            author.keep_own_author(&self.settings);
        }
        self.settings.lock().tick(web_time::Instant::now());
    }

    /// Takes the browser's dropped files once per frame, before any pass, and spawns asynchronous
    /// byte reads into the intake (browsers can't read them synchronously); then hands the runtime's
    /// output to the app and gives the coming passes the app's input. A drop needs no dialog, so
    /// it is capped like a paste: at most [`MAX_DROPPED_FILES`] files, none over
    /// [`MAX_DROPPED_BYTES`], and none over [`MAX_PENDING_DROPPED_BYTES`] of reads the app has
    /// not opened yet, so a stray folder landing on the window cannot queue thousands of
    /// concurrent reads (#3684).
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        for f in std::mem::take(&mut raw.dropped_files).into_iter().take(MAX_DROPPED_FILES) {
            let name = f.path().file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "dropped".into());
            // The browser reports the size without reading, so a file over the cap is refused
            // before its bytes are ever allocated (the paste handler's check).
            let size = f.web_file().map(|file| file.size()).unwrap_or_default();
            if size > MAX_DROPPED_BYTES {
                log::warn!("dropped file {name} is larger than 200 MB; not opened");
                continue;
            }
            if self.pending_dropped.get() + size > MAX_PENDING_DROPPED_BYTES {
                log::warn!("dropped file {name} not opened: too many dropped bytes are still opening");
                continue;
            }
            self.pending_dropped.set(self.pending_dropped.get() + size);
            let pending = self.pending_dropped.clone();
            let pushed = self.pushed_dropped.clone();
            let sender = self.sender.clone();
            wasm_bindgen_futures::spawn_local(async move {
                match f.bytes_async().await {
                    Ok(bytes) => {
                        // The read is done; the bytes wait in the intake until the app's next
                        // frame opens them, still counting against the budget.
                        pending.set(pending.get() - size);
                        pushed.set(pushed.get() + size);
                        let file = DroppedFile { path: None, name, bytes: Some(Arc::from(bytes)), handle: None };
                        sender.dropped(vec![file]);
                    }
                    Err(e) => {
                        pending.set(pending.get() - size);
                        log::error!("couldn't read dropped file {name}: {e}");
                    }
                }
            });
        }
        embed::before_input(ctx, |out| self.app.frame_input(out));
    }

    /// Draws the app.
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // No `embed::before_ui`: it fits and routes a native window, and the page's canvas is neither.
        self.app.ui(ui);
    }
}

/// Largest picture pasted from the browser's clipboard (as `insert.picture` allows).
const MAX_PASTED_BYTES: f64 = (200u32 << 20) as f64;
/// Most pictures one paste inserts.
const MAX_PASTED_PICTURES: u32 = 20;
/// Most files one browser drop queues: a drop needs no dialog, so a stray folder landing on the
/// window cannot queue thousands of concurrent reads (#3684).
const MAX_DROPPED_FILES: usize = 200;
/// Largest dropped file read into memory, refused before the read begins (the paste cap).
const MAX_DROPPED_BYTES: f64 = (200u32 << 20) as f64;
/// Bytes of the dropped files whose reads are in flight or that the app has not opened yet, the
/// budget the picked-font queue used (#3684).
const MAX_PENDING_DROPPED_BYTES: f64 = (256u32 << 20) as f64;

/// Pasting a picture (#45): eframe's paste handler only reads text, so a clipboard holding just
/// pictures (a screenshot, a browser's Copy Image) is read here and offered to the clipboard as a
/// late paste; the app inserts it only when the page is the edit target (#1349). A clipboard with
/// text is left to eframe.
fn listen_for_pasted_pictures(late: LateOffers) -> Result<(), String> {
    let document = web_sys::window().and_then(|w| w.document()).ok_or("no document")?;
    let late = Rc::new(late);
    let on_paste = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::ClipboardEvent)>::new(move |e: web_sys::ClipboardEvent| {
        // The target is always eframe's hidden text input while the page has focus; the app decides (#1349).
        let Some(data) = e.clipboard_data() else { return };
        if !data.get_data("text").unwrap_or_default().is_empty() {
            return;
        }
        let Some(files) = data.files() else { return };
        for i in 0..files.length().min(MAX_PASTED_PICTURES) {
            let Some(file) = files.get(i) else { continue };
            if !file.type_().starts_with("image/") {
                continue;
            }
            if file.size() > MAX_PASTED_BYTES {
                log::warn!("pasted picture is larger than 200 MB; not inserted");
                continue;
            }
            let late = late.clone();
            let mime = file.type_();
            wasm_bindgen_futures::spawn_local(async move {
                match wasm_bindgen_futures::JsFuture::from(file.array_buffer()).await {
                    Ok(buf) => {
                        let bytes = js_sys::Uint8Array::new(&buf).to_vec();
                        late.offer(vec![Flavor::new(mime, bytes)]);
                    }
                    Err(e) => log::error!("couldn't read the pasted picture: {e:?}"),
                }
            });
        }
    });
    document.add_event_listener_with_callback("paste", on_paste.as_ref().unchecked_ref()).map_err(|e| format!("{e:?}"))?;
    // The listener lives as long as the page.
    on_paste.forget();
    Ok(())
}

/// `dirty` is the flag the `beforeunload` guard reads ([`guard_unload`]).
fn services(host: &Host, ctx: egui::Context, dirty: Rc<Cell<bool>>, messages: Rc<RefCell<Vec<String>>>, intake: FileIntake) -> Services {
    let font_ctx = ctx;
    let font_messages = messages;
    Services {
        print: Some(Spool::new(host.jobs_shared().clone())),
        intake: Some(intake),
        on_dirty: Some(Box::new(move |d| dirty.set(d))),
        store_font: Some(Box::new(font_store::store)),
        forget_font: Some(Box::new(font_store::forget)),
        load_system_fonts: Some(Box::new(move |preferred| {
            load_system_fonts(font_ctx.clone(), font_messages.clone(), preferred);
        })),
        ..Default::default()
    }
}

/// Most failed local fonts named (index and reason) in the one summary warning.
const MAX_SKIPPED_FONT_EXAMPLES: usize = 3;

/// Local fonts skipped because reading them failed: a count and a few examples, logged once.
#[derive(Default)]
struct SkippedFonts {
    count: usize,
    examples: Vec<String>,
}

impl SkippedFonts {
    fn record(&mut self, index: u32, reason: &str) {
        self.count += 1;
        if self.examples.len() < MAX_SKIPPED_FONT_EXAMPLES {
            self.examples.push(format!("local font {index}: {reason}"));
        }
    }

    fn warn(&self) {
        if self.count > 0 {
            log::warn!("local fonts: skipped {} that failed to load, e.g. {}", self.count, self.examples.join("; "));
        }
    }
}

/// Query the browser's Local Font Access API (`window.queryLocalFonts()`) and install the faces
/// into the global font database, as far as [`crate::font_order::FontBudget`] lets it.
fn load_system_fonts(ctx: egui::Context, messages: Rc<RefCell<Vec<String>>>, preferred: BTreeSet<String>) {
    wasm_bindgen_futures::spawn_local(async move {
        let Some(window) = web_sys::window() else {
            return;
        };
        let query_fn = match js_sys::Reflect::get(&window, &wasm_bindgen::JsValue::from_str("queryLocalFonts")) {
            Ok(val) if val.is_function() => js_sys::Function::from(val),
            _ => {
                messages.borrow_mut().push(wordcraft_ui_egui::i18n::t("Local font access is not supported by your browser.").to_string());
                ctx.request_repaint();
                return;
            }
        };
        let fonts_promise = match query_fn.call0(&window) {
            Ok(p) => js_sys::Promise::from(p),
            Err(_) => {
                log::warn!("queryLocalFonts call failed");
                messages.borrow_mut().push(wordcraft_ui_egui::i18n::t("Local font access was denied.").to_string());
                ctx.request_repaint();
                return;
            }
        };
        let fonts_val = match wasm_bindgen_futures::JsFuture::from(fonts_promise).await {
            Ok(val) => val,
            Err(_) => {
                log::warn!("queryLocalFonts promise rejected");
                messages.borrow_mut().push(wordcraft_ui_egui::i18n::t("Local font access was denied.").to_string());
                ctx.request_repaint();
                return;
            }
        };
        let font_list = js_sys::Array::from(&fonts_val);
        let family_property = wasm_bindgen::JsValue::from_str("family");
        let order = crate::font_order::prioritized_indices(font_list.length(), &preferred, |i| {
            js_sys::Reflect::get(&font_list.get(i), &family_property).ok().and_then(|family| family.as_string())
        });
        let mut budget = crate::font_order::FontBudget::default();
        let mut skipped = SkippedFonts::default();
        // Fonts read but left out by a byte limit or refused by the font database (not duplicates).
        let mut left_out = 0usize;
        // Fonts looked at: a limit can stop the scan before the end of the list.
        let mut examined = 0u32;
        for i in order {
            if budget.is_spent() {
                log::warn!("local fonts: stopped after {} fonts ({} bytes)", budget.fonts, budget.bytes);
                break;
            }
            examined += 1;
            let font_data = font_list.get(i);
            let blob_fn = match js_sys::Reflect::get(&font_data, &wasm_bindgen::JsValue::from_str("blob")) {
                Ok(f) => f,
                Err(_) => {
                    skipped.record(i, "blob accessor failed");
                    continue;
                }
            };
            if !blob_fn.is_function() {
                skipped.record(i, "blob is not a function");
                continue;
            }
            let blob_val = match js_sys::Function::from(blob_fn).call0(&font_data) {
                Ok(v) => v,
                Err(_) => {
                    skipped.record(i, "blob call failed");
                    continue;
                }
            };
            let blob_js = match wasm_bindgen_futures::JsFuture::from(js_sys::Promise::from(blob_val)).await {
                Ok(v) => v,
                Err(_) => {
                    skipped.record(i, "promise rejected");
                    continue;
                }
            };
            let blob = match blob_js.dyn_into::<web_sys::Blob>() {
                Ok(b) => b,
                Err(_) => {
                    skipped.record(i, "cast failed");
                    continue;
                }
            };
            // Skip a face too big on its own or for what is left of the budget, before reading it.
            let size = blob.size().clamp(0.0, usize::MAX as f64) as usize;
            if size > wordcraft_fonts::MAX_FONT_FILE_BYTES || !budget.has_room_for(size) {
                left_out += 1;
                continue;
            }
            let array_buffer = match wasm_bindgen_futures::JsFuture::from(blob.array_buffer()).await {
                Ok(b) => b,
                Err(_) => {
                    skipped.record(i, "read failed");
                    continue;
                }
            };
            let bytes = js_sys::Uint8Array::new(&array_buffer).to_vec();
            if bytes.len() > wordcraft_fonts::MAX_FONT_FILE_BYTES {
                left_out += 1;
                continue;
            }
            let ps_name = js_sys::Reflect::get(&font_data, &wasm_bindgen::JsValue::from_str("postscriptName"))
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_else(|| format!("local-font-{i}"));
            let name = format!("{ps_name}.ttf");
            let result = wordcraft_fonts::FontDb::global().install_font(&name, &bytes);
            budget.record(bytes.len(), &result);
            match result {
                Ok(_) | Err(wordcraft_fonts::UserFontError::AlreadyAvailable(_)) => {}
                Err(e) => {
                    left_out += 1;
                    log::warn!("local font {name} skipped: {e}");
                }
            }
        }
        skipped.warn();
        // "Already available" only when the browser listed fonts and every one was looked at and was a duplicate.
        let msg = match local_font_status::local_font_status(font_list.length(), examined, budget.fonts, skipped.count.saturating_add(left_out)) {
            local_font_status::LocalFontStatus::Loaded(count) => {
                wordcraft_ui_egui::i18n::fmt(wordcraft_ui_egui::i18n::t("Loaded {count} system fonts."), &[("count", &count.to_string())])
            }
            local_font_status::LocalFontStatus::NoneLoaded => {
                wordcraft_ui_egui::i18n::t("No system fonts were loaded; some failed or were skipped.").to_string()
            }
            local_font_status::LocalFontStatus::NoneFound => wordcraft_ui_egui::i18n::t("No system fonts were found.").to_string(),
            local_font_status::LocalFontStatus::AllAvailable => wordcraft_ui_egui::i18n::t("All system fonts are already available.").to_string(),
        };
        messages.borrow_mut().push(msg);
        ctx.request_repaint();
    });
}

/// Closing, reloading or leaving the tab with unsaved changes asks first. Browsers show their own
/// confirmation (a page can only ask for it), so there is no Save button: Cancel, then File › Save.
fn guard_unload(dirty: Rc<Cell<bool>>, files: Arc<BrowserFiles>) -> Result<(), String> {
    let window = web_sys::window().ok_or("no window")?;
    let on_unload = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::BeforeUnloadEvent)>::new(move |e: web_sys::BeforeUnloadEvent| {
        // A save still in the browser's picker hasn't written anything yet.
        if dirty.get() || files.pending_pick().is_some() {
            e.prevent_default();
            // Older browsers ask only when `returnValue` is set.
            e.set_return_value("unsaved changes");
        }
    });
    window.add_event_listener_with_callback("beforeunload", on_unload.as_ref().unchecked_ref()).map_err(|e| format!("{e:?}"))?;
    // The listener lives as long as the page.
    on_unload.forget();
    Ok(())
}

fn local_storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

/// The `localStorage` key of the Normal template (#4237): the `Normal.dotx` bytes, base64.
const NORMAL_KEY: &str = "wordcraft.normal";

/// The Normal template in `localStorage` under [`NORMAL_KEY`], apart from the preferences so a
/// damaged or oversized template never costs them. `localStorage` writes a value whole.
struct NormalStore;

impl wordcraft_engine::normal_template::NormalStore for NormalStore {
    fn load(&self) -> Result<Option<Vec<u8>>, String> {
        let Some(store) = local_storage() else { return Ok(None) };
        let Some(text) = store.get_item(NORMAL_KEY).map_err(|e| format!("{e:?}"))? else { return Ok(None) };
        // Base64 is 4 bytes for every 3.
        if text.len() / 4 * 3 > wordcraft_engine::normal_template::MAX_TEMPLATE_BYTES {
            return Err("the stored Normal template is too large".into());
        }
        // Not base64 is damaged content, not an unreadable store: hand the raw text on so it fails to
        // parse and Set As Default replaces it (ADR 0002).
        Ok(Some(wordcraft_engine::cmd::insert::base64_decode(&text).unwrap_or_else(|| text.into_bytes())))
    }

    fn save(&self, bytes: &[u8]) -> Result<(), String> {
        let store = local_storage().ok_or("browser storage is unavailable")?;
        store.set_item(NORMAL_KEY, &wordcraft_engine::cmd::insert::base64_encode(bytes)).map_err(|e| format!("browser storage refused it: {e:?}"))
    }

    fn reset(&self) -> Result<(), String> {
        let store = local_storage().ok_or("browser storage is unavailable")?;
        store.remove_item(NORMAL_KEY).map_err(|e| format!("{e:?}"))
    }
}
