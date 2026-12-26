use super::cursor::caret_color_at;
use super::pages::view_key;
use super::*;
use crate::table_resize::tests::{H, screen, steps};
// Frames go through the app's input hook (`embed::before_input`) as in the app: command states, fired commands and
// focus requests reach the runtime only that way (`test_harness::frame`).
use crate::test_harness::AppFrames as _;
use std::collections::HashSet;

/// Rests the pointer for as long as the framework's tooltip waits before it shows a tool's tip
/// (`tooltip::DELAY`, the framework's look), at the harness's configured step time (`predicted_dt`).
fn rest_for_tip(h: &mut H) {
    let step_dt = f64::from(h.ctx.input(|i| i.predicted_dt));
    assert!(step_dt > 0.0, "harness step_dt must be positive, got {step_dt}");
    let frames = (craft::ui::contract::tooltip::DELAY / step_dt).ceil() as usize + 3;
    steps(h, frames);
}

mod markup;
mod overlays;

/// A double-click in the body while editing a header closes the header and ends the gesture.
#[test]
fn double_clicking_body_while_editing_header_clears_drag_state() {
    use egui::{Event, PointerButton};

    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Body text")), Default::default());
    app.run("insert.header", json!({"text": "Header text"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    let caret = h.state_mut().session.layout().caret(&Pos::body(0, 0)).expect("body text caret");
    let at = page_to_screen(h.state_mut(), caret.page, caret.x as f32, caret.top + caret.height * 0.5).expect("body text is on screen");
    let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Default::default() };
    h.event(Event::PointerMoved(at));
    for click in 0..2 {
        h.event(button(true));
        h.app_frame();
        if click == 1 {
            assert!(h.state().canvas.dragging, "the second press starts the gesture");
            assert!(h.state().canvas.unit_drag.is_none(), "the header switch disables word dragging");
        }
        h.event(button(false));
        h.app_frame();
        if click == 0 {
            h.app_frame();
        }
    }
    assert_eq!(h.state().session.sel.focus.story, StoryRef::Body, "the double-click closes the header");
    assert!(!h.state().canvas.dragging, "the press/release gesture has ended");
    assert!(h.state().canvas.column_drag.is_none(), "column drag state has ended");
    assert!(h.state().canvas.unit_drag.is_none(), "unit drag state has ended");
}

/// #3931: while Insert › Table's grid asks for a preview the page is laid out with that
/// table; the document, its revision and undo history stay as they were, and without a
/// request the page is the document's own again.
#[test]
fn the_page_shows_the_table_the_grid_previews() {
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Lanterns")), crate::Services::default());
    let cells = |l: &DocLayout| l.index.keys().filter(|(st, p)| *st == StoryRef::Body && p.0.len() == 4).count();
    let (doc, rev) = (app.session.doc.clone(), app.session.rev());
    app.canvas.table_preview = Some((2, 3));
    assert_eq!(cells(&shown_layout(&mut app)), 6);
    assert_eq!(app.canvas.table_preview, None, "a request lasts one frame");
    assert_eq!((&app.session.doc, app.session.rev(), app.session.can_undo()), (&doc, rev, false));
    app.canvas.table_preview = Some((2, 3));
    let again = shown_layout(&mut app);
    app.canvas.table_preview = Some((2, 3));
    assert!(std::sync::Arc::ptr_eq(&again, &shown_layout(&mut app)), "a still pointer reuses the preview");
    assert_eq!(cells(&shown_layout(&mut app)), 0, "no request: the document's own page");
}

#[test]
fn cached_page_bodies_reuses_buffer_for_same_layout_and_rebuilds_on_change() {
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Lanterns")), crate::Services::default());
    let layout_a = app.session.layout();
    let first = app.canvas.cached_page_bodies(&layout_a);
    let second = app.canvas.cached_page_bodies(&layout_a);
    assert!(std::rc::Rc::ptr_eq(&first, &second), "same DocLayout reuses cached bodies Rc");
    assert_eq!(first.len(), layout_a.pages.len());

    app.run("insert.header", json!({"text": "Header marker."})).unwrap();
    let layout_b = app.session.layout();
    assert!(!Arc::ptr_eq(&layout_a, &layout_b));
    let third = app.canvas.cached_page_bodies(&layout_b);
    assert!(!std::rc::Rc::ptr_eq(&first, &third), "new DocLayout rebuilds cached bodies");
    assert_eq!(third.len(), layout_b.pages.len());
}

/// #3931 review: the preview's pages are drawn from the copy they were laid out from. The
/// table moves "Kites" down a block, so the document's own block there is not its paragraph.
#[test]
fn the_previewed_pages_are_drawn_from_the_previewed_document() {
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Lanterns\nKites")), crate::Services::default());
    app.session.run("caret.end", &json!({})).unwrap();
    app.canvas.table_preview = Some((2, 2));
    let layout = shown_layout(&mut app);
    let text = |doc: &wordcraft_doc::Document, story, path| doc.para(story, path).map(|p| p.text.clone());
    let mut kites = 0;
    for it in layout.pages.iter().flat_map(|p| &p.items) {
        let Placed::Lines { story, path, .. } = it else { continue };
        let shown = text(page_doc(&app), *story, path);
        assert!(shown.is_some(), "{path:?} names a paragraph of the drawn document");
        kites += usize::from(shown.as_deref() == Some("Kites"));
    }
    assert_eq!(kites, 1, "Kites is drawn as itself");
    assert_eq!(shown_layout(&mut app).index, app.session.layout().index);
    assert!(std::ptr::eq(page_doc(&app), &app.session.doc), "no preview: the document's own pages");
}

/// #3931 review: with a selection the table replaces it in the copy, so the page draws the
/// copy's caret, in the table, and no selection: the document's selection names text that has
/// moved in the preview's layout.
#[test]
fn the_preview_draws_the_copy_caret_and_selection() {
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Lanterns\nKites")), crate::Services::default());
    app.session.sel = wordcraft_engine::Selection { anchor: Pos::body(0, 3), focus: Pos::body(1, 2) };
    app.canvas.table_preview = Some((2, 2));
    let layout = shown_layout(&mut app);
    let sel = preview_sel(&app).expect("the preview's selection").clone();
    assert!(sel.is_collapsed(), "the table took the selection's place");
    assert_ne!(sel, app.session.sel);
    let c = layout.caret_on(&sel.focus, 0).expect("the caret is on the preview's page");
    assert!(layout.pages[c.page].items.iter().any(|it| matches!(it, Placed::Lines { path, .. } if path.0.len() == 4 && *path == sel.focus.path)));
    assert!(sel.focus.path.cell().is_some(), "the caret is in the table");
    assert_eq!(shown_layout(&mut app).index, app.session.layout().index);
    assert!(preview_sel(&app).is_none(), "no preview: the document's own selection");
}

/// #3931 review: the preview is laid out again when the caret moves or the view changes with
/// the grid still hovered, so the page shows the table where a click would put it, at the
/// view's width.
#[test]
fn the_preview_follows_the_caret_and_the_view() {
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Lanterns\nKites")), crate::Services::default());
    let tables =
        |l: &DocLayout| l.index.keys().filter(|(st, p)| *st == StoryRef::Body && p.0.len() == 4).map(|(_, p)| p.0[0]).collect::<HashSet<u32>>();
    app.session.run("caret.docEnd", &json!({})).unwrap();
    app.canvas.table_preview = Some((2, 2));
    let at_end = tables(&shown_layout(&mut app));
    app.session.run("caret.docStart", &json!({})).unwrap();
    app.canvas.table_preview = Some((2, 2));
    let at_start = tables(&shown_layout(&mut app));
    assert_ne!(at_start, at_end, "the caret moved: so did the table");
    let (_, _, fresh) = app.session.preview_layout("insert.table", &json!({"rows": 2, "cols": 2})).unwrap();
    assert_eq!(at_start, tables(&fresh));
    app.session.view.mode = wordcraft_layout::ViewMode::Web;
    app.session.view.web_width = 300.0;
    app.canvas.table_preview = Some((2, 2));
    let web = shown_layout(&mut app);
    assert_eq!(web.pages[0].w, app.session.layout().pages[0].w, "laid out at the Web view's width");
}

/// #2545: notes belong to the body editing context, not the faded header/footer context.
#[test]
fn editing_notes_keeps_the_body_and_active_note_opaque() {
    use wordcraft_layout::display::{Draw, page_display};
    for command in ["references.footnote", "references.endnote"] {
        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Body marker.")), Default::default());
        app.run(command, json!({"text": "Note marker."})).unwrap();
        let note = app.session.sel.focus.story;
        assert!(matches!(part_kind(&app, note), Some(PartKind::Footnote | PartKind::Endnote)));
        app.run("insert.header", json!({"text": "Header marker."})).unwrap();
        let header = app.session.sel.focus.story;
        for story in [note, StoryRef::Body, header] {
            app.session.sel = wordcraft_engine::Selection::caret(app.session.doc.end_of(story));
            let layout = app.session.layout();
            for dark in [false, true] {
                app.session.view.dark_mode = dark;
                let opts = page_render_options(&app, dims_body(&app, &layout));
                let draws = page_display(&app.session.doc, &layout.pages[0], &opts.display);
                for marker in ["Body", "Note", "Header"] {
                    let alphas: Vec<f32> = draws
                        .iter()
                        .filter_map(|d| match d {
                            Draw::Glyphs { text, alpha, .. } if text.contains(marker) => Some(*alpha),
                            _ => None,
                        })
                        .collect();
                    assert!(!alphas.is_empty(), "{command}: {marker} is drawn");
                    let active = if marker == "Header" { story == header } else { story != header };
                    assert!(
                        alphas.iter().all(|a| if active { *a == 1.0 } else { *a > 0.0 && *a < 1.0 }),
                        "{command}, {story:?}, dark={dark}, {marker}: {alphas:?}"
                    );
                }
            }
        }
    }
}

/// #2177: only a link to a program-made hidden bookmark hides its name in the hover tip.
#[test]
fn hover_tip_hides_generated_bookmark_names_only() {
    assert!(is_generated_bookmark_link("#_Toc123456"));
    assert!(is_generated_bookmark_link("#_Ref42"));
    assert!(!is_generated_bookmark_link("#Chapter1"));
    assert!(!is_generated_bookmark_link("https://example.com/_x"));
    assert!(!is_generated_bookmark_link(""));
}

/// #299: the caret is black on light backgrounds and white on dark ones, whatever the UI
/// theme: on white paper, a dark page colour, a dark page (Switch Modes) and a highlight.
#[test]
fn caret_contrasts_with_what_lies_under_it() {
    use wordcraft_doc::props::Rgb;
    assert_eq!(caret_contrast(Rgb::WHITE), Color32::BLACK);
    assert_eq!(caret_contrast(Rgb::BLACK), Color32::WHITE);
    assert_eq!(caret_contrast(Rgb(0xFF, 0xFF, 0x00)), Color32::BLACK, "yellow highlight");
    assert_eq!(caret_contrast(Rgb(0x00, 0x00, 0x80)), Color32::WHITE, "dark blue");
    assert_eq!(caret_contrast(Rgb(0x33, 0x33, 0x33)), Color32::WHITE, "dark paper");
    assert_eq!(caret_contrast(Rgb(0xC0, 0xC0, 0xC0)), Color32::BLACK, "light grey");

    let doc = wordcraft_doc::Document::from_text("Hello WordCraft");
    let mut a = WordApp::new(wordcraft_engine::Session::new(doc), Default::default());
    let at = |a: &mut WordApp, off: usize| {
        let layout = a.session.layout();
        let c = layout.caret_on(&Pos::body(0, off), 0).unwrap();
        let view = view_key(a, false, None);
        caret_color_at(a, &layout, c.page, c.x, c.top + c.height / 2.0, view, false)
    };
    assert_eq!(at(&mut a, 2), Color32::BLACK, "white paper");
    a.run("design.pageColor", json!({"color": "#102040"})).unwrap();
    assert_eq!(at(&mut a, 2), Color32::WHITE, "dark page colour");
    a.run("design.pageColor", json!({})).unwrap();
    assert_eq!(at(&mut a, 2), Color32::BLACK, "page colour removed");
    a.session.view.dark_mode = true;
    assert_eq!(at(&mut a, 2), Color32::WHITE, "dark page");
    a.session.view.dark_mode = false;
    a.run("select.text", json!({"text": "Hello"})).unwrap();
    a.run("format.highlight", json!({"color": "black"})).unwrap();
    assert_eq!(at(&mut a, 2), Color32::WHITE, "inside a black highlight");
    assert_eq!(at(&mut a, 9), Color32::BLACK, "past it");
    assert_eq!(at(&mut a, 2), Color32::WHITE, "again, from the cache");
}

/// Read Mode › View › Page Color: the reading columns are drawn on white, sepia or a dark
/// page, in place of the document's page color; other views keep the page color.
#[test]
fn read_mode_page_color_sets_the_reading_paper() {
    use wordcraft_doc::props::Rgb;
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hello WordCraft")), Default::default());
    a.run("design.pageColor", json!({"color": "#102040"})).unwrap();
    let paper = |a: &WordApp| page_render_options(a, false).paper_of(&a.session.doc);
    assert_eq!(paper(&a), Rgb(0x10, 0x20, 0x40), "Print Layout shows the page color");
    let print_key = view_key(&a, false, None);
    a.run("view.readMode", json!({})).unwrap();
    assert_eq!(paper(&a), Rgb::WHITE, "None: white, the page color ignored");
    let none_key = view_key(&a, false, None);
    a.run("view.readPageColor", json!({"value": "sepia"})).unwrap();
    assert_eq!(paper(&a), wordcraft_render::SEPIA_PAPER);
    assert!(!page_render_options(&a, false).dark, "Sepia keeps the text's colors");
    let sepia_key = view_key(&a, false, None);
    a.run("view.readPageColor", json!({"value": "inverse"})).unwrap();
    assert!(page_render_options(&a, false).dark);
    let d = wordcraft_render::DARK_PAPER;
    assert_eq!(paper(&a), Rgb(d, d, d));
    let inverse_key = view_key(&a, false, None);
    let keys = [print_key, none_key, sepia_key, inverse_key];
    for (i, k) in keys.iter().enumerate() {
        assert!(!keys[..i].contains(k), "each paper has its own view key");
    }
    a.run("view.printLayout", json!({})).unwrap();
    assert_eq!(paper(&a), Rgb(0x10, 0x20, 0x40), "leaving Read Mode brings the page color back");
    assert!(!page_render_options(&a, false).dark);
    // With Switch Modes on, Read Mode's paper still follows the Page color, which is kept from
    // the last entry: Inverse is dark, None is white and Sepia is sepia.
    a.session.view.dark_mode = true;
    a.run("view.readMode", json!({})).unwrap();
    assert!(page_render_options(&a, false).dark, "Inverse is kept");
    a.run("view.readPageColor", json!({"value": "none"})).unwrap();
    assert!(!page_render_options(&a, false).dark);
    assert_eq!(paper(&a), Rgb::WHITE);
    a.run("view.readPageColor", json!({"value": "sepia"})).unwrap();
    assert_eq!(paper(&a), wordcraft_render::SEPIA_PAPER);
    a.run("view.printLayout", json!({})).unwrap();
    assert!(page_render_options(&a, false).dark, "Print Layout keeps Switch Modes");
}

/// What the canvas draws over the pages (ink, object drag previews, table drag arrows) and the
/// paper drawn under a page before its raster follow Read Mode's Page color, not Switch Modes.
#[test]
fn drawing_over_the_pages_follows_the_read_mode_page_color() {
    use wordcraft_doc::props::Rgb;
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hello WordCraft")), Default::default());
    a.run("design.pageColor", json!({"color": "#102040"})).unwrap();
    let blank = |a: &WordApp| page_render_options(a, false).blank_paper();
    let grey = Rgb(wordcraft_render::DARK_PAPER, wordcraft_render::DARK_PAPER, wordcraft_render::DARK_PAPER);
    a.session.view.dark_mode = true;
    assert!(dark_page(&a), "Switch Modes in Print Layout");
    assert_eq!(blank(&a), grey);
    a.run("view.readMode", json!({})).unwrap();
    assert!(!dark_page(&a), "None in Read Mode, with Switch Modes on");
    assert_eq!(blank(&a), Rgb::WHITE);
    a.run("view.readPageColor", json!({"value": "sepia"})).unwrap();
    assert!(!dark_page(&a));
    assert_eq!(blank(&a), wordcraft_render::SEPIA_PAPER);
    a.session.view.dark_mode = false;
    a.run("view.readPageColor", json!({"value": "inverse"})).unwrap();
    assert!(dark_page(&a), "Inverse in Read Mode, with Switch Modes off");
    assert_eq!(blank(&a), grey);
    a.run("view.printLayout", json!({})).unwrap();
    assert!(!dark_page(&a));
    assert_eq!(blank(&a), Rgb::WHITE, "the paper under the raster, not the page color");
}

/// #8019: at 1440 x 900 Read Mode lays out several narrow columns (v0.19.1: 4), not the two the body
/// text's measure gave after the port.
#[test]
fn read_mode_lays_out_several_columns_at_1440() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hello WordCraft")), Default::default());
    a.run("view.readMode", json!({})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    h.run_steps(4);
    let px = ReadingView::screen_scale(1.0) * h.state().session.view.read_width;
    assert!(px > 0.0 && 4.0 * px < 1440.0, "columns {px} px wide: four do not fit");
}

/// #8019: the page-turn row (position and Edit Document) sits in the bottom-right quadrant, as in v0.19.1,
/// not at the bottom left where craft's row starts.
#[test]
fn read_mode_pager_is_at_the_bottom_right() {
    use egui_kittest::kittest::Queryable;
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hello WordCraft")), Default::default());
    a.run("view.readMode", json!({})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    h.run_steps(4);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440.0, 900.0));
    for label in ["Edit Document", "1 / 1"] {
        let r = h.get_all_by_label(label).last().unwrap().rect();
        assert!(r.center().x > screen.center().x && r.center().y > screen.center().y, "{label} at {r:?}: not bottom right");
    }
}

/// Read Mode keeps its reading size and the column turned to from frame to frame: the body's measuring run, offered
/// less room than the real one, settles nothing, so the columns aren't laid out again for another height each frame
/// and the view doesn't slide back a column at a time. Each frame here measures the page 24 points shorter first, as
/// the shell measures its slots.
#[test]
fn read_mode_keeps_its_place_from_frame_to_frame() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text(&"Reading pages. ".repeat(2000))), Default::default());
    a.run("view.readMode", json!({})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            let mut shorter = ui.available_rect_before_wrap();
            shorter.max.y -= 24.0;
            ui.scope_builder(egui::UiBuilder::new().sizing_pass().max_rect(shorter), |ui| super::show(app, ui));
            app.ui(ui);
        },
        a,
    );
    h.run_steps(6);
    let size = |h: &mut H| (h.state().session.view.read_width, h.state().session.view.read_height);
    let settled = size(&mut h);
    let fresh = wordcraft_engine::ViewState::default();
    assert_ne!(settled, (fresh.read_width, fresh.read_height), "the window settled the reading size");
    {
        let app = h.state_mut();
        let laid = app.session.layout();
        assert!(reading::reading_page_start(&laid, 12).is_some(), "the text runs past column 12");
        app.canvas.reading.column = 12;
        app.canvas.read_first_visible = reading::reading_page_start(&laid, 12);
    }
    for _ in 0..6 {
        h.run_steps(1);
        assert_eq!(size(&mut h), settled, "the reading size holds");
        assert_eq!(h.state().canvas.reading.column, 12, "the column turned to holds");
    }
}

/// #299: the caret's colour is worked out only when the caret is drawn: with text selected
/// there is no caret, so the page's draw list isn't built for it.
#[test]
fn caret_colour_is_not_worked_out_while_the_caret_is_hidden() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Hello WordCraft")), Default::default());
    a.run("select.text", json!({"text": "Hello"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    h.run_steps(4);
    assert!(h.state().canvas.caret_bg.is_none(), "no caret, no colour lookup");
}

/// Show revisions in balloons: a document whose only revision is a deletion gets the markup
/// area for its balloon; the other modes have nothing to show there, and neither does the view
/// while the Comments pane is open.
#[test]
fn a_deletion_alone_opens_the_markup_area_when_revisions_go_in_balloons() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("document.setText", json!({"text": "keep gone"})).unwrap();
    a.run("review.trackChanges", json!({"value": true})).unwrap();
    a.run("select.range", json!({"anchor": {"block": 0, "off": 5}, "focus": {"block": 0, "off": 9}})).unwrap();
    a.run("text.delete", json!({})).unwrap();
    assert_eq!(markup_width(&a), 0.0, "comments and formatting only: nothing to show");
    a.run("review.trackingOptions", json!({"balloons": "revisions"})).unwrap();
    assert!(markup_width(&a) > 0.0, "the deletion's balloon needs the markup area");
    a.run("view.commentsPane", json!({"value": true})).unwrap();
    assert_eq!(markup_width(&a), 0.0);
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    a.run("review.trackingOptions", json!({"insertionsDeletions": false})).unwrap();
    assert_eq!(markup_width(&a), 0.0, "deletions not shown at all");
}

/// #549: double-click a word and drag: the selection grows by whole words; triple-click and
/// drag: by whole paragraphs (Word's behaviour).
#[test]
fn multi_click_drag_extends_by_units() {
    use egui::{Event, PointerButton};
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Alpha beta gamma delta\rSecond para\rThird para"})).unwrap();
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    let screen = |h: &mut H, pos: Pos| {
        let c = h.state_mut().session.layout().caret(&pos).expect("caret");
        page_to_screen(h.state_mut(), c.page, c.x + 1.0, c.top + c.height / 2.0).expect("on screen")
    };
    let button = |at: Pos2, pressed: bool| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Default::default() };
    let multi_drag = |h: &mut H, from: Pos2, to: Pos2, clicks: usize| {
        h.event(Event::PointerMoved(from));
        for i in 0..clicks {
            h.event(button(from, true));
            h.app_frame();
            if i + 1 < clicks {
                h.event(button(from, false));
                h.app_frame();
            }
        }
        for k in 1..=4 {
            h.event(Event::PointerMoved(from + (to - from) * (k as f32 / 4.0)));
            h.app_frame();
        }
        h.event(button(to, false));
        for _ in 0..3 {
            h.app_frame();
        }
    };
    // Double-click inside "beta", drag into "gamma": "beta gamma " is selected.
    let (from, to) = (screen(&mut h, Pos::body(0, 8)), screen(&mut h, Pos::body(0, 13)));
    multi_drag(&mut h, from, to, 2);
    let (s, e) = h.state().session.sel.ordered();
    assert_eq!((s, e), (Pos::body(0, 6), Pos::body(0, 17)), "whole words");
    // Let the double-click time pass, then triple-click the second paragraph and drag into the third.
    for _ in 0..40 {
        h.app_frame();
    }
    let (from, to) = (screen(&mut h, Pos::body(1, 3)), screen(&mut h, Pos::body(2, 2)));
    multi_drag(&mut h, from, to, 3);
    let sel = h.state().session.sel.clone();
    assert_eq!((sel.anchor, sel.focus), (Pos::body(1, 0), Pos::body(2, 10)), "whole paragraphs");
    // A plain double-click (no drag) still selects just the word.
    h.state_mut().run("select.collapse", json!({})).unwrap();
    for _ in 0..40 {
        h.app_frame();
    }
    let at = screen(&mut h, Pos::body(0, 1));
    multi_drag(&mut h, at, at, 2);
    let (s, e) = h.state().session.sel.ordered();
    assert_eq!((s, e), (Pos::body(0, 0), Pos::body(0, 6)));
}

/// #3880: the status bar names the page being looked at. With the caret scrolled out of view, that
/// is the page at the top of the window; while the caret is on screen, its page.
#[test]
fn the_status_bar_names_the_page_in_view_not_only_the_caret_page() {
    use egui_kittest::kittest::Queryable;
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    for _ in 0..11 {
        a.run("text.insert", json!({"text": "Page text"})).unwrap();
        a.run("layout.break", json!({"kind": "page"})).unwrap();
    }
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    a.run("caret.docStart", json!({})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    assert_eq!(h.state_mut().session.layout().pages.len(), 12);
    let caret_page_label = "Page 1 of 12";
    assert!(h.query_by_label(caret_page_label).is_some(), "the caret is on page 1 and in view");
    assert!(h.state().canvas.page_rects().any(|(page, _)| page == 0), "page 1 is on screen");
    // Scroll to page 9 without touching the caret.
    let (rev, sel) = (h.state().session.rev(), h.state().session.sel.clone());
    h.state_mut().canvas.view.go_to(8);
    for _ in 0..4 {
        h.app_frame();
    }
    assert!(h.state().canvas.view.offset.1 > 0.0, "the view scrolled down");
    // The page the window shows at its top is the one the status bar names, whatever the caret's page is.
    let top = h.state().canvas.page_rects().min_by(|a, b| a.1.min.y.abs().total_cmp(&b.1.min.y.abs())).map(|(page, _)| page);
    assert_eq!(top, Some(8), "the window shows page 9 at its top");
    assert!(h.query_by_label(caret_page_label).is_none(), "the status bar no longer names the caret's page");
    assert!(h.query_by_label(&format!("Page {} of 12", top.unwrap_or(0) + 1)).is_some(), "it names the page in view");
    assert_eq!((h.state().session.rev(), &h.state().session.sel), (rev, &sel), "scrolling changes neither the document nor the selection");
}

/// `viewed_page`: the caret's page while any of its line is on screen, else the window's top page.
#[test]
fn the_page_in_view_follows_the_caret_while_it_is_on_screen() {
    let tops: Vec<f64> = (0..4).map(|i| f64::from(i) * 110.0).collect();
    let rects: Vec<craft::behavior::kurbo::Rect> = tops.iter().map(|&y| craft::behavior::kurbo::Rect::new(0.0, y, 80.0, y + 100.0)).collect();
    let layout = craft::pages::layout::PagedLayout { rects, size: Default::default(), columns: 1, bands: vec![(0.0, 100.0); 4] };
    // The window's top edge in the layout's coordinates.
    let scrolled = |top: f64| top;
    let caret = |page: usize, y: f64| Some((page, tops[page] + y, tops[page] + y + 10.0));
    // Window 0..150 shows page 0 and the top of page 1.
    assert_eq!(viewed_page(caret(1, 5.0), scrolled(0.0), &layout, 150.0), 1, "the caret is on screen, on page 1");
    assert_eq!(viewed_page(caret(0, 5.0), scrolled(0.0), &layout, 150.0), 0);
    // Scrolled to page 3: the caret on page 0 is off screen.
    assert_eq!(viewed_page(caret(0, 5.0), scrolled(330.0), &layout, 100.0), 3);
    assert_eq!(viewed_page(None, scrolled(220.0), &layout, 100.0), 2, "no caret: the top page");
    assert_eq!(viewed_page(caret(2, 90.0), scrolled(330.0), &layout, 100.0), 3, "a caret just above the window is not in view");
}

/// Two Up centres the shorter page of a spread: the next spread's shorter first page starts lower than its row, and
/// the gap to the page above is measured to the row's top, so a visible sliver of page 0 still counts (#7149).
#[test]
fn the_page_in_view_measures_to_the_next_spreads_top() {
    use craft::behavior::kurbo::Size;
    use craft::pages::layout::{LayoutOptions, PageDisplay, PageSpacing, place_pages};
    // Heights 100,100 | 100,200: the taller page of the second spread sits higher than its shorter neighbour.
    let sizes = [Size::new(80.0, 100.0), Size::new(80.0, 100.0), Size::new(80.0, 100.0), Size::new(80.0, 200.0)];
    let spacing = PageSpacing { gap: 10.0, margin: 0.0, side: 0.0, white_space_pad: 0.0, seam: 1.0 };
    let options = LayoutOptions { display: PageDisplay::TwoUp, cover: false, ..LayoutOptions::WORD };
    let layout = place_pages(&sizes, 1.0, Size::new(400.0, 400.0), &options, &spacing);
    assert!(layout.rects[2].y0 > layout.rects[3].y0, "the shorter page is centred below the row's top");
    let row_end = layout.rects[0].y1;
    let at = |shown: f64| row_end - shown;
    assert_eq!(viewed_page(None, at(spacing.gap * 2.0), &layout, 100.0), 0, "more than the gap of the first spread shows");
    assert_eq!(viewed_page(None, at(spacing.gap / 2.0), &layout, 100.0), 2, "less than the gap is a sliver");
}

/// #856: the left margin beside body text is Word's selection bar. A click selects the line,
/// a double-click the paragraph, a triple-click (or Ctrl/⌘+click) the document; dragging
/// selects whole lines and Shift+click extends by lines.
#[test]
fn selection_bar_clicks_select_lines() {
    use egui::{Event, Modifiers, PointerButton};
    let long = "The quick brown fox jumps over the lazy dog. ".repeat(8);
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": format!("{}\rSecond para\rThird para", long.trim_end())})).unwrap();
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    // A point in the left margin beside the line `li` lines below the one holding `pos`.
    let margin = |h: &mut H, pos: Pos, li: f32| {
        let c = h.state_mut().session.layout().caret(&pos).expect("caret");
        page_to_screen(h.state_mut(), c.page, 30.0, c.top + c.height * (li + 0.5)).expect("on screen")
    };
    let line_start = |h: &mut H, at: Pos2| {
        let placed = h.state().canvas.shown.pages.iter().find(|p| p.rect.contains(at)).expect("page").clone();
        let p = placed.to_page(at);
        let layout = h.state_mut().session.layout();
        layout.selection_bar_at(placed.page, p.x as f32, p.y as f32).expect("in the selection bar")
    };
    let span = |h: &mut H, pos: &Pos| h.state_mut().session.layout().line_span(pos, 0).expect("line");
    let button = |at: Pos2, pressed: bool, modifiers: Modifiers| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers };
    let clicks_drag = |h: &mut H, from: Pos2, to: Pos2, clicks: usize, mods: Modifiers| {
        h.event(Event::PointerMoved(from));
        for i in 0..clicks {
            h.event(button(from, true, mods));
            h.app_frame();
            if i + 1 < clicks {
                h.event(button(from, false, mods));
                h.app_frame();
            }
        }
        for k in 1..=4 {
            h.event(Event::PointerMoved(from + (to - from) * (k as f32 / 4.0)));
            h.app_frame();
        }
        h.event(button(to, false, mods));
        for _ in 0..3 {
            h.app_frame();
        }
    };
    let pause = |h: &mut H| {
        for _ in 0..40 {
            h.app_frame();
        }
    };
    // Click beside the second line: that whole line is selected, not a caret at its start.
    let at = margin(&mut h, Pos::body(0, 0), 1.0);
    let l2 = line_start(&mut h, at);
    assert!(l2.off > 0 && l2.path == wordcraft_doc::Path::top(0));
    clicks_drag(&mut h, at, at, 1, Modifiers::NONE);
    let (_, l2_end, _) = span(&mut h, &l2);
    assert_eq!(h.state().session.sel.ordered(), (l2.clone(), l2_end.clone()), "the line");
    // Double-click: the paragraph, mark included.
    pause(&mut h);
    clicks_drag(&mut h, at, at, 2, Modifiers::NONE);
    assert_eq!(h.state().session.sel.ordered(), (Pos::body(0, 0), Pos::body(1, 0)), "the paragraph");
    // Triple-click: the whole document.
    pause(&mut h);
    clicks_drag(&mut h, at, at, 3, Modifiers::NONE);
    assert_eq!(h.state().session.sel.ordered(), (Pos::body(0, 0), Pos::body(2, 10)), "everything");
    // Drag from beside the first line down past the third: three whole lines.
    pause(&mut h);
    let (from, to) = (margin(&mut h, Pos::body(0, 0), 0.0), margin(&mut h, Pos::body(0, 0), 2.0));
    let l3 = line_start(&mut h, to);
    clicks_drag(&mut h, from, to, 1, Modifiers::NONE);
    let (_, l3_end, _) = span(&mut h, &l3);
    let sel = h.state().session.sel.clone();
    assert_eq!((sel.anchor, sel.focus), (Pos::body(0, 0), l3_end), "three lines");
    // Shift+click beside "Second para" extends by lines, to that paragraph's mark.
    pause(&mut h);
    let second = margin(&mut h, Pos::body(1, 0), 0.0);
    h.event(Event::ModifiersChanged(Modifiers::SHIFT));
    h.app_frame();
    clicks_drag(&mut h, second, second, 1, Modifiers::SHIFT);
    h.event(Event::ModifiersChanged(Modifiers::default()));
    h.app_frame();
    let sel = h.state().session.sel.clone();
    assert_eq!((sel.anchor, sel.focus), (Pos::body(0, 0), Pos::body(2, 0)), "extended by lines");
    // Hovering the bar shows the arrow, not the I-beam.
    h.event(Event::PointerMoved(at));
    h.app_frame();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Default);
}

