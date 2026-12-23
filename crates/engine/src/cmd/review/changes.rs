use super::{CmdError, CmdResult, InlineObject, Paragraph, Pos, Selection, Session, StoryRef, Value, fmt_revisions, json, p, pos_json, sel_result};
use wordcraft_doc::Document;

#[derive(Clone, Copy)]
enum Resolution<'a> {
    AcceptSelection(&'a std::collections::BTreeSet<u32>),
    AcceptAll,
    Reject,
}

impl Resolution<'_> {
    fn accepts(self) -> bool {
        !matches!(self, Self::Reject)
    }

    fn removes(self, inserted: bool, deletion: Option<u32>) -> bool {
        match self {
            // The Reviewing Pane lists a doubly marked range as an insertion.
            // A move source must still go away when its destination is accepted.
            Self::AcceptSelection(moves) => deletion.is_some_and(|id| !inserted || moves.contains(&id)),
            Self::AcceptAll => deletion.is_some(),
            Self::Reject => inserted,
        }
    }
}

/// Accept or reject the tracked formatting and text of `from..to` in one paragraph (not its mark).
fn resolve_runs(para: &mut wordcraft_doc::Paragraph, from: usize, to: usize, props: bool, resolution: Resolution<'_>) -> Result<(), CmdError> {
    let accept = resolution.accepts();
    if props && (para.props.fmt_change.is_some() || para.props.num_change.is_some()) {
        fmt_revisions::resolve_para(&mut para.props, accept);
        para.touch();
    }
    let ranges: Vec<(usize, usize, bool, Option<u32>, bool)> = para
        .run_ranges()
        .filter(|(r, _)| r.end > from && r.start < to)
        .map(|(r, c)| (r.start.max(from), r.end.min(to), c.ins.is_some(), c.del, c.fmt_change.is_some()))
        .collect();
    for (a, b, ins, del, fmt) in ranges.into_iter().rev() {
        if resolution.removes(ins, del) {
            para.delete(a, b)?;
        } else if ins || del.is_some() || fmt {
            para.format(a, b, &|c| {
                c.ins = None;
                c.del = None;
                fmt_revisions::resolve_char(c, accept);
            })?;
        }
    }
    Ok(())
}

/// Accept or reject a revision range in one paragraph; `mark` includes its paragraph mark (and
/// the section break on it), `props` the paragraph's own formatting change. If the next
/// paragraph moves into this path, return how many bytes of this paragraph precede it.
fn resolve_para(
    s: &mut Session,
    story: StoryRef,
    path: &wordcraft_doc::Path,
    (from, to): (usize, usize),
    (mark, props): (bool, bool),
    resolution: Resolution<'_>,
) -> Result<Option<usize>, CmdError> {
    let accept = resolution.accepts();
    let para = s.doc.para_mut(story, path)?;
    resolve_runs(para, from, to, props, resolution)?;
    if !mark {
        return Ok(None);
    }
    if para.mark.fmt_change.is_some() || para.section.as_ref().is_some_and(|x| x.fmt_change.is_some()) {
        fmt_revisions::resolve_char(&mut para.mark, accept);
        if let Some(sec) = para.section.as_deref_mut() {
            fmt_revisions::resolve_section(sec, accept);
        }
        para.touch();
    }
    let (ins, del) = (para.mark.ins, para.mark.del);
    if ins.is_none() && del.is_none() {
        return Ok(None);
    }
    let prefix_len = para.len();
    // An inserted paragraph mark that is rejected, or a deleted one that is accepted, goes away:
    // the next paragraph joins this one (the split is undone). A paragraph left empty goes away
    // whole, so the next one keeps its own style and numbering, as in Word. The end mark of a
    // story or cell has no follower to join here; `resolve_all` removes the whole paragraph
    // instead when one is left over (see `remove_trailing_para`). An empty paragraph whose mark
    // carries a section break goes whole too: its section joins the following one, as when the
    // break is deleted (#5667). Joining instead gave the next paragraph its properties.
    if resolution.removes(ins.is_some(), del) {
        let sectioned = story == StoryRef::Body
            && path.0.len() == 1
            && s.doc.para(story, path).is_some_and(|p| p.is_empty() && p.section.is_some())
            && crate::cmd::has_next_para(s, story, path);
        if sectioned {
            s.doc.remove_section_break(path.last());
        }
        if crate::cmd::remove_empty_para(s, story, path)? {
            return Ok(Some(0));
        }
        if crate::cmd::join_next_para(s, story, path)? {
            return Ok(Some(prefix_len));
        }
    }
    let para = s.doc.para_mut(story, path)?;
    para.mark.ins = None;
    para.mark.del = None;
    para.touch();
    Ok(None)
}

/// Remove the whole paragraph at `path` when a whole-paragraph revision on its mark resolved to
/// removal and it is the last paragraph in its container and carries no section break: it goes
/// away, as long as the container keeps another paragraph (a story or cell must never end up
/// with none). `false`, changing nothing, otherwise.
fn remove_trailing_para(s: &mut Session, story: StoryRef, path: &wordcraft_doc::Path) -> Result<bool, CmdError> {
    let Some(p) = s.doc.para(story, path) else { return Ok(false) };
    if !p.is_empty() || p.section.is_some() {
        return Ok(false);
    }
    let Some(container) = s.doc.container(story, path) else { return Ok(false) };
    if container.iter().filter(|b| b.as_para().is_some()).count() <= 1 {
        return Ok(false);
    }
    s.doc.remove_block(story, path)?;
    Ok(true)
}

/// Accept or reject the changes of the table cell `path` is in: the table's, its row's and the
/// cell's own. Returns whether there were any.
fn resolve_cell(s: &mut Session, story: StoryRef, path: &wordcraft_doc::Path, accept: bool) -> Result<bool, CmdError> {
    let Some((tp, r, c)) = path.cell() else { return Ok(false) };
    let has = s.doc.table(story, &tp).is_some_and(|t| {
        let row = t.rows.get(r);
        t.props.fmt_change.is_some()
            || row.is_some_and(|x| x.props.fmt_change.is_some())
            || row.and_then(|x| x.cells.get(c)).is_some_and(|x| x.props.fmt_change.is_some() || x.props.merge_change.is_some())
    });
    if !has {
        return Ok(false);
    }
    let t = s.doc.table_mut(story, &tp)?;
    fmt_revisions::resolve_table(t, accept);
    if let Some(row) = t.rows.get_mut(r) {
        fmt_revisions::resolve_row(row, accept);
        if let Some(cell) = row.cells.get_mut(c) {
            fmt_revisions::resolve_cell(cell, accept);
        }
    }
    Ok(true)
}

/// Accept or reject every style-definition change when the whole body is selected. A text range
/// that merely begins at the document start must not resolve unrelated style revisions.
fn resolve_styles_sel(s: &mut Session, whole_body: bool, accept: bool) -> Result<bool, CmdError> {
    if !whole_body {
        return Ok(false);
    }
    if !s.doc.styles.styles.iter().any(|st| st.para_change.is_some() || st.chr_change.is_some()) {
        return Ok(false);
    }
    for st in &mut std::sync::Arc::make_mut(&mut s.doc.styles).styles {
        fmt_revisions::resolve_style(st, accept);
    }
    Ok(true)
}

/// The change Next / Previous Change selected when the selection alone can't say which one it is,
/// for the Accept or Reject that follows, while the selection stays where the navigation left it:
/// a style-definition change (`style`; every one sits at the same collapsed anchor at the start
/// of the document, #2697), or a table's, row's or cell's change (`style` `None`: formatting, or
/// a cell's tracked merge or split, at the start of the cell, where tracked text may start too).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ReviewTarget {
    document: u64,
    sel: Selection,
    style: Option<String>,
    rev: Option<u32>,
    /// For a table's, row's or cell's change, which one: several share the cell's start, and
    /// one revision may have made more than one of them.
    pub(crate) scope: Option<Scope>,
}

/// Which non-text tracked change a [`ReviewTarget`] points at: a table/row/cell change at a
/// cell start, or pending unbacked Compare header/footer layout flags at the document end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    Table,
    Row,
    Cell,
    Merge,
    CompareHf,
}

/// The navigated style, table, or Compare header/footer change, when the selection is still the
/// one navigation made.
fn navigated_target(s: &Session) -> Option<ReviewTarget> {
    s.review_target.clone().filter(|t| t.document == s.document_id() && t.sel == s.sel)
}

/// Accept or reject the navigated style change alone: that revision in that style. Returns whether
/// it was still there.
fn resolve_style_change(s: &mut Session, style: &str, rev: u32, accept: bool) -> bool {
    let revs = |st: &wordcraft_doc::styles::Style| [st.para_change.as_ref().map(|c| c.rev), st.chr_change.as_ref().map(|c| c.rev)];
    if !s.doc.styles.styles.iter().any(|st| st.id == style && revs(st).contains(&Some(rev))) {
        return false;
    }
    for st in std::sync::Arc::make_mut(&mut s.doc.styles).styles.iter_mut().filter(|st| st.id == style) {
        fmt_revisions::resolve_style_rev(st, rev, accept);
    }
    true
}

/// Select change `c` and remember which style, table, or Compare header/footer target it is.
fn select_change(s: &mut Session, c: &Change) {
    s.sel = Selection { anchor: c.a.clone(), focus: c.b.clone() };
    s.review_target = (c.style.is_some() || c.scope.is_some()).then(|| ReviewTarget {
        document: s.document_id(),
        sel: s.sel.clone(),
        style: c.style.clone(),
        rev: c.rev,
        scope: c.scope,
    });
}

/// Whether `c` is the change target `t` names.
fn is_target(c: &Change, t: &ReviewTarget) -> bool {
    if t.scope == Some(Scope::CompareHf) {
        return c.scope == Some(Scope::CompareHf);
    }
    c.rev == t.rev && c.style == t.style && c.scope == t.scope && (t.style.is_some() || c.a == t.sel.anchor)
}

