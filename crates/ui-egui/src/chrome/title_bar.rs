//! The title bar: AutoSave, the Quick Access Toolbar, the document title, search, community and account.

use std::cell::RefCell;

use craft::behavior::IconId;
use craft::keymap::CommandRef;
use craft::menu::RibbonMenuRequest;
use craft::review::ui::Avatar;
use craft::theme::variant::Tone;
use craft::theme::{ControlSize, CustomVariant, Emphasis, RadiusStep, Tokens, Variant, VariantLook};
use craft::ui::buttons::button::ButtonStyleKey;
use craft::ui::buttons::icon_button::IconButtonStyleKey;
use craft::ui::buttons::{Button, IconButton};
use craft::ui::choice::Switch;
use craft::ui::contract::{AfterInk, Bind, BodyCx, Gap, Props as _, Show as _, ShowCollection as _, ShowContainer as _, TooltipSpec, Trigger};
use craft::ui::display::{Divider, Text};
use craft::ui::layout_components::Row;
use craft::ui::list::{UndoList, UndoMark, UndoRows, UndoWords, footer_text, undo_count};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::popover::Popover;
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::env::{Env, with_env};
use craft::ui::runtime::inspect;
use craft::ui::runtime::windows::{WindowAction, WindowHost};
use craft::ui::shell::{Title, TitleBar};
use craft::ui::style::GlyphRole;
use egui::Ui;
use serde_json::json;

use super::{QAT_MENU, qat_enabled, undo_list_rows};
use crate::WordApp;

/// Fills the shell's title slot: the title bar, and what its title and Close report.
pub(crate) fn show(ui: &mut Ui, _cx: &mut BodyCx<'_>, app: &mut WordApp) {
    let title = if app.has_document() {
        let state = if app.session.dirty {
            tl!("Edited")
        } else if app.session.path.is_some() {
            tl!("Saved")
        } else {
            tl!("Not saved")
        };
        Title::new(format!("{} — {state}", craft::i18n::file_name(&app.title_stem(), super::interface_direction())))
            .action(tl!("Rename Document").to_string())
    } else {
        // No document open (#1129): the app's name alone.
        Title::new("WordCraft")
    };
    // The controls at the end give way in a narrow window (#5886): the step that fits the room the leading controls
    // left in the last pass.
    let step = app.chrome.title_fit.step();
    // The bar runs the leading closure and then the trailing one, never one inside the other
    // (`TitleBar::show_titled`), so each borrow below succeeds.
    let app = RefCell::new(app);
    let (lead, trail) = (std::cell::Cell::new(None), std::cell::Cell::new(None));
    // The bar always names the document, under the OS's own title bar too (prod `chrome.rs:425-471`).
    let out = TitleBar::new().title_when_native().show_titled(
        ui,
        title,
        |ui, _| {
            if let Ok(mut a) = app.try_borrow_mut() {
                lead.set(leading(&mut a, ui));
            }
        },
        |ui, cx| {
            if let Ok(mut a) = app.try_borrow_mut() {
                trail.set(trailing(&mut a, ui, cx, step));
            }
        },
    );
    if let (Some(l), Some(t), Ok(mut a)) = (lead.get(), trail.get(), app.try_borrow_mut()) {
        // The end region sits at the bar's end edge whatever its width, so its outer edge less the leading controls'
        // is the room it has, less a gap on either side of the title's place between them.
        let span = if super::interface_direction().is_rtl() { l.min.x - t.min.x } else { t.max.x - l.max.x };
        // With the caption buttons on this row, shorten Discord before the document name
        // shrinks to its first letters. Reserve room in proportion to the title bar's text scale.
        let title_room = if a.has_document() && super::search::in_strip(&a) { 3.0 * Env::of(ui).tokens.size.bar.title } else { 0.0 };
        let room = span - TITLE_FIT_GAP - title_room;
        if a.chrome.title_fit.note(step, t.width(), room) {
            ui.ctx().request_repaint();
        }
    }
    if out.title_activated
        && let Ok(mut a) = app.try_borrow_mut()
    {
        let _ = a.run("file.rename", json!({}));
    }
    if out.close_requested {
        // The bar never closes the window: the close goes to the OS as its own close button's does, so it passes
        // the unsaved-documents guard.
        let ctx = ui.ctx().clone();
        let _ = WindowHost::of(&ctx).act(ctx.viewport_id(), WindowAction::Close);
    }
}

