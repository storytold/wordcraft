use super::arrange::group_menu_command;
use super::language::{PROOFING_LANGUAGES, caret_language, language_checks, language_name};
use super::tabs::contextual_tabs;
use crate::WordApp;
use egui::vec2;
use egui_kittest::kittest::{By, NodeT, Queryable};
use serde_json::{Value, json};
use wordcraft_engine::Session;

type Harness = egui_kittest::Harness<'static, WordApp>;

/// An English app window of `size`, settled and ready for clicks through the real frame.
fn app_harness(app: WordApp, size: egui::Vec2) -> Harness {
    app_harness_with(app, size, crate::test_harness::install_spec)
}

/// [`app_harness`] on the runtime that `spec` installs (a memory clipboard).
fn app_harness_with(mut app: WordApp, size: egui::Vec2, spec: impl FnOnce() -> craft::ui::InstallSpec + 'static) -> Harness {
    app.ui.language = "en".into();
    let mut h = crate::test_harness::builder_with(spec).with_size(size).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    // The language menu names languages in their own script; the CI runner has no CJK font.
    crate::test_harness::cjk_stand_in(&h.ctx);
    crate::test_harness::frames(&mut h, 4);
    h
}

/// A document window on `tab`, wide enough that no tab hides groups behind its scroll arrows.
pub(super) fn tab_harness(app: WordApp, tab: &str) -> Harness {
    let mut app = app;
    app.run("ui.tab", json!({"tab": tab})).unwrap();
    app_harness(app, vec2(2560.0, 900.0))
}

/// One active ribbon draw should inspect the owning paragraph's anchor only once, even though
/// the tab strip and Shape Format controls ask for the same box.
#[test]
fn shape_format_pass_reuses_the_active_text_box_anchor() {
    use wordcraft_doc::{Document, Path, Pos, StoryRef, para::OBJ, work::count_text_box_anchor_visits};
    use wordcraft_engine::Selection;

    let mut app = WordApp::new(Session::new(Document::from_text(&("Unrelated\n".repeat(384) + "Anchor"))), Default::default());
    app.run("caret.docEnd", json!({})).unwrap();
    let result = app.run("insert.textBox", json!({"text": "Inside", "width": 170, "height": 75})).unwrap();
    let part: u32 = result["story"].as_u64().unwrap().try_into().unwrap();
    let inside = Pos::new(StoryRef::Part(part), Path::top(0), 0);
    let end = app.session.doc.text_box_anchor(part).unwrap();
    let start = Pos { off: end.off - OBJ.len_utf8(), ..end.clone() };
    let selected = Selection { anchor: start, focus: end };
    let one_lookup = count_text_box_anchor_visits(|| {
        assert!(app.session.doc.text_box_anchor(part).is_some());
    });
    assert!(one_lookup > 384);
    app.ui.language = "en".into();
    app.session.set_selection(Selection::caret(inside.clone()));
    app.run("ui.tab", json!({"tab": "Shape Format"})).unwrap();

    let mut h = crate::test_harness::builder().with_size(vec2(2560.0, 300.0)).build_ui_state(
        |ui, (app, visits): &mut (WordApp, usize)| {
            app.logic(ui.ctx());
            *visits = count_text_box_anchor_visits(|| {
                super::show(app, ui);
            });
        },
        (app, 0),
    );
    // Match the app frame lifecycle for this harness's tuple state.
    let app_frame = |h: &mut egui_kittest::Harness<'_, (WordApp, usize)>| {
        let ctx = h.ctx.clone();
        craft::ui::shell::embed::before_input(&ctx, |out| h.state_mut().0.frame_input(out));
        h.step();
    };
    app_frame(&mut h);
    assert_eq!(h.state().0.ui.tab, "Shape Format");
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Tab, "Shape Format").is_some());
    assert!(h.query_by_label_contains("Rotation").is_some(), "the real Shape Format body drew");
    assert_eq!(h.state().1, one_lookup, "the active ribbon inspected the anchor once");

    let app = &mut h.state_mut().0;
    app.session.set_selection(Selection::caret(Pos { off: 3, ..inside.clone() }));
    assert_eq!(
        count_text_box_anchor_visits(|| {
            assert!(app.ribbon_slot_version().is_some());
        }),
        0,
        "the active tab key uses the revision"
    );
    app.run("ui.tab", json!({"tab": "Home"})).unwrap();
    assert_eq!(
        count_text_box_anchor_visits(|| {
            assert!(app.ribbon_slot_version().is_some());
        }),
        one_lookup,
        "the Home key inspected the anchor once"
    );

    h.state_mut().0.session.set_selection(selected);
    app_frame(&mut h);
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Tab, "Shape Format").is_some(), "selected shapes still expose the tab");
    assert_eq!(h.state().1, 0, "a direct selection needs no anchor search");

    h.state_mut().0.session.set_selection(Selection::caret(Pos::body(0, 0)));
    app_frame(&mut h);
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Tab, "Shape Format").is_none(), "the tab disappears outside the box");

    let app = &mut h.state_mut().0;
    app.session.set_selection(Selection::caret(inside));
    let previous = app.session.document_id();
    app.session.add_document(Document::from_text("Another document"));
    app_frame(&mut h);
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Tab, "Shape Format").is_none(), "switching documents cannot keep the box tab");
    h.state_mut().0.session.switch_document(previous).unwrap();
    app_frame(&mut h);
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Tab, "Shape Format").is_some(), "the original document restores its box tab");
}

/// Inside one open read scope, an edit or another document must not be answered from the anchor
/// the scope read before: the revision and document gate its reuse.
#[test]
fn text_box_anchor_reads_in_one_scope_follow_revision_and_document() {
    use wordcraft_doc::{Document, Path, Pos, StoryRef, work::count_text_box_anchor_visits};
    use wordcraft_engine::Selection;

    let mut app = WordApp::new(Session::new(Document::from_text(&("Unrelated\n".repeat(64) + "Anchor"))), Default::default());
    app.run("caret.docEnd", json!({})).unwrap();
    let part: u32 = app.run("insert.textBox", json!({"text": "Inside"})).unwrap()["story"].as_u64().unwrap().try_into().unwrap();
    let inside = Pos::new(StoryRef::Part(part), Path::top(0), 0);
    let visits = |app: &WordApp| count_text_box_anchor_visits(|| assert!(contextual_tabs(&app.session).contains(&"Shape Format")));

    let _scope = app.session.reuse_text_box_anchors();
    app.session.set_selection(Selection::caret(inside.clone()));
    assert!(visits(&app) > 0, "the first read searches the document");
    assert_eq!(visits(&app), 0, "the same document and revision reuse the read");

    app.session.set_selection(Selection::caret(Pos::body(0, 0)));
    app.run("text.insert", json!({"text": "x"})).unwrap();
    app.session.set_selection(Selection::caret(inside.clone()));
    assert!(visits(&app) > 0, "an edit changes the revision, so the read is made again");
    assert_eq!(visits(&app), 0);

    let first = app.session.document_id();
    app.session.add_document(Document::from_text("Another"));
    app.run("insert.textBox", json!({"text": "Other"})).unwrap();
    assert!(visits(&app) > 0, "another document does not reuse the first one's read");
    app.session.switch_document(first).unwrap();
    app.session.set_selection(Selection::caret(inside));
    assert!(visits(&app) > 0, "coming back does not reuse the other document's read");
}

/// Click the ribbon button named `name` (role Button, exact name first).
fn click_button(h: &mut Harness, name: &str) {
    let node = h
        .query_all(By::new().role(egui::accesskit::Role::Button).label(name))
        .next()
        .or_else(|| h.query_all(By::new().role(egui::accesskit::Role::Button).label_contains(name)).next())
        .unwrap_or_else(|| panic!("a button named {name}"));
    node.click();
    crate::test_harness::frames(h, 3);
}

/// The menu rows (plain, radio or check) whose label contains `label`: the same words also name
/// controls outside the menu, e.g. the status bar's language button.
fn menu_row(label: &str) -> By<'_> {
    use egui::accesskit::Role;
    By::new().predicate(move |n| {
        matches!(n.role(), Role::MenuItem | Role::MenuItemRadio | Role::MenuItemCheckBox) && n.label().is_some_and(|l| l.contains(label))
    })
}

/// Click the menu row or gallery tile named `name`: framework menu rows are not buttons, so no role filter.
fn click_row(h: &mut Harness, name: &str) {
    let node = h
        .query_all(menu_row(name))
        .next()
        .or_else(|| h.query_all(By::new().label(name)).next())
        .or_else(|| h.query_all(By::new().label_contains(name)).next())
        .unwrap_or_else(|| panic!("a row named {name}"));
    node.click();
    crate::test_harness::frames(h, 3);
}

/// #10814: the caption group's one update command rebuilds generated caption lists beyond figures.
#[test]
fn references_ribbon_names_the_generated_list_update() {
    let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Text")), crate::Services::default());
    let mut h = tab_harness(app, "References");
    assert!(
        h.query_all(By::new().role(egui::accesskit::Role::Button).label("Update Generated Lists")).next().is_some(),
        "the Captions ribbon exposes the all-generated-lists command with an accurate label"
    );
    let button_rect = {
        let button = h.get_by_role_and_label(egui::accesskit::Role::Button, "Update Generated Lists");
        let identity = button.accesskit_node().description().map(|s| s.to_string()).unwrap_or_default();
        assert_eq!(identity, "References › Captions\nUpdate Generated Lists");
        button.rect()
    };
    h.event(egui::Event::PointerMoved(button_rect.center()));
    let step_dt = f64::from(h.ctx.input(|i| i.predicted_dt));
    assert!(step_dt > 0.0, "the harness step time must be positive");
    let frames = (craft::ui::contract::tooltip::DELAY / step_dt).ceil() as usize + 3;
    crate::test_harness::frames(&mut h, frames);
    assert!(
        h.query_all(By::new().label_contains("Refreshes generated caption lists for Figures, Tables, and Equations, plus the Bibliography, Index, and Table of Authorities. Heading-based Tables of Contents are updated separately."))
            .next()
            .is_some(),
        "the separate hover tooltip keeps its detail"
    );
}

/// The names of the checked rows and buttons now shown.
fn checked(h: &Harness) -> Vec<String> {
    h.query_all(By::new().predicate(|n| n.toggled() == Some(egui::accesskit::Toggled::True))).filter_map(|n| n.accesskit_node().label()).collect()
}

/// The size of the selected object, in points.
fn object_size(a: &WordApp) -> Option<(f32, f32)> {
    wordcraft_engine::cmd::objects::selected(&a.session).and_then(|(_, o)| o.frame().map(|(w, h, _)| (w, h)))
}

/// #2601: Dropped / In margin send just the position and `keep`, so every selected paragraph keeps
/// its own lines, distance and font; None sends only the position.
#[test]
fn drop_cap_menu_keeps_the_options() {
    use super::insert::drop_cap_payload;
    assert_eq!(drop_cap_payload("dropped"), json!({"position": "dropped", "keep": true}));
    assert_eq!(drop_cap_payload("margin"), json!({"position": "margin", "keep": true}));
    assert_eq!(drop_cap_payload("none"), json!({"position": "none"}), "None takes it all away");
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Once")), crate::Services::default());
    app.run("insert.dropCap", json!({"position": "dropped", "lines": 5, "distance": 7.0, "font": "Liberation Mono"})).unwrap();
    app.run("insert.dropCap", drop_cap_payload("margin")).unwrap();
    let state = wordcraft_engine::cmd::insert::drop_cap_state(&app.session);
    assert_eq!((state.position, state.lines, state.distance, state.font.as_deref()), ("margin", 5, 7.0, Some("Liberation Mono")));
}

/// #10140: drive both releases through the ribbon and command queue before painting in the canvas.
#[test]
fn double_click_on_format_painter_makes_it_sticky() {
    use crate::test_harness::frames;
    use wordcraft_doc::Pos;

    let text = "Source once skip first second";
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text(text)), crate::Services::default());
    app.run("select.text", json!({"text": "Source"})).unwrap();
    app.run("format.bold", json!({})).unwrap();
    app.ui.language = "en".into();
    app.run("ui.tab", json!({"tab": "Home"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(vec2(2560.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    frames(&mut h, 4);
    let button = h.get_by_role_and_label(egui::accesskit::Role::Button, "Format").rect().center();
    let offset = |word| text.find(word).unwrap() + 1;
    let paint = |h: &mut Harness, word| {
        let caret = h.state_mut().session.layout().caret(&Pos::body(0, offset(word))).expect("target caret");
        let at = crate::canvas::page_to_screen(h.state_mut(), caret.page, caret.x, caret.top + caret.height / 2.0).expect("target on screen");
        pointer_click(h, at);
    };
    let bold = |h: &Harness, word| h.state().session.doc.para_at(&Pos::body(0, 0)).unwrap().props_of_char(offset(word)).bold == Some(true);

    pointer_click(&mut h, button);
    assert!(matches!(h.state().session.painter, Some((_, _, false))), "one release arms one use");
    paint(&mut h, "once");
    paint(&mut h, "skip");
    assert!(bold(&h, "once"), "one-use painter applies to the first target");
    assert!(!bold(&h, "skip"), "one-use painter leaves the second target plain");
    assert!(h.state().session.painter.is_none());

    // Let the previous pointer click expire before starting a new two-click run.
    frames(&mut h, 20);
    h.state_mut().run("select.text", json!({"text": "Source"})).unwrap();
    pointer_click(&mut h, button);
    pointer_click(&mut h, button);
    assert!(matches!(h.state().session.painter, Some((_, _, true))), "sticky survives the queue drain");
    paint(&mut h, "first");
    assert!(matches!(h.state().session.painter, Some((_, _, true))));
    paint(&mut h, "second");
    assert!(bold(&h, "first") && bold(&h, "second"), "both sticky applications paint");
    assert!(matches!(h.state().session.painter, Some((_, _, true))));
    h.key_press(egui::Key::Escape);
    frames(&mut h, 3);
    assert!(h.state().session.painter.is_none(), "Escape disarms sticky mode");

    frames(&mut h, 20);
    pointer_click(&mut h, button);
    pointer_click(&mut h, button);
    assert!(matches!(h.state().session.painter, Some((_, _, true))));
    frames(&mut h, 20);
    pointer_click(&mut h, button);
    assert!(h.state().session.painter.is_none(), "a separate click disarms sticky mode");
}

fn pointer_click(h: &mut Harness, at: egui::Pos2) {
    h.event(egui::Event::PointerMoved(at));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE });
        crate::test_harness::frame(h);
    }
    crate::test_harness::frames(h, 2);
}

/// The real ribbon measures a group before placing it. A standalone menu misses that extra pass.
/// Drive the whole frame so sizing cannot erase the rows the pointer moves between (#9995).
#[test]
fn paragraph_tools_highlights_only_the_row_under_the_pointer() {
    fn fills_row(shape: &egui::Shape, row: egui::Rect) -> bool {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().any(|shape| fills_row(shape, row)),
            egui::Shape::Rect(r) => {
                r.fill.a() > 0 && r.rect.contains(row.center()) && row.contains(r.rect.center()) && r.rect.width() > row.width() / 2.0
            }
            _ => false,
        }
    }
    let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("One\nTwo")), crate::Services::default());
    let mut h = tab_harness(app, "Home");
    let button = h.get_by_role_and_label(egui::accesskit::Role::Button, "Paragraph Tools").rect().center();
    pointer_click(&mut h, button);
    let first = h.get(menu_row("Split Lines into Paragraphs")).rect();
    let next = h.get(menu_row("Add Blank Paragraphs Between")).rect();
    for (under, other) in [(first, next), (next, first)] {
        h.event(egui::Event::PointerMoved(under.center()));
        crate::test_harness::frame(&mut h);
        let lit = |row: egui::Rect| h.output().shapes.iter().any(|s| s.clip_rect.contains(row.center()) && fills_row(&s.shape, row));
        assert!(lit(under), "the row under the pointer should be highlighted");
        assert!(!lit(other), "the highlight should move off the other row");
    }
}

#[test]
fn change_case_still_opens_and_dismisses_its_menu() {
    use crate::test_harness::frames;

    let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("hELLO world")), crate::Services::default());
    let mut h = tab_harness(app, "Home");
    h.state_mut().run("select.text", json!({"text": "hELLO world"})).unwrap();
    let button = h.get_by_role_and_label(egui::accesskit::Role::Button, "Change Case").rect().center();
    pointer_click(&mut h, button);
    assert!(h.query_all(menu_row("Sentence case")).next().is_some());
    h.key_press(egui::Key::Escape);
    frames(&mut h, 3);
    assert!(h.query_all(menu_row("Sentence case")).next().is_none());
    pointer_click(&mut h, button);
    click_row(&mut h, "Sentence case.");
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Hello world");
}

/// A 1440 pt window shows the Home tab's Paragraph group whole, not collapsed into one button: its font box and
/// size box are a ribbon's short fields and its buttons sit flat and close.
#[test]
fn home_shows_the_paragraph_group_whole_in_a_1440_point_window() {
    let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Text")), crate::Services::default());
    let h = app_harness(app, vec2(1440.0, 900.0));
    let shown = |name: &str| h.query_all(By::new().label(name)).next().is_some();
    assert!(shown("Bullets"), "the Paragraph group shows its Bullets button");
    assert!(shown("Borders"), "and its Borders button");
}

pub(super) fn png_data() -> String {
    let img = image::RgbaImage::from_fn(20, 10, |x, y| {
        if x > 2 && x < 17 && y > 2 && y < 7 { image::Rgba([200, 30, 30, 255]) } else { image::Rgba([255, 255, 255, 255]) }
    });
    let b = wordcraft_geom::picture::encode_format(&image::DynamicImage::ImageRgba8(img).clone(), image::ImageFormat::Png).unwrap();
    wordcraft_engine::cmd::insert::base64_encode(&b)
}

/// #3917 review: Shape Outline › Weight on a drawing canvas reads the canvas's border, so its
/// weight is checked and a new weight keeps the border's colour instead of turning it black.
#[test]
fn shape_outline_weight_keeps_a_canvas_borders_colour() {
    use super::shape::selected_outline;
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    a.run("insert.canvas", json!({})).unwrap();
    a.run("shape.outline", json!({"color": "1F4E79", "width": 1.5})).unwrap();
    let blue = wordcraft_doc::Rgb::parse("1F4E79");
    assert_eq!(selected_outline(&a.session), blue.map(|c| (c, 1.5)), "the canvas's border");
    let mut h = tab_harness(a, "Shape Format");
    click_button(&mut h, "Shape Outline");
    click_row(&mut h, "Weight");
    assert!(checked(&h).iter().any(|l| l.contains("1.5 pt")), "the border's weight is checked: {:?}", checked(&h));
    click_row(&mut h, "3 pt");
    assert_eq!(selected_outline(&h.state().session), blue.map(|c| (c, 3.0)), "a new weight keeps the border blue");
}

fn select_two_shapes(a: &mut WordApp) {
    a.run("insert.shape", json!({"kind": "rectangle", "width": 80, "height": 40})).unwrap();
    a.run("arrange.bounds", json!({"page": 0, "x": 100, "y": 150})).unwrap();
    a.run("select.collapse", json!({"end": true})).unwrap();
    a.run("insert.shape", json!({"kind": "ellipse", "width": 80, "height": 40})).unwrap();
    a.run("arrange.bounds", json!({"page": 0, "x": 300, "y": 150})).unwrap();
    a.run("select.addObject", json!({"index": 0})).unwrap();
}

/// #4229: with a group selected the Group button stays on, so Ungroup in its menu can be
/// reached; with nothing selected it is off, and with two objects it offers Group.
#[test]
fn the_group_menu_stays_on_for_a_selected_group() {
    let mut a = crate::WordApp::new(Session::new(wordcraft_doc::Document::from_text("one\ntwo\nthree")), crate::Services::default());
    assert!(a.session.why_disabled(group_menu_command(&a)).is_some(), "nothing selected");
    select_two_shapes(&mut a);
    assert_eq!(group_menu_command(&a), "arrange.group");
    assert!(a.session.why_disabled(group_menu_command(&a)).is_none(), "two objects to group");
    let mut h = tab_harness(a, "Layout");
    let group_button_off = |h: &Harness| h.get_by_role_and_label(egui::accesskit::Role::Button, "Group").accesskit_node().is_disabled();
    assert!(!group_button_off(&h), "two objects: the Group button is on");
    h.state_mut().run("arrange.group", json!({})).unwrap();
    crate::test_harness::frames(&mut h, 3);
    let a = h.state();
    assert!(a.session.why_disabled("arrange.group").is_some(), "one group: nothing to group");
    assert_eq!(group_menu_command(a), "arrange.ungroup");
    assert!(a.session.why_disabled(group_menu_command(a)).is_none(), "the menu reaches Ungroup");
    assert!(!group_button_off(&h), "a selected group: the Group button stays on to reach Ungroup");
}

/// #7018: making a group must leave Shape Format available so the same menu can split it again.
#[test]
fn shape_format_groups_and_ungroups_without_switching_tabs() {
    use wordcraft_doc::para::InlineObject;
    use wordcraft_engine::cmd::objects::selected;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("one\ntwo\nthree")), crate::Services::default());
    select_two_shapes(&mut app);
    let mut h = tab_harness(app, "Shape Format");
    click_button(&mut h, "Group options");
    assert!(h.get(menu_row("Ungroup")).accesskit_node().is_disabled());
    click_row(&mut h, "Group");
    let s = &h.state().session;
    assert!(matches!(selected(s), Some((_, InlineObject::Group { children, .. })) if children.len() == 2));
    assert!(contextual_tabs(s).contains(&"Shape Format"));
    assert_eq!(h.state().ui.tab, "Shape Format");
    click_button(&mut h, "Group options");
    assert!(h.get(menu_row("Group")).accesskit_node().is_disabled());
    click_row(&mut h, "Ungroup");
    let s = &h.state().session;
    assert!(matches!(selected(s), Some((_, InlineObject::Shape { .. }))));
    assert!(s.why_disabled("arrange.group").is_none(), "both shapes remain selected");
}

/// #1206: Margins, Orientation, Size and Columns mark the caret section's setting, as Word
/// does. Every value differs from a new document's, so a default can't satisfy it.
#[test]
fn page_setup_menus_mark_the_current_setting() {
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Text")), crate::Services::default());
    app.run("layout.margins", json!({"preset": "narrow"})).unwrap();
    app.run("layout.orientation", json!({"value": "landscape"})).unwrap();
    app.run("layout.size", json!({"name": "A4"})).unwrap();
    app.run("layout.columns", json!({"preset": "right"})).unwrap();
    let mut h = tab_harness(app, "Layout");
    for (button, want) in [("Margins", "Narrow"), ("Orientation", "Landscape"), ("Size", "A4"), ("Columns", "Right")] {
        click_button(&mut h, button);
        let rows = checked(&h);
        let first_words: Vec<&str> = rows.iter().filter_map(|l| l.trim_start_matches('✓').split_whitespace().next()).collect();
        assert_eq!(first_words.iter().filter(|w| **w == want).count(), 1, "{button}: {want} is the checked row: {rows:?}");
        h.key_press(egui::Key::Escape);
        crate::test_harness::frames(&mut h, 3);
    }
}

