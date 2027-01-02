//! Moving a heading and its content (`outline.moveSubtree`, #4288): untracked block rotation,
//! invalid-target validation, and tracked moves (including end-of-document reject and pending
//! deletions).

use serde_json::{Value, json};
use wordcraft_doc::{Pos, StoryRef};

use crate::Session;

fn run(s: &mut Session, id: &str, v: Value) -> Value {
    s.run(id, &v).unwrap_or_else(|e| panic!("{id}({v}): {e}"))
}

fn text(s: &Session) -> String {
    s.doc.plain_text(StoryRef::Body)
}

/// Heading 1 "One", body "a", Heading 2 "Two", body "b", Heading 1 "Three", body "c", Heading 1
/// "Four", body "d" (Print Layout).
fn sections_doc() -> Session {
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "document.setText", json!({"text": "One\na\nTwo\nb\nThree\nc\nFour\nd"}));
    for (i, style) in [(0, "Heading1"), (2, "Heading2"), (4, "Heading1"), (6, "Heading1")] {
        s.sel = crate::Selection::caret(Pos::body(i, 0));
        run(&mut s, "para.style", json!({"style": style}));
    }
    s
}

/// Each body paragraph's text and style.
fn styled(s: &Session) -> Vec<(String, String)> {
    s.doc.body.iter().filter_map(|b| b.as_para()).map(|p| (p.plain_text(), p.props.style.clone().unwrap_or_default())).collect()
}

/// #4288: dragging a heading in the Navigation pane moves it with everything under it, down to
/// the next heading of its level or higher, before the heading it is dropped on (or to the end).
/// Levels stay; one undo puts it back; the caret is at the moved heading.
#[test]
fn moving_a_heading_takes_its_content_along() {
    let mut s = sections_doc();
    let original = styled(&s);
    run(&mut s, "outline.moveSubtree", json!({"block": 0, "before": 6}));
    assert_eq!(text(&s), "Three\nc\nOne\na\nTwo\nb\nFour\nd");
    assert_eq!(s.sel, crate::Selection::caret(Pos::body(2, 0)));
    assert_eq!(styled(&s)[4], ("Two".into(), "Heading2".into()), "the subheading keeps its level");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(styled(&s), original, "one undo step");
    // Up, past a section with a subheading in it.
    run(&mut s, "outline.moveSubtree", json!({"block": 4, "before": 0}));
    assert_eq!(text(&s), "Three\nc\nOne\na\nTwo\nb\nFour\nd");
    assert_eq!(s.sel, crate::Selection::caret(Pos::body(0, 0)));
    run(&mut s, "edit.undo", json!({}));
    // A subheading moves alone, to the end, still Heading 2.
    run(&mut s, "outline.moveSubtree", json!({"block": 2, "before": "end"}));
    assert_eq!(text(&s), "One\na\nThree\nc\nFour\nd\nTwo\nb");
    assert_eq!(styled(&s)[6], ("Two".into(), "Heading2".into()));
    assert_eq!(s.sel, crate::Selection::caret(Pos::body(6, 0)));
    // The last section moves up before a subheading: it lands inside "One".
    run(&mut s, "edit.undo", json!({}));
    run(&mut s, "outline.moveSubtree", json!({"block": 6, "before": 2}));
    assert_eq!(text(&s), "One\na\nFour\nd\nTwo\nb\nThree\nc");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(styled(&s), original);
}

