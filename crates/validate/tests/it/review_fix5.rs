//! In-memory fixtures for the ten review findings on #8244.

use crate::common::{CT_CUSTOM_PROPS, CT_GLOSSARY, CT_MAIN, CT_SETTINGS, CT_TEMPLATE_MAIN, Doc, NS, rels_xml, replace_all};
use crate::raw_zip::{self, Record};
use std::io::Cursor;
use wordcraft_validate::{Evidence, Finding, Report, Severity, Verdict, validate_bytes};

const ENTRY_LIMIT: usize = 20_000;
const OFFICE_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";
const DOCTYPE: &str = r#"<!DOCTYPE w:document [<!ENTITY label "sample">]>"#;
const CHAIN: &str = r#"<!DOCTYPE w:document [<!ENTITY uri "urn:foreign"><!ENTITY link "&uri;">]>"#;
const UNRESOLVED_NS: &str = r#"xmlns:q="&link;""#;

fn finding<'a>(report: &'a Report, rule: &str) -> Option<&'a Finding> {
    report.findings.iter().find(|f| f.rule == rule)
}

fn coverage(report: &Report, text: &str) -> bool {
    report.coverage_notes.iter().any(|note| note.contains(text))
}

fn assert_doctype(report: &Report, part: &str, severity: Severity, evidence: Evidence) {
    let finding = report.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part)).expect("DOCTYPE finding");
    assert_eq!((finding.severity, finding.evidence), (severity, evidence), "{report:?}");
}

