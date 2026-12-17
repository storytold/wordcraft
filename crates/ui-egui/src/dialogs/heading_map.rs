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
    /// Whether Apply can write Body text for this row. Engine computes it with the same
    /// protection and no-op checks as Apply; an older preview omitting it keeps Body available.
    #[serde(default = "default_true")]
    pub body_available: bool,
}

fn default_true() -> bool {
    true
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
    /// `(document id, revision)` the preview inspected. Apply rejects a submission if the
    /// document changed while the dialog was open, so no unreviewed style is changed by prefix
    /// inference (#10126 full-review finding 4898989721). Kept out of serialized dialog fields so
    /// the generic form setter cannot overwrite it with `null`; `check` refuses a stamp-less
    /// submission from this opener. Direct engine callers may still omit both expected fields
    /// (#10126 full-review finding 4901885776).
    #[serde(skip)]
    pub doc_stamp: Option<(u64, u64)>,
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

/// Body is omitted for a row only when the engine proved Apply would write locked Normal.
/// A preselected target is always kept so the selector still has a matching option.
fn choices_for_row(available: &[String], row: &StyleMapRow) -> Vec<String> {
    let mut choices: Vec<String> = available
        .iter()
        .filter(|target| row.body_available || target.as_str() != "body")
        .cloned()
        .collect();
    if !choices.contains(&row.target) {
        choices.push(row.target.clone());
    }
    choices
}

fn target_label(target: &str) -> String {
    match target {
        "keep" => tl!("Keep as is").to_owned(),
        "body" => tl!("Body text").to_owned(),
        other if other.starts_with('h')
            && other.len() == 2
            && matches!(other.as_bytes()[1], b'1'..=b'9') =>
        {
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
        if used.insert(row.label.clone()) {
            continue;
        }
        // The plain id suffix may itself belong to a real style name or an earlier suffix.
        // Retry deterministically until the label is genuinely unused (#10126 review).
        let base = format!("{} [{}]", row.label, row.id);
        let mut candidate = base.clone();
        let mut suffix = 2;
        while used.contains(&candidate) {
            candidate = format!("{base} [{suffix}]");
            suffix += 1;
        }
        row.label = candidate;
        used.insert(row.label.clone());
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
                Text::new(tl!("Body text cannot remove the outline level because the default paragraph style supplies one.").to_owned()).show(ui);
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
                    let mut choices = choices_for_row(&available, row);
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
        let mut params = json!({"confirmed": true, "map": map});
        if let Some((doc_id, rev)) = self.doc_stamp {
            params["expectedDocId"] = json!(doc_id);
            params["expectedRev"] = json!(rev);
        }
        vec![("tools.applyHeadingStyles".to_owned(), params)]
    }

    fn check(&self, _app: &WordApp) -> Result<(), Label> {
        // Every submission from this opener carries the stamp the preview inspected. Without it
        // `commands` would omit both expected fields, letting Apply infer prefixes for a style
        // added after the dialog opened. The generic form setter cannot clear a `#[serde(skip)]`
        // field, but guard here too so a restored/stamp-less form is refused rather than applied
        // unstamped (#10126 full-review finding 4901885776).
        if self.doc_stamp.is_none() {
            Err(Label::from(tl!("The document changed after the preview; reopen Heading Styles to review it.")))
        } else if self.rows.is_empty() {
            Err(Label::from(tl!("No paragraph styles found in this document.")))
        } else if self.body_blocked && self.rows.iter().any(|r| r.target == "body") {
            Err(Label::from(tl!("Body text cannot remove the outline level because the default paragraph style supplies one.").to_owned()))
        } else if let Some(row) = unavailable_body_row(self) {
            Err(Label::from(crate::i18n::fmt(
                tl!("Body is unavailable for {style}."),
                &[("style", &row.label)],
            )))
        } else {
            Ok(())
        }
    }

    fn keep_on_set(&mut self, before: &Self) {
        // The stamp is read-only dialog state: a JSON setter may edit rows/targets but must not
        // clear the document state the preview inspected (#10126 finding 4901885776).
        self.doc_stamp = before.doc_stamp;
        // Preview source ids are read-only: automation may change only their targets. A setter that
        // replaces `rows` with just the rows it wants to change used to drop every omitted preview
        // row (e.g. CoverTitle) while the stamp still matched, so Apply received no row for that
        // style and the engine re-inferred its mapping by prefix — promoting a style the preview
        // promised to leave unchanged. Rebuild from the preview's rows, taking a target only for
        // ids automation actually supplied and defaulting the rest to `keep`. Direct engine
        // callers still pass their explicit partial map and never touch this dialog (#10126
        // review, finding 4903725504).
        if before.rows.is_empty() {
            return;
        }
        let supplied: BTreeMap<&str, &str> = self.rows.iter()
            .map(|r| (r.id.as_str(), r.target.as_str()))
            .collect();
        self.rows = before.rows.iter().map(|row| {
            let mut kept = row.clone();
            if let Some(target) = supplied.get(row.id.as_str()) {
                kept.target = (*target).to_owned();
            } else {
                kept.target = "keep".to_owned();
            }
            kept
        }).collect();
    }

    fn validate_set(&self, fields: &Value) -> Result<(), String> {
        let Some(rows) = fields.get("rows").and_then(|v| v.as_array()) else {
            return Ok(());
        };
        let known: BTreeSet<&str> = self.rows.iter().map(|r| r.id.as_str()).collect();
        let mut seen = BTreeSet::new();
        for row in rows {
            // A row without a string `id` used to be skipped here and in `keep_on_set`: the
            // setter reported success but applied no target. Reject it explicitly so scripted
            // partial updates cannot silently lose a requested heading (#10126 review).
            let Some(id) = row.get("id").and_then(|v| v.as_str()) else {
                return Err("every row needs a string `id`".to_string());
            };
            if !known.contains(id) {
                return Err(format!("no preview row for style `{id}`"));
            }
            // Two targets for one preview row cannot both be applied; the engine would reject a
            // conflicting pair, but the JSON merge would silently keep only the last one
            // (#10126 current-head review).
            if !seen.insert(id) {
                return Err(format!("conflicting targets for style `{id}`"));
            }
            // A scripted row with no target (or a typo such as `h10`) used to survive this
            // validation and then become `keep` while rebuilding from the preview rows, so the
            // requested heading was silently dropped. Reject it here; omitted rows still make a
            // valid partial update (#10126 current-head review).
            let Some(target) = row.get("target").and_then(|v| v.as_str()) else {
                return Err(format!("row for style `{id}` needs a string `target`"));
            };
            if !TARGETS.contains(&target) {
                return Err(format!("unknown target `{target}` for style `{id}`"));
            }
        }
        Ok(())
    }
}

/// A row can lose Body to a locked default while `bodyBlocked` stays false (the default is locked
/// but has no outline level). The picker re-adds Body when such a row is preselected, so
/// confirmation must reject it with the same rule the engine preflight uses (#10126 current-head
/// review). Rows where the engine reported no write keep Body valid.
fn unavailable_body_row(form: &HeadingMapForm) -> Option<&StyleMapRow> {
    form.rows.iter().find(|r| r.target == "body" && !r.body_available)
}

/// Picker targets from the engine preview. An explicit empty list means every heading level is
/// locked, so the picker must stay empty; only a missing field falls back to the full set.
fn available_targets(preview: &Value) -> Vec<String> {
    preview
        .get("availableHeadingLevels")
        .and_then(Value::as_array)
        .map(|levels| {
            let usable: Vec<u8> = levels
                .iter()
                .filter_map(Value::as_u64)
                .filter_map(|level| u8::try_from(level).ok())
                .filter(|level| (1..=9).contains(level))
                .collect();
            target_choices(&usable)
        })
        .unwrap_or_else(fallback_targets)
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
                        body_available: st.get("bodyAvailable").and_then(Value::as_bool).unwrap_or(true),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    // `styles.modify` can assign the same display name to different style ids. Apply still uses
    // the ids, so both the row and its selector label must expose the id whenever a name is
    // shared (#10126 round-10 review).
    fill_row_labels(&mut rows);
    let targets = available_targets(&preview);
    let body_blocked = preview.get("bodyBlocked").and_then(Value::as_bool).unwrap_or(false);
    let doc_stamp = preview
        .get("docId").and_then(Value::as_u64)
        .zip(preview.get("docRev").and_then(Value::as_u64));
    Some(open_form(app, parent, HeadingMapForm { rows, available_targets: targets, body_blocked, doc_stamp }))
}

#[cfg(test)]
mod tests {
    use super::{
        HeadingMapForm, StyleMapRow, available_targets, choices_for_row, fallback_targets,
        fill_row_labels, row_display_label, target_choices, unavailable_body_row,
    };
    use crate::dialogs::host::WordForm;
    use serde_json::json;

    #[test]
    fn duplicate_display_names_include_the_style_id_in_the_shared_label() {
        // The same string feeds the visible row and the selector's accessibility label; a shared
        // display name must expose both ids, while ordinary names stay unchanged (#10126 review).
        assert_eq!(row_display_label("Heading 2", "Heading2", false), "Heading 2");
        assert_eq!(row_display_label("Heading 2", "Heading2", true), "Heading 2 (Heading2)");
        assert_eq!(row_display_label("Heading 2", "CustomH2", true), "Heading 2 (CustomH2)");
    }

    #[test]
    fn scripted_rows_must_identify_themselves() {
        // A row with no string `id` used to be skipped by both validation and `keep_on_set`, so a
        // scripted partial update reported success without applying anything (#10126 review).
        let form = HeadingMapForm {
            rows: vec![StyleMapRow { id: "Heading2".into(), ..Default::default() }],
            ..Default::default()
        };
        assert!(form.validate_set(&json!({"rows": [{"target": "h2"}]})).is_err(), "a missing id must be rejected");
        assert!(form.validate_set(&json!({"rows": [{"id": 3, "target": "h2"}]})).is_err(), "a non-string id must be rejected");
        assert!(form.validate_set(&json!({"rows": [{"id": "Heading2"}]})).is_err(), "a missing target must be rejected");
        assert!(form.validate_set(&json!({"rows": [{"id": "Heading2", "target": 2}]})).is_err(), "a non-string target must be rejected");
        assert!(form.validate_set(&json!({"rows": [{"id": "Heading2", "target": "h10"}]})).is_err(), "a target outside the picker must be rejected");
        assert!(form.validate_set(&json!({"rows": [{"id": "Heading2", "target": "h2"}]})).is_ok(), "known partial updates still work");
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

    #[test]
    fn explicit_empty_heading_levels_stay_empty() {
        // The open path uses this helper, so an explicit [] from the engine cannot come back
        // as the full Heading 1-9 picker after all targets were locked (#10126 review).
        assert_eq!(available_targets(&json!({"availableHeadingLevels": []})), ["keep", "body"]);
        assert_eq!(
            available_targets(&json!({"availableHeadingLevels": [2, 4]})),
            ["keep", "body", "h2", "h4"]
        );
    }

    #[test]
    fn absent_heading_levels_use_full_fallback() {
        assert_eq!(available_targets(&json!({})), fallback_targets());
    }

    #[test]
    fn body_choice_omitted_only_when_the_row_would_write_locked_normal() {
        let available = vec!["keep".to_owned(), "body".to_owned(), "h2".to_owned()];
        let locked = StyleMapRow { target: "h2".into(), body_available: false, ..Default::default() };
        assert_eq!(choices_for_row(&available, &locked), ["keep", "h2"]);
        let safe = StyleMapRow { target: "body".into(), body_available: true, ..Default::default() };
        assert_eq!(choices_for_row(&available, &safe), ["keep", "body", "h2"]);
        let preselected = StyleMapRow { target: "body".into(), body_available: false, ..Default::default() };
        assert_eq!(choices_for_row(&available, &preselected), ["keep", "h2", "body"]);
    }

    #[test]
    fn confirmation_rejects_a_body_target_the_engine_marked_unavailable() {
        let form = HeadingMapForm {
            rows: vec![StyleMapRow { id: "H1".into(), target: "body".into(), body_available: false, ..Default::default() }],
            ..Default::default()
        };
        assert!(unavailable_body_row(&form).is_some(), "a locked Body destination must be caught before the write");

        let no_write = HeadingMapForm {
            rows: vec![StyleMapRow { id: "Normal".into(), target: "body".into(), body_available: true, ..Default::default() }],
            ..Default::default()
        };
        assert!(unavailable_body_row(&no_write).is_none(), "a no-op Body row stays valid");
    }

    #[test]
    fn suffix_retries_keep_every_label_unique() {
        // A real style already owns `Report (A) [A] [Z]`; the retry must not collide with it.
        let mut rows = vec![
            StyleMapRow { id: "A".into(), name: "Report".into(), ..Default::default() },
            StyleMapRow { id: "B".into(), name: "Report".into(), ..Default::default() },
            StyleMapRow { id: "C".into(), name: "Report (A)".into(), ..Default::default() },
            StyleMapRow { id: "D".into(), name: "Report (A) [A] [Z]".into(), ..Default::default() },
            StyleMapRow { id: "Z".into(), name: "Report (A) [A]".into(), ..Default::default() },
        ];
        fill_row_labels(&mut rows);
        let labels: std::collections::BTreeSet<_> = rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels.len(), rows.len(), "labels: {:?}", rows.iter().map(|r| &r.label).collect::<Vec<_>>());
        assert_eq!(rows[4].label, "Report (A) [A] [Z] [2]");
    }
}