/// Moves that make no sense, and junk, change nothing.
#[test]
fn moving_a_heading_into_itself_or_by_junk_is_refused() {
    let mut s = sections_doc();
    let original = styled(&s);
    let undo = s.undo_labels();
    for bad in [
        json!({"block": 0, "before": 2}),
        json!({"block": 0, "before": 0}),
        json!({"block": 0, "before": 4}),
        json!({"block": 6, "before": "end"}),
        json!({"block": 1, "before": 4}),
        json!({"block": 0, "before": 1}),
        json!({"block": 0}),
        json!({"before": 4}),
        json!({"block": 0, "before": "start"}),
        json!({"block": -1, "before": 4}),
        json!({"block": 0, "before": u64::MAX}),
        json!({"block": 99999, "before": "end"}),
        json!({"block": "0", "before": 4}),
        json!(null),
    ] {
        assert!(s.run("outline.moveSubtree", &bad).is_err(), "{bad}");
        assert_eq!(styled(&s), original, "{bad}");
    }
    assert_eq!(s.undo_labels(), undo, "no undo steps");
    // A table is no heading. A table under a heading moves with it; with Track Changes on that
    // isn't done yet, and nothing changes.
    let mut t = sections_doc();
    t.sel = crate::Selection::caret(Pos::body(7, 1));
    run(&mut t, "insert.table", json!({"rows": 1, "cols": 1}));
    let table = |t: &Session| t.doc.body.iter().position(|b| matches!(**b, wordcraft_doc::Block::Table(_))).unwrap();
    let at = table(&t);
    assert!(at > 6);
    assert!(t.run("outline.moveSubtree", &json!({"block": at, "before": 0})).is_err());
    run(&mut t, "review.trackChanges", json!({"value": true}));
    let before = t.doc.body.clone();
    assert!(t.run("outline.moveSubtree", &json!({"block": 6, "before": 0})).is_err());
    assert_eq!(t.doc.body, before);
    run(&mut t, "review.trackChanges", json!({"value": false}));
    run(&mut t, "outline.moveSubtree", json!({"block": 6, "before": 0}));
    assert!(table(&t) < 4, "the table moved with its heading");
    assert!(text(&t).starts_with("Four\n") && text(&t).ends_with("Three\nc"), "{}", text(&t));
}

/// With Track Changes on the move is recorded as one, as in Word: the content stays where it was,
/// marked moved away, and lands marked moved there. Accepting either end leaves it moved, with
/// every paragraph's style as it was; rejecting puts it back; one undo removes the move.
#[test]
fn moving_a_heading_under_track_changes_is_a_tracked_move() {
    let tracked = || {
        let mut s = sections_doc();
        run(&mut s, "file.setAuthor", json!({"name": "Ana"}));
        run(&mut s, "review.trackChanges", json!({"value": true}));
        run(&mut s, "outline.moveSubtree", json!({"block": 0, "before": 6}));
        s
    };
    let mut s = tracked();
    assert_eq!(text(&s), "One\na\nTwo\nb\nThree\nc\nOne\na\nTwo\nb\nFour\nd");
    assert_eq!(s.sel, crate::Selection::caret(Pos::body(6, 0)));
    let changes = run(&mut s, "review.changes", json!({}));
    let changes = changes.as_array().unwrap();
    assert!(!changes.is_empty() && changes.iter().all(|c| c["kind"].as_str().unwrap().starts_with("move") && c["move"] == "move1"), "{changes:?}");
    let moved = [("Three", "Heading1"), ("c", ""), ("One", "Heading1"), ("a", ""), ("Two", "Heading2"), ("b", ""), ("Four", "Heading1"), ("d", "")];
    let want: Vec<(String, String)> = moved.iter().map(|(t, st)| (t.to_string(), st.to_string())).collect();
    // Accepting the end it moved to, or the end it came from.
    for at in [6, 0] {
        let mut s = tracked();
        s.sel = crate::Selection::caret(Pos::body(at, 1));
        run(&mut s, "review.accept", json!({}));
        assert_eq!(styled(&s), want, "accepted at block {at}");
        assert!(run(&mut s, "review.changes", json!({})).as_array().unwrap().is_empty());
    }
    let mut s = tracked();
    let original = styled(&sections_doc());
    s.sel = crate::Selection::caret(Pos::body(6, 1));
    run(&mut s, "review.reject", json!({}));
    assert_eq!(styled(&s), original, "rejected");
    let mut s = tracked();
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(styled(&s), original, "one undo step");
    assert!(run(&mut s, "review.changes", json!({})).as_array().unwrap().is_empty());
    // The last section moved up: accepting leaves no empty paragraph at the end, as in Word.
    let mut s = sections_doc();
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "outline.moveSubtree", json!({"block": 6, "before": 4}));
    s.sel = crate::Selection::caret(Pos::body(9, 1));
    run(&mut s, "review.accept", json!({}));
    assert_eq!(text(&s), "One\na\nTwo\nb\nFour\nd\nThree\nc");
    assert_eq!(styled(&s)[7], ("c".into(), String::new()));
    // Up, and with Track moves off: a deletion and an insertion.
    let mut s = sections_doc();
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "review.trackingOptions", json!({"trackMoves": false}));
    run(&mut s, "outline.moveSubtree", json!({"block": 6, "before": 0}));
    assert_eq!(text(&s), "Four\nd\nOne\na\nTwo\nb\nThree\nc\nFour\nd");
    assert_eq!(s.sel, crate::Selection::caret(Pos::body(0, 0)));
    let kinds: Vec<String> =
        run(&mut s, "review.changes", json!({})).as_array().unwrap().iter().map(|c| c["kind"].as_str().unwrap().to_string()).collect();
    assert!(
        kinds.contains(&"insert".to_string()) && kinds.contains(&"delete".to_string()) && kinds.iter().all(|k| !k.starts_with("move")),
        "{kinds:?}"
    );
    run(&mut s, "review.acceptAll", json!({}));
    assert_eq!(text(&s), "Four\nd\nOne\na\nTwo\nb\nThree\nc");
}

