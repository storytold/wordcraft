//! A comment anchored more than once is saved as several comments with ids of their own.

use std::collections::BTreeSet;

use wordcraft_doc::{CharProps, Comment, Document, InlineObject, Paragraph, Part, PartKind, para_block};

/// Comment 0 anchored as `spec` says (`S` start, `E` end), with `replies` unanchored replies in a chain.
fn doc(spec: &str, replies: u32) -> Document {
    let mut d = Document::from_text("");
    let mut p = Paragraph::new();
    for c in spec.chars() {
        let anchor = if c == 'S' { InlineObject::CommentStart { id: 0 } } else { InlineObject::CommentEnd { id: 0 } };
        p.insert_object(p.text.len(), anchor, &CharProps::default()).unwrap();
    }
    d.body = vec![para_block(p)];
    for id in 0..=replies {
        let blocks = vec![para_block(Paragraph::with_text(&format!("note {id}"), CharProps::default()))];
        d.parts.insert(id + 1, Part { kind: PartKind::Comment, blocks, ..Default::default() });
        d.comments.insert(id, Comment { part: id + 1, parent: id.checked_sub(1), ..Default::default() });
    }
    d
}

fn part(bytes: &[u8], name: &str) -> String {
    let mut z = craft_zip::Archive::open(bytes, craft_zip::Limits { max_entries: 100, max_total_bytes: 1 << 20 }).unwrap();
    String::from_utf8(z.read(name, 1 << 20).unwrap().unwrap()).unwrap()
}

/// The values of attribute `name` on the elements `tag`, in order.
fn values(xml: &str, tag: &str, name: &str) -> Vec<String> {
    let value = |e: &str| Some(e.split_once(&format!("{name}=\""))?.1.split_once('"')?.0.to_string());
    xml.split(&format!("<{tag} ")).skip(1).filter_map(|e| value(e.split('>').next()?)).collect()
}

/// Saves `d`, checks that each of `n` comments has one start, end and reference, and returns the file.
fn saved(d: &Document, n: usize) -> Vec<u8> {
    let before = d.clone();
    let bytes = wordcraft_docx::write(d).unwrap();
    assert_eq!(*d, before);
    let body = part(&bytes, "word/document.xml");
    let ids: Vec<String> = (0..n).map(|i| i.to_string()).collect();
    for tag in ["w:commentRangeStart", "w:commentRangeEnd", "w:commentReference"] {
        let mut found = values(&body, tag, "w:id");
        found.sort();
        assert_eq!(found, ids, "{tag}");
    }
    assert_eq!(wordcraft_docx::read(&bytes).unwrap().comments.len(), values(&part(&bytes, "word/comments.xml"), "w:comment", "w:id").len());
    bytes
}

#[test]
fn repeated_anchors_are_saved_under_their_own_ids() {
    saved(&doc("SE", 1), 1);
    for (spec, order) in [("SESE", ["0", "0", "1", "1"]), ("SEE", ["0", "1", "0", "1"]), ("SSE", ["0", "1", "0", "1"])] {
        let bytes = saved(&doc(spec, 0), 2);
        let xml = part(&bytes, "word/document.xml");
        let ids: Vec<&str> = xml.split("<w:commentRange").skip(1).filter_map(|e| e.split_once("w:id=\"")?.1.split('"').next()).collect();
        assert_eq!(ids, order, "{spec}");
        assert_eq!(values(&part(&bytes, "word/comments.xml"), "w:comment", "w:id"), ["0", "1"]);
    }
}

#[test]
fn every_split_range_is_saved_whole() {
    // A start and an end of one id are paired in order: no copy ends before it starts.
    for (spec, order) in [("SEESE", ["0", "1", "0", "1", "2", "2"]), ("SSESE", ["0", "1", "0", "2", "1", "2"])] {
        let bytes = saved(&doc(spec, 0), 3);
        let xml = part(&bytes, "word/document.xml");
        let ids: Vec<&str> = xml.split("<w:commentRange").skip(1).filter_map(|e| e.split_once("w:id=\"")?.1.split('"').next()).collect();
        assert_eq!(ids, order, "{spec}");
        for id in ["0", "1", "2"] {
            let at = |tag: &str| ids.iter().zip(xml.split("<w:commentRange").skip(1)).position(|(i, e)| *i == id && e.starts_with(tag));
            assert!(at("Start") < at("End"), "{spec} {id}");
        }
    }
}

#[test]
fn copies_use_unused_ids_when_the_highest_is_taken() {
    let mut d = doc("SESE", 0);
    d.comments.insert(u32::MAX, d.comments[&0].clone());
    let bytes = wordcraft_docx::write(&d).unwrap();
    let ids = values(&part(&bytes, "word/comments.xml"), "w:comment", "w:id");
    assert_eq!(ids.len(), 3, "{ids:?}");
    let body = part(&bytes, "word/document.xml");
    let mut starts = values(&body, "w:commentRangeStart", "w:id");
    starts.sort();
    assert_eq!(starts, ["0", "1"]);
}

#[test]
fn a_repeated_comment_takes_its_replies_along() {
    let bytes = wordcraft_docx::write(&doc("SESE", 2)).unwrap();
    let comments = part(&bytes, "word/comments.xml");
    let paras = values(&comments, "w:p", "w14:paraId");
    assert_eq!(values(&comments, "w:comment", "w:id"), ["0", "1", "2", "3", "4", "5"]);
    assert_eq!(paras.iter().collect::<BTreeSet<_>>().len(), 6, "{paras:?}");
    // Comment 3 copies 0; 4 and 5 copy the replies 1 and 2. Reading takes parents from commentsExtended.xml.
    assert_eq!(values(&part(&bytes, "word/commentsExtended.xml"), "w15:commentEx", "w15:paraIdParent").len(), 4);
    let links: Vec<Option<u32>> = wordcraft_docx::read(&bytes).unwrap().comments.values().map(|c| c.parent).collect();
    assert_eq!(links, [None, Some(0), Some(1), None, Some(3), Some(4)]);
}
