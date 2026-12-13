//! Tracked formatting changes (#41): recording them while Track Changes is on, describing them
//! ("Formatted: Bold, Size: 14 pt") and accepting or rejecting them.
//!
//! Recording isn't done by each formatting command: after any command that edits the document,
//! [`record`] compares the paragraphs it changed with the document before it. Where a paragraph
//! kept its text but its runs, mark or properties were formatted differently, the change is kept
//! as a formatting revision holding the formatting before it (`w:rPrChange` / `w:pPrChange`).
//! Like Word, an author's later changes to the same text keep the formatting before their first
//! one, and formatting changed back to what it was stops being a change.

use std::collections::HashMap;
use std::sync::Arc;

use serde::Serialize;
use serde_json::{Value, json};
use wordcraft_doc::props::VMerge;
use wordcraft_doc::props::{CellProps, CharProps, NumRef, ParaProps, PropChange, RowProps, TableProps};
use wordcraft_doc::section::SectionProps;
use wordcraft_doc::styles::{Style, StyleSheet};
use wordcraft_doc::table::{Cell, Row, Table};
use wordcraft_doc::{Block, Blocks, Document, Paragraph, Path, Revision, RevisionKind, Run, StoryRef};

use crate::Session;

/// Commands whose formatting edits aren't the author's own changes: accepting or rejecting
/// changes, comparing documents, undo and redo, and opening or replacing the document.
fn records(id: &str) -> bool {
    !(id.starts_with("review.accept")
        || id.starts_with("review.reject")
        || matches!(id, "review.compare" | "review.combine" | "edit.undo" | "edit.redo")
        || id.starts_with("file."))
}

/// Tables nested deeper than this aren't compared (hostile documents). Shared with Compare's
/// change-counting traversals (`cmd::tools::compare`) so the recording and counting walks can
/// never disagree on how deep they look.
pub(crate) const MAX_DEPTH: usize = 16;

/// A paragraph's, table's or cell's tracked formatting change, if it carries one.
type Slot<T> = Option<Box<PropChange<T>>>;

/// What a [`Slot`] should become (which may be no change at all).
struct Replacement<T>(Slot<T>);

struct Recorder<'a> {
    author: String,
    date: String,
    before: &'a [Revision],
    revisions: &'a mut Vec<Revision>,
    rid: Option<u32>,
    /// Compare Documents adopts the revised paragraph (and so its embedded section) wholesale, so
    /// the revised section's headers and footers would otherwise survive adoption untracked while
    /// [`resolve_section`] preserves the current references across accept/reject — Reject could
    /// never restore the original's. The compare entry points set this so [`Recorder::para`] keeps
    /// the ORIGINAL references; the editing path leaves it false, unchanged.
    keep_section_refs: bool,
    /// Compare Documents adopts content from another document whose revision list does not match
    /// the result's. When set (in [`compare_formatting`], [`compare_block`], and
    /// [`compare_section`]), comparisons never preserve or copy pre-existing `fmt_change` records
    /// from either input: a record exists in the result only when Compare itself creates one for a
    /// stripped-property difference.
    clear_prior: bool,
}

