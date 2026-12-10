//! The macOS application menu uses the same About dialog as File › About.

use craft::menu::{CommandRef, Gate, Item, ItemRole, Layout, LayoutOptions, Menu, MenuBar, MenuRole, ModalRules, NativeMenu, mac_layout};
use serde_json::json;
use wordcraft_ui_egui::{WordApp, i18n, os_window};

const APP_NAME: &str = "WordCraft";
const ABOUT: &str = "About WordCraft";
const QUIT: &str = "Quit WordCraft";

/// The application menu, with `tr` the translation of an English string.
pub(super) fn layout(tr: &dyn Fn(&'static str) -> String) -> Layout {
    layout_for(os_window::identity(), tr)
}

fn layout_for(identity: os_window::LaunchIdentity, tr: &dyn Fn(&'static str) -> String) -> Layout {
    let app_name = if identity == os_window::LaunchIdentity::Stable { os_window::name_for(identity) } else { APP_NAME };
    let product_label = |key| tr(key).replace(APP_NAME, app_name);
    let about = Item::new(CommandRef::with_params("ui.dialog", json!({"name": "about"})), product_label(ABOUT)).role(ItemRole::About);
    // Without its own Quit `mac_layout` adds one whose click only closes the root window: it must ask about every document.
    let quit = Item::new(CommandRef::new("ui.quit"), product_label(QUIT)).role(ItemRole::Quit);
    let bar = MenuBar::new(vec![Menu::new(app_name, vec![about.into(), quit.into()]).role(MenuRole::App)]);
    // `mac_layout` words About as the template; WordCraft's catalogs translate the whole label.
    let label = |s: &'static str| match s {
        "About {app}" => product_label(ABOUT),
        "Quit {app}" => product_label(QUIT),
        _ => tr(s),
    };
    let mut layout = mac_layout(&bar, &LayoutOptions::new(app_name).label(&label));
    // WordCraft's document menus live in its ribbon; keep only the application menu.
    layout.bar.menus.retain(|menu| menu.role == MenuRole::App);
    layout
}

fn lang(app: &WordApp) -> i18n::Lang {
    i18n::Lang::from_pref(&app.ui.language)
}

fn layout_in(lang: i18n::Lang) -> Layout {
    layout(&|s| i18n::tr(lang, s).to_owned())
}

/// Commands that still run from the application menu while a modal dialog is open: `ui.quit` asks
/// about unsaved documents through `WordApp::quit`, matching the built-in Quit item and the Dock.
fn modal_rules() -> ModalRules {
    ModalRules::default().in_dialogs(["ui.quit"])
}

pub(super) fn install(ctx: &egui::Context, app: &WordApp) -> Option<NativeMenu> {
    let mut menu = craft::menu::mac::install(ctx, &layout_in(lang(app)).bar);
    if let Some(menu) = &mut menu {
        menu.set_modal_rules(modal_rules());
    } else {
        log::warn!("the WordCraft application menu could not be installed");
    }
    menu
}

pub(super) fn update(menu: &mut NativeMenu, app: &mut WordApp, ctx: &egui::Context) {
    menu.set_modal_rules(modal_rules());
    menu.set_gate(Gate::default().modal(app.dialog_host_mut().shows_modal()));
    for command in menu.take_clicks(ctx) {
        if let Err(error) = app.run(&command.id, command.params) {
            log::warn!("application menu: {error}");
        }
    }
    menu.set_gate(Gate::default().modal(app.dialog_host_mut().shows_modal()));
    let lang = lang(app);
    for clash in menu.sync_with(lang.code(), || layout_in(lang)) {
        log::warn!("application menu: {clash:?}");
    }
}

#[cfg(test)]
#[derive(Default)]
pub(super) struct FakeBackend {
    pub(super) synced: std::rc::Rc<std::cell::RefCell<Vec<MenuBar>>>,
    pub(super) events: std::rc::Rc<std::cell::RefCell<Vec<craft::menu::Event>>>,
    pub(super) dispatch: std::rc::Rc<std::cell::RefCell<Option<craft::menu::Dispatch>>>,
}

#[cfg(test)]
impl craft::menu::Backend for FakeBackend {
    fn sync(&mut self, bar: &MenuBar) {
        self.synced.borrow_mut().push(bar.clone());
    }

    fn attach(&mut self, dispatch: craft::menu::Dispatch) {
        *self.dispatch.borrow_mut() = Some(dispatch);
    }

    fn drain(&mut self) -> Vec<craft::menu::Event> {
        std::mem::take(&mut *self.events.borrow_mut())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The catalogs translate "About WordCraft" and have no "About {app}" row.
    #[test]
    fn about_shows_the_catalogs_translation() {
        let translate = |s: &'static str| if s == "About WordCraft" { "Über WordCraft".to_owned() } else { s.to_owned() };
        let layout = layout_for(os_window::LaunchIdentity::Stable, &translate);
        let about = layout.bar.items().into_iter().find(|item| item.role == Some(ItemRole::About)).unwrap();
        assert_eq!(about.label, "Über SigmaWriter");
    }

    /// ⌘Q and the menu's Quit run `ui.quit`, which asks about unsaved documents; craft's built-in Quit only closes the root window (#8709).
    #[test]
    fn quit_runs_the_command_that_asks_about_documents() {
        let layout = layout(&|s| s.to_owned());
        let quit = layout.bar.items().into_iter().find(|item| item.role == Some(ItemRole::Quit)).unwrap();
        assert_eq!(quit.command.id, "ui.quit");
    }

    /// Quit stays enabled while a modal dialog is open, and both a menu click and ⌘Q pass the gate (#8792).
    #[test]
    fn quit_stays_enabled_and_runs_under_modal_rules() {
        let fake = FakeBackend::default();
        let synced = fake.synced.clone();
        let events = fake.events.clone();
        let dispatch_cell = fake.dispatch.clone();
        let mut menu = NativeMenu::new(Box::new(fake));
        menu.set_modal_rules(modal_rules());
        menu.set_gate(Gate::default().modal(true));
        let ctx = egui::Context::default();
        menu.sync_with("en", || layout(&|s| s.to_owned()));

        let bar = synced.borrow();
        let last = bar.last().unwrap();
        let about = last.items().into_iter().find(|item| item.role == Some(ItemRole::About)).unwrap().clone();
        let quit = last.items().into_iter().find(|item| item.role == Some(ItemRole::Quit)).unwrap().clone();
        drop(bar);

        assert!(!about.enabled, "About is greyed while a modal dialog is open");
        assert!(quit.enabled, "Quit stays enabled while a modal dialog is open");

        let dispatch = dispatch_cell.borrow().as_ref().unwrap().clone();
        let cmd_q = quit.shortcut.unwrap();
        events.borrow_mut().extend([
            dispatch.chosen(&about.command, about.shortcut.as_ref(), about.layout_shortcut, false, Default::default(), None),
            dispatch.chosen(&quit.command, Some(&cmd_q), quit.layout_shortcut, false, Default::default(), None),
            dispatch.chosen(&quit.command, Some(&cmd_q), quit.layout_shortcut, true, cmd_q.mods, None),
        ]);
        menu.poll(&ctx);
        assert_eq!(menu.take_clicks(&ctx), vec![quit.command.clone(), quit.command]);
    }
}
