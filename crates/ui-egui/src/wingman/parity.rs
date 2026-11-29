use super::*;
use std::collections::BTreeSet;

#[test]
fn ribbon_opens_a_writable_composer_and_sends_without_editing_the_document() {
    use egui_kittest::kittest::Queryable;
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
    h.get_by_label("Wingman message").click();
    h.run_steps(2);
    h.get_by_label("Wingman message").type_text("/help");
    h.run_steps(2);
    assert_eq!(h.get_by_label("Wingman message").value().as_deref(), Some("/help"));
    h.get_by_label("Send").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("References:").is_some(), "local command reached Wingman");
    assert_eq!(h.state().target(), before, "typing into the dock never edits the document");
    h.get_by_label("Close Wingman").click();
    h.run_steps(2);
    assert!(h.query_by_label("Wingman message").is_none());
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
