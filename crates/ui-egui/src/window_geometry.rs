//! The window size limits: the smallest window the desktop app allows and the largest size a
//! caller may ask a window for; and fitting a window onto its monitor's work area.
//!
//! Sizes are in egui points.

use craft::behavior::{Monitor, placement};

/// The smallest window: the desktop app's minimum inner size. 600 pt wide (#5886): allows
/// half-screen split window tiling on standard displays (e.g. 1280 pt or 1366 pt, such as under
/// GNOME Wayland), and the widest dialogs that fitted 760 pt (Organizer, Define New Multilevel
/// List) still fit.
pub const MIN_SIZE: egui::Vec2 = egui::vec2(600.0, 480.0);
/// Larger requested sizes are refused. eframe also shrinks the start size to the largest monitor.
const MAX_SIZE: egui::Vec2 = egui::vec2(16384.0, 16384.0);

/// The window size to ask for when a caller (the control channel's `ui.resize`) wants `size`:
/// `None` unless both sides are positive and finite. Otherwise at least [`MIN_SIZE`], the desktop
/// app's minimum, and at most `max_side` points (the largest texture the GPU draws, which the
/// window's surface must fit in) or 16384, whichever is smaller; the GPU's limit wins over the
/// minimum (#3734).
pub fn requested_size(size: egui::Vec2, max_side: f32) -> Option<egui::Vec2> {
    if !size.is_finite() || size.x <= 0.0 || size.y <= 0.0 {
        return None;
    }
    let max = MAX_SIZE.min(egui::Vec2::splat(max_side));
    if !(max.x > 0.0 && max.y > 0.0) {
        return None;
    }
    Some(size.max(MIN_SIZE).min(max))
}

/// Where the window whose outer rect is `outer` goes so its whole frame shows on the connected
/// `monitors`, with `outer` in the window's points and `per_point` the desktop pixels per one of
/// them. `None` when the work areas (each monitor less its taskbar) already show all of it, also
/// across two monitors, or when no monitor or no finite area is known: a window that is fully
/// visible is never moved. Otherwise it is shrunk to the work area of the monitor that shows most
/// of it (else the nearest), then moved the least that puts it wholly inside (#11062).
pub fn fit_on_monitors(outer: egui::Rect, monitors: &[Monitor], per_point: f32) -> Option<egui::Rect> {
    if !finite(outer) || !per_point.is_finite() || per_point <= 0.0 {
        return None;
    }
    let works: Vec<egui::Rect> = monitors.iter().map(|m| m.work_points_at(per_point)).filter(|w| finite(*w)).collect();
    // Monitors don't overlap in desktop pixels, so the parts they show add up.
    let shown: f32 = works.iter().map(|w| outer.intersect(*w)).filter(|r| r.is_positive()).map(|r| r.area()).sum();
    // Within half a point along the frame's edges is all of it, whatever the rounding; but never
    // more than half of it, so a window of a point or two that is wholly off every work area
    // still comes back (the review of #11146).
    let slack = (0.5 * (outer.width() + outer.height())).min(0.5 * outer.area());
    if works.is_empty() || shown >= outer.area() - slack {
        return None;
    }
    let window_px = egui::Rect::from_min_max(outer.min * per_point, outer.max * per_point);
    let target = placement::monitor_of(monitors, window_px)?;
    fit_into(outer, target.work_points_at(per_point))
}

/// The connected monitors with the work areas the taskbar leaves free, in desktop pixels, as the
/// framework's monitor listing reads them on Windows; none elsewhere, or when a display changed
/// while it was listed. Their scales are not read, so each is 1. For the main window's fit alone
/// ([`Services::list_monitors`](crate::Services::list_monitors)): the app's window system lists no
/// monitors, so nothing else changes (#11062).
#[cfg(windows)]
pub fn work_areas() -> Vec<Monitor> {
    use craft::behavior::MonitorKey;
    use craft::window::system::{ListingWindows, WindowSystem as _, displays_px};
    let listing = ListingWindows::new(|| {
        let displays = displays_px()?;
        Some(displays.into_iter().map(|(_, name, pos, size)| Monitor::new(MonitorKey::new(name, size), pos, size, 1.0)).collect())
    });
    listing.monitors()
}

/// Tries before the main window's fit at start gives up on a monitor listing that lists none.
const START_FIT_TRIES: u8 = 10;

/// The main window's one fit at start (#11062). It ends after the first try when no monitor
/// listing is configured, so platforms without one read nothing again; once a try finds a monitor;
/// or after [`START_FIT_TRIES`] tries a configured listing answered with none (a display that
/// changed while it was listed), so an empty first listing doesn't leave the window unfitted.
#[derive(Debug, Default)]
pub(crate) struct StartFit {
    tries: u8,
    done: bool,
}

