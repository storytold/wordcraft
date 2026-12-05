use super::bidi::{Dir, bidi_levels, strong_rtl, visual_order};
use super::chars::{
    SegKey, caps_expands, context_digit_dirs, draws_something, is_khmer, is_mark, is_numeral_digit, ligature_features, lookup_family,
    lookup_script_family, remap_range, reported_font_name, thai_run_face, upper_char,
};
use super::grid::{Exclusion, east_asian};
use super::lines::{MIN_LINE_WIDTH, MIN_SPAN, label_placement, mirrored_exclusions, row_spans};
use super::model::{ClKind, Cluster, Enclosed, Glyph, Label, ParaEnv, RubyLayout, StyleRun, SymbolRun};
use super::paragraph::break_positions;
use super::{Arc, Document, FaceRef, NumeralMode, OBJ, ResolvedChar, ResolvedPara, RubyAlign, SOFT_HYPHEN};
use wordcraft_doc::props::LineSpacing;
use wordcraft_fonts::ShapeContext;

/// Maximum exclusion-slice work in [`conservative_span_bound`] before falling back to smaller
/// per-grapheme field clusters (`None`).
const MAX_SPAN_BOUND_WORK: usize = 512;

pub(super) struct Builder<'a> {
    pub(super) env: &'a ParaEnv<'a>,
    pub(super) styles: Vec<StyleRun>,
    /// Hash of a style's format → (index in `styles`, small caps), see `style`.
    pub(super) style_index: std::collections::HashMap<u64, Vec<(u32, bool)>>,
    pub(super) glyphs: Vec<Glyph>,
    pub(super) clusters: Vec<Cluster>,
    /// Bidi level per byte of the paragraph text (empty: all left to right).
    pub(super) levels: Vec<u8>,
    /// Text drawn by clusters that stand for an object, by cluster index (see `ParaLayout::shown`).
    pub(super) shown: Vec<(usize, String, Vec<std::ops::Range<usize>>)>,
    /// Fonts asked for that aren't installed, and the faces drawn instead (see
    /// `ParaLayout::substituted`).
    pub(super) substituted: Vec<(String, FaceRef)>,
    /// Memoized conservative upper bound for line widths beside float exclusions, drop caps, and
    /// list labels (`Some(None)` when the exclusion prepass reaches [`MAX_SPAN_BOUND_WORK`]).
    pub(super) span_bound: Option<Option<f32>>,
    /// Extra start-edge indent on drop-cap lines (`Some(0.0)` when hung in the margin).
    pub(super) drop_cap_indent: Option<f32>,
    /// Pre-shaped list label when a field word needs the first-line text span after label placement.
    pub(super) label: Option<Label>,
}

/// The fonts a run asks for that aren't installed (see [`Builder::note_missing_fonts`]).
struct MissingFonts<'a> {
    /// The Latin font.
    latin: Option<&'a str>,
    /// The complex-script font.
    complex: Option<&'a str>,
    /// The East Asian font the run names for its CJK text.
    east_asian: Option<&'a str>,
    /// The run names an East Asian font for its CJK text, installed or not.
    names_east_asian: bool,
}

struct SegmentInput<'a> {
    text: &'a str,
    rc: &'a ResolvedChar,
    rc_cs: Option<&'a Arc<ResolvedChar>>,
    primary: FaceRef,
    primary_cs: Option<FaceRef>,
    primary_ea: Option<FaceRef>,
    run_face: Option<FaceRef>,
    ea_face: Option<FaceRef>,
    sym: Option<SymbolRun<'a>>,
    levels: &'a [u8],
    lbase: usize,
    use_levels: bool,
    context: &'a [bool],
}

/// Resolve the base embedding level for an isolate embedded at `surrounding`.
fn isolate_base_level(surrounding: u8, rtl_base: bool) -> u8 {
    if rtl_base {
        if surrounding % 2 == 1 { surrounding } else { surrounding + 1 }
    } else if surrounding.is_multiple_of(2) {
        surrounding
    } else {
        surrounding + 1
    }
}

/// Compute a conservative upper bound for line widths exposed to text beside floating exclusions,
/// drop caps, and first-line list labels.
///
/// If floating objects intersect the paragraph, text may flow into multiple narrower spans on a
/// single line (such as on either side of a centered float, or beside side-restricted or overlapping
/// exclusions). To prevent field words from remaining an indivisible cluster that overflows into an
/// exclusion or past a list label's first-line span, this derives the narrowest valid span width
/// across all vertical exclusion slices and after first-line label placement.
///
/// Active exclusions are reused across adjacent vertical slices and bounded by
/// [`MAX_SPAN_BOUND_WORK`]; if the cap is reached, returns `None` so callers keep smaller wrapping
/// clusters instead of relying on a partially sampled width.
///
/// Narrow lines are still lines: the bound keeps the line breaker's [`MIN_LINE_WIDTH`] floor, not
/// the wider `MIN_SPAN` below which text avoids a floating object, so a field word narrower than
/// 20pt in a narrower cell still breaks like plain text.
fn conservative_span_bound(
    env: &ParaEnv,
    styles: &[StyleRun],
    rp: &ResolvedPara,
    drop_cap_indent: Option<f32>,
    label: Option<&Label>,
) -> Option<f32> {
    let width = env.width.max(MIN_LINE_WIDTH);
    let lo1 = rp.indent_left + rp.indent_first;
    let lo2 = rp.indent_left;
    let hi = (width - rp.indent_right).max(MIN_LINE_WIDTH);
    let drop_lo = drop_cap_indent.filter(|&dw| dw > 0.0).map(|dw| lo1.max(lo2) + dw);
    let indents = rp.indent_left + rp.indent_right + rp.indent_first.abs();
    let mut bound = (width - indents).max(MIN_LINE_WIDTH);
    if let Some(dlo) = drop_lo {
        bound = bound.min((hi - dlo).max(MIN_LINE_WIDTH));
    }
    let settings = &env.doc.settings;
    let level = env.label.as_ref().map(|(_, l)| l);
    let default_tab = settings.default_tab;
    let hanging_at = if rp.indent_first < 0.0 { Some(rp.indent_left) } else { None };
    let tab_origin = if settings.odf.is_some_and(|o| o.tabs_from_indent) { rp.indent_left } else { 0.0 };
    let first_lo = drop_lo.unwrap_or(lo1);
    let label_text_x = |left: f32| match label {
        Some(lab) => label_placement(rp, (default_tab, hanging_at, tab_origin), level, lab, styles, left).1.max(left),
        None => left,
    };
    if label.is_some() {
        bound = bound.min((hi - label_text_x(first_lo)).max(MIN_LINE_WIDTH));
    }
    if env.exclusions.is_empty() {
        return Some(bound);
    }
    if env.exclusions.len() > MAX_SPAN_BOUND_WORK || env.exclusions.iter().any(|ex| !ex.top_bottom && ex.contour.is_some()) {
        return None;
    }

    let mirrored = rp.bidi.then(|| mirrored_exclusions(env.exclusions, width));
    let exclusions = mirrored.as_deref().unwrap_or(env.exclusions);

    let font_h = styles.first().map(|st| st.ascent + st.descent).unwrap_or(14.0).max(1.0);
    let est_h = (font_h * if let LineSpacing::Multiple(m) = rp.line_spacing { m } else { 1.0 }).max(1.0);
    let table_h = if let LineSpacing::Exactly(h) = rp.line_spacing { h } else { est_h };
    let reach = est_h.max(table_h);

    let mut y_points: Vec<f32> = Vec::new();
    for ex in exclusions {
        let contact_h = if ex.table { table_h } else { est_h };
        y_points.push((ex.top - contact_h).max(0.0));
        if !ex.top_bottom {
            y_points.push(ex.top);
        }
        y_points.push(ex.bottom);
    }

    if y_points.is_empty() {
        return Some(bound);
    }

    y_points.sort_by(|a, b| a.total_cmp(b));
    y_points.dedup();

    let may_tight = settings.do_not_suppress_indentation
        && settings.compat_mode < wordcraft_doc::COMPAT_MODE_CURRENT
        && env.label.is_none()
        && drop_cap_indent.is_none();

    let mut sorted_exclusions: Vec<Exclusion> = exclusions.to_vec();
    sorted_exclusions.sort_by(|a, b| a.top.total_cmp(&b.top));
    let mut active: Vec<Exclusion> = Vec::new();
    let mut next_ex = 0usize;
    let mut work = sorted_exclusions.len();

    for w in y_points.windows(2) {
        let &[y0, y1] = w else { continue };
        if y1 <= y0 {
            continue;
        }
        active.retain(|e| e.bottom > y0);
        while let Some(ex) = sorted_exclusions.get(next_ex) {
            if ex.top <= y1 + reach {
                active.push(ex.clone());
                next_ex += 1;
            } else {
                break;
            }
        }
        if active.is_empty() {
            continue;
        }
        let sample_y = [y0, (y0 + y1) * 0.5, (y1 - est_h * 0.5).max(y0), (y1 - 1.0).max(y0)];
        for top in sample_y {
            for lo in [Some(lo1), Some(lo2), drop_lo].into_iter().flatten() {
                for &tight in if may_tight { &[false, true][..] } else { &[false][..] } {
                    // Below MIN_SPAN the breaker goes under the object instead of beside it.
                    if !tight && hi <= lo + MIN_SPAN {
                        continue;
                    }
                    work = work.saturating_add(active.len());
                    if work > MAX_SPAN_BOUND_WORK {
                        return None;
                    }
                    if let Ok(spans) = row_spans(&active, (top, est_h, table_h), (lo, hi), tight, false) {
                        for (idx, (a, b)) in spans.into_iter().enumerate() {
                            bound = bound.min(b - a);
                            if idx == 0 && label.is_some() && (lo - first_lo).abs() <= 0.01 {
                                bound = bound.min((b - label_text_x(a)).max(MIN_LINE_WIDTH));
                            }
                        }
                    }
                }
            }
        }
    }

    Some(bound.max(MIN_LINE_WIDTH))
}

