use super::Pane;
use super::nav::nav_headings;
use craft::ui::patterns::dock::{PanePlace, PaneRequest};
use craft::ui::runtime::env::PaneEdge;
use egui::vec2;

/// One key press with `modifiers`, then two frames.
fn press(h: &mut egui_kittest::Harness<'static, crate::WordApp>, key: egui::Key, modifiers: egui::Modifiers) {
    h.event(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
    h.event(egui::Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers });
    h.step();
    h.step();
}

/// Empties Navigation's search box through the text input: select all, then Backspace.
fn clear_search_box(h: &mut egui_kittest::Harness<'static, crate::WordApp>) {
    press(h, egui::Key::A, egui::Modifiers::COMMAND);
    press(h, egui::Key::Backspace, egui::Modifiers::NONE);
}

/// Editing before a Navigation hit must not leave the old byte range highlighted (#4891).
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn navigation_results_follow_edits_without_moving_the_caret() {
    use serde_json::json;
    use wordcraft_doc::{Document, Pos, StoryRef};

    let mut app = crate::WordApp::new(wordcraft_engine::Session::new(Document::from_text("identity and identity")), crate::Services::default());
    app.run("view.navigationPane", json!({"value": true})).unwrap();
    app.run("edit.find", json!({"text": "identity"})).unwrap();
    app.nav_query = "identity".into();
    app.nav_results_gen = Some(app.session.find.results_gen);
    app.ui.nav_tab = "results".into();
    let mut h = pane_harness(app);
    h.state_mut().run("caret.set", json!({"pos": Pos::body(0, 0)})).unwrap();
    h.state_mut().run("text.insert", json!({"text": "Earlier words "})).unwrap();
    let selection = h.state().session.sel.clone();
    let undo = h.state().session.undo_depth();
    let revision = h.state().session.rev();
    h.run_steps(3);
    let s = &h.state().session;
    assert_eq!(s.find.results.len(), 2);
    for (a, b) in s.find.results.iter() {
        assert_eq!(a.story, StoryRef::Body);
        assert_eq!(s.doc.para_at(a).unwrap().text.get(a.off..b.off), Some("identity"));
    }
    assert_eq!(s.sel, selection, "refresh must not select the first hit again");
    assert_eq!(s.undo_depth(), undo, "refresh is not an edit");
    assert_eq!(s.rev(), revision, "refresh does not invalidate layout");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(2);
    assert_eq!(h.state().session.find.results.iter().map(|(a, _)| a.off).collect::<Vec<_>>(), [0, 13]);
    h.state_mut().run("edit.redo", json!({})).unwrap();
    h.run_steps(2);
    assert_eq!(h.state().session.find.results.iter().map(|(a, _)| a.off).collect::<Vec<_>>(), [14, 27]);
    let qid = h.state().window_id("nav_query");
    h.ctx.data_mut(|d| d.insert_temp(qid, "identity".to_string()));
    h.state_mut().nav_search_focus = true;
    h.run_steps(2);
    clear_search_box(&mut h);
    assert!(h.state().session.find.results.is_empty());
    h.state_mut().run("text.insert", json!({"text": "identity"})).unwrap();
    h.run_steps(2);
    assert!(h.state().session.find.results.is_empty(), "cleared Navigation results stay cleared after edits");
}

/// Refresh the ranges used to paint Navigation marks even when the Results list is not drawn (#10358).
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn navigation_page_highlights_refresh_after_edits_and_replace_on_every_tab() {
    use craft::behavior::kurbo::Rect;
    use craft::pages::ui::{MarkArea, MarkKind};
    use serde_json::json;
    use wordcraft_doc::{Document, Pos};

    let assert_marks = |app: &mut crate::WordApp, ranges: &[(usize, usize)]| {
        let layout = app.session.layout();
        let expected: Vec<_> = ranges
            .iter()
            .flat_map(|&(start, end)| layout.selection_rects(&app.session.doc, &Pos::body(0, start), &Pos::body(0, end), app.session.page_hint))
            .map(|(page, rect)| {
                let bounds = Rect::new(f64::from(rect.x), f64::from(rect.y), f64::from(rect.x + rect.w), f64::from(rect.y + rect.h));
                MarkArea::new(page, bounds, MarkKind::Found)
            })
            .collect();
        assert_eq!(expected.len(), ranges.len(), "each match in this fixture is on one line");
        let painted: Vec<_> = crate::canvas::mark_areas(app, &layout, &[]).into_iter().filter(|mark| mark.kind == MarkKind::Found).collect();
        assert_eq!(painted, expected, "marks on {}", app.ui.nav_tab);
    };

    for tab in ["headings", "pages", "results"] {
        let mut app = crate::WordApp::new(wordcraft_engine::Session::new(Document::from_text("identity and identity")), crate::Services::default());
        app.run("view.navigationPane", json!({"value": true})).unwrap();
        app.run("edit.find", json!({"text": "identity"})).unwrap();
        app.nav_query = "identity".into();
        app.nav_results_gen = Some(app.session.find.results_gen);
        app.ui.nav_tab = tab.into();
        let mut h = pane_harness(app);
        assert_eq!(h.state().ui.nav_tab, tab);
        assert_marks(h.state_mut(), &[(0, 8), (13, 21)]);

        h.state_mut().run("caret.set", json!({"pos": Pos::body(0, 0)})).unwrap();
        h.state_mut().run("text.insert", json!({"text": "Earlier words "})).unwrap();
        h.run_steps(2);
        assert_eq!(h.state().ui.nav_tab, tab);
        assert_marks(h.state_mut(), &[(14, 22), (27, 35)]);

        h.state_mut().run("select.range", json!({"anchor": Pos::body(0, 14), "focus": Pos::body(0, 22)})).unwrap();
        let result = h.state_mut().run("edit.replace", json!({"with": "other"})).unwrap();
        assert_eq!(result["replaced"], 1);
        h.run_steps(2);
        assert_eq!(h.state().ui.nav_tab, tab);
        assert_marks(h.state_mut(), &[(24, 32)]);

        h.state_mut().run("view.navigationPane", json!({"value": false})).unwrap();
        h.run_steps(2);
        assert_marks(h.state_mut(), &[]);
    }
}

/// Replace keeps selection-limited and explicitly cleared Navigation results (#4891).
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn navigation_keeps_its_scope_and_cleared_state_after_replacement() {
    use serde_json::json;
    use wordcraft_doc::{Document, Pos};

    for clear in [false, true] {
        let mut app = crate::WordApp::new(wordcraft_engine::Session::new(Document::from_text("cat cat cat")), crate::Services::default());
        app.run("view.navigationPane", json!({"value": true})).unwrap();
        app.run("select.range", json!({"anchor": Pos::body(0, 4), "focus": Pos::body(0, 7)})).unwrap();
        app.run("edit.advancedFind", json!({"text": "cat", "in": "selection"})).unwrap();
        app.nav_query = "cat".into();
        app.nav_results_gen = Some(app.session.find.results_gen);
        app.ui.nav_tab = "results".into();
        let mut h = pane_harness(app);
        h.run_steps(3);
        assert_eq!(h.state().session.find.results.len(), 1);
        if clear {
            let qid = h.state().window_id("nav_query");
            h.ctx.data_mut(|d| d.insert_temp(qid, "cat".to_string()));
            h.state_mut().nav_search_focus = true;
            h.run_steps(2);
            clear_search_box(&mut h);
            assert!(h.state().session.find.results.is_empty());
            assert!(h.state().session.find.results_revision.is_none());
        }
        let result = h.state_mut().run("edit.replace", json!({"with": "dog"})).unwrap();
        assert_eq!(result["remaining"], 2);
        let selection = h.state().session.sel.clone();
        let revision = h.state().session.rev();
        let undo = h.state().session.undo_depth();
        h.run_steps(3);
        assert!(h.state().session.find.results.is_empty(), "Navigation must not show either out-of-scope match");
        assert_eq!(h.state().session.sel, selection);
        assert_eq!(h.state().session.rev(), revision);
        assert_eq!(h.state().session.undo_depth(), undo);
        h.state_mut().run("edit.undo", json!({})).unwrap();
        h.run_steps(2);
        assert_eq!(h.state().session.find.results.len(), if clear { 0 } else { 1 });
        h.state_mut().run("edit.redo", json!({})).unwrap();
        h.run_steps(2);
        assert!(h.state().session.find.results.is_empty());
    }
}

/// #1902: Clipboard Delete returns focus to the document like paste does.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn clipboard_delete_returns_focus_to_the_document() {
    use egui_kittest::kittest::Queryable;

    let mut app = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hello")), crate::Services::default());
    app.run("select.all", serde_json::json!({})).unwrap();
    app.run("edit.copy", serde_json::json!({})).unwrap();
    assert_eq!(app.session.clip_history.items().len(), 1);
    app.run("edit.clipboardPane", serde_json::json!({"value": true})).unwrap();
    let mut h = pane_harness(app);
    // Focus the button for real: a bare accesskit click leaves egui focus empty, and an
    // unrelated chrome-click helper would hand focus to the canvas on its own.
    h.get_by_label("Delete").focus();
    h.run_steps(2);
    assert!(!h.state().canvas.focused(&h.ctx), "the button has the keyboard");
    h.get_by_label("Delete").click();
    h.run_steps(4);
    assert!(h.state().canvas.focused(&h.ctx), "Delete returns focus to the document");
    assert!(h.state().session.clip_history.items().is_empty(), "the item was deleted");
}