impl Recorder<'_> {
    /// The author's formatting revision for this command (made on first use).
    fn rid(&mut self) -> u32 {
        if let Some(r) = self.rid {
            return r;
        }
        let found = self.revisions.iter().rposition(|r| r.kind == RevisionKind::Format && r.author == self.author && r.instant() == self.date);
        let r = match found {
            Some(i) => i as u32,
            None => {
                self.revisions.push(crate::cmd::made_revision(RevisionKind::Format, self.author.clone(), self.date.clone()));
                self.revisions.len().saturating_sub(1) as u32
            }
        };
        self.rid = Some(r);
        r
    }

    fn own(&self, rev: u32) -> bool {
        self.before.get(rev as usize).is_some_and(|r| r.author == self.author)
    }

    /// The tracked change `after` should carry, given the props `before` the command (`f` strips
    /// everything that isn't formatting); `None` when it already carries the right one.
    ///
    /// In Compare mode (`clear_prior`), pre-existing records from either input are never kept or
    /// resurrected: a `fmt_change` is written if and only if the stripped properties differ, using
    /// Compare's own revision id and the stripped original properties as `old`.
    fn change<T: Clone + PartialEq>(&mut self, before: &T, after: &T, f: fn(&T) -> T, get: fn(&T) -> &Slot<T>) -> Option<Replacement<T>> {
        let (fb, fa) = (f(before), f(after));
        let (had, has) = (get(before), get(after));
        if self.clear_prior {
            let want = if fb == fa { None } else { PropChange::boxed(self.rid(), fb) };
            return (want != *has).then_some(Replacement(want));
        }
        self.change_values(fb, fa, had, has)
    }

    fn change_values<T: Clone + PartialEq>(&mut self, fb: T, fa: T, had: &Slot<T>, has: &Slot<T>) -> Option<Replacement<T>> {
        let want = if fb == fa {
            // Not formatted by this command: keep the change it carries (or carried).
            if has.is_some() {
                return None;
            }
            had.clone()
        } else {
            // The author's own earlier change keeps the formatting before it; another author's
            // is superseded by this one.
            let own = had.as_ref().filter(|c| self.own(c.rev));
            let old = own.map(|c| c.old.clone()).unwrap_or(fb);
            if old == fa {
                None
            } else {
                let rev = own.map(|c| c.rev).unwrap_or_else(|| self.rid());
                PropChange::boxed(rev, old)
            }
        };
        (want != *has).then_some(Replacement(want))
    }

    /// Record the formatting changes between `b` and `a` (the same text) into `a`.
    fn para(&mut self, b: &Paragraph, a: &mut Paragraph) {
        let mut runs = Vec::new();
        let (rb, ra): (Vec<_>, Vec<_>) = (b.run_ranges().collect(), a.run_ranges().collect());
        let (mut i, mut j) = (0, 0);
        while let (Some((x, pb)), Some((y, pa))) = (rb.get(i), ra.get(j)) {
            let (from, to) = (x.start.max(y.start), x.end.min(y.end));
            // Formatting text the author is inserting themselves changes the insertion, as in Word.
            let own_insert = pa.ins.and_then(|i| self.revisions.get(i as usize)).is_some_and(|r| r.author == self.author);
            if from < to
                && !own_insert
                && let Some(want) = self.change(*pb, *pa, CharProps::formatting, |c| &c.fmt_change)
            {
                runs.push((from, to, want.0));
            }
            if x.end <= y.end {
                i += 1;
            }
            if y.end <= x.end {
                j += 1;
            }
        }
        let mark = self.change(&b.mark, &a.mark, CharProps::formatting, |c| &c.fmt_change);
        let props = self.change(&b.props, &a.props, ParaProps::formatting, |p| &p.fmt_change);
        // The section's properties on the paragraph (`w:sectPrChange`).
        let section = match (b.section.as_deref(), a.section.as_deref()) {
            (Some(bs), Some(x)) => self.change(bs, x, strip_section, |s| &s.fmt_change),
            _ => None,
        };
        // Compare Documents adopts the revised paragraph whole: an embedded section's revised
        // headers and footers are content (not formatting — `strip_section` leaves them out), and
        // `resolve_section` preserves the current references, so left alone they would leak the
        // revised document's stories in and Reject could never restore the original's. Keep the
        // ORIGINAL references when both paragraphs carry a section. If only one side does, the
        // difference is left exactly as before (no `w:sectPrChange`, and the single section's
        // references stand).
        if self.keep_section_refs
            && let (Some(bs), Some(x)) = (b.section.as_deref(), a.section.as_deref_mut())
        {
            x.headers = bs.headers;
            x.footers = bs.footers;
        }
        if runs.is_empty() && mark.is_none() && props.is_none() && section.is_none() {
            return;
        }
        if !runs.is_empty() {
            apply_run_fmt_changes(a, runs);
        }
        if let Some(Replacement(m)) = mark {
            a.mark.fmt_change = m;
        }
        if let Some(Replacement(p)) = props {
            a.props.fmt_change = p;
        }
        if let Some(Replacement(w)) = section
            && let Some(s) = a.section.as_deref_mut()
        {
            s.fmt_change = w;
        }
        a.normalize();
        a.touch();
    }

    fn blocks(&mut self, before: &Blocks, after: &mut Blocks, depth: usize) {
        if before.len() != after.len() || depth > MAX_DEPTH {
            return;
        }
        for (b, a) in before.iter().zip(after.iter_mut()) {
            if Arc::ptr_eq(b, a) {
                continue;
            }
            self.block(b, a, depth);
        }
    }

    /// Record the formatting changes between one original and one revised block: a paragraph with
    /// the same text, or a table whose row count and grid match. The table's gate is per row, not
    /// all-or-nothing: every row's own properties are compared, and only a row whose cell count
    /// differs has its cells skipped, while the other rows' cells are still compared.
    fn block(&mut self, before: &Arc<Block>, after: &mut Arc<Block>, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        match (&**before, &**after) {
            (Block::Para(pb), Block::Para(pa)) if pb.text == pa.text => {
                if let Block::Para(pa) = Arc::make_mut(after) {
                    self.para(pb, pa);
                }
            }
            (Block::Table(tb), Block::Table(ta)) if tb.rows.len() == ta.rows.len() && tb.grid == ta.grid => {
                let Block::Table(ta) = Arc::make_mut(after) else { return };
                if let Some(Replacement(w)) = self.change(&tb.props, &ta.props, strip_table, |t| &t.fmt_change) {
                    ta.props.fmt_change = w;
                }
                let row_strip = if self.clear_prior { strip_row_compare } else { strip_row };
                for (rb, ra) in tb.rows.iter().zip(ta.rows.iter_mut()) {
                    if let Some(Replacement(w)) = self.change(&rb.props, &ra.props, row_strip, |r| &r.fmt_change) {
                        ra.props.fmt_change = w;
                    }
                    if rb.cells.len() != ra.cells.len() {
                        continue;
                    }
                    for (cb, ca) in rb.cells.iter().zip(ra.cells.iter_mut()) {
                        // Merges are structure, not formatting: span and vertical merge stay out.
                        if let Some(Replacement(w)) = self.change(&cb.props, &ca.props, strip_cell, |c| &c.fmt_change) {
                            ca.props.fmt_change = w;
                        }
                        self.blocks(&cb.blocks, &mut ca.blocks, depth + 1);
                    }
                }
            }
            _ => {}
        }
    }

    /// Record the style-definition changes between `before` and `after` (the same style list):
    /// a style `after` formats differently from `before` carries the style as it was.
    fn styles(&mut self, before: &[Style], after: &mut [Style]) {
        for (b, a) in before.iter().zip(after.iter_mut()) {
            if b.id != a.id || b == &*a {
                continue;
            }
            // A later property edit by the same author remains one style change, even when the
            // first command changed only run properties and the next only paragraph properties.
            let command_rid = self.rid;
            let prior_style_rid =
                [b.para_change.as_ref().map(|ch| ch.rev), b.chr_change.as_ref().map(|ch| ch.rev)].into_iter().flatten().find(|rev| self.own(*rev));
            if let Some(rev) = prior_style_rid {
                self.rid = Some(rev);
            }
            if let Some(Replacement(want)) = self.change_values(b.para.formatting(), a.para.formatting(), &b.para_change, &a.para_change) {
                a.para_change = want;
            }
            if let Some(Replacement(want)) = self.change_values(b.chr.formatting(), a.chr.formatting(), &b.chr_change, &a.chr_change) {
                a.chr_change = want;
            }
            if prior_style_rid.is_some() {
                self.rid = command_rid;
            }
        }
    }
}

