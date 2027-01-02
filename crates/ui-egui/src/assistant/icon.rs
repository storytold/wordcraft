//! The margin icon: Word's Copilot icon beside the paragraph the caret is in, with a prompt box and quick actions.

use craft::pages::ui::PageBody;
use craft::theme::{CustomVariant, States, Tokens, Variant, VariantLook};
use craft::ui::buttons::icon_button::IconButtonStyleKey;
use craft::ui::buttons::{Button, IconButton};
use craft::ui::contract::{Bind, BodyCx, Gap, PopupKind, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Divider, Text};
use craft::ui::layout_components::Stack;
use craft::ui::popover::Popover;
use craft::ui::text::TextField;
use egui::{Rect, Ui, vec2};
use serde_json::json;

use super::open;
use crate::WordApp;

/// The icon's size, in points.
pub(super) const ICON: f32 = 22.0;
/// Gap between the icon and the page body's left edge.
pub(super) const ICON_GAP: f32 = 10.0;

/// The icon's look: a popup's opaque surface, since the page under it stays white in the dark theme; the edge takes
/// the accent under the pointer.
const ON_PAGE: CustomVariant = CustomVariant::new::<IconButtonStyleKey>("wordcraft.assistant-icon", |tokens: &Tokens| {
    let (fill, ink) = (tokens.color.surface.raised, tokens.color.text.normal);
    let (edge, over) = (tokens.color.line.outline, tokens.color.accent.solid);
    VariantLook::new(States::new(fill, fill, fill, fill), States::new(ink, ink, ink, ink)).edge(States::new(edge, over, over, edge))
});

/// Whether the icon may be shown for the current app state.
pub(crate) fn icon_visible(app: &WordApp) -> bool {
    if !app.assistant.available() || !app.has_document() {
        return false;
    }
    // Reading Mode has no editing; neither does a modal dialog, the Backstage or the context
    // menu, which owns the pointer.
    if app.session.view.read_mode || app.modal_open() || app.ui.backstage || app.canvas.context_menu_open {
        return false;
    }
    // Never while a drag-select or a table drag is in progress, nor while keytips show.
    if app.canvas.drag_selecting() || crate::table_mouse::dragging(app) || app.keytips_active {
        return false;
    }
    // Body text only: headers, footers, notes, text boxes and equations keep their margins.
    app.session.sel.focus.story == wordcraft_doc::StoryRef::Body && app.session.math.is_none() && app.session.cell_range().is_none()
}

/// Where the icon sits: in the left margin beside `line` (the caret's line, or the selection's
/// first), `body_left` points from the page body's left edge, inside `viewport`. With the line
/// scrolled out of view the icon stays at the viewport's top or bottom edge, so it is always
/// there to click. `None` when the inputs are degenerate (NaN rects must never reach egui).
pub(super) fn icon_rect(line: Rect, body_left: f32, viewport: Rect) -> Option<Rect> {
    if !line.is_finite() || !body_left.is_finite() || !viewport.is_finite() || !viewport.is_positive() {
        return None;
    }
    let y = (line.center().y - ICON / 2.0).clamp(viewport.top() + ICON_GAP, (viewport.bottom() - ICON - ICON_GAP).max(viewport.top() + ICON_GAP));
    let x = (body_left - ICON_GAP - ICON).max(viewport.left() + 2.0);
    if x + ICON > viewport.right() {
        return None;
    }
    Some(Rect::from_min_size(egui::pos2(x, y), vec2(ICON, ICON)))
}

