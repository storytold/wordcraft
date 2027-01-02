//! Round trips through every format, malformed input and fuzzing.

use std::sync::Arc;

use wordcraft_doc::para::InlineObject;
use wordcraft_doc::{Align, Block, CharProps, Document, Paragraph, Table, para_block};

use crate::{export, import};
use craft_flow::{self as model, FBlock, Kind};

/// A small PNG made with `craft-image-codecs`.
fn png() -> Vec<u8> {
    let mut rgba = Vec::with_capacity(8 * 4 * 4);
    for _y in 0..4 {
        for x in 0..8 {
            rgba.extend_from_slice(&[(x * 30) as u8, 80, 160, 255]);
        }
    }
    let img = craft_image_codecs::Image::from_u8(8, 4, craft_image_codecs::ChannelLayout::Rgba, rgba).unwrap();
    craft_image_codecs::encode(&img, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default()).unwrap()
}

/// Headings, formatted runs, a link, nested lists, a table, a quote, code and a picture.
fn sample() -> Document {
    let mut d = Document::new();
    d.core.title = "Sample Title".into();
    d.core.creator = "Ada Writer".into();
    let mut blocks = Vec::new();
    blocks.push(para_block(Paragraph::with_text("Main Heading", CharProps::default()).styled("Heading1")));
    let mut p = Paragraph::with_text("Plain ", CharProps::default());
    let n = p.len();
    p.insert_text(n, "bold", &CharProps { bold: Some(true), ..Default::default() }).unwrap();
    let n = p.len();
    p.insert_text(n, " and ", &CharProps::default()).unwrap();
    let n = p.len();
    p.insert_text(n, "italic", &CharProps { italic: Some(true), ..Default::default() }).unwrap();
    let n = p.len();
    p.insert_text(n, " then ", &CharProps::default()).unwrap();
    let n = p.len();
    p.insert_text(n, "a link", &CharProps { link: Some("https://example.com/x".into()), ..Default::default() }).unwrap();
    let n = p.len();
    p.insert_text(n, ".", &CharProps::default()).unwrap();
    blocks.push(para_block(p));
    blocks.push(para_block(Paragraph::with_text("Second Level", CharProps::default()).styled("Heading2")));
    let bul = Arc::make_mut(&mut d.numbering).add_list(wordcraft_doc::ListKind::Bullet);
    let num = Arc::make_mut(&mut d.numbering).add_list(wordcraft_doc::ListKind::Numbered);
    for (t, nm, lvl) in [("first bullet", bul, 0u8), ("second bullet", bul, 0), ("nested bullet", bul, 1)] {
        let mut q = Paragraph::with_text(t, CharProps::default()).styled("ListParagraph");
        q.props.numbering = Some(wordcraft_doc::props::NumRef { num: nm, level: lvl });
        blocks.push(para_block(q));
    }
    blocks.push(para_block(Paragraph::with_text("Between lists", CharProps::default())));
    for t in ["step one", "step two"] {
        let mut q = Paragraph::with_text(t, CharProps::default()).styled("ListParagraph");
        q.props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
        blocks.push(para_block(q));
    }
    let mut t = Table::new(2, 2, 400.0);
    for (r, c, s) in [(0, 0, "Name"), (0, 1, "Value"), (1, 0, "alpha"), (1, 1, "42")] {
        t.rows[r].cells[c].blocks = vec![para_block(Paragraph::with_text(s, CharProps::default()))];
    }
    blocks.push(Arc::new(Block::Table(t)));
    blocks.push(para_block(Paragraph::with_text("A wise quote", CharProps::default()).styled("Quote")));
    let mut c = Paragraph::with_text("Centered text", CharProps::default());
    c.props.align = Some(Align::Center);
    blocks.push(para_block(c));
    let key = d.add_media(png(), "png");
    let mut ip = Paragraph::with_text("Picture: ", CharProps::default());
    let n = ip.len();
    ip.insert_object(
        n,
        InlineObject::Image {
            media: key,
            w: 60.0,
            h: 30.0,
            alt: "tiny".into(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        },
        &CharProps::default(),
    )
    .unwrap();
    blocks.push(para_block(ip));
    blocks.push(para_block(Paragraph::with_text("The end", CharProps::default())));
    d.body = blocks;
    d
}

fn flat(doc: &Document) -> Vec<FBlock> {
    model::from_doc(&wordcraft_docx::to_shared_model(doc).unwrap()).blocks
}

fn para_texts(doc: &Document) -> Vec<String> {
    fn walk(b: &[FBlock], out: &mut Vec<String>) {
        for x in b {
            match x {
                FBlock::Para(p) => {
                    let t = p.text();
                    if !t.trim().is_empty() {
                        out.push(t.trim().to_string());
                    }
                }
                FBlock::Table(t) => {
                    for r in &t.rows {
                        for c in r {
                            walk(&c.blocks, out);
                        }
                    }
                }
            }
        }
    }
    let mut v = Vec::new();
    walk(&flat(doc), &mut v);
    v
}

fn find_para<'a>(b: &'a [FBlock], text: &str) -> Option<&'a model::Para> {
    b.iter().find_map(|x| match x {
        FBlock::Para(p) if p.text().trim() == text => Some(p),
        _ => None,
    })
}

fn check_round_trip(ext: &str, rich: bool) {
    let d = sample();
    let bytes = export(ext, &d).expect("handled").expect("export");
    let back = import(ext, &bytes).expect("handled").unwrap_or_else(|e| panic!("{ext}: {e}"));
    let texts = para_texts(&back);
    for want in [
        "Main Heading",
        "Second Level",
        "first bullet",
        "second bullet",
        "nested bullet",
        "step one",
        "step two",
        "Name",
        "Value",
        "alpha",
        "42",
        "A wise quote",
        "Centered text",
        "The end",
    ] {
        assert!(texts.iter().any(|t| if rich { t.ends_with(want) } else { t.contains(want) }), "{ext}: missing {want:?} in {texts:?}");
    }
    let joined = texts.join("\n");
    assert!(joined.contains("Plain bold and italic then a link."), "{ext}: {joined}");
    if !rich {
        return;
    }
    let b = flat(&back);
    assert_eq!(find_para(&b, "Main Heading").map(|p| p.kind), Some(Kind::Heading(1)), "{ext}");
    assert_eq!(find_para(&b, "Second Level").map(|p| p.kind), Some(Kind::Heading(2)), "{ext}");
    assert_eq!(find_para(&b, "A wise quote").map(|p| p.kind), Some(Kind::Quote), "{ext}");
    if ext != "md" {
        assert_eq!(find_para(&b, "Centered text").and_then(|p| p.align), Some(craft_wordmodel::Align::Center), "{ext}");
    }
    let fb = find_para(&b, "first bullet").and_then(|p| p.list).expect("list");
    assert!(!fb.ordered && fb.level == 0, "{ext}");
    let nb = find_para(&b, "nested bullet").and_then(|p| p.list).expect("nested");
    assert_eq!(nb.level, 1, "{ext}");
    let s1 = find_para(&b, "step one").and_then(|p| p.list).expect("numbered");
    assert!(s1.ordered, "{ext}");
    assert!(find_para(&b, "Between lists").is_some_and(|p| p.list.is_none()), "{ext}");
    let body = find_para(&b, "Plain bold and italic then a link.").expect("para");
    let has = |t: &str, f: &dyn Fn(&model::Fmt) -> bool| body.inlines.iter().any(|i| matches!(i, model::Inline::Text(x, fm) if x == t && f(fm)));
    assert!(has("bold", &|f| f.bold && !f.italic), "{ext}: {:?}", body.inlines);
    assert!(has("italic", &|f| f.italic && !f.bold), "{ext}");
    assert!(has("a link", &|f| f.link.as_deref() == Some("https://example.com/x")), "{ext}: {:?}", body.inlines);
    let table = b.iter().find_map(|x| if let FBlock::Table(t) = x { Some(t) } else { None }).expect("table");
    assert_eq!(table.rows.len(), 2, "{ext}");
    assert_eq!(table.rows[1].iter().map(|c| c.text()).collect::<Vec<_>>(), vec!["alpha", "42"], "{ext}");
}

/// Two bullets directly followed by two numbered items.
fn bullets_then_numbers() -> Document {
    let mut d = Document::new();
    let bul = Arc::make_mut(&mut d.numbering).add_list(wordcraft_doc::ListKind::Bullet);
    let num = Arc::make_mut(&mut d.numbering).add_list(wordcraft_doc::ListKind::Numbered);
    let mut blocks = Vec::new();
    for (t, nm) in [("dot one", bul), ("dot two", bul), ("num one", num), ("num two", num)] {
        let mut q = Paragraph::with_text(t, CharProps::default()).styled("ListParagraph");
        q.props.numbering = Some(wordcraft_doc::props::NumRef { num: nm, level: 0 });
        blocks.push(para_block(q));
    }
    d.body = blocks;
    d
}

#[test]
fn numbered_list_after_bullets_keeps_its_kind() {
    let d = bullets_then_numbers();
    for ext in ["odt", "rtf"] {
        let bytes = export(ext, &d).expect("handled").expect("export");
        let back = import(ext, &bytes).expect("handled").expect("import");
        let b = flat(&back);
        let kind = |t: &str| find_para(&b, t).and_then(|p| p.list).map(|l| l.ordered);
        assert_eq!(kind("dot two"), Some(false), "{ext}");
        assert_eq!(kind("num one"), Some(true), "{ext}");
        assert_eq!(kind("num two"), Some(true), "{ext}");
    }
    let md = String::from_utf8(export("md", &d).expect("handled").expect("export")).unwrap();
    assert!(md.contains("1. num one") && md.contains("2. num two"), "{md}");
}

#[test]
fn markdown_list_items_that_start_like_blocks_keep_their_text() {
    for text in ["---", "--", "1. Intro", "# Agenda", "ordinary item"] {
        let mut d = Document::new();
        let bul = Arc::make_mut(&mut d.numbering).add_list(wordcraft_doc::ListKind::Bullet);
        let mut p = Paragraph::with_text(text, CharProps::default()).styled("ListParagraph");
        p.props.numbering = Some(wordcraft_doc::props::NumRef { num: bul, level: 0 });
        d.body = vec![para_block(p)];
        let bytes = export("md", &d).unwrap().unwrap();
        let blocks = flat(&import("md", &bytes).unwrap().unwrap());
        let [FBlock::Para(p)] = blocks.as_slice() else { panic!("{text}: {}", String::from_utf8_lossy(&bytes)) };
        assert_eq!(
            (p.text().as_str(), p.kind, p.list),
            (text, Kind::Normal, Some(model::ListInfo { ordered: false, level: 0, start: 1, ..Default::default() }))
        );
    }
}

#[test]
fn markdown_round_trip() {
    check_round_trip("md", true);
}

/// A code line of backticks must not be mistaken for the closing fence when the file comes
/// back: the writer's fence has to be one backtick longer than any content line.
#[test]
fn markdown_code_fence_outgrows_its_content() {
    let line = "`".repeat(100);
    let doc = import("md", format!("    {line}\n").as_bytes()).unwrap().unwrap();
    assert_eq!(doc.plain_text(Default::default()).trim(), line);
    let out = export("md", &doc).unwrap().unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains(&"`".repeat(101)), "the fence is longer than the content: {text}");
    let back = import("md", text.as_bytes()).unwrap().unwrap();
    assert_eq!(back.plain_text(Default::default()).trim(), line, "the code line survives a round trip");
}

/// The PNG dimensions of `bytes` (a PNG written by `craft-image-codecs`).
fn png_size(bytes: &[u8]) -> (u32, u32) {
    assert_eq!(bytes.get(..8), Some(&b"\x89PNG\r\n\x1a\n"[..]), "PNG signature");
    let get = |at: usize| u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    (get(16), get(20))
}

/// The picture is a real drawing: transparent background with a visible share of inked pixels in
/// several colours (shapes, strokes and text), not a blank image.
fn assert_visible_diagram_png(png: &[u8], title: &str) {
    let img = craft_image_codecs::decode(png).unwrap_or_else(|e| panic!("{title}: decode PNG: {e}"));
    assert_eq!(img.layout(), craft_image_codecs::ChannelLayout::Rgba, "{title}");
    let data = img.as_u8().unwrap_or_else(|| panic!("{title}: not 8-bit"));
    let pixels = data.chunks_exact(4);
    let total = data.len() / 4;
    let inked = pixels.clone().filter(|p| p[3] > 16 && (p[0] < 245 || p[1] < 245 || p[2] < 245)).count();
    assert!(inked > total / 50, "{title}: only {inked} of {total} pixels inked");
    let mut colours = std::collections::BTreeSet::new();
    for p in pixels.filter(|p| p[3] > 200) {
        colours.insert([p[0], p[1], p[2]]);
    }
    assert!(colours.len() >= 3, "{title}: only {} colours, expected shapes and text", colours.len());
}

/// The diagram picture in body block `index`, as (media bytes, width, height, alt text).
fn body_picture(doc: &Document, index: usize) -> (Vec<u8>, f32, f32, String) {
    let Some(Block::Para(p)) = doc.body.get(index).map(|b| &**b) else { panic!("block {index} is not a paragraph") };
    let Some(InlineObject::Image { media, w, h, alt, .. }) = p.objects.first() else { panic!("block {index} has no picture: {:?}", p.objects) };
    let bytes = doc.media.get(media).unwrap_or_else(|| panic!("missing media {media}")).to_vec();
    (bytes, *w, *h, alt.clone())
}

/// A ```mermaid block from the issue's example (Mermaid flowchart syntax with `<br/>` labels)
/// renders as an inline diagram picture, not loose code paragraphs.
#[test]
fn mermaid_flowchart_imports_as_diagram_picture() {
    let md = r#"# Architecture Workflow

```mermaid
flowchart TD
    Start["Initialize System<br/>(Ready State)"] --> Process["Run Execution Loop"]
    Process --> Check{"Is Validation Passed?"}
    Check -->|Yes| Output["Export Deliverable"]
    Check -->|No| Fallback["Log Diagnostic<br/>(Retry Later)"]
    Fallback --> Process
```

After."#;
    let (doc, warned) = crate::test_log::warnings(|| crate::markdown::import(md).unwrap());
    assert!(warned.is_empty(), "{warned:?}");
    let texts = para_texts(&doc);
    assert_eq!(texts, ["Architecture Workflow", "After."], "the diagram is not text: {texts:?}");
    let (png, w, h, alt) = body_picture(&doc, 1);
    let (pw, ph) = png_size(&png);
    assert!(pw >= 400 && ph >= 400, "a real drawing: {pw}x{ph}");
    assert_visible_diagram_png(&png, "flowchart");
    assert!((w / h - pw as f32 / ph as f32).abs() < 0.01, "aspect kept: {w}x{h} vs {pw}x{ph}");
    assert!(w > 100.0 && h > 100.0, "diagram size {w}x{h}");
    assert!(alt.starts_with("Mermaid diagram: flowchart TD"), "{alt}");
    assert_eq!(doc.media.len(), 1, "one picture");
    // Reopening compares the imported document with the file's own text; the picture bytes must
    // be the same every time.
    let again = crate::markdown::import(md).unwrap();
    assert!(doc.same_content(&again), "the rendered picture is deterministic");
}

