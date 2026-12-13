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
    let homes = [home.to_path_buf()];
    let inside = home.join("Docs").join("test.docx");
    let contracted = super::contract_recent_path_with(&inside.to_string_lossy(), &homes);
    assert_eq!(contracted, "~/Docs/test.docx");
    assert_eq!(super::expand_recent_path_with(&contracted, &homes), inside.to_string_lossy());

    // Paths outside home, with `..`, and the home directory itself stay unchanged.
    assert_eq!(super::contract_recent_path_with("/tmp/outside.docx", &homes), "/tmp/outside.docx");
    assert_eq!(super::contract_recent_path_with("/home/alice/../etc/passwd", &homes), "/home/alice/../etc/passwd");
    assert_eq!(super::contract_recent_path_with(&home.to_string_lossy(), &homes), home.to_string_lossy());
    if cfg!(not(windows)) {
        let literal_backslash = "/home/alice/Docs/a\\b.docx";
        assert_eq!(super::contract_recent_path_with(literal_backslash, &homes), literal_backslash);
        assert_eq!(super::expand_recent_path_with("~/Docs/a\\b.docx", &homes), literal_backslash);
        // Case-sensitive on Unix.
        assert_eq!(super::contract_recent_path_with("/home/Alice/Docs/test.docx", &homes), "/home/Alice/Docs/test.docx");
    } else {
        let win_homes = [Path::new(r"C:\Users\Alice").to_path_buf()];
        assert_eq!(super::contract_recent_path_with(r"c:\users\alice\Docs\test.docx", &win_homes), "~/Docs/test.docx");
        assert_eq!(super::expand_recent_path_with("~/Docs/C:notes.docx", &win_homes), "~/Docs/C:notes.docx");
    }
    assert_eq!(super::expand_recent_path_with("~/Docs/../outside.docx", &homes), "~/Docs/../outside.docx");
    assert_eq!(super::expand_recent_path_with("/tmp/outside.docx", &homes), "/tmp/outside.docx");
    assert_eq!(super::expand_recent_path_with("~/Docs/test.docx", &[]), "~/Docs/test.docx");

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

/// #8954: the home candidates put the platform's home first (`USERPROFILE` on Windows,
/// `HOME` elsewhere, as the engine's `home_from` does), skip empties, and drop duplicates;
/// `home_dir` is the first candidate, as every single-home reader had it.
#[test]
fn home_candidates_put_the_platform_home_first_and_drop_dupes_and_empties() {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    let os = |s: &str| Some(OsString::from(s));
    let both = super::home_candidates_from(os("/home/u"), os("/profile/u"));
    let expected = if cfg!(windows) { vec![PathBuf::from("/profile/u"), PathBuf::from("/home/u")] } else { vec![PathBuf::from("/home/u")] };
    assert_eq!(both, expected);
    assert_eq!(super::home_candidates_from(os("/same"), os("/same")), [PathBuf::from("/same")]);
    if cfg!(windows) {
        assert_eq!(super::home_candidates_from(os(r"c:\Users\Alice"), os(r"C:\users\alice")), [PathBuf::from(r"C:\users\alice")]);
    }
    assert_eq!(super::home_candidates_from(None, os("/only")), [PathBuf::from("/only")]);
    assert_eq!(super::home_candidates_from(os("/only"), None), [PathBuf::from("/only")]);
    assert_eq!(super::home_candidates_from(Some(OsString::new()), None), Vec::<PathBuf>::new());
    assert_eq!(super::home_candidates_from(None, None), Vec::<PathBuf>::new());
    assert_eq!(super::home_dir(), super::home_candidates().into_iter().next());
    // The network-home guard mirrors the engine's lexical rules: doubled-separator and
    // UNC/device forms count as network, verbatim local-drive forms do not.
    for network in [r"\\server\share", "//server/share", r"\\?\UNC\server\share", r"\??\UNC\server\share"] {
        assert!(super::is_network_home(Path::new(network)), "{network}");
    }
    for local in ["/home/u", r"C:\Users\u", r"\\?\C:\Users\u", r"\??\C:\Users\u"] {
        assert!(!super::is_network_home(Path::new(local)), "{local}");
    }
    // Stat classification: NotFound and known non-files fall through; any other stat
    // error is present (pinned here without needing permission tricks; see also the
    // chmod-based test below where the platform allows it).
    assert!(matches!(super::candidate_outcome(std::fs::metadata("/definitely/missing-wc8954/a.docx")), super::CandidateOutcome::NotFileOrMissing));
    assert!(matches!(super::candidate_outcome(Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))), super::CandidateOutcome::Present));
    assert!(matches!(
        super::candidate_outcome(Err(std::io::Error::new(std::io::ErrorKind::NotFound, "gone"))),
        super::CandidateOutcome::NotFileOrMissing
    ));
}

