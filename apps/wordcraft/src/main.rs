//! WordCraft desktop app.
//!
//! Usage: `wordcraft [--control <port>] [--sample] [files…]`; `--help` prints `USAGE`.
//!
//! `--control <port>` (or `WORDCRAFT_CONTROL_PORT`) starts a localhost JSON-lines control server:
//! `{"id":1,"key":"…","method":"engine.execute","params":{"command":"text.insert","params":{"text":"Hi"}}}`.
//! Every request needs the key the app writes to `<settings>/control-key.<instance>` (mode 0600,
//! removed on exit). See `docs/control-protocol.md`.
#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod animations;
#[cfg(target_os = "linux")]
mod appimage_env;
#[cfg(target_os = "macos")]
mod apple_events;
mod clipboard;
mod control_server;
mod default_apps;
mod file_dialogs;
#[cfg(any(target_os = "windows", target_os = "macos", test))]
mod graphics;
mod logging;
mod prefs_saver;
mod print;
mod region;
#[cfg(target_os = "macos")]
mod traffic_lights;

use wordcraft_engine::Session;
use wordcraft_ui_egui::{
    Services, UiState, WordApp,
    window_geometry::{RawWindowState, WindowGeometry, reachable, take_rescue},
};

/// The app, the restored window geometry (or, with none, the default: no position) until the
/// first frame that knows the monitor has checked it, the control server's key file (removed on
/// exit), the file dialogs the app asked for, this frame's raw host window state, what saves the
/// preferences when they change (none when preferences are off) and, on macOS, the documents
/// opened from Finder.
struct App(
    WordApp,
    Option<WindowGeometry>,
    Option<control_server::KeyFile>,
    file_dialogs::Launcher,
    // The host's answer for this frame. `InputState` still describes the last painted frame on
    // a hidden logic tick.
    RawWindowState,
    Option<prefs_saver::PrefsSaver>,
    #[cfg(target_os = "macos")] fmv_macos_events::Inbox,
);

impl eframe::App for App {
    /// Advances one desktop frame: polls Finder events on macOS, runs the app and its file dialogs,
    /// fits or rescues the window and maximizes it after opening, then gates a close or quit request
    /// on unsaved changes and active printing.
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        #[cfg(target_os = "macos")]
        apple_events::poll(&self.6, &mut self.0, ctx);
        self.0.logic(ctx);
        self.3.show(frame);
        let mut window = self.4;
        // Only until the off-screen check below has run: it is the one reader.
        if self.1.is_some() {
            let (on_a_monitor, primary_monitor_rect) = monitor_geometry(frame, ctx.pixels_per_point());
            window.on_a_monitor = on_a_monitor;
            window.primary_monitor_rect = primary_monitor_rect;
        }
        // A window that doesn't fit on its screen (the default size on a laptop) shrinks to fit
        // there, so all of the scroll bar can be dragged (#1215). Checked on the frame that first
        // knows the monitor: the off-screen check below takes the pending geometry then.
        if let Some((pos, size)) = self.1.and_then(|g| g.fit_on_monitor(&window)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos));
            let b = self.0.window_builder().clone().with_inner_size(size);
            self.0.set_window_builder(b);
        }
        // The geometry saved for the next start is the active window's.
        let prev = self.0.ui.window;
        // Another document window's state is the one it last painted with: the host reports only
        // the root window's for this frame.
        let active = self.0.active_viewport();
        let tracked = if active == egui::ViewportId::ROOT {
            window
        } else {
            ctx.input_for(active, |i| RawWindowState::from_viewport(Some(i.viewport()), Some(i.viewport_rect())))
        };
        self.0.ui.window = WindowGeometry::track(prev, &tracked);
        // The first frame, once the monitor is known (as `take_rescue` waits for): maximize a
        // window that opened at its normal size so it never flashed on screen half-opened.
        let maximize = self.1.and_then(|g| g.maximize_after_open()).filter(|_| window.monitor_size.is_some());
        if let Some(pos) = take_rescue(&mut self.1, &window) {
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos));
        }
        if let Some(command) = maximize {
            ctx.send_viewport_cmd(command);
        }
        // The window's close button: with other windows open only this window closes (the app
        // handles that while drawing it); the last one quits, asking first about unsaved changes
        // (`WordApp::close_requested`).
        let closing = ctx.input(|i| i.viewport().close_requested());
        if closing && (self.0.closes_a_window() || !self.0.close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        } else if (closing || self.0.quit_requested) && !self.0.printing.busy() {
            // On macOS, letting eframe drop the window inside `-[NSApplication run]` aborts in
            // `-[_NSTouchBarFinderObservation invalidate]`. Command-Q calls `terminate:`. Once
            // the close is allowed, take that path instead of dropping the window on this turn.
            #[cfg(target_os = "macos")]
            {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.0.quit_requested = false;
                schedule_macos_terminate(&mut self.0, self.2.as_ref());
            }
            #[cfg(not(target_os = "macos"))]
            if self.0.quit_requested {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }
    /// Records this frame's native window state before forwarding the hook, so logic never reads a
    /// stale inner rectangle from a hidden tick.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // Keep this frame's native window state. `logic` must not read the last painted
        // `InputState` when a hidden Wayland tick reports no fresh inner rect.
        self.4 = RawWindowState::from_raw(raw);
        self.0.raw_input_hook(ctx, raw);
    }
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.0.ui(ui);
        self.3.show(frame);
        // Include changes made by dialogs and by the UI on an otherwise idle frame.
        if let Some(saver) = &mut self.5 {
            save_changed_prefs(saver, &mut AppPrefs { app: &self.0, path: prefs_path() }, ui.ctx(), std::time::Instant::now());
        }
    }
    fn on_exit(&mut self) {
        print::finish_pending_jobs();
        self.0.session.finish_recovery();
        // What this run changed and hasn't saved yet; without a saver (preferences off), as ever.
        match &mut self.5 {
            Some(saver) => saver.flush(&mut AppPrefs { app: &self.0, path: prefs_path() }),
            None => save_prefs(&self.0),
        }
        if let Some(key_file) = &self.2 {
            key_file.remove();
        }
    }
}

