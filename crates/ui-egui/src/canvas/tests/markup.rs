//! Tests of the page's markup surfaces: the rulers, the comment balloons and the context menu,
//! each driven through the app frame by access name and pointer, as a person would.

use super::*;
use crate::table_resize::tests::{H, cell, screen, steps, table_window};
use egui_kittest::kittest::Queryable;

/// A harness around `a` that runs the app's frame at the default step time, after six frames
/// that settle layout.
fn window(a: WordApp) -> H {
    window_dt(a, None)
}

/// [`window`] with a chosen step time (the time one frame adds), for gestures whose outcome
/// depends on how long frames last.
fn window_dt(a: WordApp, dt: Option<f32>) -> H {
    sized_window(a, egui::vec2(1440.0, 900.0), dt, 6)
}

/// A harness around `a` in a window of `size`, with step time `dt` (the default when `None`),
/// after `settle` frames: a smaller window and fewer frames keep a test that needs little of
/// the window fast.
fn sized_window(a: WordApp, size: egui::Vec2, dt: Option<f32>, settle: usize) -> H {
    let mut b = crate::test_harness::builder().with_size(size);
    if settle == 0 {
        // Stop kittest's build-time settle loop after one step when the caller wants zero settle frames.
        b = b.with_max_steps(0);
    }
    if let Some(dt) = dt {
        b = b.with_step_dt(dt);
    }
    let mut h = b.build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    steps(&mut h, settle);
    h
}

/// A pointer button event at `at`.
fn button(at: Pos2, button: egui::PointerButton, pressed: bool) -> egui::Event {
    egui::Event::PointerButton { pos: at, button, pressed, modifiers: Default::default() }
}

/// A primary click at `at` (press and release a frame apart).
fn click_at(h: &mut H, at: Pos2) {
    h.event(button(at, egui::PointerButton::Primary, true));
    h.app_frame();
    h.event(button(at, egui::PointerButton::Primary, false));
    h.app_frame();
}

/// A primary double click at `at`: lets any prior click age past egui's double click delay, sends two clicks inside it,
/// then one frame for the resulting UI change to draw.
fn double_click_at(h: &mut H, at: Pos2) {
    let delay = h.ctx.options(|o| o.input_options.max_double_click_delay);
    let dt = f64::from(h.ctx.input(|i| i.predicted_dt)).max(1e-3);
    // Let any prior click clear `delay` by Click 1's release (at least 2*dt later).
    let since = f64::from(h.ctx.input(|i| i.pointer.time_since_last_click()));
    if since + 2.0 * dt <= delay + 1e-3 {
        steps(h, ((delay + 1e-3 - since - 2.0 * dt) / dt).ceil() as usize);
    }
    for _ in 0..2 {
        h.event(button(at, egui::PointerButton::Primary, true));
        h.app_frame();
        h.event(button(at, egui::PointerButton::Primary, false));
        h.app_frame();
    }
    h.app_frame();
}

/// A primary drag from `from` to `to` in six moves.
fn drag_between(h: &mut H, from: Pos2, to: Pos2) {
    h.event(egui::Event::PointerMoved(from));
    h.app_frame();
    h.event(button(from, egui::PointerButton::Primary, true));
    h.app_frame();
    for k in 1..=6 {
        h.event(egui::Event::PointerMoved(from + (to - from) * (k as f32 / 6.0)));
        h.app_frame();
    }
    h.event(button(to, egui::PointerButton::Primary, false));
    steps(h, 3);
}

/// A PNG picture insertion's parameters, `width` points wide.
fn picture_params(width: u32) -> serde_json::Value {
    let img = image::RgbaImage::from_pixel(40, 20, image::Rgba([200, 30, 30, 255]));
    let png = wordcraft_geom::picture::encode_format(&image::DynamicImage::ImageRgba8(img).clone(), image::ImageFormat::Png).unwrap();
    json!({"data": wordcraft_engine::cmd::insert::base64_encode(&png), "width": width})
}

// ---------------------------------------------------------------------------------------
// Rulers
// ---------------------------------------------------------------------------------------

/// Dragging a margin edge on the vertical ruler leaves the view where it is. Each step of the
/// drag runs `layout.margins`, which brought the caret back into view: with the caret off
/// screen (the bottom margin is far from the text at the top) the page slid under the pointer
/// mid-drag, and the margin ran far past it (a drag of about 1 cm set it about 6 cm larger).
#[test]
fn dragging_the_bottom_margin_on_the_ruler_keeps_the_view_and_follows_the_pointer() {
    let text = vec!["A line of text."; 20].join("\n");
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text(&text)), Default::default());
    a.run("view.ruler", json!({"value": true})).unwrap();
    a.run("caret.docStart", json!({})).unwrap();
    let mut h = window_dt(a, Some(0.25));
    let body = h.state_mut().session.layout().pages[0].body;
    let area = h.state().canvas.canvas_rect().expect("the canvas is shown");
    // Scroll the first page's bottom margin to the middle of the window: the caret, at the
    // top of the page, is off screen.
    let bottom = screen(&mut h, 0.0, body.bottom()).y;
    h.event(egui::Event::PointerMoved(area.center()));
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, area.center().y - bottom),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: Default::default(),
    });
    h.run_steps(6);
    assert!(screen(&mut h, 0.0, body.y).y < area.min.y, "the caret's line is above the view");
    let offset = h.state().canvas.view.offset;
    let sect = wordcraft_engine::cmd::page::sect(&h.state().session);
    let depth = h.state().session.undo_depth();

    // The bottom margin's splitter, dragged up 36 points in a few moves.
    let start = h.get_by_label("Bottom Margin").rect().center();
    let rise = screen(&mut h, 0.0, body.bottom()).y - screen(&mut h, 0.0, body.bottom() - 36.0).y;
    let end = start - vec2(0.0, rise);
    h.event(egui::Event::PointerMoved(start));
    h.run_steps(2);
    h.event(button(start, egui::PointerButton::Primary, true));
    h.app_frame();
    for k in 1..=5 {
        h.event(egui::Event::PointerMoved(start + (end - start) * (k as f32 / 5.0)));
        h.app_frame();
        assert!(h.state().canvas.view.offset == offset, "the view moved during the drag (step {k})");
    }
    h.event(button(end, egui::PointerButton::Primary, false));
    h.run_steps(3);
    assert!(h.state().canvas.view.offset == offset, "the view moved after the drag");
    let after = wordcraft_engine::cmd::page::sect(&h.state().session);
    let grown = after.margin_bottom - sect.margin_bottom;
    assert!((grown - 36.0).abs() <= 9.0, "the margin follows the pointer: {} → {}", sect.margin_bottom, after.margin_bottom);
    assert_eq!(h.state().session.undo_depth(), depth + 1, "one undo step for the drag");
}

/// #7107: an exact (negative) top or bottom margin counts at its size on the vertical ruler, so a
/// drag of the opposite edge keeps an inch of text beside it and `layout.margins` accepts it, and
/// the exact margin, not dragged, stays exact.
#[test]
fn ruler_margin_drags_clamp_against_an_exact_opposite_margin() {
    use crate::canvas::rulers::{margin_params, page_edges};
    use craft::pages::ui::{MarginEdge, MarginRules, dragged_margin};

    let s = wordcraft_doc::section::SectionProps {
        page_w: 612.0,
        page_h: 792.0,
        margin_left: 72.0,
        margin_right: 72.0,
        margin_top: -72.0,
        margin_bottom: -72.0,
        gutter: 0.0,
        ..Default::default()
    };
    let rules = MarginRules::new((612.0, 792.0), page_edges(&s));
    assert_eq!(dragged_margin(MarginEdge::Bottom, 72.0, &rules).points, 792.0 - 72.0 - 72.0);
    assert_eq!(dragged_margin(MarginEdge::Top, 720.0, &rules).points, 792.0 - 72.0 - 72.0);

    // Through the command: the clamped value fits beside the exact top margin, which stays exact.
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    app.session.doc.last_section.margin_top = -72.0;
    let sect = wordcraft_engine::cmd::page::sect(&app.session);
    let shown = page_edges(&sect);
    let moved = shown.with(dragged_margin(MarginEdge::Bottom, 72.0, &MarginRules::new((f64::from(sect.page_w), f64::from(sect.page_h)), shown)));
    let p = margin_params(&shown, &moved).expect("the bottom margin moved");
    assert!(p.get("top").is_none(), "the exact top margin is not sent: {p}");
    app.run("layout.margins", p).unwrap();
    let after = wordcraft_engine::cmd::page::sect(&app.session);
    assert_eq!(after.margin_top, -72.0);
    assert!(after.page_h - after.margin_top.abs() - after.margin_bottom >= 72.0 - 0.01);
}

/// #1878: in Multiple Pages both rulers belong to the caret's page: the margin splitters of the
/// horizontal ruler lie over that page's width and the vertical ruler's over its height, and
/// they follow the caret to another page of the row and to the next row.
#[test]
fn the_rulers_span_the_caret_page_in_multiple_pages() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "One"})).unwrap();
    for text in ["Two", "Three", "Four"] {
        a.run("insert.pageBreak", json!({})).unwrap();
        a.run("text.insert", json!({"text": text})).unwrap();
    }
    a.run("view.ruler", json!({"value": true})).unwrap();
    a.run("edit.goto", json!({"page": 1})).unwrap();
    a.run("view.multiplePages", json!({})).unwrap();
    let mut h = window(a);
    h.run_steps(4);
    // The ruler's splitters: left and right across the top, top and bottom down the side.
    let across = |h: &H| (h.get_by_label("Left Margin").rect().center().x, h.get_by_label("Right Margin").rect().center().x);
    let down = |h: &H| (h.get_by_label("Top Margin").rect().center().y, h.get_by_label("Bottom Margin").rect().center().y);
    let within_x = |h: &H, r: Rect| {
        let (l, rt) = across(h);
        r.min.x <= l && l <= rt && rt <= r.max.x
    };
    let within_y = |h: &H, r: Rect| {
        let (t, b) = down(h);
        r.min.y <= t && t <= b && b <= r.max.y
    };
    // Every page of the layout on screen, those scrolled out of view too (production's `page_rects`).
    let rects: Vec<Rect> = h.state().canvas.laid_page_rects().to_vec();
    assert!(rects.len() == 4 && (rects[0].min.y - rects[1].min.y).abs() < 1.0 && rects[1].min.x > rects[0].min.x, "pages side by side: {rects:?}");
    assert!(within_x(&h, rects[0]) && within_y(&h, rects[0]), "the rulers span page 1");
    assert!(!within_x(&h, rects[1]), "and not page 2, which sits beside it");

    // The caret moves to the second page of the row: the horizontal ruler follows it.
    h.state_mut().run("edit.goto", json!({"page": 2})).unwrap();
    h.run_steps(4);
    let rects: Vec<Rect> = h.state().canvas.laid_page_rects().to_vec();
    assert!(within_x(&h, rects[1]), "the horizontal ruler follows the caret to page 2");
    assert!(within_y(&h, rects[1]));
    assert!(!within_x(&h, rects[0]));

    // And down to the next row: the vertical ruler moves to that page's height.
    let below = (0..rects.len()).find(|i| rects[*i].min.y > rects[0].min.y + 1.0).expect("a second row of pages");
    h.state_mut().run("edit.goto", json!({"page": below + 1})).unwrap();
    h.run_steps(4);
    let rects: Vec<Rect> = h.state().canvas.laid_page_rects().to_vec();
    assert!(within_y(&h, rects[below]), "the vertical ruler spans page {}", below + 1);
    assert!(within_x(&h, rects[below]));
    assert!(!within_y(&h, rects[0]), "page 1 is in the row above");
}

/// #10908: scrolling the caret's page out of view keeps the rulers shown over the visible page
/// instead of leaving the ruler strips blank.
#[test]
fn rulers_stay_shown_when_caret_page_is_scrolled_out_of_view() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "One"})).unwrap();
    for text in ["Two", "Three"] {
        a.run("insert.pageBreak", json!({})).unwrap();
        a.run("text.insert", json!({"text": text})).unwrap();
    }
    a.run("view.ruler", json!({"value": true})).unwrap();
    a.run("edit.goto", json!({"page": 1})).unwrap();
    let mut h = window(a);
    h.run_steps(4);
    assert_eq!(h.state().session.page_hint, 0);
    assert!(h.query_by_label("Left Margin").is_some(), "rulers show initially on page 1");

    // Scroll down until page 1 is no longer in `shown.pages`, leaving the caret on page 1.
    let page_h = h.state().canvas.shown.pages[0].rect.height();
    h.state_mut().canvas.view.offset.1 += f64::from(page_h) * 1.5;
    h.run_steps(4);
    assert_eq!(h.state().session.page_hint, 0, "caret remains on page 1");
    assert!(h.state().canvas.shown.pages.iter().all(|p| p.page != 0), "page 1 is scrolled out of view");

    let visible = h.state().canvas.shown.pages[0].rect;
    let left = h.query_by_label("Left Margin").expect("left margin handle stays shown").rect().center().x;
    let right = h.query_by_label("Right Margin").expect("right margin handle stays shown").rect().center().x;
    assert!(visible.min.x <= left && left < right && right <= visible.max.x, "rulers align with the visible page");
}

/// The margin handles over a page of another section than the caret's are disabled, as `layout.margins` edits the
/// caret's section: a drag there would follow the pointer and change nothing.
#[test]
fn margin_handles_of_another_sections_page_are_disabled() {
    use egui_kittest::kittest::NodeT;
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "One"})).unwrap();
    a.run("layout.break", json!({"kind": "nextPage"})).unwrap();
    a.run("text.insert", json!({"text": "Two"})).unwrap();
    a.run("view.ruler", json!({"value": true})).unwrap();
    a.run("edit.goto", json!({"page": 1})).unwrap();
    let mut h = window(a);
    h.run_steps(4);
    assert_eq!(h.state().session.page_hint, 0);
    assert!(!h.get_by_label("Left Margin").accesskit_node().is_disabled(), "the caret's own page edits its margins");

    // Scroll to the second page, which is the next section, leaving the caret in the first.
    let page_h = h.state().canvas.shown.pages[0].rect.height();
    h.state_mut().canvas.view.offset.1 += f64::from(page_h) * 1.5;
    h.run_steps(4);
    assert_eq!(h.state().session.page_hint, 0, "caret remains on page 1");
    assert!(h.state().canvas.shown.pages.iter().all(|p| p.page != 0), "page 1 is scrolled out of view");
    let layout_sections: Vec<usize> = h.state_mut().session.layout().pages.iter().map(|p| p.section).collect();
    assert_ne!(layout_sections[0], layout_sections[1], "the pages are in different sections");
    assert!(h.get_by_label("Left Margin").accesskit_node().is_disabled(), "another section's margins are not editable");
}

/// Tab stops on the ruler: the corner selector picks the kind, a click sets a stop, dragging
/// moves it, dragging it off clears it, and each gesture is one undo step.
#[test]
fn ruler_tab_stops_are_set_moved_and_cleared_with_the_pointer() {
    use wordcraft_doc::props::TabAlign;
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Name\tScore"})).unwrap();
    a.run("view.ruler", json!({"value": true})).unwrap();
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    let mut h = window_dt(a, Some(1.0 / 60.0));
    // The middle of the ruler's strip, over a point `d` points from the text area's left edge:
    // the strip's height is that of the margin splitters, which sit on it.
    let on_ruler = |h: &mut H, d: f32| {
        let body_x = h.state_mut().session.layout().pages[0].body.x;
        let x = page_to_screen(h.state_mut(), 0, body_x + d, 0.0).expect("on screen").x;
        pos2(x, h.get_by_label("Left Margin").rect().center().y)
    };
    // The ruler snaps stops to its 1/16 inch grid.
    let step = 4.5_f32;
    let near = |stops: &[(f32, TabAlign)], want: f32| stops.len() == 1 && stops[0].1 == TabAlign::Center && (stops[0].0 - want).abs() <= step;
    // Lets the double-click time pass before the next press.
    let settle = |h: &mut H| steps(h, 40);
    let stops = |h: &H| {
        let s = &h.state().session;
        let para = s.doc.para_at(&s.sel.focus).expect("a paragraph");
        s.doc.styles.resolve_para(&para.props).tabs.iter().map(|t| (t.pos, t.align)).collect::<Vec<_>>()
    };
    let marker = |h: &H| h.query_all_by_label_contains("Tab at").next().map(|n| n.rect().center());

    // The selector starts at Left; a click moves it to Center.
    assert_eq!(h.state().canvas.tab_kind, TabAlign::Left);
    let selector = h.query_all_by_label_contains("Tab Selector").next().expect("the tab selector").rect().center();
    click_at(&mut h, selector);
    settle(&mut h);
    assert_eq!(h.state().canvas.tab_kind, TabAlign::Center);

    // A click on the ruler sets a centre stop at 2 inches (on the 1/16 inch grid), one step.
    let depth = h.state().session.undo_depth();
    let at = on_ruler(&mut h, 144.0);
    click_at(&mut h, at);
    settle(&mut h);
    let first = stops(&h);
    assert!(near(&first, 144.0), "the stop is set where the ruler was clicked: {first:?}");
    assert_eq!(h.state().session.undo_depth(), depth + 1, "setting a stop is one step");
    assert!(marker(&h).is_some(), "the stop has its marker on the ruler");

    // Dragging it to 3 inches moves it, keeping its kind, in one step.
    let (from, to) = (marker(&h).expect("the marker"), on_ruler(&mut h, 216.0));
    let depth = h.state().session.undo_depth();
    drag_between(&mut h, from, pos2(to.x, from.y));
    let moved = stops(&h);
    assert!(near(&moved, 216.0) && moved[0].0 > first[0].0, "the stop moved right to the pointer, keeping its kind: {moved:?}");
    assert_eq!(h.state().session.undo_depth(), depth + 1, "moving a stop is one step");

    // Dragging it down into the page clears it, in one step.
    let from = marker(&h).expect("the marker");
    let depth = h.state().session.undo_depth();
    drag_between(&mut h, from, from + vec2(0.0, 80.0));
    assert!(stops(&h).is_empty(), "the stop came off: {:?}", stops(&h));
    assert_eq!(h.state().session.undo_depth(), depth + 1, "clearing a stop is one step");

    // Undo brings back the moved stop, then the first one.
    assert!(h.state_mut().session.undo());
    assert_eq!(stops(&h), moved);
    assert!(h.state_mut().session.undo());
    assert_eq!(stops(&h), first);
}

// ---------------------------------------------------------------------------------------
// Comment balloons and drafts
// ---------------------------------------------------------------------------------------

/// #1348: an app with one comment ("Original") on some text, its balloon on screen.
fn comment_harness() -> (H, u32) {
    comment_harness_in(egui::vec2(1440.0, 900.0), 6)
}

/// [`comment_harness`] in a window of `size`, after `settle` frames.
fn comment_harness_in(size: egui::Vec2, settle: usize) -> (H, u32) {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Some text here"})).unwrap();
    a.run("select.text", json!({"text": "text"})).unwrap();
    let id = a.run("review.newComment", json!({"text": "Original"})).unwrap()["id"].as_u64().unwrap() as u32;
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    (sized_window(a, size, Some(0.08), settle), id)
}

/// Click comment `id`'s balloon (from no selected balloon): the card is selected with no edit open (as in Word), then
/// a double click opens its message for editing, and takes the keyboard in its field.
fn click_balloon(h: &mut H, id: u32) {
    select_balloon_card(h, id);
    open_edit(h, id);
}

