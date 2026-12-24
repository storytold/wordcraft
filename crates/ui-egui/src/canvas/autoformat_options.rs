//! The AutoCorrect Options button (#11245): after an automatic list, dash, line, table or heading
//! the engine notes what it did ([`Session::autoformat_note`](wordcraft_engine::Session::autoformat_note)),
//! and this small button below the caret offers to undo it, stop that option, or open the options.
//! It never takes the keyboard from the page: its menu opens by Alt+Shift+F10 or
//! `ui.autoFormatOptions`, and typing, a caret move or Esc puts it away.

use craft::theme::{ControlSize, CustomVariant, RadiusStep, Rgba, States, Tokens, Variant, VariantLook};
use craft::ui::buttons::IconButton;
use craft::ui::buttons::icon_button::IconButtonStyleKey;
use craft::ui::contract::overlay::Anchor;
use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _, TooltipSpec, Trigger};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::primitives::{Glyph, IconSpec, paint_icon};
use craft::ui::runtime::env::Env;
use craft::ui::runtime::focus;
use craft::ui::runtime::keys::{Intent, with_window_intents};
use craft::ui::runtime::overlay::CloseReason;
use craft::ui::style::{DataColor, UiTokens};
use egui::{Key, Modifiers, Pos2, Rect, Ui, UiBuilder, pos2, vec2};
use serde_json::json;
use wordcraft_engine::AutoFormatKind;

use crate::WordApp;

/// The button's state between passes.
#[derive(Clone, Debug, Default)]
pub(crate) struct AutoFormatButton {
    /// The AutoFormat put away with Esc or by a choice: its button stays hidden.
    dismissed: Option<u64>,
    /// The AutoFormat whose appearance was announced.
    announced: Option<u64>,
    /// The AutoFormat whose menu is open.
    menu: Option<u64>,
    /// The AutoFormat whose menu Alt+Shift+F10 or `ui.autoFormatOptions` asked for.
    request: Option<u64>,
    /// The AutoFormat whose button the last pass drew, and the button's id.
    shown: Option<(u64, egui::Id)>,
}

impl AutoFormatButton {
    /// Asks for the menu of the AutoFormat `id` to open in the next pass.
    pub(crate) fn ask(&mut self, id: u64) {
        self.request = Some(id);
    }

    /// Drops a request whose pass ended before the page drew.
    pub(crate) fn forget_request(&mut self) {
        self.request = None;
    }
}

/// Where the button goes, below the caret; `None` while it can't show: Read Mode, the Markdown source,
/// the File page or a modal dialog is up, or the caret is out of view.
pub(crate) fn spot(app: &mut WordApp) -> Option<(Pos2, f32)> {
    if app.session.view.read_mode || app.session.md_source.is_some() || app.ui.backstage || app.modal_open() {
        return None;
    }
    let (caret, height) = super::cursor::caret_screen(app)?;
    let line = Rect::from_min_size(caret, vec2(1.0, height));
    app.canvas.shown.view.intersects(line).then_some((caret, height))
}

/// Ends a request and an open menu in the pass that can't show them, whatever took the page's place, so that
/// they don't come back with the page.
pub(crate) fn settle(app: &mut WordApp) {
    let button = &app.canvas.autoformat;
    if (button.request.is_some() || button.menu.is_some()) && spot(app).is_none() {
        app.canvas.autoformat.request = None;
        app.canvas.autoformat.menu = None;
    }
}

