//! Add-ins: optional modules a host app ships (File › Options › Add-ins turns each on or off).
//!
//! The host hands the app its add-ins ([`WordApp::add_addin`]); the interface knows nothing about
//! what any of them does. Each one is a module id in the editing preferences (`modules.<id>`, so
//! `file.options {"modules": {"<id>": true}}` turns it on from a script too), installs itself into
//! the session when its state changes, and may bring its own File › Options page, listed under its
//! name while it is on. A command of its own can ask for one of its windows by pushing
//! `{"addin": "<id>", "open": "<what>"}` onto the session's `ui_requests` ([`AddIn::open`]); while it
//! is on it draws its windows once a frame ([`AddIn::dialog`]).

use egui::{RichText, Ui};
use serde_json::{Value, json};
use wordcraft_engine::Session;

use crate::WordApp;
use crate::file_dialogs::FileDialogRequest;

/// The options pane id of an add-in's page.
pub fn pane_id(id: &str) -> String {
    format!("addin:{id}")
}

/// An optional module the host ships.
pub trait AddIn {
    /// Its module id in the editing preferences (`modules.<id>`).
    fn id(&self) -> &'static str;
    /// Its name in File › Options › Add-ins and on its options page.
    fn name(&self) -> &str;
    /// One line saying what it does.
    fn description(&self) -> &str;
    /// Apply the session's setting for this module: install its commands (and anything else it
    /// adds) when it is on, take them away when it is off. Called once the app has the user's
    /// preferences, and again whenever the setting changes.
    fn install(&mut self, session: &mut Session);
    /// Whether it has a File › Options page.
    fn has_options_page(&self) -> bool {
        false
    }
    /// Draw its File › Options page (only while it is on).
    fn options_page(&mut self, _app: &mut WordApp, _ui: &mut Ui) {}
    /// The person is leaving its options page, or turning it off: save what is pending. `false`
    /// keeps the page open (it shows why).
    fn leave_page(&mut self, _app: &mut WordApp) -> bool {
        true
    }
    /// A file it asked for with [`WordApp::addin_ask_file`] came back (`None`: cancelled).
    fn file_picked(&mut self, _app: &mut WordApp, _tag: &str, _picked: Option<String>) -> Result<Value, String> {
        Ok(json!({"cancelled": true}))
    }
    /// Every file picked for a request (`None`: cancelled), all of them for
    /// [`crate::file_dialogs::FileDialogRequest::OpenMany`]. An add-in that asks for one file at a
    /// time keeps the default, which hands the one picked to [`AddIn::file_picked`].
    fn files_picked(&mut self, app: &mut WordApp, tag: &str, picked: Option<Vec<String>>) -> Result<Value, String> {
        self.file_picked(app, tag, picked.and_then(|p| p.into_iter().next()))
    }
    /// The session asked it to open something (`{"addin": "<id>", "open": "<what>"}`).
    fn open(&mut self, _what: &str) {}
    /// A command of its own the person ran (ribbon, palette, shortcut) that needs input first:
    /// what to [`AddIn::open`] instead of running it, as the app's own "no params opens the
    /// dialog" commands do. The command then doesn't run, so it leaves no undo step and doesn't
    /// mark the document changed.
    fn input_dialog(&self, _id: &str, _params: &Value) -> Option<&'static str> {
        None
    }
    /// Whether command `id` of its own works with no document open: its settings (on its options
    /// page, which the Start screen reaches) need none. Asked only while it is on.
    fn works_without_document(&self, _id: &str) -> bool {
        false
    }
    /// Called once a frame while it is on, so it can draw its own windows.
    fn dialog(&mut self, _app: &mut WordApp, _ctx: &egui::Context) {}
    /// For tests and hosts that need the concrete add-in.
    fn as_any(&self) -> &dyn std::any::Any;
    /// For tests and hosts that need the concrete add-in.
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any;
}

impl WordApp {
    /// Whether command `id` works with no document open: one of the app's own that doesn't need
    /// one ([`crate::works_without_document`]), or an add-in's that it says
    /// doesn't, while that add-in is on.
    pub(crate) fn command_works_without_document(&self, id: &str) -> bool {
        crate::works_without_document(id) || self.addins.iter().any(|a| self.session.module_enabled(a.id()) && a.works_without_document(id))
    }

