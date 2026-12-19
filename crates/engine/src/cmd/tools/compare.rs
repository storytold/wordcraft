use std::borrow::Cow;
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

/// Parameters for `review.compare`.
pub(super) const COMPARE_PARAMS: &str = r#"{"path"?: string (revised document), "text"?: string (revised text), "original"?: string (original document; default: this one), "author"?: string (label changes with), "caseChanges"?: bool, "whiteSpace"?: bool, "formatting"?: bool (default true: differences count), "level"?: "word|character" (default word, except a paragraph mostly made of CJK characters, which diffs by character unless "word" is given explicitly; character: paragraphs over 2000 characters fall back to word; see characterFallback/notHonoured), "showIn"?: "original|revised|new" (revised/new: an untitled document), "moves"|"comments"|"tables"|"headersFooters"|"textBoxes"|"fields"?: bool (accepted; not honoured yet except tables, always compared), "footnotes"?: bool (default true: compare footnotes and endnotes)}; pre-existing tracked deletions in both inputs are accepted before diffing"#;

/// Parameters for `review.combine`.
pub(super) const COMBINE_PARAMS: &str = r#"{"path"?: string (revised document), "text"?: string (revised text), "original"?: string (original document; default: this one), "author"?: string (label changes with), "caseChanges"?: bool, "whiteSpace"?: bool, "formatting"?: bool (default true: differences count), "level"?: "word|character" (default word, except a paragraph mostly made of CJK characters, which diffs by character unless "word" is given explicitly; character: paragraphs over 2000 characters fall back to word; see characterFallback/notHonoured), "showIn"?: "original|revised|new" (revised/new: an untitled document), "moves"|"comments"|"tables"|"headersFooters"|"textBoxes"|"fields"?: bool (accepted; not honoured yet except tables, always compared), "footnotes"?: bool (default true: compare footnotes and endnotes)}"#;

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
        let t = if self.white_space { t.to_string() } else { t.split_whitespace().collect::<Vec<_>>().join(" ") };
        if self.case { t } else { t.to_lowercase() }
    }
}

/// Context and tracking counters for diffing document blocks and paragraph contents.
struct DiffCtx<'a> {
    ins: u32,
    del: u32,
    /// Under `review.combine`, remap revised-side pending deletion marks onto `Some(del)` instead
    /// of stripping them (under `review.compare`, deletions were already accepted beforehand).
    preserve_del: Option<u32>,
    /// Revision indices below this belong to the original document; the compare's own
    /// insertion/deletion (and any formatting revision it creates) sit at or above it.
    orig_revs: u32,
    opts: &'a CompareOptions,
    author: &'a str,
    date: &'a str,
    budget: &'a mut u64,
    char_fallbacks: &'a mut usize,
    table_fallbacks: &'a mut usize,
    changes: usize,
    plain_revised: bool,
}

/// The document being built plus the diff context, threaded through block, table and row
/// comparison. Dereferences to [`DiffCtx`] for the shared counters and options.
struct CompareCtx<'a, 'b> {
    doc: &'a mut Document,
    inner: &'a mut DiffCtx<'b>,
}

impl<'a, 'b> std::ops::Deref for CompareCtx<'a, 'b> {
    type Target = DiffCtx<'b>;
    fn deref(&self) -> &DiffCtx<'b> {
        self.inner
    }
}

impl<'a, 'b> std::ops::DerefMut for CompareCtx<'a, 'b> {
    fn deref_mut(&mut self) -> &mut DiffCtx<'b> {
        self.inner
    }
}

impl CompareCtx<'_, '_> {
    /// Diff two matched paragraphs using the shared options, budget and fallback counter.
    fn word_diff_para(&mut self, pa: &Paragraph, pb: &Paragraph) -> Paragraph {
        word_diff(self.doc, pa, pb, self.inner)
    }
}

/// Changed paragraphs longer than this (in characters) are compared word by word even at
/// character level, so the comparison table stays small.
const MAX_CHAR_DIFF: usize = 2000;

/// Compare the current document (original, or `original` from a file) with a revised one:
/// pre-existing tracked deletions in both inputs are accepted before diffing, and the result shows
/// the differences as tracked insertions, deletions and formatting changes, labelled with `author`. Options Word offers that the comparison can't honour yet (moves, comments,
/// headers and footers, text boxes, fields) are accepted and listed in the result. Footnotes and
/// endnotes are compared by default (`footnotes`: true), tracking edits, insertions, deletions,
/// and paragraph formatting changes within note stories.
/// When character-level comparison is requested (`"level": "character"`) but any paragraph exceeds
/// [`MAX_CHAR_DIFF`] characters, it falls back to word-level diff for that paragraph, surfaces the
/// fallback count in `"characterFallback"`, and includes `"level"` in `"notHonoured"`. Without an
/// explicit level, a paired paragraph mostly made of CJK characters diffs character by character
/// (CJK text has no word spaces to tokenise on), unless `"level": "word"` was given explicitly. When a
/// table with media changes has an incompatible layout or depth exceeding
/// [`wordcraft_doc::table::MAX_TABLE_DEPTH`], or any changed or unpaired table sits at or beyond
/// [`PARA_WALK_DEPTH`], in-place or tracked table replacement is deferred and `"tables"` is
/// listed in `"notHonoured"`. A surviving table whose rows pair up is diffed cell by cell
/// inside the one table; added, removed or reordered rows fall back to whole-table
/// replacement, as row insertion/deletion marks are not written to DOCX yet.
pub(super) fn compare(s: &mut Session, v: &Value) -> CmdResult {
    compare_impl(s, v, true)
}

/// Combine revisions from the current document (original, or `original` from a file) with a
/// revised document without silently accepting pre-existing tracked deletions beforehand.
pub(super) fn combine(s: &mut Session, v: &Value) -> CmdResult {
    compare_impl(s, v, false)
}

fn compare_impl(s: &mut Session, v: &Value, accept_deletions: bool) -> CmdResult {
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
    let mut budget = MAX_COMPARE_CELLS;
    let mut revised = revised;
    if accept_deletions {
        accept_tracked_deletions(&mut s.doc);
        accept_tracked_deletions(&mut revised);
    }
    let orig_revs = u32::try_from(s.doc.revisions.len()).unwrap_or(u32::MAX);
    s.doc.revisions.push(crate::cmd::made_revision(RevisionKind::Insert, author.clone(), date.clone()));
    let ins = (s.doc.revisions.len() - 1) as u32;
    s.doc.revisions.push(crate::cmd::made_revision(RevisionKind::Delete, author.clone(), date.clone()));
    let del = (s.doc.revisions.len() - 1) as u32;
    let preserve_del = (!accept_deletions).then_some(del);
    let mut raw_media = std::mem::take(&mut revised.media);
    let mut media_map = BTreeMap::new();
    let notes = prepare_notes(&mut s.doc, &mut revised, &mut raw_media, &mut media_map, &opts, compare_notes, preserve_del);
    let old: Vec<Arc<Block>> = s.doc.body.clone();
    let mut new: Vec<Arc<Block>> = if revised.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox) {
        let mut frag = revised.body_fragment();
        for b in &mut frag.blocks {
            strip_block_revisions(b, preserve_del);
            remap_block_media(b, &mut |k| adopt_media_key(&mut s.doc, &mut raw_media, &mut media_map, k));
        }
        for part in frag.parts.values_mut() {
            for b in &mut part.blocks {
                let blk = Arc::make_mut(b);
                strip_block_revisions(blk, preserve_del);
                remap_block_media(blk, &mut |k| adopt_media_key(&mut s.doc, &mut raw_media, &mut media_map, k));
            }
        }
        // The revised document's text boxes get stories of their own in the result, so its
        // boxes never show a story of the original's (or none at all).
        s.doc.adopt_fragment(&frag).into_iter().map(Arc::new).collect()
    } else {
        for b in &mut revised.body {
            let blk = Arc::make_mut(b);
            strip_block_revisions(blk, preserve_del);
            remap_block_media(blk, &mut |k| adopt_media_key(&mut s.doc, &mut raw_media, &mut media_map, k));
        }
        std::mem::take(&mut revised.body)
    };
    // Its paragraphs name the revised document's lists: they name the result's (the original's
    // where the definitions match), so a copied paragraph keeps its list and its number (#6900).
    s.doc.adopt_lists(&revised.numbering, &mut new);
    let mut char_fallbacks = 0usize;
    let mut table_fallbacks = 0usize;
    let changes = {
        let mut ctx = DiffCtx {
            ins,
            del,
            preserve_del,
            orig_revs,
            opts: &opts,
            author: &author,
            date: &date,
            budget: &mut budget,
            char_fallbacks: &mut char_fallbacks,
            table_fallbacks: &mut table_fallbacks,
            changes: 0,
            plain_revised,
        };
        let out = diff_blocks(&mut s.doc, &old, &new, &mut ctx, 0);
        s.doc.body = out;
        if compare_notes {
            diff_notes(&mut s.doc, &revised, &mut raw_media, &mut media_map, &notes, &mut ctx);
        }
        ctx.changes
    };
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

/// Calls `f` on every paragraph inside `blocks` (walking nested tables iteratively to full depth).
fn for_each_para(blocks: &[Arc<Block>], mut f: impl FnMut(&Paragraph)) {
    let mut stack: Vec<&Block> = blocks.iter().rev().map(|b| &**b).collect();
    while let Some(blk) = stack.pop() {
        match blk {
            Block::Para(p) => f(p),
            Block::Table(t) => {
                for row in t.rows.iter().rev() {
                    for cell in row.cells.iter().rev() {
                        stack.extend(cell.blocks.iter().rev().map(|b| &**b));
                    }
                }
            }
        }
    }
}

/// Records note and text-box story IDs referenced by `root` (walking nested groups iteratively),
/// skipping self-references to `own_part`.
fn collect_object_story_refs(
    root: &InlineObject,
    own_part: Option<u32>,
    notes: &mut std::collections::HashSet<u32>,
    boxes: &mut std::collections::HashSet<u32>,
) {
    let mut todo = vec![root];
    while let Some(obj) = todo.pop() {
        match obj {
            InlineObject::NoteRef { id, .. } if own_part != Some(*id) => {
                notes.insert(*id);
            }
            InlineObject::Shape { story: Some(id), .. } if own_part != Some(*id) => {
                boxes.insert(*id);
            }
            InlineObject::Group { children, .. } => {
                for child in children {
                    todo.push(&child.obj);
                }
            }
            _ => {}
        }
    }
}

