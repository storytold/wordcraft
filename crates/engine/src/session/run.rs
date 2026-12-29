use super::doc_state::{ColumnBlock, Selection};
use super::ime_state::ImeCaretState;
use super::snapshot_types::RunSnapshot;
use super::{CharProps, CmdError, Document, Fragment, ImeEditOutcome, Pos, Session, StoryRef, Value, document_id_mark};
use crate::CommandSpec;

struct SuccessContext<'a> {
    id: &'a str,
    spec: &'a CommandSpec,
    before_doc: &'a Option<RunSnapshot>,
    pending_before: &'a Option<Option<CharProps>>,
    document_id_before: u64,
    replaces_document: bool,
    dirty_before: Option<bool>,
    rev_restore: Option<u64>,
    pushed: bool,
    mutates: bool,
    ime_caret_before: ImeCaretState,
    rev_before: u64,
    sel_before: &'a Selection,
}

struct ElsewhereContext {
    home: u64,
    mark: u64,
    before_doc: Option<RunSnapshot>,
    blocks_before: Option<std::collections::BTreeMap<String, Fragment>>,
    default_language_before: Option<String>,
    pending_application_change_before: bool,
    /// The tracked move the command would have dropped, put back when it fails.
    move_before: Option<crate::cmd::moves::PendingMove>,
}

impl Session {
    fn leave_math_for_command(&mut self, id: &str) {
        self.math_left = false;
        if self.math.is_some()
            && (id.starts_with("text.")
                || id.starts_with("caret.")
                || id.starts_with("select.")
                || (id.starts_with("edit.paste") && id != "edit.pasteFormat"))
            && let Some(m) = self.math.take()
        {
            let off = m.at.off + wordcraft_doc::para::OBJ.len_utf8();
            self.sel = Selection::caret(Pos { off, ..m.at });
            self.math_left = true;
        }
    }

    /// Whether the command changed nothing: the document, the selection, the formatting
    /// waiting at the caret and the column selection are as they were before it ran.
    ///
    /// A command that changes nothing is not an edit: it adds no undo step, marks no
    /// unsaved changes, forces no relayout and leaves the redo stack alone (#23).
    fn unchanged(&self, doc: &Document, sel: &Selection, column: &Option<ColumnBlock>, pending: &Option<CharProps>) -> bool {
        doc.same_content(&self.doc)
            && *sel == self.sel
            && *column == self.column
            && *pending == self.pending
            && !self.md_source.as_ref().is_some_and(|src| src.is_pending())
    }

    /// A navigated style change is for the Accept or Reject that follows: a command that edits
    /// or moves the selection forgets it.
    fn forget_review_target(&mut self, id: &str, mutates: bool) {
        if (mutates && !matches!(id, "review.accept" | "review.reject" | "review.acceptAndNext" | "review.rejectAndNext"))
            || id.starts_with("caret.")
            || id.starts_with("select.")
        {
            self.review_target = None;
        }
    }

