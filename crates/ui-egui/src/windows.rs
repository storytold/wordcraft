//! One native window per open document. The app's windows are a [`craft_window::WindowList`]: one
//! entry normally uses the root OS window. Other entries (or all entries in the windowless trial)
//! use [`DocumentWindow`] in OS windows of their own. Each draws the whole interface (title bar,
//! ribbon, page, status bar, dialogs) for its own document. [`WordApp`]'s fields hold the drawn
//! window's state ([`crate::window_ui`]); the other windows keep theirs in their [`Window`].
//! Between frames the fields hold the active window's (the one focused last), so the control
//! channel, the MCP bridge and the host's menus act on it.
//!
//! A frame: [`WordApp::logic`] does the app-wide work once (the control channel, recovery,
//! timers, printing). [`WordApp::ui`] then draws the windows in turn: for each it swaps the
//! window's state in, makes its document the session's active one, does the window's own work
//! (its file dialog, AutoSave, dropped files, Read Aloud, requests queued for it) and draws it.
//! Last, the active window's state comes back.
//!
//! Which window shows what follows the session ([`WordApp::sync_document`]): a document made
//! active that no window shows (New, Open) gets a new window, focused and cascaded from the last
//! one; a document a window shows brings that window to the front; a window whose document closed
//! closes, and the window focused before it comes forward. Opening a file replaces a blank
//! document nobody used in its own window, and the last window stays open with no document (the
//! empty window the Start screen also leaves). The web app has one window and switches documents
//! in it ([`crate::documents`]).
//!
//! View › New Window opens another window on a document. Each window on it has its own view of
//! it (selection, zoom, view mode, panes: [`WindowView`]); the session holds the drawn window's,
//! and the others keep theirs in their [`Window`]. What the app keeps per document
//! (AutoSave's file, comment drafts) stays in one place, shared by its windows. Closing one of a
//! document's windows leaves the document open and asks nothing; closing its last window closes
//! it.

use craft::ui::contract::{BodyCx, Props as _, ShowContainer as _, SizeLimits};
// PLAN: assumed `craft::ui::runtime::env::WindowKey` is the facade path of ui-contract's `runtime/env/shell.rs` `WindowKey`.
use craft::ui::runtime::env::WindowKey;
use craft::ui::runtime::windows::{WindowAction, WindowHost};
use craft::ui::shell::DocumentWindow;
use craft::ui::style::StyleCx;
use craft::window::{Document, WindowId, WindowList, WindowMenu};
use egui::ViewportId;
use serde_json::{Value, json};
use wordcraft_engine::WindowView;
use wordcraft_engine::cmd::view::OtherWindow;

use crate::{WordApp, documents, window_geometry::MIN_SIZE, window_ui::WindowUi};

pub(crate) mod arrange;

/// The window title for a document called `name`, in the channel this window runs as: a Nightly
/// keeps its name in every document window's title, so the two channels never look alike.
pub(crate) fn title(name: &str, dirty: bool) -> String {
    channel_title(name, dirty, crate::os_window::name_for(crate::os_window::identity()))
}

/// [`title`] for an explicit channel name: the stable spelling is unchanged, and a Nightly's keeps
/// its channel after the document and the unsaved dot.
fn channel_title(name: &str, dirty: bool, app: &str) -> String {
    format!("{name}{} - {app}", if dirty { " •" } else { "" })
}

#[cfg(test)]
mod channel_title_tests {
    #[test]
    fn the_channel_name_stays_in_every_document_title() {
        assert_eq!(super::channel_title("Document1", false, "WordCraft"), "Document1 - WordCraft");
        assert_eq!(super::channel_title("Document1", true, "WordCraft"), "Document1 • - WordCraft");
        assert_eq!(super::channel_title("Letter", false, "WordCraft Nightly"), "Letter - WordCraft Nightly");
        assert_eq!(super::channel_title("Letter", true, "WordCraft Nightly"), "Letter • - WordCraft Nightly");
    }
}

/// The id of the container that shows window `id`; the window host names its viewport by it.
fn window_container_id(id: WindowId) -> egui::Id {
    egui::Id::unique(("wordcraft.window", id.get()))
}

/// The native surface of a window in the windowless trial.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NativeMount {
    Pending,
    Attached,
    Rejected,
}

/// Where an owned file pick's window stands ([`crate::file_dialogs`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum OwnerSurface {
    /// The window closed, shows another document, its document closed, or its surface was rejected.
    Gone,
    /// Live, its native surface not attached yet.
    Pending,
    /// Attached: the viewport its host names for it (if any) and the mount attempt that attached.
    Attached { viewport: Option<ViewportId>, attempt: u64 },
}

