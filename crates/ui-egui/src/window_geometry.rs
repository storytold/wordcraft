//! The window size limits: the smallest window the desktop app allows and the largest size a
//! caller may ask a window for; and fitting a window onto its monitor's work area.
//!
//! Sizes are in egui points.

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

/// Where a window whose outer rect is `outer` goes so it fits the work area of a monitor whose
/// rect is `monitor`: shrunk to the work area where it is larger, then moved the least that puts
/// it wholly inside. `None` when it already fits, or when either rect is not a finite area.
///
/// egui reports the monitor's size but not its work area, so the work area is the monitor less
/// [`TASKBAR`](craft::window::desktop::TASKBAR) at its bottom edge, as the framework's own
/// fit check assumes (#11062).
pub fn fit_on_screen(outer: egui::Rect, monitor: egui::Rect) -> Option<egui::Rect> {
    let finite = |r: egui::Rect| r.is_finite() && r.width() > 0.0 && r.height() > 0.0;
    if !finite(outer) || !finite(monitor) {
        return None;
    }
    let mut work = monitor;
    work.max.y -= craft::window::desktop::TASKBAR.min(monitor.height() / 2.0);
    // Rounding can collapse a tiny monitor's work area.
    if !finite(work) {
        return None;
    }
    if work.contains_rect(outer) {
        return None;
    }
    let size = outer.size().min(work.size());
    // Rounding can put `work.max - size` just below `work.min`; clamp panics on reversed bounds.
    let min = outer.min.clamp(work.min, (work.max - size).max(work.min));
    // Rounding `min + size` can also collapse a tiny side or reach past the work area.
    let fitted = egui::Rect::from_min_max(min, (min + size).min(work.max));
    (finite(fitted) && work.contains_rect(fitted)).then_some(fitted)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #11062: a window reaching below a smaller screen comes wholly onto its work area; one that
    /// already fits a larger screen stays where it is.
    #[test]
    fn a_window_fits_a_smaller_work_area_and_stays_on_a_larger_one() {
        let window = egui::Rect::from_min_size(egui::pos2(80.0, 60.0), egui::vec2(1440.0, 920.0));
        // 1920 x 1080 px at 125 %: 1536 x 864 pt, less the taskbar.
        let small = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1536.0, 864.0));
        let fitted = fit_on_screen(window, small).expect("the window reaches below the screen");
        let work = egui::Rect::from_min_max(small.min, egui::pos2(small.max.x, small.max.y - craft::window::desktop::TASKBAR));
        assert!(work.contains_rect(fitted), "{fitted:?} is not inside {work:?}");
        assert!(fitted.width() <= window.width() && fitted.height() < window.height(), "{fitted:?}");
        // On a monitor left of the primary one too.
        let left = small.translate(egui::vec2(-1536.0, 0.0));
        let fitted = fit_on_screen(window.translate(egui::vec2(-1536.0, 0.0)), left).expect("off the bottom");
        assert!(left.contains_rect(fitted), "{fitted:?}");

        let large = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(2560.0, 1440.0));
        assert_eq!(fit_on_screen(window, large), None);
        // A window wholly off its monitor's right edge comes back onto it at its own size.
        let off = window.translate(egui::vec2(3000.0, 0.0));
        let back = fit_on_screen(off, large).expect("off screen");
        assert!(large.contains_rect(back) && back.size() == off.size(), "{back:?}");

        // Rounding at awkward coordinates: no zero-height result, no reversed clamp bounds.
        let tiny = egui::Rect::from_min_max(egui::pos2(0.0, 1.0), egui::pos2(1.0, 1.000_000_1));
        let outside = egui::Rect::from_min_max(egui::pos2(2.0, 0.0), egui::pos2(3.0, 1.0));
        if let Some(r) = fit_on_screen(outside, tiny) {
            assert!(r.width() > 0.0 && r.height() > 0.0, "{r:?}");
        }
        // A side too thin to survive `min + size` at the work area's coordinates: no zero width.
        let thin = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(0.000_001, 1.0));
        let right = egui::Rect::from_min_max(egui::pos2(100.0, 0.0), egui::pos2(2020.0, 1080.0));
        if let Some(r) = fit_on_screen(thin, right) {
            assert!(r.width() > 0.0 && r.height() > 0.0 && right.contains_rect(r), "{r:?}");
        }
        let offset = egui::Rect::from_min_max(egui::pos2(-0.1, 0.0), egui::pos2(2559.9, 1080.0));
        let wide = egui::Rect::from_min_max(egui::pos2(-5000.0, 0.0), egui::pos2(1000.0, 600.0));
        let fitted = fit_on_screen(wide, offset).expect("wider than the screen");
        assert!(fitted.min.x >= offset.min.x && fitted.width() <= offset.width(), "{fitted:?}");

        for bad in [egui::Rect::NOTHING, egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(f32::NAN, 1.0))] {
            assert_eq!(fit_on_screen(window, bad), None);
            assert_eq!(fit_on_screen(bad, large), None);
        }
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
