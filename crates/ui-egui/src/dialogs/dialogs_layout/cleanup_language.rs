use craft::ui::contract::{Bind, Show as _};
use craft::ui::patterns::form_dialogs::{FormButtons, FormCx};
use craft::ui::runtime::env::Label;
use craft::ui::text::TextField;
use egui::Ui;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::WordApp;
use crate::dialogs::host::{Asks, Filed, WordForm, labelled};

fn valid_tag(tag: &str) -> bool {
    tag.split('-').all(|part| (1..=8).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// Whole-document replacement of stray proofing-language tags.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CleanupLanguageForm {
    keep: String,
    allowed: String,
}

impl CleanupLanguageForm {
    pub fn new() -> Self {
        Self { keep: "en-US".into(), allowed: "en-US".into() }
    }
}

impl WordForm for CleanupLanguageForm {
    fn key(&self) -> &'static str {
        "cleanupLanguages"
    }
    fn title(&self) -> Label {
        tl!("Clean Up Proofing Languages").into()
    }
    fn buttons(&self) -> FormButtons {
        FormButtons::OkCancel
    }
    fn body(&mut self, ui: &mut Ui, _cx: &mut FormCx<'_, '_>, _asks: &mut Vec<Asks>) -> bool {
        labelled(ui, tl!("Replacement language tag"), |name, ui| TextField::new(name, Bind::bound(&mut self.keep)).show(ui));
        labelled(ui, tl!("Allowed language tags, separated by commas"), |name, ui| TextField::new(name, Bind::bound(&mut self.allowed)).show(ui));
        ui.label(tl!("Tags outside the allowed list will be changed throughout this document."));
        true
    }
    fn check(&self, _app: &WordApp) -> Result<(), Label> {
        if !valid_tag(&self.keep) {
            return Err(tl!("Enter a valid replacement language tag.").into());
        }
        let mut tags = self.allowed.split(',').map(str::trim).filter(|s| !s.is_empty());
        if tags.any(|tag| !valid_tag(tag)) {
            return Err(tl!("Every allowed language must be a valid tag.").into());
        }
        Ok(())
    }
    fn commands(&self) -> Vec<(String, Value)> {
        let allowed: Vec<&str> = self.allowed.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
        vec![("review.cleanupLanguages".into(), json!({"keep": self.keep, "allowed": allowed}))]
    }
    fn applied(&mut self, app: &mut WordApp, filed: Filed, outcome: Result<&[Value], &str>) {
        if filed != Filed::Ok {
            return;
        }
        match outcome {
            Ok(values) => {
                if let Some(result) = values.first() {
                    let count = result["changedRuns"].as_u64().unwrap_or(0);
                    let names = result["replacedLanguages"]
                        .as_array()
                        .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
                        .unwrap_or_default();
                    let names = if names.is_empty() { tl!("None").to_string() } else { names };
                    app.status(crate::i18n::fmt(
                        tl!("Changed {count} text runs. Replaced languages: {languages}"),
                        &[("count", &count.to_string()), ("languages", &names)],
                    ));
                }
            }
            Err(error) => app.status(error.to_owned()),
        }
    }
}
