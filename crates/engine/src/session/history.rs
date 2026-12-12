use super::doc_state::{MAX_UNDO, Selection, UNDO_LIST_MAX, Undo, next_math_session};
use super::{Arc, DirtyState, Document, PendingSave, Pos, Session, StoryRef};
use wordcraft_doc::para::OBJ;
use wordcraft_doc::{InlineObject, Paragraph};

impl Session {
    /// Reconcile direct writes to the public `dirty` field by external callers (such as tests)
    /// before transitioning history or state identity.
    pub(super) fn sync_external_dirty(&mut self) {
        if self.dirty != self.dirty_synced {
            if self.dirty {
                // Pending Markdown Source edits are recorded as one undo step when applied; any
                // other direct dirty write has no undo step, so invalidate earlier saved states.
                if !self.md_source.as_ref().is_some_and(crate::cmd::md_source::MdSource::is_pending) {
                    self.saved_state = None;
                    self.bump_untracked_epoch();
                    self.state_id = self.alloc_state_id();
                }
            } else {
                // Marked clean externally: remember the current state and end any open typing
                // group so a following edit undoes back to this saved state.
                if let Some(seq) = self.alloc_save_seq() {
                    self.confirmed_save_seq = seq;
                    self.saved_state = Some(self.state_id);
                } else {
                    self.saved_state = None;
                }
                self.typing_open = false;
            }
            self.dirty_synced = self.dirty;
        }
    }

    /// Allocate the next monotonic save sequence number for this document; fails closed on
    /// counter exhaustion by saturating [`Self::confirmed_save_seq`].
    fn alloc_save_seq(&mut self) -> Option<u64> {
        match self.save_seq.checked_add(1) {
            Some(next) => {
                self.save_seq = next;
                Some(next)
            }
            None => {
                self.confirmed_save_seq = u64::MAX;
                None
            }
        }
    }

    /// Advance the per-document untracked-invalidation epoch; becomes `None` (fail closed) on
    /// exhaustion so no earlier [`PendingSave`] can match it.
    fn bump_untracked_epoch(&mut self) {
        self.untracked_epoch = self.untracked_epoch.and_then(|e| e.checked_add(1));
    }

    /// Allocate a fresh, never-reused state identity for this document; fails closed on counter
    /// exhaustion by invalidating [`Self::saved_state`].
    pub(super) fn alloc_state_id(&mut self) -> u64 {
        match self.next_state_id.checked_add(1) {
            Some(next) => {
                let id = self.next_state_id;
                self.next_state_id = next;
                id
            }
            None => {
                self.saved_state = None;
                u64::MAX
            }
        }
    }

    /// Snapshot the current state identity, saved point and dirty flag for command rollback.
    pub(super) fn dirty_state(&self) -> DirtyState {
        DirtyState { state_id: self.state_id, saved_state: self.saved_state, dirty: self.dirty }
    }

    /// Restore the state identity, saved point and dirty flag after a no-op or failed command.
    pub(super) fn restore_dirty_state(&mut self, state: DirtyState) {
        self.state_id = state.state_id;
        self.saved_state = state.saved_state;
        self.dirty = state.dirty;
        self.dirty_synced = state.dirty;
    }

    /// Mark the active document state as matching its saved file on disk.
    pub fn mark_saved(&mut self) {
        if let Some(seq) = self.alloc_save_seq() {
            self.confirmed_save_seq = seq;
            self.saved_state = Some(self.state_id);
            self.dirty = false;
            self.dirty_synced = false;
        } else {
            self.saved_state = None;
            self.dirty = true;
            self.dirty_synced = true;
        }
        self.typing_open = false;
    }

    /// Begin an asynchronous save (such as a browser save picker): clears `dirty` optimistically
    /// and closes any open typing group without promoting the current state to [`Self::saved_state`]
    /// until [`Self::confirm_save`] confirms that the save succeeded.
    pub fn begin_save(&mut self) -> PendingSave {
        if self.run_depth == 0 {
            self.sync_external_dirty();
        }
        let seq = self.alloc_save_seq();
        let pending = PendingSave {
            state_id: self.state_id,
            prev_saved: self.saved_state,
            prev_dirty: self.dirty,
            seq,
            prev_confirmed_seq: self.confirmed_save_seq,
            epoch: self.untracked_epoch,
        };
        self.dirty = false;
        self.dirty_synced = false;
        self.typing_open = false;
        pending
    }

