use std::collections::{BTreeMap, HashMap};

use super::{
    Arc, Block, CharProps, CmdError, CmdResult, Document, InlineObject, Paragraph, RevisionKind, Selection, Session, StoryRef, Value, json, p,
    para_block,
};
use wordcraft_doc::para::OBJ;

/// Compare and Combine take the same settings.
pub(super) const COMPARE_PARAMS: &str = r#"{"path"?: string (revised document), "text"?: string (revised text), "original"?: string (original document; default: this one), "author"?: string (label changes with), "caseChanges"?: bool, "whiteSpace"?: bool, "formatting"?: bool (default true: differences count), "level"?: "word|character" (default word, except a paragraph mostly made of CJK characters, which diffs by character unless "word" is given explicitly; character: paragraphs over 2000 characters fall back to word; see characterFallback/notHonoured), "showIn"?: "original|revised|new" (revised/new: an untitled document), "moves"|"comments"|"tables"|"headersFooters"|"textBoxes"|"fields"?: bool (accepted; not honoured yet except tables, always compared), "footnotes"?: bool (default true: compare footnotes and endnotes)}"#;

/// What Compare / Combine compares (the More >> settings of Word's dialog).
struct CompareOptions {
    /// Differences only in letter case count as changes.
    case: bool,
    /// Differences only in white space count as changes.
    white_space: bool,
    /// Formatting differences become tracked formatting changes.
    formatting: bool,
    /// Changed paragraphs are compared character by character (else word by word).
    characters: bool,
    /// The caller asked for word level explicitly (`"level": "word"`), so the
    /// mostly-CJK default in `word_diff` must not switch a paragraph to characters.
    word_level_explicit: bool,
}

impl CompareOptions {
    /// The text a comparison sees: case folded and white space collapsed as the options say.
    fn key(&self, t: &str) -> String {
        normalize_str_spans::<false>(t, self.case, self.white_space, &[]).0
    }
}

/// Typed failure returned by document comparison (`review.compare` / `review.combine`).
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum CompareError {
    #[error("cyclic text box story graph in {side} document (story {story})")]
    CyclicStoryGraph { side: &'static str, story: u32 },
    #[error("compare text box adoption budget exceeded: {detail}")]
    BudgetExceeded { detail: String },
    #[error("compare failed: {0}")]
    PartIdExhausted(String),
}

impl CompareError {
    fn from_adopt(side: &'static str, err: wordcraft_doc::AdoptError) -> Self {
        match err {
            wordcraft_doc::AdoptError::CyclicStoryGraph(story) => Self::CyclicStoryGraph { side, story },
            wordcraft_doc::AdoptError::StoryBudgetExceeded { limit } => Self::BudgetExceeded { detail: format!("story limit of {limit} exceeded") },
            wordcraft_doc::AdoptError::ByteBudgetExceeded { limit } => {
                Self::BudgetExceeded { detail: format!("byte limit of {limit} bytes exceeded") }
            }
            wordcraft_doc::AdoptError::PartIdExhausted => Self::PartIdExhausted(err.to_string()),
        }
    }
}

/// Context and tracking counters for diffing document blocks and paragraph contents.
struct DiffCtx<'a> {
    ins: u32,
    del: u32,
    opts: &'a CompareOptions,
    author: &'a str,
    date: &'a str,
    budget: &'a mut u64,
    char_fallbacks: &'a mut usize,
    table_fallbacks: &'a mut usize,
    section_fallbacks: &'a mut usize,
    changes: usize,
    plain_revised: bool,
    /// True only while diffing the document's main body (where paragraph section breaks live).
    in_body: bool,
    textbox_depth: usize,
    /// Story part ids allocated inside the active root VML shape's in-place merge transaction,
    /// tracked so an abort at any inner depth rolls back cleanly to atomic root replacement.
    tx_allocated: Vec<u32>,
    /// Set when any nested node inside an active root VML merge declines or fails; unwinds to the
    /// root shape without emitting a mid-tree local fallback.
    tx_aborted: bool,
}

/// Changed paragraphs longer than this (in characters) are compared word by word even at
/// character level, so the comparison table stays small.
const MAX_CHAR_DIFF: usize = 2000;

/// Compare the current document (original, or `original` from a file) with a revised one: the
/// result shows the differences as tracked insertions, deletions and formatting changes, labelled
/// with `author`. Options Word offers that the comparison can't honour yet (moves, comments,
/// headers and footers, text boxes, fields) are accepted and listed in the result. Footnotes and
/// endnotes are compared by default (`footnotes`: true), tracking edits, insertions, deletions,
/// and paragraph formatting changes within note stories.
/// When character-level comparison is requested (`"level": "character"`) but any paragraph exceeds
/// [`MAX_CHAR_DIFF`] characters, it falls back to word-level diff for that paragraph, surfaces the
/// fallback count in `"characterFallback"`, and includes `"level"` in `"notHonoured"`. Without an
/// explicit level, a paired paragraph mostly made of CJK characters diffs character by character
/// (CJK text has no word spaces to tokenise on), unless `"level": "word"` was given explicitly. When a
/// same-text table has media changes but an incompatible layout or exceeds [`wordcraft_doc::table::MAX_TABLE_DEPTH`],
/// structural table replacement is deferred and `"tables"` is listed in `"notHonoured"`.
pub(super) fn compare(s: &mut Session, v: &Value) -> CmdResult {
    // A revised side given as plain text carries no real runs or properties; one opened from a
    // path does. The diff takes the revised formatting only in the latter case.
    let (revised, plain_revised) = if let Some(t) = p::str(v, "text") {
        (Document::from_text(t), true)
    } else if let Some(path) = p::str(v, "path") {
        (crate::io::open_path(std::path::Path::new(path)).map_err(CmdError::Failed)?, false)
    } else {
        return Err(CmdError::Params("`path` or `text` of the revised document is required".into()));
    };
    let show_in = p::str(v, "showIn").unwrap_or("original");
    if !matches!(show_in, "original" | "revised" | "new") {
        return Err(CmdError::Params("`showIn` is \"original\", \"revised\" or \"new\"".into()));
    }
    let work_doc = if let Some(path) = p::str(v, "original") {
        let mut doc = crate::io::open_path(std::path::Path::new(path)).map_err(CmdError::Failed)?;
        doc.ensure_nonempty();
        doc
    } else {
        s.doc.clone()
    };
    let level = p::str(v, "level");
    let opts = CompareOptions {
        case: p::bool(v, "caseChanges").unwrap_or(true),
        white_space: p::bool(v, "whiteSpace").unwrap_or(true),
        formatting: p::bool(v, "formatting").unwrap_or(true),
        characters: matches!(level, Some("character") | Some("char")),
        word_level_explicit: matches!(level, Some("word")),
    };
    let compare_notes = p::bool(v, "footnotes").unwrap_or(true);
    let mut not_honoured: Vec<&str> =
        ["moves", "comments", "headersFooters", "textBoxes", "fields"].into_iter().filter(|k| v.get(*k).is_some()).collect();
    let author = p::str(v, "author").map(str::trim).filter(|a| !a.is_empty()).map(str::to_string).unwrap_or_else(|| s.author.clone());
    let date = crate::cmd::now_iso();
    let mut adopt_budget = wordcraft_doc::AdoptBudget::default();
    let run_params = CompareRun { opts: &opts, compare_notes, plain_revised, author: &author, date: &date, cell_budget: MAX_COMPARE_CELLS };
    let CompareResult { doc: work_doc, changes, char_fallbacks, table_fallbacks, section_fallbacks } =
        compare_documents_with_budget(work_doc, revised, &run_params, &mut adopt_budget)?;

    s.doc = work_doc;
    s.doc.ensure_nonempty();
    s.note_body_replaced();
    s.math = None;
    if show_in != "original" || p::str(v, "original").is_some() {
        // The result is a new, untitled document: saving it never overwrites either file.
        s.path = None;
        s.file_name = None;
        // Version snapshots belong to the document they were taken from, including when
        // Compare creates an untitled result from the current document.
        s.clear_versions();
    }
    if char_fallbacks > 0 {
        log::warn!(
            "compare: {char_fallbacks} paragraph(s) exceeded character diff limit of {MAX_CHAR_DIFF}; fell back from character to word level diff"
        );
        if !not_honoured.contains(&"level") {
            not_honoured.push("level");
        }
    }
    if table_fallbacks > 0 {
        log::warn!(
            "compare: {table_fallbacks} table(s) with media changes could not be compared cell by cell due to incompatible layout or nesting depth"
        );
        if !not_honoured.contains(&"tables") {
            not_honoured.push("tables");
        }
    }
    if section_fallbacks > 0 {
        log::warn!(
            "compare: {section_fallbacks} one-sided section break(s) could not be tracked reversibly without a following paragraph; preserved original section presence"
        );
        if !not_honoured.contains(&"sections") {
            not_honoured.push("sections");
        }
    }
    s.sel = Selection::caret(s.doc.start_of(StoryRef::Body));
    Ok(json!({
        "changes": changes,
        "author": author,
        "notHonoured": not_honoured,
        "characterFallback": char_fallbacks,
    }))
}

struct CompareRun<'a> {
    opts: &'a CompareOptions,
    compare_notes: bool,
    plain_revised: bool,
    author: &'a str,
    date: &'a str,
    cell_budget: u64,
}

struct CompareResult {
    doc: Document,
    changes: usize,
    char_fallbacks: usize,
    table_fallbacks: usize,
    section_fallbacks: usize,
}

/// Core compare pipeline over owned `work_doc` and `revised` documents, failing closed with a
/// typed [`CompareError`] on cyclic story graphs or exhausted adoption budgets before the caller
/// commits any changes to a [`Session`].
fn compare_documents_with_budget(
    mut work_doc: Document,
    mut revised: Document,
    run: &CompareRun<'_>,
    adopt_budget: &mut wordcraft_doc::AdoptBudget,
) -> Result<CompareResult, CompareError> {
    // Reject cyclic text box story graphs at the door on both sides (txbxContent is a tree).
    work_doc.validate_textbox_stories().map_err(|e| CompareError::from_adopt("original", e))?;
    revised.validate_textbox_stories().map_err(|e| CompareError::from_adopt("revised", e))?;

    let mut budget = run.cell_budget;
    let mut raw_media = std::mem::take(&mut revised.media);
    let mut media_map = BTreeMap::new();
    let notes = prepare_notes(&mut work_doc, &mut revised, &mut raw_media, &mut media_map, run.opts, run.compare_notes, adopt_budget)?;
    let old: Vec<Arc<Block>> = work_doc.body.clone();
    let mut new: Vec<Arc<Block>> = if revised.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox) {
        let mut frag = revised.body_fragment();
        for b in &mut frag.blocks {
            remap_block_media(b, &mut |k| adopt_media_key(&mut work_doc, &mut raw_media, &mut media_map, k));
        }
        for part in frag.parts.values_mut() {
            for b in &mut part.blocks {
                remap_block_media(Arc::make_mut(b), &mut |k| adopt_media_key(&mut work_doc, &mut raw_media, &mut media_map, k));
            }
        }
        // The revised document's text boxes get stories of their own in the result, so its
        // boxes never show a story of the original's (or none at all). Exhausting the adoption
        // budget fails closed rather than silently dropping stories.
        work_doc
            .adopt_fragment_with_budget(&frag, adopt_budget)
            .map_err(|e| CompareError::from_adopt("revised", e))?
            .into_iter()
            .map(Arc::new)
            .collect()
    } else {
        for b in &mut revised.body {
            remap_block_media(Arc::make_mut(b), &mut |k| adopt_media_key(&mut work_doc, &mut raw_media, &mut media_map, k));
        }
        std::mem::take(&mut revised.body)
    };
    // The revised paragraphs' list IDs must name definitions in the result (#6900).
    work_doc.adopt_lists(&revised.numbering, &mut new);
    work_doc.revisions.push(crate::cmd::made_revision(RevisionKind::Insert, run.author.to_string(), run.date.to_string()));
    let ins = (work_doc.revisions.len() - 1) as u32;
    work_doc.revisions.push(crate::cmd::made_revision(RevisionKind::Delete, run.author.to_string(), run.date.to_string()));
    let del = (work_doc.revisions.len() - 1) as u32;
    let mut char_fallbacks = 0usize;
    let mut table_fallbacks = 0usize;
    let mut section_fallbacks = 0usize;
    let (out, changes) = {
        let mut ctx = DiffCtx {
            ins,
            del,
            opts: run.opts,
            author: run.author,
            date: run.date,
            budget: &mut budget,
            char_fallbacks: &mut char_fallbacks,
            table_fallbacks: &mut table_fallbacks,
            section_fallbacks: &mut section_fallbacks,
            changes: 0,
            plain_revised: run.plain_revised,
            in_body: true,
            textbox_depth: 0,
            tx_allocated: Vec::new(),
            tx_aborted: false,
        };
        let out = diff_blocks(&mut work_doc, &old, &new, &mut ctx, 0);
        ctx.in_body = false;
        if run.compare_notes {
            diff_notes(&mut work_doc, &revised, &mut raw_media, &mut media_map, &notes, &mut ctx, adopt_budget)?;
        }
        (out, ctx.changes)
    };
    work_doc.body = out;
    Ok(CompareResult { doc: work_doc, changes, char_fallbacks, table_fallbacks, section_fallbacks })
}

/// Paired, inserted, and deleted footnote/endnote IDs resolved by [`prepare_notes`].
struct NotePlan {
    paired: Vec<(u32, u32)>,
    inserted: Vec<u32>,
    deleted: Vec<u32>,
}

/// Aligns footnotes and endnotes between `doc` and `revised`, remaps note references in `revised`,
/// and adopts newly inserted note parts (along with their text boxes and media) into `doc`.
fn prepare_notes(
    doc: &mut Document,
    revised: &mut Document,
    raw_media: &mut BTreeMap<String, Arc<Vec<u8>>>,
    media_map: &mut BTreeMap<String, String>,
    opts: &CompareOptions,
    compare_notes: bool,
    adopt_budget: &mut wordcraft_doc::AdoptBudget,
) -> Result<NotePlan, CompareError> {
    let mut note_budget = MAX_NOTE_ALIGN_BUDGET;
    let mut note_map = std::collections::HashMap::new();
    let mut paired_notes = Vec::new();
    let mut adopted_notes = Vec::new();
    let mut inserted_notes = Vec::new();
    let mut deleted_notes = Vec::new();

    for kind in [wordcraft_doc::PartKind::Footnote, wordcraft_doc::PartKind::Endnote] {
        let orig_ids = document_note_ids(doc, kind);
        let rev_ids = document_note_ids(revised, kind);
        let (paired, inserted, deleted) = align_notes(doc, &orig_ids, revised, &rev_ids, kind, opts, &mut note_budget);
        for (o, r) in paired {
            note_map.insert(r, o);
            if compare_notes {
                paired_notes.push((o, r));
            }
        }
        for r in inserted {
            let new_id = doc.add_part(kind, Vec::new());
            note_map.insert(r, new_id);
            adopted_notes.push((new_id, r));
            if compare_notes {
                inserted_notes.push(new_id);
            }
        }
        if compare_notes {
            deleted_notes.extend(deleted);
        }
    }
    if !note_map.is_empty() {
        revised.body = revised.body.iter().map(|b| Arc::new(remap_note_refs(b, &note_map, 0))).collect();
        for part in revised.parts.values_mut() {
            part.blocks = part.blocks.iter().map(|b| Arc::new(remap_note_refs(b, &note_map, 0))).collect();
        }
    }
    for (new_id, rev_id) in adopted_notes {
        let blocks = revised.parts.get(&rev_id).map(|p| p.blocks.clone()).unwrap_or_default();
        let adopted = adopt_revised_blocks(doc, revised, raw_media, media_map, &blocks, adopt_budget)?;
        if let Some(part) = doc.parts.get_mut(&new_id) {
            part.blocks = adopted;
        }
    }
    Ok(NotePlan { paired: paired_notes, inserted: inserted_notes, deleted: deleted_notes })
}

/// Diffs paired footnotes/endnotes and marks inserted or deleted note parts in `doc`.
fn diff_notes(
    doc: &mut Document,
    revised: &Document,
    raw_media: &mut BTreeMap<String, Arc<Vec<u8>>>,
    media_map: &mut BTreeMap<String, String>,
    notes: &NotePlan,
    ctx: &mut DiffCtx<'_>,
    adopt_budget: &mut wordcraft_doc::AdoptBudget,
) -> Result<(), CompareError> {
    for &(orig_id, rev_id) in &notes.paired {
        let orig_blocks = doc.parts.get(&orig_id).map(|p| p.blocks.clone()).unwrap_or_default();
        let rev_blocks_raw = revised.parts.get(&rev_id).map(|p| p.blocks.clone()).unwrap_or_default();
        let rev_blocks = adopt_revised_blocks(doc, revised, raw_media, media_map, &rev_blocks_raw, adopt_budget)?;
        let note_out = diff_blocks(doc, &orig_blocks, &rev_blocks, ctx, 0);
        if let Some(part) = doc.parts.get_mut(&orig_id) {
            part.blocks = note_out;
        }
    }
    for &new_id in &notes.inserted {
        if let Some(part) = doc.parts.get_mut(&new_id) {
            part.blocks = part.blocks.iter().map(|b| Arc::new(mark_block(b, &|c| c.ins = Some(ctx.ins), &|_| {}))).collect();
        }
    }
    for &orig_id in &notes.deleted {
        if let Some(part) = doc.parts.get_mut(&orig_id) {
            part.blocks = part.blocks.iter().map(|b| Arc::new(mark_block(b, &|c| c.del = Some(ctx.del), &|_| {}))).collect();
        }
    }
    Ok(())
}

/// Clears tracked revision metadata from a single paragraph so foreign revision indices from
/// `revised` never leak into the comparison result document.
fn strip_para_revisions(p: &mut Paragraph) {
    let mut changed = false;
    for r in &mut p.runs {
        if r.props.ins.take().is_some() {
            changed = true;
        }
        if r.props.del.take().is_some() {
            changed = true;
        }
        if r.props.fmt_change.take().is_some() {
            changed = true;
        }
    }
    changed |= p.mark.ins.take().is_some();
    changed |= p.mark.del.take().is_some();
    changed |= p.mark.fmt_change.take().is_some();
    changed |= p.props.fmt_change.take().is_some();
    changed |= p.props.num_change.take().is_some();
    if let Some(sect) = p.section.as_deref_mut() {
        changed |= sect.fmt_change.take().is_some();
    }
    if changed {
        p.normalize();
        p.touch();
    }
}

/// Clears tracked revision metadata from a block tree so foreign revision indices from `revised`
/// never leak into the comparison result document.
fn strip_block_revisions(b: &mut Block) {
    let mut stack = vec![b];
    while let Some(block) = stack.pop() {
        match block {
            Block::Para(p) => strip_para_revisions(p),
            Block::Table(t) => {
                t.props.fmt_change = None;
                for row in &mut t.rows {
                    row.props.fmt_change = None;
                    if let Some(ex) = row.props.exceptions.as_deref_mut() {
                        ex.fmt_change = None;
                    }
                    for cell in &mut row.cells {
                        cell.props.fmt_change = None;
                        cell.props.merge_change = None;
                        stack.extend(cell.blocks.iter_mut().map(Arc::make_mut));
                    }
                }
            }
        }
    }
}

/// Pushes every text box story ID referenced inside `blocks` (walking nested tables).
fn collect_text_box_ids(blocks: &[Arc<Block>], todo: &mut Vec<u32>) {
    let mut stack: Vec<&Block> = blocks.iter().map(|b| &**b).collect();
    while let Some(b) = stack.pop() {
        match b {
            Block::Para(p) => {
                for o in &p.objects {
                    todo.extend(o.text_boxes());
                }
            }
            Block::Table(t) => {
                for row in &t.rows {
                    for cell in &row.cells {
                        stack.extend(cell.blocks.iter().map(|cb| &**cb));
                    }
                }
            }
        }
    }
}

/// Collects the `TextBox` parts in `revised` reachable from `blocks` (including nested text boxes),
/// stripping pre-existing source revision metadata from their blocks.
fn reachable_text_boxes(revised: &Document, blocks: &[Arc<Block>]) -> std::collections::BTreeMap<u32, wordcraft_doc::Part> {
    let mut out = std::collections::BTreeMap::new();
    let mut todo = Vec::new();
    collect_text_box_ids(blocks, &mut todo);
    while let Some(id) = todo.pop() {
        if out.contains_key(&id) {
            continue;
        }
        let Some(part) = revised.parts.get(&id).filter(|p| p.kind == wordcraft_doc::PartKind::TextBox) else {
            continue;
        };
        collect_text_box_ids(&part.blocks, &mut todo);
        let mut clean = part.clone();
        for b in &mut clean.blocks {
            strip_block_revisions(Arc::make_mut(b));
        }
        out.insert(id, clean);
    }
    out
}

/// Adopts revised blocks into `doc`, stripping source revision metadata and copying any reachable
/// text-box stories and referenced media from `revised` / `raw_media`. Fails closed if adoption
/// encounters a cyclic story graph or exhausts `adopt_budget`.
fn adopt_revised_blocks(
    doc: &mut Document,
    revised: &Document,
    raw_media: &mut BTreeMap<String, Arc<Vec<u8>>>,
    media_map: &mut BTreeMap<String, String>,
    blocks: &[Arc<Block>],
    adopt_budget: &mut wordcraft_doc::AdoptBudget,
) -> Result<Vec<Arc<Block>>, CompareError> {
    let mut frag_blocks: Vec<Block> = blocks.iter().map(|b| (**b).clone()).collect();
    for b in &mut frag_blocks {
        strip_block_revisions(b);
        remap_block_media(b, &mut |k| adopt_media_key(doc, raw_media, media_map, k));
    }
    let mut parts = reachable_text_boxes(revised, blocks);
    for part in parts.values_mut() {
        for b in &mut part.blocks {
            remap_block_media(Arc::make_mut(b), &mut |k| adopt_media_key(doc, raw_media, media_map, k));
        }
    }
    if parts.is_empty() {
        return Ok(frag_blocks.into_iter().map(Arc::new).collect());
    }
    let frag = wordcraft_doc::edit::Fragment::new(frag_blocks, parts, BTreeMap::new());
    Ok(doc.adopt_fragment_with_budget(&frag, adopt_budget).map_err(|e| CompareError::from_adopt("revised", e))?.into_iter().map(Arc::new).collect())
}

/// Read-only view of the current block-diff inputs for lookahead checks.
struct BlockDiffView<'a> {
    old: &'a [Arc<Block>],
    new: &'a [Arc<Block>],
    ops: &'a [Op],
}

/// Whether the immediate original follower is a paragraph whose mark survives Reject All.
fn follower_survives_reject(block: Option<&Arc<Block>>) -> bool {
    block.and_then(|b| b.as_para()).is_some_and(|p| p.mark.ins.is_none())
}

/// Whether emitting a deleted original paragraph followed by an inserted revised paragraph at a
/// matched body position will resolve cleanly on both Accept All and Reject All.
///
/// On Accept All, `p_del` is immediately followed by `p_ins` (a surviving `Block::Para`), so
/// `resolve_para` always removes `p_del` (and its section break if any). On Reject All (processed
/// in reverse order), `p_ins` is removed cleanly iff a surviving `Block::Para` from `old` follows
/// it with no intervening `Block::Table` (which `resolve_all` cannot remove).
fn can_split_section_break(
    ctx: &DiffCtx<'_>,
    depth: usize,
    view: BlockDiffView<'_>,
    next_old: usize,
    run_ins_tail: std::ops::Range<usize>,
    (next_new_after_run, next_k): (usize, usize),
) -> bool {
    if !ctx.in_body || ctx.textbox_depth > 0 || depth > 0 {
        return false;
    }
    if !follower_survives_reject(view.old.get(next_old)) {
        return false;
    }
    // Check any pure-insertion blocks remaining in the current edit run before `ops[next_k..]`.
    for idx in run_ins_tail {
        if matches!(view.new.get(idx).map(|b| &**b), Some(Block::Table(_))) {
            return false;
        }
    }
    // Scan subsequent ops until `old[next_old]` is reached; any pure-insertion run before it must
    // not emit a `Block::Table`.
    let mut k = next_k;
    let mut j = next_new_after_run;
    while k < view.ops.len() {
        match view.ops.get(k) {
            Some(Op::Same) => return true,
            Some(_) => {
                let run = view.ops.get(k..).unwrap_or_default().iter().take_while(|o| **o != Op::Same).count();
                let dels = view.ops.get(k..k + run).unwrap_or_default().iter().filter(|o| **o == Op::Del).count();
                if dels > 0 {
                    // This run emits `old[next_old]` before any paired `new` block.
                    return true;
                }
                let inss = run;
                for idx in j..j.saturating_add(inss) {
                    if matches!(view.new.get(idx).map(|b| &**b), Some(Block::Table(_))) {
                        return false;
                    }
                }
                j = j.saturating_add(inss);
                k = k.saturating_add(run.max(1));
            }
            None => break,
        }
    }
    false
}

/// Keep pending original insertions and track hyperlink changes on byte-identical text, which
/// the two paragraphs can split into different runs.
fn merge_matched_textbox_runs(doc: &mut Document, ctx: &DiffCtx<'_>, old: &Paragraph, new: &mut Paragraph) -> bool {
    let mut runs = Vec::new();
    let mut link_changed = false;
    let mut old_runs = old.run_ranges().peekable();
    for (new_range, new_props) in new.run_ranges() {
        while let Some((old_range, old_props)) = old_runs.peek() {
            let from = old_range.start.max(new_range.start);
            let to = old_range.end.min(new_range.end);
            if from < to {
                let mut props = new_props.clone();
                props.ins = old_props.ins;
                if old_props.link == props.link {
                    runs.push(wordcraft_doc::Run { len: to - from, props });
                } else {
                    for piece in new.text[from..to].split_inclusive(OBJ) {
                        let text = piece.strip_suffix(OBJ).unwrap_or(piece);
                        if !text.is_empty() {
                            let mut text_props = props.clone();
                            link_changed |= track_textbox_link(doc, ctx, old_props, &mut text_props);
                            runs.push(wordcraft_doc::Run { len: text.len(), props: text_props });
                        }
                        if text.len() != piece.len() {
                            let mut object_props = props.clone();
                            object_props.link.clone_from(&old_props.link);
                            runs.push(wordcraft_doc::Run { len: OBJ.len_utf8(), props: object_props });
                        }
                    }
                }
            }
            if old_range.end > new_range.end {
                break;
            }
            old_runs.next();
        }
    }
    new.runs = runs;
    new.normalize();
    new.touch();
    link_changed
}

/// Builds one side (`del` original or `ins` revised) of a reversibly split one-sided section-break
/// paragraph replacement. Strips foreign revision metadata (and foreign header/footer part IDs on
/// the revised side) before marking all runs and the paragraph mark.
fn mark_para_for_section_split(p: &Paragraph, is_ins: bool, rev: u32) -> Paragraph {
    let mut out = p.clone();
    strip_para_revisions(&mut out);
    if is_ins && let Some(sec) = out.section.as_deref_mut() {
        sec.headers = Default::default();
        sec.footers = Default::default();
    }
    let len = out.len();
    if is_ins {
        let _ = out.format(0, len, &|c| c.ins = Some(rev));
        out.mark.ins = Some(rev);
    } else {
        let _ = out.format(0, len, &|c| c.del = Some(rev));
        out.mark.del = Some(rev);
    }
    out.touch();
    out
}

/// Reconciles section properties on a matched paragraph pair `(a, b)` for both host paths
/// (`word_diff` and the equal-paragraph path).
///
/// - `plain_revised`: keeps original section break (with revision metadata cleared).
/// - Both sides carry a section break: keeps original header/footer part IDs, adopts revised
///   section formatting, and records `w:sectPrChange` when `ctx.opts.formatting` is enabled.
/// - One-sided section break that could not be reversibly split (e.g. final paragraph or
///   immediately before a table): preserves original section presence and records a `"sections"`
///   fallback in `notHonoured` instead of committing an irreversible structural edit.
///
/// Returns `(section, section_fmt_changed)`.
fn merge_matched_section(
    doc: &mut Document,
    a: &Paragraph,
    b: &Paragraph,
    ctx: &mut DiffCtx<'_>,
) -> (Option<Box<wordcraft_doc::section::SectionProps>>, bool) {
    match (a.section.as_deref(), b.section.as_deref()) {
        (Some(sa), _) if ctx.plain_revised => (Some(Box::new(wordcraft_doc::section::SectionProps { fmt_change: None, ..sa.clone() })), false),
        (Some(sa), Some(sb)) => {
            let mut sec = wordcraft_doc::section::SectionProps { fmt_change: None, headers: sa.headers, footers: sa.footers, ..sb.clone() };
            sec.fmt_change = fmt_prop_change(doc, ctx, strip_section_props(sa), &strip_section_props(&sec));
            let changed = sec.fmt_change.is_some();
            (Some(Box::new(sec)), changed)
        }
        (Some(sa), None) => {
            *ctx.section_fallbacks = ctx.section_fallbacks.saturating_add(1);
            (Some(Box::new(wordcraft_doc::section::SectionProps { fmt_change: None, ..sa.clone() })), false)
        }
        (None, Some(_)) => {
            *ctx.section_fallbacks = ctx.section_fallbacks.saturating_add(1);
            (None, false)
        }
        (None, None) => (None, false),
    }
}

/// Whether every tracked paragraph mark (`mark.ins` / `mark.del`) in `blocks` can resolve cleanly
/// on both Accept All and Reject All without leaving a stray empty paragraph behind.
///
/// `resolve_para` removes or joins a paragraph on Accept (`mark.del`) or Reject (`mark.ins`) only
/// when another paragraph follows it in the same container (before any table or the end of the
/// story/cell). Walking backwards in `resolve_all`, a paragraph with `mark.del` resolves only if a
/// later paragraph in the same contiguous paragraph run survives Accept (`mark.del.is_none()`), and
/// a paragraph with `mark.ins` resolves only if a later paragraph in the same contiguous paragraph
/// run survives Reject (`mark.ins.is_none()`).
fn textbox_para_marks_reversible(blocks: &[Arc<Block>]) -> bool {
    let mut accept_tail_survives = false;
    let mut reject_tail_survives = false;
    for block in blocks.iter().rev() {
        match &**block {
            Block::Table(_) => {
                accept_tail_survives = false;
                reject_tail_survives = false;
            }
            Block::Para(p) => {
                if p.mark.del.is_some() && (!accept_tail_survives || p.section.is_some()) {
                    return false;
                }
                if p.mark.ins.is_some() && (!reject_tail_survives || p.section.is_some()) {
                    return false;
                }
                if p.mark.del.is_none() {
                    accept_tail_survives = true;
                }
                if p.mark.ins.is_none() {
                    reject_tail_survives = true;
                }
            }
        }
    }
    true
}