    /// Give the app an add-in and apply the user's setting for it.
    pub fn add_addin(&mut self, mut addin: Box<dyn AddIn>) {
        addin.install(&mut self.session);
        self.addins.push(addin);
    }

    /// Run `f` with the add-in `id` taken out of the app, so it can use the app; `None` when the
    /// app has no such add-in.
    pub fn with_addin<R>(&mut self, id: &str, f: impl FnOnce(&mut dyn AddIn, &mut WordApp) -> R) -> Option<R> {
        let i = self.addins.iter().position(|a| a.id() == id)?;
        let mut addin = self.addins.remove(i);
        let key = addin.id();
        self.addins_out.push(key);
        let r = f(addin.as_mut(), self);
        self.addins_out.retain(|k| *k != key);
        self.addins.insert(i.min(self.addins.len()), addin);
        self.deliver_addin_picks(key);
        Some(r)
    }

    /// Hand the add-in `key` the files that came back for it while it was out.
    fn deliver_addin_picks(&mut self, key: &'static str) {
        while let Some(n) = self.addin_picks.iter().position(|(k, ..)| *k == key) {
            let (_, tag, picked) = self.addin_picks.remove(n);
            let Some(i) = self.addins.iter().position(|a| a.id() == key) else { return };
            let mut addin = self.addins.remove(i);
            self.addins_out.push(key);
            if let Err(e) = addin.files_picked(self, &tag, picked) {
                self.status(e);
            }
            self.addins_out.retain(|k| *k != key);
            self.addins.insert(i.min(self.addins.len()), addin);
        }
    }

    /// A file picked for the add-in `id` ([`WordApp::addin_ask_file`]): hand it over now, or once
    /// the add-in is back when the pick came back during one of its own calls.
    pub(crate) fn addin_file_picked(&mut self, id: &str, tag: String, picked: Option<Vec<String>>) -> Result<Value, String> {
        if let Some(key) = self.addins_out.iter().copied().find(|k| *k == id) {
            self.addin_picks.push((key, tag, picked));
            return Ok(json!({"pending": true}));
        }
        self.with_addin(id, |a, app| a.files_picked(app, &tag, picked)).unwrap_or_else(|| Ok(json!({"cancelled": true})))
    }

