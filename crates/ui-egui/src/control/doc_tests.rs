//! The control channel's `doc`: methods addressed to an open document that isn't the active one.

use serde_json::{Value, json};
use wordcraft_engine::Session;

use craft::automation::control::{ControlRequest, Reply};
use craft::behavior::Selection;
use craft::review::ThreadId;

use super::handle;
use crate::{Services, WordApp};

fn app() -> WordApp {
    WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default())
}

/// Send one request the way the control channel does and return the reply.
fn send(a: &mut WordApp, method: &str, params: Value) -> Value {
    let ctx = crate::test_harness::context();
    let (req, _reply) = ControlRequest::new(method, params);
    match handle(a, &ctx, &req) {
        Reply::Done(v) => v,
        _ => json!({"ok": false, "error": "not a reply"}),
    }
}

fn exec(a: &mut WordApp, command: &str, params: Value) -> Value {
    send(a, "engine.execute", json!({"command": command, "params": params}))
}

fn body(a: &WordApp) -> String {
    a.session.doc.plain_text(wordcraft_doc::StoryRef::Body)
}

/// Two documents, the first typed in and parked behind the second: (first, second).
fn two_documents(a: &mut WordApp) -> (u64, u64) {
    let first = a.session.document_id();
    assert_eq!(exec(a, "text.insert", json!({"text": "First"}))["ok"], true);
    assert_eq!(exec(a, "file.new", json!({}))["ok"], true);
    let second = a.session.document_id();
    assert_ne!(first, second);
    assert_eq!(exec(a, "text.insert", json!({"text": "Second"}))["ok"], true);
    (first, second)
}

/// W1: `doc` sends a command, an inspection or a render to a document in the background; the
/// window's document stays active and unchanged, and an id that names no open document is an
/// error.
#[test]
fn methods_address_an_open_document_by_id() {
    let mut a = app();
    let (first, second) = two_documents(&mut a);

    let r = send(&mut a, "engine.execute", json!({"command": "text.insert", "params": {"text": " more"}, "doc": first}));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(a.session.document_id(), second);
    assert_eq!(body(&a).trim(), "Second");
    let r = send(&mut a, "document.inspect", json!({"doc": first}));
    assert_eq!(r["result"]["blocks"][0]["text"], "First more", "{r}");
    let r = send(&mut a, "ui.render", json!({"doc": first, "scale": 0.2}));
    assert!(r["result"]["png"].as_str().is_some_and(|p| !p.is_empty()), "{r}");
    // The active document's own id works like no `doc` at all.
    let r = send(&mut a, "engine.execute", json!({"command": "text.insert", "params": {"text": "!"}, "doc": second}));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(body(&a).trim(), "Second!");

    let r = send(&mut a, "ui.inspect", json!({}));
    assert_eq!(r["result"]["document"], second, "{r}");
    let ids: Vec<u64> = r["result"]["documents"].as_array().into_iter().flatten().filter_map(|d| d["id"].as_u64()).collect();
    assert_eq!(ids, vec![first, second]);

    // Window commands need the document on screen.
    let r = send(&mut a, "engine.execute", json!({"command": "ui.tab", "params": {"value": "insert"}, "doc": first}));
    assert_eq!(r["ok"], false, "{r}");

    for bad in [json!(u64::MAX), json!(-1), json!("1"), json!(first.to_string()), json!(1.5), json!(1e300), json!({}), json!([first])] {
        for (method, params) in [
            ("engine.execute", json!({"command": "text.insert", "params": {"text": "x"}, "doc": bad})),
            ("document.inspect", json!({"doc": bad})),
            ("ui.render", json!({"doc": bad})),
        ] {
            let r = send(&mut a, method, params);
            assert_eq!(r["ok"], false, "{method} with doc {bad}: {r}");
        }
    }
    assert_eq!(a.session.document_id(), second);
    assert_eq!(body(&a).trim(), "Second!");
    let r = send(&mut a, "document.inspect", json!({"doc": first}));
    assert_eq!(r["result"]["blocks"][0]["text"], "First more", "{r}");
}

