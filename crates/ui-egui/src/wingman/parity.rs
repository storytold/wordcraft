use super::*;
use std::collections::BTreeSet;

#[test]
fn ribbon_opens_a_writable_composer_and_sends_without_editing_the_document() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    app.ui.language = "en".into();
    app.ui.show_wingman = true;
    let before = app.target();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1024.0, 768.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            app.logic(ui.ctx());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    h.get_by_label("Wingman").click();
    h.run_steps(3);
    let canvas = h.state().canvas.canvas_rect().expect("the editor canvas stays visible");
    assert!(canvas.right() <= h.get_by_label("Wingman message").rect().left(), "the canvas cannot cover the dock");
    h.get_by_label("Wingman message").click();
    h.run_steps(2);
    h.get_by_label("Wingman message").type_text("/help");
    h.run_steps(2);
    assert_eq!(h.get_by_label("Wingman message").value().as_deref(), Some("/help"));
    h.get_by_label("Send").click();
    h.run_steps(3);
    assert_eq!(h.get_by_label("Wingman message").value().unwrap_or_default(), "");
    assert!(
        h.root()
            .children_recursive()
            .any(|node| { [node.accesskit_node().label(), node.value()].into_iter().flatten().any(|text| text.starts_with("References:")) }),
        "the transcript contains the local command's reply"
    );
    assert_eq!(h.state().target(), before, "typing into the dock never edits the document");
    h.get_by_label("Close Wingman").click();
    h.run_steps(2);
    assert!(h.query_by_label("Wingman message").is_none());
}

#[test]
fn word_occurrences_bound_the_literal_phrase_not_just_its_letters() {
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    let text = "C++Builder a#tag other THE then C++ #tag c++";
    app.execute("text.insert", json!({"text":text,"raw":true})).unwrap();
    for (pointer, expected) in [("C++:1", "C++ #tag"), ("c++:2", "c++"), ("#tag:1", "#tag c++"), ("the:1", "THE")] {
        let (start, end) = app.occurrence(&json!({"pointer":pointer})).unwrap();
        assert_eq!(start.off, text.find(expected).unwrap(), "{pointer}");
        assert_eq!(end.off - start.off, pointer.split(':').next().unwrap().len());
    }
    assert!(app.occurrence(&json!({"pointer":"C++:2","matchCase":true})).is_err());
}

#[test]
fn inspecting_styles_preserves_the_typing_group_and_applying_a_style_is_undoable() {
    let mut host = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    let blank = host.session.doc.plain_text(wordcraft_doc::StoryRef::Body);
    host.execute("text.insert", json!({"text":"A"})).unwrap();
    let before = host.call("format_state", &json!({})).unwrap();
    assert_eq!(host.call("review_wordCount", &json!({})).unwrap()["words"], 1);
    assert!(host.call("styles_list", &json!({})).unwrap().as_array().unwrap().iter().any(|s| s["name"] == "Heading 1"));
    host.execute("text.insert", json!({"text":"B"})).unwrap();
    host.call("styles_apply", &json!({"style":"Heading 1"})).unwrap();
    assert_eq!(host.call("format_state", &json!({})).unwrap()["styleName"], "Heading 1");
    host.execute("edit.undo", json!({})).unwrap();
    assert_eq!(host.call("format_state", &json!({})).unwrap()["style"], before["style"]);
    assert!(host.session.doc.plain_text(wordcraft_doc::StoryRef::Body).contains("AB"));
    host.execute("edit.undo", json!({})).unwrap();
    assert_eq!(host.session.doc.plain_text(wordcraft_doc::StoryRef::Body), blank);
}

#[test]
fn table_preview_separators_fit_the_same_byte_budget_as_cell_text() {
    let block = Block::Table(wordcraft_doc::table::Table::new(3, 3, 120.));
    let mut full = String::new();
    block_text(&block, &mut full, usize::MAX);
    assert!(full.contains(" \t") && full.contains('\n'));
    for limit in 0..=full.len() {
        let mut preview = String::new();
        block_text(&block, &mut preview, limit);
        assert_eq!(preview, full[..limit]);
    }
}

#[test]
fn deleting_resolved_comments_requires_an_explicit_scope_and_is_undoable() {
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    let resolved = app.call("review_newComment", &json!({"text":"closed"})).unwrap()["id"].clone();
    let open = app.call("review_newComment", &json!({"text":"pending"})).unwrap()["id"].clone();
    app.call("review_resolveComment", &json!({"id":resolved, "value":true})).unwrap();
    for ambiguous in [json!({}), json!({"id":open, "all":true})] {
        assert!(app.call("review_deleteComment", &ambiguous).is_err());
    }
    let deleted = app.call("review_deleteComment", &json!({"resolved":true})).unwrap();
    assert_eq!(deleted["deleted"], json!([resolved]));
    assert_eq!(app.call("document_comments", &json!({})).unwrap()["comments"][0]["id"], open);
    app.execute("edit.undo", json!({})).unwrap();
    assert_eq!(app.call("document_comments", &json!({})).unwrap()["total"], 2);
}

#[test]
fn command_index_matches_the_advertised_host_contract() {
    let host = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    let tools = host.tools();
    let names: BTreeSet<_> = tools.iter().map(Tool::name).collect();
    assert_eq!(tools.len(), names.len(), "duplicate Wingman tool");
    let index = include_str!("../../../../docs/wingman-commands.md");
    let documented: BTreeSet<_> = index.lines().filter_map(|line| line.strip_prefix("| `")?.split_once("` |").map(|(name, _)| name)).collect();
    assert_eq!(names, documented, "update the command index with the editor contract");
    for tool in &tools {
        let access = if tool.writes() { "Edit" } else { "Read" };
        let entry = format!("| `{}` | {access}", tool.name());
        assert!(
            index.lines().any(|line| line.strip_prefix(&entry).is_some_and(|tail| tail.starts_with(" |") || tail.starts_with(" · "))),
            "wrong access for {}",
            tool.name()
        );
    }
    for (name, writes) in [("document_wordOccurrence", false), ("text_insertAtWord", true)] {
        assert_eq!(tools.iter().find(|tool| tool.name() == name).map(Tool::writes), Some(writes), "{name} access");
    }
}
