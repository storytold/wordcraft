//! Office add-ins' task panes: the right-hand panel an Office add-in's page shows in, and the
//! messages between that page and the document.
//!
//! The page itself is a web view the host draws over the panel ([`OfficeHost`], the desktop
//! app's `wry` web view; none in tests or where there's no web view). The page runs WordCraft's
//! Office.js (`crates/office-js`), which sends each `context.sync()` as
//! `{"id": n, "actions": [...]}`; [`pump`] runs it with `office.sync` and answers
//! `{"id": n, "results"|"error": …}`. Native web views are drawn above the window's content, so
//! the page is hidden while the File tab or a dialog is open.
//!
//! The library also sends events: `{"event": "ready"}` once it has started in a page (function
//! commands wait for it), and `{"event": "functionDone", "call": n, "error"?}` when a function
//! command's function calls `event.completed()` (or fails). The host calls into the page with
//! `__craftOfficeRunFunction({"call", "name", "control"})` and `__craftOfficeEvent({"type"})`
//! (`documentSelectionChanged`).

use egui::Ui;
use serde_json::{Value as Json, json};

use crate::WordApp;
use crate::theme::Tokens;

/// Shows add-in pages: implemented by the desktop app with its web view.
pub trait OfficeHost {
    /// Shows the page for `key` (loading `url` the first time) over `rect`, in points, in the
    /// document window drawing `viewport`: the window that owns the pane. `allowed`: the origins
    /// the page may navigate to and send messages from ([`allowed_origins`]); a link anywhere
    /// else opens in the browser.
    fn show(&mut self, viewport: egui::ViewportId, key: &str, url: &str, allowed: &[String], rect: egui::Rect, pixels_per_point: f32);
    /// Hides the page (it keeps its state).
    fn hide(&mut self, key: &str);
    /// Closes the page.
    fn close(&mut self, key: &str);
    /// Loads `url` for `key` without showing it (a function file's page, for `ExecuteFunction`
    /// commands); nothing if that page is already there.
    fn load_hidden(&mut self, key: &str, url: &str, allowed: &[String]);
    /// The messages pages sent since the last call: (key, JSON).
    fn take_messages(&mut self) -> Vec<(String, String)>;
    /// Puts messages for another document back for that document's next pump.
    fn requeue(&mut self, _messages: Vec<(String, String)>) {}
    /// Answers the page for `key` (`__craftOfficeReply(json)`).
    fn reply(&mut self, key: &str, json: &str);
    /// Calls the library's `globalThis.<entry>(json)` in the page for `key`
    /// (`__craftOfficeRunFunction`, `__craftOfficeEvent`).
    fn call(&mut self, key: &str, entry: &str, json: &str);
}

/// How long a function command may run before WordCraft stops waiting for its
/// `event.completed()`, says so and closes its page (the next command loads it afresh), in
/// seconds.
pub const FUNCTION_TIMEOUT: f64 = 5.0 * 60.0;

/// A function command waiting for its page, or for its `event.completed()`.
#[derive(Clone, Debug, PartialEq)]
pub struct FunctionCall {
    pub id: u64,
    /// The function page.
    pub key: String,
    pub plugin: String,
    pub function: String,
    /// The manifest's control id (`event.source.id`).
    pub control: String,
    /// When it was asked for (`egui` time, seconds; set by the first [`pump`] after), and
    /// whether it was handed to the page.
    pub asked: Option<f64>,
    pub sent: bool,
}

/// Most function commands waiting at once (more are refused).
const MAX_CALLS: usize = 100;

/// An open task pane.
#[derive(Clone, Debug, PartialEq)]
pub struct OfficePane {
    /// The add-in (plugin id).
    pub plugin: String,
    pub title: String,
    pub url: String,
    /// Identifies the page to the host: the add-in, and its pane id or page.
    pub key: String,
    /// The document the page was opened for: its messages run against that one (#8297).
    pub document: u64,
}

