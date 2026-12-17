//! The editing session: document, selection, undo/redo, layout, view state.

use std::collections::BTreeSet;
use std::sync::Arc;

use serde_json::Value;
use wordcraft_doc::edit::Fragment;
use wordcraft_doc::props::CharProps;
use wordcraft_doc::{Document, PartKind, Path, Pos, StoryRef};
use wordcraft_layout::{DocLayout, LayoutCache, LayoutOptions, ViewMode};

use crate::{CmdError, ImeEditOutcome, Registry};

mod documents;
mod views;
pub use documents::{DocInfo, DocState};
use documents::{document_id_mark, next_document_id, untitled_name};
pub use views::WindowView;
mod history;
mod ime;
mod layout;
mod lifecycle;
mod query;
mod run;
mod snapshot;

use crate::doc_state;

/// Provenance of one document's last `applyHeadingStyles`: which map produced it and which
/// paragraphs that application actually wrote. Reuse on `edit.repeat` only when the map identity
/// matches — a later application of a different map must not inherit these paths (#10126 review).
/// Held behind an `Arc` so undo checkpoints, run snapshots and edit snapshots share the immutable
/// record instead of copying every path on every step (#10126 review, finding 4897526043).
#[derive(Clone, Debug, PartialEq)]
pub struct HeadingApplied {
    pub(crate) map_sig: String,
    pub(crate) paths: BTreeSet<Path>,
    /// The paragraph revision at write time, a stable identity alongside `paths`. A paragraph's
    /// `rev` is process-unique and changes only when that paragraph is edited: inserting a
    /// paragraph above shifts the path but keeps the rev, so Repeat still recognises its own
    /// product; a different paragraph with identical text has a different rev, and editing the
    /// written paragraph bumps its rev, so neither is mistaken for the product
    /// (#10126 full-review findings 4898989714 / 4899367157 / 4899500750).
    pub(crate) para_revs: BTreeSet<u64>,
    /// Paths this invocation actually wrote in this document, excluding historical paths carried
    /// over on Repeat. Formatting tracking may bump a written paragraph's revision after Apply
    /// publishes its provenance; only these paragraphs' revisions may be refreshed afterwards —
    /// a different paragraph (e.g. a TOC entry) that now occupies a historical path must not be
    /// recorded (#10126 full-review finding 4900807655).
    pub(crate) current_paths: BTreeSet<Path>,
}
/// Shared, immutable heading provenance: a `Path` owns a vector, so a map of thousands of written
/// paragraphs would otherwise be cloned into every undo step after one apply.
pub(crate) type SharedHeadingApplied = Arc<HeadingApplied>;
use crate::ime as ime_state;
use crate::locale;
use crate::prefs;
use crate::snapshot as snapshot_types;
use crate::view;
pub(crate) use doc_state::Widened;
pub use doc_state::{CellRange, ColumnBlock, FindState, MathEdit, Selection, UNDO_LIST_MAX, next_math_session};
use doc_state::{TypedWord, Undo, doc_bib_style};
use ime_state::ImeCaretState;
pub use locale::set_system_locale;
pub use locale::system_locale;
pub use prefs::Prefs;
pub use snapshot_types::EditSnapshot;
use snapshot_types::{LayoutSlots, RunSnapshot};
pub use view::{StylesPaneDock, ViewState};

