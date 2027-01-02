//! The fixture is generated from WordCraft's own document model.
use std::io::ErrorKind;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use wordcraft_doc::para::ShapeKind;
use wordcraft_doc::props::VMerge;
use wordcraft_doc::styles::TableStyleParts;
use wordcraft_doc::{
    Block, CharProps, Comment, Document, InlineObject, ListKind, Paragraph, PartKind, Path, Pos, Revision, RevisionKind, StoryRef, Style, StyleKind,
    Table, para_block, props::NumRef,
};

/// Owns only a directory this test successfully created.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir();
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = root.join(format!("wc-cli-text-stories-{}-{n}", std::process::id()));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => panic!("scratch folder {}: {error}", dir.display()),
            }
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn cli_text_includes_marked_stories_only_when_requested() {
    let dir = Scratch::new();
    let path = dir.0.join("report.docx");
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
        let shape = text_box_shape(story);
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
    assert!(plain.status.success(), "{}", String::from_utf8_lossy(&plain.stderr));
    assert!(marked.status.success(), "{}", String::from_utf8_lossy(&marked.stderr));
    assert_eq!(plain.stdout, b"1.\tBody item\n");
    let output = dir.0.join("report.TXT");
    let convert = |flags: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli")).arg("convert").arg(&path).arg(&output).args(flags).output().unwrap();
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        std::fs::read_to_string(&output).unwrap()
    };
    assert_eq!(convert(&[]).trim_end(), String::from_utf8_lossy(&plain.stdout).trim_end());
    let saved = convert(&["--include-stories"]);
    assert_eq!(saved, String::from_utf8_lossy(&marked.stdout).strip_suffix('\n').unwrap().replace('\n', "\r\n"));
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

#[test]
fn convert_keeps_page_breaks_and_refuses_to_label_the_input_in_place() {
    let dir = Scratch::new();
    let input = dir.0.join("original.txt");
    let output = dir.0.join("labelled.txt");
    let body = "first\u{c}second";
    std::fs::write(&input, body).unwrap();
    let convert =
        |to: &PathBuf| Command::new(env!("CARGO_BIN_EXE_wordcraft-cli")).args(["convert", "--include-stories"]).arg(&input).arg(to).output().unwrap();
    let result = convert(&output);
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert!(std::fs::read_to_string(output).unwrap().contains(body));
    assert!(!convert(&input).status.success());
    assert_eq!(std::fs::read_to_string(input).unwrap(), body);
}

#[test]
fn convert_rejects_incompatible_story_options_before_opening_the_input() {
    let dir = Scratch::new();
    let missing = dir.0.join("missing.docx");
    for (name, flags, reason) in [("report.md", vec![], ".txt"), ("report.txt", vec!["--markup"], "--markup")] {
        let output = dir.0.join(name);
        let result = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli"))
            .args(["convert", "--include-stories"])
            .arg(&missing)
            .arg(&output)
            .args(flags)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2), "{}", String::from_utf8_lossy(&result.stderr));
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(error.contains("--include-stories") && error.contains(reason), "{error}");
        assert!(!output.exists());
    }
}

#[test]
fn cli_text_resolves_table_style_visibility_for_text_box_anchors() {
    let mut doc = Document::from_text("Body item");
    let num = Arc::make_mut(&mut doc.numbering).add_list(ListKind::Numbered);
    doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.numbering = Some(NumRef { num, level: 0 });
    Arc::make_mut(&mut doc.styles).upsert(Style {
        id: "BoxTable".into(),
        name: "Box table".into(),
        kind: StyleKind::Table,
        table: Some(TableStyleParts { header_chr: CharProps { hidden: Some(true), ..Default::default() }, ..Default::default() }),
        ..Default::default()
    });
    let mut table = Table::new(2, 1, 144.0);
    table.props.style = Some("BoxTable".into());
    table.props.look.header_row = true;
    let header = doc.add_part(PartKind::Header, vec![text_block("Header"), Arc::new(Block::Table(table))]);
    doc.last_section.headers.default = Some(header);
    doc.revisions.push(Revision::new(RevisionKind::Delete, "Reviewer", "2026-05-02T10:00:00Z"));
    for (row, text, props) in [
        (0, "Hidden by table style", CharProps::default()),
        (0, "Visible by override", CharProps { hidden: Some(false), ..Default::default() }),
        (0, "Deleted despite override", CharProps { hidden: Some(false), del: Some(0), ..Default::default() }),
        (1, "Visible outside conditional row", CharProps::default()),
    ] {
        append_box(&mut doc, StoryRef::Part(header), Path(vec![1, row, 0, 0]), text, &props);
    }

    let (reopened, plain, marked) = export_story_fixture(&doc, "report.docx");
    let header = StoryRef::Part(reopened.last_section.headers.default.unwrap());
    let first_cell = reopened.para(header, &Path(vec![1, 0, 0, 0])).unwrap();
    assert_eq!(first_cell.objects.len(), 3);
    assert!(first_cell.runs.iter().any(|r| r.props.hidden == Some(false) && r.props.del.is_none()));
    assert!(first_cell.runs.iter().any(|r| r.props.del.is_some()));
    assert_eq!(plain, b"1.\tBody item\n");
    assert!(marked.starts_with("[body]\n1.\tBody item\n"), "{marked}");
    let lines: Vec<_> = marked.lines().collect();
    let boxes: Vec<_> = lines.windows(2).filter(|pair| pair[0].starts_with("[header-text-box ")).map(|pair| pair[1]).collect();
    assert_eq!(boxes, ["Visible by override", "Visible outside conditional row"], "{marked}");
}

