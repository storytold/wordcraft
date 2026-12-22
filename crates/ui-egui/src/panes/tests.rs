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
    for (a, b) in &s.find.results {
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
    use egui_kittest::kittest::{NodeT, Queryable};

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

    /// Enter starts a new line in a comment's field and writes nothing; leaving the field writes the edit, both lines,
    /// as one undo step.
    #[test]
    fn enter_starts_a_new_line_in_a_comment_and_leaving_writes_it_once() {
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
        let doc = &h.state().session.doc;
        let text = doc.comments.values().next().map(|c| doc.plain_text(wordcraft_doc::StoryRef::Part(c.part))).unwrap_or_default();
        assert_eq!(text, "Parent comment. Edited.\nSecond line.", "leaving the field wrote both lines");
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

        // 2. Reply draft also stays uncommitted and undo depth unchanged on refused resolve.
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
        let page = h.state().canvas.page_rects().next().map(|(_, r)| r.center()).expect("a page is shown");
        click_at(&mut h, page);
        assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Part(h.state().session.doc.comments[&new_id].part)), "Pane note");
    }

    /// #10944: the Comments pane header shows the thread count and filters between All, Active only,
    /// and Resolved only threads.
    #[test]
    fn comments_pane_filters_active_and_resolved_threads_and_shows_count() {
        let mut h = pane(&["Open note".to_owned(), "Done note".to_owned()]);
        let ids: Vec<u32> = {
            let mut v: Vec<u32> = h.state().session.doc.comments.keys().copied().collect();
            v.sort_unstable();
            v
        };
        h.state_mut().run("review.resolveComment", serde_json::json!({"id": ids[1], "value": true})).unwrap();
        crate::test_harness::frames(&mut h, 3);

        let visible_comments = |h: &H| -> Vec<String> {
            [Role::MultilineTextInput, Role::TextInput]
                .into_iter()
                .flat_map(|role| h.query_all_by_role_and_label(role, "Comment").filter_map(|n| n.value()).collect::<Vec<_>>())
                .collect()
        };
        let pick_filter = |h: &mut H, option: &str| {
            let btn = h.get_by_role_and_label(Role::Button, "Filter comments").rect().center();
            click_at(h, btn);
            crate::test_harness::frames(h, 2);
            let item = h.get_by_label(option).rect().center();
            click_at(h, item);
            crate::test_harness::frames(h, 3);
        };

        assert!(h.query_by_label("2 items").is_some(), "header shows total thread count");
        assert_eq!(visible_comments(&h).len(), 2);

        pick_filter(&mut h, "Active only");
        assert!(h.query_by_label("1 item").is_some(), "Active only updates count");
        assert_eq!(visible_comments(&h), vec!["Open note"]);

        pick_filter(&mut h, "Resolved only");
        assert!(h.query_by_label("1 item").is_some(), "Resolved only updates count");
        assert_eq!(visible_comments(&h), vec!["Done note"]);

        pick_filter(&mut h, "Reset all");
        assert!(h.query_by_label("2 items").is_some(), "Reset all restores all threads");
        assert_eq!(visible_comments(&h).len(), 2);
    }

    /// #10944: a thread with multiple replies collapses intermediate replies behind a clickable
    /// "N more replies" button while keeping the root and latest reply visible.
    #[test]
    fn comments_pane_collapses_intermediate_replies_and_expands_on_click() {
        let mut h = pane(&["Root comment".to_owned()]);
        let root = *h.state().session.doc.comments.keys().next().unwrap();
        for text in ["Reply 1", "Reply 2", "Reply 3"] {
            h.state_mut().run("review.reply", serde_json::json!({"id": root, "text": text})).unwrap();
        }
        crate::test_harness::frames(&mut h, 3);

        let visible_comments = |h: &H| -> Vec<String> {
            [Role::MultilineTextInput, Role::TextInput]
                .into_iter()
                .flat_map(|role| h.query_all_by_role_and_label(role, "Comment").filter_map(|n| n.value()).collect::<Vec<_>>())
                .collect()
        };

        let collapsed = visible_comments(&h);
        assert!(collapsed.contains(&"Root comment".to_owned()), "root is visible: {collapsed:?}");
        assert!(collapsed.contains(&"Reply 3".to_owned()), "latest reply is visible: {collapsed:?}");
        assert!(!collapsed.contains(&"Reply 1".to_owned()), "intermediate reply 1 starts collapsed: {collapsed:?}");
        assert!(!collapsed.contains(&"Reply 2".to_owned()), "intermediate reply 2 starts collapsed: {collapsed:?}");

        let expand = h.get_by_role_and_label(Role::Button, "2 more replies").rect().center();
        click_at(&mut h, expand);
        crate::test_harness::frames(&mut h, 3);

        let expanded = visible_comments(&h);
        assert!(expanded.contains(&"Reply 1".to_owned()) && expanded.contains(&"Reply 2".to_owned()) && expanded.contains(&"Reply 3".to_owned()));
        assert!(h.query_by_role_and_label(Role::Button, "Hide replies").is_some(), "expanded thread offers Hide replies");
    }

    /// Replies to replies (A -> B -> C) stay grouped under A and appear on expand, and an
    /// unresolved reply under a resolved root remains editable while Reopen stays accessible.
    #[test]
    fn comments_pane_keeps_nested_replies_visible_and_editable_when_root_resolved() {
        let mut h = pane(&["Root A".to_owned()]);
        let root_a = *h.state().session.doc.comments.keys().next().unwrap();
        h.state_mut().run("review.resolveComment", serde_json::json!({"id": root_a, "value": true})).unwrap();
        let reply_b = h.state_mut().run("review.reply", serde_json::json!({"id": root_a, "text": "Reply B"})).unwrap()["id"].as_u64().unwrap() as u32;
        h.state_mut().run("review.reply", serde_json::json!({"id": reply_b, "text": "Reply C"})).unwrap();
        crate::test_harness::frames(&mut h, 3);

        let visible_comments = |h: &H| -> Vec<String> {
            [Role::MultilineTextInput, Role::TextInput]
                .into_iter()
                .flat_map(|role| h.query_all_by_role_and_label(role, "Comment").filter_map(|n| n.value()).collect::<Vec<_>>())
                .collect()
        };

        let collapsed = visible_comments(&h);
        assert!(collapsed.contains(&"Root A".to_owned()), "root A is visible: {collapsed:?}");
        assert!(collapsed.contains(&"Reply C".to_owned()), "leaf reply C is visible when collapsed: {collapsed:?}");
        assert!(!collapsed.contains(&"Reply B".to_owned()), "intermediate reply B is collapsed: {collapsed:?}");

        let expand = h.get_by_role_and_label(Role::Button, "1 more reply").rect().center();
        click_at(&mut h, expand);
        crate::test_harness::frames(&mut h, 3);

        let expanded = visible_comments(&h);
        assert!(expanded.contains(&"Reply B".to_owned()) && expanded.contains(&"Reply C".to_owned()), "expanding A shows both B and C: {expanded:?}");
        assert!(h.query_by_role_and_label(Role::Button, "Reopen").is_some(), "Reopen remains accessible for resolved root");

        // Unresolved Reply B under resolved Root A must remain editable.
        let reply_b_field = field_lines(&h, "Comment", "Reply B").0.center();
        click_at(&mut h, reply_b_field);
        press_key(&mut h, egui::Key::End);
        type_text(&mut h, " edited");
        let page = h.state().canvas.page_rects().next().map(|(_, r)| r.center()).expect("a page is shown");
        click_at(&mut h, page);
        let doc = &h.state().session.doc;
        assert_eq!(doc.plain_text(wordcraft_doc::StoryRef::Part(doc.comments[&reply_b].part)), "Reply B edited");
    }

    /// Hide replies is disabled while an intermediate reply holds an uncommitted draft so the
    /// draft stays visible; once committed, Hide replies works again.
    #[test]
    fn comments_pane_disables_hide_replies_while_intermediate_draft_pins_expansion() {
        let mut h = pane(&["Root comment".to_owned()]);
        let root = *h.state().session.doc.comments.keys().next().unwrap();
        for text in ["Reply 1", "Reply 2", "Reply 3"] {
            h.state_mut().run("review.reply", serde_json::json!({"id": root, "text": text})).unwrap();
        }
        crate::test_harness::frames(&mut h, 3);

        let expand = h.get_by_role_and_label(Role::Button, "2 more replies").rect().center();
        click_at(&mut h, expand);
        crate::test_harness::frames(&mut h, 3);

        let reply1_field = field_lines(&h, "Comment", "Reply 1").0.center();
        click_at(&mut h, reply1_field);
        press_key(&mut h, egui::Key::End);
        type_text(&mut h, " draft");
        assert!(crate::panes::has_comment_drafts(h.state()));

        let hide = h.get_by_role_and_label(Role::Button, "Hide replies");
        assert!(hide.accesskit_node().is_disabled(), "Hide replies must be disabled while an intermediate draft pins expansion");
        let hide_center = hide.rect().center();
        click_at(&mut h, hide_center);
        crate::test_harness::frames(&mut h, 3);
        assert!(
            [Role::MultilineTextInput, Role::TextInput]
                .into_iter()
                .flat_map(|role| h.query_all_by_role_and_label(role, "Comment").filter_map(|n| n.value()).collect::<Vec<_>>())
                .any(|v| v == "Reply 1 draft"),
            "intermediate draft remains visible"
        );

        let page = h.state().canvas.page_rects().next().map(|(_, r)| r.center()).expect("a page is shown");
        click_at(&mut h, page);
        crate::test_harness::frames(&mut h, 3);
        let hide = h.get_by_role_and_label(Role::Button, "Hide replies");
        assert!(!hide.accesskit_node().is_disabled(), "Hide replies re-enables after draft commits");
        let hide_center = hide.rect().center();
        click_at(&mut h, hide_center);
        crate::test_harness::frames(&mut h, 3);
        assert!(h.query_by_role_and_label(Role::Button, "2 more replies").is_some(), "thread collapses once unpinned");
    }

    /// Creating a new comment while Resolved only is active resets the filter so the new
    /// unresolved comment is visible and receives focus.
    #[test]
    fn comments_pane_new_comment_reveals_and_focuses_under_resolved_only_filter() {
        let mut h = pane(&["Done note".to_owned()]);
        let done_id = *h.state().session.doc.comments.keys().next().unwrap();
        h.state_mut().run("review.resolveComment", serde_json::json!({"id": done_id, "value": true})).unwrap();
        crate::test_harness::frames(&mut h, 3);

        let btn = h.get_by_role_and_label(Role::Button, "Filter comments").rect().center();
        click_at(&mut h, btn);
        crate::test_harness::frames(&mut h, 2);
        let resolved_only = h.get_by_label("Resolved only").rect().center();
        click_at(&mut h, resolved_only);
        crate::test_harness::frames(&mut h, 3);
        assert!(h.query_by_label("1 item").is_some());

        let before_ids: std::collections::BTreeSet<u32> = h.state().session.doc.comments.keys().copied().collect();
        let new_btn = h.get_by_role_and_label(Role::Button, "New Comment").rect().center();
        click_at(&mut h, new_btn);
        crate::test_harness::frames(&mut h, 3);

        let new_id = h.state().session.doc.comments.keys().copied().find(|id| !before_ids.contains(id)).expect("new comment created");
        assert!(
            h.query_by_label("2 items").is_some(),
            "incompatible Resolved only filter reset so new comment is shown: {}",
            h.state().session.doc.comments.len()
        );
        type_text(&mut h, "Fresh note");
        let focused_new = [Role::MultilineTextInput, Role::TextInput]
            .into_iter()
            .any(|role| h.query_all_by_role_and_label(role, "Comment").any(|n| n.value().as_deref() == Some("Fresh note") && n.is_focused()));
        assert!(focused_new, "the newly created comment field received focus");
        let page = h.state().canvas.page_rects().next().map(|(_, r)| r.center()).expect("a page is shown");
        click_at(&mut h, page);
        assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Part(h.state().session.doc.comments[&new_id].part)), "Fresh note");
    }

    /// #10944: the active thread card shows the inline Reply box, Reply and Delete actions while
    /// inactive cards stay compact with Resolve/Reopen reachable; clicking an inactive card makes it active.
    #[test]
    fn comments_pane_active_and_inactive_card_presentation() {
        let mut h = pane(&["First thread".to_owned(), "Second thread".to_owned()]);
        let card_rects = |h: &H| -> Vec<egui::Rect> {
            let mut rects: Vec<egui::Rect> = h.query_all_by_role_and_label(Role::Group, "WordCraft User").map(|n| n.rect()).collect();
            rects.sort_by(|a, b| a.min.y.total_cmp(&b.min.y));
            rects
        };
        let rect_contains = |outer: egui::Rect, inner: egui::Rect| -> bool { outer.expand(1.0).contains_rect(inner) };

        let cards = card_rects(&h);
        assert_eq!(cards.len(), 2, "two thread cards shown");
        assert!(cards[0].height() > cards[1].height(), "active card is taller than compact inactive card: {:?} vs {:?}", cards[0], cards[1]);

        let reply_boxes = fields(&h, "Reply");
        assert_eq!(reply_boxes.len(), 1, "only the active card shows an inline Reply box");
        assert!(rect_contains(cards[0], reply_boxes[0]), "inline Reply box is inside the active first card");

        let reply_btns: Vec<egui::Rect> = h.query_all_by_role_and_label(Role::Button, "Reply").map(|n| n.rect()).collect();
        assert_eq!(reply_btns.len(), 1, "only the active card shows Reply button");
        assert!(rect_contains(cards[0], reply_btns[0]));

        let delete_btns: Vec<egui::Rect> = h.query_all_by_role_and_label(Role::Button, "Delete").map(|n| n.rect()).collect();
        assert_eq!(delete_btns.len(), 1, "only the active card shows Delete button");
        assert!(rect_contains(cards[0], delete_btns[0]));

        let resolve_btns: Vec<egui::Rect> = h.query_all_by_role_and_label(Role::Button, "Resolve").map(|n| n.rect()).collect();
        assert_eq!(resolve_btns.len(), 2, "Resolve/Reopen stays reachable for every thread");
        assert!(resolve_btns.iter().any(|r| rect_contains(cards[0], *r)));
        assert!(resolve_btns.iter().any(|r| rect_contains(cards[1], *r)));

        // Click on the inactive second card's author header (card surface) to make it active.
        let second_author = h
            .query_all_by_label("WordCraft User")
            .filter(|n| n.accesskit_node().role() != Role::Group && rect_contains(cards[1], n.rect()))
            .map(|n| n.rect().center())
            .next()
            .expect("second card author header");
        click_at(&mut h, second_author);
        crate::test_harness::frames(&mut h, 3);

        let cards = card_rects(&h);
        assert!(
            cards[1].height() > cards[0].height(),
            "newly active second card is now taller than compact first card: {:?} vs {:?}",
            cards[1],
            cards[0]
        );
        let reply_boxes = fields(&h, "Reply");
        assert_eq!(reply_boxes.len(), 1);
        assert!(rect_contains(cards[1], reply_boxes[0]), "inline Reply box moved to second card");
        let delete_btns: Vec<egui::Rect> = h.query_all_by_role_and_label(Role::Button, "Delete").map(|n| n.rect()).collect();
        assert_eq!(delete_btns.len(), 1);
        assert!(rect_contains(cards[1], delete_btns[0]), "Delete moved to second card");
        let resolve_btns: Vec<egui::Rect> = h.query_all_by_role_and_label(Role::Button, "Resolve").map(|n| n.rect()).collect();
        assert_eq!(resolve_btns.len(), 2, "Resolve/Reopen remains reachable on both cards after switching");
    }

    /// Balloon and pane share the same descendant-inclusive message ordering: editing a direct reply
    /// after a nested reply binds and saves the draft to the right comment without touching the nested reply.
    #[test]
    fn nested_reply_and_direct_reply_share_consistent_balloon_and_pane_ordinals() {
        use crate::{Services, WordApp};
        use serde_json::json;
        use wordcraft_doc::Document;
        use wordcraft_engine::Session;

        let mut app = WordApp::new(Session::new(Document::from_text("Hello world")), Services::default());
        app.run("select.text", json!({"text": "Hello"})).unwrap();
        let a = app.run("review.newComment", json!({"text": "Root A"})).unwrap()["id"].as_u64().unwrap() as u32;
        let b = app.run("review.reply", json!({"id": a, "text": "Reply B"})).unwrap()["id"].as_u64().unwrap() as u32;
        let c = app.run("review.reply", json!({"id": b, "text": "Nested C"})).unwrap()["id"].as_u64().unwrap() as u32;
        let d = app.run("review.reply", json!({"id": a, "text": "Reply D"})).unwrap()["id"].as_u64().unwrap() as u32;

        assert_eq!(crate::panes::thread_message_ids(&app.session.doc, a), vec![a, b, c, d]);
        assert_eq!(crate::panes::thread_message_id(&app.session.doc, a, 2), Some(c));
        assert_eq!(crate::panes::thread_message_id(&app.session.doc, a, 3), Some(d));

        app.canvas.comments.edit(craft::review::ThreadId(u64::from(a)), 3, "Edited D".to_owned());
        crate::panes::bind_balloon_comment_draft(&mut app);
        assert_eq!(app.canvas.comment_draft_id, Some(d));
        crate::panes::reconcile_active_comment_draft(&mut app);
        assert_eq!(app.canvas.comments.editing.as_ref().map(|(t, i, _)| (t.0, *i)), Some((u64::from(a), 3)));

        crate::panes::commit_comment(&mut app, d).unwrap();
        let text_of = |id: u32| app.session.doc.plain_text(wordcraft_doc::StoryRef::Part(app.session.doc.comments[&id].part));
        assert_eq!(text_of(d), "Edited D");
        assert_eq!(text_of(c), "Nested C");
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
