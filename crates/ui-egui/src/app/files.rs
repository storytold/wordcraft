use craft::host::{PickId, Picked};
use craft::platform::open::{DroppedFile, Intake};
use craft::quit::{CloseAnswer, CloseGuard, CloseScope, GuardStep};
use craft::ui::dialog::{DialogId, DialogResult, HostedUnsavedChangesDialog, UnsavedChangesDialog};
use craft::ui::shell::embed::CloseDecision;

use crate::{SaveState, save_state};

use super::{AutoSaveBlock, PromptSave, Session, Value, WordApp, file_dialogs, i18n, json, keeps_everything, panes, printing};

/// The close operation in progress: the unsaved-changes guard, the command it holds back and the
/// prompt it has open.
pub(crate) struct Closing {
    /// Decides, one document at a time, what the operation does next.
    pub guard: CloseGuard<u64>,
    /// The window owning the current prompt. Quit advances the guard before installing its
    /// next prompt, so keep that prompt's document binding separately.
    pub window: u64,
    pub document: u64,
    /// The command that runs once every document is answered (a quit sets `quit_requested` instead).
    pub then: String,
    /// The held-back command's parameters; Don't Save adds `force` for a close.
    pub params: Value,
    /// The open Save Changes prompt, when the guard waits for an answer.
    pub prompt: Option<DialogId>,
}

impl WordApp {
    /// Answer the Save Changes prompt of the running close operation: Save (through Save As for a
    /// new document) and carry on, carry on without saving, or cancel. A cancelled Save As cancels.
    pub(crate) fn answer_save_changes(&mut self, answer: CloseAnswer) -> Result<Value, String> {
        self.apply_close_answer(answer, false)
    }

    /// Feed one answer to the guard and do what it says next. `all` is the prompt's "Apply to All".
    fn apply_close_answer(&mut self, answer: CloseAnswer, all: bool) -> Result<Value, String> {
        let Some((window, document)) = self.closing.as_ref().map(|c| (c.window, c.document)) else {
            return Err("no Save Changes prompt is open".into());
        };
        if !self.activate_close_owner(window, document) {
            self.cancel_closing();
            return Err("the document the prompt asked about has been replaced".into());
        }
        if let Some(id) = self.closing.as_mut().and_then(|c| c.prompt.take()) {
            self.close_prompt(window, id);
        }
        let step = self.with_guard(|g| if all { g.answer_all(answer) } else { g.answer(answer) });
        let result = self.drive_guard(step, None);
        if let Some(active) = self.windows.active() {
            self.enter_window(active);
        }
        result
    }

    /// Start a close operation over `documents` (asked in this order) that ends by running `then`
    /// (or, for a quit, by quitting), and ask about the first one.
    pub(crate) fn begin_closing(&mut self, scope: CloseScope, documents: Vec<u64>, then: String, params: Value) -> Result<Value, String> {
        if let Some(result) = self.raise_closing() {
            return Ok(result);
        }
        let guard = CloseGuard::new(scope, documents);
        let step = guard.current().copied().map_or(GuardStep::Finished, GuardStep::Ask);
        self.closing = Some(Closing { guard, then, params, prompt: None, window: self.windows.shown(), document: self.session.document_id() });
        self.drive_guard(step, None)
    }

    /// Run the guard's steps until one has to wait (a prompt, a picker) or the operation ends.
    /// `reason` is why the last save failed; the prompt that comes back shows it.
    fn drive_guard(&mut self, mut step: GuardStep<u64>, mut reason: Option<String>) -> Result<Value, String> {
        loop {
            match step {
                GuardStep::Ask(doc) => return self.ask_prompt(doc, reason.take()),
                GuardStep::Cancelled => {
                    self.cancel_closing();
                    return Ok(json!({"done": false}));
                }
                GuardStep::Finished => return self.finish_closing(),
                GuardStep::Discard(doc) => {
                    self.discard_for_guard(doc);
                    step = self.with_guard(|g| g.discarded());
                    self.sync_document();
                }
                GuardStep::Save(doc) => {
                    if let Err(e) = self.show_guard_document(doc) {
                        self.cancel_closing();
                        return Err(e);
                    }
                    if let Some(comment) = panes::resolved_comment_draft(self)
                        && let Err(error) = panes::commit_comment(self, comment)
                    {
                        // Save cannot write the draft. Leave the window open so the comment can be reopened.
                        self.cancel_closing();
                        return Err(error);
                    }
                    // A new document or an import-only Word file: ask where through Save As. The
                    // guard goes on once that has saved, on a later frame (#94).
                    if (self.session.path.is_none() || self.legacy_word_path()) && !self.browser_saves() {
                        return match self.save_as(file_dialogs::AfterSave::Closing) {
                            // PLAN: assumed `AfterSave::Closing` (no fields: the state is `WordApp::closing`)
                            file_dialogs::Asked::Done(r) => r,
                            file_dialogs::Asked::Pending => Ok(json!({"pending": "saveAs"})),
                            file_dialogs::Asked::Busy => {
                                self.cancel_closing();
                                Ok(json!({"done": false}))
                            }
                        };
                    }
                    match self.save_for_prompt() {
                        Ok(PromptSave::Saved) => step = self.with_guard(|g| g.saved()),
                        Ok(PromptSave::NotSaved) => {
                            self.cancel_closing();
                            return Ok(json!({"done": false}));
                        }
                        // The browser's picker finishes later: `settle_saves` carries on (#1315).
                        Ok(PromptSave::Later) => {
                            self.status(tl!("Waiting for the save to finish…"));
                            return Ok(json!({"pending": "save"}));
                        }
                        Err(error) => return Err(self.save_failed(&error)),
                    }
                }
            }
        }
    }

    /// Run the guard on the shown window's behalf: `Cancelled` when no operation is running.
    fn with_guard(&mut self, f: impl FnOnce(&mut CloseGuard<u64>) -> GuardStep<u64>) -> GuardStep<u64> {
        match self.closing.as_mut() {
            Some(closing) => f(&mut closing.guard),
            None => GuardStep::Cancelled,
        }
    }

