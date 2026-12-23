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

#[test]
fn delete_columns_leaves_a_merged_cell_that_keeps_a_column_alone() {
    // Tracked: only A is marked deleted, not the merged title.
    let mut s = merged_title_table(None);
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "table.deleteColumn", json!({}));
    assert!(cells_deleted(&s, &[(1, 0)]));
    assert!(!cells_deleted(&s, &[(0, 0)]), "the merged title was struck");
    assert!(!cells_deleted(&s, &[(1, 1)]));
    // Untracked: a lockDelete control in the title doesn't stop the column going.
    let mut s = merged_title_table(Some("lockDelete"));
    run(&mut s, "table.deleteColumn", json!({}));
    assert_eq!(table(&s).map(|t| t.grid.len()), Some(1));
    assert_eq!(s.doc.control_ranges(StoryRef::Body).len(), 1);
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
    EndnoteContinuationNotice,
}

const SLOTS: [Slot; 4] = [Slot::FootnoteSeparator, Slot::EndnoteSeparator, Slot::FootnoteContinuationSeparator, Slot::EndnoteContinuationNotice];

fn slot_mut(doc: &mut wordcraft_doc::Document, slot: Slot) -> &mut Option<wordcraft_doc::Blocks> {
    match slot {
        Slot::FootnoteSeparator => &mut doc.footnote_separators.separator,
        Slot::EndnoteSeparator => &mut doc.endnote_separators.separator,
        Slot::FootnoteContinuationSeparator => &mut doc.footnote_separators.continuation_separator,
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

/// What Reject All has to bring back: each cell's span, vertical merge, width, text and insertion
/// mark, row by row, and the grid (widths in tenths of a point, to leave out rounding noise).
fn table_shape(t: &Table) -> Value {
    let tenths = |w: f32| (w * 10.0).round() as i64;
    let cell = |c: &wordcraft_doc::Cell| {
        let text: Vec<String> = c.blocks.iter().filter_map(|b| b.as_para()).map(|p| p.plain_text()).collect();
        json!([c.props.span, format!("{:?}", c.props.vmerge), c.props.width.map(tenths), text, c.props.ins.is_some()])
    };
    json!({
        "grid": t.grid.iter().map(|w| tenths(*w)).collect::<Vec<_>>(),
        "rows": t.rows.iter().map(|r| json!([r.props.grid_before, r.props.grid_after, r.cells.iter().map(cell).collect::<Vec<_>>()])).collect::<Vec<_>>(),
    })
}

fn shape_of(s: &Session) -> Value {
    table_shape(table(s).unwrap())
}

/// A 3×3 table with the first row's left two cells merged and the last column's lower two merged.
fn merged_grid() -> Session {
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "insert.table", json!({"rows": 3, "cols": 3}));
    let at = |r, c| Pos { story: StoryRef::Body, path: wordcraft_doc::Path(vec![0, r, c, 0]), off: 0 };
    for (anchor, focus) in [(at(0, 0), at(0, 1)), (at(1, 2), at(2, 2))] {
        s.sel = Selection { anchor, focus };
        run(&mut s, "table.merge", json!({}));
    }
    // A merge keeps the first cell's preferred width; a column insert syncs widths to the grid, as
    // files from Word already have them.
    let t = s.doc.table_mut(StoryRef::Body, &wordcraft_doc::Path(vec![0])).unwrap();
    t.rows[0].cells[0].props.width = Some(t.grid[0] + t.grid[1]);
    for (r, c) in [(0, 0), (0, 1), (1, 0), (1, 1), (1, 2), (2, 0), (2, 1)] {
        caret_in(&mut s, r, c, 0);
        run(&mut s, "text.insert", json!({"text": format!("r{r}c{c}")}));
    }
    s
}

fn reopened(s: &Session) -> Session {
    Session::new(wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap())
}

/// #11732: an inserted column is a tracked change; Reject All takes it out, leaving the table as it
/// was, and Accept All keeps it, before and after a DOCX round trip.
#[test]
fn tracked_column_insert_accepts_and_rejects() {
    let (left, right) = ("table.insertColumnLeft", "table.insertColumnRight");
    // Both edges, inside a merged cell, beside a vertical merge, and twice.
    let cases: [(&[&str], (u32, u32)); 6] =
        [(&[left], (1, 0)), (&[right], (1, 2)), (&[right], (1, 0)), (&[left], (0, 1)), (&[right, right], (1, 1)), (&[left, right], (2, 0))];
    for (commands, (r, c)) in cases {
        let what = format!("{commands:?} at {r},{c}");
        let mut s = merged_grid();
        let before = shape_of(&s);
        run(&mut s, "review.trackChanges", json!({"value": true}));
        caret_in(&mut s, r, c, 0);
        for id in commands {
            run(&mut s, id, json!({}));
            run(&mut s, "text.insert", json!({"text": "new"}));
        }
        let inserted = shape_of(&s);
        assert_ne!(inserted, before, "{what}");

        for mut doc in [reopened(&s), s] {
            assert_eq!(shape_of(&doc), inserted, "{what}: the marks survive saving");
            let mut kept = Session::new(doc.doc.clone());
            run(&mut kept, "review.acceptAll", json!({}));
            assert!(table(&kept).unwrap().rows.iter().flat_map(|r| &r.cells).all(|c| c.props.ins.is_none()), "{what}");
            assert_eq!(table(&kept).unwrap().grid.len(), 3 + commands.len(), "{what}");
            assert!(kept.doc.revisions.is_empty(), "{what}");

            run(&mut doc, "review.rejectAll", json!({}));
            assert_eq!(shape_of(&doc), before, "{what}");
            assert!(doc.doc.revisions.is_empty(), "{what}");
            assert!(doc.doc.para(StoryRef::Body, &doc.sel.focus.path).is_some(), "{what}: the caret is in a paragraph");
        }
    }
}

/// An inserted column lists as one change, and resolving it at any one of its cells, whether by
/// Next Change, the caret or a selection, resolves the whole column.
#[test]
fn one_cell_resolves_the_whole_inserted_column() {
    for (command, accept) in [("review.accept", true), ("review.reject", false)] {
        for how in ["navigate", "caret", "selection"] {
            let mut s = table_session();
            let before = shape_of(&s);
            run(&mut s, "review.trackChanges", json!({"value": true}));
            run(&mut s, "table.insertColumnRight", json!({}));
            let list = run(&mut s, "review.changes", json!({}));
            let kinds: Vec<&str> = list.as_array().unwrap().iter().filter_map(|c| c["kind"].as_str()).collect();
            assert_eq!(kinds, ["cellInsert"]);
            assert_eq!(run(&mut s, "file.inspect", json!({}))["found"]["revisions"], 2);
            match how {
                "navigate" => {
                    caret_in(&mut s, 0, 0, 0);
                    run(&mut s, "review.nextChange", json!({}));
                }
                "caret" => caret_in(&mut s, 1, 1, 0),
                _ => {
                    crate::cmd::table::select_range(&mut s, StoryRef::Body, &wordcraft_doc::Path(vec![0]), (1, 1), (0, 1)).unwrap();
                }
            }
            run(&mut s, command, json!({}));
            let t = table(&s).unwrap();
            assert!(t.rows.iter().flat_map(|r| &r.cells).all(|c| c.props.ins.is_none()), "{how} {command}");
            if accept {
                assert_eq!(t.grid.len(), 3, "{how}");
            } else {
                assert_eq!(table_shape(t), before, "{how}");
            }
        }
    }
}

/// A range that stops at the start of an inserted cell has none of it: the column stays pending.
/// One that takes in some of the cell's text resolves the column.
#[test]
fn a_range_ending_at_the_start_of_an_inserted_cell_leaves_the_column() {
    for command in ["review.accept", "review.reject"] {
        for (text, off, resolved) in [("", 0, false), ("new", 0, false), ("new", 1, true)] {
            let mut s = table_session();
            run(&mut s, "review.trackChanges", json!({"value": true}));
            run(&mut s, "table.insertColumnRight", json!({}));
            run(&mut s, "review.trackChanges", json!({"value": false}));
            caret_in(&mut s, 1, 1, 0);
            if !text.is_empty() {
                run(&mut s, "text.insert", json!({"text": text}));
            }
            let before = shape_of(&s);
            let at = |c, off| Pos { story: StoryRef::Body, path: wordcraft_doc::Path(vec![0, 1, c, 0]), off };
            s.sel = Selection { anchor: at(0, 0), focus: at(1, off) };
            run(&mut s, command, json!({}));
            assert_eq!(shape_of(&s) != before, resolved, "{command} {text:?} {off}");
        }
    }
}

/// Rejecting text typed into an inserted cell, as Next Change selects it, keeps the column; a row
/// added under it goes with the column when that is rejected.
#[test]
fn text_and_rows_in_an_inserted_column() {
    let mut s = table_session();
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "table.insertColumnRight", json!({}));
    run(&mut s, "text.insert", json!({"text": "new"}));
    caret_in(&mut s, 0, 0, 0);
    run(&mut s, "review.nextChange", json!({}));
    run(&mut s, "review.nextChange", json!({}));
    run(&mut s, "review.reject", json!({}));
    assert_eq!(cells(&s), [["A1", "", "B1"], ["A2", "", "B2"]]);
    run(&mut s, "table.insertRowBelow", json!({}));
    run(&mut s, "review.rejectAll", json!({}));
    let t = table(&s).unwrap();
    assert_eq!(t.grid.len(), 2);
    assert!(t.rows.len() == 3 && t.rows.iter().all(|r| r.cells.len() == 2), "{:?}", cells(&s));
}

