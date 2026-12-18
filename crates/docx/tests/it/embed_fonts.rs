//! The fonts a document embeds in the file it is saved as (#6329): the settings are kept on
//! save, and the fonts the document uses are written into the package.
use std::collections::BTreeMap;

use wordcraft_docx::FontFace;

const W_NS: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
const RT: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/";

fn zip(entries: &[(&str, String)]) -> Vec<u8> {
    let mut z = craft_zip::Writer::new();
    for (name, text) in entries {
        z.add(name, text.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    }
    z.finish().unwrap()
}

fn unzip(bytes: &[u8]) -> BTreeMap<String, String> {
    let mut z = craft_zip::Archive::open(bytes, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();
    let names: Vec<String> = z.names().map(|n| n.into_owned()).collect();
    let mut parts = BTreeMap::new();
    for name in names {
        if let Ok(Some(bytes)) = z.read(&name, 16 << 20)
            && let Ok(s) = String::from_utf8(bytes)
        {
            parts.insert(name, s);
        }
    }
    parts
}

/// A package whose settings part holds `settings`.
pub fn fixture(settings: &str) -> Vec<u8> {
    let root_rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{RT}officeDocument" Target="word/document.xml"/></Relationships>"#
    );
    let doc_rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{RT}settings" Target="settings.xml"/></Relationships>"#
    );
    zip(&[
        ("_rels/.rels", root_rels),
        ("word/document.xml", format!(r#"<w:document {W_NS}><w:body><w:p/></w:body></w:document>"#)),
        ("word/_rels/document.xml.rels", doc_rels),
        ("word/settings.xml", format!(r#"<w:settings {W_NS}>{settings}</w:settings>"#)),
    ])
}

#[test]
fn the_font_settings_are_kept_on_save() {
    let doc = wordcraft_docx::read(&fixture("<w:embedTrueTypeFonts/><w:embedSystemFonts/><w:saveSubsetFonts/>")).unwrap();
    assert!(doc.settings.embed_true_type_fonts);
    assert!(doc.settings.embed_system_fonts);
    assert!(doc.settings.save_subset_fonts);

    let parts = unzip(&wordcraft_docx::write(&doc).unwrap());
    let settings = &parts["word/settings.xml"];
    assert!(settings.contains("<w:embedTrueTypeFonts/>"), "{settings}");
    assert!(settings.contains("<w:embedSystemFonts/>"), "{settings}");
    assert!(settings.contains("<w:saveSubsetFonts/>"), "{settings}");

    let again = wordcraft_docx::read(&wordcraft_docx::write(&doc).unwrap()).unwrap();
    assert!(again.settings.embed_true_type_fonts && again.settings.embed_system_fonts && again.settings.save_subset_fonts);
}

#[test]
fn the_fonts_the_resolver_gives_are_written_into_the_package() {
    let mut doc = wordcraft_docx::read(&fixture("")).unwrap();
    doc.body = wordcraft_doc::Document::from_text("hello").body;
    let bytes =
        wordcraft_docx::write_as_embedding(&doc, wordcraft_docx::Flavor::Document, &mut |_name| vec![(FontFace::Regular, vec![9u8; 512])]).unwrap();
    let parts = unzip(&bytes);
    let table = &parts["word/fontTable.xml"];
    assert!(table.contains(r#"<w:embedRegular r:id="rId1" w:fontKey="{"#), "{table}");
    // The font file is in the package (it is not text, so it is not in the text parts).
    let z = craft_zip::Archive::open(&bytes, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();
    let names: Vec<String> = z.names().map(|n| n.into_owned()).collect();
    assert!(names.iter().any(|n| n.starts_with("word/fonts/")), "{names:?}");
    // The fonts are in the file, and they read back as the files that were embedded.
    let back = wordcraft_docx::read(&bytes).unwrap();
    let fonts = wordcraft_docx::embedded_fonts(&back);
    assert!(!fonts.is_empty(), "the fonts the document names are embedded");
    assert!(fonts.iter().all(|f| f.data == vec![9u8; 512]), "{:?}", fonts.iter().map(|f| f.name.clone()).collect::<Vec<_>>());
}
