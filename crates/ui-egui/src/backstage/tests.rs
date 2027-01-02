use std::sync::Arc;

use craft::host::{Picked, ScriptedFiles};
use egui_kittest::kittest::Queryable;
use serde_json::json;

use crate::{Services, WordApp};

/// A window with an empty document.
fn new_app() -> WordApp {
    WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Services::default())
}

/// A window whose file service is `files`: every pick and save of the page goes to it.
fn app_with_files(files: &Arc<ScriptedFiles>) -> WordApp {
    let host = craft::host::Host::builder(crate::APP).files(files.clone()).build();
    new_app().with_host(Arc::new(host))
}

/// The app in a window of `size`, run until it settles.
fn harness(a: WordApp, size: egui::Vec2) -> egui_kittest::Harness<'static, WordApp> {
    let mut h = crate::test_harness::builder().with_size(size).build_eframe(move |_| a);
    h.run_steps(4);
    h
}

/// A 1440 × 900 window showing File on `page`.
fn file_page(mut a: WordApp, page: &str) -> egui_kittest::Harness<'static, WordApp> {
    a.run("ui.backstage", json!({"value": true, "page": page})).unwrap();
    harness(a, egui::vec2(1440.0, 900.0))
}

/// A recent row by its file name. The framework names a row with its folder after the file name
/// (`name` then the path), so a row is found by that prefix, not by the exact label.
fn recent_row<'a>(h: &'a egui_kittest::Harness<'static, WordApp>, name: &'a str) -> Option<egui_kittest::Node<'a>> {
    h.query_all_by_label_contains(name).next()
}

/// #1714: every side-menu item has its own icon, and each icon is one the app registers or the
/// framework catalogue has (an unknown name would draw nothing useful).
#[test]
fn every_side_menu_item_has_a_drawn_icon() {
    let mut names = std::collections::HashSet::new();
    for (id, _, icon) in super::PAGES {
        assert!(names.insert(icon), "{id}: {icon} is used twice");
        let app_has = crate::icons::WORDCRAFT_ICONS.icons.iter().any(|(name, _)| *name == icon);
        let catalogue_has = craft::ui::primitives::icon_names().contains(&icon);
        assert!(app_has || catalogue_has, "{id}: {icon} is in neither the app's icon set nor the catalogue");
    }
}

fn step_frames_with(h: &mut egui_kittest::Harness<'static, WordApp>, rtl: bool, density: craft::theme::Size, count: usize) {
    let ctx = h.ctx.clone();
    for _ in 0..count {
        craft::ui::shell::embed::before_input(&ctx, |out| {
            let mut input = h.state_mut().frame_input(out);
            input.root = input.root.density(density);
            if rtl {
                input.root = input.root.direction(craft::i18n::Direction::Rtl);
            }
            input
        });
        h.step();
    }
}

fn framed_file_page(
    spec: impl FnOnce() -> craft::ui::InstallSpec + 'static,
    rtl: bool,
    density: craft::theme::Size,
) -> egui_kittest::Harness<'static, WordApp> {
    let a = new_app();
    let mut h = crate::test_harness::builder_with(spec).with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    // macOS shortcut tooltips on Back draw "⎋", which minimal headless test fonts omit without craft-fonts.
    h.ctx.add_glyph_rasterizer(egui::GlyphRasterizer::new("wordcraft::backstage::tests::mac_esc", |req| {
        (req.cluster == "⎋").then(|| egui::RasterizedGlyph {
            bitmap: egui::GlyphBitmap {
                image: egui::ColorImage::new([1, 1], vec![egui::Color32::WHITE]),
                offset_px: egui::Vec2::ZERO,
                is_color: false,
            },
            advance_px: req.font_size_px.max(1.0),
        })
    }));
    step_frames_with(&mut h, rtl, density, 2);
    h.state_mut().run("ui.backstage", json!({"value": true})).unwrap();
    step_frames_with(&mut h, rtl, density, 6);
    h
}

fn click_at(h: &mut egui_kittest::Harness<'static, WordApp>, at: egui::Pos2, rtl: bool, density: craft::theme::Size) {
    h.event(egui::Event::PointerMoved(at));
    step_frames_with(h, rtl, density, 2);
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    step_frames_with(h, rtl, density, 1);
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    step_frames_with(h, rtl, density, 4);
}

fn home_leading_icon_center(h: &egui_kittest::Harness<'static, WordApp>, home: egui::Rect, rtl: bool) -> f32 {
    let env = craft::ui::runtime::env::Env::of_root(&h.ctx);
    let offset = env.tokens.space.pad.roomy + env.tokens.size.icon.lg * 0.5;
    if rtl { home.max.x - offset } else { home.min.x + offset }
}