/// Rejecting the navigated last column answers with a selection that is still in the document.
#[test]
fn rejecting_a_navigated_last_column_returns_a_live_selection() {
    let mut s = table_session();
    run(&mut s, "review.trackChanges", json!({"value": true}));
    caret_in(&mut s, 0, 1, 0);
    run(&mut s, "table.insertColumnRight", json!({}));
    run(&mut s, "review.nextChange", json!({}));
    let answer = run(&mut s, "review.reject", json!({}));
    assert!(s.doc.para(StoryRef::Body, &s.sel.focus.path).is_some());
    assert_eq!(answer, crate::cmd::sel_result(&s).unwrap());
}

/// A merged cell is a tracked insertion only when one revision inserted all of it, whichever of
/// its cells differs.
#[test]
fn a_merged_cell_keeps_only_an_insertion_all_its_cells_share() {
    for (marks, kept) in [([Some(0), Some(0)], true), ([None, Some(0)], false), ([Some(0), None], false), ([Some(0), Some(1)], false)] {
        for down in [true, false] {
            let mut s = table_session();
            let t = s.doc.table_mut(StoryRef::Body, &wordcraft_doc::Path(vec![0])).unwrap();
            t.rows[0].cells[0].props.ins = marks[0];
            let (r, c) = if down { (1, 0) } else { (0, 1) };
            t.rows[r].cells[c].props.ins = marks[1];
            t.merge(0, r, 0, c);
            let marked = t.rows.iter().flat_map(|r| &r.cells).any(|c| c.props.ins.is_some());
            assert_eq!(marked, kept, "{marks:?} down={down}");
        }
    }
}

