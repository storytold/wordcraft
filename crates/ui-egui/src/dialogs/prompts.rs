//! The small questions: a protected file's password, the password a document is saved with,
//! discarding a recovery copy, reclaiming temporary save backups, and what to do with an
//! embedded object's file.

use std::path::PathBuf;
use std::sync::Arc;

use craft::ui::dialog::{DialogId, DialogResult, DialogStack, PromptChoice, StackDialog, StandardPrompt, dialog_id};
use craft::ui::patterns::form_dialogs::{PasswordDialog, PasswordPurpose, Secret};
use craft::ui::runtime::env::Label;
use serde_json::{Value, json};
use wordcraft_engine::cmd::objects::EmbeddedFile;
use wordcraft_engine::cmd::templates::local_path;
use wordcraft_engine::file_access::{self, AutomationRoots};
use wordcraft_engine::io::Password;

use super::dialogs_templates::{FileSource, file_source, load_protected};
use super::host::{DialogHooks, Keyed, Settle, open_with};
use crate::WordApp;

/// Opens `password`, `encryptPassword` or `discardRecovery` by name; `None` for any other.
/// `password` reads `name`, `then` and `params`, `discardRecovery` reads `id` and `name`.
/// `password` is `None` for a `then` that reads another file's styles: into the document (only
/// [`open_password`] asks for those, so the prompt names the file that is read), or for the
/// Organizer's query, which takes a password only from the Organizer's own prompt.
pub(super) fn open(app: &mut WordApp, name: &str, params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    let text = |key: &str| params.get(key).and_then(Value::as_str).unwrap_or("");
    match name {
        "password" if !reads_styles(text("then")) && text("then") != "styles.organizer" => {
            let ask = Ask::Open {
                name: text("name").to_owned(),
                then: text("then").to_owned(),
                params: params.get("params").cloned().unwrap_or(Value::Null),
                source: None,
            };
            Some(open_prompt(app, parent, ask, None))
        }
        "encryptPassword" => Some(open_prompt(app, parent, Ask::Encrypt, None)),
        "discardRecovery" if !text("id").is_empty() => Some(open_discard_recovery(app, text("id"), text("name"))),
        "reclaimBackups" => Some(open_reclaim_backups(app, params.get("count").and_then(Value::as_u64).unwrap_or(0))),
        _ => None,
    }
}

/// What a password prompt is for.
#[derive(Clone)]
enum Ask {
    /// The password of file `name`; `then` runs again with `params` and the password, if
    /// `source` is still what it was.
    Open { name: String, then: String, params: Value, source: Option<Source> },
    /// The password of the file at `path`, which the Organizer `organizer` is loading, if it is
    /// still the `source` it was.
    Organizer { organizer: DialogId, path: String, source: FileSource },
    /// The password the document is saved with, or none to remove it.
    Encrypt,
}

/// What a command that reads another file's styles was asked about: it runs again, once the
/// password is given, only if all of this is as it was.
#[derive(Clone, PartialEq)]
pub(crate) struct Source {
    /// The document the styles go into.
    document: u64,
    /// The file they come from, as it was on disk.
    file: FileSource,
    /// The attachment settings (`attached_template`, `link_styles`) `tools.attachTemplate`
    /// replaces; `None` for the other commands.
    replaces: Option<(Option<String>, bool)>,
}

/// Does `command` read another file's styles into the open document?
pub(crate) fn reads_styles(command: &str) -> bool {
    matches!(command, "tools.attachTemplate" | "tools.updateStyles" | "styles.copyFrom")
}

/// The [`Source`] of `then` as it would run now with `params`; `None` for a command that reads no
/// other file's styles: one that opens a file, or an attach that doesn't `update`.
pub(crate) fn source_of(app: &WordApp, then: &str, params: &Value) -> Option<Source> {
    let attaches = then == "tools.attachTemplate";
    if !reads_styles(then) || (attaches && !wordcraft_engine::p::bool(params, "update").unwrap_or(false)) {
        return None;
    }
    // `tools.updateStyles` without a `path` reads the attached template.
    let attached = app.session.doc.settings.attached_template.as_deref().filter(|_| then == "tools.updateStyles");
    let path = params.get("path").and_then(Value::as_str).or(attached).unwrap_or("");
    // With the bytes given (`data`), no file is read.
    let file = if params.get("data").is_some_and(Value::is_string) { None } else { file_source(app, path) };
    let settings = &app.session.doc.settings;
    let replaces = attaches.then(|| (settings.attached_template.clone(), settings.link_styles));
    Some(Source { document: app.session.document_id(), file, replaces })
}

/// What a finished password prompt hands back: the typed password and what it was for.
pub(super) struct PasswordReply {
    secret: Secret,
    ask: Ask,
    roots: Option<Arc<AutomationRoots>>,
}

