//! WordCraft's appearance in the suite: the mode, theme, size, text size, contrast and motion come from the suite's
//! choice with WordCraft's own over it ([`SuiteFollow`]). The File › Options page edits them in its Appearance group;
//! the commands `ui.theme`, `ui.dark`, `ui.animations`, `view.interfaceTheme` and `app.theme` write WordCraft's own
//! choice.

use craft::menu::{THEME_COMMAND, ThemeChoice};
use craft::theme::{AppDefaults, AppId, ComponentSet, ModeChoice, MotionChoice, Size, SuiteChoice, ThemeId, ThemePair};
use craft::theme_store::{AppearanceAction, AppearanceDraft, SelectionChange, ShownBefore};
use craft::ui::runtime::env::RootEnv;
use craft::ui::runtime::frame::FrameInput;
use craft::ui::shell::SuiteFollow;

use super::{APP_SIZES, WordApp};
use crate::prefs::{LegacyMode, LegacyMotion};

/// WordCraft's id in the suite: the key of its own choice in `selection.json`.
#[expect(clippy::expect_used, reason = "a fixed literal in the id form; every app start parses it, so any test that opens the app catches a bad one")]
pub(crate) fn app_id() -> AppId {
    AppId::parse(crate::APP.id).expect("a lowercase word is an app id")
}

/// What WordCraft shows for each suite field nobody has chosen: the suite's default theme in both modes, the mode
/// that follows the system, the Productivity component set and WordCraft's own sizes.
pub(crate) fn defaults() -> AppDefaults {
    let theme = ThemeId::suite_default();
    AppDefaults {
        theme: ThemePair { light: theme.clone(), dark: theme },
        mode: ModeChoice::System,
        size: Size::default(),
        set: ComponentSet::Productivity,
        sizes: (**APP_SIZES).clone(),
    }
}

/// The follow of the in-memory suite the app starts with, until [`WordApp::open_suite`] replaces it.
pub(super) fn new_follow() -> SuiteFollow {
    SuiteFollow::new(craft::theme_store::SuiteClient::memory(), app_id(), defaults())
}

/// The mode as `ui.theme` names it.
pub(crate) fn mode_code(mode: ModeChoice) -> &'static str {
    match mode {
        ModeChoice::Light => "light",
        ModeChoice::Dark => "dark",
        _ => "system",
    }
}

/// The mode a `ui.theme` value names.
pub(crate) fn parse_mode(code: &str) -> Option<ModeChoice> {
    match code.trim().to_ascii_lowercase().as_str() {
        "light" => Some(ModeChoice::Light),
        "dark" => Some(ModeChoice::Dark),
        "system" => Some(ModeChoice::System),
        _ => None,
    }
}

/// The motion as `ui.animations` names it.
pub(crate) fn motion_code(motion: MotionChoice) -> &'static str {
    match motion {
        MotionChoice::Full => "on",
        MotionChoice::Reduced | MotionChoice::Off => "off",
        _ => "system",
    }
}

/// The motion a `ui.animations` value names: Off is every change at once, which is the suite's Reduced.
pub(crate) fn parse_motion(code: &str) -> Option<MotionChoice> {
    match code.trim().to_ascii_lowercase().as_str() {
        "on" => Some(MotionChoice::Full),
        "off" | "reduced" => Some(MotionChoice::Reduced),
        "system" => Some(MotionChoice::System),
        _ => None,
    }
}

impl WordApp {
    /// Opens the suite folder this machine shares with the other Craft apps, in place of the in-memory suite the app
    /// starts with. The one place the app opens the suite: the desktop and the web app both call it, and the web's
    /// folder is the browser's storage once craft-libs' `SuiteDir::resolve` gives it one.
    ///
    /// `fresh_profile` is [`WordApp::is_fresh_profile`] of the report the preferences opened with.
    pub fn open_suite(&mut self, ctx: &egui::Context, fresh_profile: bool) {
        self.open_suite_in(ctx, &craft::theme_store::SuiteDir::resolve(false), fresh_profile);
    }

