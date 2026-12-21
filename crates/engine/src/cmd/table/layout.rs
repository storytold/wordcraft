use super::cells::{cell, grid_cols, selected_cells, whole_cells_selected, with_cells, with_table};
use super::{
    Align, Border, BorderStyle, Borders, CmdError, CmdResult, HeightRule, Path, Pos, Rgb, Selection, Session, Table, TextDirection, VAlign, Value,
    json, p, sel_result,
};
use wordcraft_doc::props::VMerge;

/// Table Layout › AutoFit: Contents sizes the columns to their text, Window spreads them across
/// the text column, Fixed keeps the widths as they are.
pub(super) fn autofit(s: &mut Session, v: &Value) -> CmdResult {
    let mode = p::str(v, "mode").unwrap_or("window");
    let (tp, _, _) = cell(s)?;
    let story = s.sel.focus.story;
    let tw = crate::cmd::page::sect(s).text_width();
    match mode {
        "fixed" => with_table(s, |t| t.props.fixed = true),
        "contents" => {
            let t = s.doc.table(story, &tp).ok_or_else(|| CmdError::Disabled("the cursor isn't in a table".into()))?;
            let avail = (tw - t.props.indent.filter(|i| i.is_finite()).unwrap_or(0.0).max(0.0)).max(72.0);
            let widths = wordcraft_layout::autofit_widths(&wordcraft_layout::measure_table_columns(&s.doc, t), avail);
            with_table(s, |t| {
                t.props.fixed = false;
                t.props.width = None;
                t.props.width_pct = None;
                t.grid = widths.iter().map(|w| w.max(6.0)).collect();
                sync_cell_widths(t);
            })
        }
        _ => with_table(s, |t| {
            t.props.fixed = false;
            t.props.width_pct = Some(100.0);
            let n = t.grid.len().max(1) as f32;
            t.grid.iter_mut().for_each(|g| *g = tw / n);
            sync_cell_widths(t);
        }),
    }
}

/// Give every cell the width of the grid columns it spans, so the cells' preferred widths
/// (saved to .docx) agree with the grid.
pub(crate) fn sync_cell_widths(t: &mut Table) {
    let grid = t.grid.clone();
    for row in &mut t.rows {
        // A row's cells start after the grid columns it skips (`w:gridBefore`).
        let mut g = row.first_grid();
        for c in &mut row.cells {
            let span = c.span();
            let w: f32 = grid.get(g..g.saturating_add(span).min(grid.len())).unwrap_or(&[]).iter().sum();
            if w > 0.0 {
                c.props.width = Some(w);
            }
            g = g.saturating_add(span);
        }
    }
}

/// Set the width of the grid column cell `c` of row `r` starts in. The table's preferred width
/// goes, so the layout doesn't scale the column back.
/// Give every grid column the `cells` (row, cell) pairs touch the width `w`.
pub(super) fn set_column_widths(t: &mut Table, cells: &[(usize, usize)], w: f32) {
    let mut cols: Vec<usize> = cells.iter().map(|&(r, c)| t.grid_col(r, c)).collect();
    cols.sort_unstable();
    cols.dedup();
    let mut any = false;
    for g in cols {
        if let Some(x) = t.grid.get_mut(g) {
            *x = w;
            any = true;
        }
    }
    if any {
        t.props.width = None;
        t.props.width_pct = None;
        sync_cell_widths(t);
    }
}