/// Double-clicks comment `id`'s card to open message 0 for editing, unless a draft is already open (a refused one
/// is kept), and ensures its field has the keyboard. Nothing opens where comments can't change.
fn open_edit(h: &mut H, id: u32) {
    if crate::app::command_board::command_enabled(h.state(), "review.editComment") && h.state().canvas.comments.editing.is_none() {
        let card = h.state().canvas.balloon_rects.iter().find(|(i, _)| *i == id).map(|(_, r)| *r).expect("the comment has a balloon");
        double_click_at(h, card.left_top() + vec2(30.0, 8.0));
        assert!(h.state().canvas.comments.editing.is_some(), "a double click on the card opens its edit");
    }
    let field = edit_field(h);
    if let Some(n) = field
        && !n.is_focused()
    {
        let at = n.rect().center();
        click_at(h, at);
        assert_eq!(h.state().canvas.selected_balloon(), Some(id), "the card stays selected");
    }
}

/// Returns the inline comment `Edit` text field node from the accessibility tree, if open.
fn edit_field(h: &H) -> Option<egui_kittest::Node<'_>> {
    use egui::accesskit::Role;
    h.query_by_role_and_label(Role::MultilineTextInput, "Edit").or_else(|| h.query_by_role_and_label(Role::TextInput, "Edit"))
}

/// Clicks comment `id`'s card (from no selected balloon): it is selected with no edit open, so Reply shows.
fn select_balloon_card(h: &mut H, id: u32) {
    if h.state().canvas.selected_balloon().is_some() {
        h.state_mut().canvas.comments.selected = craft::behavior::Selection::default();
        h.app_frame();
    }
    let card = h.state().canvas.balloon_rects.iter().find(|(i, _)| *i == id).map(|(_, r)| *r).expect("the comment has a balloon");
    click_at(h, card.left_top() + vec2(30.0, 8.0));
    h.app_frame();
    assert_eq!(h.state().canvas.selected_balloon(), Some(id), "the click selected the balloon");
}

/// Selecting either comment on the same line marks just that range, while the ordinary page
/// shading stays and the document selection remains a caret. Turning markup off hides both.
#[test]
fn selecting_a_balloon_emphasizes_its_own_commented_range() {
    use wordcraft_layout::display::{Draw, page_display};

    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Amber and Violet")), Default::default());
    let mut ids = Vec::new();
    for word in ["Amber", "Violet"] {
        app.run("select.text", json!({"text": word})).unwrap();
        ids.push(app.run("review.newComment", json!({"text": word})).unwrap()["id"].as_u64().unwrap() as u32);
    }
    app.run("view.commentsPane", json!({"value": false})).unwrap();
    let mut h = window(app);
    let anchors = wordcraft_engine::cmd::review::comment_list(&h.state().session);
    let backgrounds = |app: &WordApp, layout: &DocLayout| {
        let opts = page_render_options(app, false);
        page_display(&app.session.doc, &layout.pages[0], &opts.display)
            .into_iter()
            .filter_map(|draw| if let Draw::Fill { rect, color, .. } = draw { Some((rect, color)) } else { None })
            .collect::<Vec<_>>()
    };
    fn outlined(shape: &egui::Shape, target: Rect) -> bool {
        match shape {
            egui::Shape::Vec(children) => children.iter().any(|shape| outlined(shape, target)),
            egui::Shape::PaintChunk(chunk) => chunk.iter().any(|child| outlined(&child.shape, target)),
            egui::Shape::Rect(rect) => {
                rect.stroke.width > 0.0
                    && rect.fill == Color32::TRANSPARENT
                    && (rect.rect.min - target.min).length() < 1.0
                    && (rect.rect.max - target.max).length() < 1.0
            }
            _ => false,
        }
    }
    let has_outline = |h: &H, page_rect: (usize, wordcraft_geom::Rect)| {
        let target = screen_rects(&[page_rect], &h.state().canvas.shown.pages)[0];
        h.output().shapes.iter().any(|shape| outlined(&shape.shape, target))
    };
    let layout = h.state_mut().session.layout();
    let ordinary = backgrounds(h.state(), &layout);
    assert!(comment_mark::ranges(h.state(), &layout).is_empty());
    assert_eq!(ordinary.len(), 2, "both commented words have ordinary shading");
    assert!(ordinary.iter().all(|(rect, _)| !has_outline(&h, (0, *rect))));
    for (index, id) in ids.into_iter().enumerate() {
        select_balloon_card(&mut h, id);
        let layout = h.state_mut().session.layout();
        let session = &h.state().session;
        assert!(session.sel.is_collapsed());
        assert_eq!(Some(&session.sel.focus), anchors.iter().find(|(comment, _)| *comment == id).and_then(|(_, pos)| pos.as_ref()));
        let marks = comment_mark::ranges(h.state(), &layout);
        assert_eq!(marks.len(), 1);
        let mark = marks[0].1;
        let center = |r: wordcraft_geom::Rect| wordcraft_geom::Point::new(r.x + r.w / 2.0, r.y + r.h / 2.0);
        assert!(mark.contains(center(ordinary[index].0)));
        assert!(!mark.contains(center(ordinary[1 - index].0)));
        assert!(has_outline(&h, marks[0]), "the selected range is outlined in the canvas frame");
        assert!(!has_outline(&h, (0, ordinary[1 - index].0)));
        assert_eq!(backgrounds(h.state(), &layout), ordinary);
    }
    h.state_mut().session.view.show_markup = false;
    h.app_frame();
    let layout = h.state_mut().session.layout();
    assert!(comment_mark::ranges(h.state(), &layout).is_empty());
    assert!(backgrounds(h.state(), &layout).is_empty());
    assert!(ordinary.iter().all(|(rect, _)| !has_outline(&h, (0, *rect))));
}

/// #10108: with the Comments pane open, clicking into a card's text or its Go to picks that comment, so its range,
/// and not its neighbour's on the same line, is outlined, and a live region says which text it is on. Clicking into a
/// card leaves the caret alone; a click on the page drops the outline.
#[test]
fn picking_a_comment_in_the_pane_emphasizes_its_own_commented_range() {
    use egui::accesskit::{Live, Role};
    use egui_kittest::kittest::NodeT;

    let words = ["Amber", "Violet"];
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Amber and Violet")), Default::default());
    for word in words {
        app.run("select.text", json!({"text": word})).unwrap();
        app.run("review.newComment", json!({"text": format!("Note {word}")})).unwrap();
    }
    app.run("view.commentsPane", json!({"value": true})).unwrap();
    app.session.set_selection(wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 0)));
    let mut h = window(app);
    let marks = |h: &mut H| {
        let layout = h.state_mut().session.layout();
        comment_mark::ranges(h.state(), &layout)
    };
    let heard = |h: &H| h.query_by(|n| n.role() == Role::Label && n.data().live() == Some(Live::Polite)).and_then(|n| n.accesskit_node().value());
    assert!(marks(&mut h).is_empty(), "no comment is picked yet");
    let caret = h.state().session.sel.clone();

    let mut picked = Vec::new();
    for word in words {
        let field = h
            .query_all_by_role_and_label(Role::MultilineTextInput, "Comment")
            .chain(h.query_all_by_role_and_label(Role::TextInput, "Comment"))
            .find(|n| n.value().is_some_and(|v| v.ends_with(word)))
            .map(|n| n.rect().center())
            .expect("the comment's card has its text field");
        click_at(&mut h, field);
        h.app_frame();
        assert_eq!(h.state().session.sel, caret, "clicking into a card leaves the caret where it was");
        let mark = marks(&mut h);
        assert_eq!(mark.len(), 1, "the picked comment's range is outlined: {word}");
        assert!(heard(&h).is_some_and(|said| said.contains(word)), "the live region names {word}: {:?}", heard(&h));
        picked.push(mark[0]);
    }
    let (amber, violet) = (picked[0].1, picked[1].1);
    assert!(amber.x + amber.w <= violet.x, "each pick outlines only its own word: {amber:?} then {violet:?}");

    let page = h.state().canvas.page_rects().next().map(|(_, r)| r.center()).expect("a page is shown");
    click_at(&mut h, page);
    h.app_frame();
    assert!(marks(&mut h).is_empty(), "a click on the page drops the outline");

    h.get_all_by_label("Go to").min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y)).expect("the first card's Go to").click();
    crate::test_harness::frames(&mut h, 3);
    assert_eq!(marks(&mut h), vec![picked[0]], "Go to picks the first comment again");
}

/// #10108: each arrival of the focus at a picked comment's card, and each Go to, says again which text it is on, though
/// the comment was already picked; the frames the focus stays in the card say nothing more.
#[test]
fn returning_to_a_picked_comment_announces_it_again() {
    use egui::accesskit::{Live, Role};
    use egui_kittest::kittest::NodeT;

    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Amber and Violet")), Default::default());
    app.run("select.text", json!({"text": "Amber"})).unwrap();
    app.run("review.newComment", json!({"text": "Note Amber"})).unwrap();
    app.run("view.commentsPane", json!({"value": true})).unwrap();
    let mut h = window(app);
    let heard = |h: &H| h.query_by(|n| n.role() == Role::Label && n.data().live() == Some(Live::Polite)).and_then(|n| n.accesskit_node().value());
    let field = |h: &H| {
        h.query_all_by_role_and_label(Role::MultilineTextInput, "Comment")
            .chain(h.query_all_by_role_and_label(Role::TextInput, "Comment"))
            .find(|n| n.value().is_some_and(|v| v.ends_with("Amber")))
            .map(|n| n.rect().center())
            .expect("the comment's card has its text field")
    };
    let at = field(&h);
    click_at(&mut h, at);
    h.app_frame();
    assert!(heard(&h).is_some_and(|said| said.contains("Amber")), "the first visit is announced: {:?}", heard(&h));
    h.state_mut().announcement = None;
    crate::test_harness::frames(&mut h, 3);
    assert!(h.state().announcement.is_none(), "the focus staying in the card says nothing more");

    h.get_by_label("Go to").click();
    crate::test_harness::frames(&mut h, 3);
    assert!(heard(&h).is_some_and(|said| said.contains("Amber")), "Go to on the picked comment says it again: {:?}", heard(&h));
    h.state_mut().announcement = None;

    let at = field(&h);
    click_at(&mut h, at);
    h.app_frame();
    assert!(heard(&h).is_some_and(|said| said.contains("Amber")), "a return to the card says it again: {:?}", heard(&h));
}

/// #10108: Go to on a reply, which has no markers of its own, goes to the text of the comment it answers and outlines it.
#[test]
fn go_to_on_a_reply_goes_to_the_text_it_answers() {
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Amber and Violet")), Default::default());
    app.run("select.text", json!({"text": "Violet"})).unwrap();
    let root = app.run("review.newComment", json!({"text": "Note Violet"})).unwrap()["id"].clone();
    app.run("review.reply", json!({"id": root, "text": "A reply"})).unwrap();
    app.run("view.commentsPane", json!({"value": true})).unwrap();
    app.session.set_selection(wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 0)));
    let caret = app.session.sel.clone();
    let mut h = window(app);
    let reply = h.get_all_by_label("Go to").max_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y)).expect("the reply's Go to");
    reply.click();
    crate::test_harness::frames(&mut h, 3);
    assert_ne!(h.state().session.sel, caret, "Go to moved the caret");
    let layout = h.state_mut().session.layout();
    assert_eq!(comment_mark::ranges(h.state(), &layout).len(), 1, "the text the reply answers is outlined");
}

/// Types `text` into the field that has the keyboard.
fn type_in(h: &mut H, text: &str) {
    h.event(egui::Event::Text(text.into()));
    h.app_frame();
}

/// Leave the comment field by clicking on the page (which also leaves the balloon).
fn leave_field(h: &mut H) {
    let at = h.state().canvas.page_rects().next().map(|(_, r)| r.center()).expect("a page is shown");
    click_at(h, at);
}

/// The text of comment `id` in the document.
fn comment_text(app: &WordApp, id: u32) -> String {
    let part = app.session.doc.comments[&id].part;
    app.session.doc.plain_text(StoryRef::Part(part))
}

/// The text of the comment edit still being typed, if there is one.
fn draft_text(app: &WordApp) -> Option<String> {
    app.canvas.comments.editing.as_ref().map(|(_, _, text)| text.clone())
}

/// Checks matching text shapes using the frame's clip and the caller's bounds check.
fn frame_paints_text(h: &H, text: &str, visible: impl Fn(Rect, Rect) -> bool) -> bool {
    fn walk(shape: &egui::Shape, clip: Rect, text: &str, visible: &impl Fn(Rect, Rect) -> bool) -> bool {
        match shape {
            egui::Shape::Text(t) => t.galley.text().contains(text) && visible(clip, shape.visual_bounding_rect()),
            egui::Shape::Vec(children) => children.iter().any(|child| walk(child, clip, text, visible)),
            egui::Shape::PaintChunk(chunk) => chunk.iter().any(|child| {
                let child_clip = clip.intersect(child.clip_rect);
                child_clip.is_positive() && walk(&child.shape, child_clip, text, visible)
            }),
            _ => false,
        }
    }
    h.output().shapes.iter().any(|shape| walk(&shape.shape, shape.clip_rect, text, &visible))
}

/// Whether the frame fully paints the matching text inside the given rect and clip.
fn paints_inside(h: &H, rect: Rect, text: &str) -> bool {
    frame_paints_text(h, text, |clip, bounds| {
        let visible = rect.intersect(clip);
        visible.is_positive() && visible.contains_rect(bounds)
    })
}

/// Whether `text` is painted in full: one text shape holds all of it (a message cut short ends in an
/// ellipsis and no longer holds it) and sits within its clip, give or take the half pixel glyph edges overhang.
fn paints_whole(h: &H, text: &str) -> bool {
    fn walk(shape: &egui::Shape, clip: Rect, text: &str) -> bool {
        match shape {
            egui::Shape::Text(t) => t.galley.text() == text && clip.expand(1.0).contains_rect(shape.visual_bounding_rect()),
            egui::Shape::Vec(children) => children.iter().any(|child| walk(child, clip, text)),
            egui::Shape::PaintChunk(chunk) => chunk.iter().any(|child| {
                let child_clip = clip.intersect(child.clip_rect);
                child_clip.is_positive() && walk(&child.shape, child_clip, text)
            }),
            _ => false,
        }
    }
    h.output().shapes.iter().any(|clipped| walk(&clipped.shape, clipped.clip_rect, text))
}

/// #1348: a comment edit typed, then refused (the document became read-only).
fn refused_draft() -> (H, u32) {
    let (mut h, id) = comment_harness();
    h.state_mut().session.dirty = false;
    click_balloon(&mut h, id);
    type_in(&mut h, "Refused ");
    h.state_mut().session.doc.settings.protection = Some("readOnly".into());
    (h, id)
}

/// #1085: a selected balloon's buttons work (pressing them is not a click on the page that
/// leaves the balloon): a new comment with no text resolves and deletes from its balloon.
#[test]
fn an_empty_comment_balloon_deletes() {
    for body in ["", "Some text here"] {
        let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        if !body.is_empty() {
            a.run("text.insert", json!({"text": body})).unwrap();
            a.run("select.text", json!({"text": "text"})).unwrap();
        }
        let id = a.run("review.newComment", json!({})).unwrap()["id"].as_u64().unwrap() as u32;
        a.run("view.commentsPane", json!({"value": false})).unwrap();
        let mut h = window_dt(a, Some(0.08));
        click_balloon(&mut h, id);
        let resolve = h.get_by_label("Resolve").rect().center();
        click_at(&mut h, resolve);
        assert!(h.state().session.doc.comments[&id].resolved, "{body:?}: Resolve worked");
        assert_eq!(h.state().canvas.selected_balloon(), Some(id), "{body:?}: the balloon stays selected");
        let del = h.get_by_label("Delete").rect().center();
        click_at(&mut h, del);
        assert!(h.state().session.doc.comments.is_empty(), "{body:?}: the empty comment was deleted");
    }
}

/// Typing in a balloon goes to the comment as one undo step, written when the field is left.
#[test]
fn a_balloon_edits_its_comment() {
    let (mut h, id) = comment_harness();
    click_balloon(&mut h, id);
    let depth = h.state().session.undo_depth();
    for piece in ["Edited", " twice"] {
        type_in(&mut h, piece);
    }
    assert_eq!(h.state().session.undo_depth(), depth, "nothing is written while typing");
    leave_field(&mut h);
    let text = comment_text(h.state(), id);
    assert!(text.contains("Edited twice") && text.contains("Original"), "{text:?}");
    assert_eq!(h.state().session.undo_depth(), depth + 1, "one undo step for the edit");
    assert!(h.state_mut().session.undo());
    assert_eq!(comment_text(h.state(), id), "Original");
}

/// #1348: an edit the document refuses (here read-only protection) keeps what was typed and
/// says why; once the edit is allowed, leaving the field again writes it.
#[test]
fn a_refused_comment_edit_keeps_the_draft() {
    let (mut h, id) = comment_harness();
    click_balloon(&mut h, id);
    type_in(&mut h, "Edited");
    h.state_mut().session.doc.settings.protection = Some("readOnly".into());
    leave_field(&mut h);
    assert_eq!(comment_text(h.state(), id), "Original", "the protected document refused the edit");
    assert!(draft_text(h.state()).is_some_and(|d| d.contains("Edited")), "the draft store still holds the typed text");
    let status = h.state().status.as_ref().map(|s| s.text.clone()).unwrap_or_default();
    assert!(status.contains("protected"), "the refusal is shown: {status:?}");
    h.state_mut().status.as_mut().unwrap().until = 0.0;
    steps(&mut h, 2);
    assert_no_kept_draft_guidance(&h);
    h.state_mut().session.doc.settings.protection = None;
    click_balloon(&mut h, id);
    leave_field(&mut h);
    let text = comment_text(h.state(), id);
    assert!(text.contains("Edited"), "the typed text survived the refusal: {text:?}");
}

/// #1348: Escape in a balloon throws the draft away and shows the comment's text again, and leaving the field writes nothing.
#[test]
fn escape_reverts_a_comment_draft() {
    use egui_kittest::kittest::NodeT;

    // Zero post-build settle frames keep the test fast (`sized_window` with `with_max_steps(0)` still runs kittest's
    // initial build frame, which populates `balloon_rects` before `click_balloon` clicks). The window stays wide enough
    // for the click on the page's centre to land on the page, not on a balloon.
    let (mut h, id) = comment_harness_in(egui::vec2(1440.0, 900.0), 0);
    let card = |h: &H| h.state().canvas.balloon_rects.iter().find(|(i, _)| *i == id).map(|(_, r)| *r).expect("the comment has a balloon");
    let draft_in_access_tree = |h: &H| {
        h.query_all(egui_kittest::kittest::By::new()).any(|node| {
            node.accesskit_node().label().is_some_and(|label| label.contains("Discarded"))
                || node.value().is_some_and(|value| value.contains("Discarded"))
        })
    };
    let window_paints_draft = |h: &H| {
        let window = h.ctx.content_rect();
        frame_paints_text(h, "Discarded", |clip, bounds| window.intersect(clip).intersect(bounds).is_positive())
    };

    click_balloon(&mut h, id);
    type_in(&mut h, "Discarded ");
    assert!(draft_text(h.state()).is_some_and(|d| d.contains("Discarded")), "the draft was recorded before Escape");
    assert!(edit_field(&h).and_then(|n| n.value()).is_some_and(|v| v.contains("Discarded")), "the Edit field showed the typed draft before Escape");
    assert!(paints_inside(&h, card(&h), "Discarded"), "the balloon paints the draft before Escape");
    assert!(draft_in_access_tree(&h), "the window's accessibility tree exposes the draft before Escape");
    assert!(window_paints_draft(&h), "the window paints the draft before Escape");
    h.event(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() });
    h.app_frame();
    assert_eq!(draft_text(h.state()), None, "the draft is gone");
    assert_eq!(comment_text(h.state(), id), "Original", "nothing was written");
    assert!(edit_field(&h).is_none(), "Escape closes the inline Edit field");
    // The card's painted text, not the window's accessible names: the card's own name comes from the comment, and the
    // picture Size dialog's "Original size" and Compare's "Original document" hold the word too, so a name would
    // satisfy this even if the balloon painted nothing (#9218).
    assert!(paints_inside(&h, card(&h), "Original"), "the balloon paints the comment's original text again");
    assert!(!paints_inside(&h, card(&h), "Discarded"), "no discarded draft remains painted in the balloon");
    assert!(!draft_in_access_tree(&h), "no accessible name or value still exposes the discarded draft");
    assert!(!window_paints_draft(&h), "no visible part of the discarded draft is painted anywhere in the window");
    leave_field(&mut h);
    assert_eq!(h.state().canvas.selected_balloon(), None, "the click on the page left the balloon");
    assert_eq!(comment_text(h.state(), id), "Original", "and nothing is written later");
}

