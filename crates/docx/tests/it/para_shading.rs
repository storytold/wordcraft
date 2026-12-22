//! Explicit automatic paragraph shading (`w:shd w:val="clear" w:fill="auto"`, ECMA-376 Part 1
//! §17.3.1.31) takes off the fill of the paragraph's style. Fixtures are hand-written.

use wordcraft_doc::Document;
use wordcraft_doc::props::Rgb;

fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zw = craft_zip::Writer::new();
    for (name, bytes) in entries {
        zw.add(name, bytes, craft_zip::Compression::Deflated).unwrap();
    }
    zw.finish().unwrap()
}

/// A package whose "Shaded" style fills paragraphs yellow and whose "Clear" style, based on it, does not.
fn docx(body: &str) -> Vec<u8> {
    const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
    let root = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let rels = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#;
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><w:styles {W}><w:style w:type="paragraph" w:styleId="Shaded"><w:name w:val="Shaded"/><w:pPr><w:shd w:val="clear" w:color="auto" w:fill="FFFF00"/></w:pPr></w:style><w:style w:type="paragraph" w:styleId="Clear"><w:name w:val="Clear"/><w:basedOn w:val="Shaded"/><w:pPr><w:shd w:val="clear" w:color="auto" w:fill="auto"/></w:pPr></w:style></w:styles>"#
    );
    let doc = format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:document {W}><w:body>{body}</w:body></w:document>"#);
    zip(&[
        ("_rels/.rels", root.as_bytes()),
        ("word/_rels/document.xml.rels", rels.as_bytes()),
        ("word/styles.xml", styles.as_bytes()),
        ("word/document.xml", doc.as_bytes()),
    ])
}

fn fills(d: &Document) -> Vec<Option<Rgb>> {
    d.body.iter().filter_map(|b| b.as_para()).map(|p| d.styles.resolve_para(&p.props).shading).collect()
}

#[test]
fn automatic_shading_overrides_the_style_and_round_trips() {
    let body = r#"<w:p><w:pPr><w:pStyle w:val="Shaded"/></w:pPr><w:r><w:t>inherits</w:t></w:r></w:p>
        <w:p><w:pPr><w:pStyle w:val="Shaded"/><w:shd w:val="clear" w:color="auto" w:fill="auto"/></w:pPr><w:r><w:t>direct</w:t></w:r></w:p>
        <w:p><w:pPr><w:pStyle w:val="Clear"/></w:pPr><w:r><w:t>style</w:t></w:r></w:p>
        <w:p><w:pPr><w:pStyle w:val="Clear"/><w:shd w:val="clear" w:color="auto" w:fill="0000FF"/></w:pPr><w:r><w:t>blue</w:t></w:r></w:p>"#;
    let expected = vec![Rgb::parse("FFFF00"), None, None, Rgb::parse("0000FF")];
    let d = wordcraft_docx::read(&docx(body)).unwrap();
    assert_eq!(fills(&d), expected);
    let again = wordcraft_docx::read(&wordcraft_docx::write(&d).unwrap()).unwrap();
    assert_eq!(fills(&again), expected, "saved and reopened");
}
