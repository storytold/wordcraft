//! Draw › Pens › Action Pen: the natural gestures a stroke makes on the text, as observed in
//! Word ("Edit your document with natural gestures"): a loop selects the words it encloses; a
//! line, diagonal or squiggle through text deletes the characters it crosses; a curve touching
//! two words joins them; a vertical line inside a word splits it; a caret between words puts the
//! insertion point there; a backwards L moves the text after the point to a new line.
//!
//! The recogniser is geometry only: pure functions over the stroke's page points and a
//! [`PageText`] (each line's characters on the page, built from the layout by [`page_text`]).
//! It never touches the document. Unrecognised or too-small strokes stay ink, which the caller
//! draws with `draw.stroke`. Every point list and coordinate is bounded before any work, so a
//! hostile command can't make recognition expensive or panic.
//!
//! Nothing here needs a model or the network: when a caret gesture has put the insertion point
//! down, the words are typed through the ordinary `text.insert` path (or the recogniser seam's
//! `text` parameter), which is what the app's keyboard and IME already use.

use serde_json::{Value, json};
use wordcraft_doc::freeform::MAX_POINTS;
use wordcraft_doc::{Path, Pos, StoryRef};
use wordcraft_geom::Rect;
use wordcraft_layout::DocLayout;

use crate::cmd::{delete_selection, pos_json, sel_result, split_para, type_text};
use crate::{CmdError, CmdResult, Selection, Session, p};

/// Most points a gesture is classified from (a longer stroke is sampled evenly).
pub const MAX_GESTURE_POINTS: usize = 2_048;
/// Most characters one page's text map keeps, and one line's, so recognition stays bounded.
const MAX_CELLS: usize = 4_000;
const MAX_ROW_CELLS: usize = 600;
/// Largest stroke coordinate kept, points.
const MAX_COORD: f32 = 1.0e5;
/// Smallest stroke (its longer side, points) that can be a gesture at all: a tap or tick stays ink.
const MIN_GESTURE: f32 = 8.0;
/// Smallest loop's longer side, points.
const MIN_LOOP: f32 = 16.0;
/// Longest a stroke may be compared with the chord between its ends before it is not a line.
const LINE_RATIO: f32 = 1.12;
/// Points either side of a stroke's vertical extent whose lines still join its map: a stroke on
/// a line's edge, or just above its text, meets that line.
const BAND_MARGIN: f32 = 8.0;
/// Points either side of a line's band and horizontal bounds a point may sit in and still meet
/// that line: a caret drawn just past its text is that line's, one drawn in the margin, between
/// columns or far below every line meets nothing.
const HIT_MARGIN: f32 = 8.0;
/// How far apart (points, as a share of the stroke's size, within fixed bounds) the way out and
/// the way back may be and still be the same ground: a cross-out drawn back over itself overlaps
/// itself within a few points, where a loop's two legs are a line of text apart at least.
const RETRACE_RATIO: f32 = 0.05;
const RETRACE_MIN: f32 = 2.0;
const RETRACE_MAX: f32 = 8.0;
/// Most points sampled from each leg of a stroke when checking whether it retraces itself.
const RETRACE_SAMPLES: usize = 48;

/// A gesture recognised in a stroke.
#[derive(Clone, Debug, PartialEq)]
pub enum Gesture {
    /// Select the words the loop encloses.
    Select { a: Pos, b: Pos },
    /// Delete the characters the stroke crosses: one range per run of them, so a stroke through
    /// separate places never takes the untouched text between them.
    Delete { ranges: Vec<(Pos, Pos)> },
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
    /// The gesture's exact target positions as JSON: a recorded stroke carries this so playback
    /// acts only on the same text range it was drawn against.
    pub fn target_json(&self) -> Value {
        let pos = |p: &Pos| serde_json::to_value(p).unwrap_or(Value::Null);
        match self {
            Gesture::Select { a, b } => json!({"select": [pos(a), pos(b)]}),
            Gesture::Delete { ranges } => json!({"delete": ranges.iter().map(|(a, b)| json!([pos(a), pos(b)])).collect::<Vec<_>>()}),
            Gesture::Join { a, b } => json!({"join": [pos(a), pos(b)]}),
            Gesture::Split { at } => json!({"split": pos(at)}),
            Gesture::Insert { at } => json!({"insert": pos(at)}),
            Gesture::NewLine { at } => json!({"newLine": pos(at)}),
        }
    }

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