/// Compacts `para` in a single linear pass, removing every tracked-deleted run along with its text
/// bytes and covered inline objects, recording any deleted note or text-box story IDs, and merging
/// adjacent equal surviving runs. Returns `true` if any deleted run was removed.
fn compact_deleted_runs(
    para: &mut Paragraph,
    own_part: Option<u32>,
    deleted_notes: &mut std::collections::HashSet<u32>,
    deleted_boxes: &mut std::collections::HashSet<u32>,
) -> bool {
    if !para.runs.iter().any(|r| r.props.del.is_some()) {
        return false;
    }
    let text_len = para.text.len();
    let had_text = text_len > 0;
    let first_props = para.runs.iter().find(|r| r.len > 0).map(|r| r.props.clone());
    let has_objects = !para.objects.is_empty();

    let mut new_text = String::with_capacity(text_len);
    let mut new_runs: Vec<wordcraft_doc::para::Run> = Vec::with_capacity(para.runs.len());
    let mut new_objects: Vec<InlineObject> = Vec::with_capacity(para.objects.len());
    let mut old_objects = std::mem::take(&mut para.objects).into_iter();
    let old_runs = std::mem::take(&mut para.runs);

    let mut pos = 0usize;
    for run in old_runs {
        let mut end = pos.saturating_add(run.len).min(text_len);
        while end < text_len && !para.text.is_char_boundary(end) {
            end += 1;
        }
        if end <= pos {
            continue;
        }
        let slice = para.text.get(pos..end).unwrap_or_default();
        let obj_count = if has_objects { slice.chars().filter(|&c| c == OBJ).count() } else { 0 };
        if run.props.del.is_some() {
            for _ in 0..obj_count {
                if let Some(obj) = old_objects.next() {
                    collect_object_story_refs(&obj, own_part, deleted_notes, deleted_boxes);
                }
            }
        } else {
            new_text.push_str(slice);
            for _ in 0..obj_count {
                if let Some(obj) = old_objects.next() {
                    new_objects.push(obj);
                }
            }
            let len = end - pos;
            match new_runs.last_mut() {
                Some(last) if last.props == run.props => last.len += len,
                _ => new_runs.push(wordcraft_doc::para::Run { len, props: run.props }),
            }
        }
        pos = end;
    }
    if pos < text_len {
        let slice = para.text.get(pos..text_len).unwrap_or_default();
        let obj_count = if has_objects { slice.chars().filter(|&c| c == OBJ).count() } else { 0 };
        new_text.push_str(slice);
        for _ in 0..obj_count {
            if let Some(obj) = old_objects.next() {
                new_objects.push(obj);
            }
        }
        let tail_len = text_len - pos;
        match new_runs.last_mut() {
            Some(last) => last.len += tail_len,
            None => new_runs.push(wordcraft_doc::para::Run { len: tail_len, props: para.mark.clone() }),
        }
    }
    new_objects.extend(old_objects);

    if had_text && new_text.is_empty() {
        let revisions = (para.mark.ins, para.mark.del, para.mark.fmt_change.clone());
        let mut mark = first_props.unwrap_or_else(|| para.mark.clone());
        (mark.ins, mark.del, mark.fmt_change) = revisions;
        para.mark = mark;
    }
    para.text = new_text;
    para.runs = new_runs;
    para.objects = new_objects;
    para.touch();
    true
}

/// Absorbs a removed top-level body section break into the nearest surviving section after the
/// current position in document order (stored in `out_rev[next_sect_idx]`, or `last_section`).
fn absorb_into_following_section(
    out_rev: &mut [Arc<Block>],
    next_sect_idx: Option<usize>,
    last_section: &mut Option<&mut wordcraft_doc::section::SectionProps>,
    before: &wordcraft_doc::section::SectionProps,
) {
    if let Some(idx) = next_sect_idx
        && let Some(blk) = out_rev.get_mut(idx)
        && let Block::Para(p) = Arc::make_mut(blk)
        && let Some(sec) = p.section.as_deref_mut()
    {
        sec.absorb(before);
        return;
    }
    if let Some(last) = last_section.as_deref_mut() {
        last.absorb(before);
    }
}

/// Coalesces a maximal chain of consecutive paragraphs `chain[0..n]` where every paragraph before
/// `n - 1` has `mark.del.is_some()` and `chain[n - 1]` is the surviving target paragraph. Each
/// surviving paragraph's text, runs, and objects are copied once rather than repeatedly re-cloned.
fn merge_deleted_mark_chain(
    chain: Vec<Arc<Block>>,
    out_rev: &mut [Arc<Block>],
    next_sect_idx: Option<usize>,
    last_section: &mut Option<&mut wordcraft_doc::section::SectionProps>,
) -> Arc<Block> {
    let tail_idx = chain.len().saturating_sub(1);
    let prefix = chain.get(..tail_idx).unwrap_or_default();
    let removed_sections: Vec<wordcraft_doc::section::SectionProps> = if last_section.is_some() {
        prefix.iter().rev().filter_map(|b| b.as_para().and_then(|p| p.section.as_deref()).cloned()).collect()
    } else {
        Vec::new()
    };
    let first_nonempty = prefix.iter().position(|b| b.as_para().is_some_and(|p| !p.is_empty()));

    let Some(first_idx) = first_nonempty else {
        let mut tail = chain.into_iter().last().unwrap_or_else(|| para_block(Paragraph::new()));
        for sec in &removed_sections {
            if tail.as_para().is_some_and(|p| p.section.is_some()) {
                if let Block::Para(p) = Arc::make_mut(&mut tail)
                    && let Some(dst) = p.section.as_deref_mut()
                {
                    dst.absorb(sec);
                }
            } else {
                absorb_into_following_section(out_rev, next_sect_idx, last_section, sec);
            }
        }
        return tail;
    };

    let (tail_revs, tail_section) =
        chain.get(tail_idx).and_then(|b| b.as_para()).map(|p| ((p.mark.ins, p.mark.del), p.section.clone())).unwrap_or_default();
    let slice = chain.get(first_idx..).unwrap_or_default();
    let total_text: usize = slice.iter().filter_map(|b| b.as_para()).map(|p| p.text.len()).sum();
    let total_runs: usize = slice.iter().filter_map(|b| b.as_para()).map(|p| p.runs.len()).sum();
    let total_objs: usize = slice.iter().filter_map(|b| b.as_para()).map(|p| p.objects.len()).sum();

    let mut iter = chain.into_iter().skip(first_idx);
    let Some(first_blk) = iter.next() else {
        return para_block(Paragraph::new());
    };
    let mut merged = match Arc::try_unwrap(first_blk).unwrap_or_else(|a| (*a).clone()) {
        Block::Para(p) => p,
        other => return Arc::new(other),
    };
    merged.text.reserve(total_text.saturating_sub(merged.text.len()));
    merged.runs.reserve(total_runs.saturating_sub(merged.runs.len()));
    merged.objects.reserve(total_objs.saturating_sub(merged.objects.len()));
    for blk in iter {
        if let Block::Para(p) = Arc::try_unwrap(blk).unwrap_or_else(|a| (*a).clone()) {
            merged.text.push_str(&p.text);
            merged.runs.extend(p.runs);
            merged.objects.extend(p.objects);
        }
    }
    (merged.mark.ins, merged.mark.del) = tail_revs;
    merged.section = tail_section;
    for sec in &removed_sections {
        if let Some(dst) = merged.section.as_deref_mut() {
            dst.absorb(sec);
        } else {
            absorb_into_following_section(out_rev, next_sect_idx, last_section, sec);
        }
    }
    merged.normalize();
    merged.touch();
    para_block(merged)
}

/// Resolves deleted paragraph marks across a single container `blocks` in one linear backward pass,
/// preserving exact trailing-removal, two-table-separator, section-break, and coalesced-join
/// semantics.
fn resolve_container_mark_deletions(blocks: &mut wordcraft_doc::Blocks, mut last_section: Option<&mut wordcraft_doc::section::SectionProps>) {
    let mut old_blocks = std::mem::take(blocks);
    let mut total_paras = old_blocks.iter().filter(|b| b.as_para().is_some()).count();
    let mut out_rev: Vec<Arc<Block>> = Vec::with_capacity(old_blocks.len());
    let mut next_sect_idx: Option<usize> = None;

    while let Some(last) = old_blocks.last() {
        if last.as_table().is_some() {
            if let Some(tbl) = old_blocks.pop() {
                out_rev.push(tbl);
            }
            continue;
        }
        let run_start = old_blocks.iter().rposition(|b| b.as_table().is_some()).map_or(0, |i| i + 1);
        let prev_is_table_before_run = run_start > 0;
        let next_is_table = out_rev.last().is_some_and(|b| b.as_table().is_some());
        let mut run = old_blocks.split_off(run_start);

        // Trailing deleted marks at the end of a paragraph run (before a table or container end).
        while let Some(tail) = run.last() {
            let Some(p) = tail.as_para() else { break };
            if p.mark.del.is_none() {
                break;
            }
            let prev_is_table = run.len() == 1 && prev_is_table_before_run;
            if p.is_empty() && p.section.is_none() && !(prev_is_table && next_is_table) && total_paras > 1 {
                run.pop();
                total_paras -= 1;
                // Mirror `Document::remove_block`: if removing this paragraph leaves a table at
                // the end of the container, emit a plain replacement paragraph immediately so both
                // the container-end invariant (including parts and nested cells) and the running
                // paragraph count for earlier blocks stay exact.
                if out_rev.is_empty() && prev_is_table {
                    out_rev.push(para_block(Paragraph::new()));
                    total_paras += 1;
                } else if out_rev.first().is_some_and(|b| b.as_table().is_some()) {
                    out_rev.insert(0, para_block(Paragraph::new()));
                    next_sect_idx = next_sect_idx.map(|idx| idx + 1);
                    total_paras += 1;
                }
                continue;
            }
            if let Some(blk) = run.last_mut()
                && let Block::Para(pm) = Arc::make_mut(blk)
            {
                pm.mark.del = None;
                pm.touch();
            }
            break;
        }

        // Remaining paragraphs in `run` end with a surviving paragraph (`mark.del.is_none()`).
        // Walk backward in maximal deleted-mark chains and coalesce each chain in one pass.
        while !run.is_empty() {
            let tail_idx = run.len() - 1;
            let mut chain_start = tail_idx;
            while chain_start > 0 && run.get(chain_start - 1).and_then(|b| b.as_para()).is_some_and(|p| p.mark.del.is_some()) {
                chain_start -= 1;
            }
            let surviving = if chain_start == tail_idx {
                run.pop().unwrap_or_else(|| para_block(Paragraph::new()))
            } else {
                total_paras -= tail_idx - chain_start;
                let chain = run.split_off(chain_start);
                merge_deleted_mark_chain(chain, &mut out_rev, next_sect_idx, &mut last_section)
            };
            if last_section.is_some() && surviving.as_para().is_some_and(|p| p.section.is_some()) {
                next_sect_idx = Some(out_rev.len());
            }
            out_rev.push(surviving);
        }
    }

    out_rev.reverse();
    *blocks = out_rev;
}

/// Records, in one iterative postorder pass over `root`, whether each block subtree contains
/// a tracked-deleted run or paragraph mark (the predicate [`block_has_deletions`] computes by
/// walking a whole subtree). Keyed by block address so the mutation pass in
/// [`accept_container_deletions`] can consult the recorded result for each table instead of
/// re-walking that table subtree: nested tables otherwise restart the search at every level.
fn subtree_deletion_map(root: &wordcraft_doc::Blocks) -> std::collections::HashMap<usize, bool> {
    let mut map: std::collections::HashMap<usize, bool> = std::collections::HashMap::new();
    let mut stack: Vec<(&Block, bool)> = root.iter().map(|b| (&**b, false)).collect();
    while let Some((blk, expanded)) = stack.pop() {
        let key = std::ptr::from_ref(blk) as usize;
        if !expanded {
            if map.contains_key(&key) {
                continue;
            }
            stack.push((blk, true));
            if let Block::Table(t) = blk {
                for cell in t.rows.iter().flat_map(|r| r.cells.iter()) {
                    for child in cell.blocks.iter().map(|x| &**x) {
                        if !map.contains_key(&(std::ptr::from_ref(child) as usize)) {
                            stack.push((child, false));
                        }
                    }
                }
            }
            continue;
        }
        let has = match blk {
            Block::Para(p) => p.mark.del.is_some() || p.runs.iter().any(|r| r.props.del.is_some()),
            Block::Table(t) => t
                .rows
                .iter()
                .flat_map(|r| r.cells.iter())
                .flat_map(|c| c.blocks.iter())
                .any(|child| map.get(&(std::ptr::from_ref(&**child) as usize)).copied().unwrap_or(false)),
        };
        map.insert(key, has);
    }
    map
}

