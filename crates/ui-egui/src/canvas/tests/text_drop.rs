//! #2449: dragging selected text with the mouse moves it, or copies it with the copy key held.

use super::*;
use crate::table_resize::tests::{H, steps};

fn harness(mut a: WordApp, size: egui::Vec2) -> H {
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    let mut h = crate::test_harness::builder().with_size(size).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    steps(&mut h, 6);
    h
}

/// The window on "The quick brown fox jumps" with "quick " selected.
fn window() -> H {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "The quick brown fox jumps"})).unwrap();
    a.run("select.range", json!({"anchor": Pos::body(0, 4), "focus": Pos::body(0, 10)})).unwrap();
    harness(a, egui::vec2(1440.0, 900.0))
}

/// The screen point just right of the text position at `off` in the first paragraph.
fn at_off(h: &mut H, off: usize) -> Pos2 {
    let c = h.state_mut().session.layout().caret(&Pos::body(0, off)).expect("caret");
    page_to_screen(h.state_mut(), c.page, c.x + 1.0, c.top + c.height / 2.0).expect("on screen")
}

/// Press at `from`, move to `to` in four steps (running `mid` there), release.
fn press_drag(h: &mut H, from: Pos2, to: Pos2, mods: egui::Modifiers, mid: impl FnOnce(&mut H)) {
    press_drag_release(h, from, to, to, mods, mid);
}

/// [`press_drag`], letting go at `release` (where `mid` left the pointer).
fn press_drag_release(h: &mut H, from: Pos2, to: Pos2, release: Pos2, mods: egui::Modifiers, mid: impl FnOnce(&mut H)) {
    use egui::{Event, PointerButton};
    h.event(Event::ModifiersChanged(mods));
    h.event(Event::PointerMoved(from));
    h.app_frame();
    h.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: mods });
    h.app_frame();
    for k in 1..=4 {
        h.event(Event::PointerMoved(from + (to - from) * (k as f32 / 4.0)));
        h.app_frame();
    }
    mid(h);
    h.event(Event::PointerButton { pos: release, button: PointerButton::Primary, pressed: false, modifiers: mods });
    steps(h, 3);
    h.event(Event::ModifiersChanged(egui::Modifiers::NONE));
    // Past the double-click time, so the next press starts a new run of clicks.
    steps(h, 40);
}

fn body(h: &H) -> String {
    h.state().session.doc.plain_text(StoryRef::Body)
}

fn selection(h: &H) -> (Pos, Pos) {
    h.state().session.sel.ordered()
}

fn cursor(h: &H) -> egui::CursorIcon {
    h.output().platform_output.cursor_icon
}

/// Selected text dragged with the mouse moves where it's dropped, a drop caret showing the place on
/// the way; the moved text stays selected and one undo puts it back.
#[test]
fn dragging_selected_text_moves_it() {
    let mut h = window();
    // Over the selection the pointer is the arrow, as in Word.
    let from = at_off(&mut h, 6);
    h.event(egui::Event::PointerMoved(from));
    steps(&mut h, 2);
    assert_eq!(cursor(&h), egui::CursorIcon::Default);
    let to = at_off(&mut h, 16);
    press_drag(&mut h, from, to, egui::Modifiers::NONE, |h| {
        let d = h.state().canvas.text_drop.as_ref().expect("the press held the text");
        assert!(d.started, "the move started a drag");
        assert_eq!(d.to.as_ref().map(|t| t.0.clone()), Some(Pos::body(0, 16)), "the drop caret is before fox");
        assert!(h.state().canvas.drag_selecting(), "the mini toolbar waits for the release");
        assert_eq!(cursor(h), egui::CursorIcon::Move);
    });
    assert_eq!(body(&h), "The brown quick fox jumps");
    assert_eq!(selection(&h), (Pos::body(0, 10), Pos::body(0, 16)), "the moved text is selected");
    assert!(h.state().canvas.text_drop.is_none());
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(body(&h), "The quick brown fox jumps");
}