/// Change List Level › draws a row per level, named "Level 1" to "Level 9" with the caret's
/// level marked; a click moves the paragraph to that level.
#[test]
fn change_list_level_tiles_name_mark_and_set_the_level() {
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("One\nTwo")), crate::Services::default());
    app.run("para.bullets", json!({"kind": "▪"})).unwrap();
    app.run("para.listLevel", json!({"level": 1})).unwrap();
    let mut h = open_level_menu(app);
    let toggled = |h: &Harness, n: usize| h.get(menu_row(&format!("Level {n}"))).accesskit_node().toggled();
    for n in 1..=9 {
        let want = if n == 2 { egui::accesskit::Toggled::True } else { egui::accesskit::Toggled::False };
        assert_eq!(toggled(&h, n), Some(want), "Level {n}");
    }
    click_row(&mut h, "Level 4");
    let level = h.state().session.doc.para_at(&h.state().session.sel.focus).and_then(|p| p.props.numbering).map(|n| n.level);
    assert_eq!(level, Some(3), "the paragraph moved to level 4");
}

/// Open the Bullets drop-down by its arrow, the split button's "Bullets options" node.
fn open_bullets_menu(h: &mut Harness) {
    let arrow = h.query_all(By::new().role(egui::accesskit::Role::Button).label("Bullets options")).next().expect("the Bullets menu arrow");
    arrow.click();
    crate::test_harness::frames(h, 3);
}

/// The Home tab with Change List Level › open on `app`'s list.
fn open_level_menu(app: WordApp) -> Harness {
    let mut h = tab_harness(app, "Home");
    h.ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
    open_bullets_menu(&mut h);
    click_row(&mut h, "Change List Level");
    h
}

/// The grey text lines of the level tiles shown, top tile first.
fn level_bars(h: &Harness) -> Vec<egui::Rect> {
    let (line, accent) = {
        let colors = super::home::tile_colors(&craft::ui::runtime::env::Env::of_root(&h.ctx));
        (colors.page_line, colors.accent)
    };
    // Only inside the level rows: the ribbon draws accent lines of its own.
    let rows: Vec<egui::Rect> = h.query_all(menu_row("Level ")).map(|row| row.rect()).collect();
    let mut bars: Vec<egui::Rect> = h
        .output()
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Rect(r) if (r.fill == line || r.fill == accent) && r.rect.height() < 5.0 && r.rect.width() > 1.0 => Some(r.rect),
            _ => None,
        })
        .filter(|bar| rows.iter().any(|row| row.contains_rect(*bar)))
        .collect();
    bars.sort_by(|a, b| a.top().total_cmp(&b.top()));
    bars
}

/// #2876 review: a click on a level tile in the real menu moves the paragraph and closes the menu,
/// as a Bullet Library tile does; Change List Level is off for a list with no definition.
#[test]
fn change_list_level_tile_click_closes_the_menu() {
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("One")), crate::Services::default());
    app.run("para.bullets", json!({"kind": "•"})).unwrap();
    let mut h = tab_harness(app, "Home");
    h.ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
    open_bullets_menu(&mut h);
    click_row(&mut h, "Change List Level");
    assert!(h.query_by_label("Level 4").is_some(), "the submenu shows its tiles");
    click_row(&mut h, "Level 4");
    let level = h.state().session.doc.para_at(&h.state().session.sel.focus).and_then(|p| p.props.numbering).map(|n| n.level);
    assert_eq!(level, Some(3), "the paragraph moved to level 4");
    assert!(h.query_by_label("Level 4").is_none(), "the menu closed");
    assert!(h.query_all(menu_row("Change List Level")).next().is_none(), "with its parent");
    assert_eq!(h.query_all(By::new().label("Bullet Library")).count(), 0, "and the Bullets menu");
    let ctx = h.ctx.clone();
    assert!(h.state().canvas.focused(&ctx), "the page has the keyboard back");
}

/// #2876 review: the level rows take the menu's keys, as the text rows they replaced did. Escape
/// closes the submenu and leaves the Bullets menu open, a second Escape closes that, and a
/// level's number runs that level.
#[test]
fn change_list_level_rows_take_escape_and_a_typed_level() {
    let open = || {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("One")), crate::Services::default());
        app.run("para.bullets", json!({"kind": "•"})).unwrap();
        let mut h = open_level_menu(app);
        // The keyboard takes over from the pointer that opened the menu.
        h.event(egui::Event::PointerGone);
        crate::test_harness::frames(&mut h, 2);
        h
    };
    let level = |h: &Harness| h.state().session.doc.para_at(&h.state().session.sel.focus).and_then(|p| p.props.numbering).map(|n| n.level);
    let level_rows = |h: &Harness| h.query_all(By::new().label_contains("Level 4")).count();
    let bullets_menu = |h: &Harness| h.query_all(By::new().label("Bullet Library")).count();
    let mut h = open();
    assert_eq!(level_rows(&h), 1, "the submenu is open");
    h.key_press(egui::Key::Escape);
    crate::test_harness::frames(&mut h, 5);
    assert_eq!(level_rows(&h), 0, "Escape closes the submenu");
    assert!(bullets_menu(&h) > 0, "and leaves the Bullets menu open");
    h.key_press(egui::Key::Escape);
    crate::test_harness::frames(&mut h, 5);
    assert_eq!(bullets_menu(&h), 0, "a second Escape closes the Bullets menu");
    // A typed 4 runs Level 4: the key press and its text, as a keyboard sends them.
    let mut h = open();
    let press = egui::Event::Key { key: egui::Key::Num4, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
    h.input_mut().events.extend([press, egui::Event::Text("4".into())]);
    crate::test_harness::frames(&mut h, 5);
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "One", "the digit isn't typed into the document");
    assert_eq!(level(&h), Some(3), "typing 4 moved the paragraph to level 4");
    assert_eq!(level_rows(&h), 0, "and closed the menu");
}

/// #2876 review: in the built-in legal list the deepest levels' long numbers still leave their
/// text line room, and level 9's line doesn't step back left of level 8's.
#[test]
fn legal_list_tiles_keep_a_text_line_and_step_in() {
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("One")), crate::Services::default());
    app.run("para.multilevel", json!({"kind": "legal"})).unwrap();
    let h = open_level_menu(app);
    let bars = level_bars(&h);
    assert_eq!(bars.len(), 9, "every level keeps its text line: {bars:?}");
    for bar in &bars {
        assert!(bar.width() >= 4.0, "a line with room to read as one: {bar:?}");
    }
    for pair in bars.windows(2) {
        assert!(pair[1].left() >= pair[0].left(), "a deeper level never steps back left: {bars:?}");
    }
}

/// #2876 review: a paragraph whose list has no definition gets no Change List Level to open.
#[test]
fn change_list_level_is_off_without_a_list_definition() {
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("One")), crate::Services::default());
    app.run("para.bullets", json!({"kind": "•"})).unwrap();
    let doc_numbering = std::sync::Arc::make_mut(&mut app.session.doc.numbering);
    doc_numbering.abstracts.clear();
    doc_numbering.nums.iter_mut().for_each(|n| n.level_overrides.clear());
    let mut h = tab_harness(app, "Home");
    open_bullets_menu(&mut h);
    let row = h.query_all(menu_row("Change List Level")).next().expect("the row is listed");
    assert!(row.accesskit_node().is_disabled(), "nothing to move to");
}

/// #2876 review: a list that defines fewer than nine levels (a file's can) gets a tile per level
/// it defines, not one for a level whose paragraphs would have no label.
#[test]
fn change_list_level_shows_only_the_levels_the_list_defines() {
    use egui_kittest::kittest::Queryable;
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("One")), crate::Services::default());
    app.run("para.numbering", json!({})).unwrap();
    std::sync::Arc::make_mut(&mut app.session.doc.numbering).abstracts.iter_mut().for_each(|a| a.levels.truncate(2));
    let mut h = egui_kittest::Harness::builder().with_size(vec2(260.0, 400.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let _ = super::home::list_level_tiles(ui, app);
        },
        app,
    );
    h.run_steps(2);
    for n in 1..=2 {
        assert!(h.query_by_label(&format!("Level {n}")).is_some(), "Level {n} has a tile");
    }
    for n in 3..=9 {
        assert!(h.query_by_label(&format!("Level {n}")).is_none(), "Level {n} isn't defined, so it has no tile");
    }
}

/// #2876 review: a legal list's deepest label ("1.1.1.1.1.1.1.1.1.") gets the room it needs,
/// inside its tile, wherever its level puts it.
#[test]
fn level_tile_labels_get_room_for_every_number() {
    use wordcraft_doc::Align;
    let tile = egui::Rect::from_min_size(egui::pos2(3.0, 3.0), vec2(194.0, 22.0));
    let legal = "1.1.1.1.1.1.1.1.1.";
    for (align, x) in [(Align::Left, 9.0), (Align::Left, 160.0), (Align::Center, 190.0), (Align::Right, 20.0)] {
        let r = super::home::label_rect(legal, align, x, tile);
        assert!(r.width() >= legal.len() as f32 * 7.5, "{align:?} at {x}: room for every number");
        assert!(r.left() > tile.left() && r.right() < tile.right(), "{align:?} at {x}: inside the tile");
    }
    let bullet = super::home::label_rect("•", Align::Left, 9.0, tile);
    assert_eq!(bullet.left(), 9.0, "a bullet starts at its aligned-at position");
    assert_eq!(bullet.width(), bullet.height(), "and a one-character label's box is as wide as the glyph is tall");
}

/// #2876 review: a level with no label (a "none" level with no text) draws its text line from
/// its own text indent, so each level still starts further in than the one above.
#[test]
fn level_tiles_without_a_label_start_the_text_at_its_indent() {
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("One")), crate::Services::default());
    app.run("para.numbering", json!({})).unwrap();
    for a in &mut std::sync::Arc::make_mut(&mut app.session.doc.numbering).abstracts {
        for l in &mut a.levels {
            (l.format, l.text) = (wordcraft_doc::section::NumFormat::None, String::new());
        }
    }
    let h = open_level_menu(app);
    let bars = level_bars(&h);
    assert_eq!(bars.len(), 9, "a text line per level");
    for (k, pair) in bars.windows(2).enumerate() {
        assert!(pair[1].left() > pair[0].left(), "Level {} starts further in than Level {}: {bars:?}", k + 2, k + 1);
    }
}

/// The Language menu's built-in short list, as `language_checks` takes it.
fn short() -> Vec<(String, String)> {
    PROOFING_LANGUAGES.iter().map(|(t, n)| ((*t).to_string(), (*n).to_string())).collect()
}

/// Check marks with only `tag` checked.
fn listed_only(tag: &str) -> Vec<bool> {
    PROOFING_LANGUAGES.iter().map(|(t, _)| *t == tag).collect()
}

/// CP4.3: the menu's check marks are worked out one way (the tag, or the same proofing language
/// named alike), not by a case per language: a bare or ISO 639-2 tag checks its language, and a
/// region WordCraft proofs like another (New Zealand like the UK) doesn't check that one.
#[test]
fn language_menu_checks_by_tag_or_proofing_language() {
    for (current, tag) in [
        ("pl", "pl-PL"),
        ("pt", "pt-BR"),
        ("it", "it-IT"),
        ("hr", "hr-HR"),
        ("tr", "tr-TR"),
        ("ces", "cs-CZ"),
        ("in", "id-ID"),
        ("es", "es-ES"),
        ("en", "en-US"),
        ("RU-ru", "ru-RU"),
    ] {
        let c = language_checks(current, &short());
        assert_eq!((c.extra, c.listed), (None, listed_only(tag)), "{current}");
    }
    let c = language_checks("en-NZ", &short());
    assert_eq!(c.extra.as_deref(), Some("English (New Zealand)"));
    assert!(!c.listed.contains(&true), "English (New Zealand) doesn't check English (United Kingdom)");
    // A pack language in the list (once installed) is checked for its bare tag too.
    let mut entries = short();
    entries.push(("bg-BG".into(), "Bulgarian".into()));
    let c = language_checks("bg", &entries);
    assert_eq!((c.extra, c.listed.last().copied()), (None, Some(true)));
    // CP4.3 review: a bare pack-language tag checks the regioned row of the same pack, however
    // the packs are known (`nl` and `nl-NL` are both the `nl` pack's), and shows no second Dutch.
    entries.push(("nl-NL".into(), "Dutch".into()));
    for current in ["nl", "NL-nl"] {
        let c = language_checks(current, &entries);
        assert_eq!((c.extra, c.listed.last().copied()), (None, Some(true)), "{current}");
    }
    let c = language_checks("nl-BE", &entries);
    assert_eq!((c.extra.as_deref(), c.listed.last().copied()), (Some("Dutch (Belgium)"), Some(false)));
    assert!(super::language::same_language("sv", "sv-SE") && !super::language::same_language("sv-FI", "sv-SE"));
    // Nothing set (mixed selection): nothing checked, nothing above.
    let c = language_checks("", &entries);
    assert_eq!((c.extra, c.listed.contains(&true)), (None, false));
}

/// CP4.3 review: rows are matched by tag, never by the name shown. Serbian in Latin and in
/// Cyrillic letters of Bosnia show under the same name but are two languages, so neither checks
/// the other's row; a name that is translated or different doesn't matter to the match.
#[test]
fn rows_are_matched_by_tag_not_by_display_name() {
    use super::language::same_language;
    assert_eq!(language_name(Some("sr-Latn-BA")), language_name(Some("sr-Cyrl-BA")), "same display name");
    assert!(!same_language("sr-Latn-BA", "sr-Cyrl-BA"));
    let entries = vec![("sr-Latn-BA".to_string(), "Serbian".to_string()), ("sr-Cyrl-BA".to_string(), "Serbian".to_string())];
    assert_eq!(language_checks("sr-Cyrl-BA", &entries).listed, [false, true]);
    // A variant on an otherwise equal tag is the row without it, unless a pack or the lists name
    // the variant (Valencian is not Catalan); a language WordCraft has nothing for keeps its regions apart.
    assert!(same_language("de-DE-1996", "de-DE") && same_language("de-DE", "de-DE-1996"));
    assert!(!same_language("ca-ES-valencia", "ca-ES"));
    assert!(!same_language("xx", "xx-AA"), "xx vs xx-AA");
    assert!(same_language("xx-AA", "XX_aa"), "xx-AA vs XX_aa");
    assert_eq!(language_checks("de-DE-1996", &[("de-DE".to_string(), "German (Germany)".to_string())]).listed, [true]);
    // Two unknown languages never merge, though neither has a name but its tag.
    assert!(!same_language("xx", "yy") && !same_language("xx-AA", "yy-AA"));
    // The row's name can be anything (translated): the tag decides.
    let renamed = vec![("pl-PL".to_string(), "Polski".to_string())];
    assert_eq!(language_checks("pl", &renamed).listed, [true]);
    assert_eq!(language_checks("PL_pl", &renamed).listed, [true]);
    assert_eq!(language_checks("pt", &[("pt-PT".to_string(), "Portuguese (Brazil)".to_string())]).listed, [false]);
}

/// CP4.3 review: a name built from a language and a region (`Swedish (Finland)`) has no catalog row
/// of its own, so the language, the region and the `{language} ({region})` template are looked up
/// separately and joined. English stays as `language_name` builds it.
#[test]
fn a_language_and_region_name_is_translated_in_parts() {
    use super::language::display_name_with;
    let fake = |s: &str| -> String {
        match s {
            "Swedish" => "X".into(),
            "Finland" => "Y".into(),
            "{language} ({region})" => "{language} \u{2013} {region}".into(),
            other => other.to_string(),
        }
    };
    assert_eq!(display_name_with(Some("sv-FI"), &fake), "X \u{2013} Y");
    // A whole name is looked up as it is; the template isn't used for it.
    assert_eq!(display_name_with(Some("sv-SE"), &fake), "X");
    // Without a catalogue (English) the name is byte-identical to the English name.
    for tag in ["sv-FI", "es-CU", "fr-CA", "de-CH", "pt-AO", "en-SG", "sr-Latn-BA", "pl-PL", "nl", "xx-YY", "xx", "ca-valencia"] {
        assert_eq!(super::language::display_name(Some(tag)), language_name(Some(tag)), "{tag}");
    }
    assert_eq!(language_name(Some("sv-FI")), "Swedish (Finland)");
    // Matching never uses a translated name: Finnish Swedish and Swedish of Sweden stay two rows.
    assert!(!super::language::same_language("sv-FI", "sv-SE"));
}

/// #860 review: a tag the language list doesn't have shows by language and region, not as
/// the tag; Portuguese (Angola) isn't Brazil's, and no name shows twice in the menu.
#[test]
fn other_regions_show_by_name_once() {
    assert_eq!(language_name(Some("fr-CA")), "French (Canada)");
    assert_eq!(language_name(Some("en-AU")), "English (Australia)");
    assert_eq!(language_name(Some("de_AT")), "German (Austria)");
    assert_eq!(language_name(Some("pt-AO")), "Portuguese (Angola)");
    assert_eq!(language_name(Some("sr-Latn-BA")), "Serbian (Bosnia and Herzegovina)");
    assert_eq!(language_name(Some("en-ZZ")), "English (ZZ)");
    assert_eq!(language_name(Some("xx-YY")), "xx-YY");
    for tag in ["fr-CA", "pt-AO", "en-SG"] {
        let c = language_checks(tag, &short());
        let name = c.extra.expect("shown above the list");
        assert!(!PROOFING_LANGUAGES.iter().any(|(_, n)| *n == name), "{name} is listed once");
        assert!(!c.listed.contains(&true), "{tag}: nothing in the list checked");
    }
    // A tag named like a list entry checks that entry instead of showing it again.
    let c = language_checks("PT-br-x-test", &short());
    assert_eq!(c.extra, None);
    assert_eq!(c.listed, listed_only("pt-BR"));
}

/// Aliases (ISO 639-2 codes, bare languages, other case) name and check the same row as the
/// listed tag, and checking marks only that row; a region the list lacks shows above it.
#[test]
fn language_names_resolve_aliases_and_tags() {
    for (canonical, aliases) in [
        ("id-ID", &["id", "ID-id", "ind", "in"][..]),
        ("cs-CZ", &["cs", "ces", "CZE"][..]),
        ("pt-BR", &["pt"][..]),
        ("tr-TR", &["tr"][..]),
        ("es-ES", &["es", "ES-es"][..]),
    ] {
        assert!(PROOFING_LANGUAGES.iter().any(|(t, _)| *t == canonical), "{canonical} is in the list");
        for alias in aliases {
            assert_eq!(language_name(Some(alias)), language_name(Some(canonical)), "{alias} names {canonical}");
            let c = language_checks(alias, &short());
            assert_eq!((c.extra, c.listed), (None, listed_only(canonical)), "{alias} checks only {canonical}");
        }
    }
    // Every listed tag, in lower case, checks its own row and no other.
    for (tag, _) in PROOFING_LANGUAGES {
        let c = language_checks(&tag.to_ascii_lowercase(), &short());
        assert_eq!((c.extra, c.listed), (None, listed_only(tag)), "{tag}");
    }
    // A Spanish of another country is shown above the list and checks no row.
    let c = language_checks("es-AR", &short());
    assert!(c.extra.is_some() && !c.listed.contains(&true));
}

/// #1110: the strip's drawn buttons have names for screen readers: Share, and the "»" that
/// holds the tabs that don't fit ("More tabs", not a glyph).
#[test]
fn the_tab_strip_buttons_have_names() {
    let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Text")), crate::Services::default());
    let mut h = app_harness(app, vec2(760.0, 700.0));
    h.get_by_role_and_label(egui::accesskit::Role::Button, tl!("Share"));
    let more = h.get_by_role_and_label(egui::accesskit::Role::Button, tl!("More tabs"));
    more.click();
    crate::test_harness::frames(&mut h, 2);
    // The menu lists a tab that didn't fit (View is among the last on a narrow strip).
    assert!(h.query(By::new().role(egui::accesskit::Role::MenuItem).label(tl!("View"))).is_some(), "the » menu lists the tabs left out");
}

/// Each contextual tab shows on the tab strip while its object is selected and leaves with the
/// selection.
#[test]
fn contextual_tabs_follow_the_selection() {
    let cases: [(&str, Vec<(&str, Value)>); 4] = [
        ("Picture Format", vec![("insert.picture", json!({"data": png_data()}))]),
        ("Shape Format", vec![("insert.shape", json!({"kind": "rectangle"}))]),
        ("SmartArt Design", vec![("insert.smartArt", json!({"layout": "cycle"}))]),
        ("Chart Design", vec![("insert.chart", json!({"type": "doughnut"}))]),
    ];
    for (tab, setup) in cases {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
        assert!(!contextual_tabs(&app.session).contains(&tab), "{tab}: none before the selection");
        for (command, params) in setup {
            app.run(command, params).unwrap();
        }
        assert!(contextual_tabs(&app.session).contains(&tab), "{tab}: offered with its object");
        app.run("ui.tab", json!({"tab": tab})).unwrap();
        let mut h = app_harness(app, vec2(1440.0, 900.0));
        let name = crate::i18n::tr(crate::i18n::Lang::EN, tab);
        let on_strip = |h: &Harness| h.query(By::new().role(egui::accesskit::Role::Tab).label(name)).is_some();
        assert!(on_strip(&h), "{tab} is on the strip");
        h.state_mut().run("select.collapse", json!({"end": true})).unwrap();
        h.state_mut().run("text.insert", json!({"text": "x"})).unwrap();
        // The tab leaves through its presence; step until it has gone, within a bound.
        for _ in 0..300 {
            if !on_strip(&h) {
                break;
            }
            h.step();
        }
        assert!(!contextual_tabs(&h.state().session).contains(&tab), "{tab}: gone with the selection");
        assert!(!on_strip(&h), "{tab} left the strip");
    }
}

/// #7974: SmartArt Design keeps its Layouts gallery to one strip, as tall as the other groups, and the Size
/// fields show their H: and W: labels.
#[test]
fn smart_art_design_layouts_are_one_strip_and_size_is_labelled() {
    use egui::accesskit::Role;
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    a.run("insert.smartArt", json!({"layout": "cycle"})).unwrap();
    let h = tab_harness(a, "SmartArt Design");
    let height = |name: &str| h.get_by_role_and_label(Role::Group, name).rect().height();
    assert!(height("Layouts") <= height("Create Graphic") * 1.2, "Layouts: {} vs {}", height("Layouts"), height("Create Graphic"));
    for side in ["H:", "W:"] {
        let roles: Vec<Role> = h.query_all(By::new().label(side)).map(|n| n.accesskit_node().role()).collect();
        assert_eq!(roles, [Role::SpinButton], "{side} names its field once");
    }
}