    /// Run a command by id with JSON params (the single entry point for the UI, CLI, MCP and
    /// control channel). Mutating commands are undoable; a failed command leaves the document as
    /// it was; a panic inside a command becomes an error.
    ///
    /// In a live session the outermost command's change is shared as one update, and Undo and
    /// Redo are the person's own; while the session's document is read-only (joining, a viewer)
    /// commands that change it are refused.
    pub fn run(&mut self, id: &str, params: &Value) -> Result<Value, CmdError> {
        let dirty_before = self.dirty;
        let undo_before = self.undo_state();
        let chat_before = self.doc.chat.clone();
        let room_document = self.collab.room.as_ref().map(|r| r.document);
        if self.depth > 0 && room_document == Some(self.document_id()) && matches!(id, "edit.undo" | "edit.undoTo" | "edit.redo") {
            return Err(CmdError::Disabled(format!("{id}: Undo and Redo can't run inside another command in a live session")));
        }
        if self.md_source.is_some()
            && let Some(mutates) = self.registry.get(id).map(|spec| spec.mutates)
        {
            crate::cmd::md_source::before_command(self, id, mutates)?;
        }
        if self.live_config_pending && (self.registry.get(id).is_some_and(|spec| spec.mutates) || id.starts_with("chat.")) {
            return Err(CmdError::Disabled(format!("{id}: waiting for the live session configuration")));
        }
        if self.collab.room.is_some() {
            if self.depth == 0
                && let Some(r) = crate::collab::intercept(self, id, params)
            {
                return r;
            }
            if self.registry.get(id).is_some_and(|spec| spec.mutates)
                && let Some(why) = crate::collab::read_only(self)
            {
                return Err(CmdError::Disabled(format!("{id}: {why}")));
            }
        }
        // Formatting Backspace carried over is for typing where the character was deleted: a
        // caret the front end moved itself (a click elsewhere) has left it behind (#6518).
        self.drop_stale_carried();
        self.drop_stale_pronoun();
        let carried_before = self.pending_at.clone().map(|at| (self.pending.clone(), at));
        // The formatting waiting at the caret is not part of the document snapshot a failed
        // command is rolled back to: put it back here, so a refused edit (a Backspace into a
        // locked content control) leaves it as it was.
        let document_before = self.document_id;
        let typing_before = self.typing_open;
        let waiting_before = (self.pending.clone(), self.pending_at.clone());
        let sel_before = self.sel.clone();
        // Typing that goes on (and the later frames of a drag) is one undo step, in a room too.
        let joins = self.join_next
            || (self.typing_open && matches!(id, "text.insert" | "equation.type"))
            || (self.equation_join_next && matches!(id, "equation.type" | "equation.backspace"))
            || (id == "text.insert" && self.ime_text_join.as_ref().is_some_and(|sel| sel == &self.sel));
        self.depth = self.depth.saturating_add(1);
        let result = self.run_command(id, params);
        self.depth = self.depth.saturating_sub(1);
        // A command that moves the selection (a caret or select command, Next Comment, Find…)
        // ends the change Next / Previous Change selected, unless it is that navigation or the
        // Accept or Reject that follows it, which set or end it themselves.
        if self.sel != sel_before
            && !matches!(
                id,
                "review.nextChange" | "review.previousChange" | "review.accept" | "review.reject" | "review.acceptAndNext" | "review.rejectAndNext"
            )
        {
            self.review_target = None;
        }
        if result.is_ok() {
            self.settle_carried(carried_before);
        } else if self.document_id == document_before {
            (self.pending, self.pending_at) = waiting_before.clone();
        }
        let other_room = room_document.is_some_and(|d| d != self.document_id());
        if self.depth == 0 && !self.ime_batch && self.collab.room.is_some() && !self.temporary_document && !(id.starts_with("chat.") && other_room) {
            crate::collab::after_command(self, joins && result.is_ok());
            if result.is_ok()
                && let Some(e) = self.collab.flush_error.take()
            {
                self.deferred_save = None;
                let rollback = self.deferred_rollback.take();
                self.restore_undo(undo_before);
                self.typing_open = typing_before;
                self.sel = sel_before.clone();
                if self.document_id == document_before {
                    (self.pending, self.pending_at) = waiting_before;
                }
                self.dirty = dirty_before || self.doc.chat != chat_before;
                if let Some(rb) = rollback
                    && rb.document == self.document_id()
                {
                    let crate::session::DeferredSaveRollback { document, doc, sel, pending, pending_at, dirty, undo, settings } = rb;
                    let chat = self.doc.chat.clone();
                    self.doc = doc;
                    self.doc.chat = chat;
                    self.sel = sel;
                    self.pending = pending;
                    self.pending_at = pending_at;
                    self.dirty = dirty || self.doc.chat != chat_before;
                    self.restore_undo(undo);
                    crate::cmd::office::restore_document_settings(document, settings);
                }
                return Err(CmdError::Failed(e));
            }
        }
        if self.depth == 0 && !self.ime_batch {
            if result.is_ok()
                && let Some(doc) = self.deferred_save.take()
            {
                // A document save requested by the command runs only after collaboration accepted
                // the change (or when not in a room), so a rejected sync writes no file (#8297).
                let save = |s: &mut Session| -> Result<Value, CmdError> {
                    s.depth = s.depth.saturating_add(1);
                    let r = s.run("file.save", &serde_json::json!({}));
                    s.depth = s.depth.saturating_sub(1);
                    r
                };
                let saved = if self.document_id() == doc {
                    save(self)
                } else if self.is_open(doc) {
                    self.with_document(doc, |s| save(s)).unwrap_or_else(Err)
                } else {
                    Err(CmdError::Failed("the document waiting to be saved was closed".into()))
                };
                let failed = match saved {
                    Ok(v) if v.get("saved").and_then(Value::as_bool) == Some(false) => {
                        Some(CmdError::Failed("the document wasn't saved: it has no file yet (use Save As first)".into()))
                    }
                    Ok(_) => None,
                    Err(e) => Some(e),
                };
                if failed.is_none() {
                    // The save went through: the pre-command snapshot is stale from now on.
                    self.deferred_rollback = None;
                }
                if let Some(e) = failed {
                    // Compensate a save that failed after the command committed: restore the
                    // pre-command document/settings/undo state and publish the rollback to the
                    // collaboration room if it was already shared (#8297).
                    if let Some(rb) = self.deferred_rollback.take()
                        && rb.document == doc
                    {
                        let crate::session::DeferredSaveRollback { document, doc: doc_state, sel, pending, pending_at, dirty, undo, settings } = rb;
                        // The chat isn't rolled back (a nested chat command may have shared its
                        // message already): keep the current chat over the restored document and
                        // mark the document dirty when that kept chat changed (#8297).
                        let active_chat_before = chat_before.clone();
                        let snapshot_chat = doc_state.chat.clone();
                        let restore = move |s: &mut Session| {
                            let chat = s.doc.chat.clone();
                            let prior_chat = if s.document_id() == document { &active_chat_before } else { &snapshot_chat };
                            let chat_changed = chat.as_ref() != prior_chat.as_ref();
                            s.doc = doc_state;
                            s.doc.chat = chat;
                            s.sel = sel;
                            s.pending = pending;
                            s.pending_at = pending_at;
                            s.dirty = dirty || chat_changed;
                            s.restore_undo(undo);
                            s.rev = s.rev.wrapping_add(1);
                        };
                        if self.document_id() == document {
                            restore(self);
                        } else if self.is_open(document) {
                            let _ = self.with_document(document, restore);
                        }
                        crate::cmd::office::restore_document_settings(document, settings);
                        if self.collab.room.is_some() && self.document_id() == document {
                            crate::collab::rollback_failed_save(self);
                        }
                    }
                    return Err(e);
                }
            } else if result.is_err() {
                self.deferred_save = None;
                self.deferred_rollback = None;
            }
        }
        // Finalize a completed macro recording only after outer validation and any deferred save.
        if result.is_ok()
            && id == "developer.recordMacro"
            && result.as_ref().ok().and_then(|v| v.get("recording")).and_then(Value::as_bool) == Some(false)
        {
            self.recording = None;
        }
        result
    }

