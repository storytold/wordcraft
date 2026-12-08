//! The live outline for the text of the selected comment balloon.

use craft::behavior::{Input, Metrics, Sense};
use craft::pages::ui::PageBody;
use craft::ui::contract::{Common, Component, Cx, MeasureCx, PaintUi, Role, Show};
use craft::ui::primitives::{PaintShape, StrokeWidth};
use craft::ui::style::{ComponentStyle, StyleColor, StyleCx};
use egui::{CornerRadius, Rect, Response, Ui};
use wordcraft_doc::InlineObject;

use super::{DocLayout, WordApp, screen_rects};

/// An active balloon puts the caret on its start marker. Match the other marker by id so a
/// neighbouring comment on the same line keeps its ordinary shading.
pub(super) fn ranges(app: &WordApp, layout: &DocLayout) -> Vec<(usize, wordcraft_geom::Rect)> {
    let session = &app.session;
    if !session.balloons_shown() || !session.prefs.markup.comments {
        return Vec::new();
    }
    let Some(id) = app.canvas.selected_balloon() else { return Vec::new() };
    let start = &session.sel.focus;
    let Some(para) = session.doc.para_at(start) else { return Vec::new() };
    if !matches!(para.object_at(start.off), Some(InlineObject::CommentStart { id: marker }) if *marker == id) {
        return Vec::new();
    }
    // The ordinary layout handles ranges spanning paragraphs and one-sided anchors. The live
    // mark here only outlines a complete pair in the caret's paragraph.
    let Some(end) = para
        .object_offsets()
        .into_iter()
        .find(|&off| off > start.off && matches!(para.object_at(off), Some(InlineObject::CommentEnd { id: marker }) if *marker == id))
    else {
        return Vec::new();
    };
    let end = wordcraft_doc::Pos { off: end, ..start.clone() };
    layout.selection_rects(&session.doc, start, &end, session.page_hint)
}

pub(super) fn show(app: &WordApp, ui: &mut Ui, layout: &DocLayout, body: &PageBody<'_>) {
    let rects = screen_rects(&ranges(app, layout), body.pages);
    if !rects.is_empty() {
        CommentMark { common: Common::new(), rects: &rects }.show_at(ui, body.rect);
    }
}

#[derive(Clone, Debug, PartialEq, ComponentStyle)]
struct CommentMarkStyle {
    #[style(metrics)]
    metrics: Metrics,
    outline: StyleColor,
}

#[derive(craft::ui::contract::Component, craft::ui::contract::Props)]
#[component(canvas_control)]
struct CommentMark<'a> {
    #[common]
    common: Common,
    rects: &'a [Rect],
}

impl Component for CommentMark<'_> {
    const ROLE: Role = Role::None;
    const INPUT: Input = Input::Display;
    const PARTS: bool = false;
    const STOPS: bool = false;
    const SHOWS_LABEL: bool = false;
    const OVERLAYS: bool = false;
    type Style = CommentMarkStyle;
    type Output = Response;

    fn style(cx: &StyleCx<'_>, _: CommentMarkStyleKey) -> CommentMarkStyle {
        CommentMarkStyle { metrics: Metrics::new(), outline: cx.color(cx.tokens.color.accent.solid) }
    }

    fn measure(&mut self, _: &MeasureCx<'_, Self>) -> egui::Vec2 {
        egui::Vec2::ZERO
    }

    fn sense(&self) -> Sense {
        Sense::empty()
    }

    fn paint(&mut self, ui: &mut PaintUi<'_>, cx: &Cx<'_, Self>) {
        let draw = ui.draw();
        for &rect in self.rects {
            draw.stroke(&PaintShape::Rect(rect, CornerRadius::ZERO), StrokeWidth::Medium, cx.style.outline);
        }
    }

    fn finish(self, cx: Cx<'_, Self>) -> Response {
        cx.response.clone()
    }
}
