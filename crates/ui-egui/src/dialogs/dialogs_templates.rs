//! Templates and Add-ins (View › Templates) and the style Organizer (#377). Each button ends in
//! one command (`tools.attachTemplate`, `tools.detachTemplate`, `tools.linkStyles`,
//! `styles.copyFrom`, `styles.delete`, `styles.rename`), so agents get the same result without
//! the dialogs.

use craft::behavior::{ColumnWidth, EditEvent, Selection, SelectionChange, item_source::keyed};
use craft::host::PickRequest;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, CollectionEvent, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, request_rename};
use craft::ui::dialog::{Dialog, DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::display::Text;
use craft::ui::form::Field;
use craft::ui::layout::CellAlign;
use craft::ui::layout_components::{Grid, Stack};
use craft::ui::list::{List, ListRow};
use craft::ui::notices::Notice;
use craft::ui::patterns::form_dialogs::{FormCx, PathRow};
use craft::ui::runtime::env::{Env, Label};
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::style::SurfaceKind;
use egui::{Context, Ui};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::host::{Asks, DialogHooks, Filed, Settle, WordForm, open_form, open_with};
use super::styles::{action, label};
use crate::WordApp;
use crate::i18n::builtin_style_name;

const ORGANIZER_KEY: &str = "organizer";
/// The Organizer's columns: each takes what it holds, and a list holds at least `LIST_WIDTH` (a fill column takes no more
/// than its content in a dialog that sizes to its content, so an empty list was a few pixels wide).
const COLUMNS: [ColumnWidth; 3] = [ColumnWidth::Content; 3];
/// The least width of a list, in points.
const LIST_WIDTH: f32 = 200.0;
/// The rows each list shows before it scrolls.
const LIST_ROWS: u16 = 12;
/// The other file's list has its name above it, so it shows one row fewer to end level with the first.
const OTHER_ROWS: u16 = LIST_ROWS - 1;

/// The Templates and Add-ins dialog's fields.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TemplatesForm {
    pub path: String,
    /// "Automatically update document styles" (`w:linkStyles`).
    pub link: bool,
    /// The attached template when the dialog opened.
    #[serde(skip)]
    was_path: String,
    /// The link setting when the dialog opened.
    #[serde(skip)]
    was_link: bool,
}

/// Why Browse is off on a host whose pickers don't answer back to the dialog (the web's picker opens what it picks instead).
fn browse_reason(ui: &Ui) -> Option<Label> {
    let can_pick = Env::of(ui).view().host().is_some_and(|host| host.files().can_pick());
    (!can_pick).then(|| label(tl!("Pick a template on the desktop app")))
}

/// A template path row over `value`, with Browse switched off for `reason` when there is one.
fn template_row<'a>(name: Label, value: Bind<'a, String>, reason: Option<Label>) -> PathRow<'a> {
    let row = PathRow::new(name, value).pick(template_pick());
    match reason {
        Some(reason) => row.browse_reason(reason),
        None => row,
    }
}

fn template_pick() -> PickRequest {
    PickRequest::open("template")
}

impl TemplatesForm {
    pub fn read(app: &mut WordApp) -> TemplatesForm {
        let s = &app.session.doc.settings;
        let path = s.attached_template.clone().unwrap_or_default();
        TemplatesForm { was_path: path.clone(), path, link: s.link_styles, was_link: s.link_styles }
    }

    /// OK: attach (updating the styles now when they follow the template), detach, or just switch
    /// the automatic update.
    // PLAN: the sheet gives `commands(&self, app)`; the `WordForm` contract has `commands(&self)` and the form carries what it needs.
    fn commands(&self) -> Vec<(&'static str, Value)> {
        let path = self.path.trim();
        if path.is_empty() {
            if !self.was_path.trim().is_empty() {
                return vec![("tools.detachTemplate", json!({}))];
            }
            if self.link != self.was_link {
                return vec![("tools.linkStyles", json!({"value": self.link}))];
            }
            return Vec::new();
        }
        if path != self.was_path || self.link != self.was_link || self.link {
            return vec![("tools.attachTemplate", json!({"path": path, "linkStyles": self.link, "update": self.link}))];
        }
        Vec::new()
    }
}