    /// Confirm an asynchronous save started by [`Self::begin_save`]: records its state identity as
    /// [`Self::saved_state`] and recomputes `dirty` from `saved_state != Some(state_id)`. Fails
    /// closed when an older save settles after a newer confirmed save (which may have overwritten
    /// disk with stale bytes) or when an untracked invalidation (such as `file.encrypt`) occurred
    /// while the save was in flight.
    pub fn confirm_save(&mut self, pending: PendingSave) {
        if self.run_depth == 0 {
            self.sync_external_dirty();
        }
        let valid_seq = pending.seq.is_some_and(|seq| seq >= self.confirmed_save_seq);
        let valid_epoch = pending.epoch.is_some() && pending.epoch == self.untracked_epoch;
        if !valid_seq || !valid_epoch {
            self.saved_state = None;
            self.dirty = true;
            self.dirty_synced = true;
            return;
        }
        if let Some(seq) = pending.seq {
            self.confirmed_save_seq = seq;
        }
        self.saved_state = Some(pending.state_id);
        let dirty = self.saved_state != Some(self.state_id);
        self.dirty = dirty;
        self.dirty_synced = dirty;
    }

    /// Roll back an asynchronous save started by [`Self::begin_save`] when it fails or is
    /// cancelled before any further edit, untracked invalidation or newer confirmed save occurs;
    /// otherwise fails closed so unsaved changes are never marked clean.
    pub fn cancel_save(&mut self, pending: PendingSave) {
        if self.run_depth == 0 {
            self.sync_external_dirty();
        }
        if self.state_id == pending.state_id
            && pending.epoch.is_some()
            && self.untracked_epoch == pending.epoch
            && self.confirmed_save_seq == pending.prev_confirmed_seq
        {
            self.saved_state = pending.prev_saved;
            self.dirty = pending.prev_dirty;
            self.dirty_synced = pending.prev_dirty;
        } else {
            self.invalidate_saved_state();
        }
    }

    /// Mark the document dirty and invalidate any earlier saved state (for a cancelled/failed
    /// asynchronous save after intervening edits, or a non-history mutation such as changing the
    /// save password or opening an unsaved template, recovery copy or mail merge).
    pub fn invalidate_saved_state(&mut self) {
        self.saved_state = None;
        self.bump_untracked_epoch();
        self.state_id = self.alloc_state_id();
        self.dirty = true;
        self.dirty_synced = true;
    }

    /// Mark the document dirty for pending Markdown Source edits without invalidating
    /// [`Self::saved_state`], because applying the visit records one undoable step back to the
    /// entry state.
    pub fn mark_md_source_dirty(&mut self) {
        if self.run_depth == 0 {
            self.sync_external_dirty();
        }
        self.dirty = true;
        self.dirty_synced = true;
    }

    /// Update the newest undo step's state identity when it was just snapshotted from the current
    /// state (used by Markdown Source after pending edits bumped [`Self::state_id`] before the
    /// visit's single undo checkpoint was taken).
    pub(crate) fn retag_current_undo_step(&mut self, state_id: u64) {
        if let Some(last) = self.history.last_mut()
            && last.state_id == self.state_id
        {
            Arc::make_mut(last).state_id = state_id;
        }
    }

    /// Finish an Undo or Redo step: bump the layout revision and derive `dirty` solely from
    /// whether the restored state's identity matches [`Self::saved_state`].
    fn finish_history_step(&mut self) {
        self.rev = self.rev.wrapping_add(1);
        let dirty = self.saved_state != Some(self.state_id);
        self.dirty = dirty;
        self.dirty_synced = dirty;
    }

    /// Snapshot for undo before a change. Returns whether it took a step: typing that is
    /// already in an open step is not a new one.
    pub fn checkpoint(&mut self, label: &str) -> bool {
        if self.run_depth == 0 {
            self.sync_external_dirty();
        }
        if label == "Typing" && self.typing_open {
            return false;
        }
        self.typing_open = label == "Typing";
        self.history.push(Arc::new(Undo {
            label: label.to_string(),
            doc: self.doc.clone(),
            sel: self.sel.clone(),
            pending: self.pending.clone(),
            pending_at: self.pending_at.clone(),
            column: self.column.clone(),
            state_id: self.state_id,
        }));
        if self.history.len() > MAX_UNDO {
            self.history.remove(0);
            self.undo_evicted += 1;
        }
        self.redo.clear();
        // The newest step is what a joined command merges into.
        self.join_anchor = true;
        true
    }

    /// Take back the newest undo step: a command that joins an earlier step of its own.
    pub(crate) fn drop_last_undo_step(&mut self) {
        self.history.pop();
    }

