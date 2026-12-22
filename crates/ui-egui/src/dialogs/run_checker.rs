//! Review › Run Checker without a connected checker: the steps to connect one, kept up to date while the dialog is
//! open. The steps WordCraft can see for itself are marked done, and Run Checker is enabled once a checker answers.

use craft::ui::contract::{Gap, Show as _, ShowContainer as _};
use craft::ui::dialog::{Dialog, DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::display::Text;
use craft::ui::layout_components::Stack;
use craft::ui::runtime::env::Label;
use craft::ui::sections::{DialogRole, FooterButton};
use egui::{Context, Ui};
use serde_json::{Value, json};

use super::host::{DialogHooks, Settle, open_with};
use crate::WordApp;

const KEY: &str = "runChecker";

pub(crate) struct RunCheckerDialog {
    /// What Run Checker was asked to check.
    params: Value,
    /// Programs on this computer can connect to the window.
    open_to_programs: bool,
    /// The connected checker's name.
    checker: Option<String>,
}

/// Opens the steps for `review.runChecker` with `params`.
pub(super) fn open(app: &mut WordApp, _name: &str, params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    let scope = params.get("scope").cloned().unwrap_or_else(|| json!("chapter"));
    let dialog = RunCheckerDialog { params: json!({"scope": scope}), open_to_programs: false, checker: None };
    let id = open_with(app, parent, dialog, DialogHooks { prepare: Some(prepare), settle });
    prepare(app, id);
    Some(id)
}

/// Runs `review.runChecker` and says in the status bar which checker has the job, as its own window may be behind.
pub(crate) fn send(app: &mut WordApp, params: Value) -> Result<Value, String> {
    let sent = app.execute("review.runChecker", params)?;
    if let Some(name) = sent["sentTo"].as_str() {
        app.status(crate::i18n::fmt(tl!("Sent to {name}"), &[("name", name)]));
    }
    Ok(sent)
}

fn prepare(app: &mut WordApp, id: DialogId) {
    let open = app.agents.as_ref().is_some_and(|agents| agents.accepts_programs());
    let checker = app.session.connected_checker().map(str::to_string);
    if let Some(dialog) = app.dialog_host.get_mut_by_id::<RunCheckerDialog>(id) {
        dialog.open_to_programs = open || checker.is_some();
        dialog.checker = checker;
    }
}

fn settle(app: &mut WordApp, ctx: &Context, id: DialogId) -> Settle {
    match app.dialog_host.take_by_id::<RunCheckerDialog>(id) {
        Some(DialogResult::Ok(params)) => {
            let _ = send(app, params);
            Settle::Done
        }
        Some(_) => Settle::Done,
        None => {
            // A checker connects, or stops answering, without any input to this window.
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
            Settle::Keep
        }
    }
}

impl StackDialog for RunCheckerDialog {
    type Result = Value;

    fn id(&self) -> DialogId {
        dialog_id(KEY)
    }

    fn key(&self) -> Option<&str> {
        Some(KEY)
    }

    fn confirm(&mut self, _ctx: &Context) -> Option<Value> {
        self.checker.is_some().then(|| self.params.clone())
    }

    fn show(&mut self, ui: &mut Ui, _stack: &DialogStack) -> Option<DialogResult<Value>> {
        let connected = self.checker.is_some();
        let step = |n: usize, text: &str, done: bool| {
            if done { crate::i18n::fmt(tl!("{n}. Done: {step}"), &[("n", &n.to_string()), ("step", text)]) } else { format!("{n}. {text}") }
        };
        let steps = [
            step(1, tl!("Start your AI model's server and note its HTTP address, such as http://localhost:11434/v1."), false),
            step(2, tl!("In File › Options › Agents, turn on “Let AI agents use this window”, so the checker can connect."), self.open_to_programs),
            step(3, tl!("Start your checker program, type the HTTP address in it and connect it to the model."), connected),
        ];
        let state = match &self.checker {
            Some(name) => crate::i18n::fmt(tl!("{name} is connected. Choose Run Checker."), &[("name", name)]),
            None => tl!("Waiting for a checker to connect…").to_string(),
        };
        let shown = Dialog::new(tl!("Connect a Checker").to_string())
            .buttons([
                FooterButton::new(tl!("Run Checker").to_string(), DialogRole::Accept).enabled(connected),
                FooterButton::new(tl!("Cancel").to_string(), DialogRole::Cancel),
            ])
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
                    Text::new(Label::from(state.clone())).show(ui);
                });
            });
        shown.output.result(|| self.params.clone())
    }
}
