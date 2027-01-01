//! Borders and Shading › Apply to: Cell or Table (#2428): each line around and between the cells of a block set on
//! its own, and those lines read back for the dialog.

use std::collections::HashMap;

use super::cells::{cell, in_one_table};
use super::layout::{BlockCell, block_cells, covers, set_block_lines, side};
use super::{Border, BorderStyle, Borders, CmdError, CmdResult, Session, Table, Value, grid_cols, sel_result};
use crate::CellRange;
use crate::cmd::para::border_side;

const NIL: Border = Border { style: BorderStyle::None, width: 0.0, color: None, space: 0.0 };

/// What a line looks like; `None` for no line.
fn look(b: Option<Border>) -> Option<(BorderStyle, f32, Option<super::Rgb>)> {
    b.filter(Border::is_visible).map(|b| (b.style, b.width, b.color))
}

/// Every cell of `t` as one block.
fn whole_table(t: &Table, story: super::StoryRef, table: super::Path) -> CellRange {
    let last = t.rows.iter().enumerate().filter_map(|(r, row)| Some(grid_cols(t, r, row.cells.len().checked_sub(1)?).1)).max();
    CellRange { story, table, rows: (0, t.rows.len().saturating_sub(1)), cols: (0, last.unwrap_or(0)), stream: true }
}

/// The block a command works on: every cell of the caret's table (`whole`), or the whole cells selected, else those
/// from the one the selection starts in to the caret's.
fn block(s: &Session, whole: bool) -> Result<CellRange, CmdError> {
    let (table, r, c) = cell(s)?;
    let story = s.sel.focus.story;
    let t = s.doc.table(story, &table).ok_or_else(|| CmdError::Disabled("the cursor isn't in a table".into()))?;
    if whole {
        return Ok(whole_table(t, story, table));
    }
    if let Some(range) = s.cell_range().filter(|x| x.story == story && x.table == table) {
        return Ok(range.clone());
    }
    let (mut rows, mut cols) = ((r, r), grid_cols(t, r, c));
    if let Some((_, ar, ac)) = s.sel.anchor.path.cell().filter(|_| in_one_table(s)) {
        let (a, z) = grid_cols(t, ar, ac);
        rows = (r.min(ar), r.max(ar));
        cols = (cols.0.min(a), cols.1.max(z));
    }
    Ok(CellRange { story, table, rows, cols, stream: false })
}

/// The line of `lines` on side `i` (top, left, bottom, right) of a cell: the block's own there, or its inside line.
fn line_at(lines: &Borders, i: usize, on_edge: bool) -> Option<Border> {
    match (on_edge, i) {
        (true, _) => side(lines, i),
        (false, 0 | 2) => lines.between,
        (false, _) => lines.inside_v,
    }
}

/// The sides a `sides` object can name.
const SIDES: [&str; 6] = ["top", "left", "bottom", "right", "insideH", "insideV"];

/// Refuses a `sides` value with a name or value `table.borders` can't read: a side not named is cleared, so a misspelled
/// one would take lines away without a word.
fn check(sides: &Value) -> Result<(), CmdError> {
    let bad = |why: String| Err(CmdError::Params(why));
    let Some(sides) = sides.as_object() else { return bad("`sides` is an object".into()) };
    for (name, line) in sides {
        if !SIDES.contains(&name.as_str()) {
            return bad(format!("unknown side `{name}` ({})", SIDES.join("|")));
        }
        if line.as_str() == Some("keep") {
            continue;
        }
        let Some(props) = line.as_object() else { return bad(format!("side `{name}` is an object or \"keep\", not {line}")) };
        for (key, x) in props {
            let readable = match key.as_str() {
                // `from_ooxml` reads a style it doesn't know as a single line.
                "style" => x.as_str().is_some_and(|x| x == "single" || BorderStyle::from_ooxml(x) != BorderStyle::Single),
                "width" => crate::p::f32(line, "width").is_some(),
                "color" => x.is_null() || x.as_str().is_some_and(|x| super::Rgb::parse(x).is_some()),
                _ => return bad(format!("unknown `{key}` in side `{name}` (style|width|color)")),
            };
            if !readable {
                return bad(format!("side `{name}` can't have the {key} {x}"));
            }
        }
    }
    Ok(())
}

