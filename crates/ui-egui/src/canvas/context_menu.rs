use std::cell::RefCell;
use std::sync::Arc;

use craft::keymap::CommandRef;
use craft::ui::contract::overlay::Anchor;
use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _, Trigger};
use craft::ui::display::Divider;
use craft::ui::menu::{Menu, MenuItem};
use egui::{Pos2, Response, Ui, vec2};
use serde_json::{Value, json};

use super::Pos;
use crate::WordApp;

/// Where the canvas context menu opens. The framework's `ContextRequest` cannot be stored by the
/// app, so the pass's one ask is this.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ContextAsk {
    /// At a point on screen: a right click, or the equation strip's lower left corner.
    AtPointer(Pos2),
    /// Below the caret: the Menu key, Shift+F10 or `ui.contextMenu`.
    AtCaret,
}

/// Cached `open_with::openable` verdict for the embedded file shown in the open context menu (#11441).
#[derive(Clone)]
pub(crate) struct ContextOpenable {
    name: String,
    bytes: std::sync::Arc<Vec<u8>>,
    openable: bool,
}

fn embedded_openable_with(
    canvas: &mut crate::canvas::CanvasState,
    file: &wordcraft_engine::cmd::objects::EmbeddedFile,
    check: impl FnOnce(&str, &[u8]) -> bool,
) -> bool {
    if let Some(cached) = &canvas.context_openable
        && cached.name == file.name
        && std::sync::Arc::ptr_eq(&cached.bytes, &file.bytes)
    {
        return cached.openable;
    }
    let openable = check(&file.name, &file.bytes);
    canvas.context_openable = Some(ContextOpenable { name: file.name.clone(), bytes: std::sync::Arc::clone(&file.bytes), openable });
    openable
}

fn embedded_openable(canvas: &mut crate::canvas::CanvasState, file: &wordcraft_engine::cmd::objects::EmbeddedFile) -> bool {
    embedded_openable_with(canvas, file, crate::open_with::openable)
}

/// The spelling suggestions and synonyms the context menu offers for the selection or the word
/// at the caret, or with `clicked` ([`clicked_in_selection`]) for the word there.
pub(super) fn context_suggestions(app: &mut WordApp, clicked: Option<Pos>) {
    app.canvas.context_issue = app.session.run("review.suggestions", &json!({"pos": clicked})).ok().filter(|v| !v.is_null());
    // The thesaurus takes a word, not a place; without one it is the caret's.
    let word = clicked.as_ref().and_then(|at| {
        let (a, b) = wordcraft_engine::cmd::review::thesaurus_word(&app.session, at)?;
        app.session.doc.para_at(&a)?.text.get(a.off..b.off).map(str::to_string)
    });
    let synonyms = app.session.run("review.thesaurus", &json!({"word": word})).ok().and_then(|v| v.get("synonyms").cloned());
    // A word without synonyms has no row, so none can go.
    app.canvas.context_synonyms = synonyms.filter(|words| words.as_array().is_some_and(|words| !words.is_empty()));
    app.canvas.context_text = paragraph_text(app, clicked.as_ref().unwrap_or(&app.session.sel.focus));
    app.canvas.context_click = clicked;
    app.canvas.context_basis = (Arc::downgrade(&app.session.layout()), app.session.sel.clone());
}

/// The text of the paragraph at `at`.
fn paragraph_text(app: &WordApp, at: &Pos) -> Option<String> {
    app.session.doc.para_at(at).map(|para| para.text.to_string())
}

