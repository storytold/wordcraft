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
                backing: None,
                name: text("name").to_owned(),
                then: text("then").to_owned(),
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
    Open { name: String, then: String, params: Value, backing: Option<std::path::PathBuf> },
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

    #[cfg(test)]
    fn confirm(&mut self, ctx: &egui::Context) -> Option<PasswordReply> {
        let text = ctx.data_mut(|data| data.remove_temp::<String>(self.id()))?;
        Some(PasswordReply { secret: Secret::new(text), ask: self.ask.clone() })
    }

    fn json_fields(&self) -> Option<Value> {
        Some(match &self.ask {
            Ask::Open { name, then, params, .. } => json!({"name": name, "then": then, "params": params, "error": self.error}),
            Ask::Encrypt => json!({"error": self.error}),
        })
    }
}

fn open_prompt(app: &mut WordApp, parent: Option<DialogId>, ask: Ask, error: Option<String>) -> DialogId {
    // Cancelling a newer prompt must never revive a superseded background open.
    #[cfg(not(target_arch = "wasm32"))]
    if matches!(ask, Ask::Open { .. }) {
        app.native_open = None;
    }
    open_with(app, parent, PasswordPrompt { ask, error }, DialogHooks { prepare: None, settle: settle_password })
}

impl WordApp {
    /// Keep a non-Unicode platform path with the password request, never in command JSON.
    pub fn open_native_bytes(&mut self, path: &std::path::Path, data: &str) -> Result<Value, String> {
        let name = path.to_string_lossy();
        let result = self.open_from_platform(&name, Some(data))?;
        if !crate::documents::is_word_template(&name) {
            match result.get("pending").and_then(Value::as_str) {
                // Platform startup runs before the first UI frame and must return
                // with the document ready for the next command-line file.
                #[cfg(not(target_arch = "wasm32"))]
                None => finish_native_open(self, path.to_owned(), wordcraft_engine::io::verify_native_data(path, data)),
                #[cfg(target_arch = "wasm32")]
                None => self.session.restore_backing_path(path.to_owned()),
                Some("password") => {
                    let prompt = self.dialog_host.get_mut_by_id::<PasswordPrompt>(dialog_id("password"));
                    let Some(PasswordPrompt { ask: Ask::Open { backing, .. }, .. }) = prompt else {
                        return Err(tl!("The password prompt is no longer available.").to_string());
                    };
                    *backing = Some(path.to_owned());
                }
                Some(_) => {}
            }
        }
        Ok(result)
    }
}

/// Asks for the password of `name`; once given, `then` runs again with `params` and the password.
pub(crate) fn open_password(app: &mut WordApp, name: &str, then: &str, params: Value) -> DialogId {
    open_prompt(app, None, Ask::Open { name: name.to_owned(), then: then.to_owned(), params, backing: None }, None)
}

#[cfg(target_arch = "wasm32")]
pub(crate) type NativeOpen = ();

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct NativeOpen {
    document: u64,
    revision: u64,
    password_revision: u64,
    path: std::path::PathBuf,
    // Only the pre-decode check needs a secret. It never goes to the worker.
    password: Option<Secret>,
    roots: Option<std::sync::Arc<wordcraft_engine::file_access::AutomationRoots>>,
    pub(crate) check: NativeCheck,
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) enum NativeCheck {
    Running(std::thread::JoinHandle<(Value, Option<wordcraft_engine::io::NativeVersion>)>),
    Deferred(Value),
}

