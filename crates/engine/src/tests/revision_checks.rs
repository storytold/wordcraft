//! Track Changes and the stored revision ranges exposed to commands.
//! #1329: table deletion, Change Case and field unlink respect locked content controls and
//! Reject All restores what they changed.

use serde_json::{Value, json};
use wordcraft_doc::para::{InlineObject, OBJ};
use wordcraft_doc::{Pos, StoryRef, Table};

use crate::{Selection, Session};

fn run(s: &mut Session, id: &str, v: Value) -> Value {
    s.run(id, &v).unwrap_or_else(|e| panic!("{id}: {e}"))
}

fn paragraph_details(s: &mut Session) -> Value {
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    let expected = json!({"paragraph": p, "resolved": s.doc.styles.resolve_para(&p.props)});
    let result = run(s, "document.paragraph", json!({"path": [0]}));
    let mut raw = result.clone();
    raw.as_object_mut().unwrap().remove("revisionSpans");
    assert_eq!(raw, expected, "the existing paragraph and resolved props stay intact");
    result
}

/// #10893: resolving a break only resolves that mark. The following mark still has its own author,
/// current formatting and previous formatting, including when both marks carried a change.
#[test]
fn joined_mark_keeps_its_pending_formatting_through_docx() {
    use wordcraft_doc::props::PropChange;
    use wordcraft_doc::{CharProps, Document, Paragraph, RevisionKind, para_block};

    for (kind, command) in [(RevisionKind::Insert, "review.reject"), (RevisionKind::Delete, "review.accept")] {
        for both in [false, true] {
            let mut s = Session::new(Document::new());
            let mut first = Paragraph::with_text("abc", CharProps::default());
            let id = crate::cmd::new_revision(&mut s, kind);
            if kind == RevisionKind::Insert {
                first.mark.ins = Some(id);
            } else {
                first.mark.del = Some(id);
            }
            if both {
                first.mark.bold = Some(true);
                first.mark.fmt_change = PropChange::boxed(crate::cmd::new_revision(&mut s, RevisionKind::Format), CharProps::default());
            }
            let mut following = Paragraph::with_text(if both { "xyz" } else { "" }, CharProps::default());
            s.author = "Reviewer B".into();
            let change = crate::cmd::new_revision(&mut s, RevisionKind::Format);
            following.mark.italic = Some(true);
            following.mark.fmt_change = PropChange::boxed(change, CharProps { italic: Some(false), ..Default::default() });
            s.doc.body = vec![para_block(first), para_block(following)];
            run(&mut s, "select.range", json!({"anchor":{"block":0,"off":3}, "focus":{"block":1,"off":0}}));
            run(&mut s, command, json!({}));

            let check = |doc: &Document| {
                assert_eq!(doc.body.len(), 1);
                let p = doc.para_at(&Pos::body(0, 0)).unwrap();
                assert_eq!(p.text, if both { "abcxyz" } else { "abc" });
                assert!(p.mark.ins.is_none() && p.mark.del.is_none());
                assert_eq!(p.mark.italic, Some(true));
                assert_ne!(p.mark.bold, Some(true));
                let ch = p.mark.fmt_change.as_ref().unwrap();
                assert_eq!(doc.revisions[ch.rev as usize].author, "Reviewer B");
                assert_eq!(ch.old.italic, Some(false));
            };
            check(&s.doc);
            let reopened = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
            check(&reopened);
            for (resolve, italic) in [("review.rejectAll", false), ("review.acceptAll", true)] {
                let mut s = Session::new(reopened.clone());
                run(&mut s, resolve, json!({}));
                let mark = &s.doc.para_at(&Pos::body(0, 0)).unwrap().mark;
                assert_eq!(mark.italic, Some(italic));
                assert!(mark.fmt_change.is_none());
            }
        }
    }
}

#[test]
fn document_paragraph_reports_stored_revision_spans_after_docx_reopen() {
    use wordcraft_doc::{CharProps, Document, Paragraph, para_block};

    // A synthetic replacement after both multibyte text and a field of a different display length.
    let (prefix, field, separator, original, inserted, suffix) = ("Préface ", "Project title", " signed by ", "Zoë", "André", ".");
    let props = CharProps::default();
    let mut p = Paragraph::with_text(&format!("{prefix}{separator}{original}{suffix}"), props.clone());
    p.insert_object(
        prefix.len(),
        InlineObject::Field { instr: "TITLE".into(), result: field.into(), locked: false, dirty: false, code: false, form: String::new() },
        &props,
    )
    .unwrap();
    let mut doc = Document::new();
    doc.core.title = field.into();
    doc.body = vec![para_block(p)];
    let mut s = Session::new(doc);
    assert!(paragraph_details(&mut s).get("revisionSpans").is_none());
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.text", json!({"text": original}));
    run(&mut s, "text.insert", json!({"text": inserted}));

    let start = prefix.len() + OBJ.len_utf8() + separator.len();
    let deleted_start = start + inserted.len();
    let end = deleted_start + original.len();
    let final_text = format!("{prefix}{field}{separator}{inserted}{suffix}");
    let check = |s: &mut Session| {
        let out = paragraph_details(s);
        let text = out["paragraph"]["text"].as_str().unwrap();
        assert_eq!(text, format!("{prefix}{OBJ}{separator}{inserted}{original}{suffix}"));
        assert_eq!(text.get(start..deleted_start), Some(inserted));
        assert_eq!(text.get(deleted_start..end), Some(original));
        let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
        // The writer may renumber the revision IDs, so use the reopened document's own IDs.
        let ins = p.run_ranges().find_map(|(_, props)| props.ins).unwrap();
        let del = p.run_ranges().find_map(|(_, props)| props.del).unwrap();
        assert_eq!(
            out["revisionSpans"],
            json!([{"start": start, "end": deleted_start, "ins": ins}, {"start": deleted_start, "end": end, "del": del}])
        );
        assert_eq!(run(s, "document.text", json!({}))["text"], final_text);
    };
    check(&mut s);
    let saved = wordcraft_docx::write(&s.doc).unwrap();
    let reopened = wordcraft_docx::read(&saved).unwrap();
    check(&mut Session::new(reopened.clone()));
    for (id, name) in [("review.acceptAll", inserted), ("review.rejectAll", original)] {
        let mut s = Session::new(reopened.clone());
        run(&mut s, id, json!({}));
        let out = paragraph_details(&mut s);
        assert!(out.get("revisionSpans").is_none(), "{id}: {out}");
        assert_eq!(out["paragraph"]["text"], format!("{prefix}{OBJ}{separator}{name}{suffix}"));
        assert_eq!(run(&mut s, "document.text", json!({}))["text"], format!("{prefix}{field}{separator}{name}{suffix}"));
    }
}

