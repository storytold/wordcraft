//! The app's side of the framework command runtime: the catalog of commands and their default
//! chords, the per-frame state (enabled, checked, hint) and the running of what the runtime fired.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use craft::keymap::Overrides;
use craft::ui::runtime::commands::CommandSet as _;
use craft::ui::runtime::commands::{
    AppCatalog, Binding, CommandDef, CommandInput, CommandRef, CommandState, CommandStates, FireSource, Scope, TypingRule,
};
use craft::ui::runtime::frame::FrameOutput;

use super::{Value, WordApp, json};

/// A pointer release on the ribbon's Format Painter button, noted by the ribbon pass that drew it.
/// The button's command stays constant, so the originating window travels here, in release order,
/// and the app queue pairs each pointer-fired Format Painter command with the next one.
#[derive(Clone, Copy)]
pub(crate) struct RibbonPainterRelease {
    window: u64,
    double: bool,
}

impl RibbonPainterRelease {
    fn pending_key() -> egui::Id {
        egui::Id::unique("wc_ribbon_painter_releases")
    }
}

/// Whether command `id` can run now, and the engine's reason when it can't.
///
/// One rule for every surface: no document open (#1129) leaves only what opens one, Help and the
/// settings; engine commands answer for themselves; the interface commands that depend on state
/// (Zotero, link text box, crop) say so; every other `ui.*` command is enabled.
fn gate(app: &WordApp, id: &str) -> (bool, Option<&'static str>) {
    if !app.has_document() && !super::commands::works_without_document(id) {
        return (false, None);
    }
    match app.session.registry.get(id) {
        Some(_) => {
            let reason = app.session.why_disabled(id);
            (reason.is_none(), reason)
        }
        None if id.starts_with("ui.zotero.") => (app.zotero.busy.is_none() && !cfg!(target_arch = "wasm32"), None),
        None if id == "ui.linkTextBox" => (command_enabled(app, "shape.link"), None),
        None if id == "ui.crop" => (crate::crop::can_toggle(app), None),
        // While the mode is on the button stays live, so it can always turn the mode off.
        None if id == "ui.highlighter" => (app.canvas.highlighter.is_some() || command_enabled(app, "format.highlight"), None),
        None => (id.starts_with("ui."), None),
    }
}

/// Whether a command exists and is enabled.
pub(crate) fn command_enabled(app: &WordApp, id: &str) -> bool {
    gate(app, id).0
}

/// The interface commands whose enabled state depends on app state (`gate`): each has a catalog
/// entry without a chord and a command state, so bound controls resolve them like any command.
const GATED_UI_COMMANDS: &[(&str, &str)] = &[
    ("ui.crop", "Crop"),
    ("ui.linkTextBox", "Link Text Box"),
    ("ui.highlighter", "Text Highlight Color"),
    ("ui.citations.provider", "Zotero"),
    ("ui.zotero.addEditCitation", "Add/Edit Citation"),
    ("ui.zotero.addNote", "Add Note"),
    ("ui.zotero.addEditBibliography", "Add/Edit Bibliography"),
    ("ui.zotero.refresh", "Refresh"),
    ("ui.zotero.setDocPrefs", "Document Preferences"),
    ("ui.zotero.removeCodes", "Unlink Citations"),
];

