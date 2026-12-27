//! The characters the output would draw as an empty box ([`DocLayout::missing_glyphs`]): glyph
//! id 0 in a [`Draw::Glyphs`] of the display list, traced back to its character through the
//! run's `text` and per-glyph `ranges`. Backs strict export (#6005).

use std::collections::{BTreeMap, HashMap};
use std::ops::{Range, RangeInclusive};

use wordcraft_doc::Document;
use wordcraft_fonts::ShapedGlyph;

use crate::DocLayout;
use crate::display::{DisplayOptions, Draw, page_display};
use crate::para::draws_something;

/// Most distinct code points [`DocLayout::missing_glyphs`] lists: a hostile file full of unmapped
/// characters can't make the report unbounded.
pub const MAX_MISSING_GLYPHS: usize = 256;

/// The missing glyphs of a render: characters it draws that no face in the font fallback chain can
/// draw (glyph id 0, an empty box).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MissingGlyphs {
    /// (code point, times drawn), sorted by code point, at most [`MAX_MISSING_GLYPHS`] long.
    pub chars: Vec<(char, u64)>,
    /// More than [`MAX_MISSING_GLYPHS`] distinct code points were missing: the rest aren't listed.
    pub truncated: bool,
    /// How many distinct code points were missing, those past the cap included.
    pub total: usize,
    /// Every distinct code point found, kept only once the cap was passed (136 KiB), so merging
    /// the watermark's can still count the distinct ones.
    pub(crate) seen: Option<Box<CodePointSet>>,
}

impl MissingGlyphs {
    /// Nothing is missing.
    pub fn is_empty(&self) -> bool {
        self.chars.is_empty() && !self.truncated
    }

    /// A list of `chars` that fits under the cap: its total is its length.
    pub fn from_listed(chars: Vec<(char, u64)>) -> Self {
        let total = chars.len();
        Self { chars, truncated: false, total, seen: None }
    }

    /// Add `other` (the watermark's characters): counts of a shared code point are summed, new
    /// ones are listed while the cap allows, and the total counts each distinct one once.
    pub fn merge(&mut self, other: MissingGlyphs) {
        let mut all: BTreeMap<char, u64> = std::mem::take(&mut self.chars).into_iter().collect();
        let mut seen = self.seen.take();
        for (c, n) in other.chars {
            if let Some(count) = all.get_mut(&c) {
                *count = count.saturating_add(n);
            } else if let Some(set) = seen.as_mut() {
                set.insert(c);
            } else if all.len() < MAX_MISSING_GLYPHS {
                all.insert(c, n);
            } else {
                let mut set = CodePointSet::of(all.keys().copied());
                set.insert(c);
                seen = Some(Box::new(set));
            }
        }
        if let Some(theirs) = other.seen {
            seen.get_or_insert_with(|| Box::new(CodePointSet::of(all.keys().copied()))).union(&theirs);
        }
        self.truncated |= other.truncated || seen.is_some();
        self.total = seen.as_ref().map_or(all.len(), |s| s.len());
        self.chars = all.into_iter().collect();
        self.seen = seen;
    }
}

/// A set of code points as a bitset over the whole code point space: bounded at 136 KiB however
/// many distinct characters a hostile file holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CodePointSet(Vec<u64>);

impl CodePointSet {
    fn empty() -> Self {
        Self(vec![0; 0x11_0000 / 64])
    }

    fn of(chars: impl Iterator<Item = char>) -> Self {
        let mut set = Self::empty();
        for c in chars {
            set.insert(c);
        }
        set
    }

    fn insert(&mut self, c: char) {
        let n = c as usize;
        if let Some(word) = self.0.get_mut(n / 64) {
            *word |= 1 << (n % 64);
        }
    }

    fn union(&mut self, other: &Self) {
        for (a, b) in self.0.iter_mut().zip(&other.0) {
            *a |= b;
        }
    }

    fn len(&self) -> usize {
        self.0.iter().map(|w| w.count_ones() as usize).sum()
    }
}

