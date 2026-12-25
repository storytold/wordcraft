use super::services::Services;
use super::state::{AutoSaveBlock, PromptSave, keeps_everything};
use super::{
    DEFAULT_TAB, MAX_DICTIONARY, MAX_RECENT, SaveInFlight, Session, Status, Value, WordApp, applied_font, canvas, chrome, crop, dialogs, documents,
    file_dialogs, i18n, json, panes, printing, push_recent_font, read_aloud, recent_fonts_from, ribbon, system_clipboard, table_pen, theme,
    updates_ui, window_ui, windows, zotero,
};
use craft::platform::clock::monotonic_ms;
use craft::theme::ComponentSet;
use craft::ui::runtime::commands::CommandInput;
use craft::ui::runtime::cursor::WindowsTextCursor;
use craft::ui::runtime::env::{AltCodePages, ResolvedRoot, RootEnv, WheelSpeed};
use craft::ui::runtime::frame::{FrameInput, FrameOutput};
use craft::ui::runtime::windows::WindowHost;

pub(crate) mod command_board;
mod commands;
mod control;
mod files;
pub(crate) use files::Closing;
#[cfg(test)]
pub(crate) use files::suggested_stem;
pub(crate) mod fonts;
mod frame;
mod input;
mod pictures;
mod prefs;

#[cfg(test)]
pub(crate) use commands::works_without_document;
#[cfg(test)]
pub(crate) use control::bind_agent_roots;

/// WordCraft's own sizes over the size set. The display role is the File pages' titles (Info, Open, Print,
/// Options…), production's 26 pt semibold over its 15 pt section headings; the suite's display size (38 pt) is a
/// start screen's brand title, which WordCraft does not show.
static APP_SIZES: std::sync::LazyLock<std::sync::Arc<craft::theme::AppSizes>> = std::sync::LazyLock::new(|| {
    use craft::theme::SizeValue;
    let all = [("typography.display.size", 26.0), ("typography.display.line_height", 32.0)]
        .into_iter()
        .map(|(path, value)| (path.to_owned(), SizeValue::Number(value)))
        .collect();
    std::sync::Arc::new(craft::theme::AppSizes { all, ..Default::default() })
});