/// A password prompt on the dialog host. Its fields never include the typed secret.
pub(super) struct PasswordPrompt {
    ask: Ask,
    error: Option<String>,
    /// The folders in force when it was opened, which its answer keeps (an agent's request: the
    /// answer arrives with nothing in force).
    roots: Option<Arc<AutomationRoots>>,
}

impl PasswordPrompt {
    fn key_name(&self) -> &'static str {
        match self.ask {
            Ask::Open { .. } | Ask::Organizer { .. } => "password",
            Ask::Encrypt => "encryptPassword",
        }
    }
}

impl StackDialog for PasswordPrompt {
    type Result = PasswordReply;

    fn id(&self) -> DialogId {
        dialog_id(self.key_name())
    }

    fn key(&self) -> Option<&str> {
        Some(self.key_name())
    }

    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<PasswordReply>> {
        let purpose = match &self.ask {
            Ask::Open { name, .. } => PasswordPurpose::open(name.clone()),
            Ask::Organizer { path, .. } => PasswordPurpose::open(file_label(path)),
            Ask::Encrypt => PasswordPurpose::SetOrClear,
        };
        let mut dialog = PasswordDialog::new(purpose);
        if let Some(error) = &self.error {
            dialog = dialog.error(Label::from(error.clone()));
        }
        let out = dialog.show(ui);
        match (out.answer, out.closed) {
            (Some(answer), _) => Some(DialogResult::Ok(PasswordReply { secret: answer.secret, ask: self.ask.clone(), roots: self.roots.clone() })),
            (None, Some(_)) => Some(DialogResult::Cancel),
            (None, None) => None,
        }
    }

    fn json_fields(&self) -> Option<Value> {
        Some(match &self.ask {
            Ask::Open { name, then, params, .. } => json!({"name": name, "then": then, "params": params, "error": self.error}),
            Ask::Organizer { path, .. } => json!({"name": file_label(path), "path": path, "error": self.error}),
            Ask::Encrypt => json!({"error": self.error}),
        })
    }
}

fn open_prompt(app: &mut WordApp, parent: Option<DialogId>, ask: Ask, error: Option<String>) -> DialogId {
    open_with(app, parent, PasswordPrompt { ask, error, roots: file_access::current() }, DialogHooks { prepare: None, settle: settle_password })
}

/// Asks for the password of `name`; once given, `then` runs again with `params` and the password.
/// `source` is [`source_of`] them, taken before the read that needs the password.
pub(crate) fn open_password(app: &mut WordApp, name: &str, then: &str, params: Value, source: Option<Source>) -> DialogId {
    let ask = Ask::Open { name: name.to_owned(), then: then.to_owned(), params, source };
    open_prompt(app, None, ask, None)
}

/// The file name the prompt shows for `path` (a path or `file:` URL).
pub(crate) fn file_label(path: &str) -> String {
    // A network path isn't resolved (it is never read), but still names its file.
    let file = local_path(path, None).unwrap_or_else(|| PathBuf::from(path));
    file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_owned())
}

/// Asks, over the Organizer `organizer`, for the password of the file at `path` it is loading.
pub(super) fn open_organizer_password(app: &mut WordApp, organizer: DialogId, path: &str, source: FileSource) -> DialogId {
    open_prompt(app, Some(organizer), Ask::Organizer { organizer, path: path.to_owned(), source }, None)
}

fn wrong_password_message() -> String {
    tl!("That password isn't right. Check it (passwords are case-sensitive) and try again.").to_string()
}

/// Ends a prompt whose template or document is no longer the one it asked for.
fn refuse_changed_source(app: &mut WordApp) {
    app.status(tl!("The template or document changed while the password was being asked for, so nothing was changed. Try again."));
}

fn settle_password(app: &mut WordApp, _ctx: &egui::Context, id: DialogId) -> Settle {
    let Some(result) = app.dialog_host.take_by_id::<PasswordPrompt>(id) else {
        return Settle::Keep;
    };
    if let DialogResult::Ok(PasswordReply { secret, ask, roots }) = result {
        file_access::confine(roots.as_ref(), || answer_password(app, secret, ask));
    }
    // A prompt opened again after a wrong password, or over this one (whose result is then a
    // Cancel), has the same id and so shares its hooks: keep them while one is open, or
    // `host::settle` drops them and its answer is never taken.
    if app.dialog_host.get_mut_by_id::<PasswordPrompt>(id).is_some() { Settle::Keep } else { Settle::Done }
}