    /// Opens the suite folder `dir`.
    pub(crate) fn open_suite_in(&mut self, ctx: &egui::Context, dir: &craft::theme_store::SuiteDir, fresh_profile: bool) {
        use craft::theme_store::{StoreOptions, SuiteWatch};
        let ctx = ctx.clone();
        let options = StoreOptions::new(concat!("wordcraft ", env!("CARGO_PKG_VERSION")));
        self.start_suite(SuiteWatch::open(dir, options, move || ctx.request_repaint()), fresh_profile);
    }

    /// Follows the suite `watch` shows, in place of the one the app has.
    pub(crate) fn follow_watch(&mut self, watch: craft::theme_store::SuiteWatch) {
        self.suite = SuiteFollow::new(craft::theme_store::SuiteClient::new(watch), app_id(), defaults());
    }

    /// The mode WordCraft shows: its own choice over the suite's.
    pub(crate) fn interface_mode(&self) -> ModeChoice {
        self.suite.selection().mode
    }

    /// The motion WordCraft shows: its own choice over the suite's.
    pub(crate) fn interface_motion(&self) -> MotionChoice {
        self.suite.selection().motion
    }

    /// Writes `change` to WordCraft's own choice and takes it in at once.
    pub(crate) fn choose_appearance(&mut self, change: SelectionChange) {
        if change.is_empty() {
            return;
        }
        self.suite.choose(change);
        self.suite.sync();
    }

    /// Sets the interface mode in WordCraft's own choice (`ui.theme`, `ui.dark`, View › Interface Theme).
    pub(crate) fn set_interface_mode(&mut self, mode: ModeChoice) {
        self.choose_appearance(SelectionChange::mode(mode));
    }

    /// Sets the motion in WordCraft's own choice (`ui.animations`).
    pub(crate) fn set_interface_motion(&mut self, motion: MotionChoice) {
        self.choose_appearance(SelectionChange::motion(motion));
    }

    /// What an Appearance menu row does: a pick writes WordCraft's own choice, Import runs the import, Settings opens
    /// File › Options on its General page, where the Appearance group is.
    pub(crate) fn run_theme_choice(&mut self, choice: &ThemeChoice) {
        match choice {
            ThemeChoice::Import => self.suite.run(AppearanceAction::Import),
            ThemeChoice::Settings => {
                self.ui.backstage = true;
                self.ui.backstage_page = "options".into();
                self.ui.options_pane = "general".into();
            }
            pick => {
                if let Some(change) = pick.change(self.suite.selection()) {
                    self.choose_appearance(change);
                }
            }
        }
    }

    /// The `app.theme` command the Appearance menu's rows run.
    pub(crate) fn theme_command(&mut self, params: &serde_json::Value) -> Result<serde_json::Value, String> {
        let command = craft::keymap::CommandRef::with_params(THEME_COMMAND, params.clone());
        let Some(choice) = ThemeChoice::from_command(&command) else {
            return Err(format!("unknown appearance choice {params}"));
        };
        self.run_theme_choice(&choice);
        Ok(serde_json::json!({"mode": mode_code(self.interface_mode()), "dark": self.ui_is_dark()}))
    }

    /// The motion the window draws with: `System` is no motion at all while the window is drawn by the processor,
    /// since every animated frame is then the whole window drawn in software (#2221).
    pub(crate) fn drawn_motion(&self, motion: MotionChoice) -> MotionChoice {
        if self.software_drawing && motion == MotionChoice::System { MotionChoice::Off } else { motion }
    }

    /// Puts what the suite chose for WordCraft into `env`: with a context, through the follow (the theme for the mode
    /// in effect included); before the first frame, the selection's values.
    pub(crate) fn follow_suite(&self, env: &mut RootEnv) {
        match &self.ctx {
            Some(ctx) => self.suite.apply(ctx, env),
            None => {
                let selection = self.suite.selection();
                env.mode = selection.mode;
                env.contrast = selection.contrast;
                env.motion = selection.motion;
                env.density = selection.size;
                env.text_size = selection.text_size;
            }
        }
        env.motion = self.drawn_motion(env.motion);
    }