#[cfg(not(target_arch = "wasm32"))]
impl NativeCheck {
    pub(crate) fn is_finished(&self) -> bool {
        match self {
            Self::Running(worker) => worker.is_finished(),
            Self::Deferred(_) => true,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn native_check_failed(app: &mut WordApp, decoded: bool) {
    if decoded && app.session.path.is_none() {
        app.status_long(tl!("The file could not be checked. Use Save As to save this document under a new name."));
    } else {
        app.status(tl!("The file could not be checked.").to_string());
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn check_native_open(app: &mut WordApp, ctx: &egui::Context, path: std::path::PathBuf, params: Value, password: Option<Secret>) {
    use wordcraft_engine::file_access;
    let roots = file_access::current();
    let scope = roots.clone();
    let source = path.clone();
    let worker = std::thread::Builder::new().spawn(move || {
        let version = file_access::confine(scope.as_ref(), || {
            params.get("data").and_then(Value::as_str).and_then(|data| wordcraft_engine::io::verify_native_data(&source, data))
        });
        (params, version)
    });
    let Ok(check) = worker else {
        native_check_failed(app, password.is_none());
        return;
    };
    app.native_open = Some(NativeOpen {
        document: app.session.document_id(),
        revision: app.session.rev(),
        password_revision: app.session.password_rev(),
        path,
        password,
        roots,
        check: NativeCheck::Running(check),
    });
    ctx.request_repaint();
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn poll_native_open(app: &mut WordApp, ctx: &egui::Context) {
    let Some(mut pending) = app.native_open.take() else { return };
    if !pending.check.is_finished() {
        app.native_open = Some(pending);
        ctx.request_repaint_after(std::time::Duration::from_millis(25));
        return;
    }
    if app.session.document_id() != pending.document {
        if pending.password.is_some() {
            app.status_long(tl!("The active document changed while checking the file. Open the file again."));
        } else if app.session.is_open(pending.document) {
            app.status_long(tl!("The active document changed while checking the file. Use Save As for the opened document."));
        }
        return;
    }
    if app.dialog_host.get::<PasswordPrompt>().is_some() {
        // Never park a Windows write-denying handle behind a modal prompt.
        // Keep only the input and verify again after cancellation.
        if let NativeCheck::Running(worker) = pending.check {
            let Ok((params, _)) = worker.join() else {
                native_check_failed(app, pending.password.is_none());
                return;
            };
            pending.check = NativeCheck::Deferred(params);
        }
        app.native_open = Some(pending);
        return;
    }
    // Widget typing precedes the periodic Markdown apply and revision bump.
    let editing_source = pending.password.is_some() && app.session.md_source.as_ref().is_some_and(|source| source.is_pending());
    if editing_source || app.session.rev() != pending.revision || app.session.password_rev() != pending.password_revision {
        if pending.password.is_some() {
            app.status_long(tl!("The document changed while checking the file. Open the file again."));
        } else if app.session.path.is_none() {
            app.status_long(tl!("The document changed while checking the file. Use Save As to choose a destination."));
        }
        return;
    }
    let NativeOpen { path, password, roots, check, .. } = pending;
    let worker = match check {
        NativeCheck::Deferred(params) => {
            wordcraft_engine::file_access::confine(roots.as_ref(), || check_native_open(app, ctx, path, params, password));
            return;
        }
        NativeCheck::Running(worker) => worker,
    };
    let Ok((params, version)) = worker.join() else {
        native_check_failed(app, password.is_none());
        return;
    };
    wordcraft_engine::file_access::confine(roots.as_ref(), || {
        let version = version.filter(|v| v.matches(&path));
        let Some(secret) = password else {
            // A Save As while verification ran already chose a destination.
            if app.session.path.is_none() {
                finish_native_open(app, path, version);
            }
            return;
        };
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if version.is_none() {
            app.report_open_failure(&name, tl!("The file changed or is no longer available. Open it again."));
            return;
        }
        retry_open(app, ctx, Ask::Open { name, then: "file.open".into(), params, backing: Some(path) }, secret);
    });
}

#[cfg(not(target_arch = "wasm32"))]
fn finish_native_open(app: &mut WordApp, path: std::path::PathBuf, version: Option<wordcraft_engine::io::NativeVersion>) {
    if let Some(version) = version {
        app.session.disk_stamp = Some(version.stamp());
        app.session.restore_backing_path(path);
        app.session.dirty = app.session.md_source.as_ref().is_some_and(|source| source.is_pending());
    } else {
        // Also guard immediate (non-password) opens. The unverified name is
        // never a default save destination, even while protecting its aliases.
        app.session.pending_native_source = Some(path);
        app.session.path = None;
        app.session.disk_stamp = None;
        app.session.dirty = true;
        app.status(tl!("The file changed while opening. Save this document under a new name.").to_string());
    }
}

fn settle_password(app: &mut WordApp, _ctx: &egui::Context, id: DialogId) -> Settle {
    let Some(result) = app.dialog_host.take_by_id::<PasswordPrompt>(id) else {
        return Settle::Keep;
    };
    let DialogResult::Ok(PasswordReply { secret, ask }) = result else {
        return Settle::Done;
    };
    #[cfg(not(target_arch = "wasm32"))]
    if let Ask::Open { backing: Some(path), params, .. } = ask {
        check_native_open(app, _ctx, path, params, Some(secret));
        return Settle::Done;
    }
    retry_open(app, _ctx, ask, secret)
}

fn retry_open(app: &mut WordApp, _ctx: &egui::Context, ask: Ask, secret: Secret) -> Settle {
    let secret = secret.expose();
    match ask {
        Ask::Open { name, then, params, backing } => {
            let mut p = params.clone();
            if let Some(o) = p.as_object_mut() {
                o.insert("password".into(), json!(secret));
            }
            // `execute`, not `run`: Save Changes was asked when the open began. The command that
            // asked runs again, so a protected template still starts a new document (#3433).
            match app.execute(&then, p) {
                Ok(_) => {
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(path) = backing {
                        // Keep both the lossy display name and any successor off
                        // the Save path until the second comparison completes.
                        app.session.pending_native_source = Some(path.clone());
                        app.session.path = None;
                        app.session.disk_stamp = None;
                        app.session.dirty = true;
                        check_native_open(app, _ctx, path, params, None);
                    }
                    app.ui.backstage = false;
                }
                Err(e) => {
                    let error = if wordcraft_engine::io::wrong_password(&e) {
                        tl!("That password isn't right. Check it (passwords are case-sensitive) and try again.").to_string()
                    } else {
                        e
                    };
                    open_prompt(app, None, Ask::Open { name, then, params, backing }, Some(error));
                    return Settle::Keep;
                }
            }
        }
        Ask::Encrypt => {
            let cleared = secret.is_empty();
            let password = if cleared { Value::Null } else { json!(secret) };
            match app.run("file.encrypt", json!({"password": password})) {
                Ok(_) => app.status(if cleared {
                    tl!("The password is removed. Save the document to keep the change.")
                } else {
                    tl!("The document will be saved with a password. Save it to protect it.")
                }),
                Err(e) => {
                    open_prompt(app, None, Ask::Encrypt, Some(e));
                    return Settle::Keep;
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

#[cfg(target_os = "linux")]
pub(crate) struct SaveDraft {
    document: u64,
    revision: u64,
    password: Option<wordcraft_engine::Password>,
    password_revision: u64,
    markdown: Option<String>,
    comment: Option<(craft::review::ThreadId, usize, String)>,
    comment_id: Option<u32>,
    reply: String,
    reply_to: Option<craft::review::ThreadId>,
    new_comment: String,
}

#[cfg(target_os = "linux")]
impl SaveDraft {
    pub(crate) fn current(app: &WordApp) -> Self {
        Self {
            comment: app.canvas.comments.editing.clone(),
            comment_id: app.canvas.comment_draft_id,
            reply: app.canvas.comments.reply.clone(),
            reply_to: app.canvas.comments.selected.lead,
            new_comment: app.canvas.comments.new_comment.clone(),
            document: app.session.document_id(),
            revision: app.session.rev(),
            password: app.session.password.clone(),
            password_revision: app.session.password_rev(),
            markdown: app.session.md_source.as_ref().map(|src| src.text.clone()),
        }
    }

    pub(crate) fn matches(&self, app: &WordApp) -> bool {
        self.document == app.session.document_id()
            && self.comment == app.canvas.comments.editing
            && self.comment_id == app.canvas.comment_draft_id
            && self.reply == app.canvas.comments.reply
            && (self.reply.is_empty() || self.reply_to == app.canvas.comments.selected.lead)
            && self.new_comment == app.canvas.comments.new_comment
            && self.revision == app.session.rev()
            && self.password == app.session.password
            && self.password_revision == app.session.password_rev()
            && self.markdown.as_deref() == app.session.md_source.as_ref().map(|src| src.text.as_str())
    }
}

#[cfg(target_os = "linux")]
struct SaveFormatLoss {
    after: crate::file_dialogs::AfterSave,
    draft: SaveDraft,
    loses_password: bool,
    roots: Option<std::sync::Arc<wordcraft_engine::file_access::AutomationRoots>>,
    output: wordcraft_engine::io::confirmed_output::CapturedOutput,
}

#[cfg(target_os = "linux")]
pub(crate) fn open_save_format_loss(
    app: &mut WordApp,
    after: crate::file_dialogs::AfterSave,
    output: wordcraft_engine::io::confirmed_output::CapturedOutput,
    loses_password: bool,
) -> DialogId {
    let mut prompt = StandardPrompt::custom(tl!("Some formatting or document features may be lost in this format."))
        .title(tl!("Confirm save format"))
        .button(PromptChoice::Proceed, tl!("Continue"))
        .button(PromptChoice::Cancel, tl!("Cancel"));
    if loses_password {
        prompt = prompt.paragraph(tl!("The saved file will not be password protected."));
    }
    let closing = matches!(after, crate::file_dialogs::AfterSave::Closing);
    let prompt =
        prompt.tag(SaveFormatLoss { after, draft: SaveDraft::current(app), loses_password, roots: wordcraft_engine::file_access::current(), output });
    let id = open_with(app, None, Keyed::new("saveFormatLoss", prompt), DialogHooks { prepare: None, settle: settle_save_format_loss });
    if let Some(close) = &mut app.closing
        && close.window == app.windows.shown()
    {
        if closing {
            close.format_prompt = app.dialog_host.open_serial(id).map(|serial| (id, serial));
        } else if let Some((previous, serial)) = close.format_prompt
            && previous == id
        {
            // The standalone prompt owns the new hook. Consume the old
            // opening's cancellation now so it cannot settle the replacement.
            let _ = app.dialog_host.take_by_open_serial::<Keyed<StandardPrompt>>(serial);
            let _ = app.continue_after_save(None, false);
        }
    }
    id
}

#[cfg(target_os = "linux")]
pub(crate) fn settle_save_format_loss(app: &mut WordApp, _ctx: &egui::Context, id: DialogId) -> Settle {
    // A replacement reuses its window-local ID and queues a cancellation
    // for the old opening. Only settle the opening that owns this close.
    let opening = app
        .closing
        .as_ref()
        .filter(|close| close.window == app.windows.shown())
        .and_then(|close| close.format_prompt)
        .filter(|(prompt, _)| *prompt == id);
    let result = match opening {
        Some((_, serial)) => app.dialog_host.take_by_open_serial::<Keyed<StandardPrompt>>(serial),
        None => app.dialog_host.take_by_id::<Keyed<StandardPrompt>>(id),
    };
    let Some(result) = result else {
        return Settle::Keep;
    };
    let owns_close = opening.is_some();
    if let DialogResult::Ok(mut answer) = result
        && let Some(pending) = answer.take_tag::<SaveFormatLoss>()
    {
        if matches!(pending.after, crate::file_dialogs::AfterSave::Closing) {
            if !owns_close {
                return Settle::Done;
            }
            if let Some(close) = &mut app.closing {
                close.format_prompt = None;
            }
        }
        let write = matches!(answer.choice, PromptChoice::Proceed) && pending.draft.matches(app);
        let result = if write {
            let path = pending.output.path().to_string_lossy().into_owned();
            app.session.confirmed_output = Some(if pending.loses_password { pending.output.confirm_password_loss() } else { pending.output });
            let result = wordcraft_engine::file_access::confine(pending.roots.as_ref(), || app.run("file.save", json!({"path": path})));
            app.session.confirmed_output = None;
            Some(result)
        } else {
            None
        };
        // A failed exchange can leave the only recoverable version in private
        // staging. Preserve the full diagnostic even when a retry clears status.
        let failure = result.as_ref().and_then(|r| r.as_ref().err()).cloned();
        let _ = app.finish_save_as(pending.after, result);
        if let Some(message) = failure {
            show_unlisted_backup(app, message);
        }
    } else if owns_close {
        let _ = app.continue_after_save(None, false);
    }
    Settle::Done
}

/// A status alone can expire or be replaced before the user can locate this file.
pub(crate) fn show_unlisted_backup(app: &mut WordApp, message: String) {
    let message = match unlisted_backup_message(app) {
        Some(previous) => format!("{previous}\n\n{message}"),
        None => message,
    };
    let prompt = StandardPrompt::custom(message.clone()).title(tl!("Previous version")).button(PromptChoice::Proceed, tl!("OK")).tag(message);
    open_with(app, None, Keyed::new("unlistedBackup", prompt), DialogHooks { prepare: None, settle: settle_unlisted_backup });
}

pub(crate) fn unlisted_backup_message(app: &mut WordApp) -> Option<String> {
    let prompt = app.dialog_host.get_mut_by_id::<Keyed<StandardPrompt>>(dialog_id("unlistedBackup"))?;
    prompt.inner_mut().tag_as::<String>().cloned()
}

fn settle_unlisted_backup(app: &mut WordApp, _ctx: &egui::Context, id: DialogId) -> Settle {
    if app.dialog_host.take_by_id::<Keyed<StandardPrompt>>(id).is_some() { Settle::Done } else { Settle::Keep }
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

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn verified_native_markdown_keeps_pending_edits_dirty() {
    let path = std::env::temp_dir().join(format!(
        "wordcraft-markdown-{}-{}.md",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let mut file = std::fs::File::create_new(&path).unwrap();
    let _cleanup = Cleanup(path.clone());
    std::io::Write::write_all(&mut file, b"Example\n").unwrap();
    drop(file);
    let data = wordcraft_engine::cmd::insert::base64_encode(b"Example\n");
    let version = wordcraft_engine::io::verify_native_data(&path, &data).unwrap();
    let doc = wordcraft_engine::io::open_bytes("pending.md", b"Example\n").unwrap();
    let mut app = WordApp::new(wordcraft_engine::Session::new(doc), crate::Services::default());
    app.session.path = Some(path.clone());
    app.session.run("view.markdownSource", &json!({"value":true})).unwrap();
    app.session.run("view.markdownSourceText", &json!({"text":"edited\n"})).unwrap();
    assert!(app.session.md_source.as_ref().unwrap().is_pending());
    app.session.path = None;
    finish_native_open(&mut app, path.clone(), Some(version));
    assert!(app.session.dirty);
}