impl WordApp {
    /// Creates the app: adopts the system locale, then initializes the document session, UI state,
    /// services, printing, canvas, dialogs, previews and font tracking.
    pub fn new(session: Session, services: Services) -> Self {
        // The app's own icons (ribbon, menus) sit beside the framework's catalog; registering twice is a no-op.
        crate::icons::register();
        // Numeral › System follows the system locale, found here rather than in layout.
        if let Some(tag) = sys_locale::get_locale() {
            wordcraft_engine::set_system_locale(&tag);
        }
        // What the window shows starts as a new window's.
        let window_ui::WindowUi {
            canvas,
            restrict,
            spelling_review,
            status,
            announcement,
            previews,
            change_picture_target,
            recipient_list_pending,
            ribbon_dropped,
            nav_search_focus,
            nav_query,
            nav_results_gen,
            escape_free,
            status_counts,
            missing_fonts,
            export_error,
            last_autosave,
            equation_prev_tab,
            smart_art_item,
            outline_prev_tab,
            read_aloud_at,
            file_dialog,
            open_with,
            info_editing,
            shown_document,
            backstage_state,
            chrome,
            dialog_host,
            dialog_hooks,
            dialog_answers,
            edits,
            edits_gesture,
            keytips_active,
            options_state,
            print,
            shape_variation,
            equation_symbol_set,
            md_source_visit,
            more_colors,
            shared_selection,
            tab,
            backstage,
            backstage_page,
            nav_collapsed,
        } = window_ui::WindowUi::new(session.document_id());
        WordApp {
            session,
            ui: super::prefs::Prefs { tab, backstage, backstage_page, nav_collapsed, ..super::prefs::Prefs::default() },
            services,
            host: std::sync::Arc::new(craft::host::Host::builder(super::APP).i18n(i18n::catalogs()).lang(craft::i18n::Lang::EN).build()),
            settings: None,
            settings_notices: Default::default(),
            recent_details: Default::default(),
            command_catalog: None,
            command_catalog_mac: cfg!(target_os = "macos"),
            command_catalog_lang: "",
            key_overrides: Default::default(),
            command_states: Default::default(),
            command_states_cache: None,
            keytip_cache: None,
            search_cache: None,
            fonts_frames: 0,
            clipboard_published: false,
            clipboard_fenced: false,
            primary_published: 0,
            printing: Default::default(),
            pending_print_properties: None,
            print_feedback_seen: None,
            print_gen: 0,
            updates_rt: updates_ui::Runtime::default(),
            font_notice_seen: Vec::new(),
            font_notices: false,
            packs_rt: Default::default(),
            control: None,
            #[cfg(not(target_arch = "wasm32"))]
            agents: None,
            pass_roots: None,
            pass_synthetic: false,
            deferred_synthetic: false,
            synthetic_input: false,
            capture_token: 0,
            native_scale: 1.0,
            software_drawing: false,
            auto_scale_limit: f32::INFINITY,
            legacy_interface_size: None,
            applied_editing: None,
            frame_ms: 0.0,
            quit_requested: false,
            quit_recheck: false,
            autosave: true,
            zotero: zotero::ZoteroLink::default(),
            ctx: None,
            ime_origin: false,
            user_origin: false,
            read_aloud_error: None,
            autosave_path: None,
            autosave_choice: None,
            read_from: None,
            saves_in_flight: Vec::new(),
            file_panel_queue: None,
            fallback_chooser: false,
            font_generation: wordcraft_fonts::FontDb::global().generation(),
            #[cfg(test)]
            font_catalog: None,
            recovery_seen: false,
            no_document: None,
            parked: Default::default(),
            windows: windows::Windows::new(shown_document),
            closing: None,
            print_document: None,
            chooser_parents: Vec::new(),
            canvas,
            restrict,
            spelling_review,
            status,
            announcement,
            previews,
            change_picture_target,
            recipient_list_pending,
            ribbon_dropped,
            nav_search_focus,
            nav_query,
            nav_results_gen,
            escape_free,
            status_counts,
            missing_fonts,
            export_error,
            last_autosave,
            equation_prev_tab,
            smart_art_item,
            outline_prev_tab,
            read_aloud_at,
            file_dialog,
            open_with,
            info_editing,
            shown_document,
            backstage_state,
            chrome,
            dialog_host,
            dialog_hooks,
            dialog_answers,
            edits,
            edits_gesture,
            keytips_active,
            options_state,
            print,
            shape_variation,
            equation_symbol_set,
            md_source_visit,
            more_colors,
            shared_selection,
        }
    }

    /// The app with `host` as its services: files, jobs, settings sections and the language.
    pub fn with_host(mut self, host: std::sync::Arc<craft::host::Host>) -> Self {
        self.host = host;
        self
    }

    /// Whether saving is a download: the browser keeps the files, so there is no path to write to.
    pub(crate) fn browser_saves(&self) -> bool {
        self.host.files().browser_saves()
    }