/// Accepts pre-existing tracked deletions across `root` and all nested table cells iteratively
/// (without recursion depth caps): compacts deleted runs in one pass per paragraph and coalesces
/// consecutive deleted-mark joins linearly.
fn accept_container_deletions(
    root: &mut wordcraft_doc::Blocks,
    own_part: Option<u32>,
    last_section: Option<&mut wordcraft_doc::section::SectionProps>,
    deleted_notes: &mut std::collections::HashSet<u32>,
    deleted_boxes: &mut std::collections::HashSet<u32>,
) {
    let deletion_map = subtree_deletion_map(root);
    let mut stack: Vec<(&mut wordcraft_doc::Blocks, Option<&mut wordcraft_doc::section::SectionProps>)> = vec![(root, last_section)];
    while let Some((blocks, last_sect)) = stack.pop() {
        let mut any_mark_del = false;
        for b in blocks.iter_mut() {
            if let Block::Para(p) = &**b {
                if p.runs.iter().any(|r| r.props.del.is_some())
                    && let Block::Para(pm) = Arc::make_mut(b)
                {
                    compact_deleted_runs(pm, own_part, deleted_notes, deleted_boxes);
                }
                if b.as_para().is_some_and(|p| p.mark.del.is_some()) {
                    any_mark_del = true;
                }
            }
        }
        if any_mark_del {
            resolve_container_mark_deletions(blocks, last_sect);
        }
        for b in blocks.iter_mut() {
            if b.as_table().is_some()
                && deletion_map.get(&(Arc::as_ptr(b) as usize)).copied().unwrap_or_else(|| block_has_deletions(b))
                && let Block::Table(t) = Arc::make_mut(b)
            {
                for row in &mut t.rows {
                    for cell in &mut row.cells {
                        stack.push((&mut cell.blocks, None));
                    }
                }
            }
        }
    }
}

/// Whether `b` (or any nested table cell within it) contains a tracked-deleted run or paragraph mark.
fn block_has_deletions(b: &Block) -> bool {
    let mut stack = vec![b];
    while let Some(blk) = stack.pop() {
        match blk {
            Block::Para(p) => {
                if p.mark.del.is_some() || p.runs.iter().any(|r| r.props.del.is_some()) {
                    return true;
                }
            }
            Block::Table(t) => {
                for cell in t.rows.iter().flat_map(|r| r.cells.iter()) {
                    stack.extend(cell.blocks.iter().map(|x| &**x));
                }
            }
        }
    }
    false
}

/// Accepts tracked deletions in loose block lists outside stories (such as note separators).
fn accept_loose_block_deletions(
    blocks: &mut wordcraft_doc::Blocks,
    deleted_notes: &mut std::collections::HashSet<u32>,
    deleted_boxes: &mut std::collections::HashSet<u32>,
) {
    for b in blocks.iter_mut() {
        if !block_has_deletions(b) {
            continue;
        }
        let mut stack = vec![Arc::make_mut(b)];
        while let Some(blk) = stack.pop() {
            match blk {
                Block::Para(p) => {
                    let compacted = compact_deleted_runs(p, None, deleted_notes, deleted_boxes);
                    if p.mark.del.take().is_some() && !compacted {
                        p.touch();
                    }
                }
                Block::Table(t) => {
                    for cell in t.rows.iter_mut().flat_map(|r| r.cells.iter_mut()) {
                        stack.extend(cell.blocks.iter_mut().map(Arc::make_mut));
                    }
                }
            }
        }
    }
}

/// Collects all outgoing note and text-box story IDs referenced by `story` (inline anchors and
/// any text-box `body.next` chain link).
fn collect_story_refs(
    doc: &Document,
    story: StoryRef,
    found_notes: &mut std::collections::HashSet<u32>,
    found_boxes: &mut std::collections::HashSet<u32>,
) {
    let own_part = match story {
        StoryRef::Part(id) => Some(id),
        StoryRef::Body => None,
    };
    let Some(blocks) = doc.story(story) else { return };
    for_each_para(blocks, |p| {
        for o in &p.objects {
            collect_object_story_refs(o, own_part, found_notes, found_boxes);
        }
    });
    if let Some(part_id) = own_part
        && let Some(next_id) = doc.parts.get(&part_id).and_then(|p| p.body.next)
        && next_id != part_id
    {
        found_boxes.insert(next_id);
    }
}

/// Removes note and text-box parts whose reference paths were severed by tracked deletions when no
/// surviving root can still reach them, while preserving shared parts and unrelated previously
/// unreferenced parts.
fn prune_deleted_story_parts(doc: &mut Document, deleted_notes: std::collections::HashSet<u32>, deleted_boxes: std::collections::HashSet<u32>) {
    if deleted_notes.is_empty() && deleted_boxes.is_empty() {
        return;
    }
    let is_note = |doc: &Document, id: u32| {
        doc.parts.get(&id).is_some_and(|p| matches!(p.kind, wordcraft_doc::PartKind::Footnote | wordcraft_doc::PartKind::Endnote))
    };
    let is_box = |doc: &Document, id: u32| doc.parts.get(&id).is_some_and(|p| p.kind == wordcraft_doc::PartKind::TextBox);

    // 1. Expand candidate notes/boxes transitively through removed story anchors and text-box
    //    chain links (e.g. a deleted text box holding a footnote reference, nested text box, or
    //    `body.next` chain target).
    let mut candidate_notes: std::collections::HashSet<u32> = deleted_notes.into_iter().filter(|&id| is_note(doc, id)).collect();
    let mut candidate_boxes: std::collections::HashSet<u32> = deleted_boxes.into_iter().filter(|&id| is_box(doc, id)).collect();
    let mut expand_queue: Vec<u32> = candidate_notes.iter().chain(candidate_boxes.iter()).copied().collect();
    while let Some(part_id) = expand_queue.pop() {
        let mut found_notes = std::collections::HashSet::new();
        let mut found_boxes = std::collections::HashSet::new();
        collect_story_refs(doc, StoryRef::Part(part_id), &mut found_notes, &mut found_boxes);
        for nid in found_notes {
            if is_note(doc, nid) && candidate_notes.insert(nid) {
                expand_queue.push(nid);
            }
        }
        for bid in found_boxes {
            if is_box(doc, bid) && candidate_boxes.insert(bid) {
                expand_queue.push(bid);
            }
        }
    }
    if candidate_notes.is_empty() && candidate_boxes.is_empty() {
        return;
    }

    // 2. Compute all parts reachable from surviving roots (Body, Headers, Footers, Comments,
    //    note separators, and non-candidate notes). Unshown text boxes are not roots because
    //    `Document::prune_text_boxes` drops them; reachable text boxes (and their `body.next`
    //    chains) are discovered from live anchors during the BFS below.
    let mut reachable: std::collections::HashSet<u32> = std::collections::HashSet::new();
    let mut bfs_stories: Vec<StoryRef> = vec![StoryRef::Body];
    for (&id, part) in &doc.parts {
        let is_root = match part.kind {
            wordcraft_doc::PartKind::Header | wordcraft_doc::PartKind::Footer | wordcraft_doc::PartKind::Comment => true,
            wordcraft_doc::PartKind::Footnote | wordcraft_doc::PartKind::Endnote => !candidate_notes.contains(&id),
            wordcraft_doc::PartKind::TextBox => false,
        };
        if is_root {
            reachable.insert(id);
            bfs_stories.push(StoryRef::Part(id));
        }
    }
    let mut seed_notes = std::collections::HashSet::new();
    let mut seed_boxes = std::collections::HashSet::new();
    for sep in [&doc.footnote_separators, &doc.endnote_separators] {
        for blocks in [&sep.separator, &sep.continuation_separator, &sep.continuation_notice].into_iter().flatten() {
            for_each_para(blocks, |p| {
                for o in &p.objects {
                    collect_object_story_refs(o, None, &mut seed_notes, &mut seed_boxes);
                }
            });
        }
    }
    for nid in seed_notes {
        if is_note(doc, nid) && reachable.insert(nid) {
            bfs_stories.push(StoryRef::Part(nid));
        }
    }
    for bid in seed_boxes {
        if is_box(doc, bid) && reachable.insert(bid) {
            bfs_stories.push(StoryRef::Part(bid));
        }
    }

    let mut head = 0usize;
    while let Some(story) = bfs_stories.get(head).copied() {
        head += 1;
        let mut found_notes = std::collections::HashSet::new();
        let mut found_boxes = std::collections::HashSet::new();
        collect_story_refs(doc, story, &mut found_notes, &mut found_boxes);
        for nid in found_notes {
            if is_note(doc, nid) && reachable.insert(nid) {
                bfs_stories.push(StoryRef::Part(nid));
            }
        }
        for bid in found_boxes {
            if is_box(doc, bid) && reachable.insert(bid) {
                bfs_stories.push(StoryRef::Part(bid));
            }
        }
    }

    // 3. Drop unreachable candidate notes and text boxes, clearing dangling text-box chain links.
    for id in candidate_notes {
        if !reachable.contains(&id) {
            doc.parts.remove(&id);
        }
    }
    let mut removed_box = false;
    for id in candidate_boxes {
        if !reachable.contains(&id) && doc.parts.remove(&id).is_some() {
            removed_box = true;
        }
    }
    if removed_box {
        let live_ids: std::collections::HashSet<u32> = doc.parts.keys().copied().collect();
        for part in doc.parts.values_mut() {
            if part.body.next.is_some_and(|n| !live_ids.contains(&n)) {
                part.body.next = None;
            }
        }
    }
}

/// Accepts all pre-existing tracked deletions across every story and note separator in `doc`,
/// leaving pre-existing insertions, formatting revisions, and `doc.revisions` indices intact.
///
/// Compare diffs deletion-accepted input text so pre-existing deleted runs never re-enter
/// the comparison output as live text or spurious insertions/deletions.
fn accept_tracked_deletions(doc: &mut Document) {
    let mut deleted_notes = std::collections::HashSet::new();
    let mut deleted_boxes = std::collections::HashSet::new();
    accept_container_deletions(&mut doc.body, None, Some(&mut doc.last_section), &mut deleted_notes, &mut deleted_boxes);
    for (&part_id, part) in &mut doc.parts {
        accept_container_deletions(&mut part.blocks, Some(part_id), None, &mut deleted_notes, &mut deleted_boxes);
    }
    for sep in [&mut doc.footnote_separators, &mut doc.endnote_separators] {
        for blocks in [&mut sep.separator, &mut sep.continuation_separator, &mut sep.continuation_notice].into_iter().flatten() {
            accept_loose_block_deletions(blocks, &mut deleted_notes, &mut deleted_boxes);
        }
    }
    prune_deleted_story_parts(doc, deleted_notes, deleted_boxes);
    doc.prune_text_boxes();
    doc.ensure_nonempty();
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
    preserve_del: Option<u32>,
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
        let adopted = adopt_revised_blocks(doc, revised, raw_media, media_map, &blocks, preserve_del);
        if let Some(part) = doc.parts.get_mut(&new_id) {
            part.blocks = adopted;
        }
    }
    NotePlan { paired: paired_notes, inserted: inserted_notes, deleted: deleted_notes }
}