fn document(doc: &mut Doc, body: &str, extra_ns: &str, doctype: &str) {
    doc.set_document_raw(&format!(r#"{doctype}<w:document {NS} {extra_ns}><w:body>{body}</w:body></w:document>"#));
}

fn template_report(body: &str, extra_ns: &str, doctype: &str) -> Report {
    let mut doc = Doc::minimal();
    let types = std::str::from_utf8(doc.get("[Content_Types].xml")).unwrap().replace(CT_MAIN, CT_TEMPLATE_MAIN);
    doc.set("[Content_Types].xml", types);
    document(&mut doc, body, extra_ns, doctype);
    validate_bytes(&doc.build())
}

fn records(doc: &Doc) -> Vec<Record> {
    doc.entries.iter().map(|(name, body)| Record::new(name, 0, body)).collect()
}

fn fill_directory(records: &mut Vec<Record>) {
    records.extend((records.len()..ENTRY_LIMIT).map(|i| Record::new(format!("pad{i}/"), 0, [])));
}

#[test]
fn fix5_01_capped_override_cannot_supply_measured_grade() {
    let mut doc = Doc::minimal();
    doc.set_doc_rels(r#"<Relationship Id="rS" Type="urn:vendor" Target="s.xml"/>"#);
    doc.set("word/s.xml", format!(r#"<!DOCTYPE w:settings [<!ENTITY label "sample">]><w:settings {NS}/>"#));
    let types = std::str::from_utf8(doc.get("[Content_Types].xml")).unwrap().strip_suffix("</Types>").unwrap().to_owned();
    for (padding, final_type, duplicate, severity, evidence) in [
        (ENTRY_LIMIT - 4, "application/xml", false, Severity::Warning, Evidence::ByConstruction),
        (ENTRY_LIMIT - 5, "application/xml", true, Severity::Warning, Evidence::ByConstruction),
        (ENTRY_LIMIT - 5, CT_SETTINGS, true, Severity::Error, Evidence::Observed),
    ] {
        let defaults: String = (0..padding).map(|i| format!(r#"<Default Extension="unused{i}" ContentType="text/plain"/>"#)).collect();
        doc.set(
            "[Content_Types].xml",
            format!(
                r#"{types}<Override PartName="/word/s.xml" ContentType="{CT_SETTINGS}"/>{defaults}<Override PartName="/word/s.xml" ContentType="{final_type}"/></Types>"#
            ),
        );
        let report = validate_bytes(&doc.build());
        assert_eq!(finding(&report, "CT-DUP-OVERRIDE").is_some(), duplicate, "{report:?}");
        assert!(finding(&report, "CT-UNDECLARED").is_none(), "{report:?}");
        assert_doctype(&report, "word/s.xml", severity, evidence);
    }
}

#[test]
fn fix5_02_directory_rejection_precedes_body_read() {
    let bytes = Doc { entries: vec![("a".to_string(), vec![b'X'])] }.build();
    let crc = raw_zip::crc32(b"X").to_le_bytes();
    let wrong_crc = raw_zip::crc32(b"Y").to_le_bytes();
    assert_eq!(bytes.windows(crc.len()).filter(|window| *window == crc).count(), 2);
    let bad = replace_all(&bytes, &crc, &wrong_crc);
    assert!(coverage(&validate_bytes(&bad), "could not be decompressed"));
    let rejected = |mut archive: Vec<u8>| {
        archive.push(b'\n');
        validate_bytes(&archive)
    };
    let good_rejected = rejected(bytes);
    let bad_rejected = rejected(bad);
    assert_eq!(good_rejected.verdict, Verdict::Incomplete, "{good_rejected:?}");
    assert_eq!(good_rejected.checks_run, ["PKG-NOT-ZIP"]);
    assert!(coverage(&good_rejected, "directory identities could not be established"), "{good_rejected:?}");
    assert_eq!(bad_rejected.coverage_notes, good_rejected.coverage_notes);
}

#[test]
fn fix5_03_raw_directory_cap_withholds_main_body_identity() {
    let mut doc = Doc::minimal();
    document(&mut doc, "<w:p/>", "", DOCTYPE);
    let complete = validate_bytes(&doc.build());
    assert_doctype(&complete, "word/document.xml", Severity::Error, Evidence::Observed);
    let mut entries = records(&doc);
    let repeated = format!("pad{}/", entries.len());
    fill_directory(&mut entries);
    entries.push(Record::new(&repeated, 0, []));
    let suffix = raw_zip::build(&entries);
    let reader = zip::ZipArchive::new(Cursor::new(&suffix)).unwrap();
    assert_eq!(reader.len(), ENTRY_LIMIT);
    let report = validate_bytes(&suffix);
    assert!(coverage(&report, "duplicate entry checking stopped early"), "{report:?}");
    assert!(!coverage(&report, "the archive declares"), "{report:?}");
    assert!(finding(&report, "PKG-DUP-ENTRY").is_none(), "{report:?}");
    assert_doctype(&report, "word/document.xml", Severity::Warning, Evidence::ByConstruction);
    entries.swap(ENTRY_LIMIT - 1, ENTRY_LIMIT);
    let prefix = validate_bytes(&raw_zip::build(&entries));
    assert!(finding(&prefix, "PKG-DUP-ENTRY").is_some(), "{prefix:?}");
    assert_doctype(&prefix, "word/document.xml", Severity::Warning, Evidence::ByConstruction);
}

#[test]
fn fix5_03_reader_selected_suffix_body_cannot_supply_xml_evidence() {
    let doc = Doc::minimal();
    let mut entries = records(&doc);
    fill_directory(&mut entries);
    entries.push(Record::new("word/document.xml", 0, b"<broken"));
    let archive = raw_zip::build(&entries);
    let mut reader = zip::ZipArchive::new(Cursor::new(&archive)).unwrap();
    assert_eq!(reader.len(), ENTRY_LIMIT);
    assert_eq!(reader.by_name("word/document.xml").unwrap().size(), b"<broken".len() as u64);
    let report = validate_bytes(&archive);
    assert!(coverage(&report, "duplicate entry checking stopped early"), "{report:?}");
    assert!(finding(&report, "XML-MALFORMED").is_none(), "{report:?}");
}

#[test]
fn fix5_04_glossary_fallback_requires_complete_inventory() {
    let mut doc = Doc::minimal();
    let glossary = format!(r#"<w:glossaryDocument {NS} xmlns:w14="{W14}"><w:p w14:paraId="0"/></w:glossaryDocument>"#);
    doc.add_with_override("word/f.xml", CT_GLOSSARY, &*glossary);
    doc.add_with_override("word/g.xml", CT_GLOSSARY, format!(r#"<w:glossaryDocument {NS}/>"#));
    let hidden = doc.entries.pop().unwrap();
    doc.set_doc_rels(&format!(r#"<Relationship Id="g" Type="{OFFICE_REL}/glossaryDocument" Target="g.xml"/>"#));
    let complete = validate_bytes(&doc.build());
    assert!(finding(&complete, "REL-DANGLING").is_some(), "{complete:?}");
    assert!(!coverage(&complete, "unknown glossaryDocument selection"), "{complete:?}");
    let mut entries = records(&doc);
    fill_directory(&mut entries);
    entries.push(Record::new(&hidden.0, 0, &hidden.1));
    let partial = validate_bytes(&raw_zip::build(&entries));
    assert!(finding(&partial, "REL-DANGLING").is_none(), "{partial:?}");
    assert_eq!(finding(&partial, "PARAID-VALUE").and_then(|f| f.part.as_deref()), Some("word/f.xml"), "{partial:?}");
    assert!(coverage(&partial, "unknown glossaryDocument selection"), "{partial:?}");
}

#[test]
fn fix5_05_nested_empty_relationship_stem_is_ordinary_part() {
    let mut doc = Doc::minimal();
    doc.remove("word/_rels/document.xml.rels");
    let manifest = std::str::from_utf8(doc.get("[Content_Types].xml"))
        .unwrap()
        .replace(r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#, "");
    doc.set("[Content_Types].xml", manifest);
    let rel = r#"<Relationship Id="dup" Type="urn:vendor" Target="/word/document.xml"/>"#;
    for (name, is_metadata) in [("word/_ReLs/.ReLs", false), ("word/a.rels", false), ("word/_ReLs/document.xml.ReLs", true)] {
        doc.set(name, rels_xml(&rel.repeat(2)));
        let report = validate_bytes(&doc.build());
        assert_eq!(finding(&report, "REL-DUP-ID").is_some(), is_metadata, "{name}: {report:?}");
        assert_eq!(finding(&report, "CT-UNDECLARED").is_none(), is_metadata, "{name}: {report:?}");
        doc.remove(name);
    }
}

#[test]
fn fix5_06_targetless_relationship_keeps_only_id_evidence() {
    let mut doc = Doc::minimal();
    document(&mut doc, "<w:p/>", "", DOCTYPE);
    let edge = |id, target| format!(r#"<Relationship Id="{id}" Type="{OFFICE_REL}/officeDocument"{target}/>"#);
    let good = edge("r1", r#" Target="word/document.xml""#);
    for id in ["r2", "r1"] {
        doc.set("_rels/.rels", rels_xml(&format!("{good}{}", edge(id, ""))));
        let report = validate_bytes(&doc.build());
        assert_eq!(finding(&report, "REL-DUP-ID").is_some(), id == "r1", "{report:?}");
        assert!(!coverage(&report, "distinct official targets compete"), "{report:?}");
        assert!(finding(&report, "REL-DANGLING").is_none(), "{report:?}");
        assert_doctype(&report, "word/document.xml", Severity::Error, Evidence::Observed);
    }
    doc.set("word/other.xml", doc.get("word/document.xml").to_vec());
    doc.set("_rels/.rels", rels_xml(&format!("{good}{}", edge("r2", r#" Target="word/other.xml""#))));
    let competing = validate_bytes(&doc.build());
    assert!(coverage(&competing, "distinct official targets compete"), "{competing:?}");
    assert_doctype(&competing, "word/document.xml", Severity::Warning, Evidence::ByConstruction);
}

#[test]
fn fix5_07_only_opaque_references_can_hide_property_names() {
    let mut doc = Doc::minimal();
    for (decl, value, extra, verdict) in [
        ("", "<![CDATA[Smith & Co]]>", "", Verdict::Pass),
        ("", "Smith &amp; Co", "", Verdict::Pass),
        ("", "Smith &#38; Co", "", Verdict::Pass),
        (r#"<!DOCTYPE Properties [<!ENTITY company "and Co">]>"#, "Smith &company;", "", Verdict::Pass),
        (r#"<!DOCTYPE Properties [<!ENTITY more "<property name='Owner'/>">]>"#, "Smith", "&more;", Verdict::Incomplete),
    ] {
        let xml = format!(
            r#"{decl}<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/custom-properties" xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes"><property name="Owner"><vt:lpwstr>{value}</vt:lpwstr></property>{extra}</Properties>"#
        );
        doc.add_with_override("docProps/custom.xml", CT_CUSTOM_PROPS, xml);
        let report = validate_bytes(&doc.build());
        assert_eq!(report.verdict, verdict, "{value}: {report:?}");
        assert_eq!(coverage(&report, "name collection for PROP-DUP-NAME may be incomplete"), verdict == Verdict::Incomplete, "{report:?}");
    }
}

#[test]
fn fix5_08_hidden_field_begin_only_withholds_subsequent_ends() {
    let begin = r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r>"#;
    let end = r#"<w:r><w:fldChar w:fldCharType="end"/></w:r>"#;
    let wrapper = format!("<q:AlternateContent>{begin}</q:AlternateContent>");
    let unresolved = template_report(&format!("<w:p>{wrapper}{end}</w:p>"), UNRESOLVED_NS, CHAIN);
    assert!(finding(&unresolved, "FLD-UNBALANCED").is_none(), "{unresolved:?}");
    assert_eq!(unresolved.verdict, Verdict::Incomplete, "{unresolved:?}");
    let before = template_report(&format!("<w:p>{end}{wrapper}{end}</w:p>"), UNRESOLVED_NS, CHAIN);
    let unrelated = template_report(&format!("<w:p><q:AlternateContent><w:r/></q:AlternateContent>{end}</w:p>"), UNRESOLVED_NS, CHAIN);
    let visible = template_report(&format!("<w:p>{wrapper}{end}</w:p>"), r#"xmlns:q="urn:foreign""#, CHAIN);
    assert!(finding(&visible, "FLD-UNBALANCED").is_none(), "{visible:?}");
    let clear = template_report(&format!("<w:p>{end}</w:p>"), UNRESOLVED_NS, CHAIN);
    let expected = finding(&clear, "FLD-UNBALANCED").expect("unmatched end");
    for report in [before, unrelated] {
        assert_eq!(finding(&report, "FLD-UNBALANCED").map(|f| &f.message), Some(&expected.message), "{report:?}");
    }
}

#[test]
fn fix5_09_terminal_block_checks_all_namespace_outcomes() {
    for (blocks, fail, withheld) in [
        ("<w:p/><q:tbl/>", false, true),
        ("<w:tbl/><q:tbl/>", true, false),
        ("<w:tbl/><q:p/>", false, true),
        ("<w:p/><q:tbl/><q:p/>", false, true),
        ("<w:tbl/><q:tbl/><w:p/>", false, false),
        ("<w:p/><q:tbl/><w:tbl/>", true, false),
    ] {
        let report = template_report(&format!("<w:tbl><w:tr><w:tc>{blocks}</w:tc></w:tr></w:tbl>"), UNRESOLVED_NS, CHAIN);
        assert_eq!(finding(&report, "STRUCT-END-P").is_some(), fail, "{blocks}: {report:?}");
        assert_eq!(coverage(&report, "STRUCT-END-P could not be decided"), withheld, "{blocks}: {report:?}");
    }
}

#[test]
fn fix5_10_alternate_branches_use_nearest_delivered_binding() {
    let decl = format!(r#"<!DOCTYPE w:document [<!ENTITY compat "{MC}"><!ENTITY link "&compat;">]>"#);
    let ns = format!(r#"xmlns:w14="{W14}""#);
    let para = r#"<w:p w14:paraId="00000012"/>"#;
    for (wrapper, choice, repeat, duplicate, verdict) in [
        ("&compat;", "", false, false, Verdict::Pass),
        ("&compat;", &*format!(r#"xmlns:mc="{MC}""#), false, false, Verdict::Pass),
        (MC, r#"xmlns:mc="&compat;""#, false, false, Verdict::Pass),
        ("&compat;", r#"xmlns:mc="urn:foreign""#, false, true, Verdict::Pass),
        ("&compat;", r#"xmlns:mc="&link;""#, false, false, Verdict::Incomplete),
        ("&link;", "", false, false, Verdict::Incomplete),
        ("&compat;", "", true, true, Verdict::Pass),
    ] {
        let (inside, fallback) = if repeat { (para, "") } else { ("", para) };
        let xml = format!(
            r#"<mc:AlternateContent xmlns:mc="{wrapper}"><mc:Choice {choice} Requires="w14">{para}{inside}</mc:Choice><mc:Fallback>{fallback}</mc:Fallback></mc:AlternateContent>"#
        );
        let report = template_report(&xml, &ns, &decl);
        assert_eq!(finding(&report, "PARAID-DUP").is_some(), duplicate, "{xml}: {report:?}");
        assert_eq!(report.verdict, verdict, "{xml}: {report:?}");
    }
}
