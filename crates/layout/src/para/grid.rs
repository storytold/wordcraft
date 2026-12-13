use super::builder::Builder;
use super::model::{ClKind, StyleRun};
use super::{Arc, CharProps, Document, WrapText};

/// The section's document grid as layout applies it (`w:docGrid`, ECMA-376 §17.6.5).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Grid {
    /// Line pitch, points: line heights snap to multiples of it.
    pub line: Option<f32>,
    /// Character pitch, points: East Asian characters advance by it.
    pub chars: Option<f32>,
    /// The default font size the character pitch is based on, points.
    pub font_size: f32,
    /// `snapToChars`: all text snaps to the character grid, not just East Asian characters.
    pub snap_all: bool,
}

impl Grid {
    /// The grid of section `s` of `doc` (its default font size from the Normal style).
    pub fn of(doc: &Document, s: &wordcraft_doc::SectionProps) -> Grid {
        let Some(line) = s.grid_line_pitch() else { return Grid::default() };
        let size = doc.styles.resolve_char(Some("Normal"), &CharProps::default()).size;
        let font_size = if size.is_finite() { size.clamp(1.0, 1584.0) } else { 10.5 };
        let chars = s.grid_char_pitch(font_size);
        let snap_all = s.doc_grid.is_some_and(|g| g.kind == wordcraft_doc::section::DocGridType::SnapToChars);
        Grid { line: Some(line), chars, font_size, snap_all }
    }
    /// A cache key for paragraph layouts.
    pub fn key(&self) -> (u32, u32, u32, bool) {
        (self.line.map_or(0, f32::to_bits), self.chars.map_or(0, f32::to_bits), self.font_size.to_bits(), self.snap_all)
    }
    /// The advance of an East Asian character of `size` points on the character grid: its size
    /// plus the grid's adjustment, the pitch less the default size (`w:charSpace` is space added
    /// to each character, ECMA-376 §17.6.5). At the default size that is the pitch; larger and
    /// smaller text keeps its own size, so 22 pt text on a 15.8 pt grid for 16 pt advances
    /// 21.8 pt and 12 pt text 11.8 pt, as WPS lays them out. `None` without a character grid.
    pub fn advance(&self, size: f32) -> Option<f32> {
        let pitch = self.chars?;
        let size = if size.is_finite() && size > 0.0 { size } else { self.font_size };
        let adv = size + pitch - self.font_size;
        Some(if adv.is_finite() { adv.clamp(0.0, 1e4) } else { pitch })
    }
    /// `h` rounded up to whole line pitches (unchanged without a line grid).
    pub fn snap_height(&self, h: f32) -> f32 {
        match self.line {
            Some(p) if h.is_finite() => ((h / p - 0.001).ceil().clamp(1.0, 10_000.0) * p).min(1e6),
            _ => h,
        }
    }
}

/// East Asian characters the character grid places on its pitch: CJK ideographs, kana, Hangul,
/// CJK punctuation and full-width forms.
pub fn is_east_asian(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x11FF | 0x2E80..=0x2FDF | 0x2FF0..=0x303F | 0x3040..=0x30FF | 0x3100..=0x312F | 0x3130..=0x318F
        | 0x3190..=0x31FF | 0x3200..=0x4DBF | 0x4E00..=0x9FFF | 0xA960..=0xA97F | 0xAC00..=0xD7FF | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F | 0xFF01..=0xFF60 | 0xFFE0..=0xFFE6 | 0x20000..=0x3FFFF)
}