    /// The add-in `id` as its own type (tests, hosts).
    pub fn addin<T: 'static>(&self, id: &str) -> Option<&T> {
        self.addins.iter().find(|a| a.id() == id).and_then(|a| a.as_any().downcast_ref::<T>())
    }

    /// The add-in `id` as its own type (tests, hosts).
    pub fn addin_mut<T: 'static>(&mut self, id: &str) -> Option<&mut T> {
        self.addins.iter_mut().find(|a| a.id() == id).and_then(|a| a.as_any_mut().downcast_mut::<T>())
    }

    /// Ask for a file for the add-in `id`; its [`AddIn::file_picked`] gets the answer with `tag`.
    pub fn addin_ask_file(&mut self, id: &str, req: FileDialogRequest, tag: &str) {
        // Every answer reaches the add-in through `file_picked`, even one that came to nothing, so
        // it never waits on a dialog that didn't open.
        let asked = self.ask_file(req.pick_request(), crate::file_dialogs::AfterPick::AddIn { id: id.to_string(), tag: tag.to_string() });
        match asked {
            // Another dialog is still open: this one never showed, so the add-in hears it as cancelled.
            crate::file_dialogs::Asked::Busy => {
                if let Err(e) = self.addin_file_picked(id, tag.to_string(), None) {
                    self.status(e);
                }
            }
            crate::file_dialogs::Asked::Done(Err(e)) => self.status(e),
            crate::file_dialogs::Asked::Pending | crate::file_dialogs::Asked::Done(Ok(_)) => {}
        }
    }

    /// Give the page the keyboard focus once this pass is over (an add-in window that closed).
    pub fn focus_page_after_pass(&mut self) {
        self.canvas.focus_page_after_pass();
    }

    /// The add-in whose options page is showing, if any.
    pub(crate) fn addin_on_page(&self) -> Option<String> {
        if !(self.ui.backstage && self.ui.backstage_page == "options") {
            return None;
        }
        let id = self.ui.options_pane.strip_prefix("addin:")?;
        self.session.module_enabled(id).then(|| id.to_string())
    }

    /// Leaving the add-in options page that is showing (another pane, another page, closing
    /// File): let it save. `false`: it stays.
    pub(crate) fn leave_addin_page(&mut self) -> bool {
        match self.addin_on_page() {
            Some(id) => self.with_addin(&id, |a, app| a.leave_page(app)).unwrap_or(true),
            None => true,
        }
    }

    /// Before `file.options` turns an add-in off, let it save what its page has pending; an error
    /// keeps it on.
    pub(crate) fn guard_addin_off(&mut self, id: &str, params: &Value) -> Result<(), String> {
        if id != "file.options" {
            return Ok(());
        }
        let Some(modules) = params.get("modules").and_then(Value::as_object) else { return Ok(()) };
        let off: Vec<String> = modules.iter().filter(|(_, v)| v.as_bool() == Some(false)).map(|(k, _)| k.clone()).collect();
        for m in off {
            let name = self.addins.iter().find(|a| a.id() == m).map_or_else(|| m.clone(), |a| a.name().to_string());
            if self.session.module_enabled(&m) && self.with_addin(&m, |a, app| a.leave_page(app)) == Some(false) {
                return Err(format!("{name}: pending changes on its options page could not be saved"));
            }
        }
        Ok(())
    }

    /// After `file.options` changed modules, apply each add-in's setting; a page of one turned
    /// off is left for the Add-ins page.
    pub(crate) fn sync_addins(&mut self) {
        let mut addins = std::mem::take(&mut self.addins);
        for a in &mut addins {
            a.install(&mut self.session);
        }
        self.addins = addins;
        if let Some(id) = self.ui.options_pane.strip_prefix("addin:")
            && !self.session.module_enabled(id)
        {
            self.ui.options_pane = "addins".into();
        }
    }

    /// An add-in that is on opens its window for `id` instead of running it ([`AddIn::input_dialog`]).
    pub(crate) fn addin_input_dialog(&mut self, id: &str, params: &Value) -> Option<&'static str> {
        let (addin, what) =
            self.addins.iter().filter(|a| self.session.module_enabled(a.id())).find_map(|a| a.input_dialog(id, params).map(|w| (a.id(), w)))?;
        self.with_addin(addin, |a, _| a.open(what));
        Some(what)
    }

    /// Let each add-in that is on draw its windows (once a frame).
    pub(crate) fn addin_dialogs(&mut self, ctx: &egui::Context) {
        let on: Vec<&'static str> = self.addins.iter().map(|a| a.id()).filter(|id| self.session.module_enabled(id)).collect();
        for id in on {
            self.with_addin(id, |a, app| a.dialog(app, ctx));
        }
    }

    /// The options panes the add-ins bring, (pane id, name), for those that are on.
    pub(crate) fn addin_panes(&self) -> Vec<(String, String)> {
        self.addins
            .iter()
            .filter(|a| a.has_options_page() && self.session.module_enabled(a.id()))
            .map(|a| (pane_id(a.id()), a.name().to_string()))
            .collect()
    }
}

/// True when the command replaces the open document ([`wordcraft_engine::CommandSpec::replaces_document`]):
/// an add-in's own New, Open or Close.
pub(crate) fn replaces_document(app: &WordApp, id: &str) -> bool {
    app.session.registry.get(id).is_some_and(|c| c.replaces_document)
}

/// Before a user `run`: an add-in input dialog. Returns `Some` when the command was handled.
pub(crate) fn before_user_run(app: &mut WordApp, id: &str, params: &Value) -> Option<Result<Value, String>> {
    let what = app.addin_input_dialog(id, params)?;
    Some(Ok(json!({"pending": what})))
}

/// Script/agent `execute`: turning an add-in on or off (`file.options {"modules": …}`) applies it
/// here, for scripts and the interface alike; one being turned off first saves what its options
/// page has pending.
pub(crate) fn execute(app: &mut WordApp, id: &str, params: Value) -> Result<Value, String> {
    if id == "file.options" && params.get("modules").is_some() {
        app.guard_addin_off(id, &params)?;
        let r = app.execute_inner(id, params);
        if r.is_ok() {
            app.sync_addins();
        }
        return r;
    }
    app.execute_inner(id, params)
}

