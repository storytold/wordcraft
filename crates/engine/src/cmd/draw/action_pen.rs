//! Draw › Pens › Action Pen: the natural gestures a stroke makes on the text, as observed in
//! Word ("Edit your document with natural gestures"): a loop selects the words it encloses; a
//! line, diagonal or squiggle through text deletes the characters it crosses; a curve touching
//! two words joins them; a vertical line inside a word splits it; a caret between words puts the
//! insertion point there; a backwards L moves the text after the point to a new line.
//!
//! The stroke geometry (bounded sampling, iterative Ramer–Douglas–Peucker, retrace/loop/caret/
//! shape classification and intersection primitives) is the shared `craft_geom::pen`; this
//! module keeps WordCraft's [`Pos`]/[`StoryRef`]/layout text map and the editing adapters. The
//! recogniser is geometry and text only: pure functions over the stroke's page points and a
//! [`PageText`] (each line's characters on the page, built from the layout by [`page_text`]).
//! It never touches the document. Unrecognised or too-small strokes stay ink, which the caller
//! draws with `draw.stroke`. Every point list and coordinate is bounded before any work, so a
//! hostile command can't make recognition expensive or panic.
//!
//! Nothing here needs a model or the network: when a caret gesture has put the insertion point
//! down, the words are typed through the ordinary `text.insert` path (or the recogniser seam's
//! `text` parameter), which is what the app's keyboard and IME already use.

use craft_geom::pen;
use serde_json::{Value, json};
use wordcraft_doc::freeform::MAX_POINTS;
use wordcraft_doc::{Path, Pos, StoryRef};
use wordcraft_geom::Rect;
use wordcraft_layout::DocLayout;

use crate::cmd::{delete_selection, pos_json, sel_result, split_para, type_text};
use crate::{CmdError, CmdResult, Selection, Session, p};

/// Most points a gesture is classified from (a longer stroke is sampled evenly).
pub use craft_geom::pen::MAX_GESTURE_POINTS;
/// Most characters one page's text map keeps, and one line's, so recognition stays bounded.
const MAX_CELLS: usize = 4_000;
const MAX_ROW_CELLS: usize = 600;
/// Points either side of a stroke's vertical extent whose lines still join its map: a stroke on
/// a line's edge, or just above its text, meets that line.
const BAND_MARGIN: f32 = 8.0;

/// A gesture recognised in a stroke.
#[derive(Clone, Debug, PartialEq)]
pub enum Gesture {
    /// Select the words the loop encloses.
    Select { a: Pos, b: Pos },
    /// Delete the characters the stroke crosses.
    Delete { a: Pos, b: Pos },
    /// Join the words at the stroke's two ends (the gap between them goes).
    Join { a: Pos, b: Pos },
    /// Split the word the vertical line is drawn in (a space goes in at `at`).
    Split { at: Pos },
    /// Put the insertion point between the words at the caret's vertex.
    Insert { at: Pos },
    /// Split the paragraph at `at`: the text after it starts a new line.
    NewLine { at: Pos },
}

impl Gesture {
    /// Its name, for command results and messages.
    pub fn name(&self) -> &'static str {
        match self {
            Gesture::Select { .. } => "select",
            Gesture::Delete { .. } => "delete",
            Gesture::Join { .. } => "join",
            Gesture::Split { .. } => "split",
            Gesture::Insert { .. } => "insert",
            Gesture::NewLine { .. } => "newLine",
        }
    }

    /// The range it selects, deletes or joins (a highlight while the stroke is drawn).
    pub fn range(&self) -> Option<(&Pos, &Pos)> {
        match self {
            Gesture::Select { a, b } | Gesture::Delete { a, b } | Gesture::Join { a, b } => Some((a, b)),
            _ => None,
        }
    }

    /// The point it acts on, when it doesn't cover a range.
    pub fn point(&self) -> Option<&Pos> {
        match self {
            Gesture::Split { at } | Gesture::Insert { at } | Gesture::NewLine { at } => Some(at),
            _ => None,
        }
    }
}

/// One character drawn on the page.
#[derive(Clone, Debug)]
pub struct CharBox {
    /// Where its byte range starts in the paragraph.
    pub pos: Pos,
    /// Where its byte range ends in the paragraph.
    pub end: usize,
    /// Its box on the page, points.
    pub rect: Rect,
    /// Caret x coordinates retain their logical start/end association in bidirectional text.
    pub start_x: f32,
    pub end_x: f32,
    /// The character at `pos` (the object character for a picture, field or equation).
    pub ch: char,
}

impl CharBox {
    fn is_word(&self) -> bool {
        is_word_char(self.ch)
    }
}

/// One laid-out line of text on the page.
#[derive(Clone, Debug)]
pub struct RowBox {
    pub story: StoryRef,
    pub path: Path,
    /// The line's text band on the page, points.
    pub top: f32,
    pub bottom: f32,
    /// Its characters, in the paragraph's order.
    pub cells: Vec<CharBox>,
}

impl RowBox {
    fn start_off(&self) -> Option<usize> {
        self.cells.first().map(|c| c.pos.off)
    }
    fn end_off(&self) -> Option<usize> {
        self.cells.last().map(|c| c.end)
    }

    /// The character whose range holds `off` (the one after it at a boundary).
    fn at(&self, off: usize) -> Option<&CharBox> {
        self.cells.iter().find(|c| c.end > off)
    }

    /// The character that starts before `off` (the one holding it, or the one just before a
    /// boundary).
    fn before(&self, off: usize) -> Option<&CharBox> {
        self.cells.iter().rev().find(|c| c.pos.off < off)
    }

    /// The ranges of word characters on this line (the indexes of each run in `cells`), each
    /// with its box: a circle through part of a run selects the characters it covers.
    fn runs(&self) -> Vec<(usize, usize, Rect)> {
        let mut out = Vec::new();
        let mut i = 0;
        while let Some(c) = self.cells.get(i) {
            if !c.is_word() {
                i += 1;
                continue;
            }
            let start = i;
            let mut end = i;
            while self.cells.get(end).is_some_and(CharBox::is_word) {
                end += 1;
            }
            // The visual box of a mixed-direction word is the union of every glyph's box; the
            // first and last logical cells can both sit inside the run's middle.
            if let Some(r) = self.cells.get(start..end).and_then(|cells| cells.iter().map(|c| c.rect).reduce(|a, b| a.union(&b))) {
                out.push((start, end, r));
            }
            i = end;
        }
        out
    }

    /// The words of this line: runs of word characters, each with its byte range and box.
    fn words(&self) -> Vec<(usize, usize, Rect)> {
        self.runs()
            .into_iter()
            .filter_map(|(a, b, r)| {
                let first = self.cells.get(a)?;
                let last = self.cells.get(b.saturating_sub(1))?;
                Some((first.pos.off, last.end, r))
            })
            .collect()
    }

    /// Byte range of the word holding (or touching) `off`.
    fn word_at(&self, off: usize) -> Option<(usize, usize)> {
        self.words().into_iter().find(|(a, b, _)| off >= *a && off <= *b).map(|(a, b, _)| (a, b))
    }

