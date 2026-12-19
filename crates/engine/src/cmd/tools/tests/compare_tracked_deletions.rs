//! Regression tests for #5920: pre-existing tracked deletions in either compare input must never
//! be resurrected as live text or spurious insertions/deletions, and Accept All / Reject All over
//! the comparison output must stay coherent with the inputs' accept-resolved semantics across all
//! stories and multi-paragraph deletions.

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

static TMP_SEQ: AtomicUsize = AtomicUsize::new(0);

fn save_temp_docx(doc: &Document, tag: &str) -> std::path::PathBuf {
    let n = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("wc-5920-{tag}-{}-{n}.docx", std::process::id()));
    crate::io::save_path(&path, doc).unwrap();
    path
}

fn compare_docs(orig: &Document, rev: &Document, tag: &str) -> (Session, Value) {
    let rev_path = save_temp_docx(rev, tag);
    let mut s = Session::new(orig.clone());
    let res = s.run("review.compare", &json!({"path": rev_path.to_string_lossy(), "author": "Compare Study", "showIn": "new"})).unwrap();
    let _ = std::fs::remove_file(&rev_path);
    (s, res)
}

/// Calls `super::compare::compare` directly without `Session::run`'s post-command lifecycle
/// (e.g. post-command `Document::prune_text_boxes`), so pruning tests verify what Compare's own
/// pre-pass (`prune_deleted_story_parts` + `Document::prune_text_boxes`) keeps or drops.
fn compare_docs_direct(orig: &Document, rev: &Document, tag: &str) -> (Session, Value) {
    let rev_path = save_temp_docx(rev, tag);
    let mut s = Session::new(orig.clone());
    let res = super::compare::compare(&mut s, &json!({"path": rev_path.to_string_lossy(), "author": "Compare Study", "showIn": "new"})).unwrap();
    let _ = std::fs::remove_file(&rev_path);
    (s, res)
}

fn accept_all_text(doc: &Document, story: StoryRef) -> String {
    let mut s = Session::new(doc.clone());
    s.run("review.acceptAll", &json!({})).unwrap();
    s.doc.plain_text(story)
}

fn reject_all_text(doc: &Document, story: StoryRef) -> String {
    let mut s = Session::new(doc.clone());
    s.run("review.rejectAll", &json!({})).unwrap();
    s.doc.plain_text(story)
}

/// Builds a document from `text` and marks the first occurrence of `needle` as a tracked deletion
/// authored by `"Prior Author"`.
fn doc_with_deleted_text(text: &str, needle: &str) -> Document {
    let mut s = Session::new(Document::from_text(text));
    s.author = "Prior Author".into();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    s.run("select.text", &json!({"text": needle})).unwrap();
    s.run("text.delete", &json!({})).unwrap();
    s.doc
}

/// Builds a document from `prefix` and `suffix`, inserting `inserted` between them as a tracked
/// insertion authored by `"Prior Author"`.
fn doc_with_inserted_text(prefix: &str, inserted: &str, suffix: &str) -> Document {
    let mut s = Session::new(Document::from_text(&format!("{prefix}{suffix}")));
    s.author = "Prior Author".into();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    s.run("caret.set", &json!({"pos": Pos::body(0, prefix.len())})).unwrap();
    s.run("text.insert", &json!({"text": inserted})).unwrap();
    s.doc
}

#[test]
fn compare_does_not_resurrect_preexisting_tracked_deletion_in_base() {
    let base = doc_with_deleted_text("The draft audit timetable was agreed.", "draft ");
    let rev = Document::from_text("The audit timetable was agreed.");

    let (compared, res) = compare_docs(&base, &rev, "base-del");
    assert_eq!(res["changes"], 0, "accept-resolved inputs are identical: {res}");
    assert!(!compared.doc.plain_text(StoryRef::Body).contains("draft"), "deleted base text must not appear in compare output");
    assert_eq!(accept_all_text(&compared.doc, StoryRef::Body), "The audit timetable was agreed.");
    assert_eq!(reject_all_text(&compared.doc, StoryRef::Body), "The audit timetable was agreed.");

    // Base has a pre-existing deletion plus a real text change against revised.
    let base_edit = doc_with_deleted_text("The draft old timetable was agreed.", "draft ");
    let rev_edit = Document::from_text("The new timetable was agreed.");
    let (compared_edit, res_edit) = compare_docs(&base_edit, &rev_edit, "base-del-edit");
    assert!(res_edit["changes"].as_u64().unwrap() >= 1);
    assert!(!compared_edit.doc.plain_text(StoryRef::Body).contains("draft"), "pre-existing base deletion must stay absent");
    assert_eq!(accept_all_text(&compared_edit.doc, StoryRef::Body), "The new timetable was agreed.");
    assert_eq!(reject_all_text(&compared_edit.doc, StoryRef::Body), "The old timetable was agreed.");
}

#[test]
fn compare_does_not_resurrect_preexisting_tracked_deletion_in_revised() {
    let base = Document::from_text("The audit timetable was agreed.");
    let rev = doc_with_deleted_text("The draft audit timetable was agreed.", "draft ");

    let (compared, res) = compare_docs(&base, &rev, "rev-del");
    assert_eq!(res["changes"], 0, "accept-resolved inputs are identical: {res}");
    assert!(!compared.doc.plain_text(StoryRef::Body).contains("draft"), "deleted revised text must not appear as live text or insertion");
    assert_eq!(accept_all_text(&compared.doc, StoryRef::Body), "The audit timetable was agreed.");
    assert_eq!(reject_all_text(&compared.doc, StoryRef::Body), "The audit timetable was agreed.");

    // Revised has a pre-existing deletion plus a real edit relative to base.
    let base_edit = Document::from_text("The old timetable was agreed.");
    let rev_edit = doc_with_deleted_text("The draft new timetable was agreed.", "draft ");
    let (compared_edit, res_edit) = compare_docs(&base_edit, &rev_edit, "rev-del-edit");
    assert!(res_edit["changes"].as_u64().unwrap() >= 1);
    assert!(!compared_edit.doc.plain_text(StoryRef::Body).contains("draft"), "pre-existing revised deletion must stay absent");
    assert_eq!(accept_all_text(&compared_edit.doc, StoryRef::Body), "The new timetable was agreed.");
    assert_eq!(reject_all_text(&compared_edit.doc, StoryRef::Body), "The old timetable was agreed.");
}

#[test]
fn combine_preserves_preexisting_pending_deletions_in_base() {
    let mut base = Document::from_text("North\nReview deletion\nSouth");
    base.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let p1 = base.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap();
    let len = p1.len();
    p1.format(0, len, &|c| c.del = Some(0)).unwrap();
    p1.mark.del = Some(0);
    let rev = Document::from_text("North\nSouth");

    // Combine must NOT silently accept the prior reviewer's pending deletion.
    let rev_path = save_temp_docx(&rev, "combine-keep-del");
    let mut combined = Session::new(base.clone());
    let res = combined.run("review.combine", &json!({"path": rev_path.to_string_lossy(), "author": "Combine Study", "showIn": "new"})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    assert!(res["changes"].as_u64().unwrap() >= 1, "combine must retain the pending deletion instead of reporting zero changes: {res}");
    assert_all_revision_indices_valid(&combined.doc);
    assert_eq!(combined.doc.body.len(), 3, "pending deleted paragraph must survive in combine output");
    let del_p = combined.doc.body[1].as_para().unwrap();
    assert_eq!(del_p.plain_text(), "Review deletion");
    assert!(!del_p.runs.is_empty(), "middle paragraph must retain its runs");
    assert_eq!(combined.doc.revisions[0].kind, RevisionKind::Delete);
    assert_eq!(combined.doc.revisions[0].author, "Prior Author");
    assert!(
        del_p.runs.iter().all(|r| r.props.del == Some(0)),
        "middle paragraph runs must preserve Prior Author's deletion index (0), got {:?}",
        del_p.runs.iter().map(|r| r.props.del).collect::<Vec<_>>()
    );
    assert_eq!(del_p.mark.del, Some(0), "middle paragraph mark must preserve Prior Author's deletion index");
    assert_eq!(accept_all_text(&combined.doc, StoryRef::Body), "North\nSouth");
    assert_eq!(reject_all_text(&combined.doc, StoryRef::Body), "North\nReview deletion\nSouth");

    // Contrast: Compare accepts pre-existing tracked deletions before diffing.
    let (compared, cmp_res) = compare_docs(&base, &rev, "compare-accept-del-contrast");
    assert_eq!(cmp_res["changes"], 0, "compare accepts pre-existing deletions before diffing: {cmp_res}");
    assert_eq!(reject_all_text(&compared.doc, StoryRef::Body), "North\nSouth");
}

#[test]
fn combine_preserves_preexisting_deletion_author_in_deleted_footnote() {
    let mut base = session_with_note("Keep", "Old Keep.", false).doc;
    let fn_id = base.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).unwrap();
    let prior_rev = base.revisions.len() as u32;
    base.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let fn_p = base.para_mut(StoryRef::Part(fn_id), &wordcraft_doc::Path::top(0)).unwrap();
    let old_start = fn_p.text.find("Old ").unwrap();
    fn_p.format(old_start, old_start + "Old ".len(), &|c| c.del = Some(prior_rev)).unwrap();

    let rev = Document::from_text("Keep");
    let rev_path = save_temp_docx(&rev, "combine-keep-fn-del");
    let mut combined = Session::new(base);
    let res = combined.run("review.combine", &json!({"path": rev_path.to_string_lossy(), "author": "Combine Study", "showIn": "new"})).unwrap();
    let _ = std::fs::remove_file(&rev_path);

    assert!(res["changes"].as_u64().unwrap() >= 1, "combine must record deleted footnote: {res}");
    assert_all_revision_indices_valid(&combined.doc);
    let out_p = combined.doc.para(StoryRef::Part(fn_id), &wordcraft_doc::Path::top(0)).unwrap();
    let out_old = out_p.text.find("Old ").unwrap();
    let out_keep = out_p.text.find("Keep.").unwrap();
    assert_eq!(out_p.props_of_char(out_old).del, Some(prior_rev), "pre-existing deleted run in deleted footnote must keep Prior Author's index");
    assert_eq!(combined.doc.revisions[prior_rev as usize].author, "Prior Author");
    let new_del = out_p.props_of_char(out_keep).del.expect("previously live text in deleted footnote must be marked deleted");
    assert_ne!(new_del, prior_rev);
    assert_eq!(combined.doc.revisions[new_del as usize].author, "Combine Study");
    assert_eq!(out_p.mark.del, Some(new_del), "unmarked paragraph mark in deleted footnote must get Combine Study's deletion index");
}

fn combine_docs_at_level(orig: &Document, rev: &Document, level: &str, tag: &str) -> (Session, Value) {
    let rev_path = save_temp_docx(rev, tag);
    let mut s = Session::new(orig.clone());
    let res =
        s.run("review.combine", &json!({"path": rev_path.to_string_lossy(), "author": "Combine Study", "showIn": "new", "level": level})).unwrap();
    let _ = std::fs::remove_file(&rev_path);
    (s, res)
}

fn combine_docs(orig: &Document, rev: &Document, tag: &str) -> (Session, Value) {
    combine_docs_at_level(orig, rev, "word", tag)
}

#[test]
fn combine_preserves_revised_pending_deletions_on_matched_paragraphs() {
    // 1. Whole-paragraph pending deletion in revised on a matched paragraph.
    let base_whole = Document::from_text("North\nReview deletion\nSouth");
    let mut rev_whole = base_whole.clone();
    rev_whole.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Reviewer", "2026-10-15T09:30:00Z"));
    let p1 = rev_whole.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap();
    let len = p1.len();
    p1.format(0, len, &|c| c.del = Some(0)).unwrap();
    p1.mark.del = Some(0);

    let (combined_whole, _) = combine_docs(&base_whole, &rev_whole, "combine-rev-matched-whole");
    assert_all_revision_indices_valid(&combined_whole.doc);
    assert_eq!(combined_whole.doc.body.len(), 3);
    let out_p1 = combined_whole.doc.body[1].as_para().unwrap();
    assert_eq!(out_p1.plain_text(), "Review deletion");
    assert!(!out_p1.runs.is_empty());
    for r in &out_p1.runs {
        let del = r.props.del.expect("matched revised deleted paragraph run must remain marked deleted under combine");
        assert_eq!(combined_whole.doc.revisions[del as usize].kind, RevisionKind::Delete);
    }
    let mark_del = out_p1.mark.del.expect("matched revised deleted paragraph mark must remain marked deleted under combine");
    assert_eq!(combined_whole.doc.revisions[mark_del as usize].kind, RevisionKind::Delete);
    assert_eq!(accept_all_text(&combined_whole.doc, StoryRef::Body), "North\nSouth");
    assert_eq!(reject_all_text(&combined_whole.doc, StoryRef::Body), "North\nReview deletion\nSouth");

    // 2. Run-level pending deletion inside a matched paragraph in revised.
    let base_run = Document::from_text("The draft audit timetable was agreed.");
    let rev_run = doc_with_deleted_text("The draft audit timetable was agreed.", "draft ");
    let (combined_run, _) = combine_docs(&base_run, &rev_run, "combine-rev-matched-run");
    assert_all_revision_indices_valid(&combined_run.doc);
    let out_p0 = combined_run.doc.body[0].as_para().unwrap();
    let draft_start = out_p0.text.find("draft ").unwrap();
    let del_idx = out_p0.props_of_char(draft_start).del.expect("pending deleted run in matched paragraph must remain marked deleted under combine");
    assert_eq!(combined_run.doc.revisions[del_idx as usize].kind, RevisionKind::Delete);
    assert!(out_p0.props_of_char(0).del.is_none(), "live prefix run must stay unmarked");
    assert!(out_p0.props_of_char(draft_start + "draft ".len()).del.is_none(), "live suffix run must stay unmarked");
    assert_eq!(accept_all_text(&combined_run.doc, StoryRef::Body), "The audit timetable was agreed.");
    assert_eq!(reject_all_text(&combined_run.doc, StoryRef::Body), "The draft audit timetable was agreed.");

    // Control: Compare still accepts revised-side pending deletions before diffing.
    let base_clean = Document::from_text("The audit timetable was agreed.");
    let (compared_ctrl, cmp_res) = compare_docs(&base_clean, &rev_run, "compare-rev-del-ctrl");
    assert_eq!(cmp_res["changes"], 0, "compare accepts revised deletion before diffing: {cmp_res}");
    assert!(!compared_ctrl.doc.plain_text(StoryRef::Body).contains("draft"));
    assert_eq!(accept_all_text(&compared_ctrl.doc, StoryRef::Body), "The audit timetable was agreed.");
    assert_eq!(reject_all_text(&compared_ctrl.doc, StoryRef::Body), "The audit timetable was agreed.");
}

#[test]
fn combine_preserves_revised_pending_deletions_on_inserted_blocks() {
    let base = Document::from_text("North\nSouth");

    // 1. Whole inserted paragraph with pending deletion in revised.
    let mut rev_whole = Document::from_text("North\nInserted then deleted\nSouth");
    rev_whole.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Reviewer", "2026-10-15T09:30:00Z"));
    let p1 = rev_whole.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap();
    let len = p1.len();
    p1.format(0, len, &|c| c.del = Some(0)).unwrap();
    p1.mark.del = Some(0);

    let (combined_whole, res_whole) = combine_docs(&base, &rev_whole, "combine-rev-ins-whole");
    assert!(res_whole["changes"].as_u64().unwrap() >= 1);
    assert_all_revision_indices_valid(&combined_whole.doc);
    assert_eq!(combined_whole.doc.body.len(), 3);
    let out_p1 = combined_whole.doc.body[1].as_para().unwrap();
    assert_eq!(out_p1.plain_text(), "Inserted then deleted");
    for r in &out_p1.runs {
        let del = r.props.del.expect("inserted revised deleted paragraph run must remain marked deleted under combine");
        assert_eq!(combined_whole.doc.revisions[del as usize].kind, RevisionKind::Delete);
        assert!(r.props.ins.is_some());
    }
    let mark_del = out_p1.mark.del.expect("inserted revised deleted paragraph mark must remain marked deleted under combine");
    assert_eq!(combined_whole.doc.revisions[mark_del as usize].kind, RevisionKind::Delete);
    assert_eq!(accept_all_text(&combined_whole.doc, StoryRef::Body), "North\nSouth");
    assert_eq!(reject_all_text(&combined_whole.doc, StoryRef::Body), "North\nSouth");

    // Control: Compare accepts the revised pending deletion before diffing, so no inserted block appears.
    let (cmp_whole, cmp_whole_res) = compare_docs(&base, &rev_whole, "compare-rev-ins-whole-ctrl");
    assert_eq!(cmp_whole_res["changes"], 0, "compare accepts revised whole-para deletion before diffing: {cmp_whole_res}");
    assert_eq!(cmp_whole.doc.body.len(), 2);
    assert!(!cmp_whole.doc.plain_text(StoryRef::Body).contains("Inserted then deleted"));

    // 2. Run-level pending deletion inside an inserted paragraph in revised.
    let rev_run = doc_with_deleted_text("North\nNew old line\nSouth", "old ");
    let (combined_run, res_run) = combine_docs(&base, &rev_run, "combine-rev-ins-run");
    assert!(res_run["changes"].as_u64().unwrap() >= 1);
    assert_all_revision_indices_valid(&combined_run.doc);
    let out_run_p = combined_run.doc.body[1].as_para().unwrap();
    let old_start = out_run_p.text.find("old ").unwrap();
    let del_idx = out_run_p.props_of_char(old_start).del.expect("deleted run in inserted paragraph must remain marked deleted under combine");
    assert_eq!(combined_run.doc.revisions[del_idx as usize].kind, RevisionKind::Delete);
    assert!(out_run_p.props_of_char(0).del.is_none());
    assert!(out_run_p.props_of_char(0).ins.is_some());
    assert!(out_run_p.props_of_char(old_start + "old ".len()).del.is_none());
    assert!(out_run_p.props_of_char(old_start + "old ".len()).ins.is_some());
    assert_eq!(accept_all_text(&combined_run.doc, StoryRef::Body), "North\nNew line\nSouth");
    assert_eq!(reject_all_text(&combined_run.doc, StoryRef::Body), "North\nSouth");

    // Control: Compare drops the deleted run before diffing so only the live inserted text appears.
    let (cmp_run, cmp_run_res) = compare_docs(&base, &rev_run, "compare-rev-ins-run-ctrl");
    assert!(cmp_run_res["changes"].as_u64().unwrap() >= 1);
    assert!(!cmp_run.doc.plain_text(StoryRef::Body).contains("old"));
    assert_eq!(accept_all_text(&cmp_run.doc, StoryRef::Body), "North\nNew line\nSouth");
    assert_eq!(reject_all_text(&cmp_run.doc, StoryRef::Body), "North\nSouth");
}

#[test]
fn combine_preserves_revised_pending_deletions_through_word_diff() {
    // 1. Matched paragraph with identical plain text where revised adds a footnote and has a
    //    run-level pending deletion: Op::Same routes through word_diff because objects differ.
    let base = Document::from_text("The draft audit timetable was agreed.");
    let mut rev_s = session_with_note("The draft audit timetable was agreed.", "Note.", false);
    rev_s.author = "Prior Author".into();
    rev_s.run("caret.set", &json!({"pos": Pos::body(0, 0)})).unwrap();
    rev_s.run("review.trackChanges", &json!({"value": true})).unwrap();
    rev_s.run("select.text", &json!({"text": "draft "})).unwrap();
    rev_s.run("text.delete", &json!({})).unwrap();

    let (combined, res) = combine_docs(&base, &rev_s.doc, "combine-rev-word-diff-fn-run");
    assert!(res["changes"].as_u64().unwrap() >= 1);
    assert_all_revision_indices_valid(&combined.doc);
    let out_p0 = combined.doc.body[0].as_para().unwrap();
    assert!(out_p0.objects.iter().any(|o| matches!(o, InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, .. })));
    let draft_start = out_p0.text.find("draft ").unwrap();
    let del_idx = out_p0.props_of_char(draft_start).del.expect("pending deleted run in matched paragraph with footnote must stay deleted");
    assert_eq!(combined.doc.revisions[del_idx as usize].kind, RevisionKind::Delete);
    assert!(out_p0.props_of_char(0).del.is_none());
    assert!(out_p0.props_of_char(draft_start + "draft ".len()).del.is_none());
    assert_eq!(accept_all_text(&combined.doc, StoryRef::Body), "The audit timetable was agreed.");
    assert_eq!(reject_all_text(&combined.doc, StoryRef::Body), "The draft audit timetable was agreed.");

    // Control: Compare accepts the revised pending deletion before diffing, so "draft" is gone
    // from Accept All while Reject All restores the original paragraph.
    let (compared, res_ctrl) = compare_docs(&base, &rev_s.doc, "compare-rev-word-diff-fn-ctrl");
    assert!(res_ctrl["changes"].as_u64().unwrap() >= 1, "the accepted revised deletion differs from the base: {res_ctrl}");
    assert_all_revision_indices_valid(&compared.doc);
    assert_eq!(accept_all_text(&compared.doc, StoryRef::Body), "The audit timetable was agreed.");
    assert_eq!(reject_all_text(&compared.doc, StoryRef::Body), "The draft audit timetable was agreed.");

    // 2. Sub-token deletion boundary ("draft" deleted without trailing space) + added footnote.
    let mut rev_sub = session_with_note("The draft audit timetable was agreed.", "Note.", false);
    rev_sub.author = "Prior Author".into();
    rev_sub.run("caret.set", &json!({"pos": Pos::body(0, 0)})).unwrap();
    rev_sub.run("review.trackChanges", &json!({"value": true})).unwrap();
    rev_sub.run("select.text", &json!({"text": "draft"})).unwrap();
    rev_sub.run("text.delete", &json!({})).unwrap();

    let (combined_sub, _) = combine_docs(&base, &rev_sub.doc, "combine-rev-word-diff-subtok");
    assert_all_revision_indices_valid(&combined_sub.doc);
    let sub_p0 = combined_sub.doc.body[0].as_para().unwrap();
    let sub_start = sub_p0.text.find("draft ").unwrap();
    assert!(sub_p0.props_of_char(sub_start).del.is_some());
    assert!(sub_p0.props_of_char(sub_start + "draft".len()).del.is_none(), "live trailing space must not inherit sub-token deletion");
    assert_eq!(accept_all_text(&combined_sub.doc, StoryRef::Body), "The  audit timetable was agreed.");
    assert_eq!(reject_all_text(&combined_sub.doc, StoryRef::Body), "The draft audit timetable was agreed.");

    // 3. Matched paragraph with whole-paragraph pending deletion (runs + mark) and an added
    //    footnote: word_diff must also preserve the revised paragraph mark deletion.
    let base_whole = Document::from_text("North\nReview deletion\nSouth");
    let mut rev_whole_s = Session::new(base_whole.clone());
    let mid_len = rev_whole_s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap().len();
    rev_whole_s.run("caret.set", &json!({"pos": Pos::body(1, mid_len)})).unwrap();
    rev_whole_s.run("references.footnote", &json!({"text": "Note."})).unwrap();
    rev_whole_s.doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Reviewer", "2026-10-15T09:30:00Z"));
    let rev_del_idx = (rev_whole_s.doc.revisions.len() - 1) as u32;
    let p1 = rev_whole_s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap();
    let len = p1.len();
    p1.format(0, len, &|c| c.del = Some(rev_del_idx)).unwrap();
    p1.mark.del = Some(rev_del_idx);

    let (combined_whole, _) = combine_docs(&base_whole, &rev_whole_s.doc, "combine-rev-word-diff-fn-whole");
    assert_all_revision_indices_valid(&combined_whole.doc);
    let out_p1 = combined_whole.doc.body[1].as_para().unwrap();
    let mark_del = out_p1.mark.del.expect("whole-paragraph pending deletion mark must survive word_diff under combine");
    assert_eq!(combined_whole.doc.revisions[mark_del as usize].kind, RevisionKind::Delete);
    assert_eq!(accept_all_text(&combined_whole.doc, StoryRef::Body), "North\nSouth");
    assert_eq!(reject_all_text(&combined_whole.doc, StoryRef::Body), "North\nReview deletion\nSouth");
}

#[test]
fn combine_word_diff_does_not_overmark_expanded_objects_after_deleted_prefix() {
    use wordcraft_doc::para::{PTabAlign, PTabBase};
    use wordcraft_doc::props::TabLeader;

    // 1. Locked QUOTE field ("draft") immediately after tracked-deleted "pre".
    let orig_field = Document::from_text("The predraft audit.");
    let mut rev_field = Session::new(Document::from_text("The pre audit."));
    rev_field.author = "Prior Author".into();
    rev_field
        .doc
        .para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0))
        .unwrap()
        .insert_object(
            7,
            InlineObject::Field { instr: "QUOTE draft".into(), result: "draft".into(), locked: true, dirty: false, code: false, form: String::new() },
            &wordcraft_doc::CharProps::default(),
        )
        .unwrap();
    rev_field.run("review.trackChanges", &json!({"value": true})).unwrap();
    rev_field.run("select.text", &json!({"text": "pre"})).unwrap();
    rev_field.run("text.delete", &json!({})).unwrap();

    let (combined_field, _) = combine_docs(&orig_field, &rev_field.doc, "combine-rev-word-diff-field");
    assert_all_revision_indices_valid(&combined_field.doc);
    let fp = combined_field.doc.body[0].as_para().unwrap();
    let pre_off = fp.text.find("predraft ").unwrap();
    assert!(fp.props_of_char(pre_off).del.is_some(), "deleted prefix must stay deleted");
    assert!(fp.props_of_char(pre_off + "pre".len()).del.is_none(), "live field result must not inherit prefix deletion");
    assert!(fp.props_of_char(pre_off + "predraft".len()).del.is_none(), "live trailing space must not inherit prefix deletion");
    assert_eq!(accept_all_text(&combined_field.doc, StoryRef::Body), "The draft audit.");
    assert_eq!(reject_all_text(&combined_field.doc, StoryRef::Body), "The predraft audit.");

    // 2. Positional tab immediately after tracked-deleted "pre".
    let orig_tab = Document::from_text("The pre\t audit.");
    let mut rev_tab = Session::new(Document::from_text("The pre audit."));
    rev_tab.author = "Prior Author".into();
    rev_tab
        .doc
        .para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0))
        .unwrap()
        .insert_object(
            7,
            InlineObject::PositionalTab { align: PTabAlign::Left, relative_to: PTabBase::Margin, leader: TabLeader::None },
            &wordcraft_doc::CharProps::default(),
        )
        .unwrap();
    rev_tab.run("review.trackChanges", &json!({"value": true})).unwrap();
    rev_tab.run("select.text", &json!({"text": "pre"})).unwrap();
    rev_tab.run("text.delete", &json!({})).unwrap();

    let (combined_tab, _) = combine_docs(&orig_tab, &rev_tab.doc, "combine-rev-word-diff-ptab");
    assert_all_revision_indices_valid(&combined_tab.doc);
    let tp = combined_tab.doc.body[0].as_para().unwrap();
    let tab_pre = tp.text.find("pre\t ").unwrap();
    assert!(tp.props_of_char(tab_pre).del.is_some(), "deleted prefix before positional tab must stay deleted");
    assert!(tp.props_of_char(tab_pre + "pre".len()).del.is_none(), "live positional tab must not inherit prefix deletion");
    assert!(tp.props_of_char(tab_pre + "pre\t".len()).del.is_none(), "live trailing space after positional tab must not inherit prefix deletion");
    assert_eq!(accept_all_text(&combined_tab.doc, StoryRef::Body), "The \t audit.");
    assert_eq!(reject_all_text(&combined_tab.doc, StoryRef::Body), "The pre\t audit.");

    // 3. Reverse boundary: live "pre" followed by deleted locked QUOTE field ("draft") and live space.
    let mut rev_del_field = Document::from_text("The pre audit.");
    rev_del_field.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let del_props = wordcraft_doc::CharProps { del: Some(0), ..Default::default() };
    rev_del_field
        .para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0))
        .unwrap()
        .insert_object(
            7,
            InlineObject::Field { instr: "QUOTE draft".into(), result: "draft".into(), locked: true, dirty: false, code: false, form: String::new() },
            &del_props,
        )
        .unwrap();

    let (combined_del_field, _) = combine_docs(&orig_field, &rev_del_field, "combine-rev-word-diff-del-field");
    assert_all_revision_indices_valid(&combined_del_field.doc);
    let dfp = combined_del_field.doc.body[0].as_para().unwrap();
    let df_pre = dfp.text.find("predraft ").unwrap();
    assert!(dfp.props_of_char(df_pre).del.is_none(), "live prefix before deleted field must stay live");
    assert!(dfp.props_of_char(df_pre + "pre".len()).del.is_some(), "deleted field result must stay deleted");
    assert!(dfp.props_of_char(df_pre + "predraft".len()).del.is_none(), "live trailing space after deleted field must stay live");
    assert_eq!(accept_all_text(&combined_del_field.doc, StoryRef::Body), "The pre audit.");
    assert_eq!(reject_all_text(&combined_del_field.doc, StoryRef::Body), "The predraft audit.");
}

#[test]
fn combine_matched_paragraph_pending_deletion_does_not_acquire_insertion_index() {
    // 1. Matched-paragraph shape: revised has pending deletion on "obsolete " inside a paragraph
    //    matched with "The audit timetable was agreed.". Under Combine, "obsolete " must stay a
    //    pure deletion (del: Some, ins: None), never dual-indexed as both insert and delete.
    let orig = Document::from_text("The audit timetable was agreed.");
    let rev = doc_with_deleted_text("The obsolete audit timetable was agreed.", "obsolete ");
    let (mut combined, _) = combine_docs(&orig, &rev, "combine-matched-pending-del-no-ins");
    assert_all_revision_indices_valid(&combined.doc);

    let p0 = combined.doc.body[0].as_para().unwrap();
    let obs = p0.text.find("obsolete ").unwrap();
    let obs_props = p0.props_of_char(obs);
    assert!(obs_props.del.is_some(), "pending deletion must stay marked deleted");
    assert!(obs_props.ins.is_none(), "matched-paragraph pending deletion must not acquire an insertion index");

    let listed = combined.run("review.changes", &json!({})).unwrap();
    let entries = listed.as_array().unwrap();
    assert_eq!(entries.len(), 1, "expected one revision entry, got {listed}");
    assert_eq!(entries[0]["kind"], "delete", "pending deletion must be listed as delete, not insert: {listed}");
    assert_eq!(entries[0]["text"], "obsolete ");

    // Step-by-step Next Change -> Accept removes "obsolete "; Next Change -> Reject keeps it.
    let mut accept_s = Session::new(combined.doc.clone());
    accept_s.run("caret.set", &json!({"pos": Pos::body(0, 0)})).unwrap();
    accept_s.run("review.nextChange", &json!({})).unwrap();
    accept_s.run("review.accept", &json!({})).unwrap();
    assert_eq!(accept_s.doc.plain_text(StoryRef::Body), "The audit timetable was agreed.");

    let mut reject_s = Session::new(combined.doc.clone());
    reject_s.run("caret.set", &json!({"pos": Pos::body(0, 0)})).unwrap();
    reject_s.run("review.nextChange", &json!({})).unwrap();
    reject_s.run("review.reject", &json!({})).unwrap();
    assert_eq!(reject_s.doc.plain_text(StoryRef::Body), "The obsolete audit timetable was agreed.");

    assert_eq!(accept_all_text(&combined.doc, StoryRef::Body), "The audit timetable was agreed.");

    // 2. Sub-token boundary inside Op::Ins: pending-deleted "obsolete" without trailing space
    //    must keep del-only on "obsolete" and ins-only on the live inserted trailing space.
    let orig_sub = Document::from_text("The audit.");
    let rev_sub = doc_with_deleted_text("The obsolete audit.", "obsolete");
    let (combined_sub, _) = combine_docs(&orig_sub, &rev_sub, "combine-matched-pending-del-subtok-ins");
    assert_all_revision_indices_valid(&combined_sub.doc);
    let sp = combined_sub.doc.body[0].as_para().unwrap();
    let s_obs = sp.text.find("obsolete ").unwrap();
    assert!(sp.props_of_char(s_obs).del.is_some());
    assert!(sp.props_of_char(s_obs).ins.is_none(), "deleted prefix of inserted token must not acquire ins");
    assert!(sp.props_of_char(s_obs + "obsolete".len()).del.is_none(), "live trailing space of inserted token must stay live");
    assert!(sp.props_of_char(s_obs + "obsolete".len()).ins.is_some(), "live trailing space of inserted token must keep ins");
    assert_eq!(accept_all_text(&combined_sub.doc, StoryRef::Body), "The  audit.");

    // 3. Control (#10076): an inserted whole paragraph that is also pending deletion is listed as
    //    an insertion, and accepting that insertion keeps its text.
    let orig_ins = Document::from_text("North\nSouth");
    let mut rev_ins = Document::from_text("North\nInserted then deleted\nSouth");
    rev_ins.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Reviewer", "2026-10-15T09:30:00Z"));
    let p1 = rev_ins.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap();
    let len = p1.len();
    p1.format(0, len, &|c| c.del = Some(0)).unwrap();
    p1.mark.del = Some(0);

    let (mut combined_ins, _) = combine_docs(&orig_ins, &rev_ins, "combine-ins-whole-10076-ctrl");
    let ins_entries = combined_ins.run("review.changes", &json!({})).unwrap();
    let ins_arr = ins_entries.as_array().unwrap();
    assert_eq!(ins_arr.len(), 2, "inserted-whole-paragraph control still lists text and mark: {ins_entries}");
    assert_eq!(ins_arr[0]["kind"], "insert");
    assert_eq!(ins_arr[1]["kind"], "insert");
    combined_ins.run("caret.set", &json!({"pos": Pos::body(0, 0)})).unwrap();
    combined_ins.run("review.nextChange", &json!({})).unwrap();
    combined_ins.run("review.accept", &json!({})).unwrap();
    assert_eq!(combined_ins.doc.plain_text(StoryRef::Body), "North\nInserted then deleted\nSouth");
}