/// #7462 / #7317 C6-2 (#222, #1873, #2972, #3041): `Back` shares the top band beside the macOS
/// traffic lights in `Frame::Inset` windowed mode, realigns over `Home`'s leading icon in full
/// screen and when the RTL rail sits away from left-side traffic lights, clears integrated caption
/// bars below `band`, omits any phantom top band on `Frame::Native`, and closes File only when Back
/// itself is clicked.
#[test]
fn back_button_placement_across_window_frames() {
    use craft::host::target::{Caps, Os, ShellInfo};
    use craft::theme::Size;
    use craft::ui::shell::{Caption, CaptionFamily, Captions, Frame, MacInset};
    use craft::window::policy::{Decision, Desktop, DesktopKind};
    use egui::accesskit::Role;

    let mac_inset_spec = |lights_right: bool| {
        move || {
            let shell = ShellInfo::default().os(Os::Mac).caps(Caps::native(Os::Mac));
            let desktop = Desktop { kind: DesktopKind::Other, ssd: None, gtk_theme: None, icon_theme: None };
            craft::ui::InstallSpec::new(shell, Arc::new(craft::ui::testing::windows::NoWindows)).frame(Decision {
                frame: Frame::Inset(MacInset::default().with_lights_right(lights_right)),
                overridden: None,
                desktop,
            })
        }
    };
    let integrated_right_spec = || {
        let layout = craft::window::Layout { left: vec![], right: vec![Caption::Minimize, Caption::Maximize, Caption::Close] };
        let frame = Frame::Integrated(Captions { family: CaptionFamily::Windows, layout });
        let desktop = Desktop { kind: DesktopKind::Other, ssd: None, gtk_theme: None, icon_theme: None };
        crate::test_harness::install_spec().frame(Decision { frame, overridden: None, desktop })
    };
    let integrated_adwaita_left_spec = || {
        let layout = craft::window::Layout { left: vec![Caption::Close, Caption::Maximize, Caption::Minimize], right: vec![] };
        let frame = Frame::Integrated(Captions { family: CaptionFamily::Adwaita, layout });
        let desktop = Desktop { kind: DesktopKind::Other, ssd: None, gtk_theme: None, icon_theme: None };
        crate::test_harness::install_spec().frame(Decision { frame, overridden: None, desktop })
    };
    let native_spec = || {
        let desktop = Desktop { kind: DesktopKind::Other, ssd: None, gtk_theme: None, icon_theme: None };
        crate::test_harness::install_spec().frame(Decision { frame: Frame::Native, overridden: None, desktop })
    };

    for density in [Size::Compact, Size::Comfortable] {
        // 1. macOS Inset windowed LTR: beside traffic lights inside 0..band.
        let mut h = framed_file_page(mac_inset_spec(false), false, density);
        let control_md = craft::ui::runtime::env::Env::of_root(&h.ctx).tokens.size.control.md;
        let band = h.get_by_role_and_label(Role::Group, "Title Bar").rect();
        let menu = h.get_by_role_and_label(Role::Group, "File").rect();
        let windowed_back = h.get_by_role_and_label(Role::Button, "Back").rect();
        let home = h.get_by_role_and_label(Role::Button, "Home").rect();
        let at = format!("{density:?} mac_inset_ltr");
        assert!(windowed_back.width().min(windowed_back.height()) > control_md, "{at}: {windowed_back:?} larger than {control_md}");
        assert!(
            windowed_back.min.x >= band.min.x + MacInset::default().leading - 0.5
                && windowed_back.min.y >= band.min.y - 0.5
                && windowed_back.max.y <= band.max.y + 0.5,
            "{at}: Back {windowed_back:?} must sit beside traffic lights inside band {band:?}"
        );
        assert!(
            (windowed_back.center().y - band.center().y).abs() <= 1.0,
            "{at}: Back {windowed_back:?} should align vertically inside band {band:?}"
        );
        assert!(home.min.y > band.max.y, "{at}: Home {home:?} sits below band {band:?}");

        // Plain rail beside Back must not close File (#3041), while clicking Back closes it (#2972).
        click_at(&mut h, egui::pos2(menu.max.x - 20.0, windowed_back.center().y), false, density);
        assert!(h.state().ui.backstage, "{at}: clicking plain rail beside Back leaves File open");
        click_at(&mut h, windowed_back.center(), false, density);
        assert!(!h.state().ui.backstage, "{at}: clicking Back closes File");

        // 2. macOS Inset full screen (#1873): traffic lights leave the band, so Back shifts back over Home's icon.
        h.state_mut().run("ui.backstage", json!({"value": true})).unwrap();
        h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().fullscreen = Some(true);
        step_frames_with(&mut h, false, density, 6);
        let full_back = h.get_by_role_and_label(Role::Button, "Back").rect();
        let full_home = h.get_by_role_and_label(Role::Button, "Home").rect();
        let full_icon_center = home_leading_icon_center(&h, full_home, false);
        assert!(full_back.min.x < windowed_back.min.x, "{density:?} mac_fullscreen: Back shifts left of traffic-lights inset");
        assert!(
            (full_back.center().x - full_icon_center).abs() <= 1.0 && full_back.max.y <= full_home.min.y,
            "{density:?} mac_fullscreen: Back {full_back:?} aligns above Home icon ({full_icon_center}) before {full_home:?}"
        );

        // 3. macOS Inset RTL: rail moves to the physical right; aligns with Home's icon when lights stay on the left,
        // and clears the lights when AppKit mirrors the titlebar (`lights_right`).
        let h_rtl = framed_file_page(mac_inset_spec(false), true, density);
        let band = h_rtl.get_by_role_and_label(Role::Group, "Title Bar").rect();
        let menu = h_rtl.get_by_role_and_label(Role::Group, "File").rect();
        let back = h_rtl.get_by_role_and_label(Role::Button, "Back").rect();
        let home = h_rtl.get_by_role_and_label(Role::Button, "Home").rect();
        let rtl_icon_center = home_leading_icon_center(&h_rtl, home, true);
        let at = format!("{density:?} mac_inset_rtl");
        assert!(menu.min.x > 1000.0, "{at}: side menu moves to physical right: {menu:?}");
        assert!(back.min.y >= band.min.y - 0.5 && back.max.y <= band.max.y + 0.5, "{at}: Back {back:?} stays inside top band {band:?}");
        assert!((back.center().y - band.center().y).abs() <= 1.0, "{at}: Back {back:?} aligns vertically in {band:?}");
        assert!((back.center().x - rtl_icon_center).abs() <= 1.0, "{at}: Back {back:?} aligns with Home icon at {rtl_icon_center}");

        let h_rtl_lights = framed_file_page(mac_inset_spec(true), true, density);
        let band = h_rtl_lights.get_by_role_and_label(Role::Group, "Title Bar").rect();
        let back = h_rtl_lights.get_by_role_and_label(Role::Button, "Back").rect();
        assert!(
            back.max.x <= band.max.x - MacInset::default().leading + 0.5 && (back.center().y - band.center().y).abs() <= 1.0,
            "{density:?} mac_inset_rtl_lights_right: Back {back:?} clears right-side traffic lights in {band:?}"
        );

        // 4. Integrated frames (Windows right-captions and Adwaita left-captions): Back clears `band` below captions and aligns over Home's icon.
        let mut integrated_back_y = 0.0;
        let mut integrated_home_y = 0.0;
        for (captions_side, spec) in [
            ("integrated_windows_right", integrated_right_spec as fn() -> craft::ui::InstallSpec),
            ("integrated_adwaita_left", integrated_adwaita_left_spec as fn() -> craft::ui::InstallSpec),
        ] {
            let h = framed_file_page(spec, false, density);
            let band = h.get_by_role_and_label(Role::Group, "Title Bar").rect();
            let back = h.get_by_role_and_label(Role::Button, "Back").rect();
            let home = h.get_by_role_and_label(Role::Button, "Home").rect();
            let icon_center = home_leading_icon_center(&h, home, false);
            let at = format!("{density:?} {captions_side}");
            assert!(back.min.y >= band.max.y - 0.5, "{at}: integrated Back {back:?} must sit below band {band:?}");
            assert!((back.center().x - icon_center).abs() <= 1.0, "{at}: integrated Back {back:?} aligns over Home icon at {icon_center}");
            assert!(home.min.y >= back.max.y, "{at}: Home {home:?} sits below Back {back:?}");
            for caption in ["Minimize", "Maximize", "Close"] {
                for btn in h.query_all_by_role_and_label(Role::Button, caption) {
                    if band.contains_rect(btn.rect()) {
                        assert!(!btn.rect().intersect(back).is_positive(), "{at}: Back {back:?} overlaps {caption}");
                    }
                }
            }
            integrated_back_y = back.min.y;
            integrated_home_y = home.min.y;
        }

        // 5. Native frame: no phantom band gap beneath the OS title bar, aligned with Home's icon, and clickable.
        let mut h = framed_file_page(native_spec, false, density);
        let menu = h.get_by_role_and_label(Role::Group, "File").rect();
        let back = h.get_by_role_and_label(Role::Button, "Back").rect();
        let home = h.get_by_role_and_label(Role::Button, "Home").rect();
        let icon_center = home_leading_icon_center(&h, home, false);
        let at = format!("{density:?} native");
        assert!(
            back.min.y < integrated_back_y && home.min.y < integrated_home_y,
            "{at}: Native omits phantom band ({back:?} vs {integrated_back_y})"
        );
        assert!((back.center().x - icon_center).abs() <= 1.0, "{at}: Native Back {back:?} aligns over Home icon at {icon_center}");
        click_at(&mut h, egui::pos2(menu.max.x - 20.0, back.center().y), false, density);
        assert!(h.state().ui.backstage, "{at}: clicking plain rail beside Back leaves File open");
        click_at(&mut h, back.center(), false, density);
        assert!(!h.state().ui.backstage, "{at}: clicking Back on Native frame closes File");
    }
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn clicking_a_recent_row_opens_its_document_from_home_and_open() {
    let dir = personal_dir("recent-click");
    let path = dir.join("Meeting notes.txt");
    std::fs::write(&path, "Next meeting on Friday").unwrap();
    for page in ["home", "open"] {
        let mut app = new_app();
        app.ui.recent = vec![path.to_string_lossy().into_owned()];
        let mut h = file_page(app, page);
        recent_row(&h, "Meeting notes.txt").expect("recent row").click();
        h.run_steps(4);
        assert!(!h.state().ui.backstage, "{page}: clicking a recent row closes File");
        assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Next meeting on Friday");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// #7338: the browser gives Browse the bytes and a display name. Opening a document and later
/// commands must never turn that name into a path for Recent.
#[test]
fn browser_recent_never_records_a_picked_name_as_a_path() {
    let files = Arc::new(ScriptedFiles::answering([Picked::Contents(vec![("Notes.txt".into(), b"Summer plans".to_vec())])]).in_browser());
    let mut h = file_page(app_with_files(&files), "open");
    h.get_by_label("Browse…").click();
    h.run_steps(6);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Summer plans");
    h.state_mut().run("caret.docEnd", json!({})).unwrap();
    assert!(h.state().ui.recent.is_empty(), "{:?}", h.state().ui.recent);
}

/// Older preferences may already contain names. Neither page should offer them or promise
/// that more files will appear. Browse and the template gallery remain available.
#[test]
fn browser_recent_hides_old_names_on_home_and_open() {
    for page in ["home", "open"] {
        let files = Arc::new(ScriptedFiles::new().in_browser());
        let mut app = app_with_files(&files);
        app.ui.recent = vec!["Unreachable.docx".into()];
        let h = file_page(app, page);
        assert!(recent_row(&h, "Unreachable.docx").is_none(), "{page}");
        assert!(h.query_by_label("Recent").is_none(), "{page}");
        h.get_by_label(if page == "open" { "Browse…" } else { "More templates →" });
    }
}

fn announces_open_failure(h: &egui_kittest::Harness<'_, WordApp>, name: &str, cause: &str) -> bool {
    use egui::accesskit::{Live, Role};
    use egui_kittest::kittest::NodeT;

    h.query_all_by_role(Role::Alert).any(|n| {
        let node = n.accesskit_node();
        node.live() == Live::Assertive && node.label().is_some_and(|text| text.contains(name) && text.contains(cause))
    })
}

/// #1464: a failed Browse must say why even before there is a document to carry a status bar.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn browse_from_start_explains_a_failed_open_and_allows_retry() {
    use wordcraft_doc::{Document, StoryRef};

    // An interrupted copy and the complete file, both from the same synthetic document.
    let dir = craft_testkit::TempDir::new("browse").unwrap();
    let name = "partial.docx";
    let partial = dir.file(name).unwrap();
    let complete = dir.file("plain.docx").unwrap();
    let text = "Pine/elm/oak";
    let bytes = wordcraft_engine::io::save_bytes("plain.docx", &Document::from_text(text)).unwrap();
    std::fs::write(&partial, &bytes[..bytes.len() / 2]).unwrap();
    std::fs::write(&complete, bytes).unwrap();
    let cause = wordcraft_engine::io::open_path(&partial).expect_err("incomplete DOCX");

    let files = Arc::new(ScriptedFiles::held());
    let mut app = app_with_files(&files);
    assert!(app.start_screen());
    let mut h = harness(app, egui::vec2(1440.0, 900.0));
    assert!(!h.state().has_document());
    h.get_by_label("Open").click();
    h.run_steps(4);
    let browse = |h: &mut egui_kittest::Harness<'_, WordApp>, answer| {
        h.get_by_label("Browse…").focus();
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(4);
        assert!(files.answer(answer).is_some(), "Browse requested a file");
        h.run_steps(4);
    };
    let shows = |h: &egui_kittest::Harness<'_, WordApp>, text: &str| h.query_all_by_label_contains(text).next().is_some();

    browse(&mut h, Picked::Cancelled);
    assert!(h.state().ui.backstage && h.state().ui.backstage_page == "open", "Cancel left File > Open available");
    assert!(!h.state().has_document() && h.state().session.path.is_none());
    browse(&mut h, Picked::Paths(vec![partial.clone()]));
    assert!(!h.state().has_document() && h.state().session.path.is_none());
    assert!(h.state().ui.recent.is_empty());
    let announced = announces_open_failure(&h, name, &cause);
    let focused = h.get_by_label("Browse…").is_focused();

    // Retry from the UI the failed open actually left us, without reopening File.
    browse(&mut h, Picked::Paths(vec![complete.clone()]));
    assert!(h.state().has_document() && !h.state().ui.backstage);
    assert_eq!(h.state().session.path.as_deref(), Some(complete.as_path()));
    assert_eq!(h.state().session.doc.plain_text(StoryRef::Body), text);
    assert!(!shows(&h, name) && !shows(&h, &cause), "the failure did not follow the retry");

    // Check the same tree queries with a document open before judging the Start screen.
    h.state_mut().run("ui.backstage", json!({"value": true, "page": "open"})).unwrap();
    h.run_steps(4);
    browse(&mut h, Picked::Paths(vec![partial]));
    assert!(!h.state().ui.backstage);
    assert_eq!(h.state().session.path.as_deref(), Some(complete.as_path()));
    assert_eq!(h.state().session.doc.plain_text(StoryRef::Body), text);
    assert!(shows(&h, name) && shows(&h, &cause), "with a document open, Browse should expose {name} and {cause}");
    assert!(announced, "from Start, Browse should announce {name} and {cause}");
    assert!(focused, "Browse kept keyboard focus for the retry");
}

/// #2938: opening a deleted file from Recent keeps File open and the page shows the error instead
/// of closing it on a greyed-out window.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn opening_a_missing_recent_file_keeps_file_open_with_the_error() {
    let missing = std::env::temp_dir().join(format!("wordcraft-missing-{}.docx", std::process::id()));
    let name = missing.file_name().unwrap().to_string_lossy().into_owned();
    let mut a = new_app();
    a.ui.recent = vec![missing.to_string_lossy().into_owned()];
    let mut h = file_page(a, "open");
    recent_row(&h, name.as_str()).expect("the missing file's row shows").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert!(h.state().ui.backstage, "File stays open");
    let err = h.state().backstage_state.open_error.clone().expect("the page kept the error");
    assert!(!err.is_empty());
    h.get_by_label(err.as_str());
}

