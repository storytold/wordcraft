//! WordCraft desktop app.
//!
//! Usage: `wordcraft [--control <port>] [--control-token <hex>] [--control-token-file <path>]
//! [--sample] [files…]`; `--help` prints `USAGE`.
//!
//! `--control <port>` (or `WORDCRAFT_CONTROL_PORT`) starts a localhost JSON-lines control server.
//! A client authenticates once, with its first line, using the control token: the one given by
//! `--control-token` / `--control-token-file` (or `WORDCRAFT_CONTROL_TOKEN` /
//! `WORDCRAFT_CONTROL_TOKEN_FILE`), else one the app generates and writes to the token file
//! (`docs/control-protocol.md`, Token).
//! Requests after that carry no key. See `docs/control-protocol.md`.
#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

#[cfg(target_os = "linux")]
mod appimage_env;
#[cfg(test)]
mod build_channel;
mod build_flavor;
mod control_server;
mod default_apps;
mod first_theme;
mod gpu_limits;
mod gpu_memory;
mod launch_profile;
#[cfg(any(target_os = "macos", test))]
mod native_menu;
mod nightly_session;
mod prefs;
#[cfg(all(unix, not(target_os = "macos")))]
mod primary;
mod process_identity;
mod profile_root;
mod region;
mod start_failure;
mod user_name;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use craft::automation::args::{ControlOptions, EnvNames, FlagNames, Source, control_port};
use craft::automation::control::ControlChannel;
use craft::dialogs::service::{FilePanels, FileService};
use craft::host::target::{Backend, ShellInfo};
use craft::host::{Host, Wake};
use craft::platform::clipboard::{Clipboard, ClipboardImage, SystemClipboard};
use craft::platform::default_app::{DefaultApp, DefaultAppError};
use craft::platform::logs::{self, LogNames, crash};
use craft::platform::open::{DroppedFile, FileIntake, IntakeSender};
use craft::print::spool::Spool;
use craft::settings::SharedSettings;
use craft::ui::InstallSpec;
use craft::ui::runtime::windows::{WindowAction, WindowHost};
use craft::ui::shell::embed;
use craft::window::restore::{self, Store};
use craft::window::system::SystemWindows;
use wordcraft_engine::{DEFAULT_AUTHOR, Session};
// PLAN: assumed `wordcraft_ui_egui::prefs` is `pub mod prefs` (sh.A12, shell-w13); app-hub's list names the module without its visibility.
use wordcraft_ui_egui::{Services, WordApp, prefs::Prefs};

/// The app, the file dialogs it asked for, what the OS asked of it, the settings it flushes at
/// exit, the print spool it waits for at exit and the control server it stops at exit.
struct App {
    app: WordApp,
    #[cfg(target_os = "macos")]
    native_menu: Option<craft::menu::NativeMenu>,
    /// The native panels behind the file service the app reaches through `Host::files`.
    panels: FilePanels,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    dialog_windows: Arc<DialogWindows>,
    /// Feeds the files dropped on the window into the app's intake (`Services::intake`), the one
    /// queue the OS's requests are read from.
    drops: IntakeSender,
    /// The settings store the app saves through; flushed once the app is done.
    settings: SharedSettings<Prefs>,
    /// The print spool, a handle on the one in the app's services: jobs being sent finish first.
    spool: Spool,
    /// The token file `--control` wrote, removed at exit; its server runs in the agent link.
    control: Option<control_server::TokenFile>,
    /// The app binary's last step as the app leaves, run once at the end of `finish` (a Nightly
    /// quit ends the process inside AppKit's terminate, after eframe's `on_exit`).
    exit: Option<Box<dyn FnOnce()>>,
    /// The system account's name, still being looked up on its worker thread after the first frame;
    /// `None` once the answer is in (applied, or not applicable) so the deadline work is not polled
    /// again. `author_prefs_on` is the `prefs::enabled` decision made at start-up.
    system_user_name: Option<std::sync::mpsc::Receiver<Option<String>>>,
    author_prefs_on: bool,
}

impl App {
    fn before_input(&mut self, ctx: &egui::Context) {
        #[cfg(target_os = "macos")]
        if let Some(menu) = &mut self.native_menu {
            menu.poll(ctx);
        }
        embed::before_input(ctx, |out| self.app.frame_input(out));
    }

    /// One frame's logic: what the OS asked, the app, its file dialogs, then the root window's close
    /// path. Without `frame` (a test over no window) the dialogs have no parent window.
    fn logic_pass(&mut self, ctx: &egui::Context, frame: Option<&eframe::Frame>) {
        if let Some(rx) = &self.system_user_name {
            match rx.try_recv() {
                Ok(answer) => {
                    use_system_user_name(&mut self.app, self.author_prefs_on, answer);
                    self.system_user_name = None;
                    ctx.request_repaint();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    // A repaint keeps `logic` running until the worker answers; a bounded wait
                    // rather than a spin, since the lookup has its own two-second deadline.
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.system_user_name = None,
            }
        }
        self.app.logic(ctx);
        #[cfg(target_os = "macos")]
        if let Some(menu) = &mut self.native_menu {
            native_menu::update(menu, &mut self.app, ctx);
        }
        self.pump_file_panels(frame);
        // A quit that waits for nothing (the documents are answered for) closes the root window.
        if self.app.quit_requested && !self.app.printing.busy() {
            WindowHost::of(ctx).act(egui::ViewportId::ROOT, WindowAction::Close);
        }
        // The decision holds the close while a Save Changes prompt is open; a closure over
        // `close_requested` would ask again on every frame of the prompt.
        embed::logic(ctx, || self.app.close_decision());
    }

    /// One pass of the root window's UI.
    fn ui_pass(&mut self, ui: &mut egui::Ui, frame: Option<&eframe::Frame>) {
        if let Some(frame) = frame {
            embed::before_ui(ui.ctx(), frame);
            #[cfg(target_os = "linux")]
            self.app.set_chooser_parents(chooser_parents(frame, &self.dialog_windows));
        }
        self.app.ui(ui);
        self.app.show_print_properties(ui.ctx());
        self.pump_file_panels(frame);
    }

    fn pump_file_panels(&mut self, frame: Option<&eframe::Frame>) {
        #[cfg(target_os = "macos")]
        if let Some(owner) = self.app.file_panel_owner() {
            let window = self.app.window_viewport(owner).and_then(|viewport| self.dialog_windows.get(viewport));
            if window.is_some() {
                self.app.submit_file_panel(owner);
            }
            // The native macOS backend resolves the borrowed handle and starts the sheet
            // during the pump. AppKit keeps the sheet and its parent for the presentation.
            if let Some(dialogs) = self.app.window_dialog_host_mut(owner) {
                self.panels.pump_with(dialogs, window.as_deref());
            } else {
                self.panels.pump_with(self.app.dialog_host_mut(), None::<&winit::window::Window>);
            }
            return;
        }
        #[cfg(target_os = "linux")]
        if let Some(owner) = self.app.file_panel_owner() {
            let viewport = self.app.window_viewport(owner);
            let window = viewport.and_then(|viewport| self.dialog_windows.get(viewport));
            let parent = x11_file_panel_parent(
                viewport,
                window.as_deref().filter(|&window| has_x11_file_panel_handle(window)),
                frame.filter(|&frame| has_x11_file_panel_handle(frame)),
            );
            self.app.submit_file_panel(owner);
            if let Some(dialogs) = self.app.window_dialog_host_mut(owner) {
                match parent {
                    X11FilePanelParent::Attached(window) => self.panels.pump_with(dialogs, Some(window)),
                    X11FilePanelParent::Root(frame) => self.panels.pump_with(dialogs, Some(frame)),
                    X11FilePanelParent::Unparented => self.panels.pump_with(dialogs, None::<&winit::window::Window>),
                }
            } else {
                self.panels.pump_with(self.app.dialog_host_mut(), None::<&winit::window::Window>);
            }
            return;
        }
        self.panels.pump_with(self.app.dialog_host_mut(), frame);
    }

    /// Everything that must happen before the process ends, whichever way the window closes.
    fn finish(&mut self) {
        // Jobs being sent finish first, so the spooler has them before the process exits.
        self.spool.shutdown();
        self.app.session.finish_recovery();
        if let Err(e) = self.settings.lock().flush() {
            log::warn!("preferences: {e}");
        }
        if let Some(file) = self.control.take() {
            file.remove();
        }
        if !launch_profile::current().is_nightly() {
            self.app.start_pending_update();
        }
        if let Some(exit) = self.exit.take() {
            exit();
        }
    }
}

impl eframe::App for App {
    /// Hands the app what the runtime gathered since the last frame (fired commands) and the
    /// runtime the input the app gives back, before any pass of the frame runs.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // Once per frame, before any pass; the files stay in `raw` for the runtime's own reading.
        let files = dropped_files(raw);
        if !files.is_empty() {
            self.drops.dropped(files);
        }
        self.before_input(ctx);
    }
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.logic_pass(ctx, Some(frame));
    }
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.ui_pass(ui, Some(frame));
    }
    fn on_exit(&mut self) {
        self.finish();
    }
}

#[cfg(target_os = "linux")]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
enum X11FilePanelParent<W, F> {
    Attached(W),
    Root(F),
    Unparented,
}