#[test]
fn cli_text_includes_a_linked_story_once_if_a_header_box_is_visible() {
    let mut doc = Document::from_text("Body");
    let header = doc.add_part(PartKind::Header, vec![text_block("Header")]);
    doc.last_section.headers.default = Some(header);
    let header = StoryRef::Part(header);
    for (text, head_hidden, follower_hidden) in
        [("Reachable from follower", true, false), ("Reachable from both", false, false), ("Entirely hidden chain", true, true)]
    {
        let head_props = CharProps { hidden: head_hidden.then_some(true), ..Default::default() };
        let follower_props = CharProps { hidden: follower_hidden.then_some(true), ..Default::default() };
        let head = append_box(&mut doc, header, Path::top(0), text, &head_props);
        let follower = append_box(&mut doc, header, Path::top(0), "", &follower_props);
        doc.parts.get_mut(&head).unwrap().body.next = Some(follower);
    }
    append_box(&mut doc, header, Path::top(0), "Ordinary unlinked box", &CharProps::default());

    let (reopened, plain, marked) = export_story_fixture(&doc, "report.docx");
    let chains = reopened.text_box_chains();
    assert_eq!(chains.len(), 3);
    for chain in chains {
        let [head, follower] = chain.as_slice() else { panic!("expected two linked boxes: {chain:?}") };
        let text = reopened.shown_final_text(StoryRef::Part(*head));
        let expected = usize::from(text != "Entirely hidden chain");
        assert_eq!(marked.matches(&format!("[header-text-box {head}]\n{text}")).count(), expected, "{marked}");
        assert!(!marked.contains(&format!("[header-text-box {follower}]")), "{marked}");
    }
    let lines: Vec<_> = marked.lines().collect();
    let boxes: Vec<_> = lines.windows(2).filter(|pair| pair[0].starts_with("[header-text-box ")).map(|pair| pair[1]).collect();
    assert_eq!(boxes, ["Reachable from follower", "Reachable from both", "Ordinary unlinked box"], "{marked}");
    assert_eq!(plain, b"Body\n");
}

#[test]
fn cli_text_skips_boxes_anchored_in_vertical_merge_continuations() {
    let mut doc = Document::from_text("Body");
    let visible = CharProps { hidden: Some(false), ..Default::default() };
    Arc::make_mut(&mut doc.styles).upsert(Style {
        id: "VisibleFirstColumn".into(),
        name: "Visible first column".into(),
        kind: StyleKind::Table,
        chr: CharProps { hidden: Some(true), ..Default::default() },
        table: Some(TableStyleParts { first_col_chr: visible.clone(), ..Default::default() }),
        ..Default::default()
    });
    let mut table = Table::new(2, 3, 216.0);
    table.props.style = Some("VisibleFirstColumn".into());
    table.props.look.first_column = true;
    table.merge(0, 1, 1, 2);
    let header = doc.add_part(PartKind::Header, vec![text_block("Header"), Arc::new(Block::Table(table))]);
    doc.last_section.headers.default = Some(header);
    let header = StoryRef::Part(header);
    append_box(&mut doc, header, Path(vec![1, 0, 1, 0]), "Merge start box", &visible);
    let covered = append_box(&mut doc, header, Path(vec![1, 1, 1, 0]), "Continuation box", &visible);
    // The ordinary cell is visible only if the skipped cell's full span still counts.
    append_box(&mut doc, header, Path(vec![1, 1, 0, 0]), "First-column box", &CharProps::default());

    let (reopened, plain, marked) = export_story_fixture(&doc, "report.json");
    let header = StoryRef::Part(reopened.last_section.headers.default.unwrap());
    let table = reopened.table(header, &Path::top(1)).unwrap();
    let continuation = &table.rows[1].cells[1];
    assert_eq!(continuation.props.vmerge, VMerge::Continue);
    assert_eq!(continuation.span(), 2);
    assert_eq!(continuation.blocks[0].as_para().unwrap().objects[0].text_box(), Some(covered));
    assert_eq!(plain, b"Body\n");
    let lines: Vec<_> = marked.lines().collect();
    let boxes: Vec<_> = lines.windows(2).filter(|pair| pair[0].starts_with("[header-text-box ")).map(|pair| pair[1]).collect();
    assert_eq!(boxes, ["Merge start box", "First-column box"], "{marked}");
}

fn text_block(text: &str) -> Arc<Block> {
    para_block(Paragraph::with_text(text, CharProps::default()))
}

fn append_box(doc: &mut Document, owner: StoryRef, path: Path, text: &str, props: &CharProps) -> u32 {
    let story = doc.add_part(PartKind::TextBox, vec![text_block(text)]);
    let off = doc.para(owner, &path).unwrap().len();
    doc.insert_object(&Pos::new(owner, path, off), text_box_shape(story), props).unwrap();
    story
}

fn export_story_fixture(doc: &Document, name: &str) -> (Document, Vec<u8>, String) {
    let dir = Scratch::new();
    let path = dir.0.join(name);
    let bytes = wordcraft_engine::io::save_bytes(name, doc).unwrap();
    let reopened = wordcraft_engine::io::open_bytes(name, &bytes).unwrap();
    std::fs::write(&path, bytes).unwrap();
    let plain = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli")).arg("text").arg(&path).output().unwrap();
    let marked = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli")).args(["text", "--include-stories"]).arg(&path).output().unwrap();
    assert!(plain.status.success(), "{}", String::from_utf8_lossy(&plain.stderr));
    assert!(marked.status.success(), "{}", String::from_utf8_lossy(&marked.stderr));
    (reopened, plain.stdout, String::from_utf8(marked.stdout).unwrap())
}

fn text_box_shape(story: u32) -> InlineObject {
    InlineObject::Shape {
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
    }
}