fn pane_harness(app: crate::WordApp) -> egui_kittest::Harness<'static, crate::WordApp> {
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut crate::WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    h
}

/// Every pane's body fits a pane at its narrowest body width: button rows wrap and fields narrow. Restrict
/// Editing shows its style list and password fields.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn pane_bodies_fit_the_narrowest_pane() {
    let mut app = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hello")), crate::Services::default());
    app.run("select.all", serde_json::json!({})).unwrap();
    app.run("edit.copy", serde_json::json!({})).unwrap();
    app.restrict =
        crate::restrict_pane::RestrictPane { open: true, formatting: true, show_styles: true, editing: true, asking: true, ..Default::default() };
    let panes = [
        Pane::Navigation,
        Pane::Clipboard,
        Pane::Styles,
        Pane::StyleInspector,
        Pane::Accessibility,
        Pane::AltText,
        Pane::FormatShape,
        Pane::RestrictEditing,
        Pane::Comments,
    ];

    let widths = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = widths.clone();
    let mut fonts = false;
    let mut h = crate::test_harness::builder().with_size(egui::vec2(400.0, 1200.0)).build_ui_state(
        move |ui, app: &mut crate::WordApp| {
            // Fonts take effect the frame after they are installed.
            if !fonts {
                crate::app::fonts::install_ui_fonts(ui.ctx(), crate::i18n::Lang::EN);
                fonts = true;
                return;
            }
            // `size.pane.least` is only the dock's drag floor (S-L268), not what a body can wrap to: a body must fit
            // the narrowest pane a person actually gets, 200 pt less the 10 pt body margins and the frame's strokes.
            let least = 178.0;
            let mut row = Vec::new();
            for pane in panes {
                let width = ui
                    .allocate_ui_with_layout(vec2(least, 1200.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.set_max_width(least);
                        super::pane_body(app, ui, pane);
                        ui.min_rect().width()
                    })
                    .inner;
                row.push((pane, width, least));
            }
            *seen.borrow_mut() = row;
        },
        app,
    );
    h.run_steps(3);
    let widths = widths.borrow();
    assert_eq!(widths.len(), panes.len());
    let wide: Vec<_> = widths.iter().filter(|(_, width, least)| *width > *least + 0.5).collect();
    assert!(wide.is_empty(), "wider than the pane: {wide:?}");
}

/// A pane other than Styles floated from its menu comes back floating, at the same rect, after
/// a restart; junk in `panePlaces` reads as the defaults (#1756).
#[test]
fn a_floated_pane_floats_again_after_a_restart() {
    let mut app = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("")), crate::Services::default());
    app.run("view.navigationPane", serde_json::json!({"value": true})).unwrap();
    let rect = egui::Rect::from_min_size(egui::pos2(30.0, 40.0), vec2(320.0, 400.0));
    super::apply(&mut app, PaneRequest::Place(Pane::Navigation, PanePlace::Floating), false);
    super::apply(&mut app, PaneRequest::FloatRect(Pane::Navigation, rect), false);
    super::apply(&mut app, PaneRequest::Minimize(Pane::Navigation, true), false);
    let state = super::pane_state(&app, Pane::Navigation, false);
    assert_eq!((state.place, state.float_rect, state.minimized), (PanePlace::Floating, Some(rect), true));

    let saved = serde_json::to_vec(&app.prefs()).unwrap();
    let mut next = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    next.apply_prefs(serde_json::from_slice(&saved).unwrap());
    let state = super::pane_state(&next, Pane::Navigation, false);
    assert_eq!((state.place, state.float_rect, state.minimized), (PanePlace::Floating, Some(rect), true));
    assert_eq!(super::pane_state(&next, Pane::Clipboard, false), Pane::Clipboard.default_state(), "other panes keep their defaults");

    let mut junk = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    junk.apply_prefs(
        serde_json::from_str(
            r#"{"panePlaces": {"navigation": {"dock": "top", "float": [1, "x", 3, 4]}, "clipboard": 7, "nope": {}}, "navPane": true}"#,
        )
        .unwrap(),
    );
    assert_eq!(super::pane_state(&junk, Pane::Navigation, false), Pane::Navigation.default_state(), "junk reads as the default");
    assert!(junk.session.view.nav_pane, "the rest of the file still loads");
    let mut odd = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    odd.apply_prefs(serde_json::from_str(r#"{"panePlaces": [1, 2], "navPane": true}"#).unwrap());
    assert!(odd.ui.pane_places.is_empty() && odd.session.view.nav_pane);
}

/// `ui.paneDock` docks or floats any pane and reads its place, as the pane's menu does
/// (#1756); Styles goes through `view.stylesPaneDock`; junk is refused and changes nothing.
#[test]
fn pane_dock_command_docks_floats_and_reads_each_pane() {
    use serde_json::json;
    let mut app = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("")), crate::Services::default());
    assert_eq!(app.run("ui.paneDock", json!({"pane": "navigation"})).unwrap(), json!({"pane": "navigation", "dock": "left"}));
    assert_eq!(app.run("ui.paneDock", json!({"pane": "comments"})).unwrap(), json!({"pane": "comments", "dock": "right"}));
    assert_eq!(app.run("ui.paneDock", json!({"pane": "navigation", "dock": "float"})).unwrap()["dock"], "float");
    assert_eq!(super::pane_state(&app, Pane::Navigation, false).place, PanePlace::Floating);
    app.run("ui.paneDock", json!({"pane": "comments", "dock": "left"})).unwrap();
    assert_eq!(super::pane_state(&app, Pane::Comments, false).place, PanePlace::Docked(PaneEdge::Start));
    assert_eq!(app.run("ui.paneDock", json!({"pane": "styles", "dock": "float"})).unwrap(), json!({"pane": "styles", "dock": "float"}));
    assert_eq!(app.session.view.styles_pane_dock, wordcraft_engine::StylesPaneDock::Floating);
    assert!(!app.ui.pane_places.contains_key("styles"), "Styles keeps its place in the view state");
    for junk in [
        json!({}),
        json!({"pane": "nope", "dock": "left"}),
        json!({"pane": 3}),
        json!({"pane": "navigation", "dock": "top"}),
        json!({"pane": "navigation", "dock": 1}),
        json!({"pane": "navigation", "dock": null}),
        json!({"pane": "comments", "before": "comments"}),
        json!({"pane": "comments", "before": 7}),
    ] {
        assert!(app.run("ui.paneDock", junk.clone()).is_err(), "{junk}");
    }
    assert_eq!(super::pane_state(&app, Pane::Navigation, false).place, PanePlace::Floating, "junk changed nothing");
}

/// Explicit `left` / `right` stay on the physical window sides in an Arabic (RTL) interface;
/// defaults flip with the reading start. Covers `ui.paneDock` and `view.stylesPaneDock`.
#[test]
fn pane_dock_left_and_right_are_physical_in_rtl() {
    use serde_json::json;
    let arabic = crate::i18n::fixture_lang("ar", "\tHome\tالرئيسية\n");
    crate::i18n::apply_language(arabic);
    let mut app = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("")), crate::Services::default());
    // Navigation's default is the logical Start edge, which is the physical right until set.
    assert_eq!(super::pane_state(&app, Pane::Navigation, true).place, PanePlace::Docked(PaneEdge::Start));
    assert_eq!(app.run("ui.paneDock", json!({"pane": "navigation"})).unwrap()["dock"], "right");
    // Explicit left stays physical left (the End edge here) and is reported as left.
    assert_eq!(app.run("ui.paneDock", json!({"pane": "navigation", "dock": "left"})).unwrap()["dock"], "left");
    assert_eq!(super::pane_state(&app, Pane::Navigation, true).place, PanePlace::Docked(PaneEdge::End));
    assert_eq!(app.run("ui.paneDock", json!({"pane": "navigation"})).unwrap()["dock"], "left");
    assert_eq!(app.run("ui.paneDock", json!({"pane": "comments", "dock": "right"})).unwrap()["dock"], "right");
    assert_eq!(super::pane_state(&app, Pane::Comments, true).place, PanePlace::Docked(PaneEdge::Start));
    // Styles through view.stylesPaneDock — same physical contract.
    assert_eq!(app.run("view.stylesPaneDock", json!({"dock": "left"})).unwrap()["dock"], "left");
    assert_eq!(super::pane_state(&app, Pane::Styles, true).place, PanePlace::Docked(PaneEdge::End));
    assert_eq!(app.run("view.stylesPaneDock", json!({"dock": "right"})).unwrap()["dock"], "right");
    assert_eq!(super::pane_state(&app, Pane::Styles, true).place, PanePlace::Docked(PaneEdge::Start));
    // A pane area request (Dock Left menu / drag) saves the physical side its edge is on.
    super::apply(&mut app, PaneRequest::Place(Pane::Clipboard, PanePlace::Docked(PaneEdge::End)), true);
    assert_eq!(app.ui.pane_places.get("clipboard").and_then(|p| p.dock), Some(super::SavedDock::Left));
    assert_eq!(super::pane_state(&app, Pane::Clipboard, true).place, PanePlace::Docked(PaneEdge::End));
    // A top or bottom request is refused.
    super::apply(&mut app, PaneRequest::Place(Pane::Clipboard, PanePlace::Docked(PaneEdge::Top)), true);
    assert_eq!(app.ui.pane_places.get("clipboard").and_then(|p| p.dock), Some(super::SavedDock::Left));
    crate::i18n::apply_language(crate::i18n::Lang::EN);
}

