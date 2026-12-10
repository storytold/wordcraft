//! The live outline for the text of the selected comment balloon.

use craft::behavior::{Input, Metrics, Sense};
use craft::pages::ui::PageBody;
use craft::ui::contract::{Common, Component, Cx, MeasureCx, PaintUi, Role, Show};
use craft::ui::primitives::{PaintShape, StrokeWidth};
use craft::ui::style::{ComponentStyle, StyleColor, StyleCx};
use egui::{CornerRadius, Rect, Response, Ui};
use wordcraft_doc::{InlineObject, Pos};

use super::{DocLayout, WordApp, page_doc, screen_rects};

/// An active balloon puts the caret on its start marker. Match the other marker by id so a
/// neighbouring comment on the same line keeps its ordinary shading.
pub(super) fn ranges(app: &WordApp, layout: &DocLayout) -> Vec<(usize, wordcraft_geom::Rect)> {
    let session = &app.session;
    if !session.balloons_shown() || !session.prefs.markup.comments {
        return Vec::new();
    }
    let Some(id) = app.canvas.selected_balloon() else { return Vec::new() };
    let native = &session.sel.focus;
    let Some(native_para) = session.doc.para_at(native) else { return Vec::new() };
    let is_start = |object: &InlineObject| matches!(object, InlineObject::CommentStart { id: marker } if *marker == id);
    if !native_para.object_at(native.off).is_some_and(&is_start) {
        return Vec::new();
    }
    let doc = page_doc(app);
    let (start, para) = if std::ptr::eq(doc, &session.doc) {
        (native.clone(), native_para)
    } else if let Some(para) = doc.para_at(native).filter(|para| para.object_at(native.off).is_some_and(&is_start)) {
        (native.clone(), para)
    } else {
        // A command preview can move the anchor and leave its own caret elsewhere.
        let Some(anchor) = doc.para_paths(native.story).into_iter().find_map(|path| {
            let para = doc.para(native.story, &path)?;
            let (off, _) = para.objects_with_offsets().find(|(_, object)| is_start(object))?;
            Some((Pos { story: native.story, path, off }, para))
        }) else {
            return Vec::new();
        };
        anchor
    };
    // Only outline a complete pair within one paragraph of the displayed document.
    let Some((end, _)) = para
        .objects_with_offsets()
        .find(|(off, object)| *off > start.off && matches!(object, InlineObject::CommentEnd { id: marker } if *marker == id))
    else {
        return Vec::new();
    };
    let end = Pos { off: end, ..start.clone() };
    layout.selection_rects(doc, &start, &end, session.page_hint)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::{pages::shown_layout, preview_sel, select_balloon};
    use serde_json::json;
    use wordcraft_doc::Document;
    use wordcraft_engine::{Selection, Session};

    #[test]
    fn selected_comment_outline_follows_its_markers_in_a_table_preview() {
        let mut app = WordApp::new(Session::new(Document::from_text("Before Amber after")), Default::default());
        app.run("select.text", json!({"text": "Amber"})).unwrap();
        let id = app.run("review.newComment", json!({"text": "Amber comment"})).unwrap()["id"].as_u64().unwrap() as u32;
        app.run("view.commentsPane", json!({"value": false})).unwrap();
        let anchor = Pos::body(0, "Before ".len());
        app.session.set_selection(Selection::caret(anchor.clone()));
        select_balloon(&mut app, id);
        let original = shown_layout(&mut app);
        let before = ranges(&app, &original);
        assert_eq!(before.len(), 1);
        let revision = app.session.rev();

        app.canvas.table_preview = Some((2, 2));
        let preview = shown_layout(&mut app);
        assert!(preview_sel(&app).unwrap().focus.path.cell().is_some(), "the preview put its own caret in the table");
        let shown = page_doc(&app);
        let moved = Pos::body(2, 0);
        let para = shown.para_at(&moved).expect("the split moved the commented word after the table");
        assert_eq!(para.plain_text(), "Amber after");
        assert!(matches!(para.object_at(0), Some(InlineObject::CommentStart { id: marker }) if *marker == id));
        assert!(shown.para_at(&anchor).unwrap().object_at(anchor.off).is_none(), "the original path and offset no longer name the marker");
        let end_offset = wordcraft_doc::para::OBJ.len_utf8() + "Amber".len();
        assert!(matches!(para.object_at(end_offset), Some(InlineObject::CommentEnd { id: marker }) if *marker == id));
        let end = Pos { off: end_offset, ..moved.clone() };
        let expected = preview.selection_rects(shown, &moved, &end, app.session.page_hint);
        assert_eq!(expected.len(), 1);
        assert_ne!(expected, before, "the displayed word moved away from the original outline");
        assert_eq!(ranges(&app, &preview), expected, "only the relocated comment range is outlined");
        assert_eq!(app.canvas.selected_balloon(), Some(id));
        assert_eq!(app.session.sel.focus, anchor);
        assert_eq!(app.session.rev(), revision);

        let restored = shown_layout(&mut app);
        assert!(preview_sel(&app).is_none());
        assert_eq!(ranges(&app, &restored), before, "the original outline returns on the next ordinary frame");
        assert_eq!(app.canvas.selected_balloon(), Some(id));
    }
}