#[test]
fn document_paragraph_reports_both_revision_ids_on_one_run() {
    use wordcraft_doc::{CharProps, Document, Paragraph, Revision, RevisionKind, para_block};

    let mut doc = Document::new();
    doc.revisions = vec![Revision::new(RevisionKind::Insert, "Ada", ""), Revision::new(RevisionKind::Delete, "Ben", "")];
    let mut p = Paragraph::with_text("é", CharProps { ins: Some(0), del: Some(1), ..Default::default() });
    // A marked paragraph end is already serialized separately from the text runs.
    p.mark = CharProps { del: Some(1), ..Default::default() };
    doc.body = vec![para_block(p)];
    let mut s = Session::new(doc);
    let out = paragraph_details(&mut s);
    assert_eq!(out["revisionSpans"], json!([{"start": 0, "end": "é".len(), "ins": 0, "del": 1}]));
    assert_eq!(out["paragraph"]["mark"]["del"], 1);
}

/// The first paragraph's text without its tracked deletions.
fn visible(s: &Session) -> String {
    let Some(p) = s.doc.para_at(&Pos::body(0, 0)) else { return String::new() };
    p.run_ranges().filter(|(_, c)| c.del.is_none()).filter_map(|(r, _)| p.text.get(r)).collect::<String>().replace(OBJ, "")
}

fn table(s: &Session) -> Option<&Table> {
    s.doc.body.iter().find_map(|b| b.as_table())
}

/// Every cell's text, row by row (deleted text included).
fn cells(s: &Session) -> Vec<Vec<String>> {
    table(s)
        .map(|t| {
            t.rows
                .iter()
                .map(|r| r.cells.iter().map(|c| c.blocks.iter().filter_map(|b| b.as_para()).map(|p| p.plain_text()).collect()).collect())
                .collect()
        })
        .unwrap_or_default()
}

/// Whether every character of every cell in `which` is a tracked deletion.
fn cells_deleted(s: &Session, which: &[(usize, usize)]) -> bool {
    let Some(t) = table(s) else { return false };
    which.iter().all(|(r, c)| {
        let cell = &t.rows[*r].cells[*c];
        cell.blocks.iter().filter_map(|b| b.as_para()).all(|p| p.run_ranges().all(|(_, props)| props.del.is_some()))
    })
}

/// A 2×2 table holding A1 B1 / A2 B2, the caret in A1 (at its start).
fn table_session() -> Session {
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "insert.table", json!({"rows": 2, "cols": 2}));
    for (i, t) in ["A1", "B1", "A2", "B2"].iter().enumerate() {
        if i > 0 {
            run(&mut s, "text.tab", json!({}));
        }
        run(&mut s, "text.insert", json!({"text": t}));
    }
    caret_in(&mut s, 0, 0, 0);
    s
}

fn caret_in(s: &mut Session, r: u32, c: u32, off: usize) {
    s.sel = Selection::caret(Pos { story: StoryRef::Body, path: wordcraft_doc::Path(vec![0, r, c, 0]), off });
}

/// [`table_session`] with "A1" in a content control tagged `ctl`, locked with `lock`.
fn locked_table(lock: &str) -> Session {
    let mut s = table_session();
    let at = |off| Pos { story: StoryRef::Body, path: wordcraft_doc::Path(vec![0, 0, 0, 0]), off };
    // A partial selection inside the paragraph (not the whole paragraph) wraps inline.
    s.sel = Selection { anchor: at(0), focus: at(1) };
    run(&mut s, "developer.richText", json!({"tag": "ctl"}));
    run(&mut s, "developer.properties", json!({"control": "ctl", lock: true}));
    caret_in(&mut s, 0, 0, 0);
    s
}

#[test]
fn table_deletes_refuse_a_control_locked_against_deletion() {
    for id in ["table.deleteTable", "table.deleteRow", "table.deleteColumn", "table.deleteCells"] {
        let mut s = locked_table("lockDelete");
        let before = s.doc.clone();
        assert!(s.run(id, &json!({})).is_err(), "{id} deleted a locked control");
        assert_eq!(s.doc, before, "{id} changed the document");
        assert!(s.status.contains("can't be deleted"), "{id}: {}", s.status);
    }
}

#[test]
fn tracked_table_delete_marks_the_text_deleted_and_reject_all_restores_it() {
    let mut s = table_session();
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "table.deleteTable", json!({}));
    // Like Word: the structure stays, its text is marked deleted.
    assert!(table(&s).is_some(), "the table was removed under Track Changes");
    assert_eq!(cells(&s), [["A1", "B1"], ["A2", "B2"]]);
    assert!(cells_deleted(&s, &[(0, 0), (0, 1), (1, 0), (1, 1)]));
    run(&mut s, "review.rejectAll", json!({}));
    assert_eq!(cells(&s), [["A1", "B1"], ["A2", "B2"]]);
    assert!(!cells_deleted(&s, &[(0, 0)]) && s.doc.revisions.is_empty());
}

#[test]
fn tracked_row_column_and_cell_deletes_mark_their_text_deleted() {
    for (id, gone, kept) in [
        ("table.deleteRow", vec![(0, 0), (0, 1)], vec![(1, 0), (1, 1)]),
        ("table.deleteColumn", vec![(0, 0), (1, 0)], vec![(0, 1), (1, 1)]),
        ("table.deleteCells", vec![(0, 0)], vec![(0, 1), (1, 0), (1, 1)]),
    ] {
        let mut s = table_session();
        run(&mut s, "review.trackChanges", json!({"value": true}));
        run(&mut s, id, json!({}));
        assert_eq!(cells(&s), [["A1", "B1"], ["A2", "B2"]], "{id} changed the structure");
        assert!(cells_deleted(&s, &gone), "{id}: text not marked deleted");
        for k in &kept {
            assert!(!cells_deleted(&s, &[*k]), "{id}: {k:?} marked deleted");
        }
        run(&mut s, "review.rejectAll", json!({}));
        assert_eq!(cells(&s), [["A1", "B1"], ["A2", "B2"]]);
        assert!(s.doc.revisions.is_empty(), "{id}");
    }
}