/// Table Layout › Distribute Columns, as in Word: "Distribute the width of the selected columns
/// evenly between them". With cells selected (#11402), each selected row's selected cells share
/// the width they had and the other cells and rows keep theirs; with the caret alone (or text in
/// one cell) every column gets an equal share of the table's width. One whole cell selected (or a
/// column, or a row of one cell) is refused and the table stays as it is, as in Word ("You must
/// select multiple columns").
pub(super) fn distribute_columns(s: &mut Session, _: &Value) -> CmdResult {
    let cells = selected_cells(s);
    if cells.len() < 2 && whole_cells_selected(s) {
        return Err(CmdError::Disabled(SELECT_COLUMNS.into()));
    }
    if cells.len() < 2 {
        return with_table(s, |t| {
            let total: f32 = t.grid.iter().sum();
            let n = t.grid.len().max(1) as f32;
            t.grid.iter_mut().for_each(|g| *g = total / n);
            sync_cell_widths(t);
        });
    }
    let (tp, _, _) = cell(s)?;
    let story = s.sel.focus.story;
    let mut t = s.doc.table(story, &tp).cloned().ok_or_else(|| CmdError::Disabled("the cursor isn't in a table".into()))?;
    // The part of the table the selected grid columns span, which the selection keeps.
    let extent = s.cell_range().filter(|r| r.story == story && r.table == tp).map(|r| super::select::grid_extent(&t.grid, r.cols));
    let rows = distributed_rows(&t, &cells);
    if rows.is_empty() {
        // One cell in each selected row (a column): nothing to share.
        return Err(CmdError::Disabled(SELECT_COLUMNS.into()));
    }
    let regrid = merges_stay_whole(&t, &rows);
    if regrid {
        // The cells' own widths change, so the grid gets a line wherever a row has a border; the
        // table's width is the same, so a preferred width (or percentage) it has still holds.
        let (width, pct) = (t.props.width, t.props.width_pct);
        let cols: Vec<f32> = std::iter::once(0.0)
            .chain(t.grid.iter().scan(0.0, |x, w| {
                *x += w;
                Some(*x)
            }))
            .collect();
        crate::cmd::table_resize::regrid(&mut t, &cols, &rows)?;
        (t.props.width, t.props.width_pct) = (width, pct);
    } else {
        // A cell merged down across rows that would get different borders: even the selected
        // grid columns in every row instead, so the merged cell keeps one width.
        let g0 = cells.iter().map(|&(r, c)| t.grid_col(r, c)).min().unwrap_or(0);
        let g1 = cells.iter().map(|&(r, c)| grid_cols(&t, r, c).1).max().unwrap_or(0).min(t.grid.len().saturating_sub(1));
        if let Some(cols) = t.grid.get_mut(g0..=g1) {
            let w = cols.iter().sum::<f32>() / cols.len().max(1) as f32;
            cols.iter_mut().for_each(|g| *g = w);
        }
        sync_cell_widths(&mut t);
    }
    with_table(s, |x| *x = t.clone())?;
    // After a regrid the grid's columns may be new ones: the selection keeps the part of the
    // table it covered, as in Word. That is the same cells, unless a selected cell's share now
    // ends where that part starts (or starts where it ends): Word drops that cell from the
    // selection. Evening grid columns keeps every cell at its grid columns, so the selection's
    // columns still pick the same cells; their old extent, which other cells now reach into, no
    // longer does.
    if let Some(x) = extent.filter(|_| regrid) {
        super::select::keep_selected_extent(s, story, &tp, &cells, x)?;
    }
    sel_result(s)
}

/// The cell widths (points, in cell order) of every row with more than one selected cell, its
/// selected cells sharing the width they had evenly and the others keeping theirs.
fn distributed_rows(t: &Table, cells: &[(usize, usize)]) -> Vec<(usize, Vec<f32>)> {
    let mut rows: Vec<usize> = cells.iter().map(|&(r, _)| r).collect();
    rows.sort_unstable();
    rows.dedup();
    rows.into_iter()
        .filter_map(|r| {
            let row = t.rows.get(r)?;
            let mut w: Vec<f32> = (0..row.cells.len())
                .map(|c| {
                    let (g0, g1) = grid_cols(t, r, c);
                    t.grid.get(g0..=g1.min(t.grid.len().saturating_sub(1))).map_or(0.0, |x| x.iter().sum())
                })
                .collect();
            let mut sel: Vec<usize> = cells.iter().filter(|&&(rr, c)| rr == r && c < w.len()).map(|&(_, c)| c).collect();
            sel.sort_unstable();
            sel.dedup();
            if sel.len() < 2 {
                return None;
            }
            let share = sel.iter().map(|&c| w[c]).sum::<f32>() / sel.len() as f32;
            sel.iter().for_each(|&c| w[c] = share);
            Some((r, w))
        })
        .collect()
}