/// A right-to-left paragraph's selection bar is the right margin; the left margin beside it
/// is nothing special (a click there is the caret's).
#[test]
fn selection_bar_of_a_right_to_left_paragraph_is_on_the_right() {
    use egui::{Event, PointerButton};
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "First para\r\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{5e9}\u{5dc}\u{5d5}\u{5dd}\rThird para"})).unwrap();
    a.run("caret.set", json!({"pos": serde_json::to_value(Pos::body(1, 0)).unwrap()})).unwrap();
    a.run("para.rtl", json!({})).unwrap();
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    let c = h.state_mut().session.layout().caret(&Pos::body(1, 0)).expect("caret");
    let (body_x, page_w) = {
        let l = h.state_mut().session.layout();
        (l.pages[c.page].body.right(), l.pages[c.page].w)
    };
    let y = c.top + c.height / 2.0;
    let right = page_to_screen(h.state_mut(), c.page, (body_x + page_w) / 2.0, y).expect("on screen");
    let left = page_to_screen(h.state_mut(), c.page, 30.0, y).expect("on screen");
    let click = |h: &mut H, at: Pos2| {
        h.event(Event::PointerMoved(at));
        h.app_frame();
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Default::default() });
        h.app_frame();
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Default::default() });
        for _ in 0..3 {
            h.app_frame();
        }
    };
    h.event(Event::PointerMoved(right));
    h.app_frame();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Default, "the bar's arrow on the right");
    click(&mut h, right);
    let (s, e) = h.state().session.sel.ordered();
    assert_eq!(s, Pos::body(1, 0), "the line is selected");
    assert!(e > s && (e.path == wordcraft_doc::Path::top(1) || e == Pos::body(2, 0)), "{s:?}..{e:?}");
    // Beside it on the left: no bar (not the bar's arrow, and a caret, not a line selection).
    // The cursor there is the text cursor, or none at all on some platforms' test windows.
    h.event(Event::PointerMoved(left));
    h.app_frame();
    assert_ne!(h.output().platform_output.cursor_icon, egui::CursorIcon::Default);
    click(&mut h, left);
    assert!(h.state().session.sel.is_collapsed(), "a click in the left margin beside it is a caret, not a line");
}

/// #3453: while the Format Painter is armed the pointer over the text says so, and it goes
/// back once the painter is off. The selection bar keeps its arrow while it is armed.
#[test]
fn an_armed_format_painter_changes_the_pointer() {
    use craft::behavior::cursor::{Cursor, CursorIcon, PaintedCursor};
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Paint this formatting"})).unwrap();
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    let c = h.state_mut().session.layout().caret(&Pos::body(0, 6)).expect("caret");
    let over_text = page_to_screen(h.state_mut(), c.page, c.x, c.top + c.height / 2.0).expect("on screen");
    let over_bar = page_to_screen(h.state_mut(), c.page, 30.0, c.top + c.height / 2.0).expect("on screen");
    // The cursor the pass settled on, painted cursors included.
    let cursor_after = |h: &mut H, cmd: Option<&str>, at: Pos2| -> Option<Cursor> {
        if let Some(cmd) = cmd {
            h.state_mut().run(cmd, json!({})).unwrap();
        }
        h.event(egui::Event::PointerMoved(at));
        h.app_frame();
        craft::ui::runtime::cursor::current(&h.ctx)
    };
    // The shell the harness runs with decides whether the I-beam is painted (a native Windows shell) or the system's.
    let painted = {
        let env = craft::ui::runtime::env::Env::of_root(&h.ctx);
        let shell = env.view().shell();
        shell.os == craft::host::target::Os::Windows && shell.runtime == craft::host::target::Runtime::Native
    };
    let text = if painted { Cursor::Painted(PaintedCursor::IBeam) } else { Cursor::System(CursorIcon::Text) };
    assert_eq!(cursor_after(&mut h, None, over_text), Some(text.clone()), "no painter yet");
    assert_eq!(cursor_after(&mut h, Some("edit.formatPainter"), over_text), Some(Cursor::System(CursorIcon::Copy)), "armed");
    assert_eq!(cursor_after(&mut h, Some("edit.formatPainter"), over_text), Some(text), "turned off");
    h.state_mut().run("edit.formatPainter", json!({})).unwrap();
    let bar = cursor_after(&mut h, None, over_bar);
    assert!(matches!(bar, None | Some(Cursor::System(CursorIcon::Default))), "the selection bar keeps its arrow: {bar:?}");

    // A held drag keeps the pointer it started with when it leaves the paper (#8434).
    let beside = page_to_screen(h.state_mut(), c.page, -40.0, c.top + c.height / 2.0).expect("beside the page");
    let drag_off = |h: &mut H, from: Pos2| {
        use crate::table_resize::tests::button;
        h.event(egui::Event::PointerMoved(from));
        h.app_frame();
        button(h, from, true);
        h.app_frame();
        let held = cursor_after(h, None, beside);
        assert!(h.state().canvas.drag_selecting());
        button(h, beside, false);
        h.app_frame();
        assert!(!h.state().canvas.drag_selecting());
        held
    };
    assert_eq!(drag_off(&mut h, over_text), Some(Cursor::System(CursorIcon::Copy)));
    for armed in [false, true] {
        if armed {
            h.state_mut().run("edit.formatPainter", json!({})).unwrap();
        }
        assert_eq!(h.state().session.painter.is_some(), armed);
        let line = drag_off(&mut h, over_bar);
        assert!(matches!(line, None | Some(Cursor::System(CursorIcon::Default))), "selection bar drag, armed={armed}: {line:?}");
    }
}

/// The text pointer shows over the paper only: the grey beside a page keeps the arrow.
#[test]
fn the_text_pointer_stays_off_the_grey_around_the_page() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Some text"})).unwrap();
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.step();
    }
    let c = h.state_mut().session.layout().caret(&Pos::body(0, 4)).expect("caret");
    let y = c.top + c.height / 2.0;
    let on_page = page_to_screen(h.state_mut(), c.page, c.x, y).expect("on screen");
    let beside = page_to_screen(h.state_mut(), c.page, -40.0, y).expect("on screen");
    h.event(egui::Event::PointerMoved(on_page));
    h.step();
    assert_ne!(h.output().platform_output.cursor_icon, egui::CursorIcon::Default, "text pointer on the paper");
    h.event(egui::Event::PointerMoved(beside));
    h.step();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Default, "arrow on the grey beside the page");

    // A drag that starts on the page retains its text pointer after moving off it.
    h.event(egui::Event::PointerMoved(on_page));
    h.step();
    h.event(egui::Event::PointerButton { pos: on_page, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.step();
    h.event(egui::Event::PointerMoved(beside));
    h.step();
    assert_ne!(h.output().platform_output.cursor_icon, egui::CursorIcon::Default, "a drag that began on the page keeps its text pointer");
    h.event(egui::Event::PointerButton { pos: beside, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    h.step();

    // A drag that begins in the grey area must not inherit the text cursor merely because the
    // canvas response is dragged. Keep the pointer off the page for the whole drag.
    h.event(egui::Event::PointerButton { pos: beside, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.step();
    let further_beside = beside + egui::vec2(20.0, 0.0);
    h.event(egui::Event::PointerMoved(further_beside));
    h.step();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Default, "arrow during a drag that began in the grey area");
    h.event(egui::Event::PointerButton { pos: further_beside, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    h.step();

    // A press on the page and a move onto the grey that arrive in one frame: the press decides.
    h.event(egui::Event::PointerMoved(on_page));
    h.step();
    h.event(egui::Event::PointerButton { pos: on_page, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.event(egui::Event::PointerMoved(beside));
    h.step();
    assert_ne!(h.output().platform_output.cursor_icon, egui::CursorIcon::Default, "press and move in one frame keep the text pointer");
    h.event(egui::Event::PointerButton { pos: beside, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    h.step();

    // A Ctrl/⌘ press in the grey area is ignored: no unit selection starts and the pointer stays an arrow.
    let ctrl = egui::Modifiers::COMMAND;
    h.event(egui::Event::PointerMoved(beside));
    h.step();
    h.event(egui::Event::ModifiersChanged(ctrl));
    h.event(egui::Event::PointerButton { pos: beside, button: egui::PointerButton::Primary, pressed: true, modifiers: ctrl });
    h.step();
    assert!(h.state().canvas.unit_drag.is_none(), "a Ctrl/⌘ press in the grey area does not start a unit selection");
    assert!(!h.state().canvas.dragging, "a Ctrl/⌘ press in the grey area does not start a drag");
    assert!(h.state().session.sel.is_collapsed(), "a Ctrl/⌘ press in the grey area does not select text");
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Default, "arrow during a Ctrl/⌘ press in the grey area");
    h.event(egui::Event::PointerMoved(further_beside));
    h.step();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Default, "arrow during a Ctrl/⌘ drag in the grey area");
    h.event(egui::Event::PointerButton { pos: further_beside, button: egui::PointerButton::Primary, pressed: false, modifiers: ctrl });
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.step();
}

/// #4410: with the Format Painter armed, a double-click on a word paints that word, and the
/// painter goes off again (it was only dragging across the text that painted it).
#[test]
fn double_clicking_a_word_with_the_format_painter_paints_it() {
    use egui::{Event, PointerButton};
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Bold source then target words"})).unwrap();
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    a.run("select.text", json!({"text": "Bold"})).unwrap();
    a.run("format.bold", json!({})).unwrap();
    a.run("edit.formatPainter", json!({})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    assert!(h.state().session.painter.is_some(), "armed");
    let word_off = "Bold source then ".len() + 2;
    let c = h.state_mut().session.layout().caret(&Pos::body(0, word_off)).expect("caret");
    let at = page_to_screen(h.state_mut(), c.page, c.x, c.top + c.height / 2.0).expect("on screen");
    h.event(Event::PointerMoved(at));
    for _ in 0..2 {
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Default::default() });
        h.app_frame();
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Default::default() });
        h.app_frame();
    }
    for _ in 0..3 {
        h.app_frame();
    }
    let s = &h.state().session;
    let para = s.doc.para_at(&Pos::body(0, 0)).expect("paragraph");
    assert_eq!(para.props_of_char("Bold source then t".len()).bold, Some(true), "the double-clicked word is painted");
    assert_ne!(para.props_of_char("Bold source ".len()).bold, Some(true), "the other words are not");
    assert!(s.painter.is_none(), "the painter is used up");
}

/// #6461: with a caret, the ribbon's Text Highlight Color button turns highlighter mode on: a
/// highlighter pen replaces the I-beam, dragging across words highlights them and the mode stays
/// on; clicking the button again turns it off, and so does Esc.
#[test]
fn the_highlight_button_turns_highlighter_mode_on_and_off() {
    use craft::behavior::cursor::{Cursor, PaintedCursor};
    use egui::{Event, Key, PointerButton};
    use egui_kittest::kittest::Queryable;
    use wordcraft_doc::props::Highlight;
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    let text = "Mark these words only";
    a.run("text.insert", json!({"text": text})).unwrap();
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    let click = |h: &mut egui_kittest::Harness<'_, WordApp>, at: egui::Pos2| {
        h.event(Event::PointerMoved(at));
        h.app_frame();
        for pressed in [true, false] {
            h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Default::default() });
            h.app_frame();
        }
        h.app_frame();
        h.app_frame();
    };
    // The ribbon button's main part (its menu arrow is to its right; the mini toolbar's is lower down).
    let button = |h: &egui_kittest::Harness<'_, WordApp>| {
        h.get_all_by_label("Text Highlight Color")
            .map(|n| n.rect())
            .min_by(|a, b| a.min.y.total_cmp(&b.min.y).then_with(|| a.min.x.total_cmp(&b.min.x)))
            .expect("the ribbon has the button")
            .center()
    };
    let at = |h: &mut egui_kittest::Harness<'_, WordApp>, off: usize| {
        let c = h.state_mut().session.layout().caret(&Pos::body(0, off)).expect("caret");
        page_to_screen(h.state_mut(), c.page, c.x, c.top + c.height / 2.0).expect("on screen")
    };
    let b = button(&h);
    click(&mut h, b);
    assert_eq!(h.state().canvas.highlighter.as_deref(), Some("yellow"), "the button turns highlighter mode on");
    assert!(h.state().session.pending.as_ref().is_none_or(|p| p.highlight.is_none()), "not a colour for what is typed next");
    // Over the text the system pointer gives way to a drawn highlighter.
    let (from, to) = (at(&mut h, "Mark ".len()), at(&mut h, "Mark these words".len()));
    h.event(Event::PointerMoved(from));
    h.app_frame();
    assert_eq!(craft::ui::runtime::cursor::current(&h.ctx), Some(Cursor::Painted(PaintedCursor::Hidden)), "a highlighter, not the I-beam");
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::None, "system pointer hidden for the highlighter");
    h.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.app_frame();
    for i in 1..=4 {
        h.event(Event::PointerMoved(from + (to - from) * (i as f32 / 4.0)));
        h.app_frame();
    }
    h.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Default::default() });
    for _ in 0..3 {
        h.app_frame();
    }
    let para = h.state().session.doc.para_at(&Pos::body(0, 0)).expect("paragraph").clone();
    let hl = |off: usize| para.props_of_char(off).highlight;
    assert_eq!((hl("Mark ".len()), hl("Mark these words".len() - 1)), (Some(Highlight::Yellow), Some(Highlight::Yellow)), "the dragged words");
    assert_eq!((hl(0), hl(text.len() - 1)), (None, None), "the rest stays plain");
    assert_eq!(h.state().canvas.highlighter.as_deref(), Some("yellow"), "the mode stays on after a stroke");
    // Picking another colour from the menu while highlighter mode is on, at a caret, updates the
    // pen's colour and leaves no colour for what is typed next.
    let caret = at(&mut h, 2);
    click(&mut h, caret);
    assert!(h.state().session.sel.is_collapsed());
    let arrow = h
        .get_all_by_label("Text Highlight Color options")
        .map(|n| n.rect())
        .min_by(|a, b| a.min.y.total_cmp(&b.min.y))
        .expect("the ribbon button's menu arrow")
        .center();
    click(&mut h, arrow);
    let turquoise = h.query_all_by_label_contains("Turquoise").next().expect("Turquoise swatch").rect().center();
    click(&mut h, turquoise);
    assert_eq!(h.state().canvas.highlighter.as_deref(), Some("cyan"), "menu pick updates the pen's colour");
    assert!(h.state().session.pending.as_ref().is_none_or(|p| p.highlight.is_none()), "a pick at a caret only changes the pen");
    let b = button(&h);
    click(&mut h, b);
    assert_eq!(h.state().canvas.highlighter, None, "a second click turns it off");
    // Esc turns it off too.
    let mid = at(&mut h, 2);
    click(&mut h, mid);
    let b = button(&h);
    click(&mut h, b);
    assert!(h.state().canvas.highlighter.is_some());
    h.key_press(Key::Escape);
    h.app_frame();
    assert_eq!(h.state().canvas.highlighter, None, "Esc turns it off");
    assert_eq!(h.state().session.doc.plain_text(StoryRef::Body), text);
}

/// #6461: in highlighter mode, clicking the header band leaves an earlier body selection plain,
/// while dragging across that same selection highlights it.
#[test]
fn highlighter_highlights_same_range_drag_and_ignores_header_band_click() {
    use egui::{Event, PointerButton};
    use wordcraft_doc::props::Highlight;
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    let text = "Alpha Beta";
    a.run("text.insert", json!({"text": text})).unwrap();
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    h.state_mut().run("select.text", json!({"text": "Beta"})).unwrap();
    h.state_mut().run("ui.highlighter", json!({"value": true})).unwrap();
    h.app_frame();

    let hl = |h: &egui_kittest::Harness<'_, WordApp>, off: usize| {
        h.state().session.doc.para_at(&Pos::body(0, 0)).expect("paragraph").props_of_char(off).highlight
    };
    assert!(!h.state().session.sel.is_collapsed());
    assert_eq!(hl(&h, "Alpha ".len()), None);

    // Single-clicking the header band keeps the body selection intact and does not highlight it.
    let page = h.state_mut().session.layout().pages[0].clone();
    let (x, top) = (page.body.x + 20.0, page.body.y / 2.0);
    assert!(h.state_mut().session.layout().header_footer_zone(0, top).is_some());
    let header = page_to_screen(h.state_mut(), 0, x, top).expect("header band on screen");
    assert!(h.state().canvas.view_rect().expect("canvas view").contains(header));
    h.event(Event::PointerMoved(header));
    h.app_frame();
    h.event(Event::PointerButton { pos: header, button: PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.app_frame();
    h.event(Event::PointerButton { pos: header, button: PointerButton::Primary, pressed: false, modifiers: Default::default() });
    for _ in 0..3 {
        h.app_frame();
    }
    assert!(!h.state().session.sel.is_collapsed(), "header-band click leaves body selection intact");
    assert_eq!(hl(&h, "Alpha ".len()), None, "header-band click does not highlight body selection");

    // Dragging across the exact range that was already selected highlights it.
    let at = |h: &mut egui_kittest::Harness<'_, WordApp>, off: usize| {
        let c = h.state_mut().session.layout().caret(&Pos::body(0, off)).expect("caret");
        page_to_screen(h.state_mut(), c.page, c.x, c.top + c.height / 2.0).expect("on screen")
    };
    let (from, to) = (at(&mut h, "Alpha ".len()), at(&mut h, text.len()));
    h.event(Event::PointerMoved(from));
    h.app_frame();
    h.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.app_frame();
    for i in 1..=4 {
        h.event(Event::PointerMoved(from + (to - from) * (i as f32 / 4.0)));
        h.app_frame();
    }
    h.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Default::default() });
    for _ in 0..3 {
        h.app_frame();
    }
    assert_eq!((hl(&h, "Alpha ".len()), hl(&h, text.len() - 1)), (Some(Highlight::Yellow), Some(Highlight::Yellow)));
    assert_eq!(hl(&h, 0), None);
    assert_eq!(h.state().canvas.highlighter.as_deref(), Some("yellow"));
}

/// #6461: in highlighter mode, Shift+clicking text over an unselected Behind Text image extends
/// the selection and highlights it even though `ObjectGesture::release` clears `dragging`.
#[test]
fn highlighter_highlights_shift_click_over_behind_text_image() {
    use egui::{Event, Modifiers, PointerButton};
    use wordcraft_doc::props::Highlight;
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    let text = "Alpha Beta";
    a.run("text.insert", json!({"text": text})).unwrap();
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    let img = image::RgbaImage::from_pixel(40, 20, image::Rgba([200, 30, 30, 255]));
    let png = wordcraft_geom::picture::encode_format(&image::DynamicImage::ImageRgba8(img), image::ImageFormat::Png).unwrap();
    a.run("insert.picture", json!({"data": wordcraft_engine::cmd::insert::base64_encode(&png), "width": 160})).unwrap();
    let pic_pos = wordcraft_engine::cmd::objects::selected(&a.session).expect("inserted picture selected").0;
    let body = a.session.layout().pages[0].body;
    a.run("arrange.bounds", json!({"x": body.x, "y": body.y})).unwrap();
    a.run("arrange.wrap", json!({"wrap": "behindText"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    h.state_mut().run("caret.set", json!({"pos": Pos::body(0, "Alpha ".len())})).unwrap();
    assert!(wordcraft_engine::cmd::objects::object_selection(&h.state().session).is_none(), "Behind Text image starts unselected");
    h.state_mut().run("ui.highlighter", json!({"value": true})).unwrap();
    h.app_frame();

    let c = h.state_mut().session.layout().caret(&Pos::body(0, text.len())).expect("end of Beta caret");
    let pic_rect = h.state_mut().session.layout().object(&pic_pos, 0).expect("Behind Text image on page 0").rect;
    assert!(pic_rect.contains(wordcraft_geom::Point::new(c.x, c.top + c.height / 2.0)), "target text sits over the Behind Text image: {pic_rect:?}");
    let to = page_to_screen(h.state_mut(), c.page, c.x, c.top + c.height / 2.0).expect("target on screen");

    h.event(Event::PointerMoved(to));
    h.app_frame();
    h.event(Event::ModifiersChanged(Modifiers::SHIFT));
    h.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::SHIFT });
    h.app_frame();
    assert!(h.state().canvas.object_gesture().is_some(), "press over Behind Text image holds pending_behind gesture");
    assert!(h.state().canvas.dragging, "press on text starts text selection");

    h.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::SHIFT });
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    for _ in 0..3 {
        h.app_frame();
    }

    let hl = |h: &egui_kittest::Harness<'_, WordApp>, off: usize| {
        h.state().session.doc.para_at(&Pos::body(0, 0)).expect("paragraph").props_of_char(off).highlight
    };
    assert_eq!((hl(&h, "Alpha ".len()), hl(&h, text.len() - 1)), (Some(Highlight::Yellow), Some(Highlight::Yellow)));
    assert_eq!(hl(&h, 0), None);
    assert!(wordcraft_engine::cmd::objects::object_selection(&h.state().session).is_none());
    assert_eq!(h.state().canvas.highlighter.as_deref(), Some("yellow"));
}

/// #6461 review: in highlighter mode a Shift+double-click highlights the word it selects, a drag
/// held off the page keeps the pen (not the I-beam), and an armed Format Painter takes the
/// release alone.
#[test]
fn highlighter_mode_covers_shift_double_click_off_page_drags_and_the_painter() {
    use craft::behavior::cursor::{Cursor, PaintedCursor};
    use egui::{Event, Modifiers, PointerButton};
    use wordcraft_doc::props::Highlight;
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    let text = "Alpha Beta Gamma";
    a.run("text.insert", json!({"text": text})).unwrap();
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    let at = |h: &mut egui_kittest::Harness<'_, WordApp>, off: usize| {
        let c = h.state_mut().session.layout().caret(&Pos::body(0, off)).expect("caret");
        page_to_screen(h.state_mut(), c.page, c.x, c.top + c.height / 2.0).expect("on screen")
    };
    let hl = |h: &egui_kittest::Harness<'_, WordApp>, off: usize| {
        h.state().session.doc.para_at(&Pos::body(0, 0)).expect("paragraph").props_of_char(off).highlight
    };
    let press = |h: &mut egui_kittest::Harness<'_, WordApp>, pos: egui::Pos2, pressed: bool, modifiers: Modifiers| {
        h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers });
        h.app_frame();
    };
    h.state_mut().run("caret.set", json!({"pos": Pos::body(0, "Alpha B".len())})).unwrap();
    h.state_mut().run("ui.highlighter", json!({"value": true})).unwrap();
    h.app_frame();

    // Shift+double-click on Beta: the word it selects is highlighted, to its last letter.
    let beta = at(&mut h, "Alpha Be".len());
    h.event(Event::PointerMoved(beta));
    h.event(Event::ModifiersChanged(Modifiers::SHIFT));
    h.app_frame();
    for pressed in [true, false, true, false] {
        press(&mut h, beta, pressed, Modifiers::SHIFT);
    }
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    for _ in 0..3 {
        h.app_frame();
    }
    assert_eq!(hl(&h, "Alpha Beta".len() - 1), Some(Highlight::Yellow), "Shift+double-click highlights the word");
    assert_eq!(hl(&h, 0), None);

    // With the Format Painter armed, a drag across Gamma pastes the format and highlights nothing.
    h.state_mut().run("caret.set", json!({"pos": Pos::body(0, 1)})).unwrap();
    h.state_mut().run("edit.formatPainter", json!({})).unwrap();
    let (from, to) = (at(&mut h, "Alpha Beta ".len()), at(&mut h, text.len()));
    h.event(Event::PointerMoved(from));
    h.app_frame();
    press(&mut h, from, true, Modifiers::NONE);
    for i in 1..=4 {
        h.event(Event::PointerMoved(from + (to - from) * (i as f32 / 4.0)));
        h.app_frame();
    }
    press(&mut h, to, false, Modifiers::NONE);
    for _ in 0..3 {
        h.app_frame();
    }
    assert_eq!(hl(&h, text.len() - 1), None, "the painter, not the highlighter, took the release");
    assert!(h.state().canvas.highlighter.is_some(), "the mode is still on");

    // A drag held off the page keeps the drawn pen.
    let from = at(&mut h, "Alpha Beta ".len());
    h.event(Event::PointerMoved(from));
    h.app_frame();
    press(&mut h, from, true, Modifiers::NONE);
    let page = h.state_mut().session.layout().pages[0].clone();
    let page_left = page_to_screen(h.state_mut(), 0, 0.0, page.body.y).expect("page edge on screen");
    let off = egui::pos2(page_left.x - 20.0, from.y);
    assert!(h.state().canvas.view_rect().expect("canvas view").contains(off), "off the page, inside the canvas");
    h.event(Event::PointerMoved(off));
    h.app_frame();
    assert_eq!(craft::ui::runtime::cursor::current(&h.ctx), Some(Cursor::Painted(PaintedCursor::Hidden)), "the pen, not the I-beam");
    press(&mut h, off, false, Modifiers::NONE);
}

/// #6461: the Format Painter and highlighter mode can both be on; one Escape turns off both,
/// rather than leaving highlighter mode on for a second press.
#[test]
fn one_escape_turns_off_the_format_painter_and_highlighter() {
    use egui::{Event, Key, PointerButton};
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Mark these words"})).unwrap();
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    // A click on the page gives the canvas the keyboard.
    let c = h.state_mut().session.layout().caret(&Pos::body(0, 2)).expect("caret");
    let at = page_to_screen(h.state_mut(), c.page, c.x, c.top + c.height / 2.0).expect("on screen");
    h.event(Event::PointerMoved(at));
    h.app_frame();
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Default::default() });
        h.app_frame();
    }
    h.state_mut().run("ui.highlighter", json!({"value": true})).unwrap();
    h.state_mut().run("edit.formatPainter", json!({})).unwrap();
    assert!(h.state().canvas.highlighter.is_some() && h.state().session.painter.is_some(), "both modes are on");
    h.key_press(Key::Escape);
    h.app_frame();
    assert!(h.state().session.painter.is_none(), "the painter is off");
    assert_eq!(h.state().canvas.highlighter, None, "one Escape turns highlighter mode off too");
}

