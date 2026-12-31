use serde::{Deserialize, Serialize};
use wordcraft_doc::props::CharProps;
use wordcraft_doc::{Document, Path, Pos, StoryRef, Table};

/// A selection: anchor (where it started) and focus (where the caret is).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Selection {
    pub anchor: Pos,
    pub focus: Pos,
}

impl Selection {
    pub fn caret(p: Pos) -> Self {
        Selection { anchor: p.clone(), focus: p }
    }
    pub fn is_collapsed(&self) -> bool {
        self.anchor == self.focus
    }
    /// (start, end) in document order.
    pub fn ordered(&self) -> (Pos, Pos) {
        if self.anchor <= self.focus { (self.anchor.clone(), self.focus.clone()) } else { (self.focus.clone(), self.anchor.clone()) }
    }
}

/// The word being typed, left without a spelling squiggle until the caret leaves it (#1552).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TypedWord {
    /// Where the caret was when the word was typed.
    pub(super) at: Pos,
    /// The word's byte range in its paragraph.
    pub(super) start: usize,
    pub(super) end: usize,
}

/// A column (block) selection: the same x range on every line between two corners.
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnBlock {
    /// The stream selection the block was made with (its corners). The block is current only
    /// while `Session::sel` still equals it, so any ordinary caret move or selection drops it.
    pub sel: Selection,
    /// Page x of the anchor and focus corners (points); the block spans the range between.
    pub anchor_x: f32,
    pub focus_x: f32,
    /// One `(start, end)` per line, in document order, each inside one paragraph.
    pub segments: Vec<(Pos, Pos)>,
    /// Set when the block is whole table cells (Select Cell, Row, Column or Table, or the mouse in
    /// a table's selection areas): one segment per paragraph of the cells.
    pub cells: Option<CellRange>,
}

/// Whole table cells selected: rows `rows.0..=rows.1` and every cell of them that reaches into
/// grid columns `cols.0..=cols.1`.
#[derive(Clone, Debug, PartialEq)]
pub struct CellRange {
    pub story: StoryRef,
    pub table: Path,
    pub rows: (usize, usize),
    pub cols: (usize, usize),
    /// The cells are one run of the text (cells of one row, or whole rows), so the stream
    /// selection between the corners holds just them and commands act on that as usual.
    /// Otherwise (part of a column) text edits and formatting go cell by cell.
    pub stream: bool,
}

impl CellRange {
    /// The selected cells of table `t` (row, cell index), in document order.
    pub fn cells(&self, t: &Table) -> Vec<(usize, usize)> {
        let ((r0, r1), (g0, g1)) = (self.rows, self.cols);
        let mut out = Vec::new();
        for (r, row) in t.rows.iter().enumerate().take(r1.saturating_add(1)).skip(r0) {
            let mut g = row.first_grid();
            for (c, cell) in row.cells.iter().enumerate() {
                let end = g.saturating_add(cell.span());
                if g <= g1 && end > g0 {
                    out.push((r, c));
                }
                g = end;
            }
        }
        out
    }
}

/// A selection Word's table rule widened to whole cells or rows (`cmd::table::extend_selection`),
/// and where it really runs.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Widened {
    /// The selection it became; this is current while `Session::sel` still equals it.
    pub sel: Selection,
    /// Where the selection was really extended from and to: extending it again goes on from here.
    pub ends: Selection,
}

/// Find/replace state.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct FindState {
    pub query: String,
    /// Search-only command arguments, newest first. Never written to disk.
    #[serde(skip)]
    pub(crate) recent_regex: std::sync::Arc<Vec<serde_json::Value>>,
    pub replace: String,
    pub match_case: bool,
    pub whole_word: bool,
    pub regex: bool,
    /// Word's "Use wildcards" (#543).
    pub wildcards: bool,
    /// Take Find what literally: no `^` codes (`special: false`).
    pub literal: bool,
    pub match_prefix: bool,
    pub match_suffix: bool,
    pub ignore_punct: bool,
    pub ignore_space: bool,
    /// Matches from the last search: (start, end). Shared: [`Self::saved_results`] copies them
    /// for every command.
    #[serde(skip)]
    pub results: std::sync::Arc<Vec<(Pos, Pos)>>,
    /// Revision and story of `results`; absent when Navigation has cleared its results.
    #[serde(skip)]
    pub results_revision: Option<(u64, StoryRef)>,
    /// Bounds of a selection-limited Advanced Find, adjusted as edits move or clear it.
    #[serde(skip)]
    pub results_selection: Option<(Pos, Pos)>,
    /// Generation counter bumped every time `results` come from a different search: another
    /// query, option, story or scope. The same search run again keeps it, whatever it finds.
    #[serde(skip)]
    pub results_gen: u64,
    /// The search `results` came from.
    #[serde(skip)]
    results_from: Option<SearchKey>,
    pub current: usize,
    /// Reading Highlight: mark every match of `query` in the body.
    pub highlight: bool,
    /// Highlighted matches, for the document revision they were found in.
    #[serde(skip)]
    pub highlights: Option<(u64, Vec<(Pos, Pos)>)>,
}