/// Character grid (`linesAndChars`): East Asian characters (with those `w:hint="eastAsia"` puts
/// in the East Asian font) advance by their size (scaled by
/// `w:w`) plus the grid's adjustment ([`Grid::advance`]: one pitch at the default size) plus their
/// character spacing, the glyph centred in its advance; Latin text stays proportional. When
/// everything snaps (`snapToChars`) all text takes whole cells: an East Asian character as many
/// as its size fills (WPS: on a 15.8 pt pitch 8–14 pt take one cell, 16–30 pt two, 36 pt three;
/// on an 18 pt pitch 36 pt takes two), other text as many as its advance fills.
pub(super) fn snap_chars(b: &mut Builder, text: &str, grid: &Grid) {
    let Some(pitch) = grid.chars else { return };
    let base = grid.font_size.max(1.0);
    for c in b.clusters.iter_mut() {
        if !matches!(c.kind, ClKind::Text | ClKind::Space) || c.adv <= 0.0 {
            continue;
        }
        let Some(ch) = text.get(c.start..).and_then(|t| t.chars().next()) else { continue };
        let st = b.styles.get(c.style as usize);
        // Characters `w:hint="eastAsia"` sets in the East Asian font count as East Asian text (WPS:
        // hinted “ ” — … · advance 15.8 pt on a 15.8 pt grid for 16 pt, as ideographs do, and take
        // their cells under `snapToChars`).
        let east_asian = is_east_asian(ch) || (st.is_some_and(|st| st.rc.hint_ea) && hint_ambiguous(ch));
        if !(east_asian || (grid.snap_all && c.kind == ClKind::Text)) {
            continue;
        }
        let adv = if grid.snap_all {
            let fill = if east_asian { st.map_or(base, |st| st.size) } else { c.adv };
            let cells = (fill / pitch - 0.01).ceil();
            cells.clamp(1.0, 64.0) * pitch
        } else {
            // Character scaling (`w:w`) scales the size the grid adds its adjustment to, and
            // character spacing (`w:spacing`) comes on top (WPS: 16 pt at 50% advances 7.8 pt on a
            // 15.79 pt grid, 16 pt with 2 pt spacing 17.78 pt).
            let (size, spacing) = st.map_or((base, 0.0), |st| (st.size * st.rc.scale / 100.0, st.rc.spacing));
            grid.advance(size).map_or(pitch, |a| (a + spacing).max(0.0))
        };
        let shift = (adv - c.adv) / 2.0;
        for g in b.glyphs.get_mut(c.g0 as usize..c.g1 as usize).into_iter().flatten() {
            g.dx += shift;
        }
        c.adv = adv;
        // The snapped advance no longer includes the shaped kerning adjustment.
        c.kern = 0.0;
    }
}

/// The room automatic spacing leaves after a Latin character drawn in `st`: half its face's
/// average character width, the figure a platform's text metrics report. Times New Roman gives
/// 0.199 of the font size, Calibri 0.258, Cambria 0.304 (see [`auto_space`]). A face that is
/// itself East Asian averages its half-width cell, so a digit set in SimSun gives a quarter of
/// the size like the East Asian text around it.
fn auto_space_room(st: &StyleRun) -> f32 {
    let ratio = if st.face.upem > 0.0 { st.face.avg_char_width / st.face.upem } else { 0.5 };
    let ratio = if ratio.is_finite() { ratio.clamp(0.0, 1.0) as f32 } else { 0.5 };
    if st.size.is_finite() { (st.size * ratio / 2.0).clamp(0.0, 400.0) } else { 0.0 }
}

/// Automatic spacing (`w:autoSpaceDE`, `w:autoSpaceDN`): room between Asian text and Latin text or
/// digits that touch, across runs. The room goes after the first of the two characters and takes
/// that character's own size: a quarter of it in front of a Latin run, half the Latin face's
/// average character width after it ([`auto_space_room`]). A field or note number is classed by
/// the text it shows. Returns the room by cluster index.
///
/// The quarter in front is Word's PDF of a Chinese document at 16 pt (#2358), as JIS X 4051 asks.
/// The room after a Latin run was measured in Word 16.0.17932.21056 over 26 faces, both orders,
/// 10.5 to 400 pt, Japanese and Chinese (#6583), through
/// `Range.Information(wdHorizontalPositionRelativeToPage)` rather than a PDF, since
/// `ExportAsFixedFormat` hung: the room in front of a Latin run is a quarter of the font size
/// whatever face the Latin text uses, while the room after it follows that face — 0.1986 of the
/// size for Times New Roman, 0.2203 for Arial, 0.2575 for Calibri, 0.2980 for Courier New,
/// 0.3041 for Cambria — which is half each face's average character width. With different sizes
/// either side, the room after the Latin run takes the Latin size, not the Asian one.
///
/// `ea_lacks(at, c)`: the run at byte `at` names an installed East Asian font that has no glyph
/// for `c`. Word adds no room beside such a character, though a substituted face draws it (#6591).
pub(super) fn auto_space(b: &mut Builder, text: &str, de: bool, dn: bool, ea_lacks: impl Fn(usize, char) -> bool) -> Vec<(usize, f32)> {
    let mut out = Vec::new();
    if !de && !dn {
        return out;
    }
    let mut shown = b.shown.iter().map(|s| (s.0, s.1.as_str())).peekable();
    // The previous text cluster: index, its last character and its start byte.
    let mut prev: Option<(usize, char, usize)> = None;
    for k in 0..b.clusters.len() {
        let Some(c) = b.clusters.get(k) else { break };
        match c.kind {
            ClKind::Text => {}
            ClKind::Marker if c.adv == 0.0 => continue,
            _ => {
                prev = None;
                continue;
            }
        }
        while shown.next_if(|s| s.0 < k).is_some() {}
        let s = match shown.peek() {
            Some(&(i, t)) if i == k => t,
            _ => text.get(c.start..c.end).unwrap_or(""),
        };
        let (Some(first), Some(last)) = (s.chars().next(), s.chars().next_back()) else {
            prev = None;
            continue;
        };
        let start = c.start;
        if let Some((pk, pc, pstart)) = prev
            && let Some(side) = crate::kinsoku::auto_space(pc, first, de, dn)
            && !match side {
                crate::kinsoku::AsianSide::Left => ea_lacks(pstart, pc),
                crate::kinsoku::AsianSide::Right => ea_lacks(start, first),
            }
        {
            let style = b.clusters.get(pk).map(|p| p.style as usize);
            let st = style.and_then(|i| b.styles.get(i));
            let gap = match side {
                // In front of the Latin run the Asian character carries the room (#2358).
                crate::kinsoku::AsianSide::Left => st.map_or(0.0, |st| if st.size.is_finite() { (st.size / 4.0).clamp(0.0, 400.0) } else { 0.0 }),
                // After it the Latin character carries the room, so its own face decides (#6583).
                crate::kinsoku::AsianSide::Right => st.map_or(0.0, auto_space_room),
            };
            if let Some(pc) = b.clusters.get_mut(pk) {
                pc.adv += gap;
                out.push((pk, gap));
            }
        }
        prev = Some((k, last, start));
    }
    out
}

