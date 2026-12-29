use super::doc_state::{MAX_UNDO, Selection, UNDO_LIST_MAX, Undo, next_math_session};
use super::{Arc, ColumnBlock, Document, Session};

/// A pre-command checkpoint rebuilt after a reply changed the document or its caret formatting.
pub(crate) struct UndoSnapshot {
    pub(crate) doc: Document,
    pub(crate) sel: Selection,
    pub(crate) pending: Option<wordcraft_doc::props::CharProps>,
    pub(crate) pending_at: Option<wordcraft_doc::Pos>,
    pub(crate) column: Option<ColumnBlock>,
    pub(crate) formatting_only: bool,
}

impl Session {
    /// Snapshot for undo before a change. Returns whether it took a step: typing that is
    /// already in an open step is not a new one.
    pub fn checkpoint(&mut self, label: &str) -> bool {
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
            formatting_only: false,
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

    /// A shared Undo reverted one or more content steps; retire matching local checkpoints so
    /// formatting steps underneath remain reachable.
    pub(crate) fn retire_checkpoint_after_shared_undo(&mut self, undone: u64) {
        let mut left = undone;
        while left > 0 {
            let Some(u) = self.history.last() else { break };
            if u.formatting_only {
                break;
            }
            self.history.pop();
            self.typing_open = false;
            left -= 1;
        }
        // A typing or AutoFormat checkpoint that the shared step made redundant: its document and
        // pending formatting already match the current state. Keep formatting-only steps.
        while let Some(u) = self.history.last() {
            let mut d = u.doc.clone();
            d.chat = self.doc.chat.clone();
            if u.formatting_only || d != self.doc || u.pending != self.pending {
                break;
            }
            self.history.pop();
            self.typing_open = false;
        }
    }

    /// Record `doc`/`sel` as their own undo step after the fact and close the typing group, so
    /// Undo right after an automatic change (AutoFormat, AutoCorrect) reverts only that change.
    pub fn push_undo(&mut self, label: &str, doc: Document, sel: Selection) {
        self.push_undo_state(Undo {
            label: label.to_string(),
            doc,
            sel,
            pending: self.pending.clone(),
            pending_at: self.pending_at.clone(),
            column: None,
            formatting_only: false,
        });
    }

    /// Records a snapshot with explicit pending formatting (used when rebuilding a grouped
    /// pre-command checkpoint after commands changed the caret formatting).
    pub(crate) fn push_undo_snapshot(&mut self, label: &str, snapshot: UndoSnapshot) {
        self.push_undo_state(Undo {
            label: label.to_string(),
            doc: snapshot.doc,
            sel: snapshot.sel,
            pending: snapshot.pending,
            pending_at: snapshot.pending_at,
            column: snapshot.column,
            formatting_only: snapshot.formatting_only,
        });
    }

    /// Records a complete pre-command snapshot (document, selection, pending formatting, column).
    fn push_undo_state(&mut self, undo: Undo) {
        self.history.push(Arc::new(undo));
        if self.history.len() > MAX_UNDO {
            self.history.remove(0);
            self.undo_evicted += 1;
        }
        self.typing_open = false;
        self.join_anchor = true;
    }

    /// The undo/redo stacks, for restoring a document after a failed replacement.
    pub(crate) fn undo_state(&self) -> (Vec<std::sync::Arc<Undo>>, Vec<std::sync::Arc<Undo>>, u64) {
        (self.history.clone(), self.redo.clone(), self.undo_evicted)
    }

    /// Puts back stacks from [`Self::undo_state`].
    pub(crate) fn restore_undo(&mut self, (history, redo, evicted): (Vec<std::sync::Arc<Undo>>, Vec<std::sync::Arc<Undo>>, u64)) {
        self.history = history;
        self.redo = redo;
        self.undo_evicted = evicted;
    }

    /// Runs `f` (which runs commands of its own) as one undo step named `label`: the steps the
    /// commands inside make are folded into one, recorded only if the document changed. If `f`
    /// fails, the document, the selection and the undo history go back to how they were.
    pub fn one_step<T, E>(&mut self, label: &str, f: impl FnOnce(&mut Session) -> Result<T, E>) -> Result<T, E> {
        let before = (
            self.doc.clone(),
            self.sel.clone(),
            self.history.clone(),
            self.redo.clone(),
            self.typing_open,
            self.undo_evicted,
            self.password.clone(),
            self.math.clone(),
        );
        // A grouped command may switch documents and edit one of them before failing: roll back
        // the parked documents too, not only the document that was active at entry.
        let mut settings_docs = vec![self.document_id];
        settings_docs.extend(self.others.iter().map(|d| d.document_id));
        let settings_before = crate::cmd::office::settings_for_documents(&settings_docs);
        let others_before: Vec<_> = self
            .others
            .iter()
            .map(|d| {
                (
                    d.document_id,
                    d.doc.clone(),
                    d.history.clone(),
                    d.redo.clone(),
                    d.undo_evicted,
                    d.typing_open,
                    d.sel.clone(),
                    d.pending.clone(),
                    d.pending_at.clone(),
                    d.pending_move.clone(),
                    d.dirty,
                    d.column.clone(),
                    d.column_mode,
                    d.password.clone(),
                    d.md_source.clone(),
                    d.md_file.clone(),
                    d.math.clone(),
                )
            })
            .collect();
        let md_source_before = self.md_source.clone();
        let md_file_before = self.md_file.clone();
        let column = self.column.clone();
        let column_mode = self.column_mode;
        let pending = self.pending.clone();
        let pending_at = self.pending_at.clone();
        let pending_move = self.pending_move.clone();
        let join_anchor_before = self.join_anchor;
        let document_before = self.document_id;
        let (rev, dirty) = (self.rev, self.dirty);
        let untouched_before = self.is_untouched_blank();
        self.typing_open = false;
        let r = f(self);
        let (doc, sel, history, redo, typing, evicted, password_before, math) = before;
        match &r {
            Ok(_) => {
                // A chat message advances the revision but is not part of the undo stack: an
                // undo step records the document before the command, and Undo preserves the
                // current chat. Compare the undoable state without the chat.
                let mut current = self.doc.clone();
                current.chat = doc.chat.clone();
                let formatting_changed = self.pending != pending;
                let doc_changed = self.rev != rev && current != doc;
                let changed = doc_changed || formatting_changed;
                if self.document_id != document_before {
                    // The closure switched documents: the new document keeps its own history;
                    // never install the previous document's snapshot in it (#8297).
                } else {
                    self.history = history;
                    self.undo_evicted = evicted;
                    self.typing_open = false;
                    if changed {
                        self.redo.clear();
                        self.push_undo_state(Undo {
                            label: label.to_string(),
                            doc,
                            sel,
                            pending,
                            pending_at,
                            column,
                            formatting_only: formatting_changed && !doc_changed,
                        });
                    } else {
                        self.redo = redo;
                        self.typing_open = typing;
                    }
                }
            }
            Err(_) => {
                crate::cmd::office::restore_settings_snapshot(settings_before, &settings_docs);
                self.join_anchor = join_anchor_before;
                let switched_back = self.document_id == document_before || self.switch_document(document_before).is_ok();
                let active_id = self.document_id;
                if switched_back {
                    // The chat isn't rolled back (its changes may have been shared already), so a
                    // message the command kept is the document's unsaved change too (#8297).
                    let chat = self.doc.chat.clone();
                    let chat_changed = doc.chat != chat;
                    self.doc = doc;
                    self.doc.chat = chat;
                    self.md_source = md_source_before;
                    self.md_file = md_file_before;
                    self.password = password_before;
                    self.math = math;
                    self.sel = sel;
                    self.pending = pending.clone();
                    self.pending_at = pending_at.clone();
                    self.pending_move = pending_move.clone();
                    self.column = column;
                    self.column_mode = column_mode;
                    self.history = history;
                    self.redo = redo;
                    self.typing_open = typing;
                    self.undo_evicted = evicted;
                    // Caches follow the document back; it's as saved as it was. A failed group
                    // over an untouched blank keeps it untouched for file.open's replacement rule.
                    self.rev = self.rev.wrapping_add(1);
                    if untouched_before {
                        self.made_rev = self.rev;
                    }
                    self.dirty = dirty || chat_changed;
                }
                for (
                    id,
                    doc,
                    history,
                    redo,
                    evicted,
                    typing,
                    sel,
                    pending,
                    pending_at,
                    pending_move,
                    dirty,
                    column,
                    column_mode,
                    password,
                    md_source,
                    md_file,
                    math,
                ) in others_before
                {
                    if !switched_back && id == active_id {
                        // The starting document is gone; restore the document that took over
                        // from its own pre-closure snapshot instead of installing A's state in B.
                        let chat = self.doc.chat.clone();
                        let chat_changed = doc.chat != chat;
                        self.doc = doc;
                        self.doc.chat = chat;
                        self.md_source = md_source;
                        self.md_file = md_file;
                        self.password = password;
                        self.math = math;
                        self.sel = sel;
                        self.pending = pending;
                        self.pending_at = pending_at;
                        self.pending_move = pending_move;
                        self.column = column;
                        self.history = history;
                        self.redo = redo;
                        self.typing_open = typing;
                        self.undo_evicted = evicted;
                        self.rev = self.rev.wrapping_add(1);
                        self.dirty = dirty || chat_changed;
                        continue;
                    }
                    if let Some(d) = self.others.iter_mut().find(|d| d.document_id == id) {
                        let chat = d.doc.chat.clone();
                        let chat_changed = doc.chat != chat;
                        d.doc = doc;
                        d.doc.chat = chat;
                        d.md_source = md_source;
                        d.md_file = md_file;
                        d.history = history;
                        d.redo = redo;
                        d.undo_evicted = evicted;
                        d.typing_open = typing;
                        d.sel = sel;
                        d.pending = pending;
                        d.pending_at = pending_at;
                        d.pending_move = pending_move;
                        d.dirty = dirty || chat_changed;
                        d.column = column;
                        d.column_mode = column_mode;
                        d.password = password;
                        d.math = math;
                        d.rev = d.rev.saturating_add(1);
                        d.made_rev = d.rev;
                    }
                }
            }
        }
        r
    }
    /// Make the next mutating command part of the previous undo step instead of a new one, so a
    /// drag that runs a command every frame is a single Undo. Call it on every frame of the drag
    /// except the first; it is consumed by the next `run`.
    pub fn clear_join_next(&mut self) {
        self.join_next = false;
    }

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
        if let Some(can) = crate::collab::room_undo(self, false) {
            return can || self.formatting_available(false);
        }
        !self.history.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        if let Some(can) = crate::collab::room_undo(self, true) {
            return can || self.formatting_available(true);
        }
        !self.redo.is_empty()
    }