/// With Ctrl (Option on a Mac) held the dragged text is copied.
#[test]
fn dragging_selected_text_with_the_copy_key_copies_it() {
    let mut h = window();
    let copy = if cfg!(target_os = "macos") { egui::Modifiers::ALT } else { egui::Modifiers::COMMAND };
    let (from, to) = (at_off(&mut h, 6), at_off(&mut h, 16));
    press_drag(&mut h, from, to, copy, |h| {
        assert_eq!(cursor(h), egui::CursorIcon::Copy);
    });
    assert_eq!(body(&h), "The quick brown quick fox jumps");
    assert_eq!(selection(&h), (Pos::body(0, 16), Pos::body(0, 22)));
}

/// Escape during the drag, or a drop back on the selection, leaves the text where it was; a click on
/// the selection without a drag puts the caret there.
#[test]
fn escape_or_a_click_leaves_selected_text_in_place() {
    let mut h = window();
    let (from, to) = (at_off(&mut h, 6), at_off(&mut h, 16));
    press_drag(&mut h, from, to, egui::Modifiers::NONE, |h| {
        h.key_press(egui::Key::Escape);
        steps(h, 2);
        assert!(h.state().canvas.text_drop.is_none(), "Escape dropped the drag");
    });
    assert_eq!(body(&h), "The quick brown fox jumps", "Escape: nothing moved");
    assert_eq!(selection(&h), (Pos::body(0, 4), Pos::body(0, 10)), "and the selection stays");
    // Dragged away and back onto the selection: nothing moves, the caret is put there.
    let back = at_off(&mut h, 8);
    press_drag_release(&mut h, from, to, back, egui::Modifiers::NONE, |h| {
        for _ in 0..4 {
            h.event(egui::Event::PointerMoved(back));
            h.app_frame();
        }
    });
    assert_eq!(body(&h), "The quick brown fox jumps");
    assert_eq!(selection(&h), (Pos::body(0, 8), Pos::body(0, 8)));
    // A click on the selection without moving: the caret goes there, as a click does.
    h.state_mut().run("select.range", json!({"anchor": Pos::body(0, 4), "focus": Pos::body(0, 10)})).unwrap();
    steps(&mut h, 3);
    press_drag(&mut h, from, from, egui::Modifiers::NONE, |_| {});
    assert_eq!(body(&h), "The quick brown fox jumps");
    assert_eq!(selection(&h), (Pos::body(0, 6), Pos::body(0, 6)));
}

/// A press outside the selection still drags out a new selection, and so does a press on it with
/// File › Options › Advanced › "Allow text to be dragged and dropped" off.
#[test]
fn a_press_off_the_selection_still_selects() {
    let mut h = window();
    let (from, to) = (at_off(&mut h, 11), at_off(&mut h, 15));
    press_drag(&mut h, from, to, egui::Modifiers::NONE, |h| {
        assert!(h.state().canvas.text_drop.is_none());
    });
    assert_eq!(body(&h), "The quick brown fox jumps");
    assert_eq!(selection(&h), (Pos::body(0, 11), Pos::body(0, 15)));
    h.state_mut().run("file.options", json!({"dragAndDrop": false})).unwrap();
    h.state_mut().run("select.range", json!({"anchor": Pos::body(0, 4), "focus": Pos::body(0, 10)})).unwrap();
    steps(&mut h, 3);
    let (from, to) = (at_off(&mut h, 6), at_off(&mut h, 16));
    h.event(egui::Event::PointerMoved(from));
    steps(&mut h, 2);
    assert_ne!(cursor(&h), egui::CursorIcon::Default, "the text pointer: nothing to pick up");
    press_drag(&mut h, from, to, egui::Modifiers::NONE, |_| {});
    assert_eq!(body(&h), "The quick brown fox jumps");
    assert_eq!(selection(&h), (Pos::body(0, 6), Pos::body(0, 16)));
}

/// On a Mac (the browser build on one included) Option is the copy key: the platform is the
/// window's, not the build's.
#[test]
fn option_copies_dragged_text_on_a_mac() {
    let mut h = window();
    craft::ui::testing::windows::set_os(&h.ctx, craft::host::target::Os::Mac);
    steps(&mut h, 2);
    let (from, to) = (at_off(&mut h, 6), at_off(&mut h, 16));
    press_drag(&mut h, from, to, egui::Modifiers::ALT, |h| {
        assert_eq!(cursor(h), egui::CursorIcon::Copy);
    });
    assert_eq!(body(&h), "The quick brown quick fox jumps");
}

