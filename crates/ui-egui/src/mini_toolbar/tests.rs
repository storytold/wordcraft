use egui::accesskit::Role;
use egui::{Vec2, pos2};
use egui_kittest::kittest::{NodeT, Queryable};

use super::*;

type H = egui_kittest::Harness<'static, WordApp>;

fn vp() -> Rect {
    Rect::from_min_size(pos2(100.0, 50.0), Vec2::new(1200.0, 700.0))
}

#[test]
fn reading_mode_hides_formatting_even_with_an_existing_selection() {
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    app.run("text.insert", json!({"text": "Selectable text"})).unwrap();
    app.run("select.all", json!({})).unwrap();
    assert!(!app.session.sel.is_collapsed());
    assert!(visible(&app), "selection shows the formatting bar in editing mode");

    app.run("view.readMode", json!({})).unwrap();
    assert!(!app.session.sel.is_collapsed(), "entering Reading Mode must preserve the selection");
    assert!(!visible(&app), "formatting bar must not be accessible in Reading Mode");

    app.run("view.printLayout", json!({})).unwrap();
    assert!(visible(&app), "returning to editing restores the formatting bar");
}

#[test]
fn anchor_skips_rects_scrolled_offscreen_and_clips_partial_ones() {
    let clip = vp();
    // Page 1's line is above the viewport, page 2's line is inside it.
    let above = Rect::from_min_size(pos2(100.0, clip.top() - 300.0), Vec2::new(200.0, 20.0));
    let inside = Rect::from_min_size(pos2(120.0, clip.top() + 50.0), Vec2::new(200.0, 20.0));
    assert_eq!(visible_anchor([above, inside], clip, false), Some(inside));
    // Partly scrolled off the top: anchored to the visible part, never above the viewport.
    let partial = Rect::from_min_size(pos2(100.0, clip.top() - 10.0), Vec2::new(200.0, 20.0));
    let a = visible_anchor([partial], clip, false).unwrap();
    assert!((a.min.y - clip.top()).abs() < 1e-3 && (a.height() - 10.0).abs() < 1e-3);
    // Entirely off either end, or only touching the edge: nothing to anchor to.
    let below = Rect::from_min_size(pos2(100.0, clip.bottom() + 5.0), Vec2::new(200.0, 20.0));
    let touching = Rect::from_min_size(pos2(100.0, clip.top() - 20.0), Vec2::new(200.0, 20.0));
    assert_eq!(visible_anchor([above, below, touching], clip, false), None);
    assert_eq!(visible_anchor([], clip, false), None);
    // Input order does not matter: the topmost visible rectangle wins.
    let lower = Rect::from_min_size(pos2(100.0, clip.top() + 200.0), Vec2::new(200.0, 20.0));
    assert_eq!(visible_anchor([lower, inside], clip, false), Some(inside));
    // Degenerate input is rejected, not propagated.
    let nan = Rect::from_min_size(pos2(f32::NAN, 0.0), Vec2::new(10.0, 10.0));
    assert_eq!(visible_anchor([nan], clip, false), None);
}

/// #7317: a viewport narrower than the bar still places the mini toolbar inside the canvas and viewport on all four sides.
#[test]
fn the_bar_stays_inside_a_narrow_window() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "The quick brown fox"})).unwrap();
    a.run("select.text", json!({"text": "quick"})).unwrap();
    let viewport = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(220.0, 480.0));
    let mut h = crate::test_harness::builder().with_size(viewport.size()).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    steps(&mut h);
    let bold = member(&h, "Bold").expect("mini toolbar Bold inside canvas");
    // The framework's selection task bar is the group named "Formatting" that holds the bar's Bold.
    let bar = h
        .query_all_by_role(Role::Group)
        .filter(|n| n.accesskit_node().label().as_deref() == Some("Formatting"))
        .map(|n| n.rect())
        .find(|r| r.contains_rect(bold))
        .expect("the selection bar is shown around its Bold");
    assert!(bar.is_finite() && bar.is_positive(), "bar placed at {bar:?}");
    for (area, name) in [(canvas(&h), "canvas"), (viewport, "narrow viewport")] {
        assert!(bar.left() >= area.left(), "bar's left edge stays inside the {name}: {bar:?} vs {area:?}");
        assert!(bar.top() >= area.top(), "bar's top edge stays inside the {name}: {bar:?} vs {area:?}");
        assert!(bar.right() <= area.right(), "bar's right edge stays inside the {name}: {bar:?} vs {area:?}");
        assert!(bar.bottom() <= area.bottom(), "bar's bottom edge stays inside the {name}: {bar:?} vs {area:?}");
    }
}

/// The whole window over a document with `pick` selected, run until the bar is up.
fn bar_over(pick: &str) -> H {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "The quick brown fox jumps over the lazy dog"})).unwrap();
    a.run("select.text", json!({"text": pick})).unwrap();
    bar_over_app(a)
}

/// `bar_over` for an app whose document and selection are already set up.
fn bar_over_app(mut a: WordApp) -> H {
    a.font_catalog.get_or_insert_with(crate::test_harness::fixed_catalog);
    let mut h = crate::test_harness::builder().with_size(Vec2::new(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    steps(&mut h);
    h
}

fn steps(h: &mut H) {
    crate::test_harness::frames(h, 6);
}

fn click_at(h: &mut H, at: egui::Pos2) {
    h.event(egui::Event::PointerMoved(at));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
    }
    steps(h);
}

fn hover_at(h: &mut H, at: egui::Pos2) {
    h.event(egui::Event::PointerMoved(at));
    steps(h);
}

fn press_key(h: &mut H, key: egui::Key, modifiers: egui::Modifiers) {
    h.event(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
    steps(h);
    // A real key goes up again: a key never released reads as held, and a second press of it as its repeat.
    h.event(egui::Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers });
    steps(h);
}

fn format_state(h: &mut H) -> Value {
    h.state_mut().session.run("format.state", &json!({})).unwrap()
}

/// The canvas viewport; the bar and the context menu's members are shown inside it, the ribbon is not.
fn canvas(h: &H) -> Rect {
    h.state().canvas.canvas_rect().expect("the document is shown")
}

/// The member named `label` inside the canvas, if one is shown there.
fn member(h: &H, label: &str) -> Option<Rect> {
    let c = canvas(h);
    h.query_all_by_label(label).map(|n| n.rect()).find(|r| c.contains_rect(*r))
}

/// Whether the selection bar's members are shown over the document.
fn bar_shown(h: &H) -> bool {
    member(h, "Bold").is_some()
}

/// The topmost node named `label`: the ribbon's, since it is above the document.
fn ribbon_member(h: &H, label: &str) -> egui::Pos2 {
    h.get_all_by_label(label).map(|n| n.rect().center()).min_by(|a, b| a.y.total_cmp(&b.y)).expect("the ribbon has the control")
}

fn size_box(h: &H) -> Rect {
    let c = canvas(h);
    h.query_all_by_role(Role::TextInput)
        .map(|n| n.rect())
        .filter(|r| c.contains_rect(*r))
        .max_by(|a, b| a.min.x.total_cmp(&b.min.x))
        .expect("the bar has a size box")
}

fn font_box(h: &H) -> Rect {
    let c = canvas(h);
    h.query_all_by_role(Role::TextInput)
        .map(|n| n.rect())
        .filter(|r| c.contains_rect(*r))
        .min_by(|a, b| a.min.y.total_cmp(&b.min.y).then(a.min.x.total_cmp(&b.min.x)))
        .expect("the bar has a font box")
}

fn open_list_of(h: &mut H, boxed: Rect) {
    click_at(h, pos2(boxed.max.x + 8.0, boxed.center().y));
}

/// The arrow of the bar's split button named `label`: the member that opens a popup.
fn split_arrow(h: &H, label: &str) -> Rect {
    let c = canvas(h);
    let nodes: Vec<(Rect, bool)> = h
        .query_all_by_label_contains(label)
        .filter(|n| c.contains_rect(n.rect()))
        .map(|n| (n.rect(), n.accesskit_node().has_popup().is_some()))
        .collect();
    // The arrow is its own button, named "<label> options" (`colors::split_with`); the main part keeps the label.
    let arrow_name = format!("{label} options");
    let named = h.query_all_by_label(arrow_name.as_str()).map(|n| n.rect()).find(|r| c.contains_rect(*r));
    named
        .or_else(|| nodes.iter().find(|(_, popup)| *popup).map(|(r, _)| *r))
        .or_else(|| nodes.iter().max_by(|a, b| a.0.min.x.total_cmp(&b.0.min.x)).map(|(r, _)| *r))
        .expect("the bar has the split button")
}

fn secondary_click(h: &mut H, at: egui::Pos2) {
    h.event(egui::Event::PointerMoved(at));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() });
        crate::test_harness::frame(h);
    }
    steps(h);
}

