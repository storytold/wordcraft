use super::doc_state::{MAX_UNDO, Selection, doc_bib_style};
use super::snapshot_types::{EditSnapshot, SNAPSHOT_HEAD};
use super::{Document, Session, StoryRef, next_document_id};
use wordcraft_doc::Pos;
use wordcraft_doc::props::CharProps;

/// The document identity and view state `set_document` replaces.
pub(crate) struct ReplacementState {
    id: u64,
    sel: Selection,
    order: Vec<u64>,
    disk_stamp: Option<crate::io::FileStamp>,
    #[cfg(not(target_arch = "wasm32"))]
    recovery: crate::recovery::Slot,
    macros_enabled: bool,
    location_label: Option<String>,
    versions: Vec<(String, String, Document)>,
    pending: Option<CharProps>,
    pending_at: Option<Pos>,
    collapsed: Vec<(usize, u64)>,
}

impl Session {
    /// The identity and view state `set_document` replaces, for undoing a failed replacement.
    pub(crate) fn replacement_state(&self) -> ReplacementState {
        ReplacementState {
            id: self.document_id,
            sel: self.sel.clone(),
            order: self.order.clone(),
            disk_stamp: self.disk_stamp.clone(),
            #[cfg(not(target_arch = "wasm32"))]
            recovery: self.recovery_slot.clone(),
            macros_enabled: self.macros_enabled,
            location_label: self.location_label.clone(),
            versions: self.versions.clone(),
            pending: self.pending.clone(),
            pending_at: self.pending_at.clone(),
            collapsed: self.view.outline.collapsed.clone(),
        }
    }

