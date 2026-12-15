//! Paragraph layout: resolve runs, shape them into clusters, break lines (first-fit, as word
//! processors do), place tabs, list labels and alignment.

use std::collections::VecDeque;
use std::sync::Arc;

use wordcraft_doc::math::MathJc;
use wordcraft_doc::numbering::{Level, LevelSuffix};
use wordcraft_doc::para::{COLUMN_BREAK, InlineObject, LINE_BREAK, NoteKind, OBJ, PAGE_BREAK, PTabAlign, PTabBase, RubyAlign, SOFT_HYPHEN, WrapText};
use wordcraft_doc::props::{Align, CharProps, LineSpacing, ParaProps, TabAlign, TabLeader, TabStop};
use wordcraft_doc::resolve::{ResolvedChar, ResolvedPara};
use wordcraft_doc::section::NumFormat;
use wordcraft_doc::{Document, Paragraph};
use wordcraft_fonts::FaceRef;

use crate::NumeralMode;
use crate::fields::{FIELD_SHADING, FieldCtx, field_code_text, field_text_on, reference_link};

mod bidi;
mod builder;
mod chars;
mod grid;
mod justify;
mod lines;
mod model;
mod paragraph;
mod proof;
mod tabs;

pub use bidi::{bidi_levels, visual_order};
#[cfg(test)]
pub(crate) use builder::is_times_twin;
pub(crate) use builder::{cluster_face, draws_all, left_out};
#[cfg(test)]
use chars::{MISSING_ROMAN_FONT, lookup_family};
#[cfg(test)]
use chars::{MISSING_SANS_FONT, lookup_script_family};
pub(crate) use chars::{caps_char, push_caps};
pub use chars::{draws_something, east_asian_substitute_face, reported_font_name, substitute_face};
#[cfg(test)]
pub(crate) use chars::{ligature_features, remap_range, thai_run_face};
pub use grid::{Exclusion, Grid, is_east_asian};
#[cfg(test)]
use lines::break_lines;
pub(crate) use lines::takes_room;
pub use model::{CellText, ClKind, Cluster, Enclosed, Glyph, Label, LabelRun, Line, LineEnd, PARA_MARK_WIDTH, ParaEnv, RubyLayout, StyleRun, VisCl};
#[cfg(test)]
pub(crate) use paragraph::glue_objects;
pub use paragraph::layout_para;
#[cfg(test)]
pub(crate) use paragraph::word_widths;
pub use proof::{ProofRun, is_list_item, paragraph_issues, proof_runs, proof_text};

/// The East Asian family requested by layout for this run, before installed-font substitution.
/// A theme slot takes precedence over the inherited name and can have no resolved face.
pub fn east_asian_font<'a>(doc: &'a Document, run: &'a ResolvedChar) -> Option<&'a str> {
    chars::east_asian_font(doc, run)
}

