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
    /// Bold waiting at the math caret before the command (`MathEdit::bold`).
    math_bold_before: Option<bool>,
    document_id_before: u64,
    replaces_document: bool,
    dirty_before: Option<bool>,
    rev_restore: Option<u64>,
    pushed: bool,
    step_depth: u64,
    mutates: bool,
    ime_caret_before: ImeCaretState,
    rev_before: u64,
    sel_before: &'a Selection,
    edit_after_before: Option<Selection>,
    results_selection_before: Option<(Pos, Pos)>,
    /// Whether the connector reroute (run before the protected-region check) moved a connector.
    rerouted: bool,
    /// Whether that reroute's layout refresh already touched the document (so `finish_success`
    /// does not touch it a second time for the same change).
    reroute_touched: bool,
}

struct ElsewhereContext {
    home: u64,
    mark: u64,
    before_doc: Option<RunSnapshot>,
    blocks_before: Option<std::collections::BTreeMap<String, Fragment>>,
    default_language_before: Option<String>,
    detect_language_before: bool,
    pending_application_change_before: bool,
    /// The tracked move the command would have dropped, put back when it fails.
    move_before: Option<crate::cmd::moves::PendingMove>,
}

impl Session {
    /// Leave an active equation editing session, putting the selection after the equation.
    /// Shared by the command that moves out of an equation and gesture commands that write a
    /// selection of their own.
    pub(crate) fn leave_math(&mut self) {
        self.math_left = false;
        if let Some(m) = self.math.take() {
            let off = m.at.off + wordcraft_doc::para::OBJ.len_utf8();
            self.sel = Selection::caret(Pos { off, ..m.at });
            self.math_left = true;
        }
    }

