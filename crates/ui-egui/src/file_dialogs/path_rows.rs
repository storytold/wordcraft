//! The windowless trial's route for the SDK `PathRow`'s own picks (Compare and Combine, Templates and Add-ins, the
//! Organizer). A `PathRow` with `.pick(..)` files its Browse request through the `Env` host itself
//! (`host.files().pick`) and keeps the ticket in its row's memory, so `WordApp::ask_file` never sees it. The `Env` host
//! comes from the frame input, one for every viewport, so in the trial the frame's host carries [`RowFiles`], an
//! app-owned wrapper over the app's own host:
//!
//! - `WordApp` sets a draw scope around each window's drawing: the logical window, the document it shows and its exact
//!   native window (viewport, mount attempt, incarnation) when it has one. Around the window's dialog run it adds the
//!   openings of its dialogs (id and open serial), read before the run: a dialog opened during a run shows only from
//!   the next pass, so every dialog that runs is in it.
//! - A pick is bound when it is filed: to that scope and to the dialog running it (`overlay::running_dialog`) at the
//!   serial of that opening. It is staged under a ticket of the wrapper's own numbering.
//! - After the owner's drawing, `WordApp::admit_row_picks` hands it to the owned route (`push_owned_pick`, the one
//!   admission point), which pins the native window and launches the system dialog only there, under its lease.
//! - The settled answer is posted here under the row's exact ticket. The row takes it only from a drawing of the same
//!   window, document, native window and dialog opening; otherwise it is dropped. A pick whose window, document,
//!   native window or dialog goes before then is cancelled by the route and posts nothing.
//!
//! A pick filed outside any window's drawing, or from a dialog whose opening cannot be told apart, answers Cancelled at
//! once: nothing launches without an exact owner. Every other file-service call goes straight to the app's own host,
//! and outside the trial the frame gets that host unchanged.

use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use craft::host::{FileError, Files, Host, PendingPick, PickId, PickRequest, Picked, WriteIntent};
use craft::ui::dialog::DialogId;

use super::{AfterPick, Asked, NativeOwner, PickEnd};
use crate::WordApp;

/// The wrapper's tickets have this bit set; the app's own service counts up from 1 and never reaches it, so every
/// ticket names one side.
const ROW_TICKETS: u64 = 1 << 63;

/// Answers kept for picks filed outside any window's drawing (each answered Cancelled at once) until their row takes
/// them; the oldest goes first.
const MAX_OWNERLESS: usize = 4;

/// Answers kept for one window's rows until they take them: the newest for each dialog opening, and at most this many
/// in all; the oldest goes first.
const MAX_PER_WINDOW: usize = 2;

/// The logical window being drawn and the document it shows: who a row pick belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct RowOwner {
    pub(crate) window: u64,
    pub(crate) document: u64,
}

/// The exact native window a window draws in: viewport, mount attempt and incarnation. `None` while it has none the
/// desktop can name (still mounting, or no window lookup).
pub(crate) type RowSurface = Option<(egui::ViewportId, u64, NonZeroU64)>;

/// The dialog opening a row pick was filed from on its owner's host: its id and that opening's serial. `None` for a
/// row outside any hosted dialog.
pub(crate) type RowForm = Option<(DialogId, u64)>;

/// Where an owned row pick's answer goes: the row's ticket, the dialog opening it was filed from, and the native
/// window its owner drew in then.
#[derive(Clone, Copy)]
pub(crate) struct RowTarget {
    pub(crate) id: PickId,
    pub(crate) form: RowForm,
    pub(crate) surface: RowSurface,
}

/// A window's drawing, while it runs.
#[derive(Clone)]
struct Scope {
    owner: RowOwner,
    surface: RowSurface,
    ctx: egui::Context,
    /// The window's dialog openings, read right before its dialog run; empty outside the run.
    forms: Vec<(DialogId, u64)>,
}

