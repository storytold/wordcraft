use super::doc_state::{ColumnBlock, MathEdit, Selection, StashedResults, TypedWord};
use super::ime_state::ImeCaretState;
use super::snapshot_types::RunSnapshot;
use super::{CharProps, CmdError, Document, Fragment, ImeEditOutcome, Pos, Session, StoryRef, Value, document_id_mark};
use crate::CommandSpec;
use crate::cmd::defaults::TemplateEdit;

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
    /// The selection the command recorded after its edit (`Session::edit_after`).
    edit_after: Option<Selection>,
    results_selection_before: Option<(Pos, Pos)>,
}

type MdSnapshot = (Option<crate::cmd::md_source::MdSource>, Option<crate::cmd::md_source::FileText>);

struct ElsewhereContext<'a> {
    id: &'a str,
    home: u64,
    mark: u64,
    before_doc: Option<RunSnapshot>,
    /// Track Changes was off and Restrict Editing turned it on for the command.
    forced_tracking: bool,
    find_before: Option<StashedResults>,
    rev_restore: Option<u64>,
    dirty_before: Option<bool>,
    math_before: Option<Option<MathEdit>>,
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
    /// it was; a panic inside a command, or in the checks and hooks around it, becomes an error.
    pub fn run(&mut self, id: &str, params: &Value) -> Result<Value, CmdError> {
        // Panics in the command and the work after it are caught inside, with the document
        // restored; this catches the rest (the Markdown source, `enabled` and protection
        // pre-checks) (#3721).
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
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
                    "review.nextChange"
                        | "review.previousChange"
                        | "review.accept"
                        | "review.reject"
                        | "review.acceptAndNext"
                        | "review.rejectAndNext"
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
        }))
        .unwrap_or_else(|p| Err(panicked(id, &*p)))
    }

    /// Dispatches `id` through the command registry with transactional rollback on failure,
    /// tracking history, undo checkpoints, and IME outcomes. `run` without its outer panic guard:
    /// the checks, the guarded dispatch and the hooks after it.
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
        let forced_tracking = spec.mutates && self.doc.settings.protection.as_deref() == Some("trackedChanges") && !self.doc.settings.track_changes;
        self.doc.settings.track_changes |= forced_tracking;
        self.note_for_macro_and_repeat(id, spec.mutates, params);
        // Typing, caret movement and selection outside the equation commands leave the equation.
        self.leave_math_for_command(id);
        // The undo stacks are snapshotted whole, not as a length: commands run nested commands,
        // whose checkpoints, undos and redos (and evictions at the limit) must be put back too.
        let ime_epoch_before = spec.mutates.then_some(self.ime_body_epoch);
        // Commands may leave an equation (a whole-body replacement) even after they fail; put
        // the editing session back with the document.
        let math_before = spec.mutates.then(|| self.math.clone());
        let md_before = self.md_snapshot(id);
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
        // What the hooks after a command may change, taken before the tweaks below (a caret move
        // closes the typing group) and the dispatch (`select.member` picks a member). Put back only
        // when the work after the command fails, not when its handler does.
        let hooks_before = HookState::of(self);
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
        // A command that doesn't mutate has no document snapshot: what a failed hook puts back.
        let nav_before = (!spec.mutates).then(|| (self.column.clone(), self.math.clone()));
        // The formatting waiting at the caret, for every command: a failed one leaves it as it was.
        let pending_command_before = self.pending.clone();
        let edit_after_before = self.edit_after.take();
        let results_selection_before = spec.mutates.then(|| self.find.results_selection.clone()).flatten();
        // An edit can clear the scoped Find results, not only move their bounds.
        let find_before = spec.mutates.then(|| self.find.scoped_results()).flatten();
        // A rejected command must not persist a new proofing default, including a rejection
        // by the protected-region check after its handler has succeeded. Undo stays document-only.
        let default_language_before = self.prefs.default_language.clone();
        // Set As Default queues its template change; the outermost command writes the queue once
        // its hooks are done, only if it succeeds. A nested command that succeeds hands its queue
        // up to the command that ran it, so a macro failing after a Set As Default leaves the
        // template alone.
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
        // Put back what the command that ran this one had, whatever happens next: only a success
        // passes on this command's own queue and recorded selection.
        let template = std::mem::replace(&mut self.pending_template, template_before);
        let edit_after = std::mem::replace(&mut self.edit_after, edit_after_before);
        let mut result = result.unwrap_or_else(|p| Err(panicked(id, &*p)));
        if self.document_id != home || (result.is_err() && self.order.iter().any(|d| *d >= mark)) {
            // No Set As Default switches documents: whatever it queued is dropped.
            return self.finish_elsewhere(
                ElsewhereContext {
                    id,
                    home,
                    mark,
                    before_doc,
                    forced_tracking,
                    find_before,
                    rev_restore,
                    dirty_before,
                    math_before,
                    blocks_before,
                    default_language_before,
                    pending_application_change_before,
                    move_before,
                },
                result,
            );
        }
        // The protected-region check and the work after a successful command walk the document
        // it produced, so they are guarded too: a panic or refusal there takes the failure path
        // below, which restores the document (#3721).
        if result.is_ok()
            && let Err(e) = self.finish_success_guarded(
                guard,
                template,
                SuccessContext {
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
                    edit_after,
                    results_selection_before,
                },
            )
        {
            // Every edit moves the revision on, so an unmoved one means no position in the document moved.
            if mutates || self.rev == rev_before {
                // A document the command opened behind this one closes again.
                self.close_opened(home, mark, true);
                hooks_before.restore(self);
                if let Some((column, math)) = nav_before {
                    self.sel = sel_before;
                    self.column = column;
                    self.math = math;
                }
            } else {
                // A command without a snapshot to roll back to (such as Undo, Redo, Repeat, a macro or
                // a restored version) changed the document: the positions from before may be gone
                // from it, so what the command did stays whole, the documents it opened included.
                self.also_selected.clear();
                self.member = None;
                self.clamp_selection();
            }
            result = Err(e);
        }
        if let Err(e) = &result {
            self.ime_edit_outcome = ImeEditOutcome::default();
            self.pending_ime_application_change = pending_application_change_before;
            self.autocap = None;
            self.pending = pending_command_before;
            self.prefs.default_language = default_language_before;
            if let Some(epoch) = ime_epoch_before {
                self.ime_body_epoch = epoch;
            }
            if let Some(math) = math_before {
                self.math = math;
            }
            self.restore_md(md_before);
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
                // The undo baseline includes enforced tracking for a successful command only.
                self.doc.settings.track_changes &= !forced_tracking;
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
            // The command failed, so the tracked move it would have dropped is still there: the
            // paste after it is a move, as it was before the command.
            self.pending_move = move_before;
            if let Some(dirty) = dirty_before {
                self.dirty = dirty;
            }
            if let Some(rev) = rev_restore {
                self.restore_find(find_before);
                self.restore_rev(rev);
            }
            if let Some(b) = blocks_before {
                self.building_blocks = b;
            }
            self.status = e.to_string();
        }
        result
    }

    /// The protected-region check, [`Self::finish_success`] and the Normal template's write, under
    /// their own panic guard (#3721). The template is written last: no rollback takes a written
    /// file back, so everything that can still fail the command comes before it. The caller puts
    /// back what a refusal, a failed write or a panic leaves behind.
    fn finish_success_guarded(&mut self, guard: bool, template: Vec<TemplateEdit>, context: SuccessContext<'_>) -> Result<(), CmdError> {
        let id = context.id;
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // Restrict Editing: outside the exceptions nothing may change.
            if guard
                && let Some((before, ..)) = context.before_doc
                && !crate::cmd::protect::outside_unchanged(before, &self.doc, &self.author)
            {
                return Err(CmdError::Disabled(format!("{id}: only the editable regions of this protected document can change")));
            }
            self.finish_success(context);
            #[cfg(test)]
            injected_panic(&PANIC_AFTER_COMMAND, "after-command");
            self.settle_template(id, template)
        }))
        .unwrap_or_else(|p| Err(panicked(id, &*p)))
    }

    /// Macro recording and Repeat: notes the command for both, with no password.
    fn note_for_macro_and_repeat(&mut self, id: &str, mutates: bool, params: &Value) {
        // Macro recording and Repeat.
        // Set As Default and Reset change the Normal template, not the document: Repeat or a macro
        // replaying one would rewrite the person's defaults unasked (#4237 review).
        let template_command = id.ends_with(".setDefault") || id == "defaults.reset";
        let record = !matches!(id, "tools.recordMacro" | "tools.macros" | "edit.undo" | "edit.redo" | "edit.repeat")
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
        if record && let Some((_, steps)) = self.recording.as_mut() {
            steps.push((id.to_string(), kept()));
        }
        if mutates && !template_command && !matches!(id, "edit.undo" | "edit.redo" | "edit.repeat") {
            self.last_command = Some((id.to_string(), kept()));
        }
    }

    /// After a command succeeded: hands its queued Normal template change up to the command that
    /// ran it or, at the outermost command, writes it (#4237). A failed write fails the command. Reading and merging the stored
    /// template is input-driven; a panic there gets its own message.
    fn settle_template(&mut self, id: &str, template: Vec<TemplateEdit>) -> Result<(), CmdError> {
        if template.is_empty() {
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
            edit_after,
            results_selection_before,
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
        self.clamp_selection();
        let edit_after = edit_after.unwrap_or_else(|| self.sel.clone());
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
    fn finish_elsewhere(&mut self, context: ElsewhereContext<'_>, result: Result<Value, CmdError>) -> Result<Value, CmdError> {
        let ElsewhereContext {
            id,
            home,
            mark,
            before_doc,
            forced_tracking,
            find_before,
            rev_restore,
            dirty_before,
            math_before,
            blocks_before,
            default_language_before,
            pending_application_change_before,
            move_before,
        } = context;
        // Another document is a state change the input method has to see, never an IME edit.
        self.ime_edit_outcome = ImeEditOutcome::default();
        let mut result = result;
        let succeeded = result.is_ok();
        if succeeded {
            // Guarded like the work after a command in `run` (#3721): a panic here closes what the
            // command opened (unless it has unsaved changes) and puts the first document back, as a failed command does. The
            // snapshot is cloned (its blocks are shared) so the failure path still has it.
            let snapshot = before_doc.clone();
            if let Err(p) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.settle_elsewhere(home, snapshot))) {
                result = Err(panicked(id, &*p));
            }
        }
        if let Err(e) = &result {
            self.pending_ime_application_change = pending_application_change_before;
            self.autocap = None;
            self.prefs.default_language = default_language_before;
            if self.is_open(home) {
                let _ = self.switch_to(home);
                self.close_opened(home, mark, succeeded);
                if let Some((d, s, h, r, t, ev, c)) = before_doc {
                    self.doc = d;
                    self.doc.settings.track_changes &= !forced_tracking;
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
                // Layouts made for the edit are not the restored document's.
                if let Some(rev) = rev_restore {
                    self.restore_find(find_before);
                    self.restore_rev(rev);
                }
                if let Some(dirty) = dirty_before {
                    self.dirty = dirty;
                }
                // The equation session parked with the first document may hold the rejected edit.
                if let Some(math) = math_before {
                    self.math = math;
                }
            }
            if let Some(b) = blocks_before {
                self.building_blocks = b;
            }
            self.status = e.to_string();
        }
        result
    }

    /// Leaving Markdown Source applies its text and drops it, and the text command edits it: what
    /// a failed one puts back. Only the toggle touches the file's own text.
    fn md_snapshot(&self, id: &str) -> Option<MdSnapshot> {
        matches!(id, "view.markdownSource" | "view.markdownSourceText")
            .then(|| (self.md_source.clone(), (id == "view.markdownSource").then(|| self.md_file.clone())))
    }

    fn restore_md(&mut self, snapshot: Option<MdSnapshot>) {
        if let Some((src, file)) = snapshot {
            self.md_source = src;
            if let Some(file) = file {
                self.md_file = file;
            }
        }
    }

    /// The scoped Find results a failed edit puts back; with none before it, there are none.
    fn restore_find(&mut self, before: Option<StashedResults>) {
        match before {
            Some(results) => self.find.restore_results(results),
            None => self.find.results_selection = None,
        }
    }

    /// Closes the documents a command opened (ids from `mark` on) other than `home`. After a
    /// command that did its work and failed later, `keep_unsaved` leaves those with unsaved
    /// changes open: closing one would lose text.
    fn close_opened(&mut self, home: u64, mark: u64, keep_unsaved: bool) {
        let opened: Vec<u64> =
            self.order.iter().copied().filter(|d| *d >= mark && *d != home && !(keep_unsaved && self.document_dirty(*d))).collect();
        for d in opened {
            let _ = self.close_document(d);
        }
    }

    /// The success path of [`Self::finish_elsewhere`]: the first document gets its snapshot back
    /// where it is parked, and the input method sees the new document.
    fn settle_elsewhere(&mut self, home: u64, before_doc: Option<RunSnapshot>) {
        self.put_back_parked(home, before_doc);
        self.clamp_selection();
        self.ime_state_seen = Some(self.current_ime_caret_state());
        self.reset_ime_state_revision();
        if !self.ime_origin {
            self.pending_ime_application_change = true;
        }
        #[cfg(test)]
        injected_panic(&PANIC_SETTLING_ELSEWHERE, "settle-elsewhere");
    }
}

