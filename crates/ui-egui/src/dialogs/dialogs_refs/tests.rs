use egui::vec2;
use serde_json::json;
use wordcraft_doc::{InlineObject, StoryRef};
use wordcraft_engine::Session;

use super::*;
use crate::Services;
use crate::dialogs::host::{Filed, FormHost, WordForm, close_all, open_form};

fn app(text: &str) -> WordApp {
    WordApp::new(Session::new(wordcraft_doc::Document::from_text(text)), Services::default())
}

/// The form of the open dialog of type `F`.
fn form<F: WordForm>(a: &WordApp) -> F {
    a.dialog_host.get::<FormHost<F>>().map(|h| h.form().clone()).expect("the dialog is open")
}

fn is_open<F: WordForm>(a: &WordApp) -> bool {
    a.dialog_host.is_open::<FormHost<F>>()
}

fn close(a: &mut WordApp) {
    close_all(a, &egui::Context::default());
}

fn instrs(a: &WordApp) -> Vec<String> {
    let doc = &a.session.doc;
    doc.para_paths(StoryRef::Body)
        .iter()
        .filter_map(|p| doc.para(StoryRef::Body, p))
        .flat_map(|p| p.objects.iter())
        .filter_map(|o| match o {
            InlineObject::Field { instr, .. } => Some(instr.clone()),
            _ => None,
        })
        .collect()
}

/// #402: Insert Caption opens the dialog; a new label is kept with the interface settings,
/// and Numbering's chapter options become `STYLEREF` and `SEQ … \s` fields.
#[test]
fn caption_dialog_numbers_with_chapters() {
    let mut a = app("Results\nA chart");
    a.run("select.text", json!({"text": "Results"})).unwrap();
    a.run("styles.apply", json!({"style": "Heading 1"})).unwrap();
    a.run("select.text", json!({"text": "A chart"})).unwrap();
    assert_eq!(a.run("references.caption", json!({})).unwrap(), json!({"pending": "caption"}));
    let mut f = form::<CaptionForm>(&a);
    assert_eq!((f.label.as_str(), f.labels.len()), ("Figure", 3));
    // New Label…, then Numbering… with a chapter number.
    close(&mut a);
    a.ui.caption_labels.push("Plate".into());
    f.label = "Plate".into();
    f.format = "ALPHABETIC".into();
    f.chapter = true;
    f.separator = ".".into();
    f.text = "Growth".into();
    assert_eq!(f.preview(), "Plate 1.A");
    a.run("references.caption", f.params()).unwrap();
    assert!(instrs(&a).contains(&"SEQ Plate \\* ALPHABETIC \\s 1".to_string()), "{:?}", instrs(&a));
    assert!(a.session.doc.plain_text(StoryRef::Body).contains("Plate 1.A: Growth"));
    // The label is offered next time and saved with the preferences.
    assert!(CaptionForm::read(&a).labels.contains(&"Plate".to_string()));
    assert_eq!(a.prefs().caption_labels, vec!["Plate".to_string()]);
}

#[test]
fn caption_labels_stay_distinct_in_a_translated_interface() {
    let mut a = app("Chart");
    a.ui.caption_labels = vec!["Figură".into(), "Chart".into()];
    let f = CaptionForm::read(&a);
    let previous = crate::i18n::current();
    crate::i18n::apply_language(crate::i18n::fixture_lang("ro", "\tFigure\tFigură\n\tChart\tDiagramă\n\tTable\tTabel\n"));
    let shown = ["Figure", "Figură", "Chart", "Table"].map(|name| f.display_label(name).to_owned());
    crate::i18n::apply_language(previous);
    assert_eq!(shown, ["Figure", "Figură", "Chart", "Tabel"]);
}

#[test]
fn caption_dialog_can_continue_a_documents_labels_without_importing_them() {
    let mut a = app("Chart\nPhoto");
    a.run("select.text", json!({"text": "Chart"})).unwrap();
    a.run("references.caption", json!({"label": "Figură", "text": "First"})).unwrap();
    let bytes = wordcraft_engine::io::save_bytes("chart.docx", &a.session.doc).unwrap();
    let reopened = wordcraft_engine::io::open_bytes("chart.docx", &bytes).unwrap();
    let mut a = WordApp::new(Session::new(reopened), Services::default());
    a.run("select.text", json!({"text": "Photo"})).unwrap();
    a.run("references.caption", json!({})).unwrap();
    let mut f = form::<CaptionForm>(&a);
    assert!(f.labels.iter().any(|label| label == "Figură"));
    f.label = "Figură".into();
    f.prepare(&a);
    assert_eq!(f.preview(), "Figură 2");
    close(&mut a);
    a.run("references.caption", f.params()).unwrap();
    assert!(a.session.doc.plain_text(StoryRef::Body).contains("Figură 2"));
    assert!(a.prefs().caption_labels.is_empty());
    a.ui.caption_labels.push("Figură".into());
    assert_eq!(CaptionForm::read(&a).labels.iter().filter(|s| *s == "Figură").count(), 1);
}