/// Whether `face` draws `cluster`, a character and its combining marks, with no missing glyph.
/// The shaper composes a pair the face has a precomposed glyph for (`=` and U+0338 as `≠`), so a
/// face without the mark itself can still draw the pair.
fn draws_all(face: FaceRef, cluster: &str) -> bool {
    let glyphs = wordcraft_fonts::shape_in(&face, cluster, &[], |c| c, ShapeContext::default());
    !glyphs.is_empty() && glyphs.iter().all(|g| g.gid != 0)
}

/// A face other than `current` that draws all of `cluster` (CSS Fonts 4 §5.3, cluster matching):
/// the run's Thai face or its own font when one does, else the first face in fallback order with
/// every character of it that draws something.
fn cluster_face(cluster: &str, current: FaceRef, run_face: Option<FaceRef>, primary: FaceRef, bold: bool, italic: bool) -> Option<FaceRef> {
    if let Some(f) = run_face.into_iter().chain([primary]).filter(|f| f.id() != current.id()).find(|f| draws_all(*f, cluster)) {
        return Some(f);
    }
    let chars: Vec<char> = cluster.chars().filter(|c| draws_something(*c)).collect();
    wordcraft_fonts::FontDb::global().fallback_for_run(&chars, primary.id(), bold, italic).map(|f| FaceRef::of(&f))
}

impl<'a> Builder<'a> {
    /// Displayed form of `c` at run-relative byte `at` (Word › Numeral): one char in, one
    /// char out. `rtl` is the shaping direction; in Context mode `context` (from
    /// [`context_digit_dirs`], empty otherwise) gives each digit's surroundings, since European
    /// numbers take an even bidi level.
    fn numeral_char(&self, context: &[bool], at: usize, c: char, rtl: bool) -> char {
        let dir = if !context.is_empty() && is_numeral_digit(c) { context.get(at).copied().unwrap_or(false) } else { rtl };
        self.env.numeral.map(c, dir)
    }

    fn segment_keys(&self, input: SegmentInput<'_>) -> Vec<(usize, usize, SegKey)> {
        let SegmentInput { text, rc, rc_cs, primary, primary_cs, primary_ea, run_face, ea_face, sym, levels, lbase, use_levels, context } = input;
        let show = |c: char| sym.map_or(c, |m| m.show(c));
        let mut seg_start = 0;
        let mut cur: Option<SegKey> = None;
        let mut segs = Vec::new();
        // The character the marks after it belong to: where it starts, and as drawn.
        let mut base: Option<(usize, char)> = None;
        // The character whose cluster was matched, and whether its marks stay with it.
        let mut matched: Option<(usize, bool)> = None;
        for (i, c) in text.char_indices() {
            let rtl = use_levels && levels.get(lbase + i).is_some_and(|l| l % 2 == 1);
            let c = show(c);
            let dc = self.numeral_char(context, i, c, rtl);
            let mark = is_mark(c);
            let complex = match cur {
                Some(k) if mark => k.complex,
                _ => rc_cs.is_some() && rc.uses_complex(dc),
            };
            let primary = if complex { primary_cs.unwrap_or(primary) } else { primary };
            let (bold, italic) = if complex { (rc.bold_cs, rc.italic_cs) } else { (rc.bold, rc.italic) };
            // A mark stays in the face of the character it belongs to (Arabic harakat with their
            // letter, so the letters join) while that face draws it. When it doesn't, the
            // character and its marks go together to a face that draws them all (CSS Fonts 4
            // §5.3, cluster matching). With no such face, a mark in left-to-right text that isn't
            // complex script is matched on its own like any other character; in right-to-left or
            // complex-script text it stays with its letter (#7865). A cluster is matched once, at
            // its first mark the face lacks: matching it again at every later mark would make a
            // long run of marks quadratic.
            let mut with_base = false;
            let mut moved = None;
            if let Some(k) = cur.filter(|_| mark) {
                let current = k.face.unwrap_or(primary);
                with_base = !draws_something(c) || current.covers(dc);
                if !with_base {
                    match (base.filter(|(at, _)| *at >= seg_start), matched) {
                        (Some((at, _)), Some((done, stays))) if done == at => with_base = stays,
                        (Some((at, b)), _) => {
                            let marks = text.get(at..).unwrap_or("").chars().skip(1).map(show).take_while(|m| is_mark(*m));
                            let all: String = std::iter::once(b).chain(marks).inspect(|_| crate::work::steps(1)).collect();
                            if draws_all(current, &all) {
                                with_base = true;
                            } else if let Some(f) = cluster_face(&all, current, run_face, primary, bold, italic) {
                                // The character goes to that face with its marks.
                                if at > seg_start {
                                    segs.push((seg_start, at, k));
                                    seg_start = at;
                                }
                                let face = (f.id() != primary.id()).then_some(f);
                                cur = Some(SegKey { face, ..k });
                                moved = Some(face);
                            } else {
                                with_base = k.complex || k.rtl;
                            }
                            matched = Some((at, with_base || moved.is_some()));
                        }
                        (None, _) => with_base = k.complex || k.rtl,
                    }
                }
            }
            if !mark {
                base = (!c.is_control() && c != OBJ).then_some((i, dc));
            }
            let face = match (moved, cur) {
                (Some(face), _) => face,
                (None, Some(k)) if with_base => k.face,
                _ if !complex && east_asian(c) && primary_ea.is_some_and(|f| f.covers(c)) => primary_ea,
                _ if !c.is_control() && c != SOFT_HYPHEN && run_face.is_some_and(|f| f.covers(dc)) => run_face,
                _ if primary.covers(dc) || c.is_whitespace() || c.is_control() || c == SOFT_HYPHEN => None,
                (None, Some(SegKey { face: Some(face), .. })) if face.covers(dc) => Some(face),
                _ if !complex && ea_face.is_some() && crate::kinsoku::is_east_asian(c) => ea_face,
                _ => wordcraft_fonts::FontDb::global().fallback_styled(dc, primary.id(), bold, italic).map(|f| FaceRef::of(&f)),
            };
            // A mark is set like the character it belongs to, as for `complex`: in small capitals at
            // that character's size, even when the run's font already draws the mark, so the two
            // stay in one shaping run, can compose or position together, and match their cluster
            // whole (#7865, #8571). Any other character: Small Caps draws lowercase letters, and
            // the space and ideographic space, at the small-caps size, as Word does; a no-break
            // space, digits and punctuation keep the full size (#7062).
            let small = match cur {
                Some(k) if mark => k.small,
                _ => rc.small_caps && !rc.caps && (c.is_lowercase() || c == ' ' || c == '\u{3000}'),
            };
            let key = SegKey { face, small, complex, rtl };
            match cur {
                Some(previous) if previous.same(&key) => {}
                Some(previous) => {
                    segs.push((seg_start, i, previous));
                    seg_start = i;
                    cur = Some(key);
                }
                None => cur = Some(key),
            }
        }
        if let Some(previous) = cur {
            segs.push((seg_start, text.len(), previous));
        }
        segs
    }