/// Reconciles a matched `(pa, pb)` paragraph pair in [`diff_blocks`], checking object/position
/// equality via [`NormalizedPara`] (`ParaKey` mode), recording formatting changes (or falling back
/// to reversible in-place `Del + Ins` run slices on [`FormatConflict`]), and merging section breaks.
fn diff_matched_para(doc: &mut Document, pa: &Paragraph, pb: &Paragraph, ctx: &mut DiffCtx<'_>) -> Paragraph {
    let (same_obj, norm_pair) = if pa.text == pb.text && pa.objects.is_empty() && pb.objects.is_empty() {
        (true, None)
    } else {
        let np_a = NormalizedPara::build(pa, ctx.opts.case, ctx.opts.white_space, NormMode::ParaKey);
        let np_b = NormalizedPara::build(pb, ctx.opts.case, ctx.opts.white_space, NormMode::ParaKey);
        let ok = same_objects(&doc.parts, ctx.opts, ctx.opts.formatting && !ctx.plain_revised, pa, &np_a, pb, &np_b);
        (ok, Some((np_a, np_b)))
    };
    if !same_obj {
        ctx.changes = ctx.changes.saturating_add(1);
        return word_diff(doc, pa, pb, ctx);
    }
    let keep_textbox_runs = ctx.textbox_depth > 0
        && (pa.runs.iter().any(|r| r.props.ins.is_some() || r.props.link.is_some()) || pb.runs.iter().any(|r| r.props.link.is_some()));
    if keep_textbox_runs && pa.text != pb.text {
        return word_diff(doc, pa, pb, ctx);
    }
    let mut p = pb.clone();
    if !ctx.plain_revised {
        strip_para_revisions(&mut p);
    }
    let mut fmt_changed = false;
    if ctx.opts.formatting {
        if pa.text == p.text {
            fmt_changed = crate::cmd::fmt_revisions::compare_formatting(pa, &mut p, &mut doc.revisions, ctx.author, ctx.date);
        } else if let Some((np_a, np_b)) = &norm_pair {
            match compare_normalized_formatting(pa, np_a, &mut p, np_b, &mut doc.revisions, ctx.author, ctx.date) {
                Ok(changed) => fmt_changed = changed,
                Err(FormatConflict) => {
                    ctx.changes = ctx.changes.saturating_add(1);
                    return para_format_conflict_fallback(doc, pa, pb, ctx);
                }
            }
        }
    }
    let (section, sec_changed) = merge_matched_section(doc, pa, pb, ctx);
    p.section = section;
    let link_changed = keep_textbox_runs && merge_matched_textbox_runs(doc, ctx, pa, &mut p);
    if fmt_changed || sec_changed || link_changed {
        ctx.changes = ctx.changes.saturating_add(1);
    }
    p
}

/// Compare two block slices (`old` vs `new`) at table nesting `depth`, emitting tracked changes.
fn diff_blocks(doc: &mut Document, old: &[Arc<Block>], new: &[Arc<Block>], ctx: &mut DiffCtx<'_>, depth: usize) -> Vec<Arc<Block>> {
    if ctx.tx_aborted {
        return Vec::new();
    }
    let key = |b: &Arc<Block>| match &**b {
        Block::Para(p) => ctx.opts.key(&p.plain_text()),
        // Tables match as a whole, by their text.
        Block::Table(_) => format!("\u{0}table\u{0}{}", ctx.opts.key(&block_text(b, depth))),
    };
    let (ops, budget_declined) = lcs_ops_checked(&old.iter().map(key).collect::<Vec<_>>(), &new.iter().map(key).collect::<Vec<_>>(), ctx.budget);
    if ctx.textbox_depth > 0 && budget_declined {
        ctx.tx_aborted = true;
        return Vec::new();
    }
    let mut out: Vec<Arc<Block>> = Vec::new();
    let (mut i, mut j, mut k) = (0usize, 0usize, 0usize);
    while k < ops.len() {
        if ctx.tx_aborted {
            return out;
        }
        match ops.get(k) {
            Some(Op::Same) => {
                let (a, b) = (old.get(i), new.get(j));
                // The revised block, with its formatting, section, and object changes tracked.
                if let (Some(Block::Para(pa)), Some(Block::Para(pb))) = (a.map(|x| &**x), b.map(|x| &**x)) {
                    if !ctx.plain_revised
                        && pa.section.is_some() != pb.section.is_some()
                        && can_split_section_break(ctx, depth, BlockDiffView { old, new, ops: &ops }, i + 1, 0..0, (j + 1, k + 1))
                    {
                        out.push(para_block(mark_para_for_section_split(pa, false, ctx.del)));
                        out.push(para_block(mark_para_for_section_split(pb, true, ctx.ins)));
                        ctx.changes = ctx.changes.saturating_add(1);
                    } else {
                        out.push(para_block(diff_matched_para(doc, pa, pb, ctx)));
                    }
                } else if let (Some(Block::Table(ta)), Some(Block::Table(tb))) = (a.map(|x| &**x), b.map(|x| &**x)) {
                    diff_matched_table(doc, (a, ta), (b, tb), ctx, depth, &mut out);
                } else if let Some(x) = b.or(a) {
                    out.push(x.clone());
                }
                i += 1;
                j += 1;
                k += 1;
            }
            Some(_) => {
                // A run of deletions and insertions: changed paragraphs pair up and are diffed
                // word by word (or by character); the rest are deleted or inserted whole.
                let run = ops.get(k..).unwrap_or_default().iter().take_while(|o| **o != Op::Same).count();
                let dels = ops.get(k..k + run).unwrap_or_default().iter().filter(|o| **o == Op::Del).count();
                let inss = run - dels;
                for x in 0..dels.max(inss) {
                    if ctx.tx_aborted {
                        return out;
                    }
                    let (a, b) = (if x < dels { old.get(i + x) } else { None }, if x < inss { new.get(j + x) } else { None });
                    match (a.map(|x| &**x), b.map(|x| &**x)) {
                        (Some(Block::Para(pa)), Some(Block::Para(pb))) => {
                            let can_split = !ctx.plain_revised && pa.section.is_some() != pb.section.is_some() && {
                                let next_old = i + x + 1;
                                if x + 1 < dels {
                                    ctx.in_body && ctx.textbox_depth == 0 && depth == 0 && follower_survives_reject(old.get(next_old))
                                } else {
                                    let tail = (j + x + 1).min(j + inss)..(j + inss);
                                    can_split_section_break(ctx, depth, BlockDiffView { old, new, ops: &ops }, next_old, tail, (j + inss, k + run))
                                }
                            };
                            if can_split {
                                out.push(para_block(mark_para_for_section_split(pa, false, ctx.del)));
                                out.push(para_block(mark_para_for_section_split(pb, true, ctx.ins)));
                            } else {
                                out.push(para_block(word_diff(doc, pa, pb, ctx)));
                            }
                        }
                        // Inside a VML textbox transaction, `mark_block` cannot remove a table
                        // shell on Accept/Reject. Diff compatible tables in place cell by cell;
                        // abort the root transaction on any incompatible or unmatched table so the
                        // root shape replaces atomically with exact endpoints.
                        (Some(Block::Table(ta)), Some(Block::Table(tb))) if ctx.textbox_depth > 0 => {
                            if depth < wordcraft_doc::table::MAX_TABLE_DEPTH && same_table_cells(ta, tb, ctx) {
                                let before_changes = ctx.changes;
                                let diffed = diff_table(doc, ta, tb, ctx, depth);
                                if ctx.tx_aborted {
                                    return out;
                                }
                                out.push(Arc::new(Block::Table(diffed)));
                                if ctx.changes == before_changes {
                                    ctx.changes = ctx.changes.saturating_add(1);
                                }
                                continue;
                            } else {
                                ctx.tx_aborted = true;
                                return out;
                            }
                        }
                        (Some(Block::Table(_)), _) | (_, Some(Block::Table(_))) if ctx.textbox_depth > 0 => {
                            ctx.tx_aborted = true;
                            return out;
                        }
                        _ => {
                            if let Some(x) = a {
                                out.push(Arc::new(mark_block(
                                    x,
                                    &|c| {
                                        // An existing deletion is another author's: keep their revision
                                        // stamp instead of re-attributing the paragraph to this compare.
                                        c.del.get_or_insert(ctx.del);
                                    },
                                    &|_| {},
                                )));
                            }
                            if let Some(x) = b {
                                out.push(Arc::new(mark_block(x, &|c| c.ins = Some(ctx.ins), &|c| c.del = None)));
                            }
                        }
                    }
                    ctx.changes = ctx.changes.saturating_add(1);
                }
                i += dels;
                j += inss;
                k += run.max(1);
            }
            None => break,
        }
    }
    if ctx.textbox_depth > 0 && !ctx.tx_aborted && !textbox_para_marks_reversible(&out) {
        ctx.tx_aborted = true;
    }
    out
}

/// Collects the IDs of footnote or endnote parts in reading order: first walking all inline note
/// references across the body and nested text boxes, then appending any unreferenced note parts.
fn document_note_ids(doc: &Document, kind: wordcraft_doc::PartKind) -> Vec<u32> {
    let note_kind = match kind {
        wordcraft_doc::PartKind::Footnote => wordcraft_doc::para::NoteKind::Footnote,
        wordcraft_doc::PartKind::Endnote => wordcraft_doc::para::NoteKind::Endnote,
        _ => return Vec::new(),
    };
    let mut ids = Vec::new();
    let mut seen = std::collections::HashSet::new();
    doc.objects_in_reading_order(&mut |o| {
        if let InlineObject::NoteRef { kind: k, id, .. } = o
            && *k == note_kind
            && doc.parts.get(id).is_some_and(|p| p.kind == kind)
            && seen.insert(*id)
        {
            ids.push(*id);
        }
    });
    for (&id, part) in &doc.parts {
        if part.kind == kind && seen.insert(id) {
            ids.push(id);
        }
    }
    ids
}

/// Minimum similarity score (on 0..=1000 scale) to allow pairing between two notes.
const NOTE_SIMILARITY_THRESHOLD: u32 = 400;

/// Maximum number of tokens inspected per note when computing similarity.
const MAX_SIMILARITY_TOKENS: usize = 200;

/// Maximum comparison budget allocated specifically for aligning footnote and endnote sequences.
const MAX_NOTE_ALIGN_BUDGET: u64 = 200_000;

/// Maximum number of notes in a single run allowed for dynamic programming matrix allocation.
pub(super) const MAX_NOTE_ALIGN_RUN: usize = 200;

/// Maximum number of DP matrix cells allowed for note run alignment.
const MAX_NOTE_ALIGN_CELLS: usize = 40_000;

/// Maximum look-ahead, in tokens, for the greedy fallback match.
const GREEDY_WINDOW: usize = 16;

/// Maximum characters of normalized inline context captured on each side of a note reference.
const MAX_REF_CONTEXT_CHARS: usize = 128;

/// Location and inline surrounding context of a note reference in the document body.
struct RefContext {
    /// Top-level body block index containing the note reference (or its anchor).
    block_idx: usize,
    /// Normalized plain text of the paragraph containing the note reference.
    para: String,
    /// Normalized plain text immediately preceding the note reference.
    before: String,
    /// Normalized plain text immediately following the note reference.
    after: String,
}

/// Metadata and content summary for aligning footnote and endnote parts.
struct NoteInfo {
    /// Note ID.
    id: u32,
    /// Normalized plain text key of the note content.
    key: String,
    /// Tokens for similarity comparison.
    tokens: Vec<String>,
    /// Location and inline context of the note reference.
    ref_pos: Option<RefContext>,
}

/// Returns the trailing slice of `s` containing at most `max_chars` Unicode scalar values.
fn suffix_chars(s: &str, max_chars: usize) -> &str {
    if max_chars == 0 {
        return "";
    }
    match s.char_indices().rev().nth(max_chars - 1) {
        Some((idx, _)) => s.get(idx..).unwrap_or(s),
        None => s,
    }
}

/// Returns the leading slice of `s` containing at most `max_chars` Unicode scalar values.
fn prefix_chars(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => s.get(..idx).unwrap_or(s),
        None => s,
    }
}

/// Computes a map from note ID to its reference location and inline surrounding context.
fn note_reference_map(doc: &Document, kind: wordcraft_doc::PartKind, opts: &CompareOptions) -> std::collections::HashMap<u32, RefContext> {
    let note_kind = match kind {
        wordcraft_doc::PartKind::Footnote => wordcraft_doc::para::NoteKind::Footnote,
        wordcraft_doc::PartKind::Endnote => wordcraft_doc::para::NoteKind::Endnote,
        _ => return std::collections::HashMap::new(),
    };
    let mut map = std::collections::HashMap::new();
    doc.objects_in_reading_order_by_block(&mut |block_idx, para, obj_idx| {
        if let Some(InlineObject::NoteRef { kind: k, id, .. }) = para.objects.get(obj_idx)
            && *k == note_kind
            && !map.contains_key(id)
        {
            let mut plain = String::with_capacity(para.text.len());
            let mut k_obj = 0usize;
            let mut ref_offsets: Vec<(u32, usize)> = Vec::new();
            for c in para.text.chars() {
                if c == OBJ {
                    if let Some(o) = para.objects.get(k_obj) {
                        if let InlineObject::NoteRef { kind: nk, id: nid, .. } = o
                            && *nk == note_kind
                        {
                            ref_offsets.push((*nid, plain.len()));
                        }
                        plain.push_str(o.plain_text());
                    }
                    k_obj = k_obj.saturating_add(1);
                } else {
                    plain.push(c);
                }
            }
            let para_key = opts.key(&plain);
            for (nid, off) in ref_offsets {
                let raw_before = plain.get(..off).unwrap_or_default();
                let raw_after = plain.get(off..).unwrap_or_default();
                let before = opts.key(suffix_chars(raw_before, MAX_REF_CONTEXT_CHARS));
                let after = opts.key(prefix_chars(raw_after, MAX_REF_CONTEXT_CHARS));
                map.entry(nid).or_insert_with(|| RefContext { block_idx, para: para_key.clone(), before, after });
            }
        }
        true
    });
    map
}

/// Extracts [`NoteInfo`] for a list of note IDs in reading order.
fn collect_note_info(doc: &Document, ids: &[u32], kind: wordcraft_doc::PartKind, opts: &CompareOptions) -> Vec<NoteInfo> {
    let mut ref_map = note_reference_map(doc, kind, opts);
    ids.iter()
        .map(|&id| {
            let text = doc.parts.get(&id).map(part_text).unwrap_or_default();
            let key = opts.key(&text);
            let tokens: Vec<String> = if opts.characters {
                key.chars().filter(|c| !c.is_whitespace()).take(MAX_SIMILARITY_TOKENS).map(|c| c.to_string()).collect()
            } else {
                key.split_whitespace().take(MAX_SIMILARITY_TOKENS).map(str::to_string).collect()
            };
            let ref_pos = ref_map.remove(&id);
            NoteInfo { id, key, tokens, ref_pos }
        })
        .collect()
}

/// Computes the length of the longest common subsequence between two slices,
/// charging dynamic programming cells to `budget` and using a bounded greedy fallback
/// when the comparison cell budget is exhausted.
pub(super) fn lcs_len<T: PartialEq>(a: &[T], b: &[T], budget: &mut u64) -> usize {
    if a.is_empty() || b.is_empty() {
        return 0;
    }
    let pre = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let a_mid = a.get(pre..).unwrap_or_default();
    let b_mid = b.get(pre..).unwrap_or_default();
    let suf = a_mid.iter().rev().zip(b_mid.iter().rev()).take_while(|(x, y)| x == y).count();
    let a_core = a_mid.get(..a_mid.len().saturating_sub(suf)).unwrap_or_default();
    let b_core = b_mid.get(..b_mid.len().saturating_sub(suf)).unwrap_or_default();
    let n = a_core.len();
    let m = b_core.len();
    if n == 0 || m == 0 {
        return pre.saturating_add(suf);
    }
    let cells = (n as u64).saturating_mul(m as u64);
    if cells > *budget {
        // Budget exhausted: use bounded forward and backward greedy subsequence matching
        // (look-ahead of GREEDY_WINDOW tokens) to find a genuine in-order common subsequence
        // in O(GREEDY_WINDOW * n) time without allocating DP tables.
        let mut fwd = 0usize;
        let mut b_idx = 0usize;
        for x in a_core {
            if let Some(pos) = b_core.get(b_idx..).and_then(|s| s.iter().take(GREEDY_WINDOW).position(|y| x == y)) {
                fwd = fwd.saturating_add(1);
                b_idx = b_idx.saturating_add(pos).saturating_add(1);
                if b_idx >= b_core.len() {
                    break;
                }
            }
        }
        let mut bwd = 0usize;
        let mut b_rev_idx = 0usize;
        for x in a_core.iter().rev() {
            if let Some(pos) = b_core
                .get(..b_core.len().saturating_sub(b_rev_idx))
                .and_then(|s| s.iter().rev().take(GREEDY_WINDOW).position(|y| x == y).map(|off| s.len().saturating_sub(1).saturating_sub(off)))
            {
                bwd = bwd.saturating_add(1);
                b_rev_idx = b_core.len().saturating_sub(pos);
                if b_rev_idx >= b_core.len() {
                    break;
                }
            }
        }
        pre.saturating_add(suf).saturating_add(fwd.max(bwd))
    } else {
        *budget = budget.saturating_sub(cells);
        let mut prev = vec![0u32; m.saturating_add(1)];
        let mut curr = vec![0u32; m.saturating_add(1)];
        for x in a_core {
            for (j, y) in b_core.iter().enumerate() {
                let diag = prev.get(j).copied().unwrap_or(0).saturating_add(1);
                let up = prev.get(j.saturating_add(1)).copied().unwrap_or(0);
                let left = curr.get(j).copied().unwrap_or(0);
                if let Some(c) = curr.get_mut(j.saturating_add(1)) {
                    *c = if x == y { diag } else { up.max(left) };
                }
            }
            std::mem::swap(&mut prev, &mut curr);
        }
        pre.saturating_add(suf).saturating_add(prev.get(m).copied().unwrap_or(0) as usize)
    }
}

/// Scores similarity between an original note and a revised note on a 0..=1000 scale.
///
/// Combines text similarity of the note content with reference location in the body:
/// - Exact text match: 1000.
/// - Text LCS similarity: 0..=1000 (falls back to bounded greedy subsequence when budget is exhausted).
/// - Reference paragraph match bonus: if the body paragraph containing the note reference
///   matches between original and revised, gives a substantial bonus or pairs directly.
fn note_score(a: &NoteInfo, b: &NoteInfo, budget: &mut u64) -> u32 {
    if !a.key.is_empty() && a.key == b.key {
        return 1000;
    }
    let same_ref_para = match (&a.ref_pos, &b.ref_pos) {
        (Some(ra), Some(rb)) if !ra.para.is_empty() => ra.para == rb.para,
        _ => false,
    };
    let same_ref_idx = match (&a.ref_pos, &b.ref_pos) {
        (Some(ra), Some(rb)) => ra.block_idx == rb.block_idx,
        _ => false,
    };

    let total_tokens = a.tokens.len().saturating_add(b.tokens.len());
    let min_tokens = a.tokens.len().min(b.tokens.len());
    let text_sim = if total_tokens == 0 {
        1000
    } else {
        let max_possible = (2000u64 * min_tokens as u64) / total_tokens as u64;
        if max_possible < NOTE_SIMILARITY_THRESHOLD as u64 && !same_ref_para && !same_ref_idx {
            0
        } else {
            let lcs = lcs_len(&a.tokens, &b.tokens, budget);
            ((2000u64 * lcs as u64) / total_tokens as u64) as u32
        }
    };

    let ctx_bonus = (ref_context_score(a.ref_pos.as_ref(), b.ref_pos.as_ref()).min(99)) as u32;
    if same_ref_para {
        text_sim.max(500).saturating_add(200).saturating_add(ctx_bonus).min(999)
    } else if same_ref_idx && text_sim >= 300 {
        text_sim.saturating_add(100).saturating_add(ctx_bonus).min(999)
    } else {
        text_sim
    }
}

/// Returns the longest subsequence of `anchors` (sorted by `old_idx`) with strictly increasing `new_idx`.
fn lis_anchors(anchors: &[(usize, usize)]) -> Vec<(usize, usize)> {
    if anchors.is_empty() {
        return Vec::new();
    }
    let mut tails: Vec<usize> = Vec::new();
    let mut prev = vec![usize::MAX; anchors.len()];
    for (i, &(_, new_idx)) in anchors.iter().enumerate() {
        let pos = tails.partition_point(|&ti| anchors.get(ti).is_some_and(|a| a.1 < new_idx));
        if let Some(prev_idx) = pos.checked_sub(1).and_then(|p| tails.get(p)).copied()
            && let Some(slot) = prev.get_mut(i)
        {
            *slot = prev_idx;
        }
        if pos == tails.len() {
            tails.push(i);
        } else if let Some(slot) = tails.get_mut(pos) {
            *slot = i;
        }
    }
    let mut out = Vec::with_capacity(tails.len());
    let mut cur = tails.last().copied();
    while let Some(i) = cur {
        if let Some(&pair) = anchors.get(i) {
            out.push(pair);
        }
        cur = prev.get(i).copied().filter(|&p| p != usize::MAX);
    }
    out.reverse();
    out
}

/// Pairs notes inside a run too large for the similarity matrix, using identity anchors only.
///
/// A note is paired when its text is identical, or when its reference paragraph uniquely matches
/// one unpaired note on each side (or matches `(block_idx, para)` when paragraph text repeats).
/// Notes without an order-preserving anchor stay whole deletions or insertions: pairing them by
/// position would attach individual accept/reject revisions to a different original note.
fn align_note_run_by_anchors(old_notes: &[&NoteInfo], new_notes: &[&NoteInfo]) -> (Vec<(u32, u32)>, Vec<u32>, Vec<u32>) {
    let mut exact_anchors: Vec<(usize, usize)> = Vec::new();
    let mut exact_old = vec![false; old_notes.len()];
    let mut exact_new = vec![false; new_notes.len()];

    // Same text, in document order: each revised note answers at most one original note.
    let mut by_key: std::collections::HashMap<&str, std::collections::VecDeque<usize>> = std::collections::HashMap::new();
    for (idx, note) in new_notes.iter().enumerate() {
        if !note.key.is_empty() {
            by_key.entry(note.key.as_str()).or_default().push_back(idx);
        }
    }
    let mut next_new = 0usize;
    for (old_idx, note) in old_notes.iter().enumerate() {
        let Some(queue) = by_key.get_mut(note.key.as_str()) else { continue };
        while queue.front().is_some_and(|&idx| idx < next_new) {
            queue.pop_front();
        }
        if let Some(new_idx) = queue.pop_front() {
            exact_anchors.push((old_idx, new_idx));
            if let Some(flag) = exact_old.get_mut(old_idx) {
                *flag = true;
            }
            if let Some(flag) = exact_new.get_mut(new_idx) {
                *flag = true;
            }
            next_new = new_idx.saturating_add(1);
        }
    }

    // Same reference paragraph: a unique paragraph among unpaired notes anchors even if an earlier
    // paragraph edit shifted `block_idx`; repeated paragraphs keep the `(block_idx, para)` check.
    let mut old_by_para: std::collections::HashMap<&str, Vec<usize>> = std::collections::HashMap::new();
    for (idx, note) in old_notes.iter().enumerate() {
        if let Some(ctx) = &note.ref_pos
            && !ctx.para.is_empty()
            && !exact_old.get(idx).copied().unwrap_or(true)
        {
            old_by_para.entry(ctx.para.as_str()).or_default().push(idx);
        }
    }
    let mut new_by_para: std::collections::HashMap<&str, Vec<usize>> = std::collections::HashMap::new();
    for (idx, note) in new_notes.iter().enumerate() {
        if let Some(ctx) = &note.ref_pos
            && !ctx.para.is_empty()
            && !exact_new.get(idx).copied().unwrap_or(true)
        {
            new_by_para.entry(ctx.para.as_str()).or_default().push(idx);
        }
    }
    let mut ref_anchors: Vec<(usize, usize)> = Vec::new();
    for (para, olds) in old_by_para {
        let Some(news) = new_by_para.get(para) else { continue };
        if let ([old_idx], [new_idx]) = (olds.as_slice(), news.as_slice()) {
            ref_anchors.push((*old_idx, *new_idx));
            continue;
        }
        let mut old_at: std::collections::HashMap<usize, Vec<usize>> = std::collections::HashMap::new();
        for &idx in &olds {
            if let Some(ctx) = old_notes.get(idx).and_then(|n| n.ref_pos.as_ref()) {
                old_at.entry(ctx.block_idx).or_default().push(idx);
            }
        }
        let mut new_at: std::collections::HashMap<usize, Vec<usize>> = std::collections::HashMap::new();
        for &idx in news {
            if let Some(ctx) = new_notes.get(idx).and_then(|n| n.ref_pos.as_ref()) {
                new_at.entry(ctx.block_idx).or_default().push(idx);
            }
        }
        for (block_idx, old_idxs) in old_at {
            let [old_idx] = old_idxs.as_slice() else { continue };
            let Some(new_idxs) = new_at.get(&block_idx) else { continue };
            let [new_idx] = new_idxs.as_slice() else { continue };
            ref_anchors.push((*old_idx, *new_idx));
        }
    }

    // Keep reference anchors compatible with exact-text anchors, then take the longest
    // order-preserving chain so one moved paragraph cannot wipe out shifted neighbours.
    ref_anchors.retain(|&(old_idx, new_idx)| {
        let pos = exact_anchors.partition_point(|&(eo, _)| eo < old_idx);
        let left_ok = pos.checked_sub(1).and_then(|i| exact_anchors.get(i)).is_none_or(|&(_, en)| en < new_idx);
        let right_ok = exact_anchors.get(pos).is_none_or(|&(_, en)| new_idx < en);
        left_ok && right_ok
    });
    ref_anchors.sort_unstable();
    let mut anchors = exact_anchors;
    anchors.extend(lis_anchors(&ref_anchors));

    // Anchors must keep document order on both sides. A dropped anchor stays a whole
    // deletion or insertion, never a silent loss.
    anchors.sort_unstable();
    let mut paired = Vec::new();
    let mut old_paired = vec![false; old_notes.len()];
    let mut new_paired = vec![false; new_notes.len()];
    let mut last_new = 0usize;
    for (old_idx, new_idx) in anchors {
        if new_idx < last_new {
            continue;
        }
        let (Some(o), Some(r)) = (old_notes.get(old_idx), new_notes.get(new_idx)) else { continue };
        paired.push((o.id, r.id));
        if let Some(flag) = old_paired.get_mut(old_idx) {
            *flag = true;
        }
        if let Some(flag) = new_paired.get_mut(new_idx) {
            *flag = true;
        }
        last_new = new_idx.saturating_add(1);
    }

    let deleted = old_notes.iter().zip(&old_paired).filter(|(_, p)| !**p).map(|(info, _)| info.id).collect();
    let inserted = new_notes.iter().zip(&new_paired).filter(|(_, p)| !**p).map(|(info, _)| info.id).collect();
    (paired, inserted, deleted)
}

/// Aligns a run of original notes and revised notes using dynamic programming over note similarity and reference context.
fn align_note_run(old_notes: &[&NoteInfo], new_notes: &[&NoteInfo], budget: &mut u64) -> (Vec<(u32, u32)>, Vec<u32>, Vec<u32>) {
    let n = old_notes.len();
    let m = new_notes.len();
    if n == 0 {
        return (Vec::new(), new_notes.iter().map(|info| info.id).collect(), Vec::new());
    }
    if m == 0 {
        return (Vec::new(), Vec::new(), old_notes.iter().map(|info| info.id).collect());
    }
    if n > MAX_NOTE_ALIGN_RUN || m > MAX_NOTE_ALIGN_RUN || n.saturating_mul(m) > MAX_NOTE_ALIGN_CELLS {
        return align_note_run_by_anchors(old_notes, new_notes);
    }

    let mut scores = vec![vec![0u32; m]; n];
    for (row, a) in scores.iter_mut().zip(old_notes.iter()) {
        for (cell, b) in row.iter_mut().zip(new_notes.iter()) {
            *cell = note_score(a, b, budget);
        }
    }

    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for u in 0..n {
        for v in 0..m {
            let skip_old = dp.get(u).and_then(|r| r.get(v + 1)).copied().unwrap_or(0);
            let skip_new = dp.get(u + 1).and_then(|r| r.get(v)).copied().unwrap_or(0);
            let mut best = skip_old.max(skip_new);
            let s = scores.get(u).and_then(|r| r.get(v)).copied().unwrap_or(0);
            if s >= NOTE_SIMILARITY_THRESHOLD {
                let diag = dp.get(u).and_then(|r| r.get(v)).copied().unwrap_or(0);
                best = best.max(diag.saturating_add(s));
            }
            if let Some(cell) = dp.get_mut(u + 1).and_then(|r| r.get_mut(v + 1)) {
                *cell = best;
            }
        }
    }

    let mut u = n;
    let mut v = m;
    let mut pairs = Vec::new();
    let mut dels = Vec::new();
    let mut inss = Vec::new();

    while u > 0 || v > 0 {
        if u > 0 && v > 0 {
            let s = scores.get(u - 1).and_then(|r| r.get(v - 1)).copied().unwrap_or(0);
            let prev_diag = dp.get(u - 1).and_then(|r| r.get(v - 1)).copied().unwrap_or(0);
            let curr = dp.get(u).and_then(|r| r.get(v)).copied().unwrap_or(0);
            if s >= NOTE_SIMILARITY_THRESHOLD && curr == prev_diag.saturating_add(s) {
                pairs.push((u - 1, v - 1));
                u -= 1;
                v -= 1;
                continue;
            }
        }
        let skip_old = if u > 0 { dp.get(u - 1).and_then(|r| r.get(v)).copied().unwrap_or(0) } else { 0 };
        let curr = dp.get(u).and_then(|r| r.get(v)).copied().unwrap_or(0);
        if u > 0 && (v == 0 || curr == skip_old) {
            dels.push(u - 1);
            u -= 1;
        } else if v > 0 {
            inss.push(v - 1);
            v -= 1;
        } else {
            break;
        }
    }

    pairs.reverse();
    dels.reverse();
    inss.reverse();

    // No note met the similarity threshold: keep only identity anchors, never positional ones.
    if pairs.is_empty() {
        return align_note_run_by_anchors(old_notes, new_notes);
    }

    let mut paired_out = Vec::new();
    for (u_idx, v_idx) in pairs {
        if let (Some(o), Some(r)) = (old_notes.get(u_idx), new_notes.get(v_idx)) {
            paired_out.push((o.id, r.id));
        }
    }
    let deleted_out = dels.into_iter().filter_map(|idx| old_notes.get(idx).map(|info| info.id)).collect();
    let inserted_out = inss.into_iter().filter_map(|idx| new_notes.get(idx).map(|info| info.id)).collect();

    (paired_out, inserted_out, deleted_out)
}

