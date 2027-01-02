use std::sync::Arc;

use craft::font_manager::missing::MissingFontsWords;
use craft::host::{Host, PickKind, ScriptedFiles};
use craft::ui::buttons::IconButton;
use craft::ui::contract::{Bind, Props as _, Show as _, tooltip};
use egui::accesskit::Role;
use egui::{Key, vec2};
use egui_kittest::kittest::{By, NodeT, Queryable};
use serde_json::{Value, json};
use wordcraft_engine::Session;

use crate::test_harness::fixed_catalog;
use crate::{Services, WordApp};

fn open_ribbon_font_box(h: &mut egui_kittest::Harness<'static, WordApp>) {
    h.get_by_role_and_label(Role::ComboBox, "Font").click();
    h.run_steps(1);
    h.key_press_modifiers(egui::Modifiers::ALT, Key::ArrowDown);
    h.run_steps(3);
}

fn listed_families(h: &egui_kittest::Harness<'static, WordApp>, box_rect: egui::Rect) -> Vec<(String, f32)> {
    let mut rows: Vec<(String, f32)> = h
        .query_all_by_role(Role::TreeItem)
        .filter(|n| n.rect().min.y >= box_rect.max.y)
        .filter_map(|n| {
            let label = n.accesskit_node().label()?;
            (!label.ends_with('…')).then_some((label, n.rect().min.y))
        })
        .collect();
    rows.sort_by(|a, b| a.1.total_cmp(&b.1));
    rows
}

fn current_font(h: &mut egui_kittest::Harness<'static, WordApp>) -> Option<String> {
    h.state_mut().session.run("format.state", &json!({})).ok()?.get("font").and_then(Value::as_str).map(str::to_owned)
}

/// #7317: the Home ribbon's font box shows "Recently Used Fonts" and "All Fonts" headings only
/// when recent fonts exist, and Arrow-Down skips section headings rather than landing on them.
#[test]
fn font_list_sections_skip_their_headings() {
    let catalog = fixed_catalog();

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Sample")), Services::default());
    app.ui.language = "en".into();
    app.font_catalog = Some(Arc::clone(&catalog));
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|_| app);
    h.run_steps(4);

    let box_rect = h.get_by_role_and_label(Role::ComboBox, "Font").rect();

    // Without recent fonts: no "Recently Used Fonts" heading, only "All Fonts".
    assert!(h.state().ui.font_picker.recent.is_empty());
    open_ribbon_font_box(&mut h);
    assert!(h.query_by_label("Recently Used Fonts").is_none(), "no recent heading without recents");
    assert!(h.query_by_label("All Fonts").is_some(), "All Fonts heading is shown");

    let all_rows = listed_families(&h, box_rect);
    assert!(all_rows.len() >= 2, "need at least two families to test section skipping: {all_rows:?}");
    let first_all = all_rows[0].0.clone();
    let chosen_recent = all_rows[1].0.clone();
    assert_ne!(chosen_recent, first_all);

    h.key_press(Key::Escape);
    h.run_steps(2);

    // Record `chosen_recent` as a recent font through a fresh app window (keeping `chosen_recent`
    // as the initial document font too, distinct from `first_all`). Opening the list starts the
    // lead past "Recently Used Fonts" on `chosen_recent`; one Arrow-Down must skip the "All Fonts"
    // heading and land on `first_all`, so Enter switches the document font to `first_all`.
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Sample")), Services::default());
    app.ui.language = "en".into();
    app.font_catalog = Some(catalog);
    app.run("format.font", json!({"name": chosen_recent})).unwrap();
    assert_eq!(app.ui.font_picker.recent, [chosen_recent.as_str()]);
    assert_eq!(app.session.run("format.state", &json!({})).unwrap().get("font").and_then(Value::as_str), Some(chosen_recent.as_str()));
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|_| app);
    h.run_steps(4);

    // With a recent font: both headings appear in order above their sections.
    let box_rect = h.get_by_role_and_label(Role::ComboBox, "Font").rect();
    open_ribbon_font_box(&mut h);
    let recent_heading_y = h.query_by_label("Recently Used Fonts").expect("Recently Used Fonts heading").rect().min.y;
    let all_heading_y = h.query_by_label("All Fonts").expect("All Fonts heading").rect().min.y;
    let sectioned_rows = listed_families(&h, box_rect);
    assert!(recent_heading_y < sectioned_rows[0].1, "Recently Used Fonts sits above the recent row");
    assert!(sectioned_rows[0].1 < all_heading_y, "recent row ({}) sits above All Fonts", sectioned_rows[0].0);
    assert!(all_heading_y < sectioned_rows[1].1, "All Fonts sits above {}", sectioned_rows[1].0);
    assert_eq!(sectioned_rows[0].0, chosen_recent);
    assert_eq!(sectioned_rows[1].0, first_all);

    // Arrow-Down from the recent entry skips "All Fonts" and lands on `first_all`.
    h.key_press(Key::ArrowDown);
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!(current_font(&mut h).as_deref(), Some(first_all.as_str()));
}