    /// The word nearest page x `x` within `tol` points, with its range.
    fn word_near(&self, x: f32, tol: f32) -> Option<(usize, usize)> {
        self.words().into_iter().find(|(_, _, r)| x >= r.x - tol && x <= r.right() + tol).map(|(a, b, _)| (a, b))
    }

    /// The position under page x `x`: the nearest caret edge of any of its characters.
    fn pos_at(&self, x: f32) -> Option<Pos> {
        let mut best: Option<(Pos, f32)> = None;
        for c in &self.cells {
            for (off, cx) in [(c.pos.off, c.start_x), (c.end, c.end_x)] {
                let d = (cx - x).abs();
                if best.as_ref().is_none_or(|(_, bd)| d < *bd) {
                    best = Some((Pos { off, ..c.pos.clone() }, d));
                }
            }
        }
        best.map(|(p, _)| p)
    }
}

/// The text a page shows, for gesture recognition: each line's characters and where they are.
#[derive(Clone, Debug)]
pub struct PageText {
    pub page: usize,
    /// The page's size, points: stroke coordinates are clamped to it.
    pub w: f32,
    pub h: f32,
    pub rows: Vec<RowBox>,
    /// The body paragraphs and their text length in bytes, in document order: a paragraph the
    /// map leaves out (a turned line, a capped row) is still visible to a selection check.
    pub paragraphs: Vec<(Path, usize)>,
}

impl PageText {
    /// The position nearest page point (x, y): the line whose band is nearest, then its nearest
    /// caret edge.
    pub fn hit(&self, x: f32, y: f32) -> Option<Pos> {
        const TOL: f32 = 8.0;
        let row = self
            .rows
            .iter()
            .filter(|r| !r.cells.is_empty())
            .filter(|r| {
                x >= r.cells.iter().map(|c| c.rect.x).fold(f32::INFINITY, f32::min) - TOL
                    && x <= r.cells.iter().map(|c| c.rect.right()).fold(f32::NEG_INFINITY, f32::max) + TOL
                    && band_distance(y, r) <= TOL
            })
            .min_by(|a, b| band_distance(y, a).total_cmp(&band_distance(y, b)))?;
        row.pos_at(x)
    }

    /// The line holding `pos` (the last line of its paragraph at or past its end). A position at
    /// a row boundary belongs to the later row, as at a wrap point (a manual break's cell ends
    /// at the next row's first offset).
    fn row_at(&self, pos: &Pos) -> Option<&RowBox> {
        let mut found: Option<&RowBox> = None;
        let mut last: Option<&RowBox> = None;
        for row in self.rows.iter().filter(|r| r.story == pos.story && r.path == pos.path) {
            let (Some(a), Some(b)) = (row.start_off(), row.end_off()) else { continue };
            if pos.off >= a && pos.off <= b && found.is_none_or(|f| f.start_off().is_some_and(|fa| a > fa)) {
                found = Some(row);
            }
            last = Some(row);
        }
        found.or(last)
    }

    /// Whether `pos` sits between words: at, before or after a space or a line's edge.
    fn at_gap(&self, pos: &Pos) -> bool {
        let Some(row) = self.row_at(pos) else { return false };
        let after_ws = row.at(pos.off).is_none_or(|c| !c.is_word());
        let before_ws = row.before(pos.off).is_none_or(|c| !c.is_word());
        after_ws || before_ws
    }

    /// Whether `pos` is inside a word: a word character on either side of it.
    fn inside_word(&self, pos: &Pos) -> bool {
        let Some(row) = self.row_at(pos) else { return false };
        let after = row.at(pos.off).is_some_and(CharBox::is_word);
        let before = row.before(pos.off).is_some_and(CharBox::is_word);
        after && before
    }

    /// The word touching page point (x, y), with its range.
    fn word_at_point(&self, point: [f32; 2]) -> Option<(Pos, Pos)> {
        let pos = self.hit(point[0], point[1])?;
        let row = self.row_at(&pos)?;
        let range = row
            .word_at(pos.off)
            .or_else(|| row.at(pos.off).filter(|c| c.is_word()).and_then(|c| row.word_at(c.pos.off)))
            .or_else(|| row.before(pos.off).filter(|c| c.is_word()).and_then(|c| row.word_at(c.pos.off)))
            .or_else(|| row.word_near(point[0], 8.0))?;
        Some((Pos { off: range.0, ..pos.clone() }, Pos { off: range.1, ..pos }))
    }

    /// `pos` moved past whitespace to the next word (or the line's end): a caret or backwards L
    /// drawn in the gap between words inserts before the next word, not before its space.
    fn snap_gap(&self, pos: &Pos) -> Pos {
        let Some(row) = self.row_at(pos) else { return pos.clone() };
        let mut off = pos.off;
        while let Some(c) = row.cells.iter().find(|c| c.pos.off <= off && off < c.end) {
            if !c.ch.is_whitespace() {
                break;
            }
            off = c.end;
        }
        Pos { off, ..pos.clone() }
    }
}

fn band_distance(y: f32, row: &RowBox) -> f32 {
    if y < row.top {
        row.top - y
    } else if y > row.bottom {
        y - row.bottom
    } else {
        0.0
    }
}

/// A word character: letters and digits, and the marks that keep a word together.
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '\'' | '’' | '-')
}