impl Scope {
    /// The opening of the dialog running now, as the scope knows it. `Ok(None)` outside any hosted dialog; `Err`
    /// when the dialog running is not one opening of this window's host (two openings of one id, or another host).
    fn running_form(&self) -> Result<RowForm, ()> {
        let Some(id) = craft::ui::runtime::overlay::running_dialog(&self.ctx) else { return Ok(None) };
        let mut openings = self.forms.iter().filter(|(open, _)| *open == id);
        match (openings.next(), openings.next()) {
            (Some(&opening), None) => Ok(Some(opening)),
            _ => Err(()),
        }
    }
}

/// A row pick filed in a window's drawing, not yet handed to the owned route.
pub(crate) struct Staged {
    pub(crate) id: PickId,
    pub(crate) owner: RowOwner,
    pub(crate) form: RowForm,
    pub(crate) surface: RowSurface,
    pub(crate) request: PickRequest,
}

/// An answer waiting for its row.
struct Answer {
    id: PickId,
    owner: Option<RowOwner>,
    form: RowForm,
    surface: RowSurface,
    picked: Picked,
}

#[derive(Default)]
struct RowState {
    /// The window being drawn, while it is.
    scope: Option<Scope>,
    next: u64,
    /// At most one per window: a second Browse in the same drawing answers Cancelled.
    staged: Vec<Staged>,
    /// At most [`MAX_PER_WINDOW`] per owner window, and [`MAX_OWNERLESS`] without one.
    answers: Vec<Answer>,
    /// Row tickets forgotten after they were handed to the owned route; that route cancels them.
    forgotten: Vec<PickId>,
}

impl RowState {
    /// Post `picked` for ticket `id`. An older answer for the same window and dialog opening is dropped (its row has
    /// either taken it already or is no longer shown), and the bounds above hold.
    fn post(&mut self, id: PickId, owner: Option<RowOwner>, form: RowForm, surface: RowSurface, picked: Picked) {
        if owner.is_some() {
            self.answers.retain(|a| a.owner != owner || a.form != form);
        }
        let window = owner.map(|o| o.window);
        let same = |a: &Answer| a.owner.map(|o| o.window) == window;
        let bound = if owner.is_some() { MAX_PER_WINDOW } else { MAX_OWNERLESS };
        while self.answers.iter().filter(|a| same(a)).count() >= bound
            && let Some(at) = self.answers.iter().position(same)
        {
            self.answers.remove(at);
        }
        self.answers.push(Answer { id, owner, form, surface, picked });
    }
}

/// The state the router and the wrapper share. Kept in `OwnedPicks`, app-wide, so a window swap never moves it.
#[derive(Clone, Default)]
pub(crate) struct RowRoute(Arc<Mutex<RowState>>);

/// What [`WordApp::enter_row_scope`] replaced, for [`WordApp::leave_row_scope`] to put back.
pub(crate) struct Entered {
    window: u64,
    previous: Option<Scope>,
}

impl RowRoute {
    fn lock(&self) -> MutexGuard<'_, RowState> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether window `window` has a row pick staged and not yet handed to the owned route.
    pub(crate) fn staged_for(&self, window: u64) -> bool {
        self.lock().staged.iter().any(|s| s.owner.window == window)
    }

    /// The staged picks, `window`'s only when given, in filing order.
    fn take_staged(&self, window: Option<u64>) -> Vec<Staged> {
        let mut state = self.lock();
        let (taken, kept): (Vec<Staged>, Vec<Staged>) =
            std::mem::take(&mut state.staged).into_iter().partition(|s| window.is_none_or(|w| s.owner.window == w));
        state.staged = kept;
        taken
    }

    /// Post the answer of row ticket `id`.
    fn answer(&self, id: PickId, owner: RowOwner, form: RowForm, surface: RowSurface, picked: Picked) {
        self.lock().post(id, Some(owner), form, surface, picked);
    }

    /// Drop the answers whose owner window, document or dialog opening `live` says is gone, Cancelled ones included.
    fn prune(&self, mut live: impl FnMut(RowOwner, RowForm) -> bool) {
        self.lock().answers.retain(|a| a.owner.is_none_or(|owner| live(owner, a.form)));
    }
}

