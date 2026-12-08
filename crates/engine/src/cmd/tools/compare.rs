use std::borrow::Cow;
use std::collections::BTreeMap;

use super::{
    Arc, Block, CharProps, CmdError, CmdResult, Document, InlineObject, Paragraph, RevisionKind, Selection, Session, StoryRef, Value, json, p,
    para_block,
};
use wordcraft_doc::para::OBJ;

/// Compare and Combine take the same settings.
pub(super) const COMPARE_PARAMS: &str = r#"{"path"?: string (revised document), "text"?: string (revised text), "original"?: string (original document; default: this one), "author"?: string (label changes with), "caseChanges"?: bool, "whiteSpace"?: bool, "formatting"?: bool (default true: differences count), "level"?: "word|character" (character: paragraphs over 2000 characters fall back to word; see characterFallback/notHonoured), "showIn"?: "original|revised|new" (revised/new: an untitled document), "moves"|"comments"|"tables"|"headersFooters"|"textBoxes"|"fields"?: bool (accepted; not honoured yet except tables, always compared), "footnotes"?: bool (default true: compare footnotes and endnotes)}"#;

/// What Compare / Combine compares (the More >> settings of Word's dialog).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct CompareOptions {
    /// Differences only in letter case count as changes.
    pub(super) case: bool,
    /// Differences only in white space count as changes.
    pub(super) white_space: bool,
    /// Formatting differences become tracked formatting changes.
    pub(super) formatting: bool,
    /// Changed paragraphs are compared character by character (else word by word).
    pub(super) characters: bool,
}

impl CompareOptions {
    /// The text a comparison sees: case folded and white space collapsed as the options say.
    pub(super) fn key(&self, t: &str) -> String {
        let t = if self.white_space { t.to_string() } else { t.split_whitespace().collect::<Vec<_>>().join(" ") };
        if self.case { t } else { t.to_lowercase() }
    }

    /// Borrowed variant of [`Self::key`] that avoids allocating when both case and whitespace are preserved.
    fn key_cow<'a>(&self, t: &'a str) -> Cow<'a, str> {
        if self.white_space && self.case { Cow::Borrowed(t) } else { Cow::Owned(self.key(t)) }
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
    sim_budget: &'a mut u64,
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
    let new: Vec<Arc<Block>> = if revised.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox) {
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
    s.doc.revisions.push(crate::cmd::made_revision(RevisionKind::Insert, author.clone(), date.clone()));
    let ins = (s.doc.revisions.len() - 1) as u32;
    s.doc.revisions.push(crate::cmd::made_revision(RevisionKind::Delete, author.clone(), date.clone()));
    let del = (s.doc.revisions.len() - 1) as u32;
    let mut sim_budget = MAX_SIM_BUDGET;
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
            sim_budget: &mut sim_budget,
            char_fallbacks: &mut char_fallbacks,
            table_fallbacks: &mut table_fallbacks,
            changes: 0,
            plain_revised,
        };
        let out = diff_blocks(&mut s.doc, &old, &new, &mut ctx, 0);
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

/// Builds the comparison output paragraph for an unchanged block pair in `O(runs_a + runs_b)` time,
/// preserving the original's tracked revision metadata and recording formatting differences when
/// formatting comparison is enabled.
fn build_same_para(doc: &mut Document, pa: &Paragraph, pb: &Paragraph, ctx: &DiffCtx<'_>) -> (Paragraph, bool) {
    let track_fmt = ctx.opts.formatting && !ctx.plain_revised;
    if pa.text == pb.text && !track_fmt {
        return (pa.clone(), false);
    }

    let mut p = pb.clone();
    let mut new_fmt = false;
    let map = if pa.text == pb.text { None } else { Some(map_byte_offsets(&pa.text, &pb.text, ctx.opts)) };

    let ra: Vec<_> = pa.run_ranges().collect();
    let rb: Vec<_> = pb.run_ranges().collect();
    let mut out_runs: Vec<wordcraft_doc::para::Run> = Vec::with_capacity(ra.len().max(rb.len()));
    let push_run = |out: &mut Vec<wordcraft_doc::para::Run>, len: usize, props: CharProps| {
        if len == 0 {
            return;
        }
        match out.last_mut() {
            Some(last) if last.props == props => last.len += len,
            _ => out.push(wordcraft_doc::para::Run { len, props }),
        }
    };
    let gap_props = |props_b: &CharProps, props_a: Option<&CharProps>| -> CharProps {
        if !track_fmt && let Some(pa_props) = props_a {
            return pa_props.clone();
        }
        let mut pr = props_b.clone();
        pr.ins = props_a.and_then(|p| p.ins);
        pr.del = props_a.and_then(|p| p.del);
        pr.fmt_change = props_a.and_then(|p| p.fmt_change.clone());
        pr
    };
    let (mut ia, mut ib) = (0usize, 0usize);
    let mut cur = 0usize;
    while let (Some((r_a, props_a)), Some((r_b, props_b))) = (ra.get(ia), rb.get(ib)) {
        let (a_start, a_end) = match &map {
            Some(m) => (m.get(r_a.start).copied().unwrap_or(pb.text.len()), m.get(r_a.end).copied().unwrap_or(pb.text.len())),
            None => (r_a.start, r_a.end),
        };
        let from = a_start.max(r_b.start).max(cur);
        // Fill any unmapped gap in `pb` (for example leading whitespace ignored when
        // `whiteSpace: false`) before `from` so run lengths stay aligned with `pb.text`.
        let gap_end = from.min(r_b.end);
        if cur < gap_end {
            push_run(&mut out_runs, gap_end - cur, gap_props(props_b, Some(props_a)));
            cur = gap_end;
        }
        let to = a_end.min(r_b.end);
        if from < to {
            let props = if !track_fmt {
                (*props_a).clone()
            } else {
                let mut pr = (*props_b).clone();
                pr.ins = props_a.ins;
                pr.del = props_a.del;
                if props_a.formatting() != props_b.formatting() {
                    pr.fmt_change = merge_fmt_change(doc, ctx, props_a.formatting(), &props_b.formatting(), props_a.fmt_change.as_deref());
                    new_fmt = true;
                } else {
                    pr.fmt_change = props_a.fmt_change.clone();
                }
                pr
            };
            push_run(&mut out_runs, to - from, props);
            cur = to;
        }
        if a_end <= r_b.end {
            ia += 1;
        }
        if r_b.end <= a_end {
            ib += 1;
        }
    }
    let tail_a = ra.last().map(|(_, p)| *p);
    while let Some((r_b, props_b)) = rb.get(ib) {
        let gap_from = r_b.start.max(cur);
        if gap_from < r_b.end {
            push_run(&mut out_runs, r_b.end - gap_from, gap_props(props_b, tail_a));
            cur = r_b.end;
        }
        ib += 1;
    }
    p.runs = out_runs;
    p.normalize();
    p.touch();

    if !track_fmt {
        p.mark = pa.mark.clone();
        p.props = pa.props.clone();
        p.section = pa.section.clone();
        return (p, false);
    }

    p.mark.ins = pa.mark.ins;
    p.mark.del = pa.mark.del;
    if pa.mark.formatting() != pb.mark.formatting() {
        p.mark.fmt_change = merge_fmt_change(doc, ctx, pa.mark.formatting(), &pb.mark.formatting(), pa.mark.fmt_change.as_deref());
        new_fmt = true;
    } else {
        p.mark.fmt_change = pa.mark.fmt_change.clone();
    }

    if pa.props.formatting() != pb.props.formatting() {
        p.props.fmt_change = merge_fmt_change(doc, ctx, pa.props.formatting(), &pb.props.formatting(), pa.props.fmt_change.as_deref());
        new_fmt = true;
    } else {
        p.props.fmt_change = pa.props.fmt_change.clone();
    }

    if let (Some(sa), Some(sb)) = (&pa.section, &mut p.section) {
        let old_sec = strip_section(sa);
        let new_sec = strip_section(sb);
        if old_sec != new_sec {
            sb.fmt_change = merge_fmt_change(doc, ctx, old_sec, &new_sec, sa.fmt_change.as_deref());
            new_fmt = true;
        } else {
            sb.fmt_change = sa.fmt_change.clone();
        }
    }

    (p, new_fmt)
}