/// Moving a section to `"end"` under Track Changes marks the preceding paragraph's mark as
/// inserted and leaves the appended copy's last mark original, so rejecting the move restores the
/// exact original document with no trailing empty heading.
#[test]
fn tracked_move_to_end_leaves_no_empty_heading_on_reject() {
    let original = styled(&sections_doc());
    let moved_end: Vec<(String, String)> =
        [("Three", "Heading1"), ("c", ""), ("Four", "Heading1"), ("d", ""), ("One", "Heading1"), ("a", ""), ("Two", "Heading2"), ("b", "")]
            .into_iter()
            .map(|(t, st)| (t.to_string(), st.to_string()))
            .collect();

    let tracked_to_end = || {
        let mut s = sections_doc();
        run(&mut s, "file.setAuthor", json!({"name": "Ana"}));
        run(&mut s, "review.trackChanges", json!({"value": true}));
        run(&mut s, "outline.moveSubtree", json!({"block": 0, "before": "end"}));
        s
    };

    // Rejecting at the destination (or at the source) leaves no trailing empty heading.
    for at in [8, 0] {
        let mut s = tracked_to_end();
        s.sel = crate::Selection::caret(Pos::body(at, 1));
        run(&mut s, "review.reject", json!({}));
        assert_eq!(styled(&s), original, "rejected at block {at}");
        assert!(run(&mut s, "review.changes", json!({})).as_array().unwrap().is_empty());
    }
    // Accepting leaves the section cleanly at the end.
    let mut s = tracked_to_end();
    s.sel = crate::Selection::caret(Pos::body(8, 1));
    run(&mut s, "review.accept", json!({}));
    assert_eq!(styled(&s), moved_end);
    assert!(run(&mut s, "review.changes", json!({})).as_array().unwrap().is_empty());
}

/// With Track Changes on, a section holding an unresolved pending deletion (deleted text or a
/// deleted paragraph break) is refused rather than leaving the deletion stranded at the source
/// after the move is accepted.
#[test]
fn tracked_move_refuses_section_with_pending_deletion() {
    // Deleted paragraph break by another author inside the section.
    let mut s = sections_doc();
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "file.setAuthor", json!({"name": "Bob"}));
    let end = s.doc.body[0].as_para().unwrap().len();
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": end}}));
    run(&mut s, "text.delete", json!({}));
    run(&mut s, "file.setAuthor", json!({"name": "Ana"}));
    let before = s.doc.body.clone();
    assert!(s.run("outline.moveSubtree", &json!({"block": 0, "before": 6})).is_err());
    assert_eq!(s.doc.body, before, "refused move leaves the document untouched");

    // Deleted text by another author inside the section.
    let mut s = sections_doc();
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "file.setAuthor", json!({"name": "Bob"}));
    run(&mut s, "select.range", json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 1, "off": 1}}));
    run(&mut s, "text.delete", json!({}));
    run(&mut s, "file.setAuthor", json!({"name": "Ana"}));
    let before = s.doc.body.clone();
    assert!(s.run("outline.moveSubtree", &json!({"block": 0, "before": 6})).is_err());
    assert_eq!(s.doc.body, before);

    // Once the pending deletion is rejected (or accepted), the tracked move succeeds.
    run(&mut s, "review.rejectAll", json!({}));
    run(&mut s, "outline.moveSubtree", json!({"block": 0, "before": 6}));
    s.sel = crate::Selection::caret(Pos::body(6, 1));
    run(&mut s, "review.accept", json!({}));
    assert_eq!(text(&s), "Three\nc\nOne\na\nTwo\nb\nFour\nd");
}

