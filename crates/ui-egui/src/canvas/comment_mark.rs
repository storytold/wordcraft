//! Outline the text of a hovered or selected comment in the margin or Comments pane.

use craft::behavior::{Input, Metrics, Sense};
use craft::pages::ui::PageBody;
use craft::ui::contract::{Common, Component, Cx, MeasureCx, PaintUi, Role, Show};
use craft::ui::primitives::{PaintShape, StrokeWidth};
use craft::ui::style::{ComponentStyle, StyleColor, StyleCx};
use egui::{CornerRadius, Rect, Response, Ui};
use wordcraft_doc::{Document, InlineObject, Pos, StoryRef};

use super::{DocLayout, WordApp, page_doc, screen_rects};
use crate::i18n;

/// Show the innermost complete comment on the text under the pointer. A hit can snap to a
/// neighbouring word, so the point must also lie in the range drawn on this page.
pub(super) fn tip(app: &WordApp, layout: &DocLayout, page: usize, x: f32, y: f32, pos: &Pos) -> Option<String> {
    let session = &app.session;
    let doc = page_doc(app);
    if !session.view.show_markup || !session.prefs.markup.comments || doc.comments.is_empty() {
        return None;
    }
    let para = doc.para_at(pos)?;
    if para.objects.is_empty() {
        return None;
    }
    let mut starts = std::collections::HashMap::new();
    let mut target = None;
    let point = wordcraft_geom::Point::new(x, y);
    for (off, object) in para.objects_with_offsets() {
        match object {
            InlineObject::CommentStart { id } => {
                starts.insert(*id, off);
            }
            InlineObject::CommentEnd { id } => {
                if let Some(start) = starts.remove(id)
                    && target.is_none_or(|(prev, _)| start > prev)
                {
                    // The caret hit can snap to the preceding comment's end marker.
                    let a = Pos { off: start, ..pos.clone() };
                    let b = Pos { off, ..pos.clone() };
                    if layout.selection_rects(doc, &a, &b, page).iter().any(|(pi, rect)| *pi == page && rect.contains(point)) {
                        target = Some((start, *id));
                    }
                }
            }
            _ => {}
        }
    }
    let (_, id) = target?;
    let comment = doc.comments.get(&id)?;
    let text = doc.plain_text(StoryRef::Part(comment.part));
    let mut chars = text.trim().chars();
    let mut preview: String = chars.by_ref().take(160).collect();
    if chars.next().is_some() {
        preview.push('…');
    }
    let author = if comment.author.trim().is_empty() { tl!("Author") } else { &comment.author };
    Some(format!("{}\n{}\n{}", tl!("Comment"), preview, author))
}

/// The selected comment and its start marker in the session's document: the selected balloon's, which puts the caret
/// on that marker, or the comment picked in the Comments pane (#10108), which leaves the caret where it was.
fn selected(app: &WordApp) -> Option<(u32, Pos)> {
    let session = &app.session;
    if !session.view.show_markup || !session.prefs.markup.comments {
        return None;
    }
    if session.balloons_shown()
        && let Some(id) = app.canvas.selected_balloon()
    {
        return Some((id, session.sel.focus.clone()));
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

/// The comment's range in the displayed document, from its start marker to its end marker. Matching the other
/// marker by id keeps a neighbouring comment on the same line in its ordinary shading.
fn span(app: &WordApp, target: Option<(u32, Pos)>) -> Option<(&Document, Pos, Pos)> {
    let session = &app.session;
    let (id, native) = target?;
    let native_para = session.doc.para_at(&native)?;
    let is_start = |object: &InlineObject| matches!(object, InlineObject::CommentStart { id: marker } if *marker == id);
    if !native_para.object_at(native.off).is_some_and(is_start) {
        return None;
    }
    let doc = page_doc(app);
    let (start, para) = if std::ptr::eq(doc, &session.doc) {
        (native.clone(), native_para)
    } else if let Some(para) = doc.para_at(&native).filter(|para| para.object_at(native.off).is_some_and(is_start)) {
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

/// Preview a hovered card with a complete range. Otherwise outline the selected
/// balloon or pane card. Only selection changes trigger an announcement.
pub(super) fn ranges(app: &WordApp, layout: &DocLayout) -> Vec<(usize, wordcraft_geom::Rect)> {
    let session = &app.session;
    let hovered = app
        .canvas
        .hovered_comment
        .filter(|(doc, _)| *doc == session.document_id() && session.view.show_markup && session.prefs.markup.comments)
        .filter(|_| session.balloons_shown() || session.view.comments_pane)
        .and_then(|(_, id)| anchor(session, id));
    span(app, hovered)
        .or_else(|| span(app, selected(app)))
        .map(|(doc, start, end)| layout.selection_rects(doc, &start, &end, session.page_hint))
        .unwrap_or_default()
}

/// Says which text the newly selected comment is on: its outline is drawn on the page, away from the focus, so a
/// screen reader would not hear of it otherwise.
pub(crate) fn announce(app: &mut WordApp) {
    let Some((doc, start, end)) = span(app, selected(app)) else { return };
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
    fn adjacent_comment_tip_uses_the_range_under_the_pointer() {
        let mut app = WordApp::new(Session::new(Document::from_text("AmberBlue")), Default::default());
        for word in ["Amber", "Blue"] {
            app.run("select.text", json!({"text": word})).unwrap();
            app.run("review.newComment", json!({"text": word})).unwrap();
        }
        let layout = shown_layout(&mut app);
        let para = app.session.doc.para_at(&Pos::body(0, 0)).unwrap();
        let end = para.objects_with_offsets().find(|(_, o)| matches!(o, InlineObject::CommentEnd { .. })).unwrap().0;
        let start = para.objects_with_offsets().find(|(i, o)| *i > end && matches!(o, InlineObject::CommentStart { .. })).unwrap().0;
        let a = Pos::body(0, start);
        let b = Pos::body(0, para.len());
        let (page, rect) = layout.selection_rects(&app.session.doc, &a, &b, 0)[0];
        let hit = tip(&app, &layout, page, rect.x + rect.w / 8.0, rect.y + rect.h / 2.0, &Pos::body(0, end));
        assert!(hit.is_some_and(|text| text.contains("Blue")));
    }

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
        let (page, rect) = expected[0];
        let text = tip(&app, &preview, page, rect.x + rect.w / 2.0, rect.y + rect.h / 2.0, &moved).unwrap();
        assert!(text.contains("Amber comment"));
        assert_eq!(app.canvas.selected_balloon(), Some(id));
        assert_eq!(app.session.sel.focus, anchor);
        assert_eq!(app.session.rev(), revision);

        let restored = shown_layout(&mut app);
        assert!(preview_sel(&app).is_none());
        assert_eq!(ranges(&app, &restored), before, "the original outline returns on the next ordinary frame");
        assert_eq!(app.canvas.selected_balloon(), Some(id));
    }
}