/// Whether a grippable part of the window is on a monitor, and the primary monitor bounds.
/// Winit reports physical pixels; egui positions use points. `None` where the platform cannot
/// report the window or primary monitor (Wayland, headless).
fn monitor_geometry(frame: &eframe::Frame, pixels_per_point: f32) -> (Option<bool>, Option<egui::Rect>) {
    let Some(w) = frame.winit_window() else {
        return (None, None);
    };
    if !pixels_per_point.is_finite() || pixels_per_point <= 0.0 {
        return (None, None);
    }
    let Some(pos) = w.outer_position().ok() else {
        return (None, None);
    };
    let size = w.outer_size();
    let physical_rect = |(x, y): (i32, i32), (width, height): (u32, u32)| {
        egui::Rect::from_min_size(egui::pos2(x as f32, y as f32), egui::vec2(width as f32, height as f32))
    };
    let monitors: Vec<egui::Rect> =
        w.available_monitors().map(|m| physical_rect((m.position().x, m.position().y), (m.size().width, m.size().height))).collect();
    let on_a_monitor = (!monitors.is_empty()).then(|| reachable(physical_rect((pos.x, pos.y), (size.width, size.height)), &monitors));
    let primary_monitor_rect = w.primary_monitor().map(|m| {
        let pos = m.position();
        let size = m.size();
        egui::Rect::from_min_size(
            egui::pos2(pos.x as f32, pos.y as f32) / pixels_per_point,
            egui::vec2(size.width as f32, size.height as f32) / pixels_per_point,
        )
    });
    (on_a_monitor, primary_monitor_rect)
}

/// Quit the way Command-Q does, on the next turn of the main queue.
///
/// Called when the window is closing. Doing it on the next turn lets the close
/// button's display cycle finish while the window still exists; `terminate:`
/// then ends the process. Preferences are written and the control key file is
/// removed first, as `on_exit` does, because a fallback [`std::process::exit`]
/// skips `on_exit`. A second close while a quit is already scheduled is ignored.
#[cfg(target_os = "macos")]
fn schedule_macos_terminate(app: &mut WordApp, key_file: Option<&control_server::KeyFile>) {
    use std::sync::atomic::{AtomicBool, Ordering};
    if app.printing.busy() {
        return;
    }
    static QUIT: AtomicBool = AtomicBool::new(false);
    if QUIT.swap(true, Ordering::Relaxed) {
        return;
    }
    log::info!("window close: quitting");
    // This path can bypass on_exit. Join the owned workers before termination and cleanup.
    print::finish_pending_jobs();
    app.session.finish_recovery();
    save_prefs(app);
    if let Some(key_file) = key_file {
        key_file.remove();
    }
    dispatch2::DispatchQueue::main().exec_async(|| {
        if let Some(mtm) = objc2::MainThreadMarker::new() {
            objc2_app_kit::NSApplication::sharedApplication(mtm).terminate(None);
        }
        // `terminate:` does not return when it succeeds. If it did, leave anyway:
        // staying up after the close was cancelled would trap the user in the window.
        std::process::exit(0);
    });
}

/// `ui.json` in the settings folder, which the MCP bridge also uses to find the control key.
fn prefs_path() -> Option<std::path::PathBuf> {
    wordcraft_control_key::settings_dir().map(|b| b.join("ui.json"))
}

/// Where the log files live: `logs` in the preferences folder (see `logging`).
fn log_dir() -> Option<std::path::PathBuf> {
    Some(prefs_path()?.parent()?.join("logs"))
}

/// `custom-dictionary.txt` in the settings folder: the words Add to Dictionary kept (#40).
fn user_dict_path() -> Option<std::path::PathBuf> {
    wordcraft_control_key::settings_dir().map(|b| b.join(wordcraft_engine::Session::USER_DICT_FILE))
}

fn load_user_dictionary(app: &mut WordApp) {
    if !prefs_enabled() {
        return;
    }
    if let Some(p) = user_dict_path() {
        wordcraft_proof::load_user_dictionary(&p);
        app.session.user_dict_path = Some(p);
    }
}

/// Runs without preferences (`WORDCRAFT_NO_PREFS`, agents' test runs) neither read nor write them.
fn prefs_enabled() -> bool {
    std::env::var_os("WORDCRAFT_NO_PREFS").is_none()
}

/// Compare future changes against the exact settings this window loaded. Another
/// process may change the file during startup. Capture the baseline before migration.
fn load_prefs(app: &mut WordApp, saved: UiState) -> Option<serde_json::Value> {
    let baseline = serde_json::to_value(&saved).ok();
    app.apply_prefs(saved);
    baseline
}