/// The selection changed during the drag (Shift+arrow): the release moves nothing, since the text
/// that was picked up is no longer the selection.
#[test]
fn a_selection_changed_during_the_drag_is_not_moved() {
    let mut h = window();
    let (from, to) = (at_off(&mut h, 6), at_off(&mut h, 16));
    press_drag(&mut h, from, to, egui::Modifiers::NONE, |h| {
        h.state_mut().run("select.range", json!({"anchor": Pos::body(0, 4), "focus": Pos::body(0, 11)})).unwrap();
        h.app_frame();
    });
    assert_eq!(body(&h), "The quick brown fox jumps");
}

/// The selected text was replaced during the drag (by an agent, say) and the same ends selected
/// again: the release moves nothing, since what was picked up is gone.
#[test]
fn selected_text_replaced_during_the_drag_is_not_moved() {
    let mut h = window();
    let (from, to) = (at_off(&mut h, 6), at_off(&mut h, 16));
    press_drag(&mut h, from, to, egui::Modifiers::NONE, |h| {
        let s = &mut h.state_mut().session;
        s.run("text.insert", &json!({"text": "slow! "})).unwrap();
        s.run("select.range", &json!({"anchor": Pos::body(0, 4), "focus": Pos::body(0, 10)})).unwrap();
        h.app_frame();
    });
    assert_eq!(body(&h), "The slow! brown fox jumps");
}

/// An edit during the drag (by an agent, say) put other text under the drop caret, leaving the
/// selection as it was: the release, with no move since, drops nothing at the old place.
#[test]
fn text_is_not_dropped_where_the_drop_caret_no_longer_is() {
    let mut h = window();
    let (from, to) = (at_off(&mut h, 6), at_off(&mut h, 16));
    press_drag(&mut h, from, to, egui::Modifiers::NONE, |h| {
        let s = &mut h.state_mut().session;
        s.run("caret.set", &json!({"pos": Pos::body(0, 10)})).unwrap();
        s.run("text.insert", &json!({"text": "very "})).unwrap();
        s.run("select.range", &json!({"anchor": Pos::body(0, 4), "focus": Pos::body(0, 10)})).unwrap();
    });
    assert_eq!(body(&h), "The quick very brown fox jumps");
}

/// A copy of a table put in front of it during the drag (by an agent, say) takes the place the drop
/// caret marked in the original, and its paragraphs keep the change counters of the ones they copy:
/// the release, with no move since, drops nothing into the copy.
#[test]
fn text_is_not_dropped_into_a_copy_that_took_the_drop_carets_place() {
    let mut d = wordcraft_doc::Document::from_text("Intro\nAfter");
    d.insert_block(StoryRef::Body, &wordcraft_doc::Path::top(1), wordcraft_doc::Block::Table(wordcraft_doc::Table::new(2, 2, 400.0))).unwrap();
    let mut s = wordcraft_engine::Session::new(d);
    let cell = |t: u32, off: usize| Pos { story: StoryRef::Body, path: wordcraft_doc::Path(vec![t, 0, 0, 0]), off };
    s.set_selection(wordcraft_engine::Selection::caret(cell(1, 0)));
    s.run("text.insert", &json!({"text": "cell"})).unwrap();
    s.run("select.range", &json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 5)})).unwrap();
    let mut h = harness(WordApp::new(s, Default::default()), egui::vec2(1440.0, 900.0));
    let from = at_off(&mut h, 2);
    let c = h.state_mut().session.layout().caret(&cell(1, 4)).expect("caret in the cell");
    let to = page_to_screen(h.state_mut(), c.page, c.x + 1.0, c.top + c.height / 2.0).expect("on screen");
    let mut after_copy = None;
    press_drag(&mut h, from, to, egui::Modifiers::NONE, |h| {
        assert!(
            h.state().canvas.text_drop.as_ref().is_some_and(|d| d.to.as_ref().is_some_and(|(at, _)| *at == cell(1, 4))),
            "the drop caret is in the cell"
        );
        let s = &mut h.state_mut().session;
        let table = s.doc.body[1].clone();
        s.doc.body.insert(1, table);
        s.touch();
        after_copy = Some(s.doc.clone());
    });
    assert!(h.state().session.doc == after_copy.unwrap(), "nothing landed in either table");
    assert_eq!(h.state().session.doc.plain_text(StoryRef::Body).matches("Intro").count(), 1);
}