/// Apply sorted, non-overlapping `(from, to, want)` `fmt_change` replacements to `a.runs` in a
/// single forward pass, splitting runs at overlap boundaries. The caller normalizes and touches
/// `a` once afterward.
fn apply_run_fmt_changes(a: &mut Paragraph, replacements: Vec<(usize, usize, Slot<CharProps>)>) {
    let text = a.text.as_str();
    let text_len = text.len();
    let mut out = Vec::with_capacity(a.runs.len() + replacements.len());
    let mut rep = replacements
        .into_iter()
        .filter(|(from, to, _)| *from < *to && *to <= text_len && text.is_char_boundary(*from) && text.is_char_boundary(*to))
        .peekable();
    let mut start = 0usize;

    'runs: for mut r in a.runs.drain(..) {
        let rs = start;
        let re = start.saturating_add(r.len);
        start = re;
        if r.len == 0 {
            continue;
        }
        while rep.peek().is_some_and(|(_, to, _)| *to <= rs) {
            rep.next();
        }
        if rep.peek().is_none_or(|(from, _, _)| *from >= re) {
            out.push(r);
            continue;
        }
        let mut pos = rs;
        while let Some((from, to)) = rep.peek().map(|(f, t, _)| (*f, *t)) {
            if from >= re {
                break;
            }
            if to <= pos {
                rep.next();
                continue;
            }
            if from > pos {
                out.push(Run { len: from - pos, props: r.props.clone() });
                pos = from;
            }
            let seg_end = to.min(re);
            let want = if to <= re { rep.next().and_then(|(_, _, w)| w) } else { rep.peek().and_then(|(_, _, w)| w.clone()) };
            if seg_end == re {
                r.props.fmt_change = want;
                out.push(Run { len: seg_end - pos, props: r.props });
                continue 'runs;
            }
            let mut props = r.props.clone();
            props.fmt_change = want;
            out.push(Run { len: seg_end - pos, props });
            pos = seg_end;
        }
        if pos < re {
            out.push(Run { len: re - pos, props: r.props });
        }
    }
    a.runs = out;
}

/// The formatting-comparison strips: what isn't formatting in these properties. A row's grid
/// offsets and a cell's merge are structure, and a section's headers and footers are content.
fn strip_table(t: &TableProps) -> TableProps {
    TableProps { fmt_change: None, ..t.clone() }
}
fn strip_row(r: &RowProps) -> RowProps {
    RowProps { fmt_change: None, grid_before: 0, w_before: None, grid_after: 0, w_after: None, ..r.clone() }
}
fn strip_row_compare(r: &RowProps) -> RowProps {
    RowProps {
        fmt_change: None,
        exceptions: r.exceptions.as_deref().map(|e| Box::new(strip_table(e))),
        grid_before: 0,
        w_before: None,
        grid_after: 0,
        w_after: None,
        ..r.clone()
    }
}
fn strip_cell(c: &CellProps) -> CellProps {
    CellProps { fmt_change: None, merge_change: None, span: 0, vmerge: VMerge::None, ..c.clone() }
}
fn strip_section(s: &SectionProps) -> SectionProps {
    SectionProps { fmt_change: None, headers: Default::default(), footers: Default::default(), ..s.clone() }
}

/// Keep the formatting changes the command `id` made to `s.doc` (compared with `before`) as
/// tracked formatting changes, when Track Changes and Track Formatting are on.
pub(crate) fn record(s: &mut Session, id: &str, before: &Document) {
    if !s.doc.settings.track_changes || !s.prefs.markup.track_formatting || !records(id) {
        return;
    }
    let author = s.author.clone();
    let doc = &mut s.doc;
    let mut r = Recorder {
        author,
        date: super::now_iso(),
        before: &before.revisions,
        revisions: &mut doc.revisions,
        rid: None,
        keep_section_refs: false,
        clear_prior: false,
    };
    r.blocks(&before.body, &mut doc.body, 0);
    for (k, pb) in &before.parts {
        if let Some(pa) = doc.parts.get_mut(k) {
            r.blocks(&pb.blocks, &mut pa.blocks, 0);
        }
    }
    r.styles(&before.styles.styles, &mut std::sync::Arc::make_mut(&mut doc.styles).styles);
}

/// Builds the tracked paragraph-property change for a command that also changes the paragraph's
/// text. The ordinary after-command recorder deliberately compares only paragraphs with identical
/// text, so mixed text/paragraph-format transformations use this before assigning their props.
/// Made once per command, before it creates revisions: it keeps the revisions as they were then
/// (all `Recorder::own` needs), instead of copying the list for every paragraph.
pub(crate) struct ParaPropTracker {
    before: Vec<Revision>,
}

impl ParaPropTracker {
    pub(crate) fn new(s: &Session) -> Self {
        let tracking = s.doc.settings.track_changes && s.prefs.markup.track_formatting;
        ParaPropTracker { before: if tracking { s.doc.revisions.clone() } else { Vec::new() } }
    }

