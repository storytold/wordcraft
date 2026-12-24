use std::collections::BTreeMap;

use super::{
    Arc, Block, CharProps, CmdError, CmdResult, Document, InlineObject, Paragraph, RevisionKind, Selection, Session, StoryRef, Value, json, p,
    para_block,
};
use wordcraft_doc::para::OBJ;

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

    /// Computes the boundary-whitespace state for a text token touching a Ruby object when
    /// `white_space` is ignored. A single leading or trailing space is recorded where that edge
    /// touches a Ruby boundary and separates non-whitespace text on both sides of the boundary,
    /// along with whether the immediately adjacent element across that Ruby boundary also carries
    /// interior whitespace so redundant spaces spanning the boundary can collapse during matching.
    fn text_boundary_ws(&self, text: &str, core: &str, boundary: TextRubyBoundary) -> BoundaryWs {
        if self.white_space || (!boundary.ruby_left && !boundary.ruby_right) {
            return BoundaryWs::default();
        }
        if core.is_empty() {
            return BoundaryWs {
                ws_only: !text.is_empty() && boundary.before_non_ws && boundary.after_non_ws,
                adj_before: boundary.ruby_left && boundary.adj_ws_before,
                adj_after: boundary.ruby_right && boundary.adj_ws_after,
                ..BoundaryWs::default()
            };
        }
        BoundaryWs {
            lead: boundary.ruby_left && boundary.before_non_ws && text.chars().next().is_some_and(char::is_whitespace),
            trail: boundary.ruby_right && boundary.after_non_ws && text.chars().next_back().is_some_and(char::is_whitespace),
            ws_only: false,
            adj_before: boundary.ruby_left && boundary.adj_ws_before,
            adj_after: boundary.ruby_right && boundary.adj_ws_after,
        }
    }

    /// Computes the boundary-whitespace state for a Ruby object's base text (both edges of the
    /// base sit on the Ruby boundary).
    fn ruby_base_ws(&self, base: &str, core: &str, boundary: RubyBoundary) -> BoundaryWs {
        self.text_boundary_ws(
            base,
            core,
            TextRubyBoundary {
                before_non_ws: boundary.before,
                after_non_ws: boundary.after,
                ruby_left: true,
                ruby_right: true,
                adj_ws_before: boundary.adj_ws_before,
                adj_ws_after: boundary.adj_ws_after,
            },
        )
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
    /// Cumulative retained run-formatting bytes charged during this compare (see
    /// [`MAX_COMPARE_FMT_BYTES`]).
    fmt_bytes: usize,
    char_fallbacks: &'a mut usize,
    table_fallbacks: &'a mut usize,
    changes: usize,
    plain_revised: bool,
    /// The document's formatting-revision index for this compare's author/date, once materialized.
    fmt_rev: Option<u32>,
    /// The result of the one-time lookup for the compare's formatting revision. `Some(None)` is
    /// a cached miss; its prospective index is the current revision-table length.
    fmt_candidate: Option<Option<u32>>,
}

impl DiffCtx<'_> {
    /// Preflights and charges `bytes` of newly retained run-formatting payload against
    /// [`MAX_COMPARE_FMT_BYTES`], returning an explicit compare failure before an oversized
    /// result is materialized.
    fn charge_fmt_bytes(&mut self, bytes: usize) -> Result<(), CmdError> {
        let next = self.fmt_bytes.saturating_add(bytes);
        if next > MAX_COMPARE_FMT_BYTES {
            return Err(CmdError::Failed(format!("compare: retained formatting payload exceeds limit of {MAX_COMPARE_FMT_BYTES} bytes")));
        }
        self.fmt_bytes = next;
        Ok(())
    }
}

/// Changed paragraphs longer than this (in characters) are compared word by word even at
/// character level, so the comparison table stays small.
const MAX_CHAR_DIFF: usize = 2000;