/// A laid-out paragraph.
#[derive(Clone, Debug)]
pub struct ParaLayout {
    pub rp: ResolvedPara,
    /// Fonts the shown text (and list label) asks for that aren't installed, each with a face
    /// it was drawn in instead: a substitute or a fallback face covering its characters.
    pub substituted: Vec<(String, FaceRef)>,
    pub(crate) font_notices: Vec<crate::substituted::FontNotices>,
    pub styles: Vec<StyleRun>,
    pub glyphs: Vec<Glyph>,
    pub clusters: Vec<Cluster>,
    pub lines: Vec<Line>,
    pub label: Option<Label>,
    /// Sum of line heights (without space before/after).
    pub height: f32,
    pub text_len: usize,
    /// Drawing segments that start inside a whole-paragraph grapheme/complex-script cluster.
    /// Font or run formatting can split the drawing, but cannot introduce an edit/wrap stop.
    joined_cluster_starts: Vec<usize>,
    /// Paragraph contains fields whose text depends on the page.
    pub has_page_fields: bool,
    /// Note references (part id) in this paragraph, by cluster index.
    pub notes: Vec<(usize, u32)>,
    /// Proofing issues: (byte start, byte end, grammar?).
    pub issues: Vec<(usize, usize, bool)>,
    /// Drop cap: (clusters at the start that form it, lines it drops, the indent of those lines:
    /// the letter's width and its distance from the text, or 0 in the margin).
    pub drop_cap: Option<(usize, u8, f32)>,
    /// Clusters after which the line may break with a hyphen (soft hyphens, auto hyphenation), sorted.
    pub hyph_after: Vec<u32>,
    /// Bidi embedding level of each byte of the paragraph text (UAX #9, before the per-line
    /// rule L1). Empty when the paragraph is plain left-to-right text.
    pub bidi_levels: Vec<u8>,
    /// Width of the drop cap letter itself (without the gap to the text).
    pub drop_cap_w: f32,
    /// Laid-out equations by object index.
    pub maths: Vec<(usize, Arc<crate::math::MathLayout>)>,
    /// The legacy check boxes among its objects (inline objects' indexes).
    pub check_boxes: Vec<usize>,
    /// Inline objects that hold text (text boxes and shapes with a story): a line of them is not
    /// a line of only pictures, and keeps its font's descent (#2454).
    pub text_objects: Vec<usize>,
    /// Ruby (Phonetic Guide) text over base-text clusters, in cluster order.
    pub rubies: Vec<RubyLayout>,
    /// Display equations (on lines of their own): cluster index and justification.
    pub displays: Vec<(usize, wordcraft_doc::math::MathJc)>,
    /// Positional tabs (laid out as tab clusters): cluster index, alignment, base and leader.
    pub ptabs: Vec<(usize, PTabAlign, PTabBase, TabLeader)>,
    /// Byte ranges of the text laid out as nothing ([`left_out`]): hidden text that is not shown,
    /// tracked deletions in the final text. Resolved as laid out, table formatting included.
    pub left_out: Vec<std::ops::Range<usize>>,
    /// The text drawn by clusters that stand for an object (field results, note numbers,
    /// equations) rather than for the paragraph's own text, by cluster index, sorted, with each of
    /// the cluster's glyphs' byte range in that text (a ligature's glyph spans its letters).
    pub shown: Vec<(usize, String, Vec<std::ops::Range<usize>>)>,
    /// Shapes drawn around overstruck field text (enclosed characters, `EQ \o`), by cluster index.
    pub enclosures: Vec<(usize, Enclosed)>,
    /// Room after a cluster between Asian text and Latin text or digits ([`auto_space`]), and the
    /// blank half of a closing mark under punctuation compression ([`compress_punct`]), by
    /// cluster index, sorted. It is part of the cluster's advance, but takes no room at a line's end.
    pub auto_space: Vec<(usize, f32)>,
    /// What each compressible mark may give up on a line that would otherwise overflow
    /// ([`compress_punct`]), by cluster index, sorted. Empty unless punctuation is compressed.
    pub squeeze: Vec<Squeeze>,
    /// How much a line may squeeze its marks in all ([`SqueezeRule`]).
    pub squeeze_rule: SqueezeRule,
    /// Closing marks whose blank half is free at a line's end ([`compress_punct`]), by cluster
    /// index, sorted: a line ending in one may squeeze more.
    pub end_marks: Vec<usize>,
    /// It goes on from the last line of the paragraph before, whose mark is hidden, and shares
    /// that line ([`ParaEnv::joined`]).
    pub joined: bool,
    /// How tall the line breaker takes a row to be when it checks it against wrap areas.
    pub(crate) row_est: f32,
}

/// How much one line may take from its compressible marks in all, measured in WPS Office on
/// 20-character lines (sweeps of 1–8 marks, isolated, mixed, in pairs, opening and closing, with
/// marks, digits or letters in the last unit and without). The line has a pool: the base below,
/// plus what its last unit (what can't be broken off the line's end: `《瑞`, `中。`, `120`) is
/// wider than an em (in mode 15 half that): a closing mark's free blank half at the line end
/// comes out of the pool, and the marks share the rest equally, each at most its blank half. In mode 14 and older an automatic space
/// between Asian text and digits or Latin text shares the pool too, giving up at most half itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SqueezeRule {
    /// Compatibility mode 14 and older (any alignment): half an em, however many marks, plus
    /// what the last unit is wider than an em.
    #[default]
    HalfEm,
    /// Mode 15, justified lines only: k / (k + n/32) em for k marks on a line n em long before its
    /// last unit (WPS Office, 12 and 16 pt, 6- to 46-character lines, 1–4 marks: on 20-character
    /// lines about ¾ em for two marks, ½ for one; less on longer lines), plus half what the last
    /// unit is wider than an em.
    Justified,
}

/// Room one side of a full-width punctuation mark may give up when its line is squeezed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Squeeze {
    /// Cluster index.
    pub k: usize,
    /// Points it may give up.
    pub room: f32,
    /// The blank is on the mark's left (an opening mark): the mark itself moves left. Else the
    /// clusters after it do.
    pub left: bool,
    /// The size the line's pool is measured in: the mark's font size, or for an automatic space
    /// the Asian text's.
    pub em: f32,
    /// An automatic space between Asian text and Latin text or digits ([`auto_space`]), not a
    /// mark.
    pub gap: bool,
}

impl ParaLayout {
    /// Whether its first line is the one it shares with the paragraph before, whose mark is
    /// hidden (#3986), rather than a line of its own below it (its first word didn't fit there).
    pub(crate) fn shares_line(&self) -> bool {
        self.joined && self.lines.first().is_some_and(|l| l.top <= 0.01)
    }