    /// This frame's root values: the wheel speed, the Alt-code pages, the interface mode,
    /// motion, scale, direction and the component set (WordCraft takes the productivity set). Built from the saved settings every frame, so a change
    /// applies at once.
    pub fn root_env(&self) -> RootEnv {
        let lang = i18n::Lang::from_pref(&self.ui.language);
        let direction = if lang.rtl() { craft::i18n::Direction::Rtl } else { craft::i18n::Direction::Ltr };
        let locale = sys_locale::get_locale();
        #[cfg(windows)]
        let (ansi, oem) = craft::codepage::windows_code_pages(locale.as_deref());
        #[cfg(not(windows))]
        let (ansi, oem) = (1252, wordcraft_engine::cmd::text::oem_code_page(locale.as_deref()));
        let line = self.ui.scroll_speed.wheel_factor();
        #[cfg(not(target_arch = "wasm32"))]
        let point = self.ui.touchpad_scroll_speed.touchpad_factor();
        #[cfg(target_arch = "wasm32")]
        let point = self.ui.scroll_speed.wheel_factor();
        let mut env = RootEnv::new()
            .scale(self.ui.interface_size.scale(self.native_scale, self.auto_scale_limit))
            .direction(direction)
            .mode(self.ui.theme.mode())
            .wheel_speed(WheelSpeed::new(line, point))
            .alt_code_pages(AltCodePages::new(ansi, oem))
            .set(ComponentSet::Productivity);
        env.motion = self.ui.animations.motion_drawn(self.software_drawing);
        env.sizes = std::sync::Arc::clone(&APP_SIZES);
        // Windows can show its own I-beam white over a light field (#7757, #8983); other platforms ignore this.
        env.values.set(WindowsTextCursor::Painted);
        env
    }

    /// The window is drawn by the processor (`on`), as the desktop app finds once it knows the
    /// graphics adapter. Animations that follow the system then stop: the caret blinks without
    /// fading or gliding, and nothing fades, slides or spins. On in File › Options still animates.
    pub fn set_software_drawing(&mut self, on: bool) {
        self.software_drawing = on;
    }

    /// What this frame's mode and motion choices resolve to: the system's answer replaces `System`.
    /// Before the first frame there is no context to ask, and the system reports nothing.
    pub(crate) fn resolved_root(&self) -> ResolvedRoot {
        let root = self.root_env();
        match &self.ctx {
            Some(ctx) => root.resolved(ctx),
            None => root.resolved_for(craft::theme::SystemAppearance::default()),
        }
    }

    /// Whether the interface draws in dark mode, `System` resolved.
    pub(crate) fn ui_is_dark(&self) -> bool {
        self.resolved_root().mode == craft::theme::Mode::Dark
    }

    /// Whether interface animations run now: the choice and the system's reduced-motion setting resolved.
    pub(crate) fn animations_on(&self) -> bool {
        self.resolved_root().motion != craft::behavior::MotionMode::Off
    }

    /// Whether the system allows animations (it does not ask for reduced motion, or reports nothing).
    pub(crate) fn system_animations(&self) -> bool {
        self.ctx.as_ref().is_none_or(|ctx| !craft::ui::runtime::env::system_appearance(ctx).appearance.reduced_motion.unwrap_or(false))
    }

    /// Whether the current execution is driven by synthetic (control-channel) input and must not
    /// overwrite the user's system clipboard (#10737).
    pub(crate) fn synthetic_clipboard_fenced(&self, ctx: &egui::Context) -> bool {
        self.synthetic_input || system_clipboard::is_fenced(ctx)
    }

    /// Runs `f` with the synthetic-clipboard fence set to `active` (mirrored on `ctx` so host
    /// clipboard sinks such as `wordcraft-web` observe it too), restoring the previous state on return.
    pub(crate) fn with_synthetic_fence<R>(&mut self, ctx: &egui::Context, active: bool, f: impl FnOnce(&mut Self) -> R) -> R {
        let prev = std::mem::replace(&mut self.synthetic_input, active);
        system_clipboard::set_fenced(ctx, active);
        let result = f(self);
        self.synthetic_input = prev;
        system_clipboard::set_fenced(ctx, prev);
        result
    }

    /// Runs `f`, the clipboard sink of an action an event of this pass made (a key the page took, a click on a
    /// dialog's button), fenced only by this pass's own synthetic input: the frame after a synthetic step stays
    /// fenced for what that step queued, not for the user's own Copy and Cut (#10737).
    pub(crate) fn with_pass_fence<R>(&mut self, ctx: &egui::Context, f: impl FnOnce(&mut Self) -> R) -> R {
        self.with_synthetic_fence(ctx, self.pass_synthetic, f)
    }

