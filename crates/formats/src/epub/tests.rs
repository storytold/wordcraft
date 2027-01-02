use std::sync::Arc;

use craft_epub::{Epub, parse_nav};
use wordcraft_doc::para::{GroupChild, InlineObject, NoteKind};
use wordcraft_doc::props::VMerge;
use wordcraft_doc::{Block, CharProps, Document, Paragraph, PartKind, Pos, para_block};

/// The files of `doc`'s EPUB, by their path in the archive, in reading order.
fn book(doc: &Document) -> (Epub<'_>, Vec<String>) {
    let bytes: &'static [u8] = super::export(doc).unwrap().leak();
    let mut epub = Epub::open(bytes).unwrap();
    let paths: Vec<String> = epub.package.spine_paths().map(str::to_string).collect();
    let pages = paths.iter().map(|p| String::from_utf8(epub.read(p).unwrap().unwrap()).unwrap()).collect();
    (epub, pages)
}

fn para(text: &str, style: &str) -> Arc<Block> {
    para_block(Paragraph::with_text(text, CharProps::default()).styled(style))
}

fn linked(text: &str, link: &str) -> Arc<Block> {
    para_block(Paragraph::with_text(text, CharProps { link: Some(link.into()), ..Default::default() }))
}

fn document(blocks: Vec<Arc<Block>>) -> Document {
    let mut d = Document::new();
    d.body = blocks;
    d
}

/// A chapter per Heading 1 or page break, blank paragraphs around the break making none.
#[test]
fn chapters_start_at_headings_and_page_breaks() {
    let mut broken = Paragraph::with_text("Dedication", CharProps::default());
    broken.props.page_break_before = Some(true);
    let d = document(vec![
        para("The Book", "Title"),
        para_block(broken),
        para("", "Normal"),
        para("\u{000C}", "Normal"),
        para("One & only", "Heading1"),
        para("Text", "Normal"),
        para("A part", "Heading2"),
        para("Two", "Heading1"),
    ]);
    let (mut epub, pages) = book(&d);
    assert_eq!(epub.package.title.as_str(), "The Book", "without a title property, the Title paragraph names the book");
    let starts: Vec<bool> = ["The Book", "Dedication", "One &amp; only", "Two"].iter().zip(&pages).map(|(t, p)| p.contains(t)).collect();
    assert_eq!(starts, [true; 4]);
    assert_eq!(pages.len(), 4);
    assert!(!pages[2].contains("&#160;"), "no blank line above the chapter's heading: {}", pages[2]);

    let nav = epub.read("OEBPS/nav.xhtml").unwrap().unwrap();
    let labels: Vec<String> = parse_nav(&nav, "OEBPS/nav.xhtml").unwrap().into_iter().map(|e| e.label).collect();
    assert_eq!(labels, ["The Book", "One & only", "A part", "Two"]);
}

/// A link to a bookmark in another chapter names that chapter's file; one that leads nowhere in
/// the package is only its text.
#[test]
fn links_follow_bookmarks_to_their_chapter() {
    let mut target = Paragraph::with_text("Two", CharProps::default()).styled("Heading1");
    target.insert_object(0, InlineObject::BookmarkStart { name: "far away".into() }, &Default::default()).unwrap();
    let d = document(vec![
        para("One", "Heading1"),
        linked("there", "#far away"),
        linked("gone", "#nowhere"),
        linked("beside", "notes.docx"),
        linked("web", "https://example.com/a b"),
        para_block(target),
    ]);
    let (_, pages) = book(&d);
    let (_, after) = pages[0].split_once("href=\"chapter2.xhtml#").expect("the link names the file");
    let id = after.split('"').next().unwrap();
    assert!(pages[1].contains(&format!("id=\"{id}\"")), "{}", pages[1]);
    assert!(pages[0].contains("https://example.com/a%20b"));
    assert!(!pages[0].contains("nowhere") && !pages[0].contains("notes.docx"), "{}", pages[0]);
    assert!(pages[0].contains("gone") && pages[0].contains("beside"));
}