/// Fonts the user added (#582) live in `fonts` in the settings folder: load them, and store fonts
/// added later there. Runs without preferences neither read nor keep them.
fn load_user_fonts() {
    if !prefs_enabled() {
        return;
    }
    let Some(dir) = wordcraft_control_key::settings_dir().map(|d| d.join("fonts")) else { return };
    let (loaded, skipped) = wordcraft_fonts::FontDb::global().load_user_fonts(&dir);
    if !loaded.is_empty() || !skipped.is_empty() {
        log::info!("user fonts: {} loaded, {} skipped from {}", loaded.len(), skipped.len(), dir.display());
    }
}

/// The saved preferences, read before the window opens for its geometry and, on Linux and the
/// BSDs, the display server (`load_prefs` runs after).
fn saved_ui() -> Option<UiState> {
    if !prefs_enabled() {
        return None;
    }
    let bytes = std::fs::read(prefs_path()?).ok()?;
    UiState::from_json(&bytes)
}

/// Whether the window runs through XWayland (X11) rather than native Wayland, and the log line
/// saying why. `WORDCRAFT_WAYLAND` wins (`0`, `false`, `no` or `off` asks for X11, any other value
/// for Wayland), then File › Options › Advanced › Linux display server (#2184). Automatic is X11
/// whenever there's an X server: winit has no file drag-and-drop on Wayland, so dropping files from
/// the file manager showed a "no" cursor. X11 is only forced with an X server (`DISPLAY`), and
/// unforced winit picks Wayland when it's there and X11 otherwise, so a choice that isn't
/// available falls back to the other instead of failing to start.
#[cfg(all(unix, not(target_os = "macos")))]
fn uses_x11(setting: wordcraft_ui_egui::DisplayServer, env: impl Fn(&str) -> Option<std::ffi::OsString>) -> (bool, String) {
    use wordcraft_ui_egui::DisplayServer;
    let set = |name: &str| env(name).is_some_and(|v| !v.is_empty());
    let (wanted, by) = match env("WORDCRAFT_WAYLAND") {
        Some(v) if matches!(v.to_string_lossy().trim().to_ascii_lowercase().as_str(), "0" | "false" | "no" | "off") => {
            (DisplayServer::X11, "WORDCRAFT_WAYLAND")
        }
        Some(_) => (DisplayServer::Wayland, "WORDCRAFT_WAYLAND"),
        None => (setting, "the setting"),
    };
    let x11 = wanted != DisplayServer::Wayland && set("DISPLAY");
    let runs = if x11 {
        "X11"
    } else if set("WAYLAND_DISPLAY") || set("WAYLAND_SOCKET") {
        "native Wayland"
    } else if set("DISPLAY") {
        "X11 (no Wayland)"
    } else {
        "neither (no Wayland or X server found)"
    };
    (x11, format!("display: {runs}; {} asks for {}", by, wanted.code()))
}

fn save_prefs(app: &WordApp) {
    if !prefs_enabled() {
        return;
    }
    let Some(p) = prefs_path() else { return };
    match serde_json::to_vec_pretty(&app.prefs()).map_err(|e| format!("cannot serialize: {e}")).and_then(|bytes| store_prefs(&p, &bytes)) {
        Ok(()) => {}
        Err(e) => log::warn!("preferences: {e}"),
    }
}

/// The running app's preferences and `ui.json` at `path`, for [`prefs_saver`].
struct AppPrefs<'a> {
    app: &'a WordApp,
    path: Option<std::path::PathBuf>,
}

impl prefs_saver::Store for AppPrefs<'_> {
    fn current(&mut self) -> Option<serde_json::Value> {
        serde_json::to_value(self.app.prefs()).map_err(|e| log::warn!("preferences: cannot serialize: {e}")).ok()
    }
    fn disk(&mut self) -> Option<serde_json::Value> {
        let bytes = std::fs::read(self.path.as_deref()?).ok()?;
        // Preserve top-level settings written by newer versions. The initial
        // comparison uses only settings this version knows how to edit.
        let mut disk: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        let settings = disk.as_object_mut()?;
        settings.remove("dark");
        settings.remove("interfaceSize");
        let known = serde_json::to_value(UiState::from_json(&bytes)?).ok()?;
        for (key, value) in known.as_object()? {
            settings.insert(key.clone(), value.clone());
        }
        Some(disk)
    }
    fn write(&mut self, bytes: &[u8]) -> Result<(), String> {
        let path = self.path.as_deref().ok_or("no settings folder")?;
        store_prefs(path, bytes)
    }
}

/// One frame's part in saving the preferences as they change (#5740): the check, when due, and
/// the wake-up for the next one. After a check, a frame with input (which its drawing may still
/// act on) asks to be woken for the next check too, so a setting changed later in the frame is
/// saved without waiting for more input. An idle window isn't woken.
fn save_changed_prefs(saver: &mut prefs_saver::PrefsSaver, store: &mut impl prefs_saver::Store, ctx: &egui::Context, now: std::time::Instant) {
    match saver.tick(now, store) {
        Some(wait) => ctx.request_repaint_after(wait),
        None if ctx.input(|i| !i.events.is_empty()) => ctx.request_repaint_after(prefs_saver::INTERVAL),
        None => {}
    }
}

/// Write `bytes` to `ui.json` at `path`, making its folder.
fn store_prefs(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    write_prefs(path, bytes).map_err(|e| format!("cannot save {}: {e}", path.display()))
}

