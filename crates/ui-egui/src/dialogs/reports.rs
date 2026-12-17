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
/// Build the user-facing lines for `tools.cleanUnusedStyles`. Kept pure so the wording can be
/// tested without opening a dialog.
fn clean_styles_lines(v: &Value) -> Vec<String> {
    let deleted = num(v, "deleted");
    let kept = num(v, "kept");
    let mut lines = Vec::new();
    if deleted == "0" {
        // An empty `deleted` list can mean either "there were no candidates" or "the user
        // unchecked every candidate and kept them". The kept line is always shown below, so
        // reporting "No unused styles found" in the latter case contradicts it (#10128 review).
        if kept != "0" {
            lines.push(tl!("No styles were deleted.").to_owned());
        } else {
            lines.push(tl!("No unused styles found.").to_owned());
        }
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
        &[("count", &kept), ("protected", &num(v, "protected"))],
    ));
    if v.get("failed").and_then(Value::as_u64).unwrap_or(0) > 0 {
        lines.push(fmt("Could not delete {count} styles.", &[("count", &num(v, "failed"))]));
    }
    lines
}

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
            let lines = clean_styles_lines(v);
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn clean_styles_report_distinguishes_kept_from_no_candidates() {
        // All candidates unchecked: nothing deleted but styles were kept. The report must not
        // claim "No unused styles found" (#10128 review).
        let kept_all = clean_styles_lines(&json!({"deleted": 0, "kept": 3, "protected": 1}));
        assert!(kept_all.iter().any(|l| l.contains("No styles were deleted")), "{kept_all:?}");
        assert!(!kept_all.iter().any(|l| l.contains("No unused styles found")), "{kept_all:?}");
        assert!(kept_all.iter().any(|l| l.contains("Kept 3")), "{kept_all:?}");

        // Truly no candidates: the original wording stays.
        let none = clean_styles_lines(&json!({"deleted": 0, "kept": 0, "protected": 0}));
        assert!(none.iter().any(|l| l.contains("No unused styles found")), "{none:?}");

        // Successful deletion wording is unchanged.
        let deleted = clean_styles_lines(&json!({"deleted": 2, "kept": 1, "protected": 0, "deletedStyles": ["A", "B"]}));
        assert!(deleted.iter().any(|l| l.contains("Deleted 2 unused styles")), "{deleted:?}");
    }
}
