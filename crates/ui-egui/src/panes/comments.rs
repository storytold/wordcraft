use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use craft::behavior::{EditEvent, IconId, Selection};
use craft::review::ThreadId;
use craft::review::ui::CommentsPanelState;
use craft::theme::variant::Variant;
use craft::ui::buttons::{Button, IconButton};
use craft::ui::contract::{Bind, Gap, Pad, Props, Show, ShowContainer, Sizing, Trigger};
use craft::ui::display::{Divider, Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::focus::{self, FocusTarget};
use craft::ui::style::{SurfaceKind, TypeRole};
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::{Value, json};
use wordcraft_doc::{Document, StoryRef};
use wordcraft_engine::Session;
use wordcraft_engine::cmd::review::discussion_root;

use super::WordApp;
use crate::documents::Parked;

/// Filter applied to threads in the Comments side pane (#10944).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum CommentFilterMode {
    #[default]
    All,
    ActiveOnly,
    ResolvedOnly,
}

/// Draws the Comments pane (#10944): header bar with New Comment, thread count and Active/Resolved
/// filter menu, followed by grouped thread cards with active/inactive emphasis and collapsible replies.
pub(super) fn comments(app: &mut WordApp, ui: &mut Ui) {
    let list = app.session.run("review.comments", &json!({})).unwrap_or_default();
    // Comment ids are the document's own; another window's document has the same ones.
    let document = app.session.document_id();
    let filter_key = egui::Id::unique(("comments_pane_filter", document));
    let mut filter = ui.data(|d| d.get_temp::<CommentFilterMode>(filter_key)).unwrap_or_default();
    let active_key = egui::Id::unique(("comments_pane_active", document));
    let mut active_id = ui.data(|d| d.get_temp::<Option<u32>>(active_key)).flatten();

    // If a new unresolved comment is waiting for focus while ResolvedOnly hides it, reveal it first.
    if filter == CommentFilterMode::ResolvedOnly
        && let Some((doc, cid)) = app.canvas.pending_comment_focus
        && doc == document
        && app.session.doc.comments.get(&cid).is_some_and(|c| !c.resolved)
    {
        filter = CommentFilterMode::All;
    }

    let entries: Vec<Value> = list.as_array().cloned().unwrap_or_default();
    let mut by_id: HashMap<u32, Value> = HashMap::with_capacity(entries.len());
    let mut order: Vec<u32> = Vec::with_capacity(entries.len());
    let mut roots: Vec<u32> = Vec::new();
    for entry in entries {
        let Some(id) = entry.get("id").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()) else {
            continue;
        };
        let is_reply = app.session.doc.comments.get(&id).and_then(|c| c.parent).is_some_and(|p| app.session.doc.comments.contains_key(&p));
        if !is_reply {
            roots.push(id);
        }
        order.push(id);
        by_id.insert(id, entry);
    }
    let children = children_by_parent(&app.session.doc);
    let mut covered: HashSet<u32> = HashSet::with_capacity(order.len());
    let mut thread_map: HashMap<u32, Vec<u32>> = HashMap::with_capacity(roots.len());
    for &root_id in &roots {
        covered.insert(root_id);
        let desc = replies_from(&children, root_id);
        for &rid in &desc {
            covered.insert(rid);
        }
        thread_map.insert(root_id, desc);
    }
    // Promote any remaining entry (e.g. a parent cycle without an external root) so nothing is dropped.
    for id in order {
        if covered.insert(id) {
            let desc = replies_from(&children, id);
            for &rid in &desc {
                covered.insert(rid);
            }
            thread_map.insert(id, desc);
            roots.push(id);
        }
    }

    let visible: Vec<u32> = roots
        .iter()
        .copied()
        .filter(|id| {
            let resolved = by_id.get(id).and_then(|c| c.get("resolved")).and_then(Value::as_bool).unwrap_or(false);
            match filter {
                CommentFilterMode::All => true,
                CommentFilterMode::ActiveOnly => !resolved,
                CommentFilterMode::ResolvedOnly => resolved,
            }
        })
        .collect();

    if let Some((doc, cid)) = app.canvas.pending_comment_focus
        && doc == document
    {
        let focus_root = thread_root(&app.session.doc, cid);
        if visible.contains(&focus_root) {
            active_id = Some(focus_root);
        }
    }
    if active_id.is_none_or(|id| !visible.contains(&id)) {
        active_id = visible.first().copied();
    }

    let count_label =
        if visible.len() == 1 { tl!("1 item").to_owned() } else { crate::i18n::fmt(tl!("{n} items"), &[("n", &visible.len().to_string())]) };

    Row::new().wrap(true).show(ui, |ui, _| {
        if Button::new(tl!("New Comment").to_owned()).icon(IconSpec::svg(IconId::new("newComment"))).show(ui).clicked()
            && let Ok(created) = app.run("review.newComment", json!({"text": ""}))
        {
            if filter == CommentFilterMode::ResolvedOnly {
                filter = CommentFilterMode::All;
            }
            if let Some(new_id) = created.get("id").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()) {
                active_id = Some(new_id);
            }
            ui.ctx().request_repaint();
        }
        Text::new(count_label.clone()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
        let filter_btn = IconButton::new(IconSpec::svg(IconId::new("funnel")))
            .label(tl!("Filter comments").to_owned())
            .selected(filter != CommentFilterMode::All)
            .show(ui);
        Menu::new(tl!("Filter comments").to_owned()).opened_by(&filter_btn, Trigger::Click).show(ui, |ui, _| {
            if MenuItem::new(tl!("Reset all").to_owned()).enabled(filter != CommentFilterMode::All).show(ui).ran {
                filter = CommentFilterMode::All;
            }
            Divider::horizontal().show(ui);
            if MenuItem::new(tl!("Active only").to_owned()).radio_mark(filter == CommentFilterMode::ActiveOnly).show(ui).ran {
                filter = CommentFilterMode::ActiveOnly;
            }
            if MenuItem::new(tl!("Resolved only").to_owned()).radio_mark(filter == CommentFilterMode::ResolvedOnly).show(ui).ran {
                filter = CommentFilterMode::ResolvedOnly;
            }
        });
    });
    ui.data_mut(|d| d.insert_temp(filter_key, filter));

    if visible.is_empty() {
        ui.data_mut(|d| d.insert_temp(active_key, active_id));
        let empty = if roots.is_empty() { tl!("No comments yet.") } else { tl!("No comments match this filter.") };
        Text::new(empty.to_owned()).shade(Shade::Muted).show(ui);
        return;
    }

    let kept_draft = resolved_comment_draft(app);
    Stack::new().fill_width().show(ui, |ui, _| {
        for &root_id in &visible {
            let Some(c) = by_id.get(&root_id) else { continue };
            let author = c.get("author").and_then(Value::as_str).unwrap_or("").to_owned();
            let card_label = if author.is_empty() { tl!("Author").to_owned() } else { author };
            let resolved = c.get("resolved").and_then(Value::as_bool).unwrap_or(false);
            let thread_replies = thread_map.get(&root_id).map(Vec::as_slice).unwrap_or(&[]);
            let is_active = active_id == Some(root_id);
            let surface = if is_active { SurfaceKind::Raised } else { SurfaceKind::Sunken };
            let pad = if is_active { Pad::Regular } else { Pad::Control };
            let thread = ThreadCard { id: root_id, author: &card_label, resolved, replies: thread_replies, kept_draft, active: is_active };
            let mut activated = false;
            Stack::new()
                .id_salt(("comment_card", document, root_id))
                .label(card_label.clone())
                .surface(surface)
                .pad(pad)
                .gap(Gap::Tight)
                .fill_width()
                .senses_surface()
                .show(ui, |ui, cx| {
                    if cx.surface_clicked() {
                        activated = true;
                    }
                    if card(app, ui, &thread) {
                        activated = true;
                    }
                });
            if activated {
                active_id = Some(root_id);
            }
        }
    });
    ui.data_mut(|d| d.insert_temp(active_key, active_id));
}

