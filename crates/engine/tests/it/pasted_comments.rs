//! #11741: a copy of commented text that is pasted gets a comment of its own, with copies of the
//! replies, instead of sharing the original's; text that was cut still moves its one comment.
use std::collections::BTreeSet;
use std::sync::Arc;

use serde_json::{Value, json};
use wordcraft_doc::{Block, Cell, Document, InlineObject, Paragraph, StoryRef, Table, para_block};
use wordcraft_engine::Session;

fn run(s: &mut Session, id: &str, params: Value) -> Value {
    s.run(id, &params).unwrap_or_else(|e| panic!("{id}: {e:?}"))
}

/// Comment "Original comment." on `word`, with the reply "A reply.". Returns the comment's id.
fn comment_on(s: &mut Session, word: &str) -> u64 {
    run(s, "select.text", json!({"text": word}));
    let id = run(s, "review.newComment", json!({"text": "Original comment."}))["id"].as_u64().unwrap();
    run(s, "review.reply", json!({"id": id, "text": "A reply."}));
    id
}

/// "Alpha Beta Gamma." with a comment on "Beta" and a reply to it; the comment's id.
fn commented() -> (Session, u64) {
    let mut s = Session::new(Document::new());
    run(&mut s, "text.insert", json!({"text": "Alpha Beta Gamma."}));
    let id = comment_on(&mut s, "Beta");
    (s, id)
}

fn paste_in_a_new_paragraph(s: &mut Session) {
    run(s, "caret.docEnd", json!({}));
    run(s, "text.newParagraph", json!({}));
    run(s, "edit.paste", json!({}));
}

/// What `review.comments` lists: the comments on text (those that are no reply), and the replies.
fn listed(s: &mut Session) -> (Vec<Value>, Vec<Value>) {
    let all = run(s, "review.comments", json!({}));
    all.as_array().unwrap().iter().cloned().partition(|c| c["parent"].is_null())
}

fn ids(comments: &[Value]) -> BTreeSet<u64> {
    comments.iter().map(|c| c["id"].as_u64().unwrap()).collect()
}

/// The one comment on text besides `original`.
fn the_copy(s: &mut Session, original: u64) -> Value {
    let (on_text, _) = listed(s);
    let others: Vec<&Value> = on_text.iter().filter(|c| c["id"] != original).collect();
    assert_eq!((on_text.len(), others.len()), (2, 1), "the original and one copy, each listed once: {on_text:?}");
    assert!(on_text.iter().all(|c| !c["anchor"].is_null()), "both are on text: {on_text:?}");
    others[0].clone()
}

#[test]
fn a_copy_pasted_in_the_same_document_has_a_comment_and_replies_of_its_own() {
    let (mut s, original) = commented();
    run(&mut s, "select.all", json!({}));
    run(&mut s, "edit.copy", json!({}));
    paste_in_a_new_paragraph(&mut s);

    let copy = the_copy(&mut s, original);
    let (on_text, replies) = listed(&mut s);
    let first = on_text.iter().find(|c| c["id"] == original).unwrap();
    for key in ["author", "date", "text"] {
        assert_eq!(copy[key], first[key], "the copy has the original's {key}");
    }
    assert_ne!(copy["anchor"], first["anchor"]);
    // Each has its own reply.
    let answered: BTreeSet<u64> = replies.iter().map(|r| r["parent"].as_u64().unwrap()).collect();
    assert_eq!((replies.len(), answered), (2, ids(&on_text)), "{replies:?}");
    assert!(replies.iter().all(|r| r["text"] == "A reply."));

    // Changing, resolving and deleting the copy leaves the original as it was.
    let copy = copy["id"].as_u64().unwrap();
    run(&mut s, "review.editComment", json!({"id": copy, "text": "Changed."}));
    run(&mut s, "review.resolveComment", json!({"id": copy, "value": true}));
    let (on_text, _) = listed(&mut s);
    let first = on_text.iter().find(|c| c["id"] == original).unwrap();
    assert_eq!((&first["text"], &first["resolved"]), (&json!("Original comment."), &json!(false)));
    run(&mut s, "review.deleteComment", json!({"id": copy}));
    let (on_text, replies) = listed(&mut s);
    assert_eq!(ids(&on_text), BTreeSet::from([original]));
    assert!(!on_text[0]["anchor"].is_null(), "the original keeps its text");
    assert_eq!(replies.len(), 1, "and its reply");
}

