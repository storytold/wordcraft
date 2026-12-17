use std::cell::RefCell;

use craft::keymap::CommandRef;
use craft::ui::contract::overlay::Anchor;
use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _, Trigger};
use craft::ui::display::Divider;
use craft::ui::menu::{Menu, MenuItem};
use egui::{Pos2, Response, Ui, vec2};
use serde_json::{Value, json};

use crate::WordApp;

/// Where the canvas context menu opens. The framework's `ContextRequest` cannot be stored by the
/// app, so the pass's one ask is this.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ContextAsk {
    /// At a point on screen: a right click, or the equation strip's lower left corner.
    AtPointer(Pos2),
    /// A right click whose matched secondary release index is known. The index, not the last
    /// release of any button in the batch, is the opening touch dismissal must compare against
    /// (#10132 re-review): an outside left release later in the same batch must still close it.
    AtPointerTouched(Pos2, usize),
    /// Below the caret: the Menu key, Shift+F10 or `ui.contextMenu`.
    AtCaret,
}

/// The spelling suggestions and synonyms the context menu offers for the selection or the word
/// at the caret.
pub(super) fn context_suggestions(app: &mut WordApp) {
    app.canvas.context_issue = app.session.run("review.suggestions", &json!({})).ok().filter(|v| !v.is_null());
    app.canvas.context_synonyms = app.session.run("review.thesaurus", &json!({})).ok().and_then(|v| v.get("synonyms").cloned());
}

/// Hands the keyboard back to the page from a menu action, in this same pass, and asks for a
/// repaint so the page redraws with the focused caret (#6715).
fn refocus_canvas(app: &mut WordApp, ui: &Ui) {
    app.canvas.focus_page(ui.ctx());
    ui.ctx().request_repaint();
}

/// The heading of a proofing issue's context menu, in the interface language like the rest of
/// the menu: a spelling issue's own message is in the text's language (craft-proof's, "Faute
/// d'orthographe possible" for French text), so it says Possible spelling mistake instead.
/// English grammar rules' messages are catalog keys; other languages' rules explain in their own.
pub(crate) fn issue_heading(issue: &serde_json::Value) -> String {
    if issue.get("kind").and_then(|k| k.as_str()) == Some("spelling") {
        return tl!("Possible spelling mistake").to_string();
    }
    tl!(issue.get("message").and_then(|m| m.as_str()).unwrap_or("")).to_string()
}

/// Shows the canvas context menu, opened from `opener` (the page view's canvas) by `ask`; `None`
/// opens nothing new and keeps an open menu up. The open state is `CanvasState::context_menu_open`
/// and its point `CanvasState::context_menu_at`: the framework keeps an anchor only for a context
/// opening, and this menu opens by the app's one ask.
/// Index of this pass's secondary release event, used to tell post-paint dismissal which event
/// opened or moved the menu so an earlier outside release cannot close it (#10132 review).
fn touch_index(ctx: &egui::Context) -> Option<usize> {
    ctx.input(|i| {
        // The release that opened the menu may be primary (equation options strip) or
        // secondary (canvas right-click / fallback). Record either so post-paint dismissal
        // cannot treat the opening release itself as a later outside click (#10132 review,
        // finding 4901369395).
        i.events.iter().enumerate().rev().find_map(|(idx, event)| match event {
            egui::Event::PointerButton { pressed: false, .. } => Some(idx),
            _ => None,
        })
    })
}

