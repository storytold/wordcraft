use craft::behavior::{EditEvent, IconId, Selection};
use craft::review::ThreadId;
use craft::review::ui::CommentsPanelState;
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Props, Show, ShowContainer, Sizing};
use craft::ui::display::Text;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::focus::{self, FocusTarget};
use craft::ui::sections::GroupBox;
use craft::ui::text::TextField;
use egui::Ui;
use serde_json::{Value, json};
use wordcraft_doc::{Document, StoryRef};
use wordcraft_engine::Session;

use super::WordApp;

/// Draws the Comments pane: New Comment and comment and reply cards with edit, go-to, reply, resolve or
/// reopen, and delete actions.
pub(super) fn comments(app: &mut WordApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    if Button::new(tl!("New Comment").to_owned()).icon(IconSpec::svg(IconId::new("newComment"))).show(ui).clicked() {
        let _ = app.run("review.newComment", json!({"text": ""}));
    }
    let list = app.session.run("review.comments", &json!({})).unwrap_or_default();
    // Comment ids are the document's own; another window's document has the same ones.
    let document = app.session.document_id();
    Stack::new().fill_width().show(ui, |ui, _| {
        for c in list.as_array().cloned().unwrap_or_default() {
            let id = c.get("id").and_then(Value::as_u64).and_then(|id| u32::try_from(id).ok()).unwrap_or(0);
            let author = c.get("author").and_then(Value::as_str).unwrap_or("").to_owned();
            GroupBox::new(author, None).show(ui, |ui, _| card(app, ui, &ctx, document, id, &c));
        }
    });
}

