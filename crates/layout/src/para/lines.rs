use super::bidi::{even_row, reorder_line};
use super::grid::{Exclusion, Grid};
use super::justify::{HYPHENATION_ZONE, hyphen_glyph, shrink_line_spaces, space_room};
use super::model::{ClKind, Cluster, Line, LineEnd, ParaEnv};
use super::paragraph::word_widths;
use super::tabs::{next_tab, pl_text_at, ptab_stop, resolve_tab};
use super::{
    Align, Arc, COLUMN_BREAK, LINE_BREAK, Level, LevelSuffix, LineSpacing, MathJc, OBJ, PAGE_BREAK, ParaLayout, Paragraph, TabAlign, TabLeader,
    TabStop, VecDeque, WrapText,
};

/// Narrow cells and float spans must retain their usable width.
const MIN_LINE_WIDTH: f32 = 1.0;

/// What a paragraph's lines are broken with: the paragraph's measures and the state the lines
/// are broken in, from one to the next.
struct Breaker<'e> {
    p: &'e Paragraph,
    has_thai: bool,
    thai_justify_after: &'e [usize],
    /// Justified syllable gaps, indexed by the cluster before the gap. Empty for other text.
    aksara_gaps: Vec<bool>,
    level: Option<&'e Level>,
    rp: wordcraft_doc::resolve::ResolvedPara,
    /// The space before the paragraph that the flow laid out above it, which a Top-and-Bottom
    /// object in it is laid out again below (see [`ParaEnv::space_before`]).
    space_before: f32,
    mark_style: u32,
    exclusions: &'e [Exclusion],
    n: usize,
    width: f32,
    base_right: f32,
    first_left: f32,
    default_tab: f32,
    hanging_at: Option<f32>,
    /// Where default tab stops are counted from (see [`next_tab`]).
    tab_origin: f32,
    /// Word 2013+ (compatibility mode 15) fits more text on a justified line by shrinking its
    /// spaces (`space_room`); on a line with tabs, only the spaces after a final left/default tab.
    shrink_spaces: bool,
    /// Word 2013+ (compatibility mode 15) ends the text after a right or centre tab past the
    /// right margin at the right indent; Word 2010 and before put it at the stop.
    clamp_far_tabs: bool,
    /// Word 2013+ layout (compatibility mode 15): the narrowest span beside a Tight or Through
    /// object is the same as beside any other ([`min_span`]).
    layout_2013: bool,
    /// Word 2003's indent rules (`w:doNotSuppressIndentation`) before Word 2013's layout, for an
    /// unnumbered paragraph: a row starts right after a floating object before the indent.
    tight_indent: bool,
    /// Word stretches a justified line ending in a manual line break unless the document says not to.
    expand_break: bool,
    /// Hyphenation Options: the zone, and how many lines in a row may end with a hyphen.
    zone: f32,
    hyph_limit: usize,
    /// The width of every word, measured once: the word beside a float is measured again for
    /// every row it is tried on, and measuring it again costs a lookup rather than another pass
    /// over the word (#18).
    widths: Vec<f32>,
    /// A right-to-left paragraph is laid out from its start edge, as if mirrored: indents, tabs,
    /// the list label and alignment are measured from the right. Lines are mirrored back (and
    /// bidirectional text reordered) once broken; floating objects are mirrored in.
    rtl_para: bool,
    /// The document grid's line pitch, for paragraphs that snap to it.
    grid: Option<Grid>,
    bidi: bool,
    est_h: f32,
    table_h: f32,
    first_x0: Option<f32>,
    hcache: Vec<(u32, u32, f32)>,
    lines: Vec<Line>,
    /// The label is drawn on line 0 or, after an opening page break, line 1. Apply that
    /// line's alignment once both lines are known, before mirroring right-to-left labels.
    label_shifts: [f32; 2],
    /// The first cluster of the next line.
    i: usize,
    top: f32,
    first: bool,
    /// Whether `[top - space_before, top]` holds laid-out space before (initially and after a
    /// Top-and-Bottom push), rather than a span cleared past a side-wrapping object (#8614, #8687).
    space_band: bool,
    /// The rest of the current row: spans on the far side of floating objects, left to right.
    row_rest: VecDeque<(f32, f32)>,
    row_first: usize,
    /// Spans skipped in a row because the next word didn't fit (see `Scan::skip`).
    skipped: usize,
    /// The paragraph goes on from the line of the one before (#3986): its first line starts right
    /// after that one's text, and takes its place there whatever its own alignment.
    joined: bool,
    /// A left tab past the right indent that wrapped to start the next line.
    wrapped_tab: Option<usize>,
    /// Before Word 2013 mode, tabs keep counting their stops behind a float (see `Scan::tab`).
    tabs_behind_floats: bool,
    /// Where tabs that ran behind a float left the text: the next span's line starts there.
    carry: Option<f32>,
}

/// One line being broken: where it is, and what has been put on it.
struct Scan {
    /// The span's left and right edges, and the row's left edge.
    left: f32,
    right_edge: f32,
    row_lo: f32,
    /// The span is narrowed by a floating object.
    narrowed: bool,
    /// A line already sits on this row (a span before this one may have been skipped).
    beside: bool,
    c0: usize,
    line_start_x: f32,
    x: f32,
    xs: Vec<f32>,
    leaders: Vec<(usize, TabLeader)>,
    /// Cluster index after which we may break.
    last_break: Option<usize>,
    /// The last non-hyphen break and the x after it.
    last_plain: Option<(usize, f32)>,
    /// Where the spaces before the current word start.
    word_from: f32,
    /// Where the current run of spaces starts; a zero-width marker in it (a bookmark, hidden
    /// text) doesn't end it.
    space_from: f32,
    /// After `hyph_limit` hyphenated lines in a row this one may not end with a hyphen.
    hyph_ok: bool,
    end: LineEnd,
    /// The cluster being looked at.
    j: usize,
    /// Tab cluster, stop, and x where the tab started.
    pending_tab: Option<(usize, TabStop, f32)>,
    /// The text after a pending decimal tab looked at so far for its '.'.
    decimal: Option<DecimalScan>,
    /// The width of the spaces so far on this line, after its last tab ...
    space_w: f32,
    /// ... and how many there are.
    space_n: u32,
    /// A tab at the first line's hanging-indent stop.
    hanging_tab: Option<usize>,
    /// Whether spaces after the last tab so far may shrink (true initially and after left/default
    /// tabs; false after right, center, or decimal tabs whose anchors use unshrunk widths).
    shrink_tab: bool,
    /// Tab cluster indices on this line whose alignment is not `TabAlign::Left`.
    non_left_tabs: Vec<usize>,
    /// The first word doesn't fit a span narrowed by a floating object: it moves on whole.
    skip: bool,
    /// Where tabs behind a float had left the text when this line began.
    line_carry: Option<f32>,
    /// Where a tab that ran behind a float went.
    behind_float: Option<f32>,
}

/// The stop of the positional tab at cluster `j`, if it is one.
fn ptab_at(bk: &Breaker, pl: &ParaLayout, j: usize) -> Option<TabStop> {
    let rp = &bk.rp;
    pl.ptabs.iter().find(|t| t.0 == j).map(|&(_, a, b, l)| ptab_stop(a, b, l, bk.width, (rp.indent_left, rp.indent_right)))
}

/// Whether anything but markers (a bookmark, say) is among the clusters `c0..j`: an empty line
/// has no room to wrap from.
fn has_content(pl: &ParaLayout, c0: usize, j: usize) -> bool {
    (c0..j).any(|k| pl.clusters.get(k).is_some_and(|c| c.kind != ClKind::Marker))
}

/// A line's first item stays on it even when it doesn't fit; markers before it (a content
/// control's start, a bookmark) and floating objects' anchors take no room and don't count (Word:
/// a picture a little wider than the line, after an anchor, stays on the first line rather than
/// leaving the anchor a line of its own).
pub(crate) fn takes_room(c: &Cluster) -> bool {
    c.kind != ClKind::Marker && !(matches!(c.kind, ClKind::Object(_)) && c.adv == 0.0 && c.obj_h == 0.0)
}

/// How far the text after a decimal tab has been looked at for its first '.' (see
/// [`Scan::width_to_decimal`]): the tab, the next cluster to look at, the width before it, and
/// whether that cluster is the '.'.
#[derive(Clone, Copy, Default)]
struct DecimalScan {
    tab: usize,
    next: usize,
    width: f32,
    found: bool,
}

/// The objects' exclusions mirrored across a line of `width`, for a right-to-left paragraph.
fn mirrored_exclusions(exclusions: &[Exclusion], width: f32) -> Vec<Exclusion> {
    exclusions
        .iter()
        .map(|e| Exclusion {
            left: width - e.right,
            right: width - e.left,
            contour: e.contour.as_ref().map(|c| Arc::new(c.mirrored(e.right - e.left))),
            // Mirrored, the object's left side is the line's right.
            side: match e.side {
                WrapText::Left => WrapText::Right,
                WrapText::Right => WrapText::Left,
                s => s,
            },
            ..e.clone()
        })
        .collect()
}

const THAI_JUSTIFY_SPACE_MAX_EM: f32 = 0.5;
const THAI_JUSTIFY_GROUP_MAX_EM: f32 = 0.15;
const THAI_JUSTIFY_FRONT_PAIR_MAX_EM: f32 = 0.08;

/// Whether a Thai preposed vowel and its base consonant must stay on the same line.
pub(super) fn thai_front_pair_after(pl: &ParaLayout, p: &Paragraph, i: usize) -> bool {
    let Some(left) = pl.clusters.get(i) else {
        return false;
    };
    let Some(right) = pl.clusters.get(i + 1) else {
        return false;
    };
    if left.end != right.start {
        return false;
    }
    matches!(text_cluster_source(pl, p, i).and_then(|s| s.chars().next_back()), Some('\u{0E40}'..='\u{0E44}'))
        && matches!(text_cluster_source(pl, p, i + 1).and_then(|s| s.chars().next()), Some('\u{0E01}'..='\u{0E2E}'))
}

/// Shares available line slack evenly without exceeding any opportunity's cap.
fn capped_equal_spacing(slack: f32, caps: &[f32]) -> Vec<f32> {
    let mut added = vec![0.0; caps.len()];
    let mut active: Vec<usize> = caps.iter().enumerate().filter_map(|(i, cap)| (cap.is_finite() && *cap > 0.0).then_some(i)).collect();
    let mut remaining = if slack.is_finite() { slack.max(0.0) } else { 0.0 };
    while remaining > 0.0001 && !active.is_empty() {
        let share = remaining / active.len() as f32;
        let saturated: Vec<usize> = active
            .iter()
            .copied()
            .filter(|i| caps.get(*i).copied().unwrap_or(0.0) - added.get(*i).copied().unwrap_or(0.0) <= share + 0.0001)
            .collect();
        if saturated.is_empty() {
            for i in &active {
                if let Some(v) = added.get_mut(*i) {
                    *v += share;
                }
            }
            break;
        }
        for i in &saturated {
            if let Some(v) = added.get_mut(*i) {
                let room = (caps.get(*i).copied().unwrap_or(0.0) - *v).max(0.0);
                *v += room;
                remaining = (remaining - room).max(0.0);
            }
        }
        let mut full = vec![false; caps.len()];
        for i in &saturated {
            if let Some(f) = full.get_mut(*i) {
                *f = true;
            }
        }
        active.retain(|i| !full.get(*i).copied().unwrap_or(false));
    }
    added
}

/// Returns a cluster's finite font size, falling back to the paragraph default.
fn style_size(pl: &ParaLayout, cluster: usize) -> f32 {
    pl.clusters.get(cluster).and_then(|c| pl.styles.get(c.style as usize)).map(|s| s.size).filter(|s| s.is_finite() && *s > 0.0).unwrap_or(12.0)
}