/// `table.borders` with `sides`: the lines it names around and between the cells of the block, no line on those it
/// doesn't name, and those that are `"keep"` as they are.
pub(super) fn set(s: &mut Session, sides: &Value, whole: bool) -> CmdResult {
    check(sides)?;
    // `None` keeps the line.
    let named = |k: &str| (sides.get(k).and_then(Value::as_str) != Some("keep")).then(|| border_side(sides, k, 0.0).unwrap_or(NIL));
    let lines = Borders {
        top: named("top"),
        left: named("left"),
        bottom: named("bottom"),
        right: named("right"),
        between: named("insideH"),
        inside_v: named("insideV"),
    };
    let range = block(s, whole)?;
    let t = s.doc.table(range.story, &range.table).ok_or_else(|| CmdError::Disabled("the cursor isn't in a table".into()))?;
    let cells = block_cells(t, &range);
    if !whole {
        return set_block_lines(s, &range, &cells, |_, i, on_edge| line_at(&lines, i, on_edge));
    }
    // The line each side of each cell is to show, then the table's borders for all of them. A line of the table style's
    // header row or of a row's exceptions wins over the table's, and a kept line can differ from cell to cell: only
    // those cells get borders of their own.
    let was = wordcraft_layout::CellBorders::new(&s.doc, t);
    let sides_of = |&(r, c, edge): &BlockCell| (0..4).map(move |i| (r, c, i, edge[i]));
    let mut wanted: HashMap<(usize, usize, usize), Border> = cells
        .iter()
        .flat_map(sides_of)
        .map(|(r, c, i, on_edge)| ((r, c, i), line_at(&lines, i, on_edge).or_else(|| side(&was.of(r, c), i)).unwrap_or(NIL)))
        .collect();
    let t = s.doc.table_mut(range.story, &range.table)?;
    let old = t.props.borders.unwrap_or_default();
    t.props.borders = Some(Borders {
        top: lines.top.or(old.top),
        left: lines.left.or(old.left),
        bottom: lines.bottom.or(old.bottom),
        right: lines.right.or(old.right),
        between: lines.between.or(old.between),
        inside_v: lines.inside_v.or(old.inside_v),
    });
    for cl in t.rows.iter_mut().flat_map(|r| &mut r.cells) {
        cl.props.borders = None;
    }
    if let Some(t) = s.doc.table(range.story, &range.table) {
        let now = wordcraft_layout::CellBorders::new(&s.doc, t);
        wanted.retain(|&(r, c, i), line| look(side(&now.of(r, c), i)) != look(Some(*line)));
    }
    if wanted.is_empty() {
        super::touch_cells(s, &range.table)?;
        return sel_result(s);
    }
    set_block_lines(s, &range, &cells, |(r, c), i, _| wanted.get(&(r, c, i)).copied())
}

/// Whether the vertically merged cell that cell `c` of row `r` is part of goes on in the next row.
fn merged_below(t: &Table, r: usize, c: usize) -> bool {
    let below = t.cell_at_grid(r + 1, t.grid_col(r, c)).and_then(|c| t.rows.get(r + 1)?.cells.get(c));
    below.is_some_and(|x| x.props.vmerge == wordcraft_doc::props::VMerge::Continue)
}

/// The cells across side `i` (top, left, bottom, right) of cell (`r`, `c`), also those that reach past it.
fn facing(t: &Table, r: usize, c: usize, i: usize) -> Vec<(usize, usize)> {
    let row = match i {
        0 => r.checked_sub(1),
        2 => Some(r + 1),
        _ => Some(r),
    };
    let Some((r2, cells)) = row.and_then(|r2| Some((r2, &t.rows.get(r2)?.cells))) else { return Vec::new() };
    let (a, z) = grid_cols(t, r, c);
    let meets = |c2: usize| match i {
        1 => c2 + 1 == c,
        3 => c2 == c + 1,
        _ => {
            let (a2, z2) = grid_cols(t, r2, c2);
            a2 <= z && z2 >= a
        }
    };
    (0..cells.len()).filter(|&c2| meets(c2)).map(|c2| (r2, c2)).collect()
}

