//! Tools › Customize Keyboard (#368; File › Options › Keyboard shortcuts, command search): the framework's
//! shortcuts dialog in its command-list layout (Categories beside Commands, the command's keys, the New Shortcut
//! recorder, the holder line, Assign and Remove). Each edit applies at once, so there is no Cancel; the edits
//! reach the session's keymap in `settle`, and the hub saves the preferences. Every change a script makes goes
//! through `tools.customizeKeyboard`, so agents get the same result without the dialog.

use craft::keymap::{Binding, CommandDef, CommandRef, ConflictKind, Keymap, Overrides};
use craft::menu::shortcuts::{Area, DialogState, Layout, Options, Outcome, ShortcutsDialog};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, FieldRefusal, StackDialog, dialog_id};
use egui::{Context, Ui};
use serde_json::{Value, json};
use wordcraft_engine::ribbon::{CONTEXTUAL_TABS, TABS};

use super::host::{DialogHooks, Settle, open_with};
use crate::WordApp;

/// The name the dialog opens under (dg.A2) and the key of its id.
const KEY: &str = "customizeKeyboard";

/// The fields automation may set; the rest of the dialog's report is read only.
const SETTABLE: [&str; 6] = ["search", "area", "command", "pressed", "assign", "remove"];

/// The dialog: the keymap it edits, the framework dialog's state and what `settle` still has to copy to the session.
pub(crate) struct CustomizeKeyboardDialog {
    /// The board's keymap, cloned on the first pass (it needs the context's command board).
    keymap: Option<Keymap>,
    state: DialogState,
    /// Fields set by automation, applied on the next pass: the framework applies them through a `Ui`.
    sets: Vec<(String, Value)>,
    /// The overrides after the last edit, until `settle` has copied them to the session.
    pending: Option<Overrides>,
}

impl CustomizeKeyboardDialog {
    /// A dialog that has not shown yet.
    pub(crate) fn new() -> Self {
        CustomizeKeyboardDialog { keymap: None, state: DialogState::new(), sets: Vec::new(), pending: None }
    }

    /// The overrides to hand to `settle` now, once.
    fn take_pending(&mut self) -> Option<Overrides> {
        self.pending.take()
    }
}

/// Only combinations with Mod, Ctrl or Alt, or function keys, can be assigned from the dialog (plain letters and
/// Shift+letter type text).
fn assignable(binding: &Binding) -> bool {
    let chord = &binding.trigger.chord;
    chord.mods.cmd || chord.mods.ctrl || chord.mods.alt || chord.is_function_key()
}

fn tab_with(def: &CommandDef, linked_tab: impl FnOnce(&str) -> Option<&'static str>) -> &str {
    def.paths.first().and_then(|path| path.first()).map(String::as_str).or_else(|| linked_tab(&def.command.id)).unwrap_or_default()
}

/// The ribbon tab a command lives on, in English (the first part of its path).
fn tab(def: &CommandDef) -> &str {
    tab_with(def, crate::app::command_board::linked_command_tab)
}

/// Tabs that come up with the selection or a view, besides the engine's contextual ones; they share one Categories entry.
const EXTRA_CONTEXT_TABS: [&str; 4] = ["Header & Footer", "Outlining", "Reading", "Read Mode"];

fn in_tab<const N: usize>(def: &CommandDef) -> bool {
    tab(def) == TABS[N]
}

fn in_context_tab(def: &CommandDef) -> bool {
    CONTEXTUAL_TABS.contains(&tab(def)) || EXTRA_CONTEXT_TABS.contains(&tab(def))
}

fn in_no_tab(def: &CommandDef) -> bool {
    !TABS.contains(&tab(def)) && !in_context_tab(def)
}

/// One filter per entry of `TABS` (the array's length makes the compiler check it).
const TAB_FILTERS: [fn(&CommandDef) -> bool; TABS.len()] = [
    in_tab::<0>,
    in_tab::<1>,
    in_tab::<2>,
    in_tab::<3>,
    in_tab::<4>,
    in_tab::<5>,
    in_tab::<6>,
    in_tab::<7>,
    in_tab::<8>,
    in_tab::<9>,
    in_tab::<10>,
    in_tab::<11>,
    in_tab::<12>,
];

/// Categories as Word lists them: the ribbon tabs (not the framework's menu and panel ids), the contextual tabs, the
/// rest, then All Commands.
fn areas() -> Vec<Area> {
    // The shortcuts dialog translates each category label when it draws the list.
    let mut areas: Vec<Area> = TABS.iter().copied().zip(TAB_FILTERS).map(|(name, rows)| Area::new(name, name, rows)).collect();
    areas.push(Area::new("Contextual Tabs", "Contextual Tabs", in_context_tab));
    areas.push(Area::new("Other", "Other", in_no_tab));
    areas.push(Area::new("All Commands", "All Commands", |_| true));
    areas
}