/// Does what the prompt asked `ask`'s password for.
fn answer_password(app: &mut WordApp, secret: Secret, ask: Ask) {
    match ask {
        Ask::Open { name, then, params, source } => {
            if source_of(app, &then, &params) != source {
                refuse_changed_source(app);
                return;
            }
            let mut p = params.clone();
            if let Some(o) = p.as_object_mut() {
                o.insert("password".into(), json!(secret.expose()));
            }
            // `execute`, not `run`: Save Changes was asked when the open began. The command that
            // asked runs again, so a protected template still starts a new document (#3433).
            match app.execute(&then, p) {
                Ok(_) => app.ui.backstage = false,
                Err(e) if wordcraft_engine::io::wrong_password(&e) => {
                    open_prompt(app, None, Ask::Open { name, then, params, source }, Some(wrong_password_message()));
                }
                // Another password won't help. `execute` put the error on the status bar; a
                // failed open also names the file (#1103), where Backstage doesn't hide it.
                Err(e) => {
                    if matches!(then.as_str(), "file.open" | "file.newFromTemplate") {
                        let path = params.get("path").and_then(Value::as_str).unwrap_or("");
                        app.report_open_failure(path, &e);
                        app.ui.backstage = false;
                    }
                }
            }
        }
        Ask::Organizer { organizer, path, source } => {
            if file_source(app, &path) != source {
                refuse_changed_source(app);
                return;
            }
            let password = Password::new(secret.expose());
            if let Err(e) = load_protected(app, organizer, &path, source.clone(), password)
                && wordcraft_engine::io::wrong_password(&e)
            {
                open_prompt(app, Some(organizer), Ask::Organizer { organizer, path, source }, Some(wrong_password_message()));
            }
        }
        Ask::Encrypt => {
            let cleared = secret.expose().is_empty();
            let password = if cleared { Value::Null } else { json!(secret.expose()) };
            match app.run("file.encrypt", json!({"password": password})) {
                Ok(_) => app.status(if cleared {
                    tl!("The password is removed. Save the document to keep the change.")
                } else {
                    tl!("The document will be saved with a password. Save it to protect it.")
                }),
                Err(e) => {
                    open_prompt(app, None, Ask::Encrypt, Some(e));
                }
            }
        }
    }
}

/// Asks whether to discard recovery copy `id` of the document called `name`.
pub(crate) fn open_discard_recovery(app: &mut WordApp, id: &str, name: &str) -> DialogId {
    let prompt = StandardPrompt::custom(crate::i18n::fmt(tl!("Discard the recovery copy of {name}?"), &[("name", name)]))
        .title(tl!("Discard recovery copy"))
        .paragraph(tl!("This cannot be undone. Your original file stays unchanged."))
        .button(PromptChoice::Proceed, tl!("Discard"))
        .button(PromptChoice::Cancel, tl!("Cancel"))
        .instance(id.to_owned())
        .tag(id.to_owned());
    open_with(app, None, Keyed::new("discardRecovery", prompt), DialogHooks { prepare: None, settle: settle_discard })
}

/// Confirm an explicit export without adopting the lossy copy as the document's own file.
pub(crate) fn open_radio_export(app: &mut WordApp, path: String) -> DialogId {
    let document = app.session.document_id();
    let revision = app.session.rev();
    let prompt = StandardPrompt::custom(tl!("Radio choices will become locked labels in the Word copy."))
        .title(tl!("Export radio choices"))
        .paragraph(tl!("Save as ODT to keep the radio groups editable."))
        .button(PromptChoice::Proceed, tl!("Export copy"))
        .button(PromptChoice::Cancel, tl!("Cancel"))
        .tag((document, revision, path));
    open_with(app, None, Keyed::new("exportRadioChoices", prompt), DialogHooks { prepare: None, settle: settle_radio_export })
}

fn settle_radio_export(app: &mut WordApp, _ctx: &egui::Context, id: DialogId) -> Settle {
    let Some(result) = app.dialog_host.take_by_id::<Keyed<StandardPrompt>>(id) else {
        return Settle::Keep;
    };
    if let DialogResult::Ok(mut answer) = result
        && matches!(answer.choice, PromptChoice::Proceed)
        && let Some((document, revision, path)) = answer.take_tag::<(u64, u64, String)>()
    {
        app.finish_radio_export(document, revision, path);
    }
    Settle::Done
}

/// The open discard-recovery prompt, for `ui.recoveryDiscard {answer}` to answer through the host.
pub(crate) fn pending_discard_recovery(app: &WordApp) -> Option<DialogId> {
    // PLAN: assumed `OpenDialog { id: DialogId, key: Option<String> }` (`open_dialogs()`).
    app.dialog_host.open_dialogs().into_iter().find(|d| d.key.as_deref() == Some("discardRecovery")).map(|d| d.id)
}

