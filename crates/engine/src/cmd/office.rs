//! Office add-ins' bridge (`office.sync`): one `context.sync()` of an add-in's task pane — a batch
//! of [`Action`]s on objects reached by paths from the document — run against the open document.
//! It is one undoable step; if any action fails, the document goes back to how it was and the
//! error names the action. What an add-in may do is bounded by its manifest's permissions. Macro
//! add-ins reach the same objects (`host/sync`, [`super::developer_vba`]).
//!
//! The objects follow the Word JavaScript API's public reference: `document`, `body`,
//! `paragraphs`, `paragraph`, `range`, `font`, the selection and the document's properties, and
//! the common API's selected text and settings. Word's API has no ids, so paragraphs and ranges
//! get opaque ones here (`p:<path>`, `r:<path>:<from>-<path>:<to>`), good until the document's
//! structure changes. Writes go through WordCraft's own commands on a selection set for them
//! (`edit.pasteText`, `format.bold`, `para.style`…), then the user's selection comes back; reads
//! resolve styles as the text is drawn.

use std::collections::HashMap;

use serde_json::{Value, json};
use wordcraft_doc::props::{Align, Highlight, LineSpacing, TextColor, Underline, VertAlign};
use wordcraft_doc::{Path, Pos, StoryRef};
use wordcraft_plugin::office::{Action, MAX_ACTIONS, Permission, Step};

use crate::p;
use crate::{CmdError, CmdResult, CommandSpec, Session};

/// Most items a collection load or a search answers.
const MAX_ITEMS: usize = 10_000;
/// Most steps a single Office object path may take (bounds repeated paragraph navigation).
const MAX_PATH_STEPS: usize = 256;

/// The `Font` properties (WordApi 1.1).
const FONT_PROPS: &[&str] =
    &["bold", "italic", "underline", "size", "name", "color", "highlightColor", "strikeThrough", "doubleStrikeThrough", "subscript", "superscript"];

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("office.sync", "Office Add-in", "Insert › Add-ins", sync)
            .params(r#"{"addin": id, "actions": [{"op": "load"|"set"|"call", "path": [{"p"}|{"m", "a"}], "props"?|"prop"+"value"|"method"+"args"?}]} → {"results"}; a failed sync changes nothing and fails with {"code", "message", "action"} as its message. One context.sync() of an Office add-in, as one undoable step"#)
            .pure(),
    ]
}

/// An object an action reaches.
#[derive(Clone, Debug, PartialEq)]
enum Obj {
    Root,
    Document,
    Properties,
    Body,
    /// Paragraphs of the body, or of a range.
    Paragraphs(Option<(Pos, Pos)>),
    Paragraph(Path),
    /// A range of the body: from, to (byte offsets in the paragraphs' text).
    Range(Pos, Pos),
    /// The font of a range (a paragraph's or the body's is its whole range).
    Font(Pos, Pos),
    Settings,
}

/// An Office.js error: its code and message.
struct OfficeError(&'static str, String);

type R<T> = std::result::Result<T, OfficeError>;

fn invalid(msg: impl Into<String>) -> OfficeError {
    OfficeError("InvalidArgument", msg.into())
}

fn not_found(msg: impl Into<String>) -> OfficeError {
    OfficeError("ItemNotFound", msg.into())
}

fn engine(e: CmdError) -> OfficeError {
    OfficeError("GeneralException", e.to_string())
}

/// What a sync's actions changed in the document's structure, so the ids handed out earlier in
/// the same sync keep naming the same paragraphs and text: (the action that made the edit, the
/// edit).
#[derive(Clone, Debug)]
enum Edit {
    /// A paragraph came in at this path: the paragraphs from there on in its container move down.
    InsertPara(Path),
    /// The paragraph at this path went: the ones after it move up.
    RemovePara(Path),
    /// `delta` bytes of text came in (or went, negative) at `off` in the paragraph at `path`.
    Text(Path, usize, isize),
    /// A multi-paragraph insert changed more of the topology than one path describes: ids given
    /// out before it cannot be reconciled safely.
    Reset,
    /// A paragraph left the body: ids cannot be reconciled, but the saved selection moves to
    /// `to`/`off` (positions inside the deleted paragraph go to the deletion point).
    DeletePara { at: Path, to: Path, off: usize },
    /// Paragraph count in a container changed by `delta` at `at`; moves saved selections while
    /// ids are still invalidated by [`Edit::Reset`].
    Topology(Path, i64),
    /// Paragraph `from` merged into `at`; positions in `from` move to `at` with offsets translated.
    Merge { at: Path, at_start: usize, at_after: usize, from: Path, from_off: usize },
    /// Paragraph `at` split at `at_off`; the suffix starts the new paragraph `new`, and later
    /// paragraphs shift down.
    Split { at: Path, at_off: usize, new: Path },
}

thread_local! {
    /// The running sync's edits, with the index of the action that made each.
    static EDITS: std::cell::RefCell<(usize, Vec<(usize, Edit)>)> = const { std::cell::RefCell::new((0, Vec::new())) };
}

fn note(edit: Edit) {
    EDITS.with(|e| {
        let mut e = e.borrow_mut();
        let at = e.0;
        if e.1.len() < 100_000 {
            e.1.push((at, edit));
        }
    });
}

/// Records paragraph-count topology movement for saved selections when it changed.
fn note_topology(s: &Session, before: usize, at: &Path) {
    let after = paths(s).len();
    if after != before {
        note(Edit::Topology(at.clone(), after as i64 - before as i64));
    }
}

/// Moves a saved position through `edit`.
fn shift_pos(pos: &mut Pos, edit: &Edit, at_end: bool) {
    if pos.story != StoryRef::Body {
        return;
    }
    if let Edit::DeletePara { at, to, off } = edit
        && pos.path == *at
    {
        pos.path = to.clone();
        pos.off = *off;
        return;
    }
    if let Edit::Split { at: split_at, at_off, new } = edit {
        if pos.path == *split_at {
            if pos.off > *at_off || (at_end && pos.off == *at_off) {
                pos.path = new.clone();
                pos.off = pos.off.saturating_sub(*at_off);
            }
        } else {
            shift_path(&mut pos.path, &Edit::InsertPara(new.clone()));
        }
        return;
    }
    if let Edit::Merge { at, at_start, at_after, from, from_off } = edit
        && pos.story == StoryRef::Body
    {
        if pos.path == *from {
            pos.path = at.clone();
            pos.off = if pos.off < *from_off { *at_start } else { *at_after + (pos.off - *from_off) };
        } else if pos.path == *at && pos.off >= *at_start {
            pos.off = *at_start;
        } else if pos.path.0.len() == at.0.len()
            && pos.path.0.get(..at.0.len() - 1) == at.0.get(..at.0.len() - 1)
            && pos.path.0.last().zip(from.0.last()).is_some_and(|(p, f)| p > at.0.last().unwrap_or(p) && p < f)
        {
            pos.path = at.clone();
            pos.off = *at_start;
        }
    }
    if let Edit::Text(path, off, delta) = edit
        && path == &pos.path
    {
        if *delta < 0 {
            // A deletion never moves a boundary before the deletion's offset.
            if pos.off > *off {
                pos.off = ((pos.off as isize + delta).max(*off as isize)) as usize;
            }
        } else if pos.off > *off || (at_end && pos.off == *off) {
            pos.off = (pos.off as isize + delta).max(0) as usize;
        }
    }
    let effective = match edit {
        Edit::DeletePara { at, .. } => Edit::RemovePara(at.clone()),
        other => other.clone(),
    };
    shift_path(&mut pos.path, &effective);
}

/// A path as it is after `edit`, or false when the edit deleted the paragraph it names.
fn shift_path(path: &mut Path, edit: &Edit) -> bool {
    if let Edit::Merge { at, from, .. } = edit {
        if path == from {
            *path = at.clone();
        }
        return true;
    }
    if let Edit::Split { at, new, .. } = edit {
        if path == at {
            return true;
        }
        shift_path(path, &Edit::InsertPara(new.clone()));
        return true;
    }
    if let Edit::Topology(at, delta) = edit {
        let single = if *delta < 0 { Edit::RemovePara(at.clone()) } else { Edit::InsertPara(at.clone()) };
        for _ in 0..delta.unsigned_abs() {
            shift_path(path, &single);
        }
        return true;
    }
    let (at, delta) = match edit {
        Edit::InsertPara(at) => (at, 1i64),
        Edit::RemovePara(at) => (at, -1i64),
        Edit::Reset | Edit::DeletePara { .. } => return false,
        Edit::Text(..) | Edit::Topology(..) | Edit::Merge { .. } | Edit::Split { .. } => return true,
    };
    let n = at.0.len();
    if path.0.len() < n || path.0.get(..n - 1) != at.0.get(..n - 1) {
        return true;
    }
    if delta < 0 && path.0 == at.0 {
        return false;
    }
    let (Some(mine), Some(theirs)) = (path.0.get(n - 1).copied(), at.0.last().copied()) else { return true };
    let moves = if delta > 0 { mine >= theirs } else { mine > theirs };
    if moves && let Some(x) = path.0.get_mut(n - 1) {
        *x = (i64::from(mine) + delta).max(0) as u32;
    }
    true
}

/// An id handed out by action `since` as it reads after the edits the later actions made, or
/// `None` when a later action deleted the object it names.
fn current_id(id: &str, since: usize) -> Option<String> {
    EDITS.with(|e| {
        let e = e.borrow();
        let edits: Vec<&Edit> = e.1.iter().filter(|(a, _)| *a > since).map(|(_, x)| x).collect();
        if edits.is_empty() {
            return Some(id.to_string());
        }
        if let Some(path) = id.strip_prefix("p:").and_then(parse_path) {
            let mut path = path;
            for edit in edits {
                if !shift_path(&mut path, edit) {
                    return None;
                }
            }
            return Some(para_id(&path));
        }
        if let Some((a, b)) = id.strip_prefix("r:").and_then(|r| r.split_once('-')) {
            let (Some(mut a), Some(mut b)) = (parse_pos(a), parse_pos(b)) else { return Some(id.to_string()) };
            for edit in edits {
                // A deletion can consume the range, making its endpoints equal: recompute the
                // collapsed state after every edit so a later insertion treats it as one caret
                // and can never make it name the newly inserted text (#8297).
                let collapsed = a.path == b.path && a.off == b.off;
                if let Edit::Text(path, off, delta) = edit {
                    if collapsed {
                        // A caret is one position: both stored endpoints take the start affinity, so an
                        // insertion at the caret leaves an empty range instead of `r:0:1-0:0`.
                        if *path == a.path && a.off >= *off {
                            a.off = (a.off as isize + delta).max(*off as isize) as usize;
                            b.off = a.off;
                        }
                    } else {
                        for (pos, is_end) in [(&mut a, false), (&mut b, true)] {
                            // Text typed at a range's end stays outside it; at its start, it pushes it on.
                            if *path == pos.path && (pos.off > *off || (pos.off == *off && !is_end)) {
                                pos.off = (pos.off as isize + delta).max(*off as isize) as usize;
                            }
                        }
                    }
                }
                if !shift_path(&mut a.path, edit) || !shift_path(&mut b.path, edit) {
                    return None;
                }
            }
            return Some(range_id(&a, &b));
        }
        Some(id.to_string())
    })
}

/// An id for an object a later action deleted: it names nothing (it has no `p:`/`r:` prefix for
/// `parse_id` to read), while the observation tag keeps two deleted collection items from ever
/// sharing one cached entry (#8297).
fn deleted_id(id: &str, tag: &str) -> String {
    format!("deleted:{tag}:{id}")
}

/// Rewrites the ids in one reply result in place: its own `id` and any collection/search item
/// ids, which the Office.js client caches as objects of their own (#8297).
fn reconcile_ids(v: &mut Value, since: usize, tag: &str) {
    let Some(obj) = v.as_object_mut() else { return };
    if let Some(id) = obj.get("id").and_then(Value::as_str).map(str::to_string) {
        let current = current_id(&id, since).unwrap_or_else(|| deleted_id(&id, tag));
        if current != id {
            obj.insert("id".into(), json!(current));
        }
    }
    if let Some(items) = obj.get_mut("items").and_then(Value::as_array_mut) {
        for (i, item) in items.iter_mut().enumerate() {
            reconcile_ids(item, since, &format!("{tag}.{i}"));
        }
    }
}

/// A settings load returns the add-in's saved object verbatim, not a host object with an id to
/// reconcile against later edits (#8297).
fn is_settings_load(a: &Action) -> bool {
    matches!(a, Action::Load { path, .. } if path.first().is_some_and(|s| matches!(s, Step::Prop { p } if p == "settings")))
}

/// Add-in settings, per open document and add-in, until they're saved in the file.
fn settings_store() -> &'static std::sync::Mutex<HashMap<(u64, String), Value>> {
    static S: std::sync::LazyLock<std::sync::Mutex<HashMap<(u64, String), Value>>> = std::sync::LazyLock::new(Default::default);
    &S
}

