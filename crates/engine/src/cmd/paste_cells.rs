//! Paste with the caret inside a table cell (#6739). Word does not nest a copied table there (that
//! is its Paste as Nested Table, `edit.pasteNestedTable` here); observed black-box with synthetic
//! tables:
//!
//! - a copied table (or whole rows) whose caret is in the first column of a table of the same
//!   width: its rows are inserted above the caret's row. Either table may have merged cells
//!   (spans and vertical merges) as long as every row covers the whole grid; the copy's merges
//!   are kept, and the paste declines when the caret's row continues a vertical merge (the
//!   insertion would split it);
//! - otherwise the copied cells overwrite the cells from the caret's cell rightwards and down,
//!   adding the rows and columns they need (new cells empty). This needs a plain copy and a plain
//!   destination, without merged cells.
//!
//! With a cell selection, Paste overwrites from its top-left, including when the copy is wider
//! than the selection.
//!
//! Default Paste keeps the source's cell formatting (#10266). Merge Formatting keeps the
//! destination's cell formatting. Both keep the destination's widths and table and row
//! formatting. What this does not cover falls back to the old behaviour, a nested table (see
//! [`paste_cells`]).

use wordcraft_doc::edit::Fragment;
use wordcraft_doc::para::Wrap;
use wordcraft_doc::props::{CellProps, VMerge};
use wordcraft_doc::table::{MAX_COLS, MAX_ROWS};
use wordcraft_doc::{Block, Cell, InlineObject, Path, Pos, Row, StoryRef, Table};

use crate::{CmdError, Selection, Session};

/// The fragment's table when it is one table and nothing else (empty paragraphs around it aside).
fn lone_table(blocks: &[Block]) -> Option<&Table> {
    let mut table = None;
    for b in blocks {
        match b {
            Block::Table(t) if table.is_none() => table = Some(t),
            Block::Para(p) if p.is_empty() && p.objects.is_empty() => {}
            _ => return None,
        }
    }
    table
}

fn take_lone_table(blocks: Vec<Block>) -> Option<Table> {
    let mut table = None;
    for b in blocks {
        match b {
            Block::Table(t) if table.is_none() => table = Some(t),
            Block::Para(p) if p.is_empty() && p.objects.is_empty() => {}
            _ => return None,
        }
    }
    table
}

/// What a copied table looks like for pasting: its width in grid columns, and whether it is
/// plain (one cell per column, no merges).
struct SourceShape {
    cols: usize,
    plain: bool,
}

/// The cells of a row with the grid column each starts at.
fn grid_starts(r: &Row) -> Vec<(usize, &Cell)> {
    let mut x = r.first_grid();
    r.cells
        .iter()
        .map(|c| {
            let start = x;
            x = x.saturating_add(c.span());
            (start, c)
        })
        .collect()
}

/// The shape of a rectangular table that can be pasted as it is: every row covers the same grid
/// columns from the first, with no offsets or row exceptions. Cells may span columns, and may merge
/// vertically as long as the copy holds the whole merge: a `Continue` cell needs a cell above it
/// with the same start and span that is part of the merge, so a `Continue` in the first row (which
/// has nothing to continue) makes the table decline. Objects other than inline pictures, content
/// control wrappers, empty cells and section breaks also decline.
fn source_shape(t: &Table) -> Option<SourceShape> {
    let simple = |c: &Cell| {
        !c.blocks.is_empty()
            && c.controls.is_empty()
            && c.blocks.iter().all(|b| {
                matches!(&**b, Block::Para(p) if p.section.is_none()
                    && p.objects.iter().all(|o| matches!(o, InlineObject::Image { float, ole: None, .. } if float.wrap == Wrap::Inline)))
            })
    };
    let cols: usize = t.rows.first()?.cells.iter().map(Cell::span).sum();
    if cols == 0 || !t.controls.is_empty() {
        return None;
    }
    let mut plain = true;
    let mut above: Vec<(usize, &Cell)> = Vec::new();
    for r in &t.rows {
        let starts = grid_starts(r);
        let covers = r.cells.iter().map(Cell::span).sum::<usize>() == cols;
        if !covers || r.first_grid() != 0 || r.grid_after() != 0 || r.props.exceptions.is_some() || !r.controls.is_empty() {
            return None;
        }
        for &(start, c) in &starts {
            if !simple(c) {
                return None;
            }
            if c.span() != 1 || c.props.vmerge != VMerge::None {
                plain = false;
            }
            if c.props.vmerge == VMerge::Continue {
                let continued = above.iter().any(|&(s, a)| s == start && a.span() == c.span() && a.props.vmerge != VMerge::None);
                if !continued {
                    return None;
                }
            }
        }
        above = starts;
    }
    Some(SourceShape { cols, plain })
}

