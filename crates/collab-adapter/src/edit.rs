//! The app-side edits a session carries, and how they land on the document.
//!
//! An [`Edit`] is the application's own intent, not a wire message: it names a session node id
//! ([`crate::ids`]) and carries the text, the formatting or the table geometry. Nothing here
//! serialises, and nothing decodes: the shared contract, when it lands, carries these values
//! between processes; the adapter only has to apply them, in the one order the relay sequenced
//! them, to every replica alike.
//!
//! Every edit is applied through the document's own primitives
//! (`insert_text`, `delete_range`, `insert_block`, `remove_block`, `Table::insert_row`,
//! `Table::insert_col`, `Table::delete_col`), so a node keeps its formatting, its kept source
//! markup and everything the model holds that this adapter does not name. That is what lets an
//! unmodelled drawing or a custom part survive a session round-trip: the adapter never re-encodes
//! a part it does not model.
//!
//! Each applied edit reports its inverse ([`Effect::inverse`]), which is what a per-user undo stack
//! stores. The inverses of this increment are exact for formatting and for the table structure:
//! [`Edit::SetFormat`] carries the previous runs, paragraph mark and paragraph properties;
//! [`Edit::RemoveRow`] hands the removed row back whole, with the ids its nodes already had;
//! [`Edit::InsertColumn`] and [`Edit::RemoveColumn`] are exact inverses of one another on a plain
//! rectangular grid of empty cells of one width, and refuse everything else. Nothing in a row or
//! column inverse mints an id, so replaying one spends nothing from the replica's slice. The text
//! inverses of the first increment still restore text only, and the fragment-carrying inverse
//! (`collab-doc` on the collaboration branch) remains the next step: a deletion that would take an
//! inline object with it is refused until it lands.

use std::collections::HashSet;

use wordcraft_doc::para::OBJ;
use wordcraft_doc::props::{CellProps, CharProps, ParaProps, VMerge};
use wordcraft_doc::table::{MAX_COLS, MAX_ROWS, MAX_TABLE_DEPTH};
use wordcraft_doc::{Block, Cell, Document, Paragraph, Path, Pos, Row, Run, StoryRef, Table};

use crate::ids::{BlockId, IdMap, cell_paths, row_paths};

/// What [`Edit::SetFormat`] changes in a paragraph. `None` leaves that part as it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FormatPatch {
    /// The paragraph's whole run list.
    pub runs: Option<Vec<Run>>,
    /// The formatting of the paragraph mark.
    pub mark: Option<CharProps>,
    /// The paragraph's own properties.
    pub props: Option<ParaProps>,
}

/// One edit of the document's body.
#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    /// Insert `text` into the paragraph at byte `at`.
    InsertText { block: BlockId, at: usize, text: String },
    /// Delete the bytes `from..to` of the paragraph.
    DeleteRange { block: BlockId, from: usize, to: usize },
    /// Remove the top-level paragraph and with it everything the model holds for it.
    RemoveParagraph { block: BlockId },
    /// Insert a new top-level paragraph, carrying the id every replica will know it by.
    InsertParagraph { after: Option<BlockId>, id: BlockId, text: String },
    /// Replace a paragraph's runs, paragraph mark and/or paragraph properties with the values the
    /// author computed. `None` leaves that part as it is; at least one field changes something.
    SetFormat { block: BlockId, patch: Box<FormatPatch> },
    /// Insert `row` into the table at row `index`, carrying the ids of the row, its cells and the
    /// blocks inside them (the order of [`crate::ids::row_paths`]).
    InsertRow { table: BlockId, index: usize, row: Row, ids: Vec<BlockId> },
    /// Remove the table's row `index` with its content.
    RemoveRow { table: BlockId, index: usize },
    /// Insert a grid column at grid index `index`; `ids` names the cell and the paragraph each row
    /// that gains a cell receives (two ids per row, in row order).
    InsertColumn { table: BlockId, index: usize, ids: Vec<BlockId> },
    /// Remove grid column `index`. Exact while the grid is plain and rectangular and the cells it
    /// takes away are empty (`Cell::empty()` with the column's width), which is exactly what an
    /// undo of [`Edit::InsertColumn`] removes; the inverse carries the removed cells' ids.
    /// Content-carrying, merged or unevenly wide columns are refused and arrive with the
    /// fragment-carrying inverse.
    RemoveColumn { table: BlockId, index: usize },
}

impl Edit {
    /// The block whose text this edit changes, when it changes one.
    pub fn text_block(&self) -> Option<BlockId> {
        match self {
            Edit::InsertText { block, .. } | Edit::DeleteRange { block, .. } | Edit::SetFormat { block, .. } => Some(*block),
            _ => None,
        }
    }

    /// The structural edits do not commute with anything else that addresses the same container;
    /// the relay sequences them.
    pub fn is_structural(&self) -> bool {
        matches!(
            self,
            Edit::RemoveParagraph { .. }
                | Edit::InsertParagraph { .. }
                | Edit::InsertRow { .. }
                | Edit::RemoveRow { .. }
                | Edit::InsertColumn { .. }
                | Edit::RemoveColumn { .. }
        )
    }

    /// The table whose row or column geometry this edit names, when it names one.
    ///
    /// A row or column is named by its position, so such an edit means one row only against the
    /// table shape its author saw; the relay refuses it when the table changed shape after the
    /// author's version.
    pub fn container(&self) -> Option<BlockId> {
        match self {
            Edit::InsertRow { table, .. } | Edit::RemoveRow { table, .. } | Edit::InsertColumn { table, .. } | Edit::RemoveColumn { table, .. } => {
                Some(*table)
            }
            _ => None,
        }
    }

    /// The text the author typed, when the edit carries some.
    pub fn typed_text(&self) -> Option<&str> {
        match self {
            Edit::InsertText { text, .. } | Edit::InsertParagraph { text, .. } => Some(text),
            _ => None,
        }
    }
}