/// Return the displayed text for a text cluster, including atomic objects.
pub(super) fn text_cluster_source<'a>(pl: &'a ParaLayout, p: &'a Paragraph, cluster: usize) -> Option<&'a str> {
    let c = pl.clusters.get(cluster)?;
    if c.kind != ClKind::Text {
        return None;
    }
    if let Ok(i) = pl.shown.binary_search_by_key(&cluster, |(i, _, _)| *i) {
        return pl.shown.get(i).map(|(_, text, _)| text.as_str());
    }
    let text = p.text.get(c.start..c.end)?;
    (!text.chars().any(|ch| matches!(ch, OBJ | LINE_BREAK | PAGE_BREAK | COLUMN_BREAK | '\t'))).then_some(text)
}

/// Select the sorted Thai gap indices wholly inside the line's justified content.
fn line_thai_groups(indices: &[usize], c0: usize, c1: usize, align_from: usize) -> &[usize] {
    let start = indices.partition_point(|&k| {
        crate::work::steps(1);
        k < c0.max(align_from)
    });
    let end = indices.partition_point(|&k| {
        crate::work::steps(1);
        k.saturating_add(1) < c1
    });
    indices.get(start..end).unwrap_or(&[])
}

/// Finds the displayed text clusters bounding one contiguous run of spaces and markers.
fn space_run_text_neighbors(pl: &ParaLayout, p: &Paragraph, run_start: usize, run_end: usize, c0: usize, c1: usize) -> Option<(usize, usize)> {
    let left = run_start.checked_sub(1)?;
    let right = run_end;
    if left < c0 || right >= c1 {
        return None;
    }
    let left_text = text_cluster_source(pl, p, left)?;
    let right_text = text_cluster_source(pl, p, right)?;
    (!left_text.is_empty() && !right_text.is_empty()).then_some((left, right))
}

/// Applies Thai justification within the per-space and per-group expansion caps.
#[allow(clippy::too_many_arguments)]
fn apply_thai_justification(
    pl: &ParaLayout,
    p: &Paragraph,
    xs: &mut [f32],
    c0: usize,
    c1: usize,
    align_from: usize,
    content_end: f32,
    slack: f32,
    thai_justify_after: &[usize],
) {
    let mut increments = vec![0.0f32; c1.saturating_sub(c0)];
    let mut space_indices = Vec::new();
    let mut space_caps = Vec::new();
    let mut run_start = c0;
    while run_start < c1 {
        crate::work::steps(1);
        let transparent = pl.clusters.get(run_start).is_some_and(|c| matches!(c.kind, ClKind::Space | ClKind::Marker));
        if !transparent {
            run_start += 1;
            continue;
        }
        let mut run_end = run_start;
        while run_end < c1 && pl.clusters.get(run_end).is_some_and(|c| matches!(c.kind, ClKind::Space | ClKind::Marker)) {
            crate::work::steps(1);
            run_end += 1;
        }
        if let Some((left, right)) = space_run_text_neighbors(pl, p, run_start, run_end, c0, c1) {
            for k in run_start.max(align_from)..run_end {
                crate::work::steps(1);
                if pl.clusters.get(k).is_some_and(|c| c.kind == ClKind::Space) && xs.get(k - c0).copied().unwrap_or(f32::MAX) < content_end - 0.01 {
                    space_indices.push(k);
                    space_caps.push(THAI_JUSTIFY_SPACE_MAX_EM * style_size(pl, left).min(style_size(pl, right)));
                }
            }
        }
        run_start = run_end;
    }
    let group_indices = line_thai_groups(thai_justify_after, c0, c1, align_from);
    for &k in group_indices {
        let cap = if thai_front_pair_after(pl, p, k) { THAI_JUSTIFY_FRONT_PAIR_MAX_EM } else { THAI_JUSTIFY_GROUP_MAX_EM };
        space_indices.push(k);
        space_caps.push(cap * style_size(pl, k).min(style_size(pl, k + 1)));
    }
    for (k, add) in space_indices.iter().zip(capped_equal_spacing(slack, &space_caps)) {
        if let Some(slot) = increments.get_mut(k - c0) {
            *slot += add;
        }
    }

    let mut extra = 0.0;
    for (i, x) in xs.iter_mut().take(c1.saturating_sub(c0)).enumerate() {
        *x += extra;
        extra += increments.get(i).copied().unwrap_or(0.0);
    }
    if let Some(end) = xs.get_mut(c1.saturating_sub(c0)) {
        *end += extra;
    }
}

/// Break a paragraph into lines, measure each line, apply the paragraph's alignment and place
/// the list label. Fills `pl.lines`, `pl.height` and the label's position.
pub(super) fn break_lines<'e>(
    pl: &mut ParaLayout,
    p: &'e Paragraph,
    env: &'e ParaEnv<'e>,
    mark_style: u32,
    level: Option<&'e Level>,
    has_thai: bool,
    thai_justify_after: &'e [usize],
) {
    let width = env.width.max(MIN_LINE_WIDTH);
    let mirrored = pl.rp.bidi.then(|| mirrored_exclusions(env.exclusions, width));
    let exclusions = mirrored.as_deref().unwrap_or(env.exclusions);
    let mut bk = Breaker::new(pl, p, (env, exclusions), mark_style, level, has_thai, thai_justify_after);
    loop {
        let mut sc = bk.begin_line(pl);
        sc.scan(&mut bk, pl);
        if sc.skip {
            bk.skip_row(&sc);
            continue;
        }
        let end = bk.close_line(pl, sc);
        if bk.next_line(pl, end) {
            break;
        }
    }
    bk.finish(pl);
}