/// Drops the settings an add-in saved for document `id`: the document closed, or a new one took
/// its place. Document ids are never reused, so nothing else reads them.
pub(crate) fn settings_for_documents(ids: &[u64]) -> Vec<((u64, String), serde_json::Value)> {
    settings_store().lock().map(|s| s.iter().filter(|((d, _), _)| ids.contains(d)).map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default()
}

/// Puts back only the entries a [`settings_for_documents`] snapshot holds.
pub(crate) fn restore_settings_snapshot(snapshot: Vec<((u64, String), serde_json::Value)>, documents: &[u64]) {
    if let Ok(mut store) = settings_store().lock() {
        store.retain(|(d, _), _| !documents.contains(d));
        store.extend(snapshot);
    }
}

pub(crate) fn document_settings(id: u64) -> Vec<(String, serde_json::Value)> {
    settings_store().lock().map(|s| s.iter().filter(|((d, _), _)| *d == id).map(|((_, k), v)| (k.clone(), v.clone())).collect()).unwrap_or_default()
}

/// Puts back the settings [`document_settings`] read for a document restored after a failed join.
pub(crate) fn restore_document_settings(id: u64, settings: Vec<(String, serde_json::Value)>) {
    if let Ok(mut store) = settings_store().lock() {
        // The snapshot is the document's whole partition: entries the batch added are dropped
        // too, so a rejected sync leaves no settings behind (#8297).
        store.retain(|(document, _), _| *document != id);
        for (k, v) in settings {
            store.insert((id, k), v);
        }
    }
}

pub(crate) fn forget_document(id: u64) {
    if let Ok(mut store) = settings_store().lock() {
        store.retain(|(document, _), _| *document != id);
    }
}

/// Puts one add-in's settings back as they were before a failed sync.
fn restore_settings(key: &(u64, String), had: bool, before: Option<Value>) {
    if let Ok(mut g) = settings_store().lock() {
        match before {
            Some(v) if had => {
                g.insert(key.clone(), v);
            }
            _ => {
                g.remove(key);
            }
        }
    }
}

fn sync(s: &mut Session, v: &Value) -> CmdResult {
    let addin = p::req_str(v, "addin")?.to_string();
    let plugin = wordcraft_plugin::get(&addin).ok_or_else(|| CmdError::Params(format!("no add-in `{addin}` is loaded")))?;
    let office = plugin.manifest.office.clone().ok_or_else(|| CmdError::Params(format!("{addin} isn't an Office add-in")))?;
    if !plugin.enabled() {
        return Err(CmdError::Failed(format!("{addin} is turned off")));
    }
    if let Some(b) = plugin.blocked_by().first() {
        return Err(CmdError::Failed(format!("{addin} is blocked: {}", b.message)));
    }
    let actions: Vec<Action> = serde_json::from_value(v.get("actions").cloned().unwrap_or(Value::Array(Vec::new())))
        .map_err(|e| CmdError::Params(format!("`actions`: {e}")))?;
    if actions.len() > MAX_ACTIONS {
        return Err(CmdError::Params(format!("at most {MAX_ACTIONS} actions in one sync")));
    }
    let settings_action = |a: &Action| match a {
        Action::Load { path, .. } | Action::Set { path, .. } | Action::Call { path, .. } => {
            path.first().is_some_and(|s| matches!(s, Step::Prop { p } if p == "settings"))
        }
    };
    if actions.iter().any(settings_action) && s.office_caller.as_deref() != Some(addin.as_str()) {
        return Err(CmdError::Failed("an add-in's settings can only be read by that add-in's pane".into()));
    }
    // Stage a `document.save` until the whole sync succeeded: a later failing action takes the
    // document back, and the file must not keep the failed edit (#8297).
    let outer = !s.defer_saves;
    let saves = actions.iter().any(
        |a| matches!(a, Action::Call { path, method, .. } if method == "save" && matches!(path.first(), Some(Step::Prop { p }) if p == "document")),
    );
    let rollback = saves.then(|| crate::session::DeferredSaveRollback {
        document: s.document_id(),
        doc: s.doc.clone(),
        sel: s.sel.clone(),
        pending: s.pending.clone(),
        pending_at: s.pending_at.clone(),
        dirty: s.dirty,
        undo: s.undo_state(),
        settings: document_settings(s.document_id()),
    });
    s.defer_saves = true;
    let results = s.one_step("Office Add-in", |s| run_actions(s, &addin, office.permissions, &actions).map_err(|e| CmdError::Failed(e.to_string())));
    s.defer_saves = !outer;
    if results.is_ok() && s.deferred_save.is_some() && s.deferred_rollback.is_none() {
        s.deferred_rollback = rollback;
    }
    Ok(json!({"results": results?}))
}

/// Runs `actions` in order for the add-in or plugin `addin`: their results, or the first failure
/// as `{code, message, action}`. The caller makes them one step (and takes them back on failure).
pub(crate) fn run_actions(s: &mut Session, addin: &str, perm: Permission, actions: &[Action]) -> std::result::Result<Vec<Value>, Value> {
    static SYNC_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let generation = SYNC_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut results: Vec<Value> = Vec::with_capacity(actions.len());
    let mut user_sel = s.sel.clone();
    // The settings store is outside `one_step`'s undo snapshot: restore this add-in's entry if
    // the batch fails, so a failed sync changes nothing (#8297).
    let save_at = actions.iter().position(
        |a| matches!(a, Action::Call { path, method, .. } if method == "save" && matches!(path.first(), Some(Step::Prop { p }) if p == "document")),
    );
    let settings_key = (s.document_id(), addin.to_string());
    let (settings_had, settings_before) = match settings_store().lock() {
        Ok(g) => (g.contains_key(&settings_key), g.get(&settings_key).cloned()),
        Err(p) => {
            let g = p.into_inner();
            (g.contains_key(&settings_key), g.get(&settings_key).cloned())
        }
    };
    EDITS.with(|e| *e.borrow_mut() = (0, Vec::new()));
    let mut reconciled = 0usize;
    let mut result_bytes = 0usize;
    for (i, a) in actions.iter().enumerate() {
        EDITS.with(|e| e.borrow_mut().0 = i);
        // An object made earlier in the same sync is named by that action's result.
        let a = with_results(a, &results);
        let pending_before = s.pending.clone();
        let mut pending_at_before = s.pending_at.clone();
        let r = run_action(s, addin, perm, &a);
        match r {
            Ok((v, keep_selection)) => {
                // Shift the saved user selection through this action's edits before restoring it.
                if !keep_selection {
                    let edits = EDITS.with(|e| e.borrow().1.clone());
                    let collapsed = user_sel.anchor == user_sel.focus;
                    let anchor_start = user_sel.anchor <= user_sel.focus;
                    let pending_edits = edits[reconciled..].to_vec();
                    let pending_follows_focus = pending_at_before.as_ref().is_some_and(|at| *at == user_sel.focus);
                    let pending_at_end = collapsed || !anchor_start;
                    for edit in &pending_edits {
                        shift_pos(&mut user_sel.anchor, &edit.1, collapsed || anchor_start);
                        shift_pos(&mut user_sel.focus, &edit.1, collapsed || !anchor_start);
                        if let Some(at) = pending_at_before.as_mut() {
                            shift_pos(at, &edit.1, pending_follows_focus && pending_at_end);
                        }
                    }
                }
                // `select()` makes the user's selection; anything else puts it back.
                if keep_selection {
                    user_sel = s.sel.clone();
                } else {
                    s.sel = user_sel.clone();
                    s.sel.anchor = s.doc.clamp(&s.sel.anchor);
                    s.sel.focus = s.doc.clamp(&s.sel.focus);
                    user_sel = s.sel.clone();
                    // Temporary Office selections must not clear the user's pending caret format
                    // or the caret scope that limits it.
                    s.pending = pending_before.clone();
                    s.pending_at = pending_at_before.clone();
                }
                reconciled = EDITS.with(|e| e.borrow().1.len());
                result_bytes = result_bytes.saturating_add(serde_json::to_vec(&v).map_or(0, |b| b.len()));
                if result_bytes > 32 << 20 {
                    restore_settings(&settings_key, settings_had, settings_before.clone());
                    return Err(json!({"code": "GeneralException", "message": "this sync's results are too large; split the batch", "action": i}));
                }
                results.push(v);
            }
            Err(OfficeError(code, message)) => {
                s.sel = user_sel;
                s.sel.anchor = s.doc.clamp(&s.sel.anchor);
                s.sel.focus = s.doc.clamp(&s.sel.focus);
                restore_settings(&settings_key, settings_had, settings_before.clone());
                return Err(json!({"code": code, "message": message, "action": i}));
            }
        }
    }
    // A save writes the document to disk: do it only after every action succeeded, so a later
    // failure takes back the document and leaves the file as it was (#8297).
    if let Some(at) = save_at {
        if s.path.is_none() {
            // A pathless save would ask the interface for Save As; a sync that fails must not
            // leave that request behind (#8297).
            restore_settings(&settings_key, settings_had, settings_before.clone());
            return Err(json!({
                "code": "GeneralException",
                "message": "the document wasn't saved: it has no file yet (use Save As first)",
                "action": at
            }));
        }
        if s.defer_saves {
            s.deferred_save = Some(s.document_id());
        } else {
            match run(s, "file.save", json!({})) {
                Ok(v) if v.get("saved").and_then(Value::as_bool) == Some(false) => {
                    restore_settings(&settings_key, settings_had, settings_before.clone());
                    return Err(json!({
                        "code": "GeneralException",
                        "message": "the document wasn't saved: it has no file yet (use Save As first)",
                        "action": at
                    }));
                }
                Ok(_) => {}
                Err(e) => {
                    restore_settings(&settings_key, settings_had, settings_before.clone());
                    return Err(json!({"code": e.0, "message": format!("the sync ran, but its save failed: {}", e.1), "action": at}));
                }
            }
        }
    }
    // Later actions may have shifted—or deleted—the objects earlier actions created. Return ids
    // that still name those objects in the committed document, including the ids inside
    // collection and search results, so a client caching them writes to the right object on its
    // next sync and never names a paragraph that moved into a deleted one's place (#8297).
    for (i, v) in results.iter_mut().enumerate() {
        if is_settings_load(&actions[i]) {
            continue;
        }
        reconcile_ids(v, i, &format!("{generation}.{i}"));
    }
    Ok(results)
}

/// `a` with `{"result": i}` arguments in its path replaced by the id action `i` answered (`""`,
/// which names nothing, when it answered none).
fn with_results(a: &Action, results: &[Value]) -> Action {
    let fix = |path: &[Step]| -> Vec<Step> {
        path.iter()
            .map(|step| match step {
                Step::Method { m, a } => Step::Method {
                    m: m.clone(),
                    a: a.iter()
                        .map(|v| match v.get("result").and_then(Value::as_u64).filter(|_| v.as_object().is_some_and(|o| o.len() == 1)) {
                            Some(i) => results
                                .get(i as usize)
                                .and_then(|r| r.get("id"))
                                .and_then(Value::as_str)
                                .map(|id| json!(current_id(id, i as usize).unwrap_or_else(|| deleted_id(id, &format!("result-{i}")))))
                                .unwrap_or(json!("")),
                            None => v.clone(),
                        })
                        .collect(),
                },
                other => other.clone(),
            })
            .collect()
    };
    match a {
        Action::Load { path, props } => Action::Load { path: fix(path), props: props.clone() },
        Action::Set { path, prop, value } => Action::Set { path: fix(path), prop: prop.clone(), value: value.clone() },
        Action::Call { path, method, args } => Action::Call { path: fix(path), method: method.clone(), args: args.clone() },
    }
}

fn need_read(perm: Permission) -> R<()> {
    if perm.reads() { Ok(()) } else { Err(OfficeError("AccessDenied", "the add-in's manifest doesn't let it read the document".into())) }
}

fn need_write(perm: Permission) -> R<()> {
    if perm.writes() { Ok(()) } else { Err(OfficeError("AccessDenied", "the add-in's manifest doesn't let it change the document".into())) }
}

/// The action's result, and whether the selection it left is the user's new one (`select()`).
fn run_action(s: &mut Session, addin: &str, perm: Permission, a: &Action) -> R<(Value, bool)> {
    match a {
        Action::Load { path, props } => {
            // Check permission before resolving a prohibited document path, so missing IDs don't
            // reveal paragraph existence to a restricted add-in.
            let identity = !props.is_empty() && props.iter().all(|p| p == "id");
            let settings = path.first().is_some_and(|step| matches!(step, Step::Prop { p } if p == "settings"));
            if !settings && !(identity && perm.writes()) {
                need_read(perm)?;
            }
            let obj = resolve(s, path)?;
            load(s, addin, &obj, props).map(|v| (v, false))
        }
        Action::Set { path, prop, value } => {
            need_write(perm)?;
            let obj = resolve(s, path)?;
            set(s, &obj, prop, value).map(|_| (Value::Null, false))
        }
        Action::Call { path, method, args } => {
            let obj = resolve(s, path)?;
            match (&obj, method.as_str()) {
                (Obj::Settings, _) => {}
                // Office's weakest permission still reads the selection's text (`Restricted`).
                (Obj::Document, "getSelectedData") if perm == Permission::Restricted => {}
                (Obj::Document, "getSelectedData") => need_read(perm)?,
                // Searching returns document text and positions: it is a read, not a write.
                (Obj::Body, "search") => need_read(perm)?,
                // Saving touches the file, not the document: an add-in with any document access
                // may, and one with none may not.
                (Obj::Document, "save") => {
                    if !(perm.reads() || perm.writes()) {
                        return Err(OfficeError("AccessDenied", "the add-in's manifest doesn't let it use the document".into()));
                    }
                }
                // Moving the selection is not a document edit, so `ReadDocument` may `select()`.
                (_, "select") => need_read(perm)?,
                _ => need_write(perm)?,
            }
            let keep = method == "select" || (matches!(obj, Obj::Document) && method == "setSelectedData");
            call(s, addin, &obj, method, args).map(|v| (v, keep))
        }
    }
}

// ---------------------------------------------------------------- ids and positions

fn para_id(path: &Path) -> String {
    format!("p:{path}")
}

fn parse_path(t: &str) -> Option<Path> {
    let v: Option<Vec<u32>> = t.split('/').map(|x| x.parse::<u32>().ok()).collect();
    v.filter(|v| !v.is_empty() && v.len() <= 64).map(Path)
}

fn range_id(a: &Pos, b: &Pos) -> String {
    format!("r:{}:{}-{}:{}", a.path, a.off, b.path, b.off)
}

/// A position `<path>:<off>` of a range id.
fn parse_pos(t: &str) -> Option<Pos> {
    let (path, off) = t.rsplit_once(':')?;
    Some(Pos::new(StoryRef::Body, parse_path(path)?, off.parse().ok()?))
}

/// The paragraph or range an id names (checked against the document).
fn parse_id(s: &Session, id: &str) -> R<Obj> {
    let missing = || not_found(format!("`{id}` names nothing in the document"));
    if let Some(path) = id.strip_prefix("p:") {
        let path = parse_path(path).ok_or_else(missing)?;
        s.doc.para(StoryRef::Body, &path).ok_or_else(missing)?;
        return Ok(Obj::Paragraph(path));
    }
    if let Some(r) = id.strip_prefix("r:") {
        let (a, b) = r.split_once('-').ok_or_else(missing)?;
        let (a, b) = (parse_pos(a).ok_or_else(missing)?, parse_pos(b).ok_or_else(missing)?);
        for x in [&a, &b] {
            let para = s.doc.para(StoryRef::Body, &x.path).ok_or_else(missing)?;
            if x.off > para.text.len() || !para.text.is_char_boundary(x.off) {
                return Err(missing());
            }
        }
        return Ok(Obj::Range(a.clone().min(b.clone()), a.max(b)));
    }
    Err(missing())
}

fn paths(s: &Session) -> Vec<Path> {
    s.doc.para_paths(StoryRef::Body)
}

fn para_len(s: &Session, path: &Path) -> usize {
    s.doc.para(StoryRef::Body, path).map_or(0, |p| p.text.len())
}

/// The whole of a paragraph, or of the body.
fn para_range(s: &Session, path: &Path) -> (Pos, Pos) {
    (Pos::new(StoryRef::Body, path.clone(), 0), Pos::new(StoryRef::Body, path.clone(), para_len(s, path)))
}

fn body_range(s: &Session) -> (Pos, Pos) {
    let all = paths(s);
    let first = all.first().cloned().unwrap_or_else(|| Path::top(0));
    let last = all.last().cloned().unwrap_or_else(|| Path::top(0));
    (Pos::new(StoryRef::Body, first, 0), Pos::new(StoryRef::Body, last.clone(), para_len(s, &last)))
}

/// The paragraphs a range touches.
fn paths_in(s: &Session, a: &Pos, b: &Pos) -> Vec<Path> {
    paths_in_all(s, a, b).into_iter().take(MAX_ITEMS).collect()
}

/// Every paragraph path the range touches, for scalar navigation (`getLast`, `count`) before a
/// returned item array is limited.
fn paths_in_all(s: &Session, a: &Pos, b: &Pos) -> Vec<Path> {
    paths(s).into_iter().filter(|p| *p >= a.path && *p <= b.path).collect()
}

/// `Whole`, `Start`, `End` or `Content` of a range.
fn sub_range(a: &Pos, b: &Pos, location: &str) -> R<(Pos, Pos)> {
    match location.to_ascii_lowercase().as_str() {
        "whole" | "content" => Ok((a.clone(), b.clone())),
        "start" => Ok((a.clone(), a.clone())),
        "end" | "after" => Ok((b.clone(), b.clone())),
        "before" => Ok((a.clone(), a.clone())),
        other => Err(invalid(format!("`{other}` isn't a range location (Whole, Start, End)"))),
    }
}

fn text_of(s: &Session, a: &Pos, b: &Pos) -> R<String> {
    let paths: Vec<Path> = paths(s).into_iter().filter(|p| *p >= a.path && *p <= b.path).collect();
    if paths.len() > MAX_ITEMS {
        return Err(invalid(format!("the range has more than {MAX_ITEMS} paragraphs")));
    }
    let mut out = Vec::new();
    for path in paths {
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        let from = if path == a.path { a.off } else { 0 };
        let to = if path == b.path { b.off } else { p.text.len() };
        out.push(p.text.get(from.min(to)..to.min(p.text.len())).unwrap_or("").replace(wordcraft_doc::para::OBJ, ""));
    }
    Ok(out.join("\n"))
}

fn resolve(s: &Session, path: &[Step]) -> R<Obj> {
    if path.len() > MAX_PATH_STEPS {
        return Err(invalid(format!("the object path has more than {MAX_PATH_STEPS} steps")));
    }
    let mut obj = Obj::Root;
    for step in path {
        obj = match (&obj, step) {
            (Obj::Root, Step::Prop { p }) if p == "document" => Obj::Document,
            (Obj::Root, Step::Prop { p }) if p == "settings" => Obj::Settings,
            (Obj::Document, Step::Prop { p }) if p == "body" => Obj::Body,
            (Obj::Document, Step::Prop { p }) if p == "properties" => Obj::Properties,
            (Obj::Document | Obj::Body, Step::Prop { p }) if p == "paragraphs" => Obj::Paragraphs(None),
            (Obj::Document, Step::Method { m, .. }) if m == "getSelection" => {
                if s.sel.anchor.story != StoryRef::Body || s.sel.focus.story != StoryRef::Body {
                    return Err(OfficeError("GeneralException", "the selection isn't in the document's body".into()));
                }
                let (a, b) = (s.sel.anchor.clone().min(s.sel.focus.clone()), s.sel.anchor.clone().max(s.sel.focus.clone()));
                Obj::Range(a, b)
            }
            (Obj::Document, Step::Method { m, a }) if m == "getRangeById" => parse_id(s, a.first().and_then(Value::as_str).unwrap_or(""))?,
            (Obj::Body, Step::Prop { p }) if p == "font" => {
                let (a, b) = body_range(s);
                Obj::Font(a, b)
            }
            (Obj::Body, Step::Method { m, a }) if m == "getRange" => {
                let (x, y) = body_range(s);
                let (x, y) = sub_range(&x, &y, a.first().and_then(Value::as_str).unwrap_or("Whole"))?;
                Obj::Range(x, y)
            }
            (Obj::Paragraphs(within), Step::Method { m, a }) => {
                let list = match within {
                    Some((x, y)) => paths_in_all(s, x, y),
                    None => paths(s),
                };
                let pick = match m.as_str() {
                    "getFirst" => list.first().cloned(),
                    "getLast" => list.last().cloned(),
                    "getItemAt" => {
                        let i = a.first().and_then(Value::as_u64).ok_or_else(|| invalid("getItemAt needs an index"))?;
                        list.get(i as usize).cloned()
                    }
                    "getById" => {
                        let id = a.first().and_then(Value::as_str).unwrap_or("");
                        match parse_id(s, id)? {
                            Obj::Paragraph(p) if list.contains(&p) => Some(p),
                            _ => None,
                        }
                    }
                    other => return Err(invalid(format!("ParagraphCollection has no method `{other}()`"))),
                };
                Obj::Paragraph(pick.ok_or_else(|| not_found("there's no such paragraph"))?)
            }
            (Obj::Paragraph(path), Step::Prop { p }) if p == "font" => {
                let (a, b) = para_range(s, path);
                Obj::Font(a, b)
            }
            (Obj::Paragraph(path), Step::Method { m, a }) if m == "getRange" => {
                let (x, y) = para_range(s, path);
                let (x, y) = sub_range(&x, &y, a.first().and_then(Value::as_str).unwrap_or("Whole"))?;
                Obj::Range(x, y)
            }
            (Obj::Paragraph(path), Step::Method { m, .. }) if m == "getNext" || m == "getPrevious" => {
                let next = if m == "getNext" { s.doc.next_para(StoryRef::Body, path) } else { s.doc.prev_para(StoryRef::Body, path) };
                Obj::Paragraph(next.ok_or_else(|| not_found("there's no paragraph there"))?)
            }
            (Obj::Range(a, b), Step::Prop { p }) if p == "font" => Obj::Font(a.clone(), b.clone()),
            (Obj::Range(a, b), Step::Prop { p }) if p == "paragraphs" => Obj::Paragraphs(Some((a.clone(), b.clone()))),
            (Obj::Range(a, b), Step::Method { m, a: args }) if m == "getRange" => {
                let (x, y) = sub_range(a, b, args.first().and_then(Value::as_str).unwrap_or("Whole"))?;
                Obj::Range(x, y)
            }
            (o, step) => return Err(invalid(format!("{} has no {}", name(o), step_name(step)))),
        };
    }
    Ok(obj)
}

fn name(o: &Obj) -> &'static str {
    match o {
        Obj::Root => "the add-in's context",
        Obj::Document => "Document",
        Obj::Properties => "DocumentProperties",
        Obj::Body => "Body",
        Obj::Paragraphs(_) => "ParagraphCollection",
        Obj::Paragraph(_) => "Paragraph",
        Obj::Range(..) => "Range",
        Obj::Font(..) => "Font",
        Obj::Settings => "Settings",
    }
}