/// Moving a heading-only subtree to `"end"` when the document ends with an empty Normal paragraph
/// must restore the empty Normal paragraph's properties on reject (no trailing empty Heading1),
/// both with Track Moves on and with Track Moves off. Likewise, moving a heading-only last
/// section up over a preceding empty Normal paragraph keeps that Normal paragraph on accept.
#[test]
fn tracked_move_of_heading_only_to_end_preserves_empty_final_normal_para() {
    let make = || {
        let mut s = Session::new(wordcraft_doc::Document::new());
        run(&mut s, "document.setText", json!({"text": "One\nTwo\n"}));
        for i in [0, 1] {
            s.sel = crate::Selection::caret(Pos::body(i, 0));
            run(&mut s, "para.style", json!({"style": "Heading1"}));
        }
        s
    };
    let original = styled(&make());
    assert_eq!(original, vec![("One".into(), "Heading1".into()), ("Two".into(), "Heading1".into()), ("".into(), "".into())]);

    // Track Moves on: reject at either end restores exact styles with no trailing empty heading.
    for at in [3, 0] {
        let mut s = make();
        run(&mut s, "review.trackChanges", json!({"value": true}));
        run(&mut s, "outline.moveSubtree", json!({"block": 0, "before": "end"}));
        s.sel = crate::Selection::caret(Pos::body(at, 1));
        run(&mut s, "review.reject", json!({}));
        assert_eq!(styled(&s), original, "rejected at block {at}");
        assert!(run(&mut s, "review.changes", json!({})).as_array().unwrap().is_empty());
    }

    // Track Moves off: rejectAll also restores exact original styles.
    let mut s = make();
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "review.trackingOptions", json!({"trackMoves": false}));
    run(&mut s, "outline.moveSubtree", json!({"block": 0, "before": "end"}));
    run(&mut s, "review.rejectAll", json!({}));
    assert_eq!(styled(&s), original, "trackMoves=false rejectAll");

    // Moving a heading-only last section up when preceded by an empty Normal paragraph: accepting
    // preserves the empty Normal paragraph's style.
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "document.setText", json!({"text": "One\n\nFour"}));
    for i in [0, 2] {
        s.sel = crate::Selection::caret(Pos::body(i, 0));
        run(&mut s, "para.style", json!({"style": "Heading1"}));
    }
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "outline.moveSubtree", json!({"block": 2, "before": 0}));
    s.sel = crate::Selection::caret(Pos::body(0, 1));
    run(&mut s, "review.accept", json!({}));
    assert_eq!(
        styled(&s),
        vec![("Four".into(), "Heading1".into()), ("One".into(), "Heading1".into()), ("".into(), "".into())],
        "preceding empty Normal paragraph keeps Normal style"
    );
    assert!(run(&mut s, "review.changes", json!({})).as_array().unwrap().is_empty());
}

/// With Track Changes on, moving a section that already holds a pending move (e.g. re-dragging
/// the destination of an unresolved move) or a linked text box is refused so Review never loses
/// track of a move pair or silently breaks a text-box chain.
#[test]
fn tracked_move_refuses_repeat_move_and_linked_text_boxes() {
    // Repeat move of a pending move destination.
    let mut s = sections_doc();
    let original = styled(&s);
    run(&mut s, "file.setAuthor", json!({"name": "Ana"}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "outline.moveSubtree", json!({"block": 0, "before": 6}));
    let after_first = s.doc.body.clone();
    assert!(s.run("outline.moveSubtree", &json!({"block": 6, "before": 4})).is_err(), "cannot re-move pending move destination");
    assert_eq!(s.doc.body, after_first, "refused repeat move leaves the document untouched");
    s.sel = crate::Selection::caret(Pos::body(0, 1));
    run(&mut s, "review.reject", json!({}));
    assert_eq!(styled(&s), original, "original move still rejects cleanly");

    // Linked text box chain crossing the moved section under Track Changes.
    let mut s = sections_doc();
    s.sel = crate::Selection::caret(Pos::body(1, 0));
    run(&mut s, "insert.textBox", json!({"text": "A"}));
    s.sel = crate::Selection::caret(Pos::body(5, 0));
    run(&mut s, "insert.textBox", json!({"text": "B"}));
    let mut ids: Vec<u32> = s.doc.parts.iter().filter(|(_, p)| p.kind == wordcraft_doc::PartKind::TextBox).map(|(&id, _)| id).collect();
    ids.sort_unstable();
    assert_eq!(ids.len(), 2);
    s.doc.parts.get_mut(&ids[0]).unwrap().body.next = Some(ids[1]);
    run(&mut s, "review.trackChanges", json!({"value": true}));
    let before = s.doc.body.clone();
    assert!(s.run("outline.moveSubtree", &json!({"block": 0, "before": 6})).is_err(), "linked text boxes refuse tracked move");
    assert_eq!(s.doc.body, before);
}
