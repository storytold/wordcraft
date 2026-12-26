use super::{run, table_from, table_spans, table_texts, table_vmerge};
use crate::Session;
use serde_json::json;
use wordcraft_doc::props::VMerge;

/// Drag from cell `from` to cell `to`, each (row, cell).
fn drag(s: &mut Session, from: (u32, u32), to: (u32, u32)) {
    let pos = |(r, c): (u32, u32)| json!({"story": "body", "path": [0, r, c, 0], "off": 0});
    run(s, "caret.set", json!({"pos": pos(from)}));
    run(s, "caret.set", json!({"pos": pos(to), "extend": true}));
}

/// Merge Cells, and Split Cells merging first, leave the table and the undo history as they were.
fn refuses_to_merge(s: &mut Session) {
    let depth = s.undo_depth();
    let shape = |s: &Session| (table_texts(s), table_spans(s), table_vmerge(s));
    let before = shape(s);
    for command in ["table.merge", "table.split"] {
        let done = s.run(command, &json!({}));
        assert_eq!(shape(s), before, "{command}");
        assert!(done.is_err(), "{command}");
        assert_eq!(s.undo_depth(), depth, "{command}");
    }
}

/// "a" spans the columns of "d" and "e", so the cells from "e" up to "c" reach into "a" but not into
/// "d": one cell of them would run over "d", which isn't selected.
#[test]
fn cells_with_other_edges_in_another_row_do_not_merge() {
    let mut s = table_from("a\tb\tc\nd\te\tf");
    drag(&mut s, (0, 0), (0, 1));
    run(&mut s, "table.merge", json!({}));
    drag(&mut s, (1, 1), (0, 1));
    refuses_to_merge(&mut s);
    // Every column of both rows is a rectangle, however the rows are divided.
    drag(&mut s, (0, 0), (1, 2));
    run(&mut s, "table.merge", json!({}));
    assert_eq!(table_spans(&s), [[3], [3]]);
    assert_eq!(table_vmerge(&s), [[VMerge::Restart], [VMerge::Continue]]);
}

/// A cell merged down that reaches out of the selected rows, at its start or at its end, isn't cut:
/// what is left of it would continue a merge that no longer starts.
#[test]
fn a_merge_does_not_cut_a_cell_merged_down() {
    for (merged, rows) in [((0, 1), 0), ((1, 2), 2)] {
        let mut s = table_from("a\tb\nc\td\ne\tf");
        drag(&mut s, (merged.0, 0), (merged.1, 0));
        run(&mut s, "table.merge", json!({}));
        drag(&mut s, (rows, 0), (rows, 1));
        refuses_to_merge(&mut s);
    }
}
