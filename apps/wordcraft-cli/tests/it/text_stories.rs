//! The fixture is generated from WordCraft's own document model.
use std::process::Command;
use std::sync::Arc;
use wordcraft_doc::para::ShapeKind;
use wordcraft_doc::{CharProps, Comment, Document, InlineObject, ListKind, Paragraph, PartKind, Path, Pos, StoryRef, para_block, props::NumRef};

#[test]
fn cli_text_includes_marked_stories_only_when_requested() {
    let dir = std::env::temp_dir().join(format!("wc-cli-text-stories-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("report.docx");
    let mut doc = Document::from_text("Body item");
    let num = Arc::make_mut(&mut doc.numbering).add_list(ListKind::Numbered);
    doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.numbering = Some(NumRef { num, level: 0 });

    let blocks = |text| vec![para_block(Paragraph::with_text(text, Default::default()))];
    let header = doc.add_part(PartKind::Header, blocks("Document code"));
    let first = doc.add_part(PartKind::Header, blocks("Unused first page"));
    let footer = doc.add_part(PartKind::Footer, blocks("Controlled copy"));
    doc.last_section.headers.default = Some(header);
    doc.last_section.headers.first = Some(first);
    doc.last_section.footers.default = Some(footer);
    for (owner, off, text, hidden) in [
        (StoryRef::Part(header), "Document code".len(), "Visible header box", false),
        (StoryRef::Part(header), "Document code".len() + wordcraft_doc::para::OBJ.len_utf8(), "Second header box", false),
        (StoryRef::Part(footer), "Controlled copy".len(), "Visible footer box", false),
        (StoryRef::Part(first), "Unused first page".len(), "Inactive header box", false),
        (StoryRef::Part(footer), 0, "Hidden footer box", true),
        (StoryRef::Body, "Body item".len(), "Body box", false),
    ] {
        let story = doc.add_part(PartKind::TextBox, blocks(text));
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
    let part = doc.add_part(PartKind::Comment, blocks("Verify the code"));
    doc.comments.insert(0, Comment { part, author: "Reviewer".into(), ..Default::default() });
    doc.insert_object(&Pos::body(0, "Body item".len()), InlineObject::CommentEnd { id: 0 }, &Default::default()).unwrap();
    doc.insert_object(&Pos::body(0, 0), InlineObject::CommentStart { id: 0 }, &Default::default()).unwrap();
    std::fs::write(&path, wordcraft_engine::io::save_bytes("report.docx", &doc).unwrap()).unwrap();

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
        (2, "header", "Document code"),
        (4, "header-text-box", "Visible header box"),
        (6, "header-text-box", "Second header box"),
        (8, "footer", "Controlled copy"),
        (10, "footer-text-box", "Visible footer box"),
        (12, "comment", "Verify the code"),
    ] {
        assert!(lines[pair].starts_with(&format!("[{kind} ")) && lines[pair].ends_with(']'), "{marked}");
        assert_eq!(lines[pair + 1], contents);
    }
}