#[test]
fn combine_replacement_with_pending_deleted_shared_text_preserves_both_endpoints() {
    // 1. Plain-text replacement with isolated shared pending-deleted character ("b"):
    //    at character level, collapse_noise_matches folds "b" into the replacement hunk;
    //    at word level, the whole word is a replacement hunk. In both levels, Accept All
    //    must match direct Accept All on the revised DOCX ("The xy audit.") and Reject All
    //    must restore the original ("The abc audit.") without duplicating "b".
    let orig_plain = Document::from_text("The abc audit.");
    let rev_plain = doc_with_deleted_text("The xby audit.", "b");
    assert_eq!(accept_all_text(&rev_plain, StoryRef::Body), "The xy audit.");

    for level in ["character", "word"] {
        let (combined, _) = combine_docs_at_level(&orig_plain, &rev_plain, level, &format!("combine-repl-plain-{level}"));
        assert_all_revision_indices_valid(&combined.doc);
        assert_eq!(accept_all_text(&combined.doc, StoryRef::Body), "The xy audit.", "Accept All mismatch for plain replacement at level={level}");
        assert_eq!(
            reject_all_text(&combined.doc, StoryRef::Body),
            "The abc audit.",
            "Reject All must not duplicate shared pending-deleted text at level={level}"
        );
    }

    // 2. Expanded-field replacement: original "The preold audit.", revised "The pre<QUOTE new> audit."
    //    with "pre" track-deleted. At both word and character levels, Accept All gives "The new audit."
    //    (matching direct resolution of the revised DOCX) and Reject All gives "The preold audit.".
    //    At word level, the Reviewing Pane must keep "preold " as its own deletion entry rather than
    //    merging it with the revised deleted prefix into "preold pre".
    let orig_field = Document::from_text("The preold audit.");
    let mut rev_field = Session::new(Document::from_text("The pre audit."));
    rev_field.author = "Prior Author".into();
    rev_field
        .doc
        .para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0))
        .unwrap()
        .insert_object(
            7,
            InlineObject::Field { instr: "QUOTE new".into(), result: "new".into(), locked: true, dirty: false, code: false, form: String::new() },
            &wordcraft_doc::CharProps::default(),
        )
        .unwrap();
    rev_field.run("review.trackChanges", &json!({"value": true})).unwrap();
    rev_field.run("select.text", &json!({"text": "pre"})).unwrap();
    rev_field.run("text.delete", &json!({})).unwrap();
    assert_eq!(accept_all_text(&rev_field.doc, StoryRef::Body), "The new audit.");

    for level in ["word", "character"] {
        let (mut combined, _) = combine_docs_at_level(&orig_field, &rev_field.doc, level, &format!("combine-repl-field-{level}"));
        assert_all_revision_indices_valid(&combined.doc);
        assert_eq!(
            accept_all_text(&combined.doc, StoryRef::Body),
            "The new audit.",
            "Accept All mismatch for expanded-field replacement at level={level}"
        );
        assert_eq!(
            reject_all_text(&combined.doc, StoryRef::Body),
            "The preold audit.",
            "Reject All must not duplicate deleted prefix before expanded field at level={level}"
        );
        if level == "word" {
            let listed = combined.run("review.changes", &json!({})).unwrap();
            let entries = listed.as_array().unwrap();
            let del_entries: Vec<&Value> = entries.iter().filter(|e| e["kind"] == "delete").collect();
            assert_eq!(del_entries.len(), 1, "expected one deletion entry for preold, got {listed}");
            assert_eq!(del_entries[0]["text"], "preold ", "original deletion must not merge with revised deleted prefix: {listed}");
        }
    }
}

#[test]
fn combine_revised_only_pending_deleted_footnote_ref_restores_note_text_on_reject() {
    let body_note_ids = |doc: &Document| -> Vec<u32> {
        doc.body[0]
            .as_para()
            .unwrap()
            .objects
            .iter()
            .filter_map(|o| match o {
                InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id, .. } => Some(*id),
                _ => None,
            })
            .collect()
    };

    // 1. P2 reproduction: original "The draft audit timetable was agreed."; revised appends a
    //    footnote containing "Note.", enables Track Changes, selects only the footnote reference
    //    with `select.range`, and runs `text.delete`.
    let orig = Document::from_text("The draft audit timetable was agreed.");
    let base_len = orig.body[0].as_para().unwrap().len();
    let mut rev_s = session_with_note("The draft audit timetable was agreed.", "Note.", false);
    rev_s.author = "Prior Author".into();
    rev_s.run("review.trackChanges", &json!({"value": true})).unwrap();
    rev_s
        .run(
            "select.range",
            &json!({
                "anchor": Pos::body(0, base_len),
                "focus": Pos::body(0, base_len + wordcraft_doc::para::OBJ.len_utf8()),
            }),
        )
        .unwrap();
    rev_s.run("text.delete", &json!({})).unwrap();

    // Save and reopen the revised DOCX, as a file-loaded revised document would be, and confirm
    // the pending deletion survives the round trip.
    let rev_path = save_temp_docx(&rev_s.doc, "combine-p2-rev-fn-del");
    let reopened = crate::io::open_path(&rev_path).unwrap();
    let _ = std::fs::remove_file(&rev_path);
    let reopened_p0 = reopened.body[0].as_para().unwrap();
    assert!(reopened_p0.props_of_char(base_len).del.is_some(), "reopened revised DOCX must carry pending deletion on NoteRef");
    assert!(reopened_p0.props_of_char(base_len).ins.is_none());

    let mut direct_acc = Session::new(reopened.clone());
    direct_acc.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(direct_acc.doc.plain_text(StoryRef::Body), "The draft audit timetable was agreed.");
    assert!(body_note_ids(&direct_acc.doc).is_empty(), "direct Accept All must remove deleted footnote ref");

    let mut direct_rej = Session::new(reopened.clone());
    direct_rej.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(direct_rej.doc.plain_text(StoryRef::Body), "The draft audit timetable was agreed.");
    let direct_rej_ids = body_note_ids(&direct_rej.doc);
    assert_eq!(direct_rej_ids.len(), 1, "direct Reject All must restore live footnote ref");
    let expected_note_text = direct_rej.doc.plain_text(StoryRef::Part(direct_rej_ids[0]));
    assert!(expected_note_text.contains("Note."), "direct Reject All must keep footnote text, got {expected_note_text:?}");

    for level in ["word", "character"] {
        let (combined, _) = combine_docs_at_level(&orig, &reopened, level, &format!("combine-p2-fn-del-{level}"));
        assert_all_revision_indices_valid(&combined.doc);

        let mut acc = Session::new(combined.doc.clone());
        acc.run("review.acceptAll", &json!({})).unwrap();
        assert_eq!(acc.doc.plain_text(StoryRef::Body), "The draft audit timetable was agreed.", "Accept All body mismatch at level={level}");
        assert!(body_note_ids(&acc.doc).is_empty(), "Accept All must drop pending-deleted footnote ref at level={level}");

        let mut rej = Session::new(combined.doc.clone());
        rej.run("review.rejectAll", &json!({})).unwrap();
        assert_eq!(rej.doc.plain_text(StoryRef::Body), "The draft audit timetable was agreed.", "Reject All body mismatch at level={level}");
        let rej_ids = body_note_ids(&rej.doc);
        assert_eq!(rej_ids.len(), 1, "Reject All must restore live footnote ref at level={level}");
        assert_eq!(
            rej.doc.plain_text(StoryRef::Part(rej_ids[0])),
            expected_note_text,
            "Reject All must restore footnote text alongside live ref at level={level}"
        );

        // Step-by-step Next Change -> Accept / Reject must agree with Accept All / Reject All.
        let mut step_acc = Session::new(combined.doc.clone());
        step_acc.run("caret.set", &json!({"pos": Pos::body(0, 0)})).unwrap();
        step_acc.run("review.nextChange", &json!({})).unwrap();
        step_acc.run("review.accept", &json!({})).unwrap();
        assert!(body_note_ids(&step_acc.doc).is_empty(), "Next Change -> Accept must remove deleted footnote ref at level={level}");

        let mut step_rej = Session::new(combined.doc.clone());
        step_rej.run("caret.set", &json!({"pos": Pos::body(0, 0)})).unwrap();
        step_rej.run("review.nextChange", &json!({})).unwrap();
        step_rej.run("review.reject", &json!({})).unwrap();
        let step_rej_ids = body_note_ids(&step_rej.doc);
        assert_eq!(step_rej_ids.len(), 1, "Next Change -> Reject must restore footnote ref at level={level}");
        assert_eq!(step_rej.doc.plain_text(StoryRef::Part(step_rej_ids[0])), expected_note_text);
    }

    // 2. Control: live revised-only footnote (not deleted) + track-deleted body word "draft ".
    //    Reject All must still remove the inserted footnote ref and restore the original body.
    let mut rev_live_fn = session_with_note("The draft audit timetable was agreed.", "Note.", false);
    rev_live_fn.author = "Prior Author".into();
    rev_live_fn.run("caret.set", &json!({"pos": Pos::body(0, 0)})).unwrap();
    rev_live_fn.run("review.trackChanges", &json!({"value": true})).unwrap();
    rev_live_fn.run("select.text", &json!({"text": "draft "})).unwrap();
    rev_live_fn.run("text.delete", &json!({})).unwrap();

    for level in ["word", "character"] {
        let (combined, _) = combine_docs_at_level(&orig, &rev_live_fn.doc, level, &format!("combine-p2-live-fn-ctrl-{level}"));
        assert_all_revision_indices_valid(&combined.doc);

        let mut acc = Session::new(combined.doc.clone());
        acc.run("review.acceptAll", &json!({})).unwrap();
        assert_eq!(acc.doc.plain_text(StoryRef::Body), "The audit timetable was agreed.");
        let acc_ids = body_note_ids(&acc.doc);
        assert_eq!(acc_ids.len(), 1, "live revised footnote must survive Accept All at level={level}");
        assert_eq!(acc.doc.plain_text(StoryRef::Part(acc_ids[0])), expected_note_text);

        let mut rej = Session::new(combined.doc.clone());
        rej.run("review.rejectAll", &json!({})).unwrap();
        assert_eq!(rej.doc.plain_text(StoryRef::Body), "The draft audit timetable was agreed.");
        assert!(body_note_ids(&rej.doc).is_empty(), "live revised-only footnote must be removed on Reject All at level={level}");
    }

    // 3. Control: pending-deleted revised-only footnote inside a replacement hunk
    //    (original "The old audit.", revised "The new[NoteRef(del)] audit.").
    //    Because the replacement hunk carries an insertion index, both Accept All and Reject All
    //    remove the reference and neither leaves a dangling or empty footnote.
    let orig_repl = Document::from_text("The old audit.");
    let mut rev_repl = Session::new(Document::from_text("The new audit."));
    rev_repl.author = "Prior Author".into();
    let note_off = "The new".len();
    rev_repl.run("caret.set", &json!({"pos": Pos::body(0, note_off)})).unwrap();
    rev_repl.run("references.footnote", &json!({"text": "Note."})).unwrap();
    rev_repl.run("review.trackChanges", &json!({"value": true})).unwrap();
    rev_repl
        .run(
            "select.range",
            &json!({
                "anchor": Pos::body(0, note_off),
                "focus": Pos::body(0, note_off + wordcraft_doc::para::OBJ.len_utf8()),
            }),
        )
        .unwrap();
    rev_repl.run("text.delete", &json!({})).unwrap();

    for level in ["word", "character"] {
        let (combined, _) = combine_docs_at_level(&orig_repl, &rev_repl.doc, level, &format!("combine-p2-repl-fn-ctrl-{level}"));
        assert_all_revision_indices_valid(&combined.doc);

        let mut acc = Session::new(combined.doc.clone());
        acc.run("review.acceptAll", &json!({})).unwrap();
        assert_eq!(acc.doc.plain_text(StoryRef::Body), "The new audit.");
        assert!(body_note_ids(&acc.doc).is_empty(), "replacement deleted footnote must drop on Accept All at level={level}");

        let mut rej = Session::new(combined.doc.clone());
        rej.run("review.rejectAll", &json!({})).unwrap();
        assert_eq!(rej.doc.plain_text(StoryRef::Body), "The old audit.");
        assert!(body_note_ids(&rej.doc).is_empty(), "replacement deleted footnote must drop on Reject All at level={level}");
    }
}

#[test]
fn compare_handles_preexisting_tracked_deletions_in_both_inputs_and_mixed_same_paragraph() {
    // Different pre-existing deletions on each side, identical accept-resolved text.
    let base = doc_with_deleted_text("The draft audit timetable was agreed.", "draft ");
    let rev = doc_with_deleted_text("The interim audit timetable was agreed.", "interim ");
    let (compared, res) = compare_docs(&base, &rev, "both-del-diff");
    assert_eq!(res["changes"], 0);
    let body = compared.doc.plain_text(StoryRef::Body);
    assert!(!body.contains("draft") && !body.contains("interim"), "neither input's deletion may appear: {body:?}");
    assert_eq!(accept_all_text(&compared.doc, StoryRef::Body), "The audit timetable was agreed.");
    assert_eq!(reject_all_text(&compared.doc, StoryRef::Body), "The audit timetable was agreed.");

    // Same pre-existing deleted word on both sides: must not survive as live text or aliased del.
    let rev_same = doc_with_deleted_text("The draft audit timetable was agreed.", "draft ");
    let (compared_same, res_same) = compare_docs(&base, &rev_same, "both-del-same");
    assert_eq!(res_same["changes"], 0);
    assert!(!compared_same.doc.plain_text(StoryRef::Body).contains("draft"));
    assert_eq!(accept_all_text(&compared_same.doc, StoryRef::Body), "The audit timetable was agreed.");
    assert_eq!(reject_all_text(&compared_same.doc, StoryRef::Body), "The audit timetable was agreed.");

    // Same paragraph with base tracked insertion ("final ") and revised tracked deletion ("old ").
    let base_ins = doc_with_inserted_text("The ", "final ", "audit timetable was agreed.");
    let rev_del = doc_with_deleted_text("The old audit timetable was agreed.", "old ");
    let (compared_mix, res_mix) = compare_docs(&base_ins, &rev_del, "both-samepara");
    assert!(res_mix["changes"].as_u64().unwrap() >= 1);
    assert!(!compared_mix.doc.plain_text(StoryRef::Body).contains("old"), "revised deletion must not resurrect as insertion");
    assert_eq!(accept_all_text(&compared_mix.doc, StoryRef::Body), "The audit timetable was agreed.");
    assert_eq!(reject_all_text(&compared_mix.doc, StoryRef::Body), "The final audit timetable was agreed.");
}

#[test]
fn compare_handles_multi_paragraph_tracked_deletions_on_either_side() {
    // Delete across paragraph boundaries: tail of para 0, all of para 1, head of para 2.
    let make_multi_del = || {
        let mut s = Session::new(Document::from_text("Alpha drop0.\nWhole deleted middle.\ndrop2 Omega."));
        s.author = "Prior Author".into();
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        let a = Pos::body(0, "Alpha ".len());
        let b = Pos::body(2, "drop2 ".len());
        s.sel = Selection { anchor: a, focus: b };
        s.run("text.delete", &json!({})).unwrap();
        s.doc
    };
    let expected_accepted = "Alpha Omega.";
    let plain = Document::from_text(expected_accepted);

    // Multi-paragraph deletion in base vs accepted plain revised.
    let base_multi = make_multi_del();
    assert_eq!(accept_all_text(&base_multi, StoryRef::Body), expected_accepted);
    let (cmp_base, res_base) = compare_docs(&base_multi, &plain, "multi-base");
    assert_eq!(res_base["changes"], 0, "multi-paragraph base deletion matches accepted revised: {res_base}");
    assert_eq!(cmp_base.doc.body.len(), 1);
    assert_eq!(cmp_base.doc.plain_text(StoryRef::Body), expected_accepted);
    assert_eq!(accept_all_text(&cmp_base.doc, StoryRef::Body), expected_accepted);
    assert_eq!(reject_all_text(&cmp_base.doc, StoryRef::Body), expected_accepted);

    // Multi-paragraph deletion in revised vs accepted plain base.
    let rev_multi = make_multi_del();
    let (cmp_rev, res_rev) = compare_docs(&plain, &rev_multi, "multi-rev");
    assert_eq!(res_rev["changes"], 0, "multi-paragraph revised deletion matches accepted base: {res_rev}");
    assert_eq!(cmp_rev.doc.body.len(), 1);
    assert_eq!(cmp_rev.doc.plain_text(StoryRef::Body), expected_accepted);
    assert_eq!(accept_all_text(&cmp_rev.doc, StoryRef::Body), expected_accepted);
    assert_eq!(reject_all_text(&cmp_rev.doc, StoryRef::Body), expected_accepted);

    // Whole middle paragraph deleted (including its paragraph mark) in revised vs different surviving text in base.
    let mut s_whole = Session::new(Document::from_text("First.\nGone paragraph.\nLast."));
    s_whole.author = "Prior Author".into();
    s_whole.run("review.trackChanges", &json!({"value": true})).unwrap();
    s_whole.sel = Selection { anchor: Pos::body(1, 0), focus: Pos::body(2, 0) };
    s_whole.run("text.delete", &json!({})).unwrap();
    let base_two = Document::from_text("First.\nUpdated last.");
    let (cmp_whole, res_whole) = compare_docs(&base_two, &s_whole.doc, "multi-whole-rev");
    assert!(res_whole["changes"].as_u64().unwrap() >= 1, "the revised text differs from the base: {res_whole}");
    assert!(!cmp_whole.doc.plain_text(StoryRef::Body).contains("Gone paragraph"));
    assert_eq!(accept_all_text(&cmp_whole.doc, StoryRef::Body), "First.\nLast.");
    assert_eq!(reject_all_text(&cmp_whole.doc, StoryRef::Body), "First.\nUpdated last.");
}

#[test]
fn compare_collapses_trailing_deleted_paragraphs_like_accept_all() {
    let mark_para_deleted = |doc: &mut Document, story: StoryRef, path: &wordcraft_doc::Path, rev_id: u32| {
        let p = doc.para_mut(story, path).unwrap();
        let len = p.len();
        if len > 0 {
            p.format(0, len, &|c| c.del = Some(rev_id)).unwrap();
        }
        p.mark.del = Some(rev_id);
        p.touch();
    };

    // 1. Single trailing paragraph whose text and mark are both tracked-deleted collapses to match
    //    Accept All on both base and revised sides.
    let mut doc_trail = Document::from_text("Keep\nGone");
    doc_trail.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    mark_para_deleted(&mut doc_trail, StoryRef::Body, &wordcraft_doc::Path::top(1), 0);

    let mut acc_trail = Session::new(doc_trail.clone());
    acc_trail.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(acc_trail.doc.body.len(), 1);
    assert_eq!(acc_trail.doc.plain_text(StoryRef::Body), "Keep");

    let keep_only = Document::from_text("Keep");
    for (tag, a, b) in [("trail-base", &doc_trail, &keep_only), ("trail-rev", &keep_only, &doc_trail)] {
        let (cmp, res) = compare_docs(a, b, tag);
        assert_eq!(res["changes"], 0, "{tag}: trailing deleted para must collapse to match Accept All: {res}");
        assert_eq!(cmp.doc.body.len(), 1, "{tag}: trailing deleted para must not survive emptied");
        assert_eq!(cmp.doc.plain_text(StoryRef::Body), "Keep");
        assert_eq!(accept_all_text(&cmp.doc, StoryRef::Body), "Keep");
        assert_eq!(reject_all_text(&cmp.doc, StoryRef::Body), "Keep");
    }

    // 2. Two consecutive trailing deleted paragraphs both collapse.
    let mut doc_two_trail = Document::from_text("Keep\nGone1\nGone2");
    doc_two_trail.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    mark_para_deleted(&mut doc_two_trail, StoryRef::Body, &wordcraft_doc::Path::top(1), 0);
    mark_para_deleted(&mut doc_two_trail, StoryRef::Body, &wordcraft_doc::Path::top(2), 0);
    let (cmp_two, res_two) = compare_docs(&doc_two_trail, &keep_only, "trail-two-base");
    assert_eq!(res_two["changes"], 0, "two trailing deleted paras collapse: {res_two}");
    assert_eq!(cmp_two.doc.body.len(), 1);
    assert_eq!(cmp_two.doc.plain_text(StoryRef::Body), "Keep");

    // 3. Trailing deleted paragraph inside a table cell collapses too.
    let make_cell_doc = |paras: Vec<Paragraph>, with_del_rev: bool| {
        let mut cell = wordcraft_doc::table::Cell::empty();
        cell.blocks = paras.into_iter().map(para_block).collect();
        let tbl = wordcraft_doc::table::Table {
            grid: vec![200.0],
            rows: vec![wordcraft_doc::table::Row { cells: vec![cell], ..Default::default() }],
            ..Default::default()
        };
        let mut d = Document::new();
        if with_del_rev {
            d.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
        }
        d.body = vec![Arc::new(Block::Table(tbl)), para_block(Paragraph::new())];
        d
    };
    let mut cell_del_p = Paragraph::new();
    cell_del_p.insert_text(0, "Gone", &CharProps { del: Some(0), ..Default::default() }).unwrap();
    cell_del_p.mark.del = Some(0);
    let cell_del_doc = make_cell_doc(vec![Paragraph::with_text("Keep", CharProps::default()), cell_del_p], true);
    let cell_plain_doc = make_cell_doc(vec![Paragraph::with_text("Keep", CharProps::default())], false);
    let (cmp_cell, res_cell) = compare_docs(&cell_del_doc, &cell_plain_doc, "trail-cell-base");
    assert_eq!(res_cell["changes"], 0, "trailing deleted cell para must collapse: {res_cell}");
    let out_cell_blocks = &cmp_cell.doc.body[0].as_table().unwrap().rows[0].cells[0].blocks;
    assert_eq!(out_cell_blocks.len(), 1, "trailing deleted cell para must be removed");
    assert_eq!(out_cell_blocks[0].as_para().unwrap().plain_text(), "Keep");

    // 4. Guards matching `remove_trailing_para`:
    //    (a) Sole paragraph in a story stays (emptied, mark.del cleared).
    let mut sole = Document::from_text("Gone");
    sole.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    mark_para_deleted(&mut sole, StoryRef::Body, &wordcraft_doc::Path::top(0), 0);
    let (cmp_sole, res_sole) = compare_docs(&sole, &Document::new(), "trail-sole");
    assert_eq!(res_sole["changes"], 0);
    assert_eq!(cmp_sole.doc.body.len(), 1);
    assert_eq!(cmp_sole.doc.plain_text(StoryRef::Body), "");
    assert!(cmp_sole.doc.body[0].as_para().unwrap().mark.del.is_none());

    //    (b) Trailing deleted paragraph carrying a section break stays (matches Accept All).
    let mut sec_trail = Document::from_text("Keep\nGone");
    sec_trail.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    sec_trail.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap().section =
        Some(Box::new(wordcraft_doc::section::SectionProps::default()));
    mark_para_deleted(&mut sec_trail, StoryRef::Body, &wordcraft_doc::Path::top(1), 0);
    let mut acc_sec = Session::new(sec_trail.clone());
    acc_sec.run("review.acceptAll", &json!({})).unwrap();
    let (cmp_sec, res_sec) = compare_docs(&sec_trail, &acc_sec.doc, "trail-section-guard");
    assert_eq!(res_sec["changes"], 0);
    assert_eq!(cmp_sec.doc.body.len(), acc_sec.doc.body.len());
}

#[test]
fn compare_pre_table_deleted_paragraph_only_preserves_two_table_separator() {
    let make_table = |label: &str| {
        let mut cell = wordcraft_doc::table::Cell::empty();
        cell.blocks = vec![para_block(Paragraph::with_text(label, CharProps::default()))];
        Arc::new(Block::Table(wordcraft_doc::table::Table {
            grid: vec![200.0],
            rows: vec![wordcraft_doc::table::Row { cells: vec![cell], ..Default::default() }],
            ..Default::default()
        }))
    };
    let make_del_para = |text: &str| {
        let mut p = Paragraph::new();
        p.insert_text(0, text, &CharProps { del: Some(0), ..Default::default() }).unwrap();
        p.mark.del = Some(0);
        para_block(p)
    };

    // 1. Single table preceded by a tracked-deleted paragraph (`Stable / Expired / [Table] / After`):
    //    removing `Expired` cannot join two tables, so Compare removes it cleanly.
    let mut single_mid = Document::new();
    single_mid.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    single_mid.body = vec![
        para_block(Paragraph::with_text("Stable", CharProps::default())),
        make_del_para("Expired"),
        make_table("T1"),
        para_block(Paragraph::with_text("After", CharProps::default())),
    ];
    let mut expected_single_mid = Document::new();
    expected_single_mid.body = vec![
        para_block(Paragraph::with_text("Stable", CharProps::default())),
        make_table("T1"),
        para_block(Paragraph::with_text("After", CharProps::default())),
    ];
    let (cmp_mid, res_mid) = compare_docs(&single_mid, &expected_single_mid, "pre-table-single-mid");
    assert_eq!(res_mid["changes"], 0, "deleted paragraph before sole table must collapse: {res_mid}");
    assert_eq!(cmp_mid.doc.body.len(), 3);
    assert!(cmp_mid.doc.body[1].as_table().is_some());

    // 2. Leading tracked-deleted paragraph before a sole table (`Expired / [Table] / After`) also
    //    collapses because there is no preceding table to join.
    let mut single_lead = Document::new();
    single_lead.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    single_lead.body = vec![make_del_para("Expired"), make_table("T1"), para_block(Paragraph::with_text("After", CharProps::default()))];
    let mut expected_single_lead = Document::new();
    expected_single_lead.body = vec![make_table("T1"), para_block(Paragraph::with_text("After", CharProps::default()))];
    let (cmp_lead, res_lead) = compare_docs(&single_lead, &expected_single_lead, "pre-table-single-lead");
    assert_eq!(res_lead["changes"], 0, "leading deleted paragraph before sole table must collapse: {res_lead}");
    assert_eq!(cmp_lead.doc.body.len(), 2);
    assert!(cmp_lead.doc.body[0].as_table().is_some());

    // 3. Two tables separated by a tracked-deleted paragraph (`[T1] / Gone / [T2] / End`):
    //    removing the separator would make two tables adjacent, so one empty paragraph stays.
    let mut between_two = Document::new();
    between_two.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    between_two.body = vec![make_table("T1"), make_del_para("Gone"), make_table("T2"), para_block(Paragraph::with_text("End", CharProps::default()))];
    let mut expected_two = Document::new();
    expected_two.body =
        vec![make_table("T1"), para_block(Paragraph::new()), make_table("T2"), para_block(Paragraph::with_text("End", CharProps::default()))];
    let (cmp_two, res_two) = compare_docs(&between_two, &expected_two, "pre-table-between-two");
    assert_eq!(res_two["changes"], 0, "separator between two tables must stay as empty paragraph: {res_two}");
    assert_eq!(cmp_two.doc.body.len(), 4);
    assert!(cmp_two.doc.body[0].as_table().is_some());
    assert_eq!(cmp_two.doc.body[1].as_para().unwrap().plain_text(), "");
    assert!(cmp_two.doc.body[1].as_para().unwrap().mark.del.is_none());
    assert!(cmp_two.doc.body[2].as_table().is_some());

    // 4. Two consecutive tracked-deleted paragraphs between two tables collapse to a single empty
    //    separator paragraph (no table merge, no duplicate blank separator).
    let mut two_between_two = Document::new();
    two_between_two.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    two_between_two.body = vec![
        make_table("T1"),
        make_del_para("Gone1"),
        make_del_para("Gone2"),
        make_table("T2"),
        para_block(Paragraph::with_text("End", CharProps::default())),
    ];
    let (cmp_two_sep, res_two_sep) = compare_docs(&two_between_two, &expected_two, "pre-table-two-between-two");
    assert_eq!(res_two_sep["changes"], 0, "two deleted paras between two tables collapse to one separator: {res_two_sep}");
    assert_eq!(cmp_two_sep.doc.body.len(), 4);
}

#[test]
fn compare_handles_tracked_deletions_in_tables_footnotes_endnotes_and_text_boxes() {
    // 1. Table cell tracked deletion on revised side (and base side).
    let make_table_doc = |cell_text: &str, del_word: Option<&str>| {
        let mut s = Session::new(Document::new());
        s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
        s.run("text.insert", &json!({"text": cell_text})).unwrap();
        if let Some(word) = del_word {
            s.author = "Prior Author".into();
            s.run("review.trackChanges", &json!({"value": true})).unwrap();
            s.run("select.text", &json!({"text": word})).unwrap();
            s.run("text.delete", &json!({})).unwrap();
        }
        s.doc
    };
    let tbl_plain = make_table_doc("Cell value", None);
    let tbl_del = make_table_doc("Cell draft value", Some("draft "));
    let (cmp_tbl_rev, res_tbl_rev) = compare_docs(&tbl_plain, &tbl_del, "table-rev-del");
    assert_eq!(res_tbl_rev["changes"], 0);
    assert!(!cmp_tbl_rev.doc.plain_text(StoryRef::Body).contains("draft"));
    assert_eq!(cmp_tbl_rev.doc.body[0].as_table().unwrap().rows[0].cells[0].blocks[0].as_para().unwrap().plain_text(), "Cell value");
    assert_eq!(accept_all_text(&cmp_tbl_rev.doc, StoryRef::Body).trim(), "Cell value");
    assert_eq!(reject_all_text(&cmp_tbl_rev.doc, StoryRef::Body).trim(), "Cell value");
    let (cmp_tbl_base, res_tbl_base) = compare_docs(&tbl_del, &tbl_plain, "table-base-del");
    assert_eq!(res_tbl_base["changes"], 0);
    assert!(!cmp_tbl_base.doc.plain_text(StoryRef::Body).contains("draft"));
    assert_eq!(cmp_tbl_base.doc.body[0].as_table().unwrap().rows[0].cells[0].blocks[0].as_para().unwrap().plain_text(), "Cell value");
    assert_eq!(accept_all_text(&cmp_tbl_base.doc, StoryRef::Body).trim(), "Cell value");
    assert_eq!(reject_all_text(&cmp_tbl_base.doc, StoryRef::Body).trim(), "Cell value");

    // 2. Footnote & endnote tracked deletions (both paired and newly inserted notes).
    let make_note_doc = |note_text: &str, del_word: Option<&str>, endnote: bool| {
        let mut s = session_with_note("Body paragraph.", note_text, endnote);
        if let Some(word) = del_word {
            let kind = if endnote { wordcraft_doc::PartKind::Endnote } else { wordcraft_doc::PartKind::Footnote };
            let note_id = s.doc.parts.iter().find(|(_, p)| p.kind == kind).map(|(&id, _)| id).unwrap();
            let rev_id = s.doc.revisions.len() as u32;
            s.doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
            let p = s.doc.para_mut(StoryRef::Part(note_id), &wordcraft_doc::Path::top(0)).unwrap();
            let start = p.text.find(word).unwrap();
            p.format(start, start + word.len(), &|c| c.del = Some(rev_id)).unwrap();
        }
        s.doc
    };
    for endnote in [false, true] {
        let kind = if endnote { wordcraft_doc::PartKind::Endnote } else { wordcraft_doc::PartKind::Footnote };
        let plain_note = make_note_doc("Clean note.", None, endnote);
        let del_note = make_note_doc("Clean draft note.", Some("draft "), endnote);

        for (tag, a, b) in [("note-base-del", &del_note, &plain_note), ("note-rev-del", &plain_note, &del_note)] {
            let (cmp, res) = compare_docs(a, b, tag);
            assert_eq!(res["changes"], 0, "{tag} endnote={endnote}: {res}");
            let note_id = cmp.doc.parts.iter().find(|(_, p)| p.kind == kind).map(|(&id, _)| id).unwrap();
            assert!(!cmp.doc.plain_text(StoryRef::Part(note_id)).contains("draft"), "{tag}: deleted note word must not resurrect");
            assert_eq!(accept_all_text(&cmp.doc, StoryRef::Part(note_id)), " Clean note.");
            assert_eq!(reject_all_text(&cmp.doc, StoryRef::Part(note_id)), " Clean note.");
        }
    }

    // 3. Revised footnote whose entire text was tracked-deleted must not resurrect as unmarked live
    //    text in a paired note or as inserted text in a newly added note.
    let mut orig_fn = Session::new(Document::from_text("Para one.\nPara two."));
    orig_fn.run("caret.set", &json!({"pos": Pos::body(0, "Para one.".len())})).unwrap();
    orig_fn.run("references.footnote", &json!({"text": "Kept note."})).unwrap();
    let orig_fn_id = orig_fn.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).unwrap();

    let mut rev_fn = Session::new(Document::from_text("Para one.\nPara two."));
    rev_fn.run("caret.set", &json!({"pos": Pos::body(0, "Para one.".len())})).unwrap();
    rev_fn.run("references.footnote", &json!({"text": "Kept note."})).unwrap();
    rev_fn.run("caret.set", &json!({"pos": Pos::body(1, "Para two.".len())})).unwrap();
    rev_fn.run("references.footnote", &json!({"text": "Gone inserted note."})).unwrap();
    rev_fn.doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-20T14:05:00Z"));
    for part in rev_fn.doc.parts.values_mut() {
        if part.kind == wordcraft_doc::PartKind::Footnote
            && let Some(Block::Para(p)) = part.blocks.first_mut().map(Arc::make_mut)
            && let Some(r) = p.runs.last_mut()
        {
            r.props.del = Some(0);
        }
    }
    let (cmp_fn, res_fn) = compare_docs(&orig_fn.doc, &rev_fn.doc, "rev-fn-full-del");
    assert!(res_fn["changes"].as_u64().unwrap() >= 1, "the revised note deletion is a change: {res_fn}");
    // Paired note: revised deleted " Kept note.", so Compare marks it deleted (Accept drops it, Reject restores it).
    assert_eq!(accept_all_text(&cmp_fn.doc, StoryRef::Part(orig_fn_id)), "");
    assert_eq!(reject_all_text(&cmp_fn.doc, StoryRef::Part(orig_fn_id)), " Kept note.");
    // Newly added note in revised had its text deleted: must not resurrect on Accept All.
    let added_fn_id =
        cmp_fn.doc.parts.iter().find(|&(&id, p)| id != orig_fn_id && p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).unwrap();
    assert!(!cmp_fn.doc.plain_text(StoryRef::Part(added_fn_id)).contains("Gone inserted note"));
    assert_eq!(accept_all_text(&cmp_fn.doc, StoryRef::Part(added_fn_id)), "");

    // 4. Tracked deletion of a footnote reference in body drops the orphaned footnote part before compare.
    let mut rev_del_ref = session_with_note("Body paragraph.", "Orphaned note.", false);
    let ref_off = rev_del_ref.doc.body[0].as_para().unwrap().object_offsets()[0];
    let rev_id = rev_del_ref.doc.revisions.len() as u32;
    rev_del_ref.doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-20T14:05:00Z"));
    rev_del_ref
        .doc
        .para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0))
        .unwrap()
        .format(ref_off, ref_off + wordcraft_doc::para::OBJ.len_utf8(), &|c| c.del = Some(rev_id))
        .unwrap();
    let plain_body = Document::from_text("Body paragraph.");
    let (cmp_orphan, res_orphan) = compare_docs(&plain_body, &rev_del_ref.doc, "rev-del-noteref");
    assert_eq!(res_orphan["changes"], 0);
    assert!(
        !cmp_orphan.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::Footnote),
        "deleted footnote reference must not adopt an orphaned footnote part"
    );
}