impl<'e> Breaker<'e> {
    /// Creates a line breaker with its paragraph and Thai justification metadata.
    fn new(
        pl: &mut ParaLayout,
        p: &'e Paragraph,
        (env, exclusions): (&'e ParaEnv<'e>, &'e [Exclusion]),
        mark_style: u32,
        level: Option<&'e Level>,
        has_thai: bool,
        thai_justify_after: &'e [usize],
    ) -> Self {
        let rp = pl.rp.clone();
        let width = env.width.max(MIN_LINE_WIDTH);
        let settings = &env.doc.settings;
        let est_h = pl
            .styles
            .get(mark_style as usize)
            .map(|st| (st.ascent + st.descent) * if let LineSpacing::Multiple(m) = rp.line_spacing { m } else { 1.0 })
            .unwrap_or(14.0)
            .max(1.0);
        Breaker {
            p,
            has_thai,
            thai_justify_after,
            aksara_gaps: mark_aksara_gaps(pl, &p.text),
            level,
            mark_style,
            exclusions,
            n: pl.clusters.len(),
            width,
            base_right: (width - rp.indent_right).max(1.0),
            // On the line it shares with the paragraph before (#3986), kept clear of that one's
            // text by an exclusion, a joined paragraph's own indents don't hold its text back.
            first_left: if env.joined { (rp.indent_left + rp.indent_first).min(0.0) } else { rp.indent_left + rp.indent_first },
            default_tab: settings.default_tab,
            hanging_at: if rp.indent_first < 0.0 { Some(rp.indent_left) } else { None },
            tab_origin: if settings.odf.is_some_and(|o| o.tabs_from_indent) { rp.indent_left } else { 0.0 },
            shrink_spaces: matches!(rp.align, Align::Justify | Align::ThaiDistribute)
                && settings.effective_compat_mode() >= wordcraft_doc::COMPAT_MODE_CURRENT,
            clamp_far_tabs: settings.effective_compat_mode() >= wordcraft_doc::COMPAT_MODE_CURRENT,
            layout_2013: settings.effective_compat_mode() >= wordcraft_doc::COMPAT_MODE_CURRENT,
            tight_indent: settings.do_not_suppress_indentation
                && settings.effective_compat_mode() < wordcraft_doc::COMPAT_MODE_CURRENT
                && level.is_none()
                && pl.label.is_none()
                // A drop cap sits at the indent: starting its lines at a float's edge would put
                // them over the letter.
                && pl.drop_cap.is_none(),
            expand_break: !settings.do_not_expand_shift_return,
            zone: Some(settings.hyphenation_zone).filter(|z| z.is_finite() && *z >= 0.0).unwrap_or(HYPHENATION_ZONE).min(1584.0),
            hyph_limit: settings.consecutive_hyphen_limit as usize,
            widths: word_widths(&pl.clusters, &pl.hyph_after),
            rtl_para: rp.bidi,
            grid: Some(env.grid).filter(|g| g.line.is_some() && rp.snap_to_grid),
            bidi: rp.bidi || !pl.bidi_levels.is_empty(),
            est_h,
            // Exact spacing fixes the table-contact boundary even when the mark has other metrics.
            // Keep the existing estimate for shapes and for non-exact spacing.
            table_h: if let LineSpacing::Exactly(h) = rp.line_spacing { h } else { est_h },
            space_before: env.space_before,
            rp,
            first_x0: None,
            hcache: Vec::new(),
            lines: Vec::new(),
            label_shifts: [0.0; 2],
            i: 0,
            top: 0.0,
            first: true,
            space_band: true,
            row_rest: VecDeque::new(),
            row_first: 0,
            skipped: 0,
            joined: env.joined,
            wrapped_tab: None,
            tabs_behind_floats: settings.effective_compat_mode() < wordcraft_doc::COMPAT_MODE_CURRENT,
            carry: None,
        }
    }

    /// The first line's start: a joined paragraph's first line pushed below the shared line (its
    /// first word didn't fit there) starts at the paragraph's left indent, as its other lines do.
    fn first_indent(&self) -> f32 {
        if self.joined && self.top > 0.0 { self.rp.indent_left } else { self.first_left }
    }

    /// The left edge of the row's first span: the indent, behind a drop cap on its lines.
    fn row_left(&self, pl: &ParaLayout) -> f32 {
        let lo = if self.first { self.first_indent() } else { self.rp.indent_left };
        match pl.drop_cap {
            Some((_, dl, dw)) if dw > 0.0 && self.lines.len() < dl as usize => self.first_left.max(self.rp.indent_left) + dw,
            _ => lo,
        }
    }

    /// The next span of text: the rest of the row, else the first of the next row (flowing around
    /// floating objects: the spans beside them, or below them). Its left and right edges, and
    /// whether a floating object narrows it.
    fn next_span(&mut self, pl: &ParaLayout) -> (f32, f32, bool) {
        let narrowed = !self.row_rest.is_empty();
        if let Some((left, right)) = self.row_rest.pop_front() {
            return (left, right, narrowed);
        }
        let (mut guard, mut slots) = (0, 0);
        loop {
            let lo = self.row_left(pl);
            // A Top-and-Bottom object ending in the paragraph's space before (or reaching into
            // its first line) is a block the first line must start below, with that space before
            // laid out again under it (#7143). Look `space_before` above `self.top` initially and
            // after a Top-and-Bottom push so stacked Top-and-Bottom objects re-apply `space_before`
            // too (#8687), but not after a side-wrapping push (`row_spans` or `skip_row`), where
            // the span above `self.top` was cleared past a side-wrapping object (#8614).
            if self.first && self.space_band && self.space_before > 0.0 {
                let before = self.space_before;
                let row = (self.top - before, self.est_h + before, self.table_h + before);
                if let Some(below) = self
                    .exclusions
                    .iter()
                    .filter(|e| e.top_bottom)
                    .filter(|e| e.intersects_row(row.0, row.1, row.2, lo, self.base_right))
                    .map(|e| e.bottom)
                    .reduce(f32::max)
                    && below + before > self.top
                    && guard < 50
                {
                    self.top = below + before;
                    guard += 1;
                    continue;
                }
            }
            let row = (self.top, self.est_h, self.table_h);
            // The column provides the wrap-gap minimum. A drop cap or the preceding text
            // on a joined line takes real room, unlike a paragraph's left indent.
            let indent = if self.first { self.first_indent() } else { self.rp.indent_left };
            let column_left = if lo != indent || (self.joined && self.first && self.top == 0.0) { lo } else { 0.0 };
            match row_spans(self.exclusions, row, (lo, self.base_right), (column_left, self.width), self.tight_indent, self.layout_2013)
                .map(|mut spans| (spans.pop_front(), spans))
            {
                Ok((Some((a, b)), rest)) => {
                    // Under Word 2003's indent rules a row can start left of the indent too.
                    let moved = if self.tight_indent { (a - lo).abs() > 0.01 } else { a > lo };
                    let narrowed = !rest.is_empty() || moved || b < self.base_right;
                    self.row_rest = rest;
                    self.row_first = self.lines.len();
                    return (a, b.max(a + MIN_LINE_WIDTH), narrowed);
                }
                Err(below) if below > self.top && guard < 50 => {
                    if let Some((top, snapped)) = self.tight_slot(lo, below, slots) {
                        self.top = top;
                        // Single steps down the slots have their own budget: they don't use up
                        // the guard the objects stacked below this one need.
                        slots += 1;
                        guard += usize::from(snapped);
                    } else {
                        self.top = below;
                        guard += 1;
                    }
                    self.space_band = false;
                }
                Ok((None, _)) | Err(_) => {
                    self.row_first = self.lines.len();
                    return (lo, self.base_right.max(lo + MIN_LINE_WIDTH), narrowed);
                }
            }
        }
    }

    /// The start of a line: its span, and the list label if it is the first.
    fn begin_line(&mut self, pl: &mut ParaLayout) -> Scan {
        let row_lo = if self.first { self.first_indent() } else { self.rp.indent_left };
        // A span that ends before the carried place is passed over: the text goes to the row's next
        // span. On the row's last one (spaces after the last tab can carry past its end) it starts at
        // the span's left instead of past the margin; not compared with Word.
        let (beside, (left, right_edge, narrowed)) = loop {
            let beside = !self.row_rest.is_empty() && self.lines.len() > self.row_first;
            let span = self.next_span(pl);
            if !(self.carry.is_some_and(|c| c >= span.1 - 0.01) && !self.row_rest.is_empty()) {
                break (beside, span);
            }
        };
        let line_carry = self.carry.take();
        let x = if self.first { self.place_label(pl, left) } else { line_carry.filter(|c| *c < right_edge - 0.01).map_or(left, |c| c.max(left)) };
        Scan {
            left,
            right_edge,
            row_lo,
            narrowed,
            beside,
            c0: self.i,
            line_start_x: x,
            x,
            xs: Vec::new(),
            leaders: Vec::new(),
            last_break: None,
            last_plain: None,
            word_from: left,
            space_from: left,
            hyph_ok: self.hyph_limit == 0 || self.lines.iter().rev().take_while(|l| l.hyphen.is_some()).count() < self.hyph_limit,
            end: LineEnd::Para,
            j: self.i,
            pending_tab: None,
            decimal: None,
            space_w: 0.0,
            space_n: 0,
            hanging_tab: None,
            shrink_tab: true,
            non_left_tabs: Vec::new(),
            skip: false,
            line_carry,
            behind_float: None,
        }
    }

    /// Place the label on the first line, `left` being the first-line indent. Returns where the
    /// text starts.
    fn place_label(&self, pl: &mut ParaLayout, left: f32) -> f32 {
        let Some(lab) = pl.label.as_mut() else { return left };
        // The number is aligned at the first-line indent: its left edge, centre or right edge.
        lab.x = match self.level.map(|l| l.align) {
            Some(Align::Center) => left - lab.width / 2.0,
            Some(Align::Right) => left - lab.width,
            _ => left,
        };
        let end = lab.x + lab.width;
        match self.level.map(|l| l.suffix).unwrap_or(LevelSuffix::Tab) {
            // An empty label (a "none" level with no text) that ends right at the left indent takes
            // no tab: the text starts there, as in Word (#4985), and not at the next stop.
            LevelSuffix::Tab if lab.width <= 0.01 && (end - self.rp.indent_left).abs() <= 0.01 => end,
            LevelSuffix::Tab => {
                let t = next_tab(end, &self.rp.tabs, self.default_tab, self.hanging_at, self.tab_origin).pos;
                // The level's own tab stop after the number, when it comes first.
                match self.level.and_then(|l| l.tab).filter(|p| p.is_finite() && *p > end + 0.01) {
                    Some(p) if p < t => p,
                    _ => t,
                }
            }
            LevelSuffix::Space => end + pl.styles.get(lab.style as usize).map(|s| s.size * 0.25).unwrap_or(3.0),
            LevelSuffix::Nothing => end,
        }
    }

    /// The first word doesn't fit the span beside a floating object: try the row's next span,
    /// or the next row.
    fn skip_row(&mut self, sc: &Scan) {
        self.skipped += 1;
        if !self.row_rest.is_empty() {
            // The word goes on to the row's next span, still from the carried place.
            self.carry = sc.line_carry;
            return;
        }
        self.top = if self.lines.len() > self.row_first {
            self.top + even_row(self.lines.get_mut(self.row_first..).unwrap_or_default())
        } else {
            // Nothing on this row: go below the first object that ends, as when no span is wide
            // enough; down the line slots when only Tight or Through objects are in the way.
            self.space_band = false;
            let below = self
                .exclusions
                .iter()
                .filter(|e| e.intersects_row(self.top, self.est_h, self.table_h, sc.row_lo, self.base_right))
                .map(|e| e.bottom)
                .reduce(f32::min);
            match below {
                Some(b) => self.tight_slot(sc.row_lo, b, 0).map_or(b, |t| t.0),
                None => self.top + self.est_h,
            }
        };
    }

    /// The pitch of the line slots below an object: the last line laid out here, else the first
    /// line's height from the spacing (at-least spacing keeps its minimum, the document grid
    /// rounds up to its pitch).
    fn line_pitch(&self) -> f32 {
        if let Some(l) = self.lines.last().filter(|l| l.height > 0.0) {
            return l.height;
        }
        match (self.rp.line_spacing, self.grid.as_ref()) {
            (LineSpacing::Exactly(v), _) => v,
            (LineSpacing::AtLeast(v), Some(g)) => g.snap_height(self.est_h).max(v),
            (LineSpacing::AtLeast(v), None) => self.est_h.max(v),
            (LineSpacing::Multiple(m), Some(g)) => g.snap_height(self.est_h / m.max(f32::EPSILON)) * m,
            (LineSpacing::Multiple(..), None) => self.est_h,
        }
    }

    /// No room on the row beside objects that all are Tight or Through, the first ending at
    /// `below`: Word tries each line slot down the lines above, one pitch at a time, and starts
    /// in the first that clears them or fits (#6354), where Square and Top-and-Bottom text starts
    /// at the object's bottom. Any other object in the way (square, a table) keeps the jump
    /// below (`None`). `used` single steps taken so far; a tall object takes more than a small
    /// budget of them and goes straight to its first slot at or below its bottom (`true`).
    fn tight_slot(&self, lo: f32, below: f32, used: usize) -> Option<(f32, bool)> {
        const STEPS: usize = 16;
        let pitch = self.line_pitch();
        if !(pitch > 0.0 && pitch.is_finite()) {
            return None;
        }
        let mut hit = self.exclusions.iter().filter(|e| e.intersects_row(self.top, self.est_h, self.table_h, lo, self.base_right)).peekable();
        if hit.peek().is_none() || !hit.all(|e| e.tight && !e.top_bottom && !e.table) {
            return None;
        }
        let steps = ((below - self.top) / pitch - 1e-4).ceil().max(1.0);
        if steps > STEPS.saturating_sub(used) as f32 { Some((self.top + steps * pitch, true)) } else { Some((self.top + pitch, false)) }
    }

    /// Finish the line scanned: lay out its clusters, measure and align it, and add it.
    /// Returns how it ends.
    fn close_line(&mut self, pl: &mut ParaLayout, mut sc: Scan) -> LineEnd {
        if let Some(bx) = sc.behind_float.filter(|_| sc.end == LineEnd::Wrap) {
            self.carry = Some(sc.x.max(bx));
        }
        if sc.end == LineEnd::Para || sc.end == LineEnd::Wrap {
            let kern = if sc.end == LineEnd::Wrap && sc.j > sc.c0 { line_end_kern(pl, sc.j - 1) } else { 0.0 };
            let xc = sc.x - kern;
            resolve_tab(pl, &mut sc.pending_tab, &mut sc.xs, sc.c0, xc, &mut sc.x);
        }
        if sc.j >= self.n && sc.end != LineEnd::Wrap && !matches!(sc.end, LineEnd::LineBreak | LineEnd::PageBreak | LineEnd::ColumnBreak) {
            sc.end = LineEnd::Para;
        }
        let (c1, j, hyphen) = self.settle_clusters(pl, &mut sc);
        let v = self.measure(pl, (sc.c0, c1));
        self.align(pl, &mut sc, c1);
        let start = pl.clusters.get(sc.c0).map(|c| c.start).unwrap_or(pl.text_len);
        let stop = if c1 > sc.c0 { pl.clusters.get(c1 - 1).map(|c| c.end).unwrap_or(pl.text_len) } else { start };
        if self.first_x0.is_none() {
            self.first_x0 = sc.xs.first().copied();
        }
        let end = sc.end;
        let mut line = Line {
            top: self.top,
            height: v.height,
            baseline: v.baseline,
            text_asc: v.text_asc,
            text_desc: v.text_desc,
            leading: v.leading,
            c0: sc.c0,
            c1,
            xs: sc.xs,
            leaders: sc.leaders,
            end,
            start,
            stop,
            left: sc.left,
            right: sc.right_edge,
            hyphen,
            beside: sc.beside,
            vis: Vec::new(),
            rtl: self.rtl_para,
        };
        if self.bidi {
            reorder_line(pl, &mut line, self.width);
        }
        self.lines.push(line);
        self.first = false;
        self.skipped = 0;
        self.i = j;
        end
    }

    /// The line's clusters up to `c1` (at least one, so the paragraph progresses) with an x each
    /// and the line's end, a hyphen after the last if it wrapped at a hyphenation point. Returns
    /// the end of the clusters, where the next line starts and the hyphen.
    fn settle_clusters(&mut self, pl: &ParaLayout, sc: &mut Scan) -> (usize, usize, Option<(u32, u32, f32)>) {
        let (c0, n) = (sc.c0, self.n);
        let c1 = sc.j.max(c0);
        let (c1, j) = if c1 == c0 && c0 < n { (c0 + 1, c0 + 1) } else { (c1, sc.j) };
        while sc.xs.len() < c1 - c0 {
            let last = sc.xs.last().copied().unwrap_or(sc.line_start_x);
            let adv = pl.clusters.get(c0 + sc.xs.len().saturating_sub(1)).map(|c| c.adv).unwrap_or(0.0);
            sc.xs.push(if sc.xs.is_empty() { sc.line_start_x } else { last + adv });
        }
        sc.xs.truncate(c1 - c0);
        let hyphen = (sc.end == LineEnd::Wrap && c1 > c0 && pl.hyph_after.binary_search(&((c1 - 1) as u32)).is_ok())
            .then(|| pl.clusters.get(c1 - 1).map(|c| hyphen_glyph(pl, c.style, &mut self.hcache)))
            .flatten();
        let end_x = match (sc.xs.last(), c1.checked_sub(1).and_then(|k| pl.clusters.get(k).map(|c| (k, c)))) {
            (Some(lx), Some((k, c))) => lx + c.adv - line_end_kern(pl, k) + hyphen.map_or(0.0, |h| h.2),
            _ => sc.line_start_x,
        };
        sc.xs.push(end_x);
        (c1, j, hyphen)
    }

    /// The line's ascent and descent over its baseline from the clusters `c0..c1`, and the
    /// tallest picture on it (which sits on the baseline).
    fn extents(&self, pl: &ParaLayout, (c0, c1): (usize, usize)) -> Extents {
        let rp = &self.rp;
        let mut ex = Extents { asc: 0.0, desc: 0.0, obj_asc: 0.0, obj_desc: 0.0, text: false, single: 0.0 };
        let mut any = false;
        let dropped = pl.drop_cap.map_or(0, |d| d.0);
        for (k, c) in pl.clusters.get(c0..c1).into_iter().flatten().enumerate() {
            // Spaces and tabs never make a line taller, whatever their size: Word sizes a line by
            // its other characters (a line of only them takes the paragraph mark's), measured in
            // Word for Windows with 9 pt text and 11–20 pt tabs, spaces and ideographic spaces.
            // Floating and hidden drawings have no inline extent; their anchor font takes no height.
            let anchor = matches!(c.kind, ClKind::Object(_)) && c.adv == 0.0 && c.obj_h == 0.0;
            if matches!(c.kind, ClKind::Marker | ClKind::Space | ClKind::Tab) || anchor || c0 + k < dropped {
                continue;
            }
            let Some(st) = pl.styles.get(c.style as usize) else { continue };
            let object = if let ClKind::Object(o) = c.kind { Some(o) } else { None };
            let math = object.is_some_and(|o| pl.maths.iter().any(|(k, _)| *k == o));
            let check_box = object.is_some_and(|o| pl.check_boxes.contains(&o));
            // A text box (or a shape with text in it) is no picture: Word keeps the font's
            // descent below a line of them, alone or beside pictures (#2454).
            let holds_text = object.is_some_and(|o| pl.text_objects.contains(&o));
            // A picture sits on the baseline of its run (raised or lowered by its position):
            // the line keeps that font's ascent and descent, and grows to fit it.
            let (a, d, single_h) = if check_box {
                // Word sizes a line by a legacy check box as by text of the box's size (measured
                // with Arial at 10 and 20 pt: a 20 pt box's line is 23 pt, times the spacing).
                // The box is drawn on the unshifted baseline, so the line still holds all of it.
                let (a, d) = st.line_extent();
                let k = if st.ascent > 0.0 { c.obj_h / st.ascent } else { 1.0 };
                let (ca, cd) = ((a * k).max(c.obj_h), (d * k).max(c.obj_d));
                (ca, cd, ca + cd)
            } else if object.is_some() && c.obj_h + c.obj_d > 0.0 {
                if math {
                    // Exact spacing keeps the run's baseline; tall math may overflow the
                    // fixed line box without moving adjacent text up by its denominator.
                    let (a, d) = if matches!(rp.line_spacing, LineSpacing::Exactly(_)) { (st.ascent, st.descent) } else { (c.obj_h, c.obj_d) };
                    (a, d, a + d)
                } else {
                    ex.obj_asc = ex.obj_asc.max(c.obj_h);
                    // A lowered picture reaches below the baseline, with exact spacing no further
                    // than its height (the line's box is fixed; its baseline stays where it was).
                    let reach = if matches!(rp.line_spacing, LineSpacing::Exactly(_)) { c.obj_d.min(c.obj_h + c.obj_d) } else { c.obj_d };
                    ex.obj_desc = ex.obj_desc.max(reach);
                    (st.ascent, st.descent, st.ascent + st.descent)
                }
            } else {
                // `obj_h` / `obj_d` are set on text clusters only under ruby text or merged atomic
                // clusters whose components vary in height, which the line grows to fit; `run_h`
                // keeps the tallest individual component height so multiple spacing does not sum
                // independently maximised ascent and descent extents.
                let (a, d) = st.line_extent();
                let a = a.max(c.obj_h + st.shift);
                let d = d.max(c.obj_d);
                let h = if c.run_h > 0.0 { c.run_h } else { a + d };
                (a, d, h)
            };
            ex.asc = ex.asc.max(a);
            ex.desc = ex.desc.max(d);
            ex.single = ex.single.max(single_h);
            any = true;
            // Text needs its descent below the line; so do inline math (an object with its own
            // descent) and a check box. A line break ending the line is no text.
            ex.text |=
                math || check_box || holds_text || !matches!(c.kind, ClKind::Object(_) | ClKind::LineBreak | ClKind::PageBreak | ClKind::ColumnBreak);
        }
        if (!any || (ex.asc == 0.0 && ex.desc == 0.0))
            && let Some(st) = pl.styles.get(self.mark_style as usize)
        {
            // A raised or lowered mark moves its line's box like raised text.
            (ex.asc, ex.desc) = st.shifted(st.ascent, st.descent);
        }
        ex
    }

    /// The line's height, baseline and text extent.
    fn measure(&self, pl: &ParaLayout, range: (usize, usize)) -> Measure {
        let rp = &self.rp;
        let Extents { mut asc, mut desc, obj_asc, obj_desc, text, single } = self.extents(pl, range);
        let mut text_natural = asc + desc;
        let font_desc = desc;
        desc = desc.max(obj_desc);
        let (text_asc, text_desc) = (asc.max(obj_asc), desc);
        // With multiple spacing a line of only pictures (and spaces) is as tall as they reach,
        // raised or lowered, and never less than its font's height, a list label's font counting
        // too: they end at its bottom, and the spacing adds its share of the font's height, not
        // the label's. Beside text they take the text's ascent and descent too, each only where it
        // reaches further.
        // Word, measured with Arial at 10 and 20 pt, single, 1.15 and 1.5 spacing: a 30 pt picture
        // alone takes 30, 30 + 0.15 and 30 + 0.5 times the font's height, lowered 10 or 30 pt or
        // not; raised 10 pt, 10 more; a 6 pt one, the font's height; beside text and lowered
        // 10 pt, 30; lowered 30 pt, a 6 pt one makes a 30 pt line (`drawing` leaves the lowering
        // whole; exact spacing keeps it to the picture's height, see `extents`).
        let spacing = if let LineSpacing::Multiple(m) = rp.line_spacing { Some(m) } else { None };
        // At-least spacing too, off the document grid: pictures alone take the largest of their
        // own extent, the font's height and the spacing, the paragraph mark's descent not added
        // below them (Word for Mac 16.114.4, Georgia 11 pt at least 12 pt: an 80 pt picture alone
        // takes 80 pt). A list label is text on the line: its descent stays. The label is on the
        // first line, or the second when the paragraph opens with a page break (`label_line`).
        let break_only = |c0: usize, c1: usize| {
            pl.clusters.get(c0..c1).is_some_and(|cs| {
                cs.iter().any(|c| c.kind == ClKind::PageBreak) && cs.iter().all(|c| matches!(c.kind, ClKind::PageBreak | ClKind::Marker))
            })
        };
        // A first line holding only a page break hands the label on to the line after it.
        let label_here = (self.first && !break_only(range.0, range.1))
            || (self.lines.len() == 1 && self.lines.first().is_some_and(|l| l.end == LineEnd::PageBreak && break_only(l.c0, l.c1)));
        let labelled = label_here && pl.label.is_some();
        let at_least = matches!(rp.line_spacing, LineSpacing::AtLeast(_)) && self.grid.is_none() && !labelled;
        let pictures_alone = !text && obj_asc + obj_desc > 0.0 && (spacing.is_some() || at_least);
        let below = if pictures_alone { obj_desc } else { desc };
        let text_pictures = if pictures_alone {
            obj_asc + obj_desc
        } else if obj_asc > asc || obj_desc > font_desc {
            asc.max(obj_asc) + desc
        } else {
            0.0
        };
        // Word for Mac 16.93: a list label's font, set in the level or taken from the paragraph
        // mark, adds nothing below a picture alone on its line (144 pt at 1.25 spacing with a 24 pt
        // label: 3.6 pt below it, as without a label).
        let font_natural = text_natural;
        let mut label_extra = 0.0;
        if label_here && let Some(lab) = &pl.label {
            if !matches!(rp.line_spacing, LineSpacing::Exactly(_)) {
                // Automatic/minimum spacing keeps text descent. Only the label's ascent
                // overflow adds room, unscaled by the automatic spacing multiplier.
                label_extra = (lab.ascent - asc).max(0.0);
                asc = asc.max(lab.ascent);
                if pictures_alone {
                    let styles = lab.runs.iter().filter_map(|r| pl.styles.get(r.style as usize));
                    let (a, d) = styles.fold((asc, font_desc), |(a, d), st| (a.max(st.ascent), d.max(st.descent)));
                    text_natural = a + d;
                    label_extra = 0.0;
                }
            } else {
                for st in lab.runs.iter().filter_map(|r| pl.styles.get(r.style as usize)) {
                    asc = asc.max(st.ascent);
                    desc = desc.max(st.descent);
                }
            }
        }
        // Multiple spacing adds (m - 1) x the tallest of the line's runs, not of the line: a line
        // mixing fonts is as much taller as its runs' extents make it, once (Word for Mac and
        // Windows: 10 pt Times New Roman with 10 pt Courier New at 1.5 and double spacing).
        let run_leading = if single > 0.0 && !pictures_alone { single.min(text_natural) } else { text_natural };
        let picture_leading = if pictures_alone { font_natural } else { run_leading };
        // Keep the picture floor independent of list-label metrics.
        let natural = asc + desc;
        let pictures = if obj_asc > asc { obj_asc + desc } else { 0.0 };
        // Document grid: the line takes whole line pitches, its text centred in them.
        let grid = self.grid.as_ref();
        let (height, centred) = match (rp.line_spacing, grid) {
            (LineSpacing::Multiple(m), Some(g)) => ((g.snap_height(natural) * m).max(g.snap_height(pictures)), true),
            (LineSpacing::AtLeast(v), Some(g)) => (g.snap_height(natural.max(pictures)).max(v), true),
            (LineSpacing::Multiple(m), None) => {
                ((text_natural + (m - 1.0) * run_leading + label_extra).max(text_pictures + (m - 1.0).max(0.0) * picture_leading), false)
            }
            // Pictures alone: the font's own height is the floor, not a lowered picture's reach.
            (LineSpacing::AtLeast(v), None) => ((if pictures_alone { text_natural } else { natural }).max(text_pictures).max(v), false),
            (LineSpacing::Exactly(v), _) => (v, false),
        };
        let baseline = if centred {
            let up = asc.max(obj_asc);
            self.top + ((height - up - desc) / 2.0).max(0.0) + up
        } else if let Some(m) = spacing.filter(|_| pictures_alone) {
            self.top + (text_natural * m.min(1.0) - text_pictures).max(0.0) + obj_asc
        } else {
            self.top + baseline_offset(rp.line_spacing, asc, height, below).max(obj_asc.min(height - below))
        };
        // A picture alone on its line ends at its own bottom, text at its descent.
        let leading = (self.top + height - baseline - below).max(0.0);
        Measure { height, baseline, text_asc, text_desc, leading }
    }

    /// Alignment / justification of the line (trailing spaces hang).
    fn align(&mut self, pl: &mut ParaLayout, sc: &mut Scan, c1: usize) {
        let rp = &self.rp;
        let c0 = sc.c0;
        let content_end = content_end(pl, sc, c1);
        let slack = sc.right_edge - content_end;
        let last_tab = (c0..c1).rev().find(|k| pl.clusters.get(*k).is_some_and(|c| c.kind == ClKind::Tab));
        let align_from = last_tab.map(|k| k + 1).unwrap_or(c0);
        let display = pl.displays.iter().find(|(ci, _)| *ci >= c0 && *ci < c1).map(|d| d.1);
        // The line a paragraph shares with the one before, whose mark is hidden, starts in that
        // one, and takes its place right after that one's text (Word, #3986).
        let align = if self.joined && self.lines.is_empty() { Align::Left } else { rp.align };
        let shift = match (display, align) {
            (Some(MathJc::Left), _) => 0.0,
            (Some(MathJc::Right), _) => slack,
            (Some(_), _) => slack / 2.0,
            (None, Align::Center) => slack / 2.0,
            (None, Align::Right) => slack,
            _ => 0.0,
        };
        if shift > 0.0 && slack > 0.0 {
            // Ordinary tabs move with paragraph alignment; positional tabs keep their anchors.
            let whole_line = display.is_none() && pl.label.is_none() && !self.rtl_para && !pl.ptabs.iter().any(|(ci, ..)| *ci >= c0 && *ci < c1);
            let shift_from = if whole_line { c0 } else { align_from };
            for v in sc.xs.iter_mut().skip(shift_from - c0) {
                *v += shift;
            }
            // After a tab the label stays, as the text before the tab does.
            if last_tab.is_none()
                && let Some(label_shift) = self.label_shifts.get_mut(self.lines.len())
            {
                *label_shift = shift;
            }
        }
        // A line ending in a manual line break is stretched too, unless `doNotExpandShiftReturn` says not to.
        let stretch_end = sc.end == LineEnd::Wrap || (sc.end == LineEnd::LineBreak && self.expand_break);
        let line_has_thai = align == Align::ThaiDistribute
            && self.has_thai
            && pl.clusters.get(c0..c1).is_some_and(|clusters| {
                clusters
                    .iter()
                    .enumerate()
                    .any(|(offset, _)| text_cluster_source(pl, self.p, c0 + offset).is_some_and(|t| t.chars().any(crate::kinsoku::is_thai_text_char)))
            });
        let justify = display.is_none()
            && ((align == Align::Justify && stretch_end)
                || (align == Align::ThaiDistribute && sc.end == LineEnd::Wrap)
                || align == Align::Distribute);
        // A line that only fits with shrunk spaces is shrunk, the last line of the paragraph too,
        // unless its last tab is a non-left tab whose anchor was resolved with unshrunk widths.
        let can_shrink_tab = last_tab.is_none_or(|k| !sc.non_left_tabs.contains(&k));
        let shrink = display.is_none() && self.shrink_spaces && slack < 0.0 && can_shrink_tab;
        if shrink {
            shrink_line_spaces(pl, &mut sc.xs, (c0, align_from), c1, content_end, slack);
        } else if justify && slack > 0.0 {
            if line_has_thai {
                apply_thai_justification(pl, self.p, &mut sc.xs, c0, c1, align_from, content_end, slack, self.thai_justify_after);
            } else {
                justify_line(pl, &mut sc.xs, (c0, c1, align_from), (content_end, slack), align == Align::Distribute, &self.aksara_gaps);
            }
        }
    }

    /// After a line: whether the paragraph is done. Else the next line starts, below the row
    /// when the line ends it.
    fn next_line(&mut self, pl: &ParaLayout, end: LineEnd) -> bool {
        // Text that wrapped continues on the row's far side; anything else ends the row.
        if end != LineEnd::Wrap || self.i >= self.n {
            self.row_rest.clear();
        }
        if self.row_rest.is_empty() {
            self.top += even_row(self.lines.get_mut(self.row_first..).unwrap_or_default());
        }
        if self.i >= self.n {
            // A paragraph ending with a line break gets an empty last line.
            if matches!(end, LineEnd::LineBreak | LineEnd::PageBreak | LineEnd::ColumnBreak) {
                self.empty_last_line(pl);
            }
            return true;
        }
        self.lines.len() > 200_000
    }

    fn empty_last_line(&mut self, pl: &ParaLayout) {
        let rp = &self.rp;
        let grid = self.grid.as_ref();
        let (asc, desc) = pl.styles.get(self.mark_style as usize).map(|s| s.shifted(s.ascent, s.descent)).unwrap_or((10.0, 3.0));
        let natural = asc + desc;
        let h = match (rp.line_spacing, grid) {
            (LineSpacing::Multiple(m), Some(g)) => g.snap_height(natural) * m,
            (LineSpacing::AtLeast(v), Some(g)) => g.snap_height(natural).max(v),
            (LineSpacing::Multiple(m), None) => natural * m,
            (LineSpacing::AtLeast(v), None) => natural.max(v),
            (LineSpacing::Exactly(v), _) => v,
        };
        // The empty line's caret follows the alignment, as an empty paragraph's does.
        let slack = (self.base_right - rp.indent_left).max(0.0);
        let shift = match rp.align {
            Align::Center => slack / 2.0,
            Align::Right => slack,
            _ => 0.0,
        };
        let (width, x0) = (self.width, rp.indent_left);
        let (x0, left, right) = if self.rtl_para { (width - x0, width - self.base_right, width - x0) } else { (x0, x0, self.base_right) };
        let base = if grid.is_some() { h - desc } else { baseline_offset(rp.line_spacing, asc, h, desc) };
        self.lines.push(Line {
            top: self.top,
            height: h,
            baseline: self.top + base,
            text_asc: asc,
            text_desc: desc,
            leading: (h - base - desc).max(0.0),
            c0: self.n,
            c1: self.n,
            xs: vec![if self.rtl_para { x0 - shift } else { x0 + shift }],
            leaders: Vec::new(),
            end: LineEnd::Para,
            start: pl.text_len,
            stop: pl.text_len,
            left,
            right,
            hyphen: None,
            beside: false,
            vis: Vec::new(),
            rtl: self.rtl_para,
        });
        self.top += h;
    }

    /// Hang the drop cap from the first line's caps down to line N's baseline, left of the text.
    fn hang_drop_cap(&mut self, pl: &mut ParaLayout) {
        let rp = &self.rp;
        let lines = &self.lines;
        let Some((nc, dl, dw)) = pl.drop_cap else { return };
        let (Some(l0), Some(ln)) = (lines.first(), lines.get((dl as usize).min(lines.len()).saturating_sub(1))) else { return };
        let short = lines.len() < dl as usize;
        let dy = if short { (dl as f32 - 1.0) * l0.height } else { ln.baseline - l0.baseline };
        let lead = self.first_x0.unwrap_or(0.0) - self.first_left.max(rp.indent_left);
        // In margin, the letter's right edge stays the distance left of the text column (or of a
        // hanging first line), whatever the alignment or first-line indent: always in the margin.
        let edge = self.first_left.min(rp.indent_left);
        let in_margin = (self.first_x0.unwrap_or(0.0) - edge).max(0.0) + pl.drop_cap_w + rp.drop_cap_distance;
        let dx = if rp.drop_cap_margin { in_margin } else { dw.min(lead) };
        // Toward the start edge: left, or right (and from the letter's right edge) when mirrored.
        let dx = if self.rtl_para { pl.drop_cap_w - dx } else { dx };
        if short {
            self.top = self.top.max(l0.top + l0.height * dl as f32);
        }
        for c in pl.clusters.get(..nc).unwrap_or(&[]).to_vec() {
            for g in pl.glyphs.get_mut(c.g0 as usize..c.g1 as usize).into_iter().flatten() {
                g.dy -= dy;
                g.dx -= dx;
            }
        }
    }

    /// Store the lines and the paragraph's height, and move the label into place.
    fn finish(mut self, pl: &mut ParaLayout) {
        self.hang_drop_cap(pl);
        pl.height = self.top;
        pl.row_est = self.est_h;
        pl.lines = std::mem::take(&mut self.lines);
        let label_shift = self.label_shifts.get(pl.label_line()).copied().unwrap_or(0.0);
        if let Some(lab) = pl.label.as_mut() {
            lab.x += label_shift;
            if self.rtl_para {
                lab.x = self.width - lab.x - lab.width;
            }
        }
    }
}

/// A line's ascent and descent over the baseline, and the tallest picture on it.
struct Extents {
    asc: f32,
    desc: f32,
    obj_asc: f32,
    /// How far its lowest picture reaches below the baseline.
    obj_desc: f32,
    /// Whether the line holds text besides its pictures (spaces and tabs don't count).
    text: bool,
    /// The tallest of its runs' own heights (ascent plus descent): the multiple's leading.
    single: f32,
}

/// A line's height and baseline, and the extent of its text.
struct Measure {
    height: f32,
    baseline: f32,
    text_asc: f32,
    text_desc: f32,
    /// Room at the bottom of the line below its text or picture (see `Line::leading`).
    leading: f32,
}

/// Where the line's content ends: trailing spaces and markers hang.
fn content_end(pl: &ParaLayout, sc: &Scan, c1: usize) -> f32 {
    let mut content_end = sc.xs.last().copied().unwrap_or(sc.line_start_x);
    for k in (sc.c0..c1).rev() {
        match pl.clusters.get(k).map(|c| c.kind) {
            Some(ClKind::Space) | Some(ClKind::Marker) | Some(ClKind::LineBreak) | Some(ClKind::PageBreak) | Some(ClKind::ColumnBreak) => {
                content_end = sc.xs.get(k - sc.c0).copied().unwrap_or(content_end);
            }
            _ => {
                // The automatic space after the line's last character goes with the wrap.
                content_end -= pl.auto_space_after(k);
                break;
            }
        }
    }
    content_end
}

/// These scripts can run for a whole line without a space. On justified lines allow wrapping
/// and expansion between adjacent syllables of the same script (#7869). Use the paragraph's
/// grapheme boundaries even where a style change split the drawing of a consonant stack.
fn mark_aksara_gaps(pl: &mut ParaLayout, text: &str) -> Vec<bool> {
    if pl.rp.align != Align::Justify || text.is_ascii() {
        return Vec::new();
    }
    let mut gaps = Vec::new();
    let mut previous: Option<&mut Cluster> = None;
    let mut prior_script = None;
    for (i, c) in pl.clusters.iter_mut().enumerate() {
        if pl.joined_cluster_starts.binary_search(&c.start).is_err() {
            let script = match text.get(c.start..c.end).and_then(|s| s.chars().next()).map(u32::from) {
                Some(0x1B05..=0x1B33 | 0x1B45..=0x1B4C) => Some("Balinese"),
                Some(0xA984..=0xA9B2) => Some("Javanese"),
                Some(0x11F02 | 0x11F04..=0x11F10 | 0x11F12..=0x11F33) => Some("Kawi"),
                _ => None,
            }
            .filter(|_| c.kind == ClKind::Text);
            // A glyphless continuation of a ligature must travel with its head.
            if script.is_some()
                && script == prior_script
                && c.g1 > c.g0
                && let Some(prev) = previous
                && prev.kind == ClKind::Text
                && prev.end == c.start
            {
                prev.break_after = true;
                gaps.resize(i.saturating_sub(1), false);
                gaps.push(true);
            }
            prior_script = script;
        }
        previous = Some(c);
    }
    gaps
}

/// Stretch spaces and eligible syllable gaps to reach the margin. Distributed alignment
/// expands every gap between characters.
fn justify_line(
    pl: &ParaLayout,
    xs: &mut [f32],
    (c0, c1, align_from): (usize, usize, usize),
    (content_end, slack): (f32, f32),
    distribute: bool,
    aksara_gaps: &[bool],
) {
    // Spaces before the line's first character (after the last tab) keep their width, as in Word:
    // text indented with spaces stays where the spaces put it. Zero-width markers (a bookmark,
    // hidden text), floating objects' anchors and the break a line ends with don't count as a
    // character.
    let blank = |k: usize| {
        pl.clusters.get(k).is_some_and(|c| {
            matches!(c.kind, ClKind::Space | ClKind::Marker | ClKind::LineBreak | ClKind::PageBreak | ClKind::ColumnBreak)
                || (matches!(c.kind, ClKind::Object(_)) && c.adv == 0.0 && c.obj_h == 0.0)
        })
    };
    let text_from = (align_from..c1).find(|k| !blank(*k)).unwrap_or(c1);
    // At a wrap the gap belongs to neither line. Never expand after the last syllable.
    let gaps: Vec<usize> = (text_from..c1)
        .filter(|&k| {
            (k + 1 < c1 && aksara_gaps.get(k) == Some(&true))
                || (pl.clusters.get(k).is_some_and(|c| c.kind == ClKind::Space) && xs.get(k - c0).copied().unwrap_or(f32::MAX) < content_end - 0.01)
        })
        .collect();
    if distribute || gaps.is_empty() {
        // Distributed across the gaps between the first and last characters: spaces hanging at
        // the line's end take none, so the last character reaches the margin.
        let text_to = (text_from..c1).rev().find(|k| !blank(*k)).map_or(text_from, |k| k + 1);
        let cnt = (text_to - text_from).saturating_sub(1).max(1) as f32;
        if distribute {
            let per = slack / cnt;
            for (q, v) in xs.iter_mut().enumerate().skip(text_from - c0) {
                let k = (q + c0 - text_from) as f32;
                *v += per * k.min(cnt);
            }
        }
        return;
    }
    let per = slack / gaps.len() as f32;
    let mut add = 0.0;
    let mut si = 0;
    for k in text_from..c1 {
        if let Some(v) = xs.get_mut(k - c0) {
            *v += add;
        }
        if gaps.get(si) == Some(&k) {
            add += per;
            si += 1;
        }
    }
    if let Some(v) = xs.last_mut() {
        *v += add;
    }
}

impl Scan {
    /// Put clusters on the line until it is full or ends.
    fn scan(&mut self, bk: &mut Breaker, pl: &mut ParaLayout) {
        while self.j < bk.n && !self.step(bk, pl) {}
    }

