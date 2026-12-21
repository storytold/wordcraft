//! Dictate (Home › Voice): while dictation is on, each recognized phrase is written at the caret
//! through `dictation.poll`, frames keep coming, and what dictation is doing is shown on the
//! status line and announced (loading, listening, writing down, an error). File › Options ›
//! Dictation ([`settings_page`]) edits the speech models, the voice detector, the language and the
//! microphone, all through `dictation.*` commands.

use craft::behavior::keyed;
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Entry, FieldLayout, Props as _, Show as _, ShowCollection as _, ShowContainer as _};
use craft::ui::display::{Shade, Text};
use craft::ui::form::Field;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::{List, ListRow};
use craft::ui::notices::Notice;
use craft::ui::pickers::Select;
use craft::ui::runtime::memory::Remember;
use craft::ui::style::TypeRole;
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::{Value, json};

use crate::WordApp;

/// What the status line says for a dictation status; `None` for one not worth a message.
fn message(status: &str) -> Option<&'static str> {
    match status {
        "loading" => Some("Dictation: loading the speech model…"),
        "listening" => Some("Dictation: listening"),
        "stopping" => Some("Dictation: finishing the last phrase…"),
        "off" => Some("Dictation off"),
        _ => None,
    }
}

/// Per-frame bookkeeping for a running dictation.
pub fn poll(app: &mut WordApp, ctx: &egui::Context) {
    // The speech threads wake the app for each event: in the background it gets no timer ticks,
    // and eframe still runs the app's logic (this poll) for a window that isn't shown.
    if !app.session.dictation.wakes() {
        let ctx = ctx.clone();
        app.session.dictation.set_wake(move || ctx.request_repaint());
    }
    let on = app.session.dictation.is_on();
    if on {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        let rev = app.session.rev();
        let _ = app.execute("dictation.poll", json!({}));
        if app.session.rev() != rev {
            app.canvas.scroll_to_caret = true;
        }
    }
    let status = app.session.dictation.status();
    let error = app.session.dictation.error().map(str::to_string);
    if let Some(e) = error.as_ref().filter(|e| app.dictation_seen.1.as_ref() != Some(*e)) {
        let e = format!("{}: {e}", tl!("Dictation stopped"));
        app.status_long(e.clone());
        crate::announce::say(app, e);
    } else if status != app.dictation_seen.0
        && (on || app.dictation_seen.0 != "off")
        && let Some(m) = message(status)
    {
        let m = tl!(m).to_string();
        app.status(m.clone());
        crate::announce::say(app, m);
    }
    app.dictation_seen = (status, error);
}

/// What the Dictation page keeps between frames.
#[derive(Clone, Default)]
struct PageDraft {
    /// The model being added (`index: None`) or edited.
    editing: Option<ModelDraft>,
    /// Why the last change was refused.
    error: Option<String>,
    /// The microphones, read once per visit (listing them asks the system).
    microphones: Option<Vec<String>>,
    /// The language field's text.
    language: Option<String>,
}

#[derive(Clone, Default)]
struct ModelDraft {
    index: Option<usize>,
    name: String,
    kind: String,
    location: String,
    model: String,
    /// A key typed for a speech service; never kept anywhere but the Keychain.
    key: String,
    /// Whether the service has a key (or needs none), as the Keychain said when editing began.
    key_ready: Option<bool>,
}

impl ModelDraft {
    fn of(index: Option<usize>, m: &Value) -> Self {
        let text = |k: &str| m[k].as_str().unwrap_or_default().to_string();
        Self { index, name: text("name"), kind: text("kind"), location: text("location"), model: text("model"), ..Default::default() }
    }

    fn to_json(&self) -> Value {
        json!({"name": self.name.trim(), "kind": self.kind, "location": self.location.trim(), "model": self.model.trim()})
    }
}

const KINDS: [(&str, &str); 3] =
    [("whisper", "Whisper on this computer"), ("gigaam", "GigaAM on this computer (Russian)"), ("api", "Speech service (OpenAI-compatible API)")];

/// A field with its name shown above it.
fn labelled<R>(ui: &mut Ui, label: &str, field: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    let (mut field, mut out) = (Some(field), None);
    Field::new(label.to_owned()).id_salt(label).layout(FieldLayout::Above).show(ui, |ui, _| out = field.take().map(|f| f(ui)));
    out
}

/// A choice list with its name above it; the picked value when it changed.
fn choice(ui: &mut Ui, label: &str, salt: &str, current: &str, items: &[(String, String)]) -> Option<String> {
    let mut picked = None;
    Field::new(label.to_owned()).id_salt(salt).layout(FieldLayout::Above).show(ui, |ui, _| {
        let entries: Vec<Entry<String>> = items.iter().map(|(id, name)| Entry::new(id.clone(), name.clone())).collect();
        let out = Select::new(label.to_owned(), Bind::given(current.to_owned()), &entries).id_salt(salt).show(ui);
        picked = out.value().filter(|v| v.as_str() != current).cloned();
    });
    picked
}