pub(crate) fn show(app: &mut WordApp, ui: &mut Ui, opener: &Response, ask: Option<ContextAsk>) {
    let mut open = app.canvas.context_menu_open;
    // A pointer ask opens or moves the menu at this pass's secondary release. Remember that
    // event's index so dismissal compares against it, not an earlier release in the same batch
    // (#10132 review). A fallback that paired the exact release passes it in `AtPointerTouched`;
    // other producers (the equation strip's primary opener) fall back to the last release.
    // A keyboard ask (AtCaret) has no release to touch.
    match ask {
        Some(ContextAsk::AtPointerTouched(_, idx)) => app.canvas.context_menu_touch = Some(idx),
        Some(ContextAsk::AtPointer(_)) => app.canvas.context_menu_touch = touch_index(ui.ctx()),
        _ => {}
    }
    match ask {
        Some(ContextAsk::AtCaret) => {
            context_suggestions(app);
            app.canvas.context_menu_pointer = false;
            if let Some((p, h)) = super::cursor::caret_screen(app) {
                app.canvas.context_menu_at = Some(p + vec2(0.0, h));
            }
            open = true;
        }
        Some(ContextAsk::AtPointer(p)) | Some(ContextAsk::AtPointerTouched(p, _)) => {
            app.canvas.context_menu_at = Some(p);
            app.canvas.context_menu_pointer = true;
            // The equation strip's menu is the equation's own: it has no proofing rows.
            if app.session.math.is_none() {
                if wordcraft_engine::cmd::objects::selected(&app.session).is_some() {
                    app.canvas.context_issue = None;
                    app.canvas.context_synonyms = None;
                } else {
                    context_suggestions(app);
                }
            }
            open = true;
        }
        None => {}
    }
    if !open || app.modal_open() {
        // Only a menu that was actually open owns the stored secondary press. The canvas pass runs
        // every frame even when no canvas menu exists; clearing then would erase a navigation-menu
        // press held across frames before its release can retarget that menu.
        let was_open = app.canvas.context_menu_open;
        app.canvas.context_menu_open = false;
        app.canvas.context_menu_at = None;
        app.canvas.context_menu_pointer = false;
        if was_open {
            app.canvas.clear_secondary_press();
        }
        return;
    }
    let at = app.canvas.context_menu_at.unwrap_or(opener.rect.left_top());
    // The canvas is the opener, so its rect would be the menu's "outside" zone: a left click
    // anywhere near the menu would be swallowed and would not close it. Hang the menu from a
    // 1x1 point at the click instead, keeping the opener's id so the trigger and focus return
    // still name the canvas. The menu itself stays in the zone, so its rows remain clickable.
    let opener = ui.interact(egui::Rect::from_center_size(at, vec2(1.0, 1.0)), opener.id, egui::Sense::hover());
    // `Anchor::Pointer` is remembered by the overlay layer and is only refreshed when a
    // context opener fires while the layer is open. The app keeps this menu open through an
    // `open` binding, so that refresh is not reliable here: a second right click left the menu
    // at the first pointer. Pass the current point explicitly instead, mapped from screen space
    // into the opener's layer space; `Anchor::Point` is in that layer's coordinates.
    let at_layer = ui.ctx().layer_transform_to_global(opener.layer_id).map_or(at, |xf| xf.inverse() * at);
    let anchor = Anchor::Point(at_layer);
    // This must be a real context opener, not `Trigger::Manual`: the framework only forgets the
    // recorded pointer anchor when a `Trigger::Context` opener fires with `Opening::Pointer`.
    // With `Manual`, a second right click while the menu is open kept the first pointer and the
    // menu never moved. The 1x1 response keeps the dismiss zone from covering the canvas.
    let menu = Menu::new(tl!("Context Menu").to_string())
        .id(app.window_id("canvas_row_menu"))
        .opened_by(&opener, Trigger::Context)
        .anchor(anchor)
        .open(Bind::bound(&mut open));

    // Defense in depth: a stale editor from before entering Read Mode must never resurrect
    // equation rows, which would write to the saved (wrong) equation (#10132 review).
    if app.session.math.is_some() && !app.session.view.read_mode {
        let rows = super::equation_frame::equation_menu_rows(app);
        let pick = menu.pick(ui, &rows);
        if let Some(act) = pick.picked {
            super::equation_frame::run_equation_act(app, &act);
            refocus_canvas(app, ui);
        }
    } else {
        // The companion bar and the rows both need the app; they run one after the other, never nested.
        let bar_visible = crate::mini_toolbar::context_menu_visible(app);
        let cell = RefCell::new(&mut *app);
        let mut bar = |ui: &mut Ui| {
            if let Ok(mut app) = cell.try_borrow_mut() {
                crate::mini_toolbar::members(&mut app, ui, false);
            }
        };
        let menu = if bar_visible { menu.companion(&mut bar) } else { menu };
        let _ = menu.show(ui, |ui, _cx| {
            if let Ok(mut app) = cell.try_borrow_mut() {
                rows(&mut app, ui);
            }
        });
    }
    app.canvas.context_menu_open = open;
    if !open {
        app.canvas.context_menu_at = None;
        app.canvas.context_menu_pointer = false;
        app.canvas.clear_secondary_press();
    }
}

