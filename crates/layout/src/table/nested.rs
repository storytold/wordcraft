//! The rows of tables nested in a cell when their own table's row is split at a page's end: one
//! made tall by its paragraph spacing gets shorter when that spacing ends with the page.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use super::{CellAlign, CellItems, CellMarks, ClippedCells, NestedCut, ParaSpacing, RowLayout, shorter, text_lines, valign_offset};
use crate::boxes::ParaEdge;
use crate::placed::Placed;
use wordcraft_doc::{Path, StoryRef, para::Wrap};
use wordcraft_geom::Rect;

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
/// (`edges`), a cell's with its area, a shape or picture with its object, and all that is in a text box
/// with the outermost object around it. The others go with themselves, or with the item before them when
/// there is no telling.
pub(super) fn owners(items: &[Placed], edges: &[Option<(usize, ParaEdge)>]) -> Vec<usize> {
    let objects = Objects::of(items);
    let mut areas = Areas::default();
    let mut owners: Vec<Option<usize>> = vec![None; items.len()];
    // From the last, as a cell's area comes after all that is in the cell. Its own borders come
    // right before it.
    let mut cell = None;
    for (i, it) in items.iter().enumerate().rev() {
        let edge = edges.get(i).copied().flatten().map(|(text, _)| text);
        let owner = match it {
            _ if edge.is_some() => edge,
            Placed::Lines { .. } | Placed::Object { .. } => Some(i),
            Placed::Image { .. } | Placed::Graphic { .. } => objects.drawn_by(i).or(Some(i)),
            Placed::Cell { .. } => {
                areas.open(items, i);
                Some(i)
            }
            Placed::Fill { rect, .. } => areas.shaded_by(rect),
            Placed::Clip { rect, .. } => match super::pictured_table(it) {
                Some(table) => areas.of_table(items, rect, table),
                // A drawing canvas's members, right after the canvas.
                None => i.checked_sub(1).and_then(|k| objects.drawn_by(k)),
            },
            Placed::Shape { .. } => objects.drawn_by(i),
            Placed::Rule { .. } => cell,
        };
        cell = match it {
            Placed::Cell { .. } => Some(i),
            Placed::Rule { .. } if edge.is_none() => cell,
            _ => None,
        };
        if let Some(slot) = owners.get_mut(i) {
            *slot = owner.map(|owner| objects.around(items, owner));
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

/// The objects among some items. Neither a text box's story nor an object's place in the text tells
/// one: linked text boxes all show the first one's story, and an object in that story can be in two of
/// them. The order does: an object comes after what draws it, and what is in its text boxes after both,
/// or for one behind the text between them.
struct Objects {
    /// For each item that draws an object, and for the object itself, where that is.
    drawn: Vec<Option<usize>>,
    /// By the story shown, the last first: where the content of each object's text boxes starts, right
    /// after this item, and the object.
    boxes: HashMap<u32, Vec<(usize, usize)>>,
}

impl Objects {
    fn of(items: &[Placed]) -> Self {
        let mut found = Objects { drawn: vec![None; items.len()], boxes: HashMap::new() };
        // From the last: the object an item draws is the next one at its place in the text.
        let mut next: HashMap<(StoryRef, &[u32], usize), usize> = HashMap::new();
        for (i, it) in items.iter().enumerate().rev() {
            let (at, own) = match it {
                Placed::Object { story, path, off, .. } => ((*story, path.0.as_slice(), *off), true),
                Placed::Image { story, path, off, .. } | Placed::Graphic { story, path, off, .. } => ((*story, path.0.as_slice(), *off), false),
                Placed::Shape { object: Some(pos), .. } => ((pos.story, pos.path.0.as_slice(), pos.off), false),
                _ => continue,
            };
            if own {
                next.insert(at, i);
            }
            let Some(&object) = next.get(&at) else { continue };
            // Only the last of a group's members has the content after it.
            let last = found.drawn_by(i + 1) != Some(object);
            if let Some(slot) = found.drawn.get_mut(i) {
                *slot = Some(object);
            }
            let Some(Placed::Object { text_box, group_boxes, wrap, .. }) = items.get(object) else { continue };
            if last && own != (*wrap == Wrap::BehindText) {
                for id in text_box.iter().chain(group_boxes.iter().map(|(_, id)| id)) {
                    found.boxes.entry(*id).or_default().push((i, object));
                }
            }
        }
        found
    }

    /// The object the item `i` draws.
    fn drawn_by(&self, i: usize) -> Option<usize> {
        self.drawn.get(i).copied().flatten()
    }

    /// The outermost object whose text box the item `i` is in, or that item.
    fn around(&self, items: &[Placed], mut i: usize) -> usize {
        // Each box starts before what is in it, so this ends.
        let mut at = i;
        while let Some(
            Placed::Lines { story: StoryRef::Part(id), .. }
            | Placed::Image { story: StoryRef::Part(id), .. }
            | Placed::Graphic { story: StoryRef::Part(id), .. }
            | Placed::Object { story: StoryRef::Part(id), .. }
            | Placed::Cell { story: StoryRef::Part(id), .. },
        ) = items.get(i)
        {
            let before = |boxes: &Vec<(usize, usize)>| boxes.get(boxes.partition_point(|(start, _)| *start >= at)).copied();
            let Some((start, object)) = self.boxes.get(id).and_then(before) else { break };
            (at, i) = (start, object);
        }
        i
    }
}

/// The cells found so far from the last of some items on, by their areas: those just as big in the
/// order found, so one before those in it. Each with whether its shading is still to be found.
#[derive(Default)]
struct Areas(HashMap<[u32; 4], Vec<(usize, bool)>>);

impl Areas {
    fn key(rect: &Rect) -> [u32; 4] {
        [rect.x, rect.y, rect.w, rect.h].map(f32::to_bits)
    }

    fn open(&mut self, items: &[Placed], i: usize) {
        if let Some(Placed::Cell { rect, shaded, .. }) = items.get(i) {
            self.0.entry(Self::key(rect)).or_default().push((i, *shaded));
        }
    }

    /// The cell that the shading `rect`, before those found, is of: a cell's comes before all that is
    /// in it, so the innermost that has some and whose isn't found yet.
    fn shaded_by(&mut self, rect: &Rect) -> Option<usize> {
        let cells = self.0.get_mut(&Self::key(rect))?;
        match cells.iter_mut().rev().find(|(_, waiting)| *waiting) {
            Some((i, waiting)) => {
                *waiting = false;
                Some(*i)
            }
            None => cells.first().map(|(i, _)| *i),
        }
    }

    /// The cell of the table at `path` that the background picture `rect` is of.
    fn of_table(&self, items: &[Placed], rect: &Rect, (story, path): (StoryRef, &Path)) -> Option<usize> {
        let in_table = |i: &usize| matches!(items.get(*i), Some(Placed::Cell { story: s, table, .. }) if *s == story && table == path);
        self.0.get(&Self::key(rect))?.iter().rev().map(|(i, _)| *i).find(in_table)
    }
}

/// The highest text among a cell's `items` (its own table `own` deep) in each cell of the nested rows
/// with nothing on the page above them: those that start no lower than `start`, where its text does.
/// Moving it on would gain nothing, so it stays whatever its spacing, as in the page's own rows.
pub(super) fn first_lines(items: &[Placed], own: usize, start: f32) -> HashSet<usize> {
    let mut rows: HashSet<(StoryRef, &[u32], u32)> = HashSet::new();
    for it in items {
        if let Placed::Cell { rect, table, row, story, .. } = it
            && table.0.len() > own
            && rect.y <= start + 0.01
        {
            rows.insert((*story, table.0.as_slice(), *row as u32));
        }
    }
    let mut first: HashMap<(StoryRef, &[u32]), (f32, usize)> = HashMap::new();
    if rows.is_empty() {
        return HashSet::new();
    }
    for (i, it) in items.iter().enumerate() {
        let (Placed::Lines { story, path, .. }, Some((.., y))) = (it, text_lines(it)) else { continue };
        // Its cell and those around it: each table's path is three longer than the one it is in.
        for depth in (own + 3..path.0.len().saturating_sub(2)).step_by(3) {
            let (Some(table), Some(&[row, _]), Some(cell)) = (path.0.get(..depth), path.0.get(depth..depth + 2), path.0.get(..depth + 2)) else {
                continue;
            };
            if rows.contains(&(*story, table, row)) {
                let highest = first.entry((*story, cell)).or_insert((y, i));
                if y < highest.0 {
                    *highest = (y, i);
                }
            }
        }
    }
    first.into_values().map(|(_, i)| i).collect()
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
    /// No row ends above this.
    floor: f32,
    /// How far what follows the rows was moved up already.
    moved: f32,
    /// The items that weren't, by their index, when some were.
    stay: &'a [bool],
    /// Whether an item still needs its room.
    needed: &'a dyn Fn(usize, &Placed) -> bool,
    /// The end of the page's text, for cells not aligned any more; none when they stay aligned.
    limit: Option<f32>,
}

/// How much shorter a nested table's row can get.
struct Shorter {
    top: f32,
    bottom: f32,
    up: f32,
    /// Where each of its cells ends, and those merged from rows above that run through it.
    through: BTreeMap<(usize, usize), f32>,
    aligned: Vec<(usize, CellAlign)>,
}

/// A nested row's cell aligned as laid out.
fn align(aligned: &[(usize, CellAlign)], cell: usize) -> Option<&CellAlign> {
    aligned.iter().find(|(i, _)| *i == cell).map(|(_, al)| al)
}

/// Where the nested row `key` ends, its last cell the item `last`: with its shortest cell, as one
/// merged with cells below runs on, or where the next row starts when only such a cell is left.
fn row_end(items: &[Placed], (key, last): (&NestedKey, usize)) -> f32 {
    let area = |it: &Placed| match it {
        Placed::Cell { rect, story, table, row, .. } if (story, table) == (&key.0, &key.1) => Some((*row, *rect)),
        _ => None,
    };
    let (row, below) = items.split_at((last + 1).min(items.len()));
    let end = row.iter().filter_map(area).filter(|(r, _)| *r == key.2).map(|(_, rect)| rect.bottom()).fold(f32::MAX, f32::min);
    below.iter().filter_map(area).find(|(r, _)| *r > key.2).map_or(end, |(_, rect)| end.min(rect.y))
}

impl Closing<'_> {
    fn stays(&self, i: usize) -> bool {
        self.stay.get(i) == Some(&true)
    }

    /// Makes the nested rows `keys` in a cell of `row`, whose content `items` end at `end`, as
    /// short as what they still hold lets them, the deepest first, and moves up what follows them.
    /// `spacing` learns their new heights. `edges` are the items that are a paragraph's box.
    fn close(
        &self,
        (row, spacing): (&RowLayout, &mut Arc<ParaSpacing>),
        (items, edges): (&mut [Placed], &[Option<(usize, ParaEdge)>]),
        end: &mut Option<f32>,
        rows: &[(NestedKey, usize)],
    ) {
        if rows.is_empty() {
            return;
        }
        let owners = owners(items, edges);
        for (key, last) in rows {
            let Some((bottom, up)) = self.close_row((row, spacing), (items, &owners), (key, *last)) else { continue };
            if key.1.0.len() == self.own + 3
                && let Some(end) = end.as_mut().filter(|e| **e + self.moved >= bottom - 0.01)
            {
                *end += self.moved - up;
            }
        }
    }

    /// How much shorter the nested row `key`, whose last cell is the item `last`, can get.
    fn measure(&self, row: &RowLayout, spacing: &ParaSpacing, items: &[Placed], (key, last): (&NestedKey, usize)) -> Shorter {
        let bottom = row_end(items, (key, last));
        // A row's cells and what is in them come before its last cell.
        let items = items.get(..=last).unwrap_or(items);
        let area = |it: &Placed| match (it, place(it, key)) {
            (Placed::Cell { rect, .. }, Place::Cell { row, cell, content: false }) => Some((row, cell, rect.y, rect.bottom())),
            _ => None,
        };
        let areas: Vec<(usize, usize, f32, f32)> = items.iter().filter_map(area).collect();
        let top = areas.iter().filter(|(r, ..)| *r == key.2).fold(f32::MAX, |top, (_, _, y, _)| top.min(*y));
        let through: BTreeMap<(usize, usize), f32> =
            areas.iter().filter(|(r, _, y, b)| *r <= key.2 && *y < bottom - 0.01 && *b >= bottom - 0.01).map(|(r, c, _, b)| ((*r, *c), *b)).collect();
        let room = spacing.nested.get(key);
        let (over, margin) = room.map_or((f32::MAX, 0.0), |r| (r.over, r.bottom));
        // Aligned as laid out only while the row is whole.
        let aligned = room.filter(|r| self.limit.is_some() && (bottom - top - r.height).abs() <= 0.01).map(|r| r.aligned.clone()).unwrap_or_default();
        let clips = ClippedCells::of(row, items.iter().map(|it| (it, 0.0)), self.own);
        let mut up = (bottom - self.floor.max(top)).min(over);
        for (i, it) in items.iter().enumerate() {
            let Place::Cell { row: r, cell, content: true } = place(it, key) else { continue };
            let Some(area) = through.get(&(r, cell)) else { continue };
            let needs = match align(&aligned, cell).filter(|_| r == key.2) {
                // From the row's top, it ends on this page.
                Some(al) if self.limit.is_some_and(|limit| top + al.height <= limit + 0.01) => None,
                Some(al) => reach(row, it, &clips).map(|end| end - al.dy),
                None => reach(row, it, &clips).filter(|_| (self.needed)(i, it)),
            };
            up = up.min(needs.map_or(f32::MAX, |end| area - end - margin));
        }
        Shorter { top, bottom, up: up.max(0.0), through, aligned }
    }

    /// Makes one nested row shorter; where it ended, and how far what follows it in its cell is
    /// now above where it was laid out.
    fn close_row(
        &self,
        (row, spacing): (&RowLayout, &mut Arc<ParaSpacing>),
        (items, owners): (&mut [Placed], &[usize]),
        (key, last): (&NestedKey, usize),
    ) -> Option<(f32, f32)> {
        let Shorter { top, bottom, up, through, aligned } = self.measure(row, spacing, items, (key, last));
        if up <= 0.01 && self.moved == 0.0 {
            return None;
        }
        // Text beside a floating table.
        let clips = ClippedCells::of(row, items.iter().map(|it| (it, 0.0)), self.own);
        let reaches = |(i, it): (usize, &Placed)| {
            let moved = if self.stays(i) { 0.0 } else { self.moved };
            match place(it, key) {
                Place::Beside if it.vertical_span().0 + moved < bottom - 0.01 => reach(row, it, &clips),
                _ => None,
            }
        };
        let beside = items.iter().enumerate().filter_map(reaches).fold(f32::MIN, f32::max);
        let after = up.min(bottom - beside).max(0.0);
        // Aligned above the page's bottom margin where the row now ends with the page.
        let shown = bottom - up;
        let shown = self.limit.filter(|_| shown <= self.floor + 0.01).unwrap_or(shown);
        let places: Vec<(Place, f32)> = items.iter().map(|it| (place(it, key), it.vertical_span().0)).collect();
        for (it, owner) in items.iter_mut().zip(owners) {
            let Some((place, y)) = places.get(*owner) else { continue };
            match *place {
                Place::Beside if !self.stays(*owner) && y + self.moved >= bottom - 0.01 => it.translate(0.0, self.moved - after),
                Place::Cell { row: r, .. } if r > key.2 => it.translate(0.0, self.moved - up),
                Place::Cell { row: r, cell, content: false } => {
                    if let Some(&bottom) = through.get(&(r, cell)) {
                        raise_bottom(it, bottom, up);
                    }
                }
                Place::Cell { row: r, cell, content: true } => {
                    if let Some(al) = align(&aligned, cell).filter(|_| r == key.2) {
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
/// whose top and bottom `runs` holds for, each with the last of those: the deepest first, then the
/// lowest.
fn nested_rows<'a>(items: impl Iterator<Item = (usize, &'a Placed)>, own: usize, runs: impl Fn(f32, f32) -> bool) -> Vec<(NestedKey, usize)> {
    let mut rows: Vec<(f32, (NestedKey, usize))> = Vec::new();
    for (i, it) in items {
        let Placed::Cell { rect, table, row, story, .. } = it else { continue };
        // The last cell of a row counts even when only one before it, merged with those below, runs on.
        match rows.iter_mut().find(|(_, ((s, t, r), _))| (r, s, t) == (row, story, table)) {
            Some((_, (_, last))) => *last = i,
            None if table.0.len() > own && runs(rect.y, rect.bottom()) => {
                rows.push((rect.bottom(), ((*story, table.clone(), *row), i)));
            }
            None => {}
        }
    }
    rows.sort_by(|(a, ((_, s, _), _)), (b, ((_, t, _), _))| t.0.len().cmp(&s.0.len()).then(b.total_cmp(a)));
    rows.into_iter().map(|(_, row)| row).collect()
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
        let free = items.iter().enumerate().filter(|(i, _)| marks.whole(*i).is_none());
        let rows = nested_rows(free, own, |top, bottom| top < cut && bottom > cut + 0.01);
        let Some(part) = row.cells.get(ci).filter(|_| !rows.is_empty()) else { continue };
        let needed = |i: usize, it: &Placed| {
            !marks.held(i)
                && match it {
                    Placed::Lines { l1, .. } if text_lines(it).is_some() => splits.get(i).is_some_and(|split| split < l1),
                    Placed::Cell { rect, .. } => rect.bottom() > cut + 0.01,
                    _ => it.vertical_span().1 > limit + 0.01,
                }
        };
        let closing = Closing { own, floor: cut, moved: 0.0, stay: &[], needed: &needed, limit: Some(limit) };
        // A row can get shorter by the ones nested in it only when one of those does.
        if !rows.iter().any(|(key, last)| closing.measure(row, &row.spacing, items, (key, *last)).up > 0.01) {
            continue;
        }
        let closed = found.get_or_insert_with(|| row.clone());
        let (mut items, mut end) = (items.to_vec(), *end);
        closing.close((row, &mut closed.spacing), (&mut items, &marks.edges), &mut end, &rows);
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

/// Where an item is: its story and path, a cell's area with the cell.
fn path_of(it: &Placed) -> Option<(StoryRef, Vec<u32>)> {
    match it {
        Placed::Lines { story, path, .. }
        | Placed::Image { story, path, .. }
        | Placed::Graphic { story, path, .. }
        | Placed::Object { story, path, .. } => Some((*story, path.0.clone())),
        Placed::Cell { story, table, row, cell, .. } => Some((*story, [table.0.as_slice(), &[*row as u32, *cell as u32]].concat())),
        _ => None,
    }
}

/// A line to raise.
struct Raised {
    story: StoryRef,
    path: Vec<u32>,
    y: f32,
    /// Where each table nested in the line's cell starts and ends.
    tables: HashMap<(StoryRef, Vec<u32>), (f32, f32)>,
    /// The nested cell that ends above it and cuts it off: nothing outside follows the line.
    within: Option<Vec<u32>>,
}

impl Raised {
    /// Whether an item no higher than the line, of a cell in a table `own` deep, moves up with it:
    /// not in a nested cell beside the line's, nor beside a floating table around it, nor in one beside
    /// it. `through` are the nested rows it is in or beside.
    fn takes(&self, it: &Placed, own: usize, through: &[(NestedKey, usize)]) -> bool {
        let Some((story, path)) = path_of(it) else { return true };
        if self.within.as_ref().is_some_and(|cell| story != self.story || !path.starts_with(cell)) {
            return false;
        }
        // The first place where the paths part: a row's index, a cell's or a block's.
        let Some(at) = self.path.iter().zip(&path).position(|(a, b)| a != b).filter(|_| story == self.story) else { return true };
        if (at + 1).checked_sub(own).is_some_and(|blocks| blocks % 3 == 0) {
            let table = |path: &[u32]| path.get(..=at).and_then(|table| self.tables.get(&(story, table.to_vec()))).copied();
            let beside_line = table(&path).is_some_and(|(top, _)| top < self.y - 0.01);
            return !beside_line && table(&self.path).is_none_or(|(_, bottom)| it.vertical_span().0 >= bottom - 0.01);
        }
        let (Some(depth), Some(row), Some(its_row)) = (at.checked_sub(own + 3), self.path.get(at), path.get(at)) else { return true };
        // One in another row is beside the line when a cell is merged down.
        let runs =
            |((s, table, r), _): &(NestedKey, usize)| *s == story && path.starts_with(&table.0) && table.0.len() == at && *r == *its_row as usize;
        !(depth % 3 == 1 || (depth % 3 == 0 && (its_row < row || through.iter().any(runs))))
    }

    /// Whether the nested row `key` is around the line, or a merged cell around it runs on to it.
    fn is_in(&self, key: &NestedKey) -> bool {
        self.story == key.0 && self.path.starts_with(&key.1.0) && self.within.as_ref().is_none_or(|cell| key.1.0.starts_with(cell))
    }
}

/// Raises what is in a cell of `row` from the top `y` of the first line of the paragraph `item` down
/// by `by`, taken off the space before that line, and trims its box to `top`, where that space started.
/// `items` are the cell's content, ending at `end`. The nested rows around the line get that much
/// shorter where nothing else makes them so tall, and what follows them moves up only with them.
/// The nested cells beside the line's stay.
pub(super) fn raise_from(
    row: &RowLayout,
    spacing: &mut Arc<ParaSpacing>,
    (items, end): (&mut [Placed], &mut Option<f32>),
    (item, y, by, top): (usize, f32, f32, f32),
    own: Option<usize>,
) {
    let Some(Placed::Lines { story, path, .. }) = items.get(item) else { return };
    let (edges, own) = (super::edges_of(row, items), own.unwrap_or(0));
    let cell_above = |story: &StoryRef, path: &Path| {
        let above = items.iter().filter(|it| matches!(it, Placed::Cell { rect, table, .. } if table.0.len() > own && rect.bottom() <= y + 0.01));
        above.filter_map(path_of).filter(|(s, cell)| s == story && path.0.starts_with(cell)).map(|(_, cell)| cell).min_by_key(Vec::len)
    };
    let mut tables: HashMap<(StoryRef, Vec<u32>), (f32, f32)> = HashMap::new();
    for it in items.iter() {
        if let Placed::Cell { rect, table, story, .. } = it
            && table.0.len() > own
        {
            let (top, bottom) = tables.entry((*story, table.0.clone())).or_insert((f32::MAX, f32::MIN));
            (*top, *bottom) = (top.min(rect.y), bottom.max(rect.bottom()));
        }
    }
    let line = Raised { story: *story, path: path.0.clone(), y, tables, within: cell_above(story, path) };
    let through = nested_rows(items.iter().enumerate(), own, |top, bottom| top < y - 0.01 && bottom > y + 0.01);
    // What goes with something else moves with that: a paragraph's shading and borders with its
    // lines, and the borders of a nested table around the line stay with its area.
    let moves = |it: &Placed| it.vertical_span().0 >= y - 0.01 && line.takes(it, own, &through);
    let mut around = through.clone();
    around.retain(|(key, last)| line.is_in(key) && row_end(items, (key, *last)) > y + 0.01);
    let owners = owners(items, &edges);
    let moves: Vec<bool> = owners.iter().map(|&owner| items.get(owner).is_some_and(moves)).collect();
    for (i, it) in items.iter_mut().enumerate().filter(|(i, _)| moves.get(*i) == Some(&true)) {
        it.translate(0.0, -by);
        if edges.get(i).copied().flatten().is_some() {
            super::trim_top(it, top);
        }
    }
    let moved = if line.within.is_none() { by } else { 0.0 };
    // A floating table beside the line keeps its room.
    let clips = ClippedCells::of(row, items.iter().map(|it| (it, 0.0)), own);
    let left = || items.iter().zip(&moves).filter(|(_, moves)| !**moves).filter_map(|(it, _)| reach(row, it, &clips)).fold(f32::MIN, f32::max);
    *end = end.map(|e| if moved > 0.0 && around.is_empty() { (e - moved).max(left().min(e)) } else { e - moved });
    let stay: Vec<bool> = moves.iter().map(|moves| !moves).collect();
    let closing = Closing { own, floor: f32::MIN, moved: by, stay: &stay, needed: &|_, _| true, limit: None };
    closing.close((row, spacing), (items, &edges), end, &around);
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
