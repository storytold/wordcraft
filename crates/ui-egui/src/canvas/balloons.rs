//! Comment and revision balloons beside the pages: this file turns the document's comments and tracked changes into
//! the framework's `BalloonItem`s, shows `CommentBalloons` and applies the edits its cards report. The selected card
//! and its drafts are `CanvasState::comments`, the one copy the Comments pane shares.

use std::collections::BTreeMap;

use craft::behavior::{Input, Metrics, Sense};
use craft::pages::ui::PlacedPage;
use craft::review::ui::{BalloonItem, BalloonPlace, CommentBalloons, CommentEdit};
use craft::review::{CommentAnchor, CommentMessage, CommentThread, Revision, RevisionKind, ThreadId};
use craft::ui::canvas::{CanvasScrollbars, ShownBars};
use craft::ui::contract::{Common, Component, Cx, MeasureCx, PaintUi, Role, Show};
use craft::ui::primitives::{PaintShape, StrokeWidth};
use craft::ui::style::{ComponentStyle, StyleColor, StyleCx};
use egui::{CornerRadius, Rect, Response};

use super::geometry::{FLOAT_WIDTH, floating_comments, markup_width, shown_comment};
use super::{Color32, CommentDisplay, DocLayout, Env, Pos, Pos2, StoryRef, Ui, WordApp, json};

/// The most cards per revision kind, or per visible page for comment threads.
const MAX_REVISIONS: usize = 500;

/// What a card shows.
enum What {
    Thread(CommentThread),
    Revision(Revision),
}

/// A card with the page, anchor (page points) and document position it hangs from.
struct Card {
    page: usize,
    anchor: Pos2,
    pos: Pos,
    what: What,
}

struct BalloonItems {
    cards: Vec<Card>,
}