/// A menu row for `edit.paste` that runs `WordApp::run("edit.paste", ...)` directly instead of
/// `MenuItem::command`: `edit.paste` is linked to the framework's `EditCommands::Paste`, which
/// routes through `ViewportCommand::RequestPaste` when the page canvas has focus and silently does
/// nothing if the platform paste event never arrives or carries no text (#8849).
pub(crate) fn paste_menu_item(app: &mut WordApp, ui: &mut Ui) {
    let resolved = craft::ui::runtime::commands::resolve(ui.ctx(), CommandRef::new("edit.paste"));
    let mut row = MenuItem::new(tl!("Paste").to_string()).enabled(resolved.enabled);
    if let Some(chord) = &resolved.chord {
        row = row.shortcut(chord.display(craft::ui::runtime::windows::os_of(ui.ctx())));
    }
    if !resolved.enabled
        && let Some(hint) = &resolved.hint
    {
        row = row.tooltip(craft::ui::contract::TooltipSpec::new(hint.clone()).disabled_text(hint.clone()));
    }
    if row.show(ui).ran {
        let _ = app.run("edit.paste", json!({}));
        refocus_canvas(app, ui);
    }
}

/// A row labelled `label` that runs command `id` with `params`; its chord, enabled state and
/// action come from the command, its wording from the menu (one command id serves several rows).
fn item(app: &mut WordApp, ui: &mut Ui, label: &str, id: &str, params: Value) {
    // `MenuItem::command`, not `new(..).command(..)`: only the row's own binding shows the command's chord.
    if MenuItem::command(CommandRef::with_params(id, params)).label(tl!(label).to_string()).show(ui).ran
        && !id.starts_with("ui.")
        && id != "review.newComment"
    {
        refocus_canvas(app, ui);
    }
}

fn rule(ui: &mut Ui) {
    let _ = Divider::horizontal().show(ui);
}