#[cfg(target_os = "linux")]
fn has_x11_file_panel_handle(window: &(impl winit::raw_window_handle::HasWindowHandle + winit::raw_window_handle::HasDisplayHandle)) -> bool {
    use winit::raw_window_handle::RawWindowHandle;

    window.display_handle().is_ok()
        && window.window_handle().is_ok_and(|handle| matches!(handle.as_raw(), RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_)))
}

/// Each window's X11 id as the desktop portal names a parent window (`x11:<hex id>`), so an app
/// chooser WordCraft asks for opens over the window that asked rather than behind it (#8823).
/// Wayland windows are left out: the portal needs an exported handle there.
#[cfg(target_os = "linux")]
fn chooser_parents(root: &eframe::Frame, windows: &DialogWindows) -> Vec<(egui::ViewportId, String)> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let parent = |window: &dyn HasWindowHandle| match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Xlib(handle) => Some(format!("x11:{:x}", handle.window)),
        RawWindowHandle::Xcb(handle) => Some(format!("x11:{:x}", handle.window.get())),
        _ => None,
    };
    let mut parents: Vec<_> = parent(root).map(|p| (egui::ViewportId::ROOT, p)).into_iter().collect();
    if let Ok(attached) = windows.0.lock() {
        for (key, window) in attached.iter() {
            if let Some(p) = window.upgrade().and_then(|w| parent(&*w)) {
                parents.push((key.viewport_id(), p));
            }
        }
    }
    parents
}

