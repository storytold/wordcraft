use super::{run, s};
use serde_json::json;
use wordcraft_doc::{Document, Pos, StoryRef};

fn offsets(s: &mut crate::Session) -> Vec<(usize, usize)> {
    s.find_results().iter().map(|(a, b)| (a.off, b.off)).collect()
}

#[test]
fn result_refresh_keeps_options_caret_and_history_through_undo_and_redo() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "Cat cat scatter cat"}));
    run(&mut s, "edit.find", json!({"text": "cat", "matchCase": true, "wholeWord": true}));
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "text.insert", json!({"text": "é "}));
    let before = (s.sel.clone(), s.doc.clone(), s.dirty, s.rev(), s.undo_depth(), s.pending.clone());
    assert_eq!(offsets(&mut s), [(7, 10), (19, 22)]);
    assert_eq!((s.sel.clone(), s.doc.clone(), s.dirty, s.rev(), s.undo_depth(), s.pending.clone()), before);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(offsets(&mut s), [(4, 7), (16, 19)]);
    run(&mut s, "edit.redo", json!({}));
    assert_eq!(offsets(&mut s), [(7, 10), (19, 22)]);
    run(&mut s, "document.setText", json!({"text": "No matches"}));
    assert!(s.find_results().is_empty());
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(offsets(&mut s), [(7, 10), (19, 22)]);
}

#[test]
fn result_refresh_uses_the_original_story_and_selection_bounds() {
    let mut s = crate::Session::new(Document::from_text("cat cat cat"));
    let part = s.doc.add_part(wordcraft_doc::PartKind::Header, Document::from_text("cat").body);
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 4), "focus": Pos::body(0, 7)}));
    run(&mut s, "edit.advancedFind", json!({"text": "cat", "in": "selection"}));
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "text.insert", json!({"text": " cat"}));
    run(&mut s, "caret.set", json!({"pos": {"story": {"part": part}, "path": [0], "off": 0}}));
    assert_eq!(offsets(&mut s), [(4, 7)]);
    assert_eq!(s.find_results()[0].0.story, StoryRef::Body);
    assert_eq!(s.sel.focus.story, StoryRef::Part(part));
    run(&mut s, "edit.find", json!({"text": "cat"}));
    run(&mut s, "text.insert", json!({"text": "dog"}));
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 0)}));
    assert!(s.find_results().is_empty(), "refresh does not switch from the searched header to the body");
}

#[test]
fn result_refresh_keeps_regex_wildcards_and_each_documents_search() {
    let mut s = crate::Session::new(Document::from_text("id1 ID2 id33"));
    let first = s.document_id();
    run(&mut s, "edit.find", json!({"text": "id[0-9]+", "regex": true, "matchCase": true}));
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "text.newParagraph", json!({}));
    let results = s.find_results();
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|(a, _)| a.path == wordcraft_doc::Path::top(1)));
    let second = s.add_document(Document::from_text("cat cot cut"));
    run(&mut s, "edit.find", json!({"text": "c?t", "wildcards": true}));
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "text.insert", json!({"text": " cat"}));
    assert_eq!(s.find_results().len(), 4);
    s.activate(first).unwrap();
    assert_eq!(s.find.query, "id[0-9]+");
    assert_eq!(s.find_results().len(), 2);
    s.activate(second).unwrap();
    assert_eq!(s.find_results().len(), 4);
    assert!(s.run("edit.find", &json!({"text": "(", "regex": true, "wildcards": false})).is_err());
    assert!(s.find_results().is_empty(), "an invalid changed query cannot leave stale results visible");
}

#[test]
fn rejected_replacement_refreshes_results_for_the_restored_document() {
    let mut s = crate::Session::new(Document::from_text("Locked cat.\nEditable cat."));
    run(&mut s, "select.text", json!({"text": "Editable cat."}));
    run(&mut s, "review.restrict", json!({"exception": "add"}));
    run(&mut s, "review.restrict", json!({"mode": "readOnly"}));
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "edit.find", json!({"text": "cat"}));
    let matches = s.find_results().to_vec();
    assert_eq!(matches.len(), 2);
    for (a, b) in &matches {
        assert_eq!(s.doc.para_at(a).unwrap().text.get(a.off..b.off), Some("cat"));
    }
    let before = (s.doc.clone(), s.sel.clone(), s.dirty, s.rev(), s.undo_depth());
    let error = s.run("edit.replace", &json!({"with": "dog"})).unwrap_err();
    assert!(error.to_string().contains("only the editable regions"), "{error}");
    assert_eq!((s.doc.clone(), s.sel.clone(), s.dirty, s.rev(), s.undo_depth()), before);
    assert_eq!(s.find_results(), matches.as_slice(), "rollback restores both matches at the unchanged revision");
    assert_eq!((s.doc.clone(), s.sel.clone(), s.dirty, s.rev(), s.undo_depth()), before);
}