/// An editing session: the app-wide state (clipboard, preferences, macros, the command registry…)
/// and the open documents. The active document's state is in the session's own fields, which
/// every command works on; the other open documents wait in [`DocState`] values and are swapped
/// in when they become active (see [`Session::documents`]).
pub struct Session {
    pub doc: Document,
    pub sel: Selection,
    pub view: ViewState,
    /// Formatting picked with a collapsed caret, applied to the next typed text.
    pub pending: Option<CharProps>,
    /// Where the caret was when Backspace carried [`Self::pending`] over from the character it
    /// deleted (#6518), moved on as typing advances the caret. That formatting is for typing
    /// there only: once the caret is anywhere else (a paste, Find, Go To or a click put it
    /// there) it is dropped (see [`Self::waiting`]). `None` for formatting picked at the caret.
    pub(crate) pending_at: Option<Pos>,
    /// Last highlighter choice for the shortcut; palette state, outside document undo.
    pub(crate) last_highlight: wordcraft_doc::props::Highlight,
    pub path: Option<std::path::PathBuf>,
    /// How `path` looked on disk (size and modified time) when the document was read from it or
    /// last saved to it: AutoSave writes it only while it still looks so (#7069). `None` when the
    /// document didn't come from that file here.
    pub disk_stamp: Option<crate::io::FileStamp>,
    /// Name given to a document not saved yet (File › Info › Rename): what Save suggests. A file
    /// name, not document metadata, so it is not part of the document or its undo history.
    pub file_name: Option<String>,
    pub dirty: bool,
    /// Where the custom dictionary is kept on disk, if the host wired one up. Only the desktop
    /// app does: headless sessions (MCP, `wordcraft-cli run`), tests and the web build leave
    /// `None`, so an agent's words stay in memory and never change the person's dictionary.
    /// Add to Dictionary and File › Options › Proofing save through it (#40).
    pub user_dict_path: Option<std::path::PathBuf>,
    /// Where the Normal template is kept, if the host wired one up (the desktop app: the
    /// settings folder; the web app: `localStorage`). Headless sessions, tests and runs without
    /// preferences leave `None`: new documents use the built-in formatting and Set As Default for
    /// all new documents is refused there (#4237). An agent driving the desktop app (`--control`,
    /// `mcp --connect`) runs in the app's session and so can change them, as it can the saved
    /// proofing language.
    pub normal_store: Option<Arc<dyn crate::normal_template::NormalStore>>,
    /// Set As Default changes waiting for the Normal template: written by [`Session::run`] only
    /// once the command has succeeded (see `cmd::defaults::TemplateEdit`).
    pub(crate) pending_template: Vec<crate::cmd::defaults::TemplateEdit>,
    /// How many [`Session::run`] calls are dispatching right now: a nested run hands its
    /// template queue to the outermost one.
    pub(crate) run_depth: u32,
    /// The default user dictionary path wired up by the host (usually `custom-dictionary.txt` in
    /// the settings directory), used when [`Prefs::custom_dictionary`] is reset to auto (#5840).
    pub default_user_dict_path: Option<std::path::PathBuf>,
    pub clipboard: Option<Fragment>,
    /// The document styles at Copy or Cut, for Merge Formatting after switching documents.
    pub(crate) clipboard_styles: Option<Arc<wordcraft_doc::styles::StyleSheet>>,
    /// The list definitions at Copy or Cut, paired with [`Self::clipboard_styles`] so imported
    /// styles keep their numbering references.
    pub(crate) clipboard_numbering: Option<Arc<wordcraft_doc::Numbering>>,
    /// Last numbering import keyed by (destination document id, source `Arc` pointer). Two
    /// equivalent lists in one snapshot must keep their destination mapping across repeated
    /// pastes instead of swapping when a previously allocated id starts to look like a same-ID
    /// match (#10131 review 4904552758). The destination id is part of the key because switching
    /// documents keeps this cache: X's mapping must not be replayed into an equivalent Y
    /// (#10131 review 4907331714).
    pub(crate) numbering_import_cache: Option<(
        u64,   // destination document id
        // #10131 review 4918756193: a raw Arc address can be reused after the source is freed,
        // applying a stale mapping to a new snapshot. A Weak keeps the identity check honest:
        // a freed source can never compare equal, while a repeated live-source paste still hits.
        std::sync::Weak<wordcraft_doc::Numbering>,
        std::collections::BTreeMap<u32, u32>, // source abstract id → destination abstract id
        std::collections::BTreeMap<u32, u32>, // source num id → destination num id
    )>,
    /// The revision table at Copy or Cut, paired with `clipboard_styles` so an imported style's
    /// tracked change keeps its original author and date after switching documents (#10131).
    pub(crate) clipboard_revisions: Option<Arc<Vec<wordcraft_doc::Revision>>>,
    /// A tracked cut the next paste can turn into a move (see `cmd::moves`).
    pub pending_move: Option<crate::cmd::moves::PendingMove>,
    /// Plain text mirror of the clipboard (for the system clipboard).
    pub clipboard_text: String,
    /// HTML for the system clipboard beside [`Self::clipboard_text`]: the copy's formatting for
    /// programs that read HTML, equations as MathML (#816); empty when nothing was copied.
    pub clipboard_html: String,
    /// RTF for the system clipboard beside [`Self::clipboard_html`], for programs that read RTF
    /// rather than HTML; empty when nothing was copied.
    pub clipboard_rtf: String,
    /// Items collected by Copy and Cut this session, for the Clipboard pane.
    pub clip_history: crate::cmd::edit::ClipHistory,
    pub find: FindState,
    /// Page x the caret tries to keep on Up/Down.
    pub goal_x: Option<f32>,
    /// Page the caret was last on (headers/footers repeat on many pages).
    pub page_hint: usize,
    pub registry: Arc<Registry>,
    /// Author name for comments and tracked changes.
    pub author: String,
    /// Initials for comments (File › Options › General); empty = the name's initials.
    pub initials: String,
    /// Format Painter: character formatting, eligible paragraph formatting and whether the brush stays on.
    pub painter: Option<(CharProps, Option<wordcraft_doc::props::ParaProps>, bool)>,
    /// Formatting picked up by Copy Formatting (Mod+Shift+C): Paste Formatting applies it as often
    /// as asked, as in Word, until the next Copy Formatting. A Format Painter pick is stored here
    /// as well. A partial source selection captures character formatting only.
    pub copied_format: Option<(CharProps, Option<wordcraft_doc::props::ParaProps>)>,
    /// Last message for the status bar / agents.
    pub status: String,
    /// Headers/footers `insert.createHeader`/`insert.createFooter` made for a page that had none
    /// (#960): `insert.closeHeader` takes those still empty away again, as Word does, and saving
    /// leaves them out. Kept after that, so one an undo brings back goes again on the next close.
    pub new_header_parts: Vec<u32>,
    /// The body selection a command left for a header or footer: `insert.closeHeader` puts it back.
    pub hf_return: Option<Selection>,
    /// The section of the page whose header or footer is open, which section commands act on
    /// (#5855). Kept apart from `page_hint`, which stops naming that section once a taller footer
    /// repaginates the pages, and from `hf_return`, which stays the body position to go back to.
    pub(crate) hf_section: Option<usize>,
    /// The style-definition change Next / Previous Change selected, for the Accept or Reject that
    /// follows (`cmd::review`). It names its document and selection, so it is shared by the open
    /// documents and stops counting once either changes.
    pub(crate) review_target: Option<crate::cmd::review::ReviewTarget>,
    /// Actual post-edit selection recorded by a command (e.g. `edit.replace`) before advancing
    /// the caret to the next match, used to map scoped Find results accurately.
    pub(crate) edit_after: Option<Selection>,
    /// Undo and redo steps. Shared so `run` can snapshot both stacks cheaply (a pointer per
    /// step) and put them back exactly when a command fails.
    history: Vec<Arc<Undo>>,
    /// Undo steps dropped so far because of the undo limit.
    undo_evicted: u64,
    redo: Vec<Arc<Undo>>,
    /// Typing is coalesced into one undo step until something else happens.
    typing_open: bool,
    /// The next mutating command joins the previous undo step (later frames of a drag).
    join_next: bool,
    /// The next equation typing command joins a successful equation `deleteSurrounding`'s undo
    /// step. Unlike [`Self::join_next`], any other command consumes and discards it, so an
    /// unrelated Bold or document replacement can never be merged into the deletion.
    equation_join_next: bool,
    /// The next `text.insert` at this exact selection joins a successful body
    /// `DeleteSurrounding`'s undo step. Any other command consumes and discards it, so an
    /// intervening edit owns its own checkpoint instead of being merged into the deletion.
    ime_text_join: Option<Selection>,
    /// Whether the undo group has a step of its own for the next joined command to merge
    /// into. A command that changed nothing leaves the group without one, so the next
    /// command in the group starts the step the group needs.
    join_anchor: bool,
    /// The newest automatic capitalisation, for Word's "Automatically add words to list" (#1857).
    pub(crate) autocap: Option<crate::cmd::tools::AutoCap>,
    rev: u64,
    /// Which document this is, unique in the process: changes when [`Session::set_document`]
    /// replaces it (an open into an untouched blank document, recover), never on an edit or when
    /// another document becomes active and this one comes back.
    document_id: u64,
    /// The number in an untitled document's name (`Document2`); 0 for one opened from a file.
    untitled: u32,
    /// `rev` when the document was made, for [`Session::is_untouched_blank`].
    made_rev: u64,
    /// Bumped by every password change ([`Session::password_rev`]); not a revision of the text.
    password_rev: u64,
    /// What Restrict Editing's outright refusals depend on, for greying out commands
    /// ([`Session::why_disabled`]): computed once per document, revision and author instead of
    /// for every button on every frame.
    protect_facts: std::sync::Mutex<Option<((u64, u64, String), crate::cmd::protect::Facts)>>,
    /// Cached result of [`crate::cmd::format::cached_state`] and the state key it was made for.
    pub(crate) format_state: std::sync::Mutex<Option<crate::cmd::format::StateCache>>,
    /// Style use counts and the `(document_id, rev)` stamp they were made for. The Styles pane
    /// asks for the style list every frame; walking the whole document that often is wasteful.
    pub(crate) style_counts: std::sync::Mutex<Option<((u64, u64), std::collections::BTreeMap<String, usize>)>>,
    /// How many times the document's body was replaced under the same [`Self::document_id`]
    /// (`document.setText`, version restore, compare, Undo/Redo). It is the body's IME
    /// replacement epoch: a composition must not survive the swap, even when the new body has
    /// the same text or the same bounded surrounding window.
    ime_body_epoch: u64,
    /// Engine-owned, checked, process-monotonic revision for IME receipts whose target cannot
    /// provide surrounding text. `None` means the allocator is exhausted (fail closed).
    ime_state_revision: Option<u64>,
    /// The caret/equation-session token the revision was last allocated for. It covers selection
    /// and caret changes without walking the document.
    ime_state_seen: Option<ImeCaretState>,
    /// The current command's explicit IME effect classification.
    ime_edit_outcome: ImeEditOutcome,
    /// Simulation of a globally exhausted IME revision allocator for front-end producer tests.
    /// Only [`Self::exhaust_ime_state_revision`] sets it; production builds do not compile it,
    /// and it only makes receipt classification fail closed.
    #[cfg(any(test, feature = "test-support"))]
    ime_state_exhausted: bool,
    /// A successful non-IME command changed document state since the last IME observation. It is
    /// drained before publishing a receipt and at observation time; it is never cleared by a later
    /// command. It covers mixed formatting/IME frames when available stamps ignore the revision.
    pending_ime_application_change: bool,
    /// Whether the current command was entered through [`Session::run_ime`]. Nested commands
    /// inherit the origin.
    ime_origin: bool,
    cache: LayoutCache,
    layout: LayoutSlots,
    /// The word being typed, left without a spelling squiggle ([`TypedWord`]).
    typing: Option<TypedWord>,
    /// Picture edits: edited media key → original media key (Reset Picture).
    pub originals: std::collections::HashMap<String, String>,
    /// View › Markdown Source: its text, while it is open.
    pub md_source: Option<crate::cmd::md_source::MdSource>,
    /// A Markdown file's own text, so Save can write it unchanged.
    pub md_file: crate::cmd::md_source::FileText,
    /// Picture effects, styles and borders: drawn media key → what was drawn on which bitmap,
    /// so the next one replaces them instead of drawing over them (#2052).
    pub picture_looks: std::collections::HashMap<String, crate::cmd::objects::PictureLook>,
    /// Last mutating command (Repeat).
    pub last_command: Option<(String, Value)>,
    /// Set by `edit.repeat` just before it replays the last mutating command, so a handler can
    /// tell a replay from a first call. Consumed by the handler it is meant for (#10126 review).
    pub replaying: bool,
    /// Paragraphs each document's last `applyHeadingStyles` actually wrote, keyed by document id:
    /// an `edit.repeat` replay leaves those paragraphs alone, but switching to another document
    /// (same paths, different paragraphs) must not inherit the record, and returning to the first
    /// document must still find its own record. Undo/Redo clears the active document's entry
    /// because the recorded write no longer exists in the restored document. A no-op replay
    /// carries the entry forward instead of replacing it with an empty set (#10126 round-6 review).
    pub heading_applied: std::collections::BTreeMap<u64, SharedHeadingApplied>,
    /// Macro being recorded: (name, steps).
    pub recording: Option<(String, Vec<(String, Value)>)>,
    pub macros: std::collections::BTreeMap<String, Vec<(String, Value)>>,
    /// Saved versions: (label, date, document).
    pub versions: Vec<(String, String, Document)>,
    /// Quick Parts / AutoText entries.
    pub building_blocks: std::collections::BTreeMap<String, Fragment>,
    pub autosave: bool,
    /// Citation style: APA, MLA, Chicago, IEEE.
    pub bib_style: String,
    /// Mail merge data source and preview.
    pub merge: crate::cmd::mailings::MergeState,
    /// Requests from commands to the UI (open a dialog, scroll…), drained by the front end.
    pub ui_requests: Vec<Value>,
    /// View › Window: the other WordCraft windows and Side by Side (#322).
    pub windows: crate::cmd::view::Windows,
    /// Read Aloud player (Review › Speech).
    pub read_aloud: crate::speech::ReadAloud,
    /// Preferences the front end saves between runs.
    pub prefs: Prefs,
    /// The system region (#838): the paper a new blank document starts on, the default
    /// measurement unit and the decimal separator. The front end sets it from the platform (the
    /// browser's locale on the web); headless sessions keep `en-US`. A region the user chose
    /// ([`Prefs::region`]) wins: read it with [`Session::region`].
    pub system_region: wordcraft_geom::Region,
    /// Custom keyboard shortcuts (`tools.customizeKeyboard`) over the registry's keys; the front
    /// end saves them too. Read with [`Session::keymap`].
    keymap: craft_keymap::Overrides,
    /// The Accessibility checker's findings and the `(document_id, rev)` they were made for, so
    /// the pane reading them every frame runs the checker only after a change.
    findings: Option<((u64, u64), Vec<Value>)>,
    /// Custom ribbon and Quick Access Toolbar (`tools.customizeRibbon`); the front end saves it too.
    pub ribbon: crate::RibbonLayout,
    /// The language new blank documents (and opened plain text) are written in, a BCP 47 tag;
    /// `None` is WordCraft's default, US English. The front end sets it from the interface
    /// language with [`Session::set_editing_language`] (a Polish interface writes Polish).
    pub editing_lang: Option<String>,
    /// Editing inside an equation: which one and the caret in it.
    pub math: Option<MathEdit>,
    /// The running command left the equation being edited before it ran (see [`Session::run`]),
    /// so Left/Right don't open the equation the caret now sits next to (#4138).
    pub(crate) math_left: bool,
    /// Equations are typed in LaTeX rather than the linear format.
    pub math_latex: bool,
    /// Text typed into equations is normal (non-math) text.
    pub math_normal_text: bool,
    /// The password Word documents are saved with (File › Info › Protect Document › Encrypt with
    /// Password, `file.encrypt`); `None` saves them unencrypted. Kept from a password-protected
    /// file that was opened, cleared when the document is replaced.
    pub password: Option<crate::io::Password>,
    /// The recovery worker every open document's copy is kept through (desktop hosts only).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) recovery: Option<crate::recovery::Recovery>,
    /// The active document's recovery copy.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) recovery_slot: crate::recovery::Slot,
    /// More pictures and shapes selected along with the one the selection holds (Shift+click),
    /// for Group. Cleared by any edit or selection change other than adding to it.
    pub also_selected: Vec<Pos>,
    /// The member of the selected Drawing Canvas picked on its own (#2637), which Shape Format,
    /// Delete, Copy and the frame act on; see [`crate::cmd::canvas::selected_member`]. Cleared by
    /// any selection change, caret movement or undo.
    pub member: Option<crate::cmd::canvas::CanvasMember>,
    /// Column (block) selection, if one was made (see [`Session::column_segments`]).
    pub column: Option<ColumnBlock>,
    /// Column selection mode (Ctrl+Shift+F8): caret movement extends the block.
    pub column_mode: bool,
    /// A selection widened to whole table cells or rows, and where it really runs (see
    /// [`Session::sel_ends`]).
    pub(crate) widened: Option<Widened>,
    /// Where the last edits happened, oldest first (at most [`EDIT_MARKS`]), for Go Back
    /// (Shift+F5). Positions aren't mapped through later edits; they're clamped when used.
    edit_marks: Vec<Pos>,
    /// How many Go Back presses since the last edit (which place comes next).
    go_back_step: usize,
    /// The open documents other than the active one, in no particular order.
    others: Vec<DocState>,
    /// Every open document's id, the active one's too, in the order they were opened.
    order: Vec<u64>,
    /// Untitled documents made so far, for the next one's name (`Document3`).
    untitled_count: u32,
}

