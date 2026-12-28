//! A commented paragraph that Compare moves or splits is saved with unique comment anchors.

use serde_json::{Value, json};
use wordcraft_doc::Document;
use wordcraft_engine::Session;

fn run(s: &mut Session, command: &str, params: Value) {
    s.run(command, &params).unwrap();
}

/// Saves, checks every comment's anchors, and returns the text each one covers.
fn commented(d: &Document) -> Vec<String> {
    let bytes = wordcraft_docx::write(d).unwrap();
    let mut z = craft_zip::Archive::open(&bytes, craft_zip::Limits { max_entries: 100, max_total_bytes: 1 << 20 }).unwrap();
    let body = String::from_utf8(z.read("word/document.xml", 1 << 20).unwrap().unwrap()).unwrap();
    let comments = String::from_utf8(z.read("word/comments.xml", 1 << 20).unwrap().unwrap()).unwrap();
    (0..comments.matches("<w:comment ").count())
        .map(|id| {
            let at = |tag: &str| {
                let tag = format!("<w:{tag} w:id=\"{id}\"");
                assert_eq!(body.matches(&tag).count(), 1, "{tag}: {body}");
                body.find(&tag).unwrap()
            };
            at("commentReference");
            let range = &body[at("commentRangeStart")..at("commentRangeEnd")];
            let texts = range.split("<w:t").skip(1).chain(range.split("<w:delText").skip(1));
            texts.filter_map(|t| t.split_once('>')?.1.split_once('<')).map(|t| t.0).collect()
        })
        .collect()
}

#[test]
fn moved_and_split_commented_paragraphs_save_unique_anchors() {
    let mut s = Session::new(Document::new());
    run(&mut s, "text.insert", json!({"text": "Alpha bravo charlie delta"}));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "text.insert", json!({"text": "Tail"}));
    run(&mut s, "select.text", json!({"text": "bravo charlie"}));
    run(&mut s, "review.newComment", json!({"text": "A note"}));
    let original = s.doc.clone();
    let mut moved = original.clone();
    moved.body.swap(0, 1);
    run(&mut s, "select.text", json!({"text": "charlie"}));
    run(&mut s, "select.collapse", json!({}));
    run(&mut s, "text.newParagraph", json!({}));
    for (name, revised) in [("moved", moved), ("split", s.doc.clone())] {
        let path = std::env::temp_dir().join(format!("wordcraft-comment-ids-{}-{name}.docx", std::process::id()));
        std::fs::write(&path, wordcraft_docx::write(&revised).unwrap()).unwrap();
        let mut s = Session::new(original.clone());
        run(&mut s, "review.compare", json!({"path": path.to_string_lossy()}));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(commented(&s.doc).len(), 2, "{name}");
        for command in ["review.acceptAll", "review.rejectAll"] {
            run(&mut s, command, json!({}));
            let covered: Vec<String> = commented(&s.doc).iter().map(|text| text.replace(' ', "")).collect();
            assert_eq!(covered, ["bravocharlie"], "{name} {command}");
            run(&mut s, "edit.undo", json!({}));
        }
    }
}