    /// Every range it covers, for a highlight while the stroke is drawn: each run of a cross-out
    /// on its own, so the untouched text between two runs is never highlighted, and the one range
    /// of a selection or a join. Empty for a point gesture.
    pub fn ranges(&self) -> Vec<(&Pos, &Pos)> {
        match self {
            Gesture::Select { a, b } | Gesture::Join { a, b } => vec![(a, b)],
            Gesture::Delete { ranges } => ranges.iter().map(|(a, b)| (a, b)).collect(),
            _ => Vec::new(),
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
    /// Its box on the page, points: the two caret edges, left first, for shape tests.
    pub rect: Rect,
    /// The x of the caret at `pos` and of the caret at `end`, each with the offset it belongs to:
    /// the logical order, which in right-to-left text runs opposite to the `rect`'s.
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
    /// The line's horizontal bounds on the page, points: where its column and indent put it, so
    /// a point in the margin or in another column meets no line here.
    pub left: f32,
    pub right: f32,
    /// Its characters, in the paragraph's order.
    pub cells: Vec<CharBox>,
    /// Whether the cell budget stopped this row before its text ended: `cells` maps only a
    /// prefix of the line, so a point past the retained cells would resolve into unmapped text.
    pub truncated: bool,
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
            if let (Some(first), Some(last)) = (self.cells.get(start), self.cells.get(end.saturating_sub(1))) {
                out.push((start, end, first.rect.union(&last.rect)));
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

    /// The position under page x `x`: the nearest caret edge of any of its characters, each
    /// caret with the x it was laid out at (in right-to-left text the logical start sits on the
    /// glyph's right, where the sorted `rect` would name `end`).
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
}

impl PageText {
    /// The position nearest page point (x, y): the line whose band and horizontal bounds both
    /// reach it, then its nearest caret edge. Lines in different columns share a y, and a point
    /// no line reaches — in the margin, between columns, below every line — meets nothing, so a
    /// gesture drawn there edits nothing.
    pub fn hit(&self, x: f32, y: f32) -> Option<Pos> {
        let reach = |r: &RowBox| {
            let v = band_distance(y, r);
            let h = if x < r.left {
                r.left - x
            } else if x > r.right {
                x - r.right
            } else {
                0.0
            };
            (v, h)
        };
        let row = self
            .rows
            .iter()
            .filter(|r| !r.cells.is_empty())
            .filter(|r| {
                let (v, h) = reach(r);
                v <= HIT_MARGIN && h <= HIT_MARGIN
            })
            .min_by(|a, b| reach(a).0.total_cmp(&reach(b).0).then(reach(a).1.total_cmp(&reach(b).1)))?;
        // A row cut short by the cell budget maps only its retained prefix: a point over the
        // omitted text would snap to the last retained caret, so it meets nothing instead.
        if row.truncated {
            let (left, right) = row.cells.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(l, r), c| (l.min(c.rect.x), r.max(c.rect.right())));
            if x < left || x > right {
                return None;
            }
        }
        row.pos_at(x)
    }

    /// The line holding `pos` (the last line of its paragraph at or past its end).
    fn row_at(&self, pos: &Pos) -> Option<&RowBox> {
        let mut last: Option<&RowBox> = None;
        for row in self.rows.iter().filter(|r| r.story == pos.story && r.path == pos.path) {
            let (Some(a), Some(b)) = (row.start_off(), row.end_off()) else { continue };
            if pos.off >= a && pos.off <= b {
                return Some(row);
            }
            last = Some(row);
        }
        last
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

/// Page points a gesture is recognised from: non-finite entries dropped, coordinates clamped to
/// the page, runs of identical points and tiny steps dropped, and the count capped at
/// [`MAX_GESTURE_POINTS`] by even sampling.
fn clean(points: &[[f32; 2]], w: f32, h: f32) -> Vec<[f32; 2]> {
    let (pw, ph) = (w.clamp(1.0, MAX_COORD), h.clamp(1.0, MAX_COORD));
    let mut v: Vec<[f32; 2]> = Vec::new();
    for p in points.iter().take(MAX_GESTURE_POINTS.saturating_mul(8)) {
        let [x, y] = *p;
        if !x.is_finite() || !y.is_finite() {
            continue;
        }
        let q = [x.clamp(0.0, pw), y.clamp(0.0, ph)];
        let close = v.last().is_some_and(|l| (l[0] - q[0]).abs() < 0.05 && (l[1] - q[1]).abs() < 0.05);
        if !close {
            v.push(q);
        }
    }
    if v.len() > MAX_GESTURE_POINTS {
        // Evenly along the stroke, keeping its final point: where the pen ended is part of the
        // gesture, and the preview and the command must sample the same stroke the same way.
        let step = v.len() as f32 / (MAX_GESTURE_POINTS - 1) as f32;
        let mut out = Vec::with_capacity(MAX_GESTURE_POINTS);
        let mut i = 0.0f32;
        while out.len() < MAX_GESTURE_POINTS - 1 {
            let Some(p) = v.get(i as usize) else { break };
            out.push(*p);
            i += step.max(1.0);
        }
        if let Some(last) = v.last()
            && out.last() != Some(last)
        {
            out.push(*last);
        }
        v = out;
    }
    v
}

fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    (b[0] - a[0]).hypot(b[1] - a[1])
}

/// Length of the path through `p`.
fn path_len(p: &[[f32; 2]]) -> f32 {
    p.windows(2).filter_map(|w| Some((w.first()?, w.get(1)?))).map(|(a, b)| dist(*a, *b)).sum()
}

/// Bounds of `p`: left, top, width, height.
fn bbox(p: &[[f32; 2]]) -> [f32; 4] {
    let Some(first) = p.first() else { return [0.0; 4] };
    let (mut x0, mut y0, mut x1, mut y1) = (first[0], first[1], first[0], first[1]);
    for [x, y] in p {
        (x0, y0, x1, y1) = (x0.min(*x), y0.min(*y), x1.max(*x), y1.max(*y));
    }
    [x0, y0, x1 - x0, y1 - y0]
}

/// Twice the signed area the closed polygon through `p` would have; 0 for a straight line.
fn shoelace(p: &[[f32; 2]]) -> f32 {
    let n = p.len();
    let mut twice = 0.0;
    for i in 0..n {
        let (Some(a), Some(b)) = (p.get(i), p.get((i + n - 1) % n)) else { continue };
        twice += a[0] * b[1] - b[0] * a[1];
    }
    twice
}

/// `n` points spread evenly along the path `p`, its ends included.
fn sample(p: &[[f32; 2]], n: usize) -> Vec<[f32; 2]> {
    let (Some(first), Some(last)) = (p.first().copied(), p.last().copied()) else { return Vec::new() };
    let total = path_len(p);
    if n < 2 || total <= 0.0 {
        return vec![first, last];
    }
    let step = total / (n - 1) as f32;
    let mut out = Vec::with_capacity(n);
    let (mut want, mut walked) = (0.0f32, 0.0f32);
    for w in p.windows(2) {
        let (a, b) = (w[0], w[1]);
        let len = dist(a, b);
        while out.len() < n - 1 && want <= walked + len {
            let t = if len > 0.0 { ((want - walked) / len).clamp(0.0, 1.0) } else { 0.0 };
            out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
            want += step;
        }
        walked += len;
    }
    out.push(last);
    out
}

/// Whether the stroke runs out and comes back over the same ground: a cross-out drawn back over
/// itself, which a loop never does. The way out is the leg from the start to the stroke's
/// farthest point from it, the way back the rest; the stroke is doubled back when most of the
/// way back lies within a few points of the way out.
fn doubled_back(p: &[[f32; 2]], size: f32) -> bool {
    let Some(first) = p.first().copied() else { return false };
    let (mut turn, mut far) = (0usize, 0.0f32);
    for (i, q) in p.iter().enumerate() {
        let d = dist(first, *q);
        if d > far {
            (turn, far) = (i, d);
        }
    }
    let (Some(way_out), Some(way_back)) = (p.get(..=turn), p.get(turn..)) else { return false };
    let back = sample(way_back, RETRACE_SAMPLES);
    let Some(rest) = back.get(1..).filter(|r| !r.is_empty()) else { return false };
    let tol = (RETRACE_RATIO * size).clamp(RETRACE_MIN, RETRACE_MAX);
    let out = sample(way_out, RETRACE_SAMPLES);
    let near = rest.iter().filter(|q| out.windows(2).any(|w| seg_distance(w[0], w[1], **q) <= tol)).count();
    near * 5 >= rest.len() * 4
}

/// Whether a stroke goes around and comes back: its ends meet, it is longer than its bounds, it
/// does not retrace its own path, and it encloses much of those bounds (a doubled-back line
/// doesn't).
fn loop_shape(p: &[[f32; 2]]) -> bool {
    let (Some(first), Some(last)) = (p.first(), p.last()) else { return false };
    let [_, _, w, h] = bbox(p);
    let size = w.max(h);
    if size < MIN_LOOP {
        return false;
    }
    let perim = path_len(p);
    let gap = dist(*first, *last);
    if gap > 0.25 * perim || perim < 2.0 * size {
        return false;
    }
    if doubled_back(p, size) {
        return false;
    }
    shoelace(p).abs() >= 0.18 * w * h
}

/// Ramer–Douglas–Peucker with an iterative stack (no recursion to bound).
fn simplify(p: &[[f32; 2]], eps: f32) -> Vec<[f32; 2]> {
    let n = p.len();
    if n < 3 {
        return p.to_vec();
    }
    let mut keep = vec![false; n];
    if let Some(f) = keep.first_mut() {
        *f = true;
    }
    if let Some(l) = keep.last_mut() {
        *l = true;
    }
    let mut stack = vec![(0usize, n - 1)];
    while let Some((a, b)) = stack.pop() {
        let (Some(pa), Some(pb)) = (p.get(a), p.get(b)) else { continue };
        let mut best = 0.0f32;
        let mut at = None;
        for i in (a + 1)..b {
            let Some(q) = p.get(i) else { break };
            let d = seg_distance(*pa, *pb, *q);
            if d > best {
                best = d;
                at = Some(i);
            }
        }
        if let Some(i) = at.filter(|_| best > eps)
            && let Some(k) = keep.get_mut(i)
            && !*k
        {
            *k = true;
            stack.push((a, i));
            stack.push((i, b));
        }
    }
    p.iter().zip(&keep).filter(|(_, k)| **k).map(|(q, _)| *q).collect()
}

/// Distance from `p` to the segment `a`–`b`.
fn seg_distance(a: [f32; 2], b: [f32; 2], p: [f32; 2]) -> f32 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len2 = dx * dx + dy * dy;
    if len2 <= f32::EPSILON {
        return dist(a, p);
    }
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0);
    dist([a[0] + dx * t, a[1] + dy * t], p)
}

/// Whether the segment `a`–`b` passes through `r` (Liang–Barsky).
fn seg_hits_rect(a: [f32; 2], b: [f32; 2], r: &Rect) -> bool {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    for (p, q) in [(-dx, a[0] - r.x), (dx, r.right() - a[0]), (-dy, a[1] - r.y), (dy, r.bottom() - a[1])] {
        if p.abs() <= f32::EPSILON {
            if q < 0.0 {
                return false;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                if t > t1 {
                    return false;
                }
                t0 = t0.max(t);
            } else {
                if t < t0 {
                    return false;
                }
                t1 = t1.min(t);
            }
        }
    }
    t0 < t1
}

/// Whether page point (x, y) is inside the closed loop `poly` (even–odd rule).
fn inside(poly: &[[f32; 2]], x: f32, y: f32) -> bool {
    let n = poly.len();
    let mut odd = false;
    for i in 0..n {
        let (Some(a), Some(b)) = (poly.get(i), poly.get((i + n - 1) % n)) else { continue };
        if (a[1] > y) != (b[1] > y) && x < (b[0] - a[0]) * (y - a[1]) / (b[1] - a[1]) + a[0] {
            odd = !odd;
        }
    }
    odd
}

/// The words a closed loop selects: a word whose whole box is inside the loop is selected; a
/// word only partly inside (a loop through it, or text without spaces between words) has the
/// characters its box covers selected instead. Returns the first and last position, in document
/// order.
fn enclosed(p: &[[f32; 2]], text: &PageText) -> Option<(Pos, Pos)> {
    let mut lo: Option<Pos> = None;
    let mut hi: Option<Pos> = None;
    let mut add = |a: Pos, b: Pos| {
        if lo.as_ref().is_none_or(|l| a < *l) {
            lo = Some(a);
        }
        if hi.as_ref().is_none_or(|h| b > *h) {
            hi = Some(b);
        }
    };
    for row in &text.rows {
        for (start, end, r) in row.runs() {
            let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
            let wrapped = inside(p, cx, cy) && inside(p, r.x, cy) && inside(p, r.right(), cy);
            let cells = row.cells.get(start..end).unwrap_or_default();
            if wrapped {
                let (Some(first), Some(last)) = (cells.first(), cells.last()) else { continue };
                add(first.pos.clone(), Pos { off: last.end, ..first.pos.clone() });
                continue;
            }
            for c in cells {
                let (cx, cy) = (c.rect.x + c.rect.w / 2.0, c.rect.y + c.rect.h / 2.0);
                if inside(p, cx, cy) && inside(p, c.rect.x, cy) && inside(p, c.rect.right(), cy) {
                    add(c.pos.clone(), Pos { off: c.end, ..c.pos.clone() });
                }
            }
        }
    }
    let (a, b) = {
        drop(add);
        (lo?, hi?)
    };
    (a < b).then_some((a, b))
}

/// The vertex of a caret (`^`) drawn between words, if the stroke is one.
fn caret_vertex(p: &[[f32; 2]]) -> Option<[f32; 2]> {
    let [_, _, w, h] = bbox(p);
    let size = w.max(h);
    if w < MIN_GESTURE || h < 0.25 * size {
        return None;
    }
    let s = simplify(p, (0.08 * size).max(0.5));
    let [a, v, b] = s.as_slice() else { return None };
    let (la, lb) = (dist(*a, *v), dist(*b, *v));
    if la < MIN_GESTURE || lb < MIN_GESTURE {
        return None;
    }
    let ratio = la / lb;
    if !(0.5..=2.0).contains(&ratio) {
        return None;
    }
    // The vertex sits below both arms (the caret opens upward).
    if v[1] < a[1] + 0.35 * la.min(lb) || v[1] < b[1] + 0.35 * la.min(lb) {
        return None;
    }
    let (u, t) = ([a[0] - v[0], a[1] - v[1]], [b[0] - v[0], b[1] - v[1]]);
    let cos = (u[0] * t[0] + u[1] * t[1]) / (la * lb);
    if !(-0.5..=0.94).contains(&cos) {
        return None;
    }
    (path_len(p) <= 1.35 * (la + lb)).then_some(*v)
}

/// A backwards L (down, then left): the point at the top of its vertical arm, where the text
/// after it should start a new line. `None` when the stroke isn't one.
fn backwards_l(p: &[[f32; 2]]) -> Option<[f32; 2]> {
    let [_, _, w, h] = bbox(p);
    let size = w.max(h);
    if size < 12.0 {
        return None;
    }
    let s = simplify(p, (0.08 * size).max(0.5));
    let [a, corner, b] = s.as_slice() else { return None };
    let (a, corner, b) = (*a, *corner, *b);
    // The corner is the middle point whichever way round the L was drawn: one arm rises from it
    // (the vertical one) and the other runs left from it. Which end is which follows from the
    // arms' directions, not from which point is lowest, so an arm that slopes a little, or a
    // stroke drawn from its other end, reads the same.
    let (la, lb) = (dist(a, corner), dist(b, corner));
    if la < 10.0 || lb < 10.0 {
        return None;
    }
    let rises = |end: [f32; 2], len: f32| (end[0] - corner[0]).abs() <= 0.3 * len && corner[1] >= end[1] + 0.6 * len;
    let left = |end: [f32; 2], len: f32| (end[1] - corner[1]).abs() <= 0.3 * len && end[0] <= corner[0] - 0.6 * len;
    let (top, lv, lh) = if rises(a, la) && left(b, lb) {
        (a, la, lb)
    } else if rises(b, lb) && left(a, la) {
        (b, lb, la)
    } else {
        return None;
    };
    let ratio = lv / lh;
    ((0.35..=2.8).contains(&ratio) && path_len(p) <= 1.35 * (lv + lh)).then_some(top)
}

/// Whether the stroke is a single vertical line (so short it couldn't be a backwards L).
fn vertical(p: &[[f32; 2]]) -> bool {
    let [_, _, w, h] = bbox(p);
    if h < 10.0 || w > 0.28 * h {
        return false;
    }
    let (Some(first), Some(last)) = (p.first(), p.last()) else { return false };
    let mid = [(first[0] + last[0]) / 2.0, (first[1] + last[1]) / 2.0];
    let drift = p.iter().map(|q| (q[0] - mid[0]).abs()).fold(0.0, f32::max);
    let (dx, dy) = ((last[0] - first[0]).abs(), (last[1] - first[1]).abs());
    drift <= 0.18 * h + 1.0 && dy >= 0.85 * h && dx <= 0.3 * h && path_len(p) <= 1.35 * h
}

/// A split: the position in the middle of a vertical stroke drawn inside one word.
fn split_point(p: &[[f32; 2]], text: &PageText) -> Option<Pos> {
    let (Some(first), Some(last)) = (p.first(), p.last()) else { return None };
    let [_, y0, _, h] = bbox(p);
    let pos = text.hit((first[0] + last[0]) / 2.0, y0 + h / 2.0)?;
    if !text.inside_word(&pos) {
        return None;
    }
    let row = text.row_at(&pos)?;
    // The line is about as tall as the stroke, not a stray mark somewhere else.
    if h < 0.4 * (row.bottom - row.top) || h > 3.0 * (row.bottom - row.top).max(1.0) {
        return None;
    }
    Some(pos)
}

/// Whether a stroke is a curve (longer than the chord between its ends) rather than a line.
fn curved(p: &[[f32; 2]]) -> bool {
    let (Some(first), Some(last)) = (p.first(), p.last()) else { return false };
    let chord = dist(*first, *last);
    if chord < 12.0 {
        return false;
    }
    let len = path_len(p);
    len >= LINE_RATIO * chord && len <= 6.0 * chord
}

/// A join: the gap between the two words the curve's ends touch.
fn join_gap(p: &[[f32; 2]], text: &PageText) -> Option<(Pos, Pos)> {
    let (Some(first), Some(last)) = (p.first(), p.last()) else { return None };
    let (w0, w1) = (text.word_at_point(*first)?, text.word_at_point(*last)?);
    if w0.0.path != w1.0.path || w0.0.off == w1.0.off {
        return None;
    }
    let (a, b) = if w0.1.off <= w1.0.off { (w0.1, w1.0) } else { (w1.1, w0.0) };
    if a.off >= b.off {
        return None;
    }
    // Every character between the two words, on every line the gap runs over: a gap that leaves
    // the line takes the next line's words with it, which must not go.
    let between: Vec<&CharBox> = text
        .rows
        .iter()
        .filter(|r| r.story == a.story && r.path == a.path)
        .flat_map(|r| r.cells.iter())
        .filter(|c| c.pos.off >= a.off && c.end <= b.off)
        .collect();
    if between.is_empty() || !between.iter().all(|c| c.ch.is_whitespace()) {
        return None;
    }
    Some((a, b))
}

/// Whether the document text between two words is nothing but whitespace: a join takes that gap
/// and nothing else, so the slice is checked where the text lives, not only where the page map
/// has it (a gap running past the mapped lines could hold text the map left out).
fn gap_is_whitespace(s: &Session, a: &Pos, b: &Pos) -> bool {
    let (a, b) = if a <= b { (a, b) } else { (b, a) };
    if a.story != b.story || a.path != b.path || a.off >= b.off {
        return false;
    }
    s.doc.para(a.story, &a.path).and_then(|p| p.text.get(a.off..b.off)).is_some_and(|t| !t.is_empty() && t.chars().all(char::is_whitespace))
}

/// [`classify`] read against the document as well: a join whose gap holds text the page map does
/// not show is no join. The live preview and the command both use this, so what the stroke shows
/// is what it does.
fn classify_in(s: &Session, points: &[[f32; 2]], text: &PageText) -> Option<Gesture> {
    match classify(points, text) {
        Some(Gesture::Join { a, b }) if !gap_is_whitespace(s, &a, &b) => None,
        other => other,
    }
}

/// The visual extent (left, right) of the text `from..to` on line `li` of a laid-out paragraph:
/// the layout's own cluster boxes, which on a bidirectional line are not the carets around them.
/// `carets` stands in when the layout has no box for the range.
fn visual_span(para: &wordcraft_layout::para::ParaLayout, li: usize, from: usize, to: usize, carets: (f32, f32)) -> (f32, f32) {
    let (mut left, mut right) = (f32::INFINITY, f32::NEG_INFINITY);
    for (a, b) in para.x_spans(li, from, to) {
        (left, right) = (left.min(a), right.max(b));
    }
    if left <= right { (left, right) } else { carets }
}

/// The runs of characters the stroke crosses: each from its first crossed character to its last,
/// ending where the stroke stops touching text, so a stroke through separate places never takes
/// the untouched text between them. Whitespace between crossed characters of one line goes with
/// them (a strike through a phrase takes its spaces); each line's runs are separate.
fn crossed(p: &[[f32; 2]], text: &PageText) -> Vec<(Pos, Pos)> {
    let mut runs: Vec<(Pos, Pos)> = Vec::new();
    for row in &text.rows {
        let mut open: Option<(Pos, Pos)> = None;
        for c in &row.cells {
            if c.ch.is_whitespace() || c.rect.w <= 0.0 {
                continue;
            }
            // Inset so a stroke running along a line's edge doesn't count every character.
            let r = c.rect.inset(c.rect.w * 0.1, c.rect.h * 0.25, c.rect.w * 0.1, c.rect.h * 0.25);
            let hit = p.windows(2).filter_map(|w| Some((w.first()?, w.get(1)?))).any(|(a, b)| seg_hits_rect(*a, *b, &r));
            if hit {
                match open.as_mut() {
                    Some((_, end)) => end.off = c.end,
                    None => open = Some((c.pos.clone(), Pos { off: c.end, ..c.pos.clone() })),
                }
            } else if let Some(run) = open.take() {
                // The stroke left the text: the run ends at its last crossed character.
                runs.push(run);
            }
        }
        if let Some(run) = open.take() {
            runs.push(run);
        }
    }
    runs
}

/// The gesture `points` makes on the page's text, if it makes one.
pub fn classify(points: &[[f32; 2]], text: &PageText) -> Option<Gesture> {
    let p = clean(points, text.w, text.h);
    if p.len() < 2 {
        return None;
    }
    let [_, _, w, h] = bbox(&p);
    if w.max(h) < MIN_GESTURE || path_len(&p) < MIN_GESTURE {
        return None;
    }
    // A loop selects. One drawn around no text is not an edit (it stays ink).
    if loop_shape(&p) {
        return enclosed(&p, text).map(|(a, b)| Gesture::Select { a, b });
    }
    // A caret between words puts the insertion point there.
    if let Some(v) = caret_vertex(&p)
        && let Some(at) = text.hit(v[0], v[1]).filter(|at| text.at_gap(at)).map(|at| text.snap_gap(&at))
    {
        return Some(Gesture::Insert { at });
    }
    // A backwards L moves the text after its top to a new line.
    if let Some(top) = backwards_l(&p)
        && let Some(at) = text.hit(top[0], top[1]).map(|at| text.snap_gap(&at))
    {
        return Some(Gesture::NewLine { at });
    }
    // A vertical line inside one word splits it.
    if vertical(&p)
        && let Some(at) = split_point(&p, text)
    {
        return Some(Gesture::Split { at });
    }
    // Characters the stroke crosses: a join's curve passes between its words, over none of them.
    let crosses = crossed(&p, text);
    // A curve touching two words joins them.
    if crosses.is_empty()
        && curved(&p)
        && let Some((a, b)) = join_gap(&p, text)
    {
        return Some(Gesture::Join { a, b });
    }
    // Anything else through text crosses the characters out.
    (!crosses.is_empty()).then_some(Gesture::Delete { ranges: crosses })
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
    let mut text = PageText { page, w: pg.map_or(1.0, |p| p.w.max(1.0)), h: pg.map_or(1.0, |p| p.h.clamp(1.0, 1.0e5)), rows: Vec::new() };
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
        let mut row = RowBox {
            story: line.story,
            path: line.path.clone(),
            top: line.top,
            bottom: line.bottom,
            left: line.left,
            right: line.right,
            cells: Vec::new(),
            truncated: false,
        };
        for pair in carets.windows(2) {
            let (Some((off, Some(x))), Some((next, Some(nx)))) = (pair.first(), pair.get(1)) else { continue };
            if *next <= *off {
                continue;
            }
            let Some(seg) = para.text.get(*off..*next) else { continue };
            let Some(ch) = seg.chars().next() else { continue };
            if cells >= MAX_CELLS || row.cells.len() >= MAX_ROW_CELLS {
                row.truncated = true;
                break;
            }
            // The glyphs' own boxes, not the carets around them: where a right-to-left run is
            // embedded in a left-to-right line the caret before the run sits at the run's far edge,
            // so a box built from the carets would span text this character does not cover, and a
            // stroke over that text could delete this one. The caret x's stay, for insertion hit
            // testing.
            let (left, right) = visual_span(line.para, line.li, *off, *next, (x.min(*nx), x.max(*nx)));
            let rect = Rect::new(line.x + left, line.top, right - left, (line.bottom - line.top).max(1.0));
            row.cells.push(CharBox {
                pos: Pos { story: line.story, path: line.path.clone(), off: *off },
                end: *next,
                rect,
                // In page coordinates, like the rect: the caret x's the layout gives are line-relative.
                start_x: line.x + *x,
                end_x: line.x + *nx,
                ch,
            });
            cells += 1;
        }
        // The last visible character of a wrapped line has no caret after it (the layout keeps
        // keyboard carets off the wrap), so `windows(2)` leaves it without a box and a strike
        // through it would read as ink. Build it from the laid-out cluster's extent — this
        // line's last caret to the next line's first — without adding a caret stop to the
        // layout.
        if let (Some(&(last_off, Some(last_x))), Some(&(next_off, _))) = (carets.last(), line.para.line_carets(line.li + 1).first())
            && next_off > last_off
            && let Some(ch) = para.text.get(last_off..next_off).and_then(|t| t.chars().next())
            && !ch.is_whitespace()
            && !ch.is_control()
        {
            if cells >= MAX_CELLS || row.cells.len() >= MAX_ROW_CELLS {
                row.truncated = true;
            } else {
                // The cluster's own extent from the layout, in either direction: a right-to-left word
                // wrapping mid-word ends in a cluster whose leading caret is on its right, so its
                // caret edge is the box's right side and the box is not rejected for it. The caret x's
                // keep the logical order of the cluster's edges.
                let (left, right) = visual_span(line.para, line.li, last_off, next_off, (last_x, last_x));
                let rtl = line.para.lines.get(line.li).is_some_and(|l| l.cl_rtl(l.c1.saturating_sub(1)));
                let (start_x, end_x) = if rtl { (line.x + right, line.x + left) } else { (line.x + left, line.x + right) };
                let rect = Rect::new(line.x + left, line.top, right - left, (line.bottom - line.top).max(1.0));
                let pos = Pos { story: line.story, path: line.path.clone(), off: last_off };
                row.cells.push(CharBox { pos, end: next_off, rect, start_x, end_x, ch });
                cells += 1;
            }
        }
        if !row.cells.is_empty() {
            text.rows.push(row);
        }
    }
    text
}