impl StartFit {
    /// Whether the fit is still to be tried.
    pub(crate) fn pending(&self) -> bool {
        !self.done
    }

    /// Ends the fit without a try: the window is not one to fit.
    pub(crate) fn skip(&mut self) {
        self.done = true;
    }

    /// Records a try that found `found` monitors, with `listing` whether a monitor listing is
    /// configured that a later try could read again. True while it goes on.
    pub(crate) fn tried(&mut self, found: usize, listing: bool) -> bool {
        self.tries = self.tries.saturating_add(1);
        self.done = found > 0 || !listing || self.tries >= START_FIT_TRIES;
        !self.done
    }
}

/// `outer` shrunk to `work` where it is larger, then moved the least that puts it wholly inside;
/// `None` when it already fits or either rect is not a finite area.
fn fit_into(outer: egui::Rect, work: egui::Rect) -> Option<egui::Rect> {
    if !finite(outer) || !finite(work) || work.contains_rect(outer) {
        return None;
    }
    let size = outer.size().min(work.size());
    // Rounding can put `work.max - size` just below `work.min`; clamp panics on reversed bounds.
    let min = outer.min.clamp(work.min, (work.max - size).max(work.min));
    // Rounding `min + size` can also collapse a tiny side or reach past the work area.
    let fitted = egui::Rect::from_min_max(min, (min + size).min(work.max));
    (finite(fitted) && work.contains_rect(fitted)).then_some(fitted)
}