#[test]
fn tracked_table_delete_over_tracked_insertions_rejects_back_to_the_original() {
    let mut s = table_session();
    run(&mut s, "review.trackChanges", json!({"value": true}));
    // One insertion by this author, one by another.
    caret_in(&mut s, 0, 0, 2);
    run(&mut s, "text.insert", json!({"text": "x"}));
    let me = s.author.clone();
    s.author = "Other".into();
    caret_in(&mut s, 1, 1, 2);
    run(&mut s, "text.insert", json!({"text": "y"}));
    s.author = me;
    caret_in(&mut s, 0, 0, 0);
    run(&mut s, "table.deleteTable", json!({}));
    assert!(table(&s).is_some());
    run(&mut s, "review.rejectAll", json!({}));
    assert_eq!(cells(&s), [["A1", "B1"], ["A2", "B2"]]);
    assert!(s.doc.revisions.is_empty());
}

/// "hello world" with "hello" in a rich text control tagged `ctl`.
fn hello_in_control(lock: Option<&str>) -> Session {
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "text.insert", json!({"text": "hello world"}));
    s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 5) };
    run(&mut s, "developer.richText", json!({"tag": "ctl"}));
    if let Some(l) = lock {
        run(&mut s, "developer.properties", json!({"control": "ctl", l: true}));
    }
    s
}

#[test]
fn change_case_refuses_content_locked_against_editing() {
    let mut s = hello_in_control(Some("lockEdit"));
    let w = OBJ.len_utf8();
    // Just the control's content, and the whole paragraph.
    for (a, b) in [(w, w + 5), (0, 11 + 2 * w)] {
        s.sel = Selection { anchor: Pos::body(0, a), focus: Pos::body(0, b) };
        let before = s.doc.clone();
        assert!(s.run("format.changeCase", &json!({"mode": "upper"})).is_err(), "{a}..{b}");
        assert_eq!(s.doc, before);
    }
    // Locked against deletion only: the content may change.
    let mut s = hello_in_control(Some("lockDelete"));
    s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 11 + 2 * w) };
    run(&mut s, "format.changeCase", json!({"mode": "upper"}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "HELLO WORLD");
}

#[test]
fn tracked_change_case_rejects_back_to_the_original_case() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "text.insert", json!({"text": "hello World"}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.all", json!({}));
    run(&mut s, "format.changeCase", json!({"mode": "upper"}));
    assert_eq!(visible(&s), "HELLO WORLD");
    // The selection still covers the converted text.
    let (a, b) = s.sel.ordered();
    assert_eq!((a.off, b.off), (0, s.doc.para_at(&a).map(|p| p.len()).unwrap_or(0)));
    run(&mut s, "review.rejectAll", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "hello World");
    assert!(s.doc.revisions.is_empty());
    // Accept All keeps the new case.
    run(&mut s, "select.all", json!({}));
    run(&mut s, "format.changeCase", json!({"mode": "upper"}));
    run(&mut s, "review.acceptAll", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "HELLO WORLD");
}

#[test]
fn tracked_change_case_of_own_insertion_stays_an_insertion() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "text.insert", json!({"text": "keep "}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "text.insert", json!({"text": "new"}));
    s.sel = Selection { anchor: Pos::body(0, 5), focus: Pos::body(0, 8) };
    run(&mut s, "format.changeCase", json!({"mode": "upper"}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "keep NEW", "no deleted copy of text that never existed");
    run(&mut s, "review.rejectAll", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "keep ");
}

/// "Made by {AUTHOR} on " with "by {AUTHOR} on" in a rich text control tagged `ctl`.
fn field_in_control(lock: &str) -> (Session, Pos) {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.doc.core.creator = "Ada".into();
    run(&mut s, "text.insert", json!({"text": "Made by "}));
    run(&mut s, "insert.field", json!({"instr": "AUTHOR", "result": "Ada"}));
    run(&mut s, "text.insert", json!({"text": " on "}));
    let w = OBJ.len_utf8();
    s.sel = Selection { anchor: Pos::body(0, 5), focus: Pos::body(0, 8 + w + 3) };
    run(&mut s, "developer.richText", json!({"tag": "ctl"}));
    run(&mut s, "developer.properties", json!({"control": "ctl", lock: true}));
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    let off = p.object_offsets().into_iter().find(|o| matches!(p.object_at(*o), Some(InlineObject::Field { .. }))).unwrap();
    (s, Pos::body(0, off))
}

#[test]
fn unlink_refuses_a_field_in_content_locked_against_editing() {
    let (mut s, at) = field_in_control("lockEdit");
    s.sel = Selection::caret(at);
    let before = s.doc.clone();
    assert!(s.run("fields.unlink", &json!({})).is_err());
    assert_eq!(s.doc, before);
    // Locked against deletion only: unlinking is an edit of the content, allowed.
    let (mut s, at) = field_in_control("lockDelete");
    s.sel = Selection::caret(at);
    run(&mut s, "fields.unlink", json!({}));
    assert!(s.doc.plain_text(StoryRef::Body).contains("by Ada on"));
}

#[test]
fn tracked_unlink_keeps_the_result_as_plain_text() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.doc.core.creator = "Ada".into();
    run(&mut s, "text.insert", json!({"text": "Made by "}));
    run(&mut s, "insert.field", json!({"instr": "AUTHOR", "result": "Ada"}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    s.sel = Selection::caret(Pos::body(0, 8));
    run(&mut s, "fields.unlink", json!({}));
    // Like Word, not tracked: the result is ordinary text, shown and kept by Reject All.
    assert_eq!(visible(&s), "Made by Ada");
    assert!(s.doc.para_at(&Pos::body(0, 0)).unwrap().objects.is_empty());
    run(&mut s, "review.rejectAll", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Made by Ada");
}

#[test]
fn tracked_delete_table_removes_a_table_with_no_live_text() {
    // Delete, Accept All (an empty grid is left), Delete again: the table goes.
    let mut s = table_session();
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "table.deleteTable", json!({}));
    run(&mut s, "review.acceptAll", json!({}));
    assert!(table(&s).is_some());
    caret_in(&mut s, 0, 0, 0);
    run(&mut s, "table.deleteTable", json!({}));
    assert!(table(&s).is_none(), "an empty table can't be deleted under Track Changes");
    assert!(s.doc.revisions.is_empty(), "no unused revision");
    // A fresh empty table too.
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "insert.table", json!({"rows": 2, "cols": 2}));
    let revs = s.doc.revisions.len();
    run(&mut s, "table.deleteTable", json!({}));
    assert!(table(&s).is_none());
    assert_eq!(s.doc.revisions.len(), revs);
}

