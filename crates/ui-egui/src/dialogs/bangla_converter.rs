//! Bangla script converter dialog (`tools.banglaConverter`): Unicode <-> ANSI (Bijoy / SutonnyMJ).

use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use egui::{Context, Ui};
use serde_json::json;

use super::host::{DialogHooks, Settle, open_with};
use crate::WordApp;

/// Opens the Bangla Converter dialog on `app.dialog_host`.
pub(crate) fn open(app: &mut WordApp, parent: Option<DialogId>) -> DialogId {
    let source_text = if app.session.sel.is_collapsed() { String::new() } else { app.session.selected_text() };
    let result_text = if source_text.is_empty() {
        String::new()
    } else if source_text.chars().any(|c| ('\u{0980}'..='\u{09FF}').contains(&c)) {
        wordcraft_engine::cmd::bangla::unicode_to_ansi(&source_text)
    } else {
        wordcraft_engine::cmd::bangla::ansi_to_unicode(&source_text)
    };
    let dialog = BanglaConverterDialog { source_text, result_text, replace_selection: false };
    open_with(app, parent, dialog, DialogHooks { prepare: None, settle })
}

struct BanglaConverterDialog {
    source_text: String,
    result_text: String,
    replace_selection: bool,
}

impl StackDialog for BanglaConverterDialog {
    type Result = String;

    fn id(&self) -> DialogId {
        dialog_id("banglaConverter")
    }

    fn key(&self) -> Option<&str> {
        Some("banglaConverter")
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<String>> {
        ui.set_min_width(580.0);
        ui.heading(tl!("Bangla Converter (Unicode <-> ANSI / SutonnyMJ)"));
        ui.label(tl!("Convert text between modern Unicode and legacy Bijoy/SutonnyMJ ANSI without external software."));
        ui.add_space(8.0);

        ui.label(tl!("Input Text:"));
        ui.add(egui::TextEdit::multiline(&mut self.source_text).desired_rows(5).desired_width(f32::INFINITY));

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button(tl!("Unicode → ANSI (SutonnyMJ)")).clicked() {
                self.result_text = wordcraft_engine::cmd::bangla::unicode_to_ansi(&self.source_text);
            }
            if ui.button(tl!("ANSI (SutonnyMJ) → Unicode")).clicked() {
                self.result_text = wordcraft_engine::cmd::bangla::ansi_to_unicode(&self.source_text);
            }
            if ui.button(tl!("Phonetic (English) → Bangla")).clicked() {
                self.result_text = wordcraft_engine::cmd::bangla::phonetic_transliterate(&self.source_text);
            }
        });

        ui.add_space(6.0);
        ui.label(tl!("Converted Output:"));
        ui.add(egui::TextEdit::multiline(&mut self.result_text).desired_rows(5).desired_width(f32::INFINITY));

        ui.add_space(8.0);
        let mut outcome = None;
        ui.horizontal(|ui| {
            if ui.button(tl!("Replace Selection")).clicked() && !self.result_text.is_empty() {
                self.replace_selection = true;
                outcome = Some(DialogResult::Ok(self.result_text.clone()));
            }
            if ui.button(tl!("Copy Output")).clicked() && !self.result_text.is_empty() {
                ui.ctx().copy_text(self.result_text.clone());
            }
            if ui.button(tl!("Close")).clicked() {
                outcome = Some(DialogResult::Cancel);
            }
        });
        outcome
    }
}

fn settle(app: &mut WordApp, _: &Context, id: DialogId) -> Settle {
    let Some(res) = app.dialog_host.take_by_id::<BanglaConverterDialog>(id) else {
        return Settle::Done;
    };
    if let DialogResult::Ok(text) = res {
        let _ = app.run("text.insert", json!({"text": text}));
    }
    Settle::Done
}