/// The add-ins' panes and function pages.
#[derive(Default)]
pub struct Panes {
    pub open: Vec<OfficePane>,
    /// Which of `open` shows.
    pub current: usize,
    /// Pages running a function command (no pane): key → add-in.
    pub function_pages: Vec<(String, String)>,
    /// The document each hidden function page was opened for (#8297).
    pub function_documents: std::collections::HashMap<String, u64>,
    /// Function commands not finished yet.
    pub calls: Vec<FunctionCall>,
    next_call: u64,
    /// Pages whose library has started (`{"event": "ready"}`).
    pub ready: std::collections::BTreeSet<String>,
    /// The selection last told to the pages.
    /// The last selection each document reported, so windows do not overwrite each other.
    selection: std::collections::HashMap<u64, wordcraft_engine::Selection>,
    /// The page shown last frame in each native window, to hide it when it stops showing there.
    shown: std::collections::HashMap<egui::ViewportId, String>,
}

/// The origin of a web address, `scheme://host[:port]` in lower case (no user, path, query or
/// fragment; the scheme's default port dropped). `None` when it isn't an `http(s)` address.
pub fn origin(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "https" | "http") || parsed.host_str().is_none() {
        return None;
    }
    // The URL parser normalises scheme, IDNA/percent-encoded hosts, IPv6 brackets and default ports.
    Some(parsed.origin().ascii_serialization())
}

/// The origins an add-in's page may be at, as Office allows them: the page's own and the
/// manifest's `<AppDomains>` (a domain without a scheme is `https`; `https://*.example.com`
/// takes every subdomain). Only `https`: a page served in the clear never gets the document.
pub fn allowed_origins(plugin: &str, url: &str) -> Vec<String> {
    let domains = wordcraft_plugin::get(plugin).and_then(|p| p.manifest.office.as_ref().map(|o| o.app_domains.clone())).unwrap_or_default();
    allowed_from(&domains, url)
}

fn allowed_from(domains: &[String], url: &str) -> Vec<String> {
    let mut allowed: Vec<String> = origin(url).into_iter().filter(|o| o.starts_with("https://")).collect();
    for d in domains {
        let d = d.trim();
        let full = if d.contains("://") { d.to_string() } else { format!("https://{d}") };
        if let Some(o) = origin(&full)
            && o.starts_with("https://")
            && !allowed.contains(&o)
        {
            allowed.push(o);
        }
    }
    allowed
}

/// Whether a page at `url` is at one of the `allowed` origins ([`allowed_origins`]).
pub fn origin_allowed(url: &str, allowed: &[String]) -> bool {
    let Some(o) = origin(url) else { return false };
    allowed.iter().any(|a| {
        if *a == o {
            return true;
        }
        // `https://*.example.com`: a subdomain of example.com, same scheme.
        a.split_once("://*.").is_some_and(|(scheme, base)| {
            o.split_once("://").is_some_and(|(s, host)| s == scheme && host.strip_suffix(base).is_some_and(|sub| sub.ends_with('.') && sub.len() > 1))
        })
    })
}

/// Most a page's message may be: ten thousand actions are far smaller than this.
pub const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;

/// Whether a page at `url` may send document messages for a pane whose page is `pane_url`: only
/// the pane's own origin, and only over `https`. `<AppDomain>`s are places the page may *navigate*
/// to (an identity flow, say); the document belongs to the add-in's own page, as in Office.
pub fn may_send(url: &str, pane_url: &str) -> bool {
    let Some(sent) = origin(url) else { return false };
    sent.starts_with("https://") && origin(pane_url).is_some_and(|own| own == sent)
}

fn key(plugin: &str, pane: Option<&str>, url: &str, document: u64) -> String {
    match pane {
        Some(id) => format!("{plugin}#{document}#id:{id}"),
        None => format!("{plugin}#{document}#url:{url}"),
    }
}

/// A hidden function page's key: a kind no `TaskpaneId` can produce (NUL is not valid in an XML
/// attribute), so it cannot collide with a task pane named `functions`.
fn function_key(plugin: &str, url: &str, document: u64) -> String {
    format!("{plugin}#\u{0}function:{document}:{url}")
}