/// Collects note part IDs referenced by any `NoteRef` in `doc.body` (or in text boxes reachable
/// from reject-surviving anchors) whose run has `ins.is_none()`.
///
/// Under `review.combine`, when a revised-only note's reference carries only a pending deletion
/// (`ins: None, del: Some(_)`), Reject All restores that reference as live; leaving the adopted
/// note story free of `ctx.ins` ensures Reject All restores the note with its text instead of
/// wiping the story empty while leaving a live reference behind.
fn notes_with_reject_surviving_refs(doc: &Document) -> std::collections::HashSet<u32> {
    let mut surviving_notes = std::collections::HashSet::new();
    let mut seen_boxes = std::collections::HashSet::new();
    let mut queue: Vec<Option<u32>> = vec![None];

    let mut head = 0usize;
    while let Some(own_part) = queue.get(head).copied() {
        head += 1;
        let blocks = match own_part {
            None => doc.body.as_slice(),
            Some(bid) => match doc.parts.get(&bid) {
                Some(part) => part.blocks.as_slice(),
                None => continue,
            },
        };
        for_each_para(blocks, |p| {
            if p.objects.is_empty() {
                return;
            }
            let mut runs = p.run_ranges().peekable();
            for ((off, _), obj) in p.text.match_indices(OBJ).zip(p.objects.iter()) {
                while runs.next_if(|(r, _)| r.end <= off).is_some() {}
                let props = runs.peek().filter(|(r, _)| r.contains(&off)).map_or(&p.mark, |(_, c)| *c);
                if props.ins.is_some() {
                    continue;
                }
                let mut found_boxes = std::collections::HashSet::new();
                collect_object_story_refs(obj, own_part, &mut surviving_notes, &mut found_boxes);
                for bid in found_boxes {
                    if doc.parts.get(&bid).is_some_and(|part| part.kind == wordcraft_doc::PartKind::TextBox) && seen_boxes.insert(bid) {
                        queue.push(Some(bid));
                    }
                }
            }
        });
        if let Some(bid) = own_part
            && let Some(next_id) = doc.parts.get(&bid).and_then(|part| part.body.next)
            && next_id != bid
            && doc.parts.get(&next_id).is_some_and(|p| p.kind == wordcraft_doc::PartKind::TextBox)
            && seen_boxes.insert(next_id)
        {
            queue.push(Some(next_id));
        }
    }
    surviving_notes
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
        let rev_blocks = adopt_revised_blocks(doc, revised, raw_media, media_map, &rev_blocks_raw, ctx.preserve_del);
        let note_out = diff_blocks(doc, &orig_blocks, &rev_blocks, ctx, 0);
        if let Some(part) = doc.parts.get_mut(&orig_id) {
            part.blocks = note_out;
        }
    }
    let surviving_notes = if ctx.preserve_del.is_some() && !notes.inserted.is_empty() {
        notes_with_reject_surviving_refs(doc)
    } else {
        std::collections::HashSet::new()
    };
    for &new_id in &notes.inserted {
        if surviving_notes.contains(&new_id) {
            continue;
        }
        if let Some(part) = doc.parts.get_mut(&new_id) {
            part.blocks = part
                .blocks
                .iter()
                .map(|b| {
                    Arc::new(mark_block(b, &|c| {
                        if ctx.preserve_del.is_none() {
                            c.del = None;
                        }
                        c.ins = Some(ctx.ins);
                    }))
                })
                .collect();
        }
    }
    for &orig_id in &notes.deleted {
        if let Some(part) = doc.parts.get_mut(&orig_id) {
            part.blocks = part
                .blocks
                .iter()
                .map(|b| {
                    Arc::new(mark_block(b, &|c| {
                        // An existing deletion is another author's: keep their revision
                        // stamp instead of re-attributing the block to this compare.
                        c.del.get_or_insert(ctx.del);
                    }))
                })
                .collect();
        }
    }
}

