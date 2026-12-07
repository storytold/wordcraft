//! Dragging selected table cells onto another cell (#6397): their contents go into the cells from
//! the one dropped on, down and right, and the cells they came from are emptied; with Ctrl (⌘ on
//! the Mac) they are copied instead. The front end's drag gesture runs `table.moveCells`.

use serde_json::Value;

use super::sel_result;
use crate::{CmdError, CmdResult, CommandSpec, Selection, Session, p};

/// `table.moveCells`: move (or with `copy`, copy) the selected cells' contents to the cells from
/// the one at `to`. A drop on the selection's own top-left cell changes nothing. A failure
/// changes nothing either: the command is rolled back.
fn move_cells(s: &mut Session, v: &Value) -> CmdResult {
    let to = v.get("to").and_then(super::parse_pos).ok_or_else(|| CmdError::Params("`to` is required".into()))?;
    let copy = p::bool(v, "copy").unwrap_or(false);
    let r = s.cell_range().cloned().ok_or_else(|| CmdError::Disabled("no table cells are selected".into()))?;
    let to = s.doc.clamp(&to);
    let Some((tp, row, cell)) = to.path.cell().filter(|_| to.story == r.story) else {
        return Err(CmdError::Params("cells can only be dropped on a table cell".into()));
    };
    if s.doc.settings.track_changes {
        return Err(CmdError::Disabled("cells can't be dragged while Track Changes is on".into()));
    }
    if tp == r.table && (row, cell) == (r.rows.0, r.cols.0) {
        return sel_result(s);
    }
    // A drop in a table nested inside a selected cell: moving would empty the cell holding the
    // drop target, so the cells could land somewhere the user did not choose.
    let n = r.table.0.len();
    if tp != r.table
        && to.path.0.starts_with(&r.table.0)
        && let Some(inner) = to.path.0.get(n..n + 2)
        && s.doc.table(r.story, &r.table).is_some_and(|t| r.cells(t).contains(&(inner[0] as usize, inner[1] as usize)))
    {
        return Err(CmdError::Disabled("cells can't be dropped into a table inside themselves".into()));
    }
    let frag = s.doc.copy_table_cells(r.story, &r.table, r.rows, r.cols).ok_or_else(|| CmdError::Disabled("these cells can't be moved".into()))?;
    s.forget_carried();
    s.pending_move = None;
    if !copy {
        super::table::clear_range_cells(s, &r)?;
    }
    s.column = None;
    s.sel = Selection::caret(s.doc.clamp(&to));
    if !super::paste_cells::overwrite_from_caret(s, &frag)? {
        return Err(CmdError::Disabled("these cells can't be dropped here".into()));
    }
    sel_result(s)
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("table.moveCells", "Move Cells", "Editing", move_cells)
            .params(r#"{"to": pos, "copy"?: bool} — move the selected cells' contents to the cells from the one at `to` (copy: Ctrl+drag)"#),
    ]
}
