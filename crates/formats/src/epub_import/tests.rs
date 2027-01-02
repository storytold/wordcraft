use wordcraft_doc::para::{InlineObject, NoteKind};
use wordcraft_doc::{Align, Block, Document, Paragraph};

const CONTAINER: &str = r#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
<rootfiles><rootfile full-path="Book/book.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;

/// A package of `pages` (file name and body markup) in reading order, and `files` beside them. The
/// spine lists every page a second time, which a reader of hostile files ignores. The package has no file for a page
/// without a name.
fn epub(pages: &[(&str, &str)], files: &[(&str, &[u8])]) -> Vec<u8> {
    let items: String = pages
        .iter()
        .enumerate()
        .filter(|(_, (n, _))| !n.is_empty())
        .map(|(k, (n, _))| {
            let kind = if n.ends_with(".png") { "image/png" } else { "application/xhtml+xml" };
            format!(r#"<item id="p{k}" href="{n}" media-type="{kind}"/>"#)
        })
        .collect();
    let spine: String = (0..pages.len() * 2).map(|k| k % pages.len()).map(|k| format!(r#"<itemref idref="p{k}"/>"#)).collect();
    let opf = format!(
        r#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
<metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Fish &amp; Chips</dc:title><dc:creator>Ann Smith</dc:creator>
<dc:creator>Bob Jones</dc:creator><dc:language>en-GB</dc:language></metadata><manifest>{items}</manifest><spine>{spine}</spine></package>"#
    );
    let mut z = craft_zip::Writer::new();
    let mut add = |name: &str, data: &[u8]| z.add(name, data, craft_zip::Compression::Stored).unwrap();
    add("mimetype", b"application/epub+zip");
    add("META-INF/container.xml", CONTAINER.as_bytes());
    add("Book/book.opf", opf.as_bytes());
    for (name, body) in pages.iter().filter(|(n, _)| !n.is_empty() && !n.ends_with(".png")) {
        let page = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head><title>Not text</title><link rel="stylesheet" type="text/css" href="style.css"/></head><body>{body}</body></html>"#
        );
        add(&format!("Book/{name}"), page.as_bytes());
    }
    for (name, data) in files {
        add(name, data);
    }
    z.finish().unwrap()
}

fn open(bytes: &[u8]) -> Document {
    crate::import("epub", bytes).unwrap().unwrap()
}

fn paras(d: &Document) -> Vec<&Paragraph> {
    d.body.iter().filter_map(|b| if let Block::Para(p) = &**b { Some(p) } else { None }).collect()
}

fn para<'d>(d: &'d Document, text: &str) -> &'d Paragraph {
    paras(d).into_iter().find(|p| p.text.contains(text)).unwrap_or_else(|| panic!("no {text:?}"))
}

/// Where the document's link over `text` leads: the text of the paragraph with its bookmark.
fn follow(d: &Document, from: &str) -> String {
    let link = para(d, from).runs.iter().find_map(|r| r.props.link.clone()).expect("a link");
    let name = link.strip_prefix('#').expect("a bookmark").to_string();
    let here = |p: &&Paragraph| p.objects.iter().any(|o| matches!(o, InlineObject::BookmarkStart { name: n } if *n == name));
    paras(d).into_iter().find(here).expect("the bookmark").text.replace('\u{FFFC}', "")
}

/// The properties, the reading order, and a page break where each file after the first starts.
#[test]
fn a_book_opens_in_reading_order() {
    let d = open(&epub(&[("one.xhtml", "<h1>One</h1><p>First</p>"), ("two.xhtml", "<h1>Two</h1><p>Second</p>")], &[]));
    assert_eq!((d.core.title.as_str(), d.core.creator.as_str()), ("Fish & Chips", "Ann Smith; Bob Jones"));
    assert_eq!(d.styles.default_chr.lang.as_deref(), Some("en-GB"));
    let breaks: Vec<(String, bool)> =
        paras(&d).iter().map(|p| (p.text.replace('\u{FFFC}', ""), d.styles.resolve_para(&p.props).page_break_before)).collect();
    let expected = [("One", false), ("First", false), ("Two", true), ("Second", false)];
    assert_eq!(breaks, expected.map(|(t, b)| (t.to_string(), b)));
}

/// The linked style sheet's indents, alignment and italics are the text's.
#[test]
fn a_linked_style_sheet_applies() {
    let css = b"p.body { text-indent: 1.5em; margin: 0 } p.scene { text-align: center } .thought { font-style: italic }";
    let page = r#"<p class="body">It was <span class="thought">late</span>.</p><p class="scene">* * *</p>"#;
    let d = open(&epub(&[("one.xhtml", page)], &[("Book/style.css", css)]));
    let body = para(&d, "late");
    assert!(d.styles.resolve_para(&body.props).indent_first > 0.0);
    assert_eq!(body.runs.iter().map(|r| r.props.italic == Some(true)).collect::<Vec<_>>(), [false, true, false]);
    assert_eq!(d.styles.resolve_para(&para(&d, "* * *").props).align, Align::Center);
}

