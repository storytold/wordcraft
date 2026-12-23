//! The rows of tables nested in a cell when their own table's row is split at a page's end: one
//! made tall by its paragraph spacing gets shorter when that spacing ends with the page.
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use super::{CellAlign, CellItems, CellMarks, ClippedCells, NestedCut, ParaSpacing, RowLayout, shorter, text_lines, valign_offset};
use crate::boxes::ParaEdge;
use crate::placed::Placed;
use wordcraft_doc::{Path, StoryRef, para::Wrap};

/// A nested table's row: its table's story and path, and its index.
pub(crate) type NestedKey = (StoryRef, Path, usize);

/// What the height of a nested table's row was laid out with, beyond its cells' text.
#[derive(Clone)]
pub(crate) struct NestedRoom {
    height: f32,
    /// How much taller it is than its height setting makes it; all of it without one.
    over: f32,
    /// The room it keeps below its text.
    bottom: f32,
    /// Its cells aligned to the middle or bottom.
    aligned: Vec<(usize, CellAlign)>,
}

impl ParaSpacing {
    /// Adds what a nested table's `row` knows of its paragraphs and of its own height, `exact`
    /// when that is fixed.
    pub(crate) fn nest(&mut self, row: &RowLayout, (story, table, index): (StoryRef, &[u32], usize), exact: bool) {
        self.extend(row.spacing.rooms.iter().map(|(key, room)| (key.clone(), *room)));
        self.nested.extend(row.spacing.nested.iter().map(|(key, room)| (key.clone(), room.clone())));
        // Whether there is room below the last text of a cell as tall as the row.
        let spaced = |c: &super::CellPart| {
            let text =
                row.items.get(c.content.clone()).unwrap_or(&[]).iter().rev().find(|it| matches!(it, Placed::Lines { .. } | Placed::Cell { .. }));
            c.end.is_some_and(|e| e + row.bottom >= row.height - 0.01) && text.is_some_and(|it| it.vertical_span().1 < row.height - 0.01)
        };
        self.loose |= row.spacing.loose || (!exact && row.cells.iter().any(spaced));
        let aligned: Vec<_> = row.cells.iter().enumerate().filter_map(|(i, c)| c.align.clone().map(|al| (i, al))).collect();
        if exact || row.least > 0.0 || row.bottom > 0.0 || !aligned.is_empty() {
            let over = if exact { 0.0 } else { row.height - row.least };
            self.nested.insert((story, Path(table.to_vec()), index), NestedRoom { height: row.height, over, bottom: row.bottom, aligned });
        }
    }

    /// Adds what a cell's laid-out content knows.
    pub(super) fn absorb(&mut self, cell: ParaSpacing) {
        self.extend(cell.rooms);
        self.nested.extend(cell.nested);
        self.loose |= cell.loose;
    }
}

/// The item among `items` each of them goes with: a paragraph's shading and borders with its lines
/// (`edges`), a cell's with its area, a shape and a text box's text with their object. The others
/// go with themselves, or with the item before them when there is no telling.
pub(super) fn owners(items: &[Placed], edges: &[Option<(usize, ParaEdge)>]) -> Vec<usize> {
    let area = |r: &wordcraft_geom::Rect| [r.x, r.y, r.w, r.h].map(f32::to_bits);
    let (mut areas, mut boxes) = (HashMap::new(), HashMap::new());
    for (i, it) in items.iter().enumerate() {
        match it {
            Placed::Cell { rect, .. } => {
                areas.insert(area(rect), i);
            }
            Placed::Object { rect, text_box, group_boxes, .. } => {
                areas.insert(area(rect), i);
                boxes.extend(text_box.iter().copied().chain(group_boxes.iter().map(|(_, id)| *id)).map(|id| (id, i)));
            }
            _ => {}
        }
    }
    let in_box = |story: &StoryRef| if let StoryRef::Part(id) = story { boxes.get(id).copied() } else { None };
    let mut owners: Vec<Option<usize>> = Vec::with_capacity(items.len());
    for (i, it) in items.iter().enumerate() {
        owners.push(match it {
            Placed::Lines { story, .. }
            | Placed::Image { story, .. }
            | Placed::Graphic { story, .. }
            | Placed::Object { story, .. }
            | Placed::Cell { story, .. } => Some(in_box(story).unwrap_or(i)),
            Placed::Fill { rect, .. } | Placed::Shape { rect, .. } | Placed::Clip { rect, .. } => areas.get(&area(rect)).copied(),
            Placed::Rule { .. } => None,
        });
    }
    // A cell's own borders come right before its area.
    let mut cell = None;
    for (i, it) in items.iter().enumerate().rev() {
        let edge = edges.get(i).copied().flatten().map(|(k, _)| k);
        match it {
            Placed::Cell { .. } => cell = owners.get(i).copied().flatten(),
            Placed::Rule { .. } if edge.is_none() => {
                if let Some(owner) = owners.get_mut(i) {
                    *owner = cell;
                }
            }
            _ => cell = None,
        }
        if let Some(k) = edge {
            let text = owners.get(k).copied().flatten().or(Some(k));
            if let Some(owner) = owners.get_mut(i) {
                *owner = text;
            }
        }
    }
    let mut last = 0;
    owners
        .into_iter()
        .map(|owner| {
            last = owner.unwrap_or(last);
            last
        })
        .collect()
}

