//! LawCraft helpers for Word packages: appendix page-number prefixes stored in `w:docVars`.
//!
//! `w:sectPr` has no extension slot for a page-number prefix, so LawCraft keeps each section's
//! [`wordcraft_doc::SectionProps::page_num_prefix`] in Word's document variables under names
//! starting with [`wordcraft_doc::section::PAGE_NUM_PREFIX_DOCVAR`]. WordCraft's `wordcraft-docx`
//! crate does not know about that convention; these functions rewrite or read `word/settings.xml`
//! in the OOXML package bytes around a normal docx read/write.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::io::{Cursor, Read, Write};

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use wordcraft_doc::Document;
use wordcraft_doc::section::PAGE_NUM_PREFIX_DOCVAR;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// Most `w:docVars` document variables read from or written to a file (`w:settings/w:docVars`).
pub const MAX_DOC_VARS: usize = 4096;
/// Longest `w:docVar` name kept (ECMA-376 §17.15.1.20: at most 255 characters).
pub const MAX_DOC_VAR_NAME: usize = 255;
/// Longest `w:docVar` value kept.
pub const MAX_DOC_VAR_VALUE: usize = 4096;
/// Longest page-number prefix kept on a section.
const MAX_PAGE_NUM_PREFIX: usize = 16;

const SETTINGS_PART: &str = "word/settings.xml";
/// The WordprocessingML namespace (`w:`).
const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const SETTINGS_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings";
const OFFICE_DOCUMENT_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
const SETTINGS_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml";

/// Errors from reading or rewriting page-number prefix document variables in a package.
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum LawDocxError {
    /// The bytes are not a readable zip archive.
    #[error("not a valid zip package: {0}")]
    Zip(String),
    /// A part is not well-formed XML, or rewriting it failed.
    #[error("malformed XML: {0}")]
    Xml(String),
    /// The input exceeds a safety limit.
    #[error("limit exceeded: {0}")]
    Limit(String),
}

/// Apply per-section page-number prefixes from `w:docVars` in the package's `word/settings.xml`
/// onto `doc`. Missing settings is a no-op. Reserved names are consumed into
/// [`wordcraft_doc::SectionProps::page_num_prefix`]; every other variable is synced into
/// `doc.settings.doc_vars` (replacing that list), with its XML entities decoded. A settings part
/// in UTF-16 (with its byte-order mark, as XML allows) is read as the core reader reads it.
pub fn apply_page_num_prefixes(doc: &mut Document, package: &[u8]) -> Result<(), LawDocxError> {
    let Some((settings, _)) = read_settings_xml(package)? else {
        return Ok(());
    };
    let found = locate(&settings)?;
    doc.settings.doc_vars.clear();
    let mut prefixes: Vec<(usize, String)> = Vec::new();
    // A section's prefix is read wherever it sits in the list; ordinary variables up to the cap.
    for var in found.doc_vars.iter().flat_map(|b| b.vars.iter()) {
        let name: String = var.name.chars().take(MAX_DOC_VAR_NAME).collect();
        let val: String = var.value.chars().take(MAX_DOC_VAR_VALUE).collect();
        match reserved_section_index(&name) {
            Some(idx) => {
                if let Some(prefix) = page_num_prefix_val(Some(&val)) {
                    prefixes.push((idx, prefix));
                }
            }
            None if doc.settings.doc_vars.len() < MAX_DOC_VARS => doc.settings.doc_vars.push((name, val)),
            None => {}
        }
    }
    if prefixes.is_empty() {
        return Ok(());
    }
    let ends: Vec<usize> = doc.sections().iter().map(|(e, _)| *e).collect();
    for (idx, prefix) in prefixes {
        if let Some(end) = ends.get(idx).copied() {
            doc.section_mut(end).page_num_prefix = Some(prefix);
        }
    }
    Ok(())
}