/// A 2×2 table whose first row is one cell "Title" across both columns; A | B below; caret in A.
fn merged_title_table(lock: Option<&str>) -> Session {
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "insert.table", json!({"rows": 2, "cols": 2}));
    let at = |r, c| Pos { story: StoryRef::Body, path: wordcraft_doc::Path(vec![0, r, c, 0]), off: 0 };
    s.sel = Selection { anchor: at(0, 0), focus: at(0, 1) };
    run(&mut s, "table.merge", json!({}));
    assert_eq!(table(&s).unwrap().rows[0].cells.len(), 1);
    caret_in(&mut s, 0, 0, 0);
    run(&mut s, "text.insert", json!({"text": "Title"}));
    caret_in(&mut s, 1, 0, 0);
    run(&mut s, "text.insert", json!({"text": "A"}));
    caret_in(&mut s, 1, 1, 0);
    run(&mut s, "text.insert", json!({"text": "B"}));
    if let Some(l) = lock {
        let p = |off| Pos { story: StoryRef::Body, path: wordcraft_doc::Path(vec![0, 0, 0, 0]), off };
        s.sel = Selection { anchor: p(0), focus: p(2) };
        run(&mut s, "developer.richText", json!({"tag": "ctl"}));
        run(&mut s, "developer.properties", json!({"control": "ctl", l: true}));
    }
    caret_in(&mut s, 1, 0, 0);
    s
}

/// The second column starts in the title and ends at the table's last position. Copy and Cut
/// take the whole table, including its control; only a selection of every cell removes it.
#[test]
fn cutting_a_column_that_copies_the_whole_table_keeps_the_grid() {
    use wordcraft_doc::{ContentControl, ControlWrap, Path};

    for (id, track) in [("edit.copy", false), ("edit.cut", false), ("edit.cut", true)] {
        let mut s = merged_title_table(None);
        s.doc.table_mut(StoryRef::Body, &Path(vec![0])).unwrap().controls =
            ControlWrap { open: vec![ContentControl { tag: "wrapped".into(), ..Default::default() }], close: 1 };
        s.doc.settings.track_changes = track;
        caret_in(&mut s, 1, 1, 0);
        run(&mut s, "table.selectColumn", json!({}));
        let before = s.doc.clone();
        run(&mut s, id, json!({}));
        let clip = s.clipboard.as_ref().unwrap();
        assert_eq!(clip.blocks.as_slice(), std::slice::from_ref(before.body[0].as_ref()), "{id}: the whole table with its control");
        if id == "edit.cut" {
            assert_eq!(table(&s).unwrap().rows[0].cells[0].span(), 2);
            if track {
                assert_eq!(cells(&s), [vec!["Title"], vec!["A", "B"]]);
                assert!(cells_deleted(&s, &[(0, 0), (1, 0), (1, 1)]));
            } else {
                assert_eq!(cells(&s), [vec![""], vec!["", ""]]);
            }
            run(&mut s, "edit.undo", json!({}));
        }
        assert_eq!(s.doc, before, "{id}, tracking {track}");
    }
}

#[test]
fn pasting_a_table_keeps_the_control_id_on_the_original_or_moves_it_with_the_table() {
    use wordcraft_doc::{ContentControl, ControlWrap, Path};

    let control = ContentControl { id: Some(36), tag: "grid".into(), title: "Schedule".into(), block: true, ..Default::default() };
    for (select, action, expected) in [
        ("table.selectColumn", "edit.cut", vec![control.id, None]),
        ("table.selectTable", "edit.copy", vec![control.id, None]),
        ("table.selectTable", "edit.cut", vec![control.id]),
    ] {
        let mut s = merged_title_table(None);
        s.doc.table_mut(StoryRef::Body, &Path(vec![0])).unwrap().controls = ControlWrap { open: vec![control.clone()], close: 1 };
        run(&mut s, "caret.docEnd", json!({}));
        run(&mut s, "text.insert", json!({"text": "Divider\r", "raw": true}));
        caret_in(&mut s, 1, 1, 0);
        run(&mut s, select, json!({}));
        run(&mut s, action, json!({}));
        let before = s.doc.clone();
        run(&mut s, "caret.docEnd", json!({}));
        run(&mut s, "edit.paste", json!({}));

        let reopened = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
        for doc in [&s.doc, &reopened] {
            let tables: Vec<_> = doc.body.iter().filter_map(|b| b.as_table()).collect();
            let mut ids = Vec::new();
            for t in &tables {
                assert_eq!((t.controls.open.len(), t.controls.close), (1, 1));
                let c = &t.controls.open[0];
                assert_eq!((&c.tag, &c.title), (&control.tag, &control.title));
                ids.push(c.id);
            }
            assert_eq!(ids, expected, "{select}, {action}");
            let pasted = tables.last().unwrap();
            assert_eq!(pasted.rows[0].cells[0].span(), 2);
            assert_eq!(crate::cmd::table::cell_text(&pasted.rows[1].cells[1]), "B");
        }
        let clip = s.clipboard.as_ref().unwrap().blocks[0].as_table().unwrap();
        assert_eq!(clip.controls.open[0], control);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.doc, before);
    }
}

fn inline_field(id: i64) -> wordcraft_doc::Paragraph {
    use wordcraft_doc::{ContentControl, Paragraph};

    let mut p = Paragraph::with_text("entry", Default::default());
    let control = ContentControl { id: Some(id), tag: "other".into(), ..Default::default() };
    p.insert_object(0, InlineObject::ControlStart { control: Box::new(control) }, &Default::default()).unwrap();
    p.insert_object(p.len(), InlineObject::ControlEnd, &Default::default()).unwrap();
    p
}