/// Two pending columns merged in the first row stay there on Reject All; the other rows' original
/// cells stay under the same columns, wherever the pending ones are.
#[test]
fn rejecting_columns_kept_by_a_merge_leaves_original_cells_in_place() {
    // The pending columns left of, between and right of the original ones.
    for (command, c) in [("table.insertColumnLeft", 0), ("table.insertColumnRight", 0), ("table.insertColumnRight", 1)] {
        let mut s = table_session();
        run(&mut s, "review.trackChanges", json!({"value": true}));
        caret_in(&mut s, 0, c, 0);
        run(&mut s, command, json!({}));
        run(&mut s, command, json!({}));
        let t = s.doc.table_mut(StoryRef::Body, &wordcraft_doc::Path(vec![0])).unwrap();
        // Two insertions, whatever the clock says.
        let new: Vec<usize> = (0..4).filter(|&i| t.rows[0].cells[i].props.ins.is_some()).collect();
        assert_eq!(new.len(), 2);
        for row in &mut t.rows {
            row.cells[new[0]].props.ins = Some(0);
        }
        let other = crate::cmd::new_revision(&mut s, wordcraft_doc::RevisionKind::Insert);
        let t = s.doc.table_mut(StoryRef::Body, &wordcraft_doc::Path(vec![0])).unwrap();
        for row in &mut t.rows {
            row.cells[new[1]].props.ins = Some(other + 1);
        }
        t.merge(0, 0, new[0], new[1]);
        assert!(t.rows[0].cells.iter().all(|c| c.props.ins.is_none()), "{command} {c}");
        let columns = |s: &Session| {
            let t = table(s).unwrap();
            let at = |r: usize, text: &str| {
                let cell = t.rows[r].cells.iter().position(|c| c.blocks.iter().filter_map(|b| b.as_para()).any(|p| p.plain_text() == text));
                t.grid_col(r, cell.unwrap())
            };
            [at(0, "A1"), at(0, "B1"), at(1, "A2"), at(1, "B2")]
        };
        let before = columns(&s);
        run(&mut s, "review.rejectAll", json!({}));
        assert_eq!(columns(&s), before, "{command} {c}");
        assert_eq!(columns(&reopened(&s)), before, "{command} {c}: saved");
        let t = table(&s).unwrap();
        assert!(t.rows.iter().flat_map(|r| &r.cells).all(|c| c.props.ins.is_none()), "{command} {c}");
    }
}

