//! Set As Default's questions (#4237): which formatting new documents start from. Each is a form that ends in
//! one command (`format.setDefault`, `design.setDefault`, `defaults.reset`...), so an agent gets the same
//! result without the dialog, and a refused save keeps the question open with the reason.

use craft::ui::choice::{Radio, RadioGroup};
use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft::ui::dialog::DialogId;
use craft::ui::display::Text;
use craft::ui::layout_components::Stack;
use craft::ui::patterns::form_dialogs::FormCx;
use craft::ui::runtime::env::Label;
use egui::Ui;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::host::{Asks, WordForm, captioned, open_form};
use crate::WordApp;

/// Set As Default's question from a dialog's button: this document only, or all documents based on the Normal
/// template. OK runs `format.setDefault` with `params` and the chosen `scope`; the command is fixed, so an agent
/// editing the open question can't make the user's OK run something else.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct SetDefaultForm {
    /// Its parameters but the scope (serialised, so an agent setting `all` keeps them).
    pub params: Value,
    /// All documents based on the Normal template (else this document only).
    pub all: bool,
}

impl SetDefaultForm {
    /// The question for `format.setDefault`; the answer starts at this document only, as Word's does.
    pub(crate) fn new(params: Value) -> Self {
        SetDefaultForm { params, all: false }
    }
}

/// Opens the question over `parent`, the dialog whose Set As Default button asked: Cancel leaves that dialog as it was.
pub(crate) fn ask(app: &mut WordApp, parent: DialogId, form: SetDefaultForm) -> DialogId {
    open_form(app, Some(parent), form)
}

impl WordForm for SetDefaultForm {
    fn key(&self) -> &'static str {
        "setDefault"
    }

    fn title(&self) -> Label {
        Label::from(tl!("Set As Default").to_string())
    }

    fn body(&mut self, ui: &mut Ui, _cx: &mut FormCx<'_, '_>, _asks: &mut Vec<Asks>) -> bool {
        Stack::new().show(ui, |ui, _| {
            let all = &mut self.all;
            captioned(ui, Label::from(tl!("Use this formatting as the default for:").to_string()), |name, ui| {
                RadioGroup::new(name, Bind::bound(&mut *all)).show(ui, |ui, _| {
                    Radio::new(false).label(Label::from(tl!("This document only?").to_string())).show(ui);
                    Radio::new(true).label(Label::from(tl!("All documents based on the Normal template?").to_string())).show(ui);
                });
            });
        });
        true
    }

    fn commands(&self) -> Vec<(String, Value)> {
        let mut params = self.params.clone();
        if let Some(o) = params.as_object_mut() {
            o.insert("scope".into(), json!(if self.all { "new" } else { "document" }));
        }
        vec![("format.setDefault".into(), params)]
    }
}

/// Design › Set as Default: asks before saving the document's style set, theme and paragraph spacing for new
/// documents.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct DesignDefaultForm {}

impl WordForm for DesignDefaultForm {
    fn key(&self) -> &'static str {
        "designSetDefault"
    }

    fn title(&self) -> Label {
        Label::from(tl!("Set as Default").to_string())
    }

    fn body(&mut self, ui: &mut Ui, _cx: &mut FormCx<'_, '_>, _asks: &mut Vec<Asks>) -> bool {
        Text::new(Label::from(tl!("Use the current style set and theme for all new documents?").to_string())).show(ui);
        true
    }

    fn commands(&self) -> Vec<(String, Value)> {
        vec![("design.setDefault".to_string(), json!({"scope": "new"}))]
    }
}

/// Layout › Margins saves the current section's page setup, including custom margins.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct LayoutDefaultForm {}

impl WordForm for LayoutDefaultForm {
    fn key(&self) -> &'static str {
        "layoutSetDefault"
    }

    fn title(&self) -> Label {
        Label::from(tl!("Set As Default (Page Setup)").to_string())
    }

    fn body(&mut self, ui: &mut Ui, _cx: &mut FormCx<'_, '_>, _asks: &mut Vec<Asks>) -> bool {
        Text::new(Label::from(
            tl!("Use this section’s page setup for new blank documents and imported text and Markdown files? This saves margins, gutter, paper size, orientation, vertical alignment, header and footer distances, and the settings for mirrored margins, first pages and odd and even pages.")
                .to_string(),
        ))
        .show(ui);
        true
    }

    fn commands(&self) -> Vec<(String, Value)> {
        vec![("layout.setDefault".into(), json!({"scope": "new"}))]
    }
}

/// File › Options › Advanced › Reset: deletes the Normal template once the user confirms.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct ResetDefaultsForm {}

impl WordForm for ResetDefaultsForm {
    fn key(&self) -> &'static str {
        "resetDefaults"
    }

    fn title(&self) -> Label {
        Label::from(tl!("Reset Default Formatting").to_string())
    }

    fn ok_label(&self) -> Option<Label> {
        Some(Label::from(tl!("Reset").to_string()))
    }

    fn body(&mut self, ui: &mut Ui, _cx: &mut FormCx<'_, '_>, _asks: &mut Vec<Asks>) -> bool {
        Text::new(Label::from(
            tl!("New documents will use WordCraft's built-in formatting. Your saved defaults can't be recovered. Reset?").to_string(),
        ))
        .show(ui);
        true
    }

    fn commands(&self) -> Vec<(String, Value)> {
        vec![("defaults.reset".to_string(), json!({}))]
    }
}

/// Opens the standalone questions by name. Font opens its own `setDefault` question.
pub(super) fn open(app: &mut WordApp, name: &str, _params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    match name {
        "designSetDefault" => Some(open_form(app, parent, DesignDefaultForm::default())),
        "layoutSetDefault" => Some(open_form(app, parent, LayoutDefaultForm::default())),
        "resetDefaults" => Some(open_form(app, parent, ResetDefaultsForm::default())),
        _ => None,
    }
}