/// Takes each row out of the open menu that is no longer for the word it was looked up for: the word or its mark has
/// changed, the text of its paragraph has changed (the same place may hold another occurrence of the word), or the
/// caret, which the rows follow when no place was clicked, is in another word. The menu stays open while
/// its bar gives the page the keyboard back and while an agent works in the document, and an old row would change
/// whatever is there now.
fn drop_stale_rows(app: &mut WordApp, ui: &Ui) {
    let (layout, sel) = &app.canvas.context_basis;
    if layout.ptr_eq(&Arc::downgrade(&app.session.layout())) && *sel == app.session.sel {
        return;
    }
    let clicked = app.canvas.context_click.clone();
    // An issue has its place in it, but the same word elsewhere has the same synonyms.
    let word = |at| wordcraft_engine::cmd::review::thesaurus_word(&app.session, at);
    let elsewhere = clicked.is_none() && word(&sel.focus) != word(&app.session.sel.focus);
    // The word is told by its place and its paragraph's text: edits elsewhere may put another occurrence there.
    let replaced = paragraph_text(app, clicked.as_ref().unwrap_or(&sel.focus)) != app.canvas.context_text;
    let (issue, synonyms) = (app.canvas.context_issue.take(), app.canvas.context_synonyms.take());
    context_suggestions(app, clicked);
    app.canvas.context_issue.take_if(|now| replaced || issue.as_ref() != Some(now));
    app.canvas.context_synonyms.take_if(|now| elsewhere || replaced || synonyms.as_ref() != Some(now));
    if app.canvas.context_issue != issue || app.canvas.context_synonyms != synonyms {
        app.canvas.context_rows_went = Some(ui.ctx().cumulative_pass_nr());
    }
    ui.ctx().request_repaint();
}

/// What a right click at a point is for, with a selection.
enum Clicked {
    /// The menu is for what is selected, or for the caret's word: no click in the selection, table
    /// cells, an object, or one proofing issue exactly, as F7 selects it (a longer issue may cover it).
    Selection,
    /// The word at this place in the selection.
    Word(Pos),
    /// A selection of spaces and line breaks only: there is no word in it, so no proofing rows.
    NoWord,
}

/// Where in the text a right click at `p` landed inside the selection (on the selection's end, the
/// character before it): one that misses the selection has moved the caret there.
fn clicked_in_selection(app: &mut WordApp, p: Pos2) -> Clicked {
    let s = &mut app.session;
    if s.sel.is_collapsed() || s.cell_range().is_some() || wordcraft_engine::cmd::objects::object_selection(s).is_some() {
        return Clicked::Selection;
    }
    let (from, to) = s.sel.ordered();
    let issue = s.run("review.suggestions", &json!({})).unwrap_or_default();
    if issue["start"] == json!(from) && issue["end"] == json!(to) {
        return Clicked::Selection;
    }
    let text = s.selected_text();
    if !text.is_empty() && text.chars().all(char::is_whitespace) {
        return Clicked::NoWord;
    }
    let Some(at) = super::pos_from_screen(app, p) else { return Clicked::Selection };
    // The selection's end is also where the next word starts (a double-click takes the spaces after
    // a word): a point on the end is for the selected text before it, so step back one character
    // and then over the spaces before that, to the end of the word, but not out of the selection.
    if at == to
        && let Some(before) = app.session.doc.para_at(&at).and_then(|para| para.text.get(..at.off))
        && let Some((prev, _)) = before.char_indices().next_back()
    {
        let floor = if from.story == at.story && from.path == at.path { from.off } else { 0 };
        let end = if before.get(prev..) == Some(" ") { before.get(..prev).unwrap_or("").trim_end_matches(' ').len().max(floor) } else { prev };
        return Clicked::Word(Pos { off: end, ..at });
    }
    Clicked::Word(at)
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
    crate::i18n::proof_message(issue.get("message").and_then(|m| m.as_str()).unwrap_or(""))
}