fn to_color32(rgba: craft::theme::Rgba) -> egui::Color32 {
    egui::Color32::from(craft::theme::Srgba::from(rgba))
}

fn collect_shapes<'a>(shapes: &'a [egui::epaint::ClippedShape], out: &mut Vec<&'a egui::Shape>) {
    for clipped in shapes {
        fn walk<'a>(shape: &'a egui::Shape, out: &mut Vec<&'a egui::Shape>) {
            match shape {
                egui::Shape::Vec(children) => {
                    for child in children {
                        walk(child, out);
                    }
                }
                other => out.push(other),
            }
        }
        walk(&clipped.shape, out);
    }
}

fn find_button_fill(shapes: &[egui::epaint::ClippedShape], rect: egui::Rect) -> Option<(egui::Color32, egui::CornerRadius)> {
    let mut flattened = Vec::new();
    collect_shapes(shapes, &mut flattened);
    flattened.into_iter().find_map(|s| match s {
        egui::Shape::Rect(r)
            if (r.rect.min.x - rect.min.x).abs() <= 1.5
                && (r.rect.max.x - rect.max.x).abs() <= 1.5
                && (r.rect.min.y - rect.min.y).abs() <= 1.5
                && (r.rect.max.y - rect.max.y).abs() <= 1.5
                && r.fill != egui::Color32::TRANSPARENT
                && r.corner_radius != egui::CornerRadius::ZERO =>
        {
            Some((r.fill, r.corner_radius))
        }
        _ => None,
    })
}