/// Where an item stands to a row of a nested table.
enum Place {
    /// In another cell than the table.
    Apart,
    /// In the table's cell, outside the table.
    Beside,
    /// The area of a cell of the table, or something in that cell.
    Cell { row: usize, cell: usize, content: bool },
}

fn place(it: &Placed, (story, table, _): &NestedKey) -> Place {
    let (own, path, area) = match it {
        Placed::Lines { story, path, .. }
        | Placed::Image { story, path, .. }
        | Placed::Graphic { story, path, .. }
        | Placed::Object { story, path, .. } => (story, &path.0, None),
        Placed::Cell { story, table, row, cell, .. } => (story, &table.0, Some((*row, *cell))),
        _ => return Place::Apart,
    };
    let Some((_, around)) = table.0.split_last() else { return Place::Apart };
    if own != story || !path.starts_with(around) {
        return Place::Apart;
    }
    if !path.starts_with(&table.0) {
        return Place::Beside;
    }
    match (area, path.get(table.0.len()..)) {
        (Some((row, cell)), Some([])) => Place::Cell { row, cell, content: false },
        (_, Some(&[row, cell, ..])) => Place::Cell { row: row as usize, cell: cell as usize, content: true },
        _ => Place::Beside,
    }
}

/// What making nested rows shorter goes by.
struct Closing<'a> {
    own: usize,
    owners: Vec<usize>,
    /// No row ends above this.
    floor: f32,
    /// How far what follows the rows was moved up already.
    moved: f32,
    /// Whether an item still needs its room.
    needed: &'a dyn Fn(usize, &Placed) -> bool,
    /// The end of the page's text, for cells not aligned any more; none when they stay aligned.
    limit: Option<f32>,
}