    /// Style index for a resolved char in `face` (caps-scaled `size` override for small caps).
    pub(super) fn style(&mut self, rc: &Arc<ResolvedChar>, face_override: Option<FaceRef>, small: bool) -> u32 {
        let r = wordcraft_fonts::word::resolve(lookup_family(self.env.doc, &rc.font), rc.bold, rc.italic);
        let face = face_override.unwrap_or(r.face);
        // The display list reads every run's format (link target, strike kind, underline colour,
        // baseline shift…) from its StyleRun, so runs share one only when their formats are equal.
        // Keyed by a hash of the commonly varying fields (no allocation: this runs for every shaped
        // piece), then confirmed by comparing whole formats within the bucket.
        let key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (face.id(), small, &rc.font, rc.size.to_bits(), rc.bold, rc.italic, rc.color, rc.highlight, rc.shading).hash(&mut h);
            (rc.underline_color, rc.strike, rc.double_strike, &rc.link, rc.ins, rc.del, rc.hidden).hash(&mut h);
            h.finish()
        };
        let bucket = self.style_index.entry(key).or_default();
        // Formats that never compare equal (a NaN from a hostile file) get their own styles; a capped
        // scan keeps such a bucket from turning quadratic.
        for &(i, s) in bucket.iter().rev().take(64) {
            if s == small
                && let Some(st) = self.styles.get(i as usize)
                && st.face.id() == face.id()
                && (Arc::ptr_eq(&st.rc, rc) || *st.rc == **rc)
            {
                return i;
            }
        }
        // Small capitals are set at 80% of the size rounded to the half point, as Word does
        // (16 pt → 13, 14 → 11, 12 → 9.5, #7062).
        let size = if small { (rc.draw_size() * 0.8 * 2.0).round() / 2.0 } else { rc.draw_size() };
        // A symbol font that isn't installed, or is installed one em tall (Apple's Symbol), takes
        // the height Word gives it.
        let (a, d) = match wordcraft_fonts::word::symbol_line(&rc.font, &r) {
            Some((a, d)) => (a * face.upem, d * face.upem),
            // A character Times New Roman or its metric twin lacks: the twin lacks more than
            // Times New Roman ("‒", "₽" in Liberation Serif), so the line is as tall as the run's
            // font, as with Times New Roman in Word, not as the taller fallback. East Asian text
            // keeps its face's height.
            None if face_override.is_some() && is_times_twin(&r.face.family) && !face.is_east_asian() => {
                let (a, d) = wordcraft_fonts::word::line_metrics(&r.face);
                let k = face.upem / r.face.upem.max(1.0);
                (a * k, d * k)
            }
            None => wordcraft_fonts::word::line_metrics(&face),
        };
        // A small-caps piece is drawn at 80% but measured for the line at the full size: a Small
        // Caps line is as tall as without Small Caps, as in Word (#7063).
        let k = rc.draw_size() as f64 / face.upem.max(1.0);
        // A fallback face (letters the requested font lacks) is emboldened or slanted when it has
        // no bold or italic of its own.
        let (synth_bold, synth_italic) = match face_override {
            None => (r.synth_bold, r.synth_italic),
            Some(f) => (rc.bold && f.get().weight < 600.0, rc.italic && !f.get().italic),
        };
        let st = StyleRun {
            face,
            requested_face: r.face,
            size,
            synth_bold,
            synth_italic,
            rc: rc.clone(),
            ascent: (a * k) as f32,
            descent: (d * k) as f32,
            shift: rc.baseline_shift(),
        };
        // A `u32` index (like the glyph ranges) counts more distinct formats than a paragraph can
        // hold in memory, so every format keeps its own style.
        let i = u32::try_from(self.styles.len()).unwrap_or(u32::MAX);
        self.styles.push(st);
        self.style_index.entry(key).or_default().push((i, small));
        i
    }

    /// Record that text asking for `font` (not installed) was drawn in `drawn`, once per pair;
    /// at most 64 pairs a paragraph, so a hostile file can't grow the list without bound. Symbol
    /// fonts (Symbol, Wingdings…) are drawn as their Unicode equivalents on purpose: not worth
    /// reporting (most Word bullets would be). A blank name (a file's `w:ascii=" "`) names no font
    /// to report.
    fn note_substituted(&mut self, font: &str, drawn: FaceRef) {
        if font.trim().is_empty() || wordcraft_doc::symbol_fonts::is_symbol_font(font) {
            return;
        }
        let font = reported_font_name(font);
        if !self.substituted.iter().any(|(f, d)| d.id() == drawn.id() && f == font) && self.substituted.len() < 64 {
            self.substituted.push((font.to_string(), drawn));
        }
    }

    /// Record the `missing` fonts the segments of `text` ask for, with the faces they are drawn
    /// in (`primary`, the complex-script and the East Asian font's faces, or a segment's own).
    /// Segments that draw nothing ([`draws_something`]) ask for no font.
    fn note_missing_fonts(
        &mut self,
        text: &str,
        segs: &[(usize, usize, SegKey)],
        (primary, primary_cs, primary_ea): (FaceRef, Option<FaceRef>, Option<FaceRef>),
        missing: &MissingFonts,
    ) {
        if missing.latin.is_none() && missing.complex.is_none() && missing.east_asian.is_none() {
            return;
        }
        for &(a, b, key) in segs {
            let Some(sub) = text.get(a..b).filter(|t| t.chars().any(draws_something)) else { continue };
            let drawn = key.face.unwrap_or(if key.complex { primary_cs.unwrap_or(primary) } else { primary });
            if key.complex {
                if let Some(cs) = missing.complex {
                    self.note_substituted(cs, drawn);
                }
                continue;
            }
            // The segment's CJK characters drawn in the installed East Asian font ask for nothing
            // missing; other characters a fallback put in that same face still ask for the Latin
            // font.
            let in_ea_font = key.face.zip(primary_ea).is_some_and(|(f, ea)| f.id() == ea.id());
            let latin_chars = sub.chars().any(|c| draws_something(c) && !east_asian(c));
            // CJK text asks for the East Asian font when the run names one; the Latin font only
            // for the other characters, or for CJK text when no East Asian font is named.
            let asks_latin = latin_chars || (!missing.names_east_asian && !in_ea_font);
            if let Some(f) = missing.latin.filter(|_| asks_latin) {
                self.note_substituted(f, drawn);
            }
            // A missing East Asian font has no face of its own: CJK text drawn in the East Asian
            // face is in its font table alternate (#2702) and still asks for it.
            if let Some(f) = missing.east_asian.filter(|_| sub.chars().any(east_asian)) {
                self.note_substituted(f, drawn);
            }
        }
    }

    /// Shape `text` (a piece of the paragraph starting at byte `base`) in one style and append clusters.
    pub(super) fn shape(&mut self, text: &str, base: usize, rc: &Arc<ResolvedChar>, kind_override: Option<ClKind>) {
        self.shape_with(text, base, rc, kind_override, Dir::Para);
    }

    /// `dir`: the bidi levels `text` is shaped by (see [`Dir`]).
    pub(super) fn shape_with(&mut self, text: &str, base: usize, rc: &Arc<ResolvedChar>, kind_override: Option<ClKind>, dir: Dir<'_>) {
        self.shape_around(text, base, rc, kind_override, dir, ShapeContext::default());
    }

    /// `around`: the text shown beside `text`, which its first and last letters may join.
    pub(super) fn shape_around(
        &mut self,
        text: &str,
        base: usize,
        rc: &Arc<ResolvedChar>,
        kind_override: Option<ClKind>,
        dir: Dir<'_>,
        around: ShapeContext<'_>,
    ) {
        if text.is_empty() {
            return;
        }
        // Complex-script characters (Persian, Arabic…) use the run's complex-script font, size,
        // bold and italic.
        let rc_cs: Option<Arc<ResolvedChar>> = text.chars().any(|c| rc.uses_complex(c)).then(|| Arc::new(rc.complex()));
        let family = lookup_family(self.env.doc, &rc.font);
        let resolved = wordcraft_fonts::word::resolve(family, rc.bold, rc.italic);
        // The requested font is missing when it was substituted, or when another family stands in
        // for it: its font table alternate (#2702), which may itself be installed.
        let requested_missing = resolved.substituted || !family.eq_ignore_ascii_case(&rc.font);
        let primary = resolved.face;
        // Symbol-font characters are laid out as their Unicode equivalents.
        let sym = SymbolRun::of(&rc.font, &resolved);
        let show = |c: char| sym.map_or(c, |m| m.show(c));
        // A font isn't installed when it was substituted, or looked up as a missing roman font or
        // its font table alternate (#2702).
        let resolved_cs = rc_cs.as_ref().map(|r| {
            let family = lookup_script_family(self.env.doc, &r.font);
            let resolved = wordcraft_fonts::word::resolve(family, r.bold, r.italic);
            (resolved.face, resolved.substituted || !family.eq_ignore_ascii_case(&r.font))
        });
        let primary_cs = resolved_cs.map(|(face, _)| face);
        // Chinese, Japanese and Korean characters use the run's East Asian font (`w:eastAsiaTheme`
        // over `w:eastAsia`) when it, or the font table alternate it is drawn in (#2702), is
        // installed and has them.
        let wanted_ea =
            super::chars::east_asian_font(self.env.doc, rc).filter(|f| !f.eq_ignore_ascii_case(&rc.font) && text.chars().any(east_asian)).map(|f| {
                let family = lookup_script_family(self.env.doc, f);
                let resolved = wordcraft_fonts::word::resolve(family, rc.bold, rc.italic);
                (f, resolved, resolved.substituted || !family.eq_ignore_ascii_case(f))
            });
        let primary_ea = wanted_ea.filter(|(_, r, _)| !r.substituted).map(|(_, r, _)| r.face);
        // The levels by byte of `text`, from `lbase` on.
        let (levels, lbase): (&[u8], usize) = match dir {
            Dir::Para => (&self.levels, base),
            Dir::Own(l) => (l, 0),
            Dir::Guess => (&[], 0),
        };
        let use_levels = !levels.is_empty();
        let context = if self.env.numeral == NumeralMode::Context && use_levels { context_digit_dirs(text, levels, lbase) } else { Vec::new() };
        // A missing Thai font: one face for the run's Thai and Latin text (#1549). A run with its
        // own complex-script font keeps that font for the Thai letters.
        let run_face: Option<FaceRef> = if primary_cs.is_none_or(|f| f.id() == primary.id()) {
            thai_run_face(&rc.font, requested_missing, primary, text, rc.bold, rc.italic)
        } else {
            None
        };
        // One fallback face for the run's East Asian characters: the first face in fallback order
        // covering every character the primary font lacks, so the run draws in a single CJK face
        // instead of mixing faces per character (e.g. a bundled Japanese Mincho for JIS-covered
        // ideographs beside a Simplified-Chinese sans for the rest). Whitespace and characters the
        // primary covers don't constrain the choice. `None` keeps the per-character fallback.
        let ea_face: Option<FaceRef> = {
            let ea: Vec<char> = text
                .chars()
                .filter(|c| crate::kinsoku::is_east_asian(*c) && !primary.covers(*c) && !c.is_whitespace() && !c.is_control() && *c != SOFT_HYPHEN)
                .collect();
            if ea.is_empty() {
                None
            } else {
                wordcraft_fonts::FontDb::global().fallback_for_run(&ea, primary.id(), rc.bold, rc.italic).map(|f| FaceRef::of(&f))
            }
        };
        let segs = self.segment_keys(SegmentInput {
            text,
            rc,
            rc_cs: rc_cs.as_ref(),
            primary,
            primary_cs,
            primary_ea,
            run_face,
            ea_face,
            sym,
            levels,
            lbase,
            use_levels,
            context: &context,
        });
        let missing = MissingFonts {
            latin: requested_missing.then_some(rc.font.as_str()),
            complex: rc_cs.as_ref().filter(|_| resolved_cs.is_some_and(|(_, missing)| missing)).map(|r| r.font.as_str()),
            east_asian: wanted_ea.filter(|(_, _, missing)| *missing).map(|(f, _, _)| f),
            names_east_asian: wanted_ea.is_some(),
        };
        self.note_missing_fonts(text, &segs, (primary, primary_cs, primary_ea), &missing);
        let no_kern = [wordcraft_fonts::feature_value(b"kern", 0)];
        for (a, b, key) in segs {
            let Some(sub) = text.get(a..b) else { continue };
            let rc = match (&rc_cs, key.complex) {
                (Some(cs), true) => cs.clone(),
                _ => rc.clone(),
            };
            let rc = &rc;
            let small = key.small;
            // A complex-script segment the run's complex-script face covers is drawn in that face,
            // looked up as a script font ([`lookup_script_family`]): `style` would look its font
            // up as a run font, in Calibri or a core font, which have no Arabic or Hebrew.
            let face = key.face.or(primary_cs.filter(|_| key.complex));
            let si = self.style(rc, face, small);
            let Some(st) = self.styles.get(si as usize).cloned() else { continue };
            let upper = rc.caps || small;
            // All Caps and Small Caps draw a letter's full capital, which can be several
            // characters (ß → SS, ﬀ → FF, ŉ → ʼN), as Word does (#1581). A symbol-font run
            // draws its codes as symbols, never as expanded capitals.
            let expands = sym.is_none() && upper && sub.chars().any(caps_expands);
            // Displayed text: numeral substitution is 1 char → 1 char and a capital may be
            // several; `map_starts` holds where each document char's displayed form starts and
            // `orig_of` maps it back to the char's original byte offset (+ a `sub.len()` sentinel).
            let substituted = expands || sub.char_indices().any(|(i, c)| self.numeral_char(&context, a + i, c, key.rtl) != c);
            let mut mapped = String::new();
            let mut map_starts: Vec<usize> = Vec::new();
            let mut orig_of: Vec<usize> = Vec::new();
            if substituted {
                mapped = String::with_capacity(sub.len().saturating_add(8));
                for (i, c) in sub.char_indices() {
                    map_starts.push(mapped.len());
                    orig_of.push(i);
                    let d = self.numeral_char(&context, a + i, c, key.rtl);
                    if expands {
                        mapped.extend(d.to_uppercase());
                    } else {
                        mapped.push(d);
                    }
                }
                orig_of.push(sub.len());
            }
            let shape_text = if substituted { mapped.as_str() } else { sub };
            let map = |c: char| {
                let d = show(c);
                if d != c {
                    d
                } else if c == '\u{a0}' {
                    // Word sets a no-break space as wide as a space; some fonts draw their own
                    // U+00A0 glyph wider. Only the shaping changes: line breaking reads the text.
                    ' '
                } else if upper {
                    upper_char(c)
                } else {
                    c
                }
            };
            // The shaper kerns by default; Word kerns only when Kerning for fonts covers the size.
            // Without `w14:ligatures` the shaper's default (standard and contextual) stays.
            let [kern_off] = no_kern;
            // Khmer shaping builds its syllables (pre-base vowels, stacked signs) in `liga` and
            // `clig`, so a run's ligature setting never reaches Khmer text: Word ignores it there.
            let ligatures = rc.ligatures.filter(|_| !shape_text.chars().any(is_khmer));
            let all = match ligatures {
                Some(l) => {
                    let [a, b, c, d] = ligature_features(l);
                    [kern_off, a, b, c, d]
                }
                None => [kern_off; 5],
            };
            let from = usize::from(rc.kerned());
            let to = if ligatures.is_some() { all.len() } else { 1 };
            let features: &[wordcraft_fonts::Feature] = all.get(from..to).unwrap_or_default();
            // Letters join across a change of font or direction inside the run too.
            let around = ShapeContext {
                before: if a == 0 { around.before } else { text.get(..a).unwrap_or("") },
                after: if b == text.len() { around.after } else { text.get(b..).unwrap_or("") },
            };
            let shaped = if use_levels {
                wordcraft_fonts::shape_run_in(&st.face, shape_text, features, map, key.rtl, around)
            } else {
                wordcraft_fonts::shape_in(&st.face, shape_text, features, map, around)
            };
            let k = st.size / st.face.upem.max(1.0) as f32;
            let hscale = rc.scale / 100.0;
            // Group glyphs by cluster byte offset; graphemes may span several shaper clusters.
            // Complex-script syllables the graphemes split (Myanmar vowel signs, stacked
            // consonants) stay one cluster: the caret never stops inside them.
            let mut bounds: Vec<usize> = wordcraft_doc::cluster::cluster_starts(shape_text);
            if expands {
                // The capitals drawn for one character (the two S of ß) are one cluster: the
                // caret, selection and line breaking never stop inside the character.
                bounds.retain(|b| map_starts.binary_search(b).is_ok());
            }
            let seg_c0 = self.clusters.len();
            let mut gi = 0usize;
            for (bi, &gs) in bounds.iter().enumerate() {
                let ge = bounds.get(bi + 1).copied().unwrap_or(shape_text.len());
                let g0 = self.glyphs.len() as u32;
                let mut adv = 0.0f32;
                // What kerning added to the last glyph's advance: its pair with the next glyph.
                let mut kern = 0.0f32;
                while let Some(g) = shaped.get(gi) {
                    if g.cluster >= ge {
                        break;
                    }
                    self.glyphs.push(Glyph { gid: g.gid, dx: adv + g.x_offset as f32 * k * hscale, dy: g.y_offset as f32 * k });
                    adv += g.x_advance as f32 * k * hscale;
                    kern = if rc.kerned() && !key.rtl { pair_with_next(g, st.face.advance(g.gid)) * k * hscale } else { 0.0 };
                    gi += 1;
                }
                let g1 = self.glyphs.len() as u32;
                let s = shape_text.get(gs..ge).unwrap_or("");
                let ch = s.chars().next().unwrap_or(' ');
                let kind = kind_override.unwrap_or(if ch == ' ' || ch == '\u{3000}' {
                    ClKind::Space
                } else if ch == SOFT_HYPHEN {
                    ClKind::Marker
                } else {
                    ClKind::Text
                });
                let adv = if kind == ClKind::Marker { 0.0 } else { adv + rc.spacing };
                // Clusters index the document text, never the displayed text.
                let (cs, ce) = if substituted { remap_range(&map_starts, &orig_of, sub.len(), gs, ge) } else { (gs, ge) };
                self.clusters.push(Cluster {
                    start: base + a + cs,
                    end: base + a + ce,
                    adv,
                    kind,
                    style: si,
                    g0,
                    g1: if kind == ClKind::Marker { g0 } else { g1 },
                    break_after: false,
                    obj_h: 0.0,
                    obj_d: 0.0,
                    dot: s == "." || s == ",",
                    level: None,
                    kern: if kind == ClKind::Text && g1 == g0 + 1 { kern } else { 0.0 },
                });
            }
            if matches!(dir, Dir::Para) {
                self.split_ligature_advances(seg_c0, rc.spacing, key.rtl);
            }
        }
    }

    /// A ligature glyph (fi, ffi, lam-alef) sits on the first cluster of the letters it draws and
    /// the clusters after it have no glyph and no width, so the caret, clicks and selection edges
    /// inside it all land after the whole glyph. Give each letter an even share of the glyph's
    /// advance, as Word and browsers do (#1974). The glyph stays on the first cluster; in
    /// right-to-left text that cluster is the rightmost, so the glyph moves back by the other
    /// letters' shares to start at the ligature's left edge. Clusters are grapheme clusters, so a
    /// letter with a combining mark is never split.
    fn split_ligature_advances(&mut self, from: usize, spacing: f32, rtl: bool) {
        let mut i = from;
        while let Some(head) = self.clusters.get(i) {
            if head.kind != ClKind::Text || head.g1 <= head.g0 {
                i += 1;
                continue;
            }
            let n =
                self.clusters.get(i + 1..).unwrap_or(&[]).iter().take_while(|c| c.kind == ClKind::Text && c.g1 <= c.g0 && c.adv == spacing).count();
            if n == 0 {
                i += 1;
                continue;
            }
            // The letters after the head are glyphless and carry only their character spacing, so
            // the ligature's width is the glyph's advance (spacing included) plus those spacings.
            let unit = (head.adv + spacing * n as f32) / (n + 1) as f32;
            let (g0, g1) = (head.g0 as usize, head.g1 as usize);
            if unit.is_finite() {
                for c in self.clusters.get_mut(i..=i + n).unwrap_or(&mut []) {
                    c.adv = unit;
                }
                if rtl {
                    for g in self.glyphs.get_mut(g0..g1).unwrap_or(&mut []) {
                        g.dx -= unit * n as f32;
                    }
                }
            }
            // The ligature glyph's kerning pair with the following glyph belongs after its last
            // letter, not on the head inside the ligature (#8618).
            if let Some((head, rest)) = self.clusters.get_mut(i..=i + n).and_then(|cs| cs.split_first_mut())
                && let Some(last) = rest.last_mut()
            {
                last.kern = std::mem::take(&mut head.kern);
            }
            i += n + 1;
        }
    }

    /// One cluster for a whole object with its display text (fields, note references).
    pub(super) fn shape_atomic(&mut self, text: &str, start: usize, end: usize, rc: &Arc<ResolvedChar>) {
        // Right-to-left text in the result reads like ordinary text (UAX #9, #1670): the result is
        // an isolate whose direction is its first strong letter's (else the text's around the
        // field), and each level run is shaped (mirrored, joined) and placed in that direction.
        let surrounding = self.levels.get(start).copied().unwrap_or(0);
        let rtl_base = text.chars().find_map(strong_rtl).unwrap_or(surrounding % 2 == 1);
        let lv = bidi_levels(text, rtl_base);
        let before = self.clusters.len();
        self.shape_with(text, start, rc, None, if lv.is_empty() { Dir::Guess } else { Dir::Own(&lv) });
        let added: Vec<Cluster> = self.clusters.drain(before..).collect();
        let Some(first) = added.first() else {
            let si = self.style(rc, None, false);
            let g = self.glyphs.len() as u32;
            self.clusters.push(Cluster {
                start,
                end,
                adv: 0.0,
                kind: ClKind::Marker,
                style: si,
                g0: g,
                g1: g,
                break_after: false,
                obj_h: 0.0,
                obj_d: 0.0,
                dot: false,
                level: None,
                kern: 0.0,
            });
            return;
        };
        let order = if lv.is_empty() {
            (0..added.len()).collect()
        } else {
            let cl_lv: Vec<u8> = added.iter().map(|c| lv.get(c.start.saturating_sub(start)).copied().unwrap_or(u8::from(rtl_base))).collect();
            visual_order(&cl_lv)
        };
        // Merge into one cluster: rebase glyph dx onto the first cluster drawn, and keep each
        // glyph's text (a ligature's glyph takes the letters of the clusters after it that have none).
        let mut x = 0.0;
        for c in order.iter().filter_map(|&i| added.get(i)) {
            for g in self.glyphs.get_mut(c.g0 as usize..c.g1 as usize).into_iter().flatten() {
                g.dx += x;
            }
            x += c.adv;
        }
        let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
        for c in &added {
            let (a, b) = (c.start.saturating_sub(start), c.end.saturating_sub(start));
            if c.g1 <= c.g0 {
                let from = ranges.last().map(|r| r.start);
                for r in ranges.iter_mut().rev().take_while(|r| Some(r.start) == from) {
                    r.end = b;
                }
            }
            ranges.extend((c.g0..c.g1).map(|_| a..b));
        }
        let g0 = first.g0;
        let style = first.style;
        let g1 = added.last().map(|c| c.g1).unwrap_or(g0);
        self.shown.push((self.clusters.len(), text.to_string(), ranges));
        self.clusters.push(Cluster {
            start,
            end,
            adv: x,
            kind: ClKind::Text,
            style,
            g0,
            g1,
            break_after: false,
            obj_h: 0.0,
            obj_d: 0.0,
            dot: false,
            level: None,
            kern: 0.0,
        });
    }

    /// Shape field result `text` into breakable clusters across multiple lines.
    ///
    /// # Invariants and Layout Rules
    /// - All emitted clusters share the field slot's `start..end` in the document paragraph text.
    /// - Word and space groupings are determined by `break_positions` (UAX #14) and whitespace transitions.
    /// - Embedding levels for bidi reordering are resolved via [`isolate_base_level`] and internal `lv`.
    /// - Unbroken words wider than `span_bound` (derived conservatively via [`conservative_span_bound`]
    ///   from the narrowest valid line-breaker span beside floating exclusions and indents) are chunked
    ///   into smaller clusters so that line breaking can emergency-split without overflowing margins or
    ///   extending into floating exclusions, where each emitted cluster allocates its displayed string
    ///   and glyph-range slice.
    /// - Glyphs within a word are grouped into style runs so fallback font styles are preserved without
    ///   introducing spurious line breaks.
    pub(super) fn shape_field(&mut self, text: &str, start: usize, end: usize, rc: &Arc<ResolvedChar>, rp: &ResolvedPara) {
        if text.is_empty() {
            let si = self.style(rc, None, false);
            let g = self.glyphs.len() as u32;
            self.clusters.push(Cluster {
                start,
                end,
                adv: 0.0,
                kind: ClKind::Marker,
                style: si,
                g0: g,
                g1: g,
                break_after: false,
                obj_h: 0.0,
                obj_d: 0.0,
                dot: false,
                level: None,
                kern: 0.0,
            });
            return;
        }
        let surrounding = self.levels.get(start).copied().unwrap_or(0);
        let rtl_base = text.chars().find_map(strong_rtl).unwrap_or(surrounding % 2 == 1);
        let lv = bidi_levels(text, rtl_base);
        let iso_base = isolate_base_level(surrounding, rtl_base);
        let base_internal = if rtl_base { 1 } else { 0 };
        let before = self.clusters.len();
        self.shape_with(text, start, rc, None, if lv.is_empty() { Dir::Guess } else { Dir::Own(&lv) });
        let added: Vec<Cluster> = self.clusters.drain(before..).collect();
        if added.is_empty() {
            let si = self.style(rc, None, false);
            let g = self.glyphs.len() as u32;
            self.clusters.push(Cluster {
                start,
                end,
                adv: 0.0,
                kind: ClKind::Marker,
                style: si,
                g0: g,
                g1: g,
                break_after: false,
                obj_h: 0.0,
                obj_d: 0.0,
                dot: false,
                level: None,
                kern: 0.0,
            });
            return;
        }

        let opps = break_positions(text, rp);

        // Group `added` clusters into word and space chunks based on `break_positions` and whitespace kind.
        let mut group_start = 0;
        let n_added = added.len();

        while group_start < n_added {
            let Some(head) = added.get(group_start) else { break };
            let is_space = head.kind == ClKind::Space;
            let mut group_end = group_start + 1;
            while let Some(next_cl) = added.get(group_end) {
                if (next_cl.kind == ClKind::Space) != is_space {
                    break;
                }
                let Some(prev_cl) = added.get(group_end - 1) else { break };
                let t_end = prev_cl.end.saturating_sub(start);
                if opps.binary_search(&t_end).is_ok() {
                    break;
                }
                group_end += 1;
            }
            let Some(group) = added.get(group_start..group_end) else { break };
            let Some(last) = group.last() else { break };
            let w_end = last.end.saturating_sub(start);

            let group_adv: f32 = group.iter().map(|c| c.adv).sum();
            let group_text = text.get(head.start.saturating_sub(start)..w_end).unwrap_or("");
            let grid_has_ea = rp.snap_to_grid && self.env.grid.chars.is_some() && group_text.chars().any(super::grid::is_east_asian);
            let grid_snaps = rp.snap_to_grid && self.env.grid.chars.is_some() && self.env.grid.snap_all;
            let exceeds_bound = if group.len() > 1 && ((!is_space && grid_snaps) || grid_has_ea) {
                true
            } else if !is_space && group.len() > 1 {
                let bound = *self
                    .span_bound
                    .get_or_insert_with(|| conservative_span_bound(self.env, &self.styles, rp, self.drop_cap_indent, self.label.as_ref()));
                bound.is_none_or(|b| group_adv > b)
            } else {
                false
            };
            // If an unbroken text word exceeds available line width (including indents, floats,
            // and list labels) or snaps to a character grid (`snap_all`), emit grapheme clusters
            // individually so `snap_chars` and `Scan::break_long_word` match plain-text wrapping.
            if exceeds_bound {
                let mut ci = 0;
                while let Some(head_cl) = group.get(ci) {
                    let mut c_end = ci + 1;
                    // Keep glyphless followers (such as ligature tails) grouped with their head cluster
                    // so emergency line breaking never splits a ligature across lines.
                    while group.get(c_end).is_some_and(|c| c.g1 <= c.g0 && c.style == head_cl.style) {
                        c_end += 1;
                    }
                    let Some(sub) = group.get(ci..c_end) else { break };
                    let (Some(first), Some(last)) = (sub.first(), sub.last()) else { break };
                    let is_last = c_end == group.len();
                    let cs = first.start.saturating_sub(start);
                    let ce = last.end.saturating_sub(start);
                    let ct = text.get(cs..ce).unwrap_or("");
                    let cl_byte = first.start.saturating_sub(start);
                    let cl_base = lv.get(cl_byte).copied().unwrap_or(base_internal);
                    let cl_lvl = iso_base + cl_base.saturating_sub(base_internal);
                    let adv: f32 = sub.iter().map(|c| c.adv).sum();
                    let g0 = first.g0;
                    let g1 = sub.iter().map(|c| c.g1).max().unwrap_or(first.g1);
                    let ranges = vec![0..ct.len(); (g1 - g0) as usize];
                    self.shown.push((self.clusters.len(), ct.to_string(), ranges));
                    self.clusters.push(Cluster {
                        start,
                        end,
                        adv,
                        kind: first.kind,
                        style: first.style,
                        g0,
                        g1,
                        break_after: is_last && opps.binary_search(&w_end).is_ok(),
                        obj_h: 0.0,
                        obj_d: 0.0,
                        dot: ct == "." || ct == ",",
                        level: Some(cl_lvl),
                        kern: 0.0,
                    });
                    ci = c_end;
                }
            } else {
                // Keep glyphs grouped in style-and-bidi runs within the word so style and
                // embedding-level changes retain their respective fonts and UAX #9 L2 visual
                // order without introducing unwanted line breaks.
                let cl_lv = |c: &Cluster| lv.get(c.start.saturating_sub(start)).copied().unwrap_or(base_internal);
                let mut run_start = 0;
                while let Some(run_head) = group.get(run_start) {
                    let run_style = run_head.style;
                    let run_lv = cl_lv(run_head);
                    let mut run_end = run_start + 1;
                    while group.get(run_end).is_some_and(|c| c.style == run_style && (c.g1 <= c.g0 || cl_lv(c) == run_lv)) {
                        run_end += 1;
                    }
                    let Some(sub_run) = group.get(run_start..run_end) else { break };
                    let (Some(first_c), Some(last_c)) = (sub_run.first(), sub_run.last()) else { break };
                    let sub_w_start = first_c.start.saturating_sub(start);
                    let sub_w_end = last_c.end.saturating_sub(start);
                    let sub_text = text.get(sub_w_start..sub_w_end).unwrap_or("");

                    let sub_cl_lv: Vec<u8> = sub_run
                        .iter()
                        .map(|c| {
                            let byte_idx = c.start.saturating_sub(start);
                            lv.get(byte_idx).copied().unwrap_or(base_internal)
                        })
                        .collect();
                    let base_sub_lv = sub_cl_lv.first().copied().unwrap_or(base_internal);
                    let sub_cluster_level = iso_base + base_sub_lv.saturating_sub(base_internal);
                    let sub_order = visual_order(&sub_cl_lv);

                    let mut adv = 0.0f32;
                    for &i in &sub_order {
                        if let Some(c) = sub_run.get(i) {
                            for g in self.glyphs.get_mut(c.g0 as usize..c.g1 as usize).into_iter().flatten() {
                                g.dx += adv;
                            }
                            adv += c.adv;
                        }
                    }

                    let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
                    for c in sub_run {
                        let a = c.start.saturating_sub(start).saturating_sub(sub_w_start);
                        let b = c.end.saturating_sub(start).saturating_sub(sub_w_start);
                        if c.g1 <= c.g0 {
                            let from = ranges.last().map(|r| r.start);
                            for r in ranges.iter_mut().rev().take_while(|r| Some(r.start) == from) {
                                r.end = b;
                            }
                        }
                        ranges.extend((c.g0..c.g1).map(|_| a..b));
                    }

                    let is_last_run = run_end == group.len();
                    let break_after = is_last_run && opps.binary_search(&w_end).is_ok();
                    let kind = if is_space { ClKind::Space } else { ClKind::Text };
                    let g0 = first_c.g0;
                    let g1 = last_c.g1;

                    self.shown.push((self.clusters.len(), sub_text.to_string(), ranges));
                    self.clusters.push(Cluster {
                        start,
                        end,
                        adv,
                        kind,
                        style: run_style,
                        g0,
                        g1,
                        break_after,
                        obj_h: 0.0,
                        obj_d: 0.0,
                        dot: sub_text == "." || sub_text == ",",
                        level: Some(sub_cluster_level),
                        kern: 0.0,
                    });

                    run_start = run_end;
                }
            }

            group_start = group_end;
        }
    }

    /// Shape `texts` on top of one another as one cluster for `start..end`: each aligned within
    /// the cluster (at least `width` wide) and raised `dy`. Returns the cluster's index.
    fn shape_overstruck(
        &mut self,
        texts: &[&str],
        (start, end): (usize, usize),
        rc: &Arc<ResolvedChar>,
        align: wordcraft_doc::eq::OAlign,
        (width, dy): (f32, f32),
    ) -> Option<usize> {
        use wordcraft_doc::eq::OAlign;
        let (c0, s0) = (self.clusters.len(), self.shown.len());
        for t in texts {
            self.shape_atomic(t, start, end, rc);
        }
        let added: Vec<Cluster> = self.clusters.drain(c0..).collect();
        let shown: Vec<(usize, String, Vec<std::ops::Range<usize>>)> = self.shown.drain(s0..).collect();
        let adv = added.iter().filter(|c| c.kind == ClKind::Text).map(|c| c.adv).fold(width.max(0.0), f32::max);
        let (mut text, mut ranges) = (String::new(), Vec::new());
        let (mut g0, mut g1) = (u32::MAX, 0u32);
        for (ci, t, r) in &shown {
            let Some(c) = added.get(ci.saturating_sub(c0)) else { continue };
            let dx = match align {
                OAlign::Left => 0.0,
                OAlign::Center => (adv - c.adv) / 2.0,
                OAlign::Right => adv - c.adv,
            };
            for g in self.glyphs.get_mut(c.g0 as usize..c.g1 as usize).into_iter().flatten() {
                g.dx += dx;
                g.dy += dy;
            }
            let off = text.len();
            ranges.extend(r.iter().map(|x| x.start + off..x.end + off));
            text.push_str(t);
            g0 = g0.min(c.g0);
            g1 = g1.max(c.g1);
        }
        let g = self.glyphs.len() as u32;
        let (g0, g1) = if g0 <= g1 { (g0, g1) } else { (g, g) };
        let style = match added.iter().find(|c| c.kind == ClKind::Text) {
            Some(c) => c.style,
            None => self.style(rc, None, false),
        };
        let k = self.clusters.len();
        if !text.is_empty() {
            self.shown.push((k, text, ranges));
        }
        self.clusters.push(Cluster {
            start,
            end,
            adv,
            kind: ClKind::Text,
            style,
            g0,
            g1,
            break_after: false,
            obj_h: 0.0,
            obj_d: 0.0,
            dot: false,
            level: None,
            kern: 0.0,
        });
        Some(k)
    }
}