/// No group's content runs into its label: View › Show stacked four check boxes in a column
/// made for three, so "Hide White Space" was drawn under "Show". Every tab, every language: each
/// control lies inside its group's access node.
#[test]
fn ribbon_groups_fit_above_their_labels() {
    fn rects(node: &egui_kittest::Node<'_>, out: &mut Vec<egui::Rect>) {
        for child in node.children() {
            // The framework's parts (a split button's arrow, a field's adornments) can be nodes with no
            // bounds of their own; they have no place to lie outside of, so only their children count.
            if child.accesskit_node().raw_bounds().is_some() {
                out.push(child.rect());
            }
            rects(&child, out);
        }
    }
    let app = WordApp::new(Session::new(wordcraft_engine::sample::sample_document()), crate::Services::default());
    let mut h = crate::test_harness::builder().with_size(vec2(2560.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    // The ribbon names languages in their own script; a CI runner has no CJK font.
    crate::test_harness::cjk_stand_in(&h.ctx);
    let mut outside = Vec::new();
    // Menu and popup bodies the framework measures in a hidden layer below the window carry access nodes under the
    // app's groups; they are never drawn, so they cannot run into a label. Only what lies on screen is checked.
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(2560.0, 900.0));
    for lang in crate::i18n::Lang::all() {
        let missing_script = match lang.code() {
            "ar" => crate::test_harness::skip_without_embedded_script("ribbon::tests::ribbon_groups_fit_above_their_labels (ar)", "Arab"),
            "hi" => crate::test_harness::skip_without_embedded_script("ribbon::tests::ribbon_groups_fit_above_their_labels (hi)", "Deva"),
            "gu" => crate::test_harness::skip_without_embedded_script("ribbon::tests::ribbon_groups_fit_above_their_labels (gu)", "Gujr"),
            "bn" => crate::test_harness::skip_without_embedded_script("ribbon::tests::ribbon_groups_fit_above_their_labels (bn)", "Beng"),
            "mr" => crate::test_harness::skip_without_embedded_script("ribbon::tests::ribbon_groups_fit_above_their_labels (mr)", "Deva"),
            "te" => crate::test_harness::skip_without_embedded_script("ribbon::tests::ribbon_groups_fit_above_their_labels (te)", "Telu"),
            "ml" => crate::test_harness::skip_without_embedded_script("ribbon::tests::ribbon_groups_fit_above_their_labels (ml)", "Mlym"),
            "or" => crate::test_harness::skip_without_embedded_script("ribbon::tests::ribbon_groups_fit_above_their_labels (or)", "Orya"),
            _ => false,
        };
        if missing_script {
            continue;
        }
        h.state_mut().run("ui.language", json!({"value": lang.code()})).unwrap();
        for tab in super::TABS.iter().filter(|t| **t != "File") {
            h.state_mut().run("ui.tab", json!({"tab": tab})).unwrap();
            crate::test_harness::frames(&mut h, 3);
            // The ribbon's groups: every labelled container is a group node (the document, its page text, the task
            // pane area), and those below the ribbon are not what this checks.
            let ribbon_bottom = h.state().canvas.canvas_rect().map_or(f32::INFINITY, |c| c.top());
            let groups = h
                .query_all(By::new().role(egui::accesskit::Role::Group))
                .filter(|g| g.accesskit_node().raw_bounds().is_some() && g.rect().bottom() <= ribbon_bottom + 1.0);
            for group in groups {
                let frame = group.rect();
                let mut inner = Vec::new();
                rects(&group, &mut inner);
                for r in inner.into_iter().filter(|r| r.width() > 0.0 && r.height() > 0.0 && screen.contains_rect(*r)) {
                    if !frame.contains_rect(r) {
                        outside.push(format!("{} {tab} › {:?}: {r:?} outside {frame:?}", lang.code(), group.accesskit_node().label()));
                    }
                }
            }
        }
    }
    outside.sort();
    outside.dedup();
    assert!(outside.is_empty(), "controls outside their group: {outside:#?}");
}

/// #860: Review › Language (and the status bar) reach every proofing language, not just the
/// short list: Set Proofing Language… opens the Language dialog (French, Set As Default),
/// Language Preferences… opens Options › Language, and French text shows by name, checked.
#[test]
fn language_menu_reaches_every_language() {
    if crate::i18n::Lang::all().any(|l| l.code() == "ar")
        && crate::test_harness::skip_without_embedded_script("ribbon::tests::language_menu_reaches_every_language", "Arab")
    {
        return;
    }
    let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Bonjour")), crate::Services::default());
    let mut h = tab_harness(app, "Review");
    click_button(&mut h, "Language");
    fn item(label: &str) -> By<'_> {
        menu_row(label)
    }
    let french = language_name(Some("fr-FR"));
    assert!(h.query(item(french.as_str())).is_none(), "the short list only, on an English document");
    assert!(!h.get(item("Set Proofing Language…")).accesskit_node().is_disabled(), "never greyed out on a fresh document");
    assert!(!h.get(item("English (United States)")).accesskit_node().is_disabled());
    click_row(&mut h, "Set Proofing Language…");
    let open = h.state().dialog_host.open_dialogs();
    assert_eq!(open.first().and_then(|d| d.key.as_deref()), Some("language"), "the Language dialog opened");
    let ctx = h.ctx.clone();
    for d in open {
        h.state_mut().dialog_host.cancel_by_id(&ctx, d.id);
    }
    crate::test_harness::frames(&mut h, 3);
    // French for the whole document: the menu and the status bar name it.
    h.state_mut().run("review.language", json!({"lang": "fr-FR", "default": true})).unwrap();
    crate::test_harness::frames(&mut h, 3);
    assert_eq!(caret_language(h.state()), french);
    click_button(&mut h, "Language");
    assert!(h.query(item(french.as_str())).is_some(), "the current language is listed (only while it is the current one)");
    click_row(&mut h, "Language Preferences…");
    assert!(h.state().ui.backstage, "File › Options opened");
    assert_eq!(h.state().ui.options_pane, "language");
}

/// #1281: every short-list entry (the four Englishes, Indonesian…) is picked in the menu:
/// clicking it sets the selection's proofing language, and the entry is then the checked one.
#[test]
fn every_proofing_language_is_picked_from_the_language_menu() {
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Colour")), crate::Services::default());
    app.run("select.all", json!({})).unwrap();
    let mut h = tab_harness(app, "Review");
    for (tag, name) in PROOFING_LANGUAGES {
        click_button(&mut h, "Language");
        click_row(&mut h, name);
        let st = h.state_mut().session.run("format.state", &json!({})).unwrap();
        assert_eq!(st.get("lang").and_then(Value::as_str), Some(tag), "{name}");
        click_button(&mut h, "Language");
        for (_, other) in PROOFING_LANGUAGES {
            let ticked = h.get(menu_row(other)).accesskit_node().toggled();
            assert_eq!(ticked == Some(egui::accesskit::Toggled::True), other == name, "{name}: {other} ticked {ticked:?}");
        }
        h.key_press(egui::Key::Escape);
        crate::test_harness::frames(&mut h, 3);
    }
}

#[test]
fn picture_format_offers_multi_picture_commands_for_a_shape_first_selection() {
    use egui::accesskit::Role;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    app.run("insert.picture", json!({"data": png_data()})).unwrap();
    app.run("caret.docEnd", json!({})).unwrap();
    app.run("insert.shape", json!({"kind": "rectangle"})).unwrap();
    app.run("caret.docStart", json!({})).unwrap();
    app.run("select.addObject", json!({"index": 1})).unwrap();
    assert!(!contextual_tabs(&app.session).contains(&"Picture Format"));
    app.run("select.addObject", json!({"index": 0})).unwrap();
    let tabs = contextual_tabs(&app.session);
    assert!(tabs.contains(&"Picture Format") && tabs.contains(&"Shape Format"));
    let mut h = tab_harness(app, "Picture Format");
    let border = h.get_by_role_and_label(Role::Button, "Border");
    assert!(!border.accesskit_node().is_disabled());
    assert!(h.query_by_role_and_label(Role::Button, "Change").is_none());
    assert!(h.query_by_label("Crop").is_none());
    h.get_by_role_and_label(Role::Button, "Border").click();
    crate::test_harness::frames(&mut h, 2);
    assert!(h.query_by_label("Thin").is_some(), "the Picture Border menu can be opened");
}

#[test]
fn picture_format_offers_border_for_a_shape_first_text_range() {
    use egui::accesskit::Role;
    use wordcraft_doc::Pos;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Lead ")), crate::Services::default());
    app.run("caret.docEnd", json!({})).unwrap();
    app.run("insert.shape", json!({"kind": "rectangle"})).unwrap();
    app.run("caret.docEnd", json!({})).unwrap();
    app.run("insert.picture", json!({"data": png_data()})).unwrap();
    app.run("caret.docEnd", json!({})).unwrap();
    app.run("text.insert", json!({"text": " tail"})).unwrap();
    let focus = app.session.doc.end_of(wordcraft_doc::StoryRef::Body);
    app.run("select.range", json!({"anchor": Pos::body(0, 0), "focus": focus})).unwrap();

    assert!(app.session.also_selected.is_empty());
    let tabs = contextual_tabs(&app.session);
    assert!(tabs.contains(&"Picture Format") && tabs.contains(&"Shape Format"));
    let mut h = tab_harness(app, "Picture Format");
    assert!(!h.get_by_role_and_label(Role::Button, "Border").accesskit_node().is_disabled());
    assert!(h.query_by_role_and_label(Role::Button, "Change").is_none());
    assert!(h.query_by_label("Crop").is_none());
    h.get_by_role_and_label(Role::Button, "Border").click();
    crate::test_harness::frames(&mut h, 2);
    assert!(h.query_by_label("Thin").is_some(), "the Picture Border menu can be opened");
}

/// #2573, #1901: Picture Format › Size's width shows the interface unit and takes a size typed
/// in pixels, keeping the picture's proportions, as one undo step; Esc throws a typed size away
/// with no undo step.
#[test]
fn picture_width_typed_in_pixels_keeps_the_proportions() {
    use egui::accesskit::Role;
    let mut a = crate::WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    a.run("file.options", json!({"units": "centimeters"})).unwrap();
    a.run("insert.picture", json!({"data": png_data()})).unwrap();
    assert_eq!(object_size(&a), Some((15.0, 7.5)), "20×10 px at 96 ppi");
    let mut h = tab_harness(a, "Picture Format");
    let undo = h.state().session.undo_depth();
    // The unit is the field's own adornment, so it shows in the number: 15 pt is 0.53 cm.
    let shown = h.get_by_role_and_label(Role::SpinButton, "W:").accesskit_node().numeric_value().unwrap_or(f64::NAN);
    assert!((shown - 15.0 * 2.54 / 72.0).abs() < 0.01, "the interface unit: {shown:?}");
    h.get_by_role_and_label(Role::SpinButton, "W:").click();
    crate::test_harness::frames(&mut h, 2);
    h.get_by_role_and_label(Role::SpinButton, "W:").type_text("300 px");
    crate::test_harness::frames(&mut h, 2);
    h.key_press(egui::Key::Enter);
    crate::test_harness::frames(&mut h, 3);
    let (w, ht) = object_size(h.state()).unwrap();
    assert!((w - 225.0).abs() < 0.01 && (ht - 112.5).abs() < 0.01, "300 px = 225 pt, the height follows: {w}×{ht}");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(object_size(h.state()), Some((15.0, 7.5)), "one undo step");
    // Esc throws a typed size away.
    let undo_before = h.state().session.undo_depth();
    h.get_by_role_and_label(Role::SpinButton, "W:").click();
    crate::test_harness::frames(&mut h, 2);
    h.get_by_role_and_label(Role::SpinButton, "W:").type_text("500 px");
    h.key_press(egui::Key::Escape);
    crate::test_harness::frames(&mut h, 3);
    assert_eq!(object_size(h.state()), Some((15.0, 7.5)), "Esc cancels the typing");
    assert_eq!(h.state().session.undo_depth(), undo_before, "and leaves no undo step");
    assert!(undo_before <= undo + 1);
}

/// #4196: Shape Format › Size shows the interface unit, in every unit, and takes a size typed in
/// any unit once typed (Enter, Tab), each side on its own, as one undo step; Esc throws it away.
/// A field focused and left without typing changes nothing, in Picture Format too, where the
/// size it shows is rounded.
#[test]
fn shape_size_fields_use_the_interface_unit() {
    use egui::accesskit::Role;
    let harness = |units: &str, picture: Option<&str>, wh: Option<(f32, f32)>| {
        let mut a = crate::WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
        a.run("file.options", json!({"units": units})).unwrap();
        if let Some(data) = picture {
            a.run("insert.picture", json!({"data": data})).unwrap();
        } else {
            a.run("insert.shape", json!({"kind": "rectangle"})).unwrap();
        }
        if let Some((w, h)) = wh {
            a.run("picture.size", json!({"width": w, "height": h, "lockAspect": false})).unwrap();
        }
        tab_harness(a, if picture.is_some() { "Picture Format" } else { "Shape Format" })
    };
    // The unit is the field's own adornment (drawn after the number, not part of its text), so it
    // shows in the number the field holds: the size in points scaled to the interface unit.
    for (units, per_pt) in
        [("centimeters", 2.54 / 72.0), ("inches", 1.0 / 72.0), ("millimeters", 25.4 / 72.0), ("points", 1.0), ("picas", 1.0 / 12.0)]
    {
        let h = harness(units, None, None);
        let (w, ht) = object_size(h.state()).unwrap();
        for (side, pt) in [("W:", w), ("H:", ht)] {
            let shown = h.get_by_role_and_label(Role::SpinButton, side).accesskit_node().numeric_value().unwrap_or(f64::NAN);
            let want = f64::from(pt) * per_pt;
            assert!((shown - want).abs() <= want * 0.01 + 0.005, "{units}, {side} {shown:?}, want about {want}");
        }
    }
    // Sizes the fields show rounded: 100×50 pt is 1.39"×0.69", a 3000×1 pt line's height
    // shows 0.01" (below the fields' 1 pt), a 20×10 px picture is 0.21"×0.1".
    for units in ["inches", "centimeters", "picas"] {
        for (picture, wh) in [(false, Some((100.0, 50.0))), (false, Some((3000.0, 1.0))), (true, None)] {
            let mut h = harness(units, picture.then(png_data).as_deref(), wh);
            let (before, undo) = (object_size(h.state()), h.state().session.undo_depth());
            assert!(wh.is_none() || before == wh, "showing the tab changes nothing: {before:?}");
            for (side, key) in [("W:", egui::Key::Enter), ("H:", egui::Key::Tab)] {
                h.get_by_role_and_label(Role::SpinButton, side).click();
                crate::test_harness::frames(&mut h, 2);
                h.key_press(key);
                crate::test_harness::frames(&mut h, 3);
            }
            let after = (object_size(h.state()), h.state().session.undo_depth());
            assert_eq!(after, (before, undo), "{units}, picture {picture}, {wh:?}: left without typing");
        }
    }
    let mut h = harness("centimeters", None, None);
    let (w0, h0) = object_size(h.state()).unwrap();
    let undo = h.state().session.undo_depth();
    for (side, typed, key, want) in [("W:", "3 cm", egui::Key::Enter, (85.04, h0)), ("H:", "300 px", egui::Key::Tab, (85.04, 225.0))] {
        h.get_by_role_and_label(Role::SpinButton, side).click();
        crate::test_harness::frames(&mut h, 2);
        h.get_by_role_and_label(Role::SpinButton, side).type_text(typed);
        crate::test_harness::frames(&mut h, 2);
        h.key_press(key);
        crate::test_harness::frames(&mut h, 3);
        let (w, ht) = object_size(h.state()).unwrap();
        assert!((w - want.0).abs() < 0.01 && (ht - want.1).abs() < 0.01, "{side} {typed}: {w}×{ht}, want {want:?}");
    }
    assert_eq!(h.state().session.undo_depth(), undo + 2, "one undo step a side");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(object_size(h.state()), Some((w0, h0)));
    crate::test_harness::frames(&mut h, 2);
    h.get_by_role_and_label(Role::SpinButton, "W:").click();
    crate::test_harness::frames(&mut h, 2);
    h.get_by_role_and_label(Role::SpinButton, "W:").type_text("10 cm");
    h.key_press(egui::Key::Escape);
    crate::test_harness::frames(&mut h, 3);
    assert_eq!(object_size(h.state()), Some((w0, h0)), "Esc cancels the typing");
    // A size typed at the range's bound applies although the field shows that bound: a 1×1 px
    // picture (0.75 pt, below the fields' 1 pt) typed to 1 pt.
    let img = image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 0, 255]));
    let png = wordcraft_geom::picture::encode_format(&image::DynamicImage::from(img.clone()), image::ImageFormat::Png).unwrap();
    let mut h = harness("points", Some(&wordcraft_engine::cmd::insert::base64_encode(&png)), None);
    assert_eq!(object_size(h.state()), Some((0.75, 0.75)));
    h.get_by_role_and_label(Role::SpinButton, "W:").click();
    crate::test_harness::frames(&mut h, 2);
    h.get_by_role_and_label(Role::SpinButton, "W:").type_text("1");
    h.key_press(egui::Key::Enter);
    crate::test_harness::frames(&mut h, 3);
    assert_eq!(object_size(h.state()), Some((1.0, 1.0)), "1 pt typed at the bound");
}

/// #2573 review: showing Picture Format never resizes a picture whose size is outside the
/// fields' range (a 1×1 px spacer is 0.75 pt): the field shows the value unsettled and writes nothing.
#[test]
fn picture_format_leaves_a_tiny_picture_alone() {
    let mut a = crate::WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    let img = image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 0, 255]));
    let png = wordcraft_geom::picture::encode_format(&image::DynamicImage::from(img.clone()), image::ImageFormat::Png).unwrap();
    a.run("insert.picture", json!({"data": wordcraft_engine::cmd::insert::base64_encode(&png)})).unwrap();
    assert_eq!(object_size(&a), Some((0.75, 0.75)));
    let undo = a.session.undo_depth();
    let mut h = tab_harness(a, "Picture Format");
    crate::test_harness::frames(&mut h, 6);
    assert_eq!(object_size(h.state()), Some((0.75, 0.75)), "shown, not resized");
    assert_eq!(h.state().session.undo_depth(), undo, "no undo step");
}

/// #3242: Align used to run `arrange.align` directly with no `value`, which always centers
/// (`crates/engine/src/cmd/objects.rs`) — there was no way to reach Left or Right from the
/// ribbon short of dragging. Align now opens a menu, like Word's own Align dropdown.
#[test]
fn align_menu_reaches_left_and_right_not_just_center() {
    let mut a = crate::WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    a.run("insert.picture", json!({"data": png_data()})).unwrap();
    let frame = |a: &crate::WordApp| wordcraft_engine::cmd::objects::selected(&a.session).and_then(|(_, o)| o.frame().map(|(_, _, f)| (f.wrap, f.x)));
    assert!(matches!(frame(&a), Some((wordcraft_doc::para::Wrap::Inline, _))), "a freshly inserted picture is inline");
    let mut h = tab_harness(a, "Picture Format");
    click_button(&mut h, "Align");
    assert!(h.query(By::new().label_contains("Align Left")).is_some(), "Align opens a menu, instead of running arrange.align with no value");
    click_row(&mut h, "Align Right");
    let (wrap, right_x) = frame(h.state()).unwrap();
    assert_eq!(wrap, wordcraft_doc::para::Wrap::Square, "aligning floats an inline picture, as arrange.align already does");
    // A positive x alone doesn't pin Right down: Center's x is positive too whenever the
    // picture is narrower than the text column, so Right could silently dispatch Center.
    click_button(&mut h, "Align");
    click_row(&mut h, "Align Center");
    let center_x = frame(h.state()).unwrap().1;
    click_button(&mut h, "Align");
    click_row(&mut h, "Align Left");
    let left_x = frame(h.state()).unwrap().1;
    assert!(left_x < center_x && center_x < right_x, "Left, Center and Right each land at a distinct x: {left_x} < {center_x} < {right_x}");
}

/// #2573 review: Shape Format and Chart Design leave sizes outside their fields' ranges alone
/// too (a 0.5 pt high line; a chart narrower than 36 pt), as Picture Format does.
#[test]
fn shape_and_chart_formats_leave_out_of_range_sizes_alone() {
    let shown = |a: crate::WordApp, tab: &str| {
        let mut h = tab_harness(a, tab);
        crate::test_harness::frames(&mut h, 6);
        let a = h.state();
        (object_size(a), a.session.undo_depth())
    };
    let mut a = crate::WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    a.run("insert.shape", json!({"kind": "rectangle"})).unwrap();
    a.run("picture.size", json!({"width": 3000.0, "height": 1.0, "lockAspect": false})).unwrap();
    let before = (object_size(&a), a.session.undo_depth());
    assert_eq!(before.0, Some((3000.0, 1.0)));
    assert_eq!(shown(a, "Shape Format"), before, "Shape Format shown, the shape untouched");

    let mut a = crate::WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    a.run("insert.chart", json!({"type": "doughnut"})).unwrap();
    a.run("picture.size", json!({"width": 20.0, "height": 2500.0, "lockAspect": false})).unwrap();
    let before = (object_size(&a), a.session.undo_depth());
    assert_eq!(before.0, Some((20.0, 2500.0)));
    assert_eq!(shown(a, "Chart Design"), before, "Chart Design shown, the chart untouched");
}

/// The Shading arrow's name: "Shading options", in the interface language (#3172).
fn shading_options() -> String {
    crate::i18n::fmt(tl!("{name} options"), &[("name", tl!("Shading"))])
}

#[test]
fn table_shading_label_is_painted_beside_its_arrow() {
    use egui::accesskit::Role;
    // Vietnamese and German labels need the embedded catalogs (CI has them); English always runs in both themes.
    let cases: &[(&str, egui::Theme)] = if crate::i18n::catalogs_embedded() {
        &[("en", egui::Theme::Light), ("en", egui::Theme::Dark), ("vi", egui::Theme::Light), ("de", egui::Theme::Light)]
    } else {
        &[("en", egui::Theme::Light), ("en", egui::Theme::Dark)]
    };
    let ctx = crate::test_harness::context();
    ctx.enable_accesskit();
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 100.0));
    for (idx, &(language, theme)) in cases.iter().enumerate() {
        app.run("ui.language", json!({"value": language})).unwrap();
        app.run("ui.theme", json!({"value": if theme == egui::Theme::Dark { "dark" } else { "light" }})).unwrap();
        ctx.set_theme(theme);
        let raw = egui::RawInput { focused: true, time: Some(idx as f64 * 0.1), screen_rect: Some(screen), ..Default::default() };
        craft::ui::shell::embed::before_input(&ctx, |out| app.frame_input(out));
        let mut out = ctx.run_ui(raw, |ui| {
            let _ = crate::colors::shading_split(
                ui,
                &mut app,
                tl!("Shading").to_string(),
                crate::colors::Target::cmd("table.shading").remember(crate::colors::Remember::Shading),
            );
        });
        out.textures_delta.clear();
        assert_eq!(ctx.global_style().visuals.dark_mode, theme == egui::Theme::Dark, "{language}/{theme:?}: palette active");
        let label = tl!("Shading");
        let arrow_label = shading_options();
        let nodes = &out.platform_output.accesskit_update.as_ref().expect("accesskit update").nodes;
        let button_rect = |name: &str| {
            nodes
                .iter()
                .find_map(|(_, n)| {
                    (n.role() == Role::Button && n.label() == Some(name))
                        .then(|| {
                            n.bounds().map(|b| egui::Rect::from_min_max(egui::pos2(b.x0 as f32, b.y0 as f32), egui::pos2(b.x1 as f32, b.y1 as f32)))
                        })
                        .flatten()
                })
                .unwrap_or_else(|| panic!("{language}: missing button {name:?}"))
        };
        let main = button_rect(label);
        let arrow = button_rect(&arrow_label);
        assert!((main.top() - arrow.top()).abs() < 0.01 && (main.bottom() - arrow.bottom()).abs() < 0.01);
        assert!((main.right() - arrow.right()).abs() < 0.01 && arrow.left() > main.left(), "{language}: {main:?}, {arrow:?}");
        let text = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => Some(t),
                _ => None,
            })
            .expect("Shading is drawn as text, not just a hover tip");
        let text_rect = egui::Rect::from_min_size(text.pos, text.galley.size());
        assert!(main.contains_rect(text_rect), "{language}: {text_rect:?} outside {main:?}");
        assert!(text_rect.left() >= main.left() + 24.0, "the label starts after the icon");
        assert!(text_rect.right() <= arrow.left(), "{language}: label {text_rect:?} overlaps arrow {arrow:?}");
    }
    crate::i18n::apply_language(crate::i18n::Lang::EN);
}