/// #6461: with text selected the button highlights it and stays out of highlighter mode;
/// `value` sets the mode; an unknown colour is refused and changes nothing.
#[test]
fn the_highlighter_command_highlights_a_selection_and_refuses_junk() {
    use wordcraft_doc::props::Highlight;
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Alpha Beta"})).unwrap();
    a.run("select.text", json!({"text": "Beta"})).unwrap();
    assert_eq!(a.run("ui.highlighter", json!({"color": "green"})).unwrap()["active"], json!(false), "the same result shape");
    assert_eq!(a.canvas.highlighter, None);
    assert_eq!(a.session.doc.para_at(&Pos::body(0, 0)).unwrap().props_of_char("Alpha ".len()).highlight, Some(Highlight::BrightGreen));
    assert_eq!(a.run("ui.highlighter", json!({"value": true})).unwrap()["active"], json!(true));
    assert_eq!(a.canvas.highlighter.as_deref(), Some("yellow"), "the remembered colour");
    assert!(a.run("ui.highlighter", json!({"color": "plaid"})).is_err());
    assert!(a.run("ui.highlighter", json!({"color": 7})).is_err(), "a non-string colour is refused");
    assert!(a.run("ui.highlighter", json!({"value": "true"})).is_err(), "a non-boolean value is refused");
    assert!(a.canvas.highlighter.is_some(), "a refused value leaves the mode as it was");
    assert_eq!(a.run("ui.highlighter", json!({"color": "plaid", "value": false})).unwrap()["active"], json!(false), "off needs no colour");
    assert_eq!(a.canvas.highlighter, None);
    // The names format.highlight takes: display names and variants as well as OOXML.
    for name in ["Turquoise", "brightGreen", "gray25"] {
        a.run("ui.highlighter", json!({"color": name, "value": true})).unwrap();
        assert_ne!(a.canvas.highlighter.as_deref(), Some("yellow"), "{name} is a colour of its own");
        a.run("ui.highlighter", json!({"value": false})).unwrap();
    }
    // The ribbon is redrawn when the mode changes, so the button's pressed state follows it.
    let before = a.ribbon_slot_version();
    a.run("ui.highlighter", json!({"value": true})).unwrap();
    assert_ne!(a.ribbon_slot_version(), before, "turning the mode on changes the ribbon");
}

/// #6461: where highlighting is refused, the mode doesn't turn on; and if it is on when
/// highlighting becomes refused, a stroke turns it off rather than silently highlighting nothing,
/// and the button stays live so it can turn the mode off.
#[test]
fn highlighter_mode_never_draws_a_pen_that_cannot_highlight() {
    use crate::app::command_board::command_enabled;
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Alpha Beta"})).unwrap();
    a.run("ui.highlighter", json!({"value": true})).unwrap();
    a.run("review.restrict", json!({"mode": "readOnly"})).unwrap();
    assert!(!command_enabled(&a, "format.highlight"), "read only refuses highlighting");
    assert!(command_enabled(&a, "ui.highlighter"), "the button can still turn the mode off");
    a.run("select.text", json!({"text": "Beta"})).unwrap();
    super::input::apply_highlighter(&mut a);
    assert_eq!(a.canvas.highlighter, None, "a refused stroke turns the mode off");
    assert!(a.status_message().is_some(), "and says so");
    assert!(a.run("ui.highlighter", json!({"value": true})).is_err(), "the mode won't turn on where it can't highlight");
    assert_eq!(a.canvas.highlighter, None);
}

/// #1455: a multi-click with no matching unit drag (Shift+double-click, Shift+triple-click: the
/// press with Shift starts none) completes in `handle_completed_click`'s `select.word` /
/// `select.paragraph` fallbacks, which paint with the armed Format Painter and use it up too.
#[test]
fn shift_multi_click_with_the_format_painter_paints_the_word_or_paragraph() {
    use egui::{Event, Modifiers, PointerButton};
    for (clicks, whole_paragraph) in [(2, false), (3, true)] {
        let text = "Bold source then target words";
        let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        a.run("text.insert", json!({"text": text})).unwrap();
        a.run("view.commentsPane", json!({"value": false})).unwrap();
        a.run("select.text", json!({"text": "Bold"})).unwrap();
        a.run("format.bold", json!({})).unwrap();
        a.run("edit.formatPainter", json!({})).unwrap();
        let brush = a.session.painter.clone();
        // The caret is where the Shift clicks land, so they extend nothing.
        a.session.set_selection(wordcraft_engine::Selection::caret(Pos::body(0, "Bold source then ".len() + 2)));
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            a,
        );
        for _ in 0..6 {
            h.app_frame();
        }
        let word_off = "Bold source then ".len() + 2;
        let c = h.state_mut().session.layout().caret(&Pos::body(0, word_off)).expect("caret");
        let at = page_to_screen(h.state_mut(), c.page, c.x, c.top + c.height / 2.0).expect("on screen");
        let shift = Modifiers::SHIFT;
        h.event(Event::PointerMoved(at));
        h.event(Event::ModifiersChanged(shift));
        h.app_frame();
        for click in 1..=clicks {
            if click == clicks {
                // The earlier clicks paint (and spend) the one-use brush; arm it again so only the
                // click that completes the multi-click is under test.
                h.state_mut().session.painter = brush.clone();
                assert!(h.state().session.painter.is_some());
            }
            h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: shift });
            h.app_frame();
            assert!(h.state().canvas.unit_drag.is_none(), "Shift starts no unit drag, click {click}");
            h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: shift });
            h.app_frame();
        }
        h.event(Event::ModifiersChanged(Modifiers::NONE));
        for _ in 0..3 {
            h.app_frame();
        }
        let s = &h.state().session;
        let para = s.doc.para_at(&Pos::body(0, 0)).expect("paragraph");
        let bold = |off: usize| para.props_of_char(off).bold == Some(true);
        assert!(bold("Bold source then t".len()), "{clicks} clicks: the clicked word is painted");
        assert_eq!(bold("Bold source ".len()), whole_paragraph, "{clicks} clicks: other words are painted only with the paragraph");
        assert!(s.painter.is_none(), "{clicks} clicks: the painter is used up");
    }
}

/// #6290: in a footnote or an endnote, a double-click selects the word and a triple-click the
/// paragraph, as in the body, whether the caret was in the note or in the body; it stays in the
/// note instead of going back to the body.
#[test]
fn double_and_triple_click_select_in_a_note() {
    use egui::{Event, PointerButton};
    for command in ["references.footnote", "references.endnote"] {
        for from_body in [false, true] {
            let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
            a.run("text.insert", json!({"text": "Body text"})).unwrap();
            a.run("view.commentsPane", json!({"value": false})).unwrap();
            a.run(command, json!({"text": "Alpha bravo charlie"})).unwrap();
            let note = a.session.sel.focus.story;
            assert!(matches!(part_kind(&a, note), Some(PartKind::Footnote | PartKind::Endnote)), "{command}");
            // A second paragraph in the note: the triple-click selects the first one only.
            a.run("text.newParagraph", json!({})).unwrap();
            a.run("text.insert", json!({"text": "Delta echo"})).unwrap();
            if from_body {
                a.session.sel = wordcraft_engine::Selection::caret(Pos::body(0, 2));
            }
            let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 2200.0)).with_step_dt(1.0 / 60.0).build_ui_state(
                |ui, app: &mut WordApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                a,
            );
            for _ in 0..6 {
                h.app_frame();
            }
            let clicks = |h: &mut egui_kittest::Harness<'_, WordApp>, at: Pos2, n: usize| {
                h.event(Event::PointerMoved(at));
                for _ in 0..n {
                    h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Default::default() });
                    h.app_frame();
                    h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Default::default() });
                    h.app_frame();
                }
                // Let the click time pass before the next clicks.
                for _ in 0..40 {
                    h.app_frame();
                }
            };
            let start = Pos::new(note, wordcraft_doc::Path::top(0), 0);
            let bravo = h.state().session.doc.para_at(&start).and_then(|p| p.text.find("bravo")).expect("the note's word") + 2;
            let c = h.state_mut().session.layout().caret(&Pos { off: bravo, ..start.clone() }).expect("caret in the note");
            let at = page_to_screen(h.state_mut(), c.page, c.x, c.top + c.height / 2.0).expect("note on screen");
            let case = format!("{command}, from the body: {from_body}");
            clicks(&mut h, at, 2);
            assert_eq!(h.state().session.sel.focus.story, note, "{case}: the double-click stays in the note");
            assert_eq!(h.state().session.selected_text().trim_end(), "bravo", "{case}: the word is selected");
            // The double-click left the caret in the note: the triple-click starts from the body
            // again when the case says so.
            if from_body {
                h.state_mut().session.sel = wordcraft_engine::Selection::caret(Pos::body(0, 2));
            }
            clicks(&mut h, at, 3);
            assert_eq!(h.state().session.sel.focus.story, note, "{case}: the triple-click stays in the note");
            let paragraph = h.state().session.selected_text();
            assert!(
                paragraph.contains("Alpha bravo charlie") && !paragraph.contains("Delta"),
                "{case}: the first paragraph is selected: {paragraph:?}"
            );
            // With the caret in a footnote, a double-click on the page's blank space between the
            // body text and the footnote (on no story's text) is the body's: the caret leaves
            // the note, as it did before the note kept its double-clicks.
            if command == "references.footnote" {
                let end = h.state_mut().session.layout().caret(&Pos::body(0, "Body text".len())).expect("caret in the body");
                let top = h.state_mut().session.layout().caret(&start).expect("caret in the note").top;
                let y = (end.top + end.height + top) / 2.0;
                assert!(top - (end.top + end.height) > 100.0, "the footnote stands well below the body text");
                assert_eq!(h.state_mut().session.layout().story_at(end.page, end.x, y), None, "{case}: on no story's text");
                let blank = page_to_screen(h.state_mut(), end.page, end.x, y).expect("blank space on screen");
                clicks(&mut h, blank, 2);
                assert_eq!(h.state().session.sel.focus.story, StoryRef::Body, "{case}: the double-click on blank body space leaves the note");
            }
        }
    }
}

/// #9876: Tab in the page types a tab and leaves the keyboard on the page.
#[test]
fn tab_in_the_page_types_a_tab_and_keeps_the_focus() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Some text"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    for _ in 0..6 {
        h.app_frame();
    }
    h.key_press(egui::Key::Tab);
    for _ in 0..3 {
        h.app_frame();
    }
    assert!(h.state().canvas.focused(&ctx), "Tab leaves the keyboard on the page");
    assert!(h.state().session.doc.plain_text(StoryRef::Body).ends_with('\t'), "Tab typed a tab");
    h.key_press(egui::Key::F6);
    for _ in 0..3 {
        h.app_frame();
    }
    assert!(!h.state().canvas.focused(&ctx), "F6 still takes the keyboard out of the page: Tab is no trap");
}

/// A typed character is laid out and painted in the frame that delivers the key, not the next
/// one: the pages that frame drew are the layout with the typed character.
#[test]
fn a_keystroke_is_painted_in_its_own_frame() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Some text"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    for _ in 0..6 {
        h.app_frame();
    }
    assert!(h.state().canvas.focused(&ctx), "the canvas has the keyboard focus");
    h.event(egui::Event::Text("x".into()));
    h.app_frame();
    assert_eq!(h.state().session.doc.plain_text(StoryRef::Body), "Some textx");
    let latest = h.state_mut().session.layout();
    let painted = h.state().canvas.page_keys.layout.clone();
    assert!(painted.is_some_and(|l| std::sync::Arc::ptr_eq(&l, &latest)), "the frame painted the layout with the typed character");
}

/// #960: double-clicking the top margin of a document without a header creates one and
/// edits it (the bottom margin: a footer), as in Word; typing goes into it, and
/// double-clicking the body leaves it. One left empty is taken away again.
#[test]
fn double_click_margin_creates_header_and_footer() {
    use egui::{Event, PointerButton};
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Body text"})).unwrap();
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 2200.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    let double_click = |h: &mut H, at: Pos2| {
        h.event(Event::PointerMoved(at));
        for _ in 0..2 {
            h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Default::default() });
            h.app_frame();
            h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Default::default() });
            h.app_frame();
        }
        // Let the double-click time pass before the next one.
        for _ in 0..40 {
            h.app_frame();
        }
    };
    let kind = |h: &H| part_kind(h.state(), h.state().session.sel.focus.story);
    let page = h.state_mut().session.layout().pages[0].clone();
    assert!(page.header_story.is_none() && page.footer_story.is_none());
    let (x, top, bottom) = (page.body.x + 20.0, page.body.y / 2.0, (page.body.bottom() + page.h) / 2.0);
    let body = page_to_screen(h.state_mut(), 0, x, page.body.y + 6.0).expect("body on screen");
    // Top margin: a new header, the caret in it, typing goes there.
    let at = page_to_screen(h.state_mut(), 0, x, top).expect("top margin on screen");
    double_click(&mut h, at);
    assert_eq!(kind(&h), Some(PartKind::Header), "editing a new header");
    let header = h.state().session.sel.focus.story;
    h.event(Event::Text("Running head".into()));
    for _ in 0..3 {
        h.app_frame();
    }
    assert_eq!(h.state().session.doc.plain_text(header), "Running head");
    assert_eq!(h.state().session.doc.plain_text(StoryRef::Body), "Body text");
    // Double-click the body: back in it, the header kept.
    double_click(&mut h, body);
    assert_eq!(h.state().session.sel.focus.story, StoryRef::Body);
    assert_eq!(h.state_mut().session.layout().pages[0].header_story.map(StoryRef::Part), Some(header));
    // Bottom margin: a new footer; left empty, leaving takes it away again.
    let at = page_to_screen(h.state_mut(), 0, x, bottom).expect("bottom margin on screen");
    double_click(&mut h, at);
    assert_eq!(kind(&h), Some(PartKind::Footer), "editing a new footer");
    double_click(&mut h, body);
    assert_eq!(h.state().session.sel.focus.story, StoryRef::Body);
    assert!(h.state().session.doc.last_section.footers.default.is_none(), "the empty footer is gone");
    // And a written footer stays.
    double_click(&mut h, at);
    let footer = h.state().session.sel.focus.story;
    assert_eq!(kind(&h), Some(PartKind::Footer));
    h.event(Event::Text("Page foot".into()));
    h.app_frame();
    double_click(&mut h, body);
    assert_eq!(h.state().session.sel.focus.story, StoryRef::Body);
    assert_eq!(h.state().session.doc.plain_text(footer), "Page foot");
}

/// #2826: editing the default header, then turning on Different First Page: a double-click in
/// page 1's top margin goes into page 1's own (new) header, and typing lands there.
#[test]
fn double_click_reaches_the_first_page_header_from_another_header() {
    use egui::{Event, PointerButton};
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Body text"})).unwrap();
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    a.run("insert.header", json!({"text": "Head"})).unwrap();
    let head = a.session.sel.focus.story;
    a.run("layout.differentFirstPage", json!({"value": true})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 2200.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    let page = h.state_mut().session.layout().pages[0].clone();
    assert!(page.header_story.is_none());
    let at = page_to_screen(h.state_mut(), 0, page.body.x + 20.0, page.body.y / 2.0).expect("top margin on screen");
    h.event(Event::PointerMoved(at));
    for _ in 0..2 {
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Default::default() });
        h.app_frame();
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Default::default() });
        h.app_frame();
    }
    let first = h.state().session.sel.focus.story;
    assert_eq!(part_kind(h.state(), first), Some(PartKind::Header));
    assert_ne!(first, head, "page 1's own header, not the default one");
    h.event(Event::Text("Cover".into()));
    for _ in 0..3 {
        h.app_frame();
    }
    assert_eq!(h.state().session.doc.plain_text(first), "Cover");
    assert_eq!(h.state_mut().session.layout().pages[0].header_story.map(StoryRef::Part), Some(first));
}

/// #1026: while editing the header, double-clicking the bottom margin switches to the
/// footer (and back), as in Word, instead of selecting a word in the header.
#[test]
fn double_click_switches_between_header_and_footer() {
    use egui::{Event, PointerButton};
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Body text"})).unwrap();
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 2200.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    let double_click = |h: &mut H, at: Pos2| {
        h.event(Event::PointerMoved(at));
        for _ in 0..2 {
            h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Default::default() });
            h.app_frame();
            h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Default::default() });
            h.app_frame();
        }
        for _ in 0..40 {
            h.app_frame();
        }
    };
    let kind = |h: &H| part_kind(h.state(), h.state().session.sel.focus.story);
    let page = h.state_mut().session.layout().pages[0].clone();
    let (x, top, bottom) = (page.body.x + 20.0, page.body.y / 2.0, (page.body.bottom() + page.h) / 2.0);
    let head_at = page_to_screen(h.state_mut(), 0, x, top).expect("top margin on screen");
    let foot_at = page_to_screen(h.state_mut(), 0, x, bottom).expect("bottom margin on screen");
    double_click(&mut h, head_at);
    assert_eq!(kind(&h), Some(PartKind::Header), "editing a new header");
    let header = h.state().session.sel.focus.story;
    h.event(Event::Text("Head".into()));
    for _ in 0..3 {
        h.app_frame();
    }
    // Header -> footer.
    double_click(&mut h, foot_at);
    assert_eq!(kind(&h), Some(PartKind::Footer), "header -> footer band double-click switches");
    assert!(h.state().session.sel.is_collapsed(), "no word selected");
    assert_eq!(h.state().session.doc.plain_text(header), "Head");
    h.event(Event::Text("Foot".into()));
    for _ in 0..3 {
        h.app_frame();
    }
    let footer = h.state().session.sel.focus.story;
    // Footer -> header.
    double_click(&mut h, head_at);
    assert_eq!(h.state().session.sel.focus.story, header, "footer -> header band double-click switches");
    assert!(h.state().session.sel.is_collapsed(), "no word selected");
    assert_eq!(h.state().session.doc.plain_text(footer), "Foot");
    assert_eq!(h.state().session.doc.plain_text(header), "Head");
}

#[test]
fn only_web_and_email_links_are_followed() {
    for ok in ["https://example.com/a?b#c", "http://example.com", "HTTPS://EXAMPLE.COM", "mailto:someone@example.com"] {
        assert!(followable_link(ok).is_some(), "{ok}");
    }
    for bad in [
        "file:///etc/passwd",
        "file://C:/Windows/System32/calc.exe",
        "C:\\Windows\\System32\\calc.exe",
        "/usr/bin/xterm",
        "javascript:alert(1)",
        "ms-msdt:/id",
        "smb://host/share",
        " https://example.com",
        "\thttps://example.com",
        "https\u{0}://example.com",
        "",
        "example.com",
    ] {
        assert!(followable_link(bad).is_none(), "{bad:?}");
    }
    // Desktop: `webbrowser` would open these as local file paths (#3732).
    #[cfg(not(target_arch = "wasm32"))]
    for bad in ["https://example.com:99999/", "https://"] {
        assert!(followable_link(bad).is_none(), "{bad:?}");
    }
}

/// #3732: Ctrl/⌘+click opens the parsed link, not the document's string: scheme and host
/// lower-cased, `|` percent-encoded.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn ctrl_click_opens_the_parsed_link() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("See here")), Default::default());
    a.run("select.text", json!({"text": "here"})).unwrap();
    a.run("insert.link", json!({"url": "HTTPS://Example.com/a|b"})).unwrap();
    a.run("caret.docEnd", json!({})).unwrap();
    // Read each frame's OpenUrl commands inside the frame.
    let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let seen = opened.clone();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        move |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
            seen.borrow_mut().extend(ctx.output(|o| {
                o.commands
                    .iter()
                    .filter_map(|c| match c {
                        egui::OutputCommand::OpenUrl(o) => Some(o.url.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            }));
        },
        a,
    );
    steps(&mut h, 6);
    // Between the link's "e" and "r".
    let c = h.state_mut().session.layout().caret(&Pos { story: StoryRef::Body, path: wordcraft_doc::Path::top(0), off: 6 }).unwrap();
    let at = screen(&mut h, c.x, c.top + c.height / 2.0);
    h.event(egui::Event::PointerMoved(at));
    h.app_frame();
    let press = egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::COMMAND };
    h.event_modifiers(press, egui::Modifiers::COMMAND);
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    steps(&mut h, 3);
    assert_eq!(*opened.borrow(), ["https://example.com/a%7Cb"]);
}

/// Ctrl+click on a link to a bookmark puts the caret at the bookmark's start, as Word does;
/// only Go To selects the bookmark's text (#1236).
#[test]
fn a_link_to_a_bookmark_puts_the_caret_at_its_start() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Alpha beta gamma\nSee here")), Default::default());
    a.run("select.text", json!({"text": "beta"})).unwrap();
    a.run("insert.bookmark", json!({"name": "Spot"})).unwrap();
    a.run("select.text", json!({"text": "here"})).unwrap();
    a.run("insert.link", json!({"url": "#Spot"})).unwrap();
    a.run("caret.docEnd", json!({})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    steps(&mut h, 6);
    // Between the link's "h" and "e".
    let c = h.state_mut().session.layout().caret(&Pos { story: StoryRef::Body, path: wordcraft_doc::Path::top(1), off: 5 }).unwrap();
    let at = screen(&mut h, c.x, c.top + c.height / 2.0);
    h.event(egui::Event::PointerMoved(at));
    h.app_frame();
    let press = egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::COMMAND };
    h.event_modifiers(press, egui::Modifiers::COMMAND);
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    steps(&mut h, 3);
    let s = &h.state().session;
    let (start, _) = wordcraft_engine::cmd::insert::bookmark_range(&s.doc, "Spot").unwrap();
    assert!(s.sel.is_collapsed(), "a caret, not a selection: {:?}", s.sel);
    assert_eq!(s.sel.focus, start, "at the bookmark's start");
}

/// #2945: only a `REF` or `PAGEREF` with `\h` and a bookmark makes a link.
#[test]
fn only_hyperlinked_reference_fields_make_links() {
    let field = |instr: &str| wordcraft_doc::InlineObject::Field {
        instr: instr.into(),
        result: "x".into(),
        locked: false,
        dirty: false,
        code: false,
        form: String::new(),
    };
    assert_eq!(field_link(&field(r"REF _Ref000000001 \h")).as_deref(), Some("#_Ref000000001"));
    assert_eq!(field_link(&field(r"PAGEREF Spot \h")).as_deref(), Some("#Spot"));
    assert_eq!(field_link(&field(r"ref Spot \* MERGEFORMAT \H")).as_deref(), Some("#Spot"));
    for plain in [r"REF Spot", r"REF \h", "REF", "", r"PAGE \h", r"TOC \h", r"SEQ Figure \h"] {
        assert_eq!(field_link(&field(plain)), None, "{plain:?}");
    }
}

/// #2945: a cross-reference (`REF … \h`) is a link to its target: Ctrl+click on it goes there,
/// and its hover tip names no bookmark.
#[test]
fn ctrl_click_on_a_cross_reference_goes_to_its_target() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Rock\nSee ")), Default::default());
    a.run("select.text", json!({"text": "Rock"})).unwrap();
    a.run("references.caption", json!({"label": "Figure", "text": "A rock"})).unwrap();
    a.run("caret.docEnd", json!({})).unwrap();
    a.run("insert.crossReference", json!({"to": "figure", "target": "Figure 1", "show": "number"})).unwrap();
    let caption = a.session.doc.body.iter().position(|b| b.as_para().is_some_and(|p| p.props.style.as_deref() == Some("Caption"))).unwrap();
    let last = a.session.doc.body.len() - 1;
    assert_ne!(caption, last);
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    steps(&mut h, 6);
    // The field sits after "See ": click between its two edges.
    let obj = wordcraft_doc::para::OBJ.len_utf8();
    let (before, after) = {
        let l = h.state_mut().session.layout();
        let pos = |off| Pos { story: StoryRef::Body, path: wordcraft_doc::Path::top(last), off };
        (l.caret(&pos(4)).unwrap(), l.caret(&pos(4 + obj)).unwrap())
    };
    let at = screen(&mut h, (before.x + after.x) / 2.0, before.top + before.height / 2.0);
    h.event(egui::Event::PointerMoved(at));
    h.app_frame();
    let press = egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::COMMAND };
    h.event_modifiers(press, egui::Modifiers::COMMAND);
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    steps(&mut h, 3);
    let s = &h.state().session;
    assert_eq!(s.sel.focus.path.last(), caption, "the caret went to the caption: {:?}", s.sel);
}

/// #3368: right-clicking a link dismisses the hover tooltip. A tooltip draws above the
/// context menu and covered its first items (Cut, Copy, Paste, Font…), so the menu looked
/// truncated; the tooltip must stand down while the menu owns the pointer.
#[test]
fn right_clicking_a_link_hides_the_hover_tooltip() {
    use egui_kittest::kittest::Queryable;
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("See here")), Default::default());
    a.run("select.text", json!({"text": "here"})).unwrap();
    a.run("insert.link", json!({"url": "https://example.com/very/long/tracking/url?with=parameters&and=still-more"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    steps(&mut h, 6);
    // Between the link's "h" and "e".
    let c = h.state_mut().session.layout().caret(&Pos { story: StoryRef::Body, path: wordcraft_doc::Path::top(0), off: 5 }).unwrap();
    let at = screen(&mut h, c.x, c.top + c.height / 2.0);
    h.event(egui::Event::PointerMoved(at));
    rest_for_tip(&mut h);
    let tips = |h: &H| h.query_all_by_label_contains("Click to follow link").count();
    let rows = |h: &H, label: &str| h.query_all_by_label_contains(label).count();
    assert!(tips(&h) > 0, "hovering the link shows its target");
    let (cut, copy, paste) = (rows(&h, "Cut"), rows(&h, "Copy"), rows(&h, "Paste"));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() });
        h.app_frame();
    }
    steps(&mut h, 2);
    assert!(
        rows(&h, "Cut") > cut && rows(&h, "Copy") > copy && rows(&h, "Paste") > paste,
        "the context menu is open: its Cut, Copy and Paste rows are visible"
    );
    assert_eq!(tips(&h), 0, "the link tooltip is gone, so it can't cover the menu");
}

/// #4501 follow-up: a press the canvas handles (here Ctrl+click following a link) is done with
/// the pointer, so the link tooltip stands down that frame; plain hovering shows it again.
#[test]
fn a_handled_press_skips_the_link_tooltip() {
    use egui::{Event, Modifiers, PointerButton};
    use egui_kittest::kittest::Queryable;
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("See here")), Default::default());
    a.run("select.text", json!({"text": "here"})).unwrap();
    a.run("insert.link", json!({"url": "https://example.com/"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    steps(&mut h, 6);
    let c = h.state_mut().session.layout().caret(&Pos { story: StoryRef::Body, path: wordcraft_doc::Path::top(0), off: 5 }).unwrap();
    let at = screen(&mut h, c.x, c.top + c.height / 2.0);
    h.event(Event::PointerMoved(at));
    rest_for_tip(&mut h);
    let tips = |h: &H| h.query_all_by_label_contains("Click to follow link").count();
    assert!(tips(&h) > 0, "hovering the link shows its target");
    h.event(Event::ModifiersChanged(Modifiers::COMMAND));
    h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::COMMAND });
    h.app_frame();
    assert_eq!(tips(&h), 0, "the Ctrl+click was handled: no tooltip that frame");
    h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::COMMAND });
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    rest_for_tip(&mut h);
    assert!(tips(&h) > 0, "hovering again shows the tooltip");
}

/// Hovering a link with Ctrl/⌘ held shows the pointing hand cursor (while plain hover keeps
/// the text cursor, plain text with Ctrl/⌘ keeps the text cursor, and Format Painter still takes
/// precedence).
#[test]
fn holding_command_over_a_link_shows_the_hand_cursor() {
    use craft::behavior::cursor::{Cursor, CursorIcon, PaintedCursor};
    use egui::{Event, Modifiers};
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("See here")), Default::default());
    a.run("select.text", json!({"text": "here"})).unwrap();
    a.run("insert.link", json!({"url": "https://example.com/"})).unwrap();
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    steps(&mut h, 6);
    let caret_at = |h: &mut H, off: usize| {
        let c = h.state_mut().session.layout().caret(&Pos { story: StoryRef::Body, path: wordcraft_doc::Path::top(0), off }).expect("caret");
        screen(h, c.x, c.top + c.height / 2.0)
    };
    let over_plain = caret_at(&mut h, 1);
    let over_link = caret_at(&mut h, 5);
    let painted = {
        let env = craft::ui::runtime::env::Env::of_root(&h.ctx);
        let shell = env.view().shell();
        shell.os == craft::host::target::Os::Windows && shell.runtime == craft::host::target::Runtime::Native
    };
    let text = if painted { Cursor::Painted(PaintedCursor::IBeam) } else { Cursor::System(CursorIcon::Text) };
    let cursor_at = |h: &mut H, at: Pos2, mods: Modifiers| -> Option<Cursor> {
        h.event(Event::ModifiersChanged(mods));
        h.event(Event::PointerMoved(at));
        h.app_frame();
        craft::ui::runtime::cursor::current(&h.ctx)
    };
    assert_eq!(cursor_at(&mut h, over_link, Modifiers::NONE), Some(text.clone()), "plain hover over link keeps text cursor");
    assert_eq!(cursor_at(&mut h, over_link, Modifiers::COMMAND), Some(Cursor::System(CursorIcon::PointingHand)), "Ctrl/Cmd over link shows hand");
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.app_frame();
    assert_eq!(craft::ui::runtime::cursor::current(&h.ctx), Some(text.clone()), "releasing Ctrl/Cmd over link restores text cursor");
    assert_eq!(cursor_at(&mut h, over_plain, Modifiers::COMMAND), Some(text), "Ctrl/Cmd over plain text keeps text cursor");
    h.state_mut().run("edit.formatPainter", json!({})).unwrap();
    assert_eq!(cursor_at(&mut h, over_link, Modifiers::COMMAND), Some(Cursor::System(CursorIcon::Copy)), "Format Painter still wins over link");
}