    /// Record `doc`/`sel` as their own undo step after the fact and close the typing group, so
    /// Undo right after an automatic change (AutoFormat, AutoCorrect) reverts only that change.
    pub fn push_undo(&mut self, label: &str, doc: Document, sel: Selection) {
        if self.run_depth == 0 {
            self.sync_external_dirty();
        }
        let state_id = self.alloc_state_id();
        self.history.push(Arc::new(Undo {
            label: label.to_string(),
            doc,
            sel,
            pending: self.pending.clone(),
            pending_at: self.pending_at.clone(),
            column: None,
            state_id,
        }));
        if self.history.len() > MAX_UNDO {
            self.history.remove(0);
            self.undo_evicted += 1;
        }
        self.typing_open = false;
        self.join_anchor = true;
    }

    /// Make the next mutating command part of the previous undo step instead of a new one, so a
    /// drag that runs a command every frame is a single Undo. Call it on every frame of the drag
    /// except the first; it is consumed by the next `run`.
    pub fn join_next_undo(&mut self) {
        self.join_next = true;
    }

    /// Make the next equation typing command (`equation.type` or `equation.backspace`) join the
    /// previous equation deletion's undo step. Unlike [`Self::join_next_undo`], the promise is
    /// not generic: any other command consumes and discards it, so unrelated edits get their own
    /// checkpoint. A deletion-only IME request therefore cannot leak a join into the next edit.
    pub fn join_next_equation_edit(&mut self) {
        self.equation_join_next = true;
    }

    /// Discard an equation replacement join that received no replacement (for example an empty
    /// commit), so it cannot join a later composition's typing.
    pub fn clear_equation_join(&mut self) {
        self.equation_join_next = false;
    }

    /// Make the next `text.insert` at the current selection join a successful body
    /// `DeleteSurrounding`'s undo step. Unlike [`Self::join_next_undo`], the promise is scoped to
    /// that exact replacement: any other command consumes and discards it, so an intervening
    /// ordinary edit gets its own checkpoint.
    pub fn join_next_ime_text_replacement(&mut self) {
        self.ime_text_join = Some(self.sel.clone());
    }

    /// Whether a body `DeleteSurrounding`'s replacement join is still promised: no command has
    /// consumed it since. The page keeps the erased text's formatting only while this holds.
    pub fn ime_text_join_pending(&self) -> bool {
        self.ime_text_join.is_some()
    }

    /// Discard a body replacement join that received no replacement (an empty or refused
    /// commit, a new request or a refusal), so it cannot join a later composition.
    pub fn clear_ime_text_join(&mut self) {
        self.ime_text_join = None;
    }

    /// Discard every pending IME replacement join. A refused surrounding request supersedes the
    /// composition it interrupts, including any promise from an earlier accepted request.
    pub fn clear_ime_joins(&mut self) {
        self.equation_join_next = false;
        self.ime_text_join = None;
    }

    /// Stamp the document's save metadata (modified time, last modified by, revision; created
    /// when it has none) the way Word does on every save. `file.save` calls it, and so does any
    /// front end that writes the bytes itself (the web build's download, #262). Like Word, the
    /// document also keeps the zoom it is shown at (#995).
    pub fn stamp_save(&mut self) {
        self.doc.settings.zoom = crate::cmd::view::saved_zoom(&self.view);
        let core = &mut self.doc.core;
        core.modified = crate::cmd::saved_iso();
        if core.created.is_empty() {
            core.created = core.modified.clone();
        }
        core.last_modified_by = self.author.clone();
        core.revision = core.revision.saturating_add(1);
    }

    /// Whether typing is still collecting into one undo step (no other command since).
    pub fn typing_open(&self) -> bool {
        self.typing_open
    }

    /// Reopen the typing group when the last undo step is typing, so the keys typed next join
    /// it: after an input method's rewrite was joined to it (`join_next_undo` closes the group).
    pub fn continue_typing(&mut self) {
        if self.undo_label() == Some("Typing") {
            self.typing_open = true;
        }
    }

    /// Close an open typing group (caret moved, other command).
    pub fn close_typing(&mut self) {
        self.typing_open = false;
    }

    pub fn can_undo(&self) -> bool {
        !self.history.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.history.last().map(|u| u.label.as_str())
    }

    /// Whether a single stroke Undo restores the same selection in document text.
    /// A stroke can put an object character in front of a selection without moving it.
    pub fn stroke_undo_keeps_selection(&self) -> bool {
        self.stroke_history_keeps_selection(false)
    }