fn first_cell_shading(app: &WordApp) -> Option<wordcraft_doc::Rgb> {
    app.session.doc.body.iter().find_map(|b| b.as_table()).unwrap().rows[0].cells[0].props.shading
}

/// #1726: the arrow opens the real colour menu without applying the remembered colour;
/// picking a swatch remembers it, and the command half reapplies it after one-step undo.
#[test]
fn table_shading_split_keeps_palette_and_apply_separate() {
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    app.run("insert.table", json!({"rows": 2, "cols": 2})).unwrap();
    app.canvas.last_shading = "0070C0".into();
    let mut h = tab_harness(app, "Table Design");
    let palette_open = |h: &Harness| h.query_by_label_contains("No Color").is_some();
    // A swatch of the document theme's palette (the Craft theme has no pure red); swatches are named by their hex.
    let red = wordcraft_doc::Rgb(0xE9, 0x71, 0x32);
    let original = first_cell_shading(h.state());
    click_button(&mut h, &shading_options());
    assert_eq!(first_cell_shading(h.state()), original, "opening the palette must not apply the last colour");
    assert!(palette_open(&h), "the arrow opens the shading palette");
    click_row(&mut h, "E97132");
    assert_eq!(first_cell_shading(h.state()), Some(red));
    assert_eq!(h.state().canvas.last_shading, "E97132");
    assert!(!palette_open(&h), "a colour pick closes the palette");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    crate::test_harness::frames(&mut h, 2);
    assert_eq!(first_cell_shading(h.state()), original);
    click_button(&mut h, "Shading");
    assert_eq!(first_cell_shading(h.state()), Some(red));
    assert!(!palette_open(&h), "the command half must not open the palette");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(first_cell_shading(h.state()), original);
    click_button(&mut h, "Shading");
    assert_eq!(first_cell_shading(h.state()), Some(red));
    click_button(&mut h, &shading_options());
    click_row(&mut h, "No Color");
    assert_eq!(first_cell_shading(h.state()), None);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(first_cell_shading(h.state()), Some(red), "No Color is undone in one step");
}

/// A document with two tracked insertions, "new " at the start and " end" at the end, and the
/// caret on the first one.
fn two_tracked_insertions() -> WordApp {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.view.proofing = false;
    s.author = "Ana".into();
    s.run("document.setText", &json!({"text": "one two three"})).unwrap();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "new "})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": " end"})).unwrap();
    s.run("caret.docStart", &json!({})).unwrap();
    WordApp::new(s, crate::Services::default())
}

fn tracked_changes(app: &mut WordApp) -> usize {
    app.session.run("review.changes", &json!({})).unwrap().as_array().map_or(0, Vec::len)
}

/// Review › Accept and Reject are split buttons: the face runs Accept and Move to Next (Reject and
/// Move to Next), and the arrow opens the menu without resolving anything.
#[test]
fn accept_and_reject_buttons_move_to_the_next_change() {
    for (verb, text) in [("Accept", "new one two three end"), ("Reject", "one two three end")] {
        let mut h = tab_harness(two_tracked_insertions(), "Review");
        click_button(&mut h, verb);
        assert_eq!(tracked_changes(h.state_mut()), 1, "{verb}: the first insertion is resolved");
        assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), text, "{verb}");
        let (a, b) = h.state().session.sel.ordered();
        let end = text.len();
        assert_eq!((a.off, b.off), (end - 4, end), "{verb}: the insertion at the end is selected");

        let options = crate::i18n::fmt(tl!("{name} options"), &[("name", tl!(verb))]);
        click_button(&mut h, &options);
        assert!(h.query_by_label_contains(&format!("{verb} All Changes and Stop Tracking")).is_some(), "{verb}: the menu opens");
        assert_eq!(tracked_changes(h.state_mut()), 1, "{verb}: opening the menu resolves nothing");
    }
}

/// Click the button named `name` and step as the app's driver does, answering a paste request the
/// way eframe does: Paste is an edit command, so with the page focused the runtime sends
/// `ViewportCommand::RequestPaste`, and the platform replies with the clipboard's text as a paste
/// event. A kittest harness does not reply. Returns whether the click asked to paste.
fn click_answering_paste(h: &mut Harness, name: &str) -> bool {
    h.query_all(By::new().role(egui::accesskit::Role::Button).label(name)).next().unwrap_or_else(|| panic!("a button named {name}")).click();
    let mut asked = false;
    for _ in 0..3 {
        crate::test_harness::frame(h);
        if h.output().viewport_output.values().any(|v| v.commands.iter().any(|c| matches!(c, egui::ViewportCommand::RequestPaste))) {
            asked = true;
            let text = craft::ui::runtime::commands::ClipboardHandle::of(&h.ctx).read_text().ok().flatten().unwrap_or_default();
            h.event(egui::Event::Paste(text));
        }
    }
    crate::test_harness::frames(h, 2);
    asked
}

/// Home › Paste is a split button: the face is one button and the arrow another, named "Paste
/// options". The face pastes the clipboard without opening the menu; the arrow opens the paste
/// options, and opening them pastes nothing.
#[test]
fn paste_button_face_and_arrow_are_separate_buttons() {
    use craft::platform::clipboard::{Clipboard, MemoryClipboard};
    use craft::ui::runtime::commands::{ClipItem, ClipboardHandle};
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Copy me")), crate::Services::default());
    app.run("ui.tab", json!({"tab": "Home"})).unwrap();
    let spec = || crate::test_harness::install_spec().clipboard(Clipboard::new(MemoryClipboard::default()));
    let mut h = app_harness_with(app, vec2(2560.0, 900.0), spec);
    let options = crate::i18n::fmt(tl!("{name} options"), &[("name", tl!("Paste"))]);
    for name in [tl!("Paste"), options.as_str()] {
        assert_eq!(h.query_all(By::new().role(egui::accesskit::Role::Button).label(name)).count(), 1, "one button named {name}");
    }
    let body = |h: &Harness| h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
    let _ = ClipboardHandle::of(&h.ctx).offer(&[ClipItem::Text(std::sync::Arc::from(" pasted"))]).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    h.state_mut().run("caret.docEnd", json!({})).unwrap();
    crate::test_harness::frames(&mut h, 2);
    assert!(click_answering_paste(&mut h, tl!("Paste")), "the face asks to paste");
    assert_eq!(body(&h), "Copy me pasted", "the face pastes the clipboard");
    assert!(h.query_by_label_contains("Keep Text Only").is_none(), "the face does not open the menu");
    assert!(!click_answering_paste(&mut h, &options), "the arrow does not ask to paste");
    assert!(h.query_by_label_contains("Keep Text Only").is_some(), "the arrow opens the menu");
    assert_eq!(body(&h), "Copy me pasted", "opening the menu pastes nothing");
}

/// #12051: choosing Paste in the Home › Paste dropdown while a comment box holds focus routes
/// through `EditCommands::Paste` into the comment box instead of inserting into the main text and
/// stealing focus back to the page.
#[test]
fn paste_dropdown_item_inserts_into_focused_comment_box() {
    use craft::platform::clipboard::{Clipboard, MemoryClipboard};
    use craft::ui::runtime::commands::{ClipItem, ClipboardHandle};
    use egui::accesskit::Role;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Body text")), crate::Services::default());
    app.run("ui.tab", json!({"tab": "Home"})).unwrap();
    app.run("view.commentsPane", json!({"value": false})).unwrap();
    let spec = || crate::test_harness::install_spec().clipboard(Clipboard::new(MemoryClipboard::default()));
    let mut h = app_harness_with(app, vec2(2560.0, 900.0), spec);
    let _ = ClipboardHandle::of(&h.ctx).offer(&[ClipItem::Text(std::sync::Arc::from(" pasted"))]).unwrap();
    let id = u32::try_from(h.state_mut().run("review.newComment", json!({})).unwrap()["id"].as_u64().unwrap()).unwrap();
    crate::test_harness::frames(&mut h, 4);
    let field = h
        .query_by_role_and_label(Role::MultilineTextInput, "Edit")
        .or_else(|| h.query_by_role_and_label(Role::TextInput, "Edit"))
        .expect("the new comment balloon shows its Edit field");
    assert!(field.is_focused(), "the comment box has focus before opening Paste options");
    let options = crate::i18n::fmt(tl!("{name} options"), &[("name", tl!("Paste"))]);
    assert!(!click_answering_paste(&mut h, &options), "opening Paste options does not paste");
    let paste_item = h.query_all(By::new().role(Role::MenuItem).label(tl!("Paste"))).next().expect("the Paste menu item is open");
    paste_item.click();
    let mut asked = false;
    for _ in 0..3 {
        crate::test_harness::frame(&mut h);
        if h.output().viewport_output.values().any(|v| v.commands.iter().any(|c| matches!(c, egui::ViewportCommand::RequestPaste))) {
            asked = true;
            let text = ClipboardHandle::of(&h.ctx).read_text().ok().flatten().unwrap_or_default();
            h.event(egui::Event::Paste(text));
        }
    }
    crate::test_harness::frames(&mut h, 3);
    assert!(asked, "Paste menu item routes through RequestPaste to the focused comment box");
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Body text", "main text is untouched");
    let draft = h.state().canvas.comments.editing.as_ref().map_or("", |(_, _, text)| text.as_str());
    let part = h.state().session.doc.comments[&id].part;
    let saved = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Part(part));
    assert!(draft.contains("pasted") || saved.contains("pasted"), "comment got pasted text: draft={draft:?} saved={saved:?}");
    let field = h
        .query_by_role_and_label(Role::MultilineTextInput, "Edit")
        .or_else(|| h.query_by_role_and_label(Role::TextInput, "Edit"))
        .expect("the comment Edit field stays open");
    assert!(field.is_focused(), "focus stays in the comment box");
}

#[test]
fn table_styles_gallery_uses_large_landscape_thumbnails() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::{By, Queryable};
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    app.run("insert.table", json!({"rows": 2, "cols": 2})).unwrap();
    let mut h = tab_harness(app, "Design");
    let style_set_height = h
        .query_all(By::new().role(Role::RadioButton).label_contains("Style set:"))
        .next()
        .expect("Design › Style Sets renders its large gallery tiles")
        .rect()
        .height();

    h.state_mut().run("ui.tab", json!({"tab": "Table Design"})).unwrap();
    crate::test_harness::frames(&mut h, 3);

    let mut styles: Vec<(bool, String)> = h
        .state()
        .session
        .doc
        .styles
        .styles
        .iter()
        .filter(|s| s.kind == wordcraft_doc::StyleKind::Table && !s.hidden)
        .map(|s| (s.builtin, crate::i18n::style_name(s)))
        .collect();
    styles.sort_by_key(|(builtin, _)| *builtin);
    let expected: Vec<String> = styles.into_iter().take(7).map(|(_, name)| name).collect();
    assert_eq!(expected.len(), 7, "built-in document has at least seven table styles");

    let tiles: Vec<(String, egui::Rect)> = expected
        .iter()
        .filter_map(|name| h.query_all(By::new().role(Role::RadioButton).label(name)).next().map(|node| (name.clone(), node.rect())))
        .collect();
    assert_eq!(tiles.len(), expected.len(), "all seven Table Styles tiles render at full ribbon width: {tiles:?}");

    for (name, rect) in &tiles {
        assert!(
            rect.height() >= style_set_height - 1.0,
            "Table Styles tile `{name}` height should be at least Design › Style Sets' Large thumbnail height ({style_set_height}), got {rect:?}"
        );
        let ratio = rect.width() / rect.height();
        assert!(
            (1.25..=1.75).contains(&ratio),
            "Table Styles tile `{name}` should use a landscape aspect ratio matching its 3:2 table preview, got {ratio:.2} ({rect:?})"
        );
    }
    assert!(tiles.windows(2).all(|w| w[0].1.max.x <= w[1].1.min.x + 0.01), "Table Styles tiles sit side by side without overlapping: {tiles:?}");
}

/// #7308: the compact menu and split buttons of Home › Font and Home › Paragraph show their icons
/// alone (keeping their names for access and tooltips) even in a wide window, leaving room for all
/// six tiles of the Styles gallery at 1920 pt.
#[test]
fn home_font_and_paragraph_buttons_stay_icon_only_and_styles_shows_six_tiles() {
    use egui::accesskit::Role;

    let button_width = |h: &Harness, name: &str| {
        h.query_all(By::new().role(Role::Button).label(name)).next().unwrap_or_else(|| panic!("a button named {name}")).rect().width()
    };

    // Wide enough that the ribbon keeps every group at GroupLevel::Full: without `icon_only`, both
    // Font and Paragraph render their full text labels, making longer names much wider than shorter
    // ones and wider than text-labelled buttons like Replace.
    let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Text")), crate::Services::default());
    let wide = tab_harness(app, "Home");
    let replace_w = button_width(&wide, "Replace");

    let menu_buttons = ["Change Case", "Text Effects and Typography", "Line and Paragraph Spacing"];
    let menu_widths: Vec<(&str, f32)> = menu_buttons.iter().map(|&n| (n, button_width(&wide, n))).collect();
    let base_menu_w = menu_widths[0].1;
    for &(name, w) in &menu_widths {
        assert!((w - base_menu_w).abs() < 1.0, "{name} ({w:.1} pt) differs from icon-only menu width ({base_menu_w:.1} pt): {menu_widths:?}");
        assert!(w < replace_w, "{name} ({w:.1} pt) should be narrower than a labelled button like Replace ({replace_w:.1} pt)");
    }

    let split_buttons = ["Underline", "Text Highlight Color", "Font Color", "Bullets", "Numbering", "Multilevel List", "Shading", "Borders"];
    let split_widths: Vec<(&str, f32)> = split_buttons.iter().map(|&n| (n, button_width(&wide, n))).collect();
    let base_split_w = split_widths[0].1;
    for &(name, w) in &split_widths {
        assert!((w - base_split_w).abs() < 1.0, "{name} ({w:.1} pt) differs from icon-only split width ({base_split_w:.1} pt): {split_widths:?}");
        assert!(w < replace_w, "{name} ({w:.1} pt) should be narrower than a labelled button like Replace ({replace_w:.1} pt)");
    }

    // At 1920 pt, Font no longer starves the Styles gallery: all six default quick styles show.
    let app = WordApp::new(Session::new(wordcraft_engine::sample::sample_document()), crate::Services::default());
    let full_hd = app_harness(app, vec2(1920.0, 900.0));
    let shown = |name: &str| full_hd.query_all(By::new().label(name)).next().is_some();
    for style in ["Normal", "No Spacing", "Heading 1", "Title", "Heading 2", "Subtitle"] {
        assert!(shown(style), "Home › Styles should show {style} at 1920 pt");
    }
}

/// #4017: Home › Font and Home › Paragraph spread their two rows over the height Clipboard's three small rows take, with
/// as much room above the first row, between the rows and under the second, instead of packing both rows at the top
/// and leaving an empty band over their titles.
#[test]
fn home_two_row_groups_spread_their_rows_over_the_three_row_height() {
    use egui::accesskit::Role;

    let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Text")), crate::Services::default());
    let h = tab_harness(app, "Home");
    let rect = |name: &str| h.get_by_role_and_label(Role::Button, name).rect();
    // Clipboard's column of Cut, Copy and Format Painter is the three rows' height.
    let (top, foot) = (rect("Cut").top(), rect("Format").bottom());
    for (group, first, second) in [("Font", "Increase Font Size", "Bold"), ("Paragraph", "Decrease Indent", "Align Left")] {
        let (first, second) = (rect(first), rect(second));
        let (above, between, under) = (first.top() - top, second.top() - first.bottom(), foot - second.bottom());
        assert!(above > 1.0, "{group}'s first row should stand clear of the rows' top: {above} pt");
        assert!(
            (above - under).abs() <= 1.0 && (between - above).abs() <= 1.0,
            "{group}'s rows should be spread evenly: {above} pt above, {between} pt between, {under} pt under"
        );
    }
}

/// #4017: a large button is as tall as the three small rows beside it, so a one-line label has no more room under it
/// than the old ribbon gave: Paste reaches the foot of Clipboard's Cut, Copy and Format Painter.
#[test]
fn home_large_buttons_reach_the_foot_of_the_three_small_rows() {
    use egui::accesskit::Role;

    let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Text")), crate::Services::default());
    let h = tab_harness(app, "Home");
    let rect = |name: &str| h.get_by_role_and_label(Role::Button, name).rect();
    let (paste, cut, format) = (rect("Paste"), rect("Cut"), rect("Format"));
    assert!(
        (paste.top() - cut.top()).abs() <= 1.0 && (paste.bottom() - format.bottom()).abs() <= 1.0,
        "Paste {paste:?} should span the three small rows, Cut {cut:?} to Format Painter {format:?}"
    );
}

/// The rectangle of every node named exactly `label`, together: a button and the parts inside it.
fn named_rect(h: &Harness, label: &str) -> egui::Rect {
    let rect = h.query_all(By::new().label(label)).map(|node| node.rect()).fold(egui::Rect::NOTHING, |all, rect| all.union(rect));
    assert!(rect.is_positive(), "a node named {label}");
    rect
}

/// #4017: Layout › Paragraph's headings take the first of the ribbon's three small rows and its fields the other two,
/// so the fields line up with Page Setup's Line Numbers and Hyphenation beside them instead of leaving a band under them.
#[test]
fn layout_paragraph_fields_line_up_with_the_small_rows() {
    let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Text")), crate::Services::default());
    let h = tab_harness(app, "Layout");
    let (second, third) = (named_rect(&h, "Line Numbers"), named_rect(&h, "Hyphenation"));
    for (upper, lower) in [("Left", "Right"), ("Before", "After")] {
        let (upper, lower) = (named_rect(&h, upper), named_rect(&h, lower));
        assert!(
            (upper.top() - second.top()).abs() < 0.5 && (lower.bottom() - third.bottom()).abs() < 0.5,
            "fields {upper:?} and {lower:?} should line up with Line Numbers {second:?} and Hyphenation {third:?}"
        );
    }
}

/// #4017: Layout's ribbon is as tall as Home's. Paragraph's headings and fields take the three small rows and nothing
/// under them, so the group titles sit where every other tab's do.
#[test]
fn layout_ribbon_is_as_tall_as_home() {
    use egui::accesskit::Role;
    let title = |tab: &str, group: &str| {
        let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Text")), crate::Services::default());
        let h = tab_harness(app, tab);
        h.get_by_role_and_label(Role::Label, group).rect()
    };
    let (home, layout) = (title("Home", "Clipboard"), title("Layout", "Paragraph"));
    assert!((layout.top() - home.top()).abs() < 0.5, "Layout's group titles ({layout:?}) should sit where Home's do ({home:?})");
}

/// #4017: a gallery shorter than the ribbon's body (Table Design › Table Styles, whose tiles would stretch out of shape
/// if it were taller) sits in the middle of the body, as much room above it as under it, against the Borders button.
#[test]
fn short_galleries_sit_in_the_middle_of_the_body() {
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    app.run("insert.table", json!({"rows": 2, "cols": 2})).unwrap();
    let h = tab_harness(app, "Table Design");
    let style = h
        .state()
        .session
        .doc
        .styles
        .styles
        .iter()
        .find(|s| s.kind == wordcraft_doc::StyleKind::Table && !s.hidden)
        .map(crate::i18n::style_name)
        .expect("a table style");
    // The Borders button, not its group of the same name, which also takes the title line.
    let body = h.get_by_role_and_label(egui::accesskit::Role::Button, "Borders").rect();
    let tile = named_rect(&h, &style);
    let (above, under) = (tile.top() - body.top(), body.bottom() - tile.bottom());
    assert!(
        above > 1.0 && (above - under).abs() <= 1.0,
        "the {style} tile {tile:?} should sit in the middle of the body {body:?}: {above} above, {under} under"
    );
}

/// #4017: Shape Format › Size, two rows of fields and nothing else, spreads them over the ribbon's height as Home's Font
/// and Paragraph do, as much room above the first row as between the rows and under the second (against a Shape
/// Styles' three rows beside it), instead of leaving the third row empty over the title.
#[test]
fn shape_size_rows_spread_over_the_three_row_height() {
    use egui::accesskit::Role;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    app.run("insert.shape", json!({"kind": "rectangle"})).unwrap();
    let h = tab_harness(app, "Shape Format");
    let field = |name: &str| h.get_by_role_and_label(Role::SpinButton, name).rect();
    let (width, rotation) = (field("W:"), field("Rotation"));
    // Shape Styles' first and last rows: the body's top and foot.
    let (top, foot) = (named_rect(&h, "Shape Fill").top(), named_rect(&h, "Shape Effects").bottom());
    let (above, between, under) = (width.top() - top, rotation.top() - width.bottom(), foot - rotation.bottom());
    assert!(
        above > 1.0 && (above - under).abs() <= 1.0 && (between - above).abs() <= 1.0,
        "Size's rows should be spread evenly: {above} pt above, {between} between, {under} under"
    );
}

/// #4017: Table Layout › Cell Size's Height and Width fields are as tall as the small buttons beside them, so their rows
/// line up with Distribute Rows and Distribute Columns.
#[test]
fn table_cell_size_fields_line_up_with_the_distribute_buttons() {
    use egui::accesskit::Role;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    app.run("insert.table", json!({"rows": 2, "cols": 2})).unwrap();
    let h = tab_harness(app, "Table Layout");
    let field = |name: &str| h.get_by_role_and_label(Role::SpinButton, name).rect();
    let (height, width) = (field("Height:"), field("Width:"));
    let (rows, columns) = (named_rect(&h, "Distribute Rows"), named_rect(&h, "Distribute Columns"));
    assert!(
        (height.center().y - rows.center().y).abs() <= 1.0 && (width.center().y - columns.center().y).abs() <= 1.0,
        "Height {height:?} and Width {width:?} should line up with Distribute Rows {rows:?} and Columns {columns:?}"
    );
}

#[test]
fn the_width_box_for_a_merged_cell_commits_its_starting_column() {
    use egui::accesskit::Role;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    app.run("file.options", json!({"units": "points"})).unwrap();
    app.run("insert.table", json!({"rows": 2, "cols": 3})).unwrap();
    let table = |app: &WordApp| app.session.doc.body.iter().position(|block| block.as_table().is_some()).expect("inserted table");
    let index = table(&app);
    let grid = |app: &WordApp| app.session.doc.body[index].as_table().expect("inserted table").grid.clone();
    let cell = |col| json!({"story": "body", "path": [index, 0, col, 0], "off": 0});
    app.run("select.range", json!({"anchor": cell(0), "focus": cell(1)})).unwrap();
    app.run("table.merge", json!({})).unwrap();

    let mut h = tab_harness(app, "Table Layout");
    let before = grid(h.state());
    let undo = h.state().session.undo_depth();
    let displayed = h.get_by_role_and_label(Role::SpinButton, "Width:").accesskit_node().numeric_value().expect("Width value");
    assert!((displayed - f64::from(before[0])).abs() < 0.01, "the field shows the column it will edit");
    h.get_by_role_and_label(Role::SpinButton, "Width:").click();
    crate::test_harness::frames(&mut h, 2);
    let focused = h.ctx.memory(|m| m.focused()).expect("Width took keyboard focus");
    h.key_press(egui::Key::End);
    h.key_press(egui::Key::Delete);
    crate::test_harness::frames(&mut h, 2);
    assert_eq!((grid(h.state()), h.state().session.undo_depth()), (before.clone(), undo), "Delete at the end changes nothing");

    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    crate::test_harness::frames(&mut h, 2);
    for digit in ["5", "0"] {
        h.event(egui::Event::Text(digit.into()));
        crate::test_harness::frames(&mut h, 2);
        assert_eq!((grid(h.state()), h.state().session.undo_depth()), (before.clone(), undo), "typing changes only the draft");
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(focused), "Width keeps the keyboard while typing");
    }
    h.key_press(egui::Key::Enter);
    crate::test_harness::frames(&mut h, 3);
    let mut expected = before.clone();
    expected[0] = 50.0;
    assert_eq!((grid(h.state()), h.state().session.undo_depth()), (expected, undo + 1), "commit changes the starting column in one step");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(grid(h.state()), before, "undo restores the width");
}