#[test]
fn undo_takes_the_pasted_comment_away_and_redo_brings_it_back() {
    let (mut s, original) = commented();
    run(&mut s, "select.all", json!({}));
    run(&mut s, "edit.copy", json!({}));
    let before = s.doc.clone();
    paste_in_a_new_paragraph(&mut s);
    let pasted = s.doc.clone();
    assert!(pasted.comments.len() > before.comments.len());
    // The new paragraph, then the paste.
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.comments, before.comments);
    assert_eq!(s.doc.parts.len(), before.parts.len(), "the copy's text goes with it");
    run(&mut s, "edit.redo", json!({}));
    assert_eq!(s.doc.comments, pasted.comments);
    the_copy(&mut s, original);
}

#[test]
fn a_pasted_copys_comment_is_a_second_comment_in_the_saved_file() {
    let (mut s, _) = commented();
    run(&mut s, "select.all", json!({}));
    run(&mut s, "edit.copy", json!({}));
    paste_in_a_new_paragraph(&mut s);

    let back = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
    let mut starts = Vec::new();
    for path in back.para_paths(StoryRef::Body) {
        let para = back.para(StoryRef::Body, &path).unwrap();
        starts.extend(para.objects.iter().filter_map(|o| if let InlineObject::CommentStart { id } = o { Some(*id) } else { None }));
    }
    assert_eq!(starts.len(), 2, "one range in each paragraph");
    assert_ne!(starts[0], starts[1], "each range has its own comment");
    let texts: Vec<String> = starts.iter().map(|id| back.plain_text(StoryRef::Part(back.comments[id].part))).collect();
    assert_eq!(texts, ["Original comment.", "Original comment."]);
    let replies = |to: u32| back.comments.values().filter(|c| c.parent == Some(to)).count();
    assert_eq!((replies(starts[0]), replies(starts[1])), (1, 1));
}

/// The other side of the rule: text that was cut takes its one comment with it, also when the
/// cut is a tracked deletion that leaves the text, and its markers, in the document.
#[test]
fn cut_and_paste_still_moves_the_one_comment() {
    for track in [false, true] {
        let (mut s, original) = commented();
        run(&mut s, "review.trackChanges", json!({"value": track}));
        run(&mut s, "select.all", json!({}));
        run(&mut s, "edit.cut", json!({}));
        run(&mut s, "caret.docEnd", json!({}));
        run(&mut s, "edit.paste", json!({}));
        let (on_text, replies) = listed(&mut s);
        assert_eq!(ids(&on_text), BTreeSet::from([original]), "track changes {track}");
        assert!(on_text.iter().all(|c| !c["anchor"].is_null()), "track changes {track}: {on_text:?}");
        assert_eq!(replies.len(), 1, "track changes {track}");
    }
}

#[test]
fn a_copy_pasted_into_a_footnote_has_a_comment_of_its_own() {
    let (mut s, original) = commented();
    run(&mut s, "select.all", json!({}));
    run(&mut s, "edit.copy", json!({}));
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "references.footnote", json!({"text": "See "}));
    let note = s.sel.focus.story;
    assert_ne!(note, StoryRef::Body);
    run(&mut s, "edit.paste", json!({}));
    let copy = the_copy(&mut s, original);
    assert_eq!(serde_json::from_value::<StoryRef>(copy["anchor"]["story"].clone()).unwrap(), note);
}

/// The markers are in the cells of the copied table.
#[test]
fn a_copied_table_pasted_again_has_comments_of_its_own() {
    let mut table = Table::new(2, 2, 200.0);
    for (r, row) in table.rows.iter_mut().enumerate() {
        for (c, cell) in row.cells.iter_mut().enumerate() {
            cell.blocks = Cell::with_text(&format!("cell{r}{c}")).blocks;
        }
    }
    let mut doc = Document::new();
    doc.body = vec![Arc::new(Block::Table(table)), para_block(Paragraph::new())];
    let mut s = Session::new(doc);
    let original = comment_on(&mut s, "cell00");
    run(&mut s, "table.selectTable", json!({}));
    run(&mut s, "edit.copy", json!({}));
    paste_in_a_new_paragraph(&mut s);
    the_copy(&mut s, original);
}