/// Footnotes and endnotes go to the end of the chapter that refers to them, linked both ways; a
/// heading's note leaves no number in the navigation.
#[test]
fn notes_end_their_chapter() {
    let mut d = document(vec![para("One", "Heading1"), para("Claim.", "Normal"), para("Two", "Heading1"), para("Other.", "Normal")]);
    for (block, kind, text) in [(1, NoteKind::Footnote, "First proof"), (2, NoteKind::Endnote, "Last proof")] {
        let part = if kind == NoteKind::Footnote { PartKind::Footnote } else { PartKind::Endnote };
        let id = d.add_part(part, vec![para(text, "Normal")]);
        d.insert_object(&Pos::body(block, 3), InlineObject::NoteRef { kind, id, custom: String::new() }, &Default::default()).unwrap();
    }
    let (mut epub, pages) = book(&d);
    let nav = epub.read("OEBPS/nav.xhtml").unwrap().unwrap();
    let labels: Vec<String> = parse_nav(&nav, "OEBPS/nav.xhtml").unwrap().into_iter().map(|e| e.label).collect();
    assert_eq!(labels, ["One", "Two"]);
    for (page, n, text) in [(&pages[0], 1, "First proof"), (&pages[1], 2, "Last proof")] {
        let (body, notes) = page.split_once("<section class=\"notes\">").expect("a notes section");
        assert!(body.contains(&format!("href=\"#fn{n}\" epub:type=\"noteref\"")) && body.contains(&format!("id=\"fnref{n}\"")), "{body}");
        assert!(notes.contains(&format!("id=\"fn{n}\"")) && notes.contains(&format!("href=\"#fnref{n}\"")) && notes.contains(text), "{notes}");
    }
}

/// A paragraph style's indents, alignment and italics reach the page, in units that follow the
/// reader's text size; fonts and black text don't.
#[test]
fn paragraph_styles_shape_the_text() {
    let mut d = document(vec![para("It was late.", "Prose"), para("* * *", "Break")]);
    let styles = Arc::make_mut(&mut d.styles);
    let normal = styles.get("Normal").unwrap().clone();
    let mut prose = wordcraft_doc::styles::Style { id: "Prose".into(), name: "Prose".into(), based_on: Some("Normal".into()), ..normal.clone() };
    prose.para.indent_first = Some(18.0);
    let mut scene = wordcraft_doc::styles::Style { id: "Break".into(), name: "Break".into(), based_on: Some("Normal".into()), ..normal };
    scene.para.align = Some(wordcraft_doc::Align::Center);
    scene.chr.italic = Some(true);
    styles.styles.extend([prose, scene]);
    if let Block::Para(p) = Arc::make_mut(&mut d.body[0]) {
        p.runs[0].props.font = Some("Garamond".into());
        p.runs[0].props.color = Some(wordcraft_doc::props::TextColor::Rgb(wordcraft_doc::Rgb::BLACK));
    }
    let (mut epub, pages) = book(&d);
    let css = String::from_utf8(epub.read("OEBPS/style.css").unwrap().unwrap()).unwrap();
    let rule = |text: &str| {
        let line = pages[0].lines().find(|l| l.contains(text)).unwrap();
        let class = line.split_once("class=\"").unwrap().1.split('"').next().unwrap();
        css.lines().find(|l| l.starts_with(&format!(".{class} "))).unwrap().to_string()
    };
    assert!(rule("late").contains("text-indent") && !rule("late").contains("pt"), "{css}");
    assert!(rule("* * *").contains("center"), "{css}");
    assert!(pages[0].contains("<em>* * *</em>"), "{}", pages[0]);
    assert!(!pages[0].contains("Garamond") && !pages[0].contains("color:"), "{}", pages[0]);
}

/// A picture is one file of the package however often it is used; one no decoder reads is its
/// alt text.
#[test]
fn pictures_are_packaged_once() {
    // One red pixel.
    let png = craft_flow::base64_decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC").unwrap();
    let mut d = document(vec![para("Pictures", "Normal")]);
    let mut damaged = png.clone();
    damaged.truncate(45);
    for (data, alt) in [(png.clone(), "red"), (png, "red"), (b"not a picture".to_vec(), "a map"), (damaged, "a chart")] {
        let media = d.add_media(data, "png");
        let image = InlineObject::Image {
            media,
            w: 40.0,
            h: 30.0,
            alt: alt.into(),
            float: Default::default(),
            crop: [0.0; 4],
            fx: Default::default(),
            ole: None,
        };
        d.insert_object(&Pos::body(0, 0), image, &Default::default()).unwrap();
    }
    let (epub, pages) = book(&d);
    assert_eq!(epub.package.manifest.iter().filter(|i| i.media_type.starts_with("image/")).count(), 1);
    assert_eq!(pages[0].matches("src=\"images/").count(), 2, "{}", pages[0]);
    assert!(pages[0].contains("[a map]") && pages[0].contains("[a chart]") && !pages[0].contains("base64"), "{}", pages[0]);
}