/// Whether every vertically merged cell keeps one left and right border once `rows` (new cell
/// widths of some rows) are applied: each continuing cell lines up with the cell above it.
fn merges_stay_whole(t: &Table, rows: &[(usize, Vec<f32>)]) -> bool {
    // Each row's cells' (left, right) edges from the table's left edge, new or as the grid has them.
    let edges = |r: usize| -> Vec<(f32, f32)> {
        let Some(row) = t.rows.get(r) else { return Vec::new() };
        let start: f32 = t.grid.iter().take(row.first_grid()).sum();
        let widths: Vec<f32> = match rows.iter().find(|(i, _)| *i == r) {
            Some((_, w)) => w.clone(),
            None => (0..row.cells.len())
                .map(|c| {
                    let (g0, g1) = grid_cols(t, r, c);
                    t.grid.get(g0..=g1.min(t.grid.len().saturating_sub(1))).map_or(0.0, |x| x.iter().sum())
                })
                .collect(),
        };
        widths
            .iter()
            .scan(start, |x, w| {
                let left = *x;
                *x += w;
                Some((left, *x))
            })
            .collect()
    };
    (1..t.rows.len()).all(|r| {
        let (above, here) = (edges(r - 1), edges(r));
        t.rows[r].cells.iter().enumerate().filter(|(_, c)| c.props.vmerge == VMerge::Continue).all(|(c, _)| {
            let Some(up) = t.cell_at_grid(r - 1, t.grid_col(r, c)) else { return true };
            match (above.get(up), here.get(c)) {
                (Some(a), Some(b)) => (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01,
                _ => true,
            }
        })
    })
}

/// What Distribute Columns says when the selection has no two cells side by side to share.
const SELECT_COLUMNS: &str = "select two or more columns first";
/// What Distribute Rows says when the selection is within one row.
const SELECT_ROWS: &str = "select two or more rows first";

/// Table Layout › Distribute Rows: the selected rows (#11402), or with the caret alone every row,
/// get one "at least" height, as Word sets it (measured): the rows' drawn heights evened out, less
/// what such a row adds to its height (its cells' top and bottom margins and top border), and at
/// least what the tallest content among them needs; whole points twentieths, rounded down. Whole
/// cells of one row selected (one cell, say) are refused and the rows stay as they are, as in Word
/// ("You must select multiple rows").
pub(super) fn distribute_rows(s: &mut Session, _: &Value) -> CmdResult {
    let cells = selected_cells(s);
    let mut rows: Vec<usize> = cells.iter().map(|&(r, _)| r).collect();
    rows.sort_unstable();
    rows.dedup();
    let whole = cells.len() < 2 && !whole_cells_selected(s);
    if !whole && rows.len() < 2 {
        return Err(CmdError::Disabled(SELECT_ROWS.into()));
    }
    let (tp, _, _) = cell(s)?;
    let story = s.sel.focus.story;
    let t = s.doc.table(story, &tp).ok_or_else(|| CmdError::Disabled("the cursor isn't in a table".into()))?;
    if whole {
        rows = (0..t.rows.len()).collect();
    }
    // Without a drawn table (none of its rows laid out), the tallest height set among them.
    let set = rows.iter().filter_map(|&r| t.rows.get(r)?.props.height).fold(0.0f32, f32::max).max(18.0);
    let borders = wordcraft_layout::CellBorders::new(&s.doc, t);
    let insets: Vec<(f32, f32)> = rows.iter().map(|&r| row_insets(&s.doc, t, &borders, r)).collect();
    let last = t.rows.len().saturating_sub(1);
    let drawn = drawn_row_heights(s, story, &tp, &rows);
    // What their content alone needs: the rows laid out again without a height.
    with_table(s, |t| {
        for &r in &rows {
            if let Some(row) = t.rows.get_mut(r) {
                row.props.height = None;
                row.props.height_rule = HeightRule::Auto;
            }
        }
    })?;
    s.touch();
    let natural = drawn_row_heights(s, story, &tp, &rows);
    let h = match (drawn, natural) {
        (Some(drawn), Some(natural)) => {
            let n = rows.len().max(1) as f32;
            let even = drawn.iter().sum::<f32>() / n - insets.iter().map(|i| i.0).sum::<f32>() / n;
            // A row's content: its drawn height less its insets (the last row's bottom border too).
            let content =
                rows.iter().zip(natural.iter().zip(&insets)).map(|(&r, (h, i))| h - i.0 - if r == last { i.1 } else { 0.0 }).fold(0.0f32, f32::max);
            (even.max(content) * 20.0 + 1e-3).floor() / 20.0
        }
        _ => set,
    };
    let h = h.clamp(1.0, 1584.0);
    with_table(s, |t| {
        for &r in &rows {
            if let Some(row) = t.rows.get_mut(r) {
                row.props.height = Some(h);
                row.props.height_rule = HeightRule::AtLeast;
            }
        }
    })
}

/// How much taller than its "at least" height row `r` of `t` draws: its cells' largest top and
/// bottom margins and its top border (or the bottom border above it, where it has none); and,
/// apart, its bottom border, which only the table's last row adds. `borders` resolves `t`'s
/// cell borders, built once for all its rows.
fn row_insets(doc: &wordcraft_doc::Document, t: &Table, borders: &wordcraft_layout::CellBorders, r: usize) -> (f32, f32) {
    let Some(row) = t.rows.get(r) else { return (0.0, 0.0) };
    let band = |b: Option<Border>| b.filter(Border::is_visible).map_or(0.0, |b| b.width.clamp(0.0, 12.0));
    let (mut top, mut bottom, mut edge, mut below) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for c in 0..row.cells.len() {
        let m = wordcraft_layout::cell_margins(doc, t, r, c);
        top = top.max(m[0]);
        bottom = bottom.max(m[2]);
        let own = borders.of(r, c);
        let (g0, g1) = grid_cols(t, r, c);
        // No top border of its own: the bottom border of a cell above it still clears its text.
        let above = || {
            let up = r.checked_sub(1).and_then(|u| t.rows.get(u).map(|x| (u, x)));
            up.map_or(0.0, |(u, x)| {
                (0..x.cells.len())
                    .filter(|&a| {
                        let (a0, a1) = grid_cols(t, u, a);
                        a0 <= g1 && g0 <= a1
                    })
                    .map(|a| band(borders.of(u, a).bottom))
                    .fold(0.0, f32::max)
            })
        };
        let own_top = band(own.top);
        edge = edge.max(if own_top > 0.0 { own_top } else { above() });
        below = below.max(band(own.bottom));
    }
    (top + bottom + edge, below)
}

/// One part of a row as drawn: on one page, in one column (or the copy of a header row).
struct RowPart {
    /// Index in the rows measured.
    i: usize,
    /// A header row's copy repeated above a later part of the table: it holds lines the row was
    /// drawn with before. What a header row's own continuation holds comes after those.
    copy: bool,
    top: f32,
    bottom: f32,
    left: f32,
    right: f32,
    /// The cells drawn in it, each once.
    cells: Vec<usize>,
    /// Every cell in it starts a vertical merge, so each box runs past the row.
    all_merges: bool,
}

/// The drawn heights of rows `rows` (sorted) of table `tp` in the current layout, each the sum of
/// its parts on every page and in every column it runs over; `None` when one of them isn't
/// drawn. A header row repeated on later pages counts once, where the table starts; its own
/// parts on later pages, when it breaks, all count.
fn drawn_row_heights(s: &mut Session, story: wordcraft_doc::StoryRef, tp: &Path, rows: &[usize]) -> Option<Vec<f32>> {
    let l = s.layout();
    let t = s.doc.table(story, tp)?;
    let headers = t.rows.iter().take_while(|r| r.props.header).count();
    let starts_merge = |r: usize, c: usize| t.rows.get(r).and_then(|x| x.cells.get(c)).is_some_and(|x| x.props.vmerge == VMerge::Restart);
    let mut heights = vec![None::<f32>; rows.len()];
    // The first line of each piece of a header row's paragraphs drawn so far, in page and drawing
    // order, and whether the piece of the row drawn last was drawn before: a cell's text comes
    // before its box. (The rows below can't tell: before Word 2013 layout a header row can stay
    // alone on a page and repeat on the next, above the first of them.)
    let mut drawn = std::collections::HashSet::new();
    let mut again = vec![false; headers];
    for page in &l.pages {
        let mut parts: Vec<RowPart> = Vec::new();
        // Every cell box of the table on this page: (row, top, left, right).
        let mut boxes: Vec<(usize, f32, f32, f32)> = Vec::new();
        for it in &page.items {
            if let wordcraft_layout::Placed::Lines { story: st, path, l0, .. } = it
                && *st == story
                && path.0.starts_with(&tp.0)
                && let Some(flag) = path.0.get(tp.0.len()).and_then(|r| again.get_mut(*r as usize))
            {
                *flag = !drawn.insert((path, *l0));
            }
            let wordcraft_layout::Placed::Cell { rect, table, row, cell, story: st, .. } = it else { continue };
            if *st != story || table != tp {
                continue;
            }
            boxes.push((*row, rect.y, rect.x, rect.right()));
            let copy = again.get(*row).is_some_and(|&a| a);
            let Ok(i) = rows.binary_search(row) else { continue };
            // A box starting where a part of its row starts, of a cell not in it yet, is in that
            // part; the row's next part (another column, a header's copy) starts anew.
            let merge = starts_merge(*row, *cell);
            match parts.iter_mut().rev().find(|p| p.i == i && (p.top - rect.y).abs() < 0.01 && !p.cells.contains(cell)) {
                Some(p) => {
                    // A merged cell's box runs over all its rows: the row ends at its shortest box.
                    p.bottom = p.bottom.min(rect.bottom());
                    p.left = p.left.min(rect.x);
                    p.right = p.right.max(rect.right());
                    p.cells.push(*cell);
                    p.copy |= copy;
                    p.all_merges &= merge;
                }
                None => parts.push(RowPart {
                    i,
                    copy,
                    top: rect.y,
                    bottom: rect.bottom(),
                    left: rect.x,
                    right: rect.right(),
                    cells: vec![*cell],
                    all_merges: merge,
                }),
            }
        }
        for p in parts {
            let r = rows[p.i];
            // A header row's copy at the top of a later page or column: the row is measured once.
            if p.copy {
                continue;
            }
            // Only merged cells in the row: it ends where the next row starts below it.
            let bottom = if p.all_merges {
                boxes
                    .iter()
                    .filter(|&&(br, y, x0, x1)| br == r + 1 && y > p.top + 0.01 && y < p.bottom && x0 < p.right && x1 > p.left)
                    .map(|&(_, y, _, _)| y)
                    .fold(p.bottom, f32::min)
            } else {
                p.bottom
            };
            let h = &mut heights[p.i];
            *h = Some(h.unwrap_or(0.0) + (bottom - p.top).max(0.0));
        }
    }
    heights.into_iter().collect()
}
/// Horizontal float alignment corresponding to table alignment and direction.
fn float_align_for_table(align: Option<Align>, bidi: bool) -> Option<wordcraft_doc::para::FloatAlign> {
    match (align, bidi) {
        (Some(Align::Center), _) => Some(wordcraft_doc::para::FloatAlign::Center),
        (Some(Align::Right), false) => Some(wordcraft_doc::para::FloatAlign::End),
        (Some(Align::Right), true) => None,
        (_, true) => Some(wordcraft_doc::para::FloatAlign::End),
        (_, false) => None,
    }
}

/// Table Properties: table, row, column and cell settings in one undoable step. Row, column and
/// cell settings apply to the selected rows, columns and cells, as in Word, and to the caret's
/// when nothing is selected (#4857). Without any setting it returns the caret's current values.
pub(super) fn properties(s: &mut Session, v: &Value) -> CmdResult {
    let (tp, r, c) = cell(s)?;
    let keys = [
        "align",
        "rtl",
        "width",
        "widthPct",
        "indent",
        "rowHeight",
        "rowHeightRule",
        "allowBreak",
        "headerRow",
        "columnWidth",
        "cellWidth",
        "valign",
        "wrapping",
        "wrap",
    ];
    if !keys.iter().any(|k| v.get(*k).is_some()) {
        let t = s.doc.table(s.sel.focus.story, &tp).cloned().unwrap_or_default();
        let mut out = serde_json::to_value(&t.props).unwrap_or(Value::Null);
        let row = t.rows.get(r);
        let cl = row.and_then(|x| x.cells.get(c));
        if let Some(o) = out.as_object_mut() {
            o.insert("row".into(), row.map(|x| serde_json::to_value(&x.props).unwrap_or(Value::Null)).unwrap_or(Value::Null));
            o.insert("columnWidth".into(), t.grid.get(t.grid_col(r, c)).map_or(Value::Null, |w| json!(w)));
            o.insert("cell".into(), cl.map(|x| serde_json::to_value(&x.props).unwrap_or(Value::Null)).unwrap_or(Value::Null));
            o.insert("wrapping".into(), json!(if t.props.float.is_some() { "around" } else { "none" }));
        }
        return Ok(out);
    }
    let align = match p::str(v, "align") {
        None => None,
        Some("left") => Some(Align::Left),
        Some("center") => Some(Align::Center),
        Some("right") => Some(Align::Right),
        Some(x) => return Err(CmdError::Params(format!("unknown table alignment `{x}`"))),
    };
    let rule = match p::str(v, "rowHeightRule") {
        None => None,
        Some("atLeast") => Some(HeightRule::AtLeast),
        Some("exact") => Some(HeightRule::Exact),
        Some(x) => return Err(CmdError::Params(format!("unknown height rule `{x}`"))),
    };
    let valign = match p::str(v, "valign") {
        None => None,
        Some("top") => Some(VAlign::Top),
        Some("center") => Some(VAlign::Center),
        Some("bottom") => Some(VAlign::Bottom),
        Some(x) => return Err(CmdError::Params(format!("unknown vertical alignment `{x}`"))),
    };
    let parse_wrap = |val: &Value| -> Result<Option<&'static str>, CmdError> {
        match val {
            Value::Null => Ok(Some("none")),
            Value::String(s) => match s.as_str() {
                "none" => Ok(Some("none")),
                "around" => Ok(Some("around")),
                x => Err(CmdError::Params(format!("unknown table text wrapping `{x}`"))),
            },
            _ => Err(CmdError::Params("expected a string for table text wrapping (`none` or `around`)".into())),
        }
    };
    let wrapping = match (v.get("wrapping"), v.get("wrap")) {
        (None, None) => None,
        (Some(w1), Some(w2)) => {
            let p1 = parse_wrap(w1)?;
            let p2 = parse_wrap(w2)?;
            if p1 != p2 {
                return Err(CmdError::Params("conflicting `wrapping` and `wrap` parameters".into()));
            }
            p1
        }
        (Some(w), None) | (None, Some(w)) => parse_wrap(w)?,
    };
    // `null` clears a preferred size (automatic); a number sets it.
    let size = |k: &str, lo: f32, hi: f32| -> Option<Option<f32>> {
        match v.get(k)? {
            Value::Null => Some(None),
            x => x.as_f64().map(|f| f as f32).filter(|f| f.is_finite()).map(|f| Some(f.clamp(lo, hi))),
        }
    };
    let width = size("width", 6.0, 1584.0);
    let width_pct = p::f32(v, "widthPct").map(|x| x.clamp(1.0, 100.0));
    let indent = p::f32(v, "indent").map(|x| x.clamp(-1584.0, 1584.0));
    let row_height = size("rowHeight", 1.0, 1584.0);
    let allow_break = p::bool(v, "allowBreak");
    let header = p::bool(v, "headerRow");
    let column_width = p::f32(v, "columnWidth").map(|x| x.clamp(6.0, 1584.0));
    let cell_width = size("cellWidth", 6.0, 1584.0);
    let rtl = p::bool(v, "rtl");
    // The selected cells (a whole table, rows, a column…), else the caret's.
    let cells = Some(selected_cells(s)).filter(|c| !c.is_empty()).unwrap_or_else(|| vec![(r, c)]);
    let mut rows: Vec<usize> = cells.iter().map(|&(r, _)| r).collect();
    rows.sort_unstable();
    rows.dedup();
    if wrapping == Some("around") && !(s.sel.focus.story == wordcraft_doc::StoryRef::Body && tp.0.len() == 1) {
        return Err(CmdError::Disabled("only top-level tables in the body text can wrap text".into()));
    }
    with_table(s, |t| {
        if let Some(a) = align {
            t.props.align = Some(a);
        }
        if let Some(on) = rtl {
            t.props.bidi_visual = on;
        }
        if let Some(i) = indent {
            t.props.indent = Some(i);
        }
        if let Some(w) = wrapping {
            if w == "none" {
                t.props.float = None;
            } else if w == "around" && t.props.float.is_none() {
                // Reuse existing float settings when present; only initialize a default when float is None.
                let h_align = float_align_for_table(t.props.align, t.props.bidi_visual);
                t.props.float = Some(wordcraft_doc::props::TableFloat {
                    h_rel: wordcraft_doc::para::Anchor::Column,
                    v_rel: wordcraft_doc::para::Anchor::Paragraph,
                    h_align,
                    x: if h_align.is_none() { t.props.indent.unwrap_or(0.0) } else { 0.0 },
                    dist: [9.0, 0.0, 9.0, 0.0],
                    overlap: true,
                    ..Default::default()
                });
            }
        }
        if (align.is_some() || rtl.is_some())
            && let Some(f) = &mut t.props.float
        {
            f.h_align = float_align_for_table(t.props.align, t.props.bidi_visual);
            if f.h_align.is_none() {
                f.x = t.props.indent.unwrap_or(0.0);
            }
        } else if let Some(i) = indent
            && let Some(f) = &mut t.props.float
            && f.h_align.is_none()
        {
            f.x = i;
        }
        if let Some(cw) = column_width {
            set_column_widths(t, &cells, cw);
        }
        if let Some(w) = width {
            t.props.width = w;
            t.props.width_pct = None;
        }
        if let Some(pct) = width_pct {
            t.props.width_pct = Some(pct);
        }
        for &r in &rows {
            let Some(row) = t.rows.get_mut(r) else { continue };
            if let Some(h) = row_height {
                row.props.height = h;
                row.props.height_rule = if h.is_some() { rule.unwrap_or(HeightRule::AtLeast) } else { HeightRule::Auto };
            } else if let Some(rule) = rule
                && row.props.height.is_some()
            {
                row.props.height_rule = rule;
            }
            if let Some(b) = allow_break {
                row.props.cant_split = !b;
            }
            if let Some(h) = header {
                row.props.header = h;
            }
        }
        for &(r, c) in &cells {
            let Some(cl) = t.rows.get_mut(r).and_then(|row| row.cells.get_mut(c)) else { continue };
            if let Some(w) = cell_width {
                cl.props.width = w;
            }
            if let Some(va) = valign {
                cl.props.valign = Some(va);
            }
        }
    })
}

