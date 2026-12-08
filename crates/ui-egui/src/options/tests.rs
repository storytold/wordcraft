use serde_json::json;
use wordcraft_geom::Unit;

use craft::ui::patterns::preferences::{PrefValue, PreferencesModel};

use super::{OptionsModel, length, unit_suffix};
use crate::prefs::{Prefs, legacy_ui_json};
use crate::{Services, StatusCount, WordApp};

fn app() -> WordApp {
    WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Services::default())
}

/// Runs `f` over a model of `app` inside one frame of a headless harness.
fn with_model<R: 'static>(app: &mut WordApp, f: impl FnOnce(&mut OptionsModel<'_>) -> R + 'static) -> R {
    struct State<R> {
        app: WordApp,
        job: Option<Box<dyn FnOnce(&mut WordApp) -> R>>,
        out: Option<R>,
    }
    let job: Box<dyn FnOnce(&mut WordApp) -> R> = Box::new(move |app| f(&mut OptionsModel::new(app, 1.0)));
    let state = State { app: std::mem::replace(app, self::app()), job: Some(job), out: None };
    let mut h = crate::test_harness::builder().build_ui_state(
        move |_ui, st: &mut State<R>| {
            if let Some(job) = st.job.take() {
                st.out = Some(job(&mut st.app));
            }
        },
        state,
    );
    h.run_steps(1);
    let st = h.state_mut();
    *app = std::mem::replace(&mut st.app, self::app());
    st.out.take().expect("the frame ran")
}

fn row_enabled(model: &OptionsModel<'_>, key: &str) -> bool {
    model.pages().iter().flat_map(|p| p.groups.iter()).flat_map(|g| g.rows.iter()).find(|r| r.key == key).map(|r| r.enabled).expect("row exists")
}

/// The app showing File › Options on the page `pane`.
/// The runtime is installed over `system`, the reader it resolves the system's motion from.
fn options_harness(mut a: WordApp, system: craft::platform::appearance::SystemReader, pane: &str) -> egui_kittest::Harness<'static, WordApp> {
    a.run("ui.backstage", json!({"value": true, "page": "options", "pane": pane})).unwrap();
    let mut h = crate::test_harness::builder_with(move || crate::test_harness::install_spec().system(system)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    options_frames(&mut h, 3);
    h
}

/// `n` frames, each given the input the app hands the runtime.
fn options_frames(h: &mut egui_kittest::Harness<'static, WordApp>, n: usize) {
    for _ in 0..n {
        let ctx = h.ctx.clone();
        craft::ui::shell::embed::before_input(&ctx, |out| h.state_mut().frame_input(out));
        h.step();
    }
}

/// A reader of the system that answers `reduced` to "reduce motion".
fn system_reducing_motion(reduced: bool) -> craft::platform::appearance::SystemReader {
    let reader = craft::platform::appearance::SystemReader::unwatched();
    reader.report_reduced_motion(reduced);
    reader
}

/// Deserializing settings with thousands of unknown keys runs in linear time and does not fail.
#[test]
fn unknown_settings_keys_load_in_linear_time() {
    let mut map = serde_json::Map::new();
    for i in 0..20_000 {
        map.insert(format!("unknownKey{i}"), json!(i));
    }
    map.insert("miniToolbar".into(), json!(false));
    let bytes = serde_json::to_vec(&serde_json::Value::Object(map)).unwrap();
    let (prefs, errors) = legacy_ui_json(&bytes).unwrap();
    assert!(errors.is_empty());
    assert!(!prefs.mini_toolbar);
}

/// File › Options must not offer a way around the protected document's author check.
#[test]
fn user_name_field_disables_when_protection_starts() {
    let mut a = app();
    assert!(with_model(&mut a, |m| row_enabled(m, "general.userName")));
    a.run("review.restrict", json!({"mode": "readOnly"})).unwrap();
    assert!(!with_model(&mut a, |m| row_enabled(m, "general.userName")));
}

