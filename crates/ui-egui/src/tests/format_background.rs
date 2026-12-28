//! Draw › Edit › Format Background drives the page's fill through its pane, one undo step an Apply.

use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;

use crate::WordApp;

/// An app whose document is one paragraph, with the Format Background pane open.
fn app_with_pane() -> egui_kittest::Harness<'static, WordApp> {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Background")), Default::default());
    a.run("view.formatBackgroundPane", json!({"value": true})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    crate::test_harness::frames(&mut h, 3);
    h
}

#[test]
fn the_pane_applies_a_gradient_then_a_pattern_as_one_step_each() {
    let mut h = app_with_pane();
    assert!(h.state().session.view.format_background_pane, "the ribbon's command opened the pane");
    h.get_by_label("Gradient").click();
    crate::test_harness::frames(&mut h, 2);
    // The preview shows the page; Apply writes the fill.
    let depth = h.state().session.undo_depth();
    h.get_by_label("Apply").click();
    crate::test_harness::frames(&mut h, 3);
    let g = h.state().session.doc.settings.page_gradient.clone().expect("gradient applied");
    assert!(g.stops.len() >= 2);
    assert_eq!(h.state().session.undo_depth(), depth + 1, "one undo step");

    h.get_by_label("Pattern").click();
    crate::test_harness::frames(&mut h, 2);
    h.get_by_label("10%").click();
    crate::test_harness::frames(&mut h, 2);
    let depth = h.state().session.undo_depth();
    h.get_by_label("Apply").click();
    crate::test_harness::frames(&mut h, 3);
    let p = h.state().session.doc.settings.page_pattern.clone().expect("pattern applied");
    assert_eq!(p.preset, "pct10");
    assert_eq!(h.state().session.undo_depth(), depth + 1);

    // Undo takes the pattern off and leaves the gradient, the pane reading the document's fill.
    assert!(h.state_mut().session.undo());
    crate::test_harness::frames(&mut h, 2);
    assert!(h.state().session.doc.settings.page_pattern.is_none());
    assert!(h.state().session.doc.settings.page_gradient.is_some());
}

#[test]
fn close_hides_the_pane_and_reset_reads_the_document_again() {
    let mut h = app_with_pane();
    h.get_by_label("Solid").click();
    crate::test_harness::frames(&mut h, 2);
    // Reset before Apply: nothing in the document changed, so no undo step was added.
    let depth = h.state().session.undo_depth();
    h.get_by_label("Reset").click();
    crate::test_harness::frames(&mut h, 2);
    assert_eq!(h.state().session.undo_depth(), depth);
    // The pane's own Close and the host's close control share the label; either closes it.
    h.get_all_by_label("Close").next().expect("a Close control").click();
    crate::test_harness::frames(&mut h, 2);
    assert!(!h.state().session.view.format_background_pane);
}

/// A new picture pick lands in the draft as the bytes it read.
#[test]
fn a_new_picture_pick_lands_in_the_draft() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Background")), Default::default());
    a.ctx = Some(egui::Context::default());
    let path = std::env::temp_dir().join(format!("wordcraft-bg-pick-lands-{}.png", std::process::id()));
    std::fs::write(&path, crate::paste_picture::png_from_rgba(4, 4, vec![200; 4 * 4 * 4]).unwrap()).unwrap();
    a.finish_pick(crate::file_dialogs::AfterPick::BackgroundPicture, Some(path.to_string_lossy().into_owned()), None)
        .expect("the pick lands in the draft");
    let _ = std::fs::remove_file(&path);
    assert!(
        matches!(a.background.fill, crate::format_background::DraftFill::Picture { ref data, .. } if data.is_some()),
        "the new pick is the draft"
    );
}

/// Two pictures of the same length get different thumbnail cache keys: the head of a PNG is its
/// signature and header, so sampling only the head would show the first one's thumbnail.
#[test]
fn same_length_picture_data_gets_a_different_cache_key() {
    let key = |data: Option<&[u8]>, media: &Option<String>| crate::format_background::picture_cache_key(data, media, 7, |_| 11);
    let no_media: Option<String> = None;
    let a = b"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==".to_vec();
    let mut b = a.clone();
    let last = b.len() - 1;
    b[last] ^= 1;
    assert_eq!(a.len(), b.len());
    assert_ne!(key(Some(&a), &no_media), key(Some(&b), &no_media), "the tails differ");
    assert_eq!(key(Some(&a), &no_media), key(Some(&a), &no_media), "the same data keeps its cache");
    // A byte outside the sampled head, middle and tail still changes the key: the whole data is
    // hashed, not three windows that two different pictures can share.
    let mut interior = a.clone();
    interior[30] ^= 1;
    assert_eq!(interior.len(), a.len());
    assert_ne!(key(Some(&interior), &no_media), key(Some(&a), &no_media), "an interior byte differs");
    assert_eq!(key(None, &Some("m.png".to_string())), Some("media:7:m.png:11".to_string()));
    // The media fallback is scoped: another document, or replaced bytes under one key, can't
    // serve the first document's cached texture.
    assert_ne!(
        key(None, &Some("m.png".to_string())),
        crate::format_background::picture_cache_key(None, &Some("m.png".to_string()), 8, |_| 11),
        "another document gets its own cache"
    );
    assert_ne!(
        key(None, &Some("m.png".to_string())),
        crate::format_background::picture_cache_key(None, &Some("m.png".to_string()), 7, |_| 12),
        "replaced bytes under one key get their own cache"
    );
}

