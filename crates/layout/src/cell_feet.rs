//! What the lines in a table row's cells need below them on the page the row is split on.
//! The split (`table::split_row`) and the look ahead for a nested table's header rows
//! (`table_flow::nested_keeps`) both ask here, so they agree on what stays.

use std::collections::BTreeMap;

use wordcraft_doc::StoryRef;

use crate::table::{line_foot, line_split, text_lines};
use crate::{CellFoot, ParaLayout, Placed};

/// A nested cell: its story, its table's path, its row and its number in the row.
type CellKey<'a> = (StoryRef, &'a [u32], u32, u32);

/// The nested cells around `path`, outermost first, in a row of a table whose own path is `own`
/// long: a path goes table, row, cell, table, row, cell, … paragraph (or table).
pub(crate) fn nested_cells(path: &[u32], own: usize) -> impl Iterator<Item = (&[u32], u32, u32)> {
    (own + 3..path.len().saturating_sub(2)).step_by(3).map_while(|depth| Some((path.get(..depth)?, *path.get(depth)?, *path.get(depth + 1)?)))
}

/// A cell's foot, and where its lowest text ends: the paragraph ending there is its last.
struct Foot {
    foot: CellFoot,
    lowest: f32,
}

/// The feet of a cell of the row being split and of the cells nested in it. Word keeps the space
/// after a cell's last paragraph and the cell's bottom margin on the page with the text, for a
/// nested cell as for one of the row's own, whatever follows the nested table (measured in Word
/// for Windows 16.0, modes 14 and 15).
pub(crate) struct CellFeet<'a> {
    own: usize,
    end: Option<f32>,
    lowest: f32,
    nested: BTreeMap<CellKey<'a>, Foot>,
}

impl<'a> CellFeet<'a> {
    /// The feet in a cell holding `items`, whose content ends at `end`, of a table whose path is
    /// `own` long.
    pub(crate) fn new(items: &'a [Placed], own: usize, end: Option<f32>) -> Self {
        let mut nested = BTreeMap::new();
        for it in items {
            if let Placed::Cell { table, row, cell, story, foot: Some(foot), .. } = it
                && table.0.len() > own
                && let (Ok(row), Ok(cell)) = (u32::try_from(*row), u32::try_from(*cell))
            {
                nested.insert((*story, table.0.as_slice(), row, cell), Foot { foot: *foot, lowest: f32::MIN });
            }
        }
        let mut lowest = f32::MIN;
        for it in items {
            let Some(bottom) = text_lines(it).and_then(|(p, l0, l1, y)| crate::item_bottom(y, p, l0, l1)) else { continue };
            lowest = lowest.max(bottom);
            if let Placed::Lines { story, path, .. } = it
                && !nested.is_empty()
            {
                for (table, row, cell) in nested_cells(&path.0, own) {
                    if let Some(f) = nested.get_mut(&(*story, table, row, cell)) {
                        f.lowest = f.lowest.max(bottom);
                    }
                }
            }
        }
        Self { own, end, lowest, nested }
    }

    /// The room kept below the nested cells around `path`.
    pub(crate) fn below(&self, story: StoryRef, path: &[u32]) -> f32 {
        nested_cells(path, self.own).filter_map(|(t, r, c)| self.nested.get(&(story, t, r, c))).map(|f| f.foot.below).sum()
    }

    /// What the lines of `it` need below them.
    pub(crate) fn room(&self, it: &Placed) -> LineRoom {
        let (Placed::Lines { story, path, .. }, Some((para, l0, l1, y))) = (it, text_lines(it)) else { return LineRoom::default() };
        // A cell's last paragraph ends with the cell's content (its space after).
        let bottom = crate::item_bottom(y, para, l0, l1).filter(|_| l1 == para.lines.len());
        let last = |lowest: f32| bottom.is_some_and(|b| b >= lowest - 0.01);
        let mut room = LineRoom { end: self.end.filter(|_| last(self.lowest)), below: 0.0 };
        if self.nested.is_empty() {
            return room;
        }
        for (t, r, c) in nested_cells(&path.0, self.own) {
            let Some(f) = self.nested.get(&(*story, t, r, c)) else { continue };
            room.below += f.foot.below;
            // The cells around this one keep nothing of its own margin.
            room.end = room.end.map(|e| e - f.foot.below);
            if last(f.lowest) {
                room.end = Some(room.end.map_or(f.foot.end, |e| e.max(f.foot.end)));
            }
        }
        room
    }