/// Table Layout › Text Direction: turn the selected cells' text. Without a value it cycles the
/// caret cell's direction (horizontal → down → up) and gives every selected cell the result.
pub(crate) fn text_direction(s: &mut Session, v: &Value) -> CmdResult {
    let (tp, r, c) = cell(s)?;
    let dir = match p::str(v, "value") {
        Some("horizontal" | "lrTb") => TextDirection::Horizontal,
        Some("down" | "tbRl") => TextDirection::Down,
        Some("up" | "btLr") => TextDirection::Up,
        Some(x) => return Err(CmdError::Params(format!("unknown text direction `{x}`"))),
        None => {
            let t = s.doc.table(s.sel.focus.story, &tp).ok_or_else(|| CmdError::Disabled("the cursor isn't in a table".into()))?;
            t.rows.get(r).and_then(|row| row.cells.get(c)).map(|cl| cl.props.text_direction).unwrap_or_default().next()
        }
    };
    with_cells(s, |cl| cl.props.text_direction = dir)
}

/// Bump the revision of every paragraph in a table (table style changes alter their layout).
pub(crate) fn touch_cells(s: &mut Session, tp: &Path) -> Result<(), CmdError> {
    let story = s.sel.focus.story;
    let paths: Vec<Path> = s.doc.para_paths(story).into_iter().filter(|p| p.0.len() > tp.0.len() && p.0.starts_with(&tp.0)).collect();
    for p in paths {
        s.doc.para_mut(story, &p)?.touch();
    }
    Ok(())
}