/// Opens (or brings forward) an add-in's task pane.
pub fn open(app: &mut WordApp, plugin: &str, title: &str, url: &str, pane: Option<&str>) {
    let k = key(plugin, pane, url, app.session.document_id());
    match app.office.open.iter().position(|p| p.key == k) {
        Some(i) => {
            let document = app.session.document_id();
            if let Some(p) = app.office.open.get_mut(i) {
                p.url = url.to_string();
                p.title = title.into();
                // The same pane opened again after a document switch belongs to the new document
                // (its messages are dropped otherwise).
                p.document = document;
            }
            app.office.current = i;
        }
        None => {
            app.office.open.push(OfficePane {
                plugin: plugin.into(),
                title: title.into(),
                url: url.into(),
                key: k,
                document: app.session.document_id(),
            });
            app.office.current = app.office.open.len() - 1;
        }
    }
}

/// Runs an add-in's function command in a page with no pane: loads its function file (hidden)
/// and, once the library there is ready, calls the function with `event.source.id` = `control`.
pub fn run_function(app: &mut WordApp, plugin: &str, url: &str, function: &str, control: &str) {
    // A function page is not a task pane: a manifest may name a pane "functions", so the key
    // uses a NUL-prefixed kind no pane id can produce (XML attribute values cannot hold NUL).
    let k = function_key(plugin, url, app.session.document_id());
    let Some(host) = app.services.office.as_mut() else {
        app.status(crate::tl!("Office add-ins need the WordCraft desktop app on macOS or Windows."));
        return;
    };
    if app.office.calls.len() >= MAX_CALLS {
        app.status(crate::tl!("Too many Office add-in function calls are already pending; this command was refused."));
        return;
    }
    host.load_hidden(&k, url, &allowed_origins(plugin, url));
    if !app.office.function_pages.iter().any(|(fk, _)| *fk == k) {
        app.office.function_pages.push((k.clone(), plugin.to_string()));
        app.office.function_documents.insert(k.clone(), app.session.document_id());
    }
    app.office.next_call = app.office.next_call.wrapping_add(1);
    let id = app.office.next_call;
    app.office.calls.push(FunctionCall {
        id,
        key: k,
        plugin: plugin.into(),
        function: function.into(),
        control: control.into(),
        asked: None,
        sent: false,
    });
    send_calls(app);
}

/// Hands waiting function calls to the pages that are ready.
fn send_calls(app: &mut WordApp) {
    let Some(host) = app.services.office.as_mut() else { return };
    for c in app.office.calls.iter_mut().filter(|c| !c.sent && app.office.ready.contains(&c.key)) {
        let call = json!({"call": c.id, "name": c.function, "control": c.control}).to_string();
        host.call(&c.key, "__craftOfficeRunFunction", &call);
        c.sent = true;
    }
}

/// Closes the pane at `i`.
fn close(app: &mut WordApp, i: usize) {
    if i >= app.office.open.len() {
        return;
    }
    let pane = app.office.open.remove(i);
    app.office.ready.remove(&pane.key);
    if let Some(host) = app.services.office.as_mut() {
        host.close(&pane.key);
    }
    app.office.shown.retain(|_, k| k != &pane.key);
    // The same pane stays current when one before it closes.
    if i < app.office.current {
        app.office.current -= 1;
    }
    app.office.current = app.office.current.min(app.office.open.len().saturating_sub(1));
}

