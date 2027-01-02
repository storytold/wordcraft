//! Software updates, background check at startup, and the update dialogs on the dialog host.

use crate::WordApp;

#[cfg(not(target_arch = "wasm32"))]
use craft::ui::dialog::DialogResult;
#[cfg(not(target_arch = "wasm32"))]
use craft::update::stack_dialogs::{CheckChoice, UpdateCheckDialog, UpdatePromptDialog};
#[cfg(not(target_arch = "wasm32"))]
use craft::update::updater::{Action, Status, Updater};

/// What the update flow keeps between passes: the updater and whether the check at start is on.
pub(crate) struct Runtime {
    #[cfg(not(target_arch = "wasm32"))]
    updater: Updater,
    /// The desktop app turns the check at start on; tests and the web build leave it off.
    #[cfg(not(target_arch = "wasm32"))]
    startup_check: bool,
    /// An installed update closed its progress dialog: the calls of [`tick`] left before the app
    /// asks to quit. Cancelling a quit meanwhile drops it ([`Runtime::drop_pending_quit`]).
    #[cfg(not(target_arch = "wasm32"))]
    quit_in: Option<u8>,
    /// The install helper waits for process exit, even if Save Changes cancels the quit.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) restart_ready: bool,
    /// How many times the test stub answered a check (see `stub_update_check`).
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) stub_calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            #[cfg(not(target_arch = "wasm32"))]
            updater: Updater::new(&crate::UPDATE_APP, env!("CARGO_PKG_VERSION")).with_translator(translate),
            #[cfg(not(target_arch = "wasm32"))]
            startup_check: false,
            #[cfg(not(target_arch = "wasm32"))]
            quit_in: None,
            #[cfg(not(target_arch = "wasm32"))]
            restart_ready: false,
            #[cfg(all(test, not(target_arch = "wasm32")))]
            stub_calls: Default::default(),
        }
    }
}

impl Runtime {
    /// A cancelled quit also answers the one an installed update still waits to ask for, so the
    /// same unsaved work is not asked about again.
    pub(crate) fn drop_pending_quit(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.quit_in = None;
        }
    }
}

/// The update prompt's words in the interface language: craft-update passes its English text and
/// the values of its `{name}` placeholders each time it draws.
#[cfg(not(target_arch = "wasm32"))]
fn translate(text: &str, args: &[(&str, &str)]) -> String {
    crate::i18n::fmt(crate::i18n::t(text), args)
}

impl WordApp {
    /// Whether the app asks for a newer release when it starts (off until the desktop app turns it on).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_startup_update_check(&mut self, on: bool) {
        self.updates_rt.startup_check = on;
    }

    /// Turns the self-update off for the rest of this process: no update is offered, and Help ▸
    /// Check for Updates says why. For a process that still carries another program's AppImage
    /// variables, which the update would take for this copy's file and replace (#5653).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn disable_self_update(&mut self) {
        let rt = &mut self.updates_rt;
        rt.startup_check = false;
        // The offer belonged to the updater being replaced.
        rt.restart_ready = false;
        rt.updater = Updater::new(&crate::UPDATE_APP, env!("CARGO_PKG_VERSION")).with_translator(translate).with_source(refused_check());
    }

    /// The Nightly channel's rule: ArtCraft Launcher installs and replaces the nightly build, so
    /// this window never checks for, offers or starts one. Nightly-only text is English: it is not
    /// one of the stable catalogs' strings.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn use_launcher_updates(&mut self) {
        let rt = &mut self.updates_rt;
        rt.startup_check = false;
        // The offer belonged to the updater being replaced.
        rt.restart_ready = false;
        rt.updater = Updater::new(&crate::UPDATE_APP, env!("CARGO_PKG_VERSION")).with_translator(translate).with_source(launcher_check());
    }

    /// A build made with `WORDCRAFT_SELF_UPDATE=off` is updated where it was installed from (a
    /// distribution's package, a fork), so this window never checks for, offers or starts an
    /// official release, which would replace that build. Help ▸ Check for Updates says so.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn leave_updates_to_packager(&mut self) {
        let rt = &mut self.updates_rt;
        rt.startup_check = false;
        rt.updater = Updater::new(&crate::UPDATE_APP, env!("CARGO_PKG_VERSION")).with_translator(translate).with_source(packaged_check());
    }

    /// Answers every update check with "up to date" instead of asking GitHub, so a test's result
    /// doesn't depend on the network or its rate limit (#7463).
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn stub_update_check(&mut self) {
        let rt = &mut self.updates_rt;
        rt.startup_check = false;
        rt.restart_ready = false;
        let calls = rt.stub_calls.clone();
        rt.updater =
            Updater::new(&crate::UPDATE_APP, env!("CARGO_PKG_VERSION")).with_translator(translate).with_source(std::sync::Arc::new(move || {
                calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(None)
            }));
    }

    /// Starts the helper of an update that is ready, so that it installs once the process has
    /// ended. Call it once the exit is certain, before a path that ends the process without
    /// dropping the app. Later calls do nothing.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn start_pending_update(&mut self) {
        self.updates_rt.updater.start_pending_update();
    }
}