    fn show_guard_document(&mut self, doc: u64) -> Result<(), String> {
        if let Some(window) = self.closing.as_ref().filter(|c| c.document == doc).map(|c| c.window) {
            if !self.activate_close_owner(window, doc) {
                return Err("the document the prompt asked about has been replaced".into());
            }
            self.focus_window(window);
            Ok(())
        } else if doc == self.session.document_id() {
            Ok(())
        } else {
            self.show_document(doc)
        }
    }

    /// Show `doc` and open its Save Changes prompt, with `reason` under the message when the last
    /// save of it failed.
    fn ask_prompt(&mut self, doc: u64, reason: Option<String>) -> Result<Value, String> {
        if let Err(e) = self.show_guard_document(doc) {
            self.cancel_closing();
            return Err(e);
        }
        let Some((scope, remaining)) = self.closing.as_ref().map(|c| (c.guard.scope(), c.guard.remaining())) else {
            return Ok(json!({"done": false}));
        };
        let mut dialog = UnsavedChangesDialog::new(scope, self.prompt_name()).remaining(remaining);
        if let Some(reason) = reason {
            dialog = dialog.reason(reason);
        }
        // PLAN: assumed `WordApp::dialog_host: DialogHost`, the shown window's
        let id = self.dialog_host.open(HostedUnsavedChangesDialog::new(dialog));
        if let Some(closing) = self.closing.as_mut() {
            closing.prompt = Some(id);
            closing.window = self.windows.shown();
            closing.document = doc;
        }
        Ok(json!({"pending": "saveChanges"}))
    }

    /// Don't Save for `doc`. A quit closes it now (the last document stays until the app exits, with
    /// its recovery copy dropped); a close passes `force` to the held-back command.
    fn discard_for_guard(&mut self, doc: u64) {
        let Some(scope) = self.closing.as_ref().map(|c| c.guard.scope()) else { return };
        if scope == CloseScope::Quit {
            let _ = self.show_guard_document(doc);
            if self.session.documents().len() <= 1 {
                self.session.discard_recovery_copy();
            } else {
                let _ = self.session.close_document(doc);
            }
        } else if let Some(closing) = self.closing.as_mut() {
            match closing.params.as_object_mut() {
                Some(p) => {
                    p.insert("force".into(), json!(true));
                }
                None => closing.params = json!({"force": true}),
            }
        }
    }

    /// Every document is answered: quit, or run the held-back command.
    fn finish_closing(&mut self) -> Result<Value, String> {
        let Some(closing) = self.closing.take() else { return Ok(json!({"done": false})) };
        if closing.guard.scope() == CloseScope::Quit {
            self.quit_requested = true;
            return Ok(json!({"quit": true}));
        }
        if !self.activate_close_owner(closing.window, closing.document) {
            return Err("the document the prompt asked about has been replaced".into());
        }
        self.execute_held_back(&closing.then, closing.params).map(|r| json!({"done": true, "result": r}))
    }

    /// Activate the recorded owner, never an arbitrary view of the same document.
    fn activate_close_owner(&mut self, window: u64, document: u64) -> bool {
        if !self.session.is_open(document) || !self.window_has_document(window, document) {
            return false;
        }
        // A caller may have switched the session before following it in the window state.
        self.enter_window(window) && self.session.switch_document(document).is_ok()
    }

    /// Consume a repeated close and raise its prompt when its owner still exists. `None`
    /// permits a new close; either existing outcome consumes this request, so cancelling an
    /// obsolete operation cannot close an unrelated window or report that it is still pending.
    pub(crate) fn raise_closing(&mut self) -> Option<Value> {
        let (window, document) = self.closing.as_ref().map(|c| (c.window, c.document))?;
        if self.activate_close_owner(window, document) {
            self.focus_window(window);
            Some(json!({"done": false, "pending": "close"}))
        } else {
            self.cancel_closing();
            Some(json!({"done": false}))
        }
    }

    /// Release obsolete guards before pruning their hosts, even if the shown document did not
    /// change. Quit can advance to its next document before syncing the one it just discarded.
    pub(crate) fn reconcile_closing(&mut self) {
        let obsolete = self.closing.as_ref().is_some_and(|c| {
            c.guard.current().is_some_and(|doc| !self.session.is_open(*doc) || (*doc == c.document && !self.window_has_document(c.window, *doc)))
        });
        if obsolete {
            self.cancel_closing();
        }
    }

    /// End the operation without running anything; its owning window's prompt closes with it.
    fn cancel_closing(&mut self) {
        let Some(closing) = self.closing.take() else { return };
        if closing.guard.scope() == CloseScope::Quit {
            self.updates_rt.drop_pending_quit();
            #[cfg(not(target_arch = "wasm32"))]
            if self.updates_rt.restart_ready {
                crate::announce::say(self, tl!("Update ready. Choose Restart to Update on the status bar.").to_string());
            }
        }
        if let Some(id) = closing.prompt {
            self.close_prompt(closing.window, id);
        }
    }

    fn close_prompt(&mut self, window: u64, id: DialogId) {
        if let Some(ctx) = &self.ctx {
            crate::dialogs::chrome::forget_nudge(ctx, id);
        }
        // Before the first frame no overlay state has been installed in a context. Remove
        // the prompt now: a deferred close by its reused id would cancel a retry instead.
        let ctx = self.ctx.clone().unwrap_or_default();
        if let Some(host) = self.window_dialog_host_mut(window) {
            host.cancel_by_id(&ctx, id);
            let _ = host.take_by_id::<HostedUnsavedChangesDialog>(id);
        }
    }

    /// An embedded/full-screen root draws only this logical window. Its old window's question
    /// must end too, rather than waiting forever in a host that no longer draws.
    pub(crate) fn reconcile_single_window_close(&mut self, window: u64) {
        if self.closing.as_ref().is_some_and(|c| c.window != window && c.guard.current() == Some(&c.document)) {
            self.cancel_closing();
        }
    }