/// #305: drawn buttons must react like standard buttons — resting at idle without a fill plate,
/// fading in through an intermediate fill on pointer hover, settling on the theme's hover state
/// token, darkening/transitioning to the pressed state token while held down, and clearing when
/// unhovered.
#[test]
fn drawn_buttons_fade_in_on_hover_and_darken_while_pressed() {
    use egui::accesskit::Role;

    let mut h = crate::test_harness::builder().with_size(egui::vec2(200.0, 100.0)).with_step_dt(0.04).build_ui(|ui| {
        ui.horizontal(|ui| {
            let _ = IconButton::new(crate::icons::id("save")).label("Save").show(ui);
        });
    });
    h.ctx.all_styles_mut(|s| s.animation_time = egui::Style::default().animation_time);
    h.step();

    let env = craft::ui::runtime::env::Env::of_root(&h.ctx);
    let expected_hover = to_color32(env.tokens.color.state.hover);
    let expected_pressed = to_color32(env.tokens.color.state.pressed);

    let node = h.get_by_role_and_label(Role::Button, "Save");
    let rect = node.rect();
    assert!(rect.is_positive(), "Save button must have positive rect");

    // 1. Idle state: no hover or pressed fill plate
    let fill_before = find_button_fill(&h.output().shapes, rect);
    assert_eq!(fill_before, None, "Save button must have no hover fill before hover");

    // 2. Hover state: fades in through an intermediate fill, then settles on the hover token
    node.hover();
    h.run_steps(2);
    let fill_mid = find_button_fill(&h.output().shapes, rect);
    assert!(fill_mid.is_some(), "Save button must paint an intermediate fill while fading in");
    let (mid_fill, _) = fill_mid.unwrap();
    assert!(
        mid_fill != expected_hover && mid_fill.a() > 0 && mid_fill.a() < expected_hover.a(),
        "Save button hover should fade in through an intermediate alpha: got {mid_fill:?}, expected settled {expected_hover:?}"
    );

    h.run_steps(3);
    let fill_hovered = find_button_fill(&h.output().shapes, rect);
    assert!(fill_hovered.is_some(), "Save button must produce settled hover shape");
    let (hover_fill, radius) = fill_hovered.unwrap();
    assert_eq!(hover_fill, expected_hover, "Save button settled hover fill must match theme hover token");
    assert!(
        radius.nw > 0 && radius.nw == radius.ne && radius.nw == radius.sw && radius.nw == radius.se,
        "Save button corner radius must be uniformly rounded: {:?}",
        radius
    );

    // 3. Pressed state: pressing pointer button darkens/transitions to theme's pressed state token
    h.event(egui::Event::PointerButton { pos: rect.center(), button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.run_steps(4);
    let fill_pressed = find_button_fill(&h.output().shapes, rect);
    assert!(fill_pressed.is_some(), "Save button must have fill while pressed");
    let (pressed_fill, _) = fill_pressed.unwrap();
    assert_eq!(pressed_fill, expected_pressed, "Save button pressed fill must match theme pressed token");

    // 4. Release: releasing pointer button transitions back to hover state
    h.event(egui::Event::PointerButton {
        pos: rect.center(),
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(4);
    let fill_released = find_button_fill(&h.output().shapes, rect);
    assert!(fill_released.is_some(), "Save button must remain filled upon release");
    let (released_fill, _) = fill_released.unwrap();
    assert_eq!(released_fill, expected_hover, "Save button fill after release should return to hover token");

    // 5. Unhover: pointer leaving the button clears the fill plate
    h.event(egui::Event::PointerMoved(egui::pos2(0.0, 0.0)));
    h.run_steps(4);
    let fill_after = find_button_fill(&h.output().shapes, rect);
    assert_eq!(fill_after, None, "Save button must clear hover fill after unhovering");
}

/// #7317 / #8447 / #8778: WordCraft's `font_box` warns with `MissingAdvice::AddFont` for an
/// uninstalled family, updates the popup list on the same frame as each keystroke, shows the
/// Recently Used Fonts section again when cleared, places `Add Font…` last, and picking `Add Font…`
/// runs `font.add` without changing the family.
#[test]
fn the_typed_list_shows_on_the_frame_of_the_keystroke() {
    const RECENT: &str = "Source Serif 4";
    const MISSING: &str = "Wordcraft Missing Face";

    let files = Arc::new(ScriptedFiles::held());
    let host = Host::builder(crate::APP).files(files.clone()).build();
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Sample")), Services::default()).with_host(Arc::new(host));
    app.ui.language = "en".into();
    app.font_catalog = Some(fixed_catalog());
    app.ui.font_picker.recent = vec![RECENT.to_string()];
    let substitute = app.font_box_warning(MISSING).expect("missing family produces a substitute warning");
    let words = MissingFontsWords::default();
    let expected_note = format!("{} {}", words.shown_as.fill(&[("family", MISSING), ("face", &substitute)]), words.add_font.as_str());

    let mut h = crate::test_harness::builder().with_size(vec2(400.0, 900.0)).build_ui_state(
        |ui, (app, family): &mut (WordApp, String)| {
            let _ = super::font_box(ui, app, "Font", Bind::bound(family));
        },
        (app, MISSING.to_string()),
    );
    h.run_steps(2);

    // Resting on the warning mark shows the missing-font note together with MissingAdvice::AddFont.
    let input_rect = h.get(By::new().role(Role::TextInput)).rect();
    let chevron_rect = h.get_by_role_and_label(Role::Button, "Fonts").rect();
    let warning_pos = egui::pos2((input_rect.max.x + chevron_rect.min.x) * 0.5, chevron_rect.center().y);
    assert!(
        h.query_by_label_contains(words.add_font.as_str()).is_none(),
        "missing-font advice should wait until the pointer rests on the warning mark"
    );
    h.event(egui::Event::PointerMoved(warning_pos));
    let step_dt = f64::from(h.ctx.input(|i| i.predicted_dt));
    assert!(step_dt > 0.0, "harness step_dt must be positive, got {step_dt}");
    let delay_frames = (tooltip::DELAY / step_dt).ceil() as usize + 3;
    h.run_steps(delay_frames);
    assert!(
        h.query_by_label(expected_note.as_str()).is_some(),
        "expected missing-font note with MissingAdvice::AddFont when hovering the warning mark; substitute={substitute:?}"
    );

    h.get(By::new().role(Role::TextInput)).click();
    h.run_steps(2);

    let erase = || {
        vec![
            egui::Event::Key { key: Key::Backspace, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE },
            egui::Event::Key { key: Key::Backspace, physical_key: None, pressed: false, repeat: false, modifiers: egui::Modifiers::NONE },
        ]
    };
    let send = |h: &mut egui_kittest::Harness<'static, (WordApp, String)>, events: Vec<egui::Event>| {
        for ev in events {
            h.event(ev);
        }
        h.step();
    };

    let frames: [(Vec<egui::Event>, &[&str], &[&str], bool); 7] = [
        // Typing an unmatched query clears the list; one Backspace restores recents + all fonts on that frame.
        (vec![egui::Event::Text("!".into())], &[], &[RECENT, "Inter", "JetBrains Mono"], false),
        (erase(), &[RECENT, "Inter", "JetBrains Mono"], &[], true),
        // Typing narrows immediately on the keystroke frame and excludes non-matching families.
        (vec![egui::Event::Text("jet".into())], &["JetBrains Mono"], &["Inter", RECENT], false),
        (erase(), &["JetBrains Mono"], &["Inter"], false),
        (erase(), &["JetBrains Mono"], &["Inter"], false),
        (erase(), &[RECENT, "Inter", "JetBrains Mono"], &[], true),
        (vec![egui::Event::Text("int".into())], &["Inter"], &["JetBrains Mono"], false),
    ];

    fn collect_texts(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Vec(children) => {
                for child in children {
                    collect_texts(child, out);
                }
            }
            egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
            _ => {}
        }
    }

    for (n, (events, expected, excluded, restores_recents)) in frames.into_iter().enumerate() {
        send(&mut h, events);
        let mut texts = Vec::new();
        for clipped in &h.output().shapes {
            collect_texts(&clipped.shape, &mut texts);
        }
        for label in expected {
            assert!(texts.iter().any(|t| t == label), "keystroke {n}: expected {label:?} to be drawn on the frame, got texts: {texts:?}");
        }
        for label in excluded {
            assert!(texts.iter().all(|t| t != label), "keystroke {n}: expected {label:?} to be filtered out on the frame, got texts: {texts:?}");
        }
        if restores_recents {
            let recent_y = h.get_by_label("Recently Used Fonts").rect().min.y;
            let all_y = h.get_by_label("All Fonts").rect().min.y;
            assert!(
                h.query_all_by_role_and_label(Role::TreeItem, RECENT).any(|row| {
                    let y = row.rect().min.y;
                    recent_y < y && y < all_y
                }),
                "keystroke {n}: expected {RECENT:?} between Recently Used Fonts and All Fonts on the clearing frame"
            );
        }
    }

    // Clearing `"int"` restores the full list with WordCraft's `Add Font…` action row last.
    for _ in 0..3 {
        send(&mut h, erase());
    }
    let list_center = h.get_by_role_and_label(Role::ListBox, "Fonts").rect().center();
    h.event(egui::Event::PointerMoved(list_center));
    let scroll_down = |h: &mut egui_kittest::Harness<'static, (WordApp, String)>| {
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Page,
            delta: vec2(0.0, -20.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
            source: egui::MouseWheelSource::Unknown,
        });
        h.step();
    };
    let visible_rows = |h: &egui_kittest::Harness<'static, (WordApp, String)>| -> Vec<(String, f32)> {
        let mut rows: Vec<(String, f32)> =
            h.query_all_by_role(Role::TreeItem).filter_map(|n| Some((n.accesskit_node().label()?, n.rect().min.y))).collect();
        rows.sort_by(|a, b| a.1.total_cmp(&b.1));
        rows
    };
    for _ in 0..50 {
        if h.query_by_role_and_label(Role::TreeItem, "Add Font…").is_some() {
            break;
        }
        scroll_down(&mut h);
    }
    assert!(h.query_by_role_and_label(Role::TreeItem, "Add Font…").is_some(), "expected WordCraft's Add Font… action row in font_box's cleared list");
    scroll_down(&mut h);
    let rows = visible_rows(&h);
    assert!(rows.len() >= 2, "expected font families above Add Font… in the list, got {rows:?}");
    assert_eq!(rows.last().map(|(label, _)| label.as_str()), Some("Add Font…"), "expected Add Font… to be the last row, got {rows:?}");

    // Picking Add Font… runs `font.add` without changing `family`.
    assert!(files.requests().is_empty(), "no file picker request before picking Add Font…");
    h.get_by_role_and_label(Role::TreeItem, "Add Font…").click();
    h.run_steps(2);
    let requests = files.requests();
    assert_eq!(requests.len(), 1, "picking Add Font… should run font.add");
    assert_eq!(requests[0].purpose, "font");
    assert_eq!(requests[0].kind, PickKind::OpenMany);
    assert_eq!(h.state().1, MISSING, "picking Add Font… should leave the family unchanged");
}