/// Comment balloons in the markup area right of each page, joined to their anchors, with each comment's replies in
/// its card. Clicking a card selects it, like Word: a double click makes its text editable in place, with Reply, Resolve and
/// Delete (the same commands as the Comments pane).
pub(crate) fn balloons(app: &mut WordApp, ui: &mut Ui, out: &craft::pages::ui::PageViewOutput, layout: &DocLayout, view: Rect) {
    app.canvas.balloon_rects.clear();
    let mw = markup_width(app);
    let float = floating_comments(app);
    // With no balloon on screen the selected one is left, writing back what was typed in it, unless a reply field of
    // the open Comments pane in that thread has the keyboard: the reply typed there is the pane's to post (#7907).
    let gone = |app: &WordApp, id: u32| {
        ((mw <= 0.0 && !float) && !crate::panes::replying_in_pane(app, ui.ctx(), id)) || !app.session.doc.comments.contains_key(&id)
    };
    if app.canvas.selected_balloon().is_some_and(|id| gone(app, id)) {
        deselect_balloon(app);
    }
    if mw <= 0.0 && !float {
        return;
    }
    let only_shown = app.session.prefs.markup.comment_display == CommentDisplay::Selected;
    let shown = shown_comment(app);
    // First author takes the app's accent blue, followed by the theme's categorical data colours.
    let color_tokens = &Env::of(ui).tokens.color;
    let rgb = |c: craft::theme::Rgba| Color32::from_rgb(c.0[0], c.0[1], c.0[2]);
    let mut palette: Vec<Color32> = vec![rgb(color_tokens.accent.solid)];
    palette.extend(color_tokens.data.series.iter().copied().map(rgb));
    let BalloonItems { cards } = collect_items(app, layout, only_shown, shown, &palette, out.pages.iter().map(|p| p.page));
    let items: Vec<BalloonItem<'_>> = cards
        .iter()
        .map(|c| match &c.what {
            What::Thread(thread) => BalloonItem::thread(thread, c.page, c.anchor),
            What::Revision(revision) => BalloonItem::revision(revision, c.page, c.anchor),
        })
        .collect();
    let scale = out.pages.first().map_or(1.0, |p| p.scale as f32);
    // The cards start a theme gap right of the page edge (left of it in RTL); leaving the same gap at the far side keeps
    // them inside the shaded column at every zoom, so there is no fixed minimum that could outgrow a narrow column.
    let gap = Env::of(ui).tokens.space.gap.row;
    let inset = |full: f32| (full - 2.0 * gap).max(gap);
    let (place, width) = if mw > 0.0 { (BalloonPlace::Column, inset(mw * scale)) } else { (BalloonPlace::Floating, inset(FLOAT_WIDTH * scale)) };
    let editable = crate::app::command_board::command_enabled(app, "review.editComment");
    // The shared cards render an inline editor for any draft they receive. Keep a refused
    // draft off the cards until Reopen, even when selection changes to another balloon.
    crate::panes::reconcile_active_comment_draft(app);
    let blocked_edit = if crate::panes::resolved_comment_draft(app).is_some() { app.canvas.comments.editing.take() } else { None };
    // `PageView` already consumed `ui`'s vertical flow; scope the balloons to the canvas viewport so
    // `CommentBalloons` sizes its `Leaders` clip to `view` instead of a 0-height strip at the bottom.
    // The viewport's scroll bars are painted by now, so the column and the cards end before them (#11865). The horizontal
    // bar shows only while the pages and their columns are wider than the viewport.
    let bars = if out.layout.size.width > f64::from(view.width()) { ShownBars::Both } else { ShownBars::Vertical };
    let view = CanvasScrollbars::clear_of(ui, view, false, bars);
    // A card is never wider than the cleared view, or its right edge would lie under the clip.
    let width = width.min(view.width());
    let shown = ui
        .scope_builder(egui::UiBuilder::new().max_rect(view), |ui| {
            ui.set_clip_rect(view.intersect(ui.clip_rect()));
            if mw > 0.0 {
                MarkupColumn { common: Common::new(), pages: &out.pages, width: mw }.show_at(ui, view);
            }
            CommentBalloons::new(tl!("Comments"), &out.pages, &items, &mut app.canvas.comments)
                .place(place)
                .width(width)
                .now(Some(now_unix_seconds()))
                .read_only(!editable)
                .show(ui)
        })
        .inner;
    if let Some(edit) = blocked_edit {
        app.canvas.comments.editing = Some(edit);
    } else {
        crate::panes::bind_balloon_comment_draft(app);
    }
    app.canvas.balloon_rects = shown.cards.iter().filter_map(|(t, r)| Some((app_id(*t)?, *r))).collect();
    let edits: Vec<_> = shown
        .edits
        .into_iter()
        .map(|edit| {
            // Resolve message ordinals in the document that produced the cards, before any edit changes it.
            let id = match &edit {
                CommentEdit::Edit { thread, index, .. } | CommentEdit::Delete { thread, index, .. } => {
                    app_id(*thread).and_then(|root| message_id(app, root, *index))
                }
                _ => None,
            };
            (edit, id)
        })
        .collect();
    for (edit, id) in edits {
        apply(app, &cards, edit, id);
    }
    open_edit_on_double_click(app, ui);
}

/// A double click on the selected card's own text opens its comment for editing, as craft's comments pane does. A click
/// that lands in a field or on a button (Reply, Resolve, the menu) is not one.
// lean: mouse only; a keyboard path (Enter/F2 on the selected card) is a follow-up.
fn open_edit_on_double_click(app: &mut WordApp, ui: &Ui) {
    let Some(id) = app.canvas.selected_balloon() else { return };
    if app.canvas.comments.editing.is_some() || ui.ctx().egui_wants_keyboard_input() {
        return;
    }
    let at = ui.input(|i| i.pointer.button_double_clicked(egui::PointerButton::Primary).then(|| i.pointer.interact_pos())).flatten();
    let Some(at) = at else { return };
    let on_card = app.canvas.balloon_rects.iter().any(|(i, r)| *i == id && r.contains(at));
    if !on_card || !crate::app::command_board::command_enabled(app, "review.editComment") {
        return;
    }
    let Some(c) = app.session.doc.comments.get(&id) else { return };
    if c.resolved {
        return;
    }
    let text = app.session.doc.plain_text(StoryRef::Part(c.part));
    crate::panes::set_comment_draft(app, id, text);
}