fn long_document(h: &mut H) {
    h.state_mut().run("caret.docStart", json!({})).unwrap();
    h.state_mut().run("text.insert", json!({"text": "x\n".repeat(150)})).unwrap();
    h.state_mut().run("select.text", json!({"text": "brown fox"})).unwrap();
    steps(h);
}

fn wheel_over_page(h: &mut H, dy: f32) {
    let page = canvas(h);
    h.event(egui::Event::PointerMoved(pos2(page.min.x + 20.0, page.center().y)));
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, dy),
        phase: egui::TouchPhase::Start,
        modifiers: Default::default(),
        source: egui::MouseWheelSource::Unknown,
    });
    steps(h);
}

/// #535: the bar's members all fit: none overlaps another and all lie inside the document area.
#[test]
fn every_control_fits_inside_the_bar() {
    let h = bar_over("brown fox");
    let c = canvas(&h);
    let mut rects: Vec<(String, Rect)> = Vec::new();
    for label in [
        "Bold",
        "Italic",
        "Underline",
        "Text Highlight Color",
        "Font Color",
        "Bullets",
        "Numbering",
        "Increase Font Size",
        "Decrease Font Size",
        "Format",
        "Styles",
        "New Comment",
    ] {
        let r = member(&h, label).unwrap_or_else(|| panic!("the bar has {label}"));
        rects.push((label.to_string(), r));
    }
    rects.push(("font box".into(), font_box(&h)));
    rects.push(("size box".into(), size_box(&h)));
    // The framework's selection task bar is a group named by the label `mini_toolbar::show` gives it.
    let bar = h
        .query_all_by_role(Role::Group)
        .filter(|n| n.accesskit_node().label().as_deref() == Some("Formatting"))
        .map(|n| n.rect())
        .find(|r| c.contains_rect(*r))
        .expect("the selection bar lies inside the document area");
    let window = h.ctx.content_rect();
    assert!(bar.width() < window.width() / 3.0, "bar {bar:?} must stay compact in {window:?}");
    for (name, r) in &rects {
        assert!(bar.contains_rect(*r), "{name} {r:?} must stay inside the bar {bar:?}");
    }
    for (i, (a_name, a)) in rects.iter().enumerate() {
        for (b_name, b) in &rects[i + 1..] {
            assert!(!a.shrink(0.5).intersects(b.shrink(0.5)), "{a_name} {a:?} overlaps {b_name} {b:?}");
        }
    }
}

/// #7482: Text Highlight Color appearance follows the picked highlight choice.
#[test]
fn highlight_button_appearance_follows_the_picked_colour() {
    assert_eq!(crate::colors::highlight_button_appearance("cyan"), ("highlight", Some(egui::Color32::from_rgb(0, 255, 255)), "cyan"));
    assert_eq!(crate::colors::highlight_button_appearance("none"), ("highlightNoColor", None, "none"));
    assert_eq!(crate::colors::highlight_button_appearance("unknown"), ("highlightNoColor", None, "none"));
}

/// #7447: the mini toolbar anchors to the start of the selection rather than its center,
/// so its position does not shift with the length of the selection.
#[test]
fn the_bar_anchors_to_the_selection_start_rather_than_its_center() {
    let h_short = bar_over("brown");
    let h_long = bar_over("brown fox jumps over the lazy dog");

    let bar_from = |h: &H| {
        let c = canvas(h);
        h.query_all_by_role(Role::Group)
            .filter(|n| n.accesskit_node().label().as_deref() == Some("Formatting"))
            .map(|n| n.rect())
            .find(|r| c.contains_rect(*r))
            .expect("the selection bar is shown inside the canvas")
    };

    let bar_short = bar_from(&h_short);
    let bar_long = bar_from(&h_long);

    assert!(
        (bar_short.min.x - bar_long.min.x).abs() < 1e-3,
        "the toolbar's horizontal position must anchor to the selection start and not shift with selection length: short x={}, long x={}",
        bar_short.min.x,
        bar_long.min.x,
    );

    // A selection starting at a later word on the same line tracks that word's start.
    let h_later = bar_over("jumps");
    let bar_later = bar_from(&h_later);
    assert!(
        bar_later.min.x > bar_short.min.x + 20.0,
        "a selection starting later on the line must place the toolbar further to the right: brown x={}, jumps x={}",
        bar_short.min.x,
        bar_later.min.x,
    );
}

/// #7375: the bar's formatting controls are stacked into two rows: Row 2 controls (Bold,
/// Bullets) sit strictly below Row 1 controls (Font, Font Size) rather than side-by-side.
#[test]
fn formatting_controls_stack_into_two_rows() {
    let h = bar_over("brown fox");
    let font = font_box(&h);
    let size = size_box(&h);
    let bold = member(&h, "Bold").expect("the bar has Bold");
    let bullets = member(&h, "Bullets").expect("the bar has Bullets");
    let grow = member(&h, "Increase Font Size").expect("the bar has Increase Font Size");
    let shrink = member(&h, "Decrease Font Size").expect("the bar has Decrease Font Size");

    // Row 1 controls sit on the top row together and align in height.
    assert!((font.min.y - size.min.y).abs() < 1.0, "Font and Font Size must share Row 1: font {font:?}, size {size:?}");
    assert!((grow.min.y - size.min.y).abs() < 1.0, "Grow Font and Font Size must share Row 1: grow {grow:?}, size {size:?}");
    assert!((shrink.min.y - size.min.y).abs() < 1.0, "Shrink Font and Font Size must share Row 1: shrink {shrink:?}, size {size:?}");
    assert!((grow.height() - size.height()).abs() < 2.0, "grow height ({}) aligns with row 1 height ({})", grow.height(), size.height());
    assert!((shrink.height() - size.height()).abs() < 2.0, "shrink height ({}) aligns with row 1 height ({})", shrink.height(), size.height());

    // Row 2 controls sit on the second row together.
    assert!((bold.min.y - bullets.min.y).abs() < 1.0, "Bold and Bullets must share Row 2: bold {bold:?}, bullets {bullets:?}");

    // Row 2 controls sit strictly below Row 1 controls.
    assert!(bold.min.y >= font.max.y, "Bold ({bold:?}) must sit strictly below Font ({font:?})");
    assert!(bold.min.y >= size.max.y, "Bold ({bold:?}) must sit strictly below Font Size ({size:?})");
    assert!(bullets.min.y >= font.max.y, "Bullets ({bullets:?}) must sit strictly below Font ({font:?})");
    assert!(bullets.min.y >= size.max.y, "Bullets ({bullets:?}) must sit strictly below Font Size ({size:?})");
}