/// Draws the icon and its menu inside the page view's body.
pub(crate) fn floating_icon(app: &mut WordApp, ui: &mut Ui, body: &PageBody<'_>) {
    if !icon_visible(app) {
        app.assistant.icon_open = false;
        return;
    }
    let Some((line, body_left)) = crate::canvas::assistant_anchor(app, body.pages) else { return };
    let Some(rect) = icon_rect(line, body_left, body.view.rect) else { return };
    let selected = !app.session.sel.is_collapsed() && !app.session.selected_text().trim().is_empty();
    let empty_para = !selected && app.session.doc.para_at(&app.session.sel.focus).is_some_and(|p| p.plain_text().trim().is_empty());
    let name = if empty_para { tl!("Draft with GeenioAI") } else { tl!("GeenioAI") };
    let mut open = app.assistant.icon_open;
    let button = IconButton::new(crate::icons::spec("assistant"))
        .id_salt("assistant-icon")
        .label(name)
        .variant(Variant::Custom(ON_PAGE))
        .popup(PopupKind::Dialog)
        .expanded(open)
        .show_at(ui, rect);
    if button.response.clicked() {
        open = !open;
    }
    Popover::new(name, Bind::bound(&mut open)).opened_by(&button.response).show(ui, |ui, cx| menu(app, ui, cx, selected, empty_para));
    app.assistant.icon_open = open;
}

/// The icon's menu: a prompt box and the quick actions that fit where the caret is.
fn menu(app: &mut WordApp, ui: &mut Ui, cx: &mut BodyCx<'_>, selected: bool, empty_para: bool) {
    if !app.assistant.ready() {
        Text::new(tl!("Connect your account in the GeenioAI pane to start.")).show(ui);
        if Button::new(tl!("Open GeenioAI")).show(ui).clicked() {
            open(app);
            cx.request_close();
        }
        return;
    }
    let hint = if empty_para { tl!("Describe what you'd like to write") } else { tl!("Ask GeenioAI…") };
    let submitted = TextField::new(hint, Bind::bound(&mut app.assistant.quick_prompt)).placeholder(hint).submits().default_stop().show(ui).submitted;
    // An empty prompt asks nothing: Enter leaves the menu as it is.
    let can_send = !app.assistant.busy && !app.assistant.quick_prompt.trim().is_empty();
    let send = Button::new(if empty_para { tl!("Generate") } else { tl!("Send") }).variant(Variant::PRIMARY).enabled(can_send).show(ui);
    if (submitted || send.clicked()) && !app.assistant.quick_prompt.trim().is_empty() {
        send_quick_prompt(app, empty_para);
        cx.request_close();
        return;
    }
    let mut action = None;
    Divider::horizontal().show(ui);
    Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
        let actions: &[(&str, &str)] = if selected {
            &[
                ("Rewrite the selection", "Rewrite the selected text so it reads better, keeping its meaning, language and formatting."),
                ("Make it shorter", "Make the selected text shorter, keeping its meaning, language and formatting."),
                ("Fix spelling and grammar", "Fix the spelling and grammar of the selected text; change nothing else."),
                ("Summarize the selection", "Summarize the selected text in a few sentences, in the chat."),
            ]
        } else if empty_para {
            &[]
        } else {
            &[("Rewrite this paragraph", "Rewrite the paragraph the caret is in so it reads better, keeping its meaning, language and formatting.")]
        };
        for (label, prompt) in actions {
            if Button::new(tl!(*label)).variant(Variant::GHOST).enabled(!app.assistant.busy).show(ui).clicked() {
                action = Some(tl!(*prompt));
            }
        }
        if Button::new(tl!("Open GeenioAI")).variant(Variant::GHOST).show(ui).clicked() {
            open(app);
            app.assistant.focus_input = true;
            cx.request_close();
        }
    });
    if let Some(prompt) = action {
        quick(app, prompt, false);
        cx.request_close();
    }
}

/// The prompt box's text goes out; one that could not be sent stays in the box.
pub(super) fn send_quick_prompt(app: &mut WordApp, draft: bool) {
    let prompt = app.assistant.quick_prompt.clone();
    if quick(app, &prompt, draft) {
        app.assistant.quick_prompt.clear();
    }
}

/// A quick action: the pane opens and the prompt is sent; `false`, with the reason on the status line, when it was not.
fn quick(app: &mut WordApp, prompt: &str, draft: bool) -> bool {
    app.run("ui.assistant.ask", json!({"prompt": prompt, "draft": draft})).map_err(|e| app.status(e)).is_ok()
}
