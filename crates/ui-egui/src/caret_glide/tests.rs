use egui::{pos2, vec2};
use serde_json::json;

use super::*;

const DT: f64 = 1.0 / 60.0;

fn bar(x: f32, y: f32) -> Bar {
    [pos2(x, y), pos2(x, y + 16.0)]
}

/// A caret driven frame by frame, with the bookkeeping a canvas would do.
struct Rig {
    glide: CaretGlide,
    f: Frame,
    /// When the blink was last restarted.
    restarted: f64,
}

impl Rig {
    fn new(at: Bar) -> Self {
        let f = Frame {
            target: at,
            cause: 1,
            view: 1,
            shown: true,
            viewport: Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 800.0)),
            now: 100.0,
            frame_nr: 10,
            keys: false,
            pointer: false,
            since_blink: 0.0,
        };
        let mut rig = Rig { glide: CaretGlide::with_secs(GLIDE_SECS), f, restarted: 100.0 };
        assert_eq!(rig.glide.frame(rig.f), Look { bar: at, opacity: 1.0, moving: false }, "the first frame draws the caret in place");
        rig
    }

    /// The next frame, `dt` seconds later. Input lasts one frame.
    fn step(&mut self, dt: f64) -> Look {
        self.f.now += dt;
        self.f.frame_nr += 1;
        self.f.since_blink = self.f.now - self.restarted;
        let look = self.glide.frame(self.f);
        self.f.keys = false;
        self.f.pointer = false;
        look
    }

    /// A navigation key (arrow, Home) moves the caret: the command restarts the blink.
    fn key_to(&mut self, to: Bar) {
        self.f.target = to;
        self.f.cause += 1;
        self.f.keys = true;
        self.restarted = self.f.now + DT;
    }

    /// A script or the control channel moves the caret.
    fn script_to(&mut self, to: Bar) {
        self.f.target = to;
        self.f.cause += 1;
        self.restarted = self.f.now + DT;
    }

    /// A click moves the caret. The canvas handles the mouse at the end of its frame, so the
    /// button is seen a frame before the caret moves.
    fn click_to(&mut self, to: Bar) {
        self.f.pointer = true;
        self.step(DT);
        self.f.target = to;
        self.f.cause += 1;
        self.restarted = self.f.now + DT;
    }

    /// Let `secs` pass at rest.
    fn rest(&mut self, secs: f64) -> Look {
        let mut look = self.step(DT);
        for _ in 1..(secs / DT).round() as usize {
            look = self.step(DT);
        }
        look
    }
}

/// The curve is Word's: these are the caret's measured places, frame by frame at 144 Hz, as
/// fractions of the way (the same for moves of 6 px and of 372 px).
#[test]
fn the_glide_follows_words_measured_curve() {
    let measured = [0.369, 0.529, 0.640, 0.724, 0.790, 0.843, 0.885, 0.918, 0.945, 0.965, 0.980, 0.991, 0.997, 1.0];
    for (k, want) in measured.iter().enumerate() {
        let s = (k + 1) as f32 * (1.0 / 144.0) / GLIDE_SECS as f32;
        assert!((ease(s) - want).abs() < 0.004, "frame {}: {} vs measured {want}", k + 1, ease(s));
    }
    assert_eq!((ease(0.0), ease(1.0)), (0.0, 1.0));
    assert!(ease(0.5) > 0.88, "nine tenths of the way in half the time");
    assert_eq!((ease(-3.0), ease(7.0), ease(f32::NAN)), (0.0, 1.0, 1.0));
    let mut last = 0.0;
    for i in 0..=1000 {
        let p = ease(i as f32 / 1000.0);
        assert!(p >= last && p <= 1.0, "never backwards, never past the end");
        last = p;
    }
}

