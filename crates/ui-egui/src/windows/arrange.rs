//! View › Window across the app's windows (#322): Arrange All, View Side by Side and Synchronous
//! Scrolling. The engine's `view.*` window commands decide and record what to do
//! (`Session::windows`, as the drawn window sees it) and push a request; [`request`] carries it
//! out by placing the windows' viewports, and the pairing lives here. Without native windows (the
//! web app, embedded viewports) the commands are disabled.
//!
//! Synchronous Scrolling hands scrolling from one window to its partner as document points: the
//! canvas adds up what the window scrolled itself (`CanvasState::sync_out`); [`forward_scroll`]
//! files it for the partner, and [`poll`] gives the partner what is waiting for it
//! (`CanvasState::sync_in`) before it draws.

use std::collections::HashMap;

use craft::ui::runtime::windows::{WindowAction, WindowHost};
use craft::window::WindowId;
use egui::{Rect, pos2, vec2};
use serde_json::Value;
use wordcraft_engine::cmd::view::OtherWindow;

use crate::WordApp;

/// Positions farther from the origin than this, and larger sizes, are refused.
const MAX_COORD: f32 = 32768.0;
/// Larger scroll steps are refused.
const MAX_SCROLL: f32 = 1.0e6;

/// View Side by Side and Synchronous Scrolling for the app's windows.
#[derive(Default)]
pub(crate) struct State {
    /// The two windows (their keys) viewed side by side.
    pair: Option<(u64, u64)>,
    /// They scroll together.
    sync: bool,
    /// Scrolling (document points) the partner did, waiting for the window with this key.
    waiting: HashMap<u64, f32>,
}

impl State {
    /// The window that `key` is viewed beside.
    fn partner(&self, key: u64) -> Option<u64> {
        match self.pair? {
            (a, b) if a == key => Some(b),
            (a, b) if b == key => Some(a),
            _ => None,
        }
    }

    fn clear(&mut self) {
        self.pair = None;
        self.sync = false;
        self.waiting.clear();
    }
}

/// As the drawn window starts its frame: tell the session which other windows there are and
/// whether this one is viewed beside one, and give the window the scrolling its partner did.
pub(crate) fn poll(app: &mut WordApp, ctx: &egui::Context) {
    let key = app.windows.shown();
    let open: Vec<u64> = app.windows.list.ids().map(WindowId::get).collect();
    let st = &mut app.windows.arranged;
    if st.pair.is_some_and(|(a, b)| !open.contains(&a) || !open.contains(&b)) {
        // One of the two closed.
        st.clear();
    }
    let partner = st.partner(key);
    let sync = partner.is_some() && st.sync;
    let waiting = st.waiting.remove(&key).unwrap_or(0.0);
    let native = app.windows.native && WindowHost::of(ctx).viewports_available();
    let others: Vec<OtherWindow> = if native {
        app.switch_windows_entries().into_iter().filter(|(k, ..)| *k != key).map(|(id, title, _)| OtherWindow { id, title }).collect()
    } else {
        Vec::new()
    };
    let w = &mut app.session.windows;
    w.available = native;
    w.current = Some(key);
    w.others = others;
    w.side_by_side = partner;
    w.sync_scroll = sync;
    if !sync {
        // Scrolling still queued for a partner that is gone, replaced or no longer synced.
        app.canvas.sync_in = 0.0;
    } else if waiting.is_finite() {
        app.canvas.sync_in += waiting.clamp(-MAX_SCROLL, MAX_SCROLL);
    }
}

/// After the drawn window drew: what it scrolled itself goes to its partner.
pub(crate) fn forward_scroll(app: &mut WordApp, ctx: &egui::Context) {
    let key = app.windows.shown();
    let dy = std::mem::take(&mut app.canvas.sync_out);
    let st = &mut app.windows.arranged;
    let Some(partner) = st.partner(key).filter(|_| st.sync && dy.is_finite() && dy != 0.0) else { return };
    let total = st.waiting.entry(partner).or_default();
    *total = (*total + dy).clamp(-MAX_SCROLL, MAX_SCROLL);
    if let Some(viewport) = app.windows.viewport(ctx, partner) {
        ctx.request_repaint_of(viewport);
    }
}