/// An add-in's own window request (`{"addin": id, "open": what}`). Returns true when handled.
pub(crate) fn handle_ui_request(app: &mut WordApp, req: &Value) -> bool {
    let Some(id) = req.get("addin").and_then(Value::as_str) else { return false };
    let what = req.get("open").and_then(Value::as_str).unwrap_or("");
    app.with_addin(id, |a, _| a.open(what));
    true
}

/// Change the options pane, letting an add-in's page save first when leaving it.
pub(crate) fn maybe_set_options_pane(app: &mut WordApp, pane: &str) {
    if pane == app.ui.options_pane || app.leave_addin_page() {
        app.ui.options_pane = pane.into();
    }
}

/// Leave File for another ribbon tab, letting an add-in's options page save first.
pub(crate) fn leave_file_for_tab(app: &mut WordApp, tab: String) {
    if !app.ui.backstage || app.leave_addin_page() {
        app.ui.tab = tab;
        app.ui.backstage = false;
    }
}

/// Apply a `ui.backstage` change, letting an add-in's options page save first when leaving it.
pub(crate) fn set_backstage(app: &mut WordApp, want: bool, page: Option<String>, pane: Option<String>) {
    let leaving = !want || page.as_deref().is_some_and(|p| p != app.ui.backstage_page) || pane.as_deref().is_some_and(|p| p != app.ui.options_pane);
    if !leaving || app.leave_addin_page() {
        let (was_shown, was_page) = (app.ui.backstage, app.ui.backstage_page.clone());
        app.ui.backstage = want;
        if let Some(pg) = page {
            crate::backstage::go_to_page(app, &pg);
        }
        // Entering Print (opening the Backstage on it, or moving to it) starts a new print draft.
        app.enter_print_draft(was_shown, &was_page);
        if let Some(pane) = pane {
            app.ui.options_pane = pane;
        }
    }
}