/// Rewrite `word/settings.xml` in `package` so reserved page-number-prefix `w:docVar` entries
/// match `doc`'s sections exactly. Every other document variable the part already holds stays
/// as it was written, byte for byte, however many there are; when the reserved entries already
/// match, the package is not touched at all. A part with no `w:docVars` takes the ordinary
/// variables from `doc.settings.doc_vars` (a document that never came from a Word file). Other
/// settings children are left untouched, and a part written in UTF-16 stays UTF-16.
pub fn write_page_num_prefixes(package: &mut Vec<u8>, doc: &Document) -> Result<(), LawDocxError> {
    let section_vars = section_prefix_vars(doc);
    let Some((settings, encoding)) = read_settings_xml(package)? else {
        let saved = model_vars(doc, section_vars.len());
        if saved.is_empty() && section_vars.is_empty() {
            return Ok(());
        }
        let xml = minimal_settings_with_doc_vars(&saved, &section_vars);
        return replace_settings_xml(package, xml.into_bytes());
    };
    let found = locate(&settings)?;
    let next = match &found.doc_vars {
        Some(block) => {
            let existing: Vec<(&str, &str)> =
                block.vars.iter().filter(|v| v.name.starts_with(PAGE_NUM_PREFIX_DOCVAR)).map(|v| (v.name.as_str(), v.value.as_str())).collect();
            let wanted: Vec<(&str, &str)> = section_vars.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
            if existing == wanted {
                return Ok(());
            }
            splice_block(&settings, block, &section_vars)
        }
        None => {
            let saved = model_vars(doc, section_vars.len());
            if saved.is_empty() && section_vars.is_empty() {
                return Ok(());
            }
            let block = new_block(found.w_prefix.as_deref(), &saved, &section_vars);
            // Schema order: after `w:compat`, before `w:rsids` (ECMA-376 CT_Settings).
            let at = found.compat_end.or(found.rsids_start).unwrap_or(found.root_close);
            let mut out = String::with_capacity(settings.len().saturating_add(block.len()));
            out.push_str(settings.get(..at).unwrap_or(""));
            out.push_str(&block);
            out.push_str(settings.get(at..).unwrap_or(""));
            out
        }
    };
    replace_settings_xml(package, encode_part(&next, encoding))
}

/// The ordinary variables of a document with no `w:docVars` in its settings: as many as fit
/// beside the section prefixes.
fn model_vars(doc: &Document, reserved: usize) -> Vec<(String, String)> {
    doc.settings
        .doc_vars
        .iter()
        .filter(|(n, _)| !n.starts_with(PAGE_NUM_PREFIX_DOCVAR))
        .take(MAX_DOC_VARS.saturating_sub(reserved))
        .map(|(n, v)| (n.clone(), v.clone()))
        .collect()
}

fn page_num_prefix_val(raw: Option<&str>) -> Option<String> {
    let p = raw?.chars().take(MAX_PAGE_NUM_PREFIX).collect::<String>();
    if p.is_empty() { None } else { Some(p) }
}

fn reserved_section_index(name: &str) -> Option<usize> {
    name.strip_prefix(PAGE_NUM_PREFIX_DOCVAR).filter(|n| !n.is_empty()).and_then(|n| n.parse::<usize>().ok())
}

fn section_prefix_vars(doc: &Document) -> Vec<(String, String)> {
    doc.sections()
        .iter()
        .enumerate()
        .filter_map(|(i, (_, sp))| {
            let prefix = sp.page_num_prefix.as_deref().filter(|p| !p.is_empty())?;
            if prefix.chars().count() > MAX_DOC_VAR_VALUE {
                return None;
            }
            Some((format!("{PAGE_NUM_PREFIX_DOCVAR}{i}"), prefix.to_string()))
        })
        .take(MAX_DOC_VARS)
        .collect()
}

/// How a part's text was stored, so a rewrite stores it the same way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Encoding {
    Utf8 { bom: bool },
    Utf16Le,
    Utf16Be,
}

/// A part's text, by its byte-order mark: UTF-16 (little or big endian) or UTF-8.
fn decode_part(bytes: &[u8]) -> Result<(String, Encoding), LawDocxError> {
    let utf16 = |rest: &[u8], le: bool| -> Result<String, LawDocxError> {
        let units: Vec<u16> =
            rest.chunks_exact(2).map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) }).collect();
        String::from_utf16(&units).map_err(|e| LawDocxError::Xml(e.to_string()))
    };
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return Ok((utf16(rest, true)?, Encoding::Utf16Le));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return Ok((utf16(rest, false)?, Encoding::Utf16Be));
    }
    let (rest, bom) = match bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        Some(rest) => (rest, true),
        None => (bytes, false),
    };
    let text = std::str::from_utf8(rest).map_err(|e| LawDocxError::Xml(e.to_string()))?;
    Ok((text.to_string(), Encoding::Utf8 { bom }))
}

