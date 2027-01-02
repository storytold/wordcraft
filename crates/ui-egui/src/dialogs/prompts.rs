//! The small questions: a protected file's password, the password a document is saved with,
//! discarding a recovery copy, reclaiming temporary save backups, and what to do with an
//! embedded object's file.

use craft::ui::dialog::{DialogId, DialogResult, DialogStack, PromptChoice, StackDialog, StandardPrompt, dialog_id};
use craft::ui::patterns::form_dialogs::{PasswordDialog, PasswordPurpose, Secret};
use craft::ui::runtime::env::Label;
use serde_json::{Value, json};
use wordcraft_engine::cmd::objects::EmbeddedFile;

use super::host::{DialogHooks, Keyed, Settle, open_with};
use crate::WordApp;

/// Opens `password`, `encryptPassword` or `discardRecovery` by name; `None` for any other.
/// `password` reads `name`, `then` and `params`, `discardRecovery` reads `id` and `name`.
pub(super) fn open(app: &mut WordApp, name: &str, params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    let text = |key: &str| params.get(key).and_then(Value::as_str).unwrap_or("");
    match name {
        "password" => {
            let ask = Ask::Open {
                name: text("name").to_owned(),
                then: text("then").to_owned(),
                #[cfg(not(target_arch = "wasm32"))]
                read: params.get("params").and_then(|p| app.session.retain_native_open(p)),
                params: params.get("params").cloned().unwrap_or(Value::Null),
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
    /// The password of file `name`; `then` runs again with `params` and the password.
    Open {
        name: String,
        then: String,
        params: Value,
        #[cfg(not(target_arch = "wasm32"))]
        read: Option<wordcraft_engine::cmd::file::NativeOpen>,
    },
    /// The password the document is saved with, or none to remove it.
    Encrypt,
}

/// What a finished password prompt hands back: the typed password and what it was for.
pub(super) struct PasswordReply {
    secret: Secret,
    ask: Ask,
}

/// A password prompt on the dialog host. Its fields never include the typed secret.
pub(super) struct PasswordPrompt {
    ask: Ask,
    error: Option<String>,
}

impl PasswordPrompt {
    fn key_name(&self) -> &'static str {
        match self.ask {
            Ask::Open { .. } => "password",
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
            Ask::Encrypt => PasswordPurpose::SetOrClear,
        };
        let mut dialog = PasswordDialog::new(purpose);
        if let Some(error) = &self.error {
            dialog = dialog.error(Label::from(error.clone()));
        }
        let out = dialog.show(ui);
        match (out.answer, out.closed) {
            (Some(answer), _) => Some(DialogResult::Ok(PasswordReply { secret: answer.secret, ask: self.ask.clone() })),
            (None, Some(_)) => Some(DialogResult::Cancel),
            (None, None) => None,
        }
    }

    fn json_fields(&self) -> Option<Value> {
        Some(match &self.ask {
            Ask::Open { name, then, params, .. } => json!({"name": name, "then": then, "params": params, "error": self.error}),
            Ask::Encrypt => json!({"error": self.error}),
        })
    }
}

fn open_prompt(app: &mut WordApp, parent: Option<DialogId>, ask: Ask, error: Option<String>) -> DialogId {
    open_with(app, parent, PasswordPrompt { ask, error }, DialogHooks { prepare: None, settle: settle_password })
}

/// Asks for the password of `name`; once given, `then` runs again with `params` and the password.
pub(crate) fn open_password(app: &mut WordApp, name: &str, then: &str, params: Value) -> DialogId {
    let ask = Ask::Open {
        name: name.to_owned(),
        then: then.to_owned(),
        #[cfg(not(target_arch = "wasm32"))]
        read: app.session.retain_native_open(&params),
        params,
    };
    open_prompt(app, None, ask, None)
}

fn settle_password(app: &mut WordApp, _ctx: &egui::Context, id: DialogId) -> Settle {
    let Some(result) = app.dialog_host.take_by_id::<PasswordPrompt>(id) else {
        return Settle::Keep;
    };
    let DialogResult::Ok(PasswordReply { secret, ask }) = result else {
        return Settle::Done;
    };
    match ask {
        Ask::Open {
            name,
            then,
            params,
            #[cfg(not(target_arch = "wasm32"))]
            read,
        } => {
            let mut p = params.clone();
            if let Some(o) = p.as_object_mut() {
                o.insert("password".into(), json!(secret.expose()));
            }
            // `execute`, not `run`: Save Changes was asked when the open began. The command that
            // asked runs again, so a protected template still starts a new document (#3433).
            match app.execute(&then, p) {
                Ok(_) => app.ui.backstage = false,
                Err(e) => {
                    let error = if wordcraft_engine::io::wrong_password(&e) {
                        tl!("That password isn't right. Check it (passwords are case-sensitive) and try again.").to_string()
                    } else {
                        e
                    };
                    open_prompt(
                        app,
                        None,
                        Ask::Open {
                            name,
                            then,
                            params,
                            #[cfg(not(target_arch = "wasm32"))]
                            read,
                        },
                        Some(error),
                    );
                }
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
    Settle::Done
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

/// A refused save keeps the open document and the external file intact.
pub(crate) fn open_save_conflict(app: &mut WordApp, conflict: wordcraft_engine::io::FileConflict) {
    let name = conflict.path.file_name().unwrap_or(conflict.path.as_os_str()).to_string_lossy();
    let question = crate::i18n::fmt(tl!("{name} changed or is unavailable."), &[("name", &name)]);
    let mut prompt = StandardPrompt::custom(question)
        .title(tl!("Save conflict"))
        .paragraph(tl!("Your edits are still here. Save them to a different file to keep both versions."));
    if let Some(detail) = conflict.detail.as_deref().filter(|d| !d.is_empty()) {
        prompt = prompt.paragraph(detail.to_owned());
    }
    let prompt = prompt
        .button(PromptChoice::Cancel, tl!("Keep editing"))
        .button(PromptChoice::Proceed, tl!("Save copy…"))
        .tag((app.session.document_id(), conflict));
    open_with(app, None, Keyed::new("saveConflict", prompt), DialogHooks { prepare: None, settle: settle_save_conflict });
}

fn take_save_conflict(app: &mut WordApp, id: DialogId) -> Option<Result<Value, String>> {
    let result = app.dialog_host.take_by_id::<Keyed<StandardPrompt>>(id)?;
    if let DialogResult::Ok(mut answer) = result
        && matches!(answer.choice, PromptChoice::Proceed)
        && let Some((document, conflict)) = answer.take_tag::<(u64, wordcraft_engine::io::FileConflict)>()
    {
        if app.session.document_id() != document {
            return Some(Err(tl!("The document has been replaced.").into()));
        }
        return Some(match app.pick_conflict_copy(document) {
            crate::file_dialogs::Asked::Done(r) => r,
            crate::file_dialogs::Asked::Pending => Ok(json!({"pending": "saveCopy"})),
            crate::file_dialogs::Asked::Busy => {
                open_save_conflict(app, conflict);
                Err(tl!("A file dialog is already open.").into())
            }
        });
    }
    Some(Ok(json!({"saved": false})))
}

fn settle_save_conflict(app: &mut WordApp, _: &egui::Context, id: DialogId) -> Settle {
    match take_save_conflict(app, id) {
        None => Settle::Keep,
        Some(result) => {
            if let Err(message) = result {
                app.status(message);
            }
            // A busy picker can reopen this prompt under the same id.
            Settle::Keep
        }
    }
}

pub(crate) fn answer_save_conflict(app: &mut WordApp, answer: Option<&str>) -> Result<Value, String> {
    if answer == Some("copy") && app.file_dialog_open() {
        return Err(tl!("A file dialog is already open.").into());
    }
    let id = dialog_id("saveConflict");
    let ctx = app.ctx.clone().unwrap_or_default();
    let Some(prompt) = app.dialog_host.get_mut_by_id::<Keyed<StandardPrompt>>(id) else {
        return Err("no save conflict dialog is open".into());
    };
    match answer {
        Some("cancel") => {
            app.dialog_host.cancel_by_id(&ctx, id);
        }
        Some("copy") => {
            prompt.inner_mut().set_choice(PromptChoice::Proceed);
            app.dialog_host.confirm_by_id(&ctx, id);
        }
        _ => return Err("`answer` must be copy or cancel".into()),
    }
    take_save_conflict(app, id).unwrap_or_else(|| Err("the save conflict dialog could not be answered".into()))
}