/// A check for updates that never finds one and gives the reason as its error, which Help ▸ Check
/// for Updates shows.
#[cfg(not(target_arch = "wasm32"))]
fn refused_check() -> craft::update::updater::CheckSource {
    let why = tl!("Updates are off in this window: WordCraft was started with another program's AppImage settings. Start WordCraft from its own menu entry to update it.")
        .to_string();
    std::sync::Arc::new(move || Err(why.clone().into()))
}

/// A check whose only answer is that the Launcher owns this build's updates.
#[cfg(not(target_arch = "wasm32"))]
fn launcher_check() -> craft::update::updater::CheckSource {
    let why = "Updates for WordCraft Nightly are managed by ArtCraft Launcher. Open ArtCraft Launcher to update it.".to_string();
    std::sync::Arc::new(move || Err(why.clone().into()))
}

/// A check whose only answer is that this build is updated where it was installed from.
#[cfg(not(target_arch = "wasm32"))]
fn packaged_check() -> craft::update::updater::CheckSource {
    let why = tl!("Updates for this copy of WordCraft come from where it was installed: a package manager, or whoever built it. Update it there.")
        .to_string();
    std::sync::Arc::new(move || Err(why.clone().into()))
}

/// Help ▸ Check for Updates. The result dialog opens from [`run`] while the updater has a status.
pub(crate) fn check(app: &mut WordApp) {
    #[cfg(not(target_arch = "wasm32"))]
    app.updates_rt.updater.check_now();
    #[cfg(target_arch = "wasm32")]
    {
        let alert =
            craft::ui::dialog::Alert::new(tl!("Check for Updates").to_string(), tl!("Update check is not supported in the web browser.").to_string());
        app.dialog_host.open(craft::ui::dialog::HostedAlert::new(alert));
    }
}

/// Once per frame, before the UI: the check at start, the updater's own work, and the quit an
/// installed update waits to ask for.
pub(crate) fn tick(app: &mut WordApp, ctx: &egui::Context) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let rt = &mut app.updates_rt;
        if rt.startup_check {
            rt.updater.check_at_start();
        }
        rt.updater.tick(ctx);
        match rt.quit_in.take() {
            Some(left) if left > 1 => {
                rt.quit_in = Some(left - 1);
                ctx.request_repaint();
            }
            Some(_) => {
                app.quit();
            }
            None => {}
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (app, ctx);
}

/// Once per frame, before the dialog host runs: the updater's prompt and the check-result dialog.
pub(crate) fn run(app: &mut WordApp) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        // An update starts, and a ready one asks the app to close, only while no work is unsaved.
        let can_start = !(app.session.dirty || app.save_unconfirmed() || app.printing.busy() || crate::panes::has_comment_drafts(app));
        let action = app.updates_rt.updater.run(&mut app.dialog_host, can_start);
        handle_action(app, action);
        sync_check_dialog(app, can_start);
    }
    #[cfg(target_arch = "wasm32")]
    let _ = app;
}