#[test]
fn pasting_a_table_checks_each_wrapper_against_other_stories_and_the_paste_itself() {
    use std::sync::Arc;
    use wordcraft_doc::edit::Fragment;
    use wordcraft_doc::{Block, ContentControl, ControlWrap, Document, Paragraph, PartKind, para_block};

    // The paste replaces the entire field, freeing its id for the incoming cell.
    let mut s = Session::new(Document::new());
    let replaced = inline_field(11);
    s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, replaced.len()) };
    s.doc.body = vec![para_block(replaced)];
    // As in a deep table opened from DOCX, the field is below the editing limit.
    let mut block = para_block(inline_field(-9));
    for _ in 0..=wordcraft_doc::table::MAX_TABLE_DEPTH {
        let mut outer = Table::new(1, 1, 100.0);
        outer.rows[0].cells[0].blocks.insert(0, block);
        block = Arc::new(Block::Table(outer));
    }
    let id = s.doc.add_part(PartKind::Header, vec![block, para_block(Paragraph::new())]);
    s.doc.last_section.headers.default = Some(id);

    let wrap = |id| ControlWrap { open: vec![ContentControl { id, tag: "same".into(), ..Default::default() }], close: 1 };
    let mut t = Table::new(1, 1, 100.0);
    t.controls = wrap(Some(-9));
    t.rows[0].controls = wrap(Some(8));
    t.rows[0].cells[0].controls = wrap(None);
    let mut nested = Table::new(1, 1, 80.0);
    nested.controls = wrap(Some(8));
    nested.rows[0].cells[0].controls = wrap(Some(11));
    t.rows[0].cells[0].blocks.insert(0, Arc::new(Block::Table(nested)));
    s.clipboard = Some(Fragment::new(vec![Block::Table(t)], Default::default(), Default::default()));
    run(&mut s, "edit.paste", json!({}));

    let t = table(&s).unwrap();
    assert_eq!(t.controls, wrap(None));
    assert_eq!(t.rows[0].controls, wrap(Some(8)));
    assert_eq!(t.rows[0].cells[0].controls, wrap(None));
    let inner = t.rows[0].cells[0].blocks[0].as_table().unwrap();
    assert_eq!(inner.controls, wrap(None));
    assert_eq!(inner.rows[0].cells[0].controls, wrap(Some(11)));
}

#[test]
fn pasting_a_table_omits_a_wrapper_id_that_an_inline_control_in_the_paste_uses() {
    use std::sync::Arc;
    use wordcraft_doc::edit::Fragment;
    use wordcraft_doc::{Block, ContentControl, ControlWrap, Document, Paragraph, para_block};

    let mut field = Paragraph::with_text("entry", Default::default());
    let control = ContentControl { id: Some(7), tag: "inline".into(), ..Default::default() };
    field.insert_object(0, InlineObject::ControlStart { control: Box::new(control) }, &Default::default()).unwrap();
    field.insert_object(field.len(), InlineObject::ControlEnd, &Default::default()).unwrap();

    let wrap = |id| ControlWrap { open: vec![ContentControl { id, tag: "same".into(), ..Default::default() }], close: 1 };
    let mut t = Table::new(1, 1, 100.0);
    t.controls = wrap(Some(7));
    t.rows[0].cells[0].blocks.insert(0, Arc::new(para_block(field.clone()).as_ref().clone()));
    let mut s = Session::new(Document::new());
    s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 0) };
    s.clipboard = Some(Fragment::new(vec![Block::Table(t)], Default::default(), Default::default()));
    run(&mut s, "edit.paste", json!({}));

    let t = table(&s).unwrap();
    assert_eq!(t.controls, wrap(None));
    let mut ids = Vec::new();
    wordcraft_doc::control::walk_controls(&s.doc.body, &mut |c| ids.push(c.id));
    assert_eq!(ids, vec![None, Some(7)]);
}

#[test]
fn pasting_a_table_keeps_a_wrapper_id_that_only_a_replaced_text_box_held() {
    use wordcraft_doc::edit::Fragment;
    use wordcraft_doc::{Block, CharProps, ContentControl, ControlWrap, Document, Paragraph, PartKind, para_block};

    let mut field = Paragraph::with_text("entry", Default::default());
    let control = ContentControl { id: Some(11), tag: "inside".into(), ..Default::default() };
    field.insert_object(0, InlineObject::ControlStart { control: Box::new(control) }, &Default::default()).unwrap();
    field.insert_object(field.len(), InlineObject::ControlEnd, &Default::default()).unwrap();

    let mut s = Session::new(Document::new());
    let story = s.doc.add_part(PartKind::TextBox, vec![para_block(field)]);
    let shape = InlineObject::Shape {
        kind: wordcraft_doc::para::ShapeKind::TextBox,
        w: 50.0,
        h: 20.0,
        fill: None,
        stroke: None,
        stroke_width: 0.0,
        float: Default::default(),
        story: Some(story),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    s.doc.insert_object(&Pos::body(0, 0), shape, &CharProps::default()).unwrap();
    let anchor_len = s.doc.para_at(&Pos::body(0, 0)).unwrap().len();
    s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, anchor_len) };

    let wrap = ControlWrap { open: vec![ContentControl { id: Some(11), tag: "same".into(), ..Default::default() }], close: 1 };
    let mut t = Table::new(1, 1, 100.0);
    t.controls = wrap.clone();
    s.clipboard = Some(Fragment::new(vec![Block::Table(t)], Default::default(), Default::default()));
    run(&mut s, "edit.paste", json!({}));

    assert!(s.doc.parts.is_empty(), "the replaced box's story is dropped");
    assert_eq!(table(&s).unwrap().controls, wrap);
}

/// A tracked cut leaves the table in place, its content struck: accepting the move empties
/// the source without removing it, so it keeps the id and the pasted table goes without.
#[test]
fn a_tracked_move_of_a_wrapped_table_leaves_the_id_on_the_source_table() {
    use wordcraft_doc::{ContentControl, ControlWrap, Path};

    let control = ContentControl { id: Some(36), tag: "grid".into(), block: true, ..Default::default() };
    for select in ["table.selectTable", "table.selectColumn"] {
        let mut s = merged_title_table(None);
        s.doc.table_mut(StoryRef::Body, &Path(vec![0])).unwrap().controls = ControlWrap { open: vec![control.clone()], close: 1 };
        run(&mut s, "caret.docEnd", json!({}));
        run(&mut s, "text.insert", json!({"text": "Divider\r", "raw": true}));
        run(&mut s, "review.trackChanges", json!({"value": true}));
        caret_in(&mut s, 1, 1, 0);
        run(&mut s, select, json!({}));
        run(&mut s, "edit.cut", json!({}));
        run(&mut s, "caret.docEnd", json!({}));
        run(&mut s, "edit.paste", json!({}));
        let ids = |s: &Session| s.doc.body.iter().filter_map(|b| b.as_table()).map(|t| t.controls.open[0].id).collect::<Vec<_>>();
        assert_eq!(ids(&s), vec![control.id, None], "{select}");
        run(&mut s, "review.acceptAll", json!({}));
        assert_eq!(ids(&s), vec![control.id, None], "{select}: accepted");
    }
}

