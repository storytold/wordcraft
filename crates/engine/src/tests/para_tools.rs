//! Advanced paragraph tools (#5043): conversion and cleanup over the selection or the whole
//! document, one undo step, Track Changes respected.

use serde_json::json;
use wordcraft_doc::{InlineObject, Path, Pos, RevisionKind, SectionProps, StoryRef};

use crate::Session;

fn s() -> Session {
    Session::new(wordcraft_doc::Document::new())
}

fn run(s: &mut Session, id: &str, v: serde_json::Value) {
    s.run(id, &v).unwrap_or_else(|e| panic!("{id}: {e}"));
}

fn text(s: &Session) -> String {
    s.doc.plain_text(StoryRef::Body)
}

/// Select the whole document (Mod+A's command).
fn select_all(s: &mut Session) {
    run(s, "select.all", json!({}));
}

/// One paragraph with `\n` as manual line breaks, typed as text.
fn type_breaks(s: &mut Session, t: &str) {
    run(s, "text.insert", json!({"text": t}));
}

#[test]
fn line_breaks_become_paragraphs() {
    let mut s = s();
    type_breaks(&mut s, "one\ntwo\nthree");
    assert_eq!(s.doc.para_paths(StoryRef::Body).len(), 1);
    select_all(&mut s);
    run(&mut s, "para.convertBreaks", json!({"scope": "all"}));
    assert_eq!(text(&s), "one\ntwo\nthree", "the breaks are paragraph marks, not text");
    assert_eq!(s.doc.para_paths(StoryRef::Body).len(), 3);
    // One undo step brings the manual line breaks back.
    assert!(s.undo());
    let p0 = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(p0.text, "one\ntwo\nthree", "back to one paragraph with its breaks");
}

#[test]
fn blank_paragraphs_go_in_between() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "a\nb\nc"}));
    select_all(&mut s);
    run(&mut s, "para.blankBetween", json!({"scope": "all"}));
    assert_eq!(text(&s), "a\n\nb\n\nc");
}

#[test]
fn blank_paragraphs_go_after_too() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "a\nb\nc"}));
    select_all(&mut s);
    run(&mut s, "para.blankBetween", json!({"scope": "all", "after": true}));
    assert_eq!(text(&s), "a\n\nb\n\nc\n");
}

#[test]
fn separate_paragraphs_blanks_after_every_one() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "a\nb\nc"}));
    select_all(&mut s);
    run(&mut s, "para.separateParagraphs", json!({"scope": "all"}));
    assert_eq!(text(&s), "a\n\nb\n\nc\n");
}

#[test]
fn blank_paragraphs_are_deleted() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "a\n\nb\n\n\nc"}));
    select_all(&mut s);
    run(&mut s, "para.removeBlank", json!({"scope": "all"}));
    assert_eq!(text(&s), "a\nb\nc");
}

#[test]
fn a_section_break_paragraph_stays() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "a\nb"}));
    // The second paragraph carries a section break and is emptied: removing it would drop the
    // section, so it stays.
    let second = Path::top(1);
    let p = s.doc.para_mut(StoryRef::Body, &second).unwrap();
    p.text.clear();
    p.runs.clear();
    p.section = Some(Box::new(SectionProps::default()));
    p.touch();
    select_all(&mut s);
    run(&mut s, "para.removeBlank", json!({"scope": "all"}));
    assert_eq!(s.doc.para_paths(StoryRef::Body).len(), 2, "the section-break paragraph stays");
}

#[test]
fn leading_spaces_are_removed() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "  a\nb\n   c"}));
    select_all(&mut s);
    run(&mut s, "para.trimLeadingSpaces", json!({"scope": "all"}));
    assert_eq!(text(&s), "a\nb\nc");
}

#[test]
fn extra_spaces_collapse_to_one() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "a  b c   d \n e"}));
    select_all(&mut s);
    run(&mut s, "para.removeExtraSpaces", json!({"scope": "all"}));
    assert_eq!(text(&s), "a b c d \n e", "inner runs collapse; the leading spaces of the second paragraph stay");
}

#[test]
fn a_space_run_at_the_end_collapses() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "a  "}));
    select_all(&mut s);
    run(&mut s, "para.removeExtraSpaces", json!({"scope": "all"}));
    assert_eq!(text(&s), "a ");
}

#[test]
fn extra_spaces_collapse_without_removing_tabs_or_page_breaks() {
    use wordcraft_doc::para::PAGE_BREAK;

    let mut s = s();
    run(&mut s, "document.setText", json!({"text": format!("a  \t  b  {PAGE_BREAK}  c\t  ")}));
    select_all(&mut s);
    run(&mut s, "para.removeExtraSpaces", json!({"scope": "all"}));
    assert_eq!(text(&s), format!("a \t b {PAGE_BREAK} c\t "), "only repeated spaces collapse");
}

#[test]
fn indented_spaces_become_an_indent() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "   a\nb"}));
    select_all(&mut s);
    run(&mut s, "para.spacesToIndent", json!({"scope": "all"}));
    assert_eq!(text(&s), "a\nb");
    let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(p.props.indent_first, Some(216.0), "three spaces are 3 x 72 pt");
    assert_eq!(s.doc.para(StoryRef::Body, &Path::top(1)).unwrap().props.indent_first, None, "b has no spaces");
}

#[test]
fn spaces_to_indent_keeps_spaces_the_indent_limit_cannot_represent() {
    let mut many = s();
    run(&mut many, "document.setText", json!({"text": format!("{}a", " ".repeat(24))}));
    select_all(&mut many);
    run(&mut many, "para.spacesToIndent", json!({"scope": "all"}));
    assert_eq!(text(&many), "  a", "22 spaces fit in the 1584 pt maximum; two stay as text");
    assert_eq!(many.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props.indent_first, Some(1584.0));

    let mut nearly_full = s();
    run(&mut nearly_full, "document.setText", json!({"text": "  a"}));
    run(&mut nearly_full, "para.indents", json!({"firstLine": 1548.0}));
    select_all(&mut nearly_full);
    run(&mut nearly_full, "para.spacesToIndent", json!({"scope": "all"}));
    assert_eq!(text(&nearly_full), "  a", "less than 72 pt of room cannot replace one space");
    assert_eq!(nearly_full.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props.indent_first, Some(1548.0));
}