/// The markers are in the story of the copied text box.
#[test]
fn a_copied_text_box_has_comments_of_its_own_on_its_text() {
    let mut s = Session::new(Document::new());
    run(&mut s, "text.insert", json!({"text": "Body."}));
    run(&mut s, "insert.textBox", json!({"text": "Boxed words"}));
    let original = comment_on(&mut s, "Boxed");
    run(&mut s, "insert.closeHeader", json!({}));
    run(&mut s, "select.all", json!({}));
    run(&mut s, "edit.copy", json!({}));
    paste_in_a_new_paragraph(&mut s);
    let copy = the_copy(&mut s, original);
    let (on_text, _) = listed(&mut s);
    assert_ne!(copy["anchor"]["story"], on_text.iter().find(|c| c["id"] == original).unwrap()["anchor"]["story"], "each box has its own text");
}

#[test]
fn a_quick_part_saved_from_commented_text_brings_a_comment_of_its_own() {
    let (mut s, original) = commented();
    run(&mut s, "select.all", json!({}));
    run(&mut s, "insert.quickParts", json!({"save": "Commented"}));
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "insert.quickParts", json!({"insert": "Commented"}));
    the_copy(&mut s, original);
}

/// The copy's markers used to stay in the pasted text and attach themselves to the next comment
/// that was given the deleted one's id.
#[test]
fn a_comment_deleted_before_the_paste_leaves_no_markers_for_a_later_comment() {
    let (mut s, original) = commented();
    run(&mut s, "select.all", json!({}));
    run(&mut s, "edit.copy", json!({}));
    run(&mut s, "review.deleteComment", json!({"id": original}));
    paste_in_a_new_paragraph(&mut s);
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "select.text", json!({"text": "Alpha"}));
    run(&mut s, "review.newComment", json!({"text": "A later comment."}));
    let (on_text, _) = listed(&mut s);
    assert_eq!(on_text.len(), 1, "the later comment is on its own text only: {on_text:?}");
}

/// As Word 16.118 for Mac does for a paste in the same document: a copy gets a comment of its
/// own only when it holds the whole commented range. A copy with one end of the range, or of text
/// inside it, adds no comment and leaves the original on its own text.
#[test]
fn a_copy_brings_a_comment_only_when_it_holds_the_whole_commented_range() {
    // Copy bytes `from..to` of the paragraph (`None`: its end) and paste them below.
    let copy_part = |from: fn(&str) -> usize, to: fn(&str) -> Option<usize>| {
        let (mut s, original) = commented();
        let para = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
        let (from, to) = (from(&para.text), to(&para.text).unwrap_or(para.len()));
        run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": from}, "focus": {"block": 0, "off": to}}));
        assert!(!run(&mut s, "edit.copy", json!({}))["text"].as_str().unwrap().is_empty());
        paste_in_a_new_paragraph(&mut s);
        (s, original)
    };
    let inside = |text: &str| text.find("eta").unwrap();
    let parts: [(&str, fn(&str) -> usize, fn(&str) -> Option<usize>); 3] =
        [("the start only", |_| 0, |t| t.find("eta")), ("the end only", inside, |_| None), ("text inside the range", inside, |t| t.find("ta"))];
    for (what, from, to) in parts {
        let (mut s, original) = copy_part(from, to);
        let (on_text, replies) = listed(&mut s);
        assert_eq!((ids(&on_text), on_text.len(), replies.len()), (BTreeSet::from([original]), 1, 1), "{what}: nothing is added: {on_text:?}");
        assert_eq!(on_text[0]["anchor"]["path"], json!([0]), "{what}: the comment stays where it was");
        // No marker came along either: one start and one end in the whole body.
        let markers: usize = s
            .doc
            .para_paths(StoryRef::Body)
            .iter()
            .filter_map(|path| s.doc.para(StoryRef::Body, path))
            .map(|p| p.objects.iter().filter(|o| matches!(o, InlineObject::CommentStart { .. } | InlineObject::CommentEnd { .. })).count())
            .sum();
        assert_eq!(markers, 2, "{what}");
    }
    let (mut whole, original) = copy_part(|_| 0, |_| None);
    the_copy(&mut whole, original);
}

/// Paste Special with the document's own formatted copy goes the same way.
#[test]
fn paste_special_formatted_gives_the_copy_a_comment_of_its_own() {
    let (mut s, original) = commented();
    run(&mut s, "select.all", json!({}));
    run(&mut s, "edit.copy", json!({}));
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "edit.pasteSpecial", json!({"as": "formatted"}));
    the_copy(&mut s, original);
}