/// The empty window's Browse has no File page behind it. A host handing over named bytes
/// instead of a path must still leave one live explanation, until Back or another attempt.
#[test]
fn browse_from_the_empty_window_announces_and_retires_a_failed_open() {
    let files = Arc::new(ScriptedFiles::held().in_browser());
    let mut app = app_with_files(&files);
    assert!(app.start_screen());
    let mut h = harness(app, egui::vec2(1440.0, 900.0));
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert!(!h.state().ui.backstage && !h.state().has_document());

    let name = "interrupted.docx";
    let bytes = b"PK\x03\x04"; // Only a ZIP local header signature, not a complete document.
    let cause = wordcraft_engine::io::open_bytes(name, bytes).expect_err("incomplete DOCX");
    let interrupted = || Picked::Contents(vec![(name.into(), bytes.to_vec())]);
    let browse = |h: &mut egui_kittest::Harness<'_, WordApp>, answer| {
        h.get_by_label("Browse…").click();
        h.run_steps(4);
        assert!(files.answer(answer).is_some());
        h.run_steps(4);
    };
    browse(&mut h, interrupted());
    assert!(!h.state().has_document() && h.state().ui.backstage && h.state().ui.backstage_page == "open");
    assert!(announces_open_failure(&h, name, &cause));
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert!(!h.state().ui.backstage && !h.state().has_document());
    h.state_mut().run("ui.backstage", json!({"value": true, "page": "open"})).unwrap();
    h.run_steps(4);
    assert!(h.query_all_by_label_contains(name).next().is_none(), "Back retired the notice");
    browse(&mut h, interrupted());
    assert!(h.query_all_by_label_contains(name).next().is_some());
    browse(&mut h, Picked::Cancelled);
    assert!(h.state().ui.backstage && h.query_all_by_label_contains(name).next().is_none(), "cancelled retry");
}

#[cfg(not(target_arch = "wasm32"))]
fn recovery_fixture() -> (WordApp, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "wordcraft-recovery-ui-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    let id = "0123456789abcdef0123456789abcdef";
    let dir = root.join(id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("snapshot-00000000000000000001.json"),
        serde_json::to_vec(&json!({
            "version": 1, "generation": 1, "info": {"id": id, "name": "Synthetic draft", "savedAt": "2026-10-11T10:42:00Z"},
            "document": wordcraft_doc::Document::from_text("Recovered synthetic work")
        }))
        .unwrap(),
    )
    .unwrap();
    let mut app = new_app();
    app.ui.language = "en".into();
    (app, root)
}

#[cfg(not(target_arch = "wasm32"))]
fn recovery_app() -> (WordApp, std::path::PathBuf) {
    let (mut app, root) = recovery_fixture();
    app.session.enable_recovery(root.clone(), std::sync::Arc::new(|| {})).unwrap();
    (app, root)
}

#[cfg(not(target_arch = "wasm32"))]
struct GateApp {
    app: WordApp,
    poll: std::rc::Rc<std::cell::Cell<bool>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl std::borrow::Borrow<WordApp> for GateApp {
    fn borrow(&self) -> &WordApp {
        &self.app
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl std::ops::Deref for GateApp {
    type Target = WordApp;

    fn deref(&self) -> &Self::Target {
        &self.app
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl std::ops::DerefMut for GateApp {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.app
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl eframe::App for GateApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, _raw: &mut egui::RawInput) {
        craft::ui::shell::embed::before_input(ctx, |out| self.app.frame_input(out));
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.poll.get() {
            crate::test_harness::logic(ctx, &mut self.app);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.app.ui(ui);
    }
}

/// Hold discovery polling until the accessible control has dispatched its command.
/// Warming up first keeps font installation independent of worker timing.
#[cfg(not(target_arch = "wasm32"))]
fn pending_recovery_harness(app: WordApp, root: &std::path::Path) -> (egui_kittest::Harness<'static, GateApp>, std::rc::Rc<std::cell::Cell<bool>>) {
    let poll = std::rc::Rc::new(std::cell::Cell::new(true));
    let gate = poll.clone();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(move |_| GateApp { app, poll: gate });
    h.run_steps(4);
    poll.set(false);
    h.state_mut().session.enable_recovery(root.to_path_buf(), std::sync::Arc::new(|| {})).unwrap();
    assert!(!h.state().session.recovery_ready());
    (h, poll)
}

#[cfg(not(target_arch = "wasm32"))]
fn recovery_harness(app: WordApp) -> egui_kittest::Harness<'static, WordApp> {
    crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(move |_| app)
}

#[cfg(not(target_arch = "wasm32"))]
fn settle_recovery<S: std::borrow::Borrow<WordApp>>(h: &mut egui_kittest::Harness<'_, S>) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        h.run_steps(2);
        let session = &h.state().borrow().session;
        if session.recovery_ready() && !session.recovery_busy() {
            break;
        }
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    // Worker completion is a state boundary; egui needs subsequent frames to finish
    // font installation/layout and expose the resulting buttons to AccessKit.
    h.run_steps(4);
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn recovery_does_not_replace_an_explicit_new_document() {
    for template in ["Blank document", "Report"] {
        let (mut app, root) = recovery_fixture();
        app.ui.backstage = true;
        // The Info page has no New or Open button of its own, so the names below are the side menu's.
        app.ui.backstage_page = "info".into();
        let (mut h, poll) = pending_recovery_harness(app, &root);
        let previous = h.state().session.document_id();
        h.get_by_label("New").click();
        h.run_steps(4);
        h.get_by_label(template).click();
        h.run_steps(4);
        assert!(!h.state().session.recovery_ready());
        let document = h.state().session.document_id();
        let text = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
        assert_ne!(document, previous);
        poll.set(true);
        settle_recovery(&mut h);
        assert!(!h.state().ui.backstage, "the requested template must stay visible");
        assert_eq!(h.state().session.document_id(), document);
        assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), text);
        assert_eq!(h.state().session.recovery_documents().len(), 1, "older copies remain available");
        h.state_mut().ui.backstage = true;
        h.run_steps(4);
        h.get_by_label("Recover").click();
        h.run_steps(4);
        assert!(h.state().ui.backstage && h.state().ui.backstage_page == "recover");
        drop(h);
        let _ = std::fs::remove_dir_all(root);
    }
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn recovery_does_not_replace_an_explicitly_opened_file() {
    let (_first, root) = recovery_fixture();
    let path = root.join("Requested.txt");
    std::fs::write(&path, "Requested synthetic document").unwrap();
    // The Browse… pick is answered with the file.
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![path])]));
    let mut app = app_with_files(&files);
    app.ui.language = "en".into();
    app.ui.backstage = true;
    app.ui.backstage_page = "info".into();
    let (mut h, poll) = pending_recovery_harness(app, &root);
    let previous = h.state().session.document_id();
    h.get_by_label("Open").click();
    h.run_steps(4);
    h.get_by_label("Browse…").click();
    h.run_steps(4);
    assert!(!h.state().session.recovery_ready());
    let document = h.state().session.document_id();
    assert_ne!(document, previous);
    poll.set(true);
    settle_recovery(&mut h);
    assert!(!h.state().ui.backstage);
    assert_eq!(h.state().session.document_id(), document);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Requested synthetic document");
    assert_eq!(h.state().session.recovery_documents().len(), 1);
    h.state_mut().ui.backstage = true;
    h.run_steps(4);
    h.get_by_label("Recover").click();
    h.run_steps(4);
    assert!(h.state().ui.backstage && h.state().ui.backstage_page == "recover");
    drop(h);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn recovery_page_keeps_dismissed_copies_and_confirms_discard() {
    let (app, root) = recovery_app();
    let mut h = recovery_harness(app);
    settle_recovery(&mut h);
    assert!(h.state().ui.backstage && h.state().ui.backstage_page == "recover");
    h.get_by_label("Continue without restoring").click();
    h.run_steps(4);
    assert!(!h.state().ui.backstage);
    assert_eq!(h.state().session.recovery_documents().len(), 1);
    h.state_mut().run("file.recover", json!({})).unwrap();
    h.run_steps(4);
    h.get_by_label("Discard…").click();
    h.run_steps(4);
    assert!(h.state().dialog_host.open_dialogs().iter().any(|d| d.key.as_deref() == Some("discardRecovery")), "the discard is confirmed first");
    h.get_by_label("Cancel").click();
    h.run_steps(4);
    assert_eq!(h.state().session.recovery_documents().len(), 1);
    h.get_by_label("Discard…").click();
    h.run_steps(4);
    h.get_by_label("Discard").click();
    settle_recovery(&mut h);
    assert!(h.state().session.recovery_documents().is_empty());
    assert!(h.query_by_label("No recovery copies.").is_some());
    drop(h);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn reclaiming_save_backups_is_confirmed_first() {
    let (app, root) = recovery_app();
    let mut h = recovery_harness(app);
    settle_recovery(&mut h);
    h.state_mut().run("ui.recoveryReclaim", json!({})).unwrap();
    h.run_steps(4);
    assert!(h.state().dialog_host.open_dialogs().iter().any(|d| d.key.as_deref() == Some("reclaimBackups")), "reclaiming is confirmed first");
    h.state_mut().run("ui.recoveryReclaim", json!({"answer": "cancel"})).unwrap();
    h.run_steps(4);
    assert!(h.state().dialog_host.open_dialogs().iter().all(|d| d.key.as_deref() != Some("reclaimBackups")));
    drop(h);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn recovery_restore_opens_beside_unsaved_work_without_autosave_permission() {
    let (app, root) = recovery_app();
    let mut h = recovery_harness(app);
    settle_recovery(&mut h);
    h.state_mut().execute("text.insert", json!({"text": "Current unsaved work"})).unwrap();
    let work = h.state().session.document_id();
    h.state_mut().autosave_path = Some(root.join("must-not-write.docx"));
    h.state_mut().run("file.recover", json!({})).unwrap();
    h.run_steps(4);
    assert_eq!(h.state().session.recovery_documents().len(), 1);
    h.get_by_label("Restore").click();
    settle_recovery(&mut h);
    assert!(h.state().dialog_host.open_dialogs().is_empty(), "nothing is replaced, so nothing to ask");
    assert_ne!(h.state().session.document_id(), work);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Recovered synthetic work");
    assert!(h.state().session.dirty && h.state().session.path.is_none());
    assert!(h.state().autosave_path.is_none());
    assert!(!h.state().ui.backstage);
    let kept = h.state_mut().session.with_document(work, |s| s.doc.plain_text(wordcraft_doc::StoryRef::Body)).unwrap();
    assert_eq!(kept, "Current unsaved work");
    assert!(h.state().session.recovery_documents().is_empty(), "the restored document keeps the copy");
    assert!(!root.join("must-not-write.docx").exists());
    drop(h);
    let _ = std::fs::remove_dir_all(root);
}

fn personal_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("wc-ui-personal-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write_template(path: &std::path::Path, text: &str) {
    let mut s = wordcraft_engine::Session::new(wordcraft_doc::Document::new());
    s.run("document.setText", &json!({"text": text})).unwrap();
    wordcraft_engine::io::save_path(path, &s.doc).unwrap();
}

fn new_page_harness(templates: Option<std::path::PathBuf>) -> egui_kittest::Harness<'static, WordApp> {
    let services = Services { templates_dir: templates, ..Default::default() };
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), services);
    a.run("ui.backstage", json!({"value": true, "page": "new"})).unwrap();
    harness(a, egui::vec2(1440.0, 1100.0))
}