/// Shows the canvas context menu, opened from `opener` (the page view's canvas) by `ask`; `None`
/// opens nothing new and keeps an open menu up. The open state is `CanvasState::context_menu_open`
/// and its point `CanvasState::context_menu_at`: the framework keeps an anchor only for a context
/// opening, and this menu opens by the app's one ask.
pub(crate) fn show(app: &mut WordApp, ui: &mut Ui, opener: &Response, ask: Option<ContextAsk>) {
    let mut open = app.canvas.context_menu_open;
    let rows_went = app.canvas.context_rows_went.is_some_and(|pass| pass + 1 == ui.ctx().cumulative_pass_nr());
    match ask {
        Some(ContextAsk::AtCaret) => {
            context_suggestions(app, None);
            if let Some((p, h)) = super::cursor::caret_screen(app) {
                app.canvas.context_menu_at = Some(p + vec2(0.0, h));
            }
            open = true;
        }
        Some(ContextAsk::AtPointer(p)) => {
            app.canvas.context_menu_at = Some(p);
            // The equation strip's menu is the equation's own: it has no proofing rows.
            if app.session.math.is_none() {
                match clicked_in_selection(app, p) {
                    Clicked::Word(at) => context_suggestions(app, Some(at)),
                    Clicked::Selection if wordcraft_engine::cmd::objects::selected(&app.session).is_none() => context_suggestions(app, None),
                    Clicked::Selection | Clicked::NoWord => {
                        app.canvas.context_issue = None;
                        app.canvas.context_synonyms = None;
                        app.canvas.context_click = None;
                    }
                }
            }
            open = true;
        }
        None if open => drop_stale_rows(app, ui),
        None => {}
    }
    if !open || app.modal_open() {
        app.canvas.context_menu_open = false;
        app.canvas.context_menu_at = None;
        app.canvas.context_openable = None;
        return;
    }
    let at = app.canvas.context_menu_at.unwrap_or(opener.rect.left_top());
    let menu = Menu::new(tl!("Context Menu").to_string()).opened_by(opener, Trigger::Manual).anchor(Anchor::Point(at)).open(Bind::bound(&mut open));

    if app.session.math.is_some() {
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
                if rows_went && !craft::ui::runtime::focus::has_any(ui.ctx()) {
                    // The keyboard was on a row when some of them went: the first one left gets it.
                    let ctx = ui.ctx().clone();
                    let (page, _) = craft::ui::runtime::focus::request_first_in(&ctx, || {
                        show_rows(&mut app, ui);
                        app.canvas.focused(&ctx)
                    });
                    // A row that ran in this pass gave the page the keyboard: the request for the first row came after it.
                    if page {
                        app.canvas.focus_page(&ctx);
                    }
                } else {
                    show_rows(&mut app, ui);
                }
            }
        });
    }
    app.canvas.context_menu_open = open;
    if !open {
        app.canvas.context_menu_at = None;
        app.canvas.context_openable = None;
    }
}

/// Shows the text menu's rows, all with new ids once some of them have gone. The ids follow the order of the rows, and a
/// release, a typed letter or a screen reader's click runs the row with the id it was for: with the old ids, that could be
/// another row by then.
fn show_rows(app: &mut WordApp, ui: &mut Ui) {
    let ids = egui::Id::unique(("context menu rows", app.canvas.context_rows_went));
    // Not `push_id`, which would take the rows out of the menu's flow: they would be only as wide as their text.
    craft::ui::runtime::env::with_env(ui, |env| env.id_salt = Some(ids), |ui| rows(app, ui));
}