/// Returns the trailing character count shared by `a` and `b` up to a word boundary,
/// provided the shared suffix contains at least one alphanumeric character.
fn common_suffix_context(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let mut k = a_chars.iter().rev().zip(b_chars.iter().rev()).take_while(|(x, y)| x == y).count();
    while k > 0 {
        let a_ok = k == a_chars.len()
            || !a_chars.get(a_chars.len().saturating_sub(k)).is_some_and(|c| c.is_alphanumeric())
            || !a_chars.len().checked_sub(k + 1).and_then(|idx| a_chars.get(idx)).is_some_and(|c| c.is_alphanumeric());
        let b_ok = k == b_chars.len()
            || !b_chars.get(b_chars.len().saturating_sub(k)).is_some_and(|c| c.is_alphanumeric())
            || !b_chars.len().checked_sub(k + 1).and_then(|idx| b_chars.get(idx)).is_some_and(|c| c.is_alphanumeric());
        if a_ok && b_ok {
            break;
        }
        k -= 1;
    }
    let matched = a_chars.get(a_chars.len().saturating_sub(k)..).unwrap_or_default();
    if matched.iter().any(|c| c.is_alphanumeric()) { k } else { 0 }
}

/// Returns the leading character count shared by `a` and `b` up to a word boundary,
/// provided the shared prefix contains at least one alphanumeric character.
fn common_prefix_context(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let mut k = a_chars.iter().zip(&b_chars).take_while(|(x, y)| x == y).count();
    while k > 0 {
        let a_ok = k == a_chars.len()
            || !k.checked_sub(1).and_then(|idx| a_chars.get(idx)).is_some_and(|c| c.is_alphanumeric())
            || !a_chars.get(k).is_some_and(|c| c.is_alphanumeric());
        let b_ok = k == b_chars.len()
            || !k.checked_sub(1).and_then(|idx| b_chars.get(idx)).is_some_and(|c| c.is_alphanumeric())
            || !b_chars.get(k).is_some_and(|c| c.is_alphanumeric());
        if a_ok && b_ok {
            break;
        }
        k -= 1;
    }
    if a_chars.get(..k).is_some_and(|s| s.iter().any(|c| c.is_alphanumeric())) { k } else { 0 }
}

/// Scores how well two note references' immediate inline surrounding text matches.
fn ref_context_score(a: Option<&RefContext>, b: Option<&RefContext>) -> usize {
    let (Some(a), Some(b)) = (a, b) else { return 0 };
    common_suffix_context(&a.before, &b.before).saturating_add(common_prefix_context(&a.after, &b.after))
}

/// Returns the unique strict-maximum `(row, col)` index for a slice of scores, or `None` on zero or ties.
fn unique_strict_best<I>(scores: I) -> Option<(usize, usize)>
where
    I: Iterator<Item = (usize, usize)>,
{
    let mut best_idx = None;
    let mut best_score = 0usize;
    let mut tied = false;
    for (idx, score) in scores {
        if score == 0 {
            continue;
        }
        if score > best_score {
            best_score = score;
            best_idx = Some(idx);
            tied = false;
        } else if score == best_score {
            tied = true;
        }
    }
    (!tied).then_some(best_idx.map(|idx| (idx, best_score))).flatten()
}

/// Pairs notes whose text repeats on either side by inline reference context, before the text LCS.
///
/// Identical text cannot tell two notes apart, and `lcs_ops` would commit a surviving note to the
/// first duplicate. Notes with a unique inline `(before, after)` reference context pair directly;
/// remaining duplicates within a paragraph or across edited paragraphs pair only when their
/// immediate inline context forms a mutual strict-best match. Returns sorted `(old_idx, new_idx)`
/// anchor pairs.
fn pair_duplicate_note_texts(old_info: &[NoteInfo], new_info: &[NoteInfo]) -> Vec<(usize, usize)> {
    let mut counts: std::collections::HashMap<&str, (usize, usize)> = std::collections::HashMap::new();
    for note in old_info.iter().filter(|n| !n.key.is_empty()) {
        counts.entry(note.key.as_str()).or_default().0 += 1;
    }
    for note in new_info.iter().filter(|n| !n.key.is_empty()) {
        counts.entry(note.key.as_str()).or_default().1 += 1;
    }
    let duplicated = |key: &str| counts.get(key).is_some_and(|&(old, new)| old > 1 || new > 1);

    let mut old_groups: std::collections::HashMap<&str, Vec<usize>> = std::collections::HashMap::new();
    for (idx, note) in old_info.iter().enumerate() {
        if !note.key.is_empty() && duplicated(note.key.as_str()) {
            old_groups.entry(note.key.as_str()).or_default().push(idx);
        }
    }
    let mut new_groups: std::collections::HashMap<&str, Vec<usize>> = std::collections::HashMap::new();
    for (idx, note) in new_info.iter().enumerate() {
        if !note.key.is_empty() && duplicated(note.key.as_str()) {
            new_groups.entry(note.key.as_str()).or_default().push(idx);
        }
    }

    let mut pairs = Vec::new();
    for (key, olds) in old_groups {
        let Some(news) = new_groups.get(key) else { continue };
        let mut old_matched = vec![false; olds.len()];
        let mut new_matched = vec![false; news.len()];

        // 1. Unique exact inline reference context `(before, after)` on each side.
        let mut old_at: std::collections::HashMap<(&str, &str), Vec<usize>> = std::collections::HashMap::new();
        for (pos, &idx) in olds.iter().enumerate() {
            if let Some(ctx) = old_info.get(idx).and_then(|n| n.ref_pos.as_ref())
                && (!ctx.before.is_empty() || !ctx.after.is_empty())
            {
                old_at.entry((ctx.before.as_str(), ctx.after.as_str())).or_default().push(pos);
            }
        }
        let mut new_at: std::collections::HashMap<(&str, &str), Vec<usize>> = std::collections::HashMap::new();
        for (pos, &idx) in news.iter().enumerate() {
            if let Some(ctx) = new_info.get(idx).and_then(|n| n.ref_pos.as_ref())
                && (!ctx.before.is_empty() || !ctx.after.is_empty())
            {
                new_at.entry((ctx.before.as_str(), ctx.after.as_str())).or_default().push(pos);
            }
        }
        for (loc, old_poss) in old_at {
            let [old_pos] = old_poss.as_slice() else { continue };
            let Some(new_poss) = new_at.get(&loc) else { continue };
            let [new_pos] = new_poss.as_slice() else { continue };
            if let (Some(&old_idx), Some(&new_idx)) = (olds.get(*old_pos), news.get(*new_pos)) {
                pairs.push((old_idx, new_idx));
                if let Some(flag) = old_matched.get_mut(*old_pos) {
                    *flag = true;
                }
                if let Some(flag) = new_matched.get_mut(*new_pos) {
                    *flag = true;
                }
            }
        }

        // 2. Remaining duplicates: pair mutual strict-best inline context matches (e.g. when a
        //    clause and its note reference in the same paragraph were deleted together).
        let rem_olds: Vec<usize> = olds.iter().zip(&old_matched).filter(|(_, m)| !**m).map(|(&idx, _)| idx).collect();
        let rem_news: Vec<usize> = news.iter().zip(&new_matched).filter(|(_, m)| !**m).map(|(&idx, _)| idx).collect();
        if rem_olds.is_empty() || rem_news.is_empty() || rem_olds.len() > MAX_NOTE_ALIGN_RUN || rem_news.len() > MAX_NOTE_ALIGN_RUN {
            continue;
        }
        let scores: Vec<Vec<usize>> = rem_olds
            .iter()
            .map(|&oi| {
                let o_ctx = old_info.get(oi).and_then(|n| n.ref_pos.as_ref());
                rem_news.iter().map(|&ni| ref_context_score(o_ctx, new_info.get(ni).and_then(|n| n.ref_pos.as_ref()))).collect()
            })
            .collect();
        for (u, row) in scores.iter().enumerate() {
            let Some((v, _)) = unique_strict_best(row.iter().copied().enumerate()) else { continue };
            let Some((best_u, _)) = unique_strict_best(scores.iter().enumerate().map(|(r, r_scores)| (r, r_scores.get(v).copied().unwrap_or(0))))
            else {
                continue;
            };
            if best_u == u
                && let (Some(&old_idx), Some(&new_idx)) = (rem_olds.get(u), rem_news.get(v))
            {
                pairs.push((old_idx, new_idx));
            }
        }
    }
    pairs.sort_unstable();
    pairs
}

/// Filters `anchors` (already sorted by `old_idx`) to the subset that respects strict document
/// order on both sides, so every kept anchor safely partitions `old_info` and `new_info`.
fn non_crossing_anchors(anchors: &[(usize, usize)]) -> Vec<(usize, usize)> {
    if anchors.is_empty() {
        return Vec::new();
    }
    let mut prefix_max = Vec::with_capacity(anchors.len());
    let mut cur_max = 0usize;
    for &(_, new_idx) in anchors {
        cur_max = cur_max.max(new_idx);
        prefix_max.push(cur_max);
    }
    let mut suffix_min = vec![usize::MAX; anchors.len()];
    let mut cur_min = usize::MAX;
    for (i, &(_, new_idx)) in anchors.iter().enumerate().rev() {
        cur_min = cur_min.min(new_idx);
        if let Some(slot) = suffix_min.get_mut(i) {
            *slot = cur_min;
        }
    }
    anchors
        .iter()
        .enumerate()
        .filter_map(|(i, &(old_idx, new_idx))| {
            let left_ok = i == 0 || prefix_max.get(i - 1).is_some_and(|&m| m < new_idx);
            let right_ok = i + 1 == anchors.len() || suffix_min.get(i + 1).is_some_and(|&m| new_idx < m);
            (left_ok && right_ok).then_some((old_idx, new_idx))
        })
        .collect()
}

/// Collects unused [`NoteInfo`] references within `info[start..end]`.
fn collect_unused_segment<'a>(info: &'a [NoteInfo], used: &[bool], start: usize, end: usize) -> Vec<&'a NoteInfo> {
    let slice = info.get(start..end).unwrap_or_default();
    let flags = used.get(start..end).unwrap_or_default();
    slice.iter().zip(flags).filter(|(_, is_used)| !**is_used).map(|(note, _)| note).collect()
}

/// Aligns one bounded segment of unused original and revised notes between prepaired anchors.
fn align_note_segment(
    old_seg: &[&NoteInfo],
    new_seg: &[&NoteInfo],
    budget: &mut u64,
    paired: &mut Vec<(u32, u32)>,
    inserted: &mut Vec<u32>,
    deleted: &mut Vec<u32>,
) {
    if old_seg.is_empty() {
        inserted.extend(new_seg.iter().map(|n| n.id));
        return;
    }
    if new_seg.is_empty() {
        deleted.extend(old_seg.iter().map(|n| n.id));
        return;
    }
    let keys_orig: Vec<&str> = old_seg.iter().map(|n| n.key.as_str()).collect();
    let keys_rev: Vec<&str> = new_seg.iter().map(|n| n.key.as_str()).collect();
    let ops = lcs_ops(&keys_orig, &keys_rev, budget);
    let (mut i, mut j, mut k) = (0, 0, 0);
    while k < ops.len() {
        match ops.get(k) {
            Some(Op::Same) => {
                if let (Some(o), Some(r)) = (old_seg.get(i), new_seg.get(j)) {
                    paired.push((o.id, r.id));
                }
                i += 1;
                j += 1;
                k += 1;
            }
            Some(_) => {
                let run = ops.get(k..).unwrap_or_default().iter().take_while(|o| **o != Op::Same).count();
                let dels = ops.get(k..k + run).unwrap_or_default().iter().filter(|o| **o == Op::Del).count();
                let inss = run - dels;
                let old_slice = old_seg.get(i..i + dels).unwrap_or_default();
                let new_slice = new_seg.get(j..j + inss).unwrap_or_default();
                let (p, ins, del) = align_note_run(old_slice, new_slice, budget);
                paired.extend(p);
                inserted.extend(ins);
                deleted.extend(del);
                i += dels;
                j += inss;
                k += run.max(1);
            }
            None => break,
        }
    }
}

/// Pairs original and revised note IDs using sequence alignment over note plain text and body reference positions.
///
/// Returns `(paired, inserted, deleted)`:
/// - `paired`: `(orig_id, rev_id)` pairs to be diffed against each other.
/// - `inserted`: `rev_id`s that represent newly added notes.
/// - `deleted`: `orig_id`s that have no revised counterpart.
fn align_notes(
    orig_doc: &Document,
    orig_ids: &[u32],
    rev_doc: &Document,
    rev_ids: &[u32],
    kind: wordcraft_doc::PartKind,
    opts: &CompareOptions,
    budget: &mut u64,
) -> (Vec<(u32, u32)>, Vec<u32>, Vec<u32>) {
    let old_info = collect_note_info(orig_doc, orig_ids, kind, opts);
    let new_info = collect_note_info(rev_doc, rev_ids, kind, opts);

    let prepaired = pair_duplicate_note_texts(&old_info, &new_info);
    let mut paired = Vec::with_capacity(prepaired.len());
    let mut old_used = vec![false; old_info.len()];
    let mut new_used = vec![false; new_info.len()];
    for &(old_idx, new_idx) in &prepaired {
        if let (Some(o), Some(r)) = (old_info.get(old_idx), new_info.get(new_idx)) {
            paired.push((o.id, r.id));
            if let Some(flag) = old_used.get_mut(old_idx) {
                *flag = true;
            }
            if let Some(flag) = new_used.get_mut(new_idx) {
                *flag = true;
            }
        }
    }

    let boundaries = non_crossing_anchors(&prepaired);
    let mut inserted = Vec::new();
    let mut deleted = Vec::new();
    let mut old_start = 0usize;
    let mut new_start = 0usize;
    for (old_anchor, new_anchor) in boundaries.into_iter().chain(std::iter::once((old_info.len(), new_info.len()))) {
        let old_seg = collect_unused_segment(&old_info, &old_used, old_start, old_anchor);
        let new_seg = collect_unused_segment(&new_info, &new_used, new_start, new_anchor);
        align_note_segment(&old_seg, &new_seg, budget, &mut paired, &mut inserted, &mut deleted);
        old_start = old_anchor.saturating_add(1);
        new_start = new_anchor.saturating_add(1);
    }
    (paired, inserted, deleted)
}

/// Remaps note references within a block and any nested tables using `map`.
fn remap_note_refs(b: &Block, map: &std::collections::HashMap<u32, u32>, depth: usize) -> Block {
    match b {
        Block::Para(p) => {
            let mut p = p.clone();
            for o in &mut p.objects {
                if let InlineObject::NoteRef { id, .. } = o
                    && let Some(&new_id) = map.get(id)
                {
                    *id = new_id;
                }
            }
            Block::Para(p)
        }
        Block::Table(t) => {
            let mut t = t.clone();
            if depth < wordcraft_doc::table::MAX_TABLE_DEPTH {
                for c in t.rows.iter_mut().flat_map(|r| r.cells.iter_mut()) {
                    c.blocks = c.blocks.iter().map(|x| Arc::new(remap_note_refs(x, map, depth + 1))).collect();
                }
            }
            Block::Table(t)
        }
    }
}

/// Emit a matched (`Op::Same`) table pair into `out`.
///
/// Inside an active VML textbox merge (`ctx.textbox_depth > 0`), any non-identical table pair is
/// either diffed cell by cell when structurally compatible and within
/// [`wordcraft_doc::table::MAX_TABLE_DEPTH`], or aborts the root shape transaction so the root VML
/// shape is replaced atomically instead of committing an unmarked layout edit.
///
/// At top level (`ctx.textbox_depth == 0`), layout-only or media-identical matches keep the
/// revised table as on `main`; tables with media differences are diffed cell by cell when
/// compatible and within [`wordcraft_doc::table::MAX_TABLE_DEPTH`], or otherwise preserve the
/// original table and its media and record a `"tables"` fallback in `notHonoured` without
/// emitting duplicate table shells.
fn diff_matched_table(
    doc: &mut Document,
    (a, ta): (Option<&Arc<Block>>, &wordcraft_doc::table::Table),
    (b, tb): (Option<&Arc<Block>>, &wordcraft_doc::table::Table),
    ctx: &mut DiffCtx<'_>,
    depth: usize,
    out: &mut Vec<Arc<Block>>,
) {
    if ctx.textbox_depth > 0 {
        if ta == tb {
            if let Some(x) = b.or(a) {
                out.push(x.clone());
            }
        } else if depth < wordcraft_doc::table::MAX_TABLE_DEPTH && same_table_cells(ta, tb, ctx) {
            let diffed = diff_table(doc, ta, tb, ctx, depth);
            if !ctx.tx_aborted {
                out.push(Arc::new(Block::Table(diffed)));
            }
        } else {
            ctx.tx_aborted = true;
        }
        return;
    }
    if ta == tb || table_media_keys(ta) == table_media_keys(tb) {
        if let Some(x) = b.or(a) {
            out.push(x.clone());
        }
    } else if depth < wordcraft_doc::table::MAX_TABLE_DEPTH && same_table_cells(ta, tb, ctx) {
        out.push(Arc::new(Block::Table(diff_table(doc, ta, tb, ctx, depth))));
    } else {
        if let Some(x) = a.or(b) {
            out.push(x.clone());
        }
        *ctx.table_fallbacks = ctx.table_fallbacks.saturating_add(1);
    }
}

/// Whether two tables have compatible grid widths, content controls, row counts, cell counts,
/// spans and vertical merges so their properties and cells can be diffed 1-to-1 without losing
/// untrackable layout changes.
fn same_table_cells(a: &wordcraft_doc::table::Table, b: &wordcraft_doc::table::Table, ctx: &DiffCtx<'_>) -> bool {
    let track_fmt = ctx.opts.formatting && !ctx.plain_revised;
    (!track_fmt || a.grid == b.grid)
        && a.controls == b.controls
        && a.rows.len() == b.rows.len()
        && a.rows.iter().zip(&b.rows).all(|(ra, rb)| {
            ra.controls == rb.controls
                && ra.props.grid_before == rb.props.grid_before
                && ra.props.grid_after == rb.props.grid_after
                && ra.cells.len() == rb.cells.len()
                && ra
                    .cells
                    .iter()
                    .zip(&rb.cells)
                    .all(|(ca, cb)| ca.controls == cb.controls && ca.span() == cb.span() && ca.props.vmerge == cb.props.vmerge)
        })
}

/// Strip revision bookkeeping from table properties for formatting comparison.
fn strip_table_props(t: &wordcraft_doc::props::TableProps) -> wordcraft_doc::props::TableProps {
    wordcraft_doc::props::TableProps { fmt_change: None, ..t.clone() }
}

/// Strip revision bookkeeping from row properties (and any nested row table-property exceptions).
fn strip_row_props(r: &wordcraft_doc::props::RowProps) -> wordcraft_doc::props::RowProps {
    wordcraft_doc::props::RowProps { fmt_change: None, exceptions: r.exceptions.as_deref().map(|e| Box::new(strip_table_props(e))), ..r.clone() }
}

/// Strip revision bookkeeping and structural merge fields from cell properties.
fn strip_cell_props(c: &wordcraft_doc::props::CellProps) -> wordcraft_doc::props::CellProps {
    wordcraft_doc::props::CellProps { fmt_change: None, merge_change: None, span: 0, vmerge: wordcraft_doc::props::VMerge::None, ..c.clone() }
}

/// Strip revision bookkeeping and header/footer part references from section properties for
/// formatting comparison (matching `fmt_revisions::strip_section`).
fn strip_section_props(s: &wordcraft_doc::section::SectionProps) -> wordcraft_doc::section::SectionProps {
    wordcraft_doc::section::SectionProps { fmt_change: None, headers: Default::default(), footers: Default::default(), ..s.clone() }
}

/// Build a formatting [`wordcraft_doc::props::PropChange`] when formatting tracking is active and
/// `old` differs from `new`.
fn fmt_prop_change<T: PartialEq>(doc: &mut Document, ctx: &DiffCtx<'_>, old: T, new: &T) -> Option<Box<wordcraft_doc::props::PropChange<T>>> {
    if !ctx.opts.formatting || ctx.plain_revised || old == *new {
        return None;
    }
    let fmt_rev = format_revision(&mut doc.revisions, ctx.author, ctx.date);
    wordcraft_doc::props::PropChange::boxed(fmt_rev, old)
}

/// Like [`fmt_prop_change`], also counting a container-level formatting change in `ctx.changes`.
fn record_prop_change<T: PartialEq>(doc: &mut Document, ctx: &mut DiffCtx<'_>, old: T, new: &T) -> Option<Box<wordcraft_doc::props::PropChange<T>>> {
    let ch = fmt_prop_change(doc, ctx, old, new);
    if ch.is_some() {
        ctx.changes = ctx.changes.saturating_add(1);
    }
    ch
}

/// Record a cell-property change when formatting tracking is active or the cell's background
/// picture changed (`#6086`), so replaced cell media stays rejectable even with `formatting: false`.
fn record_cell_change(
    doc: &mut Document,
    ctx: &mut DiffCtx<'_>,
    ca: &wordcraft_doc::props::CellProps,
    cb: &wordcraft_doc::props::CellProps,
) -> Option<Box<wordcraft_doc::props::PropChange<wordcraft_doc::props::CellProps>>> {
    let old = strip_cell_props(ca);
    let new = strip_cell_props(cb);
    if ctx.plain_revised || (!ctx.opts.formatting && ca.picture == cb.picture) || old == new {
        return None;
    }
    let fmt_rev = format_revision(&mut doc.revisions, ctx.author, ctx.date);
    ctx.changes = ctx.changes.saturating_add(1);
    wordcraft_doc::props::PropChange::boxed(fmt_rev, old)
}

/// Diff two compatible tables cell by cell, tracking table, row, and cell property differences
/// alongside cell content edits.
fn diff_table(
    doc: &mut Document,
    a: &wordcraft_doc::table::Table,
    b: &wordcraft_doc::table::Table,
    ctx: &mut DiffCtx<'_>,
    depth: usize,
) -> wordcraft_doc::table::Table {
    let mut t = b.clone();
    t.props = strip_table_props(&t.props);
    t.props.fmt_change = record_prop_change(doc, ctx, strip_table_props(&a.props), &t.props);
    for (ra, rb) in a.rows.iter().zip(&mut t.rows) {
        if ctx.tx_aborted {
            return t;
        }
        rb.props = strip_row_props(&rb.props);
        rb.props.fmt_change = record_prop_change(doc, ctx, strip_row_props(&ra.props), &rb.props);
        for (ca, cb) in ra.cells.iter().zip(&mut rb.cells) {
            if ctx.tx_aborted {
                return t;
            }
            cb.props.fmt_change = None;
            cb.props.merge_change = None;
            cb.props.fmt_change = record_cell_change(doc, ctx, &ca.props, &cb.props);
            if ca.blocks != cb.blocks {
                cb.blocks = diff_blocks(doc, &ca.blocks, &cb.blocks, ctx, depth + 1);
                if ctx.tx_aborted {
                    return t;
                }
                if cb.blocks.is_empty() {
                    cb.blocks.push(para_block(Paragraph::new()));
                }
            }
        }
    }
    t
}

/// Find or create the formatting revision entry for `author` at the UTC instant `date`.
fn format_revision(revisions: &mut Vec<wordcraft_doc::Revision>, author: &str, date: &str) -> u32 {
    if let Some(i) = revisions.iter().rposition(|r| r.kind == RevisionKind::Format && r.author == author && r.instant() == date) {
        return u32::try_from(i).unwrap_or(u32::MAX);
    }
    revisions.push(crate::cmd::made_revision(RevisionKind::Format, author.to_string(), date.to_string()));
    u32::try_from(revisions.len().saturating_sub(1)).unwrap_or(u32::MAX)
}

/// Adopt `old_key` from `raw_media` into `doc` on first use, reusing the existing buffer without
/// cloning when uniquely owned, and memoizing the resulting media key in `media_map`.
fn adopt_media_key(
    doc: &mut Document,
    raw_media: &mut BTreeMap<String, Arc<Vec<u8>>>,
    media_map: &mut BTreeMap<String, String>,
    old_key: &str,
) -> Option<String> {
    if let Some(k) = media_map.get(old_key) {
        return Some(k.clone());
    }
    let data = raw_media.remove(old_key)?;
    let ext = old_key.rsplit_once('.').map(|(_, e)| e).unwrap_or("bin");
    let new_key = doc.add_media(Arc::unwrap_or_clone(data), ext);
    media_map.insert(old_key.to_string(), new_key.clone());
    Some(new_key)
}

/// Rewrites media keys in an inline object and all nested group children via `map`, returning
/// whether any media key changed.
pub(super) fn remap_object_media(root: &mut InlineObject, map: &mut dyn FnMut(&str) -> Option<String>) -> bool {
    let mut changed = false;
    let mut todo = vec![root];
    while let Some(o) = todo.pop() {
        match o {
            InlineObject::Image { media, .. } => {
                if let Some(k) = map(media)
                    && k != *media
                {
                    *media = k;
                    changed = true;
                }
            }
            InlineObject::Graphic { graphic, .. } => {
                let mut any = false;
                for i in &graphic.items {
                    if let wordcraft_doc::graphic::GraphicItem::Image { media, .. } = i
                        && map(media).is_some_and(|k| k != *media)
                    {
                        any = true;
                    }
                }
                if any {
                    for i in &mut Arc::make_mut(graphic).items {
                        if let wordcraft_doc::graphic::GraphicItem::Image { media, .. } = i
                            && let Some(k) = map(media.as_str())
                        {
                            *media = k;
                        }
                    }
                    changed = true;
                }
            }
            InlineObject::Group { children, .. } => {
                for c in children {
                    todo.push(&mut c.obj);
                }
            }
            _ => {}
        }
    }
    changed
}

/// Rewrites media keys in all paragraphs and table cells within `b` via `map`.
fn remap_block_media(b: &mut Block, map: &mut dyn FnMut(&str) -> Option<String>) {
    let mut todo = vec![b];
    while let Some(b) = todo.pop() {
        match b {
            Block::Para(p) => {
                let mut changed = false;
                for o in &mut p.objects {
                    changed |= remap_object_media(o, map);
                }
                if changed {
                    p.touch();
                }
            }
            Block::Table(t) => {
                for row in &mut t.rows {
                    for cell in &mut row.cells {
                        if let Some(pic) = &mut cell.props.picture
                            && let Some(k) = map(&pic.media)
                        {
                            pic.media = k;
                        }
                        todo.extend(cell.blocks.iter_mut().map(Arc::make_mut));
                    }
                }
            }
        }
    }
}

/// Returns the plain text of a part's blocks.
fn part_text(p: &wordcraft_doc::Part) -> String {
    p.blocks.iter().map(|b| block_text(b, 0)).collect::<Vec<_>>().join("\n")
}

/// Collects media keys referenced by `root` and any nested graphic/group children iteratively.
fn collect_object_media<'a>(root: &'a InlineObject, out: &mut Vec<&'a str>) {
    let mut todo = vec![root];
    while let Some(o) = todo.pop() {
        match o {
            InlineObject::Image { media, .. } => out.push(media.as_str()),
            InlineObject::Graphic { graphic, .. } => {
                for item in &graphic.items {
                    if let wordcraft_doc::graphic::GraphicItem::Image { media, .. } = item {
                        out.push(media.as_str());
                    }
                }
            }
            InlineObject::Group { children, .. } => {
                for child in children.iter().rev() {
                    todo.push(&child.obj);
                }
            }
            _ => {}
        }
    }
}