/// #3032: Delete is greyed out for built-in styles in the Styles pane (the engine refuses
/// them — `crates/engine/src/cmd/para.rs`), while custom styles keep it enabled.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn built_in_styles_grey_out_delete_in_the_styles_pane() {
    use egui_kittest::kittest::{NodeT, Queryable};

    /// Draw only the pane, so each style name labels exactly one node — the ribbon's Styles
    /// gallery shows the same names — right-click the row, and report whether its Delete is
    /// greyed out.
    fn delete_is_disabled(style: &str) -> bool {
        let mut app = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hello")), crate::Services::default());
        app.run("styles.create", serde_json::json!({"name": "Callout"})).unwrap();
        // Fonts take effect the frame after they are set, so the first frame only installs them.
        let mut fonts = false;
        let mut h = crate::test_harness::builder().with_size(egui::vec2(400.0, 1200.0)).build_ui_state(
            |ui, app: &mut crate::WordApp| {
                if !fonts {
                    crate::app::fonts::install_ui_fonts(ui.ctx(), crate::i18n::Lang::EN);
                    fonts = true;
                    return;
                }
                super::styles(app, ui);
            },
            app,
        );
        h.run_steps(4);
        // The list owns its scroll and shows 18 rows (`max_rows`), so a row below them is not in the tree
        // until the list is scrolled to it: wheel over the list, as a person does.
        let over_list = h.get_by_label("Manage Styles…").rect().center() + egui::vec2(0.0, 120.0);
        h.event(egui::Event::PointerMoved(over_list));
        h.run_steps(1);
        for _ in 0..40 {
            if h.query_by_label(style).is_some() {
                break;
            }
            h.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -120.0),
                phase: egui::TouchPhase::Move,
                modifiers: Default::default(),
                source: egui::MouseWheelSource::Unknown,
            });
            h.run_steps(2);
        }
        h.get_by_label(style).click_secondary();
        h.run_steps(3);
        h.get_by_label("Delete").accesskit_node().is_disabled()
    }
    assert!(delete_is_disabled("Normal"), "the built-in style's Delete is greyed out");
    assert!(!delete_is_disabled("Callout"), "the custom style's Delete stays enabled");
}

/// #3382: a long comment's card in the Comments pane stops at its capped height, so its buttons
/// and the card after it stay in view.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn a_long_comment_card_keeps_its_buttons_and_the_next_card_in_view() {
    use egui_kittest::kittest::Queryable;

    let mut app = crate::WordApp::new(
        wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Alpha paragraph one.\n\nBeta paragraph two.")),
        crate::Services::default(),
    );
    app.run("select.text", serde_json::json!({"text": "Alpha"})).unwrap();
    let long = (1..=200).map(|i| format!("Line {i}")).collect::<Vec<_>>().join("\n");
    app.run("review.newComment", serde_json::json!({"text": long})).unwrap();
    app.run("select.text", serde_json::json!({"text": "Beta"})).unwrap();
    app.run("review.newComment", serde_json::json!({"text": "Short note."})).unwrap();
    app.run("view.commentsPane", serde_json::json!({"value": true})).unwrap();
    let h = pane_harness(app);
    let mut go_to: Vec<egui::Rect> = h.get_all_by_label("Go to").map(|n| n.rect()).collect();
    go_to.sort_by(|a, b| a.min.y.total_cmp(&b.min.y));
    assert_eq!(go_to.len(), 2, "one Go to button per card");
    let screen = h.ctx.content_rect();
    assert!(go_to.iter().all(|r| screen.contains_rect(*r)), "both cards' buttons are in view: {go_to:?} in {screen:?}");
    assert!(go_to[1].min.y > go_to[0].max.y, "the second card sits below the first: {go_to:?}");
}

/// #7906: the Comments pane's comment and reply fields wrap their text, so a long comment or reply shows on as many
/// lines as it needs, up to the ten-line cap (#3382), and Enter starts a new line in them.
#[cfg(not(target_arch = "wasm32"))]
mod comment_wrapping {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;

    type H = egui_kittest::Harness<'static, crate::WordApp>;

    /// A sentence of comment text, longer than one line of the pane.
    const SENTENCE: &str = "This comment is long enough to need more than one line of the Comments pane. ";