/// Applies what a card reported through the commands the Comments pane uses.
fn apply(app: &mut WordApp, cards: &[Card], edit: CommentEdit, addressed_message: Option<u32>) {
    match edit {
        CommentEdit::Select(threads) => {
            let Some(thread) = threads.first().copied() else { return };
            let Some(id) = app_id(thread) else { return };
            focus_balloon(app, id);
            let pos = cards.iter().find_map(|c| match &c.what {
                What::Thread(t) if t.id == thread => Some(c.pos.clone()),
                _ => None,
            });
            if let Some(pos) = pos {
                app.session.set_selection(wordcraft_engine::Selection::caret(pos));
                super::comment_mark::announce(app);
            }
        }
        CommentEdit::Edit { text, .. } => {
            let Some(id) = addressed_message else { return };
            if app.session.doc.comments.get(&id).is_some_and(|c| c.resolved) {
                crate::panes::set_comment_draft(app, id, text);
                let _ = crate::panes::commit_comment(app, id);
                return;
            }
            // An empty comment is deleted, as Word does.
            let _ = if text.trim().is_empty() {
                app.run("review.deleteComment", json!({"id": id}))
            } else {
                app.run("review.editComment", json!({"id": id, "text": text}))
            };
        }
        CommentEdit::Reply { thread, text, .. } => {
            let Some(id) = app_id(thread) else { return };
            if !text.trim().is_empty() {
                let _ = app.run("review.reply", json!({"id": id, "text": text.trim_end()}));
            }
        }
        CommentEdit::Mark { thread, marked: resolved, .. } | CommentEdit::Resolve { thread, resolved, .. } => {
            if let Some(id) = app_id(thread) {
                let _ = app.run("review.resolveComment", json!({"id": id, "value": resolved}));
            }
        }
        CommentEdit::Delete { index, .. } => {
            let Some(id) = addressed_message else { return };
            if index == 0 {
                deselect_balloon(app);
            }
            let _ = app.run("review.deleteComment", json!({"id": id}));
        }
        // The balloon cards report no other edit.
        _ => {}
    }
}

fn thread_id(id: u32) -> ThreadId {
    ThreadId(u64::from(id))
}

fn app_id(thread: ThreadId) -> Option<u32> {
    u32::try_from(thread.0).ok()
}

/// The ids of a thread's messages in card order: the comment, then its replies by id.
fn message_ids(app: &WordApp, id: u32) -> Vec<u32> {
    let mut replies: Vec<u32> = app.session.doc.comments.iter().filter(|(_, c)| c.parent == Some(id)).map(|(k, _)| *k).collect();
    replies.sort_unstable();
    std::iter::once(id).chain(replies).collect()
}

/// The comment id of message `index` of thread `id`.
fn message_id(app: &WordApp, id: u32, index: usize) -> Option<u32> {
    message_ids(app, id).get(index).copied()
}

/// Current Unix timestamp in seconds, used for relative comment ages.
fn now_unix_seconds() -> i64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        chrono::Utc::now().timestamp()
    }
    #[cfg(target_arch = "wasm32")]
    {
        (js_sys::Date::now() / 1000.0) as i64
    }
}

#[derive(Clone, Debug, PartialEq, ComponentStyle)]
struct MarkupColumnStyle {
    #[style(metrics)]
    metrics: Metrics,
    area: StyleColor,
    edge: StyleColor,
}

/// The shaded markup area beside each page and the vertical rule separating it from the paper.
#[derive(craft::ui::contract::Component, craft::ui::contract::Props)]
#[component(canvas_control)]
struct MarkupColumn<'a> {
    #[common]
    common: Common,
    pages: &'a [PlacedPage],
    width: f32,
}