/// What a crop hides isn't in the package: the picture's file holds only the part shown, in a
/// group too, and a cropped picture that can't be cut is its alt text.
#[test]
fn cropped_pictures_lose_what_the_crop_hides() {
    // Left half red, right half blue.
    let pixels: Vec<u8> = (0..4 * 4).flat_map(|i| if i % 4 < 2 { [255, 0, 0] } else { [0, 0, 255] }).collect();
    let two = craft_image_codecs::Image::from_u8(4, 4, craft_image_codecs::ChannelLayout::Rgb, pixels).unwrap();
    for (format, ext) in [(craft_image_codecs::Format::Png, "png"), (craft_image_codecs::Format::Jpeg, "jpg")] {
        let mut d = document(vec![para("Pictures", "Normal")]);
        let good = d.add_media(craft_image_codecs::encode(&two, format, &Default::default()).unwrap(), ext);
        let bad = d.add_media(b"not a picture".to_vec(), "png");
        let image = |media: &str, alt: &str| InlineObject::Image {
            media: media.into(),
            w: 20.0,
            h: 40.0,
            alt: alt.into(),
            float: Default::default(),
            crop: [0.5, 0.0, 0.0, 0.0],
            fx: Default::default(),
            ole: None,
        };
        let group = InlineObject::Group {
            w: 20.0,
            h: 40.0,
            canvas: None,
            float: Default::default(),
            ch_w: 20.0,
            ch_h: 40.0,
            children: vec![GroupChild { x: 0.0, y: 0.0, obj: image(&good, "blue") }],
        };
        for object in [image(&good, "blue"), image(&bad, "a map"), group] {
            d.insert_object(&Pos::body(0, 0), object, &Default::default()).unwrap();
        }
        let (mut epub, pages) = book(&d);
        let paths: Vec<String> = epub.package.manifest.iter().filter(|i| i.media_type.starts_with("image/")).map(|i| i.path.clone()).collect();
        assert_eq!(paths.len(), 1, "{paths:?}");
        assert_eq!(pages[0].matches("src=\"images/").count(), 2, "{}", pages[0]);
        assert!(pages[0].contains("[a map]"), "{}", pages[0]);
        let shown = wordcraft_geom::picture::decode_memory(&epub.read(&paths[0]).unwrap().unwrap()).unwrap().to_rgb8();
        assert_eq!(shown.dimensions(), (2, 4));
        assert!(shown.pixels().all(|p| p.0[0] < 90 && p.0[2] > 160), "only blue is left: {shown:?}");
    }
}

