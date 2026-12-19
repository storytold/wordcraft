use std::borrow::Cow;

use craft::behavior::{IconId, Selection, SelectionChange, keyed};
use craft::ui::buttons::{Button, IconButton, ToggleButton};
use craft::ui::contract::{Bind, CollectionEvent, Entry, LeadSource, Pad, Props, SelectMode, Show, ShowCollection, ShowContainer, Sizing, clicked};
use craft::ui::display::{Divider, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::{List, ListRow};
use craft::ui::menu::Menu;
use craft::ui::pickers::Select;
use craft::ui::primitives::IconSpec;
use craft::ui::style::SurfaceKind;
use egui::Ui;
use serde_json::{Value, json};

use super::WordApp;
use crate::dialogs::StyleFilter;

/// Items collected by Copy and Cut, newest first; clicking one pastes it at the caret.
pub(super) fn clipboard(app: &mut WordApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let items: Vec<String> = app.session.clip_history.items().iter().map(|i| i.preview()).collect();
    Stack::new().fill_width().show(ui, |ui, _| {
        Row::new().wrap(true).show(ui, |ui, _| {
            if Button::new(tl!("Paste All").to_owned()).enabled(!items.is_empty()).show(ui).clicked() {
                let _ = app.run("edit.pasteAllClipboard", json!({}));
                app.canvas.focus_page(&ctx);
            }
            if Button::new(tl!("Clear All").to_owned()).enabled(!items.is_empty()).show(ui).clicked() {
                let _ = app.run("edit.clearClipboard", json!({}));
                app.canvas.focus_page(&ctx);
            }
        });
        let hint = if items.is_empty() { "Nothing collected yet. Items you copy or cut appear here." } else { "Click an item to paste it." };
        Text::new(tl!(hint).to_owned()).show(ui);
        for (i, preview) in items.iter().enumerate() {
            Row::new().show(ui, |ui, _| {
                let text = if preview.is_empty() { tl!("(picture or object)").to_owned() } else { preview.clone() };
                // PLAN: assumed `Props::tooltip(impl Into<Label>)` on the common props.
                if Button::new(text).tooltip(tl!("Paste").to_owned()).show(ui).clicked() {
                    let _ = app.run("edit.pasteClipboardItem", json!({"index": i}));
                    app.canvas.focus_page(&ctx);
                }
                if IconButton::new(IconSpec::svg(IconId::new("wordcraft.close"))).label(tl!("Delete").to_owned()).show(ui).clicked() {
                    let _ = app.run("edit.deleteClipboardItem", json!({"index": i}));
                    app.canvas.focus_page(&ctx);
                }
            });
        }
    });
}

/// The Styles pane's row menu. The use count is a menu heading, not an entry description: the
/// declarative menu renders headings and disabled reasons, but drops descriptions on enabled rows.
pub(super) fn style_row_entries(count: usize, builtin: bool, linked: bool) -> Vec<Entry<String>> {
    let used = if count == 1 {
        tl!("Used in 1 place").to_owned()
    } else {
        crate::i18n::fmt(tl!("Used in {count} places"), &[("count", &count.to_string())])
    };
    vec![
        Entry::heading(used),
        Entry::separator(),
        Entry::new("select_all".to_owned(), tl!("Select All Instances").to_owned()),
        Entry::new("reapply".to_owned(), tl!("Reapply Style").to_owned()),
        // A folded linked pair still has a character half. Keep a character-only application
        // entry so clicking a word can apply it without changing the paragraph style (#10124
        // review). `linked` means a reciprocal partner was actually resolved, not just reported.
        Entry::new("apply_char".to_owned(), tl!("Apply Character Style").to_owned()).enabled(linked),
        Entry::separator(),
        Entry::new("modify".to_owned(), tl!("Modify…").to_owned()),
        Entry::new("update".to_owned(), tl!("Update to Match Selection").to_owned()),
        Entry::new("delete".to_owned(), tl!("Delete").to_owned()).enabled(!builtin),
    ]
}

/// Convert a hidden linked paragraph row into its visible character partner. The displayed style
/// owns every identity field, including `builtIn`, or Delete is enabled/disabled against the
/// hidden paragraph instead of the row the user sees (#10124 review).
fn show_visible_character_partner(s: &wordcraft_engine::Session, row: &mut Value, char_id: &str) {
    let name = s.doc.styles.get(char_id).map(crate::i18n::style_name).unwrap_or_else(|| char_id.to_string());
    let builtin = s.doc.styles.get(char_id).is_some_and(|st| st.builtin);
    row["id"] = json!(char_id);
    row["name"] = json!(name);
    row["type"] = json!("character");
    row["hidden"] = json!(false);
    row["builtIn"] = json!(builtin);
}

/// The hidden character half of a linked pair, for the character-only row action. The reciprocal
/// link check keeps an unrelated character style that merely points at this paragraph from being
/// applied here.
fn linked_character_style_id(s: &wordcraft_engine::Session, para_id: &str) -> Option<String> {
    s.doc.styles.styles.iter()
        .find(|st| {
            st.kind == wordcraft_doc::StyleKind::Character
                && st.linked.as_deref() == Some(para_id)
                && s.doc.styles.get(para_id).is_some_and(|p| p.linked.as_deref() == Some(st.id.as_str()))
        })
        .map(|st| st.id.clone())
}

/// The row menu of a list: opened by the row's context request, kept open across passes in `id`'s temp slot until
/// the menu closes. Returns the row and the value of the entry that ran.
fn row_menu(
    ui: &mut Ui,
    label: &str,
    opener: &egui::Response,
    asked: Option<usize>,
    id: egui::Id,
    entries: impl Fn(usize) -> Vec<Entry<String>>,
) -> Option<(usize, String)> {
    let row = asked.or_else(|| ui.data(|d| d.get_temp::<usize>(id)))?;
    let menu = Menu::context(label.to_owned(), opener).pick(ui, &entries(row));
    if menu.closed.is_some() {
        ui.data_mut(|d| d.remove::<usize>(id));
    } else {
        ui.data_mut(|d| d.insert_temp(id, row));
    }
    menu.picked.map(|picked| (row, picked))
}

pub(super) fn styles(app: &mut WordApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let st = wordcraft_engine::cmd::format::cached_state(&app.session);
    let cur = st.get("style").and_then(Value::as_str).unwrap_or("Normal").to_string();
    let current_name = app
        .session
        .doc
        .styles
        .get(&cur)
        .map(crate::i18n::style_name)
        .unwrap_or_else(|| st.get("styleName").and_then(Value::as_str).unwrap_or("").to_string());
    Text::new(crate::i18n::fmt(tl!("Current style: {style}"), &[("style", &current_name)])).show(ui);
    // "Update to Match" is deliberately not a button here: the same command lives in the row's
    // ellipsis and right-click menus (with the clicked style), so a third copy just cluttered the
    // pane. See `style_row_entries` / the "update" menu arm.
    // The pane-level controls that act on the current selection sit together at the top.
    // "Update to Match" is intentionally absent: it works on a specific style, so it stays in
    // the list's row menu. New/Manage Styles open dialogs and sit below the list instead.
    Row::new().wrap(true).show(ui, |ui, _| {
        if clicked(&ToggleButton::new(tl!("Style Inspector").to_owned(), Bind::given(app.session.view.style_inspector)).show(ui).response) {
            let _ = app.run("styles.inspector", json!({}));
        }
        if Button::new(tl!("Clear").to_owned()).show(ui).clicked() {
            let _ = app.run("format.clear", json!({}));
        }
    });
    // The same Show filter as Manage Styles, kept between runs. Used styles by default: an
    // unreferenced linked character twin ("标题 7 字符") stays out of this pane too.
    let mut filter = app.ui.styles_pane_filter;
    let options: Vec<Entry<StyleFilter>> = [StyleFilter::InUse, StyleFilter::All, StyleFilter::Custom]
        .into_iter()
        .map(|f| Entry::new(f, tl!(f.label()).to_owned()))
        .collect();
    // One source of truth with Manage Styles: `manage_list` folds a linked pair into its
    // paragraph half, marks `inUse`/`custom` for the filter, and carries `useCount`.
    let all = wordcraft_engine::cmd::para::manage_list(&app.session, false);
    let all = all.as_array().map(Vec::as_slice).unwrap_or_default();
    let mut list: Vec<(String, String, bool, bool, usize, bool)> = all
        .iter()
        .filter_map(|st| {
            let ty = st.get("type").and_then(Value::as_str);
            if ty == Some("table") {
                return None;
            }
            let hidden = st.get("hidden").and_then(Value::as_bool).unwrap_or(false);
            let mut row = st.clone();
            let mut id = st.get("id")?.as_str()?.to_string();
            let mut is_char = ty == Some("character");
            let mut linked = ty == Some("linked");
            // `manage_list` folds a linked pair into its paragraph half. If that half is hidden
            // but its character half was explicitly made visible, keep the character style as an
            // independent row instead of hiding both (#10124 review).
            if hidden && linked
                && let Some(char_id) = linked_character_style_id(&app.session, &id)
                && app.session.doc.styles.get(&char_id).is_some_and(|style| !style.hidden)
            {
                show_visible_character_partner(&app.session, &mut row, &char_id);
                id = char_id;
                is_char = true;
                linked = false;
            } else if hidden {
                return None;
            }
            if !filter.keep(&row) {
                return None;
            }
            let name = app
                .session
                .doc
                .styles
                .get(&id)
                .map(crate::i18n::style_name)
                .unwrap_or_else(|| row.get("name").and_then(Value::as_str).unwrap_or(&id).to_string());
            let builtin = row.get("builtIn").and_then(Value::as_bool).unwrap_or(false);
            let count = row.get("useCount").and_then(Value::as_u64).unwrap_or(0) as usize;
            Some((id, name, is_char, builtin, count, linked))
        })
        .collect();
    list.sort_by_key(|s| s.1.to_lowercase());
    // `manage_list` reports `linked` even when the reciprocal character style is missing. Resolve
    // the partner once per row so the action is not enabled for a row that can only no-op.
    let char_half: Vec<bool> = list.iter().map(|(id, ..)| linked_character_style_id(&app.session, id).is_some()).collect();
    let names: Vec<(usize, String)> = list.iter().enumerate().map(|(at, s)| (at, s.1.clone())).collect();
    let source = keyed(&names, |name: &(usize, String)| name.0).with_text(|name: &(usize, String)| Cow::Borrowed(name.1.as_str()));
    let current = list.iter().position(|s| s.0 == cur);
    // The filter and the list are one control: the dropdown selects what the list shows, so they
    // share a frame. This keeps the filter from reading as a stray button above the styles (#UI).
    let mut out = None;
    Stack::new().surface(SurfaceKind::Frame).pad(Pad::Regular).show(ui, |ui, _| {
        let _ = Select::new(tl!("Show:").to_owned(), Bind::bound(&mut filter), &options)
            .id_salt("styles_pane_filter")
            // Keep the field's edge so the filter reads as a control, but size it to its content:
            // a full-width field overflows the narrowest dockable pane (178 pt).
            .sizing(Sizing::Content)
            .show(ui);
        Divider::horizontal().show(ui);
        // The task pane's body scrolls, and a collection owns its own scroll: the list shows this many styles and scrolls
        // the rest itself.
        out = Some(
            List::<usize>::new(tl!("Styles").to_owned())
                .max_rows(18)
                .select(SelectMode::Single)
                .row_menu()
                .selection(Bind::given(current.map_or_else(Selection::default, Selection::single)))
                .show_items(ui, &source, &mut |key, _| {
                    let (_, name, is_char, _, _, _) = &list[*key];
                    // Keep the type marker next to the name, in a fixed-width leading slot, so it reads
                    // as part of the style rather than a stray glyph stranded on the far right (#UI).
                    let glyph = if *is_char { "a" } else { "¶" };
                    ListRow::new(name.clone()).lead_text(glyph.to_owned(), "¶a".to_owned())
                }),
        );
    });
    app.ui.styles_pane_filter = filter;
    // The two dialog-opening actions sit at the very bottom, under the list: New Style and
    // Manage Styles change the style set rather than the selection above.
    Row::new().wrap(true).show(ui, |ui, _| {
        if Button::new(tl!("Manage Styles…").to_owned()).show(ui).clicked() {
            let _ = app.run("styles.manage", json!({}));
        }
        if Button::new(tl!("New Style…").to_owned()).show(ui).clicked() {
            let _ = crate::dialogs::open(app, "newStyle", &Value::Null);
        }
    });
    let Some(out) = out else { return };
    let secondary_pointer = ui.input(|i| i.pointer.secondary_pressed() || i.pointer.secondary_down() || i.pointer.secondary_released());
    let mut asked = None;
    let mut picked_style = None;
    for event in &out.events {
        match event {
            CollectionEvent::Selection { change: SelectionChange::Set(keys), by, .. } => {
                if !(secondary_pointer && matches!(by, LeadSource::Pointer)) {
                    picked_style = keys.first().copied();
                }
            }
            CollectionEvent::ContextMenu(request) => asked = Some(request.key),
            _ => {}
        }
    }
    if asked.is_none()
        && let Some((id, ..)) = picked_style.and_then(|k| list.get(k))
    {
        let _ = app.run("para.style", json!({"style": id}));
        app.canvas.focus_page(&ctx);
    }
    let menu_id = app.window_id("styles_row_menu");
    let entries = |row: usize| {
        let (builtin, count) = list.get(row).map(|s| (s.3, s.4)).unwrap_or((false, 0));
        style_row_entries(count, builtin, char_half.get(row).copied().unwrap_or(false))
    };
    if let Some((row, picked)) = row_menu(ui, tl!("Style"), &out.response, asked, menu_id, entries)
        && let Some((id, ..)) = list.get(row)
    {
        match picked.as_str() {
            "apply_char" => {
                if let Some(char_id) = linked_character_style_id(&app.session, id) {
                    let _ = app.run("format.charStyle", json!({"style": char_id}));
                    app.canvas.focus_page(&ctx);
                }
            }
            "select_all" => {
                let _ = app.run("styles.selectAll", json!({"style": id}));
                app.canvas.focus_page(&ctx);
            }
            "reapply" => {
                let _ = app.run("styles.reapply", json!({"style": id}));
                app.canvas.focus_page(&ctx);
            }
            "modify" => {
                let _ = crate::dialogs::style_forms::modify_style(app, id);
            }
            "update" => {
                let _ = app.run("styles.updateToMatch", json!({"style": id}));
                app.canvas.focus_page(&ctx);
            }
            "delete" => {
                let _ = app.run("styles.delete", json!({"style": id}));
                app.canvas.focus_page(&ctx);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_linked_style_row_can_still_apply_its_character_half() {
        let mut s = wordcraft_engine::Session::new(wordcraft_doc::Document::new());
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.upsert(wordcraft_doc::Style {
                id: "MyHead".into(), name: "My Head".into(), kind: wordcraft_doc::StyleKind::Paragraph,
                linked: Some("MyHeadChar".into()), ..Default::default()
            });
            styles.upsert(wordcraft_doc::Style {
                id: "MyHeadChar".into(), name: "My Head Char".into(), kind: wordcraft_doc::StyleKind::Character,
                linked: Some("MyHead".into()), ..Default::default()
            });
            styles.upsert(wordcraft_doc::Style {
                id: "StrayChar".into(), name: "Stray Char".into(), kind: wordcraft_doc::StyleKind::Character,
                linked: Some("MyHead".into()), ..Default::default()
            });
            // `manage_list` still labels this row linked, but there is no reciprocal partner.
            styles.upsert(wordcraft_doc::Style {
                id: "NoPartner".into(), name: "No Partner".into(), kind: wordcraft_doc::StyleKind::Paragraph,
                linked: Some("MissingChar".into()), ..Default::default()
            });
        }
        assert_eq!(linked_character_style_id(&s, "MyHead").as_deref(), Some("MyHeadChar"));
        assert_eq!(linked_character_style_id(&s, "NoPartner"), None, "a missing partner must disable Apply Character Style");
    }

    #[test]
    fn a_visible_character_partner_row_takes_the_char_styles_builtin_flag() {
        let mut s = wordcraft_engine::Session::new(wordcraft_doc::Document::new());
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.upsert(wordcraft_doc::Style {
                id: "HiddenBuiltIn".into(), name: "Hidden Built-in".into(), kind: wordcraft_doc::StyleKind::Paragraph,
                builtin: true, hidden: true, linked: Some("VisibleChar".into()), ..Default::default()
            });
            styles.upsert(wordcraft_doc::Style {
                id: "VisibleChar".into(), name: "Visible Char".into(), kind: wordcraft_doc::StyleKind::Character,
                builtin: false, linked: Some("HiddenBuiltIn".into()), ..Default::default()
            });
        }
        let mut row = serde_json::json!({"id": "HiddenBuiltIn", "builtIn": true, "hidden": true});
        show_visible_character_partner(&s, &mut row, "VisibleChar");
        assert_eq!(row["id"], serde_json::json!("VisibleChar"));
        assert_eq!(row["builtIn"], serde_json::json!(false), "Delete must follow the displayed character style");
    }
}