/// The width of a rectangular table that can be pasted cell by cell. Merges, offsets,
/// objects other than inline pictures, and content control wrappers require preserving the table structure.
fn plain_source(t: &Table) -> Option<usize> {
    source_shape(t).filter(|s| s.plain).map(|s| s.cols)
}

/// Whether the destination table's rows each cover its grid from the first column (no offsets, no
/// row exceptions), and if so whether they are a plain grid: one cell per grid column, no merges.
fn destination_shape(t: &Table) -> Option<bool> {
    let cols = t.grid.len();
    if cols == 0 {
        return None;
    }
    let mut plain = true;
    for r in &t.rows {
        let covers = r.cells.iter().map(Cell::span).sum::<usize>() == cols;
        if !covers || r.first_grid() != 0 || r.grid_after() != 0 || r.props.exceptions.is_some() {
            return None;
        }
        plain &= r.cells.iter().all(|c| c.span() == 1 && c.props.vmerge == VMerge::None);
    }
    Some(plain)
}

/// How deep [`has_control`] looks into tables nested in a cell; a deeper cell counts as holding a
/// control, so a hostile document can't make the walk recurse without bound.
const MAX_CONTROL_DEPTH: usize = 16;

/// Whether a cell holds a content control, or a control's start or end in its text, at any depth
/// of nested tables, or a text box anchor (whose story may hold one): overwriting the cell
/// replaces all of its blocks, which could remove a locked control (the caret's own cell is
/// checked by the caller's edit rules).
fn has_control(c: &Cell) -> bool {
    cell_has_control(c, 0)
}

fn cell_has_control(c: &Cell, depth: usize) -> bool {
    if !c.controls.is_empty() || depth > MAX_CONTROL_DEPTH {
        return true;
    }
    c.blocks.iter().any(|b| match &**b {
        // A text box (or a group holding one) anchored here has its own story, which may hold a locked
        // control; it is not walked, so a cell with one counts as holding a control.
        Block::Para(p) => {
            p.objects.iter().any(|o| matches!(o, InlineObject::ControlStart { .. } | InlineObject::ControlEnd) || !o.text_boxes().is_empty())
        }
        Block::Table(t) => {
            !t.controls.is_empty() || t.rows.iter().any(|r| !r.controls.is_empty() || r.cells.iter().any(|c| cell_has_control(c, depth + 1)))
        }
    })
}

/// What a paste into a cell does with the copied table `src` at (`row0`, `col0`) of `dest`.
enum Plan {
    /// Insert the copy's rows above `row0`.
    InsertRows,
    /// Lay the copy's cells over the table from the cell.
    Overwrite,
}

