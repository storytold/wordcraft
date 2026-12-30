//! Office add-ins' task panes on the desktop: each pane's page is a system web view (`wry`:
//! WKWebView on macOS, WebView2 on Windows) laid over the pane WordCraft draws.
//!
//! Before the add-in's own scripts run, the page gets WordCraft's Office.js (`crates/office-js`,
//! built by `cargo xtask office-js` into an `office-js` folder next to the app). The page's
//! `context.sync()` messages arrive through the web view's IPC channel and are answered from
//! the document by [`wordcraft_ui_egui::office_pane::pump`]. Web views can only be created with
//! the window's handle, which the app has in `ui()`: [`Host::flush`] does the creating, moving and
//! answering once a frame.
//!
//! Sample add-in pages also load Microsoft's `office.js` from its CDN. The bootstrap script turns
//! such scripts off before they run (all platforms); on Windows the web view also can't resolve
//! those hosts ([`BLOCKED_HOSTS`]). wry has no safe hook for a page's sub-resource requests on
//! macOS (WKWebView content rule lists need Objective-C calls, which this crate can't make
//! without `unsafe`), so there the bootstrap is the only guard.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use wordcraft_ui_egui::office_pane::{self, OfficeHost};
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::raw_window_handle::HasWindowHandle;
use wry::{Rect, WebView, WebViewBuilder};

/// Hosts that serve Microsoft's `office.js`, which an add-in page must never run in WordCraft:
/// the Windows web view resolves them to nothing.
#[cfg(target_os = "windows")]
const BLOCKED_HOSTS: &[&str] = &["appsforoffice.microsoft.com", "officeapis.public.onecdn.static.microsoft"];

/// WebView2's arguments: wry's defaults (which giving any replaces), and no address for
/// [`BLOCKED_HOSTS`].
#[cfg(target_os = "windows")]
fn browser_args() -> String {
    let rules: Vec<String> = BLOCKED_HOSTS.iter().map(|h| format!("MAP {h} ~NOTFOUND")).collect();
    format!(
        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --autoplay-policy=no-user-gesture-required --host-resolver-rules=\"{}\"",
        rules.join(", ")
    )
}

/// The scripts that make a page an Office add-in host: the bootstrap, the generated
/// `wasm-bindgen` glue and the library itself.
struct Library {
    script: String,
}

impl Library {
    /// Reads the built library from `WORDCRAFT_OFFICE_JS`, `office-js` beside the executable, or
    /// (macOS) the app bundle's `Resources/office-js`.
    fn find() -> Option<Library> {
        let mut dirs: Vec<std::path::PathBuf> = std::env::var_os("WORDCRAFT_OFFICE_JS").map(Into::into).into_iter().collect();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                dirs.push(dir.join("office-js"));
                dirs.push(dir.join("../Resources/office-js"));
            }
            // Cross-target builds can run before a triple directory exists when `xtask office-js`
            // publishes to the canonical `<target>/office-js`; find it from the executable path.
            for ancestor in exe.ancestors().skip(1).take(4) {
                dirs.push(ancestor.join("office-js"));
            }
        }
        // All three or none: without the bootstrap the library would never start.
        let dir = dirs
            .into_iter()
            .find(|d| d.join("office_js.js").is_file() && d.join("office_js_bg.wasm").is_file() && d.join("bootstrap.js").is_file())?;
        let glue = std::fs::read_to_string(dir.join("office_js.js")).ok()?;
        let wasm = std::fs::read(dir.join("office_js_bg.wasm")).ok()?;
        let bootstrap = std::fs::read_to_string(dir.join("bootstrap.js")).ok()?;
        let script =
            format!("{bootstrap}\n{glue}\n;globalThis.__craftOfficeStart && globalThis.__craftOfficeStart(wasm_bindgen, \"{}\");", base64(&wasm));
        Some(Library { script })
    }
}