    /// The room a horizontal rule at cluster `k` is placed in, from its left edge to the end of
    /// what the line has left. A first-line indent moves that end along (Word, measured with
    /// 50 % and fixed-width rules beside floats on either side and with first-line and hanging
    /// indents: 36 pt of first-line indent ends the room 36 pt past the right margin).
    pub(crate) fn rule_room(&self, line: &Line, k: usize) -> f32 {
        let adv = self.clusters.get(k).map_or(0.0, |c| c.adv);
        if line.rtl {
            return adv;
        }
        let first = if line.c0 == 0 { self.rp.indent_first } else { 0.0 };
        (line.right + first - line.cl_left(k).unwrap_or(0.0)).max(0.0)
    }

    /// Returns whether `off` is a legal caret and edit boundary, that is, not the interior start of a
    /// joined grapheme cluster.
    fn is_edit_boundary(&self, off: usize) -> bool {
        self.joined_cluster_starts.binary_search(&off).is_err()
    }

    /// At a legal group start, include every following drawing segment of that grapheme.
    /// Interior segments keep their own advance; they are never independent wrap candidates.
    fn atomic_advance(&self, k: usize) -> f32 {
        let Some(c) = self.clusters.get(k) else { return 0.0 };
        let mut advance = c.adv;
        if self.joined_cluster_starts.is_empty() || !self.is_edit_boundary(c.start) {
            return advance;
        }
        for next in self.clusters.get(k + 1..).into_iter().flatten() {
            if self.is_edit_boundary(next.start) {
                break;
            }
            advance += next.adv;
        }
        advance
    }

