//! A section's page-number prefix (`page_num_prefix`) rides in Word's document variables
//! (`w:settings/w:docVars`), because `w:sectPr` has no extension slot: emitting `w:extLst` or a
//! `w:pgNumPrefix` element there is not valid OOXML. The value still round-trips through
//! LawCraft's `wordcraft_law_docx` package hooks (engine io calls the same functions).

use std::io::Read;

use quick_xml::Reader;
use quick_xml::events::Event;
use wordcraft_doc::section::{PAGE_NUM_PREFIX_DOCVAR, SectionProps};
use wordcraft_doc::{Document, InlineObject, Paragraph, PartKind, para_block};
use wordcraft_docx::{read, write};
use wordcraft_law_docx::{MAX_DOC_VARS, apply_page_num_prefixes, write_page_num_prefixes};

/// Write then patch prefixes into the package (as the engine save path does).
fn save(doc: &Document) -> Vec<u8> {
    let mut bytes = write(doc).expect("write");
    write_page_num_prefixes(&mut bytes, doc).expect("prefix write");
    bytes
}

/// Read then apply prefixes from the package (as the engine open path does).
fn open(bytes: &[u8]) -> Document {
    let mut doc = read(bytes).expect("read");
    apply_page_num_prefixes(&mut doc, bytes).expect("prefix apply");
    doc
}

/// One part of a written package as text.
fn part(bytes: Vec<u8>, name: &str) -> String {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("zip");
    let mut xml = String::new();
    zip.by_name(name).expect("the part").read_to_string(&mut xml).expect("read");
    xml
}

fn sect(doc: &Document) -> SectionProps {
    doc.sections().into_iter().next().map(|(_, s)| s.clone()).expect("a section")
}

fn doc_with_prefix(prefix: &str) -> Document {
    let mut d = Document::new();
    let field = InlineObject::Field { instr: "PAGE".into(), result: "1".into(), locked: false, dirty: false, code: false, form: String::new() };
    let mut fp = Paragraph::new();
    fp.insert_text(0, prefix, &Default::default()).unwrap();
    fp.insert_object(prefix.len(), field, &Default::default()).unwrap();
    let id = d.add_part(PartKind::Footer, vec![para_block(fp)]);
    d.last_section.footers.default = Some(id);
    d.last_section.page_num_start = Some(1);
    d.last_section.page_num_prefix = Some(prefix.to_string());
    d
}

