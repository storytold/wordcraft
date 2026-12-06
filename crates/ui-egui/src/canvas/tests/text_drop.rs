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
    h.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: mods });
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
    press_drag(&mut h, from, to, egui::Modifiers::NONE, |h| {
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