/// Repeated preference snapshots must not resolve home paths again. A list edit must
/// still get its own saved spelling.
#[test]
fn unchanged_recent_preferences_reuse_the_saved_paths() {
    let home = std::path::PathBuf::from("/home/example");
    let paths = vec![home.join("first.docx").to_string_lossy().into_owned()];
    let mut saved = super::SavedRecentPaths::default();
    assert_eq!(saved.for_save_with(&paths, || vec![home.clone()]), ["~/first.docx"]);
    for _ in 0..2 {
        assert_eq!(saved.for_save_with(&paths, || panic!("unchanged recent snapshot probed homes")), ["~/first.docx"]);
    }
    let paths = vec![home.join("second.docx").to_string_lossy().into_owned()];
    assert_eq!(saved.for_save_with(&paths, || vec![home]), ["~/second.docx"]);
    assert!(saved.for_save_with(&[], Vec::new).is_empty());
}

/// #8954: a `~/...` entry minted under the legacy home (the HOME-first resolution from
/// before #8865) resolves to the file that exists when the current home has none, and
/// contracting that absolute path gives the same `~/...` entry back, so it stays stable
/// and syncable (#8189) instead of silently pointing at the current home forever.
#[test]
fn recent_entries_fall_back_to_the_legacy_home_when_missing_under_the_current_one() {
    let base = store_dir("recent8954");
    let legacy = base.join("legacy-home");
    let current = base.join("current-home");
    std::fs::create_dir_all(legacy.join("Docs")).unwrap();
    std::fs::create_dir_all(&current).unwrap();
    std::fs::write(legacy.join("Docs").join("a.docx"), "legacy").unwrap();
    // Preferred (current) home first, legacy second, as `home_candidates` orders them.
    let homes = vec![current.clone(), legacy.clone()];
    let legacy_doc = legacy.join("Docs").join("a.docx");
    let current_doc = current.join("Docs").join("a.docx");

    // Case A: minted under the legacy home, missing under the current one.
    let minted = super::contract_recent_path_with(&legacy_doc.to_string_lossy(), &homes);
    assert_eq!(minted, "~/Docs/a.docx", "a legacy absolute path contracts to ~/...");
    let expanded = super::expand_recent_path_with(&minted, &homes);
    assert_eq!(expanded, legacy_doc.to_string_lossy(), "case A: the file that exists wins");
    assert_eq!(std::fs::read_to_string(std::path::Path::new(&expanded)).unwrap(), "legacy");
    assert_eq!(super::contract_recent_path_with(&expanded, &homes), "~/Docs/a.docx", "case A: contracting stays stable");

    // A network legacy candidate is never statted and a preferred network home returns
    // its join unstated even though the legacy file exists. On Linux these are candidate
    // strings only (no such host is contacted), which is exactly the point.
    let network_home = std::path::PathBuf::from("//server/share");
    assert_eq!(
        super::expand_recent_path_with("~/Docs/a.docx", &[current.clone(), network_home.clone()]),
        current_doc.to_string_lossy(),
        "network legacy candidate skipped, preferred kept"
    );
    assert_eq!(
        super::expand_recent_path_with("~/Docs/a.docx", &[network_home.clone(), legacy.clone()]),
        network_home.join("Docs").join("a.docx").to_string_lossy(),
        "preferred network home returned unstated"
    );
    // A single candidate has nothing to fall back to: its join is returned unstated.
    assert_eq!(super::expand_recent_path_with("~/Docs/a.docx", std::slice::from_ref(&current)), current_doc.to_string_lossy());
    // Contraction is lexical, so a network home contracts where the platform path syntax
    // can express it; on Unix that is the //host/share spelling (the Windows UNC spellings
    // are exercised by native Windows builds, not here).
    if cfg!(not(windows)) {
        assert_eq!(super::contract_recent_path_with("//server/share/Docs/a.docx", &[network_home]), "~/Docs/a.docx");
    }

    // Neither home holds the file: the preferred home is kept, as before the fallback.
    let missing = current.join("Docs").join("missing.docx");
    assert_eq!(super::expand_recent_path_with("~/Docs/missing.docx", &homes), missing.to_string_lossy());
    assert_eq!(super::contract_recent_path_with(&missing.to_string_lossy(), &homes), "~/Docs/missing.docx");

    // A synced entry resolving under the current home only is unchanged.
    std::fs::create_dir_all(current.join("Docs")).unwrap();
    let only_current = current.join("Docs").join("only-current.docx");
    std::fs::write(&only_current, "current").unwrap();
    assert_eq!(super::expand_recent_path_with("~/Docs/only-current.docx", &homes), only_current.to_string_lossy());

    // A directory at the preferred home is not the document: the legacy regular file wins.
    std::fs::create_dir_all(&current_doc).unwrap();
    assert_eq!(super::expand_recent_path_with("~/Docs/a.docx", &homes), legacy_doc.to_string_lossy(), "a directory does not win");
    std::fs::remove_dir(&current_doc).unwrap();

    // Case B: both homes hold a file of that name. The stored entry cannot say which home
    // minted it, so the preferred home wins: pinned here as the documented ambiguity.
    std::fs::create_dir_all(current.join("Docs")).unwrap();
    std::fs::write(&current_doc, "different").unwrap();
    let expanded_both = super::expand_recent_path_with("~/Docs/a.docx", &homes);
    assert_eq!(expanded_both, current_doc.to_string_lossy(), "case B: preferred home wins");
    assert_eq!(std::fs::read_to_string(std::path::Path::new(&expanded_both)).unwrap(), "different");
    assert_eq!(super::contract_recent_path_with(&current_doc.to_string_lossy(), &homes), "~/Docs/a.docx");

    // Absolute and malformed entries are unchanged with candidates present.
    assert_eq!(super::expand_recent_path_with("/tmp/outside.docx", &homes), "/tmp/outside.docx");
    assert_eq!(super::expand_recent_path_with(&legacy_doc.to_string_lossy(), &homes), legacy_doc.to_string_lossy());
    assert_eq!(super::expand_recent_path_with("~/Docs/../outside.docx", &homes), "~/Docs/../outside.docx");
    assert_eq!(super::contract_recent_path_with("/tmp/outside.docx", &homes), "/tmp/outside.docx");

    // Nested homes (the only way a path is under both): contraction follows candidate order.
    let outer = base.join("outer");
    let inner = outer.join("inner");
    let nested = inner.join("Docs").join("x.docx");
    assert_eq!(super::contract_recent_path_with(&nested.to_string_lossy(), &[inner.clone(), outer.clone()]), "~/Docs/x.docx");
    assert_eq!(super::contract_recent_path_with(&nested.to_string_lossy(), &[outer, inner]), "~/inner/Docs/x.docx");

    let _ = std::fs::remove_dir_all(&base);
}