/// The room kept between the leading controls and the ones at the end, beyond what they take: the bar's gaps on
/// either side of the title's place.
const TITLE_FIT_GAP: f32 = 16.0;

/// The app icon, AutoSave and the Quick Access Toolbar. Their inner edge already includes the gaps between them.
fn leading(app: &mut WordApp, ui: &mut Ui) -> Option<egui::Rect> {
    let icon = super::search::in_strip(app)
        .then(|| craft::ui::display::Picture::svg("", include_bytes!("../../../../assets/app-icon/wordcraft.svg")).show(ui).rect);
    let switch = autosave(app, ui);
    // Hidden (#1945): neither the buttons nor the … menu; the title centres as before.
    let toolbar = if app.ui.quick_access_toolbar { quick_access(app, ui) } else { None };
    super::union([icon, Some(switch), toolbar].into_iter().flatten())
}

/// The AutoSave switch: off and with the reason as its tooltip when AutoSave can't cover the document (#196,
/// #176); a click then offers Save As where that helps. Returns the rect it took.
fn autosave(app: &mut WordApp, ui: &mut Ui) -> egui::Rect {
    // A file read from disk here is off, not blocked: the switch turns it on (#3307).
    let block = app.autosave_switch_block();
    let on = app.autosaves() && block.is_none();
    let tip = block.as_ref().map_or_else(|| tl!("AutoSave saves every change to the file (needs a saved document)").to_string(), |b| b.reason());
    // The small switch, as the old title bar drew it.
    // The label is muted while AutoSave is off (#7681); craft keeps the full ink where muted would fall below text contrast.
    let ink = if on { AfterInk::Normal } else { AfterInk::Muted };
    let out = with_env(
        ui,
        |o| {
            o.values.set(ink);
        },
        |ui| Switch::new(Bind::given(on)).label(tl!("AutoSave").to_string()).size(ControlSize::Sm).tooltip(TooltipSpec::new(tip)).show(ui),
    );
    if out.response.clicked() {
        match block {
            None => {
                let _ = app.run("file.autosave", json!({}));
            }
            // AutoSave comes on once Save As has saved (maybe on a later frame, #94).
            Some(b) if b.save_as_helps() => {
                let _ = app.save_as(crate::file_dialogs::AfterSave::AutoSave);
            }
            Some(b) => app.status(b.reason()),
        }
    }
    out.response.rect
}

/// The user's Quick Access Toolbar commands, then the menu button that customizes it (#376); returns the rect they
/// took.
fn quick_access(app: &mut WordApp, ui: &mut Ui) -> Option<egui::Rect> {
    let ids: Vec<String> = app.session.ribbon.qat().into_iter().map(str::to_string).collect();
    let ctx = ui.ctx().clone();
    let mut rects = Vec::new();
    // The buttons are an inspected region, so the keytips badge them.
    inspect::record(ui, crate::keytips::qat_region(), |ui| {
        for id in &ids {
            let enabled = qat_enabled(&ctx, app, id);
            if id == "edit.undo" {
                // Undo and its arrow stand together, without the bar's gap between them.
                let _ = Row::new().gap(Gap::None).show(ui, |ui, _| {
                    let undo = qat_button(app, ui, id, enabled);
                    // The list is the document's steps, not the Markdown Source pane's typing.
                    rects.extend([undo, undo_arrow(app, ui, undo.height(), enabled && app.session.md_source.is_none())]);
                });
            } else {
                rects.push(qat_button(app, ui, id, enabled));
            }
        }
    });
    rects.push(qat_menu(app, ui));
    super::union(rects)
}

/// The toolbar's button for the command `id`, with the ribbon's command menu; returns its rect.
fn qat_button(app: &mut WordApp, ui: &mut Ui, id: &str, enabled: bool) -> egui::Rect {
    // Tool glyphs: the old toolbar drew its icons at the standard icon side, not a small glyph.
    let mut button = IconButton::command(crate::icons::for_command(id), CommandRef::new(id)).glyphs(GlyphRole::Tool).enabled(enabled);
    if id == "edit.undo" {
        button = button.tooltip(TooltipSpec::new(crate::i18n::prefixed("Undo", app.session.undo_label().unwrap_or(""))));
    }
    let out = button.show(ui);
    // The ribbon's command menu: on or off the toolbar, and the customize rows.
    let request = RibbonMenuRequest::new(Some(CommandRef::new(id)), out.response.rect.left_bottom());
    Menu::context(tl!("Quick Access Toolbar").to_string(), &out.response).show(ui, |ui, _| crate::ribbon::command_menu(ui, app, &request));
    out.response.rect
}

