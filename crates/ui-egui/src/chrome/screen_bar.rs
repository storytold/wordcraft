//! The slim bar Focus and Immersive show in place of the chrome, filled into the shell's screen-bar slot.

use craft::behavior::IconId;
use craft::keymap::CommandRef;
use craft::theme::Variant;
use craft::ui::buttons::{Button, IconButton};
use craft::ui::contract::{BodyCx, Gap, Props as _, Show as _, ShowContainer as _, TooltipSpec};
use craft::ui::layout_components::Row;
use egui::Ui;
use serde_json::json;

use super::Screen;
use crate::WordApp;

/// Fills the screen-bar slot. Focus: a `more` button that drops the ribbon down over the page and an Exit Focus
/// button. Immersive: the command search field.
pub(crate) fn show(ui: &mut Ui, _cx: &mut BodyCx<'_>, app: &mut WordApp) {
    match Screen::of(&app.session.view) {
        Screen::Focus => {
            let _ = Row::new().gap(Gap::Item).show(ui, |ui, _| {
                if !app.host_hides_ribbon {
                    let out = IconButton::new(IconId::new("wordcraft.more"))
                        .label(tl!("Show the ribbon").to_string())
                        .tooltip(TooltipSpec::new(tl!("Show the ribbon").to_string()))
                        .show(ui);
                    if out.response.clicked() {
                        let _ = app.run("ui.focusRibbon", json!({}));
                    }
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