/// #8954: `fs::metadata` follows symlinks, so a dangling symlink at the preferred home
/// stats as `NotFound` (its target is gone) and the legacy home's regular file wins.
/// The link itself exists under the preferred home; falling back past it is the accepted
/// behaviour, pinned here.
#[cfg(unix)]
#[test]
fn a_dangling_symlink_at_the_preferred_home_falls_back_to_the_legacy_file() {
    let base = store_dir("recent8954link");
    let legacy = base.join("legacy-home");
    let current = base.join("current-home");
    let legacy_doc = legacy.join("Docs").join("a.docx");
    std::fs::create_dir_all(legacy.join("Docs")).unwrap();
    std::fs::write(&legacy_doc, "legacy").unwrap();
    std::fs::create_dir_all(current.join("Docs")).unwrap();
    std::os::unix::fs::symlink("missing-target.docx", current.join("Docs").join("a.docx")).unwrap();
    let homes = vec![current, legacy];
    assert_eq!(super::expand_recent_path_with("~/Docs/a.docx", &homes), legacy_doc.to_string_lossy());
    let _ = std::fs::remove_dir_all(&base);
}

/// #8954: a stat error other than `NotFound` at the preferred home (here: its `Docs`
/// folder loses execute permission, so the file under it cannot be statted) is treated
/// as present — expansion keeps the preferred home and never silently falls back to the
/// legacy file. Where the test runs privileged (root), chmod cannot deny the stat; then
/// the assert is skipped and the behaviour rests on the `candidate_outcome` unit asserts.
#[cfg(unix)]
#[test]
fn a_stat_error_at_the_preferred_home_does_not_fall_back_to_the_legacy_file() {
    use std::os::unix::fs::PermissionsExt;

    let base = store_dir("recent8954perm");
    let legacy = base.join("legacy-home");
    let current = base.join("current-home");
    std::fs::create_dir_all(legacy.join("Docs")).unwrap();
    std::fs::write(legacy.join("Docs").join("a.docx"), "legacy").unwrap();
    let current_doc = current.join("Docs").join("a.docx");
    std::fs::create_dir_all(current.join("Docs")).unwrap();
    std::fs::write(&current_doc, "current").unwrap();
    let homes = vec![current.clone(), legacy];
    std::fs::set_permissions(current.join("Docs"), std::fs::Permissions::from_mode(0o000)).unwrap();
    let permission_denied = matches!(std::fs::metadata(&current_doc), Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied);
    let expanded = super::expand_recent_path_with("~/Docs/a.docx", &homes);
    let _ = std::fs::set_permissions(current.join("Docs"), std::fs::Permissions::from_mode(0o755));
    if permission_denied {
        assert_eq!(expanded, current_doc.to_string_lossy(), "a stat error is present, not missing: no fallback");
    }
    let _ = std::fs::remove_dir_all(&base);
}