/// Word: a second key before the caret arrives makes it snap to where it was heading and set
/// off from there (held arrow keys).
#[test]
fn a_new_key_move_sets_off_from_where_the_caret_was_heading() {
    let mut r = Rig::new(bar(0.0, 0.0));
    r.key_to(bar(100.0, 0.0));
    r.step(DT);
    let mid = r.step(DT * 2.0).bar;
    assert!(mid[0].x > 0.0 && mid[0].x < 100.0);
    r.key_to(bar(110.0, 0.0));
    assert_eq!(r.step(DT).bar, bar(100.0, 0.0), "it snaps to the first move's end");
    let next = r.step(DT).bar;
    assert!(next[0].x > 100.0 && next[0].x < 110.0);
    r.rest(0.2);
    assert_eq!(r.glide.drawn(), Some(bar(110.0, 0.0)));
    assert!(!r.glide.is_gliding());
    // Something else changed the document but left the caret alone: nothing to do.
    r.f.cause += 1;
    r.f.keys = true;
    assert_eq!(r.step(DT).bar, bar(110.0, 0.0));
    assert!(!r.glide.is_gliding());
    // The canvas reads its keys at the end of a frame: the move shows up one frame after the
    // key, and still glides. Two frames after, it is somebody else's move.
    r.rest(0.2);
    r.f.keys = true;
    r.step(DT);
    r.f.target = bar(160.0, 0.0);
    r.f.cause += 1;
    assert_eq!(r.step(DT).bar, bar(110.0, 0.0));
    assert!(r.glide.is_gliding());
    r.rest(0.2);
    r.f.keys = true;
    r.step(DT);
    r.step(DT);
    r.f.target = bar(210.0, 0.0);
    r.f.cause += 1;
    assert_eq!(r.step(DT).bar, bar(210.0, 0.0));
    assert!(!r.glide.is_gliding());
}

/// A click glides like a key; a script's move does not.
#[test]
fn clicks_glide_and_scripts_do_not() {
    let mut r = Rig::new(bar(100.0, 100.0));
    r.click_to(bar(400.0, 300.0));
    let look = r.step(DT);
    assert!(r.glide.is_gliding(), "a click glides to its place");
    assert_ne!(look.bar, bar(400.0, 300.0));
    assert_eq!(look.opacity, 1.0, "a lit caret stays lit");
    r.rest(0.2);
    assert!(!r.glide.is_gliding());
    assert_eq!(r.step(DT).bar, bar(400.0, 300.0));
    r.script_to(bar(50.0, 50.0));
    assert_eq!(r.step(DT), Look { bar: bar(50.0, 50.0), opacity: 1.0, moving: false });
    // A script's move during a glide ends the glide.
    r.key_to(bar(250.0, 50.0));
    r.step(DT);
    r.step(DT);
    assert!(r.glide.is_gliding());
    r.script_to(bar(20.0, 20.0));
    assert_eq!(r.step(DT), Look { bar: bar(20.0, 20.0), opacity: 1.0, moving: false });
    // A click during a glide starts a new glide.
    r.key_to(bar(250.0, 20.0));
    r.step(DT);
    r.click_to(bar(300.0, 300.0));
    r.step(DT);
    assert!(r.glide.is_gliding());
}

