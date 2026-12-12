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
use wordcraft_doc::{Block, Blocks, Document, Paragraph, Path, Revision, RevisionKind, StoryRef};

use crate::Session;

/// Commands whose formatting edits aren't the author's own changes: accepting or rejecting
/// changes, comparing documents, undo and redo, and opening or replacing the document.
fn records(id: &str) -> bool {
    !(id.starts_with("review.accept")
        || id.starts_with("review.reject")
        || matches!(id, "review.compare" | "review.combine" | "edit.undo" | "edit.redo")
        || id.starts_with("file."))
}

/// Tables nested deeper than this aren't compared (hostile documents).
const MAX_DEPTH: usize = 16;

/// A paragraph's, table's or cell's tracked formatting change, if it carries one.
type Slot<T> = Option<Box<PropChange<T>>>;

/// What a [`Slot`] should become (which may be no change at all).
struct Replacement<T>(Slot<T>);

struct Recorder<'a> {
    author: String,
    date: String,
    before: &'a [Revision],
    revisions: &'a mut Vec<Revision>,
    styles: Option<&'a StyleSheet>,
    compare: bool,
    rid: Option<u32>,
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

    /// Whether the revision at index `rev` was created by this author before the current operation.
    fn own(&self, rev: u32) -> bool {
        self.before.get(rev as usize).is_some_and(|r| r.author == self.author)
    }

    /// The tracked change `after` should carry, given the props `before` the command (`f` strips
    /// everything that isn't formatting); `None` when it already carries the right one.
    fn change<T: Clone + PartialEq>(&mut self, before: &T, after: &T, f: fn(&T) -> T, get: fn(&T) -> &Slot<T>) -> Option<Replacement<T>> {
        self.change_values(f(before), f(after), get(before), get(after))
    }

    fn change_values<T: Clone + PartialEq>(&mut self, fb: T, fa: T, had: &Slot<T>, has: &Slot<T>) -> Option<Replacement<T>> {
        self.change_values_eq(fb, fa, had, has, Clone::clone)
    }

    fn change_values_eq<T: Clone + PartialEq, K: PartialEq>(
        &mut self,
        fb: T,
        fa: T,
        had: &Slot<T>,
        has: &Slot<T>,
        key: impl Fn(&T) -> K,
    ) -> Option<Replacement<T>> {
        let fa_key = key(&fa);
        let want = if key(&fb) == fa_key {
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
            if key(&old) == fa_key {
                None
            } else {
                let rev = own.map(|c| c.rev).unwrap_or_else(|| self.rid());
                PropChange::boxed(rev, old)
            }
        };
        (want != *has).then_some(Replacement(want))
    }

    /// Tracked paragraph-formatting change for ordinary edits, treating a `num: 0` on a
    /// paragraph whose style inherits no list as equivalent to `numbering: None`.
    fn para_props(&mut self, before: &ParaProps, after: &ParaProps) -> Option<Replacement<ParaProps>> {
        let styles = self.styles;
        self.change_values_eq(before.formatting(), after.formatting(), &before.fmt_change, &after.fmt_change, |p| normalize_para_num(p, styles))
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
        let (num_change, props) = if self.compare {
            let b_eff = effective_num(&b.props, self.styles);
            let a_eff = effective_num(&a.props, self.styles);
            let num_diff = b_eff != a_eff;
            let nc = if num_diff {
                let rev = self.rid();
                let has_styled_num = style_active_num(self.styles, a.props.style.as_deref()).is_some();
                let snapshot = if b_eff.is_none() && has_styled_num { Some(NumRef { num: 0, level: 0 }) } else { b_eff };
                Some(wordcraft_doc::props::NumChange::boxed(rev, snapshot))
            } else if a.props.num_change.is_some() {
                None
            } else {
                b.props.num_change.clone().map(Some)
            };
            // In Compare: check whether non-numbering paragraph properties changed.
            // Strip numbering only for the diff comparison, not for the stored `old`.
            let formatting_changed = strip_num(&b.props) != strip_num(&a.props);
            let p_change = if formatting_changed {
                let rev = self.rid();
                let want = PropChange::boxed(rev, b.props.formatting());
                (want != a.props.fmt_change).then_some(Replacement(want))
            } else if a.props.fmt_change.is_some() {
                None
            } else {
                b.props.fmt_change.as_ref().map(|c| Replacement(Some(c.clone())))
            };
            (nc, p_change)
        } else {
            // Normal tracked edits: keep on pPrChange (fmt_change), preserving numbering in baseline.
            let p_change = self.para_props(&b.props, &a.props);
            (None, p_change)
        };
        if runs.is_empty() && mark.is_none() && props.is_none() && num_change.is_none() {
            return;
        }
        for (from, to, want) in runs {
            let _ = a.format(from, to, &|c| c.fmt_change = want.clone());
        }
        if let Some(Replacement(m)) = mark {
            a.mark.fmt_change = m;
        }
        if let Some(Replacement(p)) = props {
            a.props.fmt_change = p;
        }
        if let Some(nc) = num_change {
            a.props.num_change = nc;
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
            match (&**b, &**a) {
                (Block::Para(pb), Block::Para(pa)) if pb.text == pa.text => {
                    if let Block::Para(pa) = Arc::make_mut(a) {
                        self.para(pb, pa);
                        // The section's properties on the paragraph (`w:sectPrChange`).
                        let (Some(b), Some(x)) = (pb.section.as_deref(), pa.section.as_deref_mut()) else { continue };
                        if let Some(Replacement(w)) = self.change(b, x, strip_section, |s| &s.fmt_change) {
                            x.fmt_change = w;
                        }
                    }
                }
                (Block::Table(tb), Block::Table(ta)) if tb.rows.len() == ta.rows.len() && tb.grid == ta.grid => {
                    let Block::Table(ta) = Arc::make_mut(a) else { continue };
                    if let Some(Replacement(w)) = self.change(&tb.props, &ta.props, strip_table, |t| &t.fmt_change) {
                        ta.props.fmt_change = w;
                    }
                    for (rb, ra) in tb.rows.iter().zip(ta.rows.iter_mut()) {
                        if let Some(Replacement(w)) = self.change(&rb.props, &ra.props, strip_row, |r| &r.fmt_change) {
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

/// The formatting-comparison strips: what isn't formatting in these properties. A cell's merge
/// is structure, a section's headers and footers are content.
fn strip_table(t: &TableProps) -> TableProps {
    TableProps { fmt_change: None, ..t.clone() }
}
fn strip_row(r: &RowProps) -> RowProps {
    RowProps { fmt_change: None, ..r.clone() }
}
fn strip_cell(c: &CellProps) -> CellProps {
    CellProps { fmt_change: None, merge_change: None, span: 0, vmerge: VMerge::None, ..c.clone() }
}
fn strip_section(s: &SectionProps) -> SectionProps {
    SectionProps { fmt_change: None, headers: Default::default(), footers: Default::default(), ..s.clone() }
}

/// The paragraph formatting stripped of list numbering and revision changes, for detecting
/// numbering-only differences.
fn strip_num(p: &ParaProps) -> ParaProps {
    ParaProps { numbering: None, ..p.formatting() }
}

/// Normalize redundant `num: 0` when the paragraph's style does not inherit a list,
/// and canonicalize the suppression level when the style does inherit a list.
fn normalize_para_num(p: &ParaProps, styles: Option<&StyleSheet>) -> ParaProps {
    let mut out = p.formatting();
    if let Some(nr) = out.numbering
        && nr.num == 0
    {
        out.numbering = style_active_num(styles, out.style.as_deref()).map(|_| NumRef { num: 0, level: 0 });
    }
    out
}

/// Keep the formatting changes the command `id` made to `s.doc` (compared with `before`) as
/// tracked formatting changes, when Track Changes and Track Formatting are on.
pub(crate) fn record(s: &mut Session, id: &str, before: &Document) {
    if !s.doc.settings.track_changes || !s.prefs.markup.track_formatting || !records(id) {
        return;
    }
    let author = s.author.clone();
    let doc = &mut s.doc;
    let styles = doc.styles.clone();
    let mut r = Recorder {
        author,
        date: super::now_iso(),
        before: &before.revisions,
        revisions: &mut doc.revisions,
        styles: Some(&styles),
        compare: false,
        rid: None,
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
    /// Create a new tracker snapshotting revisions if paragraph formatting changes are tracked.
    pub(crate) fn new(s: &Session) -> Self {
        let tracking = s.doc.settings.track_changes && s.prefs.markup.track_formatting;
        ParaPropTracker { before: if tracking { s.doc.revisions.clone() } else { Vec::new() } }
    }

    /// Return the tracked paragraph-formatting change to apply to `after`, given properties `before`.
    pub(crate) fn changed(&self, s: &mut Session, before: &ParaProps, after: &ParaProps) -> Option<Box<PropChange<ParaProps>>> {
        if !s.doc.settings.track_changes || !s.prefs.markup.track_formatting {
            return after.fmt_change.clone();
        }
        let mut r = Recorder {
            author: s.author.clone(),
            date: super::now_iso(),
            before: &self.before,
            revisions: &mut s.doc.revisions,
            styles: Some(&s.doc.styles),
            compare: false,
            rid: None,
        };
        r.para_props(before, after).map(|Replacement(change)| change).unwrap_or_else(|| after.fmt_change.clone())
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
        styles: Some(&s.doc.styles),
        compare: false,
        rid: None,
    };
    if let Some(Replacement(want)) = r.para_props(before, &after) {
        let p = s.doc.para_mut(story, path)?;
        p.props.fmt_change = want;
        p.touch();
    }
    Ok(())
}

/// Compare Documents: record how paragraph `new` (the revised version, same text) is formatted
/// differently from `old` as tracked formatting changes by `author`.
pub(crate) fn compare_formatting(
    old: &Paragraph,
    new: &mut Paragraph,
    revisions: &mut Vec<Revision>,
    styles: Option<&StyleSheet>,
    author: &str,
    date: &str,
) {
    let mut r = Recorder { author: author.to_string(), date: date.to_string(), before: &[], revisions, styles, compare: true, rid: None };
    r.para(old, new);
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
    if let Some(ch) = &p.fmt_change {
        if p.num_change.as_ref().is_some_and(|nc| nc.is_parseable()) {
            diff(&strip_num(&ch.old), &strip_num(p))
        } else {
            diff(&ch.old.formatting(), &p.formatting())
        }
    } else {
        Vec::new()
    }
}

fn style_active_num(styles: Option<&StyleSheet>, style: Option<&str>) -> Option<NumRef> {
    styles?.resolve_para(&ParaProps { style: style.map(str::to_owned), ..Default::default() }).numbering.filter(|n| n.num != 0)
}

fn effective_num(p: &ParaProps, styles: Option<&StyleSheet>) -> Option<NumRef> {
    match p.numbering {
        Some(nr) => (nr.num != 0).then_some(nr),
        None => style_active_num(styles, p.style.as_deref()),
    }
}

/// The properties a paragraph's numbering change sets.
pub fn para_num_diff(p: &ParaProps) -> Vec<Value> {
    para_num_diff_with_styles(p, None)
}

/// The properties a paragraph's numbering change sets, resolving style-inherited numbering when `styles` is provided.
pub fn para_num_diff_with_styles(p: &ParaProps, styles: Option<&StyleSheet>) -> Vec<Value> {
    let Some(nc) = &p.num_change else {
        return Vec::new();
    };
    let cur_num = if styles.is_some() { effective_num(p, styles) } else { p.numbering };
    let old_num = if styles.is_some() { nc.snapshot.filter(|n| n.num != 0) } else { nc.snapshot };
    let base = p.formatting();
    let old = ParaProps { numbering: old_num, ..base.clone() };
    let cur = ParaProps { numbering: cur_num, ..base };
    diff(&old, &cur)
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

fn rebase_numbering_for_style(eff: Option<NumRef>, target_style_num: Option<NumRef>) -> Option<NumRef> {
    if eff == target_style_num {
        None
    } else if eff.is_some() {
        eff
    } else {
        Some(NumRef { num: 0, level: 0 })
    }
}

/// Accept (drop the record) or reject (restore the old formatting) a paragraph's formatting change.
/// When no parseable numbering change is present, rejecting restores the formatting baseline's numbering.
pub fn resolve_para_fmt(p: &mut ParaProps, accept: bool) {
    resolve_para_fmt_with_styles(p, accept, None);
}

/// Like [`resolve_para_fmt`], preserving effective numbering across a style restoration when a
/// separate parseable numbering change is still pending and `styles` is provided (unless this
/// formatting revision itself stacked a later list edit on top of `num_change`).
pub fn resolve_para_fmt_with_styles(p: &mut ParaProps, accept: bool, styles: Option<&StyleSheet>) {
    let Some(ch) = p.fmt_change.take() else { return };
    if !accept {
        let cur_eff = effective_num(p, styles);
        let ch_old_eff = effective_num(&ch.old, styles);
        let keep_pending_num = p.num_change.as_ref().is_some_and(|nc| {
            let snap_eff = nc.snapshot.filter(|n| n.num != 0);
            let stacked_list_edit = ch.rev > nc.rev && ch_old_eff != cur_eff && ch_old_eff != snap_eff;
            nc.is_parseable() && !stacked_list_edit
        });
        let num = if keep_pending_num {
            if let Some(st) = styles {
                let old_style_num = style_active_num(Some(st), ch.old.style.as_deref());
                rebase_numbering_for_style(cur_eff, old_style_num)
            } else {
                p.numbering
            }
        } else {
            ch.old.numbering
        };
        let nc = p.num_change.take();
        *p = ch.old.formatting();
        p.numbering = num;
        p.num_change = nc;
    }
}

/// Accept (drop the record) or reject (restore previous numbering) a paragraph's list numbering change.
/// If a formatting change is also present on the paragraph, updates its numbering baseline to match
/// the resolved numbering so subsequent rejection of formatting does not clobber it.
pub fn resolve_para_num(p: &mut ParaProps, accept: bool) {
    resolve_para_num_with_styles(p, accept, None);
}

/// Like [`resolve_para_num`], rebasing `fmt_change.old.numbering` with style inheritance when `styles` is provided.
///
/// If a later formatting revision (`fc.rev > ch.rev`) stacked its own list change on top of this
/// numbering change, accepting keeps the later author's pre-edit baseline untouched, and rejecting
/// keeps the later author's current list while rebasing `fmt_change.old.numbering` to this change's snapshot.
pub fn resolve_para_num_with_styles(p: &mut ParaProps, accept: bool, styles: Option<&StyleSheet>) {
    let Some(ch) = p.num_change.take() else { return };
    let parseable = ch.is_parseable();
    let cur_eff = effective_num(p, styles);
    let snap_eff = ch.snapshot.filter(|n| n.num != 0);
    let stacked_fmt_num = p.fmt_change.as_ref().is_some_and(|fc| {
        let fc_old_eff = effective_num(&fc.old, styles);
        fc.rev > ch.rev && fc_old_eff != cur_eff && fc_old_eff != snap_eff
    });
    if !accept && parseable && !stacked_fmt_num {
        p.numbering = ch.snapshot;
    }
    if accept || parseable {
        // When a later revision stacked its own list change on an explicit previous list
        // (`old.numbering` present), accepting this numbering change leaves that later author's
        // baseline intact. A stripped/absent `old.numbering` still syncs to `cur_eff`.
        if accept && stacked_fmt_num && p.fmt_change.as_ref().is_some_and(|fc| effective_num(&fc.old, styles).is_some()) {
            return;
        }
        let target_eff = if !accept && parseable && stacked_fmt_num { snap_eff } else { effective_num(p, styles) };
        let new_old_num = if let Some(st) = styles {
            let old_style = p.fmt_change.as_ref().and_then(|fc| fc.old.style.as_deref());
            let old_style_num = style_active_num(Some(st), old_style);
            rebase_numbering_for_style(target_eff, old_style_num)
        } else if !accept && parseable && stacked_fmt_num {
            ch.snapshot
        } else {
            p.numbering
        };
        if let Some(fc) = p.fmt_change.as_mut() {
            fc.old.numbering = new_old_num;
        }
    }
}

/// Accept or reject a paragraph's change (both its formatting and list numbering).
pub fn resolve_para(p: &mut ParaProps, accept: bool) {
    resolve_para_fmt(p, accept);
    resolve_para_num(p, accept);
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

/// Accept or reject a row's change.
pub fn resolve_row(r: &mut Row, accept: bool) {
    if let Some(ch) = r.props.fmt_change.take().filter(|_| !accept) {
        r.props = RowProps { fmt_change: None, ..ch.old };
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
        .map(|ch| diff(&RowProps { fmt_change: None, ..ch.old.clone() }, &RowProps { fmt_change: None, ..r.clone() }))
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