/// One comment's card: its time and state, its text, and its actions.
fn card(app: &mut WordApp, ui: &mut Ui, ctx: &egui::Context, document: u64, id: u32, c: &Value) {
    let when = app.session.doc.comments.get(&id).map(crate::local_time::comment_time).unwrap_or_default();
    let resolved = c.get("resolved").and_then(Value::as_bool).unwrap_or(false);
    let saved_empty = app.session.doc.comments.get(&id).is_some_and(|cm| app.session.doc.plain_text(StoryRef::Part(cm.part)).trim().is_empty());
    Row::new().wrap(true).show(ui, |ui, _| {
        Text::new(when.clone()).show(ui);
        if resolved {
            Text::new(tl!("Resolved").to_owned()).show(ui);
        }
    });
    // Editable comment text (one undo step per edit, like the balloons).
    if !saved_empty {
        app.canvas.new_comments.remove(&(document, id));
    }
    let is_new_unsaved = !resolved && saved_empty && app.canvas.new_comments.contains(&(document, id));
    comment_field(app, ui, ctx, document, id, resolved, is_new_unsaved);
    // A brand-new comment that has not been saved yet offers only Save / Cancel, not Reply / Resolve (#8254).
    if is_new_unsaved {
        return;
    }
    let open_key = egui::Id::unique(("comment_reply_open", document, id));
    let mut replying = ui.data(|d| d.get_temp::<bool>(open_key)).unwrap_or(false);
    Row::new().wrap(true).show(ui, |ui, _| {
        if Button::new(tl!("Go to").to_owned()).show(ui).clicked()
            && let Some(a) = c.get("anchor").filter(|a| !a.is_null())
        {
            let _ = app.run("caret.set", json!({"pos": a}));
        }
        if Button::new(tl!("Reply").to_owned()).show(ui).clicked() {
            replying = true;
            ui.data_mut(|d| d.insert_temp(open_key, true));
            // The field is shown later in this pass, where the focus service applies the request.
            focus::request(ctx, FocusTarget::Id(reply_id(document, id)));
        }
        if Button::new(if resolved { tl!("Reopen") } else { tl!("Resolve") }.to_owned()).show(ui).clicked() {
            let _ = app.run("review.resolveComment", json!({"id": id}));
        }
        if Button::new(tl!("Delete").to_owned()).show(ui).clicked() {
            let _ = app.run("review.deleteComment", json!({"id": id}));
        }
    });
    if replying && reply_field(app, ui, document, id) {
        ui.data_mut(|d| d.remove::<bool>(open_key));
    }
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

/// The place of comment `id` in its thread: 0 for the comment, then its replies in id order.
fn message_index(app: &WordApp, id: u32) -> usize {
    let doc = &app.session.doc;
    let root = thread_root(doc, id);
    if root == id {
        return 0;
    }
    replies(doc, root).iter().position(|r| *r == id).map_or(0, |at| at + 1)
}

/// The comment at message `index` of the thread rooted at `root`.
fn message_id(doc: &Document, root: u32, index: usize) -> Option<u32> {
    match index {
        0 => Some(root),
        _ => replies(doc, root).get(index - 1).copied(),
    }
}

/// The ids of the replies to `root`, in id order.
fn replies(doc: &Document, root: u32) -> Vec<u32> {
    let mut replies: Vec<u32> = doc.comments.iter().filter(|(_, c)| c.parent == Some(root)).map(|(id, _)| *id).collect();
    replies.sort_unstable();
    replies
}

/// The pending draft of comment `id`'s text in the open document, if any.
/// Checks `CommentsPanelState::editing` first so an active balloon edit takes precedence over an older pane draft.
fn draft_of(app: &WordApp, id: u32) -> Option<String> {
    let key = (thread_of(app, id).0, message_index(app, id));
    if let Some((_, _, text)) = app.canvas.comments.editing.as_ref().filter(|(t, i, _)| (t.0, *i) == key) {
        return Some(text.clone());
    }
    app.canvas.comment_drafts.get(&(app.session.document_id(), id)).cloned()
}

/// Store a pending draft for comment `id` in the open document without disturbing drafts on other comments.
fn set_draft(app: &mut WordApp, id: u32, text: String) {
    let doc = app.session.document_id();
    let key = (thread_of(app, id).0, message_index(app, id));
    if app.canvas.comments.editing.as_ref().is_some_and(|(t, i, _)| (t.0, *i) == key) {
        app.canvas.comments.editing = None;
    }
    app.canvas.comment_drafts.insert((doc, id), text);
}

/// Remove any pending draft for comment `id` in the open document.
fn clear_draft(app: &mut WordApp, id: u32) {
    let doc = app.session.document_id();
    app.canvas.comment_drafts.remove(&(doc, id));
    let key = (thread_of(app, id).0, message_index(app, id));
    if app.canvas.comments.editing.as_ref().is_some_and(|(t, i, _)| (t.0, *i) == key) {
        app.canvas.comments.editing = None;
    }
}

/// Whether the open document has a comment or reply draft not yet written to it (typed, or
/// kept after the document refused it): closing the page would lose it.
pub(crate) fn has_comment_drafts(app: &WordApp) -> bool {
    let doc = app.session.document_id();
    state_has_drafts(&app.canvas.comments) || app.canvas.comment_drafts.keys().any(|(d, _)| *d == doc)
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

/// The id of comment `id`'s edit field, so New Comment can focus it.
fn comment_edit_id(document: u64, id: u32) -> egui::Id {
    egui::Id::unique(("comment_edit", document, id))
}

/// An open comment's text, editable in place. Typing stays in a draft until the user clicks Save (or presses
/// Ctrl+Enter / Cmd+Enter) or flushes pending drafts on document save/close/resolve; then [`commit_comment`]
/// writes it back with one `review.editComment`, so each editing session is one undo step.
/// Cancel (or Escape) discards the draft, and removes a brand-new empty comment.
fn comment_field(app: &mut WordApp, ui: &mut Ui, ctx: &egui::Context, document: u64, id: u32, resolved: bool, is_new_unsaved: bool) {
    let Some(part) = app.session.doc.comments.get(&id).map(|c| c.part) else { return };
    let saved_text = app.session.doc.plain_text(StoryRef::Part(part));
    let field = comment_edit_id(document, id);
    if !resolved && app.canvas.pending_comment_focus == Some(id) && focus::request(ctx, FocusTarget::Id(field)) {
        app.canvas.pending_comment_focus = None;
        app.canvas.focus_pending = false;
    }
    let draft = if resolved { None } else { draft_of(app, id) };
    let shown = draft.unwrap_or_else(|| saved_text.clone());
    // Resolved text stays visible, but the card cannot start or commit an edit until reopened.
    // Read-only where comments can't change (a protected document), so nothing is typed in vain.
    let editable = !resolved && crate::app::command_board::command_enabled(app, "review.editComment");
    let has_focus = !resolved && ui.memory(|m| m.has_focus(field));
    let out = TextField::new(tl!("Comment").to_owned(), Bind::given(shown.clone()))
        .id(field)
        .lines(FIELD_LINES)
        .max_lines(COMMENT_ROWS)
        .sizing(Sizing::FillWidth)
        .placeholder(tl!("Add a comment").to_owned())
        .submits()
        .enabled(editable)
        .show(ui);
    if resolved {
        return;
    }
    let mut cancelled = false;
    for event in out.events.iter() {
        match event {
            EditEvent::Update { value, .. } => set_draft(app, id, value.clone()),
            EditEvent::Commit { after, .. } | EditEvent::Set { after, .. } => {
                if draft_of(app, id).is_some() || *after != saved_text {
                    set_draft(app, id, after.clone());
                }
            }
            EditEvent::Cancel { .. } => {
                cancelled = true;
            }
            _ => {}
        }
    }
    let is_editing = draft_of(app, id).is_some() || has_focus || is_new_unsaved;
    let mut saved = editable && out.submitted;
    let latest = draft_of(app, id).unwrap_or(shown);
    if editable && is_editing {
        let can_save = !latest.trim().is_empty();
        Row::new().wrap(true).show(ui, |ui, _| {
            if Button::new(tl!("Save").to_owned()).enabled(can_save).show(ui).clicked() {
                saved = true;
            }
            if Button::new(tl!("Cancel").to_owned()).show(ui).clicked() {
                cancelled = true;
            }
        });
    }
    if saved && !latest.trim().is_empty() {
        set_draft(app, id, latest);
        let _ = commit_comment(app, id);
        ctx.memory_mut(|m| m.surrender_focus(field));
        app.canvas.focus_pending = true;
    } else if cancelled {
        clear_draft(app, id);
        ctx.memory_mut(|m| m.surrender_focus(field));
        app.canvas.focus_pending = true;
        if app.canvas.new_comments.remove(&(document, id)) && is_new_unsaved {
            let _ = app.run("review.deleteComment", json!({"id": id}));
        }
    }
}

/// Write a comment's draft text back, when it has one that differs from the comment. The draft
/// is dropped once written (or when there is nothing to write); a refused edit keeps it.
pub(crate) fn commit_comment(app: &mut WordApp, id: u32) -> Result<(), String> {
    let Some(text) = draft_of(app, id) else { return Ok(()) };
    if app.session.doc.comments.get(&id).is_some_and(|c| c.resolved) {
        clear_draft(app, id);
        return Ok(());
    }
    if let Some(params) = edit_params(&app.session.doc, id, &text) {
        app.run("review.editComment", params)?;
    }
    app.canvas.new_comments.remove(&(app.session.document_id(), id));
    clear_draft(app, id);
    Ok(())
}

/// Write back only a balloon-owned draft in `CommentsPanelState::editing`, leaving pane-origin
/// drafts in `CanvasState::comment_drafts` unsaved when balloon selection changes (#8254).
pub(crate) fn commit_balloon_comment(app: &mut WordApp, id: u32) -> Result<(), String> {
    let key = (thread_of(app, id).0, message_index(app, id));
    let Some(text) = app.canvas.comments.editing.as_ref().filter(|(t, i, _)| (t.0, *i) == key).map(|(_, _, text)| text.clone()) else {
        return Ok(());
    };
    let doc = app.session.document_id();
    // If the balloon only echoed an unchanged pane draft, keep it unsaved in `comment_drafts`.
    if app.canvas.comment_drafts.get(&(doc, id)).is_some_and(|pane| *pane == text) {
        app.canvas.comments.editing = None;
        return Ok(());
    }
    if let Some(part) = app.session.doc.comments.get(&id).map(|c| c.part)
        && text != app.session.doc.plain_text(StoryRef::Part(part))
    {
        app.run("review.editComment", json!({"id": id, "text": text}))?;
    }
    app.canvas.comment_drafts.remove(&(doc, id));
    app.canvas.new_comments.remove(&(doc, id));
    app.canvas.comments.editing = None;
    Ok(())
}

/// Write every open comment edit (pane or balloon draft) before `review.resolveComment` runs: a resolved comment takes
/// no edits, so a draft still open then would be lost (#9190, #8254). A refused edit keeps its draft.
pub(crate) fn commit_open_comment_edit(app: &mut WordApp) -> Result<(), String> {
    let doc = app.session.document_id();
    let pane_ids: Vec<u32> = app.canvas.comment_drafts.keys().filter(|(d, _)| *d == doc).map(|(_, id)| *id).collect();
    for id in pane_ids {
        if app.session.doc.comments.contains_key(&id) {
            commit_comment(app, id)?;
        } else {
            clear_draft(app, id);
        }
    }
    let Some((thread, index, _)) = drafts(app).editing.clone() else { return Ok(()) };
    match u32::try_from(thread.0).ok().and_then(|root| message_id(&app.session.doc, root, index)) {
        Some(id) => commit_comment(app, id),
        None => Ok(()),
    }
}

fn edit_params(doc: &Document, id: u32, text: &str) -> Option<Value> {
    let part = doc.comments.get(&id)?.part;
    (text != doc.plain_text(StoryRef::Part(part))).then(|| json!({"id": id, "text": text}))
}

/// The comment a reply to `id` answers: replies to a reply join its thread.
fn thread_root(doc: &Document, id: u32) -> u32 {
    match doc.comments.get(&id).and_then(|c| c.parent) {
        Some(p) if doc.comments.contains_key(&p) => p,
        _ => id,
    }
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

/// Post `text` as a reply to comment `id` (nothing when blank or when the comment is gone).
pub(crate) fn commit_reply_text(app: &mut WordApp, id: u32, text: &str) -> Result<(), String> {
    if let Some(params) = reply_params(&app.session.doc, id, text) {
        app.run("review.reply", params)?;
    }
    Ok(())
}

/// Post a pending reply draft to comment `id` (nothing when there is none or it is blank). The
/// draft is dropped once posted; a refused reply keeps it.
pub(crate) fn commit_reply(app: &mut WordApp, id: u32) -> Result<(), String> {
    let thread = thread_of(app, id);
    let reply = {
        let d = &app.canvas.comments;
        if !d.selected.lead.as_ref().is_some_and(|t| t.0 == thread.0) {
            return Ok(());
        }
        d.reply.clone()
    };
    commit_reply_text(app, id, &reply)?;
    drafts(app).reply.clear();
    Ok(())
}

fn reply_params(doc: &Document, id: u32, text: &str) -> Option<Value> {
    (!text.trim().is_empty() && doc.comments.contains_key(&id)).then(|| json!({"id": thread_root(doc, id), "text": text.trim_end()}))
}

/// Write every pending comment and reply draft to the document, so a save has them and a close,
/// New or Open sees them as unsaved changes (#1348). Every draft is tried; the first refusal is
/// returned (and is on the status line), and refused drafts stay.
pub(crate) fn flush_comment_drafts(app: &mut WordApp) -> Result<(), String> {
    let mut first = Ok(());
    let doc = app.session.document_id();
    let pane_ids: Vec<u32> = app.canvas.comment_drafts.keys().filter(|(d, _)| *d == doc).map(|(_, id)| *id).collect();
    for id in pane_ids {
        let r = if app.session.doc.comments.contains_key(&id) {
            commit_comment(app, id)
        } else {
            clear_draft(app, id);
            Ok(())
        };
        if first.is_ok() {
            first = r;
        }
    }
    if let Some((thread, index, _)) = drafts(app).editing.clone() {
        let id = u32::try_from(thread.0).ok().and_then(|root| message_id(&app.session.doc, root, index));
        let r = match id {
            Some(id) => commit_comment(app, id),
            // The comment is gone: its draft has nowhere to go.
            None => {
                drafts(app).editing = None;
                Ok(())
            }
        };
        if first.is_ok() {
            first = r;
        }
    }
    let selected = drafts(app).selected.lead.as_ref().and_then(|t| u32::try_from(t.0).ok());
    if let Some(id) = selected {
        let r = commit_reply(app, id);
        if first.is_ok() {
            first = r;
        }
    }
    first
}

/// Write a parked document's drafts while its session is temporarily addressed by the control
/// channel. Like a resolve in the window, try all drafts (balloon, pane, and reply) and keep any
/// the document refuses.
pub(crate) fn flush_parked_comment_drafts(
    session: &mut Session,
    doc: u64,
    state: Option<&mut CommentsPanelState>,
    pane_drafts: &mut std::collections::BTreeMap<(u64, u32), String>,
    new_comments: &mut std::collections::BTreeSet<(u64, u32)>,
) {
    if let Some(state) = state {
        if let Some((thread, index, text)) = &state.editing {
            let id = u32::try_from(thread.0).ok().and_then(|root| message_id(&session.doc, root, *index));
            let params = id.and_then(|id| edit_params(&session.doc, id, text));
            if params.is_none_or(|params| session.run("review.editComment", &params).is_ok()) {
                if let Some(id) = id {
                    pane_drafts.remove(&(doc, id));
                    new_comments.remove(&(doc, id));
                }
                state.editing = None;
            }
        }
        if let Some(id) = state.selected.lead.as_ref().and_then(|t| u32::try_from(t.0).ok()) {
            let params = reply_params(&session.doc, id, &state.reply);
            if params.is_none_or(|params| session.run("review.reply", &params).is_ok()) {
                state.reply.clear();
            }
        }
    }
    let pane_ids: Vec<u32> = pane_drafts.keys().filter(|(d, _)| *d == doc).map(|(_, id)| *id).collect();
    for id in pane_ids {
        let Some(text) = pane_drafts.get(&(doc, id)).cloned() else { continue };
        if session.doc.comments.get(&id).is_none_or(|c| c.resolved) {
            pane_drafts.remove(&(doc, id));
            new_comments.remove(&(doc, id));
            continue;
        }
        let params = edit_params(&session.doc, id, &text);
        if params.is_none_or(|params| session.run("review.editComment", &params).is_ok()) {
            pane_drafts.remove(&(doc, id));
            new_comments.remove(&(doc, id));
        }
    }
}
