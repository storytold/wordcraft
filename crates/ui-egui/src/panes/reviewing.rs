use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Entry, Props, Show, ShowContainer, Sizing};
use craft::ui::display::{Divider, Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::pickers::Select;
use craft::ui::sections::GroupBox;
use craft::ui::style::TypeRole;
use egui::Ui;
use serde_json::{Value, json};

use super::WordApp;

/// Longest change text a card shows; the rest is elided.
const PREVIEW_CHARS: usize = 300;

/// Draws the Reviewing Pane (Review › Tracking): a summary of the tracked changes, a reviewer
/// filter with Accept All / Reject All for the changes shown, and a card per change (who, what,
/// when, the text) with Go to, Accept and Reject. Accept and Reject on a card resolve that change
/// alone (`review.accept {"change": n}`), even where it shares its text with another author's.
pub(super) fn reviewing(app: &mut WordApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let all = app.session.run("review.changes", &json!({})).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default();
    let comments = app
        .session
        .run("review.comments", &json!({}))
        .ok()
        .and_then(|v| v.as_array().map(|a| a.iter().filter(|c| c.get("parent").is_none_or(Value::is_null)).count()))
        .unwrap_or(0);
    let author = |c: &Value| c.get("author").and_then(Value::as_str).unwrap_or("").to_string();
    let kind = |c: &Value| c.get("kind").and_then(Value::as_str).unwrap_or("").to_string();
    // Reviewers in the order they first appear.
    let mut authors: Vec<String> = Vec::new();
    for c in &all {
        let a = author(c);
        if !authors.contains(&a) {
            authors.push(a);
        }
    }

    let count = |kinds: &[&str]| all.iter().filter(|c| kinds.contains(&kind(c).as_str())).count();
    let summary = if all.len() == 1 { tl!("1 revision").to_string() } else { format!("{} {}", all.len(), tl!("revisions")) };
    Text::new(summary).role(TypeRole::BodyStrong).show(ui);
    let detail = [
        (tl!("Insertions"), count(&["insert"])),
        (tl!("Deletions"), count(&["delete"])),
        (tl!("Moves"), count(&["moveFrom", "moveTo"])),
        (tl!("Formatting"), count(&["format"])),
        (tl!("Comments"), comments),
    ]
    .iter()
    .map(|(name, n)| format!("{name}: {n}"))
    .collect::<Vec<_>>()
    .join("  ·  ");
    Text::new(detail).role(TypeRole::Caption).shade(Shade::Muted).show(ui);

    // Which reviewer's changes are shown; a reviewer whose changes are all gone falls back to all.
    let document = app.session.document_id();
    let filter_key = egui::Id::unique(("reviewing_pane_filter", document));
    let mut filter: Option<String> = ui.data(|d| d.get_temp(filter_key)).flatten();
    if filter.as_ref().is_some_and(|f| !authors.contains(f)) {
        filter = None;
    }
    let name = |a: &str| if a.is_empty() { tl!("Unknown author").to_string() } else { a.to_string() };
    let mut action: Option<(&'static str, Value)> = None;
    // Entry 0 is every reviewer; entry n is the nth reviewer.
    let entries: Vec<Entry<usize>> = std::iter::once(Entry::new(0, tl!("All reviewers").to_string()))
        .chain(authors.iter().enumerate().map(|(i, a)| Entry::new(i + 1, name(a))))
        .collect();
    let shown = filter.as_ref().and_then(|f| authors.iter().position(|a| a == f)).map_or(0, |i| i + 1);
    if let Some(picked) = Select::new(tl!("Show:").to_string(), Bind::given(shown), &entries).sizing(Sizing::FillWidth).show(ui).value().copied() {
        filter = picked.checked_sub(1).and_then(|i| authors.get(i).cloned());
    }
    Row::new().wrap(true).show(ui, |ui, _| {
        let params = filter.as_ref().map_or_else(|| json!({}), |a| json!({"author": a}));
        let (accept, reject) =
            if filter.is_some() { (tl!("Accept All Shown"), tl!("Reject All Shown")) } else { (tl!("Accept All"), tl!("Reject All")) };
        if Button::new(accept.to_string()).enabled(!all.is_empty()).show(ui).clicked() {
            action = Some(("review.acceptAll", params.clone()));
        }
        if Button::new(reject.to_string()).enabled(!all.is_empty()).show(ui).clicked() {
            action = Some(("review.rejectAll", params));
        }
    });
    ui.data_mut(|d| d.insert_temp(filter_key, filter.clone()));
    Divider::horizontal().show(ui);

    if all.is_empty() {
        Text::new(tl!("No tracked changes.").to_string()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
    }
    Stack::new().fill_width().show(ui, |ui, _| {
        for (i, c) in all.iter().enumerate() {
            let who = author(c);
            if filter.as_ref().is_some_and(|f| *f != who) {
                continue;
            }
            let k = kind(c);
            let what = match k.as_str() {
                "insert" => tl!("Inserted"),
                "delete" => tl!("Deleted"),
                "moveFrom" => tl!("Moved from"),
                "moveTo" => tl!("Moved to"),
                _ => tl!("Formatted"),
            };
            let when = c.get("date").and_then(Value::as_str).map(crate::local_time::revision_time).unwrap_or_default();
            GroupBox::new(name(&who), None).show(ui, |ui, _| {
                Row::new().wrap(true).show(ui, |ui, _| {
                    Text::new(what.to_string()).role(TypeRole::BodyStrong).show(ui);
                    if !when.is_empty() {
                        Text::new(when.clone()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
                    }
                });
                let text = if k == "format" {
                    let props = c.get("props").and_then(Value::as_array).cloned().unwrap_or_default();
                    crate::panes::describe_props(&props).join(", ")
                } else {
                    let raw = c.get("text").and_then(Value::as_str).unwrap_or("").replace('\n', " ¶ ");
                    let mut s: String = raw.chars().take(PREVIEW_CHARS).collect();
                    if raw.chars().count() > PREVIEW_CHARS {
                        s.push('…');
                    }
                    s
                };
                if !text.trim().is_empty() {
                    Text::new(text.clone()).show(ui);
                }
                Row::new().wrap(true).show(ui, |ui, _| {
                    if Button::new(tl!("Go to").to_string()).show(ui).clicked()
                        && let (Some(a), Some(b)) = (c.get("start"), c.get("end"))
                    {
                        action = Some(("select.range", json!({"anchor": a, "focus": b})));
                    }
                    if Button::new(tl!("Accept").to_string()).show(ui).clicked() {
                        action = Some(("review.accept", json!({"change": i})));
                    }
                    if Button::new(tl!("Reject").to_string()).show(ui).clicked() {
                        action = Some(("review.reject", json!({"change": i})));
                    }
                });
            });
        }
    });
    // One action a frame: a resolved change shifts the indices of the ones after it.
    if let Some((id, params)) = action {
        let _ = app.run(id, params);
        if id == "select.range" {
            app.canvas.focus_page(&ctx);
        }
    }
}