impl Closing<'_> {
    /// Makes the nested rows `keys` in a cell of `row`, whose content `items` end at `end`, as
    /// short as what they still hold lets them, the deepest first, and moves up what follows them.
    /// `spacing` learns their new heights. Whether anything changed.
    fn close(&self, row: &RowLayout, spacing: &mut Arc<ParaSpacing>, items: &mut [Placed], end: &mut Option<f32>, keys: &[NestedKey]) -> bool {
        let mut closed = false;
        for key in keys {
            let Some((bottom, up)) = self.close_row(row, spacing, items, key) else { continue };
            closed = true;
            if key.1.0.len() == self.own + 3
                && let Some(end) = end.as_mut().filter(|e| **e + self.moved >= bottom - 0.01)
            {
                *end += self.moved - up;
            }
        }
        closed
    }

    /// Makes one nested row shorter; where it ended, and how far what follows it in its cell is
    /// now above where it was laid out.
    fn close_row(&self, row: &RowLayout, spacing: &mut Arc<ParaSpacing>, items: &mut [Placed], key: &NestedKey) -> Option<(f32, f32)> {
        let area = |it: &Placed| match (it, place(it, key)) {
            (Placed::Cell { rect, .. }, Place::Cell { row, cell, content: false }) => Some((row, cell, rect.y, rect.bottom())),
            _ => None,
        };
        let areas: Vec<(usize, usize, f32, f32)> = items.iter().filter_map(area).collect();
        // One merged with cells below runs on past the row.
        let (top, bottom) =
            areas.iter().filter(|(r, ..)| *r == key.2).fold((f32::MAX, f32::MAX), |(top, bottom), (_, _, y, b)| (top.min(*y), bottom.min(*b)));
        let through: BTreeMap<(usize, usize), f32> =
            areas.iter().filter(|(r, _, y, b)| *r <= key.2 && *y < bottom - 0.01 && *b >= bottom - 0.01).map(|(r, c, _, b)| ((*r, *c), *b)).collect();
        let room = spacing.nested.get(key).cloned();
        let (over, margin) = room.as_ref().map_or((f32::MAX, 0.0), |r| (r.over, r.bottom));
        // Aligned as laid out only while the row is whole.
        let aligned = room.filter(|r| self.limit.is_some() && (bottom - top - r.height).abs() <= 0.01).map(|r| r.aligned).unwrap_or_default();
        let align = |r: usize, c: usize| aligned.iter().find(|(i, _)| r == key.2 && *i == c).map(|(_, al)| al);
        let clips = ClippedCells::of(row, items.iter().map(|it| (it, 0.0)), self.own);
        let mut up = (bottom - self.floor.max(top)).min(over);
        let mut beside = f32::MIN;
        for (i, it) in items.iter().enumerate() {
            if self.owners.get(i) != Some(&i) {
                continue;
            }
            match place(it, key) {
                Place::Cell { row: r, cell, content: true } => {
                    let Some(area) = through.get(&(r, cell)) else { continue };
                    let needs = match align(r, cell) {
                        // From the row's top, it ends on this page.
                        Some(al) if self.limit.is_some_and(|limit| top + al.height <= limit + 0.01) => None,
                        Some(al) => reach(row, it, &clips).map(|end| end - al.dy),
                        None => reach(row, it, &clips).filter(|_| (self.needed)(i, it)),
                    };
                    up = up.min(needs.map_or(f32::MAX, |end| area - end - margin));
                }
                // Text beside a floating table.
                Place::Beside if it.vertical_span().0 + self.moved < bottom - 0.01 => {
                    beside = beside.max(reach(row, it, &clips).unwrap_or(f32::MIN));
                }
                _ => {}
            }
        }
        let up = up.max(0.0);
        if up <= 0.01 && self.moved == 0.0 {
            return None;
        }
        let after = up.min(bottom - beside).max(0.0);
        // Aligned above the page's bottom margin where the row now ends with the page.
        let shown = bottom - up;
        let shown = self.limit.filter(|_| shown <= self.floor + 0.01).unwrap_or(shown);
        let places: Vec<(Place, f32)> = items.iter().map(|it| (place(it, key), it.vertical_span().0)).collect();
        for (it, owner) in items.iter_mut().zip(&self.owners) {
            let Some((place, y)) = places.get(*owner) else { continue };
            match *place {
                Place::Beside if y + self.moved >= bottom - 0.01 => it.translate(0.0, self.moved - after),
                Place::Cell { row: r, .. } if r > key.2 => it.translate(0.0, self.moved - up),
                Place::Cell { row: r, cell, content: false } => {
                    if let Some(&bottom) = through.get(&(r, cell)) {
                        raise_bottom(it, bottom, up);
                    }
                }
                Place::Cell { row: r, cell, content: true } => {
                    if let Some(al) = align(r, cell) {
                        it.translate(0.0, valign_offset(al.valign, shown - top, al.height) - al.dy);
                    }
                }
                _ => {}
            }
        }
        if let Some(room) = Arc::make_mut(spacing).nested.get_mut(key) {
            room.over -= up;
        }
        Some((bottom, after))
    }
}

/// Where text (with its space after), an object or a nested cell ends, or the cell that cuts it off
/// above; `None` for what takes no room.
fn reach(row: &RowLayout, it: &Placed, clips: &ClippedCells) -> Option<f32> {
    let (bottom, story, path) = match it {
        Placed::Lines { para, l1, story, path, .. } => {
            let after = if *l1 == para.lines.len() && it.turned_bounds().is_none() { super::para_room(row, it)[1] } else { 0.0 };
            (it.vertical_span().1 + after, story, path)
        }
        Placed::Object { wrap: Wrap::BehindText | Wrap::InFrontOfText, .. } => return None,
        Placed::Object { rect, story, path, .. } | Placed::Cell { rect, story, table: path, .. } => (rect.bottom(), story, path),
        _ => return None,
    };
    Some(clips.around(*story, &path.0).map_or(bottom, |clip| bottom.min(clip)))
}

