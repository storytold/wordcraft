//! The AI Grammar Checker pane and the connection settings it shares with File › Options › Models.

#[cfg(not(target_arch = "wasm32"))]
use craft::suite_account::Secret;
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
#[cfg(not(target_arch = "wasm32"))]
use craft::ui::contract::Entry;
use craft::ui::contract::{Bind, Gap, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Progress, Shade, Text};
use craft::ui::fonts::FontRef;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::notices::Notice;
#[cfg(not(target_arch = "wasm32"))]
use craft::ui::pickers::ComboBox;
use craft::ui::primitives::DocRun;
use craft::ui::runtime::env::Env;
use craft::ui::sections::GroupBox;
use craft::ui::style::{DataColor, rgba_color};
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::json;

#[cfg(not(target_arch = "wasm32"))]
use super::Search;
use super::changes::Change;
#[cfg(not(target_arch = "wasm32"))]
use super::connection::{KeyChange, Listing, OPENROUTER, list};
use super::{AiCheck, in_the_clear, stays_here};
use crate::dialogs::host::captioned;
use crate::models::Models;
use crate::{WordApp, i18n};

/// Characters of the paragraph a card shows on each side of the words.
pub(super) const AROUND: usize = 45;
/// Cards drawn at once; the next take their place as these are answered.
const SHOWN: usize = 40;

/// What was pressed on a card.
enum Pressed {
    Accept,
    Edit,
    Ignore,
    Show,
    Typed(String),
}

pub(crate) fn show(app: &mut WordApp, ui: &mut Ui) {
    measure_at_own_width(app, ui);
    let mut check = None;
    let mut stop = false;
    let mut options = false;
    let mut pressed = None;
    let mut boxes: Vec<(u64, egui::Rect)> = Vec::new();
    let mut new = Connected::default();
    let injected = crate::models::injected(app);
    Stack::new().gap(Gap::Section).show(ui, |ui, _| {
        let models = app.ui.models.clone();
        // Always here and in the same place; without a server, or during a check, they wait.
        let ready = !models.address.is_empty() && app.ai_check.check.is_none();
        Text::new(tl!("Check:")).show(ui);
        Row::new().show(ui, |ui, _| {
            for (label, scope) in [(tl!("Paragraph"), "paragraph"), (tl!("Chapter"), "chapter"), (tl!("Document"), "document")] {
                if Button::new(label).enabled(ready).show(ui).clicked() {
                    check = Some(scope);
                }
            }
        });
        if let Some(running) = &app.ai_check.check {
            let (done, total) = (running.total - running.parts.len(), running.total);
            let (part, all) = ((done + 1).min(total).to_string(), total.to_string());
            Text::new(i18n::fmt(tl!("Checking {text}: part {part} of {total}…"), &[("text", &running.name), ("part", &part), ("total", &all)]))
                .show(ui);
            Progress::new(done as f32 / total.max(1) as f32).label(tl!("Checked so far")).show(ui);
            stop = Button::new(tl!("Stop")).show(ui).clicked();
        }
        if let Some(running) = &app.ai_check.check {
            sent_to(&running.address, ui);
        } else if models.address.is_empty() || app.ai_check.setup {
            Text::new(tl!("Checks your text with an AI model: one you run, such as in Ollama or LM Studio, or a hosted one.")).show(ui);
            new = connection(&mut app.ai_check, &models, ui, injected);
            app.ai_check.setup |= new.address.is_some();
            if !models.address.is_empty() && Button::new(tl!("Done")).show(ui).clicked() {
                app.ai_check.setup = false;
            }
        } else {
            new.model = picker(&mut app.ai_check, &models, ui);
            // The server is gone: show the others that run here ([`connection`] looks for them).
            #[cfg(not(target_arch = "wasm32"))]
            if app.ai_check.listing.lost().is_some() {
                app.ai_check.setup = true;
            }
            if Button::new(tl!("Change AI Server…")).tooltip(tl!("Find a server on this computer, or use OpenRouter")).show(ui).clicked() {
                app.ai_check.setup = true;
            }
            Text::new(i18n::fmt(tl!("Skill: {skill}"), &[("skill", &models.current_skill().name)])).shade(Shade::Muted).show(ui);
            sent_to(&models.address, ui);
        }
        options = Button::new(tl!("Models and Skills…")).show(ui).clicked();
        if let Some((text, bad)) = &app.ai_check.message {
            if *bad {
                Notice::new(Tone::Bad, text.clone()).show(ui);
            } else {
                Text::new(text.clone()).show(ui);
            }
        }
        if app.ai_check.cards.is_empty() {
            return;
        }
        if app.ai_check.document != app.session.document_id() {
            Text::new(tl!("These suggestions are for another document.")).show(ui);
            return;
        }
        for card in app.ai_check.cards.iter().take(SHOWN) {
            let shown = GroupBox::new(card.fix.kind.clone(), None).id_salt(card.id).show(ui, |ui, _| {
                if let Some(button) = show_card(card, ui) {
                    pressed = Some((card.id, button));
                }
            });
            // The body also runs to be measured; the run that draws comes last.
            boxes.retain(|(id, _)| *id != card.id);
            if !card.editing {
                boxes.push((card.id, shown.response.rect));
            }
        }
        if app.ai_check.cards.len() > SHOWN {
            let more = (app.ai_check.cards.len() - SHOWN).to_string();
            Text::new(i18n::fmt(tl!("{count} more after these."), &[("count", &more)])).shade(Shade::Muted).show(ui);
        }
    });
    // A click on a card outside its buttons goes to its words, as Show does.
    if pressed.is_none()
        && ui.input(|i| i.pointer.primary_clicked())
        && let Some(at) = ui.input(|i| i.pointer.interact_pos())
        && ui.clip_rect().contains(at)
        && ui.ctx().layer_id_at(at) == Some(ui.layer_id())
        && let Some((id, _)) = boxes.iter().find(|(_, shown)| shown.contains(at))
    {
        pressed = Some((*id, Pressed::Show));
    }
    if !injected && (new.address.is_some() || new.model.is_some()) {
        app.ui.models.connect(new);
        app.ai_check.message = None;
    }
    if options {
        let _ = app.run("ui.backstage", json!({"value": true, "page": "options", "pane": "models"}));
    }
    if stop {
        let _ = app.run("ui.aiCheck", json!({"stop": true}));
    }
    if let Some(scope) = check {
        let _ = app.run("ui.aiCheck", json!({"scope": scope}));
    }
    let Some((id, button)) = pressed else { return };
    let done = match button {
        Pressed::Accept => app.run("ui.aiCheck", json!({"accept": id})),
        Pressed::Ignore => app.run("ui.aiCheck", json!({"ignore": id})),
        Pressed::Show => app.run("ui.aiCheck", json!({"show": id})),
        Pressed::Edit => {
            if let Some(card) = app.ai_check.cards.iter_mut().find(|c| c.id == id) {
                card.editing = !card.editing;
            }
            return;
        }
        Pressed::Typed(text) => {
            super::edit(app, id, &text);
            return;
        }
    };
    if let Err(e) = done {
        app.ai_check.say(e, true);
    }
}