/// What a search looked for and where: two searches with equal keys are the same search.
#[derive(Clone, Debug, PartialEq)]
struct SearchKey {
    query: String,
    options: [bool; 9],
    story: StoryRef,
    /// Only the matches inside a selection were kept.
    in_selection: bool,
}

impl FindState {
    /// Each entry can be passed directly to `edit.find` for this document.
    pub fn recent_regex(&self) -> &[serde_json::Value] {
        &self.recent_regex
    }

    /// Keep a small menu of successful patterns. Never retain replacement text,
    /// selections or results, even if the command that ran was Replace All.
    pub(crate) fn remember_regex(&mut self) {
        if !self.regex || self.query.is_empty() || self.query.len() > 4096 {
            return;
        }
        let params = serde_json::json!({
            "text": self.query, "regex": true, "matchCase": self.match_case, "wholeWord": self.whole_word,
            "matchPrefix": self.match_prefix, "matchSuffix": self.match_suffix, "ignorePunct": self.ignore_punct,
            "ignoreSpace": self.ignore_space, "wildcards": self.wildcards, "special": !self.literal,
        });
        if self.recent_regex.first() == Some(&params) {
            return;
        }
        let recent = std::sync::Arc::make_mut(&mut self.recent_regex);
        recent.retain(|entry| entry["text"] != self.query);
        recent.insert(0, params);
        recent.truncate(5);
    }

    /// Replaces `results` with those of a search of `story` with the current query and options
    /// (`in_selection`: only the matches inside a selection). `results_gen` is bumped only when
    /// that is a different search from the one before, so the same search run again (Find Next
    /// after a Navigation pane search) keeps the generation, also when an edit in between has
    /// moved or removed matches (#9929).
    pub fn set_results(&mut self, results: Vec<(Pos, Pos)>, story: StoryRef, in_selection: bool) {
        let key = SearchKey { query: self.query.clone(), options: self.options(), story, in_selection };
        if self.results_from.as_ref() != Some(&key) {
            self.results_from = Some(key);
            self.results_gen = self.results_gen.wrapping_add(1);
        }
        self.results = results.into();
    }

    pub fn clear_results(&mut self) {
        self.results_revision = None;
        self.results_selection = None;
        if self.results_from.take().is_some() || !self.results.is_empty() {
            self.results = Default::default();
            self.results_gen = self.results_gen.wrapping_add(1);
        }
    }

    /// Takes the results (with the state that refreshes them) out, leaving none, so a search of
    /// another scope can run without changing what Navigation shows; [`Self::restore_results`]
    /// puts them back.
    pub fn stash_results(&mut self) -> StashedResults {
        StashedResults {
            results: std::mem::take(&mut self.results),
            revision: self.results_revision.take(),
            selection: self.results_selection.take(),
            current: self.current,
            results_gen: self.results_gen,
            from: self.results_from.take(),
            search: None,
        }
    }

    /// A copy of the results, whether or not the search was limited to a selection, with the
    /// query and options that made them, for [`Self::restore_results`]: a command that fails
    /// after a search of its own leaves neither behind.
    pub(crate) fn saved_results(&self) -> StashedResults {
        StashedResults {
            selection: self.results_selection.clone(),
            results: self.results.clone(),
            revision: self.results_revision,
            current: self.current,
            results_gen: self.results_gen,
            from: self.results_from.clone(),
            search: Some((self.query.clone(), self.replace.clone(), self.options())),
        }
    }

    /// The options of the search, in the order of [`SearchKey::options`].
    fn options(&self) -> [bool; 9] {
        [
            self.match_case,
            self.whole_word,
            self.regex,
            self.wildcards,
            self.literal,
            self.match_prefix,
            self.match_suffix,
            self.ignore_punct,
            self.ignore_space,
        ]
    }