/// Whether WordCraft handles `def`, a command of a linked library. The board loads the command set of every linked
/// library, also for tools that WordCraft doesn't have, such as blend modes. The runtime handles the `window.` commands,
/// the page and the text fields the edits, and the controls that WordCraft shows the rest.
fn used_here(def: &CommandDef) -> bool {
    use craft::ui::canvas::ViewCommands::{self, ActualPixels, FillScreen, FitOnScreen, TwoHundredPercent, ZoomIn, ZoomOut};
    use craft::ui::patterns::dock::PaneCommands::{self, Close, Float, MoveToEnd, MoveToStart};
    use craft::ui::runtime::commands::{CommandSet as _, EditCommands, ToolWindowCommand};
    use craft::ui::shell::ScreenModeCommands;
    use craft::ui::shell::StartRecentCommands::{self, Clear, Open, Remove};

    let command = &def.command;
    // PageView takes the canvas's zoom and position, not its rotation. It supplies no layers, artboard or print resolution.
    if let Some(view) = ViewCommands::from_ref(command) {
        return matches!(view, ZoomIn | ZoomOut | FitOnScreen | FillScreen | ActualPixels | TwoHundredPercent);
    }
    // WordCraft opens no tool windows, and on the page only its own Delete (`text.delete`) deletes.
    (command.id.starts_with("window.") && ToolWindowCommand::from_ref(command).is_none())
        || EditCommands::from_ref(command).is_some_and(|edit| edit != EditCommands::Delete)
        || def.scope.as_str() == crate::backstage::scope().name()
        || matches!(StartRecentCommands::from_ref(command), Some(Open | Remove | Clear))
        || matches!(PaneCommands::from_ref(command), Some(MoveToStart | MoveToEnd | Float | Close))
        || ScreenModeCommands::from_ref(command).is_some_and(|mode| mode != ScreenModeCommands::FullScreen)
}

/// Whether the dialog lists `def`: every command of the session's catalog, disabled ones too, and the linked commands
/// that WordCraft handles. A session command with a linked command's id has the linked definition on the board, so it
/// counts as that one. This filters the rows, not the keymap: a key saved for a hidden command still counts in
/// conflicts and Undo.
fn visible(def: &CommandDef) -> bool {
    use std::collections::HashSet;
    use std::sync::LazyLock;

    static HIDDEN: LazyLock<HashSet<String>> = LazyLock::new(|| {
        craft::ui::runtime::commands::sets()
            .into_iter()
            .flat_map(|set| (set.defs)().unwrap_or_default())
            .filter(|def| !used_here(def))
            .map(|def| def.command.id)
            .collect()
    });
    !HIDDEN.contains(&def.command.id)
}

/// Assign already takes a key from a command in the same scope. On the page, the canvas gets a key before the
/// window, and both get it before the application. If a hidden command would take the new key first, its row is
/// no longer there for Remove. Release just that saved binding in the same Undo step.
fn reclaim_hidden_shadows(map: &mut Keymap, command: &CommandRef, before: &Keymap) {
    use craft::keymap::{Active, Scope};
    use craft::ui::canvas::ViewCommands;
    use craft::ui::runtime::commands::CommandSet as _;
    use craft::ui::shell::ScreenModeCommands;

    let Some(target) = before.bindable(command) else { return };
    let old = before.bindings(command);
    let page = Active::panel(ViewCommands::SCOPE.name());
    let window = ScreenModeCommands::SCOPE.name();
    let rank = |scope: &Scope| before.scopes().rank_nested(scope, &page, &[window]);
    for conflict in map.conflicts_with(command) {
        if conflict.kind != ConflictKind::Shadow || old.contains(&conflict.a.1) {
            continue;
        }
        let scope = conflict.a.1.scope_or(&target.scope);
        if !scope.is_app() && scope.as_str() != window {
            continue;
        }
        let (holder, binding) = conflict.b;
        if before.overrides().get(&holder.key()).is_some()
            && let Some(def) = before.bindable(&holder)
            && !visible(def)
            && let Some(priority) = rank(scope)
            && rank(binding.scope_or(&def.scope)).is_some_and(|r| r < priority)
        {
            map.remove(&holder, &binding);
        }
    }
}

/// The framework dialog's options: the command-list layout, sorted by label, with the assign rule above.
fn options() -> Options {
    Options::default().with(|o| {
        o.layout = Layout::CommandLists;
        o.sort_by_label = true;
        o.own_areas = true;
        o.visible = Some(visible);
        o.after_edit = Some(Box::new(reclaim_hidden_shadows));
        o.size = Some(egui::vec2(720.0, 700.0));
        o.areas = areas();
        o.title = Some(tl!("Customize Keyboard").to_string());
        o.accept = Some(Box::new(|def: &CommandDef, binding: &Binding| {
            // Go to Conflict can select the old holder of a saved shortcut even when its row is hidden.
            if !visible(def) {
                return Err(tl!("This command is not available in WordCraft.").to_string());
            }
            if assignable(binding) { Ok(()) } else { Err(tl!("Use a key combination with Ctrl, Alt or a function key.").to_string()) }
        }));
    })
}

impl StackDialog for CustomizeKeyboardDialog {
    /// The overrides when the dialog closed, so the last edits reach the session even in the pass it closes.
    type Result = Option<Overrides>;

    fn id(&self) -> DialogId {
        dialog_id(KEY)
    }

    fn key(&self) -> Option<&str> {
        Some(KEY)
    }

    fn show(&mut self, ui: &mut Ui, _stack: &DialogStack) -> Option<DialogResult<Option<Overrides>>> {
        if self.keymap.is_none() {
            // PLAN: assumed `craft::ui::runtime::commands::keymap(&Context) -> Option<Arc<Keymap>>` (chrome-w6, ch.C22)
            self.keymap = craft::ui::runtime::commands::keymap(ui.ctx()).map(|board| (*board).clone());
        }
        let Some(keymap) = self.keymap.as_mut() else {
            // Without the command board there is no catalog to list.
            return Some(DialogResult::Cancel);
        };
        let options = options();
        // A frame can run two passes: the queue is taken once, so a second pass applies nothing twice.
        for (field, value) in std::mem::take(&mut self.sets) {
            // PLAN: a refused value is dropped; `StackDialog::set_json_field` has no `Ui` to answer with, so it validates
            // the name and the command only.
            let _ = ShortcutsDialog::new(keymap).options(&options).set_json_field(ui, &mut self.state, &field, &value);
        }
        let shown = ShortcutsDialog::new(keymap).options(&options).show(ui, &mut self.state);
        match shown.outcome {
            Some(Outcome::Changed) => {
                self.pending = Some(keymap.overrides().clone());
                None
            }
            Some(Outcome::Ok | Outcome::Cancel) => Some(DialogResult::Ok(Some(keymap.overrides().clone()))),
            _ if !self.state.is_open() => Some(DialogResult::Ok(Some(keymap.overrides().clone()))),
            _ => None,
        }
    }