/// Top-level blocks keep their source line numbers after a Mermaid block is turned into a
/// picture, so Markdown Source view and navigation map the caret to the right block.
#[test]
fn mermaid_diagram_keeps_markdown_block_line_mapping() {
    let md = "# Title\n\n```mermaid\nflowchart TD\n  A --> B\n```\n\nAfter.\n";
    let (doc, lines) = crate::markdown::import_on_with_lines(md, &wordcraft_doc::SectionProps::default()).unwrap();
    assert_eq!(doc.body.len(), 3);
    assert_eq!(lines, [0, 2, 7], "heading, diagram at its fence, and following paragraph");
}

/// Diagram types from the Mermaid syntax examples (https://mermaid.js.org/syntax/) all import as
/// pictures, with the Markdown around them intact. Several types exercise different layout
/// engines (graph, sequence, class, state, ER, pie, Gantt, journey, mind map, timeline, git
/// graph, quadrant, XY chart, packet).
#[test]
fn mermaid_documentation_examples_import_as_pictures() {
    let examples = [
        (
            "Sequence",
            "sequenceDiagram\n    Alice->>John: Hello John, how are you?\n    loop Healthcheck\n        John->>John: Fight against hypochondria\n    end\n    John-->>Alice: Great!\n",
        ),
        (
            "Class",
            "classDiagram\n    Animal <|-- Duck\n    Animal <|-- Fish\n    Animal : +int age\n    Animal : +String gender\n    Animal: +isMammal()\n",
        ),
        (
            "State",
            "stateDiagram-v2\n    [*] --> Still\n    Still --> [*]\n    Still --> Moving\n    Moving --> Still\n    Moving --> Crash\n    Crash --> [*]\n",
        ),
        ("ER", "erDiagram\n    CUSTOMER ||--o{ ORDER : places\n    ORDER ||--|{ LINE-ITEM : contains\n    CUSTOMER }|..|{ DELIVERY-ADDRESS : uses\n"),
        ("Pie", "pie title Pets adopted by volunteers\n    \"Dogs\" : 386\n    \"Cats\" : 85\n    \"Rats\" : 15\n"),
        (
            "Gantt",
            "gantt\n    title A Gantt Diagram\n    dateFormat YYYY-MM-DD\n    section Section\n        A task :a1, 2024-01-01, 30d\n        Another task :after a1, 20d\n",
        ),
        (
            "Journey",
            "journey\n    title My working day\n    section Go to work\n      Make tea: 5: Me\n      Go upstairs: 3: Me\n      Do work: 1: Me, Cat\n",
        ),
        ("Mindmap", "mindmap\n  root((mindmap))\n    Origins\n      Long history\n    Research\n      On effectiveness\n"),
        ("Timeline", "timeline\n    title History of Social Media Platform\n    2002 : LinkedIn\n    2004 : Facebook\n         : Google\n"),
        ("Git", "gitGraph\n    commit\n    branch develop\n    checkout develop\n    commit\n    checkout main\n    merge develop\n"),
        (
            "Quadrant",
            "quadrantChart\n    title Reach and engagement\n    x-axis Low Reach --> High Reach\n    y-axis Low Engagement --> High Engagement\n    quadrant-1 Expand\n    quadrant-2 Promote\n    quadrant-3 Re-evaluate\n    quadrant-4 Improve\n    Campaign A: [0.3, 0.6]\n",
        ),
        (
            "XY",
            "xychart-beta\n    title \"Sales Revenue\"\n    x-axis [jan, feb, mar, apr]\n    y-axis \"Revenue\" 4000 --> 11000\n    bar [5000, 6000, 7500, 8200]\n    line [5000, 6000, 7500, 8200]\n",
        ),
        ("Packet", "packet-beta\n    title TCP header\n    0-15: \"Source Port\"\n    16-31: \"Destination Port\"\n    32-63: \"Sequence Number\"\n"),
    ];
    let mut md = String::from("# Examples\n\n");
    for (title, source) in examples {
        md.push_str(&format!("## {title}\n\n```mermaid\n{source}```\n\nBetween {title}.\n\n"));
    }
    let (doc, warned) = crate::test_log::warnings(|| crate::markdown::import(&md).unwrap());
    assert!(warned.is_empty(), "{warned:?}");
    assert_eq!(doc.media.len(), examples.len(), "one picture per diagram");
    assert_eq!(doc.body.len(), 1 + examples.len() * 3, "heading, diagram and paragraph for each example");
    assert_eq!(doc.body[0].as_para().expect("title paragraph").plain_text(), "Examples");
    for (i, (title, _)) in examples.iter().enumerate() {
        let at = 1 + i * 3;
        let heading = doc.body[at].as_para().expect("heading paragraph");
        assert_eq!(heading.plain_text(), *title);
        let (png, w, h, alt) = body_picture(&doc, at + 1);
        let (pw, ph) = png_size(&png);
        assert!(pw > 10 && ph > 10 && png.len() > 500, "{title}: picture {pw}x{ph}, {} bytes", png.len());
        assert_visible_diagram_png(&png, title);
        assert!(w > 10.0 && h > 10.0, "{title}: {w}x{h}");
        assert!(alt.starts_with("Mermaid diagram:"), "{title}: {alt}");
        let para = doc.body[at + 2].as_para().expect("text paragraph");
        assert_eq!(para.plain_text(), format!("Between {title}."));
    }
}

/// Saving Markdown writes a rendered diagram back as its fenced `mermaid` block, not as a
/// picture placeholder, and the re-imported document has the same diagram picture.
#[test]
fn mermaid_markdown_export_restores_diagram_source() {
    let md = "# Workflow\n\n```mermaid\nflowchart TD\n  Start --> Stop\n```\n\nLast paragraph.\n";
    let doc = crate::markdown::import(md).unwrap();
    let out = crate::markdown::export(&doc).unwrap();
    assert!(out.contains("```mermaid\nflowchart TD\n  Start --> Stop\n```"), "{out}");
    assert!(!out.contains("image.png") && !out.contains("![Mermaid diagram"), "{out}");
    let back = crate::markdown::import(&out).unwrap();
    assert!(doc.same_content(&back), "the diagram and text survive a Markdown round trip");
}

/// Export matches each diagram picture by a unique temporary token, not by text that could be a
/// literal code example earlier in the document.
#[test]
fn mermaid_markdown_export_does_not_rewrite_matching_code_example() {
    let md = "```text\n![Mermaid diagram: flowchart TD](image.png)\n```\n\n```mermaid\nflowchart TD\n  A --> B\n```\n";
    let doc = crate::markdown::import(md).unwrap();
    let out = crate::markdown::export(&doc).unwrap();
    let literal = out.find("![Mermaid diagram: flowchart TD](image.png)").expect("code example kept");
    let fence = out.find("```mermaid\nflowchart TD\n  A --> B\n```").expect("diagram fence restored");
    assert!(literal < fence, "the code example stays before the diagram: {out}");
    assert_eq!(out.matches("```mermaid").count(), 1, "{out}");
}

/// A diagram source that mentions every export token prefix still exports: source text is
/// never searched for collision, only serialized document content is.
#[test]
fn mermaid_markdown_export_ignores_export_prefixes_in_source() {
    let prefixes: String = (0..64).map(|i| format!("WCMERMAIDEXPORT{i}TOKEN")).collect::<Vec<_>>().join(" ");
    let source = format!("flowchart TD\n%% {prefixes}\n  A --> B\n");
    let doc = crate::markdown::import(&format!("```mermaid\n{source}```\n")).unwrap();
    let out = crate::markdown::export(&doc).unwrap();
    assert!(out.contains("```mermaid\n") && out.contains("A --> B"), "{out}");
    assert!(!out.contains("image.png"), "{out}");
}

/// If every export token collides with document text, Markdown export reports an error rather
/// than silently writing image placeholders without the diagram source.
#[test]
fn mermaid_markdown_export_errors_when_every_token_collides() {
    let examples: String = (0..64).map(|i| format!("![WCMERMAIDEXPORT{i}TOKEN0END](image.png)\n")).collect();
    let md = format!("```text\n{examples}```\n\n```mermaid\nflowchart TD\n  A --> B\n```\n");
    let doc = crate::markdown::import(&md).unwrap();
    let error = crate::markdown::export(&doc).unwrap_err();
    assert!(error.contains("collides with document text"), "{error}");
}

/// A Mermaid picture inside a table cell has no block-level Markdown table representation:
/// export reports an error instead of emitting a malformed table row.
#[test]
fn mermaid_markdown_export_rejects_diagram_inside_table() {
    let doc = crate::markdown::import("```mermaid\nflowchart TD\n  A --> B\n```\n").unwrap();
    let picture = doc.body[0].clone();
    let mut table = Table::new(1, 1, 400.0);
    table.rows[0].cells[0].blocks = vec![picture];
    let mut doc = doc;
    doc.body = vec![Arc::new(Block::Table(table))];
    let error = crate::markdown::export(&doc).unwrap_err();
    assert!(error.contains("inside a table"), "{error}");
}