#[cfg(target_os = "linux")]
fn x11_file_panel_parent<W, F>(viewport: Option<egui::ViewportId>, attached: Option<W>, root: Option<F>) -> X11FilePanelParent<W, F> {
    match (viewport, attached, root) {
        (Some(_), Some(window), _) => X11FilePanelParent::Attached(window),
        (Some(egui::ViewportId::ROOT), None, Some(frame)) => X11FilePanelParent::Root(frame),
        // A missing or detached child must not borrow another document's root window.
        _ => X11FilePanelParent::Unparented,
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn x11_file_panels_use_only_the_requesting_window() {
    use X11FilePanelParent::{Attached, Root, Unparented};
    use egui::ViewportId;

    let child = ViewportId::from_hash_of("second document");
    let root_frame = Some("first document frame");
    assert_eq!(x11_file_panel_parent(Some(child), Some("second document window"), root_frame), Attached("second document window"));
    assert_eq!(x11_file_panel_parent(Some(child), None::<&str>, root_frame), Unparented);
    assert_eq!(x11_file_panel_parent(None, None::<&str>, root_frame), Unparented);
    assert_eq!(x11_file_panel_parent(Some(ViewportId::ROOT), None::<&str>, root_frame), Root("first document frame"));
}

/// Files dropped on a document window. eframe hands `raw_input_hook` only the root's and deferred
/// viewports' input, and document windows are immediate viewports (every one under the windowless
/// root), so their drops come through this hook. It runs first and takes the batch, so nothing reads
/// it twice.
struct ChildWindows {
    drops: IntakeSender,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    dialogs: Arc<DialogWindows>,
}

/// Native attachment identities prevent a detached window from removing its viewport's replacement.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[derive(Default)]
struct DialogWindows(Mutex<Vec<(eframe::ViewportWindowKey, std::sync::Weak<winit::window::Window>)>>);

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl DialogWindows {
    fn get(&self, viewport: egui::ViewportId) -> Option<Arc<winit::window::Window>> {
        let windows = self.0.lock().ok()?;
        windows.iter().find(|(key, _)| key.viewport_id() == viewport)?.1.upgrade()
    }
}

impl eframe::ViewportHooks for ChildWindows {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn window_attached(&self, key: eframe::ViewportWindowKey, window: std::sync::Weak<winit::window::Window>) {
        if let Ok(mut windows) = self.dialogs.0.lock() {
            windows.retain(|(attached, _)| attached.viewport_id() != key.viewport_id());
            windows.push((key, window));
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn window_detached(&self, key: eframe::ViewportWindowKey) {
        if let Ok(mut windows) = self.dialogs.0.lock() {
            windows.retain(|(attached, _)| *attached != key);
        }
    }

    fn raw_input(&self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        if raw.viewport_id != egui::ViewportId::ROOT && !raw.dropped_files.is_empty() {
            self.drops.dropped(dropped_files(raw));
            raw.dropped_files.clear();
        }
    }
}

/// The files dropped in this frame's input, as the intake carries them: a file with a path by its
/// path, a file without one by its bytes.
fn dropped_files(raw: &egui::RawInput) -> Vec<DroppedFile> {
    raw.dropped_files
        .iter()
        .map(|file| {
            let path = Some(file.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty());
            let name = path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            // A file without a path (the web) carries its bytes; one that cannot be read is dropped as empty.
            let bytes = if path.is_none() { file.bytes().ok().map(std::sync::Arc::from) } else { None };
            DroppedFile { path, name, bytes, handle: None }
        })
        .collect()
}

/// Whether the window runs through XWayland (X11) rather than native Wayland, and the log line
/// saying why. `WORDCRAFT_WAYLAND` wins (`0`, `false`, `no` or `off` asks for X11, any other value
/// for Wayland), then File › Options › Advanced › Linux display server (#2184). Automatic is X11
/// whenever there's an X server: winit has no file drag-and-drop on Wayland, so dropping files from
/// the file manager showed a "no" cursor. X11 is only forced with an X server (`DISPLAY`), and
/// unforced winit picks Wayland when it's there and X11 otherwise, so a choice that isn't
/// available falls back to the other instead of failing to start. The X11 libraries are only
/// recommended by the packages, so when `x11_libraries` reports some missing (it's asked only when
/// X11 would be forced) the app stays on Wayland: forced X11 without them failed to start, and
/// winit panicked without libxkbcommon-x11. The line ends with the input-method variables
/// (`XMODIFIERS`, `GTK_IM_MODULE`, `QT_IM_MODULE`, `unset` when missing or empty), because XIM
/// can swallow keys under X11 (#10294) and a bug report needs to say which one is in use.
#[cfg(all(unix, not(target_os = "macos")))]
fn uses_x11(
    setting: wordcraft_ui_egui::DisplayServer,
    env: impl Fn(&str) -> Option<std::ffi::OsString>,
    x11_libraries: impl FnOnce() -> Result<(), String>,
) -> (bool, String) {
    use wordcraft_ui_egui::DisplayServer;
    let set = |name: &str| env(name).is_some_and(|v| !v.is_empty());
    let (wanted, by) = match env("WORDCRAFT_WAYLAND") {
        Some(v) if matches!(v.to_string_lossy().trim().to_ascii_lowercase().as_str(), "0" | "false" | "no" | "off") => {
            (DisplayServer::X11, "WORDCRAFT_WAYLAND")
        }
        Some(_) => (DisplayServer::Wayland, "WORDCRAFT_WAYLAND"),
        None => (setting, "the setting"),
    };
    let missing = if wanted != DisplayServer::Wayland && set("DISPLAY") { x11_libraries().err() } else { None };
    let x11 = wanted != DisplayServer::Wayland && set("DISPLAY") && missing.is_none();
    let wayland = set("WAYLAND_DISPLAY") || set("WAYLAND_SOCKET");
    let runs = if x11 {
        "X11"
    } else if wayland {
        "native Wayland"
    } else if set("DISPLAY") {
        "X11 (no Wayland)"
    } else {
        "neither (no Wayland or X server found)"
    };
    let mut why = format!("display: {runs}; {} asks for {}", by, wanted.code());
    if let Some(missing) = missing {
        why += &format!("; not X11 because its libraries are missing: {missing}");
    }
    let im = |name: &str| env(name).filter(|v| !v.is_empty()).map_or_else(|| "unset".to_string(), |v| v.to_string_lossy().into_owned());
    why += &format!("; input method: XMODIFIERS={}, GTK_IM_MODULE={}, QT_IM_MODULE={}", im("XMODIFIERS"), im("GTK_IM_MODULE"), im("QT_IM_MODULE"));
    (x11, why)
}

/// `Err` naming the libraries winit's X11 backend opens at startup that can't be loaded: libX11,
/// libXcursor, libX11-xcb (which brings in libxcb), libXi, and libxkbcommon-x11 for the keyboard.
#[cfg(all(unix, not(target_os = "macos")))]
fn x11_libraries() -> Result<(), String> {
    use x11_dl::{xcursor::Xcursor, xinput2::XInput2, xlib::Xlib, xlib_xcb::Xlib_xcb};
    let mut missing: Vec<String> = [Xlib::open().err(), Xcursor::open().err(), Xlib_xcb::open().err(), XInput2::open().err()]
        .into_iter()
        .flatten()
        .map(|e| e.to_string())
        .collect();
    if xkbcommon_dl::x11::xkbcommon_x11_option().is_none() {
        missing.push("libxkbcommon-x11.so.0 could not be loaded".into());
    }
    if missing.is_empty() { Ok(()) } else { Err(missing.join("; ")) }
}

/// The type of the "make WordCraft the default app" button's action.
type MakeDefault = Box<dyn Fn() -> Result<DefaultApp, DefaultAppError>>;

/// What the app takes from its host beyond the runtime: File › Print through the system spooler,
/// personal templates (#2852, made on first save in `Templates` in the settings folder), and making
/// WordCraft the default app for Word documents (#295; macOS has no way to, so no button there).
fn services(spool: Spool, intake: FileIntake, nightly: bool) -> Services {
    // Nightly never claims the stable app's file associations: the button would rewrite the same
    // OS registration the stable WordCraft owns.
    #[cfg(any(unix, windows))]
    let make_default_app = (!cfg!(target_os = "macos") && !nightly)
        .then(|| -> MakeDefault { Box::new(|| craft::platform::default_app::make_default(&default_apps::identity())) });
    #[cfg(not(any(unix, windows)))]
    let make_default_app: Option<MakeDefault> = None;
    Services {
        print: Some(spool),
        #[cfg(any(windows, unix))]
        print_papers: Some(wordcraft_ui_egui::native_print_papers),
        #[cfg(windows)]
        print_properties: Some(Box::new(|job, ctx, viewport| {
            let owner = WindowHost::of(ctx).native_window_handle(viewport).ok_or("the print window has no native owner")?;
            craft::print::driver_settings_dialog(job, Some(owner.get())).map_err(|error| error.to_string())
        })),
        templates_dir: wordcraft_control_key::settings_dir().map(|d| d.join("Templates")),
        make_default_app,
        intake: Some(intake),
        #[cfg(all(unix, not(target_os = "macos")))]
        set_primary_text: Some(Box::new(primary::set)),
        ..Default::default()
    }
}

/// A PNG as the pixels the system clipboard takes, `None` for anything that doesn't decode within
/// the picture decoder's limits.
fn decode_png(bytes: &[u8]) -> Option<ClipboardImage> {
    let rgba = wordcraft_geom::picture::decode_memory(bytes).ok()?.to_rgba8();
    Some(ClipboardImage { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() })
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
  wordcraft [--sample] [--control PORT] [--control-token TOKEN | --control-token-file PATH] [FILE…]

OPTIONS:
  --sample                     open the sample document
  --control PORT               start the localhost control server on PORT, for agents and scripts
                               (or set WORDCRAFT_CONTROL_PORT); see docs/control-protocol.md
  --control-token TOKEN        the 64 hex digits clients authenticate with
                               (or set WORDCRAFT_CONTROL_TOKEN); without one a token is generated
  --control-token-file PATH    read the token from a file instead
                               (or set WORDCRAFT_CONTROL_TOKEN_FILE)
  --version                    print the version
  -h, --help                   print this help
";

/// The commit the build came from (short), or `dev`.
fn build_sha() -> &'static str {
    option_env!("WORDCRAFT_BUILD_SHA").map(|s| s.get(..8).unwrap_or(s)).unwrap_or("dev")
}

/// Split the command line at its first `--`: the options before it, the documents after it. The
/// Launcher's nightly hand-off arrives as `--` followed by the file names (`launch_profile::parse`
/// puts that separator first), so it is dropped here rather than opened as a document.
fn split_at_delimiter(args: Vec<String>) -> (Vec<String>, Vec<String>) {
    match args.iter().position(|a| a == "--") {
        Some(i) => {
            let mut options = args;
            let files = options.split_off(i + 1);
            options.pop();
            (options, files)
        }
        None => (args, Vec::new()),
    }
}

/// The documents to open, in the order the command line gave them: the words before `--` that the flag
/// loop kept, then the ones after it. The separator moves no document, and the Launcher, which sends
/// none before it, opens just its own file names in order.
fn documents_to_open(before: Vec<String>, after: Vec<String>) -> Vec<String> {
    let mut documents = before;
    documents.extend(after);
    documents
}

/// The arguments as text, and apart the files whose names aren't valid Unicode, such as a Latin-1
/// one (#1440). A `--control` port, a token or a token file that isn't is an error.
fn text_args(arguments: Vec<std::ffi::OsString>) -> (Vec<String>, Vec<std::path::PathBuf>) {
    let (mut args, mut files) = (Vec::new(), Vec::new());
    for (i, a) in arguments.into_iter().enumerate() {
        match a.into_string() {
            Ok(a) => args.push(a),
            Err(a) if args.last().is_some_and(|p| matches!(p.as_str(), "--control" | "--control-token" | "--control-token-file")) => {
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

/// Writes `message` and a newline to standard error. Unlike `eprintln!`, never panics.
fn complain(message: std::fmt::Arguments<'_>) {
    let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("wordcraft: {message}\n"));
}

fn initialize_nightly_process_identity() -> Result<(), process_identity::IdentityError> {
    process_identity::initialize(
        build_flavor::COMPILED == build_flavor::BuildFlavor::NightlyV1,
        wordcraft_ui_egui::os_window::id_for(wordcraft_ui_egui::os_window::LaunchIdentity::NightlyV1),
    )
}

/// Whether a refusal may also open a native message box. Standard error always carries the reason;
/// this only adds a box where one renders without the app's event loop. Never on macOS: rfd's alert
/// there needs the AppKit run loop this start has not reached, so a refused nightly launch hung in
/// an invisible modal instead of exiting (GridCraft Mac smoke, 2026-11-26).
fn refusal_dialog(flavor: build_flavor::BuildFlavor, desktop_session: bool, macos: bool) -> bool {
    build_flavor::needs_native_error(flavor, desktop_session) && !macos
}

/// Tell the person why a Launcher launch was refused: on standard error always, and with a native
/// message box on a desktop session whose modal renders without the app's run loop (Windows,
/// X11/Wayland) — a Launcher start has no terminal to read standard error from, and on macOS a modal
/// before the event loop never appears.
fn report_launch_profile_error(error: &str) {
    complain(format_args!("launch profile: {error}"));
    let desktop_session = cfg!(windows)
        || cfg!(target_os = "macos")
        || (cfg!(target_os = "linux") && ["DISPLAY", "WAYLAND_DISPLAY"].into_iter().any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty())));
    if refusal_dialog(build_flavor::COMPILED, desktop_session, cfg!(target_os = "macos")) {
        if let Err(identity) = initialize_nightly_process_identity() {
            complain(format_args!("launch profile: {identity}"));
            return;
        }
        let _ = rfd::MessageDialog::new()
            .set_title("WordCraft Nightly")
            .set_description(error)
            .set_level(rfd::MessageLevel::Error)
            .set_buttons(rfd::MessageButtons::Ok)
            .show();
    }
}

/// Select the immutable launch profile before any startup service or side effect.
fn prepare_launch() -> Option<Vec<std::ffi::OsString>> {
    // The launch profile is decided before logging, crash handling, the update helper,
    // fonts, preferences or the settings folder.
    let argv: Vec<_> = std::env::args_os().skip(1).collect();
    // Plain `--version` / `-V` on nightly: answered before root resolution, validation,
    // process identity, IPC or any window.
    if build_flavor::COMPILED == build_flavor::BuildFlavor::NightlyV1 && build_flavor::version_query(&argv) {
        let line = build_flavor::version(build_flavor::COMPILED, env!("WORDCRAFT_BUILT_VERSION"));
        let _ = std::io::Write::write_all(&mut std::io::stdout(), format!("{line}\n").as_bytes());
        return None;
    }
    let had_separator = launch_profile::had_launcher_separator(&argv);
    let early = craft_nightly::prepare_launch(build_flavor::COMPILED, &profile_root::spec(), argv, &craft_nightly::StartupOptions::new())
        .unwrap_or_else(|error| {
            report_launch_profile_error(&error.to_string());
            std::process::exit(2)
        });
    // Launcher `--launch-profile nightly-v1 --profile-root <dir> [--] --version` / `-V`:
    // `craft_nightly::prepare_launch` skips root validation and profile installation for
    // version queries, so answer and exit before any startup side effect.
    if build_flavor::COMPILED == build_flavor::BuildFlavor::NightlyV1 && early.is_version_query() {
        let line = build_flavor::version(build_flavor::COMPILED, env!("WORDCRAFT_BUILT_VERSION"));
        let _ = std::io::Write::write_all(&mut std::io::stdout(), format!("{line}\n").as_bytes());
        return None;
    }
    if let Err(error) = initialize_nightly_process_identity() {
        report_launch_profile_error(&error.to_string());
        std::process::exit(2);
    }
    let identity = if early.profile.is_nightly() {
        wordcraft_ui_egui::os_window::LaunchIdentity::NightlyV1
    } else {
        wordcraft_ui_egui::os_window::LaunchIdentity::Stable
    };
    if let Err(error) = wordcraft_ui_egui::os_window::select_identity(identity) {
        report_launch_profile_error(&error);
        std::process::exit(2);
    }
    // One data root for everything the app keeps: preferences, window place, logs, recovery,
    // fonts, templates, dictionaries and control token files all come from it.
    if let Some(root) = launch_profile::current().root()
        && let Err(error) = wordcraft_control_key::use_settings_dir(root.to_path_buf())
    {
        report_launch_profile_error(&error);
        std::process::exit(2);
    }
    Some(launch_profile::passthrough_args(early.passthrough_args, had_separator))
}

/// Runs the app with the windowless root when `windowless` is set, and with the visible root when it is not. eframe
/// refuses a windowless root on a session that cannot run it before it calls the creator, which then stays in its
/// cell for a retry with the visible root: the app always starts.
fn run_with_visible_root_fallback(
    creator: eframe::AppCreator<'static>,
    windowless: Arc<std::sync::atomic::AtomicBool>,
    mut options: eframe::NativeOptions,
) -> eframe::Result {
    use std::sync::atomic::Ordering::Relaxed;
    let creator = std::rc::Rc::new(std::cell::RefCell::new(Some(creator)));
    let name = wordcraft_ui_egui::os_window::name_for(wordcraft_ui_egui::os_window::identity());
    let run = |options: eframe::NativeOptions| {
        let creator = creator.clone();
        eframe::run_native(
            name,
            options,
            Box::new(move |cc| match creator.borrow_mut().take() {
                Some(create) => create(cc),
                None => Err("the app was already created".into()),
            }),
        )
    };
    let on = windowless.load(Relaxed);
    // The clone keeps no event-loop hook, which only the X11 start sets and that start is windowed.
    let mut visible_root = on.then(|| options.clone());
    if on {
        options.root_viewport_mode = eframe::RootViewportMode::Windowless;
    }
    let result = run(options);
    if let Err(eframe::Error::UnsupportedConfiguration(reason)) = &result
        && let Some(options) = visible_root.take()
        && creator.borrow().is_some()
    {
        log::warn!("windowless root unavailable ({reason}); starting with a visible root window");
        windowless.store(false, Relaxed);
        return run(options);
    }
    result
}

/// Parses the command line, installs logging and the panic hook, restores preferences and window
/// geometry, opens requested documents or the Start screen, starts the control server when
/// asked, and runs the eframe event loop.
fn main() -> eframe::Result {
    // Windows: the print helper is a copy of this program that runs one job in its own process.
    // It reads only its own job folder, so it runs before the launch profile is parsed: a Nightly
    // wants a profile on every start, and the helper must print without one.
    #[cfg(windows)]
    if let Some(code) = craft::print::spool::isolated::helper_main() {
        std::process::exit(code);
    }
    let Some(arguments) = prepare_launch() else { return Ok(()) };
    // Windows: the update helper is a copy of this program started with `--finish-update`.
    // A Nightly never updates itself: the Launcher owns its updates.
    #[cfg(windows)]
    if !launch_profile::current().is_nightly()
        && let Some(result) = craft::update::self_update::finish(&wordcraft_ui_egui::UPDATE_APP, &arguments)
    {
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
    // Before any thread or logger starts: re-exec on Linux glibc with MALLOC_TRIM_THRESHOLD_
    // fixed so large freed document/render buffers return to the OS.
    wordcraft_engine::malloc_tuning::apply();
    // First, so the panic hook (set once, by this call; the later one only gives it the crash-log
    // folder) and every start-up warning are recorded.
    let logger = logs::install(LogNames::new("wordcraft"));
    crash::install("WordCraft", env!("CARGO_PKG_VERSION"), None);
    #[cfg(target_os = "linux")]
    if let Some(e) = start_over_failed {
        log::error!("couldn't start again without another program's AppImage variables, so the self-update is off in this window: {e}");
    }
    let mut flags = ControlOptions::default();
    let mut sample = false;
    let (args, other_files) = text_args(arguments);
    // The Launcher's own hand-off: `--` ends the options, so nothing after it is read as one and
    // the separator itself never becomes a document.
    let (args, after_separator) = split_at_delimiter(args);
    // Only macOS (Finder / LaunchServices) adds these, and only to the options: a Finder launch carries
    // no separator for them to sit after, and the Launcher starts the app itself, so a document whose
    // name merely looks like one of these (`-NSNotes.docx`) is still opened (#7849 review).
    let args = if cfg!(target_os = "macos") { without_launch_args(args) } else { args };
    let mut documents: Vec<String> = Vec::new();
    let mut bad_control: Option<Option<String>> = None;
    let mut missing_value: Option<&'static str> = None;
    let mut args = args.into_iter().peekable();
    while let Some(a) = args.next() {
        match a.as_str() {
            // A flag after `--control` stays a flag; a bad or missing port is an error (#1426).
            // Port 0 is refused after the variables are read: the port names the control server's files.
            "--control" => {
                let port = args.next_if(|p| p.strip_prefix('-').is_none_or(|n| n.starts_with(|c: char| c.is_ascii_digit())));
                match port.as_deref().and_then(|p| control_port(p).ok()) {
                    Some(p) => {
                        flags.port = Some(p);
                        flags.sources.port = Some(Source::Flag);
                    }
                    None => bad_control = Some(port),
                }
            }
            "--control-token" => match args.next() {
                Some(token) => {
                    flags.token = Some(token);
                    flags.sources.token = Some(Source::Flag);
                }
                None => missing_value = Some("--control-token"),
            },
            "--control-token-file" => match args.next() {
                Some(path) => {
                    flags.token_file = Some(PathBuf::from(path));
                    flags.sources.token_file = Some(Source::Flag);
                }
                None => missing_value = Some("--control-token-file"),
            },
            "--sample" => sample = true,
            "--version" => {
                // A nightly build reported its channel line before this parser ran.
                println!("wordcraft {} ({})", env!("CARGO_PKG_VERSION"), build_sha());
                return Ok(());
            }
            // Before the window opens (#968). Unlike `print!`, a closed stdout can't panic.
            "--help" | "-h" => {
                let _ = std::io::Write::write_all(&mut std::io::stdout(), USAGE.as_bytes());
                return Ok(());
            }
            _ => documents.push(a),
        }
    }
    // After the loop, so a document before `--` opens before the ones after it (a stable launch's
    // `a.docx -- b.docx` used to be reversed when the Launcher's list was the one collected first).
    let files = documents_to_open(documents, after_separator);
    // After the loop, so `--version` later on the line still wins.
    if let Some(port) = bad_control {
        let got = port.map(|p| format!(", got {p:?}")).unwrap_or_default();
        complain(format_args!("--control needs a port number from 1 to 65535{got}"));
        std::process::exit(2);
    }
    if let Some(flag) = missing_value {
        complain(format_args!("{flag} needs a value"));
        std::process::exit(2);
    }
    // The flags over the variables; a bad variable names itself, never the token.
    let names = EnvNames::for_app("WORDCRAFT");
    let control = match ControlOptions::resolve(flags, &names).and_then(|o| o.check(&FlagNames::default(), &names).map(|()| o)) {
        Ok(options) => options,
        Err(e) => {
            complain(format_args!("error: {e}"));
            std::process::exit(2);
        }
    };
    if control.port == Some(0) {
        complain(format_args!("--control needs a port number from 1 to 65535, got \"0\""));
        std::process::exit(2);
    }
    // Nightly runs the Launcher's documents only: no control server, token file or automation
    // switch, and none inherited from a stable launch's environment.
    if launch_profile::current().is_nightly() && (control.port.is_some() || control.token.is_some() || control.token_file.is_some()) {
        complain(format_args!("a WordCraft Nightly window does not start a control server; open documents through ArtCraft Launcher"));
        std::process::exit(2);
    }
    let nightly = launch_profile::current().is_nightly();
    let settings_dir = wordcraft_control_key::settings_dir();
    // The log file lives in the settings directory, next to the preferences; opened after the
    // arguments, so `--version` leaves no file behind. Records logged until now are written to it
    // first. Runs without preferences (agents' test runs) log to standard error only, so they
    // don't rotate away the user's own logs.
    if let Some(logger) = logger {
        match settings_dir.as_ref().filter(|_| prefs::enabled()).map(|d| d.join("logs")) {
            Some(dir) => match logger.attach_dir(&dir) {
                Ok(path) => {
                    crash::install("WordCraft", env!("CARGO_PKG_VERSION"), Some(dir));
                    log::info!("WordCraft {} ({}), log file {}", env!("CARGO_PKG_VERSION"), build_sha(), path.display());
                }
                // Standard error only by now (`attach_dir` gave up on the file).
                Err(e) => log::warn!("no log file: {e}"),
            },
            None => logger.stderr_only(),
        }
    }
    // A Nightly window always carries its own id; a stable one keeps the Flatpak sandbox's id
    // when it runs inside one (so docks match the flatpak's desktop file).
    let app_id = match launch_profile::current().root() {
        Some(_) => wordcraft_ui_egui::os_window::app_id().to_string(),
        None => std::env::var("FLATPAK_ID").ok().filter(|id| !id.is_empty()).unwrap_or_else(|| wordcraft_ui_egui::os_window::APP_ID.to_string()),
    };
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(wordcraft_ui_egui::os_window::name_for(wordcraft_ui_egui::os_window::identity()))
            .with_app_id(app_id)
            .with_inner_size([1440.0, 920.0])
            .with_min_inner_size(wordcraft_ui_egui::window_geometry::MIN_SIZE)
            .with_drag_and_drop(true)
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false),
        ..Default::default()
    };
    if let Some(icon) = app_icon() {
        options.viewport = options.viewport.with_icon(icon);
    }
    // Before eframe creates the wgpu instance: the backends, power preference, shader compiler and
    // the GPU that drives the screen (#603, #2652, #5199).
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        craft::gpu::configure(setup);
        gpu_limits::keep_within_adapter(setup);
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        gpu_memory::configure_memory_hints(setup);
    }
    let has_user_font_dir = prefs::load_user_fonts();
    // Where the root window was last, kept beside the settings; in memory when preferences are off.
    // The settings open with it: a first run imports the old `ui.json`'s window place into it.
    let mut placement = match settings_dir.as_ref().filter(|_| prefs::enabled()) {
        Some(dir) => Store::at(&dir.join(restore::FILE_NAME)),
        None => Store::in_memory(),
    };
    let (settings, report) = prefs::open(prefs::enabled(), &mut placement);
    if report.has_problems() {
        log::warn!("preferences: {report:?}");
    }
    let placement = Arc::new(Mutex::new(placement));
    #[cfg(all(unix, not(target_os = "macos")))]
    let x11 = {
        let display_server = settings.lock().get().display_server;
        let (x11, why) = uses_x11(display_server, |name| std::env::var_os(name), x11_libraries);
        log::info!("{why}");
        if x11 {
            options.event_loop_builder = Some(Box::new(|b| {
                use winit::platform::x11::EventLoopBuilderExtX11;
                b.with_x11();
            }));
        }
        x11
    };
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    let x11 = false;
    // What the OS asks of a running app arrives here; its wake repaints once the window exists.
    let repaint: Arc<OnceLock<egui::Context>> = Arc::new(OnceLock::new());
    // Started here so that the desktop's answer is in, or nearly, when the first window is drawn.
    let follows_system = settings.lock().get().theme == wordcraft_ui_egui::theme::Appearance::System;
    let first_theme = first_theme::FirstTheme::start(follows_system, {
        let repaint = repaint.clone();
        move || {
            if let Some(ctx) = repaint.get() {
                ctx.request_repaint();
            }
        }
    });
    let (intake, sender) = FileIntake::new(Wake::new({
        let repaint = repaint.clone();
        move || {
            if let Some(ctx) = repaint.get() {
                ctx.request_repaint();
            }
        }
    }));
    // Registered before the event loop starts, so it catches the Finder event that launched us as
    // well as later ones. Lives until the event loop returns.
    let drops = intake.sender();
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let dialog_windows = Arc::new(DialogWindows::default());
    options.viewport_hooks = Some(Arc::new(ChildWindows {
        drops: drops.clone(),
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        dialogs: dialog_windows.clone(),
    }));
    #[cfg(target_os = "macos")]
    let _apple_events = craft::platform::open::apple_events::install(sender);
    #[cfg(not(target_os = "macos"))]
    drop(sender);
    // Nightly's own health record: one owner per profile, cleared only by a controlled return.
    let (nightly_record, health_unavailable) = match nightly_session::Session::begin_with_health(
        launch_profile::current().root(),
        env!("WORDCRAFT_BUILT_VERSION"),
        option_env!("WORDCRAFT_BUILD_SHA"),
    ) {
        Ok(pair) => pair,
        Err(error) => {
            log::warn!("Nightly session health is unavailable: {error}");
            (None, launch_profile::current().is_nightly())
        }
    };
    let session_health_warning: Option<String> = health_unavailable.then(|| {
        "WordCraft Nightly could not record session health in its private profile. You can still edit, but abnormal-exit detection is unavailable."
            .to_string()
    });
    let previous_nightly_unclean = nightly_record.as_ref().is_some_and(nightly_session::Session::previous_unclean);
    let nightly_watch: nightly_session::Shared = Arc::new(Mutex::new(nightly_record));
    let unclean_notice_shown = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // The window body and its exit hook each take a clone of the flag; the return path keeps the
    // other, so a start that created no window can still finish the record.
    let session_for_exit = nightly_watch.clone();
    let noticed_for_exit = unclean_notice_shown.clone();
    let noticed_in_window = unclean_notice_shown.clone();
    let exit_settings = settings.clone();
    // The root window is never shown (ADR 0001): eframe runs a windowless root and every document is a child
    // window. X11, XWayland and BSD on X11 cannot, so they keep the visible root (the ADR's amendment). The mode
    // is read by the app creator, which runs once the mode is settled.
    let windowless = Arc::new(std::sync::atomic::AtomicBool::new(!x11));
    let windowless_in_app = windowless.clone();
    let creator: eframe::AppCreator<'static> = Box::new(move |cc| {
        let ctx = cc.egui_ctx.clone();
        let _ = repaint.set(ctx.clone());
        let wake = {
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        };
        // The interface language: the saved choice, else the system's.
        let lang = wordcraft_ui_egui::i18n::Lang::from_pref(&settings.lock().get().language);
        let (file_service, panels) = FileService::new(Wake::new(wake));
        let host = Arc::new(
            Host::builder(wordcraft_ui_egui::APP)
                .i18n(wordcraft_ui_egui::i18n::catalogs())
                .files(Arc::new(file_service))
                .settings(Arc::new(settings.clone()))
                .lang(lang.craft_lang())
                .build(),
        );
        let shell = ShellInfo::current().backend(if x11 { Backend::X11 } else { Backend::from_env() });
        let mut spec = InstallSpec::new(shell, Arc::new(SystemWindows))
            .app_id(wordcraft_ui_egui::os_window::app_id())
            .system(first_theme.into_reader())
            .clipboard(Clipboard::new(SystemClipboard::new().decoder(decode_png)))
            .placement(placement);
        // The runtime and eframe must agree on the root.
        if windowless_in_app.load(std::sync::atomic::Ordering::Relaxed) {
            spec = spec.windowless_root();
        }
        // PLAN: assumed `wordcraft_ui_egui::ui_fonts` re-exports sh.A10's `app::fonts::ui_fonts` (`mod app` is private; app-hub/shell-w11).
        embed::install(&ctx, spec, &wordcraft_ui_egui::ui_fonts(lang)).map_err(|e| format!("the runtime could not be installed: {e}"))?;
        // The system region picks the new document's paper, the units and the decimal
        // separator (#838).
        let region = region::system();
        // A blank document is made below, once the preferences and the Normal template are in.
        let doc = if sample { wordcraft_engine::sample::sample_document() } else { wordcraft_engine::doc::Document::new() };
        let mut session = Session::new(doc);
        session.system_region = region;
        session.normal_store = prefs::normal_store();
        // The custom dictionary's words (#40) count as loaded settings.
        if prefs::enabled()
            && let Some(path) = prefs::user_dict_path()
        {
            prefs::load_user_dictionary(&mut session, &settings, path);
        }
        let spool = Spool::new(host.jobs_shared().clone());
        let mut app_services = services(spool.clone(), intake, nightly);
        if has_user_font_dir {
            let catalog = craft::font_manager::Catalog::global().clone();
            let ctx = ctx.clone();
            app_services.refresh_user_fonts = Some(prefs::user_font_refresh(catalog, move || ctx.request_repaint()));
        }
        let mut app = WordApp::new(session, app_services).with_host(host).with_settings(settings.clone());
        // Drawn by the processor (WARP, llvmpipe; #2221), animations that follow the system stop.
        if let Some(state) = &cc.wgpu_render_state {
            let info = state.adapter.get_info();
            let software = info.device_type == eframe::wgpu::DeviceType::Cpu;
            if software {
                log::warn!("graphics: drawing in software on {} ({:?}): animations that follow the system are off", info.name, info.backend);
            }
            app.set_software_drawing(software);
        }
        // PLAN: writer note 9 puts `with_settings` after `with_control`; it comes first here because
        // the region check below reads the saved region the settings apply.
        if std::env::var("WORDCRAFT_FILE_DIALOG").is_ok_and(|v| v.trim().eq_ignore_ascii_case("builtin")) {
            app = app.with_fallback_chooser(true);
        }
        if nightly {
            // The Launcher installs Nightly; Help › Check for Updates says so instead.
            app.use_launcher_updates();
        } else {
            app.set_startup_update_check(true);
            // After the preferences, so the reason it gives is in the interface language.
            if updates_unsafe {
                app.disable_self_update();
            }
        }
        // Language packs from the suite's font store; an Install click is the person's own.
        // Nightly keeps its own store in the profile, so a pack installed there is not a
        // change to the stable apps' shared fonts.
        match launch_profile::current().root() {
            Some(root) => wordcraft_engine::packs::use_font_store_in(root.join("FontStore"), true),
            None => {
                wordcraft_engine::packs::use_font_store(true);
            }
        }
        // The first blank document, like every other: the Normal template's formatting
        // (#4237), on the paper of the region chosen in File › Options, else the system's
        // (#838), in the saved proofing language.
        if !sample {
            let doc = app.session.normal_document();
            app.replace_startup_document(doc);
        }
        app.tell_about_font_downloads();
        if prefs::enabled()
            && let Some(dir) = wordcraft_control_key::settings_dir()
        {
            let ctx = ctx.clone();
            if let Err(e) = app.session.enable_recovery(dir.join("recovery"), Arc::new(move || ctx.request_repaint())) {
                log::warn!("local recovery unavailable: {e}");
            }
        }
        // Agents in the open window: while the person lets them in (File › Options › Agents › Let
        // AI agents use this window; with the suite's AI-MCP flag, the ArtCraft Launcher's switch),
        // the agent link serves them and publishes where, so `wordcraft-cli mcp` finds the window.
        // `--control` runs its own server for the whole run instead. Allow Agent Control off
        // refuses both. A Nightly window serves none.
        let mut control_server = None;
        if !nightly {
            let settings_dir = wordcraft_control_key::settings_dir();
            // A file a crashed launch left behind names a port nothing serves; before this
            // launch's own listener, so it doesn't keep it.
            if let Some(dir) = &settings_dir {
                craft::automation::agents::remove_stale_connection(dir);
            }
            let allow = settings.lock().get().integrations.agents.allow_agent_control;
            let launched = match control.port {
                Some(port) if !allow => {
                    complain(format_args!("File › Options › Agents › Allow Agent Control is off: not listening on port {port}"));
                    None
                }
                Some(port) => control_server::start(&control, port, WindowHost::of(&ctx), settings_dir.as_deref()),
                None => None,
            };
            let link = match launched {
                Some((rx, started)) => {
                    app = app.with_control(ControlChannel::new(rx));
                    let (listening, token_file) = started.split();
                    control_server = Some(token_file);
                    craft::automation::agents::AgentLink::from_launch(listening)
                }
                None => craft::automation::agents::AgentLink::new(settings_dir, format!("WordCraft {}", env!("CARGO_PKG_VERSION"))),
            };
            let switch = craft::automation::agents::AgentSwitch::watch(wordcraft_ui_egui::agents::LAUNCHER_APP_ID, {
                let ctx = ctx.clone();
                move || ctx.request_repaint()
            });
            app = app.with_agents(wordcraft_ui_egui::agents::Agents::new(link, switch));
        }
        // Nothing to open (no files, no sample, no control channel driving the editor): start
        // on File › Home, as Word does (#766), unless the Start screen option is off. Files
        // the OS hands over later open on top of it and close it.
        if files.is_empty() && other_files.is_empty() && !sample && control.port.is_none() {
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
        // The personal agent files, the session record and the control token all live in the
        // profile; the app's own services are built with the nightly rule in mind.
        if let Some(warning) = &session_health_warning {
            app.status_long(warning.clone());
        }
        if previous_nightly_unclean {
            app.status_long(
                    "The previous WordCraft Nightly session did not finish normally. You can report a problem from Help › About. No diagnostics have been sent.",
                );
            noticed_in_window.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        #[cfg(target_os = "macos")]
        let app = app.with_window_file_panels();
        #[cfg(target_os = "linux")]
        let app = if x11 { app.with_window_file_panels() } else { app };
        // A stable start names the next comment after the system account (#2209), unless a name is
        // already chosen or this run keeps no preferences - a machine with a saved name is not
        // asked at all ([`system_user_name_wanted`]). The lookup can take up to its two-second
        // deadline on a machine whose directory service does not answer, so it runs on a worker
        // thread; `App::logic_pass` applies the answer once the window is up.
        let author_prefs_on = !nightly && prefs::enabled();
        let system_user_name = system_user_name_wanted(author_prefs_on, &app.session.author).then(spawn_system_user_name);
        Ok(Box::new(App {
            #[cfg(target_os = "macos")]
            native_menu: native_menu::install(&ctx, &app),
            app,
            panels,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            dialog_windows,
            drops,
            settings,
            spool,
            control: control_server,
            system_user_name,
            author_prefs_on,
            exit: Some(Box::new(move || {
                nightly_session::finish_once(&session_for_exit, noticed_for_exit.load(std::sync::atomic::Ordering::Relaxed));
            })),
        }))
    });
    let result = run_with_visible_root_fallback(creator, windowless, options);
    // The exit hook has run; this is the no-op fallback for a start that created no window.
    nightly_session::finish_once(&nightly_watch, unclean_notice_shown.load(std::sync::atomic::Ordering::Relaxed));
    // The app is dropped by now: whatever it saved on the way out is in the store.
    if let Err(e) = exit_settings.lock().flush() {
        log::warn!("preferences: {e}");
    }
    // Say why instead of exiting silently (`start_failure`).
    if let Err(e) = &result {
        start_failure::report(e);
    }
    result
}

/// Whether this run asks the operating system for the account's name at all: only a run with
/// preferences whose saved author is still the default. A name kept in File › Options (whatever
/// its string) and a nightly or preference-disabled run are never asked, so a settled machine
/// makes no account query; [`use_system_user_name`] rechecks the same state for an answer that
/// was already in flight when the name was saved.
fn system_user_name_wanted(prefs_on: bool, author: &str) -> bool {
    prefs_on && author == DEFAULT_AUTHOR
}

/// The system account's name ([`user_name`], #2209) while the user name is still the default: on
/// the first start, or with preferences saved before there was a name to keep (they hold the
/// default). A name set in File › Options always wins, and the system is asked only until one is
/// saved: [`WordApp::prefs`] keeps the name from then on, as Word keeps the name it starts with.
/// The name goes through `file.setAuthor`, as one typed in Options does, so it is cleaned the same
/// way. A run without preferences never asks the system, so what it saves or shows stays the same
/// on every machine; that decision arrives as `prefs_on` (the caller's [`prefs::enabled`]) rather
/// than being read from the environment here, so the tests cover both kinds of run.
///
/// `system` is the already-asked answer ([`spawn_system_user_name`]), not asked here: the lookup
/// can take up to its two-second deadline on a machine whose directory service does not answer, and
/// it must not hold up the window, so it runs on its own thread and this only applies what that
/// thread found.
fn use_system_user_name(app: &mut WordApp, prefs_on: bool, system: Option<String>) {
    if !system_user_name_wanted(prefs_on, &app.session.author) {
        return;
    }
    if let Some(name) = system
        && let Err(e) = app.session.run("file.setAuthor", &serde_json::json!({ "name": name }))
    {
        log::debug!("user name: the system's isn't usable: {e}");
    }
}

/// Asks [`user_name::system`] on a worker thread and returns the receiver the name arrives on. The
/// window is shown without waiting for it; [`App::logic_pass`] takes the answer when it is there
/// and asks for a repaint meanwhile.
fn spawn_system_user_name() -> std::sync::mpsc::Receiver<Option<String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(user_name::system());
    });
    rx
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
            uses_x11(setting, |name| vars.iter().find(|(k, _)| *k == name).map(|(_, v)| std::ffi::OsString::from(v)), || Ok(())).0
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
        let (forced, why) = uses_x11(Wayland, |name| (name == "DISPLAY").then(|| ":0".into()), || Ok(()));
        assert!(!forced && why.contains("X11 (no Wayland)"), "{why}");
    }

    /// #10294: the startup line names the input-method variables, so a report of lost keys under
    /// XWayland says whether XIM (`XMODIFIERS=@im=ibus`) is in play.
    #[test]
    fn the_display_line_names_the_input_method_environment() {
        use wordcraft_ui_egui::DisplayServer::Auto;
        let (_, why) = uses_x11(Auto, |name| (name == "XMODIFIERS").then(|| "@im=ibus".into()), || Ok(()));
        assert!(why.contains("XMODIFIERS=@im=ibus"), "{why}");
        assert!(why.contains("GTK_IM_MODULE=unset") && why.contains("QT_IM_MODULE=unset"), "{why}");
    }

    /// Without the X11 libraries (the packages only recommend them) X11 isn't forced, whatever asks
    /// for it: forced X11 failed to start, and winit panicked without libxkbcommon-x11. The check
    /// runs only when X11 would be forced.
    #[test]
    fn missing_x11_libraries_leave_the_app_on_wayland() {
        use wordcraft_ui_egui::DisplayServer::{Auto, Wayland, X11};
        let both = [("DISPLAY", ":0"), ("WAYLAND_DISPLAY", "wayland-0")];
        for (setting, variable) in [(Auto, None), (X11, None), (Wayland, Some("0"))] {
            let env = |name: &str| {
                both.iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| (*v).into())
                    .or_else(|| (name == "WORDCRAFT_WAYLAND").then_some(variable).flatten().map(Into::into))
            };
            let (x11, why) = uses_x11(setting, env, || Err("libxkbcommon-x11.so.0 could not be loaded".into()));
            assert!(!x11, "{setting:?} with WORDCRAFT_WAYLAND={variable:?}: {why}");
            assert!(why.contains("native Wayland") && why.contains("libxkbcommon-x11"), "{why}");
        }
        let checked = std::cell::Cell::new(false);
        let (x11, _) = uses_x11(
            Wayland,
            |name| both.iter().find(|(k, _)| *k == name).map(|(_, v)| (*v).into()),
            || {
                checked.set(true);
                Ok(())
            },
        );
        assert!(!x11 && !checked.get(), "asked for Wayland, the libraries aren't checked");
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