impl WordForm for TemplatesForm {
    fn key(&self) -> &'static str {
        "templates"
    }

    fn title(&self) -> Label {
        label(tl!("Templates and Add-ins"))
    }

    fn body(&mut self, ui: &mut Ui, _: &mut FormCx<'_, '_>, _: &mut Vec<Asks>) -> bool {
        let reason = browse_reason(ui);
        let picked = Field::new(label(tl!("Document template:")))
            .show(ui, |ui, _| template_row(label(tl!("Document template:")), Bind::bound(&mut self.path), reason.clone()).show(ui).picked)
            .inner
            .flatten();
        if let Some(path) = picked {
            self.path = path;
        }
        Checkbox::new(Bind::bound(&mut self.link)).label(label(tl!("Automatically update document styles"))).show(ui);
        true
    }

    fn commands(&self) -> Vec<(String, Value)> {
        TemplatesForm::commands(self).into_iter().map(|(id, params)| (id.to_string(), params)).collect()
    }

    fn extra_buttons(&self) -> Vec<FooterButton> {
        vec![FooterButton::new(label(tl!("Organizer…")), DialogRole::Other).stays_open(true)]
    }

    fn applied(&mut self, app: &mut WordApp, filed: Filed, _outcome: Result<&[Value], &str>) {
        if matches!(filed, Filed::Extra(0)) {
            open_organizer(app, self.path.trim(), Some(dialog_id(self.key())));
        }
    }
}

/// Opens Templates and Add-ins over `parent`.
pub(crate) fn open_templates(app: &mut WordApp, parent: Option<DialogId>) -> DialogId {
    let form = TemplatesForm::read(app);
    open_form(app, parent, form)
}

/// Opens the dialog `name` (`templates` or `organizer`); `None` for another name.
pub(crate) fn open(app: &mut WordApp, name: &str, _params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    match name {
        "templates" => Some(open_templates(app, parent)),
        "organizer" => Some(open_organizer(app, "", parent)),
        _ => None,
    }
}

/// What the Organizer asks the app to do.
enum Request {
    Load(String),
    Copy,
    Export,
    Delete(String),
    Rename { style: String, name: String },
}

/// Which list the user last touched. Delete/Rename act on the document (left) only, so they must
/// not stay enabled when the focus moved to the file on the right — otherwise a click that looks
/// like it deletes the right-hand style silently deletes the left-hand one (#UI).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Side {
    #[default]
    Left,
    Right,
}

/// The Organizer: this document's styles on the left (read live), another document's or template's on the right.
pub(crate) struct OrganizerDialog {
    id: DialogId,
    /// The other file (empty: none open).
    file: String,
    /// Its styles: (name, type, built-in).
    other: Vec<(String, String, bool)>,
    /// This document's styles, refreshed by `prepare`.
    mine: Vec<Value>,
    /// Selected style id in this document.
    left: String,
    /// Selected style name in the other file.
    right: String,
    /// Last list the user selected in; gates the document-only Delete/Rename actions.
    active: Side,
    message: String,
    requests: Vec<Request>,
}

fn glyph(ty: &str) -> &'static str {
    match ty {
        "character" => "a",
        // Plain characters: the interface fonts have no glyph for the box-plus and three-bar symbols.
        "table" => "#",
        "numbering" => "1.",
        _ => "¶",
    }
}