/// #10027: a reply typed but not posted in the selected balloon is posted, not lost, when a new comment is started.
#[test]
fn new_comment_posts_a_pending_reply_in_the_selected_balloon() {
    let (mut h, id) = comment_harness();
    select_balloon_card(&mut h, id);
    h.state_mut().canvas.comments.reply = "Pending reply".into();
    h.state_mut().run("select.text", json!({"text": "here"})).unwrap();
    let new_id = h.state_mut().run("review.newComment", json!({})).unwrap()["id"].as_u64().unwrap() as u32;
    h.app_frame();
    let doc = &h.state().session.doc;
    let replies: Vec<u32> = doc.comments.iter().filter(|(_, c)| c.parent == Some(id)).map(|(i, _)| *i).collect();
    assert_eq!(replies.len(), 1, "the pending reply was posted");
    assert_eq!(comment_text(h.state(), replies[0]), "Pending reply");
    assert!(h.state().canvas.comments.reply.is_empty(), "the posted draft is cleared");
    assert_eq!(h.state().canvas.selected_balloon(), Some(new_id), "the new balloon is selected");
}

/// #10027: creating a comment from Insert > Comment, Review > New Comment, right-click > New Comment,
/// or Mod+Alt+M keeps the full Comments pane closed, selects the new balloon as a top-level comment,
/// and focuses its box so immediate typing never overwrites the selected text.
#[test]
fn inserting_a_comment_shows_and_focuses_the_new_balloon_across_entry_points() {
    use egui::accesskit::Role;

    #[derive(Clone, Copy)]
    enum Entry {
        InsertTab,
        ReviewTab,
        ContextMenu,
        Shortcut,
    }

    for (entry, target, note) in [
        (Entry::InsertTab, "AlphaTarget", "Insert note"),
        (Entry::ReviewTab, "BetaTarget", "Review note"),
        (Entry::ContextMenu, "GammaTarget", "Menu note"),
        (Entry::Shortcut, "DeltaTarget", "Shortcut note"),
    ] {
        let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        a.run("text.insert", json!({"text": format!("ExistingOne ExistingTwo {target} End.")})).unwrap();
        for existing in ["ExistingOne", "ExistingTwo"] {
            a.run("select.text", json!({"text": existing})).unwrap();
            a.run("review.newComment", json!({"text": format!("Note for {existing}")})).unwrap();
        }
        a.run("select.text", json!({"text": target})).unwrap();
        assert!(!a.session.view.comments_pane, "precondition: Comments pane starts closed");

        let mut h = window_dt(a, Some(0.08));
        // Give the document canvas focus, as after selecting text.
        let ctx = h.ctx.clone();
        h.state_mut().canvas.focus_page(&ctx);
        steps(&mut h, 2);
        let before_ids: std::collections::BTreeSet<u32> = h.state().session.doc.comments.keys().copied().collect();

        match entry {
            Entry::InsertTab => {
                let insert_tab = h.get_by_role_and_label(Role::Tab, "Insert").rect().center();
                click_at(&mut h, insert_tab);
                steps(&mut h, 2);
                let comment_btn = h.get_by_role_and_label(Role::Button, "Comment").rect().center();
                click_at(&mut h, comment_btn);
                steps(&mut h, 3);
            }
            Entry::ReviewTab => {
                let review_tab = h.get_by_role_and_label(Role::Tab, "Review").rect().center();
                click_at(&mut h, review_tab);
                steps(&mut h, 2);
                let comment_btn = h
                    .query_all_by_role_and_label(Role::Button, "New\nComment")
                    .chain(h.query_all_by_role_and_label(Role::Button, "New Comment"))
                    .next()
                    .expect("Review > New Comment button")
                    .rect()
                    .center();
                click_at(&mut h, comment_btn);
                steps(&mut h, 3);
            }
            Entry::ContextMenu => {
                let caret = crate::canvas::cursor::caret_screen(h.state_mut()).expect("caret screen pos").0;
                right_click(&mut h, caret);
                pick(&mut h, &["New Comment"]);
                steps(&mut h, 3);
            }
            Entry::Shortcut => {
                let mods = if cfg!(target_os = "macos") {
                    egui::Modifiers::MAC_CMD | egui::Modifiers::COMMAND | egui::Modifiers::ALT
                } else {
                    egui::Modifiers::CTRL | egui::Modifiers::COMMAND | egui::Modifiers::ALT
                };
                h.event(egui::Event::Key { key: egui::Key::M, physical_key: None, pressed: true, repeat: false, modifiers: mods });
                h.app_frame();
                h.event(egui::Event::Key { key: egui::Key::M, physical_key: None, pressed: false, repeat: false, modifiers: mods });
                steps(&mut h, 3);
            }
        }

        assert!(!h.state().session.view.comments_pane, "{note}: must not open the full Comments pane");
        let after_ids: Vec<u32> = h.state().session.doc.comments.keys().copied().filter(|id| !before_ids.contains(id)).collect();
        assert_eq!(after_ids.len(), 1, "{note}: created exactly one new comment");
        let new_id = after_ids[0];
        assert_eq!(h.state().session.doc.comments[&new_id].parent, None, "{note}: top-level comment, not a reply");
        assert_eq!(h.state().canvas.selected_balloon(), Some(new_id), "{note}: new balloon is selected");
        assert!(edit_field(&h).is_some_and(|n| n.is_focused()), "{note}: new comment Edit field has keyboard focus");

        type_in(&mut h, note);
        let body = h.state().session.doc.plain_text(StoryRef::Body);
        assert!(body.contains(target), "{note}: selected document text {target:?} was preserved: {body:?}");
        assert!(!body.contains(note), "{note}: typed comment text did not land in the document body: {body:?}");
        assert!(edit_field(&h).and_then(|n| n.value()).is_some_and(|v| v.contains(note)), "{note}: typed text entered the balloon field");

        leave_field(&mut h);
        assert_eq!(comment_text(h.state(), new_id), note, "{note}: comment text saved");
    }
}

/// #9218: the balloon's check reads the text its card paints, not the window's accessible names. A card scrolled out of
/// the balloon column keeps the name it takes from the stored comment while it paints none of it, so a name search
/// would pass with nothing drawn.
#[test]
fn the_balloon_check_reads_painted_text_not_its_name() {
    let (mut h, id) = comment_harness_in(egui::vec2(1440.0, 900.0), 0);
    let card = |h: &H| h.state().canvas.balloon_rects.iter().find(|(i, _)| *i == id).map(|(_, r)| *r).expect("the comment has a balloon");
    assert!(paints_inside(&h, card(&h), "Original"), "a card in view paints the comment's text");
    // Scroll the card up out of the balloon column.
    h.event(egui::Event::PointerMoved(card(&h).center()));
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -200.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: Default::default(),
    });
    h.app_frame();
    let card = card(&h);
    // The card still has its name (since craft-libs#3504 with bounds of no area on the column's edge), so a search
    // of the window's names would still find the comment's text.
    assert!(h.query_all_by_label_contains("WordCraft User: Original").next().is_some(), "the scrolled-out card keeps its name");
    assert!(!paints_inside(&h, card, "Original"), "and paints none of the comment's text: the balloon check reads paint, so it fails");
}

/// #3268: clicking a balloon's Reply button, typing a reply and clicking away posts it as a
/// reply comment under the original, not a draft that silently disappears.
#[test]
fn replying_to_a_comment_from_its_balloon_posts_the_reply() {
    let (mut h, id) = comment_harness();
    select_balloon_card(&mut h, id);
    h.get_by_label("Reply").click();
    steps(&mut h, 3);
    type_in(&mut h, "A reply");
    leave_field(&mut h);
    let replies: Vec<u32> = h.state().session.doc.comments.iter().filter(|(_, c)| c.parent == Some(id)).map(|(k, _)| *k).collect();
    assert_eq!(replies.len(), 1, "{:?}", h.state().session.doc.comments);
    assert_eq!(comment_text(h.state(), replies[0]), "A reply");
}

/// #1348: a draft typed in one document never lands in another document's comment that happens
/// to have the same id.
#[test]
fn a_comment_draft_stays_with_its_document() {
    let (mut h, id) = comment_harness();
    click_balloon(&mut h, id);
    type_in(&mut h, " stale");
    // An agent replaces the document while the balloon is still being typed in.
    h.state_mut().session.set_document(wordcraft_doc::Document::new());
    let a = h.state_mut();
    a.run("text.insert", json!({"text": "Other words here"})).unwrap();
    a.run("select.text", json!({"text": "words"})).unwrap();
    let fresh = a.run("review.newComment", json!({"text": "Fresh"})).unwrap()["id"].as_u64().unwrap() as u32;
    assert_eq!(fresh, id, "the new document reuses the comment id");
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    steps(&mut h, 3);
    assert!(draft_text(h.state()).is_none_or(|d| !d.contains("stale")), "the draft is not the new document's");
    click_balloon(&mut h, fresh);
    leave_field(&mut h);
    assert_eq!(comment_text(h.state(), fresh), "Fresh", "the old document's draft didn't leak in");
}

/// #1348: saving while a comment is still being typed saves what was typed.
#[test]
fn saving_writes_a_pending_comment_draft_first() {
    let (mut h, id) = comment_harness();
    click_balloon(&mut h, id);
    type_in(&mut h, "Typed ");
    let path = std::env::temp_dir().join(format!("wordcraft-1348-save-{}.docx", std::process::id()));
    h.state_mut().run("file.save", json!({"path": path.to_string_lossy()})).unwrap();
    let text = comment_text(h.state(), id);
    assert!(text.contains("Typed"), "the draft was written before saving: {text:?}");
    assert!(!h.state().session.dirty, "and saved");
    let saved = wordcraft_engine::io::open_path(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    let part = saved.comments.values().next().expect("the comment was saved").part;
    assert!(saved.plain_text(StoryRef::Part(part)).contains("Typed"), "the file has the typed text");
}

/// #1348: closing a document whose only change is a comment still being typed asks to save.
#[test]
fn closing_with_a_pending_comment_draft_asks_to_save() {
    let (mut h, id) = comment_harness();
    h.state_mut().session.dirty = false;
    click_balloon(&mut h, id);
    type_in(&mut h, "Typed ");
    assert!(!h.state_mut().close_requested(), "the typed comment is an unsaved change");
    assert!(h.state().closing.is_some(), "the save prompt asks about it");
}

/// #1348: an agent can't close the document while comment text is still being typed unless
/// it passes `force`, as with unsaved changes. New and Open open beside it, losing nothing.
#[test]
fn an_agent_cannot_close_the_document_over_a_pending_comment_draft() {
    let (mut h, id) = comment_harness();
    h.state_mut().session.dirty = false;
    click_balloon(&mut h, id);
    type_in(&mut h, "Typed ");
    let open = json!({"path": "/nonexistent/other.docx"});
    assert!(crate::control::close_refused(h.state(), "file.open", &open).is_none());
    assert!(crate::control::close_refused(h.state(), "file.new", &json!({})).is_none());
    assert!(crate::control::close_refused(h.state(), "file.close", &json!({})).is_some());
    assert!(crate::control::close_refused(h.state(), "file.close", &json!({"force": true})).is_none());
    assert!(crate::control::close_refused(h.state(), "text.insert", &json!({"text": "x"})).is_none());
    // The same for the command that names the document it closes (#3274).
    let doc = h.state().session.document_id();
    assert!(crate::control::close_refused(h.state(), "file.closeDocument", &json!({})).is_some());
    assert!(crate::control::close_refused(h.state(), "file.closeDocument", &json!({"id": doc})).is_some());
    assert!(crate::control::close_refused(h.state(), "file.closeDocument", &json!({"force": true})).is_none());
}

/// #1348: a draft the document refuses doesn't keep the window open: closing asks to save,
/// and Don't Save drops the draft and closes.
#[test]
fn a_refused_comment_draft_can_be_dropped_on_close() {
    let (mut h, _) = refused_draft();
    assert!(!h.state_mut().close_requested(), "the refused draft is an unsaved change");
    assert!(h.state().closing.is_some(), "the save prompt asks about it");
    h.state_mut().run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    assert!(h.state_mut().close_requested(), "Don't Save closes");
}

/// #1348: New with a refused draft opens beside it, asking nothing; the draft waits with its
/// document and is there when that document is shown again.
#[test]
fn a_refused_comment_draft_stays_with_its_document_on_new() {
    let (mut h, _) = refused_draft();
    let document = h.state().session.document_id();
    h.state_mut().run("file.new", json!({})).unwrap();
    assert!(h.state().dialog_host.open_dialogs().is_empty(), "nothing is asked");
    assert_ne!(h.state().session.document_id(), document, "New made a document");
    assert!(!crate::panes::has_comment_drafts(h.state()), "the draft isn't the new document's");
    h.state_mut().run("view.switchWindows", json!({"id": document})).unwrap();
    assert!(crate::panes::has_comment_drafts(h.state()), "the draft is back with its document");
}

/// #1348: Save with a refused draft saves the rest of the document, keeps the draft and says why.
#[test]
fn saving_with_a_refused_comment_draft_saves_the_document() {
    let (mut h, _) = refused_draft();
    h.state_mut().session.dirty = true;
    let path = std::env::temp_dir().join(format!("wordcraft-1348-refused-{}.docx", std::process::id()));
    let r = h.state_mut().run("file.save", json!({"path": path.to_string_lossy()}));
    let saved = wordcraft_engine::io::open_path(&path);
    let _ = std::fs::remove_file(&path);
    assert!(r.is_ok(), "{r:?}");
    assert!(saved.is_ok(), "the document was saved");
    assert!(!h.state().session.dirty);
    assert!(draft_text(h.state()).is_some_and(|d| d.contains("Refused")), "the draft stays");
    let status = h.state().status.as_ref().map(|s| s.text.clone()).unwrap_or_default();
    assert!(status.contains("protected"), "the refusal is shown: {status:?}");
}

/// #1348: in a read-only document the comment fields can't be typed in. The shared read-only
/// case of the balloon component cannot reach this: whether comments may change is the
/// document's protection.
#[test]
fn comment_fields_are_read_only_where_comments_cant_change() {
    let (mut h, id) = comment_harness();
    h.state_mut().session.doc.settings.protection = Some("readOnly".into());
    h.app_frame();
    click_balloon(&mut h, id);
    type_in(&mut h, "Typed ");
    assert_eq!(draft_text(h.state()), None, "nothing was typed");
    assert!(!crate::panes::has_comment_drafts(h.state()), "and no draft is pending");
    assert_eq!(comment_text(h.state(), id), "Original");
}

// ---------------------------------------------------------------------------------------
// The context menu
// ---------------------------------------------------------------------------------------

/// A right-click at `at`, the button pressed and released a frame apart.
fn right_click(h: &mut H, at: Pos2) {
    h.event(egui::Event::PointerMoved(at));
    h.app_frame();
    for pressed in [true, false] {
        h.event(button(at, egui::PointerButton::Secondary, pressed));
        h.app_frame();
    }
    steps(h, 2);
}

use egui_kittest::kittest::NodeT;

/// Where the open context menu's interactive entry holding `label` is (an entry's label also has
/// its shortcut or submenu arrow, and the ribbon above the page may show the same name; non-interactive
/// headings like "Paste Options:" are skipped).
fn menu_entry(h: &H, label: &str) -> Option<Pos2> {
    let top = h.state().canvas.page_rects().next().map_or(0.0, |(_, r)| r.min.y);
    h.query_all_by_label_contains(label)
        .filter(|n| matches!(n.accesskit_node().role(), egui::accesskit::Role::MenuItem | egui::accesskit::Role::Button))
        .map(|n| n.rect())
        .find(|r| r.min.y >= top)
        .map(|r| r.center())
}

/// Picks `path` in the open context menu with the mouse: over each submenu on the way, then a
/// click on the last entry.
fn pick(h: &mut H, path: &[&str]) {
    let Some((last, submenus)) = path.split_last() else { return };
    for label in submenus {
        let at = menu_entry(h, label).expect(label);
        h.event(egui::Event::PointerMoved(at));
        steps(h, 2);
    }
    let at = menu_entry(h, last).expect(last);
    h.event(egui::Event::PointerMoved(at));
    h.app_frame();
    for pressed in [true, false] {
        h.event(button(at, egui::PointerButton::Primary, pressed));
        h.app_frame();
    }
    steps(h, 2);
}

/// Whether the open context menu has an entry holding each of `labels` (`true`) or none
/// (`false`).
fn assert_menu(h: &H, labels: &[&str], there: bool) {
    for label in labels {
        assert_eq!(menu_entry(h, label).is_some(), there, "{label} in the menu: {there}");
    }
}

/// The screen point at the centre of the object at `pos`, on its page.
fn object_centre(h: &mut H, pos: &Pos) -> Pos2 {
    let rect = h.state_mut().session.layout().object(pos, 0).expect("the object is laid out").rect;
    let page = h.state_mut().session.layout().caret(pos).map_or(0, |c| c.page);
    page_to_screen(h.state_mut(), page, rect.x + rect.w / 2.0, rect.y + rect.h / 2.0).expect("on screen")
}

/// The screen point of the caret at `pos`.
fn caret_point(h: &mut H, pos: &Pos) -> Pos2 {
    let c = h.state_mut().session.layout().caret(pos).expect("laid out");
    page_to_screen(h.state_mut(), c.page, c.x + 1.0, c.top + c.height / 2.0).expect("on screen")
}

/// A document with a table of contents and one heading added after it, so the table is stale.
fn toc_window() -> (H, usize) {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_engine::sample::report()), Default::default());
    a.run("caret.docStart", json!({})).unwrap();
    a.run("references.toc", json!({})).unwrap();
    let h = window(a);
    let entry =
        h.state().session.doc.body.iter().position(|b| b.as_para().is_some_and(|p| p.props.style.as_deref() == Some("TOC1"))).expect("a TOC entry");
    (h, entry)
}

/// Appends a Heading 1 paragraph named `name` to the body.
fn add_heading(h: &mut H, name: &str) {
    use wordcraft_doc::{Block, Paragraph, Path, props::CharProps};
    let end = h.state().session.doc.body.len();
    let heading = Paragraph::with_text(name, CharProps::default()).styled("Heading1");
    h.state_mut().session.doc.insert_block(StoryRef::Body, &Path::top(end), Block::Para(heading)).unwrap();
    h.state_mut().session.relayout();
    steps(h, 6);
}

/// A picture selected in a plain document, and where to right-click it.
fn picture_target() -> (H, Pos2) {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Text before the picture "})).unwrap();
    a.run("insert.picture", picture_params(160)).unwrap();
    let pos = wordcraft_engine::cmd::objects::selected(&a.session).unwrap().0;
    a.session.sel = wordcraft_engine::Selection::caret(Pos::body(0, 0));
    let mut h = window(a);
    let at = object_centre(&mut h, &pos);
    (h, at)
}

/// A rectangle shape selected in a plain document, and where to right-click it.
fn shape_target() -> (H, Pos2) {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Text before the shape "})).unwrap();
    a.run("insert.shape", json!({"kind": "rectangle"})).unwrap();
    let pos = wordcraft_engine::cmd::objects::selected(&a.session).unwrap().0;
    let mut h = window(a);
    let at = object_centre(&mut h, &pos);
    (h, at)
}