/// Inspect Document counts an inserted column in a header, which Accept All and Reject All resolve.
#[test]
fn inspect_counts_a_column_inserted_in_a_header() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "insert.editHeader", json!({"page": 0}));
    run(&mut s, "insert.table", json!({"rows": 2, "cols": 2}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    assert_eq!(run(&mut s, "file.inspect", json!({}))["found"]["revisions"], 0);
    run(&mut s, "table.insertColumnRight", json!({}));
    assert_ne!(s.sel.focus.story, StoryRef::Body);
    assert_eq!(run(&mut s, "file.inspect", json!({}))["found"]["revisions"], 2);
    run(&mut s, "review.rejectAll", json!({}));
    assert_eq!(run(&mut s, "file.inspect", json!({}))["found"]["revisions"], 0);
}

/// Comparing with formatting left out keeps the base's pending column, in a nested table too, so
/// Reject All still takes it out.
#[test]
fn compare_without_formatting_keeps_a_pending_column() {
    for nested in [false, true] {
        let mut s = table_session();
        if nested {
            caret_in(&mut s, 0, 0, 0);
            run(&mut s, "insert.table", json!({"rows": 2, "cols": 2}));
        }
        run(&mut s, "review.trackChanges", json!({"value": true}));
        run(&mut s, "table.insertColumnRight", json!({}));
        // Each cell's mark in the outer table and in the ones inside it, in order.
        fn marks(t: &Table) -> Vec<bool> {
            let inner = |c: &wordcraft_doc::Cell| c.blocks.iter().filter_map(|b| b.as_table()).flat_map(marks).collect::<Vec<_>>();
            t.rows.iter().flat_map(|r| &r.cells).flat_map(|c| std::iter::once(c.props.ins.is_some()).chain(inner(c))).collect()
        }
        let marked = |s: &Session| marks(table(s).unwrap());
        let before = marked(&s);
        assert!(before.contains(&true));
        let mut revised = Session::new(s.doc.clone());
        run(&mut revised, "review.acceptAll", json!({}));
        let path = std::env::temp_dir().join(format!("wc-compare-pending-column-{nested}-{}.docx", std::process::id()));
        crate::io::save_path(&path, &revised.doc).unwrap();
        let compared = s.run("review.compare", &json!({"path": path.to_string_lossy(), "formatting": false}));
        let _ = std::fs::remove_file(&path);
        compared.unwrap();
        assert_eq!(marked(&s), before, "nested={nested}");
    }
}

/// Track Changes off, a column insert records nothing.
#[test]
fn untracked_column_insert_is_not_marked() {
    let mut s = table_session();
    run(&mut s, "table.insertColumnRight", json!({}));
    assert!(s.doc.revisions.is_empty());
    assert!(table(&s).unwrap().rows.iter().flat_map(|r| &r.cells).all(|c| c.props.ins.is_none()));
}

/// A file may mark any cell as inserted: rejecting them leaves a sound table, or none.
#[test]
fn rejecting_cell_insertions_on_arbitrary_cells_is_safe() {
    let all = [(0, 0), (0, 1), (1, 0), (1, 1), (1, 2), (2, 0), (2, 1)];
    let mut sets: Vec<Vec<(usize, usize)>> = all.iter().map(|&c| vec![c]).collect();
    sets.extend([all.to_vec(), vec![(0, 0), (0, 1)], vec![(1, 0), (1, 1), (1, 2)], vec![(1, 1), (2, 0)]]);
    for marked in sets {
        for command in ["review.rejectAll", "review.acceptAll"] {
            let mut s = merged_grid();
            let id = crate::cmd::new_revision(&mut s, wordcraft_doc::RevisionKind::Insert);
            let t = s.doc.table_mut(StoryRef::Body, &wordcraft_doc::Path(vec![0])).unwrap();
            for &(r, c) in &marked {
                t.rows[r].cells[c].props.ins = Some(id);
            }
            caret_in(&mut s, 2, 1, 0);
            run(&mut s, command, json!({}));
            assert!(s.doc.para(StoryRef::Body, &s.sel.focus.path).is_some(), "{command} {marked:?}");
            if let Some(t) = table(&s) {
                assert!(!t.rows.is_empty() && t.rows.iter().all(|r| !r.cells.is_empty()), "{command} {marked:?}");
                assert!(t.rows.iter().flat_map(|r| &r.cells).all(|c| c.props.ins.is_none()), "{command} {marked:?}");
                assert_ne!(t.rows[0].cells[0].props.vmerge, wordcraft_doc::props::VMerge::Continue, "{command} {marked:?}");
            } else {
                assert!(command == "review.rejectAll" && marked.len() == all.len(), "{command} {marked:?}");
                assert!(!s.doc.body.is_empty());
            }
        }
    }
}

/// #11732: merging, splitting cells and splitting a table can't be tracked. While Track Changes is
/// on they are refused, changing nothing, unless the caller accepts that; then Accept All and
/// Reject All both keep the result.
#[test]
fn untrackable_table_edits_are_refused_until_accepted() {
    let across = |s: &mut Session| {
        let at = |c| Pos { story: StoryRef::Body, path: wordcraft_doc::Path(vec![0, 0, c, 0]), off: 0 };
        s.sel = Selection { anchor: at(0), focus: at(1) };
    };
    let below = |s: &mut Session| caret_in(s, 1, 0, 0);
    let edits: [(&str, Value, &dyn Fn(&mut Session)); 4] = [
        ("table.merge", json!({}), &across),
        ("table.split", json!({"columns": 2}), &below),
        ("table.split", json!({"columns": 1}), &across),
        ("table.splitTable", json!({}), &below),
    ];
    for (id, mut params, select) in edits {
        let mut s = table_session();
        run(&mut s, "review.trackChanges", json!({"value": true}));
        select(&mut s);
        let (before, depth) = (s.doc.clone(), s.undo_depth());
        let error = s.run(id, &params).unwrap_err().to_string();
        assert!(error.contains("allowUntracked"), "{id}: {error}");
        assert_eq!(s.doc, before, "{id}");
        assert_eq!(s.undo_depth(), depth, "{id}");

        params["allowUntracked"] = json!(true);
        run(&mut s, id, params);
        let edited = s.doc.body.clone();
        assert_ne!(edited, before.body, "{id}");
        for resolve in ["review.acceptAll", "review.rejectAll"] {
            let mut r = Session::new(s.doc.clone());
            run(&mut r, resolve, json!({}));
            assert_eq!(r.doc.body, edited, "{id} {resolve}");
        }
    }
    // A split that changes nothing has nothing to record.
    let mut s = table_session();
    run(&mut s, "review.trackChanges", json!({"value": true}));
    let before = s.doc.clone();
    run(&mut s, "table.split", json!({"columns": 1, "rows": 1}));
    assert_eq!(s.doc, before);
    // An edit that can't be made says why, not that it can't be tracked.
    let mut s = table_session();
    run(&mut s, "review.trackChanges", json!({"value": true}));
    let error = s.run("table.merge", &json!({})).unwrap_err().to_string();
    assert!(!error.contains("allowUntracked"), "{error}");
}

/// Repeat doesn't carry the acceptance over to another merge or split.
#[test]
fn repeat_asks_again_before_an_untracked_split() {
    let mut s = table_session();
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "table.split", json!({"columns": 2, "allowUntracked": true}));
    let before = s.doc.clone();
    assert!(s.run("edit.repeat", &json!({})).is_err());
    assert_eq!(s.doc, before);
    run(&mut s, "edit.repeat", json!({"allowUntracked": true}));
    assert_ne!(s.doc.body, before.body);
}