#[test]
fn replacement_keeps_selection_limited_navigation_results() {
    for selected_match in [true, false] {
        let mut s = crate::Session::new(Document::from_text("cat cat cat"));
        run(&mut s, "select.range", json!({"anchor": Pos::body(0, 4), "focus": Pos::body(0, 7)}));
        run(&mut s, "edit.advancedFind", json!({"text": "cat", "in": "selection"}));
        if !selected_match {
            run(&mut s, "caret.docStart", json!({}));
        }
        let result = s.run("edit.replace", &json!({"with": "dog"})).unwrap();
        assert_eq!(result["remaining"], if selected_match { 2 } else { 3 });
        assert_eq!(s.sel.ordered(), if selected_match { (Pos::body(0, 8), Pos::body(0, 11)) } else { (Pos::body(0, 0), Pos::body(0, 3)) });
        assert_eq!(offsets(&mut s), if selected_match { vec![] } else { vec![(4, 7)] }, "replacement must retain the original Navigation bounds");
    }
}

#[test]
fn replacement_keeps_cleared_navigation_results_empty() {
    for selected_match in [true, false] {
        let mut s = crate::Session::new(Document::from_text("cat cat cat"));
        run(&mut s, "edit.find", json!({"text": "cat"}));
        s.find.results = Default::default();
        s.find.results_revision = None;
        if !selected_match {
            run(&mut s, "caret.docStart", json!({}));
        }
        let result = s.run("edit.replace", &json!({"with": "dog"})).unwrap();
        assert_eq!(result["remaining"], if selected_match { 2 } else { 3 });
        assert_eq!(s.sel.ordered(), if selected_match { (Pos::body(0, 4), Pos::body(0, 7)) } else { (Pos::body(0, 0), Pos::body(0, 3)) });
        assert!(s.find_results().is_empty(), "replacement must not repopulate cleared Navigation results");
    }
}

#[test]
fn selection_limited_results_follow_edits_before_and_across_paragraphs() {
    let mut s = crate::Session::new(Document::from_text("cat cat cat"));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 4), "focus": Pos::body(0, 7)}));
    run(&mut s, "edit.advancedFind", json!({"text": "cat", "in": "selection"}));
    assert_eq!(offsets(&mut s), [(4, 7)]);

    // Typing before the selection shifts the bounds forward so the searched match stays in scope.
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "text.insert", json!({"text": "x "}));
    assert_eq!(offsets(&mut s), [(6, 9)]);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(offsets(&mut s), [(4, 7)]);

    // Deleting the leading "cat " shifts the bounds to 0..3; the third "cat" (now at 4..7) stays out of scope.
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 4)}));
    run(&mut s, "text.delete", json!({}));
    assert_eq!(offsets(&mut s), [(0, 3)]);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(offsets(&mut s), [(4, 7)]);

    // Splitting a paragraph before the selection moves its path to paragraph 1, and undo moves it back.
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "text.newParagraph", json!({}));
    assert_eq!(s.find_results(), &[(Pos::body(1, 4), Pos::body(1, 7))]);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.find_results(), &[(Pos::body(0, 4), Pos::body(0, 7))]);
}

#[test]
fn selection_limited_results_track_length_changing_edits_and_clear_when_deleted() {
    let mut s = crate::Session::new(Document::from_text("cat cat cat"));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 7)}));
    run(&mut s, "edit.advancedFind", json!({"text": "cat", "in": "selection"}));
    assert_eq!(offsets(&mut s), [(0, 3), (4, 7)]);

    // Replacing the first match with a longer word expands the selection end; the third "cat" stays excluded.
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 3)}));
    run(&mut s, "edit.replace", json!({"with": "tiger"}));
    assert_eq!(offsets(&mut s), [(6, 9)]);

    // Deleting the remaining selected range clears scoped results instead of falling back to an unscoped search.
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 10)}));
    run(&mut s, "text.delete", json!({}));
    assert!(s.find_results().is_empty());
    assert!(s.find.results_selection.is_none());
}