    /// Put the cluster at `j` on the line. True when the line ends here.
    fn step(&mut self, bk: &mut Breaker, pl: &mut ParaLayout) -> bool {
        let Some(c) = pl.clusters.get(self.j).cloned() else { return true };
        match c.kind {
            ClKind::LineBreak | ClKind::PageBreak | ClKind::ColumnBreak => {
                resolve_tab(pl, &mut self.pending_tab, &mut self.xs, self.c0, self.x, &mut self.x);
                self.xs.push(self.x);
                self.end = match c.kind {
                    ClKind::LineBreak => LineEnd::LineBreak,
                    ClKind::PageBreak => LineEnd::PageBreak,
                    _ => LineEnd::ColumnBreak,
                };
                self.j += 1;
                true
            }
            ClKind::Tab => self.tab(bk, pl),
            _ => self.cluster(bk, pl, &c),
        }
    }

    /// A tab: its stop, and the room to it. True when the line ends before it.
    fn tab(&mut self, bk: &mut Breaker, pl: &mut ParaLayout) -> bool {
        let j = self.j;
        // Only the spaces after a line's last tab shrink (measured in Word for Mac).
        self.space_w = 0.0;
        self.space_n = 0;
        resolve_tab(pl, &mut self.pending_tab, &mut self.xs, self.c0, self.x, &mut self.x);
        let rp = &bk.rp;
        let ptab = ptab_at(bk, pl, j);
        let mut stop = ptab.unwrap_or_else(|| next_tab(self.x, &rp.tabs, bk.default_tab, bk.hanging_at, bk.tab_origin));
        if ptab.is_none() && bk.clamp_far_tabs && matches!(stop.align, TabAlign::Right | TabAlign::Center) && stop.pos > bk.width + 0.01 {
            // Past the margin, Word 2013+ ends the text at the right indent, as a right tab, with
            // the leader; a stop between the indent and the margin stays where it is.
            stop = TabStop { pos: self.right_edge, align: TabAlign::Right, leader: stop.leader };
        }
        // A positional tab whose place the text has passed goes there on the next line
        // (ECMA-376 §17.3.3.23); a line with nothing but markers on it is empty.
        if ptab.is_some() && stop.pos < self.x - 0.01 && has_content(pl, self.c0, j) {
            self.end = LineEnd::Wrap;
            return true;
        }
        self.xs.push(self.x);
        if ptab.is_none() && stop.pos > self.right_edge + 0.01 && stop.align == TabAlign::Left {
            if bk.tabs_behind_floats
                && bk.row_rest.back().is_some_and(|s| stop.pos < s.1 - 0.01)
                // Something that takes room comes before it (not just a float's anchor).
                && (self.c0..j).any(|k| pl.clusters.get(k).is_some_and(takes_room))
            {
                // A float cuts the line short before the stop and the row goes on past
                // it, and past the stop. Before Word 2013 mode the tab still goes to its
                // stop, behind the float, and the text after it goes on in the next span,
                // from there at the earliest; in Word 2013 mode it starts the next span
                // and goes to the first stop there (below). One Word PDF for each mode; the
                // mode deciding it is inferred (they also differ in header against body).
                if let Some(c) = pl.clusters.get_mut(j) {
                    c.adv = 0.0;
                }
                self.x = stop.pos.max(self.x);
                self.behind_float = Some(self.x);
                self.last_break = Some(j);
                self.j += 1;
                return false;
            }
            // Not when only markers (a bookmark, say) are before it: the line is empty.
            if has_content(pl, self.c0, j) {
                // Tab past the right indent wraps: like Word, it starts the next line
                // and goes to the first stop there (a TOC entry's leader and page number).
                self.xs.pop();
                self.end = LineEnd::Wrap;
                bk.wrapped_tab = Some(j);
                return true;
            }
            if bk.wrapped_tab == Some(j) && self.narrowed && stop.pos > bk.base_right + 0.01 && bk.skipped < 50 {
                // A left tab past the right indent that wrapped into a span narrowed by a
                // floating object (the far side of it, say): like Word, it goes on to the
                // first line clear of the object (#6577). A stop inside the right indent
                // keeps the zero-width path below.
                self.skip = true;
                return true;
            }
            if bk.wrapped_tab == Some(j) {
                // Still past the right indent on the line it wrapped to: it takes no
                // room, and its text starts at the indent rather than on a line of its own.
                if let Some(c) = pl.clusters.get_mut(j) {
                    c.adv = 0.0;
                }
                self.last_break = Some(j);
                self.j += 1;
                return false;
            }
        }
        self.place_tab(pl, stop);
        if bk.first && bk.hanging_at.is_some_and(|h| (stop.pos - h).abs() < 0.01) {
            self.hanging_tab = Some(j);
        }
        self.last_break = Some(j);
        self.j += 1;
        false
    }