#[test]
fn compare_handles_tracked_deletions_in_text_boxes() {
    let make_tb_doc = |tb_text: &str, del_word: Option<&str>| {
        let mut s = Session::new(Document::from_text("Main body."));
        s.run("insert.textBox", &json!({"text": tb_text})).unwrap();
        if let Some(word) = del_word {
            let tb_id = s.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::TextBox).map(|(&id, _)| id).unwrap();
            let rev_id = s.doc.revisions.len() as u32;
            s.doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
            let p = s.doc.para_mut(StoryRef::Part(tb_id), &wordcraft_doc::Path::top(0)).unwrap();
            let start = p.text.find(word).unwrap();
            p.format(start, start + word.len(), &|c| c.del = Some(rev_id)).unwrap();
        }
        s.doc
    };
    let tb_plain = make_tb_doc("Box content.", None);
    let tb_del = make_tb_doc("Box draft content.", Some("draft "));
    for (tag, a, b) in [("tb-base-del", &tb_del, &tb_plain), ("tb-rev-del", &tb_plain, &tb_del)] {
        let (cmp_tb, res_tb) = compare_docs(a, b, tag);
        assert_eq!(res_tb["changes"], 0, "{tag}: {res_tb}");
        let active_tb_id = cmp_tb
            .doc
            .body
            .iter()
            .filter_map(|blk| blk.as_para())
            .flat_map(|p| p.objects.iter())
            .find_map(InlineObject::text_box)
            .unwrap_or_else(|| panic!("{tag}: surviving output shape must carry a text-box story ID"));
        assert!(
            cmp_tb.doc.parts.get(&active_tb_id).is_some_and(|p| p.kind == wordcraft_doc::PartKind::TextBox),
            "{tag}: surviving shape story ID {active_tb_id} must resolve to a TextBox part"
        );
        assert!(
            cmp_tb.doc.plain_text(StoryRef::Part(active_tb_id)).contains("Box content."),
            "{tag}: surviving text box must contain \"Box content.\""
        );
        for (&id, part) in &cmp_tb.doc.parts {
            if part.kind == wordcraft_doc::PartKind::TextBox {
                assert!(!cmp_tb.doc.plain_text(StoryRef::Part(id)).contains("draft"), "{tag}: deleted text box word must not resurrect");
            }
        }
    }
}

#[test]
fn compare_preserves_preexisting_insertions_and_format_revisions_behaviour() {
    // Pre-existing insertion in revised still surfaces as a tracked insertion; Accept/Reject match.
    let base = Document::from_text("The audit timetable was agreed.");
    let rev_ins = doc_with_inserted_text("The ", "final ", "audit timetable was agreed.");
    let (cmp_ins, res_ins) = compare_docs(&base, &rev_ins, "rev-ins");
    assert!(res_ins["changes"].as_u64().unwrap() >= 1);
    assert_eq!(accept_all_text(&cmp_ins.doc, StoryRef::Body), "The final audit timetable was agreed.");
    assert_eq!(reject_all_text(&cmp_ins.doc, StoryRef::Body), "The audit timetable was agreed.");

    // Pre-existing formatting revision in base survives untouched when visible formatting matches revised.
    let mut s_base = Session::new(Document::from_text("The audit timetable."));
    s_base.author = "Prior Author".into();
    s_base.run("review.trackChanges", &json!({"value": true})).unwrap();
    s_base.run("select.text", &json!({"text": "audit"})).unwrap();
    s_base.run("format.bold", &json!({})).unwrap();
    let mut s_rev = Session::new(Document::from_text("The audit timetable."));
    s_rev.run("select.text", &json!({"text": "audit"})).unwrap();
    s_rev.run("format.bold", &json!({})).unwrap();
    let (cmp_fmt, _) = compare_docs(&s_base.doc, &s_rev.doc, "base-fmt");
    let p = cmp_fmt.doc.body[0].as_para().unwrap();
    let fmt_rev = p.run_ranges().find_map(|(_, c)| c.fmt_change.as_ref().map(|ch| ch.rev));
    assert_eq!(
        fmt_rev.and_then(|id| cmp_fmt.doc.revisions.get(id as usize)).map(|r| r.author.as_str()),
        Some("Prior Author"),
        "pre-existing base formatting revision keeps its author when formatting matches"
    );
}

/// Builds a paragraph containing `discard` deleted by author `"D"` immediately followed by `keep`
/// inserted by author `"I"` (plus optional bold formatting on `keep`).
fn para_adjacent_foreign_del_and_ins(doc: &mut Document, discard: &str, keep: &str, keep_bold: bool) -> Paragraph {
    let del_id = doc.revisions.len() as u32;
    doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Author D", "2026-10-15T09:30:00Z"));
    let ins_id = doc.revisions.len() as u32;
    doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Insert, "Author I", "2026-10-16T10:00:00Z"));
    let mut p = Paragraph::new();
    p.insert_text(0, discard, &CharProps { del: Some(del_id), ..Default::default() }).unwrap();
    let at = p.len();
    p.insert_text(at, keep, &CharProps { ins: Some(ins_id), bold: keep_bold.then_some(true), ..Default::default() }).unwrap();
    p
}

#[test]
fn compare_equal_path_strips_foreign_insertions_across_adjacent_authors_tables_and_text_boxes() {
    // 1. Body paragraph: base plain "keep"; revised DOCX has Author D deleting "discard" right
    //    before Author I inserting "keep". Both accept-resolved inputs read "keep".
    let base = Document::from_text("keep");
    let mut rev = Document::new();
    rev.body[0] = para_block(para_adjacent_foreign_del_and_ins(&mut rev, "discard", "keep", false));

    let (compared, res) = compare_docs(&base, &rev, "adj-authors");
    assert_eq!(res["changes"], 0, "accept-resolved texts are identical: {res}");
    assert_eq!(compared.doc.plain_text(StoryRef::Body), "keep");
    assert_eq!(accept_all_text(&compared.doc, StoryRef::Body), "keep");
    assert_eq!(reject_all_text(&compared.doc, StoryRef::Body), "keep", "Reject All must not erase unchanged text");

    // Same adjacent-author case with formatting: false.
    let rev_path = save_temp_docx(&rev, "adj-authors-nofmt");
    let mut s_nf = Session::new(base.clone());
    let res_nf = s_nf
        .run("review.compare", &json!({"path": rev_path.to_string_lossy(), "author": "Compare Study", "formatting": false, "showIn": "new"}))
        .unwrap();
    let _ = std::fs::remove_file(&rev_path);
    assert_eq!(res_nf["changes"], 0);
    assert_eq!(reject_all_text(&s_nf.doc, StoryRef::Body), "keep");

    // Same adjacent-author case where Author I also made "keep" bold: formatting change must be tracked, and
    // Reject All must restore unbold "keep" rather than deleting it.
    let mut rev_bold = Document::new();
    rev_bold.body[0] = para_block(para_adjacent_foreign_del_and_ins(&mut rev_bold, "discard", "keep", true));
    let (cmp_bold, res_bold) = compare_docs(&base, &rev_bold, "adj-authors-bold");
    assert!(res_bold["changes"].as_u64().unwrap() >= 1);
    let mut s_acc = Session::new(cmp_bold.doc.clone());
    s_acc.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s_acc.doc.plain_text(StoryRef::Body), "keep");
    assert_eq!(s_acc.doc.body[0].as_para().unwrap().props_of_char(0).bold, Some(true));
    let mut s_rej = Session::new(cmp_bold.doc.clone());
    s_rej.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(s_rej.doc.plain_text(StoryRef::Body), "keep");
    assert_ne!(s_rej.doc.body[0].as_para().unwrap().props_of_char(0).bold, Some(true));

    // 2. Matched table cell with adjacent foreign deletion + insertion on revised side.
    let make_single_cell_table = |p: Paragraph| {
        let mut cell = wordcraft_doc::table::Cell::empty();
        cell.blocks = vec![para_block(p)];
        let tbl = wordcraft_doc::table::Table {
            grid: vec![200.0],
            rows: vec![wordcraft_doc::table::Row { cells: vec![cell], ..Default::default() }],
            ..Default::default()
        };
        Arc::new(Block::Table(tbl))
    };
    let mut tbl_base = Document::new();
    tbl_base.body = vec![make_single_cell_table(Paragraph::with_text("keep", CharProps::default())), para_block(Paragraph::new())];
    let mut tbl_rev = Document::new();
    let rev_cell_para = para_adjacent_foreign_del_and_ins(&mut tbl_rev, "discard", "keep", false);
    tbl_rev.body = vec![make_single_cell_table(rev_cell_para), para_block(Paragraph::new())];
    let (cmp_tbl, res_tbl) = compare_docs(&tbl_base, &tbl_rev, "adj-authors-table");
    assert_eq!(res_tbl["changes"], 0, "matched table must report zero changes: {res_tbl}");
    assert_eq!(accept_all_text(&cmp_tbl.doc, StoryRef::Body).trim(), "keep");
    assert_eq!(reject_all_text(&cmp_tbl.doc, StoryRef::Body).trim(), "keep");

    // 3. Adopted text box with adjacent foreign deletion + insertion on revised side.
    let mut tb_base = Session::new(Document::from_text("Main."));
    tb_base.run("insert.textBox", &json!({"text": "keep"})).unwrap();
    let mut tb_rev = Session::new(Document::from_text("Main."));
    tb_rev.run("insert.textBox", &json!({"text": "placeholder"})).unwrap();
    let rev_tb_id = tb_rev.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::TextBox).map(|(&id, _)| id).unwrap();
    let tb_para = para_adjacent_foreign_del_and_ins(&mut tb_rev.doc, "discard", "keep", false);
    tb_rev.doc.parts.get_mut(&rev_tb_id).unwrap().blocks = vec![para_block(tb_para)];
    let (cmp_tb, res_tb) = compare_docs(&tb_base.doc, &tb_rev.doc, "adj-authors-tb");
    assert_eq!(res_tb["changes"], 0, "equal text box must report zero changes: {res_tb}");
    let active_tb_id = cmp_tb.doc.body[0].as_para().unwrap().objects.iter().find_map(|o| o.text_box()).unwrap();
    assert_eq!(accept_all_text(&cmp_tb.doc, StoryRef::Part(active_tb_id)), "keep");
    assert_eq!(reject_all_text(&cmp_tb.doc, StoryRef::Part(active_tb_id)), "keep");

    // 4. Foreign paragraph mark insertion on equal multi-paragraph revised document.
    let base_multi = Document::from_text("Alpha\nBeta");
    let mut rev_multi = Document::from_text("Alpha\nBeta");
    rev_multi.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Insert, "Author I", "2026-10-16T10:00:00Z"));
    rev_multi.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().mark.ins = Some(0);
    let (cmp_mark, res_mark) = compare_docs(&base_multi, &rev_multi, "adj-mark-ins");
    assert_eq!(res_mark["changes"], 0);
    assert_all_revision_indices_valid(&cmp_mark.doc);
    assert!(cmp_mark.doc.body[0].as_para().unwrap().mark.ins.is_none(), "foreign mark ins must be stripped on equal paragraph");
    assert_eq!(accept_all_text(&cmp_mark.doc, StoryRef::Body), "Alpha\nBeta");
    assert_eq!(reject_all_text(&cmp_mark.doc, StoryRef::Body), "Alpha\nBeta");
}

#[test]
fn compare_whole_block_delete_preserves_base_pending_insertions() {
    // 1. Whole-paragraph pre-existing insertion in base removed in revised: Compare preserves the
    //    base's pending `ins` alongside Compare's `del`, so neither Accept All nor Reject All
    //    leaves unaccepted base text behind.
    let mut base_whole_ins = Document::from_text("Extra\nKeep");
    base_whole_ins.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Insert, "Author I", "2026-10-15T09:30:00Z"));
    let p0 = base_whole_ins.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let len0 = p0.len();
    p0.format(0, len0, &|c| c.ins = Some(0)).unwrap();
    p0.mark.ins = Some(0);
    let rev_only_keep = Document::from_text("Keep");
    let (cmp_whole, res_whole) = compare_docs(&base_whole_ins, &rev_only_keep, "base-whole-ins");
    assert!(res_whole["changes"].as_u64().unwrap() >= 1);
    assert_all_revision_indices_valid(&cmp_whole.doc);
    let del_p0 = cmp_whole.doc.body[0].as_para().unwrap();
    assert_eq!(del_p0.plain_text(), "Extra");
    assert_eq!(del_p0.props_of_char(0).ins, Some(0), "whole-block delete must preserve base pending ins on runs");
    assert_eq!(del_p0.mark.ins, Some(0), "whole-block delete must preserve base pending ins on paragraph mark");
    assert!(del_p0.props_of_char(0).del.is_some(), "whole-block delete must still mark runs deleted by Compare");
    assert!(del_p0.mark.del.is_some(), "whole-block delete must still mark paragraph mark deleted by Compare");
    assert_eq!(cmp_whole.doc.revisions[0].author, "Author I");
    assert_eq!(accept_all_text(&cmp_whole.doc, StoryRef::Body), "Keep");
    assert_eq!(reject_all_text(&cmp_whole.doc, StoryRef::Body), "Keep");

    // 2. Deleted base footnote carrying another author's pending insertion also preserves base `ins`.
    let mut base_fn_ins = session_with_note("Keep", "Draft note.", false).doc;
    let base_fn_id = base_fn_ins.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).unwrap();
    let ins_rev = base_fn_ins.revisions.len() as u32;
    base_fn_ins.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Insert, "Author I", "2026-10-15T09:30:00Z"));
    let fn_p = base_fn_ins.para_mut(StoryRef::Part(base_fn_id), &wordcraft_doc::Path::top(0)).unwrap();
    let draft_start = fn_p.text.find("Draft note.").unwrap();
    fn_p.format(draft_start, draft_start + "Draft note.".len(), &|c| c.ins = Some(ins_rev)).unwrap();
    let (cmp_fn_ins, res_fn_ins) = compare_docs(&base_fn_ins, &rev_only_keep, "base-fn-whole-ins");
    assert!(res_fn_ins["changes"].as_u64().unwrap() >= 1, "the revised document drops the base note: {res_fn_ins}");
    assert_all_revision_indices_valid(&cmp_fn_ins.doc);
    let out_fn_p = cmp_fn_ins.doc.para(StoryRef::Part(base_fn_id), &wordcraft_doc::Path::top(0)).unwrap();
    let out_draft_start = out_fn_p.text.find("Draft note.").unwrap();
    let out_draft_props = out_fn_p.props_of_char(out_draft_start);
    assert_eq!(out_draft_props.ins, Some(ins_rev), "deleted base note must preserve base pending ins");
    assert!(out_draft_props.del.is_some(), "deleted base note must carry Compare's del");
    assert!(!reject_all_text(&cmp_fn_ins.doc, StoryRef::Part(base_fn_id)).contains("Draft note."));
}

/// Builds a document containing a chain of `depth` nested 1x1 tables whose innermost cell holds
/// `leaf`, returning `(doc, leaf_path)`. Enclosing cells end with a trailing empty paragraph as
/// OOXML (`w:tc`) requires, so DOCX round-trips keep the exact same cell block structure.
fn doc_with_nested_table_leaf(depth: usize, leaf: Paragraph) -> (Document, wordcraft_doc::Path) {
    let mut current: Arc<Block> = para_block(leaf);
    for level in 0..depth {
        let mut cell = wordcraft_doc::table::Cell::empty();
        cell.blocks = if level == 0 { vec![current] } else { vec![current, para_block(Paragraph::new())] };
        let tbl = wordcraft_doc::table::Table {
            grid: vec![120.0],
            rows: vec![wordcraft_doc::table::Row { cells: vec![cell], ..Default::default() }],
            ..Default::default()
        };
        current = Arc::new(Block::Table(tbl));
    }
    let mut doc = Document::new();
    doc.body = vec![current, para_block(Paragraph::new())];
    let mut raw = Vec::with_capacity(depth * 3 + 1);
    for _ in 0..depth {
        raw.extend_from_slice(&[0, 0, 0]);
    }
    raw.push(0);
    (doc, wordcraft_doc::Path(raw))
}

/// Round-trips `doc` through DOCX so in-memory base fixtures and DOCX-loaded revised fixtures
/// share identical serialization defaults (table properties, note reference formatting, etc.).
fn roundtrip_docx(doc: &Document, tag: &str) -> Document {
    let path = save_temp_docx(doc, tag);
    let reopened = crate::io::open_path(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    reopened
}

#[test]
fn compare_resolves_tracked_deletions_past_depth_16_and_preserves_deep_note_refs() {
    // 1. Tracked deletion at depth 17 and depth 18 (within MAX_TABLE_DEPTH = 18, past PARA_WALK_DEPTH = 16).
    for depth in [17usize, 18] {
        let (plain_doc, leaf_path) = doc_with_nested_table_leaf(depth, Paragraph::new());
        let mut del_leaf = Paragraph::new();
        del_leaf.insert_text(0, "draft", &CharProps { del: Some(0), ..Default::default() }).unwrap();
        let (mut del_doc, del_path) = doc_with_nested_table_leaf(depth, del_leaf);
        del_doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
        assert_eq!(leaf_path, del_path);
        assert_eq!(del_doc.para(StoryRef::Body, &leaf_path).unwrap().plain_text(), "draft");

        for (tag, a, b) in [(format!("deep-{depth}-base"), &del_doc, &plain_doc), (format!("deep-{depth}-rev"), &plain_doc, &del_doc)] {
            let (cmp, res) = compare_docs(a, b, &tag);
            assert_eq!(res["changes"], 0, "{tag}: accepted depth-{depth} cells match: {res}");
            let leaf = cmp.doc.para(StoryRef::Body, &leaf_path).expect("explicit deep leaf path must exist");
            assert_eq!(leaf.plain_text(), "", "{tag}: depth-{depth} tracked deletion must be removed");
            assert!(leaf.runs.iter().all(|r| r.props.del.is_none()), "{tag}: no leftover del run at depth {depth}");
        }
    }

    // 2. Footnote whose shallow body reference is tracked-deleted while a depth-17 cell holds a
    //    surviving reference: the full-depth liveness scan must preserve the footnote part.
    let mut deep_ref_leaf = Paragraph::with_text("deep ", CharProps::default());
    let (mut doc_shared, leaf_path) = doc_with_nested_table_leaf(17, Paragraph::new());
    let fn_id = doc_shared
        .add_part(wordcraft_doc::PartKind::Footnote, vec![para_block(Paragraph::with_text("Deeply referenced note.", CharProps::default()))]);
    let note_ref = InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id: fn_id, custom: String::new() };
    let at_leaf = deep_ref_leaf.len();
    deep_ref_leaf.insert_object(at_leaf, note_ref, &CharProps::default()).unwrap();
    *doc_shared.para_mut(StoryRef::Body, &leaf_path).unwrap() = deep_ref_leaf;

    let surviving_doc = roundtrip_docx(&doc_shared, "deep-note-ref-rt");
    let surviving_fn_id = surviving_doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).unwrap();
    let mut doc_with_shallow_del = surviving_doc.clone();
    let del_rev = doc_with_shallow_del.revisions.len() as u32;
    doc_with_shallow_del.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let shallow = doc_with_shallow_del.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap();
    shallow
        .insert_object(
            0,
            InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id: surviving_fn_id, custom: String::new() },
            &CharProps { del: Some(del_rev), ..Default::default() },
        )
        .unwrap();

    let (cmp_deep_ref, res_deep_ref) = compare_docs(&doc_with_shallow_del, &surviving_doc, "deep-note-ref");
    assert_eq!(res_deep_ref["changes"], 0, "surviving deep footnote ref must match: {res_deep_ref}");
    let shallow_out = cmp_deep_ref.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(1)).expect("shallow trailing para must exist");
    assert!(
        !shallow_out.objects.iter().any(|o| matches!(o, InlineObject::NoteRef { .. })),
        "tracked-deleted shallow footnote reference must be removed"
    );
    let deep_leaf = cmp_deep_ref.doc.para(StoryRef::Body, &leaf_path).expect("depth-17 leaf paragraph must survive");
    let target_fn_id = deep_leaf
        .objects
        .iter()
        .find_map(|o| match o {
            InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id, .. } => Some(*id),
            _ => None,
        })
        .expect("depth-17 leaf paragraph must retain its footnote NoteRef");
    let kept_fn = cmp_deep_ref.doc.parts.get(&target_fn_id).expect("footnote targeted by the surviving depth-17 reference must not be pruned");
    assert_eq!(kept_fn.kind, wordcraft_doc::PartKind::Footnote);
    assert!(kept_fn.blocks[0].as_para().unwrap().plain_text().contains("Deeply referenced note."));
}

fn text_box_shape(story_id: u32) -> InlineObject {
    InlineObject::Shape {
        kind: wordcraft_doc::para::ShapeKind::TextBox,
        w: 120.0,
        h: 40.0,
        fill: None,
        stroke: None,
        stroke_width: 1.0,
        float: Default::default(),
        story: Some(story_id),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    }
}

/// Builds a document whose body paragraph holds `"Body."` followed by a tracked-deleted text-box
/// anchor; inside the text box sits a live `NoteRef` to a footnote with `note_text`.
fn doc_with_deleted_text_box_holding_footnote(note_text: &str) -> (Document, u32, u32) {
    let mut doc = Document::from_text("Body.");
    let mut fn_para = Paragraph::new();
    let fn_id = doc.add_part(wordcraft_doc::PartKind::Footnote, Vec::new());
    fn_para
        .insert_object(
            0,
            InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id: fn_id, custom: String::new() },
            &CharProps::default(),
        )
        .unwrap();
    let at = fn_para.len();
    fn_para.insert_text(at, &format!(" {note_text}"), &CharProps::default()).unwrap();
    doc.parts.get_mut(&fn_id).unwrap().blocks = vec![para_block(fn_para)];

    let mut tb_para = Paragraph::with_text("Box", CharProps::default());
    let at_tb = tb_para.len();
    tb_para
        .insert_object(
            at_tb,
            InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id: fn_id, custom: String::new() },
            &CharProps::default(),
        )
        .unwrap();
    let tb_id = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(tb_para)]);

    let del_id = doc.revisions.len() as u32;
    doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let body_p = doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let at_body = body_p.len();
    body_p.insert_object(at_body, text_box_shape(tb_id), &CharProps { del: Some(del_id), ..Default::default() }).unwrap();
    (doc, tb_id, fn_id)
}

#[test]
fn compare_prunes_notes_orphaned_by_deleted_text_box_anchors_and_preserves_shared_and_unreferenced_parts() {
    let plain = Document::from_text("Body.");

    // 1. Deleted text-box anchor with internal footnote in the in-memory base.
    let (base_del_tb, _, _) = doc_with_deleted_text_box_holding_footnote("Orphan box note.");
    let (cmp_base, res_base) = compare_docs(&base_del_tb, &plain, "del-tb-fn-base");
    assert_eq!(res_base["changes"], 0, "base deleted box + footnote matches plain revised: {res_base}");
    assert!(
        !cmp_base.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::Footnote),
        "base deleted text-box anchor must not leave orphan footnote in compare output"
    );
    assert!(
        !cmp_base.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox),
        "base deleted text-box part should be pruned once unreachable"
    );

    // 2. Deleted text-box anchor with internal footnote in the revised DOCX.
    let (rev_del_tb, _, _) = doc_with_deleted_text_box_holding_footnote("Orphan box note.");
    let rev_path = save_temp_docx(&rev_del_tb, "del-tb-fn-rev-check");
    let reopened = crate::io::open_path(&rev_path).unwrap();
    let _ = std::fs::remove_file(&rev_path);
    assert!(
        reopened.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::Footnote),
        "DOCX round-trip must preserve the footnote inside the deleted text box"
    );
    let (cmp_rev, res_rev) = compare_docs(&plain, &rev_del_tb, "del-tb-fn-rev");
    assert_eq!(res_rev["changes"], 0, "revised deleted box + footnote matches plain base: {res_rev}");
    assert!(
        !cmp_rev.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::Footnote),
        "revised deleted text-box anchor must not adopt orphan footnote"
    );
    assert!(
        !cmp_rev.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox),
        "revised deleted text-box anchor must not adopt orphan text box"
    );

    // 3. Nested text box inside deleted text box holding a footnote (transitive reachability).
    let mut nested_doc = Document::from_text("Body.");
    let nested_fn =
        nested_doc.add_part(wordcraft_doc::PartKind::Footnote, vec![para_block(Paragraph::with_text("Nested box note.", CharProps::default()))]);
    let mut inner_p = Paragraph::with_text("Inner", CharProps::default());
    let at_inner = inner_p.len();
    inner_p
        .insert_object(
            at_inner,
            InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id: nested_fn, custom: String::new() },
            &CharProps::default(),
        )
        .unwrap();
    let inner_tb = nested_doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(inner_p)]);
    let mut outer_p = Paragraph::with_text("Outer", CharProps::default());
    let at_outer = outer_p.len();
    outer_p.insert_object(at_outer, text_box_shape(inner_tb), &CharProps::default()).unwrap();
    let outer_tb = nested_doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(outer_p)]);
    nested_doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let bp = nested_doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let at_bp = bp.len();
    bp.insert_object(at_bp, text_box_shape(outer_tb), &CharProps { del: Some(0), ..Default::default() }).unwrap();
    let (cmp_nested, res_nested) = compare_docs(&nested_doc, &plain, "del-nested-tb-fn");
    assert_eq!(res_nested["changes"], 0);
    assert!(!cmp_nested.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::Footnote));
    assert!(
        !cmp_nested.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox),
        "both outer and inner deleted text-box parts must be pruned"
    );

    // 4. Shared footnote: referenced inside deleted text box AND by a surviving body NoteRef.
    let clean_shared = session_with_note("Body.", "Shared note.", false).doc;
    let shared_fn_id = clean_shared.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).unwrap();
    let mut shared_doc = clean_shared.clone();
    let mut tb_para = Paragraph::with_text("Box", CharProps::default());
    let at_tb = tb_para.len();
    tb_para
        .insert_object(
            at_tb,
            InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id: shared_fn_id, custom: String::new() },
            &CharProps::default(),
        )
        .unwrap();
    let shared_tb_id = shared_doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(tb_para)]);
    let del_id = shared_doc.revisions.len() as u32;
    shared_doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let bp_shared = shared_doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let at_bp = bp_shared.len();
    bp_shared.insert_object(at_bp, text_box_shape(shared_tb_id), &CharProps { del: Some(del_id), ..Default::default() }).unwrap();
    let (cmp_shared, res_shared) = compare_docs(&shared_doc, &clean_shared, "del-tb-shared-fn");
    assert_eq!(res_shared["changes"], 0, "shared footnote must survive deleted box anchor: {res_shared}");
    assert!(
        !cmp_shared.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox),
        "deleted text-box part must be pruned even when its footnote is shared"
    );
    let body_fn_id = cmp_shared.doc.body[0]
        .as_para()
        .unwrap()
        .objects
        .iter()
        .find_map(|o| match o {
            InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id, .. } => Some(*id),
            _ => None,
        })
        .expect("surviving body NoteRef must remain");
    assert!(
        cmp_shared
            .doc
            .parts
            .get(&body_fn_id)
            .is_some_and(|p| p.kind == wordcraft_doc::PartKind::Footnote && p.blocks[0].as_para().unwrap().plain_text().contains("Shared note.")),
        "genuinely shared footnote must be preserved and targeted by body NoteRef"
    );

    // 5. Unrelated previously unreferenced footnote part is preserved when another deleted text
    //    box's footnote is pruned.
    let (mut unrel_base, _, _) = doc_with_deleted_text_box_holding_footnote("Orphan box note.");
    unrel_base
        .add_part(wordcraft_doc::PartKind::Footnote, vec![para_block(Paragraph::with_text("Unrelated pre-existing note.", CharProps::default()))]);
    let mut unrel_rev = Document::from_text("Body.");
    unrel_rev
        .add_part(wordcraft_doc::PartKind::Footnote, vec![para_block(Paragraph::with_text("Unrelated pre-existing note.", CharProps::default()))]);
    let (cmp_unrel, res_unrel) = compare_docs(&unrel_base, &unrel_rev, "del-tb-unrel-fn");
    assert_eq!(res_unrel["changes"], 0);
    let surviving_notes: Vec<String> = cmp_unrel
        .doc
        .parts
        .values()
        .filter(|p| p.kind == wordcraft_doc::PartKind::Footnote)
        .map(|p| p.blocks[0].as_para().unwrap().plain_text())
        .collect();
    assert_eq!(surviving_notes, vec!["Unrelated pre-existing note."]);
    assert!(
        !cmp_unrel.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox),
        "deleted text-box part must be pruned while unrelated footnote survives"
    );

    // 6. Shared text box: two anchors point to the same box, only one is deleted -> box and note survive.
    let (mut shared_tb_inmem, shared_tb_id, shared_tb_fn_id) = doc_with_deleted_text_box_holding_footnote("Shared box note.");
    shared_tb_inmem
        .para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0))
        .unwrap()
        .insert_object(0, text_box_shape(shared_tb_id), &CharProps::default())
        .unwrap();
    let assert_shared_box_and_note = |doc: &Document, ctx: &str| {
        let anchors: Vec<u32> = doc.body[0].as_para().unwrap().objects.iter().filter_map(InlineObject::text_box).collect();
        assert_eq!(anchors.len(), 1, "{ctx}: exactly one surviving text-box anchor must remain");
        let tb_part = doc.parts.get(&anchors[0]).unwrap_or_else(|| panic!("{ctx}: surviving anchor must resolve to TextBox part"));
        assert_eq!(tb_part.kind, wordcraft_doc::PartKind::TextBox, "{ctx}: anchored part must be a TextBox");
        assert!(doc.plain_text(StoryRef::Part(anchors[0])).contains("Box"), "{ctx}: surviving text box keeps its text");
        let note_id = tb_part
            .blocks
            .iter()
            .filter_map(|b| b.as_para())
            .flat_map(|p| p.objects.iter())
            .find_map(|o| match o {
                InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id, .. } => Some(*id),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{ctx}: surviving text box must keep its Footnote NoteRef"));
        assert!(
            doc.parts.get(&note_id).is_some_and(|p| p.kind == wordcraft_doc::PartKind::Footnote),
            "{ctx}: NoteRef inside surviving text box must resolve to Footnote part"
        );
        assert!(doc.plain_text(StoryRef::Part(note_id)).contains("Shared box note."), "{ctx}: surviving footnote keeps its text");
    };
    let (cmp_inmem_tb, res_inmem_tb) = compare_docs(&shared_tb_inmem, &plain, "shared-tb-inmem");
    assert!(res_inmem_tb["changes"].as_u64().unwrap() >= 1);
    assert!(cmp_inmem_tb.doc.parts.contains_key(&shared_tb_id), "in-memory shared text box part must survive");
    assert!(cmp_inmem_tb.doc.parts.contains_key(&shared_tb_fn_id), "in-memory shared text box footnote must survive");
    assert_shared_box_and_note(&cmp_inmem_tb.doc, "in-memory shared text box");

    let shared_tb = roundtrip_docx(&shared_tb_inmem, "shared-tb-rt");
    let mut accepted_shared_tb = Session::new(shared_tb.clone());
    accepted_shared_tb.run("review.acceptAll", &json!({})).unwrap();
    let (cmp_shared_tb, res_shared_tb) = compare_docs(&shared_tb, &accepted_shared_tb.doc, "shared-tb-anchor");
    assert_eq!(res_shared_tb["changes"], 0, "shared text box must match accepted counterpart: {res_shared_tb}");
    assert_shared_box_and_note(&cmp_shared_tb.doc, "round-tripped shared text box");

    // 7. Unreferenced (unshown) text box holding a NoteRef to a footnote whose body NoteRef was
    //    tracked-deleted: an unshown text box is not a live root (and `prune_text_boxes` drops it),
    //    so neither the unshown box nor an orphaned footnote with no surviving NoteRef may remain
    //    (whether invoked directly or end-to-end through `Session::run`, on base or revised).
    let mut orphan_box_doc = Document::from_text("Body.");
    let retained_fn_id = orphan_box_doc
        .add_part(wordcraft_doc::PartKind::Footnote, vec![para_block(Paragraph::with_text("Retained box note.", CharProps::default()))]);
    let del_ref_rev = orphan_box_doc.revisions.len() as u32;
    orphan_box_doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let bp_orphan = orphan_box_doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let at_orphan = bp_orphan.len();
    bp_orphan
        .insert_object(
            at_orphan,
            InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id: retained_fn_id, custom: String::new() },
            &CharProps { del: Some(del_ref_rev), ..Default::default() },
        )
        .unwrap();
    let mut unref_tb_para = Paragraph::with_text("Orphaned box", CharProps::default());
    let at_unref = unref_tb_para.len();
    unref_tb_para
        .insert_object(
            at_unref,
            InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id: retained_fn_id, custom: String::new() },
            &CharProps::default(),
        )
        .unwrap();
    let unref_tb_id = orphan_box_doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(unref_tb_para)]);

    for (cmp_out, res_out, label) in [
        {
            let (s, r) = compare_docs_direct(&orphan_box_doc, &plain, "orphan-tb-fn-base-direct");
            (s, r, "base direct")
        },
        {
            let (s, r) = compare_docs(&orphan_box_doc, &plain, "orphan-tb-fn-base");
            (s, r, "base Session::run")
        },
        {
            let (s, r) = compare_docs(&plain, &orphan_box_doc, "orphan-tb-fn-rev");
            (s, r, "revised Session::run")
        },
    ] {
        assert_eq!(res_out["changes"], 0, "{label}: {res_out}");
        assert!(
            !cmp_out.doc.parts.contains_key(&unref_tb_id) && !cmp_out.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox),
            "{label}: unshown text box must be pruned"
        );
        assert!(
            !cmp_out.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::Footnote),
            "{label}: footnote referenced only by an unshown text box must not survive orphaned"
        );
    }

    // 8. Positive control: when a live (anchored in a header) text box holds a NoteRef to a
    //    footnote whose body NoteRef was tracked-deleted, both the anchored box and the footnote
    //    survive end-to-end through `Session::run`.
    let mut live_hdr_tb_doc = orphan_box_doc.clone();
    let mut hdr_p = Paragraph::with_text("Header ", CharProps::default());
    let at_hdr = hdr_p.len();
    hdr_p.insert_object(at_hdr, text_box_shape(unref_tb_id), &CharProps::default()).unwrap();
    let hdr_id = live_hdr_tb_doc.add_part(wordcraft_doc::PartKind::Header, vec![para_block(hdr_p)]);
    live_hdr_tb_doc.last_section.headers.default = Some(hdr_id);
    let (cmp_live, res_live) = compare_docs(&live_hdr_tb_doc, &plain, "live-hdr-tb-fn");
    assert_eq!(res_live["changes"], 0, "live header text box keeps footnote: {res_live}");
    assert!(cmp_live.doc.parts.get(&unref_tb_id).is_some_and(|p| p.kind == wordcraft_doc::PartKind::TextBox));
    assert!(
        cmp_live.doc.parts.get(&retained_fn_id).is_some_and(|p| p.kind == wordcraft_doc::PartKind::Footnote),
        "footnote referenced by live header text box must survive"
    );
    assert!(cmp_live.doc.plain_text(StoryRef::Part(retained_fn_id)).contains("Retained box note."));
}

