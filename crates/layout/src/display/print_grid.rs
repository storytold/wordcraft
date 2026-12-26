//! Text on Word's print grid ([`super::DisplayOptions::print_grid`]).
//!
//! Word lays a page out in twips but draws it on a grid. In the PDFs measured for this, which name
//! only "Microsoft Word" as their creator, as Word for Mac's do, its step is a quarter point: a
//! line's baseline, the start of its text and the advance of every glyph are whole steps. The few
//! PDFs at hand from Word for Windows have their baselines on steps of 0.12 pt (1/600 inch)
//! instead; which Word to follow is open (#6992).
//!
//! The layout stays exact; only what is drawn moves, by about half a point at most. Turned text (a
//! cell's or text box's text direction), WordArt bent to a shape, and pictures and shapes are drawn
//! where the layout has them.

use std::collections::BTreeMap;

use super::{Draw, ParaLayout, Rect, Stroke};
use wordcraft_doc::props::{Align, LineSpacing};

/// Grid steps per point.
const GRID: f32 = 4.0;
/// How far (grid steps) a glyph may end from its place in the layout before Word puts it back.
const DRIFT: f32 = 1.5;

/// To the nearest grid step, halves up.
fn round(v: f32) -> f32 {
    (v * GRID + 0.5).floor() / GRID
}

/// A glyph's advance: Word takes the whole step from a little under half of it.
fn round_advance(v: f32) -> f32 {
    (v * GRID + 17.0 / 32.0).floor() / GRID
}

/// A line's thickness: whole steps, at least one.
fn whole(v: f32) -> f32 {
    round(v).max(1.0 / GRID)
}

fn floor(v: f32) -> f32 {
    (v * GRID + 0.01).floor() / GRID
}

/// A line of text: its baseline in the layout and as drawn, and the same for the places along it
/// already settled (its start, where its runs start and end), in order along the line: a line can
/// hold any number of runs, and each draw looks its place up.
struct Row {
    base: f32,
    drawn: f32,
    places: BTreeMap<i32, (f32, f32)>,
}

impl Row {
    fn key(x: f32) -> i32 {
        (x * 64.0).round() as i32
    }

    fn settle(&mut self, at: f32, drawn: f32) {
        self.places.insert(Self::key(at), (at, drawn));
    }

    /// The settled place nearest to `x`.
    fn nearest(&self, x: f32) -> Option<(f32, f32)> {
        let k = Self::key(x);
        let (before, after) = (self.places.range(..=k).next_back(), self.places.range(k..).next());
        before.into_iter().chain(after).map(|(_, place)| *place).min_by(|a, b| (a.0 - x).abs().total_cmp(&(b.0 - x).abs()))
    }

    fn place(&self, x: f32) -> f32 {
        self.nearest(x).filter(|(at, _)| (at - x).abs() < 0.05).map_or_else(|| round(x), |(_, drawn)| drawn)
    }

    /// Something drawn at `x` around the text moves as far as the nearest settled place does.
    fn beside(&self, x: f32) -> f32 {
        round(x + self.nearest(x).map_or(0.0, |(at, drawn)| drawn - at))
    }

    /// Something at `y` keeps its distance from the baseline, in whole steps.
    fn y(&self, y: f32) -> f32 {
        self.drawn + round(y - self.base)
    }
}

/// Where Word draws the baseline of line `i`, whose top is at `top` on the page: the rounded
/// height below the rounded top, less the rounded leading and descent.
fn baseline(para: &ParaLayout, i: usize, top: f32) -> f32 {
    let Some(l) = para.lines.get(i) else { return top };
    let asc = l.baseline - l.top;
    let whole = (asc + l.text_desc + l.leading - l.height).abs() < 0.01;
    if !whole || matches!(para.rp.line_spacing, LineSpacing::Exactly(_)) {
        return round(top) + round(asc);
    }
    let bottom = round(top) + round(l.height) - round(l.leading);
    // With nothing below it, the text doesn't reach past the line's own rounded bottom.
    let room = l.leading > 0.01 || (i + 1 == para.lines.len() && para.rp.space_after > 0.0);
    let bottom = if room { bottom } else { bottom.min(round(top + l.height)) };
    bottom - round(l.text_desc)
}