/// An open window.
pub(crate) struct Window {
    /// The document it shows.
    doc: u64,
    /// Its state while another window's is in [`WordApp`]'s fields; `None` for that window.
    ui: Option<Box<WindowUi>>,
    /// Requests commands made for its document while another window was drawn
    /// ([`WordApp::handle_request`]), handled when it draws next.
    requests: Vec<Value>,
    /// Its view of the document (caret, zoom, view mode…) while another window on the same
    /// document is drawn. `None` while the session holds it: for the drawn window, and for the
    /// window on each other document whose view is parked with that document.
    view: Option<WindowView>,
    /// Brings its OS window forward in the next pass that shows it; sent once.
    raise: bool,
    /// Its OS window opens cascaded from the window before it; used once, when it first shows.
    place: bool,
    mount: NativeMount,
    /// A retry uses a fresh declaration: eframe blocks a rejected id until it has seen a full pass without it.
    mount_attempt: u64,
    /// Tests: the viewport an attached window reports without a window host.
    #[cfg(test)]
    test_viewport: Option<ViewportId>,
}

impl Window {
    /// A window on `doc`; `place` cascades its OS window from the others when it first shows.
    fn new(doc: u64, ui: Option<Box<WindowUi>>, view: Option<WindowView>, place: bool) -> Window {
        Window {
            doc,
            ui,
            requests: Vec::new(),
            view,
            raise: false,
            place,
            mount: NativeMount::Pending,
            mount_attempt: 0,
            #[cfg(test)]
            test_viewport: None,
        }
    }

    fn container_id(&self, id: WindowId) -> egui::Id {
        let base = window_container_id(id);
        if self.mount_attempt == 0 { base } else { base.with(self.mount_attempt) }
    }
}

/// The app's windows. See the module documentation.
pub struct Windows {
    /// Separate native windows (desktop). Off, one window shows every document in turn (web).
    native: bool,
    /// Every window, in opening and focus order.
    list: WindowList<Window>,
    /// The entry the root OS window shows in the ordinary windowed mode.
    root: WindowId,
    windowless_trial: bool,
    /// The window whose state is in [`WordApp`]'s fields.
    shown: WindowId,
    /// View › Window: Side by Side and Synchronous Scrolling (#322).
    arranged: arrange::State,
    /// Whether the root OS window had focus in the last pass; a [`DocumentWindow`] reports its own gain
    /// (`focus_gained`), the root's is read from the window host's facts.
    root_focused: bool,
}

impl Windows {
    /// One window, showing document `doc`.
    pub(crate) fn new(doc: u64) -> Windows {
        let mut list = WindowList::new();
        let id = list.open(Window::new(doc, None, None, false));
        Windows {
            native: cfg!(not(target_arch = "wasm32")),
            list,
            root: id,
            windowless_trial: false,
            shown: id,
            arranged: arrange::State::default(),
            root_focused: false,
        }
    }

    /// Whether every native document is drawn in a child viewport.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn windowless_trial(&self) -> bool {
        self.windowless_trial
    }

    /// Whether documents get native windows of their own.
    pub(crate) fn native(&self) -> bool {
        self.native
    }

    /// One window for every document, as in the web app.
    #[cfg(test)]
    pub(crate) fn single(&mut self) {
        self.native = false;
    }

    /// The key of the window whose state is in [`WordApp`]'s fields.
    pub(crate) fn shown(&self) -> u64 {
        self.shown.get()
    }

    /// The key of the entry the root OS window shows.
    pub(crate) fn root_key(&self) -> u64 {
        self.root.get()
    }

    /// The key of the window that has focus (the one focused last), if any.
    pub(crate) fn active(&self) -> Option<u64> {
        self.list.active().map(WindowId::get)
    }

    /// The key of the window drawn now: `main` for the root entry, else one of its own, so two
    /// windows never share a placement or shell key.
    pub(crate) fn window_key(&self) -> WindowKey {
        if !self.windowless_trial && self.shown == self.root { WindowKey::main() } else { WindowKey::new(format!("window-{}", self.shown.get())) }
    }

    /// The viewports whose OS window is open: the root's and every other window's.
    pub(crate) fn viewports(&self, ctx: &egui::Context) -> Vec<ViewportId> {
        if !self.native {
            return vec![ViewportId::ROOT];
        }
        self.list.ids().filter_map(|id| self.viewport_of(ctx, id)).collect()
    }

    /// The list entry with the app's key `key` (the number control and menu entries carry).
    fn id_of(&self, key: u64) -> Option<WindowId> {
        self.list.ids().find(|id| id.get() == key)
    }

    fn get(&self, key: u64) -> Option<&Window> {
        self.list.get(self.id_of(key)?)
    }

    fn get_mut(&mut self, key: u64) -> Option<&mut Window> {
        let id = self.id_of(key)?;
        self.list.get_mut(id)
    }

    /// The most recently focused window showing document `doc`, preferring an attached view.
    fn of_doc(&self, doc: u64) -> Option<u64> {
        let mut fallback = None;
        for id in self.list.recent() {
            let Some(w) = self.list.get(id).filter(|w| w.doc == doc) else { continue };
            if !self.windowless_trial || w.mount == NativeMount::Attached {
                return Some(id.get());
            }
            fallback.get_or_insert(id.get());
        }
        fallback
    }

    /// The document of the window focused last before `key`'s, if any.
    fn next_doc(&self, key: u64) -> Option<u64> {
        if !self.native {
            return None;
        }
        self.list.recent().find(|id| id.get() != key).and_then(|id| self.list.get(id)).map(|w| w.doc)
    }

    /// The viewport window `id` draws in, while its OS window is open: the root's for the root
    /// entry, else the one the window host names for the window's container.
    fn viewport_of(&self, ctx: &egui::Context, id: WindowId) -> Option<ViewportId> {
        if !self.windowless_trial && id == self.root {
            return Some(ViewportId::ROOT);
        }
        let window = self.list.get(id)?;
        if self.windowless_trial && window.mount != NativeMount::Attached {
            return None;
        }
        #[cfg(test)]
        if let Some(viewport) = window.test_viewport {
            return Some(viewport);
        }
        WindowHost::of(ctx).viewport_of(window.container_id(id))
    }

    /// [`Windows::viewport_of`] for the window with the app's key `key`.
    fn viewport(&self, ctx: &egui::Context, key: u64) -> Option<ViewportId> {
        self.viewport_of(ctx, self.id_of(key)?)
    }
}