/// An area text wraps around.
#[derive(Clone, Debug, PartialEq)]
pub struct Exclusion {
    pub top: f32,
    pub bottom: f32,
    pub left: f32,
    pub right: f32,
    /// Text only above and below (no text beside it).
    pub top_bottom: bool,
    /// Tight and Through wrapping: the outline text follows inside the area (relative to its
    /// top-left); `None` = the whole area.
    pub contour: Option<Arc<crate::contour::Contour>>,
    /// The sides of the object text may go on (Square, Tight, Through).
    pub side: WrapText,
    /// A floating table counts a line touching its top as overlapping; shapes do not (#3977).
    pub table: bool,
    /// Tight and Through wrapping: before Word 2013 layout text goes in a narrower gap beside
    /// it (#6316).
    pub tight: bool,
    /// A paragraph continuing after a hidden paragraph mark (`Joint::fit`): keeps the 20pt minimum
    /// span rather than the 18pt floating-object minimum (#9160).
    pub joint: bool,
}

impl Exclusion {
    /// Whether this area keeps text out of the row, including exact top contact for tables.
    pub(super) fn intersects_row(&self, top: f32, h: f32, table_h: f32, lo: f32, hi: f32) -> bool {
        let reaches = if self.table { self.top <= top + table_h } else { self.top < top + h };
        self.bottom > top && reaches && self.right > lo && self.left < hi
    }
}

/// Text Word sets in the East Asian font: CJK ideographs, kana, bopomofo, CJK punctuation and
/// fullwidth forms, and Hangul.
pub(super) fn east_asian(c: char) -> bool {
    crate::kinsoku::is_east_asian(c) || matches!(u32::from(c), 0x1100..=0x11FF | 0x3130..=0x318F | 0xAC00..=0xD7AF)
}

/// Characters Word sets in the East Asian font under `w:hint="eastAsia"` whatever the run's
/// language (ECMA-376 §17.3.2.26, block table in [MS-OI29500] §2.1.88): some Latin-1 signs,
/// spacing modifiers and combining marks, Greek, Cyrillic, U+2000–27BF (general punctuation
/// through dingbats: curly quotes, dashes, arrows, box drawing, circled numbers, shapes), CJK
/// radicals, the private use area and the Latin ligatures. The rows that also depend on a Chinese
/// run language (accented Latin letters for pinyin) are not applied.
pub(super) fn hint_ambiguous(c: char) -> bool {
    matches!(u32::from(c),
        0x00A1 | 0x00A4 | 0x00A7..=0x00A8 | 0x00AA | 0x00AD | 0x00AF | 0x00B0..=0x00B4
        | 0x00B6..=0x00BA | 0x00BC..=0x00BF | 0x00D7 | 0x00F7
        | 0x02B0..=0x03CF | 0x0400..=0x04FF | 0x2000..=0x27BF | 0x2E80..=0x2EFF
        | 0xE000..=0xF8FF | 0xFB00..=0xFB1C)
}