    /// The automatic space in cluster `k`'s advance ([`auto_space`]), 0 without one.
    /// Whether a line of the clusters `c0..c1` ends in a closing mark whose blank half is free.
    fn ends_in_free_mark(&self, c0: usize, c1: usize) -> bool {
        c1 > c0 && self.end_marks.binary_search(&(c1 - 1)).is_ok()
    }
    /// The marks of the clusters `c0..c1` that may give up room: not the right side of the mark
    /// ending the line (WPS squeezes neither a closing mark whose blank half is free there nor a
    /// closing quote, whose isn't).
    fn squeeze_marks(&self, c0: usize, c1: usize) -> &[Squeeze] {
        let from = self.squeeze.partition_point(|s| s.k < c0);
        let mut to = self.squeeze.partition_point(|s| s.k < c1).max(from);
        // (nor the automatic space after it, which the line doesn't take).
        while to > from && self.squeeze.get(to - 1).is_some_and(|s| c1 > 0 && s.k == c1 - 1 && !s.left) {
            to -= 1;
        }
        self.squeeze.get(from..to).unwrap_or_default()
    }
    /// How much the line of clusters `c0..c1` may squeeze in all, giving up room in its marks
    /// from cluster `from` on (after the line's last tab: room given up before a tab only moves
    /// the tab's start, WPS squeezes the text after it): each mark at most its blank half
    /// ([`Squeeze::room`]), the line at most what its [`SqueezeRule`] allows.
    fn squeeze_room(&self, c0: usize, from: usize, c1: usize) -> f32 {
        let marks = self.squeeze_marks(from.max(c0), c1);
        if marks.is_empty() {
            return 0.0;
        }
        let k = marks.len() as f32;
        let rooms: f32 = marks.iter().map(|s| s.room).sum();
        let em = marks.iter().map(|s| s.em).sum::<f32>() / k;
        // The last unit: the clusters after the line's last break opportunity before its end. The
        // pool grows by what it is wider than an em (`《瑞` and `瑞。` an em, `120` half an em).
        let unit = (c0..c1.saturating_sub(1)).rev().find(|&j| self.clusters.get(j).is_some_and(|c| c.break_after)).map_or(c0, |j| j + 1);
        let (base, per_em) = match self.squeeze_rule {
            SqueezeRule::HalfEm => (0.5, 1.0),
            SqueezeRule::Justified => {
                // k / (k + n/32) em: each mark at most an em over k plus a 32nd of the line before
                // the last unit (n em long), so a longer line squeezes less.
                let before: f32 = self.clusters.get(c0..unit).unwrap_or_default().iter().map(|c| c.adv).sum();
                let n = if before.is_finite() && em > 0.0 { (before / em).clamp(0.0, 10_000.0) } else { 0.0 };
                (k / (k + n / 32.0), 0.5)
            }
        };
        let unit_w: f32 = self.clusters.get(unit..c1).unwrap_or_default().iter().map(|c| c.adv).sum();
        // Less the automatic space after its last character, which the line doesn't take. A
        // closing mark has none (`kinsoku::auto_space` spaces ideographs, kana and bopomofo, not
        // their punctuation), and its free blank half comes out below.
        let last_space = if c1 > 0 && !self.ends_in_free_mark(c0, c1) { self.auto_space_after(c1 - 1) } else { 0.0 };
        let wider = if unit_w.is_finite() && em > 0.0 { ((unit_w - last_space) / em - 1.0).clamp(0.0, 100.0) } else { 0.0 };
        // A closing mark ending the line takes its blank half out of the pool.
        let free = if self.ends_in_free_mark(c0, c1) { 0.5 } else { 0.0 };
        ((base + per_em * wider - free).max(0.0) * em).min(rooms)
    }
    fn auto_space_after(&self, k: usize) -> f32 {
        self.auto_space.binary_search_by_key(&k, |a| a.0).ok().and_then(|i| self.auto_space.get(i)).map_or(0.0, |a| a.1)
    }
    /// The line the list label is drawn on: the first, unless the paragraph opens with a page
    /// break, when Word draws it with the text on the next page.
    pub fn label_line(&self) -> usize {
        let opens_with_break = self.lines.len() > 1
            && self.lines.first().is_some_and(|l| {
                l.end == LineEnd::PageBreak
                    && self.clusters.get(l.c0..l.c1).is_some_and(|cs| cs.iter().all(|c| matches!(c.kind, ClKind::PageBreak | ClKind::Marker)))
            });
        usize::from(opens_with_break)
    }
    /// x of byte offset `off` within line `li` (clamped to the line).
    pub fn x_of(&self, li: usize, off: usize) -> Option<f32> {
        let l = self.lines.get(li)?;
        let off = if self.is_edit_boundary(off) {
            off
        } else {
            // Explicit offsets at a font boundary inside a grapheme use its leading edge too.
            let k = self.clusters.partition_point(|c| c.start < off);
            self.clusters.get(..k).into_iter().flatten().rev().find(|c| self.is_edit_boundary(c.start)).map_or(0, |c| c.start)
        };
        let mut from = l.c0;
        self.x_from(l, off, &mut from)
    }
    /// [`Self::x_of`] on line `l`, looking for the cluster at `off` from cluster `*from` on (the
    /// clusters before it must all end at or before `off`: so they do when `from` was left there
    /// by an offset no greater), and leaving `from` at the cluster found. Walks a line's carets
    /// in order in one pass over its clusters.
    fn x_from(&self, l: &Line, off: usize, from: &mut usize) -> Option<f32> {
        if !l.vis.is_empty() {
            return self.x_of_bidi(l, off, from);
        }
        for k in *from..l.c1 {
            crate::work::steps(1);
            let c = self.clusters.get(k)?;
            if off <= c.start || off < c.end {
                *from = k;
                return l.xs.get(k - l.c0).copied();
            }
        }
        *from = l.c1;
        l.xs.last().copied()
    }
    /// Each caret offset on line `li` ([`Self::line_offsets`]) with its x ([`Self::x_of`]).
    pub fn line_carets(&self, li: usize) -> Vec<(usize, Option<f32>)> {
        let Some(l) = self.lines.get(li) else { return Vec::new() };
        let (mut from, mut last) = (l.c0, 0);
        self.line_offsets(li)
            .into_iter()
            .map(|off| {
                if off < last {
                    from = l.c0;
                }
                last = off;
                (off, self.x_from(l, off, &mut from))
            })
            .collect()
    }
    /// The farthest right a caret goes on left-to-right line `li`: spaces at the end of a line
    /// hang past its right edge, but the caret after them stays at the edge, as in Word (#2146);
    /// text that overflows the line still carries it. Markers and breaks after the spaces hang
    /// with them, as where the line's content ends (#6434). `None` on bidirectional lines.
    pub fn caret_limit(&self, li: usize) -> Option<f32> {
        let l = self.lines.get(li)?;
        if !l.vis.is_empty() {
            return None;
        }
        let hangs = |c: &Cluster| matches!(c.kind, ClKind::Space | ClKind::Marker | ClKind::LineBreak | ClKind::PageBreak | ClKind::ColumnBreak);
        let ink = (l.c0..l.c1).rev().find(|&k| self.clusters.get(k).is_some_and(|c| !hangs(c)));
        let end = match ink {
            Some(k) => l.xs.get(k + 1 - l.c0).copied(),
            None => l.xs.first().copied(),
        };
        Some(end.unwrap_or(l.left).max(l.right))
    }
    /// The line holding offset `off` (a position at a wrap point belongs to the next line).
    pub fn line_of(&self, off: usize) -> usize {
        for (i, l) in self.lines.iter().enumerate() {
            let next_start = self.lines.get(i + 1).map(|n| n.start);
            match next_start {
                Some(ns) if off < ns => return i,
                Some(_) => {}
                None => return i,
            }
            if matches!(l.end, LineEnd::LineBreak | LineEnd::PageBreak | LineEnd::ColumnBreak) && off < l.stop {
                return i;
            }
        }
        self.lines.len().saturating_sub(1)
    }
    /// Caret x on a bidirectional line: the leading edge of the cluster after `off` (the right
    /// edge of right-to-left text), except where `off` leaves an embedded run (the cluster before
    /// it has the higher level), which keeps the caret at that run's trailing edge, so each
    /// visual boundary of the common mixed cases has its own offset.
    fn x_of_bidi(&self, l: &Line, off: usize, from: &mut usize) -> Option<f32> {
        let k = (*from..l.c1).find(|&k| {
            crate::work::steps(1);
            self.clusters.get(k).is_some_and(|c| off < c.end || off <= c.start)
        });
        *from = k.unwrap_or(l.c1);
        let Some(k) = k else { return Some(l.end_x()) };
        let c = self.clusters.get(k)?;
        let here = l.vis.get(k - l.c0)?;
        if off > c.start || k == l.c0 {
            return Some(here.leading());
        }
        let prev = l.vis.get(k - 1 - l.c0)?;
        Some(if prev.level > here.level { prev.trailing() } else { here.leading() })
    }