#[test]
fn indents_become_leading_spaces() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "a"}));
    run(&mut s, "para.indents", json!({"left": 72.0, "firstLine": 144.0}));
    select_all(&mut s);
    run(&mut s, "para.indentToSpaces", json!({"scope": "all"}));
    assert_eq!(text(&s), "   a", "72 + 144 pt become three spaces");
    let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!((p.props.indent_left, p.props.indent_first), (Some(0.0), Some(0.0)));
}

#[test]
fn a_hanging_indent_that_sums_to_zero_is_still_removed() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "a"}));
    run(&mut s, "para.indents", json!({"left": 72.0, "firstLine": -72.0}));
    select_all(&mut s);
    run(&mut s, "para.indentToSpaces", json!({"scope": "all"}));
    assert_eq!(text(&s), "a", "the cancelling indents need no leading spaces");
    let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!((p.props.indent_left, p.props.indent_first), (Some(0.0), Some(0.0)));

    let mut tracked = Session::new(wordcraft_doc::Document::new());
    run(&mut tracked, "document.setText", json!({"text": "a"}));
    run(&mut tracked, "para.indents", json!({"left": 72.0, "firstLine": -72.0}));
    run(&mut tracked, "review.trackChanges", json!({"value": true}));
    select_all(&mut tracked);
    run(&mut tracked, "para.indentToSpaces", json!({"scope": "all"}));
    assert!(!tracked.doc.revisions.iter().any(|r| r.kind == RevisionKind::Insert), "no inserted text means no insert revision");
    assert!(tracked.doc.revisions.iter().any(|r| r.kind == RevisionKind::Format), "the removed hanging indent is tracked as formatting");
}

#[test]
fn cleanup_keeps_fields_footnote_anchors_and_mixed_formatting() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "aa  bb  "}));
    s.sel = crate::Selection { anchor: Pos::body(0, 4), focus: Pos::body(0, 6) };
    run(&mut s, "format.bold", json!({"value": true}));
    s.sel = crate::Selection::caret(s.doc.end_of(StoryRef::Body));
    run(&mut s, "insert.field", json!({"instr": "AUTHOR", "result": "Ada"}));
    let note = s.run("references.footnote", &json!({"text": "keep this note"})).unwrap()["id"].as_u64().unwrap() as u32;
    s.sel = crate::Selection::caret(s.doc.end_of(StoryRef::Body));
    run(&mut s, "text.insert", json!({"text": "  tail"}));

    select_all(&mut s);
    run(&mut s, "para.removeExtraSpaces", json!({"scope": "all"}));

    let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!((p.props_of_char(3).bold, p.props_of_char(4).bold), (Some(true), Some(true)), "the bold run moved but kept its formatting");
    assert!(p.object_offsets().iter().any(|off| matches!(p.object_at(*off), Some(InlineObject::Field { .. }))), "the field stays");
    assert!(p.object_offsets().iter().any(|off| matches!(p.object_at(*off), Some(InlineObject::NoteRef { .. }))), "the footnote anchor stays");
    assert!(s.doc.parts.contains_key(&note), "the anchored footnote story stays");
}

#[test]
fn cleanup_inside_a_table_keeps_the_table_and_its_cell() {
    let mut s = s();
    run(&mut s, "insert.table", json!({"rows": 1, "cols": 1}));
    run(&mut s, "text.insert", json!({"text": "a  b"}));
    select_all(&mut s);
    run(&mut s, "para.removeExtraSpaces", json!({"scope": "all"}));
    let table = s.doc.body.iter().find_map(|block| block.as_table()).expect("the table stays");
    let cell = table.rows[0].cells[0].blocks.iter().find_map(|block| block.as_para()).expect("the cell paragraph stays");
    assert_eq!(cell.text, "a b");
}

#[test]
fn whole_document_scope_from_a_table_cell_reaches_the_body() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "body  text"}));
    s.sel = crate::Selection::caret(s.doc.end_of(StoryRef::Body));
    run(&mut s, "insert.table", json!({"rows": 1, "cols": 2}));
    let table_index = s.doc.body.iter().position(|block| block.as_table().is_some()).expect("the table was inserted") as u32;
    s.sel = crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![table_index, 0, 0, 0]), off: 0 });
    run(&mut s, "text.insert", json!({"text": "cell  text"}));
    assert!(s.sel.focus.path.depth() > 0, "the caret is inside the table");
    run(&mut s, "para.removeExtraSpaces", json!({"scope": "all"}));
    assert!(text(&s).contains("body text"), "body text outside the table was cleaned too: {}", text(&s));
    let table = s.doc.body.iter().find_map(|block| block.as_table()).expect("the table stays");
    let cell = table.rows[0].cells[0].blocks.iter().find_map(|block| block.as_para()).expect("the cell stays");
    assert_eq!(cell.text, "cell text");
}

#[test]
fn paragraph_tools_refuse_content_locked_controls() {
    for (text, command) in [("a  b", "para.removeExtraSpaces"), ("a\nb", "para.convertBreaks")] {
        let mut s = s();
        type_breaks(&mut s, text);
        select_all(&mut s);
        run(&mut s, "developer.richText", json!({"tag": "locked"}));
        run(&mut s, "developer.properties", json!({"control": "locked", "lockEdit": true}));
        select_all(&mut s);
        let before = s.doc.clone();
        let error = s.run(command, &json!({"scope": "all"})).unwrap_err();
        assert!(error.to_string().contains("can't be edited"), "{command}: {error}");
        assert_eq!(s.doc, before, "{command} changed locked content");
    }
}

#[test]
fn line_breaks_are_removed() {
    let mut s = s();
    type_breaks(&mut s, "one\ntwo\nthree");
    select_all(&mut s);
    run(&mut s, "para.removeLineBreaks", json!({"scope": "all"}));
    assert_eq!(text(&s), "onetwothree");
}

#[test]
fn the_selection_is_the_scope() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "a  b\nc  d"}));
    // Only the first paragraph: select from its start to its end.
    s.sel = crate::Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 4) };
    run(&mut s, "para.removeExtraSpaces", json!({}));
    assert_eq!(text(&s), "a b\nc  d", "the second paragraph is untouched");
}