/// Accept or reject the one table, row or cell change `scope` of the table cell `path` is in.
/// Returns whether it was still there.
fn resolve_scope(s: &mut Session, story: StoryRef, path: &wordcraft_doc::Path, scope: Scope, accept: bool) -> Result<bool, CmdError> {
    let Some((tp, r, c)) = path.cell() else { return Ok(false) };
    let Some(t) = s.doc.table(story, &tp) else { return Ok(false) };
    let cell = t.rows.get(r).and_then(|x| x.cells.get(c));
    let there = match scope {
        Scope::Table => t.props.fmt_change.is_some(),
        Scope::Row => t.rows.get(r).is_some_and(|x| x.props.fmt_change.is_some()),
        Scope::Cell => cell.is_some_and(|x| x.props.fmt_change.is_some()),
        Scope::Merge => cell.is_some_and(|x| x.props.merge_change.is_some()),
        Scope::CompareHf => false,
    };
    if !there {
        return Ok(false);
    }
    let t = s.doc.table_mut(story, &tp)?;
    match scope {
        Scope::Table => fmt_revisions::resolve_table(t, accept),
        Scope::Row => {
            if let Some(row) = t.rows.get_mut(r) {
                fmt_revisions::resolve_row(row, accept);
            }
        }
        // The cell's formatting alone: a tracked merge it also has is a change of its own.
        Scope::Cell => {
            if let Some(cell) = t.rows.get_mut(r).and_then(|x| x.cells.get_mut(c)) {
                let merge = cell.props.merge_change.take();
                fmt_revisions::resolve_cell(cell, accept);
                cell.props.merge_change = merge;
            }
        }
        // Accepted or rejected alike, only the record goes: the cells stay as they are (Word).
        Scope::Merge => {
            if let Some(cell) = t.rows.get_mut(r).and_then(|x| x.cells.get_mut(c)) {
                cell.props.merge_change = None;
            }
        }
        Scope::CompareHf => {}
    }
    Ok(true)
}

/// A tracked change, for navigation and the Reviewing Pane: its range, kind (`insert`,
/// `delete`, `format`, `cellMerge`, `cellSplit`), revision, and for a formatting change the
/// properties it set; for a style-definition change, the style's id; whether it is a table's,
/// row's, cell's, or pending Compare header/footer change.
struct Change {
    a: Pos,
    b: Pos,
    kind: &'static str,
    rev: Option<u32>,
    props: Vec<Value>,
    style: Option<String>,
    pub(crate) scope: Option<Scope>,
}

impl Change {
    fn format(a: Pos, b: Pos, rev: u32, props: Vec<Value>) -> Change {
        Change { a, b, kind: "format", rev: Some(rev), props, style: None, scope: None }
    }
}

/// The tracked paragraph mark at the end of the paragraph at `path`, as a change range: from
/// the paragraph's end to the start of the next paragraph (or the end itself when none follows).
fn mark_change(s: &Session, story: StoryRef, path: &wordcraft_doc::Path) -> Option<Change> {
    let p = s.doc.para(story, path)?;
    let kind = run_kind(&s.doc, p.mark.ins, p.mark.del);
    if kind.is_empty() {
        return None;
    }
    let a = Pos { story, path: path.clone(), off: p.len() };
    let b = if crate::cmd::has_next_para(s, story, path) {
        Pos { story, path: path.with_last(path.last().saturating_add(1)), off: 0 }
    } else {
        a.clone()
    };
    Some(Change { a, b, kind, rev: p.mark.ins.or(p.mark.del), props: Vec::new(), style: None, scope: None })
}

/// The kind of an insertion / deletion change: `insert`, `delete`, or for one end of a move
/// `moveTo` / `moveFrom`; empty when neither.
fn run_kind(doc: &wordcraft_doc::Document, ins: Option<u32>, del: Option<u32>) -> &'static str {
    match (ins, del) {
        (Some(_), _) if doc.move_name(ins).is_some() => "moveTo",
        (Some(_), _) => "insert",
        (None, Some(_)) if doc.move_name(del).is_some() => "moveFrom",
        (None, Some(_)) => "delete",
        _ => "",
    }
}

/// The moves in the body, for balloons: where each end starts, its author, and whether it is
/// the source (`true`) or the destination.
pub fn move_changes(s: &Session) -> Vec<(Pos, String, bool)> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for c in changes(s) {
        let from = match c.kind {
            "moveFrom" => true,
            "moveTo" => false,
            _ => continue,
        };
        let rev = c.rev.and_then(|r| s.doc.revisions.get(r as usize));
        let name = rev.and_then(|r| r.move_name.clone()).unwrap_or_default();
        // One balloon per end (an end runs on across paragraphs).
        if seen.insert((name, from)) {
            out.push((c.a, rev.map(|r| r.author.clone()).unwrap_or_default(), from));
        }
    }
    out
}

/// Accept or reject the tracked text and paragraph marks of the top-level paragraphs in a block
/// list that is not a story (a note separator).
fn resolve_loose_blocks(blocks: &mut wordcraft_doc::Blocks, resolution: Resolution<'_>) -> Result<(), CmdError> {
    let accept = resolution.accepts();
    for b in blocks.iter_mut() {
        let wordcraft_doc::Block::Para(p) = std::sync::Arc::make_mut(b) else { continue };
        let len = p.len();
        resolve_runs(p, 0, len, true, resolution)?;
        if p.mark.fmt_change.is_some() || p.section.as_ref().is_some_and(|x| x.fmt_change.is_some()) {
            fmt_revisions::resolve_char(&mut p.mark, accept);
            if let Some(sec) = p.section.as_deref_mut() {
                fmt_revisions::resolve_section(sec, accept);
            }
        }
        // A mark can't be removed here (no neighbour to join), so it just stops being a revision.
        p.mark.ins = None;
        p.mark.del = None;
        p.touch();
    }
    fmt_revisions::resolve_containers(blocks, accept, 0);
    Ok(())
}

/// Byte offset after resolving the runs in the endpoint's original paragraph.
fn resolved_offset(s: &Session, end: &Pos, resolution: Resolution<'_>) -> usize {
    let Some(para) = s.doc.para_at(end) else { return end.off };
    let removed: usize = para
        .run_ranges()
        .filter(|(_, c)| resolution.removes(c.ins.is_some(), c.del))
        .map(|(range, _)| end.off.min(range.end).saturating_sub(range.start))
        .sum();
    end.off - removed
}

/// The next paragraph has moved into `path` (empty removal) or been appended to its surviving
/// prefix (join). Later siblings, including a table containing an endpoint, shift one block back.
fn remap_after_middle_paragraph(s: &mut Session, story: StoryRef, path: &wordcraft_doc::Path, prefix_len: usize, offsets: &mut [usize; 2]) {
    let depth = path.parent().len();
    for (end, offset) in [&mut s.sel.anchor, &mut s.sel.focus].into_iter().zip(offsets) {
        if end.story != story || !end.path.0.starts_with(path.parent()) {
            continue;
        }
        let Some(&block) = end.path.0.get(depth) else { continue };
        if block as usize > path.last() {
            let mut dest = end.path.clone();
            dest.0[depth] -= 1;
            // An endpoint in a terminal paragraph removed earlier still uses terminal clamping.
            if s.doc.para(story, &dest).is_none() {
                continue;
            }
            if &dest == path {
                *offset = offset.saturating_add(prefix_len);
            }
            end.path = dest;
        } else if &end.path == path {
            *offset = (*offset).min(prefix_len);
        } else {
            continue;
        }
        end.off = *offset;
    }
}

fn resolve_all(s: &mut Session, accept: bool) -> CmdResult {
    // Compare turns on Different first page / Different odd & even pages so the First and Even
    // stories it inserts can be shown; rejecting takes those stories back out, so the flags go
    // back to what they were. Accepting keeps them, as the revised document had them.
    //
    // Hydrate any unhydrated `compare_hf` entries onto their current sections before the
    // paragraph pass removes rejected blocks, then restore `title_page` after `resolve_section`
    // so section-formatting rejections never overwrite the restored flag.
    if accept {
        s.doc.apply_compare_hf_links(true);
        s.doc.clear_compare_hf();
    } else {
        s.doc.prepare_compare_hf_for_reject();
    }
    let resolution = if accept { Resolution::AcceptAll } else { Resolution::Reject };
    let mut offsets = [&s.sel.anchor, &s.sel.focus].map(|end| resolved_offset(s, end, resolution));
    s.sel.anchor.off = offsets[0];
    s.sel.focus.off = offsets[1];
    let stories: Vec<StoryRef> = std::iter::once(StoryRef::Body).chain(s.doc.parts.keys().map(|k| StoryRef::Part(*k))).collect();
    for st in stories {
        for path in s.doc.para_paths(st).into_iter().rev() {
            // A whole-paragraph mark that resolves to removal at the end of its container takes
            // the paragraph with it (there is no follower for `resolve_para` to join). A paragraph
            // followed by a table is not the end: removing it could make two tables adjacent.
            let is_last = s.doc.block(st, &path.with_last(path.last().saturating_add(1))).is_none();
            let trailing = is_last && s.doc.para(st, &path).is_some_and(|p| resolution.removes(p.mark.ins.is_some(), p.mark.del));
            let len = s.doc.para(st, &path).map(|p| p.len()).unwrap_or(0);
            let prefix_len = resolve_para(s, st, &path, (0, len), (true, true), resolution)?;
            if trailing && remove_trailing_para(s, st, &path)? {
                // Selection ends in the removed paragraph go to the end of the one before it;
                // keep that offset through any later remapping when earlier edits resolve.
                for (end, offset) in [&mut s.sel.anchor, &mut s.sel.focus].into_iter().zip(&mut offsets) {
                    if end.story == st && end.path == path {
                        *end = s.doc.clamp(&Pos { off: usize::MAX, ..end.clone() });
                        *offset = end.off;
                    }
                }
            }
            if let Some(prefix_len) = prefix_len {
                remap_after_middle_paragraph(s, st, &path, prefix_len, &mut offsets);
            }
        }
    }
    // Tables, rows, cells, sections and style definitions.
    fmt_revisions::resolve_containers(&mut s.doc.body, accept, 0);
    for part in s.doc.parts.values_mut() {
        fmt_revisions::resolve_containers(&mut part.blocks, accept, 0);
    }
    fmt_revisions::resolve_section(&mut s.doc.last_section, accept);
    if !accept {
        s.doc.restore_compare_hf();
    }
    if s.doc.styles.styles.iter().any(|st| st.para_change.is_some() || st.chr_change.is_some()) {
        for st in &mut std::sync::Arc::make_mut(&mut s.doc.styles).styles {
            fmt_revisions::resolve_style(st, accept);
        }
    }
    // The note separators are block lists of their own, not stories; they must not keep ids of
    // revisions that are about to be dropped.
    for sep in [&mut s.doc.footnote_separators, &mut s.doc.endnote_separators] {
        for blocks in [&mut sep.separator, &mut sep.continuation_separator, &mut sep.continuation_notice].into_iter().flatten() {
            resolve_loose_blocks(blocks, resolution)?;
        }
    }
    // Keep revision entries still referenced by surviving stories or metadata (e.g., Ruby or
    // content-control run properties) and compact/remap the table; clear it directly when none
    // survive.
    retain_referenced_revisions(&mut s.doc);
    s.clamp_selection();
    sel_result(s)
}