/// Whether `id` is one of the wrapper's tickets.
pub(crate) fn is_row_ticket(id: PickId) -> bool {
    id.0 & ROW_TICKETS != 0
}

/// The frame host's file service in the windowless trial: row picks go to the owned route, everything else to the app's
/// own host's service.
pub(crate) struct RowFiles {
    inner: Arc<Host>,
    route: RowRoute,
}

impl RowFiles {
    pub(crate) fn new(inner: Arc<Host>, route: RowRoute) -> Self {
        RowFiles { inner, route }
    }
}

impl Files for RowFiles {
    fn pick(&self, request: PickRequest) -> PickId {
        let mut state = self.route.lock();
        state.next += 1;
        let id = PickId(ROW_TICKETS | state.next);
        let Some(scope) = state.scope.clone() else {
            log::warn!("a file pick was filed outside any window's drawing; nothing opens for it ({request:?})");
            state.post(id, None, None, None, Picked::Cancelled);
            return id;
        };
        let (owner, surface) = (scope.owner, scope.surface);
        match scope.running_form() {
            Err(()) => {
                // Not one opening of this window's dialogs: no exact owner to bind to, and no answer can reach it.
                log::warn!("a file pick was filed from a dialog WordCraft cannot tell apart; nothing opens for it ({request:?})");
            }
            // One pick per window: the route admits the first; this one answers Cancelled to its own row.
            Ok(form) if state.staged.iter().any(|s| s.owner.window == owner.window) => state.post(id, Some(owner), form, surface, Picked::Cancelled),
            Ok(form) => state.staged.push(Staged { id, owner, form, surface, request }),
        }
        id
    }

    fn take_answer(&self, id: PickId) -> Option<Picked> {
        if !is_row_ticket(id) {
            return self.inner.files().take_answer(id);
        }
        let mut state = self.route.lock();
        let at = state.answers.iter().position(|a| a.id == id)?;
        let answer = state.answers.remove(at);
        let Some(owner) = answer.owner else { return Some(answer.picked) };
        // Read only from a drawing of the window, document, native window and dialog opening it was filed from; a row
        // reading it anywhere else (its window detached or remounted since, say) gets nothing, and the answer is gone.
        let current = state
            .scope
            .as_ref()
            .is_some_and(|scope| scope.owner == owner && scope.surface == answer.surface && scope.running_form() == Ok(answer.form));
        if current {
            Some(answer.picked)
        } else {
            log::debug!("dropped a file pick's answer read outside the drawing it was filed from");
            None
        }
    }

    fn forget(&self, id: PickId) {
        if !is_row_ticket(id) {
            self.inner.files().forget(id);
            return;
        }
        let mut state = self.route.lock();
        let staged = state.staged.len();
        state.staged.retain(|s| s.id != id);
        let answered = state.answers.len();
        state.answers.retain(|a| a.id != id);
        if state.staged.len() == staged && state.answers.len() == answered {
            // Neither staged nor answered: it may be with the owned route, which cancels it.
            state.forgotten.push(id);
        }
    }

    fn pending_pick(&self) -> Option<PendingPick> {
        self.inner.files().pending_pick()
    }

    fn read_metadata(&self, path: &Path) -> Result<(bool, u64), FileError> {
        self.inner.files().read_metadata(path)
    }

    fn read(&self, path: &Path) -> Result<Vec<u8>, FileError> {
        self.inner.files().read(path)
    }

    fn write(&self, path: &Path, bytes: &[u8], intent: WriteIntent) -> Result<bool, FileError> {
        self.inner.files().write(path, bytes, intent)
    }

    fn exists(&self, path: &Path) -> bool {
        self.inner.files().exists(path)
    }

    fn last_folder(&self, purpose: &str) -> Option<PathBuf> {
        self.inner.files().last_folder(purpose)
    }

    fn save(&self, request: PickRequest, bytes: Vec<u8>) -> PickId {
        self.inner.files().save(request, bytes)
    }