/// "Body." and a text box "Boxed words" with a comment on "Boxed" and a reply; the comment's id.
fn commented_box() -> (Session, u64) {
    let mut s = Session::new(Document::new());
    run(&mut s, "text.insert", json!({"text": "Body."}));
    run(&mut s, "insert.textBox", json!({"text": "Boxed words"}));
    let id = comment_on(&mut s, "Boxed");
    run(&mut s, "insert.closeHeader", json!({}));
    (s, id)
}

/// A cut text box takes its one comment with it too, also when the cut is a tracked deletion: the
/// box's text stays in the document then, and so do its markers, none of them in deleted text.
#[test]
fn a_cut_text_box_moves_its_one_comment() {
    for track in [false, true] {
        let (mut s, original) = commented_box();
        run(&mut s, "review.trackChanges", json!({"value": track}));
        run(&mut s, "select.all", json!({}));
        run(&mut s, "edit.cut", json!({}));
        run(&mut s, "caret.docEnd", json!({}));
        run(&mut s, "edit.paste", json!({}));
        // The one comment and its one reply (the tracked cut still shows the box it deleted).
        let (on_text, replies) = listed(&mut s);
        assert_eq!((ids(&on_text), replies.len()), (BTreeSet::from([original]), 1), "track changes {track}: {on_text:?}");
        assert!(on_text.iter().all(|c| !c["anchor"].is_null()), "track changes {track}: {on_text:?}");
    }
}

/// The box the paste replaces is gone, though its text is in the document until the command ends:
/// the pasted box has the one comment, as pasted body text that replaces its original does.
#[test]
fn a_text_box_pasted_over_itself_keeps_its_one_comment() {
    let (mut s, original) = commented_box();
    run(&mut s, "select.all", json!({}));
    run(&mut s, "edit.copy", json!({}));
    run(&mut s, "edit.paste", json!({}));
    let (on_text, replies) = listed(&mut s);
    assert_eq!((ids(&on_text), on_text.len(), replies.len()), (BTreeSet::from([original]), 1, 1), "{on_text:?}");
    assert!(!on_text[0]["anchor"].is_null(), "on the pasted box's text: {on_text:?}");
}

/// Comment ids are reused: the copy's markers name the comment that was copied, not one made
/// after it was deleted, and the paste makes no copy of that one.
#[test]
fn a_later_comment_with_the_deleted_ones_id_is_not_copied() {
    let (mut s, original) = commented();
    run(&mut s, "select.all", json!({}));
    run(&mut s, "edit.copy", json!({}));
    run(&mut s, "review.deleteComment", json!({"id": original}));
    run(&mut s, "select.text", json!({"text": "Alpha"}));
    let later = run(&mut s, "review.newComment", json!({"text": "A later comment."}))["id"].as_u64().unwrap();
    paste_in_a_new_paragraph(&mut s);
    let (on_text, _) = listed(&mut s);
    assert_eq!((ids(&on_text), on_text.len()), (BTreeSet::from([later]), 1), "{on_text:?}");
    assert_eq!(on_text[0]["anchor"]["path"], json!([0]), "on its own text only: {on_text:?}");
}

/// A comment from a file may hang from its reference mark alone (ISO/IEC 29500-1 §17.13.4.5),
/// one marker here: a copy that holds it holds the whole of the comment's place.
#[test]
fn a_copy_of_a_comment_with_one_marker_has_a_comment_of_its_own() {
    use wordcraft_doc::{Comment, PartKind, Pos};
    let mut doc = Document::from_text("Alpha Beta");
    let said = doc.add_part(PartKind::Comment, vec![para_block(Paragraph::with_text("Original comment.", Default::default()))]);
    doc.comments.insert(0, Comment { author: "Them".into(), part: said, ..Comment::default() });
    doc.insert_object(&Pos::body(0, 5), InlineObject::CommentEnd { id: 0 }, &Default::default()).unwrap();
    let mut s = Session::new(doc);
    run(&mut s, "select.all", json!({}));
    run(&mut s, "edit.copy", json!({}));
    paste_in_a_new_paragraph(&mut s);
    let copy = the_copy(&mut s, 0);
    assert_eq!(copy["text"], "Original comment.");
}

