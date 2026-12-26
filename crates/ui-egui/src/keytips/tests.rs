use super::*;

fn app() -> WordApp {
    WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default())
}

fn key_event(key: egui::Key, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }
}

/// The whole app in a harness with the page focused, as a user's window is.
fn harness(a: WordApp) -> egui_kittest::Harness<'static, WordApp> {
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    crate::test_harness::frames(&mut h, 4);
    let ctx = h.ctx.clone();
    // PLAN: `focus_page(ctx)` is canvas-w9's (cv.A10).
    h.state_mut().canvas.focus_page(&ctx);
    crate::test_harness::frames(&mut h, 2);
    h
}

fn bold(h: &mut egui_kittest::Harness<'static, WordApp>) -> bool {
    h.state_mut().session.run("format.state", &serde_json::json!({})).unwrap()["bold"] == true
}

fn painted_text_rects(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, egui::Rect)> {
    fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Text(t) => out.push((t.galley.text().to_string(), t.visual_bounding_rect())),
            egui::Shape::Vec(children) => {
                for child in children {
                    walk(child, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in shapes {
        walk(&clipped.shape, &mut out);
    }
    out
}

#[test]
fn every_keytip_command_is_registered() {
    // The keytip tables name commands by id; a renamed or removed command must fail here,
    // not silently do nothing when its badge is pressed. Features not built yet are fine
    // when the Word feature catalog lists them (the ribbon shows them too); `ui.*` commands are
    // the app's own (`WordApp::run`).
    let a = app();
    let catalog: Vec<&str> = wordcraft_engine::catalog::entries().into_iter().map(|e| e.3).collect();
    let mut missing = Vec::new();
    for tab in TAB_LETTERS.iter().map(|(t, _)| *t).chain(TABLE_TAB_LETTERS.iter().map(|(t, _)| *t)).chain(LETTERED_TABS) {
        for ctrl in controls(tab) {
            let id = ctrl.command.id.as_str();
            if a.session.registry.get(id).is_none() && !catalog.contains(&id) && !id.starts_with("ui.") {
                missing.push(format!("{tab}: {id}"));
            }
        }
    }
    assert!(missing.is_empty(), "unregistered: {missing:#?}");
}

/// Review's Accept and Reject keytips run the buttons' main action, Accept and Move to Next
/// (Reject and Move to Next): the change at the caret is resolved and the next one selected.
#[test]
fn accept_and_reject_keytips_move_to_the_next_change() {
    for (tip, text) in [("Accept", "new one two three end"), ("Reject", "one two three end")] {
        let mut a = app();
        a.session.view.proofing = false;
        a.session.author = "Ana".into();
        for (id, params) in [
            ("document.setText", serde_json::json!({"text": "one two three"})),
            ("review.trackChanges", serde_json::json!({"value": true})),
            ("caret.docStart", serde_json::json!({})),
            ("text.insert", serde_json::json!({"text": "new "})),
            ("caret.docEnd", serde_json::json!({})),
            ("text.insert", serde_json::json!({"text": " end"})),
            ("caret.docStart", serde_json::json!({})),
        ] {
            a.run(id, params).unwrap();
        }
        let ctrl = controls("Review").into_iter().find(|c| c.tip == tip).unwrap();
        a.run(&ctrl.command.id, ctrl.command.params.clone()).unwrap();
        assert_eq!(a.session.doc.plain_text(wordcraft_doc::StoryRef::Body), text, "{tip}");
        let (s, e) = a.session.sel.ordered();
        assert_eq!((s.off, e.off), (text.len() - 4, text.len()), "{tip}: the insertion at the end is selected");
    }
}

#[test]
fn keytips_never_reuse_another_commands_shortcut_letter() {
    let a = app();
    let reserved = reserved_letters(&a);
    let folder = craft::i18n::Folder::new("en");
    for (tab, _) in TAB_LETTERS.iter().chain(&TABLE_TAB_LETTERS) {
        let tab_controls = KeytipCache::build_tab_controls(&a, tab);
        let labels: Vec<(&str, Option<&str>)> = tab_controls.iter().map(|c| (c.label, c.letters)).collect();
        let badges = craft::keymap::mnemonic::assign_keytips(&labels, &reserved, &folder);
        assert_eq!(badges.len(), tab_controls.len(), "{tab}: one badge per control");
        for (control, badge) in tab_controls.iter().zip(&badges) {
            let id = &control.command.id;
            assert!(!badge.is_empty(), "{tab}: {id} must receive a non-empty keytip badge");
            if let Some(own) = control.letters {
                assert_eq!(badge, own, "{tab}: {id} should keep its shortcut letter {own}");
            } else {
                let first = badge.chars().next().unwrap_or('?');
                assert!(!reserved.contains(&first), "{tab}: badge {badge} collides with another command's shortcut");
            }
        }
    }
}

/// Home's Paste, a menu button, shows its keytip whatever the interface language. The keytips
/// table holds the English tips, and `menu_button` previously matched it with its translated one,
/// which no other language's "Paste" equals or begins with. Pseudo-localization stands in for one.
#[test]
fn a_menu_buttons_keytip_does_not_depend_on_the_language() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable as _;

    let a = app();
    let reserved = reserved_letters(&a);
    let cache = KeytipCache::new(&a, "Home");
    let paste_idx = cache.tab_controls.iter().position(|c| c.command.id == "edit.paste").expect("Home tab has Paste");
    let labels: Vec<(&str, Option<&str>)> = cache.tab_controls.iter().map(|c| (c.label, c.letters)).collect();

    let english_folder = craft::i18n::Folder::new("en");
    let english_badges = craft::keymap::mnemonic::assign_keytips(&labels, &reserved, &english_folder);
    let paste_badge = &english_badges[paste_idx];
    assert!(!paste_badge.is_empty(), "Paste receives a keytip badge");

    for lang in ["de", "fr", "es", "tr", "pseudo", "ja", "zh", "pt-BR"] {
        let folder = craft::i18n::Folder::new(lang);
        let badges = craft::keymap::mnemonic::assign_keytips(&labels, &reserved, &folder);
        assert_eq!(&badges[paste_idx], paste_badge, "language={lang}: Paste badge must stay {paste_badge} regardless of language");
    }

    let mut h = harness(app());
    h.ctx.add_glyph_rasterizer(egui::GlyphRasterizer::new("wordcraft::keytips::pseudo_markers", |request| {
        matches!(request.cluster, "⟦" | "⟧").then(|| egui::RasterizedGlyph {
            bitmap: egui::GlyphBitmap {
                image: egui::ColorImage::new([1, 1], vec![egui::Color32::WHITE]),
                offset_px: egui::Vec2::ZERO,
                is_color: false,
            },
            advance_px: request.font_size_px.max(1.0),
        })
    }));
    h.state_mut().ui.language = "pseudo".into();
    crate::test_harness::frames(&mut h, 2);

    let paste_rect = h.get_by_role_and_label(Role::Button, "⟦Paste⟧").rect();
    h.input_mut().events.push(key_event(egui::Key::F10, true, egui::Modifiers::NONE));
    crate::test_harness::frame(&mut h);
    h.input_mut().events.extend([key_event(egui::Key::H, true, egui::Modifiers::NONE), egui::Event::Text("h".into())]);
    crate::test_harness::frames(&mut h, 3);
    let painted = painted_text_rects(&h.output().shapes);
    crate::i18n::apply_language(crate::i18n::Lang::EN);

    assert_eq!(h.state().ui.tab.as_str(), "Home");
    assert!(h.state().keytips_active, "F10, H activates Home command keytips");
    assert!(
        painted.iter().any(|(text, rect)| text == paste_badge && paste_rect.expand(8.0).contains(rect.center())),
        "Paste's {paste_badge:?} badge is drawn over Paste {paste_rect:?} under pseudo-localization: {painted:?}"
    );
}

/// #1697: legacy sequences never start on a tab keytip (table tabs included) or Search, and
/// every one reaches a command or dialog that exists.
#[test]
fn legacy_menu_keys_stay_off_the_ribbon_letters_and_all_resolve() {
    let mut a = app();
    a.run("insert.table", serde_json::json!({"rows": 2, "cols": 2})).unwrap();
    let mut taken: Vec<String> = badge_tabs(&a).into_iter().map(|t| tab_letter_for(&a, t)).collect();
    taken.extend(lettered_tab_letters().iter().map(|(_, c)| c.to_string()));
    taken.push(SEARCH_LETTER.to_string());
    for (keys, command) in legacy() {
        let first = &keys[..1];
        assert!(!taken.iter().any(|l| l.starts_with(first)), "{keys} starts on a ribbon letter");
        assert!(!legacy().iter().any(|(k, _)| *k != *keys && k.starts_with(*keys)), "{keys} hides a longer sequence");
        let mut b = app();
        // The hosted parameter dialogs open nothing before the window's context is known.
        b.ctx = Some(egui::Context::default());
        if command.id == "ui.dialog" {
            b.run(&command.id, command.params.clone()).unwrap();
            assert!(!b.dialog_host.is_empty(), "{keys}: dialog {}", command.params);
        } else {
            assert!(b.session.registry.get(&command.id).is_some(), "{keys}: {}", command.id);
        }
    }
}

/// #1697 review: with no ribbon showing (Focus, Full Screen View) no tab rects are recorded,
/// so the legacy hint hangs under the slim screen bar at the top of the window instead of not
/// showing; with the ribbon showing (normal window or dropped ribbon in Focus) it hangs under
/// the tab row.
#[test]
fn the_legacy_hint_hangs_under_the_slim_bar_without_a_ribbon() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable as _;
    if cfg!(target_os = "macos") {
        return;
    }
    let trigger_legacy_v = |h: &mut egui_kittest::Harness<'static, WordApp>| {
        h.input_mut().events.push(key_event(egui::Key::F10, true, egui::Modifiers::NONE));
        crate::test_harness::frame(h);
        h.input_mut().events.extend([key_event(egui::Key::V, true, egui::Modifiers::NONE), egui::Event::Text("v".into())]);
        crate::test_harness::frames(h, 2);
    };
    let cancel = |h: &mut egui_kittest::Harness<'static, WordApp>| {
        h.input_mut().events.push(key_event(egui::Key::Escape, true, egui::Modifiers::NONE));
        crate::test_harness::frames(h, 2);
    };

    let mut h = harness(app());
    let home_tab = h.get_by_label("Home").rect();
    trigger_legacy_v(&mut h);
    assert!(h.state().keytips_active, "F10, V enters legacy keytip wait with the ribbon showing");
    assert!(h.query_by_label("Old menu keys: Alt, V. Keep typing, or press Esc to cancel.").is_some(), "hint displays pending Alt, V sequence");
    let ribbon_hint = h.get_by_role_and_label(Role::Dialog, "Old menu keys").rect();
    assert!(ribbon_hint.top() >= home_tab.bottom() - 1.0, "legacy hint {ribbon_hint:?} hangs under the ribbon tab row {home_tab:?}");
    cancel(&mut h);
    assert!(!h.state().keytips_active, "Escape ends legacy keytips");
    assert!(h.query_by_role_and_label(Role::Dialog, "Old menu keys").is_none(), "hint closes on Escape");

    // Focus hides the ribbon and shows the slim screen bar at the top.
    h.state_mut().run("view.focus", serde_json::json!({})).unwrap();
    crate::test_harness::frames(&mut h, 3);
    assert!(h.query_by_label("Insert").is_none(), "Focus hides the ribbon");
    let focus_bar = h.get_by_label("Show the ribbon").rect();
    trigger_legacy_v(&mut h);
    assert!(h.state().keytips_active, "F10, V activates legacy keytips in Focus mode");
    let focus_hint = h.get_by_role_and_label(Role::Dialog, "Old menu keys").rect();
    assert!(
        focus_hint.top() >= focus_bar.bottom() - 1.0 && focus_hint.top() < ribbon_hint.top(),
        "Focus legacy hint {focus_hint:?} hangs under the slim screen bar {focus_bar:?} (above ribbon hint {ribbon_hint:?})"
    );
    assert!(focus_hint.width() < 720.0, "Focus hint {focus_hint:?} sizes to its content rather than stretching across the screen bar");
    cancel(&mut h);
    assert!(!h.state().keytips_active, "Escape ends legacy keytips in Focus");
    assert!(h.state().session.view.focus_mode, "Escape cancelling legacy keytips keeps Focus active");

    // When Focus drops the ribbon down, the tab row wins over the screen bar.
    h.state_mut().run("ui.focusRibbon", serde_json::json!({"value": true})).unwrap();
    crate::test_harness::frames(&mut h, 3);
    let dropped_tab = h.get_by_label("Home").rect();
    trigger_legacy_v(&mut h);
    let dropped_hint = h.get_by_role_and_label(Role::Dialog, "Old menu keys").rect();
    assert!(
        dropped_hint.top() >= dropped_tab.bottom() - 1.0 && dropped_hint.top() > focus_hint.top(),
        "dropped-ribbon hint {dropped_hint:?} hangs under the dropped tab row {dropped_tab:?}"
    );
    cancel(&mut h);

    // Full Screen View hides the ribbon and shows the slim screen bar with Search.
    h.state_mut().run("view.focus", serde_json::json!({})).unwrap();
    h.state_mut().run("view.fullScreenView", serde_json::json!({})).unwrap();
    crate::test_harness::frames(&mut h, 3);
    assert!(h.query_by_label("Insert").is_none(), "Full Screen View hides the ribbon");
    let search_bar = h.get_by_label("Search commands and help").rect();
    trigger_legacy_v(&mut h);
    assert!(h.state().keytips_active, "F10, V activates legacy keytips in Full Screen View");
    let fs_hint = h.get_by_role_and_label(Role::Dialog, "Old menu keys").rect();
    assert!(
        fs_hint.top() >= search_bar.bottom() - 1.0 && fs_hint.top() < ribbon_hint.top(),
        "Full Screen View legacy hint {fs_hint:?} hangs under the slim screen bar {search_bar:?} (above ribbon hint {ribbon_hint:?})"
    );
    assert!(fs_hint.width() < 720.0, "Full Screen View hint {fs_hint:?} sizes to its content rather than stretching across the screen bar");
    h.input_mut().events.extend([key_event(egui::Key::U, true, egui::Modifiers::NONE), egui::Event::Text("u".into())]);
    crate::test_harness::frames(&mut h, 3);
    assert!(!h.state().session.view.full_screen_view, "Alt/F10, V, U leaves Full Screen View");
    assert!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).is_empty(), "no letter typed into the document");
}

