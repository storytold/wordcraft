//! Page Up and Page Down when the view is not where the caret is (#11755). Each test lays out some fifteen pages, so that
//! the view can leave the caret by several windows, and takes longer than a tenth of a second for it.

use super::*;
use egui::{Event, Key, Modifiers, Vec2};

/// Room for one page across.
const ONE_PAGE: Vec2 = vec2(1440.0, 900.0);
/// Room for two pages side by side.
const TWO_PAGES: Vec2 = vec2(1920.0, 1040.0);

/// Text for `text.insert`, some fifteen pages of it for `n` = 1000.
fn words(n: usize) -> serde_json::Value {
    json!({"text": "plain words that fill the lines of many pages ".repeat(n)})
}

/// A window of `size` in the view `layout` over some fifteen pages of text.
fn window(size: Vec2, layout: &str) -> H {
    window_over(size, &[("text.insert", words(1000)), (layout, json!({}))])
}

/// A window of `size` over the document that `commands` make.
fn window_over(size: Vec2, commands: &[(&str, serde_json::Value)]) -> H {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    for (id, params) in commands {
        a.run(id, params.clone()).unwrap();
    }
    a.ui.animations = crate::theme::Animations::Off;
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

fn view(h: &H) -> Rect {
    h.state().canvas.view_rect().expect("the canvas laid out")
}

/// Puts the caret `y` points down page `page`, and the view with it.
fn put_caret(h: &mut H, page: usize, y: f32) {
    h.state_mut().run("caret.set", json!({"page": page, "x": 300, "y": y})).unwrap();
    steps(h, 2);
}

/// The caret's place on its page.
fn caret(h: &mut H) -> wordcraft_layout::hit::Caret {
    let session = &mut h.state_mut().session;
    session.layout().caret_on(&session.sel.focus, session.page_hint).expect("the caret is laid out")
}

/// How far below the window's top edge the caret's line starts.
fn caret_y(h: &mut H) -> f32 {
    caret_screen(h.state_mut()).expect("the caret's page is on screen").0.y - view(h).min.y
}

fn caret_in_window(h: &mut H) -> bool {
    let window = view(h);
    caret_screen(h.state_mut()).is_some_and(|(at, height)| at.y >= window.min.y && at.y + height <= window.max.y)
}

/// Turns the mouse wheel so that the view moves `by` screen points down the pages. The caret stays where it is.
fn wheel(h: &mut H, by: f32) {
    h.event(Event::PointerMoved(view(h).center()));
    h.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: vec2(0.0, -by / crate::scroll::NOTCH_PX),
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::NONE,
        source: egui::MouseWheelSource::Wheel,
    });
    h.app_frame();
}

/// Leaves the caret at the document's start, with the middle of the window `y` screen points below the top of page `page`.
fn leave_the_caret(h: &mut H, page: usize, y: f32) {
    h.state_mut().run("caret.docStart", json!({})).unwrap();
    steps(h, 2);
    let by = h.state().canvas.laid_page_rects()[page].min.y + y - view(h).center().y;
    wheel(h, by);
}

/// A press and a release of `key`, to come in one frame.
fn tap(key: Key) -> [Event; 2] {
    [true, false].map(|pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE })
}

/// Presses `key` and returns how far that moves the view down the pages.
fn press(h: &mut H, modifiers: Modifiers, key: Key) -> f64 {
    let from = h.state().canvas.view.offset.1;
    h.key_press_modifiers(modifiers, key);
    steps(h, 2);
    h.state().canvas.view.offset.1 - from
}

/// How far a page key moves the view while the caret is in the window. With pages side by side a press can go to the page
/// beside, which moves nothing: the farthest of four counts.
fn usual_step(h: &mut H) -> f64 {
    h.state_mut().run("caret.docStart", json!({})).unwrap();
    steps(h, 2);
    (0..4).map(|_| press(h, Modifiers::NONE, Key::PageDown)).fold(0.0, f64::max)
}

/// The view has left the caret: `key` moves the view on from where it is, by no more than `farthest`, as a rule the usual
/// step, and the caret comes along, as far from the page's side as it was.
fn goes_on_from_the_window(h: &mut H, what: &str, key: Key, farthest: f64) {
    assert!(!caret_in_window(h), "{what}: the view has left the caret");
    let across = caret(h).x;
    let moved = press(h, Modifiers::NONE, key) * if key == Key::PageDown { 1.0 } else { -1.0 };
    assert!(moved > 0.0 && moved <= farthest + 1.0, "{what}, {key:?}: the first press moves the view by {moved}, not by up to {farthest}");
    assert!(caret_in_window(h) && (caret(h).x - across).abs() < 10.0, "{what}, {key:?}: the caret comes along");
}