fn lookup_rev(idx: u32, remap: &[Option<u32>]) -> Option<u32> {
    remap.get(idx as usize).copied().flatten()
}

fn remap_opt_rev(slot: &mut Option<u32>, remap: &[Option<u32>]) -> bool {
    let Some(old) = *slot else { return false };
    let next = lookup_rev(old, remap);
    if next != *slot {
        *slot = next;
        true
    } else {
        false
    }
}

fn step_prop_change<'a, T>(
    slot: &'a mut Option<Box<wordcraft_doc::props::PropChange<T>>>,
    remap: &[Option<u32>],
    changed: &mut bool,
) -> Option<&'a mut T> {
    let old = slot.as_ref()?.rev;
    let Some(new) = lookup_rev(old, remap) else {
        *slot = None;
        *changed = true;
        return None;
    };
    let ch = slot.as_deref_mut()?;
    if ch.rev != new {
        ch.rev = new;
        *changed = true;
    }
    Some(&mut ch.old)
}

fn collect_char(mut c: &wordcraft_doc::CharProps, f: &mut impl FnMut(u32) -> bool) {
    loop {
        if let Some(i) = c.ins {
            f(i);
        }
        if let Some(i) = c.del {
            f(i);
        }
        let Some(ch) = c.fmt_change.as_deref() else { break };
        if !f(ch.rev) {
            break;
        }
        c = &ch.old;
    }
}

fn remap_char(mut c: &mut wordcraft_doc::CharProps, remap: &[Option<u32>]) -> bool {
    let mut changed = false;
    loop {
        changed |= remap_opt_rev(&mut c.ins, remap);
        changed |= remap_opt_rev(&mut c.del, remap);
        let Some(old) = step_prop_change(&mut c.fmt_change, remap, &mut changed) else { break };
        c = old;
    }
    changed
}

fn collect_para_props(mut p: &wordcraft_doc::ParaProps, f: &mut impl FnMut(u32) -> bool) {
    loop {
        if let Some(nc) = p.num_change.as_deref() {
            f(nc.rev);
        }
        let Some(ch) = p.fmt_change.as_deref() else { break };
        if !f(ch.rev) {
            break;
        }
        p = &ch.old;
    }
}

fn remap_para_props(mut p: &mut wordcraft_doc::ParaProps, remap: &[Option<u32>]) -> bool {
    let mut changed = false;
    loop {
        if let Some(old) = p.num_change.as_deref().map(|nc| nc.rev) {
            match lookup_rev(old, remap) {
                Some(new) => {
                    if let Some(nc) = p.num_change.as_deref_mut()
                        && nc.rev != new
                    {
                        nc.rev = new;
                        changed = true;
                    }
                }
                None => {
                    p.num_change = None;
                    changed = true;
                }
            }
        }
        let Some(old) = step_prop_change(&mut p.fmt_change, remap, &mut changed) else { break };
        p = old;
    }
    changed
}

fn collect_section(mut s: &wordcraft_doc::SectionProps, f: &mut impl FnMut(u32) -> bool) {
    while let Some(ch) = s.fmt_change.as_deref() {
        if !f(ch.rev) {
            break;
        }
        s = &ch.old;
    }
}

fn remap_section(mut s: &mut wordcraft_doc::SectionProps, remap: &[Option<u32>]) -> bool {
    let mut changed = false;
    while let Some(old) = step_prop_change(&mut s.fmt_change, remap, &mut changed) {
        s = old;
    }
    changed
}

fn collect_table_props(mut t: &wordcraft_doc::props::TableProps, f: &mut impl FnMut(u32) -> bool) {
    while let Some(ch) = t.fmt_change.as_deref() {
        if !f(ch.rev) {
            break;
        }
        t = &ch.old;
    }
}

fn remap_table_props(mut t: &mut wordcraft_doc::props::TableProps, remap: &[Option<u32>]) -> bool {
    let mut changed = false;
    while let Some(old) = step_prop_change(&mut t.fmt_change, remap, &mut changed) {
        t = old;
    }
    changed
}

fn collect_row_props(mut r: &wordcraft_doc::props::RowProps, f: &mut impl FnMut(u32) -> bool) {
    loop {
        if let Some(ex) = r.exceptions.as_deref() {
            collect_table_props(ex, f);
        }
        let Some(ch) = r.fmt_change.as_deref() else { break };
        if !f(ch.rev) {
            break;
        }
        r = &ch.old;
    }
}

fn remap_row_props(mut r: &mut wordcraft_doc::props::RowProps, remap: &[Option<u32>]) -> bool {
    let mut changed = false;
    loop {
        if let Some(ex) = r.exceptions.as_deref_mut() {
            changed |= remap_table_props(ex, remap);
        }
        let Some(old) = step_prop_change(&mut r.fmt_change, remap, &mut changed) else { break };
        r = old;
    }
    changed
}

// A cell's tracked merge, in the cell's properties as they are and in any it had before a
// formatting change (one is built without it, but one from elsewhere may hold it).
fn collect_cell_props(mut c: &wordcraft_doc::props::CellProps, f: &mut impl FnMut(u32) -> bool) {
    loop {
        if let Some(m) = c.merge_change {
            f(m.rev);
        }
        let Some(ch) = c.fmt_change.as_deref() else { break };
        if !f(ch.rev) {
            break;
        }
        c = &ch.old;
    }
}

fn remap_cell_props(mut c: &mut wordcraft_doc::props::CellProps, remap: &[Option<u32>]) -> bool {
    let mut changed = false;
    loop {
        if let Some(m) = c.merge_change {
            let next = lookup_rev(m.rev, remap).map(|rev| wordcraft_doc::props::CellMergeChange { rev, ..m });
            if next != c.merge_change {
                c.merge_change = next;
                changed = true;
            }
        }
        let Some(old) = step_prop_change(&mut c.fmt_change, remap, &mut changed) else { break };
        c = old;
    }
    changed
}

fn collect_leaf_object(obj: &InlineObject, f: &mut impl FnMut(u32) -> bool) {
    match obj {
        InlineObject::Ruby { props, .. } => collect_char(props, f),
        InlineObject::ControlStart { control } => {
            if let Some(rp) = &control.run_props {
                collect_char(rp, f);
            }
        }
        _ => {}
    }
}

fn collect_object(obj: &InlineObject, f: &mut impl FnMut(u32) -> bool) {
    let InlineObject::Group { children, .. } = obj else {
        collect_leaf_object(obj, f);
        return;
    };
    let mut stack = Vec::new();
    let mut cur = children.as_slice();
    loop {
        for ch in cur {
            match &ch.obj {
                InlineObject::Group { children: inner, .. } => {
                    if !inner.is_empty() {
                        stack.push(inner.as_slice());
                    }
                }
                other => collect_leaf_object(other, f),
            }
        }
        let Some(next) = stack.pop() else { break };
        cur = next;
    }
}

fn remap_leaf_object(obj: &mut InlineObject, remap: &[Option<u32>]) -> bool {
    match obj {
        InlineObject::Ruby { props, .. } => remap_char(props, remap),
        InlineObject::ControlStart { control } => control.run_props.as_mut().is_some_and(|rp| remap_char(rp, remap)),
        _ => false,
    }
}

fn remap_object(obj: &mut InlineObject, remap: &[Option<u32>]) -> bool {
    let InlineObject::Group { children, .. } = obj else {
        return remap_leaf_object(obj, remap);
    };
    let mut changed = false;
    let mut stack = Vec::new();
    let mut cur = children.as_mut_slice();
    loop {
        for ch in cur {
            match &mut ch.obj {
                InlineObject::Group { children: inner, .. } => {
                    if !inner.is_empty() {
                        stack.push(inner.as_mut_slice());
                    }
                }
                other => changed |= remap_leaf_object(other, remap),
            }
        }
        let Some(next) = stack.pop() else { break };
        cur = next;
    }
    changed
}

fn collect_controls(wrap: &wordcraft_doc::ControlWrap, f: &mut impl FnMut(u32) -> bool) {
    for c in &wrap.open {
        if let Some(rp) = &c.run_props {
            collect_char(rp, f);
        }
    }
}

fn remap_controls(wrap: &mut wordcraft_doc::ControlWrap, remap: &[Option<u32>]) -> bool {
    let mut changed = false;
    for c in &mut wrap.open {
        if let Some(rp) = &mut c.run_props {
            changed |= remap_char(rp, remap);
        }
    }
    changed
}

fn collect_para(p: &Paragraph, f: &mut impl FnMut(u32) -> bool) {
    collect_para_props(&p.props, f);
    for r in &p.runs {
        collect_char(&r.props, f);
    }
    collect_char(&p.mark, f);
    if let Some(sec) = p.section.as_deref() {
        collect_section(sec, f);
    }
    for obj in &p.objects {
        collect_object(obj, f);
    }
}

fn collect_table(table: &wordcraft_doc::table::Table, f: &mut impl FnMut(u32) -> bool) {
    let mut stack = Vec::new();
    let mut cur = table;
    loop {
        collect_table_props(&cur.props, f);
        collect_controls(&cur.controls, f);
        for row in &cur.rows {
            collect_row_props(&row.props, f);
            collect_controls(&row.controls, f);
            for cell in &row.cells {
                collect_cell_props(&cell.props, f);
                collect_controls(&cell.controls, f);
                for b in &cell.blocks {
                    match b.as_ref() {
                        wordcraft_doc::Block::Para(p) => collect_para(p, f),
                        wordcraft_doc::Block::Table(nested) => stack.push(nested),
                    }
                }
            }
        }
        let Some(next) = stack.pop() else { break };
        cur = next;
    }
}