/// A refused edit wasn't made: a macro being recorded and Repeat get only the accepted one.
#[test]
fn a_refused_untracked_edit_is_not_recorded_or_repeated() {
    let mut s = table_session();
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "para.alignCenter", json!({}));
    let repeat = s.last_command.clone();
    s.recording = Some(("m".into(), Vec::new()));
    assert!(s.run("table.split", &json!({"columns": 2})).is_err());
    assert_eq!(s.last_command, repeat);
    assert!(s.recording.as_ref().unwrap().1.is_empty());
    run(&mut s, "table.split", json!({"columns": 2, "allowUntracked": true}));
    assert_eq!(s.last_command.as_ref().unwrap().0, "table.split");
    assert_eq!(s.recording.as_ref().unwrap().1.len(), 1);
}

/// The eraser merges and Draw Table's lines split cells: refused the same way.
#[test]
fn eraser_and_drawn_lines_are_refused_while_tracking() {
    let mut s = table_session();
    let cell = |s: &mut Session| {
        s.layout().pages[0]
            .items
            .iter()
            .find_map(|it| match it {
                wordcraft_layout::Placed::Cell { rect, row: 0, cell: 0, .. } => Some(*rect),
                _ => None,
            })
            .unwrap()
    };
    let a = cell(&mut s);
    run(&mut s, "review.trackChanges", json!({"value": true}));
    let strokes = [
        ("table.eraser", json!({"page": 0, "x": a.right() + 0.5, "y": a.y + a.h / 2.0})),
        ("table.eraser", json!({"page": 0, "x": a.x + a.w / 2.0, "y": a.bottom() + 0.5})),
        ("table.draw", json!({"page": 0, "x0": a.x + a.w / 2.0, "y0": a.y + 1.0, "x1": a.x + a.w / 2.0, "y1": a.bottom() - 1.0})),
        ("table.draw", json!({"page": 0, "x0": a.x + 1.0, "y0": a.y + a.h / 2.0, "x1": a.right() - 1.0, "y1": a.y + a.h / 2.0})),
    ];
    for (id, mut params) in strokes {
        let before = s.doc.clone();
        let error = s.run(id, &params).unwrap_err().to_string();
        assert!(error.contains("allowUntracked"), "{id}: {error}");
        assert_eq!(s.doc, before, "{id}");
        params["allowUntracked"] = json!(true);
        let mut accepted = Session::new(s.doc.clone());
        run(&mut accepted, id, params);
        assert_ne!(accepted.doc.body, before.body, "{id}");
    }
}