impl DocLayout {
    /// The characters drawn as glyph id 0 on `pages` (0-based, inclusive; `None` is every page),
    /// from the display list the PDF and PNG exports draw with `opts`: body, headers, footers,
    /// text boxes, notes, table cells, charts, diagrams and equations. A character counts once per
    /// glyph drawn for it. Default-ignorable and control characters never count (they draw
    /// nothing), and a Private Use Area character counts only if it really drew as glyph 0.
    /// Pages past the end are ignored.
    pub fn missing_glyphs(&self, doc: &Document, opts: &DisplayOptions, pages: Option<RangeInclusive<usize>>) -> MissingGlyphs {
        let mut found = Found::default();
        for (i, page) in self.pages.iter().enumerate() {
            if pages.as_ref().is_some_and(|r| !r.contains(&i)) {
                continue;
            }
            for d in page_display(doc, page, opts) {
                found.walk(doc, &d);
            }
            // The page picture is drawn behind every page, outside the display list.
            if let Some(pic) = &doc.settings.page_picture {
                found.metafile_text(doc, &pic.media);
            }
        }
        found.finish()
    }
}

/// How the watermark text is shaped for output, as the PDF export and the page raster both do:
/// its first `max_chars` characters in the font its name resolves to (no fallback face), so a
/// character that font lacks shapes to glyph id 0. Strict export checks these same glyphs
/// ([`missing_watermark_glyphs`]), so the check and the exporters can't drift. `None` for a
/// blank watermark.
pub fn watermark_run(wm: &wordcraft_doc::Watermark, max_chars: usize) -> Option<(wordcraft_fonts::FaceRef, String, Vec<ShapedGlyph>)> {
    if wm.text.trim().is_empty() {
        return None;
    }
    let face = wordcraft_fonts::word::resolve(&wm.font, false, false).face;
    let text: String = wm.text.chars().take(max_chars).collect();
    let shaped = wordcraft_fonts::shape(&face, &text, &[], |c| c);
    Some((face, text, shaped))
}