/// Collects media keys referenced by `table` across all cell pictures, paragraphs, and nested
/// tables in document order without recursion.
fn table_media_keys(table: &wordcraft_doc::table::Table) -> Vec<&str> {
    enum Item<'a> {
        Table(&'a wordcraft_doc::table::Table),
        Block(&'a Block),
    }
    let mut keys = Vec::new();
    let mut todo = vec![Item::Table(table)];
    while let Some(item) = todo.pop() {
        match item {
            Item::Table(t) => {
                for row in t.rows.iter().rev() {
                    for cell in row.cells.iter().rev() {
                        for block in cell.blocks.iter().rev() {
                            todo.push(Item::Block(block));
                        }
                        if let Some(pic) = &cell.props.picture {
                            keys.push(pic.media.as_str());
                        }
                    }
                }
            }
            Item::Block(Block::Para(p)) => {
                for o in &p.objects {
                    collect_object_media(o, &mut keys);
                }
            }
            Item::Block(Block::Table(nested)) => {
                todo.push(Item::Table(nested));
            }
        }
    }
    keys
}

/// A block's text (a table's cells in order), for matching blocks.
fn block_text(b: &Block, depth: usize) -> String {
    match b {
        Block::Para(p) => p.plain_text(),
        Block::Table(t) if depth < wordcraft_doc::table::MAX_TABLE_DEPTH => {
            t.rows.iter().flat_map(|r| r.cells.iter()).flat_map(|c| c.blocks.iter()).map(|x| block_text(x, depth + 1)).collect::<Vec<_>>().join("\t")
        }
        Block::Table(_) => String::new(),
    }
}

/// A copy of the block with every run (in tables, every cell's) changed by `f`, and a paragraph's
/// mark along with them, so a whole inserted or deleted paragraph carries the revision even when
/// the paragraph is empty (`format` returns early for a length-0 range). Walks nested tables
/// iteratively, without recursion or depth truncation.
///
/// A whole-paragraph revision on the last paragraph of a story or cell is removed together with
/// the paragraph on Accept/Reject All (see `remove_trailing_para` in `review::changes`), except
/// where the paragraph carries a section break or is the container's only paragraph. A
/// non-terminal section-carrying paragraph is removed whole too: `resolve_para` removes the
/// section break first (#5734, issue #5667), so the following paragraph keeps its own properties.
///
/// `mark` additionally updates each paragraph mark. A whole inserted block keeps only the
/// compare's insertion on its mark: a `del` the revised document's mark already carried (a pending
/// deletion by another author) must not survive next to the compare's `ins` — on accept the
/// deletion branch would resolve the inserted paragraph away (#6899). Run-level revisions of the
/// source block are left alone.
fn mark_block(b: &Block, f: &dyn Fn(&mut CharProps), mark: &dyn Fn(&mut CharProps)) -> Block {
    let mut out = b.clone();
    let mut todo = vec![&mut out];
    while let Some(blk) = todo.pop() {
        match blk {
            Block::Para(p) => {
                let len = p.len();
                let _ = p.format(0, len, f);
                f(&mut p.mark);
                mark(&mut p.mark);
                p.touch();
            }
            Block::Table(t) => {
                for c in t.rows.iter_mut().flat_map(|r| r.cells.iter_mut()) {
                    todo.extend(c.blocks.iter_mut().map(Arc::make_mut));
                }
            }
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Op {
    Same,
    Del,
    Ins,
}

/// Longest sequence window per LCS comparison table chunk; sequences longer than this are
/// aligned in successive chunked windows rather than truncated, preserving tail alignment.
const MAX_LCS: usize = 4000;

/// Comparison table cells one compare may fill over all its tables (blocks and every changed
/// paragraph pair); once spent, the remaining middles are compared as deleted and inserted.
const MAX_COMPARE_CELLS: u64 = 50_000_000;

/// Computes the longest common subsequence (LCS) edit script (`Op::Same`, `Op::Del`, `Op::Ins`)
/// between sequences `a` and `b`.
///
/// Strips common prefix and suffix first, then iterates over windows capped at [`MAX_LCS`],
/// charging comparison cells against `budget`. Between windows, intermediate common prefixes
/// are trimmed to re-anchor alignment without table allocations. When the remaining cells
/// exceed `budget`, the unaligned tail degrades honestly as whole deletions and insertions.
pub(super) fn lcs_ops<T: PartialEq>(a: &[T], b: &[T], budget: &mut u64) -> Vec<Op> {
    lcs_ops_checked(a, b, budget).0
}

/// Like [`lcs_ops`], also returning `true` when any remaining DP window was declined because its
/// cell count exceeded `budget` (even if a common prefix, suffix, or earlier window matched).
fn lcs_ops_checked<T: PartialEq>(a: &[T], b: &[T], budget: &mut u64) -> (Vec<Op>, bool) {
    let pre = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (ra, rb) = (a.get(pre..).unwrap_or_default(), b.get(pre..).unwrap_or_default());
    let suf = ra.iter().rev().zip(rb.iter().rev()).take_while(|(x, y)| x == y).count();
    let mut rem_a = ra.get(..ra.len().saturating_sub(suf)).unwrap_or_default();
    let mut rem_b = rb.get(..rb.len().saturating_sub(suf)).unwrap_or_default();
    let mut ops = vec![Op::Same; pre];
    let mut budget_declined = false;

    while !rem_a.is_empty() && !rem_b.is_empty() {
        let p = rem_a.iter().zip(rem_b).take_while(|(x, y)| x == y).count();
        if p > 0 {
            ops.extend(std::iter::repeat_n(Op::Same, p));
            rem_a = rem_a.get(p..).unwrap_or_default();
            rem_b = rem_b.get(p..).unwrap_or_default();
            if rem_a.is_empty() || rem_b.is_empty() {
                break;
            }
        }

        let n = rem_a.len().min(MAX_LCS);
        let m = rem_b.len().min(MAX_LCS);
        let cells = (n as u64).saturating_mul(m as u64);
        if cells > *budget || n == 0 || m == 0 {
            budget_declined = cells > *budget;
            break;
        }
        *budget = budget.saturating_sub(cells);

        let stride = m.saturating_add(1);
        let table_len = n.saturating_add(1).saturating_mul(stride);
        let mut t = vec![0u32; table_len];

        for i in (0..n).rev() {
            let row = i.saturating_mul(stride);
            let next_row = i.saturating_add(1).saturating_mul(stride);
            for j in (0..m).rev() {
                let v = if rem_a.get(i) == rem_b.get(j) {
                    t.get(next_row.saturating_add(j).saturating_add(1)).copied().unwrap_or(0).saturating_add(1)
                } else {
                    let down = t.get(next_row.saturating_add(j)).copied().unwrap_or(0);
                    let right = t.get(row.saturating_add(j).saturating_add(1)).copied().unwrap_or(0);
                    down.max(right)
                };
                if let Some(c) = t.get_mut(row.saturating_add(j)) {
                    *c = v;
                }
            }
        }

        let (mut i, mut j) = (0usize, 0usize);
        while i < n && j < m {
            let row = i.saturating_mul(stride);
            let next_row = i.saturating_add(1).saturating_mul(stride);
            if rem_a.get(i) == rem_b.get(j) {
                ops.push(Op::Same);
                i = i.saturating_add(1);
                j = j.saturating_add(1);
            } else {
                let down = t.get(next_row.saturating_add(j)).copied().unwrap_or(0);
                let right = t.get(row.saturating_add(j).saturating_add(1)).copied().unwrap_or(0);
                if down >= right {
                    ops.push(Op::Del);
                    i = i.saturating_add(1);
                } else {
                    ops.push(Op::Ins);
                    j = j.saturating_add(1);
                }
            }
        }

        rem_a = rem_a.get(i..).unwrap_or_default();
        rem_b = rem_b.get(j..).unwrap_or_default();
    }

    ops.extend(std::iter::repeat_n(Op::Del, rem_a.len()));
    ops.extend(std::iter::repeat_n(Op::Ins, rem_b.len()));
    ops.extend(std::iter::repeat_n(Op::Same, suf));
    (ops, budget_declined)
}

/// How short an interior match can be, inside a run of edits, before it's folded into the
/// surrounding delete/insert instead of staying its own little island of "same" text. Two short
/// strings that happen to share a character in a different order (common with digits in dates,
/// IDs, phone numbers) otherwise come out of `lcs_ops` as a true shortest edit script, but render
/// as a "ransom note" of alternating single-character deletions and insertions where a reader
/// (and Word) would expect one clean replacement.
const NOISE_MATCH_LEN: usize = 1;

/// Folds single-token matches that sit strictly inside a run of edits into the surrounding
/// delete/insert, so a character-level diff doesn't fragment a replaced run. A matched run that
/// opens or closes the whole sequence is the genuine common prefix/suffix `lcs_ops` already
/// stripped before running its table, so it's left untouched regardless of length; only a short
/// match produced by the table's own backtracking, which can only ever be interior, is a
/// candidate.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Keep,
    Fold,
}

pub(super) fn collapse_noise_matches(ops: &[Op]) -> Vec<Op> {
    let mut runs: Vec<(Op, usize, Kind)> = Vec::new();
    let mut k = 0;
    while k < ops.len() {
        let op = ops[k];
        let len = ops[k..].iter().take_while(|o| **o == op).count();
        let kind = if op == Op::Same && k != 0 && k + len != ops.len() && len <= NOISE_MATCH_LEN { Kind::Fold } else { Kind::Keep };
        runs.push((op, len, kind));
        k += len;
    }
    if !runs.iter().any(|(_, _, kind)| *kind == Kind::Fold) {
        return ops.to_vec();
    }
    let mut out = Vec::with_capacity(ops.len());
    let mut i = 0;
    while i < runs.len() {
        if runs[i].0 == Op::Same && runs[i].2 == Kind::Keep {
            out.extend(std::iter::repeat_n(Op::Same, runs[i].1));
            i += 1;
            continue;
        }
        let start = i;
        while i < runs.len() && !(runs[i].0 == Op::Same && runs[i].2 == Kind::Keep) {
            i += 1;
        }
        let region = &runs[start..i];
        if region.iter().any(|(_, _, kind)| *kind == Kind::Fold) {
            flatten_region(&mut out, region);
        } else {
            for (op, len, _) in region {
                out.extend(std::iter::repeat_n(*op, *len));
            }
        }
    }
    out
}

/// Flattens a region with a folded run: every original character first (in its own order), then
/// every revised character (in its own order) — one clean delete, one clean insert.
fn flatten_region(out: &mut Vec<Op>, region: &[(Op, usize, Kind)]) {
    let dels: usize = region.iter().map(|(op, len, kind)| if *kind == Kind::Fold || *op == Op::Del { *len } else { 0 }).sum();
    let inss: usize = region.iter().map(|(op, len, kind)| if *kind == Kind::Fold || *op == Op::Ins { *len } else { 0 }).sum();
    out.extend(std::iter::repeat_n(Op::Del, dels));
    out.extend(std::iter::repeat_n(Op::Ins, inss));
}

/// One source piece of a [`Tok::Text`] token, keeping raw `Paragraph::text` byte slices strictly
/// distinct from expanded inline-object text so the word writer never slices `p.text` across an
/// `OBJ` marker.
enum TokPiece {
    /// Byte slice in source `Paragraph::text` (never crosses an `OBJ` marker).
    Source(std::ops::Range<usize>),
    /// Expanded text from a text-bearing inline object (`Field`, `Equation`, `Ruby`,
    /// `PositionalTab`, `Opaque`) or broken `OBJ` placeholder, carrying `marker_off` so formatting
    /// comes from the marker's run and exact `(span_idx, sub_start..sub_end, first_off, end_off)`
    /// coordinates inside [`NormalizedPara::spans`] so token alignment visits only this piece's
    /// subspans instead of rescanning from the start of the expansion.
    Expanded {
        text: String,
        marker_off: usize,
        span_idx: usize,
        sub_start: usize,
        sub_end: usize,
        first_off: usize,
        /// Byte end offset within `sub_spans[sub_end - 1].text`, or `None` when the piece extends
        /// to the end of that subspan.
        end_off: Option<usize>,
    },
}

/// A token of a changed paragraph: a word (or character) backed by exact source pieces and its
/// normalized byte range in `NormalizedPara::norm`, or an empty-text inline object (text box
/// anchor, picture, bookmark, note ref…) kept whole.
enum Tok<'a> {
    Text { pieces: Vec<TokPiece>, norm: std::ops::Range<usize> },
    Obj(&'a InlineObject, usize),
}

/// What a comparison sees of a token: the text as the options say, or an inline object with its
/// referenced text box stories expanded recursively (including nested shapes and text boxes, up to
/// [`wordcraft_doc::MAX_STORY_DEPTH`]) instead of raw story ids (each document numbers its own
/// stories).
#[derive(PartialEq)]
enum Key {
    Text(String),
    Obj(ObjKey),
}

#[derive(PartialEq)]
enum FmtSegment {
    /// `norm_len` bytes of normalized text with uniform `CharProps`.
    Uniform(usize, Box<CharProps>),
    /// A collapsed interior whitespace run (`norm_len == 1`) whose raw whitespace spans multiple
    /// distinct `CharProps` slices (e.g., `"A  B"` with bold on the second space).
    SplitWhitespace { norm_len: usize, raw_runs: Vec<(usize, CharProps)> },
    /// Leading/trailing trimmed whitespace whose formatting differs from the adjacent paragraph
    /// run (uniform single `CharProps` stored with length `0` so whitespace count does not cause
    /// false positives) or has mixed internal formatting (`raw_runs.len() > 1`).
    EdgeWhitespace { raw_runs: Vec<(usize, CharProps)> },
}

#[derive(PartialEq)]
struct ParaFmtKey {
    props: wordcraft_doc::props::ParaProps,
    mark: CharProps,
    runs: Vec<FmtSegment>,
}

#[derive(PartialEq)]
struct TableFmtKey {
    grid: Vec<f32>,
    props: wordcraft_doc::props::TableProps,
    rows: Vec<(wordcraft_doc::props::RowProps, Vec<wordcraft_doc::props::CellProps>)>,
}

struct ObjKey {
    obj: Box<InlineObject>,
    /// Text box story keys aligned 1-to-1 with `obj.text_box_slots()`, so a story moved between
    /// group children produces a distinct comparison key.
    stories: Vec<Option<Arc<PartKey>>>,
}

impl PartialEq for ObjKey {
    fn eq(&self, other: &Self) -> bool {
        let mut seen = std::collections::HashMap::new();
        obj_key_eq(self, other, &mut seen)
    }
}

enum PartKey {
    Expanded { body: wordcraft_doc::TextBody, blocks: Vec<BlockKey> },
    Opaque(u32),
}

struct TableCellKey {
    span: usize,
    vmerge: wordcraft_doc::props::VMerge,
    controls: wordcraft_doc::control::ControlWrap,
    picture: Option<Box<wordcraft_doc::props::CellPicture>>,
    blocks: Vec<BlockKey>,
}

struct TableRowKey {
    grid_before: u32,
    grid_after: u32,
    controls: wordcraft_doc::control::ControlWrap,
    cells: Vec<TableCellKey>,
}

struct TableBlockKey {
    controls: wordcraft_doc::control::ControlWrap,
    rows: Vec<TableRowKey>,
    fmt: Option<TableFmtKey>,
}

enum BlockKey {
    Para { text: String, objects: Vec<ObjKey>, fmt: Option<Box<ParaFmtKey>>, links: Option<Box<ParaLinkKey>> },
    Table(Box<TableBlockKey>),
    RawTable(Box<wordcraft_doc::table::Table>),
}

#[derive(Default, PartialEq)]
struct ParaLinkKey {
    segments: Vec<LinkSegment>,
    /// Targets appear in first-use order in the emitted segments, so indices compare across keys.
    targets: Vec<String>,
}

#[derive(PartialEq)]
enum LinkSegment {
    Text(std::ops::Range<usize>, usize),
    Object(usize, usize),
    /// Mixed targets on collapsed whitespace, or trimmed whitespace with a distinct target.
    /// Only mixed runs retain their raw lengths, to distinguish where each target applies.
    Whitespace {
        offset: usize,
        raw_runs: Vec<(usize, Option<usize>)>,
    },
}

fn obj_key_eq(a: &ObjKey, b: &ObjKey, seen: &mut std::collections::HashMap<(usize, usize), bool>) -> bool {
    if a.obj != b.obj || a.stories.len() != b.stories.len() {
        return false;
    }
    a.stories.iter().zip(&b.stories).all(|(sa, sb)| match (sa, sb) {
        (None, None) => true,
        (Some(pa), Some(pb)) => part_key_eq(pa, pb, seen),
        _ => false,
    })
}

fn part_key_eq(a: &Arc<PartKey>, b: &Arc<PartKey>, seen: &mut std::collections::HashMap<(usize, usize), bool>) -> bool {
    if Arc::ptr_eq(a, b) {
        return true;
    }
    let pair = (Arc::as_ptr(a) as usize, Arc::as_ptr(b) as usize);
    if let Some(&eq) = seen.get(&pair) {
        return eq;
    }
    let eq = match (a.as_ref(), b.as_ref()) {
        (PartKey::Opaque(x), PartKey::Opaque(y)) => x == y,
        (PartKey::Expanded { body: ba, blocks: bla }, PartKey::Expanded { body: bb, blocks: blb }) => {
            ba == bb && bla.len() == blb.len() && bla.iter().zip(blb).all(|(x, y)| block_key_eq(x, y, seen))
        }
        _ => false,
    };
    seen.insert(pair, eq);
    eq
}

fn block_key_eq(a: &BlockKey, b: &BlockKey, seen: &mut std::collections::HashMap<(usize, usize), bool>) -> bool {
    match (a, b) {
        (BlockKey::Para { text: ta, objects: oa, fmt: fa, links: la }, BlockKey::Para { text: tb, objects: ob, fmt: fb, links: lb }) => {
            ta == tb && fa == fb && la == lb && oa.len() == ob.len() && oa.iter().zip(ob).all(|(x, y)| obj_key_eq(x, y, seen))
        }
        (BlockKey::Table(ta), BlockKey::Table(tb)) => {
            ta.controls == tb.controls
                && ta.fmt == tb.fmt
                && ta.rows.len() == tb.rows.len()
                && ta.rows.iter().zip(&tb.rows).all(|(ra, rb)| {
                    ra.grid_before == rb.grid_before
                        && ra.grid_after == rb.grid_after
                        && ra.controls == rb.controls
                        && ra.cells.len() == rb.cells.len()
                        && ra.cells.iter().zip(&rb.cells).all(|(ca, cb)| {
                            ca.span == cb.span
                                && ca.vmerge == cb.vmerge
                                && ca.controls == cb.controls
                                && ca.picture == cb.picture
                                && ca.blocks.len() == cb.blocks.len()
                                && ca.blocks.iter().zip(&cb.blocks).all(|(ba, bb)| block_key_eq(ba, bb, seen))
                        })
                })
        }
        (BlockKey::RawTable(ta), BlockKey::RawTable(tb)) => ta == tb,
        _ => false,
    }
}

/// Compares the formatting fields of two [`CharProps`] (everything except `link`, `ins`, `del`,
/// and `fmt_change`, matching [`CharProps::formatting`]) without cloning owned strings such as
/// `font`, `style`, or `link`.
fn char_props_formatting_eq(a: &CharProps, b: &CharProps) -> bool {
    if std::ptr::eq(a, b) {
        return true;
    }
    let CharProps {
        style,
        font,
        sym_font,
        size,
        bold,
        italic,
        underline,
        underline_color,
        strike,
        double_strike,
        color,
        highlight,
        shading,
        border,
        vert_align,
        caps,
        small_caps,
        hidden,
        web_hidden,
        snap_to_grid,
        spacing,
        scale,
        position,
        kern,
        emphasis,
        ligatures,
        outline,
        shadow,
        emboss,
        engrave,
        text_effects,
        lang,
        no_proof,
        rtl,
        cs,
        font_cs,
        font_ea,
        font_ea_theme,
        size_cs,
        bold_cs,
        italic_cs,
        lang_bidi,
        lang_ea,
        east_asian_layout,
        link: _,
        ins: _,
        del: _,
        fmt_change: _,
    } = a;
    *style == b.style
        && *font == b.font
        && *sym_font == b.sym_font
        && *size == b.size
        && *bold == b.bold
        && *italic == b.italic
        && *underline == b.underline
        && *underline_color == b.underline_color
        && *strike == b.strike
        && *double_strike == b.double_strike
        && *color == b.color
        && *highlight == b.highlight
        && *shading == b.shading
        && *border == b.border
        && *vert_align == b.vert_align
        && *caps == b.caps
        && *small_caps == b.small_caps
        && *hidden == b.hidden
        && *web_hidden == b.web_hidden
        && *snap_to_grid == b.snap_to_grid
        && *spacing == b.spacing
        && *scale == b.scale
        && *position == b.position
        && *kern == b.kern
        && *emphasis == b.emphasis
        && *ligatures == b.ligatures
        && *outline == b.outline
        && *shadow == b.shadow
        && *emboss == b.emboss
        && *engrave == b.engrave
        && *text_effects == b.text_effects
        && *lang == b.lang
        && *no_proof == b.no_proof
        && *rtl == b.rtl
        && *cs == b.cs
        && *font_cs == b.font_cs
        && *font_ea == b.font_ea
        && *font_ea_theme == b.font_ea_theme
        && *size_cs == b.size_cs
        && *bold_cs == b.bold_cs
        && *italic_cs == b.italic_cs
        && *lang_bidi == b.lang_bidi
        && *lang_ea == b.lang_ea
        && *east_asian_layout == b.east_asian_layout
}

/// Coalesced formatting signature for a paragraph in normalized coordinates, derived directly from
/// a [`NormalizedPara`] so length-changing / contextual case folds (`"ẞ"` -> `"ß"`, `"ΟΣ"` -> `"ος"`)
/// and uniform collapsed whitespace (`"A B"` <-> `"A  B"`) compare equal while mixed-formatting
/// whitespace (`"A  B"` bold 2nd space) and distinct edge whitespace stay distinguishable.
fn para_fmt_key_from_norm(p: &Paragraph, np: &NormalizedPara) -> ParaFmtKey {
    fn push_uniform<'a>(runs: &mut Vec<FmtSegment>, last_src: &mut Option<&'a CharProps>, len: usize, props: &'a CharProps) {
        if len == 0 {
            return;
        }
        if let Some(FmtSegment::Uniform(prev_len, prev_fmt)) = runs.last_mut()
            && (last_src.is_some_and(|src| std::ptr::eq(src, props)) || char_props_formatting_eq(prev_fmt, props))
        {
            *prev_len = prev_len.saturating_add(len);
            *last_src = Some(props);
            return;
        }
        #[cfg(test)]
        bump_char_props_materialized(1);
        runs.push(FmtSegment::Uniform(len, Box::new(props.formatting())));
        *last_src = Some(props);
    }

    fn coalesced_raw_refs<'a>(side: &mut SideProps<'a>, range: std::ops::Range<usize>) -> Vec<(usize, &'a CharProps)> {
        let mut out: Vec<(usize, &'a CharProps)> = Vec::new();
        side.for_each_slice(range, |sub, props| {
            if let Some((prev_len, prev_props)) = out.last_mut()
                && char_props_formatting_eq(prev_props, props)
            {
                *prev_len = prev_len.saturating_add(sub.len());
            } else {
                out.push((sub.len(), props));
            }
        });
        out
    }

    let mut side = SideProps::new(p);
    let mut runs: Vec<FmtSegment> = Vec::new();
    let mut last_uniform_src: Option<&CharProps> = None;

    let materialize_raw_runs = |refs: Vec<(usize, &CharProps)>| -> Vec<(usize, CharProps)> {
        refs.into_iter()
            .map(|(len, props)| {
                #[cfg(test)]
                bump_char_props_materialized(1);
                (len, props.formatting())
            })
            .collect()
    };

    for (span_idx, span) in np.spans.iter().enumerate() {
        match &span.kind {
            NormSpanKind::Verbatim | NormSpanKind::Object(_) => {
                for (len, props) in coalesced_raw_refs(&mut side, span.raw.clone()) {
                    push_uniform(&mut runs, &mut last_uniform_src, len, props);
                }
            }
            NormSpanKind::Scalar => {
                let props = side.run_props(span.raw.start);
                push_uniform(&mut runs, &mut last_uniform_src, span.norm.len(), props);
            }
            NormSpanKind::Whitespace => {
                let raw_refs = coalesced_raw_refs(&mut side, span.raw.clone());
                if !span.norm.is_empty() {
                    if raw_refs.len() == 1 {
                        if let Some((_, props)) = raw_refs.into_iter().next() {
                            push_uniform(&mut runs, &mut last_uniform_src, span.norm.len(), props);
                        }
                    } else if !raw_refs.is_empty() {
                        runs.push(FmtSegment::SplitWhitespace { norm_len: span.norm.len(), raw_runs: materialize_raw_runs(raw_refs) });
                        last_uniform_src = None;
                    }
                } else {
                    let adj_props = if span_idx == 0 {
                        np.spans.get(1).map(|next| side.run_props_at(next.raw.start)).unwrap_or(&p.mark)
                    } else {
                        np.spans.get(span_idx - 1).map(|prev| side.run_props_at(prev.raw.end.saturating_sub(1))).unwrap_or(&p.mark)
                    };
                    if raw_refs.len() == 1 {
                        if let Some((_, props)) = raw_refs.into_iter().next()
                            && !char_props_formatting_eq(props, adj_props)
                        {
                            #[cfg(test)]
                            bump_char_props_materialized(1);
                            runs.push(FmtSegment::EdgeWhitespace { raw_runs: vec![(0, props.formatting())] });
                            last_uniform_src = None;
                        }
                    } else if raw_refs.len() > 1 {
                        runs.push(FmtSegment::EdgeWhitespace { raw_runs: materialize_raw_runs(raw_refs) });
                        last_uniform_src = None;
                    }
                }
            }
            NormSpanKind::Expanded { .. } => {
                let props = side.run_props(span.raw.start);
                push_uniform(&mut runs, &mut last_uniform_src, span.norm.len(), props);
            }
        }
    }
    ParaFmtKey { props: p.props.formatting(), mark: p.mark.formatting(), runs }
}

/// Projects hyperlink targets onto the same normalized spans as the textbox paragraph key.
fn para_link_key_from_norm<'a>(p: &'a Paragraph, np: &NormalizedPara) -> Option<Box<ParaLinkKey>> {
    fn push_text(links: &mut Vec<LinkSegment>, range: std::ops::Range<usize>, target: Option<usize>) {
        if let Some(target) = target {
            if let Some(LinkSegment::Text(prev, prev_target)) = links.last_mut()
                && prev.end == range.start
                && *prev_target == target
            {
                prev.end = range.end;
            } else {
                links.push(LinkSegment::Text(range, target));
            }
        }
    }

    let mut key = ParaLinkKey::default();
    let mut target_ids = HashMap::new();
    let mut last_target = None;
    let mut intern = |target: &'a str| {
        // A single run may cover many normalized spans. Reuse its index without hashing again.
        if let Some((prev, id)) = last_target
            && std::ptr::eq(prev, target)
        {
            return id;
        }
        let id = *target_ids.entry(target).or_insert_with(|| {
            let id = key.targets.len();
            key.targets.push(str::to_owned(target));
            id
        });
        last_target = Some((target, id));
        id
    };

    let mut side = SideProps::new(p);
    let mut whitespace_runs: Vec<(usize, Option<&str>)> = Vec::new();
    for (idx, span) in np.spans.iter().enumerate() {
        match &span.kind {
            NormSpanKind::Verbatim => {
                side.for_each_slice(span.raw.clone(), |sub, props| {
                    let start = span.norm.start + (sub.start - span.raw.start);
                    push_text(&mut key.segments, start..start + sub.len(), props.link.as_deref().map(&mut intern));
                });
            }
            NormSpanKind::Scalar => {
                push_text(&mut key.segments, span.norm.clone(), side.run_props(span.raw.start).link.as_deref().map(&mut intern));
            }
            NormSpanKind::Object(_) => {
                if let Some(target) = side.run_props(span.raw.start).link.as_deref() {
                    key.segments.push(LinkSegment::Object(span.norm.start, intern(target)));
                }
            }
            NormSpanKind::Whitespace => {
                whitespace_runs.clear();
                side.for_each_slice(span.raw.clone(), |sub, props| {
                    let target = props.link.as_deref();
                    if let Some((len, prev)) = whitespace_runs.last_mut()
                        && *prev == target
                    {
                        *len += sub.len();
                    } else {
                        whitespace_runs.push((sub.len(), target));
                    }
                });
                if let [(_, target)] = whitespace_runs.as_slice() {
                    if !span.norm.is_empty() {
                        push_text(&mut key.segments, span.norm.clone(), target.map(&mut intern));
                        continue;
                    }
                    let adjacent = if idx == 0 {
                        np.spans.get(1).map(|next| side.run_props_at(next.raw.start))
                    } else {
                        Some(side.run_props_at(np.spans[idx - 1].raw.end - 1))
                    };
                    if *target == adjacent.unwrap_or(&p.mark).link.as_deref() {
                        continue;
                    }
                    whitespace_runs[0].0 = 0;
                }
                key.segments.push(LinkSegment::Whitespace {
                    offset: span.norm.start,
                    raw_runs: whitespace_runs.iter().map(|&(len, target)| (len, target.map(&mut intern))).collect(),
                });
            }
            NormSpanKind::Expanded { .. } => {} // `ParaKey` normalization never expands objects.
        }
    }
    (!key.segments.is_empty()).then(|| Box::new(key))
}

/// Mode controlling how [`NormalizedPara::build`] handles inline object (`OBJ`) markers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NormMode {
    /// Operates on `p.text`, preserving every `OBJ` as [`NormSpanKind::Object`] (or `Verbatim`
    /// for a broken marker with no object) so object positions stay explicit in `norm`.
    ParaKey,
    /// Expands text-bearing inline objects (`Field`, `Equation`, `Ruby`, `PositionalTab`, `Opaque`)
    /// and broken `OBJ` markers (`U+FFFD`) inline into [`NormSpanKind::Expanded`] spans while
    /// keeping empty-text inline objects as [`NormSpanKind::Object`].
    WordDiff,
}

/// Sub-span kind inside an expanded text-bearing inline object.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ExpandedSubKind {
    Verbatim,
    Scalar,
    Whitespace,
}

/// One normalized slice inside a [`NormSpanKind::Expanded`] inline object.
#[derive(Debug, PartialEq, Eq)]
struct ExpandedSubSpan {
    /// Original expanded text slice (from `o.plain_text()` or `"\u{FFFD}"`).
    text: String,
    /// Normalized UTF-8 byte range inside [`NormalizedPara::norm`].
    norm: std::ops::Range<usize>,
    kind: ExpandedSubKind,
}

#[derive(Debug, PartialEq, Eq)]
enum NormSpanKind {
    /// 1-to-1 UTF-8 byte copy (`raw.len() == norm.len()`).
    Verbatim,
    /// Single-scalar contextual case fold (`raw` is one char; `norm` is its contextual
    /// `to_lowercase()` bytes).
    Scalar,
    /// Contiguous `char::is_whitespace()` run in `p.text` (only emitted when `white_space == false`).
    /// Interior runs have `norm` covering `" "` (1 byte); leading/trailing trimmed runs (or
    /// continuations across an expanded-object boundary) have an empty range `pos..pos` in `norm`.
    Whitespace,
    /// An empty-text inline object (`OBJ` at `raw`, `OBJ` at `norm` so `OBJ` stays an explicit
    /// boundary in key, object-position, formatting, and token alignment).
    Object(usize),
    /// A text-bearing inline object (`Field`, `Equation`, `Ruby`, `PositionalTab`, `Opaque`) or
    /// broken marker (`U+FFFD`) at `raw = marker.start..marker.end`. Only produced in
    /// [`NormMode::WordDiff`].
    Expanded { sub_spans: Vec<ExpandedSubSpan> },
}

#[derive(Debug, PartialEq, Eq)]
struct NormSpan {
    /// UTF-8 byte range in `Paragraph::text`. Strictly partitions `0..p.text.len()` with non-empty
    /// ranges and zero gaps or overlaps.
    raw: std::ops::Range<usize>,
    /// UTF-8 byte range in [`NormalizedPara::norm`]. Contiguously partitions `0..norm.len()` in
    /// non-decreasing order.
    norm: std::ops::Range<usize>,
    kind: NormSpanKind,
}

