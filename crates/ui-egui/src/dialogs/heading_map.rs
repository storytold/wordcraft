//! The "Apply Heading Styles" preview: choose what each paragraph style becomes. OK runs the
//! confirmed command with the edited map; scripts and agents pass `map` and skip the dialog.

use std::collections::{BTreeMap, BTreeSet};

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
    /// Text shown in the row and in the selector's accessibility label. It adds the style id for
    /// shared names and again if two formatted labels would still collide, so sighted, keyboard
    /// and screen-reader users can all identify the style that will be submitted (#10126 review).
    pub label: String,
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
    /// Only heading levels whose style exists and is unlocked in this document. The engine keeps
    /// validation for scripts and for styles changed after preview (#10126 round-11 review).
    pub available_targets: Vec<String>,
    /// Normal supplies an outline level, so `body` would not actually remove the heading role.
    pub body_blocked: bool,
}

/// Build the picker choices from the levels preview proved usable. The engine still rejects an
/// unavailable level submitted by a script or after the document changed.
fn target_choices(levels: &[u8]) -> Vec<String> {
    let mut targets = vec!["keep".to_owned(), "body".to_owned()];
    targets.extend(levels.iter().filter(|level| (1..=9).contains(*level)).map(|level| format!("h{level}")));
    targets
}

fn fallback_targets() -> Vec<String> {
    TARGETS.iter().map(|target| (*target).to_owned()).collect()
}

fn target_label(target: &str) -> String {
    match target {
        "keep" => tl!("Keep as is").to_owned(),
        "body" => tl!("Body text").to_owned(),
        other if other.starts_with('h') && other.len() == 2 => {
            let level = (other.as_bytes()[1] - b'0').to_string();
            crate::i18n::fmt(tl!("Heading {n}"), &[("n", &level)])
        }
        _ => target.to_owned(),
    }
}

/// One label feeds both the visible row and the selector's accessibility label, so the two can
/// never disagree about which style id a duplicated display name refers to.
fn row_display_label(name: &str, id: &str, shared_name: bool) -> String {
    if shared_name {
        format!("{name} ({id})")
    } else {
        name.to_owned()
    }
}

