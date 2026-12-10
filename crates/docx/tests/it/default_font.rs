//! A file that names no font anywhere (no `w:rFonts` in its runs, styles or document defaults)
//! opens in Times New Roman, as in Word, not in the font WordCraft gives new documents (#10367).
use wordcraft_doc::Document;
use wordcraft_doc::props::CharProps;

/// A package whose document, styles and font table name no font, with the given `w:docDefaults`.
fn package(doc_defaults: &str) -> Vec<u8> {
    const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    let root = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let rels = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/fontTable" Target="fontTable.xml"/></Relationships>"#;
    let doc = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="{W}"><w:body><w:p><w:r><w:t>Plain text</w:t></w:r></w:p></w:body></w:document>"#
    );
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:styles xmlns:w="{W}">{doc_defaults}<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style></w:styles>"#
    );
    let fonts = format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:fonts xmlns:w="{W}"/>"#);
    let mut zw = craft_zip::Writer::new();
    for (name, body) in [
        ("_rels/.rels", root),
        ("word/_rels/document.xml.rels", rels),
        ("word/document.xml", doc.as_str()),
        ("word/styles.xml", styles.as_str()),
        ("word/fontTable.xml", fonts.as_str()),
    ] {
        zw.add(name, body.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    }
    zw.finish().unwrap()
}

/// The font of the first run of the first paragraph, as layout and the font box see it.
fn first_run_font(d: &Document) -> (String, String) {
    let p = d.body.iter().find_map(|b| b.as_para()).expect("a paragraph");
    let run = p.runs.first().map(|r| r.props.clone()).unwrap_or_default();
    let c = d.styles.resolve_char(p.props.style.as_deref(), &run);
    (c.font, c.font_cs)
}

#[test]
fn a_file_that_names_no_font_opens_in_times_new_roman() {
    let tnr = "Times New Roman".to_string();
    for defaults in ["<w:docDefaults/>", "<w:docDefaults><w:rPrDefault><w:rPr/></w:rPrDefault><w:pPrDefault><w:pPr/></w:pPrDefault></w:docDefaults>"]
    {
        let d = wordcraft_docx::read(&package(defaults)).unwrap();
        assert_eq!(first_run_font(&d), (tnr.clone(), tnr.clone()), "{defaults}");
        // Saving and reopening keeps it.
        let again = wordcraft_docx::read(&wordcraft_docx::write(&d).unwrap()).unwrap();
        assert_eq!(first_run_font(&again), (tnr.clone(), tnr.clone()), "{defaults} after a save");
    }
}

#[test]
fn a_new_document_keeps_its_own_default_font() {
    let d = Document::new();
    let new_font = d.styles.resolve_char(None, &CharProps::default()).font;
    let opened = wordcraft_docx::read(&package("<w:docDefaults/>")).unwrap();
    assert_ne!(new_font, first_run_font(&opened).0, "a new document is not drawn in the fallback for files that name no font");
}
