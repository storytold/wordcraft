//! A comment anchored only by its reference mark, with no range markers around any text, is
//! still shown where that mark is: ISO/IEC 29500-1 §17.13.4.5 anchors such a comment to the
//! reference's own location. The packages are hand-written, with made-up text.

use serde_json::json;
use wordcraft_doc::para::InlineObject;
use wordcraft_doc::{Path, Pos, StoryRef};
use wordcraft_engine::Session;
use wordcraft_engine::io::open_bytes;

const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
const RELS: &str = r#"xmlns="http://schemas.openxmlformats.org/package/2006/relationships""#;
const TYPE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// A document with one paragraph, `body`, whose comments part holds `comments`.
fn opened(body: &str, comments: &str) -> Session {
    let mut zip = craft_zip::Writer::new();
    for (name, value) in [
        (
            "_rels/.rels",
            format!(r#"<Relationships {RELS}><Relationship Id="rId1" Type="{TYPE}/officeDocument" Target="word/document.xml"/></Relationships>"#),
        ),
        (
            "word/_rels/document.xml.rels",
            format!(r#"<Relationships {RELS}><Relationship Id="rId1" Type="{TYPE}/comments" Target="comments.xml"/></Relationships>"#),
        ),
        ("word/document.xml", format!(r#"<w:document {W}><w:body><w:p>{body}</w:p></w:body></w:document>"#)),
        ("word/comments.xml", format!(r#"<w:comments {W}>{comments}</w:comments>"#)),
    ] {
        zip.add(name, value.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    }
    Session::new(open_bytes("reference.docx", &zip.finish().unwrap()).unwrap())
}

/// A run holding `text`.
fn run(text: &str) -> String {
    format!(r#"<w:r><w:t xml:space="preserve">{text}</w:t></w:r>"#)
}

/// The reference run of comment `id`, as a file writes it after the text it comments on.
fn reference(id: u32) -> String {
    format!(r#"<w:r><w:rPr><w:rStyle w:val="CommentReference"/></w:rPr><w:commentReference w:id="{id}"/></w:r>"#)
}

/// Comment `id` saying `text`, by a made-up reviewer.
fn note(id: u32, text: &str) -> String {
    format!(
        r#"<w:comment w:id="{id}" w:author="Reviewer" w:initials="R" w:date="2026-01-02T03:04:00Z"><w:p><w:r><w:annotationRef/></w:r><w:r><w:t>{text}</w:t></w:r></w:p></w:comment>"#
    )
}

/// Where comment `id`'s marker sits in the body paragraph: its start marker, or else its end marker.
fn marker(s: &Session, id: u32, start: bool) -> Pos {
    let para = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
    para.object_offsets()
        .into_iter()
        .find_map(|off| match (start, para.object_at(off)) {
            (true, Some(InlineObject::CommentStart { id: at })) | (false, Some(InlineObject::CommentEnd { id: at })) if *at == id => {
                Some(Pos::body(0, off))
            }
            _ => None,
        })
        .expect("the comment's marker is in the paragraph")
}

/// `review.comments` as (id, anchor).
fn listed(s: &mut Session) -> Vec<(u64, Option<Pos>)> {
    s.run("review.comments", &json!({}))
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["id"].as_u64().unwrap(), serde_json::from_value(c["anchor"].clone()).ok()))
        .collect()
}

/// A comment a file anchors by its reference mark alone has no range of its own: it is listed at
/// the mark and Next Comment reaches it, as for a comment with a range.
#[test]
fn a_comment_anchored_by_its_reference_mark_alone_is_listed_and_reached_at_it() {
    let mut s = opened(&format!("{}{}", run("Draft note with a marked word. "), reference(0)), &note(0, "Check the marked word"));
    let at = marker(&s, 0, false);
    let comments = s.run("review.comments", &json!({})).unwrap();
    let comment = &comments.as_array().unwrap()[0];
    assert!(comment["text"].as_str().unwrap().contains("Check the marked word"), "{comment}");
    assert_eq!(serde_json::from_value::<Pos>(comment["anchor"].clone()).ok(), Some(at.clone()), "listed at its reference mark");
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("review.nextComment", &json!({})).unwrap();
    assert_eq!(s.sel.focus, at, "Next Comment reaches the mark");
}

/// Such a comment takes its place in reading order, so Next Comment reaches it before a comment
/// on later text.
#[test]
fn a_comment_anchored_by_its_reference_mark_alone_keeps_its_reading_order() {
    let ranged = format!(
        r#"<w:commentRangeStart w:id="1"/><w:r><w:t>sentence</w:t></w:r><w:commentRangeEnd w:id="1"/>{}<w:r><w:t>. </w:t></w:r>"#,
        reference(1)
    );
    let body = format!("{}{}{}{}", run("First sentence. "), reference(0), run("Second "), ranged);
    let mut s = opened(&body, &format!("{}{}", note(0, "First note"), note(1, "Second note")));
    let first = marker(&s, 0, false);
    let second = marker(&s, 1, true);
    assert!(first.off < second.off, "the reference mark comes before the ranged text");
    assert_eq!(listed(&mut s), vec![(0, Some(first.clone())), (1, Some(second.clone()))], "listed in reading order");
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("review.nextComment", &json!({})).unwrap();
    assert_eq!(s.sel.focus, first, "Next Comment reaches the first comment first");
    s.run("review.nextComment", &json!({})).unwrap();
    assert_eq!(s.sel.focus, second, "and the second after it");
}

/// A ranged comment followed by a lone reference mark in one paragraph.
fn ranged_then_lone() -> Session {
    let ranged = format!(r#"<w:commentRangeStart w:id="1"/><w:r><w:t>sentence</w:t></w:r><w:commentRangeEnd w:id="1"/>{}"#, reference(1));
    let body = format!("{}{}{}{}", run("First "), ranged, run(" and more. "), reference(0));
    opened(&body, &format!("{}{}", note(0, "Lone note"), note(1, "Ranged note")))
}

/// After Next Comment lands on a lone reference mark, Delete removes that comment, not another
/// one in the same paragraph.
#[test]
fn delete_after_next_comment_removes_the_lone_comment_it_landed_on() {
    let mut s = ranged_then_lone();
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("review.nextComment", &json!({})).unwrap();
    s.run("review.nextComment", &json!({})).unwrap();
    assert_eq!(s.sel.focus, marker(&s, 0, false), "Next Comment reaches the lone mark");
    let deleted = s.run("review.deleteComment", &json!({})).unwrap();
    assert_eq!(deleted["deleted"], json!([0]));
    assert!(s.doc.comments.contains_key(&1) && !s.doc.comments.contains_key(&0));
}

/// Resolve acts on the same comment as Delete does.
#[test]
fn resolve_after_next_comment_resolves_the_lone_comment_it_landed_on() {
    let mut s = ranged_then_lone();
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("review.nextComment", &json!({})).unwrap();
    s.run("review.nextComment", &json!({})).unwrap();
    s.run("review.resolveComment", &json!({})).unwrap();
    assert!(s.doc.comments[&0].resolved && !s.doc.comments[&1].resolved);
}

/// Two lone references in one paragraph: the caret's own mark wins over the first in the paragraph.
#[test]
fn the_lone_mark_at_the_caret_wins_over_an_earlier_one() {
    let body = format!("{}{}{}{}", run("One "), reference(0), run(" two "), reference(1));
    let mut s = opened(&body, &format!("{}{}", note(0, "A"), note(1, "B")));
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("review.nextComment", &json!({})).unwrap();
    s.run("review.nextComment", &json!({})).unwrap();
    assert_eq!(s.sel.focus, marker(&s, 1, false));
    let deleted = s.run("review.deleteComment", &json!({})).unwrap();
    assert_eq!(deleted["deleted"], json!([1]));
}