/// Move `draws`, all of them line `i` of `para` drawn from `x` with its top at `top`, onto the grid.
/// Only its pictures, shapes and formatting marks stay where the layout has them.
pub(super) fn align(draws: &mut [Draw], para: &ParaLayout, i: usize, (x, top): (f32, f32)) {
    let Some(l) = para.lines.get(i) else { return };
    let from = l.xs.first().copied().unwrap_or_default();
    let start = match para.rp.align {
        Align::Center if from > l.left => {
            let text = l.right + l.left - from * 2.0;
            Some(round(x + l.left) + floor((round(l.right - l.left) - round(text)) / 2.0))
        }
        Align::Right if from > l.left => Some(floor(x + from)),
        _ => None,
    };
    let mut row = Row { base: top + l.baseline - l.top, drawn: baseline(para, i, top), places: BTreeMap::new() };
    if let Some(s) = start {
        row.settle(x + from, s);
    }
    // The glyphs first: what is drawn around them starts and ends where they do.
    for d in draws.iter_mut() {
        if let Draw::Glyphs { face, size, glyphs, x_scale, .. } = d {
            let em = face.upem.max(1.0) as f32;
            run(glyphs, |gid| face.advance(gid) as f32 * *size * *x_scale / em, *size, &mut row);
        }
    }
    let mut shape = None;
    for k in 0..draws.len() {
        // Text effects draw the outlines of the invisible glyphs that follow them.
        if let Some([Draw::Art { path, .. }, Draw::Glyphs { face, size, glyphs, synth_italic, .. }]) = draws.get_mut(k..k + 2) {
            *path = crate::wordart::glyph_path(face, *size, glyphs, *synth_italic);
        }
        match draws.get_mut(k) {
            Some(Draw::Line { x0, y0, x1, y1, width, stroke: Stroke::Solid, .. }) if y0 == y1 => {
                (*x0, *x1) = (row.beside(*x0), row.beside(*x1));
                let edge = row.y(*y0 - *width / 2.0);
                *width = whole(*width);
                *y0 = edge + *width / 2.0;
                *y1 = *y0;
            }
            // The side of a character border.
            Some(Draw::Line { x0, y0, x1, y1, width, stroke: Stroke::Solid, .. }) if x0 == x1 => {
                let edge = row.beside(*x0 - *width / 2.0);
                *width = whole(*width);
                *x0 = edge + *width / 2.0;
                *x1 = *x0;
                (*y0, *y1) = (row.y(*y0), row.y(*y1));
            }
            Some(Draw::Shape { rect, .. }) => shape = Some(*rect),
            // The X of a ticked check box stays in its frame.
            Some(Draw::Line { x0, y0, x1, y1, .. })
                if shape.is_some_and(|r: Rect| (x0.min(*x1), x0.max(*x1), *y0, *y1) == (r.x, r.right(), r.y, r.bottom())) => {}
            Some(Draw::Line { x0, y0, x1, y1, .. }) => {
                (*x0, *x1) = (row.beside(*x0), row.beside(*x1));
                *y0 += row.drawn - row.base;
                *y1 += row.drawn - row.base;
            }
            Some(Draw::Fill { rect, .. }) => {
                let (left, right) = (row.beside(rect.x), row.beside(rect.right()));
                // Shading fills the line, touching that of the next one; a fraction bar goes with the text.
                let (y, h) = if (rect.y - top).abs() < 0.01 && (rect.h - l.height).abs() < 0.01 {
                    (round(rect.y), round(rect.bottom()) - round(rect.y))
                } else {
                    (row.y(rect.y), whole(rect.h))
                };
                *rect = Rect::new(left, y, right - left, h);
            }
            _ => {}
        }
    }
}

/// Put a run's glyphs one after another by their rounded advances. One that would end too far
/// from its place in the layout goes back to that place first.
fn run(glyphs: &mut [(u32, f32, f32)], advance: impl Fn(u32) -> f32, size: f32, row: &mut Row) {
    let Some(&(_, start, _)) = glyphs.first() else { return };
    let begin = row.place(start);
    let (mut at, mut end) = (begin, start);
    for i in 0..glyphs.len() {
        let next = glyphs.get(i + 1).map(|n| n.1);
        let Some(g) = glyphs.get_mut(i) else { break };
        let own = advance(g.0);
        let step = next.map_or(own, |n| n - g.1);
        let ideal = g.1 - start + begin;
        if (at + round_advance(step) - ideal - step).abs() * GRID > DRIFT {
            at = round(ideal);
        }
        end = g.1 + step;
        *g = (g.0, at, round(g.2 + row.drawn - row.base));
        // Past a gap wider than the letters (a tab) the text starts afresh.
        at = if (step - own).abs() > size { round(ideal + step) } else { at + round_advance(step) };
    }
    row.settle(start, begin);
    row.settle(end, begin + round(end - start));
}