/// #9394: wheel notches resize the table while Width owns the keyboard.
#[test]
fn wheel_over_focused_table_width_resizes_before_the_gesture_commits() {
    use egui::accesskit::Role;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    app.run("file.options", json!({"units": "points"})).unwrap();
    app.run("insert.table", json!({"rows": 2, "cols": 3})).unwrap();
    let (path, _, _) = app.session.sel.focus.path.cell().unwrap();
    let width = |h: &Harness| h.state().session.doc.table(wordcraft_doc::StoryRef::Body, &path).unwrap().grid[0];
    let mut h = tab_harness(app, "Table Layout");
    let at = h.get_by_role_and_label(Role::SpinButton, "Width:").rect().center();
    h.get_by_role_and_label(Role::SpinButton, "Width:").click();
    h.event(egui::Event::PointerMoved(at));
    crate::test_harness::frames(&mut h, 2);
    let focus = h.ctx.memory(|m| m.focused()).expect("Width took keyboard focus");
    let before = width(&h);
    let undo = h.state().session.undo_depth();

    let start = h.ctx.input(|i| i.time);
    h.input_mut().time = Some(start);
    let mut last = before;
    for _ in 0..2 {
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0.0, 3.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
            source: egui::MouseWheelSource::Wheel,
        });
        crate::test_harness::frames(&mut h, 2);
        let now = width(&h);
        assert!(now > last, "each notch updates the column during the wheel gesture");
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(focus), "Width keeps keyboard focus");
        last = now;
    }
    h.input_mut().time = Some(start + 1.0);
    crate::test_harness::frames(&mut h, 2);
    assert_eq!(width(&h), last);
    assert_eq!(h.state().session.undo_depth(), undo + 1);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(width(&h), before);
}

/// #9593: the field displays hundredths of an inch but still accepts a finer stored measurement.
#[test]
fn the_width_box_distinguishes_its_displayed_value_from_a_finer_edit() {
    use egui::accesskit::Role;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    app.run("file.options", json!({"units": "inches"})).unwrap();
    app.run("insert.table", json!({"rows": 2, "cols": 3})).unwrap();
    app.run("table.columnWidth", json!({"width": 144.0})).unwrap();
    let (path, _, _) = app.session.sel.focus.path.cell().unwrap();
    let width = |h: &Harness| h.state().session.doc.table(wordcraft_doc::StoryRef::Body, &path).unwrap().grid[0];
    let mut h = tab_harness(app, "Table Layout");
    let undo = h.state().session.undo_depth();

    for typed in ["2.00", "2.0000003"] {
        h.get_by_role_and_label(Role::SpinButton, "Width:").click();
        crate::test_harness::frames(&mut h, 2);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        crate::test_harness::frames(&mut h, 2);
        h.event(egui::Event::Text(typed.into()));
        crate::test_harness::frames(&mut h, 2);
        assert_eq!(width(&h), 144.0, "the table waits for Enter");
        h.key_press(egui::Key::Enter);
        crate::test_harness::frames(&mut h, 3);
        if typed == "2.00" {
            assert_eq!(width(&h), 144.0);
            assert_eq!(h.state().session.undo_depth(), undo, "the displayed value is a no-op");
        }
    }

    assert!(width(&h) > 144.0, "the finer value survives the field's display rounding");
    assert_eq!(h.state().session.undo_depth(), undo + 1);

    let (finer, undo) = (width(&h), h.state().session.undo_depth());
    h.get_by_role_and_label(Role::SpinButton, "Width:").click();
    crate::test_harness::frames(&mut h, 2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Text("2.00".into()));
    crate::test_harness::frames(&mut h, 2);
    h.key_press(egui::Key::Tab);
    crate::test_harness::frames(&mut h, 3);
    assert_eq!((width(&h), h.state().session.undo_depth()), (finer, undo), "leaving with the displayed value is a no-op");
}

/// Typing the shown value and leaving the field by a click or a shortcut is as much a no-op as Enter or Tab.
#[test]
fn the_width_box_ignores_the_shown_value_when_left_by_a_click_or_shortcut() {
    use egui::accesskit::Role;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    app.run("file.options", json!({"units": "inches"})).unwrap();
    app.run("insert.table", json!({"rows": 2, "cols": 3})).unwrap();
    app.run("table.columnWidth", json!({"width": 143.8})).unwrap();
    let (path, _, _) = app.session.sel.focus.path.cell().unwrap();
    let width = |h: &Harness| h.state().session.doc.table(wordcraft_doc::StoryRef::Body, &path).unwrap().grid[0];
    let mut h = tab_harness(app, "Table Layout");
    let (stored, undo) = (width(&h), h.state().session.undo_depth());

    for leave in ["click", "shortcut"] {
        h.get_by_role_and_label(Role::SpinButton, "Width:").click();
        crate::test_harness::frames(&mut h, 2);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        crate::test_harness::frames(&mut h, 2);
        h.event(egui::Event::Text("2.00".into()));
        crate::test_harness::frames(&mut h, 2);
        if leave == "click" {
            h.get_by_role_and_label(Role::SpinButton, "Height:").click();
        } else {
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::B);
        }
        crate::test_harness::frames(&mut h, 3);
        // The shortcut's own command, Bold, is an undo step of its own.
        let steps = usize::from(leave == "shortcut");
        assert_eq!((width(&h), h.state().session.undo_depth()), (stored, undo + steps), "leaving by a {leave} with the shown value is a no-op");
    }
}

/// An arrow or wheel step that lands on the shown value still replaces the finer stored measurement.
#[test]
fn the_width_box_steps_through_a_stored_width_that_displays_rounded() {
    use egui::accesskit::Role;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    app.run("file.options", json!({"units": "inches"})).unwrap();
    app.run("insert.table", json!({"rows": 2, "cols": 3})).unwrap();
    app.run("table.columnWidth", json!({"width": 143.8})).unwrap();
    let (path, _, _) = app.session.sel.focus.path.cell().unwrap();
    let width = |h: &Harness| h.state().session.doc.table(wordcraft_doc::StoryRef::Body, &path).unwrap().grid[0];
    let mut h = tab_harness(app, "Table Layout");
    let stored = width(&h);
    let at = h.get_by_role_and_label(Role::SpinButton, "Width:").rect().center();
    h.get_by_role_and_label(Role::SpinButton, "Width:").click();
    h.event(egui::Event::PointerMoved(at));
    crate::test_harness::frames(&mut h, 2);

    h.key_press(egui::Key::ArrowUp);
    crate::test_harness::frames(&mut h, 3);
    assert_eq!(width(&h), 144.0, "the arrow step goes through");

    h.state_mut().run("edit.undo", json!({})).unwrap();
    crate::test_harness::frames(&mut h, 2);
    assert_eq!(width(&h), stored);
    let start = h.ctx.input(|i| i.time);
    h.input_mut().time = Some(start);
    // One gesture, a notch up and a notch back, ends on the shown value.
    for (lines, expected) in [(1.0, 151.2), (-1.0, 144.0)] {
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0.0, lines),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
            source: egui::MouseWheelSource::Wheel,
        });
        crate::test_harness::frames(&mut h, 2);
        assert!((width(&h) - expected).abs() < 0.01, "each notch goes through");
    }
    h.input_mut().time = Some(start + 1.0);
    crate::test_harness::frames(&mut h, 2);
    assert_eq!(width(&h), 144.0, "the gesture's end keeps the step");
}

/// #9377: Height preserves automatic rows until the user commits a change, and scrubs live as one step.
#[test]
fn the_height_box_commits_typing_and_scrubs_live() {
    use egui::accesskit::Role;
    use wordcraft_doc::props::HeightRule;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    app.run("file.options", json!({"units": "points"})).unwrap();
    app.run("insert.table", json!({"rows": 3, "cols": 2})).unwrap();
    let index = app.session.doc.body.iter().position(|block| block.as_table().is_some()).expect("inserted table");
    let cell = |row| json!({"story": "body", "path": [index, row, 0, 0], "off": 0});
    let select = |app: &mut WordApp, row| {
        app.run("select.range", json!({"anchor": cell(row), "focus": cell(row)})).unwrap();
    };
    select(&mut app, 2);
    app.run("table.rowHeight", json!({"height": 40, "rule": "exact"})).unwrap();
    select(&mut app, 1);
    app.run("table.rowHeight", json!({"height": 30, "rule": "atLeast"})).unwrap();

    let mut h = tab_harness(app, "Table Layout");
    let rows = |app: &WordApp| {
        app.session.doc.body[index].as_table().unwrap().rows.iter().map(|r| (r.props.height, r.props.height_rule)).collect::<Vec<_>>()
    };
    let before = rows(h.state());
    let undo = h.state().session.undo_depth();
    assert_eq!(before, [(None, HeightRule::Auto), (Some(30.0), HeightRule::AtLeast), (Some(40.0), HeightRule::Exact)]);

    let at = h.get_by_role_and_label(Role::SpinButton, "Height:").rect().center();
    let pointer = |pos, pressed| egui::Event::PointerButton { pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE };
    h.event(egui::Event::PointerMoved(at));
    h.event(pointer(at, true));
    crate::test_harness::frames(&mut h, 2);
    let mut last = 30.0;
    for distance in [12.0, 24.0] {
        h.event(egui::Event::PointerMoved(at + vec2(distance, 0.0)));
        crate::test_harness::frames(&mut h, 2);
        let after = rows(h.state());
        let height = after[1].0.expect("scrubbed height");
        assert!(height > last, "each move changes the height before release");
        assert_eq!(after[1].1, HeightRule::AtLeast);
        assert_eq!([after[0], after[2]], [before[0], before[2]]);
        last = height;
    }
    h.event(pointer(at + vec2(24.0, 0.0), false));
    crate::test_harness::frames(&mut h, 3);
    assert_eq!(rows(h.state())[1], (Some(last), HeightRule::AtLeast));
    assert_eq!(h.state().session.undo_depth(), undo + 1, "one scrub, one undo step");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(rows(h.state()), before);

    for (row, rule) in [(0, HeightRule::AtLeast), (1, HeightRule::AtLeast), (2, HeightRule::Exact)] {
        select(h.state_mut(), row);
        h.state_mut().run("table.selectRow", json!({})).unwrap();
        crate::test_harness::frames(&mut h, 2);
        h.get_by_role_and_label(Role::SpinButton, "Height:").click();
        crate::test_harness::frames(&mut h, 2);
        h.key_press(egui::Key::End);
        h.key_press(egui::Key::Delete);
        crate::test_harness::frames(&mut h, 2);
        assert_eq!((rows(h.state()), h.state().session.undo_depth()), (before.clone(), undo), "Delete at the end changes nothing");
        h.key_press(egui::Key::Enter);
        crate::test_harness::frames(&mut h, 3);
        assert_eq!((rows(h.state()), h.state().session.undo_depth()), (before.clone(), undo), "committing unchanged text keeps Auto and undo depth");
        h.get_by_role_and_label(Role::SpinButton, "Height:").click();
        crate::test_harness::frames(&mut h, 2);

        let type_height = |h: &mut Harness| {
            let focused = h.ctx.memory(|m| m.focused()).expect("Height took keyboard focus");
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            crate::test_harness::frames(h, 2);
            for digit in ["5", "6"] {
                h.event(egui::Event::Text(digit.into()));
                crate::test_harness::frames(h, 2);
                assert_eq!((rows(h.state()), h.state().session.undo_depth()), (before.clone(), undo), "typing stays in the draft");
                assert_eq!(h.ctx.memory(|m| m.focused()), Some(focused), "Height keeps the keyboard while typing");
            }
        };
        type_height(&mut h);
        h.key_press(egui::Key::Escape);
        crate::test_harness::frames(&mut h, 3);
        assert_eq!((rows(h.state()), h.state().session.undo_depth()), (before.clone(), undo), "Escape discards the draft");

        h.get_by_role_and_label(Role::SpinButton, "Height:").click();
        crate::test_harness::frames(&mut h, 2);
        type_height(&mut h);
        h.key_press(egui::Key::Enter);
        crate::test_harness::frames(&mut h, 3);
        let mut expected = before.clone();
        expected[row] = (Some(56.0), rule);
        assert_eq!((rows(h.state()), h.state().session.undo_depth()), (expected, undo + 1), "only the selected row changes");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(rows(h.state()), before, "one Undo restores the original row height and rule");
    }
}

/// #4017: Home's small buttons, icon-only or labelled, are at least 24 points square: the least target size the
/// accessibility standard asks for (WCAG 2.5.8).
#[test]
fn home_small_buttons_are_at_least_24_points_square() {
    use egui::accesskit::Role;

    let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Text")), crate::Services::default());
    let h = tab_harness(app, "Home");
    for name in ["Cut", "Copy", "Format", "Increase Font Size", "Bold", "Italic", "Decrease Indent", "Align Left", "Justify", "Find", "Replace"] {
        let size = h.get_by_role_and_label(Role::Button, name).rect().size();
        assert!(size.x >= 23.5 && size.y >= 23.5, "{name} is {size:?}, under the 24-point least target");
    }
}

/// #7323: the Home › Bullets dropdown renders the Bullet Library grid as compact
/// square preview tiles (~22×22 pt), rather than expanding to full card dimensions (~132 pt).
#[test]
fn bullets_dropdown_renders_compact_bullet_tiles() {
    use egui::accesskit::Role;

    let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Sample")), crate::Services::default());
    let mut h = tab_harness(app, "Home");
    h.ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);

    // The SplitButton has two button nodes: the command part and the arrow part.
    let arrow = h.query_all(By::new().role(Role::Button).label("Bullets options")).next().expect("Bullets split-button menu arrow");
    arrow.click();
    crate::test_harness::frames(&mut h, 3);

    let bullet_tile = h.query_all(By::new().role(Role::ListItem).label("•")).next().expect("bullet tile •");
    let rect = bullet_tile.rect();
    assert!(
        rect.width() >= 16.0 && rect.width() <= 32.0,
        "bullet tile width ({:.1} pt) should be compact (expected ~22 pt, bound [16, 32])",
        rect.width()
    );
    assert!(
        rect.height() >= 16.0 && rect.height() <= 32.0,
        "bullet tile height ({:.1} pt) should be compact (expected ~22 pt, bound [16, 32])",
        rect.height()
    );
    assert!((rect.width() - rect.height()).abs() <= 2.0, "bullet tile should be square: {}x{}", rect.width(), rect.height());
}

/// The Bullet Library and the Symbol drop-down draw their symbols with the interface's own faces, under kittest's
/// strict missing-glyph policy: neither the optional craft-fonts faces nor installed fonts may supply them.
#[test]
fn the_bullet_and_symbol_menus_draw_their_symbols_without_optional_or_installed_fonts() {
    use egui::accesskit::Role;

    for (tab, menu, symbols) in [("Home", "Bullets options", ["○", "▪", "◆", "✓"]), ("Insert", "Symbol", ["✓", "★", "♥", "©"])] {
        let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Sample")), crate::Services::default());
        let mut h = tab_harness(app, tab);
        crate::app::fonts::ui_fonts_with_optional_faces(crate::i18n::Lang::EN, &[])
            .system_fonts(craft::ui::fonts::SystemFonts::Off)
            .stack()
            .install(&h.ctx);
        // Bullets is a split button whose arrow node ("Bullets options") opens the menu; Symbol has one node.
        h.query_all(By::new().role(Role::Button).label(menu)).last().expect("the menu's button").click();
        crate::test_harness::frames(&mut h, 3);
        for symbol in symbols {
            assert!(h.query_all_by_label(symbol).next().is_some(), "{menu} shows {symbol}");
        }
    }
}

/// #7310: unimplemented stub ribbon buttons (Dictate, Ink to Math, Translate, Block Authors)
/// resolve disabled in the ribbon UI and are known to the command catalog without warnings.
#[test]
fn unimplemented_stub_ribbon_buttons_are_disabled() {
    use egui::accesskit::Role;

    let cases = [
        ("Home", "Dictate", "tools.dictate"),
        ("Draw", "Ink to Math", "draw.inkToMath"),
        ("Review", "Translate", "review.translate"),
        ("Review", "Block Authors", "review.blockAuthors"),
    ];

    for (tab, expected_label, id) in cases {
        let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Text")), crate::Services::default());
        let h = tab_harness(app, tab);

        let keymap = craft::ui::runtime::commands::keymap(&h.ctx).expect("command board has a keymap");
        assert!(keymap.catalog().iter().any(|def| def.command.id == id), "{tab}: stub command {id} should be registered in the app catalog");

        let button = h
            .query_all(By::new().role(Role::Button))
            .find(|n| n.accesskit_node().label().is_some_and(|l| l.split_whitespace().collect::<Vec<_>>().join(" ") == expected_label))
            .unwrap_or_else(|| panic!("{tab}: ribbon button '{expected_label}' should exist"));
        assert!(button.accesskit_node().is_disabled(), "{tab}: stub button {:?} ({id}) must be disabled", button.accesskit_node().label());
    }
}

/// Is the ribbon button `name` disabled? (helpers for the table ribbon gate tests below.)
fn table_button_disabled(h: &Harness, name: &str) -> bool {
    use egui::accesskit::Role;
    h.query_all(By::new().role(Role::Button).label(name)).next().unwrap_or_else(|| panic!("button {name} not found")).accesskit_node().is_disabled()
}

fn table_button_hint(h: &Harness, name: &str) -> String {
    use egui::accesskit::Role;
    h.query_all(By::new().role(Role::Button).label(name))
        .next()
        .unwrap_or_else(|| panic!("button {name} not found"))
        .accesskit_node()
        .description()
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// A 2x2 table app on `tab`; `protected` sets read-only protection.
fn table_tab_harness(tab: &str, protected: bool) -> Harness {
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    app.run("insert.table", json!({"rows": 2, "cols": 2})).unwrap();
    if protected {
        app.session.doc.settings.protection = Some("readOnly".into());
    }
    tab_harness(app, tab)
}

/// #7324, #7457: without an active table the Table ribbon menu buttons disable. The Table tabs are
/// configured explicitly so they show with the cursor outside a table.
#[test]
fn table_ribbon_menu_buttons_disable_when_unselected() {
    for tab in ["Table Design", "Table Layout"] {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Hello")), crate::Services::default());
        app.session.ribbon.tabs = vec![
            wordcraft_engine::ribbon::TabEntry { name: "Table Design".to_string(), custom: false, hidden: false, groups: Vec::new() },
            wordcraft_engine::ribbon::TabEntry { name: "Table Layout".to_string(), custom: false, hidden: false, groups: Vec::new() },
        ];
        let h = tab_harness(app, tab);
        if tab == "Table Design" {
            assert!(table_button_disabled(&h, "Styles"), "Styles button should be disabled when not in table");
            assert!(table_button_disabled(&h, "Borders"), "Borders button should be disabled when not in table");
        } else {
            assert!(table_button_disabled(&h, "Select"), "Select button should be disabled when not in table");
            assert!(table_button_disabled(&h, "Delete"), "Delete button should be disabled when not in table");
            assert!(table_button_disabled(&h, "AutoFit"), "AutoFit button should be disabled when not in table");
            assert!(
                table_button_hint(&h, "Select").to_ascii_lowercase().contains("the cursor isn't in a table"),
                "Select should indicate outside table in disabled hint"
            );
        }
    }
}

/// With an active, unprotected table the Table Design buttons are enabled.
#[test]
fn table_design_menu_buttons_enabled_in_table() {
    let h = table_tab_harness("Table Design", false);
    assert!(!table_button_disabled(&h, "Styles"), "Styles button should be enabled in table");
    assert!(!table_button_disabled(&h, "Borders"), "Borders button should be enabled in table");
}

/// With an active, unprotected table the Table Layout buttons are enabled and open their menus
/// (the controls for the shut-menu checks under protection).
#[test]
fn table_layout_menu_buttons_enabled_in_table() {
    let mut h = table_tab_harness("Table Layout", false);
    assert!(!table_button_disabled(&h, "Select"), "Select button should be enabled in table");
    assert!(!table_button_disabled(&h, "Delete"), "Delete button should be enabled in table");
    assert!(!table_button_disabled(&h, "AutoFit"), "AutoFit button should be enabled in table");
    click_button(&mut h, "Delete");
    assert!(h.query_all(menu_row("Delete Rows")).next().is_some(), "an enabled Delete opens its menu");
}

/// Positive control for the AutoFit shut-menu check under protection: an enabled AutoFit opens its menu.
#[test]
fn table_layout_autofit_opens_menu_in_table() {
    let mut h = table_tab_harness("Table Layout", false);
    click_button(&mut h, "AutoFit");
    assert!(h.query_all(menu_row("AutoFit Window")).next().is_some(), "an enabled AutoFit opens its menu");
}

/// Under read-only protection the Table Design buttons disable and say why.
#[test]
fn table_design_menu_buttons_disable_when_protected() {
    let h = table_tab_harness("Table Design", true);
    assert!(table_button_disabled(&h, "Styles"), "Styles button should be disabled under protection");
    assert!(table_button_disabled(&h, "Borders"), "Borders button should be disabled under protection");
    assert!(table_button_hint(&h, "Styles").contains("protected"), "Styles should indicate protection in disabled hint");
}

/// Under read-only protection the mutating Table Layout buttons disable, say why, and stay shut
/// when clicked (C2-5, #7824).
#[test]
fn table_layout_menu_buttons_disable_when_protected() {
    let mut h = table_tab_harness("Table Layout", true);
    assert!(!table_button_disabled(&h, "Select"), "Select button should remain enabled under protection");
    assert!(table_button_disabled(&h, "Delete"), "Delete button should be disabled under protection");
    assert!(table_button_disabled(&h, "AutoFit"), "AutoFit button should be disabled under protection");
    assert!(table_button_hint(&h, "Delete").contains("protected"), "Delete should indicate protection in disabled hint");
    click_button(&mut h, "Delete");
    assert!(h.query_all(menu_row("Delete Rows")).next().is_none(), "a disabled Delete opens no menu");
    click_button(&mut h, "AutoFit");
    assert!(h.query_all(menu_row("AutoFit Window")).next().is_none(), "a disabled AutoFit opens no menu");
}

/// #7374: the Decorative Text / WordArt Styles dropdown menu renders compact tiles (~40×36 pt)
/// rather than expanding to default card thumbnail size (~132×119 pt).
#[test]
fn decorative_text_dropdown_renders_compact_wordart_tiles() {
    use egui::accesskit::Role;

    let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Sample")), crate::Services::default());
    let mut h = tab_harness(app, "Insert");
    click_button(&mut h, "Decorative Text");

    let tile = h.query_all(By::new().role(Role::ListItem).label("Solid Accent")).next().expect("Solid Accent WordArt tile");
    let rect = tile.rect();
    assert!(
        rect.width() >= 32.0 && rect.width() <= 50.0,
        "WordArt tile width ({:.1} pt) should be compact (expected ~40 pt, bound [32, 50]), got {:.1}",
        rect.width(),
        rect.width()
    );
    assert!(
        rect.height() >= 28.0 && rect.height() <= 46.0,
        "WordArt tile height ({:.1} pt) should be compact (expected ~36 pt, bound [28, 46]), got {:.1}",
        rect.height(),
        rect.height()
    );
}

/// #7691: Table Design › Table Style Options aligns its six checkboxes in two columns with a gap
/// between them and keeps all three rows above the group caption.
#[test]
fn table_style_options_align_in_two_columns() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    app.run("insert.table", json!({"rows": 2, "cols": 2})).unwrap();
    let h = tab_harness(app, "Table Design");
    let rect = |label: &str| h.get_by_role_and_label(Role::CheckBox, label).rect();
    let header = rect("Header Row");
    let first_col = rect("First Column");
    let total = rect("Total Row");
    let last_col = rect("Last Column");
    let banded = rect("Banded Rows");
    let banded_col = rect("Banded Columns");
    // Left column checkboxes share one left edge, and right column checkboxes share another.
    assert!(
        (header.left() - total.left()).abs() < 0.5 && (header.left() - banded.left()).abs() < 0.5,
        "left column misaligned: {header:?}, {total:?}, {banded:?}"
    );
    assert!(
        (first_col.left() - last_col.left()).abs() < 0.5 && (first_col.left() - banded_col.left()).abs() < 0.5,
        "right column misaligned: {first_col:?}, {last_col:?}, {banded_col:?}"
    );
    // Each row's pair shares the same top edge and stacks vertically with tight spacing.
    let env = craft::ui::runtime::env::Env::of_root(&h.ctx);
    let tight_gap = env.tokens.space.gap.tight;
    let min_col_gap = env.tokens.space.gap.stack;
    assert!((header.top() - first_col.top()).abs() < 0.5, "row 1 misaligned: {header:?}, {first_col:?}");
    assert!((total.top() - last_col.top()).abs() < 0.5, "row 2 misaligned: {total:?}, {last_col:?}");
    assert!((banded.top() - banded_col.top()).abs() < 0.5, "row 3 misaligned: {banded:?}, {banded_col:?}");
    assert!(header.bottom() <= total.top() && total.bottom() <= banded.top(), "rows overlap: {header:?}, {total:?}, {banded:?}");
    let row_gap_1 = total.top() - header.bottom();
    let row_gap_2 = banded.top() - total.bottom();
    assert!(
        (row_gap_1 - tight_gap).abs() <= 0.5 && (row_gap_2 - tight_gap).abs() <= 0.5,
        "rows should remain Gap::Tight ({tight_gap} pt) apart, got {row_gap_1} and {row_gap_2}"
    );
    // A horizontal gap at least `space.gap.stack` separates the widest left-column label from the second column.
    // A replayed ribbon paints through `Shape::PaintChunk`, so look inside nested groups too.
    fn find_text(shape: &egui::Shape, label: &str) -> Option<egui::Rect> {
        match shape {
            egui::Shape::Text(t) if t.galley.text() == label => Some(egui::Rect::from_min_size(t.pos, t.galley.size())),
            egui::Shape::Vec(v) => v.iter().find_map(|s| find_text(s, label)),
            egui::Shape::PaintChunk(chunk) => chunk.iter().find_map(|c| find_text(&c.shape, label)),
            _ => None,
        }
    }
    let text_rect =
        |label: &str| h.output().shapes.iter().find_map(|s| find_text(&s.shape, label)).unwrap_or_else(|| panic!("painted text for {label:?}"));
    let left_label_max_right =
        ["Header Row", "Total Row", "Banded Rows"].into_iter().map(|label| text_rect(label).right()).fold(f32::NEG_INFINITY, f32::max);
    let col_gap = first_col.left() - left_label_max_right;
    assert!(
        col_gap >= min_col_gap,
        "column gap between widest left label and right column too narrow: got {col_gap:.2} pt, expected >= {min_col_gap:.2} pt (left_label_max_right={left_label_max_right}, first_col={first_col:?})"
    );
    // All three rows stay above the group's caption.
    let caption = text_rect("Table Style Options");
    assert!(banded.bottom() <= caption.top(), "checkboxes collide with group caption: {banded:?} vs {caption:?}");
}