    /// Before each frame's passes, from `embed::before_input`: runs the commands the runtime
    /// collected, binds the interface language, and returns the frame's input (root values,
    /// command states, host). It runs before `logic`, so what needs the frame's own flags
    /// (a late paste, the control channel) is in `logic`.
    pub fn frame_input(&mut self, out: FrameOutput) -> FrameInput {
        let from_synthetic = std::mem::take(&mut self.pass_synthetic);
        self.deferred_synthetic = from_synthetic;
        if let Some(ctx) = self.ctx.clone() {
            // The commands the last pass's keys fired act for whoever pressed them: an agent's
            // run inside its folders, as that pass did, and synthetic input stays off the system
            // clipboard (#10737).
            let roots = self.pass_roots.take();
            self.with_synthetic_fence(&ctx, from_synthetic, |app| {
                wordcraft_engine::file_access::confine(roots.as_ref(), || app.run_fired(&ctx, &out));
            });
            self.native_scale = theme::usable_scale(ctx.native_pixels_per_point().unwrap_or(1.0));
            if let Some(native) = ctx.native_pixels_per_point()
                && let Some(old) = self.legacy_interface_size.take()
            {
                self.ui.interface_size = theme::migrate_legacy_interface_size(old, native);
            }
            // Auto never draws larger than the smallest screen a window is on allows (#4030).
            let host = WindowHost::of(&ctx);
            self.auto_scale_limit = theme::auto_scale_limit_over(
                self.windows.viewports(&ctx).into_iter().filter_map(|v| host.monitor_of(v)).map(|m| (m.size_px, m.scale)),
                self.native_scale,
            );
        }
        self.fonts_frames = self.fonts_frames.saturating_add(1).min(2);
        let lang = i18n::Lang::from_pref(&self.ui.language);
        i18n::apply_language(lang);
        if self.host.lang() != lang.craft_lang() {
            self.host = std::sync::Arc::new(self.host.with_lang(lang.craft_lang()));
        }
        let commands: CommandInput = self.command_input();
        FrameInput::new(self.root_env()).commands(commands).host(self.host.clone())
    }

    /// Start-up with no document to open (#766): show File › Home (Blank document, the templates
    /// and Recent), as Word starts, when the Start screen setting is on (the default). No document
    /// is open until the user picks Blank document or a template or opens a file (#1129): Esc or
    /// the back arrow shows an empty window with the ribbon greyed out, as Word does. Hosts call
    /// this after [`WordApp::apply_prefs`] when they have nothing to open; [`WordApp::new`] never
    /// does, so tests, `ui_shot` and windows opened for a document start in the editor. Returns
    /// whether the Start screen shows.
    pub fn start_screen(&mut self) -> bool {
        if self.ui.start_screen {
            self.ui.backstage = true;
            self.ui.backstage_page = "home".into();
            self.backstage_state.focus_on_launch = true;
            self.no_document = Some(self.session.document_id());
            self.session.release_untitled_name();
        }
        self.ui.start_screen
    }

    /// Whether a document is open: false from a Start screen launch until the user creates or
    /// opens one (#1129).
    pub fn has_document(&self) -> bool {
        self.no_document != Some(self.session.document_id())
    }

    /// Whether a modal dialog is open on the drawn window: the rest of the window takes no
    /// clicks, keys or shortcuts until it closes (#3859). Another window's dialog does not block
    /// this one.
    pub(crate) fn modal_open(&self) -> bool {
        self.dialog_host.shows_modal()
    }

    /// The drawn window's dialog host.
    pub fn dialog_host_mut(&mut self) -> &mut craft::ui::dialog::DialogHost {
        &mut self.dialog_host
    }

    /// Terminal feedback also reaches the normal window when printing starts through control.
    pub fn poll_printing(&mut self, ctx: &egui::Context) {
        self.printing.poll(ctx);
        self.print_feedback();
    }