#[test]
fn undo_and_redo_use_recorded_edit_location_not_live_caret() {
    let mut s = crate::Session::new(Document::from_text("cat cat"));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 4), "focus": Pos::body(0, 7)}));
    run(&mut s, "edit.advancedFind", json!({"text": "cat", "in": "selection"}));
    assert_eq!(offsets(&mut s), [(4, 7)]);

    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 4)}));
    run(&mut s, "text.delete", json!({}));
    assert_eq!(offsets(&mut s), [(0, 3)]);

    // Move the caret away before undoing; Undo must still use the recorded edit location.
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(offsets(&mut s), [(4, 7)]);

    // Move the caret away before redoing; Redo must also use the recorded edit location.
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "edit.redo", json!({}));
    assert_eq!(offsets(&mut s), [(0, 3)]);
}

#[test]
fn ambiguous_mapping_without_edit_hint_clears_results() {
    let mut s = crate::Session::new(Document::from_text("cat cat"));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 4), "focus": Pos::body(0, 7)}));
    run(&mut s, "edit.advancedFind", json!({"text": "cat", "in": "selection"}));
    let before = s.doc.clone();
    s.doc = Document::from_text("cat");
    s.touch();
    let bounds = s.find.results_selection.clone();
    s.adjust_results_selection(&before, None, None, bounds);
    assert!(s.find.results_selection.is_none());
    assert!(s.find_results().is_empty());
}

#[test]
fn set_text_and_history_across_set_text_clear_body_scoped_results_only() {
    // Successful document.setText with unchanged text clears body-scoped results.
    let mut s = crate::Session::new(Document::from_text("cat cat"));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 3)}));
    run(&mut s, "edit.advancedFind", json!({"text": "cat", "in": "selection"}));
    run(&mut s, "caret.docStart", json!({}));
    let depth_before = s.undo_depth();
    run(&mut s, "document.setText", json!({"text": "cat cat"}));
    assert!(s.find.results_selection.is_none());
    assert!(s.find_results().is_empty());
    assert_eq!(s.undo_depth(), depth_before);

    // Rejected document.setText preserves body-scoped results.
    let mut s = crate::Session::new(Document::from_text("cat cat"));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 3)}));
    run(&mut s, "edit.advancedFind", json!({"text": "cat", "in": "selection"}));
    run(&mut s, "review.restrict", json!({"mode": "readOnly"}));
    assert!(s.run("document.setText", &json!({"text": "dog"})).is_err());
    assert_eq!(offsets(&mut s), [(0, 3)]);

    // Undo and Redo across document.setText clear body-scoped results, but preserve header-scoped results.
    let mut s = crate::Session::new(Document::from_text("cat"));
    let part = s.doc.add_part(wordcraft_doc::PartKind::Header, Document::from_text("cat").body);
    let depth_before = s.undo_depth();
    run(&mut s, "document.setText", json!({"text": "cat cat"}));
    assert_eq!(s.undo_depth(), depth_before + 1);
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 3)}));
    run(&mut s, "edit.advancedFind", json!({"text": "cat", "in": "selection"}));
    assert_eq!(offsets(&mut s), [(0, 3)]);
    run(&mut s, "edit.undo", json!({}));
    assert!(s.find.results_selection.is_none());
    assert!(s.find_results().is_empty());

    // Scoped search in old body is cleared on Redo across document.setText.
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 3)}));
    run(&mut s, "edit.advancedFind", json!({"text": "cat", "in": "selection"}));
    run(&mut s, "edit.redo", json!({}));
    assert!(s.find.results_selection.is_none());
    assert!(s.find_results().is_empty());

    // Header-scoped results survive Undo/Redo across document.setText.
    run(
        &mut s,
        "select.range",
        json!({"anchor": {"story": {"part": part}, "path": [0], "off": 0}, "focus": {"story": {"part": part}, "path": [0], "off": 3}}),
    );
    run(&mut s, "edit.advancedFind", json!({"text": "cat", "in": "selection"}));
    assert_eq!(s.find_results().len(), 1);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.find_results().len(), 1);
    run(&mut s, "edit.redo", json!({}));
    assert_eq!(s.find_results().len(), 1);
}

#[test]
fn replacement_wrapping_to_offset_zero_uses_replacement_range_for_scope() {
    let mut s = crate::Session::new(Document::from_text("aa aa"));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 2), "focus": Pos::body(0, 5)}));
    run(&mut s, "edit.advancedFind", json!({"text": "aa", "in": "selection"}));
    assert_eq!(offsets(&mut s), [(3, 5)]);

    // Replace the second "aa" (3..5) with "a"; edit.replace wraps selection to 0..2,
    // but the scope must map using the replacement at 3..5 -> 2..4 (keeping the leading space),
    // not the wrapped selection at 0..2.
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 3), "focus": Pos::body(0, 5)}));
    run(&mut s, "edit.replace", json!({"with": "a"}));
    assert_eq!(s.sel.ordered(), (Pos::body(0, 0), Pos::body(0, 2)));
    assert_eq!(s.find.results_selection, Some((Pos::body(0, 2), Pos::body(0, 4))));
    assert!(s.find_results().is_empty());
}