/// The caret on a table of contents entry of a stale table.
fn toc_target() -> (H, Pos2) {
    let (mut h, entry) = toc_window();
    add_heading(&mut h, "Fresh heading");
    let at = caret_point(&mut h, &Pos::body(entry, 2));
    (h, at)
}

/// A second paragraph to paste into, with the first paragraph's bold word copied onto a real
/// `MemoryClipboard` so ownership (`holds_ours`) and rich formats work end-to-end.
fn paste_target() -> (H, Pos2) {
    use craft::platform::clipboard::{Clipboard, MemoryClipboard};
    let clipboard = Clipboard::new(MemoryClipboard::default());
    let mut h = crate::test_harness::builder_with(move || crate::test_harness::install_spec().clipboard(clipboard))
        .with_size(egui::vec2(1440.0, 900.0))
        .build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Bold\nTarget")), Default::default()),
        );
    steps(&mut h, 6);
    h.state_mut().run("select.text", json!({"text": "Bold"})).unwrap();
    h.state_mut().run("format.bold", json!({})).unwrap();
    h.state_mut().run("edit.copy", json!({})).unwrap();
    steps(&mut h, 2);
    let at = caret_point(&mut h, &Pos::body(1, 6));
    (h, at)
}

/// A table window with the caret in the cell at row 1, column 2.
fn cell_target() -> (H, Pos2) {
    let mut h = table_window();
    let b = cell(&mut h, 1, 2);
    let at = screen(&mut h, b.x + b.w / 2.0, b.y + b.h / 2.0);
    (h, at)
}

/// A table window with the whole table selected, and a point inside it.
fn table_target() -> (H, Pos2) {
    let (mut h, at) = cell_target();
    h.state_mut().run("table.selectTable", json!({})).unwrap();
    steps(&mut h, 2);
    (h, at)
}

/// A picture in a table cell, and where to right-click it.
fn cell_picture_target() -> (H, Pos2, Pos) {
    let mut h = table_window();
    h.state_mut().run("caret.end", json!({})).unwrap();
    h.state_mut().run("insert.picture", picture_params(60)).unwrap();
    let pos = wordcraft_engine::cmd::objects::selected(&h.state().session).unwrap().0;
    h.state_mut().session.sel = wordcraft_engine::Selection::caret(Pos::body(1, 0));
    steps(&mut h, 4);
    let at = object_centre(&mut h, &pos);
    (h, at, pos)
}

/// One row of [`the_context_menu_rows_follow_the_target`]: how the target is made, the point to
/// right-click, a check before the menu opens, and the rows the menu has and lacks.
struct Target {
    name: &'static str,
    make: fn() -> (H, Pos2),
    before: fn(&H),
    present: &'static [&'static str],
    absent: &'static [&'static str],
}

/// No check before the menu opens.
fn nothing(_: &H) {}

/// #1500: a shape's Format Shape… row opens a pane, but the pane is closed until it is
/// picked, and Shape Fill applies to the selected shape.
fn shape_commands_ready(h: &H) {
    assert!(
        craft::ui::runtime::commands::resolve(&h.ctx, craft::keymap::CommandRef::new("shape.fill")).enabled,
        "Shape Fill applies to the selected shape"
    );
    assert!(!h.state().session.view.format_shape_pane, "the pane starts closed");
}

/// The context menu's rows follow what was right-clicked, as in Word: a picture offers Wrap
/// Text and Insert Caption… (#513, #1230), a shape Format Shape… (#1500), a table of contents
/// entry Update Field and Remove Table of Contents (#1197, #2179), text after a copy the
/// ribbon's Paste items (#2583), a cell the cell's items and the whole table Distribute,
/// AutoFit and Insert Caption… (never Select or Cell Alignment). Choosing a row is the
/// command's own wiring, tested with the command; here only the rows are asserted, except the
/// caption of a picture in a cell, which asks the dialog for a Figure label (not Table).
#[test]
fn the_context_menu_rows_follow_the_target() {
    let targets = [
        Target { name: "picture", make: picture_target, before: nothing, present: &["Wrap Text", "Insert Caption…"], absent: &["Update Field"] },
        // A selected shape is an object like a picture: Wrap Text is its row too (#513).
        Target {
            name: "shape",
            make: shape_target,
            before: shape_commands_ready,
            present: &["Format Shape…", "Wrap Text"],
            absent: &["Update Field"],
        },
        Target {
            name: "TOC entry",
            make: toc_target,
            before: nothing,
            present: &["Paste", "Update Field", "Remove Table of Contents"],
            absent: &["Format Shape…", "Wrap Text"],
        },
        Target {
            name: "text after a copy",
            make: paste_target,
            before: nothing,
            present: &["Paste", "Keep Text Only", "Merge Formatting", "Paste Special…"],
            absent: &["Update Field", "Wrap Text"],
        },
        Target {
            name: "cell",
            make: cell_target,
            before: nothing,
            present: &["Insert", "Delete", "Split Cells", "Text Direction", "Table Properties…"],
            absent: &["Merge Cells", "Distribute Rows", "AutoFit", "Select", "Cell Alignment"],
        },
        Target {
            name: "whole table",
            make: table_target,
            before: nothing,
            present: &["Delete", "Distribute Rows", "Distribute Columns", "AutoFit", "Insert Caption…", "Table Properties…"],
            absent: &["Split Cells", "Merge Cells"],
        },
    ];
    for t in targets {
        let (mut h, at) = (t.make)();
        (t.before)(&h);
        assert_menu(&h, &["Wrap Text", "Update Field", "Distribute Rows"], false);
        right_click(&mut h, at);
        assert_menu(&h, t.present, true);
        assert_menu(&h, t.absent, false);
        if t.name == "cell" {
            assert_eq!(h.state().session.sel.focus.path.cell().map(|(_, r, c)| (r, c)), Some((1, 2)), "the caret moved to the cell");
        }
        if t.name == "whole table" {
            assert!(h.state().session.cell_range().is_some(), "a right-click on the selected table keeps it");
        }
        if t.name == "shape" {
            assert!(!h.state().session.view.format_shape_pane, "the pane stays closed until the row is picked");
        }
    }

    // A picture in a table cell: Insert Caption… proposes a Figure caption, and OK puts it
    // under the picture in that cell.
    let (mut h, at, pos) = cell_picture_target();
    right_click(&mut h, at);
    assert!(wordcraft_engine::cmd::objects::object_selection(&h.state().session).is_some(), "the right-click selected the picture");
    assert_menu(&h, &["Insert Caption…", "Wrap Text"], true);
    pick(&mut h, &["Insert Caption…"]);
    let open = h.state().dialog_host.open_dialogs();
    let caption = open.iter().find(|d| d.key.as_deref() == Some("caption")).expect("the caption dialog is open");
    let label = caption.fields.as_ref().and_then(|f| f.get("label")).and_then(|l| l.as_str()).map(str::to_owned);
    assert_eq!(label.as_deref(), Some("Figure"), "a picture in a table gets a figure caption");
    h.get_by_label("OK").click();
    steps(&mut h, 3);
    let (table, r, c) = pos.path.cell().unwrap();
    let paras: Vec<String> = h.state().session.doc.table(StoryRef::Body, &table).unwrap().rows[r].cells[c]
        .blocks
        .iter()
        .filter_map(|b| b.as_para())
        .map(|p| p.plain_text())
        .collect();
    assert_eq!(paras.last().map(String::as_str), Some("Figure 1"), "{paras:?}");
}

/// #2182: after Update Field has refreshed a table of contents once, the context menu on it
/// still offers Update Field, so a later heading change can be brought in again.
#[test]
fn context_menu_on_a_toc_still_offers_update_field_after_an_update() {
    let (mut h, _) = toc_window();
    for round in 0..2 {
        let name = format!("Fresh heading {round}");
        add_heading(&mut h, &name);
        let entry = h
            .state()
            .session
            .doc
            .body
            .iter()
            .position(|b| b.as_para().is_some_and(|p| p.props.style.as_deref() == Some("TOC1")))
            .expect("a TOC entry");
        let at = caret_point(&mut h, &Pos::body(entry, 2));
        right_click(&mut h, at);
        assert_menu(&h, &["Paste"], true);
        assert!(menu_entry(&h, "Update Field").is_some(), "round {round}: Update Field is offered");
        pick(&mut h, &["Update Field"]);
        let text = h.state().session.doc.plain_text(StoryRef::Body);
        assert_eq!(text.matches(&name).count(), 2, "round {round}: the new heading is listed: {text}");
    }
}

/// A window on `text` as typed into an empty document.
fn text_window(text: &str) -> H {
    window(WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text(text)), Default::default()))
}

/// The words and phrases the open document has a spelling or grammar mark under, in order.
fn marked(h: &mut H) -> Vec<String> {
    let issues = h.state_mut().session.run("review.issues", &json!({})).unwrap();
    issues.as_array().unwrap().iter().filter_map(|i| i["text"].as_str().map(str::to_owned)).collect()
}

/// A right click inside a selection keeps it, and the suggestions, Ignore All and Add to Dictionary
/// are for the misspelled word clicked, not for the one at the selection's end (#11783). The same
/// goes for text selected with a picture, though a picture's own menu has none of these rows.
#[test]
fn a_right_click_inside_a_selection_is_for_the_word_clicked() {
    // Ignore All and Add to Dictionary last for the whole process, so their words are this test's own.
    let text = "The zqalpha, zqbravo, wrld and zqdelta. ";
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text(text)), Default::default());
    a.run("caret.docEnd", json!({})).unwrap();
    a.run("insert.picture", picture_params(60)).unwrap();
    let mut h = window(a);
    let end = |word: &str| text.find(word).unwrap() + word.len();
    let select = |anchor, focus| wordcraft_engine::Selection { anchor: Pos::body(0, anchor), focus: Pos::body(0, focus) };
    let picture_end = text.len() + wordcraft_doc::para::OBJ.len_utf8();
    for (word, row, sel) in [
        ("zqalpha", "Ignore All", select(4, end("zqdelta"))),
        ("zqbravo", "Add to Dictionary", select(end("zqdelta"), 4)),
        ("wrld", "world", select(4, picture_end)),
    ] {
        h.state_mut().session.set_selection(sel.clone());
        steps(&mut h, 2);
        let mut left = marked(&mut h);
        left.retain(|w| w != word);
        let at = caret_point(&mut h, &Pos::body(0, end(word) - 2));
        right_click(&mut h, at);
        assert_eq!(h.state().session.sel, sel, "{row}: the selection stays");
        pick(&mut h, &[row]);
        assert_eq!(marked(&mut h), left, "{row} is for {word}");
        assert_eq!(h.state().session.sel == sel, row != "world", "{row}: only a suggestion ends the selection");
    }
    assert!(h.state().session.doc.plain_text(StoryRef::Body).starts_with(&text.replace("wrld", "world")));
}

/// The spelling issue F7 selected stays the menu's when it is right-clicked, also where a longer
/// grammar issue (here a repeated word) covers it.
#[test]
fn a_right_click_on_a_selected_issue_is_for_that_issue() {
    let mut h = text_window("A sentense sentense.");
    h.state_mut().session.set_selection(wordcraft_engine::Selection::caret(Pos::body(0, 11)));
    h.state_mut().session.run("review.spelling", &json!({})).unwrap();
    steps(&mut h, 2);
    let at = caret_point(&mut h, &Pos::body(0, 14));
    right_click(&mut h, at);
    pick(&mut h, &["sentence"]);
    assert_eq!(h.state().session.doc.plain_text(StoryRef::Body), "A sentense sentence.");
}

/// The menu stays open while its bar gives the page the keyboard back, and while an agent works in
/// the document. The rows for the word clicked stay when it is formatted, and go when its text or
/// its mark does: a suggestion picked then would change other text.
#[test]
fn the_rows_for_the_word_clicked_go_when_it_does() {
    // Ignored last: that lasts for the whole process, so the word is this test's own.
    let changes: [(&str, fn(&mut H)); 2] = [
        ("typed over", |h| h.event(egui::Event::Text("x".into()))),
        ("ignored", |h| assert!(h.state_mut().run("review.ignoreAll", json!({"word": "zqecho"})).is_ok())),
    ];
    for (name, change) in changes {
        let mut h = text_window("The zqecho there.");
        h.state_mut().session.set_selection(wordcraft_engine::Selection { anchor: Pos::body(0, 4), focus: Pos::body(0, 16) });
        steps(&mut h, 2);
        let at = caret_point(&mut h, &Pos::body(0, 6));
        right_click(&mut h, at);
        pick(&mut h, &["Bold"]);
        assert!(menu_entry(&h, "Ignore All").is_some(), "{name}: Bold leaves the rows");
        change(&mut h);
        steps(&mut h, 3);
        assert!(menu_entry(&h, "Ignore All").is_none(), "{name}: the rows are gone");
        assert!(menu_entry(&h, "Paste Special…").is_some(), "{name}: the menu is still open");
    }
}

/// With nothing selected the rows are for the word at the caret, and a chosen one acts on the word
/// that is there by then: they stay when the word is formatted, and go when it is typed into.
#[test]
fn the_rows_for_the_word_at_the_caret_go_when_it_is_typed_into() {
    let mut h = text_window("The helo and wrld there.");
    let at = caret_point(&mut h, &Pos::body(0, 6));
    right_click(&mut h, at);
    pick(&mut h, &["Bold"]);
    assert_menu(&h, &["Ignore All"], true);
    h.event(egui::Event::Text("x".into()));
    steps(&mut h, 3);
    assert_menu(&h, &["Ignore All"], false);
    assert_menu(&h, &["Paste Special…"], true);
}

/// The same word elsewhere has the same synonyms, but it is another word: Synonyms stays while the
/// caret is in the word that it was for, and goes when an agent moves the caret to the other one.
#[test]
fn the_synonyms_go_when_the_caret_goes_to_the_same_word_elsewhere() {
    let mut h = text_window("A good dog and a good cat.");
    let at = caret_point(&mut h, &Pos::body(0, 3));
    right_click(&mut h, at);
    for (off, there) in [(5, true), (19, false)] {
        h.state_mut().run("caret.set", json!({"pos": Pos::body(0, off)})).unwrap();
        steps(&mut h, 3);
        assert_menu(&h, &["Synonyms"], there);
    }
    assert_menu(&h, &["Paste Special…"], true);
}

/// The word clicked in a selection is told by more than its place and its synonyms: when an agent
/// deletes text before the other occurrence of the word, that one is at the place clicked, and
/// Synonyms and the suggestions go all the same.
#[test]
fn the_rows_for_the_word_clicked_go_when_another_occurrence_takes_its_place() {
    for (text, row, word) in [("A good dog and a good cat.", "Synonyms", "good"), ("A zqfoxtrot dog and a zqfoxtrot cat.", "Ignore All", "zqfoxtrot")]
    {
        let mut h = text_window(text);
        let end = text.len() - 1;
        h.state_mut().session.set_selection(wordcraft_engine::Selection { anchor: Pos::body(0, 2), focus: Pos::body(0, end) });
        steps(&mut h, 2);
        let at = caret_point(&mut h, &Pos::body(0, 4));
        right_click(&mut h, at);
        pick(&mut h, &["Bold"]);
        assert_menu(&h, &[row], true);
        let removed = word.len() + " dog and a ".len();
        h.state_mut().session.set_selection(wordcraft_engine::Selection { anchor: Pos::body(0, 2), focus: Pos::body(0, 2 + removed) });
        h.state_mut().run("text.insert", json!({"text": ""})).unwrap();
        h.state_mut().session.set_selection(wordcraft_engine::Selection { anchor: Pos::body(0, 2), focus: Pos::body(0, end - removed) });
        steps(&mut h, 3);
        assert_eq!(h.state().session.doc.plain_text(StoryRef::Body), format!("A {word} cat."), "{row}: the text");
        assert_menu(&h, &[row], false);
        assert_menu(&h, &["Paste Special…"], true);
    }
}

/// With nothing selected the rows are for the word at the caret. They go when the text of its
/// paragraph changes, also where the caret's word has the same rows then: another occurrence that
/// came to its place, or the word with a capital, as the thesaurus ignores case.
#[test]
fn the_rows_for_the_word_at_the_caret_go_when_the_text_of_its_paragraph_changes() {
    for (text, from, to, row) in [
        ("A good dog and a good cat.", "good dog and a ", "", "Synonyms"),
        ("A helo dog and a helo cat.", "helo dog and a ", "", "Ignore All"),
        ("A good dog.", "good", "Good", "Synonyms"),
    ] {
        let mut h = text_window(text);
        let at = caret_point(&mut h, &Pos::body(0, 3));
        right_click(&mut h, at);
        assert_menu(&h, &[row], true);
        h.state_mut().run("edit.replaceAll", json!({"text": from, "with": to})).unwrap();
        steps(&mut h, 3);
        assert_eq!(h.state().session.doc.plain_text(StoryRef::Body), text.replacen(from, to, 1));
        assert_menu(&h, &[row], false);
        assert_menu(&h, &["Paste Special…"], true);
    }
}

/// The rows of the menu from the keyboard go when an agent moves the caret out of the word. The
/// first of them had the keyboard, which stays in the menu, and Escape gives it back to the page.
#[test]
fn the_keyboards_menu_keeps_the_keyboard_when_its_rows_go() {
    let mut h = text_window("The helo and wrld there.");
    h.state_mut().run("caret.set", json!({"pos": Pos::body(0, 6)})).unwrap();
    steps(&mut h, 2);
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F10);
    steps(&mut h, 3);
    assert_menu(&h, &["Ignore All"], true);
    h.state_mut().run("caret.docEnd", json!({})).unwrap();
    steps(&mut h, 3);
    assert_menu(&h, &["Ignore All"], false);
    assert!(h.query_all_by_role(egui::accesskit::Role::MenuItem).any(|n| n.is_focused()), "another row has the keyboard");
    h.key_press(egui::Key::Escape);
    steps(&mut h, 3);
    h.event(egui::Event::Text("y".into()));
    steps(&mut h, 2);
    assert_eq!(h.state().session.doc.plain_text(StoryRef::Body), "The helo and wrld there.y");
}

/// After a button on the bar the page has the keyboard, and a press on a row takes it from there until
/// the row runs. No row has gone, so the first one does not get it: a long menu would scroll back to
/// that one under the pressed pointer.
#[test]
fn a_press_on_a_row_gives_no_other_row_the_keyboard() {
    let mut h = text_window("The helo and wrld there.");
    let at = caret_point(&mut h, &Pos::body(0, 6));
    right_click(&mut h, at);
    pick(&mut h, &["Bold"]);
    let row = menu_entry(&h, "Paragraph…").expect("the row");
    h.event(egui::Event::PointerMoved(row));
    h.event(button(row, egui::PointerButton::Primary, true));
    steps(&mut h, 3);
    assert!(h.query_all_by_role(egui::accesskit::Role::MenuItem).all(|n| !n.is_focused()), "no row has the keyboard");
}

/// Rows go from the menu between the press on a row and the release, or in the very pass of the
/// release: the row that has the pressed one's place in the order by then does not run.
#[test]
fn a_press_on_a_row_runs_no_other_row_when_rows_go() {
    let mut ran = Vec::new();
    for row in [None, Some("Add to Dictionary"), Some("Cut")] {
        for at_once in [false, true] {
            let mut h = text_window("The helo and wrld there.");
            h.state_mut().session.set_selection(wordcraft_engine::Selection { anchor: Pos::body(0, 4), focus: Pos::body(0, 17) });
            h.state_mut().run("edit.copy", json!({})).unwrap();
            let at = caret_point(&mut h, &Pos::body(0, 6));
            right_click(&mut h, at);
            // The dictionary can rank other corrections ahead of "hello". Press a
            // suggestion the menu actually offers and require that same row to go.
            let issue = h.state().canvas.context_issue.as_ref().expect("the spelling issue");
            let suggestion = issue["suggestions"][0].as_str().expect("a correction for helo").to_owned();
            let at = menu_entry(&h, row.unwrap_or(&suggestion)).expect("the row");
            h.event(egui::Event::PointerMoved(at));
            h.event(button(at, egui::PointerButton::Primary, true));
            steps(&mut h, 2);
            h.state_mut().run("edit.replaceAll", json!({"text": "helo", "with": "hello"})).unwrap();
            if !at_once {
                steps(&mut h, 2);
            }
            h.event(button(at, egui::PointerButton::Primary, false));
            steps(&mut h, 3);
            assert_menu(&h, &[&suggestion, "Add to Dictionary"], false);
            if !h.state().canvas.context_menu_open {
                ran.push((row, at_once));
            }
        }
    }
    assert!(ran.is_empty(), "another row ran: {ran:?}");
}

