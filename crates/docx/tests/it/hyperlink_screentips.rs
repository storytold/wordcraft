//! Original OOXML fixtures. ScreenTips are hyperlink data, not run formatting.
use wordcraft_doc::{CharProps, Pos};

fn package() -> Vec<u8> {
    let mut zip = craft_zip::Writer::new();
    for (name, xml) in [
        (
            "word/document.xml",
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body><w:p><w:r><w:t>Before. </w:t></w:r><w:hyperlink r:id="external" w:tooltip="Original café &amp; &quot;Ω&quot;"><w:r><w:t>First</w:t></w:r></w:hyperlink><w:hyperlink r:id="external" w:tooltip="Different hint"><w:r><w:t>Second</w:t></w:r></w:hyperlink><w:hyperlink w:anchor="target" w:tooltip="Internal hint"><w:r><w:t>Internal</w:t></w:r></w:hyperlink></w:p><w:p><w:bookmarkStart w:id="0" w:name="target"/><w:r><w:t>Target.</w:t></w:r><w:bookmarkEnd w:id="0"/></w:p><w:sectPr/></w:body></w:document>"#,
        ),
        (
            "_rels/.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="main" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
        ),
        (
            "word/_rels/document.xml.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="external" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.invalid/reference" TargetMode="External"/></Relationships>"#,
        ),
    ] {
        zip.add(name, xml.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    }
    zip.finish().unwrap()
}

#[test]
fn hyperlink_screentips_survive_edited_saves_without_merging_different_hints() {
    let mut doc = wordcraft_docx::read(&package()).unwrap();
    for _ in 0..2 {
        doc.insert_text(&Pos::body(0, 0), "Edit. ", &CharProps::default()).unwrap();
        let bytes = wordcraft_docx::write(&doc).unwrap();
        let mut zip = craft_zip::Archive::open(&bytes, craft_zip::Limits { max_entries: 100, max_total_bytes: 1 << 20 }).unwrap();
        let xml = String::from_utf8(zip.read("word/document.xml", 1 << 16).unwrap().unwrap()).unwrap();
        assert_eq!(xml.matches("w:tooltip=").count(), 3, "{xml}");
        for tip in ["Original café &amp; &quot;Ω&quot;", "Different hint", "Internal hint"] {
            assert!(xml.contains(&format!("w:tooltip=\"{tip}\"")), "{xml}");
        }
        assert!(xml.contains("w:anchor=\"target\""));
        doc = wordcraft_docx::read(&bytes).unwrap();
        let p = doc.body[0].as_para().unwrap();
        for (text, tip) in [("First", "Original café & \"Ω\""), ("Second", "Different hint"), ("Internal", "Internal hint")] {
            let offset = p.text.find(text).unwrap();
            assert_eq!(p.props_of_char(offset).link_tooltip.as_deref(), Some(tip), "{text}");
        }
        assert!(doc.body[0].as_para().unwrap().plain_text().ends_with("FirstSecondInternal"));
    }
}