    /// Whether a single stroke Redo restores the same selection in document text.
    pub fn stroke_redo_keeps_selection(&self) -> bool {
        self.stroke_history_keeps_selection(true)
    }

    fn stroke_history_keeps_selection(&self, redo: bool) -> bool {
        let steps = if redo { &self.redo } else { &self.history };
        let (Some(step), Some(stroke)) = (steps.last(), self.registry.get("draw.stroke")) else { return false };
        if step.label != stroke.label {
            return false;
        }
        // Map from the snapshot without the stroke to the snapshot with it in both directions.
        let ((before_doc, before), (after_doc, after)) =
            if redo { ((&self.doc, &self.sel), (&step.doc, &step.sel)) } else { ((&step.doc, &step.sel), (&self.doc, &self.sel)) };
        let same = |before, after| stroke_endpoint_matches(before_doc, after_doc, before, after);
        same(&before.anchor, &after.anchor) && ((before.is_collapsed() && after.is_collapsed()) || same(&before.focus, &after.focus))
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|u| u.label.as_str())
    }

    /// Undo steps pushed so far, evicted ones included: only grows while steps are added.
    pub(crate) fn undo_steps_so_far(&self) -> u64 {
        self.history.len() as u64 + self.undo_evicted
    }

    /// The number of undo steps.
    pub fn undo_depth(&self) -> usize {
        self.history.len()
    }

    /// Where the undo history stands, for [`Session::merge_undo_since`].
    pub fn undo_mark(&self) -> u64 {
        (self.history.len() as u64).saturating_add(self.undo_evicted)
    }

    /// Makes the steps recorded since `mark` one undo step, the first: a drag that applied its
    /// value as it went (a slider in a pane) undoes in one go.
    pub fn merge_undo_since(&mut self, mark: u64) {
        if self.run_depth == 0 {
            self.sync_external_dirty();
        }
        let keep = mark.saturating_sub(self.undo_evicted).saturating_add(1);
        self.history.truncate(usize::try_from(keep).unwrap_or(usize::MAX));
    }

    /// Takes back every step recorded since `mark` and drops them from redo, so a cancelled gesture leaves no trace.
    /// Does nothing when `mark` has already left the history (evicted steps cannot be undone).
    pub fn revert_since(&mut self, mark: u64) {
        if self.run_depth == 0 {
            self.sync_external_dirty();
        }
        if mark < self.undo_evicted {
            return;
        }
        while self.undo_mark() > mark && self.undo() {}
        self.redo.clear();
    }

    pub fn undo_labels(&self) -> Vec<String> {
        self.history.iter().rev().map(|u| u.label.clone()).collect()
    }

    /// The Undo button's list (#701): the undo steps' labels (English, as commands name them),
    /// newest first, at most [`UNDO_LIST_MAX`].
    pub fn undo_history(&self) -> Vec<&str> {
        self.history.iter().rev().take(UNDO_LIST_MAX).map(|u| u.label.as_str()).collect()
    }

    /// Undo the newest `count` steps in one go, as picking an entry in the Undo list does (#701).
    /// More than the undo depth undoes everything; a step that would take the document's
    /// protection away stops it (only Stop Protection lifts it). Returns the steps undone.
    pub fn undo_steps(&mut self, count: usize) -> usize {
        let mut done = 0;
        while done < count && !self.step_lifts_protection(false) && self.undo() {
            done += 1;
        }
        done
    }

    /// Undoes the newest step: closes typing, records an AutoCorrect exception when the undone step
    /// was its automatic capital, swaps the document, selection, pending formatting, column and
    /// state identity with the redo snapshot, replaces the body identity, refreshes equation editing
    /// and updates the revision and dirty state.
    pub fn undo(&mut self) -> bool {
        if self.run_depth == 0 {
            self.sync_external_dirty();
        }
        self.typing_open = false;
        // Undoing the automatic capitalisation's own step makes its word an exception; any
        // other Undo forgets the capital.
        let steps = self.history.len() as u64 + self.undo_evicted;
        if let Some(c) = self.autocap.take().filter(|c| c.depth == steps) {
            c.add_exceptions(&mut self.prefs.autocorrect);
        }
        let Some(u) = self.history.pop().map(Arc::unwrap_or_clone) else { return false };
        let cur = Undo {
            label: u.label.clone(),
            doc: std::mem::replace(&mut self.doc, u.doc),
            sel: std::mem::replace(&mut self.sel, u.sel),
            pending: std::mem::replace(&mut self.pending, u.pending),
            pending_at: std::mem::replace(&mut self.pending_at, u.pending_at),
            column: std::mem::replace(&mut self.column, u.column),
            state_id: std::mem::replace(&mut self.state_id, u.state_id),
        };
        self.redo.push(Arc::new(cur));
        // Undo swaps the whole body back: a composition belongs to the text it showed.
        self.note_body_replaced();
        self.refresh_math_session();
        self.finish_history_step();
        true
    }

    /// Would Undo (or Redo) take the document's protection away? Only Stop Protection lifts it.
    pub fn step_lifts_protection(&self, redo: bool) -> bool {
        let next = if redo { self.redo.last() } else { self.history.last() };
        next.is_some_and(|u| crate::cmd::protect::protection_lifted(&self.doc, &u.doc))
    }

    /// Redoes the newest undone step by swapping the snapshots back, replacing the body identity,
    /// refreshing equation editing and updating the revision and dirty state.
    pub fn redo(&mut self) -> bool {
        if self.run_depth == 0 {
            self.sync_external_dirty();
        }
        self.typing_open = false;
        let Some(u) = self.redo.pop().map(Arc::unwrap_or_clone) else { return false };
        let cur = Undo {
            label: u.label.clone(),
            doc: std::mem::replace(&mut self.doc, u.doc),
            sel: std::mem::replace(&mut self.sel, u.sel),
            pending: std::mem::replace(&mut self.pending, u.pending),
            pending_at: std::mem::replace(&mut self.pending_at, u.pending_at),
            column: std::mem::replace(&mut self.column, u.column),
            state_id: std::mem::replace(&mut self.state_id, u.state_id),
        };
        self.history.push(Arc::new(cur));
        self.note_body_replaced();
        self.refresh_math_session();
        self.finish_history_step();
        true
    }

    /// An equation's editing session cannot ride across Undo/Redo: the equation tree, or the
    /// object at that offset, may be a different one now. A new session token starts a new IME
    /// context; if tokens are exhausted, the equation is left (fail closed).
    fn refresh_math_session(&mut self) {
        if self.math.is_none() {
            return;
        }
        match next_math_session() {
            Some(session) => {
                if let Some(m) = self.math.as_mut() {
                    m.session = session;
                }
            }
            None => self.math = None,
        }
    }

    /// Drop history (after open / new).
    pub fn reset_history(&mut self) {
        if self.run_depth == 0 {
            self.sync_external_dirty();
        }
        self.autocap = None;
        self.history.clear();
        self.redo.clear();
        self.typing_open = false;
        self.join_anchor = false;
    }

    /// The version snapshots belong to the document they were taken from: keeping the old ones
    /// would let a restore put the previous document's content into this one (#1327 follow-up).
    pub fn clear_versions(&mut self) {
        self.versions.clear();
    }
}