/// A request to a document in the background, also one that only reads, leaves the shape picked in the active document's
/// drawing canvas picked: Delete takes the shape and not the whole canvas (#11742).
#[test]
fn a_request_to_a_background_document_keeps_the_picked_canvas_shape() {
    let requests = [("engine.execute", json!({"command": "text.insert", "params": {"text": " more"}})), ("document.inspect", json!({}))];
    for (method, mut request) in requests {
        let mut a = app();
        let (first, _) = two_documents(&mut a);
        for (command, params) in [
            ("insert.canvas", json!({})),
            ("insert.shape", json!({"kind": "rectangle"})),
            ("insert.shape", json!({"kind": "ellipse"})),
            ("select.member", json!({"index": 0})),
        ] {
            assert_eq!(exec(&mut a, command, params)["ok"], true, "{command}");
        }
        request["doc"] = json!(first);
        let r = send(&mut a, method, request);
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(exec(&mut a, "text.delete", json!({}))["ok"], true);
        let left = exec(&mut a, "canvas.member", json!({}));
        assert_eq!(left["result"]["members"].as_array().map(Vec::len), Some(1), "{method}: {left}");
    }
}

/// A control command resolving a parked thread writes that document's comment and reply drafts first (#9335).
#[test]
fn resolving_an_addressed_comment_saves_its_parked_drafts() {
    let mut a = app();
    let (first, second) = two_documents(&mut a);
    assert_eq!(exec(&mut a, "view.switchWindows", json!({"id": first}))["ok"], true);
    let comment = exec(&mut a, "review.newComment", json!({"text": "Original comment"}));
    let id = comment["result"]["id"].as_u64().expect("a comment was added");
    let thread = ThreadId(id);
    crate::panes::set_comment_draft(&mut a, id.try_into().unwrap(), "Edited comment".into());
    a.canvas.comments.selected = Selection::single(thread);
    a.canvas.comments.reply = "New reply".into();
    assert_eq!(exec(&mut a, "view.switchWindows", json!({"id": second}))["ok"], true);
    assert!(a.document_has_comment_drafts(first));

    let r = send(&mut a, "engine.execute", json!({"command": "review.resolveComment", "params": {"id": id}, "doc": first}));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(a.session.document_id(), second);
    assert_eq!(body(&a).trim(), "Second");
    let r = send(&mut a, "engine.execute", json!({"command": "review.comments", "doc": first}));
    let comments = r["result"].as_array().expect("the parked document's comments");
    assert_eq!(comments[0]["text"], "Edited comment");
    assert_eq!(comments[1]["text"], "New reply");
    assert_eq!(comments[1]["parent"], id);
    assert!(comments.iter().all(|c| c["resolved"] == true));
    assert!(!a.document_has_comment_drafts(first));
}

/// Both hosts retire an unchanged edit and a blank reply without adding undo steps (#9400).
#[test]
fn resolving_discards_no_op_drafts_in_shown_and_parked_documents() {
    for parked in [false, true] {
        let mut a = app();
        let (first, second) = two_documents(&mut a);
        let created = exec(&mut a, "review.newComment", json!({"text": "Original"}));
        let id = created["result"]["id"].as_u64().unwrap();
        let before = a.session.undo_depth();
        crate::panes::set_comment_draft(&mut a, id.try_into().unwrap(), "Original".into());
        a.canvas.comments.selected = Selection::single(ThreadId(id));
        a.canvas.comments.reply = " \t ".into();
        if parked {
            assert_eq!(exec(&mut a, "view.switchWindows", json!({"id": first}))["ok"], true);
        }
        assert!(a.document_has_comment_drafts(second));
        let r = send(&mut a, "engine.execute", json!({"command": "review.resolveComment", "params": {"id": id}, "doc": second}));
        assert_eq!(r["ok"], true, "{r}");
        assert!(!a.document_has_comment_drafts(second));
        if parked {
            assert_eq!(exec(&mut a, "view.switchWindows", json!({"id": second}))["ok"], true);
        }
        assert_eq!(a.session.doc.comments.len(), 1);
        assert_eq!(a.session.undo_depth(), before + 1, "only Resolve adds an undo step");
    }
}