    /// Visual extents, left to right, of the text between byte offsets `from..to` on line `li`
    /// (one span unless bidirectional text splits the range).
    pub fn x_spans(&self, li: usize, from: usize, to: usize) -> Vec<(f32, f32)> {
        let Some(l) = self.lines.get(li) else { return Vec::new() };
        if l.vis.is_empty() {
            return match (self.x_of(li, from), self.x_of(li, to)) {
                (Some(a), Some(b)) => vec![(a, b)],
                _ => Vec::new(),
            };
        }
        let ks: Vec<usize> = (l.c0..l.c1).filter(|&k| self.clusters.get(k).is_some_and(|c| c.start < to && c.end > from)).collect();
        match (ks.first(), ks.last()) {
            (Some(&a), Some(&b)) => l.spans(a, b + 1),
            _ => Vec::new(),
        }
    }

    /// Caret offsets a click or arrow key can reach on line `li`: whole-grapheme starts and the
    /// line end, except after a line-ending break or past a wrapped line's trailing space.
    pub fn line_offsets(&self, li: usize) -> Vec<usize> {
        let Some(l) = self.lines.get(li) else { return Vec::new() };
        let mut v: Vec<usize> =
            (l.c0..l.c1).filter_map(|k| self.clusters.get(k).filter(|c| self.is_edit_boundary(c.start)).map(|c| c.start)).collect();
        let last_break =
            l.c1 > l.c0 && self.clusters.get(l.c1 - 1).is_some_and(|c| matches!(c.kind, ClKind::LineBreak | ClKind::PageBreak | ClKind::ColumnBreak));
        let wrapped = l.c1 > l.c0 && l.end == LineEnd::Wrap && self.lines.get(li + 1).is_some();
        if !last_break && !wrapped || l.c1 == l.c0 {
            v.push(l.stop);
        }
        v
    }

    /// Byte offset closest to x on line `li`.
    pub fn off_at_x(&self, li: usize, x: f32) -> usize {
        let Some(l) = self.lines.get(li) else { return self.text_len };
        if !l.vis.is_empty() {
            let mut best = (l.start, f32::MAX);
            for (off, cx) in self.line_carets(li) {
                let d = cx.map_or(f32::MAX, |cx| (cx - x).abs());
                if d < best.1 {
                    best = (off, d);
                }
            }
            return best.0;
        }
        let mut best = l.start;
        let mut bestd = f32::MAX;
        for k in l.c0..=l.c1 {
            let Some(cx) = l.xs.get(k - l.c0) else { break };
            let off = if k < l.c1 { self.clusters.get(k).map(|c| c.start).unwrap_or(l.stop) } else { l.stop };
            if !self.is_edit_boundary(off) {
                continue;
            }
            // Don't place the caret after a line-ending break or wrap-trailing space on a wrapped line.
            if k == l.c1 && k > l.c0 {
                let lastc = self.clusters.get(k - 1);
                if lastc.is_some_and(|c| matches!(c.kind, ClKind::LineBreak | ClKind::PageBreak | ClKind::ColumnBreak)) {
                    continue;
                }
                if l.end == LineEnd::Wrap && self.lines.get(li + 1).is_some() {
                    continue;
                }
            }
            let d = (cx - x).abs();
            if d < bestd {
                bestd = d;
                best = off;
            }
        }
        best
    }
    /// The caret's ascent/descent on a line: the text's own, without line-spacing leading, kept inside the line box.
    pub fn caret_metrics(&self, li: usize) -> (f32, f32) {
        let Some(l) = self.lines.get(li) else { return (10.0, 3.0) };
        (l.text_asc.min(l.baseline - l.top), l.text_desc.min(l.top + l.height - l.baseline))
    }
}