/// Writes `bytes` to a sibling temporary file and renames it over `path`, so a failed or
/// interrupted write leaves the previous preferences in place.
fn write_prefs(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "ui.json".into());
    let tmp = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    let written = std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// Native file dialogs, shown without blocking the window (`file_dialogs`, #94), File › Print
/// through the system spooler (`print`), the system clipboard's text, formatted copies,
/// pictures and format names (`clipboard`, #45, #584, #687, #833), the system's animation setting
/// (`animations`), and making WordCraft the default app for Word documents (`default_apps`, #295).
fn services(file_dialog: file_dialogs::Hook, ctx: &egui::Context) -> Services {
    Services {
        file_dialog: Some(file_dialog),
        printers: Some(print::discover()),
        print_native: Some(print::submit()),
        cancel_print: Some(print::cancel()),
        clipboard_picture: Some(Box::new(clipboard::picture)),
        make_default_app: default_apps::hook(),
        // Personal templates live in `Templates` in the settings folder (#2852), made on first save.
        templates_dir: wordcraft_control_key::settings_dir().map(|d| d.join("Templates")),
        animations_enabled: Some(animations::hook(ctx)),
        clipboard_text: Some(Box::new(clipboard::text)),
        clipboard_html: Some(Box::new(clipboard::html)),
        set_clipboard_rich: Some(Box::new(clipboard::set_rich)),
        clipboard_rtf: Some(Box::new(clipboard::rtf)),
        clipboard_formats: Some(Box::new(clipboard::formats)),
        ..Default::default()
    }
}

/// Window, Dock and taskbar icon.
fn app_icon() -> Option<egui::IconData> {
    #[cfg(target_os = "macos")]
    let png: &[u8] = include_bytes!("../../../assets/app-icon/wordcraft-macos-512.png");
    #[cfg(not(target_os = "macos"))]
    let png: &[u8] = include_bytes!("../../../assets/app-icon/hicolor/256x256/apps/ai.storyteller.wordcraft.png");
    eframe::icon_data::from_png_bytes(png).map_err(|e| log::warn!("app icon: {e}")).ok()
}

const USAGE: &str = "\
wordcraft — the WordCraft desktop app

USAGE:
  wordcraft [--sample] [--control PORT] [FILE…]

OPTIONS:
  --sample            open the sample document
  --control PORT      start the localhost control server on PORT, for agents and scripts
                      (or set WORDCRAFT_CONTROL_PORT); see docs/control-protocol.md
  --version           print the version
  -h, --help          print this help
";

/// The commit the build came from (short), or `dev`.
fn build_sha() -> &'static str {
    option_env!("WORDCRAFT_BUILD_SHA").map(|s| s.get(..8).unwrap_or(s)).unwrap_or("dev")
}

/// The arguments as text, and apart the files whose names aren't valid Unicode, such as a Latin-1
/// one (#1440). A `--control` port that isn't is an error.
fn text_args() -> (Vec<String>, Vec<std::path::PathBuf>) {
    let (mut args, mut files) = (Vec::new(), Vec::new());
    for (i, a) in std::env::args_os().skip(1).enumerate() {
        match a.into_string() {
            Ok(a) => args.push(a),
            Err(a) if args.last().is_some_and(|p| p == "--control") => {
                // Unlike `eprintln!`, never panics.
                let (n, lossy) = (i + 1, a.to_string_lossy());
                let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("wordcraft: argument {n} is not valid Unicode: {lossy}\n"));
                std::process::exit(2);
            }
            Err(a) => files.push(a.into()),
        }
    }
    (args, files)
}

/// The arguments without the ones macOS adds when it launches an app (#1103): `-psn_0_12345`, and
/// the `-NS…` / `-Apple…` options (`-AppleLanguages (en)`, `-NSDocumentRevisionsDebugMode YES`) with
/// the value after each. They are not files, and opening them as files fails.
fn without_launch_args(args: Vec<String>) -> Vec<String> {
    let mut kept = Vec::with_capacity(args.len());
    let mut args = args.into_iter().peekable();
    while let Some(a) = args.next() {
        if a.starts_with("-psn_") {
            continue;
        }
        if a.starts_with("-NS") || a.starts_with("-Apple") {
            // Its value, unless the next argument is another flag.
            args.next_if(|v| !v.starts_with('-'));
            continue;
        }
        kept.push(a);
    }
    kept
}

/// Open a file whose name isn't valid Unicode (#1440). `file.open` takes its path as text, so it
/// gets the file's bytes under the lossy name, and the document then keeps the real path to save to.
/// The bytes are read as `file.open` reads a path: only a regular file, and at most 2 GB. A Word
/// template starts a new document instead ([`WordApp::open_from_platform`]), which has no path.
fn open_non_unicode(app: &mut WordApp, path: &std::path::Path) {
    let name = path.to_string_lossy();
    let opened = wordcraft_engine::io::read_document(path)
        .and_then(|bytes| app.open_from_platform(&name, Some(&wordcraft_engine::cmd::insert::base64_encode(&bytes))));
    match opened {
        // Not when it waits for a password: that open names the document itself.
        Ok(r) if r.get("pending").is_none() && !wordcraft_ui_egui::documents::is_word_template(&name) => app.session.path = Some(path.into()),
        Ok(_) => {}
        Err(e) => {
            app.report_open_failure(&name, &e);
        }
    }
}