/// #9350: each wheel step in the floating Font box changes the selection's font when the wheel stops.
#[test]
fn the_wheel_in_the_floating_font_box_steps_the_font_and_keeps_focus() {
    let mut h = bar_over("brown fox");
    h.state_mut().run("format.font", json!({"name": "Inter"})).unwrap();
    steps(&mut h);
    let viewport = canvas(&h);
    let box_node = h
        .query_all_by_role(Role::ComboBox)
        .find(|n| viewport.contains_rect(n.rect()) && n.accesskit_node().label().as_deref() == Some("Font"))
        .expect("the floating toolbar has a Font box");
    box_node.focus();
    steps(&mut h);

    let box_focused = |h: &H| {
        h.query_all_by_role(Role::ComboBox)
            .find(|n| viewport.contains_rect(n.rect()) && n.accesskit_node().label().as_deref() == Some("Font"))
            .expect("the floating toolbar has a Font box")
            .is_focused()
    };
    assert!(box_focused(&h), "the floating Font box has the keyboard before the wheel");

    let notch = |h: &mut H, dy| {
        h.event(egui::Event::PointerMoved(font_box(h).center()));
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, dy),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
            source: egui::MouseWheelSource::Wheel,
        });
        crate::test_harness::frames(h, 8);
    };
    assert_eq!(format_state(&mut h)["font"], "Inter");
    notch(&mut h, -1.0);
    // A notch with a negative delta steps to the next family in the catalog's list after Inter.
    assert_eq!(format_state(&mut h)["font"], "JetBrains Mono", "one notch steps to the next font");
    assert!(!h.state().canvas.focused(&h.ctx), "a wheel commit leaves the keyboard in the toolbar");
    assert!(box_focused(&h), "the floating Font box keeps the keyboard after the first notch");
    notch(&mut h, 1.0);
    assert_eq!(format_state(&mut h)["font"], "Inter", "the opposite notch steps back while the box keeps focus");
    assert!(box_focused(&h), "the floating Font box keeps the keyboard after the second notch");
}

/// #7482: Hovering the split buttons for highlight and font colour previews their command.
#[test]
fn hovering_the_colour_buttons_previews_their_colour() {
    let mut h = bar_over("brown fox");
    let viewport = canvas(&h);
    for (label, id) in [("Text Highlight Color", "format.highlight"), ("Font Color", "format.color")] {
        let r = member(&h, label).expect("the bar has the button");
        assert!(viewport.contains_rect(r), "{label} is inside viewport");
        hover_at(&mut h, r.center());
        let previewed = h.state().canvas.command_previewed.clone();
        assert!(previewed.is_some_and(|(p, _)| p == id), "{label} previews {id}");
    }
}

/// Hovering any member of the bar previews its command on the selection; the pick is not made.
#[test]
fn hovering_a_bar_member_previews_its_command() {
    #[derive(Clone, Copy, Debug)]
    enum Member {
        Size,
        Font,
        Bold,
        HighlightButton,
        FontColorButton,
        HighlightSwatch,
    }
    for (member_kind, command) in [
        (Member::Size, "format.size"),
        (Member::Font, "format.font"),
        (Member::Bold, "format.bold"),
        (Member::HighlightButton, "format.highlight"),
        (Member::FontColorButton, "format.color"),
        (Member::HighlightSwatch, "format.highlight"),
    ] {
        let mut h = bar_over("brown fox");
        let (doc, sel, rev) = (h.state().session.doc.clone(), h.state().session.sel.clone(), h.state().session.rev());
        let size = format_state(&mut h).get("size").cloned();
        let font = format_state(&mut h).get("font").and_then(Value::as_str).unwrap_or_default().to_string();
        let target = match member_kind {
            Member::Size => {
                let b = size_box(&h);
                open_list_of(&mut h, b);
                h.get_by_label("20").rect().center()
            }
            Member::Font => {
                let b = font_box(&h);
                let c = canvas(&h);
                // A click on a Plain picker's name only selects it (craft-libs #3103); the chevron opens the list.
                let chevron = h
                    .query_all_by_label("Fonts")
                    .map(|n| n.rect())
                    .filter(|r| c.contains_rect(*r))
                    .min_by(|a, z| a.center().distance(b.center()).total_cmp(&z.center().distance(b.center())))
                    .expect("the font box's chevron");
                click_at(&mut h, chevron.center());
                // The framework's font list is a tree of families (depth rows), so its rows are tree items.
                h.query_all_by_role(Role::TreeItem)
                    .filter(|n| {
                        (n.rect().min.y >= b.max.y || n.rect().max.y <= b.min.y) && n.accesskit_node().label().as_deref() != Some(font.as_str())
                    })
                    .filter(|n| n.accesskit_node().label().as_deref().is_some_and(|name| !name.ends_with('…')))
                    .map(|n| n.rect().center())
                    .next()
                    .expect("the list shows another family")
            }
            Member::Bold => member(&h, "Bold").expect("the bar has Bold").center(),
            Member::HighlightButton => member(&h, "Text Highlight Color").expect("the bar has the button").center(),
            Member::FontColorButton => member(&h, "Font Color").expect("the bar has the button").center(),
            Member::HighlightSwatch => {
                let arrow = split_arrow(&h, "Text Highlight Color");
                click_at(&mut h, arrow.center());
                h.query_all_by_label_contains("Yellow").next().expect("the list shows a swatch").rect().center()
            }
        };
        hover_at(&mut h, target);
        let previewed = h.state().canvas.command_previewed.clone();
        assert!(previewed.as_ref().is_some_and(|(id, _)| id == command), "{member_kind:?} previews {command}, got {previewed:?}");
        assert_ne!(crate::canvas::page_doc(h.state()), &doc, "{member_kind:?}: the page shows the preview");
        assert_eq!((&h.state().session.doc, &h.state().session.sel, h.state().session.rev()), (&doc, &sel, rev), "{member_kind:?}");
        assert_eq!(format_state(&mut h).get("size").cloned(), size);

        hover_at(&mut h, pos2(5.0, 5.0));
        assert_eq!(h.state().canvas.command_previewed, None, "{member_kind:?}: moving off the bar clears the preview");
    }
}

/// A list preview moves the previewed selection; the bar stays anchored to the live
/// selection so the hovered button remains under the pointer.
#[test]
fn the_bar_stays_put_under_a_list_preview() {
    let mut h = bar_over("brown fox");
    let anchor = h.state().canvas.mini_anchor.unwrap();
    let bullets = member(&h, "Bullets").expect("the bar has Bullets");
    hover_at(&mut h, bullets.center());
    assert_eq!(h.state().canvas.command_previewed, Some(("para.bullets".to_string(), json!({}))));
    assert_eq!(h.state().canvas.mini_anchor, Some(anchor), "the list preview must not move the toolbar");
}

/// #10591: a wide window has room for a second sheet beside the first. Hovering Grow Font
/// must not move the button out from under the pointer when the larger text spills onto it.
#[test]
fn grow_font_waits_for_a_click_before_adding_a_sheet() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("layout.margins", json!({"top":36,"bottom":36,"left":36,"right":36})).unwrap();
    a.run("layout.size", json!({"width":360,"height":360})).unwrap();
    a.run("text.insert", json!({"text":"Delivery schedule\nMonday\nTuesday\nWednesday\nThursday\nFriday\nSaturday\nSunday"})).unwrap();
    a.run("select.all", json!({})).unwrap();
    a.run("format.size", json!({"size":26})).unwrap();
    let mut h = bar_over_app(a);
    let sheets = h.state().canvas.laid_page_rects().to_vec();
    assert_eq!(sheets.len(), 1);
    let grow = member(&h, "Increase Font Size").unwrap();
    h.event(egui::Event::PointerMoved(grow.center()));
    for _ in 0..8 {
        crate::test_harness::frame(&mut h);
        assert_eq!(h.state().canvas.laid_page_rects(), sheets, "the preview keeps the sheet in place");
        assert_eq!(member(&h, "Increase Font Size"), Some(grow));
    }
    assert_eq!(format_state(&mut h)["size"], json!(26.0));
    click_at(&mut h, grow.center());
    assert_eq!(format_state(&mut h)["size"], json!(28.0));
    assert_eq!(h.state().canvas.laid_page_rects().len(), 2, "committing the edit adds the second sheet");
}

/// While a preview is shown the page holds its scroll position, though the previewed text
/// reflows and the caret would be scrolled into view.
#[test]
fn the_page_holds_its_place_while_a_preview_is_shown() {
    let mut h = bar_over("brown fox");
    long_document(&mut h);
    wheel_over_page(&mut h, -60.0);
    let held = h.state().canvas.view.offset;
    let bold = member(&h, "Bold").expect("the bar follows the selection");
    hover_at(&mut h, bold.center());
    assert!(h.state().canvas.command_previewed.is_some(), "hovering Bold starts a preview");
    for _ in 0..4 {
        h.state_mut().canvas.scroll_to_caret = true;
        crate::test_harness::frame(&mut h);
    }
    assert_eq!(h.state().canvas.view.offset, held, "the preview does not move the page");
    hover_at(&mut h, pos2(5.0, 5.0));
    assert_eq!(h.state().canvas.preview_scroll, None, "the hold ends with the preview");
}