/// With Hide White Space on, a click in a page's band puts the caret on that page, and a click
/// on the cut margins either side of the seam lands on the page whose band it is nearest to.
#[test]
fn hiding_white_space_stacks_page_bands_and_keeps_hit_testing() {
    use egui::{Event, PointerButton};
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    // Page breaks inside one paragraph, as an opened file can have them; a typed one gets a paragraph of its own (#3403).
    for _ in 0..2 {
        a.run("text.insert", json!({"text": "Page text\u{000C}"})).unwrap();
    }
    a.run("text.insert", json!({"text": "Last page"})).unwrap();
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    a.run("view.hideWhiteSpace", json!({"value": true})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 2400.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    let layout = h.state_mut().session.layout();
    assert_eq!(layout.pages.len(), 3);
    let (body0, body1) = (layout.pages[0].body, layout.pages[1].body);
    // A line on page 2. The page breaks are characters of the one paragraph, so its offsets reach every page.
    let len = h.state().session.doc.para_at(&Pos::body(0, 0)).map_or(0, |p| p.text.len());
    let second = (0..=len).find_map(|off| layout.caret(&Pos::body(0, off)).filter(|c| c.page == 1)).expect("a line on page 2");
    let click = |h: &mut H, at: Pos2| {
        h.event(Event::PointerMoved(at));
        h.app_frame();
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Default::default() });
        h.app_frame();
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Default::default() });
        for _ in 0..3 {
            h.app_frame();
        }
        // Let the double-click time pass before the next click.
        for _ in 0..40 {
            h.app_frame();
        }
        let focus = h.state().session.sel.focus.clone();
        h.state_mut().session.layout().caret(&focus).map(|c| c.page)
    };
    let on_second = page_to_screen(h.state_mut(), 1, second.x + 1.0, second.top + second.height / 2.0).expect("page 2 on screen");
    assert_eq!(click(&mut h, on_second), Some(1), "a click in page 2's band is on page 2");
    // The pages' rects overlap across the seam, each over the margin the other hides. (A press in the cut margins
    // themselves is in the footer or header area, which from the body leaves the caret where it is, #2103.)
    // Just inside the bottom of page 1's text area, where page 2's hidden top margin lies too: page 1's.
    let below_first = page_to_screen(h.state_mut(), 0, body0.x + 20.0, body0.bottom() - 2.0).expect("page 1 on screen");
    assert!(h.state().canvas.shown.pages.iter().filter(|p| p.rect.contains(below_first)).count() == 2, "both pages lie under the point");
    assert_eq!(click(&mut h, below_first), Some(0), "the band of page 1 there belongs to page 1");
    // Just inside the top of page 2's text area, where page 1's hidden bottom margin lies too: page 2's.
    let above_second = page_to_screen(h.state_mut(), 1, body1.x + 20.0, body1.y + 2.0).expect("page 2 on screen");
    assert!(h.state().canvas.shown.pages.iter().filter(|p| p.rect.contains(above_second)).count() == 2, "both pages lie under the point");
    assert_eq!(click(&mut h, above_second), Some(1), "the band of page 2 there belongs to page 2");
    let under = pos_from_screen(h.state_mut(), above_second).and_then(|pos| layout.caret(&pos)).map(|c| c.page);
    assert_eq!(under, Some(1), "and so does the text the context menu finds under the pointer");
}

/// Kittest's `MissingGlyphPolicy::Panic` is right: a missing glyph is a bug. But the interface
/// fonts need not carry Japanese (craft-fonts is optional, and a CI Linux runner has no
/// Japanese system font), and these IME tests compose Japanese through the interface font
/// chain. Draw a stand-in for exactly those characters; every other missing glyph still panics.
fn kana_test_glyphs(ctx: &egui::Context) {
    ctx.add_glyph_rasterizer(egui::GlyphRasterizer::new("wordcraft::canvas::tests::kana", |req| {
        let kana =
            *req.family == egui::FontFamily::Proportional && !req.cluster.is_empty() && req.cluster.chars().all(|c| matches!(c, 'に' | 'ほ' | 'ん'));
        kana.then(|| egui::RasterizedGlyph {
            bitmap: egui::GlyphBitmap {
                image: egui::ColorImage::new([1, 1], vec![egui::Color32::WHITE]),
                offset_px: egui::vec2(0.0, 0.0),
                is_color: false,
            },
            advance_px: (req.font_size_px * 0.5).max(1.0),
        })
    }));
}

/// The fixture above must work with no Japanese font anywhere: only a bundled Latin face, the
/// strict missing-glyph policy, and the kana stand-in.
#[test]
fn the_ime_fixture_draws_kana_without_a_japanese_font() {
    let ctx = crate::test_harness::context();
    ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Panic);
    let mut fonts = egui::FontDefinitions::empty();
    fonts
        .font_data
        .insert("Latin".into(), std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../../../../assets/fonts/Inter-Regular.ttf"))));
    fonts.families.insert(egui::FontFamily::Proportional, vec!["Latin".into()]);
    ctx.set_fonts(fonts);
    kana_test_glyphs(&ctx);
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        let g = ui.painter().layout_no_wrap("にほん".into(), crate::theme::regular(14.0), egui::Color32::WHITE);
        assert_eq!(g.rows.first().map_or(0, |r| r.row.glyphs.len()), 3, "one glyph per composed kana");
    });
    output.textures_delta.clear();
}

/// While an input method composes, the caret and the candidate window sit at its cursor inside
/// the composition: the end of the range it reports, or the end of the text with no range. The
/// range comes from the OS and is clamped, whatever it holds.
#[test]
fn the_caret_follows_the_input_method_cursor_in_the_composition() {
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    app.run("document.setText", json!({"text": "The"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    // Added to the harness's context, not as the builder's context setup, which would replace the one that installs
    // the craft runtime.
    kana_test_glyphs(&h.ctx);
    for _ in 0..8 {
        h.app_frame();
    }
    let ime_x = |h: &H| h.output().platform_output.ime.as_ref().map(|ime| ime.cursor_rect.min.x);
    let start = ime_x(&h).expect("the canvas places the candidate window");
    let mut compose = |range: Option<std::ops::Range<usize>>| {
        h.event(egui::Event::Ime(egui::ImeEvent::Preedit { text: "にほん".into(), active_range_chars: range }));
        h.app_frame();
        h.app_frame();
        ime_x(&h).expect("the canvas places the candidate window")
    };
    let before = compose(Some(0..0));
    assert_eq!(before, start, "a cursor at the composition's start is the caret before composing");
    let end = compose(None);
    let mid = compose(Some(1..1));
    assert!(end > mid && mid > before, "the cursor moves through the composition: {before} {mid} {end}");
    assert_eq!(compose(Some(0..99)), end, "a range past the text ends at its end");
    assert_eq!(compose(Some(std::ops::Range { start: 5, end: 1 })), mid, "a reversed range uses its end");
    assert_eq!(compose(Some(usize::MAX..usize::MAX)), end);
    h.event(egui::Event::Ime(egui::ImeEvent::Commit("にほん".into())));
    h.app_frame();
    assert_eq!(h.state().canvas.ime_preedit_range, None, "the commit clears the range");
    assert!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).contains("にほん"));
}

/// #1169: Space and Enter type on the focused canvas without requesting an explicit IME
/// composition interrupt (`should_interrupt_composition`, e.g. via `ime_interrupt_now`). On X11
/// an IME interrupt recreates the XIM context and fcitx drops later keys; re-requesting focus on
/// the already-focused canvas does not change the IME owner and is not what this test guards.
#[test]
fn space_and_enter_on_the_canvas_do_not_interrupt_ime() {
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    app.run("document.setText", json!({"text": "The"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    assert!(h.state().canvas.focused(&h.ctx.clone()), "the canvas takes focus when the window opens");
    let key = |key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
    let ime_interrupted = |h: &H| h.output().platform_output.ime.as_ref().map(|ime| ime.should_interrupt_composition);

    // Space and Enter edit the document without interrupting IME.
    let paras_before = h.state().session.doc.body.len();
    h.event(key(egui::Key::Space));
    h.event(egui::Event::Text(" ".into()));
    h.app_frame();
    assert_eq!(ime_interrupted(&h), Some(false), "space must not recreate the XIM context");
    let text = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
    assert!(text.contains("The") && text.contains(' '), "the space is still inserted: {text:?}");
    assert!(h.state().canvas.focused(&h.ctx.clone()), "the canvas keeps the keyboard");
    h.event(key(egui::Key::Enter));
    h.app_frame();
    assert_eq!(ime_interrupted(&h), Some(false), "enter must not recreate the XIM context");
    assert!(h.state().session.doc.body.len() > paras_before, "enter inserts a paragraph break");
    assert!(h.state().canvas.focused(&h.ctx.clone()), "enter leaves the canvas focused");
}

/// A harness of `app` for the composition tests, past the frames the canvas needs to take focus.
fn composing_harness(app: WordApp) -> H {
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    h
}

/// The composition `text` as this frame drew it.
fn drawn_composition(h: &H, text: &str) -> Option<egui::epaint::TextShape> {
    h.output().shapes.iter().find_map(|c| match &c.shape {
        egui::Shape::Text(t) if t.galley.text() == text => Some(t.clone()),
        _ => None,
    })
}

/// The font family and size the first section of `t` is set in.
fn composition_font(t: &egui::epaint::TextShape) -> Option<egui::FontId> {
    t.galley.job.sections.first().map(|s| s.format.font_id.clone())
}

/// A Japanese, Chinese or Korean composition in Latin text is drawn in the text's face, whose
/// chain goes on with the interface fonts, CJK included: the kana come from there. Production
/// borrowed a document face for them instead, but only one of 16 MB or less, and on Windows
/// Japanese falls back to Microsoft YaHei (19 MB): the composition was a box until committed.
#[test]
fn a_cjk_composition_uses_the_cjk_ui_font() {
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    app.run("document.setText", json!({"text": "Hello"})).unwrap();
    app.run("caret.docEnd", json!({})).unwrap();
    let mut h = composing_harness(app);
    assert!(h.state().canvas.focused(&h.ctx.clone()), "the canvas takes focus when the window opens");
    let layout = h.state_mut().session.layout();
    let (run, _) = layout.typing_style(&h.state().session.sel.focus, 0).expect("the run text typed here takes");
    assert!(!run.requested_face.covers('に'), "the document's Latin face has no kana: {:?}", run.requested_face);
    h.event(egui::Event::Ime(egui::ImeEvent::Preedit { text: "にほん".into(), active_range_chars: None }));
    for _ in 0..4 {
        h.app_frame();
    }
    assert_eq!(h.state().canvas.ime_preedit, "にほん");
    let drawn = drawn_composition(&h, "にほん").expect("the composition is drawn");
    let row = drawn.galley.rows.first().expect("a row");
    assert_eq!(row.glyphs.len(), 3, "one glyph per composed kana");
    let family = composition_font(&drawn).map(|f| f.family).expect("a font");
    assert_eq!(family, egui::FontFamily::Name(format!("face+ui:{}", super::caret::face_key(run.requested_face)).into()), "in the text's face");
    // The framework serves the face with the interface fonts behind it; what the face lacks is drawn from them, so each
    // kana has a full-width glyph (a missing one would be a narrow box or nothing).
    let size = composition_font(&drawn).map(|f| f.size).expect("a size");
    assert!(
        row.glyphs.iter().all(|g| g.advance_width >= size * 0.8),
        "the kana come from the interface fonts: {:?}",
        row.glyphs.iter().map(|g| g.advance_width).collect::<Vec<_>>()
    );
}

/// The composition is drawn in the font and size of the text it goes into, as Word draws it, its
/// first baseline on the line's. It was drawn in the interface font at 0.8 of the line's height,
/// which made Latin letters look larger and heavier than the same letters once committed.
#[test]
fn the_composition_takes_the_documents_font_and_size() {
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    app.run("document.setText", json!({"text": "Hello"})).unwrap();
    app.run("select.all", json!({})).unwrap();
    app.run("format.size", json!({"size": 20})).unwrap();
    app.run("caret.docEnd", json!({})).unwrap();
    let mut h = composing_harness(app);
    let layout = h.state_mut().session.layout();
    let (run, base) = layout.typing_style(&h.state().session.sel.focus, 0).expect("the run text typed here takes");
    assert_eq!(run.size, 20.0, "the size of the text before the caret");
    let caret = layout.caret(&h.state().session.sel.focus).expect("a caret");
    assert!(base > caret.top && base < caret.top + caret.height, "the baseline lies within the caret: {base} in {caret:?}");
    // The caret's IME rectangle gives the caret's top and the page's scale on screen, before the composition moves it.
    let ime = h.output().platform_output.ime.as_ref().map(|i| i.cursor_rect).expect("the caret's IME rectangle");
    let scale = ime.height() / caret.height;
    h.event(egui::Event::Ime(egui::ImeEvent::Preedit { text: "tottori".into(), active_range_chars: None }));
    for _ in 0..4 {
        h.app_frame();
    }
    let drawn = drawn_composition(&h, "tottori").expect("the composition is drawn");
    let font = composition_font(&drawn).expect("a font");
    assert_eq!(font.family, egui::FontFamily::Name(format!("face+ui:{}", super::caret::face_key(run.requested_face)).into()), "the text's face");
    assert!((font.size - 20.0 * scale).abs() < 0.01, "{} at scale {scale}", font.size);
    let row = drawn.galley.rows.first().expect("a row");
    let baseline = drawn.pos.y + row.pos.y + row.glyphs.first().expect("a glyph").pos.y;
    let want = ime.min.y + (base - caret.top) * scale;
    assert!((baseline - want).abs() < 0.5, "drawn baseline {baseline}, the line's {want}");
    // A composition isn't text until it is committed.
    assert_eq!(h.state().session.doc.plain_text(StoryRef::Body), "Hello");
}

/// The composition's size never fails egui, which draws each glyph into its font atlas and
/// panics on one wider than the atlas. In 1,638-point text at 500% the text's size is about
/// 11,000 points, so the composition is drawn smaller.
#[test]
fn a_composition_at_the_largest_size_and_zoom_is_drawn_smaller() {
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    app.run("document.setText", json!({"text": "W"})).unwrap();
    app.run("select.all", json!({})).unwrap();
    app.run("format.size", json!({"size": 1638})).unwrap();
    app.run("caret.docEnd", json!({})).unwrap();
    app.run("view.zoom", json!({"value": 500})).unwrap();
    let mut h = composing_harness(app);
    h.event(egui::Event::Ime(egui::ImeEvent::Preedit { text: "WWW".into(), active_range_chars: None }));
    for _ in 0..4 {
        h.app_frame();
    }
    let size = drawn_composition(&h, "WWW").and_then(|t| composition_font(&t)).map(|f| f.size);
    let most = (h.ctx.input(|i| i.max_texture_side) as f32 / 4.0).min(1024.0) / h.ctx.pixels_per_point();
    assert!(size.is_some_and(|s| s > 1.0 && s <= most), "{size:?}, at most {most}");
}

/// The outgoing IME descriptor is built from settled, visible logical text. A pre-edit does
/// not change the model; an accepted commit alone earns `InputMethod`; ordinary typing earns
/// `Other`. The commit mixes Korean, Japanese, ASCII and an emoji.
#[test]
fn ime_descriptor_reports_visible_logical_text_and_exact_cause() {
    use egui::ImeChangeCause;
    let app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("ab")), Default::default());
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    // Added to the harness's context, not as the builder's context setup, which would replace the one that installs
    // the craft runtime.
    kana_test_glyphs(&h.ctx);
    for _ in 0..8 {
        h.app_frame();
    }
    h.state_mut().session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 2));
    h.app_frame();
    let text = |h: &H| h.output().platform_output.ime.as_ref().and_then(|i| i.surrounding_text.available()).map(|p| p.text.clone());
    let cause = |h: &H| h.output().platform_output.ime.as_ref().map(|i| i.change_cause);
    assert_eq!(text(&h), Some("ab".into()), "the committed text is available");
    h.event(egui::Event::Ime(egui::ImeEvent::Preedit { text: "に".into(), active_range_chars: None }));
    h.app_frame();
    assert_eq!(text(&h), Some("ab".into()), "the pre-edit never enters the committed model");
    assert_eq!(cause(&h), Some(ImeChangeCause::Other), "a pre-edit is no mutation");
    h.event(egui::Event::Ime(egui::ImeEvent::Commit("한日本A😀".into())));
    h.app_frame();
    assert!(text(&h).unwrap_or_default().contains("한日本A😀"), "the commit is in the visible text");
    assert_eq!(cause(&h), Some(ImeChangeCause::InputMethod), "an accepted commit is the IME's change");
    h.event(egui::Event::Text("x".into()));
    h.app_frame();
    assert_eq!(cause(&h), Some(ImeChangeCause::Other), "ordinary typing is an application change");
}

/// Tracked deletions never go to the input method. The caret may straddle one and the
/// selection direction survives the visible mapping.
#[test]
fn ime_descriptor_hides_tracked_deletions_and_preserves_reversed_selection() {
    use wordcraft_doc::props::CharProps;
    use wordcraft_doc::{Paragraph, Run, para_block};
    let mut p = Paragraph::new();
    p.text = "abDELcd".into();
    p.runs = vec![
        Run { len: 2, props: CharProps::default() },
        Run { len: 3, props: CharProps { del: Some(0), ..Default::default() } },
        Run { len: 2, props: CharProps::default() },
    ];
    let mut doc = wordcraft_doc::Document::from_text("x");
    doc.body = vec![para_block(p)];
    let app = WordApp::new(wordcraft_engine::Session::new(doc), Default::default());
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    h.state_mut().session.sel = wordcraft_engine::Selection { anchor: wordcraft_doc::Pos::body(0, 2), focus: wordcraft_doc::Pos::body(0, 7) };
    h.app_frame();
    let payload = |h: &H| h.output().platform_output.ime.as_ref().and_then(|i| i.surrounding_text.available()).cloned();
    let p = payload(&h).expect("the visible text is available");
    assert_eq!(p.text, "abcd");
    assert_eq!(p.cursor, 4);
    assert_eq!(p.anchor, 2, "the reversed selection stays reversed");
}

/// Byte deletion keeps the selection out of both erased sides, then the commit replaces it;
/// both accepted mutations are `InputMethod` receipts over bounded snapshots.
#[test]
fn ime_byte_deletion_preserves_the_selection_and_earns_input_method() {
    use egui::ImeChangeCause;
    let app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("abcd")), Default::default());
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    h.state_mut().session.sel = wordcraft_engine::Selection { anchor: wordcraft_doc::Pos::body(0, 3), focus: wordcraft_doc::Pos::body(0, 1) };
    h.app_frame();
    let cause = |h: &H| h.output().platform_output.ime.as_ref().map(|i| i.change_cause);
    h.event(egui::Event::Ime(egui::ImeEvent::DeleteSurroundingBytes { before_bytes: 1, after_bytes: 1 }));
    h.app_frame();
    let body = |h: &H| h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).trim_end().to_string();
    assert_eq!(body(&h), "bc", "the selected text is preserved");
    assert_eq!(h.state().session.sel.anchor.off, 2, "the selection anchor moved with the erased prefix");
    assert_eq!(h.state().session.sel.focus.off, 0);
    assert_eq!(cause(&h), Some(ImeChangeCause::InputMethod), "an accepted deletion is the IME's change");
    h.event(egui::Event::Ime(egui::ImeEvent::Commit("X".into())));
    h.app_frame();
    assert_eq!(body(&h), "X", "the commit replaces the preserved selection");
    assert_eq!(cause(&h), Some(ImeChangeCause::InputMethod), "delete plus commit chain into one IME change");
}

/// A selection wider than the protocol limit is honestly unavailable, not truncated.
#[test]
fn ime_descriptor_is_unavailable_for_a_too_wide_selection() {
    let app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text(&"a".repeat(5000))), Default::default());
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    h.state_mut().session.sel = wordcraft_engine::Selection { anchor: wordcraft_doc::Pos::body(0, 0), focus: wordcraft_doc::Pos::body(0, 5000) };
    h.app_frame();
    let ime = h.output().platform_output.ime.clone().expect("the canvas owns the IME context");
    assert!(ime.surrounding_text.available().is_none(), "a 5000-byte selection is unavailable");
}

/// Replacing the document starts a new IME context; caret motion inside it does not.
#[test]
fn ime_generation_changes_on_document_replacement_but_not_on_caret_motion() {
    let app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("hello")), Default::default());
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    let generation = |h: &H| h.output().platform_output.ime.as_ref().map(|i| i.context_generation);
    let first = generation(&h).expect("an IME context");
    h.state_mut().run("caret.right", json!({})).unwrap();
    h.app_frame();
    assert_eq!(generation(&h), Some(first), "caret motion keeps the context");
    h.state_mut().session.set_document(wordcraft_doc::Document::from_text("new"));
    h.app_frame();
    assert!(generation(&h) > Some(first), "a replaced document starts a new context");
}

/// An equation's structured tree has no reversible surrounding text: report `Unavailable`
/// while keeping the stable editing-session context and candidate geometry through caret
/// motion. A real content commit is proved by the engine's checked revision and earns
/// `InputMethod`.
#[test]
fn ime_equation_is_unavailable_with_a_stable_session_context() {
    use egui::ImeChangeCause;
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    app.run("insert.equation", json!({"linear": "x+y"})).unwrap();
    assert!(app.session.math.is_some(), "the equation is being edited");
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    let ime = h.output().platform_output.ime.clone().expect("the equation places its candidate window");
    assert!(ime.surrounding_text.available().is_none(), "no fabricated equation surroundings");
    let generation = ime.context_generation;
    h.state_mut().run("equation.move", json!({"dir": "left"})).unwrap();
    h.app_frame();
    let moved = h.output().platform_output.ime.clone().expect("still editing");
    assert_eq!(moved.context_generation, generation, "caret motion keeps the equation's IME context");
    assert!(moved.surrounding_text.available().is_none());
    h.event(egui::Event::Ime(egui::ImeEvent::Commit("z".into())));
    h.app_frame();
    let committed = h.output().platform_output.ime.clone().expect("still editing");
    assert_eq!(committed.change_cause, ImeChangeCause::InputMethod, "the engine revision proves the content commit");
    assert!(committed.surrounding_text.available().is_none());
}

/// A transformed equation commit (build-up or Math AutoCorrect) is `Other`: the engine's
/// per-command outcome marks it transformed even though the revision moved and content
/// changed. The equation really built up; no InputMethod receipt is fabricated.
#[test]
fn ime_transformed_equation_commits_are_other() {
    use egui::ImeChangeCause;
    for (typed, latex) in [("a/b ", "\\frac{a}{b}"), ("\\alpha ", "\\alpha")] {
        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        app.run("insert.equation", json!({})).unwrap();
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        for _ in 0..8 {
            h.app_frame();
        }
        h.event(egui::Event::Ime(egui::ImeEvent::Commit(typed.into())));
        h.app_frame();
        let info = h.state_mut().run("equation.get", json!({})).unwrap();
        assert_eq!(info["latex"].as_str(), Some(latex), "the commit was transformed: {typed:?}");
        let ime = h.output().platform_output.ime.clone().expect("still editing the equation");
        assert_eq!(ime.change_cause, ImeChangeCause::Other, "an automatic equation rewrite is not the IME's own edit: {typed:?}");
    }
}

/// A literal IME commit after an earlier AutoCorrect is still the IME's own change. The
/// stale `"AutoFormat"` undo label left by that earlier step must not classify this command.
#[test]
fn ime_literal_commit_after_autoformat_is_input_method() {
    use egui::ImeChangeCause;
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    for text in ["Word", " ", "(c)", " "] {
        app.run("text.insert", json!({"text": text})).unwrap();
    }
    assert_eq!(app.session.undo_label(), Some("AutoFormat"), "the earlier AutoCorrect left its undo label");
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    h.event(egui::Event::Ime(egui::ImeEvent::Commit("x".into())));
    h.app_frame();
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).trim_end(), "Word \u{a9} x");
    let ime = h.output().platform_output.ime.clone().expect("an IME context");
    assert_eq!(ime.change_cause, ImeChangeCause::InputMethod, "the literal commit is not the earlier AutoFormat");
}

/// A Vietnamese IME may commit a whole word and the space that finished it (#11595).
/// The application must report the sentence capital as its own rewrite.
#[test]
fn ime_word_with_finishing_space_capitalizes_and_reports_application_change() {
    use egui::ImeChangeCause;
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    app.session.set_editing_language(Some("vi-VN"));
    app.run("text.insert", json!({"text": "Xin chào. "})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    h.event(egui::Event::Ime(egui::ImeEvent::Preedit { text: "đây".into(), active_range_chars: None }));
    h.app_frame();
    h.event(egui::Event::Ime(egui::ImeEvent::Commit("đây ".into())));
    h.app_frame();
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Xin chào. Đây ");
    let ime = h.output().platform_output.ime.clone().expect("an IME context");
    assert_eq!(ime.change_cause, ImeChangeCause::Other, "AutoCorrect changes the committed text");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Xin chào. đây ");
}

/// A real allocator exhaustion (not a hand-built stamp) keeps the engine revision absent;
/// an equation commit and a wide body deletion still happen but can never certify a receipt.
#[test]
fn exhausted_ime_revisions_never_certify_equation_or_wide_body_edits() {
    use egui::ImeChangeCause;
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    app.run("insert.equation", json!({"linear": "x"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    h.state_mut().session.exhaust_ime_state_revision();
    h.app_frame();
    assert_eq!(h.state_mut().session.ime_state_revision(), None, "the allocator is exhausted");
    h.event(egui::Event::Ime(egui::ImeEvent::Commit("y".into())));
    h.app_frame();
    let linear = h.state_mut().run("equation.get", json!({})).unwrap()["linear"].as_str().unwrap_or_default().to_string();
    assert_eq!(linear, "xy", "the real commit still happened");
    let ime = h.output().platform_output.ime.clone().expect("still editing the equation");
    assert_eq!(ime.change_cause, ImeChangeCause::Other, "without a revision the change cannot be certified");

    let app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text(&"a".repeat(5000))), Default::default());
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    h.state_mut().session.sel = wordcraft_engine::Selection { anchor: wordcraft_doc::Pos::body(0, 1), focus: wordcraft_doc::Pos::body(0, 5000) };
    h.app_frame();
    h.state_mut().session.exhaust_ime_state_revision();
    h.app_frame();
    h.event(egui::Event::Ime(egui::ImeEvent::DeleteSurroundingBytes { before_bytes: 1, after_bytes: 0 }));
    h.app_frame();
    let body = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
    assert_eq!(body.matches('a').count(), 4999, "the wide body delete still happened");
    let ime = h.output().platform_output.ime.clone().expect("an IME context");
    assert_eq!(ime.change_cause, ImeChangeCause::Other, "the exhausted revision cannot prove the delete");
}

/// A body replaced under the same document id starts a new IME context and interrupts the
/// live composition, even when the replacement text (and so the bounded window) is identical.
#[test]
fn ime_generation_changes_on_body_replacement_with_the_same_text() {
    let app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("hello")), Default::default());
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    // Added to the harness's context, not as the builder's context setup, which would replace the one that installs
    // the craft runtime.
    kana_test_glyphs(&h.ctx);
    for _ in 0..8 {
        h.app_frame();
    }
    h.event(egui::Event::Ime(egui::ImeEvent::Preedit { text: "に".into(), active_range_chars: None }));
    h.app_frame();
    assert_eq!(h.state().canvas.ime_preedit.as_str(), "に");
    let first = h.output().platform_output.ime.as_ref().map(|i| i.context_generation).expect("an IME context");
    h.state_mut().run("document.setText", json!({"text": "hello"})).unwrap();
    h.app_frame();
    let ime = h.output().platform_output.ime.clone().expect("the canvas still owns the IME context");
    assert!(ime.context_generation > first, "a replaced body starts a new context");
    assert!(ime.should_interrupt_composition, "the old composition is interrupted");
    assert!(h.state().canvas.ime_preedit.is_empty(), "the old pre-edit is not kept");
    assert!(ime.surrounding_text.available().is_some(), "the new body still has surroundings");
}

/// Undo (and a version restore) puts a whole body back: the IME generation follows it too.
#[test]
fn ime_generation_changes_on_undo_and_version_restore() {
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("one")), Default::default());
    app.run("file.versions", json!({"save": "v1"})).unwrap();
    app.run("document.setText", json!({"text": "two"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    let generation = |h: &H| h.output().platform_output.ime.as_ref().map(|i| i.context_generation);
    let first = generation(&h).expect("an IME context");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.app_frame();
    assert!(generation(&h) > Some(first), "Undo swaps the body back");
    let after_undo = generation(&h);
    h.state_mut().run("file.versions", json!({"restore": 0})).unwrap();
    h.app_frame();
    assert!(generation(&h) > after_undo, "a version restore replaces the body");
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).trim_end(), "one");
}

/// With smart quotes off the engine inserts the quote as typed: that is the input method's
/// own edit and earns an `InputMethod` receipt (it used to be forced to `Other`).
#[test]
fn ime_apostrophe_with_smart_quotes_off_is_an_input_method_change() {
    use egui::ImeChangeCause;
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    app.run("tools.autocorrect", json!({"smartQuotes": false})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    h.event(egui::Event::Ime(egui::ImeEvent::Commit("'".into())));
    h.app_frame();
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).trim_end(), "'", "the quote is not curled");
    let ime = h.output().platform_output.ime.clone().expect("an IME context");
    assert_eq!(ime.change_cause, ImeChangeCause::InputMethod, "the engine inserted it unchanged");
}