#[test]
fn structural_tools_do_not_cross_the_selection() {
    let mut breaks = s();
    type_breaks(&mut breaks, "one\ntwo");
    run(&mut breaks, "text.newParagraph", json!({}));
    run(&mut breaks, "text.insert", json!({"text": "outside"}));
    breaks.sel = crate::Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 7) };
    run(&mut breaks, "para.convertBreaks", json!({}));
    let last = breaks.doc.para_paths(StoryRef::Body).last().cloned().unwrap();
    assert_eq!(breaks.doc.para(StoryRef::Body, &last).unwrap().text, "outside");

    let mut between = s();
    run(&mut between, "document.setText", json!({"text": "a\nb\nc"}));
    between.sel = crate::Selection { anchor: Pos::body(0, 0), focus: Pos::body(1, 1) };
    run(&mut between, "para.blankBetween", json!({}));
    assert_eq!(text(&between), "a\n\nb\nc", "only a and b get a blank between them");

    let mut separate = s();
    run(&mut separate, "document.setText", json!({"text": "a\nb\nc"}));
    separate.sel = crate::Selection { anchor: Pos::body(0, 0), focus: Pos::body(1, 1) };
    run(&mut separate, "para.separateParagraphs", json!({}));
    assert_eq!(text(&separate), "a\n\nb\n\nc", "the blank after b stays before the unselected c");

    let mut blank = s();
    run(&mut blank, "document.setText", json!({"text": "a\n\nb\n\nc"}));
    blank.sel = crate::Selection::caret(Pos::body(1, 0));
    run(&mut blank, "para.removeBlank", json!({}));
    assert_eq!(text(&blank), "a\nb\n\nc", "the other blank paragraph is outside the selection");
}

#[test]
fn indent_space_conversions_are_reversible_track_changes() {
    let mut to_indent = s();
    run(&mut to_indent, "document.setText", json!({"text": "  a"}));
    run(&mut to_indent, "review.trackChanges", json!({"value": true}));
    select_all(&mut to_indent);
    run(&mut to_indent, "para.spacesToIndent", json!({"scope": "all"}));
    assert_eq!(to_indent.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props.indent_first, Some(144.0));
    run(&mut to_indent, "review.rejectAll", json!({}));
    let p = to_indent.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!((p.text.as_str(), p.props.indent_first), ("  a", None));

    let mut to_spaces = s();
    run(&mut to_spaces, "document.setText", json!({"text": "a"}));
    run(&mut to_spaces, "para.indents", json!({"firstLine": 144.0}));
    run(&mut to_spaces, "review.trackChanges", json!({"value": true}));
    select_all(&mut to_spaces);
    run(&mut to_spaces, "para.indentToSpaces", json!({"scope": "all"}));
    run(&mut to_spaces, "review.rejectAll", json!({}));
    let p = to_spaces.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!((p.text.as_str(), p.props.indent_first), ("a", Some(144.0)));

    let mut accepted = s();
    run(&mut accepted, "document.setText", json!({"text": "a"}));
    run(&mut accepted, "para.indents", json!({"firstLine": 144.0}));
    run(&mut accepted, "review.trackChanges", json!({"value": true}));
    select_all(&mut accepted);
    run(&mut accepted, "para.indentToSpaces", json!({"scope": "all"}));
    run(&mut accepted, "review.acceptAll", json!({}));
    let p = accepted.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!((p.text.as_str(), p.props.indent_first), ("  a", Some(0.0)));
}

#[test]
fn indent_to_spaces_does_not_inherit_revision_marks() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "a"}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    s.sel = crate::Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 1) };
    run(&mut s, "format.bold", json!({"value": true}));
    run(&mut s, "text.delete", json!({}));
    run(&mut s, "review.trackChanges", json!({"value": false}));
    run(&mut s, "para.indents", json!({"firstLine": 72.0}));
    select_all(&mut s);
    run(&mut s, "para.indentToSpaces", json!({"scope": "all"}));
    let space = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props_of_char(0);
    assert_eq!((space.ins, space.del, space.fmt_change.as_ref().map(|_| ())), (None, None, None));
}

#[test]
fn converting_too_many_line_breaks_is_atomic() {
    let original = format!("{}end", "x\n".repeat(10_001));
    let mut s = s();
    type_breaks(&mut s, &original);
    select_all(&mut s);
    let before = s.doc.clone();
    let error = s.run("para.convertBreaks", &json!({"scope": "all"})).unwrap_err();
    assert!(error.to_string().contains("at most"), "{error}");
    assert_eq!(s.doc, before, "the refused conversion is all-or-nothing");
}

#[test]
fn repeating_a_tracked_deletion_creates_no_empty_revision() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "  a"}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    select_all(&mut s);
    run(&mut s, "para.trimLeadingSpaces", json!({"scope": "all"}));
    let revisions = s.doc.revisions.len();
    run(&mut s, "para.trimLeadingSpaces", json!({"scope": "all"}));
    assert_eq!(s.doc.revisions.len(), revisions, "already-deleted spaces create no revision");
}

#[test]
fn deletions_are_recorded_under_track_changes() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "a  b\n c"}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    select_all(&mut s);
    run(&mut s, "para.trimLeadingSpaces", json!({"scope": "all"}));
    // The text stays marked deleted, not gone, as Word records the deletion.
    assert_eq!(text(&s), "a  b\n c", "tracked deletions keep their text");
    assert!(s.doc.revisions.iter().any(|r| r.kind == RevisionKind::Delete));
    run(&mut s, "review.acceptAll", json!({}));
    assert_eq!(text(&s), "a  b\nc", "accepting removes the leading space");
}

/// Tracked-delete the bytes `a..b` of the first body paragraph (Track Changes must be on).
fn track_delete_in_first(s: &mut Session, a: usize, b: usize) {
    let path = s.doc.para_paths(StoryRef::Body)[0].clone();
    let at = |off: usize| Pos { story: StoryRef::Body, path: path.clone(), off };
    crate::cmd::track_delete(s, &at(a), &at(b)).expect("tracked delete");
}

fn first_indent(s: &Session) -> Option<f32> {
    let path = s.doc.para_paths(StoryRef::Body)[0].clone();
    s.doc.para(StoryRef::Body, &path).expect("paragraph").props.indent_first
}

fn first_deleted(s: &Session, off: usize) -> bool {
    let path = s.doc.para_paths(StoryRef::Body)[0].clone();
    s.doc.para(StoryRef::Body, &path).expect("paragraph").props_of_char(off).del.is_some()
}