/// Shared contextual normalization of a [`Paragraph`], consumed by `KeyBuilder`, `same_objects`,
/// `compare_normalized_formatting`, tokenization, and `word_diff`.
struct NormalizedPara {
    norm: String,
    spans: Vec<NormSpan>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FlatSpanKind {
    Verbatim,
    Scalar,
    Whitespace,
    Object(usize),
}

struct FlatSpan {
    raw: std::ops::Range<usize>,
    norm: std::ops::Range<usize>,
    kind: FlatSpanKind,
}

fn push_flat_span(spans: &mut Vec<FlatSpan>, span: FlatSpan) {
    if span.raw.is_empty() {
        return;
    }
    if span.kind == FlatSpanKind::Verbatim
        && let Some(prev) = spans.last_mut()
        && prev.kind == FlatSpanKind::Verbatim
        && prev.raw.end == span.raw.start
        && prev.norm.end == span.norm.start
    {
        prev.raw.end = span.raw.end;
        prev.norm.end = span.norm.end;
        return;
    }
    spans.push(span);
}

fn emit_norm_segment<const TRACK_SPANS: bool>(raw: &str, case: bool, out: &mut String, spans: &mut Vec<FlatSpan>, seg_start: usize, seg_end: usize) {
    if seg_start >= seg_end {
        return;
    }
    let seg = &raw[seg_start..seg_end];
    let seg_norm_start = out.len();
    if case {
        out.push_str(seg);
        if TRACK_SPANS {
            push_flat_span(spans, FlatSpan { raw: seg_start..seg_end, norm: seg_norm_start..out.len(), kind: FlatSpanKind::Verbatim });
        }
        return;
    }
    let lower = seg.to_lowercase();
    let seg_norm_end = seg_norm_start.saturating_add(lower.len());
    out.push_str(&lower);
    if !TRACK_SPANS {
        return;
    }
    let mut norm_off = seg_norm_start;
    for (rel_idx, ch) in seg.char_indices() {
        let raw_start = seg_start + rel_idx;
        let raw_end = raw_start + ch.len_utf8();
        let norm_len = if ch == 'Σ' && out.get(norm_off..).is_some_and(|rest| rest.starts_with('ς')) {
            'ς'.len_utf8()
        } else {
            ch.to_lowercase().map(char::len_utf8).sum()
        };
        let next_off = norm_off.saturating_add(norm_len).min(seg_norm_end);
        let kind = if out.get(norm_off..next_off) == Some(&raw[raw_start..raw_end]) { FlatSpanKind::Verbatim } else { FlatSpanKind::Scalar };
        push_flat_span(spans, FlatSpan { raw: raw_start..raw_end, norm: norm_off..next_off, kind });
        norm_off = next_off;
    }
    if norm_off < seg_norm_end
        && let Some(last) = spans.last_mut()
    {
        last.norm.end = seg_norm_end;
    }
}

/// Core contextual text normalizer. When `TRACK_SPANS` is `true`, produces a strict partition of
/// `0..raw.len()` and `0..out.len()` in `spans`; `obj_offsets` lists sorted `(byte_off, obj_idx)`
/// positions of `OBJ` markers in `raw` that should be emitted as [`FlatSpanKind::Object`].
fn normalize_str_spans<const TRACK_SPANS: bool>(raw: &str, case: bool, white_space: bool, obj_offsets: &[(usize, usize)]) -> (String, Vec<FlatSpan>) {
    if case && white_space && obj_offsets.is_empty() {
        let out = raw.to_string();
        let spans = if TRACK_SPANS && !raw.is_empty() {
            vec![FlatSpan { raw: 0..raw.len(), norm: 0..out.len(), kind: FlatSpanKind::Verbatim }]
        } else {
            Vec::new()
        };
        return (out, spans);
    }

    let mut out = String::with_capacity(raw.len());
    let mut spans = Vec::new();

    if white_space {
        let mut pos = 0usize;
        for &(obj_off, obj_idx) in obj_offsets {
            if pos < obj_off {
                emit_norm_segment::<TRACK_SPANS>(raw, case, &mut out, &mut spans, pos, obj_off);
            }
            let obj_end = obj_off.saturating_add(OBJ.len_utf8()).min(raw.len());
            let norm_start = out.len();
            out.push(OBJ);
            if TRACK_SPANS {
                spans.push(FlatSpan { raw: obj_off..obj_end, norm: norm_start..out.len(), kind: FlatSpanKind::Object(obj_idx) });
            }
            pos = obj_end;
        }
        if pos < raw.len() {
            emit_norm_segment::<TRACK_SPANS>(raw, case, &mut out, &mut spans, pos, raw.len());
        }
        return (out, spans);
    }

    let mut obj_iter = obj_offsets.iter().copied().peekable();
    let mut seg_start: Option<usize> = None;
    let mut pending_ws: Option<(usize, usize)> = None;
    let mut seen_non_ws = false;

    for (byte_idx, ch) in raw.char_indices() {
        let char_end = byte_idx + ch.len_utf8();
        if let Some((_, obj_idx)) = obj_iter.next_if(|&(off, _)| off == byte_idx) {
            if let Some(start) = seg_start.take() {
                emit_norm_segment::<TRACK_SPANS>(raw, case, &mut out, &mut spans, start, byte_idx);
            }
            if let Some((ws_start, ws_end)) = pending_ws.take() {
                let norm_start = out.len();
                if seen_non_ws {
                    out.push(' ');
                }
                if TRACK_SPANS {
                    spans.push(FlatSpan { raw: ws_start..ws_end, norm: norm_start..out.len(), kind: FlatSpanKind::Whitespace });
                }
            }
            seen_non_ws = true;
            let norm_start = out.len();
            out.push(OBJ);
            if TRACK_SPANS {
                spans.push(FlatSpan { raw: byte_idx..char_end, norm: norm_start..out.len(), kind: FlatSpanKind::Object(obj_idx) });
            }
        } else if ch.is_whitespace() {
            if let Some(start) = seg_start.take() {
                emit_norm_segment::<TRACK_SPANS>(raw, case, &mut out, &mut spans, start, byte_idx);
            }
            pending_ws = match pending_ws {
                Some((ws_start, _)) => Some((ws_start, char_end)),
                None => Some((byte_idx, char_end)),
            };
        } else {
            if let Some((ws_start, ws_end)) = pending_ws.take() {
                let norm_start = out.len();
                if seen_non_ws {
                    out.push(' ');
                }
                if TRACK_SPANS {
                    spans.push(FlatSpan { raw: ws_start..ws_end, norm: norm_start..out.len(), kind: FlatSpanKind::Whitespace });
                }
            }
            seen_non_ws = true;
            if seg_start.is_none() {
                seg_start = Some(byte_idx);
            }
        }
    }
    if let Some(start) = seg_start {
        emit_norm_segment::<TRACK_SPANS>(raw, case, &mut out, &mut spans, start, raw.len());
    }
    if let Some((ws_start, ws_end)) = pending_ws
        && TRACK_SPANS
    {
        let norm_pos = out.len();
        spans.push(FlatSpan { raw: ws_start..ws_end, norm: norm_pos..norm_pos, kind: FlatSpanKind::Whitespace });
    }
    (out, spans)
}

enum FlatSeg {
    Source { flat: std::ops::Range<usize>, raw: std::ops::Range<usize> },
    Object { flat: std::ops::Range<usize>, raw: std::ops::Range<usize>, obj_idx: usize },
    Expanded { flat: std::ops::Range<usize>, raw: std::ops::Range<usize> },
}

impl FlatSeg {
    fn flat_end(&self) -> usize {
        match self {
            FlatSeg::Source { flat, .. } | FlatSeg::Object { flat, .. } | FlatSeg::Expanded { flat, .. } => flat.end,
        }
    }
}

impl NormalizedPara {
    fn build(p: &Paragraph, case: bool, white_space: bool, mode: NormMode) -> Self {
        let mut has_expanded = false;
        let mut obj_offsets: Vec<(usize, usize)> = Vec::new();
        if !p.objects.is_empty() || p.text.contains(OBJ) {
            let mut obj_idx = 0usize;
            for (byte_idx, ch) in p.text.char_indices() {
                if ch != OBJ {
                    continue;
                }
                match (mode, p.objects.get(obj_idx)) {
                    (NormMode::ParaKey, Some(_)) => {
                        obj_offsets.push((byte_idx, obj_idx));
                    }
                    (NormMode::WordDiff, Some(o)) if o.plain_text().is_empty() => {
                        obj_offsets.push((byte_idx, obj_idx));
                    }
                    (NormMode::WordDiff, _) => {
                        has_expanded = true;
                    }
                    (NormMode::ParaKey, None) => {}
                }
                obj_idx = obj_idx.saturating_add(1);
            }
        }

        if !has_expanded {
            let (norm, flat_spans) = normalize_str_spans::<true>(&p.text, case, white_space, &obj_offsets);
            let spans = flat_spans
                .into_iter()
                .map(|fs| NormSpan {
                    raw: fs.raw,
                    norm: fs.norm,
                    kind: match fs.kind {
                        FlatSpanKind::Verbatim => NormSpanKind::Verbatim,
                        FlatSpanKind::Scalar => NormSpanKind::Scalar,
                        FlatSpanKind::Whitespace => NormSpanKind::Whitespace,
                        FlatSpanKind::Object(idx) => NormSpanKind::Object(idx),
                    },
                })
                .collect();
            let np = Self { norm, spans };
            np.debug_check_invariants(p);
            return np;
        }

        // WordDiff mode with at least one text-bearing or broken OBJ: build a flat logical stream
        // so contextual case folding and whitespace collapsing behave identically across expanded
        // inline-object boundaries, then project the produced spans back onto Source/Object/Expanded.
        let mut flat = String::with_capacity(p.text.len());
        let mut segs: Vec<FlatSeg> = Vec::new();
        let mut flat_obj_offsets: Vec<(usize, usize)> = Vec::new();
        let mut raw_cursor = 0usize;
        let mut obj_idx = 0usize;

        for (byte_idx, ch) in p.text.char_indices() {
            if ch != OBJ {
                continue;
            }
            if raw_cursor < byte_idx {
                let f_start = flat.len();
                flat.push_str(&p.text[raw_cursor..byte_idx]);
                segs.push(FlatSeg::Source { flat: f_start..flat.len(), raw: raw_cursor..byte_idx });
            }
            let marker_end = byte_idx + OBJ.len_utf8();
            let f_start = flat.len();
            match p.objects.get(obj_idx) {
                Some(o) if o.plain_text().is_empty() => {
                    flat_obj_offsets.push((f_start, obj_idx));
                    flat.push(OBJ);
                    segs.push(FlatSeg::Object { flat: f_start..flat.len(), raw: byte_idx..marker_end, obj_idx });
                }
                Some(o) => {
                    flat.push_str(o.plain_text());
                    segs.push(FlatSeg::Expanded { flat: f_start..flat.len(), raw: byte_idx..marker_end });
                }
                None => {
                    log::warn!("compare: an object marker without its object");
                    flat.push(char::REPLACEMENT_CHARACTER);
                    segs.push(FlatSeg::Expanded { flat: f_start..flat.len(), raw: byte_idx..marker_end });
                }
            }
            obj_idx = obj_idx.saturating_add(1);
            raw_cursor = marker_end;
        }
        if raw_cursor < p.text.len() {
            let f_start = flat.len();
            flat.push_str(&p.text[raw_cursor..]);
            segs.push(FlatSeg::Source { flat: f_start..flat.len(), raw: raw_cursor..p.text.len() });
        }

        let (norm, flat_spans) = normalize_str_spans::<true>(&flat, case, white_space, &flat_obj_offsets);
        let mut spans: Vec<NormSpan> = Vec::with_capacity(flat_spans.len());
        let mut seg_idx = 0usize;

        for fs in flat_spans {
            while seg_idx < segs.len() && segs[seg_idx].flat_end() <= fs.raw.start {
                seg_idx += 1;
            }
            let mut pos = fs.raw.start;
            let mut ws_norm_emitted = false;
            while pos < fs.raw.end && seg_idx < segs.len() {
                let seg = &segs[seg_idx];
                let seg_end = fs.raw.end.min(seg.flat_end());
                let piece_norm = match fs.kind {
                    FlatSpanKind::Verbatim => {
                        let off = pos - fs.raw.start;
                        (fs.norm.start + off)..(fs.norm.start + off + (seg_end - pos))
                    }
                    FlatSpanKind::Scalar | FlatSpanKind::Object(_) => fs.norm.clone(),
                    FlatSpanKind::Whitespace => {
                        if !ws_norm_emitted {
                            ws_norm_emitted = true;
                            fs.norm.clone()
                        } else {
                            fs.norm.end..fs.norm.end
                        }
                    }
                };
                match seg {
                    FlatSeg::Source { flat: sf, raw: sr } => {
                        let raw_start = sr.start + (pos - sf.start);
                        let raw_end = raw_start + (seg_end - pos);
                        let kind = match fs.kind {
                            FlatSpanKind::Verbatim => NormSpanKind::Verbatim,
                            FlatSpanKind::Scalar => NormSpanKind::Scalar,
                            FlatSpanKind::Whitespace => NormSpanKind::Whitespace,
                            FlatSpanKind::Object(idx) => NormSpanKind::Object(idx),
                        };
                        if matches!(kind, NormSpanKind::Verbatim)
                            && let Some(prev) = spans.last_mut()
                            && matches!(prev.kind, NormSpanKind::Verbatim)
                            && prev.raw.end == raw_start
                            && prev.norm.end == piece_norm.start
                        {
                            prev.raw.end = raw_end;
                            prev.norm.end = piece_norm.end;
                        } else {
                            spans.push(NormSpan { raw: raw_start..raw_end, norm: piece_norm, kind });
                        }
                    }
                    FlatSeg::Object { raw: sr, obj_idx, .. } => {
                        spans.push(NormSpan { raw: sr.clone(), norm: piece_norm, kind: NormSpanKind::Object(*obj_idx) });
                    }
                    FlatSeg::Expanded { raw: sr, .. } => {
                        let sub_kind = match fs.kind {
                            FlatSpanKind::Verbatim | FlatSpanKind::Object(_) => ExpandedSubKind::Verbatim,
                            FlatSpanKind::Scalar => ExpandedSubKind::Scalar,
                            FlatSpanKind::Whitespace => ExpandedSubKind::Whitespace,
                        };
                        let sub = ExpandedSubSpan { text: flat[pos..seg_end].to_string(), norm: piece_norm.clone(), kind: sub_kind };
                        if let Some(NormSpan { raw, norm: span_norm, kind: NormSpanKind::Expanded { sub_spans } }) = spans.last_mut()
                            && *raw == *sr
                        {
                            span_norm.end = sub.norm.end;
                            sub_spans.push(sub);
                        } else {
                            spans.push(NormSpan { raw: sr.clone(), norm: piece_norm, kind: NormSpanKind::Expanded { sub_spans: vec![sub] } });
                        }
                    }
                }
                pos = seg_end;
                if pos == seg.flat_end() {
                    seg_idx += 1;
                }
            }
        }

        let np = Self { norm, spans };
        np.debug_check_invariants(p);
        np
    }

    fn debug_check_invariants(&self, p: &Paragraph) {
        if cfg!(debug_assertions) {
            let mut raw_pos = 0usize;
            let mut norm_pos = 0usize;
            for s in &self.spans {
                debug_assert!(s.raw.start == raw_pos && s.raw.start < s.raw.end, "NormalizedPara raw partition violated");
                debug_assert!(s.norm.start == norm_pos && s.norm.start <= s.norm.end, "NormalizedPara norm partition violated");
                if let NormSpanKind::Expanded { sub_spans } = &s.kind {
                    let mut sub_pos = s.norm.start;
                    for sub in sub_spans {
                        debug_assert!(sub.norm.start == sub_pos && sub.norm.start <= sub.norm.end, "Expanded sub_spans norm partition violated");
                        sub_pos = sub.norm.end;
                    }
                    debug_assert_eq!(sub_pos, s.norm.end, "Expanded sub_spans must cover span.norm");
                }
                raw_pos = s.raw.end;
                norm_pos = s.norm.end;
            }
            debug_assert_eq!(raw_pos, p.text.len(), "NormalizedPara raw spans must cover p.text");
            debug_assert_eq!(norm_pos, self.norm.len(), "NormalizedPara norm spans must cover np.norm");
        }
    }
}

/// Returned when a many-to-one normalization fold (e.g. `i` + bold `U+0307` -> single scalar `İ`,
/// mixed-formatting collapsed whitespace `"  "` -> `" "`, or distinct formatting on removed edge
/// whitespace) cannot be represented losslessly via `w:rPrChange` on `new`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FormatConflict;

#[derive(Clone, Copy)]
enum AtomSource {
    /// Byte range `[start..end)` in `Paragraph::text`.
    Raw(usize, usize),
    /// Expanded inline object at `marker_off` (uniform props across `text`).
    Expanded { marker_off: usize },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AlignAtomKind {
    Verbatim,
    Scalar,
    Whitespace,
}

struct AlignAtom<'a> {
    text: &'a str,
    source: AtomSource,
    rel_norm: std::ops::Range<usize>,
    kind: AlignAtomKind,
}

fn atom_first_props<'a>(runs: &SideProps<'a>, atom: &AlignAtom<'_>) -> &'a CharProps {
    match atom.source {
        AtomSource::Raw(start, _) => runs.run_props_at(start),
        AtomSource::Expanded { marker_off } => runs.run_props_at(marker_off),
    }
}

fn atom_last_props<'a>(runs: &SideProps<'a>, atom: &AlignAtom<'_>) -> &'a CharProps {
    match atom.source {
        AtomSource::Raw(start, end) => runs.run_props_at(end.saturating_sub(1).max(start)),
        AtomSource::Expanded { marker_off } => runs.run_props_at(marker_off),
    }
}

fn for_each_atom_slice<'a, 'b>(
    runs: &mut SideProps<'b>,
    atom: &AlignAtom<'a>,
    sub: std::ops::Range<usize>,
    mut f: impl FnMut(Option<std::ops::Range<usize>>, &'a str, &'b CharProps),
) {
    if sub.start >= sub.end {
        return;
    }
    match atom.source {
        AtomSource::Raw(start, _) => {
            let abs = (start + sub.start)..(start + sub.end);
            runs.for_each_slice(abs, |r, props| {
                let rel_start = r.start - start;
                let rel_end = r.end - start;
                f(Some(r), &atom.text[rel_start..rel_end], props);
            });
        }
        AtomSource::Expanded { marker_off } => {
            let props = runs.run_props(marker_off);
            f(None, &atom.text[sub], props);
        }
    }
}

fn collect_atom_slices<'a, 'b>(
    runs: &mut SideProps<'b>,
    atom: &AlignAtom<'a>,
    sub: std::ops::Range<usize>,
) -> Vec<(Option<std::ops::Range<usize>>, &'a str, &'b CharProps)> {
    let mut out = Vec::new();
    for_each_atom_slice(runs, atom, sub, |raw, text, props| out.push((raw, text, props)));
    out
}

fn all_boundaries_valid_in(slices_a: &[(Option<std::ops::Range<usize>>, &str, &CharProps)], dst_text: &str) -> bool {
    let mut pos = 0usize;
    for (_, text_a, _) in slices_a {
        pos = pos.saturating_add(text_a.len());
        if !dst_text.is_char_boundary(pos) {
            return false;
        }
    }
    pos == dst_text.len()
}

fn align_equal_len_slices<'a, 'b, 'c>(
    slices_a: &[(Option<std::ops::Range<usize>>, &str, &'a CharProps)],
    slices_b: &[(Option<std::ops::Range<usize>>, &'c str, &'b CharProps)],
    emit: &mut impl FnMut(Option<std::ops::Range<usize>>, &'c str, &'a CharProps, &'b CharProps),
) {
    let (mut ia, mut off_a) = (0usize, 0usize);
    let (mut ib, mut off_b) = (0usize, 0usize);
    while ia < slices_a.len() && ib < slices_b.len() {
        let (_, text_a, props_a) = &slices_a[ia];
        let (raw_b, text_b, props_b) = &slices_b[ib];
        let rem_a = text_a.len().saturating_sub(off_a);
        let rem_b = text_b.len().saturating_sub(off_b);
        let step = rem_a.min(rem_b);
        if step > 0 {
            let sub_raw_b = raw_b.as_ref().map(|r| (r.start + off_b)..(r.start + off_b + step));
            emit(sub_raw_b, &text_b[off_b..off_b + step], props_a, props_b);
        }
        off_a += step;
        off_b += step;
        if off_a >= text_a.len() {
            ia += 1;
            off_a = 0;
        }
        if off_b >= text_b.len() {
            ib += 1;
            off_b = 0;
        }
    }
}

fn align_equal_len_atoms<'a, 'b, 'c>(
    old_runs: &mut SideProps<'a>,
    sa: &AlignAtom<'_>,
    sub_a: std::ops::Range<usize>,
    new_runs: &mut SideProps<'b>,
    sb: &AlignAtom<'c>,
    sub_b: std::ops::Range<usize>,
    emit: &mut impl FnMut(Option<std::ops::Range<usize>>, &'c str, &'a CharProps, &'b CharProps),
) {
    let slices_a = collect_atom_slices(old_runs, sa, sub_a);
    let slices_b = collect_atom_slices(new_runs, sb, sub_b);
    align_equal_len_slices(&slices_a, &slices_b, emit);
}

fn align_whitespace_atoms<'a, 'b, 'c>(
    old_runs: &mut SideProps<'a>,
    old_mark: &'a CharProps,
    sa: &AlignAtom<'_>,
    new_runs: &mut SideProps<'b>,
    sb: &AlignAtom<'c>,
    conflict: &impl Fn(&CharProps, &CharProps) -> bool,
    emit: &mut impl FnMut(Option<std::ops::Range<usize>>, &'c str, &'a CharProps, &'b CharProps),
) -> Result<(), FormatConflict> {
    let old_slices = collect_atom_slices(old_runs, sa, 0..sa.text.len());
    if sa.text.len() == sb.text.len() && all_boundaries_valid_in(&old_slices, sb.text) {
        let new_slices = collect_atom_slices(new_runs, sb, 0..sb.text.len());
        align_equal_len_slices(&old_slices, &new_slices, emit);
        return Ok(());
    }
    let first_props = old_slices.first().map(|s| s.2).unwrap_or(old_mark);
    if old_slices.iter().skip(1).any(|(_, _, props)| conflict(first_props, props)) {
        return Err(FormatConflict);
    }
    for_each_atom_slice(new_runs, sb, 0..sb.text.len(), |new_raw, new_text, new_props| {
        emit(new_raw, new_text, first_props, new_props);
    });
    Ok(())
}

struct AlignSide<'a, 'b, 'c> {
    runs: &'b mut SideProps<'a>,
    mark: &'a CharProps,
    atoms: &'b [AlignAtom<'c>],
}

/// Two-pointer alignment over two normalized [`AlignAtom`] streams covering identical normalized
/// text. Emits `(new_raw_range, new_slice, old_props, new_props)` with borrowed run references for
/// every slice of `new.atoms` in strictly increasing order, returning `Err(FormatConflict)` when
/// `allow_conflict` is true and a many-to-one collapse cannot preserve multiple `old` formats on
/// an indivisible `new` scalar or collapsed whitespace run.
fn align_atoms<'a, 'b, 'c>(
    old: &mut AlignSide<'a, '_, '_>,
    new: &mut AlignSide<'b, '_, 'c>,
    allow_conflict: bool,
    track_links: bool,
    mut emit: impl FnMut(Option<std::ops::Range<usize>>, &'c str, &'a CharProps, &'b CharProps),
) -> Result<(), FormatConflict> {
    let conflict = |a: &CharProps, b: &CharProps| (allow_conflict && !char_props_formatting_eq(a, b)) || (track_links && a.link != b.link);
    fn adj_props<'s>(runs: &SideProps<'s>, atoms: &[AlignAtom<'_>], idx: usize, mark: &'s CharProps) -> &'s CharProps {
        if idx == 0 {
            atoms.get(1).map(|next| atom_first_props(runs, next)).unwrap_or(mark)
        } else {
            atoms.get(idx - 1).map(|prev| atom_last_props(runs, prev)).unwrap_or(mark)
        }
    }

    let (mut ia, mut ib, mut norm_pos) = (0usize, 0usize, 0usize);
    while ia < old.atoms.len() || ib < new.atoms.len() {
        let a_empty = old.atoms.get(ia).is_some_and(|s| s.rel_norm.is_empty() && s.rel_norm.start == norm_pos);
        let b_empty = new.atoms.get(ib).is_some_and(|s| s.rel_norm.is_empty() && s.rel_norm.start == norm_pos);
        match (a_empty, b_empty) {
            (true, true) => {
                align_whitespace_atoms(old.runs, old.mark, &old.atoms[ia], new.runs, &new.atoms[ib], &conflict, &mut emit)?;
                ia += 1;
                ib += 1;
                continue;
            }
            (true, false) => {
                if allow_conflict || track_links {
                    let adj_a = adj_props(old.runs, old.atoms, ia, old.mark);
                    let mut lost_props = false;
                    for_each_atom_slice(old.runs, &old.atoms[ia], 0..old.atoms[ia].text.len(), |_, _, props| {
                        lost_props |= conflict(props, adj_a);
                    });
                    if lost_props {
                        return Err(FormatConflict);
                    }
                }
                ia += 1;
                continue;
            }
            (false, true) => {
                let adj_b = adj_props(new.runs, new.atoms, ib, new.mark);
                let new_slices = collect_atom_slices(new.runs, &new.atoms[ib], 0..new.atoms[ib].text.len());
                if new_slices.iter().any(|s| conflict(s.2, adj_b)) {
                    return Err(FormatConflict);
                }
                let old_adj = if ia == 0 {
                    old.atoms.first().map(|a0| atom_first_props(old.runs, a0)).unwrap_or(old.mark)
                } else {
                    old.atoms.get(ia - 1).map(|prev| atom_last_props(old.runs, prev)).unwrap_or(old.mark)
                };
                for (new_raw, new_text, new_props) in new_slices {
                    emit(new_raw, new_text, old_adj, new_props);
                }
                ib += 1;
                continue;
            }
            (false, false) => {}
        }

        let (Some(sa), Some(sb)) = (old.atoms.get(ia), new.atoms.get(ib)) else {
            if allow_conflict {
                return Err(FormatConflict);
            }
            break;
        };

        match (sa.kind, sb.kind) {
            (AlignAtomKind::Verbatim, AlignAtomKind::Verbatim) => {
                let step = sa.rel_norm.end.saturating_sub(norm_pos).min(sb.rel_norm.end.saturating_sub(norm_pos));
                if step == 0 {
                    if allow_conflict {
                        return Err(FormatConflict);
                    }
                    break;
                }
                let off_a = norm_pos - sa.rel_norm.start;
                let off_b = norm_pos - sb.rel_norm.start;
                align_equal_len_atoms(old.runs, sa, off_a..off_a + step, new.runs, sb, off_b..off_b + step, &mut emit);
                norm_pos += step;
            }
            (AlignAtomKind::Whitespace, AlignAtomKind::Whitespace) => {
                align_whitespace_atoms(old.runs, old.mark, sa, new.runs, sb, &conflict, &mut emit)?;
                norm_pos = sa.rel_norm.end;
            }
            (_, AlignAtomKind::Scalar) => {
                let target_end = sb.rel_norm.end;
                let mut first_props: Option<&'a CharProps> = None;
                let mut lost_props = false;
                let mut k = ia;
                while k < old.atoms.len() && old.atoms[k].rel_norm.start < target_end {
                    let ak = &old.atoms[k];
                    if !ak.rel_norm.is_empty() {
                        let sub = match ak.kind {
                            AlignAtomKind::Verbatim => {
                                let lo = norm_pos.max(ak.rel_norm.start) - ak.rel_norm.start;
                                let hi = target_end.min(ak.rel_norm.end) - ak.rel_norm.start;
                                lo..hi
                            }
                            AlignAtomKind::Scalar | AlignAtomKind::Whitespace => 0..ak.text.len(),
                        };
                        for_each_atom_slice(old.runs, ak, sub, |_, _, props| match first_props {
                            None => first_props = Some(props),
                            Some(fp) if conflict(fp, props) => {
                                lost_props = true;
                            }
                            Some(_) => {}
                        });
                        if lost_props {
                            return Err(FormatConflict);
                        }
                    }
                    k += 1;
                }
                let old_props = first_props.unwrap_or(old.mark);
                for_each_atom_slice(new.runs, sb, 0..sb.text.len(), |new_raw, new_text, new_props| {
                    emit(new_raw, new_text, old_props, new_props);
                });
                norm_pos = target_end;
            }
            (AlignAtomKind::Scalar, AlignAtomKind::Verbatim) => {
                let old_props = atom_first_props(old.runs, sa);
                let step = sa.rel_norm.end.saturating_sub(norm_pos).min(sb.rel_norm.end.saturating_sub(norm_pos));
                if step == 0 {
                    if allow_conflict {
                        return Err(FormatConflict);
                    }
                    break;
                }
                let off_b = norm_pos - sb.rel_norm.start;
                for_each_atom_slice(new.runs, sb, off_b..off_b + step, |new_raw, new_text, new_props| {
                    emit(new_raw, new_text, old_props, new_props);
                });
                norm_pos += step;
            }
            _ => {
                if allow_conflict {
                    return Err(FormatConflict);
                }
                break;
            }
        }

        while ia < old.atoms.len() && !old.atoms[ia].rel_norm.is_empty() && old.atoms[ia].rel_norm.end <= norm_pos {
            ia += 1;
        }
        while ib < new.atoms.len() && !new.atoms[ib].rel_norm.is_empty() && new.atoms[ib].rel_norm.end <= norm_pos {
            ib += 1;
        }
    }
    Ok(())
}

fn para_spans_to_atoms<'a>(p: &'a Paragraph, np: &NormalizedPara) -> Vec<AlignAtom<'a>> {
    np.spans
        .iter()
        .map(|s| AlignAtom {
            text: &p.text[s.raw.clone()],
            source: AtomSource::Raw(s.raw.start, s.raw.end),
            rel_norm: s.norm.clone(),
            kind: match s.kind {
                NormSpanKind::Verbatim | NormSpanKind::Object(_) | NormSpanKind::Expanded { .. } => AlignAtomKind::Verbatim,
                NormSpanKind::Scalar => AlignAtomKind::Scalar,
                NormSpanKind::Whitespace => AlignAtomKind::Whitespace,
            },
        })
        .collect()
}

/// Applies sorted, non-overlapping `(from, to, old_fmt)` formatting-change spans onto `p.runs` in a
/// single O(R + E) pass so recording many disjoint formatting edits never rebuilds and re-clones
/// the run vector per edit.
fn apply_sorted_fmt_changes(p: &mut Paragraph, fmt_rev: u32, edits: Vec<(usize, usize, CharProps)>) {
    if edits.is_empty() {
        return;
    }
    let mut out = Vec::with_capacity(p.runs.len().saturating_add(edits.len().saturating_mul(2)));
    let mut edit_iter = edits.into_iter().peekable();
    let mut run_start = 0usize;

    for r in p.runs.drain(..) {
        let run_end = run_start.saturating_add(r.len);
        let mut pos = run_start;

        while edit_iter.peek().is_some_and(|(_, to, _)| *to <= run_start) {
            edit_iter.next();
        }

        while pos < run_end {
            let Some(&(e_from, e_to, _)) = edit_iter.peek() else {
                break;
            };
            if e_from >= run_end {
                break;
            }
            if pos < e_from {
                out.push(wordcraft_doc::Run { len: e_from - pos, props: r.props.clone() });
                pos = e_from;
            }
            let seg_end = run_end.min(e_to);
            if seg_end > pos {
                let old_fmt = if e_to <= run_end { edit_iter.next().map(|(_, _, f)| f) } else { edit_iter.peek().map(|(_, _, f)| f.clone()) };
                if let Some(old_fmt) = old_fmt {
                    let mut props = r.props.clone();
                    props.fmt_change = wordcraft_doc::props::PropChange::boxed(fmt_rev, old_fmt);
                    out.push(wordcraft_doc::Run { len: seg_end - pos, props });
                }
                pos = seg_end;
            } else if e_to <= pos {
                edit_iter.next();
            }
        }
        if pos < run_end {
            out.push(wordcraft_doc::Run { len: run_end - pos, props: r.props });
        }
        run_start = run_end;
    }
    p.runs = out;
}