/// Word: the blink is a fade, and a move turns the caret on from however visible it was.
#[test]
fn the_blink_fades_and_a_move_turns_the_caret_on() {
    // On for 0.53 s, a 0.1 s fade out, off, a 0.1 s fade in.
    assert_eq!((blink(0.0, 0.1), blink(0.3, 0.1), blink(0.529, 0.1)), (1.0, 1.0, 1.0));
    assert!((blink(0.58, 0.1) - 0.5).abs() < 0.01);
    assert_eq!((blink(0.64, 0.1), blink(1.0, 0.1)), (0.0, 0.0));
    assert!((blink(1.06 + 0.025, 0.1) - 0.25).abs() < 0.01);
    assert_eq!(blink(1.3, 0.1), 1.0);
    assert!((blink(1.59 + 0.075, 0.1) - 0.25).abs() < 0.01);
    assert!(blink_fading(0.55, 0.1) && blink_fading(1.1, 0.1) && !blink_fading(0.3, 0.1) && !blink_fading(0.8, 0.1) && !blink_fading(0.05, 0.1));
    // With no fade it is the plain on-and-off blink.
    assert_eq!((blink(0.52, 0.0), blink(0.54, 0.0), blink(1.05, 0.0), blink(1.07, 0.0)), (1.0, 0.0, 0.0, 1.0));
    assert_eq!((blink(f64::NAN, 0.1), blink(-5.0, 0.1), blink(f64::INFINITY, 0.1)), (1.0, 1.0, 1.0));

    // At rest the caret fades out and back in.
    let mut r = Rig::new(bar(100.0, 100.0));
    assert_eq!(r.rest(0.4).opacity, 1.0);
    let fading = r.rest(0.18).opacity;
    assert!(fading > 0.2 && fading < 0.8, "half-way through the fade out: {fading}");
    assert_eq!(r.rest(0.2).opacity, 0.0);
    // A key while it is off: it fades in over the glide, evenly.
    r.key_to(bar(200.0, 100.0));
    let mut seen = vec![r.step(DT).opacity];
    while r.glide.is_gliding() {
        seen.push(r.step(DT).opacity);
    }
    assert_eq!((seen[0], seen[seen.len() - 1]), (0.0, 1.0));
    assert!(seen.windows(2).all(|w| w[1] >= w[0]) && seen[1] > 0.1 && seen[2] > seen[1], "{seen:?}");
    assert!((seen[3] - 0.5).abs() < 0.02, "half lit half-way: {seen:?}");
    assert_eq!(r.step(DT).opacity, 1.0);
    // A click while it is off fades in too, as it glides.
    r.rest(0.8);
    assert_eq!(r.glide.opacity(), 0.0);
    r.click_to(bar(300.0, 200.0));
    let look = r.step(DT);
    assert!(look.opacity < 0.2 && look.moving, "{look:?}");
    r.rest(0.05);
    assert!(r.glide.opacity() > 0.2, "fading in");
    assert_eq!(r.rest(0.2).opacity, 1.0);
    // A script's move while it is off: lit at once.
    r.rest(0.7);
    assert_eq!(r.glide.opacity(), 0.0);
    r.script_to(bar(10.0, 10.0));
    assert_eq!(r.step(DT), Look { bar: bar(10.0, 10.0), opacity: 1.0, moving: false });
    // A key while it is half faded: on from there.
    r.rest(0.56);
    let half = r.glide.opacity();
    assert!(half > 0.1 && half < 0.9, "{half}");
    r.key_to(bar(60.0, 10.0));
    assert!((r.step(DT).opacity - half).abs() < 1e-6);
    assert!(r.step(DT).opacity > half);
}

#[test]
fn view_changes_and_scrolling_never_glide() {
    // Zoom or a resized window: the caret stays glued to its text.
    let mut r = Rig::new(bar(100.0, 100.0));
    r.f.target = bar(180.0, 150.0);
    r.f.view += 1;
    assert_eq!(r.step(DT).bar, bar(180.0, 150.0));
    assert!(!r.glide.is_gliding());
    // …even when a key press in the same frame also moved the caret.
    r.key_to(bar(40.0, 40.0));
    r.f.view += 1;
    assert_eq!(r.step(DT).bar, bar(40.0, 40.0));
    assert!(!r.glide.is_gliding());
    r.rest(0.2);
    // The target shifting with nothing edited (pixel snapping while scrolling) is followed.
    r.f.target = bar(40.4, 40.0);
    assert_eq!(r.step(DT).bar, bar(40.4, 40.0));
    assert!(!r.glide.is_gliding());
    // The same shift under a glide moves the whole glide; it doesn't restart it.
    r.key_to(bar(140.0, 40.0));
    r.step(DT);
    let before = r.step(DT).bar;
    r.f.target = bar(140.0, 40.5);
    let after = r.step(DT).bar;
    assert!(after[0].x > before[0].x && (after[0].y - 40.5).abs() < 1e-3, "{after:?}");
    r.rest(0.2);
    assert_eq!(r.glide.drawn(), Some(bar(140.0, 40.5)));
    // A view change during a glide ends it.
    r.key_to(bar(340.0, 40.5));
    r.step(DT);
    r.step(DT);
    r.f.view += 1;
    assert_eq!(r.step(DT).bar, bar(340.0, 40.5));
    assert!(!r.glide.is_gliding());
}

