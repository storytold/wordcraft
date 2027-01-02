//! Recover a saved main window whose display has gone away before the first viewport opens.

use craft::behavior::placement::{Defaults, place};
use craft::window::{
    restore::Store,
    system::{Display, monitors_of_displays},
};
use wordcraft_ui_egui::os_window::MAIN_WINDOW_KEY;

#[cfg(windows)]
pub(super) fn restore(store: &mut Store) {
    if let Some(displays) = craft::window::system::displays_px() {
        recover(store, &displays);
    }
}

fn recover(store: &mut Store, displays: &[Display]) {
    let Some(saved) = store.get(MAIN_WINDOW_KEY).and_then(|entry| entry.repaired()) else { return };
    let Some([x, y]) = saved.position_px else { return };
    if displays.is_empty() {
        return;
    }
    // The Windows listing supplies physical pixels. Keep the saved scale until the window
    // reports its actual DPI, and leave any placement still touching a display alone.
    let handles = displays.iter().map(|(handle, ..)| (*handle, saved.scale));
    let Some(monitors) = monitors_of_displays(handles, displays) else { return };
    let rect = egui::Rect::from_min_size(egui::pos2(x as f32, y as f32), egui::Vec2::from(saved.normal.size) * saved.scale);
    if monitors.iter().any(|monitor| monitor.rect_px().intersect(rect).is_positive()) {
        return;
    }
    let defaults = Defaults::new(saved.normal.size, [1.0, 1.0]).with_restore_fullscreen(saved.fullscreen);
    let recovered = place(Some(&saved), &monitors, None, &defaults);
    store.set(MAIN_WINDOW_KEY, &recovered);
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft::behavior::placement::Placement;

    fn display(name: &str, x: i32) -> Display {
        (x as isize, name.into(), [x, 0], [1920, 1080])
    }

    #[test]
    fn a_disconnected_screen_cannot_keep_the_saved_window_off_the_desktop() {
        let primary = display("Laptop", 0);
        for (x, maximized) in [(-1920, true), (1920, false)] {
            let mut store = Store::in_memory();
            let mut saved = Placement::new([900.0, 600.0], 1.25);
            saved.position_px = Some([x + 80, 60]);
            saved.maximized = maximized;
            store.set(MAIN_WINDOW_KEY, &saved);
            recover(&mut store, std::slice::from_ref(&primary));
            let opened = store.get(MAIN_WINDOW_KEY).unwrap();
            let [left, top] = opened.position_px.unwrap();
            assert!(left >= 0 && left < primary.3[0] as i32 && top >= 0 && top < primary.3[1] as i32);
            assert_eq!(opened.maximized, maximized);
            assert_eq!(opened.normal.size, saved.normal.size);
        }
    }

    #[test]
    fn a_visible_window_keeps_its_place_and_a_failed_listing_changes_nothing() {
        let mut store = Store::in_memory();
        let mut saved = Placement::new([900.0, 600.0], 1.0);
        saved.position_px = Some([-1200, 60]);
        store.set(MAIN_WINDOW_KEY, &saved);
        recover(&mut store, &[]);
        assert_eq!(store.get(MAIN_WINDOW_KEY), Some(saved.clone()));
        let screens = [display("Laptop", 0), display("External", -1920)];
        recover(&mut store, &screens);
        assert_eq!(store.get(MAIN_WINDOW_KEY), Some(saved.clone()));
        saved.position_px = Some([-300, 60]);
        store.set(MAIN_WINDOW_KEY, &saved);
        recover(&mut store, &screens[..1]);
        assert_eq!(store.get(MAIN_WINDOW_KEY), Some(saved));
    }
}