/// In highlighter mode (#6461) a press on selected text selects anew and highlights it, as it does
/// anywhere else: the text isn't picked up, and the pointer over it stays the highlighter.
#[test]
fn highlighter_mode_does_not_pick_up_selected_text() {
    let mut h = window();
    h.state_mut().canvas.highlighter = Some("yellow".into());
    let (from, to) = (at_off(&mut h, 6), at_off(&mut h, 16));
    h.event(egui::Event::PointerMoved(from));
    steps(&mut h, 2);
    assert_eq!(cursor(&h), egui::CursorIcon::None, "the drawn highlighter, not the arrow");
    press_drag(&mut h, from, to, egui::Modifiers::NONE, |h| {
        assert!(h.state().canvas.text_drop.is_none(), "nothing is picked up");
    });
    assert_eq!(body(&h), "The quick brown fox jumps");
    assert_eq!(selection(&h), (Pos::body(0, 6), Pos::body(0, 16)), "a new selection");
    let p = h.state().session.doc.para_at(&Pos::body(0, 0)).unwrap();
    assert!(p.props_of_char(7).highlight.is_some(), "it is highlighted");
    assert!(p.props_of_char(4).highlight.is_none(), "what was selected before is not");
}

/// The window on a line whose word "picture" is selected over a Behind Text picture, the
/// picture's position and the offset of the line's text.
fn over_a_behind_text_picture() -> (H, Pos, usize) {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "The picture overlaps this line of text."})).unwrap();
    let img = image::RgbaImage::from_pixel(40, 20, image::Rgba([200, 30, 30, 255]));
    let png = wordcraft_geom::picture::encode_format(&image::DynamicImage::ImageRgba8(img), image::ImageFormat::Png).unwrap();
    a.run("insert.picture", json!({"data": wordcraft_engine::cmd::insert::base64_encode(&png), "width": 400})).unwrap();
    a.run("arrange.wrap", json!({"wrap": "behindText"})).unwrap();
    let pic = wordcraft_engine::cmd::objects::selected(&a.session).unwrap().0;
    let c = a.session.layout().caret(&Pos::body(0, 6)).expect("caret");
    a.run("arrange.bounds", json!({"page": c.page, "x": c.x - 30.0, "y": c.top - 5.0})).unwrap();
    let text_start = if pic.off == 0 { pic.off + wordcraft_doc::para::OBJ.len_utf8() } else { 0 };
    a.run("select.range", json!({"anchor": Pos::body(0, text_start + 4), "focus": Pos::body(0, text_start + 11)})).unwrap();
    let mut h = harness(a, egui::vec2(1440.0, 900.0));
    let r = h.state_mut().session.layout().object(&pic, 0).expect("the picture is laid out").rect;
    let p = h.state_mut().session.layout().caret(&Pos::body(0, text_start + 6)).unwrap();
    assert!(r.x < p.x && p.x < r.x + r.w && r.y < p.top && p.top < r.y + r.h, "the picture is under the press: {r:?}");
    (h, pic, text_start)
}

/// Selected text over a Behind Text picture: a click there without a drag still puts the caret
/// where it was pressed.
#[test]
fn a_click_on_selected_text_over_a_behind_text_picture_puts_the_caret() {
    let (mut h, _, text_start) = over_a_behind_text_picture();
    let from = at_off(&mut h, text_start + 6);
    press_drag(&mut h, from, from, egui::Modifiers::NONE, |_| {});
    assert_eq!(selection(&h), (Pos::body(0, text_start + 6), Pos::body(0, text_start + 6)), "the caret is where the click was");
}

