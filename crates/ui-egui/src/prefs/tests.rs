use crate::prefs::{Prefs, import_legacy_window, legacy_ui_json};
use crate::{MAX_FONT_NAME_BYTES, MAX_RECENT_FONTS, Services, StatusCount, WordApp, push_recent_font};
use serde_json::json;

fn app() -> WordApp {
    WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Services::default())
}

fn store_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("wc-prefs-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn open(dir: &std::path::Path) -> craft::settings::SharedSettings<Prefs> {
    let (store, _) = craft::settings::SettingsStore::<Prefs>::open_at(dir);
    craft::settings::SharedSettings::new(store)
}

/// A store on `dir` that saves as soon as it is handed a change, so that a frame's save step
/// ([`WordApp::save_prefs_step`]) writes at once, as the running app does once its short wait has passed.
fn open_now(dir: &std::path::Path) -> craft::settings::SharedSettings<Prefs> {
    let options = craft::settings::OpenOptions::new(craft::settings::Location::Dir(dir.to_path_buf())).debounce(std::time::Duration::ZERO);
    let (store, _) = craft::settings::SettingsStore::<Prefs>::open_with(options);
    craft::settings::SharedSettings::new(store)
}

/// An old `ui.json` is imported once: good values are kept, junk reads as the default and is
/// reported with its path, unknown keys are dropped, and old shapes migrate.
#[test]
fn a_legacy_ui_json_is_imported_with_its_junk_reset_to_defaults() {
    let junk = br#"{"theme": "dark", "recentCount": "lots", "printBackgrounds": 7, "optionsPane": ["x"], "dark": true,
            "statusCount": "paragraphs", "recentFonts": ["Arial", 3, null, "Georgia"],
            "editing": {"measurementUnits": "furlongs", "typingReplacesSelection": false, "marks": {"tabs": "yes", "spaces": true}}}"#;
    let (ui, errors) = legacy_ui_json(junk).unwrap();
    assert_eq!(ui.theme, crate::theme::Appearance::Dark);
    assert_eq!((ui.recent_count, ui.print_backgrounds, ui.options_pane.as_str()), (12, false, "general"));
    assert_eq!(ui.status_count, StatusCount::Words);
    assert_eq!(ui.legacy_dark, Some(true));
    assert_eq!(ui.editing.units, None);
    assert!(!ui.editing.typing_replaces_selection);
    assert!(ui.editing.marks.spaces && !ui.editing.marks.tabs);
    assert_eq!(ui.font_picker.recent, ["Arial", "Georgia"], "the old recent fonts join the picker's list");
    let sections: Vec<&str> = errors.iter().map(|e| e.section.as_str()).collect();
    // `statusCount` is not among them: `StatusCount` reads any unknown code as Words (#2797), so
    // that value is never a read error (its default is asserted above).
    for wrong in ["recentCount", "printBackgrounds", "optionsPane"] {
        assert!(sections.contains(&wrong), "{wrong} is reported: {sections:?}");
    }
    assert!(legacy_ui_json(b"[1, 2]").is_err() && legacy_ui_json(b"not json").is_err());

    // Unknown keys are dropped, and read in linear time.
    let mut map = serde_json::Map::new();
    for i in 0..20_000 {
        map.insert(format!("unknownKey{i}"), json!(i));
    }
    map.insert("miniToolbar".into(), json!(false));
    let (ui, errors) = legacy_ui_json(&serde_json::to_vec(&serde_json::Value::Object(map)).unwrap()).unwrap();
    assert!(!ui.mini_toolbar && errors.is_empty());

    // The unit saved before #838 under `editing.units` carries over unless it is inches.
    let unit = |text: &str| legacy_ui_json(format!(r#"{{"editing": {text}}}"#).as_bytes()).unwrap().0.editing.units;
    assert_eq!(unit(r#"{"units": "centimeters"}"#), Some(wordcraft_geom::Unit::Centimeters));
    assert_eq!(unit(r#"{"units": "inches"}"#), None);
    assert_eq!(unit(r#"{"units": "centimeters", "measurementUnits": null}"#), None);

    // A saved size reads, junk reads as Auto, out-of-range clamps; the old size key is kept for the migration.
    for (raw, want) in [("1000", Some(300)), ("10", Some(50)), (r#""big""#, None), ("null", None)] {
        let (ui, _) = legacy_ui_json(format!(r#"{{"uiScale": {raw}, "tab": "Insert"}}"#).as_bytes()).unwrap();
        assert_eq!((ui.interface_size.percent(), ui.tab.as_str()), (want, "Insert"), "{raw}");
    }
    let (ui, _) = legacy_ui_json(br#"{"interfaceSize": 125}"#).unwrap();
    assert!(ui.legacy_interface_size.is_some());

    // The old shortcut map imports through the registry; junk is reported.
    let (ui, errors) = legacy_ui_json(br#"{"keyboard": {"assigned": {}, "removed": []}}"#).unwrap();
    assert!(ui.keyboard.0.is_empty() && errors.is_empty());
    let (_, errors) = legacy_ui_json(br#"{"keyboard": 7}"#).unwrap();
    assert!(errors.iter().any(|e| e.section == "keyboard"));
}

/// The old `window` object reaches the window store with its size and position; junk is dropped.
#[test]
fn the_old_window_entry_reaches_the_restore_store() {
    use craft::window::restore::{MAIN, Store};
    let mut store = Store::in_memory();
    import_legacy_window(br#"{"window": {"position": [100, 50], "width": 900, "height": 700, "maximized": true}}"#, &mut store);
    let placement = store.get(MAIN).expect("the main entry is recorded");
    assert_eq!(placement.normal.size, [900.0, 700.0]);
    assert_eq!(placement.position_px, Some([100, 50]));
    assert!(placement.maximized);
    for junk in [r#"{"window": {"width": "wide"}}"#, r#"{"window": {"width": 1e12, "height": 5}}"#, r#"{"window": 5}"#, "not json"] {
        let mut store = Store::in_memory();
        import_legacy_window(junk.as_bytes(), &mut store);
        assert!(store.get(MAIN).is_none(), "{junk}");
    }
}

/// A setting changed by command is saved through the store and read back by the next run; a
/// rejected value changes nothing.
#[test]
fn a_setting_changed_by_command_survives_a_restart() {
    type Check = fn(&WordApp) -> bool;
    let rows: [(&str, serde_json::Value, Check); 5] = [
        ("ui.alignmentGuides", json!({"value": false}), |a| !a.ui.alignment_guides),
        ("ui.interfaceSize", json!({"percent": 150}), |a| a.ui.interface_size.percent() == Some(150)),
        ("ui.theme", json!({"value": "Dark"}), |a| a.ui.theme == crate::theme::Appearance::Dark),
        ("file.options", json!({"initials": "VK"}), |a| a.session.initials == "VK"),
        // #8812: File › Options › Advanced › Numerals.
        ("view.numeral", json!({"value": "hindi"}), |a| a.session.view.numeral == wordcraft_layout::NumeralMode::Hindi),
    ];
    for (n, (command, params, check)) in rows.into_iter().enumerate() {
        let dir = store_dir(&format!("row{n}"));
        let mut a = app().with_settings(open(&dir));
        a.run(command, params).unwrap();
        assert!(matches!(a.flush_prefs(), Some(Ok(()))), "{command} saves");
        let b = app().with_settings(open(&dir));
        assert!(check(&b), "{command} survives a restart");
        let _ = std::fs::remove_dir_all(&dir);
    }
    let mut a = app();
    for junk in [json!({"value": "no"}), json!({"value": 0}), json!({"value": null})] {
        assert!(a.run("ui.alignmentGuides", junk).is_err());
    }
    assert!(a.ui.alignment_guides, "a rejected value keeps the setting");
}

#[test]
fn explicitly_saved_macros_survive_restart_and_keep_named_bindings() {
    let mut first = app();
    let steps = vec![("text.insert".to_string(), json!({"text": "Saved"}))];
    first.session.macros.insert("Reusable".into(), steps.clone());
    first.save_macro("Reusable").unwrap();
    first.session.macros.insert("Second".into(), steps);
    first.save_macro("Second").unwrap();
    first.pin_macro("Reusable").unwrap();
    first.pin_macro("Second").unwrap();
    let command = crate::app::macro_command("Reusable");
    first.session.keymap_mut().insert(command.key(), vec!["Mod+Alt+M".into()]);

    let saved = serde_json::to_vec(&first.prefs()).unwrap();
    let mut reopened = app();
    reopened.apply_prefs(serde_json::from_slice(&saved).unwrap());
    assert!(!reopened.session.macros.contains_key("Reusable"), "saved content is kept outside the transient session map");
    assert_eq!(reopened.ui.macro_qat, ["Reusable", "Second"], "pinned macro order survives restart");
    assert_eq!(reopened.session.keymap().get(&command.key()).unwrap(), ["Mod+Alt+M"]);
    assert!(
        reopened.execute("tools.macros", json!({})).unwrap().get("Reusable").is_none(),
        "saved content is not exposed in the transient automation list"
    );

    reopened
        .execute("tools.macros", json!({"define": {"name": "Reusable", "steps": [{"command": "text.insert", "params": {"text": "Shadow"}}]}}))
        .unwrap();
    assert_eq!(reopened.session.macros.get("Reusable").unwrap()[0].1, json!({"text": "Shadow"}));
    assert!(
        reopened.execute("tools.macros", json!({"runSaved": "Reusable"})).is_err(),
        "automation does not list or invoke saved content by default"
    );
    reopened.run("tools.macros", json!({"runSaved": "Reusable"})).unwrap();
    assert_eq!(reopened.session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Saved");
    reopened.execute("tools.macros", json!({"delete": "Reusable"})).unwrap();
    assert!(reopened.ui.saved_macros.contains_key("Reusable"), "transient deletion leaves the saved definition intact");

    assert!(reopened.delete_macro("Reusable"));
    assert!(!reopened.ui.saved_macros.contains_key("Reusable"));
    assert_eq!(reopened.ui.macro_qat, ["Second"]);
    assert!(reopened.session.keymap().get(&command.key()).is_none());
}

#[test]
fn saved_macros_refuse_password_parameters() {
    let mut a = app();
    a.session.macros.insert("Secret".into(), vec![("file.encrypt".into(), json!({"options": [{"password": "private"}]}))]);
    assert!(a.save_macro("Secret").is_err());
    assert!(!a.ui.saved_macros.contains_key("Secret"));
}

/// #4368: a saved empty user name stays empty; one of only spaces keeps the default.
#[test]
fn a_blank_user_name_survives_a_restart() {
    let mut first = app();
    first.session.author.clear();
    let saved = serde_json::to_vec(&first.prefs()).unwrap();
    let mut second = app();
    assert!(!second.session.author.is_empty());
    second.apply_prefs(serde_json::from_slice(&saved).unwrap());
    assert_eq!(second.session.author, "");
    let default = app().session.author;
    let mut third = app();
    third.apply_prefs(serde_json::from_str(r#"{"author": "   "}"#).unwrap());
    assert_eq!(third.session.author, default);
}

/// #2068: the recent fonts keep their limits on push and on load.
#[test]
fn recently_used_fonts_refuse_overlong_names_and_huge_lists() {
    let long = "N".repeat(MAX_FONT_NAME_BYTES + 1);
    let mut list = vec!["Arial".to_string()];
    push_recent_font(&mut list, &long);
    push_recent_font(&mut list, &"M".repeat(MAX_FONT_NAME_BYTES));
    assert_eq!(list.len(), 2, "an overlong name is refused, the longest allowed is kept");
    let mut saved: Vec<String> = vec![long.clone(), "x".repeat(4 << 20)];
    saved.extend((0..200_000).map(|i| format!("Family {i}")));
    let raw = json!({ "recentFonts": saved }).to_string();
    let (ui, _) = legacy_ui_json(raw.as_bytes()).unwrap();
    assert_eq!(ui.font_picker.recent.len(), MAX_RECENT_FONTS);
    assert_eq!(ui.font_picker.recent.first().map(String::as_str), Some("Family 0"));
    let mut b = app();
    let mut prefs = Prefs::default();
    prefs.font_picker.recent = vec![long, " Arial ".into(), "ARIAL".into()];
    b.apply_prefs(prefs);
    assert_eq!(b.ui.font_picker.recent, ["Arial"]);
}

/// #115: the old dark-mode switch migrates to Light/Dark when applied.
#[test]
fn interface_theme_migrates_and_survives_a_restart() {
    use crate::theme::Appearance;
    for (saved, want) in [(r#"{"dark": false}"#, Appearance::Light), (r#"{"dark": true}"#, Appearance::Dark), ("{}", Appearance::System)] {
        let mut a = app();
        a.apply_prefs(legacy_ui_json(saved.as_bytes()).unwrap().0);
        assert_eq!(a.ui.theme, want, "{saved}");
    }
    let mut a = app();
    a.run("ui.theme", json!({"value": "System"})).unwrap();
    let saved = serde_json::to_string(&a.prefs()).unwrap();
    assert!(saved.contains(r#""theme":"system""#) && !saved.contains(r#""dark":"#), "{saved}");
}

/// #822: a `ui.json` from before saved `interfaceSize` on top of the display scale; it becomes
/// absolute once the first frame says the display's scale.
#[test]
fn interface_size_from_before_822_migrates() {
    // The migration runs in `frame_input` (what eframe's `raw_input_hook` asks for before each
    // frame), which reads the display's scale the previous pass reported: two frames.
    let frame = |a: &mut WordApp, native: f32| {
        let ctx = crate::test_harness::context();
        a.ctx = Some(ctx.clone());
        for _ in 0..2 {
            let mut input = egui::RawInput::default();
            input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(native);
            craft::ui::shell::embed::before_input(&ctx, |out| a.frame_input(out));
            ctx.run_ui(input, |ui| a.logic(ui.ctx())).drop_without_applying_deltas();
        }
    };
    for (json, native, want) in [
        (r#"{"interfaceSize": 100}"#, 2.0, None),
        (r#"{"interfaceSize": 125}"#, 2.0, Some(250)),
        (r#"{"interfaceSize": 80}"#, 0.5, Some(50)),
        (r#"{"interfaceSize": 150, "uiScale": 90}"#, 2.0, Some(90)),
    ] {
        let mut a = app();
        a.apply_prefs(legacy_ui_json(json.as_bytes()).unwrap().0);
        frame(&mut a, native);
        assert_eq!(a.ui.interface_size.percent(), want, "{json} on a {native}× display");
        assert!(!serde_json::to_string(&a.prefs()).unwrap().contains("interfaceSize"), "{json}");
    }
}

/// #2716: taking documents off the recent list is final and goes to the store at once.
#[test]
fn recent_list_edits_are_final_and_persist() {
    let dir = store_dir("recent");
    let mut a = app().with_settings(open(&dir));
    a.ui.recent = vec!["/tmp/alpha.docx".into(), "/tmp/beta.docx".into()];
    a.session.path = Some(std::path::PathBuf::from("/tmp/beta.docx"));
    let r = a.run("ui.recentRemove", json!({"path": "/tmp/beta.docx"})).unwrap();
    assert_eq!((r["removed"].clone(), r["saved"].clone()), (json!(1), json!(true)));
    assert_eq!(a.ui.recent, ["/tmp/alpha.docx".to_string()], "the open document stays off the list");
    assert!(a.run("ui.recentRemove", json!({"path": "/tmp/gamma.docx"})).is_err());
    for junk in [json!({}), json!({"path": 7}), json!({"path": null})] {
        assert!(a.run("ui.recentRemove", junk).is_err());
    }
    let b = app().with_settings(open(&dir));
    assert_eq!(b.ui.recent, ["/tmp/alpha.docx".to_string()], "the removal is in the store");
    let r = a.run("ui.recentClear", json!({})).unwrap();
    assert_eq!(r["removed"], 1);
    let c = app().with_settings(open(&dir));
    assert!(c.ui.recent.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// #8189: recent paths inside the user's home directory are stored as `~/...` and resolved on load.
#[test]
fn recent_paths_inside_home_contract_and_expand() {
    use std::path::Path;

    let home = Path::new("/home/alice");
    let inside = home.join("Docs").join("test.docx");
    let contracted = super::contract_recent_path_with(&inside.to_string_lossy(), Some(home));
    assert_eq!(contracted, "~/Docs/test.docx");
    assert_eq!(super::expand_recent_path_with(&contracted, Some(home)), inside.to_string_lossy());

    // Paths outside home, with `..`, and the home directory itself stay unchanged.
    assert_eq!(super::contract_recent_path_with("/tmp/outside.docx", Some(home)), "/tmp/outside.docx");
    assert_eq!(super::contract_recent_path_with("/home/alice/../etc/passwd", Some(home)), "/home/alice/../etc/passwd");
    assert_eq!(super::contract_recent_path_with(&home.to_string_lossy(), Some(home)), home.to_string_lossy());
    if cfg!(not(windows)) {
        let literal_backslash = "/home/alice/Docs/a\\b.docx";
        assert_eq!(super::contract_recent_path_with(literal_backslash, Some(home)), literal_backslash);
        assert_eq!(super::expand_recent_path_with("~/Docs/a\\b.docx", Some(home)), literal_backslash);
        // Case-sensitive on Unix.
        assert_eq!(super::contract_recent_path_with("/home/Alice/Docs/test.docx", Some(home)), "/home/Alice/Docs/test.docx");
    } else {
        let win_home = Path::new(r"C:\Users\Alice");
        assert_eq!(super::contract_recent_path_with(r"c:\users\alice\Docs\test.docx", Some(win_home)), "~/Docs/test.docx");
        assert_eq!(super::expand_recent_path_with("~/Docs/C:notes.docx", Some(win_home)), "~/Docs/C:notes.docx");
    }
    assert_eq!(super::expand_recent_path_with("~/Docs/../outside.docx", Some(home)), "~/Docs/../outside.docx");
    assert_eq!(super::expand_recent_path_with("/tmp/outside.docx", Some(home)), "/tmp/outside.docx");
    assert_eq!(super::expand_recent_path_with("~/Docs/test.docx", None), "~/Docs/test.docx");

    // Round-trip through WordApp::prefs / apply_prefs using the process home directory.
    let real_home = super::home_dir();
    if let Some(real_home) = real_home {
        let doc = real_home.join("WordCraftSyncTest").join("notes.docx");
        let doc_str = doc.to_string_lossy().into_owned();
        let mut a = app();
        a.ui.recent = vec![doc_str.clone(), "/tmp/outside.docx".into()];
        let saved = a.prefs();
        assert_eq!(saved.recent, vec!["~/WordCraftSyncTest/notes.docx".to_string(), "/tmp/outside.docx".to_string()]);

        let mut loaded = saved;
        loaded.recent.push(doc_str.clone());
        a.apply_prefs(loaded);
        assert_eq!(a.ui.recent, vec![doc_str, "/tmp/outside.docx".to_string()]);
        assert!(a.run("ui.recentRemove", json!({"path": "~/WordCraftSyncTest/notes.docx"})).is_ok());
        assert_eq!(a.ui.recent, vec!["/tmp/outside.docx".to_string()]);
    }
}

/// Two WordCraft processes start on one profile whose recent list holds two documents in the home
/// folder. One opens a third; the other then takes a document off its list, which saves at once
/// (#2716) and merges the third into the file. That process's next save keeps the third, and its
/// list shows it once, with the full path, as it shows the documents it loaded (#8189).
#[test]
fn removing_a_recent_document_keeps_the_one_another_process_opened() {
    let dir = store_dir("recent-two-processes");
    let ctx = crate::test_harness::context();
    let home = super::home_dir().unwrap_or_else(std::env::temp_dir);
    let [kept, removed, opened] =
        ["kept.docx", "removed.docx", "opened.docx"].map(|f| home.join("WordCraftMergeTest").join(f).to_string_lossy().into_owned());
    let mut earlier = app().with_settings(open(&dir));
    earlier.ui.recent = vec![kept.clone(), removed.clone()];
    assert!(matches!(earlier.flush_prefs(), Some(Ok(()))));
    let (mut first, mut second) = (app().with_settings(open_now(&dir)), app().with_settings(open_now(&dir)));
    first.ui.recent.insert(0, opened.clone());
    first.save_prefs_step(&ctx);
    second.run("ui.recentRemove", json!({"path": removed})).unwrap();
    second.save_prefs_step(&ctx);
    let saved: Vec<String> = open(&dir).lock().get().recent.iter().map(|p| super::expand_recent_path(p)).collect();
    assert!(saved.contains(&opened) && saved.contains(&kept) && !saved.contains(&removed), "the file keeps the other process's document: {saved:?}");
    assert_eq!(second.ui.recent.iter().filter(|p| **p == opened).count(), 1, "listed once, with its full path: {:?}", second.ui.recent);
    let _ = std::fs::remove_dir_all(&dir);
}

/// #2716: Clear Recent is final at once, also when its save merges in documents that another
/// WordCraft process opened meanwhile: they come off too, so neither this process nor the file lists
/// anything, and the count says how many different documents came off.
#[test]
fn clear_recent_also_takes_off_the_documents_another_process_opened() {
    let dir = store_dir("recent-clear-two-processes");
    let mut earlier = app().with_settings(open(&dir));
    earlier.ui.recent = vec!["/tmp/one.docx".into(), "/tmp/two.docx".into()];
    assert!(matches!(earlier.flush_prefs(), Some(Ok(()))));
    let (mut first, mut second) = (app().with_settings(open(&dir)), app().with_settings(open(&dir)));
    // The first process opens two documents and saves; the second opened one of them too, not saved yet.
    first.ui.recent.insert(0, "/tmp/opened.docx".into());
    first.ui.recent.insert(0, "/tmp/shared.docx".into());
    assert!(matches!(first.flush_prefs(), Some(Ok(()))));
    second.ui.recent.insert(0, "/tmp/shared.docx".into());
    let r = second.run("ui.recentClear", json!({})).unwrap();
    let in_file = open(&dir).lock().get().recent.clone();
    assert!(second.ui.recent.is_empty() && in_file.is_empty(), "nothing is left here or in the file: {:?}, {in_file:?}", second.ui.recent);
    let status = second.status.as_ref().map(|s| s.text.clone()).unwrap_or_default();
    assert!(r["removed"] == 4 && status.contains('4'), "four different documents came off: {r}, {status:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Puts an entry of `tag`'s own in each list that a save merges entry by entry, except the font list's two.
fn add_entries(a: &mut WordApp, tag: &str, command: &str) {
    let colour = tag.repeat(6);
    crate::dialogs_insert::remember_symbol(a, tag, "");
    crate::colors::push_recent(&mut a.ui.recent_colors, &colour);
    a.ui.caption_labels.push(format!("Label {tag}"));
    crate::bullet_library::add(&mut a.ui.bullet_library, &crate::dialogs_bullet::DefineBulletForm::plain(tag));
    let ac = &mut a.session.prefs.autocorrect;
    ac.entries.push((format!("{tag}{tag}"), tag.to_string()));
    for list in [&mut ac.removed, &mut ac.exceptions, &mut ac.exceptions_removed, &mut ac.initial_caps_exceptions] {
        list.push(format!("{tag}x"));
    }
    a.session.ribbon.new_tab(Some(&format!("Tab {tag}")), None).unwrap();
    let reg = a.session.registry.clone();
    a.session.ribbon.qat_add(&reg, command, None).unwrap();
    a.session.view.draw.pens.push(wordcraft_engine::cmd::draw::custom_pen(&json!({"color": colour})).unwrap());
}

/// Each list that a save merges entry by entry, except the recent documents, by name, with its entries as text.
fn entry_lists(p: &Prefs) -> Vec<(&'static str, Vec<String>)> {
    let ac = &p.editing.autocorrect;
    vec![
        ("recentSymbols", p.recent_symbols.iter().map(|s| s.ch.clone()).collect()),
        ("recentColors", p.recent_colors.clone()),
        ("fontPicker.recent", p.font_picker.recent.clone()),
        ("fontPicker.favorites", p.font_picker.favorites.clone()),
        ("captionLabels", p.caption_labels.clone()),
        ("bulletLibrary", crate::bullet_library::shown(&p.bullet_library).into_iter().map(|d| d.ch).collect()),
        ("autocorrect.entries", ac.entries.iter().map(|(from, _)| from.clone()).collect()),
        ("autocorrect.removed", ac.removed.clone()),
        ("autocorrect.exceptions", ac.exceptions.clone()),
        ("autocorrect.exceptionsRemoved", ac.exceptions_removed.clone()),
        ("autocorrect.initialCapsExceptions", ac.initial_caps_exceptions.clone()),
        ("ribbon.tabs", p.ribbon.tabs.iter().map(|t| t.name.clone()).collect()),
        ("ribbon.qat", p.ribbon.qat.clone().unwrap_or_default()),
        ("inkPens", p.ink_pens.iter().map(|pen| pen.color.hex()).collect()),
    ]
}

/// Two WordCraft processes on one profile, both started before either changed a list: the later
/// one's save merges the earlier one's entries into the file, and its next save keeps them, so both
/// processes' entries stay in every list that merges entry by entry, and the later process shows the
/// earlier one's.
#[test]
fn lists_keep_the_entries_another_process_added() {
    let dir = store_dir("lists-two-processes");
    let ctx = crate::test_harness::context();
    let (mut first, mut second) = (app().with_settings(open_now(&dir)), app().with_settings(open_now(&dir)));
    let parked = second.session.document_id();
    second.session.add_document(wordcraft_doc::Document::new());
    add_entries(&mut first, "A", "format.bold");
    // The font list merges as a whole, so only one process stars and uses a font.
    push_recent_font(&mut first.ui.font_picker.recent, "Font A");
    first.ui.font_picker.favorites.push("Font A".into());
    let firsts = entry_lists(&first.prefs());
    first.save_prefs_step(&ctx);
    assert_eq!(entry_lists(open(&dir).lock().get()), firsts, "the earlier process saved its entries");
    add_entries(&mut second, "B", "format.italic");
    let seconds = entry_lists(&second.prefs());
    // The later process's save merges the earlier one's entries; its next frame saves again.
    second.save_prefs_step(&ctx);
    second.save_prefs_step(&ctx);
    let (in_file, shown) = (entry_lists(open(&dir).lock().get()), entry_lists(&second.prefs()));
    for (((list, a), (_, b)), ((_, kept), (_, shows))) in firsts.iter().zip(&seconds).zip(in_file.iter().zip(&shown)) {
        assert!(a.iter().chain(b).all(|e| kept.contains(e)), "{list}: both processes' entries stay in the file: {kept:?}");
        assert!(a.iter().all(|e| shows.contains(e)), "{list}: the later process shows the earlier one's entries: {shows:?}");
    }
    // A view parked before the merge must not write its old pen gallery back (#11710).
    let merged = second.prefs().ink_pens;
    second.session.switch_document(parked).unwrap();
    second.save_prefs_step(&ctx);
    assert_eq!(second.prefs().ink_pens, merged);
    assert_eq!(open(&dir).lock().get().ink_pens, merged);
    let _ = std::fs::remove_dir_all(&dir);
}

/// #11245: two processes share a full Bullet Library. One defines a new bullet, which drops the last one;
/// the other then defines that last one again. Its save keeps both, and drops the oldest of the rest.
#[test]
fn a_bullet_defined_again_survives_another_process_dropping_it() {
    let dir = store_dir("bullets-full");
    let ctx = crate::test_harness::context();
    let plain = |i: u32| crate::dialogs_bullet::DefineBulletForm::plain(&char::from_u32(0x4E00 + i).unwrap().to_string());
    let chars = |ids: &[u32]| ids.iter().map(|&i| plain(i).ch).collect::<Vec<_>>();
    let library = |p: &Prefs| crate::bullet_library::shown(&p.bullet_library).into_iter().map(|d| d.ch).collect::<Vec<_>>();
    let full = crate::bullet_library::MAX_ENTRIES as u32;
    let mut seed = app().with_settings(open(&dir));
    for i in (0..full).rev() {
        crate::bullet_library::add(&mut seed.ui.bullet_library, &plain(i));
    }
    assert!(matches!(seed.flush_prefs(), Some(Ok(()))));
    let (mut first, mut second) = (app().with_settings(open_now(&dir)), app().with_settings(open_now(&dir)));
    crate::bullet_library::add(&mut first.ui.bullet_library, &plain(full));
    first.save_prefs_step(&ctx);
    crate::bullet_library::add(&mut second.ui.bullet_library, &plain(full - 1));
    second.save_prefs_step(&ctx);
    second.save_prefs_step(&ctx);
    let kept: Vec<u32> = [full - 1, full].into_iter().chain(0..full - 2).collect();
    assert_eq!(library(open(&dir).lock().get()), chars(&kept), "in the file");
    assert_eq!(library(&second.prefs()), chars(&kept), "shown by the later process");
    let _ = std::fs::remove_dir_all(&dir);
}

/// #11245: the Bullet Library is kept across restarts. Saved entries that are no bullet are dropped
/// with their repeats, and the rest of the settings load.
#[test]
fn the_bullet_library_survives_a_restart_and_drops_junk_entries() {
    let dir = store_dir("bullets");
    let mut a = app().with_settings(open(&dir));
    let look = crate::dialogs_bullet::DefineBulletForm {
        bold: true,
        color: "FF0000".into(),
        size: "14".into(),
        ..crate::dialogs_bullet::DefineBulletForm::plain("†")
    };
    crate::bullet_library::add(&mut a.ui.bullet_library, &look);
    assert!(matches!(a.flush_prefs(), Some(Ok(()))));
    assert_eq!(app().with_settings(open(&dir)).ui.bullet_library, a.ui.bullet_library);
    let _ = std::fs::remove_dir_all(&dir);

    let saved = json!({"recentColors": ["112233"], "bulletLibrary": [{"ch": "†"}, {"ch": "†"}, {"ch": "ab"}, {"ch": "\n"}, 7, null, {"ch": "★"}]});
    let (prefs, _) = legacy_ui_json(saved.to_string().as_bytes()).unwrap();
    let kept: Vec<String> = prefs.bullet_library.into_iter().flatten().map(|d| d.ch).collect();
    assert_eq!(kept, ["†", "★"]);
    assert_eq!(prefs.recent_colors, ["112233"]);
    for junk in [json!("oops"), json!([{"ch": "ab"}])] {
        let (prefs, _) = legacy_ui_json(json!({"bulletLibrary": junk}).to_string().as_bytes()).unwrap();
        assert_eq!(prefs.bullet_library, None, "no bullet in it: the built-in library");
    }
}
