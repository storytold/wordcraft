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
    if Button::new(tl!("New Comment").to_owned()).icon(IconSpec::svg(IconId::new("newComment"))).show(ui).clicked() {
        let _ = app.run("review.newComment", json!({"text": ""}));
    }
    let list = app.session.run("review.comments", &json!({})).unwrap_or_default();
    // Comment ids are the document's own; another window's document has the same ones.
    let document = app.session.document_id();
    let kept_draft = resolved_comment_draft(app);
    Stack::new().fill_width().show(ui, |ui, _| {
        for c in list.as_array().cloned().unwrap_or_default() {
            let id = c.get("id").and_then(Value::as_u64).and_then(|id| u32::try_from(id).ok()).unwrap_or(0);
            let author = c.get("author").and_then(Value::as_str).unwrap_or("").to_owned();
            GroupBox::new(author, None).show(ui, |ui, _| card(app, ui, document, id, &c, kept_draft));
        }
    });
}

/// One comment's card: its time and state, its text, and its actions.
fn card(app: &mut WordApp, ui: &mut Ui, document: u64, id: u32, c: &Value, kept_draft: Option<u32>) {
    let ctx = ui.ctx().clone();
    let when = app.session.doc.comments.get(&id).map(crate::local_time::comment_time).unwrap_or_default();
    let resolved = c.get("resolved").and_then(Value::as_bool).unwrap_or(false);
    Row::new().wrap(true).show(ui, |ui, _| {
        Text::new(when.clone()).show(ui);
        if resolved {
            Text::new(tl!("Resolved").to_owned()).show(ui);
        }
    });
    if kept_draft == Some(id) {
        Text::new(tl!("Reopen this comment to recover its draft.").to_owned()).show(ui);
    }
    // A brand-new comment offers only Save / Cancel until it holds text (#8254).
    let saved_empty = app.session.doc.comments.get(&id).is_some_and(|cm| app.session.doc.plain_text(StoryRef::Part(cm.part)).trim().is_empty());
    if !saved_empty {
        app.canvas.new_comments.remove(&(document, id));
    }
    let is_new_unsaved = !resolved && saved_empty && app.canvas.new_comments.contains(&(document, id));
    comment_field(app, ui, id, resolved, kept_draft.is_some(), is_new_unsaved);
    let open_key = egui::Id::unique(("comment_reply_open", document, id));
    let mut replying = ui.data(|d| d.get_temp::<bool>(open_key)).unwrap_or(false);
    Row::new().wrap(true).show(ui, |ui, _| {
        if !is_new_unsaved
            && Button::new(tl!("Go to").to_owned()).show(ui).clicked()
            && let Some(a) = c.get("anchor").filter(|a| !a.is_null())
        {
            let _ = app.run("caret.set", json!({"pos": a}));
        }
        if !is_new_unsaved && Button::new(tl!("Reply").to_owned()).show(ui).clicked() {
            replying = true;
            ui.data_mut(|d| d.insert_temp(open_key, true));
            // The field is shown later in this pass, where the focus service applies the request.
            focus::request(&ctx, FocusTarget::Id(reply_id(document, id)));
        }
        if !is_new_unsaved && Button::new(if resolved { tl!("Reopen") } else { tl!("Resolve") }.to_owned()).show(ui).clicked() {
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
fn message_index(doc: &Document, id: u32) -> usize {
    let root = thread_root(doc, id);
    if root == id {
        return 0;
    }
    replies(doc, root).iter().position(|r| *r == id).map_or(0, |at| at + 1)
}

/// The comment at message `index` of the thread rooted at `root`.
fn message_id(doc: &Document, root: u32, index: usize) -> Option<u32> {
    match index {
        0 => doc.comments.contains_key(&root).then_some(root),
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
fn draft_of(app: &WordApp, id: u32) -> Option<String> {
    app.canvas.comments.editing.as_ref().filter(|_| app.canvas.comment_draft_id == Some(id)).map(|(_, _, text)| text.clone())
}

/// Start or update a draft from the document comment actually addressed by the editor.
/// Commits any open draft on another comment before replacing the single draft slot so
/// switching fields never silently discards unsaved edits (#8254).
pub(crate) fn set_comment_draft(app: &mut WordApp, id: u32, text: String) {
    if let Some(prev) = app.canvas.comment_draft_id.filter(|&prev| prev != id)
        && commit_comment(app, prev).is_err()
    {
        return;
    }
    let thread = thread_of(app, id);
    let index = message_index(&app.session.doc, id);
    drafts(app).edit(thread, index, text);
    app.canvas.comment_draft_id = Some(id);
}

/// The shared balloons can start an edit by ordinal. Bind it against the document just shown.
pub(crate) fn bind_balloon_comment_draft(app: &mut WordApp) {
    app.canvas.comment_draft_id =
        app.canvas.comments.editing.as_ref().and_then(|(thread, index, _)| message_id(&app.session.doc, u32::try_from(thread.0).ok()?, *index));
}

fn clear_comment_draft(app: &mut WordApp) {
    drafts(app).editing = None;
    app.canvas.comment_draft_id = None;
}

/// Refresh the UI ordinal from the bound ID. A missing ID cannot be reused for this draft.
pub(crate) fn reconcile_comment_draft(doc: &Document, state: &mut CommentsPanelState, id: &mut Option<u32>) -> bool {
    let Some((thread, index, _)) = state.editing.as_mut() else {
        *id = None;
        return false;
    };
    let Some(comment) = *id else { return false };
    if !doc.comments.contains_key(&comment) {
        state.editing = None;
        *id = None;
        return true;
    }
    *thread = ThreadId(u64::from(thread_root(doc, comment)));
    *index = message_index(doc, comment);
    false
}

pub(crate) fn reconcile_active_comment_draft(app: &mut WordApp) {
    if reconcile_comment_draft(&app.session.doc, &mut app.canvas.comments, &mut app.canvas.comment_draft_id) {
        app.status(tl!("The comment was removed. Its draft could not be saved.").to_owned());
    }
}

/// History can restore a resolved comment. Keep the refused draft and explain how to recover it.
pub(crate) fn after_comment_command(app: &mut WordApp, command: &str, succeeded: bool) {
    if !succeeded {
        return;
    }
    let doc_id = app.session.document_id();
    app.canvas.new_comments.retain(|&(d, c)| d != doc_id || app.session.doc.comments.contains_key(&c));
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
fn comment_field(app: &mut WordApp, ui: &mut Ui, id: u32, resolved: bool, draft_blocked: bool, is_new_unsaved: bool) {
    let Some(part) = app.session.doc.comments.get(&id).map(|c| c.part) else { return };
    let ctx = ui.ctx().clone();
    let document = app.session.document_id();
    let saved_text = app.session.doc.plain_text(StoryRef::Part(part));
    let draft = if resolved { None } else { draft_of(app, id) };
    let shown = draft.unwrap_or_else(|| saved_text.clone());
    // Resolved text stays visible, but the card cannot start or commit an edit until reopened.
    // There is room for one edit draft. A new field must not replace one waiting for Reopen.
    let editable = !resolved && !draft_blocked && crate::app::command_board::command_enabled(app, "review.editComment");
    let field = ui.make_persistent_id(("comment_edit", document, id));
    if app.canvas.pending_comment_focus == Some((document, id)) && editable && focus::request(&ctx, FocusTarget::Id(field)) {
        app.canvas.pending_comment_focus = None;
        app.canvas.focus_pending = false;
    }
    let has_focus = ui.memory(|m| m.has_focus(field));
    let save_shortcut = editable && has_focus && ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter));
    let out = TextField::new(tl!("Comment").to_owned(), Bind::given(shown.clone()))
        .id(field)
        .lines(FIELD_LINES)
        .max_lines(COMMENT_ROWS)
        .sizing(Sizing::FillWidth)
        .placeholder(tl!("Add a comment").to_owned())
        .enabled(editable)
        .show(ui);
    if resolved || draft_blocked {
        return;
    }
    let mut cancelled = false;
    for event in out.events.iter() {
        match event {
            EditEvent::Update { value, .. } => set_comment_draft(app, id, value.clone()),
            // Leaving the field keeps the text as a draft; Save writes it (#8254).
            EditEvent::Commit { after, .. } | EditEvent::Set { after, .. } if draft_of(app, id).is_some() || *after != saved_text => {
                set_comment_draft(app, id, after.clone());
            }
            EditEvent::Cancel { .. } => cancelled = true,
            _ => {}
        }
    }
    let is_editing = draft_of(app, id).is_some() || has_focus || is_new_unsaved;
    let latest = draft_of(app, id).unwrap_or(shown);
    let mut saved = save_shortcut;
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
        set_comment_draft(app, id, latest);
        // A refusal is on the status line, and the draft stays.
        if commit_comment(app, id).is_ok() {
            app.canvas.new_comments.remove(&(document, id));
        }
        ctx.memory_mut(|m| m.surrender_focus(field));
        app.canvas.focus_pending = true;
    } else if cancelled {
        if draft_of(app, id).is_some() {
            clear_comment_draft(app);
        }
        ctx.memory_mut(|m| m.surrender_focus(field));
        app.canvas.focus_pending = true;
        if is_new_unsaved && app.canvas.new_comments.remove(&(document, id)) {
            let _ = app.run("review.deleteComment", json!({"id": id}));
        }
    }
}

/// Write a comment's draft text back, when it has one that differs from the comment. The draft
/// is dropped once written (or when there is nothing to write); a refused edit keeps it.
pub(crate) fn commit_comment(app: &mut WordApp, id: u32) -> Result<(), String> {
    let Some(text) = draft_of(app, id) else { return Ok(()) };
    if let Some(params) = edit_params(&app.session.doc, id, &text).inspect_err(|e| app.status(e.clone()))? {
        app.run("review.editComment", params)?;
        if !text.trim().is_empty() {
            app.canvas.new_comments.remove(&(app.session.document_id(), id));
        }
    }
    clear_comment_draft(app);
    Ok(())
}

/// Write an editable draft before Resolve of comment `target`. A draft already waiting for Reopen must not
/// block Reopen itself or a different thread's Resolve, and a draft in another thread stays a draft (#9390).
pub(crate) fn commit_open_comment_edit(app: &mut WordApp, target: u32) -> Result<(), String> {
    if resolved_comment_draft(app).is_some() || app.canvas.comment_draft_id.is_some_and(|id| !same_discussion(&app.session.doc, id, target)) {
        return Ok(());
    }
    flush_edit_draft(app)
}

/// Whether comments `a` and `b` are in one discussion: `review.resolveComment` on either resolves both.
fn same_discussion(doc: &Document, a: u32, b: u32) -> bool {
    let root = |id: u32| {
        let mut root = id;
        let mut seen = std::collections::BTreeSet::new();
        while seen.insert(root) {
            match doc.comments.get(&root).and_then(|c| c.parent).filter(|p| doc.comments.contains_key(p)) {
                Some(parent) => root = parent,
                None => break,
            }
        }
        root
    };
    root(a) == root(b)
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

/// Post a pending reply draft to comment `id` (nothing when there is none or it is blank). The
/// draft is dropped once posted; a refused reply keeps it.
pub(crate) fn commit_reply(app: &mut WordApp, id: u32) -> Result<(), String> {
    let thread = thread_of(app, id);
    let d = &app.canvas.comments;
    if !d.selected.lead.as_ref().is_some_and(|t| t.0 == thread.0) {
        return Ok(());
    }
    if let Some(params) = reply_params(&app.session.doc, id, &d.reply) {
        app.run("review.reply", params)?;
    }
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
    let edit = flush_edit_draft(app);
    let reply = flush_reply_draft(app);
    edit.and(reply)
}

fn flush_edit_draft(app: &mut WordApp) -> Result<(), String> {
    reconcile_active_comment_draft(app);
    app.canvas.comment_draft_id.map_or(Ok(()), |id| commit_comment(app, id))
}

fn flush_reply_draft(app: &mut WordApp) -> Result<(), String> {
    let selected = drafts(app).selected.lead.as_ref().and_then(|t| u32::try_from(t.0).ok());
    selected.map_or(Ok(()), |id| commit_reply(app, id))
}

/// Post the reply draft before Resolve of comment `target`, when the reply is to that discussion (#9390).
pub(crate) fn flush_resolved_reply_draft(app: &mut WordApp, target: u32) -> Result<(), String> {
    let selected = drafts(app).selected.lead.as_ref().and_then(|t| u32::try_from(t.0).ok());
    selected.filter(|id| same_discussion(&app.session.doc, *id, target)).map_or(Ok(()), |id| commit_reply(app, id))
}

/// Write a parked document's drafts in the discussion of comment `target` before the control channel
/// resolves it. Like a resolve in the window, try both drafts, keep any the document refuses and
/// leave other threads' drafts alone (#9390).
pub(crate) fn flush_parked_comment_drafts(session: &mut Session, state: &mut CommentsPanelState, draft_id: &mut Option<u32>, target: u32) {
    reconcile_comment_draft(&session.doc, state, draft_id);
    if let (Some(id), Some((_, _, text))) = (*draft_id, &state.editing)
        && same_discussion(&session.doc, id, target)
    {
        let params = edit_params(&session.doc, id, text);
        if params.is_ok_and(|params| params.is_none_or(|params| session.run("review.editComment", &params).is_ok())) {
            state.editing = None;
            *draft_id = None;
        }
    }
    if let Some(id) = state.selected.lead.as_ref().and_then(|t| u32::try_from(t.0).ok())
        && same_discussion(&session.doc, id, target)
    {
        let params = reply_params(&session.doc, id, &state.reply);
        if params.is_none_or(|params| session.run("review.reply", &params).is_ok()) {
            state.reply.clear();
        }
    }
}