    fn can_pick(&self) -> bool {
        self.inner.files().can_pick()
    }

    fn browser_saves(&self) -> bool {
        self.inner.files().browser_saves()
    }

    fn saves_to_page(&self) -> bool {
        self.inner.files().saves_to_page()
    }

    fn answer_next(&self, picked: Picked) -> Result<(), FileError> {
        self.inner.files().answer_next(picked)
    }
}

impl WordApp {
    /// The host the frame hands every viewport's `Env`. In the windowless trial it carries [`RowFiles`] over the app's
    /// own host, built again only when that host is (a language change); otherwise the app's own host, unchanged.
    pub(crate) fn frame_host(&mut self) -> Arc<Host> {
        if !self.windows.windowless_trial() {
            return self.host.clone();
        }
        let generation = self.host.generation();
        if let Some((built, host)) = &self.owned_picks.env_host
            && *built == generation
        {
            return host.clone();
        }
        let files = RowFiles::new(self.host.clone(), self.owned_picks.rows.clone());
        let host = Arc::new(self.host.with_files(Arc::new(files)));
        self.owned_picks.env_host = Some((generation, host.clone()));
        host
    }

    /// The exact native window window `window` showing `document` draws in now, from the desktop's lookup.
    fn row_surface(&self, ctx: &egui::Context, window: u64, document: u64) -> RowSurface {
        match self.pick_owner_surface(ctx, window, document) {
            crate::windows::OwnerSurface::Attached { viewport, attempt } => {
                self.live_native_owner(viewport, attempt).map(|native| (native.viewport, native.attempt, native.incarnation))
            }
            _ => None,
        }
    }

    /// Start drawing the shown window: `PathRow` picks filed until [`leave_row_scope`](Self::leave_row_scope) belong
    /// to it, the document it shows and the native window it draws in now. `None` outside the trial, where nothing
    /// changes.
    pub(crate) fn enter_row_scope(&mut self, ctx: &egui::Context) -> Option<Entered> {
        if !self.windows.windowless_trial() {
            return None;
        }
        let owner = RowOwner { window: self.windows.shown(), document: self.shown_document };
        let surface = self.row_surface(ctx, owner.window, owner.document);
        let scope = Scope { owner, surface, ctx: ctx.clone(), forms: Vec::new() };
        let previous = self.owned_picks.rows.lock().scope.replace(scope);
        Some(Entered { window: owner.window, previous })
    }

    /// End the drawing [`enter_row_scope`](Self::enter_row_scope) began, putting back the scope it replaced (a nested
    /// drawing's caller's, else none), then hand that window's picks to the owned route. Runs however the drawing
    /// ended, also when it brought another window's state in.
    pub(crate) fn leave_row_scope(&mut self, entered: Option<Entered>) {
        let Some(Entered { window, previous }) = entered else { return };
        self.owned_picks.rows.lock().scope = previous;
        self.admit_row_picks(Some(window));
    }

    /// Right before the drawn window's dialog run: its dialog openings, so a pick filed in the run is bound to the
    /// exact opening running it. Every dialog the run shows is open before it starts.
    pub(crate) fn begin_row_forms(&mut self) {
        if !self.windows.windowless_trial() {
            return;
        }
        let forms: Vec<(DialogId, u64)> =
            self.dialog_host.open_dialogs().iter().filter_map(|dialog| Some((dialog.id, self.dialog_host.open_serial(dialog.id)?))).collect();
        if let Some(scope) = self.owned_picks.rows.lock().scope.as_mut() {
            scope.forms = forms;
        }
    }

    /// Right after the drawn window's dialog run: a pick filed after it is outside every dialog.
    pub(crate) fn end_row_forms(&mut self) {
        if !self.windows.windowless_trial() {
            return;
        }
        if let Some(scope) = self.owned_picks.rows.lock().scope.as_mut() {
            scope.forms.clear();
        }
    }