/// With no preview shown the bar's anchor follows the selection as the page scrolls.
#[test]
fn the_bar_anchor_follows_the_selection_as_the_page_scrolls() {
    let mut h = bar_over("brown fox");
    long_document(&mut h);
    let anchored = h.state().canvas.mini_anchor.unwrap();
    wheel_over_page(&mut h, 120.0);
    assert_ne!(h.state().canvas.mini_anchor, Some(anchored), "the toolbar anchor follows the live selection as the viewport scrolls");
}

/// #2959: formatting is available alongside the text's right-click menu, using the selection that
/// was clicked. Its lists stay usable inside the context menu.
#[test]
fn context_menu_toolbar_formats_the_selection_and_opens_its_size_list() {
    let mut h = bar_over("brown fox");
    let selection = h.state().session.sel.clone();
    let caret = h.state_mut().session.layout().caret(&wordcraft_doc::Pos::body(0, 12)).unwrap();
    let at = crate::canvas::page_to_screen(h.state_mut(), caret.page, caret.x, caret.top + caret.height / 2.0).unwrap();
    secondary_click(&mut h, at);
    assert!(h.state().canvas.context_menu_open);
    assert_eq!(h.state().session.sel, selection, "right-click inside the selection keeps it");
    let bold = member(&h, "Bold").expect("the context menu has Bold");
    let doc = h.state().session.doc.clone();
    hover_at(&mut h, bold.center());
    assert_eq!(h.state().canvas.command_previewed, None, "the context toolbar starts no preview");
    assert_eq!(&h.state().session.doc, &doc, "hovering a context-menu control does not preview a document change");
    click_at(&mut h, bold.center());
    assert_eq!(format_state(&mut h).get("bold"), Some(&json!(true)));
    assert_eq!(h.state().session.sel, selection);
    assert!(h.state().canvas.context_menu_open, "formatting keeps the context toolbar available");

    let b = size_box(&h);
    open_list_of(&mut h, b);
    let twenty = h.get_by_label("20").rect().center();
    click_at(&mut h, twenty);
    assert_eq!(format_state(&mut h).get("size").and_then(Value::as_f64), Some(20.0));
    assert_eq!(h.state().session.sel, selection);
    assert!(h.state().canvas.context_menu_open, "picking a font size keeps the parent menu available");

    let top = canvas(&h).top();
    let copy = h.query_all_by_label_contains("Copy").map(|n| n.rect()).find(|r| r.min.y > top).expect("the menu has Copy");
    click_at(&mut h, copy.center());
    assert!(!h.state().canvas.context_menu_open, "ordinary menu commands still close the menu");
}

#[test]
fn context_menu_toolbar_opens_at_a_caret_from_the_keyboard_and_dismisses() {
    let mut h = bar_over("brown fox");
    h.state_mut().run("caret.set", json!({"pos": wordcraft_doc::Pos::body(0, 4)})).unwrap();
    steps(&mut h);
    let caret = h.state().session.sel.clone();
    assert!(caret.is_collapsed());
    press_key(&mut h, egui::Key::F10, egui::Modifiers::SHIFT);
    assert!(h.state().canvas.context_menu_open);
    let bold = member(&h, "Bold").expect("the keyboard menu has Bold at a caret too");
    click_at(&mut h, bold.center());
    assert_eq!(format_state(&mut h).get("bold"), Some(&json!(true)));
    assert_eq!(h.state().session.sel, caret);
    // The framework's Escape closes the top layer first: the bar (where the click on Bold left the keyboard), then the
    // menu under it.
    // Each Escape closes one layer (the bar's own popups, the bar, the menu): press until the menu is gone.
    for _ in 0..4 {
        press_key(&mut h, egui::Key::Escape, Default::default());
        if !h.state().canvas.context_menu_open {
            break;
        }
    }
    assert!(!h.state().canvas.context_menu_open, "Escape dismisses the keyboard-opened menu");
    h.event(egui::Event::Text(" typed".into()));
    steps(&mut h);
    assert!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).contains(" typed"), "typing resumes in the document");

    h.state_mut().run("ui.contextMenu", json!({})).unwrap();
    steps(&mut h);
    assert!(h.state().canvas.context_menu_open, "ui.contextMenu opens it again");
    assert!(h.state().canvas.context_request.is_none(), "the pass consumed the ask");
    let c = canvas(&h);
    click_at(&mut h, c.right_bottom() - Vec2::splat(10.0));
    assert!(!h.state().canvas.context_menu_open, "an outside click dismisses both panels");
}

#[test]
fn context_menu_toolbar_respects_read_mode_and_the_toolbar_preference() {
    for read_mode in [false, true] {
        let mut h = bar_over("brown fox");
        h.state_mut().session.view.read_mode = read_mode;
        h.state_mut().ui.mini_toolbar = read_mode;
        h.state_mut().run("ui.contextMenu", json!({})).unwrap();
        steps(&mut h);
        assert!(h.state().canvas.context_menu_open, "the text menu remains available");
        let top = canvas(&h).top();
        assert!(member(&h, "Bold").is_none(), "the context toolbar is suppressed, read_mode={read_mode}");
        assert!(h.query_all_by_label_contains("Copy").any(|n| n.rect().min.y > top), "the menu still offers Copy");
    }
}

/// #7482 / #10925: The companion toolbar fits within window bounds even in a narrow window (~380 pt).
#[test]
fn context_menu_toolbar_fits_near_the_bottom_right_of_a_narrow_window() {
    let mut h = bar_over("brown fox");
    h.set_size(Vec2::new(380.0, 650.0));
    steps(&mut h);
    h.state_mut().run("ui.contextMenu", json!({})).unwrap();
    steps(&mut h);
    h.state_mut().canvas.context_menu_at = Some(pos2(370.0, 640.0));
    steps(&mut h);
    let screen = h.ctx.content_rect();
    let bold = h.query_all_by_label("Bold").map(|n| n.rect()).find(|r| r.min.y > 200.0).expect("the context toolbar is shown");
    assert!(screen.contains_rect(bold), "the toolbar stays inside the window: {bold:?} in {screen:?}");
    let copy = h.query_all_by_label_contains("Copy").map(|n| n.rect()).find(|r| r.min.y > 200.0).expect("the menu has Copy");
    assert!(screen.contains_rect(copy), "the menu stays inside the window: {copy:?} in {screen:?}");
    // The button of the bar, not the menu's row of the same name.
    let comment = h
        .query_all_by_role(Role::Button)
        .filter(|n| n.accesskit_node().label().as_deref() == Some("New Comment"))
        .map(|n| n.rect())
        .find(|r| r.min.y > 200.0)
        .expect("the last toolbar control is shown");
    assert!(screen.contains_rect(comment), "all controls fit: {comment:?} in {screen:?}");
    let bar = h
        .query_all_by_role(Role::Group)
        .filter(|n| n.accesskit_node().label().as_deref() == Some("Formatting"))
        .map(|n| n.rect())
        .find(|r| r.contains_rect(bold))
        .expect("the companion bar");
    assert!(screen.contains_rect(bar) && bar.contains_rect(comment), "the whole bar fits: {bar:?} in {screen:?}");
}

/// #7482: The command panel under the context toolbar keeps its own width, not stretched by the toolbar.
#[test]
fn context_menu_panel_keeps_its_own_width_under_the_toolbar() {
    let copy_width = |toolbar: bool| {
        let mut h = bar_over("brown fox");
        h.state_mut().ui.mini_toolbar = toolbar;
        h.state_mut().run("ui.contextMenu", json!({})).unwrap();
        steps(&mut h);
        let top = canvas(&h).top();
        let copy = h.query_all_by_label_contains("Copy").map(|n| n.rect()).find(|r| r.min.y > top).expect("the menu has Copy");
        let bar = h
            .query_all_by_role(Role::Button)
            .filter(|n| n.accesskit_node().label().as_deref() == Some("New Comment"))
            .map(|n| n.rect())
            .find(|r| r.min.y > top);
        (copy, bar)
    };
    let (plain, _) = copy_width(false);
    let (copy, comment) = copy_width(true);
    let comment = comment.expect("the context toolbar is shown");
    assert!((copy.width() - plain.width()).abs() < 0.5, "panel {} vs plain menu {}", copy.width(), plain.width());
    assert!(copy.max.x + 20.0 < comment.max.x, "the panel ({copy:?}) is narrower than the toolbar ({comment:?})");
}