    fn leave_math_for_command(&mut self, id: &str) {
        if id.starts_with("text.")
            || id.starts_with("caret.")
            || id.starts_with("select.")
            || (id.starts_with("edit.paste") && id != "edit.pasteFormat")
        {
            self.leave_math();
        } else {
            self.math_left = false;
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
    pub fn run(&mut self, id: &str, params: &Value) -> Result<Value, CmdError> {
        if self.md_source.is_some()
            && let Some(mutates) = self.registry.get(id).map(|spec| spec.mutates)
        {
            crate::cmd::md_source::before_command(self, id, mutates)?;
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
        let waiting_before = (self.pending.clone(), self.pending_at.clone());
        let sel_before = self.sel.clone();
        let result = self.run_command(id, params);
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
            (self.pending, self.pending_at) = waiting_before;
        }
        result
    }

    /// Dispatches `id` through the command registry with transactional rollback on failure,
    /// tracking history, undo checkpoints, and IME outcomes.
    fn run_command(&mut self, id: &str, params: &Value) -> Result<Value, CmdError> {
        // The document the command starts in, and the first id a document it opens can have.
        let home = self.document_id;
        self.selection_only_edit = false;
        self.gesture_refused = false;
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
        let forced_tracking = spec.mutates && self.doc.settings.protection.as_deref() == Some("trackedChanges") && !self.doc.settings.track_changes;
        self.doc.settings.track_changes |= forced_tracking;
        // What Repeat and the macro being recorded held before this command noted itself: a
        // command that fails and is rolled back leaves no trace in either.
        // Only mutating commands replace Repeat. Caret and selection commands can still add a
        // macro step, while a macro runner may leave its successful prefix in the document.
        let last_command = self.last_command.as_ref().filter(|_| spec.mutates).cloned();
        let noted_before = (last_command, self.note_for_macro_and_repeat(id, spec.mutates, params));
        // Capture the math state and caret before `leave_math_for_command` runs, so a failed
        // command that leaves an equation puts both (and `math_left`) back as they were.
        let math_before = self.math.clone();
        let sel_before_math_leave = self.sel.clone();
        let math_left_before = self.math_left;
        // Typing, caret movement and selection outside the equation commands leave the equation.
        self.leave_math_for_command(id);
        // The undo stacks are snapshotted whole, not as a length: commands run nested commands,
        // whose checkpoints, undos and redos (and evictions at the limit) must be put back too.
        let ime_epoch_before = spec.mutates.then_some(self.ime_body_epoch);
        // A header or footer edit can take its saved body selection before the protection check.
        let hf_return_before = spec.mutates.then(|| self.hf_return.clone()).flatten();
        let mut before_doc: Option<RunSnapshot> = if spec.mutates {
            Some((
                self.doc.clone(),
                self.sel.clone(),
                self.history.clone(),
                self.redo.clone(),
                self.typing_open,
                self.undo_evicted,
                (self.column.clone(), self.column_mode),
            ))
        } else {
            None
        };
        // The formatting waiting at the caret (⌘B with nothing selected): an undo step restores
        // it, so a command that only changes it is an edit.
        let pending_before = spec.mutates.then(|| self.pending.clone());
        // So is the bold waiting at the math caret.
        let math_bold_before = self.math.as_ref().and_then(|m| m.bold);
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
        let step_depth = self.undo_steps_so_far();
        // Only the paste right after a tracked cut makes it a move. A command that fails
        // changed nothing, so the move it would have dropped is put back (below). Undo and Redo
        // are settled further down by what history restored: a step that only moved the
        // selection keeps the cut's pending link, a step that restored content ends it.
        let move_before = self.pending_move.clone();
        let undo_or_redo = matches!(id, "edit.undo" | "edit.undoTo" | "edit.redo");
        // Undo, Undo Actions and Redo are pure commands with no `before_doc` snapshot, so keep
        // the pre-command document for the pending-cut check below.
        let undo_baseline = self.undo_baseline(undo_or_redo);
        if spec.mutates && !undo_or_redo && !matches!(id, "edit.cut" | "edit.paste" | "edit.pasteSpecial") {
            self.pending_move = None;
        }
        let sel_before = self.sel.clone();
        let edit_after_before = self.edit_after.take();
        let results_selection_before = spec.mutates.then(|| self.find.results_selection.clone()).flatten();
        // A rejected command must not persist a new proofing default or auto-detect preference,
        // including a rejection by the protected-region check after its handler has succeeded.
        // Undo stays document-only.
        let default_language_before = self.prefs.default_language.clone();
        let detect_language_before = self.prefs.detect_language;
        // Set As Default queues its template change; the outermost command writes the queue below,
        // only if it succeeds. A nested command that succeeds hands its queue up to the command
        // that ran it, so a macro failing after a Set As Default leaves the template alone.
        let template_before = std::mem::take(&mut self.pending_template);
        let run = spec.run;
        let mutates = spec.mutates;
        let ime_caret_before = self.current_ime_caret_state();
        let rev_before = self.rev;
        self.run_depth = self.run_depth.saturating_add(1);
        let _anchor_command = mutates.then(|| self.suspend_text_box_anchor_reuse_for_command());
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match crate::cmd::canvas::member_command(self, id, params) {
            Some(r) => r,
            None => crate::cmd::column::dispatch(self, id, mutates, run, params),
        }));
        self.run_depth = self.run_depth.saturating_sub(1);
        let mut result = match result {
            Ok(r) => r,
            Err(p) => {
                let msg = p.downcast_ref::<&str>().map(ToString::to_string).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_default();
                Err(CmdError::Failed(format!("{id} panicked: {msg}")))
            }
        };
        let elsewhere = self.document_id != home || (result.is_err() && self.order.iter().any(|d| *d >= mark));
        // Glued connectors follow the shapes they join. The reroute writes connector geometry,
        // so it runs before the protected-region check below: a reroute that changes content
        // outside the editable exceptions then fails the command and rolls back like any other.
        let (rerouted, reroute_touched) = self.reroute_before_check(id, spec.mutates, result.is_ok(), elsewhere, &before_doc);
        // Restrict Editing: outside the exceptions nothing may change.
        if !elsewhere
            && result.is_ok()
            && guard
            && let Some((before, ..)) = &before_doc
            && !crate::cmd::protect::outside_unchanged(before, &self.doc, &self.author)
        {
            result = Err(CmdError::Disabled(format!("{id}: only the editable regions of this protected document can change")));
        }
        // The undo baseline includes enforced tracking for a successful command.
        // When the command fails, restore the document's original tracking setting.
        if forced_tracking
            && result.is_err()
            && let Some((doc, ..)) = &mut before_doc
        {
            doc.settings.track_changes = false;
        }
        if elsewhere {
            // No Set As Default switches documents: whatever it queued is dropped.
            self.edit_after = edit_after_before;
            self.pending_template = template_before;
            if result.is_err() {
                self.forget_note(spec.mutates, noted_before);
            }
            return self.finish_elsewhere(
                ElsewhereContext {
                    home,
                    mark,
                    before_doc,
                    blocks_before,
                    default_language_before,
                    detect_language_before,
                    pending_application_change_before,
                    move_before,
                },
                result,
            );
        }
        // The Normal template is written only now that the command has succeeded and passed the
        // post-check; a failed write fails the command, which then rolls the document back. A
        // nested command's queue goes to the command that ran it. Reading and merging the stored
        // template is input-driven, so it runs under the same panic guard as the command.
        if let Err(e) = self.settle_template(id, template_before, result.is_ok()) {
            result = Err(e);
        }
        let preserve_pending_move = self.selection_only_edit || self.gesture_refused;
        match &result {
            Ok(_) => {
                self.finish_success(SuccessContext {
                    id,
                    spec,
                    before_doc: &before_doc,
                    pending_before: &pending_before,
                    math_bold_before,
                    document_id_before,
                    replaces_document,
                    dirty_before,
                    rev_restore,
                    pushed,
                    step_depth,
                    mutates,
                    ime_caret_before,
                    rev_before,
                    sel_before: &sel_before,
                    edit_after_before,
                    results_selection_before,
                    rerouted,
                    reroute_touched,
                });
                if preserve_pending_move {
                    self.pending_move = move_before;
                }
                self.settle_tracked_move_after_undo(undo_baseline.as_ref());
            }
            Err(e) => {
                self.selection_only_edit = false;
                self.forget_note(spec.mutates, noted_before);
                self.edit_after = edit_after_before;
                self.ime_edit_outcome = ImeEditOutcome::default();
                self.pending_ime_application_change = pending_application_change_before;
                self.autocap = None;
                self.prefs.default_language = default_language_before;
                self.prefs.detect_language = detect_language_before;
                if let Some(epoch) = ime_epoch_before {
                    self.ime_body_epoch = epoch;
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
                if let Some((d, s, h, r, t, ev, c)) = before_doc {
                    self.doc = d;
                    self.sel = s;
                    self.hf_return = hf_return_before;
                    self.history = h;
                    self.redo = r;
                    self.typing_open = t;
                    // The steps the command pushed out are back, so they no longer count as gone.
                    self.undo_evicted = ev;
                    (self.column, self.column_mode) = c;
                    // Its step is gone with them: its undo group has none to merge into.
                    if pushed {
                        self.join_anchor = false;
                    }
                }
                self.math = math_before;
                self.math_left = math_left_before;
                if self.math.is_some() {
                    self.sel = sel_before_math_leave;
                }
                // The command failed, so the tracked move it would have dropped is still there:
                // the paste after it is a move, as it was before the command.
                self.pending_move = move_before;
                if let Some(dirty) = dirty_before {
                    self.dirty = dirty;
                }
                if let Some(rev) = rev_restore {
                    self.restore_rev(rev);
                }
                if spec.mutates {
                    self.find.results_selection = results_selection_before;
                }
                if let Some(b) = blocks_before {
                    self.building_blocks = b;
                }
                self.status = e.to_string();
            }
        }
        result
    }

    /// Glued connectors follow the shapes they join: reroute them before the protected-region
    /// check, so a reroute that changes content outside the editable exceptions fails the command
    /// and rolls back like any other protected change. Returns whether a connector moved, and
    /// whether the layout refresh for the command's own change already touched the document.
    fn reroute_before_check(&mut self, id: &str, mutates: bool, ok: bool, elsewhere: bool, before_doc: &Option<RunSnapshot>) -> (bool, bool) {
        // A recognised gesture (a circle, a caret, a cross-out) moves the selection or the text; it
        // never moves a drawing, so it takes no connector finalizer. A stale connector outside an
        // editable exception therefore cannot refuse a legitimate text edit, and a circle never
        // rewrites a connector's stored frame.
        if !ok
            || elsewhere
            || !mutates
            || self.gesture_refused
            || self.selection_only_edit
            || id == "draw.actionPenStroke"
            || !crate::cmd::connectors::reroutes_after(id)
        {
            return (false, false);
        }
        let touched = before_doc.as_ref().is_some_and(|(before, ..)| !self.doc.same_content(before));
        if touched {
            // The layout the connectors are rerouted against is the new one.
            self.touch();
        }
        (crate::cmd::connectors::reroute(self), touched)
    }

    /// The pre-command document a history command (Undo, Undo Actions, Redo) restores from, for
    /// the pending-cut check; `None` when there is no pending link to keep or end.
    /// Prune unreferenced text boxes and keep the document nonempty after a mutating command.
    /// A selection-only gesture changed no content and takes no cleanup, so pruning an
    /// unreferenced text box or adding the empty paragraph never writes protected content the
    /// region check has already passed.
    fn cleanup_document(&mut self, selection_only: bool) {
        if !selection_only {
            self.doc.ensure_nonempty();
            self.doc.prune_text_boxes();
        }
    }

    fn undo_baseline(&self, undo_or_redo: bool) -> Option<Document> {
        if undo_or_redo && self.pending_move.is_some() { Some(self.doc.clone()) } else { None }
    }

    /// Undo/Redo that restores content ends the pending link from a tracked cut to its paste;
    /// one that only restored the selection (an Action Pen step) leaves the link for the next paste.
    fn settle_tracked_move_after_undo(&mut self, baseline: Option<&Document>) {
        if let Some(before) = baseline
            && !self.doc.same_content(before)
        {
            self.pending_move = None;
        }
    }

    /// Marks a pushed selection-only step, or clears a step a joined content edit turned into
    /// an edit. Kept out of `finish_success` so its cognitive complexity stays bounded.
    fn note_selection_only_step(&mut self, selection_only: bool, pushed: bool, no_op: bool, mutates: bool, rerouted: bool) {
        if selection_only && pushed && !no_op && !rerouted {
            self.mark_selection_only_step();
        } else if mutates && !pushed && !selection_only && !no_op {
            self.clear_selection_only_step();
        }
    }

    /// Restore the previous Repeat target and discard macro steps for an edit that rolled back.
    /// A failed caret or selection command only needs to discard its macro step.
    fn forget_note(&mut self, mutates: bool, (last_command, steps): (Option<(String, Value)>, Option<usize>)) {
        if mutates {
            self.last_command = last_command;
        }
        if let (Some(len), Some((_, recorded))) = (steps, self.recording.as_mut())
            && recorded.len() >= len
        {
            recorded.truncate(len);
        }
    }

    /// Record the command without its password. Return the macro length to restore on failure.
    fn note_for_macro_and_repeat(&mut self, id: &str, mutates: bool, params: &Value) -> Option<usize> {
        // Set As Default and Reset change the Normal template, not the document: Repeat or a macro
        // replaying one would rewrite the person's defaults unasked (#4237 review).
        let template_command = id.ends_with(".setDefault") || id == "defaults.reset";
        // An Action Pen stroke's raw page points resolve against the layout it was drawn on:
        // repeating or replaying it after a reflow could edit different text, so it is never
        // recorded or kept as the last command.
        let record = !matches!(id, "tools.recordMacro" | "tools.macros" | "edit.undo" | "edit.redo" | "edit.repeat" | "draw.actionPenStroke")
            && !template_command
            && (mutates || id.starts_with("caret.") || id.starts_with("select."));
        // A password never lands in a recorded macro or Repeat.
        let kept = || {
            let mut p = params.clone();
            if let Some(m) = p.as_object_mut() {
                m.remove("password");
            }
            p
        };
        let previous_steps = self.recording.as_ref().filter(|_| record || mutates).map(|(_, steps)| steps.len());
        if record && let Some((_, steps)) = self.recording.as_mut() {
            steps.push((id.to_string(), kept()));
        }
        if mutates && !template_command && !matches!(id, "edit.undo" | "edit.redo" | "edit.repeat" | "draw.actionPenStroke") {
            self.last_command = Some((id.to_string(), kept()));
        }
        previous_steps
    }

    /// After a command: restores the queue it started with (`before`), then, if it succeeded,
    /// hands its queued Normal template change up to the command that ran it or, at the outermost
    /// command, writes it (#4237). A failed command's queue is dropped.
    fn settle_template(&mut self, id: &str, before: Vec<crate::cmd::defaults::TemplateEdit>, succeeded: bool) -> Result<(), CmdError> {
        let template = std::mem::replace(&mut self.pending_template, before);
        if !succeeded || template.is_empty() {
            return Ok(());
        }
        if self.run_depth > 0 {
            self.pending_template.extend(template);
            return Ok(());
        }
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::cmd::defaults::commit_template(self, template)))
            .unwrap_or_else(|_| Err(CmdError::Failed(format!("{id}: the Normal template could not be updated"))))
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
            math_bold_before,
            document_id_before,
            replaces_document,
            dirty_before,
            rev_restore,
            pushed,
            step_depth,
            mutates,
            ime_caret_before,
            rev_before,
            sel_before,
            edit_after_before,
            results_selection_before,
            rerouted,
            reroute_touched,
        } = context;
        let mut selection_only = std::mem::take(&mut self.selection_only_edit);
        let refused = std::mem::take(&mut self.gesture_refused);
        let mut no_op = refused;
        let mut content_changed = false;
        if spec.mutates && !refused {
            // Formatting changed while tracking becomes a formatting revision.
            if let Some((before, ..)) = before_doc {
                crate::cmd::fmt_revisions::record(self, id, before);
            }
            self.cleanup_document(selection_only);
            // Cleanup (pruning unreferenced text boxes, adding the nonempty paragraph) is a
            // content change even when the gesture itself only moved the selection.
            content_changed = before_doc.as_ref().is_some_and(|(doc, ..)| !self.doc.same_content(doc));
            // Whether the command left the document, the selection and the formatting
            // waiting at the caret as they were. A command that replaces the document —
            // a mail merge, a comparison — is not an edit of this one, whatever the new
            // document holds: `replaces_document` names the commands that may replace
            // it, and `document_id` catches any other that does (through
            // `set_document`, which starts a new history the old one must not overwrite).
            let unchanged = |s: &Session| match (before_doc, pending_before) {
                (Some((doc, sel, _, _, _, _, (column, _))), Some(pending)) => {
                    !replaces_document
                        && s.document_id == document_id_before
                        && s.unchanged(doc, sel, column, pending)
                        && s.math.as_ref().is_none_or(|m| m.bold == math_bold_before)
                }
                _ => false,
            };
            let changed = !unchanged(self);
            if changed && (!selection_only || content_changed) && !reroute_touched {
                // The layout the connectors are rerouted against is the new one.
                self.touch();
            }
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
        }
        if rerouted || content_changed {
            // A connector reroute or content cleanup changed the document: report and record it
            // as content, not a selection-only gesture.
            selection_only = false;
        }
        self.clamp_selection();
        let edit_after = self.edit_after.take().unwrap_or_else(|| self.sel.clone());
        self.edit_after = edit_after_before;
        self.note_selection_only_step(selection_only, pushed, no_op, mutates, rerouted);
        if spec.mutates
            && !no_op
            && !selection_only
            && !matches!(id, "edit.undo" | "edit.redo" | "view.markdownSourceText")
            && self.undo_steps_so_far() == step_depth
        {
            self.record_edit_location(pushed, id == "document.setText", sel_before, &edit_after);
        }
        if id == "document.setText" {
            if self.find.results_selection.as_ref().is_some_and(|(a, _)| a.story == StoryRef::Body) {
                self.find.clear_results();
            }
        } else if spec.mutates
            && !no_op
            && let Some((before, ..)) = before_doc
        {
            self.adjust_results_selection(before, Some(sel_before), Some(&edit_after), results_selection_before);
        }
        let mut ime_outcome = self.ime_edit_outcome;
        if ime_outcome.content_changed {
            ime_outcome.state_changed = true;
        }
        // An unclassified mutating command is conservatively a state change. It can make
        // a frame Other, but it can never mint a receipt because `classified` is false.
        // A command that changed nothing is not an edit (#23), so it is not an IME
        // state change either: otherwise Backspace at the document start would still
        // signal an application change and move the settled IME revision.
        if !ime_outcome.classified && mutates && !no_op && !selection_only {
            ime_outcome.state_changed = true;
        }
        ime_outcome.selection_changed = self.current_ime_caret_state() != ime_caret_before;
        self.ime_edit_outcome = ime_outcome;
        if ime_outcome.state_changed {
            let caret = self.current_ime_caret_state();
            self.ime_state_seen = Some(caret);
            self.reset_ime_state_revision();
        }
        if !self.ime_origin
            && !no_op
            && !selection_only
            && (ime_outcome.content_changed || ime_outcome.state_changed || (!ime_outcome.classified && mutates))
        {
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
        if spec.mutates && !no_op && !selection_only && !matches!(id, "edit.undo" | "edit.redo") {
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
        let ElsewhereContext {
            home,
            mark,
            before_doc,
            blocks_before,
            default_language_before,
            detect_language_before,
            pending_application_change_before,
            move_before,
        } = context;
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
                self.prefs.detect_language = detect_language_before;
                if self.is_open(home) {
                    let _ = self.switch_to(home);
                    let opened: Vec<u64> = self.order.iter().copied().filter(|d| *d >= mark && *d != home).collect();
                    for d in opened {
                        let _ = self.close_document(d);
                    }
                    if let Some((d, s, h, r, t, ev, c)) = before_doc {
                        self.doc = d;
                        self.sel = s;
                        self.history = h;
                        self.redo = r;
                        self.typing_open = t;
                        self.undo_evicted = ev;
                        (self.column, self.column_mode) = c;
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