    /// Take the answer of the open Save Changes prompt, if the user gave one. Called every frame
    /// from `logic`.
    pub(crate) fn pump_close_prompt(&mut self) {
        let Some((window, id)) = self.closing.as_ref().and_then(|c| c.prompt.map(|id| (c.window, id))) else { return };
        let Some(result) = self.window_dialog_host_mut(window).and_then(|host| host.take_by_id::<HostedUnsavedChangesDialog>(id)) else { return };
        if let Some(ctx) = self.ctx.as_ref() {
            crate::dialogs::chrome::forget_nudge(ctx, id);
        }
        if let Some(closing) = self.closing.as_mut() {
            closing.prompt = None;
        }
        let (answer, all) = match result {
            DialogResult::Ok(a) => (a.answer, a.apply_to_all),
            // Cancel, and any way of ending the prompt the framework adds: nothing is decided.
            _ => (CloseAnswer::Cancel, false),
        };
        if let Err(e) = self.apply_close_answer(answer, all) {
            self.status(e);
        }
    }

    /// Whether the window may close now, for the platform's close request: `Hold` while a close
    /// operation runs or only one window of several closes, else as [`Self::close_requested`].
    pub fn close_decision(&mut self) -> CloseDecision {
        if self.raise_closing().is_some() {
            return CloseDecision::Hold;
        }
        // Nothing is open, so nothing to ask about (also under a windowless root, whose last document window going is
        // what asks).
        if self.session.documents().is_empty() {
            return CloseDecision::Close;
        }
        // A windowless root has no window of its own: its close is a quit (the OS quit, or the last document window
        // going), never one window's close.
        if self.ctx.as_ref().is_some_and(craft::ui::runtime::windows::windowless_root) {
            return if self.close_requested() { CloseDecision::Close } else { CloseDecision::Hold };
        }
        if self.closes_a_window() {
            // The root window's close button closes that window alone (File › Close in it, which asks
            // about unsaved changes first); the framework leaves the root's window open on `Hold`, and
            // the root entry moves to the window that stays.
            let key = if self.ctx.as_ref().is_some_and(|ctx| craft::ui::runtime::windows::WindowHost::of(ctx).opens_windows()) {
                self.windows.root_key()
            } else {
                self.windows.shown()
            };
            self.close_window(key);
            CloseDecision::Hold
        } else if self.close_requested() {
            CloseDecision::Close
        } else {
            CloseDecision::Hold
        }
    }

    /// The save a close operation started through Save As ended: carry on with the guard. `result`
    /// is the save's own answer (`None` when the dialog was cancelled) and `saved` whether it wrote
    /// the document.
    pub(crate) fn continue_after_save(&mut self, result: Option<Result<Value, String>>, saved: bool) -> Result<Value, String> {
        if self.closing.is_none() {
            return Ok(json!({"done": false}));
        }
        match result {
            Some(Err(error)) => Err(self.save_failed(&error)),
            None => {
                self.cancel_closing();
                Ok(json!({"done": false}))
            }
            Some(Ok(_)) => {
                let document = self.session.document_id();
                let same = self.closing.as_ref().is_some_and(|c| c.guard.current() == Some(&document));
                if !self.safely_saved(saved) || !same {
                    self.cancel_closing();
                    return Ok(json!({"done": false}));
                }
                let step = self.with_guard(|g| g.saved());
                self.drive_guard(step, None)
            }
        }
    }

    /// Save before New/Open/Close (and the mailings that replace the document): true once the
    /// document is safely written. A save in a format that doesn't keep everything (a page
    /// image, plain text) writes a copy and leaves the document unsaved, so it doesn't count:
    /// the command is cancelled and the document stays. A save over the document's own file
    /// (a note.txt that was opened) is a save in any format (#2376). A save that fails (no permission, the
    /// file locked by another app, a missing folder) is the save's error ([`Self::save_failed`]
    /// tells the user).
    /// In the browser the save picker may write the file later ([`PromptSave::Later`], #1315).
    fn save_for_prompt(&mut self) -> Result<PromptSave, String> {
        let v = self.execute("file.save", json!({}))?;
        let saved = v.get("saved").and_then(Value::as_bool) == Some(true) || v.get("downloaded").is_some();
        if !self.safely_saved(saved) {
            return Ok(PromptSave::NotSaved);
        }
        Ok(match v.get("pendingSave").and_then(Value::as_u64) {
            Some(_) => PromptSave::Later,
            None => PromptSave::Saved,
        })
    }

    /// Web: a save of this document is still in the browser's picker (#1315). The document
    /// looks saved, but nothing is written yet, so New/Open ask first.
    pub(crate) fn save_unconfirmed(&self) -> bool {
        let document = self.session.document_id();
        self.saves_in_flight.iter().any(|s| s.marked_saved && s.document == document)
    }

    /// Whether the shown document has work that isn't saved yet: changes that aren't written
    /// to a file, or a save that hasn't come back. The Save Changes prompt appears for a
    /// command that would replace the document; a programmatic call (control channel, MCP
    /// bridge), which never prompts, refuses the command instead — so both paths guard the
    /// same work (#1268, #3274).
    pub(crate) fn document_unsaved(&self) -> bool {
        self.document_unsaved_by_id(self.session.document_id())
    }