impl Component for MarkupColumn<'_> {
    const ROLE: Role = Role::None;
    const INPUT: Input = Input::Display;
    const PARTS: bool = false;
    const STOPS: bool = false;
    const SHOWS_LABEL: bool = false;
    const OVERLAYS: bool = false;
    type Style = MarkupColumnStyle;
    type Output = Response;

    fn style(cx: &StyleCx<'_>, _: MarkupColumnStyleKey) -> MarkupColumnStyle {
        MarkupColumnStyle { metrics: Metrics::new(), area: cx.color(cx.tokens.color.surface.chrome), edge: cx.color(cx.tokens.color.line.divider) }
    }

    fn measure(&mut self, _: &MeasureCx<'_, Self>) -> egui::Vec2 {
        egui::Vec2::ZERO
    }

    fn sense(&self) -> Sense {
        Sense::empty()
    }

    fn paint(&mut self, ui: &mut PaintUi<'_>, cx: &Cx<'_, Self>) {
        let rtl = cx.env.direction().is_rtl();
        let draw = ui.draw();
        for page in self.pages {
            let w = self.width * page.scale as f32;
            let area = if rtl {
                Rect::from_min_max(Pos2::new(page.rect.min.x - w, page.rect.min.y), Pos2::new(page.rect.min.x, page.rect.max.y))
            } else {
                Rect::from_min_max(Pos2::new(page.rect.max.x, page.rect.min.y), Pos2::new(page.rect.max.x + w, page.rect.max.y))
            };
            if area.intersects(cx.rect) {
                draw.fill(&PaintShape::Rect(area, CornerRadius::ZERO), cx.style.area);
                let x = if rtl { area.max.x } else { area.min.x };
                draw.stroke(&PaintShape::Path(vec![Pos2::new(x, area.min.y), Pos2::new(x, area.max.y)]), StrokeWidth::Thin, cx.style.edge);
            }
        }
    }

    fn finish(self, cx: Cx<'_, Self>) -> Response {
        cx.response.clone()
    }
}

/// Seconds since the epoch of a comment's ISO 8601 date; a date without a zone is read as UTC, an unreadable one is 0.
fn unix_seconds(date: &str) -> i64 {
    use chrono::{DateTime, NaiveDateTime};
    DateTime::parse_from_rfc3339(date)
        .map(|d| d.timestamp())
        .or_else(|_| NaiveDateTime::parse_from_str(date, "%Y-%m-%dT%H:%M:%S").map(|d| d.and_utc().timestamp()))
        .unwrap_or(0)
}

/// The thread of comment `id`: the comment and its replies.
fn thread_of(app: &WordApp, id: u32, replies: &[u32], page: usize, anchor: Pos2, color: Color32) -> Option<CommentThread> {
    let root = app.session.doc.comments.get(&id)?;
    let messages = std::iter::once(id)
        .chain(replies.iter().copied())
        .filter_map(|cid| {
            let c = app.session.doc.comments.get(&cid)?;
            let created = c.date_utc.as_deref().map(unix_seconds).filter(|t| *t > 0).unwrap_or_else(|| unix_seconds(&c.date));
            let text = app.session.doc.plain_text(StoryRef::Part(c.part)).trim().to_string();
            Some(CommentMessage { author: author_name(&c.author), created, modified: None, text, reactions: Vec::new(), read: true, deletable: true })
        })
        .collect();
    Some(CommentThread {
        id: thread_id(id),
        anchor: CommentAnchor::Page { page, at: [f64::from(anchor.x), f64::from(anchor.y)] },
        kind: None,
        color: Some([color.r(), color.g(), color.b()]),
        messages,
        statuses: Vec::new(),
        reply_statuses: Vec::new(),
        // The checkmark and Resolve/Reopen show the same saved discussion state.
        marked: root.resolved,
        locked: false,
        resolved: root.resolved,
    })
}

