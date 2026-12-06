//! WordCraft DOCX reader and writer (ECMA-376 / ISO/IEC 29500 WordprocessingML).
//!
//! Delegates file-format parsing and serialization to `craft-docx`, adapting
//! between the shared `craft-wordmodel` and WordCraft's application document model.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod fit;
mod model_bridge;
mod text_wrap;

pub use craft_docx::{
    DEFAULT_SPIN_COUNT, DocxError, EmbeddedFont, Flavor, MAX_PASSWORD_CHARS, MAX_SOURCES, MAX_XML_FILE, PASSWORD_REQUIRED, PasswordCheck,
    WRONG_PASSWORD, XmlKind, check_password, check_protection_password, encrypt, encrypt_standard_for_tests, encrypt_with_spin_count, package_title,
    protection_hash, sniff_xml,
};

pub fn decrypt(bytes: &[u8], password: Option<&str>) -> Result<Vec<u8>, DocxError> {
    wordcraft_doc::cfb_guard::check(bytes).map_err(DocxError::Xml)?;
    craft_docx::decrypt(bytes, password)
}

pub fn is_encrypted(bytes: &[u8]) -> bool {
    wordcraft_doc::cfb_guard::check(bytes).is_ok() && craft_docx::is_encrypted(bytes)
}

pub use model_bridge::{from_shared_model, to_shared_model};

/// An alternative format chunk's content, as a [`ChunkImporter`] gets it.
pub struct AltChunk<'a> {
    pub content_type: &'a str,
    pub part: &'a str,
    pub bytes: &'a [u8],
}

/// Turns a chunk into a document; `None` leaves the chunk out.
pub type ChunkImporter<'a> = &'a dyn Fn(&AltChunk) -> Option<wordcraft_doc::Document>;

/// How [`read_with`] reads a package.
#[derive(Clone, Copy, Default)]
pub struct ReadOptions<'a> {
    pub password: Option<&'a str>,
    pub chunks: Option<ChunkImporter<'a>>,
}

/// Read a package into WordCraft's document model.
pub fn read(bytes: &[u8]) -> Result<wordcraft_doc::Document, DocxError> {
    read_with(bytes, &Default::default())
}

/// Read a package with a password.
pub fn read_with_password(bytes: &[u8], password: Option<&str>) -> Result<wordcraft_doc::Document, DocxError> {
    read_with(bytes, &ReadOptions { password, ..Default::default() })
}

/// Read a package with options.
pub fn read_with(bytes: &[u8], opts: &ReadOptions) -> Result<wordcraft_doc::Document, DocxError> {
    let bridge_importer = |shared_chunk: &craft_docx::AltChunk| -> Option<craft_wordmodel::Document> {
        let importer = opts.chunks?;
        let chunk = AltChunk { content_type: shared_chunk.content_type, part: shared_chunk.part, bytes: shared_chunk.bytes };
        let doc = importer(&chunk)?;
        match to_shared_model(&doc) {
            Ok(shared) => Some(shared),
            Err(e) => {
                log::warn!("docx: dropping alt chunk {}: {e}", chunk.part);
                None
            }
        }
    };

    if is_encrypted(bytes) {
        let decrypted = zeroize::Zeroizing::new(decrypt(bytes, opts.password)?);
        let normalized = text_wrap::normalize_package_encrypted(&decrypted);
        let shared_opts =
            craft_docx::ReadOptions { password: None, chunks: opts.chunks.as_ref().map(|_| &bridge_importer as craft_docx::ChunkImporter) };
        let package_bytes = normalized.as_deref().map_or(decrypted.as_slice(), Vec::as_slice);
        let shared = craft_docx::read_with(package_bytes, &shared_opts)?;
        return from_shared_model(shared);
    }

    let normalized = text_wrap::normalize_package(bytes);
    let shared_opts =
        craft_docx::ReadOptions { password: opts.password, chunks: opts.chunks.as_ref().map(|_| &bridge_importer as craft_docx::ChunkImporter) };

    let shared = craft_docx::read_with(normalized.as_deref().unwrap_or(bytes), &shared_opts)?;
    from_shared_model(shared)
}

/// Read a Word XML file (`.xml`).
pub fn read_xml(bytes: &[u8]) -> Result<wordcraft_doc::Document, DocxError> {
    read_xml_with_limits(bytes, MAX_XML_FILE, text_wrap::MAX_PART, craft_docx::sniff_xml)
}

fn read_xml_with_limits(
    bytes: &[u8],
    max_xml_file: usize,
    max_flat_opc_input: u64,
    sniff: impl FnOnce(&[u8]) -> craft_docx::XmlKind,
) -> Result<wordcraft_doc::Document, DocxError> {
    if bytes.len() > max_xml_file {
        return craft_docx::read_xml(bytes).and_then(from_shared_model);
    }
    let normalized = if bytes.len() as u64 <= max_flat_opc_input && sniff(bytes) == craft_docx::XmlKind::FlatOpc {
        text_wrap::normalize_flat_opc(bytes)
    } else {
        None
    };
    let shared = craft_docx::read_xml(normalized.as_deref().unwrap_or(bytes))?;
    from_shared_model(shared)
}

/// Write a document as `.docx`.
pub fn write(doc: &wordcraft_doc::Document) -> Result<Vec<u8>, DocxError> {
    let shared = to_shared_model(doc)?;
    craft_docx::write(&shared)
}

/// Write a document with a specific package flavor.
pub fn write_as(doc: &wordcraft_doc::Document, flavor: Flavor) -> Result<Vec<u8>, DocxError> {
    let shared = to_shared_model(doc)?;
    craft_docx::write_as(&shared, flavor)
}