/// #11755: the press used to go to the page after or before the one the caret was left on.
#[test]
fn the_first_page_key_goes_on_from_the_text_in_the_window() {
    let mut h = window(ONE_PAGE, "view.printLayout");
    let step = usual_step(&mut h);
    let height = view(&h).height();
    let page_y = |h: &H, page: usize| h.state().canvas.laid_page_rects()[page].min.y - view(h).min.y;
    let places: [(&str, &dyn Fn(&mut H) -> f32); 4] = [
        ("just past the caret", &|h| caret_y(h) + 40.0),
        ("just before the caret", &|h| caret_y(h) - height - 10.0),
        ("the end of a page at the window's top", &|h| page_y(h, 10) - 50.0),
        ("the start of a page at the window's bottom", &|h| page_y(h, 10) + 40.0 - height),
    ];
    for (what, by) in places {
        for key in [Key::PageDown, Key::PageUp] {
            put_caret(&mut h, 6, 300.0);
            let by = by(&mut h);
            wheel(&mut h, by);
            goes_on_from_the_window(&mut h, what, key, step);
        }
    }

    // A block made with the mouse is not in column mode: the key ends it, as it ends any selection.
    put_caret(&mut h, 1, 300.0);
    h.state_mut().run("select.column", json!({"from": {"page": 1, "x": 120, "y": 300}, "to": {"page": 1, "x": 300, "y": 380}})).unwrap();
    wheel(&mut h, 5000.0);
    goes_on_from_the_window(&mut h, "a block made with the mouse", Key::PageDown, step);
    assert!(h.state().session.column_segments().is_none() && h.state().session.sel.is_collapsed(), "the key ends the block");
}

/// The caret can't stand on a page without text, which a section that starts on an odd page can leave before it, nor on a
/// repeated table heading, which for the caret is the one on the table's first page. With either in the middle of the window
/// the press goes on from the text beside it.
#[test]
fn the_first_page_key_goes_on_from_beside_an_empty_page_or_a_repeated_heading() {
    let commands = [
        ("text.insert", words(320)),
        ("layout.break", json!({"kind": "oddPage"})),
        ("text.insert", words(100)),
        ("text.newParagraph", json!({})),
        ("insert.table", json!({"rows": 250, "cols": 1})),
        ("table.properties", json!({"headerRow": true})),
    ];
    let mut h = window_over(ONE_PAGE, &commands);
    let step = usual_step(&mut h);
    let layout = h.state_mut().session.layout();
    let empty = layout.pages.iter().position(|page| page.items.is_empty()).expect("an empty page before the second section");
    let headed = |page: &wordcraft_layout::Page| page.items.iter().any(|item| matches!(item, wordcraft_layout::Placed::Cell { row: 0, .. }));
    let heading = layout.pages.iter().rposition(headed).expect("a table over several pages") - 1;
    // At the middle of the empty page no text is in the window, and the press passes that page too. In the margin above the
    // heading the heading is the nearest text.
    for (what, page, y, farthest) in [("an empty page", empty, 528.0, 2.0 * step), ("a repeated heading", heading, 60.0, step)] {
        for key in [Key::PageDown, Key::PageUp] {
            leave_the_caret(&mut h, page, y);
            goes_on_from_the_window(&mut h, what, key, farthest);
        }
    }
}

/// With an empty page in the middle of the window Page Down starts from the first text that follows and Page Up from the last
/// text before it, whatever heights the pages have: here the empty page is a portrait page, and landscape pages come after it.
#[test]
fn the_first_page_key_starts_from_the_text_next_to_an_empty_page() {
    let commands = [
        ("text.insert", words(180)),
        ("layout.break", json!({"kind": "oddPage"})),
        ("layout.orientation", json!({"value": "landscape"})),
        ("text.insert", words(200)),
    ];
    let mut h = window_over(ONE_PAGE, &commands);
    let layout = h.state_mut().session.layout();
    assert!(layout.pages[3].items.is_empty() && layout.pages[4].h < layout.pages[3].h, "three pages, an empty one, and shorter ones");
    let top_of = |line: Option<&wordcraft_layout::hit::LineHit>| line.expect("a line of text").top;
    let first = top_of(wordcraft_layout::hit::page_lines(&layout.pages[4], StoryRef::Body).first());
    let last = top_of(wordcraft_layout::hit::page_lines(&layout.pages[2], StoryRef::Body).last());
    let foot = h.state().canvas.laid_page_rects()[3].height() - 16.0;
    // The press goes a page on from there, to the same height.
    for (key, page, top) in [(Key::PageDown, 5, first), (Key::PageUp, 1, last)] {
        leave_the_caret(&mut h, 3, foot);
        press(&mut h, Modifiers::NONE, key);
        let at = caret(&mut h);
        assert!(at.page == page && (at.top - top).abs() < at.height, "{key:?}: to page {} at {}, not to page {page} at {top}", at.page, at.top);
    }
}