/// Whether each cell of the table is a tracked insertion, row by row.
fn inserted_cells(s: &Session) -> Vec<Vec<bool>> {
    table(s).unwrap().rows.iter().map(|r| r.cells.iter().map(|c| c.props.ins.is_some()).collect()).collect()
}

/// #11732: tracked paragraph formatting of text in an inserted cell, as Next Change selects it or
/// selected by hand, is resolved by itself; the column stays pending.
#[test]
fn paragraph_formatting_in_an_inserted_column_resolves_alone() {
    for command in ["review.accept", "review.reject"] {
        for navigate in [true, false] {
            let mut s = table_session();
            run(&mut s, "review.trackChanges", json!({"value": true}));
            run(&mut s, "table.insertColumnRight", json!({}));
            run(&mut s, "review.trackChanges", json!({"value": false}));
            caret_in(&mut s, 1, 1, 0);
            run(&mut s, "text.insert", json!({"text": "new"}));
            run(&mut s, "review.trackChanges", json!({"value": true}));
            run(&mut s, "para.alignCenter", json!({}));
            let pending = |s: &Session| table(s).unwrap().rows[1].cells[1].blocks[0].as_para().unwrap().props.fmt_change.is_some();
            assert!(pending(&s));
            let marks = inserted_cells(&s);
            if navigate {
                caret_in(&mut s, 1, 0, 0);
                run(&mut s, "review.nextChange", json!({}));
            } else {
                let at = |off| Pos { story: StoryRef::Body, path: wordcraft_doc::Path(vec![0, 1, 1, 0]), off };
                s.sel = Selection { anchor: at(0), focus: at(3) };
            }
            run(&mut s, command, json!({}));
            assert_eq!(inserted_cells(&s), marks, "{command} navigate={navigate}");
            assert!(!pending(&s), "{command} navigate={navigate}");
        }
    }
}