fn painted_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
    fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
            egui::Shape::Vec(children) => {
                for child in children {
                    walk(child, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in shapes {
        walk(&clipped.shape, &mut out);
    }
    out
}

#[test]
fn long_qat_badges_wait_for_the_complete_number_and_escape_cancels() {
    // Collect genuinely enabled commands from a live harness context (where `frame_input` has
    // published command states) so all 20 QAT buttons remain active during the test.
    let mut h = harness(app());
    let commands: Vec<String> = {
        let ctx = h.ctx.clone();
        let a = h.state();
        let mut ids: Vec<String> = a
            .session
            .registry
            .all()
            .iter()
            .filter(|s| s.id != "format.bold" && s.id != "format.italic" && crate::chrome::qat_enabled(&ctx, a, s.id))
            .take(18)
            .map(|s| s.id.to_string())
            .collect();
        ids.insert(0, "format.italic".into());
        ids.insert(9, "format.bold".into());
        ids
    };
    assert_eq!(commands.len(), 20, "expected 20 enabled QAT commands");
    h.state_mut().session.ribbon.qat = Some(commands);
    crate::test_harness::frames(&mut h, 2);
    {
        let ctx = h.ctx.clone();
        let a = h.state();
        let enabled_count = a.session.ribbon.qat().iter().filter(|id| crate::chrome::qat_enabled(&ctx, a, id)).count();
        assert_eq!(enabled_count, 20, "all 20 QAT commands stay enabled");
    }

    let digit = |key, ch: &str| [key_event(key, true, egui::Modifiers::NONE), egui::Event::Text(ch.into())];

    h.input_mut().events.push(key_event(egui::Key::F10, true, egui::Modifiers::NONE));
    crate::test_harness::frame(&mut h);
    assert!(h.state().keytips_active);
    let shown = painted_texts(&h.output().shapes);
    assert!(shown.iter().any(|t| t == "001"), "20-button QAT paints 001 for the 10th button: {shown:?}");

    h.input_mut().events.extend(digit(egui::Key::Num0, "0"));
    crate::test_harness::frame(&mut h);
    assert!(h.state().keytips_active, "first 0 waits for the rest of the multi-digit badge");
    h.input_mut().events.extend(digit(egui::Key::Num0, "0"));
    crate::test_harness::frame(&mut h);
    assert!(h.state().keytips_active, "second 0 still waits for the final digit of 001");
    assert!(!bold(&mut h), "incomplete prefix 00 must not fire Bold");
    let narrowed = painted_texts(&h.output().shapes);
    assert!(narrowed.iter().any(|t| t == "001"), "001 remains painted while waiting on prefix 00");
    assert!(!narrowed.iter().any(|t| t == "010"), "non-matching multi-digit badges are hidden under prefix 00");

    h.input_mut().events.extend(digit(egui::Key::Num1, "1")); // 001: first button after the first nine.
    crate::test_harness::frames(&mut h, 3);
    assert!(bold(&mut h), "001 runs Bold");
    assert!(!h.state().keytips_active, "completing 001 ends keytips");
    assert!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).is_empty(), "QAT digits never type into the document");

    h.input_mut().events.push(key_event(egui::Key::F10, true, egui::Modifiers::NONE));
    crate::test_harness::frame(&mut h);
    assert!(h.state().keytips_active);
    h.input_mut().events.extend(digit(egui::Key::Num0, "0"));
    crate::test_harness::frame(&mut h);
    assert!(h.state().keytips_active);
    h.input_mut().events.push(key_event(egui::Key::Escape, true, egui::Modifiers::NONE));
    crate::test_harness::frame(&mut h);
    assert!(!h.state().keytips_active, "Escape cancels a partial multi-digit prefix");

    // Reopening keytips and pressing 1 fires button 1 (Italic), proving the cancelled "0" prefix was cleared.
    h.input_mut().events.push(key_event(egui::Key::F10, true, egui::Modifiers::NONE));
    crate::test_harness::frame(&mut h);
    assert!(h.state().keytips_active);
    h.input_mut().events.extend(digit(egui::Key::Num1, "1"));
    crate::test_harness::frames(&mut h, 3);
    assert!(!h.state().keytips_active);
    assert_eq!(
        h.state_mut().session.run("format.state", &serde_json::json!({})).unwrap()["italic"],
        true,
        "after Escape, F10 then 1 runs the first button"
    );
    assert!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).is_empty(), "no keytip digit typed into the document");

    // Verify production `craft::menu::Keytips` assigns distinct, prefix-free digit badges across
    // single- and multi-digit QAT lengths without any test-only label helper.
    for count in [9, 10, 18, 19, 100, 200] {
        let digits: Vec<CommandRef> = (0..count).map(|i| CommandRef::new(format!("test.qat.{i}"))).collect();
        let region_id = egui::Id::unique(("test_qat_digit_badges", count));
        let ctx = crate::test_harness::context();
        let run_pass = |events: Vec<egui::Event>| {
            craft::ui::shell::embed::before_input(&ctx, |_| craft::ui::runtime::frame::FrameInput::new(craft::ui::runtime::env::RootEnv::default()));
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(2000.0, 2000.0))),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ui| {
                    let (_, recorded) = inspect::record(ui, region_id, |ui| {
                        for row in digits.chunks(20) {
                            ui.horizontal(|ui| {
                                for cmd in row {
                                    craft::ui::buttons::IconButton::command(craft::behavior::IconId::new("bold"), cmd.clone()).show(ui);
                                }
                            });
                        }
                    });
                    let places: Vec<Arc<Recorded>> = recorded.into_iter().collect();
                    let _ = Keytips::new(true).digits(&digits).places(&places).show_over(ui);
                },
            )
        };
        run_pass(Vec::new()).drop_without_applying_deltas();
        let shown = run_pass(vec![key_event(egui::Key::F10, true, egui::Modifiers::NONE)]);
        let labels = painted_texts(&shown.shapes);
        shown.drop_without_applying_deltas();
        assert_eq!(labels.len(), count, "expected one painted digit badge per QAT command for count={count}: {labels:?}");
        for (i, label) in labels.iter().enumerate() {
            assert!(!label.is_empty() && label.chars().all(|c| c.is_ascii_digit()), "non-digit badge {label:?} at {i} for count={count}");
            assert!(
                !labels.iter().enumerate().any(|(j, other)| i != j && other.starts_with(label.as_str())),
                "ambiguous label {label} in {count} buttons"
            );
        }
    }
}