/// Links lead to a file's start, or to any element's id in it; ids two files share stay apart.
#[test]
fn links_lead_across_files() {
    let one = r##"<h1 id="top">One</h1><p>file: <a href="two.xhtml">x</a></p><p>id: <a href="two.xhtml#sp%20ot">x</a></p>
<p>same: <a href="#top">x</a></p><p>out: <a href="https://example.com/">x</a></p><p>gone: <a href="notes.docx">x</a></p>
<p>path: <a href="two.xhtml#a%2F..%2Fb">x</a></p>"##;
    let two = r#"<h1 id="top">Two</h1><p>Between</p><ul id="sp ot"><li>Spot</li></ul><p id="b">Wrong</p><p id="a/../b">Path</p>"#;
    let d = open(&epub(&[("one.xhtml", one), ("two.xhtml", two)], &[]));
    assert_eq!([follow(&d, "file:"), follow(&d, "id:"), follow(&d, "same:"), follow(&d, "path:")], ["Two", "Spot", "One", "Path"]);
    assert_eq!(para(&d, "out:").runs.iter().find_map(|r| r.props.link.as_deref().map(str::to_string)).as_deref(), Some("https://example.com/"));
    assert!(para(&d, "gone:").runs.iter().all(|r| r.props.link.is_none()));
}

/// Notes marked as such, on the page or in a file of notes, are the document's notes and are gone
/// from its text; one that nothing refers to stays. A note loses its own mark, not another number.
#[test]
fn marked_notes_become_notes() {
    let one = r##"<p>Claim<a epub:type="noteref" href="#n1" id="r1"><sup>1</sup></a> and
more<a role="doc-noteref" href="notes.xhtml#e1">2</a>.</p>
<aside epub:type="footnote" id="n1"><p><a href="#r1">1</a>. <em>First</em> proof</p></aside><aside epub:type="footnote" id="n9"><p>Stray</p></aside>"##;
    let notes = r#"<h2>Notes</h2><ol><li role="doc-endnote" id="e1"><p><a href="one.xhtml">20</a> Last proof</p></li></ol>"#;
    let d = open(&epub(&[("one.xhtml", one), ("notes.xhtml", notes)], &[]));
    let claim = para(&d, "Claim");
    let found: Vec<(NoteKind, String)> = claim
        .objects
        .iter()
        .filter_map(|o| if let InlineObject::NoteRef { kind, id, .. } = o { Some((*kind, *id)) } else { None })
        .map(|(kind, id)| {
            let text: String = d.parts[&id]
                .blocks
                .iter()
                .filter_map(|b| if let Block::Para(p) = &**b { Some(p.text.replace('\u{FFFC}', "")) } else { None })
                .collect();
            (kind, text.trim().to_string())
        })
        .collect();
    assert_eq!(found, [(NoteKind::Footnote, "First proof".to_string()), (NoteKind::Endnote, "20 Last proof".to_string())]);
    let body: String = paras(&d).iter().map(|p| p.text.as_str()).collect();
    assert!(!body.contains("proof") && !body.contains('1') && body.contains("Stray") && body.contains("Notes"), "{body}");
}

/// No note's text is lost: one that only another note refers to, or a reference the HTML reader leaves out, stays
/// where it is, and later links to a note lead to its reference.
#[test]
fn notes_the_document_cannot_hold_stay_in_the_text() {
    let one = r##"<p>Claim<a epub:type="noteref" href="#n1">1</a></p><p>again: <a epub:type="noteref" href="#n1">1</a></p>
<template><a epub:type="noteref" href="#n3">3</a></template><svg><a epub:type="noteref" href="#n4">4</a></svg>
<aside epub:type="footnote" id="n1"><p>Outer <a epub:type="noteref" href="#n2">2</a></p></aside><aside epub:type="footnote" id="n2"><p>Inner</p></aside>
<aside epub:type="footnote" id="n3"><p>Hidden</p></aside><aside epub:type="footnote" id="n4"><p>Drawn</p></aside>"##;
    let d = open(&epub(&[("one.xhtml", one)], &[]));
    let texts: Vec<&str> = paras(&d).iter().map(|p| p.text.as_str()).collect();
    for kept in ["Inner", "Hidden", "Drawn"] {
        assert_eq!(texts.iter().filter(|t| t.contains(kept)).count(), 1, "{kept} in {texts:?}");
    }
    assert!(!texts.iter().any(|t| t.contains("Outer")), "{texts:?}");
    assert_eq!(para(&d, "Claim").objects.iter().filter(|o| matches!(o, InlineObject::NoteRef { .. })).count(), 1);
    assert_eq!(follow(&d, "again:"), "Claim");
}

