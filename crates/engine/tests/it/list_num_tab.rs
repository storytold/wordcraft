//! A level's `num` tab stop tabs the text past its label whatever first-line indent the
//! paragraph gives itself (#12641): the issue's markup is a dash bullet whose level carries
//! `<w:tab w:val="num" w:pos="1077"/>`, and two of its lists, one of which sets its paragraph's
//! own `w:firstLine`. All OOXML packages and document text are constructed in memory.

use wordcraft_doc::Pos;
use wordcraft_layout::{LayoutCache, LayoutOptions, layout};

const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;

/// Build an OOXML ZIP entirely in memory.
fn zip(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut zw = craft_zip::Writer::new();
    for (name, body) in entries {
        zw.add(name, body.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    }
    zw.finish().unwrap()
}

/// The issue's file: one bullet level – a dash bullet, a `num` tab at 1077 twips, a left indent
/// of 0 with a 709-twip first line – and two of its lists, the second giving its paragraphs a
/// 567-twip first line of their own.
fn input() -> Vec<u8> {
    let numbering = format!(
        r#"<w:numbering {W}><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="–"/><w:pPr><w:tabs><w:tab w:val="num" w:pos="1077"/></w:tabs><w:ind w:left="0" w:firstLine="709"/></w:pPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
    );
    let item = |ind: &str, text: &str| {
        format!(
            r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>{ind}</w:pPr><w:r><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#
        )
    };
    let body = format!(
        r#"<w:body>{}{}<w:sectPr><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1440" w:bottom="1440" w:left="1440" w:right="1440"/></w:sectPr></w:body>"#,
        item(r#"<w:ind w:firstLine="567"/>"#, "first item"),
        item("", "second item"),
    );
    let doc = format!(r#"<w:document {W}>{body}</w:document>"#);
    let rels = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/></Relationships>"#;
    zip(&[("_rels/.rels", rels), ("word/_rels/document.xml.rels", doc_rels), ("word/document.xml", &doc), ("word/numbering.xml", &numbering)])
}

/// #12641: the level's `num` tab is where the text after its label goes, whatever first-line
/// indent the paragraph sets: Word tabs the text to 1077 twips (53.85 pt) from the margin in
/// both lists, so the text of the two lists starts at the same place.
#[test]
fn a_level_num_tab_tabs_the_text_past_the_bullet_when_the_paragraph_overrides_its_indent() {
    let doc = wordcraft_docx::read(&input()).unwrap();
    // The level keeps its num tab through the import: 1077 twips are 53.85 pt.
    let tab = doc.numbering.level(1, 0).and_then(|l| l.tab).expect("the level's num tab");
    assert!((tab - 53.85).abs() < 0.01, "the level's num tab reads as {tab}");
    let l = layout(&doc, &mut LayoutCache::new(), &LayoutOptions::default());
    assert_eq!(l.pages.len(), 1);
    let margin = 1440.0 / 20.0;
    let want = margin + tab;
    for (i, name) in [(0, "the paragraph with its own first line"), (1, "the paragraph taking the level's")].into_iter() {
        let x = l.caret(&Pos::body(i, 0)).expect("the first character").x;
        assert!((x - want).abs() < 0.1, "{name}: the text starts at {x}, not at the level's num tab {want}");
    }
}
