//! A tiny in-code `.docx` builder for the integration tests. Documents are assembled as zip
//! entries; knobs let a test mutate one part at a time to violate exactly one rule.

use std::io::{Cursor, Write};

use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

/// The namespaces a normal WordprocessingML document declares.
pub const NS: &str = concat!(
    r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" "#,
    r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" "#,
    r#"xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" "#,
    r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006""#,
);

/// One namespace declaration for a scan fixture, without the built-in ones.
pub fn ns(w: bool, wp: bool) -> String {
    let mut s = String::new();
    if w {
        s.push_str(r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#);
    }
    if wp {
        if !s.is_empty() {
            s.push(' ');
        }
        s.push_str(r#"xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing""#);
    }
    s
}

pub const CT_HEADER: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml";
pub const CT_FOOTER: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml";
pub const CT_FOOTNOTES: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml";
pub const CT_ENDNOTES: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.endnotes+xml";
pub const CT_COMMENTS: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml";
pub const CT_COMMENTS_EXT: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsExtended+xml";
pub const CT_COMMENTS_IDS: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsIds+xml";
pub const CT_NUMBERING: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml";
pub const CT_SETTINGS: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml";
pub const CT_CUSTOMXML_PROPS: &str = "application/vnd.openxmlformats-officedocument.customXmlProperties+xml";
pub const CT_GLOSSARY: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document.glossary+xml";
pub const CT_STYLES: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml";
pub const CT_FONT_TABLE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.fontTable+xml";
pub const CT_CUSTOM_PROPS: &str = "application/vnd.openxmlformats-officedocument.custom-properties+xml";
pub const CT_CORE_PROPS: &str = "application/vnd.openxmlformats-package.core-properties+xml";
pub const REL_CORE_PROPS: &str = "http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties";
pub const CT_MAIN: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";
pub const CT_TEMPLATE_MAIN: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.template.main+xml";
pub const CT_MACRO_MAIN: &str = "application/vnd.ms-word.document.macroEnabled.main+xml";
pub const CT_MACRO_TEMPLATE_MAIN: &str = "application/vnd.ms-word.template.macroEnabled.main+xml";
pub const CT_CHART: &str = "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";
pub const CT_PEOPLE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.people+xml";
pub const CT_WEB_SETTINGS: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.webSettings+xml";

/// `[Content_Types].xml` with the two standard defaults, the main-document override, then the
/// extra [`defaults`] and [`overrides`] the caller names.
pub fn content_types_xml(defaults: &[(&str, &str)], overrides: &[(&str, &str)]) -> Vec<u8> {
    let mut s = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
    );
    s.push_str(r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#);
    s.push_str(r#"<Default Extension="xml" ContentType="application/xml"/>"#);
    for (ext, ct) in defaults {
        s.push_str(&format!(r#"<Default Extension="{ext}" ContentType="{ct}"/>"#));
    }
    s.push_str(&format!(r#"<Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/>"#));
    for (part, ct) in overrides {
        s.push_str(&format!(r#"<Override PartName="{part}" ContentType="{ct}"/>"#));
    }
    s.push_str("</Types>");
    s.into_bytes()
}

/// The content-type overrides a document with a header, footnotes, comments, styles and a PNG.
pub fn rich_content_types() -> Vec<u8> {
    content_types_xml(
        &[("png", "image/png")],
        &[
            ("/word/header1.xml", CT_HEADER),
            ("/word/footnotes.xml", CT_FOOTNOTES),
            ("/word/comments.xml", CT_COMMENTS),
            ("/word/styles.xml", CT_STYLES),
        ],
    )
}

/// A document part with `body` as the body content and the standard namespaces.
pub fn document_xml(body: &str) -> Vec<u8> {
    format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document {NS}><w:body>{body}</w:body></w:document>"#).into_bytes()
}

/// A relationships part with the given `<Relationship>` children.
pub fn rels_xml(children: &str) -> Vec<u8> {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{children}</Relationships>"#
    )
    .into_bytes()
}

/// The package relationships that point at the main document part.
pub fn package_rels_xml() -> Vec<u8> {
    rels_xml(
        r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
    )
}

/// Replace every occurrence of the same-length `from` with `to` (used to force a duplicate zip
/// entry name, which the zip writer itself refuses to create).
pub fn replace_all(data: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    assert_eq!(from.len(), to.len(), "replacement must preserve length");
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        if data[i..].starts_with(from) {
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(data[i]);
            i += 1;
        }
    }
    out
}

/// Corrupt the compressed data of `name` in a zip so it fails to inflate (CRC mismatch), leaving
/// the central directory intact (so the package is still a readable zip but the part is unusable).
pub fn corrupt_entry_data(zip: &[u8], name: &str) -> Vec<u8> {
    const LOCAL: [u8; 4] = [0x50, 0x4B, 0x03, 0x04];
    let mut out = zip.to_vec();
    for i in 0..out.len().saturating_sub(30) {
        if out.get(i..i + 4) != Some(&LOCAL) {
            continue;
        }
        let nlen = usize::from(u16::from_le_bytes([out[i + 26], out[i + 27]]));
        let elen = usize::from(u16::from_le_bytes([out[i + 28], out[i + 29]]));
        if out.get(i + 30..i + 30 + nlen) != Some(name.as_bytes()) {
            continue;
        }
        let data = i + 30 + nlen + elen;
        if data < out.len() {
            out[data] ^= 0xFF;
        }
        return out;
    }
    out
}

/// Claim `method` (a ZIP compression-method id) for `name` in both the local header and the
/// central directory, so the reader cannot open the entry though the archive itself stays
/// readable. The stored bytes are untouched.
pub fn claim_entry_method(zip: &[u8], name: &str, method: u16) -> Vec<u8> {
    const LOCAL: [u8; 4] = [0x50, 0x4B, 0x03, 0x04];
    const CENTRAL: [u8; 4] = [0x50, 0x4B, 0x01, 0x02];
    let mut out = zip.to_vec();
    // (signature, name-length field, name field, method field). The two headers place these at
    // different offsets, so all four are given explicitly.
    for (sig, nlen_at, name_at, method_at) in [(LOCAL, 26usize, 30usize, 8usize), (CENTRAL, 28, 46, 10)] {
        for i in 0..out.len().saturating_sub(30) {
            if out.get(i..i + 4) != Some(&sig) {
                continue;
            }
            let nlen = usize::from(u16::from_le_bytes([out[i + nlen_at], out[i + nlen_at + 1]]));
            if out.get(i + name_at..i + name_at + nlen) == Some(name.as_bytes()) {
                out[i + method_at..i + method_at + 2].copy_from_slice(&method.to_le_bytes());
            }
        }
    }
    out
}

/// A document under construction.
pub struct Doc {
    pub entries: Vec<(String, Vec<u8>)>,
}

impl Doc {
    /// The minimal valid `.docx`: content types, package rels, a one-paragraph main part and an
    /// empty main relationships part.
    pub fn minimal() -> Doc {
        Doc {
            entries: vec![
                ("[Content_Types].xml".to_string(), content_types_xml(&[], &[])),
                ("_rels/.rels".to_string(), package_rels_xml()),
                ("word/document.xml".to_string(), document_xml(r#"<w:p><w:r><w:t>Hello</w:t></w:r></w:p>"#)),
                ("word/_rels/document.xml.rels".to_string(), rels_xml("")),
            ],
        }
    }

    /// Set a part, adding it when it does not exist yet.
    pub fn set(&mut self, name: &str, bytes: impl Into<Vec<u8>>) {
        let bytes = bytes.into();
        match self.entries.iter_mut().find(|(n, _)| n == name) {
            Some(e) => e.1 = bytes,
            None => self.entries.push((name.to_string(), bytes)),
        }
    }

    /// Remove a part.
    pub fn remove(&mut self, name: &str) {
        self.entries.retain(|(n, _)| n != name);
    }

    /// Replace the main document part's body.
    pub fn set_document(&mut self, body: &str) {
        self.set("word/document.xml", document_xml(body));
    }

    /// Replace the raw main document part bytes.
    pub fn set_document_raw(&mut self, xml: &str) {
        self.set("word/document.xml", xml.as_bytes().to_vec());
    }

    /// Replace the main relationships part.
    pub fn set_doc_rels(&mut self, children: &str) {
        self.set("word/_rels/document.xml.rels", rels_xml(children));
    }

    /// Add a part and the override that gives it a content type.
    pub fn add_with_override(&mut self, name: &str, content_type: &str, bytes: impl Into<Vec<u8>>) {
        self.set(name, bytes);
        let mut types = String::from_utf8(self.get("[Content_Types].xml").to_vec()).expect("utf-8");
        let insert = format!(r#"<Override PartName="/{name}" ContentType="{content_type}"/>"#);
        if !types.contains(&insert) {
            types = types.replace("</Types>", &format!("{insert}</Types>"));
            self.set("[Content_Types].xml", types);
        }
    }

    /// Relate `target` (relative to `word/`, or package-absolute with a leading `/`) to the main
    /// document with a relationship of `kind`, so the part is reachable from the package root.
    pub fn link_main(&mut self, kind: &str, target: &str) {
        let rels = String::from_utf8(self.get("word/_rels/document.xml.rels").to_vec()).expect("utf-8");
        let id: String = target.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        let insert = format!(
            r#"<Relationship Id="rLink_{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/>"#
        );
        let rels = rels.replace("</Relationships>", &format!("{insert}</Relationships>"));
        self.set("word/_rels/document.xml.rels", rels);
    }

    /// Relate `target` (package-absolute with a leading `/`, or relative to the package root) to the
    /// package root with a relationship of `kind`.
    pub fn link_package(&mut self, kind: &str, target: &str) {
        let rels = String::from_utf8(self.get("_rels/.rels").to_vec()).expect("utf-8");
        let id: String = target.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        let insert = format!(
            r#"<Relationship Id="rPkg_{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/>"#
        );
        self.set("_rels/.rels", rels.replace("</Relationships>", &format!("{insert}</Relationships>")));
    }

    /// Add a part with its content type override and relate it to the main document by the
    /// relationship kind that names its story role, so the part is reachable and keeps that role.
    pub fn add_linked(&mut self, name: &str, content_type: &str, bytes: impl Into<Vec<u8>>) {
        self.add_with_override(name, content_type, bytes);
        let kind = match content_type {
            CT_COMMENTS => "comments",
            CT_FOOTNOTES => "footnotes",
            CT_ENDNOTES => "endnotes",
            CT_HEADER => "header",
            CT_FOOTER => "footer",
            CT_GLOSSARY => "glossaryDocument",
            CT_SETTINGS => "settings",
            other => panic!("no story relationship kind for {other}"),
        };
        let target = name.strip_prefix("word/").map_or_else(|| format!("/{name}"), str::to_string);
        self.link_main(kind, &target);
    }

    /// The raw bytes of a part (panics when absent).
    pub fn get(&self, name: &str) -> &[u8] {
        &self.entries.iter().find(|(n, _)| n == name).expect("part exists").1
    }

    /// Build the zip bytes.
    pub fn build(&self) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, bytes) in &self.entries {
            w.start_file(name.as_str(), opts).expect("start file");
            w.write_all(bytes).expect("write file");
        }
        w.finish().expect("finish zip").into_inner()
    }
}

/// A `.docx` with a header relationship and part (used by the rich and REL/REF-HEADER fixtures).
pub fn add_header(doc: &mut Doc) {
    doc.set("word/header1.xml", format!(r#"<?xml version="1.0"?><w:hdr {NS}><w:p><w:r><w:t>Head</w:t></w:r></w:p></w:hdr>"#));
}

/// Encode `text` as UTF-16LE with a byte-order mark, for the encoding canary.
pub fn utf16_le_with_bom(text: &str) -> Vec<u8> {
    let mut out = vec![0xFF, 0xFE];
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

/// Pure-Rust SHA-256 (FIPS 180-4) hex digest for verifying archived fixture bytes in tests.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be,
        0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa,
        0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85,
        0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3,
        0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f,
        0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let bit_len = (data.len() as u64) * 8;
    let mut padded = data.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (dst, add) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *dst = dst.wrapping_add(add);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}