/// The cards of the comments and tracked changes the markup preferences show: replies hang under their parent,
/// `Selected` shows only the shown comment, and formatting, moves and deletions follow the markup preferences.
fn collect_items(
    app: &WordApp,
    layout: &DocLayout,
    only_shown: bool,
    shown: Option<u32>,
    palette: &[Color32],
    visible: impl Iterator<Item = usize>,
) -> BalloonItems {
    let comments_by_id = &app.session.doc.comments;
    // Replies hang under the comment they answer rather than getting balloons of their own.
    let is_reply = |comment: &wordcraft_doc::Comment| comment.parent.is_some_and(|parent| comments_by_id.contains_key(&parent));
    let mut cards: Vec<Card> = Vec::new();
    let mut authors = BTreeMap::new();
    let mut pages: BTreeMap<_, Vec<_>> = visible.map(|page| (page, Vec::new())).collect();
    let markup = &app.session.prefs.markup;
    let comments = if markup.comments { wordcraft_engine::cmd::review::comment_list(&app.session) } else { Vec::new() };
    for (id, pos) in comments {
        let Some(pos) = pos else { continue };
        let Some(comment) = comments_by_id.get(&id) else { continue };
        if is_reply(comment) || (only_shown && shown != Some(id)) {
            continue;
        }
        let Some((page, anchor)) = anchor_of(layout, app.session.page_hint, &pos) else { continue };
        // Assign colours in document order so scrolling never changes a visible author's colour.
        let next = authors.len();
        let ai = *authors.entry(author_name(&comment.author)).or_insert(next);
        let Some(threads) = pages.get_mut(&page) else { continue };
        if threads.len() == MAX_REVISIONS {
            // A comment reached by navigation or the Comments pane must still have its card.
            if shown != Some(id) {
                continue;
            }
            threads.pop();
        }
        let color = palette.get(ai % palette.len().max(1)).copied().unwrap_or(Color32::GRAY);
        threads.push((id, anchor, pos, color));
    }
    // Index replies once in message_ids order (the document stores comments by id).
    let mut replies: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    if pages.values().any(|threads| !threads.is_empty()) {
        for (&id, comment) in comments_by_id {
            if let Some(parent) = comment.parent {
                replies.entry(parent).or_default().push(id);
            }
        }
    }
    for (page, threads) in pages {
        for (id, anchor, pos, color) in threads {
            let replies = replies.get(&id).map(Vec::as_slice).unwrap_or_default();
            if let Some(thread) = thread_of(app, id, replies, page, anchor, color) {
                cards.push(Card { page, anchor, pos, what: What::Thread(thread) });
            }
        }
    }
    let revision = |cards: &mut Vec<Card>, pos: Pos, kind: RevisionKind, author: String, text: String| {
        if let Some((page, anchor)) = anchor_of(layout, app.session.page_hint, &pos) {
            let revision = Revision { kind, heading: author_name(&author), details: vec![text] };
            cards.push(Card { page, anchor, pos, what: What::Revision(revision) });
        }
    };
    if markup.formatting {
        for (pos, author, props, style_id) in wordcraft_engine::cmd::review::format_changes(&app.session).into_iter().take(MAX_REVISIONS) {
            let style = style_id.as_deref().and_then(|id| app.session.doc.styles.get(id)).map(crate::i18n::style_name);
            let what = crate::panes::describe_format_change(&props, style.as_deref()).join(", ");
            let text = if what.is_empty() { tl!("Formatted").to_string() } else { format!("{}: {what}", tl!("Formatted")) };
            revision(&mut cards, pos, RevisionKind::Changed, author, text);
        }
    }
    if markup.insertions_deletions {
        for (pos, author, from) in wordcraft_engine::cmd::review::move_changes(&app.session).into_iter().take(MAX_REVISIONS) {
            let (kind, text) = if from { (RevisionKind::Deleted, tl!("Moved from")) } else { (RevisionKind::Inserted, tl!("Moved to")) };
            revision(&mut cards, pos, kind, author, text.to_string());
        }
    }
    if app.session.revisions_in_balloons() {
        for deletion in wordcraft_engine::cmd::review::deletion_balloons(&app.session) {
            let text = format!("{}: {}", tl!("Deleted"), deletion.text);
            revision(&mut cards, deletion.at, RevisionKind::Deleted, deletion.author, text);
        }
    }
    BalloonItems { cards }
}