/// Write a document as a Flat OPC XML file.
pub fn write_flat(doc: &wordcraft_doc::Document) -> Result<Vec<u8>, DocxError> {
    let shared = to_shared_model(doc)?;
    craft_docx::write_flat(&shared)
}

/// Write a document as Word 2003 XML.
pub fn write_wordml2003(doc: &wordcraft_doc::Document) -> Result<Vec<u8>, DocxError> {
    let shared = to_shared_model(doc)?;
    craft_docx::write_wordml2003(&shared)
}

/// Draw a chart.
pub fn chart_items(spec: &wordcraft_doc::chart::ChartSpec, theme: &[wordcraft_doc::Rgb], w: f32, h: f32) -> Vec<wordcraft_doc::graphic::GraphicItem> {
    let (Ok(shared_spec), Ok(shared_theme)) = (
        model_bridge::convert_ref::<_, craft_wordmodel::chart::ChartSpec>(spec),
        model_bridge::convert_ref::<_, Vec<craft_wordmodel::props::Rgb>>(theme),
    ) else {
        return Vec::new();
    };
    let shared_items = craft_docx::chart_items(&shared_spec, &shared_theme, w, h);
    model_bridge::convert(shared_items).unwrap_or_else(|e| {
        log::warn!("docx: chart items could not be converted: {e}");
        Vec::new()
    })
}

/// Write a chart part.
pub fn chart_xml(spec: &wordcraft_doc::chart::ChartSpec) -> Vec<u8> {
    let Ok(shared_spec) = model_bridge::convert_ref(spec) else {
        return Vec::new();
    };
    craft_docx::chart_xml(&shared_spec).into_bytes()
}

/// Draw SmartArt.
pub fn smart_art_items(
    spec: &wordcraft_doc::smart_art::SmartArtSpec,
    theme: &[wordcraft_doc::Rgb],
    w: f32,
    h: f32,
) -> Vec<wordcraft_doc::graphic::GraphicItem> {
    let (Ok(shared_spec), Ok(shared_theme)) = (
        model_bridge::convert_ref::<_, craft_wordmodel::smart_art::SmartArtSpec>(spec),
        model_bridge::convert_ref::<_, Vec<craft_wordmodel::props::Rgb>>(theme),
    ) else {
        return Vec::new();
    };
    let shared_items = craft_docx::smart_art_items(&shared_spec, &shared_theme, w, h);
    model_bridge::convert(shared_items).unwrap_or_else(|e| {
        log::warn!("docx: smart art items could not be converted: {e}");
        Vec::new()
    })
}

/// Read bibliography sources from a `b:Sources` file.
pub fn read_sources(bytes: &[u8]) -> Result<Sources, DocxError> {
    let shared = craft_docx::read_sources(bytes)?;
    Ok(Sources { sources: model_bridge::convert(shared.sources).map_err(|e| DocxError::Xml(e.to_string()))?, style: shared.style })
}

/// The font files embedded in the document's font table.
pub fn embedded_fonts(doc: &wordcraft_doc::Document) -> Vec<EmbeddedFont> {
    let mut shared = craft_wordmodel::Document::new();
    shared.passthrough = doc.passthrough.clone();
    craft_docx::embedded_fonts(&shared)
}

/// A `b:Sources` document read into the document model.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sources {
    pub sources: Vec<wordcraft_doc::Source>,
    pub style: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_xml_skips_sniffing_when_input_exceeds_size_limits() {
        let flat = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage">
  <pkg:part pkg:name="/_rels/.rels" pkg:contentType="application/vnd.openxmlformats-package.relationships+xml">
    <pkg:xmlData>
      <Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
        <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
      </Relationships>
    </pkg:xmlData>
  </pkg:part>
  <pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml">
    <pkg:xmlData><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t xml:space="preserve"><w:p><w:r><w:t>Recovered</w:t></w:r></w:p></w:t></w:r></w:p></w:body></w:document></pkg:xmlData>
  </pkg:part>
</pkg:package>"#;

        // Encode as UTF-16LE with BOM so sniff_xml would have to decode the whole buffer if called.
        let mut utf16 = Vec::with_capacity(2 + flat.len() * 2);
        utf16.extend_from_slice(&[0xFF, 0xFE]);
        for unit in flat.encode_utf16() {
            utf16.extend_from_slice(&unit.to_le_bytes());
        }

        // Exceeding MAX_XML_FILE skips sniffing and delegates straight to the shared reader.
        let doc_over_xml =
            read_xml_with_limits(&utf16, utf16.len() - 1, text_wrap::MAX_PART, |_| panic!("sniff_xml must not run when input exceeds MAX_XML_FILE"))
                .expect("delegates to shared reader");
        assert_eq!(doc_over_xml.plain_text(wordcraft_doc::StoryRef::Body), "", "normalization was skipped");

        // Exceeding the Flat OPC repair cap also skips sniffing before delegating.
        let doc_over_part = read_xml_with_limits(&utf16, MAX_XML_FILE, (utf16.len() - 1) as u64, |_| {
            panic!("sniff_xml must not run when input exceeds Flat OPC normalization cap")
        })
        .expect("delegates to shared reader");
        assert_eq!(doc_over_part.plain_text(wordcraft_doc::StoryRef::Body), "", "normalization was skipped");

        // Within limits, UTF-16 Flat OPC is sniffed and repaired.
        let doc_ok = read_xml_with_limits(&utf16, utf16.len(), utf16.len() as u64, craft_docx::sniff_xml).expect("within limits");
        assert_eq!(doc_ok.plain_text(wordcraft_doc::StoryRef::Body), "Recovered");
    }
}