/// #10925: The companion mini toolbar keeps a ~10 px comfort gap from the context menu and
/// flips below the context menu when the menu flips upward near the bottom of the viewport.
#[test]
fn context_menu_toolbar_has_comfort_gap_and_flips_below_near_bottom() {
    let mut h = bar_over("brown fox");
    let top = canvas(&h).top();

    // Case A: Upper-middle click -> context menu opens downward, mini toolbar opens ABOVE with comfort gap.
    let upper_click = pos2(300.0, top + 140.0);
    secondary_click(&mut h, upper_click);
    assert!(h.state().canvas.context_menu_open);
    let bar_above = h
        .query_all_by_role(Role::Group)
        .filter(|n| n.accesskit_node().label().as_deref() == Some("Formatting"))
        .map(|n| n.rect())
        .find(|r| r.min.y > 0.0)
        .expect("mini toolbar group shown above");
    let menu_below = h.query_all_by_role(Role::Menu).map(|n| n.rect()).find(|r| r.min.y > 0.0).expect("context menu shown below");
    let gap_above = menu_below.min.y - bar_above.max.y;
    assert!(gap_above >= 8.0, "expected >= 8 px comfort gap above menu, got {gap_above:.1} (bar={bar_above:?}, menu={menu_below:?})");

    // Case B: Lower click (leaving ~100 px below pointer so menu flips upward, while toolbar fits below).
    let lower_click = pos2(300.0, h.ctx.content_rect().bottom() - 105.0);
    h.state_mut().canvas.context_menu_at = Some(lower_click);
    steps(&mut h);
    let bar_below = h
        .query_all_by_role(Role::Group)
        .filter(|n| n.accesskit_node().label().as_deref() == Some("Formatting"))
        .map(|n| n.rect())
        .find(|r| r.min.y > 0.0)
        .expect("mini toolbar group shown below");
    let menu_above = h.query_all_by_role(Role::Menu).map(|n| n.rect()).find(|r| r.min.y > 0.0).expect("context menu shown above");
    assert!(menu_above.max.y <= lower_click.y + 8.0, "menu should flip above lower click: {menu_above:?} vs {lower_click:?}");
    let gap_below = bar_below.min.y - menu_above.max.y;
    assert!(gap_below >= 8.0, "expected >= 8 px comfort gap below menu, got {gap_below:.1} (menu={menu_above:?}, bar={bar_below:?})");
}

/// #10925: Clicking the stacked New Comment button on the context mini toolbar creates a comment
/// and closes the context menu.
#[test]
fn context_menu_new_comment_button_in_toolbar_adds_comment_and_closes_menu() {
    let mut h = bar_over("brown fox");
    let top = canvas(&h).top();
    secondary_click(&mut h, pos2(300.0, top + 140.0));
    assert!(h.state().canvas.context_menu_open);
    let before = h.state().session.doc.comments.len();
    let comment_btn = h
        .query_all_by_role(Role::Button)
        .filter(|n| n.accesskit_node().label().as_deref() == Some("New Comment"))
        .map(|n| n.rect())
        .find(|r| r.min.y > top)
        .expect("New Comment button in mini toolbar");
    click_at(&mut h, comment_btn.center());
    assert_eq!(h.state().session.doc.comments.len(), before + 1, "New Comment creates a comment");
    assert!(!h.state().canvas.context_menu_open, "New Comment closes the context menu");
}

#[test]
fn escape_in_a_ribbon_list_does_not_open_the_context_menu() {
    let mut h = bar_over("brown fox");
    let current = format_state(&mut h).get("size").and_then(Value::as_f64).unwrap_or_default();
    let current = if current.fract() == 0.0 { format!("{current:.0}") } else { current.to_string() };
    let size = h
        .get_all_by_role(Role::TextInput)
        .filter(|n| n.value().as_deref() == Some(current.as_str()))
        .map(|n| n.rect())
        .min_by(|a, b| a.min.y.total_cmp(&b.min.y))
        .expect("the ribbon has a size field");
    // The list ends on its last whole row and scrolls the rest (craft-libs f2b9450d8), so 28 is no longer in it unscrolled.
    click_at(&mut h, pos2(size.max.x + 8.0, size.center().y));
    let list_open = |h: &H| h.query_all_by_label("24").next().is_some();
    assert!(list_open(&h), "the size list is open");
    press_key(&mut h, egui::Key::Escape, Default::default());
    assert!(!list_open(&h), "Escape closes the size list");
    assert!(!h.state().canvas.context_menu_open, "dismissing another popup must not open the text context menu");
}

/// Turning to the ribbon puts the bar away (it covered the ribbon's drop-downs); it comes back
/// for the next selection, even one over the same text.
#[test]
fn a_click_on_the_ribbon_puts_the_bar_away_until_the_selection_changes() {
    let mut h = bar_over("brown fox");
    assert!(visible(h.state()) && bar_shown(&h), "the bar is up over the selection");
    let at = ribbon_member(&h, "Bold");
    click_at(&mut h, at);
    assert_eq!(format_state(&mut h).get("bold"), Some(&json!(true)), "the click ran the ribbon's Bold");
    assert!(!visible(h.state()), "a click on the ribbon puts the bar away");
    assert!(!bar_shown(&h), "the members are no longer drawn");

    h.state_mut().run("select.text", json!({"text": "lazy"})).unwrap();
    steps(&mut h);
    assert!(visible(h.state()) && bar_shown(&h), "a new selection brings the bar back");

    let at = ribbon_member(&h, "Bold");
    click_at(&mut h, at);
    assert!(!bar_shown(&h));
    // A press in the document selects the same text again: the bar comes back.
    let (from, to) = {
        let layout = h.state_mut().session.layout();
        let a = layout.caret(&wordcraft_doc::Pos::body(0, 35)).unwrap();
        let b = layout.caret(&wordcraft_doc::Pos::body(0, 39)).unwrap();
        (
            crate::canvas::page_to_screen(h.state_mut(), a.page, a.x, a.top + a.height / 2.0).unwrap(),
            crate::canvas::page_to_screen(h.state_mut(), b.page, b.x, b.top + b.height / 2.0).unwrap(),
        )
    };
    h.event(egui::Event::PointerMoved(from));
    h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    crate::test_harness::frame(&mut h);
    h.event(egui::Event::PointerMoved(to));
    crate::test_harness::frame(&mut h);
    h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    steps(&mut h);
    assert!(bar_shown(&h), "a press in the document brings the bar back for the same text");
}

/// Find selects a match to show it, so no bar covers it (#5017): from a Navigation result, the search box and F3.
#[test]
fn a_find_match_gets_no_bar_until_the_next_selection() {
    let mut h = bar_over("brown fox");
    h.state_mut().session.view.nav_pane = true;
    h.state_mut().nav_search_focus = true;
    steps(&mut h);
    // Ctrl+F's search box holds the selected text; typing replaces it and goes to the first match.
    h.event(egui::Event::Text("lazy".into()));
    steps(&mut h);
    assert_eq!(h.state().session.selected_text(), "lazy", "the search went to the match");
    assert!(!bar_shown(&h), "no bar over the match of the search box");

    h.state_mut().run("select.text", json!({"text": "quick"})).unwrap();
    steps(&mut h);
    assert!(bar_shown(&h), "the next selection gets the bar");
    let row = h.query_all_by_label_contains("the lazy dog").map(|n| n.rect()).find(|r| r.right() < canvas(&h).left()).expect("a result row");
    click_at(&mut h, row.center());
    assert_eq!(h.state().session.selected_text(), "lazy", "the click went to the result");
    assert!(!bar_shown(&h), "no bar over a clicked result");

    h.state_mut().run("select.text", json!({"text": "quick"})).unwrap();
    h.state_mut().canvas.focus_pending = true;
    steps(&mut h);
    assert!(bar_shown(&h));
    press_key(&mut h, egui::Key::F3, Default::default());
    assert_eq!(h.state().session.selected_text(), "lazy", "F3 went to the match");
    assert!(!bar_shown(&h), "no bar over F3's match");
}

