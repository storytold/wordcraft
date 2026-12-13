use std::collections::BTreeMap;

use super::{
    Arc, Block, CharProps, CmdError, CmdResult, Document, InlineObject, Paragraph, RevisionKind, Selection, Session, StoryRef, Value, json, p,
    para_block,
};
use wordcraft_doc::{
    PARA_WALK_DEPTH, Row, Table,
    para::OBJ,
    props::{CellProps, RowProps, TableFloat, TableProps},
    section::SectionProps,
    table::MAX_ROWS,
};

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
/// table with media changes has an incompatible layout or depth exceeding
/// [`wordcraft_doc::table::MAX_TABLE_DEPTH`], or any changed or unpaired table sits at or beyond
/// [`PARA_WALK_DEPTH`], in-place or tracked table replacement is deferred and `"tables"` is
/// listed in `"notHonoured"`.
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
        let existing_parts: std::collections::HashSet<_> = s.doc.parts.keys().copied().collect();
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
        let adopted: Vec<Arc<Block>> = s.doc.adopt_fragment(&frag).into_iter().map(Arc::new).collect();
        for (id, part) in &mut s.doc.parts {
            if !existing_parts.contains(id) && part.kind == wordcraft_doc::PartKind::TextBox {
                part.blocks = part.blocks.iter().map(clean_revised_block).collect();
            }
        }
        adopted
    } else {
        for b in &mut revised.body {
            remap_block_media(Arc::make_mut(b), &mut |k| adopt_media_key(&mut s.doc, &mut raw_media, &mut media_map, k));
        }
        std::mem::take(&mut revised.body)
    };
    let orig_revs = s.doc.revisions.len() as u32;
    // Its paragraphs name the revised document's lists: they name the result's (the original's
    // where the definitions match), so a copied paragraph keeps its list and its number (#6900).
    s.doc.adopt_lists(&revised.numbering, &mut new);
    s.doc.revisions.push(crate::cmd::made_revision(RevisionKind::Insert, author.clone(), date.clone()));
    let ins = (s.doc.revisions.len() - 1) as u32;
    s.doc.revisions.push(crate::cmd::made_revision(RevisionKind::Delete, author.clone(), date.clone()));
    let del = (s.doc.revisions.len() - 1) as u32;
    let mut char_fallbacks = 0usize;
    let mut changes = 0usize;
    let mut table_fallbacks = 0usize;
    let out = {
        let mut ctx = CompareCtx {
            doc: &mut s.doc,
            ins,
            del,
            orig_revs,
            opts: &opts,
            budget: &mut budget,
            char_fallbacks: &mut char_fallbacks,
            table_fallbacks: &mut table_fallbacks,
            plain_revised,
            changes: &mut changes,
            author: &author,
            date: &date,
        };
        let out = diff_blocks(&mut ctx, &old, &new, 0);
        if compare_notes {
            diff_notes(&mut ctx, &revised, &mut raw_media, &mut media_map, &notes);
        }
        out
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
            "compare: {table_fallbacks} table(s) could not be compared cell by cell or tracked due to incompatible media-diff layout or nesting depth"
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

/// Shared state and counters threaded through block, table and row comparison.
struct CompareCtx<'a> {
    doc: &'a mut Document,
    ins: u32,
    del: u32,
    orig_revs: u32,
    opts: &'a CompareOptions,
    budget: &'a mut u64,
    char_fallbacks: &'a mut usize,
    table_fallbacks: &'a mut usize,
    plain_revised: bool,
    changes: &'a mut usize,
    author: &'a str,
    date: &'a str,
}