/// A cover drawn in SVG, as most books have it, is a picture, and so is a page that is an image file.
#[test]
fn an_svg_cover_is_a_picture() {
    let red = craft_flow::base64_decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC").unwrap();
    let cover = r#"<svg xmlns:xlink="http://www.w3.org/1999/xlink"><image width="9" height="9" xlink:href="img/cover.png"/></svg>"#;
    let pages = [("cover.xhtml", cover), ("one.xhtml", "<p>Text</p>"), ("plate%231%3f.png", "")];
    let d = open(&epub(&pages, &[("Book/img/cover.png", &red), ("Book/plate#1?.png", &red)]));
    let pictures = paras(&d).iter().flat_map(|p| &p.objects).filter(|o| matches!(o, InlineObject::Image { .. })).count();
    assert_eq!(pictures, 2);
    assert_eq!(paras(&d).iter().map(|p| p.text.replace('\u{FFFC}', "")).collect::<String>().trim(), "Text");
}

/// A picture that is missing, damaged or of a kind WordCraft doesn't show says so in its place, unless its alt text
/// does. One that is there keeps the alt text it had, or none.
#[test]
fn a_picture_that_cannot_be_shown_is_not_silent() {
    let red = craft_flow::base64_decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC").unwrap();
    let page = r#"<p>a<img src="img/gone%20one.png"/>b</p><p>c<img alt=" " src="bad.png"/>d</p><p>e<img alt="A map" src="bad.png"/>f</p>
<svg><image href="bad.png"/></svg><p>g<img src="red.png"/><img alt="Red" src="red.png"/><img alt="[This picture could not be shown: a print]" src="red.png"/>h</p><p>i<img/>j</p>"#;
    let d = open(&epub(&[("one.xhtml", page)], &[("Book/red.png", &red), ("Book/bad.png", b"not a picture")]));
    let notice = |name: &str| format!("[This picture could not be shown: “{name}”]");
    let texts: Vec<String> = paras(&d).iter().map(|p| p.text.replace('\u{FFFC}', "")).filter(|t| !t.trim().is_empty()).collect();
    let bad = notice("bad.png");
    assert_eq!(texts, [format!("a{}b", notice("gone one.png")), format!("c{bad}d"), "eA mapf".into(), bad, "gh".into(), "ij".into()]);
    let alts = |p: &Paragraph| {
        p.objects.iter().filter_map(|o| if let InlineObject::Image { alt, .. } = o { Some(alt.to_string()) } else { None }).collect::<Vec<_>>()
    };
    assert_eq!(paras(&d).into_iter().flat_map(alts).collect::<Vec<_>>(), ["", "Red", "[This picture could not be shown: a print]"]);
}

/// A missing or damaged file says so where it belongs; a book with nothing readable, or one that
/// is encrypted, doesn't open.
#[test]
fn what_cannot_be_read_is_not_silent() {
    let pages = [("one.xhtml", "<p>First</p>"), ("two.xhtml", "<p>Second</p>"), ("three.xhtml", "<p>Third</p>")];
    let mut bytes = epub(&pages, &[]);
    let at = bytes.windows(6).position(|w| w == b"Second").unwrap();
    bytes[at] = b'X';
    let d = open(&bytes);
    let text: Vec<&str> = paras(&d).iter().map(|p| p.text.as_str()).collect();
    assert!(text.len() == 3 && text[0].contains("First") && text[1].contains("Book/two.xhtml") && text[2].contains("Third"), "{text:?}");

    // A picture that can't be read, and a part the package lists no file for.
    let mut bytes = epub(&[("one.xhtml", "<p>First</p>"), ("plate.png", "")], &[("Book/plate.png", b"picture bytes")]);
    let at = bytes.windows(7).position(|w| w == b"picture").unwrap();
    bytes[at] = b'X';
    let d = open(&bytes);
    assert!(para(&d, "Book/plate.png").text.contains("missing"));
    assert!(para(&open(&epub(&[("one.xhtml", "<p>First</p>"), ("", "")], &[])), "“p1”").text.contains("missing"));
    assert!(crate::import("epub", &epub(&[("plate.png", "")], &[])).unwrap().is_err());

    let locked = br#"<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container" xmlns:enc="http://www.w3.org/2001/04/xmlenc#">
<enc:EncryptedData><enc:EncryptionMethod Algorithm="http://www.w3.org/2001/04/xmlenc#aes256-cbc"/>
<enc:CipherData><enc:CipherReference URI="Book/one.xhtml"/></enc:CipherData></enc:EncryptedData></encryption>"#;
    let e = crate::import("epub", &epub(&pages, &[("META-INF/encryption.xml", locked)])).unwrap().unwrap_err();
    assert!(e.contains("encrypted"), "{e}");
    assert!(crate::import("epub", &epub(&[], &[])).unwrap().is_err());
}

/// Markup that ends anywhere, and a note that refers to itself, open.
#[test]
fn hostile_pages_are_harmless() {
    let whole = r##"<p id="a">x<a epub:type="noteref" href="#n">1</a></p><aside epub:type="footnote" id="n"><p>see <a epub:type="noteref" href="#n">1</a></p></aside><svg><image href="#n"/></svg><table id="t"><tr><td>c</td></tr></table>"##;
    for end in (0..whole.len()).filter(|e| whole.is_char_boundary(*e)) {
        open(&epub(&[("one.xhtml", &whole[..end])], &[]));
    }
}