pub(super) fn fix_caret(s: &mut Session, tp: &Path, r: usize, c: usize) -> CmdResult {
    let story = s.sel.focus.story;
    let Some(t) = s.doc.table(story, tp) else {
        s.sel = Selection::caret(s.doc.clamp(&Pos { story, path: tp.clone(), off: 0 }));
        return sel_result(s);
    };
    let r = r.min(t.rows.len().saturating_sub(1));
    let c = c.min(t.rows.get(r).map(|x| x.cells.len().saturating_sub(1)).unwrap_or(0));
    let mut path = tp.0.clone();
    path.extend([r as u32, c as u32, 0]);
    s.sel = Selection::caret(Pos { story, path: Path(path), off: 0 });
    sel_result(s)
}

pub(super) fn borders(s: &mut Session, v: &Value) -> CmdResult {
    let kind = p::str(v, "kind").unwrap_or("all");
    let w = p::f32(v, "width").unwrap_or(0.5).clamp(0.25, 6.0);
    let color = p::str(v, "color").and_then(Rgb::parse);
    let b = Border { style: BorderStyle::Single, width: w, color, space: 0.0 };
    let none = Border { style: BorderStyle::None, width: 0.0, color: None, space: 0.0 };
    with_table(s, |t| {
        let mut cur = t.props.borders.unwrap_or_default();
        match kind {
            "all" => cur = Borders::all(b),
            "none" => cur = Borders::all(none),
            "outside" => {
                cur.top = Some(b);
                cur.bottom = Some(b);
                cur.left = Some(b);
                cur.right = Some(b);
                // The cleared inside sides must not fall back to the table style (Word writes nil).
                cur.between = Some(none);
                cur.inside_v = Some(none);
            }
            "inside" => {
                cur.between = Some(b);
                cur.inside_v = Some(b);
                // The cleared outer sides must not fall back to the table style (Word writes nil).
                cur.top = Some(none);
                cur.bottom = Some(none);
                cur.left = Some(none);
                cur.right = Some(none);
            }
            "top" => cur.top = Some(b),
            "bottom" => cur.bottom = Some(b),
            "left" => cur.left = Some(b),
            "right" => cur.right = Some(b),
            _ => {}
        }
        t.props.borders = Some(cur);
        for r in &mut t.rows {
            for c in &mut r.cells {
                c.props.borders = None;
            }
        }
    })
}