/// #819: Alt (or F10), then Q opens Search in the title bar, ends keytips, and never types into
/// the document; while the Backstage is open, Q does not open Search.
#[test]
fn alt_then_q_opens_search() {
    let mut h = harness(app());
    assert!(!crate::chrome::search::is_open(h.state()), "Search starts closed");

    // F10, then Q works on every platform (including macOS, where bare Option types characters).
    h.input_mut().events.push(key_event(egui::Key::F10, true, egui::Modifiers::NONE));
    crate::test_harness::frame(&mut h);
    assert!(h.state().keytips_active, "F10 activates keytips");

    h.input_mut().events.extend([key_event(egui::Key::Q, true, egui::Modifiers::NONE), egui::Event::Text("q".into())]);
    crate::test_harness::frames(&mut h, 2);
    assert!(!h.state().keytips_active, "Q ends keytips");
    assert!(crate::chrome::search::is_open(h.state()), "F10, Q opens Search");
    assert!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).is_empty(), "Q does not type into the document");

    // On non-macOS, a bare Alt tap followed by Q opens Search without typing into the document.
    if !cfg!(target_os = "macos") {
        h.state_mut().chrome.search = false;
        let ctx = h.ctx.clone();
        h.state_mut().canvas.focus_page(&ctx);
        crate::test_harness::frame(&mut h);

        let alt = egui::Modifiers { alt: true, ..Default::default() };
        h.input_mut().events.extend([key_event(egui::Key::AltLeft, true, egui::Modifiers::NONE), egui::Event::ModifiersChanged(alt)]);
        crate::test_harness::frame(&mut h);
        h.input_mut().events.extend([key_event(egui::Key::AltLeft, false, alt), egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
        crate::test_harness::frame(&mut h);
        assert!(h.state().keytips_active, "a bare Alt tap activates keytips");

        h.input_mut().events.extend([key_event(egui::Key::Q, true, egui::Modifiers::NONE), egui::Event::Text("q".into())]);
        crate::test_harness::frames(&mut h, 2);
        assert!(!h.state().keytips_active, "Q ends keytips after bare Alt");
        assert!(crate::chrome::search::is_open(h.state()), "Alt, Q opens Search");
        assert!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).is_empty(), "Alt, Q does not type into the document");
    }

    // With Backstage open, Q does not open Search behind it.
    h.state_mut().chrome.search = false;
    h.state_mut().run("ui.backstage", serde_json::json!({"value": true})).unwrap();
    crate::test_harness::frame(&mut h);
    assert!(h.state().ui.backstage, "Backstage is open");

    h.input_mut().events.push(key_event(egui::Key::F10, true, egui::Modifiers::NONE));
    crate::test_harness::frame(&mut h);
    h.input_mut().events.extend([key_event(egui::Key::Q, true, egui::Modifiers::NONE), egui::Event::Text("q".into())]);
    crate::test_harness::frames(&mut h, 2);
    assert!(!crate::chrome::search::is_open(h.state()), "Q does not open Search while Backstage is open");
    assert!(h.state().dialog_host.open_dialogs().is_empty(), "Q does not open the Search dialog while Backstage is open");
}