/// Parses the command line, installs logging and the panic hook, restores preferences and window
/// geometry, opens requested documents or the Start screen, starts the control server when
/// asked, and runs the eframe event loop.
fn main() -> eframe::Result {
    #[cfg(windows)]
    if let Some(code) = print::isolated::helper_mode() {
        std::process::exit(code);
    }
    // Windows: the update helper is a copy of this program started with `--finish-update`.
    #[cfg(windows)]
    if let Some(result) = craft_update::self_update::finish(&wordcraft_ui_egui::UPDATE_APP, &std::env::args_os().skip(1).collect::<Vec<_>>()) {
        std::process::exit(i32::from(result.is_err()));
    }
    // Linux: before anything reads another program's AppImage variables, or a thread starts (#5653).
    #[cfg(target_os = "linux")]
    let start_over_failed = appimage_env::drop_inherited();
    // Still carrying them, this process must never update itself: the update would replace the
    // other program's file.
    #[cfg(target_os = "linux")]
    let updates_unsafe = start_over_failed.is_some();
    #[cfg(not(target_os = "linux"))]
    let updates_unsafe = false;
    // First, so the panic hook and every start-up warning are recorded (`logging`).
    let logger = logging::install();
    logging::install_panic_hook();
    #[cfg(target_os = "linux")]
    if let Some(e) = start_over_failed {
        log::error!("couldn't start again without another program's AppImage variables, so the self-update is off in this window: {e}");
    }
    let mut control_port: Option<u16> = std::env::var("WORDCRAFT_CONTROL_PORT").ok().and_then(|p| p.parse().ok());
    let mut files = Vec::new();
    let mut sample = false;
    let (args, other_files) = text_args();
    // Only macOS (Finder / LaunchServices) adds these; elsewhere `-NS…` could be a real file name.
    let args = if cfg!(target_os = "macos") { without_launch_args(args) } else { args };
    let mut bad_control: Option<Option<String>> = None;
    let mut args = args.into_iter().peekable();
    while let Some(a) = args.next() {
        match a.as_str() {
            // A flag after `--control` stays a flag; a bad or missing port is an error (#1426).
            "--control" => {
                let port = args.next_if(|p| p.strip_prefix('-').is_none_or(|n| n.starts_with(|c: char| c.is_ascii_digit())));
                match port.as_deref().and_then(|p| p.parse::<std::num::NonZeroU16>().ok()) {
                    Some(p) => control_port = Some(p.get()),
                    None => bad_control = Some(port),
                }
            }
            "--sample" => sample = true,
            "--version" => {
                println!("wordcraft {} ({})", env!("CARGO_PKG_VERSION"), build_sha());
                return Ok(());
            }
            // Before the window opens (#968). Unlike `print!`, a closed stdout can't panic.
            "--help" | "-h" => {
                let _ = std::io::Write::write_all(&mut std::io::stdout(), USAGE.as_bytes());
                return Ok(());
            }
            _ => files.push(a),
        }
    }
    // After the loop, so `--version` later on the line still wins. Unlike `eprintln!`, never panics.
    if let Some(port) = bad_control {
        let got = port.map(|p| format!(", got {p:?}")).unwrap_or_default();
        let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("wordcraft: --control needs a port number from 1 to 65535{got}\n"));
        std::process::exit(2);
    }
    // The log file lives in the settings directory, next to the preferences; opened after the
    // arguments, so `--version` leaves no file behind. Records logged until now are written to it
    // first. Runs without preferences (agents' test runs) log to standard error only, so they
    // don't rotate away the user's own logs.
    if let Some(logger) = logger {
        match log_dir().filter(|_| prefs_enabled()) {
            Some(dir) => match logger.attach_dir(&dir) {
                Ok(path) => log::info!("WordCraft {} ({}), log file {}", env!("CARGO_PKG_VERSION"), build_sha(), path.display()),
                // Standard error only by now (`attach_dir` gave up on the file); unlike `eprintln!`, never panics.
                Err(e) => log::warn!("no log file: {e}"),
            },
            None => logger.no_file(),
        }
    }
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("WordCraft")
            .with_app_id("ai.storyteller.wordcraft")
            .with_inner_size([1440.0, 920.0])
            .with_min_inner_size([760.0, 480.0])
            .with_drag_and_drop(true)
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false),
        ..Default::default()
    };
    if let Some(icon) = app_icon() {
        options.viewport = options.viewport.with_icon(icon);
    }
    // Before eframe creates the wgpu instance: default Windows to DirectX 12 only, or OpenGL when
    // DirectX 12 has no GPU driver or this is a 32-bit build, and compile DirectX 12 shaders with
    // FXC, which needs no DLL of ours (#603; see graphics.rs).
    #[cfg(target_os = "windows")]
    graphics::configure(&mut options, eframe::wgpu::Backends::from_env());
    // Intel Macs: Metal's compiler aborts on wgpu's indirect-validation shaders (#2652). An x86_64
    // build under Rosetta on Apple silicon keeps them (#5199).
    #[cfg(target_os = "macos")]
    graphics::configure_indirect_validation(&mut options, graphics::skips_indirect_validation(true, cfg!(target_arch = "x86_64")));
    load_user_fonts();
    // Windows opened for further documents start like the first one, before its saved place.
    let window_builder = options.viewport.clone();
    let saved = saved_ui();
    let restored = saved.as_ref().and_then(|ui| ui.window?.sanitized());
    if let Some(window) = restored {
        options.viewport = window.apply(options.viewport);
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let (x11, why) = uses_x11(saved.as_ref().map(|ui| ui.display_server).unwrap_or_default(), |name| std::env::var_os(name));
        log::info!("{why}");
        if x11 {
            options.event_loop_builder = Some(Box::new(|b| {
                use winit::platform::x11::EventLoopBuilderExtX11;
                b.with_x11();
            }));
        }
    }
    // Registered before the event loop starts, so it catches the Finder event that launched us as
    // well as later ones. Lives until the event loop returns; the app creator only borrows it.
    #[cfg(target_os = "macos")]
    let apple_events = apple_events::AppleEvents::install();
    #[cfg(target_os = "macos")]
    let apple_events = &apple_events;
    eframe::run_native(
        "WordCraft",
        options,
        Box::new(move |cc| {
            // The system region picks the new document's paper, the units and the decimal
            // separator (#838).
            let region = region::system();
            let doc = if sample { wordcraft_engine::sample::sample_document() } else { wordcraft_engine::blank_document(&region) };
            let (file_dialog, dialogs) = file_dialogs::hook(&cc.egui_ctx);
            let mut session = Session::new(doc);
            session.system_region = region;
            let mut app = WordApp::new(session, services(file_dialog, &cc.egui_ctx));
            app.set_startup_update_check(true);
            let baseline = saved.and_then(|ui| load_prefs(&mut app, ui));
            // After the preferences, so the reason it gives is in the interface language.
            if updates_unsafe {
                app.disable_self_update();
            }
            load_user_dictionary(&mut app);
            // Language packs from the suite's font store; an Install click is the person's own.
            wordcraft_engine::packs::use_font_store(true);
            // A region chosen in File › Options replaces the system's for the first blank
            // document too (#838).
            if !sample && app.session.prefs.region.is_some() {
                let doc = app.session.blank_document();
                app.replace_startup_document(doc);
            }
            app.watch_desktop_theme(&cc.egui_ctx);
            if prefs_enabled()
                && let Some(dir) = wordcraft_control_key::settings_dir()
            {
                let ctx = cc.egui_ctx.clone();
                if let Err(e) = app.session.enable_recovery(dir.join("recovery"), std::sync::Arc::new(move || ctx.request_repaint())) {
                    log::warn!("local recovery unavailable: {e}");
                }
            }
            app.ui.window = restored;
            app.set_window_builder(window_builder);
            app.integrated_titlebar = cfg!(target_os = "macos");
            #[cfg(target_os = "macos")]
            if let Some(bar) = traffic_lights::title_bar() {
                log::info!("title bar: {bar:?}");
                app.mac_titlebar = bar;
            }
            let mut key_file = None;
            if let Some(port) = control_port
                && let Some((rx, file)) = control_server::start(port, cc.egui_ctx.clone(), wordcraft_control_key::settings_dir().as_deref())
            {
                app = app.with_control(rx);
                key_file = file;
            }
            // Nothing to open (no files, no sample, no control channel driving the editor): start
            // on File › Home, as Word does (#766), unless the Start screen option is off. Files
            // macOS hands over later open on top of it and close it (`apple_events`).
            if files.is_empty() && other_files.is_empty() && !sample && control_port.is_none() {
                app.start_screen();
            }
            // A Word template named here starts a new document based on it (#3433).
            for f in files {
                if let Err(e) = app.open_from_platform(&f, None) {
                    app.report_open_failure(&f, &e);
                }
            }
            for f in other_files {
                open_non_unicode(&mut app, &f);
            }
            // From here on, a changed preference is saved as it changes (#5740). What this run
            // changed is measured from the file as read: a setting migrated or cleaned up on
            // reading is this run's to save.
            let saver = if prefs_enabled() {
                let mut store = AppPrefs { app: &app, path: prefs_path() };
                let start = baseline.or_else(|| prefs_saver::Store::current(&mut store));
                start.map(|v| prefs_saver::PrefsSaver::new(v, std::time::Instant::now()))
            } else {
                None
            };
            Ok(Box::new(App(
                app,
                // With nothing restored, the window the system placed is checked all the same.
                Some(restored.unwrap_or_default()),
                key_file,
                dialogs,
                RawWindowState::default(),
                saver,
                #[cfg(target_os = "macos")]
                apple_events.connect(&cc.egui_ctx),
            )))
        }),
    )
}