fn text_of(x: &Value, k: &str) -> String {
    x.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

/// A previously selected style may disappear from the other file after an export folds it into
/// a linked pair. Only restore a selection the reloaded list still shows (#10125 review).
fn other_has(other: &[(String, String, bool)], name: &str) -> bool {
    other.iter().any(|(candidate, _, _)| candidate == name)
}

/// The Organizer used to show the document's raw English style names even in a translated UI.
/// Built-in names go through the same display translation as the styles pane; author styles keep
/// exactly the name they were given, in both lists.
fn display_style_name(name: &str, builtin: bool) -> Label {
    label(if builtin { builtin_style_name(name) } else { name.to_string() })
}

fn style_name_of(x: &Value) -> Label {
    let builtin = x.get("builtIn").and_then(Value::as_bool).unwrap_or(false);
    display_style_name(&text_of(x, "name"), builtin)
}

/// Opens the Organizer with `file` (the typed or attached template) on the right, over `parent` when it has one.
pub(crate) fn open_organizer(app: &mut WordApp, file: &str, parent: Option<DialogId>) -> DialogId {
    let mut dialog = OrganizerDialog::new(app, file);
    if !file.is_empty() {
        dialog.load(app, file);
    }
    open_with(app, parent, dialog, DialogHooks { prepare: Some(organizer_prepare), settle: organizer_settle })
}

impl OrganizerDialog {
    fn new(app: &mut WordApp, file: &str) -> OrganizerDialog {
        let file = if file.is_empty() { app.session.doc.settings.attached_template.clone().unwrap_or_default() } else { file.to_string() };
        OrganizerDialog {
            id: dialog_id(ORGANIZER_KEY),
            file,
            other: Vec::new(),
            mine: Vec::new(),
            left: String::new(),
            right: String::new(),
            active: Side::default(),
            message: String::new(),
            requests: Vec::new(),
        }
    }

    /// The styles of the file at `path`: (name, type, built-in).
    fn read_other(app: &mut WordApp, path: &str) -> Result<Vec<(String, String, bool)>, String> {
        let v = app.session.run("styles.organizer", &json!({"path": path})).map_err(|e| e.to_string())?;
        let list = v.get("file").and_then(|f| f.get("styles")).and_then(Value::as_array).cloned().unwrap_or_default();
        Ok(list
            .iter()
            .map(|x| (text_of(x, "name"), text_of(x, "type"), x.get("builtIn").and_then(Value::as_bool).unwrap_or(false)))
            .collect())
    }

    fn apply_loaded(&mut self, path: &str, loaded: Result<Vec<(String, String, bool)>, String>) {
        match loaded {
            Ok(other) => {
                self.other = other;
                self.file = path.to_string();
                self.right.clear();
                self.message.clear();
            }
            Err(e) => self.message = e,
        }
    }

    fn load(&mut self, app: &mut WordApp, path: &str) {
        let loaded = Self::read_other(app, path);
        self.apply_loaded(path, loaded);
    }

    /// The command Copy runs: the selected style of the other file into this document (right → left).
    fn copy_command(&self) -> (&'static str, Value) {
        ("styles.copyFrom", json!({"path": self.file, "styles": [self.right]}))
    }

    /// The command Export runs: the selected style of this document into the other file (left → right).
    fn export_command(&self) -> (&'static str, Value) {
        ("styles.copyTo", json!({"path": self.file, "styles": [self.left]}))
    }

    /// Both directions need a destination file. Copy also needs a chosen style on the right;
    /// Export needs one on the left. Keep the enable state here so the tooltip can say why.
    fn can_copy(&self) -> bool {
        !self.file.trim().is_empty() && !self.right.is_empty()
    }

    fn can_export(&self) -> bool {
        !self.file.trim().is_empty() && !self.left.is_empty()
    }

    fn direction_reason(&self, copy: bool) -> Option<Label> {
        if self.file.trim().is_empty() {
            return Some(label(tl!("Choose a template file first")));
        }
        let nothing_selected = if copy { self.right.is_empty() } else { self.left.is_empty() };
        nothing_selected.then(|| label(tl!("Select a style first")))
    }

    fn left_builtin(&self) -> bool {
        self.mine.iter().find(|x| text_of(x, "id") == self.left).is_none_or(|x| x.get("builtIn").and_then(Value::as_bool).unwrap_or(true))
    }

    /// Delete and Rename edit this document, so they are offered only while the left list is
    /// the active one. A stale left selection must not make a right-list click delete it.
    fn can_edit_document(&self) -> bool {
        self.active == Side::Left && !self.left_builtin()
    }

    fn body(&mut self, ui: &mut Ui) {
        let reason = browse_reason(ui);
        let mine_id = ui.scope_id().with("organizer_mine");
        // Three columns as the old dialog had: this document's styles, Copy / Delete / Rename, the other file's styles.
        Grid::new(&COLUMNS).cells(CellAlign::Top).show(ui, |ui, _| {
            Stack::new().show(ui, |ui, _| {
                ui.set_min_width(LIST_WIDTH);
                let mut selection = Selection::single(self.left.clone());
                let mine = &self.mine;
                let source = keyed(mine, |st| text_of(st, "id"));
                let out = List::new(label(tl!("Document")))
                    .surface(SurfaceKind::Frame)
                    .select(SelectMode::Single)
                    .selection(Bind::bound(&mut selection))
                    .rename(true)
                    .can_rename(|key: &String| {
                        mine.iter().find(|x| text_of(x, "id") == *key).is_some_and(|x| !x.get("builtIn").and_then(Value::as_bool).unwrap_or(true))
                    })
                    .id(mine_id)
                    .min_rows(LIST_ROWS)
                    .max_rows(LIST_ROWS)
                    .show_items(ui, &source, &mut |_, icx| {
                        let Some(st) = mine.get(icx.at) else { return ListRow::spacer() };
                        ListRow::new(style_name_of(st)).lead_text(label(glyph(&text_of(st, "type"))), label("¶"))
                    });
                for event in out.events {
                    match event {
                        CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } => {
                            if let Some(key) = keys.last() {
                                self.left = key.clone();
                                self.active = Side::Left;
                            }
                        }
                        CollectionEvent::Rename(EditEvent::Commit { after, .. }) => {
                            self.requests.push(Request::Rename { style: after.key, name: after.name });
                        }
                        _ => {}
                    }
                }
            });
            Stack::new().show(ui, |ui, _| {
                // Word's Organizer has two one-way arrows between the columns. Put the direction
                // in the button itself so nobody has to guess which list a click copies from.
                if action(ui, "copy", label(tl!("← Copy")), self.can_copy(), self.direction_reason(true)) {
                    self.requests.push(Request::Copy);
                }
                if action(ui, "export", label(tl!("Export →")), self.can_export(), self.direction_reason(false)) {
                    self.requests.push(Request::Export);
                }
                if action(ui, "delete", label(tl!("Delete")), self.can_edit_document(), None) {
                    self.requests.push(Request::Delete(self.left.clone()));
                }
                // The list's own rename field takes the name in place.
                if action(ui, "rename", label(tl!("Rename…")), self.can_edit_document(), None) {
                    request_rename(ui.ctx(), mine_id, &self.left);
                }
            });
            Stack::new().show(ui, |ui, _| {
                ui.set_min_width(LIST_WIDTH);
                let heading = std::path::Path::new(&self.file)
                    .file_name()
                    .map(|name| label(name.to_string_lossy().into_owned()))
                    .unwrap_or_else(|| label(tl!("Template")));
                Text::new(heading).show(ui);
                let mut selection = Selection::single(self.right.clone());
                let other = &self.other;
                let source = keyed(other, |(n, _, _)| n.clone());
                let out = List::new(label(tl!("Template")))
                    .surface(SurfaceKind::Frame)
                    .select(SelectMode::Single)
                    .selection(Bind::bound(&mut selection))
                    .id_salt("other")
                    .min_rows(OTHER_ROWS)
                    .max_rows(OTHER_ROWS)
                    .show_items(ui, &source, &mut |_, icx| {
                        let Some((n, ty, builtin)) = other.get(icx.at) else { return ListRow::spacer() };
                        ListRow::new(display_style_name(n, *builtin)).lead_text(label(glyph(ty)), label("¶"))
                    });
                for event in out.events {
                    if let CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } = event
                        && let Some(key) = keys.last()
                    {
                        self.right = key.clone();
                        self.active = Side::Right;
                    }
                }
                // Keep the row at the column's own fill width. Clamping `ui.set_width` here makes
                // Browse paint past the ui's max rect: it stays visible but egui never hits it, so
                // a click cannot open the file picker (#V1.2.8 follow-up).
                let row = template_row(label(tl!("Template")), Bind::bound(&mut self.file), reason.clone()).show(ui);
                // A committed typed path is a load request too, not only a Browse answer: keep the
                // displayed styles/selection tied to the destination that actually loaded before
                // Export uses it (#10125 finding 4901291416). Only Commit/Set count: `value()` also
                // carries in-progress `Update` events from typing, which would read a partial path
                // and show its error before the user commits (#10125 re-review).
                let typed = row.edit.committed().cloned();
                if let Some(path) = row.picked.or(typed) {
                    self.requests.push(Request::Load(path));
                }
            });
        });
        if !self.message.is_empty() {
            Notice::new(craft::theme::variant::Tone::Bad, label(&self.message)).show(ui);
        }
    }
}