/// Apply carries the document's whole stop list: a multi-stop gradient keeps its interior colours
/// and per-stop transparencies, and only the endpoint pickers and the slider change it.
#[test]
fn apply_keeps_a_multi_stop_gradient() {
    use wordcraft_doc::fill::{Gradient, GradientFlip, GradientKind};
    use wordcraft_doc::wordart::GradStop;
    let mut d = wordcraft_doc::Document::new();
    d.settings.page_gradient = Some(Gradient {
        stops: vec![
            GradStop { pos: 0.0, color: wordcraft_doc::Rgb(255, 0, 0), transparency: 10.0 },
            GradStop { pos: 50.0, color: wordcraft_doc::Rgb(0, 255, 0), transparency: 20.0 },
            GradStop { pos: 100.0, color: wordcraft_doc::Rgb(0, 0, 255), transparency: 30.0 },
        ],
        kind: GradientKind::Linear { angle: 90.0, scaled: false },
        tile: None,
        rot_with_shape: false,
        flip: GradientFlip::None,
    });
    let draft = crate::format_background::Draft::from_doc(&d);
    let params = draft.params();
    let stops = params["stops"].as_array().expect("the stops are passed, not only the endpoints");
    assert_eq!(stops.len(), 3);
    assert_eq!((stops[1]["color"].as_str(), stops[1]["transparency"].as_f64()), (Some("00FF00"), Some(20.0)));
    // Moving an endpoint's colour leaves the interior stop alone.
    let mut edited = draft.clone();
    if let crate::format_background::DraftFill::Gradient { start, .. } = &mut edited.fill {
        *start = wordcraft_doc::Rgb(1, 2, 3);
    }
    let params = edited.params();
    assert_eq!(params["stops"][0]["color"].as_str(), Some("010203"));
    assert_eq!(params["stops"][1]["color"].as_str(), Some("00FF00"), "the middle stop is untouched");
    // An untouched slider leaves every stop's own transparency alone.
    assert_eq!(params["stops"][1]["transparency"].as_f64(), Some(20.0), "the mean is shown, not applied");
    // Moving the slider moves every stop, and moving it back again still counts as an edit: the
    // draft is not silently restored to the document's old values.
    if let crate::format_background::DraftFill::Gradient { transparency, transparency_touched, .. } = &mut edited.fill {
        *transparency = 60.0;
        *transparency_touched = true;
    }
    let params = edited.params();
    assert!(params["stops"].as_array().is_some_and(|s| s.iter().all(|s| s["transparency"].as_f64() == Some(60.0))), "{params}");
    if let crate::format_background::DraftFill::Gradient { transparency, .. } = &mut edited.fill {
        *transparency = 20.0;
    }
    let params = edited.params();
    assert!(
        params["stops"].as_array().is_some_and(|s| s.iter().all(|s| s["transparency"].as_f64() == Some(20.0))),
        "back to 20 applies 20 everywhere: {params}"
    );
}

/// An existing picture placement the command schema doesn't name (`stretch`, an older file's
/// value) is not sent back: Apply keeps the document's own placement instead of failing, while
/// the pane's Tile toggle still sends its explicit change.
#[test]
fn a_stretch_picture_placement_applies_without_an_invalid_type() {
    let mut d = wordcraft_doc::Document::new();
    d.media.insert("bg.png".into(), std::sync::Arc::new(crate::paste_picture::png_from_rgba(4, 4, vec![200; 4 * 4 * 4]).unwrap()));
    d.settings.page_picture =
        Some(wordcraft_doc::PagePicture { media: "bg.png".into(), fill_type: "stretch".into(), title: String::new(), transparency: 0.0 });
    let draft = crate::format_background::Draft::from_doc(&d);
    let params = draft.params();
    assert!(params.get("type").is_none(), "an unnamed existing placement is omitted: {params}");
    let mut a = WordApp::new(wordcraft_engine::Session::new(d), Default::default());
    a.run("design.pageFill", params).expect("changing only transparency applies to a stretch picture");
    let pic = a.session.doc.settings.page_picture.as_ref().expect("picture kept");
    assert_eq!(pic.fill_type, "stretch", "the document's own placement is preserved");

    let mut tile = crate::format_background::Draft::from_doc(&a.session.doc);
    if let crate::format_background::DraftFill::Picture { fill_type, .. } = &mut tile.fill {
        *fill_type = "tile".into();
    }
    let params = tile.params();
    assert_eq!(params["type"].as_str(), Some("tile"), "an explicit placement change is sent: {params}");
    a.run("design.pageFill", params).expect("the explicit placement applies");
    assert_eq!(a.session.doc.settings.page_picture.as_ref().map(|p| p.fill_type.as_str()), Some("tile"));
}