/// Cut text takes its comment with it whatever happened to the comment in between: editing the
/// comment's text gives its paragraphs new stamps, which says nothing about text that was moved.
#[test]
fn cut_text_keeps_its_comment_when_the_comment_was_edited_before_the_paste() {
    let (mut s, original) = commented();
    run(&mut s, "select.all", json!({}));
    run(&mut s, "edit.cut", json!({}));
    run(&mut s, "review.editComment", json!({"id": original, "text": "Changed."}));
    run(&mut s, "edit.paste", json!({}));
    let (on_text, replies) = listed(&mut s);
    assert_eq!((ids(&on_text), on_text.len(), replies.len()), (BTreeSet::from([original]), 1, 1), "{on_text:?}");
    assert!(!on_text[0]["anchor"].is_null(), "the comment is on the pasted text: {on_text:?}");
    assert_eq!(on_text[0]["text"], "Changed.");
}

/// Where the markers of comment `id` are in the body's first paragraph: the start's offset and
/// the offset after the end.
fn range_of(s: &Session, id: u32) -> (usize, usize) {
    let para = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let at = |want: &InlineObject| para.object_offsets().into_iter().find(|off| para.object_at(*off) == Some(want)).unwrap();
    (at(&InlineObject::CommentStart { id }), at(&InlineObject::CommentEnd { id }) + '\u{fffc}'.len_utf8())
}

/// A copy's comment is a story outside every editable region; the paste that brings it is inside
/// one, and goes through as it did when it brought only markers. A new comment is still refused.
#[test]
fn a_copy_pasted_inside_an_editable_region_of_a_protected_document_has_a_comment_of_its_own() {
    let (mut s, original) = commented();
    run(&mut s, "select.all", json!({}));
    run(&mut s, "review.restrict", json!({"exception": "add"}));
    run(&mut s, "review.restrict", json!({"mode": "readOnly"}));
    let (from, to) = range_of(&s, original as u32);
    run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": from}, "focus": {"block": 0, "off": to}}));
    run(&mut s, "edit.copy", json!({}));
    run(&mut s, "caret.set", json!({"pos": wordcraft_doc::Pos::body(0, to)}));
    run(&mut s, "edit.paste", json!({}));
    the_copy(&mut s, original);

    run(&mut s, "select.text", json!({"text": "Gamma"}));
    assert!(s.run("review.newComment", &json!({"text": "Another."})).is_err(), "read only: no new comment");
    let (on_text, _) = listed(&mut s);
    assert_eq!(on_text.len(), 2);
}

/// A comment or reply that the user writes is not taken for a pasted copy, also when it says what
/// a comment of the document says, by the same author in the same second: read only still refuses
/// it. Twice over, so that a second that ends between the two comments can't hide a comment that
/// is let through.
#[test]
fn a_new_comment_that_reads_like_one_the_document_has_is_still_refused_when_read_only() {
    for round in 0..2 {
        let (mut s, original) = commented();
        run(&mut s, "select.all", json!({}));
        run(&mut s, "review.restrict", json!({"exception": "add"}));
        run(&mut s, "review.restrict", json!({"mode": "readOnly"}));
        run(&mut s, "select.text", json!({"text": "Gamma"}));
        assert!(s.run("review.newComment", &json!({"text": "Original comment."})).is_err(), "round {round}: no new comment");
        assert!(s.run("review.reply", &json!({"id": original, "text": "A reply."})).is_err(), "round {round}: no new reply");
        let (on_text, replies) = listed(&mut s);
        assert_eq!((on_text.len(), replies.len()), (1, 1), "round {round}");
    }
}

/// A reply from a file can have a range of its own. A copy that holds it, and not the whole range
/// of the comment it answers, brings no comment: the reply's copy would join the original
/// discussion.
#[test]
fn a_reply_is_not_copied_without_the_comment_it_answers() {
    use wordcraft_doc::{Comment, PartKind, Pos};
    let mut doc = Document::from_text("Alpha Beta Gamma.");
    for (id, text, parent) in [(0, "Original comment.", None), (1, "A reply.", Some(0))] {
        let part = doc.add_part(PartKind::Comment, vec![para_block(Paragraph::with_text(text, Default::default()))]);
        doc.comments.insert(id, Comment { author: "Them".into(), part, parent, ..Comment::default() });
    }
    // The comment is on "Alpha Beta", the reply on "Beta".
    for (off, marker) in [
        (10, InlineObject::CommentEnd { id: 1 }),
        (10, InlineObject::CommentEnd { id: 0 }),
        (6, InlineObject::CommentStart { id: 1 }),
        (0, InlineObject::CommentStart { id: 0 }),
    ] {
        doc.insert_object(&Pos::body(0, off), marker, &Default::default()).unwrap();
    }
    let mut s = Session::new(doc);
    let (from, _) = range_of(&s, 1);
    let end = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().len();
    run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": from}, "focus": {"block": 0, "off": end}}));
    run(&mut s, "edit.copy", json!({}));
    paste_in_a_new_paragraph(&mut s);
    let (on_text, replies) = listed(&mut s);
    assert_eq!((on_text.len(), replies.len()), (1, 1), "the discussion is as it was: {on_text:?} {replies:?}");
}