/// #6722: clicking the dropdown arrow in `font_box` opens Recently Used Fonts and All Fonts;
/// clicking inside the field keeps the dropdown open; clicking the arrow again closes it.
#[test]
fn clicking_the_font_arrow_toggles_dropdown_and_field_click_keeps_it_open() {
    let recent_family = "Source Serif 4".to_string();
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Sample")), Services::default());
    app.ui.language = "en".into();
    app.font_catalog = Some(fixed_catalog());
    app.ui.font_picker.recent = vec![recent_family.clone()];
    let mut family = "Source Sans 3".to_string();

    let mut h = crate::test_harness::builder().with_size(vec2(400.0, 600.0)).build_ui(move |ui| {
        let _ = super::font_box(ui, &mut app, "Font", Bind::bound(&mut family));
    });
    h.run_steps(2);

    h.get(By::new().role(Role::Button).label("Fonts")).click();
    h.run_steps(2);
    assert!(h.query_by_label("Recently Used Fonts").is_some(), "recently used fonts show up on arrow click");
    assert!(h.query_by_label("All Fonts").is_some(), "all fonts show up on arrow click");
    assert!(h.query_all_by_label(&recent_family).next().is_some(), "the recent fixed font shows up on arrow click");

    h.get(By::new().role(Role::TextInput)).click();
    h.run_steps(2);
    assert!(h.query_by_label("All Fonts").is_some(), "dropdown remains open on click inside field");

    // Scroll to the bottom of the dropdown to verify `font_box` action rows are wired.
    let list_center = h.get_by_role_and_label(Role::ListBox, "Fonts").rect().center();
    h.event(egui::Event::PointerMoved(list_center));
    for _ in 0..30 {
        if h.query_by_role_and_label(Role::TreeItem, "Add Font…").is_some() {
            break;
        }
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Page,
            delta: vec2(0.0, -20.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
            source: egui::MouseWheelSource::Unknown,
        });
        h.step();
    }
    assert!(h.query_by_role_and_label(Role::TreeItem, "Add Font…").is_some(), "font_box action rows show up in dropdown");

    h.get(By::new().role(Role::Button).label("Fonts")).click();
    h.run_steps(2);
    assert!(h.query_by_label("All Fonts").is_none(), "dropdown closes on arrow click toggle");
}