/// The keys the button takes before the page reads them: Alt+Shift+F10 (the page would treat it as
/// the context menu's Shift+F10), and the Esc that puts a showing button away.
pub(super) fn take_shortcut(app: &mut WordApp, ui: &Ui) {
    let shown = app.canvas.autoformat.shown.take();
    let Some(note) = app.session.autoformat_note() else { return };
    if spot(app).is_some() && ui.input_mut(|i| i.consume_key(Modifiers::ALT | Modifiers::SHIFT, Key::F10)) {
        app.canvas.autoformat.ask(note.id);
    }
    // Only an Esc meant for the page or the button: not one for a menu, dialog or field, one that ends
    // a drag or an input method's composition.
    let Some((id, button)) = shown else { return };
    let ctx = ui.ctx();
    if id != note.id
        || app.canvas.autoformat.menu.is_some()
        || !app.escape_free
        || !app.canvas.ime_preedit.is_empty()
        || ctx.input(|i| i.pointer.any_down())
        || (focus::has_any(ctx) && !focus::has(ctx, button) && !app.canvas.shown.canvas.is_some_and(|page| focus::has(ctx, page)))
        || spot(app).is_none()
    {
        return;
    }
    // The framework has already routed Esc to the focused component as a cancel: take it from there.
    if with_window_intents(ctx, false, |window| window.take(Intent::Cancel)) {
        app.canvas.autoformat.dismissed = Some(note.id);
    }
}

/// The button's look: only the bolt, in the app's accent blue, with no plate or edge at rest; hover and
/// press tint the square so the pointer sees it is a button.
const LOOK: CustomVariant = CustomVariant::new::<IconButtonStyleKey>("wordcraft.autoformat-options", |tokens: &Tokens| {
    let (clear, soft) = (Rgba::TRANSPARENT, tokens.color.accent.soft);
    let ink = tokens.color.accent.solid;
    VariantLook::new(States::new(clear, soft, soft, clear), States::new(ink, ink, ink, ink.with_alpha(110))).radius(RadiusStep::Control)
});

/// The bolt, drawn larger than an icon button's standard glyph so it is easy to spot beside the caret. It
/// sits on the page, which stays light in a dark interface, so its accent is moved, if it must be, to
/// reach a control's contrast on the paper.
#[derive(craft::ui::contract::MemoProps)]
struct Bolt {
    paper: Rgba,
}

impl Glyph for Bolt {
    fn paint(&self, painter: &egui::Painter, tokens: &UiTokens, rect: egui::Rect, color: egui::Color32, _mirrored: bool) {
        let ink = Rgba(color.to_srgba_unmultiplied());
        // The stricter (high contrast) minimum, which the scope's tokens don't expose: it holds for every setting.
        let min = craft::theme::contrast::non_text_contrast_min(craft::theme::Contrast::High);
        let ink = craft::theme::contrast::ensure_contrast(ink, self.paper, min);
        let [r, g, b, a] = ink.0;
        let color = egui::Color32::from_rgba_unmultiplied(r, g, b, a);
        let icon = IconSpec::svg(crate::icons::id("autoCorrectOptions")).data_color(DataColor::new(color));
        let square = Rect::from_center_size(rect.center(), egui::Vec2::splat(tokens.size.icon.lg));
        paint_icon(painter, tokens, craft::i18n::Direction::Ltr, square, &icon);
    }
}

/// The menu's rows for `kind`: the undo row, the stop row if an option makes it, and the options.
fn undo_label(kind: AutoFormatKind) -> &'static str {
    match kind {
        AutoFormatKind::Bullets => tl!("Undo Automatic Bullets"),
        AutoFormatKind::Numbering => tl!("Undo Automatic Numbering"),
        _ => tl!("Undo AutoFormat"),
    }
}

fn stop_label(kind: AutoFormatKind) -> Option<&'static str> {
    Some(match kind {
        AutoFormatKind::Bullets => tl!("Stop Automatically Creating Bulleted Lists"),
        AutoFormatKind::Numbering => tl!("Stop Automatically Creating Numbered Lists"),
        AutoFormatKind::Dashes => tl!("Stop Automatically Replacing Hyphens with Dashes"),
        AutoFormatKind::BorderLines => tl!("Stop Automatically Creating Border Lines"),
        AutoFormatKind::HeadingStyles => tl!("Stop Automatically Applying Heading Styles"),
        AutoFormatKind::Table => return None,
    })
}

/// What the row the user picked does.
enum Pick {
    Undo,
    Stop,
    Options,
}