/// The app over the framework's frame driver, installed as `main` installs it, with in-memory
/// settings, at a desktop size.
#[cfg(test)]
mod smoke {
    use super::*;
    use craft::ui::testing::Frames;
    use serde_json::json;

    /// The app, its frame driver and the sender of its intake.
    struct Run {
        app: App,
        frames: Frames,
        ctx: egui::Context,
        sender: IntakeSender,
    }

    impl Run {
        /// The app as `main` builds it, minus the window: the runtime installed before the first
        /// frame, a desktop host with a file service and a print spool, one blank document.
        fn new() -> Run {
            let ctx = egui::Context::default();
            // The test finds the prompt's button in the AccessKit tree, which egui builds only once AccessKit is on
            // (a screen reader turns it on in the app; `Frames::over` keeps the context's own options).
            ctx.enable_accesskit();
            let (files, panels) = FileService::new(Wake::new(|| {}));
            let (settings, _) = prefs::open(false, &mut Store::in_memory());
            let lang = wordcraft_ui_egui::i18n::Lang::from_pref(&settings.lock().get().language);
            let host = Arc::new(
                Host::builder(wordcraft_ui_egui::APP)
                    .i18n(wordcraft_ui_egui::i18n::catalogs())
                    .files(Arc::new(files))
                    .settings(Arc::new(settings.clone()))
                    .lang(lang.craft_lang())
                    .build(),
            );
            let spec = InstallSpec::new(ShellInfo::current(), Arc::new(SystemWindows))
                .app_id("ai.storyteller.wordcraft")
                .placement(Arc::new(Mutex::new(Store::in_memory())));
            embed::install(&ctx, spec, &wordcraft_ui_egui::ui_fonts(lang)).map_err(|e| e.to_string()).unwrap();
            let mut frames = Frames::over(ctx.clone());
            frames.screen(egui::vec2(1440.0, 920.0));
            let spool = Spool::new(host.jobs_shared().clone());
            let (intake, sender) = FileIntake::new(Wake::new(|| {}));
            let drops = intake.sender();
            let session = Session::new(wordcraft_doc::Document::new());
            let app = WordApp::new(session, services(spool.clone(), intake, false)).with_host(host).with_settings(settings.clone());
            Run {
                app: App {
                    #[cfg(target_os = "macos")]
                    native_menu: None,
                    app,
                    panels,
                    #[cfg(any(target_os = "macos", target_os = "linux"))]
                    dialog_windows: Arc::new(DialogWindows::default()),
                    drops,
                    settings,
                    spool,
                    control: None,
                    system_user_name: None,
                    author_prefs_on: false,
                    exit: None,
                },
                frames,
                ctx,
                sender,
            }
        }