fn step_name(step: &Step) -> String {
    match step {
        Step::Prop { p } => format!("property `{p}`"),
        Step::Method { m, .. } => format!("method `{m}()`"),
    }
}

// ---------------------------------------------------------------- reading

/// The value every character of a range has for one property, or null when they differ.
fn font_props(s: &Session, a: &Pos, b: &Pos) -> R<Vec<wordcraft_doc::resolve::ResolvedChar>> {
    let mut out = Vec::new();
    for path in paths_in(s, a, b) {
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        let from = if path == a.path { a.off } else { 0 };
        let to = if path == b.path { b.off } else { p.text.len() };
        let style = p.props.style.as_deref();
        let mut any = false;
        for (r, c) in p.run_ranges() {
            if (r.end > from && r.start < to) || (from == to && r.start <= from && from <= r.end) {
                out.push(s.doc.styles.resolve_char(style, c));
                any = true;
            }
        }
        if !any {
            out.push(s.doc.styles.resolve_char(style, &p.mark));
        }
        if out.len() > MAX_ITEMS {
            return Err(invalid(format!("the range has more than {MAX_ITEMS} runs")));
        }
    }
    Ok(out)
}

fn common(values: Vec<Value>) -> Value {
    match values.split_first() {
        Some((first, rest)) if rest.iter().all(|v| v == first) => first.clone(),
        _ => Value::Null,
    }
}