#[test]
fn compare_agrees_with_prune_text_boxes_on_separator_anchored_boxes() {
    let plain = Document::from_text("Body.");

    // 1. Live text box anchored in footnote separator holds the sole surviving NoteRef to a
    //    footnote whose body NoteRef was tracked-deleted: both reachability and `prune_text_boxes`
    //    traverse note separators, so both the box and the footnote survive with no dangling
    //    anchor — both directly and through `Session::run`.
    let mut doc = Document::from_text("Body.");
    let fn_id =
        doc.add_part(wordcraft_doc::PartKind::Footnote, vec![para_block(Paragraph::with_text("Separator-retained footnote.", CharProps::default()))]);
    let mut tb_para = Paragraph::with_text("Sep box ", CharProps::default());
    let at_tb = tb_para.len();
    tb_para
        .insert_object(
            at_tb,
            InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id: fn_id, custom: String::new() },
            &CharProps::default(),
        )
        .unwrap();
    let tb_id = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(tb_para)]);

    let mut sep_para = Paragraph::with_text("---", CharProps::default());
    let at_sep = sep_para.len();
    sep_para.insert_object(at_sep, text_box_shape(tb_id), &CharProps::default()).unwrap();
    doc.footnote_separators.separator = Some(vec![para_block(sep_para)]);

    let del_rev = doc.revisions.len() as u32;
    doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let bp = doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let at_body = bp.len();
    bp.insert_object(
        at_body,
        InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id: fn_id, custom: String::new() },
        &CharProps { del: Some(del_rev), ..Default::default() },
    )
    .unwrap();

    for (cmp, res, label) in [
        {
            let (s, r) = compare_docs_direct(&doc, &plain, "sep-tb-fn-direct");
            (s, r, "direct")
        },
        {
            let (s, r) = compare_docs(&doc, &plain, "sep-tb-fn-session");
            (s, r, "Session::run")
        },
    ] {
        assert_eq!(res["changes"], 0, "{label}: {res}");
        let sep_out = cmp.doc.footnote_separators.separator.as_ref().unwrap()[0].as_para().unwrap();
        let anchored_box = sep_out.objects.iter().find_map(|o| o.text_box()).expect("separator box anchor must stay");
        assert_eq!(anchored_box, tb_id, "{label}: separator anchor must still target surviving box");
        assert!(
            cmp.doc.parts.get(&tb_id).is_some_and(|p| p.kind == wordcraft_doc::PartKind::TextBox),
            "{label}: separator-anchored text box must not be pruned (no dangling anchor)"
        );
        assert!(
            cmp.doc.parts.get(&fn_id).is_some_and(|p| p.kind == wordcraft_doc::PartKind::Footnote),
            "{label}: footnote referenced by live separator text box must survive"
        );
        assert!(cmp.doc.plain_text(StoryRef::Part(fn_id)).contains("Separator-retained footnote."));
    }

    // 2. Control: when the separator's text-box anchor is ALSO tracked-deleted, both the box and
    //    its footnote are pruned with no dangling anchor left in the separator.
    let mut del_sep_doc = doc.clone();
    let mut del_sep_para = Paragraph::with_text("---", CharProps::default());
    let at_del_sep = del_sep_para.len();
    del_sep_para.insert_object(at_del_sep, text_box_shape(tb_id), &CharProps { del: Some(del_rev), ..Default::default() }).unwrap();
    del_sep_doc.footnote_separators.separator = Some(vec![para_block(del_sep_para)]);

    for (cmp, res, label) in [
        {
            let (s, r) = compare_docs_direct(&del_sep_doc, &plain, "sep-tb-del-direct");
            (s, r, "direct")
        },
        {
            let (s, r) = compare_docs(&del_sep_doc, &plain, "sep-tb-del-session");
            (s, r, "Session::run")
        },
    ] {
        assert_eq!(res["changes"], 0, "{label}: {res}");
        let sep_out = cmp.doc.footnote_separators.separator.as_ref().unwrap()[0].as_para().unwrap();
        assert!(sep_out.objects.is_empty(), "{label}: deleted separator box anchor must be removed");
        assert!(!cmp.doc.parts.contains_key(&tb_id), "{label}: deleted separator box must be pruned");
        assert!(!cmp.doc.parts.contains_key(&fn_id), "{label}: footnote orphaned by deleted separator box must be pruned");
    }
}

#[test]
fn compare_pruning_respects_text_box_chain_links() {
    let plain = Document::from_text("Body.");

    let story_box_anchors = |doc: &Document, story: StoryRef| -> Vec<u32> {
        let mut ids = Vec::new();
        for blk in doc.story(story).into_iter().flatten() {
            if let Block::Para(p) = &**blk {
                for o in &p.objects {
                    ids.extend(o.text_boxes());
                }
            }
        }
        ids
    };
    let assert_chain_preserved = |doc: &Document, anchor_story: StoryRef, a_id: u32, b_id: u32, c_id: u32, ctx: &str| {
        let anchored = story_box_anchors(doc, anchor_story);
        assert!(anchored.contains(&a_id), "{ctx}: anchor story {anchor_story:?} must hold a shape targeting box A ({a_id}); found {anchored:?}");
        let body_anchors = story_box_anchors(doc, StoryRef::Body);
        assert!(
            !body_anchors.contains(&b_id) && !body_anchors.contains(&c_id),
            "{ctx}: tracked-deleted body anchors for B ({b_id}) and C ({c_id}) must be removed; found {body_anchors:?}"
        );
        let part_a = doc.parts.get(&a_id).unwrap_or_else(|| panic!("{ctx}: surviving box A must remain"));
        assert_eq!(part_a.kind, wordcraft_doc::PartKind::TextBox);
        assert_eq!(part_a.body.next, Some(b_id), "{ctx}: surviving box A must keep its chain link to B");
        let part_b = doc.parts.get(&b_id).unwrap_or_else(|| panic!("{ctx}: chained box B must survive pruning"));
        assert_eq!(part_b.kind, wordcraft_doc::PartKind::TextBox);
        assert_eq!(part_b.body.next, Some(c_id), "{ctx}: chained box B must keep its transitive link to C");
        assert!(doc.plain_text(StoryRef::Part(b_id)).contains("Box B overflow."), "{ctx}: chained box B content must be preserved");
        let part_c = doc.parts.get(&c_id).unwrap_or_else(|| panic!("{ctx}: transitively chained box C must survive pruning"));
        assert_eq!(part_c.kind, wordcraft_doc::PartKind::TextBox);
        assert!(doc.plain_text(StoryRef::Part(c_id)).contains("Box C tail."), "{ctx}: transitively chained box C content must be preserved");
    };

    // 1a. Surviving body box A chained transitively to B -> C where B's and C's anchors are
    //     tracked-deleted, compared against `plain` so box A stays anchored in the compare output
    //     body (as a compare deletion). Runs end-to-end through Session::run("review.compare", …),
    //     exercising both `prune_deleted_story_parts` and post-command `Document::prune_text_boxes`.
    let mut base_sess = Session::new(Document::from_text("Body."));
    base_sess.run("insert.textBox", &json!({"text": "Box A."})).unwrap();
    let mut chained_base = base_sess.doc;
    let a_id = chained_base.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::TextBox).map(|(&id, _)| id).unwrap();
    let b_id =
        chained_base.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Box B overflow.", CharProps::default()))]);
    let c_id = chained_base.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Box C tail.", CharProps::default()))]);
    chained_base.parts.get_mut(&a_id).unwrap().body.next = Some(b_id);
    chained_base.parts.get_mut(&b_id).unwrap().body.next = Some(c_id);
    let del_rev = chained_base.revisions.len() as u32;
    chained_base.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let bp = chained_base.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let at = bp.len();
    bp.insert_object(at, text_box_shape(b_id), &CharProps { del: Some(del_rev), ..Default::default() }).unwrap();
    let at = bp.len();
    bp.insert_object(at, text_box_shape(c_id), &CharProps { del: Some(del_rev), ..Default::default() }).unwrap();

    let (cmp_body_chain, res_body_chain) = compare_docs(&chained_base, &plain, "tb-chain-survive-body");
    assert!(res_body_chain["changes"].as_u64().unwrap() >= 1, "removing body box A counts as a change: {res_body_chain}");
    assert_chain_preserved(&cmp_body_chain.doc, StoryRef::Body, a_id, b_id, c_id, "body A->B->C via Session::run");

    // 1b. Surviving header box A chained transitively to B -> C while body holds tracked-deleted
    //     anchors for B and C: zero body changes, header keeps A anchored, and both continuation
    //     links and stories survive end-to-end through Session::run("review.compare", …).
    let mut hdr_chained_base = Document::from_text("Body.");
    let ha_id = hdr_chained_base.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Box A.", CharProps::default()))]);
    let hb_id =
        hdr_chained_base.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Box B overflow.", CharProps::default()))]);
    let hc_id =
        hdr_chained_base.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Box C tail.", CharProps::default()))]);
    hdr_chained_base.parts.get_mut(&ha_id).unwrap().body.next = Some(hb_id);
    hdr_chained_base.parts.get_mut(&hb_id).unwrap().body.next = Some(hc_id);
    let mut hdr_para = Paragraph::with_text("Header ", CharProps::default());
    let at_hdr = hdr_para.len();
    hdr_para.insert_object(at_hdr, text_box_shape(ha_id), &CharProps::default()).unwrap();
    let hdr_id = hdr_chained_base.add_part(wordcraft_doc::PartKind::Header, vec![para_block(hdr_para)]);
    hdr_chained_base.last_section.headers.default = Some(hdr_id);
    let del_rev = hdr_chained_base.revisions.len() as u32;
    hdr_chained_base.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let bp = hdr_chained_base.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let at = bp.len();
    bp.insert_object(at, text_box_shape(hb_id), &CharProps { del: Some(del_rev), ..Default::default() }).unwrap();
    let at = bp.len();
    bp.insert_object(at, text_box_shape(hc_id), &CharProps { del: Some(del_rev), ..Default::default() }).unwrap();

    let (cmp_hdr_chain, res_hdr_chain) = compare_docs(&hdr_chained_base, &plain, "tb-chain-survive-header");
    assert_eq!(res_hdr_chain["changes"], 0, "matching body with header box A->B->C reports zero changes: {res_hdr_chain}");
    assert_eq!(cmp_hdr_chain.doc.last_section.headers.default, Some(hdr_id), "header part must remain wired to section");
    assert_chain_preserved(&cmp_hdr_chain.doc, StoryRef::Part(hdr_id), ha_id, hb_id, hc_id, "header A->B->C via Session::run");

    // 2. Control: B chained only from a deleted box A and otherwise unreferenced (no anchor of its
    //    own) must still be pruned along with A both directly and end-to-end through Session::run.
    let mut del_chain_unref = Document::from_text("Body.");
    let del_a =
        del_chain_unref.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Deleted A.", CharProps::default()))]);
    let del_b =
        del_chain_unref.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Orphaned B.", CharProps::default()))]);
    del_chain_unref.parts.get_mut(&del_a).unwrap().body.next = Some(del_b);
    let del_rev = del_chain_unref.revisions.len() as u32;
    del_chain_unref.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let bp = del_chain_unref.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let at = bp.len();
    bp.insert_object(at, text_box_shape(del_a), &CharProps { del: Some(del_rev), ..Default::default() }).unwrap();

    for (cmp_del_unref, res_del_unref, label) in [
        {
            let (s, r) = compare_docs_direct(&del_chain_unref, &plain, "tb-chain-del-unref-direct");
            (s, r, "direct")
        },
        {
            let (s, r) = compare_docs(&del_chain_unref, &plain, "tb-chain-del-unref");
            (s, r, "Session::run")
        },
    ] {
        assert_eq!(res_del_unref["changes"], 0);
        assert!(
            !cmp_del_unref.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox),
            "box chained only from a deleted box must be pruned ({label})"
        );
    }

    // 3. Control: both A and B have tracked-deleted anchors with A -> B -> both prune directly
    //    and end-to-end through Session::run.
    let mut del_chain_both = Document::from_text("Body.");
    let both_a =
        del_chain_both.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Deleted A.", CharProps::default()))]);
    let both_b =
        del_chain_both.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Deleted B.", CharProps::default()))]);
    del_chain_both.parts.get_mut(&both_a).unwrap().body.next = Some(both_b);
    let del_rev = del_chain_both.revisions.len() as u32;
    del_chain_both.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let bp = del_chain_both.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let at = bp.len();
    bp.insert_object(at, text_box_shape(both_a), &CharProps { del: Some(del_rev), ..Default::default() }).unwrap();
    let at = bp.len();
    bp.insert_object(at, text_box_shape(both_b), &CharProps { del: Some(del_rev), ..Default::default() }).unwrap();

    for (cmp_del_both, res_del_both, label) in [
        {
            let (s, r) = compare_docs_direct(&del_chain_both, &plain, "tb-chain-del-both-direct");
            (s, r, "direct")
        },
        {
            let (s, r) = compare_docs(&del_chain_both, &plain, "tb-chain-del-both");
            (s, r, "Session::run")
        },
    ] {
        assert_eq!(res_del_both["changes"], 0);
        assert!(
            !cmp_del_both.doc.parts.values().any(|p| p.kind == wordcraft_doc::PartKind::TextBox),
            "deleted chain with tracked-deleted anchors on both ends must be pruned ({label})"
        );
    }
}

#[test]
fn compare_deletion_prepass_matches_accept_all_for_sections_headers_footers_hyperlinks_and_fields() {
    let mut doc = Document::new();
    let del_rev = doc.revisions.len() as u32;
    doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));

    let mut hdr_para = Paragraph::new();
    hdr_para.insert_text(0, "DropHdr ", &CharProps { del: Some(del_rev), ..Default::default() }).unwrap();
    let at = hdr_para.len();
    hdr_para.insert_text(at, "Link", &CharProps { link: Some("https://example.org/docs".into()), ..Default::default() }).unwrap();
    let hdr_id = doc.add_part(wordcraft_doc::PartKind::Header, vec![para_block(hdr_para)]);

    let mut ftr_para = Paragraph::new();
    ftr_para.insert_object(0, InlineObject::FieldStart { instr: "PAGE".into(), locked: false, dirty: false }, &CharProps::default()).unwrap();
    let at = ftr_para.len();
    ftr_para.insert_text(at, "old ", &CharProps { del: Some(del_rev), ..Default::default() }).unwrap();
    let at = ftr_para.len();
    ftr_para.insert_text(at, "42", &CharProps::default()).unwrap();
    let at = ftr_para.len();
    ftr_para.insert_object(at, InlineObject::FieldEnd, &CharProps::default()).unwrap();
    let at = ftr_para.len();
    ftr_para
        .insert_object(
            at,
            InlineObject::Field { instr: "NUMPAGES".into(), result: "9".into(), locked: false, dirty: false, code: false, form: String::new() },
            &CharProps::default(),
        )
        .unwrap();
    let ftr_id = doc.add_part(wordcraft_doc::PartKind::Footer, vec![para_block(ftr_para)]);

    // Paragraph 0: empty predecessor whose mark is tracked-deleted and carries a section break.
    let mut s0 = wordcraft_doc::section::SectionProps::default();
    s0.headers.default = Some(hdr_id);
    let mut p0 = Paragraph::new();
    p0.insert_text(0, "gone0", &CharProps { del: Some(del_rev), ..Default::default() }).unwrap();
    p0.mark.del = Some(del_rev);
    p0.section = Some(Box::new(s0));

    // Paragraph 1: nonempty predecessor whose mark is tracked-deleted and carries a section break.
    let mut s1 = wordcraft_doc::section::SectionProps::default();
    s1.footers.default = Some(ftr_id);
    let mut p1 = Paragraph::with_text("Keep1 ", CharProps::default());
    let at1 = p1.len();
    p1.insert_text(at1, "drop1", &CharProps { del: Some(del_rev), ..Default::default() }).unwrap();
    p1.mark.del = Some(del_rev);
    p1.section = Some(Box::new(s1));

    // Paragraph 2: trailing paragraph joined into p1.
    let p2 = Paragraph::with_text("Keep2", CharProps::default());

    doc.body = vec![para_block(p0), para_block(p1), para_block(p2)];

    let mut accepted = Session::new(doc.clone());
    accepted.run("review.acceptAll", &json!({})).unwrap();

    let (cmp, res) = compare_docs(&doc, &accepted.doc, "sections-hf-link-field");
    assert_eq!(res["changes"], 0, "normalized body must match engine Accept All: {res}");
    assert_eq!(cmp.doc.plain_text(StoryRef::Body), accepted.doc.plain_text(StoryRef::Body));
    assert_eq!(cmp.doc.last_section, accepted.doc.last_section);

    let cmp_hdr = cmp.doc.parts.get(&hdr_id).unwrap().blocks[0].as_para().unwrap();
    let acc_hdr = accepted.doc.parts.get(&hdr_id).unwrap().blocks[0].as_para().unwrap();
    assert_eq!(cmp_hdr.plain_text(), acc_hdr.plain_text());
    assert_eq!(cmp_hdr.props_of_char(0).link.as_deref(), Some("https://example.org/docs"));

    let cmp_ftr = cmp.doc.parts.get(&ftr_id).unwrap().blocks[0].as_para().unwrap();
    let acc_ftr = accepted.doc.parts.get(&ftr_id).unwrap().blocks[0].as_para().unwrap();
    assert_eq!(cmp_ftr.plain_text(), acc_ftr.plain_text());
    assert_eq!(cmp_ftr.objects, acc_ftr.objects, "rich-field start/end markers and simple field must match Accept All");
}

#[test]
fn compare_compacts_many_alternating_deleted_runs_and_note_separators() {
    let mut doc = session_with_note("", "Kept footnote.", false).doc;
    let kept_fn = doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).unwrap();
    let kept_ref_props = doc.body[0].as_para().unwrap().props_of_char(0).clone();
    let kept_ref_obj = doc.body[0].as_para().unwrap().objects[0].clone();

    let del_rev = doc.revisions.len() as u32;
    doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let dropped_fn =
        doc.add_part(wordcraft_doc::PartKind::Footnote, vec![para_block(Paragraph::with_text("Dropped footnote.", CharProps::default()))]);

    // Paragraph 0: 250 alternating differently-formatted tracked-deleted runs interleaved with
    // surviving runs and note references.
    let mut p0 = Paragraph::new();
    let mut expected_p0 = Paragraph::new();
    for i in 0..250usize {
        let at = p0.len();
        let del_props = CharProps {
            del: Some(del_rev),
            bold: Some(i % 2 == 0),
            italic: Some(i % 3 == 0),
            size: Some(10.0 + (i % 5) as f32),
            ..Default::default()
        };
        p0.insert_text(at, &format!("d{i}"), &del_props).unwrap();
        if i == 100 {
            let at_obj = p0.len();
            p0.insert_object(
                at_obj,
                InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id: dropped_fn, custom: String::new() },
                &del_props,
            )
            .unwrap();
        }
        if i % 50 == 0 {
            let live = format!("k{i} ");
            let at_live = p0.len();
            p0.insert_text(at_live, &live, &CharProps::default()).unwrap();
            let at_exp = expected_p0.len();
            expected_p0.insert_text(at_exp, &live, &CharProps::default()).unwrap();
        }
        if i == 150 {
            let at_obj = p0.len();
            p0.insert_object(at_obj, kept_ref_obj.clone(), &kept_ref_props).unwrap();
            let at_exp = expected_p0.len();
            expected_p0.insert_object(at_exp, kept_ref_obj.clone(), &kept_ref_props).unwrap();
        }
    }

    // Paragraph 1: all runs deleted across distinct formats -> emptying paragraph keeps first run's
    // formatting on `mark` (matching `Paragraph::delete`).
    let mut p1 = Paragraph::new();
    p1.insert_text(0, "goneA", &CharProps { del: Some(del_rev), bold: Some(true), ..Default::default() }).unwrap();
    let at1 = p1.len();
    p1.insert_text(at1, "goneB", &CharProps { del: Some(del_rev), italic: Some(true), ..Default::default() }).unwrap();

    doc.body = vec![para_block(p0), para_block(p1)];

    // Footnote separator with multiple alternating deleted runs and a deleted paragraph mark.
    let mut sep_p = Paragraph::new();
    sep_p.insert_text(0, "del1", &CharProps { del: Some(del_rev), bold: Some(true), ..Default::default() }).unwrap();
    let s_at = sep_p.len();
    sep_p.insert_text(s_at, "del2", &CharProps { del: Some(del_rev), italic: Some(true), ..Default::default() }).unwrap();
    let s_at = sep_p.len();
    sep_p.insert_text(s_at, "---", &CharProps::default()).unwrap();
    sep_p.mark.del = Some(del_rev);
    doc.footnote_separators.separator = Some(vec![para_block(sep_p)]);

    let mut expected_doc = session_with_note("", "Kept footnote.", false).doc;
    let exp_fn = expected_doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).unwrap();
    for o in &mut expected_p0.objects {
        if let InlineObject::NoteRef { id, .. } = o {
            *id = exp_fn;
        }
    }
    let mut exp_p1 = Paragraph::new();
    exp_p1.mark.bold = Some(true);
    expected_doc.body = vec![para_block(expected_p0), para_block(exp_p1)];

    let (cmp, res) = compare_docs(&doc, &expected_doc, "compact-many-runs");
    assert_eq!(res["changes"], 0, "compacted document must match expected: {res}");
    let out_p0 = cmp.doc.body[0].as_para().unwrap();
    assert_eq!(out_p0.plain_text(), "k0 k50 k100 k150 k200 ");
    assert!(out_p0.runs.iter().all(|r| r.props.del.is_none()), "no deleted runs may survive compaction");
    assert_eq!(out_p0.objects.len(), 1, "only the surviving NoteRef remains");
    assert!(
        matches!(out_p0.objects.first(), Some(InlineObject::NoteRef { kind: wordcraft_doc::para::NoteKind::Footnote, id, .. }) if *id == kept_fn),
        "surviving NoteRef must target the kept footnote"
    );
    assert!(cmp.doc.parts.contains_key(&kept_fn), "surviving footnote must stay");
    assert!(!cmp.doc.parts.contains_key(&dropped_fn), "deleted footnote must be pruned");
    assert_eq!(cmp.doc.body[1].as_para().unwrap().mark.bold, Some(true), "emptied paragraph must keep first deleted run's formatting on mark");
    let sep_out = cmp.doc.footnote_separators.separator.as_ref().unwrap()[0].as_para().unwrap();
    assert_eq!(sep_out.plain_text(), "---");
    assert!(sep_out.mark.del.is_none());
}

fn check_char_revs(ctx: &str, mut c: &CharProps, check: &impl Fn(&str, u32)) {
    loop {
        if let Some(id) = c.ins {
            check(&format!("{ctx}.ins"), id);
        }
        if let Some(id) = c.del {
            check(&format!("{ctx}.del"), id);
        }
        let Some(ch) = c.fmt_change.as_deref() else { break };
        check(&format!("{ctx}.fmt_change"), ch.rev);
        c = &ch.old;
    }
}

fn check_para_props_revs(ctx: &str, mut p: &wordcraft_doc::ParaProps, check: &impl Fn(&str, u32)) {
    loop {
        if let Some(ch) = p.num_change.as_deref() {
            check(&format!("{ctx}.num_change"), ch.rev);
        }
        let Some(ch) = p.fmt_change.as_deref() else { break };
        check(&format!("{ctx}.fmt_change"), ch.rev);
        p = &ch.old;
    }
}

fn check_style_sheet_revs(styles: &wordcraft_doc::styles::StyleSheet, check: &impl Fn(&str, u32)) {
    check_char_revs("styles.default_chr", &styles.default_chr, check);
    check_para_props_revs("styles.default_para", &styles.default_para, check);
    for st in &styles.styles {
        check_para_props_revs(&format!("style({}).para", st.id), &st.para, check);
        check_char_revs(&format!("style({}).chr", st.id), &st.chr, check);
        if let Some(ch) = st.para_change.as_deref() {
            check(&format!("style({}).para_change", st.id), ch.rev);
            check_para_props_revs(&format!("style({}).para_change.old", st.id), &ch.old, check);
        }
        if let Some(ch) = st.chr_change.as_deref() {
            check(&format!("style({}).chr_change", st.id), ch.rev);
            check_char_revs(&format!("style({}).chr_change.old", st.id), &ch.old, check);
        }
        if let Some(tbl) = &st.table {
            for (name, c) in [
                ("header_chr", &tbl.header_chr),
                ("band_chr", &tbl.band_chr),
                ("first_col_chr", &tbl.first_col_chr),
                ("total_chr", &tbl.total_chr),
                ("last_col_chr", &tbl.last_col_chr),
                ("col_band_chr", &tbl.col_band_chr),
            ] {
                check_char_revs(&format!("style({}).table.{name}", st.id), c, check);
            }
            for (part, pf) in &tbl.regions {
                check_char_revs(&format!("style({}).table.regions[{part:?}].chr", st.id), &pf.chr, check);
            }
        }
    }
}

fn check_numbering_revs(numbering: &wordcraft_doc::numbering::Numbering, check: &impl Fn(&str, u32)) {
    for (ai, abs) in numbering.abstracts.iter().enumerate() {
        for (li, lvl) in abs.levels.iter().enumerate() {
            check_char_revs(&format!("numbering.abstracts[{ai}].levels[{li}].chr"), &lvl.chr, check);
        }
    }
    for (ni, num) in numbering.nums.iter().enumerate() {
        for (li, (_, lvl)) in num.level_overrides.iter().enumerate() {
            check_char_revs(&format!("numbering.nums[{ni}].level_overrides[{li}].chr"), &lvl.chr, check);
        }
    }
}

/// Asserts that every revision index referenced anywhere in `doc` — body, all parts (text boxes,
/// notes, headers, footers, comments), nested tables to full depth, inline objects (`Ruby`,
/// `ControlStart`, and nested `Group` children), table/row/cell content-control run properties,
/// chained `fmt_change.old` snapshots, note separators, glossary building blocks, last section,
/// style sheet (`default_chr`, `default_para`, style `para`/`chr`/`para_change`/`chr_change` and
/// table-style region `CharProps`), and numbering level `CharProps` — resolves within
/// `doc.revisions`.
///
/// Validates index bounds only (`rev < doc.revisions.len()`); it cannot verify that a valid
/// in-bounds index attributes the revision to a particular expected author (tests verify author
/// attribution directly on surviving revision entries).
fn assert_all_revision_indices_valid(doc: &Document) {
    let limit = doc.revisions.len();
    let check = |ctx: &str, rev: u32| {
        assert!((rev as usize) < limit, "dangling revision index {rev} (revisions.len() == {limit}) at {ctx}");
    };
    let check_section = |ctx: &str, mut s: &wordcraft_doc::SectionProps| {
        while let Some(ch) = s.fmt_change.as_deref() {
            check(&format!("{ctx}.fmt_change"), ch.rev);
            s = &ch.old;
        }
    };
    let check_table_props = |ctx: &str, mut t: &wordcraft_doc::props::TableProps| {
        while let Some(ch) = t.fmt_change.as_deref() {
            check(&format!("{ctx}.fmt_change"), ch.rev);
            t = &ch.old;
        }
    };
    let check_row_props = |ctx: &str, mut r: &wordcraft_doc::props::RowProps| loop {
        if let Some(ex) = r.exceptions.as_deref() {
            check_table_props(&format!("{ctx}.exceptions"), ex);
        }
        let Some(ch) = r.fmt_change.as_deref() else { break };
        check(&format!("{ctx}.fmt_change"), ch.rev);
        r = &ch.old;
    };
    let check_cell_props = |ctx: &str, mut c: &wordcraft_doc::props::CellProps| {
        while let Some(ch) = c.fmt_change.as_deref() {
            check(&format!("{ctx}.fmt_change"), ch.rev);
            c = &ch.old;
        }
    };
    let check_controls = |ctx: &str, wrap: &wordcraft_doc::ControlWrap| {
        for (ci, ctrl) in wrap.open.iter().enumerate() {
            if let Some(rp) = &ctrl.run_props {
                check_char_revs(&format!("{ctx}.controls[{ci}].run_props"), rp, &check);
            }
        }
    };
    let check_object = |ctx: &str, root: &InlineObject| {
        let mut stack = vec![root];
        while let Some(obj) = stack.pop() {
            match obj {
                InlineObject::Ruby { props, .. } => check_char_revs(&format!("{ctx}.ruby"), props, &check),
                InlineObject::ControlStart { control } => {
                    if let Some(rp) = &control.run_props {
                        check_char_revs(&format!("{ctx}.control.run_props"), rp, &check);
                    }
                }
                InlineObject::Group { children, .. } => {
                    for child in children {
                        stack.push(&child.obj);
                    }
                }
                _ => {}
            }
        }
    };
    let check_blocks = |label: &str, blocks: &[Arc<Block>]| {
        let mut stack: Vec<&Block> = blocks.iter().map(|b| &**b).collect();
        while let Some(blk) = stack.pop() {
            match blk {
                Block::Para(p) => {
                    for (ri, r) in p.runs.iter().enumerate() {
                        check_char_revs(&format!("{label} run[{ri}]"), &r.props, &check);
                    }
                    check_char_revs(&format!("{label} mark"), &p.mark, &check);
                    check_para_props_revs(&format!("{label} props"), &p.props, &check);
                    if let Some(sec) = p.section.as_deref() {
                        check_section(&format!("{label} section"), sec);
                    }
                    for (oi, obj) in p.objects.iter().enumerate() {
                        check_object(&format!("{label} obj[{oi}]"), obj);
                    }
                }
                Block::Table(t) => {
                    check_table_props(&format!("{label} table"), &t.props);
                    check_controls(&format!("{label} table"), &t.controls);
                    for (ri, row) in t.rows.iter().enumerate() {
                        check_row_props(&format!("{label} row[{ri}]"), &row.props);
                        check_controls(&format!("{label} row[{ri}]"), &row.controls);
                        for (ci, cell) in row.cells.iter().enumerate() {
                            check_cell_props(&format!("{label} cell[{ri},{ci}]"), &cell.props);
                            check_controls(&format!("{label} cell[{ri},{ci}]"), &cell.controls);
                            stack.extend(cell.blocks.iter().map(|b| &**b));
                        }
                    }
                }
            }
        }
    };

    check_blocks("body", &doc.body);
    for (&id, part) in &doc.parts {
        check_blocks(&format!("part({id},{:?})", part.kind), &part.blocks);
    }
    for (name, sep) in [("footnote_sep", &doc.footnote_separators), ("endnote_sep", &doc.endnote_separators)] {
        for blocks in [&sep.separator, &sep.continuation_separator, &sep.continuation_notice].into_iter().flatten() {
            check_blocks(name, blocks);
        }
    }
    for bb in &doc.glossary {
        check_blocks(&format!("glossary({})", bb.name), &bb.blocks);
    }
    check_section("last_section", &doc.last_section);
    check_style_sheet_revs(&doc.styles, &check);
    check_numbering_revs(&doc.numbering, &check);
}

/// Builds a paragraph containing `discard` deleted by Author D, followed by bold `keep` inserted
/// by Author I and bearing a foreign Format record (by Author F) whose old formatting was `old`.
fn para_with_foreign_del_ins_and_fmt(doc: &mut Document, discard: &str, keep: &str, old: CharProps) -> Paragraph {
    let del_id = doc.revisions.len() as u32;
    doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Author D", "2026-10-15T09:30:00Z"));
    let ins_id = doc.revisions.len() as u32;
    doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Insert, "Author I", "2026-10-16T10:00:00Z"));
    let fmt_id = doc.revisions.len() as u32;
    doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Format, "Author F", "2026-10-17T11:00:00Z"));
    let mut p = Paragraph::new();
    p.insert_text(0, discard, &CharProps { del: Some(del_id), ..Default::default() }).unwrap();
    let at = p.len();
    p.insert_text(
        at,
        keep,
        &CharProps { ins: Some(ins_id), bold: Some(true), fmt_change: wordcraft_doc::props::PropChange::boxed(fmt_id, old), ..Default::default() },
    )
    .unwrap();
    p
}

