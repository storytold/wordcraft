//! The Appearance menu in a ribbon button's menu: the rows of the shared `ThemeMenu` (mode radios, favourites, the Light
//! and Dark Theme submenus, Next Mode, Import, Appearance Settings) drawn as menu items that run `app.theme`.

use craft::menu::{ItemKind, Node, ThemeLabels, ThemeMenu};
use craft::ui::contract::{Props as _, Show as _};
use craft::ui::display::Divider;
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::runtime::env::Env;

use super::{Ui, WordApp};

/// The body of the Interface Theme button's menu.
pub(super) fn appearance_menu(ui: &mut Ui, app: &WordApp) {
    let labels = Env::of(ui).words::<ThemeLabels>();
    let favorites: Vec<_> = app.suite.client().accepted().favorites.iter().cloned().collect();
    let menu = ThemeMenu::of(&app.suite.themes(), app.suite.selection()).favorites(&favorites);
    show_nodes(ui, &menu.items(&labels));
}

/// Draws `nodes` as menu rows.
fn show_nodes(ui: &mut Ui, nodes: &[Node]) {
    for node in nodes {
        match node {
            Node::Item(item) => {
                let row = MenuItem::command(item.command.clone()).label(item.label.clone()).enabled(item.enabled);
                match item.kind {
                    ItemKind::Radio(on) => row.radio_mark(on).show(ui),
                    ItemKind::Check(on) => row.check(on).show(ui),
                    _ => row.show(ui),
                };
            }
            Node::Separator => {
                Divider::horizontal().show(ui);
            }
            Node::Heading(label) => {
                MenuItem::heading(label.clone()).show(ui);
            }
            Node::Submenu { label, children, enabled, .. } => {
                Menu::submenu_row_enabled(ui, label.clone(), *enabled, |ui, _| show_nodes(ui, children));
            }
            _ => {}
        }
    }
}