fn collect_block(block: &wordcraft_doc::Block, f: &mut impl FnMut(u32) -> bool) {
    match block {
        wordcraft_doc::Block::Para(p) => collect_para(p, f),
        wordcraft_doc::Block::Table(t) => collect_table(t, f),
    }
}

fn collect_blocks(blocks: &wordcraft_doc::Blocks, f: &mut impl FnMut(u32) -> bool) {
    for b in blocks {
        collect_block(b, f);
    }
}

fn block_needs_rewrite(block: &wordcraft_doc::Block, remap: &[Option<u32>]) -> bool {
    let mut needs = false;
    collect_block(block, &mut |idx| {
        let next = lookup_rev(idx, remap);
        if next != Some(idx) {
            needs = true;
        }
        next.is_some()
    });
    needs
}

fn remap_blocks(blocks: &mut wordcraft_doc::Blocks, remap: &[Option<u32>]) {
    let mut stack: Vec<&mut std::sync::Arc<wordcraft_doc::Block>> = blocks.iter_mut().collect();
    while let Some(arc_b) = stack.pop() {
        if !block_needs_rewrite(arc_b, remap) {
            continue;
        }
        match std::sync::Arc::make_mut(arc_b) {
            wordcraft_doc::Block::Para(p) => {
                let mut changed = remap_para_props(&mut p.props, remap);
                for r in &mut p.runs {
                    changed |= remap_char(&mut r.props, remap);
                }
                changed |= remap_char(&mut p.mark, remap);
                if let Some(sec) = p.section.as_deref_mut() {
                    changed |= remap_section(sec, remap);
                }
                for obj in &mut p.objects {
                    changed |= remap_object(obj, remap);
                }
                if changed {
                    p.touch();
                }
            }
            wordcraft_doc::Block::Table(t) => {
                remap_table_props(&mut t.props, remap);
                remap_controls(&mut t.controls, remap);
                for row in &mut t.rows {
                    remap_row_props(&mut row.props, remap);
                    remap_controls(&mut row.controls, remap);
                    for cell in &mut row.cells {
                        remap_cell_props(&mut cell.props, remap);
                        remap_controls(&mut cell.controls, remap);
                        stack.extend(cell.blocks.iter_mut());
                    }
                }
            }
        }
    }
}

fn collect_styles(styles: &wordcraft_doc::styles::StyleSheet, f: &mut impl FnMut(u32) -> bool) {
    collect_char(&styles.default_chr, f);
    collect_para_props(&styles.default_para, f);
    for st in &styles.styles {
        collect_para_props(&st.para, f);
        collect_char(&st.chr, f);
        if let Some(ch) = st.para_change.as_deref()
            && f(ch.rev)
        {
            collect_para_props(&ch.old, f);
        }
        if let Some(ch) = st.chr_change.as_deref()
            && f(ch.rev)
        {
            collect_char(&ch.old, f);
        }
        if let Some(tbl) = &st.table {
            for c in [&tbl.header_chr, &tbl.band_chr, &tbl.first_col_chr, &tbl.total_chr, &tbl.last_col_chr, &tbl.col_band_chr] {
                collect_char(c, f);
            }
            for pf in tbl.regions.values() {
                collect_char(&pf.chr, f);
            }
        }
    }
}

fn remap_styles(styles: &mut std::sync::Arc<wordcraft_doc::styles::StyleSheet>, remap: &[Option<u32>]) {
    let mut needs = false;
    collect_styles(styles, &mut |idx| {
        let next = lookup_rev(idx, remap);
        if next != Some(idx) {
            needs = true;
        }
        next.is_some()
    });
    if !needs {
        return;
    }
    let styles = std::sync::Arc::make_mut(styles);
    remap_char(&mut styles.default_chr, remap);
    remap_para_props(&mut styles.default_para, remap);
    for st in &mut styles.styles {
        remap_para_props(&mut st.para, remap);
        remap_char(&mut st.chr, remap);
        let mut dummy = false;
        if let Some(old) = step_prop_change(&mut st.para_change, remap, &mut dummy) {
            remap_para_props(old, remap);
        }
        if let Some(old) = step_prop_change(&mut st.chr_change, remap, &mut dummy) {
            remap_char(old, remap);
        }
        if let Some(tbl) = &mut st.table {
            for c in
                [&mut tbl.header_chr, &mut tbl.band_chr, &mut tbl.first_col_chr, &mut tbl.total_chr, &mut tbl.last_col_chr, &mut tbl.col_band_chr]
            {
                remap_char(c, remap);
            }
            for pf in tbl.regions.values_mut() {
                remap_char(&mut pf.chr, remap);
            }
        }
    }
}

fn collect_numbering(numbering: &wordcraft_doc::numbering::Numbering, f: &mut impl FnMut(u32) -> bool) {
    for abs in &numbering.abstracts {
        for lvl in &abs.levels {
            collect_char(&lvl.chr, f);
        }
    }
    for num in &numbering.nums {
        for (_, lvl) in &num.level_overrides {
            collect_char(&lvl.chr, f);
        }
    }
}

fn remap_numbering(numbering: &mut std::sync::Arc<wordcraft_doc::numbering::Numbering>, remap: &[Option<u32>]) {
    let mut needs = false;
    collect_numbering(numbering, &mut |idx| {
        let next = lookup_rev(idx, remap);
        if next != Some(idx) {
            needs = true;
        }
        next.is_some()
    });
    if !needs {
        return;
    }
    let numbering = std::sync::Arc::make_mut(numbering);
    for abs in &mut numbering.abstracts {
        for lvl in &mut abs.levels {
            remap_char(&mut lvl.chr, remap);
        }
    }
    for num in &mut numbering.nums {
        for (_, lvl) in &mut num.level_overrides {
            remap_char(&mut lvl.chr, remap);
        }
    }
}

fn collect_doc_revisions(doc: &wordcraft_doc::Document, f: &mut impl FnMut(u32) -> bool) {
    collect_blocks(&doc.body, f);
    collect_section(&doc.last_section, f);
    for part in doc.parts.values() {
        collect_blocks(&part.blocks, f);
    }
    for sep in [&doc.footnote_separators, &doc.endnote_separators] {
        for blocks in [&sep.separator, &sep.continuation_separator, &sep.continuation_notice].into_iter().flatten() {
            collect_blocks(blocks, f);
        }
    }
    for bb in &doc.glossary {
        collect_blocks(&bb.blocks, f);
    }
    collect_styles(&doc.styles, f);
    collect_numbering(&doc.numbering, f);
}

fn rewrite_doc_revisions(doc: &mut wordcraft_doc::Document, remap: &[Option<u32>]) {
    remap_blocks(&mut doc.body, remap);
    remap_section(&mut doc.last_section, remap);
    for part in doc.parts.values_mut() {
        remap_blocks(&mut part.blocks, remap);
    }
    for sep in [&mut doc.footnote_separators, &mut doc.endnote_separators] {
        for blocks in [&mut sep.separator, &mut sep.continuation_separator, &mut sep.continuation_notice].into_iter().flatten() {
            remap_blocks(blocks, remap);
        }
    }
    for bb in &mut doc.glossary {
        remap_blocks(&mut bb.blocks, remap);
    }
    remap_styles(&mut doc.styles, remap);
    remap_numbering(&mut doc.numbering, remap);
}

/// Retain only revision entries still referenced by `doc`, compacting `doc.revisions` and remapping
/// surviving references (or clearing invalid out-of-bounds ones). On the common path with no
/// surviving references, the walk avoids heap allocation for paragraphs, non-nested tables, and
/// non-nested inline objects (an iterative stack allocates only for tables inside tables or groups
/// inside groups), `BTreeSet::new()` never allocates, and `doc.revisions.clear()` runs directly
/// without allocating `remap`/`kept` or running the rewrite pass.
fn retain_referenced_revisions(doc: &mut wordcraft_doc::Document) {
    let old_len = doc.revisions.len();
    let mut used = std::collections::BTreeSet::new();
    let mut has_invalid = false;
    // The callback returns whether the visited index is valid; PropChange walkers stop descending
    // into `ch.old` when an outer `ch.rev` is out of bounds because `step_prop_change` discards the
    // whole outer PropChange (including any nested indices buried inside it). That keeps the table
    // at its exact fixed point in a single pass.
    collect_doc_revisions(doc, &mut |idx| {
        if (idx as usize) < old_len {
            used.insert(idx);
            true
        } else {
            has_invalid = true;
            false
        }
    });
    if used.is_empty() && !has_invalid {
        doc.revisions.clear();
        return;
    }
    if !has_invalid && used.len() == old_len {
        return;
    }
    let mut remap = vec![None; old_len];
    let mut kept = Vec::with_capacity(used.len());
    let mut needs_rewrite = has_invalid;
    for old in used {
        let new = kept.len() as u32;
        remap[old as usize] = Some(new);
        if new != old {
            needs_rewrite = true;
        }
        kept.push(doc.revisions[old as usize].clone());
    }
    doc.revisions = kept;
    if needs_rewrite {
        rewrite_doc_revisions(doc, &remap);
    }
}

/// Accept or Reject All; with `stopTracking`, Track Changes is turned off as well.
pub(super) fn resolve_all_then(s: &mut Session, v: &Value, accept: bool) -> CmdResult {
    let out = resolve_all(s, accept)?;
    if p::bool(v, "stopTracking") == Some(true) {
        s.doc.settings.track_changes = false;
    }
    Ok(out)
}

/// Accept or Reject at the selection; with `next`, the next change is selected afterwards.
pub(super) fn resolve_sel_then(s: &mut Session, v: &Value, accept: bool) -> CmdResult {
    resolve_sel(s, accept, p::bool(v, "next") == Some(true))
}

