//! The slim bar Focus and Immersive show in place of the chrome, filled into the shell's screen-bar slot.

use craft::behavior::IconId;
use craft::keymap::CommandRef;
use craft::theme::Variant;
use craft::ui::buttons::{Button, IconButton};
use craft::ui::contract::{BodyCx, Gap, Props as _, Show as _, ShowContainer as _, TooltipSpec};
use craft::ui::layout_components::Row;
use craft::ui::shell::{EDGE_REVEAL_STRIP, ScreenMode, Slot};
use egui::Ui;
use serde_json::json;

use super::Screen;
use crate::WordApp;

/// Show the Focus controls on entry and while the user is working with them.
/// The shell's screen bar is always visible, so withdraw that slot after the idle delay.
pub(crate) fn slot(ui: &Ui, app: &mut WordApp, mode: ScreenMode, chrome_focus: bool) -> Slot {
    let slot = Slot::new("screenBar");
    if mode != ScreenMode::Focus {
        app.chrome.focus_bar_hide_at = None;
        return slot.screen_bar();
    }
    let (now, pointer) = ui.input(|i| (i.time, i.pointer.hover_pos()));
    let over_bar = pointer.is_some_and(|p| {
        let window = ui.max_rect();
        (window.contains(p) && p.y <= window.top() + EDGE_REVEAL_STRIP) || app.chrome.focus_bar_rect.is_some_and(|r| r.contains(p))
    });
    if over_bar || chrome_focus || app.keytips_active || app.ribbon_dropped {
        app.chrome.focus_bar_hide_at = None;
        return slot.screen_bar();
    }
    let hide_at = *app.chrome.focus_bar_hide_at.get_or_insert(now + 2.0);
    if now >= hide_at {
        return slot.visible(false);
    }
    // A scheduled frame can arrive just before the deadline.
    if let Ok(remaining) = std::time::Duration::try_from_secs_f64(hide_at - now) {
        ui.ctx().request_repaint_after(remaining);
    }
    slot.screen_bar()
}

/// Fills the screen-bar slot. Focus: a `more` button that drops the ribbon down over the page and an Exit Focus
/// button. Immersive: the command search field.
pub(crate) fn show(ui: &mut Ui, _cx: &mut BodyCx<'_>, app: &mut WordApp) {
    match Screen::of(&app.session.view) {
        Screen::Focus => {
            let _ = Row::new().gap(Gap::Item).show(ui, |ui, _| {
                let out = IconButton::new(IconId::new("wordcraft.more"))
                    .label(tl!("Show the ribbon").to_string())
                    .tooltip(TooltipSpec::new(tl!("Show the ribbon").to_string()))
                    .show(ui);
                if out.response.clicked() {
                    let _ = app.run("ui.focusRibbon", json!({}));
                }
                Button::command(CommandRef::with_params("view.focus", json!({"value": false})))
                    .label(tl!("Exit Focus").to_string())
                    .icon(IconId::new("close"))
                    .variant(Variant::GHOST)
                    .tooltip(TooltipSpec::new(tl!("Exit Focus (Esc)").to_string()))
                    .show(ui);
            });
        }
        // The slim bar holds the field alone, so it always has its room.
        _ => {
            super::search::show(app, ui, false);
        }
    }
}
