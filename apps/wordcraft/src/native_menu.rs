//! The macOS application and Edit menus, plus File when no document is open. About uses the same dialog as File › About; the Edit
//! menu exposes standard clipboard and editing actions so system tools like PopClip detect
//! Copy/Cut/Paste and macOS panels keep working (#7712).

use craft::keymap::{Chord, Key, Keymap, Mods};
use craft::menu::{CommandRef, Gate, Item, ItemRole, Layout, LayoutOptions, Menu, MenuBar, MenuRole, ModalRules, NativeMenu, Node, mac_layout};
#[cfg(target_os = "macos")]
use craft::ui::runtime::commands::ClipboardHandle;
use craft::ui::runtime::windows::KeyEquivalent;
#[cfg(target_os = "macos")]
use craft::ui::runtime::windows::WindowHost;
use serde_json::json;
#[cfg(target_os = "macos")]
use wordcraft_ui_egui::{WordApp, i18n};

const APP_NAME: &str = "WordCraft";
const ABOUT: &str = "About WordCraft";
const QUIT: &str = "Quit WordCraft";

/// Edit menu entries: `(command id, English label, default macOS chord)`.
const EDIT_ITEMS: [Option<(&str, &str, Option<Chord>)>; 9] = [
    Some(("edit.undo", "Undo", Some(Chord::new(Mods::CMD, Key::Z)))),
    Some(("edit.redo", "Redo", Some(Chord::new(Mods { shift: true, ..Mods::CMD }, Key::Z)))),
    None,
    Some(("edit.cut", "Cut", Some(Chord::new(Mods::CMD, Key::X)))),
    Some(("edit.copy", "Copy", Some(Chord::new(Mods::CMD, Key::C)))),
    Some(("edit.paste", "Paste", Some(Chord::new(Mods::CMD, Key::V)))),
    Some(("text.delete", "Delete", None)),
    None,
    Some(("select.all", "Select All", Some(Chord::new(Mods::CMD, Key::A)))),
];

/// Bitmask of enabled states for the 7 commands in [`EDIT_ITEMS`].
const ALL_EDIT_ENABLED: u8 = (1 << 7) - 1;

/// Whether a real text field (a dialog input, the navigation search box) has the keys. The document page does not
/// count: the framework treats it as a text editor (`WindowHost::typing` is true on it), but its Edit commands are
/// the engine's, run by id and enabled by the selection.
fn in_field(typing: bool, page_has_keys: bool) -> bool {
    typing && !page_has_keys
}

/// The enabled states of the commands in [`EDIT_ITEMS`]: all of them in a text field, which decides for itself, else
/// as `enabled` says of each command. In Read Mode the page ignores every editing key but Copy, so only Copy and
/// Select All stay on.
fn enabled_mask(field: bool, read_mode: bool, enabled: impl Fn(&str) -> bool) -> u8 {
    if field {
        return ALL_EDIT_ENABLED;
    }
    let mut mask = 0_u8;
    for (bit, (id, _, _)) in EDIT_ITEMS.into_iter().flatten().enumerate() {
        if enabled(id) && (!read_mode || matches!(id, "edit.copy" | "select.all")) {
            mask |= 1 << bit;
        }
    }
    mask
}

#[cfg(target_os = "macos")]
fn edit_enabled_mask(app: &WordApp, field: bool) -> u8 {
    enabled_mask(field, app.session.view.read_mode, |id| app.command_enabled(id))
}

fn edit_chords(keymap: Option<&Keymap>) -> [Option<Chord>; 7] {
    let mut chords = [None; 7];
    for (i, (id, _, default)) in EDIT_ITEMS.into_iter().flatten().enumerate() {
        chords[i] = keymap.map_or(default, |km| km.shown_chord(&CommandRef::new(id)));
    }
    chords
}