/// What kerning added to a glyph's advance (in font units) for its pair with the next glyph. An
/// old-style `kern` table's pair is split between its two glyphs, the second's half in its advance
/// and its offset alike: that half is the pair with the glyph before, which stays on the line.
fn pair_with_next(g: &wordcraft_fonts::ShapedGlyph, plain_advance: f64) -> f32 {
    let added = g.x_advance as f32 - plain_advance as f32;
    let before = if added != 0.0 { g.x_offset as f32 } else { 0.0 };
    added - before
}

/// Times New Roman or one of its metric twins.
fn is_times_twin(family: &str) -> bool {
    ["Times New Roman", "Liberation Serif", "Tinos"].iter().any(|f| family.eq_ignore_ascii_case(f))
}

/// Lay out an `EQ \o` field (ECMA-376 Part 1 §17.16.5.20): its arguments drawn on top of one
/// another, as one cluster. An enclosure symbol among them (○ □ △ ◇, see
/// [`wordcraft_doc::eq::EncloseShape`]) is drawn as a shape around the text rather than as a
/// glyph, so it never depends on the font: "shrink text" scales the text to fit inside a shape
/// one em high, "enlarge symbol" grows the shape around text at its own size.
pub(super) fn overstrike(
    b: &mut Builder,
    o: &wordcraft_doc::eq::Overstrike,
    instr: &str,
    start: usize,
    end: usize,
    rc: &Arc<ResolvedChar>,
    enclosures: &mut Vec<(usize, Enclosed)>,
) {
    use wordcraft_doc::eq::{EncloseShape, EncloseStyle, Enclosure};
    use wordcraft_doc::para::ShapeKind;
    let shapes: Vec<EncloseShape> = o.args.iter().filter_map(|a| EncloseShape::from_symbol(a)).collect();
    let texts: Vec<&str> = o.args.iter().filter(|a| !a.is_empty() && EncloseShape::from_symbol(a).is_none()).map(String::as_str).collect();
    let Some(shape) = shapes.first().copied() else {
        b.shape_overstruck(&texts, (start, end), rc, o.align, (0.0, 0.0));
        return;
    };
    let style = Enclosure::parse(instr).map(|e| e.style).unwrap_or_default();
    let s = rc.size.clamp(1.0, 1638.0);
    // The widest text at the run's own size.
    let (c0, g0, s0) = (b.clusters.len(), b.glyphs.len(), b.shown.len());
    for t in &texts {
        b.shape_atomic(t, start, end, rc);
    }
    let w0 = b.clusters.get(c0..).map(|cs| cs.iter().map(|c| c.adv).fold(0.0f32, f32::max)).unwrap_or(0.0).max(0.0);
    b.clusters.truncate(c0);
    b.glyphs.truncate(g0);
    b.shown.truncate(s0);
    // The shape's box (`bw` × `bh`, centred `cy` above the baseline) and the text's size.
    let cy = s * 0.34;
    let (bw, bh, size) = match style {
        EncloseStyle::Shrink => {
            // Room for the text inside each shape: (height, width) as fractions of the box.
            let (fh, fw) = match shape {
                EncloseShape::Circle => (0.62, 0.7),
                EncloseShape::Square => (0.68, 0.78),
                EncloseShape::Triangle => (0.45, 0.5),
                EncloseShape::Diamond => (0.5, 0.55),
            };
            let bh = s * 1.05;
            let mut t = s * fh;
            if w0 > 0.0 && w0 * t / s > bh * fw {
                t = bh * fw * s / w0;
            }
            (bh, bh, t.max(s * 0.2))
        }
        EncloseStyle::Enlarge => {
            let (kh, kw) = match shape {
                EncloseShape::Circle => (1.4, 1.4),
                EncloseShape::Square => (1.3, 1.3),
                EncloseShape::Triangle => (1.75, 2.0),
                EncloseShape::Diamond => (1.7, 1.8),
            };
            let bh = s * kh;
            (bh.max(w0 * kw), bh, s)
        }
    };
    // A triangle's middle is low; the text sits there.
    let ty = if shape == EncloseShape::Triangle { cy - bh * 0.13 } else { cy };
    let trc = if (size - rc.size).abs() > 0.01 {
        let mut r = (**rc).clone();
        r.size = size;
        Arc::new(r)
    } else {
        rc.clone()
    };
    let pad = s * 0.05;
    let Some(k) = b.shape_overstruck(&texts, (start, end), &trc, o.align, (bw + 2.0 * pad, ty - size * 0.34)) else { return };
    let adv = b.clusters.get(k).map(|c| c.adv).unwrap_or(bw);
    let kind = match shape {
        EncloseShape::Circle => ShapeKind::Ellipse,
        EncloseShape::Square => ShapeKind::Rectangle,
        EncloseShape::Triangle => ShapeKind::Triangle,
        EncloseShape::Diamond => ShapeKind::Diamond,
    };
    let stroke = (s * 0.06).clamp(0.4, 4.0);
    enclosures.push((k, Enclosed { kind, x: (adv - bw) / 2.0, top: cy + bh / 2.0, w: bw, h: bh, stroke }));
}

