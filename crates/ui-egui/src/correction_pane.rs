//! The Correction pane: automatic correction on or off, how corrections are made, and the ones
//! waiting to be taken or left.

use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::choice::{Checkbox, Radio, RadioGroup};
use craft::ui::contract::{Bind, Gap, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Spinner, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::notices::Notice;
use craft::ui::sections::Section;
use egui::Ui;
use serde_json::json;
use wordcraft_engine::cmd::review::{self, CorrectionMode};

use crate::WordApp;

/// Corrections shown at once; the next ones come as these are dealt with.
const SHOWN: usize = 12;

/// The pane's own state.
#[derive(Default)]
pub(crate) struct CorrectionPane {
    /// The last thing to tell the user.
    message: String,
}

/// The pane body. The pane area scrolls it, so it brings no scroll area of its own.
pub(crate) fn show(app: &mut WordApp, ui: &mut Ui) {
    let mut st = std::mem::take(&mut app.correction);
    correction(app, ui, &mut st);
    if app.session.prefs.correct_as_you_type {
        waiting(app, ui, &mut st);
    }
    if !st.message.is_empty() {
        Notice::new(Tone::Info, st.message.clone()).show(ui);
    }
    app.correction = st;
}

fn run(app: &mut WordApp, st: &mut CorrectionPane, id: &str, params: serde_json::Value) {
    st.message = app.run(id, params).err().unwrap_or_default();
}

fn correction(app: &mut WordApp, ui: &mut Ui, st: &mut CorrectionPane) {
    let on = app.session.prefs.correct_as_you_type;
    let mode = app.session.prefs.correction_mode;
    Section::fixed(tl!("Correction")).show(ui, |ui, _| {
        if let Some(value) = Checkbox::new(Bind::given(on)).label(tl!("Turn correction on")).show(ui).value().copied() {
            run(app, st, "review.correctAsYouType", json!({"value": value}));
        }
        let shown = !app.session.prefs.markup.hide_corrections;
        if let Some(value) = Checkbox::new(Bind::given(shown)).label(tl!("Show corrections in the text")).show(ui).value().copied() {
            run(app, st, "review.showCorrections", json!({"value": value}));
        }
    });
    Section::fixed(tl!("How to correct")).show(ui, |ui, _| {
        let picked = RadioGroup::new(tl!("How to correct"), Bind::given(mode)).enabled(on).show(ui, |ui, _| {
            Stack::new().show(ui, |ui, _| {
                Radio::new(CorrectionMode::Automatic).label(tl!("Automatically, as you type")).show(ui);
                Radio::new(CorrectionMode::Suggest).label(tl!("Ask me about each correction")).show(ui);
                Radio::new(CorrectionMode::OnDemand).label(tl!("Only when I ask")).show(ui);
            });
        });
        if let Some(mode) = picked.value().copied() {
            run(app, st, "review.correctionMode", json!({"mode": mode}));
        }
        let command = if mode == CorrectionMode::Suggest { "review.suggestCorrections" } else { "review.correctAll" };
        Row::new().wrap(true).show(ui, |ui, _| {
            let busy = app.session.corrections.under_way();
            if Button::new(tl!("Correct the document")).enabled(on && !busy).show(ui).clicked() {
                run(app, st, command, json!({"background": true}));
            }
            if Button::new(tl!("Clear the marks")).enabled(review::has_marks(&app.session.doc)).show(ui).clicked() {
                run(app, st, "review.clearCorrectionMarks", json!({}));
            }
        });
        if app.session.corrections.under_way() {
            Row::new().show(ui, |ui, _| {
                Spinner::new().show(ui);
                Text::new(tl!("Correcting…")).show(ui);
            });
        }
    });
}

/// The corrections that wait for a yes or a no.
fn waiting(app: &mut WordApp, ui: &mut Ui, st: &mut CorrectionPane) {
    let all: Vec<(usize, String)> = review::suggestions_waiting(&app.session)
        .map(|(i, x)| {
            let (before, after) = x.around();
            let to = if x.to.is_empty() { "∅" } else { &x.to };
            (i, format!("…{before}[{} → {to}]{after}…", x.from()))
        })
        .collect();
    if all.is_empty() {
        return;
    }
    let title = crate::i18n::fmt(tl!("Corrections to check: {n}"), &[("n", &all.len().to_string())]);
    Section::fixed(title).show(ui, |ui, _| {
        Row::new().wrap(true).show(ui, |ui, _| {
            if Button::new(tl!("Accept All")).id_salt("acceptAll").show(ui).clicked() {
                run(app, st, "review.takeCorrection", json!({}));
            }
            if Button::new(tl!("Ignore All")).id_salt("ignoreAll").show(ui).clicked() {
                run(app, st, "review.leaveCorrection", json!({}));
            }
        });
        let mut done = None;
        for (i, text) in all.iter().take(SHOWN) {
            Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
                Text::new(text.clone()).show(ui);
                Row::new().show(ui, |ui, _| {
                    if Button::new(tl!("Accept")).id_salt(("accept", i)).show(ui).clicked() {
                        done = Some(("review.takeCorrection", *i));
                    }
                    if Button::new(tl!("Ignore")).id_salt(("ignore", i)).show(ui).clicked() {
                        done = Some(("review.leaveCorrection", *i));
                    }
                });
            });
        }
        if let Some((command, i)) = done {
            run(app, st, command, json!({"index": i}));
        }
    });
}