/// The span of the tracked change around `off` in `p`: its run, joined across the comment anchors
/// that split one revision's text into several runs.
fn revision_span(p: &Paragraph, off: usize) -> Option<std::ops::Range<usize>> {
    let runs: Vec<_> = p.run_ranges().collect();
    let i = runs.iter().position(|(r, c)| r.start <= off && off <= r.end && (c.ins.is_some() || c.del.is_some() || c.fmt_change.is_some()))?;
    let (mut start, mut end) = (runs[i].0.start, runs[i].0.end);
    let key = (runs[i].1.ins, runs[i].1.del);
    if key == (None, None) {
        return Some(start..end);
    }
    // Comment anchors split a revision's text into several runs; the revision goes on past them.
    let is_anchor = |k: usize| matches!(p.object_at(runs[k].0.start), Some(InlineObject::CommentStart { .. } | InlineObject::CommentEnd { .. }));
    let same = |k: usize| (runs[k].1.ins, runs[k].1.del) == key;
    let mut k = i;
    while k > 0 {
        if same(k - 1) {
            k -= 1;
        } else if is_anchor(k - 1) && k > 1 && same(k - 2) {
            k -= 2;
        } else {
            break;
        }
        start = runs[k].0.start;
    }
    let mut k = i;
    while k + 1 < runs.len() {
        if same(k + 1) {
            k += 1;
        } else if is_anchor(k + 1) && k + 2 < runs.len() && same(k + 2) {
            k += 2;
        } else {
            break;
        }
        end = runs[k].0.end;
    }
    Some(start..end)
}

const MAX_TABLE_DEPTH: usize = 16;

/// Returns whether any table, row, or cell in `blocks` (recursing into nested cells) carries a
/// tracked property change.
fn blocks_have_table_revisions(blocks: &[std::sync::Arc<wordcraft_doc::Block>], depth: usize) -> bool {
    if depth > MAX_TABLE_DEPTH {
        return false;
    }
    blocks.iter().any(|b| match &**b {
        wordcraft_doc::Block::Para(_) => false,
        wordcraft_doc::Block::Table(t) => {
            t.props.fmt_change.is_some()
                || t.rows.iter().any(|row| {
                    row.props.fmt_change.is_some()
                        || row.props.exceptions.as_ref().is_some_and(|ex| ex.fmt_change.is_some())
                        || row.cells.iter().any(|c| {
                            c.props.fmt_change.is_some() || c.props.merge_change.is_some() || blocks_have_table_revisions(&c.blocks, depth + 1)
                        })
                })
        }
    })
}

fn story_has_revisions(doc: &Document, st: StoryRef) -> bool {
    let blocks = match st {
        StoryRef::Body => Some(&doc.body),
        StoryRef::Part(k) => doc.parts.get(&k).map(|p| &p.blocks),
    };
    if blocks.is_some_and(|bs| blocks_have_table_revisions(bs, 0)) {
        return true;
    }
    for path in doc.para_paths(st) {
        if let Some(p) = doc.para(st, &path) {
            if p.mark.ins.is_some()
                || p.mark.del.is_some()
                || p.mark.fmt_change.is_some()
                || p.props.fmt_change.is_some()
                || p.props.num_change.is_some()
                || p.section.as_ref().is_some_and(|x| x.fmt_change.is_some())
            {
                return true;
            }
            for (_, c) in p.run_ranges() {
                if c.ins.is_some() || c.del.is_some() || c.fmt_change.is_some() {
                    return true;
                }
            }
        }
    }
    false
}

/// Identifies pending Compare header/footer layout flags that are not backed by revisions in any
/// corresponding First or Even header/footer part. Returns `(unbacked_title_page_entries, even_odd_unbacked)`
/// where each title-page entry is `(sec_key, section_end, current_title_page)`.
fn unbacked_compare_hf(doc: &Document) -> (Vec<(Option<usize>, Option<usize>, bool)>, bool) {
    if doc.compare_hf.is_none() && !doc.has_live_compare_title_page() {
        return (Vec::new(), false);
    }
    let sections = doc.sections();
    let num_sections = sections.len();
    let mut sec_meta = Vec::with_capacity(num_sections);
    let mut any_even_has_rev = false;
    for (idx, (end, sec)) in sections.into_iter().enumerate() {
        let sec_key = (idx + 1 < num_sections).then_some(idx);
        let first_has_rev = [sec.headers.first, sec.footers.first].into_iter().flatten().any(|id| story_has_revisions(doc, StoryRef::Part(id)));
        let even_has_rev = [sec.headers.even, sec.footers.even].into_iter().flatten().any(|id| story_has_revisions(doc, StoryRef::Part(id)));
        any_even_has_rev |= even_has_rev;
        sec_meta.push((sec_key, end, sec.title_page, sec.compare_title_page.0.is_some(), first_has_rev));
    }

    let has_any_live_tag = doc.has_live_compare_title_page();
    let mut unbacked_tp = Vec::new();
    if has_any_live_tag {
        for &(sec_key, end, cur_tp, has_tag, first_has_rev) in &sec_meta {
            if has_tag && !first_has_rev {
                unbacked_tp.push((sec_key, Some(end), cur_tp));
            }
        }
    } else if let Some(flags) = doc.compare_hf.as_ref() {
        for &(sec_key, _) in &flags.title_page {
            match sec_meta.iter().find(|x| x.0 == sec_key) {
                Some(&(_, end, cur_tp, _, first_has_rev)) if !first_has_rev => {
                    unbacked_tp.push((sec_key, Some(end), cur_tp));
                }
                None => unbacked_tp.push((sec_key, None, false)),
                _ => {}
            }
        }
    }

    let even_odd_unbacked = doc.compare_hf.as_ref().is_some_and(|f| f.even_odd.is_some()) && !any_even_has_rev;
    (unbacked_tp, even_odd_unbacked)
}

/// Property descriptors for pending unbacked Compare header/footer flag changes, empty when none exist.
fn unbacked_compare_hf_props(doc: &Document) -> Vec<Value> {
    let (unbacked_tp, even_odd_unbacked) = unbacked_compare_hf(doc);
    let mut props = Vec::new();
    for &(_, _, cur_tp) in &unbacked_tp {
        let entry = json!({"prop": "titlePage", "value": cur_tp});
        if !props.contains(&entry) {
            props.push(entry);
        }
    }
    if even_odd_unbacked {
        props.push(json!({"prop": "evenOddHeaders", "value": doc.settings.even_odd_headers}));
    }
    props
}

/// Accepts or rejects only the pending Compare header/footer flags that are not backed by any
/// First/Even header/footer part revisions. Returns whether any flag change was resolved.
fn resolve_unbacked_compare_hf(doc: &mut Document, accept: bool) -> bool {
    let (unbacked_tp, even_odd_unbacked) = unbacked_compare_hf(doc);
    if unbacked_tp.is_empty() && !even_odd_unbacked {
        return false;
    }
    let has_any_live_tag = doc.has_live_compare_title_page();
    let mut used_section_tag = false;
    for (sec_key, end, _) in unbacked_tp {
        if let Some(end) = end {
            used_section_tag |= resolve_compare_hf_first_section(doc, sec_key, end, has_any_live_tag, accept);
        } else if !has_any_live_tag
            && let Some(flags) = doc.compare_hf.as_mut()
            && let Some(idx) = flags.title_page.iter().position(|(k, _)| *k == sec_key)
        {
            flags.title_page.remove(idx);
        }
    }
    if used_section_tag {
        doc.sync_compare_hf_title_page();
    }
    if even_odd_unbacked
        && let Some(flags) = doc.compare_hf.as_mut()
        && let Some(orig) = flags.even_odd.take()
        && !accept
    {
        doc.settings.even_odd_headers = orig;
    }
    if let Some(flags) = &doc.compare_hf
        && flags.title_page.is_empty()
        && flags.even_odd.is_none()
        && flags.links.is_empty()
    {
        doc.compare_hf = None;
    }
    true
}

#[cfg(test)]
fn doc_has_revisions(doc: &Document) -> bool {
    if story_has_revisions(doc, StoryRef::Body) {
        return true;
    }
    for &k in doc.parts.keys() {
        if story_has_revisions(doc, StoryRef::Part(k)) {
            return true;
        }
    }
    if doc.styles.styles.iter().any(|st| st.para_change.is_some() || st.chr_change.is_some()) {
        return true;
    }
    if doc.last_section.fmt_change.is_some() {
        return true;
    }
    false
}

/// Updates one section's Compare `title_page` state after resolving a First header/footer by
/// selection. Returns `true` when a live section tag was consumed.
fn resolve_compare_hf_first_section(doc: &mut Document, sec_key: Option<usize>, end: usize, has_any_live_tag: bool, accept: bool) -> bool {
    let tagged_orig = if sec_key.is_some() {
        if let Some(wordcraft_doc::Block::Para(p)) = doc.body.get_mut(end).map(std::sync::Arc::make_mut)
            && let Some(sec) = p.section.as_deref_mut()
        {
            sec.compare_title_page.0.take()
        } else {
            None
        }
    } else {
        doc.last_section.compare_title_page.0.take()
    };
    let used_section_tag = tagged_orig.is_some();
    let orig_tp = if let Some(orig) = tagged_orig {
        Some(orig)
    } else if !has_any_live_tag && let Some(flags) = doc.compare_hf.as_mut() {
        flags.title_page.iter().position(|(k, _)| *k == sec_key).map(|idx| flags.title_page.remove(idx).1)
    } else {
        None
    };
    if !accept && let Some(orig) = orig_tp {
        if sec_key.is_some() {
            if let Some(wordcraft_doc::Block::Para(p)) = doc.body.get_mut(end).map(std::sync::Arc::make_mut)
                && let Some(sec) = p.section.as_deref_mut()
            {
                sec.title_page = orig;
            }
        } else {
            doc.last_section.title_page = orig;
        }
    }
    used_section_tag
}