/// Cumulative retained run-formatting bytes allowed across one compare operation.
///
/// Pairing one large-property run (for example a long font name, style id, or hyperlink) with
/// many alternating runs on the other side can amplify a linear input into quadratic retained
/// formatting bytes across output runs and `PropChange<CharProps>` records in either direction.
/// Charging each distinct output run's copied formatting payload before cloning bounds retained
/// memory and serialized output size without silently dropping transitions.
pub(super) const MAX_COMPARE_FMT_BYTES: usize = 4 << 20;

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
            strip_block_revisions(b);
            remap_block_media(b, &mut |k| adopt_media_key(&mut s.doc, &mut raw_media, &mut media_map, k));
        }
        for part in frag.parts.values_mut() {
            for b in &mut part.blocks {
                let block = Arc::make_mut(b);
                strip_block_revisions(block);
                remap_block_media(block, &mut |k| adopt_media_key(&mut s.doc, &mut raw_media, &mut media_map, k));
            }
        }
        // The revised document's text boxes get stories of their own in the result, so its
        // boxes never show a story of the original's (or none at all).
        s.doc.adopt_fragment(&frag).into_iter().map(Arc::new).collect()
    } else {
        for b in &mut revised.body {
            let block = Arc::make_mut(b);
            strip_block_revisions(block);
            remap_block_media(block, &mut |k| adopt_media_key(&mut s.doc, &mut raw_media, &mut media_map, k));
        }
        std::mem::take(&mut revised.body)
    };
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
            fmt_bytes: 0,
            char_fallbacks: &mut char_fallbacks,
            table_fallbacks: &mut table_fallbacks,
            changes: 0,
            plain_revised,
            fmt_rev: None,
            fmt_candidate: None,
        };
        let out = diff_blocks(&mut s.doc, &old, &new, &mut ctx, 0)?;
        if compare_notes {
            diff_notes(&mut s.doc, &revised, &mut raw_media, &mut media_map, &notes, &mut ctx)?;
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
) -> Result<(), CmdError> {
    for &(orig_id, rev_id) in &notes.paired {
        let orig_blocks = doc.parts.get(&orig_id).map(|p| p.blocks.clone()).unwrap_or_default();
        let rev_blocks_raw = revised.parts.get(&rev_id).map(|p| p.blocks.clone()).unwrap_or_default();
        let rev_blocks = adopt_revised_blocks(doc, revised, raw_media, media_map, &rev_blocks_raw);
        let note_out = diff_blocks(doc, &orig_blocks, &rev_blocks, ctx, 0)?;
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

/// Clears source revision metadata (`ins`, `del`, `fmt_change`) from character properties while
/// preserving current formatting, returning whether any slot was cleared.
fn strip_char_revisions(c: &mut CharProps) -> bool {
    let mut changed = false;
    if c.ins.take().is_some() {
        changed = true;
    }
    if c.del.take().is_some() {
        changed = true;
    }
    if c.fmt_change.take().is_some() {
        changed = true;
    }
    changed
}

/// Clears source revision metadata from a content control's typed `run_props` and verbatim OOXML
/// `rpr_xml` / `end_pr_xml` fragments while preserving current formatting.
///
/// When a property bag is emptied by stripping (or when `canonicalize` is true for equality
/// comparison), the empty bag is removed (`run_props = None`, empty XML wrappers cleared) so
/// identical visible controls compare equal regardless of source revision history.
fn strip_control_revisions(ctl: &mut wordcraft_doc::control::ContentControl, canonicalize: bool) -> bool {
    let mut changed = false;
    let (cleaned_rpr, rpr_changed) = wordcraft_docx::clean_control_xml(&ctl.rpr_xml, canonicalize);
    if rpr_changed {
        ctl.rpr_xml = cleaned_rpr;
        changed = true;
    }
    let (cleaned_end, end_changed) = wordcraft_docx::clean_control_xml(&ctl.end_pr_xml, canonicalize);
    if end_changed {
        ctl.end_pr_xml = cleaned_end;
        changed = true;
    }
    if let Some(props) = ctl.run_props.as_mut() {
        let stripped_props = strip_char_revisions(props);
        if (stripped_props || rpr_changed || canonicalize) && props.is_empty() {
            ctl.run_props = None;
            changed = true;
        } else if stripped_props {
            changed = true;
        }
    }
    changed
}

/// Clears source revision metadata from every inline-object variant that carries property records
/// (iteratively walking grouped children), preserving current formatting.
fn strip_object_revisions(root: &mut InlineObject) -> bool {
    strip_object_revisions_with(root, false)
}

fn strip_object_revisions_with(root: &mut InlineObject, canonicalize: bool) -> bool {
    let mut changed = false;
    let mut stack = vec![root];
    while let Some(o) = stack.pop() {
        match o {
            InlineObject::Ruby { props, .. } => {
                changed |= strip_char_revisions(props);
            }
            InlineObject::ControlStart { control } => {
                changed |= strip_control_revisions(control, canonicalize);
            }
            InlineObject::Group { children, .. } => {
                for child in children {
                    stack.push(&mut child.obj);
                }
            }
            InlineObject::Image { .. }
            | InlineObject::Graphic { .. }
            | InlineObject::Shape { .. }
            | InlineObject::Field { .. }
            | InlineObject::FieldStart { .. }
            | InlineObject::FieldEnd
            | InlineObject::ControlEnd
            | InlineObject::NoteRef { .. }
            | InlineObject::BookmarkStart { .. }
            | InlineObject::BookmarkEnd { .. }
            | InlineObject::CommentStart { .. }
            | InlineObject::CommentEnd { .. }
            | InlineObject::PermStart { .. }
            | InlineObject::PermEnd { .. }
            | InlineObject::Equation { .. }
            | InlineObject::PositionalTab { .. }
            | InlineObject::Opaque { .. } => {}
        }
    }
    changed
}

/// Clears source revision metadata from content controls wrapping a table, row, or cell.
fn strip_control_wrap_revisions(wrap: &mut wordcraft_doc::control::ControlWrap) -> bool {
    let mut changed = false;
    for ctl in &mut wrap.open {
        changed |= strip_control_revisions(ctl, false);
    }
    changed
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
                    changed |= strip_char_revisions(&mut r.props);
                }
                changed |= strip_char_revisions(&mut p.mark);
                for o in &mut p.objects {
                    changed |= strip_object_revisions(o);
                }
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
                strip_control_wrap_revisions(&mut t.controls);
                for row in &mut t.rows {
                    row.props.fmt_change = None;
                    if let Some(ex) = row.props.exceptions.as_deref_mut() {
                        ex.fmt_change = None;
                    }
                    strip_control_wrap_revisions(&mut row.controls);
                    for cell in &mut row.cells {
                        cell.props.fmt_change = None;
                        cell.props.merge_change = None;
                        strip_control_wrap_revisions(&mut cell.controls);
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

/// Resolved `fmt_change` slot for one planned output piece of an equal-text paragraph comparison,
/// held by reference so the entire post-split run list can be merged and preflighted before
/// cloning any `CharProps` or `PropChange`.
#[derive(Clone, Copy)]
enum EffectiveFmtChange<'a> {
    /// No tracked formatting change on this piece.
    None,
    /// Keeps an existing `PropChange<CharProps>` carried from `orig` or `rev`.
    Existing(&'a wordcraft_doc::props::PropChange<CharProps>),
    /// Records a new formatting change with the compare's formatting revision id and
    /// `orig.formatting()` as `old`.
    NewOld(&'a CharProps),
}

/// One normalized post-split output run planned by [`compare_equal_text_formatting`].
struct PlannedRunPiece<'a> {
    len: usize,
    rev_props: &'a CharProps,
    fmt_change: EffectiveFmtChange<'a>,
}

/// Planned replacement for `Paragraph::props.fmt_change` on an equal-text paragraph pair.
enum ParaFmtPlan {
    /// Carry `orig.props.fmt_change` unchanged.
    Carry,
    /// Record a new `PropChange` with the compare's formatting revision id and
    /// `orig.props.formatting()`.
    NewOld,
}

/// Whether `a` and `b` agree on every `CharProps` field except `fmt_change`, without cloning.
fn same_char_props_except_fmt_change(a: &CharProps, b: &CharProps) -> bool {
    std::ptr::eq(a, b) || (a.ins == b.ins && a.del == b.del && a.link == b.link && same_char_formatting(a, b))
}

/// Whether two [`EffectiveFmtChange`] values materialize to equal `Option<Box<PropChange<CharProps>>>`
/// under compare formatting revision id `fmt_rev`, checked without cloning.
fn same_effective_fmt_change(a: EffectiveFmtChange<'_>, b: EffectiveFmtChange<'_>, fmt_rev: u32) -> bool {
    match (a, b) {
        (EffectiveFmtChange::None, EffectiveFmtChange::None) => true,
        (EffectiveFmtChange::Existing(x), EffectiveFmtChange::Existing(y)) => std::ptr::eq(x, y) || x == y,
        (EffectiveFmtChange::NewOld(x), EffectiveFmtChange::NewOld(y)) => std::ptr::eq(x, y) || same_char_formatting(x, y),
        (EffectiveFmtChange::Existing(ex), EffectiveFmtChange::NewOld(src)) | (EffectiveFmtChange::NewOld(src), EffectiveFmtChange::Existing(ex)) => {
            ex.rev == fmt_rev
                && ex.old.link.is_none()
                && ex.old.ins.is_none()
                && ex.old.del.is_none()
                && ex.old.fmt_change.is_none()
                && same_char_formatting(&ex.old, src)
        }
        _ => false,
    }
}

/// Plans what `rev.fmt_change` should become when comparing equal-text `orig` against `rev`,
/// returning `Some(change)` when `rev.fmt_change` changes or `None` when it stays as-is.
fn plan_char_fmt_change<'a>(orig: &'a CharProps, rev: &'a CharProps, candidate_fmt_rev: u32) -> Option<EffectiveFmtChange<'a>> {
    let has = rev.fmt_change.as_deref();
    if same_char_formatting(orig, rev) {
        if has.is_some() {
            return None;
        }
        orig.fmt_change.as_deref().map(EffectiveFmtChange::Existing)
    } else {
        let want = EffectiveFmtChange::NewOld(orig);
        let cur = has.map_or(EffectiveFmtChange::None, EffectiveFmtChange::Existing);
        (!same_effective_fmt_change(want, cur, candidate_fmt_rev)).then_some(want)
    }
}

/// Plans what `rev.fmt_change` should become for paragraph properties on an equal-text pair.
fn plan_para_fmt_change(
    orig: &wordcraft_doc::props::ParaProps,
    rev: &wordcraft_doc::props::ParaProps,
    candidate_fmt_rev: u32,
) -> Option<ParaFmtPlan> {
    let fb = orig.formatting();
    let fa = rev.formatting();
    let has = rev.fmt_change.as_deref();
    if fb == fa {
        if has.is_some() {
            return None;
        }
        orig.fmt_change.as_ref().map(|_| ParaFmtPlan::Carry)
    } else {
        let already = has.is_some_and(|ch| ch.rev == candidate_fmt_rev && ch.old == fb);
        (!already).then_some(ParaFmtPlan::NewOld)
    }
}

/// Retained heap bytes for a formatting change, including its inline old value's allocations.
fn effective_fmt_change_bytes(mut change: EffectiveFmtChange<'_>) -> usize {
    let record_bytes = std::mem::size_of::<wordcraft_doc::props::PropChange<CharProps>>();
    let mut bytes = 0usize;
    // The chain uses constant stack space. Each step adds at least one record's size, so
    // traversal stops after at most MAX_COMPARE_FMT_BYTES / record_bytes + 1 records.
    loop {
        let (old, include_link, nested) = match change {
            EffectiveFmtChange::None => return bytes,
            EffectiveFmtChange::Existing(ex) => (&ex.old, true, ex.old.fmt_change.as_deref()),
            // Newly captured old formatting strips both the link and the revision history.
            EffectiveFmtChange::NewOld(orig) => (orig, false, None),
        };
        bytes = bytes.saturating_add(record_bytes).saturating_add(char_props_heap_bytes(old, include_link));
        if bytes > MAX_COMPARE_FMT_BYTES {
            return bytes;
        }
        change = nested.map_or(EffectiveFmtChange::None, EffectiveFmtChange::Existing);
    }
}

/// Materializes an [`EffectiveFmtChange`] into an owned `fmt_change` slot, creating or reusing
/// the compare's formatting revision on demand.
fn materialize_fmt_change(
    doc: &mut Document,
    ctx: &mut DiffCtx<'_>,
    ch: EffectiveFmtChange<'_>,
) -> Option<Box<wordcraft_doc::props::PropChange<CharProps>>> {
    match ch {
        EffectiveFmtChange::None => None,
        EffectiveFmtChange::Existing(ex) => Some(Box::new(ex.clone())),
        EffectiveFmtChange::NewOld(orig) => {
            let fmt_rev = format_revision(doc, ctx);
            wordcraft_doc::props::PropChange::boxed(fmt_rev, orig.formatting())
        }
    }
}

/// Appends one planned output piece, merging with the previous piece when both materialize to
/// identical `CharProps` (matching [`Paragraph::normalize`]).
fn push_planned_piece<'a>(
    pieces: &mut Vec<PlannedRunPiece<'a>>,
    len: usize,
    rev_props: &'a CharProps,
    fmt_change: EffectiveFmtChange<'a>,
    candidate_fmt_rev: u32,
) {
    if len == 0 {
        return;
    }
    if let Some(last) = pieces.last_mut()
        && same_char_props_except_fmt_change(last.rev_props, rev_props)
        && same_effective_fmt_change(last.fmt_change, fmt_change, candidate_fmt_rev)
    {
        last.len += len;
        return;
    }
    pieces.push(PlannedRunPiece { len, rev_props, fmt_change });
}

/// Compares formatting on an equal-text paragraph pair (`pa` original vs `pb` revised) in a single
/// forward pass:
///
/// 1. Computes the exact normalized post-split run list without cloning `CharProps`.
/// 2. Charges every resulting output piece's retained direct formatting/link payload plus its
///    `PropChange<CharProps>` old-formatting payload (and any mark `fmt_change`) against
///    [`MAX_COMPARE_FMT_BYTES`] before allocating or mutating `doc.revisions`.
/// 3. Materializes the resulting runs once, avoiding both split-run undercounting and repeated
///    `Paragraph::format` clones.
///
/// Returns `(result_paragraph, recorded_change)`.
fn compare_equal_text_formatting(doc: &mut Document, pa: &Paragraph, pb: &Paragraph, ctx: &mut DiffCtx<'_>) -> Result<(Paragraph, bool), CmdError> {
    let candidate_fmt_rev = candidate_fmt_revision(doc, ctx);

    let mut pieces: Vec<PlannedRunPiece<'_>> = Vec::with_capacity(pb.runs.len());
    let mut runs_changed = false;
    let mut pa_runs = pa.run_ranges().filter(|(r, _)| r.start < r.end).peekable();
    for (y, rev_props) in pb.run_ranges() {
        if y.start >= y.end {
            continue;
        }
        let mut cur = y.start;
        let own_insert = rev_props.ins.and_then(|i| doc.revisions.get(i as usize)).is_some_and(|r| r.author == ctx.author);
        let rev_existing = rev_props.fmt_change.as_deref().map_or(EffectiveFmtChange::None, EffectiveFmtChange::Existing);
        while cur < y.end {
            while let Some((x, _)) = pa_runs.peek() {
                if x.end <= cur {
                    pa_runs.next();
                } else {
                    break;
                }
            }
            let Some((x, orig_props)) = pa_runs.peek().cloned() else {
                push_planned_piece(&mut pieces, y.end - cur, rev_props, rev_existing, candidate_fmt_rev);
                break;
            };
            if x.start > cur {
                let seg_end = x.start.min(y.end);
                push_planned_piece(&mut pieces, seg_end - cur, rev_props, rev_existing, candidate_fmt_rev);
                cur = seg_end;
                continue;
            }
            let seg_end = x.end.min(y.end);
            let valid_bounds = pb.text.is_char_boundary(cur) && pb.text.is_char_boundary(seg_end);
            let eff = if !own_insert && valid_bounds {
                if let Some(ch) = plan_char_fmt_change(orig_props, rev_props, candidate_fmt_rev) {
                    runs_changed = true;
                    ch
                } else {
                    rev_existing
                }
            } else {
                rev_existing
            };
            push_planned_piece(&mut pieces, seg_end - cur, rev_props, eff, candidate_fmt_rev);
            cur = seg_end;
            if x.end <= y.end {
                pa_runs.next();
            }
        }
    }

    let mark_plan = plan_char_fmt_change(&pa.mark, &pb.mark, candidate_fmt_rev);
    let props_plan = plan_para_fmt_change(&pa.props, &pb.props, candidate_fmt_rev);
    if !runs_changed && mark_plan.is_none() && props_plan.is_none() {
        return Ok((pb.clone(), false));
    }

    // Preflight the exact retained formatting payload of every output run (including unchanged
    // gaps/tails of split runs and untouched runs in the modified paragraph) plus any mark change.
    let mut cost = mark_plan.map_or(0, effective_fmt_change_bytes);
    if runs_changed {
        for piece in &pieces {
            let piece_cost = char_props_heap_bytes(piece.rev_props, true).saturating_add(effective_fmt_change_bytes(piece.fmt_change));
            cost = cost.saturating_add(piece_cost);
        }
    }
    ctx.charge_fmt_bytes(cost)?;

    let runs = if runs_changed {
        let mut out_runs = Vec::with_capacity(pieces.len());
        for piece in pieces {
            let fmt_change = materialize_fmt_change(doc, ctx, piece.fmt_change);
            out_runs.push(wordcraft_doc::para::Run { len: piece.len, props: CharProps { fmt_change, ..piece.rev_props.clone() } });
        }
        out_runs
    } else {
        pb.runs.clone()
    };
    let mut mark = pb.mark.clone();
    if let Some(m) = mark_plan {
        mark.fmt_change = materialize_fmt_change(doc, ctx, m);
    }
    let mut props = pb.props.clone();
    if let Some(pr) = props_plan {
        props.fmt_change = match pr {
            ParaFmtPlan::Carry => pa.props.fmt_change.clone(),
            ParaFmtPlan::NewOld => {
                let fmt_rev = format_revision(doc, ctx);
                wordcraft_doc::props::PropChange::boxed(fmt_rev, pa.props.formatting())
            }
        };
    }
    let mut p = Paragraph { text: pb.text.clone(), runs, props, mark, objects: pb.objects.clone(), section: pb.section.clone(), rev: pb.rev };
    p.normalize();
    p.touch();
    Ok((p, true))
}

/// Compare two block slices (`old` vs `new`) at table nesting `depth`, emitting tracked changes.
fn diff_blocks(doc: &mut Document, old: &[Arc<Block>], new: &[Arc<Block>], ctx: &mut DiffCtx<'_>, depth: usize) -> Result<Vec<Arc<Block>>, CmdError> {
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
                    if !same_objects(&doc.parts, ctx.opts, pa, pb) {
                        // Same text, but objects (text boxes, pictures…) differ: diffed, so the
                        // original's objects aren't lost.
                        out.push(para_block(word_diff(doc, pa, pb, ctx)?));
                        ctx.changes = ctx.changes.saturating_add(1);
                    } else if ctx.opts.formatting && pa.text == pb.text {
                        let (p, changed) = compare_equal_text_formatting(doc, pa, pb, ctx)?;
                        if changed {
                            ctx.changes = ctx.changes.saturating_add(1);
                        }
                        out.push(para_block(p));
                    } else {
                        out.push(para_block(pb.clone()));
                    }
                } else if let (Some(Block::Table(ta)), Some(Block::Table(tb))) = (a.map(|x| &**x), b.map(|x| &**x)) {
                    diff_matched_table(doc, (a, ta), (b, tb), ctx, depth, &mut out)?;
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
                    let (a, b) = (if x < dels { old.get(i + x) } else { None }, if x < inss { new.get(j + x) } else { None });
                    match (a.map(|x| &**x), b.map(|x| &**x)) {
                        (Some(Block::Para(pa)), Some(Block::Para(pb))) => out.push(para_block(word_diff(doc, pa, pb, ctx)?)),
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
    Ok(out)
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
) -> Result<(), CmdError> {
    if ta == tb || table_media_keys(ta) == table_media_keys(tb) {
        if let Some(x) = b.or(a) {
            out.push(x.clone());
        }
    } else if depth < wordcraft_doc::table::MAX_TABLE_DEPTH && same_table_cells(ta, tb, ctx) {
        out.push(Arc::new(Block::Table(diff_table(doc, ta, tb, ctx, depth)?)));
    } else {
        if let Some(x) = a.or(b) {
            out.push(x.clone());
        }
        *ctx.table_fallbacks = ctx.table_fallbacks.saturating_add(1);
    }
    Ok(())
}

/// Whether two control wrappers match up to source revision metadata in `run_props`, `rpr_xml`,
/// and `end_pr_xml`.
fn same_control_wrap(a: &wordcraft_doc::control::ControlWrap, b: &wordcraft_doc::control::ControlWrap) -> bool {
    if a == b {
        return true;
    }
    if a.close != b.close || a.open.len() != b.open.len() {
        return false;
    }
    a.open.iter().zip(&b.open).all(|(x, y)| {
        if x == y {
            return true;
        }
        let mut x = x.clone();
        let mut y = y.clone();
        strip_control_revisions(&mut x, true);
        strip_control_revisions(&mut y, true);
        x == y
    })
}

/// Whether two tables have compatible grid widths, content controls, row counts, cell counts,
/// spans and vertical merges so their properties and cells can be diffed 1-to-1 without losing
/// untrackable layout changes.
fn same_table_cells(a: &wordcraft_doc::table::Table, b: &wordcraft_doc::table::Table, ctx: &DiffCtx<'_>) -> bool {
    let track_fmt = ctx.opts.formatting && !ctx.plain_revised;
    (!track_fmt || a.grid == b.grid)
        && same_control_wrap(&a.controls, &b.controls)
        && a.rows.len() == b.rows.len()
        && a.rows.iter().zip(&b.rows).all(|(ra, rb)| {
            same_control_wrap(&ra.controls, &rb.controls)
                && ra.props.grid_before == rb.props.grid_before
                && ra.props.grid_after == rb.props.grid_after
                && ra.cells.len() == rb.cells.len()
                && ra
                    .cells
                    .iter()
                    .zip(&rb.cells)
                    .all(|(ca, cb)| same_control_wrap(&ca.controls, &cb.controls) && ca.span() == cb.span() && ca.props.vmerge == cb.props.vmerge)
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
fn fmt_prop_change<T: PartialEq>(doc: &mut Document, ctx: &mut DiffCtx<'_>, old: T, new: &T) -> Option<Box<wordcraft_doc::props::PropChange<T>>> {
    if !ctx.opts.formatting || ctx.plain_revised || old == *new {
        return None;
    }
    let fmt_rev = format_revision(doc, ctx);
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
    let fmt_rev = format_revision(doc, ctx);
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
) -> Result<wordcraft_doc::table::Table, CmdError> {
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
                cb.blocks = diff_blocks(doc, &ca.blocks, &cb.blocks, ctx, depth + 1)?;
                if cb.blocks.is_empty() {
                    cb.blocks.push(para_block(Paragraph::new()));
                }
            }
        }
    }
    Ok(t)
}

#[cfg(test)]
thread_local! {
    pub(super) static FMT_REVISION_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Searches for a matching revision at most once per compare, including on a miss.
fn existing_fmt_revision(doc: &Document, ctx: &mut DiffCtx<'_>) -> Option<u32> {
    let DiffCtx { author, date, fmt_candidate, .. } = ctx;
    *fmt_candidate.get_or_insert_with(|| {
        doc.revisions
            .iter()
            .rposition(|r| {
                #[cfg(test)]
                FMT_REVISION_VISITS.set(FMT_REVISION_VISITS.get() + 1);
                r.kind == RevisionKind::Format && r.author == *author && r.instant() == *date
            })
            .map(|i| u32::try_from(i).unwrap_or(u32::MAX))
    })
}

/// Gets the revision index that planning would use, without appending a revision on a miss.
fn candidate_fmt_revision(doc: &Document, ctx: &mut DiffCtx<'_>) -> u32 {
    ctx.fmt_rev.or_else(|| existing_fmt_revision(doc, ctx)).unwrap_or_else(|| u32::try_from(doc.revisions.len()).unwrap_or(u32::MAX))
}

/// Finds or appends the formatting revision when a new change is materialized.
fn format_revision(doc: &mut Document, ctx: &mut DiffCtx<'_>) -> u32 {
    if let Some(i) = ctx.fmt_rev {
        return i;
    }
    let i = existing_fmt_revision(doc, ctx).unwrap_or_else(|| {
        let i = u32::try_from(doc.revisions.len()).unwrap_or(u32::MAX);
        doc.revisions.push(crate::cmd::made_revision(RevisionKind::Format, ctx.author.to_string(), ctx.date.to_string()));
        i
    });
    ctx.fmt_rev = Some(i);
    i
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
    lcs_ops_by(a, b, budget, |x, y| x == y)
}

/// Computes the longest common subsequence (LCS) edit script using a custom pairwise match
/// predicate `eq`.
fn lcs_ops_by<T>(a: &[T], b: &[T], budget: &mut u64, mut eq: impl FnMut(&T, &T) -> bool) -> Vec<Op> {
    let pre = a.iter().zip(b).take_while(|(x, y)| eq(x, y)).count();
    let (ra, rb) = (a.get(pre..).unwrap_or_default(), b.get(pre..).unwrap_or_default());
    let suf = ra.iter().rev().zip(rb.iter().rev()).take_while(|(x, y)| eq(x, y)).count();
    let mut rem_a = ra.get(..ra.len().saturating_sub(suf)).unwrap_or_default();
    let mut rem_b = rb.get(..rb.len().saturating_sub(suf)).unwrap_or_default();
    let mut ops = vec![Op::Same; pre];

    while !rem_a.is_empty() && !rem_b.is_empty() {
        let p = rem_a.iter().zip(rem_b).take_while(|(x, y)| eq(x, y)).count();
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
                let v = if rem_a.get(i).zip(rem_b.get(j)).is_some_and(|(x, y)| eq(x, y)) {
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
            if rem_a.get(i).zip(rem_b.get(j)).is_some_and(|(x, y)| eq(x, y)) {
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

/// Resolved per-token diff operation emitted by [`word_diff`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum DiffOp {
    Same,
    Del,
    Ins,
    /// Original-side redundant whitespace token at a matched Ruby boundary when `whiteSpace` is
    /// false: advances `ta` without emitting a tracked deletion.
    IgnoreDel,
    /// Revised-side redundant whitespace token at a matched Ruby boundary when `whiteSpace` is
    /// false: advances `tb` and emits the revised whitespace untracked so Accept All reproduces
    /// the revised paragraph verbatim.
    KeepIns,
    /// Original-side word token before a matched Ruby whose redundant trailing whitespace is
    /// omitted when `whiteSpace` is false: advances `ta` and emits only the non-whitespace prefix
    /// as a tracked deletion.
    DelTrimTrailWs,
    /// Revised-side word token before a matched Ruby whose redundant trailing whitespace is kept
    /// untracked when `whiteSpace` is false: advances `tb`, emits the non-whitespace prefix as a
    /// tracked insertion, and emits the trailing whitespace untracked.
    InsKeepTrailWs,
}

impl DiffOp {
    fn from_op(op: Op) -> Self {
        match op {
            Op::Same => Self::Same,
            Op::Del => Self::Del,
            Op::Ins => Self::Ins,
        }
    }

    fn is_untracked(self) -> bool {
        matches!(self, Self::Same | Self::IgnoreDel | Self::KeepIns)
    }

    fn consumes_a(self) -> bool {
        matches!(self, Self::Same | Self::Del | Self::IgnoreDel | Self::DelTrimTrailWs)
    }

    fn consumes_b(self) -> bool {
        matches!(self, Self::Same | Self::Ins | Self::KeepIns | Self::InsKeepTrailWs)
    }
}

#[cfg(test)]
pub(super) fn collapse_noise_matches(ops: &[Op]) -> Vec<Op> {
    let diff_ops: Vec<DiffOp> = ops.iter().copied().map(DiffOp::from_op).collect();
    collapse_noise_matches_diff(&diff_ops, |_| false)
        .into_iter()
        .map(|op| match op {
            DiffOp::Same => Op::Same,
            DiffOp::Del | DiffOp::IgnoreDel | DiffOp::DelTrimTrailWs => Op::Del,
            DiffOp::Ins | DiffOp::KeepIns | DiffOp::InsKeepTrailWs => Op::Ins,
        })
        .collect()
}

/// Like [`collapse_noise_matches`], except any untracked run (`Same` / `IgnoreDel` / `KeepIns`)
/// that covers an original-side anchor token (`is_anchor(a_idx) == true`, such as a matched atomic
/// inline object) or a boundary-whitespace adjustment is never folded into surrounding edits.
fn collapse_noise_matches_diff(ops: &[DiffOp], is_anchor: impl Fn(usize) -> bool) -> Vec<DiffOp> {
    let mut runs: Vec<(usize, usize, bool, Kind)> = Vec::new();
    let mut a_idx = 0usize;
    let mut k = 0;
    while k < ops.len() {
        let untracked = ops[k].is_untracked();
        let len = if untracked {
            ops[k..].iter().take_while(|o| o.is_untracked()).count()
        } else {
            let op = ops[k];
            ops[k..].iter().take_while(|o| **o == op).count()
        };
        let slice = &ops[k..k + len];
        let mut a_end = a_idx;
        let mut has_anchor = false;
        let mut pure_same = true;
        for &op in slice {
            if op == DiffOp::Same {
                if is_anchor(a_end) {
                    has_anchor = true;
                }
                a_end += 1;
            } else {
                pure_same = false;
                if op.consumes_a() {
                    a_end += 1;
                }
            }
        }
        let kind =
            if untracked && pure_same && k != 0 && k + len != ops.len() && len <= NOISE_MATCH_LEN && !has_anchor { Kind::Fold } else { Kind::Keep };
        runs.push((k, len, untracked, kind));
        a_idx = a_end;
        k += len;
    }
    if !runs.iter().any(|(_, _, _, kind)| *kind == Kind::Fold) {
        return ops.to_vec();
    }
    let mut out = Vec::with_capacity(ops.len());
    let mut i = 0;
    while i < runs.len() {
        if runs[i].2 && runs[i].3 == Kind::Keep {
            let (start_k, len, _, _) = runs[i];
            out.extend_from_slice(&ops[start_k..start_k + len]);
            i += 1;
            continue;
        }
        let start = i;
        while i < runs.len() && !(runs[i].2 && runs[i].3 == Kind::Keep) {
            i += 1;
        }
        let region = &runs[start..i];
        if region.iter().any(|(_, _, _, kind)| *kind == Kind::Fold) {
            flatten_diff_region(&mut out, ops, region);
        } else {
            for &(start_k, len, _, _) in region {
                out.extend_from_slice(&ops[start_k..start_k + len]);
            }
        }
    }
    out
}

/// Flattens a region with a folded run: every original character first (in its own order), then
/// every revised character (in its own order) — one clean delete, one clean insert.
fn flatten_diff_region(out: &mut Vec<DiffOp>, ops: &[DiffOp], region: &[(usize, usize, bool, Kind)]) {
    let mut dels = 0usize;
    let mut inss = 0usize;
    for &(start_k, len, _, kind) in region {
        if kind == Kind::Fold {
            dels += len;
            inss += len;
        } else if ops.get(start_k).is_some_and(|op| op.consumes_a()) {
            dels += len;
        } else if ops.get(start_k).is_some_and(|op| op.consumes_b()) {
            inss += len;
        }
    }
    out.extend(std::iter::repeat_n(DiffOp::Del, dels));
    out.extend(std::iter::repeat_n(DiffOp::Ins, inss));
}

/// One homogeneous source segment inside a [`Tok::Text`] produced under Ruby-boundary tokenization:
/// `text` is the byte range within the token's string, and `src` is a byte offset in the source
/// paragraph whose run (or flattened object marker) produced every byte of `text`.
struct TokSpan {
    text: std::ops::Range<usize>,
    src: usize,
}

/// A token of a changed paragraph: a word (or character), or an inline object without text
/// of its own (a text box anchor, a picture, a bookmark…), which is compared and kept whole.
/// Each token also carries the byte range it came from in its source paragraph, so the output
/// segment can take the formatting of the run it came from instead of the paragraph's first run.
enum Tok<'a> {
    Text(String, std::ops::Range<usize>, Vec<TokSpan>),
    Obj(&'a InlineObject, std::ops::Range<usize>),
}

/// Normalized boundary-whitespace state for a Ruby base or Ruby-adjacent text token when
/// `whiteSpace` is false.
#[derive(Clone, Copy, Default)]
struct BoundaryWs {
    /// Whether this token carries a significant interior leading space on a Ruby edge.
    lead: bool,
    /// Whether this token carries a significant interior trailing space on a Ruby edge.
    trail: bool,
    /// Whether this token is a whitespace-only interior separator (empty core text).
    ws_only: bool,
    /// Whether the adjacent element immediately before this Ruby edge ends with interior
    /// whitespace.
    adj_before: bool,
    /// Whether the adjacent element immediately after this Ruby edge starts with interior
    /// whitespace.
    adj_after: bool,
}

impl BoundaryWs {
    /// Pairwise boundary-whitespace match. An edge space difference is ignored only when both
    /// sides already carry interior whitespace immediately across that same edge, so redundant
    /// whitespace spanning a Ruby boundary collapses while a single separator moved across the
    /// boundary still diffs.
    fn matches(self, other: Self, core_empty: bool) -> bool {
        if core_empty {
            self.ws_only == other.ws_only || (self.adj_before && other.adj_before) || (self.adj_after && other.adj_after)
        } else {
            let lead_ok = self.lead == other.lead || (self.adj_before && other.adj_before);
            let trail_ok = self.trail == other.trail || (self.adj_after && other.adj_after);
            lead_ok && trail_ok
        }
    }
}

/// What a comparison sees of a token: the text as the options say, an object with the text of
/// the text boxes it shows instead of their story ids (each document numbers its own stories),
/// and any Ruby-boundary whitespace context needed when `whiteSpace` is false.
enum Key {
    Text(String, BoundaryWs),
    Obj(Box<InlineObject>, Vec<String>, BoundaryWs),
}

impl Key {
    fn matches(&self, other: &Self) -> bool {
        match (self, other) {
            (Key::Text(a, wa), Key::Text(b, wb)) => a == b && wa.matches(*wb, a.is_empty()),
            (Key::Obj(oa, ta, wa), Key::Obj(ob, tb, wb)) => {
                let core_empty = matches!(&**oa, InlineObject::Ruby { base, .. } if base.is_empty());
                oa == ob && ta == tb && wa.matches(*wb, core_empty)
            }
            _ => false,
        }
    }
}

/// Interior non-whitespace, adjacent-whitespace, and nearest-Ruby context around an element in
/// its paragraph.
#[derive(Clone, Copy, Default)]
struct RubyBoundary {
    before: bool,
    after: bool,
    adj_ws_before: bool,
    adj_ws_after: bool,
    ruby_left: Option<usize>,
    ruby_right: Option<usize>,
}

/// Boundary context for a text segment touching a Ruby object: whether non-whitespace plain text
/// appears before/after it in the paragraph, whether its left/right edge touches a Ruby object,
/// and whether the immediately adjacent plain-text character on each side is interior whitespace.
#[derive(Clone, Copy, Default)]
struct TextRubyBoundary {
    before_non_ws: bool,
    after_non_ws: bool,
    ruby_left: bool,
    ruby_right: bool,
    adj_ws_before: bool,
    adj_ws_after: bool,
}

/// Returns true when `opts` ignores white space and `p` contains at least one Ruby object.
fn has_ruby_ws_boundary(p: &Paragraph, opts: &CompareOptions) -> bool {
    !opts.white_space && p.objects.iter().any(|o| matches!(o, InlineObject::Ruby { .. }))
}

/// Computes [`RubyBoundary`] for every object in `p` in two linear passes over `p.text` and
/// `p.objects`, skipping empty-plain-text objects when checking adjacent whitespace.
fn ruby_boundaries_of_para(p: &Paragraph) -> Vec<RubyBoundary> {
    let mut out = vec![RubyBoundary::default(); p.objects.len()];
    let mut seen_non_ws = false;
    let mut last_ws = false;
    let mut obj_count = 0usize;
    for c in p.text.chars() {
        if c == OBJ {
            if let Some(o) = p.objects.get(obj_count) {
                if let Some(b) = out.get_mut(obj_count) {
                    b.before = seen_non_ws;
                    b.adj_ws_before = seen_non_ws && last_ws;
                }
                let text = o.plain_text();
                if let Some(last_c) = text.chars().next_back() {
                    if text.chars().any(|ch| !ch.is_whitespace()) {
                        seen_non_ws = true;
                    }
                    last_ws = last_c.is_whitespace();
                }
            }
            obj_count = obj_count.saturating_add(1);
        } else {
            if !c.is_whitespace() {
                seen_non_ws = true;
            }
            last_ws = c.is_whitespace();
        }
    }
    let mut seen_non_ws = false;
    let mut next_ws = false;
    let mut obj_idx = obj_count;
    for c in p.text.chars().rev() {
        if c == OBJ {
            obj_idx = obj_idx.saturating_sub(1);
            if let Some(o) = p.objects.get(obj_idx) {
                if let Some(b) = out.get_mut(obj_idx) {
                    b.after = seen_non_ws;
                    b.adj_ws_after = seen_non_ws && next_ws;
                }
                let text = o.plain_text();
                if let Some(first_c) = text.chars().next() {
                    if text.chars().any(|ch| !ch.is_whitespace()) {
                        seen_non_ws = true;
                    }
                    next_ws = first_c.is_whitespace();
                }
            }
        } else {
            if !c.is_whitespace() {
                seen_non_ws = true;
            }
            next_ws = c.is_whitespace();
        }
    }
    out
}

/// Computes a comparison key for an inline object, taking text box content from `parts` into
/// account, ignoring source-only revision metadata carried in annotation properties, normalizing
/// Ruby base text through `opts` while tracking boundary-whitespace context for pairwise matching,
/// and excluding Ruby guide formatting properties when `opts.formatting` is disabled.
fn obj_key(parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>, opts: &CompareOptions, o: &InlineObject, boundary: RubyBoundary) -> Key {
    let texts = o.text_boxes().into_iter().map(|id| parts.get(&id).map(part_text).unwrap_or_default()).collect();
    let mut o = o.clone();
    for story in o.text_box_slots() {
        *story = None;
    }
    strip_object_revisions_with(&mut o, true);
    let mut ws = BoundaryWs::default();
    if let InlineObject::Ruby { base, align, size, raise, base_size, lang, props, .. } = &mut o {
        let core = opts.key(base);
        ws = opts.ruby_base_ws(base, &core, boundary);
        *base = core;
        if !opts.formatting {
            *align = wordcraft_doc::para::RubyAlign::default();
            *size = 0.0;
            *raise = 0.0;
            *base_size = 0.0;
            lang.clear();
            **props = CharProps::default();
        }
    }
    Key::Obj(Box::new(o), texts, ws)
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
    if a.objects.len() != b.objects.len() {
        return false;
    }
    if a.objects.is_empty() {
        return true;
    }
    let bounds_a = has_ruby_ws_boundary(a, opts).then(|| ruby_boundaries_of_para(a));
    let bounds_b = has_ruby_ws_boundary(b, opts).then(|| ruby_boundaries_of_para(b));
    for (idx, (x, y)) in a.objects.iter().zip(&b.objects).enumerate() {
        let ba = bounds_a.as_ref().and_then(|v| v.get(idx).copied()).unwrap_or_default();
        let bb = bounds_b.as_ref().and_then(|v| v.get(idx).copied()).unwrap_or_default();
        let identical = x == y && (opts.white_space || !matches!(x, InlineObject::Ruby { .. }) || (ba.before == bb.before && ba.after == bb.after));
        if !identical && !obj_key(parts, opts, x, ba).matches(&obj_key(parts, opts, y, bb)) {
            return false;
        }
    }
    if a.text != b.text && a.objects.iter().any(|o| matches!(o, InlineObject::NoteRef { .. })) {
        return note_ref_positions(a, opts) == note_ref_positions(b, opts);
    }
    true
}

/// Words with the spaces after them ("The ", "cat "), or single characters, and the objects
/// between them. Objects with text (fields, equations…) count as their text, except Ruby guides
/// which stay atomic objects so a guide formatting or reading change is tracked without losing the
/// annotation at either endpoint. Each token records the byte range it came from in `p`, so its
/// output segment can take that source run's formatting. An object's flattened text (or a broken
/// marker's placeholder) maps to the marker's own range, which is the nearest formatting the
/// object has.
///
/// `track_spans` records per-source-run spans inside each token; it is decided for the paragraph
/// pair (either side needing spans enables both), while `ruby_boundary` stays per-paragraph.
///
/// When `ruby_boundary` is true (i.e. `whiteSpace=false` on a paragraph containing a Ruby object),
/// whitespace runs immediately touching Ruby objects are normalized directly during tokenization:
/// - Leading whitespace (including tabs / Unicode spaces) right after a Ruby object accumulates
///   into a single whitespace token in O(1) per character, and the first non-whitespace character
///   starts a new token at its own exact source byte offset (preserving per-field formatting even
///   when flattened objects precede it).
/// - Contiguous whitespace tokens right before a Ruby object are absorbed into a preceding
///   whitespace-terminated word token (or coalesced into one whitespace token when standalone).
fn tokens(p: &Paragraph, characters: bool, ruby_boundary: bool, track_spans: bool) -> Vec<Tok<'_>> {
    struct State<'a> {
        v: Vec<Tok<'a>>,
        cur: String,
        cur_start: usize,
        cur_end: usize,
        cur_spans: Vec<TokSpan>,
        cur_span_key: Option<(usize, Option<usize>)>,
        cur_span_text_start: usize,
        cur_span_src: usize,
        characters: bool,
        track_spans: bool,
        after_ruby: bool,
    }
    impl<'a> State<'a> {
        fn flush(&mut self) {
            if !self.cur.is_empty() {
                if !self.cur_spans.is_empty() {
                    self.cur_spans.push(TokSpan { text: self.cur_span_text_start..self.cur.len(), src: self.cur_span_src });
                }
                self.v.push(Tok::Text(std::mem::take(&mut self.cur), self.cur_start..self.cur_end, std::mem::take(&mut self.cur_spans)));
                self.cur_span_key = None;
                self.cur_span_text_start = 0;
                self.cur_span_src = 0;
            }
        }

        fn push_seg_char(&mut self, c: char, start: usize, end: usize, key: (usize, Option<usize>)) {
            if self.cur.is_empty() {
                self.cur_start = start;
                if self.track_spans {
                    self.cur_span_key = Some(key);
                    self.cur_span_text_start = 0;
                    self.cur_span_src = start;
                }
            } else if self.track_spans && self.cur_span_key != Some(key) {
                self.cur_spans.push(TokSpan { text: self.cur_span_text_start..self.cur.len(), src: self.cur_span_src });
                self.cur_span_key = Some(key);
                self.cur_span_text_start = self.cur.len();
                self.cur_span_src = start;
            }
            self.cur.push(c);
            self.cur_end = end;
        }

        fn push_char(&mut self, c: char, start: usize, end: usize, key: (usize, Option<usize>)) {
            if self.after_ruby {
                if c.is_whitespace() {
                    self.push_seg_char(c, start, end, key);
                    return;
                }
                self.flush();
                self.after_ruby = false;
            }
            self.push_seg_char(c, start, end, key);
            if self.characters || c == ' ' {
                self.flush();
            }
        }
    }

    let mut st = State {
        v: Vec::new(),
        cur: String::new(),
        cur_start: 0,
        cur_end: 0,
        cur_spans: Vec::new(),
        cur_span_key: None,
        cur_span_text_start: 0,
        cur_span_src: 0,
        characters,
        track_spans,
        after_ruby: false,
    };
    let mut objects = p.objects.iter();
    let mut run_idx = 0usize;
    let mut run_end = p.runs.first().map_or(0, |r| r.len);
    for (i, c) in p.text.char_indices() {
        while run_idx < p.runs.len() && run_end <= i {
            run_idx += 1;
            if let Some(r) = p.runs.get(run_idx) {
                run_end = run_end.saturating_add(r.len);
            }
        }
        let marker = i..i + OBJ.len_utf8();
        if c != OBJ {
            st.push_char(c, i, i + c.len_utf8(), (run_idx, None));
            continue;
        }
        match objects.next() {
            Some(o) if o.plain_text().is_empty() || matches!(o, InlineObject::Ruby { .. }) => {
                st.flush();
                if ruby_boundary && matches!(o, InlineObject::Ruby { .. }) {
                    coalesce_ws_before_ruby(&mut st.v);
                    st.after_ruby = true;
                }
                st.v.push(Tok::Obj(o, marker));
            }
            Some(o) => {
                for c in o.plain_text().chars() {
                    st.push_char(c, marker.start, marker.end, (run_idx, Some(marker.start)));
                }
            }
            None => {
                // A marker without its object (a broken paragraph): kept as a visible
                // placeholder, so the loss shows in the result instead of vanishing.
                log::warn!("compare: an object marker without its object");
                st.push_char(char::REPLACEMENT_CHARACTER, marker.start, marker.end, (run_idx, Some(marker.start)));
            }
        }
    }
    st.flush();
    st.v
}

fn is_ruby_tok(t: &Tok<'_>) -> bool {
    matches!(t, Tok::Obj(InlineObject::Ruby { .. }, _))
}

fn is_transparent_obj_tok(t: &Tok<'_>) -> bool {
    matches!(t, Tok::Obj(o, _) if !matches!(o, InlineObject::Ruby { .. }) && o.plain_text().is_empty())
}

fn is_ws_only_tok(t: &Tok<'_>) -> bool {
    matches!(t, Tok::Text(s, _, _) if !s.is_empty() && s.chars().all(char::is_whitespace))
}

fn text_trail_ws_split(t: &Tok<'_>) -> Option<usize> {
    let Tok::Text(s, _, _) = t else { return None };
    let split = s.trim_end_matches(char::is_whitespace).len();
    (split > 0 && split < s.len()).then_some(split)
}

fn tok_plain<'a>(t: &'a Tok<'a>) -> &'a str {
    match t {
        Tok::Text(s, _, _) => s.as_str(),
        Tok::Obj(o, _) => o.plain_text(),
    }
}

fn push_tok_span(spans: &mut Vec<TokSpan>, text: std::ops::Range<usize>, src: usize) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.src == src
        && last.text.end == text.start
    {
        last.text.end = text.end;
    } else {
        spans.push(TokSpan { text, src });
    }
}

fn coalesce_ws_before_ruby(out: &mut Vec<Tok<'_>>) {
    let mut transparent_start = out.len();
    while transparent_start > 0 && out.get(transparent_start - 1).is_some_and(is_transparent_obj_tok) {
        transparent_start -= 1;
    }
    let mut ws_start = transparent_start;
    while ws_start > 0 && out.get(ws_start - 1).is_some_and(is_ws_only_tok) {
        ws_start -= 1;
    }
    if ws_start == transparent_start {
        return;
    }
    let absorb_into_prev = ws_start > 0
        && matches!(
            out.get(ws_start - 1),
            Some(Tok::Text(prev, _, _)) if prev.chars().next_back().is_some_and(char::is_whitespace)
        );
    let (target_idx, merge_from) = if absorb_into_prev { (ws_start - 1, ws_start) } else { (ws_start, ws_start + 1) };
    if merge_from >= transparent_start {
        return;
    }
    let drained: Vec<Tok<'_>> = out.drain(merge_from..transparent_start).collect();
    if let Some(Tok::Text(target, target_range, target_spans)) = out.get_mut(target_idx) {
        if target_spans.is_empty() {
            target_spans.push(TokSpan { text: 0..target.len(), src: target_range.start });
        }
        for tok in drained {
            if let Tok::Text(s, r, s_spans) = tok {
                let base = target.len();
                if s_spans.is_empty() {
                    push_tok_span(target_spans, base..base + s.len(), r.start);
                } else {
                    for sp in s_spans {
                        push_tok_span(target_spans, base + sp.text.start..base + sp.text.end, sp.src);
                    }
                }
                target.push_str(&s);
                target_range.end = target_range.end.max(r.end);
            }
        }
    }
}

struct RubyWsCtx<'a> {
    ta: &'a [Tok<'a>],
    bounds_a: &'a [RubyBoundary],
    tb: &'a [Tok<'a>],
    bounds_b: &'a [RubyBoundary],
    match_a: Vec<Option<usize>>,
    match_b: Vec<Option<usize>>,
    surviving_before_a: Vec<bool>,
    surviving_after_a: Vec<bool>,
    last_emitted_ws_a: bool,
}

impl<'a> RubyWsCtx<'a> {
    fn new(ops: &[DiffOp], ta: &'a [Tok<'a>], bounds_a: &'a [RubyBoundary], tb: &'a [Tok<'a>], bounds_b: &'a [RubyBoundary]) -> Self {
        let mut match_a = vec![None; ta.len()];
        let mut match_b = vec![None; tb.len()];
        let mut ignored_a = vec![false; ta.len()];
        let (mut i, mut j) = (0usize, 0usize);
        for &op in ops {
            if op == DiffOp::Same {
                if let Some(slot) = match_a.get_mut(i) {
                    *slot = Some(j);
                }
                if let Some(slot) = match_b.get_mut(j) {
                    *slot = Some(i);
                }
            } else if op == DiffOp::IgnoreDel
                && let Some(slot) = ignored_a.get_mut(i)
            {
                *slot = true;
            }
            if op.consumes_a() {
                i += 1;
            }
            if op.consumes_b() {
                j += 1;
            }
        }
        // `surviving_ws_after_a(ra)` is only queried for matched Ruby anchors `ra` strictly to the
        // right of the current gap, where no index `k > ra` has been mutated since `new`; one
        // backward pass precomputes every answer in O(N).
        let mut surviving_after_a = vec![false; ta.len()];
        let mut next_emitted_ws_a = false;
        for k in (0..ta.len()).rev() {
            if let Some(slot) = surviving_after_a.get_mut(k) {
                *slot = bounds_a.get(k).is_some_and(|b| b.after) && next_emitted_ws_a;
            }
            if ignored_a.get(k).copied().unwrap_or(false) {
                continue;
            }
            let Some(tok) = ta.get(k) else { continue };
            let emitted = match_a.get(k).copied().flatten().and_then(|bk| tb.get(bk)).unwrap_or(tok);
            if is_transparent_obj_tok(emitted) || tok_plain(emitted).is_empty() {
                continue;
            }
            next_emitted_ws_a = tok_plain(emitted).chars().next().is_some_and(char::is_whitespace);
        }
        Self { ta, bounds_a, tb, bounds_b, match_a, match_b, surviving_before_a: vec![false; ta.len()], surviving_after_a, last_emitted_ws_a: false }
    }

    /// Advances the left-to-right emitted-whitespace state across `ta[a_idx]` once its diff op is
    /// finalized, recording `surviving_before_a[a_idx]` before updating the state.
    fn advance_a(&mut self, a_idx: usize, op: DiffOp) {
        if let Some(slot) = self.surviving_before_a.get_mut(a_idx) {
            *slot = self.bounds_a.get(a_idx).is_some_and(|b| b.before) && self.last_emitted_ws_a;
        }
        if op == DiffOp::IgnoreDel {
            return;
        }
        let Some(tok) = self.ta.get(a_idx) else { return };
        if op == DiffOp::DelTrimTrailWs {
            self.last_emitted_ws_a = false;
            return;
        }
        let emitted = self.match_a.get(a_idx).copied().flatten().and_then(|bk| self.tb.get(bk)).unwrap_or(tok);
        if is_transparent_obj_tok(emitted) || tok_plain(emitted).is_empty() {
            return;
        }
        self.last_emitted_ws_a = tok_plain(emitted).chars().next_back().is_some_and(char::is_whitespace);
    }

    /// Whether Reject All still has interior whitespace immediately before `ta[ra]` after
    /// accounting for omitted `IgnoreDel` tokens, trimmed trailing whitespace, and matched tokens
    /// emitted from `tb`.
    fn surviving_ws_before_a(&self, ra: usize) -> bool {
        self.surviving_before_a.get(ra).copied().unwrap_or(false)
    }

    /// Whether Reject All still has interior whitespace immediately after `ta[ra]` after
    /// accounting for omitted `IgnoreDel` tokens and matched tokens emitted from `tb`.
    fn surviving_ws_after_a(&self, ra: usize) -> bool {
        self.surviving_after_a.get(ra).copied().unwrap_or(false)
    }

    fn edge_after_redundant(&self, ra: usize, rb: usize, use_b: bool) -> bool {
        let text = if use_b { self.tb.get(rb) } else { self.ta.get(ra) }.map(tok_plain).unwrap_or("");
        let base_ws = match text.chars().next_back() {
            Some(c) => c.is_whitespace(),
            None => self.surviving_ws_before_a(ra) && self.bounds_b.get(rb).is_some_and(|b| b.adj_ws_before),
        };
        base_ws || (self.bounds_a.get(ra).is_some_and(|b| !b.after) && self.bounds_b.get(rb).is_some_and(|b| !b.after))
    }

    fn edge_before_redundant(&self, ra: usize, rb: usize, use_b: bool) -> bool {
        let text = if use_b { self.tb.get(rb) } else { self.ta.get(ra) }.map(tok_plain).unwrap_or("");
        let base_ws = match text.chars().next() {
            Some(c) => c.is_whitespace(),
            None => self.surviving_ws_after_a(ra) && self.bounds_b.get(rb).is_some_and(|b| b.adj_ws_after),
        };
        base_ws || (self.bounds_a.get(ra).is_some_and(|b| !b.before) && self.bounds_b.get(rb).is_some_and(|b| !b.before))
    }

    fn resolve_gap_a(&self, a_ops: &mut [(DiffOp, usize)]) {
        for (op, a_idx) in a_ops {
            if *op != DiffOp::Del {
                continue;
            }
            if self.ta.get(*a_idx).is_some_and(is_ws_only_tok) {
                let b = self.bounds_a.get(*a_idx).copied().unwrap_or_default();
                let left_red = b
                    .ruby_left
                    .and_then(|ra| self.match_a.get(ra).copied().flatten().map(|rb| (ra, rb)))
                    .is_some_and(|(ra, rb)| self.edge_after_redundant(ra, rb, true));
                let right_red = b
                    .ruby_right
                    .and_then(|ra| self.match_a.get(ra).copied().flatten().map(|rb| (ra, rb)))
                    .is_some_and(|(ra, rb)| self.edge_before_redundant(ra, rb, true));
                if left_red || right_red {
                    *op = DiffOp::IgnoreDel;
                }
            } else if self.ta.get(*a_idx).and_then(text_trail_ws_split).is_some() {
                let right_red = self
                    .bounds_a
                    .get(*a_idx)
                    .and_then(|b| b.ruby_right)
                    .and_then(|ra| self.match_a.get(ra).copied().flatten().map(|rb| (ra, rb)))
                    .is_some_and(|(ra, rb)| self.edge_before_redundant(ra, rb, true));
                if right_red {
                    *op = DiffOp::DelTrimTrailWs;
                }
            }
        }
    }

    fn resolve_gap_b(&self, b_ops: &mut [(DiffOp, usize)]) -> (usize, usize, bool) {
        let mut b_lead_end = 0usize;
        let mut b_trail_start = b_ops.len();
        let mut has_trail_keep = false;
        for (b_pos, (op, b_idx)) in b_ops.iter_mut().enumerate() {
            if *op != DiffOp::Ins {
                continue;
            }
            if self.tb.get(*b_idx).is_some_and(is_ws_only_tok) {
                let b = self.bounds_b.get(*b_idx).copied().unwrap_or_default();
                let left_red = b
                    .ruby_left
                    .and_then(|rb| self.match_b.get(rb).copied().flatten().map(|ra| (ra, rb)))
                    .is_some_and(|(ra, rb)| self.edge_after_redundant(ra, rb, false));
                let right_red = b
                    .ruby_right
                    .and_then(|rb| self.match_b.get(rb).copied().flatten().map(|ra| (ra, rb)))
                    .is_some_and(|(ra, rb)| self.edge_before_redundant(ra, rb, false));
                if left_red {
                    *op = DiffOp::KeepIns;
                    b_lead_end = b_pos + 1;
                } else if right_red {
                    *op = DiffOp::KeepIns;
                    b_trail_start = b_trail_start.min(b_pos);
                    has_trail_keep = true;
                }
            } else if self.tb.get(*b_idx).and_then(text_trail_ws_split).is_some() {
                let right_red = self
                    .bounds_b
                    .get(*b_idx)
                    .and_then(|b| b.ruby_right)
                    .and_then(|rb| self.match_b.get(rb).copied().flatten().map(|ra| (ra, rb)))
                    .is_some_and(|(ra, rb)| self.edge_before_redundant(ra, rb, false));
                if right_red {
                    *op = DiffOp::InsKeepTrailWs;
                    b_trail_start = b_trail_start.min(b_pos + 1);
                    has_trail_keep = true;
                }
            }
        }
        (b_lead_end, b_trail_start, has_trail_keep)
    }

    fn resolve_gap(&mut self, gap: &[DiffOp], i: &mut usize, j: &mut usize, out: &mut Vec<DiffOp>) {
        enum GapSide {
            A(usize),
            B(usize),
            Other(DiffOp),
        }
        let mut order = Vec::with_capacity(gap.len());
        let mut a_ops: Vec<(DiffOp, usize)> = Vec::new();
        let mut b_ops: Vec<(DiffOp, usize)> = Vec::new();
        for &op in gap {
            if op.consumes_a() {
                order.push(GapSide::A(a_ops.len()));
                a_ops.push((op, *i));
                *i += 1;
            } else if op.consumes_b() {
                order.push(GapSide::B(b_ops.len()));
                b_ops.push((op, *j));
                *j += 1;
            } else {
                order.push(GapSide::Other(op));
            }
        }

        self.resolve_gap_a(&mut a_ops);
        for &(op, a_idx) in &a_ops {
            self.advance_a(a_idx, op);
        }
        let (b_lead_end, b_trail_start, has_trail) = self.resolve_gap_b(&mut b_ops);
        let has_lead = b_lead_end > 0;
        if !has_lead && !has_trail {
            for item in order {
                match item {
                    GapSide::A(idx) => out.push(a_ops[idx].0),
                    GapSide::B(idx) => out.push(b_ops[idx].0),
                    GapSide::Other(op) => out.push(op),
                }
            }
            return;
        }

        let b_trail_start = b_trail_start.max(b_lead_end);
        let is_a_transparent = |&(op, a_idx): &(DiffOp, usize)| op == DiffOp::IgnoreDel || self.ta.get(a_idx).is_some_and(is_transparent_obj_tok);
        let a_lead_end = if has_lead { a_ops.iter().take_while(|x| is_a_transparent(x)).count() } else { 0 };
        let a_trail_start = if has_trail {
            a_ops.len().saturating_sub(a_ops[a_lead_end..].iter().rev().take_while(|x| is_a_transparent(x)).count())
        } else {
            a_ops.len()
        };

        out.extend(a_ops[..a_lead_end].iter().map(|&(op, _)| op));
        out.extend(b_ops[..b_lead_end].iter().map(|&(op, _)| op));
        out.extend(a_ops[a_lead_end..a_trail_start].iter().map(|&(op, _)| op));
        out.extend(b_ops[b_lead_end..b_trail_start].iter().map(|&(op, _)| op));
        out.extend(b_ops[b_trail_start..].iter().map(|&(op, _)| op));
        out.extend(a_ops[a_trail_start..].iter().map(|&(op, _)| op));
    }
}

/// Computes [`RubyBoundary`] for every token in `toks` in two linear passes.
fn token_ruby_boundaries(toks: &[Tok<'_>]) -> Vec<RubyBoundary> {
    let mut bounds = vec![RubyBoundary::default(); toks.len()];
    let mut seen_non_ws = false;
    let mut last_ws = false;
    let mut cur_ruby_left: Option<usize> = None;
    for (i, t) in toks.iter().enumerate() {
        if let Some(b) = bounds.get_mut(i) {
            b.before = seen_non_ws;
            b.adj_ws_before = seen_non_ws && last_ws;
            b.ruby_left = cur_ruby_left;
        }
        if is_ruby_tok(t) {
            cur_ruby_left = Some(i);
        } else if !is_transparent_obj_tok(t) && !is_ws_only_tok(t) {
            cur_ruby_left = None;
        }
        let text = tok_plain(t);
        if let Some(last_c) = text.chars().next_back() {
            if text.chars().any(|c| !c.is_whitespace()) {
                seen_non_ws = true;
            }
            last_ws = last_c.is_whitespace();
        }
    }
    let mut seen_non_ws = false;
    let mut next_ws = false;
    let mut cur_ruby_right: Option<usize> = None;
    for (i, t) in toks.iter().enumerate().rev() {
        if let Some(b) = bounds.get_mut(i) {
            b.after = seen_non_ws;
            b.adj_ws_after = seen_non_ws && next_ws;
            b.ruby_right = cur_ruby_right;
        }
        if is_ruby_tok(t) {
            cur_ruby_right = Some(i);
        } else if !is_transparent_obj_tok(t) && !is_ws_only_tok(t) {
            cur_ruby_right = None;
        }
        let text = tok_plain(t);
        if let Some(first_c) = text.chars().next() {
            if text.chars().any(|c| !c.is_whitespace()) {
                seen_non_ws = true;
            }
            next_ws = first_c.is_whitespace();
        }
    }
    bounds
}

/// Resolves unmatched standalone whitespace tokens immediately adjacent to a matched Ruby object
/// when `whiteSpace` is false:
/// - An unmatched original-side whitespace token (`Del`) whose matched Ruby neighbor already
///   supplies whitespace on that edge (or sits at the same paragraph edge on both sides) becomes
///   `IgnoreDel` so no spurious deletion is tracked.
/// - An unmatched revised-side whitespace token (`Ins`) in the symmetric position becomes
///   `KeepIns` so the revised whitespace is emitted untracked (keeping Accept All verbatim) and
///   ordered directly beside the matched Ruby anchor (so Reject All never misplaces the space).
fn resolve_ruby_boundary_ws(ops: &[DiffOp], ta: &[Tok<'_>], bounds_a: &[RubyBoundary], tb: &[Tok<'_>], bounds_b: &[RubyBoundary]) -> Vec<DiffOp> {
    let mut ctx = RubyWsCtx::new(ops, ta, bounds_a, tb, bounds_b);

    let mut out = Vec::with_capacity(ops.len());
    let (mut i, mut j) = (0usize, 0usize);
    let mut k = 0usize;
    while k < ops.len() {
        if ops[k].is_untracked() {
            let op = ops[k];
            out.push(op);
            if op.consumes_a() {
                ctx.advance_a(i, op);
                i += 1;
            }
            if op.consumes_b() {
                j += 1;
            }
            k += 1;
            continue;
        }
        let gap_start = k;
        while k < ops.len() && !ops[k].is_untracked() {
            k += 1;
        }
        ctx.resolve_gap(&ops[gap_start..k], &mut i, &mut j, &mut out);
    }
    out
}

/// Builds comparison keys for a token stream, recording Ruby-boundary whitespace context on both
/// Ruby bases and adjacent text tokens when `bounds` is non-empty (`whiteSpace=false` with a
/// Ruby object in the paragraph).
fn word_diff_keys(
    parts: &std::collections::BTreeMap<u32, wordcraft_doc::Part>,
    opts: &CompareOptions,
    toks: &[Tok<'_>],
    bounds: &[RubyBoundary],
) -> Vec<Key> {
    let ruby_boundary = !bounds.is_empty();
    toks.iter()
        .enumerate()
        .map(|(i, t)| match t {
            Tok::Text(text, _, _) => {
                let core = opts.key(text);
                let ws = if ruby_boundary {
                    let b = bounds.get(i).copied().unwrap_or_default();
                    let boundary = TextRubyBoundary {
                        before_non_ws: b.before,
                        after_non_ws: b.after,
                        ruby_left: b.ruby_left.is_some(),
                        ruby_right: b.ruby_right.is_some(),
                        adj_ws_before: b.adj_ws_before,
                        adj_ws_after: b.adj_ws_after,
                    };
                    opts.text_boundary_ws(text, &core, boundary)
                } else {
                    BoundaryWs::default()
                };
                Key::Text(core, ws)
            }
            Tok::Obj(o, _) => {
                let b = if ruby_boundary { bounds.get(i).copied().unwrap_or_default() } else { RubyBoundary::default() };
                obj_key(parts, opts, o, b)
            }
        })
        .collect()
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

    /// Borrows the source run properties holding the token's first byte without cloning.
    ///
    /// Revision metadata (`ins`, `del`, `fmt_change`) belongs to the source document's revision
    /// table and is stripped when emitting into the rebuilt paragraph; hyperlinks are kept so
    /// Reject restores them on deleted runs.
    fn run_props_of(&mut self, t: &Tok<'_>) -> &'a CharProps {
        let off = match t {
            Tok::Text(_, range, _) | Tok::Obj(_, range) => range.start,
        };
        self.run_props(off)
    }
}

/// Whether `a` and `b` carry identical direct formatting (matching `a.formatting() == b.formatting()`
/// without cloning owned strings or boxed text effects).
fn same_char_formatting(a: &CharProps, b: &CharProps) -> bool {
    let CharProps {
        style: a_style,
        font: a_font,
        sym_font: a_sym_font,
        size: a_size,
        bold: a_bold,
        italic: a_italic,
        underline: a_underline,
        underline_color: a_underline_color,
        strike: a_strike,
        double_strike: a_double_strike,
        color: a_color,
        highlight: a_highlight,
        shading: a_shading,
        border: a_border,
        vert_align: a_vert_align,
        caps: a_caps,
        small_caps: a_small_caps,
        hidden: a_hidden,
        web_hidden: a_web_hidden,
        snap_to_grid: a_snap_to_grid,
        spacing: a_spacing,
        scale: a_scale,
        position: a_position,
        kern: a_kern,
        emphasis: a_emphasis,
        ligatures: a_ligatures,
        outline: a_outline,
        shadow: a_shadow,
        emboss: a_emboss,
        engrave: a_engrave,
        text_effects: a_text_effects,
        lang: a_lang,
        no_proof: a_no_proof,
        rtl: a_rtl,
        cs: a_cs,
        font_cs: a_font_cs,
        font_ea: a_font_ea,
        font_ea_theme: a_font_ea_theme,
        size_cs: a_size_cs,
        bold_cs: a_bold_cs,
        italic_cs: a_italic_cs,
        lang_bidi: a_lang_bidi,
        lang_ea: a_lang_ea,
        east_asian_layout: a_east_asian_layout,
        link: _,
        ins: _,
        del: _,
        fmt_change: _,
    } = a;
    let CharProps {
        style: b_style,
        font: b_font,
        sym_font: b_sym_font,
        size: b_size,
        bold: b_bold,
        italic: b_italic,
        underline: b_underline,
        underline_color: b_underline_color,
        strike: b_strike,
        double_strike: b_double_strike,
        color: b_color,
        highlight: b_highlight,
        shading: b_shading,
        border: b_border,
        vert_align: b_vert_align,
        caps: b_caps,
        small_caps: b_small_caps,
        hidden: b_hidden,
        web_hidden: b_web_hidden,
        snap_to_grid: b_snap_to_grid,
        spacing: b_spacing,
        scale: b_scale,
        position: b_position,
        kern: b_kern,
        emphasis: b_emphasis,
        ligatures: b_ligatures,
        outline: b_outline,
        shadow: b_shadow,
        emboss: b_emboss,
        engrave: b_engrave,
        text_effects: b_text_effects,
        lang: b_lang,
        no_proof: b_no_proof,
        rtl: b_rtl,
        cs: b_cs,
        font_cs: b_font_cs,
        font_ea: b_font_ea,
        font_ea_theme: b_font_ea_theme,
        size_cs: b_size_cs,
        bold_cs: b_bold_cs,
        italic_cs: b_italic_cs,
        lang_bidi: b_lang_bidi,
        lang_ea: b_lang_ea,
        east_asian_layout: b_east_asian_layout,
        link: _,
        ins: _,
        del: _,
        fmt_change: _,
    } = b;
    a_style == b_style
        && a_font == b_font
        && a_sym_font == b_sym_font
        && a_size == b_size
        && a_bold == b_bold
        && a_italic == b_italic
        && a_underline == b_underline
        && a_underline_color == b_underline_color
        && a_strike == b_strike
        && a_double_strike == b_double_strike
        && a_color == b_color
        && a_highlight == b_highlight
        && a_shading == b_shading
        && a_border == b_border
        && a_vert_align == b_vert_align
        && a_caps == b_caps
        && a_small_caps == b_small_caps
        && a_hidden == b_hidden
        && a_web_hidden == b_web_hidden
        && a_snap_to_grid == b_snap_to_grid
        && a_spacing == b_spacing
        && a_scale == b_scale
        && a_position == b_position
        && a_kern == b_kern
        && a_emphasis == b_emphasis
        && a_ligatures == b_ligatures
        && a_outline == b_outline
        && a_shadow == b_shadow
        && a_emboss == b_emboss
        && a_engrave == b_engrave
        && a_text_effects == b_text_effects
        && a_lang == b_lang
        && a_no_proof == b_no_proof
        && a_rtl == b_rtl
        && a_cs == b_cs
        && a_font_cs == b_font_cs
        && a_font_ea == b_font_ea
        && a_font_ea_theme == b_font_ea_theme
        && a_size_cs == b_size_cs
        && a_bold_cs == b_bold_cs
        && a_italic_cs == b_italic_cs
        && a_lang_bidi == b_lang_bidi
        && a_lang_ea == b_lang_ea
        && a_east_asian_layout == b_east_asian_layout
}

/// Heap payload bytes owned by `c`'s direct formatting fields (strings and boxed text effects,
/// excluding revision marks and nested `fmt_change`).
fn char_props_heap_bytes(c: &CharProps, include_link: bool) -> usize {
    let CharProps {
        style,
        font,
        sym_font,
        lang,
        font_cs,
        font_ea,
        lang_bidi,
        lang_ea,
        link,
        text_effects,
        size: _,
        bold: _,
        italic: _,
        underline: _,
        underline_color: _,
        strike: _,
        double_strike: _,
        color: _,
        highlight: _,
        shading: _,
        border: _,
        vert_align: _,
        caps: _,
        small_caps: _,
        hidden: _,
        web_hidden: _,
        snap_to_grid: _,
        spacing: _,
        scale: _,
        position: _,
        kern: _,
        emphasis: _,
        ligatures: _,
        outline: _,
        shadow: _,
        emboss: _,
        engrave: _,
        no_proof: _,
        rtl: _,
        cs: _,
        font_ea_theme: _,
        size_cs: _,
        bold_cs: _,
        italic_cs: _,
        east_asian_layout: _,
        ins: _,
        del: _,
        fmt_change: _,
    } = c;
    let mut bytes = 0usize;
    for s in [style, font, sym_font, lang, font_cs, font_ea, lang_bidi, lang_ea].into_iter().flatten() {
        bytes = bytes.saturating_add(s.len());
    }
    if include_link && let Some(link) = link {
        bytes = bytes.saturating_add(link.len());
    }
    if let Some(te) = text_effects {
        bytes = bytes.saturating_add(std::mem::size_of::<wordcraft_doc::wordart::TextEffects>());
        if let Some(wordcraft_doc::wordart::TextFill::Gradient { stops, .. }) = &te.fill {
            bytes = bytes.saturating_add(stops.len().saturating_mul(std::mem::size_of::<wordcraft_doc::wordart::GradStop>()));
        }
    }
    bytes
}

/// Whether `existing` equals `src` with revision marks `(ins, del)` and optional `fmt_change`
/// `(rev, old_src.formatting())`, checked without cloning.
fn run_matches_stripped(existing: &CharProps, src: &CharProps, rev: (Option<u32>, Option<u32>), fmt_change: Option<(u32, &CharProps)>) -> bool {
    if existing.ins != rev.0 || existing.del != rev.1 || existing.link != src.link || !same_char_formatting(existing, src) {
        return false;
    }
    match (existing.fmt_change.as_deref(), fmt_change) {
        (None, None) => true,
        (Some(ch), Some((fmt_rev, old_src))) => {
            ch.rev == fmt_rev
                && ch.old.link.is_none()
                && ch.old.ins.is_none()
                && ch.old.del.is_none()
                && ch.old.fmt_change.is_none()
                && same_char_formatting(&ch.old, old_src)
        }
        _ => false,
    }
}

/// Borrows the props of an output token: those of the source run it came from, or — never
/// expected, since [`tokens`] and [`lcs_ops`] consume both sides in step — the given fallback.
fn output_props_ref<'a>(side: &mut SideProps<'a>, t: Option<&Tok<'_>>, fallback: &'a CharProps) -> &'a CharProps {
    if t.is_none() {
        log::warn!("compare: a token range lookup missed; `tokens` and `lcs_ops` are out of step");
    }
    t.map(|t| side.run_props_of(t)).unwrap_or(fallback)
}

/// Extends `p.runs.last_mut()` when it already carries `src` stripped with revision marks `rev`,
/// or preflights `ctx`'s cumulative formatting-byte budget before cloning and pushing a new run.
fn push_run_stripped(
    ctx: &mut DiffCtx<'_>,
    p: &mut Paragraph,
    byte_len: usize,
    src: &CharProps,
    rev: (Option<u32>, Option<u32>),
) -> Result<(), CmdError> {
    if let Some(last) = p.runs.last_mut()
        && run_matches_stripped(&last.props, src, rev, None)
    {
        last.len += byte_len;
        return Ok(());
    }
    ctx.charge_fmt_bytes(char_props_heap_bytes(src, true))?;
    let props = CharProps { ins: rev.0, del: rev.1, fmt_change: None, ..src.clone() };
    p.runs.push(wordcraft_doc::para::Run { len: byte_len, props });
    Ok(())
}

/// Extends `p.runs.last_mut()` or preflights `ctx`'s cumulative formatting-byte budget before
/// materializing a `DiffOp::Same` run (and any `PropChange<CharProps>` old-formatting payload).
fn push_run_same(
    doc: &mut Document,
    ctx: &mut DiffCtx<'_>,
    p: &mut Paragraph,
    byte_len: usize,
    a_raw: Option<&CharProps>,
    b_raw: &CharProps,
) -> Result<(), CmdError> {
    if ctx.plain_revised {
        return push_run_stripped(ctx, p, byte_len, a_raw.unwrap_or(b_raw), (None, None));
    }
    if !ctx.opts.formatting {
        return push_run_stripped(ctx, p, byte_len, b_raw, (None, None));
    }
    let a_src = a_raw.unwrap_or(b_raw);
    if !same_char_formatting(a_src, b_raw) {
        if let Some(fmt_rev) = ctx.fmt_rev
            && let Some(last) = p.runs.last_mut()
            && run_matches_stripped(&last.props, b_raw, (None, None), Some((fmt_rev, a_src)))
        {
            last.len += byte_len;
            return Ok(());
        }
        let cost = char_props_heap_bytes(b_raw, true).saturating_add(effective_fmt_change_bytes(EffectiveFmtChange::NewOld(a_src)));
        ctx.charge_fmt_bytes(cost)?;
        let fmt_rev = format_revision(doc, ctx);
        let mut props = CharProps { ins: None, del: None, fmt_change: None, ..b_raw.clone() };
        props.fmt_change = wordcraft_doc::props::PropChange::boxed(fmt_rev, a_src.formatting());
        p.runs.push(wordcraft_doc::para::Run { len: byte_len, props });
        return Ok(());
    }
    push_run_stripped(ctx, p, byte_len, b_raw, (None, None))
}

/// Appends plain text `seg` (dropping any literal `OBJ` marker, matching [`Paragraph::insert_text`])
/// directly onto `p.text`/`p.runs` by extending or pushing only the final run in O(1), preflighting
/// `ctx`'s formatting-byte budget before cloning `src`.
fn append_text_run_stripped(
    ctx: &mut DiffCtx<'_>,
    p: &mut Paragraph,
    seg: &str,
    src: &CharProps,
    rev: (Option<u32>, Option<u32>),
) -> Result<bool, CmdError> {
    let clean: std::borrow::Cow<'_, str> = if seg.contains(OBJ) { seg.chars().filter(|c| *c != OBJ).collect::<String>().into() } else { seg.into() };
    if clean.is_empty() {
        return Ok(false);
    }
    push_run_stripped(ctx, p, clean.len(), src, rev)?;
    wordcraft_doc::work::steps(1);
    p.text.push_str(&clean);
    Ok(true)
}

/// Appends plain text `seg` for a matched (`DiffOp::Same`) slice directly onto `p.text`/`p.runs`,
/// preflighting `ctx`'s formatting-byte budget before cloning source properties.
fn append_text_run_same(
    doc: &mut Document,
    ctx: &mut DiffCtx<'_>,
    p: &mut Paragraph,
    seg: &str,
    a_raw: Option<&CharProps>,
    b_raw: &CharProps,
) -> Result<bool, CmdError> {
    let clean: std::borrow::Cow<'_, str> = if seg.contains(OBJ) { seg.chars().filter(|c| *c != OBJ).collect::<String>().into() } else { seg.into() };
    if clean.is_empty() {
        return Ok(false);
    }
    push_run_same(doc, ctx, p, clean.len(), a_raw, b_raw)?;
    wordcraft_doc::work::steps(1);
    p.text.push_str(&clean);
    Ok(true)
}

/// Add a token at the end of `p` with `src` stripped and revision marks `rev`.
///
/// `p` is built sequentially from `Paragraph::new()` inside `word_diff`, so appending text or an
/// inline object directly onto `p.text`/`p.objects`/`p.runs` preserves every `Paragraph` invariant
/// in O(1) without rescanning the prefix through `Paragraph::insert_text` or `objects_before`.
fn put_stripped(
    ctx: &mut DiffCtx<'_>,
    p: &mut Paragraph,
    t: Option<&Tok<'_>>,
    src: &CharProps,
    rev: (Option<u32>, Option<u32>),
) -> Result<(), CmdError> {
    match t {
        Some(Tok::Text(t, _, _)) => {
            if append_text_run_stripped(ctx, p, t, src, rev)? {
                p.touch();
            }
        }
        Some(Tok::Obj(o, _)) => {
            push_run_stripped(ctx, p, OBJ.len_utf8(), src, rev)?;
            let mut obj = (*o).clone();
            strip_object_revisions(&mut obj);
            p.text.push(OBJ);
            p.objects.push(obj);
            p.touch();
        }
        None => {}
    }
    Ok(())
}

/// Add a matched (`DiffOp::Same`) token at the end of `p`, preflighting `ctx`'s formatting-byte
/// budget before cloning either side's properties.
fn put_same(
    doc: &mut Document,
    ctx: &mut DiffCtx<'_>,
    p: &mut Paragraph,
    t: Option<&Tok<'_>>,
    a_raw: Option<&CharProps>,
    b_raw: &CharProps,
) -> Result<(), CmdError> {
    match t {
        Some(Tok::Text(t, _, _)) => {
            if append_text_run_same(doc, ctx, p, t, a_raw, b_raw)? {
                p.touch();
            }
        }
        Some(Tok::Obj(o, _)) => {
            push_run_same(doc, ctx, p, OBJ.len_utf8(), a_raw, b_raw)?;
            let mut obj = (*o).clone();
            strip_object_revisions(&mut obj);
            p.text.push(OBJ);
            p.objects.push(obj);
            p.touch();
        }
        None => {}
    }
    Ok(())
}

/// Emits `tok`'s text slice `slice_range` at the end of `p` with source formatting from `side` (or
/// `plain_fallback` when the revised side is plain text) and revision marks `(ins, del)`. When
/// `tok` carries source spans, each overlapping span takes its own source run's properties and
/// appends directly onto `p.text`/`p.runs` in O(1) per segment without rescanning existing runs.
fn emit_text_slice(
    ctx: &mut DiffCtx<'_>,
    p: &mut Paragraph,
    tok: &Tok<'_>,
    slice_range: std::ops::Range<usize>,
    side: &mut SideProps<'_>,
    plain_fallback: Option<&CharProps>,
    rev: (Option<u32>, Option<u32>),
) -> Result<(), CmdError> {
    let Tok::Text(text, range, spans) = tok else { return Ok(()) };
    let (lo_bound, hi_bound) = (slice_range.start, slice_range.end);
    let Some(slice) = text.get(lo_bound..hi_bound).filter(|s| !s.is_empty()) else { return Ok(()) };
    if let Some(fallback) = plain_fallback {
        if append_text_run_stripped(ctx, p, slice, fallback, rev)? {
            p.touch();
        }
        return Ok(());
    }
    if spans.is_empty() {
        let src = side.run_props(range.start);
        if append_text_run_stripped(ctx, p, slice, src, rev)? {
            p.touch();
        }
        return Ok(());
    }
    let mut appended = false;
    for sp in spans {
        let lo = sp.text.start.max(lo_bound);
        let hi = sp.text.end.min(hi_bound);
        if lo < hi
            && let Some(seg) = text.get(lo..hi)
        {
            let src = side.run_props(sp.src);
            appended |= append_text_run_stripped(ctx, p, seg, src, rev)?;
        }
    }
    if appended {
        p.touch();
    }
    Ok(())
}

/// Walks the normalized character positions of a text slice, yielding the starting byte offset
/// in the source token for each normalized character (expanding 1-to-many lowercase mappings).
struct NormCharPosIter<'a> {
    chars: std::str::CharIndices<'a>,
    case_sensitive: bool,
    cur_lower: Option<(usize, std::char::ToLowercase)>,
    base_offset: usize,
}

impl<'a> NormCharPosIter<'a> {
    fn new(slice: &'a str, base_offset: usize, case_sensitive: bool) -> Self {
        Self { chars: slice.char_indices(), case_sensitive, cur_lower: None, base_offset }
    }
}

impl Iterator for NormCharPosIter<'_> {
    type Item = usize;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some((src, lower)) = &mut self.cur_lower {
                if lower.next().is_some() {
                    return Some(*src);
                }
                self.cur_lower = None;
            }
            let (rel, ch) = self.chars.next()?;
            let src = self.base_offset + rel;
            if self.case_sensitive {
                return Some(src);
            }
            self.cur_lower = Some((src, ch.to_lowercase()));
        }
    }
}