/// The words a closed loop selects: a word whose whole box is inside the loop is selected; a
/// word only partly inside (a loop through it, or text without spaces between words) has the
/// characters its box covers selected instead. Returns the first and last position, in document
/// order.
fn enclosed(p: &[[f32; 2]], text: &PageText) -> Option<(Pos, Pos)> {
    let mut ranges: Vec<(Pos, Pos)> = Vec::new();
    for row in &text.rows {
        for (start, end, r) in row.runs() {
            let cells = row.cells.get(start..end).unwrap_or_default();
            let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
            let wrapped = pen::inside(p, cx, cy) && pen::inside(p, r.x, cy) && pen::inside(p, r.right(), cy);
            if wrapped {
                let (Some(first), Some(last)) = (cells.first(), cells.last()) else { continue };
                ranges.push((first.pos.clone(), Pos { off: last.end, ..first.pos.clone() }));
                continue;
            }
            for c in cells {
                let (cx, cy) = (c.rect.x + c.rect.w / 2.0, c.rect.y + c.rect.h / 2.0);
                if pen::inside(p, cx, cy) && pen::inside(p, c.rect.x, cy) && pen::inside(p, c.rect.right(), cy) {
                    ranges.push((c.pos.clone(), Pos { off: c.end, ..c.pos.clone() }));
                }
            }
        }
    }
    let a = ranges.iter().map(|(a, _)| a).min()?.clone();
    let b = ranges.iter().map(|(_, b)| b).max()?.clone();
    if a >= b {
        return None;
    }
    // The map must cover the range without gaps, as `crossed` requires for a deletion: inside one
    // paragraph the covered cells run from `a` to `b`; a range that spans paragraphs needs every
    // paragraph in it mapped over its whole selected part — the first paragraph's tail, each
    // intermediate paragraph and the last paragraph's prefix — so a paragraph the map leaves out
    // (a turned line, a capped row, an omitted band) rejects the loop instead of being swept in.
    let mut covered: Vec<(Pos, usize)> = Vec::new();
    for row in &text.rows {
        for c in &row.cells {
            let start = c.pos.clone();
            let end = Pos { off: c.end, ..c.pos.clone() };
            if end <= a || start >= b {
                continue;
            }
            if start < a || end > b {
                return None;
            }
            covered.push((start, c.end));
        }
    }
    if a.story == b.story && a.path == b.path {
        let mut cells: Vec<(usize, usize)> = covered.iter().filter(|(p, _)| p.path == a.path).map(|(p, e)| (p.off, *e)).collect();
        cells.sort_unstable();
        let mut cursor = a.off;
        for (s, e) in cells {
            if s > cursor {
                return None;
            }
            cursor = cursor.max(e);
        }
        if cursor != b.off {
            return None;
        }
    } else {
        // A span of paragraphs needs the document's paragraph list to check the paragraphs
        // between `a` and `b`: a map without it (one paragraph only) cannot vouch for them.
        if text.paragraphs.is_empty() {
            return None;
        }
        for (path, len) in &text.paragraphs {
            if *path < a.path || *path > b.path {
                continue;
            }
            let from = if *path == a.path { a.off } else { 0 };
            let to = if *path == b.path { b.off } else { *len };
            if to <= from {
                continue;
            }
            let mut cells: Vec<(usize, usize)> = covered.iter().filter(|(p, _)| p.path == *path).map(|(p, e)| (p.off, *e)).collect();
            cells.sort_unstable();
            let mut cursor = from;
            for (s, e) in cells {
                if s > cursor {
                    return None;
                }
                cursor = cursor.max(e);
            }
            if cursor < to {
                return None;
            }
        }
    }
    // One logical selection: every mapped non-whitespace character between the first and the
    // last enclosed ones must itself be enclosed; spaces between adjacent words may be skipped.
    for row in &text.rows {
        for c in &row.cells {
            if c.ch.is_whitespace() || c.pos < a || c.pos >= b {
                continue;
            }
            let end = Pos { off: c.end, ..c.pos.clone() };
            if ranges.iter().any(|(ra, rb)| c.pos >= *ra && end <= *rb) {
                continue;
            }
            // Punctuation and other characters between enclosed words may be enclosed without
            // belonging to a word run; one outside the loop still rejects the selection.
            let (cx, cy) = (c.rect.x + c.rect.w / 2.0, c.rect.y + c.rect.h / 2.0);
            if !(pen::inside(p, cx, cy) && pen::inside(p, c.rect.x, cy) && pen::inside(p, c.rect.right(), cy)) {
                return None;
            }
        }
    }
    Some((a, b))
}

/// A split: the position in the middle of a vertical stroke drawn inside one word.
fn split_point(p: &[[f32; 2]], text: &PageText) -> Option<Pos> {
    let (Some(first), Some(last)) = (p.first(), p.last()) else { return None };
    let b = pen::bbox(p);
    let pos = text.hit((first[0] + last[0]) / 2.0, b.y + b.h / 2.0)?;
    if !text.inside_word(&pos) {
        return None;
    }
    let row = text.row_at(&pos)?;
    // The line is about as tall as the stroke, not a stray mark somewhere else.
    if b.h < 0.4 * (row.bottom - row.top) || b.h > 3.0 * (row.bottom - row.top).max(1.0) {
        return None;
    }
    Some(pos)
}

/// A join: the gap between the two words the curve's ends touch.
fn join_gap(p: &[[f32; 2]], text: &PageText) -> Option<(Pos, Pos)> {
    let (Some(first), Some(last)) = (p.first(), p.last()) else { return None };
    let (w0, w1) = (text.word_at_point(*first)?, text.word_at_point(*last)?);
    if w0.0.story != w1.0.story || w0.0.path != w1.0.path || w0.0.off == w1.0.off {
        return None;
    }
    let (a, b) = if w0.1.off <= w1.0.off { (w0.1, w1.0) } else { (w1.1, w0.0) };
    if a.off >= b.off {
        return None;
    }
    // The gap can span rows of the paragraph (a wrap or a manual line break): every mapped
    // character in the whole range must be whitespace, and the map must cover the range without
    // gaps, so a join never deletes text between the words that the curve did not touch.
    let mut covered: Vec<(usize, usize)> = Vec::new();
    for row in &text.rows {
        if row.story != a.story || row.path != a.path {
            continue;
        }
        for c in &row.cells {
            if c.end <= a.off || c.pos.off >= b.off {
                continue;
            }
            if c.pos.off < a.off || c.end > b.off || !c.ch.is_whitespace() {
                return None;
            }
            covered.push((c.pos.off, c.end));
        }
    }
    covered.sort_unstable();
    let mut cursor = a.off;
    for (start, end) in covered {
        if start > cursor {
            return None;
        }
        cursor = cursor.max(end);
    }
    if cursor != b.off {
        return None;
    }
    Some((a, b))
}

/// What the stroke crosses: no character at all, a rejected hit range, or a safe range to delete.
enum Crossed {
    /// The stroke crosses no character: it may be a join.
    None,
    /// The stroke hit characters but the range cannot be deleted safely: the stroke stays ink.
    Rejected,
    /// The contiguous range the stroke crosses.
    Range(Pos, Pos),
}

/// The range of characters the stroke crosses: from the first crossed character to the last.
fn crossed(p: &[[f32; 2]], text: &PageText) -> Crossed {
    let mut hits: Vec<(Pos, usize)> = Vec::new();
    for row in &text.rows {
        for c in &row.cells {
            if c.ch.is_whitespace() || c.rect.w <= 0.0 {
                continue;
            }
            // Inset so a stroke running along a line's edge doesn't count every character.
            let r = c.rect.inset(c.rect.w * 0.1, c.rect.h * 0.25, c.rect.w * 0.1, c.rect.h * 0.25);
            let rect = pen::Rect::new(r.x, r.y, r.w, r.h);
            let hit = p.windows(2).filter_map(|w| Some((w.first()?, w.get(1)?))).any(|(a, b)| pen::seg_hits_rect(*a, *b, rect));
            if hit {
                hits.push((c.pos.clone(), c.end));
            }
        }
    }
    hits.sort_by(|a, b| a.0.cmp(&b.0));
    let Some(first) = hits.first().map(|(p, _)| p.clone()) else { return Crossed::None };
    let Some(last) = hits.last() else { return Crossed::None };
    // The returned range deletes every character between the first and last crossed ones, so
    // all of it must come from the map. The map can be band-limited, capped or leave out turned
    // lines; a range spanning omitted text would delete characters the stroke never crossed.
    // Require one paragraph whose mapped cells contiguously cover the whole range.
    if first.story != last.0.story || first.path != last.0.path {
        return Crossed::Rejected;
    }
    let (from, to) = (first.off, last.1);
    let mut covered: Vec<(usize, usize)> = Vec::new();
    for row in &text.rows {
        if row.story != first.story || row.path != first.path {
            continue;
        }
        for c in &row.cells {
            if c.end <= from || c.pos.off >= to {
                continue;
            }
            if c.pos.off < from || c.end > to {
                return Crossed::Rejected;
            }
            covered.push((c.pos.off, c.end));
        }
    }
    covered.sort_unstable();
    let mut cursor = from;
    for (start, end) in covered {
        if start > cursor {
            return Crossed::Rejected;
        }
        cursor = cursor.max(end);
    }
    if cursor != to {
        return Crossed::Rejected;
    }
    // Don't turn separated marks into one deletion spanning untouched characters. Whitespace
    // stays deletable between crossed characters, but an untouched hidden character (mapped as
    // a zero-width non-space) or any other zero-width object is not.
    for row in &text.rows {
        for c in &row.cells {
            if c.ch.is_whitespace() {
                continue;
            }
            if c.pos >= first && c.pos < last.0 && !hits.iter().any(|(p, end)| *p == c.pos && *end == c.end) {
                return Crossed::Rejected;
            }
        }
    }
    let (a, b) = (first, Pos { off: last.1, ..last.0.clone() });
    if a < b { Crossed::Range(a, b) } else { Crossed::Rejected }
}