    /// Give the tab at `j` its room to `stop`, or wait for the text after it (a right, centre or
    /// decimal tab).
    fn place_tab(&mut self, pl: &mut ParaLayout, stop: TabStop) {
        let j = self.j;
        self.shrink_tab = stop.align == TabAlign::Left;
        if !self.shrink_tab {
            self.non_left_tabs.push(j);
        }
        match stop.align {
            TabAlign::Left | TabAlign::Bar | TabAlign::Clear => {
                let w = (stop.pos - self.x).max(0.0);
                if let Some(c) = pl.clusters.get_mut(j) {
                    c.adv = w;
                }
                self.x += w;
            }
            _ => {
                // Its room grows from nothing with its text (a tab moved on from the line before
                // may still hold the width it had there).
                if let Some(c) = pl.clusters.get_mut(j) {
                    c.adv = 0.0;
                }
                self.pending_tab = Some((j, stop, self.x));
            }
        }
        if stop.leader != TabLeader::None {
            self.leaders.push((j, stop.leader));
        }
    }

    /// Whether text after a right/centre tab grows leftwards into the tab's space first. Up to a
    /// right stop it fits even past the right indent (Word: a TOC entry whose text ends
    /// less than a digit short of the indent keeps its page number on its line when the stop is
    /// at the margin); unshifted, the text after the tab ends at `x - room`.
    fn absorbs(&self, pl: &ParaLayout, advance: f32) -> bool {
        self.pending_tab.is_some_and(|(tj, stop, _)| {
            let room = pl.clusters.get(tj).map(|t| t.adv).unwrap_or(0.0);
            match stop.align {
                // Not where a floating object narrows the line: the text would run into it.
                TabAlign::Right => room >= advance || (!self.narrowed && self.x - room + advance <= stop.pos + 0.01),
                TabAlign::Decimal => room >= advance,
                TabAlign::Center => room >= advance / 2.0 && self.x + advance / 2.0 <= self.right_edge + 0.01,
                _ => false,
            }
        })
    }