/// An unrelated PNG that merely carries a `wordcraft:mermaid` text key is not rewritten into a
/// Mermaid fence, because its pixels do not match the generated diagram fingerprint.
#[test]
fn mermaid_markdown_export_ignores_ordinary_png_with_mermaid_text_key() {
    let mut image = craft_image_codecs::Image::from_u8(2, 2, craft_image_codecs::ChannelLayout::Rgba, vec![255; 16]).unwrap();
    image.meta.text.push(("wordcraft:mermaid".into(), "flowchart TD\n  A --> B\n".into()));
    let png = craft_image_codecs::encode(&image, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default()).unwrap();
    let mut doc = Document::new();
    let media = doc.add_media(png, "png");
    let mut p = Paragraph::with_text("", CharProps::default());
    p.insert_object(
        0,
        InlineObject::Image {
            media,
            w: 20.0,
            h: 20.0,
            alt: "Mermaid diagram: flowchart TD".into(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        },
        &CharProps::default(),
    )
    .unwrap();
    doc.body = vec![para_block(p)];
    let out = String::from_utf8(export("md", &doc).unwrap().unwrap()).unwrap();
    assert!(!out.contains("```mermaid"), "{out}");
    assert!(out.contains("![Mermaid diagram: flowchart TD](image.png)"), "{out}");
}

/// Diagram restoration uses its PNG metadata, not the editable alt text: changing the label
/// still writes the Mermaid fence back.
#[test]
fn mermaid_markdown_export_ignores_edited_alt_text() {
    let doc = crate::markdown::import("```mermaid\nflowchart TD\n  A --> B\n```\n").unwrap();
    let mut doc = doc;
    let Block::Para(p) = &mut *Arc::make_mut(&mut doc.body[0]) else { panic!("diagram paragraph") };
    let Some(InlineObject::Image { alt, .. }) = p.objects.first_mut() else { panic!("diagram picture") };
    *alt = "Order processing workflow".into();
    let out = crate::markdown::export(&doc).unwrap();
    assert!(out.contains("```mermaid\nflowchart TD\n  A --> B\n```"), "{out}");
    assert!(!out.contains("image.png") && !out.contains("Order processing workflow"), "{out}");
}

/// A failed Mermaid block keeps its Code paragraph identity, so Markdown export writes a fenced
/// code block rather than un-fenced text.
#[test]
fn mermaid_failed_diagram_exports_fenced_code() {
    let doc = crate::markdown::import("Before.\n\n```mermaid\nflowchart TD\n  A --> \n```\n").unwrap();
    let out = crate::markdown::export(&doc).unwrap();
    assert!(out.contains("Before."), "{out}");
    assert!(out.contains("```\nflowchart TD\n  A --> \n```\n"), "{out}");
}

/// A list-contained fence is not treated as a top-level diagram: replacing it with a placeholder
/// would merge into the list item and lose its source. It stays as code in the list instead.
#[test]
fn mermaid_fence_inside_list_stays_code() {
    for md in ["- Item\n\n  ```mermaid\n  flowchart TD\n    A --> B\n  ```\n", "1. Item\n\n   ```mermaid\n   flowchart TD\n     A --> B\n   ```\n"] {
        let (doc, warned) = crate::test_log::warnings(|| crate::markdown::import(md).unwrap());
        assert!(warned.is_empty(), "{warned:?}");
        assert!(doc.media.is_empty(), "a list-contained fence is not rendered: {md:?}");
        let text = doc.plain_text(wordcraft_doc::StoryRef::Body);
        assert!(text.contains("Item") && text.contains("flowchart TD") && text.contains("A --> B"), "{text:?}");
        assert!(!text.contains('\u{E000}'), "no placeholder leaks into the document: {text:?}");
    }
    // A top-level fence indented up to three spaces is still top-level.
    let doc = crate::markdown::import("  ```mermaid\n  flowchart TD\n    A --> B\n  ```\n").unwrap();
    assert_eq!(doc.media.len(), 1, "indented top-level fence renders");
}

/// User paragraphs whose text equals a placeholder through HTML entities or Markdown escapes are
/// not mistaken for the generated heading when a real diagram follows them.
#[test]
fn mermaid_placeholder_cannot_collide_with_decoded_entity_text() {
    let md = "\u{E000}wordcraft\\-mermaid-0-0\u{E001}\n\n&#xE000;wordcraftmermaid0x0&#xE001;\n\n```mermaid\nflowchart TD\n  A --> B\n```\n";
    let doc = crate::markdown::import(md).unwrap();
    assert_eq!(doc.media.len(), 1, "the real diagram is rendered");
    let text = doc.plain_text(wordcraft_doc::StoryRef::Body);
    assert!(text.contains("\u{E000}wordcraft-mermaid-0-0\u{E001}"), "{text:?}");
    assert!(text.contains("\u{E000}wordcraftmermaid0x0\u{E001}"), "{text:?}");
    assert!(!text.contains("flowchart TD"), "{text:?}");
}

/// If source text conflicts with every placeholder prefix attempt, import stops trying and keeps
/// the Mermaid block as ordinary code instead of scanning unboundedly.
#[test]
fn mermaid_placeholder_prefix_conflicts_keep_diagram_as_code() {
    let conflicts: String = (0..8).map(|nonce| format!("\u{E000}wordcraftmermaid{nonce}x")).collect();
    let md = format!("{conflicts}\n\n```mermaid\nflowchart TD\n  A --> B\n```\n");
    let (doc, warned) = crate::test_log::warnings(|| crate::markdown::import(&md).unwrap());
    assert!(warned.iter().any(|w| w.contains("conflicts with Mermaid placeholder names")), "{warned:?}");
    assert!(doc.media.is_empty(), "no diagram is rendered when the placeholder namespace conflicts");
    let text = doc.plain_text(wordcraft_doc::StoryRef::Body);
    assert!(text.contains("flowchart TD") && text.contains("A --> B"), "{text:?}");
}

/// Packet ranges are bounded before the SVG renderer expands every bit into a cell.
#[test]
fn mermaid_packet_range_over_limit_falls_back_without_rendering() {
    let md = "```mermaid\npacket-beta\n0-100000000: \"x\"\n```\n";
    let (doc, warned) = crate::test_log::warnings(|| crate::markdown::import(md).unwrap());
    assert!(warned.iter().any(|w| w.contains("packet diagram") && w.contains("could not be rendered")), "{warned:?}");
    assert!(doc.media.is_empty(), "the huge packet diagram is not drawn");
    let Block::Para(code) = &*doc.body[0] else { panic!("not a paragraph") };
    assert!(code.plain_text().contains("packet-beta") && code.props.keep_lines == Some(true));
}

/// A mermaid example inside another language's fence is that language's code, not a diagram; a
/// tilde fence also works, and an unclosed mermaid fence still renders.
#[test]
fn mermaid_fence_rules_match_commonmark() {
    let md = "````markdown\n```mermaid\nflowchart TD\n  A --> B\n```\n````\n\n<!--\n```mermaid\nflowchart TD\n  Commented --- Out\n```\n-->\n\n~~~mermaid\nflowchart LR\n  X --> Y\n~~~\n\n```mermaid\npie\n  \"A\" : 1\n";
    let (doc, warned) = crate::test_log::warnings(|| crate::markdown::import(md).unwrap());
    assert!(warned.is_empty(), "{warned:?}");
    assert_eq!(doc.media.len(), 2, "only the two top-level mermaid fences render");
    let texts = doc.plain_text(wordcraft_doc::StoryRef::Body);
    assert!(texts.contains("```mermaid") && texts.contains("A --> B"), "the example stays literal code: {texts}");
    assert!(
        !texts.contains("Commented") && !texts.contains("X --> Y") && !texts.contains("pie"),
        "rendered or commented diagrams leave no source text: {texts}"
    );
}

/// Invalid Mermaid syntax keeps the source as one grouped code paragraph without spell checking,
/// and logs a warning saying so.
#[test]
fn invalid_mermaid_falls_back_to_one_non_proofed_code_paragraph() {
    let md = "Before.\n\n```mermaid\nflowchart TD\n  A --> \n```\n\nAfter.";
    let (doc, warned) = crate::test_log::warnings(|| crate::markdown::import(md).unwrap());
    assert!(warned.iter().any(|w| w.contains("Mermaid") && w.contains("could not be rendered")), "{warned:?}");
    assert!(doc.media.is_empty(), "no broken picture is added");
    let texts = para_texts(&doc);
    assert_eq!(texts, ["Before.", "flowchart TD\n  A -->", "After."], "diagram source is one paragraph: {texts:?}");
    let Block::Para(code) = &*doc.body[1] else { panic!("not a paragraph") };
    assert_eq!(code.plain_text(), "flowchart TD\n  A --> ", "the source is kept as written");
    assert_eq!(code.props.keep_lines, Some(true), "the fallback code card does not split across pages");
    let props = code.runs.first().expect("code run").props.clone();
    assert_eq!(props.no_proof, Some(true), "diagram syntax is not spell-checked");
}

/// An oversized Mermaid block is refused before parsing and stays as grouped source code.
#[test]
fn oversized_mermaid_block_falls_back_without_rendering() {
    let md = format!("```mermaid\nflowchart TD\n{}\n```\n", "A --> B\n".repeat(20_000));
    let (doc, warned) = crate::test_log::warnings(|| crate::markdown::import(&md).unwrap());
    assert!(warned.iter().any(|w| w.contains("over the 128 KB limit")), "{warned:?}");
    assert!(doc.media.is_empty(), "nothing is rendered");
    let Block::Para(code) = &*doc.body[0] else { panic!("not a paragraph") };
    assert!(code.plain_text().contains("flowchart TD") && code.props.keep_lines == Some(true));
}

#[test]
fn html_round_trip() {
    check_round_trip("html", true);
    let html = String::from_utf8(export("html", &sample()).unwrap().unwrap()).unwrap();
    assert!(html.contains("data:image/png;base64,"));
    let back = import("html", html.as_bytes()).unwrap().unwrap();
    assert_eq!(back.media.len(), 1, "picture survives");
    assert_eq!(back.core.title, "Sample Title");
}

#[test]
fn html_ruby_round_trip() {
    // #1681: a phonetic guide exports as `<ruby>` and opens back as one ruby object, its base
    // text still in the paragraph.
    let props = CharProps::default();
    let mut p = Paragraph::with_text("I read ", props.clone());
    let n = p.len();
    let ruby_obj = |base: &str, ruby: &str, base_size: f32| InlineObject::Ruby {
        base: base.into(),
        ruby: ruby.into(),
        align: Default::default(),
        size: base_size * 0.5,
        raise: base_size,
        base_size,
        lang: String::new(),
        props: Box::default(),
    };
    p.insert_object(n, ruby_obj("漢字", "かんじ", 20.0), &props).unwrap();
    let n = p.len();
    p.insert_text(n, " daily.", &props).unwrap();
    let mut d = Document::new();
    d.body = vec![para_block(p)];

    let html = String::from_utf8(export("html", &d).unwrap().unwrap()).unwrap();
    assert!(html.contains("<ruby>漢字<rt>かんじ</rt></ruby>"), "{html}");
    let back = import("html", html.as_bytes()).unwrap().unwrap();
    assert_eq!(back.plain_text(Default::default()), "I read 漢字 daily.");
    let ruby = back.body.iter().find_map(|b| match &**b {
        Block::Para(p) => p.objects.iter().find_map(|o| match o {
            InlineObject::Ruby { base, ruby, .. } => Some((base.as_str(), ruby.as_str())),
            _ => None,
        }),
        _ => None,
    });
    assert_eq!(ruby, Some(("漢字", "かんじ")));
}

#[test]
fn html_ruby_at_the_paragraph_start_keeps_a_leading_space() {
    // #1681: the ruby's base text goes through the text escaper with the paragraph-start state
    // taken before its formatting tags, so a leading space becomes `&nbsp;` instead of a space
    // HTML may collapse.
    let props = CharProps { bold: Some(true), ..Default::default() };
    let mut p = Paragraph::with_text("", CharProps::default());
    let n = p.len();
    p.insert_object(
        n,
        InlineObject::Ruby {
            base: " 漢字".into(),
            ruby: "かんじ".into(),
            align: Default::default(),
            size: 10.0,
            raise: 20.0,
            base_size: 20.0,
            lang: String::new(),
            props: Box::default(),
        },
        &props,
    )
    .unwrap();
    let mut d = Document::new();
    d.body = vec![para_block(p)];

    let html = String::from_utf8(export("html", &d).unwrap().unwrap()).unwrap();
    assert!(html.contains("<strong><ruby>&nbsp;漢字<rt>かんじ</rt></ruby></strong>"), "{html}");
}

#[test]
fn rtf_round_trip() {
    check_round_trip("rtf", true);
    let back = import("rtf", &export("rtf", &sample()).unwrap().unwrap()).unwrap().unwrap();
    assert_eq!(back.media.len(), 1, "picture survives");
    assert_eq!(back.core.title, "Sample Title");
    assert_eq!(back.core.creator, "Ada Writer");
}

/// A file the format cannot read is an error, not a blank document: the reader says what it
/// could not read, so the caller can say so too.
#[test]
fn a_format_that_cannot_be_read_is_an_error_not_a_blank_document() {
    let e = import("rtf", b"not an RTF document").unwrap().unwrap_err();
    assert!(e.contains("RTF"), "{e}");
}

/// Every HTML, Markdown, LaTeX, RTF and MHT importer and exporter propagates `to_shared` /
/// `from_shared` errors instead of falling back to an empty document or empty string.
#[test]
fn shared_conversion_errors_propagate_through_all_formats_without_empty_fallback() {
    let doc = sample();
    let page = wordcraft_doc::SectionProps::default();
    let mht_bytes = b"MIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/html\r\n\r\n<p>hello</p>\r\n--b--\r\n";
    let msg = "simulated shared conversion failure";
    let assert_err = |res: Result<String, String>, label: &str| {
        let e = res.unwrap_err();
        assert!(e.contains(msg), "{label}: {e}");
    };

    crate::with_shared_conversion_error(msg, || {
        assert_err(crate::html::import("<p>hello</p>").map(|_| String::new()), "html::import");
        assert_err(crate::html::import_page("<p>hello</p>", &|_| None).map(|_| String::new()), "html::import_page");
        assert_err(crate::html::import_with("<p>hello</p>", &|_| None).map(|_| String::new()), "html::import_with");
        assert_err(crate::html::import_on("<p>hello</p>", &|_| None, &page).map(|_| String::new()), "html::import_on (section)");
        assert_err(crate::html::export(&doc), "html::export");
        assert_err(crate::html::export_fragment(&doc), "html::export_fragment");

        assert_err(crate::markdown::import("hello").map(|_| String::new()), "markdown::import");
        assert_err(crate::markdown::import_on("hello", &page).map(|_| String::new()), "markdown::import_on (section)");
        assert_err(crate::markdown::import_on_with_lines("hello", &page).map(|_| String::new()), "markdown::import_on_with_lines (section)");
        assert_err(crate::markdown::export(&doc), "markdown::export");

        assert_err(crate::latex::import(b"hello").map(|_| String::new()), "latex::import");
        assert_err(crate::latex::import_on(b"hello", &page).map(|_| String::new()), "latex::import_on");
        assert_err(crate::latex::export(&doc), "latex::export");

        assert_err(crate::rtf::import(br"{\rtf1 hello}").map(|_| String::new()), "rtf::import");
        assert_err(crate::rtf::export(&doc), "rtf::export");

        assert_err(crate::mht::import(mht_bytes).map(|_| String::new()), "mht::import (section)");
        assert_err(crate::mht::import_on(mht_bytes, &page).map(|_| String::new()), "mht::import_on (section)");

        for (ext, bytes) in [("html", b"<p>hello</p>" as &[u8]), ("md", b"hello"), ("tex", b"hello"), ("rtf", br"{\rtf1 hello}"), ("mht", mht_bytes)]
        {
            assert_err(import(ext, bytes).unwrap().map(|_| String::new()), &format!("import({ext})"));
            assert_err(crate::import_on(ext, bytes, &page).unwrap().map(|_| String::new()), &format!("import_on({ext})"));
        }
        for ext in ["html", "md", "tex", "rtf"] {
            assert_err(export(ext, &doc).unwrap().map(|_| String::new()), &format!("export({ext})"));
            assert_err(
                crate::export_with(ext, &doc, &crate::ExportOptions { comments: true }).unwrap().map(|_| String::new()),
                &format!("export_with({ext})"),
            );
        }
    });

    // For `import_on` helpers that first convert `page` via `shared_section`, also verify that
    // a `from_shared` failure after `shared_section` succeeds still propagates as an error.
    for (label, res) in [
        (
            "html::import_on (from_shared)",
            crate::with_shared_conversion_error_after(1, msg, || crate::html::import_on("<p>hello</p>", &|_| None, &page)),
        ),
        ("markdown::import_on (from_shared)", crate::with_shared_conversion_error_after(1, msg, || crate::markdown::import_on("hello", &page))),
        (
            "markdown::import_on_with_lines (from_shared)",
            crate::with_shared_conversion_error_after(1, msg, || crate::markdown::import_on_with_lines("hello", &page).map(|(d, _)| d)),
        ),
        ("mht::import_on (from_shared)", crate::with_shared_conversion_error_after(1, msg, || crate::mht::import_on(mht_bytes, &page))),
    ] {
        assert_err(res.map(|_| String::new()), label);
    }
}

#[test]
fn odt_round_trip() {
    check_round_trip("odt", true);
    let bytes = export("odt", &sample()).unwrap().unwrap();
    assert!(bytes.starts_with(b"PK"));
    assert_eq!(bytes.get(30..38), Some(&b"mimetype"[..]), "mimetype is the first entry");
    let back = import("odt", &bytes).unwrap().unwrap();
    assert_eq!(back.media.len(), 1, "picture survives");
    assert_eq!(back.core.title, "Sample Title");
    assert_eq!(back.core.creator, "Ada Writer");
}

#[test]
fn open_document_import_on_reports_section_conversion_errors() {
    // Original synthetic ODT, OTT and FODT without a page layout, so they use the supplied paper size.
    let ns = concat!(
        r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" "#,
        r#"xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.3""#,
    );
    let body = "<office:body><office:text><text:p>Page geometry</text:p></office:text></office:body>";
    let packaged = |mime: &str| {
        let content = format!("<office:document-content {ns}>{body}</office:document-content>");
        let mut zip = craft_zip::Writer::new();
        zip.add("mimetype", mime.as_bytes(), craft_zip::Compression::Stored).unwrap();
        zip.add("content.xml", content.as_bytes(), craft_zip::Compression::Stored).unwrap();
        zip.finish().unwrap()
    };
    let flat = format!(r#"<office:document {ns} office:mimetype="{}">{body}</office:document>"#, crate::odt::TEXT_MIME);
    let cases = [("odt", packaged(crate::odt::TEXT_MIME)), ("ott", packaged(crate::odt::TEMPLATE_MIME)), ("fodt", flat.into_bytes())];
    let page = wordcraft_doc::SectionProps { page_w: 505.0, page_h: 731.0, ..Default::default() };
    let message = "OpenDocument page conversion failed";
    for (ext, bytes) in cases {
        let open = || crate::import_on(ext, &bytes, &page).unwrap();
        let doc = open().unwrap();
        assert_eq!((doc.last_section.page_w, doc.last_section.page_h), (page.page_w, page.page_h), "{ext}");
        assert_eq!(doc.plain_text(wordcraft_doc::StoryRef::Body), "Page geometry", "{ext}");
        assert_eq!(crate::with_shared_conversion_error(message, open).unwrap_err(), message, "{ext}");
    }
}

/// A flat ODT on A4 with a header and a footer, their bands' minimum heights (`fo:min-height`)
/// stated, and two body paragraphs.
fn flat_odt_with_bands(header: &str, footer: &str) -> Vec<u8> {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" office:version="1.3" office:mimetype="application/vnd.oasis.opendocument.text">
 <office:automatic-styles><style:page-layout style:name="pm1"><style:page-layout-properties fo:page-width="21cm" fo:page-height="29.7cm" fo:margin-top="2cm" fo:margin-bottom="1.5cm" fo:margin-left="2cm" fo:margin-right="2cm"/><style:header-style><style:header-footer-properties fo:min-height="{header}" fo:margin-bottom="0.25cm"/></style:header-style><style:footer-style><style:header-footer-properties fo:min-height="{footer}" fo:margin-top="0.5cm"/></style:footer-style></style:page-layout></office:automatic-styles>
 <office:master-styles><style:master-page style:name="Standard" style:page-layout-name="pm1"><style:header><text:p>H</text:p></style:header><style:footer><text:p>F</text:p></style:footer></style:master-page></office:master-styles>
 <office:body><office:text><text:p>a</text:p><text:p>b</text:p></office:text></office:body>
</office:document>"#
    )
    .into_bytes()
}

#[test]
fn a_header_band_as_tall_as_the_page_leaves_the_text_room() {
    // #5806: a header's min-height raised to the page height (to fit a full-page picture) made the
    // text's top margin the page's bottom edge, so each page drew one line off the paper and the
    // rest of the text was lost. The bands grow the margins only while the text keeps half an
    // inch, as Page Setup's margins must.
    let cm = |v: f32| v * 72.0 / 2.54;
    let near = |a: f32, b: f32| (a - b).abs() < 0.05;
    let room = |header: &str, footer: &str| {
        let doc = import("fodt", &flat_odt_with_bands(header, footer)).unwrap().unwrap();
        let s = doc.last_section.clone();
        (s.page_h - s.margin_top - s.margin_bottom, s)
    };
    let (left, s) = room("29.7cm", "1cm");
    assert!(left >= 36.0 - 0.05, "text room {left}: {s:?}");
    // The header still starts at the page margin; the text right after as much band as fits.
    assert!(near(s.header, cm(2.0)) && near(s.margin_top, s.page_h - cm(3.0) - 36.0), "{s:?}");
    // A footer as tall as the page leaves it too, and so do both at once.
    let (left, s) = room("0.5cm", "29.7cm");
    assert!(left >= 36.0 - 0.05 && near(s.margin_top, cm(2.75)), "text room {left}: {s:?}");
    let (left, s) = room("29.7cm", "29.7cm");
    assert!(left >= 36.0 - 0.05, "text room {left}: {s:?}");
    // Bands that fit are as stated.
    let (_, s) = room("0.5cm", "1cm");
    assert!(near(s.margin_top, cm(2.75)) && near(s.margin_bottom, cm(3.0)), "{s:?}");
}

#[test]
fn latex_round_trip() {
    check_round_trip("tex", true);
    let tex = String::from_utf8(export("tex", &sample()).unwrap().unwrap()).unwrap();
    assert!(tex.starts_with("% Written by WordCraft") && tex.contains("\\documentclass{article}"), "{tex}");
    assert!(tex.contains("\\section*{Main Heading}") && tex.contains("\\subsection*{Second Level}"), "{tex}");
    assert!(tex.contains("\\textbf{bold}") && tex.contains("\\textit{italic}"), "{tex}");
    assert!(tex.contains("\\href{https://example.com/x}{a link}"), "{tex}");
    assert!(tex.contains("\\begin{itemize}") && tex.contains("\\begin{enumerate}") && tex.contains("\\begin{quote}"), "{tex}");
    assert!(tex.contains("\\begin{tabular}") && tex.contains("\\begin{center}"), "{tex}");
    assert!(tex.contains("\\textit{[Picture: tiny]}"), "pictures leave their alternative text: {tex}");
    assert!(tex.contains("pdftitle={Sample Title}") && tex.contains("pdfauthor={Ada Writer}"), "{tex}");
    assert!(tex.trim_end().ends_with("\\end{document}"));
    // Exported LaTeX parses back to the same metadata.
    let back = import("tex", tex.as_bytes()).unwrap().unwrap();
    assert_eq!(back.core.title, "", "pdftitle isn't \\title");
    for ext in ["tex", "latex", "ltx", ".TEX"] {
        assert!(import(ext, b"x").is_some() && export(ext, &Document::new()).is_some(), "{ext}");
    }
}

#[test]
fn page_break_char_splits_paragraph() {
    let mut d = Document::new();
    d.body = vec![para_block(Paragraph::with_text("num two\u{c}Page two", CharProps::default()))];
    let b = flat(&d);
    assert!(matches!(&b[..], [FBlock::Para(a), FBlock::Para(c)] if a.text() == "num two" && !a.page_break && c.text() == "Page two" && c.page_break));
    let txt = String::from_utf8(export("txt", &d).unwrap().unwrap()).unwrap();
    assert!(!txt.contains("twoPage"), "{txt:?}");
    let odt = import("odt", &export("odt", &d).unwrap().unwrap()).unwrap().unwrap();
    let b = flat(&odt);
    assert!(b.iter().any(|x| matches!(x, FBlock::Para(p) if p.text().trim() == "Page two" && p.page_break)));
}

#[test]
fn txt_round_trip() {
    check_round_trip("txt", false);
    let d = import("txt", "a\r\nb\nc".as_bytes()).unwrap().unwrap();
    assert_eq!(d.plain_text(wordcraft_doc::StoryRef::Body), "a\nb\nc");
    // UTF-16 LE with BOM, UTF-16 without BOM, Windows-1252.
    let mut u16le = vec![0xFF, 0xFE];
    for u in "héllo".encode_utf16() {
        u16le.extend(u.to_le_bytes());
    }
    assert_eq!(import("txt", &u16le).unwrap().unwrap().plain_text(Default::default()), "héllo");
    let raw: Vec<u8> = "hello world".encode_utf16().flat_map(|u| u.to_be_bytes()).collect();
    assert_eq!(import("txt", &raw).unwrap().unwrap().plain_text(Default::default()), "hello world");
    assert_eq!(import("txt", &[0x63, 0x61, 0x66, 0xE9, 0x80]).unwrap().unwrap().plain_text(Default::default()), "café€");
}

#[test]
fn txt_export_writes_symbol_font_text_as_unicode() {
    let mut d = Document::from_text("Done J\u{F0FC}");
    d.format_range(&wordcraft_doc::Pos::body(0, 5), &wordcraft_doc::Pos::body(0, 9), &|c| c.font = Some("Wingdings".into())).unwrap();
    let out = export("txt", &d).unwrap().unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "Done \u{263A}\u{2713}");
}