    /// Puts back what [`Self::stash_results`] took out or [`Self::saved_results`] copied.
    pub fn restore_results(&mut self, stashed: StashedResults) {
        if let Some((query, replace, options)) = stashed.search {
            self.query = query;
            self.replace = replace;
            [
                self.match_case,
                self.whole_word,
                self.regex,
                self.wildcards,
                self.literal,
                self.match_prefix,
                self.match_suffix,
                self.ignore_punct,
                self.ignore_space,
            ] = options;
        }
        self.results = stashed.results;
        self.results_revision = stashed.revision;
        self.results_selection = stashed.selection;
        self.current = stashed.current;
        self.results_gen = stashed.results_gen;
        self.results_from = stashed.from;
    }
}

/// Find results set aside by [`FindState::stash_results`].
#[derive(Debug)]
pub struct StashedResults {
    results: std::sync::Arc<Vec<(Pos, Pos)>>,
    revision: Option<(u64, StoryRef)>,
    selection: Option<(Pos, Pos)>,
    current: usize,
    results_gen: u64,
    from: Option<SearchKey>,
    /// The query, the replacement and the options the results are for, when they go back with
    /// them.
    search: Option<(String, String, [bool; 9])>,
}

#[derive(Clone)]
pub(super) struct Undo {
    pub(super) label: String,
    pub(super) doc: Document,
    pub(super) sel: Selection,
    /// Formatting waiting at the caret (Bold with nothing selected), so Undo takes it back too.
    pub(super) pending: Option<CharProps>,
    /// Where that formatting applies, if Backspace carried it over (`Session::pending_at`).
    pub(super) pending_at: Option<Pos>,
    /// Bold waiting at the math caret (`MathEdit::bold`), which Undo takes back the same way,
    /// with the equation it waits in.
    pub(super) math_bold: Option<(Pos, bool)>,
    /// The column block or whole cells the selection was (undoing brings the selection back as
    /// it was).
    pub(super) column: Option<ColumnBlock>,
    /// Where the edit started in the pre-step document, for mapping scoped Find results on Undo/Redo.
    pub(super) edit_before: Option<Selection>,
    /// Where the edit ended in the post-step document, for mapping scoped Find results on Undo/Redo.
    pub(super) edit_after: Option<Selection>,
    /// Whether this step replaced the whole body (`document.setText`).
    pub(super) replaces_body: bool,
}

/// The number of edit locations Go Back cycles through (Word: four).
pub(super) const EDIT_MARKS: usize = 4;

/// The equation being edited.
#[derive(Clone, Debug, PartialEq)]
pub struct MathEdit {
    /// The equation object (its U+FFFC). This moves as the document is edited, so it is not an
    /// IME owner; [`Self::session`] is.
    pub at: Pos,
    /// The caret inside it.
    pub pos: wordcraft_doc::math_edit::MathPos,
    /// A stable token for this editing session, unique across documents and re-entry.
    pub session: u64,
    /// Bold turned on or off at the caret for what is typed next (Bold with nothing selected),
    /// until the caret moves.
    pub bold: Option<bool>,
}

/// Next stable token for an equation editing session, or `None` when the counter is exhausted.
///
/// Exhaustion fails closed: a repeated token could let a cached IME context outlive the
/// equation it described, so the caller refuses to start editing instead.
pub fn next_math_session() -> Option<u64> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.try_update(std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed, |n| n.checked_add(1)).ok()
}

/// The citation style a document records (References › Style), APA when it records none or
/// one we don't know.
/// The byte range of the word the caret at `off` ends or sits in, counting apostrophes and
/// hyphens as the spelling check does; `None` unless a letter or digit comes before the caret.
pub(super) fn typed_range(text: &str, off: usize) -> Option<(usize, usize)> {
    let in_word = |c: char| wordcraft_doc::bidi::is_word_char(c) || matches!(c, '’' | '-');
    let before = text.get(..off)?;
    let start = before.char_indices().rev().take_while(|&(_, c)| in_word(c)).last().map(|(i, _)| i)?;
    let end = off.saturating_add(text.get(off..)?.chars().take_while(|&c| in_word(c)).map(char::len_utf8).sum::<usize>());
    text.get(start..off)?.chars().any(char::is_alphanumeric).then_some((start, end))
}

/// The name of `doc`'s bibliography style, APA when it names none we know.
pub(super) fn doc_bib_style(doc: &Document) -> String {
    doc.settings.bib_style.as_deref().and_then(crate::cmd::citations::find_style).map_or("APA", |st| st.name).to_string()
}

/// Most pending front-end requests a session keeps.
pub const MAX_UI_REQUESTS: usize = 64;

/// Maximum undo depth.
pub(super) const MAX_UNDO: usize = 500;

/// How many steps the Undo button's list shows (#701); `edit.undoTo` reaches no further.
pub const UNDO_LIST_MAX: usize = 100;
