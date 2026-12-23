//! Templates and Add-ins (View › Templates) and the style Organizer (#377). Each button ends in
//! one command (`tools.attachTemplate`, `tools.detachTemplate`, `tools.linkStyles`,
//! `styles.copyFrom`, `styles.delete`, `styles.rename`), so agents get the same result without
//! the dialogs.

use std::path::PathBuf;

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
use wordcraft_engine::cmd::templates::local_path;
use wordcraft_engine::file_access::{self, check_read};
use wordcraft_engine::io::{FileStamp, Password, file_stamp, needs_password, wrong_password};

use super::host::{Asks, DialogHooks, Filed, Settle, WordForm, open_form, open_with};
use super::prompts::open_organizer_password;
use super::styles::{action, label};
use crate::WordApp;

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
    Delete(String),
    Rename { style: String, name: String },
}

/// The Organizer: this document's styles on the left (read live), another document's or template's on the right.
pub(crate) struct OrganizerDialog {
    id: DialogId,
    /// The other file (empty: none open).
    file: String,
    /// Its styles: (name, type).
    other: Vec<(String, String)>,
    /// This document's styles, refreshed by `prepare`.
    mine: Vec<Value>,
    /// Selected style id in this document.
    left: String,
    /// Selected style name in the other file.
    right: String,
    message: String,
    requests: Vec<Request>,
    /// The file whose styles `other` lists.
    loaded: Option<LoadedFile>,
}

/// A file the Organizer reads.
struct LoadedFile {
    /// As `file` named it.
    path: String,
    /// Taken before reading it.
    source: FileSource,
    /// Kept in memory only, for the person's own Copy.
    password: Option<Password>,
}

impl LoadedFile {
    /// `path` as it is now, to be read without a password.
    fn new(app: &WordApp, path: &str) -> LoadedFile {
        LoadedFile { path: path.to_string(), source: file_source(app, path), password: None }
    }
}

/// The local file a path names, with its stamp; `None` when it names none.
pub(crate) type FileSource = Option<(PathBuf, Option<FileStamp>)>;