/// How `src` goes into `dest` at (`row0`, `col0`), or `None` when it can't be laid over it (the
/// paste nests the table instead).
fn plan(dest: &Table, src: &Table, shape: &SourceShape, row0: usize, col0: usize, allow_row_insertion: bool) -> Option<Plan> {
    let dest_plain = destination_shape(dest)?;
    if col0 >= dest.grid.len() || row0 >= dest.rows.len() {
        return None;
    }
    let (src_rows, src_cols, dest_cols) = (src.rows.len(), shape.cols, dest.grid.len());
    // A one-column table is a layout wrapper more often than a grid: a wider copy nests in it.
    if dest_cols == 1 && src_cols > 1 {
        return None;
    }
    // Word inserts whole rows above the caret's row when the caret is in the first column and
    // the rows are as wide as the table; a one-column table can't tell rows from a cell. Merged
    // cells go in as they are, unless the insertion would split a vertical merge of the
    // destination (the caret's row continues one from the row above).
    if allow_row_insertion && col0 == 0 && src_cols == dest_cols && dest_cols > 1 {
        let splits = dest.rows.get(row0).is_none_or(|r| r.cells.iter().any(|c| c.props.vmerge == VMerge::Continue));
        return (!splits && dest.rows.len().saturating_add(src_rows) <= MAX_ROWS).then_some(Plan::InsertRows);
    }
    // Overwriting needs both tables plain: cells are laid over the grid one for one.
    if !shape.plain || !dest_plain {
        return None;
    }
    if dest.rows.len().max(row0.saturating_add(src_rows)) > MAX_ROWS || dest_cols.max(col0.saturating_add(src_cols)) > MAX_COLS {
        return None;
    }
    // A wrapper may open before the first overwritten row or cell and close after the last.
    // Use ordinary paste for wrapped grids so an overwrite cannot bypass a structural control.
    if !dest.controls.is_empty() || dest.rows.iter().any(|row| !row.controls.is_empty() || row.cells.iter().any(|cell| !cell.controls.is_empty())) {
        return None;
    }
    let hit = |r: usize| dest.rows.get(r).is_some_and(|row| row.cells.iter().skip(col0).take(src_cols).any(has_control));
    (!(row0..row0.saturating_add(src_rows).min(dest.rows.len())).any(hit)).then_some(Plan::Overwrite)
}

/// Overwrite cells from the top-left of a selection while it still identifies a rectangle.
pub(super) fn paste_over_selection(s: &mut Session, frag: &Fragment) -> Result<bool, CmdError> {
    let Some(range) = s.cell_range() else { return Ok(false) };
    if s.doc.settings.track_changes || s.doc.control_at(&s.sel.ordered().0).is_some() {
        return Ok(false);
    }
    let Some(src) = lone_table(&frag.blocks) else { return Ok(false) };
    let Some(src_cols) = plain_source(src) else { return Ok(false) };
    let shape = SourceShape { cols: src_cols, plain: true };
    let (row, col) = (range.rows.0, range.cols.0);
    let story = range.story;
    let table = range.table.clone();
    let Some(dest) = s.doc.table(story, &table) else { return Ok(false) };
    let Some(edit) = plan(dest, src, &shape, row, col, false) else { return Ok(false) };
    apply_plan(s, frag, story, &table, (row, col), edit, CellFormatting::Source)?;
    s.column = None;
    s.goal_x = None;
    s.pending = None;
    Ok(true)
}

/// A copied table pasted with the caret in a table cell, as Word's default Paste does it.
/// `false` (nothing done; the caller pastes as before, nesting the table) when:
/// - the selection is not a caret in a cell, or the clipboard is not one table;
/// - Track Changes is on (the cell edits aren't tracked here);
/// - the copied table has ragged rows (rows must cover the same grid columns), offset rows, empty
///   cells, objects other than inline pictures, a paragraph with a section break, or a control
///   wrapping the table, a row or a cell; or a vertical merge the copy does not hold whole (a
///   continuing cell with nothing above it to continue);
/// - the copy or the destination has merged cells and the paste would not insert rows (overwriting
///   needs plain tables);
/// - the destination has offset rows or rows that do not cover its grid, a row inserted above
///   would split a vertical merge (the caret's row has a continuing cell), or an overwrite would
///   affect a destination with structural wrappers or a cell containing a control in its blocks;
/// - the caret is in a content control that shows its placeholder (the ordinary paste replaces
///   the placeholder);
/// - the destination has one column and the copy more (a layout wrapper), or the paste would pass
///   the limits on a table's rows or columns.
pub fn paste_cells(s: &mut Session, frag: &Fragment) -> Result<bool, CmdError> {
    paste_cells_with_formatting(s, frag, CellFormatting::Source)
}