fn next_ws_chunk(s: &str, pos: usize, end: usize, ws: bool) -> std::ops::Range<usize> {
    let slice = s.get(pos..end).unwrap_or("");
    let len = slice.char_indices().find(|&(_, c)| c.is_whitespace() != ws).map_or(slice.len(), |(i, _)| i);
    pos..pos + len
}

/// Whether `text_b` has a leading or trailing whitespace edge where `text_a` has none.
fn has_unmatched_ws_edge(text_a: &str, text_b: &str) -> bool {
    (!text_a.starts_with(char::is_whitespace) && text_b.starts_with(char::is_whitespace))
        || (!text_a.ends_with(char::is_whitespace) && text_b.ends_with(char::is_whitespace))
}

/// Buffers contiguous revised-token characters that share the same `(ia, ib)` source span pair
/// (or the same `ib` alone when formatting tracking is disabled on a document revised side, or
/// when a revised slice has no original plain-text counterpart) so each maximal constant-style
/// slice emits in one O(1) run append.
struct SpanEmitter<'t> {
    text_a: &'t str,
    text_b: &'t str,
    a_spans: &'t [TokSpan],
    b_spans: &'t [TokSpan],
    ia: usize,
    ib: usize,
    pending: Option<(Option<usize>, usize, std::ops::Range<usize>)>,
    appended: bool,
}