    /// A window whose paragraphs carry one comment each, with `texts`, and the Comments pane open. Each frame hands the
    /// runtime the app's input first, as the app's driver does. The window is tall enough to show every card.
    fn pane(texts: &[String]) -> H {
        let words = ["Alpha", "Beta", "Gamma", "Delta"];
        let body = words.iter().map(|w| format!("{w} paragraph.")).collect::<Vec<_>>().join("\n\n");
        let mut app = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text(&body)), crate::Services::default());
        for (word, text) in words.iter().zip(texts) {
            app.run("select.text", serde_json::json!({"text": word})).unwrap();
            app.run("review.newComment", serde_json::json!({"text": text})).unwrap();
        }
        app.run("view.commentsPane", serde_json::json!({"value": true})).unwrap();
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 1600.0)).build_ui_state(
            |ui, app: &mut crate::WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        crate::test_harness::frames(&mut h, 6);
        h
    }

    /// The rects of the pane's fields named `label`, top to bottom.
    fn fields(h: &H, label: &str) -> Vec<egui::Rect> {
        let mut rects: Vec<egui::Rect> = [Role::TextInput, Role::MultilineTextInput]
            .into_iter()
            .flat_map(|role| h.query_all_by_role_and_label(role, label).map(|n| n.rect()).collect::<Vec<_>>())
            .collect();
        rects.sort_by(|a, b| a.min.y.total_cmp(&b.min.y));
        rects
    }

    /// A primary click at `at`: press and release a frame apart, then frames to settle.
    fn click_at(h: &mut H, at: egui::Pos2) {
        h.event(egui::Event::PointerMoved(at));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            crate::test_harness::frame(h);
        }
        crate::test_harness::frames(h, 3);
    }

    /// A press and release of `key`, then frames to settle.
    fn press_key(h: &mut H, key: egui::Key) {
        for pressed in [true, false] {
            h.event(egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE });
        }
        crate::test_harness::frames(h, 4);
    }

    /// Types `text` into the field that has the keyboard.
    fn type_text(h: &mut H, text: &str) {
        h.event(egui::Event::Text(text.into()));
        crate::test_harness::frames(h, 4);
    }

    /// The box of the pane's field named `label` that holds `text`, and the boxes of the lines (`TextRun`s) its text is
    /// laid out in. A line outside the field's box is out of sight until the field scrolls to it.
    fn field_lines(h: &H, label: &str, text: &str) -> (egui::Rect, Vec<egui::Rect>) {
        let field = [Role::TextInput, Role::MultilineTextInput]
            .into_iter()
            .find_map(|role| h.query_all_by_role_and_label(role, label).find(|n| n.value().as_deref() == Some(text)))
            .unwrap_or_else(|| panic!("no {label} field holds {text:?}"));
        let lines = field.query_all_by_role(Role::TextRun).map(|line| line.rect()).collect();
        (field.rect(), lines)
    }

    /// Whether `line` lies inside the field's box `field`.
    fn in_sight(field: egui::Rect, line: egui::Rect) -> bool {
        line.top() >= field.top() - 0.5 && line.bottom() <= field.bottom() + 0.5
    }

    /// A long comment shows every line in its field, which grows past a short comment's to hold them; a longer one
    /// shows ten lines, and the rest of its text scrolls inside the field.
    #[test]
    fn a_long_comment_shows_every_line_up_to_the_cap() {
        let (short, long, capped) = ("Short note.".to_owned(), SENTENCE.repeat(3), SENTENCE.repeat(30));
        let h = pane(&[short.clone(), long.clone(), capped.clone()]);
        let (short_field, _) = field_lines(&h, "Comment", &short);
        let (field, lines) = field_lines(&h, "Comment", &long);
        assert!(lines.len() > 2, "a long comment wraps onto several lines: {lines:?}");
        assert!(lines.iter().all(|line| in_sight(field, *line)), "every line of it is in sight: {field:?} {lines:?}");
        assert!(field.height() > short_field.height(), "its field is taller than a short comment's: {short_field:?} {field:?}");
        let (field, lines) = field_lines(&h, "Comment", &capped);
        let shown = lines.iter().filter(|line| in_sight(field, **line)).count();
        assert_eq!(shown, crate::panes::comments::COMMENT_ROWS, "a longer comment shows ten lines: {field:?}");
        assert!(lines.len() > shown, "and the rest of it scrolls inside the field");
    }

    /// A long reply shows every line in its field as it is typed: the field grows with the text.
    #[test]
    fn a_long_reply_shows_every_line_as_it_is_typed() {
        let mut h = pane(&["Short note.".to_owned()]);
        let reply = h.get_by_role_and_label(Role::Button, "Reply").rect().center();
        click_at(&mut h, reply);
        let typed = SENTENCE.repeat(3);
        type_text(&mut h, &typed);
        let (field, lines) = field_lines(&h, "Reply", &typed);
        assert!(lines.len() > 2, "the reply wraps onto several lines: {lines:?}");
        assert!(lines.iter().all(|line| in_sight(field, *line)), "every line of it is in sight: {field:?} {lines:?}");
    }

    /// Enter starts a new line in a comment's field and writes nothing; clicking away keeps the
    /// draft unsaved, and clicking Save writes both lines as one undo step (#7906, #8254).
    #[test]
    fn enter_starts_a_new_line_in_a_comment_and_saving_writes_it_once() {
        let mut h = pane(&["Parent comment.".to_owned()]);
        let depth = h.state().session.undo_depth();
        let field = fields(&h, "Comment").first().map(|r| r.center()).expect("the comment's field");
        click_at(&mut h, field);
        press_key(&mut h, egui::Key::End);
        type_text(&mut h, " Edited.");
        press_key(&mut h, egui::Key::Enter);
        type_text(&mut h, "Second line.");
        assert_eq!(h.state().session.undo_depth(), depth, "nothing is written while the comment is typed, Enter included");
        let page = h.state().canvas.page_rects().next().map(|(_, r)| r.center()).expect("a page is shown");
        click_at(&mut h, page);
        assert_eq!(h.state().session.undo_depth(), depth, "leaving the field keeps the draft unsaved");
        let save = h.get_all_by_label("Save").map(|n| n.rect()).find(|r| r.min.y > field.y).expect("the comment's Save button").center();
        click_at(&mut h, save);
        let doc = &h.state().session.doc;
        let text = doc.comments.values().next().map(|c| doc.plain_text(wordcraft_doc::StoryRef::Part(c.part))).unwrap_or_default();
        assert_eq!(text, "Parent comment. Edited.\nSecond line.", "saving wrote both lines");
        assert_eq!(h.state().session.undo_depth(), depth + 1, "as one undo step");
    }

    /// #11351: copying part of a comment should work even when its text cannot be changed.
    #[test]
    fn copy_a_selection_from_a_resolved_comment_card() {
        let text = "Keep this note.";
        let mut h = pane(&[text.to_owned()]);
        let resolve = h.get_by_role_and_label(Role::Button, "Resolve").rect().center();
        click_at(&mut h, resolve);
        let field = field_lines(&h, "Comment", text).0;
        click_at(&mut h, field.center());
        press_key(&mut h, egui::Key::End);
        for _ in "note.".chars() {
            h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::ArrowLeft);
            crate::test_harness::frame(&mut h);
        }
        // A key release runs another frame in kittest. Inspect the Copy frame's own platform output.
        h.event(egui::Event::Copy);
        crate::test_harness::frame(&mut h);
        let copied = h.output().platform_output.commands.iter().find_map(|cmd| match cmd {
            egui::OutputCommand::CopyText(text) => Some(text.as_str()),
            _ => None,
        });
        assert_eq!(copied, Some("note."));
        assert!(!crate::panes::has_comment_drafts(h.state()));
    }

    #[test]
    fn a_resolved_comment_card_stays_read_only_until_reopened() {
        use egui_kittest::kittest::NodeT;
        use serde_json::json;
        use wordcraft_doc::StoryRef;

        const FIRST: &str = "First comment.";
        const SECOND: &str = "Second comment.";
        let mut h = pane(&[FIRST.to_owned(), SECOND.to_owned()]);
        let ids: Vec<u32> = h.state().session.doc.comments.keys().copied().collect();
        let read = |h: &H, id| {
            let doc = &h.state().session.doc;
            doc.plain_text(StoryRef::Part(doc.comments[&id].part))
        };
        let attempt_edit = |h: &mut H, text, editable: bool| {
            let field = field_lines(h, "Comment", text).0.center();
            click_at(h, field);
            let field = [Role::TextInput, Role::MultilineTextInput]
                .into_iter()
                .find_map(|role| h.query_all_by_role_and_label(role, "Comment").find(|node| node.value().as_deref() == Some(text)))
                .expect("the comment field");
            assert!(field.is_focused(), "focus for copying {text:?}");
            assert_eq!(field.accesskit_node().is_read_only(), !editable, "editing state for {text:?}");
            press_key(h, egui::Key::End);
            type_text(h, " Edited.");
            let page = h.state().canvas.page_rects().next().map(|(_, r)| r.center()).expect("a page is shown");
            click_at(h, page);
            // Leaving the field keeps a draft; Save writes it (#8254).
            if editable {
                let save = h.query_all_by_role_and_label(Role::Button, "Save").map(|n| n.rect().center()).next().expect("the Save button");
                click_at(h, save);
            }
        };
        let resolve =
            h.query_all_by_role_and_label(Role::Button, "Resolve").map(|node| node.rect().center()).min_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
        click_at(&mut h, resolve);
        assert!(h.state().session.doc.comments[&ids[0]].resolved);

        attempt_edit(&mut h, FIRST, false);
        assert_eq!(read(&h, ids[0]), FIRST);
        assert!(!crate::panes::has_comment_drafts(h.state()));
        attempt_edit(&mut h, SECOND, true);
        assert_eq!(read(&h, ids[1]), "Second comment. Edited.");

        let own_author = h.state().session.doc.comments[&ids[0]].author.clone();
        h.state_mut().run("file.setAuthor", json!({"name": "Different Author"})).unwrap();
        crate::test_harness::frames(&mut h, 3);
        assert_ne!(h.state().session.author, own_author);
        attempt_edit(&mut h, FIRST, false);
        assert_eq!(read(&h, ids[0]), FIRST);
        h.state_mut().run("file.setAuthor", json!({"name": own_author})).unwrap();
        crate::test_harness::frames(&mut h, 3);

        let reopen = h.get_by_role_and_label(Role::Button, "Reopen").rect().center();
        click_at(&mut h, reopen);
        assert!(!h.state().session.doc.comments[&ids[0]].resolved);
        attempt_edit(&mut h, FIRST, true);
        assert_eq!(read(&h, ids[0]), "First comment. Edited.");

        h.state_mut().run("review.restrict", json!({"mode": "readOnly"})).unwrap();
        crate::test_harness::frames(&mut h, 3);
        attempt_edit(&mut h, "First comment. Edited.", false);
        assert_eq!(read(&h, ids[0]), "First comment. Edited.");
        assert!(!crate::panes::has_comment_drafts(h.state()));
    }

    /// #9196: resolving a comment while its pane field still holds an uncommitted draft commits
    /// that draft first rather than hiding and dropping it.
    #[test]
    fn resolving_a_comment_while_editing_it_commits_the_pending_draft() {
        use serde_json::json;
        use wordcraft_doc::StoryRef;

        const FIRST: &str = "First comment.";
        const SECOND: &str = "Second comment.";
        let mut h = pane(&[FIRST.to_owned(), SECOND.to_owned()]);
        let ids: Vec<u32> = h.state().session.doc.comments.keys().copied().collect();
        let read = |h: &H, id| {
            let doc = &h.state().session.doc;
            doc.plain_text(StoryRef::Part(doc.comments[&id].part))
        };

        let field = field_lines(&h, "Comment", FIRST).0.center();
        click_at(&mut h, field);
        press_key(&mut h, egui::Key::End);
        type_text(&mut h, " Typed.");
        assert!(crate::panes::has_comment_drafts(h.state()));

        h.state_mut().run("review.resolveComment", json!({"id": ids[0]})).unwrap();
        crate::test_harness::frames(&mut h, 3);
        assert!(h.state().session.doc.comments[&ids[0]].resolved);
        assert_eq!(read(&h, ids[0]), "First comment. Typed.");
        assert!(!crate::panes::has_comment_drafts(h.state()));

        let page = h.state().canvas.page_rects().next().map(|(_, r)| r.center()).expect("a page is shown");
        click_at(&mut h, page);
        let second = field_lines(&h, "Comment", SECOND).0.center();
        click_at(&mut h, second);
        press_key(&mut h, egui::Key::End);
        type_text(&mut h, " Edited.");
        click_at(&mut h, page);
        let save = h.query_all_by_role_and_label(Role::Button, "Save").map(|n| n.rect().center()).next().expect("the Save button");
        click_at(&mut h, save);
        assert_eq!(read(&h, ids[0]), "First comment. Typed.");
        assert_eq!(read(&h, ids[1]), "Second comment. Edited.");
    }

    /// #9196: Resolve takes the whole thread, so text typed into a reply is written too, also when a script resolves
    /// the comment at the caret without naming an id.
    #[test]
    fn resolving_a_thread_without_an_id_commits_a_reply_draft() {
        use serde_json::json;
        use wordcraft_doc::StoryRef;

        let mut h = pane(&["First comment.".to_owned()]);
        let root = *h.state().session.doc.comments.keys().next().expect("a comment");
        h.state_mut().run("review.reply", json!({"id": root, "text": "A reply."})).unwrap();
        h.state_mut().run("select.text", json!({"text": "Alpha"})).unwrap();
        crate::test_harness::frames(&mut h, 3);

        let field = field_lines(&h, "Comment", "A reply.").0.center();
        click_at(&mut h, field);
        press_key(&mut h, egui::Key::End);
        type_text(&mut h, " Typed.");
        assert!(crate::panes::has_comment_drafts(h.state()));

        h.state_mut().execute("review.resolveComment", json!({})).unwrap();
        crate::test_harness::frames(&mut h, 3);
        let doc = &h.state().session.doc;
        assert!(doc.comments[&root].resolved);
        let reply = doc.comments.values().find(|c| c.parent == Some(root)).expect("the reply");
        assert_eq!(doc.plain_text(StoryRef::Part(reply.part)), "A reply. Typed.");
        assert!(!crate::panes::has_comment_drafts(h.state()));
    }

    /// #9390: a script resolving one thread writes only that thread's drafts. A comment edit and a half-typed reply
    /// in another thread stay drafts.
    #[test]
    fn resolving_a_thread_leaves_another_threads_drafts_alone() {
        use craft::behavior::Selection;
        use craft::review::ThreadId;
        use serde_json::json;
        use wordcraft_doc::StoryRef;

        const SECOND: &str = "Second comment.";
        let mut h = pane(&["First comment.".to_owned(), SECOND.to_owned()]);
        let ids: Vec<u32> = h.state().session.doc.comments.keys().copied().collect();
        let field = field_lines(&h, "Comment", SECOND).0.center();
        click_at(&mut h, field);
        press_key(&mut h, egui::Key::End);
        type_text(&mut h, " Typed.");
        let app = h.state_mut();
        app.canvas.comments.selected = Selection::single(ThreadId(u64::from(ids[1])));
        app.canvas.comments.reply = "Half a reply".into();

        app.execute("review.resolveComment", json!({"id": ids[0]})).unwrap();
        let doc = &app.session.doc;
        assert!(doc.comments[&ids[0]].resolved);
        assert_eq!(doc.plain_text(StoryRef::Part(doc.comments[&ids[1]].part)), SECOND);
        assert!(doc.comments.values().all(|c| c.parent != Some(ids[1])), "no reply was posted to the other thread");
        assert!(app.canvas.comments.editing.is_some());
        assert_eq!(app.canvas.comments.reply, "Half a reply");
    }

    /// #9389: a refused `review.resolveComment` (missing comment at caret, bad id, or unknown id)
    /// must not commit pending comment drafts or push undo steps.
    #[test]
    fn refused_resolve_comment_leaves_drafts_and_undo_alone() {
        use serde_json::json;
        use wordcraft_doc::StoryRef;

        let mut h = pane(&["First comment.".to_owned()]);
        let id = *h.state().session.doc.comments.keys().next().expect("a comment");
        h.state_mut().run("review.reply", json!({"id": id, "text": "A reply."})).unwrap();
        // Move the caret into the second paragraph (`Beta`), which has no comment, so `resolveComment` without an id fails.
        h.state_mut().run("select.text", json!({"text": "Beta"})).unwrap();
        crate::test_harness::frames(&mut h, 3);

        // 1. Comment draft stays uncommitted and undo depth unchanged across all three refusal paths.
        let field = field_lines(&h, "Comment", "First comment.").0.center();
        click_at(&mut h, field);
        press_key(&mut h, egui::Key::End);
        type_text(&mut h, " Draft.");
        assert!(crate::panes::has_comment_drafts(h.state()));

        let undo_before = h.state().session.undo_depth();
        assert!(h.state_mut().execute("review.resolveComment", json!({})).is_err());
        assert!(h.state_mut().execute("review.resolveComment", json!({"id": "bad"})).is_err());
        assert!(h.state_mut().execute("review.resolveComment", json!({"id": 999_999})).is_err());

        let doc = &h.state().session.doc;
        assert_eq!(doc.plain_text(StoryRef::Part(doc.comments[&id].part)), "First comment.");
        assert!(!doc.comments[&id].resolved);
        assert_eq!(h.state().session.undo_depth(), undo_before);
        assert!(crate::panes::has_comment_drafts(h.state()));

        // 2. An edit to a posted reply also stays uncommitted.
        let reply_field = field_lines(&h, "Comment", "A reply.").0.center();
        click_at(&mut h, reply_field);
        press_key(&mut h, egui::Key::End);
        type_text(&mut h, " Reply draft.");
        assert!(crate::panes::has_comment_drafts(h.state()));

        let undo_before_reply = h.state().session.undo_depth();
        assert!(h.state_mut().execute("review.resolveComment", json!({})).is_err());
        assert!(h.state_mut().execute("review.resolveComment", json!({"id": "bad"})).is_err());
        assert!(h.state_mut().execute("review.resolveComment", json!({"id": 999_999})).is_err());

        let doc = &h.state().session.doc;
        let reply = doc.comments.values().find(|c| c.parent == Some(id)).expect("the reply");
        assert_eq!(doc.plain_text(StoryRef::Part(reply.part)), "A reply.");
        assert!(!doc.comments[&id].resolved);
        assert_eq!(h.state().session.undo_depth(), undo_before_reply);
        assert!(crate::panes::has_comment_drafts(h.state()));

        // 3. A new reply uses a separate draft and a separate posting path (#9754).
        let reply = h
            .query_all_by_role_and_label(Role::Button, "Reply")
            .map(|node| node.rect().center())
            .min_by(|a, b| a.y.total_cmp(&b.y))
            .expect("the root comment's Reply button");
        click_at(&mut h, reply);
        type_text(&mut h, "Unposted reply.");
        let before = h.state().session.undo_depth();
        let count = h.state().session.doc.comments.len();
        let check_draft = |h: &H| {
            let app = h.state();
            assert_eq!(app.canvas.comments.reply, "Unposted reply.");
            assert_eq!(app.session.doc.comments.len(), count);
            assert_eq!(app.session.undo_depth(), before);
            assert!(!app.session.doc.comments[&id].resolved);
        };
        check_draft(&h);
        for params in [json!({}), json!({"id": "bad"}), json!({"id": 999_999})] {
            assert!(h.state_mut().execute("review.resolveComment", params).is_err());
            check_draft(&h);
        }
    }

    /// #8254: typing in comment B while comment A has an open draft commits A before starting B's
    /// draft so A's edits are never lost.
    #[test]
    fn typing_in_another_comment_commits_the_open_draft_instead_of_losing_it() {
        use wordcraft_doc::StoryRef;

        let mut h = pane(&["First comment.".to_owned(), "Second comment.".to_owned()]);
        let ids: Vec<u32> = h.state().session.doc.comments.keys().copied().collect();
        let read = |h: &H, id| {
            let doc = &h.state().session.doc;
            doc.plain_text(StoryRef::Part(doc.comments[&id].part))
        };

        let first = field_lines(&h, "Comment", "First comment.").0.center();
        click_at(&mut h, first);
        press_key(&mut h, egui::Key::End);
        type_text(&mut h, " Edited.");
        assert_eq!(read(&h, ids[0]), "First comment.", "first draft stays uncommitted before switching");

        let second = field_lines(&h, "Comment", "Second comment.").0.center();
        click_at(&mut h, second);
        press_key(&mut h, egui::Key::End);
        type_text(&mut h, " Also edited.");

        assert_eq!(read(&h, ids[0]), "First comment. Edited.", "switching to comment B commits comment A's draft");
        assert_eq!(read(&h, ids[1]), "Second comment.", "comment B remains a draft until saved");
        assert_eq!(h.state().canvas.comment_draft_id, Some(ids[1]));

        let save = h.query_all_by_role_and_label(Role::Button, "Save").map(|n| n.rect().center()).next().expect("the Save button");
        click_at(&mut h, save);
        assert_eq!(read(&h, ids[1]), "Second comment. Also edited.");
    }

    /// #10027: when the Comments pane is already open, creating a new comment from the pane focuses
    /// its field so immediate typing enters the comment rather than overwriting selected text.
    #[test]
    fn new_comment_in_open_comments_pane_focuses_its_field_without_overwriting_selection() {
        let mut h = pane(&["Existing comment.".to_owned()]);
        h.state_mut().run("select.text", serde_json::json!({"text": "Beta"})).unwrap();
        let ctx = h.ctx.clone();
        h.state_mut().canvas.focus_page(&ctx);
        crate::test_harness::frames(&mut h, 2);

        let before_ids: std::collections::BTreeSet<u32> = h.state().session.doc.comments.keys().copied().collect();
        let new_btn = h.get_by_role_and_label(Role::Button, "New Comment").rect().center();
        click_at(&mut h, new_btn);
        crate::test_harness::frames(&mut h, 3);

        let new_id = h.state().session.doc.comments.keys().copied().find(|id| !before_ids.contains(id)).expect("a new comment was created");
        type_text(&mut h, "Pane note");
        let body = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
        assert!(body.contains("Beta"), "selected text must not be overwritten: {body:?}");
        assert!(!body.contains("Pane note"), "typed text must not go into the body: {body:?}");
        let focused_new = [Role::MultilineTextInput, Role::TextInput]
            .into_iter()
            .any(|role| h.query_all_by_role_and_label(role, "Comment").any(|n| n.value().as_deref() == Some("Pane note") && n.is_focused()));
        assert!(focused_new, "the new comment's field in the Comments pane received focus");
        let save = h.query_all_by_role_and_label(Role::Button, "Save").map(|n| n.rect().center()).next().expect("the Save button");
        click_at(&mut h, save);
        assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Part(h.state().session.doc.comments[&new_id].part)), "Pane note");
    }
}