/// Setting a field from outside, as an agent does, rebuilds the form from its JSON. A label that
/// only the document has still can't be deleted.
#[test]
fn a_documents_label_cannot_be_deleted_after_a_field_is_set_from_outside() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut a = app("Chart\nPhoto");
    a.ui.caption_labels.push("Plate".into());
    a.run("select.text", json!({"text": "Chart"})).unwrap();
    a.run("references.caption", json!({"label": "Map", "text": "First"})).unwrap();
    let id = crate::dialogs::open(&mut a, "caption", &json!({})).expect("Insert Caption opens");
    let mut h = crate::test_harness::builder().with_size(vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    h.run_steps(4);
    let ctx = h.ctx.clone();
    for (label, deletable) in [("Plate", true), ("Map", false)] {
        h.state_mut().dialog_host.set_json_field(&ctx, id, "label", json!(label)).expect("the label is a field");
        h.run_steps(3);
        let button = h.get_by_role_and_label(Role::Button, "Delete Label");
        assert_eq!(!button.accesskit_node().is_disabled(), deletable, "{label}");
    }
}

/// Two processes have the same profile open. The idle one has no local change to trigger
/// a settings merge before Insert Caption opens.
#[test]
fn caption_dialog_sees_labels_saved_by_another_process() {
    use craft::settings::{SettingsStore, SharedSettings};
    let dir = std::env::temp_dir().join(format!("wc-caption-labels-{}", std::process::id()));
    let window = || app("A chart").with_settings(SharedSettings::new(SettingsStore::open_at(&dir).0));
    let (mut first, mut second) = (window(), window());
    first.ui.caption_labels.push("Figură".into());
    assert!(matches!(first.flush_prefs(), Some(Ok(()))));
    second.run("references.caption", json!({})).unwrap();
    let mut f = form::<CaptionForm>(&second);
    assert_eq!(f.labels.iter().filter(|s| *s == "Figură").count(), 1);
    // The label we just discovered can be deleted here and stays deleted after a restart.
    f.deleted.push("Figură".into());
    f.applied(&mut second, Filed::Act(caption::DELETE_LABEL), Ok(&[]));
    assert!(matches!(second.flush_prefs(), Some(Ok(()))));
    assert!(window().ui.caption_labels.is_empty());
    first.run("references.caption", json!({})).unwrap();
    assert!(!form::<CaptionForm>(&first).labels.iter().any(|s| s == "Figură"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn new_caption_label_is_available_immediately_in_a_second_window() {
    use craft::settings::{SettingsStore, SharedSettings};
    let dir = std::env::temp_dir().join(format!("wc-caption-new-{}", std::process::id()));
    let window = || app("A chart").with_settings(SharedSettings::new(SettingsStore::open_at(&dir).0));
    let mut first = window();
    caption::NewLabelForm { name: "Tabel".into() }.applied(&mut first, Filed::Ok, Ok(&[]));
    assert_eq!(window().ui.caption_labels, ["Tabel"]);
    let _ = std::fs::remove_dir_all(dir);
}

/// Delete Label drops the label the form deleted, not a custom label that the app took in (from
/// another WordCraft process) after the form opened.
#[test]
fn delete_label_keeps_a_label_added_after_the_form_opened() {
    let mut a = app("A chart");
    a.ui.caption_labels = vec!["Plate".into(), "Chart".into()];
    let mut f = CaptionForm::read(&a);
    a.ui.caption_labels.push("Map".into());
    // Delete Label on "Plate", as the button does.
    f.labels.retain(|l| l != "Plate");
    f.deleted.push("Plate".into());
    f.applied(&mut a, Filed::Act(caption::DELETE_LABEL), Ok(&[]));
    assert_eq!(a.ui.caption_labels, vec!["Chart".to_string(), "Map".to_string()]);
    // A second Delete Label with nothing new to delete changes nothing.
    f.applied(&mut a, Filed::Act(caption::DELETE_LABEL), Ok(&[]));
    assert_eq!(a.ui.caption_labels, vec!["Chart".to_string(), "Map".to_string()]);
}

#[test]
fn caption_preview_matches_the_inserted_sequence_after_changing_label() {
    let mut a = app("Results\nA chart\nAnother chart");
    a.ui.caption_labels.push("Plate".into());
    a.run("select.text", json!({"text": "Results"})).unwrap();
    a.run("styles.apply", json!({"style": "Heading 1"})).unwrap();
    a.run("select.text", json!({"text": "A chart"})).unwrap();
    a.run("references.caption", json!({"label": "Plate", "text": "First chart", "chapter": 1, "separator": ".", "format": "ALPHABETIC"})).unwrap();
    a.run("select.text", json!({"text": "Another chart"})).unwrap();

    let mut f = CaptionForm::read(&a);
    f.label = "Figure".into();
    f.format = "ALPHABETIC".into();
    f.chapter = true;
    f.separator = ".".into();
    f.prepare(&a);
    assert_eq!(f.preview(), "Figure 1.A");

    f.label = "Plate".into();
    f.text = "Second chart".into();
    let before = a.session.doc.plain_text(StoryRef::Body);
    let selection = a.session.sel.clone();
    f.prepare(&a);
    let prefix = f.preview();
    assert_eq!(prefix, "Plate 1.B");
    assert_eq!(a.session.doc.plain_text(StoryRef::Body), before);
    assert_eq!(a.session.sel, selection);
    a.run("references.caption", f.params()).unwrap();
    assert!(a.session.doc.plain_text(StoryRef::Body).contains(&format!("{prefix}: Second chart")));
}

#[test]
fn numbering_form_prepare_computes_real_next_caption_example() {
    use super::caption::NumberingForm;

    let mut a = app("Results\nA chart\nAnother chart");
    a.ui.caption_labels.push("Plate".into());
    a.run("select.text", json!({"text": "Results"})).unwrap();
    a.run("styles.apply", json!({"style": "Heading 1"})).unwrap();
    a.run("select.text", json!({"text": "A chart"})).unwrap();
    a.run("references.caption", json!({"label": "Plate", "text": "First chart", "chapter": 1, "separator": ".", "format": "ALPHABETIC"})).unwrap();
    a.run("select.text", json!({"text": "Another chart"})).unwrap();

    let mut f = CaptionForm::read(&a);
    f.label = "Plate".into();
    f.format = "ALPHABETIC".into();
    f.chapter = true;
    f.separator = ".".into();
    f.prepare(&a);
    assert_eq!(f.preview(), "Plate 1.B");

    // Opening Numbering… round-trips CaptionForm through JSON, skipping `preview`.
    let mut numbering: NumberingForm = serde_json::from_value(json!(NumberingForm(f))).unwrap();
    numbering.prepare(&a);
    assert_eq!(numbering.0.preview(), "Plate 1.B");
}

/// #3120: Insert Caption picks the label used last, and saves it with the preferences.
#[test]
fn caption_dialog_remembers_the_last_label() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let mut a = app("A chart\nA photo");
    a.ui.caption_labels.push("Diagram".into());
    a.run("select.text", json!({"text": "A chart"})).unwrap();
    a.run("references.caption", json!({})).unwrap();
    let mut h = crate::test_harness::builder().with_size(vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    h.run_steps(4);
    h.get_by_value("Figure").click();
    h.run_steps(3);
    h.get_by_label("Diagram").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(3);
    assert!(!is_open::<CaptionForm>(h.state()), "OK closes the dialog");
    assert!(h.state().session.doc.plain_text(StoryRef::Body).contains("Diagram 1"));
    h.state_mut().run("select.text", json!({"text": "A photo"})).unwrap();
    h.state_mut().run("references.caption", json!({})).unwrap();
    h.run_steps(4);
    h.get_by_value("Diagram");
    assert_eq!(h.state().prefs().last_caption_label, "Diagram");
    // In a table it is still Table; a deleted label falls back to Figure.
    let a = h.state_mut();
    a.run("insert.table", json!({"rows": 1, "cols": 2})).unwrap();
    assert_eq!(CaptionForm::read(a).label, "Table");
    a.run("select.text", json!({"text": "A chart"})).unwrap();
    a.ui.caption_labels.clear();
    assert_eq!(CaptionForm::read(a).label, "Figure");
}

/// #8042: the caption's preview is a separate label, not a prefix inside the field; an empty
/// field shows only its placeholder.
#[test]
fn caption_preview_is_a_separate_label() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let mut a = app("A chart");
    a.run("select.text", json!({"text": "A chart"})).unwrap();
    a.run("references.caption", json!({})).unwrap();
    let mut h = crate::test_harness::builder().with_size(vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    h.run_steps(4);
    let field = h.get_by_role_and_label(Role::TextInput, "Caption:");
    assert_eq!(field.value().as_deref(), Some(""), "the caption field starts empty");
    assert!(h.query_by_role_and_label(Role::Label, "Figure 1").is_some(), "the preview is its own label");
}

/// #8043 review: a long custom label's preview must not squeeze the caption field. At a narrow
/// dialog width the field keeps the width it has with the default short preview.
#[test]
fn a_long_caption_preview_keeps_the_field_usable() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    // NewLabelForm's cap is 40 characters.
    const LONG_LABEL: &str = "A very long caption label 12345678901234";

    fn field_width(label: Option<&str>, width: f32) -> Option<f32> {
        let mut a = app("A chart");
        if let Some(label) = label {
            a.ui.caption_labels.push(label.to_string());
            a.ui.last_caption_label = label.to_string();
        }
        a.run("select.text", json!({"text": "A chart"})).unwrap();
        if let Some(label) = label {
            a.run("references.caption", json!({"label": label, "text": "one"})).unwrap();
        }
        a.run("references.caption", json!({})).unwrap();
        let mut h = crate::test_harness::builder().with_size(vec2(width, 480.0)).build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            a,
        );
        h.run_steps(4);
        h.query_by_role_and_label(Role::TextInput, "Caption:").map(|n| n.rect().width())
    }

    let short = field_width(None, 560.0).expect("the short-preview field is in the tree");
    let long = field_width(Some(LONG_LABEL), 560.0).expect("the long-preview field is in the tree");
    assert!(long >= short * 0.9, "a long preview keeps the caption field width: short {short}, long {long}");
}

/// #916: Cross-reference from the ribbon opens a dialog listing the targets of each type
/// (equation captions too) and inserts a `REF` field to the one picked.
#[test]
fn cross_reference_dialog_lists_targets_and_inserts_a_ref_field() {
    let mut a = app("Kilns\nE=mc2\nSee ");
    a.run("select.text", json!({"text": "Kilns"})).unwrap();
    a.run("styles.apply", json!({"style": "Heading 1"})).unwrap();
    a.run("select.text", json!({"text": "E=mc2"})).unwrap();
    a.run("references.caption", json!({"label": "Equation", "text": "energy"})).unwrap();
    a.run("caret.docEnd", json!({})).unwrap();
    assert_eq!(a.run("insert.crossReference", json!({})).unwrap(), json!({"pending": "crossReference"}));
    let f = form::<CrossRefForm>(&a);
    assert_eq!((f.targets.clone(), f.selected), (vec!["Kilns".to_string()], Some(0)));
    let mut f = CrossRefForm::read(&a, "equation");
    assert_eq!(f.targets, vec!["Equation 1: energy".to_string()]);
    f.show = "number".into();
    close(&mut a);
    a.run("insert.crossReference", f.params().unwrap()).unwrap();
    assert!(instrs(&a).iter().any(|i| i.starts_with("REF _Ref")), "{:?}", instrs(&a));
    assert!(a.session.doc.plain_text(StoryRef::Body).ends_with("See Equation 1"));
    // Nothing to pick: nothing to insert.
    assert_eq!(CrossRefForm::read(&a, "table").params(), None);
}

/// The dialog stays beside the document: editing the heading that is picked keeps that target
/// picked, and a target that is gone leaves the first one picked.
#[test]
fn cross_reference_dialog_keeps_the_picked_heading_when_its_text_is_edited() {
    let mut a = app("Alpha\nBeta\nGamma\nSee ");
    for word in ["Alpha", "Beta", "Gamma"] {
        a.run("select.text", json!({"text": word})).unwrap();
        a.run("styles.apply", json!({"style": "Heading 1"})).unwrap();
    }
    a.run("caret.docEnd", json!({})).unwrap();
    a.run("insert.crossReference", json!({})).unwrap();
    assert_eq!(form::<CrossRefForm>(&a).targets, ["Alpha", "Beta", "Gamma"]);
    a.dialog_host.get_mut::<FormHost<CrossRefForm>>().expect("the dialog is open").form_mut().selected = Some(1);
    let mut h = crate::test_harness::builder().with_size(vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    h.run_steps(4);
    // Typing in the picked heading changes its text, not which target is picked.
    h.state_mut().run("select.text", json!({"text": "Beta"})).unwrap();
    h.state_mut().run("text.insert", json!({"text": "Beta two"})).unwrap();
    h.run_steps(4);
    let f = form::<CrossRefForm>(h.state());
    assert_eq!(f.targets, ["Alpha", "Beta two", "Gamma"]);
    assert_eq!(f.selected, Some(1));
    assert_eq!(f.params().unwrap()["target"], "Beta two");
    // Another heading edited: the picked one stays.
    h.state_mut().run("select.text", json!({"text": "Gamma"})).unwrap();
    h.state_mut().run("text.insert", json!({"text": "Gamma two"})).unwrap();
    h.run_steps(4);
    assert_eq!(form::<CrossRefForm>(h.state()).selected, Some(1));
}

/// #2940: a label made with Insert Caption › New Label is a Reference type of the
/// Cross-reference dialog, whether the document has a caption with it yet or came with one.
#[test]
fn cross_reference_dialog_offers_custom_caption_labels() {
    let mut a = app("Rock\nSee ");
    let types = |a: &WordApp| ref_types(a).into_iter().map(|(v, _)| v).collect::<Vec<_>>();
    assert_eq!(types(&a), ["heading", "bookmark", "equation", "figure", "table"]);
    // Made in the Caption dialog but not used yet: listed, with nothing to pick.
    a.ui.caption_labels.push("Plate".into());
    assert!(types(&a).contains(&"label:Plate".to_string()));
    assert_eq!(CrossRefForm::read(&a, "label:Plate").params(), None);
    // A document's own captions bring theirs, once, and Figure stays the built-in one.
    a.ui.caption_labels.clear();
    a.run("select.text", json!({"text": "Rock"})).unwrap();
    a.run("references.caption", json!({"label": "Specimen", "text": "A rock"})).unwrap();
    a.run("caret.docEnd", json!({})).unwrap();
    a.run("references.caption", json!({"label": "Figure", "text": "Another"})).unwrap();
    let t = types(&a);
    assert_eq!(t.iter().filter(|v| v.as_str() == "label:Specimen").count(), 1, "{t:?}");
    assert!(!t.iter().any(|v| v == "label:Figure"), "{t:?}");
    let mut f = CrossRefForm::read(&a, "label:Specimen");
    assert_eq!(f.targets, vec!["Specimen 1: A rock".to_string()]);
    f.show = "number".into();
    close(&mut a);
    a.run("caret.docEnd", json!({})).unwrap();
    a.run("insert.crossReference", f.params().unwrap()).unwrap();
    assert!(a.session.doc.plain_text(StoryRef::Body).ends_with("Specimen 1"), "{}", a.session.doc.plain_text(StoryRef::Body));
}

/// #2940: through the window: the dialog open on a custom label lists its caption, and the
/// Insert button puts a reference to it in the text.
#[test]
fn cross_reference_dialog_inserts_a_reference_to_a_custom_label() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let mut a = app("Rock\nSee ");
    a.run("select.text", json!({"text": "Rock"})).unwrap();
    a.run("references.caption", json!({"label": "Specimen", "text": "A rock", "format": "ROMAN"})).unwrap();
    a.run("caret.docEnd", json!({})).unwrap();
    assert_eq!(a.run("insert.crossReference", json!({})).unwrap(), json!({"pending": "crossReference"}));
    let form = CrossRefForm::read(&a, "label:Specimen");
    assert_eq!(form.targets, vec!["Specimen I: A rock".to_string()]);
    close(&mut a);
    open_form(&mut a, None, form);
    let mut h = crate::test_harness::builder().with_size(vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    h.run_steps(4);
    h.get_by_role_and_label(Role::Dialog, "Cross-reference");
    h.get_all_by_role_and_label(Role::Button, "Insert").last().expect("the dialog's Insert button").click();
    h.run_steps(3);
    assert!(!is_open::<CrossRefForm>(h.state()), "Insert closes the dialog");
    let text = h.state().session.doc.plain_text(StoryRef::Body);
    assert!(text.ends_with("See Specimen I: A rock"), "{text}");
    assert!(instrs(h.state()).iter().any(|i| i.starts_with("REF _Ref")), "{:?}", instrs(h.state()));
}

/// #402: Mark Entry opens with the selection; Insert Index opens with Word's defaults and
/// reads the index back; both write their switches.
#[test]
fn index_and_mark_entry_dialogs_write_switches() {
    let mut a = app("Kilns are hot.\nMore text.");
    a.run("select.text", json!({"text": "Kilns"})).unwrap();
    assert_eq!(a.run("references.markEntry", json!({})).unwrap(), json!({"pending": "markEntry"}));
    let mut m = form::<MarkForm>(&a);
    assert_eq!(m.entry, "Kilns");
    m.subentry = "firing".into();
    m.italic = true;
    a.run("references.markEntry", m.params(false)).unwrap();
    assert!(instrs(&a).contains(&"XE \"Kilns:firing\" \\i".to_string()), "{:?}", instrs(&a));
    a.run("caret.docEnd", json!({})).unwrap();
    assert_eq!(a.run("references.index", json!({})).unwrap(), json!({"pending": "index"}));
    let mut f = form::<IndexForm>(&a);
    assert_eq!((f.columns, f.kind.as_str(), f.headings), (2, "indented", true));
    f.kind = "runIn".into();
    f.right_align = true;
    a.run("references.index", f.params()).unwrap();
    assert!(instrs(&a).contains(&"INDEX \\h \"A\" \\c \"2\" \\e \"\t\" \\r".to_string()), "{:?}", instrs(&a));
    assert_eq!(IndexForm::read(&mut a), f, "the dialog shows the index's settings");
}

#[test]
fn index_dialog_keeps_range_field_settings_when_confirmed_without_edits() {
    use std::sync::Arc;

    use egui::accesskit::{Role, Toggled};
    use egui_kittest::kittest::{NodeT, Queryable};
    use wordcraft_doc::Path;
    use wordcraft_doc::props::{TabAlign, TabLeader};

    let mut a = app("Kilns are hot.");
    a.run("select.text", json!({"text": "Kilns"})).unwrap();
    a.session.run("references.markEntry", &json!({})).unwrap();

    // Wrap a generated entry so the imported field has a real result with a non-dot leader.
    a.session.run("caret.docEnd", &json!({})).unwrap();
    a.session.run("references.index", &json!({"type": "runIn", "columns": 3, "rightAlign": true, "headings": false, "tabLeader": "hyphen"})).unwrap();
    let instr = "INDEX \\c \"3\" \\e \"\t\" \\r";
    let is_index = |o: &InlineObject| matches!(o, InlineObject::Field { instr: code, .. } if code == instr);
    let header = a.session.doc.body.iter().position(|b| b.as_para().is_some_and(|p| p.objects.iter().any(is_index))).unwrap();
    let p = a.session.doc.para_mut(StoryRef::Body, &Path::top(header)).unwrap();
    let field_offset = p.objects_with_offsets().find(|(_, o)| is_index(o)).unwrap().0;
    p.delete(0, field_offset).unwrap();
    *p.objects.iter_mut().find(|o| is_index(o)).unwrap() = InlineObject::FieldStart { instr: instr.into(), locked: false, dirty: false };
    let entry = a.session.doc.para_mut(StoryRef::Body, &Path::top(header + 1)).unwrap();
    entry.insert_object(entry.len(), InlineObject::FieldEnd, &Default::default()).unwrap();
    a.session.touch();

    let entry_tab = |a: &WordApp| {
        let p = a.session.doc.body.get(header + 1).and_then(|b| b.as_para()).expect("the generated entry");
        assert!(p.plain_text().contains("Kilns\t"));
        *p.props.tabs.as_ref().unwrap().last().unwrap()
    };
    let expected_tab = entry_tab(&a);
    assert_eq!((expected_tab.align, expected_tab.leader), (TabAlign::Right, TabLeader::Hyphen));
    assert_eq!(a.run("references.index", json!({})).unwrap(), json!({"pending": "index"}));
    let mut h = crate::test_harness::builder().with_size(vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    h.run_steps(4);
    h.get_by_role_and_label(Role::Dialog, "Index");
    let opened = form::<IndexForm>(h.state());
    assert_eq!((opened.kind.as_str(), opened.columns, opened.right_align, opened.headings), ("runIn", 3, true, false));
    assert_eq!(opened.leader, "hyphen");
    assert_eq!(h.state().session.doc.field_ranges(StoryRef::Body)[0].instr, instr, "opening leaves the range field intact");
    let right_aligned = h.get_by_role_and_label(Role::CheckBox, "Page numbers at the right margin").accesskit_node().toggled();
    assert_eq!(right_aligned, Some(Toggled::True));
    assert_eq!(h.get_by_role_and_label(Role::CheckBox, "Letter headings").accesskit_node().toggled(), Some(Toggled::False));
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(3);
    assert!(!is_open::<IndexForm>(h.state()), "OK closes the dialog");
    let indexes: Vec<_> = instrs(h.state()).into_iter().filter(|i| i.starts_with("INDEX")).collect();
    assert_eq!(indexes, [instr.to_string()], "the rebuilt index keeps the same switches");
    assert!(h.state().session.doc.field_ranges(StoryRef::Body).is_empty(), "the range was replaced in place");
    assert_eq!(entry_tab(h.state()), expected_tab, "OK preserves the leader, alignment and stop");

    // The converted inline index keeps the leader on a second unedited confirmation.
    h.state_mut().run("references.index", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!(form::<IndexForm>(h.state()).leader, "hyphen");
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(3);
    assert_eq!(entry_tab(h.state()), expected_tab);

    // The inline entry can also get its tab stop from its paragraph style.
    let a = h.state_mut();
    let doc = &mut a.session.doc;
    let entry = doc.para_mut(StoryRef::Body, &Path::top(header + 1)).unwrap();
    assert_eq!(entry.props.style.as_deref(), Some("ListEntry"));
    let tabs = entry.props.tabs.take().expect("the generated entry's tab");
    entry.touch();
    Arc::make_mut(&mut doc.styles).get_mut("ListEntry").unwrap().para.tabs = Some(tabs);
    a.session.touch();

    h.state_mut().run("references.index", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!(form::<IndexForm>(h.state()).leader, "hyphen", "the dialog reads the inherited leader");
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(3);
    assert_eq!(entry_tab(h.state()), expected_tab, "OK preserves the inherited leader");

    h.state_mut().run("references.index", json!({})).unwrap();
    h.run_steps(3);
    let ctx = h.ctx.clone();
    let id = craft::ui::dialog::dialog_id("index");
    h.state_mut().dialog_host.set_json_field(&ctx, id, "leader", json!("underscore")).unwrap();
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(3);
    let changed_tab = entry_tab(h.state());
    assert_eq!(changed_tab.leader, TabLeader::Underscore);
    assert_eq!((changed_tab.align, changed_tab.pos), (expected_tab.align, expected_tab.pos));
    assert_eq!(instrs(h.state()).into_iter().filter(|i| i.starts_with("INDEX")).collect::<Vec<_>>(), [instr.to_string()]);
}

#[test]
fn index_dialog_and_update_preserve_the_leader_for_a_hidden_tab() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use wordcraft_doc::Path;
    use wordcraft_doc::props::{CharProps, TabAlign, TabLeader, TabStop};

    let mut a = app("Kilns are hot.");
    a.session.view.marks = false;
    a.session.prefs.marks.hidden = false;
    a.session.run("references.markEntry", &json!({"entry": "Kilns"})).unwrap();
    a.session.run("caret.docEnd", &json!({})).unwrap();
    a.session.run("references.index", &json!({"rightAlign": true, "headings": false, "tabLeader": "hyphen"})).unwrap();
    let header = a
        .session
        .doc
        .body
        .iter()
        .position(|b| {
            b.as_para().is_some_and(|p| p.objects.iter().any(|o| matches!(o, InlineObject::Field { instr, .. } if instr.starts_with("INDEX"))))
        })
        .unwrap();
    let path = Path::top(header + 1);
    let add_hidden_tab = |a: &mut WordApp| {
        let p = a.session.doc.para_mut(StoryRef::Body, &path).unwrap();
        assert_eq!(p.plain_text(), "Kilns\t1");
        // A full hidden-text render would move the separator past the 90-point stop.
        p.insert_text(0, &"W".repeat(24), &CharProps { hidden: Some(true), ..Default::default() }).unwrap();
        p.props.tabs = Some(vec![
            TabStop { pos: 5.0, align: TabAlign::Right, leader: TabLeader::Dot },
            TabStop { pos: 90.0, align: TabAlign::Right, leader: TabLeader::Hyphen },
            TabStop { pos: 380.0, align: TabAlign::Right, leader: TabLeader::Underscore },
        ]);
        let offset = p.text.rfind('\t').unwrap();
        a.session.touch();
        assert_eq!(IndexForm::read(a).leader, "hyphen", "the visible tab uses the 90-point stop");
        let p = a.session.doc.para_mut(StoryRef::Body, &path).unwrap();
        p.format(offset, offset + 1, &|props| props.hidden = Some(true)).unwrap();
        a.session.touch();
        offset
    };
    let tab_offset = add_hidden_tab(&mut a);
    assert_eq!(a.run("references.index", json!({})).unwrap(), json!({"pending": "index"}));
    let mut h = crate::test_harness::builder().with_size(vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    h.run_steps(4);
    assert_eq!(form::<IndexForm>(h.state()).leader, "hyphen");
    let before = h.state().session.doc.para(StoryRef::Body, &path).unwrap();
    assert_eq!(before.props_of_char(tab_offset).hidden, Some(true), "opening the dialog leaves the original tab hidden");
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(3);
    assert!(!is_open::<IndexForm>(h.state()));
    let leader = |a: &WordApp| a.session.doc.para(StoryRef::Body, &path).unwrap().props.tabs.as_ref().unwrap()[0].leader;
    assert_eq!(leader(h.state()), TabLeader::Hyphen, "unchanged OK preserves the hidden tab's leader");

    add_hidden_tab(h.state_mut());
    h.state_mut().session.run("references.updateIndex", &json!({})).unwrap();
    assert_eq!(leader(h.state()), TabLeader::Hyphen, "Update Index preserves the hidden tab's leader");
}

/// #402: Custom Table of Contents and its Options make the TOC switches, and the dialog
/// opens again with them.
#[test]
fn custom_table_of_contents_dialog() {
    let mut a = app("Intro\nNote");
    a.run("select.text", json!({"text": "Intro"})).unwrap();
    a.run("styles.apply", json!({"style": "Heading 1"})).unwrap();
    a.run("select.text", json!({"text": "Note"})).unwrap();
    a.run("styles.apply", json!({"style": "Quote"})).unwrap();
    a.run("caret.docStart", json!({})).unwrap();
    a.run("ui.dialog", json!({"name": "toc"})).unwrap();
    let mut f = form::<TocForm>(&a);
    assert_eq!((f.levels, f.hyperlinks, f.right_align, f.heading_styles, f.outline_levels), (3, true, true, true, true));
    f.levels = 2;
    f.hyperlinks = false;
    f.leader = "hyphen".into();
    // Options…: the Quote style at level 2.
    f.style_levels.iter_mut().find(|(n, _)| n == "Quote").unwrap().1 = 2;
    a.run("references.toc", f.params()).unwrap();
    assert_eq!(instrs(&a)[0], "TOC \\o \"1-2\" \\z \\u \\t \"Quote,2\"");
    let text = a.session.doc.plain_text(StoryRef::Body);
    assert!(text.contains("Intro\t1") && text.contains("Note\t1"), "{text}");
    assert_eq!(TocForm::read(&a), f);
}

/// #3013: Insert Table of Figures opens its dialog, which offers the document's own caption
/// labels, so a list of tables (or of a custom label) can be built next to a list of figures.
#[test]
fn table_of_figures_dialog_picks_the_caption_label() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut a = app("Kiln\nPress\nRock\n");
    for (text, label) in [("Kiln", "Figure"), ("Press", "Table"), ("Rock", "Specimen")] {
        a.run("select.text", json!({"text": text})).unwrap();
        a.run("references.caption", json!({"label": label, "text": text})).unwrap();
    }
    a.run("caret.docEnd", json!({})).unwrap();
    assert_eq!(a.run("references.tableOfFigures", json!({})).unwrap(), json!({"pending": "tableOfFigures"}));
    let mut f = form::<FiguresForm>(&a);
    assert_eq!(f.label, "Figure");
    assert_eq!(f.labels, ["Equation", "Figure", "Table", "Specimen"]);
    f.label = "Table".into();
    f.leader = "underscore".into();
    close(&mut a);
    open_form(&mut a, None, f);
    let mut h = crate::test_harness::builder().with_size(vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    h.run_steps(4);
    // A modal dialog is the framework's `Dialog` role.
    h.get_by_role_and_label(Role::Dialog, "Table of Figures");
    // Without page numbers there is nothing to align: the margin choice is off until they are back.
    let margin = |h: &egui_kittest::Harness<'_, WordApp>| {
        h.get_by_role_and_label(Role::CheckBox, "Page numbers at the right margin").accesskit_node().is_disabled()
    };
    assert!(!margin(&h));
    h.get_by_role_and_label(Role::CheckBox, "Include page numbers").click();
    h.run_steps(2);
    assert!(margin(&h), "no page numbers: no right margin choice");
    h.get_by_role_and_label(Role::CheckBox, "Include page numbers").click();
    h.run_steps(2);
    assert!(!margin(&h));
    h.get_all_by_role_and_label(Role::Button, "OK").last().expect("the dialog's OK button").click();
    h.run_steps(3);
    assert!(!is_open::<FiguresForm>(h.state()), "OK closes the dialog");
    let mut a = h.into_state();
    assert!(instrs(&a).contains(&r#"TOC \c "Table""#.to_string()), "{:?}", instrs(&a));
    let entries: Vec<(String, Option<wordcraft_doc::props::TabLeader>)> = a
        .session
        .doc
        .body
        .iter()
        .filter_map(|b| b.as_para())
        .filter(|p| p.props.style.as_deref() == Some("ListEntry"))
        .map(|p| (p.plain_text(), p.props.tabs.as_ref().and_then(|t| t.last()).map(|t| t.leader)))
        .collect();
    assert_eq!(entries, [("Table 1: Press\t1".to_string(), Some(wordcraft_doc::props::TabLeader::Underscore))]);
    a.run("caret.docEnd", json!({})).unwrap();
    a.run("ui.dialog", json!({"name": "tableOfFigures"})).unwrap();
    let mut f = form::<FiguresForm>(&a);
    f.label = "Specimen".into();
    f.include_label = false;
    f.right_align = false;
    a.run("references.tableOfFigures", f.params()).unwrap();
    assert!(instrs(&a).contains(&r#"TOC \a "Specimen" \p " ""#.to_string()), "{:?}", instrs(&a));
    assert!(a.session.doc.plain_text(StoryRef::Body).contains("Rock 1"));
}

/// #402: Insert Citation without a source opens Create Source; the type picks the fields,
/// "show all" adds the rest, and Edit Source from the Source Manager updates the citation.
#[test]
fn create_and_edit_source() {
    let mut a = app("Studios matter ");
    a.run("caret.docEnd", json!({})).unwrap();
    assert_eq!(a.run("references.citation", json!({})).unwrap(), json!({"pending": "createSource"}));
    let mut f = form::<SourceForm>(&a);
    let f = &mut f;
    f.source.kind = "website".into();
    let shown = f.fields().len();
    assert!(f.fields().iter().any(|(k, l)| *k == "url" && *l == "URL"));
    f.show_all = true;
    assert!(f.fields().len() > shown && f.fields().iter().any(|(k, _)| *k == "doi"));
    for (k, v) in [("author", "Rivera, Alex"), ("title", "Kilns Online"), ("year", "2024"), ("url", "https://example.org"), ("doi", "10.1/x")] {
        *field_mut(&mut f.source, k).unwrap() = v.into();
    }
    a.run("references.citation", json!({"source": serde_json::to_value(&f.source).unwrap()})).unwrap();
    assert!(a.session.doc.plain_text(StoryRef::Body).contains("(Rivera, 2024)"));
    assert_eq!(a.session.doc.sources[0].doi, "10.1/x");
    // Manage Sources › Edit…: a new year shows in the citation.
    assert_eq!(a.run("references.sources", json!({})).unwrap(), json!({"pending": "sourceManager"}));
    let mut src = a.session.doc.sources[0].clone();
    src.year = "2025".into();
    a.run("references.sources", json!({"add": src})).unwrap();
    assert!(a.session.doc.plain_text(StoryRef::Body).contains("(Rivera, 2025)"), "{}", a.session.doc.plain_text(StoryRef::Body));
    assert_eq!(a.session.doc.sources.len(), 1);
}

/// #4848: Create Source's Corporate Author box swaps Author for one organisation's name; OK keeps
/// that name whole (a comma doesn't split it) and drops the person authors, and Edit Source opens
/// with the box checked.
#[test]
fn create_source_with_a_corporate_author() {
    let mut a = app("Hearing loss is common ");
    a.run("caret.docEnd", json!({})).unwrap();
    assert_eq!(a.run("references.citation", json!({})).unwrap(), json!({"pending": "createSource"}));
    let mut f = form::<SourceForm>(&a);
    *field_mut(&mut f.source, "author").unwrap() = "Rivera, Alex".into();
    f.corporate = true;
    *field_mut(&mut f.source, "corporate").unwrap() = "Harbor Guild, Inc.".into();
    f.source.year = "2024".into();
    a.run("references.citation", json!({"source": serde_json::to_value(f.finished()).unwrap()})).unwrap();
    let src = &a.session.doc.sources[0];
    assert_eq!((src.corporate.as_str(), src.author.as_str()), ("Harbor Guild, Inc.", ""));
    assert!(a.session.doc.plain_text(StoryRef::Body).contains("(Harbor Guild, Inc., 2024)"), "{}", a.session.doc.plain_text(StoryRef::Body));
    let edit = SourceForm::of(src.clone(), true, false);
    assert!(edit.corporate, "Edit Source shows the corporate author");
    let mut people = edit.clone();
    people.corporate = false;
    people.source.author = "Rivera, Alex".into();
    assert_eq!((people.finished().author.as_str(), people.finished().corporate.as_str()), ("Rivera, Alex", ""));

    // Drawn: the checkbox is there under Author, and checking it relabels the box.
    close(&mut a);
    a.run("ui.dialog", json!({"name": "createSource"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..4 {
        h.step();
    }
    {
        use egui_kittest::kittest::Queryable;
        assert!(h.query_by_label("Corporate Author:").is_none());
        h.get_by_label("Corporate Author").click();
    }
    for _ in 0..4 {
        h.step();
    }
    use egui_kittest::kittest::Queryable;
    assert!(h.query_by_label("Corporate Author:").is_some(), "checked, the Author box is the corporate author's");
}

/// #2640: the Source Manager's Import… asks the host's file dialog for a Word bibliography
/// file (`b:Sources`, Word's own `Sources.xml`) and adds its sources to the document, shown
/// in the list at once.
#[test]
fn the_source_manager_imports_a_word_sources_file() {
    use craft::host::{Picked, ScriptedFiles};
    use egui_kittest::kittest::Queryable;

    let dir = std::env::temp_dir().join(format!("wc-refs-import-sources-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Sources.xml");
    std::fs::write(
        &path,
        r#"<b:Sources xmlns:b="http://schemas.openxmlformats.org/officeDocument/2006/bibliography">
  <b:Source><b:Tag>Riv21</b:Tag><b:SourceType>Book</b:SourceType><b:Title>Shared Spaces</b:Title><b:Year>2021</b:Year></b:Source>
  <b:Source><b:Tag>Oka19</b:Tag><b:SourceType>Book</b:SourceType><b:Title>Kilns and Clay</b:Title><b:Year>2019</b:Year></b:Source>
</b:Sources>"#,
    )
    .unwrap();

    let files = std::sync::Arc::new(ScriptedFiles::answering([Picked::Paths(vec![path.clone()])]));
    let mut a = app("Studios matter ").with_host(std::sync::Arc::new(craft::host::Host::builder(crate::APP).files(files.clone()).build()));
    assert_eq!(a.run("references.sources", json!({})).unwrap(), json!({"pending": "sourceManager"}));
    let mut h = crate::test_harness::builder().with_size(vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    // Frames as the app's driver runs them: a clicked control's command reaches the app through the frame hook.
    crate::test_harness::frames(&mut h, 4);
    h.get_by_label("Import…").click();
    crate::test_harness::frames(&mut h, 4);
    let asked: Vec<String> = files.requests().into_iter().map(|r| r.purpose).collect();
    assert_eq!(asked, ["sources"], "the host can offer Word sources files");
    assert_eq!(h.state().session.doc.sources.len(), 2);
    let status = h.state().status_message().map(|m| m.text.as_str().to_string()).unwrap_or_default();
    assert!(status.contains("Imported 2 sources"), "{status:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