    /// A text or object cluster. True when the line ends before or at it.
    fn cluster(&mut self, bk: &mut Breaker, pl: &mut ParaLayout, c: &Cluster) -> bool {
        let (j, c0) = (self.j, self.c0);
        // A display equation sits on a line of its own.
        let is_display = pl.displays.iter().any(|(ci, _)| *ci == j);
        if is_display && has_content(pl, c0, j) {
            self.end = LineEnd::Wrap;
            return true;
        }
        // A grapheme can have several drawing segments; fit it as one unit while keeping
        // each segment's font, glyphs and position for painting.
        let keep_thai_front_pair = bk.rp.align == Align::ThaiDistribute && bk.has_thai;
        let front_pair = keep_thai_front_pair && thai_front_pair_after(pl, bk.p, j);
        let joins_front = keep_thai_front_pair && j > c0 && thai_front_pair_after(pl, bk.p, j - 1);
        let advance = pl.atomic_advance(j) + if front_pair { pl.atomic_advance(j + 1) } else { 0.0 };
        let absorbs = self.absorbs(pl, advance);
        let shrink = if bk.shrink_spaces && self.shrink_tab {
            space_room(self.space_w, self.space_n, self.x + advance - pl.auto_space_after(j) - self.word_from)
        } else {
            0.0
        };
        let fits = absorbs
            || self.x + advance - pl.auto_space_after(j) - line_end_kern(pl, j) <= self.right_edge + shrink + 0.01
            || c.kind == ClKind::Space
            || c.kind == ClKind::Marker;
        if !fits && !joins_front && pl.is_edit_boundary(c.start) {
            if (c0..j).any(|k| pl.clusters.get(k).is_some_and(takes_room)) {
                self.wrap(bk, pl);
                return true;
            }
            // In current layout the first text cluster must fit the indented span beside a
            // float. Give it the next span or a full-width line when it fits there. Inline
            // objects retain their separate first-item rule (including horizontal rules).
            if c.kind == ClKind::Text && bk.layout_2013 && self.narrowed && bk.skipped < 50 && advance <= bk.base_right - self.row_lo + 0.01 {
                self.skip = true;
                return true;
            }
        }
        self.xs.push(self.x);
        let blank = |c: &Cluster| matches!(c.kind, ClKind::Space | ClKind::Marker);
        if blank(c) && !(j > c0 && pl.clusters.get(j - 1).is_some_and(blank)) {
            self.space_from = self.x;
        }
        self.x += c.adv;
        if c.kind == ClKind::Space {
            self.space_w += c.adv;
            self.space_n = self.space_n.saturating_add(1);
        }
        self.shift_pending_tab(pl);
        if is_display {
            self.end_display(pl, bk.n);
            return true;
        }
        if c.break_after && !front_pair {
            self.note_break(bk, pl, c, shrink);
        }
        self.j += 1;
        false
    }