/// A table of 60 rows, 60 points high, after some text. The cells of the first column from row `from` on have turned text.
fn turned_table(cols: u32, from: u32, properties: serde_json::Value) -> Vec<(&'static str, serde_json::Value)> {
    let cell = |row: u32| Pos { story: StoryRef::Body, path: wordcraft_doc::Path(vec![1, row, 0, 0]), off: 0 };
    vec![
        ("text.insert", words(50)),
        ("text.newParagraph", json!({})),
        ("insert.table", json!({"rows": 60, "cols": cols})),
        ("table.properties", properties),
        ("table.selectTable", json!({})),
        ("table.rowHeight", json!({"height": 60})),
        ("select.range", json!({"anchor": cell(from), "focus": cell(59)})),
        ("layout.textDirection", json!({"value": "down"})),
    ]
}

/// A click takes upright text before turned text, however far away that is. The press goes on from the turned row in the middle
/// of the window all the same, and not from the text or the repeated heading above it, which are the only upright text here.
#[test]
fn the_first_page_key_goes_on_from_turned_text() {
    // The caret is left of the table.
    let mut h = window_over(ONE_PAGE, &turned_table(1, 1, json!({"headerRow": true, "indent": 72})));
    let layout = h.state_mut().session.layout();
    let upright = |page: usize| wordcraft_layout::hit::page_lines(&layout.pages[page], StoryRef::Body).len();
    assert!(upright(1) == 1 && upright(2) == 1 && upright(3) == 1, "the heading is the only upright line of a page");
    // Pixels down the page, and the page that the press comes to. First with the heading there, then twice with a turned row.
    let middles = [
        (2, 60.0, Key::PageDown, 3),
        (2, 60.0, Key::PageUp, 1),
        (2, 800.0, Key::PageDown, 3),
        (2, 800.0, Key::PageUp, 1),
        (0, 867.0, Key::PageDown, 1),
    ];
    for (page, y, key, to) in middles {
        leave_the_caret(&mut h, page, y);
        press(&mut h, Modifiers::NONE, key);
        let (at, middle) = (caret(&mut h), y * 0.75);
        assert!(
            at.page == to && (at.top - middle).abs() < 120.0,
            "{key:?} from {middle} on page {page}: page {} at {}, over two rows off",
            at.page,
            at.top
        );
    }
}

/// Left of a table a click finds the nearest upright text, and beside a row with a turned label that can be the repeated heading
/// above it. The press does not go to the heading, which is on the table's first page.
#[test]
fn the_first_page_key_stays_off_a_heading_that_is_nearer_than_the_row() {
    let mut h = window_over(ONE_PAGE, &turned_table(2, 1, json!({"headerRow": true, "indent": 72})));
    let layout = h.state_mut().session.layout();
    let row = wordcraft_layout::hit::page_lines(&layout.pages[2], StoryRef::Body)[2].top;
    let beside = layout.hit(2, 72.0, row + 1.0, StoryRef::Body).expect("text on the page");
    assert_eq!(layout.caret_on(&beside, 2).map(|at| at.page), Some(0), "a click beside the first row finds the heading");
    for (key, to) in [(Key::PageDown, 3), (Key::PageUp, 1)] {
        leave_the_caret(&mut h, 2, row / 0.75);
        press(&mut h, Modifiers::NONE, key);
        assert_eq!(caret(&mut h).page, to, "{key:?} with the first row of page 2 in the middle of the window");
    }
}