/// Remove Header leaves the header's story in the document, where nothing shows it. Its markers
/// are no other copy of the comment: text copied from it brings the one comment along.
#[test]
fn a_copy_from_a_header_that_was_removed_keeps_the_one_comment() {
    let mut s = Session::new(Document::new());
    run(&mut s, "text.insert", json!({"text": "Body."}));
    run(&mut s, "insert.header", json!({"text": "Header words"}));
    let original = comment_on(&mut s, "Header");
    run(&mut s, "select.all", json!({}));
    run(&mut s, "edit.copy", json!({}));
    run(&mut s, "insert.closeHeader", json!({}));
    run(&mut s, "insert.removeHeader", json!({}));
    let (on_text, _) = listed(&mut s);
    assert!(on_text[0]["anchor"].is_null(), "the header is gone: {on_text:?}");
    paste_in_a_new_paragraph(&mut s);
    let (on_text, replies) = listed(&mut s);
    assert_eq!((ids(&on_text), on_text.len(), replies.len()), (BTreeSet::from([original]), 1, 1), "{on_text:?}");
    assert_eq!(on_text[0]["anchor"]["story"], json!(StoryRef::Body), "{on_text:?}");
}

/// The Spike keeps what tells the collected comment from a later one with its id, as a copy does.
#[test]
fn the_spike_does_not_copy_a_later_comment_with_the_deleted_ones_id() {
    let (mut s, original) = commented();
    run(&mut s, "select.all", json!({}));
    run(&mut s, "edit.spike", json!({}));
    run(&mut s, "review.deleteComment", json!({"id": original}));
    run(&mut s, "text.insert", json!({"text": "Other words."}));
    run(&mut s, "select.text", json!({"text": "Other"}));
    let later = run(&mut s, "review.newComment", json!({"text": "A later comment."}))["id"].as_u64().unwrap();
    assert_eq!(later, original, "the id is used again");
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "edit.insertSpike", json!({}));
    let (on_text, replies) = listed(&mut s);
    assert_eq!((ids(&on_text), on_text.len(), replies.len()), (BTreeSet::from([later]), 1, 0), "{on_text:?}");
    assert_eq!(on_text[0]["anchor"]["path"], json!([0]), "on its own text only: {on_text:?}");
}

/// The text of each body paragraph that holds a comment marker, with the marker's comment id.
fn marked_paragraphs(s: &Session) -> Vec<(u32, String)> {
    let mut found = Vec::new();
    for path in s.doc.para_paths(StoryRef::Body) {
        let para = s.doc.para(StoryRef::Body, &path).unwrap();
        for o in &para.objects {
            if let InlineObject::CommentStart { id } | InlineObject::CommentEnd { id } = o {
                found.push((*id, para.text.replace('\u{fffc}', "")));
            }
        }
    }
    found
}

/// Two pieces in the Spike can name two comments by one id, when the id was used again between
/// the two collections. Each piece keeps what tells its own comment: the first piece's comment is
/// gone, so its markers are too, and the later comment is on the text it was made on only.
#[test]
fn the_spike_keeps_two_comments_with_one_id_apart() {
    let (mut s, original) = commented();
    run(&mut s, "select.all", json!({}));
    run(&mut s, "edit.spike", json!({}));
    run(&mut s, "review.deleteComment", json!({"id": original}));
    run(&mut s, "text.insert", json!({"text": "Other words."}));
    run(&mut s, "select.text", json!({"text": "Other"}));
    let later = run(&mut s, "review.newComment", json!({"text": "A later comment."}))["id"].as_u64().unwrap();
    assert_eq!(later, original, "the id is used again");
    run(&mut s, "select.all", json!({}));
    run(&mut s, "edit.spike", json!({}));
    run(&mut s, "edit.insertSpike", json!({}));
    assert!(s.doc.plain_text(StoryRef::Body).contains("Beta"), "both pieces are back");
    let marked = marked_paragraphs(&s);
    assert!(!marked.is_empty(), "the later comment came back with its text");
    assert!(marked.iter().all(|(id, text)| u64::from(*id) == later && text.starts_with("Other")), "on its own text only: {marked:?}");
    let (on_text, replies) = listed(&mut s);
    assert_eq!((ids(&on_text), on_text.len(), replies.len()), (BTreeSet::from([later]), 1, 0), "{on_text:?}");
}