/// A path gradient keeps its kind, tile, flip and rotation on Apply: the pane sends no angle for
/// it, so editing a colour cannot turn it into a linear gradient or drop its geometry.
#[test]
fn apply_keeps_a_path_gradients_geometry() {
    use wordcraft_doc::fill::{Gradient, GradientFlip, GradientKind, PathShape};
    use wordcraft_doc::wordart::GradStop;
    let mut d = wordcraft_doc::Document::new();
    d.settings.page_gradient = Some(Gradient {
        stops: vec![
            GradStop { pos: 0.0, color: wordcraft_doc::Rgb(255, 0, 0), transparency: 0.0 },
            GradStop { pos: 100.0, color: wordcraft_doc::Rgb(0, 0, 255), transparency: 0.0 },
        ],
        kind: GradientKind::Path { shape: PathShape::Circle, focus: [40.0, 40.0, 40.0, 40.0] },
        tile: Some([5.0, 5.0, 90.0, 90.0]),
        rot_with_shape: true,
        flip: GradientFlip::X,
    });
    let draft = crate::format_background::Draft::from_doc(&d);
    let params = draft.params();
    assert!(params.get("angle").is_none(), "a path gradient has no angle to send: {params}");
    assert_eq!(params["fill"].as_str(), Some("gradient"));
    // A linear gradient still sends its angle.
    let mut linear = d.clone();
    if let Some(g) = &mut linear.settings.page_gradient {
        g.kind = GradientKind::Linear { angle: 270.0, scaled: true };
    }
    let params = crate::format_background::Draft::from_doc(&linear).params();
    assert_eq!(params["angle"].as_f64(), Some(270.0));
}

/// The draft preview paints the stops Apply sends: the document's interior stops with the
/// endpoint pickers over them, not just the two endpoints.
#[test]
fn preview_paints_the_multi_stop_gradient_apply_sends() {
    use wordcraft_doc::wordart::GradStop;
    let stops = vec![
        GradStop { pos: 0.0, color: wordcraft_doc::Rgb(255, 0, 0), transparency: 0.0 },
        GradStop { pos: 50.0, color: wordcraft_doc::Rgb(0, 255, 0), transparency: 0.0 },
        GradStop { pos: 100.0, color: wordcraft_doc::Rgb(0, 0, 255), transparency: 0.0 },
    ];
    let painted = crate::format_background::Draft::gradient_stops(&stops, wordcraft_doc::Rgb(1, 2, 3), wordcraft_doc::Rgb(4, 5, 6), 0.0, false);
    assert_eq!(painted.len(), 3, "the interior stop survives");
    assert_eq!(
        (painted[0].color, painted[1].color, painted[2].color),
        (wordcraft_doc::Rgb(1, 2, 3), wordcraft_doc::Rgb(0, 255, 0), wordcraft_doc::Rgb(4, 5, 6))
    );
    // Fewer than two document stops fall back to the two endpoints.
    let fallback = crate::format_background::Draft::gradient_stops(&[], wordcraft_doc::Rgb::BLACK, wordcraft_doc::Rgb::WHITE, 25.0, false);
    assert_eq!(fallback.iter().map(|s| s.pos).collect::<Vec<_>>(), [0.0, 100.0]);
}

/// A close and a reopen queued before one draw still end the draft: the reopened pane reads the
/// document's fill again instead of keeping an unsaved change made before the close.
#[test]
fn a_close_queued_before_a_reopen_still_forgets_the_draft() {
    let mut h = app_with_pane();
    h.state_mut().background.fill = crate::format_background::DraftFill::Solid { color: wordcraft_doc::Rgb(9, 9, 9) };
    h.state_mut().run("view.formatBackgroundPane", json!({"value": false})).unwrap();
    h.state_mut().run("view.formatBackgroundPane", json!({"value": true})).unwrap();
    crate::test_harness::frames(&mut h, 2);
    assert!(h.state().session.view.format_background_pane, "the pane is open again");
    assert!(
        !matches!(h.state().background.fill, crate::format_background::DraftFill::Solid { color } if color == wordcraft_doc::Rgb(9, 9, 9)),
        "the reopened pane reads the document's fill: {:?}",
        h.state().background.fill
    );
}

/// A pattern swatch reports its state as selected, not as disabled: every swatch but one would
/// otherwise be announced greyed out to a screen reader while still clickable.
#[test]
fn unselected_pattern_swatches_are_not_reported_disabled() {
    let mut h = app_with_pane();
    h.get_by_label("Pattern").click();
    crate::test_harness::frames(&mut h, 3);
    let swatch = h.get_by_label("Light horizontal");
    assert!(!swatch.accesskit_node().is_disabled(), "an unselected swatch is clickable, not disabled");
}
