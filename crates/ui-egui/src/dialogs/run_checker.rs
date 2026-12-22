//! Review › AI Grammar Checker without a connected checker: starts the checker program the person chose, or shows how to
//! set one up, and leaves the job as soon as a checker connects. The steps WordCraft can see for itself are marked
//! done while the dialog is open. Only the person chooses or starts the program: a click or key an automation client
//! sent does neither, and no command takes a program's path.

use craft::ui::buttons::Button;
use craft::ui::contract::{Gap, Show as _, ShowContainer as _};
use craft::ui::dialog::{Dialog, DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::display::Text;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::runtime::env::Label;
use craft::ui::sections::{DialogRole, FooterButton};

use egui::{Context, Ui};
use serde_json::{Value, json};

use super::host::{DialogHooks, Settle, open_with};
#[cfg(not(target_arch = "wasm32"))]
use crate::models::ModelFile;
use crate::models::injected;
use crate::{WordApp, i18n};

const KEY: &str = "runChecker";

/// A button pressed in the dialog, done in `settle`.
#[derive(Clone, Copy, PartialEq)]
enum Pressed {
    Choose,
    Start,
    Options,
}

pub(crate) struct RunCheckerDialog {
    /// What to check once a checker connects; `None` when the dialog only sets the program.
    scope: Option<Value>,
    /// Programs on this computer can connect to the window.
    open_to_programs: bool,
    /// The connected checker's name.
    checker: Option<String>,
    /// The model's address in File › Options › Models; empty until the person enters one.
    address: String,
    /// The chosen program's file name.
    program: Option<String>,
    /// Whether the program was started, or why it wasn't.
    started: Option<Result<(), String>>,
    pressed: Option<Pressed>,
}

/// Opens the dialog for `review.runChecker` with `params`; without a `scope` it only sets the program.
pub(super) fn open(app: &mut WordApp, _name: &str, params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    let scope = params.get("scope").filter(|scope| scope.is_string()).cloned();
    let dialog =
        RunCheckerDialog { scope, open_to_programs: false, checker: None, address: String::new(), program: None, started: None, pressed: None };
    let id = open_with(app, parent, dialog, DialogHooks { prepare: Some(prepare), settle });
    prepare(app, id);
    Some(id)
}

/// The AI Grammar Checker button: leaves the job for the connected checker, or opens the dialog, starting the chosen program.
pub(crate) fn run(app: &mut WordApp, params: Value) -> Result<Value, String> {
    if app.session.connected_checker().is_some() {
        return send(app, params);
    }
    let scope = params.get("scope").cloned().unwrap_or_else(|| json!("chapter"));
    if open(app, KEY, &json!({"scope": scope}), None).is_some() && app.ui.models.program().is_some() {
        start(app);
    }
    Ok(json!({"pending": KEY}))
}

/// Runs `review.runChecker` and says in the status bar which checker has the job, as its own window may be behind.
fn send(app: &mut WordApp, params: Value) -> Result<Value, String> {
    let sent = app.execute("review.runChecker", params)?;
    if let Some(name) = sent["sentTo"].as_str() {
        app.status(i18n::fmt(tl!("Sent to {name}"), &[("name", name)]));
    }
    Ok(sent)
}

/// Keeps the file the person picked. A program is started at once when the dialog waits for a check.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn picked(app: &mut WordApp, file: ModelFile, path: String) -> Result<Value, String> {
    if injected(app) {
        return Err(tl!("Only you can choose this file.").to_string());
    }
    if file == ModelFile::Skill {
        // A skill just added is the one wanted next.
        if !app.ui.models.skills.contains(&path) {
            app.ui.models.skills.push(path.clone());
        }
        app.ui.models.skill = path;
        return Ok(json!({"picked": true}));
    }
    app.ui.models.checker_program = path;
    if app.dialog_host.get_mut_by_id::<RunCheckerDialog>(dialog_id(KEY)).is_some_and(|d| d.scope.is_some()) {
        start(app);
    }
    Ok(json!({"picked": true}))
}

/// Starts the chosen program and records how that went in the open dialog.
fn start(app: &mut WordApp) {
    if injected(app) {
        return;
    }
    let Some(program) = app.ui.models.program() else { return };
    let started = launch(&program);
    if let Err(e) = &started {
        log::warn!("couldn't start the checker program: {e}");
    }
    if let Some(dialog) = app.dialog_host.get_mut_by_id::<RunCheckerDialog>(dialog_id(KEY)) {
        dialog.started = Some(started);
    }
}

/// Starts the program at `path` itself, with no arguments and no shell.
#[cfg(not(target_arch = "wasm32"))]
fn launch(path: &str) -> Result<(), String> {
    let path = std::path::Path::new(path);
    // Windows runs these through cmd.exe, which shipped code doesn't start (RFC-0102).
    if cfg!(windows) && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("bat") || e.eq_ignore_ascii_case("cmd")) {
        return Err(tl!("Batch files can't be used. Choose a program.").to_string());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let runs = |m: std::fs::Metadata| m.is_dir() || m.permissions().mode() & 0o111 != 0;
        if std::fs::metadata(path).is_ok_and(|m| !runs(m)) {
            return Err(tl!("This file isn't allowed to run as a program. Allow it in the file's properties, then try again.").to_string());
        }
    }
    craft::update::process::launch_binary(path, &[])
}

#[cfg(target_arch = "wasm32")]
fn launch(_path: &str) -> Result<(), String> {
    Err(tl!("The browser can't start programs.").to_string())
}