/// Home › Paragraph › Borders with whole cells selected (the table, rows, columns or a block of
/// cells): the border goes on the cells as one block, as in Word, not on the paragraphs in them
/// (#7874). `all` borders every cell, `outside` the block's edges, `inside` the lines between its
/// cells, `none` clears every side, and one side toggles along that edge of the block. Other kinds
/// change nothing.
pub(crate) fn cell_block_borders(s: &mut Session, range: &crate::CellRange, kind: &str, b: Border) -> CmdResult {
    let nil = Border { style: BorderStyle::None, width: 0.0, color: None, space: 0.0 };
    let b = Border { space: 0.0, ..b };
    let one_side = ["top", "left", "bottom", "right"].iter().position(|k| *k == kind);
    if one_side.is_none() && !matches!(kind, "all" | "none" | "outside" | "inside") {
        return sel_result(s);
    }
    let t = s.doc.table(range.story, &range.table).ok_or_else(|| CmdError::Disabled("the selection isn't in a table".into()))?;
    let (g0, g1) = range.cols;
    let picked = with_merge_runs(t, range.cells(t));
    // The selected cells' grid columns, row by row from the block's first row.
    let r0 = picked.iter().map(|&(r, _)| r).min().unwrap_or(range.rows.0);
    let mut spans: Vec<Vec<(usize, usize)>> = Vec::new();
    for &(r, c) in &picked {
        let i = r.saturating_sub(r0);
        if spans.len() <= i {
            spans.resize_with(i + 1, Vec::new);
        }
        spans[i].push(super::grid_cols(t, r, c));
    }
    // Whether a selected cell in row `r` covers any of grid columns `a..=z`.
    let picked_in = |r: Option<usize>, (a, z): (usize, usize)| {
        r.and_then(|r| r.checked_sub(r0)).and_then(|i| spans.get(i)).is_some_and(|row| row.iter().any(|&(sa, sz)| sa <= z && sz >= a))
    };
    // Each selected cell, and which of its sides (top, left, bottom, right) are on the block's edge:
    // above and below, where no selected cell lies across that side (a row that skips the selected
    // grid columns with `w:gridBefore` leaves a gap in the block). A row's first and last cells are
    // on it too when the row skips grid columns (`w:gridBefore`, `w:gridAfter`): the layout draws
    // those as the table's outer edge.
    let cells: Vec<(usize, usize, [bool; 4])> = picked
        .iter()
        .map(|&(r, c)| {
            let (a, z) = super::grid_cols(t, r, c);
            let last = t.rows.get(r).map_or(0, |row| row.cells.len().saturating_sub(1));
            (r, c, [!picked_in(r.checked_sub(1), (a, z)), a <= g0 || c == 0, !picked_in(Some(r + 1), (a, z)), z >= g1 || c >= last])
        })
        .collect();
    // Whether cell (`r`, `c`) draws a line on side `i`, its own or one the table or its style gives it.
    let resolved = wordcraft_layout::CellBorders::new(&s.doc, t);
    let draws = |r: usize, c: usize, i: usize| side(&resolved.of(r, c), i).is_some_and(|x| x.is_visible());
    // One side is taken off when a line already shows all along that edge, drawn by the cells
    // there or by cells beyond them that span the whole side, as the button toggles.
    let shown = one_side.is_some_and(|i| {
        cells.iter().filter(|(_, _, edge)| edge[i]).all(|&(r, c, _)| {
            if draws(r, c, i) {
                return true;
            }
            let across = beside(t, r, c, i, (g0, g1));
            if matches!(i, 1 | 3) {
                // The cell beside it in the row has the same height.
                return !across.is_empty() && across.into_iter().all(|(nr, nc)| draws(nr, nc, (i + 2) % 4));
            }
            // Above or below: the cells drawing the facing line must cover the side's grid
            // columns within the block, so a row that skips columns there leaves it uncovered.
            let (a, z) = super::grid_cols(t, r, c);
            let drawing = across.into_iter().filter(|&(nr, nc)| draws(nr, nc, (i + 2) % 4)).map(|(nr, nc)| super::grid_cols(t, nr, nc));
            covers(drawing.collect(), (a.max(g0), z.min(g1)))
        })
    });
    // The sides to set: (row, cell, side, border).
    let mut writes: Vec<(usize, usize, usize, Border)> = Vec::new();
    for (r, c, edge) in cells {
        for (i, on_edge) in edge.into_iter().enumerate() {
            let new = match kind {
                "all" => Some(b),
                "none" => Some(nil),
                "outside" if on_edge => Some(b),
                "inside" if !on_edge => Some(b),
                _ if one_side == Some(i) && on_edge => Some(if shown { nil } else { b }),
                _ => None,
            };
            let Some(new) = new else { continue };
            writes.push((r, c, i, new));
            // Each cell draws its own sides, so a line on the block's edge is also the facing
            // side of the cell beyond it: that gets the same border, or No Border would leave
            // the neighbour's line showing.
            if on_edge {
                writes.extend(beside(t, r, c, i, (g0, g1)).into_iter().map(|(nr, nc)| (nr, nc, (i + 2) % 4, new)));
            }
        }
    }
    let t = s.doc.table_mut(range.story, &range.table)?;
    for (r, c, i, new) in writes {
        let Some(cl) = t.rows.get_mut(r).and_then(|row| row.cells.get_mut(c)) else { continue };
        let mut cur = cl.props.borders.unwrap_or_default();
        *side_mut(&mut cur, i) = Some(new);
        cl.props.borders = Some(cur);
    }
    touch_cells(s, &range.table)?;
    sel_result(s)
}