fn encode_part(text: &str, encoding: Encoding) -> Vec<u8> {
    match encoding {
        Encoding::Utf8 { bom } => {
            let mut out = if bom { vec![0xEF, 0xBB, 0xBF] } else { Vec::new() };
            out.extend_from_slice(text.as_bytes());
            out
        }
        Encoding::Utf16Le => [0xFF, 0xFE].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect(),
        Encoding::Utf16Be => [0xFE, 0xFF].into_iter().chain(text.encode_utf16().flat_map(u16::to_be_bytes)).collect(),
    }
}

fn read_settings_xml(package: &[u8]) -> Result<Option<(String, Encoding)>, LawDocxError> {
    let mut zip = ZipArchive::new(Cursor::new(package)).map_err(|e| LawDocxError::Zip(e.to_string()))?;
    let idx = match find_part_index(&mut zip, SETTINGS_PART) {
        Some(i) => i,
        None => return Ok(None),
    };
    let mut file = zip.by_index(idx).map_err(|e| LawDocxError::Zip(e.to_string()))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(|e| LawDocxError::Zip(e.to_string()))?;
    decode_part(&bytes).map(Some)
}

fn find_part_index<R: Read + std::io::Seek>(zip: &mut ZipArchive<R>, part: &str) -> Option<usize> {
    for i in 0..zip.len() {
        let Ok(f) = zip.by_index(i) else { continue };
        if f.name().eq_ignore_ascii_case(part) {
            return Some(i);
        }
    }
    None
}

/// One `w:docVar` element: where it is in the part, and its name and value with entities decoded.
struct VarEntry {
    start: usize,
    end: usize,
    name: String,
    value: String,
}

/// The `w:docVars` element: its span, its own tags as written, and its variables.
struct DocVarsBlock {
    start: usize,
    end: usize,
    /// The start tag as written (`<w:docVars>`), or the empty tag for `<w:docVars/>`.
    open: String,
    empty: bool,
    qname: String,
    vars: Vec<VarEntry>,
}

/// Where the settings part's elements are, found by parsing it: markup inside comments,
/// processing instructions or CDATA is never taken for an element.
struct Located {
    /// Where the root's end tag starts.
    root_close: usize,
    /// The prefix bound to the WordprocessingML namespace on the root (`None`: none, or the
    /// default namespace, which unprefixed attributes don't take).
    w_prefix: Option<String>,
    compat_end: Option<usize>,
    rsids_start: Option<usize>,
    doc_vars: Option<DocVarsBlock>,
}

fn position(reader: &Reader<&[u8]>) -> usize {
    usize::try_from(reader.buffer_position()).unwrap_or(usize::MAX)
}