#[test]
fn compare_equal_paragraph_strips_foreign_formatting_and_preserves_base_record() {
    // 1. Base has bold "keep" with no revisions; revised DOCX has deleted "discard"
    //    then inserted bold "keep" carrying foreign run + mark + paragraph Format records whose
    //    old formatting was plain/left-aligned.
    let mut base = Document::new();
    let mut base_p = Paragraph::new();
    base_p.insert_text(0, "keep", &CharProps { bold: Some(true), ..Default::default() }).unwrap();
    base_p.props.align = Some(wordcraft_doc::props::Align::Center);
    base.body[0] = para_block(base_p);

    let mut rev = Document::new();
    let mut rev_p = para_with_foreign_del_ins_and_fmt(&mut rev, "discard", "keep", CharProps::default());
    let fmt_id = (rev.revisions.len() - 1) as u32;
    rev_p.mark.fmt_change = wordcraft_doc::props::PropChange::boxed(fmt_id, CharProps { italic: Some(true), ..Default::default() });
    rev_p.props.align = Some(wordcraft_doc::props::Align::Center);
    rev_p.props.fmt_change = wordcraft_doc::props::PropChange::boxed(fmt_id, wordcraft_doc::props::ParaProps::default());
    rev_p.props.num_change = Some(Box::new(wordcraft_doc::props::NumChange { rev: fmt_id, original: "1.".into() }));
    rev.body[0] = para_block(rev_p);

    // Verify the foreign formatting and numbering records survive a DOCX round trip.
    let rev_rt = roundtrip_docx(&rev, "equal-foreign-fmt-rt");
    let rt_p = rev_rt.body[0].as_para().unwrap();
    assert!(rt_p.runs.iter().any(|r| r.props.fmt_change.is_some()), "revised DOCX must retain foreign run fmt_change");
    assert!(rt_p.props.fmt_change.is_some(), "revised DOCX must retain foreign para fmt_change");
    assert!(rt_p.props.num_change.is_some(), "revised DOCX must retain foreign numbering change");

    let (cmp, res) = compare_docs(&base, &rev, "equal-foreign-fmt");
    assert_eq!(res["changes"], 0, "identical resolved text and formatting must report 0 changes: {res}");
    assert_all_revision_indices_valid(&cmp.doc);
    let out_p = cmp.doc.body[0].as_para().unwrap();
    assert_eq!(out_p.plain_text(), "keep");
    assert!(out_p.runs.iter().all(|r| r.props.ins.is_none() && r.props.del.is_none() && r.props.fmt_change.is_none()));
    assert!(out_p.mark.fmt_change.is_none());
    assert!(out_p.props.fmt_change.is_none());
    assert!(out_p.props.num_change.is_none(), "foreign numbering change must not reach the result");

    let mut acc = Session::new(cmp.doc.clone());
    acc.run("review.acceptAll", &json!({})).unwrap();
    let acc_p = acc.doc.body[0].as_para().unwrap();
    assert_eq!(acc_p.plain_text(), "keep");
    assert_eq!(acc_p.props_of_char(0).bold, Some(true), "Accept All keeps bold");
    assert_eq!(acc_p.props.align, Some(wordcraft_doc::props::Align::Center), "Accept All keeps alignment");

    let mut rej = Session::new(cmp.doc.clone());
    rej.run("review.rejectAll", &json!({})).unwrap();
    let rej_p = rej.doc.body[0].as_para().unwrap();
    assert_eq!(rej_p.plain_text(), "keep");
    assert_eq!(rej_p.props_of_char(0).bold, Some(true), "Reject All must keep unchanged bold formatting");
    assert_eq!(rej_p.mark.italic, None, "Reject All must not apply foreign mark fmt_change");
    assert_eq!(rej_p.props.align, Some(wordcraft_doc::props::Align::Center), "Reject All must keep unchanged alignment");

    // 2. Base carries a valid destination-side formatting record ("Prior Author", old=plain) while
    //    revised carries a foreign Format record (old=italic): Compare keeps base's record with
    //    its destination index and reports 0 new changes.
    let mut base_with_fmt = Document::new();
    base_with_fmt.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Format, "Prior Author", "2026-10-10T08:00:00Z"));
    let mut bp = Paragraph::new();
    bp.insert_text(
        0,
        "keep",
        &CharProps { bold: Some(true), fmt_change: wordcraft_doc::props::PropChange::boxed(0, CharProps::default()), ..Default::default() },
    )
    .unwrap();
    bp.props.align = Some(wordcraft_doc::props::Align::Center);
    base_with_fmt.body[0] = para_block(bp);

    let mut rev_italic_old = Document::new();
    let mut rp = para_with_foreign_del_ins_and_fmt(&mut rev_italic_old, "discard", "keep", CharProps { italic: Some(true), ..Default::default() });
    rp.props.align = Some(wordcraft_doc::props::Align::Center);
    rev_italic_old.body[0] = para_block(rp);

    let (cmp_base_fmt, res_base_fmt) = compare_docs(&base_with_fmt, &rev_italic_old, "equal-keep-base-fmt");
    assert_eq!(res_base_fmt["changes"], 0, "preserving matching base record does not count as a new compare change: {res_base_fmt}");
    assert_all_revision_indices_valid(&cmp_base_fmt.doc);
    let kept_ch = cmp_base_fmt.doc.body[0].as_para().unwrap().props_of_char(0).fmt_change.as_ref().expect("base fmt_change preserved");
    assert_eq!(kept_ch.rev, 0);
    assert_eq!(cmp_base_fmt.doc.revisions[kept_ch.rev as usize].author, "Prior Author");
    assert_eq!(kept_ch.old.italic, None, "foreign old=italic must not survive");
    let mut rej_base_fmt = Session::new(cmp_base_fmt.doc.clone());
    rej_base_fmt.run("review.rejectAll", &json!({})).unwrap();
    let rej_bf_props = rej_base_fmt.doc.body[0].as_para().unwrap().props_of_char(0);
    assert_eq!(rej_bf_props.bold, None, "Reject All reverts base bold formatting");
    assert_eq!(rej_bf_props.italic, None, "Reject All must not apply foreign italic");

    // 3. Equal-paragraph path when formatting comparison is skipped (`formatting: false` and
    //    `caseChanges: false` with different case): foreign fmt_change must still be stripped.
    let rev_path = save_temp_docx(&rev, "equal-foreign-fmt-opts");
    for params in [
        json!({"path": rev_path.to_string_lossy(), "author": "Compare Study", "formatting": false, "showIn": "new"}),
        json!({"path": rev_path.to_string_lossy(), "author": "Compare Study", "caseChanges": false, "showIn": "new"}),
    ] {
        let mut base_case = base.clone();
        if params.get("caseChanges") == Some(&json!(false)) {
            let mut p = Paragraph::new();
            p.insert_text(0, "KEEP", &CharProps { bold: Some(true), ..Default::default() }).unwrap();
            p.props.align = Some(wordcraft_doc::props::Align::Center);
            base_case.body[0] = para_block(p);
        }
        let mut s = Session::new(base_case);
        let r = s.run("review.compare", &params).unwrap();
        assert_eq!(r["changes"], 0);
        assert_all_revision_indices_valid(&s.doc);
        let mut rej_s = Session::new(s.doc.clone());
        rej_s.run("review.rejectAll", &json!({})).unwrap();
        assert_eq!(rej_s.doc.body[0].as_para().unwrap().props_of_char(0).bold, Some(true));
    }
    let _ = std::fs::remove_file(&rev_path);
}

#[test]
fn compare_matched_table_strips_foreign_formatting_revisions() {
    let build_table = |p: Paragraph, shading: wordcraft_doc::props::Rgb| {
        let mut cell = wordcraft_doc::table::Cell::empty();
        cell.props.shading = Some(shading);
        cell.blocks = vec![para_block(p)];
        let mut row = wordcraft_doc::table::Row { cells: vec![cell], ..Default::default() };
        row.props.cant_split = true;
        let mut tbl = wordcraft_doc::table::Table { grid: vec![200.0], rows: vec![row], ..Default::default() };
        tbl.props.align = Some(wordcraft_doc::props::Align::Center);
        tbl
    };
    let shade = wordcraft_doc::props::Rgb(0xEE, 0xFF, 0xDD);

    let mut base = Document::new();
    let base_tbl = build_table(Paragraph::with_text("keep", CharProps { bold: Some(true), ..Default::default() }), shade);
    base.body = vec![Arc::new(Block::Table(base_tbl)), para_block(Paragraph::new())];

    let mut rev = Document::new();
    let rev_p = para_with_foreign_del_ins_and_fmt(&mut rev, "discard", "keep", CharProps::default());
    let fmt_id = (rev.revisions.len() - 1) as u32;
    let mut rev_tbl = build_table(rev_p, shade);
    rev_tbl.props.fmt_change = wordcraft_doc::props::PropChange::boxed(fmt_id, wordcraft_doc::props::TableProps::default());
    rev_tbl.rows[0].props.fmt_change = wordcraft_doc::props::PropChange::boxed(fmt_id, wordcraft_doc::props::RowProps::default());
    rev_tbl.rows[0].cells[0].props.fmt_change = wordcraft_doc::props::PropChange::boxed(fmt_id, wordcraft_doc::props::CellProps::default());
    rev.body = vec![Arc::new(Block::Table(rev_tbl)), para_block(Paragraph::new())];

    let rev_rt = roundtrip_docx(&rev, "matched-tbl-fmt-rt");
    let rt_tbl = rev_rt.body[0].as_table().unwrap();
    assert!(rt_tbl.rows[0].cells[0].blocks[0].as_para().unwrap().runs.iter().any(|r| r.props.fmt_change.is_some()));

    let (cmp, res) = compare_docs(&base, &rev, "matched-tbl-foreign-fmt");
    assert_eq!(res["changes"], 0, "matched table with identical resolved content reports 0 changes: {res}");
    assert_all_revision_indices_valid(&cmp.doc);

    for (label, cmd) in [("Accept All", "review.acceptAll"), ("Reject All", "review.rejectAll")] {
        let mut s = Session::new(cmp.doc.clone());
        s.run(cmd, &json!({})).unwrap();
        let t = s.doc.body[0].as_table().unwrap();
        let p = t.rows[0].cells[0].blocks[0].as_para().unwrap();
        assert_eq!(p.plain_text(), "keep", "{label}: cell text");
        assert_eq!(p.props_of_char(0).bold, Some(true), "{label}: cell bold preserved");
        assert_eq!(t.props.align, Some(wordcraft_doc::props::Align::Center), "{label}: table align preserved");
        assert!(t.rows[0].props.cant_split, "{label}: row cant_split preserved");
        assert_eq!(t.rows[0].cells[0].props.shading, Some(shade), "{label}: cell shading preserved");
    }
}

#[test]
fn compare_diff_table_unchanged_cell_strips_foreign_formatting_and_preserves_base_record() {
    let solid_png = |rgba: [u8; 4]| {
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba(rgba));
        wordcraft_geom::picture::encode_format(&image::DynamicImage::ImageRgba8(img), image::ImageFormat::Png).unwrap()
    };
    let red_png = solid_png([220, 20, 20, 255]);
    let blue_png = solid_png([20, 40, 220, 255]);
    let shade = wordcraft_doc::props::Rgb(0xDD, 0xEE, 0xFF);

    let make_doc = |png: Vec<u8>, cell1_para: Paragraph, cell1_fmt_change: Option<u32>, extra_revs: Vec<wordcraft_doc::Revision>| {
        let mut d = Document::new();
        d.revisions = extra_revs;
        let k = d.add_media(png, "png");
        let mut p0 = Paragraph::new();
        p0.insert_object(
            0,
            InlineObject::Image {
                media: k,
                w: 32.0,
                h: 32.0,
                alt: "img".into(),
                float: Default::default(),
                crop: [0.0; 4],
                fx: Default::default(),
                ole: None,
            },
            &CharProps::default(),
        )
        .unwrap();
        let mut c0 = wordcraft_doc::table::Cell::empty();
        c0.blocks = vec![para_block(p0)];
        let mut c1 = wordcraft_doc::table::Cell::empty();
        c1.props.shading = Some(shade);
        if let Some(rev_id) = cell1_fmt_change {
            c1.props.fmt_change = wordcraft_doc::props::PropChange::boxed(rev_id, wordcraft_doc::props::CellProps::default());
        }
        c1.blocks = vec![para_block(cell1_para)];
        let tbl = wordcraft_doc::table::Table {
            grid: vec![150.0, 150.0],
            rows: vec![wordcraft_doc::table::Row { cells: vec![c0, c1], ..Default::default() }],
            ..Default::default()
        };
        d.body = vec![Arc::new(Block::Table(tbl)), para_block(Paragraph::new())];
        d
    };

    // 1. Cell 0 replaces image (entering `diff_table`); Cell 1 has unchanged bold "keep" with
    //    foreign run + cell formatting revisions on the revised side.
    let base = make_doc(red_png.clone(), Paragraph::with_text("keep", CharProps { bold: Some(true), ..Default::default() }), None, Vec::new());
    let mut rev_seed = Document::new();
    let rev_c1_p = para_with_foreign_del_ins_and_fmt(&mut rev_seed, "discard", "keep", CharProps::default());
    let fmt_id = (rev_seed.revisions.len() - 1) as u32;
    let rev = make_doc(blue_png.clone(), rev_c1_p, Some(fmt_id), rev_seed.revisions);

    let (cmp, res) = compare_docs(&base, &rev, "diff-table-unchanged-cell");
    assert!(res["changes"].as_u64().unwrap() >= 1, "cell 0 media change is tracked");
    assert_all_revision_indices_valid(&cmp.doc);

    for (label, cmd, expected_png) in [("Accept All", "review.acceptAll", &blue_png), ("Reject All", "review.rejectAll", &red_png)] {
        let mut s = Session::new(cmp.doc.clone());
        s.run(cmd, &json!({})).unwrap();
        let t = s.doc.body[0].as_table().unwrap();
        let p0 = t.rows[0].cells[0].blocks[0].as_para().unwrap();
        let InlineObject::Image { media, .. } = &p0.objects[0] else { panic!("expected image") };
        assert_eq!(s.doc.media.get(media).map(|b| &**b), Some(expected_png), "{label}: cell 0 image");
        let c1 = &t.rows[0].cells[1];
        let p1 = c1.blocks[0].as_para().unwrap();
        assert_eq!(p1.plain_text(), "keep", "{label}: cell 1 text");
        assert_eq!(p1.props_of_char(0).bold, Some(true), "{label}: cell 1 bold preserved");
        assert_eq!(c1.props.shading, Some(shade), "{label}: cell 1 shading preserved");
    }

    // 2. Base cell 1 has a valid base-side "Prior Author" fmt_change (old=plain) while revised
    //    cell 1 has a foreign fmt_change (old=italic): destination base record survives cleanly.
    let base_with_fmt = make_doc(
        red_png,
        Paragraph::with_text(
            "keep",
            CharProps { bold: Some(true), fmt_change: wordcraft_doc::props::PropChange::boxed(0, CharProps::default()), ..Default::default() },
        ),
        None,
        vec![wordcraft_doc::Revision::new(RevisionKind::Format, "Prior Author", "2026-10-10T08:00:00Z")],
    );
    let mut rev_seed2 = Document::new();
    let rev_c1_p2 = para_with_foreign_del_ins_and_fmt(&mut rev_seed2, "discard", "keep", CharProps { italic: Some(true), ..Default::default() });
    let rev2 = make_doc(blue_png, rev_c1_p2, None, rev_seed2.revisions);

    let (cmp2, _) = compare_docs(&base_with_fmt, &rev2, "diff-table-base-fmt");
    assert_all_revision_indices_valid(&cmp2.doc);
    let c1_p = cmp2.doc.body[0].as_table().unwrap().rows[0].cells[1].blocks[0].as_para().unwrap();
    let ch = c1_p.props_of_char(0).fmt_change.as_ref().expect("base cell 1 fmt_change preserved");
    assert_eq!(cmp2.doc.revisions[ch.rev as usize].author, "Prior Author");
    assert_eq!(ch.old.italic, None);
}

#[test]
fn compare_table_fallback_preserves_base_pending_insertions() {
    let solid_png = |rgba: [u8; 4]| {
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba(rgba));
        wordcraft_geom::picture::encode_format(&image::DynamicImage::ImageRgba8(img), image::ImageFormat::Png).unwrap()
    };
    let red_png = solid_png([220, 20, 20, 255]);
    let blue_png = solid_png([20, 40, 220, 255]);

    let make_fallback_table = |png: Vec<u8>, grid: Vec<f32>, span: u32, ins_extra: bool| {
        let mut d = Document::new();
        let k = d.add_media(png, "png");
        let ins_rev = if ins_extra {
            d.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Insert, "Prior Author", "2026-10-15T09:30:00Z"));
            Some(0u32)
        } else {
            None
        };
        let mut p = Paragraph::new();
        p.insert_object(
            0,
            InlineObject::Image {
                media: k,
                w: 32.0,
                h: 32.0,
                alt: "img".into(),
                float: Default::default(),
                crop: [0.0; 4],
                fx: Default::default(),
                ole: None,
            },
            &CharProps::default(),
        )
        .unwrap();
        let at = p.len();
        p.insert_text(at, "keep ", &CharProps::default()).unwrap();
        let at = p.len();
        p.insert_text(at, "extra", &CharProps { ins: ins_rev, ..Default::default() }).unwrap();
        let mut cell = wordcraft_doc::table::Cell::empty();
        cell.props.span = span;
        cell.blocks = vec![para_block(p)];
        let tbl = wordcraft_doc::table::Table {
            grid,
            rows: vec![wordcraft_doc::table::Row { cells: vec![cell], ..Default::default() }],
            ..Default::default()
        };
        d.body = vec![Arc::new(Block::Table(tbl)), para_block(Paragraph::new())];
        d
    };

    // Same cell text, different media, incompatible grid -> enters table fallback and retains
    // base table `a`, which must keep base's own pending insertion by "Prior Author".
    let base = make_fallback_table(red_png, vec![200.0], 1, true);
    let rev = make_fallback_table(blue_png, vec![100.0, 100.0], 2, false);

    let (cmp, res) = compare_docs(&base, &rev, "table-fallback-base-ins");
    let not_honoured = res.get("notHonoured").and_then(Value::as_array).expect("notHonoured array");
    assert!(not_honoured.iter().any(|v| v.as_str() == Some("tables")), "expected tables fallback in notHonoured: {res}");
    assert_all_revision_indices_valid(&cmp.doc);

    let cell_p = cmp.doc.body[0].as_table().unwrap().rows[0].cells[0].blocks[0].as_para().unwrap();
    let extra_off = cell_p.text.find("extra").expect("extra text in fallback cell");
    assert_eq!(cell_p.props_of_char(extra_off).ins, Some(0), "table fallback must preserve base pending insertion index");
    assert_eq!(cmp.doc.revisions[0].author, "Prior Author");

    let mut acc = Session::new(cmp.doc.clone());
    acc.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(acc.doc.body[0].as_table().unwrap().rows[0].cells[0].blocks[0].as_para().unwrap().plain_text(), "keep extra");

    let mut rej = Session::new(cmp.doc.clone());
    rej.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(rej.doc.body[0].as_table().unwrap().rows[0].cells[0].blocks[0].as_para().unwrap().plain_text(), "keep ");
}

#[test]
fn compare_adopted_text_box_strips_foreign_formatting_revisions() {
    let mut tb_base = Session::new(Document::from_text("Main."));
    tb_base.run("insert.textBox", &json!({"text": "placeholder"})).unwrap();
    let base_tb_id = tb_base.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::TextBox).map(|(&id, _)| id).unwrap();
    let mut base_tb_p = Paragraph::with_text("keep", CharProps { bold: Some(true), ..Default::default() });
    base_tb_p.props.align = Some(wordcraft_doc::props::Align::Center);
    tb_base.doc.parts.get_mut(&base_tb_id).unwrap().blocks = vec![para_block(base_tb_p)];

    let mut tb_rev = Session::new(Document::from_text("Main."));
    tb_rev.run("insert.textBox", &json!({"text": "placeholder"})).unwrap();
    let rev_tb_id = tb_rev.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::TextBox).map(|(&id, _)| id).unwrap();
    let mut rev_tb_p = para_with_foreign_del_ins_and_fmt(&mut tb_rev.doc, "discard", "keep", CharProps::default());
    let fmt_id = (tb_rev.doc.revisions.len() - 1) as u32;
    rev_tb_p.props.align = Some(wordcraft_doc::props::Align::Center);
    rev_tb_p.props.fmt_change = wordcraft_doc::props::PropChange::boxed(fmt_id, wordcraft_doc::props::ParaProps::default());
    tb_rev.doc.parts.get_mut(&rev_tb_id).unwrap().blocks = vec![para_block(rev_tb_p)];

    // Verify foreign formatting records in the text box survive DOCX round trip.
    let rev_rt = roundtrip_docx(&tb_rev.doc, "tb-foreign-fmt-rt");
    let rt_tb_id = rev_rt.body[0].as_para().unwrap().objects.iter().find_map(InlineObject::text_box).unwrap();
    let rt_tb_p = rev_rt.parts[&rt_tb_id].blocks[0].as_para().unwrap();
    assert!(rt_tb_p.runs.iter().any(|r| r.props.fmt_change.is_some()), "revised DOCX text box must retain foreign run fmt_change");

    let (cmp, res) = compare_docs(&tb_base.doc, &tb_rev.doc, "tb-foreign-fmt");
    assert_eq!(res["changes"], 0, "equal text box must report 0 changes: {res}");
    assert_all_revision_indices_valid(&cmp.doc);

    let active_tb_id = cmp.doc.body[0].as_para().unwrap().objects.iter().find_map(InlineObject::text_box).unwrap();
    let active_p = cmp.doc.parts[&active_tb_id].blocks[0].as_para().unwrap();
    assert!(active_p.runs.iter().all(|r| r.props.ins.is_none() && r.props.del.is_none() && r.props.fmt_change.is_none()));
    assert!(active_p.props.fmt_change.is_none());

    for (label, cmd) in [("Accept All", "review.acceptAll"), ("Reject All", "review.rejectAll")] {
        let mut s = Session::new(cmp.doc.clone());
        s.run(cmd, &json!({})).unwrap();
        let p = s.doc.parts[&active_tb_id].blocks[0].as_para().unwrap();
        assert_eq!(p.plain_text(), "keep", "{label}: text box text");
        assert_eq!(p.props_of_char(0).bold, Some(true), "{label}: text box bold preserved");
        assert_eq!(p.props.align, Some(wordcraft_doc::props::Align::Center), "{label}: text box alignment preserved");
    }
}

#[test]
fn compare_whole_block_insertion_strips_foreign_formatting_revisions() {
    let base = Document::from_text("Keep");

    let mut rev = Document::from_text("Keep");
    let mut added_p = para_with_foreign_del_ins_and_fmt(&mut rev, "discard", "Added", CharProps::default());
    let fmt_id = (rev.revisions.len() - 1) as u32;
    added_p.props.align = Some(wordcraft_doc::props::Align::Center);
    added_p.props.fmt_change = wordcraft_doc::props::PropChange::boxed(fmt_id, wordcraft_doc::props::ParaProps::default());

    let cell_p = para_with_foreign_del_ins_and_fmt(&mut rev, "drop", "Cell", CharProps::default());
    let cell_fmt_id = (rev.revisions.len() - 1) as u32;
    let mut cell = wordcraft_doc::table::Cell::empty();
    cell.props.shading = Some(wordcraft_doc::props::Rgb(0xEE, 0xEE, 0xFF));
    cell.props.fmt_change = wordcraft_doc::props::PropChange::boxed(cell_fmt_id, wordcraft_doc::props::CellProps::default());
    cell.blocks = vec![para_block(cell_p)];
    let added_tbl = wordcraft_doc::table::Table {
        grid: vec![200.0],
        rows: vec![wordcraft_doc::table::Row { cells: vec![cell], ..Default::default() }],
        ..Default::default()
    };
    rev.body.push(para_block(added_p));
    rev.body.push(Arc::new(Block::Table(added_tbl)));

    let rev_rt = roundtrip_docx(&rev, "whole-ins-fmt-rt");
    assert!(rev_rt.body[1].as_para().unwrap().runs.iter().any(|r| r.props.fmt_change.is_some()));

    let (cmp, res) = compare_docs(&base, &rev, "whole-ins-foreign-fmt");
    assert!(res["changes"].as_u64().unwrap() >= 2);
    assert_all_revision_indices_valid(&cmp.doc);

    let ins_p = cmp.doc.body[1].as_para().unwrap();
    assert!(ins_p.runs.iter().all(|r| r.props.ins.is_some() && r.props.del.is_none() && r.props.fmt_change.is_none()));
    assert!(ins_p.props.fmt_change.is_none());
    let ins_tbl = cmp.doc.body[2].as_table().unwrap();
    assert!(ins_tbl.rows[0].cells[0].props.fmt_change.is_none());
    let ins_cell_p = ins_tbl.rows[0].cells[0].blocks[0].as_para().unwrap();
    assert!(ins_cell_p.runs.iter().all(|r| r.props.ins.is_some() && r.props.del.is_none() && r.props.fmt_change.is_none()));

    let mut acc = Session::new(cmp.doc.clone());
    acc.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(acc.doc.body[0].as_para().unwrap().plain_text(), "Keep");
    assert_eq!(acc.doc.body[1].as_para().unwrap().plain_text(), "Added");
    assert_eq!(acc.doc.body[1].as_para().unwrap().props_of_char(0).bold, Some(true));
    assert_eq!(acc.doc.body[2].as_table().unwrap().rows[0].cells[0].blocks[0].as_para().unwrap().props_of_char(0).bold, Some(true));

    let mut rej = Session::new(cmp.doc.clone());
    rej.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(rej.doc.plain_text(StoryRef::Body).trim(), "Keep");
}

#[test]
fn compare_matched_table_self_compare_preserves_base_run_format_revision() {
    // Minimal self-compare: 1x1 table cell holds bold "leaf" with a single base Format record at
    // destination index 0 authored by "Prior" (old formatting plain). Same DOCX supplied as both
    // inputs must report 0 changes, preserve the record with destination index 0 and author
    // "Prior", restore plain on Reject All, and keep bold on Accept All.
    let leaf_path = wordcraft_doc::Path(vec![0, 0, 0, 0]);
    let mut single = Document::new();
    single.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Format, "Prior", "2026-10-10T08:00:00Z"));
    let mut cell_p = Paragraph::new();
    cell_p
        .insert_text(
            0,
            "leaf",
            &CharProps { bold: Some(true), fmt_change: wordcraft_doc::props::PropChange::boxed(0, CharProps::default()), ..Default::default() },
        )
        .unwrap();
    let mut cell = wordcraft_doc::table::Cell::empty();
    cell.blocks = vec![para_block(cell_p)];
    let tbl = wordcraft_doc::table::Table {
        grid: vec![200.0],
        rows: vec![wordcraft_doc::table::Row { cells: vec![cell], ..Default::default() }],
        ..Default::default()
    };
    single.body = vec![Arc::new(Block::Table(tbl)), para_block(Paragraph::new())];

    let single_path = save_temp_docx(&single, "self-tbl-run");
    let single_reopened = crate::io::open_path(&single_path).unwrap();
    let reopened_ch = single_reopened.para(StoryRef::Body, &leaf_path).unwrap().props_of_char(0).fmt_change.as_ref().unwrap();
    assert_eq!(reopened_ch.rev, 0);
    assert_eq!(single_reopened.revisions[0].author, "Prior");

    let mut cmp_single = Session::new(single_reopened);
    let res_single =
        cmp_single.run("review.compare", &json!({"path": single_path.to_string_lossy(), "author": "Compare Study", "showIn": "new"})).unwrap();
    let _ = std::fs::remove_file(&single_path);

    assert_eq!(res_single["changes"], 0, "self-comparing a table must report 0 changes: {res_single}");
    assert_all_revision_indices_valid(&cmp_single.doc);
    let out_leaf = cmp_single.doc.para(StoryRef::Body, &leaf_path).expect("leaf cell para at explicit path");
    assert_eq!(out_leaf.plain_text(), "leaf");
    assert_eq!(out_leaf.props_of_char(0).bold, Some(true));
    let out_ch = out_leaf.props_of_char(0).fmt_change.as_ref().expect("base run fmt_change preserved on self-compare");
    assert_eq!(out_ch.rev, 0, "destination revision index must stay 0");
    assert_eq!(cmp_single.doc.revisions[out_ch.rev as usize].author, "Prior");
    assert_eq!(out_ch.old.bold, None, "old formatting must stay plain");

    let mut rej_single = Session::new(cmp_single.doc.clone());
    rej_single.run("review.rejectAll", &json!({})).unwrap();
    let rej_leaf = rej_single.doc.para(StoryRef::Body, &leaf_path).unwrap();
    assert_eq!(rej_leaf.plain_text(), "leaf");
    assert_eq!(rej_leaf.props_of_char(0).bold, None, "Reject All must restore plain formatting");
    assert!(rej_leaf.props_of_char(0).fmt_change.is_none());

    let mut acc_single = Session::new(cmp_single.doc.clone());
    acc_single.run("review.acceptAll", &json!({})).unwrap();
    let acc_leaf = acc_single.doc.para(StoryRef::Body, &leaf_path).unwrap();
    assert_eq!(acc_leaf.plain_text(), "leaf");
    assert_eq!(acc_leaf.props_of_char(0).bold, Some(true), "Accept All must keep bold formatting");
    assert!(acc_leaf.props_of_char(0).fmt_change.is_none());
}

#[test]
fn compare_matched_table_self_compare_preserves_all_six_format_levels() {
    // All six formatting levels (table, row, cell, paragraph, paragraph-mark, run) on a
    // self-compared table preserve their destination indices and revert/keep cleanly.
    let leaf_path = wordcraft_doc::Path(vec![0, 0, 0, 0]);
    let shade = wordcraft_doc::props::Rgb(0xEE, 0xFF, 0xDD);
    let mut full = Document::new();
    full.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Format, "Prior", "2026-10-10T08:00:00Z"));
    let mut full_p = Paragraph::new();
    full_p
        .insert_text(
            0,
            "leaf",
            &CharProps { bold: Some(true), fmt_change: wordcraft_doc::props::PropChange::boxed(0, CharProps::default()), ..Default::default() },
        )
        .unwrap();
    full_p.mark.italic = Some(true);
    full_p.mark.fmt_change = wordcraft_doc::props::PropChange::boxed(0, CharProps::default());
    full_p.props.align = Some(wordcraft_doc::props::Align::Center);
    full_p.props.fmt_change = wordcraft_doc::props::PropChange::boxed(0, wordcraft_doc::props::ParaProps::default());

    let mut full_cell = wordcraft_doc::table::Cell::empty();
    full_cell.props.shading = Some(shade);
    full_cell.props.fmt_change = wordcraft_doc::props::PropChange::boxed(0, wordcraft_doc::props::CellProps::default());
    full_cell.blocks = vec![para_block(full_p)];

    let mut full_row = wordcraft_doc::table::Row { cells: vec![full_cell], ..Default::default() };
    full_row.props.cant_split = true;
    full_row.props.fmt_change = wordcraft_doc::props::PropChange::boxed(0, wordcraft_doc::props::RowProps::default());

    let mut full_tbl = wordcraft_doc::table::Table { grid: vec![200.0], rows: vec![full_row], ..Default::default() };
    full_tbl.props.align = Some(wordcraft_doc::props::Align::Center);
    full_tbl.props.fmt_change = wordcraft_doc::props::PropChange::boxed(0, wordcraft_doc::props::TableProps::default());
    full.body = vec![Arc::new(Block::Table(full_tbl)), para_block(Paragraph::new())];

    let full_path = save_temp_docx(&full, "self-tbl-all-levels");
    let full_reopened = crate::io::open_path(&full_path).unwrap();
    let rt_tbl = full_reopened.body[0].as_table().unwrap();
    let rt_para = full_reopened.para(StoryRef::Body, &leaf_path).unwrap();
    let want_tbl_rev = rt_tbl.props.fmt_change.as_ref().expect("DOCX keeps tblPrChange").rev;
    let want_row_rev = rt_tbl.rows[0].props.fmt_change.as_ref().expect("DOCX keeps trPrChange").rev;
    let want_cell_rev = rt_tbl.rows[0].cells[0].props.fmt_change.as_ref().expect("DOCX keeps tcPrChange").rev;
    let want_para_rev = rt_para.props.fmt_change.as_ref().expect("DOCX keeps pPrChange").rev;
    let want_mark_rev = rt_para.mark.fmt_change.as_ref().expect("DOCX keeps mark rPrChange").rev;
    let want_run_rev = rt_para.props_of_char(0).fmt_change.as_ref().expect("DOCX keeps run rPrChange").rev;

    let mut cmp_full = Session::new(full_reopened);
    let res_full = cmp_full.run("review.compare", &json!({"path": full_path.to_string_lossy(), "author": "Compare Study", "showIn": "new"})).unwrap();
    let _ = std::fs::remove_file(&full_path);

    assert_eq!(res_full["changes"], 0, "all-level table self-compare must report 0 changes: {res_full}");
    assert_all_revision_indices_valid(&cmp_full.doc);

    let out_tbl = cmp_full.doc.body[0].as_table().unwrap();
    let out_p = cmp_full.doc.para(StoryRef::Body, &leaf_path).unwrap();
    for (label, got_rev, want_rev) in [
        ("table", out_tbl.props.fmt_change.as_ref().expect("table fmt_change").rev, want_tbl_rev),
        ("row", out_tbl.rows[0].props.fmt_change.as_ref().expect("row fmt_change").rev, want_row_rev),
        ("cell", out_tbl.rows[0].cells[0].props.fmt_change.as_ref().expect("cell fmt_change").rev, want_cell_rev),
        ("para", out_p.props.fmt_change.as_ref().expect("para fmt_change").rev, want_para_rev),
        ("mark", out_p.mark.fmt_change.as_ref().expect("mark fmt_change").rev, want_mark_rev),
        ("run", out_p.props_of_char(0).fmt_change.as_ref().expect("run fmt_change").rev, want_run_rev),
    ] {
        assert_eq!(got_rev, want_rev, "{label}: destination revision index must be preserved");
        assert_eq!(cmp_full.doc.revisions[got_rev as usize].author, "Prior", "{label}: author must stay Prior");
    }
    assert_eq!(out_tbl.props.fmt_change.as_ref().unwrap().old.align, None);
    assert!(!out_tbl.rows[0].props.fmt_change.as_ref().unwrap().old.cant_split);
    assert_eq!(out_tbl.rows[0].cells[0].props.fmt_change.as_ref().unwrap().old.shading, None);
    assert_eq!(out_p.props.fmt_change.as_ref().unwrap().old.align, None);
    assert_eq!(out_p.mark.fmt_change.as_ref().unwrap().old.italic, None);
    assert_eq!(out_p.props_of_char(0).fmt_change.as_ref().unwrap().old.bold, None);

    let mut rej_full = Session::new(cmp_full.doc.clone());
    rej_full.run("review.rejectAll", &json!({})).unwrap();
    let rej_t = rej_full.doc.body[0].as_table().unwrap();
    let rej_p = rej_full.doc.para(StoryRef::Body, &leaf_path).unwrap();
    assert_eq!(rej_t.props.align, None, "Reject All restores table align");
    assert!(!rej_t.rows[0].props.cant_split, "Reject All restores row cant_split");
    assert_eq!(rej_t.rows[0].cells[0].props.shading, None, "Reject All restores cell shading");
    assert_eq!(rej_p.props.align, None, "Reject All restores paragraph align");
    assert_eq!(rej_p.mark.italic, None, "Reject All restores mark italic");
    assert_eq!(rej_p.props_of_char(0).bold, None, "Reject All restores plain run");

    let mut acc_full = Session::new(cmp_full.doc.clone());
    acc_full.run("review.acceptAll", &json!({})).unwrap();
    let acc_t = acc_full.doc.body[0].as_table().unwrap();
    let acc_p = acc_full.doc.para(StoryRef::Body, &leaf_path).unwrap();
    assert_eq!(acc_t.props.align, Some(wordcraft_doc::props::Align::Center), "Accept All keeps table align");
    assert!(acc_t.rows[0].props.cant_split, "Accept All keeps row cant_split");
    assert_eq!(acc_t.rows[0].cells[0].props.shading, Some(shade), "Accept All keeps cell shading");
    assert_eq!(acc_p.props.align, Some(wordcraft_doc::props::Align::Center), "Accept All keeps paragraph align");
    assert_eq!(acc_p.mark.italic, Some(true), "Accept All keeps mark italic");
    assert_eq!(acc_p.props_of_char(0).bold, Some(true), "Accept All keeps bold run");
}