    /// The width up to the first '.' of the text after the tab at `tj`, up to cluster `j`. The
    /// text is shifted after each of its clusters, so the clusters already looked at are not
    /// walked again: a long run without a '.' after a decimal tab is looked at once, not once
    /// per cluster.
    fn width_to_decimal(&mut self, pl: &ParaLayout, tj: usize, j: usize) -> Option<f32> {
        let start = DecimalScan { tab: tj, next: tj + 1, width: 0.0, found: false };
        let d = self.decimal.get_or_insert(start);
        if d.tab != tj || d.next > j.saturating_add(1) {
            *d = start;
        }
        while !d.found && d.next <= j {
            crate::work::steps(1);
            let cc = pl.clusters.get(d.next)?;
            if pl_text_at(cc) {
                d.found = true;
            } else {
                d.width += cc.adv;
                d.next += 1;
            }
        }
        d.found.then_some(d.width)
    }

    /// Text after a decimal/centre/right tab shifts as it grows.
    fn shift_pending_tab(&mut self, pl: &mut ParaLayout) {
        let Some((tj, stop, tx)) = self.pending_tab else { return };
        // For a right tab `x` includes the room the tab has so far (it starts from none).
        let old = pl.clusters.get(tj).map(|c| c.adv).unwrap_or(0.0);
        let seg_w = self.x - tx - if stop.align == TabAlign::Right { old } else { 0.0 };
        let shift = match stop.align {
            TabAlign::Right => stop.pos - tx - seg_w,
            TabAlign::Center => stop.pos - tx - seg_w / 2.0,
            // Width up to the first '.' in the segment.
            TabAlign::Decimal => stop.pos - tx - self.width_to_decimal(pl, tj, self.j).unwrap_or(seg_w),
            _ => 0.0,
        };
        let shift = shift.max(0.0);
        if (shift - old).abs() > 0.001 {
            let delta = shift - old;
            if let Some(c) = pl.clusters.get_mut(tj) {
                c.adv = shift;
            }
            let from = tj + 1 - self.c0;
            for v in self.xs.iter_mut().skip(from) {
                *v += delta;
            }
            self.x += delta;
        }
    }

    /// A display equation ends its line: markers right after it stay on its line; anything else
    /// starts a new one.
    fn end_display(&mut self, pl: &ParaLayout, n: usize) {
        self.j += 1;
        while self.j < n && pl.clusters.get(self.j).is_some_and(|c| c.kind == ClKind::Marker) {
            self.xs.push(self.x);
            self.j += 1;
        }
        self.end = if self.j >= n { LineEnd::Para } else { LineEnd::Wrap };
    }

    /// The cluster (already on the line) is followed by a break opportunity, or a hyphenation point.
    fn note_break(&mut self, bk: &mut Breaker, pl: &ParaLayout, c: &Cluster, shrink: f32) {
        let j = self.j;
        if pl.hyph_after.binary_search(&(j as u32)).is_err() {
            self.last_break = Some(j);
            self.last_plain = Some((j, self.x));
            // From the start of the spaces before the word, all of them: Word lets a word after a
            // run of spaces ("terms      and") overrun as far as the word and the run allow.
            self.word_from = if matches!(c.kind, ClKind::Space | ClKind::Marker) { self.space_from } else { self.x };
        } else if self.hyph_ok
            && !pl.clusters.get(j + 1).is_some_and(|n| n.kind == ClKind::Text && n.g1 <= n.g0)
            && self.x - line_end_kern(pl, j) + hyphen_glyph(pl, c.style, &mut bk.hcache).2 <= self.right_edge + shrink + 0.01
        {
            self.last_break = Some(j);
        }
    }

    /// The cluster at `j` doesn't fit: wrap, backing up to the last break opportunity on the line.
    fn wrap(&mut self, bk: &mut Breaker, pl: &ParaLayout) {
        let c0 = self.c0;
        self.end = LineEnd::Wrap;
        // Hyphenate only when the plain break leaves more than the hyphenation zone empty.
        if let (Some(bk_i), Some((pj, px))) = (self.last_break, self.last_plain)
            && pj >= c0
            && pj < bk_i
            && pl.hyph_after.binary_search(&(bk_i as u32)).is_ok()
            && self.right_edge - px <= bk.zone
        {
            self.last_break = Some(pj);
        }
        self.tab_with_its_text(bk, pl);
        if let Some(b) = self.last_break.filter(|b| *b >= c0) {
            self.xs.truncate(b + 1 - c0);
            self.j = b + 1;
            // Recompute x for the kept clusters.
            self.x = self.xs.last().copied().unwrap_or(self.line_start_x) + pl.clusters.get(b).map(|c| c.adv).unwrap_or(0.0);
        } else {
            self.break_long_word(bk, pl);
        }
    }

    /// The text after a tab doesn't fit: like Word, the tab goes to the next line with its text
    /// and takes the first stop there (a TOC entry's page number stays at the right margin, after
    /// a leader) instead of ending this line. Not at the first line's hanging-indent stop (a label
    /// such as "[1]" keeps its tab), nor when the word after it wouldn't fit after the tab there
    /// either: the tab would get a line of its own. Nor a left tab that ran behind a float: its
    /// text goes on past the float.
    // shortcut: measured against the next line unnarrowed; beside a float the tab can still get
    // a span of its own, upgrade if that shows up in documents.
    fn tab_with_its_text(&mut self, bk: &Breaker, pl: &ParaLayout) {
        // The room after the tab once it's moved: past its stop on the next line (a positional
        // tab's own place, else the first stop).
        let moved_room = |tj| {
            let next_stop =
                ptab_at(bk, pl, tj).unwrap_or_else(|| next_tab(bk.rp.indent_left, &bk.rp.tabs, bk.default_tab, bk.hanging_at, bk.tab_origin));
            match next_stop.align {
                TabAlign::Left | TabAlign::Bar | TabAlign::Clear => bk.base_right - next_stop.pos,
                _ => bk.base_right - bk.rp.indent_left,
            }
        };
        if let Some(tj) = self.last_break
            && pl.clusters.get(tj).is_some_and(|c| c.kind == ClKind::Tab)
            && self.hanging_tab != Some(tj)
            // After a tab has run behind a float, only one still waiting for its text moves.
            && (self.behind_float.is_none() || self.pending_tab.is_some())
            && (self.c0..tj).any(|k| pl.clusters.get(k).is_some_and(takes_room))
            && bk.widths.get(tj + 1).is_some_and(|w| *w <= moved_room(tj) + 0.01)
        {
            self.last_break = Some(tj - 1);
            self.pending_tab = None;
            self.leaders.retain(|(k, _)| *k < tj);
            self.non_left_tabs.retain(|&k| k < tj);
        }
    }