    /// The document's name as the Save Changes prompt shows it: its file's name, else its title.
    pub(super) fn prompt_name(&self) -> String {
        self.session.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| self.title_stem())
    }

    /// Save (or Save As) from the Save Changes prompt failed (#1445): say so plainly on the status
    /// bar and in the prompt, which comes back for Save again, Don't Save or Cancel, with the
    /// held-back command still waiting. Nothing closes and nothing is discarded. Returns
    /// the message, the prompt answer's error.
    pub(crate) fn save_failed(&mut self, error: &str) -> String {
        let name = self.prompt_name();
        let message = i18n::fmt(tl!("Couldn't save {name}, so it is still open and nothing was lost: {error}"), &[("name", &name), ("error", error)]);
        log::error!("save from the Save Changes prompt failed: {error}");
        self.prompt_again(message)
    }

    /// The Save Changes prompt comes back with `message` (also on the status bar) for the document
    /// whose save failed. Returns `message`.
    fn prompt_again(&mut self, message: String) -> String {
        self.status(message.clone());
        let step = self.with_guard(|g| g.retry_after_failure());
        if self.closing.is_some()
            && let Err(e) = self.drive_guard(step, Some(message.clone()))
        {
            self.status(e);
        }
        message
    }

    /// Runs `f` on open document `id`, whether it is shown or waits behind another.
    fn on_document(&mut self, id: u64, f: impl FnOnce(&mut Session)) {
        if id == self.session.document_id() {
            f(&mut self.session);
        } else {
            let _ = self.session.with_document(id, f);
        }
    }

    /// Read how the saves that finished later ended (#1315). Called every frame.
    /// A save that didn't write the file leaves the document it was for unsaved again (only that
    /// document: one that has replaced it since is left alone). A close operation waiting on the
    /// save goes on once it is written and the document is unchanged since; a cancelled or failed
    /// save brings the prompt back with the reason.
    pub(crate) fn settle_saves(&mut self) {
        let tickets: Vec<PickId> = self.saves_in_flight.iter().map(|s| s.ticket).collect();
        for ticket in tickets {
            let Some(picked) = self.host.files().take_answer(ticket) else { continue };
            let Some(i) = self.saves_in_flight.iter().position(|s| s.ticket == ticket) else { continue };
            let mut save = self.saves_in_flight.swap_remove(i);
            if save.export_copy {
                self.settle_browser_export(&save.name, picked);
                continue;
            }
            let current = self.session.document_id();
            // What a later save of this document has, when one of it wrote the file or is still
            // unanswered: a failure of this one leaves that save's marks alone (#8349 review).
            let covered: Vec<SaveState> = self
                .saves_in_flight
                .iter()
                .filter(|s| s.marked_saved && s.document == save.document)
                .map(|s| s.rev)
                .chain(save.written_rev)
                .collect();
            // A save that never reached its destination leaves no stamp of it, when the text is as
            // the save left it (an edit since keeps its own marks and stays unsaved). A password set
            // since is no edit to the text: the stamps go back, and the document stays unsaved.
            let mut undone = false;
            let now = save_state(&self.session);
            if !matches!(picked, Picked::Paths(_) | Picked::Saved { .. } | Picked::Downloaded(_))
                && save.document == current
                && save.rev.0 == now.0
                && (save.rev == now || !covered.contains(&now))
                && let Some(undo) = save.undo_stamp.take()
            {
                undo(&mut self.session);
                // Text typed in Markdown Source since sets `dirty` without a new revision: it isn't saved.
                self.session.dirty = save.dirty_before || source_pending(&self.session) || save.rev != now;
                undone = true;
            }
            // A download the browser accepted is a finished save too: the page holds no file of it.
            if matches!(picked, Picked::Paths(_) | Picked::Saved { .. } | Picked::Downloaded(_)) {
                log::info!("saved {} through the save picker", save.name);
                // The text is in a file now: a later save of the same text that fails leaves it saved.
                if save.marked_saved {
                    // An earlier save of other text that fails later finds this text written.
                    for other in self.saves_in_flight.iter_mut().filter(|s| s.document == save.document) {
                        if other.rev == save.rev {
                            other.dirty_before = false;
                        } else {
                            other.written_rev = Some(save.rev);
                        }
                    }
                    // An earlier save of the same text that failed put `dirty` back: this one wrote it.
                    // Only then: a change made since that leaves the revision alone (Markdown Source text) isn't in it.
                    if save.after_failed {
                        self.on_document(save.document, |s| {
                            if save_state(s) == save.rev && !source_pending(s) {
                                s.dirty = false;
                            }
                        });
                    }
                }
                // The page now holds the document as that file (a hosted Save As or first Save, S-L159):
                // the next Save goes back to it. A download names nothing the app could reopen.
                if save.marked_saved
                    && picked.records_file()
                    && let Some(path) = picked.first_path()
                {
                    if save.document == current {
                        self.session.path = Some(path);
                    } else {
                        let _ = self.session.with_document(save.document, |s| s.path = Some(path));
                    }
                }
            } else if save.marked_saved {
                // Text edited since this save is a later save's to settle, when one of it wrote the
                // file or is still unanswered: this failure leaves its `dirty` as it is (#8349 review).
                if save.document == current {
                    // The undone stamp already put `dirty` back as it was before the save (a clean document stays clean).
                    if !undone && !covered.contains(&now) {
                        self.session.dirty = true;
                    }
                } else {
                    // Another document is shown: the one saved is unsaved again where it waits, as it
                    // was before the save when nothing changed since (a later save that wrote the same
                    // text cleared `dirty_before`).
                    let _ = self.session.with_document(save.document, |s| {
                        if save_state(s) == save.rev {
                            s.dirty = save.dirty_before || source_pending(s);
                        } else if !covered.contains(&save_state(s)) {
                            s.dirty = true;
                        }
                    });
                }
            }
            // A failed save of this text marked it unsaved again: a later one that writes it saves it.
            if save.marked_saved && !matches!(picked, Picked::Paths(_) | Picked::Saved { .. } | Picked::Downloaded(_)) {
                for other in self.saves_in_flight.iter_mut().filter(|s| s.document == save.document && s.rev == save.rev) {
                    other.after_failed = true;
                }
            }
            if let Picked::Failed(error) = &picked {
                let msg = i18n::fmt(tl!("Couldn't download {name}: {error}"), &[("name", &save.name), ("error", error)]);
                log::error!("the save picker couldn't save {}: {error}", save.name);
                self.status(msg);
            }
            // The guard waits on this save when it asks about no one and its front document is
            // the one saved. An embedded object's file is no save of the document (#8823).
            let waits = !save.embedded_file && self.closing.as_ref().is_some_and(|c| c.prompt.is_none() && c.guard.current() == Some(&save.document));
            if !waits {
                continue;
            }
            // A failed open was already reported by name in `execute_user`.
            let then_open = self.closing.as_ref().is_some_and(|c| c.then == "file.open");
            if let Err(e) = self.show_guard_document(save.document) {
                self.cancel_closing();
                self.status(e);
                continue;
            }
            let result = match picked {
                // Only when nothing changed since and no later save of it is still unconfirmed.
                Picked::Paths(_) | Picked::Saved { .. } | Picked::Downloaded(_)
                    if !self.session.dirty && save_state(&self.session) == save.rev && !self.save_unconfirmed() =>
                {
                    let step = self.with_guard(|g| g.saved());
                    self.drive_guard(step, None)
                }
                // Edited while the picker was open (those edits may not be written yet): ask again.
                Picked::Paths(_) | Picked::Saved { .. } | Picked::Downloaded(_) => {
                    let step = self.with_guard(|g| g.retry_after_failure());
                    self.drive_guard(step, None)
                }
                // No picker could be shown, or the answer is not one a save gets: nothing was written.
                Picked::Cancelled | Picked::Unavailable(_) | Picked::Contents(_) => {
                    let name = self.prompt_name();
                    let message = i18n::fmt(tl!("Saving {name} was cancelled, so it is still open and nothing was lost."), &[("name", &name)]);
                    self.prompt_again(message);
                    Ok(Value::Null)
                }
                Picked::Failed(error) => {
                    self.save_failed(&error);
                    Ok(Value::Null)
                }
            };
            if let Err(e) = result
                && !then_open
            {
                self.status(e);
            }
        }
    }

    /// Whether a save before New/Open/Close counts: it happened, and kept everything.
    pub(crate) fn safely_saved(&mut self, saved: bool) -> bool {
        if saved && self.session.dirty {
            self.status(tl!("That format doesn't keep everything, so the document is still open. Save it as a Word document (.docx) to go on."));
            return false;
        }
        saved
    }

    /// The window's close button (or the system) asked to quit. Returns true to let the window
    /// close; with unsaved changes it asks first and returns false.
    pub fn close_requested(&mut self) -> bool {
        if self.printing.busy() {
            self.status(tl!("Wait for the print job to finish submitting before closing."));
            return false;
        }
        if self.quit_requested {
            // A quit that found nothing unsaved: the close that ends it has committed the focused field's typed text,
            // which is asked about like any other change (#8790). Once only, so an answered prompt is not asked again.
            if !(std::mem::take(&mut self.quit_recheck) && self.has_unsaved_documents()) {
                return true;
            }
            self.quit_requested = false;
        }
        // Nothing to save, also with no document open in this window (#1129) and none elsewhere.
        if !self.has_unsaved_documents() {
            return true;
        }
        // A comment draft the document refuses is an unsaved change: the prompt can drop it.
        if self.has_document() {
            let _ = panes::flush_comment_drafts(self);
        }
        if !self.has_unsaved_documents() {
            return true;
        }
        // Each document with unsaved work is shown and asked about in turn; Cancel stops.
        self.ask_before_quit();
        self.quit_requested
    }

    /// File › Close (Mod+W, Mod+F4) closes the shown document, or only its window while other
    /// windows show the document (View › New Window), asking nothing then. Its window closes too while other
    /// windows are open, and the one focused before it comes forward (in the web app's one window,
    /// the next document shows). The last window stays, as Word's does (#1712), with no page, as
    /// after Esc on the Start screen (#1129), and File › New or Open goes on from there. `{"quit": true}`,
    /// from the window's close button, goes on quitting: the shown document's prompt has been
    /// answered, so it closes and the next document with unsaved changes is asked about
    /// ([`WordApp::ask_before_quit`]). With no document open there is nothing to close. Unsaved
    /// changes are never discarded unasked: a dirty document closes only with `{"force": true}`
    /// (Don't Save in the prompt passes it).
    pub(super) fn close_document(&mut self, params: &Value) -> Result<Value, String> {
        if let Some(result) = self.raise_closing() {
            return Ok(result);
        }
        if self.closes_only_its_window("file.close", params) {
            // `save: true` still writes the document, which stays open in the other windows.
            if params.get("save").and_then(Value::as_bool) == Some(true)
                && let Some(pending) = self.save_for_close()?
            {
                return Ok(pending);
            }
        }
        if self.closes_only_its_window("file.close", params) && self.close_window_only() {
            return Ok(json!({"closed": true, "window": true}));
        }
        if params.get("save").and_then(Value::as_bool) == Some(true) {
            // A comment still being typed refuses before anything is written.
            if let Some(e) = crate::control::close_refused(self, "file.close", params) {
                return Err(e.into());
            }
            // Automation's `save: true`: write the document, then close it. Never a prompt (spec rule 8).
            if let Some(pending) = self.save_for_close()? {
                return Ok(pending);
            }
        }
        if let Some(e) = crate::control::close_refused(self, "file.close", params) {
            return Err(e.into());
        }
        let last = self.session.documents().len() <= 1;
        if params.get("quit").and_then(Value::as_bool) == Some(true) {
            if last {
                // Don't Save: the document stays open until the app exits, but its changes,
                // and so its recovery copy, are discarded.
                if params.get("force").and_then(Value::as_bool) == Some(true) {
                    self.session.discard_recovery_copy();
                }
                self.quit_requested = true;
                return Ok(json!({"quit": true}));
            }
            self.close_shown_document()?;
            return Ok(self.ask_before_quit());
        }
        if !self.has_document() {
            return Ok(json!({"closed": false}));
        }
        self.close_shown_document()?;
        self.recovery_seen = true;
        if last {
            self.no_document = Some(self.session.document_id());
            self.session.release_untitled_name();
        }
        // The window that stays leaves the File page; another window that came forward keeps
        // its own.
        if last || !self.windows.native() {
            self.ui.backstage = false;
        }
        Ok(json!({"closed": true}))
    }

    /// `file.close` with `save: true`: save the shown document if it has unsaved work. `Some` is
    /// the reply when the save finishes later (the browser's picker). A document with no file
    /// to write has nowhere to save without asking, so that is an error, not a prompt.
    fn save_for_close(&mut self) -> Result<Option<Value>, String> {
        if !self.document_unsaved() {
            return Ok(None);
        }
        if self.session.path.is_none() || self.legacy_word_path() {
            return Err("the document has no file to save to: use file.saveAs first, or pass {\"force\": true} to discard it".into());
        }
        match self.save_for_prompt()? {
            PromptSave::Saved => Ok(None),
            // lean: only the browser picker saves later and it has no control channel, so the close is not resumed.
            PromptSave::Later => Ok(Some(json!({"pending": "save"}))),
            PromptSave::NotSaved => Err("the document was not saved, so it stays open".into()),
        }
    }

    /// These paths have readers but no writer, so an interactive save needs another format.
    pub(super) fn legacy_word_path(&self) -> bool {
        self.session
            .path
            .as_ref()
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("doc") || e.eq_ignore_ascii_case("dot"))
    }

    /// The name a browser Save or Export without a name uses. An export is named after the
    /// document (`report.pdf`, not `report.docx.pdf`). A host page that keeps the files
    /// gets Save back under the opened file's own name and format, as
    /// the desktop app writes it, except an import-only Word 97–2003 file (#2445) and a format
    /// that doesn't keep everything (.md, .txt, .html): the browser can only export those, so Save
    /// goes to a new .docx instead of overwriting the opened file with a lossy copy (#8349).
    pub(super) fn web_save_name(&self, id: &str) -> String {
        match id {
            "file.exportPdf" => return format!("{}.pdf", self.title_stem()),
            "file.exportPng" => return format!("{}.png", self.title_stem()),
            _ => {}
        }
        if id == "file.save"
            && self.browser_saves()
            && !self.legacy_word_path()
            && let Some(name) = self.session.path.as_ref().and_then(|p| p.file_name())
            && keeps_everything(&name.to_string_lossy())
        {
            return name.to_string_lossy().to_string();
        }
        self.default_save_name()
    }

    /// The name Save suggests: the open file's own Word format (so a .docm keeps its macros) or,
    /// in a dialog, its own Markdown format (a browser's download keeps the whole document as
    /// .docx), otherwise .docx. A document never saved and without a title of its own is named after
    /// its first words, as Word suggests them (#5793), instead of `Document1`.
    pub(crate) fn default_save_name(&self) -> String {
        let ext = self.session.path.as_ref().and_then(|p| p.extension()).map(|e| e.to_string_lossy().to_string());
        let unnamed = self.session.path.is_none() && self.session.file_name.is_none() && self.session.doc.core.title.trim().is_empty();
        let first = || self.session.doc.body.iter().filter_map(|b| b.as_para()).map(|p| p.plain_text()).find_map(|t| suggested_stem(&t));
        let stem = unnamed.then(first).flatten().unwrap_or_else(|| self.title_stem());
        let markdown = !self.browser_saves() && self.session.path.as_deref().is_some_and(wordcraft_engine::cmd::md_source::is_markdown_file);
        match ext {
            Some(e) if markdown || wordcraft_engine::io::is_word_package(&e) => format!("{stem}.{e}"),
            _ => format!("{stem}.docx"),
        }
    }

    /// [`Self::default_save_name`] without its extension: what Save As › File name starts with,
    /// so the field shows the name Browse… would suggest (#5800).
    pub(crate) fn default_save_stem(&self) -> String {
        let name = self.default_save_name();
        name.rsplit_once('.').map_or(name.clone(), |(stem, _)| stem.to_string())
    }

    /// The file name for what was typed in Save As › File name (#5800), or `None` when nothing
    /// usable was typed (Save As then suggests [`Self::default_save_name`]). The extension Save
    /// would use is added unless the name already ends in a format WordCraft saves.
    pub(crate) fn typed_save_name(&self, typed: &str) -> Option<String> {
        let default = self.default_save_name();
        clean_save_name(typed, default.rsplit_once('.').map_or("docx", |(_, e)| e))
    }

    /// Say how the print job went, once, in the window showing the printed document.
    pub(super) fn print_feedback(&mut self) {
        if self.printing.message == self.print_feedback_seen {
            return;
        }
        self.print_feedback_seen = self.printing.message.clone();
        // A new message: what any window said before no longer stands for it.
        self.print_gen = self.print_gen.wrapping_add(1);
        let Some(message @ (printing::Feedback::Submitted(_) | printing::Feedback::Failed(_) | printing::Feedback::WorkerStopped)) =
            self.printing.message.clone()
        else {
            return;
        };
        let text = printing::feedback(&message, |label| i18n::t(label).to_owned());
        self.status(text);
        // Word returns to the document once a print job is away, the same as after Save; a
        // failure stays on the Print page so the error (and the settings to fix it) are visible
        // (#3210: the Print page used to stay up after a successful submission).
        if matches!(message, printing::Feedback::Submitted(_)) && self.ui.backstage && self.ui.backstage_page == "print" {
            self.ui.backstage = false;
            if let Some(ctx) = self.ctx.clone() {
                self.canvas.focus_page(&ctx);
            }
        }
        // Said only where the status bar is drawn: not under File's other pages, and a failure on
        // the Print page is the page's to show.
        if !self.ui.backstage {
            // PLAN: chrome-w10 makes `PrintPage::said` `pub(crate)`
            self.print.said = Some(self.print_gen);
        }
    }

    /// Whether the document's file is one the user saved to in this session.
    pub fn saved_here(&self) -> bool {
        self.session.path.is_some() && self.session.path == self.autosave_path
    }

    /// Why AutoSave can't cover the document, or `None` when it can: it writes only a file the
    /// user saved to in this session or explicitly enabled after opening it from disk. The format
    /// must keep everything, and AutoSave never writes in the browser
    /// (a page can't write to the user's files; saving there is a download, #176).
    pub fn autosave_block(&self) -> Option<AutoSaveBlock> {
        if self.browser_saves() {
            return Some(AutoSaveBlock::Browser);
        }
        let Some(path) = &self.session.path else { return Some(AutoSaveBlock::Unsaved) };
        if !keeps_everything(&path.to_string_lossy()) {
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            return Some(AutoSaveBlock::Format { name });
        }
        let opened_and_enabled = self.autosave_choice == Some(true) && self.read_from.as_ref() == Some(path);
        if !self.saved_here() && !opened_and_enabled {
            return Some(AutoSaveBlock::NotSavedHere);
        }
        None
    }

    /// Whether AutoSave covers the document: it is on and nothing blocks it ([`Self::autosave_block`]).
    pub fn autosaves(&self) -> bool {
        self.autosave && self.autosave_choice != Some(false) && self.autosave_block().is_none()
    }

    /// What the AutoSave switch can't lift: [`Self::autosave_block`], less a file read from disk
    /// here, which the switch turns on (#3307). A document opened from bytes stays blocked.
    pub fn autosave_switch_block(&self) -> Option<AutoSaveBlock> {
        self.autosave_block().filter(|b| *b != AutoSaveBlock::NotSavedHere || self.read_from != self.session.path)
    }

    /// `file.autosave` (the AutoSave switch, and scripts): `value` turns AutoSave on or off;
    /// without it, it toggles what the switch shows. Turning it on for a document AutoSave can't
    /// cover is an error that says why, instead of a switch that is on but saves nothing (#196).
    /// Turning it on for a file only opened here is the go-ahead a save gives (#3307), when the
    /// document was read from that file; turning it off withdraws the go-ahead for this document.
    pub(super) fn set_autosave(&mut self, params: &Value) -> Result<Value, String> {
        let on = match params.get("value") {
            None => !self.autosaves(),
            Some(Value::Bool(on)) => *on,
            Some(_) => return Err("`value` must be true or false".into()),
        };
        if on && let Some(block) = self.autosave_switch_block() {
            return Err(block.reason());
        }
        self.autosave_choice = Some(on);
        self.autosave = on;
        self.session.autosave = on;
        Ok(json!({"value": on}))
    }

    /// AutoSave: write a saved document a couple of seconds after the last change. A failure is
    /// shown in the status bar and turns AutoSave off for the file until the user saves it again.
    /// It never writes over the file once another program has changed it (#7069): that is such a
    /// failure, and the user decides by saving (or reopening the file).
    pub(crate) fn autosave_tick(&mut self, now: f64) {
        if self.autosaves() && self.session.dirty && now - self.last_autosave > 2500.0 && self.canvas.glide.since_restart_ms(now) > 1500.0 {
            self.last_autosave = now;
            if let Err(e) = self.session.run("file.save", &json!({"ifUnchanged": true})) {
                log::warn!("AutoSave failed: {e}");
                self.autosave_path = None;
                self.autosave_choice = None;
                self.status(i18n::fmt(tl!("AutoSave failed: {error}. Save the document to turn AutoSave back on."), &[("error", &e.to_string())]));
            }
        }
    }

    /// What arrived through the platform's file intake: documents open, pictures insert,
    /// recipient lists (CSV/TSV, spreadsheets, or a text file asked for as one) load as recipients,
    /// and a quit request goes through the close guard.
    pub(crate) fn drain_inbox(&mut self) {
        let Some(intake) = self.services.intake.as_ref() else { return };
        for item in intake.take() {
            match item {
                Intake::Dropped { files } => self.open_dropped(&files),
                Intake::Open(paths) | Intake::OpenFor { paths, .. } => {
                    for p in paths {
                        // A path that is not Unicode cannot be passed on as text: skipped.
                        if let Some(path) = p.to_str()
                            && let Err(e) = self.open_from_platform(path, None)
                        {
                            self.report_open_failure(path, &e);
                        }
                        // Backstage hides the status bar; leave it so a failure shows.
                        self.ui.backstage = false;
                    }
                }
                // `logic_pass` closes the root window once `quit_requested` is set.
                Intake::Quit => {
                    self.quit();
                }
                // An OS open request that arrived as bytes, with no path.
                Intake::Bytes { name, bytes } => {
                    let data = wordcraft_engine::cmd::insert::base64_encode(bytes.as_ref());
                    if let Err(e) = self.run("file.open", json!({"path": name, "data": data})) {
                        self.report_open_failure(&name, &e);
                    }
                    self.ui.backstage = false;
                }
            }
        }
    }

    /// Route files dropped on the window, in drop order: the one place the drop rules live. A drop
    /// behind a modal dialog does nothing, since it would insert a picture or open a document
    /// under it. Every drop target routes by file kind, so `_target` does not change the routing.
    pub(crate) fn open_dropped(&mut self, files: &[DroppedFile]) {
        if self.modal_open() {
            return;
        }
        let mut placed_picture = false;
        for file in files {
            if self.open_dropped_file(file, &mut placed_picture).is_ok() {
                self.ui.backstage = false;
            }
        }
    }

    /// Route one dropped file by its kind: picture, recipient list, spreadsheet, font, else a
    /// document. A file with bytes (the web) is passed as data; one with a path is read from it.
    fn open_dropped_file(&mut self, file: &DroppedFile, placed_picture: &mut bool) -> Result<Value, String> {
        let name = file.path.as_ref().map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|| file.name.clone());
        let lower = name.to_ascii_lowercase();
        let data = file.bytes.as_ref().map(|b| wordcraft_engine::cmd::insert::base64_encode(b.as_ref()));
        let img = file_dialogs::is_picture_name(&name);
        // Any recipient file ends the pending picker request, so a later .txt drop opens normally.
        let asked = std::mem::take(&mut self.recipient_list_pending);
        let list = lower.ends_with(".csv") || lower.ends_with(".tsv") || (lower.ends_with(".txt") && asked);
        let sheet = wordcraft_engine::cmd::mailings::is_spreadsheet_name(&lower);
        self.recipient_list_pending = asked && !list && !sheet;
        let with_data = |mut p: Value| {
            if let Some(d) = &data {
                p["data"] = json!(d);
            }
            p
        };
        let r = if sheet {
            self.load_recipients(with_data(json!({"path": name})))
        } else if wordcraft_fonts::is_font_file_name(&lower) {
            match &data {
                Some(d) => self.run("font.add", json!({"name": name, "data": d})),
                None => self.run("font.add", json!({"path": name})),
            }
        } else if list {
            match &file.bytes {
                Some(b) => self.load_recipients(json!({"csv": wordcraft_engine::io::decode_text(b)})),
                None => self.load_recipients(json!({"path": name})),
            }
        } else if img {
            self.caret_after_placed_picture(*placed_picture);
            let r = match &data {
                Some(d) => self.insert_or_change_picture(json!({"data": d})),
                None => self.run("insert.picture", json!({"path": name})),
            };
            *placed_picture = Self::placed_in_text(&r);
            r
        } else if data.is_some() {
            self.run("file.open", with_data(json!({"path": name})))
        } else {
            self.open_file(&name, None)
        };
        if let Err(e) = &r {
            self.report_open_failure(&name, e);
            // Backstage hides the status bar; leave it so the error shows.
            self.ui.backstage = false;
        }
        r
    }
}