fn underline_name(u: Underline) -> &'static str {
    match u {
        Underline::None => "None",
        Underline::Single => "Single",
        Underline::Words => "Word",
        Underline::Double => "Double",
        Underline::Thick => "Thick",
        Underline::Dotted => "Dotted",
        Underline::Dash => "DashLine",
        Underline::DotDash => "DotDashLine",
        Underline::DotDotDash => "TwoDotDashLine",
        Underline::Wave => "Wave",
        Underline::DoubleWave => "WaveDouble",
    }
}

fn align_name(a: Align) -> &'static str {
    match a {
        Align::Left => "Left",
        Align::Center => "Centered",
        Align::Right => "Right",
        Align::Justify => "Justified",
        Align::Distribute => "Justified",
    }
}

/// The built-in style a style id is (`Heading1`, `Normal`…), as Word's `styleBuiltIn` names it.
fn built_in(style_id: &str) -> &str {
    match style_id {
        "Normal" | "Title" | "Subtitle" | "Quote" | "IntenseQuote" | "ListParagraph" | "NoSpacing" | "TOC1" | "TOC2" | "TOC3" | "Caption" => style_id,
        s if s.starts_with("Heading") && s.len() == 8 && s.ends_with(|c: char| c.is_ascii_digit()) => style_id,
        _ => "Other",
    }
}

fn style_name(s: &Session, id: &str) -> String {
    s.doc.styles.get(id).map(|st| st.name.clone()).unwrap_or_else(|| id.to_string())
}