/// Answers the pages' messages (each `context.sync()` is one `office.sync`), takes their events,
/// tells them of selection changes, and gives up on function commands that never finished.
/// `now` is `egui`'s time, in seconds.
pub fn pump(app: &mut WordApp, now: f64) {
    let Some(host) = app.services.office.as_mut() else { return };
    let messages = host.take_messages();
    let mut deferred = Vec::new();
    for (k, text) in messages {
        // The page is one document's: after a window switch its messages must not run against
        // whichever document is active now (#8297).
        let active = app.session.document_id();
        if app.office.open.iter().any(|p| p.key == k && p.document != active) || app.office.function_documents.get(&k).is_some_and(|d| *d != active) {
            deferred.push((k, text));
            continue;
        }
        let msg: Json = serde_json::from_str(&text).unwrap_or(Json::Null);
        if event(app, &k, &msg) {
            continue;
        }
        let plugin = app
            .office
            .open
            .iter()
            .find(|p| p.key == k)
            .map(|p| p.plugin.clone())
            .or_else(|| app.office.function_pages.iter().find(|(fk, _)| *fk == k).map(|(_, p)| p.clone()));
        let answer = answer(app, plugin.as_deref(), &text);
        if let Some(host) = app.services.office.as_mut() {
            host.reply(&k, &answer.to_string());
        }
    }
    if let Some(host) = app.services.office.as_mut() {
        host.requeue(deferred);
    }
    expire_calls(app, now);
    selection_events(app);
    // A closed document's hidden function pages are not reused: release their web views.
    let open: std::collections::HashSet<u64> = app.session.documents().iter().map(|d| d.id).collect();
    let stale: Vec<String> = app
        .office
        .function_documents
        .iter()
        .filter(|(k, d)| {
            !open.contains(d)
                || !app
                    .office
                    .function_pages
                    .iter()
                    .find(|(fk, _)| fk == *k)
                    .is_some_and(|(_, p)| wordcraft_plugin::get(p).is_some_and(|q| q.active()))
        })
        .map(|(k, _)| k.clone())
        .collect();
    for k in stale {
        if let Some(host) = app.services.office.as_mut() {
            host.close(&k);
        }
        app.office.function_documents.remove(&k);
        app.office.function_pages.retain(|(fk, _)| *fk != k);
        app.office.calls.retain(|c| c.key != k);
        app.office.ready.remove(&k);
    }
    // A visible task pane whose document is gone cannot answer: close it too.
    let stale_panes: Vec<usize> = app.office.open.iter().enumerate().filter(|(_, p)| !open.contains(&p.document)).map(|(i, _)| i).collect();
    for i in stale_panes.into_iter().rev() {
        let p = app.office.open.remove(i);
        if let Some(host) = app.services.office.as_mut() {
            host.close(&p.key);
        }
        app.office.shown.retain(|_, k| k != &p.key);
        if app.office.current > i {
            app.office.current -= 1;
        } else if app.office.current == i {
            app.office.current = 0;
        }
    }
}

/// An event from a page's library (not a `context.sync()`): true if `msg` was one.
fn event(app: &mut WordApp, key: &str, msg: &Json) -> bool {
    let Some(kind) = msg.get("event").and_then(Json::as_str) else { return false };
    match kind {
        "ready" => {
            app.office.ready.insert(key.to_string());
            send_calls(app);
        }
        "navigated" => {
            app.office.ready.remove(key);
        }
        "functionDone" => {
            let id = msg.get("call").and_then(Json::as_u64);
            if let Some(i) = app.office.calls.iter().position(|c| Some(c.id) == id && c.key == key) {
                let c = app.office.calls.remove(i);
                if let Some(e) = msg.get("error").and_then(Json::as_str) {
                    let name = wordcraft_plugin::get(&c.plugin).map(|p| p.manifest.name.clone()).unwrap_or(c.plugin);
                    let e: String = e.chars().take(300).collect();
                    app.status(crate::i18n::fmt(
                        crate::tl!("The add-in {name} reported an error: {error}"),
                        &[("name", name.as_str()), ("error", e.as_str())],
                    ));
                }
            }
        }
        _ => {}
    }
    true
}

/// Stops waiting for function commands asked for more than [`FUNCTION_TIMEOUT`] before `now`,
/// says which add-in didn't finish, and closes its page (the next command loads it afresh).
pub fn expire_calls(app: &mut WordApp, now: f64) {
    for c in app.office.calls.iter_mut() {
        c.asked.get_or_insert(now);
    }
    let (late, keep): (Vec<FunctionCall>, Vec<FunctionCall>) =
        app.office.calls.drain(..).partition(|c| c.asked.is_some_and(|t| now - t > FUNCTION_TIMEOUT));
    app.office.calls = keep;
    let Some(c) = late.first() else { return };
    for c in &late {
        app.office.calls.retain(|x| x.key != c.key);
        app.office.function_pages.retain(|(k, _)| *k != c.key);
        app.office.function_documents.remove(&c.key);
        app.office.ready.remove(&c.key);
        if let Some(host) = app.services.office.as_mut() {
            host.close(&c.key);
        }
    }
    let name = wordcraft_plugin::get(&c.plugin).map(|p| p.manifest.name.clone()).unwrap_or_else(|| c.plugin.clone());
    app.status(crate::i18n::fmt(crate::tl!("The add-in {name} didn't finish its command."), &[("name", name.as_str())]));
}

