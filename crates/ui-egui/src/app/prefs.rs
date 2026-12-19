use craft::settings::{LoadReport, SaveStatus, SharedSettings};
use craft::ui::notices::{SaveResult, SettingsLoad};
use craft::ui::shell::ScreenMode;

use super::{DEFAULT_TAB, MAX_DICTIONARY, WordApp, recent_fonts_from, theme};
use crate::prefs::{Prefs, Shortcuts};

/// Sync witness for [`WordApp::save_prefs_step`]: records the user-dictionary generation,
/// saved dictionary words, and raw/contracted `recent` paths from the last time `self.prefs()` was
/// reconciled with the settings store, so unchanged frames skip deep-cloning [`Prefs`],
/// locking/sorting the user dictionary, and resolving the home directory.
pub(crate) struct PrefsSync {
    dict_gen: u64,
    dict_saved: Vec<String>,
    recent_raw: Vec<String>,
    recent_contracted: Vec<String>,
}

/// Compares the fields of [`Prefs`] owned directly by `WordApp::ui` (i.e. not overwritten from
/// `Session`, `proof::user_dictionary`, or contracted `recent` in [`WordApp::prefs`]).
///
/// Exhaustive destructuring ensures any new field added to [`Prefs`] must be accounted for here.
fn ui_fields_match(ui: &Prefs, saved: &Prefs) -> bool {
    let Prefs {
        tab,
        backstage,
        backstage_page,
        print,
        ribbon_collapsed,
        quick_access_toolbar,
        recent: _,
        recent_symbols,
        date_time_format,
        date_time_language,
        date_time_update,
        recent_colors,
        font_picker,
        theme,
        interface_size,
        legacy_interface_size,
        animations,
        legacy_dark,
        nav_tab,
        nav_pane: _,
        styles_pane_dock: _,
        styles_pane_float,
        styles_pane_width,
        pane_places,
        pane_order,
        nav_collapsed,
        show_discord,
        author: _,
        language,
        editing: _,
        read_aloud_rate: _,
        read_aloud_skip_citations: _,
        keytips_enabled,
        dark_page: _,
        numerals: _,
        check_spelling: _,
        caret_animation,
        keyboard: _,
        ribbon: _,
        caption_labels,
        last_caption_label,
        ink_pens: _,
        initials: _,
        options_pane,
        recent_count,
        mini_toolbar,
        alignment_guides,
        start_screen,
        print_backgrounds,
        update_fields_before_print,
        dictionary: _,
        display_server,
        status_count,
        font_download_notice,
        scroll_speed,
        touchpad_scroll_speed,
        integrations,
    } = ui;
    (
        tab,
        backstage,
        backstage_page,
        print,
        ribbon_collapsed,
        quick_access_toolbar,
        recent_symbols,
        date_time_format,
        date_time_language,
        date_time_update,
        recent_colors,
        font_picker,
    ) == (
        &saved.tab,
        &saved.backstage,
        &saved.backstage_page,
        &saved.print,
        &saved.ribbon_collapsed,
        &saved.quick_access_toolbar,
        &saved.recent_symbols,
        &saved.date_time_format,
        &saved.date_time_language,
        &saved.date_time_update,
        &saved.recent_colors,
        &saved.font_picker,
    ) && (
        theme,
        interface_size,
        legacy_interface_size,
        animations,
        legacy_dark,
        nav_tab,
        styles_pane_float,
        styles_pane_width,
        pane_places,
        pane_order,
        nav_collapsed,
        show_discord,
    ) == (
        &saved.theme,
        &saved.interface_size,
        &saved.legacy_interface_size,
        &saved.animations,
        &saved.legacy_dark,
        &saved.nav_tab,
        &saved.styles_pane_float,
        &saved.styles_pane_width,
        &saved.pane_places,
        &saved.pane_order,
        &saved.nav_collapsed,
        &saved.show_discord,
    ) && (
        language,
        keytips_enabled,
        caret_animation,
        caption_labels,
        last_caption_label,
        options_pane,
        recent_count,
        mini_toolbar,
        alignment_guides,
        start_screen,
        print_backgrounds,
        update_fields_before_print,
    ) == (
        &saved.language,
        &saved.keytips_enabled,
        &saved.caret_animation,
        &saved.caption_labels,
        &saved.last_caption_label,
        &saved.options_pane,
        &saved.recent_count,
        &saved.mini_toolbar,
        &saved.alignment_guides,
        &saved.start_screen,
        &saved.print_backgrounds,
        &saved.update_fields_before_print,
    ) && (display_server, status_count, font_download_notice, scroll_speed, touchpad_scroll_speed, integrations)
        == (
            &saved.display_server,
            &saved.status_count,
            &saved.font_download_notice,
            &saved.scroll_speed,
            &saved.touchpad_scroll_speed,
            &saved.integrations,
        )
}