    /// No opportunity to break: break here (a long word), unless the span is beside a floating
    /// object and the word fits the full line; then it tries the row's next span, or the next row.
    /// The word runs to the next break that isn't a hyphenation point.
    fn break_long_word(&mut self, bk: &Breaker, pl: &ParaLayout) {
        let (c0, j) = (self.c0, self.j);
        let full = bk.base_right - self.row_lo;
        self.skip = self.narrowed && bk.skipped < 50 && bk.widths.get(c0).is_some_and(|w| *w <= full + 0.01);
        // Never split a ligature's letters or a grapheme's drawing segments across
        // lines: back up to their first segment (unless it starts the line).
        let glyphless = |k: usize| pl.clusters.get(k).is_some_and(|c| c.kind == ClKind::Text && c.g1 <= c.g0);
        let mut b = j;
        let joins_front = |b: usize| bk.rp.align == Align::ThaiDistribute && bk.has_thai && b > c0 && thai_front_pair_after(pl, bk.p, b - 1);
        while b > c0 + 1 && (glyphless(b) || joins_front(b) || pl.clusters.get(b).is_some_and(|c| !pl.is_edit_boundary(c.start))) {
            b -= 1;
        }
        while b > c0 && pl.clusters.get(b).is_some_and(|c| !pl.is_edit_boundary(c.start)) {
            b -= 1;
        }
        if b < j
            && b > c0
            && !self.skip
            && let Some(bx) = self.xs.get(b - c0).copied()
        {
            self.xs.truncate(b - c0);
            self.x = bx;
            self.j = b;
        }
    }
}

/// The kerning cluster `j` loses when the line ends after it inside a word: Word measures a line's
/// last letter without its pair with the letter that goes on to the next line (a cell's width
/// swept a twip at a time in Word: the letters before a broken kerning pair fit only where they
/// fit on their own, without the pair).
fn line_end_kern(pl: &ParaLayout, j: usize) -> f32 {
    match (pl.clusters.get(j), pl.clusters.get(j + 1)) {
        (Some(c), Some(next)) if next.kind == ClKind::Text => c.kern,
        _ => 0.0,
    }
}

/// Narrowest span text flows into beside a floating table, points. Word puts an empty
/// paragraph beside a floating table in a 21.3pt gap but not in an 18.6pt one.
const MIN_SPAN: f32 = 20.0;

/// Narrowest span text flows into beside a floating picture or shape, points: Word puts a line
/// in an 18pt gap to its wrap area but not in a 17.95pt one, for square, tight and through
/// wrapping alike, whatever the text (#6316).
const MIN_SPAN_OBJECT: f32 = 18.0;

/// Tight and Through wrapping before Word 2013 layout (compatibility mode 14 and below) need
/// only half that: 9pt fits, 8.95pt doesn't.
const MIN_SPAN_CONTOUR_OLD: f32 = 9.0;

/// The narrowest span text goes into beside `e`, with Word 2013 layout or later (`current`).
fn min_span(e: &Exclusion, current: bool) -> f32 {
    match (e.table || e.joint, e.tight) {
        (true, _) => MIN_SPAN,
        (false, true) if !current => MIN_SPAN_CONTOUR_OLD,
        _ => MIN_SPAN_OBJECT,
    }
}

/// Where a row starts under Word 2003's indent rules: right after the floating objects that end
/// at or before the indent `lo` on this row and let text past their right side (their outline's
/// right edge for Tight and Through wrapping), never left of the paragraph's own left edge (0) or
/// right of `lo`; `lo` if there are none.
fn tight_row_start(exclusions: &[Exclusion], (top, h, table_h): (f32, f32, f32), lo: f32) -> f32 {
    exclusions
        .iter()
        .filter(|e| !e.top_bottom && e.side != WrapText::Left && e.right <= lo && e.intersects_row(top, h, table_h, f32::NEG_INFINITY, lo))
        .filter_map(|e| match &e.contour {
            None => Some(e.right),
            Some(c) => c.occupied(top - e.top, top + h - e.top).into_iter().map(|(_, b)| b + e.left).reduce(f32::max),
        })
        .reduce(f32::max)
        // A float out in the left margin doesn't pull the text into the margin after it.
        .map_or(lo, |edge| edge.max(0.0).min(lo))
}

/// How far below a line's top its baseline sits. Multiple spacing at or above single keeps the
/// text at the top of the line and puts the extra leading below the baseline; below single it
/// shrinks the whole box, ascent included (Word's output for docxide-pdf's fixtures: 1.15-spaced
/// Times New Roman 12pt sits one ascent below the line top, not 1.8pt lower). Exact and at-least
/// spacing keep the descent below the baseline and the rest above it.
fn baseline_offset(spacing: LineSpacing, asc: f32, height: f32, desc: f32) -> f32 {
    match spacing {
        LineSpacing::Multiple(m) => asc * m.min(1.0),
        LineSpacing::AtLeast(_) | LineSpacing::Exactly(_) => height - desc,
    }
}

/// The spans of a row at `top` (about `h` tall) between `lo` and `hi` that text can use around
/// the exclusions, left to right (Square wrapping uses both sides of an object); the gap between
/// the bounding objects and the column edges must meet the minimum (`current`: Word 2013 layout
/// or later). The paragraph's indents still bound the text within that gap (#6353).
/// `Err(y)`: none here, try again at `y` (below what's in the way). With `tight_indent` (Word
/// 2003's indent rules, `w:doNotSuppressIndentation`) a row starts right after a floating object
/// that ends before `lo`, the indent ignored (ECMA-376 Part 4 §14.8.3.12: a paragraph indented
/// 1" tightly wraps an object at 0.25").
fn row_spans(
    exclusions: &[Exclusion],
    (top, h, table_h): (f32, f32, f32),
    (lo, hi): (f32, f32),
    column: (f32, f32),
    tight_indent: bool,
    current: bool,
) -> Result<VecDeque<(f32, f32)>, f32> {
    let lo = if tight_indent { tight_row_start(exclusions, (top, h, table_h), lo) } else { lo };
    // The older tight-indent rule and a joint's own minimum depend on the actual row.
    let joint = exclusions.iter().any(|e| e.joint && e.intersects_row(top, h, table_h, lo, hi));
    let column = if tight_indent || joint { (lo, hi) } else { column };
    wrap_spans(exclusions, (top, h, table_h), (lo, hi), column, Some(current))
}

/// Spans clear for the whole height of a block. The block supplies its own required width.
pub(crate) fn block_spans(exclusions: &[Exclusion], height: f32, bounds: (f32, f32)) -> Result<VecDeque<(f32, f32)>, f32> {
    // Unlike a text line, a table fragment can end where another table starts.
    wrap_spans(exclusions, (0.0, height, height.next_down()), bounds, bounds, None)
}

fn wrap_spans(
    exclusions: &[Exclusion],
    (top, h, table_h): (f32, f32, f32),
    (lo, hi): (f32, f32),
    (column_left, column_right): (f32, f32),
    layout_2013: Option<bool>,
) -> Result<VecDeque<(f32, f32)>, f32> {
    // Measure the whole gap even when an indent removes part of it from the usable text
    // span. Also include negative indents: they extend the usable text past the column,
    // but that extra room cannot satisfy a minimum measured from the column edge.
    let (span_lo, span_hi) = (lo.min(column_left), hi.max(column_right));
    let here: Vec<&Exclusion> = exclusions
        .iter()
        .filter(|e| {
            let bounds = if e.top_bottom { (lo, hi) } else { (span_lo, span_hi) };
            e.intersects_row(top, h, table_h, bounds.0, bounds.1)
        })
        .collect();
    if let Some(below) = here.iter().filter(|e| e.top_bottom).map(|e| e.bottom).reduce(f32::max) {
        return Err(below);
    }
    // What each object takes of the row: its whole area, or (Tight, Through) the stretches its
    // outline takes, as (left, right, bottom of the object's area, the narrowest span beside it).
    let mut taken: Vec<(f32, f32, f32, f32)> = Vec::new();
    for e in &here {
        let first = taken.len();
        let min = layout_2013.map_or(0.0, |current| min_span(e, current));
        match &e.contour {
            None => taken.push((e.left, e.right, e.bottom, min)),
            Some(c) => taken.extend(c.occupied(top - e.top, top + h - e.top).into_iter().map(|(a, b)| (a + e.left, b + e.left, e.bottom, min))),
        }
        // Text on one side only: the object's other side of the row is taken too.
        let Some(mine) = taken.get(first..).filter(|t| !t.is_empty() && !e.side.is_both() && e.intersects_row(top, h, table_h, lo, hi)) else {
            continue;
        };
        let left = mine.iter().map(|t| t.0).fold(f32::INFINITY, f32::min);
        let right = mine.iter().map(|t| t.1).fold(f32::NEG_INFINITY, f32::max);
        let text_left = match e.side {
            WrapText::Left => true,
            WrapText::Right => false,
            // The side with more room on this line (left on a tie).
            _ => left - lo >= hi - right,
        };
        taken.truncate(first);
        taken.push(if text_left { (left, span_hi.max(right), e.bottom, min) } else { (span_lo.min(left), right, e.bottom, min) });
    }
    taken.retain(|(l, r, _, _)| *r > span_lo && *l < span_hi);
    if taken.is_empty() {
        return Ok(VecDeque::from([(lo, hi)]));
    }
    // Each span with the minimum of what borders it on the left and on the right (nothing at the
    // row's ends): an object cutting a span becomes the new edge of both pieces, and an object
    // ending right at a span's edge borders it too, the larger minimum winning (a picture and a
    // table both ending at 70: the span after them needs the table's).
    let mut spans = vec![(span_lo, span_hi, 0.0_f32, 0.0_f32)];
    for &(left, right, _, min) in &taken {
        spans = spans
            .into_iter()
            .flat_map(|(a, b, ml, mr)| {
                if right <= a || left >= b {
                    let ml = if (right - a).abs() < 0.01 { ml.max(min) } else { ml };
                    let mr = if (left - b).abs() < 0.01 { mr.max(min) } else { mr };
                    vec![(a, b, ml, mr)]
                } else {
                    vec![(a, left.min(b), ml, min), (right.max(a), b, min, mr)]
                }
            })
            .collect();
    }
    let spans: VecDeque<(f32, f32)> = spans
        .into_iter()
        .filter_map(|(a, b, ml, mr)| {
            // A span that reaches a column edge measures from that edge. An intervening object
            // remains the edge of an interior gap, even if it is entirely under an indent.
            let measure_left = if ml == 0.0 && a == span_lo { column_left } else { a };
            let measure_right = if mr == 0.0 && b == span_hi { column_right } else { b };
            let (left, right) = (a.max(lo), b.min(hi));
            let fits = right > left || (layout_2013.is_none() && right == left);
            (fits && measure_right - measure_left >= ml.max(mr)).then_some((left, right))
        })
        .collect();
    if spans.is_empty() {
        // Nothing wide enough: the line goes below the first object that ends.
        return Err(taken.iter().map(|t| t.2).reduce(f32::min).unwrap_or(top));
    }
    Ok(spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An exclusion from the row's left edge to `right`, 100pt tall.
    fn area(right: f32, table: bool, tight: bool) -> Exclusion {
        Exclusion {
            top: 0.0,
            bottom: 100.0,
            left: 0.0,
            right,
            top_bottom: false,
            contour: None,
            side: WrapText::BothSides,
            table,
            tight,
            joint: false,
        }
    }

    /// Whether a line at the top of a 100pt row finds a span `gap` points wide beside `e`.
    fn fits(e: Exclusion, gap: f32, current: bool) -> bool {
        let hi = e.right + gap;
        row_spans(&[e], (0.0, 12.0, 12.0), (0.0, hi), (0.0, hi), false, current).is_ok()
    }

    /// #6316: 18pt beside pictures and shapes; Tight and Through 9pt before Word 2013 layout;
    /// floating tables keep 20.
    #[test]
    fn the_narrowest_span_depends_on_the_object() {
        for current in [true, false] {
            assert!(fits(area(50.0, false, false), 18.0, current) && !fits(area(50.0, false, false), 17.9, current));
            assert!(fits(area(50.0, true, false), 20.0, current) && !fits(area(50.0, true, false), 19.9, current));
        }
        assert!(fits(area(50.0, false, true), 18.0, true) && !fits(area(50.0, false, true), 17.9, true));
        assert!(fits(Exclusion { joint: true, ..area(50.0, false, false) }, 20.0, true));
        assert!(!fits(Exclusion { joint: true, ..area(50.0, false, false) }, 19.9, true));
        assert!(fits(area(50.0, false, true), 9.0, false) && !fits(area(50.0, false, true), 8.9, false));
        // A span between a picture and a table needs the table's 20.
        let both = |gap: f32| {
            let table = Exclusion { left: 50.0 + gap, right: 300.0, ..area(0.0, true, false) };
            row_spans(&[area(50.0, false, false), table], (0.0, 12.0, 12.0), (0.0, 300.0), (0.0, 300.0), false, true).is_ok()
        };
        assert!(both(20.0) && !both(19.9));
        // A span bordered only by a picture needs 18, whichever order the objects come in, also
        // when a table cut the span first (a table at 0..70, a picture at 80..100, a 19pt span
        // right of the picture).
        let table = area(70.0, true, false);
        let picture = Exclusion { left: 80.0, right: 100.0, ..area(0.0, false, false) };
        for order in [[table.clone(), picture.clone()], [picture.clone(), table.clone()]] {
            let spans = row_spans(&order, (0.0, 12.0, 12.0), (0.0, 119.0), (0.0, 119.0), false, true);
            assert_eq!(spans, Ok(VecDeque::from([(100.0, 119.0)])), "{order:?}");
        }
    }

    #[test]
    fn an_indent_does_not_hide_the_object_bordering_a_gap() {
        let row = (0.0, 12.0, 12.0);
        let left = area(20.0, false, false);
        let right = Exclusion { left: 38.1, right: 100.0, ..area(0.0, false, false) };
        let column = (0.0, 100.0);
        let text = (21.0, 100.0);
        assert_eq!(row_spans(&[left.clone(), right.clone()], row, text, column, false, true), Ok(VecDeque::from([(21.0, 38.1)])));
        let too_close = Exclusion { left: 37.9, ..right };
        assert!(row_spans(&[left, too_close], row, text, column, false, true).is_err());
    }

    /// A picture and a table ending at the same edge: the span after them needs the table's 20,
    /// whichever comes first, and on the other side too.
    #[test]
    fn objects_sharing_an_edge_need_the_larger_minimum() {
        let row = (0.0, 12.0, 12.0);
        let (picture, table) = (area(70.0, false, false), area(70.0, true, false));
        for order in [[picture.clone(), table.clone()], [table.clone(), picture.clone()]] {
            assert!(row_spans(&order, row, (0.0, 89.0), (0.0, 89.0), false, true).is_err(), "19pt: {order:?}");
            assert_eq!(row_spans(&order, row, (0.0, 90.0), (0.0, 90.0), false, true), Ok(VecDeque::from([(70.0, 90.0)])), "20pt: {order:?}");
        }
        let picture = Exclusion { left: 30.0, right: 100.0, ..picture };
        let table = Exclusion { left: 30.0, right: 100.0, ..table };
        for order in [[picture.clone(), table.clone()], [table.clone(), picture.clone()]] {
            assert!(row_spans(&order, row, (11.0, 100.0), (11.0, 100.0), false, true).is_err(), "19pt: {order:?}");
            assert_eq!(row_spans(&order, row, (10.0, 100.0), (10.0, 100.0), false, true), Ok(VecDeque::from([(10.0, 30.0)])), "20pt: {order:?}");
        }
    }
}

#[cfg(test)]
mod thai_group_tests {
    use super::line_thai_groups;

    #[test]
    fn capped_spacing_leaves_unused_slack() {
        let caps = [4.8, 2.4];
        let added = super::capped_equal_spacing(100.0, &caps);
        assert_eq!(added, caps);
        assert!(added.iter().sum::<f32>() < 100.0);
    }

    #[test]
    fn sorted_gaps_are_restricted_to_the_current_line_and_after_tabs() {
        let gaps: Vec<usize> = (0..100_000).step_by(2).collect();
        let mut total = 0;
        let comparisons = crate::work::count(|| {
            for start in (0..100_000).step_by(100) {
                let end = start + 100;
                let selected = line_thai_groups(&gaps, start, end, start + 10);
                let expected: Vec<usize> = (start + 10..end - 1).step_by(2).collect();
                assert_eq!(selected, expected);
                total += selected.len();
            }
        });
        assert_eq!(total, 45_000);
        assert!(comparisons < 40_000, "line lookup took {comparisons} comparisons");
        assert!(line_thai_groups(&gaps, 100, 100, 100).is_empty());
        assert!(line_thai_groups(&gaps, 100, 120, 120).is_empty());
        assert!(line_thai_groups(&[], 0, 20, 0).is_empty());
    }
}
