//! The live outline for the text of the selected comment: its balloon's, or its card's in the Comments pane.

use craft::behavior::{Input, Metrics, Sense};
use craft::pages::ui::PageBody;
use craft::ui::contract::{Common, Component, Cx, MeasureCx, PaintUi, Role, Show};
use craft::ui::primitives::{PaintShape, StrokeWidth};
use craft::ui::style::{ComponentStyle, StyleColor, StyleCx};
use egui::{CornerRadius, Rect, Response, Ui};
use wordcraft_doc::{Document, InlineObject, Pos};

use super::{DocLayout, WordApp, page_doc, screen_rects};
use crate::i18n;

/// The selected comment and its start marker in the session's document: the selected balloon's, which puts the caret
/// on that marker, or the comment picked in the Comments pane (#10108), which leaves the caret where it was.
fn selected(app: &WordApp) -> Option<(u32, Pos)> {
    let session = &app.session;
    if !session.view.show_markup || !session.prefs.markup.comments {
        return None;
    }
    if session.balloons_shown() {
        return Some((app.canvas.selected_balloon()?, session.sel.focus.clone()));
    }
    let (document, id) = app.canvas.pane_comment?;
    if !session.view.comments_pane || document != session.document_id() {
        return None;
    }
    anchor(session, id)
}

/// The comment whose markers comment `id` is on, and its start marker: its own, or for a reply without markers the
/// nearest comment up its thread that has them. A reply can answer a reply; the walk takes at most one step per
/// comment, so a loop of parents ends.
fn anchor(session: &wordcraft_engine::Session, id: u32) -> Option<(u32, Pos)> {
    let list = wordcraft_engine::cmd::review::comment_list(session);
    let mut comment = id;
    for _ in 0..=session.doc.comments.len() {
        if let Some(pos) = list.iter().find(|(c, _)| *c == comment).and_then(|(_, pos)| pos.clone()) {
            return Some((comment, pos));
        }
        comment = session.doc.comments.get(&comment)?.parent?;
    }
    None
}

/// Where Go to on comment `id`'s card in the Comments pane goes: its start marker, or for a reply without markers
/// that of the comment its thread is on.
pub(crate) fn go_to_anchor(session: &wordcraft_engine::Session, id: u32) -> Option<Pos> {
    anchor(session, id).map(|(_, pos)| pos)
}

/// The selected comment's range in the displayed document, from its start marker to its end marker. Matching the other
/// marker by id keeps a neighbouring comment on the same line in its ordinary shading.
fn span(app: &WordApp) -> Option<(&Document, Pos, Pos)> {
    let session = &app.session;
    let (id, native) = selected(app)?;
    let native_para = session.doc.para_at(&native)?;
    let is_start = |object: &InlineObject| matches!(object, InlineObject::CommentStart { id: marker } if *marker == id);
    if !native_para.object_at(native.off).is_some_and(&is_start) {
        return None;
    }
    let doc = page_doc(app);
    let (start, para) = if std::ptr::eq(doc, &session.doc) {
        (native.clone(), native_para)
    } else if let Some(para) = doc.para_at(&native).filter(|para| para.object_at(native.off).is_some_and(&is_start)) {
        (native.clone(), para)
    } else {
        // A command preview can move the anchor and leave its own caret elsewhere.
        doc.para_paths(native.story).into_iter().find_map(|path| {
            let para = doc.para(native.story, &path)?;
            let (off, _) = para.objects_with_offsets().find(|(_, object)| is_start(object))?;
            Some((Pos { story: native.story, path, off }, para))
        })?
    };
    // Only mark a complete pair within one paragraph of the displayed document.
    let (end, _) = para
        .objects_with_offsets()
        .find(|(off, object)| *off > start.off && matches!(object, InlineObject::CommentEnd { id: marker } if *marker == id))?;
    let end = Pos { off: end, ..start.clone() };
    Some((doc, start, end))
}

/// The page rects of the selected comment's range, outlined over the ordinary comment shading.
pub(super) fn ranges(app: &WordApp, layout: &DocLayout) -> Vec<(usize, wordcraft_geom::Rect)> {
    span(app).map(|(doc, start, end)| layout.selection_rects(doc, &start, &end, app.session.page_hint)).unwrap_or_default()
}

/// Says which text the newly selected comment is on: its outline is drawn on the page, away from the focus, so a
/// screen reader would not hear of it otherwise.
pub(crate) fn announce(app: &mut WordApp) {
    let Some((doc, start, end)) = span(app) else { return };
    let text: String = doc.copy_range(&start, &end).plain_text().chars().filter(|c| *c != wordcraft_doc::para::OBJ).collect();
    let text = text.trim().to_owned();
    if !text.is_empty() {
        crate::announce::say(app, i18n::fmt(tl!("Comment on: {text}"), &[("text", &text)]));
    }
}

/// Selects comment `id` from its card in the Comments pane: its range is outlined on the page, as a selected balloon's
/// is. With `say`, as when focus arrives at the card or its Go to is pressed, its text is also announced; a field that
/// keeps the focus picks it again each frame without a word.
pub(crate) fn select_pane_comment(app: &mut WordApp, id: u32, say: bool) {
    app.canvas.pane_comment = Some((app.session.document_id(), id));
    if say {
        announce(app);
    }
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
        CommentMarkStyle { metrics: Metrics::new(), outline: cx.color(cx.tokens.color.accent.indicator) }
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

    /// #10108: a reply to a reply, which has no markers, is on the text of the comment at the top of its thread; a loop
    /// of parents with no markers on it outlines nothing, and ends.
    #[test]
    fn a_reply_to_a_reply_outlines_the_text_its_thread_is_on() {
        let mut app = WordApp::new(Session::new(Document::from_text("Before Amber after")), Default::default());
        app.run("select.text", json!({"text": "Amber"})).unwrap();
        let root = app.run("review.newComment", json!({"text": "Amber comment"})).unwrap()["id"].clone();
        let reply = app.run("review.reply", json!({"id": root, "text": "First reply"})).unwrap()["id"].clone();
        let nested = app.run("review.reply", json!({"id": reply, "text": "Second reply"})).unwrap()["id"].as_u64().unwrap() as u32;
        app.run("view.commentsPane", json!({"value": true})).unwrap();
        let root = root.as_u64().unwrap() as u32;
        let layout = shown_layout(&mut app);
        app.canvas.pane_comment = Some((app.session.document_id(), root));
        let on_root = ranges(&app, &layout);
        assert_eq!(on_root.len(), 1);
        app.canvas.pane_comment = Some((app.session.document_id(), nested));
        assert_eq!(ranges(&app, &layout), on_root, "the nested reply outlines its thread's text");

        let reply = reply.as_u64().unwrap() as u32;
        for (id, parent) in [(reply, nested), (nested, reply)] {
            app.session.doc.comments.get_mut(&id).unwrap().parent = Some(parent);
        }
        assert!(ranges(&app, &layout).is_empty(), "a loop of replies has no text to outline");
    }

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