#[cfg(not(target_arch = "wasm32"))]
fn handle_action(app: &mut WordApp, action: Action) {
    match action {
        Action::OpenUrl(url) => {
            if let Some(ctx) = &app.ctx {
                ctx.open_url(egui::OpenUrl::new_tab(url));
            }
        }
        Action::Close => {
            // Keep a non-modal way to retry. Reopening either dialog after Cancel
            // would take the keyboard away from the unsaved document.
            app.updates_rt.restart_ready = true;
            // The updater returns Close before it withdraws the progress prompt. A modal
            // still on the stack blocks the root close, including on a windowless root.
            // The check-result dialog shows an install's progress too.
            let ctx = app.ctx.clone().unwrap_or_default();
            // The updater is shared. A second window can see Close first, even though
            // the dialog belongs to another window.
            let mut closed = false;
            for (window, _, _) in app.switch_windows_entries() {
                if let Some(host) = app.window_dialog_host_mut(window) {
                    closed |= host.cancel::<UpdatePromptDialog>(&ctx);
                    closed |= host.cancel::<UpdateCheckDialog>(&ctx);
                }
            }
            if matches!(app.updates_rt.updater.status(), Status::Ready) {
                app.updates_rt.updater.dismiss_status();
            }
            if closed {
                // Every window draws once without the dialog before quitting can open Save
                // Changes: opened at once, that would leave the dialog's window without the
                // keyboard after Cancel. The first tick comes before that draw, the second after.
                app.updates_rt.quit_in = Some(2);
                ctx.request_repaint_of(egui::ViewportId::ROOT);
            } else {
                app.quit();
            }
        }
        _ => {}
    }
}