/// File › Options › Dictation. Returns whether a setting changed.
pub fn settings_page(app: &mut WordApp, ui: &mut Ui) -> bool {
    let set = &app.session.prefs.dictation.settings().to_json();
    let models: Vec<Value> = set["models"].as_array().cloned().unwrap_or_default();
    let mut changed = false;
    Stack::new().id_salt("dictationPage").show(ui, |ui, cx| {
        let draft = &mut *cx.keep::<PageDraft>();
        let mut save = |app: &mut WordApp, draft: &mut PageDraft, params: Value| -> bool {
            match app.run("dictation.settings", params) {
                Ok(_) => {
                    draft.error = None;
                    changed = true;
                    true
                }
                Err(e) => {
                    draft.error = Some(e);
                    false
                }
            }
        };

        Text::new(tl!("Speech model")).role(TypeRole::Heading).show(ui);
        Text::new(tl!("Models on this computer keep your voice here. A speech service receives each phrase you say."))
            .role(TypeRole::Caption)
            .shade(Shade::Faint)
            .show(ui);
        let names: Vec<(String, String)> = models.iter().filter_map(|m| m["name"].as_str()).map(|n| (n.to_string(), n.to_string())).collect();
        if let Some(name) = choice(ui, tl!("Dictate with:"), "model", set["model"].as_str().unwrap_or_default(), &names) {
            save(app, draft, json!({"model": name}));
        }
        // One row per model; its buttons sit in the row, so a screen reader hears whose they are.
        let clicked = std::cell::Cell::new(None::<(usize, bool)>);
        let clicked_ref = &clicked;
        let names: Vec<String> = models.iter().map(|m| m["name"].as_str().unwrap_or_default().to_string()).collect();
        let source = keyed(&names, |n: &String| n.clone());
        let removable = models.len() > 1;
        List::new(tl!("Speech models")).max_rows(8).show_items(ui, &source, &mut |name, _| {
            let i = names.iter().position(|n| n == name).unwrap_or_default();
            let m = &models[i];
            let kind = KINDS.iter().find(|(k, _)| Some(*k) == m["kind"].as_str()).map_or("", |(_, l)| tl!(l));
            let place = match (m["kind"].as_str(), m["location"].as_str().unwrap_or_default()) {
                (Some("api"), url) => format!("{url} · {}", m["model"].as_str().unwrap_or_default()),
                (_, "") => tl!("default folder").to_string(),
                (_, folder) => folder.to_string(),
            };
            // Trailing parts are laid out from the row's end: the first added is the outermost.
            ListRow::new(name.clone())
                .trailing_field(Button::new(tl!("Remove")).enabled(removable), move |out| {
                    if out.clicked() {
                        clicked_ref.set(Some((i, true)));
                    }
                })
                .trailing_field(Button::new(tl!("Edit")), move |out| {
                    if out.clicked() {
                        clicked_ref.set(Some((i, false)));
                    }
                })
                .trailing(format!("{kind}: {place}"))
        });
        let remove = match clicked.take() {
            Some((i, true)) => Some(i),
            Some((i, false)) => {
                let mut d = ModelDraft::of(Some(i), &models[i]);
                if d.kind == "api" {
                    d.key_ready = app.execute("dictation.apiKey", json!({"model": d.name})).ok().and_then(|r| r["ready"].as_bool());
                }
                draft.editing = Some(d);
                None
            }
            None => None,
        };
        if let Some(i) = remove {
            let rest: Vec<&Value> = models.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, m)| m).collect();
            save(app, draft, json!({"models": rest}));
            draft.editing = None;
        }
        if draft.editing.is_none() && Button::new(tl!("Add Model…")).show(ui).clicked() {
            draft.editing = Some(ModelDraft { kind: "whisper".into(), ..Default::default() });
        }
        if let Some(mut edit) = draft.editing.take() {
            let keep = model_form(app, ui, &mut edit, &models, set["model"].as_str().unwrap_or_default(), draft, &mut save);
            if keep {
                draft.editing = Some(edit);
            }
        }

        Text::new(tl!("Listening")).role(TypeRole::Heading).show(ui);
        let detectors = [("silero".to_string(), tl!("Silero").to_string()), ("gigaam".to_string(), tl!("GigaAM").to_string())];
        if let Some(vad) = choice(ui, tl!("Pause detection:"), "vad", set["vad"].as_str().unwrap_or("silero"), &detectors) {
            save(app, draft, json!({"vad": vad}));
        }
        let mics = draft.microphones.get_or_insert_with(|| {
            app.execute("dictation.microphones", json!({}))
                .ok()
                .and_then(|r| serde_json::from_value(r["microphones"].clone()).ok())
                .unwrap_or_default()
        });
        let mut mic_items = vec![("default".to_string(), tl!("System Default").to_string())];
        mic_items.extend(mics.iter().map(|m| (m.clone(), m.clone())));
        if let Some(mic) = choice(ui, tl!("Microphone:"), "microphone", set["microphone"].as_str().unwrap_or("default"), &mic_items) {
            save(app, draft, json!({"microphone": mic}));
        }
        let saved_language = set["language"].as_str().unwrap_or("auto").to_string();
        let language = draft.language.get_or_insert_with(|| saved_language.clone());
        let out = labelled(ui, tl!("Language (a code such as en or ru, or auto):"), |ui| {
            TextField::new(tl!("Language (a code such as en or ru, or auto):"), Bind::bound(language)).limit(8).submits().show(ui)
        });
        let typed = language.trim().to_string();
        if out.is_some_and(|o| o.submitted) && typed != saved_language && !save(app, draft, json!({"language": typed})) {
            draft.language = Some(saved_language);
        }

        if let Some(e) = &draft.error {
            Notice::new(Tone::Bad, e.clone()).id_salt("dictationError").show(ui);
        }
        if app.session.dictation.is_on() {
            Text::new(tl!("Changes apply the next time Dictate starts.")).role(TypeRole::Caption).shade(Shade::Faint).show(ui);
        }
    });
    changed
}

