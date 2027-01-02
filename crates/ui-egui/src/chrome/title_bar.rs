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

use super::{QAT_MENU, qat_enabled, redo_list_rows, undo_list_rows};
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
    // The Quick Access Toolbar gives way only when those controls at their most compact still leave it too little room.
    let qat_step = app.chrome.qat_fit.step();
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
                lead.set(leading(&mut a, ui, qat_step));
            }
        },
        |ui, _| {
            if let Ok(mut a) = app.try_borrow_mut() {
                trail.set(trailing(&mut a, ui, step));
            }
        },
    );
    if let (Some(l), Some(t), Ok(mut a)) = (lead.get(), trail.get(), app.try_borrow_mut()) {
        // The end region sits at the bar's end edge whatever its width, so its outer edge less the leading controls'
        // is the room it has, less a gap on either side of the title's place between them.
        let span = if super::interface_direction().is_rtl() { l.min.x - t.min.x } else { t.max.x - l.max.x };
        let room = span - TITLE_FIT_GAP;
        if a.chrome.title_fit.note(step, t.width(), room) {
            ui.ctx().request_repaint();
        }
        // The leading controls' room is the whole span less the end controls at their most compact, whatever step
        // they show now, so it doesn't change when the toolbar gives way and the toolbar doesn't flip back.
        if let Some(compact) = a.chrome.title_fit.most_compact() {
            let whole = if super::interface_direction().is_rtl() { l.max.x - t.min.x } else { t.max.x - l.min.x };
            if a.chrome.qat_fit.note(qat_step, l.width(), whole - TITLE_FIT_GAP - compact) {
                ui.ctx().request_repaint();
            }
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

/// AutoSave and the Quick Access Toolbar, at the start of the bar; returns the rect they took. From `qat_step` 1 the
/// toolbar gives way: the Undo and Redo History lists open from its … menu.
fn leading(app: &mut WordApp, ui: &mut Ui, qat_step: usize) -> Option<egui::Rect> {
    let switch = autosave(app, ui);
    // Hidden (#1945): neither the buttons nor the … menu; the title centres as before.
    let toolbar = if app.ui.quick_access_toolbar { quick_access(app, ui, qat_step == 0) } else { None };
    super::union([Some(switch), toolbar].into_iter().flatten())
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
/// took. Without `arrows` (a window too narrow for them) the Undo and Redo History lists open from the … menu.
fn quick_access(app: &mut WordApp, ui: &mut Ui, arrows: bool) -> Option<egui::Rect> {
    let ids: Vec<String> = app.session.ribbon.qat().into_iter().map(str::to_string).collect();
    let ctx = ui.ctx().clone();
    let mut rects = Vec::new();
    let mut in_menu = Vec::new();
    // The buttons are an inspected region, so the keytips badge them.
    inspect::record(ui, crate::keytips::qat_region(), |ui| {
        for id in &ids {
            let enabled = qat_enabled(&ctx, app, id);
            let history = match id.as_str() {
                "edit.undo" => Some(History::Undo),
                "edit.redo" => Some(History::Redo),
                _ => None,
            };
            // The lists are the document's steps, not the Markdown Source pane's typing.
            let list_enabled = enabled && app.session.md_source.is_none();
            match history {
                // Undo or Redo and its arrow stand together, without the bar's gap between them.
                Some(history) if arrows => {
                    let _ = Row::new().gap(Gap::None).show(ui, |ui, _| {
                        let button = qat_button(app, ui, id, enabled);
                        rects.extend([button, history_arrow(app, ui, history, button.height(), list_enabled)]);
                    });
                }
                history => {
                    rects.push(qat_button(app, ui, id, enabled));
                    in_menu.extend(history.map(|history| (history, list_enabled)));
                }
            }
        }
    });
    let (menu, picked) = qat_menu(app, ui, &in_menu);
    rects.push(menu.rect);
    // The lists that left the bar hang from the … button; a press on it closes one that is open.
    for (history, _) in in_menu {
        let (open, ..) = history.state(&mut app.chrome);
        if picked == Some(history) {
            *open = true;
        } else if menu.clicked() {
            *open = false;
        }
        history_list(app, ui, history, &menu, false);
    }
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

/// How many steps the undo and redo lists show before they scroll.
const UNDO_ROWS_SHOWN: u16 = 8;

/// The steps a list beside Undo or Redo shows: the undo steps (#701) or the undone ones (#7847).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum History {
    Undo,
    Redo,
}

impl History {
    /// The arrow's and the list's accessible name.
    fn name(self) -> String {
        match self {
            History::Undo => tl!("Undo History").to_string(),
            History::Redo => tl!("Redo History").to_string(),
        }
    }

    /// The rows, the step the button takes back or brings back next first.
    fn rows(self, app: &WordApp) -> Vec<String> {
        match self {
            History::Undo => undo_list_rows(app),
            History::Redo => redo_list_rows(app),
        }
    }

    /// The command a pick runs with the count of steps it takes.
    fn command(self) -> &'static str {
        match self {
            History::Undo => "edit.undoTo",
            History::Redo => "edit.redoTo",
        }
    }

    /// The key of the command's result that counts the steps it took.
    fn done_key(self) -> &'static str {
        match self {
            History::Undo => "undone",
            History::Redo => "redone",
        }
    }

    /// The status line when a step that would lift the document's protection stopped a pick of `asked` steps after
    /// `done`: only Stop Protection lifts it.
    fn stopped(self, asked: usize, done: usize) -> String {
        let text = match self {
            History::Undo => {
                tl!("Undid {done} of {asked} actions: the next one would lift the document's protection, which only Stop Protection does.")
            }
            History::Redo => {
                tl!("Redid {done} of {asked} actions: the next one would lift the document's protection, which only Stop Protection does.")
            }
        };
        crate::i18n::fmt(text, &[("done", &done.to_string()), ("asked", &asked.to_string())])
    }

    /// The footer that names how many steps a pick takes; none while no row is marked.
    fn footer(self, words: &UndoWords, format: &craft::i18n::Format, mark: &UndoMark) -> Option<String> {
        match self {
            History::Undo => footer_text(words, format, mark),
            History::Redo => {
                let actions = mark.actions() as u64;
                (actions > 0).then(|| crate::i18n::tn(actions, "Redo {n} Action", "Redo {n} Actions"))
            }
        }
    }

    /// Whether the list is open, the rows marked in it, and the rows and mark it had when it closed (drawn through
    /// its exit fade, #8141), kept across passes.
    fn state(self, chrome: &mut super::ChromeOpen) -> (&mut bool, &mut UndoMark, &mut Option<(Vec<String>, UndoMark)>) {
        match self {
            History::Undo => (&mut chrome.undo, &mut chrome.undo_mark, &mut chrome.undo_closing),
            History::Redo => (&mut chrome.redo, &mut chrome.redo_mark, &mut chrome.redo_closing),
        }
    }
}

/// The small arrow beside Undo or Redo: a list of steps to undo or redo several at once, with a footer that names
/// how many a pick takes, or Cancel while none is marked (#1903, #7847). `height` is the button's beside it. Returns
/// the arrow's rect.
fn history_arrow(app: &mut WordApp, ui: &mut Ui, history: History, height: f32, enabled: bool) -> egui::Rect {
    // The small filled triangle of the old toolbar, on a button only as wide as the triangle and as high as Undo or
    // Redo, so that it reads as part of it.
    let (_, place) = ui.allocate_space(egui::vec2(Env::of(ui).tokens.size.icon.glyph_sm, height));
    let out = IconButton::new(IconSpec::glyph(&crate::ribbon::common::MENU_ARROW))
        .label(history.name())
        .glyphs(GlyphRole::Lead)
        .enabled(enabled)
        .show_at(ui, place);
    history_list(app, ui, history, &out.response, out.response.clicked());
    out.response.rect
}

/// The Undo or Redo History list hanging from `opener`, opened or closed by `toggle`; a pick undoes or redoes the steps
/// up to the picked row.
fn history_list(app: &mut WordApp, ui: &mut Ui, history: History, opener: &egui::Response, toggle: bool) {
    let name = history.name();
    let (open_state, mark_state, closing_state) = history.state(&mut app.chrome);
    let was_open = *open_state;
    let mut open = was_open;
    if toggle {
        open = !open;
    }
    // Through the exit fade the list draws what it had when it closed.
    let closing = if open { None } else { closing_state.take() };
    let mut mark = closing.as_ref().map_or(*mark_state, |(_, m)| *m);
    let mut picked = None;
    let mut drawn = None;
    Popover::new(name.clone(), Bind::bound(&mut open)).opened_by(opener).show(ui, |ui, cx| {
        // Built inside the body, which runs only while the popover shows or fades.
        let labels = closing.as_ref().map_or_else(|| history.rows(app), |(l, _)| l.clone());
        let rows = UndoRows::new(&labels);
        // A collection owns its scroll: the popover's body scrolls, so the list caps its rows and scrolls the rest.
        let events = UndoList::new(name.clone())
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
        match history.footer(&words, env.format(), &mark) {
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
    let (open_state, mark_state, closing_state) = history.state(&mut app.chrome);
    *open_state = open;
    *mark_state = if open { mark } else { UndoMark::default() };
    *closing_state = match (open, was_open) {
        (true, _) => None,
        (false, true) => drawn.map(|l| (l, mark)),
        (false, false) => closing,
    };
    if let Some(count) = picked {
        let redo = history == History::Redo;
        let done = match app.run(history.command(), json!({"count": count})) {
            Ok(r) => r.get(history.done_key()).and_then(serde_json::Value::as_u64).and_then(|n| usize::try_from(n).ok()).unwrap_or(count),
            Err(e) => {
                if !app.session.step_lifts_protection(redo) {
                    app.status(e);
                }
                0
            }
        };
        // A step that would lift the protection stops the pick partway: say how far it got and why (AGENTS.md §15).
        if done < count && app.session.step_lifts_protection(redo) {
            app.status(history.stopped(count, done));
        }
        // Picking a row closes the popover on its foreground layer; return keyboard focus to the document both now
        // and after the pass's overlay-close focus hook (#3040).
        app.canvas.focus_page(ui.ctx());
        app.canvas.focus_page_after_pass();
        ui.ctx().request_repaint();
    }
}

/// The menu button (…): the Undo and Redo History lists in `histories` when the bar has no room for their arrows,
/// common commands to show or hide, More Commands…, and Hide. Returns the button's response and the list picked.
fn qat_menu(app: &mut WordApp, ui: &mut Ui, histories: &[(History, bool)]) -> (egui::Response, Option<History>) {
    let mut picked = None;
    let out =
        IconButton::new(IconId::new("wordcraft.more")).label(tl!("Customize Quick Access Toolbar").to_string()).glyphs(GlyphRole::Tool).show(ui);
    // No `open` binding: with one the framework leaves the opening to the app, without it the opener opens the menu.
    Menu::new(tl!("Customize Quick Access Toolbar").to_string()).opened_by(&out.response, Trigger::Click).show(ui, |ui, _| {
        for &(history, enabled) in histories {
            if MenuItem::new(history.name()).enabled(enabled).show(ui).ran {
                picked = Some(history);
            }
        }
        if !histories.is_empty() {
            Divider::horizontal().show(ui);
        }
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
    (out.response, picked)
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
fn trailing(app: &mut WordApp, ui: &mut Ui, step: usize) -> Option<egui::Rect> {
    let mut rects = vec![super::search::show(app, ui, step >= 2)];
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