/// Two separate text boxes, each anchored in its own paragraph, holding controls 11 and 12.
fn boxes_session() -> (Session, u32, u32) {
    use wordcraft_doc::{CharProps, ContentControl, Document, Paragraph, PartKind, para_block};

    let story = |id: i64| {
        let mut field = Paragraph::with_text("entry", Default::default());
        let control = ContentControl { id: Some(id), tag: "inside".into(), ..Default::default() };
        field.insert_object(0, InlineObject::ControlStart { control: Box::new(control) }, &Default::default()).unwrap();
        field.insert_object(field.len(), InlineObject::ControlEnd, &Default::default()).unwrap();
        vec![para_block(field)]
    };
    let shape = |story| InlineObject::Shape {
        kind: wordcraft_doc::para::ShapeKind::TextBox,
        w: 50.0,
        h: 20.0,
        fill: None,
        stroke: None,
        stroke_width: 0.0,
        float: Default::default(),
        story: Some(story),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    let mut s = Session::new(Document::from_text("one\ntwo"));
    let (first, second) = (s.doc.add_part(PartKind::TextBox, story(11)), s.doc.add_part(PartKind::TextBox, story(12)));
    s.doc.insert_object(&Pos::body(0, 0), shape(first), &CharProps::default()).unwrap();
    s.doc.insert_object(&Pos::body(1, 0), shape(second), &CharProps::default()).unwrap();
    (s, first, second)
}

/// [`boxes_session`] with the first box linked to the second.
fn linked_boxes_session() -> (Session, u32, u32) {
    let (mut s, head, follower) = boxes_session();
    s.doc.parts.get_mut(&head).unwrap().body.next = Some(follower);
    (s, head, follower)
}

/// Paste a table with one wrapper, `id`, over the whole of paragraph `para`.
fn paste_wrapped_table_over(s: &mut Session, para: usize, id: i64) {
    use wordcraft_doc::edit::Fragment;
    use wordcraft_doc::{Block, ContentControl, ControlWrap};

    let len = s.doc.para_at(&Pos::body(para, 0)).unwrap().len();
    s.sel = Selection { anchor: Pos::body(para, 0), focus: Pos::body(para, len) };
    let mut t = Table::new(1, 1, 100.0);
    t.controls = ControlWrap { open: vec![ContentControl { id: Some(id), tag: "same".into(), ..Default::default() }], close: 1 };
    let clip = Fragment::new(vec![Block::Table(t)], Default::default(), Default::default());
    s.clipboard = Some(clip.clone());
    run(s, "edit.paste", json!({}));
    assert_eq!(s.clipboard, Some(clip));
}

fn control_ids(s: &Session) -> Vec<Option<i64>> {
    let mut ids = Vec::new();
    let mut add = |bl: &wordcraft_doc::Blocks| wordcraft_doc::control::walk_controls(bl, &mut |c| ids.push(c.id));
    add(&s.doc.body);
    for p in s.doc.parts.values() {
        add(&p.blocks);
    }
    ids
}

#[test]
fn pasting_a_table_over_a_chain_head_drops_the_id_the_promoted_text_keeps() {
    let (mut s, head, follower) = linked_boxes_session();
    paste_wrapped_table_over(&mut s, 0, 11);
    // The follower now shows the head's text, with its control 11.
    assert_eq!(s.doc.parts.keys().copied().collect::<Vec<_>>(), vec![follower]);
    assert!(!s.doc.parts.contains_key(&head));
    assert_eq!(table(&s).unwrap().controls.open[0].id, None);
    assert_eq!(control_ids(&s).iter().filter(|id| **id == Some(11)).count(), 1);
}

#[test]
fn pasting_a_table_over_a_chain_follower_keeps_the_id_only_the_dropped_text_held() {
    let (mut s, head, follower) = linked_boxes_session();
    paste_wrapped_table_over(&mut s, 1, 12);
    // The head links on to nothing, and the follower's text is gone with its anchor.
    assert_eq!(s.doc.parts.keys().copied().collect::<Vec<_>>(), vec![head]);
    assert!(!s.doc.parts.contains_key(&follower));
    assert_eq!(table(&s).unwrap().controls.open[0].id, Some(12));
    assert_eq!(control_ids(&s).iter().filter(|id| **id == Some(12)).count(), 1);
}

/// Link the first box to a new, empty one, move the box holding control 12 into the text of the
/// head or the follower, and paste a table with that id over the head. Also returns the moved box.
fn paste_over_head_with_nested_box(in_head: bool) -> (Session, u32) {
    let (mut s, head, _) = boxes_session();
    let target = s.doc.end_of(StoryRef::Body);
    s.sel = Selection::caret(target.clone());
    let follower = run(&mut s, "insert.textBox", json!({}))["story"].as_u64().unwrap() as u32;
    s.sel = Selection::caret(s.doc.start_of(StoryRef::Part(head)));
    run(&mut s, "shape.link", json!({"target": target}));

    s.sel = Selection { anchor: Pos::body(1, 0), focus: Pos::body(1, OBJ.len_utf8()) };
    run(&mut s, "edit.cut", json!({}));
    let at = s.doc.start_of(StoryRef::Part(if in_head { head } else { follower }));
    s.sel = Selection::caret(at.clone());
    run(&mut s, "edit.paste", json!({}));
    let nested = s.doc.para_at(&at).unwrap().objects.iter().find_map(InlineObject::text_box).unwrap();
    assert_eq!(s.doc.control_ranges(StoryRef::Part(nested))[0].control.id, Some(12));

    paste_wrapped_table_over(&mut s, 0, 12);
    (s, nested)
}

#[test]
fn pasting_over_a_chain_head_keeps_the_id_of_a_nested_box_in_the_displaced_text() {
    let (s, nested) = paste_over_head_with_nested_box(false);
    // The follower shows the head's text now, so the box in its own text is gone.
    assert!(!s.doc.parts.contains_key(&nested));
    assert_eq!(table(&s).unwrap().controls.open[0].id, Some(12));
}

#[test]
fn pasting_over_a_chain_head_omits_the_id_of_a_nested_box_in_the_promoted_text() {
    let (s, nested) = paste_over_head_with_nested_box(true);
    assert_eq!(s.doc.control_ranges(StoryRef::Part(nested))[0].control.id, Some(12));
    assert_eq!(table(&s).unwrap().controls.open[0].id, None);
}

/// A column through the merged title copies all the text. A tracked Paste should link
/// to this Cut, even if an earlier Cut put exactly the same text on the clipboard.
#[test]
fn pasting_a_cut_column_links_the_table_text_not_an_earlier_cut() {
    for (earlier, moves) in [(true, true), (false, true), (true, false)] {
        let mut s = merged_title_table(None);
        run(&mut s, "caret.docEnd", json!({}));
        run(&mut s, "text.insert", json!({"text": "Title\rA\tB\r", "raw": true}));
        s.doc.settings.track_changes = true;
        if earlier {
            s.sel = Selection { anchor: Pos::body(1, 0), focus: Pos::body(2, 3) };
            run(&mut s, "edit.cut", json!({}));
        }
        if !moves {
            run(&mut s, "review.trackingOptions", json!({"trackMoves": false}));
        }
        caret_in(&mut s, 1, 1, 0);
        run(&mut s, "table.selectColumn", json!({}));
        let pending = s.pending_move.as_ref().map(|_| s.clipboard_text.clone());
        let before = s.doc.clone();
        run(&mut s, "edit.cut", json!({}));
        if earlier {
            assert_eq!(pending.as_ref(), Some(&s.clipboard_text));
        }
        let cut = s.doc.clone();
        run(&mut s, "caret.docEnd", json!({}));
        assert!(s.sel.focus.path.cell().is_none());
        run(&mut s, "edit.paste", json!({}));
        let changes = run(&mut s, "review.changes", json!({}));
        let changes = changes.as_array().unwrap();
        if earlier {
            let old = changes.iter().find(|c| c["start"]["path"] == json!([1])).unwrap();
            assert_eq!(old["kind"], "delete", "the earlier cut is not the move source");
        }
        // The two tables, not the surrounding paragraph marks. Even A, taken by the
        // widened copy, belongs to the same move as the title and B.
        let mut cells = changes.iter().filter(|c| c["start"]["path"].as_array().unwrap().len() > 1);
        let name = changes[0]["move"].as_str();
        assert_eq!(name.is_some(), moves);
        let kinds = if moves { ["moveFrom", "moveTo"] } else { ["delete", "insert"] };
        for kind in kinds {
            for text in ["Title", "A", "B"] {
                let change = cells.next().unwrap();
                assert_eq!(change["kind"], kind);
                assert_eq!(change["text"], text);
                assert_eq!(change["move"].as_str(), name);
            }
        }
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.doc, cut);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.doc, before);
    }
}

