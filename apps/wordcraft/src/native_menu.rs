//! The macOS application and Window menus: the app menu uses the same About dialog as
//! File › About and guarded Quit, and the Window menu registers `NSApp.windowsMenu` so macOS
//! Move & Resize window tiling works.

use craft::menu::{Chord, CommandRef, Gate, Item, ItemRole, Layout, LayoutOptions, Menu, MenuBar, MenuRole, NativeMenu, mac_layout};
use serde_json::json;
use wordcraft_ui_egui::{WordApp, i18n};

const APP_NAME: &str = "WordCraft";
const ABOUT: &str = "About WordCraft";

/// The macOS App and Window menus, with `tr` the translation of an English string and `keys`
/// resolving shortcuts the app's keymap already binds (such as ⌘M for `para.indent`).
pub(super) fn layout_with(tr: &dyn Fn(&'static str) -> String, keys: &dyn Fn(&Chord) -> Option<CommandRef>) -> Layout {
    let about = Item::new(CommandRef::with_params("ui.dialog", json!({"name": "about"})), tr(ABOUT)).role(ItemRole::About);
    let bar = MenuBar::new(vec![Menu::new(APP_NAME, vec![about.into()]).role(MenuRole::App)]);
    // `mac_layout` words About as the template; WordCraft's catalogs translate the whole label.
    let label = |s: &'static str| tr(if s == "About {app}" { ABOUT } else { s });
    let mut layout = mac_layout(&bar, &LayoutOptions::new(APP_NAME).label(&label).keys(keys));
    // WordCraft's document menus live in its ribbon; keep only the application menu and the
    // macOS Window menu (registered as `windowsMenu` so Move & Resize window tiling works).
    layout.bar.menus.retain(|menu| matches!(menu.role, MenuRole::App | MenuRole::Window));
    layout
}

/// The macOS App and Window menus without runtime key overrides (for tests).
#[cfg(test)]
pub(super) fn layout(tr: &dyn Fn(&'static str) -> String) -> Layout {
    layout_with(tr, &|_| None)
}

fn lang(app: &WordApp) -> i18n::Lang {
    i18n::Lang::from_pref(&app.ui.language)
}

fn layout_in(lang: i18n::Lang, keys: &dyn Fn(&Chord) -> Option<CommandRef>) -> Layout {
    layout_with(&|s| i18n::tr(lang, s).to_owned(), keys)
}

pub(super) fn install(ctx: &egui::Context, app: &WordApp) -> Option<NativeMenu> {
    let layout = layout_in(lang(app), &|chord| craft::ui::runtime::commands::holder(ctx, chord));
    if let Some(menu) = craft::menu::mac::install(ctx, &layout.bar) {
        return Some(menu);
    }
    log::warn!("macOS menu bar: could not install Window menu; falling back to app menu only");
    if let Err(e) = craft::menu::mac::install_app_menu(ctx, APP_NAME) {
        log::warn!("app menu: kept winit's Quit, which ends the app without asking: {e}");
    }
    None
}

pub(super) fn update(menu: &mut NativeMenu, app: &mut WordApp, ctx: &egui::Context) {
    menu.set_gate(Gate::default().modal(app.dialog_host_mut().shows_modal()));
    for command in menu.take_clicks(ctx) {
        if let Err(error) = app.run(&command.id, command.params) {
            log::warn!("application menu: {error}");
        }
    }
    menu.set_gate(Gate::default().modal(app.dialog_host_mut().shows_modal()));
    let lang = lang(app);
    let keymap = craft::ui::runtime::commands::keymap_generation(ctx);
    for clash in menu.sync_with(&(lang.code(), keymap), || layout_in(lang, &|chord| craft::ui::runtime::commands::holder(ctx, chord))) {
        log::warn!("application menu: {clash:?}");
    }
}

#[cfg(test)]
mod tests {
    use craft::menu::{Builtin, Node, Standard};

    use super::*;

    /// The catalogs translate "About WordCraft" and have no "About {app}" row.
    #[test]
    fn about_shows_the_catalogs_translation() {
        let translate = |s: &'static str| if s == "About WordCraft" { "Über WordCraft".to_owned() } else { s.to_owned() };
        let layout = layout(&translate);
        let about = layout.bar.items().into_iter().find(|item| item.role == Some(ItemRole::About)).unwrap();
        assert_eq!(about.label, "Über WordCraft");
    }

    #[test]
    fn macos_menu_includes_app_menu_and_window_menu() {
        let layout = layout(&str::to_owned);
        assert!(layout.clashes.is_empty(), "unexpected shortcut clashes: {:?}", layout.clashes);

        let app_menu = layout.bar.menu(MenuRole::App).expect("macOS menu bar has an App menu");
        assert!(
            app_menu.children.iter().any(|n| matches!(n, Node::Item(it) if Builtin::of(&it.command) == Some(Builtin::Quit))),
            "App menu keeps craft-menu's guarded Quit item"
        );
        assert!(
            app_menu.children.iter().any(|n| matches!(
                n,
                Node::Item(it) if it.role == Some(ItemRole::About)
                    && it.command.id == "ui.dialog"
                    && it.command.params == json!({"name": "about"})
            )),
            "App menu keeps About WordCraft"
        );

        let window_menu = layout.bar.menu(MenuRole::Window).expect("macOS menu bar registers a Window menu for OS tiling");
        for kind in [Standard::Minimize, Standard::Zoom, Standard::BringAllToFront] {
            assert!(
                window_menu.children.iter().any(|n| matches!(n, Node::Standard { kind: k, .. } if *k == kind)),
                "Window menu missing standard item {kind:?}"
            );
        }
    }

    #[test]
    fn macos_menu_yields_cmd_m_to_para_indent_while_keeping_window_menu() {
        let cmd_m = Chord::parse("Cmd+M").unwrap();
        let ctrl_cmd_m = Chord::parse("Ctrl+Cmd+M").unwrap();
        let layout = layout_with(&str::to_owned, &|chord| (*chord == cmd_m).then(|| CommandRef::new("para.indent")));
        assert!(
            layout.clashes.iter().any(|c| c.shortcut == cmd_m && c.command == CommandRef::new("para.indent")),
            "expected Minimize clash to yield Cmd+M to para.indent: {:?}",
            layout.clashes
        );

        let window_menu = layout.bar.menu(MenuRole::Window).expect("macOS menu bar registers a Window menu for OS tiling");
        assert!(
            window_menu
                .children
                .iter()
                .any(|n| matches!(n, Node::Item(it) if Builtin::of(&it.command) == Some(Builtin::Minimize) && it.shortcut == Some(ctrl_cmd_m))),
            "Minimize moves to Ctrl+Cmd+M when para.indent owns Cmd+M"
        );
        assert!(
            !window_menu.children.iter().any(|n| matches!(n, Node::Standard { kind: Standard::Minimize, .. })),
            "Window menu omits predefined Cmd+M Minimize when para.indent owns Cmd+M"
        );
        for kind in [Standard::Zoom, Standard::BringAllToFront] {
            assert!(
                window_menu.children.iter().any(|n| matches!(n, Node::Standard { kind: k, .. } if *k == kind)),
                "Window menu missing standard item {kind:?}"
            );
        }
    }
}
