//! The small questions: a protected file's password, the password a document is saved with, and
//! discarding a recovery copy.

use craft::ui::dialog::{DialogId, DialogResult, DialogStack, PromptChoice, StackDialog, StandardPrompt, dialog_id};
use craft::ui::patterns::form_dialogs::{PasswordDialog, PasswordPurpose, Secret};
use craft::ui::runtime::env::Label;
use serde_json::{Value, json};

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
                params: params.get("params").cloned().unwrap_or(Value::Null),
            };
            Some(open_prompt(app, parent, ask, None))
        }
        "encryptPassword" => Some(open_prompt(app, parent, Ask::Encrypt, None)),
        "discardRecovery" if !text("id").is_empty() => Some(open_discard_recovery(app, text("id"), text("name"))),
        _ => None,
    }
}

/// What a password prompt is for.
#[derive(Clone)]
enum Ask {
    /// The password of file `name`; `then` runs again with `params` and the password.
    Open { name: String, then: String, params: Value },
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
    token: u64,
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
        dialog_id(&format!("{}-{}", self.key_name(), self.token))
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
            Ask::Open { name, then, params } => json!({"name": name, "then": then, "params": params, "error": self.error}),
            Ask::Encrypt => json!({"error": self.error}),
        })
    }
}

fn open_prompt(app: &mut WordApp, parent: Option<DialogId>, ask: Ask, error: Option<String>) -> DialogId {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let token = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    open_with(app, parent, PasswordPrompt { ask, error, token }, DialogHooks { prepare: None, settle: settle_password })
}

/// Asks for the password of `name`; once given, `then` runs again with `params` and the password.
pub(crate) fn open_password(app: &mut WordApp, name: &str, then: &str, params: Value) -> DialogId {
    open_prompt(app, None, Ask::Open { name: name.to_owned(), then: then.to_owned(), params }, None)
}

fn settle_password(app: &mut WordApp, _ctx: &egui::Context, id: DialogId) -> Settle {
    // A cancelled password box hands back no payload: the deferred open records which prompt it
    // is waiting on, so cancelling an unrelated encrypt prompt never clears it (#8297).
    let owns_open = app.plugin_open.iter().any(|d| d.prompt == Some(id));
    let Some(result) = app.dialog_host.take_by_id::<PasswordPrompt>(id) else {
        return Settle::Keep;
    };
    let DialogResult::Ok(PasswordReply { secret, ask }) = result else {
        if owns_open {
            crate::plugin_ui::open_cancelled_prompt(app, id);
        }
        return Settle::Done;
    };
    match ask {
        Ask::Open { name, then, params } => {
            let mut p = params.clone();
            if let Some(o) = p.as_object_mut() {
                o.insert("password".into(), json!(secret.expose()));
            }
            // Remove the deferred open this prompt owns before retrying, so path-based selection
            // cannot complete another window's request for the same file (#8297).
            let owner = app.plugin_open.iter().position(|d| d.prompt == Some(id));
            let deferred = owner.map(|i| app.plugin_open.remove(i));
            // `execute_command`, not `run`: Save Changes was asked when the open began. The
            // command that asked runs again, so a protected template still starts a new document.
            match app.execute_command(&then, p, false) {
                Ok(v) => {
                    app.ui.backstage = false;
                    if let Some(d) = deferred {
                        crate::plugin_ui::complete_deferred(app, d, &v);
                    }
                }
                Err(e) => {
                    let error = if wordcraft_engine::io::wrong_password(&e) {
                        tl!("That password isn't right. Check it (passwords are case-sensitive) and try again.").to_string()
                    } else {
                        e
                    };
                    let prompt = open_prompt(app, None, Ask::Open { name, then, params }, Some(error));
                    if let Some(mut d) = deferred {
                        if owns_open {
                            d.prompt = Some(prompt);
                        }
                        app.plugin_open.push(d);
                    } else if owns_open && let Some(d) = app.plugin_open.iter_mut().find(|d| d.prompt == Some(id)) {
                        d.prompt = Some(prompt);
                    }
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