impl<'t> SpanEmitter<'t> {
    fn new(text_a: &'t str, text_b: &'t str, a_spans: &'t [TokSpan], b_spans: &'t [TokSpan]) -> Self {
        Self { text_a, text_b, a_spans, b_spans, ia: 0, ib: 0, pending: None, appended: false }
    }

    fn flush(&mut self, out: &mut SameTextEmit<'_, '_, '_, '_>) -> Result<(), CmdError> {
        if let Some((ia, ib, range)) = self.pending.take()
            && let Some(seg) = self.text_b.get(range)
        {
            let a_raw = ia.map(|idx| out.a_props.run_props(self.a_spans[idx].src));
            let b_raw = out.b_props.run_props(self.b_spans[ib].src);
            self.appended |= append_text_run_same(out.doc, out.ctx, out.p, seg, a_raw, b_raw)?;
        }
        Ok(())
    }

    fn push(&mut self, out: &mut SameTextEmit<'_, '_, '_, '_>, a_pos: Option<usize>, b_range: std::ops::Range<usize>) -> Result<(), CmdError> {
        if b_range.is_empty() {
            return Ok(());
        }
        let track_a = out.ctx.plain_revised || out.ctx.opts.formatting;
        let cur_ia = if track_a {
            a_pos.map(|pos| {
                while self.ia + 1 < self.a_spans.len() && self.a_spans[self.ia].text.end <= pos {
                    self.ia += 1;
                }
                self.ia
            })
        } else {
            None
        };
        while self.ib + 1 < self.b_spans.len() && self.b_spans[self.ib].text.end <= b_range.start {
            self.ib += 1;
        }
        if let Some((ia, ib, ref mut range)) = self.pending
            && ia == cur_ia
            && ib == self.ib
            && range.end == b_range.start
        {
            range.end = b_range.end;
            return Ok(());
        }
        self.flush(out)?;
        self.pending = Some((cur_ia, self.ib, b_range));
        Ok(())
    }
}