/// Numbered headings are listed with the number they show, and numbered body paragraphs in
/// the same list still count (#3418).
#[test]
fn headings_show_their_list_numbers() {
    use std::sync::Arc;
    use wordcraft_doc::props::NumRef;
    use wordcraft_doc::{CharProps, Document, ListKind, Paragraph, para_block};
    let mut doc = Document::new();
    let num = Arc::make_mut(&mut doc.numbering).add_list(ListKind::Legal);
    let para = |text: &str, style: &str, level: Option<u8>| {
        let mut p = Paragraph::with_text(text, CharProps::default()).styled(style);
        p.props.numbering = level.map(|level| NumRef { num, level });
        para_block(p)
    };
    doc.body = vec![
        para("Intro", "Heading1", Some(0)),
        para("Scope", "Heading2", Some(1)),
        para("A numbered body paragraph", "Normal", Some(1)),
        para("Terms", "Heading2", Some(1)),
        para("Method", "Heading1", Some(0)),
        para("Appendix", "Heading1", None),
    ];
    let texts: Vec<String> = nav_headings(&doc).into_iter().map(|(_, _, t)| t).collect();
    assert_eq!(texts, ["1. Intro", "1.1. Scope", "1.3. Terms", "2. Method", "Appendix"]);
}

/// #7907: a reply typed in the Comments pane stays a draft while it is typed and is posted once when it is sent, and
/// the keys that send it never change the body. Driven by pointer clicks and key events, as a person uses the pane.
#[cfg(not(target_arch = "wasm32"))]
mod comment_replies {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use wordcraft_doc::StoryRef;