/// Tells the ready pages that the selection changed (`Office.EventType.DocumentSelectionChanged`).
fn selection_events(app: &mut WordApp) {
    let doc = app.session.document_id();
    let now = app.session.sel.clone();
    if app.office.selection.get(&doc) == Some(&now) {
        return;
    }
    let first = app.office.selection.insert(doc, now).is_none();
    if first || app.office.ready.is_empty() {
        return;
    }
    let Some(host) = app.services.office.as_mut() else { return };
    let ev = json!({"type": "documentSelectionChanged"}).to_string();
    for k in &app.office.ready {
        let owner = app.office.open.iter().find(|p| &p.key == k).map(|p| p.document).or_else(|| app.office.function_documents.get(k).copied());
        if owner == Some(doc) {
            host.call(k, "__craftOfficeEvent", &ev);
        }
    }
}

/// The answer to one message from an add-in's page.
pub fn answer(app: &mut WordApp, plugin: Option<&str>, text: &str) -> Json {
    let msg: Json = serde_json::from_str(text).unwrap_or(Json::Null);
    let id = msg.get("id").cloned().unwrap_or(Json::Null);
    let Some(plugin) = plugin else {
        return json!({"id": id, "error": {"code": "GeneralException", "message": "this page's add-in is closed"}});
    };
    let actions = msg.get("actions").cloned().unwrap_or(Json::Array(Vec::new()));
    // A failed sync's error is the command's message: {code, message, action}.
    app.session.set_office_caller(Some(plugin));
    let out = match app.session.run("office.sync", &json!({"addin": plugin, "actions": actions})) {
        Ok(out) => out,
        Err(e) => {
            let text = e.to_string();
            let error = text.find('{').and_then(|i| serde_json::from_str::<Json>(text.get(i..).unwrap_or("")).ok());
            json!({"error": error.unwrap_or_else(|| json!({"code": "GeneralException", "message": text}))})
        }
    };
    let mut reply = json!({"id": id});
    if let (Some(r), Json::Object(o)) = (reply.as_object_mut(), out) {
        r.extend(o);
    }
    reply
}

/// The task pane: the add-in's title (a tab per open pane) and its page. Called before the slide
/// area is laid out, so the pane takes the right of the window.
pub fn prune(app: &mut WordApp) {
    // Add-ins that were unloaded or turned off take their panes with them.
    let gone: Vec<usize> =
        app.office.open.iter().enumerate().filter(|(_, p)| !wordcraft_plugin::get(&p.plugin).is_some_and(|q| q.active())).map(|(i, _)| i).collect();
    for i in gone.into_iter().rev() {
        close(app, i);
    }
}

pub fn show(app: &mut WordApp, ui: &mut Ui) {
    prune(app);
    let viewport = ui.ctx().viewport_id();
    // The selected pane follows the active document when windows switch.
    let doc = app.session.document_id();
    if app.office.open.get(app.office.current).is_none_or(|p| p.document != doc)
        && let Some(i) = app.office.open.iter().rposition(|p| p.document == doc)
    {
        app.office.current = i;
    }
    // Backstage, the app's own dialogs and the framework's modals alike: the native page must not
    // show through any of them (#8297).
    let covered = app.ui.backstage || app.modal_open();
    let Some(pane) = app.office.open.get(app.office.current).cloned() else {
        hide_shown(app, viewport);
        return;
    };
    if pane.document != app.session.document_id() {
        hide_shown(app, viewport);
        return;
    }
    let t = Tokens::get(ui.ctx());
    let max = (ui.available_width() / 2.0).max(320.0);
    let mut page_rect = None;
    egui::Panel::right("office_pane").default_size(340.0).max_size(max).resizable(true).frame(egui::Frame::NONE.fill(t.panel).inner_margin(8)).show(
        ui,
        |ui| {
            ui.horizontal(|ui| {
                let doc = app.session.document_id();
                let mine = app.office.open.iter().filter(|p| p.document == doc).count();
                if mine > 1 {
                    let titles: Vec<(usize, String)> =
                        app.office.open.iter().enumerate().filter(|(_, p)| p.document == doc).map(|(i, p)| (i, p.title.clone())).collect();
                    for (i, title) in titles {
                        if ui.selectable_label(i == app.office.current, title).clicked() {
                            app.office.current = i;
                        }
                    }
                } else {
                    ui.label(egui::RichText::new(&pane.title).strong());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let closing = crate::widgets::icon_button(ui, "close", crate::tl!("Close"));
                    closing.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, crate::tl!("Close")));
                    if closing.clicked() {
                        let i = app.office.current;
                        close(app, i);
                    }
                });
            });
            ui.separator();
            if app.services.office.is_some() {
                let (rect, _) = ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
                page_rect = Some(rect);
            } else {
                ui.label(crate::tl!("Office add-ins need the WordCraft desktop app on macOS or Windows."));
                ui.add_space(4.0);
                ui.label(egui::RichText::new(&pane.url).weak());
            }
        },
    );
    // The pane may have been closed above.
    let Some(pane) = app.office.open.get(app.office.current).cloned() else {
        hide_shown(app, viewport);
        return;
    };
    if pane.document != app.session.document_id() {
        hide_shown(app, viewport);
        return;
    }
    let ppp = ui.ctx().pixels_per_point();
    match (page_rect, covered) {
        (Some(rect), false) => {
            if app.office.shown.get(&viewport).map(String::as_str) != Some(pane.key.as_str()) {
                hide_shown(app, viewport);
            }
            if let Some(host) = app.services.office.as_mut() {
                host.show(viewport, &pane.key, &pane.url, &allowed_origins(&pane.plugin, &pane.url), rect, ppp);
            }
            app.office.shown.insert(viewport, pane.key);
        }
        _ => hide_shown(app, viewport),
    }
}