/// The pane area measures a docked pane at the width of the window, not of the pane. Text that wraps in the pane would
/// count as one line there, and the scroll would end before the last cards.
fn measure_at_own_width(app: &WordApp, ui: &mut Ui) {
    if !ui.is_sizing_pass() {
        return;
    }
    if let Some(docked) = crate::panes::docked_width(app, crate::panes::Pane::AiChecker) {
        let tokens = std::sync::Arc::clone(&Env::of(ui).tokens);
        // Beside the scroll bar, which is there whenever the measure matters.
        let bar = tokens.size.handle.sm;
        ui.set_max_width((docked - 2.0 * tokens.space.pad.regular - bar).min(ui.available_width()).max(0.0));
    }
}

fn show_card(card: &super::Card, ui: &mut Ui) -> Option<Pressed> {
    let mut pressed = None;
    let fix = &card.fix;
    let (before, after) = fix.para.around(&fix.quote, AROUND);
    // Only what changes is marked: words that go in red and struck through, words that come in in green and bold.
    let tokens = std::sync::Arc::clone(&Env::of(ui).tokens);
    let (color, size) = (&tokens.color, tokens.typography.body.size);
    let run = |text: String, ink| DocRun::new(text, FontRef::proportional(), size, DataColor::new(rgba_color(ink)));
    let mut runs = vec![run(before, color.text.normal)];
    let mut gone = false;
    for (change, text) in &card.changes {
        match change {
            Change::Same => runs.push(run(text.clone(), color.text.normal)),
            Change::Old => runs.push(run(text.clone(), color.status.bad.fg).strikethrough()),
            Change::New => {
                // Apart from the words it replaces.
                if gone && text.starts_with(char::is_alphanumeric) {
                    runs.push(run(" ".into(), color.text.normal));
                }
                runs.push(run(text.clone(), color.status.good.fg).bold());
            }
        }
        gone = *change == Change::Old && !text.ends_with(char::is_whitespace);
    }
    runs.push(run(after, color.text.normal));
    Text::spans(&runs).show(ui);
    if !fix.why.is_empty() {
        Text::new(fix.why.clone()).shade(Shade::Muted).show(ui);
    }
    if card.editing {
        captioned(ui, tl!("Change to:"), |label, ui| {
            let field = TextField::new(label, Bind::given(fix.fix.clone())).lines(3).limit(None).show(ui);
            if let Some(text) = field.events.committed() {
                pressed = Some(Pressed::Typed(text.clone()));
            }
        });
    }
    Row::new().show(ui, |ui, _| {
        // The quoted words tell a screen reader which suggestion a button is for.
        let buttons =
            [(tl!("Accept"), Pressed::Accept), (tl!("Edit"), Pressed::Edit), (tl!("Ignore"), Pressed::Ignore), (tl!("Show"), Pressed::Show)];
        for (label, does) in buttons {
            if Button::new(label).tooltip(fix.quote.clone()).show(ui).clicked() {
                pressed = Some(does);
            }
        }
    });
    pressed
}

