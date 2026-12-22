//! File › Options › Models: the AI model programs beside WordCraft use, and the checker program Review › AI Grammar
//! Checker starts. WordCraft connects to no model itself: it hands the address and the model's name to the connected
//! checker ([`handed_over`]). Only the person changes these settings, since the address says where the document's
//! text goes and the program runs on their computer: no command writes them, and a change made in a pass that plays
//! an automation client's input is dropped with a notice.

use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Gap, Politeness, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::runtime::env::Label;
use craft::ui::runtime::windows::WindowHost;
use craft::ui::text::TextField;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::dialogs::host::labelled;
use crate::{WordApp, i18n};

/// Saved as the `models` section.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Models {
    /// The model server's HTTP address, as typed; empty until the person enters one.
    pub address: String,
    /// The model to use there; empty leaves the choice to the checker.
    pub default_model: String,
    /// The program AI Grammar Checker starts when no checker is connected; empty until the person picks one.
    pub checker_program: String,
    /// A text file of the person's own rules for the checker, by path; empty for the checker's own.
    pub instructions: String,
}

/// A file picked for these settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ModelFile {
    Program,
    Instructions,
}

/// The last part of `path`, or `None` for an empty one.
fn file_name(path: &str) -> Option<String> {
    std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned())
}

impl Models {
    /// The checker program's file name, if one is chosen.
    pub(crate) fn program_name(&self) -> Option<String> {
        file_name(&self.checker_program)
    }
}

/// Whether this pass carries an automation client's input. Without a window yet, nobody has clicked.
pub(crate) fn injected(app: &WordApp) -> bool {
    app.ctx.as_ref().is_some_and(|ctx| WindowHost::of(ctx).injected_pass())
}

/// `answer`, a `review.checker` result, with the person's model settings for the checker.
pub(crate) fn handed_over(models: &Models, mut answer: Value) -> Value {
    answer["model"] = json!({"address": models.address, "name": models.default_model, "instructions": models.instructions});
    answer
}

/// A chosen file's name with its Choose and Clear buttons; whether Choose was pressed.
fn file_row(ui: &mut egui::Ui, id: &str, label: String, choose: &'static str, clear: &'static str, path: &mut String) -> bool {
    let mut chosen = false;
    Row::new().id_salt(id).show(ui, |ui, _| {
        Text::new(label.clone()).show(ui);
        chosen = Button::new(choose).show(ui).clicked();
        if Button::new(clear).enabled(!path.is_empty()).show(ui).clicked() {
            path.clear();
        }
    });
    chosen
}

/// The Models page; whether a setting changed.
pub(crate) fn page(app: &mut WordApp, ui: &mut egui::Ui) -> bool {
    let refused_id = egui::Id::unique("wordcraft-models-page-refused");
    let injected = WindowHost::of(ui.ctx()).injected_pass();
    let mut next = app.ui.models.clone();
    let mut choose = None;
    Stack::new().gap(Gap::Section).show(ui, |ui, _| {
        if ui.ctx().data(|d| d.get_temp::<bool>(refused_id)).unwrap_or(false) {
            Notice::new(Tone::Bad, Label::from(tl!("Only you can change these settings: a click or key an automation client sends doesn't count.")))
                .layout(NoticeLayout::Inline)
                .announce(Politeness::Assertive)
                .show(ui);
        }
        Text::new(tl!("The AI model your checker uses. WordCraft gives these to the checker and doesn't connect to the model itself."))
            .shade(Shade::Muted)
            .show(ui);
        labelled(ui, tl!("Model address:"), |label, ui| {
            let field = TextField::new(label, Bind::given(next.address.clone())).limit(None).placeholder("http://localhost:11434/v1").show(ui);
            if let Some(typed) = field.events.committed() {
                next.address = typed.trim().to_string();
            }
        });
        labelled(ui, tl!("Default model:"), |label, ui| {
            let field = TextField::new(label, Bind::given(next.default_model.clone())).limit(None).placeholder(tl!("The server's first model")).show(ui);
            if let Some(typed) = field.events.committed() {
                next.default_model = typed.trim().to_string();
            }
        });
        let program = next.program_name().unwrap_or_else(|| tl!("none chosen").to_string());
        let label = i18n::fmt(tl!("Checker program: {program}"), &[("program", &program)]);
        if file_row(ui, "checker", label, tl!("Choose Program…"), tl!("Clear Program"), &mut next.checker_program) {
            choose = Some(ModelFile::Program);
        }
        Text::new(tl!("Review › AI Grammar Checker starts this program when it isn't running.")).shade(Shade::Muted).show(ui);
        let file = file_name(&next.instructions).unwrap_or_else(|| tl!("standard (spelling and grammar only)").to_string());
        let label = i18n::fmt(tl!("Instructions: {file}"), &[("file", &file)]);
        if file_row(ui, "instructions", label, tl!("Choose Instructions…"), tl!("Clear Instructions"), &mut next.instructions) {
            choose = Some(ModelFile::Instructions);
        }
        Text::new(tl!("The standard instructions only check spelling and grammar. For more, such as style, wording or line edits, choose a Markdown or text file with your own instructions.")).shade(Shade::Muted).show(ui);
    });
    if choose.is_none() && next == app.ui.models {
        return false;
    }
    ui.ctx().data_mut(|d| d.insert_temp(refused_id, injected));
    if injected {
        return false;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(file) = choose {
        app.pick_model_file(file);
    }
    let changed = next != app.ui.models;
    app.ui.models = next;
    changed
}
