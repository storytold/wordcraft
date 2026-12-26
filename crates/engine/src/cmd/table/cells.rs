use super::layout::touch_cells;
use super::{CmdError, CmdResult, Document, Paragraph, Path, Pos, Session, StoryRef, Table, sel_result};

pub(super) fn cell(s: &Session) -> Result<(Path, usize, usize), CmdError> {
    s.sel.focus.path.cell().ok_or_else(|| CmdError::Disabled("the cursor isn't in a table".into()))
}

pub(super) fn with_table(s: &mut Session, f: impl Fn(&mut Table)) -> CmdResult {
    let (tp, _, _) = cell(s)?;
    let t = s.doc.table_mut(s.sel.focus.story, &tp)?;
    f(t);
    touch_cells(s, &tp)?;
    sel_result(s)
}

/// Selected cells: (row, cell) pairs covered by the selection (at least the caret's cell).
pub fn selected_cells(s: &Session) -> Vec<(usize, usize)> {
    // Whole cells selected (a column, say): just those, by grid column, so merged cells count.
    if let Some(range) = s.cell_range()
        && s.sel.focus.path.cell().is_some_and(|(tp, _, _)| tp == range.table)
        && let Some(t) = s.doc.table(range.story, &range.table)
    {
        return range.cells(t);
    }
    let (a, b) = s.sel.ordered();
    let (ta, ra, ca, tb, rb, cb) = match (a.path.cell(), b.path.cell()) {
        (Some((ta, ra, ca)), Some((tb, rb, cb))) => (ta, ra, ca, tb, rb, cb),
        // One end outside the table: whole rows from the table's edge facing it to the other
        // end's row, as Word widens such a selection.
        (Some((ta, ra, _)), None) => return whole_rows(s, &ta, ra, usize::MAX),
        (None, Some((tb, rb, _))) => return whole_rows(s, &tb, 0, rb),
        (None, None) => return Vec::new(),
    };
    if ta != tb {
        return vec![(rb, cb)];
    }
    let (r0, r1) = (ra.min(rb), ra.max(rb));
    let (c0, c1) = (ca.min(cb), ca.max(cb));
    let mut v = Vec::new();
    for r in r0..=r1 {
        for c in c0..=c1 {
            v.push((r, c));
        }
    }
    v
}

/// Every cell of rows `r0 ..= r1` of the table at `tp`.
fn whole_rows(s: &Session, tp: &Path, r0: usize, r1: usize) -> Vec<(usize, usize)> {
    let Some(t) = s.doc.table(s.sel.focus.story, tp) else { return Vec::new() };
    t.rows.iter().enumerate().skip(r0).take_while(|(r, _)| *r <= r1).flat_map(|(r, row)| (0..row.cells.len()).map(move |c| (r, c))).collect()
}

pub(super) fn with_cells(s: &mut Session, f: impl Fn(&mut wordcraft_doc::Cell)) -> CmdResult {
    let (tp, _, _) = cell(s)?;
    let cells = selected_cells(s);
    let t = s.doc.table_mut(s.sel.focus.story, &tp)?;
    for (r, c) in cells {
        if let Some(cl) = t.rows.get_mut(r).and_then(|row| row.cells.get_mut(c)) {
            f(cl);
        }
    }
    touch_cells(s, &tp)?;
    sel_result(s)
}

/// Whether the selection is inside one table: both its ends in cells of the same table, or whole cells of the
/// caret's table (a selected cell that starts with a nested table has one end in that table).
pub(in crate::cmd) fn in_one_table(s: &Session) -> bool {
    if let (Some(range), Some((tp, ..))) = (s.cell_range(), s.sel.focus.path.cell())
        && tp == range.table
    {
        return true;
    }
    matches!((s.sel.anchor.path.cell(), s.sel.focus.path.cell()), (Some((a, ..)), Some((b, ..))) if a == b) && s.sel.anchor.story == s.sel.focus.story
}

/// Shade the selected cells, or with `None` take their shading off.
pub(in crate::cmd) fn shade_cells(s: &mut Session, color: Option<wordcraft_doc::props::Rgb>) -> CmdResult {
    with_cells(s, |cl| cl.props.shading = color)
}

pub(crate) fn cell_text(c: &wordcraft_doc::Cell) -> String {
    c.blocks.iter().filter_map(|b| b.as_para().map(|p| p.plain_text())).collect::<Vec<_>>().join("\n")
}

/// The language of a cell's text: that of its first paragraph with text.
pub(super) fn cell_lang(doc: &wordcraft_doc::Document, c: &wordcraft_doc::Cell) -> Option<String> {
    c.blocks.iter().filter_map(|b| b.as_para()).find(|p| !p.plain_text().trim().is_empty()).and_then(|p| crate::cmd::para_lang(doc, p))
}

/// The grid columns cell `c` of row `r` covers (first, last).
pub(in crate::cmd) fn grid_cols(t: &Table, r: usize, c: usize) -> (usize, usize) {
    let g = t.grid_col(r, c);
    let span = t.rows.get(r).and_then(|row| row.cells.get(c)).map_or(1, wordcraft_doc::Cell::span);
    (g, g + span - 1)
}

/// The cell of the table at index `i` of paragraph path `p`, if the paragraph is in one there:
/// (the table's path, row, cell).
pub(super) fn cell_at(p: &[u32], i: usize) -> Option<(Path, usize, usize)> {
    match (p.get(..=i), p.get(i + 1), p.get(i + 2)) {
        (Some(t), Some(r), Some(c)) if p.len() > i + 3 => Some((Path(t.to_vec()), *r as usize, *c as usize)),
        _ => None,
    }
}

/// Where row `r` of table `tp` starts and ends: its first cell's start and its last cell's end.
pub(crate) fn row_ends(doc: &Document, story: StoryRef, tp: &Path, r: usize) -> Option<(Pos, Pos)> {
    let mut row = tp.0.clone();
    row.push(u32::try_from(r).ok()?);
    let mut paths = doc.para_paths(story).into_iter().filter(|q| q.0.starts_with(&row));
    let first = paths.next()?;
    let last = paths.next_back().unwrap_or_else(|| first.clone());
    let len = doc.para(story, &last).map_or(0, Paragraph::len);
    Some((Pos { story, path: first, off: 0 }, Pos { story, path: last, off: len }))
}