// Not on macOS: APFS refuses file names that aren't valid UTF-8, so no such file can exist there.
#[cfg(all(test, unix, not(target_os = "macos")))]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn a_file_whose_name_isnt_unicode_opens_and_saves_back_to_itself() {
        let dir = std::env::temp_dir().join(format!("wc-app-non-utf8-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(std::ffi::OsString::from_vec(b"caf\xe9.txt".to_vec()));
        std::fs::write(&path, "Bonjour").unwrap();

        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
        open_non_unicode(&mut app, &path);
        assert_eq!(app.session.doc.plain_text(wordcraft_doc::StoryRef::Body).trim(), "Bonjour");
        assert_eq!(app.session.path.as_deref(), Some(path.as_path()));

        app.run("caret.docEnd", serde_json::json!({})).unwrap();
        app.run("text.insert", serde_json::json!({"text": " encore"})).unwrap();
        app.run("file.save", serde_json::json!({})).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("Bonjour encore"));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "a second file was written");

        // A file that can't be read is a warning, as one that fails to open by name is.
        open_non_unicode(&mut app, &dir.join(std::ffi::OsString::from_vec(b"gon\xe9.txt".to_vec())));
        assert_eq!(app.session.path.as_deref(), Some(path.as_path()));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// #2184: `WORDCRAFT_WAYLAND` beats the setting, Automatic keeps XWayland where there's an X
    /// server, and a choice that isn't available falls back to the other.
    #[test]
    fn the_display_server_follows_the_variable_then_the_setting() {
        use wordcraft_ui_egui::DisplayServer::{Auto, Wayland, X11};
        let x11 = |setting, vars: &[(&str, &str)]| {
            uses_x11(setting, |name| vars.iter().find(|(k, _)| *k == name).map(|(_, v)| std::ffi::OsString::from(v))).0
        };
        let both = [("DISPLAY", ":0"), ("WAYLAND_DISPLAY", "wayland-0")];
        assert!(x11(Auto, &both), "Automatic keeps XWayland, for file drag-and-drop");
        assert!(x11(X11, &both));
        assert!(!x11(Wayland, &both));
        for (value, wants_x11) in [("1", false), ("", false), ("yes", false), ("0", true), (" Off ", true), ("FALSE", true), ("no", true)] {
            let vars = [both[0], both[1], ("WORDCRAFT_WAYLAND", value)];
            for setting in [Auto, Wayland, X11] {
                assert_eq!(x11(setting, &vars), wants_x11, "WORDCRAFT_WAYLAND={value:?} beats {setting:?}");
            }
        }
        // Without an X server X11 isn't forced: winit connects to Wayland instead of failing.
        let wayland_only = [("WAYLAND_DISPLAY", "wayland-0"), ("DISPLAY", "")];
        assert!(!x11(X11, &wayland_only) && !x11(Auto, &wayland_only));
        // Without Wayland, Wayland isn't forced either: unforced winit picks X11.
        let (forced, why) = uses_x11(Wayland, |name| (name == "DISPLAY").then(|| ":0".into()));
        assert!(!forced && why.contains("X11 (no Wayland)"), "{why}");
    }

    /// A named pipe or a device under such a name is a warning, not a read: the pipe blocked
    /// start-up until something wrote to it, and `/dev/zero` read until memory ran out.
    #[test]
    fn a_pipe_or_device_whose_name_isnt_unicode_is_not_read() {
        let dir = std::env::temp_dir().join(format!("wc-app-non-utf8-dev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join(std::ffi::OsString::from_vec(b"fif\xe9.txt".to_vec()));
        if !std::process::Command::new("mkfifo").arg(&fifo).status().is_ok_and(|s| s.success()) {
            let _ = std::fs::remove_dir_all(&dir);
            eprintln!("mkfifo unavailable; skipping");
            return;
        }
        let zero = dir.join(std::ffi::OsString::from_vec(b"z\xe9ro.txt".to_vec()));
        std::os::unix::fs::symlink("/dev/zero", &zero).unwrap();
        // If the open blocks on the pipe, a writer comes after 10 s, so the test fails rather than hangs.
        let unblock = fifo.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(10));
            let _ = std::fs::OpenOptions::new().write(true).open(unblock);
        });

        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
        app.run("text.insert", serde_json::json!({"text": "kept"})).unwrap();
        for p in [&fifo, &zero] {
            let started = std::time::Instant::now();
            open_non_unicode(&mut app, p);
            assert!(started.elapsed() < std::time::Duration::from_secs(5), "{p:?} took {:?}", started.elapsed());
            assert_eq!(app.session.path, None, "{p:?}");
            assert!(app.session.doc.plain_text(wordcraft_doc::StoryRef::Body).contains("kept"), "{p:?}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod launch_arg_tests {
    use super::without_launch_args;

    fn strip(args: &[&str]) -> Vec<String> {
        without_launch_args(args.iter().map(|a| a.to_string()).collect())
    }

    #[test]
    fn macos_launch_arguments_are_not_files() {
        assert_eq!(strip(&["-psn_0_12345", "a.docx"]), ["a.docx"]);
        assert_eq!(strip(&["-AppleLanguages", "(en)", "a.docx"]), ["a.docx"]);
        assert_eq!(strip(&["a.docx", "-NSDocumentRevisionsDebugMode", "YES", "b.docx"]), ["a.docx", "b.docx"]);
        // A flag with no value after it, or followed by another flag, takes nothing with it.
        assert_eq!(strip(&["a.docx", "-AppleLocale"]), ["a.docx"]);
        assert_eq!(strip(&["-NSFoo", "--sample", "a.docx"]), ["--sample", "a.docx"]);
    }

    #[test]
    fn real_arguments_are_kept() {
        assert_eq!(strip(&["--control", "7981", "--sample", "-h"]), ["--control", "7981", "--sample", "-h"]);
        // Files whose names merely start like a launch argument keep their place when they are paths.
        assert_eq!(strip(&["./-psn_x.docx", "Apple.docx", "-", "-nsfoo"]), ["./-psn_x.docx", "Apple.docx", "-", "-nsfoo"]);
        assert!(strip(&[]).is_empty());
    }
}

#[cfg(test)]
mod prefs_tests {
    use super::{AppPrefs, Services, Session, UiState, WordApp, load_prefs, prefs_saver, save_changed_prefs, write_prefs};
    use prefs_saver::Store;

    /// One frame as the desktop app runs its saver part (`App::ui` → [`save_changed_prefs`]),
    /// at `now`, with `events` as its input; the wake-up it asked for, if any.
    fn frame(
        ctx: &egui::Context,
        saver: &mut prefs_saver::PrefsSaver,
        app: &WordApp,
        path: &std::path::Path,
        now: std::time::Instant,
        events: Vec<egui::Event>,
    ) -> Option<std::time::Duration> {
        let out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
            save_changed_prefs(saver, &mut AppPrefs { app, path: Some(path.to_path_buf()) }, ui.ctx(), now);
        });
        let delay = out.viewport_output.get(&egui::ViewportId::ROOT).map(|v| v.repaint_delay);
        out.drop_without_applying_deltas();
        delay.filter(|d| *d < std::time::Duration::MAX)
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("wordcraft-prefs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// #5740: turning Check spelling as you type off is saved while the app runs, through the
    /// frame the app runs: the frame that changes it asks to be woken when the check is due, and
    /// the woken frame writes it, with no clean exit. Another WordCraft started then (a document
    /// opened from the file manager) or after this one dies reads it off. An idle window with
    /// nothing to save isn't woken.
    #[test]
    fn a_changed_setting_is_saved_while_the_app_runs() {
        let dir = temp("frame");
        let path = dir.join("ui.json");
        let ctx = egui::Context::default();
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
        assert!(app.session.view.proofing, "on by default");
        let t0 = std::time::Instant::now();
        let start = AppPrefs { app: &app, path: Some(path.clone()) }.current().unwrap();
        let mut saver = prefs_saver::PrefsSaver::new(start, t0);

        app.run("review.proofing", serde_json::json!({"value": false})).unwrap();
        let wake = frame(&ctx, &mut saver, &app, &path, t0, Vec::new());
        assert!(wake.is_some_and(|d| d <= prefs_saver::INTERVAL), "woken when the check is due: {wake:?}");
        assert!(!path.exists(), "nothing written before the check is due");
        let due = t0 + prefs_saver::INTERVAL;
        frame(&ctx, &mut saver, &app, &path, due, Vec::new());
        let saved = UiState::from_json(&std::fs::read(&path).unwrap()).unwrap();
        let mut next = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
        next.apply_prefs(saved);
        assert!(!next.session.view.proofing, "the next WordCraft starts with it off");

        // Idle, nothing changed: no wake-up. A frame with input after a check asks for one, as
        // its drawing may still change a setting.
        let later = due + prefs_saver::INTERVAL;
        assert_eq!(frame(&ctx, &mut saver, &app, &path, later, Vec::new()), None, "an idle window isn't woken");
        let click = vec![egui::Event::PointerMoved(egui::pos2(10.0, 10.0))];
        let wake = frame(&ctx, &mut saver, &app, &path, later + prefs_saver::INTERVAL, click);
        assert!(wake.is_some_and(|d| d <= prefs_saver::INTERVAL), "{wake:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #5740 review: a `ui.json` from before the theme setting (`"dark": true`) is migrated to the
    /// Dark theme on reading. The first save writes the theme and leaves the old key out, so the
    /// migration is kept and the old key can't override a later theme.
    #[test]
    fn a_migrated_setting_is_saved_and_the_old_key_goes() {
        let dir = temp("migrate");
        let path = dir.join("ui.json");
        std::fs::write(&path, br#"{"dark": true, "interfaceSize": 125, "uiScale": "auto", "recent": [], "futureSetting": 42}"#).unwrap();
        let ctx = egui::Context::default();
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
        let baseline = load_prefs(&mut app, UiState::from_json(&std::fs::read(&path).unwrap()).unwrap()).unwrap();
        let t0 = std::time::Instant::now();
        let mut saver = prefs_saver::PrefsSaver::new(baseline, t0);
        frame(&ctx, &mut saver, &app, &path, t0 + prefs_saver::INTERVAL, Vec::new());
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["theme"], serde_json::json!(app.ui.theme), "{saved}");
        assert!(saved.get("dark").is_none(), "{saved}");
        assert!(saved.get("interfaceSize").is_none(), "{saved}");
        assert_eq!(saved["uiScale"], "auto");
        assert_eq!(saved["futureSetting"], 42);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn another_windows_change_during_startup_survives_the_first_save() {
        let dir = temp("startup");
        let path = dir.join("ui.json");
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
        let mut settings = serde_json::to_value(app.prefs()).unwrap();
        settings["checkSpelling"] = serde_json::json!(true);
        let loaded = UiState::from_json(&serde_json::to_vec(&settings).unwrap()).unwrap();
        // Another window saves after this one has read the file, before it creates its saver.
        settings["checkSpelling"] = serde_json::json!(false);
        std::fs::write(&path, serde_json::to_vec(&settings).unwrap()).unwrap();
        let baseline = load_prefs(&mut app, loaded).unwrap();
        assert!(app.session.view.proofing);
        let mut saver = prefs_saver::PrefsSaver::new(baseline, std::time::Instant::now());
        app.session.author = "Local edit".into();
        saver.flush(&mut AppPrefs { app: &app, path: Some(path.clone()) });
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["checkSpelling"], false);
        assert_eq!(saved["author"], "Local edit");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_preferences_write_keeps_the_old_file_and_reports_the_error() {
        let dir = std::env::temp_dir().join(format!("wordcraft-prefs-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ui.json");
        std::fs::write(&path, b"old").unwrap();
        write_prefs(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        // A directory squatting on the temporary name makes the preparation step fail.
        std::fs::create_dir(dir.join(format!(".ui.json.{}.tmp", std::process::id()))).unwrap();
        assert!(write_prefs(&path, b"newer").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