/// Clears tracked revision metadata (text and formatting) from `p` while preserving its current
/// visible formatting, normalizing runs if any revision metadata was modified. When `preserve_del`
/// is `Some(del_rev)` (used by `review.combine`), pending deletion marks are remapped to `del_rev`
/// instead of cleared so revised-side deletions survive with a valid destination revision index.
fn strip_para_revisions(p: &mut Paragraph, preserve_del: Option<u32>) {
    let mut changed = false;
    let strip_or_remap_del = |slot: &mut Option<u32>| -> bool {
        match preserve_del {
            Some(del_rev) => {
                if let Some(d) = slot.as_mut()
                    && *d != del_rev
                {
                    *d = del_rev;
                    return true;
                }
                false
            }
            None => slot.take().is_some(),
        }
    };
    for r in &mut p.runs {
        changed |= r.props.ins.take().is_some();
        changed |= strip_or_remap_del(&mut r.props.del);
        changed |= r.props.fmt_change.take().is_some();
    }
    changed |= p.mark.ins.take().is_some();
    changed |= strip_or_remap_del(&mut p.mark.del);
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

/// Whether `b` (or any nested table cell within it) carries tracked revision metadata that
/// [`strip_block_revisions`] would strip or remap under `preserve_del`.
fn block_needs_revision_strip(b: &Block, preserve_del: Option<u32>) -> bool {
    let del_needs_strip = |d: Option<u32>| d.is_some_and(|rev| preserve_del != Some(rev));
    let mut stack = vec![b];
    while let Some(blk) = stack.pop() {
        match blk {
            Block::Para(p) => {
                if p.mark.ins.is_some()
                    || del_needs_strip(p.mark.del)
                    || p.mark.fmt_change.is_some()
                    || p.props.fmt_change.is_some()
                    || p.props.num_change.is_some()
                    || p.section.as_ref().is_some_and(|s| s.fmt_change.is_some())
                    || p.runs.iter().any(|r| r.props.ins.is_some() || del_needs_strip(r.props.del) || r.props.fmt_change.is_some())
                {
                    return true;
                }
            }
            Block::Table(t) => {
                if t.props.fmt_change.is_some() {
                    return true;
                }
                for row in &t.rows {
                    if row.props.fmt_change.is_some() || row.props.exceptions.as_ref().is_some_and(|ex| ex.fmt_change.is_some()) {
                        return true;
                    }
                    for cell in &row.cells {
                        if cell.props.fmt_change.is_some() || cell.props.merge_change.is_some() {
                            return true;
                        }
                        stack.extend(cell.blocks.iter().map(|x| &**x));
                    }
                }
            }
        }
    }
    false
}

/// Clears tracked revision metadata from a block tree so foreign revision indices from `revised`
/// never leak into the comparison result document, preserving deletion marks remapped to
/// `preserve_del` when `Some`.
fn strip_block_revisions(b: &mut Block, preserve_del: Option<u32>) {
    let mut stack = vec![b];
    while let Some(block) = stack.pop() {
        match block {
            Block::Para(p) => strip_para_revisions(p, preserve_del),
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

/// Returns `b` with tracked revision metadata cleared (or deletion marks remapped to
/// `preserve_del`), avoiding a deep clone when nothing needs changing.
fn strip_arc_block_revisions(b: &Arc<Block>, preserve_del: Option<u32>) -> Arc<Block> {
    if !block_needs_revision_strip(b, preserve_del) {
        return b.clone();
    }
    let mut blk = (**b).clone();
    strip_block_revisions(&mut blk, preserve_del);
    Arc::new(blk)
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
fn reachable_text_boxes(
    revised: &Document,
    blocks: &[Arc<Block>],
    preserve_del: Option<u32>,
) -> std::collections::BTreeMap<u32, wordcraft_doc::Part> {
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
            strip_block_revisions(Arc::make_mut(b), preserve_del);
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
    preserve_del: Option<u32>,
) -> Vec<Arc<Block>> {
    let mut frag_blocks: Vec<Block> = blocks.iter().map(|b| (**b).clone()).collect();
    for b in &mut frag_blocks {
        strip_block_revisions(b, preserve_del);
        remap_block_media(b, &mut |k| adopt_media_key(doc, raw_media, media_map, k));
    }
    let mut parts = reachable_text_boxes(revised, blocks, preserve_del);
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

/// Diff two block sequences (the document body, a note story or a table cell's blocks),
/// pairing matching paragraphs and tables recursively and marking unpaired blocks as
/// inserted or deleted. A table present on both sides is diffed cell by cell by
/// [`diff_tables`] when its rows pair up, instead of being replaced whole (#5921).
fn diff_blocks(doc: &mut Document, old: &[Arc<Block>], new: &[Arc<Block>], ctx: &mut DiffCtx<'_>, depth: usize) -> Vec<Arc<Block>> {
    let mut ctx = CompareCtx { doc, inner: ctx };
    let key = |b: &Arc<Block>| match &**b {
        Block::Para(p) => (false, ctx.opts.key(&p.plain_text())),
        // Tables match by their text.
        Block::Table(_) => (true, ctx.opts.key(&block_text(b, depth))),
    };
    let ops = lcs_ops(&old.iter().map(key).collect::<Vec<_>>(), &new.iter().map(key).collect::<Vec<_>>(), ctx.budget);
    let mut out: Vec<Arc<Block>> = Vec::new();
    let (mut i, mut j, mut k) = (0usize, 0usize, 0usize);
    while k < ops.len() {
        match ops.get(k) {
            Some(Op::Same) => {
                let (a, b) = (old.get(i), new.get(j));
                // The revised block, with its source revision indices stripped (a pending
                // deletion kept under Combine) and formatting changes tracked.
                if let (Some(Block::Para(pa)), Some(Block::Para(pb))) = (a.map(|x| &**x), b.map(|x| &**x)) {
                    if !same_objects(&ctx.doc.parts, ctx.opts, pa, pb) {
                        // Same text, but objects (text boxes, pictures…) differ: diffed, so the
                        // original's objects aren't lost.
                        out.push(para_block(ctx.word_diff_para(pa, pb)));
                        ctx.changes = ctx.changes.saturating_add(1);
                        i += 1;
                        j += 1;
                        k += 1;
                        continue;
                    }
                    let mut p = pb.clone();
                    strip_para_revisions(&mut p, ctx.preserve_del);
                    if pa.text == pb.text {
                        restore_orig_para_fmt_changes(pa, &mut p, ctx.orig_revs);
                        if ctx.opts.formatting {
                            let mut pa_clean = if para_has_foreign_revs(pa, ctx.orig_revs) {
                                Cow::Owned(strip_para_revs(pa, ctx.orig_revs))
                            } else {
                                Cow::Borrowed(pa)
                            };
                            // A paragraph mark that merely mirrors the last run's formatting
                            // on one side and is absent on the other (a DOCX round trip drops
                            // it) is not a formatting change.
                            let mark_mirrors = |q: &Paragraph| q.runs.last().is_some_and(|r| r.props.formatting() == q.mark.formatting());
                            if pa_clean.mark.formatting() != p.mark.formatting()
                                && ((mark_mirrors(&pa_clean) && p.mark.formatting() == CharProps::default().formatting())
                                    || (mark_mirrors(&p) && pa_clean.mark.formatting() == CharProps::default().formatting()))
                            {
                                pa_clean.to_mut().mark = p.mark.clone();
                            }
                            let (author, date) = (ctx.author, ctx.date);
                            if crate::cmd::fmt_revisions::compare_formatting(&pa_clean, &mut p, &mut ctx.doc.revisions, author, date) {
                                ctx.changes = ctx.changes.saturating_add(1);
                            }
                            if let (Some(sb), Some(sa)) = (pa.section.as_deref(), p.section.as_deref_mut())
                                && let Some(ch) = preserve_base_fmt(sb, sa, strip_section_props, |s| &s.fmt_change)
                            {
                                sa.fmt_change = Some(ch);
                                p.touch();
                            }
                        }
                        restore_orig_para_marks(pa, &mut p, ctx.orig_revs);
                    } else {
                        // Paired only because case or white-space differences are ignored:
                        // the original's pending marks still apply to the matched text.
                        restore_orig_para_marks_aligned(pa, &mut p, ctx.orig_revs, ctx.opts);
                    }
                    out.push(para_block(p));
                } else if let (Some(ab), Some(bb)) = (a, b)
                    && let (Block::Table(ta), Block::Table(tb)) = (&**ab, &**bb)
                {
                    diff_tables(&mut ctx, &mut out, ab, ta, bb, tb, depth);
                } else if let Some(x) = b {
                    out.push(strip_arc_block_revisions(x, ctx.preserve_del));
                } else if let Some(x) = a {
                    out.push(x.clone());
                }
                i += 1;
                j += 1;
                k += 1;
            }
            Some(_) => {
                // A run of deletions and insertions: changed paragraphs or tables pair up and
                // are diffed in place; the rest are deleted or inserted whole.
                let run = ops.get(k..).unwrap_or_default().iter().take_while(|o| **o != Op::Same).count();
                let dels = ops.get(k..k + run).unwrap_or_default().iter().filter(|o| **o == Op::Del).count();
                let inss = run.saturating_sub(dels);
                for x in 0..dels.max(inss) {
                    let (a, b) = (if x < dels { old.get(i + x) } else { None }, if x < inss { new.get(j + x) } else { None });
                    match (a.map(|x| &**x), b.map(|x| &**x)) {
                        (Some(Block::Para(pa)), Some(Block::Para(pb))) => {
                            out.push(para_block(ctx.word_diff_para(pa, pb)));
                            ctx.changes = ctx.changes.saturating_add(1);
                        }
                        (Some(Block::Table(ta)), Some(Block::Table(tb))) => {
                            if let (Some(ab), Some(bb)) = (a, b) {
                                diff_tables(&mut ctx, &mut out, ab, ta, bb, tb, depth);
                            }
                        }
                        _ => {
                            let mut emitted = false;
                            if let Some(x) = a {
                                if depth >= PARA_WALK_DEPTH && x.as_table().is_some() {
                                    *ctx.table_fallbacks = ctx.table_fallbacks.saturating_add(1);
                                } else {
                                    out.push(Arc::new(mark_block(x, &|c| {
                                        // An existing deletion is another author's: keep their
                                        // revision stamp instead of re-attributing the block.
                                        c.del.get_or_insert(ctx.del);
                                    })));
                                    emitted = true;
                                }
                            }
                            if let Some(x) = b {
                                if depth >= PARA_WALK_DEPTH && x.as_table().is_some() {
                                    out.push(strip_arc_block_revisions(x, ctx.preserve_del));
                                    *ctx.table_fallbacks = ctx.table_fallbacks.saturating_add(1);
                                } else {
                                    let mut blk = (**x).clone();
                                    strip_block_revisions(&mut blk, ctx.preserve_del);
                                    mark_block_mut(&mut blk, &|c| {
                                        if ctx.preserve_del.is_none() {
                                            c.del = None;
                                        }
                                        c.ins = Some(ctx.ins);
                                    });
                                    out.push(Arc::new(blk));
                                    emitted = true;
                                }
                            }
                            if emitted {
                                ctx.changes = ctx.changes.saturating_add(1);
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

/// Strip revision bookkeeping and content-only header/footer slots from section properties for
/// formatting comparison (mirroring `fmt_revisions::strip_section`).
fn strip_section_props(s: &wordcraft_doc::section::SectionProps) -> wordcraft_doc::section::SectionProps {
    wordcraft_doc::section::SectionProps { fmt_change: None, headers: Default::default(), footers: Default::default(), ..s.clone() }
}

/// Returns `base`'s `fmt_change` (preserving its destination revision index) when `out` has no
/// `fmt_change` and both sides have identical visible formatting after `strip`, mirroring the
/// equal-formatting branch of `fmt_revisions::Recorder::change_values`.
fn preserve_base_fmt<T: Clone + PartialEq>(
    base: &T,
    out: &T,
    strip: fn(&T) -> T,
    get: fn(&T) -> &Option<Box<wordcraft_doc::props::PropChange<T>>>,
) -> Option<Box<wordcraft_doc::props::PropChange<T>>> {
    let had = get(base).as_ref()?;
    (get(out).is_none() && strip(base) == strip(out)).then(|| had.clone())
}

/// Strip revision bookkeeping from table properties for formatting comparison.
fn strip_table_props(t: &wordcraft_doc::props::TableProps) -> wordcraft_doc::props::TableProps {
    wordcraft_doc::props::TableProps { fmt_change: None, ..t.clone() }
}

/// Strip revision bookkeeping from row properties (and any nested row table-property exceptions).
fn strip_row_props(r: &wordcraft_doc::props::RowProps) -> wordcraft_doc::props::RowProps {
    wordcraft_doc::props::RowProps { fmt_change: None, exceptions: r.exceptions.as_deref().map(|e| Box::new(strip_table_props(e))), ..r.clone() }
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

/// Appends `len` bytes with `props` to `runs`, extending the last run when its properties match.
fn push_run_segment(runs: &mut Vec<wordcraft_doc::para::Run>, len: usize, props: &CharProps) {
    if let Some(last) = runs.last_mut()
        && last.props == *props
    {
        last.len = last.len.saturating_add(len);
    } else {
        runs.push(wordcraft_doc::para::Run { len, props: props.clone() });
    }
}

/// Find or create the formatting revision entry for `author` and `date`.
fn format_revision(doc: &mut Document, author: &str, date: &str) -> u32 {
    if let Some(i) = doc.revisions.iter().rposition(|r| r.kind == RevisionKind::Format && r.author == author && r.instant() == date) {
        return u32::try_from(i).unwrap_or(u32::MAX);
    }
    doc.revisions.push(crate::cmd::made_revision(RevisionKind::Format, author.to_string(), date.to_string()));
    u32::try_from(doc.revisions.len().saturating_sub(1)).unwrap_or(u32::MAX)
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
/// Restore paragraph-level insertion, deletion and numbering-change marks (`< orig_revs`) from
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

/// Whether `p` carries any formatting revision record (`fmt_change`).
fn para_has_fmt_changes(p: &Paragraph) -> bool {
    p.mark.fmt_change.is_some()
        || p.props.fmt_change.is_some()
        || p.section.as_ref().is_some_and(|s| s.fmt_change.is_some())
        || p.runs.iter().any(|r| r.props.fmt_change.is_some())
}

/// Whether `t` (or any nested table or paragraph inside it) carries any formatting revision record.
fn table_has_fmt_changes(t: &wordcraft_doc::table::Table) -> bool {
    let mut stack = vec![t];
    while let Some(tbl) = stack.pop() {
        if tbl.props.fmt_change.is_some() {
            return true;
        }
        for row in &tbl.rows {
            if row.props.fmt_change.is_some() || row.props.exceptions.as_ref().is_some_and(|ex| ex.fmt_change.is_some()) {
                return true;
            }
            for cell in &row.cells {
                if cell.props.fmt_change.is_some() {
                    return true;
                }
                for blk in &cell.blocks {
                    match &**blk {
                        Block::Para(p) if para_has_fmt_changes(p) => return true,
                        Block::Table(nested) => stack.push(nested),
                        Block::Para(_) => {}
                    }
                }
            }
        }
    }
    false
}

/// Walks `base.runs` and `out.runs` in one pass, returning a complete run list for `out` with
/// matching base `fmt_change` records applied (or `None` if no segment matched).
fn preserve_base_run_fmt_changes(base: &Paragraph, out: &Paragraph) -> Option<Vec<wordcraft_doc::para::Run>> {
    if base.runs.is_empty() || out.runs.is_empty() {
        return None;
    }
    let mut new_runs = Vec::with_capacity(out.runs.len());
    let mut changed = false;
    let mut bi = 0usize;
    let mut bx_start = 0usize;
    let mut y_start = 0usize;
    for out_run in &out.runs {
        let y_end = y_start.saturating_add(out_run.len);
        let mut cursor = y_start;
        while let Some(base_run) = base.runs.get(bi) {
            let bx_end = bx_start.saturating_add(base_run.len);
            if bx_end <= cursor {
                bx_start = bx_end;
                bi += 1;
                continue;
            }
            if bx_start >= y_end {
                break;
            }
            let seg_end = bx_end.min(y_end);
            let seg_len = seg_end - cursor;
            if seg_len > 0 {
                let want = (seg_end <= out.text.len() && out.text.is_char_boundary(cursor) && out.text.is_char_boundary(seg_end))
                    .then(|| preserve_base_fmt(&base_run.props, &out_run.props, CharProps::formatting, |c| &c.fmt_change))
                    .flatten();
                if let Some(want) = want {
                    let mut props = out_run.props.clone();
                    props.fmt_change = Some(want);
                    changed = true;
                    new_runs.push(wordcraft_doc::para::Run { len: seg_len, props });
                } else {
                    push_run_segment(&mut new_runs, seg_len, &out_run.props);
                }
                cursor = seg_end;
            }
            if bx_end <= y_end {
                bx_start = bx_end;
                bi += 1;
            } else {
                break;
            }
        }
        if cursor < y_end {
            push_run_segment(&mut new_runs, y_end - cursor, &out_run.props);
        }
        y_start = y_end;
    }
    changed.then_some(new_runs)
}

/// Preserves base-side formatting revision records on `out` (same text as `base`) at run,
/// paragraph-mark, paragraph, and section levels wherever visible properties match.
fn preserve_base_para_fmt_changes(base: &Paragraph, out: &mut Paragraph) {
    let runs = preserve_base_run_fmt_changes(base, out);
    let mark = preserve_base_fmt(&base.mark, &out.mark, CharProps::formatting, |c| &c.fmt_change);
    let props = preserve_base_fmt(&base.props, &out.props, wordcraft_doc::props::ParaProps::formatting, |p| &p.fmt_change);
    let section = match (base.section.as_deref(), out.section.as_deref()) {
        (Some(sb), Some(sa)) => preserve_base_fmt(sb, sa, strip_section_props, |s| &s.fmt_change),
        _ => None,
    };
    if runs.is_none() && mark.is_none() && props.is_none() && section.is_none() {
        return;
    }
    if let Some(runs) = runs {
        out.runs = runs;
    }
    if let Some(m) = mark {
        out.mark.fmt_change = Some(m);
    }
    if let Some(p) = props {
        out.props.fmt_change = Some(p);
    }
    if let Some(s) = section
        && let Some(sa) = out.section.as_deref_mut()
    {
        sa.fmt_change = Some(s);
    }
    out.normalize();
    out.touch();
}

/// Whether two tables have the same structural shell (grid columns, content controls, row count)
/// so table properties can be compared and rows paired positionally.
fn table_shell_compatible(a: &wordcraft_doc::table::Table, b: &wordcraft_doc::table::Table) -> bool {
    a.grid == b.grid && a.controls == b.controls && a.rows.len() == b.rows.len()
}

/// Whether two table rows have the same structural layout (content controls, leading/trailing grid
/// skips, cell count) so row properties can be compared and cells paired positionally.
fn row_shell_compatible(a: &wordcraft_doc::table::Row, b: &wordcraft_doc::table::Row) -> bool {
    a.controls == b.controls
        && a.props.grid_before == b.props.grid_before
        && a.props.grid_after == b.props.grid_after
        && a.cells.len() == b.cells.len()
}

/// Precomputes, for every `(row, cell)` in `table`, the number of immediately following rows
/// continuing a vertical merge at that cell's `[grid_col..grid_col+span)` in one bottom-up pass.
fn vmerge_continue_counts(table: &wordcraft_doc::table::Table) -> Vec<Vec<usize>> {
    let mut counts = vec![Vec::new(); table.rows.len()];
    let mut next_continuing: Vec<(usize, usize, usize)> = Vec::new();
    let mut curr_continuing: Vec<(usize, usize, usize)> = Vec::new();
    for (row, row_counts) in table.rows.iter().zip(&mut counts).rev() {
        row_counts.reserve(row.cells.len());
        curr_continuing.clear();
        let mut next_idx = 0usize;
        let mut col = row.first_grid();
        for cell in &row.cells {
            let span = cell.span();
            while next_continuing.get(next_idx).is_some_and(|&(ncol, _, _)| ncol < col) {
                next_idx += 1;
            }
            let below = match next_continuing.get(next_idx) {
                Some(&(ncol, nspan, ncount)) if ncol == col && nspan == span => ncount,
                _ => 0,
            };
            row_counts.push(below);
            if cell.props.vmerge == wordcraft_doc::props::VMerge::Continue {
                curr_continuing.push((col, span, below.saturating_add(1)));
            }
            col = col.saturating_add(span);
        }
        std::mem::swap(&mut next_continuing, &mut curr_continuing);
    }
    counts
}

/// Preserves destination-side base `fmt_change` records on a media-identical matched table `out`
/// wherever structure and visible properties match `base`, across table, row (including row
/// exceptions), cell, paragraph, paragraph-mark, run, and nested-table levels.
fn preserve_base_table_fmt_changes(base: &wordcraft_doc::table::Table, out: &mut wordcraft_doc::table::Table) {
    let mut stack = vec![(base, out)];
    while let Some((ta, tb)) = stack.pop() {
        if !table_shell_compatible(ta, tb) {
            continue;
        }
        if let Some(ch) = preserve_base_fmt(&ta.props, &tb.props, strip_table_props, |t| &t.fmt_change) {
            tb.props.fmt_change = Some(ch);
        }
        let vmerge_a = vmerge_continue_counts(ta);
        let vmerge_b = vmerge_continue_counts(tb);
        for ((ra, rb), (va, vb)) in ta.rows.iter().zip(&mut tb.rows).zip(vmerge_a.iter().zip(&vmerge_b)) {
            if !row_shell_compatible(ra, rb) {
                continue;
            }
            if let Some(ch) = preserve_base_fmt(&ra.props, &rb.props, strip_row_props, |r| &r.fmt_change) {
                rb.props.fmt_change = Some(ch);
            }
            if let (Some(ea), Some(eb)) = (ra.props.exceptions.as_deref(), rb.props.exceptions.as_deref_mut())
                && let Some(ch) = preserve_base_fmt(ea, eb, strip_table_props, |t| &t.fmt_change)
            {
                eb.fmt_change = Some(ch);
            }
            let (mut col_a, mut col_b) = (ra.first_grid(), rb.first_grid());
            for ((ca, cb), (&cont_a, &cont_b)) in ra.cells.iter().zip(&mut rb.cells).zip(va.iter().zip(vb)) {
                let (span_a, span_b) = (ca.span(), cb.span());
                let cell_compat = col_a == col_b
                    && ca.controls == cb.controls
                    && span_a == span_b
                    && ca.props.vmerge == cb.props.vmerge
                    && (ca.props.vmerge == wordcraft_doc::props::VMerge::None || cont_a == cont_b);
                col_a = col_a.saturating_add(span_a);
                col_b = col_b.saturating_add(span_b);
                if !cell_compat {
                    continue;
                }
                if let Some(ch) = preserve_base_fmt(&ca.props, &cb.props, strip_cell_props, |c| &c.fmt_change) {
                    cb.props.fmt_change = Some(ch);
                }
                if ca.blocks.len() != cb.blocks.len() {
                    continue;
                }
                for (ba, bb) in ca.blocks.iter().zip(&mut cb.blocks) {
                    match (&**ba, &**bb) {
                        (Block::Para(pa), Block::Para(pb)) if pa.text == pb.text && para_has_fmt_changes(pa) => {
                            if let Block::Para(pb) = Arc::make_mut(bb) {
                                preserve_base_para_fmt_changes(pa, pb);
                            }
                        }
                        (Block::Table(nested_a), Block::Table(nested_b))
                            if table_has_fmt_changes(nested_a) && table_shell_compatible(nested_a, nested_b) =>
                        {
                            if let Block::Table(nested_b) = Arc::make_mut(bb) {
                                stack.push((nested_a, nested_b));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

/// Strip revision bookkeeping and structural merge fields from cell properties.
fn strip_cell_props(c: &wordcraft_doc::props::CellProps) -> wordcraft_doc::props::CellProps {
    wordcraft_doc::props::CellProps { fmt_change: None, span: 0, vmerge: wordcraft_doc::props::VMerge::None, ..c.clone() }
}

/// Compare two paired table blocks: keep equal tables untouched, diff matching-row tables cell by
/// cell via [`table_diff`], and fall back to whole-table replacement when grid, size, nesting
/// depth, row structure or container properties prevent a lossless in-place cell diff.
fn diff_tables(ctx: &mut CompareCtx<'_, '_>, out: &mut Vec<Arc<Block>>, a: &Arc<Block>, ta: &Table, b: &Arc<Block>, tb: &Table, depth: usize) {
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
            out.push(strip_arc_block_revisions(b, ctx.preserve_del));
            *ctx.table_fallbacks = ctx.table_fallbacks.saturating_add(1);
            return;
        }
        out.push(Arc::new(mark_block(a, &|c| {
            c.del.get_or_insert(ctx.del);
        })));
        out.push(Arc::new(mark_inserted_table(b, ctx)));
        ctx.changes += 1;
        return;
    }
    if depth >= PARA_WALK_DEPTH {
        out.push(strip_arc_block_revisions(b, ctx.preserve_del));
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
        out.push(strip_arc_block_revisions(b, ctx.preserve_del));
        ctx.changes += 1;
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
    if ta.rows.len() == tb.rows.len()
        && ta.controls == tb.controls
        && ta.rows.iter().zip(&tb.rows).all(|(ra, rb)| ra.controls == rb.controls)
        && ctx.opts.key(&block_text(a, depth)) == ctx.opts.key(&block_text(b, depth))
    {
        // Same text and row count but a shape the cell diff cannot pair (re-gridded span, vertical-merge or
        // row-offset mismatch): keep the revised table once, preserving matching base format
        // records under the shell guards, instead of a deleted+inserted pair. This matches
        // main's matched-table handling; no new change is counted.
        let mut blk = strip_arc_block_revisions(b, ctx.preserve_del);
        if ctx.opts.formatting
            && table_has_fmt_changes(ta)
            && let Block::Table(t) = Arc::make_mut(&mut blk)
        {
            preserve_base_table_fmt_changes(ta, t);
        }
        out.push(blk);
        return;
    }
    out.push(Arc::new(mark_block(a, &|c| {
        // Preserve an existing deletion from an earlier author instead of overwriting its
        // revision stamp on whole-table fallback.
        c.del.get_or_insert(ctx.del);
    })));
    out.push(Arc::new(mark_inserted_table(b, ctx)));
    ctx.changes += 1;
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
fn same_table_cells_for_media(a: &Table, b: &Table, ctx: &CompareCtx<'_, '_>) -> bool {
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
                    if c.props.merge_change.as_ref().is_some_and(|c| c.rev >= orig_revs) {
                        c.props.merge_change = None;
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

/// Returns `b` with foreign or out-of-bounds revision indices (index >= `orig_revs`) stripped
/// across all supported table depths, sharing the `Arc` unchanged when `b` carries none.
fn clean_block(b: &Arc<Block>, orig_revs: u32) -> Arc<Block> {
    if block_has_foreign_revs(b, orig_revs) { Arc::new(strip_block_revs(b, orig_revs, 0)) } else { b.clone() }
}

/// A revised table inserted whole: source revision indices stripped (a pending deletion kept
/// under Combine, as on `main`), then every run and paragraph mark stamped with the compare's
/// insertion.
fn mark_inserted_table(b: &Block, ctx: &CompareCtx<'_, '_>) -> Block {
    let mut blk = b.clone();
    strip_block_revisions(&mut blk, ctx.preserve_del);
    mark_block_mut(&mut blk, &|c| {
        if ctx.preserve_del.is_none() {
            c.del = None;
        }
        c.ins = Some(ctx.ins);
    });
    blk
}

/// Diff two tables row by row when every row pairs 1-to-1 with matching cell structure and
/// container properties.
///
/// Until `w:trPr` row insertion/deletion marks (`w:ins` / `w:del`) land in the shared DOCX model,
/// added, removed, reordered or structurally reshaped rows return `None` so the caller replaces
/// the table whole rather than emitting row marks that a `.docx` save would drop. Likewise, when
/// table, row or cell properties differ (unless `formatting` is off and no text/structural edit
/// occurred), returns `None` so Reject All can still restore the original properties.
fn table_diff(
    ctx: &mut CompareCtx<'_, '_>,
    ta: &Table,
    tb: &Table,
    depth: usize,
    track_container_fmt: bool,
    allow_width_diff: bool,
) -> Option<Table> {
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

    let before_changes = ctx.changes;
    let before_fallbacks = *ctx.char_fallbacks;
    let before_table_fallbacks = *ctx.table_fallbacks;
    let before_revs = ctx.doc.revisions.len();
    let out_rows: Vec<Row> = pairs.into_iter().map(|(ra, rb)| diff_row(ctx, ra, rb, depth, track_container_fmt)).collect();
    if !track_container_fmt && !props_match && ctx.changes > before_changes {
        ctx.changes = before_changes;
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
        let (author, date) = (ctx.author, ctx.date);
        let fmt_rev = format_revision(ctx.doc, author, date);
        ctx.changes += 1;
        props.fmt_change = wordcraft_doc::props::PropChange::boxed(fmt_rev, norm_table_props(&ta.props));
    }
    Some(Table { props, grid: tb.grid.clone(), rows: out_rows, controls: tb.controls.clone() })
}

/// Diff two shape-matched rows cell by cell, stripping any source `fmt_change` indices from the
/// adopted revised row and cell properties.
fn diff_row(ctx: &mut CompareCtx<'_, '_>, ra: &Row, rb: &Row, depth: usize, track_container_fmt: bool) -> Row {
    let mut cells = Vec::with_capacity(rb.cells.len());
    for (ca, cb) in ra.cells.iter().zip(&rb.cells) {
        let mut cell_props = CellProps {
            fmt_change: None,
            merge_change: cb.props.merge_change.as_ref().filter(|c| c.rev < ctx.orig_revs).cloned(),
            ..cb.props.clone()
        };
        if norm_cell_props(&ca.props) == norm_cell_props(&cb.props) {
            cell_props.fmt_change = ca.props.fmt_change.as_ref().filter(|c| c.rev < ctx.orig_revs).cloned();
        } else if track_container_fmt && !ctx.plain_revised && (ctx.opts.formatting || ca.props.picture != cb.props.picture) {
            let (author, date) = (ctx.author, ctx.date);
            let fmt_rev = format_revision(ctx.doc, author, date);
            ctx.changes += 1;
            cell_props.fmt_change = wordcraft_doc::props::PropChange::boxed(fmt_rev, norm_cell_props(&ca.props));
        }
        cells.push(wordcraft_doc::table::Cell {
            props: cell_props,
            blocks: diff_blocks(ctx.doc, &ca.blocks, &cb.blocks, ctx.inner, depth + 1),
            controls: cb.controls.clone(),
        });
    }
    let mut props = strip_row_props(&rb.props);
    if norm_row_props(&ra.props) == norm_row_props(&rb.props) {
        if let Some(fmt) = ra.props.fmt_change.as_ref().filter(|c| c.rev < ctx.orig_revs) {
            props.fmt_change = Some(fmt.clone());
        }
    } else if track_container_fmt && ctx.opts.formatting && !ctx.plain_revised {
        let (author, date) = (ctx.author, ctx.date);
        let fmt_rev = format_revision(ctx.doc, author, date);
        ctx.changes += 1;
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

/// Normalize `CellProps` across `.docx` twip/percent serialization, ignoring `fmt_change` and
/// `merge_change` (revision indices from two documents are not comparable).
fn norm_cell_props(c: &CellProps) -> CellProps {
    CellProps {
        width: c.width.map(norm_twip),
        width_pct: c.width_pct.map(norm_pct),
        span: c.span.clamp(1, 63),
        margins: c.margins.map(|m| m.map(norm_twip)),
        partial_margins: c.partial_margins.map(|pm| pm.map(|v| v.map(norm_twip))),
        fmt_change: None,
        merge_change: None,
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

/// Updates all text runs and paragraph marks across all nested table cells in `b` iteratively,
/// without recursion or depth truncation.
fn mark_block_mut(b: &mut Block, f: &dyn Fn(&mut CharProps)) {
    let mut todo = vec![b];
    while let Some(blk) = todo.pop() {
        match blk {
            Block::Para(p) => {
                let len = p.len();
                let _ = p.format(0, len, f);
                f(&mut p.mark);
                p.touch();
            }
            Block::Table(t) => {
                for c in t.rows.iter_mut().flat_map(|r| r.cells.iter_mut()) {
                    todo.extend(c.blocks.iter_mut().map(Arc::make_mut));
                }
            }
        }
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
fn mark_block(b: &Block, f: &dyn Fn(&mut CharProps)) -> Block {
    let mut out = b.clone();
    mark_block_mut(&mut out, f);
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

fn emit_tok_runs(p: &mut Paragraph, text: &str, runs: &TokRuns<'_>, map_props: impl Fn(&CharProps) -> CharProps) {
    match runs {
        TokRuns::Single(props) => {
            p.append_text_runs(text, std::iter::once((text.len(), map_props(props))));
        }
        TokRuns::Multi(v) => {
            p.append_text_runs(text, v.iter().map(|&(len, props)| (len, map_props(props))));
        }
    }
}

/// A token of a changed paragraph: a word (or character), or an inline object without text
/// of its own (a text box anchor, a picture, a bookmark…), which is compared and kept whole.
enum Tok<'a> {
    Text { text: Cow<'a, str>, runs: TokRuns<'a> },
    Obj(&'a InlineObject, &'a CharProps),
}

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
    // A field with a visible result compares by what it shows: Word keeps an edited field code
    // that shows the same result as the revised document's, unmarked (#6271). A field without a
    // result (an XE index entry, a TC entry) shows nothing, so its code is all there is to
    // compare: a changed entry stays a tracked change that Reject can undo.
    if let InlineObject::Field { instr, result, .. } = &mut o
        && !result.is_empty()
    {
        instr.clear();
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
            Some(o) if o.plain_text().is_empty() => builder.push_obj(o, props),
            Some(o) => {
                for c in o.plain_text().chars() {
                    builder.push_synthetic_char(c, props);
                }
            }
            None => {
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
    let borrowed = toks.iter().filter(|t| matches!(t, Tok::Text { text: Cow::Borrowed(_), .. })).count();
    let single_run = toks.iter().filter(|t| matches!(t, Tok::Text { runs: TokRuns::Single(_), .. })).count();
    (toks.len(), borrowed, single_run, std::mem::size_of::<Tok<'_>>())
}

/// The unstripped properties of a token's first source run.
fn tok_source_props<'a>(t: Option<&Tok<'a>>) -> Option<&'a CharProps> {
    match t? {
        Tok::Text { runs, .. } => runs.first_props(),
        Tok::Obj(_, props) => Some(props),
    }
}

fn tok_props(t: Option<&Tok<'_>>, fallback: &CharProps) -> CharProps {
    let c = match t {
        Some(Tok::Text { runs, .. }) => runs.first_props().unwrap_or(fallback),
        Some(Tok::Obj(_, props)) => props,
        None => {
            log::warn!("compare: a token range lookup missed; `tokens` and `lcs_ops` are out of step");
            fallback
        }
    };
    CharProps { ins: None, del: None, fmt_change: None, ..c.clone() }
}

/// Returns the normalized key string and a mapping from each character in the key
/// to its corresponding source byte offset in `s`.
fn key_with_offsets(s: &str, opts: &CompareOptions) -> (String, Vec<usize>) {
    let mut key = String::new();
    let mut offsets = Vec::new();
    let push_word = |key: &mut String, offsets: &mut Vec<usize>, word: &str, base: usize| {
        if opts.case {
            for (b_off, c) in word.char_indices() {
                key.push(c);
                offsets.push(base.saturating_add(b_off));
            }
        } else {
            let w_lc = word.to_lowercase();
            let mut lc_chars = w_lc.chars();
            for (b_off, c) in word.char_indices() {
                for _ in 0..c.to_lowercase().count() {
                    if let Some(lc) = lc_chars.next() {
                        key.push(lc);
                        offsets.push(base.saturating_add(b_off));
                    }
                }
            }
        }
    };

    if opts.white_space {
        push_word(&mut key, &mut offsets, s, 0);
    } else {
        let (mut in_ws, mut word_start, mut ws_start, mut words) = (true, 0, 0, Vec::new());
        for (b_idx, c) in s.char_indices() {
            if c.is_whitespace() {
                if !in_ws {
                    words.push((word_start, b_idx, ws_start));
                    in_ws = true;
                    ws_start = b_idx;
                }
            } else if in_ws {
                word_start = b_idx;
                in_ws = false;
            }
        }
        if !in_ws {
            words.push((word_start, s.len(), ws_start));
        }
        for (i, &(wb_start, wb_end, prev_ws)) in words.iter().enumerate() {
            if i > 0 {
                key.push(' ');
                offsets.push(prev_ws);
            }
            push_word(&mut key, &mut offsets, s.get(wb_start..wb_end).unwrap_or_default(), wb_start);
        }
    }
    offsets.push(s.len());
    (key, offsets)
}

/// Maps each character in whitespace span `a_span` onto the corresponding character offset in
/// `b_span` (clamped to `b_end`), filling every byte of each `a_span` character in one linear pass.
fn map_ws_span(out: &mut [usize], a_span: &str, b_span: &str, b_base: usize, b_end: usize) {
    let mut b_chars = b_span.char_indices().map(|(i, _)| b_base + i);
    for (i, ch) in a_span.char_indices() {
        let mapped = b_chars.next().unwrap_or(b_end);
        let end = (i + ch.len_utf8()).min(out.len());
        out[i..end].fill(mapped);
    }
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
    let mut out = vec![0; a.len() + 1];
    let mut k = 0;
    for (byte_a, slot) in out.iter_mut().enumerate() {
        while k < offsets_a.len() && offsets_a[k] < byte_a {
            k += 1;
        }
        *slot = offsets_b.get(k).copied().unwrap_or(b.len()).min(b.len());
    }
    if !opts.white_space {
        // Leading whitespace that `whiteSpace: false` drops from the key has no key offsets of its
        // own, so it maps character by character onto the other side's leading whitespace.
        let lead_a = a.len() - a.trim_start().len();
        let lead_b = b.len() - b.trim_start().len();
        if let (Some(a_lead), Some(b_lead)) = (a.get(..lead_a), b.get(..lead_b)) {
            map_ws_span(&mut out[..lead_a], a_lead, b_lead, 0, lead_b);
        }
        // Trailing whitespace that `whiteSpace: false` drops from the key maps character by
        // character onto the other side's trailing whitespace instead of clamping to `b.len()`.
        let trail_a = a.trim_end().len();
        let trail_b = b.trim_end().len();
        if trail_a >= lead_a
            && let (Some(a_trail), Some(b_trail)) = (a.get(trail_a..), b.get(trail_b..))
        {
            map_ws_span(&mut out[trail_a..a.len()], a_trail, b_trail, trail_b, b.len());
        }
        // A run of interior white space that the key collapsed to one space maps character by
        // character into the other side's run, not onto the following letter.
        for (idx, ch) in key_a.chars().enumerate() {
            if ch != ' ' {
                continue;
            }
            if let (Some(&ws_a), Some(&next_a), Some(&ws_b), Some(&next_b)) =
                (offsets_a.get(idx), offsets_a.get(idx + 1), offsets_b.get(idx), offsets_b.get(idx + 1))
            {
                let next_a = next_a.min(a.len());
                let next_b = next_b.min(b.len());
                if let (Some(a_ws), Some(b_ws)) = (a.get(ws_a..next_a), b.get(ws_b..next_b)) {
                    map_ws_span(&mut out[ws_a..next_a], a_ws, b_ws, ws_b, next_b);
                }
            }
        }
    }
    out
}

/// The `(byte_len, props)` runs of a token as a slice-friendly list.
fn tok_run_list<'a>(text: &str, runs: &TokRuns<'a>) -> Vec<(usize, &'a CharProps)> {
    match runs {
        TokRuns::Single(p) => vec![(text.len(), *p)],
        TokRuns::Multi(v) => v.to_vec(),
    }
}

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

fn strip_char_props(c: &CharProps) -> CharProps {
    CharProps { ins: None, del: None, fmt_change: None, ..c.clone() }
}

/// Emits an equal token (as compared) whose runs differ on either side: the revised text split at
/// every run boundary of either side (original boundaries mapped through case folding and
/// whitespace normalization), each slice with the revised run's formatting.
#[allow(clippy::too_many_arguments)]
fn emit_same_multi(
    doc: &mut Document,
    ctx: &mut DiffCtx<'_>,
    p: &mut Paragraph,
    (text_a, runs_a): (&str, &[(usize, &CharProps)]),
    (text_b, runs_b): (&str, &[(usize, &CharProps)]),
    (fallback, fallback_b): (&CharProps, &CharProps),
    mode: Option<RevisedDel>,
) {
    let plain_revised = ctx.plain_revised;
    let map_a_to_b = map_byte_offsets(text_a, text_b, ctx.opts);
    let map_b_to_a = map_byte_offsets(text_b, text_a, ctx.opts);
    let mut splits = Vec::with_capacity(runs_a.len() + runs_b.len() + 2);
    splits.extend([0, text_b.len()]);
    let mut off_b = 0;
    for &(len, _) in runs_b {
        off_b += len;
        if off_b < text_b.len() && text_b.is_char_boundary(off_b) {
            splits.push(off_b);
        }
    }
    let mut off_a = 0;
    for &(len, _) in runs_a {
        off_a += len;
        if off_a < text_a.len() {
            let b_split = map_a_to_b.get(off_a).copied().unwrap_or(text_b.len());
            if b_split < text_b.len() && text_b.is_char_boundary(b_split) {
                splits.push(b_split);
            }
        }
    }
    splits.sort_unstable();
    splits.dedup();
    let (mut idx_a, mut acc_a, mut idx_b, mut acc_b) = (0, 0, 0, 0);
    let mut slices = Vec::with_capacity(splits.len());
    for w in splits.windows(2) {
        let (b0, b1) = (w[0], w[1]);
        let slice = text_b.get(b0..b1).unwrap_or("");
        if slice.is_empty() {
            continue;
        }
        let a0 = map_b_to_a.get(b0).copied().unwrap_or(0);
        let old_props = strip_char_props(advance_run(runs_a, &mut idx_a, &mut acc_a, a0, fallback));
        let props = if plain_revised {
            old_props
        } else {
            let src = advance_run(runs_b, &mut idx_b, &mut acc_b, b0, fallback_b);
            let mut p_b = strip_char_props(src);
            p_b.fmt_change = fmt_prop_change(doc, ctx, old_props.formatting(), &p_b.formatting());
            match mode {
                Some(mode) => revised_seg_props(&p_b, src, mode),
                None => p_b,
            }
        };
        slices.push((slice, props));
    }
    let mut text = String::with_capacity(text_b.len());
    let mut runs = Vec::with_capacity(slices.len());
    for (s, props) in slices {
        text.push_str(s);
        runs.push((s.len(), props));
    }
    p.append_text_runs(&text, runs);
}

/// Append plain text (dropping any `OBJ` sentinel) at the end of `p` in O(1) amortized time;
/// callers normalize and touch `p` once after all appends finish.
fn append_text_segment(p: &mut Paragraph, s: &str, props: &CharProps) {
    let clean: std::borrow::Cow<'_, str> = if s.contains(OBJ) { s.chars().filter(|c| *c != OBJ).collect::<String>().into() } else { s.into() };
    if clean.is_empty() {
        return;
    }
    p.text.push_str(&clean);
    push_run_segment(&mut p.runs, clean.len(), props);
}

/// Append an inline object at the end of `p` in O(1) amortized time; callers normalize and touch
/// `p` once after all appends finish.
fn append_object_segment(p: &mut Paragraph, obj: InlineObject, props: &CharProps) {
    p.text.push(OBJ);
    p.objects.push(obj);
    push_run_segment(&mut p.runs, OBJ.len_utf8(), props);
}

/// Add a token at the end of `p` with `props`.
fn put(p: &mut Paragraph, t: Option<&Tok<'_>>, props: &CharProps) {
    match t {
        Some(Tok::Text { text, .. }) => append_text_segment(p, text, props),
        Some(Tok::Obj(o, _)) => append_object_segment(p, (*o).clone(), props),
        None => {}
    }
}

/// How [`word_diff`] maps revised-side pending deletions under `review.combine`.
#[derive(Clone, Copy)]
struct RevisedDel {
    /// Destination revision index for remapped pending deletions.
    del: u32,
    /// Whether pending-deleted revised segments retain `props.ins`: `false` for pure insertions
    /// (keeping matched-paragraph pending deletions as pure deletes), and `true` inside a
    /// replacement hunk paired with `Op::Del` (so Reject All drops the revised copy instead of
    /// restoring both the deleted original span and the pending-deleted revised segment).
    keep_ins: bool,
}

/// Segment properties for a revised run under `review.combine`: a pending-deleted revised run keeps
/// its deletion index and either clears `word_diff`'s insertion index (pure insertion) or retains
/// it (replacement hunk paired with `Op::Del`).
fn revised_seg_props(props: &CharProps, src: &CharProps, mode: RevisedDel) -> CharProps {
    if src.del.is_some() {
        CharProps { ins: if mode.keep_ins { props.ins } else { None }, del: Some(mode.del), ..props.clone() }
    } else {
        CharProps { del: None, ..props.clone() }
    }
}

fn tok_key<'a>(t: &'a Tok<'_>, parts: &BTreeMap<u32, wordcraft_doc::Part>, opts: &CompareOptions) -> Key<'a> {
    match t {
        Tok::Text { text, .. } => Key::Text(if opts.case && opts.white_space { Cow::Borrowed(text.as_ref()) } else { Cow::Owned(opts.key(text)) }),
        Tok::Obj(o, _) => obj_key(parts, o),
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
    let revised_preserve_del = (!plain_revised).then_some(ctx.preserve_del).flatten();
    let (ta, tb) = (tokens(a, chars), tokens(b, chars));
    let (ka, kb): (Vec<_>, Vec<_>) =
        { (ta.iter().map(|t| tok_key(t, &doc.parts, ctx.opts)).collect(), tb.iter().map(|t| tok_key(t, &doc.parts, ctx.opts)).collect()) };
    let ops = lcs_ops(&ka, &kb, ctx.budget);
    // Only at character granularity: a matched whole word almost never happens by coincidence,
    // but a matched single character very often does (digits, punctuation), so only there does
    // a short interior match need folding back into its surrounding edit.
    let ops = if chars { collapse_noise_matches(&ops) } else { ops };
    let mut p = Paragraph::new();
    // The revised paragraph's properties are used with its revision bookkeeping stripped, like runs
    // (`tok_props`) and the mark, because `fmt_change`/`num_change` are indices into the revised
    // document's own revision table and are meaningless in the result document. A plain-text
    // revised side, which carries no paragraph properties of its own, falls back to the original's,
    // stripped the same way, so pre-existing revision state never leaks into the rebuilt paragraph.
    p.props = if plain_revised && b.props.is_empty() { a.props.formatting() } else { b.props.formatting() };
    p.props.fmt_change = fmt_prop_change(doc, ctx, a.props.formatting(), &p.props);
    // The paragraph mark (the formatting typing into the paragraph's end would get) is the revised
    // paragraph's when it comes from a document, and the original's when the revised side is plain
    // text and has no mark of its own. Foreign revision bookkeeping (`ins`, `del`, `fmt_change`)
    // is cleared, except under Combine where a revised pending deletion is remapped onto
    // `revised_preserve_del`.
    p.mark = if plain_revised {
        CharProps { ins: None, del: None, fmt_change: None, ..a.mark.clone() }
    } else {
        CharProps { ins: None, del: b.mark.del.and(revised_preserve_del), fmt_change: None, ..b.mark.clone() }
    };
    p.mark.fmt_change = fmt_prop_change(doc, ctx, a.mark.formatting(), &p.mark.formatting());
    let fallback = a.runs.first().map(|r| CharProps { ins: None, del: None, fmt_change: None, ..r.props.clone() }).unwrap_or_default();
    let fallback_b = b.runs.first().map(|r| CharProps { ins: None, del: None, fmt_change: None, ..r.props.clone() }).unwrap_or_default();
    let (mut i, mut j, mut k) = (0usize, 0usize, 0usize);
    while let Some(&first) = ops.get(k) {
        if first == Op::Same {
            let mode = revised_preserve_del.map(|del| RevisedDel { del, keep_ins: false });
            if let (Some(Tok::Text { text: text_a, runs: runs_a }), Some(Tok::Text { text: text_b, runs: runs_b })) = (ta.get(i), tb.get(j))
                && (matches!(runs_a, TokRuns::Multi(_)) || matches!(runs_b, TokRuns::Multi(_)))
            {
                let (list_a, list_b) = (tok_run_list(text_a, runs_a), tok_run_list(text_b, runs_b));
                emit_same_multi(doc, ctx, &mut p, (text_a, &list_a), (text_b, &list_b), (&fallback, &fallback_b), mode);
            } else {
                // Equal as compared (perhaps up to case or spacing): the revised text, but the
                // formatting of the run it stands for. For a document revised side that is the
                // revised run, as issue #3749 prescribes ("Copy unchanged tokens from the revised
                // paragraph with their own properties"), recording a formatting revision when
                // `ctx.opts.formatting` is enabled so Reject All restores the original formatting;
                // a plain-text revised side has no runs to speak of, so the original run's
                // formatting is kept instead.
                let old_props = tok_props(ta.get(i), &fallback);
                let props = if plain_revised {
                    old_props
                } else {
                    let mut p_b = tok_props(tb.get(j), &fallback_b);
                    p_b.fmt_change = fmt_prop_change(doc, ctx, old_props.formatting(), &p_b.formatting());
                    match (mode, tok_source_props(tb.get(j))) {
                        (Some(mode), Some(src)) => revised_seg_props(&p_b, src, mode),
                        _ => p_b,
                    }
                };
                put(&mut p, tb.get(j), &props);
            }
            i += 1;
            j += 1;
            k += 1;
            continue;
        }
        let run = ops.get(k..).unwrap_or_default();
        let hunk = run.get(..run.iter().take_while(|o| **o != Op::Same).count()).unwrap_or_default();
        let ins_mode = revised_preserve_del.map(|del| RevisedDel { del, keep_ins: hunk.contains(&Op::Del) });
        for op in hunk {
            match op {
                Op::Del => {
                    if let Some(Tok::Text { text, runs }) = ta.get(i) {
                        emit_tok_runs(&mut p, text, runs, |props_a| CharProps { ins: None, del: Some(ctx.del), fmt_change: None, ..props_a.clone() });
                    } else {
                        let props = tok_props(ta.get(i), &fallback);
                        put(&mut p, ta.get(i), &CharProps { del: Some(ctx.del), ..props });
                    }
                    i += 1;
                }
                Op::Ins => {
                    let inserted = |src: &CharProps| {
                        let props = CharProps { ins: Some(ctx.ins), del: None, fmt_change: None, ..src.clone() };
                        match ins_mode {
                            Some(mode) => revised_seg_props(&props, src, mode),
                            None => props,
                        }
                    };
                    if let Some(Tok::Text { text, runs }) = tb.get(j) {
                        emit_tok_runs(&mut p, text, runs, inserted);
                    } else {
                        let props = match tok_source_props(tb.get(j)) {
                            Some(src) => inserted(src),
                            None => CharProps { ins: Some(ctx.ins), ..tok_props(tb.get(j), &fallback_b) },
                        };
                        put(&mut p, tb.get(j), &props);
                    }
                    j += 1;
                }
                Op::Same => {}
            }
        }
        k += hunk.len();
    }
    p.normalize();
    p.touch();
    p
}

#[cfg(test)]
pub(super) fn diff_tables_for_test(ta: &Table, tb: &Table, mut budget: u64, formatting: bool) -> (Vec<Arc<Block>>, usize, usize, Vec<RevisionKind>) {
    let mut doc = Document::new();
    doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Insert, "Reviewer", "2026-11-24T00:00:00Z"));
    doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Reviewer", "2026-11-24T00:00:00Z"));
    let opts = CompareOptions { case: true, white_space: true, formatting, characters: false, word_level_explicit: false };
    let mut char_fallbacks = 0usize;
    let mut table_fallbacks = 0usize;
    let a = Arc::new(Block::Table(ta.clone()));
    let b = Arc::new(Block::Table(tb.clone()));
    let mut out = Vec::new();
    let mut inner = DiffCtx {
        ins: 0,
        del: 1,
        preserve_del: None,
        orig_revs: 0,
        opts: &opts,
        author: "Reviewer",
        date: "2026-11-24T00:00:00Z",
        budget: &mut budget,
        char_fallbacks: &mut char_fallbacks,
        table_fallbacks: &mut table_fallbacks,
        changes: 0,
        plain_revised: false,
    };
    let changes = {
        let mut ctx = CompareCtx { doc: &mut doc, inner: &mut inner };
        diff_tables(&mut ctx, &mut out, &a, ta, &b, tb, 0);
        ctx.changes
    };
    let revs = doc.revisions.iter().map(|r| r.kind).collect();
    (out, changes, table_fallbacks, revs)
}

#[cfg(test)]
pub(super) fn diff_tables_with_budget(ta: &Table, tb: &Table, budget: u64) -> (Vec<Arc<Block>>, usize) {
    let (out, changes, _, _) = diff_tables_for_test(ta, tb, budget, true);
    (out, changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_leading_whitespace_maps_onto_the_other_sides_whitespace() {
        let opts = CompareOptions { case: true, white_space: false, formatting: true, characters: false, word_level_explicit: false };
        // An interior byte of the original's leading white space lands inside the revised side's
        // leading white space, not on its first retained character.
        let m = map_byte_offsets("   foo", "  foo", &opts);
        assert!(m[1] < 2, "interior leading space mapped past the revised white space: {m:?}");
        assert_eq!(m[3], 2, "first retained character still maps to the first retained character");
        // Text without leading white space keeps the normalized mapping at offset zero.
        assert_eq!(map_byte_offsets("foo", "  foo", &opts)[0], 2);
    }

    #[test]
    fn dropped_trailing_whitespace_maps_onto_the_other_sides_whitespace() {
        let opts = CompareOptions { case: false, white_space: false, formatting: true, characters: false, word_level_explicit: false };
        // Trailing whitespace dropped by `whiteSpace: false` maps character by character onto the
        // other side's trailing whitespace instead of clamping to `b.len()`.
        let m = map_byte_offsets("FOO\t ", "foo\t ", &opts);
        assert_eq!(m[3], 3, "trailing tab maps to original tab");
        assert_eq!(m[4], 4, "trailing space maps to original space");
        assert_eq!(m[5], 5, "end sentinel remains at b.len()");

        // Extra trailing whitespace clamps to `b.len()`, while multi-byte trailing whitespace maps
        // character by character.
        let m = map_byte_offsets("FOO\u{2003}\u{2003}", "foo\u{2003}", &opts);
        assert_eq!(m[3], 3);
        assert_eq!(m[6], 6);
        assert_eq!(m[9], 6);
    }

    #[test]
    fn collapsed_interior_whitespace_maps_inside_the_other_sides_whitespace() {
        let opts = CompareOptions { case: false, white_space: false, formatting: true, characters: false, word_level_explicit: false };
        // The second tab of the original lands on the revised side's second tab, not on "b",
        // so Reject restores that tab's own formatting.
        let m = map_byte_offsets("a\t\tb", "A\t\tB", &opts);
        assert!(m[2] > m[1] && m[2] < m[3], "second tab mapped outside the revised white space: {m:?}");
        assert_eq!(m[3], 3, "the following letter still maps to its own start");

        // Extra interior whitespace on the original clamps to the start of the following letter,
        // while multi-byte whitespace maps character by character.
        let m = map_byte_offsets("a\u{2003}\u{2003}\u{2003}b", "A\u{2003}B", &opts);
        assert_eq!(m[1], 1);
        assert_eq!(m[4], 4);
        assert_eq!(m[7], 4);
        assert_eq!(m[10], 4);

        // Long whitespace spans map linearly without quadratic prefix rescanning.
        let n = 10_000;
        let tabs = "\t".repeat(n);
        let a = format!("a{tabs}b");
        let b = format!("A{tabs}B");
        let m = map_byte_offsets(&a, &b, &opts);
        assert_eq!(m[1], 1);
        assert_eq!(m[1 + n / 2], 1 + n / 2);
        assert_eq!(m[1 + n], 1 + n);
    }
}