/// Whether the grid column spans `parts` (first, last) cover every column of `a..=z`.
fn covers(mut parts: Vec<(usize, usize)>, (a, z): (usize, usize)) -> bool {
    parts.sort_unstable();
    let mut next = a;
    for (pa, pz) in parts {
        if pa > next {
            break;
        }
        next = next.max(pz + 1);
    }
    next > z
}

/// `cells` with the rest of each vertically merged cell's run: the merged cell is one cell over
/// its rows, though selecting it from its first row takes in only that row.
fn with_merge_runs(t: &Table, mut cells: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    // The cell starting at grid column `g` of row `r`, when there is one.
    let at = |r: usize, g: usize| t.cell_at_grid(r, g).filter(|&c| t.grid_col(r, c) == g);
    let continues =
        |r: usize, c: usize| t.rows.get(r).and_then(|row| row.cells.get(c)).is_some_and(|x| x.props.vmerge == wordcraft_doc::props::VMerge::Continue);
    let mut seen: std::collections::HashSet<(usize, usize)> = cells.iter().copied().collect();
    let mut i = 0;
    while let Some(&(r, c)) = cells.get(i) {
        i += 1;
        let g = t.grid_col(r, c);
        let below = at(r + 1, g).filter(|&nc| continues(r + 1, nc)).map(|nc| (r + 1, nc));
        let above = r.checked_sub(1).filter(|_| continues(r, c)).and_then(|pr| at(pr, g).map(|pc| (pr, pc)));
        for next in [below, above].into_iter().flatten() {
            if seen.insert(next) {
                cells.push(next);
            }
        }
    }
    cells
}