/// A drag from there moves the selected text, not the picture under it; a drag from text that is
/// not selected still moves the picture.
#[test]
fn a_drag_of_selected_text_over_a_behind_text_picture_moves_the_text() {
    let (mut h, pic, text_start) = over_a_behind_text_picture();
    let place = |h: &mut H| h.state_mut().session.layout().object(&pic, 0).expect("the picture is laid out").rect;
    let (before, start) = (body(&h), place(&mut h));
    let (from, to) = (at_off(&mut h, text_start + 6), at_off(&mut h, text_start + 21));
    press_drag(&mut h, from, to, egui::Modifiers::NONE, |_| {});
    assert_eq!(body(&h), before.replace("picture overlaps ", " overlaps picture"), "the text moved");
    assert_eq!(place(&mut h), start, "the picture stayed");

    let (mut h, pic, text_start) = over_a_behind_text_picture();
    let (before, start) = (body(&h), h.state_mut().session.layout().object(&pic, 0).expect("the picture is laid out").rect);
    let from = at_off(&mut h, text_start + 14);
    press_drag(&mut h, from, from + egui::vec2(60.0, 90.0), egui::Modifiers::NONE, |_| {});
    assert_eq!(body(&h), before, "the text stayed");
    assert_ne!(h.state_mut().session.layout().object(&pic, 0).expect("the picture is laid out").rect, start, "the picture moved");
}

/// Text dragged out of a header text box lands in another header text box under the pointer
/// (header and footer objects are found apart from the body's).
#[test]
fn text_dragged_between_header_text_boxes_lands_in_the_other_box() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Body")), Default::default());
    a.run("insert.editHeader", json!({})).unwrap();
    let header = a.session.sel.focus.clone();
    let boxed = |a: &mut WordApp, text: &str, x: f32| {
        a.run("caret.set", json!({"pos": header})).unwrap();
        let id = a.run("insert.textBox", json!({"text": text})).unwrap()["story"].as_u64().unwrap() as u32;
        a.run("arrange.bounds", json!({"page": 0, "x": x, "y": 20, "width": 120, "height": 40})).unwrap();
        id
    };
    let (first, second) = (boxed(&mut a, "Alpha", 100.0), boxed(&mut a, "Beta", 320.0));
    let in_box = |id: u32, off: usize| Pos { story: StoryRef::Part(id), path: wordcraft_doc::Path::top(0), off };
    a.run("select.range", json!({"anchor": in_box(first, 0), "focus": in_box(first, 5)})).unwrap();
    let mut h = harness(a, egui::vec2(1440.0, 900.0));
    let screen = |h: &mut H, p: Pos| {
        let c = h.state_mut().session.layout().caret(&p).expect("caret");
        page_to_screen(h.state_mut(), c.page, c.x + 1.0, c.top + c.height / 2.0).expect("on screen")
    };
    let (from, to) = (screen(&mut h, in_box(first, 2)), screen(&mut h, in_box(second, 2)));
    press_drag(&mut h, from, to, egui::Modifiers::NONE, |h| {
        let d = h.state().canvas.text_drop.as_ref().expect("the press held the text");
        assert_eq!(d.to.as_ref().map(|t| t.0.story), Some(StoryRef::Part(second)), "the drop caret is in the other box");
    });
    assert_eq!(h.state().session.doc.plain_text(StoryRef::Part(second)), "BeAlphata");
}

/// In a document protected as read only every drop is refused, so a press on the selection drags
/// out a new selection, as a press elsewhere does.
#[test]
fn a_read_only_document_selects_instead_of_dragging() {
    let mut h = window();
    h.state_mut().run("review.restrict", json!({"mode": "readOnly"})).unwrap();
    h.state_mut().run("select.range", json!({"anchor": Pos::body(0, 4), "focus": Pos::body(0, 10)})).unwrap();
    steps(&mut h, 3);
    let (from, to) = (at_off(&mut h, 6), at_off(&mut h, 16));
    h.event(egui::Event::PointerMoved(from));
    steps(&mut h, 2);
    assert_ne!(cursor(&h), egui::CursorIcon::Default, "the text pointer: nothing to pick up");
    press_drag(&mut h, from, to, egui::Modifiers::NONE, |h| {
        assert!(h.state().canvas.text_drop.is_none());
    });
    assert_eq!(body(&h), "The quick brown fox jumps");
    assert_eq!(selection(&h), (Pos::body(0, 6), Pos::body(0, 16)), "a new selection");
}