/// #11732: a selected inserted cell resolves its column, even with tracked text in it.
#[test]
fn a_selected_inserted_cell_with_tracked_text_resolves_the_column() {
    for command in ["review.accept", "review.reject"] {
        let mut s = table_session();
        let before = shape_of(&s);
        run(&mut s, "review.trackChanges", json!({"value": true}));
        run(&mut s, "table.insertColumnRight", json!({}));
        caret_in(&mut s, 1, 1, 0);
        run(&mut s, "text.insert", json!({"text": "new"}));
        run(&mut s, "table.selectCell", json!({}));
        run(&mut s, command, json!({}));
        assert!(inserted_cells(&s).iter().flatten().all(|x| !x), "{command}");
        assert_eq!(shape_of(&s) == before, command == "review.reject", "{command}");
    }
}

/// #11732: Accept and Reject over part of several columns take every selected cell, and nothing in
/// the cells between the corners.
#[test]
fn a_cell_rectangle_resolves_every_selected_insertion() {
    for command in ["review.accept", "review.reject"] {
        let mut s = table_session();
        run(&mut s, "table.insertRowBelow", json!({}));
        run(&mut s, "review.trackChanges", json!({"value": true}));
        // Two authors, so two revisions.
        for (author, c) in [("Ann", 0), ("Bo", 1)] {
            s.author = author.into();
            caret_in(&mut s, 0, c, 0);
            run(&mut s, "table.insertColumnRight", json!({}));
        }
        caret_in(&mut s, 1, 0, 0);
        run(&mut s, "text.insert", json!({"text": "x"}));
        let tracked = |s: &Session| table(s).unwrap().rows[1].cells[0].blocks[0].as_para().unwrap().runs.iter().any(|r| r.props.ins.is_some());
        crate::cmd::table::select_range(&mut s, StoryRef::Body, &wordcraft_doc::Path(vec![0]), (0, 1), (1, 2)).unwrap();
        run(&mut s, command, json!({}));
        assert!(inserted_cells(&s).iter().flatten().all(|x| !x), "{command}");
        assert_eq!(table(&s).unwrap().grid.len(), if command == "review.accept" { 4 } else { 2 }, "{command}");
        assert!(tracked(&s), "{command}");
    }
}