/// Carry out a window request a `view.*` command made (`{"windows": …}`).
pub(crate) fn request(app: &mut WordApp, req: &Value) {
    let Some(what) = req.get("windows").and_then(Value::as_str) else { return };
    let key = app.windows.shown();
    let id = |k: &str| req.get(k).and_then(Value::as_u64);
    match what {
        "switchWindow" => {
            if let Some(w) = id("window") {
                app.show_window(w);
            }
        }
        "sideBySide" => {
            app.canvas.sync_in = 0.0;
            if id("off").is_some() {
                app.windows.arranged.clear();
            }
            if let Some(with) = id("with").filter(|w| *w != key && app.windows.get(*w).is_some()) {
                let st = &mut app.windows.arranged;
                st.waiting.clear();
                st.pair = Some((key, with));
                st.sync = true;
                if let Some(area) = monitor_of(app, key) {
                    let [left, right] = halves(area);
                    place(app, key, left);
                    place(app, with, right);
                }
            }
        }
        "syncScroll" => {
            app.canvas.sync_in = 0.0;
            if let Some(on) = req.get("value").and_then(Value::as_bool) {
                app.windows.arranged.sync = on;
            }
        }
        "arrange" => {
            let Some(area) = monitor_of(app, key) else { return };
            let keys: Vec<u64> = app.windows.list.ids().map(WindowId::get).collect();
            for (k, r) in keys.into_iter().zip(tile(app.windows.list.len(), area)) {
                place(app, k, r);
            }
        }
        _ => {}
    }
    if let Some(ctx) = app.ctx.as_ref() {
        ctx.request_repaint();
    }
}

/// The monitor window `key` is on.
fn monitor_of(app: &WordApp, key: u64) -> Option<Rect> {
    let ctx = app.ctx.as_ref()?;
    if !app.windows.native || !WindowHost::of(ctx).viewports_available() {
        return None;
    }
    let viewport = app.windows.viewport(ctx, key)?;
    ctx.input_for(viewport, |i| monitor_area(i.viewport()))
}

/// Move window `key`'s frame to `r`: left full screen and maximized, then its outer rect set to
/// `r`. Platforms that don't let apps place windows (Wayland) ignore the position.
fn place(app: &WordApp, key: u64, r: Rect) {
    let Some(ctx) = app.ctx.as_ref() else { return };
    let Some(viewport) = app.windows.viewport(ctx, key) else { return };
    let host = WindowHost::of(ctx);
    host.act(viewport, WindowAction::SetFullscreen(false));
    host.act(viewport, WindowAction::SetMaximized(false));
    // PLAN(chrome-w7): sh.K12: `set_outer` un-minimises the window and lowers its minimum size to
    // the placed size, so two halves fit a small screen as before.
    host.set_outer(viewport, r);
}

/// The monitor a window is on, in points. egui reports the monitor's size but not where it
/// is, so this assumes monitors of that size laid out in a grid from the primary monitor at the
/// origin, and picks the cell under the window's centre; with monitors of different sizes it can
/// pick the wrong one.
pub(crate) fn monitor_area(v: &egui::ViewportInfo) -> Option<Rect> {
    let size = v.monitor_size.filter(|s| s.is_finite() && s.x >= 1.0 && s.y >= 1.0)?;
    let centre = v.outer_rect.or(v.inner_rect).map(|r| r.center()).filter(|c| c.is_finite()).unwrap_or(egui::Pos2::ZERO);
    let cell = |c: f32, s: f32| ((c / s).floor() * s).clamp(-MAX_COORD, MAX_COORD);
    Some(Rect::from_min_size(pos2(cell(centre.x, size.x), cell(centre.y, size.y)), size))
}