fn fast_backstage_harness(a: WordApp) -> egui_kittest::Harness<'static, WordApp> {
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1024.0, 600.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    crate::test_harness::frame(&mut h);
    h
}

fn activate_and_file(h: &mut egui_kittest::Harness<'static, WordApp>, use_alt: bool) {
    if use_alt && !cfg!(target_os = "macos") {
        let alt = egui::Modifiers { alt: true, ..Default::default() };
        h.input_mut().events.extend([key_event(egui::Key::AltLeft, true, egui::Modifiers::NONE), egui::Event::ModifiersChanged(alt)]);
        crate::test_harness::frame(h);
        h.input_mut().events.extend([key_event(egui::Key::AltLeft, false, alt), egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
        crate::test_harness::frame(h);
    } else {
        h.input_mut().events.push(key_event(egui::Key::F10, true, egui::Modifiers::NONE));
        crate::test_harness::frame(h);
    }
    assert!(h.state().keytips_active, "activating keytips shows tab badges");

    h.input_mut().events.extend([key_event(egui::Key::F, true, egui::Modifiers::NONE), egui::Event::Text("f".into())]);
    crate::test_harness::frames(h, 2);
    assert!(h.state().ui.backstage, "F opens the Backstage");
    assert!(h.state().keytips_active, "Backstage keytips activate");
}

fn check_backstage_page_keytips(pairs: &[(egui::Key, &str, &str)]) {
    let files = std::sync::Arc::new(craft::host::ScriptedFiles::held());
    let host = craft::host::Host::builder(crate::APP).files(files.clone()).build();
    let mut h = fast_backstage_harness(app().with_host(std::sync::Arc::new(host)));

    for &(second, text, page) in pairs {
        if h.state().ui.backstage {
            h.state_mut().run("ui.backstage", serde_json::json!({"value": false})).unwrap();
            assert!(!h.state().ui.backstage);
        }

        activate_and_file(&mut h, false);
        h.input_mut().events.extend([key_event(second, true, egui::Modifiers::NONE), egui::Event::Text(text.into())]);
        crate::test_harness::frames(&mut h, 2);
        assert_eq!((h.state().ui.backstage, h.state().ui.backstage_page.as_str()), (true, page), "{second:?}");
        assert!(!h.state().keytips_active, "badge letter completes and ends keytips");
        assert!(files.requests().is_empty(), "no native file picker requested");
        assert!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).is_empty(), "{second:?} did not type into the document");
    }
}

/// #4960: Alt (or F10), then F opens the Backstage with painted badges on its pages; unmapped
/// letters stay in keytips and Escape dismisses badges while keeping Backstage open.
#[test]
fn file_keytips_reach_the_backstage_pages() {
    let mut h = fast_backstage_harness(app());

    // Painted badges stay visible while waiting and cover every page in KEYTIPS (without drawing V).
    activate_and_file(&mut h, true);
    let badges = painted_texts(&h.output().shapes);
    for (page, letter) in crate::backstage::KEYTIPS {
        assert!(badges.iter().any(|text| text == letter), "missing painted badge {letter:?} for {page}: {badges:?}");
    }
    assert!(!badges.iter().any(|text| text == "V"), "V alias fires without painting a duplicate Print badge: {badges:?}");
    crate::test_harness::frame(&mut h);
    assert!(h.state().keytips_active, "Backstage keytip badges stay active while waiting");
    assert!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).is_empty(), "F did not type into the document");

    // Unmapped letters do not navigate, type, or dismiss keytips; Escape ends the badges while leaving Backstage open.
    let page = h.state().ui.backstage_page.clone();
    h.input_mut().events.extend([key_event(egui::Key::Q, true, egui::Modifiers::NONE), egui::Event::Text("q".into())]);
    crate::test_harness::frames(&mut h, 2);
    assert_eq!((h.state().keytips_active, h.state().ui.backstage, h.state().ui.backstage_page.as_str()), (true, true, page.as_str()));
    assert!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).is_empty(), "unmapped key does not type into the document");

    h.input_mut().events.push(key_event(egui::Key::Escape, true, egui::Modifiers::NONE));
    crate::test_harness::frames(&mut h, 2);
    assert_eq!((h.state().keytips_active, h.state().ui.backstage, h.state().ui.backstage_page.as_str()), (false, true, page.as_str()));
}

/// #4960: Alt/F10, F, P opens the Print page.
#[test]
fn file_keytips_reach_print() {
    check_backstage_page_keytips(&[(egui::Key::P, "p", "print")]);
}

/// #4960: Alt/F10, F, V (the older Print Preview alias) also opens the Print page.
#[test]
fn file_keytips_v_alias_reaches_print() {
    check_backstage_page_keytips(&[(egui::Key::V, "v", "print")]);
}

/// #4960: Alt/F10, F, A opens Save As.
#[test]
fn file_keytips_reach_save_as() {
    check_backstage_page_keytips(&[(egui::Key::A, "a", "saveAs")]);
}

/// #4960: Alt/F10, F, T opens Options.
#[test]
fn file_keytips_reach_options() {
    check_backstage_page_keytips(&[(egui::Key::T, "t", "options")]);
}

#[test]
fn backstage_save_and_close_keytips_on_clean_document() {
    let files = std::sync::Arc::new(craft::host::ScriptedFiles::held());
    let host = craft::host::Host::builder(crate::APP).files(files.clone()).build();
    let mut h = harness(app().with_host(std::sync::Arc::new(host)));

    let open_file = |h: &mut egui_kittest::Harness<'static, WordApp>| {
        h.input_mut().events.push(key_event(egui::Key::F10, true, egui::Modifiers::NONE));
        crate::test_harness::frame(h);
        h.input_mut().events.extend([key_event(egui::Key::F, true, egui::Modifiers::NONE), egui::Event::Text("f".into())]);
        crate::test_harness::frames(h, 2);
        assert!(h.state().ui.backstage && h.state().keytips_active);
    };

    // Unnamed Save (`S`) redirects to saveAs without opening a file dialog.
    open_file(&mut h);
    h.input_mut().events.extend([key_event(egui::Key::S, true, egui::Modifiers::NONE), egui::Event::Text("s".into())]);
    crate::test_harness::frames(&mut h, 2);
    assert_eq!((h.state().ui.backstage, h.state().ui.backstage_page.as_str()), (true, "saveAs"));
    assert!(!h.state().keytips_active);
    assert!(!h.state().file_dialog_open(), "unnamed Save redirects to saveAs without opening a file dialog");
    assert!(files.requests().is_empty(), "no native file picker requested");

    // Close (`C`) closes a clean document.
    h.state_mut().run("ui.backstage", serde_json::json!({"value": false})).unwrap();
    open_file(&mut h);
    h.input_mut().events.extend([key_event(egui::Key::C, true, egui::Modifiers::NONE), egui::Event::Text("c".into())]);
    crate::test_harness::frames(&mut h, 2);
    assert!(!h.state().has_document(), "Alt/F10, F, C closes an untouched document");
    assert!(!h.state().ui.backstage && !h.state().keytips_active);
}