#[test]
fn a_hidden_stale_or_off_screen_caret_appears_in_place() {
    // Hidden (a selection, or the canvas lost focus), then back somewhere else.
    let mut r = Rig::new(bar(100.0, 100.0));
    r.f.shown = false;
    r.key_to(bar(300.0, 100.0));
    assert_eq!(r.step(DT).opacity, 0.0);
    assert_eq!(r.glide.drawn(), None);
    r.f.shown = true;
    r.key_to(bar(500.0, 100.0));
    let look = r.step(DT);
    assert_eq!(look.bar, bar(500.0, 100.0));
    assert!(!r.glide.is_gliding() && look.moving, "it fades in where it is");
    r.rest(0.2);
    // The canvas skipped frames (Backstage open): no glide from the stale place.
    r.f.frame_nr += 30;
    r.key_to(bar(200.0, 100.0));
    assert_eq!(r.step(DT).bar, bar(200.0, 100.0));
    assert!(!r.glide.is_gliding());
    r.rest(0.2);
    // A jump to somewhere off screen (Ctrl+End), and back from there.
    r.key_to(bar(200.0, 5000.0));
    assert_eq!(r.step(DT).bar, bar(200.0, 5000.0));
    assert!(!r.glide.is_gliding());
    r.key_to(bar(200.0, 100.0));
    assert_eq!(r.step(DT).bar, bar(200.0, 100.0));
    assert!(!r.glide.is_gliding());
    r.rest(0.2);
    // Just past the edge (the next line while the view scrolls to it) still glides.
    r.key_to(bar(200.0, 810.0));
    r.step(DT);
    assert!(r.glide.is_gliding());
}

#[test]
fn junk_positions_and_clocks_never_glide_or_panic() {
    let mut r = Rig::new(bar(10.0, 10.0));
    let junk = [pos2(f32::NAN, f32::INFINITY), pos2(f32::NEG_INFINITY, 0.0)];
    r.key_to(junk);
    assert_eq!(r.step(DT).opacity, 0.0);
    assert!(!r.glide.is_gliding() && r.glide.drawn().is_none());
    r.key_to(bar(50.0, 10.0));
    assert_eq!(r.step(DT).bar, bar(50.0, 10.0), "back from junk: in place");
    r.rest(0.2);
    // The clock stops, jumps back or goes bad mid-glide.
    r.key_to(bar(150.0, 10.0));
    r.step(DT);
    assert!(is_finite(r.step(0.0).bar));
    assert_eq!(r.step(-50.0).bar, bar(150.0, 10.0));
    r.key_to(bar(250.0, 10.0));
    r.step(DT);
    assert_eq!(r.step(f64::NAN).opacity, 0.0, "a bad clock: nothing is drawn that frame");
    r.f.now = 200.0;
    r.key_to(bar(350.0, 10.0));
    r.step(DT);
    r.step(f64::INFINITY);
    // A blink clock gone bad leaves the caret lit.
    let mut r = Rig::new(bar(0.0, 0.0));
    r.restarted = f64::NAN;
    let look = r.step(DT);
    assert!(look.opacity == 1.0 && is_finite(look.bar));
    r.restarted = f64::INFINITY;
    assert_eq!(r.step(DT).opacity, 1.0);
    // Coordinates at the edge of f32.
    let mut r = Rig::new(bar(0.0, 0.0));
    r.f.viewport = Rect::EVERYTHING;
    r.key_to(bar(f32::MAX, 0.0));
    r.step(DT);
    for _ in 0..12 {
        let look = r.step(DT);
        assert!((0.0..=1.0).contains(&look.opacity));
    }
    r.glide.reset();
    assert!(r.glide.drawn().is_none() && !r.glide.is_gliding() && r.glide.opacity() == 0.0);
}