impl StackDialog for OrganizerDialog {
    type Result = ();

    fn id(&self) -> DialogId {
        self.id
    }

    fn key(&self) -> Option<&str> {
        Some(ORGANIZER_KEY)
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        let close = [FooterButton::new(label(tl!("Close")), DialogRole::Cancel)];
        let shown = Dialog::new(label(tl!("Organizer"))).buttons(close).show(ui, |ui, _| self.body(ui));
        shown.output.closed.map(|_| DialogResult::Ok(()))
    }

    fn json_fields(&self) -> Option<Value> {
        Some(json!({"file": self.file, "left": self.left, "right": self.right}))
    }
}

/// Reads this document's styles live, and keeps the left selection on one that exists.
fn organizer_prepare(app: &mut WordApp, id: DialogId) {
    let mine = wordcraft_engine::cmd::templates::style_list(&app.session.doc);
    let mine = mine.as_array().cloned().unwrap_or_default();
    if let Some(d) = app.dialog_host.get_mut_by_id::<OrganizerDialog>(id) {
        if !mine.iter().any(|x| text_of(x, "id") == d.left) {
            d.left.clear();
        }
        d.mine = mine;
    }
}

/// Runs what the Organizer asked for. True once the dialog is gone.
// PLAN: assumed `DialogHooks::settle` returns true when the dialog finished and its hooks can be dropped (dg.A1, dialogs-w13).
fn organizer_settle(app: &mut WordApp, _: &Context, id: DialogId) -> Settle {
    if app.dialog_host.take_by_id::<OrganizerDialog>(id).is_some() {
        return Settle::Done;
    }
    let Some(d) = app.dialog_host.get_mut_by_id::<OrganizerDialog>(id) else { return Settle::Done };
    let requests = std::mem::take(&mut d.requests);
    for request in requests {
        let Some(d) = app.dialog_host.get_mut_by_id::<OrganizerDialog>(id) else { return Settle::Done };
        match request {
            Request::Load(path) => {
                let loaded = OrganizerDialog::read_other(app, &path);
                if let Some(d) = app.dialog_host.get_mut_by_id::<OrganizerDialog>(id) {
                    d.apply_loaded(&path, loaded);
                }
            }
            Request::Copy => {
                let (command, params) = d.copy_command();
                let r = app.run(command, params);
                // A capped copy can succeed while omitting selected styles. Keep the command
                // error authoritative, but do not turn a partial copy into a silent success
                // (#10125 full-review finding 4897521231).
                let copy_skipped = copy_skipped_message(&r);
                set_message(app, id, r);
                if let Some(message) = copy_skipped
                    && let Some(d) = app.dialog_host.get_mut_by_id::<OrganizerDialog>(id)
                {
                    d.message = message;
                }
            }
            Request::Export => {
                let (command, params) = d.export_command();
                let path = d.file.clone();
                // The left list is keyed by id, the right one by name: resolve the style we are
                // exporting to its name so the reloaded right list can select it and show the
                // result of the click. Remember the old selection as a fallback (#10125 review).
                let exported = d
                    .mine
                    .iter()
                    .find(|x| text_of(x, "id") == d.left)
                    .map(|x| text_of(x, "name"))
                    .filter(|name| !name.is_empty());
                let previous = d.right.clone();
                let r = app.run(command, params);
                // `apply_loaded` owns the reload message: it clears it on success and records a
                // read error on failure. Only an export error may replace what it recorded.
                let export_failed = r.is_err();
                let export_skipped = skipped_message(&r);
                // Read the file before taking the dialog's mutable borrow: `load` needs `app` too.
                let loaded = OrganizerDialog::read_other(app, &path);
                let reload_failed = loaded.is_err();
                if let Some(d) = app.dialog_host.get_mut_by_id::<OrganizerDialog>(id) {
                    d.apply_loaded(&path, loaded);
                    // A linked pair can fold the exported character style into its paragraph
                    // partner, hiding the old name from the reloaded list. Then keep only a
                    // selection the list still shows, so Copy never looks enabled without a row
                    // (#10125 review).
                    if !reload_failed {
                        let keep = exported
                            .filter(|name| other_has(&d.other, name))
                            .or_else(|| other_has(&d.other, &previous).then_some(previous));
                        if let Some(name) = keep {
                            d.right = name;
                        }
                    }
                    if !export_failed && let Some(message) = export_skipped {
                        append_export_notice(&mut d.message, &message, reload_failed);
                    }
                }
                if export_failed {
                    set_message(app, id, r);
                }
            }
            Request::Delete(style) => {
                let r = app.run("styles.delete", json!({"style": style}));
                if let Some(d) = app.dialog_host.get_mut_by_id::<OrganizerDialog>(id) {
                    d.left.clear();
                }
                set_message(app, id, r);
            }
            Request::Rename { style, name } => {
                let r = app.run("styles.rename", json!({"style": style, "name": name}));
                set_message(app, id, r);
            }
        }
    }
    Settle::Keep
}