fn load(s: &mut Session, addin: &str, obj: &Obj, props: &[String]) -> R<Value> {
    // Settings load whole: the add-in's saved object.
    if matches!(obj, Obj::Settings) {
        let key = (s.document_id(), addin.to_string());
        let store = match settings_store().lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        return Ok(store.get(&key).cloned().unwrap_or_else(|| json!({})));
    }
    if props.len() > 256 {
        return Err(invalid("at most 256 properties in one load"));
    }
    let mut out = serde_json::Map::new();
    for prop in props {
        let v = match (obj, prop.as_str()) {
            (Obj::Properties, p) => {
                let c = &s.doc.core;
                json!(match p {
                    "title" => &c.title,
                    "subject" => &c.subject,
                    "author" => &c.creator,
                    "keywords" => &c.keywords,
                    "comments" => &c.description,
                    "category" => &c.category,
                    _ => return Err(invalid(format!("DocumentProperties has no property `{p}`"))),
                })
            }
            (Obj::Document, "name") => {
                json!(s.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Document1".into()))
            }
            (Obj::Body, "text") => {
                let (a, b) = body_range(s);
                json!(text_of(s, &a, &b)?)
            }
            (Obj::Body, "style") => {
                let styles: Vec<Value> = paths(s)
                    .iter()
                    .filter_map(|p| s.doc.para(StoryRef::Body, p))
                    .map(|p| json!(p.props.style.clone().unwrap_or_else(|| "Normal".into())))
                    .collect();
                match common(styles) {
                    Value::String(id) => json!(style_name(s, &id)),
                    other => other,
                }
            }
            (Obj::Paragraphs(within), "count") => json!(match within {
                Some((a, b)) => paths_in_all(s, a, b).len(),
                None => paths(s).len(),
            }),
            (Obj::Paragraphs(within), "items") => {
                let rest: Vec<String> = props.iter().filter(|p| *p != "items" && *p != "count").cloned().collect();
                let list = match within {
                    Some((a, b)) => paths_in(s, a, b),
                    None => paths(s),
                };
                let mut items = Vec::new();
                for path in list.into_iter().take(MAX_ITEMS) {
                    let mut item = load(s, addin, &Obj::Paragraph(path.clone()), &rest)?;
                    item["id"] = json!(para_id(&path));
                    items.push(item);
                }
                Value::Array(items)
            }
            (Obj::Paragraphs(_), _) if props.iter().any(|p| p == "items") => continue,
            (Obj::Paragraph(path), p) => {
                let para = s.doc.para(StoryRef::Body, path).ok_or_else(|| not_found("the paragraph is gone"))?;
                let style_id = para.props.style.clone().unwrap_or_else(|| "Normal".into());
                let r = s.doc.styles.resolve_para(&para.props);
                match p {
                    "id" => json!(para_id(path)),
                    "text" => json!(para.text.replace(wordcraft_doc::para::OBJ, "")),
                    "style" => json!(style_name(s, &style_id)),
                    "styleBuiltIn" => json!(built_in(&style_id)),
                    "alignment" => json!(align_name(r.align)),
                    "firstLineIndent" => json!(r.indent_first),
                    "leftIndent" => json!(r.indent_left),
                    "rightIndent" => json!(r.indent_right),
                    "spaceAfter" => json!(r.space_after),
                    "spaceBefore" => json!(r.space_before),
                    "lineSpacing" => json!(match r.line_spacing {
                        LineSpacing::Multiple(m) => m * 12.0,
                        LineSpacing::AtLeast(pt) | LineSpacing::Exactly(pt) => pt,
                    }),
                    "isListItem" => json!(r.numbering.is_some_and(|n| n.num != 0)),
                    _ => return Err(invalid(format!("Paragraph has no property `{p}`"))),
                }
            }
            (Obj::Range(a, b), p) => match p {
                "id" => json!(range_id(a, b)),
                "text" => json!(text_of(s, a, b)?),
                "isEmpty" => json!(a == b),
                "style" => {
                    let styles: Vec<Value> = paths_in_all(s, a, b)
                        .iter()
                        .filter_map(|x| s.doc.para(StoryRef::Body, x))
                        .map(|x| json!(x.props.style.clone().unwrap_or_else(|| "Normal".into())))
                        .collect();
                    match common(styles) {
                        Value::String(id) => json!(style_name(s, &id)),
                        other => other,
                    }
                }
                _ => return Err(invalid(format!("Range has no property `{p}`"))),
            },
            (Obj::Font(a, b), p) => {
                let chars = font_props(s, a, b)?;
                let vals: Vec<Value> = chars
                    .iter()
                    .map(|c| match p {
                        "bold" => json!(c.bold),
                        "italic" => json!(c.italic),
                        "underline" => json!(underline_name(c.underline)),
                        "size" => json!(c.size),
                        "name" => json!(c.font),
                        "color" => json!(match c.color {
                            TextColor::Auto => "#000000".to_string(),
                            TextColor::Rgb(rgb) => format!("#{}", rgb.hex().to_ascii_uppercase()),
                        }),
                        "highlightColor" => c.highlight.map(|h| json!(format!("#{}", h.hex().to_ascii_uppercase()))).unwrap_or(Value::Null),
                        "strikeThrough" => json!(c.strike),
                        "doubleStrikeThrough" => json!(c.double_strike),
                        "subscript" => json!(c.vert_align == VertAlign::Subscript),
                        "superscript" => json!(c.vert_align == VertAlign::Superscript),
                        _ => Value::Bool(false),
                    })
                    .collect();
                if !FONT_PROPS.contains(&p) {
                    return Err(invalid(format!("Font has no property `{p}`")));
                }
                common(vals)
            }
            (o, p) => return Err(invalid(format!("{} has no property `{p}`", name(o)))),
        };
        out.insert(prop.clone(), v);
    }
    Ok(Value::Object(out))
}

// ---------------------------------------------------------------- writing

fn run(s: &mut Session, id: &str, params: Value) -> R<Value> {
    // The commands run inside a sync are one undo step (see `Session::one_step`).
    s.join_next_undo();
    s.run(id, &params).map_err(engine)
}

fn select(s: &mut Session, a: &Pos, b: &Pos) -> R<()> {
    let to = |x: &Pos| serde_json::to_value(x).unwrap_or(Value::Null);
    s.run("select.range", &json!({"anchor": to(a), "focus": to(b)})).map_err(engine)?;
    Ok(())
}

/// Runs `cmd` on the text `a..b` (the selection set for it).
fn on_range(s: &mut Session, a: &Pos, b: &Pos, cmd: &str, params: Value) -> R<()> {
    select(s, a, b)?;
    run(s, cmd, params)?;
    Ok(())
}

/// Every paragraph of `a..b` selected (paragraph commands work on the paragraphs a selection touches).
fn on_paragraphs(s: &mut Session, a: &Pos, b: &Pos, cmd: &str, params: Value) -> R<()> {
    on_range(s, a, b, cmd, params)
}

fn bool_value(value: &Value, what: &str) -> R<bool> {
    value.as_bool().ok_or_else(|| invalid(format!("{what} is true or false")))
}

fn num(value: &Value, what: &str) -> R<f64> {
    value.as_f64().filter(|v| v.is_finite()).ok_or_else(|| invalid(format!("{what} is a number")))
}

/// A colour as add-ins give it, as WordCraft's `RRGGBB`: `#RRGGBB` (or `RRGGBB`), `#RGB`,
/// `#RRGGBBAA` (text has no transparency: the alpha is dropped) or a CSS colour name (`blue`,
/// `DarkSlateGray`: any case). Office.js takes these wherever it takes a colour.
fn color(value: &Value) -> R<String> {
    let c = value.as_str().map(str::trim).unwrap_or("");
    let (hex, marked) = match c.strip_prefix('#') {
        Some(h) => (h, true),
        None => (c, false),
    };
    if hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        match (hex.len(), marked) {
            (6 | 8, _) => return Ok(hex.get(..6).unwrap_or_default().to_ascii_uppercase()),
            (3, true) => return Ok(hex.chars().flat_map(|ch| [ch, ch]).collect::<String>().to_ascii_uppercase()),
            _ => {}
        }
    }
    css_color(c).map(str::to_string).ok_or_else(|| invalid(format!("`{c}` isn't a colour like #FF0000 or a colour name like Blue")))
}

/// A CSS named colour's `RRGGBB` (case doesn't matter).
fn css_color(name: &str) -> Option<&'static str> {
    CSS_COLORS.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, hex)| *hex)
}

/// A highlight colour: a name (`Yellow`, `BrightGreen`…), its `#RRGGBB`, or null for none.
fn highlight(value: &Value) -> R<String> {
    let name = match value {
        Value::Null => return Ok("none".into()),
        Value::String(t) if t.eq_ignore_ascii_case("none") || t.is_empty() => return Ok("none".into()),
        Value::String(t) => t.trim().to_string(),
        _ => return Err(invalid("highlightColor is a colour name or #RRGGBB")),
    };
    // Word's highlight names first (its `Pink` isn't CSS's), then a CSS name by its colour.
    let word_name = Highlight::ALL.iter().any(|h| highlight_label(*h).eq_ignore_ascii_case(&name));
    let hex = match css_color(&name) {
        Some(css) if !word_name => css.to_string(),
        _ => name.trim_start_matches('#').to_ascii_uppercase(),
    };
    for h in Highlight::ALL {
        let label = highlight_label(h);
        if label.eq_ignore_ascii_case(&name) || h.rgb().is_some_and(|x| x.hex().eq_ignore_ascii_case(&hex)) {
            return Ok(label);
        }
    }
    Err(invalid(format!("`{name}` isn't one of the highlight colours")))
}

