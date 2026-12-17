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
            primary_published: 0,
            printing: Default::default(),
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

    /// Before each frame's passes, from `embed::before_input`: runs the commands the runtime
    /// collected, binds the interface language, and returns the frame's input (root values,
    /// command states, host). It runs before `logic`, so what needs the frame's own flags
    /// (a late paste, the control channel) is in `logic`.
    pub fn frame_input(&mut self, out: FrameOutput) -> FrameInput {
        if let Some(ctx) = self.ctx.clone() {
            // The commands the last pass's keys fired act for whoever pressed them: an agent's
            // run inside its folders, as that pass did.
            let roots = self.pass_roots.take();
            wordcraft_engine::file_access::confine(roots.as_ref(), || self.run_fired(&ctx, &out));
            self.canvas.take_focus_after_pass(&ctx);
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
        self.autosave_tick(monotonic_ms());
        if self.autosaves() && self.session.dirty {
            ctx.request_repaint_after(std::time::Duration::from_millis(1000));
        }
    }

    /// Lay out the windows: on the desktop each open document's in its own native window
    /// ([`windows`]), on the web the one window.
    /// A frame that plays input an agent sent runs inside the agent's folders ([`crate::agents`]).
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let roots = self.frame_roots(ui.ctx()).or_else(|| self.pass_roots.clone());
        self.pass_roots = roots.clone();
        wordcraft_engine::file_access::confine(roots.as_ref(), || self.frame_ui(ui));
    }

    /// [`WordApp::ui`] inside the frame's roots, if any.
    fn frame_ui(&mut self, ui: &mut egui::Ui) {
        if self.windows.native() {
            self.windows_ui(ui);
        } else {
            self.window_ui(ui);
        }
    }

    /// The row menu's own rects, inset by a pixel so a document click exactly on the toolbar's
    /// lower edge still moves the menu. The menu body is recorded as the entry's anchor; `rect`
    /// covers its companion toolbar. The whole canvas is neither, so document clicks remain free.
    pub(crate) fn row_menu_body_contains(&self, ctx: &egui::Context, at: egui::Pos2) -> bool {
        [self.window_id("canvas_row_menu"), self.window_id("nav_row_menu")].iter().any(|menu| {
            craft::ui::runtime::overlay::family(ctx, *menu)
                .iter()
                .filter_map(|id| craft::ui::runtime::overlay::entry(ctx, *id))
                .any(|entry| entry.rect.expand(-1.0).contains(at) || entry.anchor.is_some_and(|rect| rect.expand(-1.0).contains(at)))
        })
    }

    /// A popup from another owner that lies over the document surface: a ribbon dropdown, a
    /// palette, a list. The document's own row menus are excluded so a right click can still move
    /// an open context menu; every other popup owns the click and the document must not act on it
    /// (#10132 re-review).
    pub(crate) fn popup_over_document_contains(&self, ctx: &egui::Context, at: egui::Pos2) -> bool {
        use craft::ui::runtime::overlay::{family, open_popups};
        let document_menus: Vec<_> =
            [self.window_id("canvas_row_menu"), self.window_id("nav_row_menu")].into_iter().flat_map(|menu| family(ctx, menu)).collect();
        open_popups(ctx).iter().any(|(id, opener, rect)| !document_menus.contains(id) && (rect.contains(at) || opener.contains(at)))
    }

    /// A primary release on the menu body, its anchor or a companion control must not dismiss
    /// the menu: the anchor is part of the menu's dismissal zone, unlike the canvas fallback's.
    fn row_menu_contains(&self, ctx: &egui::Context, at: egui::Pos2) -> bool {
        if self.row_menu_body_contains(ctx, at) {
            return true;
        }
        [self.window_id("canvas_row_menu"), self.window_id("nav_row_menu")].iter().any(|menu| {
            craft::ui::runtime::overlay::family(ctx, *menu)
                .iter()
                .filter_map(|id| craft::ui::runtime::overlay::entry(ctx, *id))
                .any(|entry| entry.rect.contains(at) || entry.anchor.is_some_and(|rect| rect.contains(at)))
        })
    }

    /// A left click outside a context menu closes it. The overlay absorbs the primary press, so
    /// the app only sees its release; on a busy frame the press and release arrive together. The
    /// old press latch treated that pair as a click on a menu row and left the menu up, which is
    /// why a plain left click could fail to dismiss it. Decide from the release point alone: if it
    /// is outside the menu family (rows and the companion toolbar included), clear the app state
    /// that would otherwise reopen the menu on the next pass.
    fn primary_releases(ctx: &egui::Context) -> Vec<(usize, egui::Pos2)> {
        ctx.input(|i| {
            i.events
                .iter()
                .enumerate()
                .filter_map(|(idx, event)| match event {
                    egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, .. } => Some((idx, *pos)),
                    _ => None,
                })
                .collect()
        })
    }

    /// Whether any primary release in this batch dismisses one menu. Checking every release (not
    /// just the last) keeps an earlier outside release from being hidden by a later inside one
    /// (#10132 re-review). A touch at or after a release opened that menu in this batch, so that
    /// release must not close it.
    fn release_dismisses(open: bool, touch: Option<usize>, releases: &[(usize, egui::Pos2)], inside: impl Fn(egui::Pos2) -> bool) -> bool {
        open && releases.iter().any(|(idx, at)| !inside(*at) && touch.is_none_or(|t| t < *idx))
    }

    fn dismiss_context_menus_after_primary_release(&mut self, ctx: &egui::Context) {
        let releases = Self::primary_releases(ctx);
        if releases.is_empty() {
            return;
        }
        let nav_menu = self.window_id("nav_row_menu");
        let nav_open = crate::panes::section_menu_open(ctx, nav_menu);
        let nav_touch = crate::panes::section_menu_touch(ctx, nav_menu);
        let canvas_dismiss =
            Self::release_dismisses(self.canvas.context_menu_open, self.canvas.context_menu_touch, &releases, |at| self.row_menu_contains(ctx, at));
        let nav_dismiss = Self::release_dismisses(nav_open, nav_touch, &releases, |at| self.row_menu_contains(ctx, at));
        if !canvas_dismiss && !nav_dismiss {
            return;
        }
        let mut dismissed = false;
        if canvas_dismiss {
            self.canvas.context_menu_open = false;
            self.canvas.context_menu_at = None;
            self.canvas.context_menu_touch = None;
            self.canvas.clear_secondary_press();
            dismissed = true;
        }
        if nav_dismiss && crate::panes::clear_section_menu_state(ctx, nav_menu) {
            dismissed = true;
        }
        if dismissed {
            ctx.request_repaint();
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
        // The menus' touches belong to this frame's event batch; indices are only comparable
        // within one frame, so drop the previous ones. Both are cleared here at window scope,
        // before panes are drawn, so a hidden Navigation pane cannot retain a stale opening touch
        // (#10132 re-review).
        self.canvas.context_menu_touch = None;
        let nav_menu = self.window_id("nav_row_menu");
        crate::panes::clear_section_menu_touch(ui.ctx(), nav_menu);
        let window = self.windows.shown();
        let moved = |app: &WordApp| app.windows.shown() != window;
        let t0 = monotonic_ms();
        let ctx = ui.ctx().clone();
        // `enter_window` has installed this window's `CanvasState`. Pair secondary presses once
        // here, before the navigation pane and canvas fallbacks consume the result (#10132 review).
        crate::canvas::track_secondary_press(self, &ctx);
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
            self.dismiss_context_menus_after_primary_release(&ctx);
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The release that opened a menu is the latest primary release in its event batch, so its
    /// index equals `primary_idx`. Dismissing on it closes the menu the user just opened
    /// (#10132 finding 4901369395 follow-up).
    #[test]
    fn opening_primary_release_does_not_dismiss_the_menu_it_opened() {
        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("teh")), Default::default());
        let ctx = egui::Context::default();
        let at = egui::pos2(40.0, 60.0);
        app.canvas.context_menu_open = true;
        app.canvas.context_menu_at = Some(at);
        ctx.input_mut(|i| {
            i.events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            });
        });
        app.canvas.context_menu_touch = Some(0);
        app.dismiss_context_menus_after_primary_release(&ctx);
        assert!(app.canvas.context_menu_open, "the opening release must not close its own menu");
    }

    /// A later release on the menu must not hide an earlier outside release in the same batch,
    /// while a touch at/after both releases still protects the menu they opened (#10132 re-review).
    #[test]
    fn an_earlier_outside_release_dismisses_even_with_a_later_inside_release() {
        let ctx = egui::Context::default();
        let outside = egui::pos2(40.0, 60.0);
        let inside = egui::pos2(400.0, 400.0);
        let btn = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        ctx.input_mut(|i| i.events = vec![btn(outside, true), btn(outside, false), btn(inside, true), btn(inside, false)]);
        let releases = WordApp::primary_releases(&ctx);
        assert_eq!(releases.len(), 2, "both primary releases are considered");
        assert!(
            WordApp::release_dismisses(true, None, &releases, |at| at == inside),
            "the outside release dismisses even though a later one is inside"
        );
        assert!(
            !WordApp::release_dismisses(true, Some(3), &releases, |at| at == inside),
            "a touch at or after the releases still protects the menu they opened"
        );
    }

    /// A Section menu opened by a secondary release records a secondary touch. A later primary
    /// release in the same batch is outside that menu and must clear it; the canvas menu's touch
    /// must not protect the navigation pane (#10132 review finding 4907628704).
    #[test]
    fn outside_primary_release_clears_nav_menu_opened_by_secondary() {
        let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("alpha")), Default::default());
        let ctx = egui::Context::default();
        let nav = app.window_id("nav_row_menu");
        let at = egui::pos2(40.0, 60.0);
        let state: crate::panes::SectionMenuState = (wordcraft_doc::Path::top(0), at, true, 0);
        ctx.data_mut(|d| d.insert_temp(nav, state));
        ctx.data_mut(|d| d.insert_temp(nav.with("opening_touch"), Some(0usize)));
        ctx.input_mut(|i| {
            i.events = vec![
                egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed: false, modifiers: Default::default() },
                egui::Event::PointerButton {
                    pos: egui::pos2(400.0, 400.0),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ];
        });
        app.dismiss_context_menus_after_primary_release(&ctx);
        assert!(!crate::panes::section_menu_open(&ctx, nav), "an outside left release closes the nav menu");
    }

    /// The window-scope reset drops the opening touch of a stale batch but leaves the menu itself
    /// open, so a hidden Navigation pane cannot keep an old touch that skips dismissal
    /// (#10132 re-review).
    #[test]
    fn clearing_the_nav_touch_at_window_scope_keeps_the_menu_open() {
        let ctx = egui::Context::default();
        let nav = egui::Id::new("nav_row_menu");
        let state: crate::panes::SectionMenuState = (wordcraft_doc::Path::top(0), egui::pos2(40.0, 60.0), true, 0);
        ctx.data_mut(|d| d.insert_temp(nav, state));
        ctx.data_mut(|d| d.insert_temp(nav.with("opening_touch"), Some(5usize)));
        crate::panes::clear_section_menu_touch(&ctx, nav);
        assert!(crate::panes::section_menu_open(&ctx, nav), "the menu itself stays open");
        assert!(crate::panes::section_menu_touch(&ctx, nav).is_none(), "the stale opening touch is dropped");
    }
}
