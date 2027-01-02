use super::{run, table_from, table_texts};
use serde_json::json;
use wordcraft_doc::{Block, StoryRef};

/// #5535: sorting individual rows must not detach vertical-merge continuations from their start.
#[test]
fn table_sort_refuses_vertical_merges_without_changing_history() {
    use wordcraft_doc::props::VMerge;
    for params in [
        json!({}),
        json!({"column": 0, "header": false}),
        json!({"column": 1, "header": false}),
        json!({"column": 1, "header": true}),
        json!({"column": 1, "header": false, "descending": true}),
    ] {
        let mut s = table_from("Anchor\tZulu\n\tAlpha\nSeparate\tMiddle");
        let t = s.doc.table_mut(StoryRef::Body, &wordcraft_doc::Path(vec![0])).unwrap();
        t.rows[0].cells[0].props.vmerge = VMerge::Restart;
        t.rows[1].cells[0].props.vmerge = VMerge::Continue;
        run(&mut s, "select.text", json!({"text": "Zulu"}));
        run(&mut s, "text.insert", json!({"text": "Edited"}));
        let edited = s.doc.clone();
        run(&mut s, "edit.undo", json!({}));
        let (doc, sel, dirty, depth) = (s.doc.clone(), s.sel.clone(), s.dirty, s.undo_depth());
        assert!(s.can_redo());
        let error = s.run("table.sort", &params).unwrap_err().to_string();
        assert!(error.contains("vertically merged"), "{error}");
        assert_eq!(s.doc, doc);
        assert_eq!(s.sel, sel);
        assert_eq!((s.dirty, s.undo_depth()), (dirty, depth));
        assert!(s.can_redo(), "a refused sort keeps the existing redo branch");
        run(&mut s, "edit.redo", json!({}));
        assert_eq!(s.doc, edited);
    }
}

#[test]
fn a_refused_sort_does_not_turn_on_tracking_in_a_protected_document() {
    use wordcraft_doc::props::VMerge;

    let mut s = table_from("Anchor\tZulu\n\tAlpha");
    let table = s.doc.table_mut(StoryRef::Body, &wordcraft_doc::Path(vec![0])).unwrap();
    table.rows[0].cells[0].props.vmerge = VMerge::Restart;
    table.rows[1].cells[0].props.vmerge = VMerge::Continue;
    run(&mut s, "select.text", json!({"text": "Zulu"}));
    s.doc.settings.protection = Some("trackedChanges".into());
    assert!(!s.doc.settings.track_changes);
    let original = s.doc.clone();
    let error = s.run("table.sort", &json!({"column": 1})).unwrap_err().to_string();
    assert!(error.contains("vertically merged"), "{error}");
    assert_eq!(s.doc, original);

    run(&mut s, "text.insert", json!({"text": "Edited"}));
    assert!(s.doc.settings.track_changes);
    assert!(s.doc.revisions.len() > original.revisions.len());
}

/// Only vertical merges in the target table are refused. Horizontal merges and a nested
/// table's own merges move safely with their containing row.
#[test]
fn table_sort_keeps_horizontal_and_nested_merges() {
    use wordcraft_doc::props::VMerge;
    for horizontal in [false, true] {
        let mut s = table_from("Charlie\nAlpha\nBravo");
        if horizontal {
            let t = s.doc.table_mut(StoryRef::Body, &wordcraft_doc::Path(vec![0])).unwrap();
            t.grid = vec![100.0, 100.0];
            for row in &mut t.rows {
                row.cells[0].props.span = 2;
                row.cells[0].props.width = Some(200.0);
            }
        }
        run(&mut s, "table.sort", json!({"header": false}));
        assert_eq!(table_texts(&s), [["Alpha"], ["Bravo"], ["Charlie"]]);
        if horizontal {
            let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
            assert!(t.rows.iter().all(|row| row.cells[0].span() == 2));
        }
    }
    let mut inner = table_from("Inner\nTail");
    let t = inner.doc.table_mut(StoryRef::Body, &wordcraft_doc::Path(vec![0])).unwrap();
    t.rows[0].cells[0].props.vmerge = VMerge::Restart;
    t.rows[1].cells[0].props.vmerge = VMerge::Continue;
    t.rows[1].cells[0].blocks = vec![wordcraft_doc::para_block(wordcraft_doc::Paragraph::new())];
    let nested = inner.doc.body[0].clone();
    let mut s = table_from("Zulu\nAlpha");
    s.doc.table_mut(StoryRef::Body, &wordcraft_doc::Path(vec![0])).unwrap().rows[0].cells[0].blocks.push(nested.clone());
    run(&mut s, "table.sort", json!({"header": false}));
    assert_eq!(table_texts(&s), [["Alpha"], ["Zulu"]]);
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    let moved = t.rows[1].cells[0].blocks.iter().find(|b| matches!(b.as_ref(), Block::Table(_))).unwrap();
    assert_eq!(moved, &nested);
}