/// Why an edit did not land. Every variant is decided before the document changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditError {
    /// The node is gone: a structural edit that was sequenced first removed it.
    Gone,
    /// The edit addresses something this increment does not model (a part, a merged cell, a
    /// nested paragraph insertion, a foreign node kind).
    Unsupported,
    /// An offset past the paragraph or inside a character.
    BadOffset,
    /// The paragraph is the body's last one, which a document keeps.
    LastParagraph,
    /// The run list or the id list does not match the text or the nodes it is meant to describe.
    Mismatch,
    /// This replica has minted every id of its slice.
    Exhausted,
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            EditError::Gone => "the node is gone",
            EditError::Unsupported => "the node or edit is not one this adapter models",
            EditError::BadOffset => "the offset is past the paragraph or inside a character",
            EditError::LastParagraph => "a document keeps its last paragraph",
            EditError::Mismatch => "the carried runs or ids do not describe what they are applied to",
            EditError::Exhausted => "this replica has no id left to mint",
        })
    }
}

/// What applying an edit produced.
#[derive(Clone, Debug, PartialEq)]
pub struct Effect {
    /// The edit that takes this one back, for the per-user undo stack.
    ///
    /// Formatting and table inverses are exact: they carry the previous runs, mark and props or
    /// the removed row and its ids. The text inverses of the first increment restore text only:
    /// [`Edit::RemoveParagraph`]'s inverse re-creates the paragraph with default paragraph and
    /// character properties and without the non-text content the removal dropped;
    /// [`Edit::DeleteRange`]'s inverse re-inserts the characters without their formatting. A test
    /// that checks a text restoration checks the text, not the block as it was.
    pub inverse: Edit,
    /// The nodes whose content the edit touched, including the ones it created.
    pub touched: Vec<BlockId>,
}

/// Apply an edit to the document, through the document's own primitives.
///
/// The caller applies one edit at a time, in the order the relay sequenced them, on every
/// replica. An edit that cannot land changes nothing.
pub fn apply(doc: &mut Document, ids: &mut IdMap, edit: &Edit) -> Result<Effect, EditError> {
    match edit {
        Edit::InsertText { block, at, text } => insert_text(doc, ids, *block, *at, text),
        Edit::DeleteRange { block, from, to } => delete_range(doc, ids, *block, *from, *to),
        Edit::RemoveParagraph { block } => remove_paragraph(doc, ids, *block),
        Edit::InsertParagraph { after, id, text } => insert_paragraph(doc, ids, *after, *id, text),
        Edit::SetFormat { block, patch } => set_format(doc, ids, *block, patch),
        Edit::InsertRow { table, index, row, ids: minted } => insert_row(doc, ids, *table, *index, row, minted),
        Edit::RemoveRow { table, index } => remove_row(doc, ids, *table, *index),
        Edit::InsertColumn { table, index, ids: minted } => insert_column(doc, ids, *table, *index, minted),
        Edit::RemoveColumn { table, index } => remove_column(doc, ids, *table, *index),
    }
}

fn insert_text(doc: &mut Document, ids: &mut IdMap, block: BlockId, at: usize, text: &str) -> Result<Effect, EditError> {
    let path = resolve(ids, block)?;
    let para = paragraph(doc, &path)?;
    check_offset(para, at)?;
    // The paragraph filters U+FFFC out of the text it inserts, so the end of what landed is the
    // offset the primitive reports, not `at` plus the length of the caller's string.
    let end = doc.insert_text(&Pos::new(StoryRef::Body, Path(path), at), text, &CharProps::default()).map_err(|_| EditError::BadOffset)?.off;
    Ok(Effect { inverse: Edit::DeleteRange { block, from: at, to: end }, touched: vec![block] })
}

fn delete_range(doc: &mut Document, ids: &mut IdMap, block: BlockId, from: usize, to: usize) -> Result<Effect, EditError> {
    let path = resolve(ids, block)?;
    let para = paragraph(doc, &path)?;
    if from > to {
        return Err(EditError::BadOffset);
    }
    check_offset(para, from)?;
    check_offset(para, to)?;
    // The offsets name the paragraph's stored bytes — the coordinates `delete_range` edits in,
    // object placeholders included — so the text to put back is the same span.
    let text = para.text.get(from..to).ok_or(EditError::BadOffset)?.to_owned();
    if text.contains(OBJ) {
        // Putting an object back is the fragment-carrying inverse, which this increment does not
        // have; restoring its placeholder as text would lose the object.
        return Err(EditError::Unsupported);
    }
    doc.delete_range(&Pos::new(StoryRef::Body, Path(path.clone()), from), &Pos::new(StoryRef::Body, Path(path), to))
        .map_err(|_| EditError::BadOffset)?;
    Ok(Effect { inverse: Edit::InsertText { block, at: from, text }, touched: vec![block] })
}

fn remove_paragraph(doc: &mut Document, ids: &mut IdMap, block: BlockId) -> Result<Effect, EditError> {
    let path = resolve(ids, block)?;
    if path.len() != 1 {
        return Err(EditError::Unsupported);
    }
    let index = index_of(&path)?;
    let para = paragraph(doc, &path)?;
    if doc.body.len() <= 1 {
        return Err(EditError::LastParagraph);
    }
    // `Document::remove_block` appends a blank paragraph when the block it leaves last is a table.
    // That paragraph is born without an id, so a session could not edit it and the inverse would
    // leave it behind: refuse until the replacement's identity travels with the edit.
    if index + 1 == doc.body.len() && index > 0 && doc.body.get(index - 1).is_some_and(|block| matches!(block.as_ref(), Block::Table(_))) {
        return Err(EditError::Unsupported);
    }
    let text = para.plain_text();
    let after = index.checked_sub(1).and_then(|i| ids.id_at(i));
    doc.remove_block(StoryRef::Body, &Path::top(index)).map_err(|_| EditError::Unsupported)?;
    ids.removed(index);
    Ok(Effect { inverse: Edit::InsertParagraph { after, id: block, text }, touched: vec![block] })
}