#[test]
fn a_family_row_preserves_the_selections_emphasis() {
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Sample")), Services::default());
    app.ui.language = "en".into();
    app.ui.mini_toolbar = false;
    app.font_catalog = Some(fixed_catalog());
    app.run("select.text", json!({"text": "Sample"})).unwrap();
    app.run("format.bold", json!({"value": true})).unwrap();
    app.run("format.italic", json!({"value": true})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|_| app);
    h.run_steps(4);
    h.get_by_role_and_label(Role::Button, "Fonts").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::TreeItem, "Inter").click();
    h.run_steps(4);
    let state = h.state_mut().run("format.state", json!({})).unwrap();
    assert_eq!(state["font"], "Inter");
    assert_eq!(state["bold"], true);
    assert_eq!(state["italic"], true);
}

/// #10513: Inter Regular, Bold and Italic share a family name. Picking a row must set the
/// face on the selection, including when the preceding row used the same family.
#[test]
fn grouped_font_rows_apply_the_face_in_one_undo_step() {
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Sample text")), Services::default());
    app.ui.language = "en".into();
    app.ui.mini_toolbar = false;
    app.font_catalog = Some(fixed_catalog());
    app.run("select.text", json!({"text": "Sample"})).unwrap();
    app.run("format.font", json!({"name": "Inter"})).unwrap();
    app.run("format.underline", json!({"value": true})).unwrap();
    assert_eq!(app.run("format.state", json!({})).unwrap()["underline"], true, "the selection starts underlined");
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|_| app);
    h.run_steps(4);
    for (style, bold, italic) in [("Bold", true, false), ("Italic", false, true), ("Regular", false, false)] {
        let before = h.state().session.undo_depth();
        let selection = h.state().session.sel.clone();
        assert_eq!(h.state_mut().run("format.state", json!({})).unwrap()["underline"], true, "underline before {style}");
        // Alt+Down can move the page caret. Use the ribbon arrow to keep this a
        // selection test, including when the same family is already in the box.
        h.get_by_role_and_label(Role::Button, "Fonts").click();
        h.run_steps(3);
        if let Some(expand) = h.query_by_label("Expand Inter") {
            expand.click();
            h.run_steps(3);
        }
        h.get_by_role_and_label(Role::TreeItem, style).click();
        h.run_steps(4);
        assert_eq!(h.state().session.sel, selection, "{style} keeps the selection");
        let state = h.state_mut().run("format.state", json!({})).unwrap();
        assert_eq!(state["font"], "Inter");
        assert_eq!(state["bold"], bold, "{style}");
        assert_eq!(state["italic"], italic, "{style}");
        assert_eq!(state["underline"], true, "the face pick keeps the underline");
        assert_eq!(h.state().session.undo_depth(), before + 1, "{style} is one edit");
    }
    h.state_mut().run("edit.undo", json!({})).unwrap();
    let state = h.state_mut().run("format.state", json!({})).unwrap();
    assert_eq!(state["italic"], true, "undo restores the previous face");
}

/// #8340: a style row under an expanded family (Avenir › Light) sets that face, named as Word
/// names it, not the family's regular face.
#[test]
fn a_style_row_sets_the_picked_face_not_the_family() {
    let catalog = fixed_catalog();
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Sample")), Services::default());
    app.ui.language = "en".into();
    app.font_catalog = Some(Arc::clone(&catalog));
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|_| app);
    h.run_steps(4);

    open_ribbon_font_box(&mut h);
    h.get_by_label("Expand Inter").click();
    h.run_steps(3);
    h.get(By::new().role(Role::TreeItem).label("Medium")).click();
    h.run_steps(4);

    let font = current_font(&mut h).expect("the selection has one font");
    assert_ne!(font, "Inter", "the pick names the face, not the family");
    let (face, _) = catalog.resolve(&font, "").expect("the name resolves to a face");
    assert_eq!((face.family.as_str(), face.style.as_str()), ("Inter", "Medium"), "{font} names the picked face");
}