    pub(crate) fn changed(&self, s: &mut Session, before: &ParaProps, after: &ParaProps) -> Option<Box<PropChange<ParaProps>>> {
        if !s.doc.settings.track_changes || !s.prefs.markup.track_formatting {
            return after.fmt_change.clone();
        }
        let mut r = Recorder {
            author: s.author.clone(),
            date: super::now_iso(),
            before: &self.before,
            revisions: &mut s.doc.revisions,
            rid: None,
            keep_section_refs: false,
            clear_prior: false,
        };
        r.change(before, after, ParaProps::formatting, |p| &p.fmt_change)
            .map(|Replacement(change)| change)
            .unwrap_or_else(|| after.fmt_change.clone())
    }
}

/// Record the paragraph formatting a command changed on the paragraph at `path` whose text it also
/// changed, which [`record`] doesn't compare: `before` is the paragraph's properties before the
/// command. As in [`record`], the author's own earlier change keeps the formatting before it and
/// another author's is superseded.
pub(crate) fn record_para_props(s: &mut Session, story: StoryRef, path: &Path, before: &ParaProps) -> Result<(), crate::CmdError> {
    if !s.doc.settings.track_changes || !s.prefs.markup.track_formatting {
        return Ok(());
    }
    let Some(after) = s.doc.para(story, path).map(|p| p.props.clone()) else { return Ok(()) };
    let revisions = s.doc.revisions.clone();
    let mut r = Recorder {
        author: s.author.clone(),
        date: super::now_iso(),
        before: &revisions,
        revisions: &mut s.doc.revisions,
        rid: None,
        keep_section_refs: false,
        clear_prior: false,
    };
    if let Some(Replacement(want)) = r.change(before, &after, ParaProps::formatting, |p| &p.fmt_change) {
        let p = s.doc.para_mut(story, path)?;
        p.props.fmt_change = want;
        p.touch();
    }
    Ok(())
}

/// Whether `p` carries any tracked revision metadata (run or paragraph-mark `ins`/`del`/`fmt_change`,
/// paragraph `fmt_change`/`num_change`, or embedded section `fmt_change`).
fn para_has_revisions(p: &Paragraph) -> bool {
    p.runs.iter().any(|r| r.props.ins.is_some() || r.props.del.is_some() || r.props.fmt_change.is_some())
        || p.mark.ins.is_some()
        || p.mark.del.is_some()
        || p.mark.fmt_change.is_some()
        || p.props.fmt_change.is_some()
        || p.props.num_change.is_some()
        || p.section.as_deref().is_some_and(|s| s.fmt_change.is_some())
}

/// Clears all tracked revision metadata from `p` (runs, paragraph mark, paragraph props, numbering
/// change, and embedded section) without altering visible formatting.
pub(crate) fn clear_para_revisions(p: &mut Paragraph) {
    if !para_has_revisions(p) {
        return;
    }
    for r in &mut p.runs {
        r.props.ins = None;
        r.props.del = None;
        r.props.fmt_change = None;
    }
    p.mark.ins = None;
    p.mark.del = None;
    p.mark.fmt_change = None;
    p.props.fmt_change = None;
    p.props.num_change = None;
    if let Some(sect) = p.section.as_deref_mut() {
        sect.fmt_change = None;
    }
    p.normalize();
    p.touch();
}

/// Whether `b` (a paragraph, table, or any nested block inside table cells at any depth) carries
/// any tracked revision record.
fn block_has_revisions(b: &Block) -> bool {
    let mut stack = vec![b];
    while let Some(cur) = stack.pop() {
        match cur {
            Block::Para(p) => {
                if para_has_revisions(p) {
                    return true;
                }
            }
            Block::Table(t) => {
                if t.props.fmt_change.is_some() {
                    return true;
                }
                for row in &t.rows {
                    if row.props.fmt_change.is_some() || row.props.exceptions.as_deref().is_some_and(|e| e.fmt_change.is_some()) {
                        return true;
                    }
                    for cell in &row.cells {
                        if cell.props.fmt_change.is_some() || cell.props.merge_change.is_some() {
                            return true;
                        }
                        for cb in &cell.blocks {
                            stack.push(cb);
                        }
                    }
                }
            }
        }
    }
    false
}