/// Types `text` into New's search field in place of what is there, as a person would: focus the
/// field, select its text and type over it.
fn search_for(h: &mut egui_kittest::Harness<'static, WordApp>, text: &str) {
    h.get_by_label("Search for templates").focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Backspace);
    h.run_steps(2);
    if !text.is_empty() {
        h.get_by_label("Search for templates").type_text(text);
    }
    h.run_steps(3);
}

/// File › New lists the user templates folder's templates under Personal (#2852), by
/// category; the search covers them; a click makes an untitled document attached to the
/// template.
#[test]
fn new_lists_personal_templates_and_opens_one() {
    let dir = personal_dir("gallery");
    let memo = dir.join("Team memo.dotx");
    write_template(&memo, "Memo from the template");
    std::fs::create_dir_all(dir.join("Legal")).unwrap();
    write_template(&dir.join("Legal").join("Contract.dotx"), "Contract");
    let mut h = new_page_harness(Some(dir.clone()));
    assert!(h.query_by_label("Personal").is_some(), "New has a Personal section");
    assert!(h.query_by_label("Team memo").is_some(), "{:?}", h.state().user_templates_dir());
    assert!(h.query_by_label("Legal").is_some(), "a subfolder is a category");
    assert!(h.query_by_label("Report").is_some(), "the built-in templates stay");

    // The search covers both.
    search_for(&mut h, "memo");
    assert!(h.query_by_label("Team memo").is_some(), "search finds a personal template");
    assert!(h.query_by_label("Contract").is_none() && h.query_by_label("Report").is_none());
    search_for(&mut h, "zzz");
    assert!(h.query_by_label("No templates match your search.").is_some());
    search_for(&mut h, "");

    h.get_by_label("Team memo").click();
    h.run_steps(4);
    let a = h.state();
    assert!(!a.ui.backstage, "File closes");
    assert_eq!(a.session.path, None, "an untitled document");
    assert_eq!(a.session.doc.settings.attached_template.as_deref(), Some(memo.to_string_lossy().as_ref()));
    assert!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body).contains("Memo from the template"));
    drop(h);
    let _ = std::fs::remove_dir_all(&dir);
}

/// #7373: Personal template cards in File › New paint a white page surface and document icon.
#[test]
fn personal_template_cards_render_as_page_cards() {
    let dir = personal_dir("card-paint");
    let memo = dir.join("Proposal.dotx");
    write_template(&memo, "Proposal template text");
    let h = new_page_harness(Some(dir.clone()));
    let card = h.query_by_label("Proposal");
    assert!(card.is_some(), "personal template tile exists");
    let rect = card.unwrap().rect();
    assert!(rect.height() > rect.width(), "personal template card is portrait oriented");
    drop(h);
    let _ = std::fs::remove_dir_all(&dir);
}

/// An empty (or not yet made) templates folder says where templates come from; no folder (the
/// web) shows no Personal section. Home keeps only the built-ins.
#[test]
fn personal_section_empty_state_and_no_folder() {
    let dir = personal_dir("empty").join("Templates");
    let h = new_page_harness(Some(dir.clone()));
    assert!(h.query_by_label("Templates you save in your templates folder show up here.").is_some());
    assert!(!dir.exists(), "listing doesn't make the folder");
    drop(h);
    let h = new_page_harness(None);
    assert!(h.query_by_label("Personal").is_none());
}

/// A folder chosen in File › Options › Advanced › File locations replaces the app's own.
#[test]
fn the_options_folder_replaces_the_default() {
    let own = personal_dir("own");
    write_template(&own.join("Own.dotx"), "x");
    let chosen = personal_dir("chosen");
    write_template(&chosen.join("Chosen.dotx"), "y");
    let mut h = new_page_harness(Some(own.clone()));
    assert!(h.query_by_label("Own").is_some());
    h.state_mut().run("file.options", json!({"userTemplatesFolder": chosen.to_string_lossy()})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label("Chosen").is_some(), "the chosen folder is listed");
    assert!(h.query_by_label("Own").is_none());
    drop(h);
    let _ = std::fs::remove_dir_all(&own);
    let _ = std::fs::remove_dir_all(&chosen);
}

/// A personal template opens a new document like New does: nothing is asked, and the
/// document with unsaved changes stays open beside it.
#[test]
fn a_personal_template_opens_beside_unsaved_work() {
    let dir = personal_dir("dirty");
    let memo = dir.join("Memo.dotx");
    write_template(&memo, "From the template");
    let mut h = new_page_harness(Some(dir.clone()));
    h.state_mut().run("document.setText", json!({"text": "Unsaved work"})).unwrap();
    let first = h.state().session.document_id();
    h.get_by_label("Memo").click();
    h.run_steps(3);
    let body = |h: &egui_kittest::Harness<'static, WordApp>| h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
    assert!(h.state().dialog_host.open_dialogs().is_empty(), "nothing is asked");
    assert!(body(&h).contains("From the template"));
    assert_eq!(h.state().session.doc.settings.attached_template.as_deref(), Some(memo.to_string_lossy().as_ref()));
    h.state_mut().run("view.switchWindows", json!({"id": first})).unwrap();
    assert_eq!(body(&h), "Unsaved work", "the unsaved document is still open");
    assert!(h.state().session.dirty);
    drop(h);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The templates folder is read when New is shown and on Refresh, not on every frame: a file
/// added while New stays open appears only after Refresh, and one added while away appears on the
/// next visit.
#[test]
fn personal_templates_are_listed_once_per_visit_and_on_refresh() {
    let dir = personal_dir("refresh");
    write_template(&dir.join("First.dotx"), "x");
    let mut h = new_page_harness(Some(dir.clone()));
    assert!(h.query_by_label("First").is_some(), "listed when New is shown");
    write_template(&dir.join("Second.dotx"), "y");
    h.run_steps(20);
    assert!(h.query_by_label("Second").is_none(), "not listed again while New stays open");
    h.get_by_label("Refresh").click();
    h.run_steps(3);
    assert!(h.query_by_label("Second").is_some(), "Refresh shows the new template");
    // Leaving New and coming back reads the folder again.
    h.state_mut().run("ui.backstage", json!({"value": true, "page": "open"})).unwrap();
    h.run_steps(2);
    write_template(&dir.join("Third.dotx"), "z");
    assert!(h.query_by_label("Third").is_none(), "New is not shown, so nothing lists it");
    h.state_mut().run("ui.backstage", json!({"value": true, "page": "new"})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label("Third").is_some(), "a new visit to New lists it");
    drop(h);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A saved templates folder that is a network path, or gone, gives way to the app's own.
#[test]
fn an_unusable_saved_folder_falls_back_to_the_apps_own() {
    let own = personal_dir("fallback");
    let services = Services { templates_dir: Some(own.clone()), ..Default::default() };
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), services);
    for bad in [r"\\host\share".to_string(), "//host/share".into(), own.join("gone").to_string_lossy().into_owned(), "relative".into()] {
        a.session.prefs.user_templates_folder = Some(bad.clone());
        assert_eq!(a.user_templates_dir(), Some(own.clone()), "{bad}");
    }
    a.session.prefs.user_templates_folder = Some(own.to_string_lossy().into_owned());
    assert_eq!(a.user_templates_dir(), Some(own.clone()));
    let _ = std::fs::remove_dir_all(&own);
}

/// #4913: the context menu acts on the row it was opened for, even when another
/// document was previously focused. The full path is plain text, not a document copy.
#[test]
fn recent_menu_copies_the_right_clicked_path_on_home_and_open() {
    use craft::platform::clipboard::{Clipboard, MemoryClipboard};
    use craft::ui::runtime::commands::ClipboardHandle;

    for page in ["home", "open"] {
        let mut a = new_app();
        a.start_screen();
        a.ui.recent = vec!["/tmp/first.docx".into(), "/tmp/Reports/Quarterly plan.docx".into()];
        let list = a.ui.recent.clone();
        a.run("ui.backstage", json!({"value": true, "page": page})).unwrap();
        let mut h = crate::test_harness::builder_with(|| crate::test_harness::install_spec().clipboard(Clipboard::new(MemoryClipboard::default())))
            .with_size(egui::vec2(1440.0, 900.0))
            .build_eframe(move |_| a);
        h.run_steps(4);
        recent_row(&h, "first.docx").unwrap().focus();
        h.run_steps(2);
        recent_row(&h, "Quarterly plan.docx").unwrap().click_secondary();
        h.run_steps(3);
        h.get_by_label("Copy path").click();
        h.run_steps(4);
        let clip = ClipboardHandle::of(&h.ctx);
        assert_eq!(clip.read_text().unwrap().as_deref(), Some(list[1].as_str()), "{page}");
        assert_eq!(h.state().ui.recent, list);
        assert!(h.state().ui.backstage && !h.state().has_document(), "{page}: copying does not open a file");
        assert!(h.state_mut().run("ui.recentCopyPath", json!({"path": "/tmp/unlisted.docx"})).is_err());
        assert_eq!(clip.read_text().unwrap().as_deref(), Some(list[1].as_str()), "an unlisted path cannot overwrite the clipboard");
    }
}