    type H = egui_kittest::Harness<'static, crate::WordApp>;

    const REPLY: &str = "One reply should be posted.";

    /// A window whose first word carries one comment, with the Comments pane open. Each frame hands the runtime the app's
    /// input first, as the app's driver does, so a key chord reaches the command board as it does in the app.
    fn commented_pane() -> H {
        let mut app = crate::WordApp::new(
            wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Alpha paragraph one.\n\nBeta paragraph two.")),
            crate::Services::default(),
        );
        app.run("select.text", serde_json::json!({"text": "Alpha"})).unwrap();
        app.run("review.newComment", serde_json::json!({"text": "Parent comment."})).unwrap();
        app.run("view.commentsPane", serde_json::json!({"value": true})).unwrap();
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
            |ui, app: &mut crate::WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        crate::test_harness::frames(&mut h, 6);
        h
    }

    /// A primary click at `at`: press and release a frame apart, then frames to settle.
    fn click_at(h: &mut H, at: egui::Pos2) {
        h.event(egui::Event::PointerMoved(at));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            crate::test_harness::frame(h);
        }
        crate::test_harness::frames(h, 3);
    }

    /// A press and release of `key` with `modifiers`, then frames for what it fired to run.
    fn press_key(h: &mut H, key: egui::Key, modifiers: egui::Modifiers) {
        for pressed in [true, false] {
            h.event(egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers });
        }
        crate::test_harness::frames(h, 4);
    }

    /// A click on the middle of the first page, which leaves the field that has the keyboard.
    fn click_page(h: &mut H) {
        let page = h.state().canvas.page_rects().next().map(|(_, r)| r.center()).expect("a page is shown");
        click_at(h, page);
    }

    /// Whether the pane's field named `label`, single- or multi-line, has the keyboard.
    fn has_keyboard(h: &H, label: &str) -> bool {
        [Role::TextInput, Role::MultilineTextInput].into_iter().any(|role| h.query_by_role_and_label(role, label).is_some_and(|n| n.is_focused()))
    }

    /// Clicks the pane's Reply button and types [`REPLY`] into the reply field it opens.
    fn type_reply(h: &mut H) {
        let reply = h.get_by_role_and_label(Role::Button, "Reply").rect().center();
        click_at(h, reply);
        assert!(has_keyboard(h, "Reply"), "the reply field has the keyboard");
        h.event(egui::Event::Text(REPLY.into()));
        crate::test_harness::frames(h, 4);
    }

    /// The text of every reply in the document.
    fn replies(h: &H) -> Vec<String> {
        let doc = &h.state().session.doc;
        doc.comments.values().filter(|c| c.parent.is_some()).map(|c| doc.plain_text(StoryRef::Part(c.part))).collect()
    }

    fn body(h: &H) -> String {
        h.state().session.doc.plain_text(StoryRef::Body)
    }

    /// Typing a reply posts nothing: the text stays in the field, as a draft the document keeps for Save and Close.
    #[test]
    fn typing_a_reply_in_the_comments_pane_posts_nothing() {
        let mut h = commented_pane();
        type_reply(&mut h);
        assert_eq!(replies(&h), Vec::<String>::new(), "nothing is posted while the reply is typed");
        assert!(has_keyboard(&h, "Reply"), "the reply field keeps the keyboard");
        assert!(crate::panes::has_comment_drafts(h.state()), "the typed reply is a draft");
    }

    /// Enter starts a new line in the reply and posts nothing; leaving the field posts both lines, once.
    #[test]
    fn enter_starts_a_new_line_in_a_pane_reply_and_leaving_posts_it_once() {
        let mut h = commented_pane();
        let depth = h.state().session.undo_depth();
        type_reply(&mut h);
        press_key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
        h.event(egui::Event::Text("Second line.".into()));
        crate::test_harness::frames(&mut h, 4);
        assert_eq!(replies(&h), Vec::<String>::new(), "Enter posted nothing");
        click_page(&mut h);
        assert_eq!(replies(&h), [format!("{REPLY}\nSecond line.")], "leaving the field posted both lines, once");
        assert_eq!(h.state().session.undo_depth(), depth + 1, "as one undo step");
    }

    /// Escape throws the typed reply away: neither it nor a click on the page afterwards posts anything.
    #[test]
    fn escape_discards_a_pane_reply() {
        let mut h = commented_pane();
        type_reply(&mut h);
        press_key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
        click_page(&mut h);
        assert_eq!(replies(&h), Vec::<String>::new(), "nothing is posted");
        assert!(!crate::panes::has_comment_drafts(h.state()), "no draft is left for a save to post");
    }

    /// A save posts the reply that is still being typed (#1348); leaving the field afterwards doesn't post it again.
    #[test]
    fn leaving_a_pane_reply_that_a_save_posted_posts_nothing_more() {
        let mut h = commented_pane();
        type_reply(&mut h);
        crate::panes::flush_comment_drafts(h.state_mut()).unwrap();
        crate::test_harness::frames(&mut h, 4);
        assert_eq!(replies(&h), [REPLY], "the save posted it");
        click_page(&mut h);
        assert_eq!(replies(&h), [REPLY], "nothing more was posted");
    }

    /// A reply typed on a reply's own card is a draft of the same thread, so it too is posted once, when it is sent.
    #[test]
    fn a_pane_reply_to_a_reply_is_posted_once() {
        let mut h = commented_pane();
        let root = *h.state().session.doc.comments.keys().next().expect("the parent comment");
        h.state_mut().run("review.reply", serde_json::json!({"id": root, "text": "First reply."})).unwrap();
        crate::test_harness::frames(&mut h, 4);
        let buttons = h.query_all_by_role_and_label(Role::Button, "Reply").map(|n| n.rect());
        let lowest = buttons.max_by(|a, b| a.min.y.total_cmp(&b.min.y)).expect("the reply's card").center();
        click_at(&mut h, lowest);
        assert!(has_keyboard(&h, "Reply"), "the reply field has the keyboard");
        h.event(egui::Event::Text(REPLY.into()));
        crate::test_harness::frames(&mut h, 4);
        assert_eq!(replies(&h), ["First reply."], "nothing is posted while the reply is typed");
        press_key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
        assert_eq!(replies(&h), ["First reply.", REPLY], "Ctrl+Enter posted it once");
    }

    /// Ctrl+Enter (Cmd+Enter on a Mac) posts the reply once. While the field has the keyboard the chord is the field's:
    /// the document's Page Break, bound to the same chord, doesn't run.
    #[test]
    fn ctrl_enter_posts_a_pane_reply_once_and_leaves_the_body_alone() {
        let mut h = commented_pane();
        let before = body(&h);
        type_reply(&mut h);
        press_key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
        assert_eq!(replies(&h), [REPLY], "Ctrl+Enter posted it once");
        assert_eq!(body(&h), before, "no page break in the body, and no text replaced");
        click_page(&mut h);
        assert_eq!(replies(&h), [REPLY], "nothing more was posted");
        assert_eq!(body(&h), before, "the click changed nothing in the body");
    }

    /// Leaving the field with a click on the page posts what was typed, once, and changes nothing in the body.
    #[test]
    fn clicking_away_from_a_pane_reply_posts_it_once() {
        let mut h = commented_pane();
        let before = body(&h);
        type_reply(&mut h);
        click_page(&mut h);
        assert_eq!(replies(&h), [REPLY], "leaving the field posted it once");
        assert_eq!(body(&h), before, "the body is unchanged");
    }

    /// Ctrl+Enter in a comment's own field writes the edit, as one undo step, and the document's Page Break doesn't run.
    #[test]
    fn ctrl_enter_in_a_pane_comment_field_writes_the_edit_and_leaves_the_body_alone() {
        let mut h = commented_pane();
        let (before, depth) = (body(&h), h.state().session.undo_depth());
        let field = [Role::TextInput, Role::MultilineTextInput]
            .into_iter()
            .find_map(|role| h.query_by_role_and_label(role, "Comment").map(|n| n.rect().center()))
            .expect("the comment's field");
        click_at(&mut h, field);
        assert!(has_keyboard(&h, "Comment"), "the comment's field has the keyboard");
        press_key(&mut h, egui::Key::End, egui::Modifiers::NONE);
        h.event(egui::Event::Text(" Edited.".into()));
        crate::test_harness::frames(&mut h, 4);
        press_key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
        let doc = &h.state().session.doc;
        let text = doc.comments.values().next().map(|c| doc.plain_text(StoryRef::Part(c.part))).unwrap_or_default();
        assert_eq!(text, "Parent comment. Edited.", "Ctrl+Enter wrote the edit");
        assert_eq!(h.state().session.undo_depth(), depth + 1, "as one undo step");
        assert_eq!(body(&h), before, "no page break in the body");
    }

    /// A resolved comment's text is read-only, but it takes the keyboard, to select and copy it (#11351). Ctrl+Enter has
    /// nothing to send there, and the document's Page Break doesn't run either.
    #[test]
    fn ctrl_enter_in_a_resolved_comments_text_leaves_the_body_alone() {
        let mut h = commented_pane();
        let before = body(&h);
        let root = *h.state().session.doc.comments.keys().next().expect("the parent comment");
        h.state_mut().run("review.resolveComment", serde_json::json!({"id": root})).unwrap();
        crate::test_harness::frames(&mut h, 4);
        let field = h.get_by_role_and_label(Role::MultilineTextInput, "Comment").rect().center();
        click_at(&mut h, field);
        assert!(has_keyboard(&h, "Comment"), "the resolved comment's text has the keyboard");
        press_key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
        assert_eq!(body(&h), before, "no page break in the body");
    }

    /// A reply field left open when the pane closed under it doesn't keep the balloons from writing back: an edit typed
    /// in a balloon of that thread survives the pane opening again and an edit then typed in another comment there.
    #[test]
    fn a_balloon_edit_survives_a_reply_field_left_open_when_the_pane_closed() {
        let mut app = crate::WordApp::new(
            wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Alpha paragraph one.\n\nBeta paragraph two.")),
            crate::Services::default(),
        );
        app.run("select.text", serde_json::json!({"text": "Alpha"})).unwrap();
        let first = app.run("review.newComment", serde_json::json!({"text": "First comment."})).unwrap()["id"].as_u64().unwrap() as u32;
        app.run("select.text", serde_json::json!({"text": "Beta"})).unwrap();
        let second = app.run("review.newComment", serde_json::json!({"text": "Second comment."})).unwrap()["id"].as_u64().unwrap() as u32;
        app.run("view.commentsPane", serde_json::json!({"value": true})).unwrap();
        // Steps short enough for two clicks to make a double click.
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(0.08).build_ui_state(
            |ui, app: &mut crate::WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        crate::test_harness::frames(&mut h, 6);
        let text = |h: &H, id: u32| {
            let doc = &h.state().session.doc;
            doc.comments.get(&id).map(|c| doc.plain_text(StoryRef::Part(c.part))).unwrap_or_default()
        };
        let mut reply_buttons: Vec<egui::Rect> = h.query_all_by_role_and_label(Role::Button, "Reply").map(|n| n.rect()).collect();
        reply_buttons.sort_by(|a, b| a.min.y.total_cmp(&b.min.y));
        click_at(&mut h, reply_buttons[0].center());
        assert!(has_keyboard(&h, "Reply"), "the first comment's reply field is open");
        // The pane closes under the open field, which is not drawn again to notice.
        h.state_mut().run("view.commentsPane", serde_json::json!({"value": false})).unwrap();
        crate::test_harness::frames(&mut h, 4);
        // A double click on the balloon opens its own edit.
        let balloon = h.state().canvas.balloon_rects.iter().find(|(id, _)| *id == first).map(|(_, r)| *r).expect("the first balloon");
        let pos = balloon.left_top() + egui::vec2(30.0, 8.0);
        h.event(egui::Event::PointerMoved(pos));
        for pressed in [true, false, true, false] {
            h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            crate::test_harness::frame(&mut h);
        }
        crate::test_harness::frames(&mut h, 3);
        let edit = [Role::MultilineTextInput, Role::TextInput]
            .into_iter()
            .find_map(|role| h.query_by_role_and_label(role, "Edit").map(|n| n.rect().center()));
        click_at(&mut h, edit.expect("the balloon's own edit"));
        press_key(&mut h, egui::Key::End, egui::Modifiers::NONE);
        h.event(egui::Event::Text(" Balloon edit.".into()));
        crate::test_harness::frames(&mut h, 4);
        h.state_mut().run("view.commentsPane", serde_json::json!({"value": true})).unwrap();
        crate::test_harness::frames(&mut h, 4);
        let mut fields: Vec<egui::Rect> = Vec::new();
        for role in [Role::TextInput, Role::MultilineTextInput] {
            fields.extend(h.query_all_by_role_and_label(role, "Comment").map(|n| n.rect()));
        }
        fields.sort_by(|a, b| a.min.y.total_cmp(&b.min.y));
        click_at(&mut h, fields[1].center());
        press_key(&mut h, egui::Key::End, egui::Modifiers::NONE);
        h.event(egui::Event::Text(" Pane edit.".into()));
        crate::test_harness::frames(&mut h, 4);
        press_key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
        crate::test_harness::frames(&mut h, 2);
        click_page(&mut h);
        assert_eq!(text(&h, first), "First comment. Balloon edit.", "the balloon's edit is kept");
        assert_eq!(text(&h, second), "Second comment. Pane edit.", "the pane's edit is written");
    }
}