    /// Hand staged `PathRow` picks (`window`'s, or every window's) to the owned route, bound to the window, document,
    /// native window and dialog opening they were filed from. A pick whose window no longer stands so, or whose
    /// window already has a pick, answers its row Cancelled. Then cancel forgotten row tickets and drop answers whose
    /// window, document or dialog opening is gone.
    pub(crate) fn admit_row_picks(&mut self, window: Option<u64>) {
        let rows = self.owned_picks.rows.clone();
        let ctx = self.ctx.clone().unwrap_or_default();
        for Staged { id, owner, form, surface, request } in rows.take_staged(window) {
            let current = self.row_form_live(owner.window, owner.document, form)
                && (surface.is_none() || self.row_surface(&ctx, owner.window, owner.document) == surface);
            if !current {
                self.status(tl!("The document window for this file dialog changed. Try again."));
                rows.answer(id, owner, form, surface, Picked::Cancelled);
                continue;
            }
            let target = RowTarget { id, form, surface };
            // Busy (the window has a pick) says so in its status line.
            if let Asked::Busy = self.push_owned_pick(owner.window, owner.document, request, AfterPick::Row(target)) {
                rows.answer(id, owner, form, surface, Picked::Cancelled);
            }
        }
        let forgotten = std::mem::take(&mut rows.lock().forgotten);
        if !forgotten.is_empty() {
            let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.owned_picks.jobs)
                .into_iter()
                .partition(|job| matches!(&job.after, AfterPick::Row(row) if forgotten.contains(&row.id)));
            self.owned_picks.jobs = kept;
            for job in gone {
                self.cancel_owned_pick(&ctx, job, PickEnd::Forgotten);
            }
        }
        rows.prune(|owner, form| self.row_form_live(owner.window, owner.document, form));
    }

    /// Whether window `window` still shows open `document` and, for a pick filed from a dialog, that same opening of it
    /// is still open on the window's own host (a closed and reopened dialog is another opening).
    pub(crate) fn row_form_live(&self, window: u64, document: u64, form: RowForm) -> bool {
        self.window_shows_document(window, document)
            && form.is_none_or(|(id, serial)| self.window_dialog_host(window).is_some_and(|host| host.open_serial(id) == Some(serial)))
    }

    /// Tell a row its pick will not open (the window's close or quit prompt took its place): Cancelled under its
    /// ticket, bound as it was filed, so only that row reads it.
    pub(super) fn cancel_row_pick(&mut self, window: u64, document: u64, row: RowTarget) {
        self.owned_picks.rows.answer(row.id, RowOwner { window, document }, row.form, row.surface, Picked::Cancelled);
    }

    /// Post a settled row pick's answer under its exact ticket, bound to the native window it was pinned to (or, for
    /// an owner that had none at filing, the one it has now); its row takes it on the owner's next draw. A system
    /// dialog that could not show, or failed, says so in the owner window.
    pub(super) fn settle_row_pick(
        &mut self,
        window: u64,
        document: u64,
        row: RowTarget,
        pin: Option<NativeOwner>,
        picked: Picked,
    ) -> serde_json::Value {
        let note = match &picked {
            Picked::Unavailable(cause) => Some(craft::dialogs::ui::UnavailableWords::default().sentence(cause)),
            Picked::Failed(reason) => Some(reason.clone()),
            _ => None,
        };
        if let Some(note) = note {
            let previous = self.windows.shown();
            if self.enter_window(window) {
                self.status(note);
                self.enter_window(previous);
            }
        }
        let ctx = self.ctx.clone().unwrap_or_default();
        let surface = pin
            .map(|native| (native.viewport, native.attempt, native.incarnation))
            .or(row.surface)
            .or_else(|| self.row_surface(&ctx, window, document));
        let cancelled = picked.first_path().is_none();
        self.owned_picks.rows.answer(row.id, RowOwner { window, document }, row.form, surface, picked);
        // The owner draws in its own viewport; every viewport is asked, as the owner's is not known here.
        ctx.request_repaint();
        serde_json::json!({"cancelled": cancelled})
    }
}

#[cfg(test)]
mod tests;