/// How many steps the undo list shows before it scrolls.
const UNDO_ROWS_SHOWN: u16 = 8;

/// The small arrow beside Undo: a list of steps to undo several at once, with a footer that names how many a pick
/// undoes, or Cancel while none is marked (#1903). `height` is the Undo button's. Returns the arrow's rect.
fn undo_arrow(app: &mut WordApp, ui: &mut Ui, height: f32, enabled: bool) -> egui::Rect {
    // The small filled triangle of the old toolbar, on a button only as wide as the triangle and as high as Undo, so
    // that it reads as part of Undo.
    let (_, place) = ui.allocate_space(egui::vec2(Env::of(ui).tokens.size.icon.glyph_sm, height));
    let out = IconButton::new(IconSpec::glyph(&crate::ribbon::common::MENU_ARROW))
        .label(tl!("Undo History").to_string())
        .glyphs(GlyphRole::Lead)
        .enabled(enabled)
        .show_at(ui, place);
    let mut open = app.chrome.undo;
    if out.response.clicked() {
        open = !open;
    }
    let was_open = app.chrome.undo;
    // Through the exit fade the list draws what it had when it closed.
    let closing = if open { None } else { app.chrome.undo_closing.take() };
    let mut mark = closing.as_ref().map_or(app.chrome.undo_mark, |(_, m)| *m);
    let mut picked = None;
    let mut drawn = None;
    Popover::new(tl!("Undo History").to_string(), Bind::bound(&mut open)).opened_by(&out.response).show(ui, |ui, cx| {
        // Built inside the body, which runs only while the popover shows or fades.
        let labels = closing.as_ref().map_or_else(|| undo_list_rows(app), |(l, _)| l.clone());
        let rows = UndoRows::new(&labels);
        // A collection owns its scroll: the popover's body scrolls, so the list caps its rows and scrolls the rest.
        let events = UndoList::new(tl!("Undo History").to_string())
            .max_rows(UNDO_ROWS_SHOWN)
            .selection(Bind::bound(&mut mark))
            .show_items(ui, &rows, &mut |key, _| rows.row(*key))
            .events;
        drawn = Some(labels.clone());
        if let Some(count) = undo_count(&events) {
            picked = Some(count);
            cx.request_close();
        }
        Divider::horizontal().show(ui);
        let env = Env::of(ui);
        let words = env.words::<UndoWords>();
        match footer_text(&words, env.format(), &mark) {
            Some(text) => {
                Text::new(text).show(ui);
            }
            None => {
                if Button::new(words.cancel.clone()).show(ui).clicked() {
                    cx.request_close();
                }
            }
        }
    });
    app.chrome.undo = open;
    app.chrome.undo_mark = if open { mark } else { UndoMark::default() };
    app.chrome.undo_closing = match (open, was_open) {
        (true, _) => None,
        (false, true) => drawn.map(|l| (l, mark)),
        (false, false) => closing,
    };
    if let Some(count) = picked {
        let _ = app.run("edit.undoTo", json!({"count": count}));
        // Picking a row closes the Undo History popover on its foreground layer; return keyboard
        // focus to the document both now and after the pass's overlay-close focus hook (#3040).
        app.canvas.focus_page(ui.ctx());
        app.canvas.focus_page_after_pass();
        ui.ctx().request_repaint();
    }
    out.response.rect
}