/// A change that takes no row from the menu leaves a press on one alone: the word has no synonyms.
#[test]
fn a_press_on_a_row_counts_when_no_row_goes() {
    let mut h = text_window("The dog and there it was.");
    let at = caret_point(&mut h, &Pos::body(0, 13));
    right_click(&mut h, at);
    assert_menu(&h, &["Synonyms", "Ignore All"], false);
    let at = menu_entry(&h, "Font…").expect("the row");
    h.event(egui::Event::PointerMoved(at));
    h.event(button(at, egui::PointerButton::Primary, true));
    steps(&mut h, 2);
    h.state_mut().run("edit.replaceAll", json!({"text": "it was", "with": "they were"})).unwrap();
    steps(&mut h, 2);
    h.event(button(at, egui::PointerButton::Primary, false));
    steps(&mut h, 3);
    assert!(h.state().modal_open(), "Font… ran");
}

/// The pass in which rows go may be the last one of its frame, as when an agent's edit comes in a frame's second pass.
/// A click on a row that is left counts in the very next frame all the same.
#[test]
fn a_click_on_a_row_counts_right_after_rows_went() {
    let mut h = text_window("The helo and wrld there.");
    let at = caret_point(&mut h, &Pos::body(0, 6));
    right_click(&mut h, at);
    h.ctx.options_mut(|o| o.max_passes = std::num::NonZeroUsize::MIN);
    h.state_mut().run("caret.docEnd", json!({})).unwrap();
    h.app_frame();
    assert_menu(&h, &["Ignore All"], false);
    let at = menu_entry(&h, "Font…").expect("the row");
    click_at(&mut h, at);
    steps(&mut h, 2);
    assert!(h.state().modal_open(), "Font… ran");
}

/// An agent's request that comes while the first pass of a frame runs is served in the second, if there is one, and that
/// pass may show the window twice: to measure it and to draw it. Rows go there as in any other pass: a press
/// on one runs nothing, and the keyboard goes to a row that is left.
#[test]
fn rows_go_in_the_second_pass_of_a_frame_as_in_the_first() {
    let mut wrong = Vec::new();
    for pressed in [true, false] {
        let request = std::rc::Rc::new(std::cell::Cell::new(false));
        let waiting = request.clone();
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
            move |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                if waiting.get() && ctx.current_pass_index() == 0 {
                    ctx.request_discard("the test: run this pass again");
                } else if waiting.take() {
                    app.run("caret.docEnd", json!({})).unwrap();
                }
                app.logic(&ctx);
                app.ui(ui);
            },
            WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("The helo and wrld there.")), Default::default()),
        );
        steps(&mut h, 6);
        let at = caret_point(&mut h, &Pos::body(0, 6));
        right_click(&mut h, at);
        let at = menu_entry(&h, "Add to Dictionary").expect("the row");
        if pressed {
            h.event(egui::Event::PointerMoved(at));
            h.event(button(at, egui::PointerButton::Primary, true));
            steps(&mut h, 2);
        }
        request.set(true);
        steps(&mut h, 3);
        assert_menu(&h, &["Add to Dictionary"], false);
        if pressed {
            h.event(button(at, egui::PointerButton::Primary, false));
            steps(&mut h, 3);
            if !h.state().canvas.context_menu_open {
                wrong.push("another row ran");
            }
        } else if h.query_all_by_role(egui::accesskit::Role::MenuItem).all(|n| !n.is_focused()) {
            wrong.push("no row has the keyboard");
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// A typed letter and a screen reader's click name a row of the menu as it was last shown. When rows go in that frame,
/// or went in the one before, they run no other row.
#[test]
fn a_letter_and_a_screen_readers_click_run_no_other_row_when_rows_go() {
    let mut ran = Vec::new();
    for by in ["the letter C", "a screen reader"] {
        let mut h = text_window("The helo and wrld there.");
        h.state_mut().session.set_selection(wordcraft_engine::Selection { anchor: Pos::body(0, 4), focus: Pos::body(0, 17) });
        let at = caret_point(&mut h, &Pos::body(0, 6));
        right_click(&mut h, at);
        // Each event has a frame of its own, and the rows go in the first.
        if by == "the letter C" {
            h.key_press(egui::Key::C);
        } else {
            h.event(egui::Event::PointerMoved(at));
            h.get_by_role_and_label(egui::accesskit::Role::MenuItem, "Cut").click_accesskit();
        }
        h.state_mut().run("edit.replaceAll", json!({"text": "helo", "with": "hello"})).unwrap();
        steps(&mut h, 4);
        assert_menu(&h, &["Add to Dictionary"], false);
        if !h.state().canvas.context_menu_open {
            ran.push(by);
        }
    }
    assert!(ran.is_empty(), "another row ran than Cut, by {ran:?}");
}

/// The menu from the keyboard has no pointer: in a selection it is for the word at the caret, also
/// after a right click on another word of it.
#[test]
fn the_keyboards_menu_in_a_selection_is_for_the_word_at_the_caret() {
    let mut h = text_window("The helo and wrld there.");
    h.state_mut().session.set_selection(wordcraft_engine::Selection { anchor: Pos::body(0, 4), focus: Pos::body(0, 17) });
    steps(&mut h, 2);
    let at = caret_point(&mut h, &Pos::body(0, 6));
    right_click(&mut h, at);
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    h.event(key(egui::Key::Escape, egui::Modifiers::NONE));
    steps(&mut h, 3);
    assert!(!h.state().canvas.context_menu_open, "Escape closed the pointer's menu");
    h.event(key(egui::Key::F10, egui::Modifiers::SHIFT));
    steps(&mut h, 3);
    assert!(h.state().canvas.context_menu_open, "Shift+F10 opened the menu");
    pick(&mut h, &["world"]);
    assert_eq!(h.state().session.doc.plain_text(StoryRef::Body), "The helo and world there.");
}

/// A double-click selects a word with the space after it, so the selection ends at the next word.
/// The Synonyms of a right click on the word are its own all the same, and replace it.
#[test]
fn the_synonyms_of_a_double_clicked_word_are_its_own() {
    let a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("A good big dog.")), Default::default());
    let mut h = window_dt(a, Some(1.0 / 60.0));
    let at = caret_point(&mut h, &Pos::body(0, 4));
    double_click_at(&mut h, at);
    assert_eq!(h.state().session.sel.focus, Pos::body(0, 7), "the selection ends at the next word");
    right_click(&mut h, at);
    pick(&mut h, &["Synonyms", "fine"]);
    assert_eq!(h.state().session.doc.plain_text(StoryRef::Body), "A fine big dog.");
}

/// The right half of the space a double-click selected hits the selection's end, where the next
/// word starts: the Synonyms are still those of the selected word.
#[test]
fn the_right_half_of_a_double_clicked_trailing_space_is_for_the_selected_word() {
    let a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("A good big dog.")), Default::default());
    let mut h = window_dt(a, Some(1.0 / 60.0));
    let word = caret_point(&mut h, &Pos::body(0, 4));
    double_click_at(&mut h, word);
    assert_eq!(h.state().session.sel.focus, Pos::body(0, 7), "the selection ends at the next word");
    let end = caret_point(&mut h, &Pos::body(0, 7));
    right_click(&mut h, end - egui::vec2(3.0, 0.0));
    pick(&mut h, &["Synonyms", "fine"]);
    assert_eq!(h.state().session.doc.plain_text(StoryRef::Body), "A fine big dog.");
}

/// A double-click selects every space after the word: the right half of the last of two spaces is
/// still for the selected word.
#[test]
fn the_right_half_of_two_selected_trailing_spaces_is_for_the_selected_word() {
    let a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("A good  big dog.")), Default::default());
    let mut h = window_dt(a, Some(1.0 / 60.0));
    let word = caret_point(&mut h, &Pos::body(0, 4));
    double_click_at(&mut h, word);
    assert_eq!(h.state().session.sel.focus, Pos::body(0, 8), "the selection ends at the next word");
    let end = caret_point(&mut h, &Pos::body(0, 8));
    right_click(&mut h, end - egui::vec2(3.0, 0.0));
    pick(&mut h, &["Synonyms", "fine"]);
    assert_eq!(h.state().session.doc.plain_text(StoryRef::Body), "A fine  big dog.");
}

/// A selection of spaces only has no word in it: the right click on it has no proofing rows, and no
/// Synonyms for the words around it.
#[test]
fn a_selection_of_spaces_has_no_synonyms() {
    let mut h = text_window("A good  big dog.");
    let sel = wordcraft_engine::Selection { anchor: Pos::body(0, 6), focus: Pos::body(0, 7) };
    h.state_mut().session.set_selection(sel.clone());
    steps(&mut h, 2);
    let at = caret_point(&mut h, &Pos::body(0, 6));
    right_click(&mut h, at);
    assert!(h.state().canvas.context_menu_open, "the menu is open");
    assert_eq!(h.state().session.sel, sel, "the selection is kept");
    assert!(menu_entry(&h, "Cut").is_some(), "the menu's rows are shown");
    assert!(menu_entry(&h, "Synonyms").is_none(), "but not Synonyms");
}

/// A suggestion the engine refuses (a read-only document) leaves the selection as it was.
#[test]
fn a_refused_suggestion_keeps_the_selection() {
    let mut h = text_window("The helo and wrld there.");
    let sel = wordcraft_engine::Selection { anchor: Pos::body(0, 4), focus: Pos::body(0, 17) };
    h.state_mut().session.set_selection(sel.clone());
    steps(&mut h, 2);
    let at = caret_point(&mut h, &Pos::body(0, 15));
    right_click(&mut h, at);
    h.state_mut().session.doc.settings.protection = Some("readOnly".into());
    pick(&mut h, &["world"]);
    assert_eq!(h.state().session.doc.plain_text(StoryRef::Body), "The helo and wrld there.", "the text is protected");
    assert_eq!(h.state().session.sel, sel, "and the selection is as it was");
}

/// With just the caret in a cell, right-click › Delete › Delete Table removes the table, in
/// one undo step (#1198: the menu offered only Delete Cells there).
#[test]
fn a_right_click_in_a_cell_deletes_the_table() {
    let mut h = table_window();
    let b = cell(&mut h, 0, 1);
    let at = screen(&mut h, b.x + b.w / 2.0, b.y + b.h / 2.0);
    right_click(&mut h, at);
    assert!(h.state().session.cell_range().is_none(), "just the caret");
    let depth = h.state().session.undo_depth();
    pick(&mut h, &["Delete", "Delete Table"]);
    assert!(h.state().session.doc.body.iter().all(|b| b.as_table().is_none()));
    assert_eq!(h.state().session.undo_depth(), depth + 1);
}

/// With a column's cells selected, a right-click on one of them keeps them: the menu is a
/// column's (Merge Cells, Distribute) and its Text Direction turns just the column, in one
/// undo step; one on a cell beside them drops them, though that cell lies between the
/// selection's ends in the text, and the menu is a cell's again.
#[test]
fn a_right_click_keeps_selected_cells_only_on_them() {
    use wordcraft_doc::props::TextDirection;
    let mut h = table_window();
    h.state_mut().run("table.selectColumn", json!({})).unwrap();
    assert_eq!(h.state().session.cell_range().map(|r| (r.rows, r.cols)), Some(((0, 1), (0, 0))));
    let on = cell(&mut h, 1, 0);
    let at = screen(&mut h, on.x + on.w / 2.0, on.y + on.h / 2.0);
    right_click(&mut h, at);
    assert_eq!(h.state().session.cell_range().map(|r| r.cols), Some((0, 0)), "still the column");
    assert_menu(&h, &["Merge Cells", "Distribute Rows", "Distribute Columns", "Text Direction"], true);
    assert_menu(&h, &["Split Cells", "AutoFit"], false);
    let depth = h.state().session.undo_depth();
    pick(&mut h, &["Text Direction"]);
    assert_eq!(h.state().session.undo_depth(), depth + 1);
    let t = h.state().session.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    let dir = |r: usize, c: usize| t.rows[r].cells[c].props.text_direction;
    assert_eq!(
        [dir(0, 0), dir(1, 0), dir(0, 1), dir(1, 2)],
        [TextDirection::Down, TextDirection::Down, TextDirection::Horizontal, TextDirection::Horizontal]
    );
    let beside = cell(&mut h, 0, 2);
    let at = screen(&mut h, beside.x + beside.w / 2.0, beside.y + beside.h / 2.0);
    right_click(&mut h, at);
    assert!(h.state().session.cell_range().is_none(), "the column is no longer selected");
    assert_eq!(h.state().session.sel.focus.path.cell().map(|(_, r, c)| (r, c)), Some((0, 2)));
    assert_menu(&h, &["Split Cells"], true);
    assert_menu(&h, &["Merge Cells"], false);
}

// ---------------------------------------------------------------------------------------
// Tracked change tips
// ---------------------------------------------------------------------------------------

/// #7887: resting the pointer on a tracked insertion shows a tip with the change's kind, its
/// author and its time; beside the change, or with markup hidden, there is none.
#[test]
fn hovering_a_tracked_change_shows_its_author_and_time() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Plain words here")), Default::default());
    a.session.author = "Ada Reviewer".into();
    a.run("caret.docStart", json!({})).unwrap();
    a.run("review.trackChanges", json!({"value": true})).unwrap();
    a.run("text.insert", json!({"text": "Inserted "})).unwrap();
    assert_eq!(a.session.doc.revisions.len(), 1, "one tracked insertion");
    // A fixed time with no UTC time beside it, as a file's change has, so it shows as written
    // whatever the machine's zone (`local_time` covers the changes made here).
    a.session.doc.revisions[0].date = "2026-11-20T14:05:00Z".into();
    a.session.doc.revisions[0].date_utc = None;
    let mut h = window(a);
    let point_at = |h: &mut H, off: usize| {
        let c = h.state_mut().session.layout().caret(&Pos { story: StoryRef::Body, path: wordcraft_doc::Path::top(0), off }).unwrap();
        let at = screen(h, c.x, c.top + c.height / 2.0);
        h.event(egui::Event::PointerMoved(at));
        super::rest_for_tip(h);
    };
    let tips = |h: &H| h.query_all_by_label_contains("Inserted Ada Reviewer 2026-11-20 14:05").count();
    // Between "Inserted" and its "e", then on "words", which was there before tracking began.
    point_at(&mut h, 2);
    assert!(tips(&h) > 0, "the inserted text's tip says it was inserted, by whom and when");
    point_at(&mut h, "Inserted Plain w".len());
    assert_eq!(tips(&h), 0, "text that wasn't changed has no tip");
    h.state_mut().session.view.show_markup = false;
    point_at(&mut h, 2);
    assert_eq!(tips(&h), 0, "with markup hidden the change isn't marked, so it has no tip");
}

/// #7887: a paragraph whose own formatting changed while tracking (here its alignment) shows a
/// Formatted tip on its text, while the markup shows formatting.
#[test]
fn hovering_a_paragraph_with_tracked_formatting_shows_formatted() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("A centred line")), Default::default());
    a.session.author = "Ada Reviewer".into();
    a.run("review.trackChanges", json!({"value": true})).unwrap();
    a.run("para.alignCenter", json!({})).unwrap();
    assert!(a.session.doc.body[0].as_para().is_some_and(|p| p.props.fmt_change.is_some()), "the alignment is a tracked change");
    let mut h = window(a);
    let point_at = |h: &mut H| {
        let c = h.state_mut().session.layout().caret(&Pos { story: StoryRef::Body, path: wordcraft_doc::Path::top(0), off: 4 }).unwrap();
        let at = screen(h, c.x, c.top + c.height / 2.0);
        h.event(egui::Event::PointerMoved(at));
        super::rest_for_tip(h);
    };
    let tips = |h: &H| h.query_all_by_label_contains("Formatted Ada Reviewer").count();
    point_at(&mut h);
    assert!(tips(&h) > 0, "the paragraph's text shows its formatting change");
    h.state_mut().session.prefs.markup.formatting = false;
    // The canvas asks for a tip again only when the pointer moves: away to the toggle and back.
    h.event(egui::Event::PointerGone);
    point_at(&mut h);
    assert_eq!(tips(&h), 0, "with formatting markup off the change isn't marked, so it has no tip");
}

/// #7887 review: a link in a footnote shows its tip while the caret is in the body. The hover
/// looks in the story under the pointer, so the link's tip still comes before the tracked
/// change tip there.
#[test]
fn a_footnote_link_shows_its_tip_with_the_caret_in_the_body() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Body text")), Default::default());
    a.run("caret.docEnd", json!({})).unwrap();
    a.run("review.trackChanges", json!({"value": true})).unwrap();
    a.run("references.footnote", json!({"text": "Note link"})).unwrap();
    let note = a.session.sel.focus.story;
    let pos = |off: usize| json!({"story": note, "path": [0], "off": off});
    a.run("select.range", json!({"anchor": pos(5), "focus": pos(9)})).unwrap();
    a.run("insert.link", json!({"url": "https://example.com/note"})).unwrap();
    a.run("caret.set", json!({"pos": {"block": 0, "off": 2}})).unwrap();
    assert_eq!(a.session.sel.focus.story, StoryRef::Body);
    // The whole page in the window, footnote area and all.
    a.run("view.zoom", json!({"value": 40})).unwrap();
    let mut h = window(a);
    let c = h.state_mut().session.layout().caret(&Pos { story: note, path: wordcraft_doc::Path::top(0), off: 7 }).unwrap();
    let at = screen(&mut h, c.x, c.top + c.height / 2.0);
    h.event(egui::Event::PointerMoved(at));
    super::rest_for_tip(&mut h);
    assert!(h.query_all_by_label_contains("https://example.com/note").count() > 0, "the footnote's link shows its tip (pointer at {at:?})");
    assert_eq!(h.query_all_by_label_contains("Inserted ").count(), 0, "not the tracked insertion's tip");
}

/// #8849: choosing Paste in the right-click context menu pastes from the system clipboard
/// directly without relying on a platform `RequestPaste` round-trip.
#[test]
fn context_menu_paste_inserts_system_clipboard_text() {
    use craft::platform::clipboard::{Clipboard, Flavor, MemoryClipboard};
    let mut clipboard = Clipboard::new(MemoryClipboard::default());
    let _ = clipboard.write(&[Flavor::text("pasted text")]).unwrap();
    let mut h = crate::test_harness::builder_with(move || crate::test_harness::install_spec().clipboard(clipboard))
        .with_size(egui::vec2(1440.0, 900.0))
        .build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hello ")), Default::default()),
        );
    steps(&mut h, 6);
    let at = caret_point(&mut h, &Pos::body(0, 6));
    right_click(&mut h, at);
    assert!(h.state().canvas.context_menu_open, "menu open");
    pick(&mut h, &["Paste"]);
    steps(&mut h, 3);
    assert_eq!(h.state().session.doc.body[0].as_para().unwrap().plain_text(), "Hello pasted text");
}