/// What the hooks after a command change outside the document snapshot, as it was before the
/// command ran: put back when one of them panics or refuses (#3721).
struct HookState {
    typing_open: bool,
    column_mode: bool,
    collapsed: Vec<(usize, u64)>,
    ime_state_seen: Option<ImeCaretState>,
    ime_state_revision: Option<u64>,
    typing: Option<TypedWord>,
    edit_marks: Vec<Pos>,
    go_back_step: usize,
    hf_return: Option<Selection>,
    hf_section: Option<usize>,
    also_selected: Vec<Pos>,
    member: Option<crate::cmd::canvas::CanvasMember>,
}

impl HookState {
    /// What the after-command hooks may change, as it is before the command runs.
    fn of(s: &Session) -> Self {
        HookState {
            typing_open: s.typing_open,
            column_mode: s.column_mode,
            collapsed: s.view.outline.collapsed.clone(),
            ime_state_seen: s.ime_state_seen.clone(),
            ime_state_revision: s.ime_state_revision,
            typing: s.typing.clone(),
            edit_marks: s.edit_marks.clone(),
            go_back_step: s.go_back_step,
            hf_return: s.hf_return.clone(),
            hf_section: s.hf_section,
            also_selected: s.also_selected.clone(),
            member: s.member.clone(),
        }
    }