/// Moves up by `up` the end of a cell's shading, picture, border or area `it` where that is the
/// cell's own `bottom`.
fn raise_bottom(it: &mut Placed, bottom: f32, up: f32) {
    let at_end = |y: f32| y >= bottom - 0.01;
    match it {
        Placed::Cell { rect, .. } if at_end(rect.bottom()) => rect.h -= up,
        Placed::Fill { rect, .. } | Placed::Clip { rect, .. } if at_end(rect.bottom()) => {
            if let Some(shorter) = shorter(std::slice::from_ref(it), up).pop() {
                *it = shorter;
            }
        }
        Placed::Rule { y0, y1, .. } => {
            for y in [y0, y1] {
                *y -= if at_end(*y) { up } else { 0.0 };
            }
        }
        _ => {}
    }
}

/// The rows of tables nested in a cell (its own table `own` deep) that have a cell among `items`
/// whose top and bottom `runs` holds for: the deepest first, then the lowest.
fn nested_rows<'a>(items: impl Iterator<Item = &'a Placed>, own: usize, runs: impl Fn(f32, f32) -> bool) -> Vec<NestedKey> {
    let mut rows: Vec<(f32, NestedKey)> = Vec::new();
    for it in items {
        let Placed::Cell { rect, table, row, story, .. } = it else { continue };
        if table.0.len() > own && runs(rect.y, rect.bottom()) && !rows.iter().any(|(_, (s, t, r))| (s, t, r) == (story, table, row)) {
            rows.push((rect.bottom(), (*story, table.clone(), *row)));
        }
    }
    rows.sort_by(|(a, (_, s, _)), (b, (_, t, _))| t.0.len().cmp(&s.0.len()).then(b.total_cmp(a)));
    rows.into_iter().map(|(_, key)| key).collect()
}

/// `row`, split at `cut`, with the nested rows the cut runs through as tall as what goes on in them
/// needs, or their own minimum: the space after text that stays ends with the page, as it does in
/// the page's own rows. `None` when no nested row is taller. `cells` are its cells' items, `splits`
/// where each splits and `ends` where each one's content ends.
pub(super) fn end_spacing(
    row: &RowLayout,
    (cells, marks, splits): (&CellItems, &[CellMarks], &[Vec<usize>]),
    (cuts, ends): (&[Option<NestedCut>], &[Option<f32>]),
    (cut, limit, own): (f32, f32, usize),
) -> Option<RowLayout> {
    let mut found: Option<RowLayout> = None;
    for (ci, ((items, marks), ((splits, nested), end))) in cells.iter().zip(marks).zip(splits.iter().zip(cuts).zip(ends)).enumerate() {
        let (cut, limit) = nested.as_ref().map_or((cut, limit), |n| (n.top, n.top));
        let free = items.iter().enumerate().filter(|(i, _)| !marks.held(*i)).map(|(_, it)| it);
        let keys = nested_rows(free, own, |top, bottom| top < cut && bottom > cut + 0.01);
        let Some(part) = row.cells.get(ci).filter(|_| !keys.is_empty()) else { continue };
        let needed = |i: usize, it: &Placed| {
            !marks.held(i)
                && match it {
                    Placed::Lines { l1, .. } if text_lines(it).is_some() => splits.get(i).is_some_and(|split| split < l1),
                    Placed::Cell { rect, .. } => rect.bottom() > cut + 0.01,
                    _ => it.vertical_span().1 > limit + 0.01,
                }
        };
        let closing = Closing { own, owners: owners(items, &marks.edges), floor: cut, moved: 0.0, needed: &needed, limit: Some(limit) };
        let (mut items, mut end) = (items.to_vec(), *end);
        let mut spacing = found.as_ref().map_or_else(|| row.spacing.clone(), |closed| closed.spacing.clone());
        if !closing.close(row, &mut spacing, &mut items, &mut end, &keys) {
            continue;
        }
        let closed = found.get_or_insert_with(|| row.clone());
        closed.spacing = spacing;
        if let Some(slot) = closed.items.get_mut(part.items.clone()) {
            slot.clone_from_slice(&items);
        }
        if let Some(part) = closed.cells.get_mut(ci) {
            (part.end, part.align) = (end, None);
        }
    }
    let mut closed = found?;
    closed.shorten(row);
    Some(closed)
}

