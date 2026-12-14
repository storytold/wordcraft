//! Regression tests for #10653: Undo and Redo track the exact saved state identity rather than
//! leaving `dirty` unconditionally true, while never clearing `dirty` when the saved state was
//! branched away, evicted, superseded or invalidated by a non-history mutation.

use serde_json::{Value, json};
use wordcraft_doc::{Document, StoryRef};

use crate::Session;

fn run(s: &mut Session, id: &str, v: Value) -> Value {
    s.run(id, &v).unwrap_or_else(|e| panic!("{id}: {e}"))
}

fn text(s: &Session) -> String {
    s.doc.plain_text(StoryRef::Body)
}

fn info_dirty(s: &mut Session) -> bool {
    let dirty = run(s, "file.info", json!({}))["dirty"].as_bool().expect("file.info dirty bool");
    assert_eq!(dirty, s.dirty, "file.info dirty matches Session::dirty");
    dirty
}

#[cfg(not(target_arch = "wasm32"))]
struct ScratchDir(std::path::PathBuf);

#[cfg(not(target_arch = "wasm32"))]
impl ScratchDir {
    fn new(tag: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!("wordcraft-saved-dirty-{tag}-{}-{n}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&path).expect("create scratch dir");
        Self(path)
    }

    fn join(&self, name: &str) -> std::path::PathBuf {
        self.0.join(name)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn saved_docx(tag: &str, initial: &str) -> (Session, ScratchDir, std::path::PathBuf) {
    let dir = ScratchDir::new(tag);
    let path = dir.join("doc.docx");
    let mut s = Session::new(Document::from_text(initial));
    run(&mut s, "file.save", json!({"path": path.to_string_lossy()}));
    assert!(!info_dirty(&mut s));
    (s, dir, path)
}

/// Scenario (a): saving or opening a document, editing it (single char, coalesced typing or
/// joined drag steps) and undoing back to the saved state clears `dirty` and allows closing
/// without `force`.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn undo_back_to_saved_or_opened_state_clears_dirty() {
    let (mut s, _dir, path) = saved_docx("scen-a", "Initial");
    run(&mut s, "text.insert", json!({"text": "x"}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(text(&s), "Initial");
    assert!(!info_dirty(&mut s));
    assert!(!s.documents()[0].dirty);
    assert!(s.run("file.closeDocument", &json!({})).is_ok());

    let mut opened = Session::new(Document::new());
    run(&mut opened, "file.open", json!({"path": path.to_string_lossy()}));
    assert!(!info_dirty(&mut opened));
    run(&mut opened, "text.insert", json!({"text": "a"}));
    run(&mut opened, "text.insert", json!({"text": "b"}));
    assert_eq!(opened.undo_depth(), 1);
    assert!(info_dirty(&mut opened));
    run(&mut opened, "edit.undo", json!({}));
    assert_eq!(text(&opened), "Initial");
    assert!(!info_dirty(&mut opened));

    run(&mut opened, "para.indents", json!({"left": 12.0}));
    opened.join_next_undo();
    run(&mut opened, "para.indents", json!({"left": 24.0}));
    assert_eq!(opened.undo_depth(), 1);
    assert!(info_dirty(&mut opened));
    run(&mut opened, "edit.undo", json!({}));
    assert!(!info_dirty(&mut opened));
}

/// Scenario (b): save -> edit -> undo -> redo flips dirty back on; multi-step `edit.undoTo`
/// landing on the saved state clears dirty and subsequent redo marks it dirty again.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn redo_marks_dirty_and_undo_to_saved_state_clears_dirty() {
    let (mut s, _dir, _) = saved_docx("scen-b", "Base");
    run(&mut s, "text.insert", json!({"text": "1"}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.undo", json!({}));
    assert!(!info_dirty(&mut s));
    run(&mut s, "edit.redo", json!({}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.undo", json!({}));
    assert!(!info_dirty(&mut s));

    run(&mut s, "text.insert", json!({"text": "1"}));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "text.insert", json!({"text": "2"}));
    assert_eq!(run(&mut s, "edit.undoTo", json!({"count": 3}))["undone"], 3);
    assert_eq!(text(&s), "Base");
    assert!(!info_dirty(&mut s));
    run(&mut s, "edit.redo", json!({}));
    assert!(info_dirty(&mut s));
}

/// Scenario (c): branching after undoing past a saved state discards that saved state
/// permanently; neither undo nor redo at the same depth may clear `dirty`. Saving closes an open
/// typing group, and a forced in-place join still advances state identity so redo stays dirty.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn branching_after_undo_discarding_saved_state_stays_dirty() {
    // Save at S0 -> A -> undo (S0 clean) -> B -> undo (S0 clean again).
    let (mut root, _d0, _) = saved_docx("scen-c1", "Root");
    run(&mut root, "text.insert", json!({"text": "A"}));
    run(&mut root, "edit.undo", json!({}));
    assert!(!info_dirty(&mut root));
    run(&mut root, "text.insert", json!({"text": "B"}));
    assert!(info_dirty(&mut root));
    run(&mut root, "edit.undo", json!({}));
    assert!(!info_dirty(&mut root));

    // Edit A -> save S1 -> undo -> edit B (discards S1!) -> undo & redo must stay dirty.
    let dir = ScratchDir::new("scen-c2");
    let path = dir.join("branch.docx");
    let mut s = Session::new(Document::from_text("Start"));
    run(&mut s, "text.insert", json!({"text": "A"}));
    run(&mut s, "file.save", json!({"path": path.to_string_lossy()}));
    assert!(!info_dirty(&mut s));
    run(&mut s, "edit.undo", json!({}));
    assert!(info_dirty(&mut s));
    run(&mut s, "text.insert", json!({"text": "B"}));
    assert_eq!(s.undo_depth(), 1);
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.undo", json!({}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.redo", json!({}));
    assert_eq!(text(&s), "BStart");
    assert!(info_dirty(&mut s));

    // Typing after saving starts a new undo step rather than coalescing into the saved one.
    run(&mut s, "file.save", json!({}));
    assert!(!info_dirty(&mut s));
    run(&mut s, "text.insert", json!({"text": "!"}));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(text(&s), "BStart");
    assert!(!info_dirty(&mut s));

    // A forced in-place join (`join_next_undo`) after saving still advances state identity.
    run(&mut s, "para.indents", json!({"left": 10.0}));
    run(&mut s, "file.save", json!({}));
    assert!(!info_dirty(&mut s));
    s.join_next_undo();
    run(&mut s, "para.indents", json!({"left": 20.0}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.undo", json!({}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.redo", json!({}));
    assert!(info_dirty(&mut s));
}

/// Scenario (d): saving mid-history recognises that exact point on undo and redo, supersedes
/// earlier saved points on later saves / `file.saveAs`, and ignores export copies or lossy saves.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn save_during_history_tracks_exact_saved_point_and_supersedes_older_saves() {
    let dir = ScratchDir::new("scen-d");
    let path1 = dir.join("doc1.docx");
    let path2 = dir.join("doc2.docx");
    let copy = dir.join("copy.docx");
    let lossy = dir.join("lossy.txt");

    let mut s = Session::new(Document::new());
    run(&mut s, "text.insert", json!({"text": "One"}));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "text.insert", json!({"text": "Two"}));
    run(&mut s, "file.save", json!({"path": path1.to_string_lossy()}));
    assert!(!info_dirty(&mut s));

    run(&mut s, "edit.undo", json!({}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.undo", json!({}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.redo", json!({}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.redo", json!({}));
    assert!(!info_dirty(&mut s));

    run(&mut s, "text.newParagraph", json!({}));
    assert!(info_dirty(&mut s));
    run(&mut s, "file.save", json!({"path": copy.to_string_lossy(), "copy": true}));
    assert!(info_dirty(&mut s));
    run(&mut s, "file.saveAs", json!({"path": lossy.to_string_lossy()}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.undoTo", json!({"count": 2}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.redo", json!({}));
    assert!(!info_dirty(&mut s));

    run(&mut s, "edit.redo", json!({}));
    run(&mut s, "file.saveAs", json!({"path": path2.to_string_lossy()}));
    assert!(!info_dirty(&mut s));
    run(&mut s, "edit.undo", json!({}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.redo", json!({}));
    assert!(!info_dirty(&mut s));
}

/// Scenario (e): multiple open documents in one session and separate sessions track their saved
/// state independently across switches, edits, undos and redos.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn second_document_tracks_saved_state_independently() {
    let dir = ScratchDir::new("scen-e");
    let p1 = dir.join("one.docx");
    let p2 = dir.join("two.docx");

    let mut s = Session::new(Document::from_text("First"));
    let first = s.document_id();
    run(&mut s, "file.save", json!({"path": p1.to_string_lossy()}));
    run(&mut s, "text.insert", json!({"text": "1"}));
    assert!(info_dirty(&mut s));

    run(&mut s, "file.new", json!({}));
    let second = s.document_id();
    run(&mut s, "text.insert", json!({"text": "Second"}));
    run(&mut s, "file.save", json!({"path": p2.to_string_lossy()}));
    run(&mut s, "text.insert", json!({"text": "2"}));
    assert!(info_dirty(&mut s));
    assert!(s.document_dirty(first));

    run(&mut s, "edit.undo", json!({}));
    assert!(!info_dirty(&mut s));
    assert!(s.document_dirty(first));

    s.activate(first).unwrap();
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.undo", json!({}));
    assert!(!info_dirty(&mut s));
    assert!(!s.document_dirty(second));

    // Separate Session opening the same saved file tracks independently.
    let mut other = Session::new(Document::new());
    run(&mut other, "file.open", json!({"path": p1.to_string_lossy()}));
    run(&mut other, "text.insert", json!({"text": "Z"}));
    assert!(info_dirty(&mut other));
    assert!(!s.document_dirty(first));
    run(&mut other, "edit.undo", json!({}));
    assert!(!info_dirty(&mut other));
}

/// Scenario (f) part 1: non-history dirty mutations (`file.encrypt`, a failed `file.save` that
/// changed the save password, and `file.newFromTemplate`) invalidate earlier saved states so undo
/// never silently drops unsaved changes.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn non_history_dirty_mutations_never_silently_clear_dirty() {
    let (mut s, dir, _) = saved_docx("scen-f-encrypt", "Secret");
    run(&mut s, "text.insert", json!({"text": "x"}));
    run(&mut s, "file.encrypt", json!({"password": "pass-1234"}));
    run(&mut s, "edit.undo", json!({}));
    assert!(info_dirty(&mut s));
    run(&mut s, "file.save", json!({}));
    assert!(!info_dirty(&mut s));
    run(&mut s, "text.insert", json!({"text": "y"}));
    run(&mut s, "edit.undo", json!({}));
    assert!(!info_dirty(&mut s));

    // A failed save that updated the document password must also invalidate the prior saved state.
    let missing = dir.join("no-such-dir").join("out.docx");
    run(&mut s, "text.insert", json!({"text": "z"}));
    assert!(s.run("file.save", &json!({"path": missing.to_string_lossy(), "password": "new-pass"})).is_err());
    run(&mut s, "edit.undo", json!({}));
    assert!(info_dirty(&mut s));

    // A new document from a template starts unsaved and dirty; undoing an edit keeps it dirty.
    let tpl = dir.join("tpl.dotx");
    let mut mk = Session::new(Document::from_text("Template"));
    run(&mut mk, "file.saveTemplate", json!({"path": tpl.to_string_lossy()}));
    let mut from_tpl = Session::new(Document::new());
    run(&mut from_tpl, "file.newFromTemplate", json!({"path": tpl.to_string_lossy()}));
    assert!(info_dirty(&mut from_tpl));
    run(&mut from_tpl, "text.insert", json!({"text": "!"}));
    run(&mut from_tpl, "edit.undo", json!({}));
    assert!(info_dirty(&mut from_tpl));
}

/// Scenario (f) part 2: history eviction past `MAX_UNDO`, `merge_undo_since`, `revert_since` and
/// `push_undo` preserve exact saved-state semantics.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn eviction_merge_revert_and_push_undo_preserve_saved_state() {
    let (mut ev, _d1, _) = saved_docx("scen-f-evict", "Base");
    for i in 1..=505 {
        run(&mut ev, "para.indents", json!({"left": f64::from(i)}));
    }
    while ev.can_undo() {
        run(&mut ev, "edit.undo", json!({}));
    }
    assert!(info_dirty(&mut ev));

    let (mut mg, _d2, _) = saved_docx("scen-f-merge", "Base");
    let mark = mg.undo_mark();
    run(&mut mg, "para.indents", json!({"left": 10.0}));
    run(&mut mg, "file.save", json!({}));
    run(&mut mg, "para.indents", json!({"left": 20.0}));
    run(&mut mg, "para.indents", json!({"left": 30.0}));
    mg.merge_undo_since(mark);
    run(&mut mg, "edit.undo", json!({}));
    assert!(info_dirty(&mut mg));

    // revert_since returns clean when reverting to a saved mark, and dirty otherwise.
    let (mut rv, _d3, _) = saved_docx("scen-f-revert", "Base");
    let saved_mark = rv.undo_mark();
    run(&mut rv, "para.indents", json!({"left": 12.0}));
    assert!(info_dirty(&mut rv));
    rv.revert_since(saved_mark);
    assert!(!info_dirty(&mut rv));

    // push_undo inserts an intermediate unsaved snapshot; 1st undo stays dirty, 2nd reaches saved.
    run(&mut rv, "text.insert", json!({"text": "A"}));
    let mid_doc = rv.doc.clone();
    let mid_sel = rv.sel.clone();
    rv.push_undo("AutoFormat", mid_doc, mid_sel);
    run(&mut rv, "edit.undo", json!({}));
    assert!(info_dirty(&mut rv));
    run(&mut rv, "edit.undo", json!({}));
    assert!(!info_dirty(&mut rv));
}

/// Scenario (f) part 3: style commands that set `dirty` directly during `Session::run` and pure
/// self-checkpointing commands (`review.trackingOptions`, `file.versions` restore) still clear
/// `dirty` when undone back to the saved state.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn style_and_self_checkpointing_commands_clear_dirty_on_undo() {
    let (mut s, _dir, _) = saved_docx("scen-f-cmds", "Body");

    // Mutating command that writes s.dirty = true via touch_all inside Session::run.
    run(&mut s, "styles.modify", json!({"style": "Normal", "chr": {"bold": true}}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.undo", json!({}));
    assert!(!info_dirty(&mut s));

    // Mutating command that writes s.dirty = true in cmd/table_style.rs.
    run(&mut s, "table.newStyle", json!({"name": "CustomGrid", "apply": false}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.undo", json!({}));
    assert!(!info_dirty(&mut s));

    // Pure command that checkpoints and touches itself (review.trackingOptions trackMoves).
    run(&mut s, "review.trackingOptions", json!({"trackMoves": false}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.undo", json!({}));
    assert!(!info_dirty(&mut s));

    // Pure command that checkpoints and touches itself (file.versions restore).
    run(&mut s, "file.versions", json!({"save": "v1"}));
    run(&mut s, "text.insert", json!({"text": "Changed"}));
    run(&mut s, "file.save", json!({}));
    assert!(!info_dirty(&mut s));
    run(&mut s, "file.versions", json!({"restore": 0}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.undo", json!({}));
    assert!(!info_dirty(&mut s));
}

/// Scenario (f) part 4 (cross-platform, including wasm): direct external writes to `Session::dirty`
/// (web save picker), `#4001` no-op commands, `edit_snapshot`/`restore`, `reset_history` and
/// failed commands preserve saved-state invariants.
#[test]
fn external_dirty_writes_no_ops_and_snapshots_preserve_saved_state() {
    let mut s = Session::new(Document::from_text("Web"));
    run(&mut s, "text.insert", json!({"text": "1"}));
    assert!(s.dirty);
    s.dirty = false;
    run(&mut s, "text.insert", json!({"text": "2"}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.undo", json!({}));
    assert!(!info_dirty(&mut s));

    // #4001 no-op keeps clean state and redo stack intact.
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "text.backspace", json!({}));
    assert!(!info_dirty(&mut s));
    assert!(s.can_redo());

    // edit_snapshot / restore preserves saved-state identity across a discarded branch.
    let snap = s.edit_snapshot();
    run(&mut s, "text.insert", json!({"text": "branch"}));
    assert!(info_dirty(&mut s));
    s.restore(snap);
    assert!(!info_dirty(&mut s));
    run(&mut s, "edit.redo", json!({}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.undo", json!({}));
    assert!(!info_dirty(&mut s));

    // Failed command leaves clean state and saved point untouched.
    assert!(s.run("para.align", &json!({"value": "bogus"})).is_err());
    assert!(!info_dirty(&mut s));

    // External dirty=true invalidates saved state; reset_history keeps dirty true.
    s.dirty = true;
    run(&mut s, "text.insert", json!({"text": "z"}));
    run(&mut s, "edit.undo", json!({}));
    assert!(info_dirty(&mut s));
    s.reset_history();
    assert!(info_dirty(&mut s));
}

/// Scenario (f) part 5: Markdown Source visits clear `dirty` when undone back to the opened file,
/// while a mid-visit save followed by further edits keeps both Undo and Redo dirty.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn markdown_source_visit_tracks_saved_state_accurately() {
    let dir = ScratchDir::new("scen-f-md");
    let path = dir.join("note.md");
    std::fs::write(&path, "# Title\n\nOriginal.\n").unwrap();

    let mut s = Session::new(Document::new());
    run(&mut s, "file.open", json!({"path": path.to_string_lossy()}));
    assert!(!info_dirty(&mut s));
    run(&mut s, "view.markdownSource", json!({}));
    run(&mut s, "view.markdownSourceText", json!({"text": "# Changed\n"}));
    run(&mut s, "view.markdownSource", json!({}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.undo", json!({}));
    assert!(!info_dirty(&mut s));

    run(&mut s, "view.markdownSource", json!({}));
    run(&mut s, "view.markdownSourceText", json!({"text": "# Saved\n"}));
    run(&mut s, "file.save", json!({}));
    assert!(!info_dirty(&mut s));
    run(&mut s, "view.markdownSourceText", json!({"text": "# Unsaved\n"}));
    run(&mut s, "view.markdownSource", json!({}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.undo", json!({}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.redo", json!({}));
    assert!(info_dirty(&mut s));
}

/// Finding F2: GUI Markdown Source edits mutate `md_source.text` and set `dirty = true` outside
/// `Session::run`, then either leave the view or apply periodically on the 5 s timer. Undoing the
/// visit back to the opened Markdown file must still clear `dirty`.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn gui_markdown_source_direct_dirty_and_periodic_apply_clear_dirty_on_undo() {
    let dir = ScratchDir::new("f2-gui-md");
    let path = dir.join("note.md");
    std::fs::write(&path, "# Title\n\nOriginal.\n").unwrap();

    // Direct dirty write outside Session::run, followed by leaving Markdown Source and Undo.
    let mut s = Session::new(Document::new());
    run(&mut s, "file.open", json!({"path": path.to_string_lossy()}));
    assert!(!info_dirty(&mut s));
    run(&mut s, "view.markdownSource", json!({}));
    s.md_source.as_mut().expect("md_source open").text = "# Typed in GUI\n".into();
    s.dirty = true;
    run(&mut s, "view.markdownSource", json!({}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.undo", json!({}));
    assert!(!info_dirty(&mut s));

    // Direct dirty write outside Session::run, followed by the 5 s periodic md_source::apply,
    // leaving Markdown Source and Undo.
    let mut s2 = Session::new(Document::new());
    run(&mut s2, "file.open", json!({"path": path.to_string_lossy()}));
    assert!(!info_dirty(&mut s2));
    run(&mut s2, "view.markdownSource", json!({}));
    s2.md_source.as_mut().expect("md_source open").text = "# Periodic apply\n".into();
    s2.dirty = true;
    crate::cmd::md_source::apply(&mut s2);
    run(&mut s2, "view.markdownSource", json!({}));
    assert!(info_dirty(&mut s2));
    run(&mut s2, "edit.undo", json!({}));
    assert!(!info_dirty(&mut s2));
}

/// Finding F3: `Session::edit_snapshot()` reconciles an external `dirty = false` write together
/// with closing `typing_open`, so typing after `restore()` starts a new undo step instead of
/// coalescing across the save boundary.
#[test]
fn edit_snapshot_restore_after_external_clean_breaks_typing_group() {
    let mut s = Session::new(Document::new());
    run(&mut s, "text.insert", json!({"text": "a"}));
    assert!(s.typing_open());
    s.dirty = false;
    let snap = s.edit_snapshot();
    s.restore(snap);
    assert!(!info_dirty(&mut s));
    run(&mut s, "text.insert", json!({"text": "b"}));
    assert_eq!(text(&s), "ab");
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(text(&s), "a");
    assert!(!info_dirty(&mut s));
}

/// Stay-dirty safety invariant (passes on baseline and candidate): a failed save after an unsaved
/// edit leaves both the unsaved edit and any further edit followed by Undo marked dirty.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn failed_save_after_edit_stays_dirty_on_undo_to_unsaved_state() {
    let (mut s, dir, _) = saved_docx("stay-dirty-failed-save", "Root");
    run(&mut s, "text.insert", json!({"text": "A"}));
    let missing = dir.join("missing-dir").join("out.docx");
    assert!(s.run("file.save", &json!({"path": missing.to_string_lossy()})).is_err());
    assert!(info_dirty(&mut s));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "text.insert", json!({"text": "B"}));
    run(&mut s, "edit.undo", json!({}));
    assert!(info_dirty(&mut s));
}

/// Finding F1 & F2 explicit API checks: asynchronous browser saves (`begin_save`, `confirm_save`,
/// `cancel_save`, `invalidate_saved_state`) never allow a cancelled or failed save after
/// in-flight edits to clear `dirty` on Undo (on active or parked documents), and
/// `mark_md_source_dirty` preserves saved-state tracking across GUI Markdown Source visits.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn async_save_lifecycle_and_mark_md_source_dirty_invariants() {
    // Active doc: edit A -> begin_save -> edit B while picker open -> undo while still open
    // stays dirty -> redo -> cancel (invalidate_saved_state) -> undo back to A MUST stay dirty.
    let (mut s, dir, _) = saved_docx("f1-active", "Root");
    run(&mut s, "text.insert", json!({"text": "A"}));
    assert!(info_dirty(&mut s));
    let pending = s.begin_save();
    assert!(!info_dirty(&mut s));
    run(&mut s, "text.insert", json!({"text": "B"}));
    assert!(info_dirty(&mut s));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(text(&s), "ARoot");
    assert!(info_dirty(&mut s), "unconfirmed pending save must not clear dirty on undo");
    run(&mut s, "edit.redo", json!({}));
    s.invalidate_saved_state();
    run(&mut s, "edit.undo", json!({}));
    assert!(info_dirty(&mut s), "cancelled async save after mid-picker edit must stay dirty on undo");

    // Parked doc: edit A -> begin_save -> edit B -> switch to doc 2 -> cancel parked doc 1 ->
    // switch back -> undo MUST stay dirty.
    let (mut multi, _d2, _) = saved_docx("f1-parked", "Doc1");
    let doc1 = multi.document_id();
    run(&mut multi, "text.insert", json!({"text": "A"}));
    let _pending_parked = multi.begin_save();
    run(&mut multi, "text.insert", json!({"text": "B"}));
    run(&mut multi, "file.new", json!({}));
    multi.with_document(doc1, Session::invalidate_saved_state).unwrap();
    multi.activate(doc1).unwrap();
    run(&mut multi, "edit.undo", json!({}));
    assert!(info_dirty(&mut multi));

    // Unedited cancel (cancel_save): restores prior saved state so S1 stays dirty and Undo to S0 is clean.
    let (mut unedited, _d3, _) = saved_docx("f1-cancel-unedited", "Clean");
    run(&mut unedited, "text.insert", json!({"text": "A"}));
    let p_cancel = unedited.begin_save();
    assert!(!info_dirty(&mut unedited));
    unedited.cancel_save(p_cancel);
    assert!(info_dirty(&mut unedited));
    run(&mut unedited, "edit.undo", json!({}));
    assert!(!info_dirty(&mut unedited));

    // Confirmed save after mid-picker edit: S2 stays dirty, Undo back to saved S1 clears dirty.
    let (mut confirmed, _d4, _) = saved_docx("f1-confirm-after-edit", "Base");
    run(&mut confirmed, "text.insert", json!({"text": "A"}));
    let p_ok = confirmed.begin_save();
    run(&mut confirmed, "text.insert", json!({"text": "B"}));
    confirmed.confirm_save(p_ok);
    assert!(info_dirty(&mut confirmed));
    run(&mut confirmed, "edit.undo", json!({}));
    assert_eq!(text(&confirmed), "ABase");
    assert!(!info_dirty(&mut confirmed));

    // Mid-picker file.encrypt invalidates saved state and advances state_id so confirming the
    // earlier unencrypted save keeps dirty true.
    let (mut enc, _d5, _) = saved_docx("f1-encrypt-race", "Plain");
    run(&mut enc, "text.insert", json!({"text": "A"}));
    let p_enc = enc.begin_save();
    run(&mut enc, "file.encrypt", json!({"password": "secret-123"}));
    enc.confirm_save(p_enc);
    assert!(info_dirty(&mut enc));
    run(&mut enc, "edit.undo", json!({}));
    assert!(info_dirty(&mut enc));

    // F2 explicit mark_md_source_dirty across leave, periodic apply and mid-visit save.
    let md_path = dir.join("explicit.md");
    std::fs::write(&md_path, "# Title\n\nOriginal.\n").unwrap();
    let mut md = Session::new(Document::new());
    run(&mut md, "file.open", json!({"path": md_path.to_string_lossy()}));
    run(&mut md, "view.markdownSource", json!({}));
    md.md_source.as_mut().expect("md_source open").text = "# Explicit GUI edit\n".into();
    md.mark_md_source_dirty();
    crate::cmd::md_source::apply(&mut md);
    run(&mut md, "view.markdownSource", json!({}));
    assert!(info_dirty(&mut md));
    run(&mut md, "edit.undo", json!({}));
    assert!(!info_dirty(&mut md));

    // Mid-visit save + further explicit mark_md_source_dirty stays dirty on Undo and Redo.
    run(&mut md, "view.markdownSource", json!({}));
    md.md_source.as_mut().expect("md_source open").text = "# Saved mid\n".into();
    md.mark_md_source_dirty();
    run(&mut md, "file.save", json!({}));
    assert!(!info_dirty(&mut md));
    md.md_source.as_mut().expect("md_source open").text = "# After save\n".into();
    md.mark_md_source_dirty();
    run(&mut md, "view.markdownSource", json!({}));
    assert!(info_dirty(&mut md));
    run(&mut md, "edit.undo", json!({}));
    assert!(info_dirty(&mut md));
    run(&mut md, "edit.redo", json!({}));
    assert!(info_dirty(&mut md));
    let _ = pending;
}

/// Round-2 `PendingSave` guards (R2-F1, R2-F2, R2-F3): `confirm_save` always recomputes `dirty`,
/// fails closed on out-of-order overlapping saves or synchronous `mark_saved` interleaving,
/// rejects saves invalidated by a mid-picker `file.encrypt` even when the pre-encryption state
/// sits in `history`, and `cancel_save` refuses to restore `prev_dirty = false` after a
/// mid-picker `file.encrypt` or newer confirmed save.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pending_save_guards_against_undo_out_of_order_and_encrypt_races() {
    // R2-F1 (1): Edit S0 -> S1 -> begin_save(S1) -> edit.undo back to S0 (clean) while picker is
    // open -> confirm_save(S1): disk holds S1 while memory holds S0, so dirty MUST become true;
    // edit.redo back to S1 then clears dirty.
    let (mut s1, _d1, _) = saved_docx("r2-f1-undo-in-flight", "Root");
    run(&mut s1, "text.insert", json!({"text": "A"}));
    let p_undo = s1.begin_save();
    run(&mut s1, "edit.undo", json!({}));
    assert_eq!(text(&s1), "Root");
    assert!(!info_dirty(&mut s1));
    s1.confirm_save(p_undo);
    assert!(info_dirty(&mut s1), "disk now holds ARoot while memory holds Root");
    run(&mut s1, "edit.redo", json!({}));
    assert_eq!(text(&s1), "ARoot");
    assert!(!info_dirty(&mut s1), "redoing to the confirmed saved state clears dirty");

    // R2-F1 (2): Overlapping async saves confirmed out of order: p1(S1) -> edit S2 -> p2(S2) ->
    // confirm(p2) -> late confirm(p1) fails closed so neither S2 nor Undo-to-S1 reports clean.
    let (mut s2, _d2, _) = saved_docx("r2-f1-out-of-order", "Root");
    run(&mut s2, "text.insert", json!({"text": "A"}));
    let p1 = s2.begin_save();
    run(&mut s2, "text.insert", json!({"text": "B"}));
    let p2 = s2.begin_save();
    s2.confirm_save(p2);
    assert!(!info_dirty(&mut s2));
    s2.confirm_save(p1);
    assert!(info_dirty(&mut s2), "stale out-of-order confirm must fail closed at S2");
    run(&mut s2, "edit.undo", json!({}));
    assert!(info_dirty(&mut s2), "stale out-of-order confirm must not mark S1 clean either");

    // R2-F2: Edit A -> begin_save(A) -> Edit B (puts A on undo stack) -> file.encrypt ->
    // confirm_save(A): must NOT re-arm A as saved_state, so Undo to A stays dirty.
    let (mut s3, _d3, _) = saved_docx("r2-f2-edit-and-encrypt", "Root");
    run(&mut s3, "text.insert", json!({"text": "A"}));
    let p_enc = s3.begin_save();
    run(&mut s3, "text.insert", json!({"text": "B"}));
    run(&mut s3, "file.encrypt", json!({"password": "secret-123"}));
    s3.confirm_save(p_enc);
    assert!(info_dirty(&mut s3));
    run(&mut s3, "edit.undo", json!({}));
    assert_eq!(text(&s3), "ARoot");
    assert!(info_dirty(&mut s3), "password change was never saved; Undo back to A must stay dirty");

    // R2-F3: Clean S0 -> begin_save(S0) -> mid-picker file.encrypt (rev unchanged!) ->
    // cancel_save(S0): must fail closed and NOT restore prev_dirty=false / prev_saved=Some(S0).
    let (mut s4, _d4, _) = saved_docx("r2-f3-cancel-after-encrypt", "Clean");
    let rev_before = s4.rev();
    let p_cancel = s4.begin_save();
    run(&mut s4, "file.encrypt", json!({"password": "secret-456"}));
    assert_eq!(s4.rev(), rev_before, "file.encrypt leaves rev unchanged, matching files.rs undo_stamp path");
    s4.cancel_save(p_cancel);
    assert!(info_dirty(&mut s4), "cancel_save after mid-picker encrypt must stay dirty");
    run(&mut s4, "text.insert", json!({"text": "x"}));
    run(&mut s4, "edit.undo", json!({}));
    assert!(info_dirty(&mut s4), "previous saved state must remain invalidated after cancel_save");

    // Synchronous mark_saved() interleaving with an earlier in-flight PendingSave: late confirm
    // and late cancel both fail closed.
    let (mut s5, _d5, _) = saved_docx("r2-sync-interleave", "Base");
    run(&mut s5, "text.insert", json!({"text": "A"}));
    let p_stale_confirm = s5.begin_save();
    run(&mut s5, "text.insert", json!({"text": "B"}));
    run(&mut s5, "file.save", json!({}));
    assert!(!info_dirty(&mut s5));
    s5.confirm_save(p_stale_confirm);
    assert!(info_dirty(&mut s5), "stale async confirm after sync file.save must fail closed");
    run(&mut s5, "edit.undo", json!({}));
    assert!(info_dirty(&mut s5));

    let (mut s6, _d6, _) = saved_docx("r2-sync-cancel", "Base");
    let p_stale_cancel = s6.begin_save();
    run(&mut s6, "file.save", json!({}));
    assert!(!info_dirty(&mut s6));
    s6.cancel_save(p_stale_cancel);
    assert!(info_dirty(&mut s6), "stale cancel_save after newer confirmed save must fail closed");
}
