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

/// The recording state before a command was noted, so a failed command can undo it.
struct NoteBefore {
    last_command: Option<(String, Value)>,
    recorded_steps: usize,
    /// A stamped Apply rejected for a stale preview must not stay replayable without its stamp.
    stamped_apply: bool,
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
        // #10131 review 4904552713: the mutating dispatch clears keyboard column mode before a
        // section command's preflight can refuse it. Restore it on rollback just like sel/column;
        // a successful edit still ends column mode in the dispatch.
        let column_mode_before = self.column_mode;
        let review_target_before = self.review_target.clone();
        let result = self.run_command(id, params, column_mode_before);
        // #10131 review 6318723012: a self-targeted Move that reports zero moved blocks leaves
        // the document and selection where they were, so the navigated change must survive. The
        // dispatcher clears it before the handler runs, and a column dispatch may also restore
        // the selection; restore the target here for that one no-op outcome. A real move still
        // invalidates it below, as any other selection-changing edit does.
        let no_op_move = id == "nav.move"
            && result.as_ref().is_ok_and(|v| v.get("moved").and_then(Value::as_u64) == Some(0));
        // #10131 review 4907467508: every section edit clears the review target before validation.
        // When validation refuses the edit (a locked control, a split bookmark, an out-of-range
        // `before`), the document and selection are rolled back intact, so the navigated change
        // must be restored too — not just for Move. A committed edit still invalidates it below.
        let section_edit = matches!(id, "nav.move" | "nav.remove" | "nav.cut" | "nav.promote" | "nav.demote");
        let rolled_back_section_edit = section_edit
            && result.is_err()
            && self.document_id == document_before
            && self.sel == sel_before;
        let preserve_review_target = no_op_move || rolled_back_section_edit;
        if preserve_review_target {
            self.review_target = review_target_before;
        }
        // A command that moves the selection (a caret or select command, Next Comment, Find…)
        // ends the change Next / Previous Change selected, unless it is that navigation or the
        // Accept or Reject that follows it, which set or end it themselves.
        if !preserve_review_target
            && self.sel != sel_before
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
    fn run_command(&mut self, id: &str, params: &Value, column_mode_before: bool) -> Result<Value, CmdError> {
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
        // A mutating command clears the selected review target before dispatch. Keep the old one
        // so a refused command (e.g. cleanup rejecting an unknown style) leaves Reject pointed at
        // the revision the user selected instead of navigating to another one (#10127 review).
        let review_target_before = self.review_target.clone();
        self.forget_review_target(id, spec.mutates);
        // Snapshot right after this frame's own invalidation. A later change to the target can
        // only have come from a nested edit; a direct refusal leaves this snapshot untouched.
        let review_target_after_forget = self.review_target.clone();
        let join = join
            || (equation_join && matches!(id, "equation.type" | "equation.backspace"))
            || (id == "text.insert" && ime_text_join.as_ref().is_some_and(|sel| sel == &self.sel));
        if let Some(why) = (spec.enabled)(self) {
            // A guard refuses before the handler, so the handler error path below never runs.
            // Restore the target cleared above or the next Reject navigates instead of resolving
            // the revision the user selected (#10127 current-head review).
            self.review_target = review_target_before;
            return Err(CmdError::Disabled(format!("{id}: {why}")));
        }
        // Restrict Editing: refused outright, or allowed as long as it only edits the exceptions.
        let guard = if spec.mutates {
            // Formatting-only protection can refuse here, after the target was cleared and before
            // the handler error path. Restore on that early refusal too (#10127 current-head review).
            match crate::cmd::protect::check_before(self, id, params) {
                Ok(g) => g,
                Err(e) => {
                    self.review_target = review_target_before;
                    return Err(e);
                }
            }
        } else { false };
        // Quick Parts aren't part of the document, so a refused edit puts them back itself (the Spike).
        let blocks_before = guard.then(|| self.building_blocks.clone());
        let forced_tracking = spec.mutates && self.doc.settings.protection.as_deref() == Some("trackedChanges") && !self.doc.settings.track_changes;
        self.doc.settings.track_changes |= forced_tracking;
        // A command rejected after this point (e.g. a stale Apply stamp) must not stay recorded
        // for Repeat or a macro: keep the pre-note state so the failure branch can undo it
        // (#10126 full-review finding 4899367162).
        let note_before = self.note_for_macro_and_repeat(id, spec.mutates, params);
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
                self.column.clone(),
                self.heading_applied.get(&home).cloned(),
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
        // changed nothing, so the move it would have dropped is put back (below).
        let move_before = self.pending_move.clone();
        if (spec.mutates || matches!(id, "edit.undo" | "edit.undoTo" | "edit.redo")) && !matches!(id, "edit.cut" | "edit.paste" | "edit.pasteSpecial")
        {
            self.pending_move = None;
        }
        let sel_before = self.sel.clone();
        let edit_after_before = self.edit_after.take();
        let results_selection_before = spec.mutates.then(|| self.find.results_selection.clone()).flatten();
        // A rejected command must not persist a new proofing default, including a rejection
        // by the protected-region check after its handler has succeeded. Undo stays document-only.
        let default_language_before = self.prefs.default_language.clone();
        // Set As Default queues its template change; the outermost command writes the queue below,
        // only if it succeeds. A nested command that succeeds hands its queue up to the command
        // that ran it, so a macro failing after a Set As Default leaves the template alone.
        let template_before = std::mem::take(&mut self.pending_template);
        let run = spec.run;
        let mutates = spec.mutates;
        let ime_caret_before = self.current_ime_caret_state();
        let rev_before = self.rev;
        self.run_depth = self.run_depth.saturating_add(1);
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
            return self.finish_elsewhere(
                ElsewhereContext { home, mark, before_doc, blocks_before, default_language_before, pending_application_change_before, move_before },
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
        // Selection-only commands that a macro must keep are recorded after success, so a failed
        // one is never saved into the recording (#10127 review).
        if result.is_ok() {
            self.note_successful_selection_for_macro(id, params);
            self.note_successful_cleanup_for_repeat(id, params);
        }
        match &result {
            Ok(_) => self.finish_success(SuccessContext {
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
            }),
            Err(e) => {
                self.edit_after = edit_after_before;
                // A stamped Apply rejected for a stale preview must not stay recorded: the note
                // has its stamp stripped, so replay would bypass the very validation that refused
                // it (#10126 finding 4899367162). A plain Apply stays recorded so Repeat can retry
                // after the user fixes the cause (round-7 finding 4897182122).
                if note_before.stamped_apply {
                    self.last_command = note_before.last_command;
                    if let Some((_, steps)) = self.recording.as_mut() {
                        steps.truncate(note_before.recorded_steps);
                    }
                }
                // Restore for a direct refusal (nothing changed the target after this frame's
                // own `forget_review_target`) and for a frame that rolls its edit back. A pure
                // macro whose earlier nested edit stayed applied really invalidated the target;
                // resurrecting it here makes the next Reject resolve a stale revision (#10127
                // round-9 review).
                if mutates || self.review_target == review_target_after_forget {
                    self.review_target = review_target_before;
                }
                self.ime_edit_outcome = ImeEditOutcome::default();
                self.pending_ime_application_change = pending_application_change_before;
                self.autocap = None;
                self.prefs.default_language = default_language_before;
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
                if let Some((d, s, h, r, t, ev, c, ha)) = before_doc {
                    self.doc = d;
                    self.sel = s;
                    self.hf_return = hf_return_before;
                    self.history = h;
                    self.redo = r;
                    self.typing_open = t;
                    // The steps the command pushed out are back, so they no longer count as gone.
                    self.undo_evicted = ev;
                    self.column = c;
                    // The command's document write was rolled back; its recorded heading paths
                    // must go with it, or a later Repeat skips a write that never committed
                    // (#10126 round-7 review, finding 4897182122).
                    if let Some(h) = ha {
                        self.heading_applied.insert(home, h);
                    } else {
                        self.heading_applied.remove(&document_id_before);
                    }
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

    /// Macro recording and Repeat: notes the command for both, with no password. Returns the
    /// pre-note state so the failure branch can drop the note of a rejected command.
    fn note_for_macro_and_repeat(&mut self, id: &str, mutates: bool, params: &Value) -> NoteBefore {
        // Snapshot the recording state before any note is appended (#10126 finding 4899367162).
        // Only a stamped Apply that fails needs to roll back `last_command`; cloning it for every
        // command copies a multi-megabyte `document.setText` payload on each arrow key (#10126
        // full-review finding 4900807646). Clone it only for that case.
        let stamped_apply = id == "tools.applyHeadingStyles"
            && (params.get("expectedDocId").is_some() || params.get("expectedRev").is_some());
        let before = NoteBefore {
            last_command: if stamped_apply { self.last_command.clone() } else { None },
            recorded_steps: self.recording.as_ref().map(|(_, s)| s.len()).unwrap_or(0),
            stamped_apply,
        };
        // Macro recording and Repeat.
        // Set As Default and Reset change the Normal template, not the document: Repeat or a macro
        // replaying one would rewrite the person's defaults unasked (#4237 review).
        let template_command = id.ends_with(".setDefault") || id == "defaults.reset";
        // `tools.cleanUnusedStyles` is recorded only after the protection post-check accepts
        // it (see note_successful_cleanup_for_repeat); recording it here would save a cleanup
        // that the post-check later rejects and rolls back (#10127 review).
        // `nav.` commands (selection and section navigation) are recorded too: a macro that
        // selects a section before formatting it must replay that selection, not act on whatever
        // happens to be selected next time.
        // `nav.select` is pure but selects a section: like `tools.selectAllTables`, it is
        // recorded only once it succeeded (see note_successful_selection_for_macro), so a failed
        // call (an invalid path) never lands in a macro where replay would abort the whole
        // playback (#10131 review).
        let record = !matches!(
            id,
            "tools.recordMacro" | "tools.macros" | "edit.undo" | "edit.redo" | "edit.repeat" | "tools.cleanUnusedStyles" | "nav.select"
        )
            && !template_command
            && (mutates || id.starts_with("caret.") || id.starts_with("select.") || id.starts_with("nav."));
        // A password never lands in a recorded macro or Repeat. Neither does a preview stamp:
        // `expectedDocId`/`expectedRev` guard only the original dialog submission; replaying a
        // stamped Apply through Repeat or a recorded macro must not resubmit the stale revision
        // and get rejected (#10126 full-review finding 4899313756).
        let kept = || {
            let mut p = params.clone();
            if let Some(m) = p.as_object_mut() {
                m.remove("password");
                m.remove("expectedDocId");
                m.remove("expectedRev");
            }
            p
        };
        if record && let Some((_, steps)) = self.recording.as_mut() {
            let mut step = kept();
            // A nested Apply issued by F4 (Repeat) must keep its replay semantics in a recorded
            // macro: otherwise the macro replays two plain Applies, and the second re-infers h2
            // from the h1 the first just wrote (#10126 full-review finding 4900897062). The
            // internal marker is consumed by the macro runner and never shown in macro definitions.
            if self.replaying && id == "tools.applyHeadingStyles" {
                if let Some(m) = step.as_object_mut() {
                    m.insert("_replay".into(), serde_json::Value::Bool(true));
                }
            }
            steps.push((id.to_string(), step));
        }
        // `tools.cleanUnusedStyles` validates its allowlist inside the handler, so setting the
        // Repeat target here would make F4 retry a rejected cleanup instead of the earlier edit
        // (#10127 full-review finding 4897523212). Its successful handler updates the target.
        if mutates
            && !template_command
            && id != "tools.cleanUnusedStyles"
            && !matches!(id, "edit.undo" | "edit.redo" | "edit.repeat")
        {
            self.last_command = Some((id.to_string(), kept()));
        }
        before
    }

    /// Promote a successful cleanup to the Repeat target. A rejected allowlist must leave the
    /// previous Repeat command in place, but a successful cleanup is still what F4 should redo.
    fn note_successful_cleanup_for_repeat(&mut self, id: &str, params: &Value) {
        if id != "tools.cleanUnusedStyles" {
            return;
        }
        let mut kept = params.clone();
        if let Some(m) = kept.as_object_mut() {
            m.remove("password");
        }
        // Cleanup is only recorded once the protection post-check has accepted it. The
        // pre-run recorder excludes cleanUnusedStyles, so a cleanup that the post-check
        // rejects (and rolls back) never becomes a saved macro step or Repeat target
        // (#10127 review, finding on run.rs:291).
        if let Some((_, steps)) = self.recording.as_mut() {
            steps.push((id.to_string(), kept.clone()));
        }
        self.last_command = Some((id.to_string(), kept));
    }

    /// A pure selection command such as `tools.selectAllTables` must be recorded only when it
    /// succeeds: a failed selection left in a macro would replay before the following formatting
    /// step and silently format a stale selection (#10127 review). It is recorded after the
    /// handler returns Ok, never made a Repeat target (it is not an edit), and keeps passwords out.
    /// `nav.select` is pure too but selects a section; recording it only after success keeps a
    /// failed call (an invalid path) out of a macro, where replay would abort the whole playback
    /// (#10131 review).
    fn note_successful_selection_for_macro(&mut self, id: &str, params: &Value) {
        if !matches!(id, "tools.selectAllTables" | "nav.select") {
            return;
        }
        let mut kept = params.clone();
        if let Some(m) = kept.as_object_mut() {
            m.remove("password");
        }
        if let Some((_, steps)) = self.recording.as_mut() {
            steps.push((id.to_string(), kept));
        }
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
        } = context;
        let mut no_op = false;
        if spec.mutates {
            // Formatting changed while tracking becomes a formatting revision.
            if let Some((before, ..)) = before_doc {
                crate::cmd::fmt_revisions::record(self, id, before);
            }
            // Heading Apply publishes its paragraph revisions from inside the command
            // handler, but the formatting recorder above touches each changed paragraph
            // again to add a tracked change, bumping its rev. Refresh the recorded revs
            // from the final paragraphs so a later Repeat matches the revision that was
            // actually committed (#10126 full-review finding 4900552381).
            if id == "tools.applyHeadingStyles" {
                let doc = self.document_id();
                if let Some(h) = self.heading_applied.get(&doc).cloned() {
                    let mut revs = h.para_revs.clone();
                    // Only paragraphs THIS invocation wrote may have their revision refreshed
                    // after formatting tracking bumped it. `h.paths` also holds historical paths
                    // carried over on Repeat; a different paragraph (e.g. a TOC entry) now at one
                    // of those paths must not have its rev recorded as our product (#10126 full-
                    // review finding 4900807655).
                    for path in &h.current_paths {
                        if let Some(p) = self.doc.para(StoryRef::Body, path) {
                            revs.insert(p.rev);
                        }
                    }
                    if revs != h.para_revs {
                        self.heading_applied.insert(doc, std::sync::Arc::new(crate::session::HeadingApplied {
                            map_sig: h.map_sig.clone(),
                            paths: h.paths.clone(),
                            para_revs: revs,
                            current_paths: h.current_paths.clone(),
                        }));
                    }
                }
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
                (Some((doc, sel, _, _, _, _, column, _)), Some(pending)) => {
                    !replaces_document
                        && s.document_id == document_id_before
                        && s.unchanged(doc, sel, column, pending)
                        && s.math.as_ref().is_none_or(|m| m.bold == math_bold_before)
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
                if let Some((d, _, history, redo, typing_open, evicted, _, ha)) = before_doc {
                    // A no-op can still `touch()` a paragraph and bump its rev even though the
                    // content compares equal (rev is excluded from equality). Restoring only the
                    // provenance leaves a stale identity in the recorded map, so a later replay
                    // re-infers a heading from the prefix and changes the paragraph. Restore the
                    // pre-command document as well (#10126 current-head review).
                    self.doc = d.clone();
                    self.history = history.clone();
                    self.redo = redo.clone();
                    self.typing_open = *typing_open;
                    self.undo_evicted = *evicted;
                    // A no-op left no write behind: keep the provenance exactly as it was, or the
                    // next Repeat would see a fresh signature and re-infer a correctly applied
                    // paragraph (#10126 round-7 review).
                    if let Some(h) = ha {
                        self.heading_applied.insert(document_id_before, h.clone());
                    } else {
                        self.heading_applied.remove(&document_id_before);
                    }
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
        self.clamp_selection();
        let edit_after = self.edit_after.take().unwrap_or_else(|| self.sel.clone());
        self.edit_after = edit_after_before;
        if spec.mutates && !no_op && !matches!(id, "edit.undo" | "edit.redo" | "view.markdownSourceText") && self.undo_steps_so_far() == step_depth {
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
            // A no-op `nav.move` (the destination is inside the moved section: `{"moved": 0}`)
            // leaves the caret where it was. The selected drawing objects stay selected, as they
            // do for an unchanged selection after the formatting commands below (#10131 review).
            || (id == "nav.move" && self.sel == *sel_before)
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
                    if let Some((d, s, h, r, t, ev, c, ha)) = before_doc {
                        self.doc = d;
                        self.sel = s;
                        self.history = h;
                        self.redo = r;
                        self.typing_open = t;
                        self.undo_evicted = ev;
                        self.column = c;
                        if let Some(h) = ha {
                            self.heading_applied.insert(home, h);
                        } else {
                            self.heading_applied.remove(&home);
                        }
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