    pub(crate) fn formatting_redo_available(&self) -> bool {
        self.formatting_available(true)
    }

    fn formatting_available(&self, redo: bool) -> bool {
        let Some(u) = (if redo { self.redo.last() } else { self.history.last() }) else { return false };
        if u.formatting_only {
            return true;
        }
        let mut current = self.doc.clone();
        current.chat = u.doc.chat.clone();
        current == u.doc && (u.pending != self.pending || u.sel != self.sel)
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.history.last().map(|u| u.label.as_str())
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
        let keep = mark.saturating_sub(self.undo_evicted).saturating_add(1);
        self.history.truncate(usize::try_from(keep).unwrap_or(usize::MAX));
    }

    /// Takes back every step recorded since `mark` and drops them from redo, so a cancelled gesture leaves no trace.
    /// Does nothing when `mark` has already left the history (evicted steps cannot be undone).
    pub fn revert_since(&mut self, mark: u64) {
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

    /// Undoes a newest formatting-only step without replacing the shared document (peer edits
    /// made since the step must stay).
    pub(crate) fn undo_formatting_only(&mut self) -> bool {
        if !self.formatting_available(false) {
            return false;
        }
        let Some(u) = self.history.last() else { return false };
        if !u.formatting_only {
            return self.undo();
        }
        let Some(u) = self.history.pop().map(Arc::unwrap_or_clone) else { return false };
        let cur = Undo {
            label: u.label.clone(),
            doc: self.doc.clone(),
            sel: std::mem::replace(&mut self.sel, u.sel),
            pending: std::mem::replace(&mut self.pending, u.pending),
            pending_at: std::mem::replace(&mut self.pending_at, u.pending_at),
            column: std::mem::replace(&mut self.column, u.column),
            formatting_only: true,
        };
        self.clamp_selection();
        self.reset_ime_state_revision();
        self.pending_ime_application_change = true;
        self.redo.push(Arc::new(cur));
        true
    }

    /// Redoes a newest formatting-only step without replacing the shared document.
    pub(crate) fn redo_formatting_only(&mut self) -> bool {
        if !self.formatting_available(true) {
            return false;
        }
        let Some(u) = self.redo.last() else { return false };
        if !u.formatting_only {
            return self.redo();
        }
        let Some(u) = self.redo.pop().map(Arc::unwrap_or_clone) else { return false };
        let cur = Undo {
            label: u.label.clone(),
            doc: self.doc.clone(),
            sel: std::mem::replace(&mut self.sel, u.sel),
            pending: std::mem::replace(&mut self.pending, u.pending),
            pending_at: std::mem::replace(&mut self.pending_at, u.pending_at),
            column: std::mem::replace(&mut self.column, u.column),
            formatting_only: true,
        };
        self.clamp_selection();
        self.reset_ime_state_revision();
        self.pending_ime_application_change = true;
        self.history.push(Arc::new(cur));
        true
    }

    /// Undoes the newest step: closes typing, records an AutoCorrect exception when the undone step
    /// was its automatic capital, swaps the document, selection, pending formatting and column with
    /// the redo snapshot, replaces the body identity, refreshes equation editing and touches layout.
    pub fn undo(&mut self) -> bool {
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
            formatting_only: u.formatting_only,
        };
        // The chat isn't part of undo: it stays as it is now.
        self.doc.chat = cur.doc.chat.clone();
        self.redo.push(Arc::new(cur));
        // Undo swaps the whole body back: a composition belongs to the text it showed.
        self.note_body_replaced();
        self.refresh_math_session();
        self.touch();
        true
    }

    /// Would Undo (or Redo) take the document's protection away? Only Stop Protection lifts it.
    pub fn step_lifts_protection(&self, redo: bool) -> bool {
        let next = if redo { self.redo.last() } else { self.history.last() };
        next.is_some_and(|u| crate::cmd::protect::protection_lifted(&self.doc, &u.doc))
    }

    /// Redoes the newest undone step by swapping the snapshots back, replacing the body identity,
    /// refreshing equation editing and touching layout.
    pub fn redo(&mut self) -> bool {
        self.typing_open = false;
        let Some(u) = self.redo.pop().map(Arc::unwrap_or_clone) else { return false };
        let cur = Undo {
            label: u.label.clone(),
            doc: std::mem::replace(&mut self.doc, u.doc),
            sel: std::mem::replace(&mut self.sel, u.sel),
            pending: std::mem::replace(&mut self.pending, u.pending),
            pending_at: std::mem::replace(&mut self.pending_at, u.pending_at),
            column: std::mem::replace(&mut self.column, u.column),
            formatting_only: u.formatting_only,
        };
        self.doc.chat = cur.doc.chat.clone();
        self.history.push(Arc::new(cur));
        self.note_body_replaced();
        self.refresh_math_session();
        self.touch();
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