#[test]
fn deleting_equal_content_paragraph_maps_or_clears_correctly() {
    // Scoped on second identical paragraph: deleting the first shifts path [1] -> [0].
    let mut s = crate::Session::new(Document::from_text("cat\ncat"));
    run(&mut s, "select.range", json!({"anchor": Pos::body(1, 0), "focus": Pos::body(1, 3)}));
    run(&mut s, "edit.advancedFind", json!({"text": "cat", "in": "selection"}));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(1, 0)}));
    run(&mut s, "text.delete", json!({}));
    assert_eq!(s.find_results(), &[(Pos::body(0, 0), Pos::body(0, 3))]);

    // Scoped on first identical paragraph: deleting the first clears results instead of retaining [0].
    let mut s = crate::Session::new(Document::from_text("cat\ncat"));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 3)}));
    run(&mut s, "edit.advancedFind", json!({"text": "cat", "in": "selection"}));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(1, 0)}));
    run(&mut s, "text.delete", json!({}));
    assert!(s.find.results_selection.is_none());
    assert!(s.find_results().is_empty());
}

#[test]
fn table_cell_insertions_and_deletions_map_or_clear_scoped_results() {
    let mut s = s();
    run(&mut s, "insert.table", json!({"rows": 1, "cols": 2}));
    let cell0 = Pos { story: StoryRef::Body, path: wordcraft_doc::Path(vec![0, 0, 0, 0]), off: 0 };
    let cell1_start = Pos { story: StoryRef::Body, path: wordcraft_doc::Path(vec![0, 0, 1, 0]), off: 0 };
    run(&mut s, "caret.set", json!({"pos": cell0}));
    run(&mut s, "text.insert", json!({"text": "dog"}));
    run(&mut s, "caret.set", json!({"pos": cell1_start}));
    run(&mut s, "text.insert", json!({"text": "cat"}));
    let cell1_end = Pos { story: StoryRef::Body, path: wordcraft_doc::Path(vec![0, 0, 1, 0]), off: 3 };
    run(&mut s, "select.range", json!({"anchor": cell1_start, "focus": cell1_end}));
    run(&mut s, "edit.advancedFind", json!({"text": "cat", "in": "selection"}));
    assert_eq!(s.find_results().len(), 1);

    // Adding a column after the scoped cell preserves its index (1).
    run(&mut s, "caret.set", json!({"pos": cell1_start}));
    run(&mut s, "table.insertColumnRight", json!({}));
    assert_eq!(s.find_results(), &[(cell1_start.clone(), cell1_end.clone())]);

    // Adding a column before the scoped cell shifts its index from 1 to 2.
    run(&mut s, "caret.set", json!({"pos": cell0}));
    run(&mut s, "table.insertColumnRight", json!({}));
    let cell2_start = Pos { story: StoryRef::Body, path: wordcraft_doc::Path(vec![0, 0, 2, 0]), off: 0 };
    let cell2_end = Pos { story: StoryRef::Body, path: wordcraft_doc::Path(vec![0, 0, 2, 0]), off: 3 };
    assert_eq!(s.find_results(), &[(cell2_start.clone(), cell2_end)]);

    // Deleting the scoped cell clears results.
    run(&mut s, "caret.set", json!({"pos": cell2_start}));
    run(&mut s, "table.deleteColumn", json!({}));
    assert!(s.find.results_selection.is_none());
    assert!(s.find_results().is_empty());
}

#[test]
fn autocorrect_push_undo_preserves_typing_and_autoformat_metadata() {
    let mut s = crate::Session::new(Document::from_text("cat cat"));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 4), "focus": Pos::body(0, 7)}));
    run(&mut s, "edit.advancedFind", json!({"text": "cat", "in": "selection"}));
    assert_eq!(offsets(&mut s), [(4, 7)]);

    // Typing a space at offset 3 triggers AutoCorrect ("cat" -> "Cat") and pushes a separate AutoFormat step.
    let depth_before = s.undo_depth();
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 3)}));
    run(&mut s, "text.insert", json!({"text": " "}));
    assert_eq!(s.undo_depth(), depth_before + 2);
    assert_eq!(offsets(&mut s), [(5, 8)]);

    // First Undo reverts AutoFormat; second Undo reverts the typed space and restores bounds 4..7.
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(offsets(&mut s), [(5, 8)]);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.find.results_selection, Some((Pos::body(0, 4), Pos::body(0, 7))));
    assert_eq!(offsets(&mut s), [(4, 7)]);
}