/// #1080: `txt` export (and so `wordcraft-cli text`) keeps list labels, so a list item reads
/// apart from an ordinary paragraph.
#[test]
fn txt_export_keeps_list_labels() {
    let mut d = Document::new();
    let bul = Arc::make_mut(&mut d.numbering).add_list(wordcraft_doc::ListKind::Bullet);
    let mut p = Paragraph::with_text("alpha", CharProps::default());
    p.props.numbering = Some(wordcraft_doc::props::NumRef { num: bul, level: 0 });
    d.body = vec![para_block(p), para_block(Paragraph::with_text("plain", CharProps::default()))];
    let out = String::from_utf8(export("txt", &d).unwrap().unwrap()).unwrap();
    let mut lines = out.split("\r\n");
    assert!(lines.next().is_some_and(|l| l.contains("alpha") && !l.starts_with("alpha")), "{out:?}");
    assert_eq!(lines.next(), Some("plain"));
}

/// #569: a file with an extension we don't know opens as text when it is text (a playlist), and
/// a binary file is told apart.
#[test]
fn text_sniffing() {
    use crate::txt::is_text;
    assert!(is_text(b""));
    assert!(is_text(b"#EXTM3U\r\n#EXTINF:123,Artist - Title\r\nC:\\Music\\song.mp3\r\n"));
    assert!(is_text("#EXTM3U\n#EXTINF:-1,Мелодия — ünïcødé\nhttp://x/y.mp3\n".as_bytes()));
    assert!(is_text(&[0x23, 0x45, 0x58, 0x54, 0xE9, 0x0D, 0x0A, 0x1A])); // Windows-1252, DOS ^Z
    assert!(is_text(&[0xEF, 0xBB, 0xBF, b'a']));
    let u16le: Vec<u8> = "#EXTM3U\r\n".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    assert!(is_text(&u16le));
    assert!(!is_text(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"));
    assert!(!is_text(b"PK\x03\x04\x14\0\x06\0"));
    assert!(!is_text(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n"));
    assert!(!is_text(&[0x7F, b'E', b'L', b'F', 2, 1, 1, 3, 4, 5, 6, 7, 8]));
    // Odd-length bytes with zeros mixed in: binary, not UTF-16.
    assert!(!is_text(&[1, 0, 2, 0, 3]));
}

#[test]
fn dispatch_unknown() {
    assert!(import("xyz", b"").is_none());
    assert!(export("docx", &Document::new()).is_none());
    assert!(import(".MD", b"# x").is_some());
}

#[test]
fn rtf_merged_cells_and_lists() {
    let mut d = Document::new();
    let mut t = Table::new(3, 2, 300.0);
    t.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("tall", CharProps::default()))];
    t.rows[0].cells[0].props.vmerge = wordcraft_doc::props::VMerge::Restart;
    t.rows[1].cells[0].props.vmerge = wordcraft_doc::props::VMerge::Continue;
    d.body = vec![Arc::new(Block::Table(t))];
    d.ensure_nonempty();
    for ext in ["rtf", "html", "odt"] {
        let back = import(ext, &export(ext, &d).unwrap().unwrap()).unwrap().unwrap();
        let Some(Block::Table(bt)) = back.body.first().map(|b| &**b) else { panic!("{ext}: no table") };
        assert_eq!(bt.rows.len(), 3, "{ext}");
        assert_eq!(bt.rows[0].cells[0].props.vmerge, wordcraft_doc::props::VMerge::Restart, "{ext}");
        assert_eq!(bt.rows[1].cells[0].props.vmerge, wordcraft_doc::props::VMerge::Continue, "{ext}");
    }
}

#[test]
fn markdown_text_shapes() {
    let md = String::from_utf8(export("md", &sample()).unwrap().unwrap()).unwrap();
    assert!(md.contains("# Main Heading"));
    assert!(md.contains("**bold**") && md.contains("*italic*"));
    assert!(md.contains("[a link](https://example.com/x)"));
    assert!(md.contains("- first bullet") && md.contains("    - nested bullet") && md.contains("1. step one"));
    assert!(md.contains("| Name | Value |"));
    assert!(md.contains("> A wise quote"));
    assert!(md.contains("![tiny]("));
}

#[test]
fn code_blocks_and_rules() {
    let d = import("md", b"```\nfn main() {}\n  indented\n```\n\n***\n\nafter").unwrap().unwrap();
    let b = flat(&d);
    assert!(matches!(&b[0], FBlock::Para(p) if p.kind == Kind::Code && p.text() == "fn main() {}"));
    assert!(matches!(&b[1], FBlock::Para(p) if p.kind == Kind::Code && p.text() == "  indented"));
    assert!(matches!(&b[2], FBlock::Para(p) if p.kind == Kind::Rule));
    for ext in ["md", "html", "rtf", "odt", "tex"] {
        let back = import(ext, &export(ext, &d).unwrap().unwrap()).unwrap().unwrap();
        let bb = flat(&back);
        assert!(bb.iter().any(|x| matches!(x, FBlock::Para(p) if p.kind == Kind::Code && p.text() == "  indented")), "{ext}: {bb:?}");
        assert!(bb.iter().any(|x| matches!(x, FBlock::Para(p) if p.kind == Kind::Rule)), "{ext}: {bb:?}");
    }
}

#[test]
#[cfg_attr(coverage, ignore = "coverage instrumentation skews the measured time")]
fn deep_nesting_is_bounded() {
    let html = "<div><table><tr><td>".repeat(5000) + "x";
    let d = import("html", html.as_bytes()).unwrap().unwrap();
    assert!(d.plain_text(Default::default()).contains('x'));
    let rtf = format!("{{\\rtf1 {}x{}}}", "{\\b ".repeat(100_000), "}".repeat(100_000));
    let d = import("rtf", rtf.as_bytes()).unwrap().unwrap();
    assert!(d.plain_text(Default::default()).contains('x'));
    let md = ">".repeat(10_000) + " deep";
    assert!(import("md", md.as_bytes()).unwrap().is_ok());
    let md = (0..200).map(|i| format!("{}- item", "  ".repeat(i))).collect::<Vec<_>>().join("\n");
    assert!(import("md", md.as_bytes()).unwrap().is_ok());
    let md = "[".repeat(5000) + &"](x)".repeat(5000);
    assert!(import("md", md.as_bytes()).unwrap().is_ok());
    let md = "*a ".repeat(20_000);
    assert!(import("md", md.as_bytes()).unwrap().is_ok());
    let tex = "{\\textbf{".repeat(50_000) + "x";
    assert!(import("tex", tex.as_bytes()).unwrap().unwrap().plain_text(Default::default()).contains('x'));
    let tex = "\\begin{itemize}\\item ".repeat(10_000) + "deep";
    assert!(import("tex", tex.as_bytes()).unwrap().unwrap().plain_text(Default::default()).contains("deep"));
    let tex = "\\begin{tabular}{l}".repeat(2_000) + "cell";
    assert!(import("tex", tex.as_bytes()).unwrap().is_ok());
    let tex = format!("${}x{}$", "\\frac{".repeat(10_000), "}".repeat(10_000));
    assert!(import("tex", tex.as_bytes()).unwrap().is_ok());
    // `*{n}{…}` column specs: nested 100k deep (the repeat recursed without a limit and overflowed
    // the stack), and repeats multiplying past what a table holds (64^30 columns).
    let tex = format!("\\begin{{tabular}}{{{}l{}}}x\\end{{tabular}}", "*{1}{".repeat(100_000), "}".repeat(100_000));
    assert!(import("tex", tex.as_bytes()).unwrap().unwrap().plain_text(Default::default()).contains('x'));
    let tex = format!("\\begin{{tabular}}{{{}p{{1cm}}{}}}x\\end{{tabular}}", "*{64}{".repeat(30), "}".repeat(30));
    assert!(import("tex", tex.as_bytes()).unwrap().unwrap().plain_text(Default::default()).contains('x'));
    // An equation of unmatched `(`: finding each group rescanned to the end of the input, so
    // exporting it was quadratic (50k took seconds; 200k would take minutes).
    let started = std::time::Instant::now();
    let latex = crate::latex::linear_to_latex(&"(".repeat(200_000));
    assert_eq!(latex.len(), 200_000);
    assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
    // Brackets that do match, nested 100k deep: each group was copied out before looking for
    // the `/` of a fraction, which was quadratic as well.
    let started = std::time::Instant::now();
    let nested = format!("{}x{}", "(".repeat(100_000), ")".repeat(100_000));
    assert_eq!(crate::latex::linear_to_latex(&nested).len(), 200_001);
    assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
    assert_eq!(crate::latex::linear_to_latex("(a)/(b)"), "\\frac{a}{b}");
    assert_eq!(crate::latex::linear_to_latex("((a)/(b))/(c)"), "\\frac{\\frac{a}{b}}{c}");
    // `\begin{` never closed: the name was looked for through the whole rest of the file.
    let started = std::time::Instant::now();
    let tex = "\\begin{".repeat(300_000);
    assert!(import("tex", tex.as_bytes()).unwrap().is_ok());
    assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
}

/// An equation inserted or edited in WordCraft stores this crate's linear text, which writes a script
/// on a script as `〖a^b〗^c` (#6075). LaTeX export turns that into a TeX group; the brackets
/// themselves can't be set by the export's preamble.
#[test]
fn a_script_on_a_script_exports_as_a_tex_group() {
    use wordcraft_doc::math::{MNode, MRun, ScriptKind, to_linear};
    let run = |t: &str| vec![MNode::Run(MRun::new(t))];
    let sup = |base, s| MNode::Script { kind: ScriptKind::Sup, base, sub: Vec::new(), sup: s };
    let linear = to_linear(&[sup(vec![sup(run("a"), run("b"))], run("c"))]);
    assert_eq!(crate::latex::linear_to_latex(&linear), "{a^b}^c", "{linear}");
    // The same through a whole `.tex` export of a document holding that equation: the stored
    // linear text comes out as a TeX group, with no `〖`/`〗` left for pdflatex to stop on.
    let mut p = Paragraph::with_text("See ", CharProps::default());
    let n = p.len();
    p.insert_object(n, InlineObject::Equation { linear: linear.clone(), display: false, math: Default::default() }, &CharProps::default()).unwrap();
    let mut d = Document::new();
    d.body = vec![para_block(p)];
    let tex = String::from_utf8(export("tex", &d).unwrap().unwrap()).unwrap();
    assert!(tex.contains("{a^b}^c") && !tex.contains('〖') && !tex.contains('〗'), "{tex}");
}

/// What a document says in an equation or a bookmark name is not written to the exported file as
/// TeX commands: compiling the export must not read files or run programs the document names.
#[test]
fn latex_export_carries_no_commands_from_the_document() {
    let tex = crate::latex::linear_to_latex("\\input secret.txt \\immediate\\write18\\bgroup id\\egroup \\csname x\\endcsname");
    for cmd in ["\\input", "\\immediate", "\\write", "\\bgroup", "\\egroup", "\\csname", "\\endcsname"] {
        assert!(!tex.contains(cmd), "{cmd} in {tex}");
    }
    assert!(tex.contains("\\backslash input"), "{tex}");
    // `^^5c` is how TeX spells a backslash: two carets never come out side by side.
    for linear in ["a^^5cinput secret.txt ", "a^^^^5cinput", "x^(^^5cinput)", "^^5cinput"] {
        assert!(!crate::latex::linear_to_latex(linear).contains("^^"), "{linear}");
    }
    let deep = format!("{}^^5cinput x{}", "x^(".repeat(40), ")".repeat(40));
    assert!(!crate::latex::linear_to_latex(&deep).contains("^^"));
    // Symbols, functions and font switches are still commands.
    assert_eq!(crate::latex::linear_to_latex("\\alpha+\\sin x+\\mathbb R"), "\\alpha+\\sin x+\\mathbb R");
    assert_eq!(crate::latex::linear_to_latex("x^2^3"), "x^2^3");
    // The same through a whole file, and for a bookmark name.
    let d = crate::latex::import("Text $\\input secret.txt $ and \\hypertarget{^^5cinput secret.txt ^^5c}{here}.".as_bytes()).unwrap();
    let out = String::from_utf8(export("tex", &d).unwrap().unwrap()).unwrap();
    assert!(!out.contains("\\input") && !out.contains("^^"), "{out}");
}

/// Many labels in a row, with or without spaces between, are read in linear time (looking back
/// past them for the last text made a megabyte of labels take tens of seconds), and labels
/// separated by text are all kept.
#[test]
#[cfg_attr(coverage, ignore = "coverage instrumentation skews the measured time")]
fn latex_labels_in_a_row_are_read_in_linear_time() {
    let started = std::time::Instant::now();
    for src in ["\\label{a} ".repeat(100_000) + "x", "\\label{a}".repeat(100_000) + "x", "\\hypertarget{a}{} ".repeat(100_000)] {
        let d = crate::latex::import(src.as_bytes()).unwrap();
        assert!(d.body.len() <= 2);
    }
    assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
    let d = crate::latex::import("\\label{one}First \\label{two}second \\label{three}third.".as_bytes()).unwrap();
    let p = d.para_at(&wordcraft_doc::Pos::body(0, 0)).unwrap();
    let names: Vec<&str> = p
        .objects
        .iter()
        .filter_map(|o| if let wordcraft_doc::InlineObject::BookmarkStart { name } = o { Some(name.as_str()) } else { None })
        .collect();
    assert_eq!(names, ["one", "two", "three"]);
    assert_eq!(d.plain_text(wordcraft_doc::StoryRef::Body).replace('\u{FFFC}', ""), "First second third.");
}

#[test]
fn garbage_never_panics() {
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    for len in [0usize, 1, 7, 64, 513, 4096] {
        let bytes: Vec<u8> = (0..len)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed as u8
            })
            .collect();
        for ext in ["txt", "md", "html", "rtf", "odt", "tex"] {
            let _ = import(ext, &bytes);
        }
        let mut rtf = b"{\\rtf1".to_vec();
        rtf.extend(&bytes);
        let _ = import("rtf", &rtf);
        let mut odt = b"PK\x03\x04".to_vec();
        odt.extend(&bytes);
        let _ = import("odt", &odt);
    }
    // A zip that is not an ODF text document.
    let mut z = craft_zip::Writer::new();
    z.add("mimetype", b"application/zip", craft_zip::Compression::Stored).unwrap();
    let bytes = z.finish().unwrap();
    assert!(import("odt", &bytes).unwrap().is_err());
}

