use super::doc_state::{MAX_UNDO, Selection, UNDO_LIST_MAX, Undo, next_math_session};
use super::{Arc, Document, Pos, Session, StoryRef};
use wordcraft_doc::edit::{Fragment, document_radio_form_ids};
use wordcraft_doc::para::OBJ;
use wordcraft_doc::{InlineObject, Paragraph};

impl Session {
    /// Allocate foreign form identities away from forms that can reappear in this document.
    /// Clipboard and session building blocks are shared by all open documents. Undo and Redo
    /// belong to this one.
    pub(crate) fn remap_pasted_radio_forms(&self, fragment: &mut Fragment) -> wordcraft_doc::Result<()> {
        let origin = self.document_id();
        if !fragment.needs_radio_form_remap(origin) {
            return Ok(());
        }
        let documents = std::iter::once(&self.doc).chain(self.history.iter().chain(&self.redo).map(|entry| &entry.doc));
        let mut used = document_radio_form_ids(documents);
        let clipboard = self.clipboard.iter().chain(self.clip_history.items().iter().map(|item| &item.fragment));
        for copied in clipboard.chain(self.building_blocks.values()) {
            copied.reserve_local_radio_forms(origin, &mut used);
        }
        fragment.remap_pasted_radio_forms(origin, used)
    }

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
            math_bold: self.math.as_ref().and_then(|m| Some((m.at.clone(), m.bold?))),
            column: self.column.clone(),
            edit_before: Some(self.sel.clone()),
            edit_after: None,
            replaces_body: false,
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

    /// Record the edit range and body-replacement status on the newest undo step so Undo/Redo
    /// can map or clear scoped Find results without relying on the live caret position.
    pub(super) fn record_edit_location(&mut self, pushed: bool, replaces_body: bool, before: &Selection, after: &Selection) {
        let Some(last) = self.history.last_mut() else { return };
        let u = Arc::make_mut(last);
        if pushed {
            u.edit_before = Some(before.clone());
            u.edit_after = Some(after.clone());
            u.replaces_body = replaces_body;
        } else {
            if u.edit_before.as_ref().is_some_and(|b| b.focus.story == before.focus.story && b.focus.path == before.focus.path) {
                u.edit_after = Some(after.clone());
            } else {
                u.edit_before = None;
                u.edit_after = None;
            }
            if replaces_body {
                u.replaces_body = true;
            }
        }
    }

    /// Take back the newest undo step: a command that joins an earlier step of its own.
    pub(crate) fn drop_last_undo_step(&mut self) {
        self.history.pop();
    }