/// Shows the button below the caret while the newest step is an AutoFormat the caret has not left.
pub(super) fn show(app: &mut WordApp, ui: &mut Ui) {
    // A request holds for this pass only: what can't show now does not open later.
    let request = app.canvas.autoformat.request.take();
    let Some(note) = app.session.autoformat_note() else {
        app.canvas.autoformat = AutoFormatButton::default();
        return;
    };
    // Each conversion has its own id, so a dismissed one never hides a later one.
    let here = note.id;
    // A request and an open menu are for the AutoFormat they were made for, not for one that took its place.
    let request = request == Some(here);
    // Automatic display stays hidden after Esc or a choice; an explicit request shows the button and its menu again.
    if app.canvas.autoformat.dismissed == Some(here) {
        if !request {
            return;
        }
        app.canvas.autoformat.dismissed = None;
    }
    let Some((caret, height)) = spot(app) else {
        app.canvas.autoformat.menu = None;
        return;
    };
    if app.canvas.autoformat.announced != Some(here) {
        app.canvas.autoformat.announced = Some(here);
        crate::announce::say(app, tl!("AutoCorrect Options available").to_string());
    }
    let tokens = &Env::of(ui).tokens;
    // The standard control size, so the button reads at a glance without covering much of the page.
    let side = tokens.size.control.md;
    let rect = Rect::from_min_size(pos2(caret.x, caret.y + height + tokens.space.gap.tight), vec2(side, side));
    let name = tl!("AutoCorrect Options");
    let [r, g, b, _] = super::paper_color(app).to_array();
    let bolt = Bolt { paper: Rgba::rgb(r, g, b) };
    let button = ui
        .scope_builder(UiBuilder::new().max_rect(rect), |ui| {
            IconButton::new(IconSpec::glyph(&bolt))
                .size(ControlSize::Md)
                .variant(Variant::Custom(LOOK))
                .label(name.to_string())
                .tooltip(TooltipSpec::new(format!("{name} (Alt+Shift+F10)")))
                .show(ui)
        })
        .inner;
    app.canvas.autoformat.shown = Some((here, button.response.id));
    // The button takes the pointer but not the keyboard: a click leaves typing where it was.
    let ctx = ui.ctx().clone();
    let mut open = app.canvas.autoformat.menu == Some(here);
    if button.response.clicked() {
        open = !open;
    }
    if request {
        open = true;
    }

    let mut picked = None;
    let menu =
        Menu::new(name).opened_by(&button.response, Trigger::Manual).anchor(Anchor::Rect(rect)).open(Bind::bound(&mut open)).show(ui, |ui, _| {
            if MenuItem::new(undo_label(note.kind).to_string()).show(ui).ran {
                picked = Some(Pick::Undo);
            }
            if let Some(stop) = stop_label(note.kind)
                && MenuItem::new(stop.to_string()).show(ui).ran
            {
                picked = Some(Pick::Stop);
            }
            if MenuItem::new(tl!("Control AutoFormat Options…").to_string()).show(ui).ran {
                picked = Some(Pick::Options);
            }
        });
    app.canvas.autoformat.menu = open.then_some(here);
    if let Some(pick) = picked {
        app.canvas.autoformat.menu = None;
        match pick {
            Pick::Undo => {
                let _ = app.run("edit.undo", json!({}));
            }
            Pick::Stop => {
                // The conversion stays; only later ones stop. The preferences are saved like any change.
                if let Some(option) = note.kind.option() {
                    let _ = app.run("tools.autocorrect", json!({ option: false }));
                }
                app.canvas.autoformat.dismissed = Some(here);
            }
            Pick::Options => {
                // The AutoFormat As You Type page.
                let _ = app.run("ui.dialog", json!({"name": "autoCorrect", "tab": 1}));
                app.canvas.autoformat.dismissed = Some(here);
            }
        }
        app.canvas.focus_page(&ctx);
    } else if button.response.clicked() || matches!(menu.closed, Some(CloseReason::Outside | CloseReason::Escape)) {
        app.canvas.focus_page_after_menu(&ctx, button.response.id);
    }
}