/// #10925: Word 365 dynamic Paste Options adapt to clipboard contents (1 icon for plain text,
/// 4 icons including Picture for rich formatted content) and live-preview each option on hover
/// without mutating the document or undo stack.
#[test]
fn context_menu_paste_options_adapt_to_clipboard_and_live_preview_on_hover() {
    use craft::platform::clipboard::{Clipboard, Flavor, MemoryClipboard};

    // 1. Plain-text-only clipboard shows a single Paste icon (no Merge Formatting / Keep Text Only).
    let mut clipboard = Clipboard::new(MemoryClipboard::default());
    let _ = clipboard.write(&[Flavor::text("plain clip")]).unwrap();
    let mut plain_h = crate::test_harness::builder_with(move || crate::test_harness::install_spec().clipboard(clipboard))
        .with_size(egui::vec2(1440.0, 900.0))
        .build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hello ")), Default::default()),
        );
    steps(&mut plain_h, 6);
    let at = caret_point(&mut plain_h, &Pos::body(0, 6));
    right_click(&mut plain_h, at);
    assert_menu(&plain_h, &["Paste", "Paste Special…"], true);
    assert_menu(&plain_h, &["Merge Formatting", "Keep Text Only", "Picture"], false);

    // 2. Rich copied selection shows all 4 Paste Options icons (Keep Source Formatting, Merge
    // Formatting, Picture, Keep Text Only) and hovering previews live without mutating doc/undo.
    let (mut h, at) = paste_target();
    let before_doc = h.state().session.doc.clone();
    let before_undo = h.state().session.undo_depth();
    right_click(&mut h, at);
    assert_menu(&h, &["Paste — Keep Source Formatting", "Merge Formatting", "Picture", "Keep Text Only", "Paste Special…"], true);

    let keep_pos = menu_entry(&h, "Paste — Keep Source Formatting").expect("Keep Source Formatting icon button");
    h.event(egui::Event::PointerMoved(keep_pos));
    steps(&mut h, 3);
    assert_eq!(h.state().canvas.command_previewed.as_ref().map(|(id, _)| id.as_str()), Some("edit.paste"));
    assert_eq!(crate::canvas::page_doc(h.state()).body[1].as_para().unwrap().plain_text(), "TargetBold");
    assert_eq!(h.state().session.doc, before_doc, "preview must not mutate the real document");
    assert_eq!(h.state().session.undo_depth(), before_undo, "preview must not pollute undo history");

    let merge_pos = menu_entry(&h, "Merge Formatting").expect("Merge Formatting icon button");
    h.event(egui::Event::PointerMoved(merge_pos));
    steps(&mut h, 3);
    assert_eq!(
        h.state().canvas.command_previewed.as_ref().map(|(id, _)| id.as_str()),
        Some("edit.pasteMerge"),
        "hovering Merge Formatting live-previews edit.pasteMerge"
    );
    assert_eq!(
        crate::canvas::page_doc(h.state()).body[1].as_para().unwrap().plain_text(),
        "TargetBold",
        "preview document must contain the pasted text for Merge Formatting"
    );
    assert_eq!(h.state().session.doc, before_doc, "preview must not mutate the real document");
    assert_eq!(h.state().session.undo_depth(), before_undo, "preview must not pollute undo history");

    let text_only_pos = menu_entry(&h, "Keep Text Only").expect("Keep Text Only icon button");
    h.event(egui::Event::PointerMoved(text_only_pos));
    steps(&mut h, 3);
    assert_eq!(
        h.state().canvas.command_previewed.as_ref().map(|(id, _)| id.as_str()),
        Some("edit.pasteText"),
        "hovering Keep Text Only live-previews edit.pasteText"
    );
    assert_eq!(
        crate::canvas::page_doc(h.state()).body[1].as_para().unwrap().plain_text(),
        "TargetBold",
        "preview document must contain the pasted text for Keep Text Only"
    );
    assert_eq!(h.state().session.doc, before_doc, "preview must not mutate the real document");
    assert_eq!(h.state().session.undo_depth(), before_undo, "preview must not pollute undo history");

    let picture_pos = menu_entry(&h, "Picture").expect("Picture icon button");
    h.event(egui::Event::PointerMoved(picture_pos));
    steps(&mut h, 3);
    assert_eq!(
        h.state().canvas.command_previewed.as_ref().map(|(id, _)| id.as_str()),
        Some("insert.picture"),
        "hovering Picture live-previews insert.picture"
    );
    assert!(!crate::canvas::page_doc(h.state()).body[1].as_para().unwrap().objects.is_empty(), "preview document must contain the pasted picture");
    assert_eq!(h.state().session.doc, before_doc, "preview must not mutate the real document");
    assert_eq!(h.state().session.undo_depth(), before_undo, "preview must not pollute undo history");

    // Moving off the Paste Options strip clears the live preview and restores page_doc.
    let font_pos = menu_entry(&h, "Font…").expect("Font… row");
    h.event(egui::Event::PointerMoved(font_pos));
    steps(&mut h, 3);
    assert_eq!(h.state().canvas.command_previewed, None, "moving off Paste Options clears preview");
    assert_eq!(crate::canvas::page_doc(h.state()), &before_doc, "moving off restores original document");
}

/// A paste that adds pages is previewed too, and its request doesn't carry the clipboard's content.
#[test]
fn context_menu_previews_a_paste_that_adds_pages() {
    let (mut h, at) = paste_target();
    let long = "A long line of text.\n".repeat(200);
    crate::system_clipboard::handle(h.state()).unwrap().put(&[craft::ui::runtime::commands::ClipItem::Text(long.as_str().into())]);
    h.state_mut().clipboard_published = false;
    let pages = h.state_mut().session.layout().pages.len();
    right_click(&mut h, at);
    let paste = menu_entry(&h, "Paste").expect("Paste icon");
    h.event(egui::Event::PointerMoved(paste));
    steps(&mut h, 3);
    let (_, _, shown) = h.state().canvas.shown_preview().expect("the paste is previewed");
    assert!(shown.pages.len() > pages);
    let (_, params) = h.state().canvas.command_previewed.as_ref().unwrap();
    assert!(params.to_string().len() < long.len());
}

/// Opening the menu doesn't read the clipboard's bitmap; the first hover over Picture does, once.
#[test]
fn context_menu_reads_the_clipboard_picture_only_when_it_is_wanted() {
    use craft::platform::clipboard::{Clipboard, ClipboardBackend, ClipboardError, ClipboardImage, Flavor, MemoryClipboard, RGBA8};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Counting(MemoryClipboard, Arc<AtomicUsize>);
    impl ClipboardBackend for Counting {
        fn write(&mut self, flavors: &[Flavor]) -> Result<usize, ClipboardError> {
            self.0.write(flavors)
        }
        fn read(&mut self, mimes: &[&str], limit: u64) -> Result<Option<Flavor>, ClipboardError> {
            self.0.read(mimes, limit)
        }
        fn read_image(&mut self, limit: u64) -> Result<Option<ClipboardImage>, ClipboardError> {
            self.1.fetch_add(1, Ordering::Relaxed);
            self.0.read_image(limit)
        }
        fn read_files(&mut self, limit: usize) -> Result<Option<Vec<std::path::PathBuf>>, ClipboardError> {
            self.0.read_files(limit)
        }
        fn has(&mut self, mimes: &[&str]) -> bool {
            self.0.has(mimes)
        }
        fn formats(&mut self) -> Vec<String> {
            self.0.formats()
        }
    }

    let reads = Arc::new(AtomicUsize::new(0));
    let mut pixels = [4u32.to_le_bytes(), 4u32.to_le_bytes()].concat();
    pixels.extend([200u8; 64]);
    // Written to the backend, as another program would: `Clipboard::write` would make it ours.
    let mut backend = Counting(MemoryClipboard::default(), reads.clone());
    let _ = backend.write(&[Flavor::new(RGBA8, pixels)]).unwrap();
    let clipboard = Clipboard::new(backend);
    let mut h = crate::test_harness::builder_with(move || crate::test_harness::install_spec().clipboard(clipboard))
        .with_size(egui::vec2(1440.0, 900.0))
        .build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hello ")), Default::default()),
        );
    steps(&mut h, 6);
    let at = caret_point(&mut h, &Pos::body(0, 6));
    let before = reads.load(Ordering::Relaxed);
    right_click(&mut h, at);
    assert_menu(&h, &["Paste"], true);
    assert_eq!(reads.load(Ordering::Relaxed), before, "opening the menu reads no pixels");
    let paste = menu_entry(&h, "Paste").expect("Paste icon");
    h.event(egui::Event::PointerMoved(paste));
    steps(&mut h, 6);
    assert_eq!(reads.load(Ordering::Relaxed), before + 1, "the hover reads them once");
    click_at(&mut h, paste);
    steps(&mut h, 3);
    assert_eq!(h.state().session.doc.media.len(), 1);
}

/// Escape inside a table submenu closes it and it stays closed, with the menu still open.
#[test]
fn a_context_submenu_closed_by_escape_stays_closed() {
    let (mut h, at) = cell_target();
    right_click(&mut h, at);
    let insert = menu_entry(&h, "Insert").expect("Insert submenu row");
    h.event(egui::Event::PointerMoved(insert));
    steps(&mut h, 40);
    let rows = menu_entry(&h, "Insert Rows Above").expect("the submenu opens on hover");
    h.event(egui::Event::PointerMoved(rows));
    steps(&mut h, 3);
    assert!(menu_entry(&h, "Insert Rows Above").is_some(), "it stays open with the pointer in it");
    h.event(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() });
    steps(&mut h, 20);
    assert!(menu_entry(&h, "Insert Rows Above").is_none(), "it stays closed");
}

/// #10925: Clicking a Paste Options icon commits the captured clipboard snapshot rather than
/// reading or supplementing from a later clipboard value.
#[test]
fn context_menu_paste_commits_captured_snapshot_even_if_clipboard_changes() {
    use craft::platform::clipboard::{Clipboard, MemoryClipboard};
    use craft::ui::runtime::commands::ClipItem;

    for (label, expected_text, expected_bold) in
        [("Paste — Keep Source Formatting", "TargetBold", true), ("Merge Formatting", "TargetBold", true), ("Keep Text Only", "TargetBold", false)]
    {
        let (mut h, at) = paste_target();
        right_click(&mut h, at);
        assert!(h.state().canvas.context_menu_open);

        // Overwrite the live system clipboard with different plain text and HTML after the menu opens.
        let clip = crate::system_clipboard::handle(h.state()).expect("installed clipboard");
        clip.put(&[ClipItem::Text("LATER".into()), ClipItem::Html("<p><i>LATER_HTML</i></p>".into())]);

        let pos = menu_entry(&h, label).unwrap_or_else(|| panic!("menu entry {label}"));
        click_at(&mut h, pos);
        steps(&mut h, 3);
        let para = h.state().session.doc.body[1].as_para().unwrap();
        assert_eq!(para.plain_text(), expected_text, "{label}: committed paste must use captured snapshot, not live clipboard");
        assert_eq!(para.props_of_char(6).bold.unwrap_or(false), expected_bold, "{label}: formatting matches captured snapshot");
    }

    // External plain-text snapshot must not be supplemented with HTML added to the clipboard later.
    let mut clipboard = Clipboard::new(MemoryClipboard::default());
    let _ = clipboard.write(&[craft::platform::clipboard::Flavor::text("captured plain")]).unwrap();
    let mut ext_h = crate::test_harness::builder_with(move || crate::test_harness::install_spec().clipboard(clipboard))
        .with_size(egui::vec2(1440.0, 900.0))
        .build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hi ")), Default::default()),
        );
    steps(&mut ext_h, 6);
    let at = caret_point(&mut ext_h, &Pos::body(0, 3));
    right_click(&mut ext_h, at);
    let clip = crate::system_clipboard::handle(ext_h.state()).unwrap();
    clip.put(&[ClipItem::Text("later".into()), ClipItem::Html("<p><b>later html</b></p>".into())]);
    pick(&mut ext_h, &["Paste"]);
    steps(&mut ext_h, 3);
    let para = ext_h.state().session.doc.body[0].as_para().unwrap();
    assert_eq!(para.plain_text(), "Hi captured plain");
    assert!(!para.props_of_char(3).bold.unwrap_or(false));
}

/// #10925: Table-specific Paste Options (`Paste as Nested Table`) appear when pasting a copied
/// table into a table cell, live-preview nesting on hover, and commit `edit.pasteNestedTable`.
#[test]
fn context_menu_table_paste_options_show_preview_and_commit_nested_table() {
    use craft::platform::clipboard::{Clipboard, MemoryClipboard};

    let clipboard = Clipboard::new(MemoryClipboard::default());
    let mut h = crate::test_harness::builder_with(move || crate::test_harness::install_spec().clipboard(clipboard))
        .with_size(egui::vec2(1440.0, 900.0))
        .build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default()),
        );
    steps(&mut h, 6);
    h.state_mut().run("insert.table", json!({"rows": 2, "cols": 2})).unwrap();
    h.state_mut().run("text.insert", json!({"text": "src"})).unwrap();
    h.state_mut().run("table.selectTable", json!({})).unwrap();
    h.state_mut().run("edit.copy", json!({})).unwrap();
    // Append a body paragraph outside the table to verify outside-table behavior too.
    h.state_mut().run("caret.docEnd", json!({})).unwrap();
    h.state_mut().run("text.insert", json!({"text": "Outside"})).unwrap();
    steps(&mut h, 4);

    // Outside a table cell, Paste as Nested Table is not offered even with a table on the clipboard.
    let outside_at = caret_point(&mut h, &Pos::body(1, 3));
    right_click(&mut h, outside_at);
    assert_menu(&h, &["Paste — Keep Source Formatting", "Merge Formatting"], true);
    assert_menu(&h, &["Paste as Nested Table"], false);
    h.event(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() });
    h.event(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: false, repeat: false, modifiers: Default::default() });
    steps(&mut h, 3);

    // Inside a table cell with a copied table, Paste as Nested Table is offered, previews, and commits.
    let b = cell(&mut h, 1, 1);
    let cell_at = screen(&mut h, b.x + b.w / 2.0, b.y + b.h / 2.0);
    let before_doc = h.state().session.doc.clone();
    let before_undo = h.state().session.undo_depth();
    right_click(&mut h, cell_at);
    assert_menu(&h, &["Paste as Nested Table"], true);

    let nested_pos = menu_entry(&h, "Paste as Nested Table").expect("Paste as Nested Table icon");
    h.event(egui::Event::PointerMoved(nested_pos));
    steps(&mut h, 3);
    assert_eq!(h.state().canvas.command_previewed.as_ref().map(|(id, _)| id.as_str()), Some("edit.pasteNestedTable"));
    let preview_table = crate::canvas::page_doc(h.state()).body[0].as_table().unwrap();
    assert!(
        preview_table.rows[1].cells[1].blocks.iter().any(|blk| blk.as_table().is_some()),
        "hovering Paste as Nested Table live-previews nested table inside target cell"
    );
    assert_eq!(h.state().session.doc, before_doc);
    assert_eq!(h.state().session.undo_depth(), before_undo);

    click_at(&mut h, nested_pos);
    steps(&mut h, 3);
    let committed_table = h.state().session.doc.body[0].as_table().unwrap();
    assert!(
        committed_table.rows[1].cells[1].blocks.iter().any(|blk| blk.as_table().is_some()),
        "clicking Paste as Nested Table nests the copied table in the cell"
    );
    assert_eq!(h.state().session.undo_depth(), before_undo + 1);
}

/// #10925: Focusing a Paste Options item via keyboard previews it live on the page, and canceling
/// the menu via Escape restores the original document state with zero undo-stack pollution.
#[test]
fn context_menu_paste_options_preview_on_keyboard_focus_and_restore_on_cancel() {
    let (mut h, _at) = paste_target();
    let before_doc = h.state().session.doc.clone();
    let before_undo = h.state().session.undo_depth();
    h.state_mut().run("caret.set", json!({"pos": {"block": 1, "off": 6}})).unwrap();
    h.state_mut().run("ui.contextMenu", json!({})).unwrap();
    steps(&mut h, 3);
    assert!(h.state().canvas.context_menu_open);

    let press_key = |h: &mut H, key: egui::Key| {
        h.event(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() });
        h.app_frame();
        h.event(egui::Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: Default::default() });
        steps(h, 2);
    };

    // Move keyboard focus with ArrowDown onto the Paste Options row (Keep Source Formatting), then
    // ArrowRight onto Merge Formatting (without hovering either).
    h.event(egui::Event::PointerMoved(pos2(5.0, 5.0)));
    steps(&mut h, 2);
    let mut reached_strip = false;
    for _ in 0..6 {
        press_key(&mut h, egui::Key::ArrowDown);
        if h.state().canvas.command_previewed.as_ref().map(|(id, _)| id.as_str()) == Some("edit.paste") {
            reached_strip = true;
            break;
        }
    }
    assert!(reached_strip, "ArrowDown must focus the Paste Options strip and preview Keep Source Formatting");
    press_key(&mut h, egui::Key::ArrowRight);
    assert_eq!(
        h.state().canvas.command_previewed.as_ref().map(|(id, _)| id.as_str()),
        Some("edit.pasteMerge"),
        "ArrowRight must move focus to Merge Formatting and trigger live preview"
    );
    assert_eq!(crate::canvas::page_doc(h.state()).body[1].as_para().unwrap().plain_text(), "TargetBold");
    assert_eq!(h.state().session.doc, before_doc);
    assert_eq!(h.state().session.undo_depth(), before_undo);

    // Canceling the menu with Escape clears the preview and restores the original document state.
    press_key(&mut h, egui::Key::Escape);
    assert!(!h.state().canvas.context_menu_open, "Escape closes the context menu");
    assert_eq!(h.state().canvas.command_previewed, None, "cancel clears command_previewed");
    assert_eq!(crate::canvas::page_doc(h.state()), &before_doc, "cancel restores page_doc");
    assert_eq!(h.state().session.doc, before_doc, "cancel leaves session document untouched");
    assert_eq!(h.state().session.undo_depth(), before_undo, "cancel leaves undo depth untouched");
}

/// #10925: Hovering Keep Source Formatting and then moving focus to Merge Formatting with ArrowRight
/// without moving the pointer updates the live preview to `edit.pasteMerge` (most recent input wins),
/// and moving the pointer afterward switches back to the hovered option.
#[test]
fn context_menu_paste_options_focus_after_hover_updates_preview() {
    let (mut h, _at) = paste_target();
    h.state_mut().run("caret.set", json!({"pos": {"block": 1, "off": 6}})).unwrap();
    h.state_mut().run("ui.contextMenu", json!({})).unwrap();
    steps(&mut h, 3);
    assert!(h.state().canvas.context_menu_open);

    let press_key = |h: &mut H, key: egui::Key| {
        h.event(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() });
        h.app_frame();
        h.event(egui::Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: Default::default() });
        steps(h, 2);
    };

    // Focus Keep Source Formatting in the Paste Options strip via ArrowDown, then hover Keep Source Formatting.
    let mut reached_strip = false;
    for _ in 0..6 {
        press_key(&mut h, egui::Key::ArrowDown);
        if h.state().canvas.command_previewed.as_ref().map(|(id, _)| id.as_str()) == Some("edit.paste") {
            reached_strip = true;
            break;
        }
    }
    assert!(reached_strip, "ArrowDown must focus Keep Source Formatting");
    let keep_pos = menu_entry(&h, "Paste — Keep Source Formatting").expect("Keep Source Formatting icon");
    h.event(egui::Event::PointerMoved(keep_pos));
    steps(&mut h, 3);
    assert_eq!(h.state().canvas.command_previewed.as_ref().map(|(id, _)| id.as_str()), Some("edit.paste"));

    // Press ArrowRight without moving the pointer: focus moves to Merge Formatting and takes over preview.
    press_key(&mut h, egui::Key::ArrowRight);
    assert_eq!(
        h.state().canvas.command_previewed.as_ref().map(|(id, _)| id.as_str()),
        Some("edit.pasteMerge"),
        "ArrowRight after hovering Keep Source Formatting must preview edit.pasteMerge"
    );

    // Moving the pointer to Keep Text Only switches the preview back to pointer hover.
    let text_pos = menu_entry(&h, "Keep Text Only").expect("Keep Text Only icon");
    h.event(egui::Event::PointerMoved(text_pos));
    steps(&mut h, 3);
    assert_eq!(
        h.state().canvas.command_previewed.as_ref().map(|(id, _)| id.as_str()),
        Some("edit.pasteText"),
        "moving pointer after keyboard focus must preview Keep Text Only"
    );
}