/// A selection running from text into a table takes whole rows, and moving it would empty their
/// cells, so a press on it starts a new selection instead.
#[test]
fn a_selection_running_into_a_table_is_not_dragged() {
    let mut d = wordcraft_doc::Document::from_text("Intro\nAfter");
    d.insert_block(StoryRef::Body, &wordcraft_doc::Path::top(1), wordcraft_doc::Block::Table(wordcraft_doc::Table::new(2, 2, 400.0))).unwrap();
    let mut s = wordcraft_engine::Session::new(d);
    let cell = |r: u32, c: u32| Pos { story: StoryRef::Body, path: wordcraft_doc::Path(vec![1, r, c, 0]), off: 0 };
    for (r, c) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        s.set_selection(wordcraft_engine::Selection::caret(cell(r, c)));
        s.run("text.insert", &json!({"text": format!("r{r}c{c}")})).unwrap();
    }
    s.run("select.range", &json!({"anchor": Pos::body(0, 2), "focus": Pos { off: 1, ..cell(1, 1) }})).unwrap();
    let mut h = harness(WordApp::new(s, Default::default()), egui::vec2(1440.0, 900.0));
    let before = h.state().session.doc.clone();
    let (from, to) = (at_off(&mut h, 3), at_off(&mut h, 4));
    press_drag(&mut h, from, to, egui::Modifiers::NONE, |h| {
        assert!(h.state().canvas.text_drop.is_none());
    });
    assert!(h.state().session.doc == before, "the table is untouched");
    assert_eq!(selection(&h), (Pos::body(0, 3), Pos::body(0, 4)), "a new selection");
}

/// Let go over the ruler, the ribbon or outside the window, the text stays.
#[test]
fn a_release_off_the_page_area_leaves_the_text() {
    let mut h = window();
    let from = at_off(&mut h, 6);
    let view = h.state().canvas.shown.view;
    let above = egui::pos2(from.x, view.min.y - 30.0);
    press_drag(&mut h, from, above, egui::Modifiers::NONE, |h| {
        assert!(h.state().canvas.dragging_text());
    });
    assert_eq!(body(&h), "The quick brown fox jumps");
    assert_eq!(selection(&h), (Pos::body(0, 4), Pos::body(0, 10)));
}

/// Let go beside the page, in the grey around it, the text stays too, and no drop caret shows
/// there; back over the page it does again, and in the page's margin the drop still lands.
#[test]
fn a_release_beside_the_page_leaves_the_text() {
    let mut h = window();
    let (from, to) = (at_off(&mut h, 6), at_off(&mut h, 16));
    let page = page_to_screen(h.state_mut(), 0, 0.0, 0.0).expect("on screen");
    let view = h.state().canvas.shown.view;
    let grey = egui::pos2((view.min.x + page.x) / 2.0, to.y);
    assert!(view.contains(grey) && grey.x < page.x - 2.0, "there is grey beside the page");
    press_drag_release(&mut h, from, to, grey, egui::Modifiers::NONE, |h| {
        assert!(h.state().canvas.text_drop.as_ref().is_some_and(|d| d.to.is_some()), "a drop caret over the text");
        h.event(egui::Event::PointerMoved(grey));
        h.app_frame();
        assert!(h.state().canvas.text_drop.as_ref().is_some_and(|d| d.to.is_none()), "none beside the page");
    });
    assert_eq!(body(&h), "The quick brown fox jumps");
    assert_eq!(selection(&h), (Pos::body(0, 4), Pos::body(0, 10)));
    // The pointer let go there at once, with no move in between.
    press_drag_release(&mut h, from, to, grey, egui::Modifiers::NONE, |_| {});
    assert_eq!(body(&h), "The quick brown fox jumps");
    // Out and back, then dropped in the left margin: the start of the line.
    let margin = egui::pos2(page.x + 12.0, to.y);
    press_drag(&mut h, from, grey, egui::Modifiers::NONE, |h| {
        h.event(egui::Event::PointerMoved(margin));
        h.app_frame();
        assert!(h.state().canvas.text_drop.as_ref().is_some_and(|d| d.to.is_some()), "the drop caret is back");
        h.key_press(egui::Key::Escape);
        steps(h, 2);
    });
    press_drag(&mut h, from, margin, egui::Modifiers::NONE, |_| {});
    assert_eq!(body(&h), "quick The brown fox jumps");
}