/// The text menu's rows.
fn rows(app: &mut WordApp, ui: &mut Ui) {
    let reading = app.session.view.read_mode;
    if let Some(issue) = app.canvas.context_issue.clone() {
        let sugg: Vec<String> = issue
            .get("suggestions")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let _ = MenuItem::heading(issue_heading(&issue)).show(ui);
        if sugg.is_empty() {
            let _ = MenuItem::heading(tl!("(no suggestions)").to_string()).show(ui);
        }
        for sgt in sugg {
            // Read Mode targets the clicked word for reading actions. A disabled row keeps the
            // proofing information visible without letting a click close the menu and do nothing
            // (#10132 review 6322943177).
            let row = MenuItem::new(sgt.clone()).enabled(!reading);
            if row.show(ui).ran {
                let _ = app.run("review.applySuggestion", json!({"text": sgt}));
                refocus_canvas(app, ui);
            }
        }
        // Ignore/Add change proofing state rather than the document, but a reading menu is
        // read-only as a whole: leave those rows in Page View only.
        if !reading && issue.get("kind").and_then(|k| k.as_str()) == Some("spelling") {
            item(app, ui, "Ignore All", "review.ignoreAll", json!({}));
            item(app, ui, "Add to Dictionary", "review.addToDictionary", json!({}));
        }
        rule(ui);
        if reading {
            item(app, ui, "Copy", "edit.copy", json!({}));
            return;
        }
    }
    // A pointer right-click in Read Mode selects text so Copy and Lookup act on what was clicked.
    // The menu itself must stay reading-only: Link… and the other document edits below would turn
    // that fresh caret into an insertion point without leaving Read Mode (#10132 review).
    if reading {
        item(app, ui, "Copy", "edit.copy", json!({}));
        return;
    }
    item(app, ui, "Cut", "edit.cut", json!({}));
    item(app, ui, "Copy", "edit.copy", json!({}));
    // How to paste, chosen before pasting (#2583): the ribbon's Paste menu, item for item. Paste
    // keeps the clipboard's formatting (Word's Keep Source Formatting).
    paste_menu_item(app, ui);
    item(app, ui, "Keep Text Only", "edit.pasteText", json!({}));
    item(app, ui, "Merge Formatting", "edit.pasteMerge", json!({}));
    item(app, ui, "Paste Special…", "edit.pasteSpecial", json!({}));
    rule(ui);
    if let Some(syn) = app.canvas.context_synonyms.clone().and_then(|v| v.as_array().cloned()).filter(|a| !a.is_empty()) {
        let _ = Menu::submenu_row(ui, tl!("Synonyms").to_string(), |ui, _cx| {
            for w in syn.iter().filter_map(|x| x.as_str()) {
                // Build the row read-only in Read Mode; a click on an enabled row could otherwise
                // dismiss the menu without replacing anything (#10132 review 6322943177).
                let row = MenuItem::new(w.to_string()).enabled(!reading);
                if row.show(ui).ran {
                    // The word the synonyms were looked up for: quotes around it stay (#6517).
                    if let Some((a, b)) = wordcraft_engine::cmd::review::thesaurus_word(&app.session) {
                        app.session.set_selection(wordcraft_engine::Selection { anchor: a, focus: b });
                        let _ = app.run("text.insert", json!({"text": w, "raw": true}));
                        refocus_canvas(app, ui);
                    }
                }
            }
        });
    }
    item(app, ui, "Font…", "ui.dialog", json!({"name": "font"}));
    item(app, ui, "Paragraph…", "ui.dialog", json!({"name": "paragraph"}));
    item(app, ui, "Link…", "ui.dialog", json!({"name": "link"}));
    item(app, ui, "New Comment", "review.newComment", json!({}));
    // Read Mode can now select a clicked field/TOC entry, but field updates rewrite the document
    // (an imported TOC range is converted in place). Keep field editing rows in Page View only;
    // Copy above stays available (#10132 re-review).
    if !app.session.view.read_mode && !wordcraft_engine::cmd::fields::selected(&app.session).is_empty() {
        rule(ui);
        item(app, ui, "Update Field", "references.updateFields", json!({}));
        item(app, ui, "Edit Field…", "fields.setCode", json!({}));
        item(app, ui, "Toggle Field Codes", "fields.toggleCode", json!({}));
    } else if !app.session.view.read_mode && wordcraft_engine::cmd::references::caret_in_toc(&app.session) {
        // The TOC field sits in the table's heading; its entries are plain paragraphs. Read Mode
        // can now select a clicked TOC entry, but a reading menu must not remove document content
        // (#10132 re-review). Copy stays available above; Page View keeps both TOC rows.
        rule(ui);
        item(app, ui, "Update Field", "references.updateToc", json!({}));
        item(app, ui, "Remove Table of Contents", "references.removeToc", json!({}));
    }
    let selected_object = wordcraft_engine::cmd::objects::selected(&app.session).is_some();
    if selected_object || app.session.sel.focus.path.cell().is_some() {
        item(app, ui, "View Alt Text…", "view.altTextPane", json!({"value": true}));
    }
    // A selected picture, shape, text box or chart: its own items, then Wrap Text (#513).
    let picture = crate::ribbon::has_picture_selected(&app.session);
    let object = wordcraft_engine::cmd::objects::object_selection(&app.session).is_some();
    if picture || object {
        rule(ui);
    }
    if picture {
        item(app, ui, "Change Picture…", "ui.changePicture", json!({}));
        item(app, ui, "Reset Picture", "picture.reset", json!({}));
        item(app, ui, "Size and Crop…", "ui.tab", json!({"tab": "Picture Format"}));
        item(app, ui, "Crop", "ui.crop", json!({}));
    }
    if picture || object {
        // A numbered caption under (or over) the picture, shape, text box or chart (#1230).
        item(app, ui, "Insert Caption…", "references.caption", json!({}));
    }
    if object {
        let mut ran = false;
        let _ = Menu::submenu_row(ui, tl!("Wrap Text").to_string(), |ui, _cx| {
            ran = crate::ribbon::wrap_text_items(ui, app);
        });
        if ran {
            refocus_canvas(app, ui);
        }
    }
    if craft::ui::runtime::commands::resolve(ui.ctx(), CommandRef::new("shape.fill")).enabled {
        item(app, ui, "Format Shape…", "view.formatShapePane", json!({"value": true}));
    }
    // Read Mode is read-only: a right-click on a cell may move the caret there for Copy/Lookup,
    // but must not expose table edits such as Delete Table (#10132 review, finding 4901369393).
    if app.session.sel.focus.path.cell().is_some() && !app.session.view.read_mode {
        // The table's items follow what is selected, as in Word (2019, Windows).
        let pick = table_pick(&app.session);
        rule(ui);
        let _ = Menu::submenu_row(ui, tl!("Insert").to_string(), |ui, _cx| {
            item(app, ui, "Insert Columns to the Left", "table.insertColumnLeft", json!({}));
            item(app, ui, "Insert Columns to the Right", "table.insertColumnRight", json!({}));
            item(app, ui, "Insert Rows Above", "table.insertRowAbove", json!({}));
            item(app, ui, "Insert Rows Below", "table.insertRowBelow", json!({}));
        });
        // Every Delete is there whatever is selected, as on Word's Delete button: with the caret
        // in a cell, Delete Table is how the table goes (#1198).
        let _ = Menu::submenu_row(ui, tl!("Delete").to_string(), |ui, _cx| {
            item(app, ui, "Delete Cells", "table.deleteCells", json!({}));
            item(app, ui, "Delete Columns", "table.deleteColumn", json!({}));
            item(app, ui, "Delete Rows", "table.deleteRow", json!({}));
            item(app, ui, "Delete Table", "table.deleteTable", json!({}));
        });
        if pick == TablePick::Cell {
            item(app, ui, "Split Cells", "table.split", json!({}));
        }
        if matches!(pick, TablePick::Cells | TablePick::Rows | TablePick::Columns) {
            item(app, ui, "Merge Cells", "table.merge", json!({}));
        }
        if matches!(pick, TablePick::Rows | TablePick::Columns | TablePick::Table) {
            item(app, ui, "Distribute Rows", "table.distributeRows", json!({}));
            item(app, ui, "Distribute Columns", "table.distributeColumns", json!({}));
        }
        if pick == TablePick::Table {
            let _ = Menu::submenu_row(ui, tl!("AutoFit").to_string(), |ui, _cx| {
                item(app, ui, "AutoFit Contents", "table.autofit", json!({"mode": "contents"}));
                item(app, ui, "AutoFit Window", "table.autofit", json!({"mode": "window"}));
                item(app, ui, "Fixed Column Width", "table.autofit", json!({"mode": "fixed"}));
            });
        }
        item(app, ui, "Text Direction", "table.textDirection", json!({}));
        if pick == TablePick::Table {
            item(app, ui, "Insert Caption…", "references.caption", json!({}));
        }
        item(app, ui, "Table Properties…", "table.properties", json!({}));
    }
}