/// How a metafile text run is shaped for output, as the PDF export and the page raster both do.
/// Known symbol encodings use their Unicode equivalents when the named font cannot draw its
/// codes. Clusters still address the original text, preserving WMF character advances. Strict
/// export checks these same glyphs, so the check and the exporters can't drift.
pub fn metafile_text_run(t: &craft_metafile::Text) -> MetafileTextRun {
    let family = t.font.family.trim();
    let family = if family.is_empty() { METAFILE_DEFAULT_FONT } else { family };
    let resolved = wordcraft_fonts::word::resolve(family, t.font.weight >= 600, t.font.italic);
    let mut face = resolved.face;
    let encoded = wordcraft_doc::symbol_fonts::is_symbol_font(family)
        && (t.font.charset == craft_metafile::SYMBOL_CHARSET || t.text.chars().any(|c| matches!(c, '\u{F020}'..='\u{F0FF}')));
    if !encoded {
        return MetafileTextRun::single(face, wordcraft_fonts::shape(&face, &t.text, &[], |c| c));
    }
    let unicode = |c| wordcraft_doc::symbol_fonts::symbol_char(family, c).unwrap_or(c);
    let private = |c| matches!(c, '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..='\u{10FFFF}');
    let missing_private = |c| private(unicode(c)) && (resolved.substituted || !resolved.face.covers(c));
    let own = |c| if !resolved.substituted && resolved.face.covers(c) { c } else { unicode(c) };
    if t.text.chars().all(|c| !missing_private(c) && face.covers(own(c))) {
        return MetafileTextRun::single(face, wordcraft_fonts::shape(&face, &t.text, &[], own));
    }
    let shown: Vec<char> = t.text.chars().map(unicode).filter(|c| !private(*c)).collect();
    // A named font's own encoded glyph must not be translated or moved to another
    // face, even when that code also has a public Unicode equivalent. Unmapped
    // codes without an owned glyph must not prevent fallback for recognized ones.
    let owns_codes = !resolved.substituted
        && t.text.chars().any(|c| resolved.face.covers(c) && (private(c) || wordcraft_doc::symbol_fonts::symbol_char(family, c).is_some()));
    if !shown.is_empty() && !owns_codes {
        if shown.iter().all(|c| face.covers(*c)) {
            return MetafileTextRun::single(face, shape_metafile_symbols(face, &t.text, unicode, |c| private(unicode(c))));
        }
        if let Some(fallback) = wordcraft_fonts::FontDb::global().fallback_for_run(&shown, face.id(), t.font.weight >= 600, t.font.italic) {
            face = wordcraft_fonts::FaceRef::of(&fallback);
            return MetafileTextRun::single(face, shape_metafile_symbols(face, &t.text, unicode, |c| private(unicode(c))));
        }
    }
    // Preserve owned codes in the named face, but resolve recognized uncovered characters
    // independently. Unknown private codes stay missing rather than borrowing an unrelated icon.
    let mut spans = Vec::new();
    let mut choices = HashMap::new();
    let (mut start, mut current) = (0, face);
    let append = |spans: &mut Vec<MetafileTextSpan>, start, end, selected: wordcraft_fonts::FaceRef| {
        if let Some(text) = t.text.get(start..end) {
            let named = selected.id() == face.id();
            let mut glyphs = shape_metafile_symbols(
                selected,
                text,
                |c| if named { own(c) } else { unicode(c) },
                |c| if named { missing_private(c) } else { private(unicode(c)) },
            );
            for glyph in &mut glyphs {
                glyph.cluster += start;
            }
            spans.push(MetafileTextSpan { face: selected, glyphs });
        }
    };
    for (offset, c) in t.text.char_indices() {
        let selected = if missing_private(c) || face.covers(own(c)) {
            face
        } else {
            *choices.entry(unicode(c)).or_insert_with(|| {
                wordcraft_fonts::FontDb::global()
                    .fallback_for_run(&[unicode(c)], face.id(), t.font.weight >= 600, t.font.italic)
                    .map_or(face, |fallback| wordcraft_fonts::FaceRef::of(&fallback))
            })
        };
        if offset > start && selected.id() != current.id() {
            append(&mut spans, start, offset, current);
            start = offset;
        }
        current = selected;
    }
    append(&mut spans, start, t.text.len(), current);
    MetafileTextRun { face, spans }
}

/// A shaped metafile record, retaining the record's metrics and each span's actual font.
pub struct MetafileTextRun {
    /// The font whose metrics determine the record's em size, alignment and background cells.
    pub face: wordcraft_fonts::FaceRef,
    /// Contiguous shaped spans, with clusters in the original record's byte coordinates.
    pub spans: Vec<MetafileTextSpan>,
}

/// Contiguous glyphs drawn by one face in a metafile record.
pub struct MetafileTextSpan {
    /// The actual face that owns these glyph ids and their font-unit metrics.
    pub face: wordcraft_fonts::FaceRef,
    /// Shaped glyphs with original text clusters and this face's native font-unit advances.
    pub glyphs: Vec<ShapedGlyph>,
}

impl MetafileTextRun {
    fn single(face: wordcraft_fonts::FaceRef, glyphs: Vec<ShapedGlyph>) -> Self {
        Self { face, spans: vec![MetafileTextSpan { face, glyphs }] }
    }

    /// Each glyph and the font that owns its id, in the record's drawing order.
    pub fn glyphs(&self) -> impl Iterator<Item = (wordcraft_fonts::FaceRef, &ShapedGlyph)> {
        self.spans.iter().flat_map(|span| span.glyphs.iter().map(move |glyph| (span.face, glyph)))
    }

    /// Place all spans together, normalizing their font units without changing WMF advances.
    pub fn layout(&self, t: &craft_metafile::Text) -> Option<MetafileTextLayout> {
        let upem = if self.face.upem.is_finite() && self.face.upem > 0.0 { self.face.upem } else { 1000.0 };
        let glyphs: Vec<_> = self
            .glyphs()
            .map(|(face, g)| {
                let scale = upem / face.upem.max(1.0);
                (g.cluster, f64::from(g.x_advance) * scale, f64::from(g.x_offset) * scale, f64::from(g.y_offset) * scale)
            })
            .collect();
        layout_metafile_text(t, upem, self.face.ascent, self.face.descent, &glyphs)
    }
}

/// Shape the recognized spans without exposing unknown private-use codes to a
/// substitute's cmap or substitutions: a glyph there could be an unrelated icon.
fn shape_metafile_symbols(
    face: wordcraft_fonts::FaceRef,
    text: &str,
    shown: impl Fn(char) -> char,
    missing: impl Fn(char) -> bool,
) -> Vec<ShapedGlyph> {
    let mut out = Vec::new();
    let append = |out: &mut Vec<ShapedGlyph>, start, end| {
        if let Some(span) = text.get(start..end) {
            for mut glyph in wordcraft_fonts::shape(&face, span, &[], &shown) {
                glyph.cluster += start;
                out.push(glyph);
            }
        }
    };
    let mut start = 0;
    for (offset, c) in text.char_indices() {
        if missing(c) {
            append(&mut out, start, offset);
            out.push(ShapedGlyph { gid: 0, cluster: offset, x_advance: face.advance(0).round() as i32, x_offset: 0, y_offset: 0 });
            start = offset + c.len_utf8();
        }
    }
    append(&mut out, start, text.len());
    out
}

/// The face a metafile font with no face name is drawn in.
const METAFILE_DEFAULT_FONT: &str = "Arial";
/// The cell height (text units) of a metafile font whose height is 0, the file's default size.
const METAFILE_DEFAULT_HEIGHT: f64 = 16.0;

/// A metafile text run laid out with a font's metrics: the em size (text units), the baseline's y
/// and each glyph's (x, y), alignment included, in the run's text space (see
/// `craft_metafile::Text::transform`).
pub struct MetafileTextLayout {
    pub em: f64,
    pub baseline: f64,
    pub glyphs: Vec<(f64, f64)>,
    /// The rectangle of the character cells (x0, y0, x1, y1): from the leftmost to the rightmost
    /// pen position of the run, the font's ascent above the baseline and its descent below. An
    /// opaque background fills it.
    pub cell: [f64; 4],
}

/// Lays out the shaped glyphs of `t`, given as (cluster byte offset, x advance, x offset, y offset)
/// in font units of a font with `upem` units per em, `ascent` above and `descent` below the
/// baseline. The font height is the em size when negative and the cell height (ascent plus
/// descent) when positive. The per-character advances `dx` place each cluster when there is one
/// per character. None when the size is not finite and positive.
pub fn layout_metafile_text(
    t: &craft_metafile::Text,
    upem: f64,
    ascent: f64,
    descent: f64,
    glyphs: &[(usize, f64, f64, f64)],
) -> Option<MetafileTextLayout> {
    let upem = if upem.is_finite() && upem > 0.0 { upem } else { 1000.0 };
    let height = if t.font.height == 0.0 { METAFILE_DEFAULT_HEIGHT } else { f64::from(t.font.height) };
    let cell = ascent + descent;
    let em = if height > 0.0 && cell.is_finite() && cell > 0.0 { height * upem / cell } else { height.abs() };
    if !em.is_finite() || em <= 0.0 {
        return None;
    }
    let k = em / upem;
    let starts: Vec<usize> = t.text.char_indices().map(|(i, _)| i).collect();
    let dx = (t.dx.len() == starts.len() && !starts.is_empty()).then(|| {
        let mut cum = Vec::with_capacity(t.dx.len() + 1);
        let mut x = 0.0;
        cum.push(x);
        for d in &t.dx {
            x += f64::from(*d);
            cum.push(x);
        }
        cum
    });
    let mut out = Vec::with_capacity(glyphs.len());
    let (mut pen, mut cluster_pen, mut last) = (0.0, 0.0, None);
    // The leftmost and rightmost pen positions: advances can move backward.
    let (mut lo, mut hi) = (0.0f64, 0.0f64);
    for &(cluster, adv, xo, yo) in glyphs {
        let ci = starts.partition_point(|&b| b <= cluster).saturating_sub(1);
        if last != Some(ci) {
            cluster_pen = pen;
            last = Some(ci);
        }
        let x = match &dx {
            Some(cum) => cum.get(ci).copied().unwrap_or(0.0) + pen - cluster_pen,
            None => pen,
        };
        out.push((x + xo * k, -yo * k));
        pen += adv * k;
        (lo, hi) = (lo.min(pen), hi.max(pen));
    }
    if let Some(cum) = &dx {
        (lo, hi) = cum.iter().fold((0.0f64, 0.0f64), |(l, h), x| (l.min(*x), h.max(*x)));
    }
    let width = dx.as_ref().and_then(|c| c.last().copied()).unwrap_or(pen);
    let hoff = match t.h_align {
        craft_metafile::HAlign::Left => 0.0,
        craft_metafile::HAlign::Center => -width / 2.0,
        craft_metafile::HAlign::Right => -width,
    };
    let baseline = match t.v_align {
        craft_metafile::VAlign::Top => ascent * k,
        craft_metafile::VAlign::Baseline => 0.0,
        craft_metafile::VAlign::Bottom => -descent * k,
    };
    let glyphs = out.into_iter().map(|(x, y)| (x + hoff, y + baseline)).collect();
    let cell = [hoff + lo, baseline - ascent * k, hoff + hi, baseline + descent * k];
    Some(MetafileTextLayout { em, baseline, glyphs, cell })
}

/// The characters of the watermark that draw as an empty box (glyph id 0), counted as
/// [`DocLayout::missing_glyphs`] counts them; sorted by code point. The watermark is on every
/// page, so it counts once.
pub fn missing_watermark_glyphs(wm: &wordcraft_doc::Watermark, max_chars: usize) -> MissingGlyphs {
    let mut found = Found::default();
    if let Some((face, text, shaped)) = watermark_run(wm, max_chars) {
        let ranges = cluster_ranges(&text, &shaped);
        found.run(&face, shaped.iter().map(|g| g.gid), &text, &ranges);
    }
    found.finish()
}

#[derive(Default)]
struct Found {
    /// The text runs of each metafile picture met, by media key, shaped once: (face, text, ranges, glyph ids).
    metafiles: HashMap<String, Vec<MetaRun>>,
    counts: BTreeMap<char, u64>,
    truncated: bool,
    /// Every distinct code point, started when the list passes its cap.
    over: Option<Box<CodePointSet>>,
}

/// A metafile text run as drawn, with one font reference per shaped span.
struct MetaRun {
    spans: Vec<MetaSpan>,
    text: String,
    ranges: Vec<Range<usize>>,
    gids: Vec<u32>,
}

/// A font and its slice of the record-wide glyph ids and cluster ranges.
struct MetaSpan {
    face: wordcraft_fonts::FaceRef,
    glyphs: Range<usize>,
}

impl Found {
    /// The text of the metafile picture `key` (nothing for a picture that is not a metafile, does
    /// not parse or has no size: the exporters draw none of it), counted once per call.
    fn metafile_text(&mut self, doc: &Document, key: &str) {
        if !self.metafiles.contains_key(key) {
            let runs = doc.media.get(key).map(|bytes| meta_runs(bytes)).unwrap_or_default();
            self.metafiles.insert(key.to_string(), runs);
        }
        let Some(runs) = self.metafiles.remove(key) else { return };
        for r in &runs {
            for span in &r.spans {
                if let (Some(gids), Some(ranges)) = (r.gids.get(span.glyphs.clone()), r.ranges.get(span.glyphs.clone())) {
                    self.run(&span.face, gids.iter().copied(), &r.text, ranges);
                }
            }
        }
        self.metafiles.insert(key.to_string(), runs);
    }

    fn finish(self) -> MissingGlyphs {
        let total = self.over.as_ref().map_or(self.counts.len(), |s| s.len());
        MissingGlyphs { chars: self.counts.into_iter().collect(), truncated: self.truncated, total, seen: self.over }
    }

    fn walk(&mut self, doc: &Document, d: &Draw) {
        match d {
            Draw::Glyphs { face, glyphs, text, ranges, .. } => self.run(face, glyphs.iter().map(|g| g.0), text, ranges),
            Draw::Image { media, .. } => self.metafile_text(doc, media),
            Draw::Figure { draws: items, .. } | Draw::Turned { items, .. } | Draw::Rotated { items, .. } | Draw::Clip { items, .. } => {
                for d in items {
                    self.walk(doc, d);
                }
            }
            _ => {}
        }
    }

    /// A run of glyphs of `face` (`gids`) showing `text`, glyph `k` showing `ranges[k]`.
    fn run(&mut self, face: &wordcraft_fonts::FaceRef, gids: impl Iterator<Item = u32>, text: &str, ranges: &[Range<usize>]) {
        let glyph_count = gids.size_hint().1.unwrap_or(0);
        let one_each = ranges.is_empty() && text.chars().count() == glyph_count;
        let mut chars = text.chars();
        for (k, gid) in gids.enumerate() {
            // A run without ranges (a list label) maps one character to one glyph, when the
            // counts agree; else it can't be traced and isn't counted.
            let own = chars.next();
            if gid != 0 {
                continue;
            }
            let shown: Vec<char> = if one_each {
                own.into_iter().collect()
            } else {
                ranges.get(k).and_then(|r| text.get(r.clone())).map(|t| t.chars().collect()).unwrap_or_default()
            };
            let drawn: Vec<char> = shown.into_iter().filter(|c| draws_something(*c)).collect();
            // A cluster of several characters drew one empty box: it is the one the face
            // lacks, not the letter beside it.
            let lacking: Vec<char> = drawn.iter().copied().filter(|c| !face.covers(*c)).collect();
            for c in if lacking.is_empty() { drawn } else { lacking } {
                self.count(c);
            }
        }
    }

    fn count(&mut self, c: char) {
        if let Some(n) = self.counts.get_mut(&c) {
            *n = n.saturating_add(1);
        } else if let Some(set) = self.over.as_mut() {
            set.insert(c);
        } else if self.counts.len() < MAX_MISSING_GLYPHS {
            self.counts.insert(c, 1);
        } else {
            self.truncated = true;
            let mut set = CodePointSet::of(self.counts.keys().copied());
            set.insert(c);
            self.over = Some(Box::new(set));
        }
    }
}

/// The text runs of a metafile picture that the exporters draw (a run whose layout fails is not).
fn meta_runs(bytes: &[u8]) -> Vec<MetaRun> {
    if !craft_metafile::is_metafile(bytes) {
        return Vec::new();
    }
    let Ok(pic) = craft_metafile::parse(bytes) else { return Vec::new() };
    if !pic.has_size() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for item in &pic.items {
        let craft_metafile::Item::Text(t) = item else { continue };
        let run = metafile_text_run(t);
        if run.layout(t).is_none() {
            continue;
        }
        let shaped: Vec<_> = run.glyphs().map(|(_, g)| *g).collect();
        let ranges = cluster_ranges(&t.text, &shaped);
        out.push(MetaRun {
            gids: shaped.iter().map(|g| g.gid).collect(),
            text: t.text.clone(),
            ranges,
            spans: run
                .spans
                .iter()
                .scan(0usize, |start, span| {
                    let end = start.saturating_add(span.glyphs.len());
                    let cached = MetaSpan { face: span.face, glyphs: *start..end };
                    *start = end;
                    Some(cached)
                })
                .collect(),
        });
    }
    out
}

/// The byte range of `text` each of `shaped` shows: from its cluster to the next cluster start in
/// the text (or its end), whichever order the glyphs are in. A ligature's glyph covers all its
/// characters; the glyphs of one cluster share its range. Ranges always lie on character
/// boundaries of `text`.
pub(crate) fn cluster_ranges(text: &str, shaped: &[ShapedGlyph]) -> Vec<Range<usize>> {
    let mut starts: Vec<usize> = shaped.iter().map(|g| g.cluster.min(text.len())).filter(|b| text.is_char_boundary(*b)).collect();
    starts.sort_unstable();
    starts.dedup();
    shaped
        .iter()
        .map(|g| {
            let from = g.cluster.min(text.len());
            let from = if text.is_char_boundary(from) { from } else { (0..from).rev().find(|b| text.is_char_boundary(*b)).unwrap_or(0) };
            let to = match starts.binary_search(&from) {
                Ok(i) => starts.get(i + 1).copied().unwrap_or(text.len()),
                Err(_) => text.len(),
            };
            from..to.max(from)
        })
        .collect()
}