/// The dictionaries folder (#1063) is saved with the settings and searched again after a
/// restart, before any document is checked.
#[test]
fn the_dictionaries_folder_survives_a_restart() {
    let dir = std::env::temp_dir().join(format!("wc-ui-dictionaries-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut a = app();
    a.run("file.options", json!({"dictionariesFolder": dir.to_string_lossy()})).unwrap();
    let saved = serde_json::to_vec(&a.prefs()).unwrap();
    wordcraft_engine::proof::hunspell::set_dictionary_dir(None);
    let mut b = app();
    b.apply_prefs(serde_json::from_slice::<Prefs>(&saved).unwrap());
    assert_eq!(b.session.prefs.dictionaries_folder.as_deref(), Some(dir.to_string_lossy().as_ref()));
    assert_eq!(wordcraft_engine::proof::hunspell::search_dirs(None).first(), Some(&dir), "searched first");
}

/// #1792: Check spelling as you type is saved with the other proofing choices.
#[test]
fn check_spelling_survives_a_restart() {
    let mut a = app();
    a.run("file.options", json!({"checkSpelling": false})).unwrap();
    assert!(!a.session.view.proofing, "off right away");
    let saved = serde_json::to_vec(&a.prefs()).unwrap();
    let mut b = app();
    b.apply_prefs(serde_json::from_slice::<Prefs>(&saved).unwrap());
    assert!(!b.session.view.proofing, "spelling stays off after a restart");
}

/// Settings saved before #838 kept the unit under `editing.units` (default inches): a unit
/// the user chose carries over to `measurementUnits`; inches, junk or a newer value don't.
#[test]
fn a_unit_chosen_before_regions_survives_the_rename() {
    let units = |json: &str| {
        let mut a = app();
        let (prefs, _) = legacy_ui_json(format!(r#"{{"editing": {json}}}"#).as_bytes()).unwrap();
        a.apply_prefs(prefs);
        a.session.prefs.units
    };
    assert_eq!(units(r#"{"units": "centimeters"}"#), Some(Unit::Centimeters));
    assert_eq!(units(r#"{"units": "picas", "overtype": true}"#), Some(Unit::Picas));
    assert_eq!(units(r#"{"units": "inches"}"#), None);
    assert_eq!(units(r#"{"units": "furlongs"}"#), None);
    assert_eq!(units(r#"{"units": "millimeters", "measurementUnits": "points"}"#), Some(Unit::Points));
    assert_eq!(units(r#"{"units": "millimeters", "measurementUnits": null}"#), None);
    assert_eq!(units("{}"), None);
    let mut a = app();
    a.apply_prefs(legacy_ui_json(br#"{"editing": {"units": "millimeters"}}"#).unwrap().0);
    assert_eq!(a.session.units(), Unit::Millimeters);
}

/// One table over the Bool rows: `set` runs the row's command or writes its setting, and the
/// effect follows, on and off.
#[test]
fn options_panes_open_and_change_settings() {
    type Read = fn(&WordApp) -> bool;
    let table: [(&str, Read); 14] = [
        ("display.spaces", |a| a.session.prefs.marks.spaces),
        ("display.tabs", |a| a.session.prefs.marks.tabs),
        ("display.allMarks", |a| a.session.view.marks),
        ("display.rulers", |a| a.session.view.ruler),
        ("display.printBackgrounds", |a| a.ui.print_backgrounds),
        ("general.startScreen", |a| a.ui.start_screen),
        ("general.miniToolbar", |a| a.ui.mini_toolbar),
        ("general.darkPage", |a| a.session.view.dark_mode),
        ("proofing.ignoreUppercase", |a| a.session.prefs.ignore_uppercase),
        ("advanced.typingReplacesSelection", |a| a.session.prefs.typing_replaces_selection),
        ("advanced.alignmentGuides", |a| a.ui.alignment_guides),
        ("advanced.caretAnimation", |a| a.ui.caret_animation),
        ("accessibility.skipCitations", |a| a.session.read_aloud.skip_citations),
        ("advanced.keytips", |a| a.ui.keytips_enabled),
    ];
    for (key, read) in table {
        for on in [true, false] {
            let mut a = app();
            with_model(&mut a, move |m| m.set(key, PrefValue::Bool(on)));
            assert_eq!(read(&a), on, "{key} set to {on}");
        }
    }
}

#[test]
fn autosave_option_reflects_document_opt_out_and_reenables_on_tick() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let dir = std::env::temp_dir().join(format!("wc-ui-autosave-optout-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (first_path, second_path) = (dir.join("first.docx"), dir.join("second.docx"));

    let mut seed = app();
    seed.run("text.insert", json!({"text": "Second document."})).unwrap();
    seed.run("file.save", json!({"path": second_path.to_string_lossy()})).unwrap();

    let mut a = app();
    a.run("text.insert", json!({"text": "First document."})).unwrap();
    a.run("file.save", json!({"path": first_path.to_string_lossy()})).unwrap();
    let first = a.session.document_id();
    a.run("file.autosave", json!({"value": false})).unwrap();
    a.run("file.open", json!({"path": second_path.to_string_lossy()})).unwrap();
    let second = a.session.document_id();
    a.run("file.autosave", json!({"value": true})).unwrap();
    a.show_document(first).unwrap();
    assert!(!a.autosaves(), "the first document keeps its opt-out");

    a.run("ui.backstage", json!({"value": true, "page": "options", "pane": "save"})).unwrap();
    let mut h = crate::test_harness::builder().build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    options_frames(&mut h, 3);

    let box_label = "AutoSave documents you have saved in WordCraft";
    assert_eq!(
        h.get_by_role_and_label(egui::accesskit::Role::CheckBox, box_label).accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::False),
        "Options must show unticked while the active document's own switch is off"
    );
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, box_label).click();
    options_frames(&mut h, 3);
    assert_eq!(
        h.get_by_role_and_label(egui::accesskit::Role::CheckBox, box_label).accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::True),
        "ticking re-enables AutoSave for the active document"
    );
    assert!(h.state().autosaves(), "AutoSave is enabled again for the first document");
    h.state_mut().show_document(second).unwrap();
    assert!(h.state().autosaves(), "the second document stays AutoSaved");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn autosave_option_enables_saved_files_without_authorizing_open_only_files() {
    let dir = std::env::temp_dir().join(format!("wc-ui-autosave-option-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("saved.docx");
    let path = path.to_string_lossy();
    let mut a = app();
    a.run("text.insert", json!({"text": "Saved for the AutoSave test."})).unwrap();
    a.run("file.save", json!({"path": path})).unwrap();
    a.run("file.autosave", json!({"value": false})).unwrap();
    assert!(!a.autosaves());
    let enable = |m: &mut OptionsModel<'_>| m.set("save.autosave", PrefValue::Bool(true));
    with_model(&mut a, enable);
    assert!(a.autosaves(), "Options re-enables an explicitly saved file");

    let mut opened = app();
    opened.run("file.open", json!({"path": path})).unwrap();
    with_model(&mut opened, enable);
    assert!(!opened.autosaves(), "Options must not grant permission to write an opened file");
    opened.run("file.autosave", json!({"value": true})).unwrap();
    assert!(opened.autosaves(), "the document's switch may explicitly grant permission");
    opened.run("file.autosave", json!({"value": false})).unwrap();
    with_model(&mut opened, enable);
    assert!(!opened.autosaves(), "Options must not restore a withdrawn grant for an opened file");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn autosave_option_retick_keeps_the_switch_approval_of_an_opened_file() {
    let dir = std::env::temp_dir().join(format!("wc-ui-autosave-retick-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("opened.docx");
    let mut seed = app();
    seed.run("text.insert", json!({"text": "Opened for the AutoSave test."})).unwrap();
    seed.run("file.save", json!({"path": path.to_string_lossy()})).unwrap();

    let mut opened = app();
    opened.run("file.open", json!({"path": path.to_string_lossy()})).unwrap();
    opened.run("file.autosave", json!({"value": true})).unwrap();
    assert!(opened.autosaves(), "the document's switch grants permission");
    with_model(&mut opened, |m| m.set("save.autosave", PrefValue::Bool(false)));
    with_model(&mut opened, |m| m.set("save.autosave", PrefValue::Bool(true)));
    assert!(opened.autosaves(), "ticking the Options box again keeps the approval");
    let _ = std::fs::remove_dir_all(&dir);
}

/// One table over the Choice rows and the document's privacy options.
#[test]
fn save_privacy_checkboxes_set_the_privacy_options() {
    let mut a = app();
    with_model(&mut a, |m| m.set("save.removePersonalInfo", PrefValue::Bool(true)));
    assert!(a.session.doc.settings.remove_personal_info);
    assert!(!a.session.doc.settings.remove_date_time);
    with_model(&mut a, |m| m.set("save.removeDateTime", PrefValue::Bool(true)));
    let privacy = a.session.run("file.privacy", &json!({})).unwrap();
    assert_eq!(privacy, json!({"removePersonalInfo": true, "removeDateTime": true}));
    with_model(&mut a, |m| m.set("save.removePersonalInfo", PrefValue::Bool(false)));
    assert!(!a.session.doc.settings.remove_personal_info, "and off again");

    with_model(&mut a, |m| m.set("display.statusCount", PrefValue::Choice("characters".into())));
    assert_eq!(a.ui.status_count, StatusCount::Characters);
    with_model(&mut a, |m| m.set("advanced.units", PrefValue::Choice("millimeters".into())));
    assert_eq!(a.session.units(), Unit::Millimeters);
    with_model(&mut a, |m| m.set("advanced.units", PrefValue::Choice("auto".into())));
    assert_eq!(a.session.prefs.units, None);
    with_model(&mut a, |m| m.set("advanced.region", PrefValue::Choice("pl-PL".into())));
    assert_eq!(a.session.prefs.region.as_deref(), Some("pl-PL"));
}

/// #8364: a window drawn by the processor says why motion that follows the system is off; any choice of its own
/// removes the line.
#[test]
fn software_drawing_says_why_motion_is_off() {
    use egui_kittest::kittest::Queryable;

    const CAPTION: &str = "Motion is off because the window is drawn using software rendering.";
    let mut a = app();
    a.set_software_drawing(true);
    let mut h = options_harness(a, system_reducing_motion(false), "general");
    assert!(h.query_by_label_contains(CAPTION).is_some());
    for choice in ["on", "off"] {
        h.state_mut().run("ui.animations", json!({"value": choice})).unwrap();
        options_frames(&mut h, 3);
        assert!(h.query_by_label_contains(CAPTION).is_none(), "{choice}: the person chose, so nothing is held back");
    }
    let h = options_harness(app(), system_reducing_motion(false), "general");
    assert!(h.query_by_label_contains(CAPTION).is_none(), "a graphics card animates");
}

/// #2221: a window drawn by the processor stops the animations that follow the system; On still plays.
#[test]
fn software_drawing_stops_animations_that_follow_the_system() {
    use craft::behavior::MotionMode;
    use craft::theme::MotionChoice;
    let mut a = app();
    assert_eq!(a.interface_motion(), MotionChoice::System);
    assert_ne!(a.resolved_root().motion, MotionMode::Off, "a graphics card animates");
    a.set_software_drawing(true);
    assert_eq!(a.resolved_root().motion, MotionMode::Off);
    a.run("ui.animations", json!({"value": "on"})).unwrap();
    assert_eq!(a.resolved_root().motion, MotionMode::Full, "the person's own choice stands");
}

/// #838: in a Polish region lengths read `2,54 cm` (the region's unit and decimal comma).
#[test]
fn length_fields_follow_the_region() {
    let mut a = app();
    a.run("file.options", json!({"region": "pl-PL"})).unwrap();
    assert_eq!((a.session.units(), a.session.region().decimal()), (Unit::Centimeters, ','));
    let fmt = craft::i18n::Format::from_tag("pl-PL");
    assert_eq!(length(72.0, Unit::Centimeters, &fmt), "2,54 cm");
    assert_eq!(length(108.0, Unit::Inches, &fmt), "1,5\"", "the user's unit, still the region's decimal comma");
    let us = craft::i18n::Format::from_tag("en-US");
    assert_eq!(length(72.0, Unit::Inches, &us), "1\"");
}

/// #1734: a Russian interface shows centimetres as `см`, as Word does.
#[test]
fn length_units_follow_the_interface_language() {
    if !crate::i18n::catalogs_embedded() {
        return;
    }
    let mut a = app();
    a.run("ui.language", json!({"value": "ru"})).unwrap();
    let mut h = crate::test_harness::builder().build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    // The frames bind the interface language through the input the app hands the runtime.
    crate::test_harness::frames(&mut h, 2);
    assert_eq!(unit_suffix(Unit::Centimeters), " см");
    assert_eq!(length(72.0, Unit::Centimeters, &craft::i18n::Format::from_tag("ru-RU")), "2,54 см");
    h.state_mut().run("ui.language", json!({"value": "en"})).unwrap();
    crate::test_harness::frames(&mut h, 2);
    assert_eq!(unit_suffix(Unit::Millimeters), " mm", "English keeps the English names");
}

#[test]
fn screen_text_smoothing_options_round_trip_and_work_without_a_document() {
    use wordcraft_engine::cmd::view::TextSmoothing;
    let mut a = app();
    a.start_screen();
    a.run("view.textSmoothing", json!({"value":"grayscale"})).unwrap();
    let saved = serde_json::to_vec(&a.prefs()).unwrap();
    let mut b = app();
    b.apply_prefs(serde_json::from_slice::<Prefs>(&saved).unwrap());
    assert_eq!(b.session.prefs.text_smoothing, TextSmoothing::Grayscale);
    with_model(&mut b, |m| m.set("general.textSmoothing", PrefValue::Choice("subpixel".into())));
    assert_eq!(b.session.prefs.text_smoothing, TextSmoothing::Subpixel);
    // A value the option doesn't have changes nothing.
    with_model(&mut b, |m| m.set("general.textSmoothing", PrefValue::Choice("lcd".into())));
    assert_eq!(b.session.prefs.text_smoothing, TextSmoothing::Subpixel);
}

#[test]
fn screen_paper_color_options_round_trip_and_work_without_a_document() {
    use wordcraft_engine::cmd::view::PaperColor;
    let mut a = app();
    a.start_screen();
    a.run("view.paperColor", json!({"value":"green"})).unwrap();
    let saved = serde_json::to_vec(&a.prefs()).unwrap();
    let mut b = app();
    b.apply_prefs(serde_json::from_slice::<Prefs>(&saved).unwrap());
    assert_eq!(b.session.prefs.paper_color, PaperColor::Green);
    with_model(&mut b, |m| m.set("general.paperColor", PrefValue::Choice("cream".into())));
    assert_eq!(b.session.prefs.paper_color, PaperColor::Cream);
}

/// #5840: File › Options › Proofing has the Dictionary file setting.
#[test]
fn proofing_custom_dictionary_file_setting_is_visible() {
    let mut a = app();
    let found = with_model(&mut a, |m| {
        m.pages().iter().flat_map(|p| p.groups.iter()).flat_map(|g| g.rows.iter()).any(|r| r.key == "proofing.customDictionaryFile")
    });
    assert!(found);
}

/// #6721: File › Options › Save applies or clears the default folder, and refuses a path
/// that does not name a usable folder.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn save_options_default_file_location_applies_and_clears() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;

    let dir = std::env::temp_dir().join(format!(
        "wordcraft-options-folder-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    let mut a = app();
    a.run("ui.backstage", json!({"value": true, "page": "options", "pane": "save"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    options_frames(&mut h, 4);
    let label = "Default local file location:";
    h.get_by_role_and_label(Role::TextInput, label).focus();
    options_frames(&mut h, 2);
    h.get_by_role_and_label(Role::TextInput, label).type_text("relative/folder");
    options_frames(&mut h, 4);
    h.get_by_label("Apply").click();
    options_frames(&mut h, 4);
    assert!(h.state().session.prefs.default_file_location.is_none());
    let rejection = "isn't a full path";
    assert!(h.query_by_label_contains(rejection).is_some(), "Options shows why it refused the folder");

    let field = h.get_by_role_and_label(Role::TextInput, label);
    field.focus();
    options_frames(&mut h, 2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    options_frames(&mut h, 2);
    h.get_by_role_and_label(Role::TextInput, label).type_text(dir.to_str().unwrap());
    options_frames(&mut h, 4);
    assert!(h.query_by_label_contains(rejection).is_none(), "editing the path clears the error");
    h.get_by_label("Apply").click();
    options_frames(&mut h, 4);
    assert_eq!(h.state().session.prefs.default_file_location.as_deref(), dir.to_str());

    let mut restarted = app();
    let saved = serde_json::to_value(h.state().prefs()).unwrap();
    restarted.apply_prefs(serde_json::from_value(saved).unwrap());
    assert_eq!(restarted.session.prefs.default_file_location.as_deref(), dir.to_str());

    h.get_by_label("Clear").click();
    options_frames(&mut h, 4);
    assert!(h.state().session.prefs.default_file_location.is_none());
    std::fs::remove_dir(&dir).unwrap();
}

/// #5840: File › Options › Proofing sets, clears and validates the custom dictionary path.
#[test]
fn proofing_custom_dictionary_interaction() {
    let dir = std::env::temp_dir().join(format!("wc-ui-dict-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let valid_path = dir.join("ui_custom.dic");
    std::fs::write(&valid_path, "uiword\n").unwrap();
    let valid_path_str = valid_path.to_string_lossy().into_owned();
    let mut a = app();

    // An invalid path is refused and not applied to the preferences.
    with_model(&mut a, |m| m.set("proofing.customDictionaryFile", PrefValue::Text("/invalid/path/nonexistent.dic".into())));
    assert_eq!(a.session.prefs.custom_dictionary, None, "invalid path was not applied to prefs");

    let path = valid_path_str.clone();
    with_model(&mut a, move |m| m.set("proofing.customDictionaryFile", PrefValue::Text(path)));
    assert_eq!(a.session.prefs.custom_dictionary.as_deref(), Some(&valid_path_str[..]));

    // Empty reverts to the default dictionary.
    with_model(&mut a, |m| m.set("proofing.customDictionaryFile", PrefValue::Text(String::new())));
    assert_eq!(a.session.prefs.custom_dictionary, None, "empty reverts custom dictionary to default");

    let _ = std::fs::remove_dir_all(&dir);
}

/// #5840: a bound custom dictionary file is the source of truth. The saved word copy must not
/// be restored first, or words from a missing file would reach the default dictionary on the next
/// Add to Dictionary.
#[test]
fn a_bound_custom_dictionary_does_not_restore_saved_backup_words() {
    let saved = Prefs {
        dictionary: vec!["zqxbackupword".to_string()],
        editing: wordcraft_engine::Prefs { custom_dictionary: Some("/nonexistent/custom.dic".to_string()), ..Default::default() },
        ..Default::default()
    };

    let mut a = app();
    a.apply_prefs(saved);
    assert!(!wordcraft_engine::proof::user_dictionary().contains(&"zqxbackupword".to_string()), "backup words stay out of memory");
    assert_eq!(a.session.prefs.custom_dictionary.as_deref(), Some("/nonexistent/custom.dic"), "the file setting is kept");
}

/// #5840: the Dictionary file field commits the path on Enter, not on every keystroke. Typing
/// `notes.dic` passes through `notes`, a file that exists, which must not be bound on the way.
#[test]
fn typing_the_custom_dictionary_path_binds_it_only_on_enter() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("wc-ui-dict-typing-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("notes"), "partway\n").unwrap();
    let target = dir.join("notes.dic");
    std::fs::write(&target, "uiword\n").unwrap();
    let target_str = target.to_string_lossy().into_owned();

    let mut a = app();
    a.run("ui.backstage", json!({"value": true, "page": "options", "pane": "proofing"})).unwrap();
    let mut h = crate::test_harness::builder().build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    options_frames(&mut h, 3);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Dictionary file:").focus();
    options_frames(&mut h, 2);
    for c in target_str.chars() {
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Dictionary file:").type_text(&c.to_string());
        options_frames(&mut h, 2);
        assert_eq!(h.state().session.prefs.custom_dictionary, None, "typing {c:?} bound a path");
    }
    h.key_press(egui::Key::Enter);
    options_frames(&mut h, 3);
    assert_eq!(h.state().session.prefs.custom_dictionary.as_deref(), Some(target_str.as_str()));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A harness over the real Options page, Proofing pane, with two dictionary files on disk.
fn dictionary_harness(tag: &str) -> (egui_kittest::Harness<'static, WordApp>, std::path::PathBuf, String, String) {
    let dir = std::env::temp_dir().join(format!("wc-ui-dict-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let one = dir.join("one.dic");
    let two = dir.join("two.dic");
    std::fs::write(&one, "oneword\n").unwrap();
    std::fs::write(&two, "twoword\n").unwrap();
    let mut a = app();
    a.run("ui.backstage", json!({"value": true, "page": "options", "pane": "proofing"})).unwrap();
    let mut h = crate::test_harness::builder().build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    options_frames(&mut h, 3);
    (h, dir, one.to_string_lossy().into_owned(), two.to_string_lossy().into_owned())
}

fn dictionary_field_text(h: &egui_kittest::Harness<'static, WordApp>) -> String {
    use egui_kittest::kittest::Queryable;
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Dictionary file:").value().unwrap_or_default()
}

fn type_into_dictionary_field(h: &mut egui_kittest::Harness<'static, WordApp>, text: &str) {
    use egui_kittest::kittest::Queryable;
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Dictionary file:").focus();
    options_frames(h, 2);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Dictionary file:").type_text(text);
    options_frames(h, 2);
}

/// #5899: a path typed but not committed yields to a saved path an agent sets meanwhile: the field
/// shows the agent's value (the framework ends the edit when the value changes outside it), and a
/// later Enter does not write the abandoned draft over it.
#[test]
fn an_outside_change_replaces_a_path_being_typed() {
    let (mut h, dir, one, two) = dictionary_harness("outside");
    type_into_dictionary_field(&mut h, &one);
    assert_eq!(h.state().session.prefs.custom_dictionary, None, "typing binds nothing");
    h.state_mut().run("file.options", json!({"customDictionary": two})).unwrap();
    options_frames(&mut h, 3);
    assert_eq!(h.state().session.prefs.custom_dictionary.as_deref(), Some(two.as_str()));
    assert_eq!(dictionary_field_text(&h), two, "the field shows the agent's path");
    h.key_press(egui::Key::Enter);
    options_frames(&mut h, 3);
    assert_eq!(h.state().session.prefs.custom_dictionary.as_deref(), Some(two.as_str()), "Enter did not overwrite it");
    let _ = std::fs::remove_dir_all(&dir);
}

/// #5899: an uncommitted draft does not outlive its pane: back on Proofing the field shows the saved path.
#[test]
fn leaving_the_pane_drops_an_uncommitted_path() {
    let (mut h, dir, one, two) = dictionary_harness("leave");
    h.state_mut().run("file.options", json!({"customDictionary": two})).unwrap();
    options_frames(&mut h, 3);
    type_into_dictionary_field(&mut h, &one);
    h.state_mut().run("ui.backstage", json!({"value": false})).unwrap();
    options_frames(&mut h, 3);
    h.state_mut().run("ui.backstage", json!({"value": true, "page": "options", "pane": "proofing"})).unwrap();
    options_frames(&mut h, 3);
    assert_eq!(dictionary_field_text(&h), two, "the field shows the saved path");
    assert_eq!(h.state().session.prefs.custom_dictionary.as_deref(), Some(two.as_str()));
    let _ = std::fs::remove_dir_all(&dir);
}

/// #5899: focus leaving the field commits the typed path.
#[test]
fn focus_loss_commits_the_custom_dictionary_path() {
    use egui_kittest::kittest::Queryable;
    let (mut h, dir, one, _two) = dictionary_harness("blur");
    type_into_dictionary_field(&mut h, &one);
    assert_eq!(h.state().session.prefs.custom_dictionary, None);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "New word").focus();
    options_frames(&mut h, 3);
    assert_eq!(h.state().session.prefs.custom_dictionary.as_deref(), Some(one.as_str()));
    let _ = std::fs::remove_dir_all(&dir);
}

/// #5899: Escape abandons the typed path: nothing binds, and the field shows the saved path again.
#[test]
fn escape_does_not_commit_the_custom_dictionary_path() {
    let (mut h, dir, one, _two) = dictionary_harness("escape");
    type_into_dictionary_field(&mut h, &one);
    h.key_press(egui::Key::Escape);
    options_frames(&mut h, 3);
    assert_eq!(h.state().session.prefs.custom_dictionary, None);
    assert_eq!(dictionary_field_text(&h), "", "the field shows the saved (empty) path");
    let _ = std::fs::remove_dir_all(&dir);
}

/// #7987: the Read Aloud speed is a slider, not only a number box.
#[test]
fn read_aloud_speed_is_a_slider() {
    use egui_kittest::kittest::Queryable;
    let h = options_harness(app(), system_reducing_motion(false), "accessibility");
    let _ = h.get_by_role_and_label(egui::accesskit::Role::Slider, "Speed");
}

/// #7987: the Agents page names itself once.
#[test]
fn agents_page_has_one_heading() {
    use egui_kittest::kittest::Queryable;
    let mut a = app();
    a.run("ui.backstage", json!({"value": true, "page": "options", "pane": "agents"})).unwrap();
    let mut h = crate::test_harness::builder().build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    options_frames(&mut h, 3);
    use egui_kittest::kittest::NodeT;
    // The nav entry is a list item; every other node that carries the name is a title.
    let titles = h.query_all_by_label("Agents").filter(|n| n.accesskit_node().role() != egui::accesskit::Role::ListItem).count();
    assert_eq!(titles, 2, "the page's group and its title, no second heading");
}

/// #7987: a hint sits under the setting it explains, not in a page footnote at the bottom.
#[test]
fn display_and_save_hints_sit_under_their_rows() {
    let mut a = app();
    let (display, save, privacy) = with_model(&mut a, |m| {
        let pages = m.pages();
        let help_of = |page: &str, key: &str| {
            let p = pages.iter().find(|p| p.id == page).expect("page");
            let r = p.groups.iter().flat_map(|g| g.rows.iter()).find(|r| r.key == key).expect("row");
            (p.footnote.is_none(), r.help.is_some())
        };
        (help_of("display", "display.allMarks"), help_of("save", "save.autosave"), help_of("save", "save.removeDateTime"))
    });
    assert_eq!(display, (true, true));
    assert_eq!(save, (true, true));
    assert_eq!(privacy, (true, true), "the Privacy hint under its row");
}

/// #7987: a folder setting has Apply and Clear. Typing alone saves nothing, Apply saves the typed path, and Clear
/// returns to the default.
#[test]
fn folder_settings_have_apply_and_clear() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("wc-ui-folder-row-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.to_string_lossy().into_owned();
    for (pane, label, saved) in [
        ("advanced", "User templates:", (|a: &WordApp| a.session.prefs.user_templates_folder.clone()) as fn(&WordApp) -> Option<String>),
        ("language", "Dictionaries folder:", |a: &WordApp| a.session.prefs.dictionaries_folder.clone()),
    ] {
        let mut a = app();
        a.run("ui.backstage", json!({"value": true, "page": "options", "pane": pane})).unwrap();
        let mut h = crate::test_harness::builder().build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            a,
        );
        options_frames(&mut h, 3);
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).focus();
        options_frames(&mut h, 2);
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, label).type_text(&path);
        options_frames(&mut h, 3);
        assert_eq!(saved(h.state()), None, "{label} typing alone saved");
        h.get_by_label("Apply").click();
        options_frames(&mut h, 3);
        assert_eq!(saved(h.state()).as_deref(), Some(path.as_str()), "{label} Apply");
        h.get_by_label("Clear").click();
        options_frames(&mut h, 3);
        assert_eq!(saved(h.state()), None, "{label} Clear");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// #8018: an empty Initials box paints the initials it falls back to.
#[test]
fn empty_initials_box_paints_the_default_initials() {
    fn painted(shapes: &[egui::epaint::ClippedShape], out: &mut Vec<String>) {
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                egui::Shape::Vec(v) => v.iter().for_each(|c| walk(c, out)),
                _ => {}
            }
        }
        shapes.iter().for_each(|c| walk(&c.shape, out));
    }
    let shown = || {
        let mut a = app();
        a.session.author = "Zora Quentin".into();
        a.run("ui.backstage", json!({"value": true, "page": "options", "pane": "general"})).unwrap();
        let mut h = crate::test_harness::builder().build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            a,
        );
        options_frames(&mut h, 3);
        let mut texts = Vec::new();
        painted(&h.output().shapes, &mut texts);
        texts
    };
    assert!(shown().iter().any(|t| t == "ZQ"), "empty box paints the default initials");
}

/// The General page's first group is the suite's Appearance group; the rows it replaces are gone.
#[test]
fn the_general_page_opens_with_the_shared_appearance_group() {
    let mut a = app();
    let keys: Vec<String> =
        with_model(&mut a, |m| m.pages().iter().flat_map(|p| p.groups.iter()).flat_map(|g| g.rows.iter()).map(|r| r.key.to_string()).collect());
    let at = |key: &str| keys.iter().position(|k| k == key);
    assert!(at("general.appearance") < at("general.interfaceSize"), "the group comes before WordCraft's own rows: {keys:?}");
    assert!(at("general.appearance").is_some() && at("general.theme").is_none() && at("accessibility.animations").is_none());
}

/// A change the Appearance group's draft holds is written to WordCraft's own choice; with All Apps as the target it
/// goes to the suite's choice and clears WordCraft's own field. The target stays for the next change.
#[test]
fn the_appearance_draft_is_written_to_the_apps_own_choice_or_to_the_suite() {
    use craft::theme::ModeChoice;
    use craft::theme_store::{AppearanceDraft, SelectionChange, Target};
    let mut a = app();
    a.appearance_draft.change = SelectionChange::mode(ModeChoice::Dark);
    a.commit_appearance();
    a.suite.sync();
    let view = a.suite.view();
    assert_eq!((view.own.mode, view.suite.mode), (Some(ModeChoice::Dark), None), "this app only");
    assert_eq!(a.interface_mode(), ModeChoice::Dark);

    a.appearance_draft = AppearanceDraft { target: Target::AllApps, change: SelectionChange::mode(ModeChoice::Light), ..AppearanceDraft::default() };
    a.commit_appearance();
    a.suite.sync();
    let view = a.suite.view();
    assert_eq!((view.own.mode, view.suite.mode), (None, Some(ModeChoice::Light)), "All Apps reaches this app too");
    assert_eq!(a.interface_mode(), ModeChoice::Light);
    assert_eq!(a.appearance_draft.target, Target::AllApps, "the next change goes where this one went");
}

/// The Appearance menu's rows run `app.theme`: a pick writes WordCraft's own choice (a theme under Sync keeps Sync),
/// Next Mode steps the mode, Settings opens the General page, and an unknown row is refused.
#[test]
fn the_appearance_menu_command_writes_the_apps_own_choice() {
    use craft::theme::ModeChoice;
    let mut a = app();
    a.run("app.theme", json!({"mode": "dark"})).unwrap();
    assert_eq!(a.interface_mode(), ModeChoice::Dark);
    a.run("app.theme", json!({"mode": "next"})).unwrap();
    assert_eq!(a.interface_mode(), ModeChoice::System, "Dark steps to Sync with System");
    a.run("app.theme", json!({"theme": "craft.pro", "dark": false})).unwrap();
    assert_eq!(a.interface_mode(), ModeChoice::System, "a theme under Sync keeps Sync");
    assert_eq!(a.suite.selection().theme.light.as_str(), "craft.pro");
    a.run("app.theme", json!({"action": "settings"})).unwrap();
    assert!(a.ui.backstage && a.ui.backstage_page == "options" && a.ui.options_pane == "general");
    assert!(a.run("app.theme", json!({"mode": "sepia"})).is_err());
}

/// WordCraft's own suite choice is kept in the suite folder: a second start over the same folder shows it. The
/// watches answer inside each call, so nothing waits.
#[test]
fn the_interface_mode_is_kept_in_the_suite_folder() {
    use craft::theme::ModeChoice;
    use craft::theme_store::{Store, StoreOptions, SuiteDir, SuiteWatch};
    let dir = std::env::temp_dir().join(format!("wc-suite-mode-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let open = |name: &str| SuiteWatch::inline(Store::open(&SuiteDir::at(&dir), StoreOptions::new(name)), || {});
    let mut first = app();
    first.follow_watch(open("first"));
    first.run("ui.theme", json!({"value": "dark"})).unwrap();
    let mut second = app();
    second.follow_watch(open("second"));
    second.suite.sync();
    assert_eq!(second.interface_mode(), ModeChoice::Dark, "it survives a restart");
    let _ = std::fs::remove_dir_all(&dir);
}