/// Says where the text goes, when that isn't this computer.
fn sent_to(address: &str, ui: &mut Ui) {
    if stays_here(address) {
        return;
    }
    let text = if in_the_clear(address) {
        tl!("Your text is sent unencrypted to {address}, which isn't this computer.")
    } else {
        tl!("Your text is sent to {address}, which isn't this computer.")
    };
    Notice::new(Tone::Warn, i18n::fmt(text, &[("address", address)])).show(ui);
}

/// What the person changed in [`connection`].
#[derive(Default)]
pub(crate) struct Connected {
    pub address: Option<String>,
    pub model: Option<String>,
}

/// Where the model runs: Find, OpenRouter or a typed address, the API key, and the model.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn connection(state: &mut AiCheck, models: &Models, ui: &mut Ui, injected: bool) -> Connected {
    let mut new = Connected::default();
    // The check goes on with the server it started with, so there is nothing to change until it ends.
    if let Some(running) = &state.check {
        Text::new(i18n::fmt(tl!("A check is running with {address}. Stop it to change the server."), &[("address", &running.address)])).show(ui);
        return new;
    }
    let looking = matches!(state.search, Search::Looking(_));
    let mut look = false;
    if let Some(lost) = state.listing.lost() {
        *lost = false;
        look = !looking;
    }
    Row::new().show(ui, |ui, _| {
        look |= Button::new(tl!("Find")).tooltip(tl!("Look for AI model servers running on this computer")).enabled(!looking).show(ui).clicked();
        if look {
            state.search = match super::servers::search(Some(ui.ctx().clone())) {
                Ok(found) => Search::Looking(found),
                Err(e) => {
                    log::warn!("Find AI servers: {e}");
                    Search::Done(Vec::new())
                }
            };
        }
        let name = [("service", "OpenRouter")];
        let tip = i18n::fmt(tl!("Use a model hosted by {service}, with your own API key"), &name);
        if Button::new(i18n::fmt(tl!("Use {service}"), &name)).tooltip(tip).show(ui).clicked() {
            state.search = Search::Idle;
            new.address = Some(OPENROUTER.to_string());
        }
    });
    if let Some(address) = found(&mut state.search, ui) {
        new.address = Some(address);
    }
    captioned(ui, tl!("Model address:"), |label, ui| {
        let field = TextField::new(label, Bind::given(models.address.clone())).limit(None).placeholder("http://localhost:11434/v1").show(ui);
        if let Some(typed) = field.events.committed() {
            new.address = Some(typed.trim().to_string());
        }
    });
    if models.address.is_empty() {
        return new;
    }
    if !stays_here(&models.address) {
        Notice::new(Tone::Warn, tl!("This address isn't on this computer: the text you check is sent there, and the service may charge you."))
            .show(ui);
        if in_the_clear(&models.address) {
            Notice::new(
                Tone::Warn,
                tl!("It isn't encrypted on the way: others on the network could read it. Use an https address if the server has one."),
            )
            .show(ui);
        }
    }
    new.model = picker(state, models, ui);
    let has_key = matches!(&state.listing, Listing::Known(listed) if listed.has_key);
    let mut change = KeyChange::Keep;
    if has_key {
        Text::new(tl!("Your API key is saved in the system's keychain.")).show(ui);
        if Button::new(tl!("Remove Key")).show(ui).clicked() {
            change = KeyChange::Remove;
        }
    } else {
        captioned(ui, tl!("API key, if it needs one:"), |label, ui| {
            TextField::new(label, Bind::bound(state.typed_key.as_mut_string())).masked().show(ui);
        });
        if Button::new(tl!("Save Key")).enabled(!state.typed_key.as_str().trim().is_empty()).show(ui).clicked() {
            change = KeyChange::Save(Secret::new(state.typed_key.as_str().trim()));
            state.typed_key = Default::default();
        }
    }
    // Only the person saves or removes a key.
    if !matches!(change, KeyChange::Keep) && !injected {
        state.listing = list(models.address.clone(), change, ui.ctx().clone());
    }
    new
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn connection(_state: &mut AiCheck, _models: &Models, ui: &mut Ui, _injected: bool) -> Connected {
    Text::new(tl!("The AI Grammar Checker is available in the desktop app.")).show(ui);
    Connected::default()
}

