use craft::settings::{LoadReport, SaveStatus, SharedSettings};
use craft::ui::notices::{SaveResult, SettingsLoad};
use craft::ui::shell::ScreenMode;

use super::{DEFAULT_TAB, MAX_DICTIONARY, WordApp, recent_fonts_from, theme};
use crate::prefs::{Prefs, Shortcuts};
use serde_json::Value;

impl WordApp {
    /// Preferences to save between runs: the UI state plus the current user name and editing
    /// preferences.
    pub fn prefs(&self) -> Prefs {
        let mut ui = self.ui.clone();
        ui.author = Some(self.session.author.clone());
        ui.initials = self.session.initials.clone();
        ui.dictionary = wordcraft_engine::proof::user_dictionary();
        ui.editing = self.session.prefs.clone();
        ui.read_aloud_rate = self.session.read_aloud.rate();
        ui.read_aloud_skip_citations = self.session.read_aloud.skip_citations;
        ui.dark_page = self.session.view.dark_mode;
        ui.numerals = self.session.view.numeral;
        ui.nav_pane = self.session.view.nav_pane;
        ui.styles_pane_dock = self.session.view.styles_pane_dock;
        ui.check_spelling = self.session.view.proofing;
        ui.keyboard = Shortcuts(self.session.keymap().clone());
        ui.ribbon = self.session.ribbon.clone();
        ui.ink_pens = self.session.view.draw.pens.clone();
        ui.recent = ui.recent.iter().map(|p| crate::prefs::contract_recent_path(p)).collect();
        ui
    }

    /// Restore preferences saved by [`WordApp::prefs`].
    pub fn apply_prefs(&mut self, ui: Prefs) {
        self.ui = ui;
        self.command_catalog = None;
        self.ui
            .saved_macros
            .retain(|name, steps| valid_macro_name(name) && steps.len() <= 10_000 && !steps.iter().any(|(_, p)| contains_password(p)));
        let mut seen_qat = std::collections::HashSet::new();
        self.ui.macro_qat.retain(|name| self.ui.saved_macros.contains_key(name) && seen_qat.insert(name.clone()));
        self.ui.macro_qat.truncate(200);
        self.ui.backstage = false;
        // Word opens on Home every launch, so the tab the settings hold is not restored. Going File
        // and back to the editor within the run still returns to the tab that was showing.
        self.ui.tab = DEFAULT_TAB.into();
        let recent_fonts = recent_fonts_from(self.ui.font_picker.recent.iter().map(String::as_str));
        self.ui.font_picker.recent = recent_fonts;
        let mut seen_recent = std::collections::HashSet::with_capacity(self.ui.recent.len());
        self.ui.recent = self.ui.recent.iter().map(|p| crate::prefs::expand_recent_path(p)).filter(|p| seen_recent.insert(p.clone())).collect();
        // Settings from before the theme setting: their dark-mode switch picks Dark or Light.
        if let Some(dark) = self.ui.legacy_dark.take() {
            self.ui.theme = if dark { theme::Appearance::Dark } else { theme::Appearance::Light };
        }
        // Settings from before #822: the interface size was on top of the display scale, so it
        // becomes absolute on the first frame that knows that scale (`logic`). A chosen `uiScale`
        // (the current key) wins; "auto" can't be told from a missing key, so the old size does.
        self.legacy_interface_size =
            self.ui.legacy_interface_size.take().filter(|_| self.ui.interface_size.is_auto()).and_then(|old| theme::legacy_interface_percent(&old));
        // The session owns the name from here on; `prefs` copies it back when saving.
        // A saved empty name stays empty (#4368); one of only spaces keeps the default.
        if let Some(author) = self.ui.author.take()
            && (author.is_empty() || !author.trim().is_empty())
        {
            self.session.author = author;
        }
        self.session.initials = std::mem::take(&mut self.ui.initials).chars().take(wordcraft_engine::cmd::options::MAX_INITIALS_CHARS).collect();
        // A bound custom dictionary file is the source of truth: `load_user_dictionary` reads it
        // at start-up. Restoring the `ui.json` copy first would let a missing or unreadable file's
        // words reach the default `custom-dictionary.txt` on the next Add to Dictionary (#5840).
        let saved_words = std::mem::take(&mut self.ui.dictionary);
        if self.ui.editing.custom_dictionary.is_none() {
            for w in saved_words.iter().take(MAX_DICTIONARY) {
                let w = w.trim();
                if !w.is_empty() && w.chars().count() <= wordcraft_engine::cmd::options::MAX_WORD_CHARS {
                    wordcraft_engine::proof::add_word(w);
                }
            }
        }
        self.session.prefs = std::mem::take(&mut self.ui.editing);
        if self.session.prefs.default_zoom.is_some() {
            self.session.apply_document_zoom();
        }
        // Check spelling as you type follows the saved preference (#1792).
        self.session.view.proofing = self.session.prefs.check_spelling;
        self.session.view.read_page_color = self.session.prefs.read_page_color;
        // The saved dictionaries folder (#1063) is searched from the start.
        if let Some(f) = self.session.prefs.dictionaries_folder.as_deref() {
            wordcraft_engine::cmd::options::use_dictionaries_folder(Some(f));
        }
        self.session.read_aloud.set_rate(self.ui.read_aloud_rate);
        self.session.read_aloud.skip_citations = self.ui.read_aloud_skip_citations;
        self.session.view.dark_mode = self.ui.dark_page;
        self.session.view.numeral = self.ui.numerals;
        self.session.view.nav_pane = self.ui.nav_pane;
        self.session.view.styles_pane_dock = self.ui.styles_pane_dock;
        self.session.view.proofing = self.ui.check_spelling;
        self.session.prefs.check_spelling = self.ui.check_spelling;
        *self.session.keymap_mut() = std::mem::take(&mut self.ui.keyboard).0;
        // Ribbon and toolbar commands this version doesn't have are dropped.
        let reg = self.session.registry.clone();
        self.session.ribbon = std::mem::take(&mut self.ui.ribbon);
        self.session.ribbon.retain_known(&reg);
        self.session.view.draw.pens = std::mem::take(&mut self.ui.ink_pens);
    }