/// The gesture `points` makes on the page's text, if it makes one.
pub fn classify(points: &[[f32; 2]], text: &PageText) -> Option<Gesture> {
    let p = pen::clean(points, text.w, text.h);
    if p.len() < 2 {
        return None;
    }
    let b = pen::bbox(&p);
    if b.w.max(b.h) < pen::MIN_GESTURE || pen::path_len(&p) < pen::MIN_GESTURE {
        return None;
    }
    // A loop selects. One drawn around no text is not an edit (it stays ink).
    if pen::loop_shape(&p) {
        return enclosed(&p, text).map(|(a, b)| Gesture::Select { a, b });
    }
    // A caret between words puts the insertion point there.
    if let Some(v) = pen::caret_vertex(&p)
        && let Some(at) = text.hit(v[0], v[1]).filter(|at| text.at_gap(at)).map(|at| text.snap_gap(&at))
    {
        return Some(Gesture::Insert { at });
    }
    // An upright caret is not the insertion caret: keep it ink, never a cross-out.
    if pen::upright_caret(&p) {
        return None;
    }
    // A backwards L moves the text after its top to a new line.
    if let Some(top) = pen::backwards_l(&p)
        && let Some(at) = text.hit(top[0], top[1]).map(|at| text.snap_gap(&at))
    {
        return Some(Gesture::NewLine { at });
    }
    // A vertical line inside one word splits it.
    if pen::vertical(&p)
        && let Some(at) = split_point(&p, text)
    {
        return Some(Gesture::Split { at });
    }
    // Characters the stroke crosses: a join's curve passes between its words, over none of them.
    // A hit range that was rejected for an unsafe deletion is not zero hits: the stroke stays
    // ink instead of falling through to a join that would delete the space between words.
    match crossed(&p, text) {
        Crossed::Rejected => None,
        Crossed::Range(a, b) => Some(Gesture::Delete { a, b }),
        Crossed::None => {
            if pen::curved(&p)
                && let Some((a, b)) = join_gap(&p, text)
            {
                Some(Gesture::Join { a, b })
            } else {
                None
            }
        }
    }
}

/// The text map of `page` as it is laid out: every body line's characters, their boxes and their
/// positions, in the page's order. Turned lines are left out (a gesture there would need the
/// stroke in that line's own frame).
pub fn page_text(s: &Session, layout: &DocLayout, page: usize) -> PageText {
    page_text_in(s, layout, page, None)
}

/// The text map of `page` around the vertical extent `y0..y1` (points), with [`BAND_MARGIN`]
/// either side: the lines a stroke drawn there can reach, and no others. A stroke on a dense page
/// therefore keeps the lines it is drawn on, and the count cap can't push them out of the map.
pub fn page_text_near(s: &Session, layout: &DocLayout, page: usize, y0: f32, y1: f32) -> PageText {
    page_text_in(s, layout, page, Some((y0.min(y1), y0.max(y1))))
}