/// Shows the check-result dialog while the updater has a status (a manual check, or what the last
/// update came to), acts on its answer, and withdraws it when an update was found: the prompt
/// replaces it.
#[cfg(not(target_arch = "wasm32"))]
fn sync_check_dialog(app: &mut WordApp, can_start: bool) {
    let ctx = app.ctx.clone();
    let rt = &mut app.updates_rt;
    let host = &mut app.dialog_host;
    if let Some(answer) = host.take::<UpdateCheckDialog>() {
        match answer {
            DialogResult::Cancel | DialogResult::Ok(CheckChoice::Close) => rt.updater.dismiss_status(),
            DialogResult::Ok(CheckChoice::CheckNow | CheckChoice::CheckAgain) => rt.updater.check_now(),
            // The dialog closes, and the next pass's `run` asks the app to quit once nothing is unsaved.
            DialogResult::Ok(CheckChoice::RestartToUpdate) => {
                rt.updater.restart_to_update();
                rt.updater.dismiss_status();
            }
            DialogResult::Ok(CheckChoice::Update) => {
                rt.updater.request_install(can_start);
            }
            // Download is only offered with a release set on the dialog, which the app never sets: the prompt shows releases.
            _ => {}
        }
    }
    let status = rt.updater.status().clone();
    if matches!(status, Status::Idle) {
        if host.is_open::<UpdateCheckDialog>()
            && let Some(ctx) = &ctx
        {
            host.cancel::<UpdateCheckDialog>(ctx);
        }
        return;
    }
    if !host.is_open::<UpdateCheckDialog>() {
        host.open(UpdateCheckDialog::new(env!("CARGO_PKG_VERSION")));
    }
    if let Some(dialog) = host.get_mut::<UpdateCheckDialog>() {
        dialog.set_status(status);
        dialog.set_installing(rt.updater.is_installing());
        dialog.set_message(rt.updater.status_message());
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use craft::update::stack_dialogs::{UpdateCheckDialog, UpdatePromptDialog};
    use craft::update::updater::Status;

    fn ready_prompt() -> (crate::WordApp, egui::Context) {
        let mut app = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
        let ctx = crate::test_harness::context();
        let mut prompt = UpdatePromptDialog::new(craft::update::Release { tag: "v2.0.0".into(), ..Default::default() }, "1.0.0", true);
        prompt.set_ready(true);
        app.dialog_host.open(prompt);
        frame(&ctx, &mut app);
        assert!(app.modal_open(), "the finished update still has its progress prompt");
        (app, ctx)
    }

    fn frame(ctx: &egui::Context, app: &mut crate::WordApp) {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440.0, 900.0));
        crate::test_harness::pass(ctx, app, egui::RawInput { screen_rect: Some(screen), ..Default::default() });
    }

    #[test]
    fn update_restart_releases_its_own_modal_before_quitting() {
        let (mut app, ctx) = ready_prompt();
        // The updater sends this action when installation finishes. No downloads or helpers run.
        super::handle_action(&mut app, super::Action::Close);
        frame(&ctx, &mut app);
        assert!(!app.modal_open(), "the update prompt must not hold its own close request");
        frame(&ctx, &mut app);
        assert!(app.quit_requested);
    }

    #[test]
    fn update_restart_in_another_window_keeps_the_save_question() {
        let (mut app, ctx) = ready_prompt();
        let owner = app.windows.shown();
        app.new_window();
        assert_ne!(app.windows.shown(), owner);
        app.session.run("text.insert", &serde_json::json!({"text": "Unsaved"})).unwrap();
        super::handle_action(&mut app, super::Action::Close);
        assert!(!app.window_dialog_host_mut(owner).unwrap().is_open::<UpdatePromptDialog>());
        frame(&ctx, &mut app);
        frame(&ctx, &mut app);
        assert!(!app.quit_requested, "wait for the save decision");
        assert!(app.modal_open(), "the unsaved document has a question");
        assert!(app.session.dirty);
    }

    #[test]
    fn cancelling_the_save_question_after_update_restart_gives_the_document_the_keyboard() {
        // The install's progress shows in the update prompt or in the check-result dialog.
        for check_dialog in [false, true] {
            let mut app = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
            let ctx = crate::test_harness::context();
            frame(&ctx, &mut app);
            app.session.run("text.insert", &serde_json::json!({"text": "Unsaved"})).unwrap();
            if check_dialog {
                // The dialog stays open while the updater has a status. A refused check gives it
                // one without the network.
                app.disable_self_update();
                super::check(&mut app);
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                while !matches!(app.updates_rt.updater.status(), Status::Failed(_)) {
                    assert!(std::time::Instant::now() < deadline, "the check never ended");
                    frame(&ctx, &mut app);
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            } else {
                let mut prompt = UpdatePromptDialog::new(craft::update::Release { tag: "v2.0.0".into(), ..Default::default() }, "1.0.0", true);
                prompt.set_ready(true);
                app.dialog_host.open(prompt);
            }
            frame(&ctx, &mut app);
            assert!(app.modal_open(), "the progress dialog is on screen");
            if check_dialog {
                // A finished install's status is dismissed by the close itself; a failed check's is not.
                app.updates_rt.updater.dismiss_status();
            }
            super::handle_action(&mut app, super::Action::Close);
            for _ in 0..3 {
                frame(&ctx, &mut app);
            }
            app.run("ui.saveChanges", serde_json::json!({"answer": "cancel"})).unwrap();
            for _ in 0..3 {
                frame(&ctx, &mut app);
            }
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440.0, 900.0));
            let events = vec![egui::Event::Text("Typed".into())];
            crate::test_harness::pass(&ctx, &mut app, egui::RawInput { events, screen_rect: Some(screen), ..Default::default() });
            frame(&ctx, &mut app);
            let text = app.session.doc.plain_text(wordcraft_doc::StoryRef::Body);
            assert!(text.contains("Typed"), "check_dialog={check_dialog}: {text:?}");
        }
    }

    #[test]
    fn cancelled_update_can_be_retried_without_skipping_save_changes() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT as _, Queryable};

        let app = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|_| app);
        h.run_steps(3);
        assert!(h.query_by_role_and_label(Role::Button, "Restart to Update").is_none());
        h.state_mut().session.run("text.insert", &serde_json::json!({"text": "Unsaved"})).unwrap();
        super::handle_action(h.state_mut(), super::Action::Close);
        h.run_steps(3);
        h.state_mut().run("ui.saveChanges", serde_json::json!({"answer": "cancel"})).unwrap();
        h.run_steps(3);
        assert!(!h.state().modal_open());
        assert!(
            h.query_all_by(|n| n.data().live() == Some(egui::accesskit::Live::Polite))
                .any(|n| n.accesskit_node().value().is_some_and(|text| text.contains("Restart to Update")))
        );
        h.get_by_role_and_label(Role::Button, "Restart to Update").focus();
        h.run_steps(3);
        assert!(h.get_by_role_and_label(Role::Button, "Restart to Update").is_focused());
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert!(h.state().modal_open() && !h.state().quit_requested);
        h.state_mut().run("ui.saveChanges", serde_json::json!({"answer": "cancel"})).unwrap();
        assert!(h.state().session.dirty);
    }

    #[test]
    fn replacing_the_updater_withdraws_the_restart_offer() {
        for replace in [super::WordApp::disable_self_update, super::WordApp::use_launcher_updates] {
            let mut app = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
            app.updates_rt.restart_ready = true;
            replace(&mut app);
            assert!(!app.updates_rt.restart_ready);
        }
    }

    #[test]
    fn a_cancelled_quit_is_not_asked_again_by_the_update_restart() {
        // The other quit is already asking when the install finishes, or starts while the update waits.
        for asking_first in [true, false] {
            let (mut app, ctx) = ready_prompt();
            app.session.run("text.insert", &serde_json::json!({"text": "Unsaved"})).unwrap();
            if asking_first {
                app.run("ui.quit", serde_json::json!({})).unwrap();
            }
            super::handle_action(&mut app, super::Action::Close);
            if !asking_first {
                app.run("ui.quit", serde_json::json!({})).unwrap();
            }
            app.run("ui.saveChanges", serde_json::json!({"answer": "cancel"})).unwrap();
            for _ in 0..3 {
                frame(&ctx, &mut app);
            }
            assert!(app.closing.is_none() && !app.modal_open(), "asking_first={asking_first}: asked again");
            assert!(!app.quit_requested);
        }
    }

    /// With the self-update off, a startup check is never made, and Help ▸ Check for Updates (the
    /// command's own path) ends in the reason instead of a release to install (#5653).
    #[test]
    fn with_the_self_update_off_a_check_finds_nothing_and_says_why() {
        let mut app = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
        app.set_startup_update_check(true);
        app.disable_self_update();
        assert!(!app.updates_rt.startup_check, "no check at start");
        let ctx = egui::Context::default();
        super::check(&mut app);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !matches!(app.updates_rt.updater.status(), Status::Failed(_)) {
            assert!(std::time::Instant::now() < deadline, "the check never ended: {:?}", app.updates_rt.updater.status());
            super::tick(&mut app, &ctx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let status = app.updates_rt.updater.status();
        assert!(matches!(status, Status::Failed(why) if why.contains("another program's AppImage")), "{status:?}");
        assert!(!app.updates_rt.updater.prompt_open(), "no update offered");
    }

    /// A build its packager updates makes no check at start, and Help ▸ Check for Updates (the
    /// command's own path) ends in where to update it instead of an official release to install.
    #[test]
    fn a_packaged_build_never_offers_an_official_release() {
        let mut app = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
        app.set_startup_update_check(true);
        app.leave_updates_to_packager();
        assert!(!app.updates_rt.startup_check, "no check at start");
        let ctx = egui::Context::default();
        super::check(&mut app);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !matches!(app.updates_rt.updater.status(), Status::Failed(_)) {
            assert!(std::time::Instant::now() < deadline, "the check never ended: {:?}", app.updates_rt.updater.status());
            super::tick(&mut app, &ctx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let status = app.updates_rt.updater.status();
        assert!(matches!(status, Status::Failed(why) if why.contains("where it was installed")), "{status:?}");
        assert!(!app.updates_rt.updater.prompt_open(), "no update offered");
    }

    /// The first start after an update reports what it came to without a menu click: the check at
    /// start reads the record, the result dialog opens on the dialog host by itself, and Esc closes
    /// it and clears the status.
    #[test]
    fn the_last_update_opens_the_result_window_until_it_is_closed() {
        let version = env!("CARGO_PKG_VERSION");
        // The files craft-update writes for an installed update and for a failed one.
        let cases: [(&str, &str, fn(&Status) -> bool); 2] = [
            ("data/self-update-done.txt", version, |s| matches!(s, Status::Updated(v) if v == env!("CARGO_PKG_VERSION"))),
            ("data/logs/self-update-error.txt", "disk full", |s| matches!(s, Status::InstallFailed(why) if why == "disk full")),
        ];
        for (n, (file, text, expected)) in cases.into_iter().enumerate() {
            let root = std::env::temp_dir().join(format!("wordcraft-last-update-{n}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let record = root.join(file);
            std::fs::create_dir_all(record.parent().unwrap()).unwrap();
            std::fs::write(&record, text).unwrap();
            let mut app = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
            app.updates_rt.updater = craft::update::updater::Updater::new(&crate::UPDATE_APP, version)
                .with_source(std::sync::Arc::new(|| Ok(None)))
                .with_paths(craft::update::Paths::under(&root))
                .with_pins_path(root.join("no-pins.toml"));
            app.set_startup_update_check(true);
            // The dialog host and its Escape need the framework runtime, installed before the first frame.
            let ctx = egui::Context::default();
            craft::ui::shell::embed::install(&ctx, crate::test_harness::install_spec(), &crate::ui_fonts(crate::i18n::Lang::EN)).unwrap();
            ctx.run_ui(egui::RawInput::default(), |_| {}).drop_without_applying_deltas();
            let frame = |app: &mut crate::WordApp, events: Vec<egui::Event>| {
                let time = ctx.input(|i| i.time) + 0.05;
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440.0, 900.0));
                let input = egui::RawInput { events, focused: true, time: Some(time), screen_rect: Some(screen), ..Default::default() };
                craft::ui::shell::embed::before_input(&ctx, |out| app.frame_input(out));
                let mut out = ctx.run_ui(input, |ui| {
                    super::tick(app, ui.ctx());
                    super::run(app);
                    app.dialog_host.run(ui);
                });
                out.textures_delta.clear();
            };
            frame(&mut app, Vec::new());
            let status = app.updates_rt.updater.status();
            assert!(expected(status), "{file}: {status:?}");
            assert!(app.dialog_host.is_open::<UpdateCheckDialog>(), "{file}: the result dialog opens by itself");
            assert!(!record.exists(), "{file}: the record is read once");
            frame(&mut app, Vec::new());
            assert!(app.dialog_host.is_open::<UpdateCheckDialog>(), "{file}: the dialog stays open");
            let escape =
                egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
            frame(&mut app, vec![escape]);
            // The pass after the answer reads it.
            frame(&mut app, Vec::new());
            assert!(!app.dialog_host.is_open::<UpdateCheckDialog>(), "{file}: Esc closes the dialog");
            assert_eq!(app.updates_rt.updater.status(), &Status::Idle, "{file}: closing clears the status");
            frame(&mut app, Vec::new());
            assert!(!app.dialog_host.is_open::<UpdateCheckDialog>(), "{file}: the dialog stays closed");
            let _ = std::fs::remove_dir_all(&root);
        }
    }
}

/// The Nightly channel's rule: the Launcher owns its updates, so a check never reaches the network
/// and says why.
#[cfg(all(test, not(target_arch = "wasm32")))]
mod launcher_updates {
    #[test]
    fn a_nightly_check_never_reaches_the_network_and_names_the_launcher() {
        let error = super::launcher_check()().unwrap_err();
        assert!(error.to_string().contains("ArtCraft Launcher"), "{error}");
    }
}