/// #10925: Regression checks for CodeRabbit review findings:
/// - `Paste as Nested Table` inspects only the clipboard representation the paste engine selects.
/// - `Keep Text Only` is disabled when no plain text was captured (never falls back to private fragment).
/// - Closed context menu preserves a queued selection-toolbar preview.
/// - `Paste Special…` uses and preserves the snapshot captured when the menu opened.
#[test]
fn context_menu_paste_snapshot_parity_and_toolbar_preview_regressions() {
    use craft::platform::clipboard::{Clipboard, Flavor, MemoryClipboard, RGBA8};
    use craft::ui::runtime::commands::ClipItem;

    // 1. HTML has no table while RTF does: engine prefers HTML, so Paste as Nested Table is not offered.
    let clipboard = Clipboard::new(MemoryClipboard::default());
    let mut h = crate::test_harness::builder_with(move || crate::test_harness::install_spec().clipboard(clipboard))
        .with_size(egui::vec2(1440.0, 900.0))
        .build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default()),
        );
    steps(&mut h, 6);
    h.state_mut().run("insert.table", json!({"rows": 2, "cols": 2})).unwrap();
    steps(&mut h, 4);
    let clip = crate::system_clipboard::handle(h.state()).unwrap();
    let rtf_table = r"{\rtf1\ansi\trowd\cellx1000\intbl cell\cell\row}";
    clip.put(&[ClipItem::Text("plain".into()), ClipItem::Html("<p>no table</p>".into()), ClipItem::Rtf(rtf_table.into())]);
    let b = cell(&mut h, 0, 0);
    let cell_at = screen(&mut h, b.x + b.w / 2.0, b.y + b.h / 2.0);
    right_click(&mut h, cell_at);
    assert_menu(&h, &["Paste as Nested Table"], false);
    h.event(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() });
    h.event(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: false, repeat: false, modifiers: Default::default() });
    steps(&mut h, 3);

    // When HTML is absent and RTF has a table, Paste as Nested Table IS offered.
    let rtf_clip = Clipboard::new(MemoryClipboard::default());
    let mut rtf_h = crate::test_harness::builder_with(move || crate::test_harness::install_spec().clipboard(rtf_clip))
        .with_size(egui::vec2(1440.0, 900.0))
        .build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default()),
        );
    steps(&mut rtf_h, 6);
    rtf_h.state_mut().run("insert.table", json!({"rows": 2, "cols": 2})).unwrap();
    steps(&mut rtf_h, 4);
    let raw_clip = craft::ui::runtime::commands::ClipboardHandle::of(&rtf_h.ctx);
    raw_clip.put(&[ClipItem::Rtf(rtf_table.into())]);
    let b = cell(&mut rtf_h, 0, 0);
    let cell_at = screen(&mut rtf_h, b.x + b.w / 2.0, b.y + b.h / 2.0);
    right_click(&mut rtf_h, cell_at);
    assert_menu(&rtf_h, &["Paste as Nested Table"], true);

    // 2. HTML-only external clipboard (no plain text) with stale private clipboard disables Keep Text Only.
    let (mut h2, at2) = paste_target();
    let clip2 = craft::ui::runtime::commands::ClipboardHandle::of(&h2.ctx);
    clip2.put(&[ClipItem::Html("<p><b>ExternalOnly</b></p>".into())]);
    h2.state_mut().clipboard_published = false;
    right_click(&mut h2, at2);
    let keep_text_pos = menu_entry(&h2, "Keep Text Only").expect("Keep Text Only icon present");
    h2.event(egui::Event::PointerMoved(keep_text_pos));
    steps(&mut h2, 3);
    assert_eq!(h2.state().canvas.command_previewed, None, "disabled Keep Text Only must not preview");
    click_at(&mut h2, keep_text_pos);
    steps(&mut h2, 3);
    assert!(h2.state().canvas.context_menu_open, "clicking disabled Keep Text Only leaves menu open");
    assert_eq!(
        h2.state().session.doc.body[1].as_para().unwrap().plain_text(),
        "Target",
        "disabled Keep Text Only must not fall back to stale private clipboard"
    );

    // 3. Selection toolbar hover preview reaches layout pass when context menu is closed (including after Escape).
    let mut sel_h = crate::test_harness::builder_with(crate::test_harness::install_spec).with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("brown fox")), Default::default()),
    );
    steps(&mut sel_h, 6);
    sel_h.state_mut().run("select.text", json!({"text": "brown"})).unwrap();
    steps(&mut sel_h, 4);
    let sel_at = caret_point(&mut sel_h, &Pos::body(0, 2));
    right_click(&mut sel_h, sel_at);
    assert!(sel_h.state().canvas.context_menu_open);
    sel_h.event(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() });
    sel_h.event(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: false, repeat: false, modifiers: Default::default() });
    steps(&mut sel_h, 4);
    assert!(!sel_h.state().canvas.context_menu_open);
    let bar_bold = sel_h
        .query_all_by_role(egui::accesskit::Role::Group)
        .find(|n| n.accesskit_node().label().as_deref() == Some("Formatting") && n.rect().is_positive())
        .and_then(|g| {
            fn find_btn(node: &egui_kittest::Node<'_>, label: &str) -> Option<Pos2> {
                for c in node.children() {
                    if c.accesskit_node().role() == egui::accesskit::Role::Button && c.accesskit_node().label().as_deref() == Some(label) {
                        return Some(c.rect().center());
                    }
                    if let Some(p) = find_btn(&c, label) {
                        return Some(p);
                    }
                }
                None
            }
            find_btn(&g, "Bold")
        })
        .expect("selection toolbar Bold button");
    sel_h.event(egui::Event::PointerMoved(bar_bold));
    steps(&mut sel_h, 3);
    assert_eq!(
        sel_h.state().canvas.command_previewed.as_ref().map(|(id, _)| id.as_str()),
        Some("format.bold"),
        "hovering selection toolbar Bold after closing context menu must queue preview to layout pass"
    );

    // 4. Paste Special from context menu captures snapshot formats (including picture) and preserves them on OK.
    let mut ps_clip = Clipboard::new(MemoryClipboard::default());
    let _ = ps_clip.write(&[Flavor::text("captured special")]).unwrap();
    let mut ps_h = crate::test_harness::builder_with(move || crate::test_harness::install_spec().clipboard(ps_clip))
        .with_size(egui::vec2(1440.0, 900.0))
        .build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hi ")), Default::default()),
        );
    steps(&mut ps_h, 6);
    let ps_at = caret_point(&mut ps_h, &Pos::body(0, 3));
    right_click(&mut ps_h, ps_at);
    // Change live clipboard before clicking Paste Special…
    let mut rgba_bytes = Vec::new();
    rgba_bytes.extend_from_slice(&4u32.to_le_bytes());
    rgba_bytes.extend_from_slice(&4u32.to_le_bytes());
    rgba_bytes.extend(std::iter::repeat_n(200u8, 64));
    let ps_handle = craft::ui::runtime::commands::ClipboardHandle::of(&ps_h.ctx);
    ps_handle.put(&[ClipItem::Text("LATER".into()), ClipItem::Html("<p><b>LATER_HTML</b></p>".into())]);
    pick(&mut ps_h, &["Paste Special…"]);
    steps(&mut ps_h, 3);
    assert!(ps_h.query_all_by_label("HTML Format").next().is_none(), "Paste Special must not show HTML added after menu opened");
    assert!(ps_h.query_all_by_label("Unformatted Text").next().is_some(), "Paste Special lists captured Unformatted Text");
    ps_h.get_by_role_and_label(egui::accesskit::Role::Button, "OK").click();
    steps(&mut ps_h, 3);
    assert_eq!(ps_h.state().session.doc.body[0].as_para().unwrap().plain_text(), "Hi captured special");

    // A picture is read when Paste Special opens, and kept through OK even if the clipboard changes.
    let mut pic_clip = Clipboard::new(MemoryClipboard::default());
    let _ = pic_clip.write(&[Flavor::new(RGBA8, rgba_bytes.clone())]).unwrap();
    let mut pic_h = crate::test_harness::builder_with(move || crate::test_harness::install_spec().clipboard(pic_clip))
        .with_size(egui::vec2(1440.0, 900.0))
        .build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Pic ")), Default::default()),
        );
    steps(&mut pic_h, 6);
    let pic_at = caret_point(&mut pic_h, &Pos::body(0, 4));
    right_click(&mut pic_h, pic_at);
    let pic_handle = craft::ui::runtime::commands::ClipboardHandle::of(&pic_h.ctx);
    pick(&mut pic_h, &["Paste Special…"]);
    steps(&mut pic_h, 3);
    pic_handle.put(&[ClipItem::Text("LATER_TEXT".into())]);
    assert!(pic_h.query_all_by_label("Picture").next().is_some(), "Paste Special lists captured Picture");
    pic_h.get_by_role_and_label(egui::accesskit::Role::Button, "OK").click();
    steps(&mut pic_h, 3);
    assert_eq!(pic_h.state().session.doc.media.len(), 1, "confirming Paste Special inserts captured Picture");
    assert!(!pic_h.state().session.doc.body[0].as_para().unwrap().plain_text().contains("LATER_TEXT"));

    // Replaced while the menu is open, before anything read it, the picture is gone: nothing newer is pasted for it.
    pic_handle.put(&[ClipItem::custom(RGBA8, rgba_bytes)]);
    pic_h.state_mut().run("caret.set", json!({"pos": Pos::body(0, 0)})).unwrap();
    steps(&mut pic_h, 3);
    let before = pic_h.state().session.doc.clone();
    let pic_at = caret_point(&mut pic_h, &Pos::body(0, 0));
    right_click(&mut pic_h, pic_at);
    let paste = menu_entry(&pic_h, "Paste").expect("Paste icon");
    pic_handle.put(&[ClipItem::Text("LATER_TEXT".into())]);
    click_at(&mut pic_h, paste);
    steps(&mut pic_h, 3);
    assert_eq!(pic_h.state().session.doc, before);
}

/// #10939: Context-menu Picture paste preview for copied picture files (without text) must match
/// committing those same picture files, inserting every PNG rather than only the first.
#[test]
fn context_menu_picture_paste_preview_matches_two_png_files_commit() {
    use craft::platform::clipboard::{Clipboard, Flavor, MemoryClipboard, URI_LIST};

    let dir = std::env::temp_dir().join(format!("wc-ctx-pic-preview-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let files: Vec<std::path::PathBuf> = (0..2).map(|i| dir.join(format!("{i}.png"))).collect();
    for (i, path) in files.iter().enumerate() {
        let rgba = vec![if i == 0 { 180 } else { 90 }; 4 * 4 * 4];
        std::fs::write(path, crate::paste_picture::png_from_rgba(4, 4, rgba).unwrap()).unwrap();
    }
    let uris: String = files
        .iter()
        .map(|p| {
            let raw = p.to_string_lossy().replace('\\', "/").replace(' ', "%20");
            if raw.starts_with('/') { format!("file://{raw}\r\n") } else { format!("file:///{raw}\r\n") }
        })
        .collect();
    let mut clipboard = Clipboard::new(MemoryClipboard::default());
    let _ = clipboard.write(&[Flavor::new(URI_LIST, uris.into_bytes())]).unwrap();

    let mut h = crate::test_harness::builder_with(move || crate::test_harness::install_spec().clipboard(clipboard))
        .with_size(egui::vec2(1440.0, 900.0))
        .build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hi ")), Default::default()),
        );
    steps(&mut h, 6);
    let at = caret_point(&mut h, &Pos::body(0, 3));
    right_click(&mut h, at);

    let pic_pos = menu_entry(&h, "Paste").expect("Picture paste icon button for picture-files-only clipboard");
    h.event(egui::Event::PointerMoved(pic_pos));
    steps(&mut h, 3);
    assert_eq!(h.state().canvas.command_previewed.as_ref().map(|(id, _)| id.as_str()), Some("edit.paste"));
    let preview_doc = crate::canvas::page_doc(h.state()).clone();
    assert_eq!(preview_doc.media.len(), 2, "preview must show both PNG pictures");
    assert!(h.state().session.doc.media.is_empty(), "preview must not mutate the document");

    click_at(&mut h, pic_pos);
    steps(&mut h, 3);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(h.state().session.doc.media.len(), 2, "commit must insert both PNG pictures");
    assert_eq!(h.state().session.doc, preview_doc, "preview document must match committed two-PNG result");
}

/// #10925: In a short viewport where neither above nor below the context menu fits the toolbar,
/// the companion mini toolbar places beside the menu non-overlapping and inside the viewport; in
/// RTL, both the mini toolbar and the Paste Options section align to the reading-start (right) edge.
#[test]
fn context_menu_and_mini_toolbar_short_viewport_and_rtl_alignment() {
    use craft::i18n::Direction;
    use craft::ui::runtime::env::with_env;

    // 1. Short viewport fallback keeps both cards inside viewport and non-overlapping.
    let (mut short_h, _) = paste_target();
    short_h.set_size(egui::vec2(1200.0, 360.0));
    steps(&mut short_h, 6);
    short_h.state_mut().run("ui.contextMenu", json!({})).unwrap();
    steps(&mut short_h, 4);
    assert!(short_h.state().canvas.context_menu_open, "context menu opens in short viewport");
    let viewport = short_h.ctx.content_rect();
    let bar = short_h
        .query_all_by_role(egui::accesskit::Role::Group)
        .filter(|n| n.accesskit_node().label().as_deref() == Some("Formatting"))
        .map(|n| n.rect())
        .find(|r| r.is_positive())
        .expect("mini toolbar shown in short viewport");
    let menu = short_h.query_all_by_role(egui::accesskit::Role::Menu).map(|n| n.rect()).find(|r| r.is_positive()).expect("menu shown");
    assert!(viewport.contains_rect(bar), "toolbar {bar:?} must stay inside short viewport {viewport:?}");
    assert!(viewport.contains_rect(menu), "menu {menu:?} must stay inside short viewport {viewport:?}");
    assert!(!bar.intersects(menu), "toolbar {bar:?} and menu {menu:?} must not overlap");

    // 2. RTL alignment: mini toolbar aligns to the menu's right edge and mirrors controls, and
    // Paste Options aligns to the reading-start (right) edge.
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Bold\nTarget")), Default::default());
    a.font_catalog.get_or_insert_with(crate::test_harness::fixed_catalog);
    let clipboard = craft::platform::clipboard::Clipboard::new(craft::platform::clipboard::MemoryClipboard::default());
    let mut rtl_h = crate::test_harness::builder_with(move || crate::test_harness::install_spec().clipboard(clipboard))
        .with_size(egui::vec2(1440.0, 900.0))
        .build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                with_env(
                    ui,
                    |env| {
                        env.direction = Some(Direction::Rtl);
                    },
                    |ui| app.ui(ui),
                );
            },
            a,
        );
    steps(&mut rtl_h, 6);
    rtl_h.state_mut().run("select.text", json!({"text": "Bold"})).unwrap();
    rtl_h.state_mut().run("edit.copy", json!({})).unwrap();
    steps(&mut rtl_h, 2);
    let at = caret_point(&mut rtl_h, &Pos::body(1, 6));
    right_click(&mut rtl_h, at);
    let rtl_menu = rtl_h.query_all_by_role(egui::accesskit::Role::Menu).map(|n| n.rect()).find(|r| r.is_positive()).expect("RTL menu");
    let rtl_bar_node = rtl_h
        .query_all_by_role(egui::accesskit::Role::Group)
        .find(|n| n.accesskit_node().label().as_deref() == Some("Formatting") && n.rect().is_positive())
        .expect("RTL mini toolbar");
    let rtl_bar = rtl_bar_node.rect();
    assert!(
        (rtl_bar.max.x - rtl_menu.max.x).abs() <= 2.0,
        "RTL Align::Start must align toolbar right edge ({}) with menu right edge ({})",
        rtl_bar.max.x,
        rtl_menu.max.x
    );
    let keep_pos = menu_entry(&rtl_h, "Paste — Keep Source Formatting").expect("Keep Source Formatting");
    let text_pos = menu_entry(&rtl_h, "Keep Text Only").expect("Keep Text Only");
    assert!(keep_pos.x > text_pos.x, "RTL Paste Options strip runs right-to-left: keep={} > text={}", keep_pos.x, text_pos.x);
    fn group_button_center(group: &egui_kittest::Node<'_>, expected: &str) -> Option<Pos2> {
        for child in group.children() {
            if child.accesskit_node().role() == egui::accesskit::Role::Button
                && child.accesskit_node().label().is_some_and(|l| l.replace('\n', " ") == expected)
                && child.rect().is_positive()
            {
                return Some(child.rect().center());
            }
            if let Some(found) = group_button_center(&child, expected) {
                return Some(found);
            }
        }
        None
    }
    let bold_btn = group_button_center(&rtl_bar_node, "Bold").expect("RTL Bold in Formatting group");
    let comment_btn = group_button_center(&rtl_bar_node, "New Comment").expect("RTL New Comment in Formatting group");
    assert!(rtl_bar.contains(bold_btn) && rtl_bar.contains(comment_btn), "controls belong to the Formatting group");
    assert!(bold_btn.x > comment_btn.x, "RTL mini toolbar mirrors controls: bold={} > comment={}", bold_btn.x, comment_btn.x);
}

/// #9190: resolving a comment while its balloon is being edited keeps what was typed.
#[test]
fn resolving_a_comment_mid_edit_keeps_the_typed_text() {
    let (mut h, id) = comment_harness();
    click_balloon(&mut h, id);
    type_in(&mut h, "Typed ");
    let resolve = h.get_by_label("Resolve").rect().center();
    click_at(&mut h, resolve);
    assert!(h.state().session.doc.comments[&id].resolved);
    assert_eq!(draft_text(h.state()), None, "resolving ends the edit");
    h.app_frame();
    assert!(edit_field(&h).is_none(), "the resolved balloon shows no edit field");
    leave_field(&mut h);
    let text = comment_text(h.state(), id);
    assert!(text.contains("Typed "), "{text:?}");
}

const KEPT_DRAFT_STATUS: &str = "Comment edits paused. Reopen the comment with the draft.";
const KEPT_DRAFT_CARD_NOTE: &str = "Reopen this comment to recover its draft.";

fn pane_comment_field<'a>(h: &'a H, contents: &str) -> egui_kittest::Node<'a> {
    use egui::accesskit::Role;
    h.query_all_by_role_and_label(Role::MultilineTextInput, "Comment")
        .chain(h.query_all_by_role_and_label(Role::TextInput, "Comment"))
        .find(|node| node.value().as_deref() == Some(contents))
        .unwrap_or_else(|| panic!("the Comments pane should show {contents:?}"))
}

fn assert_no_kept_draft_guidance(h: &H) {
    assert!(h.query_all_by_label(KEPT_DRAFT_CARD_NOTE).next().is_none());
    assert!(h.query_all_by_label(KEPT_DRAFT_STATUS).next().is_none());
}

/// With the Comments pane open, an ordinarily resolved comment is read-only and blocks no other comment.
fn assert_ordinary_resolved_comment_is_read_only(h: &mut H) {
    use egui_kittest::kittest::NodeT;

    h.state_mut().run("view.commentsPane", json!({"value": true})).unwrap();
    steps(h, 3);
    assert_no_kept_draft_guidance(h);
    assert!(pane_comment_field(h, "Original").accesskit_node().is_read_only(), "an ordinary resolved comment is read-only");
    assert!(
        !pane_comment_field(h, "Unrelated").accesskit_node().is_read_only_or_disabled(),
        "an ordinary resolved comment does not block edits elsewhere"
    );
    h.state_mut().run("view.commentsPane", json!({"value": false})).unwrap();
}