/// Record a skipped-style notice after `apply_loaded` has set the reload message. The export
/// already wrote the file, so a failed reload must not hide which styles were omitted; a later
/// successful load clears the message and cannot recover the report (#10125 finding 4898788531).
fn append_export_notice(message: &mut String, notice: &str, reload_failed: bool) {
    if reload_failed {
        if !message.is_empty() {
            message.push('\n');
        }
        message.push_str(notice);
    } else {
        message.clear();
        message.push_str(notice);
    }
}

/// A successful copy/export can still skip a style whose name is taken by a different kind.
/// Reload clears the command message, so turn the report into a visible notice here.
fn skipped_message(result: &Result<Value, String>) -> Option<String> {
    skipped_names(result).map(|names| {
        let styles = names.join(", ");
        crate::i18n::fmt(tl!("Not exported: {styles}"), &[("styles", &styles)])
    })
}

/// Same report as Export, worded for a copy into the document.
fn copy_skipped_message(result: &Result<Value, String>) -> Option<String> {
    skipped_names(result).map(|names| {
        let styles = names.join(", ");
        crate::i18n::fmt(tl!("Not copied: {styles}"), &[("styles", &styles)])
    })
}

fn skipped_names(result: &Result<Value, String>) -> Option<Vec<&str>> {
    let names = result.as_ref().ok()?.get("skipped")?.as_array()?
        .iter().filter_map(Value::as_str).collect::<Vec<_>>();
    (!names.is_empty()).then_some(names)
}