    /// Puts back [`Self::replacement_state`] after a failed replacement.
    pub(crate) fn restore_replacement_state(&mut self, state: ReplacementState) {
        self.document_id = state.id;
        self.sel = state.sel;
        self.order = state.order;
        self.disk_stamp = state.disk_stamp;
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.recovery_slot = state.recovery;
        }
        self.macros_enabled = state.macros_enabled;
        self.location_label = state.location_label;
        self.versions = state.versions;
        self.pending = state.pending;
        self.pending_at = state.pending_at;
        self.view.outline.collapsed = state.collapsed;
    }

    /// Replace the document (open/new).
    pub fn set_document(&mut self, doc: Document) {
        self.autocap = None;
        let replaced = self.document_id;
        self.md_source = None;
        self.md_file = Default::default();
        self.document_id = next_document_id();
        if let Some(at) = self.order.iter_mut().find(|d| **d == replaced) {
            *at = self.document_id;
        }
        // Add-in settings belong to the document that saved them, not the one taking its place.
        crate::cmd::office::forget_document(replaced);
        self.note_body_replaced();
        self.bib_style = doc_bib_style(&doc);
        self.doc = doc;
        self.doc.ensure_nonempty();
        self.password = None;
        self.macros_enabled = false;
        self.location_label = None;
        self.file_name = None;
        // The file the old document was read from or saved to is not this one's (file.open stamps its own).
        self.disk_stamp = None;
        // The old document's equation is gone: its editing session cannot carry over.
        self.math = None;
        self.sel = Selection::caret(self.doc.start_of(StoryRef::Body));
        self.pending = None;
        self.pending_at = None;
        self.typing = None;
        self.also_selected.clear();
        self.member = None;
        self.column = None;
        self.column_mode = false;
        self.widened = None;
        self.edit_marks.clear();
        self.new_header_parts.clear();
        self.hf_return = None;
        self.hf_section = None;
        self.go_back_step = 0;
        self.view.outline.collapsed.clear();
        self.view.follow_prefs(&self.prefs);
        // A copy the replaced document kept stays in the recovery list.
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.recovery_slot = Default::default();
        }
        self.reset_history();
        self.clear_versions();
        self.touch();
        self.dirty = false;
        self.made_rev = self.rev;
        self.relayout();
    }

    /// A snapshot to put back with [`Session::restore`], for a caller that runs a command and
    /// may want to take it back without a trace (cheap: the document's blocks are shared).
    ///
    /// Covered: `doc`, `sel`, `pending` with `pending_at`, the undo stack (its length, and its oldest steps when it is near
    /// the limit), `redo`, the open typing group, the pending `join_next_undo`,
    /// `join_next_equation_edit` and body replacement promises, whether the typing group has a
    /// step of its own, and `dirty`. `rev`,
    /// `cache` and `layout` are derived (`restore` bumps `rev`). The other fields are not
    /// covered: a caller that lets the command change them (the view, the find state, the
    /// clipboard, macros, the file path…) saves and puts them back itself.
    ///
    /// `restore` is exact when the commands in between only add undo steps (every mutating
    /// command adds at most one; up to [`SNAPSHOT_HEAD`] may push old steps out of a full
    /// stack). Taking steps off the stack (`edit.undo`), clearing it (`file.open` into
    /// a blank document) or switching documents in between is not covered.
    ///
    /// The destructuring lists every field, so a new field does not build until someone decides
    /// whether a snapshot must cover it.
    pub fn edit_snapshot(&self) -> EditSnapshot {
        let Session {
            doc,
            sel,
            view: _,
            pending,
            pending_at,
            last_highlight: _,
            path: _,
            // How the file looked when read or saved: like the file path, not an edit.
            disk_stamp: _,
            file_name: _,
            // The custom dictionary file, like the file path: host wiring, not an edit.
            user_dict_path: _,
            default_user_dict_path: _,
            dirty,
            clipboard: _,
            // Like the clipboard: what the next paste can make a move of.
            pending_move: _,
            clipboard_text: _,
            clipboard_html: _,
            clipboard_rtf: _,
            clip_history: _,
            find: _,
            goal_x: _,
            page_hint: _,
            registry: _,
            author: _,
            initials: _,
            painter: _,
            copied_format: _,
            status: _,
            // Headers just created to edit: closing checks they still exist and are empty.
            new_header_parts: _,
            hf_return: _,
            hf_section: _,
            // Which navigated style change Accept/Reject acts on: it checks the selection itself.
            review_target: _,
            history,
            undo_evicted,
            redo,
            typing_open,
            join_next,
            equation_join_next,
            ime_text_join,
            join_anchor,
            autocap: _,
            rev: _,
            protect_facts: _,
            format_state: _,
            cache: _,
            layout: _,
            // The word being typed, like `column`: valid only while `sel` is where typing left it.
            typing: _,
            originals: _,
            md_source: _,
            md_file: _,
            picture_looks: _,
            last_command: _,
            recording: _,
            defer_saves: _,
            deferred_save: _,
            deferred_rollback: _,
            macros: _,
            versions: _,
            building_blocks: _,
            autosave: _,
            bib_style: _,
            merge: _,
            ui_requests: _,
            document_id: _,
            // The untitled name and when the document was made: not edits.
            untitled: _,
            made_rev: _,
            // The other open documents: a snapshot covers the active one.
            others: _,
            order: _,
            untitled_count: _,
            ime_body_epoch,
            // The IME revision and its caret token are process-global evidence, not document
            // state: a rollback must not reuse a revision.
            ime_state_revision: _,
            ime_state_seen: _,
            ime_edit_outcome: _,
            #[cfg(any(test, feature = "test-support"))]
                ime_state_exhausted: _,
            pending_ime_application_change: _,
            ime_origin: _,
            ime_batch: _,
            read_aloud: _,
            // The other windows, like `view`: not part of the document or its history.
            windows: _,
            prefs: _,
            system_region: _,
            keymap: _,
            // Derived from `document_id` and `rev`: rebuilt on the next read, not an edit.
            findings: _,
            ribbon: _,
            // A preference for new documents, like `prefs`: not part of this document.
            editing_lang: _,
            // Equation editing mode, like `view`: not part of the document or its history.
            math: _,
            math_left: _,
            math_latex: _,
            math_normal_text: _,
            // The save password, like the file path: not an edit to the document.
            password: _,
            // The user's Enable Content: a decision about the document, not an edit to it.
            macros_enabled: _,
            // Like the file path: where the document is, not part of it.
            location_label: _,
            // A live session is where the document is shared, not part of it.
            collab: _,
            live_config_pending: _,
            depth: _,
            office_caller: _,
            temporary_document: _,
            #[cfg(not(target_arch = "wasm32"))]
                recovery: _,
            #[cfg(not(target_arch = "wasm32"))]
                recovery_slot: _,
            also_selected: _,
            member: _,
            // Column selection and a widened selection's ends, like `sel`'s shape: valid only while
            // `sel` matches them.
            column: _,
            column_mode: _,
            widened: _,
            // Go Back's places, like the caret history: not part of the document.
            edit_marks: _,
            go_back_step: _,
        } = self;
        let head = if history.len() + SNAPSHOT_HEAD > MAX_UNDO { history.iter().take(SNAPSHOT_HEAD).cloned().collect() } else { Vec::new() };
        EditSnapshot {
            doc: doc.clone(),
            sel: sel.clone(),
            pending: pending.clone(),
            pending_at: pending_at.clone(),
            history_len: history.len(),
            evicted: *undo_evicted,
            head,
            redo: redo.clone(),
            typing_open: *typing_open,
            join_next: *join_next,
            equation_join_next: *equation_join_next,
            ime_text_join: ime_text_join.clone(),
            join_anchor: *join_anchor,
            dirty: *dirty,
            ime_body_epoch: *ime_body_epoch,
        }
    }

    /// Put a snapshot back: the commands run since leave no trace in the document, the
    /// selection, the formatting waiting at the caret or undo/redo (undo steps the limit pushed out meanwhile come back). The layout
    /// is recomputed.
    pub fn restore(&mut self, snap: EditSnapshot) {
        let EditSnapshot {
            doc,
            sel,
            pending,
            pending_at,
            history_len,
            evicted,
            head,
            redo,
            typing_open,
            join_next,
            equation_join_next,
            ime_text_join,
            join_anchor,
            dirty,
            ime_body_epoch,
        } = snap;
        let gone = usize::try_from(self.undo_evicted.saturating_sub(evicted)).unwrap_or(usize::MAX);
        if gone > 0 {
            let back = gone.min(head.len());
            self.history.splice(0..0, head.into_iter().take(back));
        }
        self.undo_evicted = evicted;
        self.autocap = None;
        let chat = self.doc.chat.clone();
        // The chat stays (its changes may have been shared already): a message the snapshot
        // doesn't hold is the document's unsaved change (#8297).
        let chat_changed = doc.chat != chat;
        self.doc = doc;
        self.doc.chat = chat;
        self.sel = sel;
        self.pending = pending;
        self.pending_at = pending_at;
        self.also_selected.clear();
        self.member = None;
        self.history.truncate(history_len);
        self.redo = redo;
        self.typing_open = typing_open;
        self.join_next = join_next;
        self.equation_join_next = equation_join_next;
        self.ime_text_join = ime_text_join;
        self.ime_body_epoch = ime_body_epoch;
        self.join_anchor = join_anchor;
        self.touch();
        crate::collab::after_restore(self);
        self.dirty = dirty || chat_changed;
    }

    /// Make the selection valid for the current document.
    pub fn clamp_selection(&mut self) {
        self.sel.anchor = self.doc.clamp(&self.sel.anchor);
        self.sel.focus = self.doc.clamp(&self.sel.focus);
        // The equation being edited must still be there (undo, edits elsewhere).
        if let Some(m) = &self.math {
            let eq = self.doc.para_at(&m.at).and_then(|p| match p.object_at(m.at.off) {
                Some(wordcraft_doc::InlineObject::Equation { math, .. }) => Some(wordcraft_doc::math_edit::clamp(&math.nodes, &m.pos)),
                _ => None,
            });
            match eq {
                Some(pos) => {
                    if let Some(m) = self.math.as_mut() {
                        m.pos = pos;
                    }
                }
                None => self.math = None,
            }
        }
    }

    /// Why command `id` can't run now, for greying it out: its own `enabled` check, then what
    /// Restrict Editing refuses outright. `None` when it can run (or doesn't exist).
    pub fn why_disabled(&self, id: &str) -> Option<&'static str> {
        let spec = self.registry.get(id)?;
        (spec.enabled)(self)
            .or_else(|| crate::cmd::md_source::refusal(self, id, spec.mutates))
            .or_else(|| if spec.mutates { crate::cmd::protect::greyed_out(self, id, || self.protect_facts()) } else { None })
    }

    /// Put the revision back to `rev` after a command that changed nothing or failed. What the
    /// command cached at the revision it touched to is dropped: that number comes round again
    /// with the next edit, for a different document.
    pub(super) fn restore_rev(&mut self, rev: u64) {
        if self.rev == rev {
            return;
        }
        self.rev = rev;
        for slot in &mut self.layout {
            if slot.as_ref().is_some_and(|l| l.0.0 != rev) {
                *slot = None;
            }
        }
        if self.find.highlights.as_ref().is_some_and(|(r, _)| *r != rev) {
            self.find.highlights = None;
        }
        let facts = self.protect_facts.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner);
        if facts.as_ref().is_some_and(|((_, r, _), _)| *r != rev) {
            *facts = None;
        }
        let format_state = self.format_state.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner);
        if format_state.as_ref().is_some_and(|c| c.rev() != rev) {
            *format_state = None;
        }
    }

    /// [`crate::cmd::protect::Facts`] for the document as it is now, cached per revision.
    fn protect_facts(&self) -> crate::cmd::protect::Facts {
        let key = (self.document_id, self.rev, self.author.clone());
        let mut cache = self.protect_facts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((k, f)) = cache.as_ref()
            && *k == key
        {
            return *f;
        }
        let f = crate::cmd::protect::Facts::of(self);
        *cache = Some((key, f));
        f
    }
}