/// Compare in the document with the stroke, using the same strict boundary rule as draw::place.
fn stroke_endpoint_matches(before_doc: &Document, after_doc: &Document, before: &Pos, after: &Pos) -> bool {
    if before.story != after.story || before.path != after.path {
        return false;
    }
    if before.story != StoryRef::Body {
        return before.off == after.off;
    }
    let (Some(before_para), Some(after_para)) = (before_doc.para_at(before), after_doc.para_at(after)) else { return false };
    if before_para.text == after_para.text && before_para.objects == after_para.objects {
        return before.off == after.off;
    }
    let Some(at) = inserted_stroke_offset(before_para, after_para) else { return false };
    let shift = if before.off > at { OBJ.len_utf8() } else { 0 };
    before.off + shift == after.off
}

/// Locate a single inserted drawing in the two snapshots. Compare both object order and the
/// stored paragraph text so an equal or shifted raw offset alone cannot stand for a caret move.
fn inserted_stroke_offset(before: &Paragraph, after: &Paragraph) -> Option<usize> {
    if after.objects.len() != before.objects.len() + 1 || after.text.len() != before.text.len() + OBJ.len_utf8() {
        return None;
    }
    let index = before.objects.iter().zip(&after.objects).position(|(before, after)| before != after).unwrap_or(before.objects.len());
    let (at, inserted) = after.objects_with_offsets().nth(index)?;
    if !matches!(inserted, InlineObject::Shape { .. })
        || (index > 0 && &after.objects[index - 1] == inserted)
        || before.objects[index..] != after.objects[index + 1..]
    {
        return None;
    }
    let (before_head, before_tail) = before.text.split_at_checked(at)?;
    let (after_head, after_tail) = after.text.split_at(at);
    (before_head == after_head && after_tail.strip_prefix(OBJ) == Some(before_tail)).then_some(at)
}