fn base64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk.first().copied().unwrap_or(0), chunk.get(1).copied().unwrap_or(0), chunk.get(2).copied().unwrap_or(0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for (i, shift) in [18u32, 12, 6, 0].into_iter().enumerate() {
            if i <= chunk.len() {
                out.push(char::from(A.get(((n >> shift) & 63) as usize).copied().unwrap_or(b'A')));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A page: the web view once created, and what it should show.
struct View {
    url: String,
    /// Origins the page may be at ([`office_pane::allowed_origins`]): the add-in's own and its
    /// `<AppDomains>`.
    allowed: Rc<RefCell<Vec<String>>>,
    /// The pane's own page URL, which is the only page whose messages reach the document
    /// ([`office_pane::may_send`]). Shared with the IPC handler.
    page: Rc<RefCell<String>>,
    webview: Option<WebView>,
    rect: egui::Rect,
    /// The interface scale egui drew `rect` with.
    scale: f32,
    visible: bool,
    /// The document window (`ViewportId`) that owns the page: `None` for a function page loaded
    /// hidden (no window of its own). A page is created and shown only in the window it belongs
    /// to; all views are children of the one window the app can hand the host (#8297).
    viewport: Option<egui::ViewportId>,
    /// Scripts waiting for the page (answers, function commands, events).
    scripts: Rc<RefCell<Vec<String>>>,
    closed: Rc<Cell<bool>>,
}

#[derive(Default)]
struct Inner {
    views: HashMap<String, View>,
    inbox: Arc<Mutex<Vec<(String, String)>>>,
    library: Option<Rc<Library>>,
    missing_library_logged: bool,
}

/// The web view host: one handle goes into [`wordcraft_ui_egui::Services::office`], the other
/// stays with the app for [`Host::flush`].
#[derive(Clone, Default)]
pub struct Host(Rc<RefCell<Inner>>);

impl Host {
    pub fn new() -> Host {
        let host = Host::default();
        host.0.borrow_mut().library = Library::find().map(Rc::new);
        host
    }

    /// Creates, moves, shows and hides the web views, and delivers the waiting scripts.
    /// `viewport` is the document window `window` belongs to: a page owned by another window is
    /// not created here and never shows in this one (#8297).
    pub fn flush(&self, viewport: egui::ViewportId, window: &impl HasWindowHandle) {
        let mut inner = self.0.borrow_mut();
        let inbox = inner.inbox.clone();
        let library = inner.library.clone();
        if library.is_none() && !inner.missing_library_logged && !inner.views.is_empty() {
            log::warn!("Office add-ins: no office-js library next to the app (build it with `cargo xtask office-js`)");
            inner.missing_library_logged = true;
        }
        inner.views.retain(|_, v| !v.closed.get());
        for (key, view) in inner.views.iter_mut() {
            let owned = view.viewport.is_none_or(|v| v == viewport);
            let visible = view.visible && owned;
            let scale = view.scale.max(0.01);
            let bounds = Rect {
                position: PhysicalPosition::new((view.rect.min.x * scale).round() as i32, (view.rect.min.y * scale).round() as i32).into(),
                size: PhysicalSize::new((view.rect.width().max(1.0) * scale).round() as u32, (view.rect.height().max(1.0) * scale).round() as u32)
                    .into(),
            };
            if view.webview.is_none() && !owned {
                continue;
            }
            if view.webview.is_none() {
                let k = key.clone();
                let inbox = inbox.clone();
                let nav_allowed = view.allowed.clone();
                let trusted_page = view.page.clone();
                let closed = view.closed.clone();
                let nav_closed = closed.clone();
                let scripts = view.scripts.clone();
                let nav_inbox = inbox.clone();
                let nav_key = key.clone();
                let mut builder = WebViewBuilder::new()
                    .with_url(view.url.clone())
                    .with_bounds(bounds)
                    .with_visible(visible)
                    // Links that open a new window go to the browser, never a second web view.
                    .with_new_window_req_handler(|url, _features| {
                        open_with_system(&url);
                        wry::NewWindowResponse::Deny
                    })
                    // As in Office: the pane stays on the add-in's origin and its `<AppDomains>`
                    // (the page there gets the document); any other link opens in the browser.
                    .with_navigation_handler(move |url| {
                        if nav_closed.get() {
                            return true;
                        }
                        if url == "about:blank" || office_pane::origin_allowed(&url, &nav_allowed.borrow()) {
                            // Only a real navigation invalidates the old page's queued replies
                            // and ready state.
                            scripts.borrow_mut().clear();
                            if let Ok(mut q) = nav_inbox.lock() {
                                q.retain(|(k, _)| k != &nav_key);
                                q.push((nav_key.clone(), "{\"event\":\"navigated\"}".to_string()));
                            }
                            return true;
                        }
                        open_with_system(&url);
                        false
                    })
                    .with_ipc_handler(move |req: wry::http::Request<String>| {
                        if closed.get() {
                            return;
                        }
                        // Only the add-in's own page may talk to the document: an `<AppDomain>` the
                        // page navigated to (an identity flow, say) is not the add-in.
                        if req.body().len() > office_pane::MAX_MESSAGE_BYTES {
                            log::debug!("Office add-in pane {k}: a {} byte message is too large; dropped", req.body().len());
                            return;
                        }
                        if !office_pane::may_send(&req.uri().to_string(), &trusted_page.borrow()) {
                            log::debug!("Office add-in pane {k}: a message from {} is not from the add-in's page; dropped", req.uri());
                            return;
                        }
                        let mut q = match inbox.lock() {
                            Ok(g) => g,
                            Err(p) => p.into_inner(),
                        };
                        let body = req.into_body();
                        let queued: usize = q.iter().map(|(_, m)| m.len()).sum();
                        if q.len() < 10_000 && queued.saturating_add(body.len()) <= 32 << 20 {
                            q.push((k.clone(), body));
                        }
                    });
                if let Some(lib) = &library {
                    builder = builder.with_initialization_script(lib.script.clone());
                }
                #[cfg(target_os = "windows")]
                {
                    use wry::WebViewBuilderExtWindows;
                    builder = builder.with_additional_browser_args(browser_args());
                }
                match builder.build_as_child(window) {
                    Ok(w) => view.webview = Some(w),
                    Err(e) => {
                        log::warn!("Office add-in pane {key}: {e}");
                        view.closed.set(true);
                        continue;
                    }
                }
            }
            if let Some(w) = &view.webview {
                let _ = w.set_bounds(bounds);
                let _ = w.set_visible(visible);
                for script in view.scripts.borrow_mut().drain(..) {
                    if let Err(e) = w.evaluate_script(&script) {
                        log::warn!("Office add-in pane {key}: {e}");
                    }
                }
            }
        }
    }
}

/// Opens a web link in the system browser (links an add-in's page opens in a new window).
fn open_with_system(url: &str) {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let r = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn();
    if let Err(e) = r {
        log::warn!("opening {url}: {e}");
    }
}

/// `f(<json as a JS string>)`: a JSON string literal is a JavaScript string literal.
fn call(function: &str, arg: &str) -> String {
    let quoted = serde_json::to_string(arg).unwrap_or_else(|_| "\"\"".into());
    format!("globalThis.{function} && globalThis.{function}({quoted});")
}

impl OfficeHost for Host {
    fn show(&mut self, viewport: egui::ViewportId, key: &str, url: &str, allowed: &[String], rect: egui::Rect, pixels_per_point: f32) {
        let mut inner = self.0.borrow_mut();
        if inner.views.get(key).is_some_and(|v| v.closed.get()) {
            inner.views.remove(key);
        }
        let view = inner.views.entry(key.to_string()).or_insert_with(|| View {
            url: url.to_string(),
            allowed: Rc::new(RefCell::new(allowed.to_vec())),
            page: Rc::new(RefCell::new(url.to_string())),
            webview: None,
            rect,
            scale: pixels_per_point.max(0.01),
            visible: true,
            viewport: Some(viewport),
            scripts: Rc::new(RefCell::new(Vec::new())),
            closed: Rc::new(Cell::new(false)),
        });
        *view.allowed.borrow_mut() = allowed.to_vec();
        *view.page.borrow_mut() = url.to_string();
        if view.url != url
            && let Some(w) = &view.webview
        {
            let _ = w.load_url(url);
        }
        view.url = url.to_string();
        view.rect = rect;
        view.scale = pixels_per_point.max(0.01);
        view.visible = true;
        view.viewport = Some(viewport);
    }
    fn hide(&mut self, key: &str) {
        if let Some(v) = self.0.borrow_mut().views.get_mut(key) {
            v.visible = false;
        }
    }
    fn close(&mut self, key: &str) {
        let inbox = self.0.borrow().inbox.clone();
        if let Some(v) = self.0.borrow_mut().views.get_mut(key) {
            v.closed.set(true);
            v.visible = false;
        }
        if let Ok(mut q) = inbox.lock() {
            q.retain(|(k, _)| k != key);
        }
    }
    fn load_hidden(&mut self, key: &str, url: &str, allowed: &[String]) {
        let mut inner = self.0.borrow_mut();
        if inner.views.get(key).is_some_and(|v| v.closed.get()) {
            inner.views.remove(key);
        }
        inner.views.entry(key.to_string()).or_insert_with(|| View {
            url: url.to_string(),
            allowed: Rc::new(RefCell::new(allowed.to_vec())),
            page: Rc::new(RefCell::new(url.to_string())),
            webview: None,
            rect: egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1.0, 1.0)),
            scale: 1.0,
            visible: false,
            viewport: None,
            scripts: Rc::new(RefCell::new(Vec::new())),
            closed: Rc::new(Cell::new(false)),
        });
    }
    fn call(&mut self, key: &str, entry: &str, json: &str) {
        if let Some(v) = self.0.borrow_mut().views.get_mut(key) {
            v.scripts.borrow_mut().push(call(entry, json));
        }
    }
    fn take_messages(&mut self) -> Vec<(String, String)> {
        let inbox = self.0.borrow().inbox.clone();
        let mut q = match inbox.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        std::mem::take(&mut *q)
    }
    fn requeue(&mut self, messages: Vec<(String, String)>) {
        if messages.is_empty() {
            return;
        }
        let inbox = self.0.borrow().inbox.clone();
        let mut q = match inbox.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let mut rest = std::mem::take(&mut *q);
        q.extend(messages);
        q.append(&mut rest);
    }
    fn reply(&mut self, key: &str, json: &str) {
        if let Some(v) = self.0.borrow_mut().views.get_mut(key) {
            v.scripts.borrow_mut().push(call("__craftOfficeReply", json));
        }
    }
}

thread_local! {
    // The app's handle on the host whose other handle is in `Services::office` (web views are
    // made on the UI thread).
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
}

/// The host for `Services::office`; the app keeps a handle for [`flush`].
pub fn service() -> Box<dyn OfficeHost> {
    let host = Host::new();
    HOST.with(|h| *h.borrow_mut() = Some(host.clone()));
    Box::new(host)
}

/// Once a frame, after the UI: the web views follow the panes.
pub fn flush(viewport: egui::ViewportId, window: &impl HasWindowHandle) {
    HOST.with(|h| {
        if let Some(host) = h.borrow().as_ref() {
            host.flush(viewport, window);
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_matches_the_standard_alphabet() {
        assert_eq!(super::base64(b""), "");
        assert_eq!(super::base64(b"f"), "Zg==");
        assert_eq!(super::base64(b"fo"), "Zm8=");
        assert_eq!(super::base64(b"foo"), "Zm9v");
        assert_eq!(super::base64(&[0, 255, 128, 7]), "AP+ABw==");
        assert_eq!(super::call("f", "a\"b"), "globalThis.f && globalThis.f(\"a\\\"b\");");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn office_js_hosts_resolve_to_nothing_on_windows() {
        let args = super::browser_args();
        assert!(args.starts_with("--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection"));
        assert!(args.contains("MAP officeapis.public.onecdn.static.microsoft ~NOTFOUND"), "{args}");
    }
}