/// A menu row for `edit.paste` that runs `WordApp::run("edit.paste", ...)` directly when the page
/// canvas has focus instead of `MenuItem::command`: `edit.paste` is linked to the framework's
/// `EditCommands::Paste`, which routes through `ViewportCommand::RequestPaste` when the page canvas
/// has focus and silently does nothing if the platform paste event never arrives or carries no text
/// (#8849). When focus returned to another control (such as a comment box), fire
/// `EditCommands::Paste` so the framework routes it to the focused text field instead of pasting
/// into the main document (#12051).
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
        if app.canvas.focused(ui.ctx()) {
            let _ = app.run("edit.paste", json!({}));
            refocus_canvas(app, ui);
        } else {
            let _ = craft::ui::runtime::commands::fire(ui.ctx(), CommandRef::new("edit.paste"), craft::ui::runtime::commands::FireSource::Menu);
        }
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
            if MenuItem::new(sgt.clone()).show(ui).ran {
                // The command changes the issue at the caret.
                let before = app.session.sel.clone();
                let moved = app
                    .canvas
                    .context_click
                    .clone()
                    .inspect(|at| app.session.set_selection(wordcraft_engine::Selection::caret(at.clone())))
                    .is_some();
                // A refused edit leaves the selection as the menu found it.
                if app.run("review.applySuggestion", json!({"text": sgt})).is_err() && moved {
                    app.session.set_selection(before);
                }
                refocus_canvas(app, ui);
            }
        }
        if issue.get("kind").and_then(|k| k.as_str()) == Some("spelling") {
            // These two can be given the word, so the selection stays. Without one the row shows the
            // command's own shortcut, which is for the word at the caret.
            let word = if app.canvas.context_click.is_some() { json!({"word": issue["text"]}) } else { json!({}) };
            item(app, ui, "Ignore All", "review.ignoreAll", word.clone());
            item(app, ui, "Add to Dictionary", "review.addToDictionary", word);
        }
        rule(ui);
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
                if MenuItem::new(w.to_string()).show(ui).ran {
                    // The word the synonyms were looked up for: quotes around it stay (#6517).
                    let at = app.canvas.context_click.as_ref().unwrap_or(&app.session.sel.focus);
                    if let Some((a, b)) = wordcraft_engine::cmd::review::thesaurus_word(&app.session, at) {
                        let before = app.session.sel.clone();
                        app.session.set_selection(wordcraft_engine::Selection { anchor: a, focus: b });
                        // A refused edit leaves the selection as the menu found it.
                        if app.run("text.insert", json!({"text": w, "raw": true})).is_err() {
                            app.session.set_selection(before);
                        }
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
    if !wordcraft_engine::cmd::fields::selected(&app.session).is_empty() {
        rule(ui);
        item(app, ui, "Update Field", "references.updateFields", json!({}));
        item(app, ui, "Edit Field…", "fields.setCode", json!({}));
        item(app, ui, "Toggle Field Codes", "fields.toggleCode", json!({}));
    } else if wordcraft_engine::cmd::references::caret_in_toc(&app.session) {
        // The TOC field sits in the table's heading; its entries are plain paragraphs.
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
        // A picture that shows an embedded object: open the file it holds in an app the user
        // picks, where this system has a chooser and the file is a document, or save it (#8823).
        if let Ok(file) = wordcraft_engine::cmd::objects::embedded_file(&app.session) {
            if crate::open_with::AVAILABLE && embedded_openable(&mut app.canvas, &file) {
                item(app, ui, "Open Embedded File With…", "ui.openEmbeddedWith", json!({}));
            }
            item(app, ui, "Save Embedded File As…", "object.saveEmbedded", json!({}));
        }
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
    if app.session.sel.focus.path.cell().is_some() {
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

    #[test]
    fn embedded_openable_caches_verdict_per_arc_and_name() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use wordcraft_engine::cmd::objects::EmbeddedFile;

        let mut payload = b"PK\x03\x04 [Content_Types].xml ".to_vec();
        payload.resize(4 * 1024 * 1024, b'x');
        let bytes = Arc::new(payload);
        let file = EmbeddedFile { part: "word/embeddings/book.xlsx".into(), name: "book.xlsx".into(), bytes: Arc::clone(&bytes) };

        let mut canvas = crate::canvas::CanvasState::default();
        let scans = AtomicUsize::new(0);
        let check = |name: &str, data: &[u8]| {
            scans.fetch_add(1, Ordering::Relaxed);
            crate::open_with::openable(name, data)
        };

        assert!(embedded_openable_with(&mut canvas, &file, check));
        assert_eq!(scans.load(Ordering::Relaxed), 1);

        // Repeated frames with the same Arc and name reuse the cached verdict without rescanning.
        for _ in 0..100 {
            assert!(embedded_openable_with(&mut canvas, &file, check));
        }
        assert_eq!(scans.load(Ordering::Relaxed), 1);

        // A different name or a different Arc invalidates the cache.
        let renamed = EmbeddedFile { part: file.part.clone(), name: "book.bin".into(), bytes: Arc::clone(&bytes) };
        assert!(!embedded_openable_with(&mut canvas, &renamed, check));
        assert_eq!(scans.load(Ordering::Relaxed), 2);

        let other_bytes = Arc::new(b"PK\x03\x04 [Content_Types].xml ".to_vec());
        let other = EmbeddedFile { part: file.part.clone(), name: "book.xlsx".into(), bytes: other_bytes };
        assert!(embedded_openable_with(&mut canvas, &other, check));
        assert_eq!(scans.load(Ordering::Relaxed), 3);

        // Clearing on menu close forces a fresh check next time.
        canvas.context_openable = None;
        assert!(embedded_openable_with(&mut canvas, &file, check));
        assert_eq!(scans.load(Ordering::Relaxed), 4);
    }
}