#[test]
fn hostile_rtf_bits() {
    for s in [
        &b"{\\rtf1 \\u-1? \\u99999999999? \\'zz \\bin999999999 }"[..],
        b"{\\rtf1{\\pict\\pngblip 89504e47zz}}",
        b"{\\rtf1\\trowd\\cellx-5 \\intbl a\\cell\\row\\row\\cell}",
        b"{\\rtf1 }}}}}}{{{{",
        b"{\\rtf1\\fs-99999 \\cf999 \\f-3 x\\par}",
    ] {
        let _ = import("rtf", s).unwrap();
    }
    // #1653: a flood of multibyte code-page bytes (leads and trails, raw and escaped) decodes as a
    // stream and never panics or grows a buffer with the input.
    let mut rtf = b"{\\rtf1\\ansi\\ansicpg932 ".to_vec();
    rtf.resize(rtf.len() + 200_000, 0x93);
    rtf.extend_from_slice(b"\\'fa\\par\\'93");
    assert!(import("rtf", &rtf).unwrap().is_ok());
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig { cases: 128, ..Default::default() })]

    #[test]
    fn fuzz_markdown(s in "[ -~\\n\\t*_`#>|\\[\\]()!~-]{0,300}") {
        let d = import("md", s.as_bytes()).unwrap().unwrap();
        let _ = export("md", &d).unwrap().unwrap();
    }

    #[test]
    fn fuzz_html(s in "(<(/)?(p|b|i|ul|ol|li|table|tr|td|th|pre|blockquote|a href=x|img src=data:,|br|h2|span style='color:red')>|[a-z &;#<>\"'=]){0,120}") {
        let d = import("html", s.as_bytes()).unwrap().unwrap();
        let _ = export("html", &d).unwrap().unwrap();
    }

    #[test]
    fn fuzz_rtf(s in "(\\{|\\}|\\\\[a-z]{1,8}-?[0-9]{0,4} ?|\\\\'[0-9a-f]{2}|\\\\\\*|[a-z ;]){0,150}") {
        let src = format!("{{\\rtf1 {s}");
        let d = import("rtf", src.as_bytes()).unwrap().unwrap();
        let _ = export("rtf", &d).unwrap().unwrap();
    }

    #[test]
    fn fuzz_latex(s in "(\\\\(begin|end)\\{(itemize|tabular|verbatim|quote|center|x)\\}|\\\\[a-zA-Z]{1,8}\\*?|\\\\[^a-zA-Z]|[{}\\[\\]$&%~^_#]|\n\n|[a-z ]){0,150}") {
        let d = import("tex", s.as_bytes()).unwrap().unwrap();
        let _ = export("tex", &d).unwrap().unwrap();
    }

    #[test]
    fn latex_text_round_trips(words in proptest::collection::vec("[a-zA-Z0-9{}$&%#_~^\\\\<>|`'.!-]{1,8}", 1..8)) {
        let text = words.join(" ");
        let d = Document::from_text(&text);
        let tex = export("tex", &d).unwrap().unwrap();
        let back = import("tex", &tex).unwrap().unwrap();
        let got = back.plain_text(Default::default());
        proptest::prop_assert_eq!(got.trim(), text.trim(), "tex: {}", String::from_utf8_lossy(&tex));
    }

    #[test]
    fn markdown_text_round_trips(words in proptest::collection::vec("[a-zA-Z0-9*_`\\[\\]<>#.!-]{1,8}", 1..8)) {
        let text = words.join(" ");
        let d = Document::from_text(&text);
        let md = export("md", &d).unwrap().unwrap();
        let back = import("md", &md).unwrap().unwrap();
        let got = back.plain_text(Default::default());
        proptest::prop_assert_eq!(got.trim(), text.trim(), "md: {}", String::from_utf8_lossy(&md));
    }
}

#[test]
fn html_img_sources_go_through_the_loader() {
    // Issue #98: an `img` named by a relative path was dropped, leaving only its alt text.
    let html = r#"<p><img src="logo.png" alt="Sample Logo" width="120" height="40"></p><p><img src="gone.png" alt="Missing"></p><p>Text after.</p>"#;
    let pic = png();
    let seen = std::cell::RefCell::new(Vec::new());
    let d = crate::html::import_with(html, &|src| {
        seen.borrow_mut().push(src.to_string());
        (src == "logo.png").then(|| std::sync::Arc::new(pic.clone()))
    })
    .unwrap();
    assert_eq!(*seen.borrow(), ["logo.png", "gone.png"]);
    assert_eq!(d.media.len(), 1);
    let text = d.plain_text(wordcraft_doc::StoryRef::Body);
    assert!(text.contains("Missing") && !text.contains("Sample Logo"), "{text:?}");
    // Without a loader only data: URIs load.
    assert!(import("html", html.as_bytes()).unwrap().unwrap().media.is_empty());
}