#[test]
fn backstage_close_keytip_prompts_on_unsaved_changes() {
    let mut dirty = app();
    dirty.run("text.insert", serde_json::json!({"text": "Draft"})).unwrap();
    let mut h = harness(dirty);
    h.input_mut().events.push(key_event(egui::Key::F10, true, egui::Modifiers::NONE));
    crate::test_harness::frame(&mut h);
    h.input_mut().events.extend([key_event(egui::Key::F, true, egui::Modifiers::NONE), egui::Event::Text("f".into())]);
    crate::test_harness::frames(&mut h, 2);
    assert!(h.state().ui.backstage && h.state().keytips_active);
    h.input_mut().events.extend([key_event(egui::Key::C, true, egui::Modifiers::NONE), egui::Event::Text("c".into())]);
    crate::test_harness::frames(&mut h, 2);
    assert!(h.state().closing.is_some(), "Alt/F10, F, C prompts before discarding unsaved changes");
    assert!(h.state().has_document());
    assert!(!h.state().keytips_active);
}

#[test]
fn backstage_controls_cover_keytips_and_v_alias() {
    let controls = backstage_controls();
    for (page, letter) in crate::backstage::KEYTIPS {
        assert!(controls.iter().any(|c| c.label == page && c.letters == Some(letter)), "missing backstage control for {page} ({letter})");
    }
    assert!(controls.iter().any(|c| c.label == "print" && c.letters == Some("V")), "missing V alias for print in backstage_controls");
}

#[test]
fn legacy_hint_only_shows_for_legacy_sequence_prefixes() {
    assert!(!should_show_legacy_hint("J", legacy()));
    assert!(should_show_legacy_hint("V", legacy()));
}

fn open_table_keytips(h: &mut egui_kittest::Harness<'static, WordApp>, use_alt: bool) {
    if use_alt && !cfg!(target_os = "macos") {
        let alt = egui::Modifiers { alt: true, ..Default::default() };
        h.input_mut().events.extend([key_event(egui::Key::AltLeft, true, egui::Modifiers::NONE), egui::Event::ModifiersChanged(alt)]);
        crate::test_harness::frame(h);
        h.input_mut().events.extend([key_event(egui::Key::AltLeft, false, alt), egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
        crate::test_harness::frame(h);
    } else {
        h.input_mut().events.push(key_event(egui::Key::F10, true, egui::Modifiers::NONE));
        crate::test_harness::frame(h);
    }
}

fn cancel_table_keytips(h: &mut egui_kittest::Harness<'static, WordApp>) {
    h.input_mut().events.push(key_event(egui::Key::Escape, true, egui::Modifiers::NONE));
    crate::test_harness::frame(h);
    assert!(!h.state().keytips_active, "Escape ends keytips");
}

/// #1183: outside a table, JT/JL do not appear and J does not enter a table-tab prefix; inside a
/// table, J hides non-J tabs without showing the legacy hint and an unclaimed letter waits.
#[test]
fn table_keytips_ignore_outside_table_and_unclaimed_j_prefix() {
    use egui_kittest::kittest::{By, Queryable as _};

    // Outside a table there is no J tab: JT/JL are absent, J does not enter a table-tab prefix, and Escape ends keytips.
    let mut h = harness(app());
    open_table_keytips(&mut h, false);
    assert!(h.state().keytips_active);
    let outside = painted_texts(&h.output().shapes);
    assert!(!outside.iter().any(|t| t == "JT" || t == "JL"), "JT/JL do not show outside a table: {outside:?}");
    h.input_mut().events.extend([key_event(egui::Key::J, true, egui::Modifiers::NONE), egui::Event::Text("j".into())]);
    crate::test_harness::frame(&mut h);
    assert_eq!(h.state().ui.tab, "Home");
    assert!(h.query_all(By::new().label_contains("Old menu keys")).next().is_none());
    h.input_mut().events.extend([key_event(egui::Key::L, true, egui::Modifiers::NONE), egui::Event::Text("l".into())]);
    crate::test_harness::frame(&mut h);
    assert_eq!(h.state().ui.tab, "Home", "J, L outside a table must not open Table Layout");
    assert!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).is_empty(), "letters do not type while keytips are active");
    cancel_table_keytips(&mut h);

    // Insert a table on the same harness to keep setup to a single WordApp instance.
    h.state_mut().run("insert.table", serde_json::json!({"rows": 2, "cols": 2})).unwrap();
    crate::test_harness::frame(&mut h);
    assert!(crate::ribbon::in_table_public(h.state()));
    let initial_text = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);

    // J then a letter no table tab uses leaves keytips waiting without switching tabs or typing, and Escape cancels.
    open_table_keytips(&mut h, false);
    assert!(h.state().keytips_active, "keytips activate inside a table");
    let after_open = painted_texts(&h.output().shapes);
    assert!(after_open.iter().any(|t| t == "JT"), "Table Design badge JT shows: {after_open:?}");
    assert!(after_open.iter().any(|t| t == "JL"), "Table Layout badge JL shows: {after_open:?}");

    h.input_mut().events.extend([key_event(egui::Key::J, true, egui::Modifiers::NONE), egui::Event::Text("j".into())]);
    crate::test_harness::frame(&mut h);
    assert_eq!(h.state().ui.tab, "Home", "J waits for the second letter");
    assert!(h.state().keytips_active, "still waiting for second badge letter");
    assert!(h.query_all(By::new().label_contains("Old menu keys")).next().is_none(), "J prefix for JT/JL must not show the legacy menu keys hint");
    let after_j = painted_texts(&h.output().shapes);
    assert!(after_j.iter().any(|t| t == "JT") && after_j.iter().any(|t| t == "JL"), "JT and JL stay painted after J: {after_j:?}");
    assert!(!after_j.iter().any(|t| t == "H" || t == "N"), "non-J tab badges hide after J: {after_j:?}");

    h.input_mut().events.extend([key_event(egui::Key::X, true, egui::Modifiers::NONE), egui::Event::Text("x".into())]);
    crate::test_harness::frame(&mut h);
    assert_eq!(h.state().ui.tab, "Home", "J then unused X does not switch tabs");
    assert!(h.state().keytips_active, "unclaimed X leaves keytips active");
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), initial_text, "X does not type into the table");
    cancel_table_keytips(&mut h);
}