/// Text typed in Markdown Source and not applied yet: it sets `dirty` without a new revision,
/// so no save has it.
fn source_pending(s: &Session) -> bool {
    s.md_source.as_ref().is_some_and(|src| src.is_pending())
}

/// The most characters a name taken from the text keeps ([`suggested_stem`]).
const SUGGESTED_MAX: usize = 50;

/// A file name from a paragraph's text (#5793): up to its first sentence or clause end
/// (`.`, `!`, `?`, `;`, `:` and their full-width forms) or line break, without the characters a
/// file name can't hold (`\ / : * ? " < > |` and controls), white space collapsed, at most
/// [`SUGGESTED_MAX`] characters cut at a word's end, and no dot or space at either end (Windows
/// drops them). `None` when nothing is left, so the next paragraph, or `Document1`, is used.
pub(crate) fn suggested_stem(text: &str) -> Option<String> {
    let end = |c: char| matches!(c, '.' | '!' | '?' | ';' | ':' | '\n' | '\r' | '\u{0B}' | '\u{2029}' | '。' | '！' | '？' | '；' | '：');
    let head = text.split(end).next().unwrap_or("");
    let kept: String = head.chars().map(|c| if c.is_control() || matches!(c, '\\' | '/' | '*' | '"' | '<' | '>' | '|') { ' ' } else { c }).collect();
    let mut words = String::new();
    for w in kept.split_whitespace() {
        let next = if words.is_empty() { w.chars().count() } else { words.chars().count() + 1 + w.chars().count() };
        if next > SUGGESTED_MAX {
            if words.is_empty() {
                words = w.chars().take(SUGGESTED_MAX).collect();
            }
            break;
        }
        if !words.is_empty() {
            words.push(' ');
        }
        words.push_str(w);
    }
    let words = words.trim_matches(|c: char| c == '.' || c.is_whitespace()).to_string();
    (!words.is_empty()).then_some(words)
}