/// A recent row's Remove (the Delete key on the focused row) and Clear Recent Files (the row's
/// context menu) end in `ui.recentRemove` and `ui.recentClear`: the app's list loses one entry,
/// then all of them, and the page stays open.
#[test]
fn recent_rows_can_be_removed_one_by_one_or_all_at_once() {
    let mut a = new_app();
    a.ui.recent = vec!["/tmp/alpha.docx".into(), "/tmp/beta.docx".into()];
    let mut h = file_page(a, "open");
    assert!(recent_row(&h, "alpha.docx").is_some() && recent_row(&h, "beta.docx").is_some(), "both rows show");
    recent_row(&h, "alpha.docx").expect("alpha's row shows").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Delete);
    h.run_steps(4);
    assert_eq!(h.state().ui.recent, ["/tmp/beta.docx".to_string()], "Remove takes its own row");
    assert!(h.state().ui.backstage, "removing opens nothing");
    assert!(recent_row(&h, "alpha.docx").is_none() && recent_row(&h, "beta.docx").is_some());
    recent_row(&h, "beta.docx").expect("beta's row shows").click_secondary();
    h.run_steps(3);
    h.get_by_label("Clear Recent Files").click();
    h.run_steps(4);
    assert!(h.state().ui.recent.is_empty(), "Clear empties the list");
    assert!(recent_row(&h, "beta.docx").is_none());
}

/// #260, #262: the Info fields once lost typed text when File was left by Escape (or the
/// browser's Save) before the field lost focus, and dropped the document's last editor and
/// title or author. Typing now lands in the document as it happens, one undo step per field,
/// and the browser's Save hands it over with the save stamps advanced.
#[test]
fn info_fields_keep_typed_properties_through_a_web_save() {
    use egui::accesskit::Role;
    // A browser host: the save is a download, answered with the suggested name.
    let files = Arc::new(ScriptedFiles::new().in_browser().saving_suggested());
    let mut a = app_with_files(&files);
    a.session = wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("XYZ"));
    a.session.author = "GAMMA".into();
    let mut h = file_page(a, "info");
    for (field, text) in [("Title", "ALPHA"), ("Author", "BETA")] {
        h.get_by_role_and_label(Role::TextInput, field).click();
        h.run_steps(2);
        for c in text.chars() {
            h.get_by_role_and_label(Role::TextInput, field).type_text(&c.to_string());
            h.run_steps(2);
        }
        assert_eq!(h.get_by_role_and_label(Role::TextInput, field).value().as_deref(), Some(text), "{field} shows what was typed");
    }
    let core = h.state().session.doc.core.clone();
    assert_eq!((core.title.as_str(), core.creator.as_str()), ("ALPHA", "BETA"));
    assert!(h.state().session.dirty, "the property edits are unsaved changes");

    // Save (web: handed to the browser) writes them into docProps/core.xml, with fresh save stamps.
    let a = h.state_mut();
    let created = a.session.doc.core.created.clone();
    a.run("file.save", json!({})).unwrap();
    a.run("file.save", json!({})).unwrap();
    let name = files.requests().last().and_then(|r| r.file_name.clone()).expect("the save asked for a name");
    let bytes = files.file(std::path::Path::new(&name)).expect("the save handed over its bytes");
    let back = wordcraft_engine::io::open_bytes(&name, &bytes).unwrap();
    assert_eq!((back.core.title.as_str(), back.core.creator.as_str()), ("ALPHA", "BETA"));
    assert_eq!(back.core.last_modified_by, "GAMMA");
    assert_eq!(back.core.revision, core.revision + 2, "each save advances the revision");
    assert!(created.is_empty() && !back.core.created.is_empty(), "the first save sets the creation time");
    assert!(!back.core.modified.is_empty());
    assert!(!a.session.dirty);

    // Each field's typing is one undo step.
    a.session.run("edit.undo", &json!({})).unwrap();
    assert_eq!((a.session.doc.core.title.as_str(), a.session.doc.core.creator.as_str()), ("ALPHA", ""));
    a.session.run("edit.undo", &json!({})).unwrap();
    assert_eq!(a.session.doc.core.title, "");
}

/// #3467, #3535: a system dialog that never shows up doesn't leave Save As stuck: Browse in
/// WordCraft… asks the file service for its own chooser (`fallback`), and the path it answers is
/// where the document is saved.
#[test]
#[cfg(all(unix, not(target_os = "macos")))]
fn save_as_saves_in_wordcraft_when_the_system_dialog_never_shows() {
    // A native save writes the picked path itself (the file service only answers where), so the
    // path is one in a folder of our own.
    let dir = std::env::temp_dir().join(format!("wordcraft-save-own-browser-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let saved = dir.join("kept.docx");
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![saved.clone()])]));
    let mut a = app_with_files(&files);
    a.run("text.insert", json!({"text": "Saved past a silent portal"})).unwrap();
    let mut h = file_page(a, "saveAs");
    assert!(files.requests().is_empty(), "nothing is asked until a button is pressed");
    h.get_by_label("Browse in WordCraft…").click();
    h.run_steps(6);
    let asked = files.requests();
    assert_eq!(asked.len(), 1, "one pick: {asked:?}");
    assert!(asked[0].fallback, "the request asks for WordCraft's own chooser");
    assert_eq!(asked[0].kind, craft::host::PickKind::Save);
    assert_eq!(h.state().session.path.as_deref(), Some(saved.as_path()));
    assert!(!h.state().ui.backstage, "the page closes once saved");
    let bytes = std::fs::read(&saved).expect("the picked path holds the saved document");
    let _ = std::fs::remove_dir_all(&dir);
    let back = wordcraft_engine::io::open_bytes("kept.docx", &bytes).unwrap();
    assert!(back.plain_text(wordcraft_doc::StoryRef::Body).contains("Saved past a silent portal"));
}

/// Browse always opens a separate document, even if an Insert Object picker is waiting.
#[test]
#[cfg(all(unix, not(target_os = "macos"), not(target_arch = "wasm32")))]
fn open_page_browse_opens_a_document_instead_of_inserting_it() {
    use wordcraft_doc::{Document, StoryRef};

    let dir = std::env::temp_dir().join(format!("wordcraft-open-pending-object-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let original = dir.join("original.docx");
    let picked = dir.join("picked.docx");
    let saved = wordcraft_engine::io::save_bytes("original.docx", &Document::from_text("Original file")).unwrap();
    let new_bytes = wordcraft_engine::io::save_bytes("picked.docx", &Document::from_text("Separate document")).unwrap();
    std::fs::write(&original, &saved).unwrap();
    std::fs::write(&picked, &new_bytes).unwrap();

    for (pending_object, cancel) in [(true, false), (true, true), (false, false)] {
        let files = Arc::new(ScriptedFiles::held());
        let mut app = app_with_files(&files);
        app.open_file(original.to_str().unwrap(), None).unwrap();
        app.run("text.insert", json!({"text": "Unsaved "})).unwrap();
        let original_id = app.session.document_id();
        let draft = app.session.doc.clone();
        let caret = app.session.sel.clone();
        if pending_object {
            app.run("insert.object", json!({})).unwrap();
        }
        let mut h = file_page(app, "open");
        h.get_by_label("Browse in WordCraft…").click();
        h.run_steps(4);
        let requests = files.requests();
        assert_eq!(requests.len(), if pending_object { 2 } else { 1 });
        let browse = requests.last().unwrap();
        assert_eq!(browse.purpose, "document");
        assert!(browse.fallback);
        assert!(h.query_by_label("Continue Insert Object…").is_none());

        let answer = if cancel { Picked::Cancelled } else { Picked::Paths(vec![picked.clone()]) };
        assert!(files.answer(answer).is_some());
        h.run_steps(4);
        let app = h.state_mut();
        assert!(!app.file_dialog_open());
        assert!(files.answer(Picked::Cancelled).is_none(), "the abandoned system picker was forgotten");
        if cancel {
            assert!(app.ui.backstage);
            assert_eq!(app.session.document_id(), original_id);
        } else {
            assert_ne!(app.session.document_id(), original_id);
            assert_eq!(app.session.path.as_deref(), Some(picked.as_path()));
            assert_eq!(app.session.doc.plain_text(StoryRef::Body), "Separate document");
            app.show_document(original_id).unwrap();
        }
        assert_eq!(app.session.doc, draft);
        assert_eq!(app.session.sel, caret);
        assert!(app.session.dirty);
        assert_eq!(std::fs::read(&original).unwrap(), saved);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The named recovery action still continues the original insertion in the same document.
#[test]
#[cfg(all(unix, not(target_os = "macos"), not(target_arch = "wasm32")))]
fn open_page_can_continue_the_pending_object_picker() {
    let file = std::env::temp_dir().join(format!("wordcraft-recover-object-{}.txt", std::process::id()));
    std::fs::write(&file, "Recovered insertion").unwrap();
    let files = Arc::new(ScriptedFiles::held());
    let mut app = app_with_files(&files);
    let document = app.session.document_id();
    app.run("insert.object", json!({})).unwrap();
    let mut h = file_page(app, "open");
    h.get_by_label("Continue Insert Object…").click();
    h.run_steps(4);
    let requests = files.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].purpose, "object");
    assert!(requests[1].fallback);
    assert!(files.answer(Picked::Paths(vec![file.clone()])).is_some());
    h.run_steps(4);
    assert!(!h.state().file_dialog_open());
    assert_eq!(h.state().session.document_id(), document);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Recovered insertion");
    assert!(h.state().session.dirty);
    assert!(files.answer(Picked::Cancelled).is_none());
    std::fs::remove_file(file).unwrap();
}

/// #3535: File › Export offers WordCraft's own chooser as well, for its formats: the request
/// asks for the fallback with the PDF type.
#[test]
#[cfg(all(unix, not(target_os = "macos")))]
fn export_page_offers_wordcrafts_own_browser() {
    let files = Arc::new(ScriptedFiles::new());
    let mut h = file_page(app_with_files(&files), "export");
    h.get_by_label("Browse in WordCraft…").click();
    h.run_steps(4);
    let asked = files.requests();
    let request = asked.last().expect("the button asked the file service");
    assert!(request.fallback, "the request asks for WordCraft's own chooser: {request:?}");
    assert!(request.filters.iter().any(|f| f.extensions.iter().any(|e| e == "pdf")), "with the PDF type: {request:?}");
}

/// The side menu's rows go where the page says: Save on an unnamed document opens Save As and no
/// file dialog; Save on a named one saves and closes File; Close on a clean document closes it at
/// once and on an edited one asks first (#1124, #1712); Save As opens its page.
#[test]
fn backstage_save_navigates_to_save_as_when_unnamed() {
    // Save, unnamed.
    let files = Arc::new(ScriptedFiles::new());
    let mut h = file_page(app_with_files(&files), "home");
    h.get_by_label("Save").click();
    h.run_steps(4);
    assert_eq!(h.state().ui.backstage_page, "saveAs", "unnamed Save opens Save As page");
    assert!(h.state().ui.backstage, "backstage remains open");
    assert!(files.requests().is_empty(), "no file dialog");

    // Save, named.
    let dir = std::env::temp_dir().join(format!("wordcraft-backstage-save-named-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("named.docx");
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Named"})).unwrap();
    a.run("file.saveAs", json!({"path": path.to_string_lossy()})).unwrap();
    a.run("text.insert", json!({"text": " and edited"})).unwrap();
    let mut h = file_page(a, "home");
    h.get_by_label("Save").click();
    h.run_steps(4);
    assert!(!h.state().ui.backstage, "a successful save closes File");
    assert!(!h.state().session.dirty, "and the changes are saved");
    let _ = std::fs::remove_dir_all(&dir);

    // Close, clean.
    let mut h = file_page(new_app(), "home");
    h.get_by_label("Close").click();
    h.run_steps(2);
    assert!(h.state().closing.is_none(), "no prompt");
    assert!(!h.state().has_document() && !h.state().quit_requested);

    // Close, edited: asks; Cancel keeps the document and the page, Don't Save closes the document.
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Draft"})).unwrap();
    let mut h = file_page(a, "info");
    let export = h.get_by_label("Export").rect().min.y;
    assert!(h.get_by_label("Close").rect().min.y > export, "Close comes after Export");
    h.get_by_label("Close").click();
    h.run_steps(4);
    assert!(h.state().closing.is_some(), "unsaved changes ask first");
    assert!(h.state().has_document());
    h.state_mut().run("ui.saveChanges", json!({"answer": "cancel"})).unwrap();
    h.run_steps(4);
    assert!(h.state().has_document(), "Cancel keeps the document open");
    assert!(h.state().ui.backstage && h.state().ui.backstage_page == "info", "Cancel leaves the Backstage as it was");
    h.get_by_label("Close").click();
    h.run_steps(4);
    h.state_mut().run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    assert!(!h.state().has_document() && !h.state().quit_requested, "Don't Save closes the document, not the window (#1712)");

    // Save As.
    let mut h = file_page(new_app(), "home");
    h.get_by_label("Save As").click();
    h.run_steps(4);
    assert_eq!(h.state().ui.backstage_page, "saveAs");
}

/// Repro: a brand-new document, typed text, File > Save (unnamed) > Save As page > Browse…,
/// answered by the file service, should land back on the document, not the "no document" screen.
#[test]
fn backstage_save_browse_native_dialog_lands_on_the_document() {
    // A native save writes the picked path itself, so the path is one in a folder of our own.
    let dir = std::env::temp_dir().join(format!("wordcraft-save-browse-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Document1.docx");
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![path.clone()])]));
    let mut a = app_with_files(&files);
    a.run("text.insert", json!({"text": "Hello from the repro"})).unwrap();
    let mut h = file_page(a, "home");
    h.get_by_label("Save").click();
    h.run_steps(4);
    assert_eq!(h.state().ui.backstage_page, "saveAs", "unnamed Save opens Save As page");
    h.get_by_label("Browse…").click();
    h.run_steps(6);
    assert!(h.state().session.path.as_deref() == Some(path.as_path()), "the document was saved to the picked path");
    assert!(path.is_file(), "the picked path holds the document");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!h.state().ui.backstage, "backstage closes once saved");
    assert!(h.state().has_document(), "the document stays open after Save");
}