#[test]
fn table_sort_reads_cells_by_grid_column_across_horizontal_merges_and_grid_before() {
    // 1. Row 0 merges grid columns 0..=1 (span 2) and holds "1" in grid column 2.
    for (descending, expected_last) in [(false, vec!["1", "5", "9"]), (true, vec!["9", "5", "1"])] {
        let mut s = table_from("A\tB\t1\nC\t2\t9\nD\t3\t5");
        let t = s.doc.table_mut(StoryRef::Body, &wordcraft_doc::Path(vec![0])).unwrap();
        t.merge(0, 0, 0, 1);
        let original = s.doc.clone();
        let depth = s.undo_depth();

        run(&mut s, "table.sort", json!({"column": 2, "header": false, "descending": descending}));
        let last_col: Vec<String> = table_texts(&s).into_iter().map(|r| r.into_iter().last().unwrap()).collect();
        assert_eq!(last_col, expected_last, "column 2 descending={descending}");
        assert_eq!(s.undo_depth(), depth + 1, "one Undo step");
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.doc, original);
    }

    // Sorting by grid column 1 reads row 0's merged cell ("AB", text) rather than cell[1] ("1").
    let mut s = table_from("A\tB\t1\nC\t2\t9\nD\t3\t5");
    let t = s.doc.table_mut(StoryRef::Body, &wordcraft_doc::Path(vec![0])).unwrap();
    t.merge(0, 0, 0, 1);
    run(&mut s, "table.sort", json!({"column": 1, "header": false}));
    let first_col: Vec<String> = table_texts(&s).into_iter().map(|r| r.into_iter().next().unwrap()).collect();
    assert_eq!(first_col, vec!["C", "D", "AB"], "numeric 2 and 3 sort before merged text AB");

    // 2. Row 0 shifted right via grid_before = 1 places its first cell in grid column 1.
    let mut s = table_from("X\t1\nY\t9\nZ\t5");
    let t = s.doc.table_mut(StoryRef::Body, &wordcraft_doc::Path(vec![0])).unwrap();
    t.rows[0].cells.remove(0);
    t.rows[0].props.grid_before = 1;
    s.sel = crate::Selection::caret(wordcraft_doc::Pos::new(StoryRef::Body, wordcraft_doc::Path(vec![0, 0, 0, 0]), 0));
    run(&mut s, "table.sort", json!({"column": 1, "header": false}));
    let last_col: Vec<String> = table_texts(&s).into_iter().map(|r| r.into_iter().last().unwrap()).collect();
    assert_eq!(last_col, vec!["1", "5", "9"], "grid_before row sorts by grid column 1");
}

#[test]
fn table_sort_refuses_multi_row_controls_and_keeps_local_and_table_controls() {
    use wordcraft_doc::control::{ContentControl, ControlWrap};

    // 1. Multi-row controls (spanning body rows or crossing the header boundary) must be refused
    // without modifying the document, selection, dirty state, undo depth, or redo branch.
    for (open_row, close_row, header) in [(0, 1, false), (1, 2, true), (0, 2, true)] {
        let mut s = table_from("Header\nZulu\nAlpha");
        if !header {
            s = table_from("Zulu\nAlpha\nMike");
        }
        let ctl = ContentControl { tag: "multi-row".into(), ..Default::default() };
        let t = s.doc.table_mut(StoryRef::Body, &wordcraft_doc::Path(vec![0])).unwrap();
        t.rows[open_row].controls.open.push(ctl);
        t.rows[close_row].controls.close = 1;

        run(&mut s, "select.text", json!({"text": "Zulu"}));
        run(&mut s, "text.insert", json!({"text": "Zebra"}));
        let edited = s.doc.clone();
        run(&mut s, "edit.undo", json!({}));
        let (doc, sel, dirty, depth) = (s.doc.clone(), s.sel.clone(), s.dirty, s.undo_depth());
        assert!(s.can_redo());

        let error = s.run("table.sort", &json!({"column": 0, "header": header})).unwrap_err().to_string();
        assert!(error.contains("content control"), "({open_row}..={close_row}, header={header}): {error}");
        assert_eq!(s.doc, doc);
        assert_eq!(s.sel, sel);
        assert_eq!((s.dirty, s.undo_depth()), (dirty, depth));
        assert!(s.can_redo(), "refusal keeps the redo branch");
        run(&mut s, "edit.redo", json!({}));
        assert_eq!(s.doc, edited);
    }

    // 2. Single-row controls move with their row and table-level controls stay around the table.
    let mut s = table_from("Zulu\nAlpha\nBravo");
    let table_ctl = ContentControl { tag: "table-ctl".into(), ..Default::default() };
    let row_ctl = ContentControl { tag: "row-ctl".into(), ..Default::default() };
    let t = s.doc.table_mut(StoryRef::Body, &wordcraft_doc::Path(vec![0])).unwrap();
    t.controls = ControlWrap { open: vec![table_ctl], close: 1 };
    t.rows[0].controls = ControlWrap { open: vec![row_ctl], close: 1 };
    let original = s.doc.clone();

    run(&mut s, "table.sort", json!({"column": 0, "header": false}));
    assert_eq!(table_texts(&s), [["Alpha"], ["Bravo"], ["Zulu"]]);
    let t = s.doc.body[0].as_table().unwrap();
    assert_eq!(t.controls.open.len(), 1);
    assert_eq!(t.controls.close, 1);
    assert_eq!(t.controls.open[0].tag, "table-ctl");
    assert!(t.rows[0].controls.is_empty() && t.rows[1].controls.is_empty());
    assert_eq!(t.rows[2].controls.open.len(), 1);
    assert_eq!(t.rows[2].controls.close, 1);
    assert_eq!(t.rows[2].controls.open[0].tag, "row-ctl");

    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc, original);
}