#[test]
fn remove_extra_spaces_skips_tracked_deleted_spaces() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "a  b"}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    track_delete_in_first(&mut s, 2, 3); // the second space is already deleted
    select_all(&mut s);
    run(&mut s, "para.removeExtraSpaces", json!({"scope": "all"}));
    run(&mut s, "review.acceptAll", json!({}));
    assert_eq!(text(&s), "a b", "the one live space survives");

    // Three spaces, the middle one already deleted: of the two live ones the last is kept.
    let mut s = self::s();
    run(&mut s, "document.setText", json!({"text": "a   b"}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    track_delete_in_first(&mut s, 2, 3);
    select_all(&mut s);
    run(&mut s, "para.removeExtraSpaces", json!({"scope": "all"}));
    assert!(first_deleted(&s, 1) && first_deleted(&s, 2), "the first and the already deleted space are deleted");
    assert!(!first_deleted(&s, 3), "the last live space stays");
}

#[test]
fn spaces_to_indent_twice_does_not_count_deleted_spaces_again() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "  x"}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    select_all(&mut s);
    run(&mut s, "para.spacesToIndent", json!({"scope": "all"}));
    assert_eq!(first_indent(&s), Some(144.0));
    run(&mut s, "para.spacesToIndent", json!({"scope": "all"}));
    assert_eq!(first_indent(&s), Some(144.0), "the deleted spaces are not indented a second time");
}

#[test]
fn convert_breaks_leaves_a_tracked_deleted_break_alone() {
    let mut s = s();
    type_breaks(&mut s, "a\nb\nc");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    track_delete_in_first(&mut s, 1, 2);
    select_all(&mut s);
    run(&mut s, "para.convertBreaks", json!({"scope": "all"}));
    assert_eq!(s.doc.para_paths(StoryRef::Body).len(), 2, "only the live break becomes a paragraph break");
}

#[test]
fn junk_scope_is_refused() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "a b"}));
    select_all(&mut s);
    let e = s.run("para.removeExtraSpaces", &json!({"scope": "junk"})).unwrap_err();
    assert!(format!("{e}").contains("scope"), "{e}");
    assert_eq!(text(&s), "a b", "the document is unchanged");
}

#[test]
fn too_many_paragraphs_are_refused_before_any_change() {
    let text = "x\n".repeat(15_000);
    let mut s = Session::new(wordcraft_doc::Document::from_text(&text));
    select_all(&mut s);
    let e = s.run("para.blankBetween", &json!({"scope": "all"})).unwrap_err();
    assert!(format!("{e}").contains("at most"), "{e}");
    let kept = s.doc.para_paths(StoryRef::Body).len();
    assert!((15_000..=15_001).contains(&kept), "nothing changed, {kept}");
}

/// Whether each body paragraph shows a list marker, its style's included.
fn listed(s: &Session) -> Vec<bool> {
    let numbered =
        |p: &Path| s.doc.para(StoryRef::Body, p).is_some_and(|x| s.doc.styles.resolve_para(&x.props).numbering.is_some_and(|n| n.num != 0));
    s.doc.para_paths(StoryRef::Body).iter().map(numbered).collect()
}

/// The list each body paragraph is in by its own numbering.
fn list_ids(s: &Session) -> Vec<Option<u32>> {
    let own = |p: &Path| s.doc.para(StoryRef::Body, p).and_then(|x| x.props.numbering).map(|n| n.num).filter(|n| *n != 0);
    s.doc.para_paths(StoryRef::Body).iter().map(own).collect()
}

#[test]
fn a_list_skips_the_blank_paragraphs_among_the_selected_text() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("one\n\ntwo"));
    select_all(&mut s);
    run(&mut s, "para.numbering", json!({}));
    assert_eq!(listed(&s), [true, false, true]);
    let ids = list_ids(&s);
    assert_eq!(ids[0], ids[2], "the numbers go on across the blank");
    // The unnumbered blank does not stop the button from switching the list off.
    run(&mut s, "para.numbering", json!({}));
    assert_eq!(listed(&s), [false; 3]);

    run(&mut s, "file.options", json!({"skipBlankListParagraphs": false}));
    run(&mut s, "para.bullets", json!({}));
    assert_eq!(listed(&s), [true; 3], "with the option off, blanks are listed too");
    // Changing the kind of list leaves no old bullet on the blank, nor the list's indent.
    run(&mut s, "file.options", json!({"skipBlankListParagraphs": true}));
    run(&mut s, "para.numbering", json!({}));
    assert_eq!(listed(&s), [true, false, true]);
    assert_eq!(s.doc.para_at(&Pos::body(1, 0)).and_then(|p| p.props.style.clone()), None);
}

#[test]
fn a_selection_of_only_blank_paragraphs_is_numbered() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("\n\nend"));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(2, 0)}));
    run(&mut s, "para.numbering", json!({}));
    assert_eq!(listed(&s), [true, true, false], "the selection stops before the last paragraph");

    // An empty table cell selected as a cell, which looks like a caret.
    let mut s = self::s();
    run(&mut s, "insert.table", json!({"rows": 2, "cols": 2}));
    run(&mut s, "table.selectCell", json!({}));
    assert!(s.cell_range().is_some());
    run(&mut s, "para.numbering", json!({}));
    assert_eq!(listed(&s).iter().filter(|on| **on).count(), 1);
}

#[test]
fn numbering_below_a_numbered_heading_starts_its_own_list() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Heading\nitem"));
    run(&mut s, "list.multilevelPreset", json!({"preset": "headings"}));
    let heading = s.doc.para_at(&Pos::body(0, 0)).and_then(|p| s.doc.styles.resolve_para(&p.props).numbering).map(|n| n.num);
    assert!(heading.is_some(), "the heading is numbered by its style");
    run(&mut s, "caret.set", json!({"pos": Pos::body(1, 0)}));
    run(&mut s, "para.numbering", json!({}));
    let item = list_ids(&s)[1];
    assert!(item.is_some());
    assert_ne!(item, heading, "the item does not take the next heading number");
}