/// The only code that runs `file.recover {discard}`; the recovery id is the prompt's tag.
fn settle_discard(app: &mut WordApp, _ctx: &egui::Context, id: DialogId) -> Settle {
    let Some(result) = app.dialog_host.take_by_id::<Keyed<StandardPrompt>>(id) else {
        return Settle::Keep;
    };
    if let DialogResult::Ok(mut answer) = result
        && matches!(answer.choice, PromptChoice::Proceed)
        && let Some(recovery) = answer.take_tag::<String>()
        && let Err(e) = app.execute("file.recover", json!({"discard": recovery}))
    {
        app.status(e);
    }
    Settle::Done
}

/// Asks whether to delete the `count` previous versions that saves keep beside their documents.
pub(crate) fn open_reclaim_backups(app: &mut WordApp, count: u64) -> DialogId {
    let prompt = StandardPrompt::custom(tl!("Reclaim temporary save backups?"))
        .title(tl!("Reclaim temporary save backups"))
        .paragraph(crate::i18n::fmt(
            tl!("{count} previous versions kept beside your documents will be deleted permanently. The saved documents themselves are not touched."),
            &[("count", &count.to_string())],
        ))
        .button(PromptChoice::Proceed, tl!("Reclaim"))
        .button(PromptChoice::Cancel, tl!("Cancel"));
    open_with(app, None, Keyed::new("reclaimBackups", prompt), DialogHooks { prepare: None, settle: settle_reclaim })
}

/// The open reclaim prompt, for `ui.recoveryReclaim {answer}` to answer through the host.
pub(crate) fn pending_reclaim_backups(app: &WordApp) -> Option<DialogId> {
    app.dialog_host.open_dialogs().into_iter().find(|d| d.key.as_deref() == Some("reclaimBackups")).map(|d| d.id)
}

/// The only code that runs `file.recover {reclaimBackups}`.
fn settle_reclaim(app: &mut WordApp, _ctx: &egui::Context, id: DialogId) -> Settle {
    let Some(result) = app.dialog_host.take_by_id::<Keyed<StandardPrompt>>(id) else {
        return Settle::Keep;
    };
    if let DialogResult::Ok(answer) = result
        && matches!(answer.choice, PromptChoice::Proceed)
        && let Err(e) = app.execute("file.recover", json!({"reclaimBackups": true}))
    {
        app.status(e);
    }
    Settle::Done
}

/// What a double-click on an embedded object asks (#8823): open its file in an app the user picks
/// in the system's chooser, or save a copy. The file is taken now, so the answer acts on this
/// object even if the selection moves while the question is open.
pub(crate) fn open_embedded_file(app: &mut WordApp, file: EmbeddedFile) -> DialogId {
    let name = file.name.clone();
    let mut prompt = StandardPrompt::custom(crate::i18n::fmt(tl!("This object holds {name}."), &[("name", &name)])).title(tl!("Embedded file"));
    prompt = if !crate::open_with::AVAILABLE {
        prompt
            .paragraph(tl!("Opening embedded files isn't available on this system yet. You can save a copy."))
            .default_choice(PromptChoice::Alternate)
    } else if !crate::open_with::openable(&name, &file.bytes) {
        prompt.paragraph(tl!("This kind of file can only be saved, not opened from the document.")).default_choice(PromptChoice::Alternate)
    } else {
        prompt
            .paragraph(tl!("Open With shows your system's list of apps to choose from. Save As saves a copy."))
            .button(PromptChoice::Proceed, tl!("Open With…"))
    };
    let prompt = prompt.button(PromptChoice::Alternate, tl!("Save As…")).button(PromptChoice::Cancel, tl!("Cancel")).tag(file);
    open_with(app, None, Keyed::new("embeddedFile", prompt), DialogHooks { prepare: None, settle: settle_embedded })
}

/// The open embedded-file question, for `ui.embeddedFile {answer}` to answer through the host.
pub(crate) fn pending_embedded_file(app: &WordApp) -> Option<DialogId> {
    app.dialog_host.open_dialogs().into_iter().find(|d| d.key.as_deref() == Some("embeddedFile")).map(|d| d.id)
}

fn settle_embedded(app: &mut WordApp, _ctx: &egui::Context, id: DialogId) -> Settle {
    let Some(result) = app.dialog_host.take_by_id::<Keyed<StandardPrompt>>(id) else {
        return Settle::Keep;
    };
    let DialogResult::Ok(mut answer) = result else { return Settle::Done };
    let Some(file) = answer.take_tag::<EmbeddedFile>() else { return Settle::Done };
    match answer.choice {
        PromptChoice::Proceed => {
            let _ = app.open_embedded_with(file);
        }
        PromptChoice::Alternate => app.save_embedded_file_dialog(file),
        _ => {}
    }
    Settle::Done
}

#[cfg(test)]
mod tests {
    use super::file_label;

    #[test]
    fn a_network_path_is_labelled_with_its_file_name() {
        assert_eq!(file_label("//srv/share/Report.docx"), "Report.docx");
    }
}