/// Inputs for rendering one thread card in the Comments pane.
struct ThreadCard<'a> {
    id: u32,
    author: &'a str,
    resolved: bool,
    replies: &'a [u32],
    kept_draft: Option<u32>,
    active: bool,
}

/// One thread's card: the root comment, collapsible replies (showing root + expander + latest when
/// 2+ replies exist), and its actions (keeping Resolve / Reopen reachable on every card while
/// showing the inline Reply box and Delete actions on the active card). Returns whether the card
/// was interacted with to become active.
fn card(app: &mut WordApp, ui: &mut Ui, thread: &ThreadCard<'_>) -> bool {
    let ThreadCard { id, author, resolved, replies: thread_replies, kept_draft, active: is_active } = *thread;
    let document = app.session.document_id();
    let when = app.session.doc.comments.get(&id).map(crate::local_time::comment_time).unwrap_or_default();
    let mut activated = false;
    Row::new().wrap(true).show(ui, |ui, _| {
        Text::new(author.to_owned()).role(TypeRole::BodyStrong).show(ui);
        if !when.is_empty() {
            Text::new(when.clone()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
        }
        if resolved {
            Text::new(tl!("Resolved").to_owned()).role(TypeRole::Caption).show(ui);
        }
    });
    if kept_draft == Some(id) {
        Text::new(tl!("Reopen this comment to recover its draft.").to_owned()).show(ui);
    }
    if comment_field(app, ui, document, id, resolved, kept_draft.is_some()) {
        activated = true;
    }

    if !thread_replies.is_empty() {
        let expand_key = egui::Id::unique(("comment_thread_expanded", document, id));
        let mut expanded = ui.data(|d| d.get_temp::<bool>(expand_key)).unwrap_or(false);
        // Never hide an intermediate reply that currently holds an edit draft.
        let hidden_range = if thread_replies.len() >= 2 { &thread_replies[..thread_replies.len() - 1] } else { &[] };
        let draft_requires_expand = hidden_range.iter().any(|rid| app.canvas.comment_draft_id == Some(*rid) || kept_draft == Some(*rid));
        if draft_requires_expand {
            expanded = true;
        }
        if thread_replies.len() >= 2 && !expanded {
            let hidden = thread_replies.len() - 1;
            let more_label =
                if hidden == 1 { tl!("1 more reply").to_owned() } else { crate::i18n::fmt(tl!("{n} more replies"), &[("n", &hidden.to_string())]) };
            Divider::horizontal().show(ui);
            if Button::new(more_label).variant(Variant::GHOST).show(ui).clicked() {
                expanded = true;
                activated = true;
            }
            if let Some(&last_reply) = thread_replies.last()
                && reply_row(app, ui, document, last_reply, resolved, kept_draft, is_active)
            {
                activated = true;
            }
        } else {
            if thread_replies.len() >= 2 {
                Divider::horizontal().show(ui);
                if Button::new(tl!("Hide replies").to_owned()).variant(Variant::GHOST).enabled(!draft_requires_expand).show(ui).clicked()
                    && !draft_requires_expand
                {
                    expanded = false;
                    activated = true;
                }
            }
            for &rid in thread_replies {
                Divider::horizontal().show(ui);
                if reply_row(app, ui, document, rid, resolved, kept_draft, is_active) {
                    activated = true;
                }
            }
        }
        ui.data_mut(|d| d.insert_temp(expand_key, expanded));
    }

    let action_variant = if is_active { Variant::SECONDARY } else { Variant::GHOST };
    Row::new().wrap(true).show(ui, |ui, _| {
        if Button::new(tl!("Go to").to_owned()).variant(action_variant).show(ui).clicked() {
            // A reply without its own markers goes to the text of the comment it answers.
            if let Some(pos) = crate::canvas::go_to_anchor(&app.session, id) {
                let _ = app.run("caret.set", json!({"pos": wordcraft_engine::cmd::pos_json(&pos)}));
            }
            crate::canvas::select_pane_comment(app, id, true);
            activated = true;
        }
        if Button::new(if resolved { tl!("Reopen") } else { tl!("Resolve") }.to_owned()).variant(action_variant).show(ui).clicked() {
            let _ = app.run("review.resolveComment", json!({"id": id}));
            activated = true;
        }
        if is_active {
            if Button::new(tl!("Reply").to_owned()).show(ui).clicked() {
                // The inline reply field below receives the focus request in this pass.
                focus::request(ui.ctx(), FocusTarget::Id(reply_id(document, id)));
            }
            if Button::new(tl!("Delete").to_owned()).show(ui).clicked() {
                let _ = app.run("review.deleteComment", json!({"id": id}));
            }
        }
    });
    if is_active {
        let _ = reply_field(app, ui, document, id);
    }
    activated
}

/// One reply inside a thread's card: author, local time, editable field and applicable actions.
fn reply_row(app: &mut WordApp, ui: &mut Ui, document: u64, rid: u32, root_resolved: bool, kept_draft: Option<u32>, is_active: bool) -> bool {
    let Some(comment) = app.session.doc.comments.get(&rid) else { return false };
    let reply_resolved = comment.resolved;
    let author = if comment.author.is_empty() { tl!("Author").to_owned() } else { comment.author.clone() };
    let when = crate::local_time::comment_time(comment);
    Row::new().wrap(true).show(ui, |ui, _| {
        Text::new(author.clone()).role(TypeRole::BodyStrong).show(ui);
        if !when.is_empty() {
            Text::new(when.clone()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
        }
        if reply_resolved && !root_resolved {
            Text::new(tl!("Resolved").to_owned()).role(TypeRole::Caption).show(ui);
        }
    });
    if kept_draft == Some(rid) {
        Text::new(tl!("Reopen this comment to recover its draft.").to_owned()).show(ui);
    }
    let mut activated = comment_field(app, ui, document, rid, reply_resolved, kept_draft.is_some());
    if is_active || (reply_resolved && !root_resolved) {
        Row::new().wrap(true).show(ui, |ui, _| {
            if reply_resolved && !root_resolved && Button::new(tl!("Reopen").to_owned()).variant(Variant::GHOST).show(ui).clicked() {
                let _ = app.run("review.resolveComment", json!({"id": rid}));
                activated = true;
            }
            if is_active && Button::new(tl!("Delete").to_owned()).variant(Variant::GHOST).show(ui).clicked() {
                let _ = app.run("review.deleteComment", json!({"id": rid}));
            }
        });
    }
    activated
}

/// What has been typed in the pane's comment and reply fields but not yet written to the document (#1348).
/// The state is the canvas's: the balloons draft in it too, and a document switch parks it with the document.
fn drafts(app: &mut WordApp) -> &mut CommentsPanelState {
    &mut app.canvas.comments
}

/// The comment thread a message of `id` belongs to, as the panel state names it.
fn thread_of(app: &WordApp, id: u32) -> ThreadId {
    ThreadId(u64::from(thread_root(&app.session.doc, id)))
}

/// The place of comment `id` in its thread: 0 for the comment, then all descendant replies in id order.
fn message_index(doc: &Document, id: u32) -> usize {
    let root = thread_root(doc, id);
    if root == id {
        return 0;
    }
    replies(doc, root).iter().position(|r| *r == id).map_or(0, |at| at + 1)
}

/// The ids of a thread's messages in display order: the root comment, then all descendant replies by id.
pub(crate) fn thread_message_ids(doc: &Document, root: u32) -> Vec<u32> {
    if !doc.comments.contains_key(&root) {
        return Vec::new();
    }
    std::iter::once(root).chain(replies(doc, root)).collect()
}

/// The comment at message `index` of the thread rooted at `root`.
pub(crate) fn thread_message_id(doc: &Document, root: u32, index: usize) -> Option<u32> {
    thread_message_ids(doc, root).get(index).copied()
}

/// Parent-to-children index over `doc.comments` for thread traversals.
fn children_by_parent(doc: &Document) -> HashMap<u32, Vec<u32>> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for (&id, c) in &doc.comments {
        if let Some(parent) = c.parent {
            children.entry(parent).or_default().push(id);
        }
    }
    children
}

/// All descendant reply ids of `root` from a prebuilt parent-to-children index, in id order, with cycle protection.
fn replies_from(children: &HashMap<u32, Vec<u32>>, root: u32) -> Vec<u32> {
    let mut seen = BTreeSet::from([root]);
    let mut queue = VecDeque::from([root]);
    let mut out = Vec::new();
    while let Some(parent) = queue.pop_front() {
        if let Some(kids) = children.get(&parent) {
            for &id in kids {
                if seen.insert(id) {
                    out.push(id);
                    queue.push_back(id);
                }
            }
        }
    }
    out.sort_unstable();
    out
}

/// All descendant reply ids of `root`, in id order, with cycle protection.
fn replies(doc: &Document, root: u32) -> Vec<u32> {
    replies_from(&children_by_parent(doc), root)
}

/// The pending draft of comment `id`'s text in the open document, if any.
fn draft_of(app: &WordApp, id: u32) -> Option<String> {
    app.canvas.comments.editing.as_ref().filter(|_| app.canvas.comment_draft_id == Some(id)).map(|(_, _, text)| text.clone())
}

/// Start or update a draft from the document comment actually addressed by the editor.
pub(crate) fn set_comment_draft(app: &mut WordApp, id: u32, text: String) {
    let thread = thread_of(app, id);
    let index = message_index(&app.session.doc, id);
    drafts(app).edit(thread, index, text);
    app.canvas.comment_draft_id = Some(id);
}

/// The shared balloons can start an edit by ordinal. Bind it against the document just shown.
pub(crate) fn bind_balloon_comment_draft(app: &mut WordApp) {
    app.canvas.comment_draft_id = app
        .canvas
        .comments
        .editing
        .as_ref()
        .and_then(|(thread, index, _)| thread_message_id(&app.session.doc, u32::try_from(thread.0).ok()?, *index));
}

fn clear_comment_draft(state: &mut CommentsPanelState, id: &mut Option<u32>) {
    state.editing = None;
    *id = None;
}

/// Refresh the UI ordinal from the bound ID. A missing ID cannot be reused for this draft.
pub(crate) fn reconcile_comment_draft(doc: &Document, state: &mut CommentsPanelState, id: &mut Option<u32>) -> bool {
    let Some((thread, index, _)) = state.editing.as_mut() else {
        *id = None;
        return false;
    };
    let Some(comment) = *id else { return false };
    if !doc.comments.contains_key(&comment) {
        clear_comment_draft(state, id);
        return true;
    }
    *thread = ThreadId(u64::from(thread_root(doc, comment)));
    *index = message_index(doc, comment);
    false
}

pub(crate) fn reconcile_active_comment_draft(app: &mut WordApp) {
    DraftHost::Window(app).reconcile();
}

/// History can restore a resolved comment. Keep the refused draft and explain how to recover it.
pub(crate) fn after_comment_command(app: &mut WordApp, command: &str, succeeded: bool) {
    if !succeeded {
        return;
    }
    let doc_id = app.session.document_id();
    if app.canvas.pending_comment_focus.is_some_and(|(d, c)| d == doc_id && !app.session.doc.comments.contains_key(&c)) {
        app.canvas.pending_comment_focus = None;
    }
    reconcile_active_comment_draft(app);
    if matches!(command, "edit.undo" | "edit.undoTo" | "edit.redo")
        && let Some(comment) = resolved_comment_draft(app)
    {
        let _ = commit_comment(app, comment);
    }
}

/// The pending edit that cannot be written until its comment is reopened.
pub(crate) fn resolved_comment_draft(app: &WordApp) -> Option<u32> {
    app.canvas.comment_draft_id.filter(|id| app.canvas.comments.editing.is_some() && app.session.doc.comments.get(id).is_some_and(|c| c.resolved))
}

/// Whether the open document has a comment or reply draft not yet written to it (typed, or
/// kept after the document refused it): closing the page would lose it.
pub(crate) fn has_comment_drafts(app: &WordApp) -> bool {
    state_has_drafts(&app.canvas.comments)
}

/// Whether `state` holds a comment or reply draft: the open document's, or a parked document's.
pub(crate) fn state_has_drafts(state: &CommentsPanelState) -> bool {
    state.editing.is_some() || !state.reply.is_empty()
}

/// Lines of a comment's text that its card or balloon shows; longer text scrolls in its field and
/// is cut off in a balloon that isn't selected (#3382).
pub(crate) const COMMENT_ROWS: usize = 10;

/// The lines a comment or reply field in the pane shows at least. A field of one line is a single-line field, which
/// doesn't wrap (#7906); from two lines it wraps its text and grows with it up to [`COMMENT_ROWS`]. The fields take
/// the card's width, as they did before the port: a field measures its lines at the width it is offered, so one drawn
/// at its own, narrower length would come out lines short of its text.
const FIELD_LINES: usize = 2;

/// An open comment's text is editable in place. Typing stays in a draft until the field's value lands (focus leaves it);
/// then [`commit_comment`] writes it back with one `review.editComment`, so each editing session is one undo step.
/// Escape gives back the text from before, so the draft goes.
fn comment_field(app: &mut WordApp, ui: &mut Ui, document: u64, id: u32, resolved: bool, draft_blocked: bool) -> bool {
    let Some(part) = app.session.doc.comments.get(&id).map(|c| c.part) else { return false };
    let draft = if resolved { None } else { draft_of(app, id) };
    let shown = draft.unwrap_or_else(|| app.session.doc.plain_text(StoryRef::Part(part)));
    // Resolved text stays visible, but the card cannot start or commit an edit until reopened.
    // There is room for one edit draft. A new field must not replace one waiting for Reopen.
    let editable = !resolved && !draft_blocked && crate::app::command_board::command_enabled(app, "review.editComment");
    let field = ui.make_persistent_id(("comment_edit", document, id));
    if app.canvas.pending_comment_focus == Some((document, id)) && editable && focus::request(ui.ctx(), FocusTarget::Id(field)) {
        app.canvas.pending_comment_focus = None;
        app.canvas.focus_pending = false;
    }
    // Read-only cards still take focus so the user can select and copy their text.
    let out = TextField::new(tl!("Comment").to_owned(), Bind::given(shown))
        .id(field)
        .lines(FIELD_LINES)
        .max_lines(COMMENT_ROWS)
        .sizing(Sizing::FillWidth)
        .placeholder(tl!("Add a comment").to_owned())
        .read_only(!editable)
        .show(ui);
    // A click or Tab into the card's text picks its comment, so its range is outlined on the page (#10108).
    let arrived = pick_while_focused(app, ui, field, id);
    let clicked_readonly = !editable && ui.input(|i| i.pointer.primary_clicked()) && ui.rect_contains_pointer(out.response.rect);
    if !editable {
        return arrived || clicked_readonly;
    }
    for event in out.events.iter() {
        match event {
            EditEvent::Update { value, .. } => set_comment_draft(app, id, value.clone()),
            EditEvent::Commit { after, .. } | EditEvent::Set { after, .. } => {
                set_comment_draft(app, id, after.clone());
                // A refusal is on the status line, and the draft stays.
                let _ = commit_comment(app, id);
            }
            EditEvent::Cancel { .. } if draft_of(app, id).is_some() => {
                clear_comment_draft(&mut app.canvas.comments, &mut app.canvas.comment_draft_id);
            }
            _ => {}
        }
    }
    arrived
}

/// Picks comment `id` while its card's `field` has the focus. Each arrival of the focus announces it again, though the
/// comment is already picked, so a return to the card is heard as the first visit was; the frames it stays are silent.
/// Returns whether focus arrived at `field` in this pass.
fn pick_while_focused(app: &mut WordApp, ui: &Ui, field: egui::Id, id: u32) -> bool {
    if !focus::has(ui.ctx(), field) {
        return false;
    }
    let pass = ui.ctx().cumulative_pass_nr();
    let key = field.with("focused_pass");
    let before = ui.data_mut(|d| {
        let before = d.get_temp::<u64>(key);
        d.insert_temp(key, pass);
        before
    });
    // Focused in this pass or the one before: the focus stayed.
    let arrived = !before.is_some_and(|before| before.saturating_add(1) >= pass);
    crate::canvas::select_pane_comment(app, id, arrived);
    arrived
}

/// Write a comment's draft text back, when it has one that differs from the comment. The draft
/// is dropped once written (or when there is nothing to write); a refused edit keeps it.
pub(crate) fn commit_comment(app: &mut WordApp, id: u32) -> Result<(), String> {
    if app.canvas.comment_draft_id != Some(id) {
        return Ok(());
    }
    DraftHost::Window(app).commit_edit()
}

/// Write an editable draft before Resolve of comment `target`. A draft already waiting for Reopen must not
/// block Reopen itself or a different thread's Resolve, and a draft in another thread stays a draft (#9390).
pub(crate) fn commit_open_comment_edit(app: &mut WordApp, target: u32) -> Result<(), String> {
    if resolved_comment_draft(app).is_some() || app.canvas.comment_draft_id.is_some_and(|id| !same_discussion(&app.session.doc, id, target)) {
        return Ok(());
    }
    reconcile_active_comment_draft(app);
    DraftHost::Window(app).commit_edit()
}

/// Whether comments `a` and `b` are in one discussion: `review.resolveComment` on either resolves both.
fn same_discussion(doc: &Document, a: u32, b: u32) -> bool {
    discussion_root(doc, a) == discussion_root(doc, b)
}

fn edit_params(doc: &Document, id: u32, text: &str) -> Result<Option<Value>, String> {
    let Some(comment) = doc.comments.get(&id) else { return Ok(None) };
    if text == doc.plain_text(StoryRef::Part(comment.part)) {
        return Ok(None);
    }
    if comment.resolved {
        return Err(tl!("This comment is resolved. Reopen it to save the draft.").to_owned());
    }
    Ok(Some(json!({"id": id, "text": text})))
}

/// The root comment of `id`'s discussion: replies to a reply walk up to the thread root with cycle protection.
fn thread_root(doc: &Document, id: u32) -> u32 {
    discussion_root(doc, id)
}

/// The id of comment `id`'s reply field, so the Reply button can ask for its focus.
fn reply_id(document: u64, id: u32) -> egui::Id {
    egui::Id::unique(("comment_reply", document, id))
}

/// A field for replying to a comment. When its value lands a non-empty reply is posted with
/// `review.reply`; returns true when the field is done (posted, left empty or abandoned). A refused reply
/// keeps the field open with its text.
fn reply_field(app: &mut WordApp, ui: &mut Ui, document: u64, id: u32) -> bool {
    let thread = thread_of(app, id);
    let selected = app.canvas.comments.selected.lead.as_ref().is_some_and(|t| t.0 == thread.0);
    let shown = if selected { app.canvas.comments.reply.clone() } else { String::new() };
    let editable = crate::app::command_board::command_enabled(app, "review.reply");
    let field = reply_id(document, id);
    let out = TextField::new(tl!("Reply").to_owned(), Bind::given(shown))
        .id(field)
        .lines(FIELD_LINES)
        .max_lines(COMMENT_ROWS)
        .sizing(Sizing::FillWidth)
        .placeholder(tl!("Write a reply").to_owned())
        .enabled(editable)
        .show(ui);
    pick_while_focused(app, ui, field, id);
    let mut done = false;
    for event in out.events.iter() {
        match event {
            EditEvent::Update { value, .. } => {
                let d = drafts(app);
                d.selected = Selection::single(thread);
                d.reply = value.clone();
            }
            EditEvent::Commit { after, .. } | EditEvent::Set { after, .. } => {
                let d = drafts(app);
                d.selected = Selection::single(thread);
                d.reply = after.clone();
                done = commit_reply(app, id).is_ok();
            }
            EditEvent::Cancel { .. } => {
                // Escape throws the reply away and closes the field.
                if selected {
                    drafts(app).reply.clear();
                }
                done = true;
            }
            _ => {}
        }
    }
    done
}

/// Post a pending reply draft to comment `id` (nothing when there is none or it is blank). The
/// draft is dropped once posted; a refused reply keeps it.
pub(crate) fn commit_reply(app: &mut WordApp, id: u32) -> Result<(), String> {
    DraftHost::Window(app).commit_reply(id)
}

fn reply_params(doc: &Document, id: u32, text: &str) -> Option<Value> {
    (!text.trim().is_empty() && doc.comments.contains_key(&id)).then(|| json!({"id": thread_root(doc, id), "text": text.trim_end()}))
}

/// Only the window runs commands through the app and reports refusals on its
/// status line. Both paths use the same rules for writing and retiring drafts.
enum DraftHost<'a> {
    Window(&'a mut WordApp),
    Parked(&'a mut Session, &'a mut Parked),
}

impl DraftHost<'_> {
    fn parts(&mut self) -> (&Document, &mut CommentsPanelState, &mut Option<u32>) {
        match self {
            Self::Window(app) => (&app.session.doc, &mut app.canvas.comments, &mut app.canvas.comment_draft_id),
            Self::Parked(session, parked) => (&session.doc, &mut parked.comments, &mut parked.comment_draft_id),
        }
    }

    fn run(&mut self, command: &str, params: Value) -> Result<(), String> {
        match self {
            Self::Window(app) => app.run(command, params).map(drop),
            Self::Parked(session, _) => session.run(command, &params).map(drop).map_err(|error| error.to_string()),
        }
    }

    fn reconcile(&mut self) {
        let (doc, state, draft_id) = self.parts();
        if reconcile_comment_draft(doc, state, draft_id)
            && let Self::Window(app) = self
        {
            app.status(tl!("The comment was removed. Its draft could not be saved.").to_owned());
        }
    }

    fn commit_edit(&mut self) -> Result<(), String> {
        let (doc, state, draft_id) = self.parts();
        let (Some(id), Some((_, _, text))) = (*draft_id, &state.editing) else { return Ok(()) };
        let params = edit_params(doc, id, text).inspect_err(|error| {
            if let Self::Window(app) = self {
                app.status(error.clone());
            }
        })?;
        if let Some(params) = params {
            self.run("review.editComment", params)?;
        }
        let (_, state, draft_id) = self.parts();
        clear_comment_draft(state, draft_id);
        Ok(())
    }

    fn commit_reply(&mut self, id: u32) -> Result<(), String> {
        // A window action can come from a different card. A parked document
        // always posts the reply selected by flush_reply.
        if let Self::Window(app) = self
            && app.canvas.comments.selected.lead.as_ref() != Some(&thread_of(app, id))
        {
            return Ok(());
        }
        let (doc, state, _) = self.parts();
        if let Some(params) = reply_params(doc, id, &state.reply) {
            self.run("review.reply", params)?;
        }
        let (_, state, _) = self.parts();
        state.reply.clear();
        Ok(())
    }

    fn flush_reply(&mut self, target: Option<u32>) -> Result<(), String> {
        let (doc, state, _) = self.parts();
        let selected = state.selected.lead.as_ref().and_then(|t| u32::try_from(t.0).ok());
        let selected = selected.filter(|id| target.is_none_or(|target| same_discussion(doc, *id, target)));
        selected.map_or(Ok(()), |id| self.commit_reply(id))
    }

    fn flush(&mut self, target: Option<u32>) -> Result<(), String> {
        self.reconcile();
        let (doc, _, draft_id) = self.parts();
        let write_edit = draft_id.is_some_and(|id| target.is_none_or(|target| same_discussion(doc, id, target)));
        let edit = if write_edit { self.commit_edit() } else { Ok(()) };
        edit.and(self.flush_reply(target))
    }
}

/// Write every pending comment and reply draft to the document, so a save has them and a close,
/// New or Open sees them as unsaved changes (#1348). Every draft is tried; the first refusal is
/// returned (and is on the status line), and refused drafts stay.
pub(crate) fn flush_comment_drafts(app: &mut WordApp) -> Result<(), String> {
    DraftHost::Window(app).flush(None)
}

/// Post the reply draft before Resolve of comment `target`, when the reply is to that discussion (#9390).
pub(crate) fn flush_resolved_reply_draft(app: &mut WordApp, target: u32) -> Result<(), String> {
    DraftHost::Window(app).flush_reply(Some(target))
}

/// Write a parked document's drafts in the discussion of comment `target` before the control channel
/// resolves it. Like a resolve in the window, try both drafts, keep any the document refuses and
/// leave other threads' drafts alone (#9390).
pub(crate) fn flush_parked_comment_drafts(session: &mut Session, parked: &mut Parked, target: u32) {
    let _ = DraftHost::Parked(session, parked).flush(Some(target));
}