/// A turned label reaches down the whole row. With the middle of the window low in the row the press still goes on from the
/// upright text beside the label, where the caret was across the page.
#[test]
fn the_first_page_key_keeps_to_the_text_beside_turned_labels() {
    let mut h = window_over(ONE_PAGE, &turned_table(2, 0, json!({"indent": 0})));
    let step = usual_step(&mut h);
    let layout = h.state_mut().session.layout();
    let label = layout.pages[2].items.iter().filter_map(wordcraft_layout::Placed::turned_bounds).nth(4).expect("turned labels on page 2");
    for key in [Key::PageDown, Key::PageUp] {
        h.state_mut().run("caret.set", json!({"page": 0, "x": 312, "y": 80})).unwrap();
        steps(&mut h, 2);
        let by = h.state().canvas.laid_page_rects()[2].min.y + (label.y + label.h - 8.0) / 0.75 - view(&h).center().y;
        wheel(&mut h, by);
        goes_on_from_the_window(&mut h, "a row with a turned label", key, step);
    }
}

/// The same in Web Layout's one long page, with pages side by side, where the press leaves their row, and when a narrower
/// window has put the caret's page somewhere else.
#[test]
fn the_first_page_key_goes_on_from_the_window_in_other_layouts() {
    for (size, layout, page, y) in [(ONE_PAGE, "view.webLayout", 0, 1500.0), (TWO_PAGES, "view.printLayout", 6, 300.0)] {
        let mut h = window(size, layout);
        let step = usual_step(&mut h);
        for key in [Key::PageDown, Key::PageUp] {
            put_caret(&mut h, page, y);
            wheel(&mut h, 1200.0);
            goes_on_from_the_window(&mut h, layout, key, step);
        }
        if size == TWO_PAGES {
            h.set_size(ONE_PAGE);
            steps(&mut h, 2);
            goes_on_from_the_window(&mut h, "a narrower window", Key::PageUp, step);
        }
    }
}

/// Pages side by side can have different heights: here rows of a portrait and a landscape page, either of them first. At the
/// foot of such a row only the taller page is beside the middle of the window. The press leaves the row all the same.
#[test]
fn the_first_page_key_leaves_a_row_of_pages_of_different_heights() {
    let mut commands = vec![("view.zoom", json!({"value": 80}))];
    for page in 0..8 {
        if page > 0 {
            commands.push(("layout.break", json!({"kind": "nextPage"})));
        }
        let turned = page % 4 == 1 || page % 4 == 2;
        commands.push(("layout.orientation", json!({"value": if turned { "landscape" } else { "portrait" }})));
        commands.push(("text.insert", words(60)));
    }
    let mut h = window_over(TWO_PAGES, &commands);
    let step = usual_step(&mut h);
    for (key, taller) in [(Key::PageDown, 4), (Key::PageUp, 7)] {
        let foot = h.state().canvas.laid_page_rects()[taller].height() - 60.0;
        leave_the_caret(&mut h, taller, foot);
        goes_on_from_the_window(&mut h, "a row of pages of different heights", key, step);
    }
}

/// Shift, and a block selection in column mode, extend from the selection's own end, and Ctrl+Page Down (Find Next) goes on
/// from there, wherever the view is.
#[test]
fn page_keys_of_a_selection_step_from_its_end() {
    let mut h = window(ONE_PAGE, "view.printLayout");
    let cases = [("Shift", false, Modifiers::SHIFT), ("column mode", true, Modifiers::NONE), ("Ctrl", false, Modifiers::COMMAND)];
    for (what, block, modifiers) in cases {
        put_caret(&mut h, 1, 300.0);
        h.state_mut().run("select.column", json!({"on": block})).unwrap();
        let from = h.state().session.sel.focus.clone();
        wheel(&mut h, 8000.0);
        assert!(!caret_in_window(&mut h), "{what}: the view has left the caret");
        let middle = view(&h).center();
        let shown = pos_from_screen(h.state_mut(), middle).expect("text in the window");
        press(&mut h, modifiers, Key::PageDown);
        let session = &h.state().session;
        assert!(session.sel.focus < shown, "{what}: the step starts at the selection's end, not in the window");
        if modifiers != Modifiers::COMMAND {
            assert!(session.sel.anchor == from && session.sel.focus > from, "{what}: the selection has grown");
            assert_eq!(session.column_mode, block, "{what}: the block goes on");
        }
    }
}