/// The search box goes to the first match itself; picking that match's row selects the same text, still to show it.
#[test]
fn a_result_row_over_the_selected_match_brings_up_no_bar() {
    let mut h = bar_over("brown fox");
    h.state_mut().session.view.nav_pane = true;
    h.state_mut().nav_search_focus = true;
    steps(&mut h);
    h.event(egui::Event::Text("lazy".into()));
    steps(&mut h);
    let found = h.state().session.sel.clone();
    let row = h.query_all_by_label_contains("the lazy dog").map(|n| n.rect()).find(|r| r.right() < canvas(&h).left()).expect("a result row");
    click_at(&mut h, row.center());
    assert_eq!(h.state().session.sel, found, "the row is the match already selected");
    assert!(!bar_shown(&h), "no bar over it");

    // The row stays picked when the document selection moves. Let the double-click interval
    // expire before returning to it with a single click.
    h.state_mut().run("select.text", json!({"text": "quick"})).unwrap();
    h.run_steps(40);
    assert!(bar_shown(&h));
    click_at(&mut h, row.center());
    assert_eq!(h.state().session.sel, found, "a second pick returns to the same match");
    assert!(!bar_shown(&h), "no bar over the revisited match");
}

/// Closing Find and Replace leaves its match selected, and Replace the next one: no bar over either.
#[test]
fn a_match_of_the_find_dialog_gets_no_bar_when_the_dialog_closes() {
    for (command, params) in [("edit.findNext", json!({"text": "lazy"})), ("edit.replace", json!({"text": "lazy", "with": "idle"}))] {
        let mut h = bar_over("brown fox");
        h.state_mut().run("ui.dialog", json!({"name": "find"})).unwrap();
        steps(&mut h);
        h.state_mut().run(command, params).unwrap();
        press_key(&mut h, egui::Key::Escape, Default::default());
        assert!(!h.state().modal_open(), "the dialog closed");
        assert_eq!(h.state().session.selected_text(), "lazy", "{command} went to the match");
        assert!(!bar_shown(&h), "no bar over the match of {command}");
    }
}

/// Ctrl+A over a match that is the whole document selects the same text, and is the user's own selection.
#[test]
fn select_all_brings_the_bar_back_over_a_match_that_is_everything() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("lazy")), Default::default());
    a.run("edit.find", json!({"text": "lazy"})).unwrap();
    let mut h = bar_over_app(a);
    assert_eq!(h.state().session.selected_text(), "lazy");
    assert!(!bar_shown(&h), "no bar over the match");
    h.state_mut().run("select.all", json!({})).unwrap();
    steps(&mut h);
    assert_eq!(h.state().session.selected_text(), "lazy");
    assert!(bar_shown(&h), "the same text, selected by the user");
}

/// Shift+End on a match that ends its line selects the same text, and is the user's own selection.
#[test]
fn a_keyboard_selection_of_the_same_match_brings_the_bar_back() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("The lazy dog")), Default::default());
    a.run("edit.find", json!({"text": "dog"})).unwrap();
    let mut h = bar_over_app(a);
    h.state_mut().canvas.focus_pending = true;
    steps(&mut h);
    assert!(!bar_shown(&h), "no bar over the match");
    let found = h.state().session.sel.clone();
    press_key(&mut h, egui::Key::End, egui::Modifiers::SHIFT);
    assert_eq!(h.state().session.sel, found, "the line ends with the match");
    assert!(bar_shown(&h), "the same text, selected by the user");
}

/// A search that finds nothing moves nothing: the selection the user made keeps its bar.
#[test]
fn a_find_without_a_match_leaves_the_bar() {
    let mut h = bar_over("brown fox");
    h.state_mut().run("edit.find", json!({"text": "nowhere"})).unwrap();
    steps(&mut h);
    assert_eq!(h.state().session.selected_text(), "brown fox");
    assert!(bar_shown(&h), "the bar stays");
}

/// The ribbon's size list hangs over the page: picking from it is no press in the document, so
/// the bar stays away.
#[test]
fn picking_from_a_ribbon_list_over_the_page_keeps_the_bar_away() {
    let mut h = bar_over("brown fox");
    let size = format_state(&mut h).get("size").and_then(Value::as_f64).unwrap_or_default();
    let size = if size.fract() == 0.0 { format!("{size:.0}") } else { size.to_string() };
    let size_box = h
        .get_all_by_role(Role::TextInput)
        .filter(|n| n.value().as_deref() == Some(size.as_str()))
        .map(|n| n.rect())
        .min_by(|a, b| a.min.y.total_cmp(&b.min.y))
        .expect("the ribbon has a size box");
    click_at(&mut h, pos2(size_box.max.x + 8.0, size_box.center().y));
    assert!(!bar_shown(&h), "opening the ribbon's list puts the bar away");
    let item = h.get_by_label("24").rect().center();
    assert!(canvas(&h).contains(item), "the list's 24 should hang over the page for this test");
    click_at(&mut h, item);
    assert_eq!(format_state(&mut h).get("size").and_then(Value::as_f64), Some(24.0), "the ribbon's size list applied 24 pt");
    assert!(!visible(h.state()) && !bar_shown(&h), "the bar stays away after a pick from the ribbon's list");
}

/// Picking from one of the bar's own lists keeps the bar up: a press in its popup is not "outside".
#[test]
fn picking_from_the_bars_own_list_keeps_it() {
    let mut h = bar_over("brown fox");
    let b = size_box(&h);
    open_list_of(&mut h, b);
    let twenty = h.get_by_label("20").rect().center();
    click_at(&mut h, twenty);
    assert_eq!(format_state(&mut h).get("size").and_then(Value::as_f64), Some(20.0), "the bar's size list applied 20 pt");
    assert!(visible(h.state()) && bar_shown(&h), "the bar stays up after its own list is used");
}

/// #2105: No Color becomes the Highlight button's choice: the next click removes highlighting.
#[test]
fn no_color_becomes_the_highlight_buttons_choice() {
    let mut h = bar_over("brown fox");
    h.state_mut().run("format.highlight", json!({"color": "yellow"})).unwrap();
    steps(&mut h);
    let arrow = split_arrow(&h, "Text Highlight Color");
    click_at(&mut h, arrow.center());
    let no_color = h.get_by_label_contains("No Color").rect().center();
    click_at(&mut h, no_color);
    assert_eq!(format_state(&mut h).get("highlight"), Some(&Value::Null), "No Color removed the highlight");
    assert_eq!(h.state().canvas.last_highlight, "none");

    // Other highlighted text, then the button itself (left of its arrow): no highlight.
    h.state_mut().run("select.text", json!({"text": "lazy"})).unwrap();
    h.state_mut().run("format.highlight", json!({"color": "yellow"})).unwrap();
    steps(&mut h);
    let arrow = split_arrow(&h, "Text Highlight Color");
    click_at(&mut h, pos2(arrow.min.x - 12.0, arrow.center().y));
    assert_eq!(format_state(&mut h).get("highlight"), Some(&Value::Null), "the button applies No Color, not yellow again");

    // A stale or corrupted remembered value looks like No Color and must act like it too.
    h.state_mut().canvas.last_highlight = "unknown".into();
    h.state_mut().run("format.highlight", json!({"color": "yellow"})).unwrap();
    steps(&mut h);
    let arrow = split_arrow(&h, "Text Highlight Color");
    click_at(&mut h, pos2(arrow.min.x - 12.0, arrow.center().y));
    assert_eq!(format_state(&mut h).get("highlight"), Some(&Value::Null), "an unknown remembered colour is normalized to No Color");
}

