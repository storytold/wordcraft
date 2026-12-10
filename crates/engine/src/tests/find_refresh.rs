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
        s.find.results.clear();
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