impl Builder<'_> {
    /// One cluster for ruby `base` text (an [`InlineObject::Ruby`] at `start..end`), as wide as the
    /// wider of the base and the ruby, with the ruby text laid out over it by `align`. The line
    /// grows to fit the ruby through the cluster's `obj_h`.
    pub(super) fn ruby(
        &mut self,
        base: &str,
        ruby: &str,
        align: RubyAlign,
        raise: f32,
        (start, end): (usize, usize),
        (rc, ruby_rc): (&Arc<ResolvedChar>, &Arc<ResolvedChar>),
    ) -> Option<RubyLayout> {
        self.shape_atomic(base, start, end, rc);
        let ci = self.clusters.len().checked_sub(1)?;
        let (bc, bg) = (self.clusters.len(), self.glyphs.len());
        self.shape_with(ruby, 0, ruby_rc, None, Dir::Guess);
        let cl: Vec<Cluster> = self.clusters.drain(bc..).collect();
        let ruby_w: f32 = cl.iter().map(|c| c.adv).sum();
        let base_w = self.clusters.get(ci).map_or(0.0, |c| c.adv);
        let w = base_w.max(ruby_w);
        let n = cl.len().max(1) as f32;
        // Where the narrower text starts, and the extra gap between its letters (ruby only).
        let lead = |room: f32| match align {
            RubyAlign::Left => 0.0,
            RubyAlign::Right | RubyAlign::RightVertical => room,
            _ => room / 2.0,
        };
        let (x0, gap) = match align {
            RubyAlign::DistributeLetter if cl.len() > 1 => (0.0, (w - ruby_w) / (n - 1.0)),
            RubyAlign::DistributeSpace => ((w - ruby_w) / n / 2.0, (w - ruby_w) / n),
            _ => (lead(w - ruby_w), 0.0),
        };
        let mut glyphs = Vec::new();
        let mut ranges = Vec::new();
        let mut x = x0;
        for c in &cl {
            for g in self.glyphs.get(c.g0 as usize..c.g1 as usize).into_iter().flatten() {
                glyphs.push((c.style, Glyph { dx: g.dx + x, ..*g }));
                ranges.push(c.start..c.end);
            }
            x += c.adv + gap;
        }
        self.glyphs.truncate(bg);
        // The base text centres (or aligns) under a wider ruby.
        let shift = lead(w - base_w);
        let ascent = cl.iter().filter_map(|c| self.styles.get(c.style as usize)).map(|s| s.ascent).fold(0.0f32, f32::max);
        let c = self.clusters.get_mut(ci)?;
        for g in self.glyphs.get_mut(c.g0 as usize..c.g1 as usize).into_iter().flatten() {
            g.dx += shift;
        }
        c.adv = w;
        c.obj_h = raise + ascent;
        Some(RubyLayout { cluster: ci, glyphs, text: ruby.to_string(), ranges, raise })
    }
}

/// Whether text with this formatting is left out of the layout: hidden text unless it is shown, and
/// tracked deletions in the final text. It takes no room, draws nothing and is no place to break.
pub(crate) fn left_out(doc: &Document, rc: &ResolvedChar, show_hidden: bool, hide_deleted: crate::HideDeleted) -> bool {
    (rc.hidden && !show_hidden) || hide_deleted.hides(doc, rc.del)
}