    /// What WordCraft showed before it followed the suite: its own mode and motion from the settings older builds saved
    /// under `theme`, `dark` and `animations`, every other field its default. `Nothing` on a profile that had no
    /// preferences file.
    fn shown_before(&self) -> ShownBefore {
        if self.fresh_profile {
            return ShownBefore::Nothing;
        }
        let mode = match (self.ui.legacy_dark, self.ui.legacy_theme) {
            (Some(true), _) | (None, Some(LegacyMode::Dark)) => Some(ModeChoice::Dark),
            (Some(false), _) | (None, Some(LegacyMode::Light)) => Some(ModeChoice::Light),
            (None, Some(LegacyMode::System)) => Some(ModeChoice::System),
            (None, None) => None,
        };
        let motion = self.ui.legacy_animations.map(|m| match m {
            LegacyMotion::On => MotionChoice::Full,
            LegacyMotion::Off => MotionChoice::Reduced,
            LegacyMotion::System => MotionChoice::System,
        });
        ShownBefore::Own(SuiteChoice { mode, motion, ..SuiteChoice::default() })
    }

    /// Follows `watch`, the suite folder on disk, and adopts it once: the look the settings showed becomes WordCraft's
    /// own choice. Called once per start, never on a later switch of folder.
    pub(crate) fn start_suite(&mut self, watch: craft::theme_store::SuiteWatch, fresh_profile: bool) {
        self.follow_watch(watch);
        self.fresh_profile = fresh_profile;
        self.suite_on_disk = true;
        self.suite.adopt(self.shown_before());
    }

    /// Adopts on the in-memory suite the app starts with (a Nightly build or a run without preferences), so it shows
    /// the look the settings held too. The mark does not outlast the run, so the old keys stay in the file.
    pub fn adopt_in_memory(&mut self, fresh_profile: bool) {
        self.fresh_profile = fresh_profile;
        self.suite.adopt(self.shown_before());
    }

    /// Drops the old keys from the preferences once the suite on disk holds the adoption.
    fn drop_legacy_appearance(&mut self) {
        if self.suite_on_disk && self.suite.adopted() {
            self.ui.legacy_theme = None;
            self.ui.legacy_dark = None;
            self.ui.legacy_animations = None;
        }
    }

    /// Writes the Appearance group's draft (File › Options is a live page: each change is written at once) and keeps
    /// where the next change goes.
    pub(crate) fn commit_appearance(&mut self) {
        let draft = std::mem::take(&mut self.appearance_draft);
        let target = draft.target;
        self.suite.commit(draft);
        self.appearance_draft = AppearanceDraft { target, ..AppearanceDraft::default() };
    }

    /// Whether File › Options shows the General page, which holds the Appearance group.
    fn appearance_group_open(&self) -> bool {
        self.ui.backstage && self.ui.backstage_page == "options" && self.ui.options_pane == "general"
    }

    /// One frame's suite work, from [`WordApp::frame_input`] on the input it built: drops the old preference keys once the suite holds the adoption,
    /// tells the follow whether the Appearance group is open (an import then lands in its draft), runs the follow's
    /// frame and puts the group's imported theme in the draft.
    pub(crate) fn appearance_frame(&mut self, ctx: &egui::Context, input: &mut FrameInput) {
        self.drop_legacy_appearance();
        if self.appearance_group_open() {
            self.suite.preview(Some(&self.appearance_draft));
        } else {
            self.suite.preview(None);
        }
        if self.suite.frame(ctx, input) {
            ctx.request_repaint();
        }
        input.root.motion = self.drawn_motion(input.root.motion);
        if let Some(id) = self.suite.take_imported()
            && let Some(def) = self.suite.client().preview(&id)
        {
            self.appearance_draft.change = std::mem::take(&mut self.appearance_draft.change).then(SelectionChange::pick_theme(&def));
            self.commit_appearance();
        }
    }
}