#[test]
fn delete_columns_leaves_a_merged_cell_that_keeps_a_column_alone() {
    // With the caret in A, and with A's column selected, which has the title in it.
    for (selected, command) in [(false, "table.deleteColumn"), (true, "table.deleteColumn"), (true, "text.backspace")] {
        let delete = |s: &mut Session| {
            if selected {
                run(s, "table.selectColumn", json!({}));
            }
            run(s, command, json!({}));
        };
        // Tracked: only A is marked deleted, not the merged title.
        let mut s = merged_title_table(None);
        run(&mut s, "review.trackChanges", json!({"value": true}));
        delete(&mut s);
        assert!(cells_deleted(&s, &[(1, 0)]));
        assert!(!cells_deleted(&s, &[(0, 0)]), "the merged title was struck");
        assert!(!cells_deleted(&s, &[(1, 1)]));
        // Untracked: a lockDelete control in the title doesn't stop the column going.
        let mut s = merged_title_table(Some("lockDelete"));
        delete(&mut s);
        assert_eq!(table(&s).map(|t| t.grid.len()), Some(1));
        assert_eq!(s.doc.control_ranges(StoryRef::Body).len(), 1);
    }
}

#[test]
fn tracked_row_and_column_deletes_over_tracked_changes_reject_back_to_the_original() {
    for id in ["table.deleteRow", "table.deleteColumn"] {
        let mut s = table_session();
        run(&mut s, "review.trackChanges", json!({"value": true}));
        caret_in(&mut s, 0, 0, 2);
        run(&mut s, "text.insert", json!({"text": "x"}));
        let me = s.author.clone();
        s.author = "Other".into();
        caret_in(&mut s, 0, 1, 2);
        run(&mut s, "text.insert", json!({"text": "y"}));
        caret_in(&mut s, 1, 0, 2);
        run(&mut s, "text.insert", json!({"text": "z"}));
        // And a deletion already there.
        s.sel = Selection {
            anchor: Pos { story: StoryRef::Body, path: wordcraft_doc::Path(vec![0, 0, 0, 0]), off: 0 },
            focus: Pos { story: StoryRef::Body, path: wordcraft_doc::Path(vec![0, 0, 0, 0]), off: 1 },
        };
        run(&mut s, "text.delete", json!({}));
        s.author = me;
        caret_in(&mut s, 0, 0, 0);
        run(&mut s, id, json!({}));
        run(&mut s, "review.rejectAll", json!({}));
        assert_eq!(cells(&s), [["A1", "B1"], ["A2", "B2"]], "{id}");
        assert!(s.doc.revisions.is_empty(), "{id}");
    }
}