/// Word feature catalog entries whose command is not yet registered in `registry`: each gets a
/// catalog entry with its ribbon path and no default chord, plus a disabled state until an engine
/// command takes its id.
fn unimplemented_catalog_commands(
    registry: &wordcraft_engine::Registry,
) -> impl Iterator<Item = (&'static str, &'static str, [&'static str; 2])> + '_ {
    let mut seen = HashSet::new();
    wordcraft_engine::catalog::CATALOG.lines().filter_map(move |line| {
        let mut parts = line.split('|');
        let tab = parts.next()?;
        let group = parts.next()?;
        let feature = parts.next()?;
        let id = parts.next()?;
        (registry.get(id).is_none() && seen.insert(id)).then_some((id, feature, [tab, group]))
    })
}

/// The default chords of an engine command: its `shortcut`, one binding per `" / "` piece.
fn default_bindings(shortcut: &str) -> impl Iterator<Item = Binding> + '_ {
    shortcut.split(" / ").filter(|piece| !piece.is_empty()).filter_map(|piece| Binding::parse(piece).ok())
}

/// The page view's canvas zoom and momentary-tool chords (Ctrl+=, Ctrl++, Ctrl+-, Ctrl+0, Ctrl+1,
/// Space, Ctrl/Cmd+Space, Alt+Space) are Word's Subscript, Superscript, optional hyphen, paragraph
/// spacing, typing and Clear Formatting (`format.resetChar`) chords; the page zooms with Ctrl+wheel
/// and the View tab, as the old app did, so the canvas's defaults are dropped and the app's
/// bindings take the keys.
///
/// The steps of the find bar (Ctrl+G, F3, Ctrl+Shift+G, Shift+F3) and the blend modes
/// (Alt+Shift+letter) come with the framework's libraries, and the app has neither: the keys are its
/// own Find Next, Change Case, Word Count, Insert Date Field and others, and on macOS
/// Option+Shift+letter types a character. Their defaults are dropped too (#11908).
fn with_word_chords(catalog: AppCatalog) -> AppCatalog {
    use craft::text::ui::find::FindStep;
    use craft::ui::canvas::{MomentaryCommands, ViewCommands};
    use craft::ui::patterns::blend_keys::BlendShortcut;
    use craft::ui::runtime::commands::CommandSet as _;
    [
        ViewCommands::ZoomIn.id(),
        ViewCommands::ZoomOut.id(),
        ViewCommands::FitOnScreen.id(),
        ViewCommands::ActualPixels.id(),
        MomentaryCommands::Hand.id(),
        MomentaryCommands::ZoomIn.id(),
        MomentaryCommands::ZoomOut.id(),
        MomentaryCommands::RotateView.id(),
        FindStep::Next.id(),
        FindStep::Previous.id(),
    ]
    .into_iter()
    .chain(BlendShortcut::ALL.map(BlendShortcut::id))
    .fold(catalog, |catalog, id| catalog.replace_defaults(id, Vec::new()))
}

/// Precomputed command references, translated hints, and last gate results for
/// [`WordApp::command_input`], rebuilt when the engine registry or interface language changes.
///
/// Every command's gate predicate still runs on every frame so enabled/disabled state is never
/// stale; only the per-frame `CATALOG.lines()` parsing, `i18n` hint formatting, and full
/// `CommandStates` map rebuild are skipped when nothing changed.
pub(crate) struct CommandStatesCache {
    registry: Arc<wordcraft_engine::Registry>,
    lang: &'static str,
    /// `(id, location, label, prebuilt CommandRef, last (enabled, reason))` for every registered
    /// engine command, in registry order.
    registered: Vec<(&'static str, &'static str, &'static str, CommandRef, Option<(bool, Option<&'static str>)>)>,
    /// `(id, prebuilt CommandRef, last enabled)` for gated `ui.*` commands.
    ui_commands: Vec<(&'static str, CommandRef, Option<bool>)>,
    /// `(id, prebuilt CommandRef, last enabled)` for unimplemented Word catalog commands.
    unimplemented: Vec<(&'static str, CommandRef, Option<bool>)>,
    /// Precomputed `CommandRef` and last enabled state for `ui.dialog {"name": "commands"}`.
    commands_dialog: (CommandRef, Option<bool>),
    /// Translated fallback hint shared by all unimplemented catalog commands.
    unavailable_hint: Option<Arc<str>>,
    /// Cached translated hints by `(spec index, disabled reason)` for the current language.
    hints: HashMap<(usize, Option<&'static str>), Option<Arc<str>>>,
}

impl CommandStatesCache {
    fn new(registry: Arc<wordcraft_engine::Registry>, lang: &'static str) -> Self {
        let registered = registry.all().iter().map(|spec| (spec.id, spec.location, spec.label, CommandRef::new(spec.id), None)).collect();
        let ui_commands = ["ui.collapseRibbon", "ui.resetInterfaceSize", "ui.print", "ui.printSubmit"]
            .into_iter()
            .chain(GATED_UI_COMMANDS.iter().map(|(id, _)| *id))
            .map(|id| (id, CommandRef::new(id), None))
            .collect();
        let unimplemented = unimplemented_catalog_commands(&registry).map(|(id, ..)| (id, CommandRef::new(id), None)).collect();
        let commands_dialog = (CommandRef::with_params("ui.dialog", json!({"name": "commands"})), None);
        let unavailable_hint = crate::widgets::command_hint("", "", Some("")).map(Arc::from);
        CommandStatesCache { registry, lang, registered, ui_commands, unimplemented, commands_dialog, unavailable_hint, hints: HashMap::new() }
    }

    fn matches(&self, registry: &Arc<wordcraft_engine::Registry>, lang: &'static str) -> bool {
        self.lang == lang && Arc::ptr_eq(&self.registry, registry)
    }

    fn hint_for(&mut self, idx: usize, location: &str, label: &str, reason: Option<&'static str>) -> Option<Arc<str>> {
        self.hints.entry((idx, reason)).or_insert_with(|| crate::widgets::command_hint(location, label, reason).map(Arc::from)).clone()
    }
}

/// Gate check for a command known to live in `app.session.registry` (skips the extra registry lookup).
fn gate_registered(app: &WordApp, id: &str) -> (bool, Option<&'static str>) {
    if !app.has_document() && !super::commands::works_without_document(id) {
        return (false, None);
    }
    let reason = app.session.why_disabled(id);
    (reason.is_none(), reason)
}

/// The framework edit commands the app's engine commands of the same id run through: the linked set owns their
/// definition, the engine owns their chords.
const LINKED_EDIT: [craft::ui::runtime::commands::EditCommands; 5] = {
    use craft::ui::runtime::commands::EditCommands::{Copy, Cut, Paste, Redo, Undo};
    [Cut, Copy, Paste, Undo, Redo]
};

/// Customize Keyboard's path fallback for commands defined by the framework, looking up `id` in `registry`.
pub(crate) fn linked_command_tab_in(id: &str, registry: &wordcraft_engine::Registry) -> Option<&'static str> {
    LINKED_EDIT
        .iter()
        .any(|command| command.id() == id)
        .then(|| registry.get(id).and_then(|spec| location_path(spec.location)).and_then(|path| path.first().copied()))
        .flatten()
}

/// Customize Keyboard's path fallback for commands defined by the framework. Its category
/// filters are function pointers, so keep only the built-in registry's linked tab names.
pub(crate) fn linked_command_tab(id: &str) -> Option<&'static str> {
    static TABS: std::sync::LazyLock<[(&'static str, Option<&'static str>); LINKED_EDIT.len()]> = std::sync::LazyLock::new(|| {
        let registry = wordcraft_engine::cmd::registry();
        LINKED_EDIT.map(|command| {
            let id = command.id();
            (id, linked_command_tab_in(id, &registry))
        })
    });
    TABS.iter().find(|(linked, _)| *linked == id).and_then(|(_, tab)| *tab)
}

/// The English parts of a registry `location` (`Home › Font`, split as `i18n::location` does); `None` for no place.
pub(crate) fn location_path(location: &str) -> Option<Vec<&str>> {
    let path: Vec<&str> = location.split(" › ").filter(|part| !part.is_empty()).collect();
    (!path.is_empty()).then_some(path)
}

impl WordApp {
    /// The app's commands as the keymap knows them: every engine command with its default
    /// chords, then the interface commands. The interface commands come last because a tie in the
    /// application scope goes to the first command in catalog order, so a chord the user bound to
    /// an engine command beats Ctrl+F1 (#1678).
    ///
    /// The catalog is rebuilt when the session holds another registry than the one it was built
    /// from. `None` only when the registry's rows cannot form a catalog (logged).
    pub(crate) fn catalog(&mut self) -> Option<AppCatalog> {
        let registry = self.session.registry.clone();
        // The interface chords are per platform: the window's own, which tests set.
        let mac = self.ctx.as_ref().map_or(cfg!(target_os = "macos"), |ctx| craft::ui::runtime::windows::os_of(ctx) == craft::host::target::Os::Mac);
        let os_changed = std::mem::replace(&mut self.command_catalog_mac, mac) != mac;
        // The labels are the interface language's: a button bound to a command without its own label, a menu row and
        // the command search show them, so the catalog is rebuilt when the language changes.
        let lang = crate::i18n::current().code();
        let lang_changed = std::mem::replace(&mut self.command_catalog_lang, lang) != lang;
        if os_changed || lang_changed || !self.command_catalog.as_ref().is_some_and(|(built_from, _)| Arc::ptr_eq(built_from, &registry)) {
            let generation = self.command_catalog.as_ref().map_or(0, |(_, catalog)| catalog.generation().wrapping_add(1));
            let mut seen = HashSet::new();
            let mut defs = Vec::with_capacity(registry.all().len() + 3);
            // Off macOS Alt+Q is the interface's command search, and no engine command or user binding takes it
            // (the engine reserves it, `engine/src/keymap.rs`). A tie in the application scope goes to the first
            // command in catalog order, so this one entry comes first; the other interface commands come last.
            if !mac {
                let mut def =
                    CommandDef::new(CommandRef::with_params("ui.dialog", json!({"name": "commands"})), tl!("Search Commands"), Scope::app());
                if let Ok(binding) = Binding::parse("Alt+Q") {
                    def = def.with_default(binding);
                }
                defs.push(def);
            }
            // The framework's edit set defines Cut, Copy, Paste, Undo and Redo: a catalog def for them is shadowed (and
            // warned about), so their chords go in as the set's replaced defaults (the `LINKED_EDIT` fold below).
            for spec in registry.all().iter().filter(|spec| seen.insert(spec.id) && !LINKED_EDIT.iter().any(|c| c.id() == spec.id)) {
                let mut def = CommandDef::new(CommandRef::new(spec.id), tl!(spec.label), Scope::app());
                // Its ribbon place is its menu path, in English: Customize Keyboard files it under the tab by name,
                // and the framework translates each segment where it shows it.
                if let Some(path) = location_path(spec.location) {
                    def = def.with_path(path.into_iter().map(str::to_owned).collect());
                }
                for binding in default_bindings(spec.shortcut) {
                    def = def.with_default(binding);
                }
                defs.push(def);
            }
            let mut interface = |command: CommandRef, label: &str, chord: &str| {
                let mut def = CommandDef::new(command, tl!(label), Scope::app());
                if let Ok(binding) = Binding::parse(chord) {
                    def = def.with_default(binding);
                }
                defs.push(def);
            };
            if !mac {
                interface(CommandRef::new("ui.collapseRibbon"), "Collapse the Ribbon", "Ctrl+F1");
            } else {
                interface(CommandRef::new("ui.collapseRibbon"), "Collapse the Ribbon", "Mod+Alt+R");
            }
            interface(CommandRef::new("ui.resetInterfaceSize"), "Reset Interface Size", "Mod+Shift+0");
            // The File keytips fire it (one badge per page); without an entry it shows its id as its label.
            defs.push(CommandDef::new(CommandRef::new("ui.backstage"), tl!("File"), Scope::app()));
            for (id, label) in GATED_UI_COMMANDS {
                defs.push(CommandDef::new(CommandRef::new(*id), tl!(*label), Scope::app()));
            }
            for (id, feature, path) in unimplemented_catalog_commands(&registry) {
                if seen.insert(id) {
                    defs.push(CommandDef::new(CommandRef::new(id), tl!(feature), Scope::app()).with_path(path.map(str::to_owned).into()));
                }
            }
            // Word's Alt chords (Alt+Q, Alt+F7, Ctrl+Alt+1â€¦) fire while the person types in the page:
            // plain keys type, and every modified chord is offered to the keymap first.
            match AppCatalog::new(defs, generation) {
                Ok(catalog) => {
                    let catalog = catalog.typing_rule(TypingRule::PlainKeysWait);
                    let catalog = LINKED_EDIT.iter().fold(catalog, |catalog, command| {
                        let chords = registry.get(command.id()).map(|spec| default_bindings(spec.shortcut).collect()).unwrap_or_default();
                        catalog.replace_defaults(command.id(), chords)
                    });
                    self.command_catalog = Some((registry, with_word_chords(catalog)));
                }
                Err(error) => {
                    log::warn!("command catalog: {error:?}");
                    self.command_catalog = None;
                }
            }
        }
        self.command_catalog.as_ref().map(|(_, catalog)| catalog.clone())
    }

    /// The user's binding changes, as the keymap applies them: the session's own. The runtime
    /// rebuilds its keymap when this `Arc` changes, so the same one is handed out until the
    /// session's overrides differ from it.
    pub(crate) fn overrides(&mut self) -> Arc<Overrides> {
        if *self.key_overrides != *self.session.keymap() {
            self.key_overrides = Arc::new(self.session.keymap().clone());
        }
        self.key_overrides.clone()
    }

    /// This frame's command state: the catalog, the overrides and, for each command, whether it
    /// is enabled, whether it is checked and the reason a surface shows.
    pub(crate) fn command_input(&mut self) -> CommandInput {
        let registry = self.session.registry.clone();
        let mut input = CommandInput::new().overrides(self.overrides());
        if let Some(catalog) = self.catalog() {
            input = input.catalog(catalog);
        }
        let lang = crate::i18n::current().code();
        let (mut cache, fresh_cache) = match self.command_states_cache.take() {
            Some(cache) if cache.matches(&registry, lang) => (cache, false),
            _ => (CommandStatesCache::new(registry, lang), true),
        };

        // Re-evaluate every command's gate without allocating on idle frames. A fresh cache has
        // `None` in every `last` slot, so the same compare pass collects every entry for it.
        let mut reg_changes: Vec<(usize, bool, Option<&'static str>)> = Vec::new();
        for (i, &(id, _, _, _, last)) in cache.registered.iter().enumerate() {
            let current = gate_registered(self, id);
            if last != Some(current) {
                reg_changes.push((i, current.0, current.1));
            }
        }
        let mut ui_changes: Vec<(usize, bool)> = Vec::new();
        for (i, &(id, _, last)) in cache.ui_commands.iter().enumerate() {
            let enabled = command_enabled(self, id);
            if last != Some(enabled) {
                ui_changes.push((i, enabled));
            }
        }
        let mut unimpl_changes: Vec<(usize, bool)> = Vec::new();
        for (i, &(id, _, last)) in cache.unimplemented.iter().enumerate() {
            let enabled = command_enabled(self, id);
            if last != Some(enabled) {
                unimpl_changes.push((i, enabled));
            }
        }
        let dialog_enabled = command_enabled(self, "ui.dialog");
        let dialog_changed = cache.commands_dialog.1 != Some(dialog_enabled);

        let any_changed = !reg_changes.is_empty() || !ui_changes.is_empty() || !unimpl_changes.is_empty() || dialog_changed;
        if fresh_cache || any_changed {
            let apply = |kept: &mut CommandStates| {
                for (i, enabled, reason) in reg_changes {
                    let (_, location, label, _, _) = cache.registered[i];
                    cache.registered[i].4 = Some((enabled, reason));
                    let mut state = CommandState::new().enabled(enabled);
                    if let Some(hint) = cache.hint_for(i, location, label, reason) {
                        state = state.hint(hint);
                    }
                    kept.set(cache.registered[i].3.clone(), state);
                }
                for (i, enabled) in ui_changes {
                    cache.ui_commands[i].2 = Some(enabled);
                    kept.set(cache.ui_commands[i].1.clone(), CommandState::new().enabled(enabled));
                }
                for (i, enabled) in unimpl_changes {
                    cache.unimplemented[i].2 = Some(enabled);
                    let mut state = CommandState::new().enabled(enabled);
                    if let Some(hint) = cache.unavailable_hint.as_ref() {
                        state = state.hint(Arc::clone(hint));
                    }
                    kept.set(cache.unimplemented[i].1.clone(), state);
                }
                if dialog_changed {
                    cache.commands_dialog.1 = Some(dialog_enabled);
                    kept.set(cache.commands_dialog.0.clone(), CommandState::new().enabled(dialog_enabled));
                }
            };
            if fresh_cache {
                let mut states = CommandStates::new();
                apply(&mut states);
                if *self.command_states != states {
                    self.command_states.edit(|kept| *kept = states);
                }
            } else {
                self.command_states.edit(apply);
            }
        }
        self.command_states_cache = Some(cache);
        input.states(&self.command_states)
    }

    /// Note a pointer release on the ribbon's Format Painter button, `double` for the second
    /// release of a double-click. The queued command is the button's constant one.
    pub(crate) fn note_format_painter_release(&self, ctx: &egui::Context, double: bool) {
        let release = RibbonPainterRelease { window: self.windows.shown(), double };
        ctx.data_mut(|data| data.get_temp_mut_or_default::<VecDeque<RibbonPainterRelease>>(RibbonPainterRelease::pending_key()).push_back(release));
    }

    /// Run what the runtime fired this frame, in order. Ribbon painter releases run in their
    /// originating window. Other app commands use the active window. Automation
    /// goes through [`WordApp::execute`] (never asks), every other source through
    /// [`WordApp::run`]. A command fired from anything but a key hands focus back to the page,
    /// except the interface commands, which have their own target.
    pub(crate) fn run_fired(&mut self, ctx: &egui::Context, output: &FrameOutput) {
        let mut releases =
            ctx.data_mut(|data| data.remove_temp::<VecDeque<RibbonPainterRelease>>(RibbonPainterRelease::pending_key())).unwrap_or_default();
        for fired in &output.fired {
            let painter_release =
                if fired.source == FireSource::Pointer && fired.command.id == "edit.formatPainter" { releases.pop_front() } else { None };
            if let Some(release) = painter_release {
                if !self.enter_window(release.window) {
                    continue;
                }
            } else if let Some(window) = self.windows.active() {
                self.enter_window(window);
            }
            let id = fired.command.id.as_str();
            let params = if fired.command.params.is_null() { json!({}) } else { fired.command.params.clone() };
            let from_key = fired.source == FireSource::Key;
            let empty_comment = id == "review.newComment" && params.get("text").and_then(Value::as_str).is_none_or(|t| t.trim().is_empty());

            let (id, mut params) =
                if id == "edit.pasteFormat" && from_key { self.paste_format_command(ctx, fired.mods, params) } else { (id, params) };
            if from_key && id != "edit.pasteFormat" {
                self.canvas.ignore_next_paste = false;
                self.canvas.paste_wait_since = None;
            }
            let paste_variant = match id {
                "edit.pasteText" => Some("edit.pasteText"),
                "edit.pasteMerge" => Some("edit.pasteMerge"),
                _ => None,
            };
            // Another shortcut moves on from a paste still waiting for its reply.
            if from_key && paste_variant.is_none() {
                self.canvas.paste_request = None;
            }
            let no_explicit_payload =
                |p: &Value| p.as_object().is_some_and(|o| !["text", "html", "rtf", "picture"].iter().any(|k| o.contains_key(*k)));
            if let Some(pasted) = &fired.pasted
                && matches!(id, "edit.pasteText" | "edit.pasteMerge")
                && no_explicit_payload(&params)
                && let Some(o) = params.as_object_mut()
            {
                if let Some(text) = pasted.text.as_deref().filter(|t| !t.is_empty()) {
                    o.insert("text".into(), json!(text));
                } else {
                    // Preserve an empty platform paste response so Keep Text Only / Merge Formatting
                    // do not fall back to a stale internal `s.clipboard`.
                    o.insert("text".into(), json!(""));
                }
            }
            // The system clipboard cannot be opened (Linux Wayland/Flatpak without `data-control`
            // or X11): ask the platform for the paste and complete this command when its event
            // arrives (`paste_request`), instead of reading a stale internal copy (#10255).
            if fired.source != FireSource::Automation
                && fired.pasted.is_none()
                && let Some(variant) = paste_variant
                && no_explicit_payload(&params)
                && crate::system_clipboard::is_unavailable(ctx)
            {
                self.request_paste_for(ctx, variant);
                if !from_key && !id.starts_with("ui.") {
                    self.canvas.focus_page(ctx);
                }
                continue;
            }
            // An Undo or Redo that is not a focused field's own edit (S-L187 sends that one to the
            // field) first takes back the gesture under way and every running one (S-L364).
            if matches!(id, "edit.undo" | "edit.redo") {
                let mut host = std::mem::take(&mut self.edits);
                host.before_undo(ctx, self);
                self.edits = host;
                self.edits_gesture = None;
            }
            let result = if painter_release.is_some_and(|release| release.double) {
                // The first release can already have armed the ordinary toggle.
                if self.session.painter.is_some() {
                    let _ = self.run(id, json!({}));
                }
                self.run(id, json!({"sticky": true}))
            } else if fired.source == FireSource::Automation {
                self.execute(id, params)
            } else {
                self.run(id, params)
            };
            if from_key && result.is_ok() {
                crate::announce::after_shortcut(self, id, ctx);
            }
            let took_comment_focus = empty_comment && result.is_ok();
            if let Err(error) = result {
                log::debug!("command {id}: {error}");
            }
            if !from_key && (!id.starts_with("ui.") || id == "ui.highlighter") && !took_comment_focus {
                self.canvas.focus_page(ctx);
            }
            if painter_release.is_some()
                && let Some(active) = self.windows.active()
            {
                self.enter_window(active);
            }
        }
        self.canvas.paste_event_consumed_same_frame = false;
        self.canvas.mod_shift_v_pressed = false;
    }

    /// Asks the platform for a paste that `variant` will complete. While a request is still
    /// unanswered only the command changes, so one reply is inserted once.
    fn request_paste_for(&mut self, ctx: &egui::Context, variant: &'static str) {
        // The reply is this command's, not the pair of an earlier Mod+Shift+V.
        self.canvas.ignore_next_paste = false;
        self.canvas.paste_wait_since = None;
        let now = ctx.input(|i| i.time);
        if let Some(request) = self.canvas.paste_request.as_mut()
            && !crate::keys::paste_request_expired(request, now)
        {
            request.variant = variant;
            return;
        }
        self.canvas.paste_request = Some(crate::canvas::PasteRequest { variant, since: now, fresh: true, page_seen: false });
        ctx.send_viewport_cmd_to(self.active_viewport(), egui::ViewportCommand::RequestPaste);
    }

    /// Paste Formatting from its key. Mod+Shift+V pastes the formatting Mod+Shift+C (or the Format
    /// Painter) picked up; with none picked up it pastes the clipboard as text only, as Word for
    /// Windows does (#1537, #4943). Another key bound to Paste Formatting only pastes formatting.
    /// On platforms where a browser paste event follows Mod+Shift+V, pasting formatting arms
    /// `ignore_next_paste` so that paired paste event is dropped.
    fn paste_format_command(&mut self, ctx: &egui::Context, fired_mods: craft::keymap::Mods, params: Value) -> (&'static str, Value) {
        let formatting = self.session.painter.is_some() || self.session.copied_format.is_some();
        // `fired.mods` carries the chord's modifiers across every OS window, even after a quick
        // tap releases the physical keys before `run_fired` runs; `mod_shift_v_pressed` tracks the
        // `V` key press itself so another `Mod+Shift+*` chord bound alongside `Mod+Shift+V` does
        // not match (#8547).
        let platform = if craft::ui::runtime::windows::os_of(ctx) == craft::host::target::Os::Mac {
            craft::keymap::Platform::Mac
        } else {
            craft::keymap::Platform::Windows
        };
        let eff = fired_mods.effective(platform);
        let mod_shift = eff.cmd && eff.shift && !eff.alt && !eff.ctrl;
        let default = Binding::parse("Mod+Shift+V").ok().map(|binding| binding.trigger.chord);
        let chord = mod_shift
            && craft::ui::runtime::commands::bindings(ctx, &CommandRef::new("edit.pasteFormat"))
                .iter()
                .any(|binding| Some(binding.trigger.chord.effective(platform)) == default)
            && std::mem::take(&mut self.canvas.mod_shift_v_pressed);
        if formatting && chord && self.canvas.paste_event_follows_chord && !std::mem::take(&mut self.canvas.paste_event_consumed_same_frame) {
            self.canvas.ignore_next_paste = true;
            self.canvas.paste_wait_since = Some(ctx.input(|i| i.time));
        }
        if !formatting && chord { ("edit.pasteText", json!({})) } else { ("edit.pasteFormat", params) }
    }
}

#[cfg(test)]
mod tests {
    use craft::behavior::{EditEvent, EditEvents, GestureId, Mixed};
    use craft::ui::runtime::commands::{CommandRef, FirePhase, FireSource, Fired};
    use craft::ui::runtime::frame::FrameOutput;
    use wordcraft_engine::Session;

    use super::{WordApp, json};

    #[test]
    fn linked_tabs_follow_the_builtin_registry() {
        use craft::ui::runtime::commands::CommandSet as _;
        let registry = wordcraft_engine::cmd::registry();
        for command in super::LINKED_EDIT {
            let id = command.id();
            assert!(registry.get(id).is_some(), "missing linked command {id}");
            assert_eq!(super::linked_command_tab(id), super::linked_command_tab_in(id, &registry), "{id}");
        }
        assert_eq!(super::linked_command_tab("format.bold"), None);
    }

    /// A size-field gesture is live through `apply_edits`; a fired Undo takes the gesture back first
    /// (`GestureHost::before_undo`), then undoes the step from before it. The gesture's later
    /// Commit adds no step (S-L364).
    #[test]
    fn a_fired_undo_takes_back_the_running_gesture_first() {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), Default::default());
        app.run("text.insert", json!({"text": "Hello"})).unwrap();
        app.run("select.text", json!({"text": "Hello"})).unwrap();
        let before = app.session.undo_depth();

        let id = GestureId::new(1);
        let apply = |app: &mut WordApp, size: f32| {
            let _ = app.run("format.size", json!({"size": size}));
        };
        let mut begin = EditEvents::new();
        begin.push(EditEvent::begin(id, Mixed::Same(11.0_f32), "Font Size".into(), None));
        begin.push(EditEvent::update(id, 20.0_f32));
        crate::undo_marks::apply_edits(&mut app, begin, apply);

        let ctx = egui::Context::default();
        let mut output = FrameOutput::default();
        output.fired.push(Fired::new(CommandRef::new("edit.undo"), FireSource::Pointer, FirePhase::Press, 0.0));
        app.run_fired(&ctx, &output);
        let after_undo = app.session.undo_depth();
        assert_eq!(after_undo + 1, before, "the gesture left no step, and Undo took the one from before it");
        assert!(app.edits_gesture.is_none(), "Undo clears running edit gesture state");

        let mut end = EditEvents::new();
        end.push(EditEvent::commit(id, Mixed::Same(11.0_f32), 20.0_f32));
        crate::undo_marks::apply_edits(&mut app, end, apply);
        assert_eq!(app.session.undo_depth(), after_undo, "the late Commit of the taken-back gesture adds no step");
        assert!(app.edits_gesture.is_none());
    }

    /// #7310: unimplemented Word feature catalog commands publish a disabled state so ribbon
    /// buttons and keytips bound to them resolve disabled instead of falling back to enabled.
    #[test]
    fn unimplemented_catalog_commands_publish_disabled_state() {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), Default::default());
        let _ = app.command_input();
        for id in ["tools.dictate", "draw.inkToMath", "review.translate", "review.blockAuthors"] {
            assert!(app.session.registry.get(id).is_none(), "{id} is still an unimplemented stub");
            let state = app.command_states.get(&CommandRef::new(id));
            assert!(
                state.is_some_and(|s| !s.is_enabled()),
                "unimplemented catalog command {id} must publish an explicit disabled state, got {state:?}"
            );
        }
    }

    /// Cached `command_input()` keeps steady-state idle calls zero-change while immediately reflecting
    /// table/context transitions and document-open state changes.
    #[test]
    fn command_input_cache_tracks_state_transitions_and_is_noop_when_idle() {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), Default::default());
        let _ = app.command_input();
        let rev_after_first = app.command_states.revision();
        assert!(
            !app.command_states.get(&CommandRef::new("table.deleteRow")).unwrap().is_enabled(),
            "table.deleteRow starts disabled outside a table"
        );
        assert!(app.command_states.get(&CommandRef::new("format.bold")).unwrap().is_enabled(), "format.bold starts enabled");

        // Repeated idle calls must not mutate `command_states` or bump its revision.
        for _ in 0..5 {
            let _ = app.command_input();
        }
        assert_eq!(app.command_states.revision(), rev_after_first, "idle frames leave command_states revision untouched");

        // Entering a table enables `table.deleteRow` immediately on the next `command_input()`.
        app.run("insert.table", json!({"rows": 2, "cols": 2})).unwrap();
        let _ = app.command_input();
        let rev_after_table = app.command_states.revision();
        assert_ne!(rev_after_table, rev_after_first, "state change bumps command_states revision");
        assert!(app.command_states.get(&CommandRef::new("table.deleteRow")).unwrap().is_enabled(), "table.deleteRow is enabled inside a table");

        // Closing the document disables document commands immediately.
        app.no_document = Some(app.session.document_id());
        let _ = app.command_input();
        assert!(!app.command_states.get(&CommandRef::new("format.bold")).unwrap().is_enabled(), "format.bold disables when no document is open");

        // Dropping the cache and rebuilding from scratch must produce the exact same `CommandStates`.
        let incremental = (*app.command_states).clone();
        app.command_states_cache = None;
        let _ = app.command_input();
        assert_eq!(*app.command_states, incremental, "incremental cache matches full rebuild exactly");

        // Swapping the registry rebuilds `command_states` cleanly and drops commands that are no
        // longer registered.
        app.no_document = None;
        let full_registry = app.session.registry.clone();
        app.session.registry = std::sync::Arc::new(wordcraft_engine::Registry::new(vec![wordcraft_engine::CommandSpec::new(
            "test.ephemeral",
            "Ephemeral",
            "Home",
            |_, _| Ok(json!({})),
        )]));
        let _ = app.command_input();
        assert!(
            app.command_states.get(&CommandRef::new("test.ephemeral")).is_some_and(|s| s.is_enabled()),
            "custom registry command is published when registered"
        );
        app.session.registry = full_registry;
        let _ = app.command_input();
        assert!(
            app.command_states.get(&CommandRef::new("test.ephemeral")).is_none(),
            "swapping back to the default registry clears removed commands from command_states"
        );
    }

    #[test]
    fn run_fired_forwards_pasted_content_and_rejects_stale_internal_copy_on_empty_paste() {
        let ctx = crate::test_harness::context_with(|| {
            crate::test_harness::install_spec().clipboard(crate::system_clipboard::testing::unavailable_clipboard())
        });
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Internal")), Default::default());
        app.ctx = Some(ctx.clone());
        app.run("select.all", json!({})).unwrap();
        app.run("format.bold", json!({"value": true})).unwrap();
        app.run("edit.copy", json!({})).unwrap();
        app.run("document.setText", json!({"text": ""})).unwrap();
        app.run("format.bold", json!({"value": false})).unwrap();

        let mut content = craft::ui::runtime::commands::ClipContent::default();
        content.text = Some(std::sync::Arc::from("from platform"));
        let mut out = FrameOutput::default();
        let mut fired = Fired::new(CommandRef::new("edit.pasteMerge"), FireSource::Pointer, FirePhase::Press, 0.0);
        fired.pasted = Some(content);
        out.fired.push(fired);
        app.run_fired(&ctx, &out);
        assert_eq!(app.session.doc.plain_text(wordcraft_doc::StoryRef::Body), "from platform");

        let mut empty_out = FrameOutput::default();
        let mut empty_fired = Fired::new(CommandRef::new("edit.pasteText"), FireSource::Pointer, FirePhase::Press, 0.0);
        empty_fired.pasted = Some(craft::ui::runtime::commands::ClipContent::default());
        empty_out.fired.push(empty_fired);
        app.run_fired(&ctx, &empty_out);
        assert_eq!(app.session.doc.plain_text(wordcraft_doc::StoryRef::Body), "from platform");
        assert_eq!(app.status.as_ref().map(|s| s.text.as_str()), Some("the clipboard is empty"));

        // When the clipboard IS available with only HTML (no text flavor), an empty platform paste
        // event on `edit.pasteMerge` still reads and merges the clipboard HTML.
        let mut html_clip = craft::platform::clipboard::Clipboard::new(craft::platform::clipboard::MemoryClipboard::default());
        let _ = html_clip
            .write(&[craft::platform::clipboard::Flavor::new(craft::platform::clipboard::HTML, b"<p><b>rich only</b></p>".to_vec())])
            .unwrap();
        let html_ctx = crate::test_harness::context_with(|| crate::test_harness::install_spec().clipboard(html_clip));
        let mut html_app = WordApp::new(Session::new(wordcraft_doc::Document::new()), Default::default());
        html_app.ctx = Some(html_ctx.clone());
        let mut html_out = FrameOutput::default();
        let mut html_fired = Fired::new(CommandRef::new("edit.pasteMerge"), FireSource::Key, FirePhase::Press, 0.0);
        html_fired.pasted = Some(craft::ui::runtime::commands::ClipContent::default());
        html_out.fired.push(html_fired);
        html_app.run_fired(&html_ctx, &html_out);
        assert_eq!(html_app.session.doc.plain_text(wordcraft_doc::StoryRef::Body), "rich only");
        assert!(
            html_app.session.doc.body[0].as_para().unwrap().props_of_char(0).bold.unwrap_or(false),
            "HTML-only clipboard keeps emphasis on textless pasteMerge event"
        );
    }
}