/// Records tracked formatting changes between `old` and `new` using their precomputed
/// [`NormalizedPara`] partitions when their normalized texts match (`np_a.norm == np_b.norm`)
/// even though their raw UTF-8 texts differ. Returns `Err(FormatConflict)` if a many-to-one fold
/// cannot host multiple `old` formats on a single `new` scalar or whitespace run, so the caller
/// can fall back cleanly to reversible `Del + Ins` run slices within the paragraph.
fn compare_normalized_formatting(
    old: &Paragraph,
    np_a: &NormalizedPara,
    new: &mut Paragraph,
    np_b: &NormalizedPara,
    revisions: &mut Vec<wordcraft_doc::Revision>,
    author: &str,
    date: &str,
) -> Result<bool, FormatConflict> {
    if np_a.norm != np_b.norm {
        return Err(FormatConflict);
    }

    let mut run_edits_borrowed: Vec<(usize, usize, &CharProps)> = Vec::new();
    {
        let mut old_runs = SideProps::new(old);
        let mut new_runs = SideProps::new(new);
        let atoms_a = para_spans_to_atoms(old, np_a);
        let atoms_b = para_spans_to_atoms(new, np_b);
        let mut old_side = AlignSide { runs: &mut old_runs, mark: &old.mark, atoms: &atoms_a };
        let mut new_side = AlignSide { runs: &mut new_runs, mark: &new.mark, atoms: &atoms_b };
        let mut last_same: Option<(&CharProps, &CharProps)> = None;
        let mut last_diff: Option<(&CharProps, &CharProps)> = None;

        align_atoms(&mut old_side, &mut new_side, true, false, |new_raw, _slice, old_props, new_props| {
            let Some(range) = new_raw else {
                return;
            };
            if range.start >= range.end {
                return;
            }
            if last_same.is_some_and(|(o, n)| std::ptr::eq(o, old_props) && std::ptr::eq(n, new_props)) {
                return;
            }
            if last_diff.is_some_and(|(o, n)| std::ptr::eq(o, old_props) && std::ptr::eq(n, new_props))
                && let Some((_, prev_to, _)) = run_edits_borrowed.last_mut()
                && *prev_to == range.start
            {
                *prev_to = range.end;
                return;
            }
            if char_props_formatting_eq(old_props, new_props) {
                last_same = Some((old_props, new_props));
                return;
            }
            last_diff = Some((old_props, new_props));
            if let Some((_, prev_to, prev_old)) = run_edits_borrowed.last_mut()
                && *prev_to == range.start
                && char_props_formatting_eq(prev_old, old_props)
            {
                *prev_to = range.end;
            } else {
                run_edits_borrowed.push((range.start, range.end, old_props));
            }
        })?;
    }

    let apply_runs = !run_edits_borrowed.is_empty();
    let mark_diff = !char_props_formatting_eq(&old.mark, &new.mark);
    let old_props = old.props.formatting();
    let props_diff = old_props != new.props.formatting();

    if !apply_runs && !mark_diff && !props_diff {
        return Ok(false);
    }

    let fmt_rev = format_revision(revisions, author, date);

    if apply_runs {
        let run_edits: Vec<(usize, usize, CharProps)> = run_edits_borrowed
            .into_iter()
            .map(|(from, to, old_p)| {
                #[cfg(test)]
                bump_char_props_materialized(1);
                (from, to, old_p.formatting())
            })
            .collect();
        apply_sorted_fmt_changes(new, fmt_rev, run_edits);
    }
    if mark_diff {
        new.mark.fmt_change = wordcraft_doc::props::PropChange::boxed(fmt_rev, old.mark.formatting());
    }
    if props_diff {
        new.props.fmt_change = wordcraft_doc::props::PropChange::boxed(fmt_rev, old_props);
    }
    new.normalize();
    new.touch();
    Ok(true)
}

fn strip_char_revisions(c: &CharProps) -> CharProps {
    CharProps { ins: None, del: None, fmt_change: None, ..c.clone() }
}

/// Appends plain text (stripping any accidental `OBJ` to preserve `Paragraph` invariants) to `p`
/// in amortized O(1), coalescing into `p.runs.last_mut()` when `props` matches. Callers invoke
/// `p.touch()` once after all runs are emitted.
fn append_text(p: &mut Paragraph, s: &str, props: &CharProps) {
    if s.is_empty() {
        return;
    }
    let clean: std::borrow::Cow<'_, str> = if s.contains(OBJ) { s.chars().filter(|c| *c != OBJ).collect::<String>().into() } else { s.into() };
    if clean.is_empty() {
        return;
    }
    p.text.push_str(&clean);
    match p.runs.last_mut() {
        Some(last) if last.props == *props => last.len = last.len.saturating_add(clean.len()),
        _ => p.runs.push(wordcraft_doc::Run { len: clean.len(), props: props.clone() }),
    }
}

/// Appends an inline object to `p` in amortized O(1), coalescing into `p.runs.last_mut()` when
/// `props` matches.
fn append_obj(p: &mut Paragraph, obj: InlineObject, props: &CharProps) {
    p.text.push(OBJ);
    p.objects.push(obj);
    let len = OBJ.len_utf8();
    match p.runs.last_mut() {
        Some(last) if last.props == *props => last.len = last.len.saturating_add(len),
        _ => p.runs.push(wordcraft_doc::Run { len, props: props.clone() }),
    }
}

/// Appends all run slices and inline objects of `src` onto `dst` marked as tracked deletion
/// (`is_ins == false`) or insertion (`is_ins == true`) while preserving per-run formatting and
/// hyperlinks.
fn append_para_marked(dst: &mut Paragraph, src: &Paragraph, is_ins: bool, rev: u32) {
    let mut side = SideProps::new(src);
    let mut obj_idx = 0usize;
    let mut text_start = 0usize;

    let emit_text_range = |dst: &mut Paragraph, side: &mut SideProps<'_>, range: std::ops::Range<usize>| {
        side.for_each_slice(range, |sub, run_props| {
            let mut props = strip_char_revisions(run_props);
            if is_ins {
                props.ins = Some(rev);
            } else {
                props.del = Some(rev);
            }
            append_text(dst, &src.text[sub], &props);
        });
    };

    for (byte_idx, ch) in src.text.char_indices() {
        if ch != OBJ {
            continue;
        }
        if text_start < byte_idx {
            emit_text_range(dst, &mut side, text_start..byte_idx);
        }
        let mut props = strip_char_revisions(side.run_props(byte_idx));
        if is_ins {
            props.ins = Some(rev);
        } else {
            props.del = Some(rev);
        }
        if let Some(obj) = src.objects.get(obj_idx) {
            append_obj(dst, obj.clone(), &props);
        } else {
            append_text(dst, "\u{FFFD}", &props);
        }
        obj_idx = obj_idx.saturating_add(1);
        text_start = byte_idx + OBJ.len_utf8();
    }
    if text_start < src.text.len() {
        emit_text_range(dst, &mut side, text_start..src.text.len());
    }
}

/// Builds a single merged paragraph containing reversible `Del(old) + Ins(new)` run slices when
/// `compare_normalized_formatting` encounters an unrepresentable `FormatConflict`, keeping the
/// edit inside the single paragraph (and single VML shape) with exact Accept/Reject endpoints.
fn para_format_conflict_fallback(doc: &mut Document, a: &Paragraph, b: &Paragraph, ctx: &mut DiffCtx<'_>) -> Paragraph {
    let mut p = Paragraph::new();
    p.props = if ctx.plain_revised && b.props.is_empty() { a.props.formatting() } else { b.props.formatting() };
    p.props.fmt_change = fmt_prop_change(doc, ctx, a.props.formatting(), &p.props);
    p.mark = if ctx.plain_revised { strip_char_revisions(&a.mark) } else { strip_char_revisions(&b.mark) };
    p.mark.fmt_change = fmt_prop_change(doc, ctx, a.mark.formatting(), &p.mark.formatting());
    let (section, _) = merge_matched_section(doc, a, b, ctx);
    p.section = section;
    append_para_marked(&mut p, a, false, ctx.del);
    append_para_marked(&mut p, b, true, ctx.ins);
    p.touch();
    p
}

/// Formatting signature for a table matching what `diff_table` tracks when `formatting` is enabled.
fn table_formatting_key(t: &wordcraft_doc::table::Table) -> TableFmtKey {
    TableFmtKey {
        grid: t.grid.clone(),
        props: strip_table_props(&t.props),
        rows: t.rows.iter().map(|r| (strip_row_props(&r.props), r.cells.iter().map(|c| strip_cell_props(&c.props)).collect())).collect(),
    }
}

/// Normalizes preserved VML shell metadata on `o` (and any group children) for semantic equality
/// checks so XML attribute ordering and equivalent numeric/boolean spellings (e.g. `80pt` vs
/// `80.0pt`, `f` vs `false`) match while real attribute/property changes stay distinct.
fn canonicalize_vml_for_key(o: &mut InlineObject) {
    match o {
        InlineObject::Shape { extra, .. } => {
            if let Some(vml) = &mut extra.vml {
                let (shell_a, shell_b) = vml.shell_key();
                *vml = Arc::new(wordcraft_doc::connector::VmlShape {
                    before_txbx: shell_a.to_string(),
                    after_txbx: shell_b.map(str::to_string),
                    baseline: String::new(),
                    canonical_shell: String::new(),
                });
            }
        }
        InlineObject::Group { children, .. } => {
            for child in children {
                canonicalize_vml_for_key(&mut child.obj);
            }
        }
        _ => {}
    }
}

/// Memoized builder for inline-object comparison keys so shared text box stories in a DAG are
/// expanded at most once per `(story_id, depth)` instead of exponentially per reference path.
struct KeyBuilder {
    track_fmt: bool,
    case: bool,
    white_space: bool,
    parts: std::collections::HashMap<(u32, usize), Arc<PartKey>>,
}

impl KeyBuilder {
    fn new(track_fmt: bool, case: bool, white_space: bool) -> Self {
        Self { track_fmt, case, white_space, parts: std::collections::HashMap::new() }
    }

    fn obj_key(&mut self, parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>, o: &InlineObject) -> ObjKey {
        self.obj_key_inner(parts, o, 0)
    }

    fn obj_key_inner(&mut self, parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>, o: &InlineObject, depth: usize) -> ObjKey {
        let mut clean = o.clone();
        let stories = clean.text_box_slots().into_iter().map(|slot| slot.take().map(|id| self.part_key(parts, id, depth))).collect();
        canonicalize_vml_for_key(&mut clean);
        // A field with a visible result compares by what it shows. A field with no result
        // (such as an index entry) compares by its instruction (#6271).
        if let InlineObject::Field { instr, result, .. } = &mut clean
            && !result.is_empty()
        {
            instr.clear();
        }
        ObjKey { obj: Box::new(clean), stories }
    }

    fn part_key(&mut self, parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>, id: u32, depth: usize) -> Arc<PartKey> {
        if let Some(cached) = self.parts.get(&(id, depth)) {
            return Arc::clone(cached);
        }
        let key = if depth >= wordcraft_doc::MAX_STORY_DEPTH {
            Arc::new(PartKey::Opaque(id))
        } else {
            match parts.get(&id) {
                Some(part) => {
                    let blocks = part.blocks.iter().map(|b| self.block_key(parts, b, depth + 1, 0)).collect();
                    Arc::new(PartKey::Expanded { body: part.body, blocks })
                }
                None => Arc::new(PartKey::Opaque(id)),
            }
        };
        self.parts.insert((id, depth), Arc::clone(&key));
        key
    }

    fn block_key(&mut self, parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>, b: &Block, depth: usize, table_depth: usize) -> BlockKey {
        match b {
            Block::Para(p) => {
                let objects = p.objects.iter().map(|o| self.obj_key_inner(parts, o, depth)).collect();
                let has_links = p.runs.iter().any(|run| run.props.link.is_some());
                if !self.track_fmt && !has_links && p.objects.is_empty() {
                    let text = normalize_str_spans::<false>(&p.text, self.case, self.white_space, &[]).0;
                    return BlockKey::Para { text, objects, fmt: None, links: None };
                }
                let np = NormalizedPara::build(p, self.case, self.white_space, NormMode::ParaKey);
                let fmt = self.track_fmt.then(|| Box::new(para_fmt_key_from_norm(p, &np)));
                let links = if has_links { para_link_key_from_norm(p, &np) } else { None };
                BlockKey::Para { text: np.norm, objects, fmt, links }
            }
            Block::Table(t) if table_depth < wordcraft_doc::table::MAX_TABLE_DEPTH => BlockKey::Table(Box::new(TableBlockKey {
                controls: t.controls.clone(),
                rows: t
                    .rows
                    .iter()
                    .map(|r| TableRowKey {
                        grid_before: r.props.grid_before,
                        grid_after: r.props.grid_after,
                        controls: r.controls.clone(),
                        cells: r
                            .cells
                            .iter()
                            .map(|c| TableCellKey {
                                span: c.span(),
                                vmerge: c.props.vmerge,
                                controls: c.controls.clone(),
                                picture: c.props.picture.clone(),
                                blocks: c.blocks.iter().map(|cb| self.block_key(parts, cb, depth, table_depth + 1)).collect(),
                            })
                            .collect(),
                    })
                    .collect(),
                fmt: self.track_fmt.then(|| table_formatting_key(t)),
            })),
            Block::Table(t) => BlockKey::RawTable(Box::new(t.clone())),
        }
    }
}

/// Whether two paragraphs hold the same objects, as compared, at the same normalized text
/// positions (`ParaKey` mode retains every `OBJ` in `np.norm`, so `np_a.norm == np_b.norm`
/// verifies every inline object position — `NoteRef`, image, shape, bookmark — without
/// re-normalizing prefixes).
fn same_objects(
    parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>,
    opts: &CompareOptions,
    track_fmt: bool,
    a: &Paragraph,
    np_a: &NormalizedPara,
    b: &Paragraph,
    np_b: &NormalizedPara,
) -> bool {
    if a.objects.len() != b.objects.len() {
        return false;
    }
    if np_a.norm != np_b.norm {
        return false;
    }
    if a.objects.is_empty() {
        return true;
    }
    let mut builder = KeyBuilder::new(track_fmt, opts.case, opts.white_space);
    a.objects.iter().zip(&b.objects).all(|(x, y)| x == y || builder.obj_key(parts, x) == builder.obj_key(parts, y))
}

fn push_tok_piece(pieces: &mut Vec<TokPiece>, piece: TokPiece) {
    match (pieces.last_mut(), piece) {
        (Some(TokPiece::Source(prev)), TokPiece::Source(next)) if prev.end == next.start => {
            prev.end = next.end;
        }
        (
            Some(TokPiece::Expanded {
                text: prev_text, marker_off: prev_off, span_idx: prev_span, sub_end: prev_sub_end, end_off: prev_end_off, ..
            }),
            TokPiece::Expanded {
                text: next_text,
                marker_off: next_off,
                span_idx: next_span,
                sub_start: next_sub_start,
                sub_end: next_sub_end,
                first_off: next_first_off,
                end_off: next_end_off,
            },
        ) if *prev_off == next_off
            && *prev_span == next_span
            && ((*prev_sub_end == next_sub_start && prev_end_off.is_none() && next_first_off == 0)
                || (*prev_sub_end == next_sub_start.saturating_add(1) && *prev_end_off == Some(next_first_off))) =>
        {
            prev_text.push_str(&next_text);
            *prev_sub_end = next_sub_end;
            *prev_end_off = next_end_off;
        }
        (_, p) => pieces.push(p),
    }
}

/// Concatenation homomorphism `H(k)` used to verify the Key–Diff Coherence invariant
/// `H(k) == np.norm` (Section 7.3).
fn flatten_keys(keys: &[Key]) -> String {
    let mut out = String::new();
    for k in keys {
        match k {
            Key::Text(s) => out.push_str(s),
            Key::Obj(_) => out.push(OBJ),
        }
    }
    out
}

/// Derives character-level tokens and their verbatim [`NormalizedPara::norm`] slice keys (Section
/// 7.1), never re-lowercasing or trimming.
fn tokens_and_keys_chars<'a>(
    parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>,
    p: &'a Paragraph,
    np: &NormalizedPara,
    builder: &mut KeyBuilder,
) -> (Vec<Tok<'a>>, Vec<Key>) {
    let mut toks: Vec<Tok<'a>> = Vec::new();
    let mut keys: Vec<Key> = Vec::new();
    let mut pending_prefix: Vec<TokPiece> = Vec::new();

    let emit_verbatim = |toks: &mut Vec<Tok<'a>>,
                         keys: &mut Vec<Key>,
                         pending_prefix: &mut Vec<TokPiece>,
                         norm: &std::ops::Range<usize>,
                         make_piece: &dyn Fn(usize, usize) -> TokPiece| {
        for (rel_off, ch) in np.norm[norm.clone()].char_indices() {
            let ch_len = ch.len_utf8();
            let mut pieces = std::mem::take(pending_prefix);
            push_tok_piece(&mut pieces, make_piece(rel_off, rel_off + ch_len));
            let tok_norm = (norm.start + rel_off)..(norm.start + rel_off + ch_len);
            keys.push(Key::Text(np.norm[tok_norm.clone()].to_string()));
            toks.push(Tok::Text { pieces, norm: tok_norm });
        }
    };

    let emit_scalar =
        |toks: &mut Vec<Tok<'a>>, keys: &mut Vec<Key>, pending_prefix: &mut Vec<TokPiece>, norm: &std::ops::Range<usize>, piece: TokPiece| {
            let mut pieces = std::mem::take(pending_prefix);
            push_tok_piece(&mut pieces, piece);
            keys.push(Key::Text(np.norm[norm.clone()].to_string()));
            toks.push(Tok::Text { pieces, norm: norm.clone() });
        };

    let emit_whitespace =
        |toks: &mut Vec<Tok<'a>>, keys: &mut Vec<Key>, pending_prefix: &mut Vec<TokPiece>, norm: &std::ops::Range<usize>, piece: TokPiece| {
            if !norm.is_empty() {
                let mut pieces = std::mem::take(pending_prefix);
                push_tok_piece(&mut pieces, piece);
                keys.push(Key::Text(np.norm[norm.clone()].to_string()));
                toks.push(Tok::Text { pieces, norm: norm.clone() });
            } else if let Some(Tok::Text { pieces, .. }) = toks.last_mut() {
                push_tok_piece(pieces, piece);
            } else {
                push_tok_piece(pending_prefix, piece);
            }
        };

    for (span_idx, span) in np.spans.iter().enumerate() {
        match &span.kind {
            NormSpanKind::Verbatim => {
                let raw_start = span.raw.start;
                emit_verbatim(&mut toks, &mut keys, &mut pending_prefix, &span.norm, &|lo, hi| TokPiece::Source((raw_start + lo)..(raw_start + hi)));
            }
            NormSpanKind::Scalar => {
                emit_scalar(&mut toks, &mut keys, &mut pending_prefix, &span.norm, TokPiece::Source(span.raw.clone()));
            }
            NormSpanKind::Whitespace => {
                emit_whitespace(&mut toks, &mut keys, &mut pending_prefix, &span.norm, TokPiece::Source(span.raw.clone()));
            }
            NormSpanKind::Object(idx) => {
                if !pending_prefix.is_empty() {
                    let norm_pos = span.norm.start;
                    toks.push(Tok::Text { pieces: std::mem::take(&mut pending_prefix), norm: norm_pos..norm_pos });
                    keys.push(Key::Text(String::new()));
                }
                if let Some(obj) = p.objects.get(*idx) {
                    toks.push(Tok::Obj(obj, span.raw.start));
                    keys.push(Key::Obj(builder.obj_key(parts, obj)));
                }
            }
            NormSpanKind::Expanded { sub_spans } => {
                let marker_off = span.raw.start;
                for (sub_idx, sub) in sub_spans.iter().enumerate() {
                    match sub.kind {
                        ExpandedSubKind::Verbatim => {
                            emit_verbatim(&mut toks, &mut keys, &mut pending_prefix, &sub.norm, &|lo, hi| TokPiece::Expanded {
                                text: sub.text[lo..hi].to_string(),
                                marker_off,
                                span_idx,
                                sub_start: sub_idx,
                                sub_end: sub_idx + 1,
                                first_off: lo,
                                end_off: (hi < sub.text.len()).then_some(hi),
                            });
                        }
                        ExpandedSubKind::Scalar => {
                            emit_scalar(
                                &mut toks,
                                &mut keys,
                                &mut pending_prefix,
                                &sub.norm,
                                TokPiece::Expanded {
                                    text: sub.text.clone(),
                                    marker_off,
                                    span_idx,
                                    sub_start: sub_idx,
                                    sub_end: sub_idx + 1,
                                    first_off: 0,
                                    end_off: None,
                                },
                            );
                        }
                        ExpandedSubKind::Whitespace => {
                            emit_whitespace(
                                &mut toks,
                                &mut keys,
                                &mut pending_prefix,
                                &sub.norm,
                                TokPiece::Expanded {
                                    text: sub.text.clone(),
                                    marker_off,
                                    span_idx,
                                    sub_start: sub_idx,
                                    sub_end: sub_idx + 1,
                                    first_off: 0,
                                    end_off: None,
                                },
                            );
                        }
                    }
                }
            }
        }
    }
    if !pending_prefix.is_empty() {
        let end = np.norm.len();
        toks.push(Tok::Text { pieces: pending_prefix, norm: end..end });
        keys.push(Key::Text(String::new()));
    }
    (toks, keys)
}

/// Derives word-level tokens (keeping trailing whitespace attached to the preceding word) and
/// their verbatim [`NormalizedPara::norm`] slice keys (Section 7.2).
fn tokens_and_keys_words<'a>(
    parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>,
    p: &'a Paragraph,
    np: &NormalizedPara,
    builder: &mut KeyBuilder,
) -> (Vec<Tok<'a>>, Vec<Key>) {
    let mut toks: Vec<Tok<'a>> = Vec::new();
    let mut keys: Vec<Key> = Vec::new();
    let mut cur_pieces: Vec<TokPiece> = Vec::new();
    let mut cur_norm: Option<std::ops::Range<usize>> = None;

    let flush = |toks: &mut Vec<Tok<'a>>, keys: &mut Vec<Key>, cur_pieces: &mut Vec<TokPiece>, cur_norm: &mut Option<std::ops::Range<usize>>| {
        if cur_pieces.is_empty() {
            return;
        }
        let norm_range = cur_norm.take().unwrap_or(0..0);
        keys.push(Key::Text(np.norm[norm_range.clone()].to_string()));
        toks.push(Tok::Text { pieces: std::mem::take(cur_pieces), norm: norm_range });
    };

    let extend_norm = |cur_norm: &mut Option<std::ops::Range<usize>>, range: std::ops::Range<usize>| match cur_norm {
        Some(r) => r.end = range.end,
        None => *cur_norm = Some(range),
    };

    let push_verbatim = |toks: &mut Vec<Tok<'a>>,
                         keys: &mut Vec<Key>,
                         cur_pieces: &mut Vec<TokPiece>,
                         cur_norm: &mut Option<std::ops::Range<usize>>,
                         norm: &std::ops::Range<usize>,
                         make_piece: &dyn Fn(usize, usize) -> TokPiece| {
        let mut seg_start = 0usize;
        for (rel_off, ch) in np.norm[norm.clone()].char_indices() {
            if ch.is_whitespace() {
                let seg_end = rel_off + ch.len_utf8();
                push_tok_piece(cur_pieces, make_piece(seg_start, seg_end));
                extend_norm(cur_norm, (norm.start + seg_start)..(norm.start + seg_end));
                flush(toks, keys, cur_pieces, cur_norm);
                seg_start = seg_end;
            }
        }
        if seg_start < norm.len() {
            push_tok_piece(cur_pieces, make_piece(seg_start, norm.len()));
            extend_norm(cur_norm, (norm.start + seg_start)..norm.end);
        }
    };

    for (span_idx, span) in np.spans.iter().enumerate() {
        match &span.kind {
            NormSpanKind::Object(idx) => {
                flush(&mut toks, &mut keys, &mut cur_pieces, &mut cur_norm);
                if let Some(obj) = p.objects.get(*idx) {
                    toks.push(Tok::Obj(obj, span.raw.start));
                    keys.push(Key::Obj(builder.obj_key(parts, obj)));
                }
            }
            NormSpanKind::Verbatim => {
                let raw_start = span.raw.start;
                push_verbatim(&mut toks, &mut keys, &mut cur_pieces, &mut cur_norm, &span.norm, &|lo, hi| {
                    TokPiece::Source((raw_start + lo)..(raw_start + hi))
                });
            }
            NormSpanKind::Scalar => {
                push_tok_piece(&mut cur_pieces, TokPiece::Source(span.raw.clone()));
                extend_norm(&mut cur_norm, span.norm.clone());
            }
            NormSpanKind::Whitespace => {
                push_tok_piece(&mut cur_pieces, TokPiece::Source(span.raw.clone()));
                extend_norm(&mut cur_norm, span.norm.clone());
                if !span.norm.is_empty() {
                    flush(&mut toks, &mut keys, &mut cur_pieces, &mut cur_norm);
                }
            }
            NormSpanKind::Expanded { sub_spans } => {
                let marker_off = span.raw.start;
                for (sub_idx, sub) in sub_spans.iter().enumerate() {
                    match sub.kind {
                        ExpandedSubKind::Verbatim => {
                            push_verbatim(&mut toks, &mut keys, &mut cur_pieces, &mut cur_norm, &sub.norm, &|lo, hi| TokPiece::Expanded {
                                text: sub.text[lo..hi].to_string(),
                                marker_off,
                                span_idx,
                                sub_start: sub_idx,
                                sub_end: sub_idx + 1,
                                first_off: lo,
                                end_off: (hi < sub.text.len()).then_some(hi),
                            });
                        }
                        ExpandedSubKind::Scalar => {
                            push_tok_piece(
                                &mut cur_pieces,
                                TokPiece::Expanded {
                                    text: sub.text.clone(),
                                    marker_off,
                                    span_idx,
                                    sub_start: sub_idx,
                                    sub_end: sub_idx + 1,
                                    first_off: 0,
                                    end_off: None,
                                },
                            );
                            extend_norm(&mut cur_norm, sub.norm.clone());
                        }
                        ExpandedSubKind::Whitespace => {
                            push_tok_piece(
                                &mut cur_pieces,
                                TokPiece::Expanded {
                                    text: sub.text.clone(),
                                    marker_off,
                                    span_idx,
                                    sub_start: sub_idx,
                                    sub_end: sub_idx + 1,
                                    first_off: 0,
                                    end_off: None,
                                },
                            );
                            extend_norm(&mut cur_norm, sub.norm.clone());
                            if !sub.norm.is_empty() {
                                flush(&mut toks, &mut keys, &mut cur_pieces, &mut cur_norm);
                            }
                        }
                    }
                }
            }
        }
    }
    flush(&mut toks, &mut keys, &mut cur_pieces, &mut cur_norm);
    (toks, keys)
}

fn tokens_and_keys<'a>(
    parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>,
    p: &'a Paragraph,
    np: &NormalizedPara,
    characters: bool,
    builder: &mut KeyBuilder,
) -> (Vec<Tok<'a>>, Vec<Key>) {
    let (toks, keys) = if characters { tokens_and_keys_chars(parts, p, np, builder) } else { tokens_and_keys_words(parts, p, np, builder) };
    debug_assert_eq!(flatten_keys(&keys), np.norm, "concatenation invariant H(k) == np.norm violated");
    (toks, keys)
}

#[cfg(test)]
pub(super) fn token_borrowing_stats(p: &Paragraph, characters: bool) -> (usize, usize, usize, usize) {
    let np = NormalizedPara::build(p, true, true, NormMode::WordDiff);
    let (toks, _) = tokens_and_keys(&BTreeMap::new(), p, &np, characters, &mut KeyBuilder::new(true, true, true));
    let mut side = SideProps::new(p);
    let (mut borrowed, mut single_run) = (0, 0);
    for tok in &toks {
        if let Tok::Text { pieces, .. } = tok {
            if matches!(pieces.as_slice(), [TokPiece::Source(_)]) {
                borrowed += 1;
            }
            if collect_piece_slices(p, &mut side, pieces).len() == 1 {
                single_run += 1;
            }
        }
    }
    (toks.len(), borrowed, single_run, std::mem::size_of::<Tok<'_>>())
}

/// One side's run formatting for `word_diff`: the paragraph's run ranges (from
/// [`Paragraph::run_ranges`]), walked with a forward cursor. `word_diff` consumes each side's
/// tokens in increasing offset order, so the cursor makes a token's lookup amortised O(1)
/// instead of rescanning the runs from the start for every token; an out-of-order offset falls
/// back to a binary search, so the lookup stays correct for any offset.
struct SideProps<'a> {
    ranges: Vec<(std::ops::Range<usize>, &'a CharProps)>,
    mark: &'a CharProps,
    cursor: usize,
}

impl<'a> SideProps<'a> {
    fn new(p: &'a Paragraph) -> Self {
        SideProps { ranges: p.run_ranges().filter(|(r, _)| !r.is_empty()).collect(), mark: &p.mark, cursor: 0 }
    }

    /// The props of the run holding byte `off`: that run's props, or the paragraph mark when
    /// `off` is past the last run — the same answer `Paragraph::props_of_char` gives.
    fn run_props(&mut self, off: usize) -> &'a CharProps {
        while self.cursor < self.ranges.len() && self.ranges[self.cursor].0.end <= off {
            self.cursor += 1;
        }
        if let Some((range, props)) = self.ranges.get(self.cursor)
            && range.contains(&off)
        {
            return props;
        }
        self.run_props_at(off)
    }

    /// Stateless O(log R) lookup of the run holding byte `off`.
    fn run_props_at(&self, off: usize) -> &'a CharProps {
        let idx = self.ranges.partition_point(|(r, _)| r.start <= off);
        match idx.checked_sub(1).and_then(|i| self.ranges.get(i)) {
            Some((range, props)) if range.contains(&off) => props,
            _ => self.mark,
        }
    }

    /// Invokes `f(sub_range, props)` for each contiguous run slice partitioning `range` in
    /// increasing byte order, advancing the cursor monotonically when `range` moves forward.
    fn for_each_slice(&mut self, range: std::ops::Range<usize>, mut f: impl FnMut(std::ops::Range<usize>, &'a CharProps)) {
        if range.start >= range.end {
            return;
        }
        if self.cursor >= self.ranges.len() || self.ranges[self.cursor].0.start > range.start {
            self.cursor = self.ranges.partition_point(|(r, _)| r.end <= range.start);
        } else {
            while self.cursor < self.ranges.len() && self.ranges[self.cursor].0.end <= range.start {
                self.cursor += 1;
            }
        }
        let mut idx = self.cursor;
        let mut pos = range.start;
        while pos < range.end {
            if let Some((r, props)) = self.ranges.get(idx) {
                if r.start > pos {
                    let seg_end = range.end.min(r.start);
                    f(pos..seg_end, self.mark);
                    pos = seg_end;
                } else {
                    let seg_end = range.end.min(r.end);
                    f(pos..seg_end, props);
                    pos = seg_end;
                    if r.end <= pos {
                        idx += 1;
                    }
                }
            } else {
                f(pos..range.end, self.mark);
                break;
            }
        }
        self.cursor = idx;
    }
}

fn tok_piece_str<'a>(p: &'a Paragraph, piece: &'a TokPiece) -> &'a str {
    match piece {
        TokPiece::Source(r) => &p.text[r.clone()],
        TokPiece::Expanded { text, .. } => text,
    }
}

fn tok_raw_eq(a: &Paragraph, pa: &[TokPiece], b: &Paragraph, pb: &[TokPiece]) -> bool {
    let mut ia = pa.iter().map(|pc| tok_piece_str(a, pc).as_bytes());
    let mut ib = pb.iter().map(|pc| tok_piece_str(b, pc).as_bytes());
    let (mut sa, mut sb) = (ia.next().unwrap_or(&[]), ib.next().unwrap_or(&[]));
    loop {
        while sa.is_empty() {
            match ia.next() {
                Some(next) => sa = next,
                None => break,
            }
        }
        while sb.is_empty() {
            match ib.next() {
                Some(next) => sb = next,
                None => break,
            }
        }
        if sa.is_empty() && sb.is_empty() {
            return true;
        }
        if sa.is_empty() || sb.is_empty() {
            return false;
        }
        let n = sa.len().min(sb.len());
        if sa[..n] != sb[..n] {
            return false;
        }
        sa = &sa[n..];
        sb = &sb[n..];
    }
}

fn tok_is_word_boundary(p: &Paragraph, tok: &Tok<'_>) -> bool {
    match tok {
        Tok::Obj(_, _) => true,
        Tok::Text { pieces, .. } => pieces.iter().all(|pc| tok_piece_str(p, pc).chars().all(char::is_whitespace)),
    }
}

