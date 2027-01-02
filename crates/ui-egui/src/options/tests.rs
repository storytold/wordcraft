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
fn with_model<R: 'static>(app: &mut WordApp, motion_full: bool, f: impl FnOnce(&mut OptionsModel<'_>) -> R + 'static) -> R {
    struct State<R> {
        app: WordApp,
        job: Option<Box<dyn FnOnce(&mut WordApp, bool) -> R>>,
        out: Option<R>,
    }
    let job: Box<dyn FnOnce(&mut WordApp, bool) -> R> = Box::new(move |app, full| f(&mut OptionsModel::new(app, 1.0, full)));
    let state = State { app: std::mem::replace(app, self::app()), job: Some(job), out: None };
    let mut h = crate::test_harness::builder().build_ui_state(
        move |_ui, st: &mut State<R>| {
            if let Some(job) = st.job.take() {
                st.out = Some(job(&mut st.app, motion_full));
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

/// The app showing File › Options on the Accessibility page.
/// The runtime is installed over `system`, the reader it resolves the system's motion from.
fn options_harness(mut a: WordApp, system: craft::platform::appearance::SystemReader) -> egui_kittest::Harness<'static, WordApp> {
    a.run("ui.backstage", json!({"value": true, "page": "options", "pane": "accessibility"})).unwrap();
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

/// The help line the Animation effects row shows while the system's setting is followed.
fn system_help(h: &egui_kittest::Harness<'static, WordApp>) -> Option<String> {
    use egui_kittest::kittest::{NodeT, Queryable};
    h.query_by_label_contains("Your system has animation effects").and_then(|n| n.accesskit_node().label()).map(|s| s.to_string())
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
    assert!(with_model(&mut a, true, |m| row_enabled(m, "general.userName")));
    a.run("review.restrict", json!({"mode": "readOnly"})).unwrap();
    assert!(!with_model(&mut a, true, |m| row_enabled(m, "general.userName")));
}

/// #2080: the settings page saves the opening preference without changing the current view.
#[test]
fn default_document_zoom_picker_and_restart() {
    use egui_kittest::kittest::Queryable;

    let mut a = app();
    assert!(!with_model(&mut a, true, |model| row_enabled(model, "advanced.overrideDocumentZoom")));
    a.run("ui.backstage", json!({"value": true, "page": "options", "pane": "advanced"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 1000.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    options_frames(&mut h, 4);
    h.get_by_label("Default document zoom:").click();
    options_frames(&mut h, 3);
    h.get_by_label("125%").click();
    options_frames(&mut h, 3);
    assert_eq!(h.state().session.prefs.default_zoom, Some(wordcraft_doc::Zoom { percent: 125, fit: None }));
    assert_eq!(h.state().session.view.zoom, 1.0);
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Override zoom saved in documents").click();
    options_frames(&mut h, 3);
    with_model(h.state_mut(), true, |model| model.set("advanced.zoomPercent", PrefValue::Int(137)));
    let saved = serde_json::to_vec(&h.state().prefs()).unwrap();
    let mut restored = app();
    restored.apply_prefs(serde_json::from_slice::<Prefs>(&saved).unwrap());
    assert!(restored.session.prefs.override_document_zoom);
    assert_eq!(restored.session.view.zoom, 1.37, "the first document uses the restored preference");
    restored.run("file.new", json!({})).unwrap();
    assert_eq!(restored.session.view.zoom, 1.37);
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
    let table: [(&str, Read); 15] = [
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
        ("advanced.pasteAdjustsSpacing", |a| a.session.prefs.paste_adjusts_spacing),
        ("advanced.alignmentGuides", |a| a.ui.alignment_guides),
        ("advanced.caretAnimation", |a| a.ui.caret_animation),
        ("accessibility.skipCitations", |a| a.session.read_aloud.skip_citations),
        ("advanced.keytips", |a| a.ui.keytips_enabled),
    ];
    for (key, read) in table {
        for on in [true, false] {
            let mut a = app();
            with_model(&mut a, true, move |m| m.set(key, PrefValue::Bool(on)));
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
    with_model(&mut a, true, enable);
    assert!(a.autosaves(), "Options re-enables an explicitly saved file");

    let mut opened = app();
    opened.run("file.open", json!({"path": path})).unwrap();
    with_model(&mut opened, true, enable);
    assert!(!opened.autosaves(), "Options must not grant permission to write an opened file");
    opened.run("file.autosave", json!({"value": true})).unwrap();
    assert!(opened.autosaves(), "the document's switch may explicitly grant permission");
    opened.run("file.autosave", json!({"value": false})).unwrap();
    with_model(&mut opened, true, enable);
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
    with_model(&mut opened, true, |m| m.set("save.autosave", PrefValue::Bool(false)));
    with_model(&mut opened, true, |m| m.set("save.autosave", PrefValue::Bool(true)));
    assert!(opened.autosaves(), "ticking the Options box again keeps the approval");
    let _ = std::fs::remove_dir_all(&dir);
}

/// One table over the Choice rows and the document's privacy options.
#[test]
fn save_privacy_checkboxes_set_the_privacy_options() {
    let mut a = app();
    with_model(&mut a, true, |m| m.set("save.removePersonalInfo", PrefValue::Bool(true)));
    assert!(a.session.doc.settings.remove_personal_info);
    assert!(!a.session.doc.settings.remove_date_time);
    with_model(&mut a, true, |m| m.set("save.removeDateTime", PrefValue::Bool(true)));
    let privacy = a.session.run("file.privacy", &json!({})).unwrap();
    assert_eq!(privacy, json!({"removePersonalInfo": true, "removeDateTime": true}));
    with_model(&mut a, true, |m| m.set("save.removePersonalInfo", PrefValue::Bool(false)));
    assert!(!a.session.doc.settings.remove_personal_info, "and off again");

    with_model(&mut a, true, |m| m.set("display.statusCount", PrefValue::Choice("characters".into())));
    assert_eq!(a.ui.status_count, StatusCount::Characters);
    with_model(&mut a, true, |m| m.set("advanced.units", PrefValue::Choice("millimeters".into())));
    assert_eq!(a.session.units(), Unit::Millimeters);
    with_model(&mut a, true, |m| m.set("advanced.units", PrefValue::Choice("auto".into())));
    assert_eq!(a.session.prefs.units, None);
    with_model(&mut a, true, |m| m.set("advanced.region", PrefValue::Choice("pl-PL".into())));
    assert_eq!(a.session.prefs.region.as_deref(), Some("pl-PL"));
}

/// File › Options › Accessibility › Animation effects: the help line reports the system setting
/// while System is chosen and hardware is drawing.
#[test]
fn animation_effects_is_an_accessibility_option() {
    use crate::theme::Animations;
    // The runtime holds its reader, so each answer of the system is its own install.
    let reduced = options_harness(app(), system_reducing_motion(true));
    assert_eq!(reduced.state().ui.animations, Animations::System);
    let full = options_harness(app(), system_reducing_motion(false));
    let (reduced_help, full_help) = (system_help(&reduced), system_help(&full));
    assert!(reduced_help.is_some() && full_help.is_some(), "the page says what the system answered while it is followed");
    assert_ne!(reduced_help, full_help, "the line follows the system's answer");
    let mut h = reduced;
    h.state_mut().run("ui.animations", json!({"value": "on"})).unwrap();
    assert_eq!(h.state().ui.animations, Animations::On);
    options_frames(&mut h, 3);
    assert_eq!(system_help(&h), None, "only said while the system is followed");
}

/// #8364: Software drawing provides a separate reason when the system allows animations.
#[test]
fn animation_help_distinguishes_software_drawing_from_the_system_setting() {
    use egui_kittest::kittest::Queryable;

    const SOFTWARE_HELP: &str = "Animation effects are turned off because the window is drawn using software rendering.";
    const GENERAL_HELP: &str = "Smooth scrolling and zooming, and menus and buttons that fade in. Off shows every change at once.";
    let mut a = app();
    a.set_software_drawing(true);
    let mut h = options_harness(a, system_reducing_motion(false));
    assert!(h.query_by_label_contains(SOFTWARE_HELP).is_some());
    assert_eq!(system_help(&h), None);

    for choice in ["on", "off"] {
        h.state_mut().run("ui.animations", json!({"value": choice})).unwrap();
        options_frames(&mut h, 3);
        assert!(h.query_by_label_contains(GENERAL_HELP).is_some(), "{choice}: general help");
        assert!(h.query_by_label_contains(SOFTWARE_HELP).is_none(), "{choice}: no software restriction help");
        assert_eq!(system_help(&h), None, "{choice}: no system setting help");
    }

    let mut a = app();
    a.set_software_drawing(true);
    let h = options_harness(a, system_reducing_motion(true));
    assert_eq!(system_help(&h).as_deref(), Some("Your system has animation effects turned off."));
    assert!(h.query_by_label_contains(SOFTWARE_HELP).is_none());
}

/// #2221: a window drawn by the processor stops the animations that follow the system; On still plays.
#[test]
fn software_drawing_stops_animations_that_follow_the_system() {
    use crate::theme::Animations;
    use craft::behavior::MotionMode;
    let mut a = app();
    assert_eq!(a.ui.animations, Animations::System);
    assert_ne!(a.resolved_root().motion, MotionMode::Off, "a graphics card animates");
    a.set_software_drawing(true);
    assert_eq!(a.resolved_root().motion, MotionMode::Off);
    a.ui.animations = Animations::On;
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
    with_model(&mut b, true, |m| m.set("general.textSmoothing", PrefValue::Choice("subpixel".into())));
    assert_eq!(b.session.prefs.text_smoothing, TextSmoothing::Subpixel);
    // A value the option doesn't have changes nothing.
    with_model(&mut b, true, |m| m.set("general.textSmoothing", PrefValue::Choice("lcd".into())));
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
    with_model(&mut b, true, |m| m.set("general.paperColor", PrefValue::Choice("cream".into())));
    assert_eq!(b.session.prefs.paper_color, PaperColor::Cream);
}

/// #5840: File › Options › Proofing has the Dictionary file setting.
#[test]
fn proofing_custom_dictionary_file_setting_is_visible() {
    let mut a = app();
    let found = with_model(&mut a, true, |m| {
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

/// Has `a` use the dictionary file at `path` from the start. Binding it then changes the setting, which the tests here
/// check, and no words. The words belong to the whole process: binding another file takes out every one of them, also
/// one that a test beside this one has just added.
fn use_dictionary_file(a: &mut WordApp, path: &str) {
    a.session.user_dict_path = Some(path.into());
    a.session.default_user_dict_path = Some(path.into());
}

/// #5840: File › Options › Proofing sets, clears and validates the custom dictionary path.
#[test]
fn proofing_custom_dictionary_interaction() {
    // Another test can save our temporary word in prefs() and put it back with apply_prefs()
    // after we remove it. Keep this test's dictionary in its own process.
    const CHILD: &str = "WORDCRAFT_TEST_CUSTOM_DICTIONARY";
    const DONE: &str = "WORDCRAFT_TEST_CUSTOM_DICTIONARY_DONE";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "options::tests::proofing_custom_dictionary_interaction", "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        // A stale --exact filter runs zero tests and still exits successfully.
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.lines().any(|line| line == DONE),
            "dictionary test did not complete ({}):\n{stdout}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let dir = std::env::temp_dir().join(format!("wc-ui-dict-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let valid_path = dir.join("ui_custom.dic");
    std::fs::write(&valid_path, "uiword\n").unwrap();
    let valid_path_str = valid_path.to_string_lossy().into_owned();
    let mut a = app();
    use_dictionary_file(&mut a, &valid_path_str);

    // An invalid path is refused and not applied to the preferences.
    with_model(&mut a, true, |m| m.set("proofing.customDictionaryFile", PrefValue::Text("/invalid/path/nonexistent.dic".into())));
    assert_eq!(a.session.prefs.custom_dictionary, None, "invalid path was not applied to prefs");

    wordcraft_engine::proof::add_word("zqxkeptword");
    let path = valid_path_str.clone();
    with_model(&mut a, true, move |m| m.set("proofing.customDictionaryFile", PrefValue::Text(path)));
    assert_eq!(a.session.prefs.custom_dictionary.as_deref(), Some(&valid_path_str[..]));
    let words = wordcraft_engine::proof::user_dictionary();
    assert!(!words.contains(&"uiword".to_string()), "a file in use is not loaded again, as `use_dictionary_file` needs");
    assert!(words.contains(&"zqxkeptword".to_string()), "choosing the file in use leaves the words of the process alone");
    wordcraft_engine::proof::remove_word("zqxkeptword");

    // Empty reverts to the default dictionary.
    with_model(&mut a, true, |m| m.set("proofing.customDictionaryFile", PrefValue::Text(String::new())));
    assert_eq!(a.session.prefs.custom_dictionary, None, "empty reverts custom dictionary to default");

    let _ = std::fs::remove_dir_all(&dir);
    println!("\n{DONE}");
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
    use_dictionary_file(&mut a, &target_str);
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
    use_dictionary_file(h.state_mut(), &two);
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
    use_dictionary_file(h.state_mut(), &two);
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
    use_dictionary_file(h.state_mut(), &one);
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
    let h = options_harness(app(), system_reducing_motion(false));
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

/// Without the suite's AI-MCP flag the Agents page carries the person's own consent: a checkbox named
/// by its label, off until the person turns it on, here by keyboard.
#[test]
fn agents_page_lets_the_person_turn_on_agents_without_the_flag() {
    use egui::accesskit::{Role, Toggled};
    use egui_kittest::kittest::{NodeT, Queryable};
    const LABEL: &str = "Let AI agents use this window";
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
    let toggled = |h: &egui_kittest::Harness<'static, WordApp>| h.get_by_role_and_label(Role::CheckBox, LABEL).accesskit_node().toggled();
    assert_eq!(toggled(&h), Some(Toggled::False), "off until the person turns it on");
    assert!(!h.state().ui.integrations.connect_agents);
    h.get_by_role_and_label(Role::CheckBox, LABEL).focus();
    options_frames(&mut h, 1);
    h.key_press(egui::Key::Space);
    options_frames(&mut h, 3);
    assert!(h.state().ui.integrations.connect_agents, "Space turns it on");
    assert_eq!(toggled(&h), Some(Toggled::True));
}

/// An automation client never lets agents in by itself: a click it sends on Let AI agents use this
/// window (an agent's `click` over the agent link, a `--control` script's `ui.click`) changes
/// nothing, and the page says why.
#[test]
fn an_injected_click_never_lets_agents_in() {
    use craft::ui::runtime::windows::WindowHost;
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT as _, Queryable};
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
    let at = h.get_by_role_and_label(Role::CheckBox, "Let AI agents use this window").rect().center();
    let ctx = h.ctx.clone();
    let (req, _reply) = craft::automation::control::ControlRequest::new("ui.click", json!({"x": at.x, "y": at.y}));
    let _ = crate::control::handle(h.state_mut(), &ctx, &req);
    let host = WindowHost::of(&ctx);
    for _ in 0..200 {
        options_frames(&mut h, 1);
        if host.injected_idle() {
            break;
        }
    }
    host.end_injection();
    options_frames(&mut h, 3);
    assert!(!h.state().ui.integrations.connect_agents, "the injected click left agents out");
    let notice = h.query_by_label_contains("Only you can change these settings").expect("and the page says why");
    assert_ne!(notice.accesskit_node().live(), egui::accesskit::Live::Off, "announced through a live region");
    h.state_mut().run("ui.backstage", json!({"value": true, "page": "options", "pane": "general"})).unwrap();
    options_frames(&mut h, 3);
    h.state_mut().run("ui.backstage", json!({"value": true, "page": "options", "pane": "agents"})).unwrap();
    options_frames(&mut h, 3);
    assert!(h.query_by_label_contains("Only you can change these settings").is_none(), "gone once the person left the page");
}

/// The Agents page on Let AI agents use this window, with agents let in.
fn agents_page_let_in() -> egui_kittest::Harness<'static, WordApp> {
    let mut a = app();
    a.ui.integrations.connect_agents = true;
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
    h
}

/// An agent can't keep the person from turning agents off: the person's own Space on Let AI agents
/// use this window while an automation client floods the window with typing (so the person's key
/// shares a pass with the client's input) still turns it off.
#[test]
fn the_person_turns_agents_off_while_an_agent_floods_the_window() {
    use craft::ui::runtime::windows::WindowHost;
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    const LABEL: &str = "Let AI agents use this window";
    let mut h = agents_page_let_in();
    h.get_by_role_and_label(Role::CheckBox, LABEL).focus();
    options_frames(&mut h, 1);
    let ctx = h.ctx.clone();
    // One step a frame, so the client's typing outlasts the frames below.
    let replies: Vec<_> = (0..50)
        .map(|_| {
            let (req, reply) = craft::automation::control::ControlRequest::new("ui.type", json!({"text": "x"}));
            let _ = crate::control::handle(h.state_mut(), &ctx, &req);
            reply
        })
        .collect();
    options_frames(&mut h, 3);
    let host = WindowHost::of(&ctx);
    assert!(!host.injected_idle(), "the client is still typing");
    h.key_press(egui::Key::Space);
    options_frames(&mut h, 3);
    assert!(!h.state().ui.integrations.connect_agents, "the person's Space turned agents off");
    host.end_injection();
    drop(replies);
}

/// Turning agents off applies even from a client's own click (it only gives up its access); what
/// lets agents in is what an injected click can't change ([`an_injected_click_never_lets_agents_in`]).
#[test]
fn an_injected_click_may_turn_agents_off() {
    use craft::ui::runtime::windows::WindowHost;
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let mut h = agents_page_let_in();
    let at = h.get_by_role_and_label(Role::CheckBox, "Let AI agents use this window").rect().center();
    let ctx = h.ctx.clone();
    let (req, _reply) = craft::automation::control::ControlRequest::new("ui.click", json!({"x": at.x, "y": at.y}));
    let _ = crate::control::handle(h.state_mut(), &ctx, &req);
    let host = WindowHost::of(&ctx);
    for _ in 0..200 {
        options_frames(&mut h, 1);
        if host.injected_idle() {
            break;
        }
    }
    host.end_injection();
    options_frames(&mut h, 3);
    assert!(!h.state().ui.integrations.connect_agents, "turned off");
    assert!(h.query_by_label_contains("Only you can change these settings").is_none(), "and nothing was refused");
}

/// #7987: a hint sits under the setting it explains, not in a page footnote at the bottom.
#[test]
fn display_and_save_hints_sit_under_their_rows() {
    let mut a = app();
    let (display, save, privacy) = with_model(&mut a, true, |m| {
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

#[test]
fn interface_size_accepts_free_number_between_presets() {
    use egui_kittest::kittest::Queryable;
    fn painted_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                egui::Shape::Vec(v) => v.iter().for_each(|c| walk(c, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        shapes.iter().for_each(|c| walk(&c.shape, &mut out));
        out
    }

    let mut a = app();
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
    assert!(h.state().ui.interface_size.is_auto());

    let field = h.get_by_role_and_label(egui::accesskit::Role::SpinButton, "Interface size:");
    let auto_val = field.value().expect("Auto interface size should expose a value");
    assert_eq!(auto_val.matches('%').count(), 1, "Auto face should contain one percent sign: {auto_val:?}");
    let auto_texts = painted_texts(&h.output().shapes);
    assert!(auto_texts.iter().any(|t| t == &auto_val), "Auto face should paint its value: {auto_texts:?}");
    assert!(!auto_texts.iter().any(|t| t == "%"), "Auto face should not paint an extra % unit: {auto_texts:?}");

    field.click();
    options_frames(&mut h, 2);
    h.get_by_role_and_label(egui::accesskit::Role::SpinButton, "Interface size:").type_text("110");
    h.key_press(egui::Key::Enter);
    options_frames(&mut h, 3);

    assert_eq!(h.state().ui.interface_size.percent(), Some(110), "free interface size 110% between 100% and 125%");
    let manual_texts = painted_texts(&h.output().shapes);
    assert!(manual_texts.iter().any(|t| t == "110%"), "manual 110% should paint with inline %: {manual_texts:?}");
}

#[test]
fn interface_size_steps_from_auto_percent() {
    use egui_kittest::kittest::Queryable as _;

    let mut a = app();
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
    assert!(h.state().ui.interface_size.is_auto());

    let field = h.get_by_role_and_label(egui::accesskit::Role::SpinButton, "Interface size:");
    field.focus();
    options_frames(&mut h, 1);
    h.key_press(egui::Key::ArrowUp);
    options_frames(&mut h, 3);

    let stepped = h.state().ui.interface_size.percent().expect("stepping from Auto should set a manual percent");
    assert!(stepped > 51, "stepping up from Auto should start from Auto size, got {stepped}%");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn browse_default_folder_waits_for_apply_and_cancel_keeps_the_draft() {
    use craft::host::{PickKind, Picked, ScriptedFiles};
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use std::sync::Arc;

    let files = Arc::new(ScriptedFiles::held());
    let host = craft::host::Host::builder(crate::APP).files(files.clone()).build();
    let mut a = app().with_host(Arc::new(host));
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
    let browse = "Browse…";
    h.get_by_role_and_label(Role::Button, browse).focus();
    options_frames(&mut h, 2);
    h.key_press(egui::Key::Enter);
    options_frames(&mut h, 3);
    assert_eq!(files.requests().last().unwrap().kind, PickKind::Folder);
    let dir = std::env::temp_dir();
    files.answer(Picked::Paths(vec![dir.clone()]));
    options_frames(&mut h, 4);
    assert!(h.state().session.prefs.default_file_location.is_none());
    let field = "Default local file location:";
    assert_eq!(h.get_by_role_and_label(Role::TextInput, field).value().as_deref(), dir.to_str());
    h.get_by_role_and_label(Role::Button, browse).click();
    options_frames(&mut h, 3);
    files.answer(Picked::Cancelled);
    options_frames(&mut h, 4);
    h.get_by_label("Apply").click();
    options_frames(&mut h, 4);
    assert_eq!(h.state().session.prefs.default_file_location.as_deref(), dir.to_str());

    h.get_by_role_and_label(Role::Button, browse).click();
    options_frames(&mut h, 3);
    files.answer(Picked::Failed("folder picker failed".into()));
    options_frames(&mut h, 4);
    assert!(h.query_by_label_contains("folder picker failed").is_some());
    assert_eq!(h.state().session.prefs.default_file_location.as_deref(), dir.to_str());

    // A reply to an older draft must not replace a setting changed by another command.
    h.get_by_role_and_label(Role::Button, browse).click();
    options_frames(&mut h, 3);
    h.state_mut().run("file.options", json!({"defaultFileLocation": "auto"})).unwrap();
    files.answer(Picked::Paths(vec![dir]));
    options_frames(&mut h, 4);
    assert!(h.get_by_role_and_label(Role::TextInput, field).value().unwrap_or_default().is_empty());
}