/// Updates Compare header/footer layout flags when selection-level Accept/Reject clears all
/// revisions in header/footer story `part_id`.
fn resolve_compare_hf_part(doc: &mut Document, part_id: u32, accept: bool) {
    let sec_parts: Vec<(usize, usize, Option<u32>, Option<u32>, Option<u32>, Option<u32>)> = doc
        .sections()
        .into_iter()
        .enumerate()
        .map(|(idx, (end, sec))| (idx, end, sec.headers.first, sec.footers.first, sec.headers.even, sec.footers.even))
        .collect();
    let num_sections = sec_parts.len();
    let mut matched_first = Vec::new();
    let mut matched_even = false;
    for &(sec_idx, end, h_first, f_first, h_even, f_even) in &sec_parts {
        let sec_key = (sec_idx + 1 < num_sections).then_some(sec_idx);
        if h_first == Some(part_id) || f_first == Some(part_id) {
            let other_first_has_rev =
                !accept && [h_first, f_first].into_iter().flatten().any(|id| id != part_id && story_has_revisions(doc, StoryRef::Part(id)));
            if !other_first_has_rev {
                matched_first.push((sec_key, end));
            }
        }
        if h_even == Some(part_id) || f_even == Some(part_id) {
            matched_even = true;
        }
    }
    if !matched_first.is_empty() {
        let has_any_live_tag = doc.has_live_compare_title_page();
        let mut used_section_tag = false;
        for (sec_key, end) in matched_first {
            used_section_tag |= resolve_compare_hf_first_section(doc, sec_key, end, has_any_live_tag, accept);
        }
        if used_section_tag {
            doc.sync_compare_hf_title_page();
        }
    }
    if matched_even {
        let any_even_has_rev = !accept
            && sec_parts
                .iter()
                .any(|&(_, _, _, _, h_even, f_even)| [h_even, f_even].into_iter().flatten().any(|id| story_has_revisions(doc, StoryRef::Part(id))));
        if let Some(flags) = doc.compare_hf.as_mut() {
            if accept {
                flags.even_odd = None;
            } else if !any_even_has_rev && let Some(orig) = flags.even_odd.take() {
                doc.settings.even_odd_headers = orig;
            }
        }
    }
    let mut matched_link_secs: Vec<(Option<usize>, bool, u8)> = Vec::new();
    for (sec_idx, (_, sec)) in doc.sections().into_iter().enumerate() {
        let sec_key = (sec_idx + 1 < num_sections).then_some(sec_idx);
        for (footer, set) in [(false, &sec.headers), (true, &sec.footers)] {
            for (slot, val) in [(0u8, set.default), (1u8, set.first), (2u8, set.even)] {
                if val == Some(part_id) {
                    matched_link_secs.push((sec_key, footer, slot));
                }
            }
        }
    }
    if !matched_link_secs.is_empty()
        && let Some(links) = doc.compare_hf.as_mut().map(|f| &mut f.links)
    {
        let mut to_clear = Vec::new();
        links.retain(|l| {
            if matched_link_secs.contains(&(l.section, l.footer, l.slot)) {
                if (accept && l.rev_inherited) || (!accept && l.orig_inherited) {
                    to_clear.push((l.section, l.footer, l.slot));
                }
                false
            } else {
                true
            }
        });
        for (sec_key, footer, slot) in to_clear {
            let end_opt = sec_key.and_then(|si| sec_parts.get(si).map(|x| x.1));
            let sec = if let Some(end) = end_opt { doc.section_mut(end) } else { &mut doc.last_section };
            let set = if footer { &mut sec.footers } else { &mut sec.headers };
            match slot {
                0 => set.default = None,
                1 => set.first = None,
                2 => set.even = None,
                _ => {}
            }
        }
    }
    if let Some(flags) = &doc.compare_hf
        && flags.title_page.is_empty()
        && flags.even_odd.is_none()
        && flags.links.is_empty()
    {
        doc.compare_hf = None;
    }
}

/// Returns whether `part_id` is a First or Even header/footer slot of a section whose Compare
/// layout flag (`title_page` or `even_odd_headers`) is currently tracked on `doc`.
fn is_compare_tracked_hf_part(doc: &Document, part_id: u32) -> bool {
    let has_even_odd = doc.compare_hf.as_ref().is_some_and(|f| f.even_odd.is_some());
    let has_any_live_tag = doc.has_live_compare_title_page();
    let sections = doc.sections();
    let num_sections = sections.len();
    sections.iter().enumerate().any(|(idx, (_, sec))| {
        let sec_key = (idx + 1 < num_sections).then_some(idx);
        let tracks_first = if has_any_live_tag {
            sec.compare_title_page.0.is_some()
        } else {
            doc.compare_hf.as_ref().is_some_and(|f| f.title_page.iter().any(|(k, _)| *k == sec_key))
        };
        (tracks_first && (sec.headers.first == Some(part_id) || sec.footers.first == Some(part_id)))
            || (has_even_odd && (sec.headers.even == Some(part_id) || sec.footers.even == Some(part_id)))
    })
}

/// Returns whether resolving `from..to` in `story` at `path` should also resolve the trailing
/// paragraph mark because it is the terminal paragraph of a Compare-tracked header/footer whose
/// mark carries the exact same insert/delete revision as the resolved text ending at `len`.
fn is_compare_hf_terminal_mark(s: &Session, story: StoryRef, path: &wordcraft_doc::Path, from: usize, to: usize, len: usize) -> bool {
    let StoryRef::Part(part_id) = story else { return false };
    if to != len || to <= from || crate::cmd::has_next_para(s, story, path) {
        return false;
    }
    if !s.doc.parts.get(&part_id).is_some_and(|part| matches!(part.kind, wordcraft_doc::PartKind::Header | wordcraft_doc::PartKind::Footer)) {
        return false;
    }
    if !is_compare_tracked_hf_part(&s.doc, part_id) {
        return false;
    }
    let Some(para) = s.doc.para(story, path) else { return false };
    if para.mark.fmt_change.is_some() || (para.mark.ins.is_none() && para.mark.del.is_none()) {
        return false;
    }
    if para.run_ranges().any(|(r, c)| r.start < from && (c.ins.is_some() || c.del.is_some() || c.fmt_change.is_some())) {
        return false;
    }
    para.run_ranges()
        .filter(|(r, _)| r.end > from && r.start < to)
        .last()
        .is_some_and(|(r, c)| r.end == len && (c.ins, c.del) == (para.mark.ins, para.mark.del))
}

fn resolve_sel(s: &mut Session, accept: bool, next: bool) -> CmdResult {
    // The style change Next / Previous Change selected: that one alone. A caret put at the
    // document start any other way resolves no style change.
    let navigated = navigated_target(s);
    s.review_target = None;
    if let Some(t) = navigated {
        let done = match (&t.style, t.rev, t.scope) {
            (Some(style), Some(rev), _) => resolve_style_change(s, style, rev, accept),
            (_, _, Some(Scope::CompareHf)) => resolve_unbacked_compare_hf(&mut s.doc, accept),
            // A table's, row's or cell's change: that one, not the cell's others nor tracked text
            // that starts there too.
            (_, _, Some(scope)) => resolve_scope(s, t.sel.anchor.story, &t.sel.anchor.path, scope, accept)?,
            _ => false,
        };
        if done {
            return if next { select_next_unresolved(s) } else { sel_result(s) };
        }
    }
    let (a, b) = s.sel.ordered();
    // Capture this before text revisions are resolved: accepting a deletion or rejecting an
    // insertion can change the body's end position.
    let whole_body = a != b && a == s.doc.start_of(StoryRef::Body) && b == s.doc.end_of(StoryRef::Body);
    // A caret right before a tracked paragraph mark (and no tracked text around it): that mark.
    let mut caret_mark = None;
    // A caret in a paragraph whose own formatting changed (and no tracked text around it).
    let mut caret_props = None;
    let ranged = a != b;
    let (a, b) = if a == b {
        // The change at the caret: the run around it, else the paragraph mark right after it,
        // else the paragraph's formatting, else the table cell's.
        let found = s.doc.para_at(&a).and_then(|p| revision_span(p, a.off));
        let para_fmt = s.doc.para_at(&a).is_some_and(|p| p.props.fmt_change.is_some() || p.props.num_change.is_some());
        let mark_fmt = s.doc.para_at(&a).is_some_and(|p| a.off == p.len() && p.mark.fmt_change.is_some());
        match found {
            Some(r) => (Pos { off: r.start, ..a.clone() }, Pos { off: r.end, ..a }),
            None if mark_fmt || mark_change(s, a.story, &a.path).is_some_and(|m| m.a == a) => {
                caret_mark = Some(a.path.clone());
                (a.clone(), a)
            }
            None if para_fmt => {
                caret_props = Some(a.path.clone());
                (a.clone(), a)
            }
            None => {
                if resolve_cell(s, a.story, &a.path, accept)? {
                    return if next { select_next_unresolved(s) } else { sel_result(s) };
                }
                return nav_change(s, 1);
            }
        }
    } else {
        (a, b)
    };
    let had_part_revisions = matches!(a.story, StoryRef::Part(_)) && story_has_revisions(&s.doc, a.story);
    // Moves with an end in the range: their other ends go with them.
    let (moves, move_revisions) = crate::cmd::moves::selected_moves(s, &a, &b, caret_mark.as_ref());
    let resolution = if accept { Resolution::AcceptSelection(&move_revisions) } else { Resolution::Reject };
    for path in s.doc.paths_between(&a, &b).into_iter().rev() {
        let len = s.doc.para(a.story, &path).map(|p| p.len()).unwrap_or(0);
        let from = if path == a.path { a.off } else { 0 };
        let to = if path == b.path { b.off } else { len };
        // A paragraph's mark is in the selection when the selection goes on past it, or for the
        // terminal paragraph of a Compare-tracked header/footer whose mark shares the resolved
        // run's revision.
        let mark = path != b.path || caret_mark.as_ref() == Some(&path) || is_compare_hf_terminal_mark(s, a.story, &path, from, to, len);
        let props = (ranged && (path != b.path || to > from)) || caret_props.as_ref() == Some(&path);
        let _ = resolve_para(s, a.story, &path, (from, to), (mark, props), resolution)?;
        if ranged {
            resolve_cell(s, a.story, &path, accept)?;
        }
    }
    crate::cmd::moves::resolve(s, &moves, accept)?;
    resolve_styles_sel(s, whole_body, accept)?;
    if had_part_revisions
        && let StoryRef::Part(part_id) = a.story
        && !story_has_revisions(&s.doc, a.story)
    {
        resolve_compare_hf_part(&mut s.doc, part_id, accept);
    }
    s.sel = Selection::caret(a);
    s.clamp_selection();
    if next { select_next_unresolved(s) } else { sel_result(s) }
}