#[test]
fn defining_a_list_linked_to_a_style_leaves_blank_paragraphs_of_that_style_numbered_by_it() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("one\n\ntwo"));
    for path in s.doc.para_paths(StoryRef::Body) {
        s.doc.para_mut(StoryRef::Body, &path).unwrap().props.style = Some("Heading1".into());
    }
    select_all(&mut s);
    run(&mut s, "list.define", json!({"levels": [{"format": "decimal", "text": "%1.", "style": "Heading1"}]}));
    assert_eq!(listed(&s), [true; 3], "the style numbers every paragraph in it");
    let blank = s.doc.para_at(&Pos::body(1, 0)).unwrap();
    assert_eq!(blank.props.numbering, None, "the blank paragraph gets no direct numbering that would override the style");
}

#[test]
fn redefining_a_style_linked_list_in_place_leaves_blank_paragraphs_of_the_style_numbered_by_it() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("one\n\ntwo"));
    for path in s.doc.para_paths(StoryRef::Body) {
        s.doc.para_mut(StoryRef::Body, &path).unwrap().props.style = Some("Heading1".into());
    }
    run(&mut s, "list.multilevelPreset", json!({"preset": "headings"}));
    let blank = s.doc.para_at(&Pos::body(1, 0)).unwrap();
    let num = s.doc.styles.resolve_para(&blank.props).numbering.map(|n| n.num).unwrap();
    assert_ne!(num, 0, "Heading 1 is linked to the list");
    select_all(&mut s);
    run(&mut s, "list.define", json!({"num": num, "levels": [{"format": "upperRoman", "text": "%1."}]}));
    assert_eq!(listed(&s), [true; 3]);
    let blank = s.doc.para_at(&Pos::body(1, 0)).unwrap();
    assert_eq!(blank.props.numbering, None, "the blank paragraph keeps following its style");
}

#[test]
fn defining_a_list_skips_blank_paragraphs_when_enabled() {
    // Define New Bullet
    let mut s = Session::new(wordcraft_doc::Document::from_text("one\n\ntwo"));
    select_all(&mut s);
    run(&mut s, "para.defineBullet", json!({"char": "★"}));
    assert_eq!(listed(&s), [true, false, true]);
    let ids = list_ids(&s);
    assert_eq!(ids[0], ids[2], "the new bullet list covers both text lines");
    run(&mut s, "file.options", json!({"skipBlankListParagraphs": false}));
    run(&mut s, "para.defineBullet", json!({"char": "◆"}));
    assert_eq!(listed(&s), [true; 3]);
    run(&mut s, "file.options", json!({"skipBlankListParagraphs": true}));
    run(&mut s, "para.defineBullet", json!({"char": "★"}));
    assert_eq!(listed(&s), [true, false, true]);
    assert_eq!(s.doc.para_at(&Pos::body(1, 0)).and_then(|p| p.props.style.clone()), None);

    // Define New Bullet collects used levels from listed paragraphs only (blank level 0 excluded).
    let mut s = Session::new(wordcraft_doc::Document::from_text("one\n\ntwo"));
    run(&mut s, "para.numbering", json!({}));
    run(&mut s, "caret.set", json!({"pos": Pos::body(2, 0)}));
    run(&mut s, "para.numbering", json!({}));
    let num = list_ids(&s)[0].unwrap();
    s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 1 });
    s.doc.para_mut(StoryRef::Body, &Path::top(2)).unwrap().props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 1 });
    select_all(&mut s);
    run(&mut s, "para.defineBullet", json!({"char": "★", "bold": true}));
    let new_num = list_ids(&s)[0].unwrap();
    assert_eq!(s.doc.numbering.level(new_num, 0).and_then(|l| l.chr.bold), None);
    assert_eq!(s.doc.numbering.level(new_num, 1).and_then(|l| l.chr.bold), Some(true));

    // Define New Multilevel List (list.define)
    let mut s = Session::new(wordcraft_doc::Document::from_text("one\n\ntwo"));
    select_all(&mut s);
    run(&mut s, "list.define", json!({"levels": [{"format": "decimal", "text": "%1."}]}));
    assert_eq!(listed(&s), [true, false, true]);
    let ids = list_ids(&s);
    assert_eq!(ids[0], ids[2]);
    run(&mut s, "file.options", json!({"skipBlankListParagraphs": false}));
    run(&mut s, "list.define", json!({"levels": [{"format": "upperRoman", "text": "%1."}]}));
    assert_eq!(listed(&s), [true; 3]);
    run(&mut s, "file.options", json!({"skipBlankListParagraphs": true}));
    run(&mut s, "list.define", json!({"levels": [{"format": "decimal", "text": "%1."}]}));
    assert_eq!(listed(&s), [true, false, true]);
    assert_eq!(s.doc.para_at(&Pos::body(1, 0)).and_then(|p| p.props.style.clone()), None);

    // Define New Number Format (para.defineNumber)
    let mut s = Session::new(wordcraft_doc::Document::from_text("one\n\ntwo"));
    select_all(&mut s);
    run(&mut s, "para.defineNumber", json!({"format": "lowerLetter", "text": "%1)"}));
    assert_eq!(listed(&s), [true, false, true]);
    let ids = list_ids(&s);
    assert_eq!(ids[0], ids[2]);
    run(&mut s, "file.options", json!({"skipBlankListParagraphs": false}));
    run(&mut s, "para.defineNumber", json!({"format": "decimal", "text": "%1."}));
    assert_eq!(listed(&s), [true; 3]);
    run(&mut s, "file.options", json!({"skipBlankListParagraphs": true}));
    run(&mut s, "para.defineNumber", json!({"format": "lowerLetter", "text": "%1)"}));
    assert_eq!(listed(&s), [true, false, true]);
    assert_eq!(s.doc.para_at(&Pos::body(1, 0)).and_then(|p| p.props.style.clone()), None);
}

/// Rendered list labels for every body paragraph, using the same effective numbering resolution as layout.
fn body_labels(doc: &wordcraft_doc::Document) -> Vec<Option<String>> {
    let mut counters = wordcraft_doc::numbering::Counters::default();
    doc.para_paths(StoryRef::Body)
        .into_iter()
        .map(|path| {
            let para = doc.para(StoryRef::Body, &path)?;
            let n = para.props.numbering.or_else(|| doc.styles.resolve_para(&para.props).numbering).filter(|n| n.num != 0)?;
            counters.next_label(&doc.numbering, n.num, n.level).map(|(label, _)| label)
        })
        .collect()
}

