//! Printer Properties where the driver has no window of its own (CUPS): its options in a dialog of ours.

use std::sync::mpsc::{self, Receiver, TryRecvError};

use craft::print::PrinterOption;
use craft::ui::contract::Bind;
use craft::ui::dialog::DialogId;
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog, ParamKind, ParamLayout};
use craft::ui::runtime::env::Label;
use craft::ui::sections::{DialogRole, FooterButton};

use crate::WordApp;
use crate::dialogs::host::{DialogHooks, Settle, open_with};

/// The button that puts the driver's own defaults back into the rows.
const DEFAULTS: &str = "defaults";

/// The options of one queue, read for the document that asked for them.
pub(super) struct DriverForm {
    document: u64,
    queue: String,
    options: Vec<PrinterOption>,
}

/// A driver's options being read on a worker.
pub(super) struct PendingForm(Receiver<DriverForm>);

/// What was changed in the dialog, for one job of `document` on `queue`.
pub(super) struct AcceptedOptions {
    pub(super) document: u64,
    pub(super) queue: String,
    values: Vec<(String, String)>,
}

impl super::DriverProperties {
    /// The options accepted for this document and queue, handed out once.
    pub(super) fn take_options_for(&mut self, document: u64, queue: Option<&str>) -> Vec<(String, String)> {
        let accepted = self.options.take_if(|accepted| accepted.document == document && queue == Some(accepted.queue.as_str()));
        accepted.map(|accepted| accepted.values).unwrap_or_default()
    }
}

/// Reads the options of `queue` off the UI thread; [`poll`] opens the dialog once they are there.
pub(super) fn request(app: &mut WordApp, ctx: &egui::Context, read: fn(&str) -> Vec<PrinterOption>, document: u64, queue: String) {
    if app.print.driver_properties.pending.is_some() {
        return;
    }
    let (send, receive) = mpsc::channel();
    let ctx = ctx.clone();
    let worker = std::thread::Builder::new().name("printer-options".to_owned()).spawn(move || {
        let options = read(&queue);
        let _ = send.send(DriverForm { document, queue, options });
        ctx.request_repaint();
    });
    match worker {
        Ok(_) => app.print.driver_properties.pending = Some(PendingForm(receive)),
        Err(error) => app.status(crate::i18n::fmt(tl!("Could not open printer properties: {error}"), &[("error", &error.to_string())])),
    }
}

/// Opens the dialog once the driver has answered, unless the document or the printer changed meanwhile.
pub(crate) fn poll(app: &mut WordApp, ctx: &egui::Context) {
    let Some(PendingForm(receiver)) = &app.print.driver_properties.pending else { return };
    let form = match receiver.try_recv() {
        Ok(form) => form,
        Err(TryRecvError::Disconnected) => {
            app.print.driver_properties.pending = None;
            return;
        }
        Err(TryRecvError::Empty) => {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
    };
    app.print.driver_properties.pending = None;
    if form.document == app.session.document_id() && form.queue == super::printer_name(&app.printing.settings) {
        open(app, ctx, form);
    }
}

fn open(app: &mut WordApp, ctx: &egui::Context, form: DriverForm) {
    let accepted = app.print.driver_properties.options.as_ref().filter(|a| a.document == form.document && a.queue == form.queue);
    let mut fields = DialogFields::new();
    for option in &form.options {
        let chosen = accepted.and_then(|a| a.values.iter().find(|(key, _)| *key == option.key)).map(|(_, value)| value);
        fields.set(option.key.clone(), chosen.unwrap_or(&option.default).clone());
    }
    let title = crate::i18n::fmt(tl!("{printer} Properties"), &[("printer", &form.queue)]);
    let options = form.options.clone();
    let dialog = HostedParamDialog::new(ctx, "printerProperties", fields, move |fields| {
        let defaults = FooterButton::new(Label::from(tl!("Printer Defaults").to_owned()), DialogRole::Other).enabled(!options.is_empty());
        ParamDialog::command("printerProperties", title.clone(), rows(&options))
            .values(Bind::bound(fields))
            .layout(ParamLayout::Document)
            .caption_column(true)
            .alt_resets(false)
            .extra_buttons(vec![(DEFAULTS.to_owned(), defaults)])
    });
    app.print.driver_properties.form = Some(form);
    open_with(app, None, dialog.held_ok(), DialogHooks { prepare: None, settle });
}

/// The driver's options under the driver's own group headings; their names are the driver's text, not ours.
fn rows(options: &[PrinterOption]) -> Vec<Param> {
    if options.is_empty() {
        let none = Label::from(tl!("This printer offers no settings of its own.").to_owned());
        return vec![Param::read_only_text("none", Label::default(), none)];
    }
    let mut rows = Vec::new();
    for group in options.chunk_by(|a, b| a.group == b.group) {
        if let Some(first) = group.first().filter(|first| !first.group.is_empty()) {
            rows.push(Param::section(Label::from(first.group.clone())));
        }
        rows.extend(group.iter().map(|option| {
            let choices = option.choices.iter().map(|(id, name)| (id.clone(), Label::from(name.clone()))).collect();
            Param::new(&option.key, Label::from(option.label.clone()), ParamKind::choice(choices, None))
        }));
    }
    rows
}

/// Printer Defaults fills the rows, OK keeps what differs from the defaults for the next job, Cancel changes nothing.
fn settle(app: &mut WordApp, ctx: &egui::Context, id: DialogId) -> Settle {
    let Some(dialog) = app.dialog_host.get_mut_by_id::<HostedParamDialog>(id) else {
        app.print.driver_properties.form = None;
        return Settle::Done;
    };
    let Some(form) = &app.print.driver_properties.form else { return Settle::Keep };
    if dialog.take_action().as_deref() == Some(DEFAULTS) {
        for option in &form.options {
            dialog.set_field(option.key.clone(), option.default.clone().into());
        }
        ctx.request_repaint();
    }
    if let Some(result) = dialog.take_ok() {
        let changed = form.options.iter().filter_map(|option| {
            let value = result.fields.text(&option.key).filter(|value| *value != option.default)?;
            Some((option.key.clone(), value.to_owned()))
        });
        let accepted = AcceptedOptions { document: form.document, queue: form.queue.clone(), values: changed.collect() };
        app.print.driver_properties.options = Some(accepted);
        dialog.answer_ok(Ok(()));
        ctx.request_repaint();
    }
    Settle::Keep
}