/// The form for a model being added or edited; false once it is saved or cancelled.
fn model_form(
    app: &mut WordApp,
    ui: &mut Ui,
    edit: &mut ModelDraft,
    models: &[Value],
    active: &str,
    draft: &mut PageDraft,
    save: &mut impl FnMut(&mut WordApp, &mut PageDraft, Value) -> bool,
) -> bool {
    let mut keep = true;
    Stack::new().id_salt("modelForm").show(ui, |ui, _| {
        let title = if edit.index.is_some() { tl!("Edit Model") } else { tl!("Add Model") };
        Text::new(title).role(TypeRole::BodyStrong).show(ui);
        labelled(ui, tl!("Name:"), |ui| TextField::new(tl!("Name:"), Bind::bound(&mut edit.name)).limit(80).show(ui));
        let kinds: Vec<(String, String)> = KINDS.iter().map(|(k, l)| (k.to_string(), tl!(l).to_string())).collect();
        if let Some(kind) = choice(ui, tl!("Kind:"), "kind", &edit.kind, &kinds) {
            edit.kind = kind;
        }
        let api = edit.kind == "api";
        if api {
            labelled(ui, tl!("Address:"), |ui| {
                TextField::new(tl!("Address:"), Bind::bound(&mut edit.location))
                    .limit(None)
                    .placeholder("https://api.openai.com/v1".to_string())
                    .show(ui)
            });
            labelled(ui, tl!("Model name:"), |ui| {
                TextField::new(tl!("Model name:"), Bind::bound(&mut edit.model)).limit(120).placeholder("whisper-1".to_string()).show(ui)
            });
            let local = wordcraft_engine::dictation::is_local_service(edit.location.trim());
            let hint = match (local, edit.key_ready) {
                (true, _) => tl!("A server on this computer needs no key."),
                (false, Some(true)) => tl!("A key is stored in the Keychain. Type a new one to replace it."),
                _ => tl!("No key is stored yet."),
            };
            labelled(ui, tl!("Key:"), |ui| {
                TextField::new(tl!("Key:"), Bind::bound(&mut edit.key)).limit(None).masked().placeholder(hint.to_string()).show(ui)
            });
        } else {
            labelled(ui, tl!("Folder (empty for the default):"), |ui| {
                TextField::new(tl!("Folder (empty for the default):"), Bind::bound(&mut edit.location)).limit(None).show(ui)
            });
        }
        Row::new().id_salt("modelButtons").show(ui, |ui, _| {
            let ready = !edit.name.trim().is_empty() && (!api || (!edit.location.trim().is_empty() && !edit.model.trim().is_empty()));
            if Button::new(tl!("Save")).enabled(ready).show(ui).clicked() {
                let mut list: Vec<Value> = models.to_vec();
                let mut params = json!({});
                match edit.index {
                    Some(i) if i < list.len() => {
                        // Renaming the model in use keeps it in use.
                        if list[i]["name"].as_str() == Some(active) {
                            params["model"] = json!(edit.name.trim());
                        }
                        list[i] = edit.to_json();
                    }
                    _ => list.push(edit.to_json()),
                }
                params["models"] = json!(list);
                if save(app, draft, params) {
                    keep = false;
                    let key = std::mem::take(&mut edit.key);
                    if api
                        && !key.trim().is_empty()
                        && let Err(e) = app.run("dictation.apiKey", json!({"model": edit.name.trim(), "key": key.trim()}))
                    {
                        draft.error = Some(e);
                    }
                }
            }
            if api
                && !wordcraft_engine::dictation::is_local_service(edit.location.trim())
                && edit.key_ready == Some(true)
                && Button::new(tl!("Remove Key")).show(ui).clicked()
            {
                match app.run("dictation.apiKey", json!({"model": edit.name.trim(), "key": ""})) {
                    Ok(r) => edit.key_ready = r["ready"].as_bool(),
                    Err(e) => draft.error = Some(e),
                }
            }
            if Button::new(tl!("Cancel")).show(ui).clicked() {
                keep = false;
            }
        });
    });
    keep
}
