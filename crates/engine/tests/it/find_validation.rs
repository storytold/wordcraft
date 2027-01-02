//! Invalid Find and Replace options must not change the retained search (#3271).

use serde_json::{Value, json};
use wordcraft_doc::Document;
use wordcraft_engine::{CmdError, Session};

#[test]
fn find_validation_rejects_bad_options_before_opening_navigation() {
    let mut s = Session::new(Document::from_text("cedar Cedar maple"));
    let selection = s.sel.clone();
    for (params, expected) in [
        (json!({"find": "cedar"}), "unknown parameter `find`"),
        (json!({"text": "cedar", "matchcase": true}), "unknown parameter `matchcase`"),
        (json!({"text": "cedar", "bogus": null}), "unknown parameter `bogus`"),
        (json!({"text": 42}), "`text` must be a string"),
        (json!({"text": "cedar", "wholeWord": "true"}), "`wholeWord` must be a boolean"),
        (json!(["cedar"]), "parameters must be an object"),
    ] {
        let err = s.run("edit.find", &params).unwrap_err();
        assert!(matches!(err, CmdError::Params(ref msg) if msg == expected), "{params}: {err}");
        assert!(s.find.query.is_empty() && s.find.results.is_empty());
        assert!(!s.view.nav_pane && s.ui_requests.is_empty());
        assert_eq!(s.sel, selection);
    }
    for params in [Value::Null, json!({}), json!({"text": null})] {
        s.run("edit.find", &params).unwrap();
        assert!(s.view.nav_pane);
        assert_eq!(s.ui_requests.last(), Some(&json!({"focus": "navSearch"})));
    }
}

#[test]
fn find_validation_preserves_the_retained_search_and_selected_match() {
    let mut s = Session::new(Document::from_text("cedar Cedar maple"));
    let original = s.doc.clone();
    let found = s.run("edit.find", &json!({"text": "cedar", "matchCase": true})).unwrap();
    assert_eq!(found["count"], 1);
    let selection = s.sel.clone();
    let retained = serde_json::to_value(&s.find).unwrap();
    let results = s.find_results().to_vec();
    let revision = s.rev();
    let mark = s.undo_mark();
    for (id, params, expected) in [
        ("edit.replace", json!({"with": "birch", "replace": "oak"}), "unknown parameter `replace`"),
        ("edit.find", json!({"text": "maple", "matchCase": false, "matchcase": true}), "unknown parameter `matchcase`"),
        ("edit.replace", json!({"with": "birch", "regex": 1}), "`regex` must be a boolean"),
        ("edit.replace", json!({"text": 3, "with": "birch"}), "`text` must be a string"),
        ("edit.replace", json!({"with": false}), "`with` must be a string"),
        ("edit.replace", json!("birch"), "parameters must be an object"),
    ] {
        let err = s.run(id, &params).unwrap_err();
        assert!(matches!(err, CmdError::Params(ref msg) if msg == expected), "{id} {params}: {err}");
        assert_eq!(s.doc, original);
        assert_eq!(s.sel, selection);
        assert_eq!(s.undo_mark(), mark);
        assert!(!s.dirty);
        assert_eq!(serde_json::to_value(&s.find).unwrap(), retained);
        assert_eq!(s.rev(), revision);
        // The session deliberately invalidates its search cache on a rolled-back edit. The
        // navigation results themselves must still be identical when requested again.
        assert_eq!(s.find_results(), results.as_slice());
        assert_eq!(s.sel, selection);
    }
    // Replace with a retained search and optional null values still works.
    let replaced = s.run("edit.replace", &json!({"text": null, "with": "birch", "matchCase": null})).unwrap();
    assert_eq!(replaced["replaced"], 1);
    assert_eq!(s.doc.para_at(&wordcraft_doc::Pos::body(0, 0)).unwrap().text, "birch Cedar maple");
}