/// Whether the cursor falls between two characters in the same word on this side.
fn inside_word(p: &Paragraph, toks: &[Tok<'_>], cursor: usize) -> bool {
    cursor > 0 && toks.get(cursor - 1..=cursor).is_some_and(|pair| pair.iter().all(|tok| !tok_is_word_boundary(p, tok)))
}

/// At character granularity, prevents an edited word from emitting unmarked revised characters
/// whose raw bytes differ from the original (e.g. `ΟΣ` -> `οσ` under `caseChanges=false`, where
/// leaving `ο` unmarked and only replacing `Σ` -> `σ` would make Reject produce the hybrid `οΣ`).
///
/// A one-sided separator can split or join a word on the other side, so its edit belongs to that
/// word. Matched separators still bound the affected span: `ΟΣ A` -> `ος B` keeps the first word
/// unmarked.
fn promote_raw_diff_in_changed_words(ops: &[Op], a: &Paragraph, ta: &[Tok<'_>], b: &Paragraph, tb: &[Tok<'_>]) -> Vec<Op> {
    let mut out = Vec::with_capacity(ops.len());
    let (mut k, mut i, mut j) = (0usize, 0usize, 0usize);
    let separates_words = |op, i, j| match op {
        Op::Same => ta.get(i).is_none_or(|t| tok_is_word_boundary(a, t)) || tb.get(j).is_none_or(|t| tok_is_word_boundary(b, t)),
        Op::Del => match ta.get(i) {
            Some(t @ Tok::Text { .. }) => tok_is_word_boundary(a, t) && !inside_word(b, tb, j),
            _ => true,
        },
        Op::Ins => match tb.get(j) {
            Some(t @ Tok::Text { .. }) => tok_is_word_boundary(b, t) && !inside_word(a, ta, i),
            _ => true,
        },
    };

    while k < ops.len() {
        if separates_words(ops[k], i, j) {
            let op = ops[k];
            out.push(op);
            match op {
                Op::Same => {
                    i += 1;
                    j += 1;
                }
                Op::Del => i += 1,
                Op::Ins => j += 1,
            }
            k += 1;
            continue;
        }

        let (seg_k0, seg_i0, seg_j0) = (k, i, j);
        let mut has_edit = false;
        let mut has_raw_diff_same = false;
        while k < ops.len() && !separates_words(ops[k], i, j) {
            match ops[k] {
                Op::Same => {
                    if let (Some(Tok::Text { pieces: pa, .. }), Some(Tok::Text { pieces: pb, .. })) = (ta.get(i), tb.get(j))
                        && !tok_raw_eq(a, pa, b, pb)
                    {
                        has_raw_diff_same = true;
                    }
                    i += 1;
                    j += 1;
                }
                Op::Del => {
                    has_edit = true;
                    i += 1;
                }
                Op::Ins => {
                    has_edit = true;
                    j += 1;
                }
            }
            k += 1;
        }

        if !has_edit || !has_raw_diff_same {
            out.extend_from_slice(&ops[seg_k0..k]);
            continue;
        }

        let (mut si, mut sj) = (seg_i0, seg_j0);
        let (mut pending_dels, mut pending_inss) = (0usize, 0usize);
        let flush_pending = |out: &mut Vec<Op>, dels: &mut usize, inss: &mut usize| {
            out.extend(std::iter::repeat_n(Op::Del, *dels));
            out.extend(std::iter::repeat_n(Op::Ins, *inss));
            *dels = 0;
            *inss = 0;
        };
        for &op in &ops[seg_k0..k] {
            match op {
                Op::Same => {
                    let raw_eq = matches!(
                        (ta.get(si), tb.get(sj)),
                        (Some(Tok::Text { pieces: pa, .. }), Some(Tok::Text { pieces: pb, .. })) if tok_raw_eq(a, pa, b, pb)
                    );
                    if raw_eq {
                        flush_pending(&mut out, &mut pending_dels, &mut pending_inss);
                        out.push(Op::Same);
                    } else {
                        pending_dels += 1;
                        pending_inss += 1;
                    }
                    si += 1;
                    sj += 1;
                }
                Op::Del => {
                    pending_dels += 1;
                    si += 1;
                }
                Op::Ins => {
                    pending_inss += 1;
                    sj += 1;
                }
            }
        }
        flush_pending(&mut out, &mut pending_dels, &mut pending_inss);
    }
    out
}

/// Emits a token's per-run slices (or object) onto `dst`, stripping source revision metadata and
/// optionally stamping `del` or `ins`, preserving intra-word formatting and mid-token hyperlinks.
fn emit_tok_marked(dst: &mut Paragraph, src: &Paragraph, side: &mut SideProps<'_>, tok: Option<&Tok<'_>>, ins: Option<u32>, del: Option<u32>) {
    let Some(tok) = tok else {
        log::warn!("compare: a token lookup missed; `tokens_and_keys` and `lcs_ops` are out of step");
        return;
    };
    match tok {
        Tok::Obj(o, marker_off) => {
            let mut props = strip_char_revisions(side.run_props(*marker_off));
            props.ins = ins;
            props.del = del;
            append_obj(dst, (*o).clone(), &props);
        }
        Tok::Text { pieces, .. } => {
            for piece in pieces {
                match piece {
                    TokPiece::Source(range) => {
                        side.for_each_slice(range.clone(), |sub, run_props| {
                            let mut props = strip_char_revisions(run_props);
                            props.ins = ins;
                            props.del = del;
                            append_text(dst, &src.text[sub], &props);
                        });
                    }
                    TokPiece::Expanded { text, marker_off, .. } => {
                        let mut props = strip_char_revisions(side.run_props(*marker_off));
                        props.ins = ins;
                        props.del = del;
                        append_text(dst, text, &props);
                    }
                }
            }
        }
    }
}

/// Collects `(slice, props)` for every run slice across `pieces` in source order.
fn collect_piece_slices<'a, 'b>(src: &'a Paragraph, side: &mut SideProps<'a>, pieces: &'b [TokPiece]) -> Vec<(&'b str, &'a CharProps)>
where
    'a: 'b,
{
    let mut out = Vec::new();
    for piece in pieces {
        match piece {
            TokPiece::Source(range) => {
                side.for_each_slice(range.clone(), |sub, props| {
                    out.push((&src.text[sub], props));
                });
            }
            TokPiece::Expanded { text, marker_off, .. } => {
                out.push((text.as_str(), side.run_props(*marker_off)));
            }
        }
    }
    out
}

/// Projects a [`Tok::Text`]'s pieces onto relative [`AlignAtom`]s in `0..tok_norm.len()` using
/// `np.spans` so normalized `Op::Same` tokens share [`align_atoms`] with
/// [`compare_normalized_formatting`]. Advances `span_cursor` monotonically across `TokPiece::Source`
/// pieces and indexes `TokPiece::Expanded` pieces directly by their carried subspan coordinates,
/// keeping total alignment work linear across the paragraph.
fn tok_to_align_atoms<'a, 'b>(
    src: &'a Paragraph,
    np: &'b NormalizedPara,
    pieces: &'b [TokPiece],
    tok_norm: &std::ops::Range<usize>,
    span_cursor: &mut usize,
) -> Vec<AlignAtom<'b>>
where
    'a: 'b,
{
    let mut atoms = Vec::new();
    let base = tok_norm.start;
    for piece in pieces {
        match piece {
            TokPiece::Source(range) => {
                if *span_cursor >= np.spans.len() || np.spans[*span_cursor].raw.start > range.start {
                    *span_cursor = np.spans.partition_point(|s| s.raw.end <= range.start);
                } else {
                    while *span_cursor < np.spans.len() && np.spans[*span_cursor].raw.end <= range.start {
                        *span_cursor += 1;
                        #[cfg(test)]
                        bump_align_source_span_steps(1);
                    }
                }
                let mut idx = *span_cursor;
                while idx < np.spans.len() && np.spans[idx].raw.start < range.end {
                    #[cfg(test)]
                    bump_align_source_span_steps(1);
                    let s = &np.spans[idx];
                    let lo = range.start.max(s.raw.start);
                    let hi = range.end.min(s.raw.end);
                    match s.kind {
                        NormSpanKind::Verbatim => {
                            let off = lo - s.raw.start;
                            let len = hi - lo;
                            let n_start = s.norm.start + off;
                            let rel_start = n_start.saturating_sub(base);
                            atoms.push(AlignAtom {
                                text: &src.text[lo..hi],
                                source: AtomSource::Raw(lo, hi),
                                rel_norm: rel_start..(rel_start + len),
                                kind: AlignAtomKind::Verbatim,
                            });
                        }
                        NormSpanKind::Scalar => {
                            let rel_start = s.norm.start.saturating_sub(base);
                            let rel_end = s.norm.end.saturating_sub(base);
                            atoms.push(AlignAtom {
                                text: &src.text[lo..hi],
                                source: AtomSource::Raw(lo, hi),
                                rel_norm: rel_start..rel_end,
                                kind: AlignAtomKind::Scalar,
                            });
                        }
                        NormSpanKind::Whitespace => {
                            let rel_start = s.norm.start.saturating_sub(base);
                            let rel_end = s.norm.end.saturating_sub(base);
                            atoms.push(AlignAtom {
                                text: &src.text[lo..hi],
                                source: AtomSource::Raw(lo, hi),
                                rel_norm: rel_start..rel_end,
                                kind: AlignAtomKind::Whitespace,
                            });
                        }
                        NormSpanKind::Object(_) | NormSpanKind::Expanded { .. } => {}
                    }
                    if s.raw.end <= range.end {
                        *span_cursor = idx + 1;
                    }
                    idx += 1;
                }
            }
            TokPiece::Expanded { text, marker_off, span_idx, sub_start, sub_end, first_off, end_off } => {
                let mut matched_len = 0usize;
                let before_atoms = atoms.len();
                if let Some(span) = np.spans.get(*span_idx)
                    && span.raw.start == *marker_off
                    && let NormSpanKind::Expanded { sub_spans } = &span.kind
                    && *sub_start < *sub_end
                    && *sub_end <= sub_spans.len()
                {
                    for (pos_in_piece, sub) in sub_spans[*sub_start..*sub_end].iter().enumerate() {
                        #[cfg(test)]
                        bump_align_expanded_subspan_visits(1);
                        let is_first = pos_in_piece == 0;
                        let is_last = *sub_start + pos_in_piece + 1 == *sub_end;
                        let lo = if is_first { *first_off } else { 0 };
                        let hi = if is_last { end_off.unwrap_or(sub.text.len()) } else { sub.text.len() };
                        match sub.kind {
                            ExpandedSubKind::Verbatim => {
                                if lo <= hi
                                    && let Some(slice) = sub.text.get(lo..hi)
                                {
                                    let len = hi - lo;
                                    let rel_start = (sub.norm.start + lo).saturating_sub(base);
                                    atoms.push(AlignAtom {
                                        text: slice,
                                        source: AtomSource::Expanded { marker_off: *marker_off },
                                        rel_norm: rel_start..(rel_start + len),
                                        kind: AlignAtomKind::Verbatim,
                                    });
                                    matched_len += len;
                                }
                            }
                            ExpandedSubKind::Scalar => {
                                if lo == 0 && hi == sub.text.len() {
                                    atoms.push(AlignAtom {
                                        text: sub.text.as_str(),
                                        source: AtomSource::Expanded { marker_off: *marker_off },
                                        rel_norm: (sub.norm.start.saturating_sub(base))..(sub.norm.end.saturating_sub(base)),
                                        kind: AlignAtomKind::Scalar,
                                    });
                                    matched_len += sub.text.len();
                                }
                            }
                            ExpandedSubKind::Whitespace => {
                                if lo == 0 && hi == sub.text.len() {
                                    atoms.push(AlignAtom {
                                        text: sub.text.as_str(),
                                        source: AtomSource::Expanded { marker_off: *marker_off },
                                        rel_norm: (sub.norm.start.saturating_sub(base))..(sub.norm.end.saturating_sub(base)),
                                        kind: AlignAtomKind::Whitespace,
                                    });
                                    matched_len += sub.text.len();
                                }
                            }
                        }
                    }
                    if *span_cursor < *span_idx {
                        *span_cursor = *span_idx;
                    }
                }
                debug_assert_eq!(matched_len, text.len(), "expanded token piece subspan coordinates out of sync");
                if matched_len != text.len() {
                    atoms.truncate(before_atoms);
                    let rel_end = tok_norm.len();
                    atoms.push(AlignAtom {
                        text: text.as_str(),
                        source: AtomSource::Expanded { marker_off: *marker_off },
                        rel_norm: 0..rel_end,
                        kind: AlignAtomKind::Scalar,
                    });
                }
            }
        }
    }
    atoms
}

struct TokSide<'a, 'b> {
    para: &'a Paragraph,
    np: &'b NormalizedPara,
    props: &'b mut SideProps<'a>,
    span_cursor: &'b mut usize,
    tok: Option<&'b Tok<'a>>,
}

enum LastRunKey<'a, 'c> {
    Same { old_p: &'a CharProps, new_p: &'c CharProps, plain_revised: bool },
    MarkedNew { src_p: &'c CharProps, ins: Option<u32>, del: Option<u32> },
    MarkedOld { src_p: &'a CharProps, ins: Option<u32>, del: Option<u32> },
}

impl<'a, 'c> LastRunKey<'a, 'c> {
    fn ptr_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Same { old_p: oa, new_p: na, plain_revised: pa }, Self::Same { old_p: ob, new_p: nb, plain_revised: pb }) => {
                std::ptr::eq(*oa, *ob) && std::ptr::eq(*na, *nb) && pa == pb
            }
            (Self::MarkedNew { src_p: sa, ins: ia, del: da }, Self::MarkedNew { src_p: sb, ins: ib, del: db }) => {
                std::ptr::eq(*sa, *sb) && ia == ib && da == db
            }
            (Self::MarkedOld { src_p: sa, ins: ia, del: da }, Self::MarkedOld { src_p: sb, ins: ib, del: db }) => {
                std::ptr::eq(*sa, *sb) && ia == ib && da == db
            }
            _ => false,
        }
    }
}

/// Remembers the borrowed source run reference(s) that produced `dst.runs.last()` so consecutive
/// slices or tokens from identical runs extend `dst.runs.last_mut()` in O(1) without re-cloning
/// `CharProps` (and any owned `font`/`link`/`style` strings) per scalar or per token.
struct RunAppendCache<'a, 'c> {
    key: Option<LastRunKey<'a, 'c>>,
    runs_len: usize,
    text_len: usize,
}

impl<'a, 'c> RunAppendCache<'a, 'c> {
    fn new() -> Self {
        Self { key: None, runs_len: 0, text_len: 0 }
    }

    fn try_extend(&mut self, dst: &mut Paragraph, clean: &str, key: &LastRunKey<'a, 'c>) -> bool {
        if self.key.as_ref().is_some_and(|k| k.ptr_eq(key))
            && dst.runs.len() == self.runs_len
            && dst.text.len() == self.text_len
            && let Some(last) = dst.runs.last_mut()
        {
            dst.text.push_str(clean);
            last.len = last.len.saturating_add(clean.len());
            self.text_len = dst.text.len();
            return true;
        }
        false
    }

    fn append_same_text(&mut self, doc: &mut Document, dst: &mut Paragraph, s: &str, old_p: &'a CharProps, new_p: &'c CharProps, ctx: &DiffCtx<'_>) {
        if s.is_empty() {
            return;
        }
        let clean: std::borrow::Cow<'_, str> = if s.contains(OBJ) { s.chars().filter(|c| *c != OBJ).collect::<String>().into() } else { s.into() };
        if clean.is_empty() {
            return;
        }
        let key = LastRunKey::Same { old_p, new_p, plain_revised: ctx.plain_revised };
        if self.try_extend(dst, &clean, &key) {
            return;
        }
        let out_props = if ctx.plain_revised {
            #[cfg(test)]
            bump_char_props_materialized(1);
            strip_char_revisions(old_p)
        } else {
            #[cfg(test)]
            bump_char_props_materialized(1);
            let mut p_b = strip_char_revisions(new_p);
            if ctx.opts.formatting && !char_props_formatting_eq(old_p, new_p) {
                #[cfg(test)]
                bump_char_props_materialized(1);
                let fmt_rev = format_revision(&mut doc.revisions, ctx.author, ctx.date);
                p_b.fmt_change = wordcraft_doc::props::PropChange::boxed(fmt_rev, old_p.formatting());
            }
            if ctx.textbox_depth > 0 {
                track_textbox_link(doc, ctx, old_p, &mut p_b);
            }
            p_b
        };
        append_text(dst, &clean, &out_props);
        self.key = Some(key);
        self.runs_len = dst.runs.len();
        self.text_len = dst.text.len();
    }

    fn append_marked_new(&mut self, dst: &mut Paragraph, s: &str, src_p: &'c CharProps, ins: Option<u32>, del: Option<u32>) {
        if s.is_empty() {
            return;
        }
        let clean: std::borrow::Cow<'_, str> = if s.contains(OBJ) { s.chars().filter(|c| *c != OBJ).collect::<String>().into() } else { s.into() };
        if clean.is_empty() {
            return;
        }
        let key = LastRunKey::MarkedNew { src_p, ins, del };
        if self.try_extend(dst, &clean, &key) {
            return;
        }
        #[cfg(test)]
        bump_char_props_materialized(1);
        let mut props = strip_char_revisions(src_p);
        props.ins = ins;
        props.del = del;
        append_text(dst, &clean, &props);
        self.key = Some(key);
        self.runs_len = dst.runs.len();
        self.text_len = dst.text.len();
    }

    fn append_marked_old(&mut self, dst: &mut Paragraph, s: &str, src_p: &'a CharProps, ins: Option<u32>, del: Option<u32>) {
        if s.is_empty() {
            return;
        }
        let clean: std::borrow::Cow<'_, str> = if s.contains(OBJ) { s.chars().filter(|c| *c != OBJ).collect::<String>().into() } else { s.into() };
        if clean.is_empty() {
            return;
        }
        let key = LastRunKey::MarkedOld { src_p, ins, del };
        if self.try_extend(dst, &clean, &key) {
            return;
        }
        #[cfg(test)]
        bump_char_props_materialized(1);
        let mut props = strip_char_revisions(src_p);
        props.ins = ins;
        props.del = del;
        append_text(dst, &clean, &props);
        self.key = Some(key);
        self.runs_len = dst.runs.len();
        self.text_len = dst.text.len();
    }
}

/// Combine a changed hyperlink with any formatting revision already on the matched run.
fn track_textbox_link(doc: &mut Document, ctx: &DiffCtx<'_>, old: &CharProps, new: &mut CharProps) -> bool {
    if old.link == new.link {
        return false;
    }
    if new.fmt_change.is_none() {
        let rev = format_revision(&mut doc.revisions, ctx.author, ctx.date);
        new.fmt_change = wordcraft_doc::props::PropChange::boxed(rev, new.formatting());
    }
    if let Some(change) = &mut new.fmt_change {
        change.old_link = Some(wordcraft_doc::props::PreviousLink { target: old.link.clone() });
    }
    true
}

enum BufferedText<'e> {
    Raw(std::ops::Range<usize>),
    Slice(&'e str),
}

struct BufferedRun<'a, 'c> {
    old_p: &'a CharProps,
    new_p: &'c CharProps,
    pieces_start: usize,
    pieces_end: usize,
}

/// Emits one `Op::Same` token pair `(old, new)` onto `dst` with per-run formatting and hyperlink
/// fidelity, falling back to reversible `Del(old) + Ins(new)` run slices if a many-to-one
/// normalized match hits a `FormatConflict`.
fn emit_same_tok<'a, 'b, 'c, 'd>(
    doc: &mut Document,
    dst: &mut Paragraph,
    old: &mut TokSide<'a, 'b>,
    new: &mut TokSide<'c, 'd>,
    cache: &mut RunAppendCache<'a, 'c>,
    ctx: &mut DiffCtx<'_>,
) where
    'a: 'b,
    'c: 'd,
{
    let (Some(ta), Some(tb)) = (old.tok, new.tok) else {
        log::warn!("compare: a token lookup missed; `tokens_and_keys` and `lcs_ops` are out of step");
        return;
    };
    let plain_revised = ctx.plain_revised;
    match (ta, tb) {
        (Tok::Obj(_, off_a), Tok::Obj(ob, off_b)) => {
            let old_p = old.props.run_props(*off_a);
            let props = if plain_revised {
                strip_char_revisions(old_p)
            } else {
                let new_p = new.props.run_props(*off_b);
                let mut p_b = strip_char_revisions(new_p);
                if ctx.opts.formatting && !char_props_formatting_eq(old_p, new_p) {
                    let fmt_rev = format_revision(&mut doc.revisions, ctx.author, ctx.date);
                    p_b.fmt_change = wordcraft_doc::props::PropChange::boxed(fmt_rev, old_p.formatting());
                }
                p_b
            };
            append_obj(dst, (*ob).clone(), &props);
        }
        (Tok::Text { pieces: pa_pieces, norm: norm_a }, Tok::Text { pieces: pb_pieces, norm: norm_b }) => {
            if !plain_revised && !ctx.opts.formatting && ctx.textbox_depth == 0 {
                for (slice, props) in collect_piece_slices(new.para, new.props, pb_pieces) {
                    cache.append_marked_new(dst, slice, props, None, None);
                }
                return;
            }
            if tok_raw_eq(old.para, pa_pieces, new.para, pb_pieces) {
                if plain_revised {
                    for (slice, props) in collect_piece_slices(old.para, old.props, pa_pieces) {
                        cache.append_marked_old(dst, slice, props, None, None);
                    }
                    return;
                }
                // Fast path: raw bytes match 1-to-1; two-pointer merge `a` and `b` run slices.
                let slices_a = collect_piece_slices(old.para, old.props, pa_pieces);
                let slices_b = collect_piece_slices(new.para, new.props, pb_pieces);
                let (mut ia, mut off_a) = (0usize, 0usize);
                let (mut ib, mut off_b) = (0usize, 0usize);
                while ia < slices_a.len() && ib < slices_b.len() {
                    let (text_a, props_a) = slices_a[ia];
                    let (text_b, props_b) = slices_b[ib];
                    let step = text_a.len().saturating_sub(off_a).min(text_b.len().saturating_sub(off_b));
                    if step > 0 {
                        cache.append_same_text(doc, dst, &text_b[off_b..off_b + step], props_a, props_b, ctx);
                    }
                    off_a += step;
                    off_b += step;
                    if off_a >= text_a.len() {
                        ia += 1;
                        off_a = 0;
                    }
                    if off_b >= text_b.len() {
                        ib += 1;
                        off_b = 0;
                    }
                }
                return;
            }

            // Normalized match with differing raw bytes (e.g. "aẞbcd" <-> "aßbcd", "A\t" <-> "A "):
            // align via the shared `align_atoms` engine. Buffer borrowed run references and
            // coalesce adjacent identical `(old_p, new_p)` pairs before materializing any
            // `CharProps` so a FormatConflict partway through leaves `dst` untouched and a long
            // single-run word never clones owned formatting strings per scalar.
            let atoms_a = tok_to_align_atoms(old.para, old.np, pa_pieces, norm_a, old.span_cursor);
            let atoms_b = tok_to_align_atoms(new.para, new.np, pb_pieces, norm_b, new.span_cursor);
            let mut buffered_pieces: Vec<BufferedText<'_>> = Vec::new();
            let mut buffered_runs: Vec<BufferedRun<'a, 'c>> = Vec::new();
            let allow_conflict = ctx.opts.formatting && !plain_revised;
            let align_res = {
                let mut old_side = AlignSide { runs: old.props, mark: &old.para.mark, atoms: &atoms_a };
                let mut new_side = AlignSide { runs: new.props, mark: &new.para.mark, atoms: &atoms_b };
                align_atoms(&mut old_side, &mut new_side, allow_conflict, ctx.textbox_depth > 0 && !plain_revised, |new_raw, slice, old_p, new_p| {
                    if slice.is_empty() {
                        return;
                    }
                    if let Some(last_run) = buffered_runs.last_mut()
                        && std::ptr::eq(last_run.old_p, old_p)
                        && std::ptr::eq(last_run.new_p, new_p)
                    {
                        if let (Some(range), Some(BufferedText::Raw(prev_range))) = (&new_raw, buffered_pieces.last_mut())
                            && prev_range.end == range.start
                        {
                            prev_range.end = range.end;
                            return;
                        }
                        buffered_pieces.push(match new_raw {
                            Some(range) => BufferedText::Raw(range),
                            None => BufferedText::Slice(slice),
                        });
                        last_run.pieces_end = buffered_pieces.len();
                        return;
                    }
                    let pieces_start = buffered_pieces.len();
                    buffered_pieces.push(match new_raw {
                        Some(range) => BufferedText::Raw(range),
                        None => BufferedText::Slice(slice),
                    });
                    buffered_runs.push(BufferedRun { old_p, new_p, pieces_start, pieces_end: buffered_pieces.len() });
                    #[cfg(test)]
                    bump_conflict_buf_entries(1);
                })
            };
            match align_res {
                Ok(()) => {
                    #[cfg(test)]
                    record_conflict_buf_peak(buffered_runs.len(), buffered_pieces.len());
                    for run in buffered_runs {
                        for piece in &buffered_pieces[run.pieces_start..run.pieces_end] {
                            let slice = match piece {
                                BufferedText::Raw(r) => &new.para.text[r.clone()],
                                BufferedText::Slice(s) => s,
                            };
                            cache.append_same_text(doc, dst, slice, run.old_p, run.new_p, ctx);
                        }
                    }
                }
                Err(FormatConflict) => {
                    #[cfg(test)]
                    record_conflict_buf_peak(buffered_runs.len(), buffered_pieces.len());
                    emit_tok_marked(dst, old.para, old.props, Some(ta), None, Some(ctx.del));
                    emit_tok_marked(dst, new.para, new.props, Some(tb), Some(ctx.ins), None);
                }
            }
        }
        _ => {
            // Mismatched token kinds should never pair under Op::Same; fall back reversibly.
            emit_tok_marked(dst, old.para, old.props, Some(ta), None, Some(ctx.del));
            emit_tok_marked(dst, new.para, new.props, Some(tb), Some(ctx.ins), None);
        }
    }
}

/// Returns `true` if paragraph `p` contains more characters than `limit`.
///
/// Bounded to scan at most `limit + 1` characters without allocating unless inline objects
/// are present, avoiding O(n) traversal of large paragraphs.
fn para_exceeds_char_limit(p: &Paragraph, limit: usize) -> bool {
    if p.objects.is_empty() {
        p.text.chars().take(limit.saturating_add(1)).count() > limit
    } else {
        p.plain_text().chars().take(limit.saturating_add(1)).count() > limit
    }
}

/// Non-text shell of a text-bearing legacy VML shape (`extra.vml` with a textbox slot and an
/// unlinked `TextBox` story), canonicalized so semantically equivalent VML markup (attribute order,
/// numeric/boolean spelling) pairs in place instead of replacing the whole shape.
fn vml_textbox_shell(
    parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>,
    o: &InlineObject,
) -> Option<(InlineObject, wordcraft_doc::TextBody)> {
    let InlineObject::Shape { story: Some(id), extra, .. } = o else {
        return None;
    };
    if !extra.vml.as_ref().is_some_and(|v| v.has_textbox()) {
        return None;
    }
    let part = parts.get(id).filter(|p| p.kind == wordcraft_doc::PartKind::TextBox && p.body.next.is_none())?;
    let mut shell = o.clone();
    if let InlineObject::Shape { story, .. } = &mut shell {
        *story = None;
    }
    canonicalize_vml_for_key(&mut shell);
    Some((shell, part.body))
}

/// Pairs deleted and inserted tokens within one non-`Same` run that represent the same VML
/// text-bearing shape (identical non-text properties, VML shell, and textbox body settings) in
/// document order, returning `(del_rel_idx, ins_rel_idx)` pairs.
fn pair_vml_text_shapes(
    parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>,
    del_toks: &[Tok<'_>],
    ins_toks: &[Tok<'_>],
    ctx: &mut DiffCtx<'_>,
) -> Vec<(usize, usize)> {
    if ctx.tx_aborted {
        return Vec::new();
    }
    let old_shapes: Vec<(usize, (InlineObject, wordcraft_doc::TextBody))> = del_toks
        .iter()
        .enumerate()
        .filter_map(|(idx, t)| match t {
            Tok::Obj(o, _) => vml_textbox_shell(parts, o).map(|shell| (idx, shell)),
            Tok::Text { .. } => None,
        })
        .collect();
    if old_shapes.is_empty() {
        return Vec::new();
    }
    let new_shapes: Vec<(usize, (InlineObject, wordcraft_doc::TextBody))> = ins_toks
        .iter()
        .enumerate()
        .filter_map(|(idx, t)| match t {
            Tok::Obj(o, _) => vml_textbox_shell(parts, o).map(|shell| (idx, shell)),
            Tok::Text { .. } => None,
        })
        .collect();
    if new_shapes.is_empty() {
        return Vec::new();
    }
    if ctx.textbox_depth >= wordcraft_doc::MAX_STORY_DEPTH {
        if ctx.textbox_depth > 0 {
            ctx.tx_aborted = true;
        }
        return Vec::new();
    }
    let old_keys: Vec<_> = old_shapes.iter().map(|(_, s)| s).collect();
    let new_keys: Vec<_> = new_shapes.iter().map(|(_, s)| s).collect();
    let (ops, budget_declined) = lcs_ops_checked(&old_keys, &new_keys, ctx.budget);
    // Standing invariant: inside an active root transaction, any inner LCS budget decline — even
    // after a preserved common prefix, suffix, or earlier window — aborts the whole root merge so
    // it rolls back to atomic delete+insert instead of partially merging the prefix and leaking
    // an unmatched tail into the outer story.
    if ctx.textbox_depth > 0 && budget_declined {
        ctx.tx_aborted = true;
        return Vec::new();
    }
    let mut pairs = Vec::new();
    let (mut oi, mut ni) = (0usize, 0usize);
    for op in ops {
        match op {
            Op::Same => {
                if let (Some((di, _)), Some((ii, _))) = (old_shapes.get(oi), new_shapes.get(ni)) {
                    pairs.push((*di, *ii));
                }
                oi += 1;
                ni += 1;
            }
            Op::Del => oi += 1,
            Op::Ins => ni += 1,
        }
    }
    if ctx.textbox_depth > 0 && pairs.is_empty() && old_shapes.iter().any(|(_, os)| new_shapes.iter().any(|(_, ns)| os == ns)) {
        ctx.tx_aborted = true;
        return Vec::new();
    }
    pairs
}

/// Pre-flight eligibility check at a top-level (`textbox_depth == 0`) VML shape pair:
/// both sides must have finite, acyclic text box subtrees within [`wordcraft_doc::MAX_STORY_DEPTH`].
/// Shapes exceeding the shared depth policy are declined up front at the root so they are replaced
/// atomically (exact Accept/Reject endpoints) without mid-tree splitting.
fn root_vml_pair_eligible(parts: &BTreeMap<u32, wordcraft_doc::Part>, oa: &InlineObject, ob: &InlineObject) -> bool {
    let (InlineObject::Shape { story: Some(sa), .. }, InlineObject::Shape { story: Some(sb), .. }) = (oa, ob) else {
        return false;
    };
    let Ok(depth_a) = wordcraft_doc::edit::textbox_story_depth(parts, *sa) else {
        return false;
    };
    let Ok(depth_b) = wordcraft_doc::edit::textbox_story_depth(parts, *sb) else {
        return false;
    };
    (1..=wordcraft_doc::MAX_STORY_DEPTH).contains(&depth_a) && (1..=wordcraft_doc::MAX_STORY_DEPTH).contains(&depth_b)
}

/// Diffs the textbox content of two non-text-identical VML shapes in place and returns a shape
/// pointing at the new merged textbox story while keeping the original VML shell untouched.
///
/// Transactional root invariant: at the top-level shape (`ctx.textbox_depth == 0`), eligibility is
/// checked up front via [`root_vml_pair_eligible`] before any story mutates `doc`, and any abort at
/// an inner level rolls back every allocated part, revision, and counter to atomic whole-shape
/// delete+insert at the root.
fn diff_vml_shape_in_place(doc: &mut Document, oa: &InlineObject, ob: &InlineObject, ctx: &mut DiffCtx<'_>) -> Option<InlineObject> {
    if ctx.textbox_depth == 0 {
        if !root_vml_pair_eligible(&doc.parts, oa, ob) {
            return None;
        }
        let saved_revisions = doc.revisions.len();
        let saved_changes = ctx.changes;
        let saved_char_fallbacks = *ctx.char_fallbacks;
        let saved_table_fallbacks = *ctx.table_fallbacks;
        let saved_section_fallbacks = *ctx.section_fallbacks;
        ctx.tx_allocated.clear();
        ctx.tx_aborted = false;

        let merged = diff_vml_shape_in_place_step(doc, oa, ob, ctx);
        if ctx.tx_aborted || merged.is_none() {
            for id in ctx.tx_allocated.drain(..) {
                doc.parts.remove(&id);
            }
            doc.revisions.truncate(saved_revisions);
            ctx.changes = saved_changes;
            *ctx.char_fallbacks = saved_char_fallbacks;
            *ctx.table_fallbacks = saved_table_fallbacks;
            *ctx.section_fallbacks = saved_section_fallbacks;
            ctx.tx_aborted = false;
            return None;
        }
        ctx.tx_allocated.clear();
        merged
    } else {
        if ctx.tx_aborted || ctx.textbox_depth >= wordcraft_doc::MAX_STORY_DEPTH {
            ctx.tx_aborted = true;
            return None;
        }
        let merged = diff_vml_shape_in_place_step(doc, oa, ob, ctx);
        if merged.is_none() {
            ctx.tx_aborted = true;
        }
        merged
    }
}

fn diff_vml_shape_in_place_step(doc: &mut Document, oa: &InlineObject, ob: &InlineObject, ctx: &mut DiffCtx<'_>) -> Option<InlineObject> {
    let (InlineObject::Shape { story: Some(sa), .. }, InlineObject::Shape { story: Some(sb), .. }) = (oa, ob) else {
        return None;
    };
    let old_blocks = doc.parts.get(sa)?.blocks.clone();
    let new_part = doc.parts.get(sb)?;
    let mut new_blocks = new_part.blocks.clone();
    for b in &mut new_blocks {
        strip_block_revisions(Arc::make_mut(b));
    }
    let body = new_part.body;

    let merged_id = doc.try_add_part(wordcraft_doc::PartKind::TextBox, Vec::new()).ok()?;
    ctx.tx_allocated.push(merged_id);
    ctx.textbox_depth = ctx.textbox_depth.saturating_add(1);
    let mut diffed = diff_blocks(doc, &old_blocks, &new_blocks, ctx, 0);
    ctx.textbox_depth = ctx.textbox_depth.saturating_sub(1);
    if ctx.tx_aborted {
        return None;
    }
    if diffed.is_empty() {
        diffed.push(para_block(Paragraph::new()));
    }

    if let Some(part) = doc.parts.get_mut(&merged_id) {
        part.blocks = diffed;
        part.body = body;
    }
    let mut merged = ob.clone();
    if let InlineObject::Shape { story, .. } = &mut merged {
        *story = Some(merged_id);
    }
    Some(merged)
}

/// Returns `true` if more than half of paragraph `p`'s non-whitespace characters are CJK.
///
/// A single CJK or full-width character (a full-width colon, a short name) inside an otherwise
/// Latin paragraph must not switch the whole paragraph to character diffing, which marks parts
/// of words instead of whole words; only a paragraph that is mostly CJK gets the character
/// treatment, because word tokenisation splits on spaces and CJK text has few to split on.
fn para_mostly_cjk(p: &Paragraph) -> bool {
    fn mostly(chars: impl Iterator<Item = char>) -> bool {
        let (mut cjk, mut total) = (0usize, 0usize);
        for c in chars {
            if c.is_whitespace() {
                continue;
            }
            total += 1;
            if wordcraft_fonts::is_cjk(c) {
                cjk += 1;
            }
        }
        total > 0 && cjk > total - cjk
    }
    if p.objects.is_empty() { mostly(p.text.chars()) } else { mostly(p.plain_text().chars()) }
}

/// Diffs two matched paragraphs either at word granularity or at character granularity according
/// to `ctx.opts.characters`. When character-level diff is requested but either paragraph exceeds
/// [`MAX_CHAR_DIFF`] characters, falls back to word-level diff and increments `ctx.char_fallbacks`
/// so callers can discover the fallback. Paired paragraphs that are both mostly CJK also use
/// character-level diffing when within [`MAX_CHAR_DIFF`], unless word level was asked for.
fn word_diff(doc: &mut Document, a: &Paragraph, b: &Paragraph, ctx: &mut DiffCtx<'_>) -> Paragraph {
    // Rebuilt tokens can split, join or expand a pending insertion. Keep its original story
    // intact through the atomic shape fallback when there is no exact paragraph match.
    if ctx.textbox_depth > 0 && a.runs.iter().any(|r| r.props.ins.is_some()) {
        ctx.tx_aborted = true;
    }
    if ctx.tx_aborted {
        return Paragraph::new();
    }
    let chars = if ctx.opts.characters {
        if para_exceeds_char_limit(a, MAX_CHAR_DIFF) || para_exceeds_char_limit(b, MAX_CHAR_DIFF) {
            *ctx.char_fallbacks = ctx.char_fallbacks.saturating_add(1);
            false
        } else {
            true
        }
    } else {
        !ctx.opts.word_level_explicit
            && !para_exceeds_char_limit(a, MAX_CHAR_DIFF)
            && !para_exceeds_char_limit(b, MAX_CHAR_DIFF)
            && para_mostly_cjk(a)
            && para_mostly_cjk(b)
    };
    let plain_revised = ctx.plain_revised;
    let np_a = NormalizedPara::build(a, ctx.opts.case, ctx.opts.white_space, NormMode::WordDiff);
    let np_b = NormalizedPara::build(b, ctx.opts.case, ctx.opts.white_space, NormMode::WordDiff);
    let (mut a_props, mut b_props) = (SideProps::new(a), SideProps::new(b));
    let mut builder = KeyBuilder::new(ctx.opts.formatting && !plain_revised, ctx.opts.case, ctx.opts.white_space);
    let (ta, ka) = tokens_and_keys(&doc.parts, a, &np_a, chars, &mut builder);
    let (tb, kb) = tokens_and_keys(&doc.parts, b, &np_b, chars, &mut builder);
    let (ops, budget_declined) = lcs_ops_checked(&ka, &kb, ctx.budget);
    if ctx.textbox_depth > 0 && budget_declined {
        ctx.tx_aborted = true;
        return Paragraph::new();
    }
    // Only at character granularity: first promote any raw-different `Op::Same` characters inside
    // an edited word into tracked `Del + Ins` so Reject never produces hybrid spellings (e.g.
    // `ΟΣ` -> `οσ` yielding `οΣ`), then fold short interior matches back into their surrounding
    // edit.
    let ops = if chars {
        let promoted = promote_raw_diff_in_changed_words(&ops, a, &ta, b, &tb);
        collapse_noise_matches(&promoted)
    } else {
        ops
    };
    let mut p = Paragraph::new();
    // The revised paragraph's properties are used with its revision bookkeeping stripped, like runs
    // and the mark, because `fmt_change`/`num_change` are indices into the revised document's own
    // revision table and are meaningless in the result document. A plain-text revised side, which
    // carries no paragraph properties of its own, falls back to the original's, stripped the same
    // way, so pre-existing revision state never leaks into the rebuilt paragraph.
    p.props = if plain_revised && b.props.is_empty() { a.props.formatting() } else { b.props.formatting() };
    p.props.fmt_change = fmt_prop_change(doc, ctx, a.props.formatting(), &p.props);
    // The paragraph mark (the formatting typing into the paragraph's end would get) is the revised
    // paragraph's when it comes from a document, and the original's when the revised side is plain
    // text and has no mark of its own. Its own revision bookkeeping (`ins`, `del`, `fmt_change`)
    // is cleared because those indices belong to another document's revision table.
    p.mark = if plain_revised { strip_char_revisions(&a.mark) } else { strip_char_revisions(&b.mark) };
    p.mark.fmt_change = fmt_prop_change(doc, ctx, a.mark.formatting(), &p.mark.formatting());
    let (section, _) = merge_matched_section(doc, a, b, ctx);
    p.section = section;
    let (mut a_span_cursor, mut b_span_cursor) = (0usize, 0usize);
    let mut run_cache = RunAppendCache::new();
    let (mut i, mut j, mut k) = (0usize, 0usize, 0usize);
    while k < ops.len() {
        if ctx.tx_aborted {
            return p;
        }
        match ops.get(k) {
            Some(Op::Same) => {
                let mut old_tok = TokSide { para: a, np: &np_a, props: &mut a_props, span_cursor: &mut a_span_cursor, tok: ta.get(i) };
                let mut new_tok = TokSide { para: b, np: &np_b, props: &mut b_props, span_cursor: &mut b_span_cursor, tok: tb.get(j) };
                emit_same_tok(doc, &mut p, &mut old_tok, &mut new_tok, &mut run_cache, ctx);
                i += 1;
                j += 1;
                k += 1;
            }
            Some(_) => {
                let run = ops.get(k..).unwrap_or_default().iter().take_while(|o| **o != Op::Same).count();
                let dels = ops.get(k..k + run).unwrap_or_default().iter().filter(|o| **o == Op::Del).count();
                let inss = run - dels;
                let pairs = pair_vml_text_shapes(&doc.parts, ta.get(i..i + dels).unwrap_or_default(), tb.get(j..j + inss).unwrap_or_default(), ctx);
                if ctx.tx_aborted {
                    return p;
                }
                if pairs.is_empty() {
                    for op in ops.get(k..k + run).unwrap_or_default() {
                        match op {
                            Op::Del => {
                                emit_tok_marked(&mut p, a, &mut a_props, ta.get(i), None, Some(ctx.del));
                                i += 1;
                            }
                            Op::Ins => {
                                emit_tok_marked(&mut p, b, &mut b_props, tb.get(j), Some(ctx.ins), None);
                                j += 1;
                            }
                            Op::Same => {}
                        }
                    }
                } else {
                    let (mut di, mut dj) = (0usize, 0usize);
                    for (pair_d, pair_i) in pairs {
                        while di < pair_d {
                            emit_tok_marked(&mut p, a, &mut a_props, ta.get(i + di), None, Some(ctx.del));
                            di += 1;
                        }
                        while dj < pair_i {
                            emit_tok_marked(&mut p, b, &mut b_props, tb.get(j + dj), Some(ctx.ins), None);
                            dj += 1;
                        }
                        if let (Some(Tok::Obj(oa, off_a)), Some(Tok::Obj(ob, off_b))) = (ta.get(i + di), tb.get(j + dj)) {
                            let old_props = strip_char_revisions(a_props.run_props(*off_a));
                            let props = if plain_revised {
                                old_props.clone()
                            } else {
                                let mut p_b = strip_char_revisions(b_props.run_props(*off_b));
                                p_b.fmt_change = fmt_prop_change(doc, ctx, old_props.formatting(), &p_b.formatting());
                                p_b
                            };
                            if let Some(merged) = diff_vml_shape_in_place(doc, oa, ob, ctx) {
                                append_obj(&mut p, merged, &props);
                            } else if ctx.textbox_depth > 0 {
                                // Standing invariant: an inner paired shape never falls back locally
                                // after outer stories have already been emitted; abort so the root
                                // rolls back to atomic delete+insert.
                                ctx.tx_aborted = true;
                                return p;
                            } else {
                                emit_tok_marked(&mut p, a, &mut a_props, ta.get(i + di), None, Some(ctx.del));
                                emit_tok_marked(&mut p, b, &mut b_props, tb.get(j + dj), Some(ctx.ins), None);
                            }
                        } else if ctx.textbox_depth > 0 {
                            ctx.tx_aborted = true;
                            return p;
                        } else {
                            emit_tok_marked(&mut p, a, &mut a_props, ta.get(i + di), None, Some(ctx.del));
                            emit_tok_marked(&mut p, b, &mut b_props, tb.get(j + dj), Some(ctx.ins), None);
                        }
                        di += 1;
                        dj += 1;
                    }
                    while di < dels {
                        emit_tok_marked(&mut p, a, &mut a_props, ta.get(i + di), None, Some(ctx.del));
                        di += 1;
                    }
                    while dj < inss {
                        emit_tok_marked(&mut p, b, &mut b_props, tb.get(j + dj), Some(ctx.ins), None);
                        dj += 1;
                    }
                    i += dels;
                    j += inss;
                }
                k += run.max(1);
            }
            None => break,
        }
    }
    p.touch();
    p
}

#[cfg(test)]
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct CompareAlignStats {
    pub(super) expanded_subspan_visits: usize,
    pub(super) source_span_steps: usize,
    pub(super) conflict_buf_entries: usize,
    pub(super) conflict_buf_max_runs: usize,
    pub(super) conflict_buf_max_pieces: usize,
    pub(super) char_props_materialized: usize,
}

#[cfg(test)]
thread_local! {
    static COMPARE_ALIGN_STATS: std::cell::Cell<CompareAlignStats> = const {
        std::cell::Cell::new(CompareAlignStats {
            expanded_subspan_visits: 0,
            source_span_steps: 0,
            conflict_buf_entries: 0,
            conflict_buf_max_runs: 0,
            conflict_buf_max_pieces: 0,
            char_props_materialized: 0,
        })
    };
}

#[cfg(test)]
fn bump_align_expanded_subspan_visits(delta: usize) {
    COMPARE_ALIGN_STATS.with(|c| {
        let mut s = c.get();
        s.expanded_subspan_visits = s.expanded_subspan_visits.saturating_add(delta);
        c.set(s);
    });
}

#[cfg(test)]
fn bump_align_source_span_steps(delta: usize) {
    COMPARE_ALIGN_STATS.with(|c| {
        let mut s = c.get();
        s.source_span_steps = s.source_span_steps.saturating_add(delta);
        c.set(s);
    });
}

#[cfg(test)]
fn bump_conflict_buf_entries(delta: usize) {
    COMPARE_ALIGN_STATS.with(|c| {
        let mut s = c.get();
        s.conflict_buf_entries = s.conflict_buf_entries.saturating_add(delta);
        c.set(s);
    });
}

#[cfg(test)]
fn record_conflict_buf_peak(runs: usize, pieces: usize) {
    COMPARE_ALIGN_STATS.with(|c| {
        let mut s = c.get();
        s.conflict_buf_max_runs = s.conflict_buf_max_runs.max(runs);
        s.conflict_buf_max_pieces = s.conflict_buf_max_pieces.max(pieces);
        c.set(s);
    });
}

#[cfg(test)]
fn bump_char_props_materialized(delta: usize) {
    COMPARE_ALIGN_STATS.with(|c| {
        let mut s = c.get();
        s.char_props_materialized = s.char_props_materialized.saturating_add(delta);
        c.set(s);
    });
}

#[cfg(test)]
pub(super) fn reset_compare_align_stats_for_test() {
    COMPARE_ALIGN_STATS.with(|c| c.set(CompareAlignStats::default()));
}

#[cfg(test)]
pub(super) fn take_compare_align_stats_for_test() -> CompareAlignStats {
    COMPARE_ALIGN_STATS.with(|c| c.replace(CompareAlignStats::default()))
}

#[cfg(test)]
pub(super) fn compare_docs_with_budget_for_test(
    original: Document,
    revised: Document,
    adopt_budget: &mut wordcraft_doc::AdoptBudget,
) -> Result<(Document, usize), CompareError> {
    compare_docs_with_cell_budget_for_test(original, revised, adopt_budget, MAX_COMPARE_CELLS)
}

#[cfg(test)]
pub(super) fn compare_docs_with_cell_budget_for_test(
    original: Document,
    revised: Document,
    adopt_budget: &mut wordcraft_doc::AdoptBudget,
    cell_budget: u64,
) -> Result<(Document, usize), CompareError> {
    let opts = CompareOptions { case: true, white_space: true, formatting: true, characters: false, word_level_explicit: false };
    let run = CompareRun { opts: &opts, compare_notes: true, plain_revised: false, author: "Test", date: "2026-01-01T00:00:00Z", cell_budget };
    let res = compare_documents_with_budget(original, revised, &run, adopt_budget)?;
    Ok((res.doc, res.changes))
}

#[cfg(test)]
pub(super) fn diff_vml_shape_in_place_for_test(doc: &mut Document, oa: &InlineObject, ob: &InlineObject, budget: &mut u64) -> Option<InlineObject> {
    let opts = CompareOptions { case: true, white_space: true, formatting: true, characters: false, word_level_explicit: false };
    let mut char_fallbacks = 0usize;
    let mut table_fallbacks = 0usize;
    let mut section_fallbacks = 0usize;
    let mut ctx = DiffCtx {
        ins: 0,
        del: 1,
        opts: &opts,
        author: "Test",
        date: "2026-01-01T00:00:00Z",
        budget,
        char_fallbacks: &mut char_fallbacks,
        table_fallbacks: &mut table_fallbacks,
        section_fallbacks: &mut section_fallbacks,
        changes: 0,
        plain_revised: false,
        in_body: true,
        textbox_depth: 0,
        tx_allocated: Vec::new(),
        tx_aborted: false,
    };
    diff_vml_shape_in_place(doc, oa, ob, &mut ctx)
}

#[cfg(test)]
pub(super) fn same_objects_for_test(
    parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>,
    track_fmt: bool,
    a: &Paragraph,
    b: &Paragraph,
) -> bool {
    let opts = CompareOptions { case: true, white_space: true, formatting: track_fmt, characters: false, word_level_explicit: false };
    let np_a = NormalizedPara::build(a, opts.case, opts.white_space, NormMode::ParaKey);
    let np_b = NormalizedPara::build(b, opts.case, opts.white_space, NormMode::ParaKey);
    same_objects(parts, &opts, track_fmt, a, &np_a, b, &np_b)
}

#[cfg(test)]
pub(super) fn assert_token_key_concat_invariant_for_test(
    parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>,
    p: &Paragraph,
    case: bool,
    white_space: bool,
    characters: bool,
) -> (String, Vec<String>) {
    let np = NormalizedPara::build(p, case, white_space, NormMode::WordDiff);
    let mut builder = KeyBuilder::new(true, case, white_space);
    let (_toks, keys) = tokens_and_keys(parts, p, &np, characters, &mut builder);
    let flat = flatten_keys(&keys);
    assert_eq!(flat, np.norm, "concatenation invariant H(k) == np.norm failed for text={:?} case={case} ws={white_space} chars={characters}", p.text);
    let key_strs = keys
        .into_iter()
        .map(|k| match k {
            Key::Text(s) => s,
            Key::Obj(_) => OBJ.to_string(),
        })
        .collect();
    (np.norm, key_strs)
}

#[cfg(test)]
mod normalized_para_tests {
    use super::*;

    #[test]
    fn textbox_link_key_interns_one_long_anchor_across_field_boundaries() {
        let pairs = 500;
        let props = CharProps::default();
        let page = InlineObject::Field { instr: "PAGE".into(), result: "1".into(), locked: false, dirty: false, code: false, form: String::new() };
        let mut p = Paragraph::default();
        for _ in 0..pairs {
            p.insert_object(p.text.len(), page.clone(), &props).unwrap();
            p.insert_text(p.text.len(), "x", &props).unwrap();
        }
        assert_eq!(p.runs.len(), 1);
        let target = format!("#{}", "a".repeat(32_767));
        p.runs[0].props.link = Some(target.clone());
        let block = Block::Para(p);

        for track_fmt in [false, true] {
            let mut builder = KeyBuilder::new(track_fmt, true, false);
            let BlockKey::Para { links: Some(links), .. } = builder.block_key(&BTreeMap::new(), &block, 0, 0) else {
                panic!("expected a linked paragraph key");
            };
            assert_eq!(links.targets.as_slice(), std::slice::from_ref(&target));
            assert_eq!(links.segments.len(), 2 * pairs);
            let (field_text_pairs, remainder) = links.segments.as_chunks::<2>();
            assert!(remainder.is_empty());
            assert!(field_text_pairs.iter().all(|pair| matches!(pair, [LinkSegment::Object(_, 0), LinkSegment::Text(_, 0)])));
        }
    }

    #[test]
    fn normalized_formatting_reuses_the_revision_at_the_same_utc_instant() {
        let old = Paragraph::with_text("A", CharProps { bold: Some(true), ..CharProps::default() });
        let mut new = Paragraph::with_text("a", CharProps::default());
        let old_norm = NormalizedPara::build(&old, false, true, NormMode::ParaKey);
        let new_norm = NormalizedPara::build(&new, false, true, NormMode::ParaKey);
        let utc = "2026-01-01T00:00:00Z";
        let mut revisions = vec![
            wordcraft_doc::Revision::made_at(RevisionKind::Format, "Test", "2025-12-31T19:00:00Z", utc),
            wordcraft_doc::Revision::made_at(RevisionKind::Format, "Test", utc, "2026-01-01T05:00:00Z"),
        ];

        assert!(compare_normalized_formatting(&old, &old_norm, &mut new, &new_norm, &mut revisions, "Test", utc).unwrap());

        let revision = new.runs[0].props.fmt_change.as_ref().unwrap().rev;
        assert_eq!(revisions[revision as usize].instant(), utc);
        assert_eq!(revisions.len(), 2, "the existing UTC match should be reused");
    }

    fn assert_partition(p: &Paragraph, np: &NormalizedPara) {
        let mut raw_pos = 0usize;
        let mut norm_pos = 0usize;
        for s in &np.spans {
            assert_eq!(s.raw.start, raw_pos);
            assert!(s.raw.start < s.raw.end);
            assert_eq!(s.norm.start, norm_pos);
            assert!(s.norm.start <= s.norm.end);
            if matches!(s.kind, NormSpanKind::Verbatim) {
                assert_eq!(s.raw.len(), s.norm.len());
                assert_eq!(&p.text[s.raw.clone()], &np.norm[s.norm.clone()]);
            }
            if let NormSpanKind::Expanded { sub_spans } = &s.kind {
                let mut sub_pos = s.norm.start;
                for sub in sub_spans {
                    assert_eq!(sub.norm.start, sub_pos);
                    assert!(sub.norm.start <= sub.norm.end);
                    sub_pos = sub.norm.end;
                }
                assert_eq!(sub_pos, s.norm.end);
            }
            raw_pos = s.raw.end;
            norm_pos = s.norm.end;
        }
        assert_eq!(raw_pos, p.text.len());
        assert_eq!(norm_pos, np.norm.len());
    }

    #[test]
    fn normalized_para_partition_and_contextual_case_whitespace() {
        let samples = ["", "   ", "  A  B\tC  ", "ΟΣ", "οσ", "ΟΣ A", "Ος B", "aẞbcd", "aßbcd", "İ", "i\u{307}", "The dog sat."];
        for text in samples {
            let p = Paragraph::with_text(text, CharProps::default());
            for case in [true, false] {
                for ws in [true, false] {
                    let opts = CompareOptions { case, white_space: ws, formatting: true, characters: false, word_level_explicit: false };
                    let expected = opts.key(text);
                    for mode in [NormMode::ParaKey, NormMode::WordDiff] {
                        let np = NormalizedPara::build(&p, case, ws, mode);
                        assert_partition(&p, &np);
                        assert_eq!(np.norm, expected, "text={text:?} case={case} ws={ws}");
                    }
                }
            }
        }
    }

    #[test]
    fn normalized_para_handles_empty_and_expanded_objects_and_broken_markers() {
        // Empty-text object (BookmarkStart): stays Object in both ParaKey and WordDiff.
        let mut p_bmk = Paragraph::with_text("A ", CharProps::default());
        let at = p_bmk.len();
        p_bmk.insert_object(at, InlineObject::BookmarkStart { name: "b".into() }, &CharProps::default()).unwrap();
        let at = p_bmk.len();
        p_bmk.insert_text(at, "B", &CharProps::default()).unwrap();
        let np_pk = NormalizedPara::build(&p_bmk, false, false, NormMode::ParaKey);
        let np_wd = NormalizedPara::build(&p_bmk, false, false, NormMode::WordDiff);
        assert_partition(&p_bmk, &np_pk);
        assert_partition(&p_bmk, &np_wd);
        assert_eq!(np_pk.norm, "a \u{FFFC}b");
        assert_eq!(np_wd.norm, "a \u{FFFC}b");

        // Text-bearing object (Field) and PositionalTab: Object in ParaKey, Expanded in WordDiff.
        let mut p_fld = Paragraph::with_text("A ", CharProps::default());
        let at = p_fld.len();
        p_fld
            .insert_object(
                at,
                InlineObject::Field {
                    instr: "MERGEFIELD X".into(),
                    result: "  ΟΣ  ".into(),
                    locked: false,
                    dirty: false,
                    code: false,
                    form: String::new(),
                },
                &CharProps::default(),
            )
            .unwrap();
        let at = p_fld.len();
        p_fld.insert_text(at, " B", &CharProps::default()).unwrap();
        let np_pk = NormalizedPara::build(&p_fld, false, false, NormMode::ParaKey);
        let np_wd = NormalizedPara::build(&p_fld, false, false, NormMode::WordDiff);
        assert_partition(&p_fld, &np_pk);
        assert_partition(&p_fld, &np_wd);
        assert_eq!(np_pk.norm, "a \u{FFFC} b");
        assert_eq!(np_wd.norm, "a ος b");
        assert!(np_wd.spans.iter().any(|s| matches!(s.kind, NormSpanKind::Expanded { .. })));

        // Broken OBJ marker with no matching object in `p.objects`.
        let mut p_broken = Paragraph::new();
        p_broken.text = format!("X{OBJ}Y");
        p_broken.runs.push(wordcraft_doc::Run { len: p_broken.text.len(), props: CharProps::default() });
        let np_pk = NormalizedPara::build(&p_broken, false, false, NormMode::ParaKey);
        let np_wd = NormalizedPara::build(&p_broken, false, false, NormMode::WordDiff);
        assert_partition(&p_broken, &np_pk);
        assert_partition(&p_broken, &np_wd);
        assert_eq!(np_pk.norm, "x\u{FFFC}y");
        assert_eq!(np_wd.norm, "x\u{FFFD}y");
    }

    #[test]
    fn token_key_concatenation_invariant_holds_on_reproducer_set() {
        let parts = BTreeMap::new();
        let plain_cases = [
            "",
            "   ",
            "The dog sat.",
            "ΟΣ",
            "οσ",
            "ΟΣ A",
            "ος B",
            "Ος B",
            "ΟΣ B",
            "foo bar",
            "baz bar",
            "X aẞbcd",
            "Y aßbcd",
            "hello world",
            "hello",
            "A\tB X",
            "A B Y",
            "i\u{307}",
            "İ",
            "A  B",
            "a  b",
            "  leading and trailing  ",
        ];
        for text in plain_cases {
            let p = Paragraph::with_text(text, CharProps::default());
            for case in [true, false] {
                for ws in [true, false] {
                    for chars in [true, false] {
                        assert_token_key_concat_invariant_for_test(&parts, &p, case, ws, chars);
                    }
                }
            }
        }

        // Object-bearing reproducers: Bookmark, Image, Field, PositionalTab.
        let mut p_bmk_space = Paragraph::with_text("A ", CharProps::default());
        let at = p_bmk_space.len();
        p_bmk_space.insert_object(at, InlineObject::BookmarkStart { name: "b".into() }, &CharProps::default()).unwrap();
        let at = p_bmk_space.len();
        p_bmk_space.insert_text(at, "B", &CharProps::default()).unwrap();

        let mut p_bmk_tight = Paragraph::with_text("A", CharProps::default());
        let at = p_bmk_tight.len();
        p_bmk_tight.insert_object(at, InlineObject::BookmarkStart { name: "b".into() }, &CharProps::default()).unwrap();
        let at = p_bmk_tight.len();
        p_bmk_tight.insert_text(at, "B", &CharProps::default()).unwrap();

        let mut p_fld = Paragraph::with_text("A ", CharProps::default());
        let at = p_fld.len();
        p_fld
            .insert_object(
                at,
                InlineObject::Field { instr: "X".into(), result: "  ΟΣ  ".into(), locked: false, dirty: false, code: false, form: String::new() },
                &CharProps::default(),
            )
            .unwrap();
        let at = p_fld.len();
        p_fld.insert_text(at, " B", &CharProps::default()).unwrap();

        for p in [&p_bmk_space, &p_bmk_tight, &p_fld] {
            for case in [true, false] {
                for ws in [true, false] {
                    for chars in [true, false] {
                        assert_token_key_concat_invariant_for_test(&parts, p, case, ws, chars);
                    }
                }
            }
        }

        // Exact trace checks from Section 7.4:
        let (n_os, k_os) = assert_token_key_concat_invariant_for_test(&parts, &Paragraph::with_text("ΟΣ", CharProps::default()), false, true, true);
        let (n_os2, k_os2) = assert_token_key_concat_invariant_for_test(&parts, &Paragraph::with_text("οσ", CharProps::default()), false, true, true);
        assert_eq!(n_os, "ος");
        assert_eq!(n_os2, "οσ");
        assert_eq!(k_os, vec!["ο", "ς"]);
        assert_eq!(k_os2, vec!["ο", "σ"]);

        let (_, k_bmk_a) = assert_token_key_concat_invariant_for_test(&parts, &p_bmk_space, true, false, false);
        let (_, k_bmk_b) = assert_token_key_concat_invariant_for_test(&parts, &p_bmk_tight, true, false, false);
        assert_eq!(k_bmk_a, vec!["A ", "\u{FFFC}", "B"]);
        assert_eq!(k_bmk_b, vec!["A", "\u{FFFC}", "B"]);

        let (_, k_hw) =
            assert_token_key_concat_invariant_for_test(&parts, &Paragraph::with_text("hello world", CharProps::default()), true, false, false);
        assert_eq!(k_hw, vec!["hello ", "world"]);

        let (_, k_tab) =
            assert_token_key_concat_invariant_for_test(&parts, &Paragraph::with_text("A\tB X", CharProps::default()), true, false, false);
        assert_eq!(k_tab, vec!["A ", "B ", "X"]);
    }
}