#[cfg(test)]
mod label_spacing_tests {
    use super::*;

    const ROBOTO_METRICS: (f32, f32) = (11.1328125, 2.9296875);

    // Inject measured metric pairs after shaping so these regressions do not depend on
    // the fonts installed on the test host. Word for Mac 16.113.3, original Roboto probes.
    fn measured_label_lines(spacing: LineSpacing, label_metrics: (f32, f32), label_ascent: f32, wrap: bool, text_metrics: (f32, f32)) -> Vec<Line> {
        let doc = Document::new();
        let fields = FieldCtx::default();
        let level = Level { chr: CharProps { size: Some(24.0), ..Default::default() }, suffix: LevelSuffix::Nothing, ..Default::default() };
        let env = ParaEnv {
            doc: &doc,
            fields: &fields,
            width: 100.0,
            label: Some(("•".into(), level.clone())),
            show_hidden: false,
            hide_deleted: Default::default(),
            table: None,
            proofing: None,
            typing_word: None,
            field_codes: false,
            grid: Grid::default(),
            exclusions: &[],
            space_before: 0.0,
            eq_number: 0,
            numeral: crate::NumeralMode::default(),
            read_line_spacing: None,
            fit_objects: false,
            fitted: &[],
            joined: false,
        };
        let mut p = Paragraph::with_text(if wrap { "Alpha probe synthetic business text repeated" } else { "Alpha probe" }, Default::default());
        p.props.line_spacing = Some(spacing);
        let mut pl = layout_para(&p, &env);
        let label = pl.label.as_mut().unwrap();
        label.ascent = label_ascent;
        let label_style = label.style;
        for (i, st) in pl.styles.iter_mut().enumerate() {
            (st.ascent, st.descent) = if i == label_style as usize { label_metrics } else { text_metrics };
        }
        let mark_style = pl.clusters[0].style;
        break_lines(&mut pl, &env, mark_style, Some(&level));
        pl.lines
    }

    #[test]
    fn fallback_label_ascent() {
        crate::test_fonts();
        let body = (1921.0 / 2048.0 * 11.0, 434.0 / 2048.0 * 11.0);
        let low = measured_label_lines(LineSpacing::Multiple(1.15), (9.802246, 2.379395), 9.802246, false, body);
        let tall = measured_label_lines(LineSpacing::Multiple(1.15), (11.0, 3.586), 11.0, false, body);
        assert!((low[0].height - 14.546265).abs() < 0.001);
        assert!((tall[0].height - low[0].height - 0.682129).abs() < 0.001);
    }

    #[test]
    fn large_label_overflow_is_not_multiplied() {
        crate::test_fonts();
        for (multiple, expected) in [(1.0, 25.20), (1.25, 28.80), (2.0, 39.36)] {
            let lines = measured_label_lines(LineSpacing::Multiple(multiple), (22.265625, 5.859375), 22.265625, false, ROBOTO_METRICS);
            assert!((lines[0].height - expected).abs() <= 0.25, "{multiple}: {} vs {expected}", lines[0].height);
            if multiple == 1.0 {
                assert!((lines[0].height - lines[0].baseline - 2.9296875).abs() < 0.001, "label descent must not move the text baseline");
            }
        }
    }

    #[test]
    fn small_label_descent_does_not_inflate_text_spacing() {
        crate::test_fonts();
        let lines = measured_label_lines(LineSpacing::Multiple(1.25), (8.499023, 3.5009766), 9.0, false, ROBOTO_METRICS);
        assert!((lines[0].height - 17.52).abs() <= 0.25, "{}", lines[0].height);
    }

    #[test]
    fn label_leading_and_earlier_font_ascent_are_retained() {
        crate::test_fonts();
        // Apple Symbols 24 pt: full leading gives an 18 pt label ascent. The text
        // pitch is still Roboto 12 pt. A shorter final fallback run must not hide it.
        for metrics in [(16.998047, 7.001953), (8.0, 3.0)] {
            let lines = measured_label_lines(LineSpacing::Multiple(1.25), metrics, 18.0, false, ROBOTO_METRICS);
            assert!((lines[0].height - 24.48).abs() <= 0.25, "{}", lines[0].height);
        }
    }