/// Fill the shared visible/accessibility label for every row. Kept separate from `open` so the
/// duplicate-name counting itself can be regression-tested without constructing a whole app.
fn fill_row_labels(rows: &mut [StyleMapRow]) {
    let mut name_counts: BTreeMap<String, usize> = BTreeMap::new();
    for row in rows.iter() {
        *name_counts.entry(row.name.clone()).or_default() += 1;
    }
    for row in rows.iter_mut() {
        let shared = name_counts.get(&row.name).copied().unwrap_or(0) > 1;
        row.label = row_display_label(&row.name, &row.id, shared);
    }
    // `Report` + id `A` formats as `Report (A)`, which can collide with a third style whose
    // actual name is `Report (A)`. Break post-format collisions with the stable id; the visible
    // row and the selector label stay identical and both identify the same style (#10126 review).
    let mut label_counts: BTreeMap<String, usize> = BTreeMap::new();
    for row in rows.iter() {
        *label_counts.entry(row.label.clone()).or_default() += 1;
    }
    for row in rows.iter_mut() {
        if label_counts.get(&row.label).copied().unwrap_or(0) > 1 {
            row.label = format!("{} [{}]", row.label, row.id);
        }
    }
    // Ids are unique in a stylesheet, but keep a final uniqueness pass so a malformed sheet
    // cannot give two controls the same accessible name.
    let mut used: BTreeSet<String> = BTreeSet::new();
    for row in rows.iter_mut() {
        if !used.insert(row.label.clone()) {
            row.label = format!("{} [{}]", row.label, row.id);
            used.insert(row.label.clone());
        }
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
            if self.body_blocked {
                Text::new(tl!("Body text cannot remove the outline level because Normal supplies one.").to_owned()).show(ui);
            }
            if self.rows.is_empty() {
                Text::new(tl!("No paragraph styles found in this document.").to_owned()).show(ui);
            }
            let available = self.available_targets.clone();
            for row in &mut self.rows {
                Row::new().show(ui, |ui, _| {
                    Text::new(row.label.clone()).show(ui);
                    let used = if row.count == 1 {
                        tl!("Used in 1 place").to_owned()
                    } else {
                        crate::i18n::fmt(tl!("Used in {count} places"), &[("count", &row.count.to_string())])
                    };
                    Text::new(used).show(ui);
                    Text::new(tl!(&row.reason).to_owned()).show(ui);
                    let mut choices = available.clone();
                    if !choices.contains(&row.target) {
                        choices.push(row.target.clone());
                    }
                    let options: Vec<Entry<String>> = choices.iter().map(|t| Entry::new(t.clone(), target_label(t))).collect();
                    let _ = Select::new(Label::from(row.label.clone()), Bind::bound(&mut row.target), &options)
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
        } else if self.body_blocked && self.rows.iter().any(|r| r.target == "body") {
            Err(Label::from(tl!("Body text cannot remove the outline level because Normal supplies one.").to_owned()))
        } else {
            Ok(())
        }
    }
}

/// Opens the preview by asking the engine for its style suggestions.
pub(crate) fn open(app: &mut WordApp, _name: &str, _params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    let preview = app.session.run("tools.previewHeadingStyleMap", &json!({})).ok()?;
    let mut rows: Vec<StyleMapRow> = preview
        .get("styles")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|st| {
                    let suggested = st.get("suggested")?.as_str()?.to_owned();
                    Some(StyleMapRow {
                        id: st.get("id")?.as_str()?.to_owned(),
                        name: st.get("name")?.as_str()?.to_owned(),
                        label: String::new(),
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
    // `styles.modify` can assign the same display name to different style ids. Apply still uses
    // the ids, so both the row and its selector label must expose the id whenever a name is
    // shared (#10126 round-10 review).
    fill_row_labels(&mut rows);
    let available_targets = preview
        .get("availableHeadingLevels")
        .and_then(Value::as_array)
        .map(|levels| {
            let usable: Vec<u8> = levels
                .iter()
                .filter_map(Value::as_u64)
                .filter_map(|level| u8::try_from(level).ok())
                .filter(|level| (1..=9).contains(level))
                .collect();
            if usable.is_empty() { fallback_targets() } else { target_choices(&usable) }
        })
        .unwrap_or_else(fallback_targets);
    let body_blocked = preview.get("bodyBlocked").and_then(Value::as_bool).unwrap_or(false);
    Some(open_form(app, parent, HeadingMapForm { rows, available_targets, body_blocked }))
}

#[cfg(test)]
mod tests {
    use super::{StyleMapRow, fallback_targets, fill_row_labels, row_display_label, target_choices};

    #[test]
    fn duplicate_display_names_include_the_style_id_in_the_shared_label() {
        // The same string feeds the visible row and the selector's accessibility label; a shared
        // display name must expose both ids, while ordinary names stay unchanged (#10126 review).
        assert_eq!(row_display_label("Heading 2", "Heading2", false), "Heading 2");
        assert_eq!(row_display_label("Heading 2", "Heading2", true), "Heading 2 (Heading2)");
        assert_eq!(row_display_label("Heading 2", "CustomH2", true), "Heading 2 (CustomH2)");
    }

    #[test]
    fn duplicate_name_counting_labels_only_the_affected_rows() {
        // Two styles can share a display name while a third stays unique; only the first two
        // rows should gain their distinct ids (#10126 round-10 review).
        let mut rows = vec![
            StyleMapRow { id: "Heading2".into(), name: "Heading 2".into(), ..Default::default() },
            StyleMapRow { id: "CustomH2".into(), name: "Heading 2".into(), ..Default::default() },
            StyleMapRow { id: "Body".into(), name: "Body text".into(), ..Default::default() },
        ];
        fill_row_labels(&mut rows);
        assert_eq!(rows[0].label, "Heading 2 (Heading2)");
        assert_eq!(rows[1].label, "Heading 2 (CustomH2)");
        assert_eq!(rows[2].label, "Body text", "an unshared name must stay unchanged");
    }

    #[test]
    fn formatted_label_collisions_are_broken_with_the_style_id() {
        // A real style named `Report (A)` collides with style A's formatted label. Both the
        // visible row and the Select accessible name use the final unique label (#10126 review).
        let mut rows = vec![
            StyleMapRow { id: "A".into(), name: "Report".into(), ..Default::default() },
            StyleMapRow { id: "B".into(), name: "Report".into(), ..Default::default() },
            StyleMapRow { id: "C".into(), name: "Report (A)".into(), ..Default::default() },
        ];
        fill_row_labels(&mut rows);
        assert_eq!(rows[0].label, "Report (A) [A]");
        assert_eq!(rows[1].label, "Report (B)");
        assert_eq!(rows[2].label, "Report (A) [C]");
        assert_eq!(rows.iter().map(|r| r.label.as_str()).collect::<std::collections::BTreeSet<_>>().len(), 3);
    }

    #[test]
    fn picker_offers_only_levels_preview_said_are_usable() {
        assert_eq!(target_choices(&[2, 4, 9]), ["keep", "body", "h2", "h4", "h9"]);
        assert_eq!(target_choices(&[]), ["keep", "body"]);
        assert_eq!(fallback_targets().len(), 11, "the fallback keeps the old full picker");
    }
}