/// #8954: removing by a `~/...` argument matches the stored entry by contracted form.
/// Re-expanding the argument at removal time can resolve under a different candidate
/// than at load (here the preferred home gained its own `a.docx` meanwhile), while the
/// contracted form of the stored legacy absolute is the same `~/...` entry.
#[test]
fn a_tilde_removal_matches_the_stored_entry_by_contracted_form() {
    let base = store_dir("recent8954remove");
    let legacy = base.join("legacy-home");
    let current = base.join("current-home");
    std::fs::create_dir_all(legacy.join("Docs")).unwrap();
    std::fs::write(legacy.join("Docs").join("a.docx"), "legacy").unwrap();
    let legacy_doc = legacy.join("Docs").join("a.docx").to_string_lossy().into_owned();
    let homes = vec![current.clone(), legacy];
    // The filesystem changed since load: the preferred home now holds a different a.docx,
    // so re-expansion alone would miss the stored legacy entry.
    std::fs::create_dir_all(current.join("Docs")).unwrap();
    let current_doc = current.join("Docs").join("a.docx");
    std::fs::write(&current_doc, "different").unwrap();
    let current_doc = current_doc.to_string_lossy().into_owned();
    assert_ne!(super::expand_recent_path_with("~/Docs/a.docx", &homes), legacy_doc, "timing divergence staged");
    // Expansion-equal and contracted-form are separate predicates, used in that order.
    let expands =
        |stored: &str, supplied: &str| super::recent_expansion_matches_with(stored, supplied, &super::expand_recent_path_with(supplied, &homes));
    let contracts = |stored: &str, supplied: &str| super::recent_contracted_matches_with(stored, supplied, &homes);
    assert!(!expands(&legacy_doc, "~/Docs/a.docx"), "re-expansion resolves under the preferred home now");
    assert!(contracts(&legacy_doc, "~/Docs/a.docx"), "contracted forms match across candidates");
    assert!(contracts(&legacy_doc, "~/Docs//a.docx"), "redundant separators normalise");
    assert!(expands(&current_doc, "~/Docs/a.docx"), "the current-home entry is expansion-equal");
    assert!(expands("~/Docs/a.docx", "~/Docs/a.docx"), "a stored tilde entry matches itself");
    assert!(expands(&legacy_doc, &legacy_doc), "absolute removal unchanged");
    assert!(!expands(&legacy_doc, &current_doc), "a different absolute does not match");
    assert!(!expands(&legacy_doc, "/tmp/outside.docx"), "an outside absolute does not match");
    assert!(!contracts(&legacy_doc, "~/Docs/other.docx"), "a different document does not match");
    assert!(!contracts(&legacy_doc, "~/Docs/../a.docx"), "a malformed tilde does not match");
    assert!(!contracts(&legacy_doc, &legacy_doc), "contracted fallback is for tilde arguments only");
    // With only the legacy entry listed, the fallback pass removes it.
    let mut recents = vec![legacy_doc.clone()];
    assert_eq!(super::remove_recent_entry_with(&mut recents, "~/Docs/a.docx", &homes), 1);
    assert!(recents.is_empty());
    let _ = std::fs::remove_dir_all(&base);

    // Through the command: a stored tilde entry is removed by a differently-spelled
    // tilde argument (expansion of the argument could never equal the stored tilde form).
    let mut a = app();
    a.ui.recent = vec!["~/Docs/a.docx".into()];
    let r = a.run("ui.recentRemove", json!({"path": "~/Docs//a.docx"})).unwrap();
    assert_eq!(r["removed"], 1);
    assert!(a.ui.recent.is_empty());
}

