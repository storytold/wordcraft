//! The "Apply Heading Styles" preview: choose what each paragraph style becomes. OK runs the
//! confirmed command with the edited map; scripts and agents pass `map` and skip the dialog.

use craft::ui::contract::{Bind, Entry, Props, Show, ShowContainer};
use craft::ui::dialog::DialogId;
use craft::ui::display::Text;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::patterns::form_dialogs::FormCx;
use craft::ui::pickers::Select;
use craft::ui::runtime::env::Label;
use egui::Ui;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::host::{Asks, WordForm, open_form};
use crate::WordApp;

const KEY: &str = "applyHeadingStyles";
const TARGETS: [&str; 11] = ["keep", "body", "h1", "h2", "h3", "h4", "h5", "h6", "h7", "h8", "h9"];

/// One paragraph style in the preview. `target` is the value the person picked.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct StyleMapRow {
    pub id: String,
    pub name: String,
    pub count: u64,
    pub suggested: String,
    pub reason: String,
    pub sample: String,
    pub target: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct HeadingMapForm {
    pub rows: Vec<StyleMapRow>,
}

fn target_label(target: &str) -> String {
    match target {
        "keep" => tl!("Keep as is").to_owned(),
        "body" => tl!("Body text").to_owned(),
        other if other.starts_with('h') && other.len() == 2 => {
            let key = format!("Heading {}", other.as_bytes()[1] - b'0');
            tl!(&key).to_owned()
        }
        _ => target.to_owned(),
    }
}

impl WordForm for HeadingMapForm {
    fn key(&self) -> &'static str {
        KEY
    }

    fn title(&self) -> Label {
        Label::from(tl!("Apply Heading Styles"))
    }

    fn ok_label(&self) -> Option<Label> {
        Some(Label::from(tl!("Apply")))
    }

    fn body(&mut self, ui: &mut Ui, _cx: &mut FormCx<'_, '_>, _asks: &mut Vec<Asks>) -> bool {
        Stack::new().fill_width().show(ui, |ui, _| {
            Text::new(tl!("Choose what each paragraph style becomes. Cover and title styles stay as they are unless you change them.").to_owned()).show(ui);
            if self.rows.is_empty() {
                Text::new(tl!("No paragraph styles found in this document.").to_owned()).show(ui);
            }
            for row in &mut self.rows {
                Row::new().show(ui, |ui, _| {
                    Text::new(row.name.clone()).show(ui);
                    let used = if row.count == 1 {
                        tl!("Used in 1 place").to_owned()
                    } else {
                        crate::i18n::fmt(tl!("Used in {count} places"), &[("count", &row.count.to_string())])
                    };
                    Text::new(used).show(ui);
                    Text::new(tl!(&row.reason).to_owned()).show(ui);
                    let options: Vec<Entry<String>> = TARGETS.iter().map(|t| Entry::new((*t).to_owned(), target_label(t))).collect();
                    let _ = Select::new(Label::from(row.name.clone()), Bind::bound(&mut row.target), &options)
                        .id_salt(format!("style-map-{}", row.id))
                        .show(ui);
                });
            }
            let changed = self.rows.iter().filter(|r| r.target != r.suggested).count().to_string();
            Text::new(crate::i18n::fmt(tl!("{count} styles changed from the suggestion."), &[("count", &changed)])).show(ui);
        });
        true
    }

    fn commands(&self) -> Vec<(String, Value)> {
        let map: Vec<Value> = self.rows.iter().map(|r| json!({"styleId": r.id, "target": r.target})).collect();
        vec![("tools.applyHeadingStyles".to_owned(), json!({"confirmed": true, "map": map}))]
    }

    fn check(&self, _app: &WordApp) -> Result<(), Label> {
        if self.rows.is_empty() {
            Err(Label::from(tl!("No paragraph styles found in this document.")))
        } else {
            Ok(())
        }
    }
}

/// Opens the preview by asking the engine for its style suggestions.
pub(crate) fn open(app: &mut WordApp, _name: &str, _params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    let preview = app.session.run("tools.previewHeadingStyleMap", &json!({})).ok()?;
    let rows = preview
        .get("styles")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|st| {
                    let suggested = st.get("suggested")?.as_str()?.to_owned();
                    Some(StyleMapRow {
                        id: st.get("id")?.as_str()?.to_owned(),
                        name: st.get("name")?.as_str()?.to_owned(),
                        count: st.get("count").and_then(Value::as_u64).unwrap_or(0),
                        suggested: suggested.clone(),
                        reason: st.get("reason").and_then(Value::as_str).unwrap_or_default().to_owned(),
                        sample: st.get("sample").and_then(Value::as_str).unwrap_or_default().to_owned(),
                        target: suggested,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(open_form(app, parent, HeadingMapForm { rows }))
}