impl Session {
    /// File name of the persisted custom dictionary inside the settings folder.
    pub const USER_DICT_FILE: &str = "custom-dictionary.txt";

    /// The user's keyboard shortcut changes.
    pub fn keymap(&self) -> &craft_keymap::Overrides {
        &self.keymap
    }

    /// The user's keyboard shortcut changes, to replace or edit (the saved preferences).
    pub fn keymap_mut(&mut self) -> &mut craft_keymap::Overrides {
        &mut self.keymap
    }

    /// The Accessibility checker's findings for the open document as it is now
    /// ([`crate::cmd::accessibility::check`]). The checker runs again only when the document
    /// changed: an edit bumps [`Session::rev`], a replacement changes [`Session::document_id`].
    pub fn accessibility_findings(&mut self) -> &[Value] {
        let stamp = (self.document_id, self.rev);
        if self.findings.as_ref().is_none_or(|(made_for, _)| *made_for != stamp) {
            self.findings = Some((stamp, crate::cmd::accessibility::check(&self.doc)));
        }
        self.findings.as_ref().map_or(&[], |(_, findings)| findings.as_slice())
    }

    /// Update `page_hint` and, when editing a header or footer, keep `hf_section` aligned
    /// with the section of `page` if that section displays the active part.
    pub fn set_page_hint(&mut self, page: usize) {
        self.page_hint = page;
        if let StoryRef::Part(id) = self.sel.focus.story
            && self.doc.parts.get(&id).is_some_and(|p| matches!(p.kind, wordcraft_doc::PartKind::Header | wordcraft_doc::PartKind::Footer))
            && let Some(sec) = self.cached_layout().and_then(|l| l.pages.get(page)).map(|pg| pg.section)
        {
            let sections = self.doc.sections();
            let sec = sec.min(sections.len().saturating_sub(1));
            if crate::cmd::page::section_uses_hf_part(&sections, sec, id) {
                self.hf_section = Some(sec);
            }
        }
    }
}
