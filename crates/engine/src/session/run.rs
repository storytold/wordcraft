use std::collections::HashMap;
use std::sync::Arc;

use super::doc_state::{ColumnBlock, MathEdit, Selection, StashedResults, TypedWord};
use super::ime_state::ImeCaretState;
use super::snapshot_types::RunSnapshot;
use super::{CharProps, CmdError, Document, Fragment, ImeEditOutcome, Pos, Session, StoryRef, Value, Widened, document_id_mark};
use crate::CommandSpec;
use crate::cmd::defaults::TemplateEdit;

struct SuccessContext<'a> {
    id: &'a str,
    spec: &'a CommandSpec,
    before_doc: &'a Option<RunSnapshot>,
    pending_before: &'a Option<CharProps>,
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
    /// What the command edited, when that was not the selection (`Session::edit_before`).
    edit_before: Option<Selection>,
    /// The selection the command recorded after its edit (`Session::edit_after`).
    edit_after: Option<Selection>,
    results_selection_before: Option<(Pos, Pos)>,
}

type MdSnapshot = (Option<crate::cmd::md_source::MdSource>, Option<crate::cmd::md_source::FileText>);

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
        // restored; this catches the rest (the Markdown source, `enabled`, `check` and protection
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
            self.settle_carried(carried_before);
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
        // protected, refused by its own check) leave it at the default.
        self.ime_edit_outcome = ImeEditOutcome::default();
        let reg = self.registry.clone();
        // A command with its own check is refused before anything below is spent or cleared: the
        // pending joins, the typing group, Repeat, the macro step and a tracked cut stay as they were.
        if let Some(spec) = reg.get(id)
            && let Some(check) = spec.check
        {
            if let Some(why) = (spec.enabled)(self) {
                return Err(CmdError::Disabled(format!("{id}: {why}")));
            }
            check(self, params)?;
        }
        let join = std::mem::take(&mut self.join_next);
        // The equation replacement promise is not a generic undo join: only the command that
        // actually types into the equation may consume it. Any other command discards it.
        let equation_join = std::mem::take(&mut self.equation_join_next);
        // The body replacement promise is likewise scoped: only the `text.insert` at the
        // selection the deletion left may consume it.
        let ime_text_join = self.ime_text_join.take();
        let Some(spec) = reg.get(id) else { return Err(CmdError::Unknown(id.to_string())) };
        let review_target_before = self.review_target.clone();
        self.forget_review_target(id, spec.mutates);
        let join = join
            || (equation_join && matches!(id, "equation.type" | "equation.backspace"))
            || (id == "text.insert" && ime_text_join.as_ref().is_some_and(|sel| sel == &self.sel));
        if let Some(why) = (spec.enabled)(self) {
            return Err(CmdError::Disabled(format!("{id}: {why}")));
        }
        // Restrict Editing: refused outright, or allowed as long as it only edits the exceptions.
        let guard = if spec.mutates { crate::cmd::protect::check_before(self, id, params)? } else { false };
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
        let math_before = self.math.clone().map(|math| (math, self.sel.clone()));
        let math_left_before = self.math_left;
        // Typing, caret movement and selection outside the equation commands leave the equation.
        self.leave_math_for_command(id);
        // The undo stacks are snapshotted whole, not as a length: commands run nested commands,
        // whose checkpoints, undos and redos (and evictions at the limit) must be put back too.
        let before_doc: Option<RunSnapshot> = if spec.mutates {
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
        // The bold waiting at the math caret, like the formatting waiting at a caret in text (⌘B
        // with nothing selected): an undo step restores it, so a command that only changes it is
        // an edit.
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
        // Taken before the tweaks below (a caret move closes the typing group) and the dispatch
        // (`select.member` picks a member).
        let mut before = Before {
            mark,
            mutates: spec.mutates,
            forced_tracking,
            review_target: review_target_before,
            math: math_before,
            math_left: math_left_before,
            blocks: (guard || matches!(id, "edit.spike" | "edit.insertSpike" | "insert.quickParts" | "insert.autoText"))
                .then(|| self.building_blocks.clone()),
            md: self.md_snapshot(id),
            noted: noted_before,
            replaced: replaces_document.then(|| (self.versions.clone(), self.path.clone(), self.file_name.clone(), self.password.clone())),
            ..Before::of(self, before_doc)
        };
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
        before.pushed = pushed;
        let step_depth = self.undo_steps_so_far();
        // Only the paste right after a tracked cut makes it a move. A command that fails
        // changed nothing, so the move it would have dropped is put back (`Before`).
        if (spec.mutates || matches!(id, "edit.undo" | "edit.undoTo" | "edit.redo"))
            && !matches!(id, "edit.cut" | "edit.paste" | "edit.pasteMerge" | "edit.pasteSpecial")
        {
            self.pending_move = None;
        }
        let edited_before = (self.edit_before.take(), self.edit_after.take());
        let results_selection_before = spec.mutates.then(|| self.find.results_selection.clone()).flatten();
        // Set As Default queues its template change; the outermost command writes the queue once
        // its hooks are done, only if it succeeds. A nested command that succeeds hands its queue
        // up to the command that ran it, so a macro failing after a Set As Default leaves the
        // template alone.
        let template_before = std::mem::take(&mut self.pending_template);
        // The requests for the front end this command makes wait in a queue of their own, so one
        // that fails after its work drops them without a copy of what was queued before: a
        // Paste Special request holds the clipboard, a picture up to 96 MB. Those before it wait
        // out of the way and the command's own go behind them once it is done.
        let queue_before = std::mem::take(&mut self.ui_requests);
        let run = spec.run;
        let mutates = spec.mutates;
        let ime_caret_before = self.current_ime_caret_state();
        self.run_depth = self.run_depth.saturating_add(1);
        let _anchor_command = mutates.then(|| self.suspend_text_box_anchor_reuse_for_command());
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match crate::cmd::canvas::member_command(self, id, params) {
            Some(r) => r,
            None => crate::cmd::column::dispatch(self, id, mutates, run, params),
        }));
        self.run_depth = self.run_depth.saturating_sub(1);
        // Put back what the command that ran this one had, whatever happens next: only a success
        // passes on this command's own queue and recorded selection.
        let template = std::mem::replace(&mut self.pending_template, template_before);
        let edit_before = std::mem::replace(&mut self.edit_before, edited_before.0);
        let edit_after = std::mem::replace(&mut self.edit_after, edited_before.1);
        let result = result.unwrap_or_else(|p| Err(panicked(id, &*p)));
        let outcome = 'settled: {
            if self.document_id != home || (result.is_err() && self.order.iter().any(|d| *d >= mark)) {
                // No Set As Default switches documents: whatever it queued is dropped.
                break 'settled self.finish_elsewhere(id, before, result);
            }
            // The protected-region check and the work after a successful command walk the
            // document it produced, so they are guarded too: a panic or refusal there takes the
            // failure path (`take_back`), which restores the document (#3721).
            if result.is_ok()
                && let Err(e) = self.finish_success_guarded(
                    guard,
                    template,
                    SuccessContext {
                        id,
                        spec,
                        before_doc: &before.doc,
                        pending_before: &before.pending.0,
                        math_bold_before,
                        document_id_before,
                        replaces_document,
                        dirty_before,
                        rev_restore,
                        pushed,
                        step_depth,
                        mutates,
                        ime_caret_before,
                        rev_before: before.rev,
                        sel_before: &before.sel,
                        edit_before,
                        edit_after,
                        results_selection_before,
                    },
                )
            {
                self.take_back(before, true, &e);
                break 'settled Err(e);
            }
            if let Err(e) = &result {
                self.take_back(before, false, e);
            }
            result
        };
        // What the command asked the front end for goes behind what was waiting before it; a
        // command that failed in its hooks or while settling has dropped its own (`take_back`).
        let made = std::mem::replace(&mut self.ui_requests, queue_before);
        for request in made {
            self.push_ui_request(request);
        }
        outcome
    }

    /// Takes back a command that failed, in its handler or (`succeeded`) in the work after it: the
    /// one place that decides whether its changes are rolled back or kept, and that does either.
    fn take_back(&mut self, before: Before, succeeded: bool, e: &CmdError) {
        self.status = e.to_string();
        self.ime_edit_outcome = ImeEditOutcome::default();
        // A failed command must not persist a new proofing default, whatever becomes of its edits.
        self.prefs.default_language = before.default_language;
        self.prefs.detect_language = before.detect_language;
        // Repeat and the macro being recorded go back to before the command noted itself.
        self.forget_note(before.mutates, before.noted);
        // Nor may what it asked the front end for still happen (Close, a dialog): its requests
        // are in the queue of their own `run_command` made for it, and the ones from before are
        // not in it.
        if succeeded {
            self.ui_requests.clear();
        }
        // Quick Parts aren't part of the document (the Spike).
        if let Some(blocks) = before.blocks {
            self.building_blocks = blocks;
        }
        // The document it started in is gone when a file was opened in place of an untouched blank
        // one: there is nothing to go back to.
        if self.switch_to(before.home).is_err() {
            self.autocap = None;
            return;
        }
        self.autocap = None;
        // Every edit moves the revision on, so an unmoved one means no position in the document moved.
        let rolled_back = before.mutates || self.rev == before.rev;
        if rolled_back || !succeeded {
            self.close_opened(before.home, before.mark, succeeded);
        }
        if !rolled_back {
            // A command without a snapshot to roll back to (such as Undo, Redo, Repeat, a macro or
            // a restored version) changed the document: the positions from before may be gone from
            // it, so what the command did stays whole, with the formatting it left at the caret,
            // the signal to the input method and the documents it opened.
            self.also_selected.clear();
            self.member = None;
            self.clamp_selection();
            return;
        }
        (self.pending, self.pending_at) = before.pending;
        self.pending_move = before.pending_move;
        self.pending_ime_application_change = before.pending_ime_application_change;
        if let Some((src, file)) = before.md {
            self.md_source = src;
            if let Some(file) = file {
                self.md_file = file;
            }
        }
        self.math_left = before.math_left;
        // A command that left an equation and failed goes back into it, even one that is no edit.
        let in_equation = before.math.is_some();
        if let Some((math, sel)) = before.math {
            self.math = Some(math);
            self.sel = sel;
        }
        // A macro whose step fails leaves the caret where its steps put it: only a command that is
        // an edit, or that did its work, takes the rest back.
        if !before.mutates && !succeeded {
            return;
        }
        if !in_equation {
            self.math = None;
            self.sel = before.sel;
        }
        self.column = before.column;
        self.column_mode = before.column_mode;
        self.widened = before.widened;
        self.goal_x = before.goal_x;
        self.page_hint = before.page_hint;
        self.also_selected = before.also_selected;
        self.member = before.member;
        self.view.outline.collapsed = before.collapsed;
        self.view.draw.lasso = before.lasso;
        self.typing = before.typing;
        self.typing_open = before.typing_open;
        self.edit_marks = before.edit_marks;
        self.go_back_step = before.go_back_step;
        self.hf_return = before.hf_return;
        self.hf_section = before.hf_section;
        self.new_header_parts = before.new_header_parts;
        self.review_target = before.review_target;
        self.painter = before.painter;
        self.ime_state_seen = before.ime_state.0;
        self.ime_state_revision = before.ime_state.1;
        self.ime_body_epoch = before.ime_body_epoch;
        // The Find results, with the query and options that produced them, scoped or not: the
        // command can have made a search of its own (`edit.advancedFind` in a selection).
        self.find.restore_results(before.find);
        // Layouts made for the edit are not the restored document's.
        self.restore_rev(before.rev);
        let Some((doc, _, history, redo, _, undo_evicted, _)) = before.doc else { return };
        self.doc = doc;
        // Checked mid-edit, they can carry the revision from before it.
        self.findings = None;
        // The undo baseline includes enforced tracking for a successful command only.
        self.doc.settings.track_changes &= !before.forced_tracking;
        self.history = history;
        self.redo = redo;
        // The steps the command pushed out are back, so they no longer count as gone.
        self.undo_evicted = undo_evicted;
        // Its step is gone with them: its undo group has none to merge into.
        if before.pushed {
            self.join_anchor = false;
        }
        if let Some((versions, path, file_name, password)) = before.replaced {
            self.versions = versions;
            self.path = path;
            self.file_name = file_name;
            self.password = password;
        }
        (self.merge.record, self.merge.preview) = before.merge;
        self.bib_style = before.bib_style;
        (self.originals, self.picture_looks) = before.pictures;
        self.dirty = before.dirty;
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

    /// Restore the previous Repeat target and discard macro steps for an edit that rolled back.
    /// A failed caret or selection command only needs to discard its macro step.
    fn forget_note(&mut self, mutates: bool, (last_command, steps): Noted) {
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
        // Checked replacements carry one-shot document and revision tokens, so replaying them
        // through Repeat or a recorded macro always fails with replacement_conflict.
        let checked_replacement = id == "edit.replaceText";
        let record = !matches!(id, "tools.recordMacro" | "tools.macros" | "edit.undo" | "edit.redo" | "edit.repeat")
            && !template_command
            && !checked_replacement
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
        if checked_replacement {
            self.last_command = None;
        } else if mutates && !template_command && !matches!(id, "edit.undo" | "edit.redo" | "edit.repeat") {
            self.last_command = Some((id.to_string(), kept()));
        }
        previous_steps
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
            edit_before,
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
            let unchanged = |s: &Session| match before_doc {
                Some((doc, sel, _, _, _, _, (column, _))) => {
                    !replaces_document
                        && s.document_id == document_id_before
                        && s.unchanged(doc, sel, column, pending_before)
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
        let edit_before = edit_before.as_ref().unwrap_or(sel_before);
        let edit_after = edit_after.unwrap_or_else(|| self.sel.clone());
        if spec.mutates && !no_op && !matches!(id, "edit.undo" | "edit.redo" | "view.markdownSourceText") && self.undo_steps_so_far() == step_depth {
            self.record_edit_location(pushed, id == "document.setText", edit_before, &edit_after);
        }
        if id == "document.setText" {
            if self.find.results_selection.as_ref().is_some_and(|(a, _)| a.story == StoryRef::Body) {
                self.find.clear_results();
            }
        } else if spec.mutates
            && !no_op
            && let Some((before, ..)) = before_doc
        {
            self.adjust_results_selection(before, Some(edit_before), Some(&edit_after), results_selection_before);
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
    fn finish_elsewhere(&mut self, id: &str, before: Before, result: Result<Value, CmdError>) -> Result<Value, CmdError> {
        // Another document is a state change the input method has to see, never an IME edit.
        self.ime_edit_outcome = ImeEditOutcome::default();
        if let Err(e) = &result {
            self.take_back(before, false, e);
            return result;
        }
        // Guarded like the work after a command in `run` (#3721): a panic here closes what the
        // command opened (unless it has unsaved changes) and puts the first document back, as a
        // failed command does. The snapshot is cloned (its blocks are shared) so the failure path
        // still has it.
        let (home, snapshot) = (before.home, before.doc.clone());
        if let Err(p) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.settle_elsewhere(home, snapshot))) {
            let e = panicked(id, &*p);
            self.take_back(before, true, &e);
            return Err(e);
        }
        result
    }

    /// Leaving Markdown Source applies its text and drops it, and the text command edits it: what
    /// a failed one puts back. Only the toggle touches the file's own text.
    fn md_snapshot(&self, id: &str) -> Option<MdSnapshot> {
        matches!(id, "view.markdownSource" | "view.markdownSourceText")
            .then(|| (self.md_source.clone(), (id == "view.markdownSource").then(|| self.md_file.clone())))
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

/// What [`Session::take_back`] puts back when a command fails: the session as it was before the
/// command ran. Left out on purpose, because a failed command may keep them: what it wrote outside
/// the session (a saved file, with the path and stamp it has now), the clipboard and copied
/// formatting, settings (view, preferences, shortcuts, ribbon) and the mail merge list. Exceptions:
/// the default proofing language and the auto-detect preference are always put back, and so are
/// Repeat and the macro being recorded (`noted`); for the commands that can replace the document,
/// so are the saved versions, the path, the file name and the password to save with (`replaced`).
/// The Find query and options go back with the results they produced (`find`), and the requests
/// for the front end are in a queue of their own for the command (see `run_command`).
struct Before {
    /// The document the command started in, and the first id a document it opens can have.
    home: u64,
    mark: u64,
    mutates: bool,
    rev: u64,
    /// The document, undo and redo stacks and column selection, for a command that mutates.
    doc: Option<RunSnapshot>,
    /// Track Changes was off and Restrict Editing turned it on for the command.
    forced_tracking: bool,
    /// The command pushed an undo step.
    pushed: bool,
    dirty: bool,
    sel: Selection,
    column: Option<ColumnBlock>,
    column_mode: bool,
    widened: Option<Widened>,
    /// The open equation and the selection in it, before the command left it, and `math_left`.
    math: Option<(MathEdit, Selection)>,
    math_left: bool,
    goal_x: Option<f32>,
    page_hint: usize,
    also_selected: Vec<Pos>,
    member: Option<crate::cmd::canvas::CanvasMember>,
    /// The formatting waiting at the caret, and where Backspace carried it over.
    pending: (Option<CharProps>, Option<Pos>),
    pending_move: Option<crate::cmd::moves::PendingMove>,
    painter: Painter,
    review_target: Option<crate::cmd::review::ReviewTarget>,
    collapsed: Vec<(usize, u64)>,
    lasso: Option<crate::cmd::draw::LassoSelection>,
    typing: Option<TypedWord>,
    typing_open: bool,
    edit_marks: Vec<Pos>,
    go_back_step: usize,
    hf_return: Option<Selection>,
    hf_section: Option<usize>,
    new_header_parts: Vec<u32>,
    /// `ime_state_seen` and `ime_state_revision`.
    ime_state: (Option<ImeCaretState>, Option<u64>),
    ime_body_epoch: u64,
    pending_ime_application_change: bool,
    default_language: Option<String>,
    detect_language: bool,
    /// What Repeat and the macro being recorded held before the command noted itself.
    noted: Noted,
    bib_style: String,
    /// The record the merge fields show, and whether they do.
    merge: (usize, bool),
    /// `originals` and `picture_looks`.
    pictures: Pictures,
    /// The results of the last Find and the search that made them: a command that fails after
    /// its own search leaves neither.
    find: StashedResults,
    /// Quick Parts, for the commands that can change them.
    blocks: Option<std::collections::BTreeMap<String, Fragment>>,
    md: Option<MdSnapshot>,
    /// The versions, path, name and password, for the commands that can make the
    /// document another one.
    replaced: Option<Replaced>,
}

type Noted = (Option<(String, Value)>, Option<usize>);
type Painter = Option<(CharProps, Option<wordcraft_doc::props::ParaProps>, bool)>;
type Pictures = (Arc<HashMap<String, String>>, Arc<HashMap<String, crate::cmd::objects::PictureLook>>);
type Replaced = (Vec<(String, String, Document)>, Option<std::path::PathBuf>, Option<String>, Option<crate::io::Password>);

impl Before {
    /// The session as it is now, with `doc` its document snapshot. What depends on the command
    /// is left empty.
    fn of(s: &Session, doc: Option<RunSnapshot>) -> Self {
        Before {
            home: s.document_id,
            mark: 0,
            mutates: false,
            rev: s.rev,
            doc,
            forced_tracking: false,
            pushed: false,
            dirty: s.dirty,
            sel: s.sel.clone(),
            column: s.column.clone(),
            column_mode: s.column_mode,
            widened: s.widened.clone(),
            math: None,
            math_left: false,
            goal_x: s.goal_x,
            page_hint: s.page_hint,
            also_selected: s.also_selected.clone(),
            member: s.member.clone(),
            pending: (s.pending.clone(), s.pending_at.clone()),
            pending_move: s.pending_move.clone(),
            painter: s.painter.clone(),
            review_target: None,
            collapsed: s.view.outline.collapsed.clone(),
            lasso: s.view.draw.lasso.clone(),
            typing: s.typing.clone(),
            typing_open: s.typing_open,
            edit_marks: s.edit_marks.clone(),
            go_back_step: s.go_back_step,
            hf_return: s.hf_return.clone(),
            hf_section: s.hf_section,
            new_header_parts: s.new_header_parts.clone(),
            ime_state: (s.ime_state_seen.clone(), s.ime_state_revision),
            ime_body_epoch: s.ime_body_epoch,
            pending_ime_application_change: s.pending_ime_application_change,
            default_language: s.prefs.default_language.clone(),
            detect_language: s.prefs.detect_language,
            noted: (None, None),
            bib_style: s.bib_style.clone(),
            merge: (s.merge.record, s.merge.preview),
            pictures: (s.originals.clone(), s.picture_looks.clone()),
            find: s.find.saved_results(),
            blocks: None,
            md: None,
            replaced: None,
        }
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
fn injected_panic(flag: &'static std::thread::LocalKey<std::cell::Cell<bool>>, what: &str) {
    if flag.with(|f| f.replace(false)) {
        panic!("injected {what} panic");
    }
}

#[cfg(test)]
mod tests;