        /// One frame as eframe runs it: the input hook once, the logic once, the UI per pass.
        /// Returns whether the frame sent a close command.
        fn step(&mut self, events: Vec<egui::Event>) -> bool {
            let Run { app, frames, ctx, .. } = self;
            app.before_input(ctx);
            let mut first = true;
            frames.frame_without_input(events, |ui| {
                if std::mem::take(&mut first) {
                    app.logic_pass(ctx, None);
                }
                app.ui_pass(ui, None);
            })
        }

        /// Frames with no input.
        fn settle(&mut self) {
            for _ in 0..3 {
                self.step(vec![]);
            }
        }

        /// One frame in which the OS asks the root window to close (its close button: a `Close` event in the
        /// root's window facts, which the app's close decision answers; `WindowAction::Close` is the app's own
        /// close command and asks nobody). Returns whether the app let the close through: it holds it by
        /// cancelling the close.
        fn close_request_is_let_through(&mut self) -> bool {
            let Run { app, ctx, .. } = self;
            app.before_input(ctx);
            let mut input =
                egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440.0, 920.0))), ..Default::default() };
            input.viewports.insert(egui::ViewportId::ROOT, egui::ViewportInfo { events: vec![egui::ViewportEvent::Close], ..Default::default() });
            let mut first = true;
            let mut output = ctx.run_ui(input, |ui| {
                if std::mem::take(&mut first) {
                    app.logic_pass(ui.ctx(), None);
                }
                app.ui_pass(ui, None);
            });
            // Nothing paints this frame, so its texture uploads are dropped on purpose (egui panics on an unhandled drop).
            output.textures_delta.clear();
            let held = output
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .is_some_and(|viewport| viewport.commands.contains(&egui::ViewportCommand::CancelClose));
            !held
        }
    }

    /// A file dropped on the window opens through the intake; a close of the root window with a
    /// modified document is held and the Save Changes prompt shows; Don't Save, pressed by its
    /// name, lets the next close request through. Guards the install order, the input hook and
    /// the close closure, which a debug assert on the first frame would otherwise hide.
    #[test]
    fn smoke() {
        let mut run = Run::new();
        run.settle();

        let dir = std::env::temp_dir().join(format!("wc-smoke-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dropped.txt");
        std::fs::write(&path, "Dropped words").unwrap();
        run.sender.dropped(vec![DroppedFile { path: Some(path), name: "dropped.txt".into(), bytes: None, handle: None }]);
        run.settle();
        assert!(run.app.app.session.doc.plain_text(wordcraft_doc::StoryRef::Body).contains("Dropped words"), "the dropped file opened");
        let _ = std::fs::remove_dir_all(dir);

        run.app.app.run("text.insert", json!({"text": "unsaved"})).unwrap();
        run.settle();
        assert!(!run.close_request_is_let_through(), "a modified document holds the close");
        run.settle();
        assert!(run.app.app.dialog_host_mut().shows_modal(), "the Save Changes prompt shows");

        let tree = run.frames.tree();
        // The framework words the answer "Don't Save" on every OS (craft-libs 92ed66b43).
        let dont_save = "Don't Save";
        // A button is named by the label inside it (`labelled_by`) as often as by its own name, and the label's own
        // node is no button: the testing module's `name` and `is_interactive` read it as the fixture's `by_label` does.
        let button = tree
            .keys()
            .into_iter()
            .find(|key| craft::ui::testing::access::name(&tree, *key) == Some(dont_save) && craft::ui::testing::access::is_interactive(&tree, *key))
            .expect("the prompt has a button for Don't Save");
        let press = egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
            action: egui::accesskit::Action::Click,
            target_tree: egui::accesskit::TreeId::ROOT,
            target_node: egui::accesskit::NodeId::from(button),
            data: None,
        });
        run.step(vec![press]);
        run.settle();
        assert!(!run.app.app.dialog_host_mut().shows_modal(), "the prompt is answered");
        let closed = (0..3).any(|_| run.close_request_is_let_through());
        if cfg!(target_os = "macos") {
            // On macOS the root close goes to the platform quit (`craft_quit`), which keeps the window open for the quit
            // to close, so the request always comes back held: what shows is that no prompt asks again.
            run.settle();
            assert!(!run.app.app.dialog_host_mut().shows_modal(), "Don't Save lets the close through to the quit");
        } else {
            assert!(closed, "Don't Save lets the close through");
        }
    }

    /// A native menu selection reaches the hosted About dialog, including its credits, and Escape
    /// dismisses it without changing the document. The fake backend supplies the OS selection.
    #[cfg(target_os = "macos")]
    #[test]
    fn native_about_shows_credits_and_closes_with_escape() {
        use craft::menu::{Backend, Dispatch, Event, ItemRole, MenuBar, NativeMenu};

        struct Selection(Vec<Event>);
        impl Backend for Selection {
            fn sync(&mut self, _: &MenuBar) {}
            fn attach(&mut self, _: Dispatch) {}
            fn drain(&mut self) -> Vec<Event> {
                std::mem::take(&mut self.0)
            }
        }

        let mut run = Run::new();
        run.app.app.start_screen();
        run.settle();
        let before = run.app.app.session.doc.plain_text(wordcraft_doc::StoryRef::Body);
        let layout = native_menu::layout(&str::to_owned);
        let about = layout.bar.items().into_iter().find(|item| item.role == Some(ItemRole::About)).unwrap().command.clone();
        run.app.native_menu = Some(NativeMenu::new(Box::new(Selection(vec![Event::Click(about)]))));
        run.settle();
        assert!(run.app.app.dialog_host_mut().shows_modal());
        let tree = run.frames.tree();
        for label in ["WordCraft", "Contributors", "Models", "Language data"] {
            assert!(tree.keys().into_iter().any(|key| craft::ui::testing::access::name(&tree, key) == Some(label)), "About exposes {label}");
        }
        run.step(vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        run.settle();
        assert!(run.app.app.dialog_host_mut().is_empty(), "Escape dismisses About");
        assert_eq!(run.app.app.session.doc.plain_text(wordcraft_doc::StoryRef::Body), before);
    }

    /// With a modal dialog open, Quit stays enabled and ⌘Q / menu Quit still run `ui.quit`:
    /// a clean document quits and a modified one opens Save Changes (#8792).
    #[cfg(target_os = "macos")]
    #[test]
    fn native_quit_works_while_a_modal_dialog_is_open() {
        use craft::menu::{ItemRole, NativeMenu};

        let mut clean = Run::new();
        let fake = native_menu::FakeBackend::default();
        let synced = fake.synced.clone();
        let events = fake.events.clone();
        let dispatch_cell = fake.dispatch.clone();
        clean.app.native_menu = Some(NativeMenu::new(Box::new(fake)));
        clean.app.app.run("ui.dialog", json!({"name": "about"})).unwrap();
        clean.settle();
        assert!(clean.app.app.dialog_host_mut().shows_modal());
        let quit = {
            let bars = synced.borrow();
            let bar = bars.last().unwrap();
            let about = bar.items().into_iter().find(|item| item.role == Some(ItemRole::About)).unwrap();
            let quit = bar.items().into_iter().find(|item| item.role == Some(ItemRole::Quit)).unwrap();
            assert!(!about.enabled, "About is greyed while About is open");
            assert!(quit.enabled, "Quit stays enabled while About is open");
            quit.clone()
        };
        let dispatch = dispatch_cell.borrow().as_ref().unwrap().clone();
        let cmd_q = quit.shortcut.unwrap();
        events.borrow_mut().push(dispatch.chosen(&quit.command, Some(&cmd_q), quit.layout_shortcut, true, cmd_q.mods, None));
        clean.settle();
        assert!(clean.app.app.quit_requested, "Cmd+Q quits a clean document while About is open");

        let mut dirty = Run::new();
        let fake = native_menu::FakeBackend::default();
        let events = fake.events.clone();
        let dispatch_cell = fake.dispatch.clone();
        dirty.app.native_menu = Some(NativeMenu::new(Box::new(fake)));
        dirty.app.app.run("text.insert", json!({"text": "unsaved"})).unwrap();
        dirty.app.app.run("ui.dialog", json!({"name": "paragraph"})).unwrap();
        dirty.settle();
        assert!(dirty.app.app.dialog_host_mut().shows_modal());
        let dispatch = dispatch_cell.borrow().as_ref().unwrap().clone();
        events.borrow_mut().push(dispatch.chosen(&quit.command, Some(&cmd_q), quit.layout_shortcut, false, Default::default(), None));
        dirty.settle();
        assert!(!dirty.app.app.quit_requested, "Quit asks Save Changes first for a modified document");
        dirty.app.app.run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
        assert!(dirty.app.app.quit_requested, "Don't Save completes the quit");
    }
}