/// Escape during a drag in Focus mode cancels the drag and stays in Focus.
#[test]
fn escape_in_focus_mode_cancels_the_drag() {
    let mut h = window();
    h.state_mut().run("view.focus", json!({"value": true})).unwrap();
    steps(&mut h, 6);
    let (from, to) = (at_off(&mut h, 6), at_off(&mut h, 16));
    press_drag(&mut h, from, to, egui::Modifiers::NONE, |h| {
        h.key_press(egui::Key::Escape);
        steps(h, 2);
    });
    assert!(h.state().session.view.focus_mode, "still in Focus");
    assert_eq!(body(&h), "The quick brown fox jumps");
    assert_eq!(selection(&h), (Pos::body(0, 4), Pos::body(0, 10)));
}

/// A double-click on the selection selects the word there, as anywhere else.
#[test]
fn a_double_click_on_the_selection_selects_a_word() {
    use egui::{Event, PointerButton};
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "The quick brown fox jumps"})).unwrap();
    a.run("select.range", json!({"anchor": Pos::body(0, 4), "focus": Pos::body(0, 16)})).unwrap();
    let mut h = harness(a, egui::vec2(1440.0, 900.0));
    let p = at_off(&mut h, 12);
    let button = |pressed: bool| Event::PointerButton { pos: p, button: PointerButton::Primary, pressed, modifiers: Default::default() };
    h.event(Event::PointerMoved(p));
    h.app_frame();
    for _ in 0..2 {
        h.event(button(true));
        h.app_frame();
        h.event(button(false));
        h.app_frame();
    }
    steps(&mut h, 3);
    assert_eq!(selection(&h), (Pos::body(0, 10), Pos::body(0, 16)), "brown and its space");
    assert_eq!(body(&h), "The quick brown fox jumps");
}

/// Text carrying a text box never shows the drop caret inside that box.
#[test]
fn the_drop_caret_stays_out_of_a_text_box_the_text_carries() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Before "})).unwrap();
    let id = a.run("insert.textBox", json!({"text": "Box"})).unwrap()["story"].as_u64().unwrap() as u32;
    let end = a.session.doc.end_of(StoryRef::Body);
    a.run("select.range", json!({"anchor": Pos::body(0, 0), "focus": end})).unwrap();
    let mut h = harness(a, egui::vec2(1440.0, 900.0));
    let b = h.state_mut().session.layout().text_box(id, 0).expect("the box is laid out");
    let inside = page_to_screen(h.state_mut(), b.page, b.rect.x + b.rect.w / 2.0, b.rect.y + b.rect.h / 2.0).expect("on screen");
    let from = at_off(&mut h, 2);
    press_drag(&mut h, from, inside, egui::Modifiers::NONE, |h| {
        let to = h.state().canvas.text_drop.as_ref().and_then(|d| d.to.clone()).expect("a drop point");
        assert_eq!(to.0.story, StoryRef::Body, "not in the box it carries");
        h.key_press(egui::Key::Escape);
        steps(h, 2);
    });
    assert_eq!(h.state().session.doc.plain_text(StoryRef::Part(id)), "Box");
}

/// Dragging selected text to the bottom of the view scrolls on, and the text lands further down the
/// document.
#[test]
fn dragging_selected_text_to_the_edge_scrolls() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    let para = "lorem ipsum dolor sit amet consectetur adipiscing elit sed do eiusmod tempor. ".repeat(4);
    a.run("text.insert", json!({"text": format!("Marker {}", vec![para.trim_end(); 40].join("\r"))})).unwrap();
    a.run("caret.docStart", json!({})).unwrap();
    a.run("select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 7)})).unwrap();
    let mut h = harness(a, egui::vec2(1280.0, 700.0));
    let from = at_off(&mut h, 3);
    let view = h.state().canvas.shown.view;
    let edge = egui::pos2(from.x, view.max.y - 2.0);
    let top_before = h.state().canvas.view.offset.1;
    press_drag(&mut h, from, edge, egui::Modifiers::NONE, |h| {
        for _ in 0..60 {
            h.event(egui::Event::PointerMoved(edge));
            h.app_frame();
        }
        assert!(h.state().canvas.view.offset.1 > top_before, "the view scrolled during the drag");
    });
    let first = h.state().session.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).map(|p| p.text.clone()).unwrap_or_default();
    assert!(!first.starts_with("Marker"), "the text left the first paragraph: {first:?}");
    let (a, _) = selection(&h);
    assert!(a.path.last() > 3, "it landed well down the document: {a:?}");
}