fn changes(s: &Session) -> Vec<Change> {
    let mut out: Vec<Change> = Vec::new();
    let mk = |path: &wordcraft_doc::Path, off| Pos { story: StoryRef::Body, path: path.clone(), off };
    // Style-definition changes sit at the start of the document, as Word shows them.
    let start = s.doc.start_of(StoryRef::Body);
    for st in &s.doc.styles.styles {
        for (rev, props) in fmt_revisions::style_diffs(st) {
            out.push(Change { style: Some(st.id.clone()), ..Change::format(start.clone(), start.clone(), rev, props) });
        }
    }
    for path in s.doc.para_paths(StoryRef::Body) {
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        // A table's, row's and cell's changes sit at the start of the cell's first paragraph.
        // At the cell's first paragraph of its own: after a nested table that starts the cell, say.
        if let Some((tp, r, c)) = path.cell()
            && let Some(t) = s.doc.table(StoryRef::Body, &tp)
            && let Some(cell) = t.rows.get(r).and_then(|x| x.cells.get(c))
            && cell.blocks.iter().position(|b| b.as_para().is_some()) == Some(path.last())
        {
            let row = t.rows.get(r);
            let cell = Some(cell);
            let found = [
                (r == 0 && c == 0)
                    .then(|| t.props.fmt_change.as_ref().map(|ch| (Scope::Table, ch.rev, fmt_revisions::table_diff(&t.props))))
                    .flatten(),
                (c == 0)
                    .then(|| row.and_then(|x| x.props.fmt_change.as_ref().map(|ch| (Scope::Row, ch.rev, fmt_revisions::row_diff(&x.props)))))
                    .flatten(),
                cell.and_then(|x| x.props.fmt_change.as_ref().map(|ch| (Scope::Cell, ch.rev, fmt_revisions::cell_diff(&x.props)))),
            ];
            for (scope, rev, props) in found.into_iter().flatten() {
                out.push(Change { scope: Some(scope), ..Change::format(mk(&path, 0), mk(&path, 0), rev, props) });
            }
            // A tracked merge or split of the cell: merged cells when the cell is in a merge after
            // it, else split cells (Word for Windows).
            if let Some(m) = cell.and_then(|x| x.props.merge_change) {
                let kind = if m.v_merge.is_some() { "cellMerge" } else { "cellSplit" };
                out.push(Change {
                    a: mk(&path, 0),
                    b: mk(&path, 0),
                    kind,
                    rev: Some(m.rev),
                    props: Vec::new(),
                    style: None,
                    scope: Some(Scope::Merge),
                });
            }
        }
        if let Some(ch) = &p.props.fmt_change {
            out.push(Change::format(mk(&path, 0), mk(&path, p.len()), ch.rev, fmt_revisions::para_diff(&p.props)));
        }
        for (r, c) in p.run_ranges() {
            let kind = run_kind(&s.doc, c.ins, c.del);
            if !kind.is_empty() {
                out.push(Change {
                    a: mk(&path, r.start),
                    b: mk(&path, r.end),
                    kind,
                    rev: c.ins.or(c.del),
                    props: Vec::new(),
                    style: None,
                    scope: None,
                });
            }
            let Some(ch) = &c.fmt_change else { continue };
            let props = fmt_revisions::char_diff(c);
            // Neighbouring runs changed the same way by the same revision are one change.
            if let Some(last) = out
                .last_mut()
                .filter(|l| l.kind == "format" && l.scope.is_none() && l.rev == Some(ch.rev) && l.b == mk(&path, r.start) && l.props == props)
            {
                last.b = mk(&path, r.end);
            } else {
                out.push(Change::format(mk(&path, r.start), mk(&path, r.end), ch.rev, props));
            }
        }
        if let Some(ch) = &p.mark.fmt_change {
            let end = mk(&path, p.len());
            out.push(Change::format(end.clone(), end, ch.rev, fmt_revisions::char_diff(&p.mark)));
        }
        out.extend(mark_change(s, StoryRef::Body, &path));
        if let Some(ch) = p.section.as_ref().and_then(|x| x.fmt_change.as_ref().map(|ch| (ch.rev, x))) {
            let end = mk(&path, p.len());
            out.push(Change::format(end.clone(), end, ch.0, fmt_revisions::section_diff(ch.1)));
        }
    }
    if let Some(ch) = &s.doc.last_section.fmt_change {
        let end = s.doc.end_of(StoryRef::Body);
        out.push(Change::format(end.clone(), end, ch.rev, fmt_revisions::section_diff(&s.doc.last_section)));
    }
    let compare_hf_props = unbacked_compare_hf_props(&s.doc);
    if !compare_hf_props.is_empty() {
        let end = s.doc.end_of(StoryRef::Body);
        out.push(Change { a: end.clone(), b: end, kind: "format", rev: None, props: compare_hf_props, style: None, scope: Some(Scope::CompareHf) });
    }
    out
}

/// The formatting changes in the body, for balloons: (position, author, properties set, style id).
/// Style identity is presentation metadata; the serialized revision properties remain unchanged.
pub fn format_changes(s: &Session) -> Vec<(Pos, String, Vec<Value>, Option<String>)> {
    changes(s)
        .into_iter()
        .filter(|c| c.kind == "format")
        .map(|c| {
            let author = c.rev.and_then(|r| s.doc.revisions.get(r as usize)).map(|r| r.author.clone()).unwrap_or_default();
            (c.a, author, c.props, c.style)
        })
        .collect()
}

/// Whether the document has any tracked formatting change (cheap: stops at the first).
pub fn has_format_changes(doc: &wordcraft_doc::Document) -> bool {
    if doc.last_section.fmt_change.is_some() || !unbacked_compare_hf_props(doc).is_empty() {
        return true;
    }
    if doc.styles.styles.iter().any(|st| st.para_change.is_some() || st.chr_change.is_some()) {
        return true;
    }
    doc.para_paths(StoryRef::Body).iter().any(|path| {
        doc.para(StoryRef::Body, path).is_some_and(|p| {
            p.props.fmt_change.is_some()
                || p.mark.fmt_change.is_some()
                || p.runs.iter().any(|r| r.props.fmt_change.is_some())
                || p.section.as_ref().is_some_and(|x| x.fmt_change.is_some())
                || path.cell().and_then(|(tp, r, c)| doc.table(StoryRef::Body, &tp).map(|t| (t, r, c))).is_some_and(|(t, r, c)| {
                    t.props.fmt_change.is_some()
                        || t.rows.get(r).is_some_and(|x| x.props.fmt_change.is_some() || x.cells.get(c).is_some_and(|x| x.props.fmt_change.is_some()))
                })
        })
    })
}

/// A tracked deletion in the body shown in a balloon (Show revisions in balloons).
#[derive(Clone, Debug, PartialEq)]
pub struct DeletionBalloon {
    /// Where the deleted text was: the balloon's anchor.
    pub at: Pos,
    pub author: String,
    /// The deleted text, a deleted paragraph mark as ¶, shortened to [`DELETION_TEXT_CHARS`].
    pub text: String,
}

/// At most this many characters of deleted text show in a balloon (a deleted page shows its start).
pub const DELETION_TEXT_CHARS: usize = 200;

/// At most this many deletion balloons (a document of many small deletions can't flood the area).
const MAX_DELETION_BALLOONS: usize = 500;

/// The tracked deletions in the body, for balloons, in document order. Deleted text running on
/// across runs, revisions and paragraph marks by the same author is one balloon. The source of a
/// move is left out: it has its "Moved from" balloon ([`move_changes`]).
pub fn deletion_balloons(s: &Session) -> Vec<DeletionBalloon> {
    let doc = &s.doc;
    let author = |rev: u32| doc.revisions.get(rev as usize).map(|r| r.author.clone()).unwrap_or_default();
    let mk = |path: &wordcraft_doc::Path, off| Pos { story: StoryRef::Body, path: path.clone(), off };
    let mut out = Vec::new();
    for path in doc.para_paths(StoryRef::Body) {
        let Some(p) = doc.para(StoryRef::Body, &path) else { continue };
        for (r, c) in p.run_ranges() {
            // Inserted and then deleted text is a deletion (it's drawn and left out as one).
            let Some(rev) = plain_deletion(doc, c.del) else { continue };
            push_deletion(&mut out, mk(&path, r.start), mk(&path, r.end), author(rev), p.text.get(r).unwrap_or(""));
        }
        if let Some(rev) = plain_deletion(doc, p.mark.del) {
            let at = mk(&path, p.len());
            let next = path.with_last(path.last().saturating_add(1));
            let end = if crate::cmd::has_next_para(s, StoryRef::Body, &path) { mk(&next, 0) } else { at.clone() };
            push_deletion(&mut out, at, end, author(rev), "¶");
        }
    }
    out.into_iter().map(|(d, _, _)| d).collect()
}

/// Add `author`'s deleted `text` (from `at` to `end`) to `out`: to the last balloon when that
/// deletion ends at `at` and is theirs, else as a new one. Each balloon carries where its deletion
/// ends and how many characters its text has.
fn push_deletion(out: &mut Vec<(DeletionBalloon, Pos, usize)>, at: Pos, end: Pos, author: String, text: &str) {
    let joins = out.last().is_some_and(|(d, e, _)| *e == at && d.author == author);
    if !joins {
        if out.len() >= MAX_DELETION_BALLOONS {
            return;
        }
        out.push((DeletionBalloon { at, author, text: String::new() }, end.clone(), 0));
    }
    let Some((d, e, chars)) = out.last_mut() else { return };
    *e = end;
    for c in text.chars() {
        if *chars > DELETION_TEXT_CHARS {
            break;
        }
        let c = match c {
            // Pictures, fields and other objects show no text of their own.
            wordcraft_doc::para::OBJ => continue,
            '\t' | wordcraft_doc::para::LINE_BREAK | wordcraft_doc::para::PAGE_BREAK | wordcraft_doc::para::COLUMN_BREAK => ' ',
            c if c.is_control() => continue,
            c => c,
        };
        *chars += 1;
        d.text.push(if *chars > DELETION_TEXT_CHARS { '…' } else { c });
    }
}

/// A deletion revision that is not the source of a move (`w:moveFrom` is a deletion revision
/// with a move name).
fn plain_deletion(doc: &wordcraft_doc::Document, del: Option<u32>) -> Option<u32> {
    del.filter(|_| doc.move_name(del).is_none())
}

/// Whether the body has any tracked deletion other than a move's source (cheap: stops at the
/// first).
pub fn has_deletions(doc: &wordcraft_doc::Document) -> bool {
    doc.para_paths(StoryRef::Body).iter().any(|path| {
        doc.para(StoryRef::Body, path)
            .is_some_and(|p| plain_deletion(doc, p.mark.del).is_some() || p.runs.iter().any(|r| plain_deletion(doc, r.props.del).is_some()))
    })
}