/// With smart quotes on, the same commit is AutoFormat work and stays `Other` (the existing
/// contract), so the fix distinguishes the two instead of always assuming a transformation.
#[test]
fn ime_apostrophe_with_smart_quotes_on_stays_other() {
    use egui::ImeChangeCause;
    let app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    // Smart quotes are on by default.
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    h.event(egui::Event::Ime(egui::ImeEvent::Commit("'".into())));
    h.app_frame();
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).trim_end(), "\u{2018}", "curled");
    let ime = h.output().platform_output.ime.clone().expect("an IME context");
    assert_eq!(ime.change_cause, ImeChangeCause::Other, "AutoFormat changed the text");
}

/// A real IME-only literal commit is the input method's own edit.
#[test]
fn ime_literal_commit_is_input_method() {
    use egui::ImeChangeCause;
    let app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    h.event(egui::Event::Ime(egui::ImeEvent::Commit("literal".into())));
    h.app_frame();
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).trim_end(), "literal");
    let ime = h.output().platform_output.ime.clone().expect("an IME context");
    assert_eq!(ime.change_cause, ImeChangeCause::InputMethod);
}

/// A formatting change before an IME commit in the same frame must force `Other`, even
/// though an available body stamp cannot see the style change.
#[test]
fn para_alignment_before_ime_commit_is_other() {
    use egui::ImeChangeCause;
    let app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("hello")), Default::default());
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    h.state_mut().session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 5));
    h.app_frame();
    h.state_mut().run("para.alignCenter", json!({})).unwrap();
    h.event(egui::Event::Ime(egui::ImeEvent::Commit("x".into())));
    h.app_frame();
    let ime = h.output().platform_output.ime.clone().expect("an IME context");
    assert_eq!(ime.change_cause, ImeChangeCause::Other, "an application change before the receipt poisons the frame");
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).trim_end(), "hellox");
    assert_eq!(
        h.state().session.doc.para_at(&wordcraft_doc::Pos::body(0, 0)).and_then(|p| p.props.align),
        Some(wordcraft_doc::props::Align::Center),
        "the application command really ran"
    );
}

/// A formatting change after an accepted IME commit in the same frame must also force
/// `Other`: the pending application signal survives the receipt and is drained at observation.
#[test]
fn para_alignment_after_ime_commit_is_other() {
    use egui::ImeChangeCause;
    let app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("hello")), Default::default());
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    h.state_mut().session.sel = wordcraft_engine::Selection::caret(wordcraft_doc::Pos::body(0, 5));
    h.app_frame();
    h.event(egui::Event::Ime(egui::ImeEvent::Commit("x".into())));
    h.event(egui::Event::Key {
        key: egui::Key::E,
        physical_key: Some(egui::Key::E),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    });
    h.app_frame();
    // The chord fires its command in that pass; the app runs fired commands when the next pass begins.
    h.app_frame();
    let ime = h.output().platform_output.ime.clone().expect("an IME context");
    assert_eq!(ime.change_cause, ImeChangeCause::Other, "an application change after the receipt poisons the frame");
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).trim_end(), "hellox");
    assert_eq!(
        h.state().session.doc.para_at(&wordcraft_doc::Pos::body(0, 0)).and_then(|p| p.props.align),
        Some(wordcraft_doc::props::Align::Center),
        "the application command really ran"
    );
}

/// A selected non-empty SmartArt graphic consumes an IME commit as an application edit: its
/// item changes, the body does not, and the frame is `Other`.
#[test]
fn smart_art_item_ime_commit_is_other_and_does_not_reach_the_body() {
    use egui::ImeChangeCause;
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    app.run("insert.smartArt", json!({"items": ["A"]})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    h.event(egui::Event::Ime(egui::ImeEvent::Commit("x".into())));
    h.app_frame();
    let body = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).trim_end().to_string();
    assert_eq!(body, "", "the commit must not fall through into the body");
    let item = wordcraft_engine::cmd::smart_art::selected_smart_art(&h.state().session).and_then(|g| g.items.first().map(|i| i.text.clone()));
    assert_eq!(item.as_deref(), Some("Ax"), "the SmartArt item really changed");
    let ime = h.output().platform_output.ime.clone().expect("an IME context");
    assert_eq!(ime.change_cause, ImeChangeCause::Other);
}

/// A selected graphic with no items consumes the commit without editing anything. The body
/// stays empty and no InputMethod receipt is fabricated.
#[test]
fn empty_smart_art_ime_commit_is_consumed_without_body_insertion() {
    use egui::ImeChangeCause;
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    app.run("insert.smartArt", json!({"items": ["A"]})).unwrap();
    // `insert.smartArt` refuses an empty item list, but an imported/edited model may hold
    // none: make the selected graphic empty while keeping its identity.
    let at = app.session.sel.ordered().0;
    if let Some(wordcraft_doc::InlineObject::Graphic { graphic, .. }) =
        app.session.doc.para_mut(at.story, &at.path).expect("paragraph").object_at_mut(at.off)
        && let Some(spec) = std::sync::Arc::make_mut(graphic).smart_art.as_mut()
    {
        std::sync::Arc::make_mut(spec).items.clear();
    }
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    let depth = h.state().session.undo_depth();
    h.event(egui::Event::Ime(egui::ImeEvent::Commit("x".into())));
    h.app_frame();
    assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).trim_end(), "", "no body insertion");
    assert_eq!(h.state().session.undo_depth(), depth, "consuming an empty graphic changes no document");
    let ime = h.output().platform_output.ime.clone().expect("an IME context");
    assert_eq!(ime.change_cause, ImeChangeCause::Other, "no receipt and no application edit");
}

/// A wide selection's surrounding text is unavailable; deleting inside it still earns
/// `InputMethod` when both engine revisions are present and strictly increase.
#[test]
fn ime_wide_unavailable_deletion_uses_engine_revisions() {
    use egui::ImeChangeCause;
    let app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text(&"a".repeat(5000))), Default::default());
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    // A wide selection with one character before it: the counted deletion is outside the
    // selection, so the selection stays wide (unavailable) after it.
    h.state_mut().session.sel = wordcraft_engine::Selection { anchor: wordcraft_doc::Pos::body(0, 1), focus: wordcraft_doc::Pos::body(0, 5000) };
    h.app_frame();
    let before = h.output().platform_output.ime.clone().expect("an IME context");
    assert!(before.surrounding_text.available().is_none(), "the wide selection is unavailable");
    h.event(egui::Event::Ime(egui::ImeEvent::DeleteSurroundingBytes { before_bytes: 1, after_bytes: 0 }));
    h.app_frame();
    let body = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
    assert_eq!(body.matches('a').count(), 4999);
    let after = h.output().platform_output.ime.clone().expect("an IME context");
    assert!(after.surrounding_text.available().is_none(), "the selection is still wide after the deletion");
    assert_eq!(after.change_cause, ImeChangeCause::InputMethod, "the engine revisions prove the change");
}

/// A transactional equation delete that cannot make progress is refused as a whole and
/// interrupts the composition without a receipt.
#[test]
fn ime_equation_delete_at_start_is_refused_without_a_receipt() {
    use egui::ImeChangeCause;
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    app.run("insert.equation", json!({"linear": "x+y"})).unwrap();
    app.run("equation.move", json!({"dir": "home"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    // A composition is under way: the framework interrupts a composition it has seen (a pre-edit the page shows).
    h.event(egui::Event::Ime(egui::ImeEvent::Preedit { text: "z".into(), active_range_chars: None }));
    h.app_frame();
    assert_eq!(h.state().canvas.ime_preedit.as_str(), "z");
    h.event(egui::Event::Ime(egui::ImeEvent::DeleteSurrounding { before_chars: 1, after_chars: 0 }));
    h.app_frame();
    let linear = h.state_mut().run("equation.get", json!({})).unwrap()["linear"].as_str().unwrap_or_default().to_string();
    assert_eq!(linear, "x+y", "nothing is deleted");
    let ime = h.output().platform_output.ime.clone().expect("an IME context");
    assert_ne!(ime.change_cause, ImeChangeCause::InputMethod);
    assert!(ime.should_interrupt_composition, "the refused equation delete interrupts the composition");
}

/// A byte-counted replacement inside an equation is refused as a whole: nothing is deleted,
/// only the immediately paired stale `Text`/`Commit` is dropped and the composition is
/// interrupted. A later direct commit in the same raw batch or a later frame is fresh input
/// and applies, so the adjacent-pair bound never swallows it.
#[test]
fn ime_equation_byte_delete_drops_only_its_immediate_replacement() {
    use egui::ImeChangeCause;
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    app.run("insert.equation", json!({"linear": "x+y"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    let linear = |h: &mut H| h.state_mut().run("equation.get", json!({})).unwrap()["linear"].as_str().unwrap_or_default().to_string();
    // Harness::event steps each queued event in a separate frame. Insert the complete
    // protocol replacement into RawInput to exercise a single native input batch.
    h.input_mut().events.extend([
        egui::Event::Ime(egui::ImeEvent::DeleteSurroundingBytes { before_bytes: 1, after_bytes: 0 }),
        egui::Event::Ime(egui::ImeEvent::Commit("Z".into())),
        egui::Event::Ime(egui::ImeEvent::Commit("W".into())),
    ]);
    h.app_frame();
    assert_eq!(linear(&mut h), "x+yW", "the adjacent stale commit is dropped and the next direct commit applies");
    let ime = h.output().platform_output.ime.clone().expect("still editing the equation");
    assert_eq!(ime.change_cause, ImeChangeCause::InputMethod, "the fresh direct commit is the input method's change");
    assert!(ime.should_interrupt_composition, "the refused byte deletion still interrupts the stale composition");

    // An adjacent `Text` + `Commit` pair is one replacement; a third commit is fresh.
    let base = linear(&mut h);
    h.input_mut().events.extend([
        egui::Event::Ime(egui::ImeEvent::DeleteSurroundingBytes { before_bytes: 1, after_bytes: 0 }),
        egui::Event::Text("Q".into()),
        egui::Event::Ime(egui::ImeEvent::Commit("Q2".into())),
        egui::Event::Ime(egui::ImeEvent::Commit("R".into())),
    ]);
    h.app_frame();
    assert_eq!(linear(&mut h), format!("{base}R"), "the adjacent pair is dropped, not every later commit");
    let ime = h.output().platform_output.ime.clone().expect("still editing the equation");
    assert_eq!(ime.change_cause, ImeChangeCause::InputMethod);
    assert!(ime.should_interrupt_composition);

    // A refused deletion with no replacement in its batch must not swallow a later direct
    // commit, even with no pre-edit before it.
    h.event(egui::Event::Ime(egui::ImeEvent::DeleteSurroundingBytes { before_bytes: 1, after_bytes: 0 }));
    h.app_frame();
    let base = linear(&mut h);
    assert_eq!(linear(&mut h), "x+yWR", "the refused deletion alone changed nothing");
    h.event(egui::Event::Ime(egui::ImeEvent::Commit("Y".into())));
    h.app_frame();
    assert_eq!(linear(&mut h), format!("{base}Y"), "a later direct commit applies without a pre-edit");
    let ime = h.output().platform_output.ime.clone().expect("still editing the equation");
    assert_eq!(ime.change_cause, ImeChangeCause::InputMethod, "the fresh commit is the input method's change");
    assert!(!ime.should_interrupt_composition, "the fresh commit is not treated as stale");
}

/// A satisfied transactional equation delete commits content and earns one `InputMethod`
/// receipt over the checked unavailable revisions.
#[test]
fn ime_equation_delete_is_one_input_method_change() {
    use egui::ImeChangeCause;
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    app.run("insert.equation", json!({"linear": "x+y"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    h.event(egui::Event::Ime(egui::ImeEvent::DeleteSurrounding { before_chars: 1, after_chars: 0 }));
    h.app_frame();
    let linear = h.state_mut().run("equation.get", json!({})).unwrap()["linear"].as_str().unwrap_or_default().to_string();
    assert_eq!(linear, "x+");
    let ime = h.output().platform_output.ime.clone().expect("still editing the equation");
    assert_eq!(ime.change_cause, ImeChangeCause::InputMethod, "the engine revision proves the delete");
}

/// An application change in an equation context and an IME commit in the same frame are
/// `Other` in both orders, just as for body text.
#[test]
fn ime_equation_context_mixes_with_application_changes() {
    use egui::ImeChangeCause;
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    app.run("insert.equation", json!({"linear": "x"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    h.state_mut().run("equation.justify", json!({"jc": "left"})).unwrap();
    h.event(egui::Event::Ime(egui::ImeEvent::Commit("y".into())));
    h.app_frame();
    let before = h.output().platform_output.ime.clone().expect("still editing");
    assert_eq!(before.change_cause, ImeChangeCause::Other, "an application change before the receipt poisons the frame");
    let linear = h.state_mut().run("equation.get", json!({})).unwrap()["linear"].as_str().unwrap_or_default().to_string();
    assert_eq!(linear, "xy");

    h.event(egui::Event::Ime(egui::ImeEvent::Commit("z".into())));
    h.app_frame();
    let accepted = h.output().platform_output.ime.clone().expect("still editing");
    assert_eq!(accepted.change_cause, ImeChangeCause::InputMethod);
    h.state_mut().run("equation.justify", json!({"jc": "right"})).unwrap();
    h.app_frame();
    let after = h.output().platform_output.ime.clone().expect("still editing");
    assert_eq!(after.change_cause, ImeChangeCause::Other, "an application change after the receipt poisons the frame");
}

/// Replacing the edited equation under the same document id gives it a fresh session token:
/// the IME context changes and the old composition is interrupted.
#[test]
fn ime_equation_replacement_starts_a_new_context() {
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    app.run("insert.equation", json!({"linear": "x+y"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..8 {
        h.app_frame();
    }
    // A composition is under way in the old equation: the framework interrupts a composition it has seen.
    h.event(egui::Event::Ime(egui::ImeEvent::Preedit { text: "w".into(), active_range_chars: None }));
    h.app_frame();
    assert_eq!(h.state().canvas.ime_preedit.as_str(), "w");
    let first = h.output().platform_output.ime.as_ref().map(|i| i.context_generation).expect("an IME context");
    h.state_mut().run("insert.equation", json!({"linear": "z"})).unwrap();
    h.app_frame();
    let ime = h.output().platform_output.ime.clone().expect("the new equation owns the context");
    assert!(ime.context_generation > first, "a new equation editing session is a new context");
    assert!(ime.should_interrupt_composition, "the old equation composition is interrupted");
    assert!(h.state().session.math.is_some(), "the new equation is being edited");
}

/// A page drawn without a dragged object must not pass for the page with it: the drag's start
/// and end change the page's texture key once each, so the page is rendered again then and
/// only then. Without this, the old raster — the object still on it where it was — stays while
/// the preview follows the pointer, and the object shows twice.
#[test]
fn the_view_key_changes_when_a_drag_takes_an_object_off_the_page() {
    let doc = wordcraft_doc::Document::from_text("Hello WordCraft");
    let app = WordApp::new(wordcraft_engine::Session::new(doc), Default::default());
    let object = Pos::body(0, 5);
    let hidden = view_key(&app, false, Some(&object));
    assert_ne!(hidden, view_key(&app, false, None), "the page without the dragged object is rendered again");
    assert_eq!(hidden, view_key(&app, false, Some(&object)), "the same drag keeps the key: no re-render every frame");
}

#[test]
fn only_pages_follow_the_systems_text_settings() {
    use crate::screen_text::ScreenText;
    // Previews and thumbnails are cached without the system's settings in their keys: they are
    // drawn the platform's fixed way. Thumbnails are not baseline-snapped either.
    let (screen, thumb) = (screen_render_options(), thumbnail_render_options());
    for opts in [&screen, &thumb] {
        assert_eq!((opts.text_darkening, opts.hinting, opts.lcd), (ScreenText::PLATFORM.darkening, ScreenText::PLATFORM.hinting, None));
    }
    assert!(screen.baseline_snap && !thumb.baseline_snap);
    // A page takes the same until the app has asked the system (tests never do).
    let a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    let page = page_render_options(&a, false);
    assert_eq!((page.text_darkening, page.hinting, page.baseline_snap), (screen.text_darkening, screen.hinting, true));
}

#[test]
fn subpixel_text_follows_the_choice_the_system_and_the_screen() {
    use super::pages::lcd_for;
    use crate::screen_text::SubpixelOrder::{Bgr, Rgb};
    use wordcraft_engine::cmd::view::TextSmoothing::{Grayscale, Subpixel, System};
    use wordcraft_render::LcdOrder;
    // Use system setting: where the system asks for it, in its order, below 2x only.
    assert_eq!(lcd_for(System, Some(Rgb), Some(Rgb), 1.0), Some(LcdOrder::Rgb));
    assert_eq!(lcd_for(System, Some(Bgr), Some(Bgr), 1.5), Some(LcdOrder::Bgr));
    assert_eq!(lcd_for(System, Some(Rgb), Some(Rgb), 2.0), None, "a high-density screen");
    assert_eq!(lcd_for(System, Some(Rgb), Some(Rgb), f32::NAN), None);
    assert_eq!(lcd_for(System, None, None, 1.0), None, "the system asks for greyscale, or says nothing");
    assert_eq!(lcd_for(System, None, Some(Bgr), 1.0), None, "a known stripe order is not a request");
    // The user's own choice wins on any screen; RGB when the system names no order.
    assert_eq!(lcd_for(Subpixel, None, None, 2.0), Some(LcdOrder::Rgb));
    assert_eq!(lcd_for(Subpixel, Some(Bgr), Some(Bgr), 3.0), Some(LcdOrder::Bgr));
    // A BGR panel whose system has smoothing off (ClearType off on Windows, greyscale on a
    // Linux desktop) still gets BGR edges, not RGB ones.
    assert_eq!(lcd_for(Subpixel, None, Some(Bgr), 1.0), Some(LcdOrder::Bgr));
    let cleartype_off = crate::screen_text::ScreenText::from_windows(Some("0"), Some(2), Some(0));
    assert_eq!(lcd_for(Subpixel, cleartype_off.subpixel, cleartype_off.stripes, 1.0), Some(LcdOrder::Bgr));
    assert_eq!(lcd_for(System, cleartype_off.subpixel, cleartype_off.stripes, 1.0), None);
    for (asked, stripes) in [(None, None), (Some(Rgb), Some(Rgb)), (None, Some(Bgr))] {
        assert_eq!(lcd_for(Grayscale, asked, stripes, 1.0), None);
    }
}

#[test]
fn a_page_picture_is_rasterised_at_the_screens_own_scale_where_the_view_accounts_for_it() {
    use super::pages::raster_scale;
    // An A4 page (841.89 pt) at 100 % on a 2x screen: 2245.04 device pixels, asked for as 2256 (the next multiple
    // of 16). At 2256 every glyph would be shrunk by half a percent on its way to the screen.
    let longest = 841.89_f32;
    let native = 96.0 / 72.0 * 2.0;
    assert_eq!(raster_scale(2256, 16, longest, Some(native)), (native, true));
    assert_eq!(raster_scale(2256, 16, longest, None), (2256.0 / longest, false), "a view with no scale of its own");
    // US Letter (792 pt) at the same zoom is 2112 pixels, a multiple of 16: the same either way.
    let (scale, own) = raster_scale(2112, 16, 792.0, Some(native));
    assert!(own && (scale - 2112.0 / 792.0).abs() < 1e-6);
    // A side the view's scale doesn't account for: another zoom's request, a side lowered to the largest texture,
    // a part of the page shown reduced. Rasterised as asked for, and not the screen's own.
    for side in [2240, 2272, 1024, 16] {
        assert_eq!(raster_scale(side, 16, longest, Some(native)), (side as f32 / longest, false), "{side}");
    }
    // Numbers that aren't: as asked for.
    for (longest, native, step) in
        [(longest, f32::NAN, 16), (longest, f32::INFINITY, 16), (longest, -1.0, 16), (longest, 0.0, 16), (longest, native, 0)]
    {
        assert!(!raster_scale(2256, step, longest, Some(native)).1, "{longest} {native} {step}");
    }
    assert!(!raster_scale(2256, 16, f32::NAN, Some(native)).1 && !raster_scale(2256, 16, 0.0, Some(native)).1);
}

/// A page a fraction of a pixel longer than the largest texture is made no larger than it: a picture one pixel over
/// is halved on upload, and the page stays blurry at rest.
#[test]
fn a_page_picture_never_outgrows_the_largest_texture() {
    use super::source::WordPages;
    use craft::ui::primitives::textures::{MAX_TEXTURE, ThumbRequest};
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    let layout = a.session.layout();
    let (w, h) = (layout.pages[0].w, layout.pages[0].h);
    let longest = w.max(h);
    for over in [-0.6, -0.1, 0.0, 0.1, 0.3, 0.5] {
        for y in [0.0, 0.3, 0.49, 0.6] {
            let scale = (MAX_TEXTURE as f32 + over) / longest;
            a.canvas.settled_pages = vec![(0, Rect::from_min_size(egui::pos2(10.0, y), egui::vec2(w * scale, h * scale)))];
            let pages = WordPages::new(&mut a, &layout, false, None, Some(scale), None);
            let plan = pages.plan(0, &ThumbRequest::for_cell(longest * scale, 1.0)).unwrap();
            let side = plan.pixels.map_or((longest * plan.scale).ceil() as u32, |(w, h)| w.max(h));
            assert!(side <= MAX_TEXTURE, "{over} at {y}: {side}");
            assert!(side + 2 >= MAX_TEXTURE, "not reduced either: {over} at {y}: {side}");
            if over < -0.5 {
                assert!(plan.pixels.is_some(), "a page below the limit keeps its own pixels: {over} at {y}");
            }
        }
    }
}

#[test]
fn a_page_picture_is_made_as_many_pixels_as_its_place_on_screen() {
    use super::pages::picture_pixels;
    use egui::{pos2, vec2};
    // An A4 page at 110 % on a 2x screen, centred in a window: 1746.155 × 2469.544 pixels starting at 642.923.
    // Its place rounds to 643..2389 across and 356..2826 down.
    let page = Rect::from_min_size(pos2(321.4615, 178.0), vec2(873.0775, 1234.772));
    let expected = (1746.155, 2469.544);
    assert_eq!(picture_pixels(page, None, 2.0, expected), Some((1746, 2470)));
    // The same page half a pixel further right ends on the next pixel and starts on the same one: 1747 across.
    assert_eq!(picture_pixels(page.translate(vec2(0.25, 0.0)), None, 2.0, expected), Some((1747, 2470)));
    // The upper half of it, as the page view asks for a part: the part's own place, rounded the same way.
    let half = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 0.5));
    assert_eq!(picture_pixels(page, Some(half), 2.0, (1746.155, 1234.772)), Some((1746, 1235)));
    // A place left from another zoom, or a part shown reduced, is not this picture's: no size.
    assert_eq!(picture_pixels(page, None, 2.0, (1587.4, 2245.0)), None);
    assert_eq!(picture_pixels(page, Some(half), 2.0, (873.0, 617.0)), None);
    // Numbers that aren't.
    for (page, ppp, expected) in [
        (Rect::from_min_size(pos2(f32::NAN, 0.0), vec2(800.0, 1100.0)), 2.0, expected),
        (Rect::from_min_size(pos2(0.0, 0.0), vec2(f32::INFINITY, 1100.0)), 2.0, expected),
        (page, f32::NAN, expected),
        (page, 0.0, expected),
        (page, 2.0, (f32::NAN, 2469.5)),
        (Rect::NOTHING, 2.0, expected),
    ] {
        assert_eq!(picture_pixels(page, None, ppp, expected), None, "{page:?} {ppp} {expected:?}");
    }
}

#[test]
fn page_pictures_fill_the_place_the_view_last_rested_at() {
    use super::source::WordPages;
    use craft::ui::primitives::textures::{ThumbRequest, ThumbSource};
    use egui::{pos2, vec2};
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    let layout = a.session.layout();
    let (pw, ph) = (layout.pages[0].w, layout.pages[0].h);
    let view_scale = 96.0 / 72.0 * 1.1;
    let request = ThumbRequest::for_cell(pw.max(ph) * view_scale, 2.0);
    // Before the view has rested anywhere: one scale, a whole pixel up each way.
    let fresh = WordPages::new(&mut a, &layout, false, None, Some(view_scale), None);
    let plan = fresh.plan(0, &request).unwrap();
    assert_eq!((plan.pixels, plan.scale), (None, view_scale * 2.0));
    let fresh_revision = fresh.revision(&0, &request);
    a.canvas.page_keys = fresh.into_keys();
    // At rest, a third of a pixel into a pixel: the picture is its place's size, and another picture than before.
    let place = Rect::from_min_size(pos2(321.4615, 178.0), vec2(pw * view_scale, ph * view_scale));
    a.canvas.settled_pages = vec![(0, place)];
    let rested = WordPages::new(&mut a, &layout, false, None, Some(view_scale), None);
    let plan = rested.plan(0, &request).unwrap();
    let (w, h) = plan.pixels.expect("a place to fill");
    assert_eq!(w as f32, (place.max.x * 2.0).round() - (place.min.x * 2.0).round());
    assert_eq!(h as f32, (place.max.y * 2.0).round() - (place.min.y * 2.0).round());
    assert_ne!(rested.revision(&0, &request), fresh_revision);
    assert!(rested.plan(1, &request).is_none_or(|plan| plan.pixels.is_none()), "a page with no place");
    a.canvas.page_keys = rested.into_keys();
    // A place from another zoom is not this zoom's; Read Mode's columns use none.
    let zoomed = WordPages::new(&mut a, &layout, false, None, Some(view_scale * 1.3), None);
    assert_eq!(zoomed.plan(0, &ThumbRequest::for_cell(pw.max(ph) * view_scale * 1.3, 2.0)).unwrap().pixels, None);
    a.canvas.page_keys = zoomed.into_keys();
    let reading = WordPages::new(&mut a, &layout, false, None, None, None);
    assert_eq!(reading.plan(0, &request).unwrap().pixels, None);
    a.canvas.page_keys = reading.into_keys();
}

#[test]
fn page_pictures_take_subpixel_text_only_at_the_settled_pixel_size() {
    use super::source::WordPages;
    use craft::ui::primitives::textures::{ThumbRequest, ThumbSource};
    use wordcraft_render::LcdOrder;
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    let layout = a.session.layout();
    let (pw, ph) = (layout.pages[0].w, layout.pages[0].h);
    let longest = pw.max(ph);
    let view_scale = 96.0 / 72.0 * 1.1;
    let request = |ppp: f32| ThumbRequest::for_cell(longest * view_scale, ppp);
    let pages = |a: &mut WordApp, scale: Option<f32>| WordPages::new(a, &layout, false, None, scale, None);
    let place = Rect::from_min_size(egui::pos2(321.4615, 178.0), egui::vec2(pw * view_scale, ph * view_scale));
    a.canvas.settled_pages = vec![(0, place)];
    // Greyscale until chosen (tests never ask the system), at the screen's own pixel size.
    let grey = pages(&mut a, Some(view_scale));
    let plan = grey.plan(0, &request(2.0)).unwrap();
    assert_eq!((plan.scale, plan.options.lcd), (view_scale * 2.0, None));
    assert!(plan.pixels.is_some());
    assert!(plan.options.baseline_snap);
    let grey_revision = grey.revision(&0, &request(2.0));
    a.canvas.page_keys = grey.into_keys();
    // #9441: before the page has a settled place, its raster must be greyscale even at the
    // screen's own zoom, because the picture can still be resampled by the page view.
    a.canvas.settled_pages.clear();
    a.run("view.textSmoothing", json!({"value": "subpixel"})).unwrap();
    let fresh = pages(&mut a, Some(view_scale));
    for ppp in [1.0, 2.0] {
        let plan = fresh.plan(0, &request(ppp)).unwrap();
        assert_eq!((plan.scale, plan.pixels, plan.options.lcd), (view_scale * ppp, None, None));
    }
    let fresh_revision = fresh.revision(&0, &request(2.0));
    a.canvas.page_keys = fresh.into_keys();
    // Once the exact pixel size is known, render a new LCD image at either display density.
    a.canvas.settled_pages = vec![(0, place)];
    let sub = pages(&mut a, Some(view_scale));
    for ppp in [1.0, 2.0] {
        let plan = sub.plan(0, &request(ppp)).unwrap();
        assert!(plan.pixels.is_some());
        assert_eq!(plan.options.lcd, Some(LcdOrder::Rgb));
    }
    assert_ne!(sub.revision(&0, &request(2.0)), grey_revision, "a page drawn the other way is another picture");
    let sub_revision = sub.revision(&0, &request(2.0));
    assert_ne!(sub_revision, fresh_revision, "settling replaces the greyscale stand-in");
    // ...and not on one that will be scaled: a request the view's zoom doesn't account for, a part shown reduced.
    let other = ThumbRequest::for_cell(longest * view_scale * 1.3, 2.0);
    let plan = sub.plan(0, &other).unwrap();
    assert_eq!((plan.scale, plan.options.lcd), (other.side as f32 / longest, None));
    a.canvas.page_keys = sub.into_keys();
    // A zoom change leaves a placement from the previous scale until the next settle.
    let resized = pages(&mut a, Some(view_scale * 1.3));
    let plan = resized.plan(0, &other).unwrap();
    assert_eq!((plan.pixels, plan.options.lcd), (None, None));
    a.canvas.page_keys = resized.into_keys();
    // Read Mode's columns size their pages themselves: as asked for, greyscale.
    let reading = pages(&mut a, None);
    let plan = reading.plan(0, &request(2.0)).unwrap();
    assert_eq!((plan.scale, plan.options.lcd), (request(2.0).side as f32 / longest, None));
    a.canvas.page_keys = reading.into_keys();
    // Another zoom is another picture, even where the side asked for is the same.
    let nudged = pages(&mut a, Some(view_scale * 1.0005));
    assert_eq!(ThumbRequest::for_cell(longest * view_scale * 1.0005, 2.0).side, request(2.0).side);
    assert_ne!(nudged.revision(&0, &request(2.0)), sub_revision);
    assert!(nudged.plan(99, &request(2.0)).is_none());
}

#[test]
fn screen_paper_color_changes_raster_and_cache_without_changing_export_paper() {
    use wordcraft_doc::props::Rgb;
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    let layout = app.session.layout();
    let page = &layout.pages[0];
    let print_before = wordcraft_render::render_page(&app.session.doc, page, 0.1, &Default::default());
    let mut keys = vec![view_key(&app, false, None)];
    for (value, expected) in [("green", Rgb(0xCC, 0xE8, 0xCF)), ("cream", Rgb(0xFA, 0xF0, 0xDC)), ("gray", Rgb(0xE8, 0xEA, 0xED))] {
        app.run("view.paperColor", json!({"value":value})).unwrap();
        let key = view_key(&app, false, None);
        assert!(!keys.contains(&key), "each preset invalidates page and tile caches");
        keys.push(key);
        let opts = page_render_options(&app, false);
        assert_eq!(opts.paper_of(&app.session.doc), expected);
        let screen = wordcraft_render::render_page(&app.session.doc, page, 0.1, &opts);
        assert_eq!(&screen.pixels[..4], &[expected.0, expected.1, expected.2, 255]);
        let print = wordcraft_render::render_page(&app.session.doc, page, 0.1, &Default::default());
        assert_eq!(print.pixels, print_before.pixels, "screen tints cannot leak into output rasters");
    }
    app.run("view.darkMode", json!({"value":true})).unwrap();
    let d = wordcraft_render::DARK_PAPER;
    assert_eq!(page_render_options(&app, false).paper_of(&app.session.doc), Rgb(d, d, d));
    app.run("view.darkMode", json!({"value":false})).unwrap();
    assert_eq!(page_render_options(&app, false).paper_of(&app.session.doc), Rgb(0xE8, 0xEA, 0xED));
    app.run("design.pageColor", json!({"color":"#102040"})).unwrap();
    assert_eq!(page_render_options(&app, false).paper_of(&app.session.doc), Rgb(0x10, 0x20, 0x40));
    app.run("view.readMode", json!({})).unwrap();
    assert_eq!(page_render_options(&app, false).paper_of(&app.session.doc), Rgb(0xE8, 0xEA, 0xED));
    app.run("view.darkMode", json!({"value":true})).unwrap();
    assert!(!page_render_options(&app, false).dark, "Switch Modes is ignored in Read Mode");
    assert_eq!(page_render_options(&app, false).paper_of(&app.session.doc), Rgb(0xE8, 0xEA, 0xED));
    app.run("view.darkMode", json!({"value":false})).unwrap();
    assert_eq!(page_render_options(&app, false).paper_of(&app.session.doc), Rgb(0xE8, 0xEA, 0xED));
    app.run("view.readPageColor", json!({"value":"sepia"})).unwrap();
    assert_eq!(page_render_options(&app, false).paper_of(&app.session.doc), wordcraft_render::SEPIA_PAPER);
    app.run("view.readPageColor", json!({"value":"inverse"})).unwrap();
    let d = wordcraft_render::DARK_PAPER;
    assert_eq!(page_render_options(&app, false).paper_of(&app.session.doc), Rgb(d, d, d));
}

/// #1961 review: what a picture draws must be in its page's fingerprint itself. Reset Picture on
/// one never edited keeps its media and clears only its corrections and crop, and undo puts them
/// back; the anchor paragraph's layout pointer also moves then, but only as long as the old
/// layout isn't freed and its address reused, so this looks at the picture's items alone.
#[test]
fn a_pictures_corrections_and_crop_change_its_page_key() {
    use wordcraft_doc::para::{Anchor, Float, Wrap};
    use wordcraft_doc::picfx::PicFx;
    let mut d = wordcraft_doc::Document::new();
    let media = d.add_media(b"not really a png".to_vec(), "png");
    let float = Float { wrap: Wrap::Square, h_rel: Anchor::Column, v_rel: Anchor::Paragraph, ..Default::default() };
    let mut p = wordcraft_doc::Paragraph::new();
    let pic = wordcraft_doc::para::InlineObject::Image {
        media,
        w: 40.0,
        h: 20.0,
        alt: String::new(),
        float,
        crop: [0.0; 4],
        fx: PicFx::new(0, 0, 80_000),
        ole: None,
    };
    p.insert_object(0, pic, &Default::default()).unwrap();
    d.body = vec![wordcraft_doc::para_block(p)];
    let mut s = wordcraft_engine::Session::new(d);
    let key = |s: &mut wordcraft_engine::Session| {
        let layout = s.layout();
        let items: Vec<Placed> = layout.pages[0].items.iter().filter(|i| matches!(i, Placed::Image { .. })).cloned().collect();
        assert_eq!(items.len(), 1, "the picture is an item of its page");
        pages::page_content_key(&Page { items, ..Default::default() })
    };
    let faded = key(&mut s);
    s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 3}})).unwrap();
    s.run("picture.reset", &json!({})).unwrap();
    assert_ne!(key(&mut s), faded, "Reset Picture changes only the corrections");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(key(&mut s), faded, "undo gives back the faded picture");
    let at = |crop: [f32; 4], fx: PicFx| Page {
        items: vec![Placed::Image {
            rect: Default::default(),
            media: "m".into(),
            crop,
            story: StoryRef::Body,
            path: Default::default(),
            off: 0,
            spin: Default::default(),
            fx,
        }],
        ..Default::default()
    };
    let plain = pages::page_content_key(&at([0.0; 4], PicFx::default()));
    assert_ne!(plain, pages::page_content_key(&at([0.1, 0.0, 0.0, 0.0], PicFx::default())), "crop");
    assert_ne!(plain, pages::page_content_key(&at([0.0; 4], PicFx::new(10_000, 0, 0))), "brightness");
}

/// #5267: a picture linked from its context menu (Link…) keeps the link, shows it on hover and
/// follows it on Ctrl/⌘+click, in line with the text and floating over it.
#[test]
fn a_picture_linked_from_its_context_menu_shows_and_follows_its_link() {
    use egui_kittest::kittest::Queryable;
    for floating in [false, true] {
        let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        a.run("text.insert", json!({"text": "Text before the picture "})).unwrap();
        a.run("select.text", json!({"text": "before"})).unwrap();
        a.run("insert.bookmark", json!({"name": "Spot"})).unwrap();
        a.run("caret.docEnd", json!({})).unwrap();
        let img = image::RgbaImage::from_pixel(40, 20, image::Rgba([200, 30, 30, 255]));
        let png = wordcraft_geom::picture::encode_format(&image::DynamicImage::ImageRgba8(img).clone(), image::ImageFormat::Png).unwrap();
        a.run("insert.picture", json!({"data": wordcraft_engine::cmd::insert::base64_encode(&png), "width": 160})).unwrap();
        if floating {
            a.run("arrange.wrap", json!({"wrap": "inFrontOfText"})).unwrap();
        }
        let pos = wordcraft_engine::cmd::objects::selected(&a.session).unwrap().0;
        a.session.sel = wordcraft_engine::Selection::caret(Pos::body(0, 0));
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            a,
        );
        steps(&mut h, 6);
        let rect = h.state_mut().session.layout().object(&pos, 0).expect("the picture is laid out").rect;
        let at = page_to_screen(h.state_mut(), 0, rect.x + rect.w / 2.0, rect.y + rect.h / 2.0).expect("the picture is on screen");
        h.event(egui::Event::PointerMoved(at));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() });
            h.app_frame();
        }
        h.app_frame();
        h.get_by_label_contains("Link…").click();
        steps(&mut h, 4);
        h.event(egui::Event::Text("https://example.com/picture".into()));
        steps(&mut h, 3);
        h.get_by_label_contains("OK").click();
        steps(&mut h, 4);
        let s = &h.state().session;
        let link = s.doc.para_at(&pos).map(|p| p.props_of_char(pos.off).link.clone());
        assert_eq!(link, Some(Some("https://example.com/picture".to_string())), "floating {floating}: the link is on the picture");
        // Hovering the picture shows where it goes.
        h.event(egui::Event::PointerMoved(at + egui::vec2(1.0, 0.0)));
        rest_for_tip(&mut h);
        assert!(h.query_by_label_contains("https://example.com/picture").is_some(), "floating {floating}: the hover tip names the link");
        // Ctrl/⌘+click follows it, instead of picking the picture for a copy: here a link to a
        // place in the document, which moves the caret (a web address goes to the browser).
        h.state_mut().run("insert.link", json!({"bookmark": "Spot"})).unwrap();
        steps(&mut h, 2);
        let press = egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::COMMAND };
        h.event_modifiers(press, egui::Modifiers::COMMAND);
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
        steps(&mut h, 3);
        let s = &h.state().session;
        let (start, _) = wordcraft_engine::cmd::insert::bookmark_range(&s.doc, "Spot").unwrap();
        assert!(s.sel.is_collapsed() && s.sel.focus == start, "floating {floating}: the caret went to the bookmark: {:?}", s.sel);
        assert!(h.state().canvas.object_gesture().is_none(), "floating {floating}: no copy-drag started");
    }
}

/// #9145: Ctrl/⌘ over a linked picture or shape shows the pointing hand (even when selected),
/// while Ctrl/⌘+Shift keeps the object drag/copy cursor since Shift suppresses link following.
#[test]
fn ctrl_over_linked_object_shows_pointing_hand() {
    use craft::behavior::cursor::{Cursor, CursorIcon};

    for case in ["inline-picture", "floating-picture", "shape"] {
        let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        if case == "shape" {
            a.run("insert.shape", json!({"kind": "rectangle", "width": 160, "height": 80})).unwrap();
        } else {
            let img = image::RgbaImage::from_pixel(40, 20, image::Rgba([200, 30, 30, 255]));
            let png = wordcraft_geom::picture::encode_format(&image::DynamicImage::ImageRgba8(img), image::ImageFormat::Png).unwrap();
            a.run("insert.picture", json!({"data": wordcraft_engine::cmd::insert::base64_encode(&png), "width": 160})).unwrap();
            if case == "floating-picture" {
                a.run("arrange.wrap", json!({"wrap": "inFrontOfText"})).unwrap();
            }
        }
        let pos = wordcraft_engine::cmd::objects::selected(&a.session).unwrap().0;
        let end = Pos { off: pos.off + wordcraft_doc::para::OBJ.len_utf8(), ..pos.clone() };
        a.run("insert.link", json!({"url": "https://example.com/obj"})).unwrap();
        // Also test when unselected (caret back in body text).
        a.session.sel = wordcraft_engine::Selection::caret(Pos::body(0, 0));

        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            a,
        );
        steps(&mut h, 6);
        let rect = h.state_mut().session.layout().object(&pos, 0).expect("the object is laid out").rect;
        let at = page_to_screen(h.state_mut(), 0, rect.x + rect.w / 2.0, rect.y + rect.h / 2.0).expect("on screen");
        let cursor_at = |h: &mut H, mods: egui::Modifiers| {
            h.event(egui::Event::ModifiersChanged(mods));
            h.event(egui::Event::PointerMoved(at));
            h.app_frame();
            craft::ui::runtime::cursor::current(&h.ctx)
        };

        assert_eq!(
            cursor_at(&mut h, egui::Modifiers::COMMAND),
            Some(Cursor::System(CursorIcon::PointingHand)),
            "{case} unselected: Ctrl/Cmd shows hand"
        );
        assert_eq!(
            cursor_at(&mut h, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT),
            Some(Cursor::System(CursorIcon::Move)),
            "{case} unselected: Ctrl/Cmd+Shift keeps move cursor"
        );

        // Now select the object and verify Ctrl/Cmd still shows the hand, while Ctrl/Cmd+Shift shows Copy.
        h.state_mut().run("select.range", json!({"anchor": pos, "focus": end})).unwrap();
        steps(&mut h, 2);
        assert_eq!(
            cursor_at(&mut h, egui::Modifiers::COMMAND),
            Some(Cursor::System(CursorIcon::PointingHand)),
            "{case} selected: Ctrl/Cmd shows hand"
        );
        assert_eq!(
            cursor_at(&mut h, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT),
            Some(Cursor::System(CursorIcon::Copy)),
            "{case} selected: Ctrl/Cmd+Shift keeps copy cursor"
        );
    }
}

/// #5267: inside a linked text box, hovering shows the box's link and Ctrl/⌘+click follows it,
/// although a click there reaches the box's text rather than the box.
#[test]
fn a_linked_text_box_shows_and_follows_its_link_from_inside() {
    use egui_kittest::kittest::Queryable;
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Text before the box "})).unwrap();
    a.run("select.text", json!({"text": "before"})).unwrap();
    a.run("insert.bookmark", json!({"name": "Spot"})).unwrap();
    a.run("caret.docEnd", json!({})).unwrap();
    a.run("insert.textBox", json!({"text": "Boxed words"})).unwrap();
    let link_box = |a: &mut WordApp, link: serde_json::Value| {
        let bx = a.session.layout().find_object(0, |o| o.text_box.is_some()).expect("the box");
        let end = Pos { off: bx.off + wordcraft_doc::para::OBJ.len_utf8(), ..bx.pos() };
        a.run("select.range", json!({"anchor": bx.pos(), "focus": end})).unwrap();
        a.run("insert.link", link).unwrap();
        a.session.sel = wordcraft_engine::Selection::caret(Pos::body(0, 0));
        bx.pos()
    };
    let pos = link_box(&mut a, json!({"url": "https://example.com/box"}));
    let link = a.session.doc.para_at(&pos).map(|p| p.props_of_char(pos.off).link.clone());
    assert_eq!(link, Some(Some("https://example.com/box".to_string())), "the link is on the text box");
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    steps(&mut h, 6);
    let rect = h.state_mut().session.layout().find_object(0, |o| o.text_box.is_some()).expect("the box is laid out").rect;
    let at = page_to_screen(h.state_mut(), 0, rect.x + rect.w / 2.0, rect.y + rect.h / 2.0).expect("the box is on screen");
    h.event(egui::Event::PointerMoved(at));
    rest_for_tip(&mut h);
    assert!(h.query_by_label_contains("https://example.com/box").is_some(), "the hover tip names the box's link");
    // Ctrl/⌘+click inside the box follows it: here a place in the document, which moves the caret.
    link_box(h.state_mut(), json!({"bookmark": "Spot"}));
    steps(&mut h, 2);
    let press = egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::COMMAND };
    h.event_modifiers(press, egui::Modifiers::COMMAND);
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    steps(&mut h, 3);
    let s = &h.state().session;
    let (start, _) = wordcraft_engine::cmd::insert::bookmark_range(&s.doc, "Spot").unwrap();
    assert!(s.sel.is_collapsed() && s.sel.focus == start, "the caret went to the bookmark: {:?}", s.sel);
}

/// Entering an existing text box offers Shape Format without taking the caret from its text.
#[test]
fn clicking_inside_a_text_box_opens_shape_format_and_keeps_typing_in_the_box() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;

    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Ordinary body text")), Default::default());
    app.run("caret.docEnd", json!({})).unwrap();
    let result = app.run("insert.textBox", json!({"text": "Inside the box", "width": 170, "height": 75})).unwrap();
    let story = StoryRef::Part(result["story"].as_u64().unwrap().try_into().unwrap());
    app.session.set_selection(wordcraft_engine::Selection::caret(Pos::body(0, 2)));
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            app.logic(ui.ctx());
            app.ui(ui);
        },
        app,
    );
    steps(&mut h, 6);

    let layout = h.state_mut().session.layout();
    let caret = layout.caret(&Pos::new(story, wordcraft_doc::Path::top(0), 3)).expect("caret in text box");
    let body = layout.caret(&Pos::body(0, 3)).expect("body caret");
    let rect = layout.find_object(caret.page, |o| o.text_box.is_some()).expect("laid-out text box").rect;
    let inside = page_to_screen(h.state_mut(), caret.page, caret.x, caret.top + caret.height / 2.0).unwrap();
    let border = page_to_screen(h.state_mut(), caret.page, rect.x + rect.w / 2.0, rect.y).unwrap();
    let body = page_to_screen(h.state_mut(), body.page, body.x, body.top + body.height / 2.0).unwrap();
    let click = |h: &mut H, at| {
        h.event(egui::Event::PointerMoved(at));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
            h.app_frame();
        }
        steps(h, 3);
    };
    let can_open = |h: &H| h.query_by_role_and_label(Role::Tab, "Shape Format").is_some();
    let story_text = |h: &H| h.state().session.doc.para(story, &wordcraft_doc::Path::top(0)).unwrap().text.clone();
    let initial_body = h.state().session.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().text.clone();
    assert!(!can_open(&h), "ordinary body text has no Shape Format tab");

    click(&mut h, border);
    assert!(can_open(&h), "the border selects the box and exposes Shape Format");
    assert_eq!(h.state().ui.tab, "Home", "selecting the border keeps the current tab");
    assert_eq!(h.state().session.sel.focus.story, StoryRef::Body);
    click(&mut h, inside);
    assert!(can_open(&h), "Shape Format is also available from inside the box");
    assert_eq!(h.state().ui.tab, "Shape Format");
    assert_eq!(h.state().session.sel.focus.story, story);
    assert!(h.state().session.sel.is_collapsed());
    assert!(h.state().canvas.focused(&h.ctx), "activating Shape Format keeps keyboard focus in the editor");
    let pane = crate::format_shape::current_layout(h.state()).expect("the pane still targets the box");
    assert!(pane.is_text_box);
    assert_eq!((pane.width, pane.height), (170.0, 75.0));

    h.event(egui::Event::Text("Z".into()));
    h.app_frame();
    assert!(story_text(&h).contains('Z'), "the next key edits the box");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(story_text(&h), "Inside the box");
    assert_eq!(h.state().session.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().text, initial_body);

    h.get_by_role_and_label(Role::Tab, "Review").click();
    steps(&mut h, 3);
    click(&mut h, inside);
    assert_eq!(h.state().ui.tab, "Review", "clicking again in the box preserves a manually picked tab");
    assert!(can_open(&h), "Shape Format is still available");
    click(&mut h, body);
    assert_eq!(h.state().session.sel.focus.story, StoryRef::Body);
    assert_eq!(h.state().ui.tab, "Review");
    assert!(!can_open(&h), "Shape Format leaves when the caret returns to body text");
}