#[test]
fn compare_matched_nested_table_preserves_matching_base_format_revisions() {
    let shade = wordcraft_doc::props::Rgb(0xDD, 0xEE, 0xFF);
    let leaf_path = wordcraft_doc::Path(vec![0, 0, 0, 0, 0, 0, 0]);

    let build_nested = |leaf_p: Paragraph, with_container_fmt: Option<u32>| {
        let mut inner_cell = wordcraft_doc::table::Cell::empty();
        inner_cell.props.shading = Some(shade);
        if let Some(rev_id) = with_container_fmt {
            inner_cell.props.fmt_change = wordcraft_doc::props::PropChange::boxed(rev_id, wordcraft_doc::props::CellProps::default());
        }
        inner_cell.blocks = vec![para_block(leaf_p)];

        let mut inner_tbl = wordcraft_doc::table::Table {
            grid: vec![160.0],
            rows: vec![wordcraft_doc::table::Row { cells: vec![inner_cell], ..Default::default() }],
            ..Default::default()
        };
        inner_tbl.props.align = Some(wordcraft_doc::props::Align::Center);
        if let Some(rev_id) = with_container_fmt {
            inner_tbl.props.fmt_change = wordcraft_doc::props::PropChange::boxed(rev_id, wordcraft_doc::props::TableProps::default());
        }

        let mut outer_cell = wordcraft_doc::table::Cell::empty();
        outer_cell.blocks = vec![Arc::new(Block::Table(inner_tbl)), para_block(Paragraph::new())];
        let mut outer_row = wordcraft_doc::table::Row { cells: vec![outer_cell], ..Default::default() };
        outer_row.props.cant_split = true;
        if let Some(rev_id) = with_container_fmt {
            outer_row.props.fmt_change = wordcraft_doc::props::PropChange::boxed(rev_id, wordcraft_doc::props::RowProps::default());
        }
        wordcraft_doc::table::Table { grid: vec![200.0], rows: vec![outer_row], ..Default::default() }
    };

    // 1. Two-level nested table self-compare with outer row, inner table, inner cell, and leaf
    //    run Format records authored by "Prior".
    let mut base = Document::new();
    base.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Format, "Prior", "2026-10-10T08:00:00Z"));
    let mut base_leaf = Paragraph::new();
    base_leaf
        .insert_text(
            0,
            "leaf",
            &CharProps { bold: Some(true), fmt_change: wordcraft_doc::props::PropChange::boxed(0, CharProps::default()), ..Default::default() },
        )
        .unwrap();
    base.body = vec![Arc::new(Block::Table(build_nested(base_leaf, Some(0)))), para_block(Paragraph::new())];

    let base_path = save_temp_docx(&base, "nested-self-tbl");
    let base_reopened = crate::io::open_path(&base_path).unwrap();
    let rt_outer = base_reopened.body[0].as_table().unwrap();
    let rt_inner = rt_outer.rows[0].cells[0].blocks[0].as_table().unwrap();
    let want_outer_row_rev = rt_outer.rows[0].props.fmt_change.as_ref().expect("outer row trPrChange").rev;
    let want_inner_tbl_rev = rt_inner.props.fmt_change.as_ref().expect("inner table tblPrChange").rev;
    let want_inner_cell_rev = rt_inner.rows[0].cells[0].props.fmt_change.as_ref().expect("inner cell tcPrChange").rev;
    let want_leaf_run_rev =
        base_reopened.para(StoryRef::Body, &leaf_path).unwrap().props_of_char(0).fmt_change.as_ref().expect("leaf run rPrChange").rev;

    let mut cmp_self = Session::new(base_reopened.clone());
    let res_self = cmp_self.run("review.compare", &json!({"path": base_path.to_string_lossy(), "author": "Compare Study", "showIn": "new"})).unwrap();
    let _ = std::fs::remove_file(&base_path);

    assert_eq!(res_self["changes"], 0, "nested table self-compare must report 0 changes: {res_self}");
    assert_all_revision_indices_valid(&cmp_self.doc);
    let out_outer = cmp_self.doc.body[0].as_table().unwrap();
    let out_inner = out_outer.rows[0].cells[0].blocks[0].as_table().unwrap();
    let out_leaf = cmp_self.doc.para(StoryRef::Body, &leaf_path).expect("nested leaf at explicit path");
    for (label, got_rev, want_rev) in [
        ("outer row", out_outer.rows[0].props.fmt_change.as_ref().expect("outer row fmt_change").rev, want_outer_row_rev),
        ("inner table", out_inner.props.fmt_change.as_ref().expect("inner table fmt_change").rev, want_inner_tbl_rev),
        ("inner cell", out_inner.rows[0].cells[0].props.fmt_change.as_ref().expect("inner cell fmt_change").rev, want_inner_cell_rev),
        ("leaf run", out_leaf.props_of_char(0).fmt_change.as_ref().expect("leaf run fmt_change").rev, want_leaf_run_rev),
    ] {
        assert_eq!(got_rev, want_rev, "{label}: destination index preserved");
        assert_eq!(cmp_self.doc.revisions[got_rev as usize].author, "Prior", "{label}: author Prior");
    }

    let mut rej_self = Session::new(cmp_self.doc.clone());
    rej_self.run("review.rejectAll", &json!({})).unwrap();
    let rej_outer = rej_self.doc.body[0].as_table().unwrap();
    let rej_inner = rej_outer.rows[0].cells[0].blocks[0].as_table().unwrap();
    let rej_leaf = rej_self.doc.para(StoryRef::Body, &leaf_path).unwrap();
    assert!(!rej_outer.rows[0].props.cant_split, "Reject All restores outer row cant_split");
    assert_eq!(rej_inner.props.align, None, "Reject All restores inner table align");
    assert_eq!(rej_inner.rows[0].cells[0].props.shading, None, "Reject All restores inner cell shading");
    assert_eq!(rej_leaf.props_of_char(0).bold, None, "Reject All restores nested leaf to plain");

    let mut acc_self = Session::new(cmp_self.doc.clone());
    acc_self.run("review.acceptAll", &json!({})).unwrap();
    let acc_outer = acc_self.doc.body[0].as_table().unwrap();
    let acc_inner = acc_outer.rows[0].cells[0].blocks[0].as_table().unwrap();
    let acc_leaf = acc_self.doc.para(StoryRef::Body, &leaf_path).unwrap();
    assert!(acc_outer.rows[0].props.cant_split, "Accept All keeps outer row cant_split");
    assert_eq!(acc_inner.props.align, Some(wordcraft_doc::props::Align::Center), "Accept All keeps inner table align");
    assert_eq!(acc_inner.rows[0].cells[0].props.shading, Some(shade), "Accept All keeps inner cell shading");
    assert_eq!(acc_leaf.props_of_char(0).bold, Some(true), "Accept All keeps nested leaf bold");

    // 2. Base has "Prior" Format record (old=plain) while revised has foreign Format record
    //    (old=italic) + adjacent deletion on identical visible bold "leaf": destination "Prior"
    //    record wins and foreign old=italic is discarded.
    let mut rev_foreign = Document::new();
    let rev_leaf = para_with_foreign_del_ins_and_fmt(&mut rev_foreign, "discard", "leaf", CharProps { italic: Some(true), ..Default::default() });
    let foreign_fmt_id = (rev_foreign.revisions.len() - 1) as u32;
    rev_foreign.body = vec![Arc::new(Block::Table(build_nested(rev_leaf, Some(foreign_fmt_id)))), para_block(Paragraph::new())];

    let (cmp_foreign, res_foreign) = compare_docs(&base_reopened, &rev_foreign, "nested-base-vs-foreign");
    assert_eq!(res_foreign["changes"], 0);
    assert_all_revision_indices_valid(&cmp_foreign.doc);
    let kept_leaf = cmp_foreign.doc.para(StoryRef::Body, &leaf_path).unwrap();
    let kept_ch = kept_leaf.props_of_char(0).fmt_change.as_ref().expect("base Prior fmt_change preserved over foreign");
    assert_eq!(kept_ch.rev, want_leaf_run_rev);
    assert_eq!(cmp_foreign.doc.revisions[kept_ch.rev as usize].author, "Prior");
    assert_eq!(kept_ch.old.italic, None, "foreign old=italic must not leak");

    let mut rej_foreign = Session::new(cmp_foreign.doc.clone());
    rej_foreign.run("review.rejectAll", &json!({})).unwrap();
    let rej_f_leaf = rej_foreign.doc.para(StoryRef::Body, &leaf_path).unwrap();
    assert_eq!(rej_f_leaf.props_of_char(0).bold, None);
    assert_eq!(rej_f_leaf.props_of_char(0).italic, None, "Reject All restores base plain, not foreign italic");

    // 3. Visible formatting differs (revised leaf is italic instead of bold): Compare does not
    //    currently track formatting-only differences inside media-identical matched tables
    //    (pre-existing gap, so `changes == 0`), and base's stale `fmt_change` must NOT be copied
    //    onto mismatched visible properties.
    let mut rev_changed = Document::new();
    let italic_leaf = Paragraph::with_text("leaf", CharProps { italic: Some(true), ..Default::default() });
    rev_changed.body = vec![Arc::new(Block::Table(build_nested(italic_leaf, None))), para_block(Paragraph::new())];

    let (cmp_changed, res_changed) = compare_docs(&base_reopened, &rev_changed, "nested-visible-mismatch");
    assert_eq!(res_changed["changes"], 0);
    assert_all_revision_indices_valid(&cmp_changed.doc);
    let mismatched_leaf = cmp_changed.doc.para(StoryRef::Body, &leaf_path).unwrap();
    assert_eq!(mismatched_leaf.props_of_char(0).italic, Some(true));
    assert!(mismatched_leaf.props_of_char(0).fmt_change.is_none(), "stale base fmt_change must not attach to changed visible formatting");
    let mut rej_changed = Session::new(cmp_changed.doc.clone());
    rej_changed.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(rej_changed.doc.para(StoryRef::Body, &leaf_path).unwrap().props_of_char(0).italic, Some(true));
}

#[test]
fn compare_matched_table_widened_cell_does_not_inherit_base_format_revision() {
    let shade = wordcraft_doc::props::Rgb(0xDD, 0xEE, 0xFF);
    let leaf_path = wordcraft_doc::Path(vec![0, 0, 0, 0]);

    // 1. Base 1-column table vs revised 2-column grid of the same total width with one cell
    //    spanning both columns (gridSpan=2), identical shading and text, no media. The base cell
    //    (and its table/row/run) carries a Format record whose old properties lack shading/bold.
    //    The widened cell must NOT inherit any Format record, and Reject All must keep its shading.
    let mut base = Document::new();
    base.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Format, "Prior", "2026-10-10T08:00:00Z"));
    let mut base_p = Paragraph::new();
    base_p
        .insert_text(
            0,
            "leaf",
            &CharProps { bold: Some(true), fmt_change: wordcraft_doc::props::PropChange::boxed(0, CharProps::default()), ..Default::default() },
        )
        .unwrap();
    let mut base_cell = wordcraft_doc::table::Cell::empty();
    base_cell.props.width = Some(200.0);
    base_cell.props.shading = Some(shade);
    base_cell.props.fmt_change =
        wordcraft_doc::props::PropChange::boxed(0, wordcraft_doc::props::CellProps { width: Some(200.0), ..Default::default() });
    base_cell.blocks = vec![para_block(base_p)];
    let mut base_row = wordcraft_doc::table::Row { cells: vec![base_cell], ..Default::default() };
    base_row.props.cant_split = true;
    base_row.props.fmt_change = wordcraft_doc::props::PropChange::boxed(0, wordcraft_doc::props::RowProps::default());
    let mut base_tbl = wordcraft_doc::table::Table { grid: vec![200.0], rows: vec![base_row], ..Default::default() };
    base_tbl.props.align = Some(wordcraft_doc::props::Align::Center);
    base_tbl.props.fmt_change = wordcraft_doc::props::PropChange::boxed(0, wordcraft_doc::props::TableProps::default());
    base.body = vec![Arc::new(Block::Table(base_tbl)), para_block(Paragraph::new())];

    let mut rev = Document::new();
    let rev_p = Paragraph::with_text("leaf", CharProps { bold: Some(true), ..Default::default() });
    let mut rev_cell = wordcraft_doc::table::Cell::empty();
    rev_cell.props.span = 2;
    rev_cell.props.width = Some(200.0);
    rev_cell.props.shading = Some(shade);
    rev_cell.blocks = vec![para_block(rev_p)];
    let mut rev_row = wordcraft_doc::table::Row { cells: vec![rev_cell], ..Default::default() };
    rev_row.props.cant_split = true;
    let mut rev_tbl = wordcraft_doc::table::Table { grid: vec![100.0, 100.0], rows: vec![rev_row], ..Default::default() };
    rev_tbl.props.align = Some(wordcraft_doc::props::Align::Center);
    rev.body = vec![Arc::new(Block::Table(rev_tbl)), para_block(Paragraph::new())];

    let base_rt = roundtrip_docx(&base, "widened-base-rt");
    assert_eq!(base_rt.body[0].as_table().unwrap().rows[0].cells[0].props.fmt_change.as_ref().unwrap().rev, 0);
    let rev_rt = roundtrip_docx(&rev, "widened-rev-rt");
    assert_eq!(rev_rt.body[0].as_table().unwrap().grid.len(), 2);
    assert_eq!(rev_rt.body[0].as_table().unwrap().rows[0].cells[0].span(), 2);

    let (cmp, res) = compare_docs(&base_rt, &rev, "widened-cell-span");
    assert_eq!(res["changes"], 0, "widened-cell compare must report 0 changes: {res}");
    assert!(res.get("notHonoured").and_then(Value::as_array).is_none_or(Vec::is_empty), "notHonoured must stay empty: {res}");
    assert_all_revision_indices_valid(&cmp.doc);

    let out_tbl = cmp.doc.body[0].as_table().unwrap();
    let out_cell = &out_tbl.rows[0].cells[0];
    let out_leaf = cmp.doc.para(StoryRef::Body, &leaf_path).unwrap();
    assert_eq!(out_tbl.grid.len(), 2);
    assert_eq!(out_cell.span(), 2);
    assert_eq!(out_cell.props.shading, Some(shade));
    assert!(out_tbl.props.fmt_change.is_none(), "re-gridded table must not inherit base tblPrChange");
    assert!(out_tbl.rows[0].props.fmt_change.is_none(), "re-gridded row must not inherit base trPrChange");
    assert!(out_cell.props.fmt_change.is_none(), "widened cell must carry no inherited Format record");
    assert!(out_leaf.props_of_char(0).fmt_change.is_none(), "widened cell content must not inherit run Format record");

    let mut rej = Session::new(cmp.doc.clone());
    rej.run("review.rejectAll", &json!({})).unwrap();
    let rej_cell = &rej.doc.body[0].as_table().unwrap().rows[0].cells[0];
    assert_eq!(rej_cell.props.shading, Some(shade), "Reject All must preserve revised cell shading");
    assert_eq!(rej.doc.para(StoryRef::Body, &leaf_path).unwrap().props_of_char(0).bold, Some(true));

    // 2. Identical 4-column grid on both sides, but cell spans shift from [2, 1, 1] to [1, 1, 2]:
    //    cell 0 and cell 2 change span, and cell 1 keeps span=1 while shifting from grid col 2 to
    //    grid col 1. None of the three cells may inherit base cell or run Format records.
    let make_cell = |span: u32, text: &str, with_fmt: bool| {
        let mut p = Paragraph::new();
        let cp = CharProps {
            bold: Some(true),
            fmt_change: with_fmt.then(|| wordcraft_doc::props::PropChange::boxed(0, CharProps::default()).unwrap()),
            ..Default::default()
        };
        p.insert_text(0, text, &cp).unwrap();
        let mut c = wordcraft_doc::table::Cell::empty();
        c.props.span = span;
        c.props.shading = Some(shade);
        if with_fmt {
            c.props.fmt_change = wordcraft_doc::props::PropChange::boxed(0, wordcraft_doc::props::CellProps::default());
        }
        c.blocks = vec![para_block(p)];
        c
    };
    let mut base_shift = Document::new();
    base_shift.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Format, "Prior", "2026-10-10T08:00:00Z"));
    base_shift.body = vec![
        Arc::new(Block::Table(wordcraft_doc::table::Table {
            grid: vec![60.0, 60.0, 60.0, 60.0],
            rows: vec![wordcraft_doc::table::Row {
                cells: vec![make_cell(2, "a", true), make_cell(1, "b", true), make_cell(1, "c", true)],
                ..Default::default()
            }],
            ..Default::default()
        })),
        para_block(Paragraph::new()),
    ];
    let mut rev_shift = Document::new();
    rev_shift.body = vec![
        Arc::new(Block::Table(wordcraft_doc::table::Table {
            grid: vec![60.0, 60.0, 60.0, 60.0],
            rows: vec![wordcraft_doc::table::Row {
                cells: vec![make_cell(1, "a", false), make_cell(1, "b", false), make_cell(2, "c", false)],
                ..Default::default()
            }],
            ..Default::default()
        })),
        para_block(Paragraph::new()),
    ];
    let base_shift_rt = roundtrip_docx(&base_shift, "shift-base-rt");
    let (cmp_shift, res_shift) = compare_docs(&base_shift_rt, &rev_shift, "shift-cell-span");
    assert_eq!(res_shift["changes"], 0);
    assert_all_revision_indices_valid(&cmp_shift.doc);
    let out_cells = &cmp_shift.doc.body[0].as_table().unwrap().rows[0].cells;
    for (idx, cell) in out_cells.iter().enumerate() {
        assert!(cell.props.fmt_change.is_none(), "cell {idx} must not inherit cell fmt_change across span/column shift");
        assert!(
            cell.blocks[0].as_para().unwrap().props_of_char(0).fmt_change.is_none(),
            "cell {idx} must not inherit run fmt_change across span/column shift"
        );
    }
    let mut rej_shift = Session::new(cmp_shift.doc.clone());
    rej_shift.run("review.rejectAll", &json!({})).unwrap();
    for (idx, cell) in rej_shift.doc.body[0].as_table().unwrap().rows[0].cells.iter().enumerate() {
        assert_eq!(cell.props.shading, Some(shade), "Reject All keeps shading on shifted cell {idx}");
    }
}

#[test]
fn compare_matched_table_vmerge_mismatch_does_not_inherit_base_format_revision() {
    let shade = wordcraft_doc::props::Rgb(0xEE, 0xDD, 0xFF);
    let leaf_path = wordcraft_doc::Path(vec![0, 0, 0, 0]);

    // 1. Same 1-column grid, 2 rows, identical shading and text: base has unmerged cells
    //    (VMerge::None / None) with a cell + run Format record on row 0; revised merges them
    //    vertically (VMerge::Restart / Continue).
    let make_vmerge_table = |vmerges: &[wordcraft_doc::props::VMerge], with_fmt: bool| {
        let rows = vmerges
            .iter()
            .enumerate()
            .map(|(r, &vm)| {
                let mut cell = wordcraft_doc::table::Cell::empty();
                cell.props.width = Some(200.0);
                cell.props.vmerge = vm;
                if r == 0 {
                    cell.props.shading = Some(shade);
                    if with_fmt {
                        cell.props.fmt_change =
                            wordcraft_doc::props::PropChange::boxed(0, wordcraft_doc::props::CellProps { width: Some(200.0), ..Default::default() });
                    }
                    let mut p = Paragraph::new();
                    let cp = CharProps {
                        bold: Some(true),
                        fmt_change: with_fmt.then(|| wordcraft_doc::props::PropChange::boxed(0, CharProps::default()).unwrap()),
                        ..Default::default()
                    };
                    p.insert_text(0, "leaf", &cp).unwrap();
                    cell.blocks = vec![para_block(p)];
                }
                wordcraft_doc::table::Row { cells: vec![cell], ..Default::default() }
            })
            .collect();
        wordcraft_doc::table::Table { grid: vec![200.0], rows, ..Default::default() }
    };

    let mut base = Document::new();
    base.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Format, "Prior", "2026-10-10T08:00:00Z"));
    base.body = vec![
        Arc::new(Block::Table(make_vmerge_table(&[wordcraft_doc::props::VMerge::None, wordcraft_doc::props::VMerge::None], true))),
        para_block(Paragraph::new()),
    ];
    let mut rev = Document::new();
    rev.body = vec![
        Arc::new(Block::Table(make_vmerge_table(&[wordcraft_doc::props::VMerge::Restart, wordcraft_doc::props::VMerge::Continue], false))),
        para_block(Paragraph::new()),
    ];

    let base_rt = roundtrip_docx(&base, "vmerge-base-rt");
    let rev_rt = roundtrip_docx(&rev, "vmerge-rev-rt");
    assert_eq!(rev_rt.body[0].as_table().unwrap().rows[0].cells[0].props.vmerge, wordcraft_doc::props::VMerge::Restart);
    assert_eq!(rev_rt.body[0].as_table().unwrap().rows[1].cells[0].props.vmerge, wordcraft_doc::props::VMerge::Continue);

    let (cmp, res) = compare_docs(&base_rt, &rev, "vmerge-none-vs-restart");
    assert_eq!(res["changes"], 0);
    assert_all_revision_indices_valid(&cmp.doc);
    let out_cell = &cmp.doc.body[0].as_table().unwrap().rows[0].cells[0];
    assert_eq!(out_cell.props.vmerge, wordcraft_doc::props::VMerge::Restart);
    assert!(out_cell.props.fmt_change.is_none(), "vertically merged cell must not inherit base cell fmt_change");
    assert!(
        cmp.doc.para(StoryRef::Body, &leaf_path).unwrap().props_of_char(0).fmt_change.is_none(),
        "vertically merged cell must not inherit base run fmt_change"
    );

    let mut rej = Session::new(cmp.doc.clone());
    rej.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(rej.doc.body[0].as_table().unwrap().rows[0].cells[0].props.shading, Some(shade));
    assert_eq!(rej.doc.para(StoryRef::Body, &leaf_path).unwrap().props_of_char(0).bold, Some(true));

    // 2. Vertical merge extent grows from 2 rows (Restart/Continue/None) to 3 rows
    //    (Restart/Continue/Continue): row 0 is VMerge::Restart on both sides, yet spans more rows.
    let mut base_ext = Document::new();
    base_ext.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Format, "Prior", "2026-10-10T08:00:00Z"));
    base_ext.body = vec![
        Arc::new(Block::Table(make_vmerge_table(
            &[wordcraft_doc::props::VMerge::Restart, wordcraft_doc::props::VMerge::Continue, wordcraft_doc::props::VMerge::None],
            true,
        ))),
        para_block(Paragraph::new()),
    ];
    let mut rev_ext = Document::new();
    rev_ext.body = vec![
        Arc::new(Block::Table(make_vmerge_table(
            &[wordcraft_doc::props::VMerge::Restart, wordcraft_doc::props::VMerge::Continue, wordcraft_doc::props::VMerge::Continue],
            false,
        ))),
        para_block(Paragraph::new()),
    ];
    let base_ext_rt = roundtrip_docx(&base_ext, "vmerge-ext-base-rt");
    let (cmp_ext, res_ext) = compare_docs(&base_ext_rt, &rev_ext, "vmerge-extent-growth");
    assert_eq!(res_ext["changes"], 0);
    assert_all_revision_indices_valid(&cmp_ext.doc);
    let out_ext_cell = &cmp_ext.doc.body[0].as_table().unwrap().rows[0].cells[0];
    assert!(out_ext_cell.props.fmt_change.is_none(), "extended vertical merge must not inherit base cell fmt_change");
    assert!(cmp_ext.doc.para(StoryRef::Body, &leaf_path).unwrap().props_of_char(0).fmt_change.is_none());

    let mut rej_ext = Session::new(cmp_ext.doc.clone());
    rej_ext.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(rej_ext.doc.body[0].as_table().unwrap().rows[0].cells[0].props.shading, Some(shade));
}

#[test]
fn compare_matched_table_row_offset_and_nested_structure_mismatch_guards() {
    let shade = wordcraft_doc::props::Rgb(0xDD, 0xFF, 0xEE);
    let leaf_path = wordcraft_doc::Path(vec![0, 0, 0, 0]);

    // 1. Row grid_before/grid_after shift on an identical 2-column grid must prevent row,
    //    row-exception, cell, and run Format records from attaching across shifted columns.
    let make_offset_doc = |grid_before: u32, grid_after: u32, with_fmt: bool| {
        let mut doc = Document::new();
        if with_fmt {
            doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Format, "Prior", "2026-10-10T08:00:00Z"));
        }
        let mut p = Paragraph::new();
        p.insert_text(
            0,
            "leaf",
            &CharProps {
                bold: Some(true),
                fmt_change: with_fmt.then(|| wordcraft_doc::props::PropChange::boxed(0, CharProps::default()).unwrap()),
                ..Default::default()
            },
        )
        .unwrap();
        let mut cell = wordcraft_doc::table::Cell::empty();
        cell.props.width = Some(100.0);
        cell.props.shading = Some(shade);
        if with_fmt {
            cell.props.fmt_change =
                wordcraft_doc::props::PropChange::boxed(0, wordcraft_doc::props::CellProps { width: Some(100.0), ..Default::default() });
        }
        cell.blocks = vec![para_block(p)];
        let mut ex = wordcraft_doc::props::TableProps { shading: Some(shade), ..Default::default() };
        if with_fmt {
            ex.fmt_change = wordcraft_doc::props::PropChange::boxed(0, wordcraft_doc::props::TableProps::default());
        }
        let mut row = wordcraft_doc::table::Row { cells: vec![cell], ..Default::default() };
        row.props.cant_split = true;
        row.props.grid_before = grid_before;
        row.props.grid_after = grid_after;
        row.props.exceptions = Some(Box::new(ex));
        if with_fmt {
            row.props.fmt_change = wordcraft_doc::props::PropChange::boxed(0, wordcraft_doc::props::RowProps::default());
        }
        doc.body = vec![
            Arc::new(Block::Table(wordcraft_doc::table::Table { grid: vec![100.0, 100.0], rows: vec![row], ..Default::default() })),
            para_block(Paragraph::new()),
        ];
        doc
    };

    let base_off = make_offset_doc(0, 1, true);
    let rev_off = make_offset_doc(1, 0, false);
    let (cmp_off, res_off) = compare_docs(&base_off, &rev_off, "row-grid-offset");
    assert_eq!(res_off["changes"], 0);
    assert_all_revision_indices_valid(&cmp_off.doc);
    let out_row = &cmp_off.doc.body[0].as_table().unwrap().rows[0];
    assert_eq!(out_row.props.grid_before, 1);
    assert!(out_row.props.fmt_change.is_none(), "shifted row must not inherit trPrChange");
    assert!(out_row.props.exceptions.as_deref().and_then(|e| e.fmt_change.as_ref()).is_none(), "shifted row must not inherit tblPrEx fmt_change");
    assert!(out_row.cells[0].props.fmt_change.is_none(), "shifted row cell must not inherit tcPrChange");
    assert!(cmp_off.doc.para(StoryRef::Body, &leaf_path).unwrap().props_of_char(0).fmt_change.is_none());

    let mut rej_off = Session::new(cmp_off.doc.clone());
    rej_off.run("review.rejectAll", &json!({})).unwrap();
    let rej_row = &rej_off.doc.body[0].as_table().unwrap().rows[0];
    assert!(rej_row.props.cant_split);
    assert_eq!(rej_row.cells[0].props.shading, Some(shade));
    assert_eq!(rej_off.doc.para(StoryRef::Body, &leaf_path).unwrap().props_of_char(0).bold, Some(true));

    // 2. Nested table structural mismatch inside a structurally identical outer table: the outer
    //    row still preserves its base Format record while the restructured inner table's cell and
    //    leaf run do not inherit base Format records.
    let nested_leaf_path = wordcraft_doc::Path(vec![0, 0, 0, 0, 0, 0, 0]);
    let make_nested_doc = |inner_grid: Vec<f32>, inner_span: u32, with_fmt: bool| {
        let mut doc = Document::new();
        if with_fmt {
            doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Format, "Prior", "2026-10-10T08:00:00Z"));
        }
        let mut leaf_p = Paragraph::new();
        leaf_p
            .insert_text(
                0,
                "leaf",
                &CharProps {
                    bold: Some(true),
                    fmt_change: with_fmt.then(|| wordcraft_doc::props::PropChange::boxed(0, CharProps::default()).unwrap()),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut inner_cell = wordcraft_doc::table::Cell::empty();
        inner_cell.props.span = inner_span;
        inner_cell.props.width = Some(160.0);
        inner_cell.props.shading = Some(shade);
        if with_fmt {
            inner_cell.props.fmt_change =
                wordcraft_doc::props::PropChange::boxed(0, wordcraft_doc::props::CellProps { width: Some(160.0), ..Default::default() });
        }
        inner_cell.blocks = vec![para_block(leaf_p)];
        let inner_tbl = wordcraft_doc::table::Table {
            grid: inner_grid,
            rows: vec![wordcraft_doc::table::Row { cells: vec![inner_cell], ..Default::default() }],
            ..Default::default()
        };
        let mut outer_cell = wordcraft_doc::table::Cell::empty();
        outer_cell.blocks = vec![Arc::new(Block::Table(inner_tbl)), para_block(Paragraph::new())];
        let mut outer_row = wordcraft_doc::table::Row { cells: vec![outer_cell], ..Default::default() };
        outer_row.props.cant_split = true;
        if with_fmt {
            outer_row.props.fmt_change = wordcraft_doc::props::PropChange::boxed(0, wordcraft_doc::props::RowProps::default());
        }
        doc.body = vec![
            Arc::new(Block::Table(wordcraft_doc::table::Table { grid: vec![200.0], rows: vec![outer_row], ..Default::default() })),
            para_block(Paragraph::new()),
        ];
        doc
    };

    let base_nested_rt = roundtrip_docx(&make_nested_doc(vec![160.0], 1, true), "nested-struct-base-rt");
    let rev_nested = make_nested_doc(vec![80.0, 80.0], 2, false);
    let (cmp_nested, res_nested) = compare_docs(&base_nested_rt, &rev_nested, "nested-struct-mismatch");
    assert_eq!(res_nested["changes"], 0);
    assert_all_revision_indices_valid(&cmp_nested.doc);

    let out_outer = cmp_nested.doc.body[0].as_table().unwrap();
    let out_inner = out_outer.rows[0].cells[0].blocks[0].as_table().unwrap();
    assert!(out_outer.rows[0].props.fmt_change.is_some(), "matching outer row keeps its base trPrChange");
    assert_eq!(out_inner.rows[0].cells[0].span(), 2);
    assert!(out_inner.rows[0].cells[0].props.fmt_change.is_none(), "restructured inner cell must not inherit tcPrChange");
    assert!(cmp_nested.doc.para(StoryRef::Body, &nested_leaf_path).unwrap().props_of_char(0).fmt_change.is_none());

    let mut rej_nested = Session::new(cmp_nested.doc.clone());
    rej_nested.run("review.rejectAll", &json!({})).unwrap();
    let rej_outer = rej_nested.doc.body[0].as_table().unwrap();
    let rej_inner = rej_outer.rows[0].cells[0].blocks[0].as_table().unwrap();
    assert!(!rej_outer.rows[0].props.cant_split, "Reject All reverts outer row cant_split");
    assert_eq!(rej_inner.rows[0].cells[0].props.shading, Some(shade), "Reject All keeps inner cell shading");
    assert_eq!(rej_nested.doc.para(StoryRef::Body, &nested_leaf_path).unwrap().props_of_char(0).bold, Some(true));
}

#[test]
fn compare_equal_paragraph_preserves_matching_section_format_revision() {
    let make_two_section_doc = |margin_left: f32, old_margin_left: Option<(f32, &str)>| {
        let mut doc = Document::new();
        let mut s0 = wordcraft_doc::section::SectionProps { margin_left, ..Default::default() };
        if let Some((old_ml, author)) = old_margin_left {
            let rev_id = doc.revisions.len() as u32;
            doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Format, author, "2026-01-01T00:00:00Z"));
            let old_s = wordcraft_doc::section::SectionProps { margin_left: old_ml, ..Default::default() };
            s0.fmt_change = wordcraft_doc::props::PropChange::boxed(rev_id, old_s);
        }
        let mut p0 = Paragraph::with_text("First section text.", CharProps::default());
        p0.section = Some(Box::new(s0));
        let p1 = Paragraph::with_text("Second section text.", CharProps::default());
        doc.body = vec![para_block(p0), para_block(p1)];
        doc
    };

    // 1. Self-compare of a two-section DOCX carrying a pending sectPrChange (author "Prior"):
    //    record is preserved with destination index 0 and 0 new changes; Reject All restores old
    //    margins and Accept All keeps new margins.
    let base_doc = make_two_section_doc(50.0, Some((72.0, "Prior")));
    let path = save_temp_docx(&base_doc, "equal-para-sect-self");
    let reopened = crate::io::open_path(&path).unwrap();
    let reopened_ch = reopened.body[0].as_para().unwrap().section.as_deref().unwrap().fmt_change.as_ref().expect("DOCX keeps sectPrChange");
    assert_eq!(reopened_ch.rev, 0);
    assert_eq!(reopened.revisions[0].author, "Prior");

    let mut cmp_self = Session::new(reopened);
    let res_self = cmp_self.run("review.compare", &json!({"path": path.to_string_lossy(), "author": "Compare Study", "showIn": "new"})).unwrap();
    let _ = std::fs::remove_file(&path);
    assert_eq!(res_self["changes"], 0, "preserving matching base sectPrChange must not increment changes: {res_self}");
    assert_all_revision_indices_valid(&cmp_self.doc);
    let out_s0 = cmp_self.doc.body[0].as_para().unwrap().section.as_deref().unwrap();
    let out_ch = out_s0.fmt_change.as_ref().expect("base sectPrChange preserved on equal-paragraph self-compare");
    assert_eq!(out_ch.rev, 0);
    assert_eq!(cmp_self.doc.revisions[out_ch.rev as usize].author, "Prior");
    assert_eq!(out_ch.old.margin_left, 72.0);

    let mut rej_self = Session::new(cmp_self.doc.clone());
    rej_self.run("review.rejectAll", &json!({})).unwrap();
    let rej_s0 = rej_self.doc.body[0].as_para().unwrap().section.as_deref().unwrap();
    assert_eq!(rej_s0.margin_left, 72.0, "Reject All must restore old section margins");
    assert!(rej_s0.fmt_change.is_none());

    let mut acc_self = Session::new(cmp_self.doc.clone());
    acc_self.run("review.acceptAll", &json!({})).unwrap();
    let acc_s0 = acc_self.doc.body[0].as_para().unwrap().section.as_deref().unwrap();
    assert_eq!(acc_s0.margin_left, 50.0, "Accept All must keep new section margins");
    assert!(acc_s0.fmt_change.is_none());

    // 2. Same visible section properties with a foreign sectPrChange on the revised side: base's
    //    destination record wins and foreign record is stripped.
    let rev_foreign_same = make_two_section_doc(50.0, Some((36.0, "Foreign")));
    let (cmp_same, res_same) = compare_docs(&base_doc, &rev_foreign_same, "equal-para-sect-same");
    assert_eq!(res_same["changes"], 0, "matching visible sections with base record report 0 changes: {res_same}");
    assert_all_revision_indices_valid(&cmp_same.doc);
    let kept_ch = cmp_same.doc.body[0].as_para().unwrap().section.as_deref().unwrap().fmt_change.as_ref().expect("base sectPrChange preserved");
    assert_eq!(kept_ch.rev, 0);
    assert_eq!(cmp_same.doc.revisions[kept_ch.rev as usize].author, "Prior");
    assert_eq!(kept_ch.old.margin_left, 72.0, "foreign old margin must not leak");
    let mut rej_same = Session::new(cmp_same.doc.clone());
    rej_same.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(rej_same.doc.body[0].as_para().unwrap().section.as_deref().unwrap().margin_left, 72.0, "Reject All restores base old margin");
    let mut acc_same = Session::new(cmp_same.doc.clone());
    acc_same.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(acc_same.doc.body[0].as_para().unwrap().section.as_deref().unwrap().margin_left, 50.0, "Accept All keeps matching margin");

    // 3. Differing visible section properties: Compare does not currently track section-property
    //    differences on equal paragraphs (pre-existing gap, so `changes == 0`); revised's foreign
    //    `sectPrChange` stays stripped and base's stale `sectPrChange` is not attached to the
    //    differing section.
    let rev_diff = make_two_section_doc(36.0, Some((90.0, "Foreign")));
    let (cmp_diff, res_diff) = compare_docs(&base_doc, &rev_diff, "equal-para-sect-diff");
    assert_eq!(res_diff["changes"], 0);
    assert_all_revision_indices_valid(&cmp_diff.doc);
    let diff_s0 = cmp_diff.doc.body[0].as_para().unwrap().section.as_deref().unwrap();
    assert_eq!(diff_s0.margin_left, 36.0);
    assert!(diff_s0.fmt_change.is_none(), "differing section must keep revised sectPrChange stripped");

    let mut rej_diff = Session::new(cmp_diff.doc.clone());
    rej_diff.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(rej_diff.doc.body[0].as_para().unwrap().section.as_deref().unwrap().margin_left, 36.0);
}