    /// Puts back what the hooks changed, after a hook panicked or refused.
    fn restore(self, s: &mut Session) {
        s.typing_open = self.typing_open;
        s.column_mode = self.column_mode;
        s.view.outline.collapsed = self.collapsed;
        s.ime_state_seen = self.ime_state_seen;
        s.ime_state_revision = self.ime_state_revision;
        s.typing = self.typing;
        s.edit_marks = self.edit_marks;
        s.go_back_step = self.go_back_step;
        s.hf_return = self.hf_return;
        s.hf_section = self.hf_section;
        s.also_selected = self.also_selected;
        s.member = self.member;
    }
}

/// The error a caught panic in command `id` becomes.
fn panicked(id: &str, p: &(dyn std::any::Any + Send)) -> CmdError {
    #[cfg(test)]
    PANICS_CAUGHT.with(|n| n.set(n.get() + 1));
    let msg = p.downcast_ref::<&str>().map(ToString::to_string).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_default();
    CmdError::Failed(format!("{id} panicked: {msg}"))
}

#[cfg(test)]
thread_local! {
    /// Tests: the next successful command panics at the end of its after-command hooks (#3721).
    pub(crate) static PANIC_AFTER_COMMAND: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Tests: the next command that ends in another document panics while settling there (#3721).
    pub(crate) static PANIC_SETTLING_ELSEWHERE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Tests: how many panics `Session::run` has caught on this thread.
    pub(crate) static PANICS_CAUGHT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
#[allow(clippy::panic)]
fn injected_panic(flag: &'static std::thread::LocalKey<std::cell::Cell<bool>>, what: &str) {
    if flag.with(|f| f.replace(false)) {
        panic!("injected {what} panic");
    }
}