/// An SVG picture, which can hold scripts and links, is its alt text.
#[test]
fn svg_pictures_stay_out() {
    let svg =
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9"><script>alert(1)</script><image href="https://example.com/x.png"/></svg>"#;
    let mut d = document(vec![para("Picture", "Normal")]);
    let media = d.add_media(svg.to_vec(), "svg");
    let image = InlineObject::Image {
        media,
        w: 9.0,
        h: 9.0,
        alt: "a logo".into(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    d.insert_object(&Pos::body(0, 0), image, &Default::default()).unwrap();
    let (epub, pages) = book(&d);
    assert!(!epub.package.manifest.iter().any(|i| i.media_type.starts_with("image/")));
    assert!(pages[0].contains("[a logo]") && !pages[0].contains("script"), "{}", pages[0]);
}

/// A paragraph style reaches notes and table cells as it does the body.
#[test]
fn styles_reach_notes_and_tables() {
    let mut d = document(vec![para("Claim", "Normal")]);
    let styles = Arc::make_mut(&mut d.styles);
    let mut aside = styles.get("Normal").unwrap().clone();
    (aside.id, aside.name) = ("Aside".into(), "Aside".into());
    (aside.para.align, aside.chr.italic) = (Some(wordcraft_doc::Align::Center), Some(true));
    styles.styles.push(aside);
    let id = d.add_part(PartKind::Footnote, vec![para("proof", "Aside")]);
    d.insert_object(&Pos::body(0, 5), InlineObject::NoteRef { kind: NoteKind::Footnote, id, custom: String::new() }, &Default::default()).unwrap();
    let mut table = wordcraft_doc::Table::new(1, 1, 100.0);
    table.rows[0].cells[0].blocks = vec![para("cell", "Aside")];
    d.body.push(Arc::new(Block::Table(table)));
    let (mut epub, pages) = book(&d);
    assert!(pages[0].contains("<em>proof</em>") && pages[0].contains("<em>cell</em>"), "{}", pages[0]);
    let css = String::from_utf8(epub.read("OEBPS/style.css").unwrap().unwrap()).unwrap();
    let cell = pages[0].split("<td").nth(1).unwrap().split("cell").next().unwrap();
    assert!(css.contains("text-align: center") && cell.contains("center"), "{css}{}", pages[0]);
}

/// A list a page break or a paragraph interrupts goes on counting.
#[test]
fn an_interrupted_list_goes_on_counting() {
    let mut d = crate::import("html", b"<ol><li>one</li><li>two</li><li>three</li><li>four</li></ol>").unwrap().unwrap();
    if let Block::Para(p) = Arc::make_mut(&mut d.body[2]) {
        p.props.page_break_before = Some(true);
    }
    d.body.insert(3, para("Between", "Normal"));
    let (_, pages) = book(&d);
    assert!(pages[0].contains("<ol>"), "{}", pages[0]);
    assert!(pages[1].contains("<ol start=\"3\">") && pages[1].contains("<ol start=\"4\">"), "{}", pages[1]);
}

/// A long book whose chapters' titles are plain paragraphs is one chapter; with headings, or when it is short, it isn't
/// worth a word.
#[test]
fn a_long_book_of_one_chapter_is_noticed() {
    let text = "It was a dark and stormy night. ".repeat(100);
    let novel = |title: &str, chapters: usize| document((0..chapters).flat_map(|_| [para("Chapter", title), para(&text, "Normal")]).collect());
    assert!(super::is_one_long_chapter(&novel("Normal", 60)));
    assert!(!super::is_one_long_chapter(&novel("Heading1", 60)));
    assert!(!super::is_one_long_chapter(&novel("Normal", 2)));
    // A heading that is only its number starts a chapter too, as it does in the book.
    let mut numbered = crate::import("html", b"<ol><li>x</li></ol>").unwrap().unwrap();
    let item = numbered.body[0].as_para().unwrap().props.clone();
    let mut heading = Paragraph::with_text("", CharProps::default());
    heading.props = item;
    let heading = heading.styled("Heading1");
    numbered.body = novel("Normal", 60).body;
    numbered.body.push(para_block(heading));
    assert_eq!(book(&numbered).1.len(), 2);
    assert!(!super::is_one_long_chapter(&numbered));
}

/// A list that goes on in a table's cells and after the table counts the items in the cells, but not one in a cell that
/// a merged one covers: it isn't in the book.
#[test]
fn list_items_in_table_cells_count() {
    let mut d =
        crate::import("html", b"<ol><li>one</li><li>two</li><li>three</li><li>four</li></ol><table><tr><td>x</td></tr><tr><td>y</td></tr></table>")
            .unwrap()
            .unwrap();
    // A cell that says it continues a merge with none above it is in the book.
    let mut orphan = d.clone();
    let mut table = d.body.remove(4);
    let cell: Vec<_> = d.body.drain(1..3).collect();
    if let Block::Table(t) = Arc::make_mut(&mut table) {
        t.rows[1].cells[0].blocks = cell.clone();
        t.rows[0].cells[0].blocks = cell;
        t.rows[0].cells[0].props.vmerge = VMerge::Restart;
        t.rows[1].cells[0].props.vmerge = VMerge::Continue;
    }
    d.body.insert(1, table);
    let (_, pages) = book(&d);
    let (before, after) = pages[0].split_once("</table>").unwrap();
    assert!(before.contains("<ol start=\"2\">") && after.contains("<ol start=\"4\">"), "{}", pages[0]);

    let mut table = orphan.body.remove(4);
    let cell: Vec<_> = orphan.body.drain(1..3).collect();
    if let Block::Table(t) = Arc::make_mut(&mut table) {
        t.rows[0].cells[0].blocks = cell;
        t.rows[0].cells[0].props.vmerge = VMerge::Continue;
    }
    orphan.body.insert(1, table);
    let (_, pages) = book(&orphan);
    let (before, after) = pages[0].split_once("</table>").unwrap();
    assert!(before.contains("three") && after.contains("<ol start=\"4\">"), "{}", pages[0]);
}

/// Text that reads like a size in an address is left alone.
#[test]
fn addresses_are_kept_as_written() {
    let mut p = Paragraph::with_text("web", CharProps { link: Some("https://example.com/font-size:22pt".into()), ..Default::default() });
    p.runs[0].props.size = Some(22.0);
    let (_, pages) = book(&document(vec![para_block(p)]));
    assert!(pages[0].contains("https://example.com/font-size:22pt") && pages[0].contains("rem"), "{}", pages[0]);
}

/// With personal information removed, the book says nothing about its author: its identifier is
/// the same whoever wrote it.
#[test]
fn the_author_can_be_left_out() {
    let identifier = |author: &str, remove: bool| {
        let mut d = document(vec![para("Text", "Normal")]);
        d.core.creator = author.into();
        d.settings.remove_personal_info = remove;
        let (epub, _) = book(&d);
        assert_eq!(epub.package.creators.is_empty(), remove);
        epub.package.identifier.clone()
    };
    assert_eq!(identifier("Ann", true), identifier("Bo", true));
    assert_ne!(identifier("Ann", false), identifier("Bo", false));
}