#[test]
fn edit_snapshot_restore_preserves_scoped_find_state() {
    let mut s = crate::Session::new(Document::from_text("ab"));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 1)}));
    run(&mut s, "edit.advancedFind", json!({"text": "a", "in": "selection"}));
    assert_eq!(offsets(&mut s), [(0, 1)]);

    let snap = s.edit_snapshot();
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 1)}));
    run(&mut s, "text.delete", json!({}));
    assert!(s.find.results_selection.is_none());
    assert!(s.find.results_revision.is_none());
    assert!(s.find_results().is_empty());

    s.restore(snap);
    assert_eq!(s.find.results_selection, Some((Pos::body(0, 0), Pos::body(0, 1))));
    assert!(s.find.results_revision.is_some());
    assert_eq!(offsets(&mut s), [(0, 1)]);
}

#[test]
fn edit_snapshot_restore_preserves_retained_undo_metadata_after_joined_edit() {
    let mut s = crate::Session::new(Document::from_text("cat cat"));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 3)}));
    run(&mut s, "edit.advancedFind", json!({"text": "cat", "in": "selection"}));
    assert_eq!(offsets(&mut s), [(0, 3)]);

    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 4)}));
    run(&mut s, "text.insert", json!({"text": "cat "}));
    assert_eq!(offsets(&mut s), [(0, 3)]);

    let snap = s.edit_snapshot();
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 4)}));
    s.join_next_undo();
    run(&mut s, "text.delete", json!({}));
    assert!(s.find.results_selection.is_none());

    s.restore(snap);
    assert_eq!(s.find.results_selection, Some((Pos::body(0, 0), Pos::body(0, 3))));
    assert_eq!(offsets(&mut s), [(0, 3)]);

    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.find.results_selection, Some((Pos::body(0, 0), Pos::body(0, 3))));
    assert_eq!(offsets(&mut s), [(0, 3)]);
}

#[test]
fn find_and_select_map_phonetic_base_text_to_whole_guides() {
    let mut s = crate::Session::new(Document::from_text("前初出場後 初出場"));
    run(&mut s, "select.text", json!({"text": "初出場"}));
    run(&mut s, "format.phonetic", json!({"ruby": "はつしゅつじょう"}));
    let guide = s.sel.clone();
    run(&mut s, "caret.docStart", json!({}));
    assert_eq!(run(&mut s, "edit.find", json!({"text": "初出場"}))["count"], 2);
    assert_eq!(s.sel, guide);
    run(&mut s, "select.text", json!({"text": "出"}));
    assert_eq!(s.sel, guide, "a partial hit selects the whole guide");
    run(&mut s, "select.text", json!({"text": "初出場", "occurrence": 2}));
    assert_eq!(s.selected_text(), "初出場");
    assert!(s.sel.anchor > guide.focus);
    run(&mut s, "edit.find", json!({"text": "前初出場後"}));
    assert_eq!(s.selected_text(), "前初出場後");
    assert_eq!(run(&mut s, "edit.find", json!({"text": "はつしゅつじょう"}))["count"], 0);
    run(&mut s, "edit.find", json!({"text": "^g", "special": true}));
    assert_eq!(s.sel, guide, "an explicit object search still sees the marker");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "text.delete", json!({}));
    assert_eq!(run(&mut s, "edit.find", json!({"text": "初出場"}))["count"], 1, "a tracked deletion hides the guide");
}

#[test]
fn a_phonetic_guide_blocks_replacement_before_any_edit() {
    let mut s = crate::Session::new(Document::from_text("echo echoecho after"));
    run(&mut s, "select.text", json!({"text": "echoecho"}));
    run(&mut s, "format.phonetic", json!({"ruby": "reading"}));
    let before = (s.doc.clone(), s.undo_depth());
    for id in ["edit.replace", "edit.replaceAll"] {
        let err = s.run(id, &json!({"text": "echo", "with": "changed"})).unwrap_err();
        assert!(err.to_string().contains("phonetic guide"), "{err}");
        assert_eq!((s.doc.clone(), s.undo_depth()), before);
    }
    assert_eq!(run(&mut s, "edit.find", json!({"text": "echo"}))["count"], 2, "one hit per selectable range");
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "edit.find", json!({"text": "echo"}));
    assert_eq!(run(&mut s, "edit.replace", json!({"with": "first"}))["replaced"], 1);
    let r = run(&mut s, "edit.replaceAll", json!({"text": "a(ft)er", "with": "le$1", "regex": true}));
    assert_eq!(r["replaced"], 1);
    assert_eq!(s.doc.plain_text(StoryRef::Body), "first echoecho left");
}