/// Right-clicking a style in the Styles pane opens its context menu without applying the style,
/// while a primary click applies it.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn right_clicking_a_style_in_styles_pane_opens_its_menu_without_applying_it() {
    use egui_kittest::kittest::Queryable;

    let app = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hello")), crate::Services::default());
    let mut fonts = false;
    let mut h = crate::test_harness::builder().with_size(egui::vec2(400.0, 1200.0)).build_ui_state(
        |ui, app: &mut crate::WordApp| {
            if !fonts {
                crate::app::fonts::install_ui_fonts(ui.ctx(), crate::i18n::Lang::EN);
                fonts = true;
                return;
            }
            super::styles(app, ui);
        },
        app,
    );
    h.run_steps(4);
    let undo_before = h.state().session.undo_depth();
    let style_at_caret = |app: &crate::WordApp| {
        wordcraft_engine::cmd::format::state(&app.session).get("style").and_then(serde_json::Value::as_str).unwrap_or_default().to_string()
    };
    assert_eq!(style_at_caret(h.state()), "Normal");

    let over_list = h.get_by_label("Manage Styles…").rect().center() + egui::vec2(0.0, 120.0);
    h.event(egui::Event::PointerMoved(over_list));
    h.run_steps(1);
    for _ in 0..40 {
        if h.query_by_label("Heading 1").is_some() {
            break;
        }
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -120.0),
            phase: egui::TouchPhase::Move,
            modifiers: Default::default(),
            source: egui::MouseWheelSource::Unknown,
        });
        h.run_steps(2);
    }

    h.get_by_label("Heading 1").click_secondary();
    h.run_steps(3);
    assert!(h.query_by_label("Modify…").is_some(), "right-clicking a style opens its context menu");
    assert_eq!(style_at_caret(h.state()), "Normal", "right-clicking must not apply the style");
    assert_eq!(h.state().session.undo_depth(), undo_before, "right-clicking leaves no undo step");

    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    h.get_by_label("Heading 1").click();
    h.run_steps(3);
    assert_eq!(style_at_caret(h.state()), "Heading1", "primary click applies the style");
}