    fn json_fields(&self) -> Option<Value> {
        let snapshot = self.state.snapshot(self.keymap.as_ref()?)?;
        Some(json!({
            "search": snapshot.query,
            "area": snapshot.area,
            "command": snapshot.selected.map(|command| command.key().to_string()),
            "pressed": snapshot.pressed,
            "holder": snapshot.holders.iter().map(|command| command.key().to_string()).collect::<Vec<_>>(),
        }))
    }

    fn set_json_field(&mut self, ctx: &Context, field: &str, value: Value) -> Result<(), String> {
        // The framework selects any id of the keymap, also one whose row is hidden.
        if field == "command" {
            let board = craft::ui::runtime::commands::keymap(ctx);
            let map = self.keymap.as_ref().or(board.as_deref());
            let command = value.as_str().and_then(CommandRef::parse_key);
            if !command.and_then(|c| map?.bindable(&c)).is_some_and(visible) {
                return Err(FieldRefusal::Rejects(&value).message(field));
            }
        }
        // Go to Conflict may have left a hidden command selected, whose assignment `accept` refuses. Refuse it here, so
        // that nothing else in its batch takes effect either. A command still in the queue has passed the check above.
        if field == "assign"
            && value.as_bool() == Some(true)
            && !self.sets.iter().any(|(name, _)| name == "command")
            && let Some(map) = &self.keymap
            && let Some(command) = self.state.snapshot(map).and_then(|s| s.selected)
            && !map.bindable(&command).is_some_and(visible)
        {
            return Err(FieldRefusal::Inactive.message(field));
        }
        if field == "holder" {
            return Err(FieldRefusal::ReadOnly.message(field));
        }
        if !SETTABLE.contains(&field) {
            return Err(FieldRefusal::Unknown.message(field));
        }
        self.sets.push((field.to_owned(), value));
        Ok(())
    }

    fn set_json_fields(&mut self, ctx: &Context, fields: &[(String, Value)]) -> Result<(), String> {
        // The default sets the reported fields back, which doesn't take an Assign or a Remove out of the queue.
        let before = self.sets.len();
        for (field, value) in fields {
            if let Err(reason) = self.set_json_field(ctx, field, value.clone()) {
                self.sets.truncate(before);
                return Err(reason);
            }
        }
        Ok(())
    }
}

/// Copies the edits to the session's keymap, and drops the hook once the dialog has finished.
fn settle(app: &mut WordApp, _ctx: &Context, id: DialogId) -> Settle {
    let pending = app.dialog_host.get_mut_by_id::<CustomizeKeyboardDialog>(id).and_then(CustomizeKeyboardDialog::take_pending);
    if let Some(overrides) = pending {
        *app.session.keymap_mut() = overrides;
    }
    match app.dialog_host.take_by_id::<CustomizeKeyboardDialog>(id) {
        Some(result) => {
            if let Some(Some(overrides)) = result.ok() {
                *app.session.keymap_mut() = overrides;
            }
            Settle::Done
        }
        None => Settle::Keep,
    }
}

/// Opens the dialog (`customizeKeyboard`, dg.A2). It takes no parameters; a second open replaces the first.
pub(crate) fn open(app: &mut WordApp, _name: &str, _params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    Some(open_with(app, parent, CustomizeKeyboardDialog::new(), DialogHooks { prepare: None, settle }))
}

#[cfg(test)]
mod tests {
    use craft::keymap::{Binding, CommandRef};
    use craft::ui::dialog::dialog_id;
    use egui::accesskit::Role;
    use egui_kittest::kittest::{By, NodeT, Queryable};
    use serde_json::json;
    use wordcraft_engine::Session;

    use super::KEY;
    use crate::{Services, WordApp};

