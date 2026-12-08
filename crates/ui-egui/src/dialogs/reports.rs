//! The four VBA-style tools report what they changed. Scripts and agents read the same JSON
//! from `execute()`; only the user-facing `run()` opens this dialog.

use craft::ui::dialog::DialogId;
use craft::ui::patterns::form_dialogs::HostedReport;
use craft::ui::runtime::env::Label;
use serde_json::Value;

use super::host::{DialogHooks, open_with};
use super::merge_dialogs::copy_report;
use crate::WordApp;

fn num(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_u64).unwrap_or(0).to_string()
}

fn fmt(key: &str, pairs: &[(&str, &str)]) -> String {
    crate::i18n::fmt(tl!(key), pairs)
}

fn show(app: &mut WordApp, title: &str, lines: Vec<String>) -> DialogId {
    let report = HostedReport::new(Label::from(tl!(title).to_owned()), Label::from(tl!("Macro result")), lines);
    open_with(app, None, report, DialogHooks { prepare: None, settle: copy_report })
}

/// Opens a macro result dialog for the four tools that change the document in bulk.
pub(crate) fn report(app: &mut WordApp, id: &str, v: &Value) -> Option<DialogId> {
    match id {
        "tools.applyHeadingStyles" => {
            let lines = vec![
                fmt(
                    "New headings: {new}; corrected levels: {levels}; set to body: {body}.",
                    &[("new", &num(v, "newHeadings")), ("levels", &num(v, "releveled")), ("body", &num(v, "setBody"))],
                ),
                fmt(
                    "Unchanged: {unchanged}; skipped: {skipped}.",
                    &[("unchanged", &num(v, "unchanged")), ("skipped", &num(v, "skipped"))],
                ),
            ];
            Some(show(app, "Apply Heading Styles", lines))
        }
        "tools.cleanManualNumbering" => {
            let lines = vec![
                fmt(
                    "Cleaned manual numbers in {cleaned} of {checked} paragraphs.",
                    &[("cleaned", &num(v, "cleaned")), ("checked", &num(v, "checked"))],
                ),
                fmt("Skipped {skipped} paragraphs.", &[("skipped", &num(v, "skipped"))]),
            ];
            Some(show(app, "Clean Manual Numbering", lines))
        }
        "tools.cleanUnusedStyles" => {
            let deleted = num(v, "deleted");
            let mut lines = Vec::new();
            if deleted == "0" {
                lines.push(tl!("No unused styles found.").to_owned());
            } else {
                lines.push(fmt("Deleted {count} unused styles.", &[("count", &deleted)]));
                let names = v
                    .get("deletedStyles")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
                    .unwrap_or_default();
                lines.push(fmt("Deleted styles: {names}", &[("names", &names)]));
            }
            lines.push(fmt(
                "Kept {count} styles ({protected} protected).",
                &[("count", &num(v, "kept")), ("protected", &num(v, "protected"))],
            ));
            if v.get("failed").and_then(Value::as_u64).unwrap_or(0) > 0 {
                lines.push(fmt("Could not delete {count} styles.", &[("count", &num(v, "failed"))]));
            }
            Some(show(app, "Clean Unused Styles", lines))
        }
        "tools.selectAllTables" => {
            let count = num(v, "count");
            let mut lines = vec![if count == "0" { tl!("No tables found in this document.").to_owned() } else { fmt("Selected {count} tables.", &[("count", &count)]) }];
            if count != "0" {
                lines.push(tl!("All table cells are selected.").to_owned());
            }
            Some(show(app, "Select All Tables", lines))
        }
        _ => None,
    }
}