fn insert_paragraph(doc: &mut Document, ids: &mut IdMap, after: Option<BlockId>, id: BlockId, text: &str) -> Result<Effect, EditError> {
    let index = match after {
        Some(block) => {
            let path = resolve(ids, block)?;
            if path.len() != 1 {
                return Err(EditError::Unsupported);
            }
            index_of(&path)?.saturating_add(1)
        }
        None => 0,
    };
    if ids.path(id).is_some() {
        return Err(EditError::Unsupported);
    }
    let block = Block::Para(Paragraph::with_text(text, CharProps::default()));
    doc.insert_block(StoryRef::Body, &Path::top(index), block).map_err(|_| EditError::BadOffset)?;
    ids.shifted(index);
    ids.put_index(index, id);
    Ok(Effect { inverse: Edit::RemoveParagraph { block: id }, touched: vec![id] })
}

fn set_format(doc: &mut Document, ids: &mut IdMap, block: BlockId, patch: &FormatPatch) -> Result<Effect, EditError> {
    let path = resolve(ids, block)?;
    let para = paragraph(doc, &path)?;
    if let Some(runs) = &patch.runs {
        check_runs(runs, &para.text)?;
    }
    if patch.runs.is_none() && patch.mark.is_none() && patch.props.is_none() {
        return Err(EditError::Unsupported);
    }
    let inverse = Edit::SetFormat {
        block,
        patch: Box::new(FormatPatch { runs: Some(para.runs.clone()), mark: Some(para.mark.clone()), props: Some(para.props.clone()) }),
    };
    let para = doc.para_mut(StoryRef::Body, &Path(path)).map_err(|_| EditError::Unsupported)?;
    if let Some(runs) = &patch.runs {
        para.runs = runs.clone();
    }
    if let Some(mark) = &patch.mark {
        para.mark = mark.clone();
    }
    if let Some(props) = &patch.props {
        para.props = props.clone();
    }
    para.touch();
    Ok(Effect { inverse, touched: vec![block] })
}

fn insert_row(doc: &mut Document, ids: &mut IdMap, table: BlockId, index: usize, row: &Row, minted: &[BlockId]) -> Result<Effect, EditError> {
    let path = resolve(ids, table)?;
    let at = {
        let table = table_at(doc, &path)?;
        if table.rows.len() >= MAX_ROWS {
            return Err(EditError::Unsupported);
        }
        index.min(table.rows.len())
    };
    // `Document::insert_block` refuses a table that would nest deeper than `MAX_TABLE_DEPTH`; a
    // row reaches the same limit through the nested tables it carries, below its own table.
    if Path(path.clone()).depth().saturating_add(row_table_height(row)) > MAX_TABLE_DEPTH {
        return Err(EditError::Unsupported);
    }
    let paths = row_paths(row);
    if paths.len() != minted.len() {
        return Err(EditError::Mismatch);
    }
    check_minted(ids, minted)?;
    let at_u32 = u32::try_from(at).map_err(|_| EditError::BadOffset)?;
    ids.shift(&path, at_u32, 1);
    doc.table_mut(StoryRef::Body, &Path(path.clone())).map_err(|_| EditError::Unsupported)?.rows.insert(at, row.clone());
    for (relative, id) in paths.into_iter().zip(minted) {
        let mut node = path.clone();
        node.push(at_u32);
        node.extend(relative);
        ids.put(node, *id);
    }
    Ok(Effect { inverse: Edit::RemoveRow { table, index: at }, touched: Vec::new() })
}

fn remove_row(doc: &mut Document, ids: &mut IdMap, table: BlockId, index: usize) -> Result<Effect, EditError> {
    let path = resolve(ids, table)?;
    let row = {
        let table = table_at(doc, &path)?;
        if index >= table.rows.len() {
            return Err(EditError::Gone);
        }
        if table.rows.len() <= 1 {
            // `Table::insert_row` copies an existing row: a table with none cannot get one back,
            // so the removal would not be undoable through its inverse.
            return Err(EditError::Unsupported);
        }
        table.rows.get(index).ok_or(EditError::Gone)?.clone()
    };
    // The row's nodes already have ids on every replica; the inverse hands those back instead of
    // minting new ones, so replaying a removal spends nothing from a replica's slice and the
    // restored nodes keep the identities the session knew.
    let restored = row_ids(ids, &path, index, &row)?;
    doc.table_mut(StoryRef::Body, &Path(path.clone())).map_err(|_| EditError::Unsupported)?.rows.remove(index);
    ids.remove(&path, u32::try_from(index).map_err(|_| EditError::BadOffset)?);
    Ok(Effect { inverse: Edit::InsertRow { table, index, row, ids: restored }, touched: Vec::new() })
}

fn insert_column(doc: &mut Document, ids: &mut IdMap, table: BlockId, index: usize, minted: &[BlockId]) -> Result<Effect, EditError> {
    let path = resolve(ids, table)?;
    let plan = {
        let table = table_at(doc, &path)?;
        if table.grid.len() >= MAX_COLS {
            return Err(EditError::Unsupported);
        }
        if index > table.grid.len() {
            return Err(EditError::BadOffset);
        }
        plain_grid(table)?;
        column_insert_plan(table, index)
    };
    if minted.len() != column_cells_created_from(&plan).saturating_mul(2) {
        return Err(EditError::Mismatch);
    }
    check_minted(ids, minted)?;
    let shifts = column_shifts(&path, &plan)?;
    doc.table_mut(StoryRef::Body, &Path(path.clone())).map_err(|_| EditError::Unsupported)?.insert_col(index);
    // Every row that gains a cell moves its cells at or after it in one pass, not one scan each.
    ids.shift_many(&shifts);
    let mut minted = minted.iter();
    for (r, at) in plan.into_iter().enumerate() {
        let Some(at) = at else { continue };
        let row = u32::try_from(r).map_err(|_| EditError::BadOffset)?;
        let cell = u32::try_from(at).map_err(|_| EditError::BadOffset)?;
        let mut cell_path = with_tail(&path, row);
        cell_path.push(cell);
        let Some(cell_id) = minted.next() else { return Err(EditError::Mismatch) };
        ids.put(cell_path.clone(), *cell_id);
        let Some(block_id) = minted.next() else { return Err(EditError::Mismatch) };
        let mut block_path = cell_path;
        block_path.push(0);
        ids.put(block_path, *block_id);
    }
    Ok(Effect { inverse: Edit::RemoveColumn { table, index }, touched: Vec::new() })
}