/// Keys that arrive together count one by one: two presses in one frame or in two frames running move the view twice, and
/// text typed before a press goes where the caret was.
#[test]
fn page_keys_that_arrive_together_count_one_by_one() {
    let mut h = window(ONE_PAGE, "view.printLayout");
    let moved = [&[1][..], &[2], &[1, 1]].map(|frames| {
        put_caret(&mut h, 1, 300.0);
        wheel(&mut h, 5000.0);
        let from = h.state().canvas.view.offset.1;
        for presses in frames {
            for _ in 0..*presses {
                h.input_mut().events.extend(tap(Key::PageDown));
            }
            h.app_frame();
        }
        h.app_frame();
        h.state().canvas.view.offset.1 - from
    });
    let [once, in_one_frame, in_two_frames] = moved;
    assert!(once > 0.0 && in_one_frame > 1.5 * once && in_two_frames > 1.5 * once, "{once} {in_one_frame} {in_two_frames}");

    h.state_mut().run("caret.docStart", json!({})).unwrap();
    steps(&mut h, 2);
    wheel(&mut h, 5000.0);
    h.input_mut().events.push(Event::Text("New ".into()));
    h.input_mut().events.extend(tap(Key::PageDown));
    h.app_frame();
    assert!(h.state().session.doc.plain_text(StoryRef::Body).starts_with("New plain"), "typed at the caret, not in the window");
}

/// A caret that is in the window, or that a command has just moved so that the view follows it, is where the step starts.
#[test]
fn page_keys_start_at_the_caret_when_the_view_has_not_left_it() {
    let mut h = window(ONE_PAGE, "view.printLayout");
    put_caret(&mut h, 1, 100.0);
    let at = caret(&mut h);
    press(&mut h, Modifiers::NONE, Key::PageDown);
    press(&mut h, Modifiers::NONE, Key::PageUp);
    let back = caret(&mut h);
    assert_eq!((back.page, back.top), (at.page, at.top), "a page down and a page up are back at the caret's line");

    h.state_mut().run("caret.docEnd", json!({})).unwrap();
    let end = caret(&mut h).page;
    h.input_mut().events.extend(tap(Key::PageUp));
    h.app_frame();
    assert_eq!(caret(&mut h).page, end - 1, "the page before the end, not the one before the window's");
}

/// While KeyTips show or an equation is being edited the page keys are theirs, and a text box has no next page: the caret
/// stays where it is, wherever the view is.
#[test]
fn page_keys_of_keytips_text_boxes_and_equations_leave_the_caret() {
    let mut h = window(ONE_PAGE, "view.printLayout");
    put_caret(&mut h, 1, 300.0);
    wheel(&mut h, 5000.0);
    let at = h.state().session.sel.clone();
    h.key_press(Key::F10);
    steps(&mut h, 2);
    assert!(h.state().keytips_active, "F10 shows KeyTips");
    press(&mut h, Modifiers::NONE, Key::PageDown);
    assert_eq!(h.state().session.sel, at, "KeyTips take the key");
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    assert!(!h.state().keytips_active, "Escape puts them away");

    h.state_mut().run("caret.docStart", json!({})).unwrap();
    h.state_mut().run("insert.textBox", json!({"text": "a few lines in a narrow box ".repeat(4), "width": 170})).unwrap();
    h.state_mut().run("caret.docStart", json!({})).unwrap();
    steps(&mut h, 2);
    let at = h.state().session.sel.clone();
    assert_ne!(at.focus.story, StoryRef::Body, "the caret is at the start of the box's text");
    wheel(&mut h, 500.0);
    assert!(!caret_in_window(&mut h), "the box is above the window");
    press(&mut h, Modifiers::NONE, Key::PageDown);
    assert_eq!(h.state().session.sel, at, "the caret keeps its line in the box");

    h.state_mut().run("caret.set", json!({"pos": {"block": 0, "off": 0}})).unwrap();
    h.state_mut().run("caret.docEnd", json!({})).unwrap();
    h.state_mut().run("insert.equation", json!({"linear": "abc"})).unwrap();
    steps(&mut h, 2);
    wheel(&mut h, -5000.0);
    let at = h.state().session.sel.clone();
    press(&mut h, Modifiers::NONE, Key::PageUp);
    assert!(h.state().session.math.is_some() && h.state().session.sel == at, "the equation is still being edited");
}

/// A macro being recorded takes the key alone, so it steps from the caret wherever it is played.
#[test]
fn a_macro_records_the_page_key_alone_when_the_view_has_left_the_caret() {
    let mut h = window(ONE_PAGE, "view.printLayout");
    put_caret(&mut h, 1, 300.0);
    h.state_mut().run("tools.recordMacro", json!({"name": "Page"})).unwrap();
    wheel(&mut h, 5000.0);
    press(&mut h, Modifiers::NONE, Key::PageDown);
    let recorded = h.state().session.recording.as_ref().expect("still recording").1.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
    assert_eq!(recorded, ["caret.pageDown"]);
}