/// The application and Edit menus, with `tr` the translation of an English string.
#[cfg(test)]
pub(super) fn layout(tr: &dyn Fn(&'static str) -> String) -> Layout {
    layout_with(tr, ALL_EDIT_ENABLED, &edit_chords(None))
}

fn layout_with(tr: &dyn Fn(&'static str) -> String, enabled_mask: u8, chords: &[Option<Chord>; 7]) -> Layout {
    let about = Item::new(CommandRef::with_params("ui.dialog", json!({"name": "about"})), tr(ABOUT)).role(ItemRole::About);
    // Without its own Quit `mac_layout` adds one whose click only closes the root window: it must ask about every document.
    let quit = Item::new(CommandRef::new("ui.quit"), tr(QUIT)).role(ItemRole::Quit);
    let app_menu = Menu::new(APP_NAME, vec![about.into(), quit.into()]).role(MenuRole::App);

    let mut edit_children = Vec::with_capacity(EDIT_ITEMS.len());
    let mut bit = 0_usize;
    for entry in EDIT_ITEMS {
        match entry {
            None => edit_children.push(Node::Separator),
            Some((id, name, _)) => {
                let mut item = Item::new(CommandRef::new(id), tr(name)).enabled((enabled_mask & (1 << bit)) != 0);
                if let Some(chord) = chords[bit] {
                    item = item.shortcut(chord);
                }
                edit_children.push(item.into());
                bit += 1;
            }
        }
    }
    let edit_menu = Menu::new(tr("Edit"), edit_children).role(MenuRole::Edit);

    let bar = MenuBar::new(vec![app_menu, edit_menu]);
    // `mac_layout` words About as the template; WordCraft's catalogs translate the whole label.
    let label = |s: &'static str| {
        tr(match s {
            "About {app}" => ABOUT,
            "Quit {app}" => QUIT,
            s => s,
        })
    };
    let mut layout = mac_layout(&bar, &LayoutOptions::new(APP_NAME).label(&label));
    // WordCraft's document menus live in its ribbon; keep only the application and Edit menus.
    layout.bar.menus.retain(|menu| matches!(menu.role, MenuRole::App | MenuRole::Edit));
    layout
}

#[cfg(target_os = "macos")]
fn lang(app: &WordApp) -> i18n::Lang {
    i18n::Lang::from_pref(&app.ui.language)
}

/// Without a document there may be no window to receive shortcuts or display the ribbon.
/// Dispatch these as commands, including when AppKit invokes a key equivalent.
#[derive(Clone, Copy)]
struct EmptyFileMenu {
    close: bool,
    chords: [Option<Chord>; 3],
}

impl EmptyFileMenu {
    const ITEMS: [(&'static str, &'static str, Key); 3] =
        [("file.new", "New", Key::N), ("file.open", "Open…", Key::O), ("file.close", "Close", Key::W)];

    fn new(close: bool, keymap: Option<&Keymap>) -> Self {
        let chords = Self::ITEMS.map(|(id, _, key)| keymap.map_or(Some(Chord::new(Mods::CMD, key)), |km| km.shown_chord(&CommandRef::new(id))));
        Self { close, chords }
    }

    fn insert(self, layout: &mut Layout, tr: &dyn Fn(&'static str) -> String) {
        let mut children = Vec::new();
        for ((id, label, _), shortcut) in Self::ITEMS.into_iter().zip(self.chords) {
            let mut item = Item::new(CommandRef::new(id), tr(label)).enabled(id != "file.close" || self.close);
            item.shortcut = shortcut;
            item.layout_shortcut = true;
            children.push(item.into());
        }
        // Insert after mac_layout so it cannot append a second, system Close Window.
        layout.bar.menus.insert(1, Menu::new(tr("File"), children).role(MenuRole::File));
    }
}

#[cfg(target_os = "macos")]
fn layout_in(lang: i18n::Lang, enabled_mask: u8, chords: &[Option<Chord>; 7], empty: Option<EmptyFileMenu>) -> Layout {
    let tr = |s: &'static str| i18n::tr(lang, s).to_owned();
    let mut layout = layout_with(&tr, enabled_mask, chords);
    if let Some(file) = empty {
        file.insert(&mut layout, &tr);
    }
    layout
}

/// Commands that still run from the application menu while a modal dialog is open: `ui.quit` asks
/// about unsaved documents through `WordApp::quit`, matching the built-in Quit item and the Dock.
/// While a dialog's text field has focus (`field`), the Edit commands that [`field_input`] sends to
/// the field stay enabled too; document actions stay blocked. The revision differs per state so craft applies the change.
fn modal_rules(field: bool) -> ModalRules {
    let edit = EDIT_ITEMS.into_iter().flatten().map(|(id, ..)| id).filter(|id| field && field_input(id).is_some());
    ModalRules::default().in_dialogs(std::iter::once("ui.quit").chain(edit)).with_revision(u64::from(field))
}

/// What a focused text field gets for an Edit menu command.
#[derive(Debug, PartialEq)]
enum FieldInput {
    Key(KeyEquivalent),
    Paste,
}

/// The field input for an Edit menu command, by command id so it does not depend on the item's shortcut. Undo and Redo
/// are the fixed ⌘Z and ⇧⌘Z: egui's text edit undoes on those keys only, and craft's keymap never fires a text-editing
/// chord while a field has the keys (`TypingRule::fires`), so rebinding ⌘Z for Undo does not reach the field.
fn field_input(id: &str) -> Option<FieldInput> {
    let tap = |mods, key| FieldInput::Key(KeyEquivalent::Tap(Chord::new(mods, key)));
    Some(match id {
        "edit.cut" => FieldInput::Key(KeyEquivalent::Cut),
        "edit.copy" => FieldInput::Key(KeyEquivalent::Copy),
        "edit.paste" => FieldInput::Paste,
        "text.delete" => tap(Mods::NONE, Key::Delete),
        "edit.undo" => tap(Mods::CMD, Key::Z),
        "edit.redo" => tap(Mods { shift: true, ..Mods::CMD }, Key::Z),
        "select.all" => tap(Mods::CMD, Key::A),
        _ => return None,
    })
}

/// What an Edit menu command does: goes to the focused text field, or runs by id in the app.
#[derive(Debug, PartialEq)]
enum Route {
    Field(FieldInput),
    Command,
}

/// Where Edit menu command `id` goes. In a real field ([`in_field`]) it is the field's; with the page focused, or
/// nothing, it is the engine's command, so a rebound shortcut cannot change what the item does.
fn route(field: bool, id: &str) -> Route {
    match field.then(|| field_input(id)).flatten() {
        Some(input) => Route::Field(input),
        None => Route::Command,
    }
}

/// The command and parameters a click runs by id with the page focused. A menu click carries null params, but
/// `edit.paste` fills them from the system clipboard only when they are an object, as `run_fired` does for the ribbon
/// and shortcuts. While an equation is being edited, Delete is `equation.delete` (as the Delete key runs there) and
/// Paste is `equation.type` with the clipboard's text (as Cmd+V runs in `equation_input`), since `text.delete` and
/// `edit.paste` would leave the equation and act after it; if the clipboard has no text while editing an equation,
/// Paste does nothing rather than leaving the equation.
fn page_command(
    id: &str,
    params: serde_json::Value,
    editing_equation: bool,
    clipboard_text: impl FnOnce() -> Option<String>,
) -> Option<(String, serde_json::Value)> {
    if editing_equation && id == "edit.paste" {
        return clipboard_text().map(|text| ("equation.type".to_owned(), json!({"text": text})));
    }
    let params = if params.is_null() { json!({}) } else { params };
    let id = if editing_equation && id == "text.delete" { "equation.delete" } else { id };
    Some((id.to_owned(), params))
}

/// Whether a real text field has the keys in the window that has them. egui keeps focus per viewport and the menu is
/// updated in the root one, where a field focused in a document window does not show; the page, which the framework
/// counts as a text editor, is told apart by [`WordApp::page_has_keys`].
#[cfg(target_os = "macos")]
fn field_focused(ctx: &egui::Context, app: &WordApp) -> bool {
    let host = WindowHost::of(ctx);
    in_field(host.typing(), app.page_has_keys(host.key_window()))
}

/// Sends `input` to the window that has the keys, as craft's menu driver sends key equivalents and ⌘V.
#[cfg(target_os = "macos")]
fn send_to_field(ctx: &egui::Context, input: FieldInput) {
    let host = WindowHost::of(ctx);
    let window = host.key_window();
    match input {
        FieldInput::Key(equivalent) => host.key_equivalent(window, equivalent),
        FieldInput::Paste => ctx.send_viewport_cmd_to(window, egui::ViewportCommand::RequestPaste),
    }
    ctx.request_repaint_of(window);
}

#[cfg(target_os = "macos")]
pub(super) fn install(ctx: &egui::Context, app: &WordApp) -> Option<NativeMenu> {
    let keymap = craft::ui::runtime::commands::keymap(ctx);
    let field = field_focused(ctx, app);
    let enabled = edit_enabled_mask(app, field);
    let chords = edit_chords(keymap.as_deref());
    let empty = (!app.has_document()).then(|| EmptyFileMenu::new(app.can_close_empty_window(), keymap.as_deref()));
    let mut menu = craft::menu::mac::install(ctx, &layout_in(lang(app), enabled, &chords, empty).bar);
    if let Some(menu) = &mut menu {
        menu.set_modal_rules(modal_rules(field));
    } else {
        log::warn!("the WordCraft application menu could not be installed");
    }
    menu
}

#[cfg(target_os = "macos")]
pub(super) fn update(menu: &mut NativeMenu, app: &mut WordApp, ctx: &egui::Context) {
    let field = field_focused(ctx, app);
    menu.set_modal_rules(modal_rules(field));
    let gate = |app: &mut WordApp| Gate::default().modal(app.dialog_host_mut().shows_modal()).text_editing(field);
    menu.set_gate(gate(app));
    for command in menu.take_clicks(ctx) {
        // Editing commands act on a focused text field, whatever shortcut the item shows; with the page focused they run by id.
        if let Route::Field(input) = route(field, &command.id) {
            send_to_field(ctx, input);
            continue;
        }
        if let Some((id, params)) =
            page_command(&command.id, command.params, app.session.math.is_some(), || ClipboardHandle::of(ctx).read_text().ok().flatten())
            && let Err(error) = app.run(&id, params)
        {
            log::warn!("application menu: {error}");
        }
    }
    menu.set_gate(gate(app));
    let lang = lang(app);
    let enabled = edit_enabled_mask(app, field);
    let keymap = craft::ui::runtime::commands::keymap(ctx);
    let chords = edit_chords(keymap.as_deref());
    let empty = (!app.has_document()).then(|| EmptyFileMenu::new(app.can_close_empty_window(), keymap.as_deref()));
    for clash in
        menu.sync_with(&(lang.code(), enabled, chords, empty.map(|file| (file.close, file.chords))), || layout_in(lang, enabled, &chords, empty))
    {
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
        let layout = layout(&translate);
        let about = layout.bar.items().into_iter().find(|item| item.role == Some(ItemRole::About)).unwrap();
        assert_eq!(about.label, "Über WordCraft");
    }

    #[test]
    fn new_and_open_run_without_a_window_to_receive_keys() {
        let fake = FakeBackend::default();
        let events = fake.events.clone();
        let dispatch = fake.dispatch.clone();
        let mut menu = NativeMenu::new(Box::new(fake));
        let ctx = egui::Context::default();
        let tr = |s: &'static str| s.to_owned();
        let mut bar = layout(&tr);
        EmptyFileMenu::new(false, None).insert(&mut bar, &tr);
        let items = bar.bar.items();
        let dispatch = dispatch.borrow().as_ref().unwrap().clone();
        for key in [Key::N, Key::O] {
            let chord = Chord::new(Mods::CMD, key);
            let item = items.iter().find(|it| it.shortcut == Some(chord)).unwrap();
            events.borrow_mut().push(dispatch.chosen(&item.command, item.shortcut.as_ref(), item.layout_shortcut, true, chord.mods, None));
        }
        assert!(!items.iter().find(|it| it.command.id == "file.close").unwrap().enabled);
        menu.sync_with("empty", || bar);
        menu.poll(&ctx);
        assert_eq!(menu.take_clicks(&ctx), vec![CommandRef::new("file.new"), CommandRef::new("file.open")]);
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
        menu.set_modal_rules(modal_rules(false));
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

    /// While a dialog's text field has focus the Edit commands stay enabled and clickable under a modal; document actions and
    /// Edit commands without a focused field do not.
    #[test]
    fn edit_commands_pass_modal_rules_while_typing() {
        let click = |typing: bool, id: &str| {
            let fake = FakeBackend::default();
            let synced = fake.synced.clone();
            let events = fake.events.clone();
            let dispatch_cell = fake.dispatch.clone();
            let mut menu = NativeMenu::new(Box::new(fake));
            menu.set_modal_rules(modal_rules(typing));
            menu.set_gate(Gate::default().modal(true).text_editing(typing));
            let ctx = egui::Context::default();
            menu.sync_with("en", || layout(&|s| s.to_owned()));
            let bar = synced.borrow();
            let item = bar
                .last()
                .unwrap()
                .items()
                .into_iter()
                .find(|item| item.command.id == id || item.role == Some(ItemRole::About) && id == "about")
                .unwrap()
                .clone();
            drop(bar);
            let dispatch = dispatch_cell.borrow().as_ref().unwrap().clone();
            events.borrow_mut().push(
                // Without a shortcut the click stays a command click, as for Delete or a rebound Copy.
                dispatch.chosen(&item.command, None, false, false, Default::default(), None),
            );
            menu.poll(&ctx);
            (item.enabled, menu.take_clicks(&ctx).len() == 1)
        };
        for id in ["edit.copy", "edit.cut", "text.delete"] {
            assert_eq!(click(true, id), (true, true), "{id} runs while typing in a dialog");
        }
        assert_eq!(click(true, "about"), (false, false), "About stays blocked while typing in a dialog");
        assert_eq!(click(false, "text.delete"), (false, false), "Delete is blocked under a modal without a focused field");
    }

    /// The macOS menu bar exposes an Edit menu with standard clipboard/editing actions so system
    /// tools like PopClip detect Copy/Cut/Paste (#7712).
    #[test]
    fn edit_menu_exposes_clipboard_and_editing_actions() {
        let layout = layout(&|s| s.to_owned());
        let roles: Vec<_> = layout.bar.menus.iter().map(|m| m.role).collect();
        assert_eq!(roles, [MenuRole::App, MenuRole::Edit]);
        let edit = layout.bar.menus.iter().find(|m| m.role == MenuRole::Edit).unwrap();
        let ids: Vec<_> = edit
            .children
            .iter()
            .filter_map(|n| match n {
                Node::Item(it) => Some(it.command.id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(ids, ["edit.undo", "edit.redo", "edit.cut", "edit.copy", "edit.paste", "text.delete", "select.all"]);
    }

    /// Editing commands go to a focused field by command id, also Delete and unbound shortcuts, and other commands do not.
    #[test]
    fn editing_commands_target_the_field_by_id() {
        assert_eq!(field_input("edit.copy"), Some(FieldInput::Key(KeyEquivalent::Copy)));
        assert_eq!(field_input("edit.cut"), Some(FieldInput::Key(KeyEquivalent::Cut)));
        assert_eq!(field_input("edit.paste"), Some(FieldInput::Paste));
        assert_eq!(field_input("text.delete"), Some(FieldInput::Key(KeyEquivalent::Tap(Chord::new(Mods::NONE, Key::Delete)))));
        assert_eq!(field_input("file.save"), None);
    }

    /// The document page is a text editor to the framework, so `typing` is true on it, but it is not a field: Edit commands
    /// run by id (also with Undo's ⌘Z rebound, where a fixed ⌘Z would reach nothing), and Cut and Copy follow the selection.
    #[test]
    fn page_focus_is_not_a_text_field() {
        assert!(in_field(true, false), "a dialog's input is a field");
        assert!(!in_field(true, true), "the page is not");
        assert!(!in_field(false, false));

        let field = in_field(true, true);
        for id in ["edit.undo", "edit.redo", "edit.cut", "edit.copy", "edit.paste", "text.delete", "select.all"] {
            assert_eq!(route(field, id), Route::Command, "{id} runs by id with the page focused");
        }
        assert_eq!(route(true, "edit.undo"), Route::Field(FieldInput::Key(KeyEquivalent::Tap(Chord::new(Mods::CMD, Key::Z)))));
        assert_eq!(route(true, "file.save"), Route::Command);

        // Nothing selected: Cut and Copy are off, Undo is on; a real field leaves all on.
        let no_selection = |id: &str| id != "edit.cut" && id != "edit.copy";
        let mask = enabled_mask(field, false, no_selection);
        let on = |mask: u8, id: &str| {
            let bit = EDIT_ITEMS.into_iter().flatten().position(|(item, ..)| item == id).unwrap();
            mask & (1 << bit) != 0
        };
        assert!(!on(mask, "edit.cut") && !on(mask, "edit.copy"), "Cut and Copy need a selection on the page");
        assert!(on(mask, "edit.undo"));
        assert_eq!(enabled_mask(in_field(true, false), false, no_selection), ALL_EDIT_ENABLED);
    }

    /// In Read Mode only Copy and Select All stay enabled, as the page ignores the other editing keys.
    #[test]
    fn read_mode_greys_every_edit_item_but_copy_and_select_all() {
        let on = |mask: u8, id: &str| {
            let bit = EDIT_ITEMS.into_iter().flatten().position(|(item, ..)| item == id).unwrap();
            mask & (1 << bit) != 0
        };
        let mask = enabled_mask(false, true, |_| true);
        for (id, ..) in EDIT_ITEMS.into_iter().flatten() {
            assert_eq!(on(mask, id), matches!(id, "edit.copy" | "select.all"), "{id} in Read Mode");
        }
        assert_eq!(enabled_mask(false, false, |_| true), ALL_EDIT_ENABLED, "all stay on outside Read Mode");
    }

    /// A menu click's null params become `{}` so Paste reads the system clipboard, and Delete and Paste in an equation
    /// become `equation.delete` and `equation.type` (with clipboard text) so they stay inside the equation.
    #[test]
    fn page_clicks_get_object_params_and_equation_commands() {
        let (id, params) = page_command("edit.paste", serde_json::Value::Null, false, || None).unwrap();
        assert_eq!((id.as_str(), &params), ("edit.paste", &json!({})));
        assert_eq!(page_command("edit.copy", json!({"a": 1}), false, || None).unwrap().1, json!({"a": 1}), "given params are kept");

        assert_eq!(page_command("text.delete", json!({}), true, || None).unwrap().0, "equation.delete");
        assert_eq!(page_command("text.delete", json!({}), false, || None).unwrap().0, "text.delete");
        assert_eq!(page_command("edit.cut", json!({}), true, || None).unwrap().0, "edit.cut", "only Delete and Paste change in an equation");

        let (id, params) = page_command("edit.paste", serde_json::Value::Null, true, || Some("a/b".to_owned())).unwrap();
        assert_eq!((id.as_str(), &params), ("equation.type", &json!({"text": "a/b"})));
        assert_eq!(page_command("edit.paste", serde_json::Value::Null, true, || None), None);
    }

    /// Edit › Cut and Copy follow selection state and dispatch clicks to `WordApp::run` (#7712).
    #[test]
    fn edit_menu_tracks_selection_and_dispatches_copy() {
        let fake = FakeBackend::default();
        let synced = fake.synced.clone();
        let events = fake.events.clone();
        let dispatch_cell = fake.dispatch.clone();
        let mut menu = NativeMenu::new(Box::new(fake));
        let ctx = egui::Context::default();
        let chords = edit_chords(None);

        // With Cut (bit 2) and Copy (bit 3) disabled (no selection):
        let no_sel = ALL_EDIT_ENABLED & !(1 << 2) & !(1 << 3);
        menu.sync_with(&("en", no_sel, chords), || layout_with(&|s| s.to_owned(), no_sel, &chords));
        let bar = synced.borrow();
        let copy_off = bar.last().unwrap().items().into_iter().find(|it| it.command.id == "edit.copy").unwrap().clone();
        assert!(!copy_off.enabled);
        drop(bar);

        // With Cut and Copy enabled (text selected):
        menu.sync_with(&("en", ALL_EDIT_ENABLED, chords), || layout_with(&|s| s.to_owned(), ALL_EDIT_ENABLED, &chords));
        let bar = synced.borrow();
        let copy_on = bar.last().unwrap().items().into_iter().find(|it| it.command.id == "edit.copy").unwrap().clone();
        assert!(copy_on.enabled);
        drop(bar);

        let dispatch = dispatch_cell.borrow().as_ref().unwrap().clone();
        events.borrow_mut().push(dispatch.chosen(
            &copy_on.command,
            copy_on.shortcut.as_ref(),
            copy_on.layout_shortcut,
            false,
            Default::default(),
            None,
        ));
        menu.poll(&ctx);
        assert_eq!(menu.take_clicks(&ctx), vec![CommandRef::new("edit.copy")]);
    }
}