impl WordApp {
    /// Match the private native trial's logical root. Call only at startup.
    pub fn enable_windowless_trial(&mut self, enabled: bool) {
        self.windows.windowless_trial = enabled && self.windows.native;
    }

    /// How many windows are open.
    pub fn window_count(&self) -> usize {
        if self.windows.windowless_trial {
            self.windows.list.iter().filter(|(_, w)| w.mount != NativeMount::Rejected).count()
        } else if self.windows.native {
            self.windows.list.len()
        } else {
            1
        }
    }

    /// The egui viewport of the active window, the one focused last. Returns ROOT when there is
    /// no viewport yet, or in a host without separate windows. Use `control_viewport` for effects.
    pub fn active_viewport(&self) -> ViewportId {
        let Some(ctx) = self.ctx.as_ref().filter(|ctx| self.windows.native && WindowHost::of(ctx).opens_windows()) else { return ViewportId::ROOT };
        let id = self.windows.list.active().unwrap_or(self.windows.shown);
        self.windows.viewport_of(ctx, id).unwrap_or(ViewportId::ROOT)
    }

    /// A target for control input and native effects. In the trial, an unregistered child cannot
    /// fall back to logical ROOT: sending Close there means Quit, and other effects are discarded.
    pub(crate) fn control_viewport(&self) -> Result<ViewportId, &'static str> {
        let viewport = self.active_viewport();
        if self.windows.windowless_trial && viewport == ViewportId::ROOT {
            Err("the active document window is not ready; retry once it opens")
        } else {
            Ok(viewport)
        }
    }

    /// Whether a close request for the root viewport closes only the window drawn there: true
    /// while other windows are open. The root adopts another entry then, and the host keeps the
    /// app running.
    pub fn closes_a_window(&self) -> bool {
        !self.windows.windowless_trial && self.window_count() > 1 && !self.quit_requested
    }

    /// Quit the app (the app menu's Quit): ask about every document with unsaved work, each in
    /// its window, as [`WordApp::close_requested`] does. True when the app may quit now; the
    /// host closes it once `quit_requested` is set.
    pub fn quit(&mut self) -> bool {
        let go = self.close_requested();
        if go {
            self.quit_requested = true;
        }
        go
    }

    /// A close prompt belongs to a window as well as a document: another view is not its owner.
    pub(crate) fn window_has_document(&self, key: u64, document: u64) -> bool {
        self.windows.get(key).is_some_and(|w| w.doc == document)
    }

    /// Where window `key`, owning a pick for `document`, stands (windowless trial).
    pub(crate) fn pick_owner_surface(&self, ctx: &egui::Context, key: u64, document: u64) -> OwnerSurface {
        if !self.window_shows_document(key, document) {
            return OwnerSurface::Gone;
        }
        let Some(w) = self.windows.get(key) else { return OwnerSurface::Gone };
        match w.mount {
            NativeMount::Rejected => OwnerSurface::Gone,
            NativeMount::Pending => OwnerSurface::Pending,
            NativeMount::Attached => OwnerSurface::Attached { viewport: self.windows.viewport(ctx, key), attempt: w.mount_attempt },
        }
    }

    /// Whether window `key` shows open document `document` now. The drawn window's entry is updated
    /// only when another window is drawn, so its document is read from the drawn state.
    pub(crate) fn window_shows_document(&self, key: u64, document: u64) -> bool {
        self.window_document(key) == Some(document) && self.session.is_open(document)
    }

    /// The document window `key` shows, read from the drawn state for the drawn window.
    pub(crate) fn window_document(&self, key: u64) -> Option<u64> {
        if key == self.windows.shown() { Some(self.shown_document) } else { self.windows.get(key).map(|w| w.doc) }
    }

    /// Clear the per-window state a pick of window `key` left pending (Change Picture's target, a
    /// recipient list being chosen), in its parked state when another window is drawn.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn clear_window_pick_state(&mut self, key: u64, picture: bool, recipients: bool) {
        if key == self.windows.shown() {
            if picture {
                self.change_picture_target = None;
            }
            if recipients {
                self.recipient_list_pending = false;
            }
        } else if let Some(ui) = self.windows.get_mut(key).and_then(|w| w.ui.as_mut()) {
            if picture {
                ui.change_picture_target = None;
            }
            if recipients {
                ui.recipient_list_pending = false;
            }
        }
    }

    /// The mount attempt window `key` is attached with, if it is attached.
    pub(crate) fn attached_attempt(&self, key: u64) -> Option<u64> {
        self.windows.get(key).filter(|w| w.mount == NativeMount::Attached).map(|w| w.mount_attempt)
    }

    /// Tests: window `key`'s surface attached, its host naming `viewport` for it.
    #[cfg(test)]
    pub(crate) fn attach_window_for_test(&mut self, key: u64, viewport: ViewportId) {
        if let Some(w) = self.windows.get_mut(key) {
            w.mount = NativeMount::Attached;
            w.test_viewport = Some(viewport);
        }
    }

    /// Tests: window `key`'s surface rejected and mounted again, as a retry after a failed attach does.
    #[cfg(test)]
    pub(crate) fn remount_window_for_test(&mut self, key: u64) {
        if let Some(w) = self.windows.get_mut(key) {
            w.mount = NativeMount::Rejected;
        }
        self.focus_window(key);
    }

    /// Window `key`'s dialog host, wherever its state is.
    pub(crate) fn window_dialog_host(&self, key: u64) -> Option<&craft::ui::dialog::DialogHost> {
        if key == self.windows.shown() { Some(&self.dialog_host) } else { self.windows.get(key)?.ui.as_ref().map(|ui| &ui.dialog_host) }
    }

    pub(crate) fn window_dialog_host_mut(&mut self, key: u64) -> Option<&mut craft::ui::dialog::DialogHost> {
        if key == self.windows.shown() { Some(&mut self.dialog_host) } else { self.windows.get_mut(key)?.ui.as_mut().map(|ui| &mut ui.dialog_host) }
    }

    /// Put the drawn window's state away and draw window `key`, with its document active. False
    /// when there is no such window, or its document has closed ([`WordApp::prune_windows`]
    /// closes it then); the drawn window stays.
    pub(crate) fn enter_window(&mut self, key: u64) -> bool {
        let Some(id) = self.windows.id_of(key) else { return false };
        if id == self.windows.shown {
            return true;
        }
        let session = &self.session;
        let Some(w) = self.windows.list.get_mut(id).filter(|w| w.ui.as_ref().is_some_and(|ui| session.is_open(ui.shown_document))) else {
            return false;
        };
        let Some(mut state) = w.ui.take() else { return false };
        let view = w.view.take();
        let from = self.shown_document;
        self.swap_window(&mut state);
        let left = std::mem::replace(&mut self.windows.shown, id);
        if let Some(w) = self.windows.list.get_mut(left) {
            w.doc = state.shown_document;
            w.ui = Some(state);
        }
        let to = self.shown_document;
        self.carry_document_state(from, to);
        if let Some(view) = view {
            self.swap_view_in(key, to, view);
        }
        true
    }

    /// Window `key`, on document `doc` (now the session's active one), brings its own view of the
    /// document: the view the session holds goes to the window on `doc` it belongs to (the one
    /// without a view of its own), and `view` takes its place, made valid for edits made since.
    fn swap_view_in(&mut self, key: u64, doc: u64, view: WindowView) {
        let held = self.session.take_view();
        if let Some((_, owner)) = self.windows.list.iter_mut().find(|(id, w)| id.get() != key && w.doc == doc && w.view.is_none()) {
            owner.view = Some(held);
        }
        self.session.put_view(view);
    }

    /// Open a new window for open document `doc`, focused, and draw it. The window that was drawn
    /// leaves the File page: whatever it was opening is open. `view` is the new window's view of
    /// a document another window shows (View › New Window); `None` for a document no window
    /// shows yet. Its OS window shows from the next pass.
    fn open_window(&mut self, doc: u64, view: Option<WindowView>) {
        self.ui.backstage = false;
        let id = self.windows.list.open(Window::new(doc, Some(Box::new(WindowUi::new(doc))), view, true));
        self.enter_window(id.get());
        self.focus_window(id.get());
        if let Some(ctx) = &self.ctx {
            ctx.request_repaint();
        }
    }

    /// View › New Window: another window on the drawn window's document, with the same caret,
    /// zoom and view, focused and cascaded from the others. Each window then has its own caret
    /// and view; the document, its undo history and its save state are shared. In one window
    /// (the web app) and with no document open, nothing happens.
    pub(crate) fn new_window(&mut self) {
        if !self.windows.native || !self.has_document() {
            return;
        }
        let view = self.session.copy_view();
        self.open_window(self.shown_document, Some(view));
    }

    /// The window that comes forward when the drawn window closes and other windows show its
    /// document, which then stays open: the one on that document focused last. `None` when the
    /// drawn window is its document's only one.
    pub(crate) fn other_window_on_document(&self) -> Option<u64> {
        let shown = self.windows.shown;
        let doc = self.windows.list.get(shown)?.doc;
        if !self.windows.native || !self.windows.list.iter().any(|(id, w)| id != shown && w.doc == doc) {
            return None;
        }
        self.windows.list.recent().find(|&id| id != shown && self.windows.list.get(id).is_some_and(|w| w.doc == doc)).map(WindowId::get)
    }

    /// Whether command `id` (File › Close) closes the drawn window alone, asking nothing: other
    /// windows show its document. Quitting closes documents, not windows.
    pub(crate) fn closes_only_its_window(&self, id: &str, params: &Value) -> bool {
        id == "file.close" && params.get("quit").and_then(Value::as_bool) != Some(true) && self.other_window_on_document().is_some()
    }

    /// Close the drawn window alone: other windows show its document, which stays open as it is.
    pub(crate) fn close_window_only(&mut self) -> Result<bool, String> {
        let Some(next) = self.other_window_on_document() else { return Ok(false) };
        if let Some(error) = self.rejected_draft_blocks_last_surface_close() {
            return Err(error);
        }
        self.close_shown_window(next);
        Ok(true)
    }

    /// The drawn window's document has closed: draw window `to` and close this one.
    fn close_shown_window(&mut self, to: u64) {
        let closing = self.windows.shown;
        if !self.enter_window(to) {
            return;
        }
        self.windows.list.close(closing);
        self.focus_window(to);
    }

    /// Make window `key` the active one and bring it to the front in the next pass that shows it.
    pub(crate) fn focus_window(&mut self, key: u64) {
        if let Some(id) = self.windows.id_of(key) {
            self.windows.list.focus(id);
            if let Some(w) = self.windows.list.get_mut(id) {
                w.raise = true;
                if w.mount == NativeMount::Rejected {
                    w.mount = NativeMount::Pending;
                    w.mount_attempt = w.mount_attempt.wrapping_add(1);
                    w.place = true;
                    if let Some(ctx) = &self.ctx {
                        ctx.request_repaint();
                    }
                }
            }
        }
        self.settle_windows();
    }

    /// The root OS window shows an entry that is open: when its own closed, the active one moves
    /// in. Each window's page state is its own, so the page keeps its place.
    fn settle_windows(&mut self) {
        if !self.windows.windowless_trial
            && !self.windows.list.contains(self.windows.root)
            && let Some(next) = self.windows.list.active()
        {
            self.windows.root = next;
        }
    }

    /// Keep a window for every open document: windows whose document closed (an agent closed it)
    /// close, and documents with no window (an agent made one while another was active) get one
    /// behind the others. The active document is left to [`WordApp::sync_document`].
    pub(crate) fn prune_windows(&mut self) {
        let shown = self.windows.shown;
        let session = &self.session;
        let gone: Vec<WindowId> = self.windows.list.iter().filter(|(id, w)| *id != shown && !session.is_open(w.doc)).map(|(id, _)| id).collect();
        let mut changed = !gone.is_empty();
        for id in gone {
            self.windows.list.close(id);
        }
        let behind = self.windows.list.active();
        let active = self.session.document_id();
        for d in self.session.documents() {
            if d.id == active || Some(d.id) == self.no_document || d.id == self.shown_document || self.windows.of_doc(d.id).is_some() {
                continue;
            }
            self.windows.list.open(Window::new(d.id, Some(Box::new(WindowUi::new(d.id))), None, true));
            changed = true;
        }
        if let Some(behind) = behind {
            self.windows.list.focus(behind);
        }
        if changed {
            self.settle_windows();
            if let Some(ctx) = &self.ctx {
                ctx.request_repaint();
            }
        }
    }

    /// [`WordApp::sync_document`] with native windows: the session's active document `id` isn't
    /// the drawn window's. Another open document shows in its window, which comes to the front,
    /// or in a new window; when the drawn window's document has closed, its window closes and the
    /// one showing `id` comes forward. The Start screen's empty window stays beside the window
    /// that shows `id`. False when the window itself is to show `id` instead: its document was
    /// replaced, or it is the Start screen's empty window and no other window shows `id`.
    pub(crate) fn follow_in_windows(&mut self, id: u64) -> bool {
        let left = self.shown_document;
        let stand_in = self.no_document == Some(left);
        let other = self.windows.of_doc(id).filter(|&k| k != self.windows.shown());
        if self.session.is_open(left) {
            match other {
                Some(key) if self.enter_window(key) => self.focus_window(key),
                _ if stand_in => return false,
                _ => self.open_window(id, None),
            }
            return true;
        }
        if let Some(key) = other {
            self.close_shown_window(key);
            return true;
        }
        false
    }

    /// The drawn window now shows document `id` (its own was replaced).
    pub(crate) fn window_shows(&mut self, id: u64) {
        let shown = self.windows.shown;
        if let Some(w) = self.windows.list.get_mut(shown) {
            w.doc = id;
        }
    }

    /// Close the active document. With windows, its window closes and the window focused before
    /// it comes forward; else the window shows the next document. The session leaves a new blank
    /// document when it was the last.
    pub(crate) fn close_shown_document(&mut self) -> Result<(), String> {
        if let Some(error) = self.rejected_draft_blocks_last_surface_close() {
            return Err(error);
        }
        let doc = self.session.document_id();
        let next = self.windows.next_doc(self.windows.shown());
        self.session.close_document(doc).map_err(|e| e.to_string())?;
        if let Some(next) = next
            && self.session.is_open(next)
            && let Err(e) = self.session.switch_document(next)
        {
            log::warn!("closing document {doc}: couldn't show document {next}: {e}");
        }
        self.sync_document();
        Ok(())
    }

    /// A request made for open document `document`, which another window shows: that window
    /// handles it when it draws next (a dialog opens there). The active window and document stay
    /// as they are, so the control channel and agents go on working where they were. False when
    /// no other window shows the document (or windows aren't native).
    pub(crate) fn queue_for_window(&mut self, document: u64, req: &Value) -> bool {
        if !self.windows.native {
            return false;
        }
        let Some(key) = self.windows.of_doc(document).filter(|&k| k != self.windows.shown()) else { return false };
        if let Some(w) = self.windows.get_mut(key) {
            w.requests.push(req.clone());
        }
        if let Some(ctx) = &self.ctx {
            ctx.request_repaint_of(self.windows.viewport(ctx, key).unwrap_or(ViewportId::ROOT));
        }
        true
    }

    /// View › Window › Switch Windows' entries and the window titles, built from the windows as
    /// they are now.
    fn window_menu(&self) -> WindowMenu {
        let docs = self.session.documents();
        WindowMenu::new(&self.windows.list, |_, w| match docs.iter().find(|d| d.id == w.doc) {
            Some(d) => Document { key: w.doc, name: documents::display_title(d), dirty: d.dirty },
            None => Document { key: w.doc, name: String::new(), dirty: false },
        })
    }

    /// View › Window › Switch Windows with native windows: every window by its title (two
    /// windows on one document as `Name:1`, `Name:2`) with its key, the active one marked,
    /// unsaved ones with the title bar's dot. Choosing one brings it to the front
    /// ([`WordApp::show_window`]).
    pub(crate) fn switch_windows_entries(&self) -> Vec<(u64, String, bool)> {
        let shown = self.windows.shown;
        self.window_menu().entries().iter().map(|e| (e.id.get(), format!("{}{}", e.title, if e.dirty { " •" } else { "" }), e.id == shown)).collect()
    }

    /// Bring window `key` to the front and make it the active one, with its document.
    pub(crate) fn show_window(&mut self, key: u64) {
        if self.enter_window(key) {
            self.focus_window(key);
        }
    }

    /// The drawn window's title: its document's name as View › Window › Switch Windows gives it.
    pub(crate) fn window_title(&self) -> String {
        if !self.has_document() {
            return crate::os_window::name_for(crate::os_window::identity()).to_string();
        }
        let name = self.window_menu().title(self.windows.shown).map(str::to_string).unwrap_or_else(|| self.title_stem());
        title(&name, self.session.dirty)
    }

    /// The title of window `id` as `menu` gives it; `WordCraft` for a window with no document.
    fn title_in(menu: &WindowMenu, id: WindowId) -> String {
        match menu.get(id).filter(|e| !e.title.is_empty()) {
            Some(e) => title(&e.title, e.dirty),
            None => crate::os_window::name_for(crate::os_window::identity()).to_string(),
        }
    }

    /// Where a window opening now cascades from: the outer rect of the window focused before it
    /// that has reported one, moved one step. `None` where no window reports its place (the web,
    /// an embedded shell); the overlay places the window then.
    fn cascade_from(&self, ui: &egui::Ui, new: WindowId, step: f32) -> Option<egui::Rect> {
        let host = WindowHost::of(ui.ctx());
        let previous =
            self.windows.list.recent().filter(|&id| id != new).find_map(|id| host.facts(self.windows.viewport_of(ui.ctx(), id)?)?.outer)?;
        Some(DocumentWindow::cascaded(ui, previous, previous.size(), step))
    }

    /// Draw every window (see the module documentation): the root entry in the root viewport,
    /// every other one in its [`DocumentWindow`].
    pub(crate) fn windows_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.prune_windows();
        self.settle_windows();
        // Where OS windows can't open (egui embeds them in the root: tests, `ui_shot`; the web) the
        // active window is shown alone: every window would draw the same widgets in one viewport.
        if !WindowHost::of(&ctx).opens_windows() {
            let active = self.windows.list.active().unwrap_or(self.windows.shown);
            self.reconcile_single_window_close(active.get());
            self.draw_entry(ui, active.get());
            self.after_windows();
            return;
        }
        if !self.windows.windowless_trial {
            let raise_root = self.windows.list.get_mut(self.windows.root).is_some_and(|w| std::mem::take(&mut w.raise));
            if raise_root {
                WindowHost::of(&ctx).act(ViewportId::ROOT, WindowAction::Focus);
            }
            self.draw_entry(ui, self.windows.root.get());
            // The root window gaining OS focus makes its entry the active one, as a child's `focus_gained` does.
            let root_focused = WindowHost::of(&ctx).facts(ViewportId::ROOT).is_some_and(|facts| facts.focused);
            if root_focused && !std::mem::replace(&mut self.windows.root_focused, root_focused) {
                self.windows.list.focus(self.windows.root);
            }
            self.windows.root_focused = root_focused;
        }
        let menu = self.window_menu();
        let step = StyleCx::with_root(&ctx, |cx| cx.tokens.size.window.cascade);
        let ids: Vec<WindowId> = self.windows.list.ids().filter(|&id| self.windows.windowless_trial || id != self.windows.root).collect();
        let mut closes = Vec::new();
        let mut rejected = Vec::new();
        for id in ids {
            let Some(w) = self.windows.list.get_mut(id) else { continue };
            if w.mount == NativeMount::Rejected {
                continue;
            }
            let (raise, place) = (std::mem::take(&mut w.raise), std::mem::take(&mut w.place));
            let mut window = DocumentWindow::new(Self::title_in(&menu, id))
                .id(w.container_id(id))
                .overlay(|overlay| overlay.size_limits(SizeLimits::at_least(MIN_SIZE)));
            if raise {
                window = window.raise();
            }
            if place && let Some(rect) = self.cascade_from(ui, id, step) {
                window = window.first_placed(rect);
            }
            let shown = if self.windows.windowless_trial {
                match window.try_show(ui, |ui, cx| self.draw_window(ui, cx, id)) {
                    Ok(shown) => shown,
                    Err(_) => {
                        if let Some(w) = self.windows.list.get_mut(id) {
                            w.mount = NativeMount::Rejected;
                            rejected.push(id);
                        }
                        #[cfg(not(target_arch = "wasm32"))]
                        self.cancel_windowless_save_as_for_mount_failure(&ctx, id.get());
                        continue;
                    }
                }
            } else {
                window.show(ui, |ui, cx| self.draw_window(ui, cx, id))
            };
            if self.windows.windowless_trial
                && shown.inner.is_some()
                && let Some(w) = self.windows.list.get_mut(id)
            {
                w.mount = NativeMount::Attached;
            }
            let out = shown.output;
            if out.focus_gained {
                self.windows.list.focus(id);
            }
            if out.close_requested.is_some() {
                closes.push(id);
            }
        }
        self.recover_rejected_mounts(&rejected, &ctx);
        self.window_events(&closes, &ctx);
        self.after_windows();
    }

    /// Quit cannot ask about a draft while every view of it lacks a native surface.
    pub(crate) fn rejected_draft_blocks_quit(&mut self) -> Option<String> {
        self.report_unavailable_draft(None)
    }

    /// Closing a document or its view must not retire the last surface if another unsaved
    /// document may still be inaccessible. The user can retry its view first.
    pub(crate) fn rejected_draft_blocks_last_surface_close(&mut self) -> Option<String> {
        let shown = self.windows.shown;
        if !self.windows.windowless_trial
            || self.windows.list.get(shown).is_none_or(|w| w.mount != NativeMount::Attached)
            || self.windows.list.iter().any(|(id, w)| id != shown && w.mount == NativeMount::Attached)
        {
            return None;
        }
        self.report_unavailable_draft(Some(shown))
    }

    fn report_unavailable_draft(&mut self, without: Option<WindowId>) -> Option<String> {
        if !self.windows.windowless_trial {
            return None;
        }
        let blocked = self.windows.list.iter().any(|(_, window)| {
            window.mount != NativeMount::Attached
                && (window.mount_attempt > 0 || window.mount == NativeMount::Rejected)
                && (self.document_unsaved_by_id(window.doc) || self.document_has_comment_drafts(window.doc))
                && !self.windows.list.iter().any(|(id, other)| Some(id) != without && other.doc == window.doc && other.mount == NativeMount::Attached)
        });
        if !blocked {
            return None;
        }
        let message = tl!("An unsaved document's window did not open. Use View > Switch Windows to retry before closing.").to_string();
        self.status_long(message.clone());
        if let Some(ctx) = &self.ctx {
            ctx.request_repaint_of(ViewportId::ROOT);
        }
        Some(message)
    }

    /// Stop declaring failed surfaces without closing their documents or taking down other windows.
    fn recover_rejected_mounts(&mut self, rejected: &[WindowId], ctx: &egui::Context) {
        if rejected.is_empty() {
            return;
        }
        for id in rejected {
            log::warn!("native document window {} could not be opened", id.get());
        }
        if self.closing.as_ref().is_some_and(|c| rejected.iter().any(|id| id.get() == c.window)) {
            // Its dialog cannot be answered. End the close operation without deciding for the user.
            self.cancel_closing();
        }
        let survivor = self
            .windows
            .list
            .recent()
            .find(|&id| self.windows.list.get(id).is_some_and(|w| w.mount == NativeMount::Attached && self.session.is_open(w.doc)));
        if let Some(survivor) = survivor {
            self.enter_window(survivor.get());
            self.windows.list.focus(survivor);
            self.status_long(tl!("A document window could not open. Use View > Switch Windows to try again."));
        } else if self.window_count() == 0 {
            // All native declarations failed. A clean startup can exit normally rather than wait
            // on an invisible window; never discard work that automation has already changed.
            if self.has_unsaved_documents() {
                log::error!("no native document window opened; WordCraft is keeping unsaved documents open");
            } else {
                log::error!("no native document window opened; restart WordCraft without the windowless trial");
                self.quit();
            }
        }
        ctx.request_repaint();
    }

    /// After the frame's drawing: windows opened or closed meanwhile settle, and the active
    /// window's state comes back.
    fn after_windows(&mut self) {
        self.prune_windows();
        self.settle_windows();
        if let Some(active) = self.windows.list.active().map(WindowId::get) {
            self.enter_window(active);
            self.session.windows.current = Some(active);
            if self.session.windows.available {
                self.session.windows.others = self
                    .switch_windows_entries()
                    .into_iter()
                    .filter(|(k, ..)| *k != active)
                    .map(|(id, title, _)| OtherWindow { id, title })
                    .collect();
            }
        }
    }

    /// Draw window `id` into its [`DocumentWindow`]'s body.
    fn draw_window(&mut self, ui: &mut egui::Ui, _cx: &mut BodyCx<'_>, id: WindowId) {
        self.draw_entry(ui, id.get());
    }

    /// Draw window `key`: its state comes in, its queued requests run, then its own work, input
    /// and interface.
    fn draw_entry(&mut self, ui: &mut egui::Ui, key: u64) {
        if !self.enter_window(key) {
            return;
        }
        let ctx = ui.ctx().clone();
        let queued = self.windows.get_mut(key).map(|w| std::mem::take(&mut w.requests)).unwrap_or_default();
        for req in queued {
            self.handle_request(&req);
        }
        self.window_work(&ctx);
        if self.windows.shown() != key {
            return;
        }
        // `PathRow` picks filed while this window draws belong to it and its document (windowless trial).
        #[cfg(not(target_arch = "wasm32"))]
        let rows = self.enter_row_scope(&ctx);
        self.window_ui(ui);
        #[cfg(not(target_arch = "wasm32"))]
        self.leave_row_scope(rows);
        arrange::forward_scroll(self, &ctx);
    }

    /// The close requests of the windows' close buttons from this frame: File › Close in that
    /// window, which asks about unsaved changes first. The last window's close quits, which the
    /// host asks about ([`WordApp::close_requested`]).
    fn window_events(&mut self, closes: &[WindowId], ctx: &egui::Context) {
        for &id in closes {
            if self.quit_requested || !self.windows.list.contains(id) {
                continue;
            }
            if self.window_count() > 1 {
                self.close_window(id.get());
            } else if self.windows.windowless_trial && self.closing.is_none() && self.enter_window(id.get()) {
                // No native root close will follow. Quit through the existing guard, then let
                // the host's next logic pass send Close to the logical root.
                self.quit();
                ctx.request_repaint();
            }
        }
    }

    /// The close button of window `key` (not the last one): File › Close in that window, which
    /// asks about unsaved changes first.
    pub(crate) fn close_window(&mut self, key: u64) {
        if self.raise_closing().is_some() {
            return;
        }
        // Its own system file dialog may still use this window: close it once that has ended.
        #[cfg(not(target_arch = "wasm32"))]
        if self.defer_close_for_native_panel(key) {
            return;
        }
        if !self.enter_window(key) {
            return;
        }
        self.focus_window(key);
        if !self.has_document() {
            // An empty window beside others: nothing to ask about.
            let _ = self.close_shown_document();
            return;
        }
        if let Err(e) = self.run("file.close", json!({})) {
            log::warn!("closing a window: {e}");
        }
    }

    /// The id of the drawn window's own `name` in egui's memory, which every viewport shares: a
    /// search box's text, a gallery's first tile.
    pub(crate) fn window_id(&self, name: &'static str) -> egui::Id {
        egui::Id::unique(name).with(self.windows.shown())
    }
}

#[cfg(test)]
mod tests;
