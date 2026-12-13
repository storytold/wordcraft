use std::collections::{BTreeMap, BTreeSet};

use super::{
    Arc, Block, CharProps, CmdError, CmdResult, Document, InlineObject, Paragraph, RevisionKind, Selection, Session, StoryRef, Value, json, p,
    para_block,
};
use wordcraft_doc::para::OBJ;
use wordcraft_doc::section::{HeaderSet, SectionProps};

/// Compare and Combine take the same settings.
pub(super) const COMPARE_PARAMS: &str = r#"{"path"?: string (revised document), "text"?: string (revised text), "original"?: string (original document; default: this one), "author"?: string (label changes with), "caseChanges"?: bool, "whiteSpace"?: bool, "formatting"?: bool (default true: differences count), "level"?: "word|character" (character: paragraphs over 2000 characters fall back to word; see characterFallback/notHonoured), "showIn"?: "original|revised|new" (revised/new: an untitled document), "moves"|"comments"|"tables"|"headersFooters"|"textBoxes"|"fields"?: bool (accepted; not honoured yet except tables, always compared), "footnotes"?: bool (default true: compare footnotes and endnotes)}"#;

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
}

impl CompareOptions {
    /// The text a comparison sees: case folded and white space collapsed as the options say.
    fn key(&self, t: &str) -> String {
        let t = if self.white_space { t.to_string() } else { t.split_whitespace().collect::<Vec<_>>().join(" ") };
        if self.case { t } else { t.to_lowercase() }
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
    changes: usize,
    plain_revised: bool,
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
/// fallback count in `"characterFallback"`, and includes `"level"` in `"notHonoured"`. When a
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
    if let Some(path) = p::str(v, "original") {
        let doc = crate::io::open_path(std::path::Path::new(path)).map_err(CmdError::Failed)?;
        s.doc = doc;
        s.doc.ensure_nonempty();
        s.note_body_replaced();
        s.math = None;
    }
    let level = p::str(v, "level").unwrap_or("word");
    let opts = CompareOptions {
        case: p::bool(v, "caseChanges").unwrap_or(true),
        white_space: p::bool(v, "whiteSpace").unwrap_or(true),
        formatting: p::bool(v, "formatting").unwrap_or(true),
        characters: matches!(level, "character" | "char"),
    };
    let compare_notes = p::bool(v, "footnotes").unwrap_or(true);
    let mut not_honoured: Vec<&str> =
        ["moves", "comments", "headersFooters", "textBoxes", "fields"].into_iter().filter(|k| v.get(*k).is_some()).collect();
    let author = p::str(v, "author").map(str::trim).filter(|a| !a.is_empty()).map(str::to_string).unwrap_or_else(|| s.author.clone());
    let date = crate::cmd::now_iso();
    let mut budget = MAX_COMPARE_CELLS;
    let mut revised = revised;
    let mut raw_media = std::mem::take(&mut revised.media);
    let mut media_map = BTreeMap::new();
    let notes = prepare_notes(&mut s.doc, &mut revised, &mut raw_media, &mut media_map, &opts, compare_notes);
    let old: Vec<Arc<Block>> = s.doc.body.clone();
    let mut new: Vec<Arc<Block>> = if revised.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox) {
        let mut frag = revised.body_fragment();
        for b in &mut frag.blocks {
            remap_block_media(b, &mut |k| adopt_media_key(&mut s.doc, &mut raw_media, &mut media_map, k));
        }
        for part in frag.parts.values_mut() {
            for b in &mut part.blocks {
                remap_block_media(Arc::make_mut(b), &mut |k| adopt_media_key(&mut s.doc, &mut raw_media, &mut media_map, k));
            }
        }
        // The revised document's text boxes get stories of their own in the result, so its
        // boxes never show a story of the original's (or none at all).
        s.doc.adopt_fragment(&frag).into_iter().map(Arc::new).collect()
    } else {
        for b in &mut revised.body {
            remap_block_media(Arc::make_mut(b), &mut |k| adopt_media_key(&mut s.doc, &mut raw_media, &mut media_map, k));
        }
        std::mem::take(&mut revised.body)
    };
    // Its paragraphs name the revised document's lists: they name the result's (the original's
    // where the definitions match), so a copied paragraph keeps its list and its number (#6900).
    s.doc.adopt_lists(&revised.numbering, &mut new);
    s.doc.revisions.push(crate::cmd::made_revision(RevisionKind::Insert, author.clone(), date.clone()));
    let ins = (s.doc.revisions.len() - 1) as u32;
    s.doc.revisions.push(crate::cmd::made_revision(RevisionKind::Delete, author.clone(), date.clone()));
    let del = (s.doc.revisions.len() - 1) as u32;
    let mut char_fallbacks = 0usize;
    let mut table_fallbacks = 0usize;
    let (out, changes) = {
        let mut ctx = DiffCtx {
            ins,
            del,
            opts: &opts,
            author: &author,
            date: &date,
            budget: &mut budget,
            char_fallbacks: &mut char_fallbacks,
            table_fallbacks: &mut table_fallbacks,
            changes: 0,
            plain_revised,
        };
        let mut body_trace = BodySectionTrace::default();
        let mut out = diff_blocks(&mut s.doc, &old, &new, &mut ctx, 0, Some(&mut body_trace));
        reconcile_deleted_sections(&mut s.doc, (&old, &new), &revised, (&mut raw_media, &mut media_map), &body_trace, &mut out, &mut ctx);
        if compare_notes {
            diff_notes(&mut s.doc, &revised, &mut raw_media, &mut media_map, &notes, &mut ctx);
        }
        (out, ctx.changes)
    };
    s.doc.body = out;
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
    s.sel = Selection::caret(s.doc.start_of(StoryRef::Body));
    Ok(json!({
        "changes": changes,
        "author": author,
        "notHonoured": not_honoured,
        "characterFallback": char_fallbacks,
    }))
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
) -> NotePlan {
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
        let adopted = adopt_revised_blocks(doc, revised, raw_media, media_map, &blocks);
        if let Some(part) = doc.parts.get_mut(&new_id) {
            part.blocks = adopted;
        }
    }
    NotePlan { paired: paired_notes, inserted: inserted_notes, deleted: deleted_notes }
}