fn key(key: egui::Key) -> egui::Event {
    egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }
}

/// The whole path: a key in the real app glides the drawn caret across the canvas; a command
/// run by a script and a change of zoom don't.
#[test]
fn the_canvas_caret_glides_after_a_key() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Some text here"})).unwrap();
    // Animation effects off: the caret follows that switch.
    a.run("ui.animations", json!({"value": "off"})).unwrap();
    let drawn = |h: &egui_kittest::Harness<'static, WordApp>| h.state().canvas.glide.drawn();
    let gliding = |h: &egui_kittest::Harness<'static, WordApp>| h.state().canvas.glide.is_gliding();
    let mut h = crate::test_harness::builder().with_size(vec2(1440.0, 900.0)).with_step_dt(DT as f32).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    // kittest zeroes egui's animation time, and the framework runs no animation while it is zero (the motion mode in
    // `Env` drops to Off): give it the time a real window has, so the setting under test is the only thing off.
    h.ctx.all_styles_mut(|style| style.animation_time = egui::Style::default().animation_time);
    for _ in 0..3 {
        crate::test_harness::frames(&mut h, 1);
    }
    assert!(drawn(&h).is_none(), "no animations: the glide stands down");
    h.state_mut().run("ui.animations", json!({"value": "on"})).unwrap();
    // The caret shows and glides in the canvas that has the keyboard: the framework gives it to no canvas by itself,
    // as a click on the page does.
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    for _ in 0..8 {
        crate::test_harness::frames(&mut h, 1);
        if h.state().canvas.focused(&ctx) {
            break;
        }
    }
    assert!(h.state().canvas.focused(&ctx), "the canvas takes the focus it asked for");
    for _ in 0..30 {
        crate::test_harness::frames(&mut h, 1);
    }
    let near = |a: Bar, b: Bar| distance(a, b) < 0.01;
    let end = drawn(&h).expect("the focused canvas draws a caret");
    assert!(!gliding(&h));
    // Home: the caret glides to the start of the line.
    // (The canvas reads the key at the end of its frame; the caret sets off in the next.)
    h.event(key(egui::Key::Home));
    // The framework hands the app a key as a fired command at the head of a later pass, so the caret sets off a
    // frame or two after the key; the glide lasts several frames, so it is caught on its way.
    for _ in 0..8 {
        crate::test_harness::frames(&mut h, 1);
        if gliding(&h) {
            break;
        }
    }
    assert!(gliding(&h), "the caret sets off");
    // The frame it sets off in draws it where it set off from (no time has passed); as on main, it is caught in the
    // frame after, on its way.
    crate::test_harness::frames(&mut h, 1);
    assert!(gliding(&h), "the caret is on its way");
    let x = drawn(&h).unwrap()[0].x;
    for _ in 0..20 {
        crate::test_harness::frames(&mut h, 1);
    }
    let start = drawn(&h).unwrap();
    assert!(!gliding(&h), "and comes to rest");
    assert_eq!(h.state().session.sel.focus.off, 0, "Home moved the caret");
    assert!(start[0].x + 20.0 < end[0].x, "to the start of the line: {start:?} from {end:?}");
    assert!(x > start[0].x && x < end[0].x, "on the way it was drawn in between: {x}");
    // A command run by a script puts it there at once.
    h.state_mut().run("caret.docEnd", json!({})).unwrap();
    crate::test_harness::frames(&mut h, 1);
    assert!(!gliding(&h));
    assert!(near(drawn(&h).unwrap(), end), "back at the end of the text");
    // Zooming moves the caret on screen but doesn't glide it.
    h.state_mut().run("view.zoom", json!({"value": 150})).unwrap();
    for _ in 0..3 {
        crate::test_harness::frames(&mut h, 1);
        assert!(!gliding(&h));
    }
    assert!(!near(drawn(&h).unwrap(), end));
    // Turned off in Options: the caret jumps.
    h.state_mut().run("ui.caretAnimation", json!({"value": false})).unwrap();
    crate::test_harness::frames(&mut h, 1);
    assert!(drawn(&h).is_none(), "the animation stands down");
    h.event(key(egui::Key::Home));
    for _ in 0..3 {
        crate::test_harness::frames(&mut h, 1);
        assert!(!gliding(&h));
    }
    assert_eq!(h.state().session.sel.focus.off, 0, "Home still moved the caret");
    // And on again.
    h.state_mut().run("ui.caretAnimation", json!({"value": true})).unwrap();
    crate::test_harness::frames(&mut h, 1);
    assert!(drawn(&h).is_some());
}