#[cfg(test)]
mod command_line_tests {
    use super::{documents_to_open, split_at_delimiter};

    /// The argv the Launcher starts a nightly with, as `prepare_launch` hands it on. The root is the one this
    /// platform would pass: `/nightly-data/...` has no drive prefix, so on Windows validation rightly refuses it.
    fn launcher_argv(tail: &[&str]) -> Vec<String> {
        let mut argv: Vec<std::ffi::OsString> = ["--launch-profile", "nightly-v1", "--profile-root", super::launch_profile::launcher_root(), "--"]
            .iter()
            .map(std::ffi::OsString::from)
            .collect();
        argv.extend(tail.iter().map(std::ffi::OsString::from));
        let had_separator = super::launch_profile::had_launcher_separator(&argv);
        let launch = craft_nightly::parse_startup(
            crate::build_flavor::BuildFlavor::NightlyV1,
            &crate::profile_root::spec(),
            argv,
            &craft_nightly::StartupOptions::new(),
        )
        .unwrap();
        super::launch_profile::passthrough_args(launch.passthrough_args, had_separator).iter().map(|a| a.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn the_launchers_separator_is_never_a_document() {
        let (options, files) = split_at_delimiter(launcher_argv(&[]));
        assert!(options.is_empty(), "{options:?}");
        assert!(files.is_empty(), "the separator must not reach the documents: {files:?}");
    }

    #[test]
    fn documents_after_the_separator_are_kept_in_order() {
        let (options, files) = split_at_delimiter(launcher_argv(&["a.file"]));
        assert!(options.is_empty(), "{options:?}");
        assert_eq!(files, ["a.file"]);
        let (_, files) = split_at_delimiter(launcher_argv(&["a.file", "--version", "--sample"]));
        assert_eq!(files, ["a.file", "--version", "--sample"], "after -- every word is a document");
        // A real document path, as Windows hands one on: kept whole, in order, backslashes and spaces intact.
        let (_, files) = split_at_delimiter(launcher_argv(&[r"C:\Users\user\Holiday letter.docx", "a.file"]));
        assert_eq!(files, [r"C:\Users\user\Holiday letter.docx", "a.file"], "a real path after -- stays a document, in order");
    }

    /// A document whose name looks like a LaunchServices option is one only after the separator: the strip
    /// for macOS runs on the options, after the split, so `-- -NSNotes.docx report.docx` opens both.
    #[test]
    fn a_document_named_like_a_launch_argument_survives_the_separator() {
        let (options, after) = split_at_delimiter(["-psn_0_12345", "--", "-NSNotes.docx", "report.docx"].map(String::from).to_vec());
        assert!(super::without_launch_args(options).is_empty(), "the option before the separator goes");
        let hazard: Vec<String> = ["-NSNotes.docx", "report.docx"].map(String::from).to_vec();
        assert!(super::without_launch_args(hazard).is_empty(), "before the split the strip takes the document and the one after it");
        assert_eq!(documents_to_open(Vec::new(), after), ["-NSNotes.docx", "report.docx"], "what follows the separator is opened, in order");
    }

    /// A stable line that carries its own separator: `a.file` before `--` opens before `b.file` after it.
    /// The flag loop keeps `a.file` (its `_` arm, one push) and `documents_to_open` puts the two lists
    /// back in command-line order; the reverse, appending the loop's list to the separator's, opened them
    /// backwards (found in review of #7849).
    #[test]
    fn documents_before_the_separator_keep_their_place_before_the_ones_after_it() {
        let (options, after) = split_at_delimiter(["--sample", "a.file", "--", "b.file"].map(String::from).to_vec());
        assert_eq!(options, ["--sample", "a.file"], "--sample is a switch and a.file is left for the loop");
        assert_eq!(documents_to_open(vec!["a.file".into()], after), ["a.file", "b.file"]);
        let (_, after) = split_at_delimiter(launcher_argv(&["b.file"]));
        assert_eq!(documents_to_open(Vec::new(), after), ["b.file"], "the Launcher sends nothing before the separator");
    }

    #[test]
    fn a_refusal_never_blocks_on_a_modal_before_the_event_loop_on_macos() {
        use crate::build_flavor::BuildFlavor;
        assert!(super::refusal_dialog(BuildFlavor::NightlyV1, true, false), "a desktop refusal still shows the box where one renders");
        assert!(!super::refusal_dialog(BuildFlavor::NightlyV1, true, true), "macOS has no run loop yet: the modal would hang");
        assert!(!super::refusal_dialog(BuildFlavor::NightlyV1, false, false), "a headless session has no box");
        assert!(!super::refusal_dialog(BuildFlavor::Stable, true, false), "only a nightly refusal explains itself in a box");
    }
}

#[cfg(test)]
mod user_name_tests {
    use super::*;

    fn app() -> WordApp {
        WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default())
    }

    #[test]
    fn the_system_user_name_replaces_only_the_default() {
        let mut a = app();
        let undo = a.session.undo_depth();
        use_system_user_name(&mut a, true, Some(" Ada\u{7} Lovelace\n".into()));
        assert_eq!(a.session.author, "Ada Lovelace", "cleaned as a name typed in Options is");
        assert_eq!(a.session.user_initials(), "AL");
        assert_eq!(a.session.undo_depth(), undo, "no undo step");
        assert!(!a.session.dirty, "the document is unchanged");

        // A chosen name, saved or set this run, keeps the answer from being applied.
        use_system_user_name(&mut a, true, Some("Grace Hopper".into()));
        assert_eq!(a.session.author, "Ada Lovelace", "never replaced once there is a name");
        let mut b = app();
        b.apply_prefs(serde_json::from_str(r#"{"author": "Grace Hopper"}"#).unwrap());
        use_system_user_name(&mut b, true, Some("Ada Lovelace".into()));
        assert_eq!(b.session.author, "Grace Hopper", "a saved name wins");
    }

    #[test]
    fn preferences_holding_the_default_name_take_the_system_one() {
        // Saved before #2209, when every run saved the default; or a name of only spaces, which
        // File › Options never keeps.
        for saved in [r#"{"author": "WordCraft User"}"#, r#"{"author": "  "}"#, r#"{"dark": true}"#] {
            let mut a = app();
            a.apply_prefs(serde_json::from_str(saved).unwrap());
            use_system_user_name(&mut a, true, Some("Ada Lovelace".into()));
            assert_eq!(a.session.author, "Ada Lovelace", "{saved}");
            assert_eq!(a.prefs().author.as_deref(), Some("Ada Lovelace"), "saved from now on: {saved}");
        }
    }

    #[test]
    fn a_name_cleared_in_options_stays_cleared() {
        // #4368: an empty saved name is the person's own choice, not a missing name.
        let mut a = app();
        a.apply_prefs(serde_json::from_str(r#"{"author": ""}"#).unwrap());
        use_system_user_name(&mut a, true, Some("Ada Lovelace".into()));
        assert_eq!(a.session.author, "", "the cleared name stays cleared");
    }

    #[test]
    fn a_saved_name_is_not_asked_for_at_all() {
        // The lookup itself is gated on the first-use state, not only the answer: a machine whose
        // name is already saved (or a run without preferences) makes no account query.
        assert!(system_user_name_wanted(true, DEFAULT_AUTHOR), "the unfilled default is what asks");
        // The exact default stays a look-up case in this app: the saved author has no
        // provenance flag, so a deliberate "WordCraft User" is indistinguishable from the
        // unfilled default (documented on #6286).
        for saved in ["Ada Lovelace", ""] {
            let mut a = app();
            a.apply_prefs(serde_json::from_str(&format!(r#"{{"author": "{saved}"}}"#)).unwrap());
            assert!(!system_user_name_wanted(true, &a.session.author), "{saved:?}: saved, no lookup call");
        }
        assert!(!system_user_name_wanted(false, DEFAULT_AUTHOR), "a run without preferences never asks");
    }

    #[test]
    fn a_run_without_preferences_never_takes_the_name() {
        // Agents' and screenshot runs (`WORDCRAFT_NO_PREFS`, which `prefs::enabled` reads) keep
        // the default, so what they save or show stays the same on every machine, even if a
        // worker had asked.
        let mut a = app();
        use_system_user_name(&mut a, false, Some("Ada Lovelace".into()));
        assert_eq!(a.session.author, DEFAULT_AUTHOR);
        assert_eq!(a.prefs().author.as_deref(), Some(DEFAULT_AUTHOR), "and it is saved as the default");
    }

    #[test]
    fn no_usable_system_name_keeps_the_default() {
        for system in [None, Some(String::new()), Some(" \t\n".into()), Some("\u{0}\u{1b}".into())] {
            let mut a = app();
            use_system_user_name(&mut a, true, system.clone());
            assert_eq!(a.session.author, DEFAULT_AUTHOR, "{system:?}");
        }
    }
}