/// Diffs paired footnotes/endnotes and marks inserted or deleted note parts in `doc`.
fn diff_notes(
    doc: &mut Document,
    revised: &Document,
    raw_media: &mut BTreeMap<String, Arc<Vec<u8>>>,
    media_map: &mut BTreeMap<String, String>,
    notes: &NotePlan,
    ctx: &mut DiffCtx<'_>,
) {
    for &(orig_id, rev_id) in &notes.paired {
        let orig_blocks = doc.parts.get(&orig_id).map(|p| p.blocks.clone()).unwrap_or_default();
        let rev_blocks_raw = revised.parts.get(&rev_id).map(|p| p.blocks.clone()).unwrap_or_default();
        let rev_blocks = adopt_revised_blocks(doc, revised, raw_media, media_map, &rev_blocks_raw);
        let note_out = diff_blocks(doc, &orig_blocks, &rev_blocks, ctx, 0, None);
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
}

/// Clears tracked revision metadata from a block tree so foreign revision indices from `revised`
/// never leak into the comparison result document.
fn strip_block_revisions(b: &mut Block) {
    let mut stack = vec![b];
    while let Some(block) = stack.pop() {
        match block {
            Block::Para(p) => {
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
/// text-box stories and referenced media from `revised` / `raw_media`.
fn adopt_revised_blocks(
    doc: &mut Document,
    revised: &Document,
    raw_media: &mut BTreeMap<String, Arc<Vec<u8>>>,
    media_map: &mut BTreeMap<String, String>,
    blocks: &[Arc<Block>],
) -> Vec<Arc<Block>> {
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
        return frag_blocks.into_iter().map(Arc::new).collect();
    }
    let frag = wordcraft_doc::edit::Fragment::new(frag_blocks, parts, BTreeMap::new());
    doc.adopt_fragment(&frag).into_iter().map(Arc::new).collect()
}

/// Top-level body alignment facts captured by [`diff_blocks`] for [`reconcile_deleted_sections`].
#[derive(Default)]
struct BodySectionTrace {
    /// Matched `(old_block_idx, new_block_idx)` pairs from `Op::Same` and changed paragraph pairs
    /// that share body content (or match section breaks on both sides).
    block_matches: Vec<(usize, usize)>,
    /// `(out_block_idx, old_block_idx)` for each section-break paragraph in `out` originating from `old`.
    out_breaks: Vec<(usize, usize)>,
}

/// Strip revision bookkeeping and header/footer story references from section properties.
fn strip_section(s: &SectionProps) -> SectionProps {
    SectionProps { fmt_change: None, headers: HeaderSet::default(), footers: HeaderSet::default(), ..s.clone() }
}

/// Clear foreign header/footer part IDs and revision bookkeeping on a section inserted from `revised`.
fn sanitize_inserted_section(s: &SectionProps) -> SectionProps {
    strip_section(s)
}

/// Build the merged section properties for a matched paragraph pair `(sa, sb)`: preserves the
/// original section's header/footer part IDs (in `doc`'s ID space) and tracks any non-header/footer
/// section property changes via `fmt_change`.
fn merge_matched_section(doc: &mut Document, sa: &SectionProps, sb: &SectionProps, ctx: &mut DiffCtx<'_>) -> (SectionProps, bool) {
    if ctx.plain_revised {
        let mut s = sa.clone();
        s.fmt_change = None;
        return (s, false);
    }
    let old_stripped = strip_section(sa);
    let new_stripped = strip_section(sb);
    let fmt_change = fmt_prop_change(doc, ctx, old_stripped, &new_stripped);
    let changed = fmt_change.is_some();
    (SectionProps { headers: sa.headers, footers: sa.footers, fmt_change, ..new_stripped }, changed)
}

/// Reconciles `p.section` for a matched top-level paragraph pair `(pa, pb)`.
///
/// When `pa` carried an inline section break that `pb` removed, keeps `sa` on `p` with a deleted
/// paragraph mark and returns a trailing empty separator paragraph with an inserted paragraph mark:
/// Reject All drops the separator and restores the break on `p` itself, while Accept All joins `p`
/// with the separator (absorbing `sa` into the following section without merging the next
/// surviving paragraph into `p`).
///
/// Symmetrically, when `pb` adds an inline section break to a paragraph `pa` that had none, marks
/// `p`'s paragraph mark deleted and returns a trailing empty separator paragraph carrying the
/// inserted break with an inserted paragraph mark: Accept All joins `p` with the separator (placing
/// the break on `p` itself), while Reject All drops the separator and leaves `p` without a break.
fn apply_matched_section(
    doc: &mut Document,
    pa: &Paragraph,
    pb: &Paragraph,
    p: &mut Paragraph,
    ctx: &mut DiffCtx<'_>,
    count_change: bool,
) -> Option<Paragraph> {
    match (pa.section.as_deref(), pb.section.as_deref()) {
        (Some(sa), Some(sb)) => {
            let (merged, changed) = merge_matched_section(doc, sa, sb, ctx);
            if changed && count_change {
                ctx.changes = ctx.changes.saturating_add(1);
            }
            p.section = Some(Box::new(merged));
            None
        }
        (Some(sa), None) => {
            p.section = Some(Box::new(SectionProps { fmt_change: None, ..sa.clone() }));
            p.mark.ins = None;
            p.mark.del = Some(ctx.del);
            let mut sep = Paragraph::new();
            let src = if ctx.plain_revised { pa } else { pb };
            sep.props = src.props.formatting();
            sep.mark = CharProps { ins: Some(ctx.ins), ..strip_char_revisions(&src.mark) };
            if count_change {
                ctx.changes = ctx.changes.saturating_add(1);
            }
            Some(sep)
        }
        (None, Some(sb)) => {
            p.section = None;
            p.mark.ins = None;
            p.mark.del = Some(ctx.del);
            let mut sep = Paragraph::new();
            sep.props = pb.props.formatting();
            sep.mark = CharProps { ins: Some(ctx.ins), ..strip_char_revisions(&pb.mark) };
            sep.section = Some(Box::new(sanitize_inserted_section(sb)));
            if count_change {
                ctx.changes = ctx.changes.saturating_add(1);
            }
            Some(sep)
        }
        (None, None) => {
            p.section = None;
            None
        }
    }
}

/// Whether `b` is an empty top-level paragraph whose sole role is carrying a section break.
fn is_empty_section_break(b: Option<&Block>) -> bool {
    matches!(b, Some(Block::Para(p)) if p.is_empty() && p.section.is_some())
}

/// Applies section reconciliation for a matched paragraph pair `(pa, pb)` onto `p`, pushes `p`
/// (and any inserted paragraph-mark separator for a removed inline break) into `out`, and records
/// break indices in `body_trace`.
fn push_matched_para(
    doc: &mut Document,
    (pa, pb): (&Paragraph, &Paragraph),
    mut p: Paragraph,
    (old_idx, count_change): (usize, bool),
    (out, body_trace): (&mut Vec<Arc<Block>>, Option<&mut BodySectionTrace>),
    ctx: &mut DiffCtx<'_>,
) {
    let extra_sep = if body_trace.is_some() { apply_matched_section(doc, pa, pb, &mut p, ctx, count_change) } else { None };
    if let Some(trace) = body_trace
        && pa.section.is_some()
    {
        trace.out_breaks.push((out.len(), old_idx));
    }
    out.push(para_block(p));
    if let Some(sep) = extra_sep {
        out.push(para_block(sep));
    }
}

/// Compare two block slices (`old` vs `new`) at table nesting `depth`, emitting tracked changes.
fn diff_blocks(
    doc: &mut Document,
    old: &[Arc<Block>],
    new: &[Arc<Block>],
    ctx: &mut DiffCtx<'_>,
    depth: usize,
    mut body_trace: Option<&mut BodySectionTrace>,
) -> Vec<Arc<Block>> {
    let track_sections = body_trace.is_some();
    let key = |b: &Arc<Block>| match &**b {
        Block::Para(p) if track_sections && p.is_empty() && p.section.is_some() => "\u{0}sect\u{0}".to_string(),
        Block::Para(p) => ctx.opts.key(&p.plain_text()),
        // Tables match as a whole, by their text.
        Block::Table(_) => format!("\u{0}table\u{0}{}", ctx.opts.key(&block_text(b, depth))),
    };
    let ops = lcs_ops(&old.iter().map(key).collect::<Vec<_>>(), &new.iter().map(key).collect::<Vec<_>>(), ctx.budget);
    let mut out: Vec<Arc<Block>> = Vec::new();
    let (mut i, mut j, mut k) = (0usize, 0usize, 0usize);
    while k < ops.len() {
        match ops.get(k) {
            Some(Op::Same) => {
                let (a, b) = (old.get(i), new.get(j));
                // The revised block, with its formatting and object changes tracked.
                if let (Some(Block::Para(pa)), Some(Block::Para(pb))) = (a.map(|x| &**x), b.map(|x| &**x)) {
                    if !same_objects(&doc.parts, ctx.opts, pa, pb) {
                        // Same text, but objects (text boxes, pictures…) differ: diffed, so the
                        // original's objects aren't lost.
                        let p = word_diff(doc, pa, pb, ctx);
                        if let Some(trace) = body_trace.as_deref_mut()
                            && ((pa.section.is_some() && pb.section.is_some())
                                // An Op::Same pair has equal visible-text keys by construction
                                // (LCS matched on them), so any non-whitespace text is exact
                                // visible-text evidence even when the objects differ and the
                                // text has no alphanumeric word (e.g. a section-sign paragraph).
                                // Object-only pairs (blank text) still need the shared-body
                                // evidence check.
                                || !pa.plain_text().trim().is_empty()
                                || paragraphs_share_body_content(&doc.parts, ctx.opts, pa, pb, ctx.budget))
                        {
                            trace.block_matches.push((i, j));
                        }
                        push_matched_para(doc, (pa, pb), p, (i, false), (&mut out, body_trace.as_deref_mut()), ctx);
                        ctx.changes = ctx.changes.saturating_add(1);
                    } else {
                        if let Some(trace) = body_trace.as_deref_mut() {
                            // Identical blocks are body evidence — except a pair whose only
                            // content is payload-free end markers (field end / control end) with
                            // blank text: those markers are identical across unrelated fields
                            // and controls, so the pair alone must not claim a section slot.
                            // An explicit break match on both sides still counts.
                            let end_markers_only = !(pa.section.is_some() && pb.section.is_some())
                                && (!pa.objects.is_empty() || !pb.objects.is_empty())
                                && pa.objects.iter().chain(pb.objects.iter()).all(|o| matches!(o, InlineObject::FieldEnd | InlineObject::ControlEnd))
                                && pa.plain_text().trim().is_empty();
                            if !end_markers_only {
                                trace.block_matches.push((i, j));
                            }
                        }
                        let mut p = pb.clone();
                        if ctx.opts.formatting && pa.text == pb.text {
                            let before = doc.revisions.len();
                            crate::cmd::fmt_revisions::compare_formatting(pa, &mut p, &mut doc.revisions, ctx.author, ctx.date);
                            if doc.revisions.len() > before || p != *pb {
                                ctx.changes = ctx.changes.saturating_add(1);
                            }
                        }
                        push_matched_para(doc, (pa, pb), p, (i, true), (&mut out, body_trace.as_deref_mut()), ctx);
                    }
                } else if let (Some(Block::Table(ta)), Some(Block::Table(tb))) = (a.map(|x| &**x), b.map(|x| &**x)) {
                    if let Some(trace) = body_trace.as_deref_mut() {
                        trace.block_matches.push((i, j));
                    }
                    diff_matched_table(doc, (a, ta), (b, tb), ctx, depth, &mut out);
                } else if let Some(x) = b.or(a) {
                    if let Some(trace) = body_trace.as_deref_mut() {
                        trace.block_matches.push((i, j));
                    }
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
                    let (a, b) = (if x < dels { old.get(i + x) } else { None }, if x < inss { new.get(j + x) } else { None });
                    let (a_ref, b_ref) = (a.map(|v| &**v), b.map(|v| &**v));
                    let break_mismatch = track_sections && (is_empty_section_break(a_ref) != is_empty_section_break(b_ref));
                    match (a_ref, b_ref) {
                        (Some(Block::Para(pa)), Some(Block::Para(pb))) if !break_mismatch => {
                            let p = word_diff(doc, pa, pb, ctx);
                            if let Some(trace) = body_trace.as_deref_mut()
                                && ((pa.section.is_some() && pb.section.is_some())
                                    || paragraphs_share_body_content(&doc.parts, ctx.opts, pa, pb, ctx.budget))
                            {
                                trace.block_matches.push((i + x, j + x));
                            }
                            push_matched_para(doc, (pa, pb), p, (i + x, false), (&mut out, body_trace.as_deref_mut()), ctx);
                        }
                        _ => {
                            if let Some(blk) = a {
                                if let Some(trace) = body_trace.as_deref_mut()
                                    && matches!(&**blk, Block::Para(p) if p.section.is_some())
                                {
                                    trace.out_breaks.push((out.len(), i + x));
                                }
                                out.push(Arc::new(mark_block(
                                    blk,
                                    &|c| {
                                        // An existing deletion is another author's: keep their revision
                                        // stamp instead of re-attributing the paragraph to this compare.
                                        c.del.get_or_insert(ctx.del);
                                    },
                                    &|_| {},
                                )));
                            }
                            if let Some(blk) = b {
                                let mut marked = mark_block(blk, &|c| c.ins = Some(ctx.ins), &|c| c.del = None);
                                if track_sections
                                    && let Block::Para(p) = &mut marked
                                    && let Some(sec) = p.section.as_deref_mut()
                                {
                                    *sec = sanitize_inserted_section(sec);
                                }
                                out.push(Arc::new(marked));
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
    out
}

/// Maximum DP matrix cells for section alignment; documents with more sections fall back to
/// greedy in-order matching so hostile inputs cannot allocate unbounded tables.
const MAX_SECTION_ALIGN_CELLS: usize = 10_000;

/// Maximum candidate score evaluations per surviving-block gap in [`align_sections_greedy`];
/// once exhausted, remaining breaks in that gap degrade to a legal carrier-preserving mapping
/// without rescanning or scoring.
const MAX_GREEDY_GAP_WORK: usize = 10_000;

/// Maximum text-box nesting depth signed inside a header/footer signature so hostile non-cyclic
/// chains cannot overflow the call stack.
const MAX_HF_STORY_DEPTH: usize = 32;

/// Structural and formatting-aware signature of a header or footer part so section alignment and
/// inheritance checks distinguish formatting, paragraph properties, hyperlinks, objects,
/// referenced text-box stories, and tables even when plain text matches.
#[derive(PartialEq)]
struct HfPartSig {
    blocks: Vec<HfBlockSig>,
}

/// Structural and content-keyed media signature of a text-box story referenced from a header or
/// footer inline object, independent of raw part IDs.
#[derive(PartialEq)]
enum HfStorySig {
    Missing,
    /// Back-edge to an active ancestor story at `rel_depth` frames up the stack (`0` = self-cycle).
    Cycle(usize),
    DepthLimit,
    Part(HfPartSig),
}

/// Header/footer signature for an inline object: the cloned object with media keys canonicalized
/// by byte content and text-box story IDs cleared, paired with `(shape_idx, story_sig)` entries
/// recording which visited shape in deterministic traversal order owns each referenced text-box
/// story.
#[derive(PartialEq)]
struct HfObjSig {
    obj: Box<InlineObject>,
    stories: Vec<(usize, HfStorySig)>,
}

#[derive(PartialEq)]
struct HfParaSig {
    props: wordcraft_doc::props::ParaProps,
    mark: CharProps,
    runs: Vec<(String, CharProps)>,
    objects: Vec<HfObjSig>,
}

#[derive(PartialEq)]
struct HfTableSig {
    props: wordcraft_doc::props::TableProps,
    grid: Vec<f32>,
    rows: Vec<(wordcraft_doc::props::RowProps, Vec<(wordcraft_doc::props::CellProps, Vec<HfBlockSig>)>)>,
}

#[derive(PartialEq)]
enum HfBlockSig {
    Para(Box<HfParaSig>),
    Table(Box<HfTableSig>),
}

/// Compact interned identifier for a deduplicated [`HfPartSig`].
type HfSigId = u32;

/// Which side of a comparison an [`HfMediaLookup`] resolves source media keys against.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HfMediaSide {
    Orig,
    Rev,
}

/// Read-only view of one document's media table for content-based header/footer picture signing.
#[derive(Clone, Copy)]
struct HfMediaLookup<'a> {
    side: HfMediaSide,
    primary: &'a BTreeMap<String, Arc<Vec<u8>>>,
    mapped: Option<(&'a BTreeMap<String, String>, &'a BTreeMap<String, Arc<Vec<u8>>>)>,
    fallback: Option<&'a BTreeMap<String, Arc<Vec<u8>>>>,
}

impl<'a> HfMediaLookup<'a> {
    fn orig(media: &'a BTreeMap<String, Arc<Vec<u8>>>) -> Self {
        Self { side: HfMediaSide::Orig, primary: media, mapped: None, fallback: None }
    }

    fn rev(
        primary: &'a BTreeMap<String, Arc<Vec<u8>>>,
        mapped: Option<(&'a BTreeMap<String, String>, &'a BTreeMap<String, Arc<Vec<u8>>>)>,
        fallback: Option<&'a BTreeMap<String, Arc<Vec<u8>>>>,
    ) -> Self {
        Self { side: HfMediaSide::Rev, primary, mapped, fallback }
    }

    fn get(&self, key: &str) -> Option<&'a Arc<Vec<u8>>> {
        if let Some((map, doc_media)) = self.mapped
            && let Some(mapped_key) = map.get(key)
            && let Some(bytes) = doc_media.get(mapped_key)
        {
            return Some(bytes);
        }
        self.primary.get(key).or_else(|| self.fallback.and_then(|f| f.get(key)))
    }
}

/// Deduplicates referenced header/footer media blobs by exact byte content so signatures compare
/// pictures by content across documents (detecting a changed picture under the same key while
/// preserving equal-content reuse across different keys) without mutating `doc.media`, caching
/// canonical IDs per `(side, source_key)` so repeated references to one blob are hashed once per
/// side.
#[derive(Default)]
struct HfMediaInterner {
    blobs: Vec<Arc<Vec<u8>>>,
    buckets: std::collections::HashMap<u64, Vec<u32>>,
    orig_keys: std::collections::HashMap<String, String>,
    rev_keys: std::collections::HashMap<String, String>,
    #[cfg(test)]
    blob_hashes: usize,
}

impl HfMediaInterner {
    /// Returns a canonical content key for `key` resolved through `lookup`.
    fn canonical_key(&mut self, key: &str, lookup: HfMediaLookup<'_>) -> String {
        let cached = match lookup.side {
            HfMediaSide::Orig => self.orig_keys.get(key),
            HfMediaSide::Rev => self.rev_keys.get(key),
        };
        if let Some(canonical) = cached {
            return canonical.clone();
        }
        let canonical = if let Some(bytes) = lookup.get(key) {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            bytes.as_slice().hash(&mut h);
            #[cfg(test)]
            {
                self.blob_hashes = self.blob_hashes.saturating_add(1);
            }
            let hash = h.finish();
            let existing_id = self.buckets.get(&hash).and_then(|ids| {
                ids.iter().copied().find(|&id| {
                    self.blobs.get(id as usize).is_some_and(|existing| Arc::ptr_eq(existing, bytes) || existing.as_slice() == bytes.as_slice())
                })
            });
            let id = if let Some(id) = existing_id {
                id
            } else {
                let id = u32::try_from(self.blobs.len()).unwrap_or(u32::MAX);
                self.blobs.push(Arc::clone(bytes));
                self.buckets.entry(hash).or_default().push(id);
                id
            };
            format!("\u{0}media:{id}")
        } else {
            format!("\u{0}missing:{key}")
        };
        match lookup.side {
            HfMediaSide::Orig => {
                self.orig_keys.insert(key.to_string(), canonical.clone());
            }
            HfMediaSide::Rev => {
                self.rev_keys.insert(key.to_string(), canonical.clone());
            }
        }
        canonical
    }
}

/// Deduplicates header/footer signatures across both sides of a comparison into compact
/// [`HfSigId`] values so inherited or repeated parts are built once per part ID and section
/// alignment compares integer IDs in O(1) instead of cloning and re-comparing full part trees.
#[derive(Default)]
struct HfSigInterner {
    sigs: Vec<HfPartSig>,
    buckets: std::collections::HashMap<u64, Vec<HfSigId>>,
    media: HfMediaInterner,
    built_parts: usize,
    #[cfg(test)]
    eq_probes: usize,
}

impl HfSigInterner {
    /// Returns the interned ID for `sig`, preserving exact [`PartialEq`] semantics.
    fn intern(&mut self, sig: HfPartSig) -> HfSigId {
        let hash = hf_sig_hash(&sig);
        if let Some(ids) = self.buckets.get(&hash) {
            for &id in ids {
                #[cfg(test)]
                {
                    self.eq_probes = self.eq_probes.saturating_add(1);
                }
                if self.sigs.get(id as usize).is_some_and(|existing| existing == &sig) {
                    return id;
                }
            }
        }
        let id = u32::try_from(self.sigs.len()).unwrap_or(u32::MAX);
        self.sigs.push(sig);
        self.buckets.entry(hash).or_default().push(id);
        id
    }

    /// Resolves and caches a single part's interned signature ID in `part_cache`, building its
    /// [`HfPartSig`] at most once per unique part ID in that document.
    fn intern_part(
        &mut self,
        parts: &BTreeMap<u32, wordcraft_doc::Part>,
        media_lookup: HfMediaLookup<'_>,
        part_cache: &mut BTreeMap<u32, Option<HfSigId>>,
        id: u32,
        opts: &CompareOptions,
    ) -> Option<HfSigId> {
        if let Some(&cached) = part_cache.get(&id) {
            return cached;
        }
        let sig = hf_part_signature(parts, id, opts, &mut self.media, media_lookup).map(|s| {
            self.built_parts = self.built_parts.saturating_add(1);
            self.intern(s)
        });
        part_cache.insert(id, sig);
        sig
    }
}

/// Hashes an `f32` compatibly with IEEE-754 equality (`-0.0 == 0.0`).
fn hash_f32<H: std::hash::Hasher>(h: &mut H, v: f32) {
    use std::hash::Hash;
    let bits = if v == 0.0 { 0.0f32.to_bits() } else { v.to_bits() };
    bits.hash(h);
}

/// Hashes an `Option<f32>` compatibly with IEEE-754 equality.
fn hash_opt_f32<H: std::hash::Hasher>(h: &mut H, v: Option<f32>) {
    use std::hash::Hash;
    v.is_some().hash(h);
    if let Some(x) = v {
        hash_f32(h, x);
    }
}

/// Hashes frequently varying character formatting fields compatibly with [`CharProps::eq`].
fn hash_char_props<H: std::hash::Hasher>(h: &mut H, fmt: &CharProps) {
    use std::hash::Hash;
    fmt.style.hash(h);
    fmt.font.hash(h);
    fmt.sym_font.hash(h);
    hash_opt_f32(h, fmt.size);
    fmt.bold.hash(h);
    fmt.italic.hash(h);
    fmt.underline.hash(h);
    fmt.underline_color.hash(h);
    fmt.strike.hash(h);
    fmt.double_strike.hash(h);
    fmt.color.hash(h);
    fmt.highlight.hash(h);
    fmt.shading.hash(h);
    fmt.vert_align.hash(h);
    fmt.caps.hash(h);
    fmt.small_caps.hash(h);
    fmt.hidden.hash(h);
    hash_opt_f32(h, fmt.spacing);
    hash_opt_f32(h, fmt.scale);
    hash_opt_f32(h, fmt.position);
    fmt.lang.hash(h);
    fmt.link.hash(h);
}

/// Hashes structural and formatting fields of header/footer block signatures so `a == b` always
/// implies `hash(a) == hash(b)`.
fn hash_hf_blocks<H: std::hash::Hasher>(h: &mut H, blocks: &[HfBlockSig]) {
    use std::hash::Hash;
    blocks.len().hash(h);
    for blk in blocks {
        match blk {
            HfBlockSig::Para(p) => {
                0u8.hash(h);
                p.props.style.hash(h);
                std::mem::discriminant(&p.props.align).hash(h);
                hash_opt_f32(h, p.props.indent_left);
                hash_opt_f32(h, p.props.indent_right);
                hash_opt_f32(h, p.props.indent_first);
                hash_opt_f32(h, p.props.space_before);
                hash_opt_f32(h, p.props.space_after);
                p.props.shading.hash(h);
                hash_char_props(h, &p.mark);
                p.runs.len().hash(h);
                for (text, fmt) in &p.runs {
                    text.hash(h);
                    hash_char_props(h, fmt);
                }
                p.objects.len().hash(h);
                let mut media_keys = Vec::new();
                for obj_sig in &p.objects {
                    media_keys.clear();
                    collect_object_media(&obj_sig.obj, &mut media_keys);
                    media_keys.hash(h);
                    obj_sig.stories.len().hash(h);
                    for (shape_idx, story) in &obj_sig.stories {
                        shape_idx.hash(h);
                        match story {
                            HfStorySig::Missing => 0u8.hash(h),
                            HfStorySig::Cycle(depth) => {
                                1u8.hash(h);
                                depth.hash(h);
                            }
                            HfStorySig::DepthLimit => 2u8.hash(h),
                            HfStorySig::Part(part_sig) => {
                                3u8.hash(h);
                                hash_hf_blocks(h, &part_sig.blocks);
                            }
                        }
                    }
                }
            }
            HfBlockSig::Table(t) => {
                1u8.hash(h);
                t.grid.len().hash(h);
                for &w in &t.grid {
                    hash_f32(h, w);
                }
                t.rows.len().hash(h);
                for (_, cells) in &t.rows {
                    cells.len().hash(h);
                    for (cell_props, cell_blocks) in cells {
                        if let Some(pic) = &cell_props.picture {
                            pic.media.hash(h);
                        }
                        hash_hf_blocks(h, cell_blocks);
                    }
                }
            }
        }
    }
}

/// Computes a fast bucket hash for [`HfPartSig`] consistent with [`PartialEq`].
fn hf_sig_hash(sig: &HfPartSig) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    hash_hf_blocks(&mut h, &sig.blocks);
    h.finish()
}

/// Metadata for one section extracted from a document's body blocks and `last_section`.
struct SectionInfo {
    /// Body block index carrying this section's break (`None` for `last_section`).
    break_block: Option<usize>,
    /// Inclusive end top-level body block index belonging to this section.
    end_block: usize,
    /// Section properties (`p.section` or `last_section`).
    props: SectionProps,
    /// Effective `(owner_section_idx, part_id)` for each of the 6 header/footer slots after
    /// resolving link-to-previous (`None` = inherit) chains.
    eff_slots: [Option<(usize, u32)>; 6],
    /// Interned content signature ID for each of the 6 effective slots (`None` when absent).
    eff_sig: [Option<HfSigId>; 6],
}

impl SectionInfo {
    /// The 6 explicit (non-inherited) header/footer part IDs of this section in fixed slot order:
    /// `[headers.default, headers.first, headers.even, footers.default, footers.first, footers.even]`.
    fn own_slots(&self) -> [Option<u32>; 6] {
        [
            self.props.headers.default,
            self.props.headers.first,
            self.props.headers.even,
            self.props.footers.default,
            self.props.footers.first,
            self.props.footers.even,
        ]
    }
}

/// Strip revision IDs from character properties while preserving formatting and hyperlinks.
fn strip_char_revisions(c: &CharProps) -> CharProps {
    CharProps { ins: None, del: None, fmt_change: None, ..c.clone() }
}

/// Normalizes a paragraph's runs for header/footer signatures.
///
/// When `opts.white_space` is false, collapses whitespace across formatting-run boundaries while
/// retaining each word separator's formatting association: leading/trailing whitespace and
/// redundant spaces collapse, while a significant separator between words (e.g. bold `"A "` +
/// regular `"B"` vs bold `"A"` + regular `"B"`) is preserved.
fn hf_para_runs_signature(p: &Paragraph, opts: &CompareOptions) -> Vec<(String, CharProps)> {
    let push_chunk = |runs: &mut Vec<(String, CharProps)>, text: &str, fmt: &CharProps| {
        if text.is_empty() {
            return;
        }
        if let Some((last_text, last_fmt)) = runs.last_mut()
            && last_fmt == fmt
        {
            last_text.push_str(text);
        } else {
            runs.push((text.to_string(), fmt.clone()));
        }
    };

    let mut runs: Vec<(String, CharProps)> = Vec::new();
    if opts.white_space {
        for (range, cp) in p.run_ranges() {
            let raw = p.text.get(range).unwrap_or_default();
            let fmt = strip_char_revisions(cp);
            if opts.case {
                push_chunk(&mut runs, raw, &fmt);
            } else {
                let folded = raw.to_lowercase();
                push_chunk(&mut runs, &folded, &fmt);
            }
        }
        return runs;
    }

    let mut seen_non_ws = false;
    let mut pending_ws: Option<CharProps> = None;
    for (range, cp) in p.run_ranges() {
        let raw = p.text.get(range).unwrap_or_default();
        let fmt = strip_char_revisions(cp);
        let mut word = String::new();
        for ch in raw.chars() {
            if ch.is_whitespace() {
                if !word.is_empty() {
                    if let Some(ws_fmt) = pending_ws.take() {
                        push_chunk(&mut runs, " ", &ws_fmt);
                    }
                    let out_word = if opts.case { std::mem::take(&mut word) } else { std::mem::take(&mut word).to_lowercase() };
                    push_chunk(&mut runs, &out_word, &fmt);
                    seen_non_ws = true;
                }
                if seen_non_ws && pending_ws.is_none() {
                    pending_ws = Some(fmt.clone());
                }
            } else {
                word.push(ch);
            }
        }
        if !word.is_empty() {
            if let Some(ws_fmt) = pending_ws.take() {
                push_chunk(&mut runs, " ", &ws_fmt);
            }
            let out_word = if opts.case { word } else { word.to_lowercase() };
            push_chunk(&mut runs, &out_word, &fmt);
            seen_non_ws = true;
        }
    }
    runs
}

/// Extracts and clears all text-box story IDs inside `root` (including nested groups) in
/// deterministic traversal order, pairing each extracted story ID with the owning shape's
/// traversal ordinal so moving a story between shapes in a group changes the signature, and
/// clears document-scoped drawing IDs (`extra.id`) on standalone shapes so identical header text
/// boxes from different documents compare equal.
fn take_object_story_ids(root: &mut InlineObject) -> Vec<(usize, u32)> {
    let mut ids = Vec::new();
    let mut shape_idx = 0usize;
    let mut todo = vec![(root, false)];
    while let Some((o, in_group)) = todo.pop() {
        match o {
            InlineObject::Shape { story, extra, .. } => {
                let idx = shape_idx;
                shape_idx = shape_idx.saturating_add(1);
                if let Some(id) = story.take() {
                    ids.push((idx, id));
                }
                if !in_group {
                    extra.id = 0;
                }
            }
            InlineObject::Group { children, .. } => {
                for child in children.iter_mut().rev() {
                    todo.push((&mut child.obj, true));
                }
            }
            _ => {}
        }
    }
    ids
}

/// Builds a structural and content-keyed media signature for a referenced text-box story,
/// guarding against cyclic story links and excessive nesting depth.
fn hf_story_signature(
    parts: &BTreeMap<u32, wordcraft_doc::Part>,
    story_id: u32,
    opts: &CompareOptions,
    media_interner: &mut HfMediaInterner,
    media_lookup: HfMediaLookup<'_>,
    active_stories: &mut Vec<u32>,
) -> HfStorySig {
    if let Some(rel_depth) = active_stories.iter().rev().position(|&id| id == story_id) {
        return HfStorySig::Cycle(rel_depth);
    }
    if active_stories.len() >= MAX_HF_STORY_DEPTH {
        return HfStorySig::DepthLimit;
    }
    let Some(part) = parts.get(&story_id) else {
        return HfStorySig::Missing;
    };
    active_stories.push(story_id);
    let blocks = hf_blocks_signature(parts, &part.blocks, opts, media_interner, media_lookup, 0, active_stories);
    active_stories.pop();
    HfStorySig::Part(HfPartSig { blocks })
}

/// Computes a header/footer signature for an inline object with referenced media keys
/// canonicalized by exact byte content and referenced text-box stories signed structurally.
fn hf_obj_sig(
    parts: &BTreeMap<u32, wordcraft_doc::Part>,
    o: &InlineObject,
    opts: &CompareOptions,
    media_interner: &mut HfMediaInterner,
    media_lookup: HfMediaLookup<'_>,
    active_stories: &mut Vec<u32>,
) -> HfObjSig {
    let mut obj = o.clone();
    let story_ids = take_object_story_ids(&mut obj);
    remap_object_media(&mut obj, &mut |k| Some(media_interner.canonical_key(k, media_lookup)));
    let stories = story_ids
        .into_iter()
        .map(|(shape_idx, id)| (shape_idx, hf_story_signature(parts, id, opts, media_interner, media_lookup, active_stories)))
        .collect();
    HfObjSig { obj: Box::new(obj), stories }
}

/// Builds a structural and formatting-aware signature for a slice of blocks in a header/footer.
fn hf_blocks_signature(
    parts: &BTreeMap<u32, wordcraft_doc::Part>,
    blocks: &[Arc<Block>],
    opts: &CompareOptions,
    media_interner: &mut HfMediaInterner,
    media_lookup: HfMediaLookup<'_>,
    depth: usize,
    active_stories: &mut Vec<u32>,
) -> Vec<HfBlockSig> {
    let mut out = Vec::with_capacity(blocks.len());
    for b in blocks {
        match &**b {
            Block::Para(p) => {
                let runs = hf_para_runs_signature(p, opts);
                let objects = p.objects.iter().map(|o| hf_obj_sig(parts, o, opts, media_interner, media_lookup, active_stories)).collect();
                out.push(HfBlockSig::Para(Box::new(HfParaSig { props: p.props.formatting(), mark: strip_char_revisions(&p.mark), runs, objects })));
            }
            Block::Table(t) if depth < wordcraft_doc::table::MAX_TABLE_DEPTH => {
                let rows = t
                    .rows
                    .iter()
                    .map(|r| {
                        let cells = r
                            .cells
                            .iter()
                            .map(|c| {
                                let mut cell_props = wordcraft_doc::props::CellProps { fmt_change: None, ..c.props.clone() };
                                if let Some(pic) = &mut cell_props.picture {
                                    pic.media = media_interner.canonical_key(&pic.media, media_lookup);
                                }
                                (cell_props, hf_blocks_signature(parts, &c.blocks, opts, media_interner, media_lookup, depth + 1, active_stories))
                            })
                            .collect();
                        (strip_row_props(&r.props), cells)
                    })
                    .collect();
                out.push(HfBlockSig::Table(Box::new(HfTableSig { props: strip_table_props(&t.props), grid: t.grid.clone(), rows })));
            }
            Block::Table(_) => {}
        }
    }
    out
}

/// Structural and formatting-aware signature for a header or footer part.
fn hf_part_signature(
    parts: &BTreeMap<u32, wordcraft_doc::Part>,
    id: u32,
    opts: &CompareOptions,
    media_interner: &mut HfMediaInterner,
    media_lookup: HfMediaLookup<'_>,
) -> Option<HfPartSig> {
    let part = parts.get(&id)?;
    let mut active_stories = vec![id];
    Some(HfPartSig { blocks: hf_blocks_signature(parts, &part.blocks, opts, media_interner, media_lookup, 0, &mut active_stories) })
}

/// Whether the body diff trace left any original section break marked deleted in `out`,
/// indicating a section-deletion candidate regardless of net section counts (e.g. equal or
/// increased counts from simultaneous section insertions).
fn has_deleted_section_break(trace: &BodySectionTrace, out: &[Arc<Block>], del: u32) -> bool {
    trace
        .out_breaks
        .iter()
        .any(|&(out_idx, _)| matches!(out.get(out_idx).map(|b| &**b), Some(Block::Para(p)) if p.section.is_some() && p.mark.del == Some(del)))
}

/// Collects section bounds, link-to-previous effective header/footer slots, and interned content
/// signature IDs. When `interner` is `Some`, each unique part ID referenced by this document is
/// hashed and built at most once; when `None` (plain-text revised comparison), signature building
/// is skipped.
fn collect_section_info(
    body: &[Arc<Block>],
    last_section: &SectionProps,
    parts: &BTreeMap<u32, wordcraft_doc::Part>,
    media_lookup: HfMediaLookup<'_>,
    opts: &CompareOptions,
    mut interner: Option<&mut HfSigInterner>,
) -> Vec<SectionInfo> {
    let mut raw: Vec<(Option<usize>, usize, SectionProps)> = Vec::new();
    for (idx, b) in body.iter().enumerate() {
        if let Block::Para(p) = &**b
            && let Some(sec) = p.section.as_deref()
        {
            raw.push((Some(idx), idx, sec.clone()));
        }
    }
    let last_end = body.len().saturating_sub(1);
    raw.push((None, last_end, last_section.clone()));

    let mut part_cache: BTreeMap<u32, Option<HfSigId>> = BTreeMap::new();
    let mut eff: [Option<(usize, u32)>; 6] = [None; 6];
    let mut eff_sig: [Option<HfSigId>; 6] = [None; 6];
    let mut out = Vec::with_capacity(raw.len());
    for (sec_idx, (break_block, end_block, props)) in raw.into_iter().enumerate() {
        let own = [props.headers.default, props.headers.first, props.headers.even, props.footers.default, props.footers.first, props.footers.even];
        for ((slot, sig_slot), own_id) in eff.iter_mut().zip(eff_sig.iter_mut()).zip(own) {
            if let Some(id) = own_id {
                *slot = Some((sec_idx, id));
                *sig_slot = interner.as_deref_mut().and_then(|int| int.intern_part(parts, media_lookup, &mut part_cache, id, opts));
            }
        }
        out.push(SectionInfo { break_block, end_block, props, eff_slots: eff, eff_sig });
    }
    out
}

/// Test-only stats for verifying signature interning cost and equivalence against direct
/// [`hf_part_signature`] comparison.
#[cfg(test)]
pub(super) struct SectionSigStats {
    pub built_parts: usize,
    pub unique_sigs: usize,
    pub sig_eq_probes: usize,
    pub media_blob_hashes: usize,
    pub orig_eff_sigs: Vec<[Option<HfSigId>; 6]>,
    pub rev_eff_sigs: Vec<[Option<HfSigId>; 6]>,
    pub direct_eq_matches_interned: bool,
}

#[cfg(test)]
pub(super) fn test_section_sig_stats_with_ws(orig: &Document, rev: &Document, white_space: bool, verify_direct: bool) -> SectionSigStats {
    let opts = CompareOptions { case: true, white_space, formatting: true, characters: false };
    let mut interner = HfSigInterner::default();
    let orig_media = HfMediaLookup::orig(&orig.media);
    let rev_media = HfMediaLookup::rev(&rev.media, None, None);
    let orig_secs = collect_section_info(&orig.body, &orig.last_section, &orig.parts, orig_media, &opts, Some(&mut interner));
    let rev_secs = collect_section_info(&rev.body, &rev.last_section, &rev.parts, rev_media, &opts, Some(&mut interner));
    let built_parts = interner.built_parts;
    let unique_sigs = interner.sigs.len();
    let sig_eq_probes = interner.eq_probes;
    let media_blob_hashes = interner.media.blob_hashes;

    let mut direct_ok = true;
    if verify_direct {
        let mut direct_media = HfMediaInterner::default();
        for o in &orig_secs {
            let o_direct = o.eff_slots.map(|e| e.and_then(|(_, id)| hf_part_signature(&orig.parts, id, &opts, &mut direct_media, orig_media)));
            for r in &rev_secs {
                let r_direct = r.eff_slots.map(|e| e.and_then(|(_, id)| hf_part_signature(&rev.parts, id, &opts, &mut direct_media, rev_media)));
                if (o.eff_sig == r.eff_sig) != (o_direct == r_direct) {
                    direct_ok = false;
                }
                for slot in 0..6 {
                    if (o.eff_sig[slot] == r.eff_sig[slot]) != (o_direct[slot] == r_direct[slot]) {
                        direct_ok = false;
                    }
                }
            }
        }
    }

    SectionSigStats {
        built_parts,
        unique_sigs,
        sig_eq_probes,
        media_blob_hashes,
        orig_eff_sigs: orig_secs.into_iter().map(|s| s.eff_sig).collect(),
        rev_eff_sigs: rev_secs.into_iter().map(|s| s.eff_sig).collect(),
        direct_eq_matches_interned: direct_ok,
    }
}

#[cfg(test)]
pub(super) fn test_section_sig_stats(orig: &Document, rev: &Document, verify_direct: bool) -> SectionSigStats {
    test_section_sig_stats_with_ws(orig, rev, true, verify_direct)
}

/// Test-only stats for verifying [`align_sections_greedy`] legality and candidate-scan work.
#[cfg(test)]
pub(super) struct GreedyAlignStats {
    pub pairs: Vec<(usize, usize)>,
    pub all_legal: bool,
    pub candidates_examined: usize,
}

/// Test-only entry point exercising [`OutBreakTopology::build`] + [`align_sections_greedy`] on a
/// synthetic `out` block slice, returning matched pairs, legality, and the number of candidate
/// positions examined before filtering.
#[cfg(test)]
pub(super) fn test_align_sections_greedy_with_stats(
    orig_body: &[Arc<Block>],
    out: &[Arc<Block>],
    out_breaks: &[(usize, usize)],
    rev_count: usize,
    score_of: &impl Fn(usize, usize) -> i64,
) -> GreedyAlignStats {
    let opts = CompareOptions { case: true, white_space: true, formatting: true, characters: false };
    let empty_parts = BTreeMap::new();
    let empty_media = BTreeMap::new();
    let orig_secs = collect_section_info(orig_body, &SectionProps::default(), &empty_parts, HfMediaLookup::orig(&empty_media), &opts, None);
    let topo = OutBreakTopology::build(&orig_secs, rev_count, out_breaks, out);
    let mut budget = GreedyBudget::new();
    let pairs = align_sections_greedy_with_budget(orig_secs.len(), rev_count, &topo, &mut budget, score_of);
    let all_legal = pairs.iter().all(|&(u, v)| topo.allows(u, v));
    GreedyAlignStats { pairs, all_legal, candidates_examined: budget.candidates_examined }
}

/// Test-only entry point exercising [`OutBreakTopology::build`] + [`align_sections_greedy`] on a
/// synthetic `out` block slice, returning the matched `(orig_sec_idx, rev_sec_idx)` pairs and
/// whether every emitted pair satisfies [`OutBreakTopology::allows`].
#[cfg(test)]
pub(super) fn test_align_sections_greedy(
    orig_body: &[Arc<Block>],
    out: &[Arc<Block>],
    out_breaks: &[(usize, usize)],
    rev_count: usize,
    score_of: &impl Fn(usize, usize) -> i64,
) -> (Vec<(usize, usize)>, bool) {
    let stats = test_align_sections_greedy_with_stats(orig_body, out, out_breaks, rev_count, score_of);
    (stats.pairs, stats.all_legal)
}

/// Returns the index of the first section in `secs` containing top-level body block `block_idx`
/// (first inclusive `end_block >= block_idx`), using binary search over the monotonically
/// non-decreasing `end_block` values produced by [`collect_section_info`].
fn section_index_for_block(secs: &[SectionInfo], block_idx: usize) -> usize {
    secs.partition_point(|s| s.end_block < block_idx).min(secs.len().saturating_sub(1))
}

#[cfg(test)]
pub(super) fn test_section_index_for_blocks(body: &[Arc<Block>], queries: &[usize]) -> Vec<usize> {
    let opts = CompareOptions { case: true, white_space: true, formatting: true, characters: false };
    let empty_parts = BTreeMap::new();
    let empty_media = BTreeMap::new();
    let secs = collect_section_info(body, &SectionProps::default(), &empty_parts, HfMediaLookup::orig(&empty_media), &opts, None);
    queries.iter().map(|&bi| section_index_for_block(&secs, bi)).collect()
}

/// Whether `b` is a content block (non-empty/non-wholly-deleted paragraph or table) that survives
/// Accept All, so a live section break must never be swapped across it.
fn is_surviving_content_block(b: &Block) -> bool {
    match b {
        Block::Para(p) => {
            if p.is_empty() && p.section.is_some() {
                return false;
            }
            !(p.mark.del.is_some() && p.runs.iter().all(|r| r.props.del.is_some()))
        }
        Block::Table(_) => true,
    }
}

/// Position of a section break in `out` relative to surviving content blocks.
#[derive(Clone, Copy)]
struct BreakPos {
    out_idx: usize,
    gap: usize,
    is_empty: bool,
}

/// One live section break in `out`, in document order (`0..rev_count - 1`).
#[derive(Clone, Copy)]
struct LiveBreak {
    pos: BreakPos,
    /// Original section index when this live break originated from `old`; `None` when the break
    /// was inserted from `revised`.
    carrier_u: Option<usize>,
    /// `out_idx` of the immediately preceding live break in `out`, if any.
    prev_live_out_idx: Option<usize>,
    /// Count of strictly later original-carried empty live breaks sharing `pos.gap`.
    later_same_gap_empty: usize,
}

/// Gap-indexed topology of section breaks in `out`, preventing section alignment and empty-break
/// repair from moving a live section break across any surviving content block or inserted break.
struct OutBreakTopology {
    block_gaps: Vec<usize>,
    orig_breaks: Vec<Option<BreakPos>>,
    rev_breaks: Vec<LiveBreak>,
    /// Sorted original `(out_idx, orig_sec_idx)` pairs for O(log N) merge-window lookup.
    orig_by_out_idx: Vec<(usize, usize)>,
    /// Sorted eligible empty original section indices per surviving-block gap.
    empty_orig_by_gap: std::collections::HashMap<usize, Vec<usize>>,
}

impl OutBreakTopology {
    fn build(orig_secs: &[SectionInfo], rev_count: usize, out_breaks: &[(usize, usize)], out: &[Arc<Block>]) -> Self {
        let mut break_block_to_sec: BTreeMap<usize, usize> = BTreeMap::new();
        for (u, s) in orig_secs.iter().enumerate() {
            if let Some(bi) = s.break_block {
                break_block_to_sec.insert(bi, u);
            }
        }

        let mut old_out_to_orig_u: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
        for &(out_idx, old_idx) in out_breaks {
            let Some(&orig_u) = break_block_to_sec.get(&old_idx) else { continue };
            if matches!(out.get(out_idx).map(|b| &**b), Some(Block::Para(p)) if p.section.is_some()) {
                old_out_to_orig_u.insert(out_idx, orig_u);
            }
        }

        let mut block_gaps = Vec::with_capacity(out.len());
        let mut gap = 0usize;
        for (out_idx, blk) in out.iter().enumerate() {
            block_gaps.push(gap);
            let is_inserted_live_break = matches!(
                &**blk,
                Block::Para(p) if p.section.is_some() && p.mark.del.is_none() && !old_out_to_orig_u.contains_key(&out_idx)
            );
            if is_surviving_content_block(blk) || is_inserted_live_break {
                gap = gap.saturating_add(1);
            }
        }

        let mut orig_breaks = vec![None; orig_secs.len()];
        for &(out_idx, old_idx) in out_breaks {
            let Some(&orig_u) = break_block_to_sec.get(&old_idx) else { continue };
            let Some(Block::Para(p)) = out.get(out_idx).map(|b| &**b) else { continue };
            if p.section.is_some()
                && let Some(&g) = block_gaps.get(out_idx)
                && let Some(slot) = orig_breaks.get_mut(orig_u)
            {
                *slot = Some(BreakPos { out_idx, gap: g, is_empty: p.is_empty() });
            }
        }

        let mut orig_by_out_idx: Vec<(usize, usize)> = Vec::new();
        let mut empty_orig_by_gap: std::collections::HashMap<usize, Vec<usize>> = std::collections::HashMap::new();
        for (u, brk) in orig_breaks.iter().enumerate() {
            if let Some(b) = brk {
                orig_by_out_idx.push((b.out_idx, u));
                if b.is_empty {
                    empty_orig_by_gap.entry(b.gap).or_default().push(u);
                }
            }
        }
        orig_by_out_idx.sort_unstable();

        let mut live_breaks: Vec<LiveBreak> = Vec::new();
        let mut prev_live: Option<usize> = None;
        for (out_idx, blk) in out.iter().enumerate() {
            if let Block::Para(p) = &**blk
                && p.section.is_some()
                && p.mark.del.is_none()
            {
                let g = block_gaps.get(out_idx).copied().unwrap_or(0);
                let carrier_u = old_out_to_orig_u.get(&out_idx).copied();
                live_breaks.push(LiveBreak {
                    pos: BreakPos { out_idx, gap: g, is_empty: p.is_empty() },
                    carrier_u,
                    prev_live_out_idx: prev_live,
                    later_same_gap_empty: 0,
                });
                prev_live = Some(out_idx);
            }
        }

        let mut rev_breaks = if live_breaks.len().saturating_add(1) == rev_count { live_breaks } else { Vec::new() };
        let mut run_gap = usize::MAX;
        let mut empty_after = 0usize;
        for brk in rev_breaks.iter_mut().rev() {
            if brk.pos.gap != run_gap {
                run_gap = brk.pos.gap;
                empty_after = 0;
            }
            brk.later_same_gap_empty = empty_after;
            if brk.carrier_u.is_some() && brk.pos.is_empty {
                empty_after = empty_after.saturating_add(1);
            }
        }

        Self { block_gaps, orig_breaks, rev_breaks, orig_by_out_idx, empty_orig_by_gap }
    }

    /// Whether revised section `v` is an inserted break that may remain unmatched when no deleted
    /// original break precedes it in its merge window.
    fn is_optional_rev(&self, v: usize) -> bool {
        self.rev_breaks.get(v).is_some_and(|b| b.carrier_u.is_none())
    }

    /// Whether revised section `v` corresponds to a live break carried by an original paragraph.
    fn is_from_old_break(&self, v: usize, last_rev: usize) -> bool {
        if self.rev_breaks.is_empty() { v < last_rev } else { self.rev_breaks.get(v).is_some_and(|b| b.carrier_u.is_some()) }
    }

    /// Whether pairing original section `u` with revised section `v` keeps every live break on
    /// the same side of all surviving content blocks and restricts inserted-break pairings to
    /// deleted original breaks in their merge window.
    fn allows(&self, u: usize, v: usize) -> bool {
        if self.rev_breaks.is_empty() {
            return true;
        }
        if let Some(rev_brk) = self.rev_breaks.get(v) {
            let Some(orig_brk) = self.orig_breaks.get(u).copied().flatten() else {
                return false;
            };
            if rev_brk.carrier_u.is_some() {
                orig_brk.out_idx == rev_brk.pos.out_idx || (orig_brk.is_empty && rev_brk.pos.is_empty && orig_brk.gap == rev_brk.pos.gap)
            } else {
                orig_brk.out_idx < rev_brk.pos.out_idx && rev_brk.prev_live_out_idx.is_none_or(|prev| orig_brk.out_idx > prev)
            }
        } else {
            let Some(orig_brk) = self.orig_breaks.get(u).copied().flatten() else {
                return true;
            };
            match self.rev_breaks.last() {
                Some(last_live) if last_live.carrier_u.is_none() => orig_brk.out_idx > last_live.pos.out_idx,
                _ => true,
            }
        }
    }

    /// Guaranteed-legal fallback mapping: pairs each original-carried live break with its own
    /// original carrier and the final revised section with the original final section.
    fn fallback_live_mapping(&self, n: usize, m: usize) -> Vec<(usize, usize)> {
        if n == 0 || m == 0 {
            return Vec::new();
        }
        if self.rev_breaks.is_empty() {
            let count = n.min(m);
            let orig_start = n.saturating_sub(count);
            let rev_start = m.saturating_sub(count);
            return (0..count).map(|k| (orig_start.saturating_add(k), rev_start.saturating_add(k))).collect();
        }
        let mut out = Vec::with_capacity(m);
        for (v, brk) in self.rev_breaks.iter().enumerate() {
            if let Some(u) = brk.carrier_u {
                out.push((u, v));
            }
        }
        out.push((n.saturating_sub(1), m.saturating_sub(1)));
        out
    }
}

/// Scores pairing original section `o` with revised section `r` using effective header/footer
/// signatures, `title_page`, matched body blocks, and matched section breaks. For plain-text
/// revised input (`plain_revised == true`), excludes revised section formatting (`eff_sig` and
/// `title_page`) because plain text carries no headers, footers, or section properties.
fn section_pair_score(o: &SectionInfo, r: &SectionInfo, shared_blocks: usize, matched_break: bool, plain_revised: bool) -> i64 {
    let mut score: i64 = 0;
    if !plain_revised {
        if o.eff_sig == r.eff_sig {
            score += 1000;
        } else {
            for (os, rs) in o.eff_sig.iter().zip(&r.eff_sig) {
                match (os, rs) {
                    (Some(a), Some(b)) if a == b => score += 150,
                    (None, None) => score += 50,
                    (Some(_), Some(_)) => score -= 50,
                    (Some(_), None) | (None, Some(_)) => score -= 100,
                }
            }
        }
        if o.props.title_page == r.props.title_page {
            score += 100;
        }
    }
    if shared_blocks > 0 {
        score += 400 + (shared_blocks.min(50) as i64) * 10;
    }
    if matched_break {
        score += 200;
    }
    score
}

/// Per-gap work budget and pre-filter candidate-examination tracking for [`align_sections_greedy`].
struct GreedyBudget {
    current_gap: Option<usize>,
    gap_remaining: usize,
    unindexed_remaining: usize,
    #[cfg(test)]
    candidates_examined: usize,
}

impl GreedyBudget {
    fn new() -> Self {
        Self {
            current_gap: None,
            gap_remaining: MAX_GREEDY_GAP_WORK,
            unindexed_remaining: MAX_GREEDY_GAP_WORK,
            #[cfg(test)]
            candidates_examined: 0,
        }
    }

    fn note_candidate(&mut self) {
        #[cfg(test)]
        {
            self.candidates_examined = self.candidates_examined.saturating_add(1);
        }
    }

    /// Resets the per-gap budget when entering a new surviving-block gap and consumes `window_len`
    /// candidate evaluations if they fit; otherwise exhausts the gap's budget so remaining breaks
    /// in the gap degrade to a legal carrier-preserving mapping.
    fn try_consume_gap(&mut self, gap: usize, window_len: usize) -> bool {
        if self.current_gap != Some(gap) {
            self.current_gap = Some(gap);
            self.gap_remaining = MAX_GREEDY_GAP_WORK;
        }
        if window_len <= self.gap_remaining {
            self.gap_remaining -= window_len;
            true
        } else {
            self.gap_remaining = 0;
            false
        }
    }
}

/// Aligns one original-carried empty live break `v` within its gap's eligible empty original
/// breaks, scoring candidates while `budget` allows and degrading to a legal carrier-preserving
/// mapping (`carrier_u` if still available, else the earliest remaining eligible empty break) once
/// the per-gap work budget is exhausted.
fn align_greedy_empty_break(
    (v, carrier_u, rev_brk): (usize, usize, LiveBreak),
    (next_u, default_max): (usize, usize),
    topo: &OutBreakTopology,
    budget: &mut GreedyBudget,
    score_of: &impl Fn(usize, usize) -> i64,
) -> Option<usize> {
    let eligible = topo.empty_orig_by_gap.get(&rev_brk.pos.gap)?;
    let max_pos = eligible.len().checked_sub(rev_brk.later_same_gap_empty.saturating_add(1))?;
    let start_pos = eligible.partition_point(|&u| u < next_u);
    let limit_pos = eligible.partition_point(|&u| u <= default_max);
    let end_pos = max_pos.saturating_add(1).min(limit_pos);
    let window = eligible.get(start_pos..end_pos).unwrap_or_default();
    let &first_u = window.first()?;
    if !budget.try_consume_gap(rev_brk.pos.gap, window.len()) {
        budget.note_candidate();
        return Some(if window.binary_search(&carrier_u).is_ok() { carrier_u } else { first_u });
    }
    let mut best_u = first_u;
    let mut best_score = i64::MIN;
    let mut found = false;
    for &u in window {
        budget.note_candidate();
        let sc = score_of(u, v);
        if !found || sc > best_score {
            best_score = sc;
            best_u = u;
            found = true;
        }
    }
    found.then_some(best_u)
}

/// Aligns an optional inserted break `v` against deleted original breaks strictly inside its merge
/// window `(prev_live_out_idx, rev_brk.pos.out_idx)`, bounded by [`MAX_GREEDY_GAP_WORK`].
fn align_greedy_inserted_break(
    (v, rev_brk): (usize, LiveBreak),
    (next_u, default_max): (usize, usize),
    topo: &OutBreakTopology,
    budget: &mut GreedyBudget,
    score_of: &impl Fn(usize, usize) -> i64,
) -> Option<usize> {
    let lo = match rev_brk.prev_live_out_idx {
        Some(prev) => topo.orig_by_out_idx.partition_point(|&(oi, _)| oi <= prev),
        None => 0,
    };
    let hi = topo.orig_by_out_idx.partition_point(|&(oi, _)| oi < rev_brk.pos.out_idx);
    let window = topo.orig_by_out_idx.get(lo..hi).unwrap_or_default();
    if window.len() > MAX_GREEDY_GAP_WORK {
        return None;
    }
    let mut best_u = 0usize;
    let mut best_score = 0i64;
    let mut found = false;
    for &(_, u) in window {
        budget.note_candidate();
        if u < next_u || u > default_max {
            continue;
        }
        let sc = score_of(u, v);
        if sc > best_score {
            best_score = sc;
            best_u = u;
            found = true;
        }
    }
    found.then_some(best_u)
}

/// Aligns the final revised section (`last_section`, `v == m - 1`), bounded by
/// [`MAX_GREEDY_GAP_WORK`] and degrading to `n - 1` when the candidate window exceeds budget.
fn align_greedy_final_section(
    (n, m, v): (usize, usize, usize),
    (next_u, default_max): (usize, usize),
    topo: &OutBreakTopology,
    budget: &mut GreedyBudget,
    score_of: &impl Fn(usize, usize) -> i64,
) -> Option<usize> {
    let last_u = n.saturating_sub(1);
    let mut best_u = 0usize;
    let mut best_score = i64::MIN;
    let mut found = false;
    if let Some(last_live) = topo.rev_breaks.last()
        && last_live.carrier_u.is_none()
    {
        let lo = topo.orig_by_out_idx.partition_point(|&(oi, _)| oi <= last_live.pos.out_idx);
        let tail = topo.orig_by_out_idx.get(lo..).unwrap_or_default();
        if tail.len() > MAX_GREEDY_GAP_WORK {
            budget.note_candidate();
            return (last_u >= next_u && last_u <= default_max).then_some(last_u);
        }
        for &(_, u) in tail {
            budget.note_candidate();
            if u < next_u || u > default_max {
                continue;
            }
            let sc = score_of(u, v);
            if !found || sc > best_score {
                best_score = sc;
                best_u = u;
                found = true;
            }
        }
        if last_u >= next_u && last_u <= default_max {
            budget.note_candidate();
            let sc = score_of(last_u, v);
            if !found || sc >= best_score {
                best_u = last_u;
                found = true;
            }
        }
    } else {
        let window_len = default_max.saturating_add(1).saturating_sub(next_u);
        if window_len > MAX_GREEDY_GAP_WORK {
            budget.note_candidate();
            return (last_u >= next_u && last_u <= default_max).then_some(last_u);
        }
        for u in next_u..=default_max {
            budget.note_candidate();
            if !topo.allows(u, v) {
                continue;
            }
            let sc = score_of(u, v);
            if !found || sc > best_score || (sc == best_score && u + 1 == n && v + 1 == m) {
                best_score = sc;
                best_u = u;
                found = true;
            }
        }
    }
    found.then_some(best_u)
}

/// Greedy order-preserving section alignment fallback used when `n * m > MAX_SECTION_ALIGN_CELLS`.
///
/// Uses precomputed exact carriers for nonempty breaks and per-gap eligible empty-break lists
/// (reserving by eligible carrier count rather than raw index) with an explicit per-gap work
/// budget ([`MAX_GREEDY_GAP_WORK`]). If any gap exhausts its budget, remaining breaks in that gap
/// degrade to a legal carrier-preserving mapping; if any required revised section has no legal
/// candidate remaining, falls back to the live breaks' original carriers.
fn align_sections_greedy(n: usize, m: usize, topo: &OutBreakTopology, score_of: &impl Fn(usize, usize) -> i64) -> Vec<(usize, usize)> {
    let mut budget = GreedyBudget::new();
    align_sections_greedy_with_budget(n, m, topo, &mut budget, score_of)
}

fn align_sections_greedy_with_budget(
    n: usize,
    m: usize,
    topo: &OutBreakTopology,
    budget: &mut GreedyBudget,
    score_of: &impl Fn(usize, usize) -> i64,
) -> Vec<(usize, usize)> {
    let mut required_after = vec![0usize; m];
    let mut req = 0usize;
    for v in (0..m).rev() {
        if let Some(slot) = required_after.get_mut(v) {
            *slot = req;
        }
        if !topo.is_optional_rev(v) {
            req = req.saturating_add(1);
        }
    }

    let mut out = Vec::with_capacity(m);
    let mut next_u = 0usize;
    for v in 0..m {
        let default_max = n.saturating_sub(1).saturating_sub(required_after.get(v).copied().unwrap_or(0));
        if topo.rev_breaks.is_empty() {
            let window_len = default_max.saturating_add(1).saturating_sub(next_u);
            if window_len == 0 || window_len > budget.unindexed_remaining {
                return topo.fallback_live_mapping(n, m);
            }
            budget.unindexed_remaining -= window_len;
            let mut best_u = next_u;
            let mut best_score = i64::MIN;
            let mut found = false;
            for u in next_u..=default_max {
                budget.note_candidate();
                let sc = score_of(u, v);
                if !found || sc > best_score || (sc == best_score && u + 1 == n && v + 1 == m) {
                    best_score = sc;
                    best_u = u;
                    found = true;
                }
            }
            if !found {
                return topo.fallback_live_mapping(n, m);
            }
            out.push((best_u, v));
            next_u = best_u.saturating_add(1);
            continue;
        }

        if let Some(&rev_brk) = topo.rev_breaks.get(v) {
            if let Some(carrier_u) = rev_brk.carrier_u {
                if !rev_brk.pos.is_empty {
                    budget.note_candidate();
                    if carrier_u < next_u || carrier_u > default_max {
                        return topo.fallback_live_mapping(n, m);
                    }
                    out.push((carrier_u, v));
                    next_u = carrier_u.saturating_add(1);
                } else {
                    let Some(best_u) = align_greedy_empty_break((v, carrier_u, rev_brk), (next_u, default_max), topo, budget, score_of) else {
                        return topo.fallback_live_mapping(n, m);
                    };
                    out.push((best_u, v));
                    next_u = best_u.saturating_add(1);
                }
            } else if let Some(best_u) = align_greedy_inserted_break((v, rev_brk), (next_u, default_max), topo, budget, score_of) {
                out.push((best_u, v));
                next_u = best_u.saturating_add(1);
            }
        } else {
            let Some(best_u) = align_greedy_final_section((n, m, v), (next_u, default_max), topo, budget, score_of) else {
                return topo.fallback_live_mapping(n, m);
            };
            out.push((best_u, v));
            next_u = best_u.saturating_add(1);
        }
    }
    out
}

/// DP backtracking choice for [`align_sections`].
#[derive(Clone, Copy)]
enum AlignStep {
    SkipU,
    SkipV,
    Match,
}

/// Finds the maximum-weight order-preserving matching of required revised sections (and optional
/// inserted revised sections) onto original sections (`n >= 1`, `m >= 1`). Works across net
/// section decreases, equal section counts (delete+insert swaps), and net increases when deleted
/// original breaks exist. Returns `(orig_sec_idx, rev_sec_idx)` pairs in order.
fn align_sections(
    (orig_secs, rev_secs): (&[SectionInfo], &[SectionInfo]),
    old: &[Arc<Block>],
    matches: &[(usize, usize)],
    topo: &OutBreakTopology,
    plain_revised: bool,
) -> Vec<(usize, usize)> {
    let n = orig_secs.len();
    let m = rev_secs.len();
    if n == 0 || m == 0 {
        return Vec::new();
    }

    // Count non-empty matched body blocks and exact break matches per `(orig_sec, rev_sec)`.
    let mut shared_body: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    let mut matched_breaks: BTreeSet<(usize, usize)> = BTreeSet::new();
    for &(oi, ni) in matches {
        let u = section_index_for_block(orig_secs, oi);
        let v = section_index_for_block(rev_secs, ni);
        if orig_secs.get(u).and_then(|s| s.break_block) == Some(oi) && rev_secs.get(v).and_then(|s| s.break_block) == Some(ni) {
            matched_breaks.insert((u, v));
        } else if !is_empty_section_break(old.get(oi).map(|b| &**b)) {
            let entry = shared_body.entry((u, v)).or_insert(0);
            *entry = entry.saturating_add(1);
        }
    }

    let score_of = |u: usize, v: usize| -> i64 {
        let (Some(o), Some(r)) = (orig_secs.get(u), rev_secs.get(v)) else { return i64::MIN / 4 };
        let shared = shared_body.get(&(u, v)).copied().unwrap_or(0);
        let brk = matched_breaks.contains(&(u, v));
        // An optional inserted break only claims a deleted original break in its merge window when
        // there is positive section-identity evidence (shared body blocks, matched break, or a
        // matching non-empty header/footer); agreement on empty slots alone must not prevent the
        // deleted section's header from being marked deleted and the inserted section from adopting
        // its own header.
        if topo.is_optional_rev(v) {
            let has_shared_hf = !plain_revised && o.eff_sig.iter().zip(&r.eff_sig).any(|(os, rs)| os.is_some() && os == rs);
            if shared == 0 && !brk && !has_shared_hf {
                return -1;
            }
        }
        section_pair_score(o, r, shared, brk, plain_revised)
    };

    if n.saturating_mul(m) > MAX_SECTION_ALIGN_CELLS {
        return align_sections_greedy(n, m, topo, &score_of);
    }

    const NEG_INF: i64 = i64::MIN / 4;
    let mut dp = vec![vec![NEG_INF; m + 1]; n + 1];
    let mut step = vec![vec![AlignStep::SkipU; m + 1]; n + 1];
    for row in &mut dp {
        if let Some(cell) = row.get_mut(0) {
            *cell = 0;
        }
    }
    for v in 1..=m {
        if topo.is_optional_rev(v - 1) {
            let prev = dp.first().and_then(|r| r.get(v - 1)).copied().unwrap_or(NEG_INF);
            if let Some(cell) = dp.first_mut().and_then(|r| r.get_mut(v)) {
                *cell = prev;
            }
            if let Some(st) = step.first_mut().and_then(|r| r.get_mut(v)) {
                *st = AlignStep::SkipV;
            }
        }
    }

    for u in 1..=n {
        for v in 1..=m {
            let skip_u = dp.get(u - 1).and_then(|r| r.get(v)).copied().unwrap_or(NEG_INF);
            let skip_v = if topo.is_optional_rev(v - 1) { dp.get(u).and_then(|r| r.get(v - 1)).copied().unwrap_or(NEG_INF) } else { NEG_INF };
            let prev = dp.get(u - 1).and_then(|r| r.get(v - 1)).copied().unwrap_or(NEG_INF);
            let matched = if prev == NEG_INF || !topo.allows(u - 1, v - 1) { NEG_INF } else { prev.saturating_add(score_of(u - 1, v - 1)) };

            let mut best = skip_u;
            let mut choice = AlignStep::SkipU;
            if skip_v > best {
                best = skip_v;
                choice = AlignStep::SkipV;
            }
            // On exact ties, prefer keeping the final section matched to avoid touching `last_section`.
            if matched > NEG_INF && (matched > best || (matched == best && u == n && v == m)) {
                best = matched;
                choice = AlignStep::Match;
            }
            if let Some(cell) = dp.get_mut(u).and_then(|r| r.get_mut(v)) {
                *cell = best;
            }
            if let Some(st) = step.get_mut(u).and_then(|r| r.get_mut(v)) {
                *st = choice;
            }
        }
    }

    if dp.get(n).and_then(|r| r.get(m)).copied().unwrap_or(NEG_INF) == NEG_INF {
        return topo.fallback_live_mapping(n, m);
    }

    let mut pairs = Vec::with_capacity(m);
    let (mut u, mut v) = (n, m);
    while v > 0 {
        match step.get(u).and_then(|r| r.get(v)).copied().unwrap_or(AlignStep::SkipU) {
            AlignStep::Match => {
                if u == 0 {
                    break;
                }
                pairs.push((u - 1, v - 1));
                u -= 1;
                v -= 1;
            }
            AlignStep::SkipV => {
                v -= 1;
            }
            AlignStep::SkipU => {
                if u == 0 {
                    break;
                }
                u -= 1;
            }
        }
    }
    pairs.reverse();
    pairs
}

/// Reconciles degenerate adjacent empty section breaks within the same surviving-block gap where
/// LCS matched a deleted section's empty break paragraph instead of a surviving non-final
/// section's empty break paragraph. Swaps are strictly restricted to breaks within the same gap so
/// a live break never moves across any surviving content block or inserted break.
fn reconcile_mismatched_empty_breaks(
    doc: &mut Document,
    (orig_secs, rev_secs): (&[SectionInfo], &[SectionInfo]),
    surv_to_rev: &BTreeMap<usize, usize>,
    (out_breaks, topo): (&[(usize, usize)], &OutBreakTopology),
    out: &mut [Arc<Block>],
    ctx: &mut DiffCtx<'_>,
) {
    let mut break_block_to_sec: BTreeMap<usize, usize> = BTreeMap::new();
    for (u, s) in orig_secs.iter().enumerate() {
        if let Some(bi) = s.break_block {
            break_block_to_sec.insert(bi, u);
        }
    }
    let last_rev = rev_secs.len().saturating_sub(1);
    let mut by_gap: BTreeMap<usize, (Vec<(usize, usize)>, Vec<(usize, usize, usize)>)> = BTreeMap::new();
    for &(out_idx, old_idx) in out_breaks {
        let Some(&orig_u) = break_block_to_sec.get(&old_idx) else { continue };
        let Some(&gap) = topo.block_gaps.get(out_idx) else { continue };
        let Some(Block::Para(p)) = out.get(out_idx).map(|b| &**b) else { continue };
        if !p.is_empty() || p.section.is_none() {
            continue;
        }
        let rev_v = surv_to_rev.get(&orig_u).copied();
        let want_live = rev_v.is_some_and(|v| topo.is_from_old_break(v, last_rev));
        if want_live && p.mark.del.is_some() {
            if let Some(v) = rev_v {
                by_gap.entry(gap).or_default().1.push((out_idx, orig_u, v));
            }
        } else if !want_live && p.mark.del.is_none() {
            by_gap.entry(gap).or_default().0.push((out_idx, orig_u));
        }
    }
    for (wrong_live, wrong_del) in by_gap.into_values() {
        if wrong_live.is_empty() || wrong_live.len() != wrong_del.len() {
            continue;
        }
        for (out_idx, orig_u) in wrong_live {
            if let Some(sec) = orig_secs.get(orig_u)
                && let Some(blk) = out.get_mut(out_idx)
                && let Block::Para(p) = Arc::make_mut(blk)
            {
                p.mark.del = Some(ctx.del);
                p.section = Some(Box::new(SectionProps { fmt_change: None, ..sec.props.clone() }));
                p.touch();
            }
        }
        for (out_idx, orig_u, rev_v) in wrong_del {
            if let (Some(os), Some(rs)) = (orig_secs.get(orig_u), rev_secs.get(rev_v)) {
                let (merged, _) = merge_matched_section(doc, &os.props, &rs.props, ctx);
                if let Some(blk) = out.get_mut(out_idx)
                    && let Block::Para(p) = Arc::make_mut(blk)
                {
                    p.mark.del = None;
                    p.section = Some(Box::new(merged));
                    p.touch();
                }
            }
        }
    }
}

/// Returns a mutable reference to header/footer slot `0..6` of `sec` in fixed slot order:
/// `[headers.default, headers.first, headers.even, footers.default, footers.first, footers.even]`.
fn section_slot_mut(sec: &mut SectionProps, slot: usize) -> Option<&mut Option<u32>> {
    match slot {
        0 => Some(&mut sec.headers.default),
        1 => Some(&mut sec.headers.first),
        2 => Some(&mut sec.headers.even),
        3 => Some(&mut sec.footers.default),
        4 => Some(&mut sec.footers.first),
        5 => Some(&mut sec.footers.even),
        _ => None,
    }
}

/// A revised header/footer slot to adopt as a tracked insertion onto the surviving carrier of
/// revised section `rev_v`.
struct GainedSlot {
    /// Matched original section index (`None` for an unmatched inserted revised section).
    orig_u: Option<usize>,
    /// Revised section index (`0..rev_secs.len()`).
    rev_v: usize,
    /// Header/footer slot index (`0..6`).
    slot: usize,
    /// Part ID in `revised.parts`.
    rev_part_id: u32,
}

/// Returns the immutable value of header/footer slot `0..6` of `sec`.
fn section_slot(sec: &SectionProps, slot: usize) -> Option<u32> {
    match slot {
        0 => sec.headers.default,
        1 => sec.headers.first,
        2 => sec.headers.even,
        3 => sec.footers.default,
        4 => sec.footers.first,
        5 => sec.footers.even,
        _ => None,
    }
}

/// Returns `out` indices of all live (non-deleted) section-break paragraphs in document order.
fn live_break_out_indices(out: &[Arc<Block>]) -> Vec<usize> {
    out.iter()
        .enumerate()
        .filter_map(|(idx, b)| match &**b {
            Block::Para(p) if p.section.is_some() && p.mark.del.is_none() => Some(idx),
            _ => None,
        })
        .collect()
}

/// Marks header/footer story parts owned exclusively by deleted sections as tracked deletions,
/// keeping any part owned or still inherited by a surviving section untouched. Returns
/// [`GainedSlot`] entries for surviving revised sections — both matched sections gaining a newly
/// explicit slot not satisfied by inheriting a kept deleted-owner part, and unmatched inserted
/// sections carrying explicit header/footer parts in `revised`.
fn mark_deleted_section_parts(
    doc: &mut Document,
    (orig_secs, rev_secs): (&[SectionInfo], &[SectionInfo]),
    (surviving, is_surviving): (&[(usize, usize)], &[bool]),
    (orig_breaks, live_breaks): (&[Option<BreakPos>], &[usize]),
    del: u32,
    plain_revised: bool,
) -> (Vec<GainedSlot>, [bool; 6]) {
    #[cfg(test)]
    let mut flag_checks = 0usize;
    mark_deleted_section_parts_inner(
        doc,
        (orig_secs, rev_secs),
        (surviving, is_surviving),
        (orig_breaks, live_breaks),
        del,
        plain_revised,
        #[cfg(test)]
        &mut flag_checks,
    )
}

/// Returns whether no surviving section lies strictly between `owner_u` and `u`
/// (`is_surviving[(owner_u + 1)..u]` has no `true` entries), in O(1) using cumulative survivor
/// counts (`survivor_prefix[i]` = number of survivors in `is_surviving[..i]`).
fn is_first_survivor_after_owner(survivor_prefix: &[usize], owner_u: usize, u: usize) -> bool {
    let start = owner_u.saturating_add(1);
    if start >= u {
        return true;
    }
    match (survivor_prefix.get(start), survivor_prefix.get(u)) {
        (Some(&before_start), Some(&before_u)) => before_u == before_start,
        _ => true,
    }
}

fn mark_deleted_section_parts_inner(
    doc: &mut Document,
    (orig_secs, rev_secs): (&[SectionInfo], &[SectionInfo]),
    (surviving, is_surviving): (&[(usize, usize)], &[bool]),
    (orig_breaks, live_breaks): (&[Option<BreakPos>], &[usize]),
    del: u32,
    plain_revised: bool,
    #[cfg(test)] flag_checks: &mut usize,
) -> (Vec<GainedSlot>, [bool; 6]) {
    let mut survivor_prefix = Vec::with_capacity(is_surviving.len().saturating_add(1));
    survivor_prefix.push(0usize);
    let mut survivor_count = 0usize;
    for &s in is_surviving {
        #[cfg(test)]
        {
            *flag_checks = flag_checks.saturating_add(1);
        }
        if s {
            survivor_count = survivor_count.saturating_add(1);
        }
        survivor_prefix.push(survivor_count);
    }
    let mut surviving_parts: BTreeSet<u32> = BTreeSet::new();
    let mut gained_slots: Vec<GainedSlot> = Vec::new();
    let mut matched_rev = vec![false; rev_secs.len()];
    for &(u, v) in surviving {
        if let Some(flag) = matched_rev.get_mut(v) {
            *flag = true;
        }
        let (Some(o), Some(r)) = (orig_secs.get(u), rev_secs.get(v)) else { continue };
        let own = o.own_slots();
        let rev_own = r.own_slots();
        for slot in 0..6 {
            if let Some(id) = own.get(slot).copied().flatten() {
                surviving_parts.insert(id);
                continue;
            }
            let inherited_from_deleted_owner = if let Some((owner_u, id)) = o.eff_slots.get(slot).copied().flatten() {
                // Linked to an earlier section: keep if the defining section survived; otherwise
                // keep the deleted owner's part only when this section is the first surviving
                // section after `owner_u`, no intervening live break (including an unmatched
                // inserted break) sits between `owner_u` and `v`, this section explicitly owns
                // that slot in `revised`, and it matches in content and formatting.
                let owner_survived = is_surviving.get(owner_u).copied().unwrap_or(false);
                if owner_survived {
                    surviving_parts.insert(id);
                    false
                } else {
                    #[cfg(test)]
                    {
                        *flag_checks = flag_checks.saturating_add(1);
                    }
                    let first_survivor_after_owner = is_first_survivor_after_owner(&survivor_prefix, owner_u, u);
                    let owner_merges_into_v = if live_breaks.len().saturating_add(1) != rev_secs.len() {
                        true
                    } else if let Some(owner_brk) = orig_breaks.get(owner_u).copied().flatten() {
                        let after_prev = v == 0 || live_breaks.get(v - 1).is_some_and(|&prev| owner_brk.out_idx > prev);
                        let before_cur = live_breaks.get(v).is_none_or(|&cur| owner_brk.out_idx < cur);
                        after_prev && before_cur
                    } else {
                        false
                    };
                    let rev_explicit = rev_own.get(slot).copied().flatten().is_some();
                    let keep_from_deleted_owner = if plain_revised {
                        first_survivor_after_owner && owner_merges_into_v
                    } else {
                        first_survivor_after_owner && owner_merges_into_v && rev_explicit && o.eff_sig.get(slot) == r.eff_sig.get(slot)
                    };
                    if keep_from_deleted_owner {
                        surviving_parts.insert(id);
                        true
                    } else {
                        false
                    }
                }
            } else {
                false
            };
            if !plain_revised
                && !inherited_from_deleted_owner
                && let Some(rev_part_id) = rev_own.get(slot).copied().flatten()
            {
                gained_slots.push(GainedSlot { orig_u: Some(u), rev_v: v, slot, rev_part_id });
            }
        }
    }

    if !plain_revised {
        for (v, r) in rev_secs.iter().enumerate() {
            if matched_rev.get(v).copied().unwrap_or(false) {
                continue;
            }
            for (slot, rev_part_id) in r.own_slots().into_iter().enumerate() {
                if let Some(rev_part_id) = rev_part_id {
                    gained_slots.push(GainedSlot { orig_u: None, rev_v: v, slot, rev_part_id });
                }
            }
        }
    }

    let mut deleted_parts: BTreeSet<u32> = BTreeSet::new();
    for (u, o) in orig_secs.iter().enumerate() {
        if is_surviving.get(u).copied().unwrap_or(false) {
            continue;
        }
        for id in o.own_slots().into_iter().flatten() {
            if !surviving_parts.contains(&id) {
                deleted_parts.insert(id);
            }
        }
    }

    let mut removed_final_slots = [false; 6];
    let orig_last_u = orig_secs.len().saturating_sub(1);
    if !is_surviving.get(orig_last_u).copied().unwrap_or(true)
        && let Some(last_o) = orig_secs.get(orig_last_u)
    {
        for (slot, id) in last_o.own_slots().into_iter().enumerate() {
            if id.is_some()
                && let Some(flag) = removed_final_slots.get_mut(slot)
            {
                *flag = true;
            }
        }
    }

    for id in &deleted_parts {
        if let Some(part) = doc.parts.get_mut(id) {
            part.blocks = part.blocks.iter().map(|b| Arc::new(mark_block(b, &|c| c.del = Some(del), &|_| {}))).collect();
        }
    }
    (gained_slots, removed_final_slots)
}

#[cfg(test)]
pub(super) struct MarkDeletedSectionPartsStats {
    pub gained_count: usize,
    pub gained_orig_rev_slot: Vec<(Option<usize>, usize, usize)>,
    pub flag_checks: usize,
}

#[cfg(test)]
pub(super) fn test_mark_deleted_section_parts_stats(
    orig: &Document,
    rev: &Document,
    surviving: &[(usize, usize)],
    plain_revised: bool,
) -> MarkDeletedSectionPartsStats {
    let opts = CompareOptions { case: true, white_space: true, formatting: true, characters: false };
    let mut interner = HfSigInterner::default();
    let orig_secs = collect_section_info(
        &orig.body,
        &orig.last_section,
        &orig.parts,
        HfMediaLookup::orig(&orig.media),
        &opts,
        (!plain_revised).then_some(&mut interner),
    );
    let rev_secs = collect_section_info(
        &rev.body,
        &rev.last_section,
        &rev.parts,
        HfMediaLookup::rev(&rev.media, None, None),
        &opts,
        (!plain_revised).then_some(&mut interner),
    );
    let mut is_surviving = vec![false; orig_secs.len()];
    for &(u, _) in surviving {
        if let Some(flag) = is_surviving.get_mut(u) {
            *flag = true;
        }
    }
    let orig_breaks: Vec<Option<BreakPos>> =
        orig_secs.iter().map(|s| s.break_block.map(|idx| BreakPos { out_idx: idx, gap: 0, is_empty: true })).collect();
    let live_breaks: Vec<usize> =
        surviving.iter().take(rev_secs.len().saturating_sub(1)).filter_map(|&(u, _)| orig_secs.get(u)?.break_block).collect();
    let mut doc = orig.clone();
    let mut flag_checks = 0usize;
    let (gained, _) = mark_deleted_section_parts_inner(
        &mut doc,
        (&orig_secs, &rev_secs),
        (surviving, &is_surviving),
        (&orig_breaks, &live_breaks),
        0,
        plain_revised,
        &mut flag_checks,
    );
    let gained_orig_rev_slot = gained.iter().map(|g| (g.orig_u, g.rev_v, g.slot)).collect();
    MarkDeletedSectionPartsStats { gained_count: gained.len(), gained_orig_rev_slot, flag_checks }
}

/// Resolves the carrier in `out` (or `doc.last_section`) for a gained slot.
///
/// For non-final revised sections, attaches only to a surviving (non-deleted) break paragraph with
/// an empty slot. For the final revised section, attaches directly to `doc.last_section` when its
/// slot is empty; when `doc.last_section` still holds an existing reference (e.g. a deleted final
/// header/footer awaiting Accept/Reject), stages the gained part on the matched surviving section's
/// deleted break paragraph in the trailing merge group so both references survive DOCX round-trip
/// (Accept All installs the gained part onto `doc.last_section`; Reject All strips it and restores
/// the original final part).
fn resolve_gained_target(
    doc: &Document,
    out: &[Arc<Block>],
    (orig_secs, rev_count): (&[SectionInfo], usize),
    (live_break_out_indices, old_break_to_out): (&[usize], &BTreeMap<usize, usize>),
    g: &GainedSlot,
) -> Option<Option<usize>> {
    if g.rev_v.saturating_add(1) == rev_count {
        if section_slot(&doc.last_section, g.slot).is_none() {
            return Some(None);
        }
        let old_idx = g.orig_u.and_then(|u| orig_secs.get(u)?.break_block)?;
        let out_idx = old_break_to_out.get(&old_idx).copied()?;
        if !live_break_out_indices.last().is_none_or(|&last_live| out_idx > last_live) {
            return None;
        }
        let Some(Block::Para(p)) = out.get(out_idx).map(|b| &**b) else { return None };
        let sec = p.section.as_deref()?;
        if p.mark.del.is_none() || section_slot(sec, g.slot).is_some() {
            return None;
        }
        return Some(Some(out_idx));
    }
    let out_idx = if live_break_out_indices.len().saturating_add(1) == rev_count {
        live_break_out_indices.get(g.rev_v).copied()?
    } else {
        let old_idx = g.orig_u.and_then(|u| orig_secs.get(u)?.break_block)?;
        old_break_to_out.get(&old_idx).copied()?
    };
    let Some(Block::Para(p)) = out.get(out_idx).map(|b| &**b) else { return None };
    let sec = p.section.as_deref()?;
    if p.mark.del.is_some() || section_slot(sec, g.slot).is_some() {
        return None;
    }
    Some(Some(out_idx))
}

/// Adopts revised header/footer parts for surviving sections — both matched sections transitioning
/// from inherited (`None`) in `original` to explicit (`Some`) in `revised` and unmatched inserted
/// sections — attaching each adopted wholly-inserted part to that revised section's surviving
/// carrier (never to a paragraph with a deletion mark) so Accept All retains the revised explicit
/// story and Reject All strips it cleanly.
fn adopt_gained_section_parts(
    doc: &mut Document,
    revised: &Document,
    (raw_media, media_map): (&mut BTreeMap<String, Arc<Vec<u8>>>, &mut BTreeMap<String, String>),
    (orig_secs, rev_count, live_breaks, out_breaks): (&[SectionInfo], usize, &[usize], &[(usize, usize)]),
    out: &mut [Arc<Block>],
    gained_slots: &[GainedSlot],
    ctx: &mut DiffCtx<'_>,
) {
    if gained_slots.is_empty() {
        return;
    }
    let old_break_to_out: BTreeMap<usize, usize> = out_breaks.iter().map(|&(out_idx, old_idx)| (old_idx, out_idx)).collect();
    let mut adopted_parts: BTreeMap<u32, u32> = BTreeMap::new();
    for g in gained_slots {
        let Some(target_out_idx) = resolve_gained_target(doc, out, (orig_secs, rev_count), (live_breaks, &old_break_to_out), g) else {
            continue;
        };
        let new_id = if let Some(&id) = adopted_parts.get(&g.rev_part_id) {
            id
        } else {
            let Some(rev_part) = revised.parts.get(&g.rev_part_id) else { continue };
            let kind = if g.slot < 3 { wordcraft_doc::PartKind::Header } else { wordcraft_doc::PartKind::Footer };
            let mut adopted = adopt_revised_blocks(doc, revised, raw_media, media_map, &rev_part.blocks);
            if adopted.is_empty() {
                adopted.push(para_block(Paragraph::new()));
            }
            let marked: Vec<Arc<Block>> = adopted.iter().map(|b| Arc::new(mark_block(b, &|c| c.ins = Some(ctx.ins), &|c| c.del = None))).collect();
            let id = doc.add_part(kind, marked);
            adopted_parts.insert(g.rev_part_id, id);
            id
        };
        match target_out_idx {
            Some(out_idx) => {
                if let Some(blk) = out.get_mut(out_idx)
                    && let Block::Para(p) = Arc::make_mut(blk)
                    && let Some(sec) = p.section.as_deref_mut()
                    && let Some(slot_ref) = section_slot_mut(sec, g.slot)
                {
                    *slot_ref = Some(new_id);
                    p.touch();
                    ctx.changes = ctx.changes.saturating_add(1);
                }
            }
            None => {
                if let Some(slot_ref) = section_slot_mut(&mut doc.last_section, g.slot) {
                    *slot_ref = Some(new_id);
                    ctx.changes = ctx.changes.saturating_add(1);
                }
            }
        }
    }
}

/// Ensures deleted sections do not leave their header/footer parts live and referenced in the
/// compare result (#6276), while keeping surviving sections — including a surviving final section
/// — untouched.
///
/// When the body diff trace contains at least one deleted original section break (including net
/// decreases, equal-count delete+insert swaps, or net increases with deletions), aligns surviving
/// sections in document order, marks header/footer parts owned exclusively by deleted sections as
/// tracked deletions (so no deleted section's header/footer survives as live text, Accept All
/// strips them cleanly before section breaks merge, and Reject All restores them intact), adopts
/// newly explicit revised header/footer slots on surviving sections and unmatched inserted
/// sections as wholly-inserted parts (so Accept All retains the revised explicit stories and
/// Reject All restores the original state), and records a `w:sectPrChange` on `doc.last_section`
/// when the original final section was deleted and non-header/footer section properties (such as
/// `title_page`) changed.
fn reconcile_deleted_sections(
    doc: &mut Document,
    (old, new): (&[Arc<Block>], &[Arc<Block>]),
    revised: &Document,
    media: (&mut BTreeMap<String, Arc<Vec<u8>>>, &mut BTreeMap<String, String>),
    trace: &BodySectionTrace,
    out: &mut [Arc<Block>],
    ctx: &mut DiffCtx<'_>,
) {
    crate::cmd::insert::clear_removed_final_hf_slots(doc);
    // Fast path: when no original section break was marked deleted in the body trace, skip
    // section metadata collection and header/footer signature building completely.
    if !has_deleted_section_break(trace, out, ctx.del) {
        return;
    }

    let (orig_secs, rev_secs) = {
        let mut interner = HfSigInterner::default();
        let orig_media = HfMediaLookup::orig(&doc.media);
        let rev_media = HfMediaLookup::rev(media.0, Some((media.1, &doc.media)), Some(&revised.media));
        let orig = collect_section_info(old, &doc.last_section, &doc.parts, orig_media, ctx.opts, (!ctx.plain_revised).then_some(&mut interner));
        let rev =
            collect_section_info(new, &revised.last_section, &revised.parts, rev_media, ctx.opts, (!ctx.plain_revised).then_some(&mut interner));
        (orig, rev)
    };

    let topo = OutBreakTopology::build(&orig_secs, rev_secs.len(), &trace.out_breaks, out);
    let surviving = align_sections((&orig_secs, &rev_secs), old, &trace.block_matches, &topo, ctx.plain_revised);
    let mut is_surviving = vec![false; orig_secs.len()];
    let mut surv_to_rev: BTreeMap<usize, usize> = BTreeMap::new();
    for &(u, v) in &surviving {
        if let Some(flag) = is_surviving.get_mut(u) {
            *flag = true;
        }
        surv_to_rev.insert(u, v);
    }

    reconcile_mismatched_empty_breaks(doc, (&orig_secs, &rev_secs), &surv_to_rev, (&trace.out_breaks, &topo), out, ctx);
    let live_breaks = live_break_out_indices(out);
    let (gained_slots, removed_final_slots) = mark_deleted_section_parts(
        doc,
        (&orig_secs, &rev_secs),
        (&surviving, &is_surviving),
        (&topo.orig_breaks, &live_breaks),
        ctx.del,
        ctx.plain_revised,
    );
    let (del_author, del_date) = doc
        .revisions
        .get(ctx.del as usize)
        .map(|r| (r.author.clone(), r.date.clone()))
        .unwrap_or_else(|| (ctx.author.to_string(), ctx.date.to_string()));
    crate::cmd::insert::set_removed_final_hf_slots(doc, &del_author, &del_date, removed_final_slots);
    adopt_gained_section_parts(doc, revised, media, (&orig_secs, rev_secs.len(), &live_breaks, &trace.out_breaks), out, &gained_slots, ctx);

    // When the original final section itself was deleted, `doc.last_section` will become the
    // surviving final section after Accept All removes the preceding break(s). Track any
    // non-header/footer section property difference (e.g. `title_page`, page setup) via
    // `w:sectPrChange` so Accept All matches the surviving section and Reject All restores the
    // deleted final section's properties.
    let orig_last_u = orig_secs.len().saturating_sub(1);
    if !is_surviving.get(orig_last_u).copied().unwrap_or(true)
        && let Some(&(surv_last_u, _)) = surviving.last()
    {
        let old_last_stripped = strip_section(&doc.last_section);
        let target =
            if ctx.plain_revised { orig_secs.get(surv_last_u).map(|s| &s.props).unwrap_or(&revised.last_section) } else { &revised.last_section };
        let new_last_stripped = strip_section(target);
        if old_last_stripped != new_last_stripped {
            let headers = doc.last_section.headers;
            let footers = doc.last_section.footers;
            let fmt_change = if ctx.opts.formatting {
                let fmt_rev = format_revision(doc, ctx.author, ctx.date);
                wordcraft_doc::props::PropChange::boxed(fmt_rev, old_last_stripped)
            } else {
                None
            };
            doc.last_section = SectionProps { headers, footers, fmt_change, ..new_last_stripped };
        }
    }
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

/// Emit a matched (`Op::Same`) table pair into `out`. Layout-only or media-identical matches keep
/// the revised table as on `main`; tables with media differences are diffed cell by cell when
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
    wordcraft_doc::props::CellProps { fmt_change: None, span: 0, vmerge: wordcraft_doc::props::VMerge::None, ..c.clone() }
}

/// Build a formatting [`wordcraft_doc::props::PropChange`] when formatting tracking is active and
/// `old` differs from `new`.
fn fmt_prop_change<T: PartialEq>(doc: &mut Document, ctx: &DiffCtx<'_>, old: T, new: &T) -> Option<Box<wordcraft_doc::props::PropChange<T>>> {
    if !ctx.opts.formatting || ctx.plain_revised || old == *new {
        return None;
    }
    let fmt_rev = format_revision(doc, ctx.author, ctx.date);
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
    let fmt_rev = format_revision(doc, ctx.author, ctx.date);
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
        rb.props = strip_row_props(&rb.props);
        rb.props.fmt_change = record_prop_change(doc, ctx, strip_row_props(&ra.props), &rb.props);
        for (ca, cb) in ra.cells.iter().zip(&mut rb.cells) {
            cb.props.fmt_change = None;
            cb.props.fmt_change = record_cell_change(doc, ctx, &ca.props, &cb.props);
            if ca.blocks != cb.blocks {
                cb.blocks = diff_blocks(doc, &ca.blocks, &cb.blocks, ctx, depth + 1, None);
                if cb.blocks.is_empty() {
                    cb.blocks.push(para_block(Paragraph::new()));
                }
            }
        }
    }
    t
}

/// Find or create the formatting revision entry for `author` and `date`.
fn format_revision(doc: &mut Document, author: &str, date: &str) -> u32 {
    if let Some(i) = doc.revisions.iter().rposition(|r| r.kind == RevisionKind::Format && r.author == author && r.instant() == date) {
        return u32::try_from(i).unwrap_or(u32::MAX);
    }
    doc.revisions.push(crate::cmd::made_revision(RevisionKind::Format, author.to_string(), date.to_string()));
    u32::try_from(doc.revisions.len().saturating_sub(1)).unwrap_or(u32::MAX)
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
    let pre = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (ra, rb) = (a.get(pre..).unwrap_or_default(), b.get(pre..).unwrap_or_default());
    let suf = ra.iter().rev().zip(rb.iter().rev()).take_while(|(x, y)| x == y).count();
    let mut rem_a = ra.get(..ra.len().saturating_sub(suf)).unwrap_or_default();
    let mut rem_b = rb.get(..rb.len().saturating_sub(suf)).unwrap_or_default();
    let mut ops = vec![Op::Same; pre];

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
    ops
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

/// A token of a changed paragraph: a word (or character), or an inline object without text
/// of its own (a text box anchor, a picture, a bookmark…), which is compared and kept whole.
/// Each token also carries the byte range it came from in its source paragraph, so the output
/// segment can take the formatting of the run it came from instead of the paragraph's first run.
enum Tok<'a> {
    Text(String, std::ops::Range<usize>),
    Obj(&'a InlineObject, std::ops::Range<usize>),
}

/// What a comparison sees of a token: the text as the options say, an object with the text of
/// the text boxes it shows instead of their story ids (each document numbers its own stories).
#[derive(PartialEq)]
enum Key {
    Text(String),
    Obj(Box<InlineObject>, Vec<String>),
}

/// Computes a comparison key for an inline object, taking text box content from `parts` into account.
fn obj_key(parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>, o: &InlineObject) -> Key {
    let texts = o.text_boxes().into_iter().map(|id| parts.get(&id).map(part_text).unwrap_or_default()).collect();
    let mut o = o.clone();
    for story in o.text_box_slots() {
        *story = None;
    }
    Key::Obj(Box::new(o), texts)
}

/// Normalized plain-text prefixes immediately preceding each `NoteRef` in `p`.
fn note_ref_positions(p: &Paragraph, opts: &CompareOptions) -> Vec<String> {
    let mut positions = Vec::new();
    let mut plain = String::with_capacity(p.text.len());
    let mut k_obj = 0usize;
    for c in p.text.chars() {
        if c == OBJ {
            if let Some(o) = p.objects.get(k_obj) {
                if matches!(o, InlineObject::NoteRef { .. }) {
                    positions.push(opts.key(&plain));
                }
                plain.push_str(o.plain_text());
            }
            k_obj = k_obj.saturating_add(1);
        } else {
            plain.push(c);
        }
    }
    positions
}

/// Whether two paragraphs hold the same objects, as compared, with note references at the same
/// normalized text positions.
fn same_objects(parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>, opts: &CompareOptions, a: &Paragraph, b: &Paragraph) -> bool {
    if a.objects.len() != b.objects.len() || !a.objects.iter().zip(&b.objects).all(|(x, y)| x == y || obj_key(parts, x) == obj_key(parts, y)) {
        return false;
    }
    if a.text != b.text && a.objects.iter().any(|o| matches!(o, InlineObject::NoteRef { .. })) {
        return note_ref_positions(a, opts) == note_ref_positions(b, opts);
    }
    true
}

/// Words with the spaces after them ("The ", "cat "), or single characters, and the objects
/// between them. Objects with text (fields, equations…) count as their text. Each token records
/// the byte range it came from in `p`, so its output segment can take that source run's
/// formatting. An object's flattened text (or a broken marker's placeholder) maps to the marker's
/// own range, which is the nearest formatting the object has.
fn tokens(p: &Paragraph, characters: bool) -> Vec<Tok<'_>> {
    fn push(v: &mut Vec<Tok<'_>>, cur: &mut String, start: usize, end: usize, c: char, characters: bool) {
        cur.push(c);
        if characters || c == ' ' {
            v.push(Tok::Text(std::mem::take(cur), start..end));
        }
    }
    let mut v = Vec::new();
    let mut cur = String::new();
    let mut cur_start = 0usize;
    let mut objects = p.objects.iter();
    for (i, c) in p.text.char_indices() {
        let marker = i..i + OBJ.len_utf8();
        if c != OBJ {
            if cur.is_empty() {
                cur_start = i;
            }
            push(&mut v, &mut cur, cur_start, i + c.len_utf8(), c, characters);
            continue;
        }
        match objects.next() {
            Some(o) if o.plain_text().is_empty() => {
                if !cur.is_empty() {
                    v.push(Tok::Text(std::mem::take(&mut cur), cur_start..i));
                }
                v.push(Tok::Obj(o, marker));
            }
            Some(o) => {
                for c in o.plain_text().chars() {
                    if cur.is_empty() {
                        cur_start = i;
                    }
                    push(&mut v, &mut cur, cur_start, marker.end, c, characters);
                }
            }
            None => {
                // A marker without its object (a broken paragraph): kept as a visible
                // placeholder, so the loss shows in the result instead of vanishing.
                log::warn!("compare: an object marker without its object");
                if cur.is_empty() {
                    cur_start = i;
                }
                push(&mut v, &mut cur, cur_start, marker.end, char::REPLACEMENT_CHARACTER, characters);
            }
        }
    }
    if !cur.is_empty() {
        v.push(Tok::Text(cur, cur_start..p.text.len()));
    }
    v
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
        SideProps { ranges: p.run_ranges().collect(), mark: &p.mark, cursor: 0 }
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
        let idx = self.ranges.partition_point(|(r, _)| r.start <= off);
        match idx.checked_sub(1).and_then(|i| self.ranges.get(i)) {
            Some((range, props)) if range.contains(&off) => props,
            _ => self.mark,
        }
    }

    /// The formatting of the source run a token came from: the run holding the token's first
    /// byte, with the revision metadata stripped. `ins`, `del` and `fmt_change` are indices into
    /// the *source* document's own revision table, and the rebuilt paragraph lives in the result
    /// document, whose table is a different one, so a source mark can never be carried across;
    /// `word_diff` stamps the compare's own `ins`/`del` on the segments it marks. The consequence
    /// is plain: a pre-existing pending revision inside a changed paragraph (say another author's
    /// deletion) is superseded by the compare result rather than preserved. The hyperlink is
    /// kept, because Reject restores it on a deleted run (at token granularity: the link is taken
    /// from the token's first byte, so a token that starts unlinked can lose a mid-token link).
    fn props_of(&mut self, t: &Tok<'_>) -> CharProps {
        let off = match t {
            Tok::Text(_, range) | Tok::Obj(_, range) => range.start,
        };
        let c = self.run_props(off);
        CharProps { ins: None, del: None, fmt_change: None, ..c.clone() }
    }
}

/// The props of an output token: those of the source run it came from, or — never expected, since
/// [`tokens`] and [`lcs_ops`] consume both sides in step — the given fallback. A miss is loud.
fn output_props(side: &mut SideProps<'_>, t: Option<&Tok<'_>>, fallback: &CharProps) -> CharProps {
    if t.is_none() {
        log::warn!("compare: a token range lookup missed; `tokens` and `lcs_ops` are out of step");
    }
    t.map(|t| side.props_of(t)).unwrap_or_else(|| fallback.clone())
}

/// Add a token at the end of `p` with `props`.
fn put(p: &mut Paragraph, t: Option<&Tok<'_>>, props: &CharProps) {
    let at = p.len();
    match t {
        Some(Tok::Text(t, _)) => {
            let _ = p.insert_text(at, t, props);
        }
        Some(Tok::Obj(o, _)) => {
            let _ = p.insert_object(at, (*o).clone(), props);
        }
        None => {}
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

/// Code-point ranges of the Unicode general categories P* (punctuation), Unicode 15.0.
/// Symbols (S*) and combining marks (M*) are deliberately absent: they are part of a word,
/// so `$1` differs from `1`, and a decomposed accent stays attached to its base letter.
const PUNCT_RANGES: &[(u32, u32)] = &[
    (0x0021, 0x0023),
    (0x0025, 0x002A),
    (0x002C, 0x002F),
    (0x003A, 0x003B),
    (0x003F, 0x0040),
    (0x005B, 0x005D),
    (0x005F, 0x005F),
    (0x007B, 0x007B),
    (0x007D, 0x007D),
    (0x00A1, 0x00A1),
    (0x00A7, 0x00A7),
    (0x00AB, 0x00AB),
    (0x00B6, 0x00B7),
    (0x00BB, 0x00BB),
    (0x00BF, 0x00BF),
    (0x037E, 0x037E),
    (0x0387, 0x0387),
    (0x055A, 0x055F),
    (0x0589, 0x058A),
    (0x05BE, 0x05BE),
    (0x05C0, 0x05C0),
    (0x05C3, 0x05C3),
    (0x05C6, 0x05C6),
    (0x05F3, 0x05F4),
    (0x0609, 0x060A),
    (0x060C, 0x060D),
    (0x061B, 0x061B),
    (0x061D, 0x061F),
    (0x066A, 0x066D),
    (0x06D4, 0x06D4),
    (0x0700, 0x070D),
    (0x07F7, 0x07F9),
    (0x0830, 0x083E),
    (0x085E, 0x085E),
    (0x0964, 0x0965),
    (0x0970, 0x0970),
    (0x09FD, 0x09FD),
    (0x0A76, 0x0A76),
    (0x0AF0, 0x0AF0),
    (0x0C77, 0x0C77),
    (0x0C84, 0x0C84),
    (0x0DF4, 0x0DF4),
    (0x0E4F, 0x0E4F),
    (0x0E5A, 0x0E5B),
    (0x0F04, 0x0F12),
    (0x0F14, 0x0F14),
    (0x0F3A, 0x0F3D),
    (0x0F85, 0x0F85),
    (0x0FD0, 0x0FD4),
    (0x0FD9, 0x0FDA),
    (0x104A, 0x104F),
    (0x10FB, 0x10FB),
    (0x1360, 0x1368),
    (0x1400, 0x1400),
    (0x166E, 0x166E),
    (0x169B, 0x169C),
    (0x16EB, 0x16ED),
    (0x1735, 0x1736),
    (0x17D4, 0x17D6),
    (0x17D8, 0x17DA),
    (0x1800, 0x180A),
    (0x1944, 0x1945),
    (0x1A1E, 0x1A1F),
    (0x1AA0, 0x1AA6),
    (0x1AA8, 0x1AAD),
    (0x1B5A, 0x1B60),
    (0x1B7D, 0x1B7E),
    (0x1BFC, 0x1BFF),
    (0x1C3B, 0x1C3F),
    (0x1C7E, 0x1C7F),
    (0x1CC0, 0x1CC7),
    (0x1CD3, 0x1CD3),
    (0x2010, 0x2027),
    (0x2030, 0x2043),
    (0x2045, 0x2051),
    (0x2053, 0x205E),
    (0x207D, 0x207E),
    (0x208D, 0x208E),
    (0x2308, 0x230B),
    (0x2329, 0x232A),
    (0x2768, 0x2775),
    (0x27C5, 0x27C6),
    (0x27E6, 0x27EF),
    (0x2983, 0x2998),
    (0x29D8, 0x29DB),
    (0x29FC, 0x29FD),
    (0x2CF9, 0x2CFC),
    (0x2CFE, 0x2CFF),
    (0x2D70, 0x2D70),
    (0x2E00, 0x2E2E),
    (0x2E30, 0x2E4F),
    (0x2E52, 0x2E5D),
    (0x3001, 0x3003),
    (0x3008, 0x3011),
    (0x3014, 0x301F),
    (0x3030, 0x3030),
    (0x303D, 0x303D),
    (0x30A0, 0x30A0),
    (0x30FB, 0x30FB),
    (0xA4FE, 0xA4FF),
    (0xA60D, 0xA60F),
    (0xA673, 0xA673),
    (0xA67E, 0xA67E),
    (0xA6F2, 0xA6F7),
    (0xA874, 0xA877),
    (0xA8CE, 0xA8CF),
    (0xA8F8, 0xA8FA),
    (0xA8FC, 0xA8FC),
    (0xA92E, 0xA92F),
    (0xA95F, 0xA95F),
    (0xA9C1, 0xA9CD),
    (0xA9DE, 0xA9DF),
    (0xAA5C, 0xAA5F),
    (0xAADE, 0xAADF),
    (0xAAF0, 0xAAF1),
    (0xABEB, 0xABEB),
    (0xFD3E, 0xFD3F),
    (0xFE10, 0xFE19),
    (0xFE30, 0xFE52),
    (0xFE54, 0xFE61),
    (0xFE63, 0xFE63),
    (0xFE68, 0xFE68),
    (0xFE6A, 0xFE6B),
    (0xFF01, 0xFF03),
    (0xFF05, 0xFF0A),
    (0xFF0C, 0xFF0F),
    (0xFF1A, 0xFF1B),
    (0xFF1F, 0xFF20),
    (0xFF3B, 0xFF3D),
    (0xFF3F, 0xFF3F),
    (0xFF5B, 0xFF5B),
    (0xFF5D, 0xFF5D),
    (0xFF5F, 0xFF65),
    (0x10100, 0x10102),
    (0x1039F, 0x1039F),
    (0x103D0, 0x103D0),
    (0x1056F, 0x1056F),
    (0x10857, 0x10857),
    (0x1091F, 0x1091F),
    (0x1093F, 0x1093F),
    (0x10A50, 0x10A58),
    (0x10A7F, 0x10A7F),
    (0x10AF0, 0x10AF6),
    (0x10B39, 0x10B3F),
    (0x10B99, 0x10B9C),
    (0x10EAD, 0x10EAD),
    (0x10F55, 0x10F59),
    (0x10F86, 0x10F89),
    (0x11047, 0x1104D),
    (0x110BB, 0x110BC),
    (0x110BE, 0x110C1),
    (0x11140, 0x11143),
    (0x11174, 0x11175),
    (0x111C5, 0x111C8),
    (0x111CD, 0x111CD),
    (0x111DB, 0x111DB),
    (0x111DD, 0x111DF),
    (0x11238, 0x1123D),
    (0x112A9, 0x112A9),
    (0x1144B, 0x1144F),
    (0x1145A, 0x1145B),
    (0x1145D, 0x1145D),
    (0x114C6, 0x114C6),
    (0x115C1, 0x115D7),
    (0x11641, 0x11643),
    (0x11660, 0x1166C),
    (0x116B9, 0x116B9),
    (0x1173C, 0x1173E),
    (0x1183B, 0x1183B),
    (0x11944, 0x11946),
    (0x119E2, 0x119E2),
    (0x11A3F, 0x11A46),
    (0x11A9A, 0x11A9C),
    (0x11A9E, 0x11AA2),
    (0x11B00, 0x11B09),
    (0x11C41, 0x11C45),
    (0x11C70, 0x11C71),
    (0x11EF7, 0x11EF8),
    (0x11F43, 0x11F4F),
    (0x11FFF, 0x11FFF),
    (0x12470, 0x12474),
    (0x12FF1, 0x12FF2),
    (0x16A6E, 0x16A6F),
    (0x16AF5, 0x16AF5),
    (0x16B37, 0x16B3B),
    (0x16B44, 0x16B44),
    (0x16E97, 0x16E9A),
    (0x16FE2, 0x16FE2),
    (0x1BC9F, 0x1BC9F),
    (0x1DA87, 0x1DA8B),
    (0x1E95E, 0x1E95F),
];

/// Whether `c` is Unicode punctuation (general category P*).
fn is_punctuation(c: char) -> bool {
    let cp = c as u32;
    PUNCT_RANGES
        .binary_search_by(|&(lo, hi)| {
            if hi < cp {
                std::cmp::Ordering::Less
            } else if lo > cp {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// Whether two changed paragraphs genuinely share body content for section-identity tracing,
/// independent of word vs. character diff granularity (`opts.characters`).
///
/// Requires at least one shared whitespace-delimited word, compared with surrounding punctuation
/// stripped and respecting `opts.case`, or a matching non-text inline object, so coincidental
/// punctuation or single-character suffix matches (such as `"Old."` vs. `"New."` in character
/// mode) never count as shared section body, while a punctuation-only edit to a shared word
/// (`"Introduction"` -> `"Introduction."`) still does. The non-text object scan is charged
/// against `budget`.
fn paragraphs_share_body_content(
    parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>,
    opts: &CompareOptions,
    a: &Paragraph,
    b: &Paragraph,
    budget: &mut u64,
) -> bool {
    let norm_word = |w: &str| -> Option<String> {
        // Compare words with surrounding punctuation stripped, so a punctuation-only edit
        // (`Introduction` -> `Introduction.`) still shares the word. Only the punctuation
        // category is stripped: combining marks and symbols are part of the word (decomposed
        // `ma\u{301}` vs `ma\u{300}` differ; `$1` vs `1` and `\u{20ac}1` vs `\u{00a5}1` differ).
        // A token with no alphanumeric character (e.g. a section sign or `.`) never counts.
        let w = w.trim_matches(is_punctuation);
        if w.is_empty() || !w.chars().any(char::is_alphanumeric) {
            return None;
        }
        Some(if opts.case { w.to_string() } else { w.to_lowercase() })
    };
    let a_plain = a.plain_text();
    let b_plain = b.plain_text();
    let a_words: std::collections::HashSet<String> = a_plain.split_whitespace().filter_map(norm_word).collect();
    if !a_words.is_empty() && b_plain.split_whitespace().filter_map(norm_word).any(|w| a_words.contains(&w)) {
        return true;
    }
    // Structural end markers (field end, content-control end) are payload-free and identical
    // across unrelated fields and controls, so they are not body evidence; content-bearing
    // objects (images, shapes, ...) still are.
    let is_evidence_obj = |o: &InlineObject| o.plain_text().is_empty() && !matches!(o, InlineObject::FieldEnd | InlineObject::ControlEnd);
    let a_obj_count = a.objects.iter().filter(|o| is_evidence_obj(o)).count();
    let b_obj_count = b.objects.iter().filter(|o| is_evidence_obj(o)).count();
    if a_obj_count == 0 || b_obj_count == 0 {
        return false;
    }
    let pairs = (a_obj_count as u64).saturating_mul(b_obj_count as u64);
    if pairs > *budget {
        return false;
    }
    *budget = budget.saturating_sub(pairs);
    let a_objs: Vec<Key> = a.objects.iter().filter(|o| is_evidence_obj(o)).map(|o| obj_key(parts, o)).collect();
    b.objects.iter().filter(|o| is_evidence_obj(o)).any(|o| a_objs.contains(&obj_key(parts, o)))
}

/// Returns `true` if paragraph `p` contains any CJK character.
fn para_has_cjk(p: &Paragraph) -> bool {
    if p.objects.is_empty() { p.text.chars().any(wordcraft_fonts::is_cjk) } else { p.plain_text().chars().any(wordcraft_fonts::is_cjk) }
}

/// Diffs two matched paragraphs either at word granularity or at character granularity according
/// to `ctx.opts.characters`. When character-level diff is requested but either paragraph exceeds
/// [`MAX_CHAR_DIFF`] characters, falls back to word-level diff and increments `ctx.char_fallbacks`
/// so callers can discover the fallback. Paired CJK paragraphs also use character-level diffing when
/// within [`MAX_CHAR_DIFF`].
fn word_diff(doc: &mut Document, a: &Paragraph, b: &Paragraph, ctx: &mut DiffCtx<'_>) -> Paragraph {
    let chars = if ctx.opts.characters {
        if para_exceeds_char_limit(a, MAX_CHAR_DIFF) || para_exceeds_char_limit(b, MAX_CHAR_DIFF) {
            *ctx.char_fallbacks = ctx.char_fallbacks.saturating_add(1);
            false
        } else {
            true
        }
    } else if para_has_cjk(a) || para_has_cjk(b) {
        !para_exceeds_char_limit(a, MAX_CHAR_DIFF) && !para_exceeds_char_limit(b, MAX_CHAR_DIFF)
    } else {
        false
    };
    let plain_revised = ctx.plain_revised;
    let (ta, tb) = (tokens(a, chars), tokens(b, chars));
    let (mut a_props, mut b_props) = (SideProps::new(a), SideProps::new(b));
    let (ka, kb): (Vec<_>, Vec<_>) = {
        let key = |t: &Tok<'_>| match t {
            Tok::Text(t, _) => Key::Text(ctx.opts.key(t)),
            Tok::Obj(o, _) => obj_key(&doc.parts, o),
        };
        (ta.iter().map(&key).collect(), tb.iter().map(&key).collect())
    };
    let ops = lcs_ops(&ka, &kb, ctx.budget);
    // Only at character granularity: a matched whole word almost never happens by coincidence,
    // but a matched single character very often does (digits, punctuation), so only there does
    // a short interior match need folding back into its surrounding edit.
    let ops = if chars { collapse_noise_matches(&ops) } else { ops };
    let mut p = Paragraph::new();
    // The revised paragraph's properties are used with its revision bookkeeping stripped, like runs
    // (`SideProps::props_of`) and the mark, because `fmt_change`/`num_change` are indices into the revised
    // document's own revision table and are meaningless in the result document. A plain-text
    // revised side, which carries no paragraph properties of its own, falls back to the original's,
    // stripped the same way, so pre-existing revision state never leaks into the rebuilt paragraph.
    p.props = if plain_revised && b.props.is_empty() { a.props.formatting() } else { b.props.formatting() };
    p.props.fmt_change = fmt_prop_change(doc, ctx, a.props.formatting(), &p.props);
    // The paragraph mark (the formatting typing into the paragraph's end would get) is the revised
    // paragraph's when it comes from a document, and the original's when the revised side is plain
    // text and has no mark of its own. Its own revision bookkeeping (`ins`, `del`, `fmt_change`)
    // is cleared because those indices belong to another document's revision table.
    p.mark = if plain_revised {
        CharProps { ins: None, del: None, fmt_change: None, ..a.mark.clone() }
    } else {
        CharProps { ins: None, del: None, fmt_change: None, ..b.mark.clone() }
    };
    p.mark.fmt_change = fmt_prop_change(doc, ctx, a.mark.formatting(), &p.mark.formatting());
    let fallback = a.runs.first().map(|r| CharProps { ins: None, del: None, fmt_change: None, ..r.props.clone() }).unwrap_or_default();
    let fallback_b = b.runs.first().map(|r| CharProps { ins: None, del: None, fmt_change: None, ..r.props.clone() }).unwrap_or_default();
    let (mut i, mut j) = (0, 0);
    for op in ops {
        match op {
            Op::Same => {
                // Equal as compared (perhaps up to case or spacing): the revised text, but the
                // formatting of the run it stands for. For a document revised side that is the
                // revised run, as issue #3749 prescribes ("Copy unchanged tokens from the revised
                // paragraph with their own properties"), recording a formatting revision when
                // `ctx.opts.formatting` is enabled so Reject All restores the original formatting;
                // a plain-text revised side has no runs to speak of, so the original run's
                // formatting is kept instead.
                let old_props = output_props(&mut a_props, ta.get(i), &fallback);
                let props = if plain_revised {
                    old_props
                } else {
                    let mut p_b = output_props(&mut b_props, tb.get(j), &fallback_b);
                    p_b.fmt_change = fmt_prop_change(doc, ctx, old_props.formatting(), &p_b.formatting());
                    p_b
                };
                put(&mut p, tb.get(j), &props);
                i += 1;
                j += 1;
            }
            Op::Del => {
                let props = output_props(&mut a_props, ta.get(i), &fallback);
                put(&mut p, ta.get(i), &CharProps { del: Some(ctx.del), ..props });
                i += 1;
            }
            Op::Ins => {
                let props = tb.get(j).map(|t| b_props.props_of(t)).unwrap_or_else(|| fallback.clone());
                put(&mut p, tb.get(j), &CharProps { ins: Some(ctx.ins), ..props });
                j += 1;
            }
        }
    }
    p
}