    fn app() -> WordApp {
        WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default())
    }

    /// The bindings the session's overrides give `id`; `None` when the command has no override.
    fn chords(app: &WordApp, id: &str) -> Option<Vec<Binding>> {
        app.session.keymap().get(id).map(|texts| texts.iter().map(|text| Binding::parse(text).unwrap()).collect())
    }

    /// #368: a chord assigned through `tools.customizeKeyboard` leaves its built-in holder and survives a restart
    /// (an app-level round trip of the preferences; the engine side is shell-w7's `user_keys_override_and_remove_built_ins`).
    #[test]
    fn customize_keyboard_opens_and_custom_keys_persist() {
        let mut a = app();
        a.run("tools.customizeKeyboard", json!({"assign": {"command": "format.italic", "key": "Mod+B"}})).unwrap();
        assert_eq!(chords(&a, "format.bold"), Some(Vec::new()), "bold lost its built-in chord");
        let italic = chords(&a, "format.italic").expect("italic has an override");
        // The framework keymap adds a chord to the command's keys (a command may hold several, as in Word), so Italic
        // keeps its own chord and holds the one taken from Bold besides it.
        assert!(italic.contains(&Binding::parse("Mod+B").unwrap()), "italic holds the chord taken from bold");
        assert!(italic.contains(&Binding::parse("Mod+I").unwrap()), "and keeps its own");
        assert_eq!(italic.len(), 2, "and nothing else");
        let saved = serde_json::to_string(&a.prefs()).unwrap();
        let mut b = app();
        b.apply_prefs(serde_json::from_str(&saved).unwrap());
        assert_eq!(chords(&b, "format.bold"), Some(Vec::new()));
        assert_eq!(chords(&b, "format.italic"), Some(italic));
    }

    /// #1905: a command with no shortcuts shows `None` in the Current shortcuts list, whereas a
    /// command with a built-in shortcut shows its binding instead of `None`.
    #[test]
    fn keys_list_without_shortcuts_says_none() {
        let mut a = app();
        super::open(&mut a, KEY, &json!({}), None).expect("dialog opens");
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|_| a);
        h.run_steps(2);

        let keymap = craft::ui::runtime::commands::keymap(&h.ctx).expect("command board installs a keymap");
        let unbound_id = h
            .state()
            .session
            .registry
            .all()
            .iter()
            .find(|spec| {
                let cmd = CommandRef::new(spec.id);
                keymap.bindable(&cmd).is_some() && keymap.bindings(&cmd).is_empty()
            })
            .map(|spec| spec.id.to_string())
            .expect("a bindable command with no built-in shortcut");
        assert!(!keymap.bindings(&CommandRef::new("format.bold")).is_empty(), "format.bold has a built-in shortcut");

        let dlg_id = dialog_id(KEY);
        let ctx = h.ctx.clone();
        let select = |h: &mut egui_kittest::Harness<'_, WordApp>, id: &str| {
            h.state_mut().dialog_host.set_json_field(&ctx, dlg_id, "command", json!(id)).expect("command field accepts id");
            h.run_steps(3);
            let selected = h
                .state()
                .dialog_host
                .open_dialogs()
                .into_iter()
                .find(|d| d.id == dlg_id)
                .and_then(|d| d.fields)
                .and_then(|fields| fields.get("command").and_then(|v| v.as_str()).map(str::to_owned));
            assert_eq!(selected.as_deref(), Some(id), "dialog selected {id}");
        };
        let keys_list_labels = |h: &egui_kittest::Harness<'_, WordApp>| -> Vec<String> {
            let list = h.get_by_role_and_label(Role::List, "Current shortcuts:");
            let list_id = list.accesskit_node().id();
            let rect = list.rect();
            h.query_all(By::new())
                .filter(|n| n.accesskit_node().id() != list_id && !n.accesskit_node().is_hidden() && n.accesskit_node().bounding_box().is_some())
                .filter(|n| rect.contains_rect(n.rect()))
                .filter_map(|n| n.accesskit_node().label())
                .collect()
        };

        // Positive contrast: a bound command lists its shortcut and does not show the empty `None` placeholder.
        select(&mut h, "format.bold");
        let bound_labels = keys_list_labels(&h);
        assert!(!bound_labels.is_empty(), "bound command lists its shortcut");
        assert!(!bound_labels.iter().any(|t| t == "None"), "bound command keys list does not say None: {bound_labels:?}");

        // Target behavior: an unbound command shows `None` inside the Current shortcuts list.
        select(&mut h, &unbound_id);
        let unbound_labels = keys_list_labels(&h);
        assert!(unbound_labels.iter().any(|t| t == "None"), "empty keys list says None: {unbound_labels:?}");
    }

    /// #7971: Categories are the ribbon tabs a command is on, not menu or panel ids; a command with no tab is under Other,
    /// and every command is under All Commands.
    #[test]
    fn categories_are_ribbon_tabs() {
        use craft::keymap::{CommandDef, Scope};
        let on = |path: &[&str]| {
            let mut def = CommandDef::new(CommandRef::new("x"), "X", Scope::app());
            if !path.is_empty() {
                def = def.with_path(path.iter().map(|part| part.to_string()).collect());
            }
            def
        };
        let areas = super::areas();
        let listing = |def: &CommandDef| areas.iter().filter(|a| (a.rows)(def)).map(|a| a.id).collect::<Vec<_>>();
        assert_eq!(listing(&on(&["Home", "Font"])), ["Home", "All Commands"]);
        assert_eq!(listing(&on(&["Help", "Support"])), ["Help", "All Commands"], "every ribbon tab has its entry");
        assert_eq!(listing(&on(&["Table Design", "Styles"])), ["Contextual Tabs", "All Commands"]);
        assert_eq!(listing(&on(&[])), ["Other", "All Commands"]);
        // Explicit paths still take precedence for linked commands, and unrelated pathless
        // commands never inherit a location from the edit set.
        let copy = CommandDef::new(CommandRef::new("edit.copy"), "Copy", Scope::app()).with_path(vec!["Insert".into()]);
        assert_eq!(listing(&copy), ["Insert", "All Commands"]);
        assert_eq!(listing(&CommandDef::new(CommandRef::new("format.bold"), "Bold", Scope::app())), ["Other", "All Commands"]);
        assert_eq!(areas.last().map(|a| a.id), Some("All Commands"), "All Commands comes last");
    }

    /// #8090 item 3: the pseudo locale adds a pair of markers per translation.
    #[test]
    fn customize_keyboard_translates_visible_categories_once() {
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|_| app());
        h.ctx.add_glyph_rasterizer(egui::GlyphRasterizer::new("wordcraft::customize_keyboard::pseudo_markers", |request| {
            matches!(request.cluster, "⟦" | "⟧").then(|| egui::RasterizedGlyph {
                bitmap: egui::GlyphBitmap {
                    image: egui::ColorImage::new([1, 1], vec![egui::Color32::WHITE]),
                    offset_px: egui::Vec2::ZERO,
                    is_color: false,
                },
                advance_px: request.font_size_px.max(1.0),
            })
        }));
        h.state_mut().ui.language = "pseudo".into();
        super::open(h.state_mut(), KEY, &json!({}), None).expect("dialog opens");
        h.run_steps(3);
        crate::i18n::apply_language(crate::i18n::Lang::EN);

        let list = h.get_by_role_and_label(Role::List, "⟦Categories:⟧").rect();
        let home_labels: Vec<_> = h
            .query_all_by_label_contains("Home")
            .filter(|node| !node.accesskit_node().is_hidden() && node.accesskit_node().bounding_box().is_some())
            .filter(|node| list.contains_rect(node.rect()))
            .filter_map(|node| node.accesskit_node().label())
            .collect();
        assert!(home_labels.iter().any(|label| label == "⟦Home⟧"), "{home_labels:?}");
        assert!(!home_labels.iter().any(|label| label == "⟦⟦Home⟧⟧"), "{home_labels:?}");
    }

    /// #9401 / #9183: a linked edit command's fallback tab comes from the registry location, so moving
    /// `edit.copy` to another tab in the registry moves its Customize Keyboard category too.
    #[test]
    fn linked_command_tab_follows_the_registry_location() {
        use craft::keymap::{CommandDef, Scope};
        use wordcraft_engine::{CommandSpec, Registry};

        let copy = CommandDef::new(CommandRef::new("edit.copy"), "Copy", Scope::app());
        let builtin = wordcraft_engine::cmd::registry();
        assert_eq!(super::tab_with(&copy, |id| crate::app::command_board::linked_command_tab_in(id, &builtin)), "Home");

        let moved_spec = builtin.get("edit.copy").expect("edit.copy in registry");
        let moved = Registry::new(vec![CommandSpec { location: "Review › Clipboard", ..*moved_spec }]);
        assert_eq!(super::tab_with(&copy, |id| crate::app::command_board::linked_command_tab_in(id, &moved)), "Review");
    }

    /// #7971: under another language, and for the SmartArt tab that shows as "Diagram Design", commands still land
    /// under their tab (the catalog keeps English paths; only the display is translated).
    #[test]
    fn commands_stay_under_their_tab_in_another_language() {
        let ctx = egui::Context::default();
        crate::i18n::fixture_host(&ctx, "x-fixture", "\tHome\tHome-FX\n\tFont\tFont-FX\n\tDiagram Design\tDiagram-FX\n");
        let mut a = app();
        let catalog = a.catalog().expect("catalog");
        let areas = super::areas();
        let under = |id: &str, area: &str| {
            let def = catalog.defs().iter().find(|def| def.command == CommandRef::new(id)).unwrap_or_else(|| panic!("{id} in catalog"));
            areas.iter().any(|a| a.id == area && (a.rows)(def))
        };
        assert!(under("format.bold", "Home"), "Bold is under Home in a translated interface");
        assert!(!under("format.bold", "Other"));
        let smart = a.session.registry.all().iter().find(|spec| spec.location.starts_with("SmartArt Design")).expect("a SmartArt command");
        assert!(under(smart.id, "Contextual Tabs") && !under(smart.id, "Other"), "{} is under the contextual tabs", smart.id);
    }

    #[test]
    fn unimplemented_commands_keep_their_catalog_categories_and_disabled_state() {
        let mut a = app();
        let _ = a.command_input();
        let catalog = a.catalog().expect("catalog");
        let areas = super::areas();

        for (id, tab, group, category) in [
            ("insert.video", "Insert", "Media", "Insert"),
            ("draw.inkToMath", "Draw", "Convert", "Draw"),
            ("view.readLayout", "Read Mode", "View", "Contextual Tabs"),
        ] {
            let command = CommandRef::new(id);
            assert!(a.session.registry.get(id).is_none(), "{id} is still unimplemented");
            let def = catalog.defs().iter().find(|def| def.command == command).unwrap_or_else(|| panic!("{id} in catalog"));
            assert_eq!(def.paths, [vec![tab.to_owned(), group.to_owned()]], "{id} keeps its full ribbon path");
            let categories: Vec<_> = areas.iter().filter(|area| (area.rows)(def)).map(|area| area.id).collect();
            assert_eq!(categories, [category, "All Commands"], "{id} is filed under its ribbon category");
            assert!(def.defaults.is_empty(), "{id} has no default chord");
            let state = a.command_states.get(&command);
            assert!(state.is_some_and(|state| !state.is_enabled()), "{id} publishes an explicit disabled state");
        }
    }

    /// #7971: the board's catalog files each engine command under its ribbon tab.
    #[test]
    fn catalog_paths_follow_the_ribbon_location() {
        let mut a = app();
        let catalog = a.catalog().expect("catalog");
        let bold = catalog.defs().iter().find(|def| def.command == CommandRef::new("format.bold")).expect("format.bold");
        assert_eq!(bold.paths.first().and_then(|p| p.first()).map(String::as_str), Some("Home"));
    }

    /// The shortcut capture field has a name and reports the combination it records.
    #[test]
    fn shortcut_capture_exposes_its_name_and_current_value() {
        use craft::ui::dialog::StackDialog;

        use super::CustomizeKeyboardDialog;

        let mut a = app();
        super::open(&mut a, KEY, &json!({}), None).expect("dialog opens");
        let mut h = crate::test_harness::builder().with_size(egui::vec2(800.0, 600.0)).build_eframe(|_| a);
        h.run_steps(2);

        let id = dialog_id(KEY);
        assert!(h.state().dialog_host.open_dialogs().iter().any(|d| d.id == id), "customizeKeyboard is open");

        let ctx = h.ctx.clone();
        h.state_mut().dialog_host.set_json_field(&ctx, id, "command", json!("format.bold")).unwrap();
        h.run_steps(2);

        let input = h.get_by_role_and_label(Role::Button, "New shortcut: None");
        assert_eq!(input.value().as_deref(), Some(""));
        input.click();
        h.run_steps(2);

        let rec = h.get_by_role_and_label(Role::Button, "New shortcut: press keys");
        assert!(rec.is_focused(), "recorder is focused before F6");

        // Regression test for #10053: F6 must be captured by the focused shortcut recorder instead
        // of being intercepted as pane-move by craft-libs' input hook.
        h.key_press(egui::Key::F6);
        h.run_steps(2);

        let fields = h.state().dialog_host.get_by_id::<CustomizeKeyboardDialog>(id).and_then(|d| d.json_fields()).unwrap();
        assert_eq!(fields["pressed"], "F6", "recorder exposed the captured shortcut in fields");
        let captured = h.get_by_role_and_label(Role::Button, "New shortcut: F6");
        assert_eq!(captured.value().as_deref(), Some("F6"));
    }

    type Keyboard = egui_kittest::Harness<'static, WordApp>;

    /// The dialog over the app's own window, as on Windows. The window's command board gives it its rows and keys.
    fn keyboard(mut a: WordApp) -> Keyboard {
        a.ui.language = "en".into();
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|_| a);
        craft::ui::testing::windows::set_os(&h.ctx, craft::host::target::Os::Windows);
        super::open(h.state_mut(), KEY, &json!({}), None).expect("dialog opens");
        h.run_steps(2);
        h
    }

    fn fields(h: &Keyboard) -> serde_json::Value {
        use craft::ui::dialog::StackDialog as _;
        h.state().dialog_host.get_by_id::<super::CustomizeKeyboardDialog>(dialog_id(KEY)).unwrap().json_fields().unwrap()
    }

    fn set(h: &mut Keyboard, field: &str, value: &str) {
        let ctx = h.ctx.clone();
        h.state_mut().dialog_host.set_json_field(&ctx, dialog_id(KEY), field, json!(value)).unwrap();
        h.run_steps(2);
    }

    fn click(h: &mut Keyboard, role: Role, label: &str) {
        h.get_by_role_and_label(role, label).click();
        h.run_steps(2);
    }

    /// How many rows are named `label` in the category that is shown.
    fn rows(h: &mut Keyboard, label: &str) -> usize {
        set(h, "search", label);
        h.query_all(By::new().role(Role::ListItem).label(label)).count()
    }

    /// A document with two matches for Find Next, the first one selected.
    fn two_matches() -> WordApp {
        let mut a = app();
        a.run("text.insert", json!({"text": "orbit moon orbit"})).unwrap();
        a.run("edit.find", json!({"text": "orbit"})).unwrap();
        a
    }

    fn press_shortcut(h: &mut Keyboard) {
        let (key, mods) = craft::keymap::Chord::parse("Ctrl+Alt+J").unwrap().to_egui_input(craft::host::target::Os::Windows);
        h.key_press_modifiers(mods, key);
        h.run_steps(2);
    }

    fn close_on_page(h: &mut Keyboard) {
        // The title bar's × has that name too, so take the footer's: the lower of the two.
        h.query_all_by_role_and_label(Role::Button, "Close")
            .filter(|node| !node.accesskit_node().is_hidden())
            .max_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
            .expect("footer Close")
            .click();
        h.run_steps(3);
        assert!(h.state().dialog_host.open_dialogs().is_empty());
        let ctx = h.ctx.clone();
        h.state_mut().canvas.focus_page(&ctx);
        h.run_steps(2);
        assert!(h.state().canvas.focused(&ctx));
    }

    fn selection_after_close_and_press(h: &mut Keyboard) -> (usize, usize) {
        close_on_page(h);
        let selected = |h: &Keyboard| {
            let (start, end) = h.state().session.sel.ordered();
            (start.off, end.off)
        };
        assert_eq!(selected(h), (0, 5));
        press_shortcut(h);
        selected(h)
    }

    /// Gives Ctrl+Alt+J to the first row named `label` in the category `area`. Returns how many rows have that name, and
    /// the command of the first one.
    fn assign_to_first(h: &mut Keyboard, area: &str, label: &str) -> (usize, serde_json::Value) {
        set(h, "area", area);
        let count = rows(h, label);
        h.query_all(By::new().role(Role::ListItem).label(label)).next().unwrap().click();
        h.run_steps(2);
        let command = fields(h)["command"].clone();
        click(h, Role::Button, "New shortcut: None");
        press_shortcut(h);
        click(h, Role::Button, "Assign");
        (count, command)
    }

    /// The first Find Next was a linked library's: a shortcut for it reported an unknown command.
    #[test]
    fn find_next_shortcut_selects_the_next_match() {
        let mut h = keyboard(two_matches());
        let row = assign_to_first(&mut h, "All Commands", "Find Next");
        assert_eq!((row, selection_after_close_and_press(&mut h)), ((1, json!("edit.findNext")), (11, 16)));
    }

    /// The shared Delete works in text fields. On the page it was as unknown as the linked Find Next.
    #[test]
    fn delete_shortcut_deletes_the_selection_on_the_page() {
        let mut h = keyboard(two_matches());
        let row = assign_to_first(&mut h, "Other", "Delete");
        let selection = selection_after_close_and_press(&mut h);
        let left = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).matches("orbit").count();
        assert_eq!((row, selection, left), ((1, json!("text.delete")), (0, 0), 1));
    }

    /// Give the command Ctrl+Alt+J, undo the whole edit in one step, then give it the key again.
    fn assign_again(a: WordApp, command: &str) -> Keyboard {
        let before = a.session.keymap().clone();
        let mut h = keyboard(a);
        set(&mut h, "command", command);
        set(&mut h, "pressed", "Ctrl+Alt+J");
        assert_eq!(h.state().session.keymap(), &before);
        click(&mut h, Role::Button, "Assign");
        assert!(chords(h.state(), command).unwrap().contains(&Binding::parse("Ctrl+Alt+J").unwrap()));
        let (key, mods) = craft::keymap::Chord::parse("Mod+Z").unwrap().to_egui_input(craft::host::target::Os::Windows);
        h.key_press_modifiers(mods, key);
        h.run_steps(3);
        assert_eq!(h.state().session.keymap(), &before, "Undo restores both commands");
        set(&mut h, "pressed", "Ctrl+Alt+J");
        click(&mut h, Role::Button, "Assign");
        h
    }

    #[test]
    fn a_saved_canvas_shortcut_does_not_shadow_a_new_page_key() {
        let mut a = two_matches();
        let old = "canvasView.reset_rotation";
        a.session.keymap_mut().insert(old, vec!["Ctrl+Alt+J".into(), "Ctrl+Alt+L".into()]);
        let mut h = assign_again(a, "edit.findNext");
        assert_eq!(selection_after_close_and_press(&mut h), (11, 16));
        assert_eq!(chords(h.state(), old), Some(vec![Binding::parse("Ctrl+Alt+L").unwrap()]));
    }

    /// The canvas gets a key before the enclosing window, not just before the application.
    #[test]
    fn focus_screen_mode_gets_its_new_key_on_the_page() {
        for saved in ["Ctrl+Alt+K", "Ctrl+Alt+J"] {
            let mut a = app();
            let old = "canvasView.reset_rotation";
            a.session.keymap_mut().insert(old, vec![saved.into(), "Ctrl+Alt+L".into()]);
            let mut remaining = chords(&a, old).unwrap();
            remaining.retain(|b| b != &Binding::parse("Ctrl+Alt+J").unwrap());
            let mut h = assign_again(a, "screenMode.focus");
            close_on_page(&mut h);
            assert!(!h.state().session.view.focus_mode);
            press_shortcut(&mut h);
            assert!(h.state().session.view.focus_mode, "Reset Rotation had {saved} and Ctrl+Alt+L");
            assert_eq!(chords(h.state(), old), Some(remaining));
        }
    }

    #[test]
    fn assigning_a_page_key_keeps_listed_shortcuts_and_unrelated_panels() {
        let mut a = app();
        let holders = ["canvasView.zoom_in", "pathsPanel.fill_path"];
        for holder in holders {
            a.session.keymap_mut().insert(holder, vec!["Ctrl+Alt+J".into()]);
        }
        let mut h = assign_again(a, "edit.findNext");
        close_on_page(&mut h);
        assert!(chords(h.state(), "edit.findNext").unwrap().contains(&Binding::parse("Ctrl+Alt+J").unwrap()));
        for holder in holders {
            assert_eq!(chords(h.state(), holder), Some(vec![Binding::parse("Ctrl+Alt+J").unwrap()]), "{holder}");
        }
    }

    #[test]
    fn rejected_batch_does_not_assign_a_shortcut() {
        let mut h = keyboard(app());
        set(&mut h, "command", "format.bold");
        let before = h.state().session.keymap().clone();
        let ctx = h.ctx.clone();
        let edits = [("pressed".into(), json!("Ctrl+Alt+J")), ("assign".into(), json!(true)), ("command".into(), json!("find.next"))];
        let result = h.state_mut().dialog_host.set_json_fields(&ctx, dialog_id(KEY), &edits);
        h.run_steps(2);
        assert_eq!(h.state().session.keymap(), &before);
        assert_eq!(fields(&h)["command"], "format.bold");
        assert!(result.is_err());
    }

    /// WordCraft's Find Next has taken Ctrl+Alt+J from the hidden one, which keeps Ctrl+Alt+L, and Go to Conflict has
    /// selected the hidden one.
    fn reclaimed_shortcut() -> Keyboard {
        let mut a = app();
        a.session.keymap_mut().insert("find.next", vec!["Ctrl+Alt+J".into(), "Ctrl+Alt+L".into()]);
        let mut h = keyboard(a);
        set(&mut h, "command", "edit.findNext");
        set(&mut h, "pressed", "Ctrl+Alt+J");
        assert_eq!(fields(&h)["holder"], json!(["find.next"]));
        click(&mut h, Role::Button, "Assign");
        assert!(chords(h.state(), "edit.findNext").unwrap().contains(&Binding::parse("Ctrl+Alt+J").unwrap()));
        assert_eq!(chords(h.state(), "find.next"), Some(vec![Binding::parse("Ctrl+Alt+L").unwrap()]));
        click(&mut h, Role::Button, "Go to Conflict");
        assert_eq!(fields(&h)["command"], "find.next");
        h
    }

    #[test]
    fn go_to_conflict_cannot_rebind_a_hidden_command() {
        let mut h = reclaimed_shortcut();
        let reclaimed = h.state().session.keymap().clone();
        set(&mut h, "pressed", "Ctrl+Alt+K");
        click(&mut h, Role::Button, "Assign");
        assert_eq!(h.state().session.keymap(), &reclaimed);
        assert!(h.query_all_by_label_contains("This command is not available in WordCraft.").any(|n| !n.accesskit_node().is_hidden()));
    }

    /// The fields of one request take effect together or not at all.
    #[test]
    fn a_refused_assignment_to_the_old_holder_does_not_remove_its_other_key() {
        let mut h = reclaimed_shortcut();
        let before = h.state().session.keymap().clone();
        let ctx = h.ctx.clone();
        let id = dialog_id(KEY);
        h.state_mut().dialog_host.set_json_field(&ctx, id, "search", json!("Bold")).unwrap();
        let edits = [("remove".into(), json!("Ctrl+Alt+L")), ("pressed".into(), json!("Ctrl+Alt+K")), ("assign".into(), json!(true))];
        let result = h.state_mut().dialog_host.set_json_fields(&ctx, id, &edits);
        h.run_steps(2);
        assert_eq!(h.state().session.keymap(), &before);
        assert_eq!(fields(&h)["search"], "Bold", "the request before the batch survives");
        assert!(result.is_err());

        // With a command that can have a key in the same request, the assignment goes through.
        let edits = [("command".into(), json!("format.bold")), ("pressed".into(), json!("Ctrl+Alt+K")), ("assign".into(), json!(true))];
        h.state_mut().dialog_host.set_json_fields(&ctx, id, &edits).unwrap();
        h.run_steps(2);
        assert!(chords(h.state(), "format.bold").unwrap().contains(&Binding::parse("Ctrl+Alt+K").unwrap()));
    }

    #[test]
    fn all_commands_keeps_wordcraft_underline_and_page_zoom() {
        let mut h = keyboard(app());
        set(&mut h, "area", "All Commands");
        assert_eq!(rows(&mut h, "Underline"), 1);
        click(&mut h, Role::ListItem, "Underline");
        assert_eq!(fields(&h)["command"], "format.underline");
        for label in ["Hand (Hold)", "Fit Artboard on Screen", "Fit Layer(s) on Screen"] {
            assert_eq!(rows(&mut h, label), 0, "{label}");
        }
        assert_eq!(rows(&mut h, "Fit on Screen"), 1);
    }

    #[test]
    fn other_keeps_window_navigation_but_not_unrelated_tools() {
        let mut h = keyboard(app());
        set(&mut h, "area", "Other");
        for label in ["Find Next", "Multiply", "2-up Vertical", "Fill Path…", "Resize Column…", "Next Tool Window"] {
            assert_eq!(rows(&mut h, label), 0, "{label}");
        }
        assert_eq!(rows(&mut h, "Next Pane"), 1);
        let ctx = h.ctx.clone();
        for value in [json!("find.next"), json!("missing.command"), json!(false)] {
            assert!(h.state_mut().dialog_host.set_json_field(&ctx, dialog_id(KEY), "command", value).is_err());
        }
    }

    #[test]
    fn a_session_command_can_still_be_selected() {
        let mut a = app();
        let mut specs = a.session.registry.all().to_vec();
        specs.push(wordcraft_engine::CommandSpec::new("test.ephemeral", "Ephemeral", "Home", |_, _| Ok(json!({}))));
        a.session.registry = std::sync::Arc::new(wordcraft_engine::Registry::new(specs));
        let mut h = keyboard(a);
        set(&mut h, "area", "Home");
        assert_eq!(rows(&mut h, "Ephemeral"), 1);
        set(&mut h, "command", "test.ephemeral");
        assert_eq!(fields(&h)["command"], "test.ephemeral");
    }

    #[test]
    fn linked_clipboard_commands_are_listed_once_under_home() {
        let mut a = app();
        a.ui.language = "en".into();
        let app_catalog = a.catalog().expect("app catalog");
        super::open(&mut a, KEY, &json!({}), None).expect("dialog opens");
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|_| a);
        h.run_steps(2);
        let keymap = craft::ui::runtime::commands::keymap(&h.ctx).expect("command board installs a keymap");
        let areas = super::areas();

        for (id, category, shortcut) in [
            ("edit.cut", "Home", "Mod+X"),
            ("edit.copy", "Home", "Mod+C"),
            ("edit.paste", "Home", "Mod+V"),
            ("edit.undo", "Other", "Mod+Z"),
            ("edit.redo", "Other", "Mod+Y"),
        ] {
            let command = CommandRef::new(id);
            assert!(app_catalog.defs().iter().all(|def| def.command != command), "{id} is owned by the linked set");
            let mut rows = keymap.catalog().iter().filter(|def| def.command == command);
            let row = rows.next().unwrap_or_else(|| panic!("{id} is listed"));
            assert!(rows.next().is_none(), "{id} is listed once");
            let categories: Vec<_> = areas.iter().filter(|area| (area.rows)(row)).map(|area| area.id).collect();
            assert_eq!(categories, [category, "All Commands"], "{id} is filed under the expected tab");
            let shortcut = Binding::parse(shortcut).unwrap();
            assert!(keymap.bindings(&command).iter().any(|binding| binding.trigger == shortcut.trigger), "{id} retains its shortcut");
        }
        let ctx = h.ctx.clone();
        let dlg = dialog_id(KEY);
        let set = |h: &mut egui_kittest::Harness<'_, WordApp>, field: &str, value: &str| {
            h.state_mut().dialog_host.set_json_field(&ctx, dlg, field, json!(value)).expect("dialog field");
            h.run_steps(2);
        };
        let copies = |h: &egui_kittest::Harness<'_, WordApp>| h.query_all(By::new().role(Role::ListItem).label("Copy")).count();
        set(&mut h, "search", "Copy");
        set(&mut h, "area", "Home");
        assert_eq!(copies(&h), 1, "Home shows exactly one Copy row in the dialog");
        set(&mut h, "area", "Other");
        assert_eq!(copies(&h), 0, "Other does not show Copy");
    }
}