    /// Per-frame logic before layout: background work, the control channel, file results. A frame
    /// that plays input an agent sent runs inside the agent's folders ([`crate::agents`]).
    pub fn logic(&mut self, ctx: &egui::Context) {
        let roots = self.frame_roots(ctx);
        self.pass_roots = roots.clone();
        wordcraft_engine::file_access::confine(roots.as_ref(), || self.frame_logic(ctx));
    }

    /// [`WordApp::logic`] inside the frame's roots, if any.
    fn frame_logic(&mut self, ctx: &egui::Context) {
        let lang = i18n::Lang::from_pref(&self.ui.language);
        if self.ctx.is_none() {
            theme::set_dark_text_curve(ctx);
            self.ctx = Some(ctx.clone());
        }
        updates_ui::tick(self, ctx);
        crate::language_packs::tick(self);
        // PDFs and prints show a page reference or a REF to a missing bookmark in the
        // interface's language, as Word prints them in its own.
        wordcraft_engine::set_bookmark_error(i18n::tr(lang, "Error! Bookmark not defined."));
        wordcraft_engine::set_reference_error(i18n::tr(lang, "Error! Reference source not found."));
        // New documents are written in the interface's language when WordCraft can proof it
        // (a Polish interface: Polish spelling, grammar and hyphenation from the first word).
        // An English interface writes the region's English (English (UK) on a British system,
        // #1045), a Spanish one the region's Spanish (Spanish (Uruguay) on a Uruguayan system,
        // Spain's elsewhere, #3360).
        let editing = match lang.editing_lang() {
            Some(t) => Some(t.to_string()),
            None if lang.code() == "en" => self.session.region_english(),
            None if lang.code() == "es" => Some(self.session.region_spanish()),
            None => None,
        };
        if self.applied_editing.as_ref().is_none_or(|(l, e)| *l != lang || *e != editing) {
            self.session.set_editing_language(editing.as_deref());
            self.applied_editing = Some((lang, editing));
        }
        self.settle_saves();
        let native = self.windows.native();
        if native {
            self.printing.poll(ctx);
        } else {
            self.poll_printing(ctx);
        }
        // The active window's own work; with native windows each window does it again as it
        // draws, for itself.
        self.window_work(ctx);
        self.drain_inbox();
        crate::keys::tick_paste_wait(self, ctx);
        self.paste_arrived(ctx);
        // Focus hides the title bar's search box: a search left open there has no box to show it, and would keep
        // Escape from leaving Focus (#5398).
        if self.chrome.search && matches!(crate::chrome::Screen::of(&self.session.view), crate::chrome::Screen::Focus) {
            self.chrome.search = false;
        }
        self.pump_close_prompt();
        #[cfg(not(target_arch = "wasm32"))]
        self.sync_agents(ctx);
        self.control_logic(ctx);
        self.watch_fonts(ctx);
        // A script, an agent or a later result may have made another document the active one.
        self.sync_document();
        let document = self.session.document_id();
        self.session.recovery_tick();
        if self.session.document_id() != document {
            self.ui.backstage = false;
            self.sync_document();
        }
        if !self.recovery_seen && self.session.recovery_ready() {
            self.recovery_seen = true;
            if !self.session.recovery_documents().is_empty() && !self.session.dirty {
                self.ui.backstage = true;
                self.ui.backstage_page = "recover".into();
            }
        }
        if let Some(wait) = self.session.recovery_wait() {
            ctx.request_repaint_after(wait);
        }
        self.report_dirty();
        self.save_prefs_step(ctx);
    }

    /// A window's own work, with its state in place: print feedback for its document, Zotero,
    /// Read Aloud, its file dialog, AutoSave of its document. Runs in [`WordApp::logic`] for the
    /// active window and, with native windows, as each window draws.
    pub(crate) fn window_work(&mut self, ctx: &egui::Context) {
        if crate::keys::mod_shift_v_key_pressed(ctx) {
            self.canvas.mod_shift_v_pressed = true;
        }
        crate::windows::arrange::poll(self, ctx);
        if self.windows.native() {
            let doc = self.session.document_id();
            if self.print_document.is_none_or(|d| d == doc || !self.session.is_open(d)) {
                self.print_feedback();
            }
        }
        zotero::poll(self, ctx);
        read_aloud::poll(self, ctx);
        self.clear_stale_change_picture();
        let _ = self.poll_file_dialog();
        self.poll_open_with();
        self.autosave_tick(monotonic_ms());
        if self.autosaves() && self.session.dirty {
            ctx.request_repaint_after(std::time::Duration::from_millis(1000));
        }
    }