/// #3039: picking Automatic from the bar's font-colour list hands the keyboard back to the document.
#[test]
fn the_font_colour_menus_automatic_returns_focus_to_the_document() {
    let mut h = bar_over("brown fox");
    h.state_mut().run("format.color", json!({"color": "FF0000"})).unwrap();
    steps(&mut h);
    let arrow = split_arrow(&h, "Font Color");
    click_at(&mut h, arrow.center());
    assert!(!h.state().canvas.focused(&h.ctx), "the open list holds the keyboard");
    let automatic = h.get_by_label_contains("Automatic").rect().center();
    click_at(&mut h, automatic);
    assert!(h.state().canvas.focused(&h.ctx), "Automatic returns focus to the document");
    assert_ne!(format_state(&mut h).get("color"), Some(&json!("FF0000")), "the pick ran the font colour command");
}

/// #3038: a pick from the bar's highlight grid hands the keyboard back to the document.
#[test]
fn picking_a_highlight_swatch_returns_focus_to_the_document() {
    let mut h = bar_over("brown fox");
    let arrow = split_arrow(&h, "Text Highlight Color");
    click_at(&mut h, arrow.center());
    assert!(!h.state().canvas.focused(&h.ctx), "the open list holds the keyboard");
    let first = h.query_all_by_label_contains("Yellow").next().expect("the list shows a swatch").rect().center();
    click_at(&mut h, first);
    assert!(h.state().canvas.focused(&h.ctx), "the swatch pick returns focus to the document");
    assert!(format_state(&mut h).get("highlight").is_some_and(|v| !v.is_null()), "the swatch applied a highlight");
}

/// #10925: the mini toolbar's Bullets and Numbering split buttons reflect the active list state.
#[test]
fn the_list_buttons_reflect_active_bullets_and_numbering() {
    let cases: [(&str, Option<&str>, bool, bool); 3] =
        [("plain", None, false, false), ("bullets", Some("para.bullets"), true, false), ("numbering", Some("para.numbering"), false, true)];
    for (name, cmd, expect_bullets, expect_numbering) in cases {
        let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("One two")), Default::default());
        a.run("select.all", json!({})).unwrap();
        if let Some(cmd) = cmd {
            a.run(cmd, json!({})).unwrap();
        }
        let mut fonts = false;
        let mut h = crate::test_harness::builder().with_size(Vec2::new(600.0, 200.0)).build_ui_state(
            move |ui, app: &mut WordApp| {
                if !fonts {
                    fonts = true;
                    return;
                }
                egui::Area::new(egui::Id::unique("mini_list_probe")).fixed_pos(pos2(10.0, 10.0)).show(ui.ctx(), |ui| {
                    let _ = members(app, ui, true);
                });
            },
            a,
        );
        steps(&mut h);
        let selected = |label: &str| h.get_by_label(label).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True);
        assert_eq!(selected("Bullets"), expect_bullets, "{name}: Bullets selected={expect_bullets}");
        assert_eq!(selected("Numbering"), expect_numbering, "{name}: Numbering selected={expect_numbering}");
    }
}

/// After a click on a member no preview shows until the pointer leaves it: a toggle would
/// otherwise preview its other state under the pointer and look as if it flashed.
#[test]
fn a_clicked_member_holds_its_preview_until_the_pointer_leaves() {
    for (label, command) in [("Increase Font Size", None), ("Bold", Some("format.bold"))] {
        let mut h = bar_over("brown fox");
        let r = member(&h, label).unwrap_or_else(|| panic!("the bar has {label}"));
        let at = r.center();
        hover_at(&mut h, at);
        assert!(h.state().canvas.command_previewed.is_some(), "{label}: hovering previews");
        click_at(&mut h, at);
        assert_eq!(h.state().canvas.command_previewed, None, "{label}: no preview after the click while the pointer stays");
        hover_at(&mut h, pos2(5.0, 5.0));
        hover_at(&mut h, at);
        let previewed = h.state().canvas.command_previewed.clone();
        assert!(previewed.is_some(), "{label}: coming back previews again");
        if let Some(command) = command {
            assert_eq!(previewed.map(|(id, _)| id).as_deref(), Some(command));
            assert_ne!(crate::canvas::page_doc(h.state()), &h.state().session.doc, "{label}: the page shows the toggled-back state");
        }
    }
}

/// The bar's centre, and the selection's first visible line (the anchor) it hangs from.
fn bar_centre_and_anchor(h: &H) -> (f32, Rect) {
    let c = canvas(h);
    let bar = h
        .query_all_by_role(Role::Group)
        .filter(|n| n.accesskit_node().label().as_deref() == Some("Formatting"))
        .map(|n| n.rect())
        .find(|r| c.contains_rect(*r))
        .expect("the selection bar is shown inside the canvas");
    (bar.center().x, h.state().canvas.mini_anchor.expect("the selection has an anchor"))
}

/// A paragraph long enough to wrap onto several lines, with a selection from `from_char` to its end.
fn wrapped_selection(text: &str, rtl: bool, from_char: usize) -> H {
    let text = text.repeat(40);
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text(&text)), Default::default());
    if rtl {
        a.run("select.all", json!({})).unwrap();
        a.run("para.rtl", json!({})).unwrap();
    }
    let off = text.char_indices().nth(from_char).map_or(0, |(i, _)| i);
    let end = text.len();
    a.session.sel = wordcraft_engine::Selection { anchor: wordcraft_doc::Pos::body(0, off), focus: wordcraft_doc::Pos::body(0, end) };
    bar_over_app(a)
}

/// #7464: in a right-to-left paragraph the selection starts at the right, so the bar sits there,
/// not at the left margin where the selection's first line ends.
#[test]
fn the_bar_anchors_at_the_right_in_a_right_to_left_paragraph() {
    let h = wrapped_selection("سلام دنیا ", true, 12);
    let (x, anchor) = bar_centre_and_anchor(&h);
    assert!(anchor.width() > 100.0, "the first selected line is a wide rect: {anchor:?}");
    assert!((x - anchor.max.x).abs() < (x - anchor.min.x).abs(), "the bar x={x} is nearer the start (right) edge of {anchor:?}");
}

/// #7464: a left-to-right selection from mid-line 1 to a later line keeps the bar at its start.
#[test]
fn the_bar_anchors_at_the_start_of_a_multi_line_left_to_right_selection() {
    let h = wrapped_selection("The quick brown fox ", false, 12);
    let (x, anchor) = bar_centre_and_anchor(&h);
    assert!(anchor.width() > 100.0, "the first selected line is a wide rect: {anchor:?}");
    assert!((x - anchor.min.x).abs() < (x - anchor.max.x).abs(), "the bar x={x} is nearer the start (left) edge of {anchor:?}");
}

/// #7464: a right-to-left line mixing Arabic with Latin words or digits is several visual runs
/// (emitted left to right): the bar hangs from the whole line's right edge, not the first run's.
#[test]
fn the_anchor_spans_every_run_on_the_topmost_line() {
    let clip = vp();
    let run = |x: f32, y: f32| Rect::from_min_size(pos2(x, y), Vec2::new(50.0, 20.0));
    let line1 = [run(200.0, 100.0), run(300.0, 100.0), run(250.0, 100.0)];
    let later = run(900.0, 130.0);
    let rects = [line1[0], line1[1], line1[2], later];
    let a = visible_anchor(rects, clip, true).unwrap();
    assert!(line1.iter().all(|r| a.max.x >= r.max.x && a.min.x <= r.min.x), "spans every run of line 1: {a:?}");
    assert!(a.max.x < later.min.x && a.max.y <= later.min.y, "the later line is excluded: {a:?}");
    let x = start_x(a, true);
    assert!((x - a.max.x).abs() < (x - a.min.x).abs(), "RTL bar x={x} is nearer the line's right edge {}, not the left {}", a.max.x, a.min.x);
    // Left to right keeps the first rectangle (vertical text stacks whole lines at one y-range).
    let l = visible_anchor(rects, clip, false).unwrap();
    assert!(l.min.x == line1[0].min.x && l.max.x < a.max.x, "LTR anchor is the top run only: {l:?}");
}