/// #8954: with both homes' documents on the recent list, a tilde removal takes exactly
/// the expansion-equal (preferred-home) entry and leaves the legacy entry alone; the
/// contracted-form fallback runs only when no expansion-equal entry is listed. (The
/// command harness expands against the real environment's homes, so both-entries staging
/// needs the injected-candidate helper tested here.)
#[test]
fn a_tilde_removal_removes_only_the_expand_equal_entry_when_both_homes_are_listed() {
    let base = store_dir("recent8954both");
    let legacy = base.join("legacy-home");
    let current = base.join("current-home");
    std::fs::create_dir_all(legacy.join("Docs")).unwrap();
    std::fs::create_dir_all(current.join("Docs")).unwrap();
    std::fs::write(legacy.join("Docs").join("a.docx"), "legacy").unwrap();
    std::fs::write(current.join("Docs").join("a.docx"), "current").unwrap();
    let legacy_doc = legacy.join("Docs").join("a.docx").to_string_lossy().into_owned();
    let current_doc = current.join("Docs").join("a.docx").to_string_lossy().into_owned();
    let homes = vec![current, legacy];

    let mut recents = vec![current_doc.clone(), legacy_doc.clone()];
    assert_eq!(super::remove_recent_entry_with(&mut recents, "~/Docs/a.docx", &homes), 1, "one document per removal");
    assert_eq!(recents, std::slice::from_ref(&legacy_doc), "the legacy entry stays");

    // No expansion-equal entry listed: the contracted fallback removes the legacy entry.
    let mut recents = vec![legacy_doc.clone()];
    assert_eq!(super::remove_recent_entry_with(&mut recents, "~/Docs/a.docx", &homes), 1);
    assert!(recents.is_empty());

    // An absolute argument removes only the identical entry, as before.
    let mut recents = vec![current_doc.clone(), legacy_doc.clone()];
    assert_eq!(super::remove_recent_entry_with(&mut recents, &current_doc, &homes), 1);
    assert_eq!(recents, std::slice::from_ref(&legacy_doc));

    // Nothing denotes the supplied path: nothing is removed.
    let mut recents = vec![legacy_doc.clone()];
    assert_eq!(super::remove_recent_entry_with(&mut recents, "~/Docs/other.docx", &homes), 0);
    assert_eq!(super::remove_recent_entry_with(&mut recents, "~/Docs/../a.docx", &homes), 0);
    assert_eq!(recents, [legacy_doc]);
    let _ = std::fs::remove_dir_all(&base);
}