/// Raises what is in a cell of `row` from the first line's top `y` down by `by`, taken off the
/// space before that line, and trims the paragraph's box to `top`, where that space started.
/// `items` are the cell's content, ending at `end`. The nested rows around the line get that much
/// shorter where nothing else makes them so tall, and what follows them moves up only with them.
pub(super) fn raise_from(
    row: &RowLayout,
    spacing: &mut Arc<ParaSpacing>,
    (items, end): (&mut [Placed], &mut Option<f32>),
    (y, by, top): (f32, f32, f32),
    own: Option<usize>,
) {
    let edges = super::edges_of(row, items);
    let around = own.map(|own| nested_rows(items.iter(), own, |top, bottom| top < y - 0.01 && bottom > y + 0.01)).unwrap_or_default();
    let owners = if around.is_empty() { Vec::new() } else { owners(items, &edges) };
    for (i, it) in items.iter_mut().enumerate() {
        // A paragraph's shading and borders go with its lines, none of them above this one's; the
        // borders and area of a nested table around the line stay.
        let edge = edges.get(i).copied().flatten().is_some();
        if edge || it.vertical_span().0 >= y - 0.01 {
            it.translate(0.0, -by);
        }
        if edge {
            super::trim_top(it, top);
        }
    }
    *end = end.map(|e| e - by);
    let closing = Closing { own: own.unwrap_or(0), owners, floor: f32::MIN, moved: by, needed: &|_, _| true, limit: None };
    closing.close(row, spacing, items, end, &around);
}

impl RowLayout {
    /// Where the lowest of its cells' content and its minimum height end it; nothing for a cell
    /// merged with those below, whose text runs on.
    fn needs(&self) -> f32 {
        let needs = |c: &super::CellPart| {
            let content = || self.items.get(c.content.clone()).unwrap_or(&[]).iter().map(|it| it.vertical_span().1).reduce(f32::max);
            // Without the alignment that lines a cell up with the row's end.
            let end = c.end.map(|end| end - c.align.as_ref().map_or(0.0, |al| al.dy));
            let end = if super::merged_down(self, c) { None } else { end.or_else(content) };
            end.map(|end| end + self.bottom)
        };
        self.cells.iter().filter_map(needs).fold(self.least, f32::max)
    }

    /// Makes the row, whose cells hold less than in `before`, as tall as they need now, if they
    /// made it so tall: what ends with the row ends higher.
    pub(super) fn shorten(&mut self, before: &RowLayout) {
        let up = self.height - self.needs().max(4.0);
        if up <= 0.01 || before.needs() < before.height - 0.01 {
            return;
        }
        self.shorten_to(self.height - up);
    }

    /// Makes the row `height` tall: what ends with it ends higher, and what is aligned to its middle
    /// or bottom moves up.
    pub(super) fn shorten_to(&mut self, height: f32) {
        let (bottom, up) = (self.height, self.height - height);
        let merged: Vec<bool> = self.cells.iter().map(|c| super::merged_down(self, c)).collect();
        self.height = height;
        for i in 0..self.cells.len() {
            let Some(mut part) = self.cells.get(i).cloned() else { continue };
            if merged.get(i) == Some(&false)
                && let Some(al) = &mut part.align
            {
                let dy = valign_offset(al.valign, self.height, al.height);
                self.items.get_mut(part.content.clone()).into_iter().flatten().for_each(|it| it.translate(0.0, dy - al.dy));
                part.end = part.end.map(|end| end + dy - al.dy);
                al.dy = dy;
            }
            for k in part.items.clone().filter(|k| !part.content.contains(k)) {
                if let Some(it) = self.items.get_mut(k) {
                    raise_bottom(it, bottom, up);
                }
            }
            if let Some(slot) = self.cells.get_mut(i) {
                *slot = part;
            }
        }
        self.merge.top = shorter(&self.merge.top, up);
        self.merge.end = super::at_y(&self.merge.end, self.height);
    }
}