/// #8254: inserting a new comment focuses its text field immediately so typing lands there, hides
/// Reply/Resolve until saved, and commits on Save.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn new_comment_focuses_its_field_and_saves_with_save_button() {
    use egui_kittest::kittest::Queryable;

    let mut app =
        crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Alpha paragraph one.")), crate::Services::default());
    app.session.view.comments_pane = true;
    app.run("select.text", serde_json::json!({"text": "Alpha"})).unwrap();
    let id = app.run("review.newComment", serde_json::json!({})).unwrap()["id"].as_u64().unwrap() as u32;
    let mut h = pane_harness(app);
    h.run_steps(3);
    assert!(h.query_by_label("Save").is_some(), "Save button shows on the new comment box");
    assert!(h.query_by_label("Reply").is_none(), "Reply stays hidden until the comment is saved");
    assert!(h.query_by_label("Resolve").is_none(), "Resolve stays hidden until the comment is saved");

    // Typing immediately after New Comment goes into the focused comment box without clicking it.
    h.event(egui::Event::Text("Review note".into()));
    h.run_steps(2);
    let part = h.state().session.doc.comments[&id].part;
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Part(part)), "", "draft is not saved until Save");

    h.get_by_label("Save").click();
    h.run_steps(3);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Part(part)), "Review note");
    assert!(h.query_by_label("Reply").is_some(), "Reply appears once the comment is saved");
    assert!(h.query_by_label("Resolve").is_some(), "Resolve appears once the comment is saved");
}

/// #8254: Undo writes a comment's unsaved draft first, so the text is its own step: Undo takes it
/// back, and Redo restores the comment with its text instead of an empty one.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn undo_keeps_an_unsaved_comment_draft_as_its_own_step() {
    let mut app =
        crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Alpha paragraph one.")), crate::Services::default());
    app.session.view.comments_pane = true;
    app.run("select.text", serde_json::json!({"text": "Alpha"})).unwrap();
    let id = app.run("review.newComment", serde_json::json!({})).unwrap()["id"].as_u64().unwrap() as u32;
    let mut h = pane_harness(app);
    h.run_steps(3);
    h.event(egui::Event::Text("Review note".into()));
    h.run_steps(2);
    let page = h.state().canvas.page_rects().next().map(|(_, r)| r.center()).expect("a page is shown");
    h.event(egui::Event::PointerMoved(page));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: page, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        crate::test_harness::frame(&mut h);
    }
    crate::test_harness::frames(&mut h, 3);
    let text = |h: &egui_kittest::Harness<'static, crate::WordApp>| {
        let doc = &h.state().session.doc;
        doc.comments.get(&id).map(|c| doc.plain_text(wordcraft_doc::StoryRef::Part(c.part)))
    };
    assert_eq!(text(&h), Some(String::new()), "leaving the field only keeps a draft");

    h.state_mut().run("edit.undo", serde_json::json!({})).unwrap();
    h.run_steps(2);
    assert_eq!(text(&h), Some(String::new()), "the first Undo takes back the text step, not the comment");
    h.state_mut().run("edit.redo", serde_json::json!({})).unwrap();
    h.run_steps(2);
    assert_eq!(text(&h).as_deref(), Some("Review note"), "Redo restores the typed text");
    h.state_mut().run("edit.undo", serde_json::json!({})).unwrap();
    h.state_mut().run("edit.undo", serde_json::json!({})).unwrap();
    assert_eq!(text(&h), None, "a second Undo removes the comment");
    h.state_mut().run("edit.redo", serde_json::json!({})).unwrap();
    h.state_mut().run("edit.redo", serde_json::json!({})).unwrap();
    assert_eq!(text(&h).as_deref(), Some("Review note"), "Redo brings the comment back with its text");
}

/// #8254: cancelling a brand-new empty comment discards the draft and removes the empty comment.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn cancelling_a_new_empty_comment_removes_it() {
    use egui_kittest::kittest::Queryable;

    let mut app =
        crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Alpha paragraph one.")), crate::Services::default());
    app.session.view.comments_pane = true;
    app.run("select.text", serde_json::json!({"text": "Alpha"})).unwrap();
    app.run("review.newComment", serde_json::json!({})).unwrap();
    let mut h = pane_harness(app);
    h.run_steps(3);
    h.event(egui::Event::Text("Discarded note".into()));
    h.run_steps(2);
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.state().session.doc.comments.is_empty(), "cancelling an unsaved new comment deletes it");
}

/// #8254: cancelling an edit on an existing (non-new) comment with empty saved text discards only
/// the draft and keeps the comment.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn cancelling_edit_on_existing_empty_comment_keeps_it() {
    use egui_kittest::kittest::Queryable;

    let mut app = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Alpha.")), crate::Services::default());
    app.run("select.text", serde_json::json!({"text": "Alpha"})).unwrap();
    // Scripted/existing comment with empty text (not tracked in `new_comments`).
    app.session.run("review.newComment", &serde_json::json!({"text": ""})).unwrap();
    app.session.view.comments_pane = true;
    let mut h = pane_harness(app);
    h.run_steps(3);
    h.get_by_label("Comment").click();
    h.run_steps(2);
    h.event(egui::Event::Text("Temporary edit".into()));
    h.run_steps(2);
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert_eq!(h.state().session.doc.comments.len(), 1, "existing comment is preserved on Cancel");
}

/// #8254: `pending_comment_focus` is keyed by document and `new_comments` entries are pruned when
/// their document closes.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn comment_tracking_is_scoped_per_document_and_pruned_on_close() {
    let mut app = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Doc one.")), crate::Services::default());
    app.session.view.comments_pane = true;
    app.run("select.text", serde_json::json!({"text": "Doc"})).unwrap();
    let doc1 = app.session.document_id();
    let id1 = app.run("review.newComment", serde_json::json!({})).unwrap()["id"].as_u64().unwrap() as u32;
    assert_eq!(app.canvas.pending_comment_focus, Some((doc1, id1)));
    assert!(app.canvas.new_comments.contains(&(doc1, id1)));

    // Open a second document, create a comment with the same numeric id (`1`), and check focus/tracking isolation.
    app.run("file.new", serde_json::json!({})).unwrap();
    let doc2 = app.session.document_id();
    assert_ne!(doc1, doc2);
    app.run("text.insert", serde_json::json!({"text": "Doc two."})).unwrap();
    app.run("select.text", serde_json::json!({"text": "Doc"})).unwrap();
    let id2 = app.session.run("review.newComment", &serde_json::json!({"text": ""})).unwrap()["id"].as_u64().unwrap() as u32;
    assert_eq!(id1, id2);
    // Even if doc1's pending focus were still set, doc2 must not match it; closing doc1 prunes doc1's entries.
    app.canvas.pending_comment_focus = Some((doc1, id1));
    app.session.close_document(doc1).unwrap();
    app.prune_comment_tracking();
    assert!(!app.canvas.new_comments.contains(&(doc1, id1)), "closed document's new_comments entry is pruned");
    assert_eq!(app.canvas.pending_comment_focus, None, "closed document's pending focus is cleared");
}

/// #8138: middle-clicking a style in the Styles pane applies nothing, leaves no undo step and
/// keeps the keyboard focus where it was, while a primary click applies the style.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn middle_clicking_a_style_in_styles_pane_applies_nothing() {
    use egui_kittest::kittest::Queryable;

    let app = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hello")), crate::Services::default());
    let mut fonts = false;
    let mut h = crate::test_harness::builder().with_size(egui::vec2(400.0, 1200.0)).build_ui_state(
        |ui, app: &mut crate::WordApp| {
            if !fonts {
                crate::app::fonts::install_ui_fonts(ui.ctx(), crate::i18n::Lang::EN);
                fonts = true;
                return;
            }
            super::styles(app, ui);
        },
        app,
    );
    h.run_steps(4);
    let undo_before = h.state().session.undo_depth();
    let style_at_caret = |app: &crate::WordApp| {
        wordcraft_engine::cmd::format::state(&app.session).get("style").and_then(serde_json::Value::as_str).unwrap_or_default().to_string()
    };
    assert_eq!(style_at_caret(h.state()), "Normal");

    let over_list = h.get_by_label("Manage Styles…").rect().center() + egui::vec2(0.0, 120.0);
    h.event(egui::Event::PointerMoved(over_list));
    h.run_steps(1);
    for _ in 0..40 {
        if h.query_by_label("Heading 1").is_some() {
            break;
        }
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -120.0),
            phase: egui::TouchPhase::Move,
            modifiers: Default::default(),
            source: egui::MouseWheelSource::Unknown,
        });
        h.run_steps(2);
    }

    h.get_by_label("Manage Styles…").focus();
    h.run_steps(2);
    h.get_by_label("Heading 1").click_button(egui::PointerButton::Middle);
    h.run_steps(3);
    assert_eq!(style_at_caret(h.state()), "Normal", "middle-clicking must not apply the style");
    assert_eq!(h.state().session.undo_depth(), undo_before, "middle-clicking leaves no undo step");
    assert!(h.get_by_label("Manage Styles…").is_focused(), "middle-clicking leaves the keyboard focus where it was");

    h.get_by_label("Heading 1").click();
    h.run_steps(3);
    assert_eq!(style_at_caret(h.state()), "Heading1", "primary click applies the style");
}