    /// Record `doc`/`sel` as their own undo step after the fact and close the typing group, so
    /// Undo right after an automatic change (AutoFormat, AutoCorrect) reverts only that change.
    pub fn push_undo(&mut self, label: &str, doc: Document, sel: Selection) {
        if let Some(prev) = self.history.last_mut() {
            let u = Arc::make_mut(prev);
            if u.edit_before.is_some() {
                u.edit_after = Some(sel.clone());
            }
        }
        self.history.push(Arc::new(Undo {
            label: label.to_string(),
            doc,
            edit_before: Some(sel.clone()),
            edit_after: Some(self.sel.clone()),
            replaces_body: false,
            sel,
            pending: self.pending.clone(),
            pending_at: self.pending_at.clone(),
            math_bold: self.math.as_ref().and_then(|m| Some((m.at.clone(), m.bold?))),
            column: None,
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

    /// The document is saved: its file holds the document as it is now, or `written` when the save
    /// left something out. For a caller that has set `path`, `disk_stamp` and `password` for it.
    pub fn mark_saved(&mut self, written: Option<Document>) {
        let doc = written.unwrap_or_else(|| self.doc.clone());
        self.saved = Some(super::SavedFile { doc, password: self.password.clone(), unconfirmed: None });
        self.dirty = false;
    }

    /// The browser was handed a file to write. It may be any open document's and can't be looked at
    /// again, so what their files hold is no longer known. `ticket` is this document's own save,
    /// with no other file being written: [`Self::save_written`] says when its file holds it.
    pub fn save_handed_over(&mut self, ticket: Option<u64>) {
        for d in &mut self.others {
            d.saved = None;
        }
        self.saved = ticket.map(|t| super::SavedFile { doc: self.doc.clone(), password: self.password.clone(), unconfirmed: Some(t) });
    }

    /// What the document's file holds isn't known: Undo and Redo leave it unsaved until its next save.
    pub fn forget_saved(&mut self) {
        self.saved = None;
    }

    /// The browser wrote the file of the save `ticket` ([`Self::save_handed_over`]). The active
    /// document has nothing to save if Undo or Redo had already gone back to what was written.
    pub fn save_written(&mut self, ticket: u64) {
        let own = self.saved.as_ref().is_some_and(|f| f.unconfirmed == Some(ticket));
        for file in self.saved.iter_mut().chain(self.others.iter_mut().filter_map(|d| d.saved.as_mut())) {
            if file.unconfirmed == Some(ticket) {
                file.unconfirmed = None;
            }
        }
        if own && self.is_saved() {
            self.dirty = false;
        }
    }

    /// Whether the document is what its file holds: the content, password and Markdown text are the
    /// same, and nothing else has written the file since (the check AutoSave makes, #7069).
    fn is_saved(&self) -> bool {
        self.saved.as_ref().is_some_and(|f| f.unconfirmed.is_none() && f.password == self.password && f.doc.same_content(&self.doc))
            && crate::cmd::md_source::text_is_saved(self)
            && self.path.as_deref().and_then(crate::io::file_stamp) == self.disk_stamp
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

    /// Undoes the newest step: closes typing, records an AutoCorrect exception when the undone step
    /// was its automatic capital, swaps the document, selection, pending formatting and column with
    /// the redo snapshot, replaces the body identity, refreshes equation editing and touches layout.
    /// Back at what the file holds, the document has nothing to save.
    pub fn undo(&mut self) -> bool {
        self.typing_open = false;
        // Undoing the automatic capitalisation's own step makes its word an exception; any
        // other Undo forgets the capital.
        let steps = self.history.len() as u64 + self.undo_evicted;
        if let Some(c) = self.autocap.take().filter(|c| c.depth == steps) {
            c.add_exceptions(&mut self.prefs.autocorrect);
        }
        let Some(u) = self.history.pop().map(Arc::unwrap_or_clone) else { return false };
        let bounds = self.find.results_selection.clone();
        let cur = Undo {
            label: u.label.clone(),
            doc: std::mem::replace(&mut self.doc, u.doc),
            sel: std::mem::replace(&mut self.sel, u.sel),
            pending: std::mem::replace(&mut self.pending, u.pending),
            pending_at: std::mem::replace(&mut self.pending_at, u.pending_at),
            math_bold: self.swap_math_bold(u.math_bold),
            column: std::mem::replace(&mut self.column, u.column),
            edit_before: u.edit_after,
            edit_after: u.edit_before,
            replaces_body: u.replaces_body,
        };
        if cur.replaces_body && self.find.results_selection.as_ref().is_some_and(|(a, _)| a.story == StoryRef::Body) {
            self.find.clear_results();
        } else {
            self.adjust_results_selection(&cur.doc, cur.edit_before.as_ref(), cur.edit_after.as_ref(), bounds);
        }
        self.redo.push(Arc::new(cur));
        // Undo swaps the whole body back: a composition belongs to the text it showed.
        self.note_body_replaced();
        self.refresh_math_session();
        self.touch();
        self.dirty = !self.is_saved();
        true
    }

    /// Would Undo (or Redo) take the document's protection away? Only Stop Protection lifts it.
    pub fn step_lifts_protection(&self, redo: bool) -> bool {
        let next = if redo { self.redo.last() } else { self.history.last() };
        next.is_some_and(|u| crate::cmd::protect::protection_lifted(&self.doc, &u.doc))
    }

    /// Redoes the newest undone step by swapping the snapshots back, replacing the body identity,
    /// refreshing equation editing and touching layout. Back at what the file holds, the document
    /// has nothing to save.
    pub fn redo(&mut self) -> bool {
        self.typing_open = false;
        let Some(u) = self.redo.pop().map(Arc::unwrap_or_clone) else { return false };
        let bounds = self.find.results_selection.clone();
        let cur = Undo {
            label: u.label.clone(),
            doc: std::mem::replace(&mut self.doc, u.doc),
            sel: std::mem::replace(&mut self.sel, u.sel),
            pending: std::mem::replace(&mut self.pending, u.pending),
            pending_at: std::mem::replace(&mut self.pending_at, u.pending_at),
            math_bold: self.swap_math_bold(u.math_bold),
            column: std::mem::replace(&mut self.column, u.column),
            edit_before: u.edit_after,
            edit_after: u.edit_before,
            replaces_body: u.replaces_body,
        };
        if cur.replaces_body && self.find.results_selection.as_ref().is_some_and(|(a, _)| a.story == StoryRef::Body) {
            self.find.clear_results();
        } else {
            self.adjust_results_selection(&cur.doc, cur.edit_before.as_ref(), cur.edit_after.as_ref(), bounds);
        }
        self.history.push(Arc::new(cur));
        self.note_body_replaced();
        self.refresh_math_session();
        self.touch();
        self.dirty = !self.is_saved();
        true
    }

    /// Put back the bold waiting at the math caret from an undo step, returning the one it
    /// replaces. Outside an equation there is none, and bold waiting in another equation does
    /// not carry over to the one being edited now.
    fn swap_math_bold(&mut self, bold: Option<(Pos, bool)>) -> Option<(Pos, bool)> {
        let m = self.math.as_mut()?;
        let bold = bold.filter(|(at, _)| *at == m.at).map(|(_, b)| b);
        Some((m.at.clone(), std::mem::replace(&mut m.bold, bold)?))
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