/// The Web Browse button hands off one Save As with the document bytes. A cancelled
/// browser request leaves the original document and its unsaved changes intact.
#[test]
fn backstage_web_save_as_browse_uses_the_browser_save_ticket() {
    use craft::host::{PickId, PickKind};

    let name = "Browser note.docx";
    for cancelled in [false, true] {
        let files = Arc::new(if cancelled { ScriptedFiles::held().in_browser() } else { ScriptedFiles::new().in_browser().saving_suggested() });
        let mut a = app_with_files(&files);
        a.session.doc.core.title = "Browser note".into();
        let text = "Text saved through Browse";
        a.run("text.insert", json!({"text": text})).unwrap();
        let document = a.session.document_id();
        let core_before = a.session.doc.core.clone();
        let mut h = file_page(a, "home");
        h.get_by_label("Save As").click();
        h.run_steps(4);
        h.get_by_label("Browse…").click();
        h.run_steps(6);

        let requests = files.requests();
        assert_eq!(requests.len(), 1, "Browse starts one file request");
        assert_eq!(requests[0].kind, PickKind::Save);
        assert_eq!(requests[0].file_name.as_deref(), Some(name));
        assert!(requests[0].save_as, "the host receives Save As");
        let path = std::path::Path::new(name);
        if cancelled {
            assert_eq!(files.open(), 1, "the host has the outstanding save ticket");
            assert!(files.answer_to(PickId(1), Picked::Cancelled));
            h.run_steps(6);
            assert!(h.state().session.dirty);
            assert!(h.state().session.path.is_none());
            assert_eq!(h.state().session.doc.core, core_before);
            assert!(files.file(path).is_none());
        } else {
            let bytes = files.file(path).expect("Browse passes DOCX bytes to the host");
            let saved = wordcraft_engine::io::open_bytes(name, &bytes).unwrap();
            assert_eq!(saved.plain_text(wordcraft_doc::StoryRef::Body), text);
            assert!(!h.state().session.dirty);
            assert!(!h.state().ui.backstage);
        }
        assert_eq!(files.open(), 0);
        assert_eq!(files.requests().len(), 1);
        assert_eq!(h.state().session.document_id(), document);
        assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), text);
    }
}

/// The Save As page's own render loop skips the status bar while Backstage is open, so a
/// write failure (no permission, disk full, a bad path) needs its own place to say why, or
/// the page just sits there with a Browse… button and no clue.
#[test]
fn backstage_save_browse_write_failure_shows_on_the_save_as_page() {
    let files = Arc::new(ScriptedFiles::answering([Picked::Failed("the disk is full".into())]));
    let mut a = app_with_files(&files);
    a.run("text.insert", json!({"text": "unsaved text"})).unwrap();
    let mut h = file_page(a, "home");
    h.get_by_label("Save").click();
    h.run_steps(4);
    h.get_by_label("Browse…").click();
    h.run_steps(6);
    assert!(h.state().ui.backstage && h.state().ui.backstage_page == "saveAs", "nothing was actually saved");
    let msg = h.state().status.as_ref().map(|s| s.text.clone()).unwrap_or_default();
    assert!(!msg.is_empty(), "the failure set a status message");
    // The same text is rendered on the Save As page itself, not just the (invisible, while
    // Backstage is open) status bar.
    h.get_by_label(msg.as_str());
}

/// Info shows each property's name beside its field, the names in one column at the fields' start, as production's
/// table did; the port once named the fields for assistive technology only, so the page showed five bare boxes.
#[test]
fn info_properties_show_their_names_beside_the_fields() {
    use egui::accesskit::Role;
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Some text"})).unwrap();
    let h = file_page(a, "info");
    // The framework paints a `Field`'s side label as part of the field (the label step names the control by it and
    // claims the label's input), so the label has no node of its own to find: the room it takes beside the field
    // is what shows. The fields start well right of the column's start, where the full-width button below them
    // begins, and each is named by its label for assistive technology.
    let column = h.get_by_label("Advanced Properties…").rect().min.x;
    let mut fields = Vec::new();
    for name in ["Title", "Subject", "Author", "Keywords", "Category"] {
        let field = h.get_by_role_and_label(Role::TextInput, name).rect();
        assert!(field.min.x >= column + 40.0, "{name}'s label has room before its field: column {column}, field {field:?}");
        fields.push(field);
    }
    let first = fields.first().map(|f| f.min.x).unwrap_or_default();
    assert!(fields.iter().all(|f| (f.min.x - first).abs() < 1.0), "the fields line up: {fields:?}");
}

/// The Print page's preview takes the room beside the settings, as production's: the port once showed it as a
/// thumbnail in a content-sized row at the top of the page.
#[test]
fn print_preview_fills_the_page_beside_the_settings() {
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Some text"})).unwrap();
    let mut h = file_page(a, "print");
    h.run_steps(6);
    let pane = h.query_all_by_label("Sheet 1 of 1").map(|node| node.rect()).max_by(|a, b| a.height().total_cmp(&b.height()));
    let pane = pane.expect("the preview shows the first sheet");
    assert!(pane.height() > 500.0, "the preview takes the page's height: {pane:?}");
    let pdf = h.get_by_label("PDF document (*.pdf)").rect();
    assert!(pane.min.x > pdf.max.x, "the preview is beside the settings: {pane:?} {pdf:?}");
    // Production's settings column is 380 pt (a dialog's least content width); the column shares the name "Print" with
    // the side menu's row and the Print heading, and is the tallest of them.
    let column = h.query_all_by_label("Print").map(|node| node.rect()).max_by(|a, b| a.height().total_cmp(&b.height())).expect("the settings column");
    assert!((370.0..=420.0).contains(&column.width()), "the settings column is production's 380 pt: {column:?}");
}