/// What of a table the selection is: Word's context menu offers different table items for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TablePick {
    /// The caret or text in one cell, or that one cell.
    Cell,
    /// Cells of more than one row or column, but not whole rows or columns.
    Cells,
    Rows,
    Columns,
    Table,
}

fn table_pick(s: &wordcraft_engine::Session) -> TablePick {
    if let Some(r) = s.cell_range()
        && let Some(t) = s.doc.table(r.story, &r.table)
    {
        let all_rows = r.rows == (0, t.rows.len().saturating_sub(1));
        let all_cols = r.cols == (0, t.cols().saturating_sub(1));
        return match (all_rows, all_cols) {
            (true, true) => TablePick::Table,
            (true, false) => TablePick::Columns,
            (false, true) => TablePick::Rows,
            _ if r.cells(t).len() > 1 => TablePick::Cells,
            _ => TablePick::Cell,
        };
    }
    // Text running from one cell into another of the same table.
    match (s.sel.anchor.path.cell(), s.sel.focus.path.cell()) {
        (Some((ta, ra, ca)), Some((tb, rb, cb))) if ta == tb && (ra, ca) != (rb, cb) => TablePick::Cells,
        _ => TablePick::Cell,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wordcraft_doc::{Document, Path, Pos};
    use wordcraft_engine::{CellRange, ColumnBlock, Selection, Session};

    fn table_session() -> Session {
        let mut s = Session::new(Document::new());
        s.run("insert.table", &json!({"rows": 2, "cols": 3})).unwrap();
        s
    }

    #[test]
    fn table_pick_follows_selection() {
        let mut s = table_session();
        assert_eq!(table_pick(&s), TablePick::Cell, "caret in a cell");

        let table = s.sel.focus.path.cell().unwrap().0;
        let story = s.sel.focus.story;
        let t_idx = table.0[0];

        s.run("table.selectCell", &json!({})).unwrap();
        assert_eq!(table_pick(&s), TablePick::Cell, "single-cell selection");

        s.column = Some(ColumnBlock {
            sel: s.sel.clone(),
            anchor_x: 0.0,
            focus_x: 0.0,
            segments: Vec::new(),
            cells: Some(CellRange { story, table, rows: (0, 0), cols: (0, 1), stream: true }),
        });
        assert_eq!(table_pick(&s), TablePick::Cells, "partial-row cell range");

        s.run("table.selectRow", &json!({})).unwrap();
        assert_eq!(table_pick(&s), TablePick::Rows, "whole row selected");

        s.column = None;
        s.sel = Selection::caret(Pos::new(story, Path(vec![t_idx, 0, 0, 0]), 0));
        s.run("table.selectColumn", &json!({})).unwrap();
        assert_eq!(table_pick(&s), TablePick::Columns, "whole column selected");

        s.run("table.selectTable", &json!({})).unwrap();
        assert_eq!(table_pick(&s), TablePick::Table, "whole table selected");

        s.column = None;
        s.sel = Selection { anchor: Pos::new(story, Path(vec![t_idx, 0, 0, 0]), 0), focus: Pos::new(story, Path(vec![t_idx, 1, 2, 0]), 0) };
        assert_eq!(table_pick(&s), TablePick::Cells, "cross-cell text selection");
    }
}