#[test]
fn restart_numbering_on_sublevel_keeps_parent_level_and_round_trips_docx() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("One\nSub a\nSub b\nSub c\nTwo\nSub next"));
    select_all(&mut s);
    run(&mut s, "para.numbering", json!({}));
    for idx in [1, 2, 3, 5] {
        run(&mut s, "caret.set", json!({"pos": Pos::body(idx, 0)}));
        run(&mut s, "para.listLevel", json!({"level": 1}));
    }
    let before: Vec<Option<&str>> = vec![Some("1."), Some("a."), Some("b."), Some("c."), Some("2."), Some("a.")];
    let got_before = body_labels(&s.doc);
    assert_eq!(got_before.iter().map(Option::as_deref).collect::<Vec<_>>(), before);
    let orig_num = list_ids(&s)[0].unwrap();

    run(&mut s, "caret.set", json!({"pos": Pos::body(2, 0)}));
    run(&mut s, "para.restartNumbering", json!({}));

    let expected: Vec<Option<&str>> = vec![Some("1."), Some("a."), Some("a."), Some("b."), Some("2."), Some("a.")];
    let got_after = body_labels(&s.doc);
    assert_eq!(got_after.iter().map(Option::as_deref).collect::<Vec<_>>(), expected);
    assert_eq!(list_ids(&s)[4], Some(orig_num), "parent level item stays on original list instance");
    let new_num = list_ids(&s)[2].unwrap();
    assert_ne!(new_num, orig_num);
    assert_eq!(s.doc.numbering.num(new_num).unwrap().start_overrides, vec![(1, 1)]);

    // DOCX round-trip must preserve the restarted sublevel and continuing parent level.
    let bytes = wordcraft_docx::write(&s.doc).unwrap();
    let reopened = wordcraft_docx::read(&bytes).unwrap();
    assert_eq!(body_labels(&reopened).iter().map(Option::as_deref).collect::<Vec<_>>(), expected);

    // Outdenting a moved item must continue level 0 as "2.", not reset it to "1.".
    run(&mut s, "caret.set", json!({"pos": Pos::body(3, 0)}));
    run(&mut s, "para.listLevel", json!({"level": 0}));
    assert_eq!(
        body_labels(&s.doc).iter().map(Option::as_deref).collect::<Vec<_>>(),
        vec![Some("1."), Some("a."), Some("a."), Some("2."), Some("3."), Some("a.")]
    );

    // Undo outdent and undo restartNumbering in one step each.
    assert!(s.undo());
    assert!(s.undo());
    assert_eq!(body_labels(&s.doc).iter().map(Option::as_deref).collect::<Vec<_>>(), before);

    // Counter-probe: a deeper level with restart=false keeps counting when level 1 restarts.
    let mut s = Session::new(wordcraft_doc::Document::from_text("Top\nA\nDeep1\nB\nDeep2\nNext"));
    select_all(&mut s);
    run(&mut s, "para.numbering", json!({}));
    let list = list_ids(&s)[0].unwrap();
    let abs = s.doc.numbering.abstract_of(list).unwrap().id;
    std::sync::Arc::make_mut(&mut s.doc.numbering).abstracts.iter_mut().find(|a| a.id == abs).unwrap().levels[2].restart = false;
    for (idx, level) in [(1, 1), (2, 2), (3, 1), (4, 2)] {
        run(&mut s, "caret.set", json!({"pos": Pos::body(idx, 0)}));
        run(&mut s, "para.listLevel", json!({"level": level}));
    }
    assert_eq!(
        body_labels(&s.doc).iter().map(Option::as_deref).collect::<Vec<_>>(),
        vec![Some("1."), Some("a."), Some("i."), Some("b."), Some("ii."), Some("2.")]
    );
    run(&mut s, "caret.set", json!({"pos": Pos::body(3, 0)}));
    run(&mut s, "para.restartNumbering", json!({}));
    assert_eq!(
        body_labels(&s.doc).iter().map(Option::as_deref).collect::<Vec<_>>(),
        vec![Some("1."), Some("a."), Some("i."), Some("a."), Some("ii."), Some("2.")]
    );
}

#[test]
fn restart_numbering_works_for_style_derived_lists_and_round_trips_docx() {
    // 1) Multilevel heading preset (Heading1 / Heading2 numbered through styles).
    let mut s = Session::new(wordcraft_doc::Document::from_text("Ch 1\nSec 1\nSec 2\nBody\nSec 3\nCh 2\nSec 4"));
    for (idx, style) in [(0, "Heading1"), (1, "Heading2"), (2, "Heading2"), (4, "Heading2"), (5, "Heading1"), (6, "Heading2")] {
        s.doc.para_mut(StoryRef::Body, &Path::top(idx)).unwrap().props.style = Some(style.into());
    }
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 0)}));
    run(&mut s, "list.multilevelPreset", json!({"preset": "headings"}));
    assert_eq!(
        body_labels(&s.doc).iter().map(Option::as_deref).collect::<Vec<_>>(),
        vec![Some("1"), Some("1.1"), Some("1.2"), None, Some("1.3"), Some("2"), Some("2.1")]
    );

    run(&mut s, "caret.set", json!({"pos": Pos::body(2, 0)}));
    run(&mut s, "para.restartNumbering", json!({}));
    let expected_sub = vec![Some("1"), Some("1.1"), Some("1.1"), None, Some("1.2"), Some("2"), Some("2.1")];
    assert_eq!(body_labels(&s.doc).iter().map(Option::as_deref).collect::<Vec<_>>(), expected_sub);
    let reopened = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
    assert_eq!(body_labels(&reopened).iter().map(Option::as_deref).collect::<Vec<_>>(), expected_sub);

    // 2) List Number style with no direct numbering on paragraphs.
    let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha\nBeta\nGamma"));
    let list_num = std::sync::Arc::make_mut(&mut s.doc.numbering).add_list(wordcraft_doc::ListKind::Numbered);
    std::sync::Arc::make_mut(&mut s.doc.styles).upsert(wordcraft_doc::Style {
        id: "ListNumber".into(),
        name: "List Number".into(),
        kind: wordcraft_doc::StyleKind::Paragraph,
        para: wordcraft_doc::ParaProps { numbering: Some(wordcraft_doc::props::NumRef { num: list_num, level: 0 }), ..Default::default() },
        ..Default::default()
    });
    for idx in 0..3 {
        s.doc.para_mut(StoryRef::Body, &Path::top(idx)).unwrap().props.style = Some("ListNumber".into());
    }
    assert_eq!(body_labels(&s.doc).iter().map(Option::as_deref).collect::<Vec<_>>(), vec![Some("1."), Some("2."), Some("3.")]);

    run(&mut s, "caret.set", json!({"pos": Pos::body(1, 0)}));
    run(&mut s, "para.restartNumbering", json!({}));
    let expected_list = vec![Some("1."), Some("1."), Some("2.")];
    assert_eq!(body_labels(&s.doc).iter().map(Option::as_deref).collect::<Vec<_>>(), expected_list);
    let reopened = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
    assert_eq!(body_labels(&reopened).iter().map(Option::as_deref).collect::<Vec<_>>(), expected_list);

    // Counter-probe: a List Number paragraph whose numbering was explicitly disabled (num 0) is rejected.
    s.doc.para_mut(StoryRef::Body, &Path::top(2)).unwrap().props.numbering = Some(wordcraft_doc::props::NumRef { num: 0, level: 0 });
    run(&mut s, "caret.set", json!({"pos": Pos::body(2, 0)}));
    assert!(s.run("para.restartNumbering", &json!({})).is_err());
}