/// A control command resolving one parked thread leaves that document's drafts in another thread alone (#9390).
#[test]
fn resolving_an_addressed_comment_leaves_another_threads_parked_drafts() {
    let mut a = app();
    let (first, second) = two_documents(&mut a);
    assert_eq!(exec(&mut a, "view.switchWindows", json!({"id": first}))["ok"], true);
    let resolved = exec(&mut a, "review.newComment", json!({"text": "Resolved comment"}))["result"]["id"].as_u64().expect("a comment was added");
    let other = exec(&mut a, "review.newComment", json!({"text": "Other comment"}))["result"]["id"].as_u64().expect("a comment was added");
    crate::panes::set_comment_draft(&mut a, other.try_into().unwrap(), "Edited comment".into());
    a.canvas.comments.selected = Selection::single(ThreadId(other));
    a.canvas.comments.reply = "Half a reply".into();
    assert_eq!(exec(&mut a, "view.switchWindows", json!({"id": second}))["ok"], true);

    let r = send(&mut a, "engine.execute", json!({"command": "review.resolveComment", "params": {"id": resolved}, "doc": first}));
    assert_eq!(r["ok"], true, "{r}");
    let r = send(&mut a, "engine.execute", json!({"command": "review.comments", "doc": first}));
    let comments = r["result"].as_array().expect("the parked document's comments");
    assert_eq!(comments.len(), 2, "no reply was posted: {r}");
    let other = comments.iter().find(|c| c["id"] == other).expect("the other comment");
    assert_eq!(other["text"], "Other comment");
    assert_ne!(other["resolved"], true);
    assert!(a.document_has_comment_drafts(first));
}

/// The existing parked Resolve preflight saves new edits on open comments. A draft whose
/// comment became resolved through parked Undo waits for Reopen, without touching the window's document.
#[test]
fn parked_undo_cannot_write_a_draft_into_a_resolved_comment() {
    let mut a = app();
    let (first, second) = two_documents(&mut a);
    assert_eq!(exec(&mut a, "view.switchWindows", json!({"id": first}))["ok"], true);
    let comment = exec(&mut a, "review.newComment", json!({"text": "Original comment"}));
    let id = comment["result"]["id"].as_u64().expect("a comment was added");
    let resolve = |a: &mut WordApp, value| {
        send(a, "engine.execute", json!({"command": "review.resolveComment", "params": {"id": id, "value": value}, "doc": first}))
    };
    assert_eq!(resolve(&mut a, true)["ok"], true);
    assert_eq!(resolve(&mut a, false)["ok"], true);
    crate::panes::set_comment_draft(&mut a, id.try_into().unwrap(), "Pending parked draft".into());
    assert_eq!(exec(&mut a, "view.switchWindows", json!({"id": second}))["ok"], true);
    let undo = send(&mut a, "engine.execute", json!({"command": "edit.undo", "doc": first}));
    assert_eq!(undo["ok"], true, "{undo}");
    assert_eq!(resolve(&mut a, true)["ok"], true);
    let r = send(&mut a, "engine.execute", json!({"command": "review.comments", "doc": first}));
    assert_eq!(r["result"][0]["text"], "Original comment");
    assert_eq!(r["result"][0]["resolved"], true);
    assert!(a.document_has_comment_drafts(first));
    assert!(!a.document_has_comment_drafts(second));
    assert_eq!(a.session.document_id(), second);
    assert_eq!(body(&a).trim(), "Second");

    assert_eq!(exec(&mut a, "view.switchWindows", json!({"id": first}))["ok"], true);
    assert_eq!(a.canvas.comment_draft_id, Some(id.try_into().unwrap()));
    assert_eq!(a.canvas.comments.editing.as_ref().unwrap().2, "Pending parked draft");
    assert_eq!(exec(&mut a, "view.switchWindows", json!({"id": second}))["ok"], true);

    assert_eq!(resolve(&mut a, false)["ok"], true);
    assert!(a.document_has_comment_drafts(first));
    // The next ordinary Resolve can now save the edit.
    assert_eq!(resolve(&mut a, true)["ok"], true);
    let r = send(&mut a, "engine.execute", json!({"command": "review.comments", "doc": first}));
    assert_eq!(r["result"][0]["text"], "Pending parked draft");
    assert_eq!(r["result"][0]["resolved"], true);
    assert!(!a.document_has_comment_drafts(first));
    assert_eq!(a.session.document_id(), second);
}

