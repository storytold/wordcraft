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
fn table_sort_breaks_ties_by_type_and_direction_and_undo_restores_all_rows() {
    let mut s = table_from("Group\tScore\tName\tID\n2\t2\tA\ta\n10\t2\tC\tb\n10\t10\tZ\tc\n10\t2\tB\td\n10\t2\tB\te");
    let before = s.doc.clone();
    run(
        &mut s,
        "table.sort",
        json!({
            "header":true, "type":"text",
            "thenBy":[{"column":1, "type":"number", "descending":true}, {"column":2, "type":"text"}]
        }),
    );
    let rows = table_texts(&s);
    assert_eq!(rows.iter().map(|r| r[3].as_str()).collect::<Vec<_>>(), ["ID", "c", "d", "e", "b", "a"]);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc, before);
}

#[test]
fn table_sort_rejects_bad_secondary_keys_before_moving_any_row() {
    let mut s = table_from("Zulu\t2\tA\nAlpha\t1\tB");
    let before = (s.doc.clone(), s.undo_depth());
    for keys in [
        json!({"column":1}),
        json!([{}]),
        json!([{"column":3}]),
        json!([{"column":0}]),
        json!([{"column":1,"type":"other"}]),
        json!([{"column":1,"descending":"false"}]),
        json!([{"column":1},{"column":2},{"column":1}]),
    ] {
        assert!(s.run("table.sort", &json!({"thenBy":keys})).is_err(), "{keys}");
        assert_eq!((&s.doc, s.undo_depth()), (&before.0, before.1));
    }
}

#[test]
fn explicit_table_sort_types_keep_unrecognized_cells_last_in_both_directions() {
    for (kind, earlier, later, invalid) in [("number", "2", "10", "unknown"), ("date", "2024-02-29", "2025-03-01", "2025-02-29")] {
        let mut s = table_from(&format!("{invalid}\n{later}\n{earlier}"));
        for descending in [false, true] {
            run(&mut s, "table.sort", json!({"header":false,"type":kind,"descending":descending}));
            let (a, b) = if descending { (later, earlier) } else { (earlier, later) };
            assert_eq!(table_texts(&s), [[a], [b], [invalid]]);
        }
    }
}