fn tracked_hello() -> Session {
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "text.insert", json!({"text": "hello world"}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.all", json!({}));
    run(&mut s, "format.changeCase", json!({"mode": "upper"}));
    assert_eq!(visible(&s), "HELLO WORLD");
    s
}

#[test]
fn tracked_change_case_twice_reads_only_the_live_text() {
    let mut s = tracked_hello();
    run(&mut s, "format.changeCase", json!({"mode": "title"}));
    assert_eq!(visible(&s), "Hello World");
    // Shift+F3 goes on from UPPERCASE as it does untracked.
    let mut plain = Session::new(wordcraft_doc::Document::new());
    run(&mut plain, "text.insert", json!({"text": "HELLO WORLD"}));
    run(&mut plain, "select.all", json!({}));
    run(&mut plain, "format.changeCase", json!({}));
    let mut s = tracked_hello();
    run(&mut s, "format.changeCase", json!({}));
    assert_eq!(visible(&s), plain.doc.plain_text(StoryRef::Body));
    run(&mut s, "review.rejectAll", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "hello world");
}

#[test]
fn tracked_change_case_handles_sharp_s_and_mixed_formatting() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "text.insert", json!({"text": "straße ab"}));
    s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 3) };
    run(&mut s, "format.bold", json!({}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.all", json!({}));
    run(&mut s, "format.changeCase", json!({"mode": "upper"}));
    assert_eq!(visible(&s), "STRASSE AB");
    // Each inserted stretch keeps its run's formatting.
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    let live: Vec<(String, bool)> =
        p.run_ranges().filter(|(_, c)| c.del.is_none()).map(|(r, c)| (p.text[r].to_string(), c.bold == Some(true))).collect();
    let bold: String = live.iter().filter(|x| x.1).map(|x| x.0.as_str()).collect();
    assert_eq!(bold, "STR");
    run(&mut s, "review.rejectAll", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "straße ab");
}

#[test]
fn tracked_delete_of_struck_table_text_keeps_it_for_reject_all() {
    for id in ["table.deleteTable", "table.deleteRow", "table.deleteColumn", "table.deleteCells"] {
        let mut s = table_session();
        run(&mut s, "review.trackChanges", json!({"value": true}));
        run(&mut s, id, json!({}));
        caret_in(&mut s, 0, 0, 0);
        // Pressed again: the text is already struck, so nothing is removed outright.
        let before = s.doc.clone();
        assert!(s.run(id, &json!({})).is_err(), "{id}");
        assert_eq!(s.doc, before, "{id}");
        assert!(s.status.contains("already marked deleted"), "{id}: {}", s.status);
        run(&mut s, "review.rejectAll", json!({}));
        assert_eq!(cells(&s), [["A1", "B1"], ["A2", "B2"]], "{id}");
    }
}

#[derive(Clone, Copy, Debug)]
enum Slot {
    FootnoteSeparator,
    EndnoteSeparator,
    FootnoteContinuationSeparator,
    EndnoteContinuationSeparator,
    FootnoteContinuationNotice,
    EndnoteContinuationNotice,
}

const SLOTS: [Slot; 6] = [
    Slot::FootnoteSeparator,
    Slot::EndnoteSeparator,
    Slot::FootnoteContinuationSeparator,
    Slot::EndnoteContinuationSeparator,
    Slot::FootnoteContinuationNotice,
    Slot::EndnoteContinuationNotice,
];

fn slot_mut(doc: &mut wordcraft_doc::Document, slot: Slot) -> &mut Option<wordcraft_doc::Blocks> {
    match slot {
        Slot::FootnoteSeparator => &mut doc.footnote_separators.separator,
        Slot::EndnoteSeparator => &mut doc.endnote_separators.separator,
        Slot::FootnoteContinuationSeparator => &mut doc.footnote_separators.continuation_separator,
        Slot::EndnoteContinuationSeparator => &mut doc.endnote_separators.continuation_separator,
        Slot::FootnoteContinuationNotice => &mut doc.footnote_separators.continuation_notice,
        Slot::EndnoteContinuationNotice => &mut doc.endnote_separators.continuation_notice,
    }
}

/// A session whose note separator `slot` holds the text "SEP" as a tracked insertion (revision 0).
fn tracked_separator_session(slot: Slot) -> Session {
    let mut doc = wordcraft_doc::Document::new();
    doc.revisions.push(wordcraft_doc::Revision {
        kind: wordcraft_doc::RevisionKind::Insert,
        author: "Alice".into(),
        date: String::new(),
        move_name: None,
        date_utc: None,
    });
    let props = wordcraft_doc::CharProps { ins: Some(0), ..Default::default() };
    let p = wordcraft_doc::Paragraph::with_text("SEP", props);
    *slot_mut(&mut doc, slot) = Some(vec![wordcraft_doc::para_block(p)]);
    Session::new(doc)
}

fn separator_para(s: &mut Session, slot: Slot) -> wordcraft_doc::Paragraph {
    slot_mut(&mut s.doc, slot).as_ref().and_then(|b| b.iter().find_map(|b| b.as_para())).expect("separator").clone()
}

#[test]
fn pasting_a_table_respects_control_ids_in_note_separators() {
    use wordcraft_doc::{Document, para_block};

    for slot in SLOTS {
        let note = match slot {
            Slot::FootnoteSeparator | Slot::FootnoteContinuationSeparator | Slot::FootnoteContinuationNotice => "references.footnote",
            Slot::EndnoteSeparator | Slot::EndnoteContinuationSeparator | Slot::EndnoteContinuationNotice => "references.endnote",
        };
        let mut s = Session::new(Document::from_text("Keep the note\nReplace this"));
        run(&mut s, note, json!({"text": "Note"}));
        *slot_mut(&mut s.doc, slot) = Some(vec![para_block(inline_field(12))]);
        let before = s.doc.clone();
        for (id, expected) in [(12, None), (13, Some(13))] {
            paste_wrapped_table_over(&mut s, 1, id);
            let check = |s: &mut Session| {
                let p = separator_para(s, slot);
                let [InlineObject::ControlStart { control }, InlineObject::ControlEnd] = p.objects.as_slice() else {
                    panic!("missing control in {slot:?}");
                };
                assert_eq!(control.id, Some(12), "{slot:?}");
                assert_eq!(table(s).unwrap().controls.open[0].id, expected, "{slot:?}");
            };
            check(&mut s);
            let reopened = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
            check(&mut Session::new(reopened));
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(s.doc, before, "{slot:?}");
        }
    }
}

#[test]
fn accept_all_resolves_note_separator_revisions() {
    for slot in SLOTS {
        let mut s = tracked_separator_session(slot);
        run(&mut s, "review.acceptAll", json!({}));
        let p = separator_para(&mut s, slot);
        assert_eq!(p.plain_text(), "SEP", "{slot:?}");
        assert!(p.run_ranges().all(|(_, c)| c.ins.is_none() && c.del.is_none()), "{slot:?}");
    }
}

#[test]
fn reject_all_resolves_note_separator_revisions() {
    for slot in SLOTS {
        let mut s = tracked_separator_session(slot);
        run(&mut s, "review.rejectAll", json!({}));
        assert_eq!(separator_para(&mut s, slot).plain_text(), "", "{slot:?}");
    }
}

#[test]
fn new_tracked_change_does_not_alias_separator_revision() {
    for slot in SLOTS {
        let mut s = tracked_separator_session(slot);
        run(&mut s, "review.acceptAll", json!({}));
        s.author = "Bob".into();
        run(&mut s, "review.trackChanges", json!({"value": true}));
        run(&mut s, "text.insert", json!({"text": "NEW "}));
        let p = separator_para(&mut s, slot);
        assert!(p.run_ranges().all(|(_, c)| c.ins.is_none() && c.del.is_none()), "{slot:?}");
    }
}