/// A later comment given the deleted one's id need not have markers in the text the reader sees:
/// here it is on a header that was removed. The stored text's markers name the comment that was
/// saved with it, so they are taken out and don't put the later comment on that text.
#[test]
fn a_quick_part_does_not_bring_a_later_unanchored_comment_with_the_deleted_ones_id() {
    let (mut s, original) = commented();
    run(&mut s, "select.all", json!({}));
    run(&mut s, "insert.quickParts", json!({"save": "Commented"}));
    run(&mut s, "review.deleteComment", json!({"id": original}));
    run(&mut s, "insert.header", json!({"text": "Header words"}));
    run(&mut s, "select.text", json!({"text": "Header"}));
    let later = run(&mut s, "review.newComment", json!({"text": "A later comment."}))["id"].as_u64().unwrap();
    assert_eq!(later, original, "the id is used again");
    run(&mut s, "insert.closeHeader", json!({}));
    run(&mut s, "insert.removeHeader", json!({}));
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "insert.quickParts", json!({"insert": "Commented"}));
    assert_eq!(marked_paragraphs(&s), [], "no marker came with the stored text");
    let (on_text, _) = listed(&mut s);
    assert_eq!(ids(&on_text), BTreeSet::from([later]));
    assert!(on_text.iter().all(|c| c["anchor"].is_null()), "the later comment is still on no text: {on_text:?}");
}

/// The same for text that was cut: the clipboard's markers name the comment that was cut with it.
#[test]
fn cut_text_does_not_take_a_later_unanchored_comment_with_the_deleted_ones_id() {
    let (mut s, original) = commented();
    run(&mut s, "select.all", json!({}));
    run(&mut s, "edit.cut", json!({}));
    run(&mut s, "review.deleteComment", json!({"id": original}));
    run(&mut s, "insert.header", json!({"text": "Header words"}));
    run(&mut s, "select.text", json!({"text": "Header"}));
    let later = run(&mut s, "review.newComment", json!({"text": "A later comment."}))["id"].as_u64().unwrap();
    assert_eq!(later, original, "the id is used again");
    run(&mut s, "insert.closeHeader", json!({}));
    run(&mut s, "insert.removeHeader", json!({}));
    run(&mut s, "edit.paste", json!({}));
    assert_eq!(marked_paragraphs(&s), [], "no marker came with the cut text");
    let (on_text, _) = listed(&mut s);
    assert!(on_text.iter().all(|c| c["anchor"].is_null()), "the later comment is still on no text: {on_text:?}");
}

/// A building block kept in the document has only its markers' ids, which a later comment can
/// have been given: it comes in without comments, as it does from the saved file, and the later
/// comment stays on its own text.
#[test]
fn a_quick_part_kept_in_the_document_brings_no_comment() {
    let (mut s, original) = commented();
    run(&mut s, "select.all", json!({}));
    run(&mut s, "insert.quickParts", json!({"save": "Commented", "in": "document"}));
    run(&mut s, "review.deleteComment", json!({"id": original}));
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "text.insert", json!({"text": "Other words."}));
    run(&mut s, "select.text", json!({"text": "Other"}));
    let later = run(&mut s, "review.newComment", json!({"text": "A later comment."}))["id"].as_u64().unwrap();
    assert_eq!(later, original, "the id is used again");
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "insert.quickParts", json!({"insert": "Commented"}));
    assert_eq!(s.doc.plain_text(StoryRef::Body).matches("Beta").count(), 2, "the stored text came in");
    let marked = marked_paragraphs(&s);
    assert!(marked.iter().all(|(_, text)| text.starts_with("Other")), "the later comment is on its own text only: {marked:?}");
    let (on_text, _) = listed(&mut s);
    assert_eq!((ids(&on_text), on_text.len()), (BTreeSet::from([later]), 1), "{on_text:?}");
}