/// #1183: Alt (or F10), then J, then T or L switches to the contextual table tabs when inside a table.
#[test]
fn alt_j_t_and_alt_j_l_open_the_table_tabs() {
    let mut a = app();
    a.run("insert.table", serde_json::json!({"rows": 2, "cols": 2})).unwrap();
    let mut h = harness(a);
    assert!(crate::ribbon::in_table_public(h.state()));
    let initial_text = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);

    for (second, text, tab, badge, use_alt) in
        [(egui::Key::T, "t", "Table Design", "P", false), (egui::Key::L, "l", "Table Layout", "V", !cfg!(target_os = "macos"))]
    {
        if h.state().ui.tab != "Home" {
            h.state_mut().run("ui.tab", serde_json::json!({"tab": "Home"})).unwrap();
        }
        open_table_keytips(&mut h, use_alt);
        h.input_mut().events.extend([key_event(egui::Key::J, true, egui::Modifiers::NONE), egui::Event::Text("j".into())]);
        crate::test_harness::frame(&mut h);
        h.input_mut().events.extend([key_event(second, true, egui::Modifiers::NONE), egui::Event::Text(text.into())]);
        crate::test_harness::frames(&mut h, 2);
        assert_eq!(h.state().ui.tab, tab, "J then {second:?} selects {tab}");
        assert!(h.state().keytips_active, "{tab} stays in command keytips phase");
        let after_second = painted_texts(&h.output().shapes);
        assert!(!after_second.iter().any(|t| t == "JT" || t == "JL"), "tab badges clear after selecting {tab}");
        assert!(after_second.iter().any(|t| t == badge), "{tab} paints its control badges (expected {badge}): {after_second:?}");
        assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), initial_text, "keytip letters never type into the table");
        cancel_table_keytips(&mut h);
    }
}

/// #6461: the Text Highlight Color KeyTip does what a click on the button does: at a caret it
/// turns highlighter mode on, rather than setting a colour for what is typed next.
#[test]
fn the_text_highlight_color_keytip_turns_highlighter_mode_on() {
    let mut a = app();
    a.run("text.insert", serde_json::json!({"text": "Alpha"})).unwrap();
    let reserved = reserved_letters(&a);
    let cache = KeytipCache::new(&a, "Home");
    let idx = cache.tab_controls.iter().position(|c| c.label == "Text Highlight Color").expect("Home has Text Highlight Color");
    let labels: Vec<(&str, Option<&str>)> = cache.tab_controls.iter().map(|c| (c.label, c.letters)).collect();
    let badge = craft::keymap::mnemonic::assign_keytips(&labels, &reserved, &craft::i18n::Folder::new("en"))[idx].clone();
    let mut h = harness(a);
    h.input_mut().events.push(key_event(egui::Key::F10, true, egui::Modifiers::NONE));
    crate::test_harness::frame(&mut h);
    h.input_mut().events.extend([key_event(egui::Key::H, true, egui::Modifiers::NONE), egui::Event::Text("h".into())]);
    crate::test_harness::frames(&mut h, 2);
    for ch in badge.chars() {
        let key = egui::Key::from_name(&ch.to_string()).expect("a letter key");
        h.input_mut().events.extend([key_event(key, true, egui::Modifiers::NONE), egui::Event::Text(ch.to_lowercase().to_string())]);
        crate::test_harness::frame(&mut h);
    }
    crate::test_harness::frames(&mut h, 3);
    assert!(h.state().canvas.highlighter.is_some(), "Alt, H, {badge} turns highlighter mode on");
    assert!(h.state().session.pending.as_ref().is_none_or(|p| p.highlight.is_none()), "not a colour for what is typed next");
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Alpha", "no letter typed");
}

#[test]
fn qat_keytips_follow_custom_order_and_skip_disabled_commands() {
    let mut a = app();
    a.run("tools.customizeRibbon", serde_json::json!({"qatAdd": "format.bold"})).unwrap();
    a.run("tools.customizeRibbon", serde_json::json!({"qatAdd": "format.italic"})).unwrap();
    a.run("tools.customizeRibbon", serde_json::json!({"qatMove": {"command": "format.bold", "by": -4}})).unwrap();
    let bold_index = a.session.ribbon.qat().iter().position(|id| *id == "format.bold").unwrap();
    assert_eq!(bold_index, 0);
    let mut h = harness(a);
    h.input_mut().events.push(key_event(egui::Key::F10, true, egui::Modifiers::NONE));
    crate::test_harness::frame(&mut h);
    h.input_mut().events.push(key_event(egui::Key::Num1, true, egui::Modifiers::NONE));
    // The keytip asks for its command in this frame; the runtime runs it at the start of the next.
    crate::test_harness::frames(&mut h, 3);
    assert!(bold(&mut h), "Alt, 1 runs the first button");

    // Bold, then the disabled Undo, then Italic: the digit of Italic among the enabled buttons runs Italic.
    let mut a = app();
    a.run("tools.customizeRibbon", serde_json::json!({"qatAdd": "format.italic"})).unwrap();
    let position = |a: &WordApp, id: &str| a.session.ribbon.qat().iter().position(|q| *q == id).unwrap() as i64;
    let by = position(&a, "edit.undo") + 1 - position(&a, "format.italic");
    a.run("tools.customizeRibbon", serde_json::json!({"qatMove": {"command": "format.italic", "by": by}})).unwrap();
    let mut h = harness(a);
    let ctx = h.ctx.clone();
    let app = h.state();
    let qat = app.session.ribbon.qat();
    let italic = qat.iter().position(|id| *id == "format.italic").unwrap();
    let undo = qat.iter().position(|id| *id == "edit.undo").unwrap();
    assert!(undo < italic, "Undo sits before Italic");
    assert!(!crate::chrome::qat_enabled(&ctx, app, "edit.undo"), "Undo is disabled in an untouched document");
    let digit = qat[..italic].iter().filter(|id| crate::chrome::qat_enabled(&ctx, app, id)).count() + 1;
    let key = egui::Key::from_name(&digit.to_string()).unwrap();
    h.input_mut().events.push(key_event(egui::Key::F10, true, egui::Modifiers::NONE));
    crate::test_harness::frame(&mut h);
    h.input_mut().events.push(key_event(key, true, egui::Modifiers::NONE));
    crate::test_harness::frames(&mut h, 3);
    assert_eq!(h.state_mut().session.run("format.state", &serde_json::json!({})).unwrap()["italic"], true, "the disabled Undo takes no digit");
}

/// #1697 review: Alt, V, U through the whole app (the canvas has the keyboard): Full Screen View
/// turns on and neither letter types into the document.
#[test]
fn legacy_menu_keys_through_the_app_never_type() {
    if cfg!(target_os = "macos") {
        return;
    }
    let mut h = harness(app());
    let alt = egui::Modifiers { alt: true, ..Default::default() };
    h.input_mut().events.extend([key_event(egui::Key::AltLeft, true, egui::Modifiers::NONE), egui::Event::ModifiersChanged(alt)]);
    crate::test_harness::frame(&mut h);
    h.input_mut().events.extend([key_event(egui::Key::AltLeft, false, alt), egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
    crate::test_harness::frame(&mut h);
    // PLAN: `WordApp::keytips_active` is app-hub's (rb.A11).
    assert!(h.state().keytips_active, "a bare Alt tap shows the keytips");
    let key = |key| key_event(key, true, egui::Modifiers::NONE);
    h.input_mut().events.extend([key(egui::Key::V), egui::Event::Text("v".into())]);
    crate::test_harness::frame(&mut h);
    h.input_mut().events.extend([key(egui::Key::U), egui::Event::Text("u".into())]);
    crate::test_harness::frames(&mut h, 3);
    assert!(h.state().session.view.full_screen_view, "Alt, V, U: Full Screen View");
    assert!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).is_empty(), "no letter typed");
}

#[test]
fn keytips_option_persists() {
    let mut a = app();
    a.run("ui.keytips", serde_json::json!({"value": false})).unwrap();
    assert!(a.run("ui.keytips", serde_json::json!({"value": "false"})).is_err());
    let saved = serde_json::to_vec(&a.prefs()).unwrap();
    let mut b = app();
    b.apply_prefs(serde_json::from_slice(&saved).unwrap());
    assert_eq!(b.run("ui.keytips", serde_json::json!({})).unwrap()["enabled"], false);
    b.apply_prefs(serde_json::from_str("{}").unwrap());
    assert!(b.ui.keytips_enabled, "older preferences retain enabled KeyTips");
}