/// The qualified names of `parent`'s direct child elements in `xml`.
fn children_of(xml: &str, parent: &str) -> Vec<String> {
    let mut r = Reader::from_str(xml);
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut inside = false;
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if inside {
                    if depth == 0 {
                        out.push(name);
                    }
                    depth += 1;
                } else if name == parent {
                    inside = true;
                    depth = 0;
                }
            }
            Ok(Event::Empty(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if inside && depth == 0 {
                    out.push(name);
                }
            }
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if inside {
                    if depth == 0 && name == parent {
                        inside = false;
                    } else {
                        depth = depth.saturating_sub(1);
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

#[test]
fn page_num_prefix_is_a_document_variable_not_an_invalid_section_child() {
    let bytes = save(&doc_with_prefix("A"));
    let doc_xml = part(bytes.clone(), "word/document.xml");
    assert!(!doc_xml.contains("w:pgNumPrefix"), "must not emit the invalid section element: {doc_xml}");
    assert!(!doc_xml.contains("w:extLst"), "must not add an extension to w:sectPr: {doc_xml}");
    let settings = part(bytes, "word/settings.xml");
    assert!(settings.contains("w:docVars") && settings.contains("w:docVar"), "{settings}");
    assert!(settings.contains(&format!("{PAGE_NUM_PREFIX_DOCVAR}0")) && settings.contains("w:val=\"A\""), "{settings}");
}

#[test]
fn every_sectpr_child_is_valid_and_docvars_holds_only_docvar() {
    let bytes = save(&doc_with_prefix("A"));
    let doc_xml = part(bytes.clone(), "word/document.xml");
    // ECMA-376 (WordprocessingML) CT_SectPr: the only permitted children of w:sectPr.
    let allowed = [
        "w:headerReference",
        "w:footerReference",
        "w:footnotePr",
        "w:endnotePr",
        "w:type",
        "w:pgSz",
        "w:pgMar",
        "w:paperSrc",
        "w:pgBorders",
        "w:lnNumType",
        "w:pgNumType",
        "w:cols",
        "w:formProt",
        "w:vAlign",
        "w:noEndnote",
        "w:titlePg",
        "w:textDirection",
        "w:bidi",
        "w:rtlGutter",
        "w:docGrid",
        "w:printerSettings",
        "w:sectPrChange",
    ];
    for name in children_of(&doc_xml, "w:sectPr") {
        assert!(allowed.contains(&name.as_str()), "`{name}` is not a valid w:sectPr child: {doc_xml}");
    }
    let settings = part(bytes, "word/settings.xml");
    let vars = children_of(&settings, "w:docVars");
    assert!(!vars.is_empty(), "the prefix is stored as a document variable: {settings}");
    for name in vars {
        assert_eq!(name, "w:docVar", "w:docVars may only hold w:docVar children: {settings}");
    }
}

#[test]
fn page_num_prefix_round_trips_through_document_variables() {
    let doc = doc_with_prefix("Add. ");
    let back = open(&save(&doc));
    assert_eq!(sect(&back).page_num_prefix.as_deref(), Some("Add. "));
    // The consumed variable does not linger on the re-read document.
    assert!(back.settings.doc_vars.is_empty(), "{:?}", back.settings.doc_vars);
}

#[test]
fn other_document_variables_are_preserved_but_reserved_ones_are_consumed() {
    let mut doc = doc_with_prefix("A");
    doc.settings.doc_vars.push(("MyVar".into(), "kept".into()));
    let back = open(&save(&doc));
    assert_eq!(back.settings.doc_vars, vec![("MyVar".to_string(), "kept".to_string())]);
    assert_eq!(sect(&back).page_num_prefix.as_deref(), Some("A"));
}

#[test]
fn section_prefix_survives_a_full_document_variable_list() {
    // The reader caps the total number of document variables. A full ordinary list must not crowd
    // the prefix out, or a document's page numbering is lost the next time it is opened.
    let mut doc = doc_with_prefix("A");
    doc.settings.doc_vars = (0..MAX_DOC_VARS).map(|i| (format!("Var{i}"), "x".to_string())).collect();
    let back = open(&save(&doc));
    assert_eq!(sect(&back).page_num_prefix.as_deref(), Some("A"), "the section prefix must survive a full variable list");
    assert_eq!(back.settings.doc_vars.len(), MAX_DOC_VARS - 1, "the ordinary variables fill only what the section prefix leaves");
}

/// `bytes` with part `name` set to `content` (`None` removes it).
fn with_part(bytes: &[u8], name: &str, content: Option<&[u8]>) -> Vec<u8> {
    use std::io::Write;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("zip");
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).expect("entry");
        let entry = f.name().to_string();
        let mut data = Vec::new();
        f.read_to_end(&mut data).expect("read");
        if entry == name {
            continue;
        }
        out.start_file(entry, opts).expect("start");
        out.write_all(&data).expect("write");
    }
    if let Some(content) = content {
        out.start_file(name, opts).expect("start");
        out.write_all(content).expect("write");
    }
    out.finish().expect("finish").into_inner()
}

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

#[test]
fn document_variables_keep_their_entities_decoded() {
    let mut doc = doc_with_prefix("A");
    doc.settings.doc_vars.push(("MyVar".into(), "A & B".into()));
    let bytes = save(&doc);
    let settings = part(bytes.clone(), "word/settings.xml");
    assert!(settings.contains("A &amp; B") && !settings.contains("&amp;amp;"), "{settings}");
    let back = open(&bytes);
    assert_eq!(back.settings.doc_vars, vec![("MyVar".to_string(), "A & B".to_string())]);
    // Saved again, the value is escaped once, not again on top of the first time.
    let again = part(save(&back), "word/settings.xml");
    assert!(again.contains("A &amp; B") && !again.contains("&amp;amp;"), "{again}");
}

#[test]
fn variables_the_file_holds_are_kept_as_written_and_an_unchanged_package_is_left_alone() {
    // More variables than the model keeps, and one with an entity: none may change or go.
    let mut vars: String = (0..MAX_DOC_VARS + 10).map(|i| format!(r#"<w:docVar w:name="V{i}" w:val="x &amp; y"/>"#)).collect();
    vars.push_str(&format!(r#"<w:docVar w:name="{PAGE_NUM_PREFIX_DOCVAR}0" w:val="A"/>"#));
    let settings = format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:settings xmlns:w="{W}"><w:docVars>{vars}</w:docVars></w:settings>"#);
    let base = with_part(&write(&doc_with_prefix("A")).expect("write"), "word/settings.xml", Some(settings.as_bytes()));
    // The prefix is already there: nothing to change, so the package isn't rewritten.
    let mut same = base.clone();
    write_page_num_prefixes(&mut same, &open(&base)).expect("prefix write");
    assert_eq!(same, base, "a save that changes no prefix leaves the variables untouched");
    // A new prefix replaces only the reserved variable.
    let mut changed = base.clone();
    write_page_num_prefixes(&mut changed, &doc_with_prefix("B")).expect("prefix write");
    let after = part(changed.clone(), "word/settings.xml");
    for i in [0, MAX_DOC_VARS + 9] {
        assert!(after.contains(&format!(r#"<w:docVar w:name="V{i}" w:val="x &amp; y"/>"#)), "V{i} kept as written");
    }
    assert!(after.contains(r#"w:val="B""#) && !after.contains(r#"w:val="A""#), "{}", &after[after.len().saturating_sub(300)..]);
}

#[test]
fn a_commented_out_variables_block_is_not_the_one_rewritten() {
    let settings = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><w:settings xmlns:w="{W}"><!-- <w:docVars/> --><w:docVars><w:docVar w:name="Keep" w:val="1"/></w:docVars></w:settings>"#
    );
    let mut bytes = with_part(&write(&Document::new()).expect("write"), "word/settings.xml", Some(settings.as_bytes()));
    write_page_num_prefixes(&mut bytes, &doc_with_prefix("A")).expect("prefix write");
    let after = part(bytes.clone(), "word/settings.xml");
    assert!(after.contains("<!-- <w:docVars/> -->"), "the comment is left as it was: {after}");
    assert_eq!(sect(&open(&bytes)).page_num_prefix.as_deref(), Some("A"), "the real block holds the prefix: {after}");
}

#[test]
fn a_new_variables_block_binds_its_namespace() {
    // A default namespace and no `w:` prefix on the root.
    let settings = format!(r#"<?xml version="1.0" encoding="UTF-8"?><settings xmlns="{W}"><zoom percent="100"/></settings>"#);
    let mut bytes = with_part(&write(&Document::new()).expect("write"), "word/settings.xml", Some(settings.as_bytes()));
    write_page_num_prefixes(&mut bytes, &doc_with_prefix("A")).expect("prefix write");
    let after = part(bytes.clone(), "word/settings.xml");
    let mut r = quick_xml::NsReader::from_str(&after);
    let mut vars = 0;
    loop {
        match r.read_resolved_event() {
            Ok((quick_xml::name::ResolveResult::Bound(ns), Event::Start(e) | Event::Empty(e))) if e.local_name().as_ref() == b"docVar" => {
                assert_eq!(ns.as_ref(), W.as_bytes());
                let e = e.into_owned();
                for a in e.attributes().flatten() {
                    let bound = matches!(r.resolver_mut().resolve_attribute(a.key).0, quick_xml::name::ResolveResult::Bound(_));
                    assert!(bound, "{after}");
                }
                vars += 1;
            }
            Ok((quick_xml::name::ResolveResult::Unknown(p), _)) => panic!("unbound prefix {p:?}: {after}"),
            Ok((_, Event::Eof)) => break,
            Err(e) => panic!("{e}: {after}"),
            _ => {}
        }
    }
    assert_eq!(vars, 1, "{after}");
    assert_eq!(sect(&open(&bytes)).page_num_prefix.as_deref(), Some("A"));
}

#[test]
fn a_settings_part_the_hook_adds_is_related_and_typed() {
    let bytes = with_part(&write(&Document::new()).expect("write"), "word/settings.xml", None);
    let rels = part(bytes.clone(), "word/_rels/document.xml.rels");
    let rels = rels.replace("relationships/settings\"", "relationships/removed\"");
    let mut bytes = with_part(&bytes, "word/_rels/document.xml.rels", Some(rels.as_bytes()));
    let types = part(bytes.clone(), "[Content_Types].xml").replace("/word/settings.xml", "/word/removed.xml");
    bytes = with_part(&bytes, "[Content_Types].xml", Some(types.as_bytes()));
    write_page_num_prefixes(&mut bytes, &doc_with_prefix("A")).expect("prefix write");
    let rels = part(bytes.clone(), "word/_rels/document.xml.rels");
    assert!(rels.contains("relationships/settings\"") && rels.contains("Target=\"settings.xml\""), "{rels}");
    let types = part(bytes.clone(), "[Content_Types].xml");
    assert!(types.contains("PartName=\"/word/settings.xml\""), "{types}");
    assert_eq!(sect(&open(&bytes)).page_num_prefix.as_deref(), Some("A"));
}

#[test]
fn a_utf16_settings_part_opens_and_stays_utf16() {
    let settings = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?><w:settings xmlns:w="{W}"><w:docVars><w:docVar w:name="{PAGE_NUM_PREFIX_DOCVAR}0" w:val="A"/></w:docVars></w:settings>"#
    );
    let utf16: Vec<u8> = [0xFF, 0xFE].into_iter().chain(settings.encode_utf16().flat_map(u16::to_le_bytes)).collect();
    let mut bytes = with_part(&save(&doc_with_prefix("A")), "word/settings.xml", Some(&utf16));
    let mut doc = read(&bytes).expect("read");
    apply_page_num_prefixes(&mut doc, &bytes).expect("a UTF-16 settings part opens");
    assert_eq!(sect(&doc).page_num_prefix.as_deref(), Some("A"));
    write_page_num_prefixes(&mut bytes, &doc_with_prefix("B")).expect("prefix write");
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes.clone())).expect("zip");
    let mut raw = Vec::new();
    zip.by_name("word/settings.xml").expect("settings").read_to_end(&mut raw).expect("read");
    assert!(raw.starts_with(&[0xFF, 0xFE]), "still UTF-16, as its declaration says");
    assert_eq!(sect(&open(&bytes)).page_num_prefix.as_deref(), Some("B"));
}
