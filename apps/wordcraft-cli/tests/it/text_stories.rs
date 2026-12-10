//! The fixture is generated from WordCraft's own document model.
use std::process::Command;
use std::sync::Arc;
use wordcraft_doc::para::ShapeKind;
use wordcraft_doc::{
    CharProps, Comment, Document, InlineObject, ListKind, Paragraph, PartKind, Path, Pos, Revision, RevisionKind, StoryRef, para_block, props::NumRef,
};

#[test]
fn cli_text_includes_marked_stories_only_when_requested() {
    let dir = std::env::temp_dir().join(format!("wc-cli-text-stories-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("report.docx");
    let mut doc = Document::from_text("Body item");
    let num = Arc::make_mut(&mut doc.numbering).add_list(ListKind::Numbered);
    doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.numbering = Some(NumRef { num, level: 0 });

    let wingdings = CharProps { font: Some("Wingdings".into()), ..Default::default() };
    let blocks = |text, symbol| {
        let mut paragraph = Paragraph::with_text(text, Default::default());
        if symbol {
            paragraph.insert_text(paragraph.len(), " ", &Default::default()).unwrap();
            paragraph.insert_text(paragraph.len(), "J", &wingdings).unwrap();
        }
        vec![para_block(paragraph)]
    };
    let header = doc.add_part(PartKind::Header, blocks("Document code", true));
    let first = doc.add_part(PartKind::Header, blocks("Unused first page", false));
    let footer = doc.add_part(PartKind::Footer, blocks("Controlled copy", true));
    doc.last_section.headers.default = Some(header);
    doc.last_section.headers.first = Some(first);
    doc.last_section.footers.default = Some(footer);
    for (owner, text, hidden, symbol) in [
        (StoryRef::Part(header), "Visible header box", false, true),
        (StoryRef::Part(header), "Second header box", false, false),
        (StoryRef::Part(footer), "Visible footer box", false, true),
        (StoryRef::Part(first), "Inactive header box", false, false),
        (StoryRef::Part(footer), "Hidden footer box", true, false),
        (StoryRef::Body, "Body box", false, false),
    ] {
        let off = if hidden { 0 } else { doc.para(owner, &Path::top(0)).unwrap().len() };
        let story = doc.add_part(PartKind::TextBox, blocks(text, symbol));
        let shape = InlineObject::Shape {
            kind: ShapeKind::TextBox,
            w: 144.0,
            h: 72.0,
            fill: None,
            stroke: None,
            stroke_width: 0.75,
            float: Default::default(),
            story: Some(story),
            freeform: None,
            effects: Default::default(),
            extra: Default::default(),
        };
        doc.insert_object(&Pos::new(owner, Path::top(0), off), shape, &CharProps { hidden: hidden.then_some(true), ..Default::default() }).unwrap();
    }
    doc.revisions.push(Revision::new(RevisionKind::Delete, "Reviewer", "2026-05-02T10:00:00Z"));
    let paragraph = doc.para_mut(StoryRef::Part(header), &Path::top(0)).unwrap();
    paragraph.insert_text(paragraph.len(), " deleted J", &CharProps { del: Some(0), ..Default::default() }).unwrap();

    let part = doc.add_part(PartKind::Comment, blocks("V\u{00e9}rify the code J", true));
    doc.comments.insert(0, Comment { part, author: "Reviewer".into(), ..Default::default() });
    doc.insert_object(&Pos::body(0, "Body item".len()), InlineObject::CommentEnd { id: 0 }, &Default::default()).unwrap();
    doc.insert_object(&Pos::body(0, 0), InlineObject::CommentStart { id: 0 }, &Default::default()).unwrap();
    let bytes = wordcraft_engine::io::save_bytes("report.docx", &doc).unwrap();
    let reopened = wordcraft_engine::io::open_bytes("report.docx", &bytes).unwrap();
    let header = StoryRef::Part(reopened.last_section.headers.default.unwrap());
    assert!(reopened.plain_text(header).contains(" deleted J"));
    assert!(!reopened.final_text(header).contains(" deleted J"));
    std::fs::write(&path, bytes).unwrap();

    let plain = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli")).arg("text").arg(&path).output().unwrap();
    let marked = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli")).args(["text", "--include-stories"]).arg(&path).output().unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_dir(&dir).unwrap();
    assert!(plain.status.success(), "{}", String::from_utf8_lossy(&plain.stderr));
    assert!(marked.status.success(), "{}", String::from_utf8_lossy(&marked.stderr));
    assert_eq!(plain.stdout, b"1.\tBody item\n");
    let marked = String::from_utf8(marked.stdout).unwrap();
    let lines: Vec<_> = marked.lines().collect();
    assert_eq!(lines.len(), 14, "{marked}");
    assert_eq!(lines[0], "[body]");
    assert_eq!(lines[1].as_bytes(), &plain.stdout[..plain.stdout.len() - 1]);
    for (pair, kind, contents) in [
        (2, "header", "Document code \u{263a}"),
        (4, "header-text-box", "Visible header box \u{263a}"),
        (6, "header-text-box", "Second header box"),
        (8, "footer", "Controlled copy \u{263a}"),
        (10, "footer-text-box", "Visible footer box \u{263a}"),
        (12, "comment", "V\u{00e9}rify the code J \u{263a}"),
    ] {
        assert!(lines[pair].starts_with(&format!("[{kind} ")) && lines[pair].ends_with(']'), "{marked}");
        assert_eq!(lines[pair + 1], contents);
    }
}