/// The page and the point (page points) a card at `pos` hangs from: the bottom of the commented line.
fn anchor_of(layout: &DocLayout, page_hint: usize, pos: &Pos) -> Option<(usize, Pos2)> {
    let caret = layout.caret_on(pos, page_hint)?;
    Some((caret.page, Pos2::new(caret.x, caret.top + caret.height)))
}

fn author_name(a: &str) -> String {
    if a.is_empty() { tl!("Author").to_string() } else { a.to_string() }
}

/// Writes back the drafts of the thread of comment `id`: each message's edit and the reply.
fn write_back(app: &mut WordApp, id: u32) {
    for c in message_ids(app, id) {
        // A refusal is on the status line; the draft stays for when the balloon is selected again.
        let _ = crate::panes::commit_comment(app, c);
    }
    let _ = crate::panes::commit_reply(app, id);
}

/// Makes comment `id` the selected card, writing back the draft of the one edited before. As in Word, selecting a card
/// puts no message into edit (that hides its Reply); an edit starts on a double click on the selected card.
fn focus_balloon(app: &mut WordApp, id: u32) {
    let before = app.canvas.comments.editing.as_ref().and_then(|(t, ..)| app_id(*t)).filter(|b| *b != id);
    if let Some(before) = before {
        write_back(app, before);
    }
    app.canvas.comments.selected = craft::behavior::Selection::single(thread_id(id));
}

/// Select a comment's balloon (no edit opens), writing back any edit in the one selected before.
pub fn select_balloon(app: &mut WordApp, id: u32) {
    if app.canvas.selected_balloon() == Some(id) {
        return;
    }
    deselect_balloon(app);
    focus_balloon(app, id);
}