struct StylesGalleryLayout {
    gallery: egui::Rect,
    tiles: Vec<(String, egui::Rect, Option<egui::accesskit::Toggled>)>,
    up: egui::Rect,
    down: egui::Rect,
    more: egui::Rect,
}

/// Lay out the Home tab in LTR (`rtl == false`) or Arabic RTL (`rtl == true`) using `fixture_lang`
/// so the test never skips when `CRAFT_I18N_DIR` is unset, and collect the Styles gallery's
/// container, visible tiles, and stepper/More buttons.
fn styles_gallery_layout(rtl: bool) -> StylesGalleryLayout {
    use egui::accesskit::Role;

    struct ResetLang;
    impl Drop for ResetLang {
        fn drop(&mut self) {
            crate::i18n::apply_language(crate::i18n::Lang::EN);
        }
    }
    let _reset = ResetLang;

    let lang = if rtl {
        crate::i18n::fixture_lang("ar", "\tHome\tالرئيسية\n\tStyles\tالأنماط\n\tNormal\tعادي\n")
    } else {
        crate::i18n::Lang::EN
    };

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    app.ui.language = "en".into();
    app.run("ui.tab", json!({"tab": "Home"})).unwrap();

    let mut h = crate::test_harness::builder().with_size(vec2(2560.0, 900.0)).build_ui_state(
        move |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            if rtl {
                ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
                crate::i18n::apply_language(lang);
                ctx.global_style_mut(|s| s.right_to_left = true);
                craft::ui::runtime::env::with_env(ui, |o| o.direction = Some(craft::i18n::Direction::Rtl), |ui| app.ui(ui));
                ctx.global_style_mut(|s| s.right_to_left = false);
                crate::i18n::apply_language(crate::i18n::Lang::EN);
            } else {
                app.ui(ui);
            }
        },
        app,
    );
    crate::test_harness::frames(&mut h, 4);

    crate::i18n::apply_language(lang);
    let gallery_label = crate::i18n::t("Styles").to_string();
    let names: Vec<String> = h.state().session.doc.styles.gallery().iter().take(6).map(|s| crate::i18n::style_name(s)).collect();
    crate::i18n::apply_language(crate::i18n::Lang::EN);

    let gallery = h
        .query_all(By::new().role(Role::RadioGroup).label(gallery_label.as_str()))
        .next()
        .unwrap_or_else(|| panic!("Styles radio group '{gallery_label}' not found"))
        .rect();
    assert!(gallery.is_positive(), "Styles gallery rect must be positive: {gallery:?}");

    let in_gallery = |rect: egui::Rect| gallery.contains_rect(rect);
    let tiles: Vec<_> = names
        .iter()
        .filter_map(|name| {
            h.query_all(By::new().role(Role::RadioButton).label(name.as_str()))
                .find(|node| in_gallery(node.rect()))
                .map(|node| (name.clone(), node.rect(), node.accesskit_node().toggled()))
        })
        .collect();
    assert_eq!(tiles.len(), names.len(), "expected all {} visible Styles tiles inside {gallery:?}: {tiles:?} vs {names:?}", names.len());

    let button = |label: &str| {
        h.query_all(By::new().role(Role::Button).label(label))
            .find(|node| in_gallery(node.rect()))
            .unwrap_or_else(|| panic!("gallery button '{label}' not found inside {gallery:?}"))
            .rect()
    };

    StylesGalleryLayout { gallery, tiles, up: button("Previous row"), down: button("Next row"), more: button("More") }
}

/// #5566, #7753: in a right-to-left interface the Styles gallery starts at the right, as the rest
/// of the ribbon does: the first style (Normal) is the rightmost tile, and the scroll arrows and
/// More button sit in a column at the gallery's left end. Left to right is unchanged.
#[test]
fn the_styles_gallery_reads_from_the_right_in_a_right_to_left_interface() {
    use egui::accesskit::Toggled;

    let assert_common = |layout: &StylesGalleryLayout, expected_first: &str, dir: &str| {
        assert_eq!(layout.tiles.len(), 6, "{dir}: expected 6 visible gallery tiles: {:?}", layout.tiles);
        let (first_name, first_rect, first_toggled) = &layout.tiles[0];
        assert_eq!(first_name, expected_first, "{dir}: first tile should be localized Normal");
        assert_eq!(*first_toggled, Some(Toggled::True), "{dir}: active Normal style should be checked");
        assert!(
            layout
                .tiles
                .iter()
                .all(|(_, r, _)| r.is_positive() && layout.gallery.contains_rect(*r) && (r.center().y - first_rect.center().y).abs() <= 1.0),
            "{dir}: gallery tiles must sit on one horizontal row inside {:?}: {:?}",
            layout.gallery,
            layout.tiles
        );

        let controls = [("Previous row", layout.up), ("Next row", layout.down), ("More", layout.more)];
        for (name, rect) in controls {
            assert!(rect.is_positive(), "{dir}: {name} rect must be positive: {rect:?}");
            assert!(layout.gallery.contains_rect(rect), "{dir}: {name} {rect:?} must sit inside gallery {:?}", layout.gallery);
        }
        assert!(
            (layout.up.center().x - layout.down.center().x).abs() <= 1.0 && (layout.down.center().x - layout.more.center().x).abs() <= 1.0,
            "{dir}: up, down, and More buttons must align in one column: up={:?}, down={:?}, more={:?}",
            layout.up,
            layout.down,
            layout.more
        );
        assert!(
            layout.up.max.y <= layout.down.min.y + 1.0 && layout.down.max.y <= layout.more.min.y + 1.0,
            "{dir}: buttons must stack top-to-bottom (up -> down -> More): up={:?}, down={:?}, more={:?}",
            layout.up,
            layout.down,
            layout.more
        );
    };

    // 1. Left-to-right (English)
    let ltr = styles_gallery_layout(false);
    assert_common(&ltr, "Normal", "LTR");
    assert!(
        ltr.tiles.windows(2).all(|w| w[0].1.center().x < w[1].1.center().x && w[0].1.max.x <= w[1].1.min.x + 1.0),
        "LTR: tiles must run left to right: {:?}",
        ltr.tiles
    );
    for (name, ctrl) in [("Previous row", ltr.up), ("Next row", ltr.down), ("More", ltr.more)] {
        assert!(
            ltr.tiles.iter().all(|(_, tile, _)| ctrl.min.x >= tile.max.x),
            "LTR: {name} ({ctrl:?}) must sit to the right of every tile: {:?}",
            ltr.tiles
        );
    }

    // 2. Right-to-left (Arabic)
    let rtl = styles_gallery_layout(true);
    assert_common(&rtl, "عادي", "RTL");
    assert!(
        rtl.tiles.windows(2).all(|w| w[0].1.center().x > w[1].1.center().x && w[0].1.min.x + 1.0 >= w[1].1.max.x),
        "RTL: tiles must run right to left from the rightmost Normal tile: {:?}",
        rtl.tiles
    );
    for (name, ctrl) in [("Previous row", rtl.up), ("Next row", rtl.down), ("More", rtl.more)] {
        assert!(
            rtl.tiles.iter().all(|(_, tile, _)| ctrl.max.x <= tile.min.x),
            "RTL: {name} ({ctrl:?}) must sit to the left of every tile: {:?}",
            rtl.tiles
        );
    }
}

/// Lay out the Home tab's Paragraph row in LTR or Arabic RTL and return the alignment and
/// direction controls' rects and toggled states by accessible name.
fn alignment_layout(interface_rtl: bool, paragraph_rtl: bool) -> std::collections::HashMap<String, (egui::Rect, Option<egui::accesskit::Toggled>)> {
    use egui::accesskit::Role;

    struct ResetLang;
    impl Drop for ResetLang {
        fn drop(&mut self) {
            crate::i18n::apply_language(crate::i18n::Lang::EN);
        }
    }
    let _reset = ResetLang;

    let lang = if interface_rtl { crate::i18n::fixture_lang("ar", "\tHome\tالرئيسية\n") } else { crate::i18n::Lang::EN };

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Text")), crate::Services::default());
    app.ui.language = "en".into();
    app.run("ui.tab", json!({"tab": "Home"})).unwrap();
    if paragraph_rtl {
        app.run("para.rtl", json!({})).unwrap();
    }

    let mut h = crate::test_harness::builder().with_size(vec2(2560.0, 900.0)).build_ui_state(
        move |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            if interface_rtl {
                ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
                crate::i18n::apply_language(lang);
                ctx.global_style_mut(|s| s.right_to_left = true);
                craft::ui::runtime::env::with_env(ui, |o| o.direction = Some(craft::i18n::Direction::Rtl), |ui| app.ui(ui));
                ctx.global_style_mut(|s| s.right_to_left = false);
                crate::i18n::apply_language(crate::i18n::Lang::EN);
            } else {
                app.ui(ui);
            }
        },
        app,
    );
    crate::test_harness::frames(&mut h, 4);

    ["Align Left", "Center", "Align Right", "Justify", "Left-to-Right Text Direction", "Right-to-Left Text Direction"]
        .into_iter()
        .map(|name| {
            let node = h.get_by_role_and_label(Role::Button, name);
            (name.to_string(), (node.rect(), node.accesskit_node().toggled()))
        })
        .collect()
}

#[test]
fn alignment_buttons_keep_left_on_left_in_a_right_to_left_interface() {
    use egui::accesskit::Toggled;

    for (interface_rtl, paragraph_rtl) in [(false, false), (false, true), (true, false), (true, true)] {
        let layout = alignment_layout(interface_rtl, paragraph_rtl);
        let rect = |name: &str| layout.get(name).unwrap_or_else(|| panic!("missing {name}: {layout:?}")).0;
        let toggled = |name: &str| layout.get(name).unwrap().1;
        for (name, (rect, _)) in layout.iter() {
            assert!(rect.is_positive(), "{interface_rtl}/{paragraph_rtl}: {name} rect {rect:?}");
        }
        let (left, center, right, justify) = (rect("Align Left"), rect("Center"), rect("Align Right"), rect("Justify"));
        assert!(
            left.center().x < center.center().x && center.center().x < right.center().x,
            "interface_rtl={interface_rtl}, paragraph_rtl={paragraph_rtl}: left {left:?}, center {center:?}, right {right:?}"
        );
        let ltr = rect("Left-to-Right Text Direction");
        let rtl = rect("Right-to-Left Text Direction");
        assert!(ltr.right() <= rtl.left(), "direction buttons keep their physical order in either interface: {layout:?}");
        assert_eq!(toggled("Left-to-Right Text Direction"), Some(if paragraph_rtl { Toggled::False } else { Toggled::True }));
        assert_eq!(toggled("Right-to-Left Text Direction"), Some(if paragraph_rtl { Toggled::True } else { Toggled::False }));
        if interface_rtl {
            assert!(
                justify.center().x < left.center().x,
                "RTL interface: Justify {justify:?} sits at the reading end (mirrored end), left of Align Left {left:?}"
            );
            assert!(rtl.right() <= justify.left(), "RTL interface text-direction order: {layout:?}");
        } else {
            assert!(right.center().x < justify.center().x, "LTR interface: Justify {justify:?} stays right of Align Right {right:?}");
            assert!(justify.right() <= ltr.left(), "LTR interface text-direction order: {layout:?}");
        }
        assert_eq!(
            toggled("Align Left"),
            Some(if paragraph_rtl { Toggled::False } else { Toggled::True }),
            "interface_rtl={interface_rtl}, paragraph_rtl={paragraph_rtl}: Align Left selection"
        );
        assert_eq!(
            toggled("Align Right"),
            Some(if paragraph_rtl { Toggled::True } else { Toggled::False }),
            "interface_rtl={interface_rtl}, paragraph_rtl={paragraph_rtl}: Align Right selection"
        );
        for rect in layout.values().map(|(rect, _)| *rect) {
            assert!((rect.center().y - left.center().y).abs() <= 1.0, "alignment controls share one row: {layout:?}");
        }
    }
}

#[test]
fn a_combo_field_reached_with_tab_shows_its_hint_after_a_delay() {
    use egui::accesskit::Role;

    let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Sample")), crate::Services::default());
    let mut h = tab_harness(app, "Home");

    // Focus the Font box right before Font Size, then Tab onto Font Size.
    h.get(By::new().role(Role::ComboBox).label("Font")).focus();
    h.step();
    for _ in 0..4 {
        h.key_press(egui::Key::Tab);
        h.step();
        if h.query(By::new().role(Role::ComboBox).label("Font Size")).is_some_and(|n| n.is_focused()) {
            break;
        }
    }
    assert!(h.get(By::new().role(Role::ComboBox).label("Font Size")).is_focused(), "Tab should focus Font Size");
    assert_eq!(h.query_all_by_label("Font Size").count(), 1, "hint must not show immediately before delay");

    let frames = ((craft::ui::contract::tooltip::DELAY * 60.0).ceil() as usize) + 5;
    for _ in 0..frames {
        h.step();
    }
    assert!(h.query_all_by_label("Font Size").count() >= 2, "hint must show after tooltip delay");
}

/// #7165: the Symbol drop-down's cells are compact (a thumbnail-small step, not a card) and the hover text names
/// the character, not just the glyph.
#[test]
fn symbol_menu_cells_are_compact_and_the_tooltip_names_the_character() {
    let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Text")), crate::Services::default());
    let mut h = tab_harness(app, "Insert");
    // Without the optional font pack the menu's check mark (✓) is a tofu glyph; this test is
    // about the tooltip, not glyph coverage.
    h.ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
    click_button(&mut h, "Symbol");
    let cell_y = |h: &Harness| h.get_by_label("\u{A9}").rect().min.y;
    let cell = h.get_by_label("\u{A9}").rect();
    assert!(cell.width() <= 80.0 && cell.height() <= 80.0, "a symbol cell is compact, got {:?}", cell.size());
    // Eight symbols fit one row, so the menu does not cover the page.
    assert_eq!(h.get_by_label("\u{A5}").rect().min.y, cell_y(&h), "the eighth symbol is on the first row");
    h.get_by_label("\u{A9}").hover();
    crate::test_harness::frames(&mut h, 40);
    assert!(h.query_by_label_contains("COPYRIGHT SIGN (U+00A9)").is_some(), "the tooltip names the character");
    // A screen reader gets the name without hovering: the tile's label is the glyph, its description the name.
    let desc = h.get_by_label("\u{A9}").accesskit_node().description().map(|d| d.to_string()).unwrap_or_default();
    assert!(desc.contains("COPYRIGHT SIGN"), "the tile's accessible description names the character, got {desc:?}");
}

/// #7999: the ➢ tile paints a shape, so its explicit tip must name the character in words, not
/// ask an interface font for a glyph it may not have.
#[test]
fn bullet_tiles_name_the_character_in_the_tip() {
    use egui::accesskit::Role;

    let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Text")), crate::Services::default());
    let mut h = tab_harness(app, "Home");
    // #7997 still paints the other bullets as text; Tofu keeps this test on the ➢ tip.
    h.ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);

    // The split button has two button nodes: the command part and the arrow part.
    h.query_all(By::new().role(Role::Button).label("Bullets options")).next().expect("Bullets split-button menu arrow").click();
    crate::test_harness::frames(&mut h, 3);
    h.get_by_role_and_label(Role::ListBox, "Bullet Library");

    let at = h.query_all(By::new().role(Role::ListItem).label("➢")).next().expect("the ➢ bullet tile").rect().center();
    h.hover_at(at);
    crate::test_harness::frames(&mut h, 40);

    assert!(h.query_by_label_contains("U+27A2").is_some(), "the arrowhead's tip names its code point, not the bare character");
    let desc = {
        let tile = h.query_all(By::new().role(Role::ListItem).label("➢")).next().expect("the ➢ bullet tile");
        tile.accesskit_node().description().map(|d| d.to_string()).unwrap_or_default()
    };
    assert!(desc.contains("U+27A2") && desc.contains("Dingbats"), "the tile's accessible description names the character: {desc:?}");

    let tip = super::insert::symbol_tip("➢", "");
    assert!(tip.contains("U+27A2") && tip.contains("Dingbats"), "{tip}");
}

/// #11245: a full first row of the Bullet Library goes on in a second one, and the menu is as high as its rows: the
/// room below its last row is the same with and without a defined bullet.
#[test]
fn the_bullets_menu_fits_a_library_of_two_rows() {
    use egui::accesskit::Role;
    let below_last_row = |defined: bool| {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Text")), crate::Services::default());
        if defined {
            crate::bullet_library::add(&mut app.ui.bullet_library, &crate::dialogs_bullet::DefineBulletForm::plain("†"));
        }
        let mut h = tab_harness(app, "Home");
        h.query_all(By::new().role(Role::Button).label("Bullets options")).next().expect("Bullets menu arrow").click();
        crate::test_harness::frames(&mut h, 30);
        let last = h.get_by_role_and_label(Role::ListItem, "–").rect();
        let menu = h.get_by_role_and_label(Role::Menu, "Bullets").rect();
        assert!(menu.contains_rect(last) && last.bottom() <= h.get_by_label("None").rect().top(), "{last} is not between {menu} and None");
        (last.top() > h.get_by_role_and_label(Role::ListItem, "•").rect().top(), menu.bottom() - h.get_by_label("Define New Bullet…").rect().bottom())
    };
    let (one_row, two_rows) = (below_last_row(false), below_last_row(true));
    assert!(!one_row.0 && two_rows.0, "the eighth bullet starts a second row");
    assert!((one_row.1 - two_rows.1).abs() < 1.0, "room below the last row: {} and {}", one_row.1, two_rows.1);
}

/// Characters outside the common list still say what they are: code point and block.
#[test]
fn symbol_tip_names_known_characters_and_falls_back_to_the_code_point() {
    use super::insert::symbol_tip;
    let named = symbol_tip("\u{A9}", "");
    assert!(named.contains("COPYRIGHT SIGN") && named.contains("00A9"), "named character: {named}");
    let with_font = symbol_tip("\u{3B1}", "Symbol");
    assert!(with_font.contains("GREEK SMALL LETTER ALPHA") && with_font.contains("03B1") && with_font.contains("Symbol"), "{with_font}");
    assert!(!named.contains("Symbol"), "no font, none named");
    let unnamed = symbol_tip("\u{2602}", "");
    assert!(unnamed.contains("2602") && unnamed.contains("Miscellaneous Symbols"), "unnamed character: {unnamed}");
    assert_eq!(symbol_tip("", ""), "");
}

const RIBBON_HALF_PAGE: wordcraft_doc::para::RelSize = wordcraft_doc::para::RelSize { from: wordcraft_doc::para::SizeFrom::Page, pct: 50_000 };