#[test]
fn chart_alt_text_is_an_image_alt_never_body_text() {
    let mut p = Paragraph::with_text("See below", CharProps::default());
    let chart = InlineObject::Graphic { w: 100.0, h: 50.0, alt: "Sales".into(), float: Default::default(), graphic: Arc::new(Default::default()) };
    p.insert_object(4, chart, &CharProps::default()).unwrap();
    let mut d = Document::new();
    d.body = vec![para_block(p)];
    let text = |ext: &str| String::from_utf8(export(ext, &d).unwrap().unwrap()).unwrap();
    assert!(text("html").contains(r#"<img alt="Sales">"#), "{}", text("html"));
    assert!(text("md").contains("![Sales]()"), "{}", text("md"));
    for ext in ["txt", "rtf", "tex"] {
        assert!(!text(ext).contains("Sales"), "{ext}: {}", text(ext));
    }
    assert_eq!(para_texts(&d), ["See below"]);
}

/// A picture marked decorative exports with an empty alt text, though it keeps its description,
/// so screen readers skip it; the same picture not marked decorative keeps its alt text.
#[test]
fn decorative_picture_exports_with_empty_alt_text() {
    use wordcraft_doc::para::{AltText, Float};
    let doc = |decorative: bool| {
        let mut d = Document::new();
        let media = d.add_media(png(), "png");
        let float = Float { alt: AltText { decorative, ..Default::default() }, ..Default::default() };
        let pic = InlineObject::Image { media, w: 40.0, h: 20.0, alt: "Blue bar".into(), float, crop: [0.0; 4], fx: Default::default(), ole: None };
        let mut p = Paragraph::with_text("Logo: ", CharProps::default());
        let n = p.len();
        p.insert_object(n, pic, &CharProps::default()).unwrap();
        d.body = vec![para_block(p)];
        d
    };
    let text = |d: &Document, ext: &str| String::from_utf8(export(ext, d).unwrap().unwrap()).unwrap();
    let (plain, decorative) = (doc(false), doc(true));
    assert!(text(&plain, "html").contains(r#"alt="Blue bar""#), "{}", text(&plain, "html"));
    assert!(text(&plain, "md").contains("![Blue bar]("), "{}", text(&plain, "md"));
    let (html, md) = (text(&decorative, "html"), text(&decorative, "md"));
    assert!(html.contains(r#"alt="""#) && !html.contains("Blue bar"), "{html}");
    assert!(md.contains("![](") && !md.contains("Blue bar"), "{md}");
}

/// Hostile Markdown and HTML that rescanned the rest of the text from every `[`, `![`, `<` or `&`
/// took quadratic time: a few hundred KB froze the importer for tens of seconds.
#[test]
#[cfg_attr(coverage, ignore = "coverage instrumentation skews the measured time")]
fn hostile_importer_input_takes_linear_time() {
    use std::time::{Duration, Instant};
    let cases: [(&str, String); 5] = [
        ("md", "*[".repeat(50_000)),
        ("md", "![a](b".repeat(100_000)),
        ("md", "[a](".repeat(100_000)),
        ("md", "<a".repeat(200_000)),
        ("html", "&#".repeat(500_000)),
    ];
    for (ext, text) in cases {
        let t = Instant::now();
        let d = import(ext, text.as_bytes()).unwrap().unwrap();
        let _ = d.plain_text(Default::default());
        assert!(t.elapsed() < Duration::from_secs(5), "{ext} {:?}... took {:?}", &text[..8], t.elapsed());
    }
}

/// Backtick runs that never close, each a different length, sent every code span and every link
/// bracket scan over them looking for a closing run through the rest of the text: superlinear
/// time on hostile Markdown.
#[test]
#[cfg_attr(coverage, ignore = "coverage instrumentation skews the measured time")]
fn unmatched_backtick_runs_take_linear_time() {
    use std::time::{Duration, Instant};
    // Runs of 1, 2, … 2000 backticks (2 MB), none of them closed.
    let runs = (1..=2000).map(|n| "`".repeat(n)).collect::<Vec<_>>().join(" ");
    let cases = [runs.clone(), format!("{}{runs}{}", "[".repeat(8), "]".repeat(8)), format!("[{runs}")];
    for text in cases {
        let t = Instant::now();
        let d = import("md", text.as_bytes()).unwrap().unwrap();
        let plain = d.plain_text(Default::default());
        let elapsed = t.elapsed();
        eprintln!("{:?}... took {elapsed:?}", &text[..4]);
        assert!(elapsed < Duration::from_secs(5), "{:?}... took {elapsed:?}", &text[..4]);
        assert_eq!(plain.matches('`').count(), text.matches('`').count(), "every backtick stays text");
    }
}

/// Code spans and brackets around backticks read as before the backtick runs were indexed.
#[test]
fn code_spans_and_links_around_backticks_read_as_before() {
    // An escaped backtick before a span, a span holding a shorter run, a run nothing closes, a `]`
    // inside a code span in link text, and link text with a backtick that nothing closes.
    let flow = crate::markdown::parse("\\``e` `` a ` b `` then ``` and `c` [x `]` y](http://a.org) [p ` q](http://b.org) ``f");
    let FBlock::Para(p) = &flow.blocks[0] else { panic!("{:?}", flow.blocks) };
    let spans: Vec<(String, bool, Option<String>)> = p
        .inlines
        .iter()
        .filter_map(|i| if let model::Inline::Text(t, f) = i { Some((t.clone(), f.code, f.link.as_deref().map(str::to_string))) } else { None })
        .collect();
    let code: Vec<&str> = spans.iter().filter(|s| s.1).map(|s| s.0.as_str()).collect();
    assert_eq!(code, ["e", "a ` b", "c", "]"], "{spans:?}");
    let linked = |url: &str| spans.iter().filter(|s| s.2.as_deref() == Some(url)).map(|s| s.0.as_str()).collect::<String>();
    assert_eq!(linked("http://a.org"), "x ] y");
    assert_eq!(linked("http://b.org"), "p ` q");
    assert_eq!(p.text(), "`e a ` b then ``` and c x ] y p ` q ``f");
}

/// An unescaped `&` in a LaTeX link address is part of the address.
#[test]
fn latex_href_keeps_ampersand() {
    let d = import("tex", br"\href{https://e.com/a?b=1&c=2}{link}").unwrap().unwrap();
    let links: Vec<Option<String>> = flat(&d)
        .iter()
        .filter_map(|b| if let FBlock::Para(p) = b { Some(p) } else { None })
        .flat_map(|p| p.inlines.iter())
        .filter_map(|i| if let model::Inline::Text(_, f) = i { Some(f.link.as_deref().map(str::to_string)) } else { None })
        .collect();
    assert_eq!(links, [Some("https://e.com/a?b=1&c=2".to_string())]);

    let d = import("tex", br"\url{https://e.com/a?b=1&c=2}").unwrap().unwrap();
    let texts: Vec<(String, Option<String>)> = flat(&d)
        .iter()
        .filter_map(|b| if let FBlock::Para(p) = b { Some(p) } else { None })
        .flat_map(|p| p.inlines.iter())
        .filter_map(|i| if let model::Inline::Text(t, f) = i { Some((t.to_string(), f.link.as_deref().map(str::to_string))) } else { None })
        .collect();
    let url = "https://e.com/a?b=1&c=2".to_string();
    assert_eq!(texts, [(url.clone(), Some(url))]);
}

/// A `[` nothing closes, bracketed text that is not a link and links themselves used up the bracket
/// scans' budget as if each had read the rest of the text: later links in the paragraph were plain
/// text.
#[test]
fn brackets_do_not_turn_later_links_into_text() {
    let links = |md: &str| {
        let flow = crate::markdown::parse(md);
        let FBlock::Para(p) = &flow.blocks[0] else { panic!("{:?}", flow.blocks) };
        let mut urls: Vec<String> =
            p.inlines.iter().filter_map(|i| if let model::Inline::Text(_, f) = i { f.link.as_deref().map(str::to_string) } else { None }).collect();
        urls.dedup();
        urls
    };
    // An interval nothing closes, before a link.
    assert_eq!(links("Intervals [0, 1) and [docs](http://x.org)"), ["http://x.org"]);
    // References early in a long paragraph, a link at its end.
    let refs = (1..=12).map(|n| format!("[{n}]")).collect::<Vec<_>>().join(" ");
    assert_eq!(links(&format!("{refs} {}[docs](http://x.org)", "word ".repeat(4000))), ["http://x.org"]);
    // Many links through one paragraph.
    let urls: Vec<String> = (0..60).map(|n| format!("http://x.org/{n}")).collect();
    assert_eq!(links(&urls.iter().map(|u| format!("[link]({u}) {}", "word ".repeat(20))).collect::<String>()), urls);
}

/// The bounded scans must not change how ordinary links, images, tags and entities read.
#[test]
fn bounded_scans_keep_ordinary_markdown_and_entities() {
    let md =
        import("md", b"See [the *docs*](https://example.com/a(b) and ![alt](x.png) & &amp; <b>bold</b> <https://example.com>.\n").unwrap().unwrap();
    let text = md.plain_text(Default::default());
    assert!(text.contains("the docs"), "{text}");
    assert!(text.contains("& &"), "{text}");
    let html = import("html", "<p>&lt;&amp;&#65;&eacute; &nosuchentity; &#x41;</p>".as_bytes()).unwrap().unwrap();
    assert_eq!(html.plain_text(Default::default()).trim(), "<&Aé &nosuchentity; A");
    // An entity name longer than the scan window is left alone, as before.
    let long = format!("<p>&{};</p>", "a".repeat(40));
    let t = import("html", long.as_bytes()).unwrap().unwrap().plain_text(Default::default());
    assert!(t.contains(&"a".repeat(40)), "{t}");
}

/// A document's hyperlink can be `javascript:` (WordCraft refuses to follow it); the exported
/// HTML and Markdown must not hand it to a browser either. Web, mail, bookmark and relative links
/// still export as links.
#[test]
fn exported_links_keep_only_safe_targets() {
    let links = [
        ("script", "javascript:alert(1)"),
        ("split", "java\nscript:alert(1)"),
        ("vb", "vbscript:MsgBox(1)"),
        ("data", "data:text/html,<b>x</b>"),
        ("web", "https://ok.example/x"),
        ("mail", "mailto:a@b.example"),
        ("bookmark", "#top"),
        ("relative", "other.html"),
    ];
    let mut d = Document::new();
    let mut p = Paragraph::with_text("", CharProps::default());
    for (text, l) in links {
        let n = p.len();
        p.insert_text(n, text, &CharProps { link: Some(l.to_string()), ..Default::default() }).unwrap();
        let n = p.len();
        p.insert_text(n, " ", &CharProps::default()).unwrap();
    }
    d.body = vec![para_block(p)];
    let html = String::from_utf8(export("html", &d).unwrap().unwrap()).unwrap();
    let md = String::from_utf8(export("md", &d).unwrap().unwrap()).unwrap();
    for bad in ["javascript", "vbscript", "data:"] {
        assert!(!html.to_ascii_lowercase().contains(bad), "html: {html}");
        assert!(!md.to_ascii_lowercase().replace('\n', "").contains(bad), "md: {md}");
    }
    for (text, _) in links {
        assert!(html.contains(text), "html keeps the text {text:?}: {html}");
        assert!(md.contains(text), "md keeps the text {text:?}: {md}");
    }
    for (text, l) in &links[4..] {
        assert!(html.contains(&format!("<a href=\"{l}\">{text}</a>")), "html: {html}");
        assert!(md.contains(&format!("[{text}]({l})")), "md: {md}");
    }
    for text in ["script", "split", "vb", "data"] {
        assert!(!html.contains(&format!(">{text}</a>")), "html: {html}");
        assert!(!md.contains(&format!("[{text}](")), "md: {md}");
    }
}

// ---------------------------------------------------------------------------------------------
// RTF footnotes, endnotes and comments (#1053)

/// The note and comment texts of `d` as `(kind, text)` strings, and the references in the body.
fn rtf_notes(d: &Document) -> (Vec<String>, Vec<String>) {
    use wordcraft_doc::PartKind;
    let story = |bl: &wordcraft_doc::Blocks| {
        bl.iter().filter_map(|b| if let Block::Para(p) = &**b { Some(p.plain_text().trim().to_string()) } else { None }).collect::<Vec<_>>().join("|")
    };
    let notes = d
        .parts
        .values()
        .filter(|p| matches!(p.kind, PartKind::Footnote | PartKind::Endnote))
        .map(|p| format!("{:?}:{}", p.kind, story(&p.blocks)))
        .collect();
    let comments = d.comments.values().filter_map(|c| d.parts.get(&c.part)).map(|p| story(&p.blocks)).collect();
    (notes, comments)
}

#[test]
fn rtf_footnote_and_endnote_round_trip() {
    use wordcraft_doc::para::NoteKind;
    let rtf = br"{\rtf1\ansi{\fonttbl{\f0 Arial;}}
\pard Alpha{\super\chftn}{\footnote \pard\plain {\super\chftn} First {\b note}\par} beta 
gamma{\super\chftn}{\footnote\ftnalt \pard\plain {\super\chftn} The end\par\pard second line\par} delta.\par}";
    let d = import("rtf", rtf).unwrap().unwrap();
    let body = d.body.iter().find_map(|b| b.as_para()).unwrap();
    let refs: Vec<NoteKind> =
        body.objects.iter().filter_map(|o| if let InlineObject::NoteRef { kind, .. } = o { Some(*kind) } else { None }).collect();
    assert_eq!(refs, [NoteKind::Footnote, NoteKind::Endnote]);
    assert_eq!(body.plain_text().trim(), "Alpha beta gamma delta.");
    let (notes, _) = rtf_notes(&d);
    assert_eq!(notes, ["Footnote:First note", "Endnote:The end|second line"]);
    // The note's own number sits at the start of its text, and its first words are bold.
    let foot = d.parts.values().find(|p| p.kind == wordcraft_doc::PartKind::Footnote).unwrap();
    let fp = foot.blocks.iter().find_map(|b| b.as_para()).unwrap();
    assert!(matches!(fp.objects.first(), Some(InlineObject::NoteRef { kind: NoteKind::Footnote, .. })));
    // Out and in again keeps both.
    let out = String::from_utf8(export("rtf", &d).unwrap().unwrap()).unwrap();
    assert!(out.contains("\\footnote") && out.contains("\\footnote\\ftnalt") && out.contains("\\chftn"), "{out}");
    let d2 = import("rtf", out.as_bytes()).unwrap().unwrap();
    assert_eq!(rtf_notes(&d2).0, notes);
    let body2 = d2.body.iter().find_map(|b| b.as_para()).unwrap();
    assert_eq!(body2.objects.len(), 2);
    assert_eq!(body2.plain_text().trim(), "Alpha beta gamma delta.");
    // The flow reader (no document) still just skips them.
    let flow = crate::rtf::parse(rtf).unwrap();
    assert!(matches!(&flow.blocks[0], FBlock::Para(p) if p.text().trim() == "Alpha beta gamma delta."));
}

#[test]
fn rtf_comment_round_trip_with_author_and_date() {
    let rtf = br"{\rtf1\ansi
\pard Before {\*\atrfstart 7}commented words{\*\atrfend 7}{\*\atnid AK}{\*\atnauthor Ada Kline}\chatn{\*\annotation{\*\atnref 7}{\*\atndate \yr2026\mo3\dy9\hr14\min5}\pard\plain Please \b check\b0  this.\par} after.\par
\pard Second {\*\atrfstart 8}one{\*\atrfend 8}{\*\atnid BX}{\*\atnauthor Bo}\chatn{\*\annotation{\*\atnref 8}\pard\plain Fine.\par}\par}";
    let d = import("rtf", rtf).unwrap().unwrap();
    assert_eq!(d.comments.len(), 2);
    let c = d.comments.values().next().unwrap();
    assert_eq!((c.author.as_str(), c.initials.as_str(), c.date.as_str()), ("Ada Kline", "AK", "2026-03-09T14:05:00Z"));
    assert_eq!(rtf_notes(&d).1, ["Please check this.", "Fine."]);
    let p = d.body.iter().find_map(|b| b.as_para()).unwrap();
    assert_eq!(p.plain_text().trim(), "Before commented words after.");
    // The range wraps exactly the commented words.
    let (s, e) = (p.object_offsets()[0], p.object_offsets()[1]);
    assert!(matches!(p.object_at(s), Some(InlineObject::CommentStart { .. })) && matches!(p.object_at(e), Some(InlineObject::CommentEnd { .. })));
    assert_eq!(p.text.get(s + 3..e), Some("commented words"));
    let out = String::from_utf8(export("rtf", &d).unwrap().unwrap()).unwrap();
    assert!(out.contains("\\atrfstart") && out.contains("\\atnauthor Ada Kline") && out.contains("\\annotation"), "{out}");
    let d2 = import("rtf", out.as_bytes()).unwrap().unwrap();
    assert_eq!(d2.comments.len(), 2);
    let (a, b) = (d.comments.values().next().unwrap(), d2.comments.values().next().unwrap());
    assert_eq!((&a.author, &a.initials, &a.date), (&b.author, &b.initials, &b.date));
    assert_eq!(rtf_notes(&d2).1, ["Please check this.", "Fine."]);
    let p2 = d2.body.iter().find_map(|b| b.as_para()).unwrap();
    assert_eq!(p2.objects.len(), 2);
}

#[test]
fn rtf_hostile_notes_and_comments_do_not_panic() {
    // Truncated everywhere, unbalanced groups, forged markers, huge ids, nesting.
    let good = br"{\rtf1\ansi Hi{\super\chftn}{\footnote\ftnalt \pard\plain {\super\chftn} Note \u8364? text\par} {\*\atrfstart 1}x{\*\atrfend 1}{\*\atnid A}{\*\atnauthor Z}{\*\annotation{\*\atnref 1}{\*\atndate 123456789}\pard c\par}\par}";
    for n in 0..good.len() {
        let _ = import("rtf", &good[..n]);
    }
    let junk: [&[u8]; 6] = [
        br"{\rtf1 \u63472?\u63473?\u63472?N0\u63473? {\footnote x}{\footnote {\footnote deep}}}",
        br"{\rtf1 {\*\atrfstart 99999999999}{\*\atrfend -5}{\*\annotation{\*\atnref 99999999999}x}{\*\annotation}}",
        br"{\rtf1 {\footnote{\annotation{\footnote{\*\annotation{\*\atrfstart 1}",
        br"{\rtf1 {\*\atndate \yr99999\mo-4\dy0\hr77\min999}{\*\annotation y}{\*\atndate 4294967295}{\*\annotation z}}",
        b"{\\rtf1 {\\footnote \\trowd\\cellx100\\pard\\intbl a\\cell\\row}}",
        b"{\\rtf1 {\\annotation \\chatn\\chftn\\atnparent 3}{\\header {\\footnote q}}}",
    ];
    for j in junk {
        let d = import("rtf", j).unwrap().unwrap();
        // Whatever came in, a second trip through RTF is fine too.
        let out = export("rtf", &d).unwrap().unwrap();
        assert!(import("rtf", &out).unwrap().is_ok());
    }
    // Many notes: bounded.
    let mut many = String::from("{\\rtf1 ");
    for _ in 0..6000 {
        many.push_str("{\\footnote x}");
    }
    many.push('}');
    let d = import("rtf", many.as_bytes()).unwrap().unwrap();
    assert!(d.parts.len() <= 5000);
    // Private-use marker characters in ordinary text stay text.
    let d = import("rtf", "{\\rtf1 a\u{F8F0}N0\u{F8F1}b}".as_bytes()).unwrap().unwrap();
    assert!(d.parts.is_empty());
}

#[test]
fn rtf_notes_comments_tracked_changes_and_sections_work_together() {
    // Two sections; the second holds a footnote, a comment and a tracked insertion, and has its
    // own footer. A `\sect` inside the footnote's text must not end a section.
    let rtf = br"{\rtf1\ansi{\fonttbl{\f0 Arial;}}{\*\revtbl {Unknown;}{Alice;}}
\sectd{\footerr \pard Foot one\par}\pard First section.\par \sect
\sectd\lndscpsxn{\footerr \pard Foot two\par}\pard Second{\super\chftn}{\footnote \pard\plain {\super\chftn} Note text\sect\par} {\*\atrfstart 3}section{\*\atrfend 3}{\*\atnid AB}{\*\atnauthor Ann}\chatn{\*\annotation{\*\atnref 3}{\*\atndate 1000}\pard Remark\par}{\revised\revauth1\revdttm-1480361314  added}.\par}";
    let d = import("rtf", rtf).unwrap().unwrap();
    assert_eq!(d.sections().len(), 2);
    let check = |d: &Document| {
        let (notes, comments) = rtf_notes(d);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("Note text"), "{notes:?}");
        assert_eq!(comments.len(), 1, "{comments:?}");
        assert!(comments[0].contains("Remark"), "{comments:?}");
        let ins = d.body.iter().filter_map(|b| b.as_para()).any(|p| p.plain_text().contains("added"));
        assert!(ins);
    };
    check(&d);
    let out = String::from_utf8(export("rtf", &d).unwrap().unwrap()).unwrap();
    assert!(out.contains("\\revised") && out.contains("\\footnote") && out.contains("\\atrfstart"), "{out}");
    let d2 = import("rtf", out.as_bytes()).unwrap().unwrap();
    check(&d2);
}

/// A link target with any whitespace (a no-break or ideographic space too) is written in `<…>`,
/// so the reader, which ends a bare destination at the first whitespace, reads it back whole.
#[test]
fn markdown_link_targets_with_unicode_spaces_read_back() {
    for l in ["https://e.com/a\u{a0}b", "https://e.com/a\u{3000}b", "https://e.com/a b"] {
        let mut d = Document::new();
        let mut p = Paragraph::with_text("", CharProps::default());
        p.insert_text(0, "go", &CharProps { link: Some(l.to_string()), ..Default::default() }).unwrap();
        d.body = vec![para_block(p)];
        let md = String::from_utf8(export("md", &d).unwrap().unwrap()).unwrap();
        let sp = spans(&crate::markdown::parse(&md));
        assert_eq!(sp.iter().find(|(t, _)| t == "go").and_then(|(_, f)| f.link.as_deref()), Some(l), "md: {md}");
    }
}

#[test]
fn hidden_drawings_are_left_out_of_exports() {
    let mut d = wordcraft_doc::Document::from_text("x");
    let key = d.add_media(vec![0x89, b'P', b'N', b'G'], "png");
    for hidden in [false, true] {
        let float = wordcraft_doc::para::Float { hidden, ..Default::default() };
        let image = wordcraft_doc::InlineObject::Image {
            media: key.clone(),
            w: 10.0,
            h: 10.0,
            alt: "Logo".into(),
            float,
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        };
        d.insert_object(&wordcraft_doc::Pos::body(0, 0), image, &Default::default()).unwrap();
    }
    // Two pictures, one hidden: one comes out.
    assert_eq!(crate::html::export(&d).unwrap().matches("<img").count(), 1);
}

/// Every text span of the flow, with its formatting.
fn spans(flow: &model::Flow) -> Vec<(String, model::Fmt)> {
    flow.blocks
        .iter()
        .filter_map(|b| if let FBlock::Para(p) = b { Some(p) } else { None })
        .flat_map(|p| p.inlines.iter())
        .filter_map(|i| if let model::Inline::Text(t, f) = i { Some((t.clone(), f.clone())) } else { None })
        .collect()
}

/// A font name or link target too long for any real one is dropped, its text kept: every run
/// carried its own copy, so one long name times many runs was gigabytes (#3713).
#[test]
fn overlong_font_names_and_links_are_dropped() {
    let long = "x".repeat(1 << 20);
    let rtf = format!("{{\\rtf1{{\\fonttbl{{\\f0 Arial;}}{{\\f1 {long};}}}}\\f1 {}}}", "{\\b a}a".repeat(1000));
    let flow = crate::rtf::parse(rtf.as_bytes()).unwrap();
    let sp = spans(&flow);
    assert!(sp.iter().map(|s| s.0.len()).sum::<usize>() >= 2000);
    assert!(sp.iter().all(|(_, f)| f.font.is_none()), "an overlong RTF font name is no font");
    // A real one still is.
    let flow = crate::rtf::parse(b"{\\rtf1{\\fonttbl{\\f0 Arial;}{\\f1 Georgia;}}\\f1 a}").unwrap();
    assert_eq!(spans(&flow)[0].1.font.as_deref(), Some("Georgia"));

    let html =
        format!("<p><span style=\"font-family:'{long}'\"><a href=\"https://e.com/{long}\">kept</a></span> <font face=\"{long}\">too</font></p>");
    let sp = spans(&crate::html::parse(&html));
    assert!(sp.iter().any(|(t, _)| t.contains("kept")) && sp.iter().any(|(t, _)| t.contains("too")));
    assert!(sp.iter().all(|(_, f)| f.font.is_none() && f.link.is_none()), "{:?}", sp.iter().map(|s| &s.0).collect::<Vec<_>>());

    let sp = spans(&crate::markdown::parse(&format!("[kept](https://e.com/{long})")));
    assert_eq!(sp.len(), 1);
    assert_eq!((sp[0].0.as_str(), sp[0].1.link.is_none()), ("kept", true));
}

/// Spans of one link share its target, and so do references to one definition: a long
/// definition and many references no longer copy the destination into each (#3713).
#[test]
fn spans_share_their_link_target() {
    let dest = format!("https://e.com/{}", "x".repeat(4000));
    let md = format!("{}\n\n[r]: {dest}\n", "[a][r] **[b][r]** ".repeat(10_000));
    let sp = spans(&crate::markdown::parse(&md));
    let links: Vec<_> = sp.iter().filter_map(|(_, f)| f.link.as_ref()).collect();
    assert_eq!(links.len(), 20_000);
    assert!(links.iter().all(|l| Arc::ptr_eq(l, links[0])), "one copy of the destination");

    let html = format!("<a href=\"{dest}\">{}</a>", "<b>a</b>a".repeat(1000));
    let sp = spans(&crate::html::parse(&html));
    assert!(sp.len() >= 2000);
    let first = sp[0].1.link.clone().unwrap();
    assert!(sp.iter().all(|(_, f)| f.link.as_ref().is_some_and(|l| Arc::ptr_eq(l, &first))));
}

/// The document's runs own their link and font strings; past a budget further runs keep their
/// text but lose them, so a flow of shared names can't expand into gigabytes (#3713).
#[test]
fn run_link_and_font_copies_are_budgeted() {
    let link: Arc<str> = format!("https://e.com/{}", "x".repeat(model::MAX_LINK - 20)).into();
    let mut p = model::Para::default();
    for i in 0..20_000 {
        let f = model::Fmt { bold: i % 2 == 0, link: Some(link.clone()), ..Default::default() };
        p.push_text("a", &f);
    }
    model::begin_import();
    let (doc, warned) = crate::test_log::warnings(|| model::to_doc(&model::Flow { blocks: vec![FBlock::Para(p)], ..Default::default() }));
    let paras: Vec<_> = doc.body.iter().filter_map(|b| if let craft_wordmodel::Block::Para(p) = &**b { Some(p) } else { None }).collect();
    assert_eq!(paras.iter().map(|p| p.text.len()).sum::<usize>(), 20_000, "all text kept");
    let runs: Vec<_> = paras.iter().flat_map(|p| p.runs.iter()).collect();
    let kept: usize = runs.iter().filter_map(|r| r.props.link.as_ref()).map(String::len).sum();
    assert!(kept > 0 && kept <= 64 << 20, "{kept}");
    // The runs that lose theirs are said to, once for the document (review of #3873).
    assert_eq!(warned.iter().filter(|w| w.contains("later runs lose them")).count(), 1, "{warned:?}");
}

/// Every limit that leaves a font name, link or style name out says so, once per kind per
/// document rather than once per item (review of #3873; the tracker complains of silent loss).
#[test]
fn dropped_names_and_links_are_logged_once_per_document() {
    let long = "x".repeat(model::MAX_LINK + 1);
    let html = format!(
        "<p><span style=\"font-family:'{long}'\"><a href=\"https://e.com/{long}\">a</a></span> <font face=\"{long}\">b</font> <a href=\"https://e.com/{long}\">c</a></p>"
    );
    let count = |w: &[String], what: &str| w.iter().filter(|l| l.contains(what)).count();
    for _ in 0..2 {
        // Each import is its own document: the second is reported too.
        let (doc, warned) = crate::test_log::warnings(|| crate::html::import(&html).unwrap());
        assert!(doc.body.len() == 1, "the text is kept");
        assert_eq!(count(&warned, "font names longer"), 1, "{warned:?}");
        assert_eq!(count(&warned, "links longer"), 1, "{warned:?}");
    }
    let (_, warned) =
        crate::test_log::warnings(|| crate::html::import("<p><a href=\"https://e.com\" style=\"font-family:Georgia\">fine</a></p>").unwrap());
    assert!(warned.is_empty(), "nothing left out, nothing said: {warned:?}");

    let md = format!("[a](https://e.com/{long}) [b](https://e.com/{long})");
    let (_, warned) = crate::test_log::warnings(|| crate::markdown::import(&md).unwrap());
    assert_eq!(count(&warned, "links longer"), 1, "{warned:?}");

    let rtf =
        format!("{{\\rtf1{{\\fonttbl{{\\f0 Arial;}}{{\\f1 {long};}}{{\\f2 {long};}}}}{{\\stylesheet{{\\s1 {long};}}{{\\s2 {long};}}}}\\f1 a\\f2 b}}");
    let (_, warned) = crate::test_log::warnings(|| crate::rtf::import(rtf.as_bytes()).unwrap());
    assert_eq!(count(&warned, "font names longer"), 1, "{warned:?}");
    assert_eq!(count(&warned, "style names longer"), 1, "{warned:?}");

    let tex = format!("\\href{{https://e.com/{long}}}{{a}} \\url{{https://e.com/{long}}}");
    let (_, warned) = crate::test_log::warnings(|| crate::latex::import(tex.as_bytes()).unwrap());
    assert_eq!(count(&warned, "links longer"), 1, "{warned:?}");
}

#[test]
fn html_title_outside_head_is_metadata_not_body() {
    for html in ["<title>T</title><p>b</p>", "<html><title>T</title><body>b</body></html>"] {
        let d = crate::html::import(html).unwrap();
        assert_eq!(para_texts(&d), vec!["b".to_string()], "{html}");
        assert_eq!(d.core.title, "T", "{html}");
    }
}

#[test]
fn latex_export_keeps_repeated_spaces() {
    let tex = String::from_utf8(crate::export("tex", &Document::from_text("a  b   c")).unwrap().unwrap()).unwrap();
    assert!(!tex.contains("  "), "{tex}");
    let d = crate::import("tex", tex.as_bytes()).unwrap().unwrap();
    assert_eq!(para_texts(&d), vec!["a  b   c".to_string()]);
}

/// Container `background-color` imports and round-trips as paragraph shading (including mixed
/// inline highlights and blank lines), while an inline `<span style="background-color:...">` stays
/// character shading and a `<mark>` is a yellow highlighter mark, as Word reads it (#6157).
#[test]
fn html_container_shading_is_paragraph_shading_while_inline_highlight_stays_on_runs() {
    let html = concat!(
        r#"<div style="background-color:#1e1e1e"><p><span style="color:#569cd6">const</span> x = 1;</p></div>"#,
        r#"<p><span style="background-color:#ffff00">highlighted</span></p>"#,
        r#"<p><mark>marked</mark></p>"#,
        r#"<div style="background-color:#1e1e1e"><p>text <code style="background-color:#eeeeee">x</code></p></div>"#,
        r#"<div style="background-color:#1e1e1e"><div>a</div><div>&nbsp;</div><div>b</div></div>"#,
    );
    let doc = crate::html::import(html).unwrap();
    assert_eq!(doc.body.len(), 7);

    let Block::Para(code) = &*doc.body[0] else { panic!("expected code paragraph") };
    assert_eq!(code.props.shading, Some(wordcraft_doc::Rgb(0x1e, 0x1e, 0x1e)));
    assert!(code.runs.iter().all(|r| r.props.shading.is_none()), "container background must not leak to runs");

    let Block::Para(span_hl) = &*doc.body[1] else { panic!("expected highlighted paragraph") };
    assert_eq!(span_hl.props.shading, None, "inline span highlight must not become paragraph shading");
    assert_eq!(span_hl.runs.first().and_then(|r| r.props.shading), Some(wordcraft_doc::Rgb(0xff, 0xff, 0x00)));

    let Block::Para(mark_hl) = &*doc.body[2] else { panic!("expected mark paragraph") };
    assert_eq!(mark_hl.props.shading, None, "inline <mark> must not become paragraph shading");
    assert_eq!(mark_hl.runs.first().and_then(|r| r.props.shading), None, "<mark> is a highlight, not run shading");
    assert_eq!(mark_hl.runs.first().and_then(|r| r.props.highlight), Some(wordcraft_doc::props::Highlight::Yellow));

    let Block::Para(mixed) = &*doc.body[3] else { panic!("expected mixed paragraph") };
    assert_eq!(mixed.props.shading, Some(wordcraft_doc::Rgb(0x1e, 0x1e, 0x1e)));
    assert_eq!(mixed.props_of_char(0).shading, None, "unhighlighted text in shaded container has no run shading");
    assert_eq!(mixed.props_of_char(5).shading, Some(wordcraft_doc::Rgb(0xee, 0xee, 0xee)), "inline <code> keeps its own run shading");

    for idx in [4, 5, 6] {
        let Block::Para(line) = &*doc.body[idx] else { panic!("expected block {idx}") };
        assert_eq!(line.props.shading, Some(wordcraft_doc::Rgb(0x1e, 0x1e, 0x1e)), "line {idx} (blank included) keeps container shading");
    }

    for exported in [crate::html::export(&doc).unwrap(), crate::html::export_fragment(&doc).unwrap()] {
        let back = crate::html::import(&exported).unwrap();
        let Block::Para(p0) = &*back.body[0] else { panic!("expected paragraph 0") };
        let Block::Para(p1) = &*back.body[1] else { panic!("expected paragraph 1") };
        let Block::Para(p2) = &*back.body[2] else { panic!("expected paragraph 2") };
        assert_eq!(p0.props.shading, Some(wordcraft_doc::Rgb(0x1e, 0x1e, 0x1e)), "{exported}");
        assert!(p0.runs.iter().all(|r| r.props.shading.is_none()), "{exported}");
        assert_eq!(p1.props.shading, None, "{exported}");
        assert_eq!(p1.runs.first().and_then(|r| r.props.shading), Some(wordcraft_doc::Rgb(0xff, 0xff, 0x00)), "{exported}");
        assert_eq!(p2.props.shading, None, "<p><mark>x</mark></p> round-trips as a highlight: {exported}");
        assert_eq!(p2.runs.first().and_then(|r| r.props.shading), None, "{exported}");
        assert_eq!(p2.runs.first().and_then(|r| r.props.highlight), Some(wordcraft_doc::props::Highlight::Yellow), "{exported}");
    }
}

#[test]
fn odt_list_item_later_paragraphs_stay_in_the_item() {
    // "One" has two paragraphs. The second must stay inside item 1, so HTML's "Two" is item 2.
    let fodt = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" office:version="1.3" office:mimetype="application/vnd.oasis.opendocument.text"><office:automatic-styles><text:list-style style:name="L1"><text:list-level-style-number text:level="1" style:num-format="1"/></text:list-style></office:automatic-styles><office:body><office:text><text:list text:style-name="L1"><text:list-item><text:p>One</text:p><text:p>Still one</text:p></text:list-item><text:list-item><text:p>Two</text:p></text:list-item></text:list></office:text></office:body></office:document>"#;
    let doc = crate::odt::import_flat(fodt.as_bytes()).unwrap();
    let html = crate::html::export(&doc).unwrap();
    assert_eq!(html.matches("<ol").count(), 1, "one list, not restarted: {html}");
    let (one, still, two) = (html.find("One").unwrap(), html.find("Still one").unwrap(), html.find("Two").unwrap());
    assert!(one < still && still < two, "{html}");
    assert!(html[one..still].matches("</li>").count() == 0, "later paragraph left item 1: {html}");
}

#[test]
fn unnamed_default_font_exports_as_times_new_roman_in_rtf_and_odt() {
    let mut doc = Document::from_text("Plain text");
    doc.styles = std::sync::Arc::new(wordcraft_doc::StyleSheet::empty());

    let first_font = |d: &Document| -> (String, String) {
        let p = d.body.iter().find_map(|b| b.as_para()).expect("a paragraph");
        let run = p.runs.first().map(|r| r.props.clone()).unwrap_or_default();
        let c = d.styles.resolve_char(p.props.style.as_deref(), &run);
        (c.font, c.font_cs)
    };
    let tnr = wordcraft_doc::styles::UNNAMED_FONT.to_string();
    assert_eq!(first_font(&doc), (tnr.clone(), tnr.clone()));

    let rtf_bytes = export("rtf", &doc).unwrap().unwrap();
    let rtf_str = String::from_utf8_lossy(&rtf_bytes);
    assert!(rtf_str.contains("Times New Roman"), "RTF should name Times New Roman: {rtf_str}");
    assert!(!rtf_str.contains("Aptos"), "RTF must not fall back to Aptos: {rtf_str}");
    let rtf_back = import("rtf", &rtf_bytes).unwrap().unwrap();
    assert_eq!(first_font(&rtf_back), (tnr.clone(), tnr.clone()), "reopened RTF");

    for ext in ["odt", "fodt"] {
        let odt_bytes = export(ext, &doc).unwrap().unwrap();
        let odt_back = import(ext, &odt_bytes).unwrap().unwrap();
        assert_eq!(first_font(&odt_back), (tnr.clone(), tnr.clone()), "reopened {ext}");
    }

    // A new document names its own default font (Inter) and keeps it through RTF/ODT export.
    let new_doc = Document::from_text("Plain text");
    let body_font = wordcraft_doc::styles::BODY_FONT.to_string();
    assert_eq!(first_font(&new_doc), (body_font.clone(), body_font.clone()));
    for ext in ["rtf", "odt", "fodt"] {
        let bytes = export(ext, &new_doc).unwrap().unwrap();
        let back = import(ext, &bytes).unwrap().unwrap();
        assert_eq!(first_font(&back), (body_font.clone(), body_font.clone()), "new doc {ext}");
    }
}

/// Puts a note of `kind` with the paragraphs `text` at offset `at` of the first paragraph of `d`.
fn add_note(d: &mut Document, at: usize, kind: wordcraft_doc::para::NoteKind, custom: &str, text: Vec<Paragraph>) {
    let part = match kind {
        wordcraft_doc::para::NoteKind::Footnote => wordcraft_doc::PartKind::Footnote,
        wordcraft_doc::para::NoteKind::Endnote => wordcraft_doc::PartKind::Endnote,
    };
    let id = d.add_part(part, text.into_iter().map(para_block).collect());
    d.insert_object(&wordcraft_doc::Pos::body(0, at), InlineObject::NoteRef { kind, id, custom: custom.into() }, &Default::default()).unwrap();
}

fn txt_of(d: &Document) -> String {
    String::from_utf8(export("txt", d).unwrap().unwrap()).unwrap()
}

/// #3272: plain text kept neither the reference mark of a footnote or endnote nor its text.
#[test]
fn plain_text_keeps_footnotes_and_endnotes() {
    use wordcraft_doc::para::NoteKind;
    let para = |t: &str| Paragraph::with_text(t, CharProps::default());
    let mut d = Document::from_text("Main sentence.");
    add_note(&mut d, 14, NoteKind::Footnote, "", vec![para("Note text."), para("More.")]);
    assert_eq!(txt_of(&d), "Main sentence.[1]\r\n\r\n[1] Note text. More.");
    add_note(&mut d, 4, NoteKind::Footnote, "*", vec![para("Custom.")]);
    add_note(&mut d, 0, NoteKind::Endnote, "", vec![para("End text.")]);
    assert_eq!(txt_of(&d), "[1]Main[*] sentence.[3]\r\n\r\n[1] End text.\r\n[*] Custom.\r\n[3] Note text. More.");
}

/// A copied fragment's document has the body blocks but not the note parts: no mark and no note.
#[test]
fn plain_text_leaves_out_notes_without_a_part() {
    let mut d = Document::from_text("Main sentence.");
    add_note(&mut d, 14, wordcraft_doc::para::NoteKind::Footnote, "", vec![Paragraph::with_text("Note text.", CharProps::default())]);
    let mut copy = Document::new();
    copy.body = d.body.clone();
    assert_eq!(txt_of(&copy), "Main sentence.");
}

/// A note's text goes through the body's run filter: hidden and tracked-deleted runs stay out.
#[test]
fn plain_text_note_skips_hidden_and_deleted_runs() {
    let mut d = Document::from_text("Main sentence.");
    d.revisions.push(wordcraft_doc::Revision::new(wordcraft_doc::RevisionKind::Delete, "Bob", "2024-03-15T10:30:00Z"));
    let mut p = Paragraph::with_text("Seen", CharProps::default());
    for (text, props) in [
        (" secret", CharProps { hidden: Some(true), ..Default::default() }),
        (" gone", CharProps { del: Some(0), ..Default::default() }),
        (" kept", CharProps::default()),
    ] {
        let n = p.len();
        p.insert_text(n, text, &props).unwrap();
    }
    add_note(&mut d, 14, wordcraft_doc::para::NoteKind::Footnote, "", vec![p]);
    assert_eq!(txt_of(&d), "Main sentence.[1]\r\n\r\n[1] Seen kept");
}

/// A note reference alone before a page break is text of its own: the paragraph the break splits
/// still comes back as one line.
#[test]
fn plain_text_note_before_a_page_break_keeps_the_paragraph_whole() {
    let mut d = Document::from_text("\u{000C}after");
    add_note(&mut d, 0, wordcraft_doc::para::NoteKind::Footnote, "", vec![Paragraph::with_text("Note text.", CharProps::default())]);
    assert_eq!(txt_of(&d), "[1]\u{000C}after\r\n\r\n[1] Note text.");
}

/// "Left", a positional tab, then "Right", in a paragraph indented by `indents` (left, right).
fn ptab_para(align: wordcraft_doc::para::PTabAlign, base: wordcraft_doc::para::PTabBase, indents: (f32, f32)) -> Arc<Block> {
    let mut p = Paragraph::with_text("Left", CharProps::default());
    let n = p.len();
    p.insert_object(n, InlineObject::PositionalTab { align, relative_to: base, leader: wordcraft_doc::props::TabLeader::Dot }, &CharProps::default())
        .unwrap();
    let n = p.len();
    p.insert_text(n, "Right", &CharProps::default()).unwrap();
    (p.props.indent_left, p.props.indent_right) = (Some(indents.0), Some(indents.1));
    para_block(p)
}

/// The tab stops of the first paragraph of `blocks`.
fn first_tabs(blocks: &[Arc<Block>]) -> Vec<wordcraft_doc::props::TabStop> {
    blocks.first().and_then(|b| b.as_para()).and_then(|p| p.props.tabs.clone()).unwrap_or_default()
}

/// ODF has no positional tab, so an ODT save writes a plain tab with a stop where the positional
/// tab lands, keeping its alignment and leader (#7293): at the right margin, or midway between
/// the indents, not at the next default stop.
#[test]
fn odt_export_gives_positional_tabs_a_stop_where_they_land() {
    use wordcraft_doc::para::{PTabAlign, PTabBase};
    use wordcraft_doc::props::{TabAlign, TabLeader};
    let mut d = Document::new();
    d.body = vec![ptab_para(PTabAlign::Right, PTabBase::Margin, (0.0, 0.0)), ptab_para(PTabAlign::Center, PTabBase::Indent, (72.0, 144.0))];
    let width = d.last_section.text_width();
    let back = import("odt", &export("odt", &d).unwrap().unwrap()).unwrap().unwrap();
    let right = first_tabs(&back.body);
    assert!(right.iter().any(|t| (t.pos - width).abs() < 1.0 && t.align == TabAlign::Right && t.leader == TabLeader::Dot), "{right:?}");
    let centre = first_tabs(&back.body[1..]);
    let mid = (72.0 + width - 144.0) / 2.0;
    assert!(centre.iter().any(|t| (t.pos - mid).abs() < 1.0 && t.align == TabAlign::Center && t.leader == TabLeader::Dot), "{centre:?}");
}

/// A paragraph's own stop at the positional tab's place gives way to the positional tab's
/// alignment and leader, as layout ignores the paragraph's stops for it.
#[test]
fn odt_export_positional_tab_replaces_own_stop_at_its_place() {
    use wordcraft_doc::para::{PTabAlign, PTabBase};
    use wordcraft_doc::props::{TabAlign, TabLeader, TabStop};
    let mut d = Document::new();
    let width = d.last_section.text_width();
    let block = ptab_para(PTabAlign::Right, PTabBase::Margin, (0.0, 0.0));
    let mut p = block.as_para().unwrap().clone();
    p.props.tabs = Some(vec![TabStop { pos: width, align: TabAlign::Left, leader: TabLeader::None }]);
    d.body = vec![para_block(p)];
    let back = import("odt", &export("odt", &d).unwrap().unwrap()).unwrap().unwrap();
    let tabs = first_tabs(&back.body);
    assert!(tabs.iter().any(|t| (t.pos - width).abs() < 1.0 && t.align == TabAlign::Right && t.leader == TabLeader::Dot), "{tabs:?}");
    assert!(!tabs.iter().any(|t| (t.pos - width).abs() < 1.0 && t.align == TabAlign::Left), "{tabs:?}");
}

/// The issue's case: a positional tab in a header gets its stop too.
#[test]
fn odt_export_gives_header_positional_tabs_a_stop() {
    use wordcraft_doc::para::{PTabAlign, PTabBase};
    let mut d = Document::from_text("Body");
    d.parts.insert(
        1,
        wordcraft_doc::Part {
            kind: wordcraft_doc::PartKind::Header,
            blocks: vec![ptab_para(PTabAlign::Right, PTabBase::Margin, (0.0, 0.0))],
            ..Default::default()
        },
    );
    d.last_section.headers.default = Some(1);
    let width = d.last_section.text_width();
    let back = import("odt", &export("odt", &d).unwrap().unwrap()).unwrap().unwrap();
    let header = back.last_section.headers.default.and_then(|id| back.parts.get(&id)).expect("header survives");
    let tabs = first_tabs(&header.blocks);
    assert!(tabs.iter().any(|t| (t.pos - width).abs() < 1.0 && t.align == wordcraft_doc::props::TabAlign::Right), "{tabs:?}");
}