/// [`table_session`] with a tracked column between its two, holding a content control in the lower
/// cell, around the cell (`wrap`) or around text in it, locked against deletion or not.
fn pending_column(locked: bool, wrap: bool) -> Session {
    let mut s = table_session();
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "table.insertColumnRight", json!({}));
    let lock = wordcraft_doc::ControlLock::from_flags(locked, false);
    if wrap {
        let control = wordcraft_doc::ContentControl { lock, ..Default::default() };
        let t = s.doc.table_mut(StoryRef::Body, &wordcraft_doc::Path(vec![0])).unwrap();
        t.rows[1].cells[1].controls = wordcraft_doc::ControlWrap { open: vec![control], close: 1 };
    } else {
        caret_in(&mut s, 1, 1, 0);
        run(&mut s, "text.insert", json!({"text": "X"}));
        let at = |off| Pos { story: StoryRef::Body, path: wordcraft_doc::Path(vec![0, 1, 1, 0]), off };
        s.sel = Selection { anchor: at(0), focus: at(1) };
        run(&mut s, "developer.richText", json!({"tag": "ctl"}));
        run(&mut s, "developer.properties", json!({"control": "ctl", "lockDelete": locked}));
    }
    caret_in(&mut s, 0, 1, 0);
    s
}

fn refused(s: &mut Session, command: &str, how: &str) {
    let before = s.doc.clone();
    assert!(s.run(command, &json!({})).is_err(), "{how}: {command} deleted a locked control");
    assert_eq!(s.doc, before, "{how}: {command} changed the document");
    assert!(s.status.contains("can't be deleted"), "{how}: {}", s.status);
}

/// #11732: rejecting a tracked column refuses, like deleting a table, to take a control locked
/// against deletion with it, from any cell of the column; accepting it does not.
#[test]
fn rejecting_a_column_refuses_a_control_locked_against_deletion() {
    for wrap in [false, true] {
        for how in ["caret", "navigate", "cell", "all"] {
            let mut s = pending_column(true, wrap);
            let command = if how == "all" { "review.rejectAll" } else { "review.reject" };
            if how == "navigate" {
                // Tracked text where the column's change sits: only the kept target tells a
                // second Reject which of the two is meant.
                run(&mut s, "text.insert", json!({"text": "t"}));
                caret_in(&mut s, 0, 0, 0);
                run(&mut s, "review.nextChange", json!({}));
                refused(&mut s, "review.rejectAndNext", how);
                refused(&mut s, command, how);
            } else if how == "cell" {
                crate::cmd::table::select_range(&mut s, StoryRef::Body, &wordcraft_doc::Path(vec![0]), (0, 1), (0, 1)).unwrap();
            }
            refused(&mut s, command, how);
            run(&mut s, "review.acceptAll", json!({}));
            assert_eq!(table(&s).unwrap().grid.len(), 3, "{how}");

            let mut s = pending_column(false, wrap);
            run(&mut s, "review.rejectAll", json!({}));
            assert_eq!(table(&s).unwrap().grid.len(), 2, "{how}");
        }
    }
}

/// #11732: Reject All checks the headers' tables too.
#[test]
fn reject_all_refuses_a_locked_control_in_a_header_column() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "insert.editHeader", json!({"page": 0}));
    run(&mut s, "insert.table", json!({"rows": 2, "cols": 2}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "table.insertColumnRight", json!({}));
    let (tp, r, c) = s.sel.focus.path.cell().unwrap();
    let lock = wordcraft_doc::ControlLock::from_flags(true, false);
    let control = wordcraft_doc::ContentControl { lock, ..Default::default() };
    let t = s.doc.table_mut(s.sel.focus.story, &tp).unwrap();
    t.rows[r].cells[c].controls = wordcraft_doc::ControlWrap { open: vec![control], close: 1 };
    refused(&mut s, "review.rejectAll", "header");
}