fn ribbon_sized_object(picture: bool, relative: bool) -> Harness {
    let mut doc = wordcraft_doc::Document::from_text("Anchor");
    doc.last_section.page_w = 600.0;
    doc.last_section.page_h = 800.0;
    let mut a = WordApp::new(Session::new(doc), crate::Services::default());
    a.run("file.options", json!({"units": "points"})).unwrap();
    if picture {
        a.run("insert.picture", json!({"data": png_data()})).unwrap();
    } else {
        a.run("insert.shape", json!({"kind": "rectangle"})).unwrap();
    }
    a.run("picture.size", json!({"width": 100.0, "height": 50.0, "lockAspect": false})).unwrap();
    a.run("arrange.bounds", json!({"page": 0, "x": 72.0, "y": 100.0})).unwrap();
    if relative {
        let (at, _) = wordcraft_engine::cmd::objects::selected(&a.session).unwrap();
        let para = a.session.doc.para_mut(at.story, &at.path).unwrap();
        let float = para.objects.first_mut().unwrap().float_mut().unwrap();
        float.wrap = wordcraft_doc::para::Wrap::InFrontOfText;
        float.rel_w = Some(RIBBON_HALF_PAGE);
        float.rel_h = Some(RIBBON_HALF_PAGE);
        para.touch();
        a.session.touch();
    }
    tab_harness(a, if picture { "Picture Format" } else { "Shape Format" })
}

fn ribbon_drawing_state(h: &mut Harness) -> ((f32, f32), [Option<wordcraft_doc::para::RelSize>; 2]) {
    let session = &mut h.state_mut().session;
    let (at, object) = wordcraft_engine::cmd::objects::selected(session).unwrap();
    let (_, _, float) = object.frame().unwrap();
    let rect = session.layout().object(&at, session.page_hint).unwrap().rect;
    ((rect.w, rect.h), [float.rel_w, float.rel_h])
}

fn assert_ribbon_drawing_size(h: &Harness, (width, height): (f32, f32)) {
    use egui::accesskit::Role;
    for (field, points) in [("W:", width), ("H:", height)] {
        let node = h.get_by_role_and_label(Role::SpinButton, field);
        assert_eq!(node.accesskit_node().numeric_value(), Some(f64::from(points)), "{field}");
    }
}

fn type_ribbon_width(h: &mut Harness) {
    use egui::accesskit::Role;
    h.get_by_role_and_label(Role::SpinButton, "W:").click();
    crate::test_harness::frames(h, 2);
    h.get_by_role_and_label(Role::SpinButton, "W:").type_text("150 pt");
    crate::test_harness::frames(h, 2);
    h.key_press(egui::Key::Enter);
    crate::test_harness::frames(h, 3);
}

#[test]
fn shape_ribbon_shows_drawn_size_and_commits_one_side() {
    let mut h = ribbon_sized_object(false, true);
    let before = ((300.0, 400.0), [Some(RIBBON_HALF_PAGE); 2]);
    assert_eq!(object_size(h.state()), Some((100.0, 50.0)));
    assert_eq!(ribbon_drawing_state(&mut h), before);
    assert_ribbon_drawing_size(&h, before.0);

    let undo = h.state().session.undo_depth();
    type_ribbon_width(&mut h);
    assert_eq!(ribbon_drawing_state(&mut h), ((150.0, 400.0), [None, Some(RIBBON_HALF_PAGE)]));
    assert_ribbon_drawing_size(&h, (150.0, 400.0));
    assert_eq!(h.state().session.undo_depth(), undo + 1);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    crate::test_harness::frames(&mut h, 2);
    assert_eq!(ribbon_drawing_state(&mut h), before);
    assert_ribbon_drawing_size(&h, before.0);

    let fixed = ribbon_sized_object(false, false);
    assert_ribbon_drawing_size(&fixed, (100.0, 50.0));
}

#[test]
fn picture_ribbon_shows_drawn_size_and_locks_its_proportions() {
    let mut h = ribbon_sized_object(true, true);
    let before = ((300.0, 400.0), [Some(RIBBON_HALF_PAGE); 2]);
    assert_eq!(object_size(h.state()), Some((100.0, 50.0)));
    assert_eq!(ribbon_drawing_state(&mut h), before);
    assert_ribbon_drawing_size(&h, before.0);

    let undo = h.state().session.undo_depth();
    type_ribbon_width(&mut h);
    assert_eq!(ribbon_drawing_state(&mut h), ((150.0, 200.0), [None, None]));
    assert_ribbon_drawing_size(&h, (150.0, 200.0));
    assert_eq!(h.state().session.undo_depth(), undo + 1);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    crate::test_harness::frames(&mut h, 2);
    assert_eq!(ribbon_drawing_state(&mut h), before);
    assert_ribbon_drawing_size(&h, before.0);
}

/// #11920: Chart Design › Chart Title › Edit Title… opens a one-field dialog on the title as it is, with the keyboard
/// in the field. Enter sets the text through `chart.title` as one undo step; an emptied field takes the title away,
/// and typing one into a chart without a title gives it one.
#[test]
fn chart_title_menu_edits_the_title_text() {
    use egui::accesskit::Role;
    let title = |h: &Harness| wordcraft_engine::cmd::chart::selected_chart(&h.state().session).and_then(|c| c.title.clone());
    let is_open = |h: &Harness| h.state().dialog_host.open_dialogs().iter().any(|d| d.key.as_deref() == Some("chartTitle"));
    // Opens the dialog from the ribbon and returns what its focused field shows.
    let open = |h: &mut Harness| {
        click_button(h, "Chart Title");
        click_row(h, "Edit Title…");
        assert!(is_open(h), "Edit Chart Title is open");
        let field = h.query_all(By::new().role(Role::TextInput)).find(|n| n.accesskit_node().is_focused()).expect("the title field has the focus");
        assert!(field.accesskit_node().label().is_some_and(|l| l.starts_with("Title")), "the field is named for its label");
        field.value().unwrap_or_default()
    };
    // Selects the field's text, types `text` over it (nothing: deletes it) and presses `end`.
    let retype = |h: &mut Harness, text: &str, end: egui::Key| {
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        if text.is_empty() {
            h.key_press(egui::Key::Backspace);
        } else {
            h.event(egui::Event::Text(text.into()));
        }
        h.step();
        h.key_press(end);
        crate::test_harness::frames(h, 3);
        assert!(!is_open(h), "{end:?} closes the dialog");
    };

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Anchor")), crate::Services::default());
    app.run("insert.chart", json!({"type": "pie", "title": "Sales"})).unwrap();
    let mut h = tab_harness(app, "Chart Design");
    let undo = h.state().session.undo_depth();
    assert_eq!(open(&mut h), "Sales", "the field opens on the chart's title");
    retype(&mut h, "Ventes par région", egui::Key::Enter);
    assert_eq!(title(&h).as_deref(), Some("Ventes par région"));
    assert_eq!(h.state().session.undo_depth(), undo + 1, "one undo step");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    crate::test_harness::frames(&mut h, 2);
    assert_eq!(title(&h).as_deref(), Some("Sales"), "Undo brings the old title back");

    // Enter on the title as it is adds no undo step, and Escape drops what was typed.
    let undo = h.state().session.undo_depth();
    assert_eq!(open(&mut h), "Sales");
    h.key_press(egui::Key::Enter);
    crate::test_harness::frames(&mut h, 3);
    assert!(!is_open(&h), "Enter closes the dialog");
    assert_eq!(open(&mut h), "Sales");
    retype(&mut h, "Dropped", egui::Key::Escape);
    assert_eq!((title(&h).as_deref(), h.state().session.undo_depth()), (Some("Sales"), undo));

    // Emptied: no title. Then a title typed into the chart that has none.
    open(&mut h);
    retype(&mut h, "", egui::Key::Enter);
    assert_eq!(title(&h), None, "an empty field takes the title away");
    assert_eq!(open(&mut h), "", "a chart without a title opens an empty field");
    retype(&mut h, "Regions", egui::Key::Enter);
    assert_eq!(title(&h).as_deref(), Some("Regions"));
}

/// #11920: Edit Chart Title belongs to the chart and the title it opened on. With the selection moved to another
/// chart while it is open, OK is refused and neither chart changes; OK on the field as it opened changes nothing,
/// whatever the title has become since and however a file spelled it.
#[test]
fn chart_title_dialog_keeps_to_the_chart_and_title_it_opened_on() {
    let title = |h: &Harness| wordcraft_engine::cmd::chart::selected_chart(&h.state().session).and_then(|c| c.title.clone());
    let is_open = |h: &Harness| h.state().dialog_host.open_dialogs().iter().any(|d| d.key.as_deref() == Some("chartTitle"));
    let open = |h: &mut Harness| {
        click_button(h, "Chart Title");
        click_row(h, "Edit Title…");
        assert!(is_open(h), "Edit Chart Title is open");
    };
    let press = |h: &mut Harness, key: egui::Key| {
        h.key_press(key);
        crate::test_harness::frames(h, 3);
    };

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Anchor")), crate::Services::default());
    app.run("insert.chart", json!({"type": "pie", "title": "First"})).unwrap();
    let first = app.session.sel.clone();
    app.session.sel.anchor = first.focus.clone();
    app.run("insert.chart", json!({"type": "pie", "title": "Second"})).unwrap();
    let second = app.session.sel.clone();
    app.session.sel = first.clone();
    let mut h = tab_harness(app, "Chart Design");
    let undo = h.state().session.undo_depth();

    // The selection moves to the second chart, as a control client's request moves it, before OK.
    open(&mut h);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Text("Typed".into()));
    h.step();
    h.state_mut().session.sel = second.clone();
    press(&mut h, egui::Key::Enter);
    assert_eq!(title(&h).as_deref(), Some("Second"), "the other chart keeps its title");
    assert!(is_open(&h), "the refused OK leaves the dialog open");
    h.state_mut().session.sel = first.clone();
    crate::test_harness::frames(&mut h, 2);
    assert_eq!((title(&h).as_deref(), h.state().session.undo_depth()), (Some("First"), undo), "nothing was edited");
    press(&mut h, egui::Key::Escape);
    assert!(!is_open(&h), "Escape closes the dialog");

    // The title changes under the open dialog: OK on the untouched field does not put the old one back.
    open(&mut h);
    h.state_mut().run("chart.title", json!({"text": "Agent"})).unwrap();
    let undo = h.state().session.undo_depth();
    press(&mut h, egui::Key::Enter);
    assert!(!is_open(&h), "Enter closes the dialog");
    assert_eq!((title(&h).as_deref(), h.state().session.undo_depth()), (Some("Agent"), undo));

    // A native file may spell a title with spaces at its ends: OK on it as shown leaves it and the undo stack alone.
    let file = serde_json::to_string(&h.state().session.doc).unwrap().replace("\"Agent\"", "\" Agent \"");
    let mut app = WordApp::new(Session::new(wordcraft_engine::io::open_bytes("charts.json", file.as_bytes()).unwrap()), crate::Services::default());
    app.session.sel = first;
    let mut h = tab_harness(app, "Chart Design");
    let before = (title(&h), h.state().session.undo_depth());
    open(&mut h);
    press(&mut h, egui::Key::Enter);
    assert!(!is_open(&h), "Enter closes the dialog");
    assert_eq!((title(&h), h.state().session.undo_depth()), before);
}

#[test]
fn chart_and_smart_art_ribbons_show_drawn_size_and_commit_one_side() {
    use wordcraft_doc::para::Wrap;

    for (command, tab, kind) in
        [("insert.chart", "Chart Design", json!({"type": "column"})), ("insert.smartArt", "SmartArt Design", json!({"layout": "cycle"}))]
    {
        let mut doc = wordcraft_doc::Document::from_text("Anchor");
        doc.last_section.page_w = 600.0;
        doc.last_section.page_h = 800.0;
        let mut app = WordApp::new(Session::new(doc), crate::Services::default());
        app.run("file.options", json!({"units": "points"})).unwrap();
        let mut params = kind;
        params["width"] = json!(100.0);
        params["height"] = json!(50.0);
        app.run(command, params).unwrap();

        let mut h = tab_harness(app, tab);
        let fixed = ((100.0, 50.0), [None; 2]);
        assert_eq!(ribbon_drawing_state(&mut h), fixed, "{tab} fixed drawing");
        assert_ribbon_drawing_size(&h, fixed.0);

        // Set the shares directly on the selected graphic; the Design ribbon has no control for assigning shares.
        let session = &mut h.state_mut().session;
        let (at, _) = wordcraft_engine::cmd::objects::selected(session).unwrap();
        let para = session.doc.para_mut(at.story, &at.path).unwrap();
        let float = para.objects.first_mut().unwrap().float_mut().unwrap();
        float.wrap = Wrap::InFrontOfText;
        float.rel_w = Some(RIBBON_HALF_PAGE);
        float.rel_h = Some(RIBBON_HALF_PAGE);
        para.touch();
        session.touch();
        crate::test_harness::frames(&mut h, 2);
        let before = ((300.0, 400.0), [Some(RIBBON_HALF_PAGE); 2]);
        assert_eq!(object_size(h.state()), Some(fixed.0), "{tab} saved frame");
        assert_eq!(ribbon_drawing_state(&mut h), before, "{tab} share-sized drawing");
        assert_ribbon_drawing_size(&h, before.0);

        let undo = h.state().session.undo_depth();
        type_ribbon_width(&mut h);
        let after = ((150.0, 400.0), [None, Some(RIBBON_HALF_PAGE)]);
        assert_eq!(ribbon_drawing_state(&mut h), after, "{tab} edited drawing");
        assert_ribbon_drawing_size(&h, after.0);
        assert_eq!(h.state().session.undo_depth(), undo + 1);
        h.state_mut().run("edit.undo", json!({})).unwrap();
        crate::test_harness::frames(&mut h, 2);
        assert_eq!(ribbon_drawing_state(&mut h), before, "{tab} Undo");
        assert_ribbon_drawing_size(&h, before.0);
    }
}

#[test]
fn picture_and_shape_size_fields_show_unit_hints() {
    use egui::accesskit::Role;

    let cases = [
        (false, "Shape Format", "Type a size in any unit, such as 3 cm or 300 px."),
        (true, "Picture Format", "Type a size in any unit, such as 5 cm or 300 px. The other side follows, so the picture keeps its proportions."),
    ];
    for (picture, tab, expected) in cases {
        let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
        if picture {
            a.run("insert.picture", json!({"data": png_data()})).unwrap();
        } else {
            a.run("insert.shape", json!({"kind": "rectangle"})).unwrap();
        }
        let mut h = tab_harness(a, tab);
        for side in ["W:", "H:"] {
            let desc = h.get_by_role_and_label(Role::SpinButton, side).accesskit_node().description().unwrap_or_default();
            assert_eq!(desc, expected, "{tab} {side} description");
        }
        h.get_by_role_and_label(Role::SpinButton, "W:").hover();
        crate::test_harness::frames(&mut h, 40);
        assert!(h.query_by_label_contains(expected).is_some(), "{tab} W: hover tooltip shows unit hint");
    }
}

/// #4281: the Numbering drop-down lists "a. b. c." and applies it, then switching to another
/// preset changes the list instead of turning it off.
#[test]
fn the_numbering_menu_offers_a_dot_b_dot_c_dot() {
    use egui_kittest::kittest::{By, Queryable};
    let item = |label: &'static str| By::new().label_contains(label);
    let mut a = crate::WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    a.run("text.insert", json!({"text": "One"})).unwrap();
    let mut h = app_harness(a, vec2(2560.0, 900.0));
    let label = |h: &mut egui_kittest::Harness<'_, crate::WordApp>| {
        let l = h.state_mut().session.layout();
        l.pages.iter().flat_map(|p| &p.items).find_map(|i| match i {
            wordcraft_layout::Placed::Lines { para, l0: 0, .. } => para.label.as_ref().map(|lb| lb.text.clone()),
            _ => None,
        })
    };
    h.query_all(By::new().role(egui::accesskit::Role::Button).label("Numbering options")).last().expect("the Numbering arrow").click();
    crate::test_harness::frames(&mut h, 3);
    for want in ["1. 2. 3.", "a) b) c)", "a. b. c.", "i. ii. iii."] {
        assert!(h.query(item(want)).is_some(), "the menu lists {want}");
    }
    h.get(item("a. b. c.")).click();
    crate::test_harness::frames(&mut h, 3);
    assert_eq!(label(&mut h).as_deref(), Some("a."));
    h.query_all(By::new().role(egui::accesskit::Role::Button).label("Numbering options")).last().expect("the Numbering arrow").click();
    crate::test_harness::frames(&mut h, 3);
    h.get(item("A. B. C.")).click();
    crate::test_harness::frames(&mut h, 3);
    assert_eq!(label(&mut h).as_deref(), Some("A."), "another preset changes the list");
}

#[test]
fn multilevel_menu_applies_padded_and_statute_headings() {
    use egui_kittest::kittest::{By, Queryable};
    let mut a = crate::WordApp::new(Session::new(wordcraft_doc::Document::from_text("Clause")), crate::Services::default());
    a.run("para.style", json!({"style": "Heading2"})).unwrap();
    let mut h = app_harness(a, vec2(2560.0, 900.0));
    for (example, expected) in
        [("1 Heading 1 / 1.01 Heading 2 / 1.01.01 Heading 3", "1.01"), ("1 Heading 1 / 1(a) Heading 2 / 1(a)(1) Heading 3", "1(a)")]
    {
        h.get(By::new().role(egui::accesskit::Role::Button).label("Multilevel List options")).click();
        crate::test_harness::frames(&mut h, 3);
        h.get(By::new().label(example)).click();
        crate::test_harness::frames(&mut h, 3);
        let l = h.state_mut().session.layout();
        let label = l.pages.iter().flat_map(|p| &p.items).find_map(|i| match i {
            wordcraft_layout::Placed::Lines { para, l0: 0, .. } => para.label.as_ref().map(|lb| lb.text.as_str()),
            _ => None,
        });
        assert_eq!(label, Some(expected));
    }
}

/// #8921: a size typed in the Font Size box and committed with Enter formats the selection.
#[test]
fn a_size_typed_in_the_font_size_box_formats_the_selection() {
    use egui::accesskit::Role;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Sample\n\nafter")), crate::Services::default());
    app.run("select.all", json!({})).unwrap();
    let mut h = tab_harness(app, "Home");
    h.get_all_by_role(Role::TextInput).find(|n| n.value().is_some_and(|v| v.trim().parse::<f64>().is_ok())).expect("the font size box").focus();
    crate::test_harness::frames(&mut h, 2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    crate::test_harness::frames(&mut h, 2);
    h.event(egui::Event::Text("15".into()));
    crate::test_harness::frames(&mut h, 2);
    h.key_press(egui::Key::Enter);
    crate::test_harness::frames(&mut h, 3);
    let st = wordcraft_engine::cmd::format::cached_state(&h.state().session);
    assert_eq!(st.get("size").and_then(Value::as_f64), Some(15.0));
    // #9233: Enter hands the keyboard to the document, so the wheel over the box no longer steps the size.
    let ctx = h.ctx.clone();
    let page = h.state().canvas.shown.canvas.expect("the page is shown");
    assert!(craft::ui::runtime::focus::has(&ctx, page), "the page has the keyboard after Enter");
}

/// #11066: Enter takes the typed size even when it matches the start of a listed size (1, 2, 4, 7).
#[test]
fn a_single_digit_prefix_typed_in_the_font_size_box_applies_on_enter() {
    use egui::accesskit::Role;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Sample\n\nafter")), crate::Services::default());
    app.run("select.all", json!({})).unwrap();
    let mut h = tab_harness(app, "Home");
    for typed in ["4", "4", "1", "2", "7", "16.5"] {
        h.get_all_by_role(Role::TextInput).find(|n| n.value().is_some_and(|v| v.trim().parse::<f64>().is_ok())).expect("the font size box").focus();
        crate::test_harness::frames(&mut h, 2);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        crate::test_harness::frames(&mut h, 2);
        h.event(egui::Event::Text(typed.into()));
        crate::test_harness::frames(&mut h, 2);
        h.key_press(egui::Key::Enter);
        crate::test_harness::frames(&mut h, 3);
        let st = wordcraft_engine::cmd::format::cached_state(&h.state().session);
        assert_eq!(st.get("size").and_then(Value::as_f64), typed.parse::<f64>().ok(), "Enter applies the typed size {typed}");
        let ctx = h.ctx.clone();
        let page = h.state().canvas.shown.canvas.expect("the page is shown");
        assert!(craft::ui::runtime::focus::has(&ctx, page), "the page has the keyboard after Enter for {typed}");
    }
}

/// #11066: an explicit arrow-key selection or click in the filtered Font Size list still applies that row.
#[test]
fn an_explicit_pick_from_the_filtered_font_size_box_applies() {
    use egui::accesskit::Role;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Sample\n\nafter")), crate::Services::default());
    app.run("select.all", json!({})).unwrap();
    let mut h = tab_harness(app, "Home");
    h.get_all_by_role(Role::TextInput).find(|n| n.value().is_some_and(|v| v.trim().parse::<f64>().is_ok())).expect("the font size box").focus();
    crate::test_harness::frames(&mut h, 2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    crate::test_harness::frames(&mut h, 2);
    h.event(egui::Event::Text("1".into()));
    crate::test_harness::frames(&mut h, 2);
    h.key_press(egui::Key::ArrowDown);
    crate::test_harness::frames(&mut h, 2);
    h.key_press(egui::Key::Enter);
    crate::test_harness::frames(&mut h, 3);
    let st = wordcraft_engine::cmd::format::cached_state(&h.state().session);
    assert_eq!(st.get("size").and_then(Value::as_f64), Some(10.5));

    h.get_all_by_role(Role::TextInput).find(|n| n.value().is_some_and(|v| v.trim().parse::<f64>().is_ok())).expect("the font size box").focus();
    crate::test_harness::frames(&mut h, 2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    crate::test_harness::frames(&mut h, 2);
    h.event(egui::Event::Text("4".into()));
    crate::test_harness::frames(&mut h, 2);
    h.get_by_label("48").click();
    crate::test_harness::frames(&mut h, 3);
    let st = wordcraft_engine::cmd::format::cached_state(&h.state().session);
    assert_eq!(st.get("size").and_then(Value::as_f64), Some(48.0));
}

/// #9233: Up and Down in the focused Font Size box step the size and leave the box focused, so a second press steps again.
#[test]
fn down_in_the_font_size_box_steps_the_size_again_and_keeps_focus() {
    use egui::accesskit::Role;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Sample\n\nafter")), crate::Services::default());
    app.run("select.all", json!({})).unwrap();
    app.run("format.size", json!({"size": 12.0})).unwrap();
    let mut h = tab_harness(app, "Home");
    h.get_all_by_role(Role::TextInput).find(|n| n.value().is_some_and(|v| v.trim().parse::<f64>().is_ok())).expect("the font size box").focus();
    crate::test_harness::frames(&mut h, 2);
    let size =
        |h: &egui_kittest::Harness<'_, WordApp>| wordcraft_engine::cmd::format::cached_state(&h.state().session).get("size").and_then(Value::as_f64);
    assert_eq!(size(&h), Some(12.0));
    h.key_press(egui::Key::ArrowDown);
    crate::test_harness::frames(&mut h, 3);
    let first = size(&h).expect("a size");
    assert_ne!(first, 12.0, "one Down steps the size");
    h.key_press(egui::Key::ArrowDown);
    crate::test_harness::frames(&mut h, 3);
    let second = size(&h).expect("a size");
    assert_ne!(second, first, "a second Down steps again");
    let ctx = h.ctx.clone();
    let page = h.state().canvas.shown.canvas.expect("the page is shown");
    assert!(!craft::ui::runtime::focus::has(&ctx, page), "the box keeps the keyboard while stepping");
}

/// #9247: Up and Down in the focused Font box step the font and leave the box focused, so a second press steps again.
#[test]
fn down_in_the_font_box_steps_the_font_again_and_keeps_focus() {
    use egui::accesskit::Role;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Sample\n\nafter")), crate::Services::default());
    app.font_catalog = Some(crate::test_harness::fixed_catalog());
    app.run("select.all", json!({})).unwrap();
    let mut h = tab_harness(app, "Home");
    h.get_all(By::new().role(Role::ComboBox).label("Font"))
        .min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y))
        .expect("the ribbon font box")
        .focus();
    crate::test_harness::frames(&mut h, 2);
    let font = |h: &egui_kittest::Harness<'_, WordApp>| {
        wordcraft_engine::cmd::format::cached_state(&h.state().session).get("font").and_then(Value::as_str).map(str::to_owned)
    };
    let initial = font(&h);
    h.key_press(egui::Key::ArrowDown);
    crate::test_harness::frames(&mut h, 3);
    let first = font(&h);
    assert_ne!(first, initial, "one Down steps the font");
    h.key_press(egui::Key::ArrowDown);
    crate::test_harness::frames(&mut h, 3);
    let second = font(&h);
    assert_ne!(second, first, "a second Down steps again");
    let ctx = h.ctx.clone();
    let page = h.state().canvas.shown.canvas.expect("the page is shown");
    assert!(!craft::ui::runtime::focus::has(&ctx, page), "the box keeps the keyboard while stepping");
}