struct SameTextEmit<'a, 'c, 'p, 'q> {
    doc: &'a mut Document,
    ctx: &'a mut DiffCtx<'c>,
    p: &'a mut Paragraph,
    a_props: &'a mut SideProps<'p>,
    b_props: &'a mut SideProps<'q>,
}

impl SameTextEmit<'_, '_, '_, '_> {
    fn align_norm_text(
        &mut self,
        em: &mut SpanEmitter<'_>,
        a_range: std::ops::Range<usize>,
        b_range: std::ops::Range<usize>,
    ) -> Result<(), CmdError> {
        let case_sensitive = self.ctx.opts.case;
        let slice_a = em.text_a.get(a_range.clone()).unwrap_or("");
        let slice_b = em.text_b.get(b_range.clone()).unwrap_or("");
        let mut a_norm = NormCharPosIter::new(slice_a, a_range.start, case_sensitive);
        let mut last_a = None;
        for (rel_b, ch_b) in slice_b.char_indices() {
            let b_start = b_range.start + rel_b;
            let b_end = b_start + ch_b.len_utf8();
            let a_pos = if case_sensitive {
                if let Some(pos) = a_norm.next() {
                    last_a = Some(pos);
                }
                last_a
            } else {
                let mut first_a = None;
                for _ in ch_b.to_lowercase() {
                    if let Some(pos) = a_norm.next() {
                        last_a = Some(pos);
                        first_a.get_or_insert(pos);
                    }
                }
                first_a.or(last_a)
            };
            em.push(self, a_pos, b_start..b_end)?;
        }
        Ok(())
    }