fn remove_column(doc: &mut Document, ids: &mut IdMap, table: BlockId, index: usize) -> Result<Effect, EditError> {
    let path = resolve(ids, table)?;
    let (removals, restored) = {
        let table = table_at(doc, &path)?;
        if table.grid.len() <= 1 {
            return Err(EditError::Unsupported);
        }
        if index >= table.grid.len() {
            return Err(EditError::BadOffset);
        }
        let cells = column_removal_cells(table, index)?;
        let mut removals = Vec::with_capacity(cells.len());
        let mut restored = Vec::with_capacity(cells.len().saturating_mul(2));
        for (r, cell) in cells.into_iter().enumerate() {
            let row = u32::try_from(r).map_err(|_| EditError::BadOffset)?;
            let cell = u32::try_from(cell).map_err(|_| EditError::BadOffset)?;
            let mut cell_path = with_tail(&path, row);
            cell_path.push(cell);
            // The cells are plain and empty, so the inverse's two ids per row are the cell and its
            // one paragraph; they are already numbered, and the inverse hands them back rather
            // than minting new ones.
            restored.push(ids.id_for(&cell_path).ok_or(EditError::Unsupported)?);
            let mut block_path = cell_path;
            block_path.push(0);
            restored.push(ids.id_for(&block_path).ok_or(EditError::Unsupported)?);
            removals.push((with_tail(&path, row), cell));
        }
        (removals, restored)
    };
    doc.table_mut(StoryRef::Body, &Path(path)).map_err(|_| EditError::Unsupported)?.delete_col(index);
    ids.remove_many(&removals);
    Ok(Effect { inverse: Edit::InsertColumn { table, index, ids: restored }, touched: Vec::new() })
}

/// The cell each row loses when grid column `g` is removed.
///
/// Only a plain rectangular grid of empty cells is accepted — the shape whose removal
/// [`Table::insert_col`] reverses exactly, which is what keeps [`Edit::RemoveColumn`]'s inverse
/// honest. A merged cell, a row that does not reach the column, a cell that holds content and a
/// grid whose widths the inverse would restore differently are refused rather than half-restored.
fn column_removal_cells(table: &Table, g: usize) -> Result<Vec<usize>, EditError> {
    plain_grid(table)?;
    let removed = table.grid.get(g).copied().ok_or(EditError::BadOffset)?;
    // `insert_col` copies the width of the column now at `g`; a uniform grid therefore brings the
    // removed width back, and any other grid is refused instead of restored with new geometry.
    let mut rest = table.grid.clone();
    rest.remove(g);
    let width = rest.get(g.min(rest.len().saturating_sub(1))).copied().unwrap_or(72.0);
    if width != removed {
        return Err(EditError::Unsupported);
    }
    for row in &table.rows {
        let cell = row.cells.get(g).ok_or(EditError::Unsupported)?;
        if !is_plain_empty_cell(cell, removed) {
            return Err(EditError::Unsupported);
        }
    }
    Ok(vec![g; table.rows.len()])
}

/// The grid must be a plain rectangle for a column edit and its inverse to be the same change
/// backwards: every row covers the grid with single-span cells, no vertical merge, no `gridBefore`
/// or `gridAfter` offset. `insert_col` widens a spanning cell instead of adding one, and the
/// removal of a widened cell has no single-cell inverse, so merged and ragged grids are refused
/// before either edit.
fn plain_grid(table: &Table) -> Result<(), EditError> {
    if table.grid.len() > MAX_COLS {
        return Err(EditError::Unsupported);
    }
    for row in &table.rows {
        if row.first_grid() != 0 || row.grid_after() != 0 || row.cells.len() != table.grid.len() {
            return Err(EditError::Unsupported);
        }
        for cell in &row.cells {
            if cell.span() != 1 || cell.props.vmerge != VMerge::None {
                return Err(EditError::Unsupported);
            }
        }
    }
    Ok(())
}

/// The cell `insert_col` creates for a grid column of width `w`: one empty paragraph, default cell
/// properties but the width, and no content controls.
fn is_plain_empty_cell(cell: &Cell, width: f32) -> bool {
    cell.controls.is_empty()
        && cell.props == CellProps { width: Some(width), span: 1, ..CellProps::default() }
        && cell.blocks.len() == 1
        && cell.blocks.first().is_some_and(|block| block.as_para() == Some(&Paragraph::new()))
}

/// Where every row that gains a cell has to move its cells, in one batch.
fn column_shifts(table_path: &[u32], plan: &[Option<usize>]) -> Result<Vec<(Vec<u32>, u32, i64)>, EditError> {
    let mut shifts = Vec::with_capacity(plan.len());
    for (r, at) in plan.iter().enumerate() {
        let Some(at) = at else { continue };
        let row = u32::try_from(r).map_err(|_| EditError::BadOffset)?;
        shifts.push((with_tail(table_path, row), u32::try_from(*at).map_err(|_| EditError::BadOffset)?, 1));
    }
    Ok(shifts)
}

/// How many rows gain a fresh cell when grid column `g` is inserted: one empty cell each, two ids
/// (the cell and its paragraph). A row whose cell only widens gains nothing.
pub fn column_cells_created(table: &Table, index: usize) -> usize {
    column_cells_created_from(&column_insert_plan(table, index))
}