/// The cells across side `i` (top, left, bottom, right) of cell (`r`, `c`) whose facing edge lies
/// wholly on that line. Above and below, only cells within grid columns `cols` (the selected
/// block's), so a wider cell's edge beyond the block keeps its line.
fn beside(t: &Table, r: usize, c: usize, i: usize, (g0, g1): (usize, usize)) -> Vec<(usize, usize)> {
    let Some(row) = t.rows.get(r) else { return Vec::new() };
    match i {
        1 => c.checked_sub(1).map(|p| vec![(r, p)]).unwrap_or_default(),
        3 => {
            if c + 1 < row.cells.len() {
                vec![(r, c + 1)]
            } else {
                Vec::new()
            }
        }
        _ => {
            let nr = if i == 0 { r.checked_sub(1) } else { Some(r + 1) };
            let Some((nr, next)) = nr.and_then(|nr| t.rows.get(nr).map(|x| (nr, x))) else { return Vec::new() };
            let (a, z) = super::grid_cols(t, r, c);
            (0..next.cells.len())
                .filter(|&nc| {
                    let (na, nz) = super::grid_cols(t, nr, nc);
                    na <= z && nz >= a && na >= g0 && nz <= g1
                })
                .map(|nc| (nr, nc))
                .collect()
        }
    }
}

/// Side `i` of `b`: top, left, bottom, right.
fn side(b: &Borders, i: usize) -> Option<Border> {
    match i {
        0 => b.top,
        1 => b.left,
        2 => b.bottom,
        _ => b.right,
    }
}

/// Side `i` of `b` to set: top, left, bottom, right.
fn side_mut(b: &mut Borders, i: usize) -> &mut Option<Border> {
    match i {
        0 => &mut b.top,
        1 => &mut b.left,
        2 => &mut b.bottom,
        _ => &mut b.right,
    }
}