    /// Saves a session macro only after the Macros dialog's explicit Save action.
    pub(crate) fn save_macro(&mut self, name: &str) -> Result<(), String> {
        if !valid_macro_name(name) {
            return Err("a saved macro needs a name of at most 64 characters without control characters".into());
        }
        let steps = self.session.macros.get(name).cloned().ok_or_else(|| format!("no macro `{name}`"))?;
        if steps.len() > 10_000 {
            return Err("a macro can contain at most 10,000 commands".into());
        }
        if steps.iter().any(|(_, params)| contains_password(params)) {
            return Err("a macro containing a password cannot be saved".into());
        }
        self.ui.saved_macros.insert(name.to_string(), steps);
        self.command_catalog = None;
        Ok(())
    }

    /// Removes a macro's saved sequence and its named QAT and keyboard bindings together.
    pub(crate) fn delete_macro(&mut self, name: &str) -> bool {
        let was_saved = self.ui.saved_macros.remove(name).is_some();
        if was_saved {
            self.ui.macro_qat.retain(|saved| saved != name);
            let key = macro_command(name).key();
            self.session.keymap_mut().remove(&key);
            self.command_catalog = None;
        }
        was_saved
    }

    /// Pins a saved macro to the app-local parameterized toolbar entries.
    pub(crate) fn pin_macro(&mut self, name: &str) -> Result<(), String> {
        if !self.ui.saved_macros.contains_key(name) {
            return Err(format!("save macro `{name}` before adding it to the Quick Access Toolbar"));
        }
        if self.ui.macro_qat.len() >= 200 && !self.ui.macro_qat.iter().any(|saved| saved == name) {
            return Err("the Quick Access Toolbar already has 200 saved macros".into());
        }
        if !self.ui.macro_qat.iter().any(|saved| saved == name) {
            self.ui.macro_qat.push(name.to_string());
        }
        Ok(())
    }

    pub(crate) fn unpin_macro(&mut self, name: &str) -> bool {
        let before = self.ui.macro_qat.len();
        self.ui.macro_qat.retain(|saved| saved != name);
        before != self.ui.macro_qat.len()
    }

    /// Keeps the app's preferences in `settings` and applies what it holds. Changes are saved
    /// through the store by [`WordApp::save_prefs_step`].
    #[must_use]
    pub fn with_settings(mut self, settings: SharedSettings<Prefs>) -> Self {
        let loaded = settings.lock().get().clone();
        self.apply_prefs(loaded);
        self.settings = Some(settings);
        self
    }

    /// Tells the notices what the store reported when it loaded: values reset, a file moved
    /// aside, a store that will not save. The host calls it once with the report `open` gave.
    pub fn settings_loaded(&mut self, ctx: &egui::Context, report: &LoadReport) {
        let mut load = SettingsLoad::new().reset(report.section_errors.iter().map(|e| e.section.clone()).collect::<Vec<_>>());
        if let Some(path) = &report.broken_moved_to {
            load = load.moved_aside(path.display().to_string());
        }
        if let Some(why) = &report.read_only {
            load = load.read_only(why.to_string());
        }
        self.settings_notices.loaded(ctx, &load);
    }

    /// One frame of saving: hands the store the current preferences (it schedules a save only when
    /// they changed), saves when its delay has passed, and tells the notices how a save ended.
    /// A frame's second pass finds the store unchanged and does nothing more.
    pub(crate) fn save_prefs_step(&mut self, ctx: &egui::Context) {
        let Some(settings) = self.settings.clone() else { return };
        let current = self.prefs();
        let (result, merged) = {
            let mut store = settings.lock();
            store.set(current);
            let result = store.tick(craft::ui::runtime::motion::now());
            (result, store.take_merged_change().then(|| store.get().clone()))
        };
        if let Some(merged) = merged {
            self.take_merged_lists(merged);
        }
        if let Some(at) = result.next_deadline {
            ctx.request_repaint_after(at.saturating_duration_since(craft::ui::runtime::motion::now()));
        }
        match result.status {
            SaveStatus::Saved => self.settings_notices.ticked(ctx, &SaveResult::Saved),
            SaveStatus::Failed(e) => self.settings_notices.ticked(ctx, &SaveResult::Failed(e.to_string())),
            SaveStatus::Idle | SaveStatus::Pending => {}
        }
    }