    fn align_ws(&mut self, em: &mut SpanEmitter<'_>, a_range: std::ops::Range<usize>, b_range: std::ops::Range<usize>) -> Result<(), CmdError> {
        let slice_a = em.text_a.get(a_range.clone()).unwrap_or("");
        let slice_b = em.text_b.get(b_range.clone()).unwrap_or("");
        let mut a_chars = slice_a.char_indices();
        let mut last_a = None;
        for (rel_b, ch_b) in slice_b.char_indices() {
            let b_start = b_range.start + rel_b;
            let b_end = b_start + ch_b.len_utf8();
            if let Some((rel_a, _)) = a_chars.next() {
                last_a = Some(a_range.start + rel_a);
            }
            em.push(self, last_a, b_start..b_end)?;
        }
        Ok(())
    }

    fn emit_same_text(&mut self, tok_a: &Tok<'_>, tok_b: &Tok<'_>) -> Result<(), CmdError> {
        let (Tok::Text(text_a, range_a, spans_a), Tok::Text(text_b, range_b, spans_b)) = (tok_a, tok_b) else {
            return Ok(());
        };
        let single_a = [TokSpan { text: 0..text_a.len(), src: range_a.start }];
        let single_b = [TokSpan { text: 0..text_b.len(), src: range_b.start }];
        let a_spans = if spans_a.is_empty() { &single_a[..] } else { spans_a.as_slice() };
        let b_spans = if spans_b.is_empty() { &single_b[..] } else { spans_b.as_slice() };
        let mut em = SpanEmitter::new(text_a, text_b, a_spans, b_spans);
        if self.ctx.opts.white_space {
            self.align_norm_text(&mut em, 0..text_a.len(), 0..text_b.len())?;
        } else {
            let lead_a = next_ws_chunk(text_a, 0, text_a.len(), true);
            let lead_b = next_ws_chunk(text_b, 0, text_b.len(), true);
            self.align_ws(&mut em, lead_a.clone(), lead_b.clone())?;

            let core_a_end = text_a.trim_end_matches(char::is_whitespace).len().max(lead_a.end);
            let core_b_end = text_b.trim_end_matches(char::is_whitespace).len().max(lead_b.end);
            let mut pos_a = lead_a.end;
            let mut pos_b = lead_b.end;
            let mut in_ws = false;
            while pos_b < core_b_end {
                let chunk_a = next_ws_chunk(text_a, pos_a, core_a_end, in_ws);
                let chunk_b = next_ws_chunk(text_b, pos_b, core_b_end, in_ws);
                if in_ws {
                    self.align_ws(&mut em, chunk_a.clone(), chunk_b.clone())?;
                } else {
                    self.align_norm_text(&mut em, chunk_a.clone(), chunk_b.clone())?;
                }
                pos_a = chunk_a.end;
                pos_b = chunk_b.end;
                in_ws = !in_ws;
            }

            if core_b_end < text_b.len() {
                self.align_ws(&mut em, core_a_end..text_a.len(), core_b_end..text_b.len())?;
            }
        }
        em.flush(self)?;
        if em.appended {
            self.p.touch();
        }
        Ok(())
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

/// Diffs two matched paragraphs either at word granularity or at character granularity according
/// to `ctx.opts.characters`. When character-level diff is requested but either paragraph exceeds
/// [`MAX_CHAR_DIFF`] characters, falls back to word-level diff and increments `ctx.char_fallbacks`
/// so callers can discover the fallback.
fn word_diff(doc: &mut Document, a: &Paragraph, b: &Paragraph, ctx: &mut DiffCtx<'_>) -> Result<Paragraph, CmdError> {
    let chars = if ctx.opts.characters {
        if para_exceeds_char_limit(a, MAX_CHAR_DIFF) || para_exceeds_char_limit(b, MAX_CHAR_DIFF) {
            *ctx.char_fallbacks = ctx.char_fallbacks.saturating_add(1);
            false
        } else {
            true
        }
    } else {
        false
    };
    let plain_revised = ctx.plain_revised;
    let (ruby_a, ruby_b) = (has_ruby_ws_boundary(a, ctx.opts), has_ruby_ws_boundary(b, ctx.opts));
    // Span tracking is a pair-level decision: `Same` emission pairs spans from both sides, so
    // if either paragraph needs them the other must collect them too, even though Ruby
    // whitespace handling itself stays side-specific (`ruby_a` / `ruby_b` above).
    let track_spans = ruby_a || ruby_b;
    let (ta, tb) = (tokens(a, chars, ruby_a, track_spans), tokens(b, chars, ruby_b, track_spans));
    let (bounds_a, bounds_b) =
        (if ruby_a { token_ruby_boundaries(&ta) } else { Vec::new() }, if ruby_b { token_ruby_boundaries(&tb) } else { Vec::new() });
    let (mut a_props, mut b_props) = (SideProps::new(a), SideProps::new(b));
    let (ka, kb) = (word_diff_keys(&doc.parts, ctx.opts, &ta, &bounds_a), word_diff_keys(&doc.parts, ctx.opts, &tb, &bounds_b));
    let mut ops: Vec<DiffOp> = lcs_ops_by(&ka, &kb, ctx.budget, Key::matches).into_iter().map(DiffOp::from_op).collect();
    if ruby_a && ruby_b {
        ops = resolve_ruby_boundary_ws(&ops, &ta, &bounds_a, &tb, &bounds_b);
    }
    // Only at character granularity: a matched whole word almost never happens by coincidence,
    // but a matched single character very often does (digits, punctuation), so only there does
    // a short interior match need folding back into its surrounding edit. Matched atomic objects
    // (such as Ruby guides) stay anchors and are never folded into a replacement.
    if chars {
        ops = collapse_noise_matches_diff(&ops, |idx| matches!(ta.get(idx), Some(Tok::Obj(..))));
        if ruby_a && ruby_b {
            ops = resolve_ruby_boundary_ws(&ops, &ta, &bounds_a, &tb, &bounds_b);
        }
    }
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
    p.mark = if plain_revised {
        CharProps { ins: None, del: None, fmt_change: None, ..a.mark.clone() }
    } else {
        CharProps { ins: None, del: None, fmt_change: None, ..b.mark.clone() }
    };
    if ctx.opts.formatting && !plain_revised && !same_char_formatting(&a.mark, &p.mark) {
        let cost = effective_fmt_change_bytes(EffectiveFmtChange::NewOld(&a.mark));
        ctx.charge_fmt_bytes(cost)?;
        let fmt_rev = format_revision(doc, ctx);
        p.mark.fmt_change = wordcraft_doc::props::PropChange::boxed(fmt_rev, a.mark.formatting());
    }
    let default_props = CharProps::default();
    let fallback: &CharProps = a.runs.first().map_or(&default_props, |r| &r.props);
    let fallback_b: &CharProps = b.runs.first().map_or(&default_props, |r| &r.props);
    let (mut i, mut j) = (0, 0);
    for op in ops {
        match op {
            DiffOp::Same => {
                // Equal as compared (perhaps up to case or spacing): the revised text, but the
                // formatting of the run it stands for. For a document revised side that is the
                // revised run, as issue #3749 prescribes ("Copy unchanged tokens from the revised
                // paragraph with their own properties"), recording a formatting revision when
                // `ctx.opts.formatting` is enabled so Reject All restores the original formatting;
                // a plain-text revised side has no runs to speak of, so the original run's
                // formatting is kept instead.
                if let (Some(tok_a @ Tok::Text(text_a, _, spans_a)), Some(tok_b @ Tok::Text(text_b, _, spans_b))) = (ta.get(i), tb.get(j))
                    && (!spans_a.is_empty() || !spans_b.is_empty() || (!ctx.opts.white_space && has_unmatched_ws_edge(text_a, text_b)))
                {
                    SameTextEmit { doc, ctx, p: &mut p, a_props: &mut a_props, b_props: &mut b_props }.emit_same_text(tok_a, tok_b)?;
                } else {
                    let a_raw = if plain_revised || ctx.opts.formatting { Some(output_props_ref(&mut a_props, ta.get(i), fallback)) } else { None };
                    let b_raw = if plain_revised { fallback_b } else { output_props_ref(&mut b_props, tb.get(j), fallback_b) };
                    put_same(doc, ctx, &mut p, tb.get(j), a_raw, b_raw)?;
                }
                i += 1;
                j += 1;
            }
            DiffOp::Del => {
                if let Some(tok @ Tok::Text(text, _, spans)) = ta.get(i)
                    && !spans.is_empty()
                {
                    emit_text_slice(ctx, &mut p, tok, 0..text.len(), &mut a_props, None, (None, Some(ctx.del)))?;
                } else {
                    let src = output_props_ref(&mut a_props, ta.get(i), fallback);
                    put_stripped(ctx, &mut p, ta.get(i), src, (None, Some(ctx.del)))?;
                }
                i += 1;
            }
            DiffOp::Ins => {
                if let Some(tok @ Tok::Text(text, _, spans)) = tb.get(j)
                    && !spans.is_empty()
                {
                    emit_text_slice(ctx, &mut p, tok, 0..text.len(), &mut b_props, None, (Some(ctx.ins), None))?;
                } else {
                    let src = tb.get(j).map(|t| b_props.run_props_of(t)).unwrap_or(fallback);
                    put_stripped(ctx, &mut p, tb.get(j), src, (Some(ctx.ins), None))?;
                }
                j += 1;
            }
            DiffOp::IgnoreDel => {
                i += 1;
            }
            DiffOp::KeepIns => {
                if let Some(tok @ Tok::Text(text, _, spans)) = tb.get(j)
                    && !spans.is_empty()
                {
                    emit_text_slice(ctx, &mut p, tok, 0..text.len(), &mut b_props, plain_revised.then_some(fallback), (None, None))?;
                } else {
                    let src = if plain_revised { fallback } else { output_props_ref(&mut b_props, tb.get(j), fallback_b) };
                    put_stripped(ctx, &mut p, tb.get(j), src, (None, None))?;
                }
                j += 1;
            }
            DiffOp::DelTrimTrailWs => {
                if let Some(tok) = ta.get(i)
                    && let Some(split) = text_trail_ws_split(tok)
                {
                    emit_text_slice(ctx, &mut p, tok, 0..split, &mut a_props, None, (None, Some(ctx.del)))?;
                } else if let Some(tok @ Tok::Text(text, _, spans)) = ta.get(i)
                    && !spans.is_empty()
                {
                    emit_text_slice(ctx, &mut p, tok, 0..text.len(), &mut a_props, None, (None, Some(ctx.del)))?;
                } else {
                    let src = output_props_ref(&mut a_props, ta.get(i), fallback);
                    put_stripped(ctx, &mut p, ta.get(i), src, (None, Some(ctx.del)))?;
                }
                i += 1;
            }
            DiffOp::InsKeepTrailWs => {
                if let Some(tok @ Tok::Text(text, _, _)) = tb.get(j)
                    && let Some(split) = text_trail_ws_split(tok)
                {
                    emit_text_slice(ctx, &mut p, tok, 0..split, &mut b_props, None, (Some(ctx.ins), None))?;
                    emit_text_slice(ctx, &mut p, tok, split..text.len(), &mut b_props, plain_revised.then_some(fallback), (None, None))?;
                } else if let Some(tok @ Tok::Text(text, _, spans)) = tb.get(j)
                    && !spans.is_empty()
                {
                    emit_text_slice(ctx, &mut p, tok, 0..text.len(), &mut b_props, None, (Some(ctx.ins), None))?;
                } else {
                    let src = tb.get(j).map(|t| b_props.run_props_of(t)).unwrap_or(fallback);
                    put_stripped(ctx, &mut p, tb.get(j), src, (Some(ctx.ins), None))?;
                }
                j += 1;
            }
        }
    }
    Ok(p)
}