/// The vertical extent of `points` (finite entries, clamped to height `h`), for a band-limited
/// map. `None` when no entry is finite.
fn band_of(points: &[[f32; 2]], h: f32) -> Option<(f32, f32)> {
    let h = h.clamp(1.0, MAX_COORD);
    let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
    for [_, y] in points.iter().take(MAX_GESTURE_POINTS.saturating_mul(8)) {
        if !y.is_finite() {
            continue;
        }
        let y = y.clamp(0.0, h);
        lo = lo.min(y);
        hi = hi.max(y);
    }
    (lo <= hi).then_some((lo, hi))
}

/// The text map a stroke is recognised against: only the lines its vertical extent can reach
/// (see [`page_text_near`]), or the whole page when no point is finite (nothing can be read from
/// it). The live preview and the command both use this, so what the stroke shows is what it does.
fn text_for_stroke(s: &Session, layout: &DocLayout, page: usize, points: &[[f32; 2]]) -> PageText {
    let h = layout.pages.get(page).map_or(1.0, |p| p.h);
    match band_of(points, h) {
        Some((y0, y1)) => page_text_near(s, layout, page, y0, y1),
        None => page_text(s, layout, page),
    }
}

/// Recognise the gesture a stroke being drawn makes, for live feedback. `None` while the stroke
/// is too small or makes none: the caller draws it as ink on release. Only the lines the stroke
/// can reach are mapped, so a dense page costs what the stroke meets, not the whole page.
pub fn preview(s: &Session, layout: &DocLayout, page: usize, points: &[[f32; 2]]) -> Option<Gesture> {
    let h = layout.pages.get(page).map_or(1.0, |p| p.h);
    band_of(points, h)?;
    let text = text_for_stroke(s, layout, page, points);
    classify_in(s, points, &text)
}