#[test]
fn shape_wrap_menu_marks_the_floating_text_box_at_the_caret() {
    use egui::accesskit::{Role, Toggled};
    use egui_kittest::kittest::{NodeT, Queryable};
    use wordcraft_doc::para::{Wrap, WrapText};

    let mut source = wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Ordinary body text"));
    source.run("caret.docEnd", &json!({})).unwrap();
    source.run("insert.textBox", &json!({"text": "Inside the box", "width": 170, "height": 75})).unwrap();
    source.run("arrange.position", &json!({"x": 185.0, "y": 45.0})).unwrap();
    source.run("arrange.wrapText", &json!({"side": "left"})).unwrap();
    let bytes = wordcraft_engine::io::save_bytes("floating.docx", &source.doc).unwrap();
    let doc = wordcraft_engine::io::open_bytes("floating.docx", &bytes).unwrap();
    let body = doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let (offset, story) = body
        .objects_with_offsets()
        .find_map(|(offset, object)| match object {
            wordcraft_doc::InlineObject::Shape { story: Some(story), .. } => Some((offset, StoryRef::Part(*story))),
            _ => None,
        })
        .expect("the imported floating text box");
    let body_text = body.text.clone();
    let anchor = Pos::body(0, offset);
    let box_wrap = |h: &H| {
        let object = h.state().session.doc.para_at(&anchor).unwrap().object_at(anchor.off).unwrap();
        let (_, _, float) = object.frame().unwrap();
        (float.wrap, float.wrap_text)
    };

    let app = WordApp::new(wordcraft_engine::Session::new(doc), Default::default());
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            app.logic(ui.ctx());
            app.ui(ui);
        },
        app,
    );
    steps(&mut h, 6);
    assert_eq!(box_wrap(&h), (Wrap::Square, WrapText::Left));
    let layout = h.state_mut().session.layout();
    let caret = layout.caret(&Pos::new(story, wordcraft_doc::Path::top(0), 3)).expect("caret in the imported text box");
    let rect = layout.find_object(caret.page, |o| o.text_box.is_some()).expect("laid-out text box").rect;
    let inside = page_to_screen(h.state_mut(), caret.page, caret.x, caret.top + caret.height / 2.0).unwrap();
    let border = page_to_screen(h.state_mut(), caret.page, rect.x + rect.w / 2.0, rect.y).unwrap();

    let click = |h: &mut H, at| {
        h.event(egui::Event::PointerMoved(at));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
            h.app_frame();
        }
        steps(h, 3);
    };
    let open_wrap = |h: &mut H| {
        h.query_by_role_and_label(Role::Button, "Wrap\nText").unwrap_or_else(|| h.get_by_role_and_label(Role::Button, "Wrap Text")).click();
        steps(h, 3);
    };
    let marked = |h: &H, name: &str| h.get_by_role_and_label(Role::MenuItemRadio, name).accesskit_node().toggled() == Some(Toggled::True);

    click(&mut h, border);
    assert_eq!(wordcraft_engine::cmd::objects::selected(&h.state().session).unwrap().0, anchor);
    h.get_by_role_and_label(Role::Tab, "Shape Format").click();
    steps(&mut h, 3);
    open_wrap(&mut h);
    assert!(marked(&h, "Square"), "the ordinary object selection reports its wrap");
    h.key_press(egui::Key::Escape);
    steps(&mut h, 3);

    click(&mut h, inside);
    assert_eq!(h.state().session.sel.focus.story, story);
    assert!(h.state().session.sel.is_collapsed());
    assert!(wordcraft_engine::cmd::objects::selected(&h.state().session).is_none());
    open_wrap(&mut h);
    assert!(marked(&h, "Square"), "the caret inside the box reports the box's wrap");
    assert!(!marked(&h, "In Line with Text"));
    h.get_by_role_and_label(Role::MenuItem, "Wrap Text Sides").hover();
    steps(&mut h, 3);
    assert!(marked(&h, "Left Only"));
    assert!(!marked(&h, "Both Sides"));

    h.get_by_role_and_label(Role::MenuItemRadio, "In Line with Text").click();
    steps(&mut h, 3);
    assert_eq!(box_wrap(&h).0, Wrap::Inline, "the ribbon command changes the same text box");
    open_wrap(&mut h);
    assert!(marked(&h, "In Line with Text"));
    assert!(!marked(&h, "Square"));
    h.key_press(egui::Key::Escape);
    steps(&mut h, 3);

    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(box_wrap(&h), (Wrap::Square, WrapText::Left));
    assert_eq!(h.state().session.doc.plain_text(story), "Inside the box");
    assert_eq!(h.state().session.doc.para_at(&anchor).unwrap().text, body_text);
}

#[test]
fn entering_a_text_box_beside_an_inline_picture_keeps_review_open() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;

    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Ordinary body text")), Default::default());
    app.run("caret.docEnd", json!({})).unwrap();
    let result = app.run("insert.textBox", json!({"text": "Wide text", "width": 170, "height": 75})).unwrap();
    let story = StoryRef::Part(result["story"].as_u64().unwrap().try_into().unwrap());
    let box_start = Pos::new(story, wordcraft_doc::Path::top(0), 0);
    // The leading half of a large W has room outside the picture's pointer hit area.
    let letter_end = Pos { off: 1, ..box_start.clone() };
    app.run("select.range", json!({"anchor": box_start, "focus": letter_end})).unwrap();
    app.run("format.size", json!({"size": 36})).unwrap();
    app.session.set_selection(wordcraft_engine::Selection::caret(box_start.clone()));
    let image = image::RgbaImage::from_pixel(16, 12, image::Rgba([200, 30, 30, 255]));
    let png = wordcraft_geom::picture::encode_format(&image::DynamicImage::ImageRgba8(image), image::ImageFormat::Png).unwrap();
    app.run("insert.picture", json!({"data": wordcraft_engine::cmd::insert::base64_encode(&png), "width": 24})).unwrap();
    app.session.set_selection(wordcraft_engine::Selection::caret(Pos::body(0, 2)));
    // Start in Review so the click in the box is the harness's first pointer gesture.
    app.ui.tab = "Review".into();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            app.logic(ui.ctx());
            app.ui(ui);
        },
        app,
    );
    steps(&mut h, 6);
    h.get_by_role_and_label(Role::Tab, "Review");
    assert_eq!(h.state().ui.tab, "Review");
    assert_eq!(h.state().session.sel.focus.story, StoryRef::Body);

    let first_letter = Pos { off: wordcraft_doc::para::OBJ.len_utf8(), ..box_start };
    let after_first_letter = Pos { off: first_letter.off + 1, ..first_letter.clone() };
    let layout = h.state_mut().session.layout();
    let lead = layout.caret(&first_letter).expect("start of the first letter after the picture");
    let end = layout.caret(&after_first_letter).expect("end of the first letter after the picture");
    assert_eq!(lead.page, end.page);
    assert!(end.x > lead.x);
    let x = lead.x + (end.x - lead.x) * 0.4;
    let y = lead.top + lead.height / 2.0;
    assert_eq!(layout.story_at(lead.page, x, y), Some(story));
    assert_eq!(layout.hit(lead.page, x, y, story), Some(first_letter.clone()));
    let scale = h.state().canvas.shown.pages.iter().find(|page| page.page == lead.page).unwrap().scale as f32;
    assert!(layout.object_at(lead.page, x, y, 5.0 / scale.max(0.01)).is_none(), "the press must hit text outside the object picker");
    let inside = page_to_screen(h.state_mut(), lead.page, x, y).unwrap();
    h.event(egui::Event::PointerMoved(inside));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: inside, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
        h.app_frame();
        let selection = &h.state().session.sel;
        assert_eq!(selection.anchor, first_letter, "selection anchor with pressed={pressed}");
        assert_eq!(selection.focus, first_letter, "selection focus with pressed={pressed}");
    }
    steps(&mut h, 3);

    let s = &h.state().session;
    assert_eq!(s.sel.focus, first_letter);
    assert!(s.sel.is_collapsed(), "the completed gesture leaves a caret after the picture");
    assert!(crate::ribbon::has_picture_selected(s), "the neighboring inline picture has contextual precedence");
    assert!(h.query_by_role_and_label(Role::Tab, "Shape Format").is_none());
    assert_eq!(h.state().ui.tab, "Review", "an unavailable contextual tab must not replace Review");
}

/// #9146: Ctrl/⌘+Shift inside a linked text box does not follow the box's link on click, so it
/// shows the text cursor over plain text inside the box while still showing the hand over inner
/// text links (which Ctrl/⌘+Shift+click follows) and on plain Ctrl/⌘.
#[test]
fn ctrl_shift_inside_linked_text_box_shows_text_cursor() {
    use craft::behavior::cursor::{Cursor, CursorIcon, PaintedCursor};

    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("insert.textBox", json!({"text": "Plain inner"})).unwrap();
    let bx = a.session.layout().find_object(0, |o| o.text_box.is_some()).expect("the box");
    let box_story = StoryRef::Part(bx.text_box.expect("text box id"));
    let end = Pos { off: bx.off + wordcraft_doc::para::OBJ.len_utf8(), ..bx.pos() };
    a.run("select.range", json!({"anchor": bx.pos(), "focus": end})).unwrap();
    a.run("insert.link", json!({"url": "https://example.com/box"})).unwrap();
    a.run("select.range", json!({"anchor": Pos::new(box_story, wordcraft_doc::Path::top(0), "Plain ".len()), "focus": Pos::new(box_story, wordcraft_doc::Path::top(0), "Plain inner".len())})).unwrap();
    a.run("insert.link", json!({"url": "https://example.com/inner"})).unwrap();
    a.session.sel = wordcraft_engine::Selection::caret(Pos::body(0, 0));

    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    steps(&mut h, 6);

    let plain_caret = h.state_mut().session.layout().caret(&Pos::new(box_story, wordcraft_doc::Path::top(0), 2)).expect("plain text caret");
    let over_plain =
        page_to_screen(h.state_mut(), plain_caret.page, plain_caret.x, plain_caret.top + plain_caret.height / 2.0).expect("plain on screen");
    let inner_caret =
        h.state_mut().session.layout().caret(&Pos::new(box_story, wordcraft_doc::Path::top(0), "Plain in".len())).expect("inner link caret");
    let over_inner =
        page_to_screen(h.state_mut(), inner_caret.page, inner_caret.x, inner_caret.top + inner_caret.height / 2.0).expect("inner on screen");

    let painted = {
        let env = craft::ui::runtime::env::Env::of_root(&h.ctx);
        let shell = env.view().shell();
        shell.os == craft::host::target::Os::Windows && shell.runtime == craft::host::target::Runtime::Native
    };
    let text = if painted { Cursor::Painted(PaintedCursor::IBeam) } else { Cursor::System(CursorIcon::Text) };
    let cursor_at = |h: &mut H, pos: Pos2, mods: egui::Modifiers| {
        h.event(egui::Event::ModifiersChanged(mods));
        h.event(egui::Event::PointerMoved(pos));
        h.app_frame();
        craft::ui::runtime::cursor::current(&h.ctx)
    };

    assert_eq!(
        cursor_at(&mut h, over_plain, egui::Modifiers::COMMAND),
        Some(Cursor::System(CursorIcon::PointingHand)),
        "Ctrl/Cmd over plain text inside linked text box shows hand"
    );
    assert_eq!(
        cursor_at(&mut h, over_plain, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT),
        Some(text),
        "Ctrl/Cmd+Shift over plain text inside linked text box shows text cursor"
    );
    assert_eq!(
        cursor_at(&mut h, over_inner, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT),
        Some(Cursor::System(CursorIcon::PointingHand)),
        "Ctrl/Cmd+Shift over inner hyperlink still shows hand"
    );
}