fn column_cells_created_from(plan: &[Option<usize>]) -> usize {
    plan.iter().filter(|at| at.is_some()).count()
}

/// What inserting grid column `g` does to a row's cell list: `Some(index)` is the cell a new empty
/// cell appears in front of, `None` says a cell spanning the column widens instead.
fn column_insert_plan(table: &Table, g: usize) -> Vec<Option<usize>> {
    table
        .rows
        .iter()
        .map(|row| {
            let mut x = 0usize;
            for (i, cell) in row.cells.iter().enumerate() {
                if g <= x {
                    return Some(i);
                }
                if g < x.saturating_add(cell.span()) {
                    return None;
                }
                x = x.saturating_add(cell.span());
            }
            Some(row.cells.len())
        })
        .collect()
}

fn with_tail(path: &[u32], tail: u32) -> Vec<u32> {
    let mut full = path.to_vec();
    full.push(tail);
    full
}

fn resolve(ids: &IdMap, block: BlockId) -> Result<Vec<u32>, EditError> {
    ids.path(block).map(<[u32]>::to_vec).ok_or(EditError::Gone)
}

fn index_of(path: &[u32]) -> Result<usize, EditError> {
    match path {
        [index] => usize::try_from(*index).map_err(|_| EditError::Unsupported),
        _ => Err(EditError::Unsupported),
    }
}

fn paragraph<'a>(doc: &'a Document, path: &[u32]) -> Result<&'a Paragraph, EditError> {
    doc.para(StoryRef::Body, &Path(path.to_vec())).ok_or(EditError::Unsupported)
}

fn table_at<'a>(doc: &'a Document, path: &[u32]) -> Result<&'a Table, EditError> {
    doc.table(StoryRef::Body, &Path(path.to_vec())).ok_or(EditError::Unsupported)
}

/// An offset must be a byte boundary of the paragraph's stored text: the coordinates every
/// document primitive takes, where an inline object is one three-byte placeholder and not its
/// rendered text.
fn check_offset(para: &Paragraph, at: usize) -> Result<(), EditError> {
    if at > para.text.len() || !para.text.is_char_boundary(at) {
        return Err(EditError::BadOffset);
    }
    Ok(())
}

/// A run list must cover the paragraph's text exactly, on character boundaries: a stale run list
/// from a text that has since changed is refused, not clamped.
fn check_runs(runs: &[Run], text: &str) -> Result<(), EditError> {
    if runs.is_empty() {
        return if text.is_empty() { Ok(()) } else { Err(EditError::Mismatch) };
    }
    let mut end = 0usize;
    for run in runs {
        if run.len == 0 {
            return Err(EditError::Mismatch);
        }
        end = end.checked_add(run.len).ok_or(EditError::Mismatch)?;
        if end > text.len() || !text.is_char_boundary(end) {
            return Err(EditError::Mismatch);
        }
    }
    if end != text.len() {
        return Err(EditError::Mismatch);
    }
    Ok(())
}

/// An edit that carries ids for the nodes it creates must not take an id that is still live:
/// [`IdMap::put`] would move that id off the node that holds it and leave the node unaddressable.
/// The ids of removed nodes are no longer live, which is how a restoration hands them back.
fn check_minted(ids: &IdMap, minted: &[BlockId]) -> Result<(), EditError> {
    let mut seen = HashSet::with_capacity(minted.len());
    for id in minted {
        if !seen.insert(*id) || ids.path(*id).is_some() {
            return Err(EditError::Mismatch);
        }
    }
    Ok(())
}

/// The ids the row at `index` already has, in the order [`row_paths`] walks them.
fn row_ids(ids: &IdMap, table_path: &[u32], index: usize, row: &Row) -> Result<Vec<BlockId>, EditError> {
    let at = u32::try_from(index).map_err(|_| EditError::BadOffset)?;
    let mut out = Vec::new();
    for relative in row_paths(row) {
        let mut node = table_path.to_vec();
        node.push(at);
        node.extend(relative);
        out.push(ids.id_for(node.as_slice()).ok_or(EditError::Unsupported)?);
    }
    Ok(out)
}

/// How many tables deep the row nests, below the table it is inserted into: 0 when it carries no
/// table, and one unit per table level, the way [`Path::depth`] and `Document::insert_block` count.
fn row_table_height(row: &Row) -> usize {
    let mut most = 0;
    let mut stack: Vec<(&Block, usize)> = row.cells.iter().flat_map(|cell| cell.blocks.iter().map(|block| (block.as_ref(), 1))).collect();
    while let Some((block, depth)) = stack.pop() {
        if let Block::Table(table) = block {
            most = most.max(depth);
            let next = depth.saturating_add(1);
            for r in &table.rows {
                for cell in &r.cells {
                    stack.extend(cell.blocks.iter().map(|block| (block.as_ref(), next)));
                }
            }
        }
    }
    most
}