/// `v` with the points the ink fallback stores: a stroke longer than the ink's own limit is
/// sampled along its whole length, both ends kept, so the stroke's end is not lost to the limit.
fn ink_points(v: &Value, pts: &[[f32; 2]]) -> Value {
    let mut v = v.clone();
    if pts.len() > MAX_POINTS
        && let Some(o) = v.as_object_mut()
    {
        o.insert("points".into(), json!(sample(pts, MAX_POINTS)));
    }
    v
}

/// A stroke that made no gesture stays ink — ink only, so Ink to Shape can't turn the fallback
/// into a shape while the result says "ink". One undo step with the stroke.
fn ink_fallback(s: &mut Session, v: &Value, pts: &[[f32; 2]]) -> CmdResult {
    let mut out = super::stroke_ink(s, &ink_points(v, pts))?;
    if let Some(o) = out.as_object_mut() {
        o.insert("gesture".into(), Value::from("ink"));
    }
    Ok(out)
}

/// A recorded gesture cannot be replayed as anything else: it fails so Repeat reports it and
/// macro playback stops before a later step runs without the placement this one would have made.
fn stale_stroke() -> CmdError {
    CmdError::Failed("the recorded Action Pen stroke was drawn on another document, revision or target".into())
}

/// The params a direct `draw.actionPenStroke` call is recorded with: a call that came without a
/// classification keeps the one it executes as, exactly as a canvas-recorded stroke does. Ink
/// stays ink; a gesture records its name, target, document and revision, so Repeat and macro
/// playback cannot reclassify the saved page points over moved text. A call that names a
/// gesture, or that cannot be resolved, is recorded unchanged.
pub(crate) fn recorded_params(s: &mut Session, v: &Value) -> Value {
    // `perform` reads the classification with `p::str`, so a null or non-string `gesture` is an
    // unclassified live stroke and must be recorded as such.
    if p::str(v, "gesture").is_some() {
        return v.clone();
    }
    let Ok((page, layout)) = super::page_param(s, v) else { return v.clone() };
    let Some(pg) = layout.pages.get(page) else { return v.clone() };
    let (pw, ph) = (pg.w.max(1.0), pg.h.clamp(1.0, 1.0e5));
    let Ok(pts) = super::points_param(v, MAX_GESTURE_POINTS.saturating_mul(8), pw, ph) else { return v.clone() };
    let text = text_for_stroke(s, &layout, page, &pts);
    let mut out = v.clone();
    let Some(o) = out.as_object_mut() else { return out };
    match classify_in(s, &pts, &text) {
        Some(g) => {
            o.insert("gesture".into(), Value::from(g.name()));
            o.insert("rev".into(), Value::from(s.rev()));
            o.insert("document".into(), Value::from(s.document_id()));
            o.insert("target".into(), g.target_json());
        }
        None => {
            o.insert("gesture".into(), Value::from("ink"));
        }
    }
    out
}