/// #8954: `fs::metadata` follows symlinks, so a preferred-home symlink to a regular file
/// stats as a regular file and wins (as the symlink path) over the legacy file.
#[cfg(unix)]
#[test]
fn a_symlink_to_a_regular_file_at_the_preferred_home_wins_over_the_legacy_file() {
    let base = store_dir("recent8954symlinkfile");
    let legacy = base.join("legacy-home");
    let current = base.join("current-home");
    std::fs::create_dir_all(legacy.join("Docs")).unwrap();
    std::fs::write(legacy.join("Docs").join("a.docx"), "legacy").unwrap();
    std::fs::create_dir_all(current.join("Docs")).unwrap();
    std::fs::write(current.join("Docs").join("real.docx"), "linked").unwrap();
    let link = current.join("Docs").join("a.docx");
    std::os::unix::fs::symlink("real.docx", &link).unwrap();
    let homes = vec![current, legacy];
    let expanded = super::expand_recent_path_with("~/Docs/a.docx", &homes);
    assert_eq!(expanded, link.to_string_lossy(), "the symlink path itself wins");
    assert_eq!(std::fs::read_to_string(std::path::Path::new(&expanded)).unwrap(), "linked");
    let _ = std::fs::remove_dir_all(&base);
}

/// #8954: an inconclusive stat at a later candidate wins nothing — only a regular file
/// there may beat the preferred join. The legacy `Docs` loses execute permission so its
/// `a.docx` cannot be statted (`PermissionDenied`); where the test runs privileged the
/// assert is skipped and the `candidate_outcome` unit asserts pin the classification.
#[cfg(unix)]
#[test]
fn an_inconclusive_stat_at_the_legacy_home_keeps_the_preferred_join() {
    use std::os::unix::fs::PermissionsExt;

    let base = store_dir("recent8954laterperm");
    let legacy = base.join("legacy-home");
    let current = base.join("current-home");
    let legacy_doc = legacy.join("Docs").join("a.docx");
    std::fs::create_dir_all(legacy.join("Docs")).unwrap();
    std::fs::write(&legacy_doc, "legacy").unwrap();
    std::fs::create_dir_all(&current).unwrap();
    let homes = vec![current.clone(), legacy.clone()];
    std::fs::set_permissions(legacy.join("Docs"), std::fs::Permissions::from_mode(0o000)).unwrap();
    let permission_denied = matches!(std::fs::metadata(&legacy_doc), Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied);
    let expanded = super::expand_recent_path_with("~/Docs/a.docx", &homes);
    let _ = std::fs::set_permissions(legacy.join("Docs"), std::fs::Permissions::from_mode(0o755));
    if permission_denied {
        assert_eq!(expanded, current.join("Docs").join("a.docx").to_string_lossy(), "later Present wins nothing");
    }
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_tilde_removal_prefers_the_expanded_components_over_a_contracted_match() {
    let base = store_dir("recent8954components");
    let legacy = base.join("legacy-home");
    let current = base.join("current-home");
    for home in [&current, &legacy] {
        std::fs::create_dir_all(home.join("Docs")).unwrap();
        std::fs::write(home.join("Docs").join("a.docx"), "document").unwrap();
    }
    let preferred = current.join("Docs").join("a.docx").to_string_lossy().into_owned();
    let preferred_dotted = format!("{}/Docs/./a.docx", current.to_string_lossy());
    let preferred_other_spelling = format!("{}/Docs//a.docx", current.to_string_lossy());
    let legacy_dotted = format!("{}/Docs/./a.docx", legacy.to_string_lossy());
    let homes = vec![current, legacy];

    let mut recents = vec![legacy_dotted.clone(), preferred_dotted.clone(), preferred_other_spelling.clone()];
    assert_eq!(super::remove_recent_entry_with(&mut recents, &preferred, &homes), 0, "absolute paths match their exact spelling");
    assert_eq!(super::remove_recent_entry_with(&mut recents, "~/Docs/a.docx", &homes), 1);
    assert_eq!(recents, [legacy_dotted.clone(), preferred_other_spelling]);

    let mut recents = vec![legacy_dotted.clone(), preferred_dotted.clone(), preferred];
    assert_eq!(super::remove_recent_entry_with(&mut recents, "~/Docs/a.docx", &homes), 1);
    assert_eq!(recents, [legacy_dotted, preferred_dotted], "the exact expanded spelling wins over its component match");
    let _ = std::fs::remove_dir_all(&base);
}

/// #8954: if the expanded document is absent from Recent, the contracted fallback
/// removes only the first match. Two legacy homes contain distinct documents.
#[test]
fn a_tilde_removal_fallback_removes_only_the_first_contracted_match() {
    let base = store_dir("recent8954firstmatch");
    let legacy = base.join("legacy-home");
    let older = base.join("older-home");
    let current = base.join("current-home");
    for home in [&current, &legacy, &older] {
        std::fs::create_dir_all(home.join("Docs")).unwrap();
        std::fs::write(home.join("Docs").join("a.docx"), "document").unwrap();
    }
    let spelled = |home: &std::path::Path| format!("{}/Docs/./a.docx", home.to_string_lossy());
    let first = spelled(&legacy);
    let second = spelled(&older);
    let homes = vec![current.clone(), legacy, older];
    // The preferred document exists but is absent from Recent.
    assert_eq!(super::expand_recent_path_with("~/Docs/a.docx", &homes), current.join("Docs").join("a.docx").to_string_lossy());
    assert!(super::recent_contracted_matches_with(&first, "~/Docs/a.docx", &homes));
    assert!(super::recent_contracted_matches_with(&second, "~/Docs/a.docx", &homes));

    let mut recents = vec![first, second.clone()];
    assert_eq!(super::remove_recent_entry_with(&mut recents, "~/Docs/a.docx", &homes), 1, "one document per removal");
    assert_eq!(recents, std::slice::from_ref(&second), "only the first contracted match is gone");
    let _ = std::fs::remove_dir_all(&base);
}

/// #8954: a `.` component in a tilde path normalises away in both directions, while `..`
/// stays rejected. The empty-parts spellings pin against the pre-existing `~/` behaviour:
/// expansion yields the preferred home itself; contraction of a tilde form with no parts
/// left returns the supplied string unchanged.
#[test]
fn a_dot_spelled_tilde_entry_expands_and_contracts_canonically() {
    let base = store_dir("recent8954dot");
    let legacy = base.join("legacy-home");
    let current = base.join("current-home");
    std::fs::create_dir_all(legacy.join("Docs")).unwrap();
    std::fs::create_dir_all(&current).unwrap();
    std::fs::write(legacy.join("Docs").join("a.docx"), "legacy").unwrap();
    let homes = vec![current.clone(), legacy.clone()];
    let legacy_doc = legacy.join("Docs").join("a.docx").to_string_lossy().into_owned();

    assert_eq!(super::expand_recent_path_with("~/Docs/./a.docx", &homes), legacy_doc, "`.` expands canonically (legacy fallback)");
    assert_eq!(super::contract_recent_path_with("~/Docs/./a.docx", &homes), "~/Docs/a.docx", "`.` contracts away");
    assert!(super::recent_contracted_matches_with(&legacy_doc, "~/Docs/./a.docx", &homes));
    assert_eq!(super::expand_recent_path_with("~/Docs/../a.docx", &homes), "~/Docs/../a.docx", "`..` stays rejected");

    // Once the preferred home holds the file, the `./`-spelled tilde argument is
    // expansion-equal to the canonical preferred entry and removes exactly it.
    std::fs::create_dir_all(current.join("Docs")).unwrap();
    let current_doc = current.join("Docs").join("a.docx");
    std::fs::write(&current_doc, "current").unwrap();
    let current_doc = current_doc.to_string_lossy().into_owned();
    assert!(super::recent_expansion_matches_with(&current_doc, "~/Docs/./a.docx", &super::expand_recent_path_with("~/Docs/./a.docx", &homes)));
    let mut recents = vec![current_doc.clone(), legacy_doc.clone()];
    assert_eq!(super::remove_recent_entry_with(&mut recents, "~/Docs/./a.docx", &homes), 1);
    assert_eq!(recents, std::slice::from_ref(&legacy_doc));

    // Empty-parts edges: `~/` expands to the preferred home (unchanged pre-fix behaviour)
    // and `~/.'` now does the same instead of being rejected for its CurDir part;
    // contraction leaves both spellings untouched (no parts to emit).
    assert_eq!(super::expand_recent_path_with("~/", &homes), current.to_string_lossy());
    assert_eq!(super::expand_recent_path_with("~/.", &homes), current.to_string_lossy());
    assert_eq!(super::contract_recent_path_with("~/", &homes), "~/");
    assert_eq!(super::contract_recent_path_with("~/.", &homes), "~/.");
    let _ = std::fs::remove_dir_all(&base);
}

/// #8954: a contraction is kept only when expanding it back lands on the original path.
/// When both homes hold `Docs/a.docx`, the legacy absolute stays absolute (its `~/...`
/// would reload as the preferred home's different file); once the preferred file is gone
/// the legacy absolute contracts (expansion falls back to it), and a preferred absolute
/// whose file was deleted stays absolute (its `~/...` would land on the legacy file).
#[test]
fn contracting_keeps_a_path_absolute_when_expansion_would_land_on_the_other_home() {
    let base = store_dir("recent8954roundtrip");
    let legacy = base.join("legacy-home");
    let current = base.join("current-home");
    std::fs::create_dir_all(legacy.join("Docs")).unwrap();
    std::fs::create_dir_all(current.join("Docs")).unwrap();
    std::fs::write(legacy.join("Docs").join("a.docx"), "legacy").unwrap();
    std::fs::write(current.join("Docs").join("a.docx"), "current").unwrap();
    let legacy_doc = legacy.join("Docs").join("a.docx").to_string_lossy().into_owned();
    let current_doc = current.join("Docs").join("a.docx").to_string_lossy().into_owned();
    let homes = vec![current.clone(), legacy];

    assert_eq!(super::contract_recent_path_with(&legacy_doc, &homes), legacy_doc, "both exist: legacy stays absolute");
    assert_eq!(super::contract_recent_path_with(&current_doc, &homes), "~/Docs/a.docx", "both exist: preferred contracts");

    std::fs::remove_file(&current_doc).unwrap();
    assert_eq!(super::contract_recent_path_with(&legacy_doc, &homes), "~/Docs/a.docx", "preferred missing: legacy contracts via fallback");
    assert_eq!(
        super::contract_recent_path_with(&current_doc, &homes),
        current_doc,
        "preferred deleted: ~/... would land on legacy, so it stays absolute"
    );
    let _ = std::fs::remove_dir_all(&base);
}