/// The menu button (…): common commands to show or hide, More Commands…, and Hide. Returns the button's rect.
fn qat_menu(app: &mut WordApp, ui: &mut Ui) -> egui::Rect {
    let out =
        IconButton::new(IconId::new("wordcraft.more")).label(tl!("Customize Quick Access Toolbar").to_string()).glyphs(GlyphRole::Tool).show(ui);
    // No `open` binding: with one the framework leaves the opening to the app, without it the opener opens the menu.
    Menu::new(tl!("Customize Quick Access Toolbar").to_string()).opened_by(&out.response, Trigger::Click).show(ui, |ui, _| {
        MenuItem::heading(tl!("Customize Quick Access Toolbar").to_string()).show(ui);
        for &id in &QAT_MENU {
            let Some(spec) = app.session.registry.get(id) else { continue };
            let on = app.session.ribbon.qat().contains(&id);
            let key = if on { "qatRemove" } else { "qatAdd" };
            MenuItem::command(CommandRef::with_params("tools.customizeRibbon", json!({ key: id })))
                .label(tl!(spec.label).to_string())
                .check(on)
                .show(ui);
        }
        Divider::horizontal().show(ui);
        MenuItem::command(CommandRef::with_params("ui.dialog", json!({"name": "customizeQuickAccess"})))
            .label(tl!("More Commands…").to_string())
            .show(ui);
        // Last, as in Word (#1945); the ribbon's right-click menu brings the toolbar back.
        Divider::horizontal().show(ui);
        MenuItem::command(CommandRef::with_params("ui.quickAccessToolbar", json!({"value": false})))
            .label(tl!("Hide Quick Access Toolbar").to_string())
            .show(ui);
    });
    out.response.rect
}

/// Solid accent pill look for the full title bar Discord button (#656, #7311).
fn discord_pill_look(tokens: &Tokens) -> VariantLook {
    VariantLook::of(Emphasis::Solid, Tone::Accent, tokens).radius(RadiusStep::Pill)
}

/// Solid accent look for the compact icon-only Discord button when the title bar narrows (#5886, #7311).
fn discord_icon_look(tokens: &Tokens) -> VariantLook {
    VariantLook::of(Emphasis::Solid, Tone::Accent, tokens)
}

const DISCORD_PILL: CustomVariant = CustomVariant::new::<ButtonStyleKey>("wordcraft.discord-pill", discord_pill_look);
const DISCORD_ICON: CustomVariant = CustomVariant::new::<IconButtonStyleKey>("wordcraft.discord-icon", discord_icon_look);

/// Search, the community button and the account, at the end of the bar; returns the rect they took. In a narrow
/// window they give way by `step` (#5886, as the old bar's fit): at 1 the Discord button drops its label, at 2 the
/// search shows its magnifier alone as well.
fn trailing(app: &mut WordApp, ui: &mut Ui, cx: &BodyCx<'_>, step: usize) -> Option<egui::Rect> {
    let mut rects = Vec::new();
    // Show or Hide Panels can hide the ribbon in Standard mode. Keep the same palette and give it a title-bar button.
    let strip = super::search::in_strip(app);
    let magnifier = if strip { cx.shell().is_some_and(|shell| shell.chrome_hidden()) } else { step >= 2 };
    if !strip || magnifier || app.chrome.search {
        rects.extend(super::search::show(app, ui, magnifier));
    }
    if app.ui.show_discord {
        let tip = TooltipSpec::new(tl!("Join the ArtCraft community on Discord").to_string());
        let clicked = if step >= 1 {
            let out = IconButton::new(IconId::new("discordPill"))
                .label(tl!("Discord").to_string())
                .variant(Variant::Custom(DISCORD_ICON))
                .glyphs(GlyphRole::Tool)
                .tooltip(tip)
                .show(ui);
            rects.push(out.response.rect);
            out.response.clicked()
        } else {
            let out =
                Button::new(tl!("Discord").to_string()).icon(IconId::new("discordPill")).variant(Variant::Custom(DISCORD_PILL)).tooltip(tip).show(ui);
            rects.push(out.response.rect);
            out.clicked()
        };
        if clicked {
            let _ = app.run("ui.discord", json!({}));
        }
    }
    let initials: String = app.session.user_initials().chars().take(2).collect();
    let out = Avatar::new(app.session.author.clone())
        .initials(initials)
        .pressable(true)
        .tooltip(TooltipSpec::new(format!("{} — {}", app.session.author, tl!("set your name in File › Options"))))
        .show(ui);
    if out.clicked {
        let _ = app.run("ui.backstage", json!({"value": true, "page": "options", "pane": "general"}));
    }
    rects.push(out.response.rect);
    super::union(rects)
}