/// Draw › Pens › Action Pen (#5984): a loop drawn with the pointer around a word selects the
/// word exactly as dragging a selection does, so the formatting commands work on it; the
/// gesture leaves no ink behind.
#[test]
fn the_action_pen_loop_selects_words_with_the_pointer() {
    use egui::{Event, PointerButton};
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("document.setText", json!({"text": "alpha beta gamma\nsecond line"})).unwrap();
    a.run("draw.actionPen", json!({"value": true})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    // The boxes of the first line's first five characters ("alpha").
    let cells = {
        let layout = h.state_mut().session.layout();
        let map = wordcraft_engine::cmd::draw::action_pen::page_text(&h.state().session, &layout, 0);
        map.rows.first().map(|r| r.cells.iter().map(|c| c.rect).collect::<Vec<_>>()).unwrap_or_default()
    };
    assert_eq!(cells.len(), 16, "the first line \"alpha beta gamma\" is laid out");
    let word = cells[0].union(&cells[4]).expand(5.0);
    let stroke: Vec<[f32; 2]> = (0..=40)
        .map(|i| {
            let t = i as f32 / 40.0 * std::f32::consts::TAU;
            [word.x + word.w / 2.0 + (word.w / 2.0 + 4.0) * t.cos(), word.y + word.h / 2.0 + (word.h / 2.0 + 4.0) * t.sin()]
        })
        .collect();
    let screen = |h: &mut H, p: [f32; 2]| page_to_screen(h.state_mut(), 0, p[0], p[1]).expect("on screen");
    let start = screen(&mut h, stroke[0]);
    h.event(Event::PointerMoved(start));
    h.app_frame();
    h.event(Event::PointerButton { pos: start, button: PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.app_frame();
    for p in stroke.iter().skip(1) {
        let at = screen(&mut h, *p);
        h.event(Event::PointerMoved(at));
        h.app_frame();
    }
    let end = screen(&mut h, *stroke.last().unwrap());
    h.event(Event::PointerButton { pos: end, button: PointerButton::Primary, pressed: false, modifiers: Default::default() });
    for _ in 0..3 {
        h.app_frame();
    }
    let sel = h.state().session.sel.clone();
    assert_eq!((sel.anchor.off.min(sel.focus.off), sel.anchor.off.max(sel.focus.off)), (0, 5), "the loop selected the word");
    assert_eq!(body_ink(h.state()), 0, "the gesture left no ink");
    // The selection is a normal one: Bold applies to it.
    h.state_mut().run("format.bold", json!({})).unwrap();
    let s = &h.state().session;
    assert_eq!(s.doc.plain_text(StoryRef::Body), "alpha beta gamma\nsecond line");
    let para = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).expect("paragraph");
    assert!(para.runs.first().is_some_and(|r| r.props.bold == Some(true)), "the selected word is bold: {:?}", para.runs);
}

/// Draw › Pens › Action Pen (#5984): a line drawn through text with the pointer deletes the
/// characters it crosses, in one undo step, and commits no ink.
#[test]
fn the_action_pen_line_through_text_deletes_with_the_pointer() {
    use egui::{Event, PointerButton};
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("document.setText", json!({"text": "alpha beta gamma\nsecond line"})).unwrap();
    a.run("draw.actionPen", json!({"value": true})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    let cells = {
        let layout = h.state_mut().session.layout();
        let map = wordcraft_engine::cmd::draw::action_pen::page_text(&h.state().session, &layout, 0);
        map.rows.first().map(|r| r.cells.iter().map(|c| c.rect).collect::<Vec<_>>()).unwrap_or_default()
    };
    assert_eq!(cells.len(), 16, "the first line \"alpha beta gamma\" is laid out");
    let y = cells[0].y + cells[0].h / 2.0;
    let (x0, x1) = (cells[0].x - 2.0, cells[4].right() + 2.0);
    let screen = |h: &mut H, x: f32, y: f32| page_to_screen(h.state_mut(), 0, x, y).expect("on screen");
    let start = screen(&mut h, x0, y);
    h.event(Event::PointerMoved(start));
    h.app_frame();
    h.event(Event::PointerButton { pos: start, button: PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.app_frame();
    for i in 1..=10 {
        let at = screen(&mut h, x0 + (x1 - x0) * i as f32 / 10.0, y);
        h.event(Event::PointerMoved(at));
        h.app_frame();
    }
    let end = screen(&mut h, x1, y);
    h.event(Event::PointerButton { pos: end, button: PointerButton::Primary, pressed: false, modifiers: Default::default() });
    for _ in 0..3 {
        h.app_frame();
    }
    assert_eq!(h.state().session.doc.plain_text(StoryRef::Body), " beta gamma\nsecond line", "the crossed word went");
    assert_eq!(body_ink(h.state()), 0, "no ink was committed");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(h.state().session.doc.plain_text(StoryRef::Body), "alpha beta gamma\nsecond line", "one undo step");
}

/// Draw › Pens › Action Pen (#5984): the release position completes the stroke even when the
/// pointer moves no more after the last drag sample, so a stroke dragged through "alpha" and
/// let go beyond "beta" crosses both words.
#[test]
fn the_action_pen_includes_the_release_position_without_a_final_move() {
    use egui::{Event, PointerButton};
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("document.setText", json!({"text": "alpha beta gamma\nsecond line"})).unwrap();
    a.run("draw.actionPen", json!({"value": true})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    let cells = {
        let layout = h.state_mut().session.layout();
        let map = wordcraft_engine::cmd::draw::action_pen::page_text(&h.state().session, &layout, 0);
        map.rows.first().map(|r| r.cells.iter().map(|c| c.rect).collect::<Vec<_>>()).unwrap_or_default()
    };
    assert_eq!(cells.len(), 16, "the first line \"alpha beta gamma\" is laid out");
    let y = cells[0].y + cells[0].h / 2.0;
    let (x0, x1) = (cells[0].x - 2.0, cells[9].right() + 2.0);
    let screen = |h: &mut H, x: f32, y: f32| page_to_screen(h.state_mut(), 0, x, y).expect("on screen");
    let start = screen(&mut h, x0, y);
    h.event(Event::PointerMoved(start));
    h.app_frame();
    h.event(Event::PointerButton { pos: start, button: PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.app_frame();
    // One drag sample through "alpha", then release beyond "beta" with no move event there.
    let mid = screen(&mut h, cells[2].x, y);
    h.event(Event::PointerMoved(mid));
    h.app_frame();
    let end = screen(&mut h, x1, y);
    h.event(Event::PointerButton { pos: end, button: PointerButton::Primary, pressed: false, modifiers: Default::default() });
    for _ in 0..3 {
        h.app_frame();
    }
    assert_eq!(h.state().session.doc.plain_text(StoryRef::Body), " gamma\nsecond line", "the release point extended the stroke through beta");
    assert_eq!(body_ink(h.state()), 0, "the gesture commits no ink");
}

/// Draw › Pens › Action Pen (#5984): a document edit reflowing the page while the stroke is
/// held invalidates the Action Pen stroke, so release never classifies its points against
/// the changed text.
#[test]
fn the_action_pen_drops_a_stroke_when_the_layout_changes_mid_stroke() {
    use egui::{Event, PointerButton};
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("document.setText", json!({"text": "alpha beta gamma"})).unwrap();
    a.run("draw.actionPen", json!({"value": true})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    let cells = {
        let layout = h.state_mut().session.layout();
        let map = wordcraft_engine::cmd::draw::action_pen::page_text(&h.state().session, &layout, 0);
        map.rows.first().map(|r| r.cells.iter().map(|c| c.rect).collect::<Vec<_>>()).unwrap_or_default()
    };
    assert_eq!(cells.len(), 16, "the first line \"alpha beta gamma\" is laid out");
    let y = cells[0].y + cells[0].h / 2.0;
    let (x0, x1) = (cells[0].x - 2.0, cells[4].right() + 2.0);
    let screen = |h: &mut H, x: f32, y: f32| page_to_screen(h.state_mut(), 0, x, y).expect("on screen");
    let start = screen(&mut h, x0, y);
    h.event(Event::PointerMoved(start));
    h.app_frame();
    h.event(Event::PointerButton { pos: start, button: PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.app_frame();
    for i in 1..=5 {
        let at = screen(&mut h, x0 + (x1 - x0) * i as f32 / 10.0, y);
        h.event(Event::PointerMoved(at));
        h.app_frame();
    }
    // A page key / command edit while the stroke is held reflows the page under it.
    h.state_mut().run("document.setText", json!({"text": "omega delta sigma"})).unwrap();
    h.app_frame();
    for i in 6..=10 {
        let at = screen(&mut h, x0 + (x1 - x0) * i as f32 / 10.0, y);
        h.event(Event::PointerMoved(at));
        h.app_frame();
    }
    let end = screen(&mut h, x1, y);
    h.event(Event::PointerButton { pos: end, button: PointerButton::Primary, pressed: false, modifiers: Default::default() });
    for _ in 0..3 {
        h.app_frame();
    }
    assert_eq!(h.state().session.doc.plain_text(StoryRef::Body), "omega delta sigma", "the stale stroke is dropped, not applied to the new text");
    assert_eq!(body_ink(h.state()), 0, "the dropped stroke commits no ink");
}

/// Draw › Pens › Action Pen (#5984): the placed page scrolls while the stroke is held without
/// changing the layout or document; the screen-to-page mapping changed, so the stroke is
/// dropped and a stationary press and release commits no ink or edit.
#[test]
fn the_action_pen_drops_a_stroke_when_the_page_moves_mid_stroke() {
    use egui::{Event, PointerButton};
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("document.setText", json!({"text": "alpha beta gamma"})).unwrap();
    a.run("draw.actionPen", json!({"value": true})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    // Zoom in so the page is taller than the viewport and a scroll moves it.
    h.state_mut().run("view.zoom", json!({"value": 200})).unwrap();
    for _ in 0..3 {
        h.app_frame();
    }
    let cells = {
        let layout = h.state_mut().session.layout();
        let map = wordcraft_engine::cmd::draw::action_pen::page_text(&h.state().session, &layout, 0);
        map.rows.first().map(|r| r.cells.iter().map(|c| c.rect).collect::<Vec<_>>()).unwrap_or_default()
    };
    assert_eq!(cells.len(), 16, "the first line \"alpha beta gamma\" is laid out");
    let row_h = cells[0].h.max(1.0);
    let delta = (row_h * 0.8).clamp(11.0, row_h * 2.0);
    let middle = cells[0].y + row_h / 2.0;
    // Press inside "beta" and release at the same screen point after the page scrolls under
    // it: the two points would be one vertical stroke through the word under the old mapping.
    let x = (cells[7].x + cells[7].right()) / 2.0;
    let start = page_to_screen(h.state_mut(), 0, x, middle - delta / 2.0).expect("on screen");
    h.event(Event::PointerMoved(start));
    h.app_frame();
    h.event(Event::PointerButton { pos: start, button: PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.app_frame();
    h.state_mut().canvas.scroll_to_caret = false;
    let scale = h.state().canvas.view.zoom * f64::from(super::PX_PER_PT);
    h.state_mut().canvas.view.offset.1 += delta as f64 * scale;
    h.app_frame();
    let moved = page_to_screen(h.state_mut(), 0, x, middle - delta / 2.0).expect("on screen");
    assert_ne!(moved, start, "the page moved under the pointer");
    h.event(Event::PointerButton { pos: start, button: PointerButton::Primary, pressed: false, modifiers: Default::default() });
    for _ in 0..3 {
        h.app_frame();
    }
    assert_eq!(h.state().session.doc.plain_text(StoryRef::Body), "alpha beta gamma", "the stale stroke is dropped, not applied to a shifted page");
    assert_eq!(body_ink(h.state()), 0, "the dropped stroke commits no ink");
}

/// Ink strokes in the body.
fn body_ink(a: &WordApp) -> usize {
    a.session
        .doc
        .para_paths(StoryRef::Body)
        .iter()
        .filter_map(|p| a.session.doc.para(StoryRef::Body, p))
        .flat_map(|p| p.objects.iter())
        .filter(|o| o.ink().is_some())
        .count()
}

/// Unit-level checks for #7742 (`hostile_numbers_are_ignored` logic): invalid `ScrollSpeed`
/// codes, non-finite framework wheel/ease inputs, out-of-range `view.zoom` commands, and
/// `sync_view_state` recovery from non-finite `session.view.zoom`.
#[test]
fn hostile_scroll_and_zoom_logic_is_ignored() {
    use crate::scroll::ScrollSpeed;
    use craft::behavior::{Wheel, WheelEase, WheelPhase, WheelUnit};
    use craft::keymap::{Mods, Platform};
    use craft::ui::canvas::{NavigationOptions, WheelInput, WheelNavigation};
    use egui::Vec2;

    for bad in ["", "warp", "NaN", "infinity"] {
        assert_eq!(ScrollSpeed::from_code(bad), None);
        assert_eq!(ScrollSpeed::from(bad.to_string()), ScrollSpeed::Normal);
    }
    for speed in ScrollSpeed::ALL {
        assert!(speed.wheel_factor().is_finite() && speed.wheel_factor() > 0.0);
        assert!(speed.touchpad_factor().is_finite() && speed.touchpad_factor() > 0.0);
    }

    let mut nav_wheel = WheelNavigation::default();
    let opts = NavigationOptions::default();
    let wheel_input = |scroll: Vec2, zoom: f32| {
        WheelInput::of(&Wheel::new(scroll, Mods::NONE, WheelUnit::Point, WheelPhase::Move).zoom(zoom), 16.0, Platform::current())
    };
    assert!(nav_wheel.classify(wheel_input(Vec2::new(f32::NAN, f32::INFINITY), 1.0), &opts).is_none());
    assert!(nav_wheel.classify(wheel_input(Vec2::new(0.0, f32::NEG_INFINITY), 1.0), &opts).is_none());
    for bad_zoom in [f32::NAN, f32::INFINITY, 0.0, -1.0] {
        assert!(nav_wheel.classify(wheel_input(Vec2::ZERO, bad_zoom), &opts).is_none());
    }

    let mut ease = WheelEase::default();
    ease.feed(Vec2::new(f32::NAN, f32::INFINITY), 1.0);
    ease.feed(Vec2::new(0.0, -30.0), f64::NAN);
    assert!(!ease.owes());
    ease.feed(Vec2::new(0.0, -30.0), 1.0);
    assert_eq!(ease.step(f64::NAN), Vec2::ZERO);
    assert!(!ease.owes());

    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    for bad_cmd in [json!({"value": -10.0}), json!({"value": 1e30}), json!({"value": "warp"})] {
        assert!(app.run("view.zoom", bad_cmd).is_err());
    }

    let mut state = PageViewState::default();
    state.zoom = 1.5;
    for bad_zoom in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        app.session.view.zoom = bad_zoom;
        sync_view_state(&app, &mut state);
        assert_eq!(state.zoom, 1.0, "non-finite session zoom {bad_zoom:?} falls back to 1.0");
    }
    app.session.view.zoom = 1.25;
    sync_view_state(&app, &mut state);
    assert_eq!(state.zoom, 1.25);
}

/// Restored from pre-#7101 `scroll::tests::hostile_numbers_are_ignored` (#7317) against the
/// post-#7101 `ScrollSpeed` + `PageView` canvas wheel/zoom pipeline: hostile zoom/rotation
/// events, extreme finite wheel deltas, and non-finite view state are ignored or bounded
/// without poisoning `offset` or `zoom`.
#[test]
fn hostile_numbers_are_ignored() {
    use egui::{Event, Modifiers, MouseWheelSource, MouseWheelUnit, TouchPhase, Vec2};

    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Page text"})).unwrap();
    a.run("layout.break", json!({"kind": "page"})).unwrap();
    a.run("view.commentsPane", json!({"value": false})).unwrap();

    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_eframe(|_| a);
    h.run_steps(2);

    let at = h.state().canvas.shown.rect.center();
    let wheel = |unit, delta, modifiers, source| Event::MouseWheel { unit, delta, phase: TouchPhase::Move, modifiers, source };
    let finite_view = |app: &WordApp| {
        let v = &app.canvas.view;
        v.offset.0.is_finite() && v.offset.1.is_finite() && v.zoom.is_finite() && v.zoom > 0.0 && app.session.view.zoom.is_finite()
    };

    let start_offset = h.state().canvas.view.offset;
    let start_zoom = h.state().canvas.view.zoom;

    // Hostile zoom and rotation events over the canvas are ignored.
    h.event(Event::PointerMoved(at));
    for bad in [
        Event::Zoom(f32::NAN),
        Event::Zoom(f32::INFINITY),
        Event::Zoom(0.0),
        Event::Zoom(-1.0),
        Event::Rotate(f32::NAN),
        Event::Rotate(f32::INFINITY),
    ] {
        h.event(bad);
    }
    h.run_steps(1);
    assert!(finite_view(h.state()));
    assert_eq!(h.state().canvas.view.offset, start_offset);
    assert_eq!(h.state().canvas.view.zoom, start_zoom);

    // Normal touchpad input scrolls down cleanly after hostile events.
    h.event(wheel(MouseWheelUnit::Point, Vec2::new(0.0, -30.0), Modifiers::NONE, MouseWheelSource::Trackpad));
    h.run_steps(1);
    let scrolled_offset = h.state().canvas.view.offset;
    assert!(scrolled_offset.1 > start_offset.1, "normal wheel input scrolls down: {scrolled_offset:?} vs {start_offset:?}");

    // Huge finite deltas in both point and line units stay finite and clamped to document bounds.
    h.event(wheel(MouseWheelUnit::Point, Vec2::new(0.0, -1e30), Modifiers::NONE, MouseWheelSource::Trackpad));
    h.run_steps(1);
    assert!(finite_view(h.state()));
    assert!(h.state().canvas.view.offset.1.abs() < 1e6, "offset stays clamped to document bounds: {:?}", h.state().canvas.view.offset);

    h.event(wheel(MouseWheelUnit::Line, Vec2::new(0.0, 1e30), Modifiers::NONE, MouseWheelSource::Wheel));
    h.run_steps(1);
    assert!(finite_view(h.state()));
    assert!(h.state().canvas.view.offset.1.abs() < 1e6);

    // Non-finite session zoom is clamped/recovered on the next pass without poisoning canvas state.
    h.state_mut().session.view.zoom = f32::NAN;
    h.run_steps(1);
    assert!(h.state().canvas.view.zoom.is_finite() && h.state().canvas.view.zoom > 0.0);
    assert!(h.state().canvas.view.offset.0.is_finite() && h.state().canvas.view.offset.1.is_finite());
}

/// `viewed_page` with the sliver of the page above that Go To leaves at the top of the window: it is not the page in view.
#[test]
fn a_sliver_of_the_page_above_is_not_the_page_in_view() {
    let rects: Vec<craft::behavior::kurbo::Rect> =
        (0..4).map(|i| craft::behavior::kurbo::Rect::new(0.0, f64::from(i) * 110.0, 80.0, f64::from(i) * 110.0 + 100.0)).collect();
    let layout = craft::pages::layout::PagedLayout { rects, size: Default::default(), columns: 1, bands: vec![(0.0, 100.0); 4] };
    // The gap between pages is 10; page 2 ends at 320. A window top 4 above its end shows 4 of it: a sliver.
    assert_eq!(viewed_page(None, 316.0, &layout, 100.0), 3, "4 points of page 2 is a sliver");
    assert_eq!(viewed_page(None, 310.0, &layout, 100.0), 3, "as much as the gap is still a sliver");
    assert_eq!(viewed_page(None, 300.0, &layout, 100.0), 2, "20 points of page 2 is the page in view");
}

/// In Columns and Two Up the pages are stored row by row: the gap to measure is the one to the page below, not to the
/// page beside.
#[test]
fn a_sliver_of_a_row_above_is_not_the_page_in_view_with_columns() {
    let rects: Vec<craft::behavior::kurbo::Rect> = [(0.0, 0.0), (90.0, 0.0), (0.0, 110.0), (90.0, 110.0)]
        .iter()
        .map(|&(x, y)| craft::behavior::kurbo::Rect::new(x, y, x + 80.0, y + 100.0))
        .collect();
    let layout = craft::pages::layout::PagedLayout { rects, size: Default::default(), columns: 2, bands: vec![(0.0, 100.0); 4] };
    // The first row ends at 100 and the next starts at 110: a window top at 96 shows 4 points of it, a sliver.
    assert_eq!(viewed_page(None, 96.0, &layout, 100.0), 2, "4 points of the row above is a sliver");
    assert_eq!(viewed_page(None, 80.0, &layout, 100.0), 0, "20 points of the first row is the page in view");
}

/// A last row that is not full has no page below the one above it: the gap is still the one to the next row.
#[test]
fn a_sliver_of_a_row_above_is_not_the_page_in_view_with_an_incomplete_last_row() {
    let rects: Vec<craft::behavior::kurbo::Rect> =
        [(0.0, 0.0), (90.0, 0.0), (0.0, 110.0)].iter().map(|&(x, y)| craft::behavior::kurbo::Rect::new(x, y, x + 80.0, y + 100.0)).collect();
    let layout = craft::pages::layout::PagedLayout { rects, size: Default::default(), columns: 2, bands: vec![(0.0, 100.0); 3] };
    assert_eq!(viewed_page(None, 96.0, &layout, 100.0), 2, "4 points of the row above is a sliver");
    assert_eq!(viewed_page(None, 80.0, &layout, 100.0), 0, "20 points of the first row is the page in view");
}

/// Pages of different heights share a row and the next row starts below the tallest: the gap is measured from the row's bottom.
#[test]
fn a_shorter_page_in_a_taller_row_is_still_the_page_in_view() {
    let rects: Vec<craft::behavior::kurbo::Rect> = [(0.0, 0.0, 100.0), (90.0, 0.0, 200.0), (0.0, 210.0, 100.0), (90.0, 210.0, 100.0)]
        .iter()
        .map(|&(x, y, h)| craft::behavior::kurbo::Rect::new(x, y, x + 80.0, y + h))
        .collect();
    let layout = craft::pages::layout::PagedLayout {
        rects,
        size: Default::default(),
        columns: 2,
        bands: vec![(0.0, 100.0), (0.0, 200.0), (0.0, 100.0), (0.0, 100.0)],
    };
    assert_eq!(viewed_page(None, 50.0, &layout, 100.0), 0, "the short page is fully visible, the row gap is 10 not 110");
    assert_eq!(viewed_page(None, 196.0, &layout, 100.0), 2, "4 points of the tall page's row is a sliver");
}

/// Two Up with a cover: page 0 is a row of its own, so there is no page `columns` after it.
#[test]
fn a_sliver_of_the_cover_is_not_the_page_in_view() {
    let rects: Vec<craft::behavior::kurbo::Rect> = [(90.0, 0.0), (0.0, 110.0), (90.0, 110.0), (0.0, 220.0)]
        .iter()
        .map(|&(x, y)| craft::behavior::kurbo::Rect::new(x, y, x + 80.0, y + 100.0))
        .collect();
    let layout = craft::pages::layout::PagedLayout { rects, size: Default::default(), columns: 2, bands: vec![(0.0, 100.0); 4] };
    assert_eq!(viewed_page(None, 96.0, &layout, 100.0), 1, "4 points of the cover is a sliver");
    assert_eq!(viewed_page(None, 80.0, &layout, 100.0), 0, "20 points of the cover is the page in view");
    assert_eq!(viewed_page(None, 206.0, &layout, 100.0), 3, "4 points of the spread is a sliver");
}

/// A window in the background shows no caret and asks for no frames to blink one (#7674). The page keeps the keyboard
/// focus, so the caret blinks again once the window is active again.
#[test]
fn the_caret_blinks_only_while_the_window_is_active() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Some text"})).unwrap();
    // No glide or fade: the caret's frames are the blink's alone.
    a.ui.animations = crate::theme::Animations::Off;
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    for _ in 0..6 {
        h.app_frame();
    }
    assert!(h.state().canvas.focused(&ctx), "the page has the keyboard focus");
    let blink = std::time::Duration::from_millis(530);
    let next_frame =
        |h: &H| h.output().viewport_output.get(&egui::ViewportId::ROOT).map_or(std::time::Duration::MAX, |viewport| viewport.repaint_delay);
    assert!(next_frame(&h) <= blink, "an active window asks for a frame within a blink");
    // The caret is a stroke from its top to its bottom where the layout puts it. The blink runs on the wall clock:
    // restarted, it is in its on half for the next 530 ms, so a caret the window draws at all is in the frame after.
    let (top, bottom) = {
        let app = h.state_mut();
        let focus = app.session.sel.focus.clone();
        let c = app.session.layout().caret(&focus).expect("the caret has a place");
        let mut at = |y| crate::canvas::page_to_screen(app, c.page, c.x, y).expect("the caret's page is on screen");
        (at(c.top), at(c.top + c.height))
    };
    let caret_drawn = |h: &mut H| {
        h.state_mut().canvas.glide.restart(craft::platform::clock::monotonic_ms());
        h.app_frame();
        h.output().shapes.iter().any(|clipped| match &clipped.shape {
            egui::Shape::Path(path) => path.points.len() == 2 && path.points[0].distance(top) < 1.5 && path.points[1].distance(bottom) < 1.5,
            _ => false,
        })
    };
    assert!(caret_drawn(&mut h), "an active window draws the caret");

    h.input_mut().focused = false;
    h.event(egui::Event::WindowFocused(false));
    for _ in 0..3 {
        h.app_frame();
    }
    assert!(h.state().canvas.focused(&ctx), "the page keeps the keyboard focus");
    assert!(next_frame(&h) > blink, "a window in the background asks for no frame to blink the caret");
    assert!(!caret_drawn(&mut h), "a window in the background draws no caret");

    h.input_mut().focused = true;
    h.event(egui::Event::WindowFocused(true));
    h.app_frame();
    assert!(next_frame(&h) <= blink, "active again, the caret blinks again");
}

/// #7674: the shell's measuring run (egui's sizing pass) shows the page in a body without the slots around it, and places
/// no pages. The page keeps what the window shows, so the real pass after it finds nothing moved and asks for no frame;
/// stored, the measured body made every pass after a measuring run ask for another, sixty frames a second.
#[test]
fn a_measuring_run_leaves_the_page_as_the_window_shows_it() {
    use std::cell::Cell;
    use std::time::Duration;

    thread_local! {
        static MEASURE: Cell<bool> = const { Cell::new(false) };
    }
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Some text"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            if MEASURE.get() {
                // As the shell measures a slot: the body without the status bar's height, in a pass that draws nothing.
                let mut rect = ui.max_rect();
                rect.max.y -= 24.0;
                ui.scope_builder(egui::UiBuilder::new().sizing_pass().max_rect(rect), |ui| crate::canvas::show(app, ui));
            }
            app.ui(ui);
        },
        a,
    );
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    let next_frame = |h: &H| h.output().viewport_output.get(&egui::ViewportId::ROOT).map_or(Duration::MAX, |viewport| viewport.repaint_delay);
    let settle = |h: &mut H| {
        for _ in 0..12 {
            h.app_frame();
            if next_frame(h) > Duration::ZERO {
                break;
            }
        }
    };
    settle(&mut h);
    assert!(next_frame(&h) > Duration::ZERO, "the page settles");

    MEASURE.set(true);
    h.app_frame();
    h.app_frame();
    MEASURE.set(false);
    assert!(next_frame(&h) > Duration::ZERO, "a real pass after a measuring run asks for no frame at once: {:?}", next_frame(&h));
}

/// A pass that measures the page first, as one with a new window size does, runs it twice: in a measuring run, then in
/// the run the window shows. Insert › Table's grid and the mini toolbar ask for a preview once a pass, so the first run
/// leaves the request to the second.
#[test]
fn a_measuring_run_leaves_the_preview_to_the_run_the_window_shows() {
    let app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Lanterns")), Default::default());
    let asked = std::cell::Cell::new(None::<fn(&mut CanvasState)>);
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            // In every pass, not once a frame: a test beside this one can change the dictionary, which is one for the
            // whole process, and the frame then takes a second pass.
            if let Some(ask) = asked.get() {
                ask(&mut app.canvas);
            }
            app.ui(ui);
        },
        app,
    );
    crate::test_harness::frames(&mut h, 6);
    let mut previews_at = |height: f32, ask: fn(&mut CanvasState)| {
        asked.set(Some(ask));
        h.set_size(egui::vec2(1440.0, height));
        h.app_frame();
        page_doc(h.state()) != &h.state().session.doc
    };
    assert!(previews_at(890.0, |canvas| canvas.table_preview = Some((2, 2))), "the page shows the table the grid previews");
    assert!(
        previews_at(880.0, |canvas| canvas.command_preview = Some(("para.alignRight".into(), json!({})))),
        "the page shows what the mini toolbar previews"
    );
}

/// #8451: when the caret does not animate (software drawing under System, or the caret animation
/// option off), a blink change schedules only the 530 ms blink timer, never 16 ms fade frames.
#[test]
fn non_animating_caret_does_not_request_fade_frames_on_blink() {
    use std::time::Duration;

    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Some text"})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    // kittest zeroes egui's animation time, which drops the framework's motion mode to Off; restore
    // the default so software_drawing and ui.caret_animation control the caret's motion here.
    h.ctx.all_styles_mut(|style| style.animation_time = egui::Style::default().animation_time);
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    for _ in 0..6 {
        h.app_frame();
    }
    assert!(h.state().canvas.focused(&ctx), "the page has the keyboard focus");

    let blink = Duration::from_millis(530);
    let fade_frame = Duration::from_millis(16);
    let next_frame = |h: &H| h.output().viewport_output.get(&egui::ViewportId::ROOT).map_or(Duration::MAX, |viewport| viewport.repaint_delay);
    let settle = |h: &mut H| {
        for _ in 0..8 {
            h.app_frame();
            if next_frame(h) > Duration::ZERO {
                break;
            }
        }
    };
    let delay_during_blink_fade = |h: &mut H| {
        h.state_mut().canvas.glide.restart(craft::platform::clock::monotonic_ms() - 535.0);
        h.app_frame();
        next_frame(h)
    };

    settle(&mut h);
    let delay = delay_during_blink_fade(&mut h);
    assert!(delay <= fade_frame, "with animations on, a blink fade asks for 16 ms frames: {delay:?}");

    h.state_mut().set_software_drawing(true);
    settle(&mut h);
    let delay = delay_during_blink_fade(&mut h);
    assert!(delay > fade_frame && delay <= blink, "software drawing under System skips 16 ms fade frames and waits for the 530 ms blink: {delay:?}");

    h.state_mut().ui.animations = crate::theme::Animations::On;
    settle(&mut h);
    let delay = delay_during_blink_fade(&mut h);
    assert!(delay <= fade_frame, "explicit Animations::On still fades in software: {delay:?}");

    h.state_mut().set_software_drawing(false);
    h.state_mut().ui.caret_animation = false;
    settle(&mut h);
    let delay = delay_during_blink_fade(&mut h);
    assert!(delay > fade_frame && delay <= blink, "caret_animation off skips 16 ms fade frames and waits for the 530 ms blink: {delay:?}");
}

#[test]
fn word_pages_reuses_doc_snapshot_across_unchanged_frames_and_invalidates_on_edit() {
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("hello")), Default::default());
    let layout = app.session.layout();
    let first = super::source::WordPages::new(&mut app, &layout, false, None, None, None);
    let doc1 = first.doc();
    app.canvas.page_keys = first.into_keys();

    let second = super::source::WordPages::new(&mut app, &layout, false, None, None, None);
    let doc2 = second.doc();
    app.canvas.page_keys = second.into_keys();
    assert!(std::sync::Arc::ptr_eq(&doc1, &doc2), "unchanged frame reuses cached Arc<Document> snapshot");

    app.run("text.insert", json!({"text": " world"})).unwrap();
    let layout2 = app.session.layout();
    let third = super::source::WordPages::new(&mut app, &layout2, false, None, None, None);
    let doc3 = third.doc();
    app.canvas.page_keys = third.into_keys();
    assert!(!std::sync::Arc::ptr_eq(&doc1, &doc3), "editing document invalidates cached snapshot");
    assert_eq!(doc3.plain_text(wordcraft_doc::StoryRef::Body), " worldhello");
}

#[test]
fn word_pages_renders_the_caret_page_in_the_pass() {
    use craft::ui::primitives::textures::{ThumbRender, ThumbRequest, ThumbSource};
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("hello")), Default::default());
    let layout = app.session.layout();
    let whole = ThumbRequest::for_cell(32.0, 1.0);
    let part = whole.region(egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(0.5, 0.5)));

    let caret = super::source::WordPages::new(&mut app, &layout, false, None, None, Some(0));
    assert!(matches!(caret.render(&0, &whole), ThumbRender::Ready(_)), "the caret's page is rendered when asked");
    assert!(matches!(caret.render(&0, &part), ThumbRender::Ready(_)), "so is the part of it in view");
    let large = ThumbRequest::for_cell(4096.0, 1.0);
    assert!(matches!(caret.render(&0, &large), ThumbRender::Later(_)), "a picture too large to render in a frame goes to a worker");
    app.canvas.page_keys = caret.into_keys();

    let other = super::source::WordPages::new(&mut app, &layout, false, None, None, None);
    assert!(matches!(other.render(&0, &whole), ThumbRender::Later(_)), "a page without the caret renders on a worker");
    app.canvas.page_keys = other.into_keys();
}

/// #5602: clicking a picture that is partly off the window's edge, or taller than a small
/// window, selects it without scrolling the view (the selection used to be followed like a
/// caret).
#[test]
fn clicking_a_picture_in_a_small_window_does_not_scroll_the_view() {
    for width in [160, 700] {
        let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        for i in 0..70 {
            a.run("text.insert", json!({"text": format!("Line {i} of the body text")})).unwrap();
            a.run("text.newParagraph", json!({})).unwrap();
        }
        a.run("view.commentsPane", json!({"value": false})).unwrap();
        a.run("caret.docStart", json!({})).unwrap();
        let img = image::RgbaImage::from_pixel(40, 20, image::Rgba([200, 30, 30, 255]));
        let png = wordcraft_geom::picture::encode_format(&image::DynamicImage::ImageRgba8(img).clone(), image::ImageFormat::Png).unwrap();
        a.run("insert.picture", json!({"data": wordcraft_engine::cmd::insert::base64_encode(&png), "width": width})).unwrap();
        let pos = wordcraft_engine::cmd::objects::selected(&a.session).unwrap().0;
        a.session.sel = wordcraft_engine::Selection::caret(Pos::body(3, 0));
        let mut h = crate::test_harness::builder().with_size(egui::vec2(900.0, 420.0)).with_step_dt(1.0 / 60.0).build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            a,
        );
        steps(&mut h, 6);
        let rect = h.state_mut().session.layout().object(&pos, 0).expect("the picture is laid out").rect;
        let corner = |h: &mut H, x: f32, y: f32| page_to_screen(h.state_mut(), 0, x, y).expect("the picture is on screen");
        let view = h.state().canvas.view_rect().expect("the canvas has been shown");
        // Scroll until the picture's top edge is above the window's: part of it is out of view.
        let top = corner(&mut h, rect.x, rect.y).y;
        h.state_mut().canvas.view.offset.1 += f64::from(top - view.top()) + 40.0;
        steps(&mut h, 6);
        let before = h.state().canvas.view.offset;
        let (min, max) = (corner(&mut h, rect.x, rect.y), corner(&mut h, rect.x + rect.w, rect.y + rect.h));
        let shown = egui::Rect::from_min_max(min, max);
        assert!(shown.top() < view.top(), "{width}: the picture starts above the window: {shown:?} {view:?}");
        let at = pos2(shown.center().x, shown.center().y.clamp(view.top() + 10.0, view.bottom() - 10.0));
        assert!(shown.contains(at), "{width}: the click lands on the picture {shown:?} {view:?}");
        h.event(egui::Event::PointerMoved(at));
        h.app_frame();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
            h.app_frame();
        }
        steps(&mut h, 10);
        assert_eq!(wordcraft_engine::cmd::objects::selected(&h.state().session).map(|o| o.0), Some(pos), "{width}: the picture is selected");
        assert_eq!(h.state().canvas.view.offset, before, "{width}: the view stayed where it was");
    }
}