/// Arrange All: `n` windows tiled over `area`. One or two windows stack top to bottom, like
/// Word; more fill a grid of ⌈√n⌉ columns, the last row's windows sharing its full width.
pub(crate) fn tile(n: usize, area: Rect) -> Vec<Rect> {
    let n = n.min(64);
    if n == 0 {
        return Vec::new();
    }
    let cols = if n <= 2 { 1 } else { (n as f32).sqrt().ceil() as usize };
    let rows = n.div_ceil(cols);
    let h = area.height() / rows as f32;
    (0..n)
        .map(|i| {
            let (row, col) = (i / cols, i % cols);
            let in_row = if row + 1 == rows { n - row * cols } else { cols };
            let w = area.width() / in_row as f32;
            Rect::from_min_size(pos2(area.min.x + col as f32 * w, area.min.y + row as f32 * h), vec2(w, h))
        })
        .collect()
}

/// View Side by Side: the left and right halves of `area`.
pub(crate) fn halves(area: Rect) -> [Rect; 2] {
    let mid = area.center().x;
    [Rect::from_min_max(area.min, pos2(mid, area.max.y)), Rect::from_min_max(pos2(mid, area.min.y), area.max)]
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::test_harness::AppFrames as _;
    use crate::{Services, WordApp};
    use craft_ui_test_kit::windows::Windows as Kit;

    #[test]
    fn tiles_cover_the_monitor_without_overlap() {
        let area = Rect::from_min_size(pos2(1920.0, 0.0), vec2(1920.0, 1080.0));
        assert!(tile(0, area).is_empty());
        assert_eq!(tile(1, area), vec![area]);
        // Two windows stack, like Word's Arrange All.
        assert_eq!(
            tile(2, area),
            vec![Rect::from_min_size(pos2(1920.0, 0.0), vec2(1920.0, 540.0)), Rect::from_min_size(pos2(1920.0, 540.0), vec2(1920.0, 540.0))]
        );
        for n in 3..=10 {
            let tiles = tile(n, area);
            assert_eq!(tiles.len(), n);
            let covered: f32 = tiles.iter().map(|r| r.area()).sum();
            assert!((covered - area.area()).abs() < 1.0, "{n} windows cover the monitor");
            for (i, a) in tiles.iter().enumerate() {
                assert!(area.expand(0.01).contains_rect(*a), "{n}: {a:?}");
                for b in &tiles[i + 1..] {
                    assert!(a.intersect(*b).area() < 0.01, "{n}: {a:?} overlaps {b:?}");
                }
            }
        }
        assert_eq!(tile(10_000, area).len(), 64, "hostile counts are capped");
        let [l, r] = halves(area);
        assert_eq!(
            (l, r),
            (Rect::from_min_size(pos2(1920.0, 0.0), vec2(960.0, 1080.0)), Rect::from_min_size(pos2(2880.0, 0.0), vec2(960.0, 1080.0)))
        );
        // The monitor is the one under the window's centre.
        let info = |x: f32| egui::ViewportInfo {
            monitor_size: Some(vec2(1920.0, 1080.0)),
            outer_rect: Some(Rect::from_min_size(pos2(x, 100.0), vec2(800.0, 600.0))),
            ..Default::default()
        };
        assert_eq!(monitor_area(&info(100.0)), Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1920.0, 1080.0))));
        assert_eq!(monitor_area(&info(2000.0)), Some(area));
        assert_eq!(monitor_area(&egui::ViewportInfo::default()), None);
        assert_eq!(monitor_area(&egui::ViewportInfo { monitor_size: Some(vec2(f32::NAN, 1.0)), ..Default::default() }), None);
    }

    #[test]
    fn side_by_side_scrolls_with_its_partner_only() {
        let kit = Kit::new();
        let ctx = kit.ctx.clone();
        // No native windows, so the window commands stay disabled.
        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Services::default());
        app.ctx = Some(ctx.clone());
        // A second window needs native windows; the commands are checked once the platform has none.
        app.new_window();
        app.windows.native = false;
        let keys: Vec<u64> = app.windows.list.ids().map(WindowId::get).collect();
        assert_eq!(keys.len(), 2);
        let (first, second) = (keys[0], keys[1]);
        poll(&mut app, &ctx);
        assert!(!app.session.windows.available);
        assert!(app.run("view.sideBySide", json!({})).is_err());
        // Pair the two windows as the request would, then scroll the drawn one.
        let shown = app.windows.shown();
        let other = if shown == first { second } else { first };
        app.windows.arranged.pair = Some((shown, other));
        app.windows.arranged.sync = true;
        poll(&mut app, &ctx);
        assert_eq!((app.session.windows.side_by_side, app.session.windows.sync_scroll), (Some(other), true));
        app.canvas.sync_out = 40.0;
        forward_scroll(&mut app, &ctx);
        assert_eq!(app.canvas.sync_out, 0.0);
        assert_eq!(app.windows.arranged.waiting.get(&other), Some(&40.0));
        assert!(!app.windows.arranged.waiting.contains_key(&shown));
        // Nothing is passed on once Synchronous Scrolling is off, and scrolling still queued for
        // this window is dropped.
        app.canvas.sync_in = 9.0;
        app.windows.arranged.sync = false;
        poll(&mut app, &ctx);
        assert_eq!(app.canvas.sync_in, 0.0);
        app.canvas.sync_in = 9.0;
        request(&mut app, &json!({"windows": "syncScroll", "value": true}));
        assert_eq!(app.canvas.sync_in, 0.0);
        app.windows.arranged.sync = false;
        app.canvas.sync_out = 5.0;
        forward_scroll(&mut app, &ctx);
        assert_eq!(app.windows.arranged.waiting.get(&other), Some(&40.0));
        // Scrolling that is out of range is clamped, not trusted.
        app.windows.arranged.sync = true;
        app.canvas.sync_out = 1.0e30;
        forward_scroll(&mut app, &ctx);
        assert_eq!(app.windows.arranged.waiting.get(&other), Some(&MAX_SCROLL));
        // The partner closing ends the pairing.
        if let Some(id) = app.windows.id_of(other) {
            app.windows.list.close(id);
        }
        app.canvas.sync_in = 3.0;
        poll(&mut app, &ctx);
        assert_eq!(app.canvas.sync_in, 0.0);
        assert_eq!((app.session.windows.side_by_side, app.session.windows.sync_scroll), (None, false));
    }

    #[test]
    fn command_scroll_precedes_sync_and_incoming_only_clamp_does_not_echo() {
        let mut app =
            WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text(&"A page of text.\n".repeat(180))), Services::default());
        app.new_window();
        app.windows.native = false;
        let keys: Vec<u64> = app.windows.list.ids().map(WindowId::get).collect();
        assert_eq!(keys.len(), 2);
        let shown = app.windows.shown();
        let partner = *keys.iter().find(|key| **key != shown).unwrap();
        app.windows.arranged.pair = Some((shown, partner));
        app.windows.arranged.sync = true;

        let mut h = crate::test_harness::builder().with_size(egui::vec2(1100.0, 760.0)).with_step_dt(1.0 / 60.0).build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                // The non-native `WordApp::ui` branch draws `window_ui` directly, so it does not
                // cross the `draw_entry` seam that forwards scroll to a paired window. Exercise
                // that same window entry point here so this regression observes the real handoff.
                app.draw_entry(ui, shown);
            },
            app,
        );
        for _ in 0..6 {
            h.app_frame();
        }
        h.state_mut().canvas.sync_in = 1.0e6;
        h.state_mut().canvas.pending_scroll = 1;
        h.app_frame();
        assert_eq!(h.state().canvas.sync_in, 1.0e6, "incoming movement waits while the local command runs");
        let forwarded = *h.state().windows.arranged.waiting.get(&partner).expect("the command's applied movement reaches its partner");
        assert!(forwarded > 0.0);

        h.app_frame();
        assert_eq!(h.state().canvas.sync_in, 0.0, "the incoming movement is consumed on the following pass");
        assert_eq!(h.state().windows.arranged.waiting.get(&partner), Some(&forwarded), "an incoming-only clamp does not echo back");
    }
}