fn page_text_in(s: &Session, layout: &DocLayout, page: usize, band: Option<(f32, f32)>) -> PageText {
    let pg = layout.pages.get(page);
    let mut text = PageText {
        page,
        w: pg.map_or(1.0, |p| p.w.max(1.0)),
        h: pg.map_or(1.0, |p| p.h.clamp(1.0, 1.0e5)),
        rows: Vec::new(),
        paragraphs: Vec::new(),
    };
    let Some(pg) = pg else { return text };
    let mut cells = 0usize;
    for line in wordcraft_layout::hit::page_lines(pg, StoryRef::Body) {
        if cells >= MAX_CELLS {
            break;
        }
        if let Some((y0, y1)) = band
            && (line.bottom < y0 - BAND_MARGIN || line.top > y1 + BAND_MARGIN)
        {
            continue;
        }
        let Some(para) = s.doc.para(line.story, line.path) else { continue };
        let carets = line.para.line_carets(line.li);
        let mut row = RowBox { story: line.story, path: line.path.clone(), top: line.top, bottom: line.bottom, cells: Vec::new() };
        for pair in carets.windows(2) {
            if cells >= MAX_CELLS || row.cells.len() >= MAX_ROW_CELLS {
                break;
            }
            let (Some((off, Some(x))), Some((next, Some(nx)))) = (pair.first(), pair.get(1)) else { continue };
            if *next <= *off {
                continue;
            }
            let Some(seg) = para.text.get(*off..*next) else { continue };
            let Some(ch) = seg.chars().next() else { continue };
            // The hit box is the visual extent of the character's clusters, not the two caret
            // positions: at a direction change the next logical caret can sit at the far edge of
            // the facing run and make this character overlap it. Caret coordinates stay separate
            // for point gestures.
            let mut lo = f32::INFINITY;
            let mut hi = f32::NEG_INFINITY;
            for (a, b) in line.para.x_spans(line.li, *off, *next) {
                lo = lo.min(a.min(b));
                hi = hi.max(a.max(b));
            }
            let (left, right) = if lo <= hi { (lo, hi) } else { (*x, *x) };
            let rect = Rect::new(line.x + left, line.top, (right - left).max(0.0), (line.bottom - line.top).max(1.0));
            row.cells.push(CharBox {
                pos: Pos { story: line.story, path: line.path.clone(), off: *off },
                end: *next,
                rect,
                start_x: line.x + *x,
                end_x: line.x + *nx,
                ch,
            });
            cells += 1;
        }
        // A wrapped line intentionally has no keyboard caret stop after its last grapheme
        // (`line_offsets` leaves the line's end off), so the caret pairs above leave it unmapped.
        // Still map that final visible grapheme for strike-through hit testing: it runs from the
        // line's last caret offset (the grapheme's start) to the end of the line's last cluster,
        // and stays on this line — the line breaker refuses to break after a joined cluster, so a
        // grapheme never runs on into the next line's clusters.
        if row.cells.len() < MAX_ROW_CELLS
            && cells < MAX_CELLS
            && let Some(placed_line) = line.para.lines.get(line.li)
            && placed_line.end == wordcraft_layout::LineEnd::Wrap
            && placed_line.c1 > placed_line.c0
            && let Some(last_idx) = placed_line.c1.checked_sub(1)
            && let Some(last_cluster) = line.para.clusters.get(last_idx)
            && let Some(gstart) = carets.last().map(|(off, _)| *off)
            && last_cluster.end > gstart
            && let Some(seg) = para.text.get(gstart..last_cluster.end)
            && let Some(ch) = seg.chars().next()
            && let Some((left, right)) = line.para.x_spans(line.li, gstart, last_cluster.end).first().copied()
        {
            let rect = Rect::new(line.x + left.min(right), line.top, (right - left).abs(), (line.bottom - line.top).max(1.0));
            if !row.cells.iter().any(|c| c.pos.off == gstart) {
                let start_x = line.para.x_of(line.li, gstart).map(|x| x + line.x).unwrap_or(line.x + left);
                let end_x = line.x + if (start_x - (line.x + left)).abs() < (start_x - (line.x + right)).abs() { right } else { left };
                row.cells.push(CharBox {
                    pos: Pos { story: line.story, path: line.path.clone(), off: gstart },
                    end: last_cluster.end,
                    rect,
                    start_x,
                    end_x,
                    ch,
                });
                cells += 1;
            }
        }
        // A line ending in a manual line, page or column break also has no caret stop after the
        // break character (`line_offsets` leaves the line end off), so map the break itself as a
        // cell: a join or deletion gap spanning two rows of the paragraph is then covered.
        if row.cells.len() < MAX_ROW_CELLS
            && cells < MAX_CELLS
            && let Some(placed_line) = line.para.lines.get(line.li)
            && matches!(
                placed_line.end,
                wordcraft_layout::LineEnd::LineBreak | wordcraft_layout::LineEnd::PageBreak | wordcraft_layout::LineEnd::ColumnBreak
            )
            && placed_line.c1 > placed_line.c0
            && let Some(last_idx) = placed_line.c1.checked_sub(1)
            && let Some(last_cluster) = line.para.clusters.get(last_idx)
            && let Some(gstart) = carets.last().map(|(off, _)| *off)
            && last_cluster.end > gstart
            && let Some(seg) = para.text.get(gstart..last_cluster.end)
            && let Some(ch) = seg.chars().next()
            && !row.cells.iter().any(|c| c.pos.off == gstart)
        {
            let x = line.para.x_of(line.li, gstart).map(|x| x + line.x).unwrap_or(line.right);
            let right = line.para.x_of(line.li, last_cluster.end).map(|x| x + line.x).unwrap_or(x);
            row.cells.push(CharBox {
                pos: Pos { story: line.story, path: line.path.clone(), off: gstart },
                end: last_cluster.end,
                rect: Rect::new(x.min(right), line.top, (right - x).abs(), (line.bottom - line.top).max(1.0)),
                start_x: x,
                end_x: right,
                ch,
            });
            cells += 1;
        }
        if !row.cells.is_empty() {
            text.rows.push(row);
        }
    }
    // Only a map holding more than one paragraph can take a selection that spans paragraphs, and
    // only that needs the document's paragraph list: a stroke over one paragraph (a live preview
    // on every frame) does not walk the document. The list is the interval between the first and
    // the last mapped paragraph, not every paragraph of the body.
    let first = text.rows.iter().map(|r| r.path.clone()).min();
    let last = text.rows.iter().map(|r| r.path.clone()).max();
    if let (Some(from), Some(to)) = (first, last)
        && from != to
    {
        let a = Pos { story: StoryRef::Body, path: from, off: 0 };
        let b = Pos { story: StoryRef::Body, path: to, off: usize::MAX };
        text.paragraphs =
            s.doc.paths_between(&a, &b).into_iter().filter_map(|path| s.doc.para(StoryRef::Body, &path).map(|p| (path, p.text.len()))).collect();
    }
    text
}

/// The text map a stroke is recognised against: only the lines its vertical extent can reach
/// (see [`page_text_near`]), or the whole page when no point is finite (nothing can be read from
/// it). The live preview and the command both use this, so what the stroke shows is what it does.
fn text_for_stroke(s: &Session, layout: &DocLayout, page: usize, points: &[[f32; 2]]) -> PageText {
    let h = layout.pages.get(page).map_or(1.0, |p| p.h);
    match pen::vertical_extent(points, h) {
        Some((y0, y1)) => page_text_near(s, layout, page, y0, y1),
        None => page_text(s, layout, page),
    }
}

/// Recognise the gesture a stroke being drawn makes, for live feedback. `None` while the stroke
/// is too small or makes none: the caller draws it as ink on release. Only the lines the stroke
/// can reach are mapped, so a dense page costs what the stroke meets, not the whole page.
pub fn preview(s: &Session, layout: &DocLayout, page: usize, points: &[[f32; 2]]) -> Option<Gesture> {
    let h = layout.pages.get(page).map_or(1.0, |p| p.h);
    pen::vertical_extent(points, h)?;
    let text = text_for_stroke(s, layout, page, points);
    classify(points, &text)
}

/// A gesture that puts the selection somewhere else leaves the formatting that was waiting for the
/// next typed text behind, like ordinary caret movement: the next text takes the formatting of
/// where it lands, not the one the user set before the stroke. The column the caret remembers for
/// a vertical move goes with it, as `caret.set` does.
fn move_selection(s: &mut Session, sel: Selection) {
    s.goal_x = None;
    s.pending = None;
    s.sel = sel;
}