/// Emits alignment pairs within an edit run, diffing paired paragraphs or treating unmatched
/// and mismatched section blocks as whole-block deletions and insertions. Returns the number of changes added.
fn emit_run_pairs(
    doc: &mut Document,
    pairs: &[RunPair],
    old_slice: &[Arc<Block>],
    new_slice: &[Arc<Block>],
    ctx: &mut DiffCtx<'_>,
    out: &mut Vec<Arc<Block>>,
) -> usize {
    let mut changes = 0usize;
    for &pair in pairs {
        match pair {
            RunPair::Diff(u, v) => {
                if let (Some(Block::Para(pa)), Some(Block::Para(pb))) = (old_slice.get(u).map(|x| &**x), new_slice.get(v).map(|x| &**x)) {
                    if section_incompatible(pa, pb, ctx.opts, ctx.plain_revised) {
                        if let Some(x) = old_slice.get(u) {
                            out.push(Arc::new(mark_block(
                                x,
                                &|c| {
                                    // An existing deletion is another author's: keep their revision
                                    // stamp instead of re-attributing the paragraph to this compare.
                                    c.del.get_or_insert(ctx.del);
                                },
                                &|_| {},
                            )));
                            changes += 1;
                        }
                        if let Some(x) = new_slice.get(v) {
                            out.push(Arc::new(mark_inserted_block(x, ctx.ins)));
                            changes += 1;
                        }
                    } else {
                        out.push(para_block(word_diff(doc, pa, pb, ctx)));
                        changes += 1;
                    }
                }
            }
            RunPair::Del(u) => {
                if let Some(x) = old_slice.get(u) {
                    out.push(Arc::new(mark_block(
                        x,
                        &|c| {
                            // An existing deletion is another author's: keep their revision
                            // stamp instead of re-attributing the paragraph to this compare.
                            c.del.get_or_insert(ctx.del);
                        },
                        &|_| {},
                    )));
                    changes += 1;
                }
            }
            RunPair::Ins(v) => {
                if let Some(x) = new_slice.get(v) {
                    out.push(Arc::new(mark_inserted_block(x, ctx.ins)));
                    changes += 1;
                }
            }
        }
    }
    changes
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
    let frag = wordcraft_doc::edit::Fragment { parts, media: BTreeMap::new(), blocks: frag_blocks };
    doc.adopt_fragment(&frag).into_iter().map(Arc::new).collect()
}

/// Compare two block slices (`old` vs `new`) at table nesting `depth`, emitting tracked changes.
fn diff_blocks(doc: &mut Document, old: &[Arc<Block>], new: &[Arc<Block>], ctx: &mut DiffCtx<'_>, depth: usize) -> Vec<Arc<Block>> {
    let key = |b: &Arc<Block>| match &**b {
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
                    if section_incompatible(pa, pb, ctx.opts, ctx.plain_revised) {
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
                            ctx.changes = ctx.changes.saturating_add(1);
                        }
                        if let Some(x) = b {
                            out.push(Arc::new(mark_inserted_block(x, ctx.ins)));
                            ctx.changes = ctx.changes.saturating_add(1);
                        }
                    } else if !same_objects(&doc.parts, ctx.opts, pa, pb) {
                        // Same text, but objects (text boxes, pictures…) differ: diffed, so the
                        // original's objects aren't lost.
                        out.push(para_block(word_diff(doc, pa, pb, ctx)));
                        ctx.changes = ctx.changes.saturating_add(1);
                    } else {
                        let (p, changed) = build_same_para(doc, pa, pb, ctx);
                        if changed {
                            ctx.changes = ctx.changes.saturating_add(1);
                        }
                        out.push(para_block(p));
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
                // A run of deletions and insertions: changed paragraphs pair up by text similarity
                // and are diffed word by word (or by character); unpartnered blocks are deleted
                // or inserted whole.
                let run = ops.get(k..).unwrap_or_default().iter().take_while(|o| **o != Op::Same).count();
                let dels = ops.get(k..k + run).unwrap_or_default().iter().filter(|o| **o == Op::Del).count();
                let inss = run - dels;
                let old_slice = old.get(i..i + dels).unwrap_or_default();
                let new_slice = new.get(j..j + inss).unwrap_or_default();
                let run_cap = MAX_RUN_SIM_BUDGET.min(*ctx.sim_budget);
                let mut run_budget = run_cap;
                let pairs = align_block_run(old_slice, new_slice, ctx.opts, ctx.plain_revised, &mut run_budget);
                *ctx.sim_budget = ctx.sim_budget.saturating_sub(run_cap.saturating_sub(run_budget));
                let added = emit_run_pairs(doc, &pairs, old_slice, new_slice, ctx, &mut out);
                ctx.changes = ctx.changes.saturating_add(added);
                i += dels;
                j += inss;
                k += run.max(1);
            }
            None => break,
        }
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