/// A copied table pasted with Merge Formatting uses the same placement as default Paste.
pub(super) fn paste_cells_merging_formatting(s: &mut Session, frag: &Fragment) -> Result<bool, CmdError> {
    paste_cells_with_formatting(s, frag, CellFormatting::Destination)
}

fn paste_cells_with_formatting(s: &mut Session, frag: &Fragment, formatting: CellFormatting) -> Result<bool, CmdError> {
    if s.doc.settings.track_changes || !s.sel.is_collapsed() || s.cell_range().is_some() {
        return Ok(false);
    }
    let Some(src) = lone_table(&frag.blocks) else { return Ok(false) };
    let Some(shape) = source_shape(src) else { return Ok(false) };
    let Some((tp, row0, col0)) = s.sel.focus.path.cell() else { return Ok(false) };
    let Some(dest) = s.doc.table(s.sel.focus.story, &tp) else { return Ok(false) };
    if plan(dest, src, &shape, row0, col0, true).is_none() {
        return Ok(false);
    }
    // A caret in a control that shows its placeholder: the edit rules would select the
    // placeholder to replace it, which the row insertion would not do. The ordinary paste does.
    // This also covers a caret at the edge of such a control (drop-down, check box): rows used to
    // be inserted there, now the table nests. Overwrite already declined for cells with controls.
    if s.doc.control_at(&s.sel.focus).is_some_and(|r| r.control.showing_placeholder) {
        return Ok(false);
    }
    // Pasting ends Backspace's carried formatting, as in the ordinary paste path.
    s.forget_carried();
    // Protection: the edit rules may move the caret (to where typing goes) or refuse.
    if super::controls::prepare_edit(s)?.is_some() {
        // Normalizing the caret can enter a control and select its placeholder.
        // Let ordinary paste replace that selection.
        return Ok(false);
    }
    let at = s.sel.focus.clone();
    let Some((tp, row0, col0)) = at.path.cell() else { return Ok(false) };
    let story = at.story;
    let Some(dest) = s.doc.table(story, &tp) else { return Ok(false) };
    let Some(edit) = plan(dest, src, &shape, row0, col0, true) else { return Ok(false) };
    apply_plan(s, frag, story, &tp, (row0, col0), edit, formatting)?;
    Ok(true)
}

fn apply_plan(
    s: &mut Session,
    frag: &Fragment,
    story: StoryRef,
    tp: &Path,
    (row0, col0): (usize, usize),
    plan: Plan,
    formatting: CellFormatting,
) -> Result<(), CmdError> {
    if s.doc.table(story, tp).is_none() {
        return Err(CmdError::Failed("the destination table is missing".into()));
    }
    // The clipboard may outlive its source document. Resolve media keys before moving the cells.
    let blocks = s.doc.adopt_fragment(frag);
    let mut src = take_lone_table(blocks).ok_or_else(|| CmdError::Failed("the copied table is missing".into()))?;
    if let Some((source, revs)) = frag.pending_revisions() {
        // Existing-table placement keeps only cell blocks from `src`, dropping table/row/cell
        // tracked properties; clear them before resolving so unreferenced records are skipped.
        src.props.fmt_change = None;
        for sr in &mut src.rows {
            sr.props.fmt_change = None;
            for sc in &mut sr.cells {
                sc.props.fmt_change = None;
                sc.props.merge_change = None;
            }
        }
        if matches!(plan, Plan::Overwrite) {
            src.rows.truncate(MAX_ROWS.saturating_sub(row0));
            let cols = MAX_COLS.saturating_sub(col0);
            for sr in &mut src.rows {
                sr.cells.truncate(cols);
            }
        }
        let mut table_blocks = [Block::Table(src)];
        super::paste::resolve_blocks_revisions(s.document_id(), &mut s.doc, &mut table_blocks, None, source, revs);
        let [Block::Table(resolved)] = table_blocks else {
            return Err(CmdError::Failed("the copied table is missing".into()));
        };
        src = resolved;
    }
    let t = s.doc.table_mut(story, tp)?;
    let first = match plan {
        Plan::InsertRows => insert_source_rows(t, &src, row0, formatting),
        Plan::Overwrite => overwrite_cells(t, &src, row0, col0, formatting),
    };
    super::table::touch_cells(s, tp)?;
    let mut path = tp.0.clone();
    path.extend([first.0 as u32, first.1 as u32, 0]);
    s.sel = Selection::caret(Pos { story, path: Path(path), off: 0 });
    Ok(())
}