/// Hides the page while something covers the window (the File tab, a slide show).
pub fn covered(app: &mut WordApp, viewport: egui::ViewportId) {
    hide_shown(app, viewport);
}

fn hide_shown(app: &mut WordApp, viewport: egui::ViewportId) {
    if let Some(k) = app.office.shown.remove(&viewport)
        && let Some(host) = app.services.office.as_mut()
    {
        host.hide(&k);
    }
}

#[cfg(test)]
mod tests {
    use super::{function_key, key, may_send, origin, origin_allowed};

    #[test]
    fn explicit_pane_ids_and_fallback_urls_do_not_collide() {
        assert_ne!(key("acme", Some("https://a.example/"), "https://b.example/", 1), key("acme", None, "https://a.example/", 1));
    }

    /// Hiding a window's page leaves the page another window shows alone: `shown` is kept per
    /// window (`ViewportId`), and the host is told which window owns each page (#8297).
    #[test]
    fn hiding_one_windows_page_keeps_another_windows_page() {
        struct Recorder(std::sync::Arc<std::sync::Mutex<Vec<String>>>);
        impl super::OfficeHost for Recorder {
            fn show(&mut self, _viewport: egui::ViewportId, _key: &str, _url: &str, _allowed: &[String], _rect: egui::Rect, _ppp: f32) {}
            fn hide(&mut self, key: &str) {
                self.0.lock().unwrap().push(key.into());
            }
            fn close(&mut self, _key: &str) {}
            fn load_hidden(&mut self, _key: &str, _url: &str, _allowed: &[String]) {}
            fn take_messages(&mut self) -> Vec<(String, String)> {
                Vec::new()
            }
            fn reply(&mut self, _key: &str, _json: &str) {}
            fn call(&mut self, _key: &str, _entry: &str, _json: &str) {}
        }
        let hidden = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut app = crate::WordApp::new(
            wordcraft_engine::Session::new(wordcraft_doc::Document::new()),
            crate::Services { office: Some(Box::new(Recorder(hidden.clone()))), ..Default::default() },
        );
        let (w1, w2) = (egui::ViewportId::from_hash_of("w1"), egui::ViewportId::from_hash_of("w2"));
        app.office.shown.insert(w1, "page-1".into());
        app.office.shown.insert(w2, "page-2".into());
        super::hide_shown(&mut app, w1);
        assert_eq!(*hidden.lock().unwrap(), ["page-1"]);
        assert_eq!(app.office.shown.get(&w2).map(String::as_str), Some("page-2"), "the other window's page stays shown");
    }

    #[test]
    fn function_pages_cannot_collide_with_a_task_pane() {
        assert_ne!(
            function_key("acme", "https://acme.example/functions.html", 1),
            key("acme", Some("functions"), "https://acme.example/functions.html", 1)
        );
    }