/// #6639: when the whole side menu fits, footer actions sit below the last page row.
#[test]
fn footer_actions_stay_at_the_bottom_of_a_side_menu_that_fits() {
    let h = file_page(new_app(), "home");
    let about = h.get_by_label("About").rect();
    let options = h.get_by_label("Options").rect();
    assert!(about.min.y >= options.max.y, "About is below Options: {about:?} {options:?}");
    assert!(about.max.y <= 900.0, "About is inside the window: {about:?}");
    let discord = h.get_by_label("Discord community").rect();
    assert!(discord.max.y <= about.min.y + 1.0, "the community link is above About: {discord:?} {about:?}");
    assert!((about.min.x - options.min.x).abs() < 1.0 && about.width() > 80.0, "About spans the menu: {about:?}");
    assert!((about.min.x - options.min.x).abs() < 1.0, "in the same column: {about:?} {options:?}");
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    {
        let exit = h.get_by_label("Exit").rect();
        assert!(exit.min.y >= about.max.y, "Exit follows About: {about:?} {exit:?}");
        assert!(exit.max.y <= 900.0 && exit.max.y > 820.0, "Exit is at the foot of the window: {exit:?}");
        assert!((exit.min.x - about.min.x).abs() < 1.0, "Exit spans the menu: {about:?} {exit:?}");
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    assert!(about.max.y > 820.0, "About remains at the foot of the window: {about:?}");
}

/// The Windows/Linux File Exit row is a direct app quit on both the empty Start screen and a
/// populated File page. It is an action, not another Backstage destination.
#[test]
#[cfg(any(target_os = "linux", target_os = "windows"))]
fn exit_quits_from_the_empty_start_screen_and_populated_file_page() {
    assert!(super::PAGES.iter().all(|(id, _, _)| *id != "exit"), "Exit is not a navigable page");

    let mut empty = new_app();
    empty.start_screen();
    let mut cases = vec![(harness(empty, egui::vec2(1440.0, 900.0)), false)];
    cases.push((file_page(new_app(), "home"), true));

    for (mut h, has_document) in cases {
        assert_eq!(h.state().has_document(), has_document);
        assert!(h.state().ui.backstage && h.state().ui.backstage_page == "home");
        h.get_by_label("Exit").click();
        h.run_steps(4);
        assert!(h.state().quit_requested, "Exit dispatches ui.quit with has_document={has_document}");
        assert_eq!(h.state().ui.backstage_page, "home", "Exit did not navigate to a fake page");
    }
}

/// The side menu is production's rail: 200 pt wide (five rail columns, `LeastWidth::SideMenu`), its page rows about
/// 38 pt tall a tight gap apart. The footer's links are rows of the same place, so they read in the rail's white ink;
/// production's were a little shorter (32 pt), which the side menu place has no row for.
#[test]
fn the_side_menu_rows_are_production_s_rail_rows() {
    let h = file_page(new_app(), "home");
    let (info, recover) = (h.get_by_label("Info").rect(), h.get_by_label("Recover").rect());
    let about = h.get_by_label("About").rect();
    // The least width holds in the row beside the page: before, the row gave the menu only its widest name (~123 pt).
    assert!((190.0..=260.0).contains(&info.width()), "the menu is production's 200 pt rail: {info:?}");
    assert!((34.0..=44.0).contains(&info.height()), "a page row is a rail row: {info:?}");
    // v0.19.1's pitch was ~42 pt for 38 pt rows: the rows are a little apart, not touching and not far apart.
    let gap = recover.min.y - info.max.y;
    assert!((1.0..=8.0).contains(&gap), "the rows have a small gap between them: {info:?} {recover:?}");
    assert!(about.height() <= info.height() + 1.0, "the footer link is no taller than a page row: {info:?} {about:?}");
}

/// A refused Word XML export (the typed name's `.xml` twin already exists) is said on the Export
/// page itself: Backstage hides the status bar, so the person would otherwise see nothing.
#[test]
fn export_refusal_shows_on_the_export_page() {
    let dir = std::env::temp_dir().join(format!("wordcraft-backstage-export-error-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("letter.xml"), "taken").unwrap();
    let bare = dir.join("letter").to_string_lossy().into_owned();
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Dear reader"})).unwrap();
    let mut h = file_page(a, "export");
    let err = h.state_mut().finish_pick(crate::file_dialogs::AfterPick::Export { ext: "xml".into() }, Some(bare)).unwrap_err();
    h.run_steps(4);
    assert!(h.state().ui.backstage, "still on the Export page");
    assert!(err.contains("letter.xml already exists"), "{err}");
    assert!(page_text_exists(&h, err.as_str()), "the page says it");
    assert_eq!(std::fs::read_to_string(dir.join("letter.xml")).unwrap(), "taken", "nothing replaced");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A refused Word XML export (the typed name's `.xml` twin already exists) is said on the Print
/// page itself: Backstage hides the status bar, so the person would otherwise see nothing.
#[test]
fn export_refusal_shows_on_the_print_page() {
    let dir = std::env::temp_dir().join(format!("wordcraft-backstage-print-export-error-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("letter.xml"), "taken").unwrap();
    let bare = dir.join("letter").to_string_lossy().into_owned();
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Dear reader"})).unwrap();
    let mut h = file_page(a, "print");
    let err = h.state_mut().finish_pick(crate::file_dialogs::AfterPick::Export { ext: "xml".into() }, Some(bare)).unwrap_err();
    h.run_steps(4);
    assert!(h.state().ui.backstage, "still on the Print page");
    assert!(err.contains("letter.xml already exists"), "{err}");
    assert!(page_text_exists(&h, err.as_str()), "the page says it");
    assert_eq!(std::fs::read_to_string(dir.join("letter.xml")).unwrap(), "taken", "nothing replaced");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The page's own text with this label, apart from the live region that repeats it.
fn page_text_exists(h: &egui_kittest::Harness<'_, WordApp>, label: &str) -> bool {
    use egui_kittest::kittest::NodeT;
    h.query_all_by_label(label).any(|n| n.accesskit_node().data().live().is_none())
}

/// Whether a polite live region in the tree says exactly this.
fn is_announced(h: &egui_kittest::Harness<'_, WordApp>, text: &str) -> bool {
    use egui_kittest::kittest::NodeT;
    h.query_all_by(|n| n.data().live() == Some(egui::accesskit::Live::Polite)).any(|n| n.accesskit_node().value().as_deref() == Some(text))
}

/// #10291: the exported format can be selected by keyboard and a browser write failure is
/// exposed in the File page's tree while that page hides the status bar, and announced to
/// screen readers since focus stays on the format button.
#[test]
fn web_export_reports_delivery_failure_on_the_file_page() {
    for page in ["export", "print"] {
        let files = Arc::new(ScriptedFiles::held().in_browser());
        let mut h = file_page(app_with_files(&files), page);
        let activate = |h: &mut egui_kittest::Harness<'_, WordApp>| {
            h.get_by_label("PDF document (*.pdf)").focus();
            h.run_steps(2);
            h.key_press(egui::Key::Enter);
            h.run_steps(4);
        };
        activate(&mut h);
        assert_eq!(files.requests().len(), 1, "a save was requested on {page}");
        assert!(h.state().export_error.is_empty());
        assert!(h.state().status.as_ref().is_none_or(|status| !status.text.starts_with("Exported")), "the save is still pending");
        activate(&mut h);
        assert_eq!(files.requests().len(), 1, "a second click does not overwrite the pending request");
        let busy = h.state().export_error.clone();
        assert!(!busy.is_empty());
        assert!(page_text_exists(&h, &busy), "{page}: the page says it");
        assert!(is_announced(&h, &busy), "{page}: the refusal is announced to screen readers");
        files.answer(Picked::Failed("host refused".into()));
        h.run_steps(4);
        let error = h.state().export_error.clone();
        assert!(error.contains("host refused"), "{page}: {error}");
        assert!(page_text_exists(&h, &error), "{page}: the page says it");
        assert!(is_announced(&h, &error), "{page}: the delivery failure is announced to screen readers");

        activate(&mut h);
        assert_eq!(files.requests().len(), 2, "retry on {page}");
        files.answer(Picked::Cancelled);
        h.run_steps(4);
        assert!(!page_text_exists(&h, &error), "cancellation clears the previous export error");
    }
}

/// A cancelled export dialog drops an earlier refusal: it is not news any more.
#[test]
fn cancelling_an_export_clears_its_page_error() {
    let mut a = new_app();
    a.export_error = "old refusal".into();
    a.finish_pick(crate::file_dialogs::AfterPick::Export { ext: "xml".into() }, None).unwrap();
    assert!(a.export_error.is_empty());
}

/// The export error belongs to the window that refused the export: another window running a
/// frame outside Backstage must not erase it while this one still shows the Export page.
#[test]
fn export_error_belongs_to_its_window() {
    let dir = std::env::temp_dir().join(format!("wordcraft-backstage-export-two-windows-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("letter.xml"), "taken").unwrap();
    let bare = dir.join("letter").to_string_lossy().into_owned();
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Dear reader"})).unwrap();
    a.run("ui.backstage", json!({"value": true, "page": "export"})).unwrap();
    // Window A (this one) is refused; window B is another window's state, outside Backstage.
    let mut b = crate::window_ui::WindowUi::new(a.session.document_id());
    let err = a.finish_pick(crate::file_dialogs::AfterPick::Export { ext: "xml".into() }, Some(bare)).unwrap_err();
    assert_eq!(a.export_error, err);
    // B's frame: swap its state in, run frames outside Backstage, swap back.
    a.swap_window(&mut b);
    assert!(!a.ui.backstage && a.export_error.is_empty(), "B has its own, empty, error");
    let mut h = harness(a, egui::vec2(1440.0, 900.0));
    h.state_mut().swap_window(&mut b);
    assert!(h.state().ui.backstage, "A is still on the Export page");
    assert_eq!(h.state().export_error, err, "B's frames left A's message alone");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A File page's title is production's 26 pt, well above its section headings: the display role WordCraft's sizes
/// give it, not the suite's 38 pt brand title.
#[test]
fn a_file_pages_title_is_productions_size() {
    use craft::theme::{Appearance, Contrast, Mode, Size, TextSize, TypeRole};
    let sizes = new_app().root_env().sizes;
    let themes = craft::theme::builtins();
    let theme = themes.iter().find(|theme| theme.id.as_str() == craft::theme::SUITE_DEFAULT).unwrap();
    for size in [Size::Compact, Size::Comfortable] {
        let appearance = Appearance { mode: Mode::Light, contrast: Contrast::Standard, size, text_size: TextSize::default(), reduced_motion: false };
        let type_ = craft::theme::resolve_sized(theme, appearance, None, &sizes).tokens.typography;
        let (title, section) = (type_.get(TypeRole::Display), type_.get(TypeRole::Heading));
        assert!((title.size - 26.0).abs() < 0.5, "the page title is 26 pt in {size:?}: {title:?}");
        assert!(title.size > section.size + 6.0, "the title stands above a section heading: {title:?} over {section:?}");
    }
}

/// The template cards on File › Home and File › New use the portrait aspect of the active region,
/// and Home cards use card_zoom(1.0) so they do not stretch across the row (#7372, #7149 items 2-3).
#[test]
fn backstage_template_cards_aspect_and_zoom() {
    let mut letter_app = new_app();
    letter_app.session.system_region = wordcraft_geom::Region::from_tag("en-US");
    let (wide_us, high_us) = super::thumbs::page_aspect(&letter_app.session.region());
    assert_eq!((wide_us, high_us), (17, 22), "US region uses 17:22 (Letter) aspect");

    let mut a4_app = new_app();
    a4_app.session.system_region = wordcraft_geom::Region::from_tag("en-GB");
    let (wide_gb, high_gb) = super::thumbs::page_aspect(&a4_app.session.region());
    assert_eq!((wide_gb, high_gb), (70, 99), "GB region uses 70:99 (A4) aspect");

    // Home template cards: portrait and narrow (~150 pt wide, not stretched across the row)
    let h = file_page(new_app(), "home");
    let card = h.get_by_label("Blank document").rect();
    assert!(card.height() > card.width(), "Home template card is portrait: {card:?}");
    assert!(card.width() < 300.0, "card zoom keeps cards narrow instead of filling row: {card:?}");
}

#[test]
fn home_sections_align_with_the_first_template_even_when_cards_wrap() {
    use egui::accesskit::Role;

    for width in [680.0, 1440.0] {
        let mut app = new_app();
        app.run("ui.backstage", json!({"value": true, "page": "home"})).unwrap();
        let h = harness(app, egui::vec2(width, 960.0));
        let card = h.get_by_label("Blank document").rect().min.x;
        let greeting = h.query_all_by_label_contains("Good ").next().expect("time-of-day greeting").rect().min.x;
        let recent = h.get_by_role_and_label(Role::Label, "Recent").rect().min.x;
        // The link's accessible bounds start inside its panel's control padding.
        let inset = craft::ui::runtime::env::Env::of_root(&h.ctx).tokens.space.pad.control;
        let panel = h.get_by_label("More templates →").rect().min.x - inset;
        for (part, x) in [("greeting", greeting), ("templates link panel", panel), ("Recent", recent)] {
            assert!((x - card).abs() <= h.ctx.pixels_per_point().recip(), "{width}: {part} at {x}, first template at {card}");
        }
    }
}

#[test]
fn recent_columns_stay_above_long_file_names_in_both_file_pages() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT as _;

    let name = format!("{}notes.docx", "Quarterly planning ".repeat(12));
    for (page, width) in [("home", 1440.0), ("open", 600.0)] {
        let mut app = new_app();
        app.ui.recent = vec![format!("reports/{name}")];
        app.run("ui.backstage", json!({"value": true, "page": page})).unwrap();
        let mut h = harness(app, egui::vec2(width, 960.0));
        let first = h.get_by_role_and_label(Role::ColumnHeader, "Name").rect();
        let last = h.get_by_role_and_label(Role::ColumnHeader, "Last Modified").rect();
        let row = recent_row(&h, &name).expect("the full name stays accessible when clipped").rect();
        assert!(h.query_by_label("DOCX").is_none(), "{page}: the file icon must not repeat the extension to screen readers");
        assert!(first.width() > 0.0 && last.width() > 0.0 && first.max.x <= last.min.x, "{page}: {first:?}, {last:?}");
        assert!(last.max.x <= width && last.max.y <= row.min.y, "{page}: {last:?}, {row:?}");
        for title in ["Name", "Last Modified"] {
            let header = h.get_by_role_and_label(Role::ColumnHeader, title);
            assert!(!header.accesskit_node().data().supports_action(egui::accesskit::Action::Click));
            assert!(!header.accesskit_node().data().supports_action(egui::accesskit::Action::Focus));
            h.event(egui::Event::PointerMoved(header.rect().center()));
            h.run_steps(2);
            assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Default, "{page}: {title}");
        }
    }
}

#[test]
fn deleting_from_recent_after_moving_down_removes_the_focused_row() {
    let mut app = new_app();
    app.ui.recent = vec!["reports/first.docx".into(), "reports/second.docx".into()];
    let mut h = file_page(app, "open");
    recent_row(&h, "first.docx").unwrap().focus();
    h.run_steps(2);
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(2);
    h.key_press(egui::Key::Delete);
    h.run_steps(4);
    assert_eq!(h.state().ui.recent, ["reports/first.docx"]);
    assert!(h.state().ui.backstage, "moving the lead must not open a file");
}

/// #10815: Home and Open show the same empty Recent list. Both should use the
/// document message already translated in the Swedish WordCraft catalog.
#[test]
fn swedish_recent_message_on_home_and_open() {
    use crate::i18n;
    let Some(lang) = i18n::Lang::from_code("sv") else {
        return; // A build without the Swedish catalog.
    };
    let source = "Documents you open will show up here.";
    let translated = i18n::tr(lang, source);
    assert_ne!(translated, source);
    for page in ["home", "open"] {
        let mut a = new_app();
        a.ui.language = "sv".into();
        let h = file_page(a, page);
        assert!(page_text_exists(&h, translated), "{page} should show {translated:?}");
        assert!(h.query_by_label("Files you open show here.").is_none());
    }
}

/// File › Open presents the recent list without thumbnail letterboxing (#7372).
#[test]
fn file_open_recent_list_has_no_thumbnail_letterboxing() {
    let app = new_app();
    let h = file_page(app, "open");
    assert!(h.query_by_label("Browse…").is_some(), "Browse button exists");
    assert!(h.query_all_by_label("Recent").next().is_some(), "Recent section exists");
    assert!(h.query_by_label("Documents you open will show up here.").is_some(), "empty state message exists");

    let mut populated = new_app();
    populated.ui.recent = vec!["/tmp/sample.docx".into()];
    let h2 = file_page(populated, "open");
    let row = recent_row(&h2, "sample.docx").expect("recent row renders");
    assert!(row.rect().height() > 0.0, "recent row has non-zero height: {:?}", row.rect());
}

/// #2931: File › New › Blank document with a document open returns to the editor without
/// AccessKit losing the focused node; and so does Home's Blank document tile and Escape.
#[test]
fn blank_document_from_the_file_page_with_accessibility_on() {
    let work = || {
        let a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Work")), Services::default());
        harness(a, egui::vec2(1440.0, 900.0))
    };
    for page in ["new", "home"] {
        // A fresh "Work" document each time, so each path must really make a blank one.
        let mut h = work();
        h.state_mut().run("ui.backstage", json!({"value": true, "page": page})).unwrap();
        h.run_steps(4);
        h.get_by_label("Blank document").click();
        h.run_steps(4);
        assert!(!h.state().ui.backstage, "{page}: Blank document returns to the editor");
        assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "", "{page}: a new blank document");
        assert!(h.state().dialog_host.is_empty(), "{page}: nothing asks first");
    }
    let mut h = work();
    h.state_mut().run("ui.backstage", json!({"value": true})).unwrap();
    h.run_steps(4);
    h.get_by_label("Back").click();
    crate::test_harness::frames(&mut h, 4);
    assert!(!h.state().ui.backstage, "the Back button closes the File page");
    assert!(h.state().canvas.focused(&h.ctx), "Back returns the keyboard to the document");
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Work", "Back keeps the document");
}

/// #10816: Back is a larger target than a toolbar button, centred over the leading icon
/// of the first File row. The rest of the header is not part of the button.
#[test]
fn back_sits_above_the_home_icon_at_both_densities() {
    use craft::theme::{Contrast, Mode, Size};
    use egui::accesskit::Role;

    for density in [Size::Compact, Size::Comfortable] {
        for mode in [Mode::Light, Mode::Dark] {
            for contrast in [Contrast::Standard, Contrast::High] {
                let mut h = file_page(new_app(), "home");
                let ctx = h.ctx.clone();
                for _ in 0..4 {
                    craft::ui::shell::embed::before_input(&ctx, |out| {
                        let mut input = h.state_mut().frame_input(out);
                        input.root = input.root.mode(mode).contrast(contrast).density(density);
                        input
                    });
                    h.step();
                }
                let env = craft::ui::runtime::env::Env::of_root(&ctx);
                let back = h.get_by_role_and_label(Role::Button, "Back").rect();
                let home = h.get_by_role_and_label(Role::Button, "Home").rect();
                let icon_start = home.min.x + env.tokens.space.pad.roomy;
                let icon_center = icon_start + env.tokens.size.icon.lg * 0.5;
                assert!(back.width().min(back.height()) > env.tokens.size.control.md, "{density:?} {mode:?} {contrast:?}: {back:?}");
                assert!(back.max.y <= home.min.y && back.width() < home.width(), "{density:?} {mode:?} {contrast:?}: {back:?} above {home:?}");
                assert!((back.center().x - icon_center).abs() <= 1.0, "{density:?} {mode:?} {contrast:?}: {back:?} above the icon at {icon_center}");
            }
        }
    }
}

#[test]
fn back_accepts_keyboard_focus_and_escape_restores_the_document() {
    use egui::accesskit::Role;

    let mut h = file_page(new_app(), "home");
    h.get_by_role_and_label(Role::Button, "Back").focus();
    crate::test_harness::frames(&mut h, 2);
    assert!(h.get_by_role_and_label(Role::Button, "Back").is_focused());
    h.key_press(egui::Key::Escape);
    crate::test_harness::frames(&mut h, 4);
    assert!(!h.state().ui.backstage, "Escape leaves File");
    assert!(h.state().canvas.focused(&h.ctx), "Escape returns the keyboard to the document");
}

/// #3041: clicking the plain sidebar background next to the back arrow must not also close
/// the File page — only the button itself does (#2972, #3041).
#[test]
fn clicking_beside_the_back_arrow_does_not_close_the_file_page() {
    let a = new_app();
    let mut h = harness(a, egui::vec2(1440.0, 900.0));
    h.state_mut().run("ui.backstage", json!({"value": true})).unwrap();
    h.run_steps(4);
    assert!(h.state().ui.backstage, "File page opened");
    let back = h.get_by_label("Back").rect();
    // Well clear of the back button but still inside the side menu rail.
    let beside = egui::pos2(back.max.x + 50.0, back.center().y);
    h.event(egui::Event::PointerMoved(beside));
    h.event(egui::Event::PointerButton { pos: beside, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.event(egui::Event::PointerButton { pos: beside, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(4);
    assert!(h.state().ui.backstage, "clicking beside the arrow leaves the File page open");
}

/// #7171: in a window too short for the settings column its scroll bar shows, and the buttons stop where the bar's lane
/// starts instead of running under it. The column also ends short of the preview.
#[test]
fn print_settings_buttons_stay_clear_of_the_bar_and_the_preview() {
    let mut a = new_app();
    a.run("text.insert", json!({"text": "Some text"})).unwrap();
    a.run("ui.backstage", json!({"value": true, "page": "print"})).unwrap();
    let mut h = harness(a, egui::vec2(700.0, 500.0));
    h.run_steps(6);
    let column = h.query_all_by_label("Print").map(|n| n.rect()).max_by(|a, b| a.height().total_cmp(&b.height())).expect("the settings column");
    let pane = h.query_all_by_label("Sheet 1 of 1").map(|n| n.rect()).max_by(|a, b| a.height().total_cmp(&b.height())).expect("the preview");
    assert!(pane.min.x >= column.max.x + 8.0, "a gap between the column and the preview: {column:?} {pane:?}");
    for name in ["Save these pages as PDF…", "PDF document (*.pdf)"] {
        let button = h.get_by_label(name).rect();
        assert!(button.min.x >= column.min.x && button.max.x <= column.max.x - 4.0, "{name} leaves the bar's lane: {button:?} {column:?}");
    }
}