    /// Dispatches `id` through the command registry with transactional rollback on failure,
    /// tracking history, undo checkpoints, and IME outcomes.
    #[allow(clippy::cognitive_complexity)] // command dispatch with rollback bookkeeping
    fn run_command(&mut self, id: &str, params: &Value) -> Result<Value, CmdError> {
        // The document the command starts in, and the first id a document it opens can have.
        let home = self.document_id;
        let mark = document_id_mark();
        // Every dispatch starts from an unclassified outcome. Early returns (unknown, disabled,
        // protected) leave it at the default.
        self.ime_edit_outcome = ImeEditOutcome::default();
        // A rolled-back transaction must not leave a successful application-change signal from a
        // nested command that ran before the failure.
        let pending_application_change_before = self.pending_ime_application_change;
        let join = std::mem::take(&mut self.join_next);
        // The equation replacement promise is not a generic undo join: only the command that
        // actually types into the equation may consume it. Any other command discards it.
        let equation_join = std::mem::take(&mut self.equation_join_next);
        // The body replacement promise is likewise scoped: only the `text.insert` at the
        // selection the deletion left may consume it.
        let ime_text_join = self.ime_text_join.take();
        let reg = self.registry.clone();
        let Some(spec) = reg.get(id) else { return Err(CmdError::Unknown(id.to_string())) };
        self.forget_review_target(id, spec.mutates);
        let join = join
            || (equation_join && matches!(id, "equation.type" | "equation.backspace"))
            || (id == "text.insert" && ime_text_join.as_ref().is_some_and(|sel| sel == &self.sel));
        if let Some(why) = (spec.enabled)(self) {
            return Err(CmdError::Disabled(format!("{id}: {why}")));
        }
        // Restrict Editing: refused outright, or allowed as long as it only edits the exceptions.
        let guard = if spec.mutates { crate::cmd::protect::check_before(self, id, params)? } else { false };
        // Quick Parts aren't part of the document, so a refused edit puts them back itself (the Spike).
        let blocks_before = guard.then(|| self.building_blocks.clone());
        if spec.mutates && self.doc.settings.protection.as_deref() == Some("trackedChanges") {
            self.doc.settings.track_changes = true;
        }
        // Macro recording and Repeat.
        let record = !matches!(id, "tools.recordMacro" | "tools.macros" | "edit.undo" | "edit.redo" | "edit.repeat")
            && (spec.mutates || id.starts_with("caret.") || id.starts_with("select."));
        // A password never lands in a recorded macro or Repeat.
        let kept = || {
            let mut p = params.clone();
            if let Some(m) = p.as_object_mut() {
                m.remove("password");
            }
            p
        };
        if record && let Some((_, steps)) = self.recording.as_mut() {
            steps.push((id.to_string(), kept()));
        }
        if spec.mutates && !matches!(id, "edit.undo" | "edit.redo" | "edit.repeat") {
            self.last_command = Some((id.to_string(), kept()));
        }
        // Typing, caret movement and selection outside the equation commands leave the equation.
        self.leave_math_for_command(id);
        // The undo stacks are snapshotted whole, not as a length: commands run nested commands,
        // whose checkpoints, undos and redos (and evictions at the limit) must be put back too.
        let ime_epoch_before = spec.mutates.then_some(self.ime_body_epoch);
        // Commands may leave an equation (a whole-body replacement) even after they fail; put
        // the editing session back with the document.
        let math_before = spec.mutates.then(|| self.math.clone());
        // A header or footer edit can take its saved body selection before the protection check.
        let hf_return_before = spec.mutates.then(|| self.hf_return.clone()).flatten();
        let before_doc: Option<RunSnapshot> = if spec.mutates {
            Some((
                self.doc.clone(),
                self.sel.clone(),
                self.history.clone(),
                self.redo.clone(),
                self.typing_open,
                self.undo_evicted,
                self.column.clone(),
            ))
        } else {
            None
        };
        // The formatting waiting at the caret (⌘B with nothing selected): an undo step restores
        // it, so a command that only changes it is an edit.
        let pending_before = spec.mutates.then(|| self.pending.clone());
        // Which document is open. A command that replaces the document (a mail merge) opens a
        // new one, with a new undo history: it is not an edit of this document, whatever the
        // new document holds.
        let document_id_before = self.document_id;
        // Whether the document has unsaved changes, and the revision its layout is keyed on: a
        // command that changes nothing leaves both as they were, and a failed one leaves no
        // trace.
        let dirty_before = spec.mutates.then_some(self.dirty);
        let rev_restore = spec.mutates.then_some(self.rev);
        // These mutating commands can replace the open document and discard its saved versions.
        // Keep the versions until the command and the protected-region post-check have both
        // succeeded; rejected commands must leave the old document and its snapshots together.
        // `mailings.finish` with a path saves the merged copy there and leaves the open
        // document alone, so it replaces nothing.
        let replaces_document = matches!(id, "review.compare" | "review.combine" | "mailings.envelopes" | "mailings.labels")
            || (id == "mailings.finish" && crate::p::str(params, "path").is_none());
        let versions_before = replaces_document.then(|| self.versions.clone());
        let identity_before = replaces_document.then(|| {
            (
                self.path.clone(),
                self.file_name.clone(),
                self.document_id,
                self.password.clone(),
                self.dirty,
                self.bib_style.clone(),
                self.merge.preview,
            )
        });
        let typing = spec.id == "text.insert" || spec.id == "equation.type";
        if spec.mutates && !typing {
            self.typing_open = false;
        }
        // Whether this command pushed an undo step (a no-op command's step is dropped below,
        // leaving its undo group without one).
        let mut pushed = false;
        if spec.mutates && spec.id != "view.markdownSourceText" {
            let label = if typing { "Typing" } else { spec.label };
            // A joined command merges into its group's step; a group whose first command
            // changed nothing has none, so the next command in it starts one (#4001).
            if !join || self.history.is_empty() || !self.join_anchor {
                pushed = self.checkpoint(label);
            }
        } else if !spec.id.starts_with("caret.") && !spec.id.starts_with("view.") {
            // Non-mutating commands other than caret movement keep the typing group.
        } else if spec.id.starts_with("caret.") {
            self.typing_open = false;
        }
        // Only the paste right after a tracked cut makes it a move. A command that fails
        // changed nothing, so the move it would have dropped is put back (below).
        let move_before = self.pending_move.clone();
        if (spec.mutates || matches!(id, "edit.undo" | "edit.undoTo" | "edit.redo")) && !matches!(id, "edit.cut" | "edit.paste" | "edit.pasteSpecial")
        {
            self.pending_move = None;
        }
        let sel_before = self.sel.clone();
        // A rejected command must not persist a new proofing default, including a rejection
        // by the protected-region check after its handler has succeeded. Undo stays document-only.
        let default_language_before = self.prefs.default_language.clone();
        let run = spec.run;
        let mutates = spec.mutates;
        let ime_caret_before = self.current_ime_caret_state();
        let rev_before = self.rev;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match crate::cmd::canvas::member_command(self, id, params) {
            Some(r) => r,
            None => crate::cmd::column::dispatch(self, id, mutates, run, params),
        }));
        let mut result = match result {
            Ok(r) => r,
            Err(p) => {
                let msg = p.downcast_ref::<&str>().map(ToString::to_string).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_default();
                Err(CmdError::Failed(format!("{id} panicked: {msg}")))
            }
        };
        if self.document_id != home || (result.is_err() && self.order.iter().any(|d| *d >= mark)) {
            return self.finish_elsewhere(
                ElsewhereContext { home, mark, before_doc, blocks_before, default_language_before, pending_application_change_before, move_before },
                result,
            );
        }
        // Restrict Editing: outside the exceptions nothing may change.
        if result.is_ok()
            && guard
            && let Some((before, ..)) = &before_doc
            && !crate::cmd::protect::outside_unchanged(before, &self.doc, &self.author)
        {
            result = Err(CmdError::Disabled(format!("{id}: only the editable regions of this protected document can change")));
        }
        match &result {
            Ok(_) => self.finish_success(SuccessContext {
                id,
                spec,
                before_doc: &before_doc,
                pending_before: &pending_before,
                document_id_before,
                replaces_document,
                dirty_before,
                rev_restore,
                pushed,
                mutates,
                ime_caret_before,
                rev_before,
                sel_before: &sel_before,
            }),
            Err(e) => {
                self.ime_edit_outcome = ImeEditOutcome::default();
                self.pending_ime_application_change = pending_application_change_before;
                self.autocap = None;
                self.prefs.default_language = default_language_before;
                if let Some(epoch) = ime_epoch_before {
                    self.ime_body_epoch = epoch;
                }
                if let Some(math) = math_before {
                    self.math = math;
                }
                if let Some(versions) = versions_before {
                    self.versions = versions;
                }
                if let Some((path, file_name, document_id, password, dirty, bib_style, merge_preview)) = identity_before {
                    self.path = path;
                    self.file_name = file_name;
                    self.document_id = document_id;
                    self.password = password;
                    self.dirty = dirty;
                    self.bib_style = bib_style;
                    self.merge.preview = merge_preview;
                }
                // The chat isn't rolled back (a nested command's message may be shared already),
                // so a chat that changed is still an unsaved change once `dirty` is restored.
                let mut chat_changed = false;
                if let Some((d, s, h, r, t, ev, c)) = before_doc {
                    let chat = self.doc.chat.clone();
                    chat_changed = d.chat != chat;
                    self.doc = d;
                    self.doc.chat = chat;
                    self.sel = s;
                    self.hf_return = hf_return_before;
                    self.history = h;
                    self.redo = r;
                    self.typing_open = t;
                    // The steps the command pushed out are back, so they no longer count as gone.
                    self.undo_evicted = ev;
                    self.column = c;
                    // Its step is gone with them: its undo group has none to merge into.
                    if pushed {
                        self.join_anchor = false;
                    }
                }
                // The command failed, so the tracked move it would have dropped is still there:
                // the paste after it is a move, as it was before the command.
                self.pending_move = move_before;
                if let Some(dirty) = dirty_before {
                    self.dirty = dirty;
                }
                self.dirty |= chat_changed;
                if let Some(rev) = rev_restore {
                    self.restore_rev(rev);
                }
                if chat_changed {
                    // The retained chat is newer than the restored revision: recovery must
                    // write a fresh copy for it (#8297).
                    self.touch();
                }
                if let Some(b) = blocks_before {
                    self.building_blocks = b;
                }
                self.status = e.to_string();
            }
        }
        result
    }

    /// After a command, formatting Backspace carried over stays only where typing would use it
    /// (#6518). One the command left alone is dropped if the caret is elsewhere now (a paste,
    /// Find, Go To); one it changed (Bold, a hyperlink's end) is for the caret it left.
    fn settle_carried(&mut self, before: Option<(Option<CharProps>, Pos)>) {
        if let Some((pending, at)) = before
            && self.pending_at.as_ref() == Some(&at)
            && self.pending != pending
        {
            self.pending_at = Some(self.sel.focus.clone());
        }
        self.drop_stale_carried();
        self.drop_stale_pronoun();
    }

    fn finish_success(&mut self, context: SuccessContext<'_>) {
        let SuccessContext {
            id,
            spec,
            before_doc,
            pending_before,
            document_id_before,
            replaces_document,
            dirty_before,
            rev_restore,
            pushed,
            mutates,
            ime_caret_before,
            rev_before,
            sel_before,
        } = context;
        let mut no_op = false;
        if spec.mutates {
            // Formatting changed while tracking becomes a formatting revision.
            if let Some((before, ..)) = before_doc {
                crate::cmd::fmt_revisions::record(self, id, before);
            }
            self.doc.ensure_nonempty();
            self.doc.prune_text_boxes();
            // Whether the command left the document, the selection and the formatting
            // waiting at the caret as they were. A command that replaces the document —
            // a mail merge, a comparison — is not an edit of this one, whatever the new
            // document holds: `replaces_document` names the commands that may replace
            // it, and `document_id` catches any other that does (through
            // `set_document`, which starts a new history the old one must not overwrite).
            let unchanged = |s: &Session| match (before_doc, pending_before) {
                (Some((doc, sel, _, _, _, _, column)), Some(pending)) => {
                    !replaces_document && s.document_id == document_id_before && s.unchanged(doc, sel, column, pending)
                }
                _ => false,
            };
            let changed = !unchanged(self);
            if changed {
                // The layout the connectors are rerouted against is the new one.
                self.touch();
            }
            // Glued connectors follow the shapes they join.
            let rerouted = crate::cmd::connectors::reroutes_after(id) && crate::cmd::connectors::reroute(self);
            if rerouted {
                self.touch();
            }
            // A command that changed nothing is not an edit (#23): it adds no undo
            // step, marks no unsaved changes, forces no relayout and leaves the redo
            // stack alone. What it left behind is compared with what it started from,
            // after the reroute: a reroute that moved a connector is an edit of its own.
            no_op = !changed && !rerouted && unchanged(self);
            if no_op {
                // The step the dispatch pushed is not an edit: put the stacks back as
                // they were, so the redo stack survives and no step is evicted. The
                // group it belonged to is left without a step of its own, so the next
                // command in it starts one.
                if let Some((_, _, history, redo, typing_open, evicted, _)) = before_doc {
                    self.history = history.clone();
                    self.redo = redo.clone();
                    self.typing_open = *typing_open;
                    self.undo_evicted = *evicted;
                }
                if let Some(dirty) = dirty_before {
                    self.dirty = dirty;
                }
                if let Some(rev) = rev_restore {
                    let touched = self.rev;
                    self.restore_rev(rev);
                    crate::cmd::draw::rekey_lasso(self, touched, rev);
                }
                if pushed {
                    self.join_anchor = false;
                }
            }
            // A successful ordinary mutating command that changed only pending caret formatting
            // is a formatting-only undo step, even after peers edit the shared document.
            if !no_op
                && pushed
                && let Some((doc, ..)) = before_doc
                && let Some(before_pending) = pending_before
                && *before_pending != self.pending
                && !replaces_document
                && self.document_id == document_id_before
                && doc.same_content(&self.doc)
                && let Some(last) = self.history.last_mut()
            {
                std::sync::Arc::make_mut(last).formatting_only = true;
            }
            if !no_op
                && !pushed
                && let Some((doc, ..)) = before_doc
                && self.document_id == document_id_before
                && !doc.same_content(&self.doc)
                && let Some(last) = self.history.last_mut()
            {
                std::sync::Arc::make_mut(last).formatting_only = false;
            }
        }
        self.clamp_selection();
        let mut ime_outcome = self.ime_edit_outcome;
        if ime_outcome.content_changed {
            ime_outcome.state_changed = true;
        }
        // An unclassified mutating command is conservatively a state change. It can make
        // a frame Other, but it can never mint a receipt because `classified` is false.
        // A command that changed nothing is not an edit (#23), so it is not an IME
        // state change either: otherwise Backspace at the document start would still
        // signal an application change and move the settled IME revision.
        if !ime_outcome.classified && mutates && !no_op {
            ime_outcome.state_changed = true;
        }
        ime_outcome.selection_changed = self.current_ime_caret_state() != ime_caret_before;
        self.ime_edit_outcome = ime_outcome;
        if ime_outcome.state_changed {
            let caret = self.current_ime_caret_state();
            self.ime_state_seen = Some(caret);
            self.reset_ime_state_revision();
        }
        if !self.ime_origin && !no_op && (ime_outcome.content_changed || ime_outcome.state_changed || (!ime_outcome.classified && mutates)) {
            self.pending_ime_application_change = true;
        }
        if sel_before.focus.story == StoryRef::Body && self.in_header_footer() {
            self.hf_return = Some(sel_before.clone());
        } else if sel_before.focus.story != StoryRef::Body && !self.in_header_footer() {
            // Back in the body: a header or footer entered next starts its own return position
            // and section, so a stale one cannot steer its section commands.
            self.hf_section = None;
        }
        // A selection command that moves the insertion point ends the typing group, like
        // caret movement: typing, Select, typing are two undo steps (#419).
        if !spec.mutates && self.sel != *sel_before {
            self.typing_open = false;
        }
        if spec.mutates && !no_op && !matches!(id, "edit.undo" | "edit.redo") {
            self.note_edit();
        }
        // Outline view: collapsed headings follow edits; the caret stays where it shows.
        crate::cmd::outline::after_command(self, sel_before, self.rev != rev_before);
        // Extra selected objects last until something else is edited or selected; formatting
        // them keeps them selected, as in Word.
        let keeps_multi_select = matches!(id, "select.addObject" | "arrange.ungroup")
            || (self.sel == *sel_before
                && matches!(
                    id,
                    "shape.fill"
                        | "shape.effects"
                        | "shape.outline"
                        | "shape.size"
                        | "shape.rotation"
                        | "picture.size"
                        | "picture.reset"
                        | "picture.corrections"
                        | "picture.color"
                        | "picture.iconColor"
                        | "picture.effects"
                        | "picture.transparency"
                        | "picture.removeBackground"
                        | "picture.compress"
                        | "picture.style"
                        | "picture.border"
                        | "arrange.rotate"
                        | "arrange.rotation"
                        | "shape.alignText"
                        | "shape.textDirection"
                ));
        if !keeps_multi_select && (spec.mutates || self.sel != *sel_before) {
            self.also_selected.clear();
        }
        // A canvas member stays picked while its canvas does and nothing else is selected.
        if id != "select.member"
            && (self.sel != *sel_before
                || id.starts_with("select.")
                || id.starts_with("caret.")
                || matches!(id, "edit.undo" | "edit.undoTo" | "edit.redo"))
        {
            self.member = None;
        }
        self.note_typing(id, before_doc.as_ref().map(|b| &b.0), sel_before);
    }

    /// The end of [`Session::run`] for a command that ended up in another document than it
    /// started in (it opened, made, switched to or closed one) or that failed after opening one.
    /// The checks that compare the document before and after the command don't apply.
    /// Succeeded: the first document loses the undo step made for the command when its text is
    /// as it was (opening a document is no edit to undo there). Failed: the documents the command opened close again and the first document is
    /// active and as it was.
    fn finish_elsewhere(&mut self, context: ElsewhereContext, result: Result<Value, CmdError>) -> Result<Value, CmdError> {
        let ElsewhereContext { home, mark, before_doc, blocks_before, default_language_before, pending_application_change_before, move_before } =
            context;
        // Another document is a state change the input method has to see, never an IME edit.
        self.ime_edit_outcome = ImeEditOutcome::default();
        match &result {
            Ok(_) => {
                self.put_back_parked(home, before_doc);
                self.clamp_selection();
                self.ime_state_seen = Some(self.current_ime_caret_state());
                self.reset_ime_state_revision();
                if !self.ime_origin {
                    self.pending_ime_application_change = true;
                }
            }
            Err(e) => {
                self.pending_ime_application_change = pending_application_change_before;
                self.autocap = None;
                self.prefs.default_language = default_language_before;
                if self.is_open(home) {
                    let _ = self.switch_to(home);
                    let opened: Vec<u64> = self.order.iter().copied().filter(|d| *d >= mark && *d != home).collect();
                    for d in opened {
                        let _ = self.close_document(d);
                    }
                    if let Some((d, s, h, r, t, ev, c)) = before_doc {
                        // The chat isn't rolled back (its changes may have been shared already).
                        let chat = self.doc.chat.clone();
                        self.doc = d;
                        self.doc.chat = chat;
                        self.sel = s;
                        self.history = h;
                        self.redo = r;
                        self.typing_open = t;
                        self.undo_evicted = ev;
                        self.column = c;
                    }
                    // The command failed, so the tracked move it would have dropped is still
                    // there: the paste after it is a move, as it was before the command.
                    self.pending_move = move_before;
                }
                if let Some(b) = blocks_before {
                    self.building_blocks = b;
                }
                self.status = e.to_string();
            }
        }
        result
    }
}