/// The model, from the server's list or typed. It asks the server for its list once per address.
#[cfg(not(target_arch = "wasm32"))]
fn picker(state: &mut AiCheck, models: &Models, ui: &mut Ui) -> Option<String> {
    if state.listing.address() != Some(models.address.as_str()) {
        state.listing = list(models.address.clone(), KeyChange::Keep, ui.ctx().clone());
    }
    let (names, problem) = match &state.listing {
        Listing::Known(listed) => (listed.models.as_slice(), listed.problem.clone()),
        _ => (&[][..], None),
    };
    let entries: Vec<Entry<String>> = names.iter().map(|name| Entry::new(name.clone(), name.clone())).collect();
    let hint = if stays_here(&models.address) { tl!("The server's first model") } else { tl!("Type to search") };
    let picked = captioned(ui, tl!("Model:"), |label, ui| {
        let field = ComboBox::new(label, Bind::given(models.default_model.clone()), &entries).placeholder(hint).show(ui);
        field.edit.events.committed().map(|name| name.trim().to_string())
    });
    if matches!(state.listing, Listing::Asking(..)) {
        Text::new(tl!("Getting the list of models…")).shade(Shade::Muted).show(ui);
    }
    if let Some(problem) = problem {
        Notice::new(Tone::Bad, problem).show(ui);
        if Button::new(tl!("Try Again")).show(ui).clicked() {
            state.listing = Listing::Unknown;
        }
    }
    picked.flatten().filter(|name| *name != models.default_model)
}

#[cfg(target_arch = "wasm32")]
fn picker(_state: &mut AiCheck, _models: &Models, _ui: &mut Ui) -> Option<String> {
    None
}

/// What Find found: the address of the server the person picked, if one was.
#[cfg(not(target_arch = "wasm32"))]
fn found(search: &mut Search, ui: &mut Ui) -> Option<String> {
    let servers = match search {
        Search::Idle => return None,
        Search::Looking(_) => {
            Text::new(tl!("Looking for AI model servers…")).show(ui);
            return None;
        }
        Search::Done(servers) => servers,
    };
    if servers.is_empty() {
        Text::new(tl!("No AI model server is running on this computer. Start one, then press Find again.")).show(ui);
    }
    let mut picked = None;
    for server in servers.iter() {
        let (port, count) = (server.port.to_string(), server.models.len().to_string());
        let words = [("server", server.name.unwrap_or(tl!("Server"))), ("port", port.as_str()), ("count", count.as_str())];
        let label = if server.needs_key {
            i18n::fmt(tl!("Use {server} on port {port} (needs a key)"), &words)
        } else {
            i18n::fmt(tl!("Use {server} on port {port} ({count} models)"), &words)
        };
        if Button::new(label).show(ui).clicked() {
            picked = Some(server.address());
        }
    }
    if picked.is_some() {
        *search = Search::Idle;
    }
    picked
}