fn finite(r: egui::Rect) -> bool {
    r.is_finite() && r.width() > 0.0 && r.height() > 0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    use craft::behavior::MonitorKey;
    use egui::{Rect, pos2, vec2};

    /// A monitor at `pos` of `size` desktop pixels at `scale`, with a 48 px taskbar at its bottom.
    fn monitor(pos: [i32; 2], size: [u32; 2], scale: f32) -> Monitor {
        Monitor::new(MonitorKey::new("m", size), pos, size, scale).with_work_px(pos, [size[0], size[1] - 48])
    }

    /// #11062: a window reaching below a smaller screen comes wholly onto its work area; one that
    /// already fits a larger screen stays where it is.
    #[test]
    fn a_window_fits_a_smaller_work_area_and_stays_on_a_larger_one() {
        let window = Rect::from_min_size(pos2(80.0, 60.0), vec2(1440.0, 920.0));
        // 1920 x 1080 px at 125 %: 1536 x 864 pt.
        let small = [monitor([0, 0], [1920, 1080], 1.25)];
        let work = small[0].work_points_at(1.25);
        let fitted = fit_on_monitors(window, &small, 1.25).expect("the window reaches below the screen");
        assert!(work.contains_rect(fitted), "{fitted:?} is not inside {work:?}");
        assert!(fitted.width() <= window.width() && fitted.height() < window.height(), "{fitted:?}");
        // On a monitor left of the primary one too.
        let left = [monitor([-1920, 0], [1920, 1080], 1.25), small[0].clone()];
        let fitted = fit_on_monitors(window.translate(vec2(-1536.0, 0.0)), &left, 1.25).expect("off the bottom");
        assert!(left[0].work_points_at(1.25).contains_rect(fitted), "{fitted:?}");

        let large = [monitor([0, 0], [2560, 1440], 1.0)];
        assert_eq!(fit_on_monitors(window, &large, 1.0), None);
        // A window wholly off its monitor's right edge comes back onto it at its own size.
        let off = window.translate(vec2(3000.0, 0.0));
        let back = fit_on_monitors(off, &large, 1.0).expect("off screen");
        assert!(large[0].work_points_at(1.0).contains_rect(back) && back.size() == off.size(), "{back:?}");

        // Nothing known, nothing moved.
        assert_eq!(fit_on_monitors(window, &[], 1.25), None);
        for bad in [Rect::NOTHING, Rect::from_min_size(pos2(0.0, 0.0), vec2(f32::NAN, 1.0))] {
            assert_eq!(fit_on_monitors(bad, &large, 1.0), None);
        }
        assert_eq!(fit_on_monitors(window, &small, f32::NAN), None);
    }

    /// The review of #11146: on a desktop of several monitors a window that shows in full stays
    /// where it is, even where a grid of same-size monitors would put it partly off one.
    #[test]
    fn a_fully_visible_window_on_several_monitors_stays_put() {
        // A 1920 x 1080 laptop at 125 % is primary; a 2560 x 1440 monitor at 100 % is to its right.
        let mixed = [monitor([0, 0], [1920, 1080], 1.25), monitor([1920, 0], [2560, 1440], 1.0)];
        let on_external = Rect::from_min_max(pos2(2000.0, 100.0), pos2(4400.0, 1300.0));
        assert_eq!(fit_on_monitors(on_external, &mixed, 1.0), None);
        // Two monitors of the same size: a window across their seam.
        let pair = [monitor([0, 0], [1920, 1080], 1.0), monitor([1920, 0], [1920, 1080], 1.0)];
        let across = Rect::from_min_max(pos2(1500.0, 100.0), pos2(2500.0, 900.0));
        assert_eq!(fit_on_monitors(across, &pair, 1.0), None);
        // The same window reaching under the taskbar comes onto the monitor showing most of it.
        let low = across.translate(vec2(100.0, 200.0));
        let fitted = fit_on_monitors(low, &pair, 1.0).expect("under the taskbar");
        assert!(pair[1].work_points_at(1.0).contains_rect(fitted), "{fitted:?}");
    }

    /// The review of #11146: the rounding allowance doesn't count a window of a point or so that
    /// is wholly off the work areas as shown; one on them still stays put.
    #[test]
    fn a_tiny_window_off_screen_comes_back() {
        let screen = [monitor([0, 0], [1920, 1080], 1.0)];
        let work = screen[0].work_points_at(1.0);
        for side in [1.0, 2.0] {
            let off = Rect::from_min_size(pos2(3000.0, 0.0), vec2(side, side));
            let back = fit_on_monitors(off, &screen, 1.0).expect("wholly off screen");
            assert!(work.contains_rect(back), "{back:?}");
            let on = Rect::from_min_size(pos2(100.0, 100.0), vec2(side, side));
            assert_eq!(fit_on_monitors(on, &screen, 1.0), None);
        }
    }

    /// The review of #11146: an empty first monitor listing doesn't end the fit at start; a
    /// listing that stays empty ends it after a few tries, and no listing ends it at once.
    #[test]
    fn the_start_fit_waits_a_little_for_a_monitor_listing() {
        let mut fit = StartFit::default();
        assert!(fit.tried(0, true) && fit.pending(), "an empty first listing is read again");
        assert!(!fit.tried(1, true) && !fit.pending(), "a listed monitor ends it");

        let mut fit = StartFit::default();
        let mut tries = 0;
        while fit.pending() {
            fit.tried(0, true);
            tries += 1;
            assert!(tries <= 100, "a listing that stays empty never ends the fit");
        }
        assert!(tries > 1, "{tries}");

        let mut fit = StartFit::default();
        assert!(!fit.tried(0, false) && !fit.pending(), "with no listing one try ends it");
        let mut fit = StartFit::default();
        fit.skip();
        assert!(!fit.pending());
    }

    #[test]
    fn fitting_survives_rounding() {
        // No zero-height result, no reversed clamp bounds.
        let tiny = Rect::from_min_max(pos2(0.0, 1.0), pos2(1.0, 1.000_000_1));
        let outside = Rect::from_min_max(pos2(2.0, 0.0), pos2(3.0, 1.0));
        if let Some(r) = fit_into(outside, tiny) {
            assert!(r.width() > 0.0 && r.height() > 0.0, "{r:?}");
        }
        // A side too thin to survive `min + size` at the work area's coordinates: no zero width.
        let thin = Rect::from_min_max(pos2(0.0, 0.0), pos2(0.000_001, 1.0));
        let right = Rect::from_min_max(pos2(100.0, 0.0), pos2(2020.0, 1080.0));
        if let Some(r) = fit_into(thin, right) {
            assert!(r.width() > 0.0 && r.height() > 0.0 && right.contains_rect(r), "{r:?}");
        }
        let offset = Rect::from_min_max(pos2(-0.1, 0.0), pos2(2559.9, 1080.0));
        let wide = Rect::from_min_max(pos2(-5000.0, 0.0), pos2(1000.0, 600.0));
        let fitted = fit_into(wide, offset).expect("wider than the screen");
        assert!(fitted.min.x >= offset.min.x && fitted.width() <= offset.width(), "{fitted:?}");
    }

    #[test]
    fn requested_sizes_are_positive_and_fit_the_gpu() {
        let bad = [
            egui::vec2(-5.0, 600.0),
            egui::vec2(0.0, 0.0),
            egui::vec2(1200.0, f32::NAN),
            egui::vec2(f32::NEG_INFINITY, 600.0),
            egui::vec2(f32::INFINITY, 600.0),
        ];
        for bad in bad {
            assert_eq!(requested_size(bad, 8192.0), None, "{bad:?}");
        }
        assert_eq!(requested_size(egui::vec2(1200.0, 800.0), 8192.0), Some(egui::vec2(1200.0, 800.0)));
        assert_eq!(requested_size(egui::vec2(1e9, 1.0), 8192.0), Some(egui::vec2(8192.0, MIN_SIZE.y)));
        assert_eq!(requested_size(egui::vec2(1e9, 1e9), f32::INFINITY), Some(MAX_SIZE));
        assert_eq!(requested_size(egui::vec2(1e9, 1e9), f32::NAN), Some(MAX_SIZE));
        // A GPU that can't hold the minimum: its limit wins, and no limit at all refuses.
        assert_eq!(requested_size(egui::vec2(1200.0, 300.0), 600.0), Some(egui::vec2(600.0, 480.0)));
        assert_eq!(requested_size(egui::vec2(1200.0, 300.0), 100.0), Some(egui::vec2(100.0, 100.0)));
        assert_eq!(requested_size(egui::vec2(1200.0, 800.0), 0.0), None);
    }

    /// #5886: window can be resized to half-screen split widths on standard screens (1280 pt, 1366 pt, etc.)
    /// down to the exact 600 pt minimum, including 1080p displays with 125% and 150% scaling.
    /// Clamping at 760 prevented Wayland and GNOME window managers from tiling the window side-by-side.
    #[test]
    fn requested_size_allows_split_window_narrow_widths() {
        // Exact 600 pt minimum width.
        assert_eq!(requested_size(MIN_SIZE, 8192.0), Some(MIN_SIZE));
        assert_eq!(requested_size(egui::vec2(600.0, 480.0), 8192.0), Some(egui::vec2(600.0, 480.0)));

        // 1080p display at 150% scaling (1920 / 1.5 = 1280 pt total width -> 640 pt half-screen split).
        // Also 1280x720 / 1280x800 at 100% scaling (1280 / 2 = 640 pt).
        assert_eq!(requested_size(egui::vec2(640.0, 480.0), 8192.0), Some(egui::vec2(640.0, 480.0)));
        assert_eq!(requested_size(egui::vec2(640.0, 540.0), 8192.0), Some(egui::vec2(640.0, 540.0)));

        // 1366x768 display at 100% scaling (1366 / 2 = 683 pt half-screen split).
        assert_eq!(requested_size(egui::vec2(683.0, 480.0), 8192.0), Some(egui::vec2(683.0, 480.0)));

        // 1080p display at 125% scaling (1920 / 1.25 = 1536 pt total width -> 768 pt half-screen split).
        assert_eq!(requested_size(egui::vec2(768.0, 480.0), 8192.0), Some(egui::vec2(768.0, 480.0)));

        // Scales above 150% (e.g. 175% where half width is ~548.5 pt) clamp up to the 600 pt minimum width.
        assert_eq!(requested_size(egui::vec2(548.0, 480.0), 8192.0), Some(egui::vec2(600.0, 480.0)));
    }

    /// #7317: insane values in requested window geometry are clamped or dropped.
    #[test]
    fn insane_values_are_clamped_or_dropped() {
        // Zero or non-positive width/height are dropped.
        assert_eq!(requested_size(egui::vec2(0.0, 800.0), 16384.0), None);
        assert_eq!(requested_size(egui::vec2(800.0, 0.0), 16384.0), None);
        assert_eq!(requested_size(egui::vec2(-5.0, 800.0), 16384.0), None);

        // NaN and infinite values are dropped.
        assert_eq!(requested_size(egui::vec2(f32::NAN, 800.0), 16384.0), None);
        assert_eq!(requested_size(egui::vec2(800.0, f32::NAN), 16384.0), None);
        assert_eq!(requested_size(egui::vec2(f32::INFINITY, 800.0), 16384.0), None);
        assert_eq!(requested_size(egui::vec2(800.0, f32::NEG_INFINITY), 16384.0), None);

        // Tiny side clamps up to MIN_SIZE, huge side clamps down to MAX_SIZE (16384.0).
        let tiny_and_huge = requested_size(egui::vec2(10.0, 1.0e9), 16384.0);
        assert_eq!(tiny_and_huge, Some(egui::vec2(MIN_SIZE.x, 16384.0)));

        // Sane values within bounds are preserved as-is.
        let sane = egui::vec2(1200.0, 800.0);
        assert_eq!(requested_size(sane, 16384.0), Some(sane));
    }
}