/// With the Comments pane open, only the card holding the kept draft carries the recovery note; its Reopen
/// button restores the draft editor, and Undo returns the draft to waiting.
fn reopen_kept_draft_from_the_pane(h: &mut H, id: u32, unrelated: u32, draft: &str) {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;

    h.state_mut().run("view.commentsPane", json!({"value": true})).unwrap();
    steps(h, 3);
    let owner = pane_comment_field(h, "Original");
    let note = h.get_by_label(KEPT_DRAFT_CARD_NOTE).rect();
    assert!(note.bottom() <= owner.rect().top() && owner.rect().top() - note.bottom() < owner.rect().height(), "only the draft's card has the note");
    assert_eq!(h.query_all_by_label(KEPT_DRAFT_CARD_NOTE).count(), 1);
    assert!(paints_inside(h, Rect::EVERYTHING, KEPT_DRAFT_CARD_NOTE));
    assert!(owner.accesskit_node().is_read_only());
    assert!(pane_comment_field(h, "Unrelated").accesskit_node().is_read_only(), "the unrelated field is still blocked");
    assert!(!h.state().session.doc.comments[&unrelated].resolved);
    let owner = pane_comment_field(h, "Original").rect();
    let reopen = h
        .query_all_by_role_and_label(Role::Button, "Reopen")
        .map(|node| node.rect().center())
        .find(|p| p.x >= owner.left() && p.x <= owner.right() && p.y >= owner.bottom())
        .expect("the draft card's Reopen button");
    click_at(h, reopen);
    steps(h, 2);
    assert!(!h.state().session.doc.comments[&id].resolved);
    assert_no_kept_draft_guidance(h);
    assert!(!pane_comment_field(h, draft).accesskit_node().is_read_only_or_disabled(), "Reopen restores the original draft editor");
    assert!(!pane_comment_field(h, "Unrelated").accesskit_node().is_read_only_or_disabled());
    assert_eq!(comment_text(h.state(), unrelated), "Unrelated");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert!(h.state().session.doc.comments[&id].resolved, "Undo still returns the draft to its waiting state");
    h.state_mut().run("view.commentsPane", json!({"value": false})).unwrap();
}

/// Undoing Reopen locks the comment again without leaving its draft in an editable field
/// or writing the draft into the resolved comment.
#[test]
fn undoing_comment_reopen_keeps_the_draft_for_the_next_reopen() {
    let (mut h, id) = comment_harness();
    h.state_mut().run("select.text", json!({"text": "here"})).unwrap();
    let unrelated = h.state_mut().run("review.newComment", json!({"text": "Unrelated"})).unwrap()["id"].as_u64().unwrap() as u32;
    h.state_mut().run("review.resolveComment", json!({"id": id, "value": true})).unwrap();
    assert_ordinary_resolved_comment_is_read_only(&mut h);
    h.state_mut().run("review.resolveComment", json!({"id": id, "value": false})).unwrap();
    steps(&mut h, 3);
    click_balloon(&mut h, id);
    type_in(&mut h, "Draft to keep ");
    let draft = draft_text(h.state()).expect("the balloon has an uncommitted draft");
    assert!(draft.contains("Draft to keep"));
    assert_eq!(comment_text(h.state(), id), "Original");

    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert!(h.state().session.doc.comments[&id].resolved, "Undo takes back Reopen");
    assert!(h.state().session.can_redo());
    steps(&mut h, 3);
    assert!(edit_field(&h).is_none(), "a resolved comment still has no editor");
    leave_field(&mut h);
    assert_eq!(draft_text(h.state()).as_deref(), Some(draft.as_str()));
    assert!(h.state().status.as_ref().is_some_and(|s| s.text.contains("Reopen")));
    h.state_mut().status.as_mut().unwrap().until = 0.0;
    steps(&mut h, 2);
    assert!(h.state().status_message().is_none(), "the temporary status has expired");
    assert!(h.query_all_by_label(KEPT_DRAFT_STATUS).next().is_some(), "the lasting reason is accessible with the pane closed");
    assert!(paints_whole(&h, KEPT_DRAFT_STATUS), "the whole reason is painted in the status bar, not shortened");

    reopen_kept_draft_from_the_pane(&mut h, id, unrelated, &draft);

    h.state_mut().run("edit.redo", json!({})).unwrap();
    assert!(!h.state().session.doc.comments[&id].resolved, "Redo reopens the same comment");
    assert_eq!(draft_text(h.state()).as_deref(), Some(draft.as_str()));
    h.state_mut().run("edit.undo", json!({})).unwrap();
    steps(&mut h, 3);

    let path = std::env::temp_dir().join(format!("wordcraft-9446-draft-{}.docx", std::process::id()));
    h.state_mut().run("file.save", json!({"path": path.to_string_lossy()})).unwrap();
    let saved = wordcraft_engine::io::open_path(&path).unwrap();
    let saved_comment = saved.comments.get(&id).unwrap();
    assert!(saved_comment.resolved);
    assert_eq!(saved.plain_text(StoryRef::Part(saved_comment.part)), "Original");
    assert_eq!(draft_text(h.state()).as_deref(), Some(draft.as_str()));
    assert!(h.state().status.as_ref().is_some_and(|s| s.text.contains("Reopen")));
    assert!(!h.state_mut().close_requested(), "the retained draft still counts as unsaved");
    let close = h.state_mut().run("ui.saveChanges", json!({"answer": "save"}));
    assert!(close.is_err(), "Save and Close cannot silently discard a refused draft");
    assert!(h.state().has_document());
    assert_eq!(draft_text(h.state()).as_deref(), Some(draft.as_str()));

    h.state_mut().run("review.resolveComment", json!({"id": id})).unwrap();
    assert!(!h.state().session.doc.comments[&id].resolved);
    let before_edit = h.state().session.undo_depth();
    h.state_mut().run("file.save", json!({"path": path.to_string_lossy()})).unwrap();
    let saved = wordcraft_engine::io::open_path(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    let saved_comment = saved.comments.get(&id).unwrap();
    assert!(!saved_comment.resolved);
    assert_eq!(saved.plain_text(StoryRef::Part(saved_comment.part)), draft);
    assert!(draft_text(h.state()).is_none());
    assert_eq!(h.state().session.undo_depth(), before_edit + 1, "the saved edit is its own undo step");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(comment_text(h.state(), id), "Original");
    assert!(!h.state().session.doc.comments[&id].resolved);
}

/// Bringing back a lower-ID reply through Undo must not move another reply's draft onto it.
#[test]
fn saving_a_reply_draft_after_undo_keeps_its_original_reply() {
    use egui::accesskit::Role;

    let (mut h, root) = comment_harness();
    let a = h.state_mut();
    let reply = |a: &mut WordApp, text: &str| {
        let result = a.run("review.reply", json!({"id": root, "text": text})).unwrap();
        u32::try_from(result["id"].as_u64().unwrap()).unwrap()
    };
    let b = reply(a, "Reply B");
    let c = reply(a, "Reply C");
    assert!(b < c);
    a.run("review.deleteComment", json!({"id": b})).unwrap();
    a.run("review.resolveComment", json!({"id": root, "value": true})).unwrap();
    a.run("review.resolveComment", json!({"id": root, "value": false})).unwrap();
    a.run("view.commentsPane", json!({"value": true})).unwrap();
    steps(&mut h, 3);
    let field = h
        .query_all_by_role_and_label(Role::MultilineTextInput, "Comment")
        .chain(h.query_all_by_role_and_label(Role::TextInput, "Comment"))
        .find(|node| node.value().as_deref() == Some("Reply C"))
        .expect("the pane shows Reply C's editor")
        .rect()
        .center();
    click_at(&mut h, field);
    type_in(&mut h, "Edited ");
    let draft = draft_text(h.state()).expect("the pane has an uncommitted reply draft");
    assert!(draft.contains("Edited"));
    assert_eq!(comment_text(h.state(), c), "Reply C");

    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert!(h.state().session.doc.comments[&c].resolved);
    steps(&mut h, 3);
    leave_field(&mut h);
    assert_eq!(draft_text(h.state()).as_deref(), Some(draft.as_str()));
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(comment_text(h.state(), b), "Reply B");
    assert_eq!(comment_text(h.state(), c), "Reply C");
    let ordinal = h.state().canvas.comments.editing.as_ref().unwrap().1;

    let path = std::env::temp_dir().join(format!("wordcraft-9448-reply-draft-{}.docx", std::process::id()));
    h.state_mut().run("file.save", json!({"path": path.to_string_lossy()})).unwrap();
    assert_eq!(comment_text(h.state(), root), "Original");
    assert_eq!(comment_text(h.state(), b), "Reply B");
    assert_eq!(comment_text(h.state(), c), draft);
    assert!(draft_text(h.state()).is_none());
    let saved = wordcraft_engine::io::open_path(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    let mut replies =
        saved.comments.values().filter(|comment| comment.parent.is_some()).map(|comment| saved.plain_text(StoryRef::Part(comment.part)));
    assert!(replies.clone().any(|text| text == "Reply B"));
    assert!(replies.any(|text| text == draft));
    assert_eq!(ordinal, 2, "the editor now points at the restored reply order");
}

/// #9190: double-clicking a resolved comment balloon must not open it for editing.
#[test]
fn double_clicking_a_resolved_comment_balloon_does_not_open_edit() {
    let (mut h, id) = comment_harness();
    h.state_mut().run("review.resolveComment", json!({"id": id})).unwrap();
    steps(&mut h, 3);
    assert!(h.state().session.doc.comments[&id].resolved);

    select_balloon_card(&mut h, id);
    let card = h.state().canvas.balloon_rects.iter().find(|(i, _)| *i == id).map(|(_, r)| *r).expect("the comment has a balloon");
    double_click_at(&mut h, card.left_top() + vec2(30.0, 8.0));
    assert!(h.state().canvas.comments.editing.is_none(), "a resolved balloon must not enter edit mode");
    assert!(edit_field(&h).is_none(), "no inline edit field should open for a resolved balloon");
}

/// A list's indents come from its level, not from the paragraph or its style: the ruler's markers stand where the
/// page draws the bullet and the text, not at the margin (#8135).
#[test]
fn ruler_indent_markers_stand_at_a_list_paragraphs_bullet_and_text() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Bread"})).unwrap();
    a.run("para.bullets", json!({})).unwrap();
    a.run("caret.home", json!({})).unwrap();
    a.run("view.ruler", json!({"value": true})).unwrap();
    let mut h = window(a);
    let marker = |h: &H, name: &str| h.query_all_by_label_contains(name).next().expect("the marker").rect().center().x;
    let (first, hanging) = (marker(&h, "First Line Indent"), marker(&h, "Hanging Indent"));
    let body_x = h.state_mut().session.layout().pages[0].body.x;
    let margin = page_to_screen(h.state_mut(), 0, body_x, 0.0).expect("on screen").x;
    let text = caret_screen(h.state_mut()).expect("the caret").0.x;
    assert!(margin < first && first < hanging, "the bullet is indented and the text hangs past it: {margin} {first} {hanging}");
    assert!((hanging - text).abs() < 1.5, "the hanging indent marker is over the start of the text: {hanging} vs {text}");
}

#[test]
fn rtl_odf_indent_drag_keeps_asymmetric_padding_on_the_correct_side() {
    use wordcraft_doc::{
        Document, OdfLayout, Path, StoryRef,
        props::{Border, Borders},
    };
    let mut doc = Document::from_text("Sample");
    doc.settings.odf = Some(OdfLayout::default());
    let p = doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.props.bidi = Some(true);
    p.props.indent_left = Some(36.0);
    p.props.indent_right = Some(45.0);
    p.props.borders = Some(Borders {
        left: Some(Border { space: 9.0, ..Default::default() }),
        right: Some(Border { space: 27.0, ..Default::default() }),
        ..Default::default()
    });
    let mut a = WordApp::new(wordcraft_engine::Session::new(doc), Default::default());
    a.run("view.ruler", json!({"value": true})).unwrap();
    let mut h = window_dt(a, Some(1.0 / 60.0));
    let marker = |h: &H, label: &str| h.query_all_by_label_contains(label).next().expect("indent marker").rect().center();
    let x0 = page_to_screen(h.state_mut(), 0, 0.0, 0.0).unwrap().x;
    let x36 = page_to_screen(h.state_mut(), 0, 36.0, 0.0).unwrap().x;
    for (label, screen_delta, start, end) in [("Left Indent", x0 - x36, 72.0, 45.0), ("Right Indent", x36 - x0, 72.0, 81.0)] {
        let from = marker(&h, label);
        let to = from + vec2(screen_delta, 0.0);
        drag_between(&mut h, from, to);
        let para = h.state().session.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        assert_eq!((para.props.indent_left, para.props.indent_right), (Some(start), Some(end)), "{label}");
        assert!((marker(&h, label).x - to.x).abs() < 2.0, "{label} jumps after release");
    }
}

/// #10923: comment balloons paint visible leader lines (not clipped to a 0-height rect after `PageView`),
/// paint a shaded markup column beside the page, and inset the card within that column.
#[test]
fn comment_balloons_paint_visible_leaders_and_markup_column_beside_page() {
    fn has_visible_leader(shape: &egui::Shape, clip: Rect, page: Rect, card: Rect) -> bool {
        match shape {
            egui::Shape::Vec(children) => children.iter().any(|child| has_visible_leader(child, clip, page, card)),
            egui::Shape::PaintChunk(chunk) => chunk.iter().any(|child| has_visible_leader(&child.shape, clip, page, card)),
            egui::Shape::LineSegment { points: [a, b], .. } => {
                let bounds = Rect::from_two_pos(*a, *b);
                clip.expand(1.0).contains_rect(bounds)
                    && (a.y - b.y).abs() < 1.0
                    && a.y >= page.min.y
                    && a.y <= card.max.y
                    && a.x >= page.min.x
                    && b.x <= card.min.x + 1.0
                    && b.x > a.x
            }
            _ => false,
        }
    }
    fn has_markup_column(shape: &egui::Shape, clip: Rect, page: Rect, col_w: f32) -> bool {
        match shape {
            egui::Shape::Vec(children) => children.iter().any(|child| has_markup_column(child, clip, page, col_w)),
            egui::Shape::PaintChunk(chunk) => chunk.iter().any(|child| has_markup_column(&child.shape, clip, page, col_w)),
            egui::Shape::Rect(r) => {
                r.fill != Color32::TRANSPARENT
                    && clip.intersects(r.rect)
                    && (r.rect.min.x - page.max.x).abs() < 1.5
                    && (r.rect.width() - col_w).abs() < 2.0
                    && r.rect.height() > page.height() * 0.5
            }
            _ => false,
        }
    }

    let (h, id) = comment_harness();
    let page = h.state().canvas.shown.pages.first().expect("a placed page");
    let card = h.state().canvas.balloon_rects.iter().find(|(i, _)| *i == id).map(|(_, r)| *r).expect("the comment has a balloon");
    let mw = super::super::geometry::markup_width(h.state());
    let col_w = mw * page.scale as f32;
    assert!(card.width() < col_w, "the balloon card is inset inside the markup column: {} vs {col_w}", card.width());
    assert!(
        h.output().shapes.iter().any(|clipped| has_visible_leader(&clipped.shape, clipped.clip_rect, page.rect, card)),
        "comment balloon paints visible leader segments inside the canvas clip"
    );
    assert!(
        h.output().shapes.iter().any(|clipped| has_markup_column(&clipped.shape, clipped.clip_rect, page.rect, col_w)),
        "comment markup column background is painted beside the page"
    );
}

/// #10923: a dated comment from the past does not permanently show "Just now" in its balloon.
#[test]
fn old_comment_balloon_does_not_show_just_now() {
    let (mut h, id) = comment_harness();
    let comment = h.state_mut().session.doc.comments.get_mut(&id).expect("the comment");
    comment.date = "2020-01-15T10:30:00Z".into();
    comment.date_utc = Some("2020-01-15T10:30:00Z".into());
    h.app_frame();
    let card = h.state().canvas.balloon_rects.iter().find(|(i, _)| *i == id).map(|(_, r)| *r).expect("the comment has a balloon");
    assert!(paints_inside(&h, card, "Original"), "the balloon paints its comment text");
    assert!(!paints_inside(&h, card, "Just now"), "an old comment must not show 'Just now'");
}

/// #10923: at a low zoom the markup column is narrow, and the balloon card still ends inside it rather than running on
/// towards the next page.
#[test]
fn comment_balloon_card_stays_inside_narrow_markup_column() {
    let (mut h, id) = comment_harness();
    h.state_mut().run("view.zoom", json!({"value": 25})).unwrap();
    h.run_steps(6);
    let page = h.state().canvas.shown.pages.first().expect("a placed page");
    let card = h.state().canvas.balloon_rects.iter().find(|(i, _)| *i == id).map(|(_, r)| *r).expect("the comment has a balloon");
    let column_right = page.rect.max.x + super::super::geometry::markup_width(h.state()) * page.scale as f32;
    assert!(card.max.x <= column_right + 0.5, "the card ends inside the markup column: {} vs {column_right}", card.max.x);
}

/// #11865: where the page and its markup column are wider than the window, the column and the balloons end before the
/// scroll bars: the bars show along their whole length, and one can be dragged from beside a balloon.
#[test]
fn balloons_and_their_column_keep_clear_of_the_scroll_bars() {
    /// The last filled rectangle painted at `at`, as far as its clip shows it.
    fn top_fill(h: &H, at: Pos2) -> Option<Rect> {
        fn walk(shape: &egui::Shape, clip: Rect, at: Pos2, top: &mut Option<Rect>) {
            match shape {
                egui::Shape::Vec(children) => children.iter().for_each(|child| walk(child, clip, at, top)),
                egui::Shape::PaintChunk(chunk) => chunk.iter().for_each(|child| walk(&child.shape, clip.intersect(child.clip_rect), at, top)),
                egui::Shape::Rect(r) if r.fill != Color32::TRANSPARENT && clip.intersect(r.rect).contains(at) => *top = Some(clip.intersect(r.rect)),
                _ => {}
            }
        }
        let mut top = None;
        h.output().shapes.iter().for_each(|clipped| walk(&clipped.shape, clipped.clip_rect, at, &mut top));
        top
    }

    let (mut h, id) = comment_harness();
    // The zoom shows both bars, Page Width the vertical one alone.
    for (command, params, count) in [("view.zoom", json!({"value": 140}), 2), ("view.pageWidth", json!({}), 1)] {
        h.state_mut().run(command, params).unwrap();
        h.run_steps(6);
        let bars: Vec<Rect> = h.query_all_by_role(egui::accesskit::Role::ScrollBar).map(|bar| bar.rect()).collect();
        assert_eq!(bars.len(), count, "{command}: the page view's scroll bars");
        for bar in bars {
            for step in 1..20 {
                let along = bar.lerp_inside(egui::Vec2::splat(step as f32 / 20.0));
                let at = if bar.width() > bar.height() { pos2(along.x, bar.center().y) } else { pos2(bar.center().x, along.y) };
                let painted = top_fill(&h, at).expect("the bar is painted");
                assert!(bar.expand(1.0).contains_rect(painted), "{command}: {painted:?} is painted over the scroll bar {bar:?} at {at:?}");
            }
        }
    }

    let card = h.state().canvas.balloon_rects.iter().find(|(i, _)| *i == id).map(|(_, r)| *r).expect("the comment has a balloon");
    let bar = h.get_by_label("Vertical scroll bar").rect();
    let top = |h: &H| h.state().canvas.shown.pages.first().expect("a placed page").rect.min.y;
    let (from, before) = (pos2(bar.center().x, card.center().y), top(&h));
    drag_between(&mut h, from, from + vec2(0.0, 60.0));
    assert!(top(&h) < before, "a drag of the scroll bar that starts beside a balloon scrolls the page");
}