/// After idle frames populate the keytip cache on Home, switching tabs updates the active tab's
/// keytips so Insert badges run Insert commands and switching back to Home runs Home commands.
#[test]
fn keytips_update_controls_when_switching_tabs() {
    let badge_for = |a: &WordApp, tab: &str, command_id: &str| -> String {
        let reserved = reserved_letters(a);
        let folder = craft::i18n::Folder::new("en");
        let tab_controls = KeytipCache::build_tab_controls(a, tab);
        let labels: Vec<(&str, Option<&str>)> = tab_controls.iter().map(|c| (c.label, c.letters)).collect();
        let badges = craft::keymap::mnemonic::assign_keytips(&labels, &reserved, &folder);
        tab_controls
            .iter()
            .zip(badges)
            .find(|(c, _)| c.command.id == command_id)
            .map(|(_, badge)| badge)
            .expect("command has a keytip badge on its tab")
    };
    let press_keytip_seq = |h: &mut egui_kittest::Harness<'static, WordApp>, seq: &str| {
        for ch in seq.chars() {
            let name = ch.to_ascii_uppercase().to_string();
            let key = egui::Key::from_name(&name).unwrap();
            let text = ch.to_ascii_lowercase().to_string();
            h.input_mut().events.extend([key_event(key, true, egui::Modifiers::NONE), egui::Event::Text(text)]);
            crate::test_harness::frame(h);
        }
    };

    let mut h = harness(app());
    // Let idle frames populate the keytip cache on the initial Home tab.
    crate::test_harness::frames(&mut h, 4);
    assert_eq!(h.state().ui.tab, "Home");

    // Switch to Insert via keytips (F10, N) and fire Page Break through its Insert keytip badge.
    let page_break_badge = badge_for(h.state(), "Insert", "insert.pageBreak");
    h.input_mut().events.push(key_event(egui::Key::F10, true, egui::Modifiers::NONE));
    crate::test_harness::frame(&mut h);
    press_keytip_seq(&mut h, tab_letter("Insert"));
    assert_eq!(h.state().ui.tab, "Insert", "F10 and the Insert tab badge switch to Insert");
    press_keytip_seq(&mut h, &page_break_badge);
    crate::test_harness::frames(&mut h, 3);
    assert!(
        h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).contains('\u{000C}'),
        "Insert keytip badge {page_break_badge} runs insert.pageBreak after switching from Home"
    );
    assert!(!bold(&mut h), "switching to Insert does not fire Home's Bold command");

    // Switch back to Home via keytips (F10, H) and fire Bold through its Home keytip badge.
    let bold_badge = badge_for(h.state(), "Home", "format.bold");
    h.input_mut().events.push(key_event(egui::Key::F10, true, egui::Modifiers::NONE));
    crate::test_harness::frame(&mut h);
    press_keytip_seq(&mut h, tab_letter("Home"));
    assert_eq!(h.state().ui.tab, "Home", "F10 and the Home tab badge switch back to Home");
    press_keytip_seq(&mut h, &bold_badge);
    crate::test_harness::frames(&mut h, 3);
    assert!(bold(&mut h), "Home keytip badge {bold_badge} runs format.bold after switching back from Insert");
}

/// The tab's key-tip controls, without the Search badge that every tab shares.
fn tab_controls(a: &WordApp, tab: &str) -> Vec<KeytipControl<'static>> {
    KeytipCache::build_tab_controls(a, tab).into_iter().filter(|c| c.command.id != "tools.search").collect()
}

#[test]
fn contextual_tabs_get_free_letters_that_open_them() {
    let all = lettered_tab_letters();
    assert_eq!(
        all,
        &[("Picture Format", 'B'), ("Shape Format", 'C'), ("SmartArt Design", 'K'), ("Chart Design", 'L'), ("Equation", 'U'), ("Outlining", 'X')]
    );
    let mut seen: Vec<char> = Vec::new();
    for (tab, c) in all {
        assert!(!seen.contains(c), "{tab}: {c} is used twice");
        seen.push(*c);
        assert!(TAB_LETTERS.iter().all(|(_, l)| !l.starts_with(*c)), "{tab}: {c} is a tab letter");
        assert!(!"JQ".contains(*c) && legacy().iter().all(|(k, _)| !k.starts_with(*c)), "{tab}: {c} is taken");
    }
    let mut a = app();
    assert_eq!(tab_letter_for(&a, "Shape Format"), "");
    a.run("insert.shape", serde_json::json!({"kind": "rectangle", "width": 50, "height": 50})).unwrap();
    assert_eq!(tab_letter_for(&a, "Shape Format"), "C");
    assert!(badge_tabs(&a).contains(&"Shape Format"));
    let mut h = harness(a);
    h.input_mut().events.push(key_event(egui::Key::F10, true, egui::Modifiers::NONE));
    crate::test_harness::frame(&mut h);
    h.input_mut().events.push(key_event(egui::Key::C, true, egui::Modifiers::NONE));
    crate::test_harness::frames(&mut h, 3);
    assert_eq!(h.state().ui.tab, "Shape Format");
}

#[test]
fn contextual_menus_without_a_safe_default_get_no_key_tip() {
    let a = app();
    for tab in CONTEXTUAL_TABS {
        let expected: Vec<String> = controls(tab).iter().filter(|c| !key_tip_blocked(tab, c)).map(|c| c.command.id.clone()).collect();
        let shown: Vec<String> = tab_controls(&a, tab).iter().map(|c| c.command.id.clone()).collect();
        assert_eq!(shown, expected, "{tab}: controls are the ones a key tip may run");
    }
    let picture: Vec<String> = tab_controls(&a, "Picture Format").iter().map(|c| c.command.id.clone()).collect();
    for id in ["picture.corrections", "picture.color", "picture.transparency", "picture.style", "picture.border", "arrange.rotate"] {
        assert!(!picture.iter().any(|p| p == id), "{id} runs with default values from a key tip");
    }
    assert!(picture.iter().any(|p| p == "arrange.wrap"), "Wrap Text keeps its key tip");
    let shape: Vec<String> = tab_controls(&a, "Shape Format").iter().map(|c| c.command.id.clone()).collect();
    assert!(!shape.iter().any(|p| p == "wordArt.textFill"), "Text Fill runs with default values from a key tip");
}

#[test]
fn smart_art_add_shape_keytip_preserves_the_selected_insertion_point() {
    let mut a = app();
    a.run("insert.smartArt", serde_json::json!({"items": ["A", "B"]})).unwrap();
    a.smart_art_item = Some(0);
    let add_shape = tab_controls(&a, "SmartArt Design").into_iter().find(|c| c.command.id == "smartArt.addShape").expect("Add Shape keytip");
    let command = add_shape.command.clone();
    a.run(&command.id, command.params).unwrap();
    let items = wordcraft_engine::cmd::smart_art::selected_smart_art(&a.session).expect("selected SmartArt");
    assert_eq!(items.items.iter().map(|item| item.text.as_str()).collect::<Vec<_>>(), ["A", "", "B"]);
}