/// Automatic in Font Color and No Color in Text Highlight Color mark the current choice when active.
#[test]
fn automatic_and_no_color_mark_the_current_choice() {
    use egui::accesskit::Toggled;

    let mut h = bar_over("brown fox");

    let arrow = split_arrow(&h, "Font Color");
    click_at(&mut h, arrow.center());
    let auto = h.get_by_label("Automatic");
    assert_eq!(auto.accesskit_node().role(), Role::MenuItemCheckBox);
    assert_eq!(auto.accesskit_node().toggled(), Some(Toggled::True), "Automatic is checked by default");
    h.key_press(egui::Key::Escape);
    steps(&mut h);

    h.state_mut().run("format.color", json!({"color": "FF0000"})).unwrap();
    steps(&mut h);
    let arrow = split_arrow(&h, "Font Color");
    click_at(&mut h, arrow.center());
    assert_eq!(h.get_by_label("Automatic").accesskit_node().toggled(), Some(Toggled::False), "Automatic is unchecked after a colour pick");
    h.key_press(egui::Key::Escape);
    steps(&mut h);

    let arrow = split_arrow(&h, "Text Highlight Color");
    click_at(&mut h, arrow.center());
    let no_color = h.get_by_label("No Color");
    assert_eq!(no_color.accesskit_node().role(), Role::MenuItemCheckBox);
    assert_eq!(no_color.accesskit_node().toggled(), Some(Toggled::True), "No Color is checked when no highlight is applied");
    h.key_press(egui::Key::Escape);
    steps(&mut h);

    h.state_mut().run("format.highlight", json!({"color": "yellow"})).unwrap();
    steps(&mut h);
    let arrow = split_arrow(&h, "Text Highlight Color");
    click_at(&mut h, arrow.center());
    assert_eq!(h.get_by_label("No Color").accesskit_node().toggled(), Some(Toggled::False), "No Color is unchecked after highlighting");
    h.key_press(egui::Key::Escape);
    steps(&mut h);

    // Mixed selection (partly highlighted): No Color must stay unchecked, not collapse null to "none".
    h.state_mut().run("select.text", json!({"text": "fox"})).unwrap();
    h.state_mut().run("format.highlight", json!({"color": "none"})).unwrap();
    h.state_mut().run("select.text", json!({"text": "brown fox"})).unwrap();
    steps(&mut h);
    let arrow = split_arrow(&h, "Text Highlight Color");
    click_at(&mut h, arrow.center());
    assert_eq!(
        h.get_by_label("No Color").accesskit_node().toggled(),
        Some(Toggled::False),
        "No Color is unchecked when only part of the selection is highlighted"
    );
    h.key_press(egui::Key::Escape);
    steps(&mut h);

    // Mixed selection (two different highlight colours): No Color must stay unchecked.
    h.state_mut().run("select.text", json!({"text": "fox"})).unwrap();
    h.state_mut().run("format.highlight", json!({"color": "cyan"})).unwrap();
    h.state_mut().run("select.text", json!({"text": "brown fox"})).unwrap();
    steps(&mut h);
    let arrow = split_arrow(&h, "Text Highlight Color");
    click_at(&mut h, arrow.center());
    assert_eq!(
        h.get_by_label("No Color").accesskit_node().toggled(),
        Some(Toggled::False),
        "No Color is unchecked when selection has two highlight colours"
    );
}

/// Hovering Automatic in Font Color or No Color in Text Highlight Color on the mini toolbar
/// previews removing the formatting and clears the preview when the pointer leaves or closes.
#[test]
fn automatic_and_no_color_preview_on_hover() {
    for (button, item_label, swatch_query, setup_cmd, setup_color, preview_cmd, preview_color, swatch_color) in [
        ("Font Color", "Automatic", "#", "format.color", "FF0000", "format.color", "auto", None),
        ("Text Highlight Color", "No Color", "Yellow", "format.highlight", "yellow", "format.highlight", "none", Some("yellow")),
    ] {
        let mut h = bar_over("brown fox");
        h.state_mut().run(setup_cmd, json!({"color": setup_color})).unwrap();
        steps(&mut h);
        let (doc, sel, rev) = (h.state().session.doc.clone(), h.state().session.sel.clone(), h.state().session.rev());

        let arrow = split_arrow(&h, button);
        click_at(&mut h, arrow.center());
        let target = h.get_by_label(item_label).rect().center();
        hover_at(&mut h, target);

        assert_eq!(
            h.state().canvas.command_previewed,
            Some((preview_cmd.to_string(), json!({"color": preview_color}))),
            "{button} {item_label} hover previews {preview_cmd}({preview_color})"
        );
        assert_ne!(crate::canvas::page_doc(h.state()), &doc, "{button} {item_label}: page shows the live preview");
        assert_eq!((&h.state().session.doc, &h.state().session.sel, h.state().session.rev()), (&doc, &sel, rev));

        // Moving directly from Automatic / No Color to a swatch updates the preview cleanly.
        let swatch = h.query_all_by_label_contains(swatch_query).next().expect("swatch present");
        let expected_swatch = swatch_color
            .map(str::to_string)
            .unwrap_or_else(|| swatch.accesskit_node().label().unwrap_or_default().trim_start_matches('#').to_string());
        let swatch_pos = swatch.rect().center();
        hover_at(&mut h, swatch_pos);
        assert_eq!(
            h.state().canvas.command_previewed,
            Some((preview_cmd.to_string(), json!({"color": expected_swatch}))),
            "{button} moving to swatch switches preview"
        );

        // Moving back to Automatic / No Color restores its preview.
        hover_at(&mut h, target);
        assert_eq!(
            h.state().canvas.command_previewed,
            Some((preview_cmd.to_string(), json!({"color": preview_color}))),
            "{button} moving back to {item_label} restores preview"
        );

        hover_at(&mut h, pos2(5.0, 5.0));
        assert_eq!(h.state().canvas.command_previewed, None, "{button} {item_label}: moving off clears the preview");

        // Closing the menu via Escape while hovering Automatic / No Color also clears the preview.
        hover_at(&mut h, target);
        assert_eq!(
            h.state().canvas.command_previewed,
            Some((preview_cmd.to_string(), json!({"color": preview_color}))),
            "{button} {item_label}: hover active before Escape"
        );
        h.key_press(egui::Key::Escape);
        steps(&mut h);
        assert_eq!(h.state().canvas.command_previewed, None, "{button} {item_label}: Escape clears the preview");
    }
}

fn type_size(h: &mut H, typed: &str) {
    let at = size_box(h).center();
    click_at(h, at);
    press_key(h, egui::Key::A, egui::Modifiers { ctrl: true, command: true, ..Default::default() });
    h.event(egui::Event::Text(typed.into()));
    steps(h);
}

/// Enter takes the field's text even when it also matches the start of a listed size.
#[test]
fn a_size_typed_into_the_bar_size_box_applies_on_enter() {
    let mut h = bar_over("brown fox");
    for typed in ["20", "16.5", "4", "4", "1"] {
        h.state_mut().run("select.text", json!({"text": "brown fox"})).unwrap();
        steps(&mut h);
        let selection = h.state().session.sel.clone();
        let before = format_state(&mut h).get("size").and_then(Value::as_f64);
        type_size(&mut h, typed);
        assert_eq!(format_state(&mut h).get("size").and_then(Value::as_f64), before, "typing {typed} alone changes nothing");
        press_key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
        assert_eq!(format_state(&mut h).get("size").and_then(Value::as_f64), typed.parse::<f64>().ok(), "Enter applies the typed size {typed}");
        assert_eq!(h.state().session.sel, selection, "the selection stays");
    }
}

#[test]
fn an_explicit_pick_from_the_filtered_size_box_applies() {
    let mut h = bar_over("brown fox");
    type_size(&mut h, "1");
    press_key(&mut h, egui::Key::ArrowDown, egui::Modifiers::NONE);
    press_key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    assert_eq!(format_state(&mut h).get("size").and_then(Value::as_f64), Some(10.5));

    type_size(&mut h, "4");
    let row = h.get_by_label("48").rect().center();
    click_at(&mut h, row);
    assert_eq!(format_state(&mut h).get("size").and_then(Value::as_f64), Some(48.0));
}