/// Clears every tracked revision record in `b` (paragraphs, runs, marks, embedded sections, tables,
/// rows including per-row `exceptions`, cells, and nested blocks at any depth) without altering
/// visible properties. No-op (without cloning `Arc`) when none are present.
pub(crate) fn clear_block_revisions(b: &mut Arc<Block>) {
    if !block_has_revisions(b) {
        return;
    }
    let mut stack = vec![Arc::make_mut(b)];
    while let Some(cur) = stack.pop() {
        match cur {
            Block::Para(p) => clear_para_revisions(p),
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
                        for cb in &mut cell.blocks {
                            if block_has_revisions(cb) {
                                stack.push(Arc::make_mut(cb));
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Compare Documents: record how paragraph `new` (the revised version, same text) is formatted
/// differently from `old` as tracked formatting changes by `author`. Pre-existing revision records
/// on `new` are cleared before comparison, and pre-existing records on `old` are never copied over.
pub(crate) fn compare_formatting(old: &Paragraph, new: &mut Paragraph, revisions: &mut Vec<Revision>, author: &str, date: &str) {
    clear_para_revisions(new);
    let mut r = Recorder {
        author: author.to_string(),
        date: date.to_string(),
        before: &[],
        revisions,
        rid: None,
        keep_section_refs: true,
        clear_prior: true,
    };
    r.para(old, new);
}

/// Compare Documents: record how block `new` (the revised version) is formatted differently from
/// `old` as tracked formatting changes by `author`: a paragraph's runs, mark, properties, and
/// embedded section, or a matched table's, rows' and cells' properties (`w:sectPrChange`,
/// `w:tblPrChange`, `w:trPrChange`, `w:tcPrChange`). Pre-existing revision records on `new` (at
/// any nesting depth) are cleared before comparison, and pre-existing records on `old` are never
/// copied over, so any surviving `fmt_change` is always one Compare created. A table is compared
/// when its row count and grid match; each row's properties are compared even when another row's
/// cell count differs (only that row's cells are then skipped).
pub(crate) fn compare_block(old: &Arc<Block>, new: &mut Arc<Block>, depth: usize, revisions: &mut Vec<Revision>, author: &str, date: &str) {
    clear_block_revisions(new);
    let mut r = Recorder {
        author: author.to_string(),
        date: date.to_string(),
        before: &[],
        revisions,
        rid: None,
        keep_section_refs: true,
        clear_prior: true,
    };
    r.block(old, new, depth);
}

/// Compare Documents: record how the final section `new` (the revised version) is formatted
/// differently from `old` as a tracked formatting change by `author`. Returns whether the
/// section's properties differ (the caller takes the revised section then).
pub(crate) fn compare_section(old: &SectionProps, new: &mut SectionProps, revisions: &mut Vec<Revision>, author: &str, date: &str) -> bool {
    let (fb, fa) = (strip_section(old), strip_section(new));
    if fb == fa {
        new.fmt_change = None;
        return false;
    }
    let mut r = Recorder {
        author: author.to_string(),
        date: date.to_string(),
        before: &[],
        revisions,
        rid: None,
        keep_section_refs: false,
        clear_prior: true,
    };
    new.fmt_change = PropChange::boxed(r.rid(), fb);
    true
}

/// The properties a change sets, as the Style Inspector lists them: `[{"prop", "value"}]` in
/// field order; a switch turned off is `false`, a value removed is `null`.
pub fn diff<T: Serialize>(old: &T, new: &T) -> Vec<Value> {
    let (Ok(Value::Object(o)), Ok(Value::Object(n))) = (serde_json::to_value(old), serde_json::to_value(new)) else { return Vec::new() };
    let mut out = Vec::new();
    for (k, v) in &n {
        if o.get(k) != Some(v) {
            out.push(json!({"prop": k, "value": v}));
        }
    }
    for (k, v) in &o {
        if !n.contains_key(k) {
            out.push(json!({"prop": k, "value": if v.is_boolean() { json!(false) } else { Value::Null }}));
        }
    }
    out
}

/// The properties a run's (or paragraph mark's) change set.
pub fn char_diff(c: &CharProps) -> Vec<Value> {
    c.fmt_change.as_ref().map(|ch| diff(&ch.old.formatting(), &c.formatting())).unwrap_or_default()
}

/// The properties a paragraph's change set.
pub fn para_diff(p: &ParaProps) -> Vec<Value> {
    p.fmt_change.as_ref().map(|ch| diff(&ch.old.formatting(), &p.formatting())).unwrap_or_default()
}

/// A style's paragraph/run property changes, grouped by revision. A single style edit normally
/// shares one revision; foreign DOCX may attribute the two property carriers independently.
pub fn style_diffs(st: &Style) -> Vec<(u32, Vec<Value>)> {
    let mut out: Vec<(u32, Vec<Value>)> = Vec::new();
    for (rev, prop, value) in [
        st.para_change.as_ref().map(|ch| (ch.rev, "para", diff(&ch.old.formatting(), &st.para.formatting()))),
        st.chr_change.as_ref().map(|ch| (ch.rev, "chr", diff(&ch.old.formatting(), &st.chr.formatting()))),
    ]
    .into_iter()
    .flatten()
    {
        let item = json!({"prop": prop, "value": value});
        if let Some((_, props)) = out.iter_mut().find(|(r, _)| *r == rev) {
            props.push(item);
        } else {
            out.push((rev, vec![item]));
        }
    }
    out
}

/// A section's change: the properties it set.
pub fn section_diff(s: &SectionProps) -> Vec<Value> {
    let strip = |s: &SectionProps| SectionProps { fmt_change: None, headers: Default::default(), footers: Default::default(), ..s.clone() };
    s.fmt_change.as_ref().map(|ch| diff(&strip(&ch.old), &strip(s))).unwrap_or_default()
}

/// "Formatted: Bold, Not italic, Size: 14" — the change in plain English, for agents.
pub fn describe(props: &[Value]) -> String {
    let items: Vec<String> = props
        .iter()
        .map(|d| {
            let label = words(d["prop"].as_str().unwrap_or(""));
            match &d["value"] {
                Value::Bool(true) => label,
                Value::Bool(false) => format!("Not {}", label.to_lowercase()),
                Value::Null => format!("{label}: (default)"),
                Value::String(s) => format!("{label}: {s}"),
                Value::Number(n) => {
                    let x = n.as_f64().filter(|x| x.is_finite()).unwrap_or(0.0);
                    let t = format!("{x:.2}");
                    format!("{label}: {}", t.trim_end_matches('0').trim_end_matches('.'))
                }
                v => format!("{label}: {v}"),
            }
        })
        .collect();
    if items.is_empty() { "Formatted".into() } else { format!("Formatted: {}", items.join(", ")) }
}

/// `indentLeft` → `Indent left`.
fn words(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    for (i, c) in s.chars().take(64).enumerate() {
        if i == 0 {
            out.extend(c.to_uppercase());
        } else if c.is_uppercase() {
            out.push(' ');
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Accept (drop the record) or reject (restore the old formatting) a run's change.
pub fn resolve_char(c: &mut CharProps, accept: bool) {
    let Some(ch) = c.fmt_change.take() else { return };
    if !accept {
        *c = CharProps { link: c.link.take(), ins: c.ins, del: c.del, ..ch.old.formatting() };
    }
}

/// Accept or reject a paragraph's change (its list numbering change goes with it).
pub fn resolve_para(p: &mut ParaProps, accept: bool) {
    p.num_change = None;
    let Some(ch) = p.fmt_change.take() else { return };
    if !accept {
        *p = ch.old.formatting();
    }
}

/// Recompute paragraph list numbering for styles that inherit numbering from a based-on style,
/// returning the ids of styles whose numbering changed. Runs in `O(S * depth + n log n)` time.
pub(crate) fn recompute_inherited_numbering(sheet: &mut StyleSheet) -> Vec<String> {
    let mut inheriting: Vec<usize> =
        (0..sheet.styles.len()).filter(|&i| sheet.styles[i].numbering_from_base && sheet.styles[i].para.numbering.is_some()).collect();
    if inheriting.is_empty() {
        return Vec::new();
    }

    const MAX_CHAIN: usize = 32;
    let parent: Vec<Option<usize>> = {
        let mut by_id: HashMap<&str, usize> = HashMap::with_capacity(sheet.styles.len());
        for (i, st) in sheet.styles.iter().enumerate() {
            by_id.entry(st.id.as_str()).or_insert(i);
        }
        sheet.styles.iter().map(|st| st.based_on.as_deref().and_then(|b| by_id.get(b).copied())).collect()
    };

    let depth_of = |start: usize| -> usize {
        let mut cur = start;
        let mut visited = [usize::MAX; MAX_CHAIN];
        visited[0] = cur;
        let mut seen = 1usize;
        while let Some(p) = parent.get(cur).copied().flatten() {
            if seen >= MAX_CHAIN || visited[..seen].contains(&p) {
                return usize::MAX;
            }
            visited[seen] = p;
            seen += 1;
            cur = p;
        }
        seen
    };
    inheriting.sort_by_cached_key(|&i| depth_of(i));

    let mut changed = Vec::new();
    for i in inheriting {
        let Some(level) = sheet.styles.get(i).and_then(|s| s.para.numbering).map(|n| n.level) else { continue };
        let Some(base_idx) = parent.get(i).copied().flatten() else { continue };
        let mut cur = Some(base_idx);
        let mut visited = [usize::MAX; MAX_CHAIN];
        let mut seen = 0usize;
        let mut found_num = None;
        while let Some(idx) = cur {
            if seen >= MAX_CHAIN || visited[..seen].contains(&idx) {
                break;
            }
            visited[seen] = idx;
            seen += 1;
            if let Some(st) = sheet.styles.get(idx)
                && !st.numbering_from_base
                && let Some(n) = st.para.numbering
            {
                found_num = Some(n.num);
                break;
            }
            cur = parent.get(idx).copied().flatten();
        }
        let next = found_num.map(|num| NumRef { num, level });
        if let Some(st) = sheet.styles.get_mut(i)
            && st.para.numbering != next
        {
            st.para.numbering = next;
            changed.push(st.id.clone());
        }
    }
    changed
}

/// Accept or reject every table, row, cell and section change in `blocks` (paragraph changes
/// are resolved with their text).
pub fn resolve_containers(blocks: &mut Blocks, accept: bool, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    for b in blocks.iter_mut() {
        let needs = match &**b {
            Block::Para(p) => p.section.as_ref().is_some_and(|s| s.fmt_change.is_some()),
            Block::Table(_) => true,
        };
        if !needs {
            continue;
        }
        match Arc::make_mut(b) {
            Block::Para(p) => {
                if let Some(s) = p.section.as_deref_mut() {
                    resolve_section(s, accept);
                    p.touch();
                }
            }
            Block::Table(t) => {
                resolve_table(t, accept);
                for r in &mut t.rows {
                    resolve_row(r, accept);
                    for c in &mut r.cells {
                        resolve_cell(c, accept);
                        resolve_containers(&mut c.blocks, accept, depth + 1);
                    }
                }
            }
        }
    }
}

/// Accept or reject a table's own change (not its rows' or cells').
pub fn resolve_table(t: &mut Table, accept: bool) {
    if let Some(ch) = t.props.fmt_change.take().filter(|_| !accept) {
        t.props = TableProps { fmt_change: None, ..ch.old };
    }
}

/// Accept or reject a row's change. Grid offsets are the table's structure, not formatting: they
/// stay.
pub fn resolve_row(r: &mut Row, accept: bool) {
    if let Some(ch) = r.props.fmt_change.take().filter(|_| !accept) {
        // Grid offsets are the table's structure, not formatting: they stay, unless the
        // snapshot itself records them. The four offsets are one layout, so they are taken
        // all from one side: Compare's own snapshots strip all four (see `strip_row`), so a
        // snapshot recording none of them keeps the live offsets; an imported `w:trPrChange`
        // snapshot recording any of them restores all four on Reject (a recorded snapshot's
        // zeroes are its real values, not omissions). Mixing the two sides field by field
        // could rebuild a row whose offsets describe neither layout.
        let old = ch.old;
        let recorded = old.grid_before != 0 || old.w_before.is_some() || old.grid_after != 0 || old.w_after.is_some();
        r.props = RowProps {
            fmt_change: None,
            grid_before: if recorded { old.grid_before } else { r.props.grid_before },
            w_before: if recorded { old.w_before } else { r.props.w_before },
            grid_after: if recorded { old.grid_after } else { r.props.grid_after },
            w_after: if recorded { old.w_after } else { r.props.w_after },
            ..old
        };
    }
}

/// Accept or reject a cell's changes. Merges are the table's structure, not formatting: they stay.
/// A tracked merge or split of the cell is dropped either way, its cells left as they are (Word
/// for Windows).
pub fn resolve_cell(c: &mut Cell, accept: bool) {
    c.props.merge_change = None;
    if let Some(ch) = c.props.fmt_change.take().filter(|_| !accept) {
        c.props = CellProps { fmt_change: None, merge_change: None, span: c.props.span, vmerge: c.props.vmerge, ..ch.old };
    }
}

/// Accept or reject a style definition change.
pub fn resolve_style(st: &mut Style, accept: bool) {
    if let Some(ch) = st.para_change.take().filter(|_| !accept) {
        st.para = ch.old;
    }
    if let Some(ch) = st.chr_change.take().filter(|_| !accept) {
        st.chr = ch.old;
    }
}

/// Accept or reject one revision's property changes in a style definition (in a file the paragraph
/// and run properties can carry different revisions).
pub fn resolve_style_rev(st: &mut Style, rev: u32, accept: bool) {
    if let Some(ch) = st.para_change.take_if(|ch| ch.rev == rev).filter(|_| !accept) {
        st.para = ch.old;
    }
    if let Some(ch) = st.chr_change.take_if(|ch| ch.rev == rev).filter(|_| !accept) {
        st.chr = ch.old;
    }
}

/// Accept or reject a section's change (its headers and footers stay).
pub fn resolve_section(s: &mut SectionProps, accept: bool) {
    let Some(ch) = s.fmt_change.take() else { return };
    if !accept {
        let (headers, footers) = (std::mem::take(&mut s.headers), std::mem::take(&mut s.footers));
        *s = SectionProps { headers, footers, fmt_change: None, ..ch.old };
    }
}

/// A table's, row's or cell's change: the properties it set.
pub fn table_diff(t: &TableProps) -> Vec<Value> {
    t.fmt_change
        .as_ref()
        .map(|ch| diff(&TableProps { fmt_change: None, ..ch.old.clone() }, &TableProps { fmt_change: None, ..t.clone() }))
        .unwrap_or_default()
}
pub fn row_diff(r: &RowProps) -> Vec<Value> {
    r.fmt_change
        .as_ref()
        .map(|ch| {
            // As in `resolve_row`: strip the structural offsets only when the snapshot
            // records none of them (Compare's own snapshots); a snapshot recording any of
            // them shows all four, as one layout.
            let recorded = ch.old.grid_before != 0 || ch.old.w_before.is_some() || ch.old.grid_after != 0 || ch.old.w_after.is_some();
            let strip_for = |p: &RowProps| RowProps {
                fmt_change: None,
                grid_before: if recorded { p.grid_before } else { 0 },
                w_before: if recorded { p.w_before } else { None },
                grid_after: if recorded { p.grid_after } else { 0 },
                w_after: if recorded { p.w_after } else { None },
                ..p.clone()
            };
            diff(&strip_for(&ch.old), &strip_for(r))
        })
        .unwrap_or_default()
}
pub fn cell_diff(c: &CellProps) -> Vec<Value> {
    c.fmt_change
        .as_ref()
        .map(|ch| {
            diff(
                &CellProps { fmt_change: None, merge_change: None, ..ch.old.clone() },
                &CellProps { fmt_change: None, merge_change: None, ..c.clone() },
            )
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{apply_run_fmt_changes, compare_formatting, resolve_char};
    use wordcraft_doc::props::{CharProps, PropChange};
    use wordcraft_doc::{Paragraph, Run};

    fn resolve_para_runs(p: &mut Paragraph, accept: bool) {
        for r in &mut p.runs {
            resolve_char(&mut r.props, accept);
        }
        p.normalize();
    }

    #[test]
    fn apply_run_fmt_changes_splits_misaligned_and_multi_run_intervals() {
        // Multibyte UTF-8 text: 3 runs of 2 chars each: "éà" (4B), "中文" (6B), "αβ" (4B).
        let text = "éà中文αβ";
        let mut p = Paragraph::new();
        p.text = text.to_string();
        let r0 = CharProps { bold: Some(true), ..Default::default() };
        let r1 = CharProps { italic: Some(true), ..Default::default() };
        let r2 = CharProps { strike: Some(true), fmt_change: PropChange::boxed(0, CharProps::default()), ..Default::default() };
        p.runs = vec![
            Run { len: "éà".len(), props: r0.clone() },
            Run { len: "中文".len(), props: r1.clone() },
            Run { len: "αβ".len(), props: r2.clone() },
        ];

        // Replace from mid-run-0 ("à", byte 2) across all of run-1 ("中文") into mid-run-2 ("α", byte 12),
        // then clear fmt_change on the trailing "β" (bytes 12..14), plus an invalid mid-char interval ignored.
        let want = PropChange::boxed(1, CharProps { small_caps: Some(true), ..Default::default() });
        let b_mid0 = "é".len();
        let b_mid2 = "éà中文α".len();
        let b_end = text.len();
        apply_run_fmt_changes(
            &mut p,
            vec![
                (1, 3, PropChange::boxed(9, CharProps::default())), // mid-UTF-8 boundaries: skipped
                (b_mid0, b_mid2, want.clone()),
                (b_mid2, b_end, None),
                (b_end, b_end + 4, PropChange::boxed(9, CharProps::default())), // out of bounds: skipped
            ],
        );
        p.normalize();

        let spans: Vec<(&str, Option<bool>, Option<bool>, Option<bool>, Option<u32>)> = p
            .run_ranges()
            .map(|(range, props)| (&p.text[range], props.bold, props.italic, props.strike, props.fmt_change.as_ref().map(|c| c.rev)))
            .collect();
        assert_eq!(
            spans,
            vec![
                ("é", Some(true), None, None, None),
                ("à", Some(true), None, None, Some(1)),
                ("中文", None, Some(true), None, Some(1)),
                ("α", None, None, Some(true), Some(1)),
                ("β", None, None, Some(true), None),
            ]
        );
    }

    #[test]
    fn compare_formatting_splits_single_revised_run_against_multiple_original_runs() {
        // Original splits "abcdefghij" across 5 runs; revised has 1 uniform run.
        let base = CharProps { bold: Some(false), italic: Some(false), ..Default::default() };
        let bold = CharProps { bold: Some(true), italic: Some(false), ..Default::default() };
        let italic = CharProps { bold: Some(false), italic: Some(true), ..Default::default() };

        let mut orig = Paragraph::new();
        orig.text = "abcdefghij".to_string();
        orig.runs = vec![
            Run { len: 2, props: base.clone() },
            Run { len: 2, props: bold.clone() },
            Run { len: 2, props: base.clone() },
            Run { len: 2, props: italic.clone() },
            Run { len: 2, props: base.clone() },
        ];
        orig.mark = base.clone();

        let rev_orig = Paragraph::with_text("abcdefghij", base.clone());
        let mut rev = rev_orig.clone();
        let mut revisions = Vec::new();
        compare_formatting(&orig, &mut rev, &mut revisions, "Comparer", "2026-01-01T00:00:00Z");

        let ranges: Vec<(&str, Option<&CharProps>)> =
            rev.run_ranges().map(|(r, c)| (&rev.text[r], c.fmt_change.as_ref().map(|ch| &ch.old))).collect();
        assert_eq!(ranges, vec![("ab", None), ("cd", Some(&bold)), ("ef", None), ("gh", Some(&italic)), ("ij", None)]);

        let mut accepted = rev.clone();
        resolve_para_runs(&mut accepted, true);
        assert_eq!(accepted, rev_orig);

        let mut rejected = rev;
        resolve_para_runs(&mut rejected, false);
        assert_eq!(rejected, orig);
    }
    #[test]
    fn resolve_row_restores_offsets_an_imported_snapshot_records() {
        use super::{resolve_row, row_diff};
        use wordcraft_doc::props::{PropChange, RowProps};
        use wordcraft_doc::table::Row;
        // An imported w:trPrChange whose snapshot records wBefore/gridBefore: Reject restores
        // them, and row_diff shows the width change.
        let mut row = Row {
            props: RowProps {
                w_before: Some(80.0),
                grid_before: 1,
                fmt_change: PropChange::boxed(0, RowProps { w_before: Some(100.0), grid_before: 2, ..Default::default() }),
                ..Default::default()
            },
            ..Default::default()
        };
        let diff = row_diff(&row.props);
        assert!(diff.iter().any(|d| d["prop"] == "wBefore"), "imported wBefore change is shown: {diff:?}");
        resolve_row(&mut row, false);
        assert_eq!(row.props.w_before, Some(100.0), "reject restores the recorded wBefore");
        assert_eq!(row.props.grid_before, 2, "reject restores the recorded gridBefore");
        assert!(row.props.fmt_change.is_none());

        // A recorded snapshot's offsets are restored as one layout, even when the change
        // moved the gap from before the row's cells to after them: live gridAfter is not
        // kept alongside the restored gridBefore.
        let mut row = Row {
            props: RowProps {
                w_before: None,
                grid_before: 0,
                grid_after: 1,
                fmt_change: PropChange::boxed(0, RowProps { grid_before: 1, grid_after: 0, ..Default::default() }),
                ..Default::default()
            },
            ..Default::default()
        };
        let diff = row_diff(&row.props);
        assert!(diff.iter().any(|d| d["prop"] == "gridAfter"), "a recorded snapshot shows the trailing offset change: {diff:?}");
        resolve_row(&mut row, false);
        assert_eq!((row.props.grid_before, row.props.grid_after), (1, 0), "reject restores the recorded layout whole");

        // A Compare snapshot omits the offsets: Reject keeps the live values, and row_diff
        // shows no structural fields.
        let mut row = Row {
            props: RowProps {
                w_before: Some(80.0),
                grid_before: 1,
                cant_split: true,
                fmt_change: PropChange::boxed(0, RowProps { cant_split: false, ..Default::default() }),
                ..Default::default()
            },
            ..Default::default()
        };
        let diff = row_diff(&row.props);
        assert!(diff.iter().all(|d| d["prop"] != "wBefore" && d["prop"] != "gridBefore"), "compare snapshot hides structural offsets: {diff:?}");
        resolve_row(&mut row, false);
        assert_eq!(row.props.w_before, Some(80.0), "reject keeps the live wBefore for a compare snapshot");
        assert_eq!(row.props.grid_before, 1, "reject keeps the live gridBefore for a compare snapshot");
        assert!(!row.props.cant_split, "reject still restores the formatting change");
    }
}