#[derive(Clone, Copy)]
enum CellFormatting {
    Source,
    Destination,
}

impl CellFormatting {
    /// The width, merge and tracked-change records stay the destination cell's own.
    fn apply(self, dest: &mut CellProps, src: &CellProps) {
        if matches!(self, Self::Source) {
            dest.shading = src.shading;
            dest.borders = src.borders;
            dest.valign = src.valign;
            dest.margins = src.margins;
            dest.partial_margins = src.partial_margins;
            dest.text_direction = src.text_direction;
            dest.text_direction_set = src.text_direction_set;
            dest.no_wrap = src.no_wrap;
            dest.hide_mark = src.hide_mark;
        }
    }
}

/// Insert the rows of `src` above row `at` of `t` (same grid width), with that row's row
/// formatting and the properties of the cell under each pasted cell's first column as the
/// template. A pasted cell keeps its own span and vertical merge; one that does not fit the
/// template cell's columns takes the width of the grid columns it spans.
/// Returns the (row, cell) of the first pasted cell.
fn insert_source_rows(t: &mut Table, src: &Table, at: usize, formatting: CellFormatting) -> (usize, usize) {
    let Some(template) = t.rows.get(at) else { return (at, 0) };
    let new_rows: Vec<Row> = src
        .rows
        .iter()
        .map(|sr| {
            let mut row = Row { props: template.props.clone(), ..Row::default() };
            row.props.header = false;
            row.cells = grid_starts(sr)
                .into_iter()
                .filter_map(|(start, sc)| {
                    let i = t.cell_at_grid(at, start)?;
                    let dc = template.cells.get(i)?;
                    let mut c = Cell::empty();
                    c.props = dc.props.clone();
                    if dc.span() != sc.span() || t.grid_col(at, i) != start {
                        c.props.width = Some(t.grid.iter().skip(start).take(sc.span()).sum());
                        c.props.width_pct = None;
                    }
                    c.props.span = sc.span() as u32;
                    c.props.vmerge = sc.props.vmerge;
                    c.props.fmt_change = None;
                    c.props.merge_change = None;
                    formatting.apply(&mut c.props, &sc.props);
                    c.blocks = sc.blocks.clone();
                    Some(c)
                })
                .collect();
            row
        })
        .collect();
    t.rows.splice(at..at, new_rows);
    (at, 0)
}

/// Lay the cells of `src` over those of `t` from (`row0`, column `col0`), adding the rows and
/// columns they need. Returns the (row, cell) of the first pasted cell.
fn overwrite_cells(t: &mut Table, src: &Table, row0: usize, col0: usize, formatting: CellFormatting) -> (usize, usize) {
    let src_cols = src.rows.first().map_or(0, |r| r.cells.len());
    while t.grid.len() < col0.saturating_add(src_cols) && t.grid.len() < MAX_COLS {
        t.insert_col(t.grid.len());
    }
    while t.rows.len() < row0.saturating_add(src.rows.len()) && t.rows.len() < MAX_ROWS {
        let at = t.rows.len();
        t.insert_row(at, at.saturating_sub(1));
    }
    for (i, sr) in src.rows.iter().enumerate() {
        let Some(row) = t.rows.get_mut(row0 + i) else { break };
        for (j, sc) in sr.cells.iter().enumerate() {
            if let Some(dc) = row.cells.get_mut(col0 + j) {
                dc.blocks = sc.blocks.clone();
                formatting.apply(&mut dc.props, &sc.props);
            }
        }
    }
    (row0, col0)
}