    #[test]
    fn minimum_spacing_keeps_text_descent_and_label_leading() {
        crate::test_fonts();
        for (metrics, ascent, expected) in
            [((22.265625, 5.859375), 22.265625, 25.20), ((8.499023, 3.5009766), 9.0, 13.92), ((16.998047, 7.001953), 18.0, 20.88)]
        {
            let lines = measured_label_lines(LineSpacing::AtLeast(12.0), metrics, ascent, false, ROBOTO_METRICS);
            assert!((lines[0].height - expected).abs() <= 0.25, "{}", lines[0].height);
        }
    }

    #[test]
    fn labels_keep_fixed_and_minimum_spacing_rules() {
        crate::test_fonts();
        for (spacing, expected) in [(LineSpacing::Exactly(24.0), 24.0), (LineSpacing::AtLeast(30.0), 30.0)] {
            let lines = measured_label_lines(spacing, (22.265625, 5.859375), 22.265625, false, ROBOTO_METRICS);
            assert!((lines[0].height - expected).abs() < 0.001);
        }
    }

    #[test]
    fn label_overflow_only_affects_the_first_wrapped_line() {
        crate::test_fonts();
        let lines = measured_label_lines(LineSpacing::Multiple(1.25), (22.265625, 5.859375), 22.265625, true, ROBOTO_METRICS);
        assert!(lines.len() > 1);
        assert!((lines[0].height - 28.80).abs() <= 0.25);
        for line in &lines[1..] {
            assert!((line.height - 17.52).abs() <= 0.25, "{}", line.height);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ASCII shortcuts give the bidi class's answer for every character.
    #[test]
    fn strong_and_mark_shortcuts_match_the_bidi_class() {
        use unicode_bidi::BidiClass::{AL, BN, L, NSM, R};
        for c in (0..=0x10ffff).filter_map(char::from_u32) {
            let class = unicode_bidi::bidi_class(c);
            let strong = match class {
                R | AL => Some(true),
                L => Some(false),
                _ => None,
            };
            assert_eq!(bidi::strong_rtl(c), strong, "{:04x}", c as u32);
            assert_eq!(chars::is_mark(c), matches!(class, NSM | BN) && !c.is_control(), "{:04x}", c as u32);
        }
    }

    #[test]
    fn symbols_ignore_roman_hint() {
        crate::test_fonts();
        let mut d = Document::new();
        d.settings.roman_fonts = vec!["Symbol (PCL6)".into(), "Wingdings".into(), "No Such Roman Font".into()];
        for family in ["Symbol (PCL6)", "Wingdings"] {
            assert_eq!(lookup_family(&d, family), family);
        }
        assert_eq!(lookup_family(&d, "No Such Roman Font"), MISSING_ROMAN_FONT);
    }

    #[test]
    fn a_missing_font_not_classed_roman_is_looked_up_as_calibri() {
        // Measured in Word for Windows 16.0.20625: a run font that isn't installed and has no
        // alternate it can draw is drawn in Calibri whether the font table classes it as swiss,
        // modern, auto, decorative or script. The generic sans substitutes don't start with
        // Calibri (Carlito first, then Arial), so on Windows such a run came out in Arial.
        crate::test_fonts();
        let mut d = Document::new();
        assert_eq!(lookup_family(&d, "No Such Swiss Font"), MISSING_SANS_FONT);
        d.settings.modern_fonts = vec!["No Such Modern Font".into()];
        assert_eq!(lookup_family(&d, "No Such Modern Font"), MISSING_SANS_FONT);
        // An alternate that can't be drawn leaves a font that isn't roman in Calibri too.
        d.settings.font_alt_names = vec![("No Such Brand Font".into(), "No Such Alternate".into())];
        assert_eq!(lookup_family(&d, "No Such Brand Font"), MISSING_SANS_FONT);
        // The other rules still come first, and these fonts keep their name.
        d.settings.font_alt_names.push(("No Such Mono Brand".into(), "Courier New".into()));
        assert_eq!(lookup_family(&d, "No Such Mono Brand"), "Courier New");
        d.settings.roman_fonts = vec!["No Such Roman Font".into()];
        assert_eq!(lookup_family(&d, "No Such Roman Font"), MISSING_ROMAN_FONT);
        let installed = wordcraft_fonts::FALLBACK_FAMILY;
        assert_eq!(lookup_family(&d, installed), installed);
        for kept in ["Wingdings", "Angsana New", "Times New Roman", "Liberation Sans;Arial"] {
            assert_eq!(lookup_family(&d, kept), kept, "{kept}");
        }
    }

    #[test]
    fn a_missing_font_named_after_a_core_font_is_drawn_in_that_font() {
        // Measured in Word for Windows 16.0.20625: a missing font whose name starts with Arial or
        // Helv is drawn in Arial, with Times in Times New Roman, with Courier in Courier New, with
        // Segoe UI in Segoe UI, whatever its family class; its font table alternate still comes
        // first. Other names (Verdana MT, Georgia Foo, Foo Arial) are drawn in Calibri.
        crate::test_fonts();
        let mut d = Document::new();
        d.settings.roman_fonts = vec!["Arial Foo".into(), "Times MT Missing".into()];
        d.settings.modern_fonts = vec!["Helvetica Foo".into()];
        for (font, drawn) in [
            ("Arial MT", "Arial"),
            ("ArialFoo", "Arial"),
            ("Arial Foo", "Arial"),
            ("Helvetica Foo", "Arial"),
            ("Helv Foo", "Arial"),
            ("Times MT Missing", "Times New Roman"),
            ("Times New Roman Foo", "Times New Roman"),
            ("Courier Foo", "Courier New"),
            ("Segoe UI Foo", "Segoe UI"),
            ("Verdana MT", MISSING_SANS_FONT),
            ("Georgia Foo", MISSING_SANS_FONT),
            ("Foo Arial", MISSING_SANS_FONT),
        ] {
            assert_eq!(lookup_family(&d, font), drawn, "{font}");
        }
        d.settings.font_alt_names = vec![("Arial Foo".into(), "Courier New".into())];
        assert_eq!(lookup_family(&d, "Arial Foo"), "Courier New");
    }

    #[test]
    fn a_missing_east_asian_or_complex_script_font_keeps_its_name() {
        // Calibri has no CJK, Arabic or Hebrew: a missing East Asian or complex-script font with no
        // alternate keeps its name, so the script's own fallback draws it (Word: MS Mincho for
        // Chinese text in a missing `w:eastAsia` font).
        crate::test_fonts();
        let mut d = Document::new();
        assert_eq!(lookup_script_family(&d, "No Such East Asian Font"), "No Such East Asian Font");
        // Its alternate and the roman rule still apply.
        d.settings.font_alt_names = vec![("No Such East Asian Font".into(), "Courier New".into())];
        assert_eq!(lookup_script_family(&d, "No Such East Asian Font"), "Courier New");
        d.settings.roman_fonts = vec!["No Such Arabic Font".into()];
        assert_eq!(lookup_script_family(&d, "No Such Arabic Font"), MISSING_ROMAN_FONT);
    }

    /// #5847: shrink_line_spaces is a no-op when there are no spaces after the line's last tab,
    /// guarding against division by zero, negative room, or shifting pre-tab clusters.
    #[test]
    fn shrink_line_spaces_with_no_spaces_after_last_tab_is_noop() {
        crate::test_fonts();
        let chr = CharProps { font: Some("Source Sans 3".into()), size: Some(12.0), ..Default::default() };
        let mut d = Document::new();
        d.settings.compat_mode = Some(15);
        let fields = FieldCtx::default();
        let env = ParaEnv {
            doc: &d,
            fields: &fields,
            width: 468.0,
            label: None,
            show_hidden: false,
            hide_deleted: Default::default(),
            table: None,
            proofing: None,
            typing_word: None,
            field_codes: false,
            grid: Grid::default(),
            exclusions: &[],
            space_before: 0.0,
            eq_number: 0,
            numeral: Default::default(),
            read_line_spacing: None,
            fit_objects: false,
            fitted: &[],
            joined: false,
        };
        let mut p = Paragraph::with_text("n n n n\tWordWithoutSpaces", chr);
        p.props = ParaProps {
            align: Some(Align::Justify),
            tabs: Some(vec![TabStop { pos: 150.0, align: TabAlign::Left, leader: Default::default() }]),
            ..Default::default()
        };
        let mut pl = layout_para(&p, &env);
        let mark_style = pl.clusters[0].style;
        break_lines(&mut pl, &env, mark_style, None);
        let c0 = pl.lines[0].c0;
        let c1 = pl.lines[0].c1;
        let last_tab = (c0..c1).rev().find(|k| pl.clusters.get(*k).is_some_and(|c| c.kind == ClKind::Tab)).unwrap();
        let from = last_tab + 1;

        let spaces_after = (from..c1).filter(|k| pl.clusters.get(*k).is_some_and(|c| c.kind == ClKind::Space)).count();
        assert_eq!(spaces_after, 0);

        let orig_xs = pl.lines[0].xs.clone();
        let content_end = *orig_xs.last().unwrap();

        for slack in [-20.0, 0.0, f32::NEG_INFINITY] {
            let mut xs = orig_xs.clone();
            justify::shrink_line_spaces(&pl, &mut xs, (c0, from), c1, content_end, slack);
            assert_eq!(xs, orig_xs, "slack {slack} with 0 post-tab spaces must not shift any cluster");
        }
    }
}
