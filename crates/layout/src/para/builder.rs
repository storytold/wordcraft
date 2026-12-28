use super::bidi::{Dir, bidi_levels, strong_rtl, visual_order};
use super::chars::{
    SegKey, caps_expands, context_digit_dirs, draws_something, is_khmer, is_mark, is_numeral_digit, ligature_features, lookup_family_in,
    lookup_script_family_in, remap_range, reported_font_name, thai_run_face_in, upper_char,
};
use super::grid::east_asian;
use super::model::{ClKind, Cluster, Enclosed, Glyph, ParaEnv, RubyLayout, StyleRun, SymbolRun};
use super::{Arc, CombineBrackets, Document, FaceRef, NumeralMode, OBJ, ResolvedChar, RubyAlign, SOFT_HYPHEN};
use crate::substituted::{FontNoticeIndex, FontNotices, MetricNotices, font_notices_at};
use wordcraft_fonts::{ShapeContext, word};

pub(super) struct Builder<'a> {
    pub(super) env: &'a ParaEnv<'a>,
    pub(super) db: &'a wordcraft_fonts::FontDb,
    /// The paragraph's lines have an exact height, whatever they hold.
    pub(super) exact_lines: bool,
    pub(super) styles: Vec<StyleRun>,
    /// Hash of a style's format → (index in `styles`, small caps, twin fallback height), see `style`.
    pub(super) style_index: std::collections::HashMap<u64, Vec<(u32, bool, bool)>>,
    pub(super) glyphs: Vec<Glyph>,
    pub(super) clusters: Vec<Cluster>,
    /// Bidi level per byte of the paragraph text (empty: all left to right).
    pub(super) levels: Vec<u8>,
    /// Text drawn by clusters that stand for an object, by cluster index (see `ParaLayout::shown`).
    pub(super) shown: Vec<(usize, String, Vec<std::ops::Range<usize>>)>,
    /// One face for 割注 text covering all of it, so its two sub-lines shape into glyphs of the
    /// same font (the cluster draws with one face). `None` = per-character fallback.
    pub(super) force_face: Option<FaceRef>,
    /// Fonts asked for that aren't installed, and the faces drawn instead (see
    /// `ParaLayout::substituted`).
    pub(super) substituted: Vec<(String, FaceRef)>,
    pub(super) font_notices: FontNoticeIndex,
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