fn highlight_label(h: Highlight) -> String {
    serde_json::to_value(h).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

fn set(s: &mut Session, obj: &Obj, prop: &str, value: &Value) -> R<()> {
    match (obj, prop) {
        (Obj::Properties, p) => {
            let key = match p {
                "title" | "subject" | "author" | "keywords" | "comments" | "category" => p,
                _ => return Err(invalid(format!("DocumentProperties.{p} can't be set"))),
            };
            let text = value.as_str().ok_or_else(|| invalid(format!("{p} is text")))?;
            run(s, "file.properties", json!({key: text}))?;
        }
        (Obj::Body, "style") => {
            let (a, b) = body_range(s);
            let style = value.as_str().ok_or_else(|| invalid("style is a style's name"))?.to_string();
            on_paragraphs(s, &a, &b, "para.style", json!({"style": style}))?;
        }
        (Obj::Paragraph(path), p) => {
            let (a, b) = para_range(s, path);
            match p {
                "style" | "styleBuiltIn" => {
                    let style = value.as_str().ok_or_else(|| invalid("style is a style's name"))?.to_string();
                    on_paragraphs(s, &a, &b, "para.style", json!({"style": style}))?;
                }
                "alignment" => {
                    let cmd = match value.as_str().map(str::to_ascii_lowercase).as_deref() {
                        Some("left") => "para.alignLeft",
                        Some("centered" | "center") => "para.alignCenter",
                        Some("right") => "para.alignRight",
                        Some("justified" | "justify") => "para.justify",
                        _ => return Err(invalid("alignment is Left, Centered, Right or Justified")),
                    };
                    on_paragraphs(s, &a, &b, cmd, json!({}))?;
                }
                "firstLineIndent" | "leftIndent" | "rightIndent" | "spaceAfter" | "spaceBefore" => {
                    let v = num(value, p)?;
                    if !(-1584.0..=1584.0).contains(&v) {
                        return Err(invalid(format!("{p} is -1584 to 1584 points")));
                    }
                    let key = match p {
                        "firstLineIndent" => "indentFirst",
                        "leftIndent" => "indentLeft",
                        "rightIndent" => "indentRight",
                        "spaceAfter" => "spaceAfter",
                        _ => "spaceBefore",
                    };
                    on_paragraphs(s, &a, &b, "para.set", json!({"props": {key: v}}))?;
                }
                "lineSpacing" => {
                    let v = num(value, p)?;
                    if !(0.0..=1584.0).contains(&v) {
                        return Err(invalid("lineSpacing is 0 to 1584 points"));
                    }
                    on_paragraphs(s, &a, &b, "para.lineSpacing", json!({"exactly": v}))?;
                }
                _ => return Err(invalid(format!("Paragraph.{p} can't be set"))),
            }
        }
        (Obj::Range(a, b), "style") => {
            let style = value.as_str().ok_or_else(|| invalid("style is a style's name"))?.to_string();
            on_paragraphs(s, a, b, "para.style", json!({"style": style}))?;
        }
        (Obj::Font(a, b), p) => {
            let (cmd, params) = match p {
                "bold" => ("format.bold", json!({"value": bool_value(value, p)?})),
                "italic" => ("format.italic", json!({"value": bool_value(value, p)?})),
                "underline" => match value.as_str().map(str::to_ascii_lowercase).as_deref() {
                    Some("none") => ("format.underline", json!({"value": false})),
                    Some(u @ ("single" | "double" | "thick" | "dotted" | "wave")) => ("format.underline", json!({"value": true, "style": u})),
                    Some("dashed" | "dash" | "dashline") => ("format.underline", json!({"value": true, "style": "dash"})),
                    Some("dotdashline" | "dotdash") => ("format.underline", json!({"value": true, "style": "dotDash"})),
                    Some("twodotdashline" | "dotdotdash") => ("format.underline", json!({"value": true, "style": "dotDotDash"})),
                    Some("word" | "words") => ("format.underline", json!({"value": true, "style": "words"})),
                    _ => {
                        return Err(invalid("underline is None, Single, Word, Double, Thick, Dotted, DashLine, DotDashLine, TwoDotDashLine or Wave"));
                    }
                },
                "size" => {
                    let v = num(value, p)?;
                    if !(1.0..=1638.0).contains(&v) {
                        return Err(invalid("size is 1 to 1638 points"));
                    }
                    ("format.size", json!({"size": v}))
                }
                "name" => {
                    ("format.font", json!({"name": value.as_str().filter(|n| !n.trim().is_empty()).ok_or_else(|| invalid("name is a font's name"))?}))
                }
                "color" => ("format.color", json!({"color": color(value)?})),
                "highlightColor" => ("format.highlight", json!({"color": highlight(value)?})),
                "strikeThrough" => ("format.strikethrough", json!({"value": bool_value(value, p)?})),
                "doubleStrikeThrough" => ("format.doubleStrikethrough", json!({"value": bool_value(value, p)?})),
                "subscript" => ("format.subscript", json!({"value": bool_value(value, p)?})),
                "superscript" => ("format.superscript", json!({"value": bool_value(value, p)?})),
                _ => return Err(invalid(format!("Font.{p} can't be set"))),
            };
            if a == b {
                return Err(invalid("there's no text to format (the range is empty)"));
            }
            on_range(s, a, b, cmd, params)?;
        }
        (o, p) => return Err(invalid(format!("{}.{p} can't be set", name(o)))),
    }
    Ok(())
}

/// Inserts `text` at `at` (replacing `at..to`), as plain text taking the formatting there; the
/// inserted text's range.
fn insert_text(s: &mut Session, at: &Pos, to: &Pos, text: &str) -> R<Value> {
    if text.len() > 16 << 20 {
        return Err(invalid("text is limited to 16 MiB"));
    }
    if text.contains('\n') || text.contains('\r') || text.contains('\u{2029}') {
        // One insert cannot describe the paragraphs it would create: refuse it before anything
        // changes, and let the add-in insert each paragraph with `insertParagraph` (#8297).
        return Err(invalid("text with line breaks isn't supported in one insert; insert each paragraph with insertParagraph"));
    }
    // Typing inside a control showing its placeholder replaces the placeholder from its content
    // start; record and return ids from that actual insertion point (#8297).
    let (mut at_owned, mut to_owned) = (at.clone(), to.clone());
    if let Some(r) = s.doc.control_at(&at_owned)
        && r.control.showing_placeholder
        && r.contains(&at_owned)
        && r.contains(&to_owned)
    {
        at_owned = r.content_start();
        to_owned = r.end.clone();
    }
    select(s, &at_owned, &to_owned)?;
    if at_owned == to_owned {
        crate::cmd::controls::prepare_edit(s).map_err(|e| OfficeError("AccessDenied", e.to_string()))?;
        if s.sel.focus != at_owned {
            at_owned = s.sel.focus.clone();
            to_owned = at_owned.clone();
        }
    }
    let (at, to) = (&at_owned, &to_owned);
    let paras_before = paths(s).len();
    if at.path != to.path {
        // Replacing across paragraphs can merge their topology: reject ids handed out before it
        // instead of letting a later reference name the wrong paragraph (#8297).
        note(Edit::Reset);
        log::debug!("office.sync: a cross-paragraph insert; earlier ids in this sync name nothing");
    } else if to.off > at.off && (s.doc.settings.track_changes || !text.is_empty()) {
        // Removed bytes may remain as deletion markup, and a replacement consumes the ranges
        // that named them: shifting ids would name text that is gone or newly inserted there (#8297).
        note(Edit::Reset);
    }
    if text.is_empty() {
        if at != to {
            let before_len = para_len(s, &at.path);
            run(s, "text.delete", json!({}))?;
            if at.path == to.path && !s.doc.settings.track_changes {
                // Deleting an editable control's whole content restores its placeholder: record
                // the deletion and the placeholder insertion separately, so consumed range ids
                // collapse instead of being shifted into the placeholder (#8297).
                let delta = para_len(s, &at.path) as isize - before_len as isize;
                if delta != 0 {
                    let removed = to.off.saturating_sub(at.off);
                    if removed > 0 {
                        note(Edit::Text(at.path.clone(), at.off, -(removed as isize)));
                    }
                    let restored = delta + removed as isize;
                    if restored != 0 {
                        note(Edit::Text(at.path.clone(), at.off, restored));
                    }
                }
            }
        }
    } else {
        // The paste path skips a field end before inserting: record the edit where the text
        // actually starts, not before the marker bytes.
        let insert_at = if at == to { s.doc.past_field_ends(at) } else { at.clone() };
        let before_len = para_len(s, &insert_at.path);
        run(s, "edit.pasteText", json!({"text": text}))?;
        if at.path == to.path && !text.contains('\n') && !text.contains('\r') && s.sel.focus.path == insert_at.path {
            let delta = para_len(s, &insert_at.path) as isize - before_len as isize;
            if delta != 0 {
                note(Edit::Text(insert_at.path.clone(), insert_at.off, delta));
            }
        }
        if at.path != to.path && paths(s).len() < paras_before {
            note(Edit::Merge { at: at.path.clone(), at_start: at.off, at_after: at.off + text.len(), from: to.path.clone(), from_off: to.off });
        }
        note_topology(s, paras_before, &at.path);
        let end = s.sel.focus.clone();
        return Ok(json!({"id": range_id(&insert_at, &end), "text": text}));
    }
    if at.path != to.path && paths(s).len() < paras_before {
        note(Edit::Merge { at: at.path.clone(), at_start: at.off, at_after: at.off, from: to.path.clone(), from_off: to.off });
    }
    note_topology(s, paras_before, &at.path);
    let end = s.sel.focus.clone();
    Ok(json!({"id": range_id(at, &end), "text": text}))
}

/// A new paragraph with `text` before or after `path`; its id.
fn insert_paragraph(s: &mut Session, path: &Path, text: &str, after: bool) -> R<Value> {
    if text.contains('\n') || text.contains('\r') || text.contains('\u{2029}') {
        return Err(invalid("a paragraph's text has no line breaks (insert one paragraph at a time)"));
    }
    // View-only and joining rooms refuse structural changes even when the text is empty.
    if let Some(why) = crate::collab::read_only(s) {
        return Err(OfficeError("AccessDenied", why));
    }
    // The structural split bypasses the command checks; an open Markdown Source view still
    // refuses every document edit, even when the inserted text is empty (#8297).
    if let Some(why) = crate::cmd::md_source::refusal(s, "text.newParagraph", true) {
        return Err(OfficeError("AccessDenied", format!("text.newParagraph: {why}")));
    }
    // The structural split bypasses the command checks, so apply the same protection rules.
    let guard = crate::cmd::protect::check_before(s, "text.newParagraph", &json!({})).map_err(|e| OfficeError("AccessDenied", e.to_string()))?;
    let before = guard.then(|| s.doc.clone());
    let len = para_len(s, path);
    let split = if after { Pos::new(StoryRef::Body, path.clone(), len) } else { Pos::new(StoryRef::Body, path.clone(), 0) };
    crate::cmd::controls::check_edit(s, &split, &split).map_err(|e| OfficeError("AccessDenied", e.to_string()))?;
    // A structural split, not interactive Enter: `text.newParagraph` expands sample-text
    // formulas and would replace the document's existing text.
    // The structural split (not interactive Enter) also applies Track Changes to the paragraph
    // mark, so an inserted paragraph break is a tracked insertion.
    let tail = crate::cmd::split_para_plain(s, &split).map_err(|e| invalid(e.to_string()))?;
    s.touch();
    note(Edit::InsertPara(if after { tail.path.clone() } else { path.clone() }));
    let (insert, target) = if after {
        let target = tail.path.clone();
        (tail, target)
    } else {
        (Pos::new(StoryRef::Body, path.clone(), 0), path.clone())
    };
    select(s, &insert, &insert)?;
    if !text.is_empty() {
        run(s, "edit.pasteText", json!({"text": text}))?;
        note(Edit::Text(target.clone(), 0, text.len() as isize));
    }
    if let Some(before) = before
        && !crate::cmd::protect::outside_unchanged(&before, &s.doc, &s.author)
    {
        return Err(OfficeError("AccessDenied", "the insertion changes protected content".into()));
    }
    Ok(json!({"id": para_id(&target)}))
}

/// `insertBreak(breakType, location)` at `at`: a page or line break, or a section break (in the
/// main text only, as `layout.break` puts it).
fn insert_break(s: &mut Session, at: &Pos, kind: &str) -> R<Value> {
    let kind = match kind.to_ascii_lowercase().as_str() {
        "page" => "page",
        "line" => "textWrapping",
        "sectionnext" | "next" => "nextPage",
        "sectioncontinuous" => "continuous",
        "sectioneven" => "evenPage",
        "sectionodd" => "oddPage",
        other => return Err(invalid(format!("`{other}` isn't a break type (Page, Line, SectionNext, SectionContinuous, SectionEven, SectionOdd)"))),
    };
    // Typing past a field end moves the caret before inserting: the break starts there, not at
    // the requested offset, so earlier ids at or after the marker shift by only the break bytes (#8297).
    let insert_at = s.doc.past_field_ends(at);
    select(s, at, at)?;
    run(s, "layout.break", json!({"kind": kind}))?;
    if matches!(kind, "page" | "textWrapping") && s.sel.focus.path == insert_at.path {
        let delta = s.sel.focus.off as isize - insert_at.off as isize;
        if delta > 0 {
            note(Edit::Text(insert_at.path.clone(), insert_at.off, delta));
        }
    } else if kind.starts_with("nextPage") || matches!(kind, "continuous" | "evenPage" | "oddPage") {
        // A section break changes the section topology; earlier ids in this sync name nothing,
        // but saved positions in the split paragraph and later ones still move predictably.
        note(Edit::Reset);
        let new = s.sel.focus.path.clone();
        if new != at.path {
            note(Edit::Split { at: at.path.clone(), at_off: at.off, new });
        }
    }
    Ok(Value::Null)
}

/// Deletes `a..b`; a whole paragraph goes with its mark.
fn delete(s: &mut Session, a: &Pos, b: &Pos) -> R<()> {
    if a != b {
        let same_path = a.path == b.path && b.off > a.off;
        let before_len = if same_path { para_len(s, &a.path) } else { 0 };
        let paras_before = paths(s).len();
        let body = a.story == StoryRef::Body && b.story == StoryRef::Body;
        on_range(s, a, b, "text.delete", json!({}))?;
        if body {
            // A delete may leave markup (Track Changes) or be a no-op: reject earlier ids and
            // move the saved selection only by the bytes actually removed (#8297).
            note(Edit::Reset);
            if !same_path {
                if paths(s).len() < paras_before {
                    note(Edit::Merge { at: a.path.clone(), at_start: a.off, at_after: a.off, from: b.path.clone(), from_off: b.off });
                }
                note_topology(s, paras_before, &a.path);
            }
            if same_path {
                // Deleting a control's content can restore its placeholder: record the net change.
                let delta = para_len(s, &a.path) as isize - before_len as isize;
                if delta != 0 {
                    note(Edit::Text(a.path.clone(), a.off, delta));
                }
            }
        }
    }
    Ok(())
}

fn delete_paragraph(s: &mut Session, path: &Path) -> R<()> {
    let len = para_len(s, path);
    let before = paths(s).len();
    if let Some(next) = s.doc.next_para(StoryRef::Body, path) {
        let (a, b) = (Pos::new(StoryRef::Body, path.clone(), 0), Pos::new(StoryRef::Body, next, 0));
        let r = on_range(s, &a, &b, "text.delete", json!({}));
        // Derive the selection move from the actual structure: a tracked or cross-container
        // delete can keep the paragraph mark, while an ordinary delete removes it (#8297).
        note(if paths(s).len() < before { Edit::DeletePara { at: path.clone(), to: path.clone(), off: 0 } } else { Edit::Reset });
        return r;
    }
    if let Some(prev) = s.doc.prev_para(StoryRef::Body, path) {
        let plen = para_len(s, &prev);
        let dest = prev.clone();
        let (a, b) = (Pos::new(StoryRef::Body, prev, plen), Pos::new(StoryRef::Body, path.clone(), len));
        let r = on_range(s, &a, &b, "text.delete", json!({}));
        note(if paths(s).len() < before { Edit::DeletePara { at: path.clone(), to: dest, off: plen } } else { Edit::Reset });
        return r;
    }
    // The only paragraph: its text goes; a document always has one paragraph.
    delete(s, &Pos::new(StoryRef::Body, path.clone(), 0), &Pos::new(StoryRef::Body, path.clone(), len))
}

/// `select(mode)`: the whole range (`Select`, the default), or the caret at its `Start` or `End`.
fn select_mode(s: &mut Session, a: &Pos, b: &Pos, args: &[Value]) -> R<()> {
    match location(args, 0, "select").as_str() {
        "select" => select(s, a, b),
        "start" => select(s, a, a),
        "end" => select(s, b, b),
        other => Err(invalid(format!("select takes Select, Start or End, not `{other}`"))),
    }
}

fn location(args: &[Value], i: usize, default: &str) -> String {
    args.get(i).and_then(Value::as_str).unwrap_or(default).to_ascii_lowercase()
}

fn search(s: &Session, text: &str, opts: &Value) -> R<Value> {
    if text.is_empty() || text.len() > 255 {
        return Err(invalid("search text is 1 to 255 characters"));
    }
    let match_case = opts.get("matchCase").and_then(Value::as_bool).unwrap_or(false);
    let whole = opts.get("matchWholeWord").and_then(Value::as_bool).unwrap_or(false);
    // Fold one character at a time: unlike whole-string lowercasing this is independent of the
    // surrounding text (final sigma), and its byte length may differ from the original character
    // (#8297). Final sigma and medial sigma are one letter here.
    let fold_char = |c: char| c.to_lowercase().map(|c| if c == 'ς' { 'σ' } else { c });
    let needle: Vec<char> = if match_case { text.chars().collect() } else { text.chars().flat_map(fold_char).collect() };
    let m = needle.len();
    // KMP prefix table: the scan over a folded paragraph stays linear even when a long needle
    // nearly matches at every candidate (#8297).
    let mut pi = vec![0usize; m];
    let mut k = 0;
    for i in 1..m {
        while k > 0 && needle[i] != needle[k] {
            k = pi[k - 1];
        }
        if needle[i] == needle[k] {
            k += 1;
        }
        pi[i] = k;
    }
    let mut items = Vec::new();
    let push_item = |items: &mut Vec<Value>, hay: &str, path: &Path, a: usize, b: usize| -> bool {
        let boundary = |i: usize| hay.get(..i).and_then(|h| h.chars().last()).is_none_or(|c| !c.is_alphanumeric());
        let after = hay.get(b..).and_then(|h| h.chars().next()).is_none_or(|c| !c.is_alphanumeric());
        if hay.is_char_boundary(b) && (!whole || (boundary(a) && after)) {
            let (pa, pb) = (Pos::new(StoryRef::Body, path.clone(), a), Pos::new(StoryRef::Body, path.clone(), b));
            items.push(json!({"id": range_id(&pa, &pb), "text": hay.get(a..b).unwrap_or("")}));
            return items.len() >= MAX_ITEMS;
        }
        false
    };
    for path in paths(s) {
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        let hay = &p.text;
        // Stream the folded characters through KMP with only the last `m` source spans kept, so a
        // long paragraph is never copied into per-character vectors (#8297).
        let mut spans: std::collections::VecDeque<(usize, usize)> = std::collections::VecDeque::with_capacity(m);
        let mut before: Option<(usize, usize)> = None;
        let mut j = 0usize;
        let mut folded = 0usize;
        // A match waits for the next folded character (or the paragraph's end) to know whether it
        // ends on a whole source character: (a, b, starts_char, last char's source start).
        let mut pending: Option<(usize, usize, bool, usize)> = None;
        macro_rules! feed {
            ($fc:expr, $i:expr, $end:expr) => {{
                if let Some((a, b, starts_char, last_from)) = pending.take() {
                    if $i != last_from && starts_char && push_item(&mut items, hay, &path, a, b) {
                        return Ok(json!({"items": items}));
                    }
                }
                if spans.len() == m {
                    before = spans.pop_front();
                }
                spans.push_back(($i, $end));
                folded += 1;
                while j > 0 && $fc != needle[j] {
                    j = pi[j - 1];
                }
                if $fc == needle[j] {
                    j += 1;
                }
                if j == m {
                    // A match starts and ends on whole source characters, as folding one source
                    // character at a time does: one inside a multi-character fold is not a match.
                    let first = spans.front().copied().unwrap_or(($i, $end));
                    let starts_char = folded == m || before.is_some_and(|(f, _)| f != first.0);
                    pending = Some((first.0, $end, starts_char, $i));
                    j = pi[j - 1];
                }
            }};
        }
        for (i, c) in hay.char_indices() {
            let end = i + c.len_utf8();
            if match_case {
                feed!(c, i, end);
            } else {
                for fc in fold_char(c) {
                    feed!(fc, i, end);
                }
            }
        }
        if let Some((a, b, starts_char, _)) = pending.take()
            && starts_char
            && push_item(&mut items, hay, &path, a, b)
        {
            return Ok(json!({"items": items}));
        }
    }
    Ok(json!({"items": items}))
}

fn call(s: &mut Session, addin: &str, obj: &Obj, method: &str, args: &[Value]) -> R<Value> {
    let text_arg = || args.first().and_then(Value::as_str).map(str::to_string).ok_or_else(|| invalid(format!("{method} needs text")));
    match (obj, method) {
        // The file write is deferred until the whole sync has succeeded: `call` runs inside the
        // batch, and a later failure must not leave the rejected edits on disk (#8297).
        (Obj::Document, "save") => Ok(Value::Null),
        (Obj::Document, "getSelectedData") => Ok(json!(s.selected_text())),
        (Obj::Document, "setSelectedData") => {
            let text = match args.first() {
                Some(Value::String(t)) => t.clone(),
                Some(Value::Array(rows)) => rows
                    .iter()
                    .map(|r| {
                        r.as_array()
                            .map(|c| c.iter().map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())).collect::<Vec<_>>().join("\t"))
                            .unwrap_or_default()
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
                Some(v) => v.to_string(),
                None => String::new(),
            };
            // An empty write clears a nonempty selection and leaves a collapsed selection alone:
            // `edit.pasteText` refuses empty text as an empty clipboard (#8297).
            if text.is_empty() {
                let (a, b) = s.sel.ordered();
                if a != b {
                    on_range(s, &a, &b, "text.delete", json!({}))?;
                    if a.story == StoryRef::Body && b.story == StoryRef::Body {
                        note(Edit::Reset);
                    }
                }
                return Ok(Value::Null);
            }
            let mut before = s.sel.clone();
            if let Some(r) = s.doc.control_at(&before.anchor)
                && r.control.showing_placeholder
                && r.contains(&before.anchor)
                && r.contains(&before.focus)
            {
                before = crate::Selection { anchor: r.content_start(), focus: r.end.clone() };
            }
            let body = before.anchor.story == StoryRef::Body && before.focus.story == StoryRef::Body;
            let paste_at = if before.anchor == before.focus { s.doc.past_field_ends(&before.anchor) } else { before.anchor.clone() };
            let had_break = text.contains(['\n', '\r', '\u{2029}']);
            run(s, "edit.pasteText", json!({"text": text}))?;
            if body {
                let (a, b) = (before.anchor.clone().min(before.focus.clone()), before.anchor.clone().max(before.focus.clone()));
                if had_break || a != b || a.path != b.path {
                    // A replacement (or a new paragraph) can make an earlier range name different
                    // text; reject it rather than shifting only its endpoints (#8297).
                    note(Edit::Reset);
                } else {
                    let start = if before.anchor == before.focus && s.sel.focus.path == paste_at.path && s.sel.focus.off >= text.len() {
                        Pos { off: s.sel.focus.off - text.len(), ..s.sel.focus.clone() }
                    } else {
                        paste_at
                    };
                    note(Edit::Text(start.path, start.off, text.len() as isize));
                }
            }
            Ok(Value::Null)
        }
        (Obj::Body, "insertText") => {
            let text = text_arg()?;
            let (a, b) = body_range(s);
            match location(args, 1, "end").as_str() {
                "start" => insert_text(s, &a, &a, &text),
                "end" => insert_text(s, &b, &b, &text),
                "replace" => insert_text(s, &a, &b, &text),
                other => Err(invalid(format!("Body.insertText takes Start, End or Replace, not `{other}`"))),
            }
        }
        (Obj::Body, "insertParagraph") => {
            let text = text_arg()?;
            let all = paths(s);
            match location(args, 1, "end").as_str() {
                "start" => insert_paragraph(s, &all.first().cloned().unwrap_or_else(|| Path::top(0)), &text, false),
                "end" => insert_paragraph(s, &all.last().cloned().unwrap_or_else(|| Path::top(0)), &text, true),
                other => Err(invalid(format!("Body.insertParagraph takes Start or End, not `{other}`"))),
            }
        }
        (Obj::Body, "insertBreak") => {
            let (a, b) = body_range(s);
            let kind = location(args, 0, "page");
            match location(args, 1, "end").as_str() {
                "start" => insert_break(s, &a, &kind),
                "end" => insert_break(s, &b, &kind),
                other => Err(invalid(format!("Body.insertBreak takes Start or End, not `{other}`"))),
            }
        }
        (Obj::Paragraph(path), "insertBreak") => {
            let (a, b) = para_range(s, path);
            let kind = location(args, 0, "page");
            match location(args, 1, "after").as_str() {
                "before" => insert_break(s, &a, &kind),
                "after" => insert_break(s, &b, &kind),
                other => Err(invalid(format!("Paragraph.insertBreak takes Before or After, not `{other}`"))),
            }
        }
        (Obj::Range(a, b), "insertBreak") => {
            let kind = location(args, 0, "page");
            match location(args, 1, "after").as_str() {
                "before" | "start" => insert_break(s, a, &kind),
                "after" | "end" => insert_break(s, b, &kind),
                other => Err(invalid(format!("Range.insertBreak takes Before or After, not `{other}`"))),
            }
        }
        (Obj::Body, "clear") => {
            let (a, b) = body_range(s);
            delete(s, &a, &b)?;
            Ok(Value::Null)
        }
        (Obj::Body, "search") => search(s, &text_arg()?, args.get(1).unwrap_or(&Value::Null)),
        (Obj::Paragraph(path), "insertText") => {
            let text = text_arg()?;
            let (a, b) = para_range(s, path);
            match location(args, 1, "end").as_str() {
                "start" => insert_text(s, &a, &a, &text),
                "end" => insert_text(s, &b, &b, &text),
                "replace" => insert_text(s, &a, &b, &text),
                other => Err(invalid(format!("Paragraph.insertText takes Start, End or Replace, not `{other}`"))),
            }
        }
        (Obj::Paragraph(path), "insertParagraph") => {
            let text = text_arg()?;
            match location(args, 1, "after").as_str() {
                "before" => insert_paragraph(s, path, &text, false),
                "after" => insert_paragraph(s, path, &text, true),
                other => Err(invalid(format!("Paragraph.insertParagraph takes Before or After, not `{other}`"))),
            }
        }
        (Obj::Paragraph(path), "delete") => {
            delete_paragraph(s, path)?;
            Ok(Value::Null)
        }
        (Obj::Paragraph(path), "select") => {
            let (a, b) = para_range(s, path);
            select_mode(s, &a, &b, args)?;
            Ok(Value::Null)
        }
        (Obj::Range(a, b), "insertText") => {
            let text = text_arg()?;
            match location(args, 1, "replace").as_str() {
                "start" | "before" => insert_text(s, a, a, &text),
                "end" | "after" => insert_text(s, b, b, &text),
                "replace" => insert_text(s, a, b, &text),
                other => Err(invalid(format!("Range.insertText takes Start, End, Before, After or Replace, not `{other}`"))),
            }
        }
        (Obj::Range(a, b), "insertParagraph") => {
            let text = text_arg()?;
            match location(args, 1, "after").as_str() {
                "before" => insert_paragraph(s, &a.path, &text, false),
                "after" => insert_paragraph(s, &b.path, &text, true),
                other => Err(invalid(format!("Range.insertParagraph takes Before or After, not `{other}`"))),
            }
        }
        (Obj::Range(a, b), "delete") => {
            delete(s, a, b)?;
            Ok(Value::Null)
        }
        (Obj::Range(a, b), "select") => {
            select_mode(s, a, b, args)?;
            Ok(Value::Null)
        }
        (Obj::Settings, "save") => {
            let all = args.first().cloned().filter(Value::is_object).ok_or_else(|| invalid("settings are an object"))?;
            if all.to_string().len() > 2 << 20 {
                return Err(invalid("settings are limited to 2 MB"));
            }
            let key = (s.document_id(), addin.to_string());
            let mut store = match settings_store().lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            store.insert(key, all);
            Ok(Value::Null)
        }
        (o, m) => Err(OfficeError("NotImplemented", format!("{}.{m}() isn't supported yet", name(o)))),
    }
}

/// The CSS named colours (CSS Color Module Level 4: 148 names, `grey` spellings included), as
/// `RRGGBB`.
const CSS_COLORS: &[(&str, &str)] = &[
    ("aliceblue", "F0F8FF"),
    ("antiquewhite", "FAEBD7"),
    ("aqua", "00FFFF"),
    ("aquamarine", "7FFFD4"),
    ("azure", "F0FFFF"),
    ("beige", "F5F5DC"),
    ("bisque", "FFE4C4"),
    ("black", "000000"),
    ("blanchedalmond", "FFEBCD"),
    ("blue", "0000FF"),
    ("blueviolet", "8A2BE2"),
    ("brown", "A52A2A"),
    ("burlywood", "DEB887"),
    ("cadetblue", "5F9EA0"),
    ("chartreuse", "7FFF00"),
    ("chocolate", "D2691E"),
    ("coral", "FF7F50"),
    ("cornflowerblue", "6495ED"),
    ("cornsilk", "FFF8DC"),
    ("crimson", "DC143C"),
    ("cyan", "00FFFF"),
    ("darkblue", "00008B"),
    ("darkcyan", "008B8B"),
    ("darkgoldenrod", "B8860B"),
    ("darkgray", "A9A9A9"),
    ("darkgreen", "006400"),
    ("darkgrey", "A9A9A9"),
    ("darkkhaki", "BDB76B"),
    ("darkmagenta", "8B008B"),
    ("darkolivegreen", "556B2F"),
    ("darkorange", "FF8C00"),
    ("darkorchid", "9932CC"),
    ("darkred", "8B0000"),
    ("darksalmon", "E9967A"),
    ("darkseagreen", "8FBC8F"),
    ("darkslateblue", "483D8B"),
    ("darkslategray", "2F4F4F"),
    ("darkslategrey", "2F4F4F"),
    ("darkturquoise", "00CED1"),
    ("darkviolet", "9400D3"),
    ("deeppink", "FF1493"),
    ("deepskyblue", "00BFFF"),
    ("dimgray", "696969"),
    ("dimgrey", "696969"),
    ("dodgerblue", "1E90FF"),
    ("firebrick", "B22222"),
    ("floralwhite", "FFFAF0"),
    ("forestgreen", "228B22"),
    ("fuchsia", "FF00FF"),
    ("gainsboro", "DCDCDC"),
    ("ghostwhite", "F8F8FF"),
    ("gold", "FFD700"),
    ("goldenrod", "DAA520"),
    ("gray", "808080"),
    ("green", "008000"),
    ("greenyellow", "ADFF2F"),
    ("grey", "808080"),
    ("honeydew", "F0FFF0"),
    ("hotpink", "FF69B4"),
    ("indianred", "CD5C5C"),
    ("indigo", "4B0082"),
    ("ivory", "FFFFF0"),
    ("khaki", "F0E68C"),
    ("lavender", "E6E6FA"),
    ("lavenderblush", "FFF0F5"),
    ("lawngreen", "7CFC00"),
    ("lemonchiffon", "FFFACD"),
    ("lightblue", "ADD8E6"),
    ("lightcoral", "F08080"),
    ("lightcyan", "E0FFFF"),
    ("lightgoldenrodyellow", "FAFAD2"),
    ("lightgray", "D3D3D3"),
    ("lightgreen", "90EE90"),
    ("lightgrey", "D3D3D3"),
    ("lightpink", "FFB6C1"),
    ("lightsalmon", "FFA07A"),
    ("lightseagreen", "20B2AA"),
    ("lightskyblue", "87CEFA"),
    ("lightslategray", "778899"),
    ("lightslategrey", "778899"),
    ("lightsteelblue", "B0C4DE"),
    ("lightyellow", "FFFFE0"),
    ("lime", "00FF00"),
    ("limegreen", "32CD32"),
    ("linen", "FAF0E6"),
    ("magenta", "FF00FF"),
    ("maroon", "800000"),
    ("mediumaquamarine", "66CDAA"),
    ("mediumblue", "0000CD"),
    ("mediumorchid", "BA55D3"),
    ("mediumpurple", "9370DB"),
    ("mediumseagreen", "3CB371"),
    ("mediumslateblue", "7B68EE"),
    ("mediumspringgreen", "00FA9A"),
    ("mediumturquoise", "48D1CC"),
    ("mediumvioletred", "C71585"),
    ("midnightblue", "191970"),
    ("mintcream", "F5FFFA"),
    ("mistyrose", "FFE4E1"),
    ("moccasin", "FFE4B5"),
    ("navajowhite", "FFDEAD"),
    ("navy", "000080"),
    ("oldlace", "FDF5E6"),
    ("olive", "808000"),
    ("olivedrab", "6B8E23"),
    ("orange", "FFA500"),
    ("orangered", "FF4500"),
    ("orchid", "DA70D6"),
    ("palegoldenrod", "EEE8AA"),
    ("palegreen", "98FB98"),
    ("paleturquoise", "AFEEEE"),
    ("palevioletred", "DB7093"),
    ("papayawhip", "FFEFD5"),
    ("peachpuff", "FFDAB9"),
    ("peru", "CD853F"),
    ("pink", "FFC0CB"),
    ("plum", "DDA0DD"),
    ("powderblue", "B0E0E6"),
    ("purple", "800080"),
    ("rebeccapurple", "663399"),
    ("red", "FF0000"),
    ("rosybrown", "BC8F8F"),
    ("royalblue", "4169E1"),
    ("saddlebrown", "8B4513"),
    ("salmon", "FA8072"),
    ("sandybrown", "F4A460"),
    ("seagreen", "2E8B57"),
    ("seashell", "FFF5EE"),
    ("sienna", "A0522D"),
    ("silver", "C0C0C0"),
    ("skyblue", "87CEEB"),
    ("slateblue", "6A5ACD"),
    ("slategray", "708090"),
    ("slategrey", "708090"),
    ("snow", "FFFAFA"),
    ("springgreen", "00FF7F"),
    ("steelblue", "4682B4"),
    ("tan", "D2B48C"),
    ("teal", "008080"),
    ("thistle", "D8BFD8"),
    ("tomato", "FF6347"),
    ("turquoise", "40E0D0"),
    ("violet", "EE82EE"),
    ("wheat", "F5DEB3"),
    ("white", "FFFFFF"),
    ("whitesmoke", "F5F5F5"),
    ("yellow", "FFFF00"),
    ("yellowgreen", "9ACD32"),
];

#[cfg(test)]
mod tests;