#[test]
fn restart_numbering_stops_at_non_empty_paragraph_with_numbering_turned_off() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("one\ntwo\nbreak\nthree"));
    select_all(&mut s);
    run(&mut s, "para.numbering", json!({}));
    let orig_num = list_ids(&s)[0].unwrap();

    // Turning numbering off writes explicit NumRef { num: 0, level: 0 }.
    run(&mut s, "caret.set", json!({"pos": Pos::body(2, 0)}));
    run(&mut s, "para.numbering", json!({}));
    assert_eq!(s.doc.para_at(&Pos::body(2, 0)).unwrap().props.numbering, Some(wordcraft_doc::props::NumRef { num: 0, level: 0 }));

    run(&mut s, "caret.set", json!({"pos": Pos::body(1, 0)}));
    run(&mut s, "para.restartNumbering", json!({}));
    assert_eq!(list_ids(&s)[3], Some(orig_num), "loop must stop at non-empty num=0 paragraph just like None");

    // Visible effect: if numbering is then turned off on "two", "three" continues from "one" as "2.", not "1.".
    run(&mut s, "caret.set", json!({"pos": Pos::body(1, 0)}));
    run(&mut s, "para.numbering", json!({}));
    assert_eq!(body_labels(&s.doc).iter().map(Option::as_deref).collect::<Vec<_>>(), vec![Some("1."), None, None, Some("2.")]);

    // Counter-probe: an empty blank paragraph with num=0 does not stop the loop.
    let mut s = Session::new(wordcraft_doc::Document::from_text("one\ntwo\n\nthree"));
    select_all(&mut s);
    run(&mut s, "para.numbering", json!({}));
    assert_eq!(s.doc.para_at(&Pos::body(2, 0)).unwrap().props.numbering, None);
    s.doc.para_mut(StoryRef::Body, &Path::top(2)).unwrap().props.numbering = Some(wordcraft_doc::props::NumRef { num: 0, level: 0 });
    run(&mut s, "caret.set", json!({"pos": Pos::body(1, 0)}));
    run(&mut s, "para.restartNumbering", json!({}));
    let new_num = list_ids(&s)[1].unwrap();
    assert_eq!(list_ids(&s)[3], Some(new_num), "empty num=0 paragraph does not break the restarted list");
}

