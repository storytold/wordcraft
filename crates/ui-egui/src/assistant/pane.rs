//! GeenioAI's pane: the conversation with its prompt box, and the settings page that takes their place.

use std::cell::RefCell;

use craft::theme::Variant;
use craft::theme::variant::Tone;
use craft::ui::buttons::{Button, IconButton, Link};
use craft::ui::choice::{Radio, RadioGroup};
use craft::ui::contract::{Bind, Entry, Gap, Pad, Politeness, Props as _, Scroll, Show as _, ShowContainer as _, Sizing};
use craft::ui::display::{Shade, Spinner, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::notices::{Notice, NoticeAction, NoticeLayout};
use craft::ui::pickers::Select;
use craft::ui::primitives::SubmitKey;
use craft::ui::runtime::focus::FocusRequest;
use craft::ui::sections::{Panel, Section};
use craft::ui::text::{SelectableText, TextField};
use egui::Ui;
use serde_json::json;

use super::{AccountRead, Assistant, Language, Message, ModelInfo, Role, change_key, connect, refresh_balance, request_account, request_models};
use crate::WordApp;

/// What the pane offers to ask, until the conversation starts: the button and its prompt.
const SUGGESTIONS: [(&str, &str); 3] = [
    ("Summarize this document", "Summarize this document in a few sentences."),
    ("Suggest a title", "Suggest three possible titles for this document."),
    ("Check the tone", "Read this document and tell me whether its tone is consistent, and what to improve."),
];

/// The pane's body ([`crate::panes::Pane::Assistant`]; the pane area draws its title bar). It scrolls its own
/// messages, so the prompt box under them stays in view.
pub(crate) fn show(app: &mut WordApp, ui: &mut Ui) {
    app.assistant.greet();
    let Some(host) = app.assistant.host.clone() else {
        Notice::new(Tone::Neutral, tl!("GeenioAI is not available in this version yet.")).show(ui);
        return;
    };
    let has_key = host.has_key();
    let url = host.service().url;
    request_account(&mut app.assistant, ui.ctx());
    Stack::new().fill().show(ui, |ui, _| {
        header(app, ui, has_key, &url);
        if app.assistant.settings.open {
            Panel::new(tl!("GeenioAI settings")).show(ui, |ui, _| settings(app, ui, has_key));
            return;
        }
        // The stack runs its body, then its footer, never one inside the other.
        let app = RefCell::new(&mut *app);
        Stack::new()
            .label(tl!("Conversation"))
            .fill()
            .pad(Pad::Regular)
            .scroll(Scroll::vertical().anchored_end())
            .footer(|ui, _| {
                Stack::new().fill_width().show(ui, |ui, _| {
                    let app = &mut **app.borrow_mut();
                    question(&mut app.assistant, ui);
                    if has_key { prompt(app, ui) } else { onboarding(app, ui) }
                });
            })
            .footer_rule()
            .show(ui, |ui, _| conversation(&app.borrow().assistant, ui, &url));
    });
}

/// The credit (read again on request), topping it up, a fresh start and the settings.
fn header(app: &mut WordApp, ui: &mut Ui, has_key: bool, url: &str) {
    Row::new().gap(Gap::Tight).fill_width().show(ui, |ui, _| {
        if let Some(usd) = app.assistant.balance {
            credit(ui, usd);
            if app.assistant.balance_busy {
                Spinner::new().label(tl!("Refresh credit")).show(ui);
            } else if IconButton::new(crate::icons::spec("update")).label(tl!("Refresh credit")).show(ui).response.clicked() {
                refresh_balance(&mut app.assistant, ui.ctx());
            }
            Link::new(tl!("Top up credit")).url(url.to_owned()).show(ui);
        }
        let can_reset = has_key && !app.assistant.busy && !app.assistant.messages.is_empty();
        if IconButton::new(crate::icons::spec("newComment")).label(tl!("New conversation")).enabled(can_reset).show(ui).response.clicked() {
            crate::dialogs::prompts::open_new_conversation(app);
        }
        let open = app.assistant.settings.open;
        if IconButton::new(crate::icons::spec("options")).label(tl!("GeenioAI settings")).selected(open).show(ui).response.clicked() {
            let _ = app.run("ui.assistant.settings", json!({"open": !open}));
        }
    });
}

fn credit(ui: &mut Ui, usd: f64) {
    Text::new(crate::i18n::fmt(tl!("Credit available: {usd} USD"), &[("usd", &format!("{usd:.2}"))])).shade(Shade::Muted).show(ui);
}

/// What was said, then what is being said and done.
fn conversation(a: &Assistant, ui: &mut Ui, url: &str) {
    Stack::new().gap(Gap::Section).fill_width().show(ui, |ui, _| {
        for (at, message) in a.messages.iter().enumerate() {
            said(ui, at, message, url);
        }
        if let Some(text) = a.streaming.as_ref().filter(|text| !text.is_empty()) {
            // The place the whole message takes when it is done.
            said(ui, a.messages.len(), &Message { role: Role::Assistant, text: text.clone() }, url);
        }
        // One status line, replaced by the next action's and gone when the turn ends.
        if a.busy {
            let (text, failed) = a.activity.as_ref().map_or((tl!("Working…"), false), |s| (s.text.as_str(), s.failed));
            Row::new().show(ui, |ui, _| {
                Spinner::new().label(tl!("GeenioAI is working")).show(ui);
                let line = Text::new(text.to_owned()).shade(Shade::Muted);
                if failed {
                    line.tone(Tone::Warn).show(ui)
                } else {
                    line.show(ui)
                };
            });
        }
    });
}

fn said(ui: &mut Ui, at: usize, message: &Message, url: &str) {
    let speaker = match message.role {
        Role::User => tl!("You"),
        Role::Assistant => tl!("GeenioAI"),
        Role::Notice => {
            Text::new(message.text.clone()).id_salt(at).shade(Shade::Muted).show(ui);
            return;
        }
        Role::Error => {
            Notice::new(Tone::Bad, message.text.clone()).id_salt(at).layout(NoticeLayout::Inline).announce(Politeness::Assertive).show(ui);
            return;
        }
        Role::Link => {
            Link::new(message.text.clone()).id_salt(at).url(url.to_owned()).show(ui);
            return;
        }
    };
    Stack::new().id_salt(at).gap(Gap::Tight).fill_width().show(ui, |ui, _| {
        Text::new(speaker).shade(Shade::Muted).show(ui);
        SelectableText::new(speaker, &message.text).multiline().show(ui);
    });
}

/// A tool that starts, opens or saves a file, or the agreement to send anything, waits for an answer.
fn question(a: &mut Assistant, ui: &mut Ui) {
    let Some((question, _)) = &a.confirm else { return };
    let picked = Notice::new(Tone::Warn, question.clone())
        .layout(NoticeLayout::Card)
        .button_actions()
        .action(NoticeAction::new(tl!("Allow")))
        .action(NoticeAction::new(tl!("Decline")))
        .announce(Politeness::Assertive)
        .show(ui)
        .action;
    if let Some(picked) = picked
        && let Some((_, reply)) = a.confirm.take()
    {
        let _ = reply.send(picked == 0);
    }
}

fn prompt(app: &mut WordApp, ui: &mut Ui) {
    let busy = app.assistant.busy;
    if app.assistant.conversation.is_none() && !busy {
        Row::new().wrap(true).gap(Gap::Tight).show(ui, |ui, _| {
            for (label, prompt) in SUGGESTIONS {
                if Button::new(tl!(label)).show(ui).clicked() {
                    ask(app, tl!(prompt));
                }
            }
        });
    }
    // The prompt can be written while a turn runs; it is sent once that is over.
    let mut field = TextField::new(tl!("Ask GeenioAI…"), Bind::bound(&mut app.assistant.input))
        .placeholder(tl!("Ask GeenioAI…"))
        .lines(2)
        .max_lines(8)
        .submit_key(SubmitKey::Enter)
        .sizing(Sizing::FillWidth)
        .submits();
    if std::mem::take(&mut app.assistant.focus_input) {
        field = field.request_focus(FocusRequest::Take);
    }
    let submitted = field.show(ui).submitted;
    let can_send = !busy && !app.assistant.input.trim().is_empty();
    let clicked = Button::new(tl!("Send")).variant(Variant::PRIMARY).enabled(can_send).show(ui).clicked();
    if submitted || clicked {
        send(app);
    }
}

/// The prompt box's text goes out; one that could not be sent stays in the box. An empty box sends nothing.
pub(super) fn send(app: &mut WordApp) {
    let text = app.assistant.input.clone();
    if !text.trim().is_empty() && ask(app, &text) {
        app.assistant.input.clear();
    }
}

/// Send `prompt`; `false`, with the reason on the status line, when it was not.
fn ask(app: &mut WordApp, prompt: &str) -> bool {
    app.run("ui.assistant.ask", json!({"prompt": prompt})).map_err(|e| app.status(e)).is_ok()
}

/// No key yet: paste one.
fn onboarding(app: &mut WordApp, ui: &mut Ui) {
    let busy = app.assistant.busy;
    let submitted = TextField::new(tl!("Account key"), Bind::bound(&mut app.assistant.key_input))
        .masked()
        .sizing(Sizing::FillWidth)
        .submits()
        .enabled(!busy)
        .show(ui)
        .submitted;
    let can_connect = !busy && !app.assistant.key_input.trim().is_empty();
    if Button::new(tl!("Connect")).variant(Variant::PRIMARY).enabled(can_connect).show(ui).clicked() || submitted {
        connect(app);
    }
}

/// The reply language, the model and the account key.
fn settings(app: &mut WordApp, ui: &mut Ui, has_key: bool) {
    Section::fixed(tl!("Assistant language")).show(ui, |ui, _| {
        let mut language = app.assistant.language;
        RadioGroup::new(tl!("Assistant language"), Bind::bound(&mut language)).show(ui, |ui, _| {
            for l in Language::ALL {
                Radio::new(l).label(l.name()).show(ui);
            }
        });
        if language != app.assistant.language {
            let _ = app.run("ui.assistant.settings", json!({"language": language.code()}));
        }
    });
    if has_key {
        request_models(&mut app.assistant, ui.ctx());
        Section::fixed(tl!("Model")).show(ui, |ui, _| model(app, ui));
    }
    Section::fixed(tl!("Account")).show(ui, |ui, _| {
        account(&mut app.assistant, ui, has_key);
        if has_key {
            new_key(app, ui);
        }
    });
}

fn model(app: &mut WordApp, ui: &mut Ui) {
    let a = &app.assistant;
    let suggestion = match a.account.as_ref().map(|account| account.model.as_str()).filter(|m| !m.is_empty()) {
        Some(m) => crate::i18n::fmt(tl!("Suggested by the account ({model})"), &[("model", m)]),
        None => tl!("Suggested by the account").to_owned(),
    };
    // The empty id follows the suggestion.
    let mut entries = vec![Entry::new(String::new(), suggestion)];
    if let Some(Ok(list)) = &a.settings.models {
        entries.extend(list.iter().map(|m| Entry::new(m.id.clone(), m.label())));
    }
    let current = a.model.clone().unwrap_or_default();
    let picked = Select::new(tl!("Model"), Bind::given(current.clone()), &entries).unlisted_label(current).searchable().show(ui).value().cloned();
    match &a.settings.models {
        None => {
            Spinner::new().label(tl!("Loading models…")).show(ui);
        }
        Some(Err(e)) => {
            Notice::new(Tone::Bad, e.clone()).title(tl!("The models could not be loaded")).show(ui);
        }
        Some(Ok(_)) => {}
    }
    if let Some(id) = picked {
        let _ = app.run("ui.assistant.settings", json!({"model": id}));
    }
}

fn account(a: &mut Assistant, ui: &mut Ui, has_key: bool) {
    match &a.account {
        Some(account) => {
            Text::new(crate::i18n::fmt(tl!("Connected account: {conto}"), &[("conto", &account.conto_id)])).show(ui);
            if let Some(usd) = a.balance {
                credit(ui, usd);
            }
        }
        None if !has_key => {
            Text::new(tl!("No account key is set")).shade(Shade::Muted).show(ui);
        }
        None if a.account_read == AccountRead::Failed => {
            let failed = Notice::new(Tone::Bad, tl!("The account could not be read."))
                .action(NoticeAction::new(tl!("Try Again")))
                .announce(Politeness::Polite)
                .show(ui);
            if failed.action.is_some() {
                a.account_read = AccountRead::NotAsked;
                request_account(a, ui.ctx());
            }
        }
        None => {
            Spinner::new().label(tl!("Reading the account…")).show(ui);
            Text::new(tl!("Reading the account…")).shade(Shade::Muted).show(ui);
        }
    }
}

fn new_key(app: &mut WordApp, ui: &mut Ui) {
    let a = &mut app.assistant;
    let busy = a.settings.busy || a.busy;
    let submitted = TextField::new(tl!("New account key"), Bind::bound(&mut a.settings.new_key))
        .placeholder(tl!("New account key"))
        .masked()
        .sizing(Sizing::FillWidth)
        .submits()
        .enabled(!busy)
        .show(ui)
        .submitted;
    let can_change = !busy && !a.settings.new_key.trim().is_empty();
    let clicked = Button::new(tl!("Change key")).enabled(can_change).show(ui).clicked();
    if a.settings.busy {
        Spinner::new().label(tl!("Checking the key…")).show(ui);
    }
    match &a.settings.result {
        Some(Ok(done)) => {
            Notice::new(Tone::Good, done.clone()).announce(Politeness::Polite).show(ui);
        }
        Some(Err(e)) => {
            Notice::new(Tone::Bad, e.clone()).announce(Politeness::Assertive).show(ui);
        }
        None => {}
    }
    if submitted || clicked {
        change_key(app);
    }
}

impl ModelInfo {
    fn label(&self) -> String {
        let name = self.name.as_deref().unwrap_or(&self.id);
        match self.output_usd_per_million {
            Some(price) => format!("{name}  ·  {price:.2} USD/M"),
            None => name.to_owned(),
        }
    }
}