/// #9247: the wheel over the focused Font box steps the font once the wheel stops and leaves the box focused.
#[test]
fn the_wheel_in_the_font_box_steps_the_font_and_keeps_focus() {
    use egui::accesskit::Role;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Sample\n\nafter")), crate::Services::default());
    app.font_catalog = Some(crate::test_harness::fixed_catalog());
    app.run("select.all", json!({})).unwrap();
    let mut h = tab_harness(app, "Home");
    let node = h
        .get_all(By::new().role(Role::ComboBox).label("Font"))
        .min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y))
        .expect("the ribbon font box");
    node.focus();
    let at = node.rect().center();
    crate::test_harness::frames(&mut h, 2);
    let font = |h: &egui_kittest::Harness<'_, WordApp>| {
        wordcraft_engine::cmd::format::cached_state(&h.state().session).get("font").and_then(Value::as_str).map(str::to_owned)
    };
    let notch = |h: &mut egui_kittest::Harness<'_, WordApp>| {
        h.event(egui::Event::PointerMoved(at));
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
            source: egui::MouseWheelSource::Wheel,
        });
        // Long enough for the wheel gesture to end, which commits the step.
        crate::test_harness::frames(h, 8);
    };
    let initial = font(&h);
    notch(&mut h);
    let first = font(&h);
    assert_ne!(first, initial, "one notch steps the font");
    let ctx = h.ctx.clone();
    let page = h.state().canvas.shown.canvas.expect("the page is shown");
    assert!(!craft::ui::runtime::focus::has(&ctx, page), "the box keeps the keyboard while stepping");
    notch(&mut h);
    assert_ne!(font(&h), first, "a second notch steps again");
    assert!(!craft::ui::runtime::focus::has(&ctx, page), "the box keeps the keyboard after the second notch");
}

/// #9248: a stray MouseWheel event in the same frame as Enter must not keep focus in the Font Size box.
#[test]
fn enter_in_the_font_size_box_returns_focus_even_with_a_stray_wheel_event() {
    use egui::accesskit::Role;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Sample\n\nafter")), crate::Services::default());
    app.run("select.all", json!({})).unwrap();
    let mut h = tab_harness(app, "Home");
    h.get_all_by_role(Role::TextInput).find(|n| n.value().is_some_and(|v| v.trim().parse::<f64>().is_ok())).expect("the font size box").focus();
    crate::test_harness::frames(&mut h, 2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    crate::test_harness::frames(&mut h, 2);
    h.event(egui::Event::Text("15".into()));
    crate::test_harness::frames(&mut h, 2);
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, 1.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
        source: egui::MouseWheelSource::Trackpad,
    });
    h.key_press(egui::Key::Enter);
    crate::test_harness::frames(&mut h, 3);
    let st = wordcraft_engine::cmd::format::cached_state(&h.state().session);
    assert_eq!(st.get("size").and_then(Value::as_f64), Some(15.0));
    let ctx = h.ctx.clone();
    let page = h.state().canvas.shown.canvas.expect("the page is shown");
    assert!(craft::ui::runtime::focus::has(&ctx, page), "the page has the keyboard after Enter even with a stray wheel event");
}

/// #9351: wheel steps in the focused Font Size box apply each step and keep focus in the box.
#[test]
fn the_wheel_in_the_font_size_box_steps_the_size_and_keeps_focus() {
    use egui::accesskit::Role;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Sample\n\nafter")), crate::Services::default());
    app.run("select.all", json!({})).unwrap();
    let mut h = tab_harness(app, "Home");
    let node = h.get_all_by_role(Role::TextInput).find(|n| n.value().is_some_and(|v| v.trim().parse::<f64>().is_ok())).expect("the font size box");
    node.focus();
    let at = node.rect().center();
    crate::test_harness::frames(&mut h, 2);
    let size =
        |h: &egui_kittest::Harness<'_, WordApp>| wordcraft_engine::cmd::format::cached_state(&h.state().session).get("size").and_then(Value::as_f64);
    let notch = |h: &mut egui_kittest::Harness<'_, WordApp>| {
        h.event(egui::Event::PointerMoved(at));
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
            source: egui::MouseWheelSource::Wheel,
        });
        crate::test_harness::frames(h, 8);
    };
    let initial = size(&h);
    notch(&mut h);
    let first = size(&h);
    assert_ne!(first, initial, "one notch steps the font size");
    let ctx = h.ctx.clone();
    let page = h.state().canvas.shown.canvas.expect("the page is shown");
    assert!(!craft::ui::runtime::focus::has(&ctx, page), "the box keeps the keyboard while stepping");
    notch(&mut h);
    assert_ne!(size(&h), first, "a second notch steps again");
    assert!(!craft::ui::runtime::focus::has(&ctx, page), "the box keeps the keyboard after the second notch");
}

#[test]
fn table_select_menu_exposes_expand_selection() {
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    a.run("insert.table", json!({"rows": 2, "cols": 2})).unwrap();
    a.run("text.insert", json!({"text": "A1"})).unwrap();
    let mut h = tab_harness(a, "Table Layout");
    let cells = |h: &Harness| {
        let cr = h.state().session.cell_range()?;
        Some((cr.rows, cr.cols))
    };

    for expected in [((0, 0), (0, 0)), ((0, 0), (0, 1)), ((0, 1), (0, 1))] {
        click_button(&mut h, "Select");
        click_row(&mut h, "Expand Selection");
        assert_eq!(cells(&h), Some(expected), "Expand Selection should step to {expected:?}");
    }
}

/// Click `at` in `h` (using `test_harness::frame` so command state stays current) and assert that
/// the click inserts a `kind` shape in one undo step and `edit.undo` restores the prior document.
fn assert_shape_click_and_undo(h: &mut Harness, at: egui::Pos2, label: &str, kind: &str) {
    let before = h.state().session.undo_depth();
    let doc_before = serde_json::to_string(&h.state().session.doc).unwrap();
    h.event(egui::Event::PointerMoved(at));
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    crate::test_harness::frame(h);
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    crate::test_harness::frame(h);
    assert_eq!(h.state().session.undo_depth(), before + 1, "clicking {label} inserts a shape");
    let doc = serde_json::to_string(&h.state().session.doc).unwrap();
    assert!(doc.contains(&format!(r#""{kind}""#)), "{label} tile inserts a {kind} shape");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(h.state().session.undo_depth(), before, "undo removes {label} shape");
    assert_eq!(serde_json::to_string(&h.state().session.doc).unwrap(), doc_before, "undo restores document after {label}");
}

/// #4349: Insert › Shapes offers its basic shapes as a grid of tiles (5 columns, wrapping into rows),
/// not a vertical list. Each tile has an accessible name, a readable bounding box, and clicking it
/// inserts that shape into the document.
#[test]
fn the_shapes_menu_offers_its_basic_shapes_as_a_grid_of_tiles() {
    use egui::accesskit::Role;

    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Lanterns")), crate::Services::default());
    app.ui.language = "en".into();
    app.run("ui.tab", json!({"tab": "Insert"})).unwrap();
    let mut h = crate::test_harness::builder().with_max_steps(0).with_size(vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    crate::test_harness::cjk_stand_in(&h.ctx);
    crate::test_harness::frames(&mut h, 1);

    let shapes_btn = h.query_all(By::new().role(Role::Button).label("Shapes")).next().expect("a button named Shapes").rect().center();
    h.event(egui::Event::PointerMoved(shapes_btn));
    h.event(egui::Event::PointerButton { pos: shapes_btn, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    crate::test_harness::frame(&mut h);
    h.event(egui::Event::PointerButton { pos: shapes_btn, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    crate::test_harness::frames(&mut h, 2);

    let tiles = super::galleries::SHAPE_TILES;
    let found: std::collections::HashMap<String, egui::Rect> =
        h.query_all(By::new().role(Role::ListItem)).filter_map(|n| n.accesskit_node().label().map(|l| (l.to_owned(), n.rect()))).collect();
    let rects: Vec<egui::Rect> = tiles.iter().map(|&(label, _, _)| *found.get(label).unwrap_or_else(|| panic!("shape tile {label}"))).collect();

    // A grid, not a list: tiles sit side by side, wrapping into rows.
    assert_eq!(rects[0].top(), rects[1].top(), "the first two shapes share a row");
    assert!(rects[0].right() <= rects[1].left(), "side by side");
    let rows = rects.iter().map(|r| r.top().round() as i32).collect::<std::collections::BTreeSet<_>>().len();
    assert!(rows >= 2 && rows < tiles.len(), "{rows} rows for {} shapes", tiles.len());
    assert!(rects.iter().all(|r| r.width() >= 24.0 && r.height() >= 24.0), "tiles are big enough to read and hit");

    // Sample one tile through the real ribbon menu so this full UI-harness test stays under the
    // 0.5 s CI limit; all nine `(label, kind)` pairs are covered in `the_shapes_menu_inserts_every_shape_kind`.
    let &(label, kind, _) = &tiles[0];
    assert_shape_click_and_undo(&mut h, rects[0].center(), label, kind);
}

/// #4349: every entry in `SHAPE_TILES` inserts its own shape kind and undoes cleanly.
#[test]
fn the_shapes_menu_inserts_every_shape_kind() {
    use craft::ui::contract::ShowContainer as _;
    use egui::accesskit::Role;

    for &(label, kind, _) in &super::galleries::SHAPE_TILES {
        let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Lanterns")), crate::Services::default());
        let mut h = crate::test_harness::builder().with_max_steps(0).with_size(vec2(400.0, 300.0)).build_ui_state(
            |ui, app: &mut WordApp| {
                craft::ui::menu::Menu::inline("Shapes").show(ui, |ui, cx| super::galleries::shapes(ui, cx, app));
            },
            app,
        );
        crate::test_harness::frames(&mut h, 2);
        let at = h.query_all(By::new().role(Role::ListItem).label(label)).next().unwrap_or_else(|| panic!("shape tile {label}")).rect().center();
        assert_shape_click_and_undo(&mut h, at, label, kind);
    }
}

/// #11180: Insert › Page Break on the ribbon leaves the caret at the start of the new page with
/// the page still holding the keyboard, so typing goes on there at once.
#[test]
fn typing_right_after_the_page_break_button_goes_on_the_new_page() {
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Short paragraph.")), crate::Services::default());
    app.run("caret.docEnd", json!({})).unwrap();
    let mut h = tab_harness(app, "Insert");
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    crate::test_harness::frames(&mut h, 4);
    click_button(&mut h, "Page Break");
    let focus = h.state().session.sel.focus.clone();
    assert_eq!(focus, wordcraft_doc::Pos::body(2, 0), "the caret starts the paragraph after the break");
    assert_eq!(h.state_mut().session.layout().caret(&focus).map(|c| c.page), Some(1), "on the new page");
    assert!(h.state().canvas.focused(&ctx), "the page keeps the keyboard");
    h.event(egui::Event::Text("Page two".into()));
    crate::test_harness::frames(&mut h, 2);
    let text = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
    assert_eq!(text.trim_end_matches(['\r', '\n']), format!("Short paragraph.\n{}\nPage two", wordcraft_doc::para::PAGE_BREAK));
}

/// Open Home › Line and Paragraph Spacing, read its preset rows as (label, checked state) and close it again.
fn line_spacing_rows(h: &mut Harness) -> Vec<(String, Option<egui::accesskit::Toggled>)> {
    use egui::accesskit::Role;
    click_button(h, "Line and Paragraph Spacing");
    let rows: Vec<_> = h
        .query_all(By::new().predicate(|n| matches!(n.role(), Role::MenuItem | Role::MenuItemRadio | Role::MenuItemCheckBox)))
        .filter_map(|n| Some((n.accesskit_node().label()?.trim_start_matches('✓').trim().to_owned(), n.accesskit_node().toggled())))
        .filter(|(label, _)| label.parse::<f32>().is_ok())
        .collect();
    h.key_press(egui::Key::Escape);
    crate::test_harness::frames(h, 3);
    let labels: Vec<&str> = rows.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(labels, ["1", "1.15", "1.5", "2", "2.5", "3"], "the menu lists its presets: {rows:?}");
    rows
}

/// The presets the menu marks as current, by label.
fn marked_line_spacing(h: &mut Harness) -> Vec<String> {
    line_spacing_rows(h).into_iter().filter(|(_, on)| *on == Some(egui::accesskit::Toggled::True)).map(|(label, _)| label).collect()
}

/// A menu that marks no preset still reports each one as a check row that is off, so "none is current"
/// is told to assistive technology rather than left out.
fn assert_no_line_spacing_marked(h: &mut Harness, why: &str) {
    let rows = line_spacing_rows(h);
    assert!(rows.iter().all(|(_, on)| *on == Some(egui::accesskit::Toggled::False)), "{why}: {rows:?}");
}

/// #9995: Home › Line and Paragraph Spacing marks the paragraph's current spacing when it is opened
/// again after a preset is chosen from it.
#[test]
fn line_spacing_menu_marks_the_preset_just_chosen() {
    let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("One\nTwo")), crate::Services::default());
    let mut h = tab_harness(app, "Home");
    click_button(&mut h, "Line and Paragraph Spacing");
    click_row(&mut h, "2.5");
    assert_eq!(marked_line_spacing(&mut h), ["2.5"]);
    click_button(&mut h, "Line and Paragraph Spacing");
    click_row(&mut h, "1.15");
    assert_eq!(marked_line_spacing(&mut h), ["1.15"], "the mark moves with the next choice");
}

/// #9995: every preset is marked when it is the paragraph's spacing, and only it.
#[test]
fn line_spacing_menu_marks_each_preset_when_it_is_current() {
    let app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("One")), crate::Services::default());
    let mut h = tab_harness(app, "Home");
    for (v, label) in [(1.0, "1"), (1.15, "1.15"), (1.5, "1.5"), (2.0, "2"), (2.5, "2.5"), (3.0, "3")] {
        h.state_mut().run("para.lineSpacing", json!({"value": v})).unwrap();
        crate::test_harness::frames(&mut h, 2);
        assert_eq!(marked_line_spacing(&mut h), [label], "spacing {v} is marked");
    }
}

/// #9995: a paragraph in a table is laid out with its table style's spacing (Table Grid: single), so
/// that is the preset marked, not the document default (1.15); a selection that covers body text and
/// the cell, which differ, marks none.
#[test]
fn line_spacing_menu_marks_the_table_style_spacing_in_a_cell() {
    use wordcraft_doc::Pos;
    use wordcraft_engine::Selection;
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("One")), crate::Services::default());
    app.run("insert.table", json!({"rows": 1, "cols": 1})).unwrap();
    let cell = app.session.sel.focus.clone();
    assert!(cell.path.cell().is_some(), "the caret is in the new table's cell");
    // The table goes in beside the text; find the text's block.
    let text = (0..4)
        .find(|&i| app.session.doc.para(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(i)).is_some())
        .expect("the body text is still there");
    let mut h = tab_harness(app, "Home");
    assert_eq!(marked_line_spacing(&mut h), ["1"], "the cell has Table Grid's single spacing");
    h.state_mut().session.set_selection(Selection::caret(Pos::body(text, 0)));
    crate::test_harness::frames(&mut h, 2);
    assert_eq!(marked_line_spacing(&mut h), ["1.15"], "the body text has the document default");
    h.state_mut().session.set_selection(Selection { anchor: Pos::body(text, 3), focus: cell });
    crate::test_harness::frames(&mut h, 2);
    assert_no_line_spacing_marked(&mut h, "the body text and the cell differ");
}

/// #9995: the mark is the caret paragraph's spacing, so it changes as the caret moves between paragraphs.
#[test]
fn line_spacing_menu_follows_the_caret_paragraph() {
    use wordcraft_doc::Pos;
    use wordcraft_engine::Selection;
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("One\nTwo")), crate::Services::default());
    app.session.set_selection(Selection::caret(Pos::body(0, 0)));
    app.run("para.lineSpacing", json!({"value": 1.5})).unwrap();
    app.session.set_selection(Selection::caret(Pos::body(1, 0)));
    app.run("para.lineSpacing", json!({"value": 2.5})).unwrap();
    let mut h = tab_harness(app, "Home");
    assert_eq!(marked_line_spacing(&mut h), ["2.5"]);
    h.state_mut().session.set_selection(Selection::caret(Pos::body(0, 0)));
    crate::test_harness::frames(&mut h, 2);
    assert_eq!(marked_line_spacing(&mut h), ["1.5"]);
}

/// #9995: a spacing that is no preset marks none, not the nearest one: 1.16 is not 1.15. Neither is a
/// spacing given as a height in points.
#[test]
fn line_spacing_menu_marks_no_preset_for_a_custom_spacing() {
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("One")), crate::Services::default());
    app.run("para.lineSpacing", json!({"value": 1.16})).unwrap();
    let mut h = tab_harness(app, "Home");
    assert_no_line_spacing_marked(&mut h, "1.16 is a custom multiple");
    h.state_mut().run("para.lineSpacing", json!({"exactly": 1.5})).unwrap();
    crate::test_harness::frames(&mut h, 2);
    assert_no_line_spacing_marked(&mut h, "exactly 1.5 pt is not 1.5 lines");
}

/// #9995: a selection over paragraphs with different spacings marks none; once they share one, it is marked.
#[test]
fn line_spacing_menu_marks_nothing_for_mixed_paragraphs() {
    use wordcraft_doc::Pos;
    use wordcraft_engine::Selection;
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("One\nTwo")), crate::Services::default());
    app.session.set_selection(Selection::caret(Pos::body(0, 0)));
    app.run("para.lineSpacing", json!({"value": 1.5})).unwrap();
    app.session.set_selection(Selection::caret(Pos::body(1, 0)));
    app.run("para.lineSpacing", json!({"value": 2.5})).unwrap();
    app.run("select.all", json!({})).unwrap();
    let mut h = tab_harness(app, "Home");
    assert_no_line_spacing_marked(&mut h, "the selected paragraphs differ");
    h.state_mut().run("para.lineSpacing", json!({"value": 2.5})).unwrap();
    crate::test_harness::frames(&mut h, 2);
    assert_eq!(marked_line_spacing(&mut h), ["2.5"], "both paragraphs now share it");
}

/// #9995: every selected paragraph is compared with the preset itself, so two spacings that are within
/// 0.005 of each other but straddle a preset's tolerance mark nothing, whatever their order.
#[test]
fn line_spacing_menu_marks_nothing_when_one_paragraph_is_outside_the_preset() {
    use wordcraft_doc::Pos;
    use wordcraft_engine::Selection;
    for (first, second) in [(1.154, 1.158), (1.158, 1.154)] {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("One\nTwo")), crate::Services::default());
        app.session.set_selection(Selection::caret(Pos::body(0, 0)));
        app.run("para.lineSpacing", json!({"value": first})).unwrap();
        app.session.set_selection(Selection::caret(Pos::body(1, 0)));
        app.run("para.lineSpacing", json!({"value": second})).unwrap();
        app.run("select.all", json!({})).unwrap();
        let mut h = tab_harness(app, "Home");
        assert_no_line_spacing_marked(&mut h, &format!("{first} and {second}: 1.158 is not 1.15"));
    }
}

/// #3943: showing a ribbon tab only shows its fields. A value outside a field's range (a −1000 pt
/// indent, a column wider than 22 mm) stays as it is: no edit, no undo step, until the person changes it.
#[test]
fn showing_a_ribbon_tab_leaves_values_outside_a_fields_range_alone() {
    let show = |a: crate::WordApp| app_harness(a, vec2(2560.0, 900.0));
    // Layout › Paragraph: a −1000 pt left indent (the field's range starts at −792 pt).
    let mut a = crate::WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    a.run("text.insert", json!({"text": "Indented"})).unwrap();
    a.run("para.indents", json!({"left": -1000.0, "right": -900.0})).unwrap();
    // Spacing above the field's 1584 pt limit, as a file can hold it (set on the document, as a command would clamp it).
    let at = a.session.sel.focus.clone();
    let props = &mut a.session.doc.para_mut(at.story, &at.path).expect("paragraph").props;
    (props.space_before, props.space_after) = (Some(2000.0), Some(3000.0));
    a.run("ui.tab", json!({"tab": "Layout"})).unwrap();
    let (undo, rev) = (a.session.undo_depth(), a.session.rev());
    let h = show(a);
    let para = h.state().session.doc.para_at(&h.state().session.sel.focus).map(|p| (p.props.indent_left, p.props.indent_right));
    assert_eq!(para, Some((Some(-1000.0), Some(-900.0))), "the indents are as they were");
    let spacing = h.state().session.doc.para_at(&h.state().session.sel.focus).map(|p| (p.props.space_before, p.props.space_after));
    assert_eq!(spacing, Some((Some(2000.0), Some(3000.0))), "the spacing is as it was");
    assert_eq!((h.state().session.undo_depth(), h.state().session.rev()), (undo, rev), "no edit, no undo step");

    // Table Layout › Cell Size: a column wider than 22 mm, with millimetres as the unit.
    let mut a = crate::WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    a.run("file.options", json!({"units": "millimeters"})).unwrap();
    a.run("insert.table", json!({"rows": 2, "cols": 2})).unwrap();
    a.run("table.columnWidth", json!({"width": 100.0})).unwrap();
    a.run("ui.tab", json!({"tab": "Table Layout"})).unwrap();
    let widths = |a: &crate::WordApp| {
        let story = a.session.sel.focus.story;
        a.session.sel.focus.path.cell().and_then(|(tp, _, _)| a.session.doc.table(story, &tp).map(|t| t.grid.clone()))
    };
    let (before, undo, rev) = (widths(&a), a.session.undo_depth(), a.session.rev());
    assert!(before.as_ref().is_some_and(|g| g.iter().any(|w| *w > 70.0)), "a column wider than 22 mm: {before:?}");
    let h = show(a);
    assert_eq!(widths(h.state()), before, "the column keeps its width");
    assert_eq!((h.state().session.undo_depth(), h.state().session.rev()), (undo, rev), "no edit, no undo step");
}
