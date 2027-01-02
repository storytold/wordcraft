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
fn table_sort_ignores_tracked_deleted_text_and_keeps_revisions() {
    use wordcraft_doc::{InlineObject, Path, Pos};

    let live_rows = |s: &crate::Session| -> Vec<String> {
        let t = s.doc.body[0].as_table().unwrap();
        t.rows
            .iter()
            .map(|r| {
                r.cells[0]
                    .blocks
                    .iter()
                    .filter_map(|b| b.as_para())
                    .map(|p| {
                        let mut out = String::new();
                        let mut k = 0;
                        let mut runs = p.run_ranges().peekable();
                        for (i, c) in p.text.char_indices() {
                            while runs.peek().is_some_and(|(range, _)| range.end <= i) {
                                runs.next();
                            }
                            let keep = runs.peek().filter(|(range, _)| range.contains(&i)).is_none_or(|(_, props)| props.del.is_none());
                            if c == wordcraft_doc::para::OBJ {
                                if keep && let Some(o) = p.objects.get(k) {
                                    out.push_str(o.plain_text());
                                }
                                k += 1;
                            } else if keep {
                                out.push(c);
                            }
                        }
                        out
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .collect()
    };

    // 1. Numeric tracked edit: 900 -> 100 sorts before 200 (ascending) and after 200 (descending).
    for (initial, row_to_edit, descending, expected, rejected_expected) in [
        ("200\n900", 1, false, vec!["100", "200"], vec![vec!["900"], vec!["200"]]),
        ("900\n200", 0, true, vec!["200", "100"], vec![vec!["200"], vec!["900"]]),
    ] {
        let mut s = table_from(initial);
        run(&mut s, "review.trackChanges", json!({"value": true}));
        s.sel = crate::Selection {
            anchor: Pos::new(StoryRef::Body, Path(vec![0, row_to_edit, 0, 0]), 0),
            focus: Pos::new(StoryRef::Body, Path(vec![0, row_to_edit, 0, 0]), 3),
        };
        run(&mut s, "text.insert", json!({"text": "100"}));
        let before = s.doc.clone();
        let depth = s.undo_depth();

        run(&mut s, "table.sort", json!({"column": 0, "header": false, "descending": descending}));
        assert_eq!(live_rows(&s), expected, "descending={descending}");
        assert_eq!(s.undo_depth(), depth + 1, "one Undo step");

        // Accepting keeps sorted live values; undoing restores pre-sort state in one step.
        let mut accepted = crate::Session::new(s.doc.clone());
        run(&mut accepted, "review.acceptAll", json!({}));
        assert_eq!(table_texts(&accepted), expected.iter().map(|v| vec![v.to_string()]).collect::<Vec<_>>());

        let mut rejected = crate::Session::new(s.doc.clone());
        run(&mut rejected, "review.rejectAll", json!({}));
        assert_eq!(table_texts(&rejected), rejected_expected);

        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.doc, before);
    }

    // 2. Text-to-number tracked edit ("abc" -> "10" vs "20") and tracked-deleted field result.
    let mut s = table_from("abc\n20");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    s.sel =
        crate::Selection { anchor: Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0]), 0), focus: Pos::new(StoryRef::Body, Path(vec![0, 0, 0, 0]), 3) };
    run(&mut s, "text.insert", json!({"text": "10"}));
    run(&mut s, "table.sort", json!({"column": 0, "header": false}));
    assert_eq!(live_rows(&s), vec!["10", "20"]);

    // 3. Tracked-deleted inline field in cell (0,0) does not pollute sort key while live field stays.
    let mut s = table_from("\n20");
    let p0 = Path(vec![0, 0, 0, 0]);
    let field =
        |val: &str| InlineObject::Field { instr: "SEQ x".into(), result: val.into(), locked: false, dirty: false, code: false, form: String::new() };
    s.doc.para_mut(StoryRef::Body, &p0).unwrap().insert_object(0, field("900"), &Default::default()).unwrap();
    run(&mut s, "review.trackChanges", json!({"value": true}));
    s.sel = crate::Selection { anchor: Pos::new(StoryRef::Body, p0.clone(), 0), focus: Pos::new(StoryRef::Body, p0.clone(), 3) };
    run(&mut s, "text.delete", json!({}));
    s.doc.para_mut(StoryRef::Body, &p0).unwrap().insert_object(3, field("10"), &Default::default()).unwrap();
    run(&mut s, "table.sort", json!({"column": 0, "header": false}));
    assert_eq!(live_rows(&s), vec!["10", "20"]);
}

#[test]
fn table_sort_reads_language_from_live_run_ignoring_tracked_deletion() {
    use wordcraft_doc::{Path, Pos};

    // Row 0 is "1" (pl-PL); row 1 has tracked-deleted "-1" (en-US) followed by live ",500" (pl-PL).
    // In Polish ",500" is 0.5 (< 1), whereas in English it is 500 (> 1).
    let mut s = table_from("1\n-1,500");
    let p0 = Path(vec![0, 0, 0, 0]);
    let p1 = Path(vec![0, 1, 0, 0]);
    s.doc.para_mut(StoryRef::Body, &p0).unwrap().format(0, 1, &|c| c.lang = Some("pl-PL".into())).unwrap();
    s.doc.para_mut(StoryRef::Body, &p1).unwrap().format(0, 2, &|c| c.lang = Some("en-US".into())).unwrap();
    s.doc.para_mut(StoryRef::Body, &p1).unwrap().format(2, 6, &|c| c.lang = Some("pl-PL".into())).unwrap();

    run(&mut s, "review.trackChanges", json!({"value": true}));
    s.sel = crate::Selection { anchor: Pos::new(StoryRef::Body, p1.clone(), 0), focus: Pos::new(StoryRef::Body, p1, 2) };
    run(&mut s, "text.delete", json!({}));

    run(&mut s, "table.sort", json!({"column": 0, "header": false}));
    let live: Vec<String> = s.doc.body[0]
        .as_table()
        .unwrap()
        .rows
        .iter()
        .map(|r| r.cells[0].blocks.iter().filter_map(|b| b.as_para().map(crate::cmd::live_text)).collect::<Vec<_>>().join("\n"))
        .collect();
    assert_eq!(live, vec![",500", "1"], "Polish decimal ,500 (0.5) must sort before 1 despite deleted en-US prefix");
}