/// A recorded stroke (`gesture` param, passed by the canvas) keeps the classification it was
/// drawn as: an ink stroke replays as ink, while a gesture replays only on the document, revision
/// and exact target it was drawn against. Repeat and macro playback carry the same params, so a
/// saved page-point stroke can neither turn from ink into a text edit under a layout that moved
/// nor edit another document or a reflowed range.
pub(super) fn perform(s: &mut Session, v: &Value) -> CmdResult {
    let recorded = p::str(v, "gesture");
    let recorded_ink = recorded == Some("ink");
    let recorded_gesture = recorded.filter(|g| *g != "ink");
    // A recorded gesture's freshness is checked before its saved page is resolved: the page may
    // no longer exist, and that must still fail as a stale playback step rather than as bad params.
    if recorded_gesture.is_some() && (p::u64(v, "document") != Some(s.document_id()) || p::u64(v, "rev") != Some(s.rev())) {
        return Err(stale_stroke());
    }
    let (page, layout) = match super::page_param(s, v) {
        Ok(found) => found,
        Err(_) if recorded_gesture.is_some() => return Err(stale_stroke()),
        Err(err) => return Err(err),
    };
    let pg = layout.pages.get(page).ok_or_else(|| CmdError::Params(format!("no page {page}")))?;
    let (pw, ph) = (pg.w.max(1.0), pg.h.clamp(1.0, 1.0e5));
    // The whole stroke, up to the budget `clean` samples from: the preview classifies every point
    // the pointer collected, so release must too, or a stroke whose first points close a loop
    // while the rest carries on would select on release and show nothing live.
    let pts = super::points_param(v, MAX_GESTURE_POINTS.saturating_mul(8), pw, ph)?;
    if recorded_ink {
        return ink_fallback(s, v, &pts);
    }
    let text = text_for_stroke(s, &layout, page, &pts);
    let Some(gesture) = classify_in(s, &pts, &text) else {
        return if recorded_gesture.is_some() { Err(stale_stroke()) } else { ink_fallback(s, v, &pts) };
    };
    let name = gesture.name();
    if let Some(want) = recorded_gesture
        && (want != name || v.get("target") != Some(&gesture.target_json()))
    {
        return Err(stale_stroke());
    }
    match gesture {
        Gesture::Select { a, b } => {
            s.sel = Selection { anchor: a.clone(), focus: b.clone() };
            let mut out = sel_result(s)?;
            out["gesture"] = Value::from("select");
            Ok(out)
        }
        // Joining removes one range; the engine's delete path records it as a tracked revision,
        // keeps runs and fields around it, and leaves one undo step.
        Gesture::Join { a, b } => {
            let (a, b) = if a <= b { (a, b) } else { (b, a) };
            s.sel = Selection { anchor: a.clone(), focus: b.clone() };
            let at = delete_selection(s)?;
            Ok(json!({"gesture": name, "anchor": pos_json(&a), "focus": pos_json(&b), "at": pos_json(&at)}))
        }
        // Each run of crossed characters, deleted last first so the earlier offsets stay valid:
        // several deletions inside this one command are still one undo step.
        Gesture::Delete { ranges } => {
            let mut runs = ranges;
            runs.sort_by(|a, b| a.0.cmp(&b.0));
            let (anchor, focus) = (runs.first().map(|(a, _)| a.clone()), runs.last().map(|(_, b)| b.clone()));
            let mut at = None;
            for (a, b) in runs.into_iter().rev() {
                let (a, b) = if a <= b { (a, b) } else { (b, a) };
                s.sel = Selection { anchor: a, focus: b };
                at = Some(delete_selection(s)?);
            }
            match (anchor, focus, at) {
                (Some(anchor), Some(focus), Some(at)) => {
                    Ok(json!({"gesture": name, "anchor": pos_json(&anchor), "focus": pos_json(&focus), "at": pos_json(&at)}))
                }
                _ => Err(CmdError::Params("the stroke crossed nothing".into())),
            }
        }
        // A split puts a space in the word, through the typing path (tracked when Track Changes
        // is on, and content controls and fields are respected).
        Gesture::Split { at } => {
            s.sel = Selection::caret(at.clone());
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
            s.sel = Selection::caret(at.clone());
            if let Some(t) = p::str(v, "text").filter(|t| !t.is_empty()) {
                type_text(s, t)?;
            }
            let mut out = sel_result(s)?;
            out["gesture"] = Value::from("insert");
            out["at"] = pos_json(&at);
            Ok(out)
        }
        // A backwards L splits the paragraph at the point: the text after it starts a new line.
        Gesture::NewLine { at } => {
            s.sel = Selection::caret(at.clone());
            // Enter's own rules, at the gesture's caret: a one-line control, a check box or a
            // list takes no paragraph break (the control's closing marker stays where it is),
            // and a caret beside a control that takes no typing moves out of it first. The
            // refusal is a command failure so macro playback stops before dependent steps.
            if crate::cmd::controls::refuses_paragraph(s) {
                return Err(CmdError::Failed("this content control takes no paragraph breaks".into()));
            }
            crate::cmd::controls::prepare_edit(s)?;
            // A control that showed its placeholder has it selected: consume that selection before
            // the split, as Enter does, so the placeholder text does not stay as ordinary content.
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
            rows.push(RowBox {
                story: StoryRef::Body,
                path: path.clone(),
                top,
                bottom: top + 12.0,
                left: x0,
                right: x0 + line.chars().count() as f32 * 10.0,
                cells,
                truncated: false,
            });
        }
        PageText { page: 0, w: 600.0, h: 800.0, rows }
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
        let Some(Gesture::Delete { ranges }) = classify(&across(105.0, 200.0, 106.0), &text) else { panic!("line") };
        assert_eq!(ranges.len(), 1, "one line struck through is one run: {ranges:?}");
        let (a, b) = (ranges[0].0.clone(), ranges[0].1.clone());
        assert!(a.off <= 1 && b.off >= 9, "{a:?} {b:?}");
        let diagonal: Vec<[f32; 2]> = (0..=10).map(|i| [105.0 + i as f32 * 9.0, 101.0 + i as f32]).collect();
        assert_eq!(classify(&diagonal, &text).map(|g| g.name()), Some("delete"));
        let squiggle: Vec<[f32; 2]> = (0..=40).map(|i| [105.0 + i as f32 * 2.5, 106.0 + (i as f32 * 0.9).sin() * 3.0]).collect();
        assert_eq!(classify(&squiggle, &text).map(|g| g.name()), Some("delete"));
    }

    /// A stroke crossing two separate places takes only what it crossed: one run per place, so
    /// the untouched text between them survives the delete.
    #[test]
    fn a_stroke_crossing_two_lines_takes_only_what_it_crossed() {
        let text = page(&["alpha", "beta!"]);
        // Down the right of both lines: it crosses the last character of each and nothing else.
        let Some(Gesture::Delete { ranges }) = classify(&down(145.0, 95.0, 145.0), &text) else { panic!("delete") };
        assert_eq!(ranges.len(), 2, "one run per line: {ranges:?}");
        assert_eq!((ranges[0].0.off, ranges[0].1.off), (4, 5), "only the last letter of the first line");
        assert_eq!((ranges[1].0.off, ranges[1].1.off), (4, 5), "only the last character of the second line");
    }

    /// Two lines sharing a y are told apart by their columns, and a point no line reaches — in
    /// the margin, between the columns, below every line — meets nothing.
    #[test]
    fn a_point_meets_the_line_under_it_and_no_line_in_the_margin() {
        let path = Path::top(0);
        let row = |off: usize, x: f32, s: &str| RowBox {
            story: StoryRef::Body,
            path: path.clone(),
            top: 100.0,
            bottom: 112.0,
            left: x,
            right: x + s.chars().count() as f32 * 10.0,
            cells: s
                .char_indices()
                .map(|(i, ch)| CharBox {
                    pos: Pos { story: StoryRef::Body, path: path.clone(), off: off + i },
                    end: off + i + ch.len_utf8(),
                    rect: Rect::new(x + i as f32 * 10.0, 100.0, 10.0, 12.0),
                    start_x: x + i as f32 * 10.0,
                    end_x: x + (i as f32 + 1.0) * 10.0,
                    ch,
                })
                .collect(),
            truncated: false,
        };
        let text = PageText { page: 0, w: 600.0, h: 800.0, rows: vec![row(0, 100.0, "ab"), row(2, 300.0, "cd")] };
        assert_eq!(text.hit(305.0, 106.0).map(|p| p.off), Some(2), "the pen over the second column reads that column");
        assert_eq!(text.hit(105.0, 106.0).map(|p| p.off), Some(0));
        assert_eq!(text.hit(200.0, 106.0), None, "between the columns is nobody's line");
        assert_eq!(text.hit(105.0, 300.0), None, "below every line is nobody's line");
    }

    /// Each caret keeps the x it was laid out at: in right-to-left text the logical start sits
    /// on the glyph's right, where the sorted box would name `end`.
    #[test]
    fn right_to_left_caret_edges_map_to_their_own_offsets() {
        let path = Path::top(0);
        let cell = CharBox {
            pos: Pos { story: StoryRef::Body, path: path.clone(), off: 0 },
            end: 2,
            rect: Rect::new(100.0, 100.0, 10.0, 12.0),
            start_x: 110.0,
            end_x: 100.0,
            ch: 'א',
        };
        let row = RowBox { story: StoryRef::Body, path, top: 100.0, bottom: 112.0, left: 100.0, right: 110.0, cells: vec![cell], truncated: false };
        assert_eq!(row.pos_at(110.0).map(|p| p.off), Some(0), "the right edge is where the letter starts");
        assert_eq!(row.pos_at(100.0).map(|p| p.off), Some(2), "the left edge is where it ends");
    }

    /// A row cut short by the cell budget maps only its retained prefix: a point over the
    /// omitted text meets nothing, while hits within the mapped text still resolve as before.
    #[test]
    fn a_truncated_row_meets_no_hit_in_its_omitted_text() {
        let path = Path::top(0);
        let cell = |i: usize, x: f32| CharBox {
            pos: Pos { story: StoryRef::Body, path: path.clone(), off: i },
            end: i + 1,
            rect: Rect::new(x, 100.0, 10.0, 12.0),
            start_x: x,
            end_x: x + 10.0,
            ch: 'a',
        };
        let row = RowBox {
            story: StoryRef::Body,
            path: path.clone(),
            top: 100.0,
            bottom: 112.0,
            left: 100.0,
            right: 700.0,
            cells: vec![cell(0, 100.0), cell(1, 110.0), cell(2, 120.0)],
            truncated: true,
        };
        let text = PageText { page: 0, w: 800.0, h: 800.0, rows: vec![row] };
        assert_eq!(text.hit(105.0, 106.0).map(|p| p.off), Some(0), "a hit on mapped text still resolves");
        assert_eq!(text.hit(129.0, 106.0).map(|p| p.off), Some(3), "the mapped end still resolves");
        assert_eq!(text.hit(400.0, 106.0), None, "a hit over the omitted text meets nothing");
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
}