type MetricNotice = Option<(&'static str, FaceRef)>;

struct MetricRun {
    latin: MetricNotice,
    complex: MetricNotice,
    east_asian: MetricNotice,
    names_east_asian: bool,
}

impl MetricRun {
    fn active(self) -> Option<Self> {
        (self.latin.is_some() || self.complex.is_some() || self.east_asian.is_some()).then_some(self)
    }

    fn notices(&self, text: &str, complex: bool, in_ea_font: bool) -> MetricNotices {
        let mut notices = MetricNotices::default();
        if !text.chars().any(draws_something) {
            return notices;
        }
        if complex {
            notices.add(self.complex);
        } else {
            let latin = text.chars().any(|c| draws_something(c) && !east_asian(c));
            if latin || (!self.names_east_asian && !in_ea_font) {
                notices.add(self.latin);
            }
            if text.chars().any(east_asian) {
                notices.add(self.east_asian);
            }
        }
        notices
    }
}

/// Warn about the family that required a substitution, using its primary face, not the
/// character fallback for a glyph the primary does not cover.
fn metric_notice(db: &wordcraft_fonts::FontDb, font: &str, lookup: &str, resolved: word::Resolved, missing: bool) -> MetricNotice {
    if !missing {
        return None;
    }
    let core = if font.contains(';') {
        let choice = if font == lookup { resolved } else { word::resolve_in(db, font, false, false) };
        choice.substituted_core
    } else {
        word::core_metric_font(font)
    }?;
    (!word::metric_compatible(core, &resolved.face.family)).then_some((core, resolved.face))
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

/// Whether `face` draws `cluster`, a character and its combining marks, with no missing glyph.
/// The shaper composes a pair the face has a precomposed glyph for (`=` and U+0338 as `≠`), so a
/// face without the mark itself can still draw the pair.
pub(crate) fn draws_all(face: FaceRef, cluster: &str) -> bool {
    let glyphs = wordcraft_fonts::shape_in(&face, cluster, &[], |c| c, ShapeContext::default());
    !glyphs.is_empty() && glyphs.iter().all(|g| g.gid != 0)
}

/// A face other than `current` that draws all of `cluster` (CSS Fonts 4 §5.3, cluster matching):
/// the run's Thai face or its own font when one does, else the first face in fallback order with
/// every character of it that draws something.
pub(crate) fn cluster_face(
    cluster: &str,
    current: FaceRef,
    run_face: Option<FaceRef>,
    primary: FaceRef,
    bold: bool,
    italic: bool,
) -> Option<FaceRef> {
    cluster_face_in(wordcraft_fonts::FontDb::global(), cluster, current, run_face, primary, bold, italic)
}

fn cluster_face_in(
    db: &wordcraft_fonts::FontDb,
    cluster: &str,
    current: FaceRef,
    run_face: Option<FaceRef>,
    primary: FaceRef,
    bold: bool,
    italic: bool,
) -> Option<FaceRef> {
    if let Some(f) = run_face.into_iter().chain([primary]).filter(|f| f.id() != current.id()).find(|f| draws_all(*f, cluster)) {
        return Some(f);
    }
    let chars: Vec<char> = cluster.chars().filter(|c| draws_something(*c)).collect();
    db.fallback_for_run(&chars, primary.id(), bold, italic).map(|f| FaceRef::of(&f))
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
        let show = |c: char| sym.map_or(c, |m| m.show(self.db, c));
        let mut seg_start = 0;
        let mut cur: Option<SegKey> = None;
        let mut segs = Vec::new();
        // The character the marks after it belong to: where it starts, and as drawn.
        let mut base: Option<(usize, char)> = None;
        // The character whose cluster was matched, and whether its marks stay with it.
        let mut matched: Option<(usize, bool)> = None;
        // 割注 text is shaped in one face that covers all of it, so its two sub-lines draw
        // with glyphs of one font; ordinary runs leave `force_face` unset.
        let forced_face = |dc: char| self.force_face.filter(|f| f.covers(dc));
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
            let twin_for = |face: Option<FaceRef>, ch: char| {
                face.is_some_and(|f| is_times_twin(&primary.family) && !f.is_east_asian() && (!draws_something(ch) || times_new_roman_covers(ch)))
            };
            let mut with_base = false;
            let mut moved = None;
            if let Some(mut k) = cur.filter(|_| mark) {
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
                            } else if let Some(f) = cluster_face_in(self.db, &all, current, run_face, primary, bold, italic) {
                                // The character goes to that face with its marks.
                                if at > seg_start {
                                    segs.push((seg_start, at, k));
                                    seg_start = at;
                                }
                                let face = (f.id() != primary.id()).then_some(f);
                                let twin_height = face.is_some_and(|f| is_times_twin(&primary.family) && !f.is_east_asian())
                                    && all.chars().all(|ch| !draws_something(ch) || times_new_roman_covers(ch));
                                cur = Some(SegKey { face, twin_height, ..k });
                                moved = Some((face, twin_height));
                            } else {
                                with_base = k.complex || k.rtl;
                            }
                            matched = Some((at, with_base || moved.is_some()));
                        }
                        (None, _) => with_base = k.complex || k.rtl,
                    }
                }
                if with_base && k.twin_height && draws_something(dc) && !times_new_roman_covers(dc) {
                    let cluster_start = base.map(|(at, _)| at).filter(|&at| at >= seg_start).unwrap_or(seg_start);
                    if cluster_start > seg_start {
                        segs.push((seg_start, cluster_start, k));
                        seg_start = cluster_start;
                    }
                    k.twin_height = false;
                    cur = Some(k);
                }
            }
            if !mark {
                base = (!c.is_control() && c != OBJ).then_some((i, dc));
            }
            let (face, twin_height) = match (moved, cur) {
                (Some((face, twin_height)), _) => (face, twin_height),
                (None, Some(k)) if with_base => (k.face, k.twin_height),
                _ => {
                    let face = match cur {
                        _ if !complex && east_asian(c) && primary_ea.is_some_and(|f| f.covers(c)) => primary_ea,
                        _ if !c.is_control() && c != SOFT_HYPHEN && run_face.is_some_and(|f| f.covers(dc)) => run_face,
                        _ if primary.covers(dc) || c.is_whitespace() || c.is_control() || c == SOFT_HYPHEN => None,
                        Some(SegKey { face: Some(face), .. }) if face.covers(dc) => Some(face),
                        _ if !complex && ea_face.is_some() && crate::kinsoku::is_east_asian(c) => ea_face,
                        _ => self.db.fallback_styled(dc, primary.id(), bold, italic).map(|f| FaceRef::of(&f)),
                    };
                    (face, twin_for(face, dc))
                }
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
            // 割注 text is shaped in one face that covers all of it, so its two sub-lines draw
            // with glyphs of one font; ordinary runs leave `force_face` unset.
            let face = if face.is_some() { face } else { forced_face(dc) };
            let key = SegKey { face, small, complex, rtl, twin_height };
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

    /// Style index for a resolved char in `face` (caps-scaled `size` override for small caps,
    /// `twin_height` when a fallback char keeps a Times New Roman twin's line height).
    pub(super) fn style(&mut self, rc: &Arc<ResolvedChar>, face_override: Option<FaceRef>, small: bool, twin_height: bool) -> u32 {
        let r = wordcraft_fonts::word::resolve_in(self.db, lookup_family_in(self.db, self.env.doc, &rc.font), rc.bold, rc.italic);
        let face = face_override.unwrap_or(r.face);
        let twin_height = twin_height && face_override.is_some() && is_times_twin(&r.face.family) && !face.is_east_asian();
        // The display list reads every run's format (link target, strike kind, underline colour,
        // baseline shift…) from its StyleRun, so runs share one only when their formats are equal.
        // Keyed by a hash of the commonly varying fields (no allocation: this runs for every shaped
        // piece), then confirmed by comparing whole formats within the bucket.
        let key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (face.id(), small, twin_height, &rc.font, rc.size.to_bits(), rc.bold, rc.italic, rc.color, rc.highlight, rc.shading).hash(&mut h);
            (rc.underline_color, rc.strike, rc.double_strike, &rc.link, rc.ins, rc.del, rc.hidden).hash(&mut h);
            h.finish()
        };
        let bucket = self.style_index.entry(key).or_default();
        // Formats that never compare equal (a NaN from a hostile file) get their own styles; a capped
        // scan keeps such a bucket from turning quadratic.
        for &(i, s, th) in bucket.iter().rev().take(64) {
            if s == small
                && th == twin_height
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
        // the height Word gives it. A check box's font has a line of its own too, but not at exact
        // spacing, which holds "regardless of the size of the contents" (ECMA-376 Part 1 §17.18.48),
        // nor for text of the run that is drawn in another East Asian font. Faces are compared, not
        // names: a run can name one font twice, in English for its Latin text and in Japanese.
        let font_line = word::symbol_line(&rc.font, &r).or_else(|| {
            let other_font = face != r.face && face.is_east_asian();
            word::check_box_font_line(&rc.font, &r).filter(|_| !self.exact_lines && !other_font)
        });
        let (a, d) = match font_line {
            Some((a, d)) => (a * face.upem, d * face.upem),
            // A character Times New Roman's metric twin lacks that Times New Roman covers: Word
            // sets it in Times New Roman, so the line is as tall as the twin's, not the taller
            // fallback. Characters Times New Roman lacks too, East Asian fallback faces, and the
            // real Times New Roman keep the fallback face's height.
            None if twin_height => {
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
        self.style_index.entry(key).or_default().push((i, small, twin_height));
        i
    }

    pub(super) fn merge_font_notices(&mut self, indexes: impl Iterator<Item = u32>) -> u32 {
        let mut notices = FontNotices::default();
        for index in indexes.filter(|&index| index != 0) {
            notices.merge(font_notices_at(&self.font_notices.sets, index));
        }
        self.font_notices.insert(notices)
    }

    fn insert_cluster_font_notice(
        &mut self,
        substituted_mask: u64,
        metric: Option<&MetricRun>,
        source: &str,
        complex: bool,
        in_ea_font: bool,
    ) -> u32 {
        if substituted_mask == 0 && metric.is_none() {
            0
        } else {
            let metric = metric.map(|run| run.notices(source, complex, in_ea_font)).unwrap_or_default();
            self.font_notices.insert(FontNotices { metric, substituted_mask })
        }
    }

    /// Record that text asking for `font` (not installed) was drawn in `drawn`, once per pair;
    /// at most 64 pairs a paragraph, so a hostile file can't grow the list without bound. Symbol
    /// fonts (Symbol, Wingdings…) are drawn as their Unicode equivalents on purpose: not worth
    /// reporting (most Word bullets would be). A blank name (a file's `w:ascii=" "`) names no font
    /// to report.
    fn note_substituted(&mut self, font: &str, drawn: FaceRef) -> u64 {
        if font.trim().is_empty() || wordcraft_doc::symbol_fonts::is_symbol_font(font) {
            return 0;
        }
        let font = reported_font_name(font);
        if let Some(i) = self.substituted.iter().position(|(f, d)| d.id() == drawn.id() && f == font) {
            return 1u64 << i;
        }
        if self.substituted.len() < 64 {
            let i = self.substituted.len();
            self.substituted.push((font.to_string(), drawn));
            return 1u64 << i;
        }
        0
    }

    /// Record the `missing` fonts a piece of text asks for, with the faces they are drawn in
    /// (`primary`, the complex-script and the East Asian font's faces, or a segment's own),
    /// returning the bitmask into `self.substituted`.
    /// Text that draws nothing ([`draws_something`]) asks for no font.
    fn note_missing_fonts(
        &mut self,
        text: &str,
        key: SegKey,
        (primary, primary_cs, primary_ea): (FaceRef, Option<FaceRef>, Option<FaceRef>),
        missing: &MissingFonts,
    ) -> u64 {
        if (missing.latin.is_none() && missing.complex.is_none() && missing.east_asian.is_none()) || !text.chars().any(draws_something) {
            return 0;
        }
        let drawn = key.face.unwrap_or(if key.complex { primary_cs.unwrap_or(primary) } else { primary });
        if key.complex {
            return missing.complex.map_or(0, |cs| self.note_substituted(cs, drawn));
        }
        // The segment's CJK characters drawn in the installed East Asian font ask for nothing
        // missing; other characters a fallback put in that same face still ask for the Latin
        // font.
        let in_ea_font = key.face.zip(primary_ea).is_some_and(|(f, ea)| f.id() == ea.id());
        let latin_chars = text.chars().any(|c| draws_something(c) && !east_asian(c));
        // CJK text asks for the East Asian font when the run names one; the Latin font only
        // for the other characters, or for CJK text when no East Asian font is named.
        let asks_latin = latin_chars || (!missing.names_east_asian && !in_ea_font);
        let mut mask = 0u64;
        if let Some(f) = missing.latin.filter(|_| asks_latin) {
            mask |= self.note_substituted(f, drawn);
        }
        // A missing East Asian font has no face of its own: CJK text drawn in the East Asian
        // face is in its font table alternate (#2702) and still asks for it.
        if let Some(f) = missing.east_asian.filter(|_| text.chars().any(east_asian)) {
            mask |= self.note_substituted(f, drawn);
        }
        mask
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
        let family = lookup_family_in(self.db, self.env.doc, &rc.font);
        let resolved = wordcraft_fonts::word::resolve_in(self.db, family, rc.bold, rc.italic);
        // The requested font is missing when it was substituted, or when another family stands in
        // for it: its font table alternate (#2702), which may itself be installed.
        let requested_missing = resolved.substituted || !family.eq_ignore_ascii_case(&rc.font);
        let primary = resolved.face;
        // Symbol-font characters are laid out as their Unicode equivalents.
        let sym = SymbolRun::of(&rc.font, &resolved);
        let show = |c: char| sym.map_or(c, |m| m.show(self.db, c));
        // A font isn't installed when it was substituted, or looked up as a missing roman font or
        // its font table alternate (#2702).
        let resolved_cs = rc_cs.as_ref().map(|r| {
            let family = lookup_script_family_in(self.db, self.env.doc, &r.font);
            let resolved = wordcraft_fonts::word::resolve_in(self.db, family, r.bold, r.italic);
            let missing = resolved.substituted || !family.eq_ignore_ascii_case(&r.font);
            (resolved.face, missing, metric_notice(self.db, &r.font, family, resolved, missing))
        });
        let primary_cs = resolved_cs.map(|(face, _, _)| face);
        // Chinese, Japanese and Korean characters use the run's East Asian font (`w:eastAsiaTheme`
        // over `w:eastAsia`) when it, or the font table alternate it is drawn in (#2702), is
        // installed and has them.
        let wanted_ea =
            super::chars::east_asian_font(self.env.doc, rc).filter(|f| !f.eq_ignore_ascii_case(&rc.font) && text.chars().any(east_asian)).map(|f| {
                let family = lookup_script_family_in(self.db, self.env.doc, f);
                let resolved = wordcraft_fonts::word::resolve_in(self.db, family, rc.bold, rc.italic);
                let missing = resolved.substituted || !family.eq_ignore_ascii_case(f);
                (f, resolved, missing, metric_notice(self.db, f, family, resolved, missing))
            });
        let primary_ea = wanted_ea.filter(|(_, r, _, _)| !r.substituted).map(|(_, r, _, _)| r.face);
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
            thai_run_face_in(self.db, &rc.font, requested_missing, primary, text, rc.bold, rc.italic)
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
            if ea.is_empty() { None } else { self.db.fallback_for_run(&ea, primary.id(), rc.bold, rc.italic).map(|f| FaceRef::of(&f)) }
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
            complex: rc_cs.as_ref().filter(|_| resolved_cs.is_some_and(|(_, missing, _)| missing)).map(|r| r.font.as_str()),
            east_asian: wanted_ea.filter(|(_, _, missing, _)| *missing).map(|(f, _, _, _)| f),
            names_east_asian: wanted_ea.is_some(),
        };
        let metric = MetricRun {
            latin: metric_notice(self.db, &rc.font, family, resolved, requested_missing),
            complex: resolved_cs.and_then(|(_, _, notice)| notice),
            east_asian: wanted_ea.and_then(|(_, _, _, notice)| notice),
            names_east_asian: wanted_ea.is_some(),
        }
        .active();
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
            let si = self.style(rc, face, small, key.twin_height);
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
            let in_ea_font = key.face.zip(primary_ea).is_some_and(|(face, ea)| face == ea);
            let seg_c0 = self.clusters.len();
            let kerned_ltr = matches!(dir, Dir::Para) && rc.kerned() && !key.rtl && kind_override.is_none_or(|k| k == ClKind::Text);
            let mut unscaled = None;
            let mut gi = 0usize;
            for (bi, &gs) in bounds.iter().enumerate() {
                let ge = bounds.get(bi + 1).copied().unwrap_or(shape_text.len());
                let g0 = self.glyphs.len() as u32;
                let gi0 = gi;
                let mut adv = 0.0f32;
                while let Some(g) = shaped.get(gi) {
                    if g.cluster >= ge {
                        break;
                    }
                    self.glyphs.push(Glyph { gid: g.gid, dx: adv + g.x_offset as f32 * k * hscale, dy: g.y_offset as f32 * k });
                    adv += g.x_advance as f32 * k * hscale;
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
                // What kerning added to a single-glyph text cluster's advance: its pair with the next glyph.
                let kern = if kerned_ltr
                    && kind == ClKind::Text
                    && gi == gi0 + 1
                    && let Some(g) = shaped.get(gi0)
                {
                    let gm = unscaled.get_or_insert_with(|| st.face.unscaled_metrics());
                    pair_with_next(g, gm.advance(g.gid)) * k * hscale
                } else {
                    0.0
                };
                // Clusters index the document text, never the displayed text.
                let (cs, ce) = if substituted { remap_range(&map_starts, &orig_of, sub.len(), gs, ge) } else { (gs, ge) };
                let source = sub.get(cs..ce).unwrap_or("");
                let substituted_mask = self.note_missing_fonts(source, key, (primary, primary_cs, primary_ea), &missing);
                let font_notice = self.insert_cluster_font_notice(substituted_mask, metric.as_ref(), source, key.complex, in_ea_font);
                self.clusters.push(Cluster {
                    font_notice,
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
                    run_h: 0.0,
                    dot: s == "." || s == ",",
                    warichu: false,
                    kern,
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
        let around = self.levels.get(start).is_some_and(|l| l % 2 == 1);
        let rtl_base = text.chars().find_map(strong_rtl).unwrap_or(around);
        let lv = bidi_levels(text, rtl_base);
        let before = self.clusters.len();
        self.shape_with(text, start, rc, None, if lv.is_empty() { Dir::Guess } else { Dir::Own(&lv) });
        let added: Vec<Cluster> = self.clusters.drain(before..).collect();
        let Some(first) = added.first() else {
            let si = self.style(rc, None, false, false);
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
                run_h: 0.0,
                dot: false,
                warichu: false,
                kern: 0.0,
                font_notice: 0,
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
        let g1 = added.last().map(|c| c.g1).unwrap_or(g0);
        // Spaces, tabs and markers never make a line taller (see `Breaker::extents`), so the
        // merged cluster's line metrics come from the components that do: a leading or trailing
        // space in a larger Latin size does not raise a field of small complex-script text above
        // the same text outside a field. Its style is the first height-bearing component's, which
        // `Breaker::extents` sizes the line by; a field of only whitespace keeps its first
        // component's. Glyph order and ranges stay as shaped.
        let bears_height = |c: &&Cluster| !matches!(c.kind, ClKind::Marker | ClKind::Space | ClKind::Tab);
        let style = added.iter().find(bears_height).unwrap_or(first).style;
        let (first_a, first_d, shift) = self.styles.get(style as usize).map_or((0.0, 0.0, 0.0), |s| {
            let (a, d) = s.line_extent();
            (a, d, s.shift)
        });
        let (max_a, max_d, max_h) = added
            .iter()
            .filter(bears_height)
            .map(|c| {
                let (a, d) = self.styles.get(c.style as usize).map_or((0.0, 0.0), StyleRun::line_extent);
                let ca = a.max(c.obj_h + shift);
                let cd = d.max(c.obj_d);
                let ch = if c.run_h > 0.0 { c.run_h } else { ca + cd };
                (ca, cd, ch)
            })
            .reduce(|(a0, d0, h0), (a1, d1, h1)| (a0.max(a1), d0.max(d1), h0.max(h1)))
            .unwrap_or((first_a, first_d, first_a + first_d));
        let obj_h = if max_a > first_a { (max_a - shift).max(0.0) } else { 0.0 };
        let obj_d = if max_d > first_d { max_d } else { 0.0 };
        let run_h = if obj_h > 0.0 || obj_d > 0.0 { max_h } else { 0.0 };
        self.shown.push((self.clusters.len(), text.to_string(), ranges));
        let font_notice = self.merge_font_notices(added.iter().map(|cluster| cluster.font_notice));
        self.clusters.push(Cluster {
            font_notice,
            start,
            end,
            adv: x,
            kind: ClKind::Text,
            style,
            g0,
            g1,
            break_after: false,
            obj_h,
            obj_d,
            run_h,
            dot: false,
            warichu: false,
            kern: 0.0,
        });
    }

    /// 割注 (`w:eastAsianLayout/@w:combine`, two lines in one): the run's text on two half-size
    /// sub-lines inside one line. The first half (one grapheme more for an odd count) is the upper
    /// sub-line, the rest the lower; brackets stand before the upper line and after the lower one,
    /// so they enclose the two. Both sub-lines start after the opening bracket and the run takes
    /// the width of one line, not of both end to end. It is one atomic cluster: the line cannot
    /// break inside it, and the caret stops before and after it (not between its characters).
    pub(super) fn shape_warichu(&mut self, text: &str, start: usize, rc: &Arc<ResolvedChar>, brackets: CombineBrackets) -> bool {
        let starts: Vec<usize> = wordcraft_doc::cluster::cluster_starts(text);
        // A one-grapheme run has no midpoint: it is all upper sub-line, the lower one empty.
        // Empty text has nothing to set.
        let Some(mid) = starts.get(starts.len().div_ceil(2)).copied().or_else(|| (!text.is_empty()).then_some(text.len())) else {
            return false;
        };
        let (top, bottom) = text.split_at(mid);
        let (open, close) = match brackets {
            CombineBrackets::None => (None, None),
            CombineBrackets::Round => (Some('（'), Some('）')),
            CombineBrackets::Square => (Some('［'), Some('］')),
            CombineBrackets::Angle => (Some('〈'), Some('〉')),
            CombineBrackets::Curly => (Some('｛'), Some('｝')),
        };
        // The notation is drawn as one cluster, which has one face: shape it all in a single face
        // that covers it, so no glyph is drawn with another font's glyph id. If no face covers it,
        // the pieces below fall into different fallback faces and the run is kept as ordinary text
        // (each character in its own face) rather than drawn with the upper line's face.
        let primary = wordcraft_fonts::word::resolve_in(self.db, lookup_family_in(self.db, self.env.doc, &rc.font), rc.bold, rc.italic).face;
        let chars: Vec<char> = text.chars().chain(open).chain(close).filter(|c| !c.is_whitespace() && !c.is_control()).collect();
        self.force_face = (!chars.iter().all(|c| primary.covers(*c)))
            .then(|| self.db.fallback_for_run(&chars, primary.id(), rc.bold, rc.italic).map(|f| FaceRef::of(&f)))
            .flatten();
        let mut half_rc: ResolvedChar = (**rc).clone();
        half_rc.size = (rc.size * 0.5).max(0.1);
        // Complex-script text (Arabic, Persian, Hebrew…) is shaped through `ResolvedChar::complex`,
        // which reads `size_cs`; halve it too so those glyphs sit on the half-size sub-lines.
        half_rc.size_cs = (rc.size_cs * 0.5).max(0.1);
        let half = Arc::new(half_rc);
        // The line keeps the run's full-size height: Word does not grow the line for 割注.
        let full_si = self.style(rc, None, false, false);
        let (full_asc, full_desc) = self.styles.get(full_si as usize).map_or((rc.size, rc.size * 0.25), |st| (st.ascent, st.descent));
        let g0 = self.glyphs.len() as u32;
        let c0 = self.clusters.len();
        // (kind, text, byte offset): 0 = opening bracket, 1 = upper line, 2 = lower line, 3 = close.
        let mut parts: Vec<(u8, String, usize)> = Vec::new();
        if let Some(c) = open {
            parts.push((0, c.to_string(), start));
        }
        parts.push((1, top.to_string(), start));
        if !bottom.is_empty() {
            parts.push((2, bottom.to_string(), start + mid));
        }
        if let Some(c) = close {
            parts.push((3, c.to_string(), start));
        }
        let mut pieces: Vec<(u8, usize, usize)> = Vec::new();
        for (kind, part, at) in parts {
            let before = self.clusters.len();
            self.shape(&part, at, &half, None);
            if self.clusters.len() > before {
                pieces.push((kind, before, self.clusters.len()));
            }
        }
        self.force_face = None;
        // The combined cluster draws all its glyphs with the upper piece's style: one face and one
        // size. Shaping a piece per character can still split it across faces (a symbol or a
        // substituted numeral the run's face lacks, say) or sizes (complex-script text is shaped
        // at `size_cs`, the rest at `size`). In either case drawing the cluster with the upper
        // piece's style would use glyph ids from another font or the wrong size; give the run back
        // to the ordinary path, where each character keeps its own face and size.
        let draw_of = |b: &Self, k: usize| {
            let st = b.clusters.get(k).and_then(|c| b.styles.get(c.style as usize))?;
            Some((st.face.id(), st.size.to_bits(), st.rc.size.to_bits(), st.rc.size_cs.to_bits()))
        };
        if pieces.is_empty() || pieces.iter().flat_map(|(_, a, b)| *a..*b).any(|k| draw_of(self, k) != draw_of(self, pieces[0].1)) {
            self.glyphs.truncate(g0 as usize);
            self.clusters.truncate(c0);
            return false;
        }
        let mut adv = [0.0f32; 4];
        for (kind, a, b) in &pieces {
            adv[*kind as usize] = self.clusters.get(*a..*b).into_iter().flatten().map(|c| c.adv).sum();
        }
        let (open_w, top_w, bottom_w, close_w) = (adv[0], adv[1], adv[2], adv[3]);
        // The lower line starts under the upper one; the closing bracket follows it.
        let x0 = open_w;
        let total = (x0 + top_w).max(x0 + bottom_w + close_w);
        // The two sub-lines fill the line box exactly: the upper one hangs its half ascent below
        // the line's top, the lower one sits its half descent above the line's bottom.
        let (v_up, v_down) = (full_asc * 0.5, full_desc * 0.5);
        let mut ranges: Vec<std::ops::Range<usize>> = vec![0..0; self.glyphs.len().saturating_sub(g0 as usize)];
        let mut placed_any = false;
        for (kind, a, b) in &pieces {
            let (x, dy) = match *kind {
                0 => (0.0, v_up),
                1 => (x0, v_up),
                2 => (x0, -v_down),
                _ => (x0 + bottom_w, -v_down),
            };
            let mut px = x;
            for k in *a..*b {
                let Some((cg0, cg1, cstart, cend, cadv)) = self.clusters.get(k).map(|c| (c.g0 as usize, c.g1 as usize, c.start, c.end, c.adv)) else {
                    continue;
                };
                let rel = if *kind == 1 || *kind == 2 {
                    let s = cstart.saturating_sub(start).min(text.len());
                    s..cend.saturating_sub(start).min(text.len()).max(s)
                } else {
                    0..0
                };
                if cg1 <= cg0 {
                    // A letter of a ligature with no glyph: its bytes belong to the glyph before it.
                    if let Some(last) = ranges.iter_mut().rev().find(|r| r.start != r.end) {
                        last.end = last.end.max(rel.end);
                    }
                } else {
                    for gi in cg0..cg1 {
                        if let Some(r) = ranges.get_mut(gi.saturating_sub(g0 as usize)) {
                            *r = rel.clone();
                        }
                        if let Some(glyph) = self.glyphs.get_mut(gi) {
                            glyph.dx += px;
                            glyph.dy += dy;
                            placed_any = true;
                        }
                    }
                }
                px += cadv;
            }
        }
        if !placed_any {
            return false;
        }
        let style = match pieces.iter().find(|(kind, _, _)| *kind == 1).and_then(|(_, a, _)| self.clusters.get(*a)) {
            Some(c) => c.style,
            None => self.style(&half, None, false, false),
        };
        self.clusters.truncate(c0);
        let g1 = self.glyphs.len() as u32;
        let index = self.clusters.len();
        self.shown.push((index, text.to_string(), ranges));
        self.clusters.push(Cluster {
            start,
            end: start + text.len(),
            adv: total,
            kind: ClKind::Text,
            style,
            g0,
            g1,
            break_after: false,
            obj_h: full_asc,
            obj_d: full_desc,
            run_h: 0.0,
            dot: false,
            warichu: true,
            kern: 0.0,
            font_notice: 0,
        });
        true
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
            None => self.style(rc, None, false, false),
        };
        let font_notice = self.merge_font_notices(added.iter().map(|cluster| cluster.font_notice));
        let k = self.clusters.len();
        if !text.is_empty() {
            self.shown.push((k, text, ranges));
        }
        self.clusters.push(Cluster {
            font_notice,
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
            run_h: 0.0,
            dot: false,
            warichu: false,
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

/// Metric twins of Times New Roman (not Times New Roman itself: when the real font is installed
/// there is no twin coverage gap).
pub(crate) fn is_times_twin(family: &str) -> bool {
    !family.trim().eq_ignore_ascii_case("Times New Roman") && wordcraft_fonts::word::metric_compatible("Times New Roman", family)
}

/// Characters Times New Roman covers, so a character its metric twin lacks ("₽", "‒",
/// Armenian, Arabic…) keeps the twin's line height when drawn from a non-East-Asian fallback,
/// while characters Times New Roman lacks too (emoji, Devanagari, Thai, Misc Symbols like "☐"…)
/// take the fallback face's height.
fn times_new_roman_covers(c: char) -> bool {
    matches!(
        u32::from(c),
        // Basic Latin through Cyrillic Supplement
        0x0020..=0x007E
            | 0x00A0..=0x052F
            // Armenian
            | 0x0531..=0x0556
            | 0x0559..=0x055F
            | 0x0561..=0x0587
            | 0x0589..=0x058A
            | 0x058D..=0x058F
            // Hebrew
            | 0x0591..=0x05C7
            | 0x05D0..=0x05EA
            | 0x05EF..=0x05F4
            // Arabic, Arabic Supplement, & Arabic Extended-A
            | 0x0600..=0x06FF
            | 0x0750..=0x077F
            | 0x08A0..=0x08FF
            // Phonetic Extensions, Latin Extended Additional, Greek Extended
            | 0x1D00..=0x1DBF
            | 0x1E00..=0x1FFF
            // General Punctuation (includes U+2011 non-breaking hyphen, U+2012 figure dash) & Supplemental Punctuation
            | 0x2000..=0x206F
            | 0x2E00..=0x2E42
            // Superscripts and Subscripts
            | 0x2070..=0x2071
            | 0x2074..=0x208E
            | 0x2090..=0x209C
            // Currency Symbols (includes U+20BD ruble sign, U+20BA lira, U+20B9 rupee, U+20BF bitcoin)
            | 0x20A0..=0x20BF
            // Letterlike Symbols and Number Forms
            | 0x2100..=0x218F
            // WGL4 Arrows, Mathematical Operators, Miscellaneous Technical
            | 0x2190..=0x2195
            | 0x21A8
            | 0x2202
            | 0x2206
            | 0x220F
            | 0x2211..=0x2212
            | 0x2215
            | 0x2219..=0x221A
            | 0x221E..=0x221F
            | 0x2229
            | 0x222B
            | 0x2248
            | 0x2260..=0x2261
            | 0x2264..=0x2265
            | 0x2302
            | 0x2310
            | 0x2320..=0x2321
            // WGL4 Box Drawing, Block Elements, Geometric Shapes, Miscellaneous Symbols (excludes ☐ U+2610)
            | 0x2500
            | 0x2502
            | 0x250C
            | 0x2510
            | 0x2514
            | 0x2518
            | 0x251C
            | 0x2524
            | 0x252C
            | 0x2534
            | 0x253C
            | 0x2550..=0x256C
            | 0x2580
            | 0x2584
            | 0x2588
            | 0x258C
            | 0x2590..=0x2593
            | 0x25A0..=0x25A1
            | 0x25AA..=0x25AC
            | 0x25B2
            | 0x25BA
            | 0x25BC
            | 0x25C4
            | 0x25CA..=0x25CC
            | 0x25CF
            | 0x25D8..=0x25D9
            | 0x25E6
            | 0x263A..=0x263C
            | 0x2640
            | 0x2642
            | 0x2660
            | 0x2663
            | 0x2665..=0x2666
            | 0x266A..=0x266B
            | 0x266F
            // Latin Extended-C, Latin Extended-D, Latin Extended-E
            | 0x2C60..=0x2C7F
            | 0xA720..=0xA7AE
            | 0xA7B0..=0xA7B7
            | 0xAB30..=0xAB65
            // Alphabetic Presentation Forms & Arabic Presentation Forms-A
            | 0xFB00..=0xFB06
            | 0xFB13..=0xFB17
            | 0xFB1D..=0xFB36
            | 0xFB38..=0xFB3C
            | 0xFB3E
            | 0xFB40..=0xFB41
            | 0xFB43..=0xFB44
            | 0xFB46..=0xFBFF
            | 0xFC00..=0xFDFF
            // Combining Half Marks, Arabic Presentation Forms-B
            | 0xFE20..=0xFE23
            | 0xFE70..=0xFEFC
    )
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
        let base_notice = self.clusters.get(ci)?.font_notice;
        let notice = self.merge_font_notices(std::iter::once(base_notice).chain(cl.iter().map(|cluster| cluster.font_notice)));
        let c = self.clusters.get_mut(ci)?;
        c.font_notice = notice;
        for g in self.glyphs.get_mut(c.g0 as usize..c.g1 as usize).into_iter().flatten() {
            g.dx += shift;
        }
        c.adv = w;
        c.obj_h = raise + ascent;
        c.run_h = 0.0;
        Some(RubyLayout { cluster: ci, glyphs, text: ruby.to_string(), ranges, raise })
    }
}

/// Whether text with this formatting is left out of the layout: hidden text unless it is shown, and
/// tracked deletions in the final text. It takes no room, draws nothing and is no place to break.
pub(crate) fn left_out(doc: &Document, rc: &ResolvedChar, show_hidden: bool, hide_deleted: crate::HideDeleted) -> bool {
    (rc.hidden && !show_hidden) || hide_deleted.hides(doc, rc.del)
}