fn prepare(app: &mut WordApp, id: DialogId) {
    #[cfg(not(target_arch = "wasm32"))]
    let open = app.agents.as_ref().is_some_and(|agents| agents.accepts_programs());
    #[cfg(target_arch = "wasm32")]
    let open = false;
    let checker = app.session.connected_checker().map(str::to_string);
    let (address, program) = (app.ui.models.address.clone(), app.ui.models.program_name());
    if let Some(dialog) = app.dialog_host.get_mut_by_id::<RunCheckerDialog>(id) {
        dialog.open_to_programs = open || checker.is_some();
        dialog.checker = checker;
        dialog.program = program;
        dialog.address = address;
    }
}

fn settle(app: &mut WordApp, ctx: &Context, id: DialogId) -> Settle {
    if app.dialog_host.take_by_id::<RunCheckerDialog>(id).is_some() {
        return Settle::Done;
    }
    let Some(dialog) = app.dialog_host.get_mut_by_id::<RunCheckerDialog>(id) else { return Settle::Done };
    let (pressed, scope) = (dialog.pressed.take(), dialog.scope.clone());
    if let Some(scope) = scope
        && app.session.connected_checker().is_some()
    {
        app.dialog_host.cancel_by_id(ctx, id);
        let _ = app.dialog_host.take_by_id::<RunCheckerDialog>(id);
        let _ = send(app, json!({"scope": scope}));
        return Settle::Done;
    }
    match pressed {
        #[cfg(not(target_arch = "wasm32"))]
        Some(Pressed::Choose) if !injected(app) => app.pick_model_file(ModelFile::Program),
        Some(Pressed::Start) => start(app),
        Some(Pressed::Options) => {
            app.dialog_host.cancel_by_id(ctx, id);
            let _ = app.dialog_host.take_by_id::<RunCheckerDialog>(id);
            let _ = app.run("ui.backstage", json!({"value": true, "page": "options", "pane": "models"}));
            return Settle::Done;
        }
        _ => {}
    }
    // A checker connects, or stops answering, without any input to this window.
    ctx.request_repaint_after(std::time::Duration::from_secs(1));
    Settle::Keep
}

impl RunCheckerDialog {
    /// What is happening now.
    fn state(&self) -> String {
        match (&self.checker, &self.started, &self.program) {
            (Some(name), ..) => i18n::fmt(tl!("{name} is connected."), &[("name", name)]),
            (None, Some(Err(e)), _) => i18n::fmt(tl!("The checker program didn't start: {error}"), &[("error", e)]),
            (None, Some(Ok(())), Some(program)) => {
                i18n::fmt(tl!("Started {program}. The check begins as soon as it connects."), &[("program", program)])
            }
            _ if self.scope.is_some() => tl!("The check begins as soon as a checker connects.").to_string(),
            _ => tl!("No checker is connected.").to_string(),
        }
    }
}

impl StackDialog for RunCheckerDialog {
    type Result = ();

    fn id(&self) -> DialogId {
        dialog_id(KEY)
    }

    fn key(&self) -> Option<&str> {
        Some(KEY)
    }

    fn show(&mut self, ui: &mut Ui, _stack: &DialogStack) -> Option<DialogResult<()>> {
        let step = |n: usize, text: &str, done: bool| {
            let n = n.to_string();
            if done { i18n::fmt(tl!("{n}. Done: {step}"), &[("n", &n), ("step", text)]) } else { format!("{n}. {text}") }
        };
        let steps = [
            step(
                1,
                tl!("In File › Options › Models, enter your AI model's HTTP address, such as http://localhost:11434/v1."),
                !self.address.is_empty(),
            ),
            step(2, tl!("In File › Options › Agents, turn on “Let AI agents use this window”, so the checker can connect."), self.open_to_programs),
            step(3, tl!("Choose your checker program. From then on, AI Grammar Checker starts it."), self.program.is_some()),
            step(4, tl!("Start your AI model's server. The checker connects once it can reach the model."), self.checker.is_some()),
        ];
        let state = self.state();
        let (program, pressed) = (&self.program, &mut self.pressed);
        let shown = Dialog::new(tl!("Connect a Checker").to_string())
            .buttons([FooterButton::new(tl!("Close").to_string(), DialogRole::Cancel)])
            .show(ui, |ui, _| {
                Stack::new().gap(Gap::Section).show(ui, |ui, _| {
                    Text::new(Label::from(
                        tl!("A checker is a program you run beside WordCraft. It reads this document and asks your AI model for mistakes. To set it up:")
                            .to_string(),
                    ))
                    .show(ui);
                    for text in &steps {
                        Text::new(Label::from(text.clone())).show(ui);
                    }
                    if let Some(program) = program {
                        Text::new(Label::from(i18n::fmt(tl!("Checker program: {program}"), &[("program", program)]))).show(ui);
                    }
                    Row::new().show(ui, |ui, _| {
                        if Button::new(tl!("Choose Checker Program…").to_string()).show(ui).clicked() {
                            *pressed = Some(Pressed::Choose);
                        }
                        if Button::new(tl!("Model Options…").to_string()).show(ui).clicked() {
                            *pressed = Some(Pressed::Options);
                        }
                        if program.is_some() && Button::new(tl!("Start Checker").to_string()).show(ui).clicked() {
                            *pressed = Some(Pressed::Start);
                        }
                    });
                    Text::new(Label::from(state.clone())).show(ui);
                });
            });
        shown.output.closed.map(|_| DialogResult::Cancel)
    }
}