/// #5602: Shift-clicking a picture that is partly above the window's top edge adds it to the
/// selection without scrolling the view back to the picture selected first.
#[test]
fn shift_clicking_a_picture_does_not_scroll_the_view() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    let img = image::RgbaImage::from_pixel(40, 20, image::Rgba([200, 30, 30, 255]));
    let png = wordcraft_geom::picture::encode_format(&image::DynamicImage::ImageRgba8(img).clone(), image::ImageFormat::Png).unwrap();
    let data = wordcraft_engine::cmd::insert::base64_encode(&png);
    a.run("insert.picture", json!({"data": data, "width": 160})).unwrap();
    let first = wordcraft_engine::cmd::objects::selected(&a.session).unwrap().0;
    // The inserted picture is selected: a caret after it, or typing would replace it.
    a.run("caret.docEnd", json!({})).unwrap();
    for i in 0..10 {
        a.run("text.insert", json!({"text": format!("Line {i} of the body text")})).unwrap();
        a.run("text.newParagraph", json!({})).unwrap();
    }
    a.run("insert.picture", json!({"data": data, "width": 160})).unwrap();
    let second = wordcraft_engine::cmd::objects::selected(&a.session).unwrap().0;
    assert_ne!(first, second);
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    let end = Pos { off: first.off + wordcraft_doc::para::OBJ.len_utf8(), ..first.clone() };
    a.run("select.range", json!({"anchor": first, "focus": end})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(900.0, 420.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    steps(&mut h, 6);
    let rect = h.state_mut().session.layout().object(&second, 0).expect("the second picture is laid out").rect;
    let corner = |h: &mut H, x: f32, y: f32| page_to_screen(h.state_mut(), 0, x, y).expect("the picture is on screen");
    let view = h.state().canvas.view_rect().expect("the canvas has been shown");
    // Scroll until the second picture's top edge is above the window's: part of it is out of view.
    let top = corner(&mut h, rect.x, rect.y).y;
    h.state_mut().canvas.view.offset.1 += f64::from(top - view.top()) + 20.0;
    steps(&mut h, 6);
    let before = h.state().canvas.view.offset;
    let shown = egui::Rect::from_min_max(corner(&mut h, rect.x, rect.y), corner(&mut h, rect.x + rect.w, rect.y + rect.h));
    assert!(shown.top() < view.top(), "the picture starts above the window: {shown:?} {view:?}");
    let at = pos2(shown.center().x, shown.center().y.clamp(view.top() + 10.0, view.bottom() - 10.0));
    assert!(shown.contains(at), "the click lands on the picture {shown:?} {view:?}");
    assert_eq!(
        wordcraft_engine::cmd::objects::picked_objects(&h.state().session),
        vec![first.clone()],
        "the first picture is selected before the click: {:?}",
        h.state().session.sel
    );
    h.event(egui::Event::PointerMoved(at));
    h.app_frame();
    let press = egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::SHIFT };
    h.event_modifiers(press, egui::Modifiers::SHIFT);
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    steps(&mut h, 10);
    let picked = wordcraft_engine::cmd::objects::picked_objects(&h.state().session);
    assert!(picked.contains(&first) && picked.contains(&second), "both pictures are selected: {picked:?} {:?} at {at:?}", h.state().session.sel);
    assert_eq!(h.state().canvas.view.offset, before, "the view stayed where it was");
}

/// The pictures drawn in the last pass that are at least 300 texels wide (a page's, not an icon's or the font
/// atlas's glyphs): how many device pixels each is drawn across and down, and how many texels it shows.
fn drawn_pictures(
    shapes: &[egui::epaint::ClippedShape],
    sizes: &std::collections::HashMap<egui::TextureId, [usize; 2]>,
    ppp: f32,
) -> Vec<([f32; 2], [f32; 2])> {
    fn walk(shape: &egui::Shape, found: &mut Vec<(egui::TextureId, Rect, Rect)>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, found)),
            egui::Shape::Mesh(mesh) if mesh.texture_id != egui::TextureId::default() => {
                let (mut at, mut uv) = (Rect::NOTHING, Rect::NOTHING);
                for v in &mesh.vertices {
                    at.extend_with(v.pos);
                    uv.extend_with(v.uv);
                }
                found.push((mesh.texture_id, at, uv));
            }
            egui::Shape::Rect(rect) => {
                if let Some(brush) = &rect.brush
                    && brush.fill_texture_id != egui::TextureId::default()
                {
                    found.push((brush.fill_texture_id, rect.rect, brush.uv));
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    shapes.iter().for_each(|clipped| walk(&clipped.shape, &mut found));
    found
        .into_iter()
        .filter_map(|(id, at, uv)| {
            let size = sizes.get(&id).filter(|size| size[0] >= 300)?;
            let texels = [uv.width() * size[0] as f32, uv.height() * size[1] as f32];
            (texels[0] >= 300.0).then_some(([at.width() * ppp, at.height() * ppp], texels))
        })
        .collect()
}

/// The page view scales a picture into its place, so a page's picture has to be exactly as many pixels each way
/// as that place: a pixel more (what one scale and rounding up give) squeezes it by a twentieth of a percent and
/// the text slides off the pixel grid and back down the page, which reads as blur. Run through the real page view
/// and its picture store, at several zooms and screen densities, on the passes a renderer would draw.
#[test]
fn a_page_at_rest_is_drawn_one_texel_per_device_pixel() {
    for ppp in [1.0_f32, 2.0] {
        let ctx = crate::test_harness::context();
        crate::test_harness::cjk_stand_in(&ctx);
        ctx.set_pixels_per_point(ppp);
        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        app.run("document.setText", json!({"text": "The quick brown fox jumps over the lazy dog."})).unwrap();
        app.run("layout.size", json!({"name": "A4"})).unwrap();
        let mut sizes = std::collections::HashMap::new();
        for (step, zoom) in [100, 110, 137].into_iter().enumerate() {
            app.run("view.zoom", json!({"value": zoom})).unwrap();
            // Until the view has come to rest and the worker has made the picture for where it rests.
            let mut seen = Vec::new();
            let exact = |pictures: &[([f32; 2], [f32; 2])]| {
                !pictures.is_empty()
                    && pictures.iter().all(|(drawn, texels)| (drawn[0] - texels[0]).abs() < 0.01 && (drawn[1] - texels[1]).abs() < 0.01)
            };
            for frame in 0..600 {
                let mut input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1500.0, 950.0))),
                    time: Some(step as f64 * 100.0 + frame as f64 * 0.05),
                    max_texture_side: Some(8192),
                    ..Default::default()
                };
                if let Some(viewport) = input.viewports.get_mut(&egui::ViewportId::ROOT) {
                    viewport.native_pixels_per_point = Some(ppp);
                }
                craft::ui::shell::embed::before_input(&ctx, |out| app.frame_input(out));
                let mut out = ctx.run_ui(input, |ui| {
                    crate::test_harness::logic(ui.ctx(), &mut app);
                    app.ui(ui);
                });
                for (id, deltas) in &out.textures_delta.set {
                    for delta in deltas.iter().filter(|delta| delta.pos.is_none()) {
                        sizes.insert(*id, delta.image.size());
                    }
                }
                seen = drawn_pictures(&out.shapes, &sizes, ppp);
                out.textures_delta.clear();
                if frame > 3 && exact(&seen) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(exact(&seen), "{zoom} % at {ppp}x: (pixels drawn, texels shown) {seen:?}");
        }
    }
}

/// Mouse-wheel notches scroll by WordCraft's document line distance (`NOTCH_PX`, 56 pt) rather than the framework's
/// 16 pt default, and rapid flick notches accelerate when animations are enabled (#8840).
#[test]
fn mouse_wheel_notch_scrolls_document_line_distance_and_accelerates_on_flick() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "lorem ipsum dolor sit amet consectetur ".repeat(2000)})).unwrap();
    a.run("caret.docStart", json!({})).unwrap();
    a.ui.animations = crate::theme::Animations::Off;
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1280.0, 800.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    steps(&mut h, 4);
    let center = h.state().canvas.view_rect().expect("the canvas laid out").center();
    let wheel = || egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, -1.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
        source: egui::MouseWheelSource::Wheel,
    };

    // With animations off, one notch jumps the full document line distance in a single frame.
    let start_y = h.state().canvas.view.offset.1;
    h.event(egui::Event::PointerMoved(center));
    h.event(wheel());
    h.app_frame();
    let one_notch = h.state().canvas.view.offset.1 - start_y;
    assert!(
        (one_notch - f64::from(crate::scroll::NOTCH_PX)).abs() < 2.0,
        "one mouse-wheel notch should scroll ~{} pt, got {one_notch}",
        crate::scroll::NOTCH_PX
    );

    // With animations on, a single notch eases to the same distance, and a rapid flick accelerates past it.
    h.state_mut().ui.animations = crate::theme::Animations::On;
    h.state_mut().canvas.view.offset.1 = 0.0;
    steps(&mut h, 4);
    let eased_start = h.state().canvas.view.offset.1;
    h.event(wheel());
    steps(&mut h, 30);
    let eased_notch = h.state().canvas.view.offset.1 - eased_start;
    assert!(
        (eased_notch - f64::from(crate::scroll::NOTCH_PX)).abs() < 2.0,
        "an eased notch should settle at ~{} pt, got {eased_notch}",
        crate::scroll::NOTCH_PX
    );

    h.state_mut().canvas.view.offset.1 = 0.0;
    steps(&mut h, 30);
    let flick_start = h.state().canvas.view.offset.1;
    for _ in 0..5 {
        h.event(wheel());
        h.app_frame();
    }
    steps(&mut h, 40);
    let flicked = h.state().canvas.view.offset.1 - flick_start;
    assert!(flicked > 5.0 * eased_notch, "a rapid 5-notch flick ({flicked}) should accelerate past 5 single notches ({})", 5.0 * eased_notch);
}

#[test]
fn context_menu_spelling_suggestion_opens_with_shift_f10_and_keeps_focus() {
    use egui_kittest::kittest::Queryable;
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("teh")), Default::default());
    a.session.sel = wordcraft_engine::Selection::caret(Pos::body(0, 1));
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    steps(&mut h, 6);
    assert!(h.state().canvas.focused(&h.ctx), "canvas starts focused");
    // Shift+F10 opens the context menu with spelling suggestions.
    h.event(egui::Event::Key { key: egui::Key::F10, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::SHIFT });
    steps(&mut h, 3);
    assert!(h.state().canvas.context_menu_open, "Shift+F10 opens the context menu");
    let suggestion = h
        .state()
        .canvas
        .context_issue
        .as_ref()
        .and_then(|v| v.get("suggestions"))
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .and_then(|v| v.as_str())
        .expect("spelling suggestion for 'teh'")
        .to_string();
    let btn = h.get_by_label(&suggestion).rect().center();
    h.event(egui::Event::PointerMoved(btn));
    steps(&mut h, 2);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: btn, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
        h.app_frame();
    }
    // The very next pass is the one that has to keep the keyboard: the page was drawn before the
    // menu, so it only takes focus back then, and a character typed before that used to be lost.
    h.event(egui::Event::Text("x".into()));
    h.app_frame();
    assert!(!h.state().canvas.context_menu_open, "applying a suggestion closes the context menu");
    assert_eq!(
        h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body),
        format!("{suggestion}x"),
        "a character typed in the frame after the click lands in the document"
    );
    assert!(h.state().canvas.focused(&h.ctx), "canvas keeps focus after applying a spelling suggestion so the caret remains visible");
}

#[test]
fn context_menu_spelling_suggestion_returns_focus_when_opened_unfocused() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("teh")), Default::default());
    a.session.sel = wordcraft_engine::Selection::caret(Pos::body(0, 1));
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    steps(&mut h, 6);
    let size_box =
        h.get_all_by_role(Role::TextInput).find(|n| n.value().is_some_and(|v| v.trim().parse::<f64>().is_ok())).expect("the font size box").rect();
    h.event(egui::Event::PointerMoved(size_box.center()));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: size_box.center(), button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
        h.app_frame();
    }
    h.app_frame();
    assert!(!h.state().canvas.focused(&h.ctx), "canvas starts unfocused before opening the menu");
    h.state_mut().canvas.context_request = Some(super::context_menu::ContextAsk::AtCaret);
    steps(&mut h, 3);
    assert!(h.state().canvas.context_menu_open, "context menu opens");
    let suggestion = h
        .state()
        .canvas
        .context_issue
        .as_ref()
        .and_then(|v| v.get("suggestions"))
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .and_then(|v| v.as_str())
        .expect("spelling suggestion for 'teh'")
        .to_string();
    let btn = h.get_by_label(&suggestion).rect().center();
    h.event(egui::Event::PointerMoved(btn));
    steps(&mut h, 2);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: btn, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
        h.app_frame();
    }
    h.event(egui::Event::Text("x".into()));
    h.app_frame();
    assert!(!h.state().canvas.context_menu_open, "applying a suggestion closes the context menu");
    assert_eq!(
        h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body),
        format!("{suggestion}x"),
        "a character typed in the frame after the click lands in the document"
    );
    assert!(h.state().canvas.focused(&h.ctx), "canvas takes focus after applying a spelling suggestion even when opened unfocused");
}

/// Deliberately renamed and updated from pre-#7101
/// `ibeam::tests::the_drawn_i_beam_takes_the_canvas_colour_off_the_page` (#7317, #7751): post-#7101,
/// `PageTextTool::cursor` delegates painted I-beam colour and rasterisation to `craft`, and
/// `craft::ui::runtime::cursor::current` exposes only `Option<Cursor>` (not the drawn colour).
/// Deliberately expects `Cursor::System(CursorIcon::Default)` (arrow) off the page: on native
/// Windows, hovering text on a dark page selects `PaintedCursor::IBeam`, while hovering off the
/// page (in the gap between pages or outside the page edge, with Hide White Space off or on)
/// falls back to the default arrow.
#[test]
fn i_beam_over_page_and_arrow_off_page() {
    use craft::behavior::cursor::{Cursor, CursorIcon as BehaviorCursorIcon, PaintedCursor};
    use craft::host::target::{Os, Runtime, ShellInfo};
    use craft::ui::InstallSpec;
    use std::sync::Arc;

    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    app.run("text.insert", json!({"text": "Page one"})).unwrap();
    app.run("layout.break", json!({"kind": "page"})).unwrap();
    app.run("text.insert", json!({"text": "Page two"})).unwrap();
    app.session.view.zoom = 0.4;
    app.run("view.commentsPane", json!({"value": false})).unwrap();

    let mut h = crate::test_harness::builder_with(move || {
        InstallSpec::new(ShellInfo::default().os(Os::Windows).runtime(Runtime::Native), Arc::new(craft::ui::testing::windows::NoWindows))
    })
    .with_size(egui::vec2(500.0, 1000.0))
    .with_step_dt(1.0 / 60.0)
    .build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.app_frame();

    let cursor_at = |h: &mut H, at: Pos2| -> Option<Cursor> {
        h.event(egui::Event::PointerMoved(at));
        h.app_frame();
        craft::ui::runtime::cursor::current(&h.ctx)
    };

    // Native Windows selects the painted I-beam over the page and the default arrow off the page.
    let shown = h.state().canvas.shown.pages.clone();
    assert!(shown.len() > 1, "two pages shown");
    let (p0, p1) = (&shown[0], &shown[1]);
    assert!(p1.rect.min.y > p0.rect.max.y, "pages are stacked vertically with a gap between them");
    assert_eq!(cursor_at(&mut h, p0.rect.center()), Some(Cursor::Painted(PaintedCursor::IBeam)), "on the dark page");

    let gap = egui::pos2(p0.rect.center().x, (p0.rect.max.y + p1.rect.min.y) / 2.0);
    assert!(!shown.iter().any(|p| p.rect.contains(gap)), "gap point lies outside every page rect");
    assert_eq!(cursor_at(&mut h, gap), Some(Cursor::System(BehaviorCursorIcon::Default)), "between the pages");

    let off_left = egui::pos2(p0.rect.min.x - 20.0, p0.rect.center().y);
    assert_eq!(cursor_at(&mut h, off_left), Some(Cursor::System(BehaviorCursorIcon::Default)), "off the page edge");

    // With Hide White Space on, page rects overlap across the cut margins (eliminating the
    // inter-page rect gap, leaving only a thin seam between visible bands). Hovering page 1's
    // text band or the hairline seam keeps the painted I-beam, while hovering off the page edge
    // falls back to the default arrow.
    assert!(h.state_mut().run("view.hideWhiteSpace", json!({"value": true})).is_ok());
    h.app_frame();
    let layout = h.state_mut().session.layout();
    let shown = h.state().canvas.shown.pages.clone();
    assert!(shown.len() > 1, "two pages shown with Hide White Space");
    let (p0, p1) = (&shown[0], &shown[1]);
    assert!(p1.rect.min.y < p0.rect.max.y, "Hide White Space collapses the inter-page rect gap");
    let band0_bottom = p0.rect.min.y + p0.band.1;
    let band1_top = p1.rect.min.y + p1.band.0;
    assert!(band1_top > band0_bottom, "visible page bands meet across a hairline seam");
    let seam = egui::pos2(p0.rect.center().x, (band0_bottom + band1_top) / 2.0);
    assert!(p0.rect.contains(seam) && p1.rect.contains(seam), "seam lies inside overlapping page rects");
    let body0 = layout.pages[0].body;
    let on_body = p0.to_screen(craft::behavior::kurbo::Point::new(f64::from(body0.x + body0.w / 2.0), f64::from(body0.bottom() - 20.0)));
    assert_eq!(cursor_at(&mut h, on_body), Some(Cursor::Painted(PaintedCursor::IBeam)), "on page 1's text area");
    assert_eq!(cursor_at(&mut h, seam), Some(Cursor::Painted(PaintedCursor::IBeam)), "on the hairline seam between cut margins");
    let off_page = egui::pos2(p0.rect.min.x - 20.0, p0.rect.center().y);
    assert_eq!(cursor_at(&mut h, off_page), Some(Cursor::System(BehaviorCursorIcon::Default)), "off the page edge with Hide White Space");
}

#[test]
fn text_cursor_by_shell_uses_painted_ibeam_only_on_native_windows() {
    use craft::behavior::cursor::{Cursor, CursorIcon as BehaviorCursorIcon, PaintedCursor};
    use craft::host::target::{Os, Runtime, ShellInfo};

    assert_eq!(super::input::text_cursor(&ShellInfo::default().os(Os::Windows).runtime(Runtime::Native)), Cursor::Painted(PaintedCursor::IBeam));
    assert_eq!(super::input::text_cursor(&ShellInfo::default().os(Os::Linux).runtime(Runtime::Native)), Cursor::System(BehaviorCursorIcon::Text));
    assert_eq!(super::input::text_cursor(&ShellInfo::default().os(Os::Windows).runtime(Runtime::Web)), Cursor::System(BehaviorCursorIcon::Text));
}

/// #7802: on native Windows the system crosshair is a monochrome XOR cursor that turns white over a
/// white page, so every Draw tool that draws or erases on the page shows a painted pointer there.
#[test]
fn draw_tools_show_a_painted_pointer_over_the_page_on_windows() {
    use craft::behavior::cursor::Cursor;
    use craft::host::target::{Os, Runtime, ShellInfo};
    use craft::ui::InstallSpec;
    use std::sync::Arc;

    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Page one")), Default::default());
    app.run("view.commentsPane", json!({"value": false})).unwrap();
    let mut h = crate::test_harness::builder_with(move || {
        InstallSpec::new(ShellInfo::default().os(Os::Windows).runtime(Runtime::Native), Arc::new(craft::ui::testing::windows::NoWindows))
    })
    .with_size(egui::vec2(800.0, 1000.0))
    .with_step_dt(1.0 / 60.0)
    .build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.app_frame();
    let on_page = h.state().canvas.shown.pages[0].rect.center();

    for tool in ["draw.pen", "draw.pencil", "draw.highlighter", "draw.eraser", "draw.lasso"] {
        h.state_mut().run(tool, json!({})).unwrap();
        h.app_frame();
        h.event(egui::Event::PointerMoved(on_page));
        h.app_frame();
        let cursor = craft::ui::runtime::cursor::current(&h.ctx);
        assert!(matches!(cursor, Some(Cursor::Painted(_))), "{tool} over the page shows {cursor:?}, not a painted pointer");
    }
}

/// #1455 (web): a browser can deliver a quick click, or a short drag, in one frame after a slow
/// frame. With the Format Painter armed, the press and the release arriving together still paint
/// the target and use the painter up. (Press and release in separate frames are covered by
/// `format_painter_single_click_formats_the_target_word_and_finishes` and
/// `format_painter_double_click_drag_and_copy_paste_preserve_target_scope`.)
#[test]
fn format_painter_click_or_drag_delivered_in_one_frame_paints_the_target() {
    use egui::{Event, PointerButton};
    for drag in [false, true] {
        let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        a.run("text.insert", json!({"text": "ORIGEM formatada e DESTINO comum"})).unwrap();
        a.run("view.commentsPane", json!({"value": false})).unwrap();
        a.run("select.text", json!({"text": "ORIGEM"})).unwrap();
        a.run("format.bold", json!({})).unwrap();
        a.run("edit.formatPainter", json!({})).unwrap();
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            a,
        );
        for _ in 0..6 {
            h.app_frame();
        }
        let start = "ORIGEM formatada e ".len();
        let c0 = h.state_mut().session.layout().caret(&Pos::body(0, start + 1)).expect("caret");
        let at = page_to_screen(h.state_mut(), c0.page, c0.x, c0.top + c0.height / 2.0).expect("on screen");
        let c1 = h.state_mut().session.layout().caret(&Pos::body(0, start + 6)).expect("caret");
        let end = page_to_screen(h.state_mut(), c1.page, c1.x, c1.top + c1.height / 2.0).expect("on screen");
        let (from, to) =
            if drag { (page_to_screen(h.state_mut(), c0.page, c0.x - 8.0, c0.top + c0.height / 2.0).expect("on screen"), end) } else { (at, at) };
        h.event(Event::PointerMoved(from));
        h.app_frame();
        // Press, (move,) release: all delivered in a single raw-input frame.
        {
            let events = &mut h.input_mut().events;
            events.push(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Default::default() });
            if drag {
                events.push(Event::PointerMoved(to));
            }
            events.push(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Default::default() });
        }
        for _ in 0..4 {
            h.app_frame();
        }
        let s = &h.state().session;
        let para = s.doc.para_at(&Pos::body(0, 0)).expect("paragraph");
        assert_eq!(para.props_of_char(start + 2).bold, Some(true), "drag={drag}: the target is painted");
        assert_ne!(para.props_of_char(start - 2).bold, Some(true), "drag={drag}: text before the target is not painted");
        assert!(s.painter.is_none(), "drag={drag}: the painter is used up");
    }
}