fn build_many_run_overlap_paras(segments: usize) -> (Paragraph, Paragraph) {
    let base_fmt = || wordcraft_doc::props::PropChange::boxed(0, CharProps::default());
    let foreign_fmt = || wordcraft_doc::props::PropChange::boxed(0, CharProps { italic: Some(true), ..Default::default() });

    let mut base_p = Paragraph::new();
    let mut rev_p = Paragraph::new();
    for i in 0..segments {
        let off = i * 4;
        let chunk = format!("w{i:03}");
        assert_eq!(chunk.len(), 4);
        match i % 3 {
            0 => {
                // Base has one 4-byte bold run with a Prior fmt_change; revised splits it into
                // two 2-byte bold runs (the second carrying a foreign fmt_change that Compare
                // strips). Both halves match base visibly, so both inherit Prior's record and
                // normalize back into one 4-byte run.
                let bcp = CharProps { bold: Some(true), fmt_change: base_fmt(), ..Default::default() };
                base_p.insert_text(off, &chunk, &bcp).unwrap();
                let rcp1 = CharProps { bold: Some(true), ..Default::default() };
                let rcp2 = CharProps { bold: Some(true), fmt_change: foreign_fmt(), ..Default::default() };
                rev_p.insert_text(off, &chunk[..2], &rcp1).unwrap();
                rev_p.insert_text(off + 2, &chunk[2..], &rcp2).unwrap();
            }
            1 => {
                // Plain bold on both sides with no base fmt_change: remains unrecorded.
                let cp = CharProps { bold: Some(true), ..Default::default() };
                base_p.insert_text(off, &chunk, &cp).unwrap();
                rev_p.insert_text(off, &chunk, &cp).unwrap();
            }
            _ => {
                // Base has one 4-byte italic run with a Prior fmt_change; revised keeps the first
                // 2 bytes italic (inherits Prior's record) and makes the last 2 bytes bold+italic
                // (differs visibly, so must not inherit Prior's record).
                let bcp = CharProps { italic: Some(true), fmt_change: base_fmt(), ..Default::default() };
                base_p.insert_text(off, &chunk, &bcp).unwrap();
                let rcp1 = CharProps { italic: Some(true), ..Default::default() };
                let rcp2 = CharProps { bold: Some(true), italic: Some(true), ..Default::default() };
                rev_p.insert_text(off, &chunk[..2], &rcp1).unwrap();
                rev_p.insert_text(off + 2, &chunk[2..], &rcp2).unwrap();
            }
        }
    }
    (base_p, rev_p)
}

#[test]
fn compare_matched_table_many_run_overlap_preserves_matching_base_format_revisions() {
    let segments = 180usize;
    let (base_p, rev_p) = build_many_run_overlap_paras(segments);

    let make_doc = |para: Paragraph, author: &str| {
        let mut doc = Document::new();
        doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Format, author, "2026-10-10T08:00:00Z"));
        let mut cell = wordcraft_doc::table::Cell::empty();
        cell.props.width = Some(400.0);
        cell.blocks = vec![para_block(para)];
        doc.body = vec![
            Arc::new(Block::Table(wordcraft_doc::table::Table {
                grid: vec![400.0],
                rows: vec![wordcraft_doc::table::Row { cells: vec![cell], ..Default::default() }],
                ..Default::default()
            })),
            para_block(Paragraph::new()),
        ];
        doc
    };

    let base = make_doc(base_p, "Prior");
    let rev = make_doc(rev_p, "Foreign");
    let (cmp, res) = compare_docs(&base, &rev, "many-run-overlap");
    assert_eq!(res["changes"], 0);
    assert_all_revision_indices_valid(&cmp.doc);

    let leaf_path = wordcraft_doc::Path(vec![0, 0, 0, 0]);
    let out_p = cmp.doc.para(StoryRef::Body, &leaf_path).unwrap();
    assert_eq!(out_p.text.len(), segments * 4);
    for i in 0..segments {
        let start = i * 4;
        match i % 3 {
            0 => {
                for probe in [start, start + 2] {
                    let cp = out_p.props_of_char(probe);
                    assert_eq!(cp.bold, Some(true), "seg {i} @{probe} stays bold");
                    let ch = cp.fmt_change.as_ref().expect("matching bold segment preserves Prior fmt_change");
                    assert_eq!(cmp.doc.revisions[ch.rev as usize].author, "Prior");
                }
            }
            1 => {
                let cp = out_p.props_of_char(start);
                assert_eq!(cp.bold, Some(true));
                assert!(cp.fmt_change.is_none(), "unrecorded bold segment {i} has no fmt_change");
            }
            _ => {
                let cp1 = out_p.props_of_char(start);
                assert_eq!(cp1.italic, Some(true));
                assert_ne!(cp1.bold, Some(true));
                let ch = cp1.fmt_change.as_ref().expect("matching italic half preserves Prior fmt_change");
                assert_eq!(cmp.doc.revisions[ch.rev as usize].author, "Prior");

                let cp2 = out_p.props_of_char(start + 2);
                assert_eq!(cp2.bold, Some(true));
                assert_eq!(cp2.italic, Some(true));
                assert!(cp2.fmt_change.is_none(), "differing bold+italic half {i} must not inherit Prior fmt_change");
            }
        }
    }

    // Normalization merged consecutive equal runs (no adjacent runs with identical props).
    assert!(out_p.runs.windows(2).all(|w| w[0].props != w[1].props));

    let mut acc = Session::new(cmp.doc.clone());
    acc.run("review.acceptAll", &json!({})).unwrap();
    let acc_p = acc.doc.para(StoryRef::Body, &leaf_path).unwrap();

    let mut rej = Session::new(cmp.doc.clone());
    rej.run("review.rejectAll", &json!({})).unwrap();
    let rej_p = rej.doc.para(StoryRef::Body, &leaf_path).unwrap();

    for i in 0..segments {
        let start = i * 4;
        match i % 3 {
            0 => {
                assert_eq!(acc_p.props_of_char(start).bold, Some(true));
                assert_eq!(acc_p.props_of_char(start + 2).bold, Some(true));
                assert_ne!(rej_p.props_of_char(start).bold, Some(true), "Reject All reverts bold on seg {i}");
                assert_ne!(rej_p.props_of_char(start + 2).bold, Some(true), "Reject All reverts bold on seg {i} second half");
            }
            1 => {
                assert_eq!(acc_p.props_of_char(start).bold, Some(true));
                assert_eq!(rej_p.props_of_char(start).bold, Some(true), "Reject All keeps unrecorded bold on seg {i}");
            }
            _ => {
                assert_eq!(acc_p.props_of_char(start).italic, Some(true));
                assert_eq!(acc_p.props_of_char(start + 2).bold, Some(true));
                assert_ne!(rej_p.props_of_char(start).italic, Some(true), "Reject All reverts italic half on seg {i}");
                assert_eq!(rej_p.props_of_char(start + 2).bold, Some(true), "Reject All keeps differing bold+italic half on seg {i}");
                assert_eq!(rej_p.props_of_char(start + 2).italic, Some(true));
            }
        }
    }
}

#[test]
fn compare_matched_table_tall_vmerge_preserves_matching_and_guards_mismatched_extents() {
    use wordcraft_doc::props::VMerge;

    let rows_n = 80usize;
    let split_row = 60usize;
    let shade = wordcraft_doc::props::Rgb(0xDD, 0xEE, 0xFF);

    let make_cell = |vmerge: VMerge, text: &str, shaded: bool, with_fmt: bool| {
        let mut cell = wordcraft_doc::table::Cell::empty();
        cell.props.width = Some(150.0);
        cell.props.vmerge = vmerge;
        if shaded {
            cell.props.shading = Some(shade);
            if with_fmt {
                cell.props.fmt_change =
                    wordcraft_doc::props::PropChange::boxed(0, wordcraft_doc::props::CellProps { width: Some(150.0), ..Default::default() });
            }
        }
        if !text.is_empty() {
            let mut p = Paragraph::new();
            let cp = CharProps {
                bold: Some(true),
                fmt_change: with_fmt.then(|| wordcraft_doc::props::PropChange::boxed(0, CharProps::default()).unwrap()),
                ..Default::default()
            };
            p.insert_text(0, text, &cp).unwrap();
            cell.blocks = vec![para_block(p)];
        }
        cell
    };

    // Column 0 has two identical back-to-back vertical merges on both sides: [0..60) and [60..80).
    // Column 1 merges [0..79) in base (row 79 is VMerge::None) vs [0..80) in revised (row 79 is
    // VMerge::Continue), so every merged cell in column 1 has a continuation count differing by 1.
    let make_doc = |col1_last: VMerge, with_fmt: bool| {
        let mut doc = Document::new();
        if with_fmt {
            doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Format, "Prior", "2026-10-10T08:00:00Z"));
        }
        let rows = (0..rows_n)
            .map(|r| {
                let vm0 = if r == 0 || r == split_row { VMerge::Restart } else { VMerge::Continue };
                let vm1 = if r == 0 {
                    VMerge::Restart
                } else if r == rows_n - 1 {
                    col1_last
                } else {
                    VMerge::Continue
                };
                let c0_marked = r == 0 || r == 30 || r == split_row;
                let c1_marked = r == 0 || r == 40;
                let c0 = make_cell(vm0, if c0_marked { "keep" } else { "" }, c0_marked, with_fmt && c0_marked);
                let c1 = make_cell(vm1, if c1_marked { "skip" } else { "" }, c1_marked, with_fmt && c1_marked);
                wordcraft_doc::table::Row { cells: vec![c0, c1], ..Default::default() }
            })
            .collect();
        doc.body = vec![
            Arc::new(Block::Table(wordcraft_doc::table::Table { grid: vec![150.0, 150.0], rows, ..Default::default() })),
            para_block(Paragraph::new()),
        ];
        doc
    };

    let base = roundtrip_docx(&make_doc(VMerge::None, true), "tall-vmerge-base-rt");
    let rev = make_doc(VMerge::Continue, false);
    let (cmp, res) = compare_docs(&base, &rev, "tall-vmerge");
    assert_eq!(res["changes"], 0);
    assert_all_revision_indices_valid(&cmp.doc);

    let out_tbl = cmp.doc.body[0].as_table().unwrap();
    for r in [0usize, 30, split_row] {
        let c0 = &out_tbl.rows[r].cells[0];
        let ch = c0.props.fmt_change.as_ref().unwrap_or_else(|| panic!("col 0 row {r} preserves cell fmt_change"));
        assert_eq!(cmp.doc.revisions[ch.rev as usize].author, "Prior");
        let p_ch = c0.blocks[0].as_para().unwrap().props_of_char(0).fmt_change.as_ref().expect("col 0 run fmt_change preserved");
        assert_eq!(cmp.doc.revisions[p_ch.rev as usize].author, "Prior");
    }
    for r in [0usize, 40] {
        let c1 = &out_tbl.rows[r].cells[1];
        assert!(c1.props.fmt_change.is_none(), "col 1 row {r} must not inherit cell fmt_change across extent mismatch");
        assert!(
            c1.blocks[0].as_para().unwrap().props_of_char(0).fmt_change.is_none(),
            "col 1 row {r} must not inherit run fmt_change across extent mismatch"
        );
    }

    let mut rej = Session::new(cmp.doc.clone());
    rej.run("review.rejectAll", &json!({})).unwrap();
    let rej_tbl = rej.doc.body[0].as_table().unwrap();
    for r in [0usize, 30, split_row] {
        assert_eq!(rej_tbl.rows[r].cells[0].props.shading, None, "Reject All reverts col 0 row {r} shading");
        assert_ne!(rej_tbl.rows[r].cells[0].blocks[0].as_para().unwrap().props_of_char(0).bold, Some(true));
    }
    for r in [0usize, 40] {
        assert_eq!(rej_tbl.rows[r].cells[1].props.shading, Some(shade), "Reject All keeps col 1 row {r} shading");
        assert_eq!(rej_tbl.rows[r].cells[1].blocks[0].as_para().unwrap().props_of_char(0).bold, Some(true));
    }

    let mut acc = Session::new(cmp.doc.clone());
    acc.run("review.acceptAll", &json!({})).unwrap();
    let acc_tbl = acc.doc.body[0].as_table().unwrap();
    for r in [0usize, 30, split_row] {
        assert_eq!(acc_tbl.rows[r].cells[0].props.shading, Some(shade));
        assert_eq!(acc_tbl.rows[r].cells[0].blocks[0].as_para().unwrap().props_of_char(0).bold, Some(true));
    }
    for r in [0usize, 40] {
        assert_eq!(acc_tbl.rows[r].cells[1].props.shading, Some(shade));
        assert_eq!(acc_tbl.rows[r].cells[1].blocks[0].as_para().unwrap().props_of_char(0).bold, Some(true));
    }
}

#[test]
fn compare_coalesced_deleted_mark_chain_preserves_sections_props_and_content() {
    // 1. Multi-paragraph chain mixing leading empty paragraph + non-empty paragraphs + multiple
    //    section breaks: nearest-before header/footer absorption must match Accept All, the first
    //    non-empty paragraph keeps its paragraph style, and the tail's mark insertion survives.
    let mut doc = Document::new();
    doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior", "2026-10-15T09:30:00Z"));
    doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Insert, "Author", "2026-10-16T09:30:00Z"));
    let hdr_first = doc.add_part(wordcraft_doc::PartKind::Header, vec![para_block(Paragraph::with_text("H0", CharProps::default()))]);
    let hdr_mid = doc.add_part(wordcraft_doc::PartKind::Header, vec![para_block(Paragraph::with_text("H1", CharProps::default()))]);
    let ftr_first = doc.add_part(wordcraft_doc::PartKind::Footer, vec![para_block(Paragraph::with_text("F0", CharProps::default()))]);

    let mut p0 = Paragraph::new();
    p0.mark.del = Some(0);
    let mut s0 = wordcraft_doc::section::SectionProps::default();
    s0.headers.default = Some(hdr_first);
    s0.footers.default = Some(ftr_first);
    p0.section = Some(Box::new(s0));

    let mut p1 = Paragraph::with_text("Alpha ", CharProps::default());
    p1.props.align = Some(wordcraft_doc::props::Align::Center);
    p1.mark.del = Some(0);
    let mut s1 = wordcraft_doc::section::SectionProps::default();
    s1.headers.default = Some(hdr_mid);
    p1.section = Some(Box::new(s1));

    let mut p2 = Paragraph::with_text("Beta ", CharProps::default());
    p2.props.align = Some(wordcraft_doc::props::Align::Right);
    p2.mark.del = Some(0);

    let mut p3 = Paragraph::with_text("Gamma", CharProps::default());
    p3.mark.ins = Some(1);
    p3.section = Some(Box::new(wordcraft_doc::section::SectionProps::default()));

    doc.body = vec![para_block(p0), para_block(p1), para_block(p2), para_block(p3), para_block(Paragraph::with_text("After", CharProps::default()))];

    let mut acc = Session::new(doc.clone());
    acc.run("review.acceptAll", &json!({})).unwrap();
    // Compare against the Accept All copy saved as `.wcraft.json` so header/footer part IDs are
    // not renumbered by DOCX export.
    let tmp_acc = std::env::temp_dir().join(format!("wc-coalesced-chain-sections-{}.wcraft.json", std::process::id()));
    crate::io::save_path(&tmp_acc, &acc.doc).unwrap();
    let mut cmp = Session::new(doc.clone());
    let res = cmp.run("review.compare", &json!({"path": tmp_acc.to_string_lossy(), "author": "Compare Study", "showIn": "new"})).unwrap();
    let _ = std::fs::remove_file(&tmp_acc);
    assert_eq!(res["changes"], 0, "coalesced chain must match Accept All: {res}");
    assert_eq!(cmp.doc.body.len(), 2);
    let joined = cmp.doc.body[0].as_para().unwrap();
    assert_eq!(joined.plain_text(), "Alpha Beta Gamma");
    assert_eq!(joined.props.align, Some(wordcraft_doc::props::Align::Center));
    let sec = joined.section.as_ref().expect("tail section survives");
    assert_eq!(sec.headers.default, Some(hdr_mid), "nearest-before header must win absorption");
    assert_eq!(sec.footers.default, Some(ftr_first), "earlier footer fills remaining slot");

    // Force the joined paragraph to be emitted from the base; the equal match above uses the
    // revised Accept All copy, which already has the section links and no pending insertion.
    let mut base_diff = Session::new(doc.clone());
    base_diff.run("review.compare", &json!({"text": "After", "author": "Compare Study", "showIn": "new"})).unwrap();
    let base_joined = base_diff.doc.body[0].as_para().unwrap();
    assert_eq!(base_joined.plain_text(), "Alpha Beta Gamma");
    assert!(base_joined.mark.del.is_some());
    let base_section = base_joined.section.as_ref().expect("base tail section survives");
    assert_eq!(base_section.headers.default, Some(hdr_mid), "base header link");
    assert_eq!(base_section.footers.default, Some(ftr_first), "base footer link");
    assert_eq!(base_joined.mark.ins, Some(1), "base insertion mark");

    // 1b. Same chain when the tail paragraph carries no section break: absorbed headers/footers
    //     must land in `doc.last_section` in nearest-before order, matching Accept All.
    let mut doc_last = doc.clone();
    if let Block::Para(p) = Arc::make_mut(&mut doc_last.body[3]) {
        p.section = None;
    }
    let mut acc_last = Session::new(doc_last.clone());
    acc_last.run("review.acceptAll", &json!({})).unwrap();
    let (cmp_last, res_last) = compare_docs(&doc_last, &acc_last.doc, "coalesced-chain-last-section");
    assert_eq!(res_last["changes"], 0);
    assert_eq!(cmp_last.doc.last_section, acc_last.doc.last_section);
    assert_eq!(cmp_last.doc.last_section.headers.default, Some(hdr_mid));
    assert_eq!(cmp_last.doc.last_section.footers.default, Some(ftr_first));

    // 2. Long consecutive chain of 2,000 paragraphs with deleted marks joins into one paragraph
    //    preserving exact text length and zero spurious diff against the joined document.
    let mut long_src = Document::new();
    long_src.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior", "2026-10-15T09:30:00Z"));
    let chunk = "abcdefghij".repeat(8); // 80 bytes
    let n = 2_000usize;
    long_src.body = (0..n)
        .map(|i| {
            let mut p = Paragraph::with_text(&chunk, CharProps::default());
            if i + 1 < n {
                p.mark.del = Some(0);
            }
            para_block(p)
        })
        .collect();
    let expected = Document::from_text(&chunk.repeat(n));
    let (cmp_long, res_long) = compare_docs(&long_src, &expected, "coalesced-chain-long");
    assert_eq!(res_long["changes"], 0, "2,000-paragraph coalesced join matches single joined paragraph: {res_long}");
    assert_eq!(cmp_long.doc.body.len(), 1);
    assert_eq!(cmp_long.doc.body[0].as_para().unwrap().len(), chunk.len() * n);
}

#[test]
fn combine_many_alternating_deleted_segments_in_single_word_preserves_marks_and_endpoints() {
    let base = Document::from_text("before");
    let mut rev = Document::new();
    rev.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior", "2026-10-15T09:30:00Z"));
    let n = 4_000usize;
    let mut p = Paragraph::new();
    p.text = (0..n).map(|i| if i % 2 == 0 { 'd' } else { 'k' }).collect();
    p.runs = (0..n).map(|i| wordcraft_doc::para::Run { len: 1, props: CharProps { del: (i % 2 == 0).then_some(0), ..Default::default() } }).collect();
    rev.body = vec![para_block(p)];

    let tmp_rev = std::env::temp_dir().join(format!("wc-combine-alt-word-{}.wcraft.json", std::process::id()));
    crate::io::save_path(&tmp_rev, &rev).unwrap();
    let mut combined = Session::new(base);
    combined.run("review.combine", &json!({"path": tmp_rev.to_string_lossy(), "author": "Combine", "showIn": "new"})).unwrap();
    let _ = std::fs::remove_file(&tmp_rev);

    assert_all_revision_indices_valid(&combined.doc);
    let out_p = combined.doc.body[0].as_para().unwrap();
    // 1 deleted "before" run + n alternating single-char runs in the replacement hunk.
    assert_eq!(out_p.runs.len(), n + 1);
    assert_eq!(accept_all_text(&combined.doc, StoryRef::Body), "k".repeat(n / 2));
    assert_eq!(reject_all_text(&combined.doc, StoryRef::Body), "before");
}

fn make_expired_para_block(rev: u32, text: &str) -> Arc<Block> {
    let mut p = Paragraph::with_text(text, CharProps { del: Some(rev), ..Default::default() });
    p.mark.del = Some(rev);
    para_block(p)
}

fn make_single_cell_table_blocks(blocks: Vec<Arc<Block>>) -> Arc<Block> {
    let mut cell = wordcraft_doc::table::Cell::empty();
    cell.blocks = blocks;
    Arc::new(Block::Table(wordcraft_doc::table::Table {
        grid: vec![200.0],
        rows: vec![wordcraft_doc::table::Row { cells: vec![cell], ..Default::default() }],
        ..Default::default()
    }))
}

fn run_compare_json_docs(orig: &Document, rev: &Document, tag: &str) -> (Session, Value) {
    let path = std::env::temp_dir().join(format!("wc-term-tbl-{tag}-{}.wcraft.json", std::process::id()));
    crate::io::save_path(&path, rev).unwrap();
    let mut s = Session::new(orig.clone());
    let res = s.run("review.compare", &json!({"path": path.to_string_lossy(), "author": "Compare Study", "showIn": "new"})).unwrap();
    let _ = std::fs::remove_file(&path);
    (s, res)
}

#[test]
fn compare_terminal_table_deleted_paragraph_preserves_counts_and_two_table_separator() {
    let single_cell_table = |label: &str| make_single_cell_table_blocks(vec![para_block(Paragraph::with_text(label, CharProps::default()))]);

    // 1. Expired / table / Expired vs normalized table / empty in BOTH directions:
    //    removing the terminal paragraph emits a replacement immediately so the leading Expired
    //    still sees total_paras > 1 and is also removed (0 changes in both directions).
    let mut with_dels = Document::new();
    with_dels.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior", "2026-10-15T09:30:00Z"));
    with_dels.body = vec![make_expired_para_block(0, "Expired"), single_cell_table("T"), make_expired_para_block(0, "Expired")];

    let mut normalized = Document::new();
    normalized.body = vec![single_cell_table("T"), para_block(Paragraph::new())];

    let (fwd, res_fwd) = run_compare_json_docs(&with_dels, &normalized, "fwd");
    assert_eq!(res_fwd["changes"], 0, "Expired / table / Expired as original must match table / empty: {res_fwd}");
    assert_eq!(fwd.doc.body.len(), 2);
    assert!(fwd.doc.body[0].as_table().is_some());
    assert!(fwd.doc.body[1].as_para().is_some_and(Paragraph::is_empty));

    let (rev_dir, res_rev) = run_compare_json_docs(&normalized, &with_dels, "rev");
    assert_eq!(res_rev["changes"], 0, "Expired / table / Expired as revised must match table / empty: {res_rev}");
    assert_eq!(rev_dir.doc.body.len(), 2);
    assert!(rev_dir.doc.body[0].as_table().is_some());
    assert!(rev_dir.doc.body[1].as_para().is_some_and(Paragraph::is_empty));

    // 2. Two-table separator rule stays intact alongside a terminal table:
    //    Expired / table1 / Expired_sep / table2 / Expired -> table1 / empty_sep / table2 / empty.
    let mut two_tbl_dels = Document::new();
    two_tbl_dels.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior", "2026-10-15T09:30:00Z"));
    two_tbl_dels.body = vec![
        make_expired_para_block(0, "Lead"),
        single_cell_table("T1"),
        make_expired_para_block(0, "Sep"),
        single_cell_table("T2"),
        make_expired_para_block(0, "Tail"),
    ];
    let mut two_tbl_norm = Document::new();
    two_tbl_norm.body = vec![single_cell_table("T1"), para_block(Paragraph::new()), single_cell_table("T2"), para_block(Paragraph::new())];

    let (two_fwd, res_two_fwd) = run_compare_json_docs(&two_tbl_dels, &two_tbl_norm, "two-fwd");
    assert_eq!(res_two_fwd["changes"], 0, "two-table separator + terminal table (fwd): {res_two_fwd}");
    assert_eq!(two_fwd.doc.body.len(), 4);
    assert!(two_fwd.doc.body[0].as_table().is_some());
    assert!(two_fwd.doc.body[1].as_para().is_some_and(Paragraph::is_empty));
    assert!(two_fwd.doc.body[2].as_table().is_some());
    assert!(two_fwd.doc.body[3].as_para().is_some_and(Paragraph::is_empty));

    let (_, res_two_rev) = run_compare_json_docs(&two_tbl_norm, &two_tbl_dels, "two-rev");
    assert_eq!(res_two_rev["changes"], 0, "two-table separator + terminal table (rev): {res_two_rev}");
}

#[test]
fn compare_terminal_table_deleted_paragraph_preserves_parts_and_nested_cell_invariant() {
    let single_cell_table = |label: &str| make_single_cell_table_blocks(vec![para_block(Paragraph::with_text(label, CharProps::default()))]);

    // 1. Independent header and footer parts (`ensure_nonempty` does not append after a trailing
    //    table in nonempty parts): Keep / table / Expired must still end with a plain paragraph.
    let mut with_parts = Document::from_text("Body");
    with_parts.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior", "2026-10-15T09:30:00Z"));
    let hdr_id = with_parts.add_part(
        wordcraft_doc::PartKind::Header,
        vec![para_block(Paragraph::with_text("Keep", CharProps::default())), single_cell_table("H"), make_expired_para_block(0, "Expired")],
    );
    let ftr_id = with_parts.add_part(
        wordcraft_doc::PartKind::Footer,
        vec![make_expired_para_block(0, "Expired"), single_cell_table("F"), make_expired_para_block(0, "Expired")],
    );
    with_parts.last_section.headers.default = Some(hdr_id);
    with_parts.last_section.footers.default = Some(ftr_id);
    let plain_body = Document::from_text("Body");

    let (parts_out, res_parts) = run_compare_json_docs(&with_parts, &plain_body, "parts");
    assert_eq!(res_parts["changes"], 0, "parts-only deletions should not report body changes: {res_parts}");
    let hdr_blocks = &parts_out.doc.parts.get(&hdr_id).expect("header survives").blocks;
    assert_eq!(hdr_blocks.len(), 3, "header Keep / table / Expired must keep trailing replacement paragraph");
    assert_eq!(hdr_blocks[0].as_para().unwrap().plain_text(), "Keep");
    assert!(hdr_blocks[1].as_table().is_some());
    assert!(hdr_blocks[2].as_para().is_some_and(Paragraph::is_empty));

    let ftr_blocks = &parts_out.doc.parts.get(&ftr_id).expect("footer survives").blocks;
    assert_eq!(ftr_blocks.len(), 2, "footer Expired / table / Expired must normalize to table / empty");
    assert!(ftr_blocks[0].as_table().is_some());
    assert!(ftr_blocks[1].as_para().is_some_and(Paragraph::is_empty));

    // 2. Nested table cells (depth 2, beyond `ensure_nonempty`'s depth-1 body repair):
    //    both `Keep / inner / Expired` and `Expired / inner / Expired` inside a nested cell must
    //    preserve the trailing paragraph and leading deletion decision in both directions.
    let nested_doc = |with_del_rev: bool, blocks: Vec<Arc<Block>>| {
        let mut d = Document::new();
        if with_del_rev {
            d.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior", "2026-10-15T09:30:00Z"));
        }
        let mid_tbl = make_single_cell_table_blocks(blocks);
        let outer_tbl = make_single_cell_table_blocks(vec![mid_tbl, para_block(Paragraph::new())]);
        d.body = vec![outer_tbl, para_block(Paragraph::new())];
        d
    };

    let nested_keep_dels = nested_doc(
        true,
        vec![para_block(Paragraph::with_text("Keep", CharProps::default())), single_cell_table("Leaf"), make_expired_para_block(0, "Expired")],
    );
    let nested_keep_norm = nested_doc(
        false,
        vec![para_block(Paragraph::with_text("Keep", CharProps::default())), single_cell_table("Leaf"), para_block(Paragraph::new())],
    );
    let (nk_fwd, res_nk_fwd) = run_compare_json_docs(&nested_keep_dels, &nested_keep_norm, "nested-keep-fwd");
    assert_eq!(res_nk_fwd["changes"], 0, "nested cell Keep / table / Expired (fwd): {res_nk_fwd}");
    let nk_blocks = &nk_fwd.doc.body[0].as_table().unwrap().rows[0].cells[0].blocks[0].as_table().unwrap().rows[0].cells[0].blocks;
    assert_eq!(nk_blocks.len(), 3);
    assert!(nk_blocks[2].as_para().is_some_and(Paragraph::is_empty));
    let (_, res_nk_rev) = run_compare_json_docs(&nested_keep_norm, &nested_keep_dels, "nested-keep-rev");
    assert_eq!(res_nk_rev["changes"], 0, "nested cell Keep / table / Expired (rev): {res_nk_rev}");

    let nested_both_dels =
        nested_doc(true, vec![make_expired_para_block(0, "Expired"), single_cell_table("Leaf"), make_expired_para_block(0, "Expired")]);
    let nested_both_norm = nested_doc(false, vec![single_cell_table("Leaf"), para_block(Paragraph::new())]);
    let (nb_fwd, res_nb_fwd) = run_compare_json_docs(&nested_both_dels, &nested_both_norm, "nested-both-fwd");
    assert_eq!(res_nb_fwd["changes"], 0, "nested cell Expired / table / Expired (fwd): {res_nb_fwd}");
    let nb_blocks = &nb_fwd.doc.body[0].as_table().unwrap().rows[0].cells[0].blocks[0].as_table().unwrap().rows[0].cells[0].blocks;
    assert_eq!(nb_blocks.len(), 2);
    assert!(nb_blocks[0].as_table().is_some());
    assert!(nb_blocks[1].as_para().is_some_and(Paragraph::is_empty));
    let (_, res_nb_rev) = run_compare_json_docs(&nested_both_norm, &nested_both_dels, "nested-both-rev");
    assert_eq!(res_nb_rev["changes"], 0, "nested cell Expired / table / Expired (rev): {res_nb_rev}");
}

#[test]
fn combine_preserves_base_pending_deletions_in_matched_body_paragraph() {
    // 1. Run-level pending deletion in base vs live revised.
    let base_run = doc_with_deleted_text("The draft audit timetable was agreed.", "draft ");
    let rev_run = Document::from_text("The draft audit timetable was agreed.");
    let (mut combined_run, _) = combine_docs(&base_run, &rev_run, "combine-base-matched-run");
    assert_all_revision_indices_valid(&combined_run.doc);
    let out_p0 = combined_run.doc.body[0].as_para().unwrap();
    let draft_off = out_p0.text.find("draft ").unwrap();
    assert_eq!(out_p0.props_of_char(draft_off).del, Some(0), "base pending deletion must stay at rev 0");
    assert!(out_p0.props_of_char(draft_off).ins.is_none());
    assert_eq!(combined_run.doc.revisions[0].kind, RevisionKind::Delete);
    assert_eq!(combined_run.doc.revisions[0].author, "Prior Author");
    assert!(out_p0.props_of_char(0).del.is_none());
    assert!(out_p0.props_of_char(draft_off + "draft ".len()).del.is_none());

    let listed = combined_run.run("review.changes", &json!({})).unwrap();
    let entries = listed.as_array().unwrap();
    assert_eq!(entries.len(), 1, "expected 1 change entry, got {listed}");
    assert_eq!(entries[0]["kind"], "delete");
    assert_eq!(entries[0]["text"], "draft ");
    assert_eq!(entries[0]["author"], "Prior Author");

    let mut step_acc = Session::new(combined_run.doc.clone());
    step_acc.run("caret.set", &json!({"pos": Pos::body(0, 0)})).unwrap();
    step_acc.run("review.nextChange", &json!({})).unwrap();
    step_acc.run("review.accept", &json!({})).unwrap();
    assert_eq!(step_acc.doc.plain_text(StoryRef::Body), "The audit timetable was agreed.");

    let mut step_rej = Session::new(combined_run.doc.clone());
    step_rej.run("caret.set", &json!({"pos": Pos::body(0, 0)})).unwrap();
    step_rej.run("review.nextChange", &json!({})).unwrap();
    step_rej.run("review.reject", &json!({})).unwrap();
    assert_eq!(step_rej.doc.plain_text(StoryRef::Body), "The draft audit timetable was agreed.");

    assert_eq!(accept_all_text(&combined_run.doc, StoryRef::Body), "The audit timetable was agreed.");
    assert_eq!(reject_all_text(&combined_run.doc, StoryRef::Body), "The draft audit timetable was agreed.");

    // 2. Whole-paragraph pending deletion in base vs live revised.
    let mut base_whole = Document::from_text("North\nReview deletion\nSouth");
    base_whole.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let bp1 = base_whole.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap();
    let bp1_len = bp1.len();
    bp1.format(0, bp1_len, &|c| c.del = Some(0)).unwrap();
    bp1.mark.del = Some(0);
    let rev_whole = Document::from_text("North\nReview deletion\nSouth");
    let (combined_whole, _) = combine_docs(&base_whole, &rev_whole, "combine-base-matched-whole");
    assert_all_revision_indices_valid(&combined_whole.doc);
    let out_p1 = combined_whole.doc.body[1].as_para().unwrap();
    assert!(out_p1.runs.iter().all(|r| r.props.del == Some(0)));
    assert_eq!(out_p1.mark.del, Some(0));
    assert_eq!(accept_all_text(&combined_whole.doc, StoryRef::Body), "North\nSouth");
    assert_eq!(reject_all_text(&combined_whole.doc, StoryRef::Body), "North\nReview deletion\nSouth");
}