/// Compares the fields of [`Prefs`] populated from [`wordcraft_engine::Session`] in [`WordApp::prefs`].
fn session_fields_match(session: &wordcraft_engine::Session, saved: &Prefs) -> bool {
    (
        saved.author.as_deref(),
        &saved.initials,
        &saved.editing,
        saved.read_aloud_rate,
        saved.read_aloud_skip_citations,
        saved.dark_page,
        saved.numerals,
        saved.nav_pane,
        saved.styles_pane_dock,
        saved.check_spelling,
        &saved.ribbon,
        &saved.ink_pens,
    ) == (
        Some(session.author.as_str()),
        &session.initials,
        &session.prefs,
        session.read_aloud.rate(),
        session.read_aloud.skip_citations,
        session.view.dark_mode,
        session.view.numeral,
        session.view.nav_pane,
        session.view.styles_pane_dock,
        session.view.proofing,
        &session.ribbon,
        &session.view.draw.pens,
    ) && saved.keyboard.0.iter().eq(session.keymap().iter())
}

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
        self.prefs_sync = None;
    }

    /// Keeps the app's preferences in `settings` and applies what it holds. Changes are saved
    /// through the store by [`WordApp::save_prefs_step`].
    #[must_use]
    pub fn with_settings(mut self, settings: SharedSettings<Prefs>) -> Self {
        let loaded = settings.lock().get().clone();
        self.apply_prefs(loaded);
        self.settings = Some(settings);
        self.prefs_sync = None;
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

    /// Whether the current preferences match `saved` without allocating a full [`Prefs`] clone.
    fn prefs_matches_saved(&self, saved: &Prefs, dict_gen: u64) -> bool {
        let Some(sync) = &self.prefs_sync else { return false };
        sync.dict_gen == dict_gen
            && sync.dict_saved == saved.dictionary
            && sync.recent_raw == self.ui.recent
            && sync.recent_contracted == saved.recent
            && session_fields_match(&self.session, saved)
            && ui_fields_match(&self.ui, saved)
    }

    /// One frame of saving: hands the store the current preferences (it schedules a save only when
    /// they changed), saves when its delay has passed, and tells the notices how a save ended.
    /// A frame's second pass finds the store unchanged and does nothing more.
    pub(crate) fn save_prefs_step(&mut self, ctx: &egui::Context) {
        self.save_prefs_step_with_dict_gen(ctx, wordcraft_engine::proof::dictionary_generation());
    }

    fn save_prefs_step_with_dict_gen(&mut self, ctx: &egui::Context, dict_gen: u64) {
        let Some(settings) = self.settings.clone() else { return };
        let result = {
            let mut store = settings.lock();
            if !self.prefs_matches_saved(store.get(), dict_gen) {
                let current = self.prefs();
                let sync = PrefsSync {
                    dict_gen,
                    dict_saved: current.dictionary.clone(),
                    recent_raw: self.ui.recent.clone(),
                    recent_contracted: current.recent.clone(),
                };
                store.set(current);
                self.prefs_sync = Some(sync);
            }
            store.tick(craft::ui::runtime::motion::now())
        };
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
        let dict_gen = wordcraft_engine::proof::dictionary_generation();
        let current = self.prefs();
        let sync = PrefsSync {
            dict_gen,
            dict_saved: current.dictionary.clone(),
            recent_raw: self.ui.recent.clone(),
            recent_contracted: current.recent.clone(),
        };
        let mut store = settings.lock();
        store.set(current);
        self.prefs_sync = Some(sync);
        match store.flush() {
            Ok(()) => Some(Ok(())),
            Err(e) => {
                drop(store);
                let e = e.to_string();
                self.status(crate::i18n::fmt(tl!("Could not save the preferences: {error}"), &[("error", e.as_str())]));
                Some(Err(e))
            }
        }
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

#[cfg(test)]
mod tests {
    use craft::settings::{Location, SettingsStore, SharedSettings};

    use super::*;

    struct TempDir(std::path::PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn app_with_store() -> (WordApp, SharedSettings<Prefs>, egui::Context, TempDir) {
        let dir = std::env::temp_dir().join(format!("wc-prefs-sync-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ctx = egui::Context::default();
        let store = SharedSettings::new(SettingsStore::open(Location::Dir(dir.clone())).0);
        let app =
            WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default()).with_settings(store.clone());
        (app, store, ctx, TempDir(dir))
    }

    #[test]
    fn save_prefs_step_skips_unchanged_frames_and_detects_ui_session_and_dictionary_changes() {
        let (mut app, store, ctx, _dir) = app_with_store();
        // Use a synthetic generation counter so this test never races with parallel tests that
        // mutate the process-global proof dictionary.
        let dict_gen = 42;

        // First step syncs startup differences (e.g. default author) and populates the witness.
        app.save_prefs_step_with_dict_gen(&ctx, dict_gen);
        let _ = store.lock().flush();
        assert!(!store.lock().is_dirty());

        assert!(app.prefs_matches_saved(store.lock().get(), dict_gen), "steady-state frame matches store without cloning");
        app.save_prefs_step_with_dict_gen(&ctx, dict_gen);
        assert!(!store.lock().is_dirty(), "unchanged frame does not mark store dirty");

        // UI-owned field change.
        app.ui.show_discord = !app.ui.show_discord;
        assert!(!app.prefs_matches_saved(store.lock().get(), dict_gen));
        app.save_prefs_step_with_dict_gen(&ctx, dict_gen);
        assert!(store.lock().is_dirty());
        assert_eq!(store.lock().get().show_discord, app.ui.show_discord);
        let _ = store.lock().flush();

        // Session-owned field change.
        app.session.view.dark_mode = !app.session.view.dark_mode;
        assert!(!app.prefs_matches_saved(store.lock().get(), dict_gen));
        app.save_prefs_step_with_dict_gen(&ctx, dict_gen);
        assert!(store.lock().is_dirty());
        assert_eq!(store.lock().get().dark_page, app.session.view.dark_mode);
        let _ = store.lock().flush();

        // Recent paths change.
        app.ui.recent.push("/tmp/example-prefs-sync.docx".into());
        assert!(!app.prefs_matches_saved(store.lock().get(), dict_gen));
        app.save_prefs_step_with_dict_gen(&ctx, dict_gen);
        assert!(store.lock().is_dirty());
        assert_eq!(store.lock().get().recent.last().map(String::as_str), Some("/tmp/example-prefs-sync.docx"));
        let _ = store.lock().flush();

        // Dictionary generation bump invalidates the witness and reconciles on the next step.
        let next_gen = dict_gen + 1;
        assert!(!app.prefs_matches_saved(store.lock().get(), next_gen));
        app.save_prefs_step_with_dict_gen(&ctx, next_gen);
        assert!(app.prefs_matches_saved(store.lock().get(), next_gen));
        let _ = store.lock().flush();

        // Same-length stored dictionary content change (e.g. from a cross-process merge or
        // `update_loaded`) must also invalidate the witness rather than passing a length check.
        store.lock().update_loaded(|p| p.dictionary = vec!["zqvmergedwordalpha".into()]);
        if let Some(sync) = &mut app.prefs_sync {
            sync.dict_saved = vec!["zqvmergedwordbeta".into()];
        }
        assert!(!app.prefs_matches_saved(store.lock().get(), next_gen));
        app.save_prefs_step_with_dict_gen(&ctx, next_gen);
        assert!(store.lock().is_dirty());
        assert!(app.prefs_matches_saved(store.lock().get(), next_gen));
    }
}