fn set_message(app: &mut WordApp, id: DialogId, result: Result<Value, String>) {
    if let Some(d) = app.dialog_host.get_mut_by_id::<OrganizerDialog>(id) {
        d.message = result.err().unwrap_or_default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Services;
    use craft::host::{Picked, ScriptedFiles};
    use egui_kittest::kittest::Queryable;
    use wordcraft_engine::Session;

    /// The two buttons must remain one-way and use opposite lists; a missing file disables both.
    #[test]
    fn organizer_buttons_carry_opposite_directions() {
        let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
        let mut d = OrganizerDialog::new(&mut a, "");
        assert!(!d.can_copy(), "Copy needs a destination file");
        assert!(!d.can_export(), "Export needs a destination file");

        d.file = "House.dotx".into();
        d.left = "Heading 3".into();
        d.right = "Heading 1".into();
        assert!(d.can_copy() && d.can_export());

        let (command, params) = d.copy_command();
        assert_eq!(command, "styles.copyFrom");
        assert_eq!(params["path"], json!("House.dotx"));
        assert_eq!(params["styles"], json!(["Heading 1"]), "Copy takes the right-hand style");

        let (command, params) = d.export_command();
        assert_eq!(command, "styles.copyTo");
        assert_eq!(params["styles"], json!(["Heading 3"]), "Export takes the left-hand style");

        d.right.clear();
        assert!(!d.can_copy() && d.can_export(), "Copy has nothing on the right");
        d.right = "Heading 1".into();
        d.left.clear();
        assert!(d.can_copy() && !d.can_export(), "Export has nothing on the left");
    }

    /// Delete/Rename edit the document, so a stale left selection must not stay actionable once
    /// the user has clicked a style on the right (the file side).
    #[test]
    fn organizer_delete_rename_follow_the_active_list() {
        let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
        let id = "Memo";
        std::sync::Arc::make_mut(&mut a.session.doc.styles).upsert(wordcraft_doc::styles::Style {
            id: id.into(),
            name: id.into(),
            kind: wordcraft_doc::styles::StyleKind::Paragraph,
            ..Default::default()
        });
        let mut d = OrganizerDialog::new(&mut a, "");
        d.mine = wordcraft_engine::cmd::templates::style_list(&a.session.doc).as_array().cloned().unwrap_or_default();
        d.left = id.into();
        d.right = "Heading 1".into();

        // Left is the default focus: a custom style on the left is editable.
        assert_eq!(d.active, Side::Left);
        assert!(d.can_edit_document(), "a custom style on the left can be deleted/renamed");

        // Clicking a style on the right moves focus; the stale left selection must be protected.
        d.active = Side::Right;
        assert!(!d.can_edit_document(), "focus on the file must disable document Delete/Rename");

        // Clicking back on the left restores them.
        d.active = Side::Left;
        assert!(d.can_edit_document(), "focus back on the document restores Delete/Rename");
    }

    /// After Export the reloaded right list must show what was just written, not the old selection.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn organizer_export_selects_the_exported_style_after_reload() {
        let dir = std::env::temp_dir().join(format!("wordcraft-ui-export-select-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Target.dotx");
        let mut t = wordcraft_doc::Document::new();
        std::sync::Arc::make_mut(&mut t.styles).upsert(wordcraft_doc::styles::Style {
            id: "OldStyle".into(),
            name: "OldStyle".into(),
            kind: wordcraft_doc::styles::StyleKind::Paragraph,
            ..Default::default()
        });
        wordcraft_engine::io::save_path(&path, &t).unwrap();
        let p = path.to_string_lossy().to_string();

        let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
        std::sync::Arc::make_mut(&mut a.session.doc.styles).upsert(wordcraft_doc::styles::Style {
            id: "NewStyle".into(),
            name: "NewStyle".into(),
            kind: wordcraft_doc::styles::StyleKind::Paragraph,
            ..Default::default()
        });
        let id = open_organizer(&mut a, &p, None);
        organizer_prepare(&mut a, id);
        {
            let org = a.dialog_host.get_mut_by_id::<OrganizerDialog>(id).unwrap();
            assert!(org.other.iter().any(|(n, _, _)| n == "OldStyle"), "the target loads on the right");
            assert!(org.mine.iter().any(|x| text_of(x, "id") == "NewStyle"), "the document loads on the left");
            org.left = "NewStyle".into();
            org.right = "OldStyle".into();
            org.requests.push(Request::Export);
        }
        let _ = organizer_settle(&mut a, &egui::Context::default(), id);
        let org = a.dialog_host.get_mut_by_id::<OrganizerDialog>(id).unwrap();
        assert_eq!(org.right, "NewStyle", "the exported style is selected, not the old right-hand one");
        assert!(org.other.iter().any(|(n, _, _)| n == "NewStyle"), "the export reached the file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_successful_export_with_skipped_styles_still_shows_a_notice() {
        let report = Ok(json!({"added": [], "replaced": [], "skipped": ["Memo"]}));
        assert_eq!(skipped_message(&report).as_deref(), Some("Not exported: Memo"));
        assert_eq!(skipped_message(&Ok(json!({"skipped": []}))), None, "no notice for a clean export");
        assert_eq!(skipped_message(&Err("disk full".into())), None, "the error message stays authoritative");
    }

    #[test]
    fn a_successful_copy_with_skipped_styles_still_shows_a_notice() {
        let report = Ok(json!({"added": [], "replaced": [], "skipped": ["Memo"]}));
        assert_eq!(copy_skipped_message(&report).as_deref(), Some("Not copied: Memo"));
        assert_eq!(copy_skipped_message(&Ok(json!({"skipped": []}))), None, "no notice for a clean copy");
        assert_eq!(copy_skipped_message(&Err("disk full".into())), None, "the error message stays authoritative");
    }

    #[test]
    fn a_skipped_export_notice_survives_a_failed_reload() {
        let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
        let mut d = OrganizerDialog::new(&mut a, "");
        // `apply_loaded` owns the failed-reload message; the export notice must be appended.
        d.apply_loaded("Skip.dotx", Err("cannot read the template".into()));
        assert_eq!(d.message, "cannot read the template");
        append_export_notice(&mut d.message, "Not exported: Memo", true);
        assert!(d.message.contains("cannot read the template"), "the reload error stays authoritative");
        assert!(d.message.contains("Not exported: Memo"), "the skipped report must not be lost");

        // A successful reload clears both; only the notice remains.
        d.apply_loaded("Skip.dotx", Ok(vec![]));
        assert!(d.message.is_empty(), "a clean reload clears the previous failure");
        append_export_notice(&mut d.message, "Not exported: Memo", false);
        assert_eq!(d.message, "Not exported: Memo");
    }

    #[test]
    fn organizer_copy_keeps_notice_when_a_style_is_skipped() {
        // A same-named character style in the document makes the template's paragraph style
        // uncopyable, so the command succeeds with a nonempty `skipped` report.
        let dir = std::env::temp_dir().join(format!("wordcraft-ui-copy-skipped-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Skip.dotx");
        let mut t = wordcraft_doc::Document::new();
        std::sync::Arc::make_mut(&mut t.styles).upsert(wordcraft_doc::styles::Style {
            id: "Memo".into(),
            name: "Memo".into(),
            kind: wordcraft_doc::styles::StyleKind::Paragraph,
            ..Default::default()
        });
        wordcraft_engine::io::save_path(&path, &t).unwrap();
        let p = path.to_string_lossy().to_string();

        let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
        std::sync::Arc::make_mut(&mut a.session.doc.styles).upsert(wordcraft_doc::styles::Style {
            id: "MemoChar".into(),
            name: "Memo".into(),
            kind: wordcraft_doc::styles::StyleKind::Character,
            ..Default::default()
        });
        let mut form = TemplatesForm::read(&mut a);
        form.path = p.clone();
        for (command, params) in form.commands() {
            a.run(command, params).unwrap();
        }
        let id = open_organizer(&mut a, &p, None);
        {
            let org = a.dialog_host.get_mut_by_id::<OrganizerDialog>(id).unwrap();
            org.right = "Memo".into();
            org.requests.push(Request::Copy);
        }
        let _ = organizer_settle(&mut a, &egui::Context::default(), id);
        let org = a.dialog_host.get_mut_by_id::<OrganizerDialog>(id).unwrap();
        assert!(org.message.contains("Not copied"), "partial copy must stay visible: {:?}", org.message);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// OK attaches the typed template; the Organizer copies a style from it into the document through
    /// the command its Copy button runs.
    #[test]
    fn templates_dialog_attaches_and_organizer_copies() {
        let dir = std::env::temp_dir().join(format!("wordcraft-ui-templates-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("House.dotx");
        let mut t = wordcraft_doc::Document::new();
        std::sync::Arc::make_mut(&mut t.styles).upsert(wordcraft_doc::styles::Style {
            id: "Memo".into(),
            name: "Memo".into(),
            kind: wordcraft_doc::styles::StyleKind::Paragraph,
            ..Default::default()
        });
        wordcraft_engine::io::save_path(&path, &t).unwrap();
        let p = path.to_string_lossy().to_string();

        let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
        let mut form = TemplatesForm::read(&mut a);
        form.path = p.clone();
        for (command, params) in form.commands() {
            a.run(command, params).unwrap();
        }
        assert_eq!(a.session.doc.settings.attached_template.as_deref(), Some(p.as_str()));

        // Agents and scripts get the state, never the dialog.
        assert_eq!(a.execute("tools.templates", json!({})).unwrap()["template"], json!(p));
        assert!(a.dialog_host.open_dialogs().is_empty());

        let id = open_organizer(&mut a, &p, None);
        {
            let org = a.dialog_host.get_mut_by_id::<OrganizerDialog>(id).unwrap();
            assert!(org.other.iter().any(|(n, _, _)| n == "Memo"), "{:?}", org.other);
            org.right = "Memo".into();
            org.requests.push(Request::Copy);
        }
        assert!(a.session.doc.styles.get("Memo").is_none());
        let settled = organizer_settle(&mut a, &egui::Context::default(), id);
        assert_eq!(settled, Settle::Keep, "the organizer stays open after a copy");
        assert!(a.session.doc.styles.get("Memo").is_some(), "the settler runs styles.copyFrom");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn organizer_list_folds_a_linked_character_twin() {
        let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
        let mut para = wordcraft_doc::Style {
            id: "MyHead".into(),
            name: "My Head".into(),
            kind: wordcraft_doc::StyleKind::Paragraph,
            ..Default::default()
        };
        para.linked = Some("MyHeadChar".into());
        let mut twin = wordcraft_doc::Style {
            id: "MyHeadChar".into(),
            name: "My Head 字符".into(),
            kind: wordcraft_doc::StyleKind::Character,
            ..Default::default()
        };
        twin.linked = Some("MyHead".into());
        std::sync::Arc::make_mut(&mut a.session.doc.styles).styles.extend([para, twin]);
        let listed = a.session.run("styles.organizer", &json!({})).unwrap();
        let names: Vec<&str> = listed["document"].as_array().unwrap().iter().filter_map(|x| x["name"].as_str()).collect();
        assert!(names.contains(&"My Head"), "the paragraph half is listed: {names:?}");
        assert!(!names.contains(&"My Head 字符"), "the linked character twin is folded, as in Word: {names:?}");
    }

    /// The Organizer's Browse must load the chosen file's styles into the right-hand list. The
    /// old app passed the pick through `dialog_pick`; the declarative `PathRow` goes through the
    /// host's file service. Drive that real path: press Browse, answer the pick, and see the list.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn organizer_browse_loads_the_picked_file_styles() {
        let dir = std::env::temp_dir().join(format!("wordcraft-ui-organizer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Other.dotx");
        let mut t = wordcraft_doc::Document::new();
        std::sync::Arc::make_mut(&mut t.styles).upsert(wordcraft_doc::styles::Style {
            id: "FromOther".into(),
            name: "FromOther".into(),
            kind: wordcraft_doc::styles::StyleKind::Paragraph,
            ..Default::default()
        });
        wordcraft_engine::io::save_path(&path, &t).unwrap();

        let files = std::sync::Arc::new(ScriptedFiles::answering([Picked::Paths(vec![path.clone()])]));
        let host = std::sync::Arc::new(craft::host::Host::builder(crate::APP).files(files.clone()).build());
        let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default()).with_host(host);
        let id = open_organizer(&mut a, "", None);
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            a,
        );
        crate::test_harness::frames(&mut h, 4);
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Browse…").click();
        crate::test_harness::frames(&mut h, 6);
        let org = h.state().dialog_host.get_by_id::<OrganizerDialog>(id).expect("the organizer stays open");
        assert_eq!(org.file, path.to_string_lossy(), "the picked path reaches the organizer");
        assert!(org.other.iter().any(|(name, _, _)| name == "FromOther"), "the right list loads the picked file's styles: {:?}", org.other);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_exported_style_hidden_by_a_linked_pair_is_no_longer_restored_as_selected() {
        let other = vec![("Paragraph Style".to_string(), "paragraph".to_string(), false)];
        assert!(other_has(&other, "Paragraph Style"));
        assert!(!other_has(&other, "Character Style"), "the folded-away style must not stay selected");
    }
}