    /// Lay out the windows: on the desktop each open document's in its own native window
    /// ([`windows`]), on the web the one window.
    /// A frame that plays input an agent sent runs inside the agent's folders ([`crate::agents`]).
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let roots = self.frame_roots(&ctx).or_else(|| self.pass_roots.clone());
        self.pass_roots = roots.clone();
        let injected = WindowHost::of(&ctx).injected_pass();
        self.pass_synthetic |= injected;
        let active = injected || self.pass_synthetic || self.deferred_synthetic;
        self.with_synthetic_fence(&ctx, active, |app| {
            wordcraft_engine::file_access::confine(roots.as_ref(), || app.frame_ui(ui));
        });
    }

    /// [`WordApp::ui`] inside the frame's roots, if any.
    fn frame_ui(&mut self, ui: &mut egui::Ui) {
        if self.windows.native() {
            self.windows_ui(ui);
        } else {
            self.window_ui(ui);
        }
    }

    /// Whether a popup or modal takes keys over the drawn window. A document window's own layer
    /// takes keys as a focus scope, so it alone must not count: Escape would never leave Focus in
    /// any window but the root's.
    fn overlay_over_window(&self, ctx: &egui::Context) -> bool {
        use craft::ui::runtime::overlay::{OpenFilter, any_open, top};
        any_open(ctx, OpenFilter::Keys) && top(ctx) != Some(self.windows.shown_layer())
    }

    /// Lay out the drawn window. A command that brings another window's state in (New, Open,
    /// Switch Windows) ends this window's drawing for the frame: the rest would be the other
    /// window's.
    pub(crate) fn window_ui(&mut self, ui: &mut egui::Ui) {
        let window = self.windows.shown();
        let moved = |app: &WordApp| app.windows.shown() != window;
        let t0 = monotonic_ms();
        let ctx = ui.ctx().clone();
        self.canvas.take_focus_after_pass(&ctx);
        let injected = WindowHost::of(&ctx).injected_pass();
        self.pass_synthetic |= injected;
        let next_synthetic = injected || self.pass_synthetic || self.deferred_synthetic;
        let prev_synthetic = std::mem::replace(&mut self.synthetic_input, next_synthetic);
        system_clipboard::set_fenced(&ctx, next_synthetic);
        self.escape_free = self.dialog_host.is_empty()
            && !self.ui.backstage
            && !self.keytips_active
            && !self.overlay_over_window(&ctx)
            && !crate::chrome::search::is_open(self);
        // A failed Recent open, or a failed Save As, is news only until File closes (#2938).
        if !self.ui.backstage {
            self.backstage_state.clear_errors();
            self.export_error.clear();
        }
        let regions = self.paint_window(ui);
        if !moved(self) {
            self.show_overlays(ui, &ctx, &regions);
        }
        // Last in the pass: the Escape that nothing in the window took.
        if !moved(self) {
            crate::keys::window_cancel(self, &ctx);
        }
        if !moved(self) {
            // Publish settled non-empty selections to the primary selection (#6473).
            crate::system_clipboard::share_selection(self, &ctx);
            self.frame_ms = monotonic_ms() - t0;
            // Typing and formatting land here, after `logic` has reported.
            self.report_dirty();
        }
        // The synthetic step this frame took is done even when drawing ended early.
        self.control_ui(&ctx);
        self.synthetic_input = prev_synthetic;
        system_clipboard::set_fenced(&ctx, prev_synthetic);
    }
}