/// Undo can remove the drafted reply while its document is parked and reuse its ID later.
#[test]
fn parked_undo_clears_a_reply_draft_before_its_id_is_reused() {
    let mut a = app();
    let (first, second) = two_documents(&mut a);
    let addressed = |a: &mut WordApp, command, params| send(a, "engine.execute", json!({"command": command, "params": params, "doc": first}));
    assert_eq!(exec(&mut a, "view.switchWindows", json!({"id": first}))["ok"], true);
    let root = addressed(&mut a, "review.newComment", json!({"text": "Root"}))["result"]["id"].as_u64().unwrap();
    let reply = |a: &mut WordApp, text| addressed(a, "review.reply", json!({"id": root, "text": text}))["result"]["id"].as_u64().unwrap();
    reply(&mut a, "Earlier reply");
    let removed = reply(&mut a, "Drafted reply");
    crate::panes::set_comment_draft(&mut a, removed.try_into().unwrap(), "Unsaved edit".into());
    assert_eq!(exec(&mut a, "view.switchWindows", json!({"id": second}))["ok"], true);

    assert_eq!(addressed(&mut a, "edit.undo", json!({}))["ok"], true);
    assert!(!a.document_has_comment_drafts(first), "the original reply has disappeared");
    assert_eq!(reply(&mut a, "New reply"), removed, "the engine reused the old ID");
    assert_eq!(addressed(&mut a, "review.resolveComment", json!({"id": root}))["ok"], true);
    let list = addressed(&mut a, "review.comments", json!({}));
    assert_eq!(list["result"][1]["text"], "Earlier reply");
    assert_eq!(list["result"][2]["text"], "New reply");
    assert_eq!(a.session.document_id(), second);
}

/// W1: `file.close` addressed to a document in the background refuses its unsaved changes
/// unless forced (only a boolean true), as it does for the window's document (#1268), and closes
/// only that document.
#[test]
fn closing_an_addressed_document_keeps_unsaved_work_unless_forced() {
    let mut a = app();
    let (first, second) = two_documents(&mut a);

    for params in [json!({}), json!({"force": "true"}), json!({"force": 1})] {
        let r = send(&mut a, "engine.execute", json!({"command": "file.close", "params": params, "doc": first}));
        assert_eq!(r["ok"], false, "{r}");
        let e = r["error"].as_str().unwrap_or("");
        assert!(e.contains("unsaved") && e.contains("force"), "{e}");
        assert!(a.session.is_open(first));
    }

    let r = send(&mut a, "engine.execute", json!({"command": "file.close", "params": {"force": true}, "doc": first}));
    assert_eq!(r["ok"], true, "{r}");
    assert!(!a.session.is_open(first));
    assert_eq!(a.session.document_id(), second);
    assert!(a.has_document() && !a.quit_requested);
    assert_eq!(body(&a).trim(), "Second");
    let r = send(&mut a, "engine.execute", json!({"command": "text.insert", "params": {"text": "x"}, "doc": first}));
    assert_eq!(r["ok"], false, "a closed document can't be addressed: {r}");

    // A document without unsaved changes closes at once.
    assert_eq!(exec(&mut a, "file.new", json!({}))["ok"], true);
    let clean = a.session.document_id();
    assert_eq!(exec(&mut a, "file.new", json!({}))["ok"], true);
    let active = a.session.document_id();
    let r = send(&mut a, "engine.execute", json!({"command": "file.close", "doc": clean}));
    assert_eq!(r["ok"], true, "{r}");
    assert!(!a.session.is_open(clean) && a.session.is_open(second));
    assert_eq!(a.session.document_id(), active);
}

/// #6266: `ui.render` draws tracked changes in the Track Changes Options colours, as the page
/// on screen does, for the active document and for one addressed by `doc`.
#[test]
fn render_uses_the_track_changes_colours() {
    let mut a = app();
    let first = a.session.document_id();
    assert_eq!(exec(&mut a, "text.insert", json!({"text": "Plain "}))["ok"], true);
    assert_eq!(exec(&mut a, "review.trackChanges", json!({"value": true}))["ok"], true);
    assert_eq!(exec(&mut a, "text.insert", json!({"text": "Inserted while tracking"}))["ok"], true);
    let render = |a: &mut WordApp, colour: &str, doc: Option<u64>| {
        assert_eq!(exec(a, "review.trackingOptions", json!({"insertColor": colour}))["ok"], true);
        let mut params = json!({"scale": 1.0});
        if let Some(doc) = doc {
            params["doc"] = json!(doc);
        }
        let r = send(a, "ui.render", params);
        r["result"]["png"].as_str().unwrap_or_else(|| panic!("{r}")).to_string()
    };
    let green = render(&mut a, "00A000", None);
    let red = render(&mut a, "C00000", None);
    assert!(green != red, "the insertion colour reaches the rendered page");

    assert_eq!(exec(&mut a, "file.new", json!({}))["ok"], true);
    let green = render(&mut a, "00A000", Some(first));
    let red = render(&mut a, "C00000", Some(first));
    assert!(green != red, "a document in the background takes the colours too");
}