    #[test]
    fn origins_are_scheme_host_and_port() {
        assert_eq!(origin("https://Add-In.example/pane.html?x=1#y").as_deref(), Some("https://add-in.example"));
        assert_eq!(origin("https://a.example:443/").as_deref(), Some("https://a.example"));
        assert_eq!(origin("https://a.example:8443").as_deref(), Some("https://a.example:8443"));
        assert_eq!(origin("https://user:pw@a.example/x").as_deref(), Some("https://a.example"));
        assert_eq!(origin("https://[::1]:443/pane").as_deref(), Some("https://[::1]"));
        assert_eq!(origin("https://[::1]/pane").as_deref(), Some("https://[::1]"));
        assert_eq!(origin("https://bücher.example/pane").as_deref(), Some("https://xn--bcher-kva.example"));
        assert_eq!(origin("https://%62%C3%BCcher.example/pane").as_deref(), Some("https://xn--bcher-kva.example"));
        assert_eq!(origin("file:///etc/passwd"), None);
        assert_eq!(origin("javascript:alert(1)"), None);
        assert_eq!(origin("https:///x").as_deref(), Some("https://x"), "WHATWG normalisation skips extra slashes");
        assert_eq!(origin("https://"), None);
    }

    #[test]
    fn a_page_may_be_only_at_its_own_origin_or_an_app_domain() {
        let allowed = vec!["https://add-in.example".to_string(), "https://*.login.example".to_string()];
        assert!(origin_allowed("https://add-in.example/other.html", &allowed));
        assert!(origin_allowed("https://id.login.example/auth", &allowed));
        assert!(!origin_allowed("https://login.example/auth", &allowed));
        assert!(!origin_allowed("https://evil.example/", &allowed));
        assert!(!origin_allowed("https://add-in.example.evil.example/", &allowed));
        assert!(!origin_allowed("http://add-in.example/", &allowed));
        assert!(!origin_allowed("about:blank", &allowed));
    }

    #[test]
    fn only_the_panes_own_origin_talks_to_the_document() {
        let pane = "https://add-in.example/pane.html";
        assert!(may_send("https://add-in.example/pane.html#top", pane));
        assert!(may_send("https://add-in.example/other/page.html", pane), "the same origin's pages do");
        assert!(!may_send("https://login.example/auth", pane), "an AppDomain may be navigated to, not trusted with the document");
        assert!(!may_send("https://sub.add-in.example/", pane));
        assert!(!may_send("https://add-in.example.evil.example/", pane));
        assert!(!may_send("http://add-in.example/pane.html", pane), "never in the clear");
        assert!(!may_send("about:blank", pane));
        assert!(!may_send("https://add-in.example/pane.html", "https://other.example/pane.html"));
    }

    #[test]
    fn only_https_app_domains_are_allowed() {
        let m = r#"<?xml version="1.0" encoding="UTF-8"?>
<OfficeApp xmlns="http://schemas.microsoft.com/office/appforoffice/1.1" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="TaskPaneApp">
  <Id>0d5c7a1e-0000-4bcd-9eaf-0000000000cc</Id><Version>1.0.0.0</Version><ProviderName>Tests</ProviderName><DefaultLocale>en-US</DefaultLocale>
  <DisplayName DefaultValue="Domains Test"/><Description DefaultValue="Tests"/>
  <Hosts><Host Name="Document"/></Hosts>
  <DefaultSettings><SourceLocation DefaultValue="https://pane.example/pane.html"/></DefaultSettings>
  <AppDomains><AppDomain>http://clear.example</AppDomain><AppDomain>login.example</AppDomain><AppDomain>https://*.id.example</AppDomain></AppDomains>
  <Permissions>ReadWriteDocument</Permissions>
</OfficeApp>"#;
        let manifest = wordcraft_plugin::office::parse_manifest(m, wordcraft_plugin::HOST_ID).unwrap();
        let allowed = super::allowed_from(&manifest.office.unwrap().app_domains, "https://pane.example/pane.html");
        assert_eq!(allowed, ["https://pane.example", "https://login.example", "https://*.id.example"]);
        assert!(!origin_allowed("http://clear.example/", &allowed));
        assert!(super::allowed_from(&[], "http://pane.example/").is_empty());
    }
}
