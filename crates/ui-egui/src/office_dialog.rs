//! The dialogs that keep their own window instead of sitting on the framework's `DialogHost`:
//! the Developer dialogs, Add-ins, an add-in's own dialog (protocol 1.2) and Share. They carry
//! their own titles and words — an add-in's title is the add-in's — and the frame draws the open
//! one once per pass through [`show`].

use egui::{Context, Id};

use crate::WordApp;
use crate::dialogs::dialogs_developer::DevDialog;

/// The dialog open in its own window (see [`WordApp::dialog`]). Serialized the way the UI state
/// a script reads has always been: tagged by a `dialog` key, the variant in camel case.
#[derive(Clone, Debug, serde::Serialize)]
#[serde(tag = "dialog", rename_all = "camelCase")]
pub enum OfficeDialog {
    /// Developer › Code: Macros, Visual Basic, Macro Security, Ribbon Buttons.
    Developer(DevDialog),
    /// Insert › Add-ins › Get Add-ins, Developer › Add-ins.
    AddIns,
    /// An add-in's own dialog (protocol 1.2): a list, a form or a message.
    Plugin(Box<crate::plugin_dialog::PluginDialog>),
    /// Share: start or join a live session (drawn by `collab_ui::show_dialog`).
    Share(crate::collab_ui::ShareDialog),
}

impl OfficeDialog {
    /// Whether this is a Visual Basic editor with drafts not yet committed to the document.
    pub fn dirty_vba(&self) -> bool {
        matches!(
            self,
            OfficeDialog::Developer(crate::dialogs_developer::DevDialog::VisualBasic(e)) if e.dirty || !e.parked.is_empty()
        )
    }

    /// The name the dialog opened under (`ui.dialog`'s `name`).
    pub fn name(&self) -> &'static str {
        match self {
            OfficeDialog::Developer(d) => d.name(),
            OfficeDialog::AddIns => "addIns",
            OfficeDialog::Plugin(_) => "pluginDialog",
            OfficeDialog::Share(_) => "collabShare",
        }
    }

    /// The window's title.
    fn title(&self) -> &'static str {
        match self {
            OfficeDialog::Developer(d) => d.title(),
            OfficeDialog::AddIns => "Add-ins",
            OfficeDialog::Plugin(_) => "Add-in",
            OfficeDialog::Share(_) => "Live Session",
        }
    }
}

/// The id a dialog of this kind opens under, for the command that opened it (`ui.dialog`).
pub fn id(key: &str) -> craft::ui::dialog::DialogId {
    craft::ui::dialog::dialog_id(key)
}

/// Frames a dialog stays centred: the first one measures it, the second centres that size.
const DIALOG_CENTRED_FRAMES: u8 = 2;

/// The open dialog, as (window id, frames it has been centred for).
fn dialog_top_key() -> Id {
    Id::unique("dialog_top")
}

/// Places a dialog: centred for its first frames, then left where it is with its top-centre point
/// as the pivot, so a taller or shorter one only moves its bottom edge.
pub(crate) fn place_dialog<'a>(ctx: &Context, id: Id, w: egui::Window<'a>) -> egui::Window<'a> {
    let w = w.pivot(egui::Align2::CENTER_TOP);
    match ctx.data(|d| d.get_temp::<Option<(Id, u8)>>(dialog_top_key())).flatten() {
        Some((open, frames)) if open == id && frames >= DIALOG_CENTRED_FRAMES => w,
        _ => w.anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, -40.0)),
    }
}

/// After a frame of a dialog: counts the frames it has been centred for.
pub(crate) fn count_dialog_frame(ctx: &Context, id: Id) {
    let frames = match ctx.data(|d| d.get_temp::<Option<(Id, u8)>>(dialog_top_key())).flatten() {
        Some((open, frames)) if open == id => frames,
        _ => 0,
    };
    if frames < DIALOG_CENTRED_FRAMES {
        ctx.data_mut(|d| d.insert_temp(dialog_top_key(), Some((id, frames + 1))));
    }
}

/// Draws the dialog open in its own window, one pass; without one, nothing is drawn and the
/// centring state of the last one is dropped.
pub fn show(app: &mut WordApp, ctx: &Context) {
    // The add-in's own dialog and Share have their own titles and words, drawn by their modules.
    if matches!(app.dialog, Some(OfficeDialog::Plugin(_))) {
        crate::plugin_dialog::show(app, ctx);
        return;
    }
    if matches!(app.dialog, Some(OfficeDialog::Share(_))) {
        crate::collab_ui::show_dialog(app, ctx);
        return;
    }
    let Some(mut d) = app.dialog.take() else {
        ctx.data_mut(|d| d.remove_temp::<Option<(Id, u8)>>(dialog_top_key()));
        return;
    };
    let title = d.title();
    let id = Id::unique(("dialog", title));
    let mut open = true;
    let mut close = false;
    let window = egui::Window::new(tl!(title)).id(id).collapsible(false).resizable(false).open(&mut open);
    let shown = place_dialog(ctx, id, window).show(ctx, |ui| {
        ui.set_min_width(340.0);
        close = crate::rtl::root(ui, |ui| match &mut d {
            OfficeDialog::Developer(dev) => crate::dialogs_developer::body(app, ui, dev),
            OfficeDialog::AddIns => {
                ui.set_width(720.0);
                egui::ScrollArea::vertical().max_height(520.0).show(ui, |ui| crate::plugin_ui::page(app, ui, true));
                ui.add_space(8.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.button(tl!("Close")).clicked()).inner
            }
            // Drawn by `plugin_dialog::show` and `collab_ui::show_dialog`, never here.
            OfficeDialog::Plugin(_) | OfficeDialog::Share(_) => false,
        });
    });
    // The window's own close button (✕), and Escape as a Word dialog takes it -- unless Escape
    // is closing a popup (a combo box's list, a colour picker) inside the dialog.
    close |= !open;
    close |= ctx.input(|i| i.key_pressed(egui::Key::Escape)) && !egui::Popup::is_any_open(ctx) && app.dialog_host.is_empty();
    if let Some(shown) = &shown {
        count_dialog_frame(ctx, id);
        // Modal: the window under it keeps the pointer until this one closes, as Word's dialogs do.
        ctx.move_to_top(shown.response.layer_id);
        ctx.memory_mut(|m| m.set_modal_layer(shown.response.layer_id));
    }
    if close {
        if d.dirty_vba() {
            app.dialog = Some(d);
            if let Err(e) = app.commit_vba_drafts() {
                app.status(e);
                close = false;
            } else if app.dialog.as_ref().is_some_and(|d| d.dirty_vba()) {
                let foreign = matches!(
                    &app.dialog,
                    Some(OfficeDialog::Developer(crate::dialogs_developer::DevDialog::VisualBasic(e)))
                        if e.document.is_some_and(|d| d != app.session.document_id())
                );
                app.status(if foreign {
                    "this Visual Basic editor belongs to another document; switch to that document to save or close it"
                } else {
                    "some Visual Basic drafts belong to modules removed outside the editor and were not saved; select each parked draft and choose Save first"
                });
                close = false;
            } else {
                app.dialog = None;
            }
        }
        if close {
            app.canvas.focus_pending = true;
        }
    } else if app.dialog.is_none() {
        // A command that opened its own dialog (Add-ins › Run, an add-in's follow-up) owns the
        // slot now; putting AddIns back would discard it (#8297).
        app.dialog = Some(d);
    }
}