/// File › Options › Add-ins: each add-in the app has, with its switch.
pub fn page(app: &mut WordApp, ui: &mut Ui) {
    ui.add_space(6.0);
    ui.label(RichText::new(tl!("Add-ins")).font(crate::theme::semibold(15.0)));
    ui.add_space(2.0);
    if app.addins.is_empty() {
        ui.label(tl!("No add-ins are installed."));
        return;
    }
    ui.label(tl!("Each add-in stays off until you turn it on."));
    ui.add_space(6.0);
    let list: Vec<(String, String, String)> =
        app.addins.iter().map(|a| (a.id().to_string(), a.name().to_string(), a.description().to_string())).collect();
    for (id, name, description) in list {
        let on = app.session.module_enabled(&id);
        let mut checked = on;
        // Why the last change didn't go through (an add-in that couldn't save stays on), shown
        // under its switch until the next change.
        let error_id = egui::Id::unique(("addin_error", id.as_str()));
        if ui.checkbox(&mut checked, name.as_str()).changed() {
            match app.run("file.options", json!({"modules": {id.clone(): checked}})) {
                Err(e) => {
                    ui.data_mut(|d| d.insert_temp(error_id, e));
                }
                Ok(_) => {
                    ui.data_mut(|d| {
                        d.remove::<String>(error_id);
                    });
                    if checked && app.addins.iter().any(|a| a.id() == id && a.has_options_page()) {
                        app.ui.options_pane = pane_id(&id);
                    }
                }
            }
        }
        if let Some(e) = ui.data(|d| d.get_temp::<String>(error_id)) {
            ui.colored_label(ui.visuals().error_fg_color, e);
        }
        ui.label(RichText::new(description).small().weak());
        ui.add_space(4.0);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wordcraft_doc::Document;

    use super::*;
    use crate::Services;

    /// An add-in that counts what the app asks of it.
    #[derive(Default)]
    struct Probe {
        installs: usize,
        pages: usize,
        refuse_leave: bool,
        picked: Option<(String, Option<String>)>,
        /// Every path of the last pick, as [`AddIn::files_picked`] had them.
        many: Option<Vec<String>>,
        opened: Vec<String>,
        frames: usize,
    }

    impl AddIn for Probe {
        fn id(&self) -> &'static str {
            "probe"
        }
        fn name(&self) -> &str {
            "Probe"
        }
        fn description(&self) -> &str {
            "A test add-in."
        }
        fn install(&mut self, _session: &mut Session) {
            self.installs += 1;
        }
        fn has_options_page(&self) -> bool {
            true
        }
        fn options_page(&mut self, _app: &mut WordApp, _ui: &mut Ui) {
            self.pages += 1;
        }
        fn leave_page(&mut self, _app: &mut WordApp) -> bool {
            !self.refuse_leave
        }
        fn file_picked(&mut self, _app: &mut WordApp, tag: &str, picked: Option<String>) -> Result<Value, String> {
            self.picked = Some((tag.to_string(), picked));
            if tag == "bad" {
                return Err("that file isn't a profile".into());
            }
            Ok(json!({"done": true}))
        }
        fn files_picked(&mut self, app: &mut WordApp, tag: &str, picked: Option<Vec<String>>) -> Result<Value, String> {
            self.many.clone_from(&picked);
            self.file_picked(app, tag, picked.and_then(|p| p.into_iter().next()))
        }
        fn open(&mut self, what: &str) {
            self.opened.push(what.to_string());
        }
        fn dialog(&mut self, _app: &mut WordApp, _ctx: &egui::Context) {
            self.frames += 1;
        }
        fn input_dialog(&self, id: &str, params: &Value) -> Option<&'static str> {
            (id == "select.all" && params.get("go").is_none()).then_some("picker")
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    /// An add-in with a command of its own while it is on.
    struct Cmds;

    impl AddIn for Cmds {
        fn id(&self) -> &'static str {
            "cmds"
        }
        fn name(&self) -> &str {
            "Cmds"
        }
        fn description(&self) -> &str {
            "A test add-in with a command."
        }
        fn works_without_document(&self, id: &str) -> bool {
            id == "cmds.go"
        }
        fn install(&mut self, session: &mut Session) {
            if session.module_enabled("cmds") {
                session.install_commands(vec![wordcraft_engine::CommandSpec::new("cmds.go", "Go", "Cmds", |_, _| Ok(json!({})))]);
            } else {
                session.uninstall_commands(&["cmds.go"]);
            }
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    fn app() -> WordApp {
        let mut a = WordApp::new(Session::new(Document::new()), Services::default());
        a.add_addin(Box::new(Probe::default()));
        a
    }

    fn probe(a: &mut WordApp) -> &mut Probe {
        a.addin_mut::<Probe>("probe").unwrap()
    }

    #[test]
    fn the_switch_is_a_module_setting_and_the_page_comes_with_it() {
        let mut a = app();
        assert_eq!(probe(&mut a).installs, 1, "added with the user's setting applied");
        assert!(a.addin_panes().is_empty(), "no page while it is off");
        a.run("file.options", json!({"modules": {"probe": true}})).unwrap();
        assert!(a.session.module_enabled("probe"));
        assert_eq!(probe(&mut a).installs, 2, "turning it on applies the setting again");
        assert_eq!(a.addin_panes(), [("addin:probe".to_string(), "Probe".to_string())]);
        a.run("file.options", json!({"pane": "addin:probe"})).unwrap();
        assert_eq!(a.ui.options_pane, "addin:probe");
        a.run("file.options", json!({"modules": {"probe": false}})).unwrap();
        assert!(!a.session.module_enabled("probe"));
        assert_eq!(a.ui.options_pane, "addins", "its page goes with it");
        assert!(a.run("file.options", json!({"modules": {"probe": "yes"}})).is_err());
    }

    #[test]
    fn its_page_can_hold_the_person_until_it_has_saved() {
        let mut a = app();
        a.run("file.options", json!({"modules": {"probe": true}})).unwrap();
        a.run("file.options", json!({"pane": "addin:probe"})).unwrap();
        probe(&mut a).refuse_leave = true;
        a.run("ui.backstage", json!({"pane": "general"})).unwrap();
        assert_eq!(a.ui.options_pane, "addin:probe", "another pane waits");
        a.run("ui.backstage", json!({"value": false})).unwrap();
        assert!(a.ui.backstage, "closing File waits");
        assert!(a.run("file.options", json!({"modules": {"probe": false}})).is_err(), "turning it off waits");
        assert!(a.session.module_enabled("probe"));
        probe(&mut a).refuse_leave = false;
        a.run("ui.backstage", json!({"value": false})).unwrap();
        assert!(!a.ui.backstage);
    }

    /// An app whose file service answers the next `n` picks at once with `/tmp/x.json`.
    fn app_answering(n: usize) -> WordApp {
        use craft::host::{Picked, ScriptedFiles};
        let files = std::sync::Arc::new(ScriptedFiles::answering((0..n).map(|_| Picked::Paths(vec!["/tmp/x.json".into()]))));
        let host = craft::host::Host::builder(craft::host::AppInfo { id: "wordcraft-test", name: "WordCraft", version: "0" }).files(files).build();
        WordApp::new(Session::new(Document::new()), Services::default()).with_host(std::sync::Arc::new(host))
    }

    #[test]
    fn a_file_it_asks_for_comes_back_to_it() {
        let mut a = app_answering(2);
        a.add_addin(Box::new(Probe::default()));
        a.addin_ask_file("probe", FileDialogRequest::Open { purpose: "json".into() }, "import");
        assert_eq!(probe(&mut a).picked, Some(("import".to_string(), Some("/tmp/x.json".to_string()))));
    }

    /// A host that answers at once, asked from inside one of the add-in's own calls (its options
    /// page's Import button): the file still reaches it.
    #[test]
    fn a_file_it_asks_for_from_its_own_page_comes_back_to_it() {
        let mut a = app_answering(2);
        a.add_addin(Box::new(Probe::default()));
        a.with_addin("probe", |_, app| app.addin_ask_file("probe", FileDialogRequest::Open { purpose: "json".into() }, "import"));
        assert_eq!(probe(&mut a).picked, Some(("import".to_string(), Some("/tmp/x.json".to_string()))));
    }

    /// Asked while another dialog is still open: the add-in hears it as cancelled.
    #[test]
    fn a_file_dialog_that_could_not_open_is_a_cancel() {
        use craft::host::ScriptedFiles;
        let files = std::sync::Arc::new(ScriptedFiles::held());
        let host = craft::host::Host::builder(craft::host::AppInfo { id: "wordcraft-test", name: "WordCraft", version: "0" }).files(files).build();
        let mut a = WordApp::new(Session::new(Document::new()), Services::default()).with_host(std::sync::Arc::new(host));
        a.add_addin(Box::new(Probe::default()));
        a.addin_ask_file("probe", FileDialogRequest::Open { purpose: "json".into() }, "first");
        assert_eq!(probe(&mut a).picked, None, "the first dialog is still open");
        a.addin_ask_file("probe", FileDialogRequest::Open { purpose: "json".into() }, "second");
        assert_eq!(probe(&mut a).picked, Some(("second".to_string(), None)));
    }

    /// A host that hands back file contents, not a path: the add-in hears it as cancelled.
    #[test]
    fn contents_in_place_of_a_path_are_a_cancel() {
        use craft::host::{Picked, ScriptedFiles};
        let files = std::sync::Arc::new(ScriptedFiles::answering([Picked::Contents(vec![("x.json".into(), b"{}".to_vec())])]));
        let host = craft::host::Host::builder(craft::host::AppInfo { id: "wordcraft-test", name: "WordCraft", version: "0" }).files(files).build();
        let mut a = WordApp::new(Session::new(Document::new()), Services::default()).with_host(std::sync::Arc::new(host));
        a.add_addin(Box::new(Probe::default()));
        a.addin_ask_file("probe", FileDialogRequest::Open { purpose: "json".into() }, "import");
        assert_eq!(probe(&mut a).picked, Some(("import".to_string(), None)));
    }

    /// A file it can't use says why on the status line, picked at once or handed over later.
    #[test]
    fn a_file_it_cant_use_says_why() {
        let mut a = app_answering(2);
        a.add_addin(Box::new(Probe::default()));
        let req = || FileDialogRequest::Open { purpose: "json".into() };
        a.addin_ask_file("probe", req(), "bad");
        assert_eq!(a.status.take().map(|m| m.text).as_deref(), Some("that file isn't a profile"));
        a.with_addin("probe", |_, app| app.addin_ask_file("probe", req(), "bad"));
        assert_eq!(a.status.take().map(|m| m.text).as_deref(), Some("that file isn't a profile"));
    }

    /// Every file picked for a multiple-file request reaches it, not only the first.
    #[test]
    fn every_file_of_a_multiple_pick_comes_back_to_it() {
        use craft::host::{Picked, ScriptedFiles};
        let files = std::sync::Arc::new(ScriptedFiles::answering([Picked::Paths(vec!["/tmp/a.json".into(), "/tmp/b.json".into()])]));
        let host = craft::host::Host::builder(craft::host::AppInfo { id: "wordcraft-test", name: "WordCraft", version: "0" }).files(files).build();
        let mut a = WordApp::new(Session::new(Document::new()), Services::default()).with_host(std::sync::Arc::new(host));
        a.add_addin(Box::new(Probe::default()));
        a.addin_ask_file("probe", FileDialogRequest::OpenMany { purpose: "json".into() }, "many");
        assert_eq!(probe(&mut a).many, Some(vec!["/tmp/a.json".to_string(), "/tmp/b.json".to_string()]));
    }

    /// Print, from its options page, lets it save first: when it can't, the page stays.
    #[test]
    fn print_waits_for_its_page() {
        let mut a = app();
        a.run("file.options", json!({"modules": {"probe": true}})).unwrap();
        a.run("file.options", json!({"pane": "addin:probe"})).unwrap();
        a.ui.backstage = true;
        a.ui.backstage_page = "options".into();
        probe(&mut a).refuse_leave = true;
        a.run("file.print", json!({})).unwrap();
        assert_eq!(a.ui.backstage_page, "options", "Print waits");
        probe(&mut a).refuse_leave = false;
        a.run("file.print", json!({})).unwrap();
        assert_eq!(a.ui.backstage_page, "print");
    }

    /// Closing the document from its options page lets it save first: when it can't, the
    /// document and its window stay.
    #[test]
    fn closing_the_document_waits_for_its_page() {
        let mut a = app();
        a.run("file.options", json!({"modules": {"probe": true}})).unwrap();
        a.run("file.options", json!({"pane": "addin:probe"})).unwrap();
        a.ui.backstage = true;
        a.ui.backstage_page = "options".into();
        probe(&mut a).refuse_leave = true;
        let _ = a.run("file.close", json!({}));
        assert!(a.has_document(), "the document stays while the page can't save");
        probe(&mut a).refuse_leave = false;
        a.run("file.close", json!({})).unwrap();
        assert!(!a.has_document());
    }

    /// A command an add-in says needs no document (its settings) runs on the empty window.
    #[test]
    fn an_add_ins_settings_commands_work_without_a_document() {
        let mut a = WordApp::new(Session::new(Document::new()), Services::default());
        a.add_addin(Box::new(Cmds));
        a.run("file.options", json!({"modules": {"cmds": true}})).unwrap();
        a.run("file.close", json!({})).unwrap();
        assert!(!a.has_document());
        assert!(a.run("cmds.go", json!({})).is_ok(), "the add-in's settings command runs");
        assert!(a.run("select.all", json!({})).is_err(), "a document command still needs one");
    }

    /// Picking another ribbon tab from its options page lets it save first, as closing File does.
    #[test]
    fn another_tab_waits_for_its_page_too() {
        let mut a = app();
        a.run("file.options", json!({"modules": {"probe": true}})).unwrap();
        a.run("file.options", json!({"pane": "addin:probe"})).unwrap();
        a.ui.backstage = true;
        a.ui.backstage_page = "options".into();
        probe(&mut a).refuse_leave = true;
        a.run("ui.tab", json!({"tab": "Insert"})).unwrap();
        assert!(a.ui.backstage, "File stays open");
        probe(&mut a).refuse_leave = false;
        a.run("ui.tab", json!({"tab": "Insert"})).unwrap();
        assert!(!a.ui.backstage);
        assert_eq!(a.ui.tab, "Insert");
    }

    /// Closing the window from its options page lets it save first, as closing File does.
    #[test]
    fn closing_the_window_waits_for_its_page() {
        let mut a = app();
        a.run("file.options", json!({"modules": {"probe": true}})).unwrap();
        a.run("file.options", json!({"pane": "addin:probe"})).unwrap();
        a.ui.backstage = true;
        a.ui.backstage_page = "options".into();
        a.session.dirty = false;
        probe(&mut a).refuse_leave = true;
        assert!(!a.close_requested(), "pending changes it can't save keep the window open");
        probe(&mut a).refuse_leave = false;
        assert!(a.close_requested());
    }

    /// Scripts and agents turn it on and off as the Add-ins page does.
    #[test]
    fn a_script_turning_it_on_or_off_applies_it() {
        let mut a = app();
        a.execute("file.options", json!({"modules": {"probe": true}})).unwrap();
        assert_eq!(probe(&mut a).installs, 2, "turned on: installed");
        probe(&mut a).refuse_leave = true;
        assert!(a.execute("file.options", json!({"modules": {"probe": false}})).is_err(), "its pending changes come first");
        assert!(a.session.module_enabled("probe"));
        probe(&mut a).refuse_leave = false;
        a.execute("file.options", json!({"modules": {"probe": false}})).unwrap();
        assert_eq!(probe(&mut a).installs, 3, "turned off: taken out");
    }

    /// Keys and toolbar entries saved for an add-in's commands survive the next start.
    #[test]
    fn saved_keys_and_toolbar_entries_for_its_commands_are_kept() {
        let mut a = WordApp::new(Session::new(Document::new()), Services::default());
        a.add_addin(Box::new(Cmds));
        let mut ui = crate::prefs::Prefs::default();
        ui.editing.modules.insert("cmds".into(), true);
        let mut keys = craft::keymap::Overrides::default();
        keys.insert("cmds.go", vec!["Ctrl+Alt+G".into()]);
        ui.keyboard = crate::prefs::Shortcuts(keys);
        ui.ribbon.qat = Some(vec!["cmds.go".into()]);
        a.apply_prefs(ui);
        assert_eq!(a.session.keymap().get("cmds.go"), Some(&["Ctrl+Alt+G".to_string()][..]));
        assert!(a.session.ribbon.qat().contains(&"cmds.go"));
    }

    #[test]
    fn the_add_ins_page_lists_each_add_in_with_its_switch() {
        let mut a = app();
        a.run("file.options", json!({"pane": "addins"})).unwrap();
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|_| a);
        h.run_steps(4);
        use egui_kittest::kittest::Queryable;
        h.get_by_label("Probe").click();
        h.run_steps(4);
        assert!(h.state().session.module_enabled("probe"));
        assert_eq!(h.state().ui.options_pane, "addin:probe", "turning it on opens its page");
        assert!(h.state_mut().addin_mut::<Probe>("probe").unwrap().pages > 0, "and draws it");
    }

    #[test]
    fn a_request_naming_it_opens_what_it_asks_for() {
        let mut a = app();
        a.session.ui_requests.push(json!({"addin": "probe", "open": "thing"}));
        a.session.ui_requests.push(json!({"addin": "nobody", "open": "find"}));
        a.run("select.all", json!({})).unwrap();
        assert_eq!(probe(&mut a).opened, ["thing"]);
        assert!(a.dialog_host.is_empty(), "an add-in's request never opens one of the app's own dialogs");
        assert!(a.session.ui_requests.is_empty());
    }

    #[test]
    fn it_draws_its_windows_each_frame_only_while_it_is_on() {
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1024.0, 700.0)).build_eframe(|_| app());
        h.run_steps(4);
        assert_eq!(h.state_mut().addin_mut::<Probe>("probe").unwrap().frames, 0, "off: never asked");
        h.state_mut().run("file.options", json!({"modules": {"probe": true}})).unwrap();
        h.run_steps(4);
        let frames = h.state_mut().addin_mut::<Probe>("probe").unwrap().frames;
        assert!(frames >= 2, "on: asked every frame ({frames})");
        h.state_mut().run("file.options", json!({"modules": {"probe": false}})).unwrap();
        h.run_steps(4);
        assert_eq!(h.state_mut().addin_mut::<Probe>("probe").unwrap().frames, frames, "off again: no more calls");
    }

    #[test]
    fn a_command_that_needs_its_input_opens_its_window_instead_while_it_is_on() {
        let mut a = app();
        a.run("select.all", json!({})).unwrap();
        assert!(probe(&mut a).opened.is_empty(), "off: the command runs as usual");
        a.run("file.options", json!({"modules": {"probe": true}})).unwrap();
        assert_eq!(a.run("select.all", json!({})).unwrap(), json!({"pending": "picker"}));
        assert_eq!(probe(&mut a).opened, ["picker"]);
        a.run("select.all", json!({"go": true})).unwrap();
        assert_eq!(probe(&mut a).opened.len(), 1, "with its input it runs");
    }
}