/// Build a formatting [`wordcraft_doc::props::PropChange`] while preserving an existing own-author
/// baseline so Reject restores the formatting from before the author's first edit, or clearing the
/// change if formatting was reverted back to that baseline.
fn merge_fmt_change<T: Clone + PartialEq>(
    doc: &mut Document,
    ctx: &DiffCtx<'_>,
    old: T,
    new: &T,
    prior: Option<&wordcraft_doc::props::PropChange<T>>,
) -> Option<Box<wordcraft_doc::props::PropChange<T>>> {
    if !ctx.opts.formatting || ctx.plain_revised || old == *new {
        return prior.cloned().map(Box::new);
    }
    let own = prior.filter(|c| doc.revisions.get(c.rev as usize).is_some_and(|r| r.author == ctx.author));
    let baseline = own.map(|c| c.old.clone()).unwrap_or(old);
    if baseline == *new {
        return None;
    }
    let rev = own.map(|c| c.rev).unwrap_or_else(|| format_revision(doc, ctx.author, ctx.date));
    wordcraft_doc::props::PropChange::boxed(rev, baseline)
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
                cb.blocks = diff_blocks(doc, &ca.blocks, &cb.blocks, ctx, depth + 1);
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

/// Returns a copy of `b` with all text runs and paragraph marks marked as inserted under `ins`
/// iteratively, clearing foreign revision metadata including paragraph-level and section formatting changes.
fn mark_inserted_block(b: &Block, ins: u32) -> Block {
    let mut out = b.clone();
    let mut todo = vec![&mut out];
    while let Some(blk) = todo.pop() {
        match blk {
            Block::Para(p) => {
                let len = p.len();
                let _ = p.format(0, len, &|c| {
                    c.ins = Some(ins);
                    c.del = None;
                    c.fmt_change = None;
                });
                p.mark.ins = Some(ins);
                p.mark.del = None;
                p.mark.fmt_change = None;
                p.props.fmt_change = None;
                if let Some(sec) = p.section.as_deref_mut() {
                    sec.fmt_change = None;
                }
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

/// An alignment step within a run of changed blocks: pairing an old block with a revised
/// one for within-block diffing, or emitting an unpartnered block as deleted or inserted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RunPair {
    /// An original block at index `u` and a revised block at index `v` are paired and diffed.
    Diff(usize, usize),
    /// An original block at index `u` has no partner in the revised document and is deleted.
    Del(usize),
    /// A revised block at index `v` has no partner in the original document and is inserted.
    Ins(usize),
}

/// Minimum similarity (on a 0..=1000 scale) required to pair two paragraphs for within-block diffing.
///
/// Pairs scoring below this threshold are treated as independent deletions and insertions,
/// preventing accidental pairing of unrelated paragraphs across edit runs.
///
/// Exception: when no pair in an edit run reaches this threshold and both sides have the
/// same number of blocks (`n == m`), paragraph blocks fall back to 1-to-1 positional pairing
/// to preserve paragraph slots. See the fallback in [`align_block_run`]. This exception
/// does not apply when block counts differ.
const SIMILARITY_THRESHOLD: u32 = 400;

/// Minimum character similarity required to pair single-token paragraphs (such as headings)
/// when word tokenization shares zero common words.
///
/// A stricter threshold than [`SIMILARITY_THRESHOLD`] is enforced for single tokens to avoid
/// false matches from coincidental shared consonants between unrelated short words (such as
/// "first" vs "fifth"), while allowing genuine heading edits (e.g. "Introduction" vs "Introductions",
/// "Color" vs "Colour") to pair cleanly.
const SINGLE_TOKEN_SIMILARITY_THRESHOLD: u32 = 700;

/// Maximum number of DP cells (`old_len * new_len`) computed when aligning an edit run.
///
/// When an edit run exceeds this limit, alignment falls back to 1-to-1 positional pairing
/// rather than computing the full similarity matrix, bounding compute time on very large runs
/// at the cost of reintroducing mispairing risk for oversized runs.
const MAX_RUN_ALIGN_CELLS: usize = 1_000_000;

/// Per-run similarity LCS cell allowance so earlier edit runs (e.g. long CJK paragraphs)
/// cannot exhaust the shared document-wide similarity budget and starve later runs.
const MAX_RUN_SIM_BUDGET: u64 = 5_000_000;

/// Aggregate document-wide similarity LCS cell budget across all edit runs (including nested
/// table cells) in a single comparison.
pub(super) const MAX_SIM_BUDGET: u64 = 25_000_000;

/// Maximum `n * m` pairs scored by the cheap token-bag fallback when `sim_budget` is exhausted.
const MAX_CHEAP_ALIGN_CELLS: usize = 4_096;

/// Maximum number of word tokens considered per paragraph when computing similarity scores.
pub(super) const MAX_SIM_WORDS: usize = 500;

/// Maximum number of characters considered per paragraph when computing character similarity scores.
pub(super) const MAX_SIM_CHARS: usize = 200;

/// Precomputed representation of a block for fast paragraph similarity scoring.
#[derive(Clone, Debug)]
pub(super) enum PrecomputedBlock<'a> {
    /// A non-paragraph block (e.g. table), which does not participate in similarity scoring.
    NonPara,
    /// A paragraph block with normalized text and token representations.
    Para {
        /// Normalized comparison key.
        key: &'a str,
        /// Whether the text contains CJK ideographs.
        has_cjk: bool,
        /// Word tokens (capped at `MAX_SIM_WORDS`).
        words: Vec<&'a str>,
        /// Whitespace-stripped character tokens (capped at `MAX_SIM_CHARS`).
        chars: Vec<char>,
    },
}

/// Extracts a bounded sample of word tokens from a normalized text key.
///
/// When the text contains more than `limit` words, samples from the head, interior
/// (middle), and tail of the text. This ensures paragraphs sharing boilerplate
/// at both the start and the end cannot receive an artificially high similarity score
/// when their middles differ, while bounding memory and compute time to `O(limit)`.
pub(super) fn sample_words(key: &str, limit: usize) -> Vec<&str> {
    let total = key.split_whitespace().count();
    if total <= limit {
        return key.split_whitespace().collect();
    }
    let head_count = limit / 3;
    let tail_count = limit / 3;
    let mid_count = limit.saturating_sub(head_count).saturating_sub(tail_count);
    let mid_start = (total / 2).saturating_sub(mid_count / 2).max(head_count);
    let mid_end = mid_start.saturating_add(mid_count).min(total.saturating_sub(tail_count));
    let tail_start = total.saturating_sub(tail_count);

    let mut words = Vec::with_capacity(limit);
    for (i, w) in key.split_whitespace().enumerate() {
        if i < head_count || (i >= mid_start && i < mid_end) || i >= tail_start {
            words.push(w);
        }
    }
    words
}

/// Extracts a bounded sample of non-whitespace character tokens from a normalized text key.
///
/// When the text contains more than `limit` non-whitespace characters, samples from
/// the head, interior (middle), and tail of the text. This prevents long texts
/// sharing boilerplate at both the start and end from receiving an artificially
/// high similarity score when their middles differ.
pub(super) fn sample_chars(key: &str, limit: usize) -> Vec<char> {
    let total = key.chars().filter(|c| !c.is_whitespace()).count();
    if total <= limit {
        return key.chars().filter(|c| !c.is_whitespace()).collect();
    }
    let head_count = limit / 3;
    let tail_count = limit / 3;
    let mid_count = limit.saturating_sub(head_count).saturating_sub(tail_count);
    let mid_start = (total / 2).saturating_sub(mid_count / 2).max(head_count);
    let mid_end = mid_start.saturating_add(mid_count).min(total.saturating_sub(tail_count));
    let tail_start = total.saturating_sub(tail_count);

    let mut chars = Vec::with_capacity(limit);
    for (i, c) in key.chars().filter(|c| !c.is_whitespace()).enumerate() {
        if i < head_count || (i >= mid_start && i < mid_end) || i >= tail_start {
            chars.push(c);
        }
    }
    chars
}

/// Builds a precomputed token representation for a single block.
///
/// Pre-scans for CJK ideographs and extracts word and character samples bounded by
/// `MAX_SIM_WORDS` and `MAX_SIM_CHARS`. Non-paragraph blocks are marked as `NonPara`.
fn precompute_block<'a>(block: &Block, key: Option<&'a str>) -> PrecomputedBlock<'a> {
    match (block, key) {
        (Block::Para(_), Some(key)) => {
            let has_cjk = key.chars().any(wordcraft_fonts::is_cjk);
            let chars = sample_chars(key, MAX_SIM_CHARS);
            let words = sample_words(key, MAX_SIM_WORDS);
            PrecomputedBlock::Para { key, has_cjk, words, chars }
        }
        _ => PrecomputedBlock::NonPara,
    }
}

/// Extracts precomputed token representations for a sequence of blocks.
///
/// Normalizes paragraph plain text via `opts.key`, pre-scans for CJK ideographs,
/// and extracts word and character tokens bounded by `MAX_SIM_WORDS` and `MAX_SIM_CHARS`
/// (sampling from both head and tail for oversized paragraphs). Non-paragraph blocks
/// are marked as `NonPara`.
#[cfg(test)]
pub(super) fn precompute_blocks<'a>(blocks: &'a [Arc<Block>], keys: &'a [Option<String>]) -> Vec<PrecomputedBlock<'a>> {
    blocks.iter().zip(keys).map(|(b, k)| precompute_block(b, k.as_deref())).collect()
}

/// Builds a 1-to-1 positional pairing fallback for a block run.
///
/// Pairs paragraph blocks at matching indices as `RunPair::Diff`, and emits any non-paragraph
/// blocks (such as tables) or excess blocks as deletions and insertions.
fn positional_fallback(
    n: usize,
    m: usize,
    old_blocks: &[Arc<Block>],
    new_blocks: &[Arc<Block>],
    opts: &CompareOptions,
    plain_revised: bool,
) -> Vec<RunPair> {
    let mut pairs = Vec::with_capacity(n.max(m));
    for x in 0..n.max(m) {
        match (old_blocks.get(x), new_blocks.get(x)) {
            (Some(a), Some(b)) if matches!((&**a, &**b), (Block::Para(pa), Block::Para(pb)) if !section_incompatible(pa, pb, opts, plain_revised)) => {
                pairs.push(RunPair::Diff(x, x));
            }
            _ => {
                if x < n {
                    pairs.push(RunPair::Del(x));
                }
                if x < m {
                    pairs.push(RunPair::Ins(x));
                }
            }
        }
    }
    pairs
}

/// Pairs blocks in an edited run between exact matches.
///
/// When an edit run occurs, paragraphs are aligned by text similarity using dynamic programming
/// so that edited paragraphs retain their partners rather than collapsing into wholesale replacements.
///
/// Fallbacks and special cases:
/// - Single-pair run (`n == 1 && m == 1`): If both are section-compatible paragraphs, they are
///   directly paired as `RunPair::Diff(0, 0)` without running alignment; non-paragraph or
///   section-incompatible blocks emit `Del(0)` and `Ins(0)`.
/// - Oversize run (`n * m > MAX_RUN_ALIGN_CELLS`): Falls back to 1-to-1 positional pairing via
///   [`positional_fallback`], bounding CPU time on untrusted input.
/// - Exhausted work budget: Falls back to [`cheap_bounded_align`] (sorted token-bag overlap up to
///   `MAX_CHEAP_ALIGN_CELLS`, then [`positional_fallback`]).
/// - Zero-similarity equal-count run (`dp == 0 && n == m`): When no paragraph pair meets
///   [`SIMILARITY_THRESHOLD`] and both sides have equal block counts, compatible paragraph blocks are
///   paired positionally so that whole-run rewrites preserve paragraph slots and accept/reject cleanly.
///   When counts differ, unpartnered blocks are emitted as independent deletions and insertions.
/// - Non-paragraph blocks (such as tables): Do not participate in similarity scoring and are
///   emitted as deletions and insertions.
pub(super) fn align_block_run(
    old_blocks: &[Arc<Block>],
    new_blocks: &[Arc<Block>],
    opts: &CompareOptions,
    plain_revised: bool,
    budget: &mut u64,
) -> Vec<RunPair> {
    let n = old_blocks.len();
    let m = new_blocks.len();
    if n == 0 {
        return (0..m).map(RunPair::Ins).collect();
    }
    if m == 0 {
        return (0..n).map(RunPair::Del).collect();
    }
    if n == 1 && m == 1 {
        return match (old_blocks.first().map(|x| &**x), new_blocks.first().map(|x| &**x)) {
            (Some(Block::Para(pa)), Some(Block::Para(pb))) if !section_incompatible(pa, pb, opts, plain_revised) => {
                vec![RunPair::Diff(0, 0)]
            }
            _ => vec![RunPair::Del(0), RunPair::Ins(0)],
        };
    }
    if n.saturating_mul(m) > MAX_RUN_ALIGN_CELLS {
        return positional_fallback(n, m, old_blocks, new_blocks, opts, plain_revised);
    }

    let scores = match compute_align_scores(old_blocks, new_blocks, opts, plain_revised, budget) {
        Some(s) => s,
        None => return cheap_bounded_align(old_blocks, new_blocks, opts, plain_revised),
    };

    dp_align_from_scores(&scores, old_blocks, new_blocks, opts, plain_revised)
}

/// Runs the `n * m` block-alignment DP and backtracks from precomputed pair scores.
fn dp_align_from_scores(
    scores: &[u32],
    old_blocks: &[Arc<Block>],
    new_blocks: &[Arc<Block>],
    opts: &CompareOptions,
    plain_revised: bool,
) -> Vec<RunPair> {
    let n = old_blocks.len();
    let m = new_blocks.len();
    let stride = m.saturating_add(1);
    let total_dp_cells = (n.saturating_add(1)).saturating_mul(stride);
    let mut dp = vec![0u32; total_dp_cells];

    for u in 0..n {
        for v in 0..m {
            let skip_old = dp.get(u.saturating_mul(stride).saturating_add(v + 1)).copied().unwrap_or(0);
            let skip_new = dp.get((u + 1).saturating_mul(stride).saturating_add(v)).copied().unwrap_or(0);
            let mut best = skip_old.max(skip_new);
            let pair_score = scores.get(u.saturating_mul(m).saturating_add(v)).copied().unwrap_or(0);
            if pair_score > 0 {
                let diag = dp.get(u.saturating_mul(stride).saturating_add(v)).copied().unwrap_or(0);
                best = best.max(diag.saturating_add(pair_score));
            }
            if let Some(cell) = dp.get_mut((u + 1).saturating_mul(stride).saturating_add(v + 1)) {
                *cell = best;
            }
        }
    }

    // When no paragraph in the run shares enough similarity to form a confident pair,
    // and both sides have an equal number of blocks, pair positionally (1-to-1) so
    // wholesale replacements still preserve paragraph slots and reject cleanly.
    let final_dp = dp.get(n.saturating_mul(stride).saturating_add(m)).copied().unwrap_or(0);
    if final_dp == 0 && n == m {
        return positional_fallback(n, m, old_blocks, new_blocks, opts, plain_revised);
    }

    backtrack_align_dp(scores, &dp, n, m)
}

/// Counts multiset intersection size of two sorted slices in `O(a.len() + b.len())`.
fn sorted_overlap_count<T: Ord>(a: &[T], b: &[T]) -> usize {
    let (mut i, mut j, mut hits) = (0usize, 0usize, 0usize);
    while i < a.len() && j < b.len() {
        match a.get(i).zip(b.get(j)) {
            Some((va, vb)) => match va.cmp(vb) {
                std::cmp::Ordering::Less => i += 1,
                std::cmp::Ordering::Greater => j += 1,
                std::cmp::Ordering::Equal => {
                    hits += 1;
                    i += 1;
                    j += 1;
                }
            },
            None => break,
        }
    }
    hits
}

/// Scores two sorted token multisets via Sorensen-Dice without building an LCS DP matrix.
fn cheap_token_score<T: Ord>(a: &[T], b: &[T], threshold: u32) -> u32 {
    if a.is_empty() && b.is_empty() {
        return 1000;
    }
    if a.is_empty() || b.is_empty() {
        return 0;
    }
    let total = a.len().saturating_add(b.len());
    let max_possible = (2000u64 * a.len().min(b.len()) as u64) / total as u64;
    if max_possible < threshold as u64 {
        return 0;
    }
    let score = ((2000u64 * sorted_overlap_count(a, b) as u64) / total as u64) as u32;
    if score >= threshold { score } else { 0 }
}

/// Cheaper bounded pairing fallback used when the similarity LCS budget is exhausted.
///
/// Uses sorted token-bag overlap (`O(len_a + len_b)` per pair, no LCS DP table) when
/// `n * m <= MAX_CHEAP_ALIGN_CELLS`, falling back to [`positional_fallback`] for larger runs.
fn cheap_bounded_align(old_blocks: &[Arc<Block>], new_blocks: &[Arc<Block>], opts: &CompareOptions, plain_revised: bool) -> Vec<RunPair> {
    let n = old_blocks.len();
    let m = new_blocks.len();
    if n.saturating_mul(m) > MAX_CHEAP_ALIGN_CELLS {
        return positional_fallback(n, m, old_blocks, new_blocks, opts, plain_revised);
    }

    let prep = |blocks: &[Arc<Block>]| -> Vec<Option<(String, bool, Vec<String>, Vec<char>)>> {
        blocks
            .iter()
            .map(|b| {
                let Block::Para(p) = &**b else { return None };
                let key = opts.key(&p.plain_text());
                let has_cjk = key.chars().any(wordcraft_fonts::is_cjk);
                let mut chars = sample_chars(&key, MAX_SIM_CHARS);
                chars.sort_unstable();
                let mut words: Vec<String> = sample_words(&key, MAX_SIM_WORDS).into_iter().map(str::to_owned).collect();
                words.sort_unstable();
                Some((key, has_cjk, words, chars))
            })
            .collect()
    };

    let old_prep = prep(old_blocks);
    let new_prep = prep(new_blocks);
    let mut scores = vec![0u32; n.saturating_mul(m)];

    for (u, (ob, oa)) in old_blocks.iter().zip(&old_prep).enumerate() {
        let (Block::Para(pa), Some((key_a, cjk_a, w_a, ch_a))) = (&**ob, oa) else { continue };
        for (v, (nb, nb_p)) in new_blocks.iter().zip(&new_prep).enumerate() {
            let (Block::Para(pb), Some((key_b, cjk_b, w_b, ch_b))) = (&**nb, nb_p) else { continue };
            if section_incompatible(pa, pb, opts, plain_revised) {
                continue;
            }
            let score = if key_a == key_b {
                1000
            } else if opts.characters || *cjk_a || *cjk_b {
                cheap_token_score(ch_a, ch_b, SIMILARITY_THRESHOLD).min(999)
            } else {
                let ws = cheap_token_score(w_a, w_b, SIMILARITY_THRESHOLD);
                let s =
                    if ws == 0 && w_a.len() <= 1 && w_b.len() <= 1 { cheap_token_score(ch_a, ch_b, SINGLE_TOKEN_SIMILARITY_THRESHOLD) } else { ws };
                s.min(999)
            };
            if let Some(cell) = scores.get_mut(u.saturating_mul(m).saturating_add(v)) {
                *cell = score;
            }
        }
    }

    dp_align_from_scores(&scores, old_blocks, new_blocks, opts, plain_revised)
}

/// Computes pairwise similarity scores for all block pairs in an edit run.
///
/// Stores scores in a flat `Vec<u32>` of length `n * m`. Pairs scoring below
/// `SIMILARITY_THRESHOLD`, involving non-paragraph blocks, or differing in section
/// presence when formatting comparison is enabled on rich documents are stored as zero.
/// Paragraph keys and token samples are computed lazily on first use and cached for
/// reuse across candidate pairs so unscored paragraphs never allocate if the budget
/// is exhausted early.
///
/// Returns `None` if the total similarity computation exceeds the available `budget`,
/// signaling that alignment should fall back to [`cheap_bounded_align`].
/// Runs in worst-case `O(n * m)` time and space.
fn compute_align_scores(
    old_blocks: &[Arc<Block>],
    new_blocks: &[Arc<Block>],
    opts: &CompareOptions,
    plain_revised: bool,
    budget: &mut u64,
) -> Option<Vec<u32>> {
    let n = old_blocks.len();
    let m = new_blocks.len();
    let total_cells = n.saturating_mul(m);
    let mut scores = vec![0u32; total_cells];
    let new_keys: Vec<std::cell::OnceCell<String>> = std::iter::repeat_with(std::cell::OnceCell::new).take(m).collect();
    let mut new_cache: Vec<Option<PrecomputedBlock<'_>>> = vec![None; m];
    let mut dp_buf = Vec::new();

    for (u, old_block) in old_blocks.iter().enumerate() {
        let Block::Para(pa) = &**old_block else {
            continue;
        };
        let key_a_cell = std::cell::OnceCell::new();
        let mut a_cache: Option<PrecomputedBlock<'_>> = None;
        for (v, new_block) in new_blocks.iter().enumerate() {
            let Block::Para(pb) = &**new_block else {
                continue;
            };
            if section_incompatible(pa, pb, opts, plain_revised) {
                continue;
            }
            let a = a_cache.get_or_insert_with(|| {
                let key_a = key_a_cell.get_or_init(|| opts.key(&pa.plain_text())).as_str();
                precompute_block(old_block, Some(key_a))
            });
            let Some(new_slot) = new_cache.get_mut(v) else {
                continue;
            };
            let b = new_slot.get_or_insert_with(|| {
                let key = new_keys.get(v).map(|cell| cell.get_or_init(|| opts.key(&pb.plain_text())).as_str());
                precompute_block(new_block, key)
            });
            let score = para_similarity(a, b, opts, &mut dp_buf, budget)?;
            if let Some(cell) = scores.get_mut(u.saturating_mul(m).saturating_add(v)) {
                *cell = score;
            }
        }
    }
    Some(scores)
}

/// Backtracks an alignment DP table to produce the sequence of paired and unpartnered blocks.
///
/// The DP table `dp` has dimensions `(n + 1) * (m + 1)` and `scores` has dimensions `n * m`.
/// Tie-breaking order prefers `RunPair::Diff` (pairing paragraphs diagonally), then
/// `RunPair::Ins` (inserting from revised document), then `RunPair::Del` (deleting from
/// original document). Operates in `O(n + m)` time.
fn backtrack_align_dp(scores: &[u32], dp: &[u32], n: usize, m: usize) -> Vec<RunPair> {
    let stride = m.saturating_add(1);
    let mut pairs = Vec::with_capacity(n.max(m));
    let (mut u, mut v) = (n, m);
    while u > 0 || v > 0 {
        let cur_dp = dp.get(u.saturating_mul(stride).saturating_add(v)).copied().unwrap_or(0);
        let pair_score = if u > 0 && v > 0 { scores.get((u - 1).saturating_mul(m).saturating_add(v - 1)).copied().unwrap_or(0) } else { 0 };
        let diag_dp = if u > 0 && v > 0 { dp.get((u - 1).saturating_mul(stride).saturating_add(v - 1)).copied().unwrap_or(0) } else { 0 };
        let prev_v_dp = if v > 0 { dp.get(u.saturating_mul(stride).saturating_add(v - 1)).copied().unwrap_or(0) } else { 0 };

        if u > 0 && v > 0 && pair_score > 0 && cur_dp == diag_dp.saturating_add(pair_score) {
            pairs.push(RunPair::Diff(u - 1, v - 1));
            u -= 1;
            v -= 1;
        } else if v > 0 && (u == 0 || cur_dp == prev_v_dp) {
            pairs.push(RunPair::Ins(v - 1));
            v -= 1;
        } else if u > 0 {
            pairs.push(RunPair::Del(u - 1));
            u -= 1;
        } else {
            break;
        }
    }
    pairs.reverse();
    pairs
}

/// Computes a text similarity score between two precomputed paragraphs, on a 0..=1000 scale.
///
/// Returns `None` if the similarity LCS cell budget is exceeded. Returns 0 if similarity
/// falls below `SIMILARITY_THRESHOLD` or if the theoretical length-ratio upper bound cannot
/// reach `SIMILARITY_THRESHOLD`.
///
/// Uses order-aware longest-common-subsequence matching over word tokens for multi-word or
/// whitespace-separated text, and over whitespace-stripped characters for non-space scripts
/// (such as CJK) or when character-level comparison is requested.
///
/// When default word tokenization yields no comparable words (such as single-word headings
/// where word tokens share zero overlap), falls back to bounded character scoring so modified
/// single-token paragraphs can pair up across edit runs.
///
/// Similarity is scored using `(2000 * lcs) / total`, where `total = len_a + len_b`.
pub(super) fn para_similarity(
    a: &PrecomputedBlock<'_>,
    b: &PrecomputedBlock<'_>,
    opts: &CompareOptions,
    dp_buf: &mut Vec<u32>,
    budget: &mut u64,
) -> Option<u32> {
    let (
        PrecomputedBlock::Para { key: key_a, has_cjk: cjk_a, words: w_a, chars: ch_a },
        PrecomputedBlock::Para { key: key_b, has_cjk: cjk_b, words: w_b, chars: ch_b },
    ) = (a, b)
    else {
        return Some(0);
    };
    if key_a == key_b {
        return Some(1000);
    }
    let use_chars = opts.characters || *cjk_a || *cjk_b;
    let score = if use_chars {
        score_tokens(ch_a, ch_b, dp_buf, budget)?
    } else {
        let word_score = score_tokens(w_a, w_b, dp_buf, budget)?;
        if word_score == 0 && (w_a.len() <= 1 && w_b.len() <= 1) {
            let char_score = score_tokens(ch_a, ch_b, dp_buf, budget)?;
            if char_score >= SINGLE_TOKEN_SIMILARITY_THRESHOLD { char_score } else { 0 }
        } else {
            word_score
        }
    };
    // Paragraphs whose full keys differ cannot receive a perfect score even if their bounded samples match.
    Some(score.min(999))
}

/// Computes similarity on a slice of tokens (words or characters).
///
/// Applies a cheap length-ratio check first: maximum possible score is `2000 * min_len / total`.
/// If that upper bound is below `SIMILARITY_THRESHOLD`, returns 0 immediately without running LCS.
/// Otherwise runs `lcs_len`, charging core DP cells to `budget`.
fn score_tokens<T: PartialEq>(tokens_a: &[T], tokens_b: &[T], dp_buf: &mut Vec<u32>, budget: &mut u64) -> Option<u32> {
    let len_a = tokens_a.len();
    let len_b = tokens_b.len();
    if len_a == 0 && len_b == 0 {
        return Some(1000);
    }
    if len_a == 0 || len_b == 0 {
        return Some(0);
    }
    let total = len_a.saturating_add(len_b);
    let min_len = len_a.min(len_b);
    let max_possible = (2000u64 * min_len as u64) / total as u64;
    if max_possible < SIMILARITY_THRESHOLD as u64 {
        return Some(0);
    }
    let lcs = lcs_len_bounded(tokens_a, tokens_b, dp_buf, budget)?;
    let score = ((2000u64 * lcs as u64) / total as u64) as u32;
    Some(if score >= SIMILARITY_THRESHOLD { score } else { 0 })
}

/// Computes the length of the longest common subsequence between two token slices.
///
/// Strips common prefix and suffix tokens before building the DP table, charging each
/// inspected pair of tokens to `budget` and returning `None` if the budget is exhausted.
/// When interior tokens remain, charges the core DP cell count (`a_core.len() * b_core.len()`)
/// to `budget`, returning `None` if the budget is exceeded.
///
/// Uses `dp_buf` to compute LCS length in `O(short.len() * long.len())` time and
/// `O(short.len())` space without per-call allocations. Returns `Some(pre + suf)` when either
/// core sequence is empty.
pub(super) fn lcs_len_bounded<T: PartialEq>(a: &[T], b: &[T], dp_buf: &mut Vec<u32>, budget: &mut u64) -> Option<usize> {
    if a.is_empty() || b.is_empty() {
        return Some(0);
    }
    let mut pre = 0usize;
    while pre < a.len() && pre < b.len() {
        if *budget == 0 {
            return None;
        }
        *budget -= 1;
        if a.get(pre) == b.get(pre) {
            pre = pre.saturating_add(1);
        } else {
            break;
        }
    }
    let a_mid = a.get(pre..).unwrap_or_default();
    let b_mid = b.get(pre..).unwrap_or_default();
    let mut suf = 0usize;
    while suf < a_mid.len() && suf < b_mid.len() {
        if *budget == 0 {
            return None;
        }
        *budget -= 1;
        let idx_a = a_mid.len().saturating_sub(1).saturating_sub(suf);
        let idx_b = b_mid.len().saturating_sub(1).saturating_sub(suf);
        if a_mid.get(idx_a) == b_mid.get(idx_b) {
            suf = suf.saturating_add(1);
        } else {
            break;
        }
    }
    let a_core = a_mid.get(..a_mid.len().saturating_sub(suf)).unwrap_or_default();
    let b_core = b_mid.get(..b_mid.len().saturating_sub(suf)).unwrap_or_default();

    if a_core.is_empty() || b_core.is_empty() {
        return Some(pre.saturating_add(suf));
    }

    let cells = (a_core.len() as u64).saturating_mul(b_core.len() as u64);
    if cells > *budget {
        return None;
    }
    *budget -= cells;

    let (short, long) = if a_core.len() <= b_core.len() { (a_core, b_core) } else { (b_core, a_core) };
    dp_buf.clear();
    dp_buf.resize(short.len().saturating_add(1), 0);
    for item_l in long {
        let mut prev_diag = 0u32;
        for (j, item_s) in short.iter().enumerate() {
            let temp = dp_buf.get(j + 1).copied().unwrap_or(0);
            if item_l == item_s {
                if let Some(c) = dp_buf.get_mut(j + 1) {
                    *c = prev_diag.saturating_add(1);
                }
            } else {
                let left = dp_buf.get(j).copied().unwrap_or(0);
                if let Some(c) = dp_buf.get_mut(j + 1) {
                    *c = (*c).max(left);
                }
            }
            prev_diag = temp;
        }
    }
    Some(pre.saturating_add(suf).saturating_add(dp_buf.last().copied().unwrap_or(0) as usize))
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

/// Run formatting spans covering a [`Tok::Text`] token, borrowing `&'a CharProps` from the
/// source paragraph so tokens never clone full [`CharProps`] structs.
enum TokRuns<'a> {
    Single(&'a CharProps),
    Multi(Box<[(usize, &'a CharProps)]>),
}

impl<'a> TokRuns<'a> {
    fn first_props(&self) -> Option<&'a CharProps> {
        match self {
            Self::Single(p) => Some(p),
            Self::Multi(v) => v.first().map(|&(_, p)| p),
        }
    }
}

/// Calls `f` for each formatted sub-slice of `text` covered by `runs`.
fn emit_tok_runs(text: &str, runs: &TokRuns<'_>, mut f: impl FnMut(&str, &CharProps)) {
    match runs {
        TokRuns::Single(props) => f(text, props),
        TokRuns::Multi(v) => {
            let mut off = 0usize;
            for &(len, props) in v {
                let end = off.saturating_add(len).min(text.len());
                if let Some(slice) = text.get(off..end)
                    && !slice.is_empty()
                {
                    f(slice, props);
                }
                off = end;
            }
        }
    }
}

/// A token of a changed paragraph: a word (or character), or an inline object without text
/// of its own (a text box anchor, a picture, a bookmark…), which is compared and kept whole.
enum Tok<'a> {
    Text { text: Cow<'a, str>, runs: TokRuns<'a> },
    Obj(&'a InlineObject, &'a CharProps),
}

/// Accumulates characters into words and runs without splitting words at formatting boundaries,
/// borrowing slices and [`CharProps`] references directly from the source paragraph whenever possible.
struct WordBuilder<'a> {
    source: &'a str,
    tokens: Vec<Tok<'a>>,
    span: Option<(usize, usize)>,
    owned: String,
    runs: Vec<(usize, &'a CharProps)>,
    cur_run_len: usize,
    cur_run_props: Option<&'a CharProps>,
    characters: bool,
}

impl<'a> WordBuilder<'a> {
    /// Creates a new builder for word or character tokenization.
    fn new(source: &'a str, characters: bool) -> Self {
        Self { source, tokens: Vec::new(), span: None, owned: String::new(), runs: Vec::new(), cur_run_len: 0, cur_run_props: None, characters }
    }

    fn record_run_char(&mut self, byte_len: usize, props: &'a CharProps) {
        match self.cur_run_props {
            None => self.cur_run_props = Some(props),
            Some(prev) if std::ptr::eq(prev, props) || prev == props => {}
            Some(prev) => {
                self.runs.push((self.cur_run_len, prev));
                self.cur_run_len = 0;
                self.cur_run_props = Some(props);
            }
        }
        self.cur_run_len += byte_len;
    }

    /// Appends a character directly from `self.source` at byte offset `off`.
    fn push_source_char(&mut self, off: usize, c: char, props: &'a CharProps) {
        self.record_run_char(c.len_utf8(), props);
        let end = off + c.len_utf8();
        if self.owned.is_empty() {
            match &mut self.span {
                None => self.span = Some((off, end)),
                Some((_, span_end)) if *span_end == off => *span_end = end,
                Some((span_start, span_end)) => {
                    if let Some(s) = self.source.get(*span_start..*span_end) {
                        self.owned.push_str(s);
                    }
                    self.span = None;
                    self.owned.push(c);
                }
            }
        } else {
            self.owned.push(c);
        }
        if self.characters || c == ' ' {
            self.finish_word();
        }
    }

    /// Appends a character not borrowed directly from `self.source` (e.g. expanded object text).
    fn push_synthetic_char(&mut self, c: char, props: &'a CharProps) {
        self.record_run_char(c.len_utf8(), props);
        if self.owned.is_empty()
            && let Some((span_start, span_end)) = self.span.take()
            && let Some(s) = self.source.get(span_start..span_end)
        {
            self.owned.push_str(s);
        }
        self.owned.push(c);
        if self.characters || c == ' ' {
            self.finish_word();
        }
    }

    /// Flushes the active character run and completed word token into the token list.
    fn finish_word(&mut self) {
        let text = if !self.owned.is_empty() {
            self.span = None;
            Cow::Owned(std::mem::take(&mut self.owned))
        } else if let Some((start, end)) = self.span.take() {
            Cow::Borrowed(self.source.get(start..end).unwrap_or_default())
        } else {
            self.cur_run_len = 0;
            self.cur_run_props = None;
            self.runs.clear();
            return;
        };
        let runs = if let Some(props) = self.cur_run_props.take() {
            if self.runs.is_empty() {
                self.cur_run_len = 0;
                TokRuns::Single(props)
            } else {
                self.runs.push((std::mem::take(&mut self.cur_run_len), props));
                TokRuns::Multi(std::mem::take(&mut self.runs).into_boxed_slice())
            }
        } else {
            self.cur_run_len = 0;
            TokRuns::Multi(std::mem::take(&mut self.runs).into_boxed_slice())
        };
        self.tokens.push(Tok::Text { text, runs });
    }

    /// Flushes any pending word and appends an inline object token.
    fn push_obj(&mut self, o: &'a InlineObject, props: &'a CharProps) {
        self.finish_word();
        self.tokens.push(Tok::Obj(o, props));
    }
}

/// What a comparison sees of a token: the text as the options say, an object with the text of
/// the text boxes it shows instead of their story ids (each document numbers its own stories).
#[derive(PartialEq)]
enum Key<'a> {
    Text(Cow<'a, str>),
    Obj(Box<(InlineObject, Vec<String>)>),
}

/// Computes a comparison key for an inline object, taking text box content from `parts` into account.
fn obj_key<'a>(parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>, o: &InlineObject) -> Key<'a> {
    let texts = o.text_boxes().into_iter().map(|id| parts.get(&id).map(part_text).unwrap_or_default()).collect();
    let mut o = o.clone();
    for story in o.text_box_slots() {
        *story = None;
    }
    Key::Obj(Box::new((o, texts)))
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
/// between them. Objects with text (fields, equations…) count as their text.
fn tokens<'a>(p: &'a Paragraph, characters: bool) -> Vec<Tok<'a>> {
    let mut builder = WordBuilder::new(&p.text, characters);
    let mut objects = p.objects.iter();
    let mut runs = p.run_ranges();
    let mut run = runs.next();
    for (off, c) in p.text.char_indices() {
        while matches!(&run, Some((r, _)) if off >= r.end) {
            run = runs.next();
        }
        let props = match &run {
            Some((r, props)) if off >= r.start => *props,
            _ => &p.mark,
        };
        if c != OBJ {
            builder.push_source_char(off, c, props);
            continue;
        }
        match objects.next() {
            Some(o) if o.plain_text().is_empty() => {
                builder.push_obj(o, props);
            }
            Some(o) => {
                for c in o.plain_text().chars() {
                    builder.push_synthetic_char(c, props);
                }
            }
            None => {
                // A marker without its object (a broken paragraph): kept as a visible
                // placeholder, so the loss shows in the result instead of vanishing.
                log::warn!("compare: an object marker without its object");
                builder.push_synthetic_char(char::REPLACEMENT_CHARACTER, props);
            }
        }
    }
    builder.finish_word();
    builder.tokens
}

#[cfg(test)]
pub(super) fn token_borrowing_stats(p: &Paragraph, characters: bool) -> (usize, usize, usize, usize) {
    let toks = tokens(p, characters);
    let mut borrowed = 0usize;
    let mut single_run = 0usize;
    for tok in &toks {
        if let Tok::Text { text, runs } = tok {
            if matches!(text, Cow::Borrowed(_)) {
                borrowed += 1;
            }
            if matches!(runs, TokRuns::Single(_)) {
                single_run += 1;
            }
        }
    }
    (toks.len(), borrowed, single_run, std::mem::size_of::<Tok<'_>>())
}

/// Returns the normalized key string and a mapping from each character in the key
/// to its corresponding source byte offset in `s`.
fn key_with_offsets(s: &str, opts: &CompareOptions) -> (String, Vec<usize>) {
    let mut key = String::new();
    let mut offsets = Vec::new();

    if opts.white_space {
        if opts.case {
            for (b_idx, c) in s.char_indices() {
                key.push(c);
                offsets.push(b_idx);
            }
        } else {
            let s_lc = s.to_lowercase();
            let mut lc_chars = s_lc.chars();
            for (b_idx, c) in s.char_indices() {
                for _ in 0..c.to_lowercase().count() {
                    if let Some(lc) = lc_chars.next() {
                        key.push(lc);
                        offsets.push(b_idx);
                    }
                }
            }
        }
    } else {
        let mut in_ws = true;
        let mut word_start_b = 0;
        let mut ws_start_b = 0;
        let mut words = Vec::new();

        for (b_idx, c) in s.char_indices() {
            if c.is_whitespace() {
                if !in_ws {
                    words.push((word_start_b, b_idx, ws_start_b));
                    in_ws = true;
                    ws_start_b = b_idx;
                }
            } else if in_ws {
                word_start_b = b_idx;
                in_ws = false;
            }
        }
        if !in_ws {
            words.push((word_start_b, s.len(), ws_start_b));
        }

        for (i, &(wb_start, wb_end, prev_ws)) in words.iter().enumerate() {
            if i > 0 {
                key.push(' ');
                offsets.push(prev_ws);
            }
            let word = s.get(wb_start..wb_end).unwrap_or_default();
            if opts.case {
                for (b_off, c) in word.char_indices() {
                    key.push(c);
                    offsets.push(wb_start.saturating_add(b_off));
                }
            } else {
                let w_lc = word.to_lowercase();
                let mut lc_chars = w_lc.chars();
                for (b_off, c) in word.char_indices() {
                    for _ in 0..c.to_lowercase().count() {
                        if let Some(lc) = lc_chars.next() {
                            key.push(lc);
                            offsets.push(wb_start.saturating_add(b_off));
                        }
                    }
                }
            }
        }
    }
    offsets.push(s.len());
    (key, offsets)
}

/// Maps byte offsets from `a` to `b` when their plain text matches under `opts.key`.
fn map_byte_offsets(a: &str, b: &str, opts: &CompareOptions) -> Vec<usize> {
    if a == b {
        return (0..=a.len()).collect();
    }
    let (key_a, offsets_a) = key_with_offsets(a, opts);
    let (key_b, offsets_b) = key_with_offsets(b, opts);

    if key_a != key_b || offsets_a.is_empty() || offsets_b.is_empty() {
        return (0..=a.len()).map(|off| if a.is_empty() { 0 } else { ((off as u64 * b.len() as u64) / a.len() as u64) as usize }).collect();
    }

    let mut map = Vec::with_capacity(a.len() + 1);
    for byte_a in 0..=a.len() {
        let k = offsets_a.partition_point(|&off| off < byte_a);
        let byte_b = offsets_b.get(k).copied().unwrap_or(b.len());
        map.push(byte_b.min(b.len()));
    }
    map
}

/// Advances a forward cursor over `runs` to the run containing `byte_idx`, returning its `CharProps`.
fn advance_run<'a>(runs: &[(usize, &'a CharProps)], idx: &mut usize, acc: &mut usize, byte_idx: usize, base: &'a CharProps) -> &'a CharProps {
    while let Some(&(len, _)) = runs.get(*idx) {
        let next = *acc + len;
        if byte_idx < next {
            break;
        }
        *acc = next;
        *idx += 1;
    }
    runs.get(*idx).or_else(|| runs.last()).map(|&(_, p)| p).unwrap_or(base)
}

/// Resolves character properties for a matched token or sub-run, preserving original revision
/// metadata and formatting when the revised input is plain text or formatting comparison is off.
fn same_token_props(doc: &mut Document, props_a: &CharProps, props_b: &CharProps, ctx: &DiffCtx<'_>) -> CharProps {
    if ctx.plain_revised || !ctx.opts.formatting {
        return props_a.clone();
    }
    let mut pr = props_b.clone();
    pr.ins = props_a.ins;
    pr.del = props_a.del;
    pr.fmt_change = merge_fmt_change(doc, ctx, props_a.formatting(), &props_b.formatting(), props_a.fmt_change.as_deref());
    pr
}

/// Emit a matched token into `p`, preserving original revision state from `a` while applying
/// revised formatting changes when formatting comparison is enabled on a document revised side.
fn put_same(doc: &mut Document, p: &mut Paragraph, ta: Option<&Tok<'_>>, tb: Option<&Tok<'_>>, ctx: &DiffCtx<'_>, base: &CharProps) {
    match (ta, tb) {
        (Some(Tok::Text { text: text_a, runs: runs_a }), Some(Tok::Text { text: text_b, runs: runs_b })) => {
            if let (TokRuns::Single(props_a), TokRuns::Single(props_b)) = (runs_a, runs_b) {
                let props = same_token_props(doc, props_a, props_b, ctx);
                let _ = p.insert_text(p.len(), text_b, &props);
            } else {
                let single_a;
                let slice_a: &[(usize, &CharProps)] = match runs_a {
                    TokRuns::Single(props) => {
                        single_a = [(text_a.len(), *props)];
                        &single_a
                    }
                    TokRuns::Multi(v) => v,
                };
                let single_b;
                let slice_b: &[(usize, &CharProps)] = match runs_b {
                    TokRuns::Single(props) => {
                        single_b = [(text_b.len(), *props)];
                        &single_b
                    }
                    TokRuns::Multi(v) => v,
                };
                let map_a_to_b = map_byte_offsets(text_a, text_b, ctx.opts);
                let map_b_to_a = map_byte_offsets(text_b, text_a, ctx.opts);
                let mut splits = Vec::with_capacity(slice_a.len() + slice_b.len() + 2);
                splits.push(0);
                splits.push(text_b.len());
                let mut off_b = 0;
                for &(len, _) in slice_b {
                    off_b += len;
                    if off_b < text_b.len() {
                        splits.push(off_b);
                    }
                }
                let mut off_a = 0;
                for &(len, _) in slice_a {
                    off_a += len;
                    if off_a < text_a.len() {
                        let b_split = map_a_to_b.get(off_a).copied().unwrap_or(text_b.len());
                        if b_split < text_b.len() {
                            splits.push(b_split);
                        }
                    }
                }
                splits.sort_unstable();
                splits.dedup();

                let (mut idx_a, mut acc_a) = (0, 0);
                let (mut idx_b, mut acc_b) = (0, 0);
                for w in splits.windows(2) {
                    let (b0, b1) = (w[0], w[1]);
                    if b0 >= b1 {
                        continue;
                    }
                    let slice = text_b.get(b0..b1).unwrap_or("");
                    if slice.is_empty() {
                        continue;
                    }
                    let a0 = map_b_to_a.get(b0).copied().unwrap_or(0);
                    let props_a = advance_run(slice_a, &mut idx_a, &mut acc_a, a0, base);
                    let props_b = advance_run(slice_b, &mut idx_b, &mut acc_b, b0, base);
                    let props = same_token_props(doc, props_a, props_b, ctx);
                    let _ = p.insert_text(p.len(), slice, &props);
                }
            }
        }
        (Some(Tok::Obj(_oa, props_a)), Some(Tok::Obj(ob, props_b))) => {
            let props = same_token_props(doc, props_a, props_b, ctx);
            let _ = p.insert_object(p.len(), (*ob).clone(), &props);
        }
        (_, Some(Tok::Text { text, runs })) => {
            let props_b = runs.first_props().unwrap_or(base);
            let _ = p.insert_text(p.len(), text, props_b);
        }
        (_, Some(Tok::Obj(o, props_b))) => {
            let _ = p.insert_object(p.len(), (*o).clone(), props_b);
        }
        _ => {}
    }
}

/// Emit a deleted token into `p`, marking all runs with delete revision `ctx.del` unless already deleted.
fn put_del(p: &mut Paragraph, t: Option<&Tok<'_>>, ctx: &DiffCtx<'_>) {
    match t {
        Some(Tok::Text { text, runs }) => {
            emit_tok_runs(text, runs, |slice, props_a| {
                let mut props = props_a.clone();
                // An existing deletion is another author's: keep their revision stamp instead of overwriting it.
                props.del.get_or_insert(ctx.del);
                let _ = p.insert_text(p.len(), slice, &props);
            });
        }
        Some(Tok::Obj(o, props_a)) => {
            let mut props = (*props_a).clone();
            props.del.get_or_insert(ctx.del);
            let _ = p.insert_object(p.len(), (*o).clone(), &props);
        }
        None => {}
    }
}

/// Emit an inserted token into `p`, marking all runs with insert revision `ctx.ins`.
fn put_ins(p: &mut Paragraph, t: Option<&Tok<'_>>, ctx: &DiffCtx<'_>) {
    match t {
        Some(Tok::Text { text, runs }) => {
            emit_tok_runs(text, runs, |slice, props_b| {
                let props = CharProps { ins: Some(ctx.ins), del: None, fmt_change: None, ..props_b.clone() };
                let _ = p.insert_text(p.len(), slice, &props);
            });
        }
        Some(Tok::Obj(o, props_b)) => {
            let props = CharProps { ins: Some(ctx.ins), del: None, fmt_change: None, ..(*props_b).clone() };
            let _ = p.insert_object(p.len(), (*o).clone(), &props);
        }
        None => {}
    }
}

/// Returns `true` when formatting-aware comparison sees differing section presence on `a` and `b`.
///
/// A formatting revision on [`wordcraft_doc::SectionProps`] cannot represent an absent section,
/// so these pairs cannot be diffed in place and are emitted as whole-block replacements instead:
/// accepting keeps the revised presence and rejecting restores the original one.
fn section_incompatible(a: &Paragraph, b: &Paragraph, opts: &CompareOptions, plain_revised: bool) -> bool {
    !plain_revised && opts.formatting && a.section.is_some() != b.section.is_some()
}

/// Strips non-formatting section attributes for formatting comparison.
fn strip_section(s: &wordcraft_doc::SectionProps) -> wordcraft_doc::SectionProps {
    wordcraft_doc::SectionProps { fmt_change: None, headers: Default::default(), footers: Default::default(), ..s.clone() }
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

/// Returns `true` if paragraph `p` contains any CJK character.
fn para_has_cjk(p: &Paragraph) -> bool {
    if p.objects.is_empty() { p.text.chars().any(wordcraft_fonts::is_cjk) } else { p.plain_text().chars().any(wordcraft_fonts::is_cjk) }
}

/// Builds the comparison key for a single token, borrowing its text when normalization is a no-op.
fn tok_key<'a>(t: &'a Tok<'_>, parts: &BTreeMap<u32, wordcraft_doc::Part>, opts: &CompareOptions) -> Key<'a> {
    match t {
        Tok::Text { text, .. } => Key::Text(opts.key_cow(text)),
        Tok::Obj(o, _) => obj_key(parts, o),
    }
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
    let track_fmt = ctx.opts.formatting && !ctx.plain_revised;
    let (ta, tb) = (tokens(a, chars), tokens(b, chars));
    let ka: Vec<_> = ta.iter().map(|t| tok_key(t, &doc.parts, ctx.opts)).collect();
    let kb: Vec<_> = tb.iter().map(|t| tok_key(t, &doc.parts, ctx.opts)).collect();
    let ops = lcs_ops(&ka, &kb, ctx.budget);
    // Only at character granularity: a matched whole word almost never happens by coincidence,
    // but a matched single character very often does (digits, punctuation), so only there does
    // a short interior match need folding back into its surrounding edit.
    let ops = if chars { collapse_noise_matches(&ops) } else { ops };
    let mut p = Paragraph::new();
    if track_fmt {
        p.props = b.props.formatting();
        p.props.fmt_change = merge_fmt_change(doc, ctx, a.props.formatting(), &b.props.formatting(), a.props.fmt_change.as_deref());
    } else {
        p.props = a.props.clone();
    }

    if track_fmt {
        p.mark = CharProps {
            ins: a.mark.ins,
            del: a.mark.del,
            fmt_change: merge_fmt_change(doc, ctx, a.mark.formatting(), &b.mark.formatting(), a.mark.fmt_change.as_deref()),
            ..b.mark.formatting()
        };
    } else {
        p.mark = a.mark.clone();
    }

    match (&a.section, &b.section) {
        (Some(sa), Some(sb)) => {
            if track_fmt {
                let mut sec = (**sb).clone();
                sec.fmt_change = merge_fmt_change(doc, ctx, strip_section(sa), &strip_section(sb), sa.fmt_change.as_deref());
                p.section = Some(Box::new(sec));
            } else {
                p.section = a.section.clone();
            }
        }
        // Callers emit a section-presence change as a whole-block replacement: a formatting
        // revision can restore a section's properties but cannot remove the section itself.
        // These arms are a fallback for the revised presence only.
        (None, Some(sb)) => {
            p.section = if track_fmt { Some(sb.clone()) } else { None };
        }
        (Some(sa), None) => {
            p.section = if track_fmt { None } else { Some(sa.clone()) };
        }
        (None, None) => {
            p.section = None;
        }
    }

    let base = if ctx.plain_revised {
        a.runs.first().map(|r| r.props.clone()).unwrap_or_else(|| a.mark.clone())
    } else {
        b.runs.first().map(|r| r.props.clone()).or_else(|| a.runs.first().map(|r| r.props.clone())).unwrap_or_else(|| b.mark.clone())
    };
    let (mut i, mut j) = (0, 0);
    for op in ops {
        match op {
            Op::Same => {
                put_same(doc, &mut p, ta.get(i), tb.get(j), ctx, &base);
                i += 1;
                j += 1;
            }
            Op::Del => {
                put_del(&mut p, ta.get(i), ctx);
                i += 1;
            }
            Op::Ins => {
                put_ins(&mut p, tb.get(j), ctx);
                j += 1;
            }
        }
    }
    p.normalize();
    p
}
