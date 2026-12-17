//! The "Clean Unused Styles" preview: tick what to delete, untick what to keep. OK runs the
//! confirmed command; scripts and agents skip this dialog by passing `confirmed` themselves.

use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Props, Show, ShowContainer};
use craft::ui::dialog::DialogId;
use craft::ui::display::Text;
use craft::ui::layout_components::Stack;
use craft::ui::patterns::form_dialogs::FormCx;
use craft::ui::runtime::env::Label;
use egui::Ui;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::host::{Asks, WordForm, open_form};
use crate::WordApp;

const KEY: &str = "cleanUnusedStyles";

/// One deletable style. `checked` means "delete it".
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct StyleChoice {
    pub id: String,
    pub name: String,
    pub checked: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct CleanStylesForm {
    pub candidates: Vec<StyleChoice>,
}

impl WordForm for CleanStylesForm {
    fn key(&self) -> &'static str {
        KEY
    }

    fn title(&self) -> Label {
        Label::from(tl!("Clean Unused Styles"))
    }

    fn ok_label(&self) -> Option<Label> {
        Some(Label::from(tl!("Clean")))
    }

    fn body(&mut self, ui: &mut Ui, _cx: &mut FormCx<'_, '_>, _asks: &mut Vec<Asks>) -> bool {
        Stack::new().fill_width().show(ui, |ui, _| {
            Text::new(tl!("Uncheck styles you want to keep; checked styles will be deleted.").to_owned()).show(ui);
            for choice in &mut self.candidates {
                Checkbox::new(Bind::bound(&mut choice.checked)).label(Label::from(choice.name.clone())).show(ui);
            }
            let count = self.candidates.iter().filter(|c| c.checked).count().to_string();
            Text::new(crate::i18n::fmt(tl!("{count} styles will be deleted."), &[("count", &count)])).show(ui);
        });
        true
    }

    fn commands(&self) -> Vec<(String, Value)> {
        let keep: Vec<Value> = self.candidates.iter().filter(|c| !c.checked).map(|c| json!(c.id)).collect();
        let delete: Vec<Value> = self.candidates.iter().filter(|c| c.checked).map(|c| json!(c.id)).collect();
        vec![("tools.cleanUnusedStyles".to_owned(), json!({"confirmed": true, "keep": keep, "delete": delete}))]
    }
}

/// Opens the preview by asking the engine for the same candidate list the confirmed command uses.
pub(crate) fn open(app: &mut WordApp, _name: &str, _params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    // Surface a preview failure instead of silently opening nothing: the dialog host otherwise
    // reports `pending` as success even though no dialog opened (#10128 review).
    let preview = match app.session.run("tools.previewUnusedStyles", &json!({})) {
        Ok(v) => v,
        Err(error) => {
            app.status(error.to_string());
            return None;
        }
    };
    let candidates = preview
        .get("candidates")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|st| {
                    Some(StyleChoice {
                        id: st.get("id")?.as_str()?.to_owned(),
                        name: st.get("name")?.as_str()?.to_owned(),
                        checked: true,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(open_form(app, parent, CleanStylesForm { candidates }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmation_carries_the_reviewed_deletion_ids() {
        let form = CleanStylesForm {
            candidates: vec![
                StyleChoice { id: "GhostA".into(), name: "Ghost A".into(), checked: true },
                StyleChoice { id: "GhostB".into(), name: "Ghost B".into(), checked: false },
            ],
        };
        let commands = form.commands();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].1["delete"], json!(["GhostA"]));
        assert_eq!(commands[0].1["keep"], json!(["GhostB"]));
    }
}
