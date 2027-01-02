use crate::file_access::{Access, check_own_store, check_read, check_write, unconfined};

use super::doc_state::MAX_UI_REQUESTS;
use super::prefs::Prefs;
use super::view::ViewState;
use super::{Arc, DocState, Document, ImeEditOutcome, Registry, Session, Value};

impl Session {
    /// Queue a request for the front end. A headless session never drains the queue, so only
    /// the newest [`MAX_UI_REQUESTS`] are kept, and of the Paste Special requests only the newest,
    /// which holds the clipboard it was asked with.
    pub fn push_ui_request(&mut self, req: Value) {
        if req["open"] == "pasteSpecial" {
            self.ui_requests.retain(|r| r["open"] != "pasteSpecial");
        }
        if self.ui_requests.len() >= MAX_UI_REQUESTS {
            self.ui_requests.remove(0);
        }
        self.ui_requests.push(req);
    }

    /// Save the custom dictionary through [`Session::user_dict_path`], if the host wired one up,
    /// with `removed` (words just taken out) left out of the merge with the file. A failed save
    /// keeps the words in memory and never fails the command (#40), as does a file outside the
    /// automation roots in force: it is read, then replaced beside itself (#3737).
    pub(crate) fn persist_user_dictionary(&self, removed: &[String]) {
        let Some(path) = self.user_dict_path.as_deref() else { return };
        let name = path.to_string_lossy();
        // The default file is the app's own, in its settings folder; another one was chosen, perhaps by an agent.
        let own = self.default_user_dict_path.as_deref() == Some(path);
        let check = |access| {
            if own {
                check_own_store(&name, access)
            } else if access == Access::Read {
                check_read(&name)
            } else {
                check_write(&name)
            }
        };
        // The save checks its path again, as one an agent named; the app's own file has passed its check here.
        let save = || crate::custom_dict::save_custom_dictionary(path, removed);
        let save = || if own { unconfined(save) } else { save() };
        if let Err(e) = check(Access::Read).and_then(|()| check(Access::Write)).and_then(|()| save()) {
            log::warn!("custom dictionary: save failed: {e}");
        }
    }

    /// Start an editing session at the document beginning with empty history and
    /// default view, preferences and a yellow highlighter independent of document undo.
    pub fn new(doc: Document) -> Self {
        Self::with_registry(doc, Arc::new(crate::cmd::registry()))
    }

    /// Initialise session defaults while sharing the immutable command registry with previews.
    pub(super) fn with_registry(doc: Document, registry: Arc<Registry>) -> Self {
        let DocState {
            doc,
            sel,
            view,
            pending,
            pending_at,
            path,
            disk_stamp,
            file_name,
            dirty,
            pending_move,
            find,
            goal_x,
            page_hint,
            new_header_parts,
            hf_return,
            hf_section,
            history,
            undo_evicted,
            redo,
            typing_open,
            join_next,
            equation_join_next,
            ime_text_join,
            join_anchor,
            autocap,
            rev,
            document_id,
            untitled,
            made_rev,
            password_rev,
            ime_body_epoch,
            cache,
            layout,
            typing,
            originals,
            md_source,
            md_file,
            picture_looks,
            versions,
            autosave,
            bib_style,
            merge,
            math,
            password,
            #[cfg(not(target_arch = "wasm32"))]
            recovery_slot,
            also_selected,
            member,
            column,
            column_mode,
            widened,
            edit_marks,
            go_back_step,
        } = DocState::new(doc, 1, ViewState::default());
        Session {
            doc,
            sel,
            view,
            pending,
            pending_at,
            last_highlight: wordcraft_doc::props::Highlight::Yellow,
            path,
            disk_stamp,
            file_name,
            user_dict_path: None,
            normal_store: None,
            pending_template: Vec::new(),
            run_depth: 0,
            default_user_dict_path: None,
            dirty,
            clipboard: None,
            clipboard_styles: None,
            pending_move,
            clipboard_text: String::new(),
            clipboard_html: String::new(),
            clipboard_rtf: String::new(),
            clip_history: Default::default(),
            find,
            goal_x,
            page_hint,
            registry,
            author: "WordCraft User".into(),
            initials: String::new(),
            painter: None,
            copied_format: None,
            status: String::new(),
            new_header_parts,
            hf_return,
            hf_section,
            review_target: None,
            history,
            undo_evicted,
            redo,
            typing_open,
            join_next,
            equation_join_next,
            ime_text_join,
            join_anchor,
            autocap,
            rev,
            document_id,
            untitled,
            made_rev,
            password_rev,
            protect_facts: std::sync::Mutex::new(None),
            format_state: std::sync::Mutex::new(None),
            text_box_anchor_reads: Arc::default(),
            text_box_anchor_epoch: Some(0),
            ime_body_epoch,
            ime_state_revision: None,
            ime_state_seen: None,
            ime_edit_outcome: ImeEditOutcome::default(),
            #[cfg(any(test, feature = "test-support"))]
            ime_state_exhausted: false,
            pending_ime_application_change: false,
            ime_origin: false,
            cache,
            layout,
            typing,
            originals,
            md_source,
            md_file,
            picture_looks,
            last_command: None,
            recording: None,
            macros: Default::default(),
            versions,
            building_blocks: Default::default(),
            autosave,
            bib_style,
            merge,
            ui_requests: Vec::new(),
            math,
            math_left: false,
            math_latex: false,
            math_normal_text: false,
            also_selected,
            member,
            edit_after: None,
            prefs: Prefs::default(),
            system_region: Default::default(),
            keymap: craft_keymap::Overrides::default(),
            findings: None,
            ribbon: crate::RibbonLayout::default(),
            editing_lang: None,
            read_aloud: Default::default(),
            windows: Default::default(),
            password,
            #[cfg(not(target_arch = "wasm32"))]
            recovery: None,
            #[cfg(not(target_arch = "wasm32"))]
            recovery_slot,
            column,
            column_mode,
            widened,
            edit_marks,
            go_back_step,
            others: Vec::new(),
            order: vec![document_id],
            untitled_count: 1,
        }
    }
}