/// The lines a block of cells shows, for Borders and Shading.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BlockLines {
    /// The lines that look the same all along.
    pub lines: Borders,
    /// The lines that run along only a part, or change on the way: top, left, bottom, right, inside horizontal,
    /// inside vertical.
    pub partly: [bool; 6],
    /// Whether the block has lines between rows, and between columns.
    pub inside: [bool; 2],
}

/// The lines around and between the selected cells (or the caret's), or with `whole` the caret's table's, as they are
/// drawn. `None` when the selection isn't inside one table.
pub fn block_lines(s: &Session, whole: bool) -> Option<BlockLines> {
    let range = block(s, whole).ok().filter(|_| in_one_table(s))?;
    let t = s.doc.table(range.story, &range.table)?;
    let cells = block_cells(t, &range);
    let resolved = wordcraft_layout::CellBorders::new(&s.doc, t);
    let line = |r: usize, c: usize, i: usize| side(&resolved.of(r, c), i).filter(Border::is_visible);
    // A side shows the cell's own line, or those the cells across it draw there, which can differ.
    let shown = |r: usize, c: usize, i: usize| {
        let across = || {
            let cells = facing(t, r, c, i);
            // There is no line where no cell lies across: at the table's edge, and beside the grid columns a row skips
            // (`w:gridBefore`, `w:gridAfter`).
            let gap = match i {
                0 | 2 => !covers(cells.iter().map(|&(r, c)| grid_cols(t, r, c)).collect(), grid_cols(t, r, c)),
                _ => cells.is_empty(),
            };
            cells.into_iter().map(|(r, c)| line(r, c, (i + 2) % 4)).chain(gap.then_some(None)).collect()
        };
        match line(r, c, i) {
            None => across(),
            own => vec![own],
        }
    };
    // Whether a cell has a side `i` on the block's edge (`on_edge`) or inside it. A vertically merged cell has none
    // between its own rows.
    let has = |x: &BlockCell, i: usize, on_edge: bool| x.2[i] == on_edge && (on_edge || i != 2 || !merged_below(t, x.0, x.1));
    // The line along those sides, and whether it is there only partly.
    let along = |i: usize, on_edge: bool| {
        let sides: Vec<Option<Border>> = cells.iter().filter(|x| has(x, i, on_edge)).flat_map(|x| shown(x.0, x.1, i)).collect();
        let first = sides.first().copied().flatten();
        let same = sides.iter().all(|x| look(*x) == look(first));
        (first.filter(|_| same), !same)
    };
    let [top, left, bottom, right, between, inside_v] =
        [(0, true), (1, true), (2, true), (3, true), (2, false), (3, false)].map(|(i, e)| along(i, e));
    let inside = |i: usize| cells.iter().any(|x| has(x, i, false));
    Some(BlockLines {
        lines: Borders { top: top.0, left: left.0, bottom: bottom.0, right: right.0, between: between.0, inside_v: inside_v.0 },
        partly: [top.1, left.1, bottom.1, right.1, between.1, inside_v.1],
        inside: [inside(2), inside(3)],
    })
}

/// The fill all the cells of the block share ([`block_lines`]); `None` when they have none or differ.
pub fn block_fill(s: &Session, whole: bool) -> Option<super::Rgb> {
    let (table, ..) = s.sel.focus.path.cell()?;
    let t = s.doc.table(s.sel.focus.story, &table)?;
    let cells = if whole { whole_table(t, s.sel.focus.story, table).cells(t) } else { super::selected_cells(s) };
    let mut fills = cells.into_iter().filter_map(|(r, c)| Some(t.rows.get(r)?.cells.get(c)?.props.shading));
    let first = fills.next().flatten();
    first.filter(|_| fills.all(|x| x == first))
}