fn locate(xml: &str) -> Result<Located, LawDocxError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut depth = 0usize;
    let mut found = Located { root_close: xml.len(), w_prefix: None, compat_end: None, rsids_start: None, doc_vars: None };
    let mut block: Option<DocVarsBlock> = None;
    let mut var_start: Option<(usize, String, String)> = None;
    let mut root_closed = false;
    loop {
        let before = position(&reader);
        let event = reader.read_event().map_err(|e| LawDocxError::Xml(e.to_string()))?;
        let after = position(&reader);
        match event {
            Event::Start(e) | Event::Empty(e) if depth == 0 => {
                found.w_prefix = w_prefix(&e);
                if matches!(xml.get(before..after), Some(t) if t.ends_with("/>")) {
                    return Err(LawDocxError::Xml("the settings root is empty".into()));
                }
                depth = 1;
            }
            Event::Start(e) => {
                let qname = String::from_utf8_lossy(e.name().as_ref()).to_string();
                let local = local_name(e.name().as_ref()).to_string();
                if depth == 1 && local == "docVars" && found.doc_vars.is_none() && block.is_none() {
                    let open = xml.get(before..after).unwrap_or("").to_string();
                    block = Some(DocVarsBlock { start: before, end: after, open, empty: false, qname, vars: Vec::new() });
                } else if depth == 1 && local == "rsids" && found.rsids_start.is_none() {
                    found.rsids_start = Some(before);
                } else if depth == 2 && local == "docVar" && block.is_some() {
                    let (name, value) = doc_var_attrs(&e);
                    var_start = Some((before, name, value));
                }
                depth = depth.saturating_add(1);
            }
            Event::Empty(e) => {
                let local = local_name(e.name().as_ref()).to_string();
                if depth == 1 && local == "docVars" && found.doc_vars.is_none() && block.is_none() {
                    let qname = String::from_utf8_lossy(e.name().as_ref()).to_string();
                    let open = xml.get(before..after).unwrap_or("").to_string();
                    found.doc_vars = Some(DocVarsBlock { start: before, end: after, open, empty: true, qname, vars: Vec::new() });
                } else if depth == 1 && local == "compat" {
                    found.compat_end = Some(after);
                } else if depth == 1 && local == "rsids" && found.rsids_start.is_none() {
                    found.rsids_start = Some(before);
                } else if depth == 2
                    && local == "docVar"
                    && let Some(b) = block.as_mut()
                {
                    let (name, value) = doc_var_attrs(&e);
                    b.vars.push(VarEntry { start: before, end: after, name, value });
                }
            }
            Event::End(e) => {
                depth = depth.saturating_sub(1);
                let local = local_name(e.name().as_ref()).to_string();
                if depth == 0 {
                    found.root_close = before;
                    root_closed = true;
                } else if depth == 1 && local == "compat" {
                    found.compat_end = Some(after);
                } else if depth == 1 && local == "docVars" {
                    if let Some(mut b) = block.take() {
                        b.end = after;
                        found.doc_vars = Some(b);
                    }
                } else if depth == 2
                    && local == "docVar"
                    && let (Some(b), Some((start, name, value))) = (block.as_mut(), var_start.take())
                {
                    b.vars.push(VarEntry { start, end: after, name, value });
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !root_closed {
        return Err(LawDocxError::Xml("settings root close tag not found".into()));
    }
    Ok(found)
}

/// The prefix the root binds to the WordprocessingML namespace (`xmlns:w="…"`).
fn w_prefix(root: &BytesStart<'_>) -> Option<String> {
    root.attributes().flatten().find_map(|a| {
        let key = a.key.as_ref();
        let prefix = key.strip_prefix(b"xmlns:")?;
        (a.value.as_ref() == W_NS.as_bytes()).then(|| String::from_utf8_lossy(prefix).to_string())
    })
}

/// A `w:docVar`'s name and value, entities decoded (`A &amp; B` is `A & B`).
fn doc_var_attrs(e: &BytesStart<'_>) -> (String, String) {
    let mut name = String::new();
    let mut val = String::new();
    for a in e.attributes().flatten() {
        let key_bytes = a.key.as_ref().to_vec();
        let key = local_name(&key_bytes);
        let value = a
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .map(|v| v.to_string())
            .unwrap_or_else(|_| String::from_utf8_lossy(&a.value).to_string());
        if key == "name" {
            name = value;
        } else if key == "val" {
            val = value;
        }
    }
    (name, val)
}

fn local_name(qname: &[u8]) -> &str {
    let s = std::str::from_utf8(qname).unwrap_or("");
    s.rsplit_once(':').map(|(_, l)| l).unwrap_or(s)
}

/// The settings with `block`'s reserved variables replaced by `section_vars`; every other
/// variable is kept as it was written. A block left with no variables goes.
fn splice_block(settings: &str, block: &DocVarsBlock, section_vars: &[(String, String)]) -> String {
    let mut inner = String::new();
    for v in block.vars.iter().filter(|v| !v.name.starts_with(PAGE_NUM_PREFIX_DOCVAR)) {
        inner.push_str(settings.get(v.start..v.end).unwrap_or(""));
    }
    let prefix = block.qname.rsplit_once(':').map(|(p, _)| p.to_string());
    for (name, val) in section_vars {
        push_doc_var(&mut inner, prefix.as_deref(), name, val);
    }
    let replacement = if inner.is_empty() {
        String::new()
    } else if block.empty {
        let open = block.open.trim_end_matches('>').trim_end().trim_end_matches('/');
        format!("{open}>{inner}</{}>", block.qname)
    } else {
        format!("{}{inner}</{}>", block.open, block.qname)
    };
    let mut out = String::with_capacity(settings.len().saturating_add(replacement.len()));
    out.push_str(settings.get(..block.start).unwrap_or(""));
    out.push_str(&replacement);
    out.push_str(settings.get(block.end..).unwrap_or(""));
    out
}

/// A `docVar` element, under `prefix` when one is bound to the WordprocessingML namespace, else
/// binding `w:` itself so its qualified attributes are in that namespace.
fn push_doc_var(out: &mut String, prefix: Option<&str>, name: &str, val: &str) {
    match prefix {
        Some(p) => {
            out.push_str(&format!("<{p}:docVar {p}:name=\""));
            push_xml_attr(out, name);
            out.push_str(&format!("\" {p}:val=\""));
        }
        None => {
            out.push_str(&format!("<w:docVar xmlns:w=\"{W_NS}\" w:name=\""));
            push_xml_attr(out, name);
            out.push_str("\" w:val=\"");
        }
    }
    push_xml_attr(out, val);
    out.push_str("\"/>");
}

/// A new `w:docVars` element, under the root's prefix for the WordprocessingML namespace, or
/// declaring `w:` on itself when the root binds none.
fn new_block(prefix: Option<&str>, saved: &[(String, String)], section_vars: &[(String, String)]) -> String {
    let (open, close, inner_prefix) = match prefix {
        Some(p) => (format!("<{p}:docVars>"), format!("</{p}:docVars>"), p.to_string()),
        None => (format!("<w:docVars xmlns:w=\"{W_NS}\">"), "</w:docVars>".to_string(), "w".to_string()),
    };
    let mut s = open;
    for (name, val) in saved.iter().chain(section_vars.iter()) {
        push_doc_var(&mut s, Some(&inner_prefix), name, val);
    }
    s.push_str(&close);
    s
}

fn minimal_settings_with_doc_vars(saved: &[(String, String)], section_vars: &[(String, String)]) -> String {
    let mut s = format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:settings xmlns:w="{W_NS}">"#);
    s.push_str(&new_block(Some("w"), saved, section_vars));
    s.push_str("</w:settings>");
    s
}

fn push_xml_attr(out: &mut String, value: &str) {
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
}

/// Where the root element's end tag starts in `xml`, found by parsing it.
fn root_close(xml: &str) -> Result<usize, LawDocxError> {
    let mut reader = Reader::from_str(xml);
    let mut depth = 0usize;
    loop {
        let before = position(&reader);
        match reader.read_event().map_err(|e| LawDocxError::Xml(e.to_string()))? {
            Event::Start(_) => depth = depth.saturating_add(1),
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Ok(before);
                }
            }
            Event::Eof => return Err(LawDocxError::Xml("root close tag not found".into())),
            _ => {}
        }
    }
}

/// Every attribute value named `key` on elements whose local name is `element`, decoded.
fn attribute_values(xml: &str, element: &str, key: &str) -> Vec<(String, std::collections::HashMap<String, String>)> {
    let mut reader = Reader::from_str(xml);
    let mut out = Vec::new();
    while let Ok(event) = reader.read_event() {
        match event {
            Event::Start(e) | Event::Empty(e) if local_name(e.name().as_ref()) == element => {
                let attrs: std::collections::HashMap<String, String> = e
                    .attributes()
                    .flatten()
                    .map(|a| {
                        (
                            local_name(a.key.as_ref()).to_string(),
                            a.normalized_value(quick_xml::XmlVersion::Implicit1_0).map(|v| v.to_string()).unwrap_or_default(),
                        )
                    })
                    .collect();
                out.push((attrs.get(key).cloned().unwrap_or_default(), attrs));
            }
            Event::Eof => break,
            _ => {}
        }
    }
    out
}

fn insert_before_root_close(xml: &str, element: &str) -> Result<String, LawDocxError> {
    let at = root_close(xml)?;
    let mut out = String::with_capacity(xml.len().saturating_add(element.len()));
    out.push_str(xml.get(..at).unwrap_or(""));
    out.push_str(element);
    out.push_str(xml.get(at..).unwrap_or(""));
    Ok(out)
}

/// A settings part this hook adds is part of the package only once the main document part
/// relates to it and the content types name it: add both, each only when it is missing.
fn register_settings_part(entries: &mut Vec<(String, Vec<u8>)>) -> Result<(), LawDocxError> {
    let text_of = |entries: &[(String, Vec<u8>)], name: &str| -> Option<(usize, String, Encoding)> {
        let i = entries.iter().position(|(n, _)| n.eq_ignore_ascii_case(name))?;
        let (text, enc) = decode_part(&entries[i].1).ok()?;
        Some((i, text, enc))
    };
    // The main document part, from the package relationships.
    let main = text_of(entries, "_rels/.rels")
        .and_then(|(_, rels, _)| {
            attribute_values(&rels, "Relationship", "Type")
                .into_iter()
                .find(|(t, _)| t == OFFICE_DOCUMENT_REL)
                .and_then(|(_, a)| a.get("Target").cloned())
        })
        .map(|t| t.trim_start_matches('/').to_string())
        .unwrap_or_else(|| "word/document.xml".to_string());
    let (dir, file) = main.rsplit_once('/').unwrap_or(("", main.as_str()));
    let rels_name = if dir.is_empty() { format!("_rels/{file}.rels") } else { format!("{dir}/_rels/{file}.rels") };
    let target = if dir.eq_ignore_ascii_case("word") { "settings.xml".to_string() } else { format!("/{SETTINGS_PART}") };
    match text_of(entries, &rels_name) {
        Some((i, rels, enc)) => {
            let existing = attribute_values(&rels, "Relationship", "Type");
            if !existing.iter().any(|(t, _)| t == SETTINGS_REL) {
                let ids: Vec<String> = existing.iter().filter_map(|(_, a)| a.get("Id").cloned()).collect();
                let id = (1..).map(|n| format!("rId{n}")).find(|id| !ids.contains(id)).unwrap_or_else(|| "rIdSettings".into());
                let rel = format!(r#"<Relationship Id="{id}" Type="{SETTINGS_REL}" Target="{target}"/>"#);
                entries[i].1 = encode_part(&insert_before_root_close(&rels, &rel)?, enc);
            }
        }
        None => {
            let rels = format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{SETTINGS_REL}" Target="{target}"/></Relationships>"#
            );
            entries.push((rels_name, rels.into_bytes()));
        }
    }
    if let Some((i, types, enc)) = text_of(entries, "[Content_Types].xml") {
        let named = attribute_values(&types, "Override", "PartName").iter().any(|(p, _)| p.eq_ignore_ascii_case(&format!("/{SETTINGS_PART}")));
        if !named {
            let over = format!(r#"<Override PartName="/{SETTINGS_PART}" ContentType="{SETTINGS_TYPE}"/>"#);
            entries[i].1 = encode_part(&insert_before_root_close(&types, &over)?, enc);
        }
    }
    Ok(())
}

fn replace_settings_xml(package: &mut Vec<u8>, settings: Vec<u8>) -> Result<(), LawDocxError> {
    let mut entries = {
        let mut src = ZipArchive::new(Cursor::new(package.as_slice())).map_err(|e| LawDocxError::Zip(e.to_string()))?;
        let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
        for i in 0..src.len() {
            let mut file = src.by_index(i).map_err(|e| LawDocxError::Zip(e.to_string()))?;
            let name = file.name().to_string();
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).map_err(|e| LawDocxError::Zip(e.to_string()))?;
            entries.push((name, bytes));
        }
        entries
    };
    match entries.iter_mut().find(|(name, _)| name.eq_ignore_ascii_case(SETTINGS_PART)) {
        Some(entry) => entry.1 = settings,
        None => {
            entries.push((SETTINGS_PART.to_string(), settings));
            register_settings_part(&mut entries)?;
        }
    }
    let mut out = ZipWriter::new(Cursor::new(Vec::new()));
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated).compression_level(Some(6));
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for (name, bytes) in &entries {
        let lower = name.to_ascii_lowercase();
        let opts = if [".png", ".jpg", ".jpeg", ".gif", ".webp"].iter().any(|e| lower.ends_with(e)) { stored } else { deflated };
        out.start_file(name.as_str(), opts).map_err(|e| LawDocxError::Zip(e.to_string()))?;
        out.write_all(bytes).map_err(|e| LawDocxError::Zip(e.to_string()))?;
    }
    let finished = out.finish().map_err(|e| LawDocxError::Zip(e.to_string()))?;
    *package = finished.into_inner();
    Ok(())
}