    /// Moves on whole each nested row in `items` that a page ending at `limit` would leave with an
    /// empty cell whose content starts above it, as Word does (measured, as above): the lines from
    /// its top on stay out of `splits`. Returns the top of the highest such row. `anywhere`: also
    /// one with nothing above it in its outer cell, when that cell can move on itself.
    /// shortcut: what is beside such a row in another cell of a table around it moves on from the
    /// same height, where Word breaks each cell by itself.
    pub(crate) fn move_torn_rows(&self, items: &[Placed], splits: &mut [usize], limit: f32, anywhere: bool) -> Option<f32> {
        let mut from = None;
        while let Some(top) = self.torn_row(items, splits, limit).filter(|&t| from.is_none_or(|f| t < f)) {
            let stays = |(it, &split): (&Placed, &usize)| text_lines(it).is_some_and(|(_, l0, _, y)| split > l0 && y < top - 0.01);
            if !anywhere && !items.iter().zip(splits.iter()).any(stays) {
                break;
            }
            for (it, split) in items.iter().zip(splits.iter_mut()) {
                if let Some((_, l0, _, y)) = text_lines(it)
                    && y >= top - 0.01
                {
                    *split = l0;
                }
            }
            from = Some(top);
        }
        from
    }

    /// The top of the highest nested row left with such an empty cell.
    fn torn_row(&self, items: &[Placed], splits: &[usize], limit: f32) -> Option<f32> {
        if self.nested.is_empty() {
            return None;
        }
        // Only a line that moves on though it starts above the limit can leave its cell empty.
        let started =
            |(it, &split): (&Placed, &usize)| text_lines(it).is_some_and(|(p, l0, _, y)| split == l0 && content_top(p, l0, y) < limit - 0.01);
        if !items.iter().zip(splits).any(started) {
            return None;
        }
        // Each nested cell's content top, and whether any of its lines stays.
        let mut cells: BTreeMap<CellKey<'_>, (f32, bool)> = BTreeMap::new();
        for (it, &split) in items.iter().zip(splits) {
            let (Placed::Lines { story, path, .. }, Some((para, l0, _, y))) = (it, text_lines(it)) else { continue };
            for (t, r, c) in nested_cells(&path.0, self.own) {
                let cell = cells.entry((*story, t, r, c)).or_insert((f32::MAX, false));
                *cell = (cell.0.min(content_top(para, l0, y)), cell.1 || split > l0);
            }
        }
        let torn = |story: StoryRef, table: &[u32], row: usize| {
            let Ok(row) = u32::try_from(row) else { return false };
            cells.range((story, table, row, 0)..=(story, table, row, u32::MAX)).any(|(_, &(top, stays))| !stays && top < limit - 0.01)
        };
        items
            .iter()
            .filter_map(|it| match it {
                Placed::Cell { rect, table, row, story, .. } if table.0.len() > self.own && torn(*story, &table.0, *row) => Some(rect.y),
                _ => None,
            })
            .min_by(f32::total_cmp)
    }
}

/// Where the content starting with line `l0` of `para`, its top at `y`, starts: above the space
/// before the paragraph.
pub(crate) fn content_top(para: &ParaLayout, l0: usize, y: f32) -> f32 {
    if l0 == 0 { y - para.rp.space_before.max(0.0) } else { y }
}

/// What a paragraph's lines in a cell need below them on their page.
#[derive(Clone, Copy, Default)]
pub(crate) struct LineRoom {
    /// Where the cell's content ends, when the paragraph is its last.
    end: Option<f32>,
    /// The bottom margins and borders of the nested cells around it.
    below: f32,
}

impl LineRoom {
    /// The same for a paragraph moved up by `dy`.
    pub(crate) fn moved_up(self, dy: f32) -> Self {
        Self { end: self.end.map(|e| e - dy), ..self }
    }

    /// [`line_split`] of `para` with this room below its lines.
    pub(crate) fn split(self, para: &ParaLayout, lines: (usize, usize), y: f32, limit: f32, first: bool) -> usize {
        line_split(para, lines, y, limit - self.below, self.end, first)
    }

    /// Where a page must end for all the lines to stay.
    pub(crate) fn bottom(self, para: &ParaLayout, (l0, l1): (usize, usize), y: f32) -> f32 {
        l1.checked_sub(1).and_then(|k| line_foot(para, (l0, k), y, self.end)).unwrap_or(y) + self.below
    }
}