/// Device names Windows reserves: a file named for one (with or without an extension) is the
/// device, not a file.
const RESERVED_DEVICE_NAMES: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5",
    "lpt6", "lpt7", "lpt8", "lpt9",
];

/// A name typed in Save As › File name, ready to save under (#5800): control characters and the
/// characters Windows refuses in a name (`: * ? " < > |`) are dropped, a folder separator (a name
/// can't hold one) becomes a space, spaces and trailing dots are trimmed (Windows refuses both), a
/// reserved device name (`CON`, `NUL`, `LPT1`…) gets an underscore after it, and `default_ext` is
/// added unless the name already ends in one of [`wordcraft_engine::io::SAVE_EXTS`], so
/// "Letter.docx" isn't saved as "Letter.docx.docx" and "Notes.pdf" is a PDF. `None` when nothing
/// is left, so the default name is used.
pub(crate) fn clean_save_name(typed: &str, default_ext: &str) -> Option<String> {
    let cleaned: String = typed
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .map(|c| if matches!(c, '/' | '\\') { ' ' } else { c })
        .collect();
    let name = cleaned.trim().trim_end_matches('.').trim_end();
    // The device is named by what precedes the first dot: `CON`, `con.docx` and `CON .txt` all are.
    let (base, rest) = name.split_once('.').map_or((name, ""), |(base, rest)| (base, rest));
    let name = if RESERVED_DEVICE_NAMES.contains(&base.trim_end().to_ascii_lowercase().as_str()) {
        let dot = if name.len() > base.len() { "." } else { "" };
        format!("{}_{dot}{rest}", base.trim_end())
    } else {
        name.to_string()
    };
    let name = name.as_str();
    let lower = name.to_ascii_lowercase();
    let own = wordcraft_engine::io::SAVE_EXTS.iter().find(|e| lower.ends_with(&format!(".{e}")));
    match own {
        // Only an extension: there is no name before it.
        Some(e) if name.len() <= e.len() + 1 || name[..name.len() - e.len() - 1].trim().is_empty() => None,
        Some(_) => Some(name.to_string()),
        None if name.is_empty() => None,
        None => Some(format!("{name}.{default_ext}")),
    }
}