/// The relative paths of the nodes a cell introduces (the cell, then its blocks). Kept next to
/// [`row_paths`] so a caller that builds an [`Edit::InsertRow`] uses the same walk the adapter
/// records ids by.
pub fn cell_node_paths(index: usize, cell: &wordcraft_doc::Cell) -> Vec<Vec<u32>> {
    let mut paths = Vec::new();
    cell_paths(index, cell, &mut paths, 0);
    paths
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{GENERATED_BASE, IDS_PER_REPLICA};
    use wordcraft_doc::props::CharProps;
    use wordcraft_doc::{InlineObject, Paragraph, Table};

    fn document(texts: &[&str]) -> Document {
        let mut doc = Document::new();
        doc.body.clear();
        for text in texts {
            doc.body.push(std::sync::Arc::new(Block::Para(Paragraph::with_text(text, CharProps::default()))));
        }
        doc
    }

    fn table_only(rows: usize, cols: usize) -> Document {
        let mut doc = Document::new();
        doc.body.clear();
        doc.body.push(std::sync::Arc::new(Block::Table(Table::new(rows, cols, 200.0))));
        doc
    }

    /// A table nested `depth` times, one cell wide, with an empty paragraph at the bottom.
    fn nested_table(depth: usize) -> Table {
        let mut table = Table::new(1, 1, 200.0);
        for _ in 1..depth {
            let mut outer = Table::new(1, 1, 200.0);
            outer.rows[0].cells[0].blocks = vec![std::sync::Arc::new(Block::Table(table))];
            table = outer;
        }
        table
    }

    fn body_text(doc: &Document) -> Vec<String> {
        doc.body.iter().map(|block| block.as_para().map(Paragraph::plain_text).unwrap_or_default()).collect::<Vec<_>>()
    }

    #[test]
    fn typing_reaches_the_paragraph_and_reports_its_inverse() {
        let mut doc = document(&["Hello"]);
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("an id");
        let effect = apply(&mut doc, &mut ids, &Edit::InsertText { block, at: 5, text: " there".into() }).expect("it lands");
        assert_eq!(body_text(&doc), ["Hello there"]);
        assert_eq!(effect.inverse, Edit::DeleteRange { block, from: 5, to: 11 });
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse lands");
        assert_eq!(body_text(&doc), ["Hello"]);
    }

    #[test]
    fn a_removed_paragraph_comes_back_with_its_text_from_the_inverse() {
        let mut doc = document(&["one", "two", "three"]);
        let mut ids = IdMap::bind(&doc, 1);
        let two = ids.id_at(1).expect("an id");
        let effect = apply(&mut doc, &mut ids, &Edit::RemoveParagraph { block: two }).expect("it lands");
        assert_eq!(body_text(&doc), ["one", "three"]);
        assert_eq!(ids.index(two), None);
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse lands");
        assert_eq!(body_text(&doc), ["one", "two", "three"]);
        assert_eq!(ids.index(two), Some(1));
    }

    #[test]
    fn an_edit_inside_a_character_or_past_the_end_changes_nothing() {
        let mut doc = document(&["привет"]);
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("an id");
        assert_eq!(apply(&mut doc, &mut ids, &Edit::InsertText { block, at: 1, text: "x".into() }), Err(EditError::BadOffset));
        assert_eq!(apply(&mut doc, &mut ids, &Edit::InsertText { block, at: 7, text: "x".into() }), Err(EditError::BadOffset));
        assert_eq!(body_text(&doc), ["привет"]);
    }

    #[test]
    fn the_last_paragraph_is_kept() {
        let mut doc = document(&["only"]);
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("an id");
        assert_eq!(apply(&mut doc, &mut ids, &Edit::RemoveParagraph { block }), Err(EditError::LastParagraph));
        assert_eq!(body_text(&doc), ["only"]);
    }

    #[test]
    fn a_gone_block_is_refused_before_anything_moves() {
        let mut doc = document(&["one", "two"]);
        let mut ids = IdMap::bind(&doc, 1);
        let one = ids.id_at(0).expect("an id");
        apply(&mut doc, &mut ids, &Edit::RemoveParagraph { block: one }).expect("it lands");
        assert_eq!(apply(&mut doc, &mut ids, &Edit::InsertText { block: one, at: 0, text: "x".into() }), Err(EditError::Gone));
        assert_eq!(body_text(&doc), ["two"]);
    }

    #[test]
    fn formatting_replaces_the_runs_and_its_inverse_restores_them() {
        let mut doc = document(&["Hello world"]);
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("an id");
        let bold = Run { len: 5, props: CharProps { bold: Some(true), ..CharProps::default() } };
        let rest = Run { len: 6, props: CharProps::default() };
        let effect = apply(
            &mut doc,
            &mut ids,
            &Edit::SetFormat { block, patch: Box::new(FormatPatch { runs: Some(vec![bold, rest]), ..FormatPatch::default() }) },
        )
        .expect("it lands");
        let para = doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph");
        assert_eq!(para.runs.first().and_then(|run| run.props.bold), Some(true));
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse lands");
        let para = doc.para(StoryRef::Body, &Path::top(0)).expect("the paragraph");
        assert_eq!(para.runs.len(), 1, "the inverse restores the one run the paragraph had");
        assert_eq!(para.runs[0].len, 11);
        assert_eq!(para.runs[0].props.bold, None, "the inverse removes the bold the forward edit added");
        assert_eq!(body_text(&doc), ["Hello world"]);
    }

    #[test]
    fn a_run_list_that_does_not_cover_the_text_is_refused() {
        let mut doc = document(&["Hello"]);
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("an id");
        let short = vec![Run { len: 4, props: CharProps::default() }];
        let edit = Edit::SetFormat { block, patch: Box::new(FormatPatch { runs: Some(short), ..FormatPatch::default() }) };
        assert_eq!(apply(&mut doc, &mut ids, &edit), Err(EditError::Mismatch));
        let split = vec![Run { len: 2, props: CharProps::default() }, Run { len: 3, props: CharProps::default() }];
        let edit = Edit::SetFormat { block, patch: Box::new(FormatPatch { runs: Some(split), ..FormatPatch::default() }) };
        assert!(apply(&mut doc, &mut ids, &edit).is_ok());
    }

    #[test]
    fn a_row_insert_and_remove_keep_the_ids_of_the_other_rows() {
        let mut doc = Document::new();
        doc.body.clear();
        doc.body.push(std::sync::Arc::new(Block::Table(Table::new(2, 2, 200.0))));
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        let second_row = ids.id_for(&[0, 1]).expect("row 1");
        let cell = ids.id_for(&[0, 0, 1, 0]).expect("a cell paragraph");
        let mut inserted = Table::new(1, 2, 200.0);
        inserted.rows[0].cells[0] = wordcraft_doc::Cell::with_text("new");
        let row = inserted.rows.remove(0);
        let minted = ids.allocate_many(row_paths(&row).len()).expect("room");
        apply(&mut doc, &mut ids, &Edit::InsertRow { table, index: 1, row, ids: minted }).expect("the row lands");
        assert_eq!(ids.path(second_row), Some(&[0, 2][..]), "the row below moved down");
        assert_eq!(ids.path(cell), Some(&[0, 0, 1, 0][..]), "a cell above the insertion stayed");
        let effect = apply(&mut doc, &mut ids, &Edit::RemoveRow { table, index: 1 }).expect("the row goes");
        assert_eq!(ids.path(second_row), Some(&[0, 1][..]), "the row below moved back");
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse restores the row and its text");
        assert_eq!(ids.path(second_row), Some(&[0, 2][..]));
        let restored = doc.table(StoryRef::Body, &Path::top(0)).expect("the table");
        let text = restored
            .rows
            .get(1)
            .and_then(|row| row.cells.first())
            .and_then(|cell| cell.blocks.first())
            .and_then(|block| block.as_para())
            .map(Paragraph::plain_text);
        assert_eq!(text.as_deref(), Some("new"), "the removed row came back with its content");
    }

    #[test]
    fn an_inserted_column_and_its_removal_are_exact_inverses() {
        let mut doc = Document::new();
        doc.body.clear();
        doc.body.push(std::sync::Arc::new(Block::Table(Table::new(2, 2, 200.0))));
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        let right_cell = ids.id_for(&[0, 0, 1, 0]).expect("a cell paragraph");
        let minted = ids.allocate_many(4).expect("two rows gain a cell");
        let effect = apply(&mut doc, &mut ids, &Edit::InsertColumn { table, index: 1, ids: minted }).expect("the column lands");
        assert_eq!(ids.path(right_cell), Some(&[0, 0, 2, 0][..]), "the cell right of the new one moved");
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").grid.len(), 3);
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse lands");
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").grid.len(), 2);
        assert_eq!(ids.path(right_cell), Some(&[0, 0, 1, 0][..]));
    }

    #[test]
    fn a_typed_placeholder_does_not_widen_the_inverse() {
        let mut doc = document(&["abcde"]);
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("an id");
        // The paragraph drops U+FFFC from typed text; the inverse must delete what landed.
        let effect = apply(&mut doc, &mut ids, &Edit::InsertText { block, at: 0, text: format!("X{OBJ}") }).expect("it lands");
        assert_eq!(body_text(&doc), ["Xabcde"]);
        assert_eq!(effect.inverse, Edit::DeleteRange { block, from: 0, to: 1 });
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse lands");
        assert_eq!(body_text(&doc), ["abcde"]);
    }

    #[test]
    fn text_offsets_are_stored_bytes_and_an_object_range_is_refused() {
        let mut doc = document(&["abcdef"]);
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(0).expect("an id");
        let object = InlineObject::Opaque { format: "docx".into(), xml: String::new(), text: String::new() };
        doc.para_mut(StoryRef::Body, &Path::top(0))
            .expect("the paragraph")
            .insert_object(2, object, &CharProps::default())
            .expect("the object lands");
        // Stored text is now `ab<obj>cdef`: the placeholder is one character, three bytes.
        assert_eq!(body_text(&doc), ["abcdef"], "the placeholder adds no plain text");
        assert_eq!(
            apply(&mut doc, &mut ids, &Edit::DeleteRange { block, from: 2, to: 5 }),
            Err(EditError::Unsupported),
            "a range over an object needs the fragment-carrying inverse"
        );
        assert!(
            apply(&mut doc, &mut ids, &Edit::InsertText { block, at: 9, text: "!".into() }).is_ok(),
            "the stored end of the paragraph is a valid offset"
        );
        let effect = apply(&mut doc, &mut ids, &Edit::DeleteRange { block, from: 5, to: 6 }).expect("the byte after the object is a character");
        assert_eq!(effect.inverse, Edit::InsertText { block, at: 5, text: "c".into() });
        assert_eq!(body_text(&doc), ["abdef!"]);
    }

    #[test]
    fn the_paragraph_after_a_trailing_table_is_not_removed() {
        let mut doc = Document::new();
        doc.body.clear();
        doc.body.push(std::sync::Arc::new(Block::Table(Table::new(1, 1, 200.0))));
        doc.body.push(std::sync::Arc::new(Block::Para(Paragraph::with_text("after", CharProps::default()))));
        let mut ids = IdMap::bind(&doc, 1);
        let block = ids.id_at(1).expect("an id");
        // Removing it makes the document append a fresh, unnumbered paragraph; the inverse would
        // leave that paragraph behind.
        assert_eq!(apply(&mut doc, &mut ids, &Edit::RemoveParagraph { block }), Err(EditError::Unsupported));
        assert_eq!(doc.body.len(), 2);
        assert_eq!(ids.index(block), Some(1));
    }

    #[test]
    fn a_row_that_would_nest_tables_past_the_limit_is_refused() {
        let mut doc = table_only(2, 1);
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        let row_with = |depth: usize| {
            let mut host = Table::new(1, 1, 200.0);
            host.rows[0].cells[0].blocks = vec![std::sync::Arc::new(Block::Table(nested_table(depth)))];
            host.rows.remove(0)
        };
        let refused = row_with(MAX_TABLE_DEPTH + 1);
        let minted = ids.allocate_many(row_paths(&refused).len()).expect("room");
        assert_eq!(apply(&mut doc, &mut ids, &Edit::InsertRow { table, index: 0, row: refused, ids: minted }), Err(EditError::Unsupported));
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").rows.len(), 2, "nothing was inserted");

        let accepted = row_with(MAX_TABLE_DEPTH);
        let minted = ids.allocate_many(row_paths(&accepted).len()).expect("room");
        apply(&mut doc, &mut ids, &Edit::InsertRow { table, index: 0, row: accepted, ids: minted })
            .expect("a row reaching the depth limit still lands");
    }

    #[test]
    fn an_inserted_row_cannot_take_an_id_that_is_live() {
        let mut doc = table_only(2, 2);
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        let live = ids.id_for(&[0, 0, 0, 0]).expect("a cell paragraph");
        let row = Table::new(1, 2, 200.0).rows.remove(0);
        let mut minted = ids.allocate_many(row_paths(&row).len()).expect("room");
        minted[0] = live;
        assert_eq!(apply(&mut doc, &mut ids, &Edit::InsertRow { table, index: 0, row, ids: minted }), Err(EditError::Mismatch));
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").rows.len(), 2, "nothing was inserted");
        assert_eq!(ids.path(live), Some(&[0, 0, 0, 0][..]), "the live node still holds its id");

        let row = Table::new(1, 2, 200.0).rows.remove(0);
        let dup = ids.allocate_many(1).expect("room").remove(0);
        let minted = vec![dup; row_paths(&row).len()];
        assert_eq!(apply(&mut doc, &mut ids, &Edit::InsertRow { table, index: 0, row, ids: minted }), Err(EditError::Mismatch));
    }

    #[test]
    fn the_last_row_is_not_removed() {
        let mut doc = table_only(1, 2);
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        assert_eq!(apply(&mut doc, &mut ids, &Edit::RemoveRow { table, index: 0 }), Err(EditError::Unsupported));
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").rows.len(), 1);
    }

    #[test]
    fn replaying_a_removal_spends_no_ids() {
        let mut doc = table_only(2, 2);
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        // Spend the replica's whole slice: the next allocation is refused, and a removal still
        // lands because its inverse hands the removed nodes' own ids back.
        let last = BlockId(GENERATED_BASE.saturating_add(IDS_PER_REPLICA.saturating_mul(2)).saturating_sub(1));
        ids.put_index(9, last);
        assert!(ids.allocate().is_err(), "the slice is spent");
        let effect = apply(&mut doc, &mut ids, &Edit::RemoveRow { table, index: 1 }).expect("replay does not allocate");
        let restored = match &effect.inverse {
            Edit::InsertRow { ids, .. } => ids.clone(),
            _ => Vec::new(),
        };
        assert!(!restored.is_empty(), "the inverse carries the removed nodes' ids");
        apply(&mut doc, &mut ids, &effect.inverse).expect("the inverse hands the ids back");
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").rows.len(), 2);
        assert!(restored.iter().all(|id| ids.path(*id).is_some()), "the restored nodes kept their ids");
    }

    #[test]
    fn a_column_edit_on_a_merged_grid_is_refused() {
        let mut doc = table_only(1, 2);
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        {
            let table_mut = doc.table_mut(StoryRef::Body, &Path::top(0)).expect("the table");
            table_mut.rows[0].cells[1].props.span = 2;
        }
        let minted = ids.allocate_many(2).expect("room");
        assert_eq!(apply(&mut doc, &mut ids, &Edit::InsertColumn { table, index: 0, ids: minted }), Err(EditError::Unsupported));
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").grid.len(), 2);
        assert_eq!(apply(&mut doc, &mut ids, &Edit::RemoveColumn { table, index: 0 }), Err(EditError::Unsupported));

        let mut doc = table_only(1, 2);
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        {
            let table_mut = doc.table_mut(StoryRef::Body, &Path::top(0)).expect("the table");
            table_mut.rows[0].props.grid_before = 1;
        }
        let minted = ids.allocate_many(2).expect("room");
        assert_eq!(apply(&mut doc, &mut ids, &Edit::InsertColumn { table, index: 0, ids: minted }), Err(EditError::Unsupported));
    }

    #[test]
    fn a_column_of_another_width_is_not_removed() {
        let mut doc = table_only(1, 2);
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        {
            let table_mut = doc.table_mut(StoryRef::Body, &Path::top(0)).expect("the table");
            table_mut.grid = vec![60.0, 120.0];
        }
        // `insert_col` copies the width now at the index; here that would be 120, not the removed
        // 60, so the inverse would restore a different grid.
        assert_eq!(apply(&mut doc, &mut ids, &Edit::RemoveColumn { table, index: 0 }), Err(EditError::Unsupported));
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").grid, vec![60.0, 120.0]);
    }

    #[test]
    fn a_column_insert_and_its_removal_keep_widths_cells_and_ids() {
        let mut doc = table_only(1, 2);
        let mut ids = IdMap::bind(&doc, 1);
        let table = ids.id_at(0).expect("the table id");
        let widths = doc.table(StoryRef::Body, &Path::top(0)).expect("the table").grid.clone();
        let right_cell = ids.id_for(&[0, 0, 1]).expect("the cell right of the insertion");
        let minted = ids.allocate_many(2).expect("one row gains one cell");
        let effect = apply(&mut doc, &mut ids, &Edit::InsertColumn { table, index: 1, ids: minted.clone() }).expect("the column lands");
        let removal = apply(&mut doc, &mut ids, &effect.inverse).expect("the column goes");
        assert_eq!(removal.inverse, Edit::InsertColumn { table, index: 1, ids: minted.clone() }, "the inverse hands the removed ids back");
        let table_now = doc.table(StoryRef::Body, &Path::top(0)).expect("the table");
        assert_eq!(table_now.grid, widths, "the removed column's width came back");
        assert_eq!(table_now.rows[0].cells.len(), 2);
        assert_eq!(ids.path(minted[0]), None, "the removed cell's id is gone");
        assert_eq!(ids.id_for(&[0, 0, 1]), Some(right_cell), "the cell it displaced moved back");
        apply(&mut doc, &mut ids, &removal.inverse).expect("the column comes back with its ids");
        assert_eq!(ids.id_for(&[0, 0, 1]), Some(minted[0]));
        assert_eq!(ids.id_for(&[0, 0, 1, 0]), Some(minted[1]));
        assert_eq!(ids.path(right_cell), Some(&[0, 0, 2][..]), "the displaced cell moved right again");
        assert_eq!(doc.table(StoryRef::Body, &Path::top(0)).expect("the table").grid, vec![100.0, 100.0, 100.0]);
    }
}