/// Typing puts the caret in its new place in the frame that paints the character, at rest and
/// past where it stood: it never glides trailing the text just typed (a navigation key still
/// glides, as `the_canvas_caret_glides_after_a_key` shows).
#[test]
fn typing_puts_the_caret_in_its_new_place_at_once() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Some text here"})).unwrap();
    // Animation effects off while the harness starts, as in the test above, so the caret is at
    // rest before typing: the glide (or its absence) is the typing's alone.
    a.run("ui.animations", json!({"value": "off"})).unwrap();
    let drawn = |h: &egui_kittest::Harness<'static, WordApp>| h.state().canvas.glide.drawn();
    let gliding = |h: &egui_kittest::Harness<'static, WordApp>| h.state().canvas.glide.is_gliding();
    let mut h = crate::test_harness::builder().with_size(vec2(1440.0, 900.0)).with_step_dt(DT as f32).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    // kittest zeroes egui's animation time, and the framework runs no animation while it is zero (the motion mode in
    // `Env` drops to Off): give it the time a real window has, so the setting under test is the only thing off.
    h.ctx.all_styles_mut(|style| style.animation_time = egui::Style::default().animation_time);
    for _ in 0..3 {
        crate::test_harness::frames(&mut h, 1);
    }
    h.state_mut().run("ui.animations", json!({"value": "on"})).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    for _ in 0..8 {
        crate::test_harness::frames(&mut h, 1);
        if h.state().canvas.focused(&ctx) {
            break;
        }
    }
    assert!(h.state().canvas.focused(&ctx), "the canvas takes the focus it asked for");
    for _ in 0..30 {
        crate::test_harness::frames(&mut h, 1);
    }
    let near = |a: Bar, b: Bar| distance(a, b) < 0.01;
    let end = drawn(&h).expect("the focused canvas draws a caret");
    assert!(!gliding(&h), "at rest before typing");
    h.event(egui::Event::Text("x".into()));
    crate::test_harness::frames(&mut h, 1);
    assert!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).ends_with('x'), "the character was typed");
    assert!(!gliding(&h), "typing does not set the caret gliding");
    let typed = drawn(&h).expect("the caret is drawn in the typing frame");
    assert!(typed[0].x > end[0].x, "already past where it stood: {typed:?} from {end:?}");
    for _ in 0..20 {
        crate::test_harness::frames(&mut h, 1);
    }
    let settled = drawn(&h).expect("the caret is still drawn");
    assert!(!gliding(&h) && near(typed, settled), "where it was drawn in the typing frame is where it settles: {typed:?} vs {settled:?}");
}