#[test]
fn restart_numbering_preserves_style_indents_and_leaves_plain_styles_clean() {
    let para_positions = |doc: &wordcraft_doc::Document, idx: usize| -> (f32, f32, f32) {
        let mut sess = Session::new(doc.clone());
        let layout = sess.layout();
        for pg in &layout.pages {
            for item in &pg.items {
                if let wordcraft_layout::Placed::Lines { story: StoryRef::Body, path, para, l0: 0, .. } = item
                    && *path == Path::top(idx)
                {
                    let label_x = para.label.as_ref().expect("list label").x;
                    let line0_x = para.lines[0].xs[0];
                    let line1_x = para.lines.get(1).expect("wrapped second line").xs[0];
                    return (label_x, line0_x, line1_x);
                }
            }
        }
        panic!("body paragraph {idx} not laid out");
    };
    let long = "Word ".repeat(30);

    // 1) Point-based style indents (left + hanging) overriding the list level's indents.
    let mut s = Session::new(wordcraft_doc::Document::from_text(&format!("{long}\n{long}\n{long}")));
    let list_num = std::sync::Arc::make_mut(&mut s.doc.numbering).add_list(wordcraft_doc::ListKind::Numbered);
    std::sync::Arc::make_mut(&mut s.doc.styles).upsert(wordcraft_doc::Style {
        id: "WideList".into(),
        name: "Wide List".into(),
        kind: wordcraft_doc::StyleKind::Paragraph,
        para: wordcraft_doc::ParaProps {
            numbering: Some(wordcraft_doc::props::NumRef { num: list_num, level: 0 }),
            indent_left: Some(64.8),
            indent_first: Some(-24.0),
            ..Default::default()
        },
        ..Default::default()
    });
    for idx in 0..3 {
        s.doc.para_mut(StoryRef::Body, &Path::top(idx)).unwrap().props.style = Some("WideList".into());
    }
    let before = para_positions(&s.doc, 1);

    run(&mut s, "caret.set", json!({"pos": Pos::body(1, 0)}));
    run(&mut s, "para.restartNumbering", json!({}));
    assert_eq!(body_labels(&s.doc).iter().map(Option::as_deref).collect::<Vec<_>>(), vec![Some("1."), Some("1."), Some("2.")]);
    let after = para_positions(&s.doc, 1);
    assert!(
        (after.0 - before.0).abs() < 0.01 && (after.1 - before.1).abs() < 0.01 && (after.2 - before.2).abs() < 0.01,
        "before={before:?}, after={after:?}"
    );
    let reopened = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
    let roundtrip = para_positions(&reopened, 1);
    assert!(
        (roundtrip.0 - before.0).abs() < 0.1 && (roundtrip.1 - before.1).abs() < 0.1 && (roundtrip.2 - before.2).abs() < 0.1,
        "before={before:?}, roundtrip={roundtrip:?}"
    );

    // 2) Character-based style indents (leftChars + firstLineChars) overriding the list level.
    let mut sc = Session::new(wordcraft_doc::Document::from_text(&format!("{long}\n{long}")));
    let cnum = std::sync::Arc::make_mut(&mut sc.doc.numbering).add_list(wordcraft_doc::ListKind::Numbered);
    std::sync::Arc::make_mut(&mut sc.doc.styles).upsert(wordcraft_doc::Style {
        id: "CharList".into(),
        name: "Char List".into(),
        kind: wordcraft_doc::StyleKind::Paragraph,
        para: wordcraft_doc::ParaProps {
            numbering: Some(wordcraft_doc::props::NumRef { num: cnum, level: 0 }),
            indent_left_chars: Some(4.0),
            indent_first_chars: Some(-1.5),
            ..Default::default()
        },
        ..Default::default()
    });
    for idx in 0..2 {
        sc.doc.para_mut(StoryRef::Body, &Path::top(idx)).unwrap().props.style = Some("CharList".into());
    }
    let before_c = para_positions(&sc.doc, 1);
    run(&mut sc, "caret.set", json!({"pos": Pos::body(1, 0)}));
    run(&mut sc, "para.restartNumbering", json!({}));
    let after_c = para_positions(&sc.doc, 1);
    assert!(
        (after_c.0 - before_c.0).abs() < 0.01 && (after_c.1 - before_c.1).abs() < 0.01 && (after_c.2 - before_c.2).abs() < 0.01,
        "before={before_c:?}, after={after_c:?}"
    );
    let reopened_c = wordcraft_docx::read(&wordcraft_docx::write(&sc.doc).unwrap()).unwrap();
    let rt_c = para_positions(&reopened_c, 1);
    assert!(
        (rt_c.0 - before_c.0).abs() < 0.1 && (rt_c.1 - before_c.1).abs() < 0.1 && (rt_c.2 - before_c.2).abs() < 0.1,
        "before={before_c:?}, roundtrip={rt_c:?}"
    );

    // 3) Counter-probe: style without its own indents does not gain unnecessary direct indent fields.
    let mut sp = Session::new(wordcraft_doc::Document::from_text(&format!("{long}\n{long}")));
    let pnum = std::sync::Arc::make_mut(&mut sp.doc.numbering).add_list(wordcraft_doc::ListKind::Numbered);
    std::sync::Arc::make_mut(&mut sp.doc.styles).upsert(wordcraft_doc::Style {
        id: "PlainList".into(),
        name: "Plain List".into(),
        kind: wordcraft_doc::StyleKind::Paragraph,
        para: wordcraft_doc::ParaProps { numbering: Some(wordcraft_doc::props::NumRef { num: pnum, level: 0 }), ..Default::default() },
        ..Default::default()
    });
    for idx in 0..2 {
        sp.doc.para_mut(StoryRef::Body, &Path::top(idx)).unwrap().props.style = Some("PlainList".into());
    }
    let before_p = para_positions(&sp.doc, 1);
    run(&mut sp, "caret.set", json!({"pos": Pos::body(1, 0)}));
    run(&mut sp, "para.restartNumbering", json!({}));
    let p1 = &sp.doc.para(StoryRef::Body, &Path::top(1)).unwrap().props;
    assert_eq!((p1.indent_left, p1.indent_first, p1.indent_left_chars, p1.indent_first_chars), (None, None, None, None));
    let after_p = para_positions(&sp.doc, 1);
    assert!(
        (after_p.0 - before_p.0).abs() < 0.01 && (after_p.1 - before_p.1).abs() < 0.01 && (after_p.2 - before_p.2).abs() < 0.01,
        "before={before_p:?}, after={after_p:?}"
    );

    // 4) Derived style cancelling inherited character indents (left + first line) with Some(0.0), no point indents.
    let mut sz = Session::new(wordcraft_doc::Document::from_text(&format!("{long}\n{long}")));
    let znum = std::sync::Arc::make_mut(&mut sz.doc.numbering).add_list(wordcraft_doc::ListKind::Numbered);
    std::sync::Arc::make_mut(&mut sz.doc.styles).upsert(wordcraft_doc::Style {
        id: "CharBase".into(),
        name: "Char Base".into(),
        kind: wordcraft_doc::StyleKind::Paragraph,
        para: wordcraft_doc::ParaProps {
            numbering: Some(wordcraft_doc::props::NumRef { num: znum, level: 0 }),
            indent_left_chars: Some(4.0),
            indent_first_chars: Some(-1.5),
            ..Default::default()
        },
        ..Default::default()
    });
    std::sync::Arc::make_mut(&mut sz.doc.styles).upsert(wordcraft_doc::Style {
        id: "CharZero".into(),
        name: "Char Zero".into(),
        kind: wordcraft_doc::StyleKind::Paragraph,
        based_on: Some("CharBase".into()),
        para: wordcraft_doc::ParaProps { indent_left_chars: Some(0.0), indent_first_chars: Some(0.0), ..Default::default() },
        ..Default::default()
    });
    for idx in 0..2 {
        sz.doc.para_mut(StoryRef::Body, &Path::top(idx)).unwrap().props.style = Some("CharZero".into());
    }
    let before_z = para_positions(&sz.doc, 1);
    run(&mut sz, "caret.set", json!({"pos": Pos::body(1, 0)}));
    run(&mut sz, "para.restartNumbering", json!({}));
    let after_z = para_positions(&sz.doc, 1);
    assert!(
        (after_z.0 - before_z.0).abs() < 0.01 && (after_z.1 - before_z.1).abs() < 0.01 && (after_z.2 - before_z.2).abs() < 0.01,
        "before={before_z:?}, after={after_z:?}"
    );
    let reopened_z = wordcraft_docx::read(&wordcraft_docx::write(&sz.doc).unwrap()).unwrap();
    let rt_z = para_positions(&reopened_z, 1);
    assert!(
        (rt_z.0 - before_z.0).abs() < 0.1 && (rt_z.1 - before_z.1).abs() < 0.1 && (rt_z.2 - before_z.2).abs() < 0.1,
        "before={before_z:?}, roundtrip={rt_z:?}"
    );
}