impl CompareCtx<'_> {
    /// Diff two matched paragraphs using the shared options, budget and fallback counter.
    fn word_diff_para(&mut self, pa: &Paragraph, pb: &Paragraph) -> Paragraph {
        let mut dctx = DiffCtx {
            ins: self.ins,
            del: self.del,
            opts: self.opts,
            author: self.author,
            date: self.date,
            budget: self.budget,
            char_fallbacks: self.char_fallbacks,
            plain_revised: self.plain_revised,
        };
        word_diff(self.doc, pa, pb, &mut dctx)
    }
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
    ctx: &mut CompareCtx<'_>,
    revised: &Document,
    raw_media: &mut BTreeMap<String, Arc<Vec<u8>>>,
    media_map: &mut BTreeMap<String, String>,
    notes: &NotePlan,
) {
    for &(orig_id, rev_id) in &notes.paired {
        let orig_blocks = ctx.doc.parts.get(&orig_id).map(|p| p.blocks.clone()).unwrap_or_default();
        let rev_blocks_raw = revised.parts.get(&rev_id).map(|p| p.blocks.clone()).unwrap_or_default();
        let rev_blocks = adopt_revised_blocks(ctx.doc, revised, raw_media, media_map, &rev_blocks_raw);
        let note_out = diff_blocks(ctx, &orig_blocks, &rev_blocks, 0);
        if let Some(part) = ctx.doc.parts.get_mut(&orig_id) {
            part.blocks = note_out;
        }
    }
    for &new_id in &notes.inserted {
        if let Some(part) = ctx.doc.parts.get_mut(&new_id) {
            part.blocks = part.blocks.iter().map(|b| Arc::new(mark_block(b, &|c| c.ins = Some(ctx.ins), &|_| {}))).collect();
        }
    }
    for &orig_id in &notes.deleted {
        if let Some(part) = ctx.doc.parts.get_mut(&orig_id) {
            part.blocks = part
                .blocks
                .iter()
                .map(|b| {
                    Arc::new(mark_block(
                        b,
                        &|c| {
                            c.del.get_or_insert(ctx.del);
                        },
                        &|_| {},
                    ))
                })
                .collect();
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

/// Diff two block sequences (the document body or a table cell's blocks), pairing matching
/// paragraphs and tables recursively and marking unpaired blocks as inserted or deleted.
fn diff_blocks(ctx: &mut CompareCtx<'_>, old: &[Arc<Block>], new: &[Arc<Block>], depth: usize) -> Vec<Arc<Block>> {
    let key = |b: &Arc<Block>| match &**b {
        Block::Para(p) => (false, ctx.opts.key(&p.plain_text())),
        // Tables match by their text.
        Block::Table(_) => (true, ctx.opts.key(&block_text(b, depth))),
    };
    let ops = lcs_ops(&old.iter().map(key).collect::<Vec<_>>(), &new.iter().map(key).collect::<Vec<_>>(), ctx.budget);
    let mut out: Vec<Arc<Block>> = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    let mut k = 0;
    while k < ops.len() {
        match ops.get(k) {
            Some(Op::Same) => {
                let (a, b) = (old.get(i), new.get(j));
                // The revised block, with its source revision indices stripped and formatting
                // changes tracked against `ctx.doc.revisions`.
                if let (Some(Block::Para(pa)), Some(Block::Para(pb))) = (a.map(|x| &**x), b.map(|x| &**x)) {
                    if !same_objects(&ctx.doc.parts, ctx.opts, pa, pb) {
                        // Same text, but objects (text boxes, pictures…) differ: diffed, so the
                        // original's objects aren't lost.
                        out.push(para_block(ctx.word_diff_para(pa, pb)));
                        *ctx.changes += 1;
                        i += 1;
                        j += 1;
                        k += 1;
                        continue;
                    }
                    let (mut p, has_rev_del) = carry_revised_deletions(pb, ctx.del);
                    if has_rev_del {
                        *ctx.changes += 1;
                    }
                    if pa.text == pb.text {
                        restore_orig_para_fmt_changes(pa, &mut p, ctx.orig_revs);
                        if ctx.opts.formatting {
                            let pa_clean = if para_has_foreign_revs(pa, ctx.orig_revs) {
                                std::borrow::Cow::Owned(strip_para_revs(pa, ctx.orig_revs))
                            } else {
                                std::borrow::Cow::Borrowed(pa)
                            };
                            let before = ctx.doc.revisions.len();
                            let before_p = p.clone();
                            crate::cmd::fmt_revisions::compare_formatting(&pa_clean, &mut p, &mut ctx.doc.revisions, ctx.author, ctx.date);
                            if ctx.doc.revisions.len() > before || p != before_p {
                                *ctx.changes += 1;
                            }
                        }
                        restore_orig_para_marks(pa, &mut p, ctx.orig_revs);
                    } else {
                        restore_orig_para_marks_aligned(pa, &mut p, ctx.orig_revs, ctx.opts);
                    }
                    out.push(para_block(p));
                } else if let (Some(ab), Some(bb)) = (a, b)
                    && let (Block::Table(ta), Block::Table(tb)) = (&**ab, &**bb)
                {
                    diff_tables(ctx, &mut out, ab, ta, bb, tb, depth);
                } else if let Some(x) = b {
                    out.push(clean_revised_block(x));
                } else if let Some(x) = a {
                    out.push(x.clone());
                }
                i += 1;
                j += 1;
                k += 1;
            }
            Some(_) => {
                // A run of deletions and insertions: changed paragraphs or tables pair up and are
                // diffed in place; the rest are deleted or inserted whole.
                let run = ops.get(k..).unwrap_or_default().iter().take_while(|o| **o != Op::Same).count();
                let dels = ops.get(k..k + run).unwrap_or_default().iter().filter(|o| **o == Op::Del).count();
                let inss = run.saturating_sub(dels);
                for x in 0..dels.max(inss) {
                    let (a, b) = (if x < dels { old.get(i + x) } else { None }, if x < inss { new.get(j + x) } else { None });
                    match (a.map(|x| &**x), b.map(|x| &**x)) {
                        (Some(Block::Para(pa)), Some(Block::Para(pb))) => {
                            out.push(para_block(ctx.word_diff_para(pa, pb)));
                            *ctx.changes += 1;
                        }
                        (Some(Block::Table(ta)), Some(Block::Table(tb))) => {
                            if let (Some(ab), Some(bb)) = (a, b) {
                                diff_tables(ctx, &mut out, ab, ta, bb, tb, depth);
                            }
                        }
                        _ => {
                            let mut emitted = false;
                            if let Some(x) = a {
                                if depth >= PARA_WALK_DEPTH && x.as_table().is_some() {
                                    *ctx.table_fallbacks = ctx.table_fallbacks.saturating_add(1);
                                } else {
                                    out.push(Arc::new(mark_block(
                                        x,
                                        &|c| {
                                            // An existing deletion is another author's: keep their revision
                                            // stamp instead of re-attributing the paragraph to this compare.
                                            c.del.get_or_insert(ctx.del);
                                        },
                                        &|_| {},
                                    )));
                                    emitted = true;
                                }
                            }
                            if let Some(x) = b {
                                if depth >= PARA_WALK_DEPTH && x.as_table().is_some() {
                                    out.push(clean_revised_block(x));
                                    *ctx.table_fallbacks = ctx.table_fallbacks.saturating_add(1);
                                } else {
                                    out.push(Arc::new(mark_inserted_block(x, ctx.ins)));
                                    emitted = true;
                                }
                            }
                            if emitted {
                                *ctx.changes += 1;
                            }
                        }
                    }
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

/// Restore paragraph-level formatting revisions (`mark`, `props`, `section`) from `pa` onto `p`
/// when `< orig_revs` and the corresponding formatting still matches.
fn restore_orig_para_header_fmt(pa: &Paragraph, p: &mut Paragraph, orig_revs: u32) {
    let strip_sec = |s: &SectionProps| SectionProps { fmt_change: None, headers: Default::default(), footers: Default::default(), ..s.clone() };
    if pa.mark.formatting() == p.mark.formatting()
        && let Some(fmt) = pa.mark.fmt_change.as_ref().filter(|c| c.rev < orig_revs)
    {
        p.mark.fmt_change = Some(fmt.clone());
    }
    if pa.props.formatting() == p.props.formatting()
        && let Some(fmt) = pa.props.fmt_change.as_ref().filter(|c| c.rev < orig_revs)
    {
        p.props.fmt_change = Some(fmt.clone());
    }
    if let (Some(sec_a), Some(sec_p)) = (pa.section.as_deref(), p.section.as_deref_mut())
        && strip_sec(sec_a) == strip_sec(sec_p)
        && let Some(fmt) = sec_a.fmt_change.as_ref().filter(|c| c.rev < orig_revs)
    {
        sec_p.fmt_change = Some(fmt.clone());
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

/// Restore paragraph-level insertion, deletion and numbering-change marks (`< orig_revs`) from
/// `pa` onto `p`.
fn restore_orig_para_header_marks(pa: &Paragraph, p: &mut Paragraph, orig_revs: u32) {
    if let Some(ins) = pa.mark.ins.filter(|&r| r < orig_revs) {
        p.mark.ins = Some(ins);
    }
    if let Some(del) = pa.mark.del.filter(|&r| r < orig_revs) {
        p.mark.del = Some(del);
    }
    if pa.props.numbering == p.props.numbering
        && let Some(num) = pa.props.num_change.as_ref().filter(|c| c.rev < orig_revs)
    {
        p.props.num_change = Some(num.clone());
    }
}

/// Restore valid original formatting revisions (< `orig_revs`) from `pa` onto `p` wherever `p`
/// still carries the same formatting properties as `pa`. Called before `compare_formatting` so
/// unchanged properties keep their original `fmt_change` without counting as new changes, while
/// changed properties are never falsely attributed to an older formatting revision.
fn restore_orig_para_fmt_changes(pa: &Paragraph, p: &mut Paragraph, orig_revs: u32) {
    if orig_revs == 0 {
        return;
    }
    restore_orig_para_header_fmt(pa, p, orig_revs);
    let mut new_runs = Vec::with_capacity(p.runs.len() + pa.runs.len());
    let (mut ia, mut ip) = (0, 0);
    let mut rem_a = pa.runs.first().map_or(0, |r| r.len);
    let mut rem_p = p.runs.first().map_or(0, |r| r.len);
    while let (Some(ra), Some(rp)) = (pa.runs.get(ia), p.runs.get(ip)) {
        let step = rem_a.min(rem_p);
        if step > 0 {
            let mut props = rp.props.clone();
            if props.fmt_change.is_none()
                && ra.props.formatting() == rp.props.formatting()
                && let Some(fmt) = ra.props.fmt_change.as_ref().filter(|c| c.rev < orig_revs)
            {
                props.fmt_change = Some(fmt.clone());
            }
            new_runs.push(wordcraft_doc::para::Run { len: step, props });
            rem_a -= step;
            rem_p -= step;
        }
        if rem_a == 0 {
            ia += 1;
            rem_a = pa.runs.get(ia).map_or(0, |r| r.len);
        }
        if rem_p == 0 {
            ip += 1;
            rem_p = p.runs.get(ip).map_or(0, |r| r.len);
        }
    }
    while let Some(rp) = p.runs.get(ip) {
        if rem_p > 0 {
            new_runs.push(wordcraft_doc::para::Run { len: rem_p, props: rp.props.clone() });
        }
        ip += 1;
        rem_p = p.runs.get(ip).map_or(0, |r| r.len);
    }
    p.runs = new_runs;
    p.normalize();
    p.touch();
}

/// Restore valid original insertion, deletion and numbering-change marks (< `orig_revs`) from `pa`
/// onto `p` for paragraphs with matching text. Called after `compare_formatting` so an existing
/// insertion by `ctx.author` does not suppress tracking a revised formatting change.
fn restore_orig_para_marks(pa: &Paragraph, p: &mut Paragraph, orig_revs: u32) {
    if orig_revs == 0 {
        return;
    }
    restore_orig_para_header_marks(pa, p, orig_revs);
    let mut new_runs = Vec::with_capacity(p.runs.len() + pa.runs.len());
    let (mut ia, mut ip) = (0, 0);
    let mut rem_a = pa.runs.first().map_or(0, |r| r.len);
    let mut rem_p = p.runs.first().map_or(0, |r| r.len);
    while let (Some(ra), Some(rp)) = (pa.runs.get(ia), p.runs.get(ip)) {
        let step = rem_a.min(rem_p);
        if step > 0 {
            let mut props = rp.props.clone();
            if let Some(ins) = ra.props.ins.filter(|&r| r < orig_revs) {
                props.ins = Some(ins);
            }
            if let Some(del) = ra.props.del.filter(|&r| r < orig_revs) {
                props.del = Some(del);
            }
            new_runs.push(wordcraft_doc::para::Run { len: step, props });
            rem_a -= step;
            rem_p -= step;
        }
        if rem_a == 0 {
            ia += 1;
            rem_a = pa.runs.get(ia).map_or(0, |r| r.len);
        }
        if rem_p == 0 {
            ip += 1;
            rem_p = p.runs.get(ip).map_or(0, |r| r.len);
        }
    }
    while let Some(rp) = p.runs.get(ip) {
        if rem_p > 0 {
            new_runs.push(wordcraft_doc::para::Run { len: rem_p, props: rp.props.clone() });
        }
        ip += 1;
        rem_p = p.runs.get(ip).map_or(0, |r| r.len);
    }
    p.runs = new_runs;
    p.normalize();
    p.touch();
}

/// One character of `Paragraph::plain_text()` attributed back to its source byte range in `p.text`.
struct PlainChar {
    ch: char,
    src: std::ops::Range<usize>,
}

/// One normalized unit of a paragraph's `plain_text()` under [`CompareOptions`]: an index slice
/// into the flat `srcs` array and its end byte offset in the normalized key string.
struct NormUnit {
    srcs: std::ops::Range<usize>,
    norm_end: usize,
}

struct DecomposedPara {
    lead_ws: std::ops::Range<usize>,
    tail_ws: std::ops::Range<usize>,
    norm: String,
    units: Vec<NormUnit>,
    srcs: Vec<std::ops::Range<usize>>,
    empty_objs: Vec<std::ops::Range<usize>>,
}

/// Expand `p` the same way `Paragraph::plain_text()` does, attributing every plain character to
/// its source byte range in `p.text` and collecting empty-text `OBJ` markers separately.
fn plain_chars_with_ranges(p: &Paragraph) -> (Vec<PlainChar>, Vec<std::ops::Range<usize>>) {
    let mut chars = Vec::with_capacity(p.text.len());
    let mut empty_objs = Vec::new();
    let mut objects = p.objects.iter();
    for (i, c) in p.text.char_indices() {
        let end = i + c.len_utf8();
        if c != OBJ {
            chars.push(PlainChar { ch: c, src: i..end });
        } else if let Some(o) = objects.next() {
            let pt = o.plain_text();
            if pt.is_empty() {
                empty_objs.push(i..end);
            } else {
                for oc in pt.chars() {
                    chars.push(PlainChar { ch: oc, src: i..end });
                }
            }
        } else {
            empty_objs.push(i..end);
        }
    }
    (chars, empty_objs)
}

/// Push `r` into `srcs` unless it duplicates the immediately preceding source range.
fn push_dedup_range(srcs: &mut Vec<std::ops::Range<usize>>, r: std::ops::Range<usize>) {
    if srcs.last() != Some(&r) {
        srcs.push(r);
    }
}

/// Decompose `p` following the exact semantics of [`CompareOptions::key`] on `p.plain_text()`,
/// using whole-word/whole-string `str::to_lowercase()` (so contextual mappings like Greek final
/// sigma match `CompareOptions::key` identically) and keeping empty-text `OBJ` markers out of
/// whitespace splitting so marks survive collapsed spaces next to images or bookmarks.
fn decompose_ignored(p: &Paragraph, opts: &CompareOptions) -> DecomposedPara {
    let (chars, empty_objs) = plain_chars_with_ranges(p);
    let mut srcs = Vec::with_capacity(chars.len());
    let (lead_end, tail_start) = if opts.white_space {
        (0, chars.len())
    } else {
        let lead = chars.iter().position(|pc| !pc.ch.is_whitespace()).unwrap_or(chars.len());
        if lead == chars.len() {
            for pc in &chars {
                push_dedup_range(&mut srcs, pc.src.clone());
            }
            let len = srcs.len();
            return DecomposedPara { lead_ws: 0..len, tail_ws: len..len, norm: String::new(), units: Vec::new(), srcs, empty_objs };
        }
        let tail = chars.iter().rposition(|pc| !pc.ch.is_whitespace()).map_or(lead, |i| i + 1);
        (lead, tail)
    };
    let lead_start = srcs.len();
    for pc in chars.get(..lead_end).unwrap_or_default() {
        push_dedup_range(&mut srcs, pc.src.clone());
    }
    let lead_ws = lead_start..srcs.len();

    let mut norm = String::with_capacity(tail_start.saturating_sub(lead_end));
    let mut units = Vec::with_capacity(tail_start.saturating_sub(lead_end));
    let mut idx = lead_end;
    while idx < tail_start {
        if !opts.white_space && chars[idx].ch.is_whitespace() {
            let s0 = srcs.len();
            while idx < tail_start && chars[idx].ch.is_whitespace() {
                push_dedup_range(&mut srcs, chars[idx].src.clone());
                idx += 1;
            }
            norm.push(' ');
            units.push(NormUnit { srcs: s0..srcs.len(), norm_end: norm.len() });
        } else {
            let start = idx;
            while idx < tail_start && (opts.white_space || !chars[idx].ch.is_whitespace()) {
                idx += 1;
            }
            let chunk = &chars[start..idx];
            if opts.case {
                for pc in chunk {
                    let s0 = srcs.len();
                    srcs.push(pc.src.clone());
                    norm.push(pc.ch);
                    units.push(NormUnit { srcs: s0..srcs.len(), norm_end: norm.len() });
                }
            } else {
                let raw: String = chunk.iter().map(|pc| pc.ch).collect();
                let lower = raw.to_lowercase();
                let mut lc_iter = lower.chars();
                for (pos, pc) in chunk.iter().enumerate() {
                    let s0 = srcs.len();
                    srcs.push(pc.src.clone());
                    if pos + 1 == chunk.len() {
                        for lc in lc_iter.by_ref() {
                            norm.push(lc);
                        }
                    } else {
                        for _ in 0..pc.ch.to_lowercase().count() {
                            if let Some(lc) = lc_iter.next() {
                                norm.push(lc);
                            }
                        }
                    }
                    units.push(NormUnit { srcs: s0..srcs.len(), norm_end: norm.len() });
                }
            }
        }
    }

    let tail_src_start = srcs.len();
    for pc in chars.get(tail_start..).unwrap_or_default() {
        push_dedup_range(&mut srcs, pc.src.clone());
    }
    let tail_ws = tail_src_start..srcs.len();

    DecomposedPara { lead_ws, tail_ws, norm, units, srcs, empty_objs }
}

/// One aligned span on the revised paragraph: its UTF-8 byte range in `p.text` and the
/// corresponding Original byte range(s) in `pa.text` whose unanimous marks apply to it.
struct AlignedSpan {
    b_range: std::ops::Range<usize>,
    a_ranges: Arc<[std::ops::Range<usize>]>,
    /// Shared group ID when multiple revised spans share one `a_ranges` slice (O(N+M) caching).
    group_id: Option<u32>,
}

/// Align `pa` and `pb` when [`CompareOptions::key`] paired them despite ignored case or whitespace
/// differences, returning strictly increasing, non-overlapping UTF-8 spans in `pb.text`.
/// Returns `None` if the normalized streams or empty-text object counts diverge.
fn align_ignored_spans(pa: &Paragraph, pb: &Paragraph, opts: &CompareOptions) -> Option<Vec<AlignedSpan>> {
    let a = decompose_ignored(pa, opts);
    let b = decompose_ignored(pb, opts);
    if a.norm != b.norm || a.empty_objs.len() != b.empty_objs.len() {
        return None;
    }
    let mut raw: Vec<AlignedSpan> = Vec::with_capacity(b.srcs.len() + b.empty_objs.len());
    let mut next_group_id = 0u32;
    let mut push_group = |a_slice: &[std::ops::Range<usize>], b_slice: &[std::ops::Range<usize>]| {
        if a_slice.is_empty() || b_slice.is_empty() {
            return;
        }
        if a_slice.len() == b_slice.len() {
            for (a_range, b_range) in a_slice.iter().zip(b_slice) {
                raw.push(AlignedSpan { b_range: b_range.clone(), a_ranges: Arc::from([a_range.clone()]), group_id: None });
            }
            return;
        }
        let gid = next_group_id;
        next_group_id = next_group_id.wrapping_add(1);
        let shared: Arc<[std::ops::Range<usize>]> = Arc::from(a_slice);
        for b_range in b_slice {
            raw.push(AlignedSpan { b_range: b_range.clone(), a_ranges: Arc::clone(&shared), group_id: Some(gid) });
        }
    };
    push_group(&a.srcs[a.lead_ws.clone()], &b.srcs[b.lead_ws.clone()]);
    let (mut ia, mut ib) = (0usize, 0usize);
    while ia < a.units.len() && ib < b.units.len() {
        let a_s0 = a.units[ia].srcs.start;
        let b_s0 = b.units[ib].srcs.start;
        let mut a_s1 = a.units[ia].srcs.end;
        let mut b_s1 = b.units[ib].srcs.end;
        let mut a_pos = a.units[ia].norm_end;
        let mut b_pos = b.units[ib].norm_end;
        ia += 1;
        ib += 1;
        while a_pos != b_pos {
            if a_pos < b_pos {
                let u = a.units.get(ia)?;
                a_s1 = u.srcs.end;
                a_pos = u.norm_end;
                ia += 1;
            } else {
                let u = b.units.get(ib)?;
                b_s1 = u.srcs.end;
                b_pos = u.norm_end;
                ib += 1;
            }
        }
        push_group(&a.srcs[a_s0..a_s1], &b.srcs[b_s0..b_s1]);
    }
    if ia != a.units.len() || ib != b.units.len() {
        return None;
    }
    push_group(&a.srcs[a.tail_ws.clone()], &b.srcs[b.tail_ws.clone()]);
    for (ao, bo) in a.empty_objs.into_iter().zip(b.empty_objs) {
        raw.push(AlignedSpan { b_range: bo, a_ranges: Arc::from([ao]), group_id: None });
    }
    raw.sort_by_key(|s| (s.b_range.start, s.b_range.end));
    let mut out: Vec<AlignedSpan> = Vec::with_capacity(raw.len());
    for span in raw {
        if let Some(last) = out.last_mut() {
            if last.b_range == span.b_range {
                let mut merged = last.a_ranges.to_vec();
                for r in span.a_ranges.iter() {
                    push_dedup_range(&mut merged, r.clone());
                }
                last.a_ranges = Arc::from(merged);
                last.group_id = None;
                continue;
            }
            if last.b_range.end > span.b_range.start {
                return None;
            }
        }
        out.push(span);
    }
    Some(out)
}

/// Restore valid original revisions (`< orig_revs`) from `pa` onto `p` when `pa` and `p` matched
/// under ignored case or whitespace differences (`pa.text != p.text`). Never grafts revised
/// revision IDs and never copies raw Original byte offsets onto different text.
fn restore_orig_para_marks_aligned(pa: &Paragraph, p: &mut Paragraph, orig_revs: u32, opts: &CompareOptions) {
    if orig_revs == 0 {
        return;
    }
    restore_orig_para_header_fmt(pa, p, orig_revs);
    restore_orig_para_header_marks(pa, p, orig_revs);
    let has_orig_run_rev = pa.runs.iter().any(|r| {
        r.props.ins.is_some_and(|idx| idx < orig_revs)
            || r.props.del.is_some_and(|idx| idx < orig_revs)
            || r.props.fmt_change.as_ref().is_some_and(|c| c.rev < orig_revs)
    });
    if !has_orig_run_rev || p.text.is_empty() {
        p.touch();
        return;
    }
    let Some(spans) = align_ignored_spans(pa, p, opts) else {
        p.touch();
        return;
    };
    let runs_a: Vec<(std::ops::Range<usize>, &CharProps)> = pa.run_ranges().filter(|(r, _)| r.start < r.end).collect();
    let runs_p: Vec<(std::ops::Range<usize>, &CharProps)> = p.run_ranges().filter(|(r, _)| r.start < r.end).collect();
    let mut new_runs: Vec<wordcraft_doc::para::Run> = Vec::with_capacity(runs_p.len() + runs_a.len());
    let mut ip = 0usize;
    let mut b_pos = 0usize;

    let push_slice = |out: &mut Vec<wordcraft_doc::para::Run>,
                      ip: &mut usize,
                      from: usize,
                      to: usize,
                      ins: Option<u32>,
                      del: Option<u32>,
                      fmt: Option<(&wordcraft_doc::props::PropChange<CharProps>, &CharProps)>| {
        if from >= to {
            return;
        }
        while *ip < runs_p.len() && runs_p[*ip].0.end <= from {
            *ip += 1;
        }
        let mut cur = from;
        let mut k = *ip;
        while cur < to
            && let Some((rp, cp)) = runs_p.get(k)
        {
            let seg_end = rp.end.min(to);
            if seg_end > cur {
                let mut props = (*cp).clone();
                if ins.is_some() {
                    props.ins = ins;
                }
                if del.is_some() {
                    props.del = del;
                }
                if let Some((fc, orig_fmt)) = fmt
                    && props.fmt_change.is_none()
                    && props.formatting() == *orig_fmt
                {
                    props.fmt_change = Some(Box::new(fc.clone()));
                }
                out.push(wordcraft_doc::para::Run { len: seg_end - cur, props });
                cur = seg_end;
            }
            if rp.end <= cur {
                k += 1;
            }
        }
        *ip = k;
    };

    type UnanimousMarks<'a> = (Option<u32>, Option<u32>, Option<(&'a wordcraft_doc::props::PropChange<CharProps>, CharProps)>);
    let mut group_cache: std::collections::HashMap<u32, UnanimousMarks<'_>> = std::collections::HashMap::new();

    for span in spans {
        if b_pos < span.b_range.start {
            push_slice(&mut new_runs, &mut ip, b_pos, span.b_range.start, None, None, None);
        }
        let (ins, del, fmt) = if let Some(gid) = span.group_id
            && let Some(cached) = group_cache.get(&gid)
        {
            (cached.0, cached.1, cached.2.as_ref().map(|(fc, f)| (*fc, f.clone())))
        } else {
            let mut first = true;
            let mut ins: Option<u32> = None;
            let mut del: Option<u32> = None;
            let mut fmt: Option<(&wordcraft_doc::props::PropChange<CharProps>, CharProps)> = None;
            for a_range in span.a_ranges.iter() {
                let mut ka = runs_a.partition_point(|(r, _)| r.end <= a_range.start);
                while let Some((ra, ca)) = runs_a.get(ka) {
                    if ra.start >= a_range.end {
                        break;
                    }
                    if ra.end > a_range.start {
                        let r_ins = ca.ins.filter(|&r| r < orig_revs);
                        let r_del = ca.del.filter(|&r| r < orig_revs);
                        let r_fmt = ca.fmt_change.as_deref().filter(|c| c.rev < orig_revs);
                        if first {
                            first = false;
                            ins = r_ins;
                            del = r_del;
                            fmt = r_fmt.map(|fc| (fc, ca.formatting()));
                        } else {
                            if ins != r_ins {
                                ins = None;
                            }
                            if del != r_del {
                                del = None;
                            }
                            if fmt.as_ref().is_some_and(|(fc, f)| r_fmt != Some(*fc) || ca.formatting() != *f) {
                                fmt = None;
                            }
                        }
                    }
                    if ra.end <= a_range.end {
                        ka += 1;
                    } else {
                        break;
                    }
                }
            }
            if let Some(gid) = span.group_id {
                group_cache.insert(gid, (ins, del, fmt.as_ref().map(|(fc, f)| (*fc, f.clone()))));
            }
            (ins, del, fmt)
        };
        push_slice(&mut new_runs, &mut ip, span.b_range.start, span.b_range.end, ins, del, fmt.as_ref().map(|(fc, f)| (*fc, f)));
        b_pos = span.b_range.end;
    }
    if b_pos < p.text.len() {
        push_slice(&mut new_runs, &mut ip, b_pos, p.text.len(), None, None, None);
    }
    p.runs = new_runs;
    p.normalize();
    p.touch();
}

/// Compare two paired table blocks: keep equal tables untouched, diff matching-row tables cell by
/// cell via [`table_diff`], and fall back to whole-table replacement when grid, size, nesting
/// depth, row structure or container properties prevent a lossless in-place cell diff.
fn diff_tables(ctx: &mut CompareCtx<'_>, out: &mut Vec<Arc<Block>>, a: &Arc<Block>, ta: &Table, b: &Arc<Block>, tb: &Table, depth: usize) {
    if ta == tb {
        out.push(clean_block(a, ctx.orig_revs));
        return;
    }
    // Cells inside a table at `PARA_WALK_DEPTH` or deeper sit beyond `Document::para_paths`, so
    // `mark_block` leaves them unmarked and `Accept All` / `Reject All` never visit them; keep the
    // stripped revised table once rather than emitting two unmarked copies.
    let media_differs = table_media_keys(ta) != table_media_keys(tb);
    if media_differs {
        if depth < wordcraft_doc::table::MAX_TABLE_DEPTH
            && same_table_cells_for_media(ta, tb, ctx)
            && ta.rows.len() <= MAX_ROWS
            && let Some(tbl) = table_diff(ctx, ta, tb, depth, true, true)
        {
            out.push(Arc::new(Block::Table(tbl)));
            return;
        }
        if ctx.opts.key(&block_text(a, depth)) == ctx.opts.key(&block_text(b, depth)) {
            out.push(clean_block(a, ctx.orig_revs));
            *ctx.table_fallbacks = ctx.table_fallbacks.saturating_add(1);
            return;
        }
        if depth >= PARA_WALK_DEPTH {
            out.push(clean_revised_block(b));
            *ctx.table_fallbacks = ctx.table_fallbacks.saturating_add(1);
            return;
        }
        out.push(Arc::new(mark_block(
            a,
            &|c| {
                c.del.get_or_insert(ctx.del);
            },
            &|_| {},
        )));
        out.push(Arc::new(mark_inserted_block(b, ctx.ins)));
        *ctx.changes += 1;
        return;
    }
    if depth >= PARA_WALK_DEPTH {
        out.push(clean_revised_block(b));
        *ctx.table_fallbacks = ctx.table_fallbacks.saturating_add(1);
        return;
    }
    if same_grid(&ta.grid, &tb.grid)
        && ta.rows.len() == tb.rows.len()
        && tb.rows.len() <= MAX_ROWS
        && let Some(tbl) = table_diff(ctx, ta, tb, depth, ctx.opts.formatting && !ctx.plain_revised, false)
    {
        out.push(Arc::new(Block::Table(tbl)));
        return;
    }
    if table_is_empty(ta) && table_is_empty(tb) {
        // Empty-cell tables have no run/text content to mark; emitting both deleted and inserted
        // copies would leave both tables behind after resolution because the sole paragraph mark in
        // a cell cannot be removed.
        out.push(clean_revised_block(b));
        *ctx.changes += 1;
        return;
    }
    let cells_identical = ta.controls == tb.controls
        && ta.rows.len() == tb.rows.len()
        && ta
            .rows
            .iter()
            .zip(&tb.rows)
            .all(|(ra, rb)| ra.cells.len() == rb.cells.len() && ra.cells.iter().zip(&rb.cells).all(|(ca, cb)| ca.blocks == cb.blocks));
    if cells_identical {
        // Layout-only change (grid/span) with identical cell contents and media: keep the revised
        // grid and properties, and put the original's cleaned cell blocks back so pending marks
        // survive.
        let mut tbl = match strip_block_revs(b, 0, 0) {
            Block::Table(t) => t,
            other => {
                out.push(Arc::new(other));
                return;
            }
        };
        for (ra, rb) in ta.rows.iter().zip(&mut tbl.rows) {
            for (ca, cb) in ra.cells.iter().zip(&mut rb.cells) {
                cb.blocks = ca.blocks.iter().map(|blk| clean_block(blk, ctx.orig_revs)).collect();
            }
        }
        out.push(Arc::new(Block::Table(tbl)));
        return;
    }
    if !same_grid(&ta.grid, &tb.grid)
        && same_cell_structure(ta, tb)
        && ta.rows.len() <= MAX_ROWS
        && depth < wordcraft_doc::table::MAX_TABLE_DEPTH
        && ctx.opts.key(&block_text(a, depth)) == ctx.opts.key(&block_text(b, depth))
        && let Some(tbl) = table_diff(ctx, ta, tb, depth, ctx.opts.formatting && !ctx.plain_revised, true)
    {
        // Resized columns plus edits inside the cells: diff the cells in place on the revised grid.
        out.push(Arc::new(Block::Table(tbl)));
        return;
    }
    out.push(Arc::new(mark_block(
        a,
        &|c| {
            // Preserve an existing deletion from an earlier author instead of overwriting its
            // revision stamp on whole-table fallback.
            c.del.get_or_insert(ctx.del);
        },
        &|_| {},
    )));
    out.push(Arc::new(mark_inserted_block(b, ctx.ins)));
    *ctx.changes += 1;
}

/// Whether two tables have the same column count, controls, row/cell counts, spans and vertical
/// merges, ignoring column widths.
fn same_cell_structure(a: &Table, b: &Table) -> bool {
    a.grid.len() == b.grid.len()
        && a.controls == b.controls
        && a.rows.len() == b.rows.len()
        && a.rows.iter().zip(&b.rows).all(|(ra, rb)| {
            ra.controls == rb.controls
                && ra.cells.len() == rb.cells.len()
                && ra
                    .cells
                    .iter()
                    .zip(&rb.cells)
                    .all(|(ca, cb)| ca.controls == cb.controls && ca.span() == cb.span() && ca.props.vmerge == cb.props.vmerge)
        })
}

/// Whether two tables with media differences have compatible grid widths, controls, row/cell
/// counts, spans, and vertical merges for in-place cell diffing (`#6086`).
fn same_table_cells_for_media(a: &Table, b: &Table, ctx: &CompareCtx<'_>) -> bool {
    let track_fmt = ctx.opts.formatting && !ctx.plain_revised;
    (!track_fmt || same_grid(&a.grid, &b.grid))
        && a.controls == b.controls
        && a.rows.len() == b.rows.len()
        && a.rows.iter().zip(&b.rows).all(|(ra, rb)| {
            ra.controls == rb.controls
                && same_opt_twips(ra.props.w_before, rb.props.w_before)
                && same_opt_twips(ra.props.w_after, rb.props.w_after)
                && ra.cells.len() == rb.cells.len()
                && ra
                    .cells
                    .iter()
                    .zip(&rb.cells)
                    .all(|(ca, cb)| ca.controls == cb.controls && ca.span() == cb.span() && ca.props.vmerge == cb.props.vmerge)
        })
}

/// Whether `t` contains only empty paragraphs (no text, no inline objects, no nested tables).
fn table_is_empty(t: &Table) -> bool {
    t.rows.iter().all(|r| {
        r.cells.iter().all(|c| {
            c.blocks.iter().all(|b| match &**b {
                Block::Para(p) => p.is_empty(),
                Block::Table(nested) => table_is_empty(nested),
            })
        })
    })
}

/// Whether `p` carries any revision bookkeeping (`ins`, `del`, `fmt_change`, `num_change`) that
/// is foreign or out of bounds (index >= `orig_revs`). When `orig_revs == 0`, checks for any revision.
fn para_has_foreign_revs(p: &Paragraph, orig_revs: u32) -> bool {
    p.props.fmt_change.as_ref().is_some_and(|c| c.rev >= orig_revs)
        || p.props.num_change.as_ref().is_some_and(|c| c.rev >= orig_revs)
        || p.mark.ins.is_some_and(|r| r >= orig_revs)
        || p.mark.del.is_some_and(|r| r >= orig_revs)
        || p.mark.fmt_change.as_ref().is_some_and(|c| c.rev >= orig_revs)
        || p.section.as_ref().and_then(|s| s.fmt_change.as_ref()).is_some_and(|c| c.rev >= orig_revs)
        || p.runs.iter().any(|run| {
            run.props.ins.is_some_and(|r| r >= orig_revs)
                || run.props.del.is_some_and(|r| r >= orig_revs)
                || run.props.fmt_change.as_ref().is_some_and(|c| c.rev >= orig_revs)
        })
}

/// Strips foreign revision indices from `pb` while carrying any tracked deletions from `pb`
/// forward stamped with `del`. Returns `(paragraph, carried_any_deletion)`.
fn carry_revised_deletions(pb: &Paragraph, del: u32) -> (Paragraph, bool) {
    let mut p = pb.clone();
    p.props.fmt_change = None;
    p.props.num_change = None;
    p.mark.ins = None;
    // A paragraph tracked as deleted in the revised file keeps its mark deletion too, or Accept
    // All would leave an empty paragraph behind.
    let mark_del = p.mark.del.is_some();
    p.mark.del = mark_del.then_some(del);
    p.mark.fmt_change = None;
    let mut has_del = mark_del;
    for r in &mut p.runs {
        r.props.ins = None;
        if r.props.del.is_some() {
            r.props.del = Some(del);
            has_del = true;
        }
        r.props.fmt_change = None;
    }
    if let Some(sec) = p.section.as_deref_mut() {
        sec.fmt_change = None;
    }
    p.normalize();
    p.touch();
    (p, has_del)
}

/// A copy of `pb` with foreign or out-of-bounds revision indices (index >= `orig_revs`) cleared
/// across its properties, mark, runs and section break so foreign indices never leak into
/// `ctx.doc.revisions`. When `orig_revs == 0`, all revision indices are stripped.
fn strip_para_revs(pb: &Paragraph, orig_revs: u32) -> Paragraph {
    if !para_has_foreign_revs(pb, orig_revs) {
        return pb.clone();
    }
    let mut p = pb.clone();
    if p.props.fmt_change.as_ref().is_some_and(|c| c.rev >= orig_revs) {
        p.props.fmt_change = None;
    }
    if p.props.num_change.as_ref().is_some_and(|c| c.rev >= orig_revs) {
        p.props.num_change = None;
    }
    p.mark.ins = p.mark.ins.filter(|&r| r < orig_revs);
    p.mark.del = p.mark.del.filter(|&r| r < orig_revs);
    if p.mark.fmt_change.as_ref().is_some_and(|c| c.rev >= orig_revs) {
        p.mark.fmt_change = None;
    }
    for r in &mut p.runs {
        r.props.ins = r.props.ins.filter(|&idx| idx < orig_revs);
        r.props.del = r.props.del.filter(|&idx| idx < orig_revs);
        if r.props.fmt_change.as_ref().is_some_and(|c| c.rev >= orig_revs) {
            r.props.fmt_change = None;
        }
    }
    if let Some(sec) = p.section.as_deref_mut()
        && sec.fmt_change.as_ref().is_some_and(|c| c.rev >= orig_revs)
    {
        sec.fmt_change = None;
    }
    p.normalize();
    p.touch();
    p
}

/// Maximum table nesting stripped recursively (`MAX_TABLE_DEPTH` is 18; `.docx` XML depth caps
/// nested `<w:tbl>` well below 100). Any deeper subtree is cleared to an empty paragraph so
/// foreign revision indices can never survive into the result document.
const MAX_STRIP_DEPTH: usize = 128;

/// Whether `b` (or any nested block at any depth) carries foreign or out-of-bounds revision indices
/// (index >= `orig_revs`), checked iteratively so deep tables never blow the stack.
fn block_has_foreign_revs(b: &Block, orig_revs: u32) -> bool {
    let mut stack = vec![b];
    while let Some(cur) = stack.pop() {
        match cur {
            Block::Para(p) => {
                if para_has_foreign_revs(p, orig_revs) {
                    return true;
                }
            }
            Block::Table(t) => {
                if t.props.fmt_change.as_ref().is_some_and(|c| c.rev >= orig_revs) {
                    return true;
                }
                for r in &t.rows {
                    if r.props.fmt_change.as_ref().is_some_and(|c| c.rev >= orig_revs)
                        || r.props.exceptions.as_ref().and_then(|e| e.fmt_change.as_ref()).is_some_and(|c| c.rev >= orig_revs)
                    {
                        return true;
                    }
                    for c in &r.cells {
                        if c.props.fmt_change.as_ref().is_some_and(|c| c.rev >= orig_revs) {
                            return true;
                        }
                        stack.extend(c.blocks.iter().map(|x| &**x));
                    }
                }
            }
        }
    }
    false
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

/// Returns `b` with foreign or out-of-bounds revision indices (index >= `orig_revs`) stripped across
/// paragraphs and tables, preserving valid original-owned marks (`< orig_revs`).
fn strip_block_revs(b: &Block, orig_revs: u32, depth: usize) -> Block {
    match b {
        Block::Para(p) => Block::Para(strip_para_revs(p, orig_revs)),
        Block::Table(t) => {
            if !block_has_foreign_revs(b, orig_revs) {
                return Block::Table(t.clone());
            }
            let mut t = t.clone();
            if t.props.fmt_change.as_ref().is_some_and(|c| c.rev >= orig_revs) {
                t.props.fmt_change = None;
            }
            for r in &mut t.rows {
                if r.props.fmt_change.as_ref().is_some_and(|c| c.rev >= orig_revs) {
                    r.props.fmt_change = None;
                }
                if let Some(ex) = r.props.exceptions.as_deref_mut()
                    && ex.fmt_change.as_ref().is_some_and(|c| c.rev >= orig_revs)
                {
                    ex.fmt_change = None;
                }
                for c in &mut r.cells {
                    if c.props.fmt_change.as_ref().is_some_and(|c| c.rev >= orig_revs) {
                        c.props.fmt_change = None;
                    }
                    if depth < MAX_STRIP_DEPTH {
                        c.blocks = c.blocks.iter().map(|x| Arc::new(strip_block_revs(x, orig_revs, depth + 1))).collect();
                    } else {
                        c.blocks = vec![para_block(Paragraph::new())];
                    }
                }
            }
            Block::Table(t)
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
/// Returns `b` with foreign or out-of-bounds revision indices (index >= `orig_revs`) stripped across
/// all supported table depths, sharing the `Arc` unchanged when `b` carries none.
fn clean_block(b: &Arc<Block>, orig_revs: u32) -> Arc<Block> {
    if block_has_foreign_revs(b, orig_revs) { Arc::new(strip_block_revs(b, orig_revs, 0)) } else { b.clone() }
}

/// Returns `b` with source-document revision indices stripped across all supported table depths,
/// sharing the `Arc` unchanged when `b` carries none.
fn clean_revised_block(b: &Arc<Block>) -> Arc<Block> {
    clean_block(b, 0)
}

/// Diff two tables row by row when every row pairs 1-to-1 with matching cell structure and
/// container properties.
///
/// Until `w:trPr` row insertion/deletion marks (`w:ins` / `w:del`) land in the shared DOCX model,
/// added, removed, reordered or structurally reshaped rows return `None` so the caller replaces
/// the table whole rather than emitting row marks that a `.docx` save would drop. Likewise, when
/// table, row or cell properties differ (unless `formatting` is off and no text/structural edit
/// occurred), returns `None` so Reject All can still restore the original properties.
fn table_diff(ctx: &mut CompareCtx<'_>, ta: &Table, tb: &Table, depth: usize, track_container_fmt: bool, allow_width_diff: bool) -> Option<Table> {
    if ta.controls != tb.controls {
        return None;
    }
    let props_match = same_table_props(ta, tb) && ta.rows.iter().zip(&tb.rows).all(|(ra, rb)| same_row_props(ra, rb));
    if !track_container_fmt && !props_match && ctx.opts.formatting {
        return None;
    }

    let row_key = |r: &Row| ctx.opts.key(&row_text(r, depth));
    let mut ids: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut intern = |r: &Row| {
        let next = ids.len();
        *ids.entry(row_key(r)).or_insert(next)
    };
    let keys_a: Vec<usize> = ta.rows.iter().map(&mut intern).collect();
    let keys_b: Vec<usize> = tb.rows.iter().map(&mut intern).collect();
    let ops = lcs_ops(&keys_a, &keys_b, ctx.budget);

    // If any unmatched original row key also appears among unmatched revised rows (e.g. rows
    // moved or swapped across edit runs), fall back to whole-table replacement instead of
    // pairing unrelated rows by position.
    let (mut unmatched_a, mut unmatched_b) = (std::collections::HashSet::new(), std::collections::HashSet::new());
    {
        let (mut ia, mut ib) = (0usize, 0usize);
        for &op in &ops {
            match op {
                Op::Same => {
                    ia += 1;
                    ib += 1;
                }
                Op::Del => {
                    unmatched_a.insert(*keys_a.get(ia)?);
                    ia += 1;
                }
                Op::Ins => {
                    unmatched_b.insert(*keys_b.get(ib)?);
                    ib += 1;
                }
            }
        }
    }
    if !unmatched_a.is_disjoint(&unmatched_b) {
        return None;
    }

    let mut pairs: Vec<(&Row, &Row)> = Vec::with_capacity(tb.rows.len());
    let (mut i, mut j, mut k) = (0usize, 0usize, 0usize);
    while let Some(&op) = ops.get(k) {
        if op == Op::Same {
            let (ra, rb) = (ta.rows.get(i)?, tb.rows.get(j)?);
            if !allow_width_diff && !same_shape(ra, rb) {
                return None;
            }
            pairs.push((ra, rb));
            i += 1;
            j += 1;
            k += 1;
        } else {
            if !track_container_fmt && !props_match {
                return None;
            }
            let run = ops.get(k..).unwrap_or_default().iter().take_while(|o| **o != Op::Same).count();
            let dels = ops.get(k..k + run).unwrap_or_default().iter().filter(|o| **o == Op::Del).count();
            let inss = run.saturating_sub(dels);
            if dels != inss {
                return None;
            }
            for x in 0..dels {
                let (ra, rb) = (ta.rows.get(i + x)?, tb.rows.get(j + x)?);
                if !allow_width_diff && !same_shape(ra, rb) {
                    return None;
                }
                pairs.push((ra, rb));
            }
            i += dels;
            j += inss;
            k += run.max(1);
        }
    }

    let before_changes = *ctx.changes;
    let before_fallbacks = *ctx.char_fallbacks;
    let before_table_fallbacks = *ctx.table_fallbacks;
    let before_revs = ctx.doc.revisions.len();
    let out_rows: Vec<Row> = pairs.into_iter().map(|(ra, rb)| diff_row(ctx, ra, rb, depth, track_container_fmt)).collect();
    if !track_container_fmt && !props_match && *ctx.changes > before_changes {
        *ctx.changes = before_changes;
        *ctx.char_fallbacks = before_fallbacks;
        *ctx.table_fallbacks = before_table_fallbacks;
        ctx.doc.revisions.truncate(before_revs);
        return None;
    }
    let mut props = strip_table_props(&tb.props);
    if norm_table_props(&ta.props) == norm_table_props(&tb.props) {
        if let Some(fmt) = ta.props.fmt_change.as_ref().filter(|c| c.rev < ctx.orig_revs) {
            props.fmt_change = Some(fmt.clone());
        }
    } else if track_container_fmt && ctx.opts.formatting && !ctx.plain_revised {
        let fmt_rev = format_revision(ctx.doc, ctx.author, ctx.date);
        *ctx.changes += 1;
        props.fmt_change = wordcraft_doc::props::PropChange::boxed(fmt_rev, norm_table_props(&ta.props));
    }
    Some(Table { props, grid: tb.grid.clone(), rows: out_rows, controls: tb.controls.clone() })
}

/// Diff two shape-matched rows cell by cell, stripping any source `fmt_change` indices from the
/// adopted revised row and cell properties.
fn diff_row(ctx: &mut CompareCtx<'_>, ra: &Row, rb: &Row, depth: usize, track_container_fmt: bool) -> Row {
    let mut cells = Vec::with_capacity(rb.cells.len());
    for (ca, cb) in ra.cells.iter().zip(&rb.cells) {
        let mut cell_props = CellProps { fmt_change: None, ..cb.props.clone() };
        if norm_cell_props(&ca.props) == norm_cell_props(&cb.props) {
            cell_props.fmt_change = ca.props.fmt_change.as_ref().filter(|c| c.rev < ctx.orig_revs).cloned();
        } else if track_container_fmt && !ctx.plain_revised && (ctx.opts.formatting || ca.props.picture != cb.props.picture) {
            let fmt_rev = format_revision(ctx.doc, ctx.author, ctx.date);
            *ctx.changes += 1;
            cell_props.fmt_change = wordcraft_doc::props::PropChange::boxed(fmt_rev, norm_cell_props(&ca.props));
        }
        cells.push(wordcraft_doc::table::Cell {
            props: cell_props,
            blocks: diff_blocks(ctx, &ca.blocks, &cb.blocks, depth + 1),
            controls: cb.controls.clone(),
        });
    }
    let mut props = strip_row_props(&rb.props);
    if norm_row_props(&ra.props) == norm_row_props(&rb.props) {
        if let Some(fmt) = ra.props.fmt_change.as_ref().filter(|c| c.rev < ctx.orig_revs) {
            props.fmt_change = Some(fmt.clone());
        }
    } else if track_container_fmt && ctx.opts.formatting && !ctx.plain_revised {
        let fmt_rev = format_revision(ctx.doc, ctx.author, ctx.date);
        *ctx.changes += 1;
        props.fmt_change = wordcraft_doc::props::PropChange::boxed(fmt_rev, norm_row_props(&ra.props));
    }
    if let (Some(ex_a), Some(ex_out)) = (ra.props.exceptions.as_deref(), props.exceptions.as_deref_mut())
        && norm_table_props(ex_a) == norm_table_props(ex_out)
        && let Some(fmt) = ex_a.fmt_change.as_ref().filter(|c| c.rev < ctx.orig_revs)
    {
        ex_out.fmt_change = Some(fmt.clone());
    }
    Row { props, cells, controls: rb.controls.clone() }
}

fn strip_table_props(t: &TableProps) -> TableProps {
    TableProps { fmt_change: None, ..t.clone() }
}

fn strip_row_props(r: &RowProps) -> RowProps {
    let mut out = RowProps { fmt_change: None, ..r.clone() };
    if let Some(ex) = out.exceptions.as_deref_mut() {
        ex.fmt_change = None;
    }
    out
}

/// Round a point measurement to the nearest OOXML twip (`1/20` pt) for comparison across `.docx`
/// serialization.
fn norm_twip(v: f32) -> f32 {
    if v.is_finite() { ((f64::from(v) * 20.0).round() / 20.0) as f32 } else { v }
}

/// Round a percentage measurement to the nearest OOXML fiftieth of a percent (`1/50`%) as written
/// by `w:tblW` / `w:tcW` (`w:type="pct"`).
fn norm_pct(v: f32) -> f32 {
    if v.is_finite() { ((f64::from(v.clamp(0.0, 1000.0)) * 50.0).round() / 50.0) as f32 } else { v }
}

/// Whether two point measurements serialize to the same OOXML twip integer (`1/20` pt).
fn same_twips(a: f32, b: f32) -> bool {
    a == b || (a.is_finite() && b.is_finite() && (f64::from(a) * 20.0).round() == (f64::from(b) * 20.0).round())
}

/// Whether two optional point measurements serialize to the same OOXML twip integer.
fn same_opt_twips(a: Option<f32>, b: Option<f32>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => same_twips(x, y),
        _ => false,
    }
}

/// Whether two optional percentage measurements serialize to the same OOXML `pct` integer.
fn same_opt_pct(a: Option<f32>, b: Option<f32>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => x == y || (x.is_finite() && y.is_finite() && norm_pct(x) == norm_pct(y)),
        _ => false,
    }
}

/// Whether two table column grids have the same column count and twip widths.
fn same_grid(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(&x, &y)| same_twips(x, y))
}

/// Normalize `TableProps` across `.docx` twip/percent serialization, ignoring `fmt_change`.
fn norm_table_props(t: &TableProps) -> TableProps {
    TableProps {
        width: t.width.map(norm_twip),
        width_pct: t.width_pct.map(norm_pct),
        indent: t.indent.map(norm_twip),
        cell_margins: t.cell_margins.map(|m| m.map(norm_twip)),
        float: t.float.map(|f| TableFloat { x: norm_twip(f.x), y: norm_twip(f.y), dist: f.dist.map(norm_twip), ..f }),
        space_before: t.space_before.map(norm_twip),
        space_after: t.space_after.map(norm_twip),
        fmt_change: None,
        ..t.clone()
    }
}

/// Normalize `RowProps` across `.docx` twip serialization, ignoring `fmt_change`.
fn norm_row_props(r: &RowProps) -> RowProps {
    RowProps {
        height: r.height.map(norm_twip),
        exceptions: r.exceptions.as_deref().map(|e| Box::new(norm_table_props(e))),
        grid_before: r.grid_before.min(63),
        w_before: r.w_before.map(norm_twip),
        grid_after: r.grid_after.min(63),
        w_after: r.w_after.map(norm_twip),
        fmt_change: None,
        ..r.clone()
    }
}

/// Normalize `CellProps` across `.docx` twip/percent serialization, ignoring `fmt_change`.
fn norm_cell_props(c: &CellProps) -> CellProps {
    CellProps {
        width: c.width.map(norm_twip),
        width_pct: c.width_pct.map(norm_pct),
        span: c.span.clamp(1, 63),
        margins: c.margins.map(|m| m.map(norm_twip)),
        partial_margins: c.partial_margins.map(|pm| pm.map(|v| v.map(norm_twip))),
        fmt_change: None,
        ..c.clone()
    }
}

fn same_table_props(ta: &Table, tb: &Table) -> bool {
    norm_table_props(&ta.props) == norm_table_props(&tb.props)
}

fn same_row_props(ra: &Row, rb: &Row) -> bool {
    ra.cells.len() == rb.cells.len()
        && norm_row_props(&ra.props) == norm_row_props(&rb.props)
        && ra.cells.iter().zip(&rb.cells).all(|(ca, cb)| norm_cell_props(&ca.props) == norm_cell_props(&cb.props))
}

/// Whether two rows share the same column/cell geometry and content controls (cell count, grid
/// gaps, cell widths, horizontal spans, vertical merge modes and `w:sdt` wrappers).
fn same_shape(ra: &Row, rb: &Row) -> bool {
    ra.controls == rb.controls
        && ra.cells.len() == rb.cells.len()
        && ra.first_grid() == rb.first_grid()
        && same_opt_twips(ra.props.w_before, rb.props.w_before)
        && ra.grid_after() == rb.grid_after()
        && same_opt_twips(ra.props.w_after, rb.props.w_after)
        && ra.cells.iter().zip(&rb.cells).all(|(ca, cb)| {
            ca.controls == cb.controls
                && ca.span() == cb.span()
                && ca.props.vmerge == cb.props.vmerge
                && same_opt_twips(ca.props.width, cb.props.width)
                && same_opt_pct(ca.props.width_pct, cb.props.width_pct)
        })
}

/// A row's text: cell texts concatenated, separated by tabs.
fn row_text(r: &Row, depth: usize) -> String {
    if depth >= wordcraft_doc::table::MAX_TABLE_DEPTH {
        return String::new();
    }
    r.cells.iter().flat_map(|c| c.blocks.iter()).map(|b| block_text(b, depth + 1)).collect::<Vec<_>>().join("\t")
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

/// Returns a copy of `b` (from the revised document) with tracked-deleted runs removed, foreign
/// revision indices stripped, and remaining content marked inserted with `ins`.
fn mark_inserted_block(b: &Block, ins: u32) -> Block {
    let mut without_deleted = b.clone();
    let mut todo = vec![&mut without_deleted];
    while let Some(blk) = todo.pop() {
        match blk {
            Block::Para(p) => {
                let del_ranges: Vec<(usize, usize)> =
                    p.run_ranges().filter(|(_, props)| props.del.is_some()).map(|(rng, _)| (rng.start, rng.end)).collect();
                for (start, end) in del_ranges.into_iter().rev() {
                    let _ = p.delete(start, end);
                }
            }
            Block::Table(t) => {
                for r in &mut t.rows {
                    for c in &mut r.cells {
                        for child in &mut c.blocks {
                            todo.push(Arc::make_mut(child));
                        }
                    }
                }
            }
        }
    }
    let clean = strip_block_revs(&without_deleted, 0, 0);
    mark_block(&clean, &|c| c.ins = Some(ins), &|_| {})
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
/// source block are left alone by `mark_block` itself (`mark_inserted_block` strips them first).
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

/// A token of a changed paragraph: a word (or character), or an inline object (a text box
/// anchor, a picture, a bookmark, a field, an equation…), which is compared and kept whole.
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
/// between them. Inline objects (text boxes, pictures, bookmarks, fields, equations…) are kept as
/// atomic [`Tok::Obj`] tokens and matched via [`obj_key`]. Each token records the byte range it
/// came from in `p`, so its output segment can take that source run's formatting. An object token
/// (or a broken marker's placeholder) maps to the marker's own range, which is the nearest
/// formatting the object has.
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
            Some(o) => {
                if !cur.is_empty() {
                    v.push(Tok::Text(std::mem::take(&mut cur), cur_start..i));
                }
                v.push(Tok::Obj(o, marker));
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

    /// Whether the source run a token came from is tracked as deleted.
    fn is_deleted(&mut self, t: &Tok<'_>) -> bool {
        let off = match t {
            Tok::Text(_, range) | Tok::Obj(_, range) => range.start,
        };
        self.run_props(off).del.is_some()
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

/// Returns `true` if paragraph `p` contains any CJK character.
fn para_has_cjk(p: &Paragraph) -> bool {
    if p.objects.is_empty() { p.text.chars().any(wordcraft_fonts::is_cjk) } else { p.plain_text().chars().any(wordcraft_fonts::is_cjk) }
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

/// Find or create the formatting revision entry for `author` and `date`.
fn format_revision(doc: &mut Document, author: &str, date: &str) -> u32 {
    if let Some(i) = doc.revisions.iter().rposition(|r| r.kind == RevisionKind::Format && r.author == author && r.instant() == date) {
        return u32::try_from(i).unwrap_or(u32::MAX);
    }
    doc.revisions.push(crate::cmd::made_revision(RevisionKind::Format, author.to_string(), date.to_string()));
    u32::try_from(doc.revisions.len().saturating_sub(1)).unwrap_or(u32::MAX)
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
                // A matched token whose revised run is tracked as deleted stays deleted.
                let props = if !plain_revised && tb.get(j).is_some_and(|t| b_props.is_deleted(t)) {
                    CharProps { del: Some(ctx.del), ..props }
                } else {
                    props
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

#[cfg(test)]
pub(super) fn diff_tables_for_test(ta: &Table, tb: &Table, mut budget: u64, formatting: bool) -> (Vec<Arc<Block>>, usize, usize, Vec<RevisionKind>) {
    let mut doc = Document::new();
    doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Insert, "Reviewer", "2026-11-24T00:00:00Z"));
    doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Reviewer", "2026-11-24T00:00:00Z"));
    let opts = CompareOptions { case: true, white_space: true, formatting, characters: false };
    let mut char_fallbacks = 0usize;
    let mut table_fallbacks = 0usize;
    let mut changes = 0usize;
    let a = Arc::new(Block::Table(ta.clone()));
    let b = Arc::new(Block::Table(tb.clone()));
    let mut out = Vec::new();
    let mut ctx = CompareCtx {
        doc: &mut doc,
        ins: 0,
        del: 1,
        orig_revs: 0,
        opts: &opts,
        budget: &mut budget,
        char_fallbacks: &mut char_fallbacks,
        table_fallbacks: &mut table_fallbacks,
        plain_revised: false,
        changes: &mut changes,
        author: "Reviewer",
        date: "2026-11-24T00:00:00Z",
    };
    diff_tables(&mut ctx, &mut out, &a, ta, &b, tb, 0);
    let revs = doc.revisions.iter().map(|r| r.kind).collect();
    (out, changes, table_fallbacks, revs)
}

#[cfg(test)]
pub(super) fn diff_tables_with_budget(ta: &Table, tb: &Table, budget: u64) -> (Vec<Arc<Block>>, usize) {
    let (out, changes, _, _) = diff_tables_for_test(ta, tb, budget, true);
    (out, changes)
}