#[test]
fn smart_art_add_shape_keytip_cache_tracks_text_pane_selection() {
    let mut a = app();
    a.run("insert.smartArt", serde_json::json!({"items": ["A", "B"]})).unwrap();
    a.smart_art_item = Some(0);
    a.run("ui.tab", serde_json::json!({"tab": "SmartArt Design"})).unwrap();
    let mut h = harness(a);
    crate::test_harness::frames(&mut h, 3); // Populate the real cache on SmartArt Design.

    // Move the Text Pane selection while keeping the same tab active; sync must refresh Add Shape.
    h.state_mut().smart_art_item = Some(1);
    crate::test_harness::frame(&mut h);

    let reserved = reserved_letters(h.state());
    let folder = craft::i18n::Folder::new("en");
    let controls = KeytipCache::build_tab_controls(h.state(), "SmartArt Design");
    let labels: Vec<(&str, Option<&str>)> = controls.iter().map(|c| (c.label, c.letters)).collect();
    let badges = craft::keymap::mnemonic::assign_keytips(&labels, &reserved, &folder);
    let add_shape_badge = controls
        .iter()
        .zip(badges)
        .find(|(control, _)| control.command.id == "smartArt.addShape")
        .map(|(_, badge)| badge)
        .expect("Add Shape keytip");

    h.input_mut().events.push(key_event(egui::Key::F10, true, egui::Modifiers::NONE));
    crate::test_harness::frame(&mut h);
    for ch in add_shape_badge.chars() {
        let name = ch.to_ascii_uppercase().to_string();
        let key = egui::Key::from_name(&name).unwrap();
        h.input_mut().events.extend([
            key_event(key, true, egui::Modifiers::NONE),
            egui::Event::Text(ch.to_ascii_lowercase().to_string()),
        ]);
        crate::test_harness::frame(&mut h);
    }
    crate::test_harness::frames(&mut h, 3);

    let items = wordcraft_engine::cmd::smart_art::selected_smart_art(&h.state().session).expect("selected SmartArt");
    assert_eq!(
        items.items.iter().map(|item| item.text.as_str()).collect::<Vec<_>>(),
        ["A", "B", ""],
        "the Add Shape keytip follows the newly focused Text Pane row"
    );
}

/// #4981: the Backstage closed while its badges show (the back chevron, a mouse Save)
/// ends them. The next letter is typed, and never picks a page with the Backstage gone: C used
/// to close the document and S to save it.
#[test]
fn closing_the_backstage_ends_its_keytips() {
    let mut h = harness(app());
    let key = |key| key_event(key, true, egui::Modifiers::NONE);
    h.input_mut().events.push(key(egui::Key::F10));
    crate::test_harness::frame(&mut h);
    assert!(h.state().keytips_active, "F10 activates keytips");
    h.input_mut().events.extend([key(egui::Key::F), egui::Event::Text("f".into())]);
    crate::test_harness::frames(&mut h, 2);
    assert!(h.state().ui.backstage, "F opens Backstage");
    assert!(h.state().keytips_active, "keytips active in Backstage");

    // What the back chevron does.
    h.state_mut().run("ui.backstage", serde_json::json!({"value": false})).unwrap();
    h.state_mut().canvas.focus_page_after_pass();
    crate::test_harness::frames(&mut h, 2);
    assert!(!h.state().keytips_active, "the badges end with the Backstage");
    h.input_mut().events.extend([key(egui::Key::C), egui::Event::Text("c".into())]);
    crate::test_harness::frames(&mut h, 2);
    assert!(!h.state().keytips_active);
    assert!(h.state().has_document(), "C does not close the document");
    assert!(!h.state().ui.backstage);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).trim(), "c", "C is typed");
}

#[test]
fn backstage_programmatic_close_refuses_unsaved_changes() {
    let mut a = app();
    a.run("text.insert", serde_json::json!({"text": "Unsaved"})).unwrap();
    // Programmatic execute refuses unsaved work without force
    let res = a.execute("ui.backstage", serde_json::json!({"value": true, "page": "close"}));
    assert!(res.is_err(), "programmatic close must refuse unsaved document without force");

    // Programmatic execute with force: true succeeds
    let res = a.execute("ui.backstage", serde_json::json!({"value": true, "page": "close", "force": true}));
    assert!(res.is_ok(), "forced close succeeds: {res:?}");
}

#[test]
fn backstage_programmatic_save_on_legacy_word_file_does_not_open_dialog() {
    let files = std::sync::Arc::new(craft::host::ScriptedFiles::held());
    let host = craft::host::Host::builder(crate::APP).files(files.clone()).build();
    let mut a = app().with_host(std::sync::Arc::new(host));
    a.session.path = Some(std::path::PathBuf::from("contract.doc"));
    let res = a.execute("ui.backstage", serde_json::json!({"value": true, "page": "save"}));
    assert!(res.is_ok(), "programmatic ui.backstage navigation returns status: {res:?}");
    assert_eq!(res.unwrap()["backstage"], true);
    assert_ne!(a.ui.backstage_page, "saveAs", "scripted save must not navigate to saveAs for legacy file");
    assert!(!a.file_dialog_open(), "scripted navigation must never open modal file picker");
    assert!(files.requests().is_empty(), "no file dialog was requested");
}

#[test]
fn backstage_user_save_on_legacy_word_file_opens_save_as_picker() {
    let files = std::sync::Arc::new(craft::host::ScriptedFiles::held());
    let host = craft::host::Host::builder(crate::APP).files(files.clone()).build();
    let mut a = app().with_host(std::sync::Arc::new(host));
    a.session.path = Some(std::path::PathBuf::from("contract.doc"));
    let res = a.run("ui.backstage", serde_json::json!({"value": true, "page": "save"}));
    assert!(res.is_ok());
    assert_eq!(a.ui.backstage_page, "saveAs", "user Save on legacy file navigates to saveAs");
    assert!(a.file_dialog_open(), "user Save on legacy file opens Save As file dialog");
    assert_eq!(files.requests().len(), 1, "exactly one save file dialog was requested");
}

#[test]
fn backstage_unnamed_save_navigates_to_save_as_without_dialog() {
    let files = std::sync::Arc::new(craft::host::ScriptedFiles::held());
    let host = craft::host::Host::builder(crate::APP).files(files.clone()).build();
    let mut a = app().with_host(std::sync::Arc::new(host));
    assert!(a.session.path.is_none());
    let res = a.execute("ui.backstage", serde_json::json!({"value": true, "page": "save"}));
    assert!(res.is_ok());
    assert_eq!(a.ui.backstage_page, "saveAs", "unnamed document falls back to saveAs page");
    assert!(!a.file_dialog_open(), "unnamed fallback must not open file dialog");
    assert!(files.requests().is_empty(), "no file dialog requested for unnamed save");
}

#[test]
fn backstage_document_only_page_without_document_falls_back_to_home() {
    let mut a = app();
    a.run("file.close", serde_json::json!({})).unwrap();
    assert!(!a.has_document());
    a.ui.backstage_page = "options".into();
    let res = a.run("ui.backstage", serde_json::json!({"value": true, "page": "info"})).unwrap();
    assert_eq!(res["backstage"], true);
    assert_eq!(res["page"], "home");
    assert_eq!(a.ui.backstage_page, "home");
}

/// #4237 re-review: Design › Set as Default by keytip asks first, as the button does; nothing
/// is saved until the question's OK.
#[test]
fn design_set_as_default_keytip_asks_first() {
    let store = wordcraft_engine::normal_template::MemoryStore::new();
    let mut a = app();
    a.session.normal_store = Some(store.clone());
    // The hosted dialogs open nothing before the window's context is known.
    a.ctx = Some(egui::Context::default());
    let ctrl = controls("Design").into_iter().find(|c| c.tip == "Set as Default").expect("Design has Set as Default");
    a.run(&ctrl.command.id, ctrl.command.params.clone()).unwrap();
    assert!(a.dialog_host.open_dialogs().iter().any(|d| d.key.as_deref() == Some("designSetDefault")), "the question opens");
    assert!(store.get().is_none(), "and nothing is saved yet");
}