/// The local file `path` names from this document, as it is on disk now.
pub(super) fn file_source(app: &WordApp, path: &str) -> FileSource {
    local_path(path, app.session.path.as_deref()).map(|file| {
        // Not even a look at a file the engine wouldn't read (an agent's folders).
        let stamp = check_read(&file.to_string_lossy()).ok().and_then(|()| file_stamp(&file));
        (file, stamp)
    })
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

/// Opens the Organizer with `file` (the typed or attached template) on the right, over `parent` when it has one.
pub(crate) fn open_organizer(app: &mut WordApp, file: &str, parent: Option<DialogId>) -> DialogId {
    let mut dialog = OrganizerDialog::new(app, file);
    let loaded = (!file.is_empty()).then(|| (LoadedFile::new(app, file), OrganizerDialog::read_other(app, file, None)));
    let mut protected = None;
    if let Some((record, loaded)) = loaded {
        if matches!(&loaded, Err(e) if needs_password(e)) {
            protected = Some(record.source);
        } else {
            dialog.apply_loaded(record, loaded);
        }
    }
    let id = open_with(app, parent, dialog, DialogHooks { prepare: Some(organizer_prepare), settle: organizer_settle });
    if let Some(source) = protected {
        open_organizer_password(app, id, file, source);
    }
    id
}

/// Loads the protected file at `path` into the Organizer `id` with `password`, which it keeps for
/// Copy. A wrong password is returned for the prompt to ask again; other errors show in the dialog.
pub(super) fn load_protected(app: &mut WordApp, id: DialogId, path: &str, source: FileSource, password: Password) -> Result<(), String> {
    let loaded = OrganizerDialog::read_other(app, path, Some(password.as_str()));
    if let Err(e) = &loaded
        && wrong_password(e)
    {
        return Err(e.clone());
    }
    if let Some(d) = app.dialog_host.get_mut_by_id::<OrganizerDialog>(id) {
        d.apply_loaded(LoadedFile { path: path.to_string(), source, password: Some(password) }, loaded);
    }
    Ok(())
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
            message: String::new(),
            requests: Vec::new(),
            loaded: None,
        }
    }

    /// The styles of the file at `path`: (name, type).
    fn read_other(app: &mut WordApp, path: &str, password: Option<&str>) -> Result<Vec<(String, String)>, String> {
        let mut params = json!({"path": path});
        if let (Some(password), Some(o)) = (password, params.as_object_mut()) {
            o.insert("password".into(), json!(password));
        }
        let status = app.session.status.clone();
        let v = app.session.run("styles.organizer", &params).map_err(|e| e.to_string());
        // The password prompt says these itself.
        if matches!(&v, Err(e) if needs_password(e) || wrong_password(e)) {
            app.session.status = status;
        }
        let v = v?;
        let list = v.get("file").and_then(|f| f.get("styles")).and_then(Value::as_array).cloned().unwrap_or_default();
        Ok(list.iter().map(|x| (text_of(x, "name"), text_of(x, "type"))).collect())
    }

    /// Lists what was read from `file`; a failed read keeps the file listed before.
    fn apply_loaded(&mut self, file: LoadedFile, loaded: Result<Vec<(String, String)>, String>) {
        match loaded {
            Ok(other) => {
                self.other = other;
                self.file = file.path.clone();
                self.loaded = Some(file);
                self.right.clear();
                self.message.clear();
            }
            Err(e) => self.message = e,
        }
    }

    /// The command Copy runs: the selected style of the other file into this document.
    fn copy_command(&self) -> (&'static str, Value) {
        let mut params = json!({"path": self.file, "styles": [self.right]});
        // Not in an agent's folders: its Copy asks the person, who typed the password, to approve it.
        if file_access::current().is_none()
            && let Some(password) = self.loaded.as_ref().and_then(|l| l.password.as_ref())
            && let Some(o) = params.as_object_mut()
        {
            o.insert("password".into(), json!(password.as_str()));
        }
        ("styles.copyFrom", params)
    }

    fn left_builtin(&self) -> bool {
        self.mine.iter().find(|x| text_of(x, "id") == self.left).is_none_or(|x| x.get("builtIn").and_then(Value::as_bool).unwrap_or(true))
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
                        ListRow::new(label(text_of(st, "name"))).lead_text(label(glyph(&text_of(st, "type"))), label("¶"))
                    });
                for event in out.events {
                    match event {
                        CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } => {
                            if let Some(key) = keys.last() {
                                self.left = key.clone();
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
                if action(ui, "copy", label(tl!("Copy")), !self.right.is_empty(), None) {
                    self.requests.push(Request::Copy);
                }
                if action(ui, "delete", label(tl!("Delete")), !self.left_builtin(), None) {
                    self.requests.push(Request::Delete(self.left.clone()));
                }
                // The list's own rename field takes the name in place.
                if action(ui, "rename", label(tl!("Rename…")), !self.left_builtin(), None) {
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
                let source = keyed(other, |(n, _)| n.clone());
                let out = List::new(label(tl!("Template")))
                    .surface(SurfaceKind::Frame)
                    .select(SelectMode::Single)
                    .selection(Bind::bound(&mut selection))
                    .id_salt("other")
                    .min_rows(OTHER_ROWS)
                    .max_rows(OTHER_ROWS)
                    .show_items(ui, &source, &mut |_, icx| {
                        let Some((n, ty)) = other.get(icx.at) else { return ListRow::spacer() };
                        ListRow::new(label(n)).lead_text(label(glyph(ty)), label("¶"))
                    });
                for event in out.events {
                    if let CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } = event
                        && let Some(key) = keys.last()
                    {
                        self.right = key.clone();
                    }
                }
                let picked = ui
                    .scope(|ui| {
                        ui.set_width(LIST_WIDTH);
                        template_row(label(tl!("Template")), Bind::bound(&mut self.file), reason.clone()).show(ui).picked
                    })
                    .inner;
                if let Some(path) = picked {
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
        if app.dialog_host.get_mut_by_id::<OrganizerDialog>(id).is_none() {
            return Settle::Done;
        }
        match request {
            Request::Load(path) => {
                load(app, id, &path);
            }
            Request::Copy => copy(app, id),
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

/// Reads the file at `path` into the Organizer `id`, asking for its password when it is
/// protected. True when its styles are listed.
fn load(app: &mut WordApp, id: DialogId, path: &str) -> bool {
    let record = LoadedFile::new(app, path);
    let loaded = OrganizerDialog::read_other(app, path, None);
    if matches!(&loaded, Err(e) if needs_password(e)) {
        open_organizer_password(app, id, path, record.source);
        return false;
    }
    let ok = loaded.is_ok();
    if let Some(d) = app.dialog_host.get_mut_by_id::<OrganizerDialog>(id) {
        d.apply_loaded(record, loaded);
    }
    ok
}

/// Copy: only from the file that was listed. When it is another one now, or it changed on disk,
/// it is read again instead, for the style to be chosen from what it holds.
fn copy(app: &mut WordApp, id: DialogId) {
    let Some(file) = app.dialog_host.get_mut_by_id::<OrganizerDialog>(id).map(|d| d.file.clone()) else { return };
    let source = file_source(app, &file);
    // A file the folders in force refuse has no stamp to compare: that isn't a change.
    if let Some((path, _)) = &source
        && let Err(e) = check_read(&path.to_string_lossy())
    {
        set_message(app, id, Err(e));
        return;
    }
    let Some(d) = app.dialog_host.get_mut_by_id::<OrganizerDialog>(id) else { return };
    if d.loaded.as_ref().is_some_and(|l| l.path == file && l.source == source) {
        let (command, params) = d.copy_command();
        let r = app.run(command, params);
        set_message(app, id, r);
        return;
    }
    d.right.clear();
    d.other.clear();
    d.loaded = None;
    if load(app, id, &file)
        && let Some(d) = app.dialog_host.get_mut_by_id::<OrganizerDialog>(id)
    {
        d.message = tl!("The file or its contents changed, so the styles were read again. Choose the style again.").to_string();
    }
}

fn set_message(app: &mut WordApp, id: DialogId, result: Result<Value, String>) {
    if let Some(d) = app.dialog_host.get_mut_by_id::<OrganizerDialog>(id) {
        d.message = result.err().unwrap_or_default();
    }
}

#[cfg(test)]
mod tests {
    use super::super::host::testing;
    use super::*;
    use crate::Services;
    use egui_kittest::Harness;
    use wordcraft_engine::Session;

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
            assert!(org.other.iter().any(|(n, _)| n == "Memo"), "{:?}", org.other);
            org.right = "Memo".into();
            org.requests.push(Request::Copy);
        }
        assert!(a.session.doc.styles.get("Memo").is_none());
        let settled = organizer_settle(&mut a, &egui::Context::default(), id);
        assert_eq!(settled, Settle::Keep, "the organizer stays open after a copy");
        assert!(a.session.doc.styles.get("Memo").is_some(), "the settler runs styles.copyFrom");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A template with a "Memo" style, saved with the password "sesame" in its own folder.
    fn protected_template(name: &str) -> (std::path::PathBuf, String) {
        let dir = std::env::temp_dir().join(format!("wordcraft-ui-templates-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Locked.dotx");
        let mut t = wordcraft_doc::Document::new();
        std::sync::Arc::make_mut(&mut t.styles).upsert(wordcraft_doc::styles::Style {
            id: "Memo".into(),
            name: "Memo".into(),
            kind: wordcraft_doc::styles::StyleKind::Paragraph,
            ..Default::default()
        });
        wordcraft_engine::io::save_path_with(&path, &t, Some("sesame"), &Default::default()).unwrap();
        let p = path.to_string_lossy().to_string();
        (dir, p)
    }

    /// The fields of the password prompt, when it is the dialog on top.
    fn asked(h: &Harness<'_, WordApp>) -> Option<Value> {
        h.state().dialog_host.open_dialogs().pop().filter(|d| d.key.as_deref() == Some("password")).and_then(|d| d.fields)
    }

    /// Types into the prompt's focused field and presses Enter.
    fn answer(h: &mut Harness<'_, WordApp>, password: &str) {
        h.input_mut().events.push(egui::Event::Text(password.into()));
        h.run_steps(3);
        h.key_press(egui::Key::Enter);
        h.run_steps(5);
    }

    fn app() -> Harness<'static, WordApp> {
        testing::harness(WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default()))
    }

    /// #11787: OK in Templates and Add-ins on a protected template asks for its password, also
    /// after a wrong one, and attaches and updates as one undo step; Cancel changes nothing.
    /// Update Styles names the attached template, and scripts get the error, not the prompt.
    #[test]
    fn protected_template_asks_for_its_password() {
        let (dir, p) = protected_template("protected");
        let mut h = app();
        let form = TemplatesForm { path: p.clone(), link: true, ..Default::default() };
        let id = open_form(h.state_mut(), None, form);
        h.run_steps(4);
        let depth = h.state().session.undo_depth();
        testing::confirm(&mut h, id);
        h.run_steps(3);
        assert_eq!(h.state().dialog_host.open_dialogs().len(), 1, "the form closed and the prompt stayed");
        assert_eq!(asked(&h).expect("the prompt")["name"], "Locked.dotx");
        answer(&mut h, "wrong");
        assert!(asked(&h).expect("asked again")["error"].is_string());
        assert_eq!(h.state().session.doc.settings.attached_template, None);
        answer(&mut h, "sesame");
        assert!(h.state().dialog_host.is_empty());
        assert_eq!(h.state().session.doc.settings.attached_template.as_deref(), Some(p.as_str()));
        assert!(h.state().session.doc.styles.get("Memo").is_some());
        assert_eq!(h.state().session.undo_depth(), depth + 1);
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert!(h.state().session.doc.styles.get("Memo").is_none());
        assert_eq!(h.state().session.doc.settings.attached_template, None);

        h.state_mut().run("tools.attachTemplate", json!({"path": p})).unwrap();
        assert!(h.state_mut().execute("tools.updateStyles", json!({})).is_err(), "a script gets the error");
        assert!(h.state().dialog_host.is_empty());
        // Nor can it open the prompt, under a name of its choosing, for the person to answer.
        let ask = |then: &str| json!({"name": "password", "then": then, "params": {}});
        assert!(h.state_mut().execute("ui.dialog", ask("tools.updateStyles")).is_err());
        assert!(h.state_mut().execute("ui.dialog", ask("styles.organizer")).is_err());
        assert!(h.state().dialog_host.is_empty());
        h.state_mut().execute("ui.dialog", ask("file.open")).unwrap();
        h.run_steps(4);
        assert!(asked(&h).is_some());
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        h.state_mut().run("tools.updateStyles", json!({})).unwrap();
        h.run_steps(4);
        assert_eq!(asked(&h).expect("the prompt")["name"], "Locked.dotx");
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        assert!(h.state().dialog_host.is_empty());
        assert!(h.state().session.doc.styles.get("Memo").is_none(), "cancelled");

        // Another template is attached while the prompt is up: the answer changes nothing.
        h.state_mut().run("tools.updateStyles", json!({})).unwrap();
        h.run_steps(4);
        let other = dir.join("Other.dotx");
        let mut t = wordcraft_doc::Document::new();
        std::sync::Arc::make_mut(&mut t.styles).upsert(wordcraft_doc::styles::Style {
            id: "Elsewhere".into(),
            name: "Elsewhere".into(),
            kind: wordcraft_doc::styles::StyleKind::Paragraph,
            ..Default::default()
        });
        wordcraft_engine::io::save_path(&other, &t).unwrap();
        h.state_mut().execute("tools.attachTemplate", json!({"path": other.to_string_lossy()})).unwrap();
        answer(&mut h, "sesame");
        assert!(h.state().dialog_host.is_empty());
        assert!(h.state().session.doc.styles.get("Elsewhere").is_none());
        assert!(h.state().session.doc.styles.get("Memo").is_none());

        // The template is replaced on disk while the prompt is up: nothing is imported.
        h.state_mut().run("tools.attachTemplate", json!({"path": p})).unwrap();
        h.state_mut().run("tools.updateStyles", json!({})).unwrap();
        h.run_steps(4);
        assert!(asked(&h).is_some());
        wordcraft_engine::io::save_path(std::path::Path::new(&p), &t).unwrap();
        answer(&mut h, "sesame");
        assert!(h.state().dialog_host.is_empty());
        assert!(h.state().session.doc.styles.get("Elsewhere").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #11787: an attach waiting for its password doesn't undo settings made meanwhile.
    #[test]
    fn a_waiting_attach_keeps_newer_settings() {
        let (dir, p) = protected_template("waiting");
        let mut h = app();
        let meanwhile = [("tools.attachTemplate", json!({"path": "Newer.dotx"})), ("tools.linkStyles", json!({"value": true}))];
        for (command, params) in meanwhile {
            h.state_mut().run("tools.attachTemplate", json!({"path": p, "update": true})).unwrap();
            h.run_steps(4);
            h.state_mut().execute(command, params).unwrap();
            let settings = |h: &Harness<'_, WordApp>| {
                let s = &h.state().session.doc.settings;
                (s.attached_template.clone(), s.link_styles)
            };
            let newer = settings(&h);
            answer(&mut h, "sesame");
            assert!(h.state().dialog_host.is_empty(), "{command}");
            assert_eq!(settings(&h), newer, "{command}");
            assert!(h.state().session.doc.styles.get("Memo").is_none(), "{command}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #11787: a prompt opened over another one is the one that gets answered.
    #[test]
    fn a_prompt_that_replaces_another_is_answered() {
        let (dir, first) = protected_template("replaced");
        let (second_dir, second) = protected_template("replacing");
        let attach = |path: &str| json!({"path": path, "update": true});

        let mut h = app();
        h.state_mut().run("tools.attachTemplate", attach(&first)).unwrap();
        h.run_steps(4);
        h.state_mut().run("tools.attachTemplate", attach(&second)).unwrap();
        h.run_steps(4);
        answer(&mut h, "sesame");
        assert!(h.state().dialog_host.is_empty());
        assert_eq!(h.state().session.doc.settings.attached_template.as_deref(), Some(second.as_str()));

        h.state_mut().run("tools.attachTemplate", attach(&first)).unwrap();
        h.run_steps(4);
        let id = open_organizer(h.state_mut(), &second, None);
        h.run_steps(4);
        answer(&mut h, "sesame");
        assert!(asked(&h).is_none());
        let org = h.state_mut().dialog_host.get_mut_by_id::<OrganizerDialog>(id).unwrap();
        assert!(org.other.iter().any(|(n, _)| n == "Memo"), "{:?}", org.other);
        h.key_press(egui::Key::Escape);
        h.run_steps(4);

        // The document's own password prompt has another id, both ways round.
        h.state_mut().run("tools.attachTemplate", attach(&first)).unwrap();
        h.run_steps(4);
        h.state_mut().execute("ui.dialog", json!({"name": "encryptPassword"})).unwrap();
        h.run_steps(4);
        // Two empty entries, accepted, remove the password.
        answer(&mut h, "");
        assert!(h.state().dialog_host.is_empty());
        let status = format!("{:?}", h.state().status_message().expect("a status").text);
        assert!(status.contains("removed"), "{status}");
        h.state_mut().execute("ui.dialog", json!({"name": "encryptPassword"})).unwrap();
        h.run_steps(4);
        h.state_mut().run("tools.attachTemplate", attach(&first)).unwrap();
        h.run_steps(4);
        answer(&mut h, "sesame");
        assert!(h.state().dialog_host.is_empty());
        assert_eq!(h.state().session.doc.settings.attached_template.as_deref(), Some(first.as_str()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&second_dir);
    }

    /// #11787: no look at a file outside an agent's folders, which the engine wouldn't read.
    #[test]
    fn a_file_outside_the_folders_is_not_stamped() {
        use wordcraft_engine::file_access::{AutomationRoots, confine};
        let (dir, inside) = protected_template("stamped");
        let (outside_dir, outside) = protected_template("unstamped");
        let roots = AutomationRoots::new(Some(&dir), Some(&dir)).unwrap();
        let h = app();
        let stamped = |path: &str| confine(roots.as_ref(), || file_source(h.state(), path)).and_then(|(_, stamp)| stamp).is_some();
        assert!(stamped(&inside));
        assert!(!stamped(&outside));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside_dir);
    }

    /// #11787: a prompt opened in an agent's folders keeps them for its answer, and only a
    /// password error asks for one, also when a file's name reads like one.
    #[test]
    fn a_password_prompt_keeps_the_folders_it_was_opened_in() {
        use wordcraft_engine::file_access::{AutomationRoots, confine};
        let (dir, inside) = protected_template("roots");
        let (outside_dir, outside) = protected_template("roots-outside");
        let roots = AutomationRoots::new(Some(&dir), Some(&dir)).unwrap();
        let mut h = app();

        let named = outside_dir.join("this document is protected with a password.dotx").to_string_lossy().into_owned();
        let refused = confine(roots.as_ref(), || h.state_mut().run("tools.updateStyles", json!({"path": named})));
        assert!(refused.is_err());
        assert!(h.state().dialog_host.is_empty());
        confine(roots.as_ref(), || open_organizer(h.state_mut(), &named, None));
        h.run_steps(4);
        assert!(asked(&h).is_none());
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        assert!(h.state().dialog_host.is_empty());

        confine(roots.as_ref(), || h.state_mut().run("tools.updateStyles", json!({"path": inside}))).unwrap();
        h.run_steps(4);
        answer(&mut h, "sesame");
        assert!(h.state().dialog_host.is_empty());
        assert!(h.state().session.doc.styles.get("Memo").is_some());

        let ask = json!({"name": "password", "then": "file.open", "params": {"path": outside}});
        confine(roots.as_ref(), || h.state_mut().execute("ui.dialog", ask)).unwrap();
        h.run_steps(4);
        answer(&mut h, "sesame");
        assert!(h.state().dialog_host.is_empty());
        assert_eq!(h.state().session.path, None, "the file outside stays closed");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside_dir);
    }

    /// #11787: a failure another password can't mend closes the prompt and says why.
    #[test]
    fn a_failure_after_the_right_password_closes_the_prompt() {
        let (dir, p) = protected_template("failure");
        let mut h = app();
        h.state_mut().run("styles.copyFrom", json!({"path": p, "styles": ["Absent"]})).unwrap();
        h.run_steps(4);
        answer(&mut h, "sesame");
        assert!(h.state().dialog_host.is_empty());
        let status = format!("{:?}", h.state().status_message().expect("a status").text);
        assert!(status.contains("Absent"), "{status}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #11787: a relative path that names another file by the time the password is typed, because
    /// the document moved, isn't read.
    #[test]
    fn organizer_password_is_for_the_file_asked_about() {
        let (dir, p) = protected_template("asked");
        let (other_dir, _) = protected_template("moved");
        let mut h = app();
        h.state_mut().session.path = Some(dir.join("Letter.docx"));
        let name = std::path::Path::new(&p).file_name().unwrap().to_string_lossy().into_owned();
        let id = open_organizer(h.state_mut(), &name, None);
        h.run_steps(4);
        assert!(asked(&h).is_some());
        h.state_mut().session.path = Some(other_dir.join("Letter.docx"));
        answer(&mut h, "sesame");
        assert!(asked(&h).is_none());
        let org = h.state_mut().dialog_host.get_mut_by_id::<OrganizerDialog>(id).unwrap();
        assert!(org.other.is_empty(), "{:?}", org.other);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other_dir);
    }

    /// #11787: the Organizer asks for a protected file's password over itself and keeps it for
    /// Copy, which reads the file again instead when it changed on disk.
    #[test]
    fn organizer_asks_for_a_password_once() {
        let (dir, p) = protected_template("organizer");
        let (second_dir, second) = protected_template("organizer-second");
        let mut h = app();
        let status = h.state().session.status.clone();
        let id = open_organizer(h.state_mut(), &p, None);
        h.run_steps(4);
        assert!(asked(&h).is_some());
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        assert_eq!(h.state().dialog_host.open_dialogs().len(), 1, "the Organizer stays");

        h.state_mut().dialog_host.get_mut_by_id::<OrganizerDialog>(id).unwrap().requests.push(Request::Load(p.clone()));
        h.run_steps(4);
        answer(&mut h, "wrong");
        assert!(asked(&h).expect("asked again")["error"].is_string());
        answer(&mut h, "sesame");
        assert!(asked(&h).is_none());
        let fields = h.state().dialog_host.open_dialogs().pop().and_then(|d| d.fields).expect("the Organizer");
        assert!(!fields.to_string().contains("sesame"), "{fields}");
        assert_eq!(h.state().session.status, status, "the prompt handled the password errors");
        // Giving up on another file keeps this one and its password.
        h.state_mut().dialog_host.get_mut_by_id::<OrganizerDialog>(id).unwrap().requests.push(Request::Load(second));
        h.run_steps(4);
        assert!(asked(&h).is_some());
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        let org = h.state_mut().dialog_host.get_mut_by_id::<OrganizerDialog>(id).unwrap();
        assert!(org.other.iter().any(|(n, _)| n == "Memo"), "{:?}", org.other);
        org.right = "Memo".into();
        org.requests.push(Request::Copy);
        h.run_steps(4);
        assert!(asked(&h).is_none(), "no second prompt");
        assert!(h.state().session.doc.styles.get("Memo").is_some());

        h.state_mut().run("edit.undo", json!({})).unwrap();
        let mut t = wordcraft_doc::Document::new();
        for name in ["Memo", "Note"] {
            std::sync::Arc::make_mut(&mut t.styles).upsert(wordcraft_doc::styles::Style {
                id: name.into(),
                name: name.into(),
                kind: wordcraft_doc::styles::StyleKind::Paragraph,
                ..Default::default()
            });
        }
        wordcraft_engine::io::save_path(std::path::Path::new(&p), &t).unwrap();
        h.state_mut().dialog_host.get_mut_by_id::<OrganizerDialog>(id).unwrap().requests.push(Request::Copy);
        h.run_steps(4);
        assert!(h.state().session.doc.styles.get("Memo").is_none(), "nothing is copied from the changed file");
        let org = h.state_mut().dialog_host.get_mut_by_id::<OrganizerDialog>(id).unwrap();
        assert!(org.right.is_empty());
        assert!(org.other.iter().any(|(n, _)| n == "Note"), "{:?}", org.other);
        assert!(!org.message.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&second_dir);
    }

    /// #11787: a Copy in an agent's folders doesn't use the password a person typed: it asks
    /// for it, and the person's own Copy still doesn't.
    #[test]
    fn an_agents_copy_asks_for_the_persons_password() {
        use wordcraft_engine::file_access::{AutomationRoots, confine};
        let (dir, p) = protected_template("agent-copy");
        let roots = AutomationRoots::new(Some(&dir), Some(&dir)).unwrap();
        let mut h = app();
        let id = open_organizer(h.state_mut(), &p, None);
        h.run_steps(4);
        answer(&mut h, "sesame");
        let agent_copies = |h: &mut Harness<'_, WordApp>| {
            let org = h.state_mut().dialog_host.get_mut_by_id::<OrganizerDialog>(id).unwrap();
            org.right = "Memo".into();
            org.requests.push(Request::Copy);
            confine(roots.as_ref(), || organizer_settle(h.state_mut(), &egui::Context::default(), id));
            h.run_steps(4);
            assert!(h.state().session.doc.styles.get("Memo").is_none(), "nothing is imported unasked");
            assert!(asked(h).is_some());
        };

        agent_copies(&mut h);
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        h.state_mut().dialog_host.get_mut_by_id::<OrganizerDialog>(id).unwrap().requests.push(Request::Copy);
        h.run_steps(4);
        assert!(asked(&h).is_none(), "the person isn't asked again");
        assert!(h.state().session.doc.styles.get("Memo").is_some());

        // Answering the prompt approves the agent's Copy.
        h.state_mut().run("edit.undo", json!({})).unwrap();
        agent_copies(&mut h);
        answer(&mut h, "sesame");
        assert!(asked(&h).is_none());
        assert!(h.state().session.doc.styles.get("Memo").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #11787: a Copy the agent's folders refuse isn't taken for a changed file: the list, the
    /// selection and the password stay for the person.
    #[test]
    fn a_refused_copy_keeps_the_organizer_as_it_was() {
        use wordcraft_engine::file_access::{AutomationRoots, confine};
        let (dir, p) = protected_template("refused-copy");
        let (agent_dir, _) = protected_template("refused-copy-agent");
        let roots = AutomationRoots::new(Some(&agent_dir), Some(&agent_dir)).unwrap();
        let mut h = app();
        let id = open_organizer(h.state_mut(), &p, None);
        h.run_steps(4);
        answer(&mut h, "sesame");
        let org = h.state_mut().dialog_host.get_mut_by_id::<OrganizerDialog>(id).unwrap();
        org.right = "Memo".into();
        org.requests.push(Request::Copy);
        confine(roots.as_ref(), || organizer_settle(h.state_mut(), &egui::Context::default(), id));
        h.run_steps(4);
        assert!(h.state().session.doc.styles.get("Memo").is_none());
        assert!(asked(&h).is_none());
        let org = h.state_mut().dialog_host.get_mut_by_id::<OrganizerDialog>(id).unwrap();
        assert!(!org.message.is_empty());
        assert_eq!(org.right, "Memo");
        assert!(org.other.iter().any(|(n, _)| n == "Memo"), "{:?}", org.other);
        org.requests.push(Request::Copy);
        h.run_steps(4);
        assert!(asked(&h).is_none(), "the password was kept");
        assert!(h.state().session.doc.styles.get("Memo").is_some());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&agent_dir);
    }
}