#[test]
fn combine_preserves_base_pending_deletions_in_paired_footnote_and_adopted_text_box() {
    // 1. Paired footnote: base footnote carries pending deletion on "draft ".
    let mut base_fn = session_with_note("Body paragraph.", "Clean draft note.", false).doc;
    let base_fn_id = base_fn.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).unwrap();
    let prior_fn_rev = base_fn.revisions.len() as u32;
    base_fn.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let fn_p = base_fn.para_mut(StoryRef::Part(base_fn_id), &wordcraft_doc::Path::top(0)).unwrap();
    let fn_draft = fn_p.text.find("draft ").unwrap();
    fn_p.format(fn_draft, fn_draft + "draft ".len(), &|c| c.del = Some(prior_fn_rev)).unwrap();
    let rev_fn = session_with_note("Body paragraph.", "Clean draft note.", false).doc;

    let (combined_fn, _) = combine_docs(&base_fn, &rev_fn, "combine-base-paired-fn");
    assert_all_revision_indices_valid(&combined_fn.doc);
    let out_fn_id = combined_fn.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::Footnote).map(|(&id, _)| id).unwrap();
    let out_fn_p = combined_fn.doc.para(StoryRef::Part(out_fn_id), &wordcraft_doc::Path::top(0)).unwrap();
    let out_fn_draft = out_fn_p.text.find("draft ").unwrap();
    assert_eq!(out_fn_p.props_of_char(out_fn_draft).del, Some(prior_fn_rev));
    assert_eq!(combined_fn.doc.revisions[prior_fn_rev as usize].author, "Prior Author");
    assert_eq!(accept_all_text(&combined_fn.doc, StoryRef::Part(out_fn_id)), " Clean note.");
    assert_eq!(reject_all_text(&combined_fn.doc, StoryRef::Part(out_fn_id)), " Clean draft note.");

    // 2. Adopted text box: matched anchor paragraph AND edited anchor paragraph (word_diff Tok::Obj).
    let make_tb_doc = |body_text: &str, tb_text: &str, del_word: Option<&str>| {
        let mut s = Session::new(Document::from_text(body_text));
        s.run("insert.textBox", &json!({"text": tb_text})).unwrap();
        if let Some(word) = del_word {
            let tb_id = s.doc.parts.iter().find(|(_, p)| p.kind == wordcraft_doc::PartKind::TextBox).map(|(&id, _)| id).unwrap();
            let rev_id = s.doc.revisions.len() as u32;
            s.doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
            let p = s.doc.para_mut(StoryRef::Part(tb_id), &wordcraft_doc::Path::top(0)).unwrap();
            let start = p.text.find(word).unwrap();
            p.format(start, start + word.len(), &|c| c.del = Some(rev_id)).unwrap();
        }
        s.doc
    };
    let base_tb = make_tb_doc("Main body.", "Box draft content.", Some("draft "));
    let prior_tb_rev = 0u32;
    for (tag, rev_body) in [("combine-base-tb-same", "Main body."), ("combine-base-tb-word-diff", "Updated body.")] {
        let rev_tb = make_tb_doc(rev_body, "Box draft content.", None);
        let (combined_tb, _) = combine_docs(&base_tb, &rev_tb, tag);
        assert_all_revision_indices_valid(&combined_tb.doc);
        let active_tb_id = combined_tb.doc.body[0].as_para().unwrap().objects.iter().find_map(InlineObject::text_box).unwrap();
        let tb_p = combined_tb.doc.para(StoryRef::Part(active_tb_id), &wordcraft_doc::Path::top(0)).unwrap();
        let tb_draft = tb_p.text.find("draft ").unwrap();
        assert_eq!(tb_p.props_of_char(tb_draft).del, Some(prior_tb_rev), "{tag}: active text box must preserve base del");
        assert_eq!(combined_tb.doc.revisions[prior_tb_rev as usize].author, "Prior Author");
        assert_eq!(accept_all_text(&combined_tb.doc, StoryRef::Part(active_tb_id)), "Box content.");
        assert_eq!(reject_all_text(&combined_tb.doc, StoryRef::Part(active_tb_id)), "Box draft content.");
    }
}

#[test]
fn combine_preserves_base_pending_deletions_in_matched_table_cell() {
    let make_table_doc = |cell_text: &str, del_word: Option<&str>| {
        let mut s = Session::new(Document::new());
        s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
        s.run("text.insert", &json!({"text": cell_text})).unwrap();
        if let Some(word) = del_word {
            s.author = "Prior Author".into();
            s.run("review.trackChanges", &json!({"value": true})).unwrap();
            s.run("select.text", &json!({"text": word})).unwrap();
            s.run("text.delete", &json!({})).unwrap();
        }
        s.doc
    };
    let base_tbl = make_table_doc("Cell draft value", Some("draft "));
    let rev_tbl = make_table_doc("Cell draft value", None);
    for formatting in [true, false] {
        let rev_path = save_temp_docx(&rev_tbl, &format!("combine-base-tbl-{formatting}"));
        let mut combined_tbl = Session::new(base_tbl.clone());
        combined_tbl
            .run("review.combine", &json!({"path": rev_path.to_string_lossy(), "author": "Combine Study", "showIn": "new", "formatting": formatting}))
            .unwrap();
        let _ = std::fs::remove_file(&rev_path);
        assert_all_revision_indices_valid(&combined_tbl.doc);
        let cell_p = combined_tbl.doc.body[0].as_table().unwrap().rows[0].cells[0].blocks[0].as_para().unwrap();
        let cell_draft = cell_p.text.find("draft ").unwrap();
        assert_eq!(cell_p.props_of_char(cell_draft).del, Some(0), "formatting={formatting}: cell del preserved");
        assert_eq!(combined_tbl.doc.revisions[0].author, "Prior Author");
        assert_eq!(accept_all_text(&combined_tbl.doc, StoryRef::Body).trim(), "Cell value");
        assert_eq!(reject_all_text(&combined_tbl.doc, StoryRef::Body).trim(), "Cell draft value");
    }
}

#[test]
fn combine_preserves_base_pending_deletions_across_staggered_runs_and_folded_text() {
    // 1. Staggered/different run boundaries on matched paragraph.
    let mut base_stag = Document::from_text("The draft interim audit.");
    base_stag.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    base_stag.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().format(4, 18, &|c| c.del = Some(0)).unwrap();

    let mut rev_stag = Document::new();
    let mut rev_p = Paragraph::new();
    rev_p.insert_text(0, "The dr", &CharProps { bold: Some(true), ..Default::default() }).unwrap();
    rev_p.insert_text(6, "aft in", &CharProps { italic: Some(true), ..Default::default() }).unwrap();
    rev_p.insert_text(12, "terim audit.", &CharProps { bold: Some(true), ..Default::default() }).unwrap();
    rev_stag.body[0] = para_block(rev_p);

    let (combined_stag, _) = combine_docs(&base_stag, &rev_stag, "combine-base-staggered-runs");
    assert_all_revision_indices_valid(&combined_stag.doc);
    let out_stag = combined_stag.doc.body[0].as_para().unwrap();
    assert_eq!(out_stag.props_of_char(0).del, None);
    assert_eq!(out_stag.props_of_char(0).bold, Some(true));
    assert_eq!(out_stag.props_of_char(4).del, Some(0));
    assert_eq!(out_stag.props_of_char(4).bold, Some(true));
    assert_eq!(out_stag.props_of_char(6).del, Some(0));
    assert_eq!(out_stag.props_of_char(6).italic, Some(true));
    assert_eq!(out_stag.props_of_char(12).del, Some(0));
    assert_eq!(out_stag.props_of_char(12).bold, Some(true));
    assert_eq!(out_stag.props_of_char(18).del, None);
    assert_eq!(out_stag.props_of_char(18).bold, Some(true));
    assert_eq!(accept_all_text(&combined_stag.doc, StoryRef::Body), "The audit.");
    assert_eq!(combined_stag.doc.body[0].as_para().map(|p| p.props_of_char(0).bold), Some(Some(true)));
    let mut rej_stag = Session::new(combined_stag.doc.clone());
    rej_stag.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(rej_stag.doc.plain_text(StoryRef::Body), "The draft interim audit.");
    assert_eq!(rej_stag.doc.body[0].as_para().unwrap().props_of_char(0).bold, None);

    // 2. Case/whitespace folding on matched paragraph (`caseChanges: false, whiteSpace: false`).
    let base_ws = doc_with_deleted_text("THE   DRAFT   AUDIT.", "DRAFT   ");
    let rev_ws = Document::from_text("the draft audit.");
    let rev_ws_path = save_temp_docx(&rev_ws, "combine-base-ws-fold");
    let mut combined_ws = Session::new(base_ws);
    combined_ws
        .run(
            "review.combine",
            &json!({"path": rev_ws_path.to_string_lossy(), "author": "Combine Study", "showIn": "new", "caseChanges": false, "whiteSpace": false}),
        )
        .unwrap();
    let _ = std::fs::remove_file(&rev_ws_path);
    assert_all_revision_indices_valid(&combined_ws.doc);
    assert_eq!(accept_all_text(&combined_ws.doc, StoryRef::Body), "the audit.");
    assert_eq!(reject_all_text(&combined_ws.doc, StoryRef::Body), "the draft audit.");
}

#[test]
fn combine_preserves_base_pending_deletions_through_word_diff() {
    // 1. word_diff Op::Same single-run: edited paragraph keeps base deletion on unchanged token.
    let base_wd = doc_with_deleted_text("The draft old timetable.", "draft ");
    let rev_wd = Document::from_text("The draft new timetable.");
    let (combined_wd, _) = combine_docs(&base_wd, &rev_wd, "combine-base-wd-single");
    assert_all_revision_indices_valid(&combined_wd.doc);
    let wd_p = combined_wd.doc.body[0].as_para().unwrap();
    let wd_draft = wd_p.text.find("draft ").unwrap();
    assert_eq!(wd_p.props_of_char(wd_draft).del, Some(0));
    assert!(wd_p.props_of_char(wd_draft).ins.is_none());
    assert_eq!(accept_all_text(&combined_wd.doc, StoryRef::Body), "The new timetable.");
    assert_eq!(reject_all_text(&combined_wd.doc, StoryRef::Body), "The draft old timetable.");

    // 2. word_diff Op::Same emit_same_multi: sub-token deletion in base + added footnote in revised.
    let base_sub = doc_with_deleted_text("The draft audit.", "draft");
    let rev_sub = session_with_note("The draft audit.", "Note.", false).doc;
    let (combined_sub, _) = combine_docs(&base_sub, &rev_sub, "combine-base-wd-subtok");
    assert_all_revision_indices_valid(&combined_sub.doc);
    let sub_p = combined_sub.doc.body[0].as_para().unwrap();
    let sub_draft = sub_p.text.find("draft ").unwrap();
    assert_eq!(sub_p.props_of_char(sub_draft).del, Some(0));
    assert!(sub_p.props_of_char(sub_draft + "draft".len()).del.is_none());
    assert_eq!(accept_all_text(&combined_sub.doc, StoryRef::Body), "The  audit.");
    assert_eq!(reject_all_text(&combined_sub.doc, StoryRef::Body), "The draft audit.");

    // 3. word_diff matched mark.del: base whole-paragraph deletion + added footnote in revised.
    let mut base_wm = Document::from_text("North\nReview deletion\nSouth");
    base_wm.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let bm1 = base_wm.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap();
    let bm1_len = bm1.len();
    bm1.format(0, bm1_len, &|c| c.del = Some(0)).unwrap();
    bm1.mark.del = Some(0);
    let mut rev_wm = Session::new(Document::from_text("North\nReview deletion\nSouth"));
    let rev_mid_len = rev_wm.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap().len();
    rev_wm.run("caret.set", &json!({"pos": Pos::body(1, rev_mid_len)})).unwrap();
    rev_wm.run("references.footnote", &json!({"text": "Note."})).unwrap();
    let (combined_wm, _) = combine_docs(&base_wm, &rev_wm.doc, "combine-base-wd-mark");
    assert_all_revision_indices_valid(&combined_wm.doc);
    assert_eq!(combined_wm.doc.body[1].as_para().unwrap().mark.del, Some(0));
    assert_eq!(accept_all_text(&combined_wm.doc, StoryRef::Body), "North\nSouth");
    assert_eq!(reject_all_text(&combined_wm.doc, StoryRef::Body), "North\nReview deletion\nSouth");

    // 4. Disjoint replacement guard: deleted base paragraph replaced by unrelated live paragraph.
    let mut base_disj = Document::from_text("North\nGone\nSouth");
    base_disj.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let bd1 = base_disj.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap();
    let bd1_len = bd1.len();
    bd1.format(0, bd1_len, &|c| c.del = Some(0)).unwrap();
    bd1.mark.del = Some(0);
    let rev_disj = Document::from_text("North\nBrand new\nSouth");
    let (combined_disj, _) = combine_docs(&base_disj, &rev_disj, "combine-base-wd-disjoint");
    assert_all_revision_indices_valid(&combined_disj.doc);
    assert_eq!(accept_all_text(&combined_disj.doc, StoryRef::Body), "North\nBrand new\nSouth");
    assert_eq!(reject_all_text(&combined_disj.doc, StoryRef::Body), "North\nGone\nSouth");
}

#[test]
fn combine_preserves_overlapping_base_and_revised_pending_deletions() {
    // 1. Overlapping del on Op::Same paragraph path: base deletes "Alpha Beta ", revised deletes "Beta Gamma ".
    let base_ov = doc_with_deleted_text("Alpha Beta Gamma Delta", "Alpha Beta ");
    let mut rev_ov = Document::from_text("Alpha Beta Gamma Delta");
    rev_ov.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Rev Author", "2026-10-16T10:00:00Z"));
    let beta_off = "Alpha ".len();
    rev_ov
        .para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0))
        .unwrap()
        .format(beta_off, beta_off + "Beta Gamma ".len(), &|c| c.del = Some(0))
        .unwrap();

    let (combined_ov, _) = combine_docs(&base_ov, &rev_ov, "combine-base-overlap-same");
    assert_all_revision_indices_valid(&combined_ov.doc);
    let ov_p = combined_ov.doc.body[0].as_para().unwrap();
    assert_eq!(ov_p.props_of_char(0).del, Some(0));
    assert_eq!(ov_p.props_of_char(beta_off).del, Some(0));
    let gamma_off = "Alpha Beta ".len();
    let gamma_del = ov_p.props_of_char(gamma_off).del.expect("revised-only deletion must survive overlap");
    assert_ne!(gamma_del, 0);
    assert_eq!(combined_ov.doc.revisions[gamma_del as usize].kind, RevisionKind::Delete);
    let delta_off = "Alpha Beta Gamma ".len();
    assert!(ov_p.props_of_char(delta_off).del.is_none());
    assert!(ov_p.runs.iter().all(|r| r.props.ins.is_none()));
    assert_eq!(accept_all_text(&combined_ov.doc, StoryRef::Body), "Delta");
    assert_eq!(reject_all_text(&combined_ov.doc, StoryRef::Body), "Alpha Beta Gamma Delta");

    // 2. Overlapping del through word_diff -> emit_same_multi ("Delta" -> "Epsilon").
    let mut rev_ov_wd = Document::from_text("Alpha Beta Gamma Epsilon");
    rev_ov_wd.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Rev Author", "2026-10-16T10:00:00Z"));
    rev_ov_wd
        .para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0))
        .unwrap()
        .format(beta_off, beta_off + "Beta Gamma ".len(), &|c| c.del = Some(0))
        .unwrap();
    let (combined_ov_wd, _) = combine_docs(&base_ov, &rev_ov_wd, "combine-base-overlap-wd");
    assert_all_revision_indices_valid(&combined_ov_wd.doc);
    assert_eq!(accept_all_text(&combined_ov_wd.doc, StoryRef::Body), "Epsilon");
    assert_eq!(reject_all_text(&combined_ov_wd.doc, StoryRef::Body), "Alpha Beta Gamma Delta");
}

#[test]
fn combine_moved_inline_object_maps_base_deletions_by_visible_text_and_paired_object() {
    let make_moved_box_doc = |box_at: usize, del_range: Option<(usize, usize)>| {
        let mut s = Session::new(Document::from_text("abcdefgh"));
        s.run("caret.set", &json!({"pos": Pos::body(0, box_at)})).unwrap();
        s.run("insert.textBox", &json!({"text": "box"})).unwrap();
        if let Some((from, to)) = del_range {
            s.author = "Prior Author".into();
            s.run("review.trackChanges", &json!({"value": true})).unwrap();
            s.run("select.range", &json!({"anchor": Pos::body(0, from), "focus": Pos::body(0, to)})).unwrap();
            s.run("text.delete", &json!({})).unwrap();
        }
        s.doc
    };

    // 1. Base deletes 'd' before moved [box]; revised puts [box] at offset 0.
    let base_char = make_moved_box_doc(4, Some((3, 4)));
    let rev_moved = make_moved_box_doc(0, None);
    let (comb_char, _) = combine_docs(&base_char, &rev_moved, "combine-moved-box-char");
    assert_all_revision_indices_valid(&comb_char.doc);
    let out_p = comb_char.doc.body[0].as_para().unwrap();
    let obj_len = wordcraft_doc::para::OBJ.len_utf8();
    assert!(out_p.props_of_char(0).del.is_none(), "moved live text box must not be marked deleted");
    assert_eq!(out_p.props_of_char(obj_len + 3).del, Some(0), "only 'd' must inherit base deletion");
    for off in [obj_len, obj_len + 1, obj_len + 2, obj_len + 4, obj_len + 5, obj_len + 6, obj_len + 7] {
        assert!(out_p.props_of_char(off).del.is_none(), "byte {off} must stay live");
    }
    assert_eq!(accept_all_text(&comb_char.doc, StoryRef::Body), "abcefgh");
    assert_eq!(reject_all_text(&comb_char.doc, StoryRef::Body), "abcdefgh");

    // 2. Base deletes [box] itself; revised moves [box] to offset 0 live.
    let base_obj = make_moved_box_doc(4, Some((4, 4 + obj_len)));
    let (comb_obj, _) = combine_docs(&base_obj, &rev_moved, "combine-moved-box-obj");
    assert_all_revision_indices_valid(&comb_obj.doc);
    let out_obj_p = comb_obj.doc.body[0].as_para().unwrap();
    assert_eq!(out_obj_p.props_of_char(0).del, Some(0), "moved deleted text box must stay deleted");
    for off in obj_len..out_obj_p.len() {
        assert!(out_obj_p.props_of_char(off).del.is_none(), "letter at {off} must stay live");
    }
    let mut acc_obj = Session::new(comb_obj.doc.clone());
    acc_obj.run("review.acceptAll", &json!({})).unwrap();
    assert!(acc_obj.doc.body[0].as_para().unwrap().objects.is_empty());
    assert_eq!(acc_obj.doc.plain_text(StoryRef::Body), "abcdefgh");
    let mut rej_obj = Session::new(comb_obj.doc.clone());
    rej_obj.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(rej_obj.doc.body[0].as_para().unwrap().objects.len(), 1);
    assert_eq!(rej_obj.doc.plain_text(StoryRef::Body), "abcdefgh");
}

#[test]
fn combine_whitespace_folding_does_not_bleed_base_deletion_into_extra_revised_whitespace() {
    let run_combine_nowsp = |orig: &Document, rev: &Document, tag: &str| {
        let rev_path = save_temp_docx(rev, tag);
        let mut s = Session::new(orig.clone());
        s.run("review.combine", &json!({"path": rev_path.to_string_lossy(), "author": "Combine Study", "showIn": "new", "whiteSpace": false}))
            .unwrap();
        let _ = std::fs::remove_file(&rev_path);
        assert_all_revision_indices_valid(&s.doc);
        s.doc
    };

    // 1. Interior extra spaces in revised (`a b` with `b` deleted vs `a   b`).
    let base_mid = doc_with_deleted_text("a b", "b");
    let rev_mid = Document::from_text("a   b");
    let out_mid = run_combine_nowsp(&base_mid, &rev_mid, "combine-wsp-mid");
    assert_eq!(accept_all_text(&out_mid, StoryRef::Body), "a   ");
    assert_eq!(reject_all_text(&out_mid, StoryRef::Body), "a   b");

    // 2. Leading and trailing extra spaces in revised (`b` deleted vs `  b  `).
    let base_edge = doc_with_deleted_text("b", "b");
    let rev_edge = Document::from_text("  b  ");
    let out_edge = run_combine_nowsp(&base_edge, &rev_edge, "combine-wsp-edge");
    assert_eq!(accept_all_text(&out_edge, StoryRef::Body), "    ");
    assert_eq!(reject_all_text(&out_edge, StoryRef::Body), "  b  ");

    // 3. word_diff emit_same_multi with extra interior tab (`a\tb old` with `b` deleted vs `a\t\tb new`).
    let base_tab = doc_with_deleted_text("a\tb old", "b");
    let rev_tab = Document::from_text("a\t\tb new");
    let out_tab = run_combine_nowsp(&base_tab, &rev_tab, "combine-wsp-tab");
    assert_eq!(accept_all_text(&out_tab, StoryRef::Body), "a\t\t new");
    assert_eq!(reject_all_text(&out_tab, StoryRef::Body), "a\t\tb old");
}

#[test]
fn combine_reshaped_matched_table_preserves_base_pending_deletions() {
    let make_cell = |text: &str, del_prefix: Option<&str>, span: u32| {
        let mut p = Paragraph::new();
        if let Some(pref) = del_prefix {
            p.insert_text(0, pref, &CharProps { del: Some(0), ..Default::default() }).unwrap();
            let tail = text.strip_prefix(pref).unwrap_or("");
            p.insert_text(pref.len(), tail, &CharProps::default()).unwrap();
        } else {
            p.insert_text(0, text, &CharProps::default()).unwrap();
        }
        let mut cell = wordcraft_doc::table::Cell::empty();
        cell.props.span = span;
        cell.blocks = vec![para_block(p)];
        cell
    };

    // 1. 2x1 table (`draft A` / `B`) vs reshaped 1x2 table (`draft A` | `B`).
    let mut base_2x1 = Document::new();
    base_2x1.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let tbl_2x1 = wordcraft_doc::table::Table {
        grid: vec![200.0],
        rows: vec![
            wordcraft_doc::table::Row { cells: vec![make_cell("draft A", Some("draft "), 1)], ..Default::default() },
            wordcraft_doc::table::Row { cells: vec![make_cell("B", None, 1)], ..Default::default() },
        ],
        ..Default::default()
    };
    base_2x1.body = vec![Arc::new(Block::Table(tbl_2x1)), para_block(Paragraph::new())];

    let mut rev_1x2 = Document::new();
    let tbl_1x2 = wordcraft_doc::table::Table {
        grid: vec![100.0, 100.0],
        rows: vec![wordcraft_doc::table::Row { cells: vec![make_cell("draft A", None, 1), make_cell("B", None, 1)], ..Default::default() }],
        ..Default::default()
    };
    rev_1x2.body = vec![Arc::new(Block::Table(tbl_1x2)), para_block(Paragraph::new())];

    let (comb_reshape, _) = combine_docs(&base_2x1, &rev_1x2, "combine-tbl-reshape");
    assert_all_revision_indices_valid(&comb_reshape.doc);
    let out_tbl = comb_reshape.doc.body[0].as_table().unwrap();
    assert_eq!(out_tbl.rows.len(), 1);
    assert_eq!(out_tbl.rows[0].cells.len(), 2);
    assert_eq!(out_tbl.rows[0].cells[0].blocks[0].as_para().unwrap().props_of_char(0).del, Some(0));
    assert_eq!(comb_reshape.doc.revisions[0].author, "Prior Author");
    assert_eq!(accept_all_text(&comb_reshape.doc, StoryRef::Body).trim(), "A\tB");
    assert_eq!(reject_all_text(&comb_reshape.doc, StoryRef::Body).trim(), "draft A\tB");

    // 2. Re-gridded widened cell (`grid: [200]`, `span: 1` vs `grid: [100, 100]`, `span: 2`).
    let mut base_grid = Document::new();
    base_grid.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let tbl_g1 = wordcraft_doc::table::Table {
        grid: vec![200.0],
        rows: vec![wordcraft_doc::table::Row { cells: vec![make_cell("draft leaf", Some("draft "), 1)], ..Default::default() }],
        ..Default::default()
    };
    base_grid.body = vec![Arc::new(Block::Table(tbl_g1)), para_block(Paragraph::new())];

    let mut rev_grid = Document::new();
    let tbl_g2 = wordcraft_doc::table::Table {
        grid: vec![100.0, 100.0],
        rows: vec![wordcraft_doc::table::Row { cells: vec![make_cell("draft leaf", None, 2)], ..Default::default() }],
        ..Default::default()
    };
    rev_grid.body = vec![Arc::new(Block::Table(tbl_g2)), para_block(Paragraph::new())];

    let (comb_grid, _) = combine_docs(&base_grid, &rev_grid, "combine-tbl-regrid");
    assert_all_revision_indices_valid(&comb_grid.doc);
    let out_g = comb_grid.doc.body[0].as_table().unwrap();
    assert_eq!(out_g.grid.len(), 2);
    assert_eq!(out_g.rows[0].cells[0].span(), 2);
    assert_eq!(out_g.rows[0].cells[0].blocks[0].as_para().unwrap().props_of_char(0).del, Some(0));
    assert_eq!(accept_all_text(&comb_grid.doc, StoryRef::Body).trim(), "leaf");
    assert_eq!(reject_all_text(&comb_grid.doc, StoryRef::Body).trim(), "draft leaf");
}

#[test]
fn combine_matched_para_character_diff_keeps_pending_deleted_match_between_object_edits() {
    let solid_png = |rgba: [u8; 4]| {
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba(rgba));
        wordcraft_geom::picture::encode_format(&image::DynamicImage::ImageRgba8(img), image::ImageFormat::Png).unwrap()
    };
    let make_img_doc = |png: Vec<u8>, del_mid: bool| {
        let mut d = Document::new();
        if del_mid {
            d.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
        }
        let k = d.add_media(png, "png");
        let img = || InlineObject::Image {
            media: k.clone(),
            w: 16.0,
            h: 16.0,
            alt: "img".into(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        };
        let mut p = Paragraph::new();
        p.insert_object(0, img(), &CharProps::default()).unwrap();
        let x_off = p.len();
        p.insert_text(x_off, "x", &CharProps { del: del_mid.then_some(0), ..Default::default() }).unwrap();
        let end_off = p.len();
        p.insert_object(end_off, img(), &CharProps::default()).unwrap();
        d.body = vec![para_block(p)];
        d
    };

    let red_png = solid_png([220, 20, 20, 255]);
    let blue_png = solid_png([20, 40, 220, 255]);
    let base = make_img_doc(red_png.clone(), true);
    let rev = make_img_doc(blue_png.clone(), false);

    let (combined, _) = combine_docs_at_level(&base, &rev, "character", "combine-char-noise-obj");
    assert_all_revision_indices_valid(&combined.doc);
    let p = combined.doc.body[0].as_para().unwrap();
    let x_pos = p.text.find('x').expect("single deleted 'x' must stay in output");
    assert_eq!(p.props_of_char(x_pos).del, Some(0));
    assert!(p.props_of_char(x_pos).ins.is_none());

    let mut acc = Session::new(combined.doc.clone());
    acc.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(acc.doc.plain_text(StoryRef::Body), "");
    assert_eq!(acc.doc.body[0].as_para().unwrap().objects.len(), 2);

    let mut rej = Session::new(combined.doc.clone());
    rej.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(rej.doc.plain_text(StoryRef::Body), "x");
    let rej_p = rej.doc.body[0].as_para().unwrap();
    assert_eq!(rej_p.text, format!("{}x{}", wordcraft_doc::para::OBJ, wordcraft_doc::para::OBJ));
    assert_eq!(rej_p.objects.len(), 2);
}

#[test]
fn combine_replacement_paragraph_does_not_inherit_base_mark_del_from_punctuation_match() {
    // 1. Disjoint replacement sharing only trailing '!': "North\nGone!\nSouth" vs "North\nNew!\nSouth".
    let mut base_gone = Document::from_text("North\nGone!\nSouth");
    base_gone.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let p1 = base_gone.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap();
    let len1 = p1.len();
    p1.format(0, len1, &|c| c.del = Some(0)).unwrap();
    p1.mark.del = Some(0);
    let rev_new = Document::from_text("North\nNew!\nSouth");
    let (comb_gone, _) = combine_docs_at_level(&base_gone, &rev_new, "character", "combine-repl-punct-gone");
    assert_all_revision_indices_valid(&comb_gone.doc);
    assert_eq!(accept_all_text(&comb_gone.doc, StoryRef::Body), "North\nNew!\nSouth");
    assert_eq!(reject_all_text(&comb_gone.doc, StoryRef::Body), "North\nGone!\nSouth");

    // 2. Live text with only mark.del = Some(0) replaced by unrelated text sharing '!'.
    let mut base_mark_only = Document::from_text("North\nOld!\nSouth");
    base_mark_only.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    base_mark_only.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap().mark.del = Some(0);
    let (comb_mark, _) = combine_docs_at_level(&base_mark_only, &rev_new, "character", "combine-repl-punct-mark");
    assert_all_revision_indices_valid(&comb_mark.doc);
    assert_eq!(accept_all_text(&comb_mark.doc, StoryRef::Body), "North\nNew!\nSouth");
    assert_eq!(reject_all_text(&comb_mark.doc, StoryRef::Body), "North\nOld!\nSouth");

    // 3. Control: substantive in-place edit keeps base mark.del.
    let mut base_edit = Document::from_text("North\nHello world\nSouth");
    base_edit.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let pe = base_edit.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap();
    let world_off = pe.text.find("world").unwrap();
    pe.format(world_off, world_off + "world".len(), &|c| c.del = Some(0)).unwrap();
    pe.mark.del = Some(0);
    let rev_edit = Document::from_text("North\nHello brave world\nSouth");
    let (comb_edit, _) = combine_docs_at_level(&base_edit, &rev_edit, "character", "combine-repl-substantive-mark");
    assert_all_revision_indices_valid(&comb_edit.doc);
    assert_eq!(accept_all_text(&comb_edit.doc, StoryRef::Body), "North\nHello brave South");
    assert_eq!(reject_all_text(&comb_edit.doc, StoryRef::Body), "North\nHello world\nSouth");
}

fn cell_table_doc(blocks: Vec<Paragraph>) -> Document {
    let mut d = Document::new();
    d.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let mut cell = wordcraft_doc::table::Cell::empty();
    cell.blocks = blocks.into_iter().map(para_block).collect();
    let tbl = wordcraft_doc::table::Table {
        grid: vec![200.0],
        rows: vec![wordcraft_doc::table::Row { cells: vec![cell], ..Default::default() }],
        ..Default::default()
    };
    d.body = vec![Arc::new(Block::Table(tbl)), para_block(Paragraph::new())];
    d
}

fn plain_para(text: &str) -> Paragraph {
    let mut p = Paragraph::new();
    p.insert_text(0, text, &CharProps::default()).unwrap();
    p
}

#[test]
fn combine_positional_table_cell_with_merged_paragraphs_keeps_base_deletion() {
    let mut first = Paragraph::new();
    first.insert_text(0, "draft ", &CharProps { del: Some(0), ..Default::default() }).unwrap();
    first.insert_text(6, "A", &CharProps::default()).unwrap();
    let base = cell_table_doc(vec![first, plain_para("B")]);
    let rev = cell_table_doc(vec![plain_para("draft A\tB")]);
    let (comb, _) = combine_docs(&base, &rev, "combine-cell-merged-paras");
    assert_all_revision_indices_valid(&comb.doc);
    assert_eq!(accept_all_text(&comb.doc, StoryRef::Body).trim(), "A\tB");
    assert_eq!(reject_all_text(&comb.doc, StoryRef::Body).trim(), "draft A\tB");
}

#[test]
fn combine_partly_deleted_atomic_field_is_not_deleted_whole() {
    let mut bp = plain_para("a");
    bp.insert_text(1, "b", &CharProps { del: Some(0), ..Default::default() }).unwrap();
    bp.insert_text(2, "c", &CharProps::default()).unwrap();
    let base = cell_table_doc(vec![bp]);
    let mut rp = plain_para("a");
    let field = InlineObject::Field { instr: "QUOTE bc".into(), result: "bc".into(), locked: true, dirty: false, code: false, form: String::new() };
    rp.insert_object(1, field, &CharProps::default()).unwrap();
    let rev = cell_table_doc(vec![rp]);
    let (comb, _) = combine_docs(&base, &rev, "combine-partial-field");
    assert_all_revision_indices_valid(&comb.doc);
    assert_eq!(accept_all_text(&comb.doc, StoryRef::Body).trim(), "abc", "live 'c' must survive Accept All");
}

#[test]
fn combine_whole_range_del_ignores_empty_range() {
    assert_eq!(compare::whole_range_del(&(1..1), |_| Some(0)), None);
    assert_eq!(compare::whole_range_del(&(1..3), |_| Some(7)), Some(7));
    assert_eq!(compare::whole_range_del(&(1..3), |p| (p == 1).then_some(7)), None);
}

#[test]
fn combine_replacement_with_mixed_deleted_token_does_not_merge_paragraph() {
    let mut base = Document::from_text("North\nGone shared words\nSouth");
    base.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
    let p1 = base.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap();
    let len1 = p1.len();
    p1.format(0, len1, &|c| c.del = Some(0)).unwrap();
    p1.mark.del = Some(0);
    let rev = doc_with_deleted_text("North\nnew shared words\nSouth", "n");
    let (comb, _) = combine_docs(&base, &rev, "combine-mixed-token");
    assert_all_revision_indices_valid(&comb.doc);
    assert_eq!(accept_all_text(&comb.doc, StoryRef::Body), "North\new shared words\nSouth");
    assert_eq!(reject_all_text(&comb.doc, StoryRef::Body), "North\nGone shared words\nSouth");
}

#[test]
fn combine_pending_deleted_object_after_kept_match_is_removed_on_reject() {
    let make = |rgba: [u8; 4], obj_first: bool| {
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba(rgba));
        let bytes = wordcraft_geom::picture::encode_format(&image::DynamicImage::ImageRgba8(img), image::ImageFormat::Png).unwrap();
        let mut d = Document::new();
        d.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Prior Author", "2026-10-15T09:30:00Z"));
        let media = d.add_media(bytes, "png");
        let obj = InlineObject::Image {
            media,
            w: 16.0,
            h: 16.0,
            alt: "img".into(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        };
        let mut p = Paragraph::new();
        if obj_first {
            p.insert_object(0, obj, &CharProps::default()).unwrap();
            p.insert_text(wordcraft_doc::para::OBJ.len_utf8(), "x", &CharProps::default()).unwrap();
        } else {
            p.insert_text(0, "x", &CharProps::default()).unwrap();
            p.insert_object(1, obj, &CharProps { del: Some(0), ..Default::default() }).unwrap();
        }
        d.body = vec![para_block(p)];
        d
    };
    let (comb, _) = combine_docs(&make([220, 20, 20, 255], true), &make([20, 40, 220, 255], false), "combine-split-repl-obj");
    assert_all_revision_indices_valid(&comb.doc);
    let mut rej = Session::new(comb.doc.clone());
    rej.run("review.rejectAll", &json!({})).unwrap();
    let rp = rej.doc.body[0].as_para().unwrap();
    assert_eq!(rp.objects.len(), 1, "only the original [red] object may be restored");
    assert!(rp.text.starts_with(wordcraft_doc::para::OBJ));
}