/// `draw.actionPenStroke`: classify the stroke and carry the gesture out through the ordinary
/// edit, selection and revision paths (one undo step for the command). A stroke that makes no
/// gesture is drawn as ink with `draw.stroke`, exactly as a pen would.
pub(super) fn perform(s: &mut Session, v: &Value) -> CmdResult {
    let (page, layout) = super::page_param(s, v)?;
    let pg = layout.pages.get(page).ok_or_else(|| CmdError::Params(format!("no page {page}")))?;
    let (pw, ph) = (pg.w.max(1.0), pg.h.clamp(1.0, 1.0e5));
    let pts = super::points_param(v, MAX_GESTURE_POINTS.saturating_mul(8), pw, ph)?;
    let text = text_for_stroke(s, &layout, page, &pts);
    let Some(gesture) = classify(&pts, &text) else {
        // Unrecognised (or too small): it stays ink. One undo step with the rest of the stroke.
        // Store the validated points; a long stroke is resampled down to the ink limit with its
        // endpoint kept, while a short one passes as validated (malformed raw entries dropped).
        let mut ink = v.clone();
        if let Some(o) = ink.as_object_mut() {
            let stored_pts = if pts.len() > MAX_POINTS { pen::sample(&pts, MAX_POINTS) } else { pts.clone() };
            let stored: Vec<Value> = stored_pts.into_iter().map(|[x, y]| json!([x, y])).collect();
            o.insert("points".into(), Value::Array(stored));
        }
        let mut out = super::stroke_ink_only(s, &ink)?;
        if let Some(o) = out.as_object_mut() {
            o.insert("gesture".into(), Value::from("ink"));
        }
        return Ok(out);
    };
    // A backwards L inside a control that refuses a paragraph break reports the refusal before
    // leaving an equation session or moving the selection.
    if let Gesture::NewLine { at } = &gesture
        && crate::cmd::controls::refuses_paragraph_at(s, at)
    {
        return Err(CmdError::Disabled("a paragraph break is not allowed in this control".into()));
    }
    s.leave_math();
    let name = gesture.name();
    match gesture {
        Gesture::Select { a, b } => {
            move_selection(s, Selection { anchor: a.clone(), focus: b.clone() });
            s.selection_only_edit = true;
            let mut out = sel_result(s)?;
            out["gesture"] = Value::from("select");
            Ok(out)
        }
        // Deleting and joining both remove a range: the engine's delete path records it as a
        // tracked revision, keeps runs and fields around it, and leaves one undo step.
        Gesture::Delete { a, b } | Gesture::Join { a, b } => {
            let (a, b) = if a <= b { (a, b) } else { (b, a) };
            move_selection(s, Selection { anchor: a.clone(), focus: b.clone() });
            let at = delete_selection(s)?;
            Ok(json!({"gesture": name, "anchor": pos_json(&a), "focus": pos_json(&b), "at": pos_json(&at)}))
        }
        // A split puts a space in the word, through the typing path (tracked when Track Changes
        // is on, and content controls and fields are respected).
        Gesture::Split { at } => {
            move_selection(s, Selection::caret(at.clone()));
            type_text(s, " ")?;
            let mut out = sel_result(s)?;
            out["gesture"] = Value::from("split");
            out["at"] = pos_json(&at);
            Ok(out)
        }
        // The caret gesture puts the insertion point down. `text` (a script's, or a recogniser's
        // seam) types the words in the same undo step; otherwise the app's ordinary typing path
        // (keyboard and IME, `text.insert`) does.
        Gesture::Insert { at } => {
            move_selection(s, Selection::caret(at.clone()));
            if let Some(t) = p::str(v, "text").filter(|t| !t.is_empty()) {
                type_text(s, t)?;
            } else {
                s.selection_only_edit = true;
            }
            let mut out = sel_result(s)?;
            out["gesture"] = Value::from("insert");
            out["at"] = pos_json(&at);
            Ok(out)
        }
        // A backwards L splits the paragraph at the point: the text after it starts a new line.
        // Enter's content-control rules apply to the resolved target: a one-line text control,
        // check box or list takes no paragraph break, and a locked control refuses the edit.
        // `split_para` enforces neither, so check them here before splitting.
        Gesture::NewLine { at } => {
            move_selection(s, Selection::caret(at.clone()));
            crate::cmd::controls::prepare_edit(s)?;
            let at = delete_selection(s)?;
            let new = split_para(s, &at)?;
            s.sel = Selection::caret(new.clone());
            let mut out = sel_result(s)?;
            out["gesture"] = Value::from("newLine");
            out["at"] = pos_json(&at);
            out["lineStart"] = pos_json(&new);
            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page with lines of text in a fixed-width test face: each character 10 pt wide.
    fn page(lines: &[&str]) -> PageText {
        let mut rows = Vec::new();
        let path = Path::top(0);
        for (li, line) in lines.iter().enumerate() {
            let (x0, top) = (100.0f32, 100.0 + li as f32 * 20.0);
            let mut cells = Vec::new();
            for (i, ch) in line.char_indices() {
                let x = x0 + (i / ch.len_utf8().max(1)) as f32 * 10.0;
                cells.push(CharBox {
                    pos: Pos { story: StoryRef::Body, path: path.clone(), off: i },
                    end: i + ch.len_utf8(),
                    rect: Rect::new(x, top, 10.0, 12.0),
                    start_x: x,
                    end_x: x + 10.0,
                    ch,
                });
            }
            rows.push(RowBox { story: StoryRef::Body, path: path.clone(), top, bottom: top + 12.0, cells });
        }
        PageText { page: 0, w: 600.0, h: 800.0, rows, paragraphs: vec![(Path::top(0), lines.iter().map(|l| l.len()).sum())] }
    }

    /// A vertical stroke at page x from y0 to y1, sampled.
    fn down(x: f32, y0: f32, y1: f32) -> Vec<[f32; 2]> {
        (0..=10).map(|i| [x, y0 + (y1 - y0) * i as f32 / 10.0]).collect()
    }

    /// A horizontal stroke at page y from x0 to x1.
    fn across(x0: f32, x1: f32, y: f32) -> Vec<[f32; 2]> {
        (0..=10).map(|i| [x0 + (x1 - x0) * i as f32 / 10.0, y]).collect()
    }

    /// An ellipse around a box.
    fn loop_around(r: Rect) -> Vec<[f32; 2]> {
        (0..=32)
            .map(|i| {
                let t = i as f32 / 32.0 * std::f32::consts::TAU;
                [r.x + r.w / 2.0 + (r.w / 2.0 + 5.0) * t.cos(), r.y + r.h / 2.0 + (r.h / 2.0 + 5.0) * t.sin()]
            })
            .collect()
    }

    #[test]
    fn a_loop_selects_the_words_it_encloses() {
        let text = page(&["alpha beta gamma"]);
        let g = classify(&loop_around(Rect::new(100.0, 100.0, 50.0, 12.0)), &text);
        assert_eq!(g.as_ref().map(|g| g.name()), Some("select"));
        let Some(Gesture::Select { a, b }) = g else { panic!() };
        assert_eq!((a.off, b.off), (0, 5), "the word alpha");
    }

    #[test]
    fn a_loop_around_two_words_selects_both_and_one_around_nothing_does_nothing() {
        let text = page(&["alpha beta gamma"]);
        let Some(Gesture::Select { a, b }) = classify(&loop_around(Rect::new(100.0, 100.0, 100.0, 12.0)), &text) else { panic!() };
        assert_eq!((a.off, b.off), (0, 10), "alpha beta");
        assert_eq!(classify(&loop_around(Rect::new(400.0, 400.0, 40.0, 12.0)), &text), None);
    }

    #[test]
    fn a_line_a_diagonal_and_a_squiggle_through_text_delete_the_crossed_range() {
        let text = page(&["alpha beta gamma"]);
        let Some(Gesture::Delete { a, b }) = classify(&across(105.0, 200.0, 106.0), &text) else { panic!("line") };
        assert!(a.off <= 1 && b.off >= 9, "{a:?} {b:?}");
        let diagonal: Vec<[f32; 2]> = (0..=10).map(|i| [105.0 + i as f32 * 9.0, 101.0 + i as f32]).collect();
        assert_eq!(classify(&diagonal, &text).map(|g| g.name()), Some("delete"));
        let squiggle: Vec<[f32; 2]> = (0..=40).map(|i| [105.0 + i as f32 * 2.5, 106.0 + (i as f32 * 0.9).sin() * 3.0]).collect();
        assert_eq!(classify(&squiggle, &text).map(|g| g.name()), Some("delete"));
    }

    #[test]
    fn a_curve_touching_two_words_joins_them() {
        let text = page(&["alpha beta gamma"]);
        // From the middle of "alpha" (x 105) down, along, and up to the middle of "beta" (x 165).
        let mut pts: Vec<[f32; 2]> = Vec::new();
        for i in 0..=20 {
            let t = i as f32 / 20.0;
            let x = 105.0 + 60.0 * t;
            pts.push([x, 120.0 + (t * std::f32::consts::PI).sin() * 14.0]);
        }
        let Some(Gesture::Join { a, b }) = classify(&pts, &text) else { panic!("join: {pts:?}") };
        assert_eq!((a.off, b.off), (5, 6), "the space between alpha and beta");
    }

    #[test]
    fn a_vertical_line_inside_a_word_splits_it() {
        let text = page(&["alpha beta"]);
        let Some(Gesture::Split { at }) = classify(&down(126.0, 99.0, 113.0), &text) else { panic!("split") };
        assert_eq!(at.off, 3, "inside alpha");
    }

    #[test]
    fn a_caret_between_words_puts_the_insertion_point_there() {
        let text = page(&["alpha beta"]);
        // Drawn from the left tip down to the vertex and up to the right tip, like a person.
        let caret: Vec<[f32; 2]> = (0..=10)
            .map(|i| {
                let t = i as f32 / 10.0;
                [140.0 + 10.0 * t, 101.0 + 17.0 * t]
            })
            .chain((1..=10).map(|i| {
                let t = i as f32 / 10.0;
                [150.0 + 10.0 * t, 118.0 - 17.0 * t]
            }))
            .collect();
        let Some(Gesture::Insert { at }) = classify(&caret, &text) else { panic!("caret") };
        assert_eq!(at.off, 6, "before beta: past the gap's space");
    }

    #[test]
    fn a_backwards_l_moves_the_following_text_to_a_new_line() {
        let text = page(&["alpha beta"]);
        let mut l = down(150.0, 96.0, 120.0);
        let left = across(150.0, 120.0, 120.0);
        l.extend(left.into_iter().skip(1));
        let Some(Gesture::NewLine { at }) = classify(&l, &text) else { panic!("backwards L") };
        assert_eq!(at.off, 6);
    }

    #[test]
    fn a_stroke_drawn_out_and_back_over_text_crosses_it_out_instead_of_looping() {
        let text = page(&["alpha beta"]);
        // Out along the line and back a couple of points lower: a cross-out, not a loop.
        let mut out_and_back = across(105.0, 190.0, 106.0);
        out_and_back.extend(across(190.0, 105.0, 108.0).into_iter().skip(1));
        assert_eq!(classify(&out_and_back, &text).map(|g| g.name()), Some("delete"));
        // Retraced exactly, with no height at all, it is the same cross-out.
        let mut retraced = across(105.0, 190.0, 106.0);
        retraced.extend(across(190.0, 105.0, 106.0).into_iter().skip(1));
        assert_eq!(classify(&retraced, &text).map(|g| g.name()), Some("delete"));
    }

    #[test]
    fn a_long_thin_loop_around_a_whole_line_still_selects_it() {
        let text = page(&["alpha beta gamma"]);
        let g = classify(&loop_around(Rect::new(100.0, 100.0, 160.0, 12.0)), &text);
        assert_eq!(g.as_ref().map(|g| g.name()), Some("select"));
        let Some(Gesture::Select { a, b }) = g else { panic!() };
        assert_eq!((a.off, b.off), (0, 16), "the whole line");
    }

    #[test]
    fn a_backwards_l_is_read_however_its_arm_slopes_or_which_way_it_is_drawn() {
        let text = page(&["alpha beta"]);
        // Down, then left with the leftward arm sloping down a little.
        let mut sloping = down(150.0, 96.0, 120.0);
        sloping.extend((1..=10).map(|i| [150.0 - 3.0 * i as f32, 120.0 + 0.4 * i as f32]));
        let Some(Gesture::NewLine { at }) = classify(&sloping, &text) else { panic!("sloping backwards L") };
        assert_eq!(at.off, 6);
        // The same shape drawn the other way round: from the left end, to the corner, up.
        let mut reversed = across(120.0, 150.0, 120.0);
        reversed.extend(down(150.0, 120.0, 96.0).into_iter().skip(1));
        let Some(Gesture::NewLine { at }) = classify(&reversed, &text) else { panic!("reversed backwards L") };
        assert_eq!(at.off, 6);
    }

    #[test]
    fn tiny_ambiguous_non_finite_and_huge_strokes_never_edit_and_never_panic() {
        let text = page(&["alpha beta"]);
        // Too small.
        assert_eq!(classify(&[[104.0, 106.0], [105.0, 106.0]], &text), None);
        assert_eq!(classify(&[], &text), None);
        // Away from any text.
        assert_eq!(classify(&across(300.0, 400.0, 300.0), &text), None);
        // Non-finite points are dropped; all of them leaves nothing to classify.
        assert_eq!(classify(&[[f32::NAN, 1.0], [f32::INFINITY, 2.0]], &text), None);
        // Huge and long input is clamped and sampled, not walked whole.
        let huge: Vec<[f32; 2]> = (0..100_000).map(|i| [(i % 1000) as f32 * 1.0e6, (i % 300) as f32]).collect();
        let _ = classify(&huge, &text);
        // A vertical line outside the word is not a split (it is a cross-out of nothing here).
        assert_eq!(classify(&down(390.0, 100.0, 112.0), &text), None);
        // A caret drawn inside a word is not an insertion point.
        let caret =
            vec![[130.0, 118.0], [125.0, 111.0], [120.0, 101.0], [125.0, 108.0], [130.0, 116.0], [135.0, 108.0], [140.0, 101.0], [135.0, 111.0]];
        assert_ne!(classify(&caret, &text).map(|g| g.name()), Some("insert"));
    }

    #[test]
    fn enclosed_text_without_spaces_selects_the_characters_covered() {
        let text = page(&["这是一个很长的句子没有空格"]);
        let g = classify(&loop_around(Rect::new(120.0, 100.0, 30.0, 12.0)), &text);
        let Some(Gesture::Select { a, b }) = g else { panic!() };
        assert!(a.off > 0 && b.off < text.rows[0].cells.last().map_or(0, |c| c.end), "a few characters: {a:?} {b:?}");
    }

    #[test]
    fn a_cross_out_spanning_text_missing_from_the_map_stays_ink() {
        // A band-limited, capped or turned-line map can leave characters out between two
        // crossed lines. The stroke crosses every mapped character on both rows; the range
        // between them holds characters the map omits, so it must not become a deletion.
        let mut text = page(&["alpha", "beta"]);
        let second = text.rows.get_mut(1).expect("a second row");
        for c in &mut second.cells {
            c.pos.off += 12;
            c.end += 12;
        }
        let mut stroke = across(100.0, 150.0, 106.0);
        stroke.extend(across(150.0, 100.0, 126.0));
        assert!(matches!(crossed(&stroke, &text), Crossed::Rejected), "text 5..12 is not in the map and must not be deleted");
        // The same two rows with contiguous offsets cover the range: the cross-out deletes it.
        for c in &mut text.rows[1].cells {
            c.pos.off -= 7;
            c.end -= 7;
        }
        assert!(matches!(crossed(&stroke, &text), Crossed::Range(a, b) if a.off == 0 && b.off == 9));
    }

    #[test]
    fn a_rejected_cross_out_does_not_fall_through_to_a_join() {
        // A curve crossing the first "a" and the "b" of "alpha beta" hits two separated
        // letters. The deletion range is rejected (the letters between are untouched), and
        // the rejected stroke must stay ink rather than be re-read as a join deleting the gap.
        let text = page(&["alpha beta"]);
        let stroke = vec![[105.0, 106.0], [135.0, 135.0], [165.0, 106.0]];
        assert_eq!(classify(&stroke, &text).map(|g| g.name()), None, "the ambiguous stroke stays ink");
    }

    #[test]
    fn an_upright_caret_is_ink_not_a_cross_out() {
        let text = page(&["alpha beta"]);
        let upright: Vec<[f32; 2]> = (0..=10)
            .map(|i| {
                let t = i as f32 / 10.0;
                [139.0 + 16.0 * t, 117.0 - 14.0 * t]
            })
            .chain((1..=10).map(|i| {
                let t = i as f32 / 10.0;
                [155.0 + 16.0 * t, 103.0 + 14.0 * t]
            }))
            .collect();
        assert_eq!(classify(&upright, &text).map(|g| g.name()), None, "an upright caret stays ink: {upright:?}");
    }

    #[test]
    fn a_loop_that_misses_a_paragraph_does_not_select_across_it() {
        let mut text = page(&["aa", "bb", "cc"]);
        for (i, row) in text.rows.iter_mut().enumerate() {
            let path = Path::top(i);
            row.path = path.clone();
            for c in &mut row.cells {
                c.pos.path = path.clone();
            }
        }
        // Each row is its own two-byte paragraph now.
        text.paragraphs = vec![(Path::top(0), 2), (Path::top(1), 2), (Path::top(2), 2)];
        let poly = vec![[85.0, 90.0], [135.0, 90.0], [135.0, 160.0], [85.0, 160.0]];
        // The middle paragraph is enclosed too: all three are covered and mapped, so it selects.
        let Some((a, b)) = enclosed(&poly, &text) else { panic!("three enclosed mapped paragraphs select") };
        assert_eq!((a.path.clone(), b.path.clone()), (Path::top(0), Path::top(2)));
        for c in &mut text.rows[1].cells {
            c.rect.x += 200.0;
        }
        assert_eq!(enclosed(&poly, &text), None, "the missed paragraph is not swept into the selection");
        let contiguous = page(&["alpha beta"]);
        let poly = vec![[90.0, 90.0], [230.0, 90.0], [230.0, 130.0], [90.0, 130.0]];
        let Some((a, b)) = enclosed(&poly, &contiguous) else { panic!("contiguous words still select") };
        assert_eq!((a.off, b.off), (0, 10));
    }

    #[test]
    fn a_loop_rejects_a_selection_whose_map_has_a_gap() {
        let mut text = page(&["alpha"]);
        text.rows[0].cells.remove(2);
        let g = classify(&loop_around(Rect::new(95.0, 95.0, 60.0, 22.0)), &text);
        assert_ne!(g.map(|g| g.name()), Some("select"), "a byte range the map does not cover is not selected");
    }

    #[test]
    fn a_loop_selects_enclosed_punctuation_between_words() {
        let text = page(&["hello, world"]);
        let Some(Gesture::Select { a, b }) = classify(&loop_around(Rect::new(95.0, 95.0, 130.0, 22.0)), &text) else {
            panic!("the comma is enclosed between the words")
        };
        assert_eq!((a.off, b.off), (0, 12), "the whole phrase, comma included");
    }

    #[test]
    fn a_loop_uses_the_visual_box_of_a_mixed_direction_word() {
        let mut text = page(&["abגד"]);
        // The Hebrew letters are laid out right to left inside the Latin word run.
        text.rows[0].cells[2].rect.x = 140.0;
        text.rows[0].cells[3].rect.x = 130.0;
        // A loop that covers the first and last logical cells' union but not ג (x 140..150)
        // must not take the whole-word shortcut that would select the omitted glyph too.
        let g = classify(&loop_around(Rect::new(95.0, 95.0, 45.0, 22.0)), &text);
        assert_ne!(g.map(|g| g.name()), Some("select"), "the omitted visual extreme keeps the stroke out of a whole-word selection");
    }

    /// Two paragraphs on one page: `first` in block 0, `second` in block 1.
    fn two_paragraphs(first: &str, second: &str) -> PageText {
        fn row(block: usize, top: f32, text: &str) -> RowBox {
            let path = Path::top(block);
            let mut cells = Vec::new();
            for (i, ch) in text.char_indices() {
                let x = 100.0 + (i / ch.len_utf8().max(1)) as f32 * 10.0;
                cells.push(CharBox {
                    pos: Pos { story: StoryRef::Body, path: path.clone(), off: i },
                    end: i + ch.len_utf8(),
                    rect: Rect::new(x, top, 10.0, 12.0),
                    start_x: x,
                    end_x: x + 10.0,
                    ch,
                });
            }
            RowBox { story: StoryRef::Body, path, top, bottom: top + 12.0, cells }
        }
        PageText {
            page: 0,
            w: 6200.0,
            h: 800.0,
            rows: vec![row(0, 100.0, first), row(1, 120.0, second)],
            paragraphs: vec![(Path::top(0), first.len()), (Path::top(1), second.len())],
        }
    }

    /// A closed rectangular loop around both rows' text.
    fn around_both() -> Vec<[f32; 2]> {
        vec![[50.0, 90.0], [6200.0, 90.0], [6200.0, 140.0], [50.0, 140.0], [50.0, 90.0]]
    }

    #[test]
    fn a_loop_spanning_paragraphs_is_rejected_when_a_row_hit_the_cell_cap() {
        // A row cut short at MAX_ROW_CELLS leaves characters the map does not hold inside a
        // selection that spans paragraphs: the loop is not taken as a selection.
        let long: String = "x".repeat(MAX_ROW_CELLS + 100);
        let mut capped = two_paragraphs(&long, "second");
        capped.rows[0].cells.truncate(MAX_ROW_CELLS);
        assert!(enclosed(&around_both(), &capped).is_none(), "a capped cross-paragraph loop is not a selection");
        // The same loop across two fully mapped paragraphs still selects.
        let full = two_paragraphs("alpha", "second");
        let (a, b) = enclosed(&around_both(), &full).expect("both words are enclosed");
        assert_eq!((a.path.clone(), a.off), (Path::top(0), 0));
        assert_eq!((b.path.clone(), b.off), (Path::top(1), 6));
    }

    #[test]
    fn a_loop_spanning_an_unmapped_paragraph_is_rejected() {
        // Three paragraphs; the middle one has no row in the map (a turned line, an omitted
        // band). A loop around the first and the last must not sweep the unseen one in.
        let mut text = two_paragraphs("alpha", "gamma");
        text.rows[1].path = Path::top(2);
        for c in &mut text.rows[1].cells {
            c.pos.path = Path::top(2);
        }
        text.paragraphs = vec![(Path::top(0), 5), (Path::top(1), 5), (Path::top(2), 5)];
        assert!(enclosed(&around_both(), &text).is_none(), "the paragraph the map leaves out rejects the selection");
        // Two adjacent mapped paragraphs still select.
        assert!(enclosed(&around_both(), &two_paragraphs("alpha", "gamma")).is_some(), "the mapped paragraphs select");
    }
}