pub(super) fn nav_change(s: &mut Session, dir: i32) -> CmdResult {
    let list = changes(s);
    let caret = s.sel.ordered();
    // From a navigated style, table, or Compare header/footer change, step relative to it in the list.
    let navigated = navigated_target(s);
    let at_compare_hf = navigated.as_ref().is_some_and(|t| t.scope == Some(Scope::CompareHf));
    let at = navigated.and_then(|t| list.iter().position(|c| is_target(c, &t)));
    let t = match at {
        Some(i) if dir > 0 && i + 1 < list.len() => list.get(i + 1),
        Some(i) if dir < 0 && i > 0 => list.get(i - 1),
        _ if dir > 0 => list
            .iter()
            .find(|c| c.a >= caret.1 && (c.a > caret.0 || c.b > caret.1 || (c.scope == Some(Scope::CompareHf) && !at_compare_hf)))
            .or(list.first()),
        _ => list.iter().rev().find(|c| c.b <= caret.0 && (c.b < caret.1 || c.a < caret.0)).or(list.last()),
    };
    if let Some(c) = t {
        select_change(s, c);
    }
    sel_result(s)
}

/// After a change at the caret is resolved: select the first change from the caret on, including
/// one that starts and ends there (an empty paragraph's, a paragraph mark's or a table's
/// formatting), else the first change in the document.
fn select_next_unresolved(s: &mut Session) -> CmdResult {
    let list = changes(s);
    let caret = s.sel.ordered().0;
    if let Some(c) = list.iter().find(|c| c.a >= caret).or(list.first()) {
        select_change(s, c);
    }
    sel_result(s)
}

pub(super) fn list_changes(s: &mut Session, _: &Value) -> CmdResult {
    let list = changes(s);
    Ok(Value::Array(
        list.iter()
            .map(|c| {
                let rev = c.rev.and_then(|r| s.doc.revisions.get(r as usize));
                // The date in UTC when it is known; a file's `w:date` without it is as read.
                let mut v = json!({
                    "kind": c.kind, "start": pos_json(&c.a), "end": pos_json(&c.b),
                    "text": s.doc.copy_range(&c.a, &c.b).plain_text(),
                    "author": rev.map(|r| r.author.clone()), "date": rev.map(|r| r.instant().to_string()),
                });
                if c.kind == "format" {
                    v["description"] = json!(fmt_revisions::describe(&c.props));
                    v["props"] = json!(c.props);
                }
                match c.kind {
                    "cellMerge" => v["description"] = json!("Merged cells"),
                    "cellSplit" => v["description"] = json!("Split cells"),
                    _ => {}
                }
                // One end of a move: its name links it with the other end.
                if let Some(name) = rev.and_then(|r| r.move_name.as_deref()).filter(|_| c.kind.starts_with("move")) {
                    v["move"] = json!(name);
                    v["description"] = json!(if c.kind == "moveFrom" { "Moved from" } else { "Moved to" });
                }
                v
            })
            .collect(),
    ))
}

/// Track Changes Options: change the fields given, return them all. A per-user preference.
pub(super) fn tracking_options(s: &mut Session, v: &Value) -> CmdResult {
    use wordcraft_doc::Rgb;
    use wordcraft_layout::display::{BalloonMode, ChangeBar, CommentDisplay, DeleteMark, InsertMark};
    let mut m = s.prefs.markup.clone();
    let color = |k: &str, auto: &str, cur: Option<Rgb>| -> Result<Option<Rgb>, CmdError> {
        match p::str(v, k) {
            None => Ok(cur),
            Some(c) if c == auto => Ok(None),
            Some(c) => Rgb::parse(c).map(Some).ok_or_else(|| CmdError::Params(format!("`{k}`: \"{auto}\" or RRGGBB"))),
        }
    };
    let pick = |k: &str| p::str(v, k);
    for (k, f) in [
        ("comments", &mut m.comments),
        ("ink", &mut m.ink),
        ("insertionsDeletions", &mut m.insertions_deletions),
        ("formatting", &mut m.formatting),
        ("trackFormatting", &mut m.track_formatting),
    ] {
        if let Some(b) = p::bool(v, k) {
            *f = b;
        }
    }
    if let Some(x) = pick("balloons") {
        m.balloons = BalloonMode::parse(x).ok_or_else(|| CmdError::Params("`balloons`: revisions|inline|commentsAndFormatting".into()))?;
    }
    if let Some(x) = pick("commentDisplay") {
        m.comment_display = CommentDisplay::parse(x).ok_or_else(|| CmdError::Params("`commentDisplay`: margin|selected".into()))?;
    }
    if let Some(x) = pick("insertMark") {
        m.insert_mark = InsertMark::parse(x).ok_or_else(|| CmdError::Params("unknown `insertMark`".into()))?;
    }
    if let Some(x) = pick("deleteMark") {
        m.delete_mark = DeleteMark::parse(x).ok_or_else(|| CmdError::Params("unknown `deleteMark`".into()))?;
    }
    if let Some(x) = pick("moveFromMark") {
        m.move_from_mark = DeleteMark::parse(x).ok_or_else(|| CmdError::Params("unknown `moveFromMark`".into()))?;
    }
    if let Some(x) = pick("moveToMark") {
        m.move_to_mark = InsertMark::parse(x).ok_or_else(|| CmdError::Params("unknown `moveToMark`".into()))?;
    }
    if let Some(x) = pick("changedLines") {
        m.changed_lines = ChangeBar::parse(x).ok_or_else(|| CmdError::Params("unknown `changedLines`".into()))?;
    }
    m.insert_color = color("insertColor", "byAuthor", m.insert_color)?;
    m.delete_color = color("deleteColor", "byAuthor", m.delete_color)?;
    m.changed_lines_color = color("changedLinesColor", "auto", m.changed_lines_color)?;
    m.move_from_color = color("moveFromColor", "byAuthor", m.move_from_color)?;
    m.move_to_color = color("moveToColor", "byAuthor", m.move_to_color)?;
    // Track moves is the document's (`w:doNotTrackMoves`), so changing it is an undo step; the
    // command is pure, so it records the step itself, once every parameter has been accepted.
    // The other options are the user's own, so the command stays available under Restrict
    // Editing; this one edits the document, so it passes the same check as an edit and isn't
    // limited to an exception.
    if let Some(b) = p::bool(v, "trackMoves")
        && b != s.doc.settings.track_moves
    {
        if crate::cmd::protect::check_before(s, "review.trackingOptions", &json!({}))? {
            return Err(CmdError::Disabled(
                "review.trackingOptions: the document is protected; stop protection to change whether moves are tracked".into(),
            ));
        }
        s.checkpoint("Track Changes Options");
        s.doc.settings.track_moves = b;
        s.touch();
    }
    if m != s.prefs.markup {
        s.prefs.markup = m;
        // Hidden deletions leave the layout.
        s.relayout();
    }
    let mut out = tracking_json(&s.prefs.markup);
    out["trackMoves"] = json!(s.doc.settings.track_moves);
    Ok(out)
}

/// The Track Changes Options as `review.trackingOptions` takes them.
pub fn tracking_json(m: &wordcraft_layout::display::MarkupOptions) -> Value {
    let hex = |c: Option<wordcraft_doc::Rgb>, auto: &str| c.map(|c| c.hex()).unwrap_or_else(|| auto.to_string());
    json!({
        "comments": m.comments,
        "ink": m.ink,
        "insertionsDeletions": m.insertions_deletions,
        "formatting": m.formatting,
        "balloons": m.balloons.name(),
        "commentDisplay": m.comment_display.name(),
        "insertMark": m.insert_mark.name(),
        "insertColor": hex(m.insert_color, "byAuthor"),
        "deleteMark": m.delete_mark.name(),
        "deleteColor": hex(m.delete_color, "byAuthor"),
        "changedLines": m.changed_lines.name(),
        "changedLinesColor": hex(m.changed_lines_color, "auto"),
        "trackFormatting": m.track_formatting,
        "moveFromMark": m.move_from_mark.name(),
        "moveFromColor": hex(m.move_from_color, "byAuthor"),
        "moveToMark": m.move_to_mark.name(),
        "moveToColor": hex(m.move_to_color, "byAuthor"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wordcraft_doc::props::{CellProps, PropChange, RowProps, TableProps};
    use wordcraft_doc::{Block, Cell, PartKind, Row, Table, para_block};

    #[test]
    fn doc_has_revisions_detects_table_row_and_cell_property_changes() {
        let mut base = Table::default();
        base.rows.push(Row { cells: vec![Cell::default()], ..Row::default() });

        let mut tbl_doc = Document::from_text("");
        let mut t_props = base.clone();
        t_props.props.fmt_change = Some(Box::new(PropChange { rev: 0, old: TableProps::default() }));
        tbl_doc.body.push(Arc::new(Block::Table(t_props)));
        assert!(doc_has_revisions(&tbl_doc), "table property change must be detected");

        let mut row_doc = Document::from_text("");
        let mut t_row = base.clone();
        t_row.rows[0].props.fmt_change = Some(Box::new(PropChange { rev: 0, old: RowProps::default() }));
        row_doc.body.push(Arc::new(Block::Table(t_row)));
        assert!(doc_has_revisions(&row_doc), "row property change must be detected");

        let mut cell_doc = Document::from_text("");
        let mut t_cell = base.clone();
        t_cell.rows[0].cells[0].props.fmt_change = Some(Box::new(PropChange { rev: 0, old: CellProps::default() }));
        cell_doc.body.push(Arc::new(Block::Table(t_cell)));
        assert!(doc_has_revisions(&cell_doc), "cell property change must be detected");

        let mut nested_doc = Document::from_text("");
        let mut inner = base.clone();
        inner.rows[0].cells[0].props.fmt_change = Some(Box::new(PropChange { rev: 0, old: CellProps::default() }));
        let mut outer = base;
        outer.rows[0].cells[0].blocks.push(Arc::new(Block::Table(inner)));
        let part_id = nested_doc.add_part(PartKind::Header, vec![Arc::new(Block::Table(outer)), para_block(Paragraph::new())]);
        nested_doc.last_section.title_page = true;
        nested_doc.last_section.compare_title_page = wordcraft_doc::section::CompareTitlePage(Some(false));
        nested_doc.last_section.headers.first = Some(part_id);
        assert!(doc_has_revisions(&nested_doc), "nested table cell property change in header part must be detected");
        assert!(
            unbacked_compare_hf_props(&nested_doc).is_empty(),
            "first header with a table-cell property change must still back compare_hf title_page"
        );
    }
}