    /// Saves the preferences now, not at the next tick (#2716): a document taken off the recent
    /// list should survive the app being killed. `None`: no store keeps them; `Some(Err)`: the
    /// save failed, and the status line says so.
    pub(crate) fn flush_prefs(&mut self) -> Option<Result<(), String>> {
        let settings = self.settings.clone()?;
        let current = self.prefs();
        let (flushed, merged) = {
            let mut store = settings.lock();
            store.set(current);
            let flushed = store.flush();
            (flushed, store.take_merged_change().then(|| store.get().clone()))
        };
        if let Some(merged) = merged {
            self.take_merged_lists(merged);
        }
        match flushed {
            Ok(()) => Some(Ok(())),
            Err(e) => {
                let e = e.to_string();
                self.status(crate::i18n::fmt(tl!("Could not save the preferences: {error}"), &[("error", e.as_str())]));
                Some(Err(e))
            }
        }
    }

    /// Takes the lists that a save merged with another WordCraft process's changes
    /// ([`craft::settings::SettingsStore::take_merged_change`]): those that [`Prefs`]' merge rule
    /// merges entry by entry, each as [`WordApp::apply_prefs`] takes it. Without them, the next save
    /// would write this process's lists over the merged ones and undo the other process's additions
    /// and removals. Every other setting keeps this process's value. So does the dictionary: its words
    /// are the spell checker's, one set for the whole process, which Add to Dictionary merges with the
    /// dictionary file.
    fn take_merged_lists(&mut self, merged: Prefs) {
        let mut seen_recent = std::collections::HashSet::with_capacity(merged.recent.len());
        self.ui.recent = merged.recent.iter().map(|p| crate::prefs::expand_recent_path(p)).filter(|p| seen_recent.insert(p.clone())).collect();
        self.ui.recent_symbols = merged.recent_symbols;
        self.ui.recent_colors = merged.recent_colors;
        self.ui.font_picker.recent = recent_fonts_from(merged.font_picker.recent.iter().map(String::as_str));
        self.ui.font_picker.favorites = merged.font_picker.favorites;
        self.ui.caption_labels = merged.caption_labels;
        self.ui.bullet_library = merged.bullet_library;
        let (ours, theirs) = (&mut self.session.prefs.autocorrect, merged.editing.autocorrect);
        ours.entries = theirs.entries;
        ours.removed = theirs.removed;
        ours.exceptions = theirs.exceptions;
        ours.exceptions_removed = theirs.exceptions_removed;
        ours.initial_caps_exceptions = theirs.initial_caps_exceptions;
        self.session.ribbon.tabs = merged.ribbon.tabs;
        self.session.ribbon.qat = merged.ribbon.qat;
        let reg = self.session.registry.clone();
        self.session.ribbon.retain_known(&reg);
        self.session.view.draw.pens = merged.ink_pens;
    }

    /// The screen mode the document window is in: the one mapping of the view's Full Screen,
    /// Focus and Full Screen View flags to the shell's [`ScreenMode`].
    pub(crate) fn screen_mode(&self) -> ScreenMode {
        crate::chrome::Screen::mode(&self.session.view)
    }

    /// Follows the window into `mode` (the shell sends the window actions itself): sets only the
    /// view flag of that mode and clears the others, so leaving full screen ends all three (#980,
    /// #1678). A mode outside the Document set changes nothing.
    pub(crate) fn follow_screen_mode(&mut self, mode: ScreenMode) {
        let v = &mut self.session.view;
        let (full, focus, view) = match mode {
            ScreenMode::Standard => (false, false, false),
            ScreenMode::FullScreenWithMenuBar => (true, false, false),
            ScreenMode::Focus => (false, true, false),
            ScreenMode::Immersive => (false, false, true),
            _ => return,
        };
        (v.full_screen, v.focus_mode, v.full_screen_view) = (full, focus, view);
    }
}

pub(crate) fn macro_command(name: &str) -> craft::keymap::CommandRef {
    craft::keymap::CommandRef::with_params("tools.macros", serde_json::json!({"runSaved": name}))
}

fn contains_password(value: &Value) -> bool {
    match value {
        Value::Object(fields) => fields.iter().any(|(key, value)| key.eq_ignore_ascii_case("password") || contains_password(value)),
        Value::Array(values) => values.iter().any(contains_password),
        _ => false,
    }
}

fn valid_macro_name(name: &str) -> bool {
    !name.trim().is_empty() && name.chars().count() <= 64 && !name.chars().any(char::is_control)
}
