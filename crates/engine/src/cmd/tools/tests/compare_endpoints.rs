//! Endpoint contract for Compare (#11795). Every named pair runs with all 16 settings,
//! in memory and through DOCX. Open cells for the corresponding fixes: changed section
//! boundaries (#11097), deleted section slot ownership (#8096), table property revisions
//! (#5570) and pre-existing tracked insertions (#10668). Whole table insert/delete
//! (#3750) and cell edits (#5921, #8147) currently leave an extra empty table.
//! Removing both default slots from the final section keeps the old references (#8096).

use super::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed, TestRunner};
use wordcraft_doc::PartKind;
use wordcraft_doc::table::{Cell, Table};

#[derive(Debug, Clone, Copy)]
struct Options {
    case: bool,
    spaces: bool,
    formatting: bool,
    character: bool,
}

impl Options {
    fn from_bits(bits: u8) -> Self {
        Self { case: bits & 1 != 0, spaces: bits & 2 != 0, formatting: bits & 4 != 0, character: bits & 8 != 0 }
    }
}

// Compare observable content. Run boundaries and part IDs can change across DOCX.
// Keep paths (including row and cell), anchor positions and section ownership.
#[derive(Debug, PartialEq)]
struct Endpoint {
    paragraphs: Vec<BodyParagraph>,
    sections: Vec<(usize, Option<String>, Option<String>)>,
}

#[derive(Debug, PartialEq)]
struct BodyParagraph {
    path: wordcraft_doc::Path,
    text: String,
    bold: Vec<bool>,
    boxes: Vec<(usize, String)>,
}

fn endpoint(doc: &Document, opts: Options) -> Endpoint {
    let story = |id, kind| {
        assert_eq!(doc.parts.get(&id).map(|p| p.kind), Some(kind), "wrong or missing story {id}");
        doc.plain_text(StoryRef::Part(id))
    };
    let paragraphs = doc
        .para_paths(StoryRef::Body)
        .into_iter()
        .map(|path| {
            let p = doc.para(StoryRef::Body, &path).unwrap();
            let mut text = p.text.clone();
            let bold = text
                .char_indices()
                .filter(|(_, c)| opts.formatting && (opts.spaces || !c.is_whitespace()))
                .map(|(i, _)| p.props_of_char(i).bold.unwrap_or(false))
                .collect();
            if !opts.spaces {
                text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            }
            if !opts.case {
                text = text.to_lowercase();
            }
            let boxes = p
                .objects_with_offsets()
                .flat_map(|(offset, obj)| obj.text_boxes().into_iter().map(move |id| (offset, story(id, PartKind::TextBox))))
                .collect();
            BodyParagraph { path, text, bold, boxes }
        })
        .collect();
    let sections = doc
        .sections()
        .into_iter()
        .map(|(end, section)| {
            (end, section.headers.default.map(|id| story(id, PartKind::Header)), section.footers.default.map(|id| story(id, PartKind::Footer)))
        })
        .collect();
    Endpoint { paragraphs, sections }
}

fn resolve(doc: &Document, command: &str, opts: Options) -> Endpoint {
    let mut s = Session::new(doc.clone());
    s.run(command, &json!({})).unwrap();
    endpoint(&s.doc, opts)
}

fn check(name: &str, original: &Document, revised: &Document, opts: Options) -> Result<(), TestCaseError> {
    let dir = TempTestDir::new("wc-compare-endpoints");
    let path = dir.path("revised.docx");
    crate::io::save_path(&path, revised).unwrap();
    let mut s = Session::new(original.clone());
    s.run(
        "review.compare",
        &json!({
            "path": path, "caseChanges": opts.case, "whiteSpace": opts.spaces,
            "formatting": opts.formatting, "level": if opts.character { "character" } else { "word" },
        }),
    )
    .unwrap();
    let reopened = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
    for (command, input) in [("review.rejectAll", original), ("review.acceptAll", revised)] {
        // Compare accepts prior changes on both sides before marking its own changes.
        let expected = if input.revisions.is_empty() { endpoint(input, opts) } else { resolve(input, "review.acceptAll", opts) };
        for (stage, compared) in [("memory", &s.doc), ("DOCX", &reopened)] {
            let actual = resolve(compared, command, opts);
            prop_assert_eq!(&actual, &expected, "{} {:?} {} {}", name, opts, stage, command);
        }
    }
    Ok(())
}

fn table(text: &str) -> Document {
    let mut d = Document::from_text("Top\nEnd");
    let mut t = Table::new(1, 1, 160.0);
    t.rows[0].cells[0] = Cell::with_text(text);
    d.body.insert(1, Arc::new(Block::Table(t)));
    d
}

fn boxed(text: &str, label: &str) -> Document {
    let mut s = Session::new(Document::from_text(text));
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.textBox", &json!({"text": label})).unwrap();
    s.doc
}

fn sections(text: &str) -> Document {
    let mut s = Session::new(Document::from_text("Cover"));
    s.run("insert.header", &json!({"text": "Head"})).unwrap();
    s.run("insert.footer", &json!({"text": "Foot"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": text})).unwrap();
    s.doc
}

#[test]
fn corpus() {
    use super::compare_tracked_deletions::doc_with_deleted_text;
    let plain = Document::from_text;
    let mut bold = Session::new(plain("A bold word"));
    bold.run("select.text", &json!({"text": "bold"})).unwrap();
    bold.run("format.bold", &json!({})).unwrap();
    for (name, original, revised) in [
        ("unchanged", plain("Keep"), plain("Keep")),
        ("edit", plain("The red cat."), plain("The blue cat.")),
        ("insert", plain("Top\nEnd"), plain("Top\nNew\nEnd")),
        ("delete", plain("Top\nOld\nEnd"), plain("Top\nEnd")),
        ("case and space", plain("A small  change"), plain("a small change")),
        ("format", plain("A bold word"), bold.doc),
        ("same table", table("Keep"), table("Keep")),
        ("insert before table", table("Keep"), {
            let mut d = table("Keep");
            d.body.insert(0, para_block(Paragraph::with_text("Preface", CharProps::default())));
            d
        }),
        ("same box", boxed("Keep", "Same"), boxed("Keep", "Same")),
        ("insert box", plain("Keep"), boxed("Keep", "Note")),
        ("delete box", boxed("Keep", "Note"), plain("Keep")),
        ("box story", boxed("Keep", "Old"), boxed("Keep", "New")),
        ("edit box anchor", boxed("Old", "Before"), boxed("New", "After")),
        ("edit second section", sections("Old"), sections("New")),
        ("prior deletions", doc_with_deleted_text("Draft red", "Draft "), doc_with_deleted_text("Draft blue", "Draft ")),
    ] {
        for bits in 0..16 {
            check(name, &original, &revised, Options::from_bits(bits)).unwrap();
        }
    }
}

#[test]
fn generated() {
    // Opt into the extended sweep with WORDCRAFT_COMPARE_CASES=2048.
    let cases = std::env::var("WORDCRAFT_COMPARE_CASES").map_or(24, |s| s.parse::<u32>().unwrap().clamp(1, 10_000));
    let config = Config { cases, rng_seed: RngSeed::Fixed(11795), failure_persistence: None, ..Config::default() };
    let text = || prop::collection::vec(prop::sample::select(vec!["Cat", "cat", "two  words", "café", "猫"]), 1..=4);
    TestRunner::new(config)
        .run(&(text(), text(), 0..16u8), |(a, b, bits)| {
            check("generated", &Document::from_text(&a.join("\n")), &Document::from_text(&b.join("\n")), Options::from_bits(bits))
        })
        .unwrap();
}