/// #6266 review: `ui.render` without a path draws `export_layout`, which hides deletions when
/// Track Changes Options say Hidden or Insertions and Deletions off. Neither leaves a blank gap
/// where the deleted word sat: with margin change bars off (`changedLines: "none"` for Hidden,
/// which otherwise keeps its change bar, and `insertionsDeletions: false`), both match rendering
/// the text without the deleted word.
#[test]
fn render_never_leaves_a_gap_for_hidden_deletions() {
    let render = |a: &mut WordApp| {
        let r = send(a, "ui.render", json!({"scale": 1.0}));
        r["result"]["png"].as_str().unwrap_or_else(|| panic!("{r}")).to_string()
    };

    let mut clean = app();
    assert_eq!(exec(&mut clean, "document.setText", json!({"text": "Plain tail"}))["ok"], true);
    let plain = render(&mut clean);

    let mut a = app();
    assert_eq!(exec(&mut a, "document.setText", json!({"text": "Plain gone tail"}))["ok"], true);
    assert_eq!(exec(&mut a, "review.trackChanges", json!({"value": true}))["ok"], true);
    let word = json!({"anchor": {"block": 0, "off": 6}, "focus": {"block": 0, "off": 11}});
    assert_eq!(exec(&mut a, "select.range", word)["ok"], true);
    assert_eq!(exec(&mut a, "text.delete", json!({}))["ok"], true);

    assert_eq!(exec(&mut a, "review.trackingOptions", json!({"deleteMark": "strikethrough", "insertionsDeletions": true}))["ok"], true);
    let struck = render(&mut a);
    assert!(struck != plain, "strikethrough draws the deleted word");

    assert_eq!(exec(&mut a, "review.trackingOptions", json!({"deleteMark": "hidden", "changedLines": "none"}))["ok"], true);
    let hidden = render(&mut a);
    assert!(hidden == plain, "Deletions = Hidden omits the deleted word with no gap");

    assert_eq!(
        exec(&mut a, "review.trackingOptions", json!({"deleteMark": "strikethrough", "insertionsDeletions": false, "changedLines": "outside"}))["ok"],
        true
    );
    let off = render(&mut a);
    assert!(off == plain, "Insertions and Deletions off omits the deleted word with no gap");
}

/// #9666: a refused `review.resolveComment` addressed to a parked document must not flush its
/// pending comment drafts or push undo steps.
#[test]
fn refused_resolve_comment_on_parked_document_leaves_drafts_alone() {
    let mut a = app();
    assert_eq!(exec(&mut a, "document.setText", json!({"text": "Alpha\n\nBeta"}))["ok"], true);
    assert_eq!(exec(&mut a, "select.text", json!({"text": "Alpha"}))["ok"], true);
    let created = exec(&mut a, "review.newComment", json!({"text": "Original."}));
    assert_eq!(created["ok"], true, "{created}");
    let id = *a.session.doc.comments.keys().next().expect("comment id");
    assert_eq!(exec(&mut a, "select.text", json!({"text": "Beta"}))["ok"], true);
    let first = a.session.document_id();
    assert_eq!(exec(&mut a, "file.new", json!({}))["ok"], true);
    let _second = a.session.document_id();

    let undo_before = a.session.with_document(first, |s| Ok::<_, String>(s.undo_depth())).unwrap().unwrap();
    let parked = a.parked.get_mut(&first).expect("first document parked");
    let thread = craft::review::ThreadId(u64::from(id));
    parked.comments.editing = Some((thread, 0, "Edited draft.".into()));
    parked.comment_draft_id = Some(id);
    parked.comments.selected.lead = Some(thread);
    parked.comments.reply = "Reply draft.".into();

    for params in [json!({}), json!({"id": "bad"}), json!({"id": 999_999})] {
        let r = send(&mut a, "engine.execute", json!({"command": "review.resolveComment", "params": params, "doc": first}));
        assert_eq!(r["ok"], false, "{r}");
    }

    let parked = &a.parked[&first];
    assert_eq!(parked.comments.editing.as_ref().map(|(_, _, t)| t.as_str()), Some("Edited draft."));
    assert_eq!(parked.comments.reply, "Reply draft.");
    let _ = a
        .session
        .with_document(first, |s| {
            let part = s.doc.comments[&id].part;
            assert_eq!(s.doc.plain_text(wordcraft_doc::StoryRef::Part(part)), "Original.");
            assert_eq!(s.doc.comments.len(), 1);
            assert!(!s.doc.comments[&id].resolved);
            assert_eq!(s.undo_depth(), undo_before);
            Ok::<_, String>(json!({}))
        })
        .unwrap()
        .unwrap();
}