/// Leave the selected balloon, writing back what was typed in it (its fields may not be drawn again to notice they
/// lost focus).
pub fn deselect_balloon(app: &mut WordApp) {
    let Some(id) = app.canvas.selected_balloon() else { return };
    // What was written is cleared by the write; a draft the document refused (read-only protection) stays, with its
    // reason on the status line, for when the balloon is selected again or the document is saved or closed (#1348).
    write_back(app, id);
    app.canvas.comments.selected = craft::behavior::Selection::default();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comment_balloons_are_bounded_per_visible_page_and_keep_the_selection() {
        use wordcraft_doc::{Comment, Document, InlineObject, Paragraph, PartKind, para_block};

        let mut doc = Document::from_text("First\n\u{c}Second");
        let last = MAX_REVISIONS as u32 + 2;
        for id in 0..=last {
            let part = doc.add_part(PartKind::Comment, vec![para_block(Paragraph::new())]);
            doc.comments.insert(id, Comment { part, ..Default::default() });
            let pos = if id == last { Pos::body(1, 1) } else { Pos::body(0, 0) };
            doc.insert_object(&pos, InlineObject::CommentEnd { id }, &Default::default()).unwrap();
            doc.insert_object(&pos, InlineObject::CommentStart { id }, &Default::default()).unwrap();
        }
        let mut app = WordApp::new(wordcraft_engine::Session::new(doc), Default::default());
        let layout = app.session.layout();
        let cards = |pages: std::ops::Range<usize>| {
            collect_items(&app, &layout, false, Some(0), &[], pages)
                .cards
                .into_iter()
                .filter_map(|card| match card.what {
                    What::Thread(t) => Some((card.page, t.id)),
                    What::Revision(_) => None,
                })
                .collect::<Vec<_>>()
        };
        let both = cards(0..2);
        assert!(both.iter().filter(|(page, _)| *page == 0).count() <= MAX_REVISIONS);
        assert!(both.contains(&(0, thread_id(0))), "the selected thread is last in anchor order");
        assert!(both.contains(&(1, thread_id(last))), "a crowded first page must not exhaust the second page's budget");
        assert_eq!(cards(1..2), [(1, thread_id(last))], "scrolling past page one drops its threads");
    }

    #[test]
    fn tracked_formatting_balloon_uses_readable_script_labels() {
        for (props, expected) in [
            (
                json!({"bold": true, "font": "Georgia", "size": 14}),
                &["Bold", "Complex-script bold", "Font: Georgia", "Size: 14 pt", "Complex-script size: 14 pt"][..],
            ),
            (
                json!({"italic": true, "italicCs": false, "fontCs": "Noto Sans Arabic", "fontEa": "Noto Sans CJK JP", "size": 14, "sizeCs": 16}),
                &[
                    "Italic",
                    "Not Complex-script italic",
                    "Complex-script font: Noto Sans Arabic",
                    "East Asian font: Noto Sans CJK JP",
                    "Size: 14 pt",
                    "Complex-script size: 16 pt",
                ][..],
            ),
        ] {
            let session = wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Before. A sentence. After."));
            let mut app = WordApp::new(session, Default::default());
            app.run("review.trackingOptions", json!({"formatting": true, "trackFormatting": true})).unwrap();
            app.run("review.trackChanges", json!({"value": true})).unwrap();
            // Formatting a whole paragraph also changes its mark, which gets a separate balloon.
            app.run("select.text", json!({"text": "A sentence."})).unwrap();
            app.run("format.set", json!({"props": props})).unwrap();

            let changes = wordcraft_engine::cmd::review::format_changes(&app.session);
            assert_eq!(changes.len(), 1, "only the selected text should have a formatting revision");
            let start = Pos::body(0, "Before. ".len());
            assert_eq!(changes[0].0, start);
            let layout = app.session.layout();
            let items = collect_items(&app, &layout, false, None, &[], 0..layout.pages.len());
            assert_eq!(items.cards.len(), 1, "the selected text should produce one formatting balloon");
            let card = &items.cards[0];
            assert_eq!(card.pos, start, "the balloon is anchored at the start of the formatted text");
            let What::Revision(revision) = &card.what else { panic!("expected a revision card") };
            let details = revision.details[0].strip_prefix("Formatted: ").expect("formatting balloon heading");
            let labels: Vec<_> = details.split(", ").collect();
            assert_eq!(labels.len(), expected.len(), "{details}");
            for label in expected {
                assert!(labels.contains(label), "missing {label} in {details}");
            }
        }
    }

    #[test]
    fn tracked_style_formatting_balloon_names_style_and_expands_both_property_groups() {
        let session = wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("A sentence."));
        let mut app = WordApp::new(session, Default::default());
        app.run("review.trackingOptions", json!({"formatting": true, "trackFormatting": true})).unwrap();
        app.run("review.trackChanges", json!({"value": true})).unwrap();
        app.run("styles.modify", json!({"style": "Normal", "chr": {"font": "Georgia"}, "para": {"align": "center"}})).unwrap();

        let changes = wordcraft_engine::cmd::review::format_changes(&app.session);
        assert_eq!(changes.len(), 1, "both property groups share the style revision");
        assert_eq!(changes[0].3.as_deref(), Some("Normal"));

        let layout = app.session.layout();
        let items = collect_items(&app, &layout, false, None, &[], 0..layout.pages.len());
        assert_eq!(items.cards.len(), 1, "one style formatting revision produces one balloon");
        let What::Revision(revision) = &items.cards[0].what else { panic!("expected a revision card") };
        assert_eq!(revision.details, ["Formatted: Normal — Paragraph: Alignment: Centered, Normal — Character: Font: Georgia"]);
    }
}
