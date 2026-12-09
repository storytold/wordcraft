//! Integration tests for `wordcraft-validate`, one per contractual rule id. Every negative fixture
//! asserts the rule id **and** the part it is reported against (F11), so a test can never pass on
//! the right rule reported against the wrong part.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use crate::common::{
    CT_CHART, CT_COMMENTS, CT_COMMENTS_EXT, CT_COMMENTS_IDS, CT_CUSTOM_PROPS, CT_CUSTOMXML_PROPS, CT_ENDNOTES, CT_FONT_TABLE, CT_FOOTER,
    CT_FOOTNOTES, CT_GLOSSARY, CT_HEADER, CT_MACRO_MAIN, CT_MACRO_TEMPLATE_MAIN, CT_MAIN, CT_NUMBERING, CT_PEOPLE, CT_SETTINGS, CT_STYLES,
    CT_TEMPLATE_MAIN, CT_WEB_SETTINGS, Doc, add_header, claim_entry_method, content_types_xml, corrupt_entry_data, document_xml, ns, rels_xml,
    replace_all, rich_content_types, utf16_le_with_bom,
};
use wordcraft_validate::{Evidence, Finding, Report, Severity, Verdict, validate_bytes, validate_path};

const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const MC_NS: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const W14_NS: &str = "http://schemas.microsoft.com/office/word/2010/wordml";
const W15_NS: &str = "http://schemas.microsoft.com/office/word/2012/wordml";
const W16CID_NS: &str = "http://schemas.microsoft.com/office/word/2016/wordml/cid";
const DS_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/customXml";

/// Every rule id a minimal, fully checkable package runs, in the documented order.
/// `COMMENTEX-LINK` and `DML-COORDINATE` require their respective input markup.
const ALL_CHECKS: &[&str] = &[
    "PKG-NOT-ZIP",
    "PKG-DUP-ENTRY",
    "PKG-CASE-COLLISION",
    "PKG-NO-CONTENT-TYPES",
    "PKG-NO-MAIN",
    "XML-DOCTYPE",
    "CT-UNDECLARED",
    "CT-MAIN-TYPE",
    "CT-DUP-MAIN",
    "CT-DUP-DEFAULT",
    "CT-DUP-OVERRIDE",
    "XML-MALFORMED",
    "XML-UNDECLARED-PREFIX",
    "XML-INVALID-CHAR",
    "STRUCT-END-P",
    "STRUCT-TEXT-CHILD",
    "MATH-PLACEMENT",
    "PROTECTION-PASSWORD",
    "HEADERSOURCE-PRESENT",
    "REL-DUP-ID",
    "REL-DANGLING",
    "REL-TYPED",
    "REL-REF-MISSING",
    "CT-MISMATCH",
    "CONTENTPART-TYPE",
    "COMMENT-RANGE-COUNT",
    "BOOKMARK-COUNT",
    "PERM-COUNT",
    "MOVE-RANGE-COUNT",
    "ID-COMMENT-DUP",
    "ID-COMMENT-REF",
    "ID-DOCPR-DUP",
    "ID-BOOKMARK-DUP",
    "BOOKMARK-UNPAIRED",
    "COMMENT-RANGE-UNPAIRED",
    "PARAID-DUP",
    "PARAID-VALUE",
    "ID-REVISION-DUP",
    "NOTE-DUP",
    "REF-NOTE",
    "REF-HEADER",
    "REF-STYLE",
    "STYLE-DUP-ID",
    "STYLE-DUP-NAME",
    "STYLE-RESERVED-NAME",
    "STYLE-RESERVED-ID",
    "STYLE-COUNT",
    "STYLE-ID-LENGTH",
    "FONT-DUP-NAME",
    "PROP-DUP-NAME",
    "NUM-DANGLING",
    "FLD-UNBALANCED",
    "STRUCT-TC-NO-P",
    "STRUCT-DELTEXT",
    "STRUCT-MOVE-UNPAIRED",
    "CUSTOMXML-SCHEMA",
    "NOTE-PR-LISTING",
    "NOTE-PR-DANGLING",
    "MEDIA-MAGIC",
];

/// Build and validate an in-memory document, returning the validation report.
fn validate(doc: &Doc) -> Report {
    validate_bytes(&doc.build())
}

/// Check whether the report contains any finding for `rule`.
fn has(report: &Report, rule: &str) -> bool {
    report.findings.iter().any(|f| f.rule == rule)
}

/// The F11 negative-fixture helper: assert the rule fired **at `part`** (`None` = package-level).
fn assert_finding<'a>(report: &'a Report, rule: &str, part: Option<&str>) -> &'a Finding {
    report
        .findings
        .iter()
        .find(|f| f.rule == rule && f.part.as_deref() == part)
        .unwrap_or_else(|| panic!("expected rule {rule} at part {part:?}; findings were {:#?}", report.findings))
}

/// Assert that the report passed with no findings of Corrupt or Error severity.
fn assert_clean(report: &Report) {
    let bad: Vec<_> = report.findings.iter().filter(|f| matches!(f.severity, Severity::Corrupt | Severity::Error)).collect();
    assert!(bad.is_empty(), "unexpected Corrupt/Error findings: {bad:?}");
}

#[test]
fn minimal_document_passes_with_every_check_run() {
    let report = validate(&Doc::minimal());
    assert_eq!(report.verdict, Verdict::Pass);
    assert!(report.findings.is_empty(), "{:?}", report.findings);
    assert_eq!(report.checks_run, ALL_CHECKS);
}

#[test]
fn rich_document_passes() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", rich_content_types());
    add_header(&mut d);
    d.set(
        "word/footnotes.xml",
        format!(r#"<?xml version="1.0"?><w:footnotes xmlns:w="{W_NS}"><w:footnote w:id="1"><w:p><w:r><w:t>Note</w:t></w:r></w:p></w:footnote></w:footnotes>"#),
    );
    d.set(
        "word/comments.xml",
        format!(r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}"><w:comment w:id="1" w:author="A"><w:p><w:r><w:t>Hi</w:t></w:r></w:p></w:comment></w:comments>"#),
    );
    d.set(
        "word/styles.xml",
        format!(r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="Normal"><w:name w:val="Normal"/></w:style></w:styles>"#),
    );
    d.set("word/media/pic.png", b"\x89PNG\r\n\x1a\nsome png bytes".to_vec());
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#,
        r#"<Relationship Id="rIdImg" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/>"#,
        r#"<Relationship Id="rIdF" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/>"#,
        r#"<Relationship Id="rIdC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
        r#"<Relationship Id="rIdS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    ));
    d.set_document(concat!(
        r#"<w:p><w:r><w:t>Hello</w:t></w:r></w:p>"#,
        r#"<w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p>"#,
        r#"<w:p><w:r><w:commentReference w:id="1"/></w:r></w:p>"#,
        r#"<w:p><w:bookmarkStart w:id="1" w:name="bm"/><w:bookmarkEnd w:id="1"/></w:p>"#,
        r#"<w:p><w:pPr><w:pStyle w:val="Normal"/></w:pPr><w:r><w:t>Styled</w:t></w:r></w:p>"#,
        r#"<w:p><w:r><wp:docPr id="1" name="pic"/></w:r></w:p>"#,
        r#"<w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr>"#,
    ));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    assert_clean(&report);
    assert!(report.findings.is_empty(), "{:?}", report.findings);
}

#[test]
fn pkg_not_zip() {
    let report = validate_bytes(b"definitely not a zip archive");
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "PKG-NOT-ZIP", None);
    assert_eq!(report.checks_run, vec!["PKG-NOT-ZIP"]);
    assert_eq!(report.findings[0].severity, Severity::Corrupt);
}

#[test]
fn pkg_dup_entry() {
    let mut d = Doc::minimal();
    d.set("word/dA.xml", b"<a/>".to_vec());
    d.set("word/dB.xml", b"<b/>".to_vec());
    let zip = replace_all(&d.build(), b"word/dB.xml", b"word/dA.xml");
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "PKG-DUP-ENTRY", None);
}

/// Two byte-distinct legacy-encoded entry names that map to the same UTF-8 replacement character must not trigger `PKG-DUP-ENTRY`.
#[test]
fn legacy_encoded_distinct_names_do_not_fire_pkg_dup_entry() {
    let mut d = Doc::minimal();
    d.set("word/dA.xml", b"<a/>".to_vec());
    d.set("word/dB.xml", b"<b/>".to_vec());
    let zip = replace_all(&d.build(), b"word/dA.xml", b"word/d\x80.xml");
    let zip = replace_all(&zip, b"word/dB.xml", b"word/d\x81.xml");
    let report = validate_bytes(&zip);
    assert!(
        !report.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"),
        "distinct byte sequences must not be reported as duplicates: {:?}",
        report.findings
    );
}

/// Two identical legacy-encoded entry names must trigger `PKG-DUP-ENTRY`.
#[test]
fn legacy_encoded_duplicate_names_fire_pkg_dup_entry() {
    let mut d = Doc::minimal();
    d.set("word/dA.xml", b"<a/>".to_vec());
    d.set("word/dB.xml", b"<b/>".to_vec());
    let zip = replace_all(&d.build(), b"word/dA.xml", b"word/d\x80.xml");
    let zip = replace_all(&zip, b"word/dB.xml", b"word/d\x80.xml");
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "PKG-DUP-ENTRY", None);
}

/// Part names differing only by ASCII case trigger `PKG-CASE-COLLISION`.
#[test]
fn case_variant_duplicate_document_part() {
    let mut d = Doc::minimal();
    d.set("Word/document.xml", document_xml(r#"<w:p><w:r><w:t>Hello</w:t></w:r></w:p>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "PKG-CASE-COLLISION", None);
}

/// §2 canary: an archive the zip reader accepts but the raw central-directory parser rejects must be
/// INCOMPLETE with the coverage note, not a silent PASS. A prepended stub shifts every stored
/// offset; the zip reader adjusts for it, but the raw EOCD reader reads the central-directory
/// offset literally and so fails to parse. Removing the incomplete marking restores PASS.
#[test]
fn unparseable_central_directory_is_incomplete() {
    let mut bytes = vec![b'X'; 64];
    bytes.extend_from_slice(&Doc::minimal().build());
    let report = validate_bytes(&bytes);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("central directory could not be parsed")),
        "the coverage note must say duplicate checking did not run: {:?}",
        report.coverage_notes
    );
}

#[test]
fn pkg_case_collision() {
    let mut d = Doc::minimal();
    d.set("word/media/Image.png", b"\x89PNG".to_vec());
    d.set("word/media/image.png", b"\x89PNG".to_vec());
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "PKG-CASE-COLLISION", None);
}

#[test]
fn pkg_no_content_types() {
    let mut d = Doc::minimal();
    d.remove("[Content_Types].xml");
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "PKG-NO-CONTENT-TYPES", None);
    assert!(!report.checks_run.contains(&"CT-UNDECLARED"), "content-type checks must not run");
}

#[test]
fn pkg_no_main() {
    let mut d = Doc::minimal();
    d.remove("_rels/.rels");
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "PKG-NO-MAIN", None);
}

#[test]
fn ct_undeclared() {
    let mut d = Doc::minimal();
    d.set("word/extra.bin", b"opaque".to_vec());
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "CT-UNDECLARED", Some("word/extra.bin"));
}

#[test]
fn ct_main_type() {
    let mut d = Doc::minimal();
    let ct = String::from_utf8(content_types_xml(&[], &[])).unwrap().replace(CT_MAIN, "application/xml");
    d.set("[Content_Types].xml", ct);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "CT-MAIN-TYPE", Some("word/document.xml"));
}

/// A minimal package whose main part carries `main_ct` instead of the ordinary document type.
fn main_typed_as(main_ct: &str) -> Report {
    let mut d = Doc::minimal();
    let ct = String::from_utf8(content_types_xml(&[], &[])).unwrap().replace(CT_MAIN, main_ct);
    d.set("[Content_Types].xml", ct);
    validate(&d)
}

/// A template (`.dotx`) is a valid package: its main part's template content type is one of the
/// main-document types, so CT-MAIN-TYPE must not fire.
#[test]
fn ct_main_type_accepts_template() {
    let report = main_typed_as(CT_TEMPLATE_MAIN);
    assert!(!has(&report, "CT-MAIN-TYPE"), "{:?}", report.findings);
    assert_eq!(report.verdict, Verdict::Pass);
    assert_clean(&report);
}

/// A macro-enabled document (`.docm`) is a valid package.
#[test]
fn ct_main_type_accepts_macro_enabled_document() {
    let report = main_typed_as(CT_MACRO_MAIN);
    assert!(!has(&report, "CT-MAIN-TYPE"), "{:?}", report.findings);
    assert_eq!(report.verdict, Verdict::Pass);
    assert_clean(&report);
}

/// A macro-enabled template (`.dotm`) is a valid package.
#[test]
fn ct_main_type_accepts_macro_enabled_template() {
    let report = main_typed_as(CT_MACRO_TEMPLATE_MAIN);
    assert!(!has(&report, "CT-MAIN-TYPE"), "{:?}", report.findings);
    assert_eq!(report.verdict, Verdict::Pass);
    assert_clean(&report);
}

/// A content type that only looks like a main type still fails: here the `.docm` file's MIME
/// type, which is not a part content type.
#[test]
fn ct_main_type_rejects_bogus_main_type() {
    let report = main_typed_as("application/vnd.ms-word.document.macroEnabled.12");
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "CT-MAIN-TYPE", Some("word/document.xml"));
}

#[test]
fn ct_dup_default() {
    let mut d = Doc::minimal();
    let ct = String::from_utf8(content_types_xml(&[("png", "image/png")], &[]))
        .unwrap()
        .replace("</Types>", r#"<Default Extension="png" ContentType="image/png"/></Types>"#);
    d.set("[Content_Types].xml", ct);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "CT-DUP-DEFAULT", Some("[Content_Types].xml"));
    assert_eq!(f.severity, Severity::Error);
    assert_eq!(f.evidence, wordcraft_validate::Evidence::ByConstruction);
}

#[test]
fn ct_dup_override() {
    let mut d = Doc::minimal();
    let extra = format!(r#"<Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/>"#);
    let ct = String::from_utf8(content_types_xml(&[], &[])).unwrap().replace("</Types>", &format!("{extra}</Types>"));
    d.set("[Content_Types].xml", ct);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "CT-DUP-OVERRIDE", Some("[Content_Types].xml"));
}

#[test]
fn xml_malformed_in_main_is_corrupt() {
    let mut d = Doc::minimal();
    d.set_document_raw(&format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><w:body></w:document>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Corrupt);
}

fn with_doctype(xml: Vec<u8>, declaration: &str) -> String {
    String::from_utf8(xml).unwrap().replacen("?>", &format!("?>\n{declaration}\n"), 1)
}

#[test]
fn xml_doctype_main_part_distinguishes_measured_forms() {
    let internal = r#"<!DOCTYPE w:document [<!ENTITY greeting "hello">]>"#;
    let mut doc = Doc::minimal();
    for (declaration, text, verdict, severity, evidence) in [
        (internal, "&greeting;", Verdict::Fail, Severity::Error, Evidence::Observed),
        (internal, "hello", Verdict::Fail, Severity::Error, Evidence::Observed),
        (r#"<!DOCTYPE w:document [<!ATTLIST w:document probe CDATA #IMPLIED>]>"#, "hello", Verdict::Fail, Severity::Error, Evidence::Observed),
        (r#"<!DOCTYPE w:document SYSTEM 'wordcraft-test.dtd'>"#, "hello", Verdict::Fail, Severity::Error, Evidence::Observed),
        ("<!DOCTYPE\tw:document>", "hello", Verdict::Pass, Severity::Warning, Evidence::ByConstruction),
    ] {
        let body = format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>");
        doc.set("word/document.xml", with_doctype(document_xml(&body), declaration));
        let report = validate(&doc);
        assert_eq!(report.verdict, verdict, "{report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/document.xml"));
        assert_eq!((finding.severity, finding.evidence), (severity, evidence));
    }
}

#[test]
fn xml_doctype_relationships_and_other_xml_parts_distinguish_evidence() {
    let mut doc = Doc::minimal();
    let rel =
        r#"<Relationship Id="rLink" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="other.docx"/>"#;
    let part = "word/_rels/document.xml.rels";
    let unprobed_part = "customXml/data.dat";
    doc.add_with_override(unprobed_part, "application/xml", "<!DOCTYPE data><data/>");
    let report = validate(&doc);
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    let finding = assert_finding(&report, "XML-DOCTYPE", Some(unprobed_part));
    assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));

    for (declaration, severity, evidence) in [
        (r#"<!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]>"#, Severity::Warning, Evidence::ByConstruction),
        (r#"<!DOCTYPE Relationships [<!ENTITY greeting "hello">]>"#, Severity::Error, Evidence::Observed),
    ] {
        doc.set(part, with_doctype(rels_xml(rel), declaration));
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
        assert_eq!((finding.severity, finding.evidence), (severity, evidence));
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(unprobed_part));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
    }
}

#[test]
fn xml_doctype_main_evidence_requires_the_selected_ordinary_document() {
    let document = r#"<!DOCTYPE w:document [<!ENTITY greeting "hello">]>"#;
    let relationships = r#"<!DOCTYPE Relationships [<!ENTITY greeting "hello">]>"#;
    for (part, rels, content_type) in [
        ("word/document.xml", "word/_rels/document.xml.rels", CT_TEMPLATE_MAIN),
        ("word/document.xml", "word/_rels/document.xml.rels", CT_MACRO_MAIN),
        ("word/document.xml", "word/_rels/document.xml.rels", CT_MACRO_TEMPLATE_MAIN),
        ("word/secondary.xml", "word/_rels/secondary.xml.rels", CT_MAIN),
    ] {
        let mut doc = Doc::minimal();
        if part == "word/document.xml" {
            let types = String::from_utf8(content_types_xml(&[], &[])).unwrap().replace(CT_MAIN, content_type);
            doc.set("[Content_Types].xml", types);
            doc.set(part, with_doctype(document_xml(""), document));
        } else {
            doc.add_with_override(part, content_type, with_doctype(document_xml(""), document));
        }
        doc.set(rels, with_doctype(rels_xml(""), relationships));
        let report = validate(&doc);
        for name in [part, rels] {
            let finding = assert_finding(&report, "XML-DOCTYPE", Some(name));
            assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction), "{content_type}: {name}");
        }
    }
}

#[test]
fn xml_doctype_package_relationships_evidence_uses_the_relationships_role() {
    let part = "_rels/.rels";
    let original = Doc::minimal().get(part).to_vec();
    for (declaration, severity, evidence) in [
        (r#"<!DOCTYPE Relationships [<!ENTITY greeting "hello">]>"#, Severity::Error, Evidence::Observed),
        (r#"<!DOCTYPE Relationships [<!ATTLIST Relationship probe CDATA #IMPLIED>]>"#, Severity::Error, Evidence::Observed),
        ("<!DOCTYPE Relationships SYSTEM 'wordcraft-test.dtd'>", Severity::Error, Evidence::Observed),
        ("<!DOCTYPE Relationships>", Severity::Warning, Evidence::ByConstruction),
    ] {
        let mut doc = Doc::minimal();
        doc.add_with_override(part, CT_STYLES, with_doctype(original.clone(), declaration));
        let report = validate(&doc);
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
        assert_eq!((finding.severity, finding.evidence), (severity, evidence));
    }
}

#[test]
fn xml_doctype_in_footnotes_relationships_warns() {
    // Original synthetic packages assembled from this module's OPC markup.
    let mut doc = Doc::minimal();
    let part = "word/notes/_rels/references.xml.rels";
    doc.set_doc_rels(
        r#"<Relationship Id="rNote" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="notes/references.xml"/>"#,
    );
    doc.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[("/word/notes/references.xml", CT_FOOTNOTES)]));
    doc.set("word/notes/references.xml", format!(r#"<w:footnotes xmlns:w="{W_NS}"/>"#));
    doc.set("word/media/note.png", b"\x89PNG\r\n\x1a\n".to_vec());
    let rel =
        r#"<Relationship Id="rImage" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/note.png"/>"#;
    for (declaration, verdict) in [
        (r#"<!DOCTYPE Relationships [<!ENTITY greeting "hello">]>"#, Verdict::Pass),
        (r#"<!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]>"#, Verdict::Incomplete),
    ] {
        doc.set(part, with_doctype(rels_xml(rel), declaration));
        let report = validate(&doc);
        assert_eq!(report.verdict, verdict, "{report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
        assert_eq!(report.findings.len(), 1, "{report:?}");
    }
}

#[test]
fn xml_doctype_internal_entity_in_diagram_definitions_warns() {
    let ns = "http://schemas.openxmlformats.org/drawingml/2006/diagram";
    for (part, root, kind) in [
        ("word/diagrams/layout1.xml", "layoutDef", "diagramLayout"),
        ("word/diagrams/colors1.xml", "colorsDef", "diagramColors"),
        ("word/diagrams/quickStyle1.xml", "styleDef", "diagramStyle"),
    ] {
        let mut doc = Doc::minimal();
        doc.add_with_override(
            part,
            &format!("application/vnd.openxmlformats-officedocument.{kind}+xml"),
            format!(r#"<!DOCTYPE dgm:{root} [<!ENTITY greeting "hello">]><dgm:{root} xmlns:dgm="{ns}"/>"#),
        );
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
        assert_eq!(report.findings.len(), 1, "{report:?}");
    }
}

#[test]
fn xml_doctype_in_settings_grades_the_same_whatever_the_content_type_casing() {
    // #7736 K3/K4: Windows Word refuses both packages; the grade must not depend on the Override's casing.
    let exact = "application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml";
    let varied = "application/vnd.openxmlformats-officedocument.Wordprocessingml.Settings+XML";
    let grade = |content_type: &str| {
        let mut doc = Doc::minimal();
        doc.set_doc_rels(
            r#"<Relationship Id="rSet" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>"#,
        );
        doc.add_with_override(
            "word/settings.xml",
            content_type,
            r#"<!DOCTYPE w:settings [<!ENTITY greeting "hello">]><w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"/>"#,
        );
        let report = validate(&doc);
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/settings.xml"));
        (finding.severity, finding.evidence)
    };
    assert_eq!(grade(exact), (Severity::Error, Evidence::Observed));
    assert_eq!(grade(varied), grade(exact));
}

#[test]
fn xml_doctype_attlist_in_diagram_layout_warns() {
    let mut doc = Doc::minimal();
    let part = "word/diagrams/layout1.xml";
    doc.add_with_override(
        part,
        "application/vnd.openxmlformats-officedocument.diagramLayout+xml",
        r#"<!DOCTYPE dgm:layoutDef [<!ATTLIST dgm:layoutDef name CDATA "sample">]><dgm:layoutDef xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram"/>"#,
    );
    let report = validate(&doc);
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
    assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
    assert_eq!(report.findings.len(), 1, "{report:?}");
}

#[test]
fn xml_doctype_external_identifier_in_diagram_layout_warns() {
    let mut doc = Doc::minimal();
    let part = "word/diagrams/layout1.xml";
    doc.add_with_override(
        part,
        "application/vnd.openxmlformats-officedocument.drawingml.diagramLayout+xml",
        r#"<!DOCTYPE dgm:layoutDef SYSTEM "test.dtd"><dgm:layoutDef xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram"/>"#,
    );
    let report = validate(&doc);
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
    assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
    assert_eq!(serde_json::to_value(finding).unwrap()["evidence"], "ByConstruction");
}

#[test]
fn xml_doctype_external_identifier_in_xhtml_altchunk_warns() {
    let mut doc = Doc::minimal();
    let part = "chunk.xhtml";
    let rel_ns = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    doc.set("word/document.xml", document_xml(&format!(r#"<w:altChunk xmlns:r="{rel_ns}" r:id="rChunk"/><w:p/>"#)));
    doc.set_doc_rels(&format!(r#"<Relationship Id="rChunk" Type="{rel_ns}/aFChunk" Target="../{part}"/>"#));
    doc.add_with_override(part, "application/xhtml+xml", r#"<!DOCTYPE html PUBLIC "-//Example//DTD Test//EN" "test.dtd"><html><body/></html>"#);
    let report = validate(&doc);
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
    assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
    assert_eq!(report.findings.len(), 1, "{report:?}");
}

#[test]
fn xml_doctype_batch1_part_roles_grade_error_observed_in_attlist_and_external() {
    const CT_CORE_PROPS: &str = "application/vnd.openxmlformats-package.core-properties+xml";
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let cases = [
        ("word/header1.xml", CT_HEADER, "w:hdr", format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#)),
        ("word/footer1.xml", CT_FOOTER, "w:ftr", format!(r#"<w:ftr xmlns:w="{W_NS}"><w:p/></w:ftr>"#)),
        ("word/footnotes.xml", CT_FOOTNOTES, "w:footnotes", format!(r#"<w:footnotes xmlns:w="{W_NS}"/>"#)),
        ("word/endnotes.xml", CT_ENDNOTES, "w:endnotes", format!(r#"<w:endnotes xmlns:w="{W_NS}"/>"#)),
        ("word/comments.xml", CT_COMMENTS, "w:comments", format!(r#"<w:comments xmlns:w="{W_NS}"/>"#)),
        ("word/glossary/document.xml", CT_GLOSSARY, "w:glossaryDocument", format!(r#"<w:glossaryDocument xmlns:w="{W_NS}"/>"#)),
        (
            "word/charts/chart1.xml",
            CT_CHART,
            "c:chartSpace",
            r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"/>"#.into(),
        ),
        (
            "docProps/core.xml",
            CT_CORE_PROPS,
            "cp:coreProperties",
            r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"/>"#.into(),
        ),
    ];
    for (part, content_type, root, xml) in cases {
        for (declaration, verdict, severity, evidence) in [
            (format!(r#"<!DOCTYPE {root} [<!ATTLIST {root} probe CDATA #IMPLIED>]>"#), Verdict::Fail, Severity::Error, Evidence::Observed),
            (format!(r#"<!DOCTYPE {root} SYSTEM "wordcraft-test.dtd">"#), Verdict::Fail, Severity::Error, Evidence::Observed),
            (format!("<!DOCTYPE {root}>"), Verdict::Pass, Severity::Warning, Evidence::ByConstruction),
        ] {
            let mut doc = Doc::minimal();
            doc.add_with_override(part, content_type, format!("{declaration}{xml}"));
            let report = validate(&doc);
            assert_eq!(report.verdict, verdict, "{part} ({declaration}): {report:?}");
            let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
            assert_eq!((finding.severity, finding.evidence), (severity, evidence), "{part} ({declaration})");
        }
    }

    // Custom XML item part is identified via a customXml relationship target.
    for (declaration, verdict, severity, evidence) in [
        (r#"<!DOCTYPE item [<!ATTLIST item probe CDATA #IMPLIED>]>"#, Verdict::Fail, Severity::Error, Evidence::Observed),
        (r#"<!DOCTYPE item SYSTEM "wordcraft-test.dtd">"#, Verdict::Fail, Severity::Error, Evidence::Observed),
        ("<!DOCTYPE item>", Verdict::Pass, Severity::Warning, Evidence::ByConstruction),
    ] {
        let mut doc = Doc::minimal();
        doc.set_doc_rels(&format!(r#"<Relationship Id="rCx" Type="{REL_NS}/customXml" Target="../customXml/item1.xml"/>"#));
        doc.add_with_override("customXml/item1.xml", "application/xml", format!("{declaration}<item/>"));
        let report = validate(&doc);
        assert_eq!(report.verdict, verdict, "customXml/item1.xml ({declaration}): {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("customXml/item1.xml"));
        assert_eq!((finding.severity, finding.evidence), (severity, evidence), "customXml/item1.xml ({declaration})");
    }
}

#[test]
fn xml_doctype_batch2a_part_roles_grade_error_observed_in_attlist_and_external() {
    let cases = [
        ("word/commentsExtended.xml", CT_COMMENTS_EXT, "w15:commentsEx", format!(r#"<w15:commentsEx xmlns:w15="{W15_NS}"/>"#)),
        ("word/commentsIds.xml", CT_COMMENTS_IDS, "w16cid:commentsIds", format!(r#"<w16cid:commentsIds xmlns:w16cid="{W16CID_NS}"/>"#)),
        ("word/people.xml", CT_PEOPLE, "w15:people", format!(r#"<w15:people xmlns:w15="{W15_NS}"/>"#)),
        (
            "docMetadata/LabelInfo.xml",
            "application/vnd.ms-office.classificationlabels+xml",
            "clbl:labelList",
            r#"<clbl:labelList xmlns:clbl="http://schemas.microsoft.com/office/2020/mipLabelMetadata"/>"#.into(),
        ),
        (
            "word/webextensions/webextension1.xml",
            "application/vnd.ms-office.webextension+xml",
            "we:webextension",
            r#"<we:webextension xmlns:we="http://schemas.microsoft.com/office/webextensions/webextension/2010/11"/>"#.into(),
        ),
    ];
    for (part, content_type, root, xml) in cases {
        for (declaration, verdict, severity, evidence) in [
            (format!(r#"<!DOCTYPE {root} [<!ATTLIST {root} probe CDATA #IMPLIED>]>"#), Verdict::Fail, Severity::Error, Evidence::Observed),
            (format!(r#"<!DOCTYPE {root} SYSTEM "wordcraft-test.dtd">"#), Verdict::Fail, Severity::Error, Evidence::Observed),
            (format!("<!DOCTYPE {root}>"), Verdict::Pass, Severity::Warning, Evidence::ByConstruction),
        ] {
            let mut doc = Doc::minimal();
            doc.add_with_override(part, content_type, format!("{declaration}{xml}"));
            let report = validate(&doc);
            assert_eq!(report.verdict, verdict, "{part} ({declaration}): {report:?}");
            let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
            assert_eq!((finding.severity, finding.evidence), (severity, evidence), "{part} ({declaration})");
        }
    }
}

#[test]
fn xml_doctype_batch2b_diagram_data_grades_error_observed_while_definitions_warn() {
    let ns = "http://schemas.openxmlformats.org/drawingml/2006/diagram";
    let data_part = "word/diagrams/data1.xml";
    let data_ct = "application/vnd.openxmlformats-officedocument.drawingml.diagramData+xml";
    for (declaration, verdict, severity, evidence) in [
        (r#"<!DOCTYPE dgm:dataModel [<!ATTLIST dgm:dataModel probe CDATA #IMPLIED>]>"#, Verdict::Fail, Severity::Error, Evidence::Observed),
        (r#"<!DOCTYPE dgm:dataModel SYSTEM "wordcraft-test.dtd">"#, Verdict::Fail, Severity::Error, Evidence::Observed),
        ("<!DOCTYPE dgm:dataModel>", Verdict::Pass, Severity::Warning, Evidence::ByConstruction),
    ] {
        let mut doc = Doc::minimal();
        doc.add_with_override(data_part, data_ct, format!(r#"{declaration}<dgm:dataModel xmlns:dgm="{ns}"/>"#));
        let report = validate(&doc);
        assert_eq!(report.verdict, verdict, "{data_part} ({declaration}): {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(data_part));
        assert_eq!((finding.severity, finding.evidence), (severity, evidence), "{data_part} ({declaration})");
    }

    // Batch 2b measured external SYSTEM form tolerated on Windows and web for all three diagram definitions (external PUBLIC is unmeasured and remains Warning/ByConstruction).
    for (part, root, kind) in [
        ("word/diagrams/layout1.xml", "layoutDef", "diagramLayout"),
        ("word/diagrams/colors1.xml", "colorsDef", "diagramColors"),
        ("word/diagrams/quickStyle1.xml", "styleDef", "diagramStyle"),
    ] {
        let mut doc = Doc::minimal();
        doc.add_with_override(
            part,
            &format!("application/vnd.openxmlformats-officedocument.drawingml.{kind}+xml"),
            format!(r#"<!DOCTYPE dgm:{root} SYSTEM "wordcraft-test.dtd"><dgm:{root} xmlns:dgm="{ns}"/>"#),
        );
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Pass, "{part}: {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction), "{part}");
    }
}

#[test]
fn xml_doctype_batch2a_story_owner_rels_grade_error_observed_in_attlist_and_external() {
    let cases = [
        ("word/header1.xml", "word/_rels/header1.xml.rels", CT_HEADER, format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#)),
        ("word/footer1.xml", "word/_rels/footer1.xml.rels", CT_FOOTER, format!(r#"<w:ftr xmlns:w="{W_NS}"><w:p/></w:ftr>"#)),
        ("word/endnotes.xml", "word/_rels/endnotes.xml.rels", CT_ENDNOTES, format!(r#"<w:endnotes xmlns:w="{W_NS}"/>"#)),
        ("word/comments.xml", "word/_rels/comments.xml.rels", CT_COMMENTS, format!(r#"<w:comments xmlns:w="{W_NS}"/>"#)),
    ];
    for (owner, rels_part, owner_ct, owner_xml) in cases {
        for (declaration, verdict, severity, evidence) in [
            (r#"<!DOCTYPE Relationships [<!ATTLIST Relationship probe CDATA #IMPLIED>]>"#, Verdict::Fail, Severity::Error, Evidence::Observed),
            (r#"<!DOCTYPE Relationships SYSTEM "wordcraft-test.dtd">"#, Verdict::Fail, Severity::Error, Evidence::Observed),
            ("<!DOCTYPE Relationships>", Verdict::Pass, Severity::Warning, Evidence::ByConstruction),
        ] {
            let mut doc = Doc::minimal();
            doc.add_with_override(owner, owner_ct, owner_xml.clone());
            doc.set(rels_part, with_doctype(rels_xml(""), declaration));
            let report = validate(&doc);
            assert_eq!(report.verdict, verdict, "{rels_part} ({declaration}): {report:?}");
            let finding = assert_finding(&report, "XML-DOCTYPE", Some(rels_part));
            assert_eq!((finding.severity, finding.evidence), (severity, evidence), "{rels_part} ({declaration})");
        }
    }
}

#[test]
fn xml_doctype_batch2a_external_rels_grade_error_observed_and_unmoved_cells_hold() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let external = r#"<!DOCTYPE Relationships SYSTEM "wordcraft-test.dtd">"#;
    let attlist = r#"<!DOCTYPE Relationships [<!ATTLIST Relationship probe CDATA #IMPLIED>]>"#;

    // Package rels (_rels/.rels): external moves to Error/Observed.
    {
        let mut doc = Doc::minimal();
        let original = doc.get("_rels/.rels").to_vec();
        doc.set("_rels/.rels", with_doctype(original, external));
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("_rels/.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::Observed));
    }

    // Main-document rels: external moves to Error/Observed; ATTLIST remains Warning/ByConstruction.
    for (declaration, verdict, severity, evidence) in
        [(external, Verdict::Fail, Severity::Error, Evidence::Observed), (attlist, Verdict::Incomplete, Severity::Warning, Evidence::ByConstruction)]
    {
        let mut doc = Doc::minimal();
        doc.set("word/_rels/document.xml.rels", with_doctype(rels_xml(""), declaration));
        let report = validate(&doc);
        assert_eq!(report.verdict, verdict, "word/_rels/document.xml.rels ({declaration}): {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/_rels/document.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (severity, evidence));
    }

    // Custom XML item rels: external moves to Error/Observed.
    {
        let mut doc = Doc::minimal();
        doc.set_doc_rels(&format!(r#"<Relationship Id="rCx" Type="{REL_NS}/customXml" Target="../customXml/item1.xml"/>"#));
        doc.add_with_override("customXml/item1.xml", "application/xml", "<item/>");
        doc.set("customXml/_rels/item1.xml.rels", with_doctype(rels_xml(""), external));
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("customXml/_rels/item1.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::Observed));
    }

    // Chart-owner rels: external moves to Error/Observed; ATTLIST remains Error/Observed (already measured in 2026-11-22–23).
    for declaration in [external, attlist] {
        let mut doc = Doc::minimal();
        doc.add_with_override(
            "word/charts/chart1.xml",
            CT_CHART,
            r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"/>"#,
        );
        doc.set("word/charts/_rels/chart1.xml.rels", with_doctype(rels_xml(""), declaration));
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "chart rels ({declaration}): {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/charts/_rels/chart1.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::Observed));
    }

    // Footnotes-owner rels: external moves to Error/Observed; ATTLIST stays Warning/ByConstruction (measured tolerated).
    for (declaration, verdict, severity, evidence) in
        [(external, Verdict::Fail, Severity::Error, Evidence::Observed), (attlist, Verdict::Incomplete, Severity::Warning, Evidence::ByConstruction)]
    {
        let mut doc = Doc::minimal();
        doc.set_doc_rels(&format!(r#"<Relationship Id="rFn" Type="{REL_NS}/footnotes" Target="footnotes.xml"/>"#));
        doc.add_with_override("word/footnotes.xml", CT_FOOTNOTES, format!(r#"<w:footnotes xmlns:w="{W_NS}"/>"#));
        doc.set("word/_rels/footnotes.xml.rels", with_doctype(rels_xml(""), declaration));
        let report = validate(&doc);
        assert_eq!(report.verdict, verdict, "footnotes rels ({declaration}): {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/_rels/footnotes.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (severity, evidence));
    }
}

#[test]
fn xml_doctype_ownerless_rels_grade_warning_by_construction() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let attlist = r#"<!DOCTYPE Relationships [<!ATTLIST Relationship probe CDATA #IMPLIED>]>"#;
    let external = r#"<!DOCTYPE Relationships SYSTEM "wordcraft-test.dtd">"#;

    // Orphan header Override without a `word/header1.xml` entry must not supply observed owner evidence.
    for declaration in [attlist, external] {
        let mut doc = Doc::minimal();
        doc.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
        doc.set("word/_rels/header1.xml.rels", with_doctype(rels_xml(""), declaration));
        let report = validate(&doc);
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/_rels/header1.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction), "{declaration}");
    }

    // Orphan chart Override without a `word/charts/chart1.xml` entry must not supply observed owner evidence.
    {
        let mut doc = Doc::minimal();
        doc.set("[Content_Types].xml", content_types_xml(&[], &[("/word/charts/chart1.xml", CT_CHART)]));
        doc.set("word/charts/_rels/chart1.xml.rels", with_doctype(rels_xml(""), external));
        let report = validate(&doc);
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/charts/_rels/chart1.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
    }

    // Dangling customXml relationship target without a `customXml/item1.xml` entry must not supply observed owner evidence.
    {
        let mut doc = Doc::minimal();
        doc.set_doc_rels(&format!(r#"<Relationship Id="rCx" Type="{REL_NS}/customXml" Target="../customXml/item1.xml"/>"#));
        doc.set("customXml/_rels/item1.xml.rels", with_doctype(rels_xml(""), external));
        let report = validate(&doc);
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("customXml/_rels/item1.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
    }
}

#[test]
fn xml_doctype_ambiguous_rels_owner_grades_warning_by_construction() {
    let attlist = r#"<!DOCTYPE Relationships [<!ATTLIST Relationship probe CDATA #IMPLIED>]>"#;
    let external = r#"<!DOCTYPE Relationships SYSTEM "wordcraft-test.dtd">"#;
    let header_xml = format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#);

    // Case-colliding header owner entries are not uniquely resolved.
    for declaration in [attlist, external] {
        let mut doc = Doc::minimal();
        doc.add_with_override("word/header1.xml", CT_HEADER, header_xml.clone());
        doc.set("word/Header1.xml", header_xml.clone());
        doc.set("word/_rels/header1.xml.rels", with_doctype(rels_xml(""), declaration));
        let report = validate(&doc);
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/_rels/header1.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction), "case collision: {declaration}");
    }

    // Duplicate ZIP archive records for the header owner collapse its identity and are not uniquely resolved.
    for declaration in [attlist, external] {
        let mut doc = Doc::minimal();
        doc.add_with_override("word/header1.xml", CT_HEADER, header_xml.clone());
        doc.set("word/header2.xml", header_xml.clone());
        doc.set("word/_rels/header1.xml.rels", with_doctype(rels_xml(""), declaration));
        let zip = replace_all(&doc.build(), b"word/header2.xml", b"word/header1.xml");
        let report = validate_bytes(&zip);
        assert_finding(&report, "PKG-DUP-ENTRY", None);
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/_rels/header1.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction), "duplicate entry: {declaration}");
    }
}

#[test]
fn xml_doctype_incomplete_identity_rels_owner_grades_warning_by_construction() {
    let attlist = r#"<!DOCTYPE Relationships [<!ATTLIST Relationship probe CDATA #IMPLIED>]>"#;
    let header_xml = format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#);

    // An unexplained directory-record residual (triggered here by `word/pad.xml` alongside
    // `/word/pad.xml`) leaves package entry-identity discovery incomplete (`identity_incomplete`),
    // so a single visible header entry must not supply Error/Observed owner evidence.
    let mut doc = Doc::minimal();
    doc.add_with_override("word/header1.xml", CT_HEADER, header_xml.clone());
    doc.set("word/_rels/header1.xml.rels", with_doctype(rels_xml(""), attlist));
    doc.set("word/pad.xml", "<pad/>");
    doc.set("xword/pad.xml", "<pad/>");
    let incomplete_zip = replace_all(&doc.build(), b"xword/pad.xml", b"/word/pad.xml");
    let report = validate_bytes(&incomplete_zip);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("unaccounted records were not examined")),
        "expected unexplained directory residual note: {:?}",
        report.coverage_notes
    );
    let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/_rels/header1.xml.rels"));
    assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));

    // Control: the same shape without the unexplained residual has complete discovery and grades Error/Observed.
    let report = validate(&doc);
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/_rels/header1.xml.rels"));
    assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::Observed));
}

#[test]
fn xml_doctype_classificationlabels_external_public_warns_while_system_errors() {
    let part = "docMetadata/LabelInfo.xml";
    let content_type = "application/vnd.ms-office.classificationlabels+xml";
    let xml = r#"<clbl:labelList xmlns:clbl="http://schemas.microsoft.com/office/2020/mipLabelMetadata"/>"#;

    // Batch 3 (#7735, 2026-11-28): PUBLIC is tolerated on both Windows and web.
    {
        let mut doc = Doc::minimal();
        doc.add_with_override(
            part,
            content_type,
            format!(r#"<!DOCTYPE clbl:labelList PUBLIC "-//WordCraft//DTD Test//EN" "wordcraft-test.dtd">{xml}"#),
        );
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Pass, "{part} PUBLIC: {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
    }

    // Batch 2a (#7735, 2026-11-28): SYSTEM is refused on Word for the web.
    {
        let mut doc = Doc::minimal();
        doc.add_with_override(part, content_type, format!(r#"<!DOCTYPE clbl:labelList SYSTEM "wordcraft-test.dtd">{xml}"#));
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "{part} SYSTEM: {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
        assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::Observed));
    }
}

#[test]
fn xml_doctype_webextension_external_public_warns_while_system_errors() {
    let part = "word/webextensions/webextension1.xml";
    let content_type = "application/vnd.ms-office.webextension+xml";
    let xml = r#"<we:webextension xmlns:we="http://schemas.microsoft.com/office/webextensions/webextension/2010/11"/>"#;

    // Batch 3 (#7735, 2026-11-28): PUBLIC is tolerated on both Windows and web.
    {
        let mut doc = Doc::minimal();
        doc.add_with_override(
            part,
            content_type,
            format!(r#"<!DOCTYPE we:webextension PUBLIC "-//WordCraft//DTD Test//EN" "wordcraft-test.dtd">{xml}"#),
        );
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Pass, "{part} PUBLIC: {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
    }

    // Batch 2a (#7735, 2026-11-28): SYSTEM is refused on Word for the web.
    {
        let mut doc = Doc::minimal();
        doc.add_with_override(part, content_type, format!(r#"<!DOCTYPE we:webextension SYSTEM "wordcraft-test.dtd">{xml}"#));
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "{part} SYSTEM: {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
        assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::Observed));
    }
}

#[test]
fn xml_doctype_other_promoted_external_public_cells_grade_error_observed() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let rels_public = r#"<!DOCTYPE Relationships PUBLIC "-//WordCraft//DTD Test//EN" "wordcraft-test.dtd">"#;

    // Other promoted part roles retain Error/Observed under PUBLIC syntax (batch 3).
    for (part, content_type, root, xml) in [
        ("word/header1.xml", CT_HEADER, "w:hdr", format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#)),
        ("word/commentsExtended.xml", CT_COMMENTS_EXT, "w15:commentsEx", format!(r#"<w15:commentsEx xmlns:w15="{W15_NS}"/>"#)),
        (
            "word/diagrams/data1.xml",
            "application/vnd.openxmlformats-officedocument.drawingml.diagramData+xml",
            "dgm:dataModel",
            r#"<dgm:dataModel xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram"/>"#.into(),
        ),
    ] {
        let mut doc = Doc::minimal();
        doc.add_with_override(part, content_type, format!(r#"<!DOCTYPE {root} PUBLIC "-//WordCraft//DTD Test//EN" "wordcraft-test.dtd">{xml}"#));
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "{part} PUBLIC: {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
        assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::Observed), "{part} PUBLIC");
    }

    // Promoted relationships External PUBLIC cases retain Error/Observed (batch 3).
    {
        let mut doc = Doc::minimal();
        let original = doc.get("_rels/.rels").to_vec();
        doc.set("_rels/.rels", with_doctype(original, rels_public));
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "_rels/.rels PUBLIC: {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("_rels/.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::Observed));
    }
    {
        let mut doc = Doc::minimal();
        doc.add_with_override("word/header1.xml", CT_HEADER, format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#));
        doc.set("word/_rels/header1.xml.rels", with_doctype(rels_xml(""), rels_public));
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "header rels PUBLIC: {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/_rels/header1.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::Observed));
    }
    {
        let mut doc = Doc::minimal();
        doc.set_doc_rels(&format!(r#"<Relationship Id="rFn" Type="{REL_NS}/footnotes" Target="footnotes.xml"/>"#));
        doc.add_with_override("word/footnotes.xml", CT_FOOTNOTES, format!(r#"<w:footnotes xmlns:w="{W_NS}"/>"#));
        doc.set("word/_rels/footnotes.xml.rels", with_doctype(rels_xml(""), rels_public));
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "footnotes rels PUBLIC: {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/_rels/footnotes.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::Observed));
    }
}

#[test]
fn xml_doctype_evidence_survives_a_document_profile_gate_or_encoding_error() {
    let mut doc = Doc::minimal();
    let strict = document_xml("<w:p/>");
    let strict = with_doctype(strict, "<!DOCTYPE w:document>").replace(W_NS, "http://purl.oclc.org/ooxml/wordprocessingml/main");
    doc.set("word/document.xml", strict);
    let report = validate(&doc);
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert_finding(&report, "XML-DOCTYPE", Some("word/document.xml"));
    assert!(report.coverage_notes.iter().any(|note| note.contains("Strict OOXML")), "{report:?}");

    let xml = "<!DOCTYPE w:document><w:document>";
    let utf8 = [xml.as_bytes(), &[0xff]].concat();
    let utf16_le = [vec![0xff, 0xfe], xml.encode_utf16().flat_map(u16::to_le_bytes).collect(), vec![0xff]].concat();
    let utf16_be = [vec![0xfe, 0xff], xml.encode_utf16().flat_map(u16::to_be_bytes).collect(), vec![0xd8, 0x00]].concat();
    for bytes in [utf8, utf16_le, utf16_be] {
        doc.set("word/document.xml", bytes);
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/document.xml"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
        assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
    }
}

#[test]
fn xml_doctype_requires_readable_declaration_evidence() {
    let mut doc = Doc::minimal();
    let xml = document_xml("<w:p><w:r><w:t><![CDATA[<!DOCTYPE w:document>]]></w:t></w:r></w:p>");
    let lookalikes = "<!-- <!DOCTYPE w:document> --><?test <!DOCTYPE w:document>?>";
    doc.set("word/document.xml", with_doctype(xml, lookalikes));
    let report = validate(&doc);
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert!(report.findings.is_empty(), "{report:?}");

    for declaration in [lookalikes, "<!DOCTYPE w:document>"] {
        doc.set("word/document.xml", with_doctype(document_xml("<w:p/>"), declaration));
        let unreadable = claim_entry_method(&doc.build(), "word/document.xml", 12);
        let report = validate_bytes(&unreadable);
        assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
        assert!(report.findings.is_empty(), "{report:?}");
    }
}

#[test]
fn xml_empty_main_part_is_malformed() {
    let mut d = Doc::minimal();
    d.set_document_raw("");
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Corrupt);
    assert!(f.message.contains("document element"), "{}", f.message);
}

#[test]
fn xml_two_roots_is_malformed() {
    let mut d = Doc::minimal();
    d.set_document_raw(&format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"/><w:document xmlns:w="{W_NS}"/>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
    assert!(f.message.contains("document element"), "{}", f.message);
}

#[test]
fn xml_duplicate_attribute_is_malformed() {
    let mut d = Doc::minimal();
    d.set_document_raw(&format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" w:dup="1" w:dup="2"><w:body/></w:document>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
}

#[test]
fn xml_unclosed_attribute_quote_is_malformed() {
    let mut d = Doc::minimal();
    d.set_document_raw(&format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><w:p w:val="unclosed/></w:document>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
}

#[test]
fn xml_malformed_unreferenced_is_a_warning_and_verdict_stays_pass() {
    let mut d = Doc::minimal();
    d.set("word/junk.xml", b"<junk>".to_vec());
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "XML-MALFORMED", Some("word/junk.xml"));
    assert_eq!(f.severity, Severity::Warning);
    assert_eq!(f.evidence, wordcraft_validate::Evidence::Observed);
}

#[test]
fn xml_undeclared_prefix() {
    let mut d = Doc::minimal();
    d.set_document_raw(&format!(r#"<?xml version="1.0"?><w:document {}><w:body><foo:bar/></w:body></w:document>"#, ns(true, false)));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "XML-UNDECLARED-PREFIX", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Corrupt);
}

#[test]
fn undeclared_mc_ignorable_prefix() {
    let mut d = Doc::minimal();
    d.set_document_raw(&format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:mc="{MC_NS}"><w:body><w:p mc:Ignorable="w14"/></w:body></w:document>"#
    ));
    let report = validate(&d);
    assert_finding(&report, "XML-UNDECLARED-PREFIX", Some("word/document.xml"));
}

#[test]
fn xml_invalid_char_literal() {
    let mut d = Doc::minimal();
    let body = format!("<w:p><w:r><w:t>bad{}\u{000B}char</w:t></w:r></w:p>", "");
    d.set_document(&body);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "XML-INVALID-CHAR", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Corrupt);
}

#[test]
fn xml_invalid_char_reference() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:r><w:t>bad&#xB;</w:t></w:r></w:p>"#);
    let report = validate(&d);
    assert_finding(&report, "XML-INVALID-CHAR", Some("word/document.xml"));
}

#[test]
fn utf16_document_part_is_valid() {
    let mut d = Doc::minimal();
    let xml = format!(r#"<?xml version="1.0" encoding="UTF-16"?><w:document xmlns:w="{W_NS}"><w:body><w:p/></w:body></w:document>"#);
    d.set("word/document.xml", utf16_le_with_bom(&xml));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    assert!(!has(&report, "XML-INVALID-CHAR"));
    assert!(!has(&report, "XML-MALFORMED"), "{:?}", report.findings);
}

#[test]
fn cdata_with_character_reference_is_not_flagged() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:r><w:t><![CDATA[&#x0;]]></w:t></w:r></w:p>"#);
    let report = validate(&d);
    assert!(!has(&report, "XML-INVALID-CHAR"), "{:?}", report.findings);
}

#[test]
fn comment_with_character_reference_is_not_flagged() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><!--&#x0;--></w:p>"#);
    let report = validate(&d);
    assert!(!has(&report, "XML-INVALID-CHAR"), "{:?}", report.findings);
}

#[test]
fn xml_allowed_control_chars_do_not_fire() {
    let mut d = Doc::minimal();
    d.set_document("<w:p><w:r><w:t>tab\there\nand&#x9;ref</w:t></w:r></w:p>");
    let report = validate(&d);
    assert!(!has(&report, "XML-INVALID-CHAR"), "{:?}", report.findings);
}

#[test]
fn rel_dup_id() {
    let mut d = Doc::minimal();
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://one.example/" TargetMode="External"/>"#,
        r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://two.example/" TargetMode="External"/>"#,
    ));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "REL-DUP-ID", Some("word/_rels/document.xml.rels"));
    assert!(!has(&report, "REL-DANGLING"), "external targets never dangle");
}

#[test]
fn the_same_id_in_two_rels_parts_is_not_a_duplicate() {
    let mut d = Doc::minimal();
    d.set_doc_rels(r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://one.example/" TargetMode="External"/>"#);
    let report = validate(&d);
    assert!(!has(&report, "REL-DUP-ID"), "rId1 in another .rels part is legal");
}

#[test]
fn rel_dangling() {
    let mut d = Doc::minimal();
    d.set_doc_rels(
        r#"<Relationship Id="rId9" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/missing.png"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "REL-DANGLING", Some("word/_rels/document.xml.rels"));
    assert!(f.message.contains("missing"), "message should say the content is missing: {}", f.message);
}

#[test]
fn external_relationship_does_not_dangle() {
    let mut d = Doc::minimal();
    d.set_doc_rels(r#"<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/" TargetMode="External"/>"#);
    let report = validate(&d);
    assert!(!has(&report, "REL-DANGLING"));
}

#[test]
fn percent_encoded_target_resolves() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[]));
    d.set("word/media/my image.png", b"\x89PNG\r\n\x1a\npng body".to_vec());
    d.set_doc_rels(
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/my%20image.png"/>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "REL-DANGLING"), "{:?}", report.findings);
}

#[test]
fn target_with_query_and_fragment_resolves() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[]));
    d.set("word/media/pic.png", b"\x89PNG\r\n\x1a\npng body".to_vec());
    d.set_doc_rels(
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png?x=1#frag"/>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "REL-DANGLING"), "{:?}", report.findings);
}

#[test]
fn rel_typed_header() {
    let mut d = Doc::minimal();
    add_header(&mut d);
    d.set_doc_rels(
        r#"<Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#,
    );
    d.set_document(r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "REL-TYPED", Some("word/_rels/document.xml.rels"));
    assert!(
        !has(&report, "CT-MISMATCH"),
        "a main-owned header relationship stays REL-TYPED's alone; CT-MISMATCH must not double-report it: {:?}",
        report.findings
    );
}

#[test]
fn rel_typed_image() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/media/pic.bin", "application/octet-stream")]));
    d.set("word/media/pic.bin", b"\x89PNG not image typed".to_vec());
    d.set_doc_rels(
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.bin"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "REL-TYPED", Some("word/_rels/document.xml.rels"));
}

#[test]
fn rel_ref_missing() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:hyperlink r:id="rId9"><w:r><w:t>x</w:t></w:r></w:hyperlink></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "REL-REF-MISSING", Some("word/document.xml"));
    assert_eq!(f.evidence, wordcraft_validate::Evidence::Inferred);
}

#[test]
fn rel_ref_present_does_not_fire() {
    let mut d = Doc::minimal();
    d.set_doc_rels(r#"<Relationship Id="rId9" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/" TargetMode="External"/>"#);
    d.set_document(r#"<w:p><w:hyperlink r:id="rId9"><w:r><w:t>x</w:t></w:r></w:hyperlink></w:p>"#);
    let report = validate(&d);
    assert!(!has(&report, "REL-REF-MISSING"), "{:?}", report.findings);
}

#[test]
fn ct_mismatch() {
    let mut d = Doc::minimal();
    d.add_with_override("word/comments.xml", CT_STYLES, comments(r#"<w:comment w:id="1"><w:p/></w:comment>"#));
    d.set_doc_rels(
        r#"<Relationship Id="rIdC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "CT-MISMATCH", Some("word/comments.xml"));
}

#[test]
fn correct_fixed_type_does_not_mismatch() {
    let mut d = Doc::minimal();
    d.add_with_override("word/comments.xml", CT_COMMENTS, comments(r#"<w:comment w:id="1"><w:p/></w:comment>"#));
    d.set_doc_rels(
        r#"<Relationship Id="rIdC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "CT-MISMATCH"), "{:?}", report.findings);
}

/// Build a `word/comments.xml` part wrapping the given inner XML.
fn comments(inner: &str) -> Vec<u8> {
    format!(r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}">{inner}</w:comments>"#).into_bytes()
}

/// The distilled corpus defect: a glossary part declared with the main content type behind a
/// correct `glossaryDocument` relationship. CT-MISMATCH fires at the glossary part (the pairing is
/// the one oracle-observed row) and CT-DUP-MAIN fires at the same part, while the real main part
/// is not blamed.
#[test]
fn ct_mismatch_glossary_part_typed_as_main_fires_dup_main() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/glossary.xml", CT_MAIN)]));
    d.set_doc_rels(
        r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
    );
    d.set("word/glossary.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "CT-MISMATCH", Some("word/glossary.xml"));
    assert_eq!(f.evidence, wordcraft_validate::Evidence::Observed, "the glossary pairing carries the Word-web observation");
    assert_finding(&report, "CT-DUP-MAIN", Some("word/glossary.xml"));
    assert!(
        !report.findings.iter().any(|f| f.rule == "CT-DUP-MAIN" && f.part.as_deref() == Some("word/document.xml")),
        "the part the officeDocument relationship reaches must not be reported: {:?}",
        report.findings
    );
}

/// A newly covered kind, first of three: a chart part declared `image/png` behind a correct chart
/// relationship. CT-MISMATCH fires at the chart part.
#[test]
fn ct_mismatch_chart_typed_as_image() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[("/word/charts/chart1.xml", "image/png")]));
    d.set_doc_rels(
        r#"<Relationship Id="rCh" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="charts/chart1.xml"/>"#,
    );
    d.set("word/charts/chart1.xml", r#"<?xml version="1.0"?><c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"/>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "CT-MISMATCH", Some("word/charts/chart1.xml"));
}

/// A newly covered kind, second of three: a web-settings part declared with the settings type
/// behind a correct `webSettings` relationship. CT-MISMATCH fires at the web-settings part.
#[test]
fn ct_mismatch_websettings_typed_as_settings() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/webSettings.xml", CT_SETTINGS)]));
    d.set_doc_rels(
        r#"<Relationship Id="rW" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/webSettings" Target="webSettings.xml"/>"#,
    );
    d.set("word/webSettings.xml", format!(r#"<?xml version="1.0"?><w:webSettings xmlns:w="{W_NS}"/>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "CT-MISMATCH", Some("word/webSettings.xml"));
}

/// A newly covered kind, third of three: the commentsIds part declared with the commentsExtended
/// type (a sibling swap) behind a correct `commentsIds` relationship. CT-MISMATCH fires at the
/// commentsIds part, carrying the Word-web observation.
#[test]
fn ct_mismatch_comments_ids_typed_as_comments_extended() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/commentsIds.xml", CT_COMMENTS_EXT)]));
    d.set_doc_rels(r#"<Relationship Id="rCI" Type="http://schemas.microsoft.com/office/2011/relationships/commentsIds" Target="commentsIds.xml"/>"#);
    d.set("word/commentsIds.xml", format!(r#"<?xml version="1.0"?><w16cid:commentsIds xmlns:w16cid="{W16CID_NS}"/>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "CT-MISMATCH", Some("word/commentsIds.xml"));
    assert_eq!(f.evidence, wordcraft_validate::Evidence::Observed, "the commentsIds pairing carries the Word-web observation");
}

/// The commentsExtended part declared with another catalogue type behind a correct
/// `commentsExtended` relationship. CT-MISMATCH fires at the commentsExtended part, carrying the
/// Word-web observation.
#[test]
fn ct_mismatch_comments_extended_typed_as_comments() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/commentsExtended.xml", CT_COMMENTS)]));
    d.set_doc_rels(
        r#"<Relationship Id="rCE" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsExtended" Target="commentsExtended.xml"/>"#,
    );
    d.set("word/commentsExtended.xml", format!(r#"<?xml version="1.0"?><w15:commentsEx xmlns:w15="{W15_NS}"/>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "CT-MISMATCH", Some("word/commentsExtended.xml"));
    assert_eq!(f.evidence, wordcraft_validate::Evidence::Observed, "the commentsExtended pairing carries the Word-web observation");
}

/// The people part declared `application/xml` behind a correct `people` relationship. CT-MISMATCH
/// fires at the people part, carrying the Word-web observation.
#[test]
fn ct_mismatch_people_typed_as_xml() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/people.xml", "application/xml")]));
    d.set_doc_rels(r#"<Relationship Id="rP" Type="http://schemas.microsoft.com/office/2011/relationships/people" Target="people.xml"/>"#);
    d.set("word/people.xml", format!(r#"<?xml version="1.0"?><w15:people xmlns:w15="{W15_NS}"/>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "CT-MISMATCH", Some("word/people.xml"));
    assert_eq!(f.evidence, wordcraft_validate::Evidence::Observed, "the people pairing carries the Word-web observation");
}

/// An inert second main-typed part produces coverage under a uniquely selected main.
#[test]
fn ct_dup_main_unreferenced_extra_part() {
    let mut d = Doc::minimal();
    d.add_with_override("word/extra.xml", CT_MAIN, format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><w:body/></w:document>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    assert!(!has(&report, "CT-DUP-MAIN"));
    assert_eq!(
        report.coverage_notes,
        [
            "CT-DUP-MAIN: word/extra.xml also carries the main document content type; the package officeDocument relationship selects word/document.xml"
        ]
    );
    assert!(!has(&report, "CT-MISMATCH"), "no relationship reaches the extra part, so the pairing check cannot flag it: {:?}", report.findings);
}

#[test]
fn ct_dup_main_default_counts_parts_but_excludes_the_manifest() {
    let mut d = Doc::minimal();
    let types = String::from_utf8(content_types_xml(&[], &[])).unwrap().replace("application/xml", CT_MAIN);
    d.set("[Content_Types].xml", types);
    let single = validate(&d);
    assert_eq!(single.verdict, Verdict::Pass);
    assert!(single.findings.is_empty() && single.coverage_notes.is_empty());
    d.set("word/extra.xml", document_xml("<w:p/>"));
    let extra = validate(&d);
    assert_eq!(extra.verdict, Verdict::Pass);
    assert!(extra.findings.is_empty());
    assert_eq!(extra.coverage_notes.len(), 1);
    assert!(extra.coverage_notes[0].starts_with("CT-DUP-MAIN: word/extra.xml "));
    assert_eq!(single.checks_run, ALL_CHECKS);
    assert_eq!(extra.checks_run, ALL_CHECKS);
}

#[test]
fn ct_dup_main_competing_roots_keep_errors_in_both_orders() {
    let mut d = Doc::minimal();
    d.add_with_override("word/extra.xml", CT_MAIN, document_xml("<w:p/>"));
    let relationship = |id, target| {
        format!(
            r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="{target}"/>"#
        )
    };
    let main = relationship("m", "word/document.xml");
    let extra = relationship("x", "word/extra.xml");
    let reports = [format!("{main}{extra}"), format!("{extra}{main}")].map(|rels| {
        d.set("_rels/.rels", rels_xml(&rels));
        validate(&d)
    });
    assert_eq!(reports[0], reports[1]);
    assert_eq!(reports[0].verdict, Verdict::Fail);
    assert_eq!(reports[0].findings.len(), 2);
    for part in ["word/document.xml", "word/extra.xml"] {
        assert_eq!(assert_finding(&reports[0], "CT-DUP-MAIN", Some(part)).severity, Severity::Error);
    }
    assert!(!reports[0].coverage_notes.iter().any(|n| n.starts_with("CT-DUP-MAIN:")));
}

/// The broad positive control for the pairing table: every newly covered pairing, correctly typed,
/// produces neither CT-MISMATCH nor CT-DUP-MAIN.
#[test]
fn correct_catalogue_pairings_do_not_fire() {
    let mut d = Doc::minimal();
    d.set(
        "[Content_Types].xml",
        content_types_xml(
            &[],
            &[
                ("/word/glossary.xml", CT_GLOSSARY),
                ("/word/charts/chart1.xml", CT_CHART),
                ("/word/webSettings.xml", CT_WEB_SETTINGS),
                ("/word/commentsIds.xml", CT_COMMENTS_IDS),
                ("/word/people.xml", CT_PEOPLE),
                ("/word/bibliography.xml", "application/xml"),
                ("/word/customXml/itemProps1.xml", CT_CUSTOMXML_PROPS),
            ],
        ),
    );
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
        r#"<Relationship Id="rCh" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="charts/chart1.xml"/>"#,
        r#"<Relationship Id="rW" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/webSettings" Target="webSettings.xml"/>"#,
        r#"<Relationship Id="rCI" Type="http://schemas.microsoft.com/office/2011/relationships/commentsIds" Target="commentsIds.xml"/>"#,
        r#"<Relationship Id="rP" Type="http://schemas.microsoft.com/office/2011/relationships/people" Target="people.xml"/>"#,
        r#"<Relationship Id="rB" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/bibliography" Target="bibliography.xml"/>"#,
        r#"<Relationship Id="rCx" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="customXml/item1.xml"/>"#,
    ));
    d.set(
        "word/customXml/_rels/item1.xml.rels",
        rels_xml(
            r#"<Relationship Id="rCp" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXmlProps" Target="itemProps1.xml"/>"#,
        ),
    );
    d.set("word/glossary.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#));
    d.set("word/charts/chart1.xml", r#"<?xml version="1.0"?><c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"/>"#);
    d.set("word/webSettings.xml", format!(r#"<?xml version="1.0"?><w:webSettings xmlns:w="{W_NS}"/>"#));
    d.set("word/commentsIds.xml", format!(r#"<?xml version="1.0"?><w16cid:commentsIds xmlns:w16cid="{W16CID_NS}"/>"#));
    d.set("word/people.xml", format!(r#"<?xml version="1.0"?><w15:people xmlns:w15="{W15_NS}"/>"#));
    d.set(
        "word/bibliography.xml",
        r#"<?xml version="1.0"?><b:Sources xmlns:b="http://schemas.openxmlformats.org/officeDocument/2006/bibliography"/>"#,
    );
    d.set("word/customXml/item1.xml", r#"<?xml version="1.0"?><stressRoot xmlns="urn:example:stress"/>"#);
    d.set(
        "word/customXml/itemProps1.xml",
        format!(r#"<?xml version="1.0"?><ds:datastoreItem xmlns:ds="{DS_NS}" ds:itemID="{{S}}"><ds:schemaRefs/></ds:datastoreItem>"#),
    );
    let report = validate(&d);
    assert!(!has(&report, "CT-MISMATCH"), "{:?}", report.findings);
    assert!(!has(&report, "CT-DUP-MAIN"), "{:?}", report.findings);
    assert_clean(&report);
}

/// A header relationship owned by the **glossary document** (the Part 1 catalogue lists the
/// glossary document as a header source, §11.3.9) targets a part typed `application/xml`. The
/// main-owned header/footer path (`REL-TYPED`) never sees it and the pairing table previously had
/// no header row, so this escaped both; CT-MISMATCH now covers a non-main owner's relationships.
#[test]
fn ct_mismatch_glossary_owned_header_typed_as_xml() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/glossary.xml", CT_GLOSSARY), ("/word/headerGloss.xml", "application/xml")]));
    d.set_doc_rels(
        r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
    );
    d.set(
        "word/_rels/glossary.xml.rels",
        rels_xml(
            r#"<Relationship Id="rH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="headerGloss.xml"/>"#,
        ),
    );
    d.set("word/glossary.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#));
    d.set("word/headerGloss.xml", format!(r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "CT-MISMATCH", Some("word/headerGloss.xml"));
    assert_eq!(f.evidence, wordcraft_validate::Evidence::MsDocumented, "the header row is the Part 1 catalogue, not an oracle observation");
}

/// A footer relationship owned by the glossary document targets a part typed with the settings
/// type. CT-MISMATCH covers the glossary-owned footer pairing and reports at the footer part.
#[test]
fn ct_mismatch_glossary_owned_footer_typed_as_settings() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/glossary.xml", CT_GLOSSARY), ("/word/footerGloss.xml", CT_SETTINGS)]));
    d.set_doc_rels(
        r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
    );
    d.set(
        "word/_rels/glossary.xml.rels",
        rels_xml(
            r#"<Relationship Id="rF" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footerGloss.xml"/>"#,
        ),
    );
    d.set("word/glossary.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#));
    d.set("word/footerGloss.xml", format!(r#"<?xml version="1.0"?><w:ftr xmlns:w="{W_NS}"><w:p/></w:ftr>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "CT-MISMATCH", Some("word/footerGloss.xml"));
}

/// The positive control for the new owner scope: a glossary-owned header **and** footer, each
/// correctly typed, produce no CT-MISMATCH (and the package stays clean).
#[test]
fn correct_glossary_owned_header_and_footer_do_not_mismatch() {
    let mut d = Doc::minimal();
    d.set(
        "[Content_Types].xml",
        content_types_xml(&[], &[("/word/glossary.xml", CT_GLOSSARY), ("/word/headerGloss.xml", CT_HEADER), ("/word/footerGloss.xml", CT_FOOTER)]),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
    );
    d.set(
        "word/_rels/glossary.xml.rels",
        rels_xml(concat!(
            r#"<Relationship Id="rH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="headerGloss.xml"/>"#,
            r#"<Relationship Id="rF" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footerGloss.xml"/>"#,
        )),
    );
    d.set("word/glossary.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#));
    d.set("word/headerGloss.xml", format!(r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#));
    d.set("word/footerGloss.xml", format!(r#"<?xml version="1.0"?><w:ftr xmlns:w="{W_NS}"><w:p/></w:ftr>"#));
    let report = validate(&d);
    assert!(!has(&report, "CT-MISMATCH"), "{:?}", report.findings);
    assert_clean(&report);
}

/// CT-DUP-MAIN's template branch: the extra main-typed part carries the **template** main variant
/// while the reached part carries the ordinary main type. CT-DUP-MAIN fires at the extra part, and
/// only there.
#[test]
fn ct_dup_main_template_typed_extra_part() {
    let mut d = Doc::minimal();
    d.add_with_override("word/extra.xml", CT_TEMPLATE_MAIN, format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><w:body/></w:document>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let dups: Vec<&Finding> = report.findings.iter().filter(|f| f.rule == "CT-DUP-MAIN").collect();
    assert_eq!(dups.len(), 1, "exactly one duplicate-main finding: {:?}", report.findings);
    assert_eq!(dups[0].part.as_deref(), Some("word/extra.xml"));
}

/// The mirror of the template branch: the reached part carries the template main type and the
/// extra part the ordinary main type. STILL exactly one CT-DUP-MAIN, at the extra part — the
/// template variant is one of the package's main types, not a second kind, so CT-MAIN-TYPE does
/// not fire at the template-typed reached part.
#[test]
fn ct_dup_main_template_typed_reached_part() {
    let mut d = Doc::minimal();
    d.add_with_override("word/extra.xml", CT_MAIN, format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><w:body/></w:document>"#));
    let retagged = String::from_utf8(d.get("[Content_Types].xml").to_vec()).unwrap().replace(
        &format!(r#"<Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/>"#),
        &format!(r#"<Override PartName="/word/document.xml" ContentType="{CT_TEMPLATE_MAIN}"/>"#),
    );
    d.set("[Content_Types].xml", retagged);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let dups: Vec<&Finding> = report.findings.iter().filter(|f| f.rule == "CT-DUP-MAIN").collect();
    assert_eq!(dups.len(), 1, "exactly one duplicate-main finding, at the extra part: {:?}", report.findings);
    assert_eq!(dups[0].part.as_deref(), Some("word/extra.xml"));
    assert!(!has(&report, "CT-MAIN-TYPE"), "a template-typed main part is not mistyped: {:?}", report.findings);
}

/// Macro-enabled document and template types also count toward the single-main-part limit.
#[test]
fn ct_dup_main_macro_enabled_parts() {
    for main_ct in [CT_MACRO_MAIN, CT_MACRO_TEMPLATE_MAIN] {
        for reached_is_macro in [false, true] {
            let mut d = Doc::minimal();
            let (reached_ct, extra_ct) = if reached_is_macro { (main_ct, CT_MAIN) } else { (CT_MAIN, main_ct) };
            let ct = String::from_utf8(content_types_xml(&[], &[])).unwrap().replace(CT_MAIN, reached_ct);
            d.set("[Content_Types].xml", ct);
            d.add_with_override("word/extra.xml", extra_ct, document_xml("<w:p/>"));
            let report = validate(&d);
            assert_eq!(report.verdict, Verdict::Fail);
            assert!(!has(&report, "CT-MAIN-TYPE"), "{:?}", report.findings);
            let dups: Vec<&Finding> = report.findings.iter().filter(|f| f.rule == "CT-DUP-MAIN").collect();
            assert_eq!(dups.len(), 1, "exactly one duplicate-main finding: {:?}", report.findings);
            assert_eq!(dups[0].part.as_deref(), Some("word/extra.xml"));
        }
    }
}

#[test]
fn renamed_comments_part_is_found() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/comments2.xml",
        CT_COMMENTS,
        comments(r#"<w:comment w:id="1"><w:p/></w:comment><w:comment w:id="1"><w:p/></w:comment>"#),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rIdC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments2.xml"/>"#,
    );
    d.set_document(r#"<w:p><w:r><w:commentReference w:id="1"/></w:r></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "ID-COMMENT-DUP", Some("word/comments2.xml"));
    assert!(!has(&report, "ID-COMMENT-REF"), "a comment at a renamed part still resolves its reference: {:?}", report.findings);
}

#[test]
fn id_comment_dup() {
    let mut d = Doc::minimal();
    d.add_linked("word/comments.xml", CT_COMMENTS, comments(r#"<w:comment w:id="1"><w:p/></w:comment><w:comment w:id="1"><w:p/></w:comment>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "ID-COMMENT-DUP", Some("word/comments.xml"));
    assert_eq!(f.evidence, wordcraft_validate::Evidence::Observed);
}

#[test]
fn id_comment_ref() {
    let mut d = Doc::minimal();
    d.add_linked("word/comments.xml", CT_COMMENTS, comments(r#"<w:comment w:id="1"><w:p/></w:comment>"#));
    d.set_document(r#"<w:p><w:r><w:commentReference w:id="5"/></w:r></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "ID-COMMENT-REF", Some("word/document.xml"));
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("never referenced")),
        "an unreferenced comment is a coverage note: {:?}",
        report.coverage_notes
    );
}

#[test]
fn id_docpr_dup_is_a_warning() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:r><wp:docPr id="1" name="a"/></w:r><w:r><wp:docPr id="1" name="b"/></w:r></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "ID-DOCPR-DUP", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn id_bookmark_dup_is_a_warning() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:bookmarkStart w:id="1" w:name="a"/><w:bookmarkEnd w:id="1"/><w:bookmarkStart w:id="1" w:name="b"/></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "ID-BOOKMARK-DUP", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn a_bookmark_start_end_pair_is_not_a_duplicate() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:bookmarkStart w:id="1" w:name="a"/><w:bookmarkEnd w:id="1"/></w:p>"#);
    let report = validate(&d);
    assert!(!has(&report, "ID-BOOKMARK-DUP"));
    assert!(!has(&report, "BOOKMARK-UNPAIRED"));
}

#[test]
fn bookmark_unpaired_in_comments() {
    let mut d = Doc::minimal();
    d.add_linked("word/comments.xml", CT_COMMENTS, comments(r#"<w:comment w:id="1"><w:p><w:bookmarkStart w:id="7" w:name="bm"/></w:p></w:comment>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "BOOKMARK-UNPAIRED", Some("word/comments.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn bookmark_paired_in_comments_does_not_fire() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/comments.xml",
        CT_COMMENTS,
        comments(r#"<w:comment w:id="1"><w:p><w:bookmarkStart w:id="7" w:name="bm"/><w:bookmarkEnd w:id="7"/></w:p></w:comment>"#),
    );
    let report = validate(&d);
    assert!(!has(&report, "BOOKMARK-UNPAIRED"), "{:?}", report.findings);
}

#[test]
fn id_revision_dup_is_a_warning() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:ins w:id="1"><w:r><w:t>a</w:t></w:r></w:ins><w:ins w:id="1"><w:r><w:t>b</w:t></w:r></w:ins></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "ID-REVISION-DUP", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn note_dup() {
    let mut d = Doc::minimal();
    d.add_linked(
        "word/footnotes.xml",
        CT_FOOTNOTES,
        format!(
            r#"<?xml version="1.0"?><w:footnotes xmlns:w="{W_NS}"><w:footnote w:id="1"><w:p/></w:footnote><w:footnote w:id="1"><w:p/></w:footnote></w:footnotes>"#
        ),
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "NOTE-DUP", Some("word/footnotes.xml"));
    assert_eq!(f.evidence, wordcraft_validate::Evidence::MsDocumented);
}

#[test]
fn note_dup_endnotes() {
    let mut d = Doc::minimal();
    d.add_linked(
        "word/endnotes.xml",
        CT_ENDNOTES,
        format!(
            r#"<?xml version="1.0"?><w:endnotes xmlns:w="{W_NS}"><w:endnote w:id="1"><w:p/></w:endnote><w:endnote w:id="1"><w:p/></w:endnote></w:endnotes>"#
        ),
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "NOTE-DUP", Some("word/endnotes.xml"));
}

#[test]
fn ref_note() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/footnotes.xml",
        CT_FOOTNOTES,
        format!(r#"<?xml version="1.0"?><w:footnotes xmlns:w="{W_NS}"><w:footnote w:id="1"><w:p/></w:footnote></w:footnotes>"#),
    );
    d.set_document(r#"<w:p><w:r><w:footnoteReference w:id="5"/></w:r></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "REF-NOTE", Some("word/document.xml"));
    assert!(f.message.contains("note body is absent"), "message should state the note body is absent: {}", f.message);
}

#[test]
fn a_matching_footnote_reference_is_fine() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/footnotes.xml",
        CT_FOOTNOTES,
        format!(r#"<?xml version="1.0"?><w:footnotes xmlns:w="{W_NS}"><w:footnote w:id="1"><w:p/></w:footnote></w:footnotes>"#),
    );
    d.set_document(r#"<w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p>"#);
    d.set_doc_rels(
        r#"<Relationship Id="rF" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "REF-NOTE"));
}

#[test]
fn ref_header() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rIdMissing"/></w:sectPr>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "REF-HEADER", Some("word/document.xml"));
}

#[test]
fn header_reference_to_an_image_relationship_fires() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[]));
    d.set("word/media/pic.png", b"\x89PNG\r\n\x1a\npng body".to_vec());
    d.set_doc_rels(
        r#"<Relationship Id="rIdImg" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/>"#,
    );
    d.set_document(r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rIdImg"/></w:sectPr>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "REF-HEADER", Some("word/document.xml"));
    assert!(!has(&report, "REL-TYPED"), "the image relationship is itself well-typed: {:?}", report.findings);
}

#[test]
fn correct_header_reference_does_not_fire() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", rich_content_types());
    add_header(&mut d);
    d.set_doc_rels(
        r#"<Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#,
    );
    d.set_document(r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    assert!(!has(&report, "REF-HEADER"), "{:?}", report.findings);
}

#[test]
fn ref_style_is_a_warning() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/styles.xml",
        CT_STYLES,
        format!(r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="Normal"><w:name w:val="Normal"/></w:style></w:styles>"#),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    );
    d.set_document(r#"<w:p><w:pPr><w:pStyle w:val="Missing"/></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "REF-STYLE", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn num_dangling() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/numbering.xml",
        CT_NUMBERING,
        format!(
            r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
    );
    d.set_document(r#"<w:p><w:pPr><w:numPr><w:numId w:val="5"/></w:numPr></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    assert_finding(&report, "NUM-DANGLING", Some("word/document.xml"));
}

#[test]
fn num_dangling_definition_side() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/numbering.xml",
        CT_NUMBERING,
        format!(
            r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="9"/></w:num></w:numbering>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    assert_finding(&report, "NUM-DANGLING", Some("word/numbering.xml"));
}

#[test]
fn num_matched_does_not_fire() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/numbering.xml",
        CT_NUMBERING,
        format!(
            r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
    );
    d.set_document(r#"<w:p><w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#);
    let report = validate(&d);
    assert!(!has(&report, "NUM-DANGLING"), "{:?}", report.findings);
}

#[test]
fn num_id_zero_is_not_dangling() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:pPr><w:numPr><w:numId w:val="0"/></w:numPr></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#);
    let report = validate(&d);
    assert!(!has(&report, "NUM-DANGLING"), "numId 0 is the remove-numbering sentinel: {:?}", report.findings);
}

#[test]
fn style_num_id_is_checked() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/numbering.xml",
        CT_NUMBERING,
        format!(
            r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
    );
    d.add_with_override(
        "word/styles.xml",
        CT_STYLES,
        format!(
            r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="List"><w:pPr><w:numPr><w:numId w:val="99"/></w:numPr></w:pPr></w:style></w:styles>"#
        ),
    );
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    ));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    assert_finding(&report, "NUM-DANGLING", Some("word/styles.xml"));
}

#[test]
fn style_num_id_zero_is_not_dangling() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/styles.xml",
        CT_STYLES,
        format!(
            r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="List"><w:pPr><w:numPr><w:numId w:val="0"/></w:numPr></w:pPr></w:style></w:styles>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "NUM-DANGLING"), "{:?}", report.findings);
}

#[test]
fn commentex_link() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/comments.xml",
        CT_COMMENTS,
        format!(
            r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}" xmlns:w14="{W14_NS}"><w:comment w:id="1"><w:p w14:paraId="AAAAAAAA"><w:r><w:t>hi</w:t></w:r></w:p></w:comment></w:comments>"#
        ),
    );
    d.add_with_override(
        "word/commentsExtended.xml",
        CT_COMMENTS_EXT,
        format!(
            r#"<?xml version="1.0"?><w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="BBBBBBBB" w15:paraIdParent="CCCCCCCC"/></w15:commentsEx>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/><Relationship Id="rCE" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsExtended" Target="commentsExtended.xml"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "COMMENTEX-LINK", Some("word/commentsExtended.xml"));
    assert!(f.evidence == wordcraft_validate::Evidence::Inferred);
    assert!(report.checks_run.contains(&"COMMENTEX-LINK"), "the rule runs when commentsExtended.xml exists");
}

#[test]
fn commentex_matched_does_not_fire() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/comments.xml",
        CT_COMMENTS,
        format!(
            r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}" xmlns:w14="{W14_NS}"><w:comment w:id="1"><w:p w14:paraId="AAAAAAAA"><w:r><w:t>hi</w:t></w:r></w:p></w:comment></w:comments>"#
        ),
    );
    d.add_with_override(
        "word/commentsExtended.xml",
        CT_COMMENTS_EXT,
        format!(r#"<?xml version="1.0"?><w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="AAAAAAAA"/></w15:commentsEx>"#),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/><Relationship Id="rCE" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsExtended" Target="commentsExtended.xml"/>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "COMMENTEX-LINK"), "{:?}", report.findings);
}

#[test]
fn commentex_durable_id_without_counterpart() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/comments.xml",
        CT_COMMENTS,
        format!(
            r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}" xmlns:w14="{W14_NS}"><w:comment w:id="1"><w:p w14:paraId="AAAAAAAA"><w:r><w:t>hi</w:t></w:r></w:p></w:comment></w:comments>"#
        ),
    );
    d.add_with_override(
        "word/commentsExtended.xml",
        CT_COMMENTS_EXT,
        format!(r#"<?xml version="1.0"?><w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="AAAAAAAA"/></w15:commentsEx>"#),
    );
    d.add_with_override(
        "word/commentsIds.xml",
        CT_COMMENTS_IDS,
        format!(
            r#"<?xml version="1.0"?><w16cid:commentsIds xmlns:w16cid="{W16CID_NS}"><w16cid:commentId w16cid:paraId="AAAAAAAA" w16cid:durableId="1"/><w16cid:commentId w16cid:paraId="ZZZZZZZZ" w16cid:durableId="2"/></w16cid:commentsIds>"#
        ),
    );
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
        r#"<Relationship Id="rCE" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsExtended" Target="commentsExtended.xml"/>"#,
        r#"<Relationship Id="rCI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsIds" Target="commentsIds.xml"/>"#,
    ));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    assert_finding(&report, "COMMENTEX-LINK", Some("word/commentsIds.xml"));
}

#[test]
fn fld_unbalanced() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "FLD-UNBALANCED", Some("word/document.xml"));
}

// Original in-memory fixtures derived from the spelling observations in #8850.
#[test]
fn fld_word_accepted_spellings() {
    let forms = ["begin", "separate", "end", "Begin", "END", "start", "sep", "close", "", " begin "];
    let mut failures = Vec::new();
    for form in forms {
        let sequences = match form {
            "begin" => vec![vec![form, "end"]],
            "end" => vec![vec!["begin", form]],
            "separate" => vec![vec!["begin", form, "end"]],
            _ => vec![vec![form, "end"], vec!["begin", form], vec!["begin", form, "end"]],
        };
        for sequence in sequences {
            let mut d = Doc::minimal();
            let chars: String = sequence.iter().map(|value| format!(r#"<w:fldChar w:fldCharType="{value}"/>"#)).collect();
            d.set_document(&format!("<w:p><w:r>{chars}</w:r></w:p>"));
            let report = validate(&d);
            if report.verdict != Verdict::Pass {
                failures.push(format!("{sequence:?}: {report:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "Word-accepted field spellings falsely fail: {failures:#?}");
}

#[test]
fn struct_tc_no_p() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:tbl><w:tr><w:tc><w:tcPr/></w:tc></w:tr></w:tbl>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "STRUCT-TC-NO-P", Some("word/document.xml"));
}

/// Fixture-32 shape: the outer cell ends in a nested table, not its inner paragraph.
#[test]
fn struct_end_p_cell_ending_in_nested_table() {
    let mut d = Doc::minimal();
    let defect = "<w:tbl><w:tr><w:tc><w:p/><w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl></w:tc></w:tr></w:tbl>";
    d.set_document(defect);
    let report = validate(&d);
    let finding = assert_finding(&report, "STRUCT-END-P", Some("word/document.xml"));
    assert_eq!(finding.severity, Severity::Error);
    assert_eq!(finding.evidence, wordcraft_validate::Evidence::Observed);
    assert_eq!(report.findings.len(), 1);
    assert!(!has(&report, "STRUCT-TC-NO-P"));

    // Repair only the terminal-block defect; the nested table remains intact.
    d.set_document(&defect.replace("</w:tbl></w:tc>", "</w:tbl><w:p/></w:tc>"));
    let repaired = validate(&d);
    assert_clean(&repaired);
    assert!(!has(&repaired, "STRUCT-END-P"));
}

/// A paragraph-only cell is the clean fixture-33 control shape.
#[test]
fn struct_end_p_paragraph_control() {
    let mut d = Doc::minimal();
    d.set_document("<w:tbl><w:tr><w:tc><w:p></w:p></w:tc></w:tr></w:tbl>");
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "STRUCT-END-P"));
}

/// Both empty-tag spellings belong exclusively to STRUCT-TC-NO-P.
#[test]
fn struct_end_p_empty_cell_is_only_tc_no_p() {
    for cell in ["<w:tc/>", "<w:tc><w:tcPr/></w:tc>"] {
        let mut d = Doc::minimal();
        d.set_document(&format!("<w:tbl><w:tr>{cell}</w:tr></w:tbl>"));
        let report = validate(&d);
        assert_finding(&report, "STRUCT-TC-NO-P", Some("word/document.xml"));
        assert_eq!(report.findings.len(), 1);
        assert!(!has(&report, "STRUCT-END-P"));
    }
}

/// Only closed cells establish the terminal block; later malformed XML cannot undo it.
#[test]
fn struct_end_p_finish_split() {
    for (body, fires) in [("<w:tbl><w:tr><w:tc><w:tbl/></w:tc><", true), ("<w:tbl><w:tr><w:tc><w:tbl/><", false)] {
        let mut d = Doc::minimal();
        d.set("word/document.xml", format!("<w:document xmlns:w=\"{W_NS}\"><w:body>{body}").into_bytes());
        let report = validate(&d);
        assert_eq!(has(&report, "STRUCT-END-P"), fires, "{:?}", report.findings);
    }
}

/// A nested table is the calibrated non-paragraph ending: it requires a terminal paragraph.
#[test]
fn struct_end_p_other_block_kinds() {
    let mut d = Doc::minimal();
    d.set_document("<w:tbl><w:tr><w:tc><w:tbl/></w:tc></w:tr></w:tbl>");
    assert_finding(&validate(&d), "STRUCT-END-P", Some("word/document.xml"));
}

/// Wrapper endings are unknown, not violations: an sdt, customXml or altChunk can hold a
/// terminal paragraph the scanner does not descend into, so none of them is flagged.
#[test]
fn struct_end_p_wrapper_endings_are_unknown() {
    for block in ["<w:sdt/>", "<w:customXml/>", "<w:altChunk/>"] {
        let mut d = Doc::minimal();
        d.set_document(&format!("<w:tbl><w:tr><w:tc>{block}</w:tc></w:tr></w:tbl>"));
        let report = validate(&d);
        assert!(!has(&report, "STRUCT-END-P"), "{block}: {:?}", report.findings);
        assert!(!has(&report, "STRUCT-TC-NO-P"), "{block}: {:?}", report.findings);
    }
}

/// A cell ending in a block sdt whose content ends in a paragraph is not flagged: the
/// wrapper's inner paragraph is a valid terminal block for the cell.
#[test]
fn struct_end_p_sdt_wrapping_paragraph() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:tbl><w:tr><w:tc><w:sdt><w:sdtContent><w:p/></w:sdtContent></w:sdt></w:tc></w:tr></w:tbl>"#);
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "STRUCT-END-P"));
}

/// A skipped AlternateContent branch leaves its enclosing cell's terminal block unknown.
#[test]
fn struct_end_p_skipped_terminal_block_is_unknown() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        "<w:tbl><w:tr><w:tc><w:tbl/><mc:AlternateContent>",
        "<mc:Choice Requires=\"w\"><w:p/></mc:Choice>",
        "<mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:tc></w:tr></w:tbl>",
    ));
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "STRUCT-END-P"));
    assert!(report.coverage_notes.iter().any(|note| note.contains("AlternateContent")));
}

/// Issue #8232 measured defect C1 & control C0: a main-part table-cell `w:t` holding mixed content
/// (escaped text, a namespace-less `<br />` element, and trailing text with numeric character
/// references) fails with `STRUCT-TEXT-CHILD` at `Error / Observed`, while the cured twin (element
/// removed, escaped text kept) and minimal control C0 pass clean.
#[test]
fn struct_text_child_wt_mixed_content_and_cured_twin() {
    // C0: clean minimal control opens -> Pass, zero findings.
    let c0 = validate(&Doc::minimal());
    assert_eq!(c0.verdict, Verdict::Pass, "{:?}", c0.findings);
    assert!(c0.findings.is_empty(), "{:?}", c0.findings);

    // C1: main-part `w:t` with no-namespace `<br />` child -> Fail (Error / Observed).
    let mut d = Doc::minimal();
    let defect =
        concat!("<w:tbl><w:tr><w:tc><w:p><w:r>", "<w:t>Before &lt;br /&gt;<br />\n&#40;After&#41;</w:t>", "</w:r></w:p></w:tc></w:tr></w:tbl>",);
    d.set_document(defect);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "{:?}", report.findings);
    let finding = assert_finding(&report, "STRUCT-TEXT-CHILD", Some("word/document.xml"));
    assert_eq!(finding.severity, Severity::Error);
    assert_eq!(finding.evidence, Evidence::Observed);
    assert_eq!(report.findings.len(), 1, "{:?}", report.findings);

    let cured = defect.replace("<br />", "");
    d.set_document(&cured);
    let clean = validate(&d);
    assert_eq!(clean.verdict, Verdict::Pass, "{:?}", clean.findings);
    assert!(clean.findings.is_empty(), "{:?}", clean.findings);
}

/// Model-valid DrawingML table inside a WordprocessingML inline drawing carrying the given
/// DrawingML `a:p` paragraph XML inside `a:txBody`.
fn drawing_table_with_ap(ap: &str) -> String {
    format!(
        concat!(
            r#"<w:p><w:r><w:drawing><wp:inline>"#,
            r#"<wp:extent cx="914400" cy="370840"/><wp:docPr id="1" name="Table 1"/>"#,
            r#"<a:graphic xmlns:a="{A_NS}"><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table">"#,
            r#"<a:tbl><a:tblGrid><a:gridCol w="914400"/></a:tblGrid>"#,
            r#"<a:tr h="370840"><a:tc><a:txBody><a:bodyPr/><a:lstStyle/>{ap}</a:txBody></a:tc></a:tr>"#,
            r#"</a:tbl></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#,
        ),
        A_NS = A_NS,
        ap = ap,
    )
}

/// Model-valid DrawingML chart part carrying the given `a:p` paragraph XML inside its chart title
/// and a model-valid `c:pieChart` series inside `c:plotArea`.
fn chart_space_with_ap(ap: &str) -> String {
    format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:a="{A_NS}">"#,
            r#"<c:chart><c:title><c:tx><c:rich><a:bodyPr/><a:lstStyle/>{ap}</c:rich></c:tx></c:title>"#,
            r#"<c:plotArea><c:layout/>"#,
            r#"<c:pieChart><c:varyColors val="1"/><c:ser><c:idx val="0"/><c:order val="0"/>"#,
            r#"<c:cat><c:strLit><c:ptCount val="1"/><c:pt idx="0"><c:v>A</c:v></c:pt></c:strLit></c:cat>"#,
            r#"<c:val><c:numLit><c:ptCount val="1"/><c:pt idx="0"><c:v>1</c:v></c:pt></c:numLit></c:val>"#,
            r#"</c:ser></c:pieChart></c:plotArea><c:plotVisOnly val="1"/></c:chart></c:chartSpace>"#,
        ),
        A_NS = A_NS,
        ap = ap,
    )
}

/// Model-valid inline DrawingML chart paragraph referencing `rId1` with the given
/// `a:graphicData/@uri`.
fn chart_drawing_para_with_uri(uri: &str) -> String {
    format!(
        concat!(
            r#"<w:p><w:r><w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0">"#,
            r#"<wp:extent cx="5486400" cy="3200400"/><wp:effectExtent l="0" t="0" r="0" b="0"/>"#,
            r#"<wp:docPr id="1" name="Chart 1"/>"#,
            r#"<a:graphic xmlns:a="{A_NS}"><a:graphicData uri="{uri}">"#,
            r#"<c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" r:id="rId1"/>"#,
            r#"</a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#,
        ),
        A_NS = A_NS,
        uri = uri,
    )
}

/// Build a model-valid document referencing `word/charts/chart1.xml` consistently via `rId1`.
fn chart_doc_with_ap(ap: &str) -> Doc {
    let mut chart_doc = Doc::minimal();
    chart_doc.set("[Content_Types].xml", content_types_xml(&[], &[("/word/charts/chart1.xml", CT_CHART)]));
    chart_doc.set_doc_rels(
        r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="charts/chart1.xml"/>"#,
    );
    chart_doc.set_document(&chart_drawing_para_with_uri("http://schemas.openxmlformats.org/drawingml/2006/chart"));
    chart_doc.set("word/charts/chart1.xml", chart_space_with_ap(ap));
    chart_doc
}

/// Assert that `report` fails with a single `STRUCT-TEXT-CHILD` Error (`Observed`) on `part`.
fn assert_struct_text_child_error(report: &Report, part: &str, label: &str) {
    assert_eq!(report.verdict, Verdict::Fail, "{label}: {:?}", report.findings);
    let finding = assert_finding(report, "STRUCT-TEXT-CHILD", Some(part));
    assert_eq!(finding.severity, Severity::Error, "{label}");
    assert_eq!(finding.evidence, Evidence::Observed, "{label}");
    assert_eq!(report.findings.len(), 1, "{label}: {:?}", report.findings);
}

/// Build a document with `word/header1.xml` bound via `rIdH` (`header` rel + exact `CT_HEADER`),
/// varying only `document.xml`'s body XML.
fn header_doc_with_body(body: &str, hdr_xml: &str) -> Doc {
    let mut h = Doc::minimal();
    h.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
    h.set("word/header1.xml", hdr_xml);
    h.set_doc_rels(
        r#"<Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#,
    );
    h.set_document(body);
    h
}

/// Assert that `report` passes with a single `STRUCT-TEXT-CHILD` interim Warning on `part`,
/// carrying `Evidence::MsDocumented` and referencing both `#8839` and `#8848`.
fn assert_struct_text_child_interim_warning(report: &Report, part: &str, label: &str) {
    assert_eq!(report.verdict, Verdict::Pass, "{label}: {:?}", report.findings);
    let finding = assert_finding(report, "STRUCT-TEXT-CHILD", Some(part));
    assert_eq!(finding.severity, Severity::Warning, "{label}");
    assert_eq!(finding.evidence, Evidence::MsDocumented, "{label}");
    assert!(finding.message.contains("EXPEDIENT INTERIM"), "{label}: {}", finding.message);
    assert!(finding.message.contains("#8839") && finding.message.contains("#8848"), "{label}: {}", finding.message);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("#8839") && n.contains("#8848")),
        "{label}: expected coverage note linking #8839 and #8848, got {:?}",
        report.coverage_notes
    );
    assert_eq!(report.findings.len(), 1, "{label}: {:?}", report.findings);
}

/// Assert that `report` withholds `STRUCT-TEXT-CHILD` to `Verdict::Incomplete` with zero findings
/// and a coverage note naming `STRUCT-TEXT-CHILD` (plus `extra_needle` when provided).
fn assert_struct_text_child_withheld(report: &Report, label: &str, extra_needle: Option<&str>) {
    assert_eq!(report.verdict, Verdict::Incomplete, "{label}: findings={:?} notes={:?}", report.findings, report.coverage_notes);
    assert!(report.findings.is_empty(), "{label}: {:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("STRUCT-TEXT-CHILD") && extra_needle.is_none_or(|needle| n.contains(needle))),
        "{label}: expected STRUCT-TEXT-CHILD withheld note ({extra_needle:?}), got {:?}",
        report.coverage_notes
    );
}

/// Measured REFUSES table (#8232 batches 1 & 2, critic disposition (a)): every unconfounded
/// refusing cell (`C1`, `V3`, `V4`, `F42`, `V5`, `V6`, `V7` table & chart, `F41` table & chart,
/// `V8` active header) fails with `Verdict::Fail` and `STRUCT-TEXT-CHILD` at `Error / Observed`,
/// and every cured twin passes clean.
#[test]
fn struct_text_child_all_measured_refusals_and_chart_twins() {
    let at_v7_defect = drawing_table_with_ap("<a:p><a:r><a:t>hi<br/>there</a:t></a:r></a:p>");
    let at_v7_cured = drawing_table_with_ap("<a:p><a:r><a:t>hithere</a:t></a:r></a:p>");
    let at_f41_defect = drawing_table_with_ap("<a:p><a:r><a:t>hi<a:br/>there</a:t></a:r></a:p>");
    let at_f41_cured = drawing_table_with_ap("<a:p><a:r><a:t>hithere</a:t></a:r></a:p>");
    let wt_f42_defect = format!(r#"<w:p><w:r><w:t>a<a:br xmlns:a="{A_NS}"/>b</w:t></w:r></w:p>"#);
    let wt_f42_cured = "<w:p><w:r><w:t>ab</w:t></w:r></w:p>";

    let cases = [
        ("C1 w:t empty no-ns child", "<w:p><w:r><w:t>a<br/>b</w:t></w:r></w:p>", "<w:p><w:r><w:t>ab</w:t></w:r></w:p>"),
        ("V3 w:t start/end no-ns span", "<w:p><w:r><w:t>a<span>x</span>b</w:t></w:r></w:p>", "<w:p><w:r><w:t>axb</w:t></w:r></w:p>"),
        (
            "V4 w:t foreign-ns child",
            r#"<w:p><w:r><w:t>a<x:tag xmlns:x="http://example.invalid/foreign"/>b</w:t></w:r></w:p>"#,
            "<w:p><w:r><w:t>ab</w:t></w:r></w:p>",
        ),
        ("F42 w:t DrawingML-ns child", wt_f42_defect.as_str(), wt_f42_cured),
        (
            "V5 w:instrText no-ns child",
            concat!(
                r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r>"#,
                r#"<w:r><w:instrText xml:space="preserve"> PAGE <br/></w:instrText></w:r>"#,
                r#"<w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>1</w:t></w:r>"#,
                r#"<w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
            ),
            concat!(
                r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r>"#,
                r#"<w:r><w:instrText xml:space="preserve"> PAGE </w:instrText></w:r>"#,
                r#"<w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>1</w:t></w:r>"#,
                r#"<w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
            ),
        ),
        (
            "V6 w:delText no-ns child",
            r#"<w:p><w:del w:id="1" w:author="A"><w:r><w:delText>old<br/>text</w:delText></w:r></w:del></w:p>"#,
            r#"<w:p><w:del w:id="1" w:author="A"><w:r><w:delText>oldtext</w:delText></w:r></w:del></w:p>"#,
        ),
        ("V7 a:t in document table", at_v7_defect.as_str(), at_v7_cured.as_str()),
        ("F41 a:t in-vocabulary a:br child", at_f41_defect.as_str(), at_f41_cured.as_str()),
    ];
    for (label, defect, cured) in cases {
        let mut d = Doc::minimal();
        d.set_document(defect);
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Fail, "{label}: {:?}", report.findings);
        let finding = assert_finding(&report, "STRUCT-TEXT-CHILD", Some("word/document.xml"));
        assert_eq!(finding.severity, Severity::Error, "{label}");
        assert_eq!(finding.evidence, Evidence::Observed, "{label}");
        assert_eq!(report.findings.len(), 1, "{label}: {:?}", report.findings);

        d.set_document(cured);
        let clean = validate(&d);
        assert_eq!(clean.verdict, Verdict::Pass, "{label} cured: {:?}", clean.findings);
        assert!(clean.findings.is_empty(), "{label} cured: {:?}", clean.findings);
    }

    // V7 & F41 in a model-valid active DrawingML chart part (chart twins differing ONLY in
    // the text-container child under test).
    for (label, defect_ap, cured_ap) in [
        ("V7 chart a:t <br/>", "<a:p><a:r><a:t>Title<br/>2</a:t></a:r></a:p>", "<a:p><a:r><a:t>Title2</a:t></a:r></a:p>"),
        ("F41 chart a:t <a:br/>", "<a:p><a:r><a:t>Title<a:br/>2</a:t></a:r></a:p>", "<a:p><a:r><a:t>Title2</a:t></a:r></a:p>"),
    ] {
        let defect_chart = chart_doc_with_ap(defect_ap);
        let report = validate(&defect_chart);
        assert_eq!(report.verdict, Verdict::Fail, "{label}: {:?}", report.findings);
        let finding = assert_finding(&report, "STRUCT-TEXT-CHILD", Some("word/charts/chart1.xml"));
        assert_eq!(finding.severity, Severity::Error, "{label}");
        assert_eq!(finding.evidence, Evidence::Observed, "{label}");
        assert_eq!(report.findings.len(), 1, "{label}: {:?}", report.findings);

        let cured_chart = chart_doc_with_ap(cured_ap);
        let clean = validate(&cured_chart);
        assert_eq!(clean.verdict, Verdict::Pass, "{label} cured: {:?}", clean.findings);
        assert!(clean.findings.is_empty(), "{label} cured: {:?}", clean.findings);
    }

    // V8: `w:t` in a `w:hdr` part bound by an active `w:headerReference` with no-namespace `<br/>`
    // -> Fail (Error / Observed); cured twin -> Pass.
    let mut h = Doc::minimal();
    h.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
    add_header(&mut h);
    h.set("word/header1.xml", format!(r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}"><w:p><w:r><w:t>Hdr<br/>2</w:t></w:r></w:p></w:hdr>"#));
    h.set_doc_rels(
        r#"<Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#,
    );
    h.set_document(r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr>"#);
    let hdr_report = validate(&h);
    assert_eq!(hdr_report.verdict, Verdict::Fail, "V8: {:?}", hdr_report.findings);
    let hdr_finding = assert_finding(&hdr_report, "STRUCT-TEXT-CHILD", Some("word/header1.xml"));
    assert_eq!(hdr_finding.severity, Severity::Error);
    assert_eq!(hdr_finding.evidence, Evidence::Observed);
    assert_eq!(hdr_report.findings.len(), 1, "V8: {:?}", hdr_report.findings);

    h.set("word/header1.xml", format!(r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}"><w:p><w:r><w:t>Hdr2</w:t></w:r></w:p></w:hdr>"#));
    let hdr_cured = validate(&h);
    assert_eq!(hdr_cured.verdict, Verdict::Pass, "V8 cured: {:?}", hdr_cured.findings);
    assert!(hdr_cured.findings.is_empty(), "V8 cured: {:?}", hdr_cured.findings);
}

/// Condition 1 downgrade classes (Warning / MsDocumented, EXPEDIENT INTERIM — measurement owed):
/// other containers' WML-vocabulary children, non-`br`/non-`tab` WML children of `w:t`, and
/// unprobed cross-cells in the main document part and active header part.
fn check_struct_text_child_interim_main_and_header_cross_cells() {
    let main_cases = [
        ("w:t non-br/tab WML child", "<w:p><w:r><w:t>a<w:cr/>b</w:t></w:r></w:p>"),
        (
            "w:instrText WML child",
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> PAGE <w:br/></w:instrText></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
        ),
        (
            "w:instrText foreign-ns child",
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> PAGE <x:tag xmlns:x="http://example.invalid/x"/></w:instrText></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
        ),
        ("w:delText WML child", r#"<w:p><w:del w:id="1" w:author="A"><w:r><w:delText>old<w:br/>text</w:delText></w:r></w:del></w:p>"#),
        (
            "w:delText foreign-ns child",
            r#"<w:p><w:del w:id="1" w:author="A"><w:r><w:delText>old<x:tag xmlns:x="http://example.invalid/x"/>text</w:delText></w:r></w:del></w:p>"#,
        ),
        ("a:t WML child in drawing table", &drawing_table_with_ap("<a:p><a:r><a:t>hi<w:br/>there</a:t></a:r></a:p>")),
        ("a:t non-a:br DrawingML child in drawing table", &drawing_table_with_ap("<a:p><a:r><a:t>hi<a:r/>there</a:t></a:r></a:p>")),
        (
            "a:t foreign-ns child in drawing table",
            &drawing_table_with_ap(r#"<a:p><a:r><a:t>hi<x:tag xmlns:x="http://example.invalid/x"/>there</a:t></a:r></a:p>"#),
        ),
        ("a:t outside probed DrawingML table carrier", &format!(r#"<w:p><a:t xmlns:a="{A_NS}">hi<br/>there</a:t></w:p>"#)),
    ];
    for (label, body) in main_cases {
        let mut d = Doc::minimal();
        d.set_document(body);
        let report = validate(&d);
        assert_struct_text_child_interim_warning(&report, "word/document.xml", label);
    }

    // Active `w:hdr`: V8 probed only `w:t` + no-namespace. Foreign/DrawingML children in `w:t`,
    // and `w:instrText` / `w:delText` inside a header, downgrade to Warning interim.
    let hdr_cases = [
        (
            "active hdr w:t foreign-ns child",
            format!(
                r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}"><w:p><w:r><w:t>Hdr<x:tag xmlns:x="http://example.invalid/x"/>2</w:t></w:r></w:p></w:hdr>"#
            ),
        ),
        (
            "active hdr w:t DrawingML child",
            format!(r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}"><w:p><w:r><w:t>Hdr<a:br xmlns:a="{A_NS}"/>2</w:t></w:r></w:p></w:hdr>"#),
        ),
        (
            "active hdr w:instrText no-ns child",
            format!(
                r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}"><w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText>PAGE<br/></w:instrText></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p></w:hdr>"#
            ),
        ),
        (
            "active hdr w:delText no-ns child",
            format!(
                r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}"><w:p><w:del w:id="1" w:author="A"><w:r><w:delText>old<br/>text</w:delText></w:r></w:del></w:p></w:hdr>"#
            ),
        ),
    ];
    for (label, hdr_xml) in hdr_cases {
        let mut h = Doc::minimal();
        h.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
        h.set("word/header1.xml", hdr_xml);
        h.set_doc_rels(
            r#"<Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#,
        );
        h.set_document(r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr>"#);
        let report = validate(&h);
        assert_struct_text_child_interim_warning(&report, "word/header1.xml", label);
    }
}

/// Condition 1 & 2 downgrade placements: footer, footnotes, endnotes, comments, and glossary
/// parts all grade Warning interim (never Error).
fn check_struct_text_child_interim_other_placements() {
    let placements: [(&str, &str, &str, &str, &str, &str); 5] = [
        (
            "footer w:t <br/>",
            "word/footer1.xml",
            CT_FOOTER,
            r#"<Relationship Id="rIdF" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/>"#,
            r#"<w:p/><w:sectPr><w:footerReference w:type="default" r:id="rIdF"/></w:sectPr>"#,
            r#"<w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>Ftr<br/>1</w:t></w:r></w:p></w:ftr>"#,
        ),
        (
            "footnotes w:t <br/>",
            "word/footnotes.xml",
            CT_FOOTNOTES,
            r#"<Relationship Id="rIdFn" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/>"#,
            r#"<w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p>"#,
            r#"<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:footnote w:id="1"><w:p><w:r><w:t>Fn<br/>1</w:t></w:r></w:p></w:footnote></w:footnotes>"#,
        ),
        (
            "endnotes w:t <br/>",
            "word/endnotes.xml",
            CT_ENDNOTES,
            r#"<Relationship Id="rIdEn" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/endnotes" Target="endnotes.xml"/>"#,
            r#"<w:p><w:r><w:endnoteReference w:id="1"/></w:r></w:p>"#,
            r#"<w:endnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:endnote w:id="1"><w:p><w:r><w:t>En<br/>1</w:t></w:r></w:p></w:endnote></w:endnotes>"#,
        ),
        (
            "comments w:t <br/>",
            "word/comments.xml",
            CT_COMMENTS,
            r#"<Relationship Id="rIdC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
            r#"<w:p><w:r><w:commentReference w:id="1"/></w:r></w:p>"#,
            r#"<w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:comment w:id="1" w:author="A"><w:p><w:r><w:t>Cmt<br/>1</w:t></w:r></w:p></w:comment></w:comments>"#,
        ),
        (
            "glossary w:t <br/>",
            "word/glossary/document.xml",
            CT_GLOSSARY,
            r#"<Relationship Id="rIdG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary/document.xml"/>"#,
            r#"<w:p><w:r><w:t>Main</w:t></w:r></w:p>"#,
            r#"<w:glossaryDocument xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docParts><w:docPart><w:docPartBody><w:p><w:r><w:t>Gl<br/>1</w:t></w:r></w:p></w:docPartBody></w:docPart></w:docParts></w:glossaryDocument>"#,
        ),
    ];
    for (label, part, ct, rel, doc_body, part_xml) in placements {
        let mut d = Doc::minimal();
        d.set("[Content_Types].xml", content_types_xml(&[], &[(&format!("/{part}"), ct)]));
        d.set_doc_rels(rel);
        d.set_document(doc_body);
        d.set(part, format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>{part_xml}"#));
        let report = validate(&d);
        assert_struct_text_child_interim_warning(&report, part, label);
    }

    // Chart part referenced by a `chart` relationship with NO `<c:chart r:id="..."/>` in
    // `document.xml`: not on the active probed carrier chain -> Warning interim, never Error.
    let mut unref_chart = Doc::minimal();
    unref_chart.set("[Content_Types].xml", content_types_xml(&[], &[("/word/charts/chart1.xml", CT_CHART)]));
    unref_chart.set_doc_rels(
        r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="charts/chart1.xml"/>"#,
    );
    unref_chart.set("word/charts/chart1.xml", chart_space_with_ap("<a:p><a:r><a:t>Title<br/>2</a:t></a:r></a:p>"));
    let unref_chart_report = validate(&unref_chart);
    assert_struct_text_child_interim_warning(&unref_chart_report, "word/charts/chart1.xml", "chart rel without c:chart ref");

    // Active chart part with `a:t` outside `c:title` (e.g., under `c:txPr`): Warning interim, never Error.
    let mut non_title_chart = chart_doc_with_ap("<a:p><a:r><a:t>Clean title</a:t></a:r></a:p>");
    let non_title_xml = chart_space_with_ap("<a:p><a:r><a:t>Clean title</a:t></a:r></a:p>")
        .replace("</c:chart>", "<c:txPr><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Body<br/>2</a:t></a:r></a:p></c:txPr></c:chart>");
    non_title_chart.set("word/charts/chart1.xml", non_title_xml);
    let non_title_report = validate(&non_title_chart);
    assert_struct_text_child_interim_warning(&non_title_report, "word/charts/chart1.xml", "chart a:t outside c:title");
}

/// Condition 1 & 2 downgrade regressions: unprobed cross-cells, other containers' WML children,
/// and non-probed placements all grade Warning (EXPEDIENT INTERIM — measurement owed; #8839, #8848).
#[test]
fn struct_text_child_downgrades_to_interim_warning() {
    check_struct_text_child_interim_main_and_header_cross_cells();
    check_struct_text_child_interim_other_placements();
}

/// Condition 2 & 7 & 8: a private-relationship header (with NO `w:headerReference` in
/// `document.xml`) never Errors, and uppercase `+XML` chart content-type casing reaches the check
/// at Warning-or-clean grade without widening the literal Error table.
#[test]
fn struct_text_child_private_header_and_uppercase_xml_chart_never_error() {
    // Private-relationship header (no `w:headerReference`): must NOT Error (Warning interim only).
    let mut priv_hdr = Doc::minimal();
    priv_hdr.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
    priv_hdr.set("word/header1.xml", format!(r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}"><w:p><w:r><w:t>Priv<br/>2</w:t></w:r></w:p></w:hdr>"#));
    priv_hdr.set_doc_rels(r#"<Relationship Id="rIdPriv" Type="http://example.invalid/private-header" Target="header1.xml"/>"#);
    priv_hdr.set_document("<w:p><w:r><w:t>No headerReference</w:t></w:r></w:p>");
    let priv_report = validate(&priv_hdr);
    assert_struct_text_child_interim_warning(&priv_report, "word/header1.xml", "private-rel header without headerReference");

    // Standard `header` relationship with NO `w:headerReference` in `document.xml`: also NOT Error.
    let mut unref_hdr = Doc::minimal();
    unref_hdr.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
    unref_hdr
        .set("word/header1.xml", format!(r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}"><w:p><w:r><w:t>Unref<br/>2</w:t></w:r></w:p></w:hdr>"#));
    unref_hdr.set_doc_rels(
        r#"<Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#,
    );
    unref_hdr.set_document("<w:p><w:r><w:t>No headerReference</w:t></w:r></w:p>");
    let unref_report = validate(&unref_hdr);
    assert_struct_text_child_interim_warning(&unref_report, "word/header1.xml", "header rel without headerReference");

    // Condition 7: uppercase `+XML` chart content type reaches `scan_part` (previously missed
    // because `is_xml_content_type` was case-sensitive and `chart` is not in `is_xml_relationship_kind`)
    // and grades Warning-or-clean, NEVER Error outside the literal table.
    const CT_CHART_UPPER_XML: &str = "application/vnd.openxmlformats-officedocument.drawingml.chart+XML";
    let mut upper_priv_chart = Doc::minimal();
    upper_priv_chart.set("[Content_Types].xml", content_types_xml(&[], &[("/word/charts/chart1.xml", CT_CHART_UPPER_XML)]));
    upper_priv_chart.set_doc_rels(r#"<Relationship Id="rIdC" Type="http://example.invalid/private-chart" Target="charts/chart1.xml"/>"#);
    upper_priv_chart.set("word/charts/chart1.xml", chart_space_with_ap("<a:p><a:r><a:t>Title<br/>2</a:t></a:r></a:p>"));
    let upper_priv_report = validate(&upper_priv_chart);
    assert_struct_text_child_interim_warning(&upper_priv_report, "word/charts/chart1.xml", "+XML private-rel chart defect");

    upper_priv_chart.set("word/charts/chart1.xml", chart_space_with_ap("<a:p><a:r><a:t>Title2</a:t></a:r></a:p>"));
    let upper_priv_clean = validate(&upper_priv_chart);
    assert_eq!(upper_priv_clean.verdict, Verdict::Pass, "+XML chart clean: {:?}", upper_priv_clean.findings);
    assert!(upper_priv_clean.findings.is_empty(), "+XML chart clean: {:?}", upper_priv_clean.findings);

    // Even with a full `<c:chart r:id="rId1"/>` + `chart` rel chain, `+XML` casing does not widen
    // the literal Error table: `STRUCT-TEXT-CHILD` grades Warning, never Error.
    let mut upper_chart = chart_doc_with_ap("<a:p><a:r><a:t>Title<br/>2</a:t></a:r></a:p>");
    upper_chart.set("[Content_Types].xml", content_types_xml(&[], &[("/word/charts/chart1.xml", CT_CHART_UPPER_XML)]));
    let upper_report = validate(&upper_chart);
    let stc = assert_finding(&upper_report, "STRUCT-TEXT-CHILD", Some("word/charts/chart1.xml"));
    assert_eq!(stc.severity, Severity::Warning, "+XML chart must not Error on STRUCT-TEXT-CHILD: {:?}", upper_report.findings);
    assert_eq!(stc.evidence, Evidence::MsDocumented);
}

/// Round-4 Finding 1a paired regression: an `a:t` defect in the active chart title (`c:chartSpace`
/// root carrier) produces `Error / Observed`, while the exact same defect inside a nested
/// `c:extLst/c:ext/c:chartSpace` (with a clean active chart title and identical chart relationship)
/// grades interim Warning, never Error.
#[test]
fn struct_text_child_chart_title_vs_nested_extlst_chart_space() {
    for (label, defect_ap) in
        [("V7 <br/>", "<a:p><a:r><a:t>Title<br/>2</a:t></a:r></a:p>"), ("F41 <a:br/>", "<a:p><a:r><a:t>Title<a:br/>2</a:t></a:r></a:p>")]
    {
        let active = chart_doc_with_ap(defect_ap);
        assert_struct_text_child_error(&validate(&active), "word/charts/chart1.xml", &format!("active chart title {label}"));

        let mut nested = chart_doc_with_ap("<a:p><a:r><a:t>Clean title</a:t></a:r></a:p>");
        let ext_payload = format!(
            concat!(
                r#"<c:extLst><c:ext uri="{{00000000-0000-0000-0000-000000000000}}">"#,
                r#"<c:chartSpace><c:chart><c:title><c:tx><c:rich><a:bodyPr/><a:lstStyle/>{defect_ap}</c:rich></c:tx></c:title></c:chart></c:chartSpace>"#,
                r#"</c:ext></c:extLst></c:chartSpace>"#,
            ),
            defect_ap = defect_ap,
        );
        let nested_xml = chart_space_with_ap("<a:p><a:r><a:t>Clean title</a:t></a:r></a:p>").replace("</c:chartSpace>", &ext_payload);
        nested.set("word/charts/chart1.xml", nested_xml);
        assert_struct_text_child_interim_warning(&validate(&nested), "word/charts/chart1.xml", &format!("nested extLst chartSpace {label}"));
    }
}

/// Round-4 Finding 1b paired regression: `a:t` defects with the probed `a:graphicData/@uri`
/// (`.../table` for inline DrawingML table, `.../chart` for active chart) produce `Error / Observed`,
/// while changing ONLY `@uri` to an unmeasured value (`urn:unmeasured:graphic`) downgrades to
/// interim Warning, never Error.
#[test]
fn struct_text_child_graphic_data_probed_vs_unmeasured_uri() {
    let table_defect = drawing_table_with_ap("<a:p><a:r><a:t>hi<br/>there</a:t></a:r></a:p>");
    let mut d = Doc::minimal();
    d.set_document(&table_defect);
    assert_struct_text_child_error(&validate(&d), "word/document.xml", "DrawingML table probed @uri");

    let table_unmeasured = table_defect.replace("http://schemas.openxmlformats.org/drawingml/2006/table", "urn:unmeasured:graphic");
    d.set_document(&table_unmeasured);
    assert_struct_text_child_interim_warning(&validate(&d), "word/document.xml", "DrawingML table unmeasured @uri");

    let mut chart = chart_doc_with_ap("<a:p><a:r><a:t>Title<br/>2</a:t></a:r></a:p>");
    assert_struct_text_child_error(&validate(&chart), "word/charts/chart1.xml", "chart probed @uri");

    chart.set_document(&chart_drawing_para_with_uri("urn:unmeasured:graphic"));
    assert_struct_text_child_interim_warning(&validate(&chart), "word/charts/chart1.xml", "chart unmeasured @uri");
}

/// Round-4 Finding 2 paired regression: preserving the exact same `word/header1.xml` defect and
/// `rIdH` `header` relationship, a `w:headerReference` in an active `w:sectPr` (`w:body/w:sectPr`
/// or `w:body/w:p/w:pPr/w:sectPr`) with a valid `w:type` (`default`/`first`/`even`) produces
/// `Error / Observed`, whereas moving `w:sectPr` under `w:p/w:r`, using `w:type="bogus"`, or
/// omitting `w:type` downgrades to interim Warning, never Error.
#[test]
fn struct_text_child_header_active_sectpr_vs_inactive_placement_and_type() {
    let hdr_xml = format!(r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}"><w:p><w:r><w:t>Hdr<br/>2</w:t></w:r></w:p></w:hdr>"#);

    let active_cases = [
        ("body-level sectPr w:type=default", r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr>"#),
        ("para-level pPr/sectPr w:type=first", r#"<w:p><w:pPr><w:sectPr><w:headerReference w:type="first" r:id="rIdH"/></w:sectPr></w:pPr></w:p>"#),
        ("body-level sectPr w:type=even", r#"<w:p/><w:sectPr><w:headerReference w:type="even" r:id="rIdH"/></w:sectPr>"#),
    ];
    for (label, body) in active_cases {
        let doc = header_doc_with_body(body, &hdr_xml);
        assert_struct_text_child_error(&validate(&doc), "word/header1.xml", label);
    }

    let inactive_cases = [
        ("sectPr moved under w:p/w:r", r#"<w:p><w:r><w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr></w:r></w:p>"#),
        ("body-level sectPr w:type=bogus", r#"<w:p/><w:sectPr><w:headerReference w:type="bogus" r:id="rIdH"/></w:sectPr>"#),
        ("body-level sectPr missing w:type", r#"<w:p/><w:sectPr><w:headerReference r:id="rIdH"/></w:sectPr>"#),
    ];
    for (label, body) in inactive_cases {
        let doc = header_doc_with_body(body, &hdr_xml);
        assert_struct_text_child_interim_warning(&validate(&doc), "word/header1.xml", label);
    }
}

/// Round-4 Finding 3 paired regression (header): when a header part's only qualifying
/// `w:headerReference` sits inside a leading `mc:Fallback`, an affected `w:t` defect withholds to
/// `Incomplete` (not `Pass` + Warning); resolved `Choice` / unselected `Fallback` branches and clean
/// header controls behave normally.
fn check_struct_text_child_header_leading_fallback_ref() {
    let defect_hdr = format!(r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}"><w:p><w:r><w:t>Hdr<br/>2</w:t></w:r></w:p></w:hdr>"#);
    let clean_hdr = format!(r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}"><w:p><w:r><w:t>Hdr2</w:t></w:r></w:p></w:hdr>"#);

    let selected_body = format!(
        r#"<w:p/><mc:AlternateContent xmlns:w14="{W14_NS}"><mc:Choice Requires="w14"><w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr></mc:Choice><mc:Fallback/></mc:AlternateContent>"#
    );
    assert_struct_text_child_error(
        &validate(&header_doc_with_body(&selected_body, &defect_hdr)),
        "word/header1.xml",
        "header ref in selected Choice",
    );

    let leading_fb_body = r#"<w:p/><mc:AlternateContent><mc:Fallback><w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr></mc:Fallback></mc:AlternateContent>"#;
    assert_struct_text_child_withheld(
        &validate(&header_doc_with_body(leading_fb_body, &defect_hdr)),
        "header ref in choice-less leading Fallback",
        Some("#8848"),
    );

    let unselected_fb_body = format!(
        r#"<w:p/><mc:AlternateContent xmlns:w14="{W14_NS}"><mc:Choice Requires="w14"><w:p/></mc:Choice><mc:Fallback><w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr></mc:Fallback></mc:AlternateContent>"#
    );
    assert_struct_text_child_interim_warning(
        &validate(&header_doc_with_body(&unselected_fb_body, &defect_hdr)),
        "word/header1.xml",
        "header ref in unselected Fallback",
    );

    let clean_report = validate(&header_doc_with_body(leading_fb_body, &clean_hdr));
    assert_eq!(clean_report.verdict, Verdict::Pass, "clean header in leading Fallback: {:?}", clean_report.findings);
    assert!(clean_report.findings.is_empty(), "{:?}", clean_report.findings);
}

/// Round-4 Finding 3 paired regression (chart): when a chart part's only qualifying `<c:chart>`
/// reference sits inside a leading `mc:Fallback`, an affected chart-title `a:t` defect withholds
/// to `Incomplete` (not `Pass` + Warning); resolved branches and clean chart controls behave normally.
fn check_struct_text_child_chart_leading_fallback_ref() {
    let chart_para = chart_drawing_para_with_uri("http://schemas.openxmlformats.org/drawingml/2006/chart");
    let defect_ap = "<a:p><a:r><a:t>Title<br/>2</a:t></a:r></a:p>";
    let clean_ap = "<a:p><a:r><a:t>Title2</a:t></a:r></a:p>";

    let mut selected = chart_doc_with_ap(defect_ap);
    selected.set_document(&format!(
        r#"<mc:AlternateContent xmlns:w14="{W14_NS}"><mc:Choice Requires="w14">{chart_para}</mc:Choice><mc:Fallback/></mc:AlternateContent>"#
    ));
    assert_struct_text_child_error(&validate(&selected), "word/charts/chart1.xml", "chart ref in selected Choice");

    let mut leading_fb = chart_doc_with_ap(defect_ap);
    leading_fb.set_document(&format!(r#"<mc:AlternateContent><mc:Fallback>{chart_para}</mc:Fallback></mc:AlternateContent>"#));
    assert_struct_text_child_withheld(&validate(&leading_fb), "chart ref in choice-less leading Fallback", Some("#8848"));

    let mut unselected_fb = chart_doc_with_ap(defect_ap);
    unselected_fb.set_document(&format!(
        r#"<mc:AlternateContent xmlns:w14="{W14_NS}"><mc:Choice Requires="w14"><w:p/></mc:Choice><mc:Fallback>{chart_para}</mc:Fallback></mc:AlternateContent>"#
    ));
    assert_struct_text_child_interim_warning(&validate(&unselected_fb), "word/charts/chart1.xml", "chart ref in unselected Fallback");

    let mut clean_fb = chart_doc_with_ap(clean_ap);
    clean_fb.set_document(&format!(r#"<mc:AlternateContent><mc:Fallback>{chart_para}</mc:Fallback></mc:AlternateContent>"#));
    let clean_report = validate(&clean_fb);
    assert_eq!(clean_report.verdict, Verdict::Pass, "clean chart in leading Fallback: {:?}", clean_report.findings);
    assert!(clean_report.findings.is_empty(), "{:?}", clean_report.findings);
}

/// Round-4 Finding 3 paired regression: header and chart defects whose only qualifying reference
/// sits inside a leading `mc:Fallback` withhold to `Incomplete` instead of passing with an interim
/// Warning.
#[test]
fn struct_text_child_carrier_ref_in_leading_fallback_withholds() {
    check_struct_text_child_header_leading_fallback_ref();
    check_struct_text_child_chart_leading_fallback_ref();
}

/// Condition 3: a text container inside an `a:ext` payload subtree (`V9` / `F40` confound) NEVER
/// Errors — it withholds to `Incomplete` with zero findings across all four containers, while a
/// benign `a:ext` without an element child inside its text container stays clean.
#[test]
fn struct_text_child_a_ext_withholds_to_incomplete() {
    let wrap_a_ext = |inner: &str| {
        format!(
            concat!(
                r#"<w:p><w:r><w:drawing><wp:inline>"#,
                r#"<wp:extent cx="914400" cy="370840"/>"#,
                r#"<wp:docPr id="1" name="Ext 1"><a:extLst xmlns:a="{A_NS}">"#,
                r#"<a:ext uri="{{00000000-0000-0000-0000-000000000000}}">{inner}</a:ext>"#,
                r#"</a:extLst></wp:docPr>"#,
                r#"<a:graphic xmlns:a="{A_NS}"><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table">"#,
                r#"<a:tbl><a:tblGrid><a:gridCol w="914400"/></a:tblGrid>"#,
                r#"<a:tr h="370840"><a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p/></a:txBody></a:tc></a:tr>"#,
                r#"</a:tbl></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#,
            ),
            A_NS = A_NS,
            inner = inner,
        )
    };
    let cases = [
        ("V9 w:t in a:ext", "<w:t>a<br/>b</w:t>"),
        ("w:instrText in a:ext", "<w:instrText>PAGE<br/></w:instrText>"),
        ("w:delText in a:ext", r#"<w:del w:id="1" w:author="A"><w:r><w:delText>old<br/>x</w:delText></w:r></w:del>"#),
        ("a:t in a:ext", "<a:p><a:r><a:t>hi<br/>there</a:t></a:r></a:p>"),
    ];
    for (label, inner) in cases {
        let mut d = Doc::minimal();
        d.set_document(&wrap_a_ext(inner));
        let report = validate(&d);
        assert_struct_text_child_withheld(&report, label, Some("#8848"));
    }

    // Benign `a:ext` without an element child inside `w:t` passes clean.
    let mut clean_ext = Doc::minimal();
    clean_ext.set_document(&wrap_a_ext("<w:t>ab</w:t>"));
    let clean = validate(&clean_ext);
    assert_eq!(clean.verdict, Verdict::Pass, "benign a:ext: {:?}", clean.findings);
    assert!(clean.findings.is_empty(), "benign a:ext: {:?}", clean.findings);
}

/// Measured OPENS rows (V1, V2, V10, V11), near-misses, and unmeasured sibling containers:
/// every case must pass with `Verdict::Pass` and zero findings.
#[test]
fn struct_text_child_measured_opens_and_near_misses_stay_clean() {
    let at_near_miss = drawing_table_with_ap("<a:p><a:r><a:t>&lt;br/&gt;</a:t></a:r><a:br/><a:r><a:t>next</a:t></a:r></a:p>");
    let default_wml_br = format!(r#"<w:p><w:r><t xmlns="{W_NS}">Line 1<br/>Line 2</t></w:r></w:p>"#);
    let owed_siblings = format!(
        concat!(
            r#"<w:p><m:oMath xmlns:m="{M_NS}"><m:r><m:t>x<br/>y</m:t></m:r></m:oMath></w:p>"#,
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"><w:fldData>a<br/>b</w:fldData></w:fldChar></w:r>"#,
            r#"<w:del w:id="1" w:author="A"><w:r><w:delInstrText>a<br/>b</w:delInstrText></w:r></w:del>"#,
            r#"<w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
        ),
        M_NS = M_NS,
    );
    let clean_bodies = [
        ("V1 w:t with WML <w:br/> child", "<w:p><w:r><w:t>Line 1<w:br/>Line 2</w:t></w:r></w:p>"),
        ("V2 w:t with WML <w:tab/> child", "<w:p><w:r><w:t>Col 1<w:tab/>Col 2</w:t></w:r></w:p>"),
        ("default-ns WML <t> with inherited WML <br/>", default_wml_br.as_str()),
        ("escaped br in w:t", "<w:p><w:r><w:t>Hello &lt;br /&gt; &#60;span&#62;world&#60;/span&#62;</w:t></w:r></w:p>"),
        ("cdata and comment in w:t", "<w:p><w:r><w:t><![CDATA[<br/>]]>ok<!-- <br/> --></w:t></w:r></w:p>"),
        ("sibling w:br and w:tab in run", "<w:p><w:r><w:t>Line 1</w:t><w:br/><w:tab/><w:cr/><w:t>Line 2</w:t></w:r></w:p>"),
        ("empty w:t followed by sibling w:br", "<w:p><w:r><w:t/><w:br/><w:t>After</w:t></w:r></w:p>"),
        (
            "escaped markup in instrText and delText",
            concat!(
                r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r>"#,
                r#"<w:r><w:instrText> SET a "&lt;br/&gt;" </w:instrText></w:r>"#,
                r#"<w:r><w:fldChar w:fldCharType="end"/></w:r>"#,
                r#"<w:del w:id="1" w:author="A"><w:r><w:delText>&lt;br/&gt;</w:delText><w:br/><w:delText>more</w:delText></w:r></w:del></w:p>"#,
            ),
        ),
        ("a:br sibling of a:r and escaped text in a:t", at_near_miss.as_str()),
        ("foreign-namespace and unnamespaced t", r#"<w:p><x:t xmlns:x="http://example.invalid/custom"><br/></x:t><t><br/></t></w:p>"#),
        ("measurement-owed siblings m:t, w:fldData, w:delInstrText stay out of Error set", owed_siblings.as_str()),
    ];
    for (label, body) in clean_bodies {
        let mut d = Doc::minimal();
        d.set_document(body);
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Pass, "{label}: {:?}", report.findings);
        assert!(report.findings.is_empty(), "{label}: {:?}", report.findings);
    }

    // Measurement-owed `c:v` in a referenced chart also stays out of the Error set.
    let mut cv_chart = chart_doc_with_ap("<a:p><a:r><a:t>Title</a:t></a:r></a:p>");
    let cv_xml = chart_space_with_ap("<a:p><a:r><a:t>Title</a:t></a:r></a:p>").replace("<c:v>A</c:v>", "<c:v>A<br/>B</c:v>");
    cv_chart.set("word/charts/chart1.xml", cv_xml);
    let cv_report = validate(&cv_chart);
    assert_eq!(cv_report.verdict, Verdict::Pass, "owed c:v: {:?}", cv_report.findings);
    assert!(cv_report.findings.is_empty(), "owed c:v: {:?}", cv_report.findings);
}

/// Namespace resolution, nesting, orphan parts (V10 — even with header/chart content-type
/// overrides), and non-consumed payload parts.
#[test]
fn struct_text_child_namespaces_and_orphan_part_reachability() {
    // Nested descendants report once at the direct element child of `w:t`, not for grandchildren.
    let mut d = Doc::minimal();
    d.set_document("<w:p><w:r><w:t>a<span><b>deep</b></span>c</w:t></w:r></w:p>");
    let nested = validate(&d);
    assert_eq!(nested.verdict, Verdict::Fail, "{:?}", nested.findings);
    assert_finding(&nested, "STRUCT-TEXT-CHILD", Some("word/document.xml"));
    assert_eq!(nested.findings.len(), 1, "{:?}", nested.findings);

    // Default-namespace `<t>` bound to WML with a no-namespace `<br xmlns=""/>` child fires Error.
    d.set_document(&format!(r#"<w:p><w:r><t xmlns="{W_NS}">a<br xmlns=""/>b</t></w:r></w:p>"#));
    let default_ns = validate(&d);
    assert_eq!(default_ns.verdict, Verdict::Fail, "{:?}", default_ns.findings);
    let default_finding = assert_finding(&default_ns, "STRUCT-TEXT-CHILD", Some("word/document.xml"));
    assert_eq!(default_finding.severity, Severity::Error);
    assert_eq!(default_finding.evidence, Evidence::Observed);
    assert_eq!(default_ns.findings.len(), 1, "{:?}", default_ns.findings);

    // Renamed prefix bound to WML URI: non-WML child fires Error; renamed WML child is exempt.
    d.set_document(&format!(r#"<w:p><w:r><p:t xmlns:p="{W_NS}">a<br/>b</p:t></w:r></w:p>"#));
    let renamed = validate(&d);
    assert_eq!(renamed.verdict, Verdict::Fail, "{:?}", renamed.findings);
    let renamed_finding = assert_finding(&renamed, "STRUCT-TEXT-CHILD", Some("word/document.xml"));
    assert_eq!(renamed_finding.severity, Severity::Error);
    assert_eq!(renamed_finding.evidence, Evidence::Observed);
    assert_eq!(renamed.findings.len(), 1, "{:?}", renamed.findings);

    d.set_document(&format!(r#"<w:p><w:r><p:t xmlns:p="{W_NS}">a<p:br/>b</p:t></w:r></w:p>"#));
    let renamed_wml = validate(&d);
    assert_eq!(renamed_wml.verdict, Verdict::Pass, "{:?}", renamed_wml.findings);
    assert!(renamed_wml.findings.is_empty(), "{:?}", renamed_wml.findings);

    // Conventional prefixes (`w:`, `a:`) rebound to a foreign URI must NOT fire.
    d.set_document(
        r#"<w:p><w:r><w:t xmlns:w="http://example.invalid/foreign">a<br/>b</w:t></w:r><w:r><a:t xmlns:a="http://example.invalid/foreign">a<br/>b</a:t></w:r></w:p>"#,
    );
    let foreign = validate(&d);
    assert_eq!(foreign.verdict, Verdict::Pass, "{:?}", foreign.findings);
    assert!(foreign.findings.is_empty(), "{:?}", foreign.findings);

    // V10: an ORPHAN (never-referenced) header part earns NO finding even with a header
    // content-type override in `[Content_Types].xml` — consumption requires relationship reachability.
    let mut orphan_hdr = Doc::minimal();
    orphan_hdr.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header2.xml", CT_HEADER)]));
    orphan_hdr
        .set("word/header2.xml", format!(r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}"><w:p><w:r><w:t>Orphan<br/>2</w:t></w:r></w:p></w:hdr>"#));
    let orphan_report = validate(&orphan_hdr);
    assert_eq!(orphan_report.verdict, Verdict::Pass, "V10 orphan header: {:?}", orphan_report.findings);
    assert!(orphan_report.findings.is_empty(), "V10 orphan header: {:?}", orphan_report.findings);

    // V10 (chart variant): an orphan chart part with CT_CHART override earns no finding.
    let mut orphan_chart = Doc::minimal();
    orphan_chart.set("[Content_Types].xml", content_types_xml(&[], &[("/word/charts/chart9.xml", CT_CHART)]));
    orphan_chart.set("word/charts/chart9.xml", chart_space_with_ap("<a:p><a:r><a:t>Orphan<br/>2</a:t></a:r></a:p>"));
    let orphan_chart_report = validate(&orphan_chart);
    assert_eq!(orphan_chart_report.verdict, Verdict::Pass, "orphan chart: {:?}", orphan_chart_report.findings);
    assert!(orphan_chart_report.findings.is_empty(), "orphan chart: {:?}", orphan_chart_report.findings);

    // Unreferenced `application/xml` payload part carrying a `w:t` element must NOT fire.
    let mut payload = Doc::minimal();
    payload.set("word/payload.xml", format!(r#"<?xml version="1.0"?><payload xmlns:w="{W_NS}"><w:t>a<br/>b</w:t></payload>"#));
    let payload_report = validate(&payload);
    assert_eq!(payload_report.verdict, Verdict::Pass, "{:?}", payload_report.findings);
    assert!(payload_report.findings.is_empty(), "{:?}", payload_report.findings);

    // Closure N4: a non-consumed (orphan) part skips STRUCT-TEXT-CHILD MCE bookkeeping entirely
    // (no STRUCT-TEXT-CHILD finding and no STRUCT-TEXT-CHILD withheld note even on unresolved MCE).
    let mut orphan_mce = Doc::minimal();
    orphan_mce.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header3.xml", CT_HEADER)]));
    orphan_mce.set(
        "word/header3.xml",
        format!(r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}" xmlns:mc="{MC_NS}"><w:p><w:r><u:t xmlns:u="&ns;"><br/></u:t></w:r></w:p></w:hdr>"#),
    );
    let orphan_mce_report = validate(&orphan_mce);
    assert_eq!(orphan_mce_report.verdict, Verdict::Pass, "orphan MCE: {:?}", orphan_mce_report);
    assert!(orphan_mce_report.findings.is_empty(), "{:?}", orphan_mce_report.findings);
    assert!(
        !orphan_mce_report.coverage_notes.iter().any(|n| n.contains("STRUCT-TEXT-CHILD")),
        "orphan part should not run STRUCT-TEXT-CHILD MCE bookkeeping: {:?}",
        orphan_mce_report.coverage_notes
    );
}

/// Closure N3 (unresolved entity in namespace declaration): unresolved parent `<u:t>`, unresolved
/// child `<u:br/>` inside `<w:t>` (could be exempt WML or foreign), and unresolved ancestor under
/// active `mc:Ignorable` all withhold `STRUCT-TEXT-CHILD` and mark `Verdict::Incomplete` with zero
/// findings, while text-only controls pass clean.
#[test]
fn struct_text_child_unresolved_namespace_is_withheld() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:r><u:t xmlns:u="&ns;"><br/></u:t></w:r></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}, notes: {:?}", report.findings, report.coverage_notes);
    assert!(report.findings.is_empty(), "{:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("STRUCT-TEXT-CHILD")),
        "expected withheld coverage note for STRUCT-TEXT-CHILD; notes: {:?}",
        report.coverage_notes
    );

    // Control: the same unresolved `<u:t>` with text content only neither fires nor withholds.
    d.set_document(r#"<w:p><w:r><u:t xmlns:u="&ns;">text only</u:t></w:r></w:p>"#);
    let clean = validate(&d);
    assert_eq!(clean.verdict, Verdict::Pass, "findings: {:?}, notes: {:?}", clean.findings, clean.coverage_notes);
    assert!(clean.findings.is_empty(), "{:?}", clean.findings);

    // Condition 4: entity-obscured child namespaces withhold to Incomplete UNIFORMLY across all
    // four containers (`w:t`, `w:instrText`, `w:delText`, `a:t`).
    let entity_child_cases = [
        ("w:t prefixed entity child", r#"<w:p><w:r><w:t>a<u:br xmlns:u="&ns;"/>b</w:t></w:r></w:p>"#),
        ("w:t default-ns entity child", r#"<w:p><w:r><w:t>a<br xmlns="&ns;"/>b</w:t></w:r></w:p>"#),
        (
            "w:instrText entity child",
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText>PAGE <u:br xmlns:u="&ns;"/></w:instrText></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
        ),
        (
            "w:delText entity child",
            r#"<w:p><w:del w:id="1" w:author="A"><w:r><w:delText>old<u:br xmlns:u="&ns;"/>text</w:delText></w:r></w:del></w:p>"#,
        ),
        ("a:t entity child in drawing table", &drawing_table_with_ap(r#"<a:p><a:r><a:t>hi<u:br xmlns:u="&ns;"/>there</a:t></a:r></a:p>"#)),
    ];
    for (label, body) in entity_child_cases {
        d.set_document(body);
        let withheld = validate(&d);
        assert_struct_text_child_withheld(&withheld, label, None);
    }

    // `a:t` entity-obscured child in an active chart part also withholds to Incomplete.
    let chart_entity = chart_doc_with_ap(r#"<a:p><a:r><a:t>Title<u:br xmlns:u="&ns;"/>2</a:t></a:r></a:p>"#);
    let chart_entity_report = validate(&chart_entity);
    assert_struct_text_child_withheld(&chart_entity_report, "a:t entity child in chart", None);

    // Unresolved wrapper under active `mc:Ignorable="ext"` could match `ext` -> Incomplete.
    d.set(
        "word/document.xml",
        format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<w:document xmlns:w="{W_NS}" xmlns:mc="{MC_NS}" xmlns:ext="http://example.invalid/ext" mc:Ignorable="ext">"#,
                r#"<w:body><u:box xmlns:u="&ns;"><w:p><w:r><w:t>a<br/>b</w:t></w:r></w:p></u:box></w:body></w:document>"#,
            ),
            W_NS = W_NS,
            MC_NS = MC_NS,
        ),
    );
    let unresolved_ign = validate(&d);
    assert_eq!(unresolved_ign.verdict, Verdict::Incomplete, "{:?}", unresolved_ign);
    assert!(unresolved_ign.findings.is_empty(), "{:?}", unresolved_ign.findings);
    assert!(unresolved_ign.coverage_notes.iter().any(|n| n.contains("STRUCT-TEXT-CHILD")), "{:?}", unresolved_ign.coverage_notes);
}

/// CR1 finding 6: entity-obscured namespaces in header, chart, or DrawingML table carrier paths
/// whose local name and rest of ancestry still fit must withhold potentially measured candidates to
/// `Incomplete`, while known-foreign namespaces at the same positions stay inactive (interim
/// `Warning`) and interim-only candidates still emit their `Warning`.
#[test]
fn struct_text_child_obscured_carrier_paths_withhold_while_foreign_stays_interim() {
    let make_header_doc = |doc_body: &str, hdr_xml: String| {
        let mut h = Doc::minimal();
        h.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
        h.set_doc_rels(
            r#"<Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#,
        );
        h.set("word/header1.xml", hdr_xml);
        h.set_document(doc_body);
        h
    };
    let defective_hdr = format!(r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}"><w:p><w:r><w:t>Hdr<br/>2</w:t></w:r></w:p></w:hdr>"#);

    // Header carrier path: obscured sectPr / pPr / headerReference -> withheld; known foreign -> interim Warning.
    for (label, obscured_body, foreign_body) in [
        (
            "body-level sectPr",
            r#"<w:p/><u:sectPr xmlns:u="&ns;"><w:headerReference w:type="default" r:id="rIdH"/></u:sectPr>"#,
            r#"<w:p/><x:sectPr xmlns:x="http://example.invalid/x"><w:headerReference w:type="default" r:id="rIdH"/></x:sectPr>"#,
        ),
        (
            "paragraph-level pPr",
            r#"<w:p><u:pPr xmlns:u="&ns;"><w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr></u:pPr></w:p>"#,
            r#"<w:p><x:pPr xmlns:x="http://example.invalid/x"><w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr></x:pPr></w:p>"#,
        ),
        (
            "headerReference element",
            r#"<w:p/><w:sectPr><u:headerReference xmlns:u="&ns;" w:type="default" r:id="rIdH"/></w:sectPr>"#,
            r#"<w:p/><w:sectPr><x:headerReference xmlns:x="http://example.invalid/x" w:type="default" r:id="rIdH"/></w:sectPr>"#,
        ),
    ] {
        let obscured = validate(&make_header_doc(obscured_body, defective_hdr.clone()));
        assert_struct_text_child_withheld(&obscured, &format!("obscured {label}"), None);

        let foreign = validate(&make_header_doc(foreign_body, defective_hdr.clone()));
        assert_struct_text_child_interim_warning(&foreign, "word/header1.xml", &format!("known-foreign {label}"));
    }

    // Interim-only candidate (w:t with resolved foreign child) in a header whose sectPr is
    // entity-obscured still emits interim Warning (withholding applies only to would-Error cells).
    let interim_only_hdr = format!(
        r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}"><w:p><w:r><w:t>Hdr<f:tag xmlns:f="http://example.invalid/f"/>2</w:t></w:r></w:p></w:hdr>"#
    );
    let interim_obscured = validate(&make_header_doc(
        r#"<w:p/><u:sectPr xmlns:u="&ns;"><w:headerReference w:type="default" r:id="rIdH"/></u:sectPr>"#,
        interim_only_hdr,
    ));
    assert_struct_text_child_interim_warning(&interim_obscured, "word/header1.xml", "interim-only candidate under obscured sectPr");

    // Obscured header root `<u:hdr>` under active headerReference -> withheld; known-foreign `<x:hdr>` -> interim Warning.
    let active_hdr_body = r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr>"#;
    let obscured_hdr_root = validate(&make_header_doc(
        active_hdr_body,
        format!(r#"<?xml version="1.0"?><u:hdr xmlns:u="&ns;" xmlns:w="{W_NS}"><w:p><w:r><w:t>Hdr<br/>2</w:t></w:r></w:p></u:hdr>"#),
    ));
    assert_struct_text_child_withheld(&obscured_hdr_root, "obscured header root", None);

    let foreign_hdr_root = validate(&make_header_doc(
        active_hdr_body,
        format!(
            r#"<?xml version="1.0"?><x:hdr xmlns:x="http://example.invalid/x" xmlns:w="{W_NS}"><w:p><w:r><w:t>Hdr<br/>2</w:t></w:r></w:p></x:hdr>"#
        ),
    ));
    assert_struct_text_child_interim_warning(&foreign_hdr_root, "word/header1.xml", "known-foreign header root");

    // Chart carrier paths in document.xml: obscured graphicData / @uri / chart -> withheld; known foreign -> interim Warning.
    let make_chart_doc = |doc_body: String, chart_xml: String| {
        let mut c = Doc::minimal();
        c.set("[Content_Types].xml", content_types_xml(&[], &[("/word/charts/chart1.xml", CT_CHART)]));
        c.set_doc_rels(
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="charts/chart1.xml"/>"#,
        );
        c.set_document(&doc_body);
        c.set("word/charts/chart1.xml", chart_xml);
        c
    };
    let defective_chart = chart_space_with_ap("<a:p><a:r><a:t>Title<br/>2</a:t></a:r></a:p>");
    let active_chart_body = chart_drawing_para_with_uri("http://schemas.openxmlformats.org/drawingml/2006/chart");

    for (label, obscured_body, foreign_body) in [
        (
            "chart graphicData element",
            active_chart_body
                .replace(r#"<a:graphicData uri="#, r#"<u:graphicData xmlns:u="&ns;" uri="#)
                .replace("</a:graphicData>", "</u:graphicData>"),
            active_chart_body
                .replace(r#"<a:graphicData uri="#, r#"<x:graphicData xmlns:x="http://example.invalid/x" uri="#)
                .replace("</a:graphicData>", "</x:graphicData>"),
        ),
        ("chart graphicData @uri", chart_drawing_para_with_uri("&ns;"), chart_drawing_para_with_uri("http://example.invalid/other")),
        (
            "c:chart element",
            active_chart_body.replace(r#"<c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart""#, r#"<u:chart xmlns:u="&ns;""#),
            active_chart_body.replace(
                r#"<c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart""#,
                r#"<x:chart xmlns:x="http://example.invalid/x""#,
            ),
        ),
    ] {
        let obscured = validate(&make_chart_doc(obscured_body, defective_chart.clone()));
        assert_struct_text_child_withheld(&obscured, &format!("obscured {label}"), None);

        let foreign = validate(&make_chart_doc(foreign_body, defective_chart.clone()));
        assert_struct_text_child_interim_warning(&foreign, "word/charts/chart1.xml", &format!("known-foreign {label}"));
    }

    // In-chart obscured title ancestor `<u:title>` under active chart -> withheld; known foreign `<x:title>` -> interim Warning.
    let obscured_chart_title = validate(&make_chart_doc(
        active_chart_body.clone(),
        defective_chart.replace("<c:title>", r#"<u:title xmlns:u="&ns;">"#).replace("</c:title>", "</u:title>"),
    ));
    assert_struct_text_child_withheld(&obscured_chart_title, "obscured chart title", None);

    let foreign_chart_title = validate(&make_chart_doc(
        active_chart_body,
        defective_chart.replace("<c:title>", r#"<x:title xmlns:x="http://example.invalid/x">"#).replace("</c:title>", "</x:title>"),
    ));
    assert_struct_text_child_interim_warning(&foreign_chart_title, "word/charts/chart1.xml", "known-foreign chart title");

    // Main-part DrawingML table path: obscured `<u:tbl>` -> withheld; known foreign `<x:tbl>` -> interim Warning.
    let base_table = drawing_table_with_ap("<a:p><a:r><a:t>hi<br/>there</a:t></a:r></a:p>");
    let mut tbl_doc = Doc::minimal();
    tbl_doc.set_document(&base_table.replace("<a:tbl>", r#"<u:tbl xmlns:u="&ns;">"#).replace("</a:tbl>", "</u:tbl>"));
    assert_struct_text_child_withheld(&validate(&tbl_doc), "obscured drawing table", None);

    tbl_doc.set_document(&base_table.replace("<a:tbl>", r#"<x:tbl xmlns:x="http://example.invalid/x">"#).replace("</a:tbl>", "</x:tbl>"));
    assert_struct_text_child_interim_warning(&validate(&tbl_doc), "word/document.xml", "known-foreign drawing table");
}

fn check_struct_text_child_alt_supported_choices(d: &mut Doc) {
    const A15_NS: &str = "http://schemas.microsoft.com/office/drawing/2012/main";

    // Direct mc:AlternateContent inside w:t: supported Choice (`w14`, text only) selected,
    // Fallback (with `<br/>`) definitively unselected -> Pass, zero findings.
    d.set_document(&format!(
        r#"<w:p><w:r><w:t><mc:AlternateContent xmlns:w14="{W14_NS}"><mc:Choice Requires="w14">ok</mc:Choice><mc:Fallback><br/></mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>"#
    ));
    let report = validate(d);
    assert_eq!(report.verdict, Verdict::Pass, "{:?}", report.findings);
    assert!(report.findings.is_empty(), "{:?}", report.findings);

    // Direct mc:AlternateContent inside w:t: supported Choice (`w14`) holds `<br/>` -> Fail.
    d.set_document(&format!(
        r#"<w:p><w:r><w:t><mc:AlternateContent xmlns:w14="{W14_NS}"><mc:Choice Requires="w14"><br/></mc:Choice><mc:Fallback>ok</mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>"#
    ));
    let report = validate(d);
    assert_eq!(report.verdict, Verdict::Fail, "{:?}", report.findings);
    let finding = assert_finding(&report, "STRUCT-TEXT-CHILD", Some("word/document.xml"));
    assert_eq!(finding.severity, Severity::Error);
    assert_eq!(finding.evidence, Evidence::Observed);
    assert_eq!(report.findings.len(), 1, "{:?}", report.findings);

    // Finding 4: `a15` (`http://schemas.microsoft.com/office/drawing/2012/main`) is in the shared
    // Word MCE capability allowlist -> Choice is selected (Fail on defect), Fallback is unselected.
    d.set_document(&format!(
        concat!(
            r#"<w:p><mc:AlternateContent xmlns:a15="{A15_NS}">"#,
            r#"<mc:Choice Requires="a15"><w:r><w:t>a<br/>b</w:t></w:r></mc:Choice>"#,
            r#"<mc:Fallback><w:r><w:t>ok</w:t></w:r></mc:Fallback>"#,
            r#"</mc:AlternateContent></w:p>"#,
        ),
        A15_NS = A15_NS,
    ));
    let a15_fail = validate(d);
    assert_eq!(a15_fail.verdict, Verdict::Fail, "a15 Choice defect: {:?}", a15_fail.findings);
    let a15_finding = assert_finding(&a15_fail, "STRUCT-TEXT-CHILD", Some("word/document.xml"));
    assert_eq!(a15_finding.severity, Severity::Error);
    assert_eq!(a15_finding.evidence, Evidence::Observed);

    d.set_document(&format!(
        concat!(
            r#"<w:p><mc:AlternateContent xmlns:a15="{A15_NS}">"#,
            r#"<mc:Choice Requires="a15"><w:r><w:t>ok</w:t></w:r></mc:Choice>"#,
            r#"<mc:Fallback><w:r><w:t>a<br/>b</w:t></w:r></mc:Fallback>"#,
            r#"</mc:AlternateContent></w:p>"#,
        ),
        A15_NS = A15_NS,
    ));
    let a15_unselected = validate(d);
    assert_eq!(a15_unselected.verdict, Verdict::Pass, "a15 unselected Fallback: {:?}", a15_unselected.findings);
    assert!(a15_unselected.findings.is_empty(), "{:?}", a15_unselected.findings);
}

fn check_struct_text_child_alt_unresolved_and_fallback(d: &mut Doc) {
    // Unlisted `Requires="x"` (`http://example.invalid/future`): selection cannot be determined,
    // so never guess — withhold and record Incomplete whether the defect is in Choice or Fallback.
    d.set_document(
        r#"<w:p><w:r><w:t><mc:AlternateContent xmlns:x="http://example.invalid/future"><mc:Choice Requires="x"><br/></mc:Choice><mc:Fallback>ok</mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>"#,
    );
    let unlisted_choice = validate(d);
    assert_eq!(unlisted_choice.verdict, Verdict::Incomplete, "{:?}", unlisted_choice);
    assert!(unlisted_choice.findings.is_empty(), "{:?}", unlisted_choice.findings);
    assert!(unlisted_choice.coverage_notes.iter().any(|n| n.contains("STRUCT-TEXT-CHILD")), "{:?}", unlisted_choice.coverage_notes);

    d.set_document(
        r#"<w:p><w:r><w:t><mc:AlternateContent xmlns:x="http://example.invalid/future"><mc:Choice Requires="x">ok</mc:Choice><mc:Fallback><br/></mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>"#,
    );
    let unlisted_fallback = validate(d);
    assert_eq!(unlisted_fallback.verdict, Verdict::Incomplete, "{:?}", unlisted_fallback);
    assert!(unlisted_fallback.findings.is_empty(), "{:?}", unlisted_fallback.findings);
    assert!(unlisted_fallback.coverage_notes.iter().any(|n| n.contains("STRUCT-TEXT-CHILD")), "{:?}", unlisted_fallback.coverage_notes);

    // Condition 5: leading-`mc:Fallback` blocks (choice-less Fallback or Fallback before Choice)
    // bail out to Incomplete for affected scope instead of resolving (replaced when #8848 lands).
    let leading_fallback_cases = [
        (
            "choice-less leading Fallback wrapping run",
            r#"<w:p><mc:AlternateContent><mc:Fallback><w:r><w:t>a<br/>b</w:t></w:r></mc:Fallback></mc:AlternateContent></w:p>"#,
        ),
        (
            "choice-less leading Fallback inside w:t",
            r#"<w:p><w:r><w:t><mc:AlternateContent><mc:Fallback><br/></mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>"#,
        ),
        (
            "Fallback-first defect in Fallback",
            &format!(
                r#"<w:p><mc:AlternateContent xmlns:w14="{W14_NS}"><mc:Fallback><w:r><w:t>a<br/>b</w:t></w:r></mc:Fallback><mc:Choice Requires="w14"><w:r><w:t>ok</w:t></w:r></mc:Choice></mc:AlternateContent></w:p>"#
            ),
        ),
        (
            "Fallback-first defect in subsequent Choice",
            &format!(
                r#"<w:p><mc:AlternateContent xmlns:w14="{W14_NS}"><mc:Fallback><w:r><w:t>ok</w:t></w:r></mc:Fallback><mc:Choice Requires="w14"><w:r><w:t>a<br/>b</w:t></w:r></mc:Choice></mc:AlternateContent></w:p>"#
            ),
        ),
    ];
    for (label, body) in leading_fallback_cases {
        d.set_document(body);
        let report = validate(d);
        assert_struct_text_child_withheld(&report, label, Some("#8848"));
    }

    // Control: leading `mc:Fallback` with clean text stays Pass with zero findings.
    d.set_document(r#"<w:p><mc:AlternateContent><mc:Fallback><w:r><w:t>clean</w:t></w:r></mc:Fallback></mc:AlternateContent></w:p>"#);
    let clean_fallback = validate(d);
    assert_eq!(clean_fallback.verdict, Verdict::Pass, "clean leading Fallback: {:?}", clean_fallback.findings);
    assert!(clean_fallback.findings.is_empty(), "{:?}", clean_fallback.findings);

    // Closure N3: unresolved entity in `xmlns:u="&ns;"` referenced by `Requires="u"` withholds
    // and marks Incomplete for both `w:t` and `w:instrText` (no interim Warning path).
    d.set_document(
        r#"<w:p><w:r><w:t><mc:AlternateContent xmlns:u="&ns;"><mc:Choice Requires="u"><br/></mc:Choice><mc:Fallback>ok</mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>"#,
    );
    let report = validate(d);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}, notes: {:?}", report.findings, report.coverage_notes);
    assert!(report.findings.is_empty(), "{:?}", report.findings);
    assert!(report.coverage_notes.iter().any(|n| n.contains("STRUCT-TEXT-CHILD")), "{:?}", report.coverage_notes);

    d.set_document(concat!(
        r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r>"#,
        r#"<w:r><w:instrText><mc:AlternateContent xmlns:u="&ns;"><mc:Choice Requires="u"><br/></mc:Choice><mc:Fallback>PAGE</mc:Fallback></mc:AlternateContent></w:instrText></w:r>"#,
        r#"<w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
    ));
    let instr_unresolved = validate(d);
    assert_eq!(instr_unresolved.verdict, Verdict::Incomplete, "{:?}", instr_unresolved);
    assert!(instr_unresolved.findings.is_empty(), "{:?}", instr_unresolved.findings);
    assert!(instr_unresolved.coverage_notes.iter().any(|n| n.contains("STRUCT-TEXT-CHILD")), "{:?}", instr_unresolved.coverage_notes);
}

fn check_struct_text_child_alt_wrapped_runs(d: &mut Doc) {
    // AlternateContent wrapping runs: defect in selected `w14` Choice fires; defect in unselected
    // Fallback stays clean.
    d.set_document(&format!(
        concat!(
            r#"<w:p><mc:AlternateContent xmlns:w14="{W14_NS}">"#,
            r#"<mc:Choice Requires="w14"><w:r><w:t>a<br/>b</w:t></w:r></mc:Choice>"#,
            r#"<mc:Fallback><w:r><w:t>ok</w:t></w:r></mc:Fallback>"#,
            r#"</mc:AlternateContent></w:p>"#,
        ),
        W14_NS = W14_NS,
    ));
    let report = validate(d);
    assert_eq!(report.verdict, Verdict::Fail, "{:?}", report.findings);
    let finding = assert_finding(&report, "STRUCT-TEXT-CHILD", Some("word/document.xml"));
    assert_eq!(finding.severity, Severity::Error);
    assert_eq!(finding.evidence, Evidence::Observed);

    d.set_document(&format!(
        concat!(
            r#"<w:p><mc:AlternateContent xmlns:w14="{W14_NS}">"#,
            r#"<mc:Choice Requires="w14"><w:r><w:t>ok</w:t></w:r></mc:Choice>"#,
            r#"<mc:Fallback><w:r><w:t>a<br/>b</w:t></w:r></mc:Fallback>"#,
            r#"</mc:AlternateContent></w:p>"#,
        ),
        W14_NS = W14_NS,
    ));
    let report = validate(d);
    assert_eq!(report.verdict, Verdict::Pass, "{:?}", report.findings);
    assert!(report.findings.is_empty(), "{:?}", report.findings);
}

/// Closure N2, N3, and finding 4 (`mc:AlternateContent` branch selection reusing `DML-COORDINATE`'s
/// `mc:Requires` allowlist incl. `drawing/2012/main` (`a15`)):
/// - supported `Choice` (`w14`, `a15`) is selected and subsequent `Fallback` is definitively unselected;
/// - choice-less `Fallback` is selected on block close;
/// - unlisted `Requires`, Fallback-first (`Fallback` before `Choice`), or unresolved entity in a
///   namespace declaration cannot be determined -> withhold and mark `Incomplete`, never guess.
#[test]
fn struct_text_child_alternate_content_selected_vs_unselected() {
    let mut d = Doc::minimal();
    check_struct_text_child_alt_supported_choices(&mut d);
    check_struct_text_child_alt_unresolved_and_fallback(&mut d);
    check_struct_text_child_alt_wrapped_runs(&mut d);
}

fn check_struct_text_child_ignorable_v11(d: &mut Doc) {
    // V11: ignorable direct child inside `w:t` and ignorable ancestor subtree wrapping a run with
    // a defect both stay clean (`Verdict::Pass`, zero findings).
    d.set(
        "word/document.xml",
        format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<w:document xmlns:w="{W_NS}" xmlns:mc="{MC_NS}" xmlns:ext="http://example.invalid/ext" mc:Ignorable="ext">"#,
                r#"<w:body>"#,
                r#"<w:p><w:r><w:t>Hello<ext:hint/>world</w:t></w:r></w:p>"#,
                r#"<ext:box><w:p><w:r><w:t>Ignored<br/>subtree</w:t></w:r></w:p></ext:box>"#,
                r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r>"#,
                r#"<w:r><w:instrText>PAGE<ext:hint/></w:instrText></w:r>"#,
                r#"<w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
                r#"</w:body></w:document>"#,
            ),
            W_NS = W_NS,
            MC_NS = MC_NS,
        ),
    );
    let report = validate(d);
    assert_eq!(report.verdict, Verdict::Pass, "V11: {:?}", report.findings);
    assert!(report.findings.is_empty(), "V11: {:?}", report.findings);

    // V11 in a referenced header part also stays clean.
    let mut h = Doc::minimal();
    h.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
    add_header(&mut h);
    h.set(
        "word/header1.xml",
        format!(
            r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}" xmlns:mc="{MC_NS}" xmlns:ext="http://example.invalid/ext" mc:Ignorable="ext"><ext:box><w:p><w:r><w:t>Hdr<br/>2</w:t></w:r></w:p></ext:box></w:hdr>"#
        ),
    );
    h.set_doc_rels(
        r#"<Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#,
    );
    h.set_document(r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr>"#);
    let hdr_report = validate(&h);
    assert_eq!(hdr_report.verdict, Verdict::Pass, "{:?}", hdr_report.findings);
    assert!(hdr_report.findings.is_empty(), "{:?}", hdr_report.findings);

    // Control: removing `mc:Ignorable="ext"` makes `<ext:hint/>` inside `w:t` fail at Error / Observed.
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="{W_NS}" xmlns:ext="http://example.invalid/ext"><w:body><w:p><w:r><w:t>Hello<ext:hint/>world</w:t></w:r></w:p></w:body></w:document>"#
        ),
    );
    let control = validate(d);
    assert_eq!(control.verdict, Verdict::Fail, "{:?}", control.findings);
    let finding = assert_finding(&control, "STRUCT-TEXT-CHILD", Some("word/document.xml"));
    assert_eq!(finding.severity, Severity::Error);
    assert_eq!(finding.evidence, Evidence::Observed);
}

fn check_struct_text_child_process_content(d: &mut Doc) {
    // Closure N1 (`mc:ProcessContent`): an ignorable container named in `mc:ProcessContent` is
    // unwrapped instead of discarded, so a defect inside its subtree fails at Error / Observed.
    for (label, pc_attr, elem) in [
        ("exact ProcessContent", r#"mc:ProcessContent="ext:wrap""#, "ext:wrap"),
        ("wildcard ProcessContent", r#"mc:ProcessContent="ext:*""#, "ext:anything"),
    ] {
        d.set(
            "word/document.xml",
            format!(
                concat!(
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                    r#"<w:document xmlns:w="{W_NS}" xmlns:mc="{MC_NS}" xmlns:ext="http://example.invalid/ext" mc:Ignorable="ext" {pc_attr}>"#,
                    r#"<w:body><{elem}><w:p><w:r><w:t>a<br/>b</w:t></w:r></w:p></{elem}></w:body></w:document>"#,
                ),
                W_NS = W_NS,
                MC_NS = MC_NS,
                pc_attr = pc_attr,
                elem = elem,
            ),
        );
        let pc_fail = validate(d);
        assert_eq!(pc_fail.verdict, Verdict::Fail, "{label}: {:?}", pc_fail.findings);
        let pc_finding = assert_finding(&pc_fail, "STRUCT-TEXT-CHILD", Some("word/document.xml"));
        assert_eq!(pc_finding.severity, Severity::Error, "{label}");
        assert_eq!(pc_finding.evidence, Evidence::Observed, "{label}");
        assert_eq!(pc_fail.findings.len(), 1, "{label}: {:?}", pc_fail.findings);

        // Cured twin (no `<br/>`) passes clean.
        d.set(
            "word/document.xml",
            format!(
                concat!(
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                    r#"<w:document xmlns:w="{W_NS}" xmlns:mc="{MC_NS}" xmlns:ext="http://example.invalid/ext" mc:Ignorable="ext" {pc_attr}>"#,
                    r#"<w:body><{elem}><w:p><w:r><w:t>ab</w:t></w:r></w:p></{elem}></w:body></w:document>"#,
                ),
                W_NS = W_NS,
                MC_NS = MC_NS,
                pc_attr = pc_attr,
                elem = elem,
            ),
        );
        let pc_clean = validate(d);
        assert_eq!(pc_clean.verdict, Verdict::Pass, "{label} cured: {:?}", pc_clean.findings);
        assert!(pc_clean.findings.is_empty(), "{label} cured: {:?}", pc_clean.findings);
    }

    // Closure N1: `mc:ProcessContent` directly inside `w:t` unwraps the wrapper itself:
    // - text-only or WML `<w:br/>` inside unwrapped wrapper stays clean (`Pass`);
    // - non-WML `<br/>` promoted directly into `w:t` fails at `Error / Observed`.
    d.set(
        "word/document.xml",
        format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<w:document xmlns:w="{W_NS}" xmlns:mc="{MC_NS}" xmlns:ext="http://example.invalid/ext" mc:Ignorable="ext" mc:ProcessContent="ext:wrap">"#,
                r#"<w:body><w:p><w:r><w:t>a<ext:wrap>plain<w:br/>text</ext:wrap>b</w:t></w:r></w:p>"#,
                r#"<ext:other><w:p><w:r><w:t>still<br/>discarded</w:t></w:r></w:p></ext:other></w:body></w:document>"#,
            ),
            W_NS = W_NS,
            MC_NS = MC_NS,
        ),
    );
    let pc_inner_clean = validate(d);
    assert_eq!(pc_inner_clean.verdict, Verdict::Pass, "{:?}", pc_inner_clean.findings);
    assert!(pc_inner_clean.findings.is_empty(), "{:?}", pc_inner_clean.findings);

    d.set(
        "word/document.xml",
        format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<w:document xmlns:w="{W_NS}" xmlns:mc="{MC_NS}" xmlns:ext="http://example.invalid/ext" mc:Ignorable="ext" mc:ProcessContent="ext:wrap">"#,
                r#"<w:body><w:p><w:r><w:t>a<ext:wrap><br/></ext:wrap>b</w:t></w:r></w:p></w:body></w:document>"#,
            ),
            W_NS = W_NS,
            MC_NS = MC_NS,
        ),
    );
    let pc_promoted = validate(d);
    assert_eq!(pc_promoted.verdict, Verdict::Fail, "{:?}", pc_promoted.findings);
    let pc_promoted_finding = assert_finding(&pc_promoted, "STRUCT-TEXT-CHILD", Some("word/document.xml"));
    assert_eq!(pc_promoted_finding.severity, Severity::Error);
    assert_eq!(pc_promoted_finding.evidence, Evidence::Observed);
    assert_eq!(pc_promoted.findings.len(), 1, "{:?}", pc_promoted.findings);

    // Closure N1 + N3: unresolved entity in `xmlns:u="&ns;"` referenced by `mc:ProcessContent`
    // leaves whether `<ext:box>` is discarded or unwrapped unknown -> Incomplete, zero findings.
    d.set(
        "word/document.xml",
        format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<w:document xmlns:w="{W_NS}" xmlns:mc="{MC_NS}" xmlns:ext="http://example.invalid/ext" xmlns:u="&ns;" mc:Ignorable="ext" mc:ProcessContent="u:box">"#,
                r#"<w:body><ext:box><w:p><w:r><w:t>a<br/>b</w:t></w:r></w:p></ext:box></w:body></w:document>"#,
            ),
            W_NS = W_NS,
            MC_NS = MC_NS,
        ),
    );
    let pc_unresolved = validate(d);
    assert_eq!(pc_unresolved.verdict, Verdict::Incomplete, "{:?}", pc_unresolved);
    assert!(pc_unresolved.findings.is_empty(), "{:?}", pc_unresolved.findings);
    assert!(pc_unresolved.coverage_notes.iter().any(|n| n.contains("STRUCT-TEXT-CHILD")), "{:?}", pc_unresolved.coverage_notes);
}

fn check_struct_text_child_ignorable_dedup_and_cap(d: &mut Doc) {
    // Closure N4: repeated `mc:Ignorable="ext"` tokens are deduplicated and do not exhaust the
    // scope cap, so `<ext:box>` is still discarded cleanly (`Pass`).
    let repeated_ign = vec!["ext"; 400].join(" ");
    d.set(
        "word/document.xml",
        format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<w:document xmlns:w="{W_NS}" xmlns:mc="{MC_NS}" xmlns:ext="http://example.invalid/ext" mc:Ignorable="{repeated_ign}">"#,
                r#"<w:body><w:p mc:Ignorable="{repeated_ign}"><ext:box><w:r><w:t>a<br/>b</w:t></w:r></ext:box></w:p></w:body></w:document>"#,
            ),
            W_NS = W_NS,
            MC_NS = MC_NS,
            repeated_ign = repeated_ign,
        ),
    );
    let dedup_report = validate(d);
    assert_eq!(dedup_report.verdict, Verdict::Pass, "dedup ignorable: {:?}", dedup_report);
    assert!(dedup_report.findings.is_empty(), "{:?}", dedup_report.findings);

    // Closure N4: exceeding the distinct `mc:Ignorable` URI cap across nested elements marks the
    // scope uncertain so a non-understood wrapper's defect is withheld (`Incomplete`), never
    // silently dropped or falsely reported.
    let mut cap_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="{W_NS}" xmlns:mc="{MC_NS}"><w:body>"#,
        W_NS = W_NS,
        MC_NS = MC_NS,
    );
    // Use 15 nested wrappers each declaring 20 distinct ignorable prefixes (300 > 256 cap, well
    // within quick-xml's per-element namespace declaration limit).
    for g in 0..15 {
        cap_xml.push_str("<w:sdt");
        let mut pfx_list = Vec::new();
        for j in 0..20 {
            let idx = g * 20 + j;
            cap_xml.push_str(&format!(r#" xmlns:e{idx}="http://example.invalid/cap/{idx}""#));
            pfx_list.push(format!("e{idx}"));
        }
        cap_xml.push_str(&format!(r#" mc:Ignorable="{}"><w:sdtContent>"#, pfx_list.join(" ")));
    }
    // `e299` was beyond the 256-URI cap -> uncertain ignorable disposition -> Incomplete!
    cap_xml.push_str("<e299:box><w:p><w:r><w:t>a<br/>b</w:t></w:r></w:p></e299:box>");
    for _ in 0..15 {
        cap_xml.push_str("</w:sdtContent></w:sdt>");
    }
    cap_xml.push_str("</w:body></w:document>");
    d.set("word/document.xml", cap_xml);
    let cap_report = validate(d);
    assert_eq!(cap_report.verdict, Verdict::Incomplete, "ignorable cap: {:?}", cap_report);
    assert!(cap_report.findings.is_empty(), "{:?}", cap_report.findings);
    assert!(cap_report.coverage_notes.iter().any(|n| n.contains("STRUCT-TEXT-CHILD")), "{:?}", cap_report.coverage_notes);
}

/// Measured OPENS row V11 (`mc:Ignorable` discarded subtree), Closure N1 (`mc:ProcessContent`
/// unwrapping), and Closure N4 (`mc:Ignorable` deduplication and cap).
#[test]
fn struct_text_child_ignorable_process_content_and_cap() {
    let mut d = Doc::minimal();
    check_struct_text_child_ignorable_v11(&mut d);
    check_struct_text_child_process_content(&mut d);
    check_struct_text_child_ignorable_dedup_and_cap(&mut d);
}

/// The Office Math namespace, for the MATH-PLACEMENT fixtures.
const M_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";

/// A document whose main part declares the math namespace, with `body` inside `w:body`.
fn math_doc(body: &str) -> Doc {
    let mut d = Doc::minimal();
    d.set(
        "word/document.xml",
        format!("<?xml version=\"1.0\"?><w:document xmlns:w=\"{W_NS}\" xmlns:m=\"{M_NS}\"><w:body>{body}</w:body></w:document>").into_bytes(),
    );
    d
}

/// How many MATH-PLACEMENT findings a report carries.
fn math_findings(report: &Report) -> usize {
    report.findings.iter().filter(|f| f.rule == "MATH-PLACEMENT").count()
}

/// Valid math placements: an oMath inside a paragraph, and an oMathPara inside a
/// paragraph holding an oMath, are both clean.
#[test]
fn math_placement_valid_controls() {
    let d = math_doc(
        "<w:p><m:oMath><m:r><m:t>a</m:t></m:r></m:oMath></w:p><w:p><m:oMathPara><m:oMath><m:r><m:t>b</m:t></m:r></m:oMath></m:oMathPara></w:p>",
    );
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "MATH-PLACEMENT"));
}

/// An oMath nested inside another oMath (here inside a math run's argument chain)
/// is refused by Word: exactly one finding, Error severity.
#[test]
fn math_placement_nested_omath() {
    let d = math_doc("<w:p><m:oMath><m:r><m:t>a</m:t></m:r><m:oMath/></m:oMath></w:p>");
    let report = validate(&d);
    assert_finding(&report, "MATH-PLACEMENT", Some("word/document.xml"));
    assert_eq!(math_findings(&report), 1, "{:?}", report.findings);
}

/// A stray math island — math content with no oMath ancestor — is reported once,
/// at its root element, not once per descendant. Batch b6: Word for the
/// web tolerated exactly this shape (opened clean, rendered as plain
/// text) while the placement cases drew the corruption banner, so the
/// stray case is a Warning where the others are Errors.
#[test]
fn math_placement_stray_island_reported_once() {
    let d = math_doc("<w:p><m:f><m:num><m:r><m:t>1</m:t></m:r></m:num></m:f></w:p>");
    let report = validate(&d);
    let f = assert_finding(&report, "MATH-PLACEMENT", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Warning, "{:?}", report.findings);
    assert_eq!(math_findings(&report), 1, "{:?}", report.findings);
}

/// An oMath directly under the body breaks two documented rules at once: it
/// occurs outside any w:p, and body is a prohibited direct parent. Two findings.
#[test]
fn math_placement_omath_outside_paragraph() {
    let d = math_doc("<m:oMath><m:r><m:t>a</m:t></m:r></m:oMath>");
    let report = validate(&d);
    assert_finding(&report, "MATH-PLACEMENT", Some("word/document.xml"));
    assert_eq!(math_findings(&report), 2, "{:?}", report.findings);
}

/// An oMathPara descended from a math element is refused by Word, even inside a
/// paragraph; the enclosing oMath itself is fine.
#[test]
fn math_placement_omathpara_descendant_of_math() {
    let d = math_doc("<w:p><m:oMath><m:oMathPara/></m:oMath></w:p>");
    let report = validate(&d);
    assert_finding(&report, "MATH-PLACEMENT", Some("word/document.xml"));
    assert_eq!(math_findings(&report), 1, "{:?}", report.findings);
}

/// An oMathPara outside any paragraph is refused on two grounds (outside any
/// w:p; body is a prohibited direct parent) — and so is the oMath inside it,
/// which is likewise outside any w:p: three findings.
#[test]
fn math_placement_omathpara_outside_paragraph() {
    let d = math_doc("<m:oMathPara><m:oMath><m:r/></m:oMath></m:oMathPara>");
    let report = validate(&d);
    assert_finding(&report, "MATH-PLACEMENT", Some("word/document.xml"));
    assert_eq!(math_findings(&report), 3, "{:?}", report.findings);
}

/// Paragraph properties are a legal child of oMathPara: neither the properties
/// element nor its children are stray math content. Empty and populated forms.
#[test]
fn math_placement_omathparapr_is_legal() {
    let d = math_doc(
        "<w:p><m:oMathPara><m:oMathParaPr><m:jc m:val=\"center\"/></m:oMathParaPr><m:oMath><m:r><m:t>x</m:t></m:r></m:oMath></m:oMathPara></w:p><w:p><m:oMathPara><m:oMathParaPr/><m:oMath/></m:oMathPara></w:p>",
    );
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "MATH-PLACEMENT"));
}

/// A text box anchored in a paragraph still makes txbxContent a prohibited
/// direct parent: the outer paragraph does not rescue an oMath or oMathPara
/// placed directly in the text box's content.
#[test]
fn math_placement_txbxcontent_direct_child() {
    let d = math_doc("<w:p><w:r><w:pict><w:txbxContent><m:oMath/></w:txbxContent></w:pict></w:r></w:p>");
    let report = validate(&d);
    assert_finding(&report, "MATH-PLACEMENT", Some("word/document.xml"));
    assert_eq!(math_findings(&report), 1, "{:?}", report.findings);
    let d = math_doc("<w:p><w:r><w:pict><w:txbxContent><m:oMathPara><m:oMath/></m:oMathPara></w:txbxContent></w:pict></w:r></w:p>");
    let report = validate(&d);
    assert_eq!(math_findings(&report), 1, "{:?}", report.findings);
}

/// But math inside a real paragraph inside the text box is fine.
#[test]
fn math_placement_txbxcontent_inner_paragraph_is_legal() {
    let d = math_doc("<w:p><w:r><w:pict><w:txbxContent><w:p><m:oMath><m:r/></m:oMath></w:p></w:txbxContent></w:pict></w:r></w:p>");
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "MATH-PLACEMENT"));
}

/// A run-level content control inside a paragraph is not a prohibited parent:
/// the listed sdtContent parents are the block, cell, and row levels only.
#[test]
fn math_placement_run_level_sdt_is_legal() {
    let d = math_doc("<w:p><w:sdt><w:sdtContent><m:oMath/></w:sdtContent></w:sdt></w:p>");
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "MATH-PLACEMENT"));
}

/// A block-level content control is a prohibited parent — and with no paragraph
/// anywhere, the outside-any-p ground fires too: two findings.
#[test]
fn math_placement_block_level_sdt() {
    let d = math_doc("<w:sdt><w:sdtContent><m:oMath/></w:sdtContent></w:sdt>");
    let report = validate(&d);
    assert_finding(&report, "MATH-PLACEMENT", Some("word/document.xml"));
    assert_eq!(math_findings(&report), 2, "{:?}", report.findings);
}

/// A run-level customXml wrapper inside a paragraph is not a prohibited parent
/// either — for oMath directly, for oMathPara, and for math inside a run-level
/// content control nested in the wrapper.
#[test]
fn math_placement_run_level_customxml_is_legal() {
    let d = math_doc("<w:p><w:customXml><m:oMath><m:r><m:t>x</m:t></m:r></m:oMath></w:customXml></w:p>");
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "MATH-PLACEMENT"));
    let d = math_doc("<w:p><w:customXml><m:oMathPara><m:oMath/></m:oMathPara></w:customXml></w:p>");
    let report = validate(&d);
    assert!(!has(&report, "MATH-PLACEMENT"), "{:?}", report.findings);
    let d = math_doc("<w:p><w:customXml><w:sdt><w:sdtContent><m:oMath/></w:sdtContent></w:sdt></w:customXml></w:p>");
    let report = validate(&d);
    assert!(!has(&report, "MATH-PLACEMENT"), "{:?}", report.findings);
}

/// A block-level customXml wrapper is a prohibited parent: two findings with
/// the outside-any-p ground.
#[test]
fn math_placement_block_level_customxml() {
    let d = math_doc("<w:customXml><m:oMath/></w:customXml>");
    let report = validate(&d);
    assert_finding(&report, "MATH-PLACEMENT", Some("word/document.xml"));
    assert_eq!(math_findings(&report), 2, "{:?}", report.findings);
}

/// A math element placed directly under a header root draws both grounds at
/// the header part.
#[test]
fn math_placement_header_root_direct_child() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
    d.set("word/header1.xml", format!("<w:hdr xmlns:w=\"{W_NS}\" xmlns:m=\"{M_NS}\"><m:oMath/></w:hdr>").into_bytes());
    d.link_main("header", "header1.xml");
    let report = validate(&d);
    assert_finding(&report, "MATH-PLACEMENT", Some("word/header1.xml"));
    assert_eq!(math_findings(&report), 2, "{:?}", report.findings);
}

/// A document whose main part holds `markup` (SDT-wrapped contentPart
/// elements), with document relationships `rels` and one extra part at
/// `target` typed `target_ct`.
fn content_part_doc(markup: &str, rels: &str, target: &str, target_ct: &str) -> Doc {
    let mut d = Doc::minimal();
    d.set_document(markup);
    d.set("word/_rels/document.xml.rels", rels_xml(rels));
    d.add_with_override(target, target_ct, b"<root/>".to_vec());
    d
}

/// The SDT markup holding one contentPart with relationship id `rid`.
fn one_content_part(rid: &str) -> String {
    format!("<w:p><w:sdt><w:sdtContent><w:r><w:contentPart r:id=\"{rid}\"/></w:r></w:sdtContent></w:sdt></w:p>")
}

/// A contentPart whose target is an image: Word fails to load the document,
/// because the target's content type is not text/xml.
#[test]
fn contentpart_type_image_target() {
    let d = content_part_doc(
        &one_content_part("rIdCP"),
        r#"<Relationship Id="rIdCP" Type="http://example.com/contentPartTarget" Target="data/blob.bin"/>"#,
        "word/data/blob.bin",
        "image/png",
    );
    let report = validate(&d);
    assert_finding(&report, "CONTENTPART-TYPE", Some("word/document.xml"));
}

/// application/xml is likewise not text/xml — the near miss the note is about.
#[test]
fn contentpart_type_application_xml_target() {
    let d = content_part_doc(
        &one_content_part("rIdCP"),
        r#"<Relationship Id="rIdCP" Type="http://example.com/contentPartTarget" Target="data/item.xml"/>"#,
        "word/data/item.xml",
        "application/xml",
    );
    let report = validate(&d);
    assert_finding(&report, "CONTENTPART-TYPE", Some("word/document.xml"));
}

/// A text/xml target is the one type Word loads. This fixture's
/// [Content_Types].xml also carries the standard Default for the xml
/// extension (application/xml): the part's Override wins over the
/// extension Default (OPC §9.1.2), so the target resolves as text/xml.
#[test]
fn contentpart_type_text_xml_is_clean() {
    let d = content_part_doc(
        &one_content_part("rIdCP"),
        r#"<Relationship Id="rIdCP" Type="http://example.com/contentPartTarget" Target="data/item.xml"/>"#,
        "word/data/item.xml",
        "text/xml",
    );
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "CONTENTPART-TYPE"));
}

/// An undefined relationship id is REL-REF-MISSING's finding, not this
/// rule's; and two elements naming the same bad target report it once.
#[test]
fn contentpart_type_unknown_rel_and_dedup() {
    let d = content_part_doc(
        &one_content_part("rIdNope"),
        r#"<Relationship Id="rIdOther" Type="http://example.com/contentPartTarget" Target="data/item.xml"/>"#,
        "word/data/item.xml",
        "image/png",
    );
    let report = validate(&d);
    assert!(!has(&report, "CONTENTPART-TYPE"), "{:?}", report.findings);
    assert!(has(&report, "REL-REF-MISSING"), "{:?}", report.findings);
    let two = format!("{}{}", one_content_part("rIdCP"), one_content_part("rIdCP"));
    let d = content_part_doc(
        &two,
        r#"<Relationship Id="rIdCP" Type="http://example.com/contentPartTarget" Target="data/blob.bin"/>"#,
        "word/data/blob.bin",
        "image/png",
    );
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "CONTENTPART-TYPE").count(), 1, "{:?}", report.findings);
}

/// A contentPart with no relationship id at all is not this rule's business.
#[test]
fn contentpart_type_no_rel_id() {
    let d = content_part_doc(
        "<w:p><w:sdt><w:sdtContent><w:r><w:contentPart/></w:r></w:sdtContent></w:sdt></w:p>",
        r#"<Relationship Id="rIdCP" Type="http://example.com/contentPartTarget" Target="data/item.xml"/>"#,
        "word/data/item.xml",
        "image/png",
    );
    let report = validate(&d);
    assert!(!has(&report, "CONTENTPART-TYPE"), "{:?}", report.findings);
}

/// A main part whose single paragraph holds `starts` comment range starts.
fn range_doc(starts: usize) -> Doc {
    let mut d = Doc::minimal();
    let mut body = String::from("<w:p>");
    for _ in 0..starts {
        body.push_str("<w:commentRangeStart w:id=\"0\"/>");
    }
    body.push_str("</w:p>");
    d.set_document(&body);
    d
}

/// How many COMMENT-RANGE-COUNT findings a report carries.
fn range_count_findings(report: &Report) -> usize {
    report.findings.iter().filter(|f| f.rule == "COMMENT-RANGE-COUNT").count()
}

/// The boundary pair: exactly 32,767 comment ranges is the most Word opens.
#[test]
fn comment_range_count_at_limit_is_clean() {
    let report = validate(&range_doc(32_767));
    assert_clean(&report);
    assert!(!has(&report, "COMMENT-RANGE-COUNT"));
}

/// 32,768 comment ranges: Word will not open the file. One document-level
/// finding.
#[test]
fn comment_range_count_over_limit() {
    let report = validate(&range_doc(32_768));
    assert_finding(&report, "COMMENT-RANGE-COUNT", None);
    assert_eq!(range_count_findings(&report), 1, "{:?}", report.findings);
}

/// Ranges are summed across story parts: 20,000 in the main part and 20,000
/// in a header cross the limit together.
#[test]
fn comment_range_count_sums_across_stories() {
    let mut d = range_doc(20_000);
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
    let mut hdr = String::from("<w:hdr xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:p>");
    for _ in 0..20_000 {
        hdr.push_str("<w:commentRangeStart w:id=\"0\"/>");
    }
    hdr.push_str("</w:p></w:hdr>");
    d.set("word/header1.xml", hdr.into_bytes());
    d.link_main("header", "header1.xml");
    let report = validate(&d);
    assert_finding(&report, "COMMENT-RANGE-COUNT", None);
    assert_eq!(range_count_findings(&report), 1, "{:?}", report.findings);
}

/// COMMENT-RANGE-UNPAIRED: a lone commentRangeStart in the main story.
/// MS-OI29500 §17.13.4.4 (b): Word re-anchors the comment at its
/// commentReference, collapsing the highlighted range to a point.
#[test]
fn comment_range_unpaired_start_in_main() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:commentRangeStart w:id="4"/><w:r><w:t>text</w:t></w:r><w:r><w:commentReference w:id="4"/></w:r></w:p>"#);
    let report = validate(&d);
    let f = assert_finding(&report, "COMMENT-RANGE-UNPAIRED", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Warning, "{:?}", report.findings);
    assert_eq!(f.evidence, wordcraft_validate::Evidence::MsDocumented);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "COMMENT-RANGE-UNPAIRED").count(), 1, "{:?}", report.findings);
}

/// The reverse: a lone commentRangeEnd.
#[test]
fn comment_range_unpaired_end_in_main() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:r><w:t>text</w:t></w:r><w:commentRangeEnd w:id="4"/><w:r><w:commentReference w:id="4"/></w:r></w:p>"#);
    let report = validate(&d);
    assert_finding(&report, "COMMENT-RANGE-UNPAIRED", Some("word/document.xml"));
}

/// A matched pair is clean, and pairing is per id: one paired id does
/// not cover another id's lone start.
#[test]
fn comment_range_paired_is_clean() {
    let mut d = Doc::minimal();
    d.set_document(
        r#"<w:p><w:commentRangeStart w:id="4"/><w:r><w:t>text</w:t></w:r><w:commentRangeEnd w:id="4"/><w:r><w:commentReference w:id="4"/></w:r></w:p>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "COMMENT-RANGE-UNPAIRED"), "{:?}", report.findings);
    let mut d = Doc::minimal();
    d.set_document(
        r#"<w:p><w:commentRangeStart w:id="4"/><w:commentRangeEnd w:id="4"/><w:commentRangeStart w:id="5"/><w:r><w:commentReference w:id="5"/></w:r></w:p>"#,
    );
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "COMMENT-RANGE-UNPAIRED").count(), 1, "{:?}", report.findings);
}

/// Word ignores ranges in headers, footers, footnotes and endnotes
/// (§17.13.4.4 (c)): lone starts there must not fire — although
/// COMMENT-RANGE-COUNT still counts them (see the cross-story test
/// above, whose header starts are all unpaired yet out of scope here).
#[test]
fn comment_range_unpaired_in_header_is_ignored() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
    d.set(
        "word/header1.xml",
        r#"<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:commentRangeStart w:id="4"/></w:p></w:hdr>"#
            .as_bytes()
            .to_vec(),
    );
    let report = validate(&d);
    assert!(!has(&report, "COMMENT-RANGE-UNPAIRED"), "{:?}", report.findings);
}

/// Ranges inside a text box are ignored even in the main story.
#[test]
fn comment_range_unpaired_in_textbox_is_ignored() {
    let mut d = Doc::minimal();
    d.set_document(
        r#"<w:p><w:r><w:pict><v:textbox xmlns:v="urn:schemas-microsoft-com:vml"><w:txbxContent><w:p><w:commentRangeStart w:id="4"/></w:p></w:txbxContent></v:textbox></w:pict></w:r></w:p>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "COMMENT-RANGE-UNPAIRED"), "{:?}", report.findings);
}

/// The glossary story honours ranges, as the main story does.
#[test]
fn comment_range_unpaired_in_glossary_fires() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/glossary.xml", CT_GLOSSARY)]));
    d.set(
        "word/glossary.xml",
        r#"<w:glossaryDocument xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docPartObj><w:docPartPr><w:name w:val="Entry"/></w:docPartPr><w:docPartBody><w:p><w:commentRangeStart w:id="4"/></w:p></w:docPartBody></w:docPartObj></w:glossaryDocument>"#
            .as_bytes()
            .to_vec(),
    );
    d.link_main("glossaryDocument", "glossary.xml");
    let report = validate(&d);
    assert_finding(&report, "COMMENT-RANGE-UNPAIRED", Some("word/glossary.xml"));
}

/// The glossary role also comes from the standard glossaryDocument
/// relationship when the part carries no glossary content-type override.
#[test]
fn comment_range_glossary_role_from_relationship() {
    let mut d = Doc::minimal();
    d.set_doc_rels(
        r#"<Relationship Id="rIdG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
    );
    d.set(
        "word/glossary.xml",
        r#"<w:glossaryDocument xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docPartObj><w:docPartBody><w:p><w:commentRangeStart w:id="4"/></w:p></w:docPartBody></w:docPartObj></w:glossaryDocument>"#
            .as_bytes()
            .to_vec(),
    );
    let report = validate(&d);
    assert_finding(&report, "COMMENT-RANGE-UNPAIRED", Some("word/glossary.xml"));
}

/// A custom relationship type that merely ends in "/glossaryDocument"
/// does not make its target a glossary (the settings role's exact-URI
/// discipline, applied to scope-adding roles generally).
#[test]
fn comment_range_custom_glossary_relationship_is_not_a_glossary() {
    let mut d = Doc::minimal();
    d.set_doc_rels(r#"<Relationship Id="rIdG" Type="https://example.test/glossaryDocument" Target="glossary.xml"/>"#);
    d.set(
        "word/glossary.xml",
        r#"<w:glossaryDocument xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docPartObj><w:docPartBody><w:p><w:commentRangeStart w:id="4"/></w:p></w:docPartBody></w:docPartObj></w:glossaryDocument>"#
            .as_bytes()
            .to_vec(),
    );
    let report = validate(&d);
    assert!(!has(&report, "COMMENT-RANGE-UNPAIRED"), "{:?}", report.findings);
}

/// A range crossing a text-box boundary pairs only its outside half:
/// the inside endpoint is ignored, so the outside endpoint is lone —
/// in both directions.
#[test]
fn comment_range_crossing_textbox_boundary() {
    let mut d = Doc::minimal();
    d.set_document(
        r#"<w:p><w:r><w:pict><v:textbox xmlns:v="urn:schemas-microsoft-com:vml"><w:txbxContent><w:p><w:commentRangeStart w:id="4"/></w:p></w:txbxContent></v:textbox></w:pict></w:r><w:commentRangeEnd w:id="4"/></w:p>"#,
    );
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "COMMENT-RANGE-UNPAIRED").count(), 1, "{:?}", report.findings);
    let mut d = Doc::minimal();
    d.set_document(
        r#"<w:p><w:commentRangeStart w:id="4"/><w:r><w:pict><v:textbox xmlns:v="urn:schemas-microsoft-com:vml"><w:txbxContent><w:p><w:commentRangeEnd w:id="4"/></w:p></w:txbxContent></v:textbox></w:pict></w:r></w:p>"#,
    );
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "COMMENT-RANGE-UNPAIRED").count(), 1, "{:?}", report.findings);
}

/// Pairing is per part: an end in the glossary does not pair a start in
/// the main story — each part reports its own lone endpoint.
#[test]
fn comment_range_pairing_is_per_part() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/glossary.xml", CT_GLOSSARY)]));
    d.set_document(r#"<w:p><w:commentRangeStart w:id="4"/></w:p>"#);
    d.set(
        "word/glossary.xml",
        r#"<w:glossaryDocument xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docPartObj><w:docPartBody><w:p><w:commentRangeEnd w:id="4"/></w:p></w:docPartBody></w:docPartObj></w:glossaryDocument>"#
            .as_bytes()
            .to_vec(),
    );
    d.link_main("glossaryDocument", "glossary.xml");
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "COMMENT-RANGE-UNPAIRED").count(), 2, "{:?}", report.findings);
    assert_finding(&report, "COMMENT-RANGE-UNPAIRED", Some("word/document.xml"));
    assert_finding(&report, "COMMENT-RANGE-UNPAIRED", Some("word/glossary.xml"));
}

/// PARAID-DUP: the same w14:paraId on two paragraphs in one part.
/// MS-DOCX §2.6.2.3: a paraId is unique within the document part.
#[test]
fn paraid_dup_in_one_part() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"><w:r><w:t>one</w:t></w:r></w:p>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="22222222"><w:r><w:t>two</w:t></w:r></w:p>"#,
    ));
    let report = validate(&d);
    let f = assert_finding(&report, "PARAID-DUP", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Warning, "{:?}", report.findings);
    assert_eq!(f.evidence, wordcraft_validate::Evidence::MsDocumented);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "PARAID-DUP").count(), 1, "{:?}", report.findings);
}

/// Values are compared as numbers: leading zeros and case do not make
/// a distinct identity.
#[test]
fn paraid_dup_ignores_padding_and_case() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="0000002A" w14:textId="11111111"/>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="2a" w14:textId="22222222"/>"#,
    ));
    let report = validate(&d);
    assert_finding(&report, "PARAID-DUP", Some("word/document.xml"));
}

/// Uniqueness is per part: the same paraId in the main part and in a
/// header is not a duplicate.
#[test]
fn paraid_same_value_in_different_parts_is_clean() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
    d.set_document(r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#);
    d.set(
        "word/header1.xml",
        r#"<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/></w:hdr>"#
            .as_bytes()
            .to_vec(),
    );
    let report = validate(&d);
    assert!(!has(&report, "PARAID-DUP"), "{:?}", report.findings);
}

/// The Alternate Content carve-out (MS-DOCX §2.6.2.3): a paraId need
/// not be unique across the Choice and Fallback of one block.
#[test]
fn paraid_dup_across_alternate_content_branches_is_clean() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    let report = validate(&d);
    assert!(!has(&report, "PARAID-DUP"), "{:?}", report.findings);
}

/// The excuse is narrow: a value shared between ordinary content and
/// a Choice branch is a duplicate — the exception covers only the two
/// branches of one block against each other.
#[test]
fn paraid_dup_between_content_and_branch_fires() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    let report = validate(&d);
    assert_finding(&report, "PARAID-DUP", Some("word/document.xml"));
}

/// Two occurrences inside the SAME branch are a duplicate; so are
/// occurrences in two different blocks; and a value appearing twice
/// in a Choice is not excused by also appearing in the Fallback.
#[test]
fn paraid_dup_within_branch_and_across_blocks_fire() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    assert_finding(&validate(&d), "PARAID-DUP", Some("word/document.xml"));
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:p>"#,
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    assert_finding(&validate(&d), "PARAID-DUP", Some("word/document.xml"));
}

/// A block may carry several Choices: occurrences in two DIFFERENT
/// Choices of one block are alternatives and do not coexist.
#[test]
fn paraid_two_choices_of_one_block_are_clean() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Choice Requires="x">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    let report = validate(&d);
    assert!(!has(&report, "PARAID-DUP"), "{:?}", report.findings);
}

/// More mutually excused occurrences of one value than the bounded
/// collection retains (here, five Choices of one block sharing a
/// value) make the verdict INCOMPLETE rather than a guessed pass —
/// and no duplicate is reported.
#[test]
fn paraid_many_excused_occurrences_are_incomplete_not_passed() {
    let mut body = String::from(r#"<w:p><mc:AlternateContent>"#);
    for _ in 0..5 {
        body.push_str(r#"<mc:Choice Requires="w">"#);
        body.push_str(r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#);
        body.push_str(r#"</mc:Choice>"#);
    }
    body.push_str(r#"<mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:p>"#);
    let mut d = Doc::minimal();
    d.set_document(&body);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Incomplete, "{:?}", report.findings);
    assert!(!has(&report, "PARAID-DUP"), "{:?}", report.findings);
}

/// Nesting: an occurrence inside a nested block within the outer
/// Choice and one in the outer Fallback are in different branches of
/// the OUTER block, so they cannot coexist either.
#[test]
fn paraid_outer_branch_difference_excuses_nested_repeat() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:p>"#,
        r#"</mc:Choice><mc:Fallback>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    let report = validate(&d);
    assert!(!has(&report, "PARAID-DUP"), "{:?}", report.findings);
}

/// …but two sibling blocks inside the SAME outer branch coexist, so
/// a value shared between them is a duplicate.
#[test]
fn paraid_sibling_blocks_in_one_branch_fire() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:p>"#,
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:p>"#,
        r#"</mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    let report = validate(&d);
    assert_finding(&report, "PARAID-DUP", Some("word/document.xml"));
}

/// Branch membership is scoped to the branch element: an (invalid,
/// empty) Choice assigns nothing to the content after it, so a
/// paragraph directly under the block is branch-less and its repeat
/// in the Fallback is a duplicate. A branch element nested inside a
/// paragraph likewise assigns nothing.
#[test]
fn paraid_branch_membership_is_scoped_and_direct() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w"/>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"<mc:Fallback>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    assert_finding(&validate(&d), "PARAID-DUP", Some("word/document.xml"));
    // A mc:Choice buried inside a paragraph in the Fallback does not
    // reassign the paragraph's content to a new branch: both
    // occurrences are in the Fallback and the Choice of the block.
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback><w:p><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice></w:p></mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    let report = validate(&d);
    assert!(!has(&report, "PARAID-DUP"), "{:?}", report.findings);
    // The discriminating case: two occurrences inside ONE Fallback,
    // one of them inside a Choice buried in a paragraph. If the
    // buried Choice stole membership, the pair would look excused;
    // both are Fallback content, so the duplicate must fire.
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w"><w:p/></mc:Choice><mc:Fallback>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"<w:p><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice></w:p></mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    assert_finding(&validate(&d), "PARAID-DUP", Some("word/document.xml"));
    // Branch closure restores branchlessness: content after a closed
    // (nonempty) Choice is in no branch, so its repeat in the
    // Fallback is a duplicate.
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w"><w:p/></mc:Choice>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"<mc:Fallback>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    assert_finding(&validate(&d), "PARAID-DUP", Some("word/document.xml"));
}

/// PARAID-VALUE applies inside branches too: an out-of-range value in
/// a Fallback and an unpaired textId in a Choice both fire.
#[test]
fn paraid_value_inside_branches_fires() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="00000000" w14:textId="11111111"/>"#,
        r#"</mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "PARAID-VALUE").count(), 2, "{:?}", report.findings);
}

/// PARAID-VALUE: values must be greater than 0 and less than
/// 0x80000000 (MS-DOCX §2.6.2.3 / §2.6.2.4) — both attributes, both
/// boundaries, and a non-hex value.
#[test]
fn paraid_value_out_of_range() {
    for (attr, value) in [
        ("paraId", "00000000"),
        ("paraId", "80000000"),
        ("paraId", "ZZZZ"),
        ("paraId", "+00000001"),
        ("paraId", "-1"),
        ("textId", "00000000"),
        ("textId", "FFFFFFFF"),
        ("textId", "+00000001"),
        ("textId", "-1"),
    ] {
        let mut d = Doc::minimal();
        let other = if attr == "paraId" { "textId" } else { "paraId" };
        d.set_document(&format!(
            r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:{attr}="{value}" w14:{other}="11111111"/>"#
        ));
        let report = validate(&d);
        assert_finding(&report, "PARAID-VALUE", Some("word/document.xml"));
    }
    // In-range pair is clean.
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="7FFFFFFF" w14:textId="00000001"/>"#);
    let report = validate(&d);
    assert!(!has(&report, "PARAID-VALUE"), "{:?}", report.findings);
}

/// A textId without a paraId violates MS-DOCX §2.6.2.4's MUST; the
/// document states no reciprocal requirement, so a paraId without a
/// textId is deliberately not flagged.
#[test]
fn paraid_value_pairing_is_one_directional() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:textId="11111111"/>"#);
    let report = validate(&d);
    assert_finding(&report, "PARAID-VALUE", Some("word/document.xml"));
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="11111111"/>"#);
    let report = validate(&d);
    assert!(!has(&report, "PARAID-VALUE"), "{:?}", report.findings);
}

/// A footnotes part holding a separator (id 0), a continuation separator
/// (id 1), and one normal note (id 2).
fn special_footnotes_doc() -> Doc {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/footnotes.xml",
        CT_FOOTNOTES,
        format!(
            r#"<?xml version="1.0"?><w:footnotes xmlns:w="{W_NS}"><w:footnote w:type="separator" w:id="0"><w:p/></w:footnote><w:footnote w:type="continuationSeparator" w:id="1"><w:p/></w:footnote><w:footnote w:id="2"><w:p/></w:footnote></w:footnotes>"#
        ),
    );
    d
}

/// Settings whose footnotePr lists the given footnote ids.
fn settings_with_footnote_pr(ids: &[&str]) -> String {
    let items: String = ids.iter().map(|i| format!("<w:footnote w:id=\"{i}\"/>")).collect();
    format!("<w:footnotePr>{items}</w:footnotePr>")
}

/// Both special footnotes listed in settings: clean. The normal note
/// needs no listing.
#[test]
fn note_pr_listing_satisfied() {
    let mut d = special_footnotes_doc();
    let inner = settings_with_footnote_pr(&["0", "1"]);
    d.add_with_override("word/settings.xml", CT_SETTINGS, format!("<?xml version=\"1.0\"?><w:settings xmlns:w=\"{W_NS}\">{inner}</w:settings>"));
    d.set_doc_rels(r#"<Relationship Id="rfootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/><Relationship Id="rsettings" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>"#);
    let report = validate(&d);
    assert!(!has(&report, "NOTE-PR-LISTING"), "{:?}", report.findings);
    assert!(!has(&report, "NOTE-PR-DANGLING"), "{:?}", report.findings);
}

/// No footnotePr anywhere: both special footnotes are unlisted and will
/// not be loaded.
#[test]
fn note_pr_listing_missing() {
    let mut d = special_footnotes_doc();
    d.set_doc_rels(r#"<Relationship Id="rfootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/>"#);
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "NOTE-PR-LISTING").count(), 2, "{:?}", report.findings);
    assert_finding(&report, "NOTE-PR-LISTING", Some("word/footnotes.xml"));
}

/// A listing inside a section's sectPr does NOT count: the listing
/// child exists only in the document-wide form (CT_FtnDocProps); the
/// section-wide footnotePr (CT_FtnProps) admits only numbering and
/// positioning children, so this markup cannot satisfy the join.
#[test]
fn note_pr_listing_in_sectpr_does_not_satisfy() {
    let mut d = special_footnotes_doc();
    d.set_document(&format!("<w:p><w:r><w:t>x</w:t></w:r></w:p><w:sectPr>{}</w:sectPr>", settings_with_footnote_pr(&["0", "1"])));
    d.set_doc_rels(r#"<Relationship Id="rfootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/>"#);
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "NOTE-PR-LISTING").count(), 2, "{:?}", report.findings);
}

/// §17.11.9 grades non-conformance on the note being "required by the
/// document content", and batch b6 tested exactly this shape — a
/// referenced ordinary footnote with unlisted separators: Word for the
/// web opened it clean and rendered the footnote with its separator.
/// Batch Mac-2 then ran the same shape in Word for Mac: the file
/// rendered a screenful and wedged Word unresponsive. Verdicts combine
/// by union across consumers, so every case is an Error now; necessity
/// never graded severity.
#[test]
fn note_pr_listing_error_even_when_required() {
    let mut d = special_footnotes_doc();
    d.set_document(r#"<w:p><w:r><w:footnoteReference w:id="2"/></w:r></w:p>"#);
    d.set_doc_rels(r#"<Relationship Id="rfootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/>"#);
    let report = validate(&d);
    let sep = report.findings.iter().find(|f| f.rule == "NOTE-PR-LISTING" && f.message.contains("type separator")).expect("separator finding");
    assert_eq!(sep.severity, Severity::Error, "{:?}", report.findings);
    let cont =
        report.findings.iter().find(|f| f.rule == "NOTE-PR-LISTING" && f.message.contains("continuationSeparator")).expect("continuation finding");
    assert_eq!(cont.severity, Severity::Error, "{:?}", report.findings);
}

/// An ordinary definition nobody references does not make the
/// separator required either: unreferenced content renders nothing.
#[test]
fn note_pr_listing_error_when_ordinary_unreferenced() {
    let mut d = special_footnotes_doc();
    d.set_doc_rels(r#"<Relationship Id="rfootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/>"#);
    let report = validate(&d);
    let f = assert_finding(&report, "NOTE-PR-LISTING", Some("word/footnotes.xml"));
    assert_eq!(f.severity, Severity::Error, "{:?}", report.findings);
}

/// The same unlisted special note with NO ordinary note of its kind —
/// nothing requires it — is an Error under the same union verdict.
#[test]
fn note_pr_listing_error_when_unused() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/footnotes.xml",
        CT_FOOTNOTES,
        format!(
            r#"<?xml version="1.0"?><w:footnotes xmlns:w="{W_NS}"><w:footnote w:type="continuationNotice" w:id="3"><w:p/></w:footnote></w:footnotes>"#
        ),
    );
    d.set_doc_rels(r#"<Relationship Id="rfootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/>"#);
    let report = validate(&d);
    let f = assert_finding(&report, "NOTE-PR-LISTING", Some("word/footnotes.xml"));
    assert_eq!(f.severity, Severity::Error);
}

/// A malformed notes part leaves the definition side unknown: the
/// listing below names a note whose definition was never observed
/// (the part truncates mid-tag after one complete definition), so it
/// must not be reported dangling — and the join says so.
#[test]
fn note_pr_dangling_suppressed_when_notes_unreadable() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/footnotes.xml",
        CT_FOOTNOTES,
        format!("<w:footnotes xmlns:w=\"{W_NS}\"><w:footnote w:id=\"5\"><w:p/></w:footnote><w:footnote w:id="),
    );
    let inner = settings_with_footnote_pr(&["0"]);
    d.add_with_override("word/settings.xml", CT_SETTINGS, format!("<?xml version=\"1.0\"?><w:settings xmlns:w=\"{W_NS}\">{inner}</w:settings>"));
    d.set_doc_rels(r#"<Relationship Id="rfootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/><Relationship Id="rsettings" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>"#);
    let report = validate(&d);
    assert!(!has(&report, "NOTE-PR-DANGLING"), "{:?}", report.findings);
    assert!(report.coverage_notes.iter().any(|n| n.contains("footnotePr")), "{:?}", report.coverage_notes);
}

/// An unreadable settings part is a listing source even when the
/// package has no notes at all: the join reports its own incompleteness.
#[test]
fn note_pr_incomplete_when_settings_unreadable_and_no_notes() {
    let mut d = Doc::minimal();
    d.add_with_override("word/settings.xml", CT_SETTINGS, format!("<w:settings xmlns:w=\"{W_NS}\"><w:footnotePr>"));
    d.set_doc_rels(
        r#"<Relationship Id="rsettings" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>"#,
    );
    let report = validate(&d);
    assert!(report.coverage_notes.iter().any(|n| n.contains("footnotePr")), "{:?}", report.coverage_notes);
    assert!(!has(&report, "NOTE-PR-LISTING"), "{:?}", report.findings);
    assert!(!has(&report, "NOTE-PR-DANGLING"), "{:?}", report.findings);
}

/// The endnote mirror: an unlisted continuationNotice endnote fires.
#[test]
fn note_pr_listing_endnote() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/endnotes.xml",
        CT_ENDNOTES,
        format!(
            r#"<?xml version="1.0"?><w:endnotes xmlns:w="{W_NS}"><w:endnote w:type="continuationNotice" w:id="3"><w:p/></w:endnote></w:endnotes>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rendnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/endnotes" Target="endnotes.xml"/>"#,
    );
    let report = validate(&d);
    assert_finding(&report, "NOTE-PR-LISTING", Some("word/endnotes.xml"));
}

/// The reverse direction is a Warning: a listing for a note that does
/// not exist.
#[test]
fn note_pr_dangling_listing() {
    let mut d = special_footnotes_doc();
    let inner = settings_with_footnote_pr(&["0", "1", "7"]);
    d.add_with_override("word/settings.xml", CT_SETTINGS, format!("<?xml version=\"1.0\"?><w:settings xmlns:w=\"{W_NS}\">{inner}</w:settings>"));
    d.set_doc_rels(r#"<Relationship Id="rfootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/><Relationship Id="rsettings" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>"#);
    let report = validate(&d);
    let f = assert_finding(&report, "NOTE-PR-DANGLING", None);
    assert_eq!(f.severity, Severity::Warning);
    assert!(!has(&report, "NOTE-PR-LISTING"), "{:?}", report.findings);
}

/// An unreadable settings part leaves the join incomplete: no listing
/// findings, and a coverage note; malformed reachable XML independently fails.
#[test]
fn note_pr_unknown_when_settings_unreadable() {
    let mut d = special_footnotes_doc();
    d.add_with_override("word/settings.xml", CT_SETTINGS, format!("<w:settings xmlns:w=\"{W_NS}\"><w:footnotePr>"));
    d.set_doc_rels(r#"<Relationship Id="rfootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/><Relationship Id="rsettings" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>"#);
    let report = validate(&d);
    // Reachable unclosed XML independently gets the pre-existing XML-MALFORMED Error:
    // Word must load settings and refuses or repairs it, so FAIL is correct. INCOMPLETE
    // was an orphan-fixture artifact; the join assertions below remain unchanged.
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert!(!has(&report, "NOTE-PR-LISTING"), "{:?}", report.findings);
    assert!(report.coverage_notes.iter().any(|n| n.contains("footnotePr")), "{:?}", report.coverage_notes);
}

/// Settings carrying the given inner XML.
fn settings_doc(inner: &str) -> Doc {
    let mut d = Doc::minimal();
    d.add_linked(
        "word/settings.xml",
        CT_SETTINGS,
        format!("<?xml version=\"1.0\"?><w:settings xmlns:w=\"{W_NS}\" xmlns:r=\"{R_NS}\">{inner}</w:settings>"),
    );
    d
}

/// HEADERSOURCE-PRESENT: a w:headerSource under w:mailMerge in settings
/// is an Error — Word fails to open such documents (§17.14.16 (a);
/// batch b6: corruption banner in Word for the web — Observed).
#[test]
fn header_source_present_fires() {
    let d = settings_doc(r#"<w:mailMerge><w:mainDocumentType w:val="formLetters"/><w:headerSource r:id="rId1"/></w:mailMerge>"#);
    let report = validate(&d);
    let f = assert_finding(&report, "HEADERSOURCE-PRESENT", Some("word/settings.xml"));
    assert_eq!(f.evidence, wordcraft_validate::Evidence::Observed);
}

/// A mailMerge without headerSource is clean, and a headerSource
/// outside mailMerge (not its schema location) does not fire.
#[test]
fn header_source_absent_or_misplaced_is_clean() {
    let d = settings_doc(r#"<w:mailMerge><w:mainDocumentType w:val="formLetters"/><w:dataType w:val="textFile"/></w:mailMerge>"#);
    assert!(!has(&validate(&d), "HEADERSOURCE-PRESENT"));
    let d2 = settings_doc(r#"<w:headerSource r:id="rId1"/>"#);
    assert!(!has(&validate(&d2), "HEADERSOURCE-PRESENT"));
}

/// A document with body `body`; with `compat`, its settings carry the
/// Word 97–2003 compatibility flag the count limits key on.
fn counted_doc(body: &str, compat: bool) -> Doc {
    let mut d = Doc::minimal();
    d.set_document(body);
    if compat {
        d.add_linked(
            "word/settings.xml",
            CT_SETTINGS,
            format!("<?xml version=\"1.0\"?><w:settings xmlns:w=\"{W_NS}\"><w:uiCompat97to2003/></w:settings>"),
        );
    }
    d
}

/// A document with body `body` whose settings carry the compat flag with an
/// explicit `w:val` of `val`.
fn counted_doc_val(body: &str, val: &str) -> Doc {
    let mut d = Doc::minimal();
    d.set_document(body);
    d.add_linked(
        "word/settings.xml",
        CT_SETTINGS,
        format!("<?xml version=\"1.0\"?><w:settings xmlns:w=\"{W_NS}\"><w:uiCompat97to2003 w:val=\"{val}\"/></w:settings>"),
    );
    d
}

/// A paragraph holding `n` uniquely named, paired bookmarks.
fn bookmark_body(n: usize) -> String {
    let mut body = String::from("<w:p>");
    for i in 0..n {
        body.push_str(&format!("<w:bookmarkStart w:id=\"{i}\" w:name=\"b{i}\"/><w:bookmarkEnd w:id=\"{i}\"/>"));
    }
    body.push_str("</w:p>");
    body
}

/// A paragraph holding `n` paired range permissions.
fn perm_body(n: usize) -> String {
    let mut body = String::from("<w:p>");
    for i in 0..n {
        body.push_str(&format!("<w:permStart w:id=\"{i}\" w:ed=\"editor\"/><w:permEnd w:id=\"{i}\"/>"));
    }
    body.push_str("</w:p>");
    body
}

/// A paragraph holding `from` paired move-from ranges and `to` paired
/// move-to ranges.
fn move_body(from: usize, to: usize) -> String {
    let mut body = String::from("<w:p>");
    for i in 0..from {
        body.push_str(&format!("<w:moveFromRangeStart w:id=\"{i}\" w:name=\"f{i}\"/><w:moveFromRangeEnd w:id=\"{i}\" w:name=\"f{i}\"/>"));
    }
    for i in 0..to {
        body.push_str(&format!("<w:moveToRangeStart w:id=\"{i}\" w:name=\"t{i}\"/><w:moveToRangeEnd w:id=\"{i}\" w:name=\"t{i}\"/>"));
    }
    body.push_str("</w:p>");
    body
}

/// The bookmark boundary pair under compat mode: 16,380 is the documented
/// limit with uiCompat97to2003 set; 16,381 exceeds it. Batch b6: Word
/// for the web opened 16,381 clean, so the finding is a Warning.
#[test]
fn bookmark_count_compat_boundary() {
    let report = validate(&counted_doc(&bookmark_body(16_380), true));
    assert!(!has(&report, "BOOKMARK-COUNT"), "{:?}", report.findings);
    let report = validate(&counted_doc(&bookmark_body(16_381), true));
    let f = assert_finding(&report, "BOOKMARK-COUNT", None);
    assert_eq!(f.severity, Severity::Warning, "{:?}", report.findings);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "BOOKMARK-COUNT").count(), 1, "{:?}", report.findings);
}

/// Without the compat flag the documented bookmark limit is 2,147,483,647:
/// 16,381 bookmarks are nothing.
#[test]
fn bookmark_count_no_compat_no_limit() {
    let report = validate(&counted_doc(&bookmark_body(16_381), false));
    assert!(!has(&report, "BOOKMARK-COUNT"), "{:?}", report.findings);
}

/// The range-permission boundary pair under compat mode: 32,752 opens,
/// 32,753 does not.
#[test]
fn perm_count_compat_boundary() {
    let report = validate(&counted_doc(&perm_body(32_752), true));
    assert!(!has(&report, "PERM-COUNT"), "{:?}", report.findings);
    let report = validate(&counted_doc(&perm_body(32_753), true));
    assert_finding(&report, "PERM-COUNT", None);
}

/// Move ranges are counted by their start markers, from-ranges and
/// to-ranges together: 32,751 markers open under compat mode; a split
/// 16,376 + 16,376 crosses the limit.
#[test]
fn move_range_count_compat_boundary() {
    let report = validate(&counted_doc(&move_body(32_751, 0), true));
    assert!(!has(&report, "MOVE-RANGE-COUNT"), "{:?}", report.findings);
    let report = validate(&counted_doc(&move_body(16_376, 16_376), true));
    let f = assert_finding(&report, "MOVE-RANGE-COUNT", None);
    assert_eq!(f.severity, Severity::Error, "{:?}", report.findings);
}

/// The flag is an on/off setting: an explicit w:val of false or 0 leaves
/// it unset (no limits apply), while true sets it.
#[test]
fn compat_flag_explicit_val() {
    let report = validate(&counted_doc_val(&bookmark_body(16_381), "false"));
    assert!(!has(&report, "BOOKMARK-COUNT"), "{:?}", report.findings);
    let report = validate(&counted_doc_val(&bookmark_body(16_381), "0"));
    assert!(!has(&report, "BOOKMARK-COUNT"), "{:?}", report.findings);
    let report = validate(&counted_doc_val(&bookmark_body(16_381), "true"));
    assert_finding(&report, "BOOKMARK-COUNT", None);
}

/// A flag seen inside a settings part that then proves malformed
/// establishes nothing: the state is Unknown, not On.
#[test]
fn compat_flag_in_malformed_settings_is_unknown() {
    let mut d = counted_doc(&bookmark_body(16_381), false);
    d.add_linked("word/settings.xml", CT_SETTINGS, format!("<w:settings xmlns:w=\"{W_NS}\"><w:uiCompat97to2003/></w:wrong>"));
    let report = validate(&d);
    // The reachable malformed settings part is an Error, which outranks the Incomplete verdict.
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert_finding(&report, "XML-MALFORMED", Some("word/settings.xml"));
    assert!(!has(&report, "BOOKMARK-COUNT"), "{:?}", report.findings);
    assert!(report.coverage_notes.iter().any(|n| n.contains("compatibility limits")), "{:?}", report.coverage_notes);
}

/// But a second, readable settings part carrying the flag establishes On
/// even when another settings part is malformed.
#[test]
fn compat_flag_readable_part_wins() {
    let mut d = counted_doc(&bookmark_body(16_381), false);
    d.add_linked("word/settings.xml", CT_SETTINGS, format!("<w:settings xmlns:w=\"{W_NS}\"><w:uiCompat97to2003/></w:wrong>"));
    d.add_linked(
        "word/settings2.xml",
        CT_SETTINGS,
        format!("<?xml version=\"1.0\"?><w:settings xmlns:w=\"{W_NS}\"><w:uiCompat97to2003/></w:settings>"),
    );
    let report = validate(&d);
    assert_finding(&report, "BOOKMARK-COUNT", None);
}

/// The counters sum across story parts, like the comment-range count:
/// 10,000 bookmarks in the main story and 6,381 in a header cross the
/// compat limit together.
#[test]
fn bookmark_count_sums_across_stories() {
    let mut d = counted_doc(&bookmark_body(10_000), true);
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER), ("/word/settings.xml", CT_SETTINGS)]));
    let mut hdr = String::from("<w:hdr xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">");
    hdr.push_str(&bookmark_body(6_381));
    hdr.push_str("</w:hdr>");
    d.set("word/header1.xml", hdr.into_bytes());
    d.link_main("header", "header1.xml");
    let report = validate(&d);
    assert_finding(&report, "BOOKMARK-COUNT", None);
}

/// A settings part that cannot be read leaves the compat state unknown:
/// the limits are not applied, and the run is INCOMPLETE with a coverage
/// note rather than a guessed verdict.
#[test]
fn compat_counts_unknown_settings_incomplete() {
    let mut d = counted_doc(&bookmark_body(16_381), false);
    d.add_linked(
        "word/settings.xml",
        CT_SETTINGS,
        "<w:settings xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:compat>".to_string(),
    );
    let report = validate(&d);
    // The reachable malformed settings part is an Error, which outranks the Incomplete verdict.
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert_finding(&report, "XML-MALFORMED", Some("word/settings.xml"));
    assert!(!has(&report, "BOOKMARK-COUNT"), "{:?}", report.findings);
    assert!(report.coverage_notes.iter().any(|n| n.contains("compatibility limits")), "{:?}", report.coverage_notes);
}

// A settings part whose `w:settings` holds `inner` — `settings_doc`
// (defined with the note-Pr tests above) builds it.

/// A protection element carrying a password hash but not the full
/// required trio. MS-OI29500 says Word will not open the file; batch b6
/// found Word for the web opening a partial set clean, so the finding
/// is a Warning.
#[test]
fn protection_password_partial_attributes() {
    let d = settings_doc("<w:documentProtection w:edit=\"readOnly\" w:hashValue=\"aGFzaA==\"/>");
    let report = validate(&d);
    let f = assert_finding(&report, "PROTECTION-PASSWORD", Some("word/settings.xml"));
    assert_eq!(f.severity, Severity::Warning, "{:?}", report.findings);
}

/// Same for writeProtection carrying only a salt (start/end element form).
#[test]
fn protection_password_write_protection_salt_only() {
    let d = settings_doc("<w:writeProtection w:saltValue=\"c2FsdA==\"></w:writeProtection>");
    let report = validate(&d);
    assert_finding(&report, "PROTECTION-PASSWORD", Some("word/settings.xml"));
}

/// Missing exactly one of the required three (spinCount) still fires.
#[test]
fn protection_password_missing_spin_count() {
    let d = settings_doc("<w:documentProtection w:algorithmName=\"SHA-512\" w:hashValue=\"aGFzaA==\"/>");
    let report = validate(&d);
    assert_finding(&report, "PROTECTION-PASSWORD", Some("word/settings.xml"));
    assert_eq!(report.findings.iter().filter(|f| f.rule == "PROTECTION-PASSWORD").count(), 1, "{:?}", report.findings);
}

/// A password attribute repeated under a second prefix bound to the same
/// namespace is reported, not silently read as present. (A same-prefix
/// duplicate never reaches this check: the XML reader rejects it as a
/// malformed attribute first.)
#[test]
fn protection_password_duplicate_attribute() {
    let mut d = Doc::minimal();
    d.add_linked(
        "word/settings.xml",
        CT_SETTINGS,
        format!("<?xml version=\"1.0\"?><w:settings xmlns:w=\"{W_NS}\" xmlns:w2=\"{W_NS}\"><w:documentProtection w:algorithmName=\"SHA-512\" w2:algorithmName=\"SHA-256\" w:hashValue=\"aGFzaA==\" w:spinCount=\"100000\"/></w:settings>"),
    );
    let report = validate(&d);
    assert_finding(&report, "PROTECTION-PASSWORD", Some("word/settings.xml"));
}

/// A custom relationship type that merely ends in "/settings" does not make
/// its target a settings part: the role is matched on the complete type.
#[test]
fn protection_password_custom_settings_tail_is_not_settings() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/custom.xml", "application/xml")]));
    d.set(
        "word/_rels/document.xml.rels",
        rels_xml(r#"<Relationship Id="rC" Type="https://example.com/relationships/settings" Target="custom.xml"/>"#),
    );
    d.set(
        "word/custom.xml",
        format!("<?xml version=\"1.0\"?><custom xmlns:w=\"{W_NS}\"><w:documentProtection w:hashValue=\"aGFzaA==\"/></custom>").into_bytes(),
    );
    let report = validate(&d);
    assert!(!has(&report, "PROTECTION-PASSWORD"), "{:?}", report.findings);
}

/// A genuine settings relationship classifies its target as settings even
/// under an unusual name and a generic content type.
#[test]
fn protection_password_real_settings_relationship() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/oddname.xml", "application/xml")]));
    d.set(
        "word/_rels/document.xml.rels",
        rels_xml(
            r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="oddname.xml"/>"#,
        ),
    );
    d.set(
        "word/oddname.xml",
        format!("<?xml version=\"1.0\"?><w:settings xmlns:w=\"{W_NS}\"><w:documentProtection w:hashValue=\"aGFzaA==\"/></w:settings>").into_bytes(),
    );
    let report = validate(&d);
    assert_finding(&report, "PROTECTION-PASSWORD", Some("word/oddname.xml"));
}

/// Legacy transitional protection attributes alone (the AG_TransitionalPassword
/// group: crypt* names, hash, salt) are the format Word itself writes for
/// legacy protection — they are not AG_Password and never trigger the rule.
#[test]
fn protection_password_legacy_attributes_are_clean() {
    let d = settings_doc(
        "<w:writeProtection w:cryptProviderType=\"rsaFull\" w:cryptAlgorithmClass=\"hash\" w:cryptAlgorithmType=\"typeAny\" w:cryptAlgorithmSid=\"14\" w:cryptSpinCount=\"10000\" w:hash=\"aGFzaA==\" w:salt=\"c2FsdA==\"/>",
    );
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "PROTECTION-PASSWORD"));
}

/// The full trio (with or without a salt) is clean, as is a protection
/// element with no password attributes at all.
#[test]
fn protection_password_complete_or_absent_is_clean() {
    let d = settings_doc(
        "<w:documentProtection w:algorithmName=\"SHA-512\" w:hashValue=\"aGFzaA==\" w:saltValue=\"c2FsdA==\" w:spinCount=\"100000\"/><w:writeProtection w:algorithmName=\"SHA-512\" w:hashValue=\"aGFzaA==\" w:spinCount=\"100000\"/>",
    );
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "PROTECTION-PASSWORD"));
    let d = settings_doc("<w:documentProtection w:edit=\"readOnly\" w:enforcement=\"1\"/>");
    let report = validate(&d);
    assert!(!has(&report, "PROTECTION-PASSWORD"), "{:?}", report.findings);
}

/// Math content placed directly inside an oMathPara, with no oMath around it, is
/// math content outside any oMath: reported once, at the run.
#[test]
fn math_placement_content_directly_in_omathpara() {
    let d = math_doc("<w:p><m:oMathPara><m:r><m:t>x</m:t></m:r></m:oMathPara></w:p>");
    let report = validate(&d);
    assert_finding(&report, "MATH-PLACEMENT", Some("word/document.xml"));
    assert_eq!(math_findings(&report), 1, "{:?}", report.findings);
}

/// The rule applies in every story part, not just the main part: stray math in a
/// header is flagged there.
#[test]
fn math_placement_header_story_part() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
    d.set("word/header1.xml", format!("<w:hdr xmlns:w=\"{W_NS}\" xmlns:m=\"{M_NS}\"><w:p><m:f/></w:p></w:hdr>").into_bytes());
    d.link_main("header", "header1.xml");
    let report = validate(&d);
    assert_finding(&report, "MATH-PLACEMENT", Some("word/header1.xml"));
}

/// Story parts other than the main part retain their PR-1 scope.
#[test]
fn struct_end_p_header_out_of_scope() {
    let mut d = Doc::minimal();
    add_header(&mut d);
    d.set("word/header1.xml", format!("<w:hdr xmlns:w=\"{W_NS}\"><w:tbl><w:tr><w:tc><w:tbl/></w:tc></w:tr></w:tbl></w:hdr>").into_bytes());
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "STRUCT-END-P"));
}

#[test]
fn cell_with_nested_table_is_not_flagged() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:tbl><w:tr><w:tc><w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl></w:tc></w:tr></w:tbl>"#);
    let report = validate(&d);
    assert!(!has(&report, "STRUCT-TC-NO-P"), "{:?}", report.findings);
}

#[test]
fn cell_with_block_sdt_is_not_flagged() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:tbl><w:tr><w:tc><w:sdt><w:sdtContent><w:p/></w:sdtContent></w:sdt></w:tc></w:tr></w:tbl>"#);
    let report = validate(&d);
    assert!(!has(&report, "STRUCT-TC-NO-P"), "{:?}", report.findings);
}

#[test]
fn alternate_content_cell_is_not_flagged() {
    let mut d = Doc::minimal();
    d.set_document(
        r#"<w:tbl><w:tr><w:tc><mc:AlternateContent><mc:Choice Requires="w"><w:p/></mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:tc></w:tr></w:tbl>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    assert!(!has(&report, "STRUCT-TC-NO-P"), "a cell whose content is in mc:Choice must not be flagged: {:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("AlternateContent")),
        "the skipped branch is a coverage note: {:?}",
        report.coverage_notes
    );
}

#[test]
fn alternate_content_branches_do_not_duplicate_ids() {
    let mut d = Doc::minimal();
    d.set_document(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w"><w:bookmarkStart w:id="1" w:name="a"/><w:bookmarkEnd w:id="1"/></mc:Choice><mc:Fallback><w:bookmarkStart w:id="1" w:name="a"/><w:bookmarkEnd w:id="1"/></mc:Fallback></mc:AlternateContent></w:p>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "ID-BOOKMARK-DUP"), "ids inside mc:AlternateContent branches are not compared: {:?}", report.findings);
    assert!(report.coverage_notes.iter().any(|n| n.contains("AlternateContent")), "{:?}", report.coverage_notes);
}

#[test]
fn struct_deltext_is_a_warning() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:del w:id="1"><w:r><w:t>x</w:t></w:r></w:del></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "STRUCT-DELTEXT", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn struct_deltext_outside_del_is_a_warning() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:r><w:delText>x</w:delText></w:r></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "STRUCT-DELTEXT", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn struct_move_unpaired_is_a_warning() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:moveFromRangeStart w:id="1" w:name="A"/></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "STRUCT-MOVE-UNPAIRED", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn move_name_mismatch_fires() {
    let mut d = Doc::minimal();
    d.set_document(
        r#"<w:p><w:moveFromRangeStart w:id="1" w:name="A"/><w:moveFromRangeEnd w:id="1"/><w:moveToRangeStart w:id="2" w:name="B"/><w:moveToRangeEnd w:id="2"/></w:p>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    assert_finding(&report, "STRUCT-MOVE-UNPAIRED", Some("word/document.xml"));
}

#[test]
fn move_names_matched_do_not_fire() {
    let mut d = Doc::minimal();
    d.set_document(
        r#"<w:p><w:moveFromRangeStart w:id="1" w:name="A"/><w:moveFromRangeEnd w:id="1"/><w:moveToRangeStart w:id="2" w:name="A"/><w:moveToRangeEnd w:id="2"/></w:p>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "STRUCT-MOVE-UNPAIRED"), "{:?}", report.findings);
}

#[test]
fn duplicate_move_start_id_fires() {
    let mut d = Doc::minimal();
    d.set_document(
        r#"<w:p><w:moveFromRangeStart w:id="1" w:name="A"/><w:moveFromRangeStart w:id="1" w:name="A"/><w:moveFromRangeEnd w:id="1"/><w:moveToRangeStart w:id="1" w:name="A"/><w:moveToRangeEnd w:id="1"/></w:p>"#,
    );
    let report = validate(&d);
    assert_finding(&report, "STRUCT-MOVE-UNPAIRED", Some("word/document.xml"));
}

fn custom_xml_schema_doc(attached: bool) -> Doc {
    let mut d = Doc::minimal();
    d.add_with_override(
        "customXml/itemProps1.xml",
        CT_CUSTOMXML_PROPS,
        format!(
            r#"<ds:datastoreItem xmlns:ds="{DS_NS}" ds:itemID="{{00000000-0000-0000-0000-000000000001}}"><ds:schemaRefs><ds:schemaRef ds:uri="urn:example:custom"/></ds:schemaRefs></ds:datastoreItem>"#
        ),
    );
    d.set("customXml/item1.xml", r#"<item xmlns="urn:example:custom"/>"#);
    d.set(
        "customXml/_rels/item1.xml.rels",
        rels_xml(
            r#"<Relationship Id="rProps" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXmlProps" Target="itemProps1.xml"/>"#,
        ),
    );
    let schema = if attached { r#"<w:attachedSchema w:val="urn:example:custom"/>"# } else { "" };
    d.add_with_override("word/settings.xml", CT_SETTINGS, format!(r#"<w:settings xmlns:w="{W_NS}">{schema}</w:settings>"#));
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rSet" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>"#,
        r#"<Relationship Id="rXml" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="../customXml/item1.xml"/>"#,
    ));
    d
}

fn unattached_schema_notes(report: &Report) -> impl Iterator<Item = &str> {
    report.coverage_notes.iter().map(String::as_str).filter(|note| note.ends_with("which is not attached in settings.xml"))
}

#[test]
fn custom_xml_schema_unattached() {
    let report = validate(&custom_xml_schema_doc(false));
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert_clean(&report);
    assert!(!has(&report, "CUSTOMXML-SCHEMA"), "{report:?}");
    assert!(report.checks_run.contains(&"CUSTOMXML-SCHEMA"), "{report:?}");
    assert_eq!(
        unattached_schema_notes(&report).collect::<Vec<_>>(),
        ["custom XML part customXml/itemProps1.xml declares schema urn:example:custom, which is not attached in settings.xml"]
    );
}

#[test]
fn custom_xml_schema_attached_does_not_fire() {
    let report = validate(&custom_xml_schema_doc(true));
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert!(!has(&report, "CUSTOMXML-SCHEMA"), "{report:?}");
    assert!(unattached_schema_notes(&report).next().is_none(), "{report:?}");
}

#[test]
fn custom_xml_inside_revision_wrapper() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:ins w:id="1"><w:customXml><w:r><w:t>x</w:t></w:r></w:customXml></w:ins></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "CUSTOMXML-SCHEMA", Some("word/document.xml"));
}

#[test]
fn custom_xml_outside_wrapper_does_not_fire() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:customXml><w:r><w:t>x</w:t></w:r></w:customXml></w:p>"#);
    let report = validate(&d);
    assert!(!has(&report, "CUSTOMXML-SCHEMA"), "{:?}", report.findings);
}

#[test]
fn unused_media_magic_warns() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[]));
    d.set("word/media/pic.png", b"this is not a png file at all".to_vec());
    d.set_doc_rels(
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "MEDIA-MAGIC", Some("word/media/pic.png"));
    assert_eq!(f.severity, Severity::Warning);
    assert_eq!(f.evidence, wordcraft_validate::Evidence::Observed);
}

#[test]
fn media_magic_keeps_the_error_for_a_hyperlink_to_an_image_relationship() {
    let mut doc = Doc::minimal();
    doc.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[]));
    doc.set_document(r#"<w:p><w:hyperlink r:id="rIdI"><w:r><w:t>Read attachment</w:t></w:r></w:hyperlink></w:p>"#);
    doc.set("word/media/pic.png", b"not an image".to_vec());
    doc.set_doc_rels(
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/>"#,
    );
    let report = validate(&doc);
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert_eq!(report.findings.len(), 1, "{report:?}");
    assert_eq!(assert_finding(&report, "MEDIA-MAGIC", Some("word/media/pic.png")).severity, Severity::Error);
}

#[test]
fn media_magic_calibration_retains_the_picture_error() {
    let report = validate_bytes(include_bytes!("../../corpus/calibration/26-media-magic.docx"));
    assert_eq!(report.verdict, Verdict::Fail);
    assert_eq!(assert_finding(&report, "MEDIA-MAGIC", Some("word/media/image1.png")).severity, Severity::Error);
    assert!(has(&report, "NOTE-PR-LISTING"));
}

#[test]
fn real_png_magic_is_fine() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[]));
    d.set("word/media/pic.png", b"\x89PNG\r\n\x1a\npng body".to_vec());
    d.set_doc_rels(
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "MEDIA-MAGIC"));
}

#[test]
fn main_part_that_cannot_be_decompressed_is_incomplete() {
    let zip = corrupt_entry_data(&Doc::minimal().build(), "word/document.xml");
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete);
    assert_clean(&report);
    assert!(report.coverage_notes.iter().any(|n| n.contains("document.xml")), "{:?}", report.coverage_notes);
}

/// Finding 1 canary (a): a part the archive cannot open (an unsupported compression method) leaves
/// the run INCOMPLETE with a note naming it, and because it is registered as present-but-unchecked
/// a relationship to it must not read as dangling.
#[test]
fn unreadable_zip_entry_is_incomplete_and_not_dangling() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/comments.xml", CT_COMMENTS)]));
    d.set("word/comments.xml", comments(r#"<w:comment w:id="1"><w:p/></w:comment>"#));
    d.set_doc_rels(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
    );
    let zip = claim_entry_method(&d.build(), "word/comments.xml", 12); // BZIP2: unsupported here
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(report.coverage_notes.iter().any(|n| n.contains("comments.xml")), "{:?}", report.coverage_notes);
    assert!(!has(&report, "REL-DANGLING"), "an unreadable part must be present-but-unchecked, never dangling: {:?}", report.findings);
}

/// Finding 1 canary (b): a corrupt-deflate non-main story part is INCOMPLETE with the note, not a
/// silent pass and not a dangling-reference failure.
#[test]
fn corrupt_non_main_story_part_is_incomplete() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/comments.xml", CT_COMMENTS)]));
    d.set("word/comments.xml", comments(r#"<w:comment w:id="1"><w:p/></w:comment>"#));
    d.set_doc_rels(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
    );
    let zip = corrupt_entry_data(&d.build(), "word/comments.xml");
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert_clean(&report);
    assert!(report.coverage_notes.iter().any(|n| n.contains("comments.xml")), "{:?}", report.coverage_notes);
    assert!(!has(&report, "REL-DANGLING"), "a present-but-unreadable part is not dangling: {:?}", report.findings);
}

/// §1 canary (a): an unreadable entry's identity must come from the zip crate, not a second parse
/// matched by index. The archive lists a real styles part twice (so a parser that keeps both records
/// shifts every later index) followed by an unsupported-method `word/comments.xml`. The recovered
/// name must be the unsupported part's own name, the duplicated part's real content must stay
/// intact, and the relationship to the unreadable part must not read as dangling.
#[test]
fn unreadable_entry_after_a_duplicate_keeps_its_own_identity() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/comments.xml", CT_COMMENTS), ("/word/styles.xml", CT_STYLES)]));
    // The duplicated part is a real styles part whose content produces a finding when it is
    // retained: its `w:numPr` references a `numId` with no numbering definition (NUM-DANGLING).
    let styles = format!(
        r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="List"><w:pPr><w:numPr><w:numId w:val="99"/></w:numPr></w:pPr></w:style></w:styles>"#
    );
    d.set("word/styles.xml", styles.clone());
    d.set("word/style0.xml", styles); // same 15-byte name length as word/styles.xml
    d.set("word/comments.xml", comments(r#"<w:comment w:id="1"><w:p/></w:comment>"#));
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    ));
    // Rename the second of the pair so it duplicates the first (same byte length), then claim an
    // unsupported compression method for the comments part so the reader cannot open it.
    let bytes = replace_all(&d.build(), b"word/style0.xml", b"word/styles.xml");
    let zip = claim_entry_method(&bytes, "word/comments.xml", 12); // BZIP2: unsupported here
    let report = validate_bytes(&zip);
    // The PKG-DUP-ENTRY Error makes this run FAIL, not PASS; the point is where the unreadable
    // entry's identity lands, not the verdict.
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("word/comments.xml")),
        "the coverage note must name the part that actually failed: {:?}",
        report.coverage_notes
    );
    assert!(
        report.coverage_notes.iter().filter(|n| n.contains("word/styles.xml")).all(|n| {
            n == "duplicate records for word/styles.xml: the other record's content was not examined; dependent absence checks were skipped"
        }),
        "only the separate duplicate-record note may name styles; no unreadable-entry note may blame it: {:?}",
        report.coverage_notes
    );
    assert!(
        !report.findings.iter().any(|f| f.rule == "REL-DANGLING" && f.part.as_deref() == Some("word/_rels/document.xml.rels")),
        "the unreadable part is present-but-unchecked, never dangling: {:?}",
        report.findings
    );
    // The duplicated part's retained CONTENT survived the index hazard: the real styles part's
    // dangling `numId` still produces its finding. A lost or blanked duplicated entry could not.
    assert_finding(&report, "NUM-DANGLING", Some("word/styles.xml"));
}

/// §2 canary: an unreadable part-level `.rels` must not make the part's `r:id` values look
/// unresolved (REL-REF-MISSING). Absence is not established from unavailable content.
#[test]
fn unreadable_part_rels_does_not_fire_ref_missing() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:hyperlink r:id="rL1"/></w:p>"#);
    d.set(
        "word/_rels/document.xml.rels",
        rels_xml(
            r#"<Relationship Id="rL1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/" TargetMode="External"/>"#,
        ),
    );
    let zip = claim_entry_method(&d.build(), "word/_rels/document.xml.rels", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(!has(&report, "REL-REF-MISSING"), "an unreadable .rels must not make r:ids look missing: {:?}", report.findings);
}

/// §2 canary: an unreadable `[Content_Types].xml` must not make every part look undeclared
/// (CT-UNDECLARED) or the main part mistyped (CT-MAIN-TYPE).
#[test]
fn unreadable_content_types_does_not_fire_undeclared() {
    let zip = claim_entry_method(&Doc::minimal().build(), "[Content_Types].xml", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(!has(&report, "CT-UNDECLARED"), "an unreadable manifest must not make every part undeclared: {:?}", report.findings);
    assert!(!has(&report, "CT-MAIN-TYPE"), "an unreadable manifest must not mistype the main part: {:?}", report.findings);
}

/// §1 canary (b): an unreadable `[Content_Types].xml` in a package that ALSO carries a valid header
/// relationship and a valid image relationship (with an image element referencing the latter) must
/// not make either look mistyped. `check_typed_targets` and `check_typed_image_refs` read the
/// target's declared type through the manifest; when the manifest's content is unavailable that
/// type is unknown, not absent, so no REL-TYPED fires and the verdict is INCOMPLETE.
#[test]
fn unreadable_content_types_does_not_fire_typed_relationships() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[("/word/header1.xml", CT_HEADER)]));
    add_header(&mut d);
    d.set("word/media/pic.png", b"\x89PNG\r\n\x1a\npng bytes".to_vec());
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#,
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/>"#,
    ));
    // An image element references the image relationship, so both the relationship-side
    // (`check_typed_targets`) and the element-side (`check_typed_image_refs`) typed checks run.
    d.set_document(
        r#"<w:p><w:r><w:drawing><wp:inline><a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:blipFill><a:blip r:embed="rIdI"/></pic:blipFill></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#,
    );
    // No w:headerReference element: the header is only a relationship, so this exercises
    // REL-TYPED's relationship-side check without involving REF-HEADER.
    let zip = claim_entry_method(&d.build(), "[Content_Types].xml", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(
        !has(&report, "REL-TYPED"),
        "an unreadable manifest must not make a valid header/image relationship look mistyped: {:?}",
        report.findings
    );
}

/// §1 canary (c): an unreadable owner `.rels` (`word/_rels/document.xml.rels`) in a package whose
/// customXml part carries a schema reference the settings part would satisfy must not report
/// the reference as unattached. The settings part is discovered through that `.rels`; when it cannot be read,
/// the attached-schema set is unknown, not empty, so the schema conclusion is skipped and the run is
/// INCOMPLETE.
#[test]
fn unreadable_owner_rels_does_not_fire_custom_xml_schema() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/settings.xml", CT_SETTINGS), ("/customXml/itemProps1.xml", CT_CUSTOMXML_PROPS)]));
    d.set(
        "word/settings.xml",
        format!(r#"<?xml version="1.0"?><w:settings xmlns:w="{W_NS}"><w:attachedSchema w:val="http://example.com/ns"/></w:settings>"#),
    );
    d.set(
        "customXml/itemProps1.xml",
        format!(
            r#"<?xml version="1.0"?><ds:datastoreItem xmlns:ds="{DS_NS}" ds:itemID="{{X}}"><ds:schemaRefs><ds:schemaRef ds:uri="http://example.com/ns"/></ds:schemaRefs></ds:datastoreItem>"#
        ),
    );
    // The settings relationship lives in the owner's `.rels`; when that part is unreadable the
    // discovery source is gone, so the schema reference must not be reported as unattached.
    d.set_doc_rels(
        r#"<Relationship Id="rSet" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>"#,
    );
    let zip = claim_entry_method(&d.build(), "word/_rels/document.xml.rels", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(!has(&report, "CUSTOMXML-SCHEMA"), "{report:?}");
    assert!(unattached_schema_notes(&report).next().is_none(), "an unreadable owner .rels leaves attachment unknown: {report:?}");
}

/// §1 by-construction guard: with no owner scope (no main part), the discovery source for settings
/// is the manifest; when both `_rels/.rels` and `[Content_Types].xml` are unreadable, no main part
/// exists and the no-owner scope applies. The predicate skips the check since the attached-schema
/// set is unknown. An unreadable manifest also leaves no typed customXml parts to check.
#[test]
fn no_owner_manifest_unavailable_does_not_fire_custom_xml_schema() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "customXml/itemProps1.xml",
        CT_CUSTOMXML_PROPS,
        format!(
            r#"<?xml version="1.0"?><ds:datastoreItem xmlns:ds="{DS_NS}" ds:itemID="{{X}}"><ds:schemaRefs><ds:schemaRef ds:uri="http://example.com/ns"/></ds:schemaRefs></ds:datastoreItem>"#
        ),
    );
    d.add_with_override(
        "word/settings.xml",
        CT_SETTINGS,
        format!(r#"<?xml version="1.0"?><w:settings xmlns:w="{W_NS}"><w:attachedSchema w:val="http://example.com/ns"/></w:settings>"#),
    );
    // `_rels/.rels` unreadable removes the main part, so only the no-owner scope remains; the
    // manifest unreadable is the discovery source the guard must not treat as "no settings".
    let zip = claim_entry_method(&d.build(), "_rels/.rels", 12);
    let zip = claim_entry_method(&zip, "[Content_Types].xml", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(!has(&report, "CUSTOMXML-SCHEMA"), "{report:?}");
    assert!(unattached_schema_notes(&report).next().is_none(), "an unreadable manifest leaves attachment unknown: {report:?}");
}

/// Opus N5: the "custom XML schema references were not checked" note is recorded only for an owner
/// that actually has customXml parts. With an unreadable owner `.rels` and no customXml part there
/// is nothing to lose, so no note; with a customXml part the note is kept. No finding changes.
#[test]
fn unreadable_owner_rels_note_only_for_owners_with_custom_xml() {
    const PHRASE: &str = "custom XML schema references were not checked";
    let without = Doc::minimal();
    let zip = claim_entry_method(&without.build(), "word/_rels/document.xml.rels", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(
        !report.coverage_notes.iter().any(|n| n.contains(PHRASE)),
        "an owner with no customXml part has nothing to report: {:?}",
        report.coverage_notes
    );

    let mut with = Doc::minimal();
    with.add_with_override(
        "customXml/itemProps1.xml",
        CT_CUSTOMXML_PROPS,
        format!(
            r#"<?xml version="1.0"?><ds:datastoreItem xmlns:ds="{DS_NS}" ds:itemID="{{X}}"><ds:schemaRefs><ds:schemaRef ds:uri="http://example.com/ns"/></ds:schemaRefs></ds:datastoreItem>"#
        ),
    );
    let zip = claim_entry_method(&with.build(), "word/_rels/document.xml.rels", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains(PHRASE)),
        "an owner with a customXml part keeps the explanatory note: {:?}",
        report.coverage_notes
    );
}

/// §2 canary: an unreadable comments part must not make the document's comment references look
/// dangling (ID-COMMENT-REF), on top of the REL-DANGLING the round-8 canary already checked.
#[test]
fn unreadable_comments_part_does_not_fire_comment_ref() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/comments.xml", CT_COMMENTS)]));
    d.set("word/comments.xml", comments(r#"<w:comment w:id="1"><w:p/></w:comment>"#));
    d.set_doc_rels(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
    );
    d.set_document(r#"<w:p><w:r><w:commentReference w:id="1"/></w:r></w:p>"#);
    let zip = claim_entry_method(&d.build(), "word/comments.xml", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(!has(&report, "REL-DANGLING"), "{:?}", report.findings);
    assert!(!has(&report, "ID-COMMENT-REF"), "an unreadable comments part must not make references dangling: {:?}", report.findings);
}

/// §1 residual canary: an unreadable owner `.rels` (`word/_rels/document.xml.rels`) plus a comments
/// part that is NOT discoverable by content type (typed only by the `xml` default, `application/xml`
/// — never the comments content type) must not make the document's comment references look dangling
/// (`ID-COMMENT-REF`). The supporting part's existence is unestablished, not established-absent, so
/// no dangling finding fires and the run is INCOMPLETE from the unreadable `.rels`. Removing the
/// guard restores the false FAIL (`ID-COMMENT-REF`, Error).
#[test]
fn unreadable_owner_rels_with_untyped_comments_does_not_fire_comment_ref() {
    let mut d = Doc::minimal();
    // The comments part exists and the owner's `.rels` names it, but no Override types it: it falls
    // back to the `xml` Default (`application/xml`), so it is not discoverable by content type.
    d.set("word/comments.xml", comments(r#"<w:comment w:id="1"><w:p/></w:comment>"#));
    d.set_doc_rels(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
    );
    d.set_document(r#"<w:p><w:r><w:commentReference w:id="1"/></w:r></w:p>"#);
    let zip = claim_entry_method(&d.build(), "word/_rels/document.xml.rels", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(!has(&report, "ID-COMMENT-REF"), "an unreadable owner .rels must not make references dangling: {:?}", report.findings);
}

/// §2 canary: an unreadable `_rels/.rels` must not make main resolution report PKG-NO-MAIN. The
/// officeDocument relationship is unknown, not absent.
#[test]
fn unreadable_package_rels_does_not_fire_no_main() {
    let zip = claim_entry_method(&Doc::minimal().build(), "_rels/.rels", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(!has(&report, "PKG-NO-MAIN"), "an unreadable _rels/.rels must not report no main: {:?}", report.findings);
}

/// §4 canary: `w14:paraId` / `w15:paraId` are ST_LongHexNumber, so the same number in different
/// case across comments.xml and commentsExtended.xml must still join (no COMMENTEX-LINK).
#[test]
fn commentex_hex_identifiers_join_despite_case() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/comments.xml", CT_COMMENTS), ("/word/commentsExtended.xml", CT_COMMENTS_EXT)]));
    d.set(
        "word/comments.xml",
        format!(r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}" xmlns:w14="{W14_NS}"><w:comment w:id="1"><w:p w14:paraId="AAAA0001"/></w:comment></w:comments>"#),
    );
    d.set(
        "word/commentsExtended.xml",
        format!(r#"<?xml version="1.0"?><w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="aaaa0001"/></w15:commentsEx>"#),
    );
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
        r#"<Relationship Id="rCE" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsExtended" Target="commentsExtended.xml"/>"#,
    ));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    assert!(!has(&report, "COMMENTEX-LINK"), "hex identifiers that differ only in case must join: {:?}", report.findings);
}

#[test]
fn validate_path_on_missing_file_is_an_io_error() {
    assert!(validate_path(Path::new("/definitely/not/a/real/file.docx")).is_err());
}

/// Recursively collect all `.docx` files within a directory in sorted order.
fn docx_files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            found.extend(docx_files(&path)?);
        } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("docx")) {
            found.push(path);
        }
    }
    Ok(found)
}

#[test]
fn tc_inside_alternate_content_is_not_flagged() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<mc:AlternateContent><mc:Choice Requires="w"><w:tbl><w:tr><w:tc><w:tcPr/></w:tc></w:tr></w:tbl></mc:Choice></mc:AlternateContent>"#,
        r#"<w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl>"#,
    ));
    let report = validate(&d);
    assert!(!has(&report, "STRUCT-TC-NO-P"), "a cell inside a skipped branch must not be flagged: {:?}", report.findings);
}

#[test]
fn del_close_inside_alternate_content_does_not_suppress_later_finding() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<mc:AlternateContent><mc:Choice Requires="w"><w:del w:id="1"><w:r><w:t>x</w:t></w:r></w:del></mc:Choice></mc:AlternateContent>"#,
        r#"<w:p><w:del w:id="2"><w:r><w:t>y</w:t></w:r></w:del></w:p>"#,
    ));
    let report = validate(&d);
    assert_finding(&report, "STRUCT-DELTEXT", Some("word/document.xml"));
    assert_eq!(report.verdict, Verdict::Pass, "a surviving late finding must be a warning-only run: {:?}", report.findings);
}

#[test]
fn utf16_styles_numbering_reference_is_checked() {
    let mut d = Doc::minimal();
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="List"><w:pPr><w:numPr><w:numId w:val="99"/></w:numPr></w:pPr></w:style></w:styles>"#
    );
    d.add_with_override("word/styles.xml", CT_STYLES, utf16_le_with_bom(&styles));
    d.set_doc_rels(
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    assert_finding(&report, "NUM-DANGLING", Some("word/styles.xml"));
}

#[test]
fn invalid_utf8_part_is_malformed() {
    let mut d = Doc::minimal();
    let mut bytes = format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="{W_NS}"><w:body><w:p>"#).into_bytes();
    bytes.push(0xFF);
    bytes.extend_from_slice(b"</w:p></w:body></w:document>");
    d.set("word/document.xml", bytes);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Corrupt);
}

#[test]
fn unsupported_encoding_part_is_incomplete() {
    let mut d = Doc::minimal();
    d.set("word/junk.xml", br#"<?xml version="1.0" encoding="windows-1252"?><junk/>"#.to_vec());
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(report.coverage_notes.iter().any(|n| n.contains("windows-1252")), "{:?}", report.coverage_notes);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("word/junk.xml")),
        "the unsupported-encoding note must name the affected part: {:?}",
        report.coverage_notes
    );
}

#[test]
fn reference_after_root_is_malformed() {
    let mut d = Doc::minimal();
    d.set_document_raw(&format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><w:body/></w:document>&#65;"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
}

#[test]
fn reference_before_root_is_malformed() {
    let mut d = Doc::minimal();
    d.set_document_raw(&format!(r#"<?xml version="1.0"?>&#65;<w:document xmlns:w="{W_NS}"><w:body/></w:document>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
}

#[test]
fn normal_character_reference_is_not_malformed() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:r><w:t>&#65;</w:t></w:r></w:p>"#);
    let report = validate(&d);
    assert!(!has(&report, "XML-MALFORMED"), "{:?}", report.findings);
    assert!(!has(&report, "XML-INVALID-CHAR"), "{:?}", report.findings);
}

#[test]
fn header_reference_to_external_relationship_fires() {
    let mut d = Doc::minimal();
    d.set_doc_rels(
        r#"<Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="https://example.com/header.xml" TargetMode="External"/>"#,
    );
    d.set_document(r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "REF-HEADER", Some("word/document.xml"));
}

const A_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

#[test]
fn blip_to_header_relationship_fires_rel_typed() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", rich_content_types());
    add_header(&mut d);
    d.set_doc_rels(
        r#"<Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#,
    );
    let doc = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="{W_NS}" xmlns:r="{R_NS}" xmlns:a="{A_NS}"><w:body><w:p><w:r><w:drawing><a:blip r:embed="rIdH"/></w:drawing></w:r></w:p></w:body></w:document>"#
    );
    d.set("word/document.xml", doc.into_bytes());
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "REL-TYPED", Some("word/document.xml"));
}

#[test]
fn blip_to_image_relationship_does_not_fire() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[]));
    d.set("word/media/pic.png", b"\x89PNG\r\n\x1a\npng body".to_vec());
    d.set_doc_rels(
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/>"#,
    );
    let doc = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:r="{R_NS}" xmlns:a="{A_NS}"><w:body><w:p><w:r><w:drawing><a:blip r:embed="rIdI"/></w:drawing></w:r></w:p></w:body></w:document>"#
    );
    d.set("word/document.xml", doc.into_bytes());
    let report = validate(&d);
    assert!(!has(&report, "REL-TYPED"), "{:?}", report.findings);
}

#[test]
fn blip_from_header_to_image_does_not_fire() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[("/word/header1.xml", CT_HEADER)]));
    d.set("word/media/pic.png", b"\x89PNG\r\n\x1a\npng body".to_vec());
    d.set_doc_rels(
        r#"<Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#,
    );
    d.set(
        "word/_rels/header1.xml.rels",
        rels_xml(
            r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/>"#,
        ),
    );
    let hdr = format!(
        r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}" xmlns:r="{R_NS}" xmlns:a="{A_NS}"><w:p><w:r><w:drawing><a:blip r:embed="rIdI"/></w:drawing></w:r></w:p></w:hdr>"#
    );
    d.set("word/header1.xml", hdr.into_bytes());
    let report = validate(&d);
    assert!(!has(&report, "REL-TYPED"), "an image reference to a proper image rel must not fire: {:?}", report.findings);
}

/// Construct a test document with main and glossary styles and numbering parts.
fn glossary_doc(gloss_styles_first: bool) -> Doc {
    let mut d = Doc::minimal();
    d.set(
        "[Content_Types].xml",
        content_types_xml(
            &[],
            &[
                ("/word/glossary.xml", CT_GLOSSARY),
                ("/word/stylesMain.xml", CT_STYLES),
                ("/word/stylesGloss.xml", CT_STYLES),
                ("/word/numberingMain.xml", CT_NUMBERING),
                ("/word/numberingGloss.xml", CT_NUMBERING),
            ],
        ),
    );
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="stylesMain.xml"/>"#,
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numberingMain.xml"/>"#,
        r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
    ));
    d.set(
        "word/_rels/glossary.xml.rels",
        rels_xml(concat!(
            r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="stylesGloss.xml"/>"#,
            r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numberingGloss.xml"/>"#,
        )),
    );
    d.set(
        "word/glossary.xml",
        format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#).into_bytes(),
    );
    let main_styles = format!(
        r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="A"><w:pPr><w:numPr><w:numId w:val="99"/></w:numPr></w:pPr></w:style></w:styles>"#
    )
    .into_bytes();
    let gloss_styles = format!(
        r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="B"><w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr></w:style></w:styles>"#
    )
    .into_bytes();
    let numbering =
        format!(r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#)
            .into_bytes();
    if gloss_styles_first {
        d.set("word/stylesGloss.xml", gloss_styles);
        d.set("word/stylesMain.xml", main_styles);
    } else {
        d.set("word/stylesMain.xml", main_styles);
        d.set("word/stylesGloss.xml", gloss_styles);
    }
    d.set("word/numberingMain.xml", numbering.clone());
    d.set("word/numberingGloss.xml", numbering);
    d
}

#[test]
fn main_styles_are_used_regardless_of_glossary_styles_order() {
    for gloss_first in [true, false] {
        let report = validate(&glossary_doc(gloss_first));
        assert_eq!(report.verdict, Verdict::Pass, "order {gloss_first}: {:?}", report.findings);
        assert_finding(&report, "NUM-DANGLING", Some("word/stylesMain.xml"));
        assert!(
            !report.findings.iter().any(|f| f.rule == "NUM-DANGLING" && f.part.as_deref() == Some("word/stylesGloss.xml")),
            "order {gloss_first}: {:?}",
            report.findings
        );
    }
}

#[test]
fn glossary_dangling_comment_reference_fires_at_glossary_part() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/glossary.xml", CT_GLOSSARY)]));
    d.set_doc_rels(r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#);
    d.set(
        "word/glossary.xml",
        format!(
            r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts><w:docPart><w:p><w:r><w:commentReference w:id="7"/></w:r></w:p></w:docPart></w:docParts></w:glossaryDocument>"#
        )
        .into_bytes(),
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "ID-COMMENT-REF", Some("word/glossary.xml"));
}

#[test]
fn renamed_item_props_part_gets_schema_note() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/customXml/props.xml", CT_CUSTOMXML_PROPS)]));
    d.set(
        "customXml/props.xml",
        format!(
            r#"<?xml version="1.0"?><ds:datastoreItem xmlns:ds="{DS_NS}" ds:itemID="{{X}}"><ds:schemaRefs><ds:schemaRef ds:uri="http://example.com/ns"/></ds:schemaRefs></ds:datastoreItem>"#
        )
        .into_bytes(),
    );
    d.add_with_override("word/settings.xml", CT_SETTINGS, format!(r#"<?xml version="1.0"?><w:settings xmlns:w="{W_NS}"/>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert!(unattached_schema_notes(&report).any(|note| note.starts_with("custom XML part customXml/props.xml ")), "{report:?}");
}

#[test]
fn corpus_hook() {
    let Ok(dir) = std::env::var("WORDCRAFT_VALIDATE_CORPUS") else {
        return;
    };
    let files = docx_files(Path::new(&dir)).expect("WORDCRAFT_VALIDATE_CORPUS directory is readable");
    assert!(
        !files.is_empty(),
        "WORDCRAFT_VALIDATE_CORPUS is set to {dir} but it contains no .docx files; an empty configured corpus is a broken gate"
    );
    let mut checked = 0;
    for path in files {
        let report = validate_path(&path).expect("the corpus file reads");
        assert_clean(&report);
        assert_ne!(report.verdict, Verdict::Incomplete, "{} was not fully checked: {:?}", path.display(), report.coverage_notes);
        checked += 1;
    }
    eprintln!("wordcraft-validate corpus: {checked} documents, no Corrupt/Error findings");
}

#[test]
fn owner_scoped_numbering_references_fire_at_their_own_part() {
    for reverse in [false, true] {
        let mut d = Doc::minimal();
        d.set(
            "[Content_Types].xml",
            content_types_xml(
                &[],
                &[("/word/glossary.xml", CT_GLOSSARY), ("/word/numberingMain.xml", CT_NUMBERING), ("/word/numberingGloss.xml", CT_NUMBERING)],
            ),
        );
        d.set_doc_rels(concat!(
            r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numberingMain.xml"/>"#,
            r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
        ));
        d.set(
            "word/_rels/glossary.xml.rels",
            rels_xml(r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numberingGloss.xml"/>"#),
        );
        d.set(
            "word/glossary.xml",
            format!(
                r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts><w:docPart><w:p><w:pPr><w:numPr><w:numId w:val="88"/></w:numPr></w:pPr></w:p></w:docPart></w:docParts></w:glossaryDocument>"#
            ),
        );
        d.set_document(r#"<w:p><w:pPr><w:numPr><w:numId w:val="77"/></w:numPr></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#);
        d.set(
            "word/numberingMain.xml",
            format!(
                r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="88"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
            ),
        );
        d.set(
            "word/numberingGloss.xml",
            format!(
                r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="77"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
            ),
        );
        if reverse {
            d.entries.reverse();
        }
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Pass, "reverse {reverse}: {:?}", report.findings);
        assert_finding(&report, "NUM-DANGLING", Some("word/document.xml"));
        assert_finding(&report, "NUM-DANGLING", Some("word/glossary.xml"));
    }
}

#[test]
fn owner_scoped_style_references_fire_at_their_own_part() {
    for reverse in [false, true] {
        let mut d = Doc::minimal();
        d.set(
            "[Content_Types].xml",
            content_types_xml(&[], &[("/word/glossary.xml", CT_GLOSSARY), ("/word/stylesMain.xml", CT_STYLES), ("/word/stylesGloss.xml", CT_STYLES)]),
        );
        d.set_doc_rels(concat!(
            r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="stylesMain.xml"/>"#,
            r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
        ));
        d.set(
            "word/_rels/glossary.xml.rels",
            rels_xml(r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="stylesGloss.xml"/>"#),
        );
        d.set(
            "word/glossary.xml",
            format!(
                r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts><w:docPart><w:p><w:pPr><w:pStyle w:val="MainOnly"/></w:pPr></w:p></w:docPart></w:docParts></w:glossaryDocument>"#
            ),
        );
        d.set_document(r#"<w:p><w:pPr><w:pStyle w:val="GlossOnly"/></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#);
        d.set(
            "word/stylesMain.xml",
            format!(r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="MainOnly"><w:name w:val="MainOnly"/></w:style></w:styles>"#),
        );
        d.set(
            "word/stylesGloss.xml",
            format!(r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="GlossOnly"><w:name w:val="GlossOnly"/></w:style></w:styles>"#),
        );
        if reverse {
            d.entries.reverse();
        }
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Pass, "reverse {reverse}: {:?}", report.findings);
        assert_finding(&report, "REF-STYLE", Some("word/document.xml"));
        assert_finding(&report, "REF-STYLE", Some("word/glossary.xml"));
    }
}

#[test]
fn missing_owner_relationship_does_not_widen_the_scope() {
    // Neither owner reaches a styles part through a relationship, yet a styles part exists by
    // content type and both owners carry style references. A first-by-content-type fallback would
    // let ZIP order decide which references are accepted (J2): the references must stay unchecked
    // in both orders, so no REF-STYLE may fire at either owner. The intentional no-finding case is
    // asserted explicitly, with the verdict.
    for reverse in [false, true] {
        let mut d = Doc::minimal();
        d.set(
            "[Content_Types].xml",
            content_types_xml(&[], &[("/word/glossary.xml", CT_GLOSSARY), ("/word/stylesMain.xml", CT_STYLES), ("/word/stylesGloss.xml", CT_STYLES)]),
        );
        d.set_doc_rels(r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#);
        d.set("word/_rels/glossary.xml.rels", rels_xml(""));
        d.set(
            "word/glossary.xml",
            format!(
                r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts><w:docPart><w:p><w:pPr><w:pStyle w:val="GlossOnly"/></w:pPr></w:p></w:docPart></w:docParts></w:glossaryDocument>"#
            ),
        );
        d.set_document(r#"<w:p><w:pPr><w:pStyle w:val="MainOnly"/></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#);
        d.set(
            "word/stylesMain.xml",
            format!(r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="MainOnly"><w:name w:val="MainOnly"/></w:style></w:styles>"#),
        );
        d.set(
            "word/stylesGloss.xml",
            format!(r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="GlossOnly"><w:name w:val="GlossOnly"/></w:style></w:styles>"#),
        );
        if reverse {
            d.entries.reverse();
        }
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Pass, "reverse {reverse}: {:?}", report.findings);
        assert!(
            !report.findings.iter().any(|f| f.rule == "REF-STYLE" && f.part.as_deref() == Some("word/document.xml")),
            "reverse {reverse}: a main reference must not widen into a by-content-type styles part: {:?}",
            report.findings
        );
        assert!(
            !report.findings.iter().any(|f| f.rule == "REF-STYLE" && f.part.as_deref() == Some("word/glossary.xml")),
            "reverse {reverse}: a glossary reference must not widen into a by-content-type styles part: {:?}",
            report.findings
        );
    }
}

#[test]
fn skipped_alternate_content_style_num_id_does_not_fire() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/numbering.xml", CT_NUMBERING), ("/word/styles.xml", CT_STYLES)]));
    d.set(
        "word/numbering.xml",
        format!(
            r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
    );
    d.set(
        "word/styles.xml",
        format!(
            r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}" xmlns:mc="{MC_NS}"><w:style w:type="paragraph" w:styleId="List"><w:pPr><mc:AlternateContent><mc:Choice Requires="w"><w:numPr><w:numId w:val="99"/></w:numPr></mc:Choice></mc:AlternateContent><w:numPr><w:numId w:val="98"/></w:numPr></w:pPr></w:style></w:styles>"#
        ),
    );
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    ));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    let findings: Vec<&Finding> = report.findings.iter().filter(|f| f.rule == "NUM-DANGLING").collect();
    assert_eq!(findings.len(), 1, "the skipped branch must not fire: {:?}", report.findings);
    assert_finding(&report, "NUM-DANGLING", Some("word/styles.xml"));
    assert!(findings[0].message.contains("98"), "{}", findings[0].message);
    assert!(!findings.iter().any(|f| f.message.contains("99")), "{:?}", report.findings);
}

#[test]
fn blip_embed_to_external_image_relationship_fires() {
    let mut d = Doc::minimal();
    d.set_doc_rels(
        r#"<Relationship Id="rIdX" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="https://example.com/pic.png" TargetMode="External"/>"#,
    );
    let doc = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:r="{R_NS}" xmlns:a="{A_NS}"><w:body><w:p><w:r><w:drawing><a:blip r:embed="rIdX"/></w:drawing></w:r></w:p></w:body></w:document>"#
    );
    d.set("word/document.xml", doc.into_bytes());
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert_finding(&report, "REL-TYPED", Some("word/document.xml"));
}

#[test]
fn blip_embed_from_header_to_external_relationship_fires() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
    d.set(
        "word/_rels/header1.xml.rels",
        rels_xml(
            r#"<Relationship Id="rIdX" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="https://example.com/pic.png" TargetMode="External"/>"#,
        ),
    );
    let hdr = format!(
        r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}" xmlns:r="{R_NS}" xmlns:a="{A_NS}"><w:p><w:r><w:drawing><a:blip r:embed="rIdX"/></w:drawing></w:r></w:p></w:hdr>"#
    );
    d.set("word/header1.xml", hdr.into_bytes());
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert_finding(&report, "REL-TYPED", Some("word/header1.xml"));
}

#[test]
fn blip_link_to_external_image_relationship_does_not_fire() {
    let mut d = Doc::minimal();
    d.set_doc_rels(
        r#"<Relationship Id="rIdX" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="https://example.com/pic.png" TargetMode="External"/>"#,
    );
    let doc = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:r="{R_NS}" xmlns:a="{A_NS}"><w:body><w:p><w:r><w:drawing><a:blip r:link="rIdX"/></w:drawing></w:r></w:p></w:body></w:document>"#
    );
    d.set("word/document.xml", doc.into_bytes());
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "a genuine external link is legitimate: {:?}", report.findings);
    assert!(!has(&report, "REL-TYPED"), "a genuine external link is legitimate: {:?}", report.findings);
}

#[test]
fn styles_part_named_without_xml_is_decoded_by_content_type() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/styles.dat", CT_STYLES), ("/word/numbering.xml", CT_NUMBERING)]));
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.dat"/>"#,
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
    ));
    d.set(
        "word/styles.dat",
        format!(
            r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="List"><w:pPr><w:numPr><w:numId w:val="99"/></w:numPr></w:pPr></w:style></w:styles>"#
        ),
    );
    d.set(
        "word/numbering.xml",
        format!(
            r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    assert_finding(&report, "NUM-DANGLING", Some("word/styles.dat"));
}

#[test]
fn custom_xml_props_part_named_without_xml_is_decoded_by_content_type() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/customXml/props.dat", CT_CUSTOMXML_PROPS)]));
    d.set(
        "customXml/props.dat",
        format!(
            r#"<?xml version="1.0"?><ds:datastoreItem xmlns:ds="{DS_NS}" ds:itemID="{{X}}"><ds:schemaRefs><ds:schemaRef ds:uri="http://example.com/ns"/></ds:schemaRefs></ds:datastoreItem>"#
        ),
    );
    d.add_with_override("word/settings.xml", CT_SETTINGS, format!(r#"<?xml version="1.0"?><w:settings xmlns:w="{W_NS}"/>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert!(unattached_schema_notes(&report).any(|note| note.starts_with("custom XML part customXml/props.dat ")), "{report:?}");
}

#[test]
fn long_encoding_declaration_is_incomplete_with_part_note() {
    let mut d = Doc::minimal();
    let decl = format!(r#"<?xml version="1.0" {} encoding="windows-1252"?><junk/>"#, " ".repeat(600));
    d.set("word/junk.xml", decl.into_bytes());
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("word/junk.xml") && n.contains("windows-1252")),
        "the note must name the part and its encoding: {:?}",
        report.coverage_notes
    );
}

#[test]
fn unterminated_encoding_declaration_is_incomplete() {
    let mut d = Doc::minimal();
    let mut bytes = b"<?xml ".to_vec();
    bytes.extend(std::iter::repeat_n(b'a', (1 << 20) + 16));
    d.set("word/big.xml", bytes);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("word/big.xml")),
        "an unterminated declaration must name its part: {:?}",
        report.coverage_notes
    );
}

#[test]
fn unavailable_numbering_part_does_not_fire_dangling_finding() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/numbering.xml", CT_NUMBERING)]));
    d.set(
        "word/numbering.xml",
        format!(
            r#"<?xml version="1.0" encoding="windows-1252"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
    );
    d.set_document(r#"<w:p><w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#);
    d.set_doc_rels(
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("word/numbering.xml")),
        "the underlying cause must name its part: {:?}",
        report.coverage_notes
    );
    assert!(!has(&report, "NUM-DANGLING"), "an unreadable numbering part must not manufacture a dangling finding: {:?}", report.findings);
}

/// §2 residual canary: an unreadable owner `.rels` (`word/_rels/document.xml.rels`) with a
/// `w:numId val="99"` in the document must not manufacture a spurious NUM-DANGLING finding. The
/// owner's numbering is unestablished (its discovery source could not be read), not established
/// absent, so no dangling finding fires and the run is INCOMPLETE from the unreadable `.rels`.
/// Removing the `None`/`Some` distinction restores the spurious Warning.
#[test]
fn unreadable_owner_rels_does_not_fire_numbering_dangling() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:pPr><w:numPr><w:numId w:val="99"/></w:numPr></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#);
    let zip = claim_entry_method(&d.build(), "word/_rels/document.xml.rels", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(!has(&report, "NUM-DANGLING"), "an unreadable owner .rels must not manufacture a numbering dangling finding: {:?}", report.findings);
}

#[test]
fn comments_ids_finding_keeps_its_own_part() {
    let mut d = Doc::minimal();
    d.set(
        "[Content_Types].xml",
        content_types_xml(
            &[],
            &[
                ("/word/glossary.xml", CT_GLOSSARY),
                ("/word/commentsMain.xml", CT_COMMENTS),
                ("/word/commentsExtMain.xml", CT_COMMENTS_EXT),
                ("/word/commentsIdsMain.xml", CT_COMMENTS_IDS),
                ("/word/commentsGloss.xml", CT_COMMENTS),
                ("/word/commentsExtGloss.xml", CT_COMMENTS_EXT),
                ("/word/commentsIdsGloss.xml", CT_COMMENTS_IDS),
            ],
        ),
    );
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="commentsMain.xml"/>"#,
        r#"<Relationship Id="rCE" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsExtended" Target="commentsExtMain.xml"/>"#,
        r#"<Relationship Id="rCI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsIds" Target="commentsIdsMain.xml"/>"#,
        r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
    ));
    d.set(
        "word/_rels/glossary.xml.rels",
        rels_xml(concat!(
            r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="commentsGloss.xml"/>"#,
            r#"<Relationship Id="rCE" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsExtended" Target="commentsExtGloss.xml"/>"#,
            r#"<Relationship Id="rCI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsIds" Target="commentsIdsGloss.xml"/>"#,
        )),
    );
    d.set("word/glossary.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#));
    d.set(
        "word/commentsMain.xml",
        format!(
            r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}" xmlns:w14="{W14_NS}"><w:comment w:id="1"><w:p w14:paraId="AAAA0001"/></w:comment></w:comments>"#
        ),
    );
    d.set(
        "word/commentsExtMain.xml",
        format!(r#"<?xml version="1.0"?><w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="AAAA0001"/></w15:commentsEx>"#),
    );
    d.set(
        "word/commentsIdsMain.xml",
        format!(
            r#"<?xml version="1.0"?><w16cid:commentsIds xmlns:w16cid="{W16CID_NS}"><w16cid:commentId w16cid:paraId="AAAA0001" w16cid:durableId="1"/></w16cid:commentsIds>"#
        ),
    );
    d.set(
        "word/commentsGloss.xml",
        format!(
            r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}" xmlns:w14="{W14_NS}"><w:comment w:id="2"><w:p w14:paraId="BBBB0002"/></w:comment></w:comments>"#
        ),
    );
    d.set(
        "word/commentsExtGloss.xml",
        format!(r#"<?xml version="1.0"?><w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="BBBB0002"/></w15:commentsEx>"#),
    );
    d.set(
        "word/commentsIdsGloss.xml",
        format!(
            r#"<?xml version="1.0"?><w16cid:commentsIds xmlns:w16cid="{W16CID_NS}"><w16cid:commentId w16cid:paraId="BBBB0002" w16cid:durableId="2"/><w16cid:commentId w16cid:paraId="ZZZZ9999" w16cid:durableId="3"/></w16cid:commentsIds>"#
        ),
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    let links: Vec<&Finding> = report.findings.iter().filter(|f| f.rule == "COMMENTEX-LINK").collect();
    assert_eq!(links.len(), 1, "the unmatched durableId must fire once, at its own part: {:?}", report.findings);
    assert_eq!(links[0].part.as_deref(), Some("word/commentsIdsGloss.xml"));
}

#[test]
fn custom_xml_schemas_are_checked_per_owner() {
    // J3: a glossary-only attached schema must not satisfy a main-owned reference, nor the reverse.
    // Each customXml properties part is checked against its owning scope's settings only.
    for reverse in [false, true] {
        let mut d = Doc::minimal();
        d.set(
            "[Content_Types].xml",
            content_types_xml(
                &[],
                &[
                    ("/word/glossary.xml", CT_GLOSSARY),
                    ("/word/settingsMain.xml", CT_SETTINGS),
                    ("/word/settingsGloss.xml", CT_SETTINGS),
                    ("/customXml/itemPropsMain.xml", CT_CUSTOMXML_PROPS),
                    ("/customXml/itemPropsGloss.xml", CT_CUSTOMXML_PROPS),
                ],
            ),
        );
        d.set_doc_rels(concat!(
            r#"<Relationship Id="rSet" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settingsMain.xml"/>"#,
            r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
        ));
        d.set(
            "word/_rels/glossary.xml.rels",
            rels_xml(concat!(
                r#"<Relationship Id="rSet" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settingsGloss.xml"/>"#,
                r#"<Relationship Id="rCx" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="../customXml/itemPropsGloss.xml"/>"#,
            )),
        );
        d.set("word/glossary.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#));
        d.set(
            "word/settingsMain.xml",
            format!(r#"<?xml version="1.0"?><w:settings xmlns:w="{W_NS}"><w:attachedSchema w:val="http://example.com/main"/></w:settings>"#),
        );
        d.set(
            "word/settingsGloss.xml",
            format!(r#"<?xml version="1.0"?><w:settings xmlns:w="{W_NS}"><w:attachedSchema w:val="http://example.com/gloss"/></w:settings>"#),
        );
        d.set(
            "customXml/itemPropsMain.xml",
            format!(
                r#"<?xml version="1.0"?><ds:datastoreItem xmlns:ds="{DS_NS}" ds:itemID="{{M}}"><ds:schemaRefs><ds:schemaRef ds:uri="http://example.com/gloss"/></ds:schemaRefs></ds:datastoreItem>"#
            ),
        );
        d.set(
            "customXml/itemPropsGloss.xml",
            format!(
                r#"<?xml version="1.0"?><ds:datastoreItem xmlns:ds="{DS_NS}" ds:itemID="{{G}}"><ds:schemaRefs><ds:schemaRef ds:uri="http://example.com/main"/></ds:schemaRefs></ds:datastoreItem>"#
            ),
        );
        if reverse {
            d.entries.reverse();
        }
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Fail, "reverse {reverse}: {report:?}");
        assert_eq!(report.findings.len(), 1, "{report:?}");
        assert_finding(&report, "CT-MISMATCH", Some("customXml/itemPropsGloss.xml"));
        for part in ["customXml/itemPropsMain.xml", "customXml/itemPropsGloss.xml"] {
            assert!(unattached_schema_notes(&report).any(|note| note.starts_with(&format!("custom XML part {part} "))), "{report:?}");
        }
    }
}

#[test]
fn non_xml_part_with_unsupported_encoding_is_incomplete() {
    // J4: a non-.xml part classified as XML by its content type has its decode error processed.
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/numbering.dat", CT_NUMBERING)]));
    d.set(
        "word/numbering.dat",
        format!(
            r#"<?xml version="1.0" encoding="windows-1252"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.dat"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("word/numbering.dat") && n.contains("windows-1252")),
        "the decode note must name the part and its encoding: {:?}",
        report.coverage_notes
    );
}

#[test]
fn non_xml_malformed_part_is_xml_malformed() {
    // J4: a non-.xml part classified as XML by its content type is run through the normal scanner.
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/styles.dat", CT_STYLES)]));
    d.set("word/styles.dat", format!(r#"<w:styles xmlns:w="{W_NS}"><w:style>"#));
    d.set_doc_rels(
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.dat"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert_finding(&report, "XML-MALFORMED", Some("word/styles.dat"));
}

#[test]
fn non_xml_story_part_references_are_collected() {
    // J4: a non-.xml story part is scanned, so its r:id references are collected and checked.
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/comments.dat", CT_COMMENTS)]));
    d.set(
        "word/comments.dat",
        format!(
            r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}" xmlns:r="{R_NS}"><w:comment w:id="1"><w:p><w:hyperlink r:id="rId9"/></w:p></w:comment></w:comments>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.dat"/>"#,
    );
    d.set_document(r#"<w:p><w:r><w:commentReference w:id="1"/></w:r></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert_finding(&report, "REL-REF-MISSING", Some("word/comments.dat"));
}

#[test]
fn foreign_namespace_alternate_content_close_does_not_break_suppression() {
    // J5(a): inside a skipped mc:AlternateContent branch, a foreign-namespace element also named
    // AlternateContent must not decrement the suppression depth; the still-skipped sibling w:numId
    // 99 must produce no finding.
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/numbering.xml", CT_NUMBERING), ("/word/styles.xml", CT_STYLES)]));
    d.set(
        "word/numbering.xml",
        format!(
            r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
    );
    d.set(
        "word/styles.xml",
        format!(
            r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}" xmlns:mc="{MC_NS}" xmlns:x="urn:example:foreign"><w:style w:type="paragraph" w:styleId="List"><w:pPr><mc:AlternateContent><mc:Choice Requires="w"><x:AlternateContent><x:y/></x:AlternateContent><w:numPr><w:numId w:val="99"/></w:numPr></mc:Choice></mc:AlternateContent><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr></w:style></w:styles>"#
        ),
    );
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    ));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    assert!(
        !report.findings.iter().any(|f| f.rule == "NUM-DANGLING" && f.part.as_deref() == Some("word/styles.xml")),
        "a foreign-namespace same-name close must not unbalance suppression: {:?}",
        report.findings
    );
}

#[test]
fn skipped_nested_num_does_not_clear_active_outer_reference() {
    // J5(b): a skipped nested w:num must not clear the active outer w:num context, so the outer
    // w:abstractNumId stays recorded and checked.
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/numbering.xml", CT_NUMBERING)]));
    d.set(
        "word/numbering.xml",
        format!(
            r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}" xmlns:mc="{MC_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><mc:AlternateContent><mc:Choice Requires="w"><w:num w:numId="9"></w:num></mc:Choice></mc:AlternateContent><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    assert!(
        !report.findings.iter().any(|f| f.rule == "NUM-DANGLING" && f.part.as_deref() == Some("word/numbering.xml")),
        "the skipped nested w:num must not erase the active outer w:abstractNumId: {:?}",
        report.findings
    );
}

/// K1: an Override-only manifest — a rels Default and the main-document Override, but no `xml`
/// Default — gives `[Content_Types].xml` no effective content type and no relationship role. The
/// manifest must still be XML-classified, so an illegal reference inside it cannot escape the
/// scanner and let the package PASS.
#[test]
fn override_only_manifest_illegal_reference_is_reported_at_the_manifest() {
    let mut d = Doc::minimal();
    d.set(
        "[Content_Types].xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/>&#x0;</Types>"#
        ),
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert_finding(&report, "XML-INVALID-CHAR", Some("[Content_Types].xml"));
}

/// K1: the same Override-only manifest, but syntactically malformed, must still be scanned for
/// well-formedness: `XML-MALFORMED` is reported for `[Content_Types].xml` (existing severity
/// policy unchanged: the manifest is reachable, so Error).
#[test]
fn override_only_manifest_malformed_is_xml_malformed() {
    let mut d = Doc::minimal();
    d.set(
        "[Content_Types].xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/>"#
        ),
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert_finding(&report, "XML-MALFORMED", Some("[Content_Types].xml"));
}

/// J4 strengthening: a part whose ONLY XML classification is its relationship role — its content
/// type is neither an `+xml` type nor the rels type, and its name does not end in `.xml` — must
/// still have its decode error processed.
#[test]
fn relationship_only_classified_part_decode_error_is_processed() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/customXml/item1.dat", "application/octet-stream")]));
    // Invalid UTF-8 with no BOM and no XML declaration: a strict decode failure, not a lossy read.
    d.set("customXml/item1.dat", vec![0x3C, 0xFF, 0xFE, 0x3E]);
    d.set_doc_rels(
        r#"<Relationship Id="rCx" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="../customXml/item1.dat"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert_finding(&report, "XML-MALFORMED", Some("customXml/item1.dat"));
}

// ---------------------------------------------------------------------------
// Vocabulary family (PR 3): style id/name collisions and reserved
// vocabulary in styles.xml, collisions in fontTable.xml and
// docProps/custom.xml. Severities and grades were set by the batch-5
// Word for the web fixtures; the reserved-name table is MS-OI29500
// section 17.7.4.9(d)'s.

/// A document whose styles part holds `inner` style definitions.
fn styles_doc(inner: &str) -> Doc {
    let mut d = Doc::minimal();
    d.add_with_override("word/styles.xml", CT_STYLES, format!(r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}">{inner}</w:styles>"#));
    d.set_doc_rels(
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    );
    d
}

#[test]
fn style_dup_id_fires_once_case_folded() {
    // Exact second definition wins silently in Word for the web, and
    // ids differing only by case are one id there. Three definitions,
    // one finding.
    let d = styles_doc(
        r#"<w:style w:type="paragraph" w:styleId="Dup"><w:name w:val="One"/></w:style><w:style w:type="paragraph" w:styleId="DUP"><w:name w:val="Two"/></w:style><w:style w:type="paragraph" w:styleId="Dup"><w:name w:val="Three"/></w:style>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    let f = assert_finding(&report, "STYLE-DUP-ID", Some("word/styles.xml"));
    assert_eq!(f.severity, Severity::Warning);
    assert_eq!(report.findings.iter().filter(|x| x.rule == "STYLE-DUP-ID").count(), 1);
}

#[test]
fn style_dup_name_fires_after_trim_and_fold() {
    let d = styles_doc(
        r#"<w:style w:type="paragraph" w:styleId="A"><w:name w:val="My Style"/></w:style><w:style w:type="paragraph" w:styleId="B"><w:name w:val="  my style"/></w:style>"#,
    );
    let report = validate(&d);
    let f = assert_finding(&report, "STYLE-DUP-NAME", Some("word/styles.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn style_reserved_name_wrong_or_missing_type_fires() {
    let d = styles_doc(
        r#"<w:style w:type="character" w:styleId="Heading1"><w:name w:val="heading 1"/></w:style><w:style w:styleId="QuoteStyle"><w:name w:val="Quote"/></w:style>"#,
    );
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|x| x.rule == "STYLE-RESERVED-NAME").count(), 2, "findings: {:?}", report.findings);
    let f = assert_finding(&report, "STYLE-RESERVED-NAME", Some("word/styles.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn style_reserved_names_with_their_types_are_clean() {
    // The normal built-in form: reserved names WITH their reserved
    // types, and the three reserved ids WITH their reserved types
    // (payload included, as in Word's own output).
    let d = styles_doc(
        r#"<w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/></w:style><w:style w:type="character" w:styleId="Hyperlink"><w:name w:val="Hyperlink"/></w:style><w:style w:type="numbering" w:styleId="NoList"><w:name w:val="No List"/></w:style><w:style w:type="table" w:styleId="TableNormal"><w:name w:val="Normal Table"/><w:tblPr><w:tblCellMar/></w:tblPr></w:style><w:style w:type="character" w:styleId="DefaultParagraphFont"><w:name w:val="Default Paragraph Font"/></w:style><w:style w:type="paragraph" w:styleId="Normal"><w:name w:val="Normal"/></w:style>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    for rule in ["STYLE-DUP-ID", "STYLE-DUP-NAME", "STYLE-RESERVED-NAME", "STYLE-RESERVED-ID", "STYLE-COUNT", "STYLE-ID-LENGTH"] {
        assert!(!has(&report, rule), "{rule} fired: {:?}", report.findings);
    }
}

#[test]
fn style_reserved_id_wrong_type_fires() {
    let d = styles_doc(r#"<w:style w:type="paragraph" w:styleId="TableNormal"><w:name w:val="My Table"/></w:style>"#);
    let report = validate(&d);
    let f = assert_finding(&report, "STYLE-RESERVED-ID", Some("word/styles.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn style_count_over_4079_fires() {
    let mut inner = String::new();
    for i in 0..4080 {
        inner.push_str(&format!(r#"<w:style w:type="paragraph" w:styleId="S{i}"><w:name w:val="Style {i}"/></w:style>"#));
    }
    let d = styles_doc(&inner);
    let report = validate(&d);
    let f = assert_finding(&report, "STYLE-COUNT", Some("word/styles.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn style_id_over_253_chars_fires() {
    let long = "a".repeat(254);
    let d = styles_doc(&format!(r#"<w:style w:type="paragraph" w:styleId="{long}"><w:name w:val="Long"/></w:style>"#));
    let report = validate(&d);
    let f = assert_finding(&report, "STYLE-ID-LENGTH", Some("word/styles.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn malformed_styles_part_fails_as_malformed() {
    // The part itself is XML-checked like every part; the vocabulary
    // pass's own could-not-run note adds INCOMPLETE on top, which the
    // Fail verdict outranks.
    let mut d = Doc::minimal();
    d.add_with_override("word/styles.xml", CT_STYLES, "<w:styles".to_string());
    d.set_doc_rels(
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert_finding(&report, "XML-MALFORMED", Some("word/styles.xml"));
}

#[test]
fn font_dup_name_case_variants_warn() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/fontTable.xml",
        CT_FONT_TABLE,
        format!(
            r#"<?xml version="1.0"?><w:fonts xmlns:w="{W_NS}"><w:font w:name="Calibri"><w:family w:val="swiss"/></w:font><w:font w:name="CALIBRI"><w:family w:val="swiss"/></w:font><w:font w:name="Cambria"><w:family w:val="roman"/></w:font></w:fonts>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rF" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/fontTable" Target="fontTable.xml"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    let f = assert_finding(&report, "FONT-DUP-NAME", Some("word/fontTable.xml"));
    assert_eq!(f.severity, Severity::Warning);
    assert_eq!(report.findings.iter().filter(|x| x.rule == "FONT-DUP-NAME").count(), 1);
}

#[test]
fn prop_dup_name_is_an_error() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "docProps/custom.xml",
        CT_CUSTOM_PROPS,
        r#"<?xml version="1.0"?><Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/custom-properties" xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes"><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="2" name="Reviewer"><vt:lpwstr>A</vt:lpwstr></property><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="REVIEWER"><vt:lpwstr>B</vt:lpwstr></property></Properties>"#.to_string(),
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    let f = assert_finding(&report, "PROP-DUP-NAME", Some("docProps/custom.xml"));
    assert_eq!(f.severity, Severity::Error);
}

#[test]
fn vocab_suppressed_style_end_does_not_close_the_definition() {
    // A suppressed AlternateContent branch containing an element also
    // named w:style: its end tag must not close the outer definition
    // before the definition's own w:name arrives.
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/styles.xml",
        CT_STYLES,
        format!(
            r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><w:style w:type="character" w:styleId="A"><mc:AlternateContent><mc:Fallback><w:style></w:style></mc:Fallback></mc:AlternateContent><w:name w:val="heading 1"/></w:style></w:styles>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    );
    let report = validate(&d);
    assert_finding(&report, "STYLE-RESERVED-NAME", Some("word/styles.xml"));
}

#[test]
fn vocab_nested_style_neither_opens_nor_steals_the_name() {
    // Malformed nesting: the inner w:style is not a direct child of
    // the root, so it opens nothing, and its w:name is not a direct
    // child of the outer style either - the outer style keeps no name
    // and no reserved-name finding may fire.
    let d = styles_doc(
        r#"<w:style w:type="character" w:styleId="Outer"><w:style w:type="paragraph" w:styleId="Inner"><w:name w:val="heading 1"/></w:style></w:style>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "STYLE-RESERVED-NAME"), "findings: {:?}", report.findings);
}

#[test]
fn vocab_first_name_element_owns_the_slot() {
    // The first w:name has no value; a later sibling must not replace
    // it, so this character style has no primary name to reserve.
    let d = styles_doc(r#"<w:style w:type="character" w:styleId="A"><w:name/><w:name w:val="heading 1"/></w:style>"#);
    let report = validate(&d);
    assert!(!has(&report, "STYLE-RESERVED-NAME"), "findings: {:?}", report.findings);
}

#[test]
fn style_reserved_id_with_omitted_type_is_not_flagged() {
    let d = styles_doc(r#"<w:style w:styleId="TableNormal"><w:name w:val="Plain Name"/></w:style>"#);
    let report = validate(&d);
    assert!(!has(&report, "STYLE-RESERVED-ID"), "findings: {:?}", report.findings);
}

#[test]
fn font_three_way_collision_reports_once() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/fontTable.xml",
        CT_FONT_TABLE,
        format!(
            r#"<?xml version="1.0"?><w:fonts xmlns:w="{W_NS}"><w:font w:name="Calibri"/><w:font w:name="CALIBRI"/><w:font w:name="calibri"/></w:fonts>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rF" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/fontTable" Target="fontTable.xml"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|x| x.rule == "FONT-DUP-NAME").count(), 1, "findings: {:?}", report.findings);
}

#[test]
fn prop_three_way_collision_reports_once() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "docProps/custom.xml",
        CT_CUSTOM_PROPS,
        r#"<?xml version="1.0"?><Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/custom-properties" xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes"><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="2" name="Reviewer"><vt:lpwstr>A</vt:lpwstr></property><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="REVIEWER"><vt:lpwstr>B</vt:lpwstr></property><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="4" name="reviewer"><vt:lpwstr>C</vt:lpwstr></property></Properties>"#.to_string(),
    );
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|x| x.rule == "PROP-DUP-NAME").count(), 1, "findings: {:?}", report.findings);
}

// ---------------------------------------------------------------------------
// #5982: the customXml row of CT-MISMATCH is consumption-sensitive. A
// customXml-typed relationship consumed by a w:contentPart is governed
// by CONTENTPART-TYPE (text/xml), not by the application/xml pairing.

#[test]
fn ct_mismatch_customxml_consumed_by_contentpart_is_scoped_out() {
    // The ECMA-376 section 17.3.3.2 shape: a contentPart reaching a
    // text/xml part through a customXml relationship. Batch b6: Word
    // for the web opens this cleanly.
    let d = content_part_doc(
        &one_content_part("rIdCP"),
        r#"<Relationship Id="rIdCP" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="customXml/item1.xml"/>"#,
        "word/customXml/item1.xml",
        "text/xml",
    );
    let report = validate(&d);
    assert!(!has(&report, "CT-MISMATCH"), "findings: {:?}", report.findings);
    assert!(!has(&report, "CONTENTPART-TYPE"), "findings: {:?}", report.findings);
}

#[test]
fn ct_mismatch_contentpart_image_target_reports_contentpart_only() {
    // The same relationship reaching an image part: CONTENTPART-TYPE
    // fires (the batch-b6 banner case); CT-MISMATCH stays out of it.
    let d = content_part_doc(
        &one_content_part("rIdCP"),
        r#"<Relationship Id="rIdCP" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="data/blob.bin"/>"#,
        "word/data/blob.bin",
        "image/png",
    );
    let report = validate(&d);
    assert_finding(&report, "CONTENTPART-TYPE", Some("word/document.xml"));
    assert!(!has(&report, "CT-MISMATCH"), "findings: {:?}", report.findings);
}

#[test]
fn ct_mismatch_customxml_not_consumed_still_fires() {
    // No contentPart anywhere: a customXml relationship reaching a
    // text/xml part keeps the application/xml expectation.
    let mut d = Doc::minimal();
    d.add_with_override("word/customXml/item1.xml", "text/xml", b"<root/>".to_vec());
    d.set_doc_rels(
        r#"<Relationship Id="rIdX" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="customXml/item1.xml"/>"#,
    );
    let report = validate(&d);
    assert_finding(&report, "CT-MISMATCH", Some("word/customXml/item1.xml"));
}

#[test]
fn ct_mismatch_duplicate_id_exemption_follows_the_resolved_relationship() {
    // The id is duplicated: the first relationship (the one
    // CONTENTPART-TYPE resolves for the contentPart) reaches a
    // text/xml part and is exempt; the duplicate reaches an image
    // part and is NOT the consumed relationship, so the pairing
    // applies to it. REL-DUP-ID fires on the duplication itself.
    let mut d = Doc::minimal();
    d.set_document(&one_content_part("rIdCP"));
    d.set(
        "word/_rels/document.xml.rels",
        rels_xml(
            r#"<Relationship Id="rIdCP" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="customXml/item1.xml"/><Relationship Id="rIdCP" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="media/pic.png"/>"#,
        ),
    );
    d.add_with_override("word/customXml/item1.xml", "text/xml", b"<root/>".to_vec());
    d.add_with_override("word/media/pic.png", "image/png", b"PNG".to_vec());
    let report = validate(&d);
    assert_finding(&report, "REL-DUP-ID", Some("word/_rels/document.xml.rels"));
    assert_finding(&report, "CT-MISMATCH", Some("word/media/pic.png"));
    assert!(!has(&report, "CONTENTPART-TYPE"), "findings: {:?}", report.findings);
}

/// Skipped text/xml references exempt the customXml pairing; application/xml needs no exemption.
#[test]
fn ct_mismatch_skipped_contentpart_is_exemption_only() {
    for element in [r#"<w:contentPart r:id="rIdCP"/>"#, r#"<w:contentPart r:id="rIdCP"></w:contentPart>"#] {
        for ct in ["text/xml", "application/xml"] {
            let markup =
                format!(r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">{element}</mc:Choice><mc:Fallback/></mc:AlternateContent></w:p>"#);
            let d = content_part_doc(
                &markup,
                r#"<Relationship Id="rIdCP" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="data.xml"/>"#,
                "word/data.xml",
                ct,
            );
            let report = validate(&d);
            assert!(!has(&report, "CT-MISMATCH"), "{ct}, {element}: {:?}", report.findings);
            assert!(!has(&report, "CONTENTPART-TYPE"), "{ct}, {element}: {:?}", report.findings);
            assert_eq!(report.verdict, Verdict::Pass, "{ct}, {element}: {:?}", report.findings);
            assert!(report.coverage_notes.iter().any(|n| n.contains("AlternateContent")), "{:?}", report.coverage_notes);
        }
    }
}

/// Skipped references to other declared types retain CT-MISMATCH without gaining CONTENTPART-TYPE.
#[test]
fn ct_mismatch_skipped_contentpart_wrong_type_is_not_exempt() {
    for element in [r#"<w:contentPart r:id="rIdCP"/>"#, r#"<w:contentPart r:id="rIdCP"></w:contentPart>"#] {
        for ct in ["application/octet-stream", "application/inkml+xml", "image/png"] {
            let markup =
                format!(r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">{element}</mc:Choice><mc:Fallback/></mc:AlternateContent></w:p>"#);
            let d = content_part_doc(
                &markup,
                r#"<Relationship Id="rIdCP" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="data.xml"/>"#,
                "word/data.xml",
                ct,
            );
            let report = validate(&d);
            assert_finding(&report, "CT-MISMATCH", Some("word/data.xml"));
            assert!(!has(&report, "CONTENTPART-TYPE"), "{ct}, {element}: {:?}", report.findings);
            assert_eq!(report.verdict, Verdict::Fail, "{ct}, {element}: {:?}", report.findings);
            assert!(report.coverage_notes.iter().any(|n| n.contains("AlternateContent")), "{:?}", report.coverage_notes);
        }
    }
}

/// Active and skipped references in the same owner must both survive the pairing exemption index.
#[test]
fn ct_mismatch_active_and_skipped_contentparts_are_both_exempt() {
    let markup = format!(
        r#"{}<w:p><mc:AlternateContent><mc:Fallback><w:contentPart r:id="rIdSkipped"/></mc:Fallback></mc:AlternateContent></w:p>"#,
        one_content_part("rIdCP")
    );
    let d = content_part_doc(
        &markup,
        r#"<Relationship Id="rIdCP" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="data.xml"/><Relationship Id="rIdSkipped" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="data.xml"/>"#,
        "word/data.xml",
        "text/xml",
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "{:?}", report.findings);
    assert!(!has(&report, "CT-MISMATCH"), "{:?}", report.findings);
    assert!(!has(&report, "CONTENTPART-TYPE"), "{:?}", report.findings);
}

/// Native Word 2010 contentParts only exempt their InkML pairing, including inside skipped branches.
#[test]
fn ct_mismatch_native_ink_contentpart_is_exemption_only() {
    for element in [
        format!(r#"<w14:contentPart xmlns:w14="{W14_NS}" r:id="rIdInk"/>"#),
        format!(r#"<w14:contentPart xmlns:w14="{W14_NS}" r:id="rIdInk"></w14:contentPart>"#),
    ] {
        for skipped in [false, true] {
            let drawing = format!(
                r#"<w:drawing><wp:inline><wp:extent cx="12700" cy="12700"/><wp:docPr id="1" name="Ink"/><a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingInk">{element}</a:graphicData></a:graphic></wp:inline></w:drawing>"#
            );
            let content = if skipped {
                format!(r#"<mc:AlternateContent><mc:Choice Requires="w">{drawing}</mc:Choice><mc:Fallback/></mc:AlternateContent>"#)
            } else {
                drawing
            };
            let mut d = content_part_doc(
                &format!("<w:p><w:r>{content}</w:r></w:p>"),
                r#"<Relationship Id="rIdInk" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="ink.xml"/>"#,
                "word/ink.xml",
                "application/inkml+xml",
            );
            d.set("word/ink.xml", r#"<ink xmlns="http://www.w3.org/2003/InkML"/>"#);
            let report = validate(&d);
            assert!(!has(&report, "CT-MISMATCH"), "skipped={skipped}, {element}: {:?}", report.findings);
            assert!(!has(&report, "CONTENTPART-TYPE"), "{:?}", report.findings);
            assert_eq!(report.verdict, Verdict::Pass, "{:?}", report.findings);
        }
    }
}

/// Neither an unused InkML part, an unrelated namespace, nor a non-InkML target gains the native exemption.
#[test]
fn ct_mismatch_native_ink_exemption_stays_scoped() {
    let native = format!(r#"<w:p><w:r><w14:contentPart xmlns:w14="{W14_NS}" r:id="rIdCP"/></w:r></w:p>"#);
    let foreign = r#"<w:p><w:r><other:contentPart xmlns:other="urn:example:other" r:id="rIdCP"/></w:r></w:p>"#;
    for (markup, ct) in [("<w:p/>", "application/inkml+xml"), (foreign, "application/inkml+xml"), (native.as_str(), "text/xml")] {
        let d = content_part_doc(
            markup,
            r#"<Relationship Id="rIdCP" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="data.xml"/>"#,
            "word/data.xml",
            ct,
        );
        let report = validate(&d);
        assert_finding(&report, "CT-MISMATCH", Some("word/data.xml"));
        assert!(!has(&report, "CONTENTPART-TYPE"), "{:?}", report.findings);
    }
    // The brief's literal w:contentPart remains governed by its existing text/xml rule.
    let d = content_part_doc(
        &one_content_part("rIdCP"),
        r#"<Relationship Id="rIdCP" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="data.xml"/>"#,
        "word/data.xml",
        "application/inkml+xml",
    );
    let report = validate(&d);
    assert_finding(&report, "CONTENTPART-TYPE", Some("word/document.xml"));
    assert!(!has(&report, "CT-MISMATCH"), "{:?}", report.findings);
}

/// Finding 1: an unrecorded relationship is unknown, not missing.
#[test]
fn fredapps_1_truncated_relationships() {
    let mut d = Doc::minimal();
    let rels: String = (0..20_001).map(|i| format!(r#"<Relationship Id="r{i}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.org/" TargetMode="External"/>"#)).collect();
    d.set_doc_rels(&rels);
    d.set_document(r#"<w:p><w:hyperlink r:id="r20000"><w:r><w:t>Link</w:t></w:r></w:hyperlink></w:p>"#);
    let report = validate_bytes(&d.build());
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(!has(&report, "REL-REF-MISSING"), "{report:?}");
}

/// Finding 1: an omitted Override may supersede a recorded Default.
#[test]
fn fredapps_1_truncated_content_types() {
    let mut d = Doc::minimal();
    let defaults: Vec<_> = (0..20_000).map(|i| (format!("ext{i}"), "application/xml")).collect();
    let defaults: Vec<_> = defaults.iter().map(|(ext, ct)| (ext.as_str(), *ct)).collect();
    d.set("[Content_Types].xml", content_types_xml(&defaults, &[]));
    let report = validate_bytes(&d.build());
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(!has(&report, "CT-MAIN-TYPE"), "{report:?}");
}

/// Finding 2: complete official URIs establish entry points; Strict remains an unsupported profile.
#[test]
fn fredapps_2_office_document_uri() {
    for (kind, valid) in [
        ("urn:custom/officeDocument", false),
        ("http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument", true),
        ("http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument", true),
    ] {
        let mut d = Doc::minimal();
        d.set("_rels/.rels", rels_xml(&format!(r#"<Relationship Id="r1" Type="{kind}" Target="word/document.xml"/>"#)));
        let report = validate_bytes(&d.build());
        assert_eq!(has(&report, "PKG-NO-MAIN"), !valid, "{kind}: {report:?}");
        if valid {
            let expected =
                if kind == "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" { Verdict::Incomplete } else { Verdict::Pass };
            assert_eq!(report.verdict, expected, "{report:?}");
        }
    }
}

/// Finding 3: declarations must have the OPC namespace and direct OPC container.
#[test]
fn fredapps_3_relationship_namespaces_and_container() {
    let ns = "http://schemas.openxmlformats.org/package/2006/relationships";
    let rel = r#"<Relationship Id="r1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#;
    for xml in [
        format!(r#"<Relationships xmlns="urn:not-opc">{rel}</Relationships>"#),
        format!(r#"<Relationships xmlns="{ns}">{}</Relationships>"#, rel.replace("<Relationship ", r#"<Relationship xmlns="urn:not-opc" "#)),
        format!(r#"<Other xmlns="{ns}">{rel}</Other>"#),
        format!(r#"<Relationships xmlns="{ns}"><Other>{rel}</Other></Relationships>"#),
    ] {
        let mut d = Doc::minimal();
        d.set("_rels/.rels", xml.clone());
        let report = validate_bytes(&d.build());
        assert!(has(&report, "PKG-NO-MAIN"), "{xml}: {report:?}");
    }
}

/// Finding 3: a foreign content-types root must not declare the main part's type.
#[test]
fn fredapps_3_content_type_namespaces_and_container() {
    let mut d = Doc::minimal();
    let original = String::from_utf8(d.get("[Content_Types].xml").to_vec()).unwrap();
    for xml in [
        original.replace("http://schemas.openxmlformats.org/package/2006/content-types", "urn:not-opc"),
        original.replace("<Override ", r#"<Override xmlns="urn:not-opc" "#),
        original.replace("<Override ", "<Other><Override ").replace("</Types>", "</Other></Types>"),
    ] {
        d.set("[Content_Types].xml", xml.clone());
        let report = validate_bytes(&d.build());
        assert!(has(&report, "CT-MAIN-TYPE"), "{xml}: {report:?}");
    }
}

/// A correctly typed and related decimal-ID definition with a matching reference.
fn fredapps_id_doc(kind: &str, ct: &str, def: &str, reference: &str, duplicate: Option<&str>) -> Doc {
    let mut d = Doc::minimal();
    let definitions = format!(
        r#"<w:{kind} w:id="{def}"><w:p/></w:{kind}>{}"#,
        duplicate.map(|id| format!(r#"<w:{kind} w:id="{id}"><w:p/></w:{kind}>"#)).unwrap_or_default()
    );
    d.add_with_override(&format!("word/{kind}s.xml"), ct, format!(r#"<w:{kind}s xmlns:w="{W_NS}">{definitions}</w:{kind}s>"#));
    d.set_doc_rels(&format!(
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}s" Target="{kind}s.xml"/>"#
    ));
    d.set_document(&format!(r#"<w:p><w:r><w:{kind}Reference w:id="{reference}"/></w:r></w:p>"#));
    d
}

/// Finding 4: decimal joins accept signed and leading-zero forms without integer overflow.
#[test]
fn fredapps_4_decimal_joins() {
    for (kind, ct) in [("footnote", CT_FOOTNOTES), ("endnote", CT_ENDNOTES), ("comment", CT_COMMENTS)] {
        for (def, reference) in
            [("1", "01"), ("+0001", "1"), ("-01", "-1"), ("-0", "+000"), ("999999999999999999999999999999", "+0999999999999999999999999999999")]
        {
            let report = validate_bytes(&fredapps_id_doc(kind, ct, def, reference, None).build());
            assert_eq!(report.verdict, Verdict::Pass, "{kind} {def}/{reference}: {report:?}");
            assert!(!report.coverage_notes.iter().any(|n| n.contains("never referenced")), "{report:?}");
        }
    }
}

/// Finding 4: equivalent decimal spellings also collide within a definition part.
#[test]
fn fredapps_4_decimal_duplicates() {
    for (kind, ct, rule) in [("footnote", CT_FOOTNOTES, "NOTE-DUP"), ("endnote", CT_ENDNOTES, "NOTE-DUP"), ("comment", CT_COMMENTS, "ID-COMMENT-DUP")]
    {
        let report = validate_bytes(&fredapps_id_doc(kind, ct, "1", "1", Some("+01")).build());
        assert!(has(&report, rule), "{kind}: {report:?}");
    }
}

/// Main and glossary each reach their own definition part and reference their own ID.
fn fredapps_owner_doc(kind: &str, ct: &str, main_id: &str, gloss_id: &str) -> Doc {
    let mut d = fredapps_id_doc(kind, ct, main_id, "1", None);
    let main_rels = String::from_utf8(d.get("word/_rels/document.xml.rels").to_vec()).unwrap();
    d.set("word/_rels/document.xml.rels", main_rels.replace("</Relationships>", r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/></Relationships>"#));
    d.add_with_override("word/glossary.xml", CT_GLOSSARY, format!(r#"<w:glossaryDocument xmlns:w="{W_NS}"><w:docParts><w:docPart><w:docPartBody><w:p><w:r><w:{kind}Reference w:id="1"/></w:r></w:p></w:docPartBody></w:docPart></w:docParts></w:glossaryDocument>"#));
    d.add_with_override(
        &format!("word/gloss-{kind}s.xml"),
        ct,
        format!(r#"<w:{kind}s xmlns:w="{W_NS}"><w:{kind} w:id="{gloss_id}"><w:p/></w:{kind}></w:{kind}s>"#),
    );
    d.set(
        "word/_rels/glossary.xml.rels",
        rels_xml(&format!(
            r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}s" Target="gloss-{kind}s.xml"/>"#
        )),
    );
    d
}

/// Finding 5: IDs may repeat between independently owned definition parts.
#[test]
fn fredapps_5_owner_duplicates() {
    for (kind, ct) in [("footnote", CT_FOOTNOTES), ("endnote", CT_ENDNOTES), ("comment", CT_COMMENTS)] {
        let report = validate_bytes(&fredapps_owner_doc(kind, ct, "1", "1").build());
        assert_eq!(report.verdict, Verdict::Pass, "{kind}: {report:?}");
    }
}

/// Finding 5: another owner's definition cannot satisfy a missing reference in either direction.
#[test]
fn fredapps_5_owner_missing() {
    for (kind, ct, rule) in [("footnote", CT_FOOTNOTES, "REF-NOTE"), ("endnote", CT_ENDNOTES, "REF-NOTE"), ("comment", CT_COMMENTS, "ID-COMMENT-REF")]
    {
        for (main_id, gloss_id, part) in [("2", "1", "word/document.xml"), ("1", "2", "word/glossary.xml")] {
            let report = validate_bytes(&fredapps_owner_doc(kind, ct, main_id, gloss_id).build());
            assert_finding(&report, rule, Some(part));
        }
    }
}

/// Finding 1: known duplicate declarations remain errors even when later ones are unexamined.
#[test]
fn fredapps_1_partial_sets_retain_proven_errors() {
    let mut d = Doc::minimal();
    let rels: String = (0usize..20_001).map(|i| format!(r#"<Relationship Id="r{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.org/" TargetMode="External"/>"#, i.saturating_sub(1))).collect();
    d.set_doc_rels(&rels);
    let report = validate_bytes(&d.build());
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert_finding(&report, "REL-DUP-ID", Some("word/_rels/document.xml.rels"));
    assert!(report.coverage_notes.iter().any(|n| n.contains("later ones were not recorded")));

    let defaults: Vec<_> = (0..20_000).map(|i| (format!("ext{i}"), "application/xml")).collect();
    let mut defaults: Vec<_> = defaults.iter().map(|(ext, ct)| (ext.as_str(), *ct)).collect();
    defaults.insert(0, ("xml", "application/xml"));
    d.set_doc_rels("");
    d.set("[Content_Types].xml", content_types_xml(&defaults, &[]));
    let report = validate_bytes(&d.build());
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert_finding(&report, "CT-DUP-DEFAULT", Some("[Content_Types].xml"));
    assert!(!has(&report, "CT-MAIN-TYPE"), "{report:?}");
}

/// Finding 1: a main relationship beyond the scan limit is unknown, not absent.
#[test]
fn fredapps_1_truncated_package_relationships() {
    let mut d = Doc::minimal();
    let mut rels: String =
        (0..20_000).map(|i| format!(r#"<Relationship Id="r{i}" Type="urn:custom" Target="https://example.org/" TargetMode="External"/>"#)).collect();
    rels.push_str(r#"<Relationship Id="rMain" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#);
    d.set("_rels/.rels", rels_xml(&rels));
    let report = validate_bytes(&d.build());
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(!has(&report, "PKG-NO-MAIN"), "{report:?}");
}

/// Finding 3: prefix spelling and empty versus expanded declaration syntax do not affect OPC identity.
#[test]
fn fredapps_3_prefixed_opc_declarations() {
    let mut d = Doc::minimal();
    for name in ["_rels/.rels", "[Content_Types].xml"] {
        let mut xml = String::from_utf8(d.get(name).to_vec()).unwrap();
        xml = xml.replace("xmlns=", "xmlns:opc=");
        for tag in ["Relationships", "Relationship", "Types", "Override", "Default"] {
            xml = xml.replace(&format!("<{tag} "), &format!("<opc:{tag} ")).replace(&format!("</{tag}>"), &format!("</opc:{tag}>"));
        }
        // Exercise nonempty child-element syntax as well as self-closing syntax.
        xml = xml.replace("/>", "></opc:Relationship>");
        if name == "[Content_Types].xml" {
            xml = xml.replace("></opc:Relationship>", "/>");
        }
        d.set(name, xml);
    }
    let report = validate_bytes(&d.build());
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
}

/// Finding 5: an unreadable glossary definition cannot suppress a proven missing main ID.
#[test]
fn fredapps_5_unreadable_definition_is_local() {
    for (kind, ct, rule) in [("footnote", CT_FOOTNOTES, "REF-NOTE"), ("endnote", CT_ENDNOTES, "REF-NOTE"), ("comment", CT_COMMENTS, "ID-COMMENT-REF")]
    {
        let d = fredapps_owner_doc(kind, ct, "2", "1");
        let bytes = corrupt_entry_data(&d.build(), &format!("word/gloss-{kind}s.xml"));
        let report = validate_bytes(&bytes);
        assert_finding(&report, rule, Some("word/document.xml"));
        assert!(!report.findings.iter().any(|f| f.rule == rule && f.part.as_deref() == Some("word/glossary.xml")), "{report:?}");
    }
}

/// Finding 5: an unreadable definition source leaves its owner's unresolved reference INCOMPLETE.
#[test]
fn fredapps_5_unreadable_definition_is_incomplete() {
    for (kind, ct, rule) in [("footnote", CT_FOOTNOTES, "REF-NOTE"), ("endnote", CT_ENDNOTES, "REF-NOTE"), ("comment", CT_COMMENTS, "ID-COMMENT-REF")]
    {
        let d = fredapps_owner_doc(kind, ct, "1", "2");
        let bytes = corrupt_entry_data(&d.build(), &format!("word/gloss-{kind}s.xml"));
        let report = validate_bytes(&bytes);
        assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
        assert!(!has(&report, rule), "{report:?}");
    }
}

/// Finding 5: a glossary reference cannot mark a main-owned comment as referenced.
#[test]
fn fredapps_5_unreferenced_comments_are_scoped() {
    let mut d = fredapps_owner_doc("comment", CT_COMMENTS, "1", "1");
    d.set_document("<w:p/>");
    let report = validate_bytes(&d.build());
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert!(report.coverage_notes.iter().any(|n| n.contains("in word/comments.xml is never referenced")), "{report:?}");
    assert!(!report.coverage_notes.iter().any(|n| n.contains("in word/gloss-comments.xml is never referenced")), "{report:?}");
}

/// Round 2 item 1: malformed declarations suppress a join only with explicit INCOMPLETE coverage.
#[test]
fn round2_malformed_story_relationships() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:hyperlink r:id="missing"><w:r><w:t>x</w:t></w:r></w:hyperlink></w:p>"#);
    d.set("word/_rels/document.xml.rels", r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship"#);
    let report = validate_bytes(&d.build());
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(!has(&report, "REL-REF-MISSING"), "{report:?}");
    assert!(report.coverage_notes.iter().any(|n| n.contains("document.xml.rels") && n.contains("declarations")), "{report:?}");
    d.set_document(r#"<w:p><w:r><w:commentReference w:id="9"/></w:r></w:p>"#);
    d.add_with_override(
        "word/comments.xml",
        CT_COMMENTS,
        format!(r#"<w:comments xmlns:w="{W_NS}"><w:comment w:id="1"><w:p/></w:comment><w:comment w:id="1"><w:p/></w:comment></w:comments>"#),
    );
    // The malformed main relationships cannot reach the comments part, so the package root does.
    d.link_package("comments", "word/comments.xml");
    let report = validate_bytes(&d.build());
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert_finding(&report, "ID-COMMENT-DUP", Some("word/comments.xml"));
    assert!(report.coverage_notes.iter().any(|n| n.contains("document.xml.rels") && n.contains("declarations")), "{report:?}");
}

/// A glossary header remains identifiable when its ownership relationship cannot be examined.
fn round2_unknown_owner_doc(capped: bool) -> Doc {
    let mut d = fredapps_owner_doc("comment", CT_COMMENTS, "2", "1");
    d.set_document(r#"<w:p><w:r><w:commentReference w:id="2"/></w:r></w:p>"#);
    d.add_with_override(
        "word/gloss-header.xml",
        CT_HEADER,
        format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p><w:r><w:commentReference w:id="1"/></w:r></w:p></w:hdr>"#),
    );
    if capped {
        let mut rels: String = (0..20_000)
            .map(|i| format!(r#"<Relationship Id="pad{i}" Type="urn:custom" Target="https://example.org/" TargetMode="External"/>"#))
            .collect();
        rels.push_str(r#"<Relationship Id="rH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="gloss-header.xml"/><Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="gloss-comments.xml"/>"#);
        d.set("word/_rels/glossary.xml.rels", rels_xml(&rels));
    }
    d
}

/// Round 2 item 2: unknown ownership cannot prove missing IDs, while main remains checkable.
fn round2_check_unknown_owner(capped: bool) {
    for missing_main in [false, true] {
        let mut d = round2_unknown_owner_doc(capped);
        if missing_main {
            d.set_document(r#"<w:p><w:r><w:commentReference w:id="9"/></w:r></w:p>"#);
        }
        let zip = d.build();
        let bytes = if capped { zip } else { corrupt_entry_data(&zip, "word/_rels/glossary.xml.rels") };
        let report = validate_bytes(&bytes);
        assert!(!report.findings.iter().any(|f| f.rule == "ID-COMMENT-REF" && f.part.as_deref() == Some("word/gloss-header.xml")), "{report:?}");
        assert_eq!(report.verdict, if missing_main { Verdict::Fail } else { Verdict::Incomplete }, "{report:?}");
        if missing_main {
            assert_finding(&report, "ID-COMMENT-REF", Some("word/document.xml"));
        }
    }
}

/// Round 2 item 2: unreadable glossary relationships leave header ownership unknown.
#[test]
fn round2_unreadable_ownership_discovery() {
    round2_check_unknown_owner(false);
}

/// Round 2 item 2: a valid ownership declaration beyond the cutoff is unknown too.
#[test]
fn round2_capped_ownership_discovery() {
    round2_check_unknown_owner(true);
}

/// Build fully related main/glossary special-note definitions and settings listings.
fn round2_note_pr_doc(kind: &str, ct: &str, reverse: bool, dangling: bool) -> Doc {
    let mut d = fredapps_owner_doc(kind, ct, "-1", "-1");
    d.set_document("<w:p/>");
    d.set("word/glossary.xml", format!(r#"<w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#));
    for gloss in [false, true] {
        let prefix = if gloss { "gloss-" } else { "" };
        let defined = !dangling || gloss != reverse;
        let note = if defined { format!(r#"<w:{kind} w:id="-1" w:type="separator"><w:p/></w:{kind}>"#) } else { String::new() };
        d.set(&format!("word/{prefix}{kind}s.xml"), format!(r#"<w:{kind}s xmlns:w="{W_NS}">{note}</w:{kind}s>"#));
        let listed = dangling || gloss != reverse;
        let listing = if listed { format!(r#"<w:{kind}Pr><w:{kind} w:id="-1"/></w:{kind}Pr>"#) } else { String::new() };
        d.add_with_override(&format!("word/{prefix}settings.xml"), CT_SETTINGS, format!(r#"<w:settings xmlns:w="{W_NS}">{listing}</w:settings>"#));
        let rp = if gloss { "word/_rels/glossary.xml.rels" } else { "word/_rels/document.xml.rels" };
        let rels = String::from_utf8(d.get(rp).to_vec()).unwrap();
        d.set(rp, rels.replace("</Relationships>", &format!(r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="{prefix}settings.xml"/></Relationships>"#)));
    }
    d
}

/// A listing or definition in the other owner cannot discharge either special-note join direction.
fn round2_check_note_pr(kind: &str, ct: &str, dangling: bool) {
    for reverse in [false, true] {
        let d = round2_note_pr_doc(kind, ct, reverse, dangling);
        let report = validate_bytes(&d.build());
        let rule = if dangling { "NOTE-PR-DANGLING" } else { "NOTE-PR-LISTING" };
        assert_eq!(report.findings.iter().filter(|f| f.rule == rule).count(), 1, "{kind}, reverse {reverse}: {report:?}");
        if !dangling {
            let part = if reverse { format!("word/gloss-{kind}s.xml") } else { format!("word/{kind}s.xml") };
            assert_finding(&report, rule, Some(&part));
            assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
        }
    }
}

/// Round 2 item 3: footnote separator listings are owner local.
#[test]
fn round2_footnote_listing_ownership() {
    round2_check_note_pr("footnote", CT_FOOTNOTES, false);
}

/// Round 2 item 3: endnote separator listings are owner local.
#[test]
fn round2_endnote_listing_ownership() {
    round2_check_note_pr("endnote", CT_ENDNOTES, false);
}

/// Round 2 item 3: a glossary footnote cannot satisfy a main settings listing, or vice versa.
#[test]
fn round2_footnote_dangling_ownership() {
    round2_check_note_pr("footnote", CT_FOOTNOTES, true);
}

/// Round 2 item 3: a glossary endnote cannot satisfy a main settings listing, or vice versa.
#[test]
fn round2_endnote_dangling_ownership() {
    round2_check_note_pr("endnote", CT_ENDNOTES, true);
}

/// Round 2 item 4: rejected custom officeDocument URIs must not produce a false absent-target explanation.
#[test]
fn round2_custom_main_diagnostic() {
    let mut d = Doc::minimal();
    d.set("_rels/.rels", rels_xml(r#"<Relationship Id="rMain" Type="urn:custom/officeDocument" Target="word/document.xml"/>"#));
    let report = validate_bytes(&d.build());
    let finding = assert_finding(&report, "PKG-NO-MAIN", None);
    assert!(finding.message.contains("no officeDocument relationship"), "{report:?}");
}

/// Round 2 item 5: unreadable story references cannot establish that a comment is never referenced.
#[test]
fn round2_unreadable_comment_references() {
    let d = fredapps_owner_doc("comment", CT_COMMENTS, "1", "1");
    let bytes = corrupt_entry_data(&d.build(), "word/document.xml");
    let report = validate_bytes(&bytes);
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(!report.coverage_notes.iter().any(|n| n.contains("in word/comments.xml is never referenced")), "{report:?}");
}

/// Round 2 item 2 control: once the glossary relationships are readable, its header joins normally.
#[test]
fn round2_established_header_ownership() {
    let mut d = round2_unknown_owner_doc(false);
    let rels = String::from_utf8(d.get("word/_rels/glossary.xml.rels").to_vec()).unwrap();
    d.set("word/_rels/glossary.xml.rels", rels.replace("</Relationships>", r#"<Relationship Id="rH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="gloss-header.xml"/></Relationships>"#));
    assert_eq!(validate_bytes(&d.build()).verdict, Verdict::Pass);
    d.set("word/gloss-header.xml", format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p><w:r><w:commentReference w:id="2"/></w:r></w:p></w:hdr>"#));
    let report = validate_bytes(&d.build());
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert_finding(&report, "ID-COMMENT-REF", Some("word/gloss-header.xml"));
}

/// Round 2 item 3 control: complete corresponding listings satisfy both owners in both families.
#[test]
fn round2_owner_note_listings_satisfied() {
    for (kind, ct) in [("footnote", CT_FOOTNOTES), ("endnote", CT_ENDNOTES)] {
        let mut d = round2_note_pr_doc(kind, ct, false, false);
        d.set("word/settings.xml", format!(r#"<w:settings xmlns:w="{W_NS}"><w:{kind}Pr><w:{kind} w:id="-1"/></w:{kind}Pr></w:settings>"#));
        let report = validate_bytes(&d.build());
        assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
        assert!(!has(&report, "NOTE-PR-LISTING") && !has(&report, "NOTE-PR-DANGLING"), "{report:?}");
    }
}

/// Round 2 item 3: an unreadable listing source suppresses its join, retaining the other owner's error.
#[test]
fn round2_unreadable_note_listing_is_local() {
    for (kind, ct) in [("footnote", CT_FOOTNOTES), ("endnote", CT_ENDNOTES)] {
        let d = round2_note_pr_doc(kind, ct, false, false);
        let incomplete = validate_bytes(&corrupt_entry_data(&d.build(), "word/settings.xml"));
        assert_eq!(incomplete.verdict, Verdict::Incomplete, "{incomplete:?}");
        assert!(!has(&incomplete, "NOTE-PR-LISTING"), "{incomplete:?}");
        let retained = validate_bytes(&corrupt_entry_data(&d.build(), "word/gloss-settings.xml"));
        assert_eq!(retained.verdict, Verdict::Fail, "{retained:?}");
        assert_finding(&retained, "NOTE-PR-LISTING", Some(&format!("word/{kind}s.xml")));
        assert!(retained.coverage_notes.iter().any(|n| n.contains("footnotePr/endnotePr")), "{retained:?}");
    }
}

/// Round 2 item 1: malformed manifest declarations also carry explicit incomplete coverage.
#[test]
fn round2_malformed_content_types() {
    let mut d = Doc::minimal();
    let ct = String::from_utf8(d.get("[Content_Types].xml").to_vec()).unwrap();
    d.set("[Content_Types].xml", ct.replace("</Types>", "<Override"));
    let report = validate_bytes(&d.build());
    assert!(report.coverage_notes.iter().any(|n| n.contains("[Content_Types].xml declarations were not fully examined")), "{report:?}");
    assert_eq!(report.verdict, Verdict::Fail, "manifest malformation remains an independent Error: {report:?}");
    assert_finding(&report, "XML-MALFORMED", Some("[Content_Types].xml"));
}

/// Add an ownership edge without disturbing an owner's existing supporting relationships.
fn round3_add_rel(d: &mut Doc, owner: &str, id: &str, kind: &str, target: &str) {
    let part = format!("word/_rels/{owner}.xml.rels");
    let rels = String::from_utf8(d.get(&part).to_vec()).unwrap();
    d.set(&part, rels.replace("</Relationships>", &format!(r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/></Relationships>"#)));
}

/// Adding reachability cannot erase a shared header's established error.
fn round3_shared_story(kind: &str, ct: &str, rule: &str) {
    for reverse in [false, true] {
        let mut d = fredapps_owner_doc(kind, ct, if reverse { "2" } else { "1" }, if reverse { "1" } else { "2" });
        d.set_document("<w:p/>");
        d.set("word/glossary.xml", format!(r#"<w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#));
        d.add_with_override(
            "word/shared-header.xml",
            CT_HEADER,
            format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p><w:r><w:{kind}Reference w:id="1"/></w:r></w:p></w:hdr>"#),
        );
        let bad_owner = if reverse { "document" } else { "glossary" };
        let good_owner = if reverse { "glossary" } else { "document" };
        round3_add_rel(&mut d, bad_owner, "rH", "header", "shared-header.xml");
        let control = validate_bytes(&d.build());
        assert_eq!(control.verdict, Verdict::Fail, "{control:?}");
        assert_finding(&control, rule, Some("word/shared-header.xml"));
        round3_add_rel(&mut d, good_owner, "rH", "header", "shared-header.xml");
        let shared = validate_bytes(&d.build());
        assert_eq!(shared.verdict, Verdict::Fail, "{kind}, reverse {reverse}: {shared:?}");
        assert_finding(&shared, rule, Some("word/shared-header.xml"));
        // A reference satisfied in every established context is still clean.
        d.set(
            &format!("word/{}{kind}s.xml", if reverse { "" } else { "gloss-" }),
            format!(r#"<w:{kind}s xmlns:w="{W_NS}"><w:{kind} w:id="1"><w:p/></w:{kind}></w:{kind}s>"#),
        );
        let satisfied = validate_bytes(&d.build());
        assert_eq!(satisfied.verdict, Verdict::Pass, "{satisfied:?}");
        assert!(!has(&satisfied, rule), "{satisfied:?}");
    }
}

/// Round 3 item 1: comments in a shared story are checked under both owners.
#[test]
fn round3_shared_comment_owners() {
    round3_shared_story("comment", CT_COMMENTS, "ID-COMMENT-REF");
}

/// The same shared-owner invariant applies to footnote references.
#[test]
fn round3_shared_footnote_owners() {
    round3_shared_story("footnote", CT_FOOTNOTES, "REF-NOTE");
}

/// The same shared-owner invariant applies to endnote references.
#[test]
fn round3_shared_endnote_owners() {
    round3_shared_story("endnote", CT_ENDNOTES, "REF-NOTE");
}

/// Unknown glossary settings cannot veto a proven main join in either direction.
fn round3_unknown_settings(kind: &str, ct: &str) {
    for dangling in [false, true] {
        let mut d = round2_note_pr_doc(kind, ct, false, dangling);
        let rule = if dangling { "NOTE-PR-DANGLING" } else { "NOTE-PR-LISTING" };
        let complete = validate_bytes(&d.build());
        assert!(has(&complete, rule), "{complete:?}");
        let rels = String::from_utf8(d.get("word/_rels/glossary.xml.rels").to_vec()).unwrap();
        let before_settings = rels.split("<Relationship Id=\"rS\"").next().unwrap();
        d.set("word/_rels/glossary.xml.rels", format!("{before_settings}<Relationship"));
        let partial = validate_bytes(&d.build());
        assert!(has(&partial, rule), "{kind}, dangling {dangling}: {partial:?}");
        if !dangling {
            assert_eq!(partial.verdict, Verdict::Fail, "{partial:?}");
            assert_finding(&partial, rule, Some(&format!("word/{kind}s.xml")));
        }
        assert!(partial.coverage_notes.iter().any(|n| n.contains("footnotePr/endnotePr") && n.contains("glossary")), "{partial:?}");
    }
}

/// Round 3 item 2: footnote joins retain known main errors under partial glossary discovery.
#[test]
fn round3_unknown_footnote_settings() {
    round3_unknown_settings("footnote", CT_FOOTNOTES);
}

/// Round 3 item 2: endnote joins retain known main errors under partial glossary discovery.
#[test]
fn round3_unknown_endnote_settings() {
    round3_unknown_settings("endnote", CT_ENDNOTES);
}

/// Round 3 item 3: unknown comments ownership cannot manufacture a missing-paragraph warning.
#[test]
fn round3_unknown_comments_threading() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/comments.xml",
        CT_COMMENTS,
        format!(r#"<w:comments xmlns:w="{W_NS}" xmlns:w14="{W14_NS}"><w:comment w:id="1"><w:p w14:paraId="00000001"/></w:comment></w:comments>"#),
    );
    d.add_with_override(
        "word/commentsExtended.xml",
        CT_COMMENTS_EXT,
        format!(r#"<w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="00000001"/></w15:commentsEx>"#),
    );
    let ext = r#"<Relationship Id="rE" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsExtended" Target="commentsExtended.xml"/>"#;
    let comments =
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#;
    d.set_doc_rels(&format!("{ext}{comments}"));
    let complete = validate_bytes(&d.build());
    assert_eq!(complete.verdict, Verdict::Pass, "{complete:?}");
    assert!(!has(&complete, "COMMENTEX-LINK"), "{complete:?}");
    let partial_rels = String::from_utf8(rels_xml(ext)).unwrap().replace("</Relationships>", "<Relationship");
    d.set("word/_rels/document.xml.rels", partial_rels);
    let partial = validate_bytes(&d.build());
    assert_eq!(partial.verdict, Verdict::Incomplete, "{partial:?}");
    assert!(!has(&partial, "COMMENTEX-LINK"), "{partial:?}");
    assert!(partial.coverage_notes.iter().any(|n| n.contains("comment-threading") && n.contains("could not be")), "{partial:?}");
    // Parent links depend only on the established extension set and must still be checked.
    d.set(
        "word/commentsExtended.xml",
        format!(r#"<w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="00000001" w15:paraIdParent="00000002"/></w15:commentsEx>"#),
    );
    let parent = validate_bytes(&d.build());
    assert!(parent.findings.iter().any(|f| f.rule == "COMMENTEX-LINK" && f.message.contains("paraIdParent")), "{parent:?}");
    assert!(!parent.findings.iter().any(|f| f.rule == "COMMENTEX-LINK" && f.message.contains("no paragraph")), "{parent:?}");
}

/// Exercise style/numbering consumers with an undiscovered header and an established main source.
fn round3_unknown_vocabulary(kind: &str, ct: &str, rule: &str, defs: &str, good: &str, bad: &str) {
    for missing_main in [false, true] {
        let mut d = round2_unknown_owner_doc(false);
        d.set_document(if missing_main { bad } else { good });
        d.set("word/gloss-header.xml", format!(r#"<w:hdr xmlns:w="{W_NS}">{bad}</w:hdr>"#));
        d.add_with_override(&format!("word/{kind}.xml"), ct, defs.to_string());
        round3_add_rel(&mut d, "document", "rV", kind, &format!("{kind}.xml"));
        let report = validate_bytes(&corrupt_entry_data(&d.build(), "word/_rels/glossary.xml.rels"));
        assert!(!report.findings.iter().any(|f| f.rule == rule && f.part.as_deref() == Some("word/gloss-header.xml")), "{report:?}");
        assert_eq!(report.findings.iter().filter(|f| f.rule == rule).count(), usize::from(missing_main), "{report:?}");
        if missing_main {
            assert_finding(&report, rule, Some("word/document.xml"));
        }
        assert_eq!(report.verdict, Verdict::Incomplete, "these rules are warnings: {report:?}");
    }
}

/// Round 3 lateral coverage: unknown style-reference ownership skips only the unknown reference.
#[test]
fn round3_unknown_style_ownership() {
    round3_unknown_vocabulary(
        "styles",
        CT_STYLES,
        "REF-STYLE",
        &format!(r#"<w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="Known"/></w:styles>"#),
        r#"<w:p><w:pPr><w:pStyle w:val="Known"/></w:pPr></w:p>"#,
        r#"<w:p><w:pPr><w:pStyle w:val="Missing"/></w:pPr></w:p>"#,
    );
}

/// Round 3 lateral coverage: unknown numbering ownership retains the known owner's finding.
#[test]
fn round3_unknown_numbering_ownership() {
    round3_unknown_vocabulary(
        "numbering",
        CT_NUMBERING,
        "NUM-DANGLING",
        &format!(
            r#"<w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
        r#"<w:p><w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr></w:p>"#,
        r#"<w:p><w:pPr><w:numPr><w:numId w:val="9"/></w:numPr></w:pPr></w:p>"#,
    );
}

/// Shared special-note definitions must join against both owners' settings, for both families.
#[test]
fn round4_shared_special_note_joins() {
    for (kind, ct) in [("footnote", CT_FOOTNOTES), ("endnote", CT_ENDNOTES)] {
        let mut d = round2_note_pr_doc(kind, ct, true, false);
        d.set(&format!("word/gloss-{kind}s.xml"), format!(r#"<w:{kind}s xmlns:w="{W_NS}"/>"#));
        let single = validate_bytes(&d.build());
        assert_eq!(single.verdict, Verdict::Pass, "{single:?}");
        assert!(!has(&single, "NOTE-PR-LISTING"), "{single:?}");
        let rels = d.entries.iter().find(|(n, _)| n == "word/_rels/glossary.xml.rels").unwrap().1.clone();
        let rels = String::from_utf8(rels).unwrap().replace(&format!("gloss-{kind}s.xml"), "shared-placeholder.xml");
        // Replace the existing role target, keeping the shared part its only selected source.
        let rels = rels.replace("shared-placeholder.xml", &format!("{kind}s.xml"));
        d.set("word/_rels/glossary.xml.rels", rels);
        let shared = validate_bytes(&d.build());
        assert_eq!(shared.verdict, Verdict::Fail, "{kind}: {shared:?}");
        assert_eq!(shared.findings.iter().filter(|f| f.rule == "NOTE-PR-LISTING").count(), 1, "{shared:?}");
        assert_finding(&shared, "NOTE-PR-LISTING", Some(&format!("word/{kind}s.xml")));
        d.set("word/gloss-settings.xml", format!(r#"<w:settings xmlns:w="{W_NS}"><w:{kind}Pr><w:{kind} w:id="-1"/></w:{kind}Pr></w:settings>"#));
        let satisfied = validate_bytes(&d.build());
        assert_eq!(satisfied.verdict, Verdict::Pass, "{satisfied:?}");
        assert!(!has(&satisfied, "NOTE-PR-LISTING") && !has(&satisfied, "NOTE-PR-DANGLING"), "{satisfied:?}");
    }
}

/// A shared comments story referenced only in glossary must not be called unreferenced in main.
#[test]
fn round4_shared_unreferenced_comments() {
    let mut d = fredapps_owner_doc("comment", CT_COMMENTS, "1", "1");
    d.set_document("<w:p/>");
    let single = validate_bytes(&d.build());
    assert_eq!(single.verdict, Verdict::Pass, "{single:?}");
    assert!(single.coverage_notes.iter().any(|n| n.contains("id 1 in word/comments.xml is never referenced")), "{single:?}");
    // Sharing selects the same source for both owners; a second distinct target is ambiguous.
    let glossary_rels = String::from_utf8(d.get("word/_rels/glossary.xml.rels").to_vec()).unwrap();
    d.set("word/_rels/glossary.xml.rels", glossary_rels.replace("gloss-comments.xml", "comments.xml"));
    d.remove("word/gloss-comments.xml");
    let shared = validate_bytes(&d.build());
    assert_eq!(shared.verdict, Verdict::Pass, "{shared:?}");
    assert!(!shared.coverage_notes.iter().any(|n| n.contains("never referenced")), "{shared:?}");
    // Without that second context's reference, the shared definition really is unreferenced.
    d.set("word/glossary.xml", format!(r#"<w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#));
    let absent = validate_bytes(&d.build());
    assert!(absent.coverage_notes.iter().any(|n| n.contains("id 1 in word/comments.xml is never referenced")), "{absent:?}");
}

/// Reach one header first through the satisfied owner, then through the owner missing its vocabulary.
fn round4_shared_vocabulary(kind: &str, ct: &str, rule: &str, defs: &str, reference: &str) {
    for reverse in [false, true] {
        let mut d = fredapps_owner_doc("comment", CT_COMMENTS, "1", "1");
        let good_owner = if reverse { "glossary" } else { "document" };
        let bad_owner = if reverse { "document" } else { "glossary" };
        for (owner, prefix) in [(good_owner, "good-"), (bad_owner, "bad-")] {
            let empty = if kind == "styles" { format!(r#"<w:styles xmlns:w="{W_NS}"/>"#) } else { format!(r#"<w:numbering xmlns:w="{W_NS}"/>"#) };
            d.add_with_override(&format!("word/{prefix}{kind}.xml"), ct, if owner == good_owner { defs.to_string() } else { empty });
            round3_add_rel(&mut d, owner, "rV", kind, &format!("{prefix}{kind}.xml"));
        }
        d.add_with_override("word/shared-header.xml", CT_HEADER, format!(r#"<w:hdr xmlns:w="{W_NS}">{reference}</w:hdr>"#));
        round3_add_rel(&mut d, good_owner, "rH", "header", "shared-header.xml");
        let single = validate_bytes(&d.build());
        assert_eq!(single.verdict, Verdict::Pass, "{single:?}");
        assert!(!has(&single, rule), "{single:?}");
        round3_add_rel(&mut d, bad_owner, "rH", "header", "shared-header.xml");
        let shared = validate_bytes(&d.build());
        assert_eq!(shared.verdict, Verdict::Pass, "the vocabulary rule is a warning: {shared:?}");
        assert_eq!(shared.findings.iter().filter(|f| f.rule == rule).count(), 1, "{kind}, reverse {reverse}: {shared:?}");
        assert_finding(&shared, rule, Some("word/shared-header.xml"));
        d.set(&format!("word/bad-{kind}.xml"), defs.to_string());
        let satisfied = validate_bytes(&d.build());
        assert_eq!(satisfied.verdict, Verdict::Pass, "{satisfied:?}");
        assert!(!has(&satisfied, rule), "{satisfied:?}");
    }
}

/// A shared header's style is valid in main and absent in glossary, then the owner roles reverse.
#[test]
fn round4_shared_style_references() {
    round4_shared_vocabulary(
        "styles",
        CT_STYLES,
        "REF-STYLE",
        &format!(r#"<w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="Known"/></w:styles>"#),
        r#"<w:p><w:pPr><w:pStyle w:val="Known"/></w:pPr></w:p>"#,
    );
}

/// A shared header's numId must be defined in both contexts, in both owner directions.
#[test]
fn round4_shared_numbering_references() {
    round4_shared_vocabulary(
        "numbering",
        CT_NUMBERING,
        "NUM-DANGLING",
        &format!(
            r#"<w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
        r#"<w:p><w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr></w:p>"#,
    );
}

/// Reaching the comments story through glossary supplies its threading paragraph in that context.
#[test]
fn round4_shared_comment_threading() {
    let mut d = fredapps_owner_doc("comment", CT_COMMENTS, "1", "1");
    for (prefix, id) in [("", "00000001"), ("gloss-", "00000002")] {
        d.set(
            &format!("word/{prefix}comments.xml"),
            format!(r#"<w:comments xmlns:w="{W_NS}" xmlns:w14="{W14_NS}"><w:comment w:id="1"><w:p w14:paraId="{id}"/></w:comment></w:comments>"#),
        );
        d.add_with_override(
            &format!("word/{prefix}commentsExtended.xml"),
            CT_COMMENTS_EXT,
            format!(r#"<w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="00000001"/></w15:commentsEx>"#),
        );
        round3_add_rel(
            &mut d,
            if prefix.is_empty() { "document" } else { "glossary" },
            "rE",
            "commentsExtended",
            &format!("{prefix}commentsExtended.xml"),
        );
    }
    let single = validate_bytes(&d.build());
    assert_eq!(single.findings.iter().filter(|f| f.rule == "COMMENTEX-LINK").count(), 1, "{single:?}");
    assert_finding(&single, "COMMENTEX-LINK", Some("word/gloss-commentsExtended.xml"));
    let rels = d.entries.iter().find(|(n, _)| n == "word/_rels/glossary.xml.rels").unwrap().1.clone();
    let rels = String::from_utf8(rels).unwrap().replace("gloss-comments.xml", "shared-placeholder.xml");
    // Replace the existing role target, keeping the shared part its only selected source.
    let rels = rels.replace("shared-placeholder.xml", "comments.xml");
    d.set("word/_rels/glossary.xml.rels", rels);
    let shared = validate_bytes(&d.build());
    assert_eq!(shared.verdict, Verdict::Pass, "{shared:?}");
    assert!(!has(&shared, "COMMENTEX-LINK"), "{shared:?}");
    d.set(
        "word/gloss-commentsExtended.xml",
        format!(r#"<w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="00000003"/></w15:commentsEx>"#),
    );
    let absent = validate_bytes(&d.build());
    assert_eq!(absent.findings.iter().filter(|f| f.rule == "COMMENTEX-LINK").count(), 1, "{absent:?}");
    assert_finding(&absent, "COMMENTEX-LINK", Some("word/gloss-commentsExtended.xml"));
}

/// Custom XML reached through a shared header must use both owners' attached-schema contexts.
#[test]
fn round4_shared_custom_xml() {
    let mut d = fredapps_owner_doc("comment", CT_COMMENTS, "1", "1");
    for (owner, prefix, schema) in [("document", "", r#"<w:attachedSchema w:val="urn:shared"/>"#), ("glossary", "gloss-", "")] {
        d.add_with_override(&format!("word/{prefix}settings.xml"), CT_SETTINGS, format!(r#"<w:settings xmlns:w="{W_NS}">{schema}</w:settings>"#));
        round3_add_rel(&mut d, owner, "rS", "settings", &format!("{prefix}settings.xml"));
    }
    d.add_with_override("word/shared-header.xml", CT_HEADER, format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#));
    d.add_with_override("customXml/itemProps.xml", CT_CUSTOMXML_PROPS, format!(r#"<ds:datastoreItem xmlns:ds="{DS_NS}" ds:itemID="{{S}}"><ds:schemaRefs><ds:schemaRef ds:uri="urn:shared"/></ds:schemaRefs></ds:datastoreItem>"#));
    d.set("customXml/item.xml", "<item/>");
    d.set("customXml/_rels/item.xml.rels", rels_xml(r#"<Relationship Id="rP" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXmlProps" Target="itemProps.xml"/>"#));
    d.set("word/_rels/shared-header.xml.rels", rels_xml(r#"<Relationship Id="rX" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="../customXml/item.xml"/>"#));
    round3_add_rel(&mut d, "document", "rH", "header", "shared-header.xml");
    let single = validate_bytes(&d.build());
    assert_eq!(single.verdict, Verdict::Pass, "{single:?}");
    assert!(!has(&single, "CUSTOMXML-SCHEMA"), "{single:?}");
    assert!(unattached_schema_notes(&single).next().is_none(), "{single:?}");
    round3_add_rel(&mut d, "glossary", "rH", "header", "shared-header.xml");
    let shared = validate_bytes(&d.build());
    assert_eq!(shared.verdict, Verdict::Pass, "{shared:?}");
    assert_eq!(
        unattached_schema_notes(&shared).collect::<Vec<_>>(),
        ["custom XML part customXml/itemProps.xml declares schema urn:shared, which is not attached in settings.xml"]
    );
    d.set("word/gloss-settings.xml", format!(r#"<w:settings xmlns:w="{W_NS}"><w:attachedSchema w:val="urn:shared"/></w:settings>"#));
    let satisfied = validate_bytes(&d.build());
    assert_eq!(satisfied.verdict, Verdict::Pass, "{satisfied:?}");
    assert!(!has(&satisfied, "CUSTOMXML-SCHEMA"), "{satisfied:?}");
    assert!(unattached_schema_notes(&satisfied).next().is_none(), "{satisfied:?}");
}

// Round 6: relationship classification and the unsupported Strict profile.
/// A vendor relationship before the real styles edge must not select the vendor's definitions.
#[test]
fn round6_custom_styles_cannot_shadow_real_styles() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:pPr><w:pStyle w:val="Real"/></w:pPr></w:p>"#);
    d.add_with_override(
        "word/vendor.xml",
        CT_STYLES,
        format!(r#"<w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="Vendor"/></w:styles>"#),
    );
    d.add_with_override(
        "word/styles.xml",
        CT_STYLES,
        format!(r#"<w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="Real"/></w:styles>"#),
    );
    d.set_doc_rels(r#"<Relationship Id="vendor" Type="https://vendor.example/rels/styles" Target="vendor.xml"/><Relationship Id="real" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#);
    let report = validate(&d);
    eprintln!("custom styles: {report:?}");
    assert!(!report.findings.iter().any(|f| f.rule == "REF-STYLE"), "{report:?}");
    // The actual definitions still resolve, and actual absence still warns.
    d.set_document(r#"<w:p><w:pPr><w:pStyle w:val="Missing"/></w:pPr></w:p>"#);
    assert!(validate(&d).findings.iter().any(|f| f.rule == "REF-STYLE"));
}

/// Custom types with catalogue suffixes prescribe no content type and no XML decoding.
#[test]
fn round6_custom_types_do_not_create_false_content_mismatches() {
    let mut rejected = Vec::new();
    for kind in [
        "styles",
        "numbering",
        "comments",
        "footnotes",
        "endnotes",
        "header",
        "footer",
        "settings",
        "theme",
        "chart",
        "customXml",
        "glossaryDocument",
        "commentsExtended",
        "commentsIds",
        "people",
        "customXmlProps",
        "fontTable",
        "webSettings",
        "bibliography",
        "image",
    ] {
        let mut d = Doc::minimal();
        d.add_with_override("word/vendor.dat", "application/octet-stream", vec![0xff, 0xfe, 0xfd]);
        d.set_doc_rels(&format!(r#"<Relationship Id="vendor" Type="https://vendor.example/rels/{kind}" Target="vendor.dat"/>"#));
        let report = validate(&d);
        eprintln!("custom {kind}: {report:?}");
        if report.verdict != Verdict::Pass || !report.findings.is_empty() {
            rejected.push(kind);
        }
    }
    assert!(rejected.is_empty(), "custom types rejected: {rejected:?}");
}

/// Strict markup and relationship namespaces are unsupported, so their checks cannot silently pass.
#[test]
fn round6_strict_profile_is_incomplete() {
    let mut d = Doc::minimal();
    let root = String::from_utf8(d.get("_rels/.rels").to_vec()).unwrap().replace(
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument",
        "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument",
    );
    d.set("_rels/.rels", root);
    d.set_document_raw(r#"<w:document xmlns:w="http://purl.oclc.org/ooxml/wordprocessingml/main" xmlns:r="http://purl.oclc.org/ooxml/officeDocument/relationships"><w:body><w:p><w:r><w:t>Strict</w:t></w:r></w:p></w:body></w:document>"#);
    let report = validate(&d);
    eprintln!("Strict profile: {report:?}");
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(report.coverage_notes.iter().any(|n| n.contains("Strict") && n.contains("profile")), "{report:?}");
}

/// The supported profile retains the existing PASS verdict.
#[test]
fn round6_transitional_profile_still_passes() {
    let report = validate(&Doc::minimal());
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert!(!report.coverage_notes.iter().any(|n| n.contains("Strict")));
}

/// Definition-source loss suppresses absence; a retained reference can still prove a defect.
#[test]
fn round6_auxiliary_eof_guards_do_not_manufacture_conclusions() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/styles.xml",
        CT_STYLES,
        format!(r#"<w:styles xmlns:w="{W_NS}"><w:style w:styleId="A"><w:pPr><w:numPr><w:numId w:val="2"/></w:numPr></w:pPr></w:style>"#),
    );
    d.add_with_override("word/numbering.xml", CT_NUMBERING, format!(r#"<w:numbering xmlns:w="{W_NS}"/>"#));
    d.set_doc_rels(r#"<Relationship Id="s" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/><Relationship Id="n" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#);
    let report = validate(&d);
    eprintln!("unclosed style num refs: {report:?}");
    assert!(report.findings.iter().any(|f| f.rule == "XML-MALFORMED"));
    // The numbering definition set is complete and empty. The retained numId=2 reference is
    // positive evidence even though its styles source is unclosed; this is no false absence.
    assert!(report.findings.iter().any(|f| f.rule == "NUM-DANGLING"));
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/commentsExtended.xml",
        CT_COMMENTS_EXT,
        format!(r#"<w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="00000001"/></w15:commentsEx>"#),
    );
    d.add_with_override(
        "word/commentsIds.xml",
        CT_COMMENTS_IDS,
        format!(r#"<w16cid:commentsIds xmlns:w16cid="{W16CID_NS}"><w16cid:commentId w16cid:paraId="00000002"/>"#),
    );
    d.set_doc_rels(r#"<Relationship Id="e" Type="http://schemas.microsoft.com/office/2011/relationships/commentsExtended" Target="commentsExtended.xml"/><Relationship Id="i" Type="http://schemas.microsoft.com/office/2016/09/relationships/commentsIds" Target="commentsIds.xml"/>"#);
    let report = validate(&d);
    eprintln!("unclosed commentsIds: {report:?}");
    assert!(report.findings.iter().any(|f| f.rule == "XML-MALFORMED"));
    assert!(!report.findings.iter().any(|f| f.message.contains("counterpart")));
}

/// CodeRabbit PR#18: merging part.exemptions keeps skipped w:contentPart exemptions alongside native InkML.
#[test]
fn coderabbit_exemptions_merge_skipped_content_part_and_native_inkml() {
    let mut d = Doc::minimal();
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="{W_NS}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:mc="{MC_NS}" xmlns:w14="{W14_NS}" mc:Ignorable="w14">
  <w:body>
    <mc:AlternateContent>
      <mc:Choice Requires="w99"><w:p><w:r><w:contentPart r:id="rSkip"/></w:r></w:p></mc:Choice>
      <mc:Fallback><w:p/></mc:Fallback>
    </mc:AlternateContent>
    <w:p><w14:contentPart r:id="rInk"/></w:p>
  </w:body>
</w:document>"#
        ),
    );
    d.add_with_override("word/customText.xml", "text/xml", r#"<customData xmlns="urn:example:custom"/>"#);
    d.add_with_override("word/ink1.xml", "application/inkml+xml", r#"<ink xmlns="http://www.w3.org/2003/InkML"/>"#);
    d.set_doc_rels(
        r#"<Relationship Id="rSkip" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="customText.xml"/>
<Relationship Id="rInk" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="ink1.xml"/>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "CT-MISMATCH"), "skipped w:contentPart exemption was lost: {report:?}");
}

/// CodeRabbit PR#18: REL-TYPED image reference dedup keys on (attr, rel_id), not rel_id alone.
#[test]
fn coderabbit_image_ref_dedups_by_attr_and_rel_id() {
    const A_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
    let mut d = Doc::minimal();
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="{W_NS}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:a="{A_NS}">
  <w:body><w:p><a:blip r:link="rExt" r:embed="rExt"/></w:p></w:body>
</w:document>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rExt" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="https://example.com/a.png" TargetMode="External"/>"#,
    );
    let report = validate(&d);
    let finding = assert_finding(&report, "REL-TYPED", Some("word/document.xml"));
    assert!(finding.message.contains("rExt"), "{finding:?}");
}

/// CodeRabbit PR#18: skipped AlternateContent separates syntax completion from bookmark pairing completeness.
#[test]
fn coderabbit_alternate_content_bookmark_pairing_stays_incomplete() {
    let mut d = Doc::minimal();
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="{W_NS}" xmlns:mc="{MC_NS}">
  <w:body>
    <w:bookmarkStart w:id="1" w:name="b1"/>
    <mc:AlternateContent>
      <mc:Choice Requires="w99"><w:bookmarkEnd w:id="1"/></mc:Choice>
      <mc:Fallback><w:p/></mc:Fallback>
    </mc:AlternateContent>
  </w:body>
</w:document>"#
        ),
    );
    let report = validate(&d);
    assert!(!has(&report, "BOOKMARK-UNPAIRED"), "{report:?}");
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
}

/// CodeRabbit PR#18: deeply nested AlternateContent paths compare linearly and branch 0 collisions still fire.
#[test]
fn coderabbit_paths_conflict_deep_alternate_content_and_branch_zero() {
    let mut nested = String::from(
        r#"<mc:AlternateContent><mc:Choice Requires="w99"><w:p w14:paraId="00000001"/></mc:Choice><mc:Fallback><w:p w14:paraId="00000001"/></mc:Fallback></mc:AlternateContent>"#,
    );
    for _ in 0..24 {
        nested =
            format!(r#"<mc:AlternateContent><mc:Choice Requires="w99">{nested}</mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent>"#);
    }
    let mut d = Doc::minimal();
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="{W_NS}" xmlns:mc="{MC_NS}" xmlns:w14="{W14_NS}" mc:Ignorable="w14"><w:body>{nested}</w:body></w:document>"#
        ),
    );
    let report = validate(&d);
    assert!(!has(&report, "PARAID-DUP"), "{report:?}");

    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="{W_NS}" xmlns:w14="{W14_NS}" mc:Ignorable="w14" xmlns:mc="{MC_NS}">
  <w:body>
    <mc:AlternateContent>
      <w:p w14:paraId="00000001"/>
      <mc:Choice Requires="w99"><w:p/></mc:Choice>
      <mc:Fallback><w:p w14:paraId="00000001"/></mc:Fallback>
    </mc:AlternateContent>
  </w:body>
</w:document>"#
        ),
    );
    let dup_report = validate(&d);
    assert_finding(&dup_report, "PARAID-DUP", Some("word/document.xml"));
}

/// CodeRabbit PR#18: named general entities validate against predefined XML and complete internal DOCTYPE subsets.
#[test]
fn coderabbit_doctype_entities_and_unresolved_general_refs() {
    // Unresolved named reference reports XML-MALFORMED.
    let mut d = Doc::minimal();
    d.set(
        "word/document.xml",
        format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>&undeclared;</w:t></w:r></w:p></w:body></w:document>"#),
    );
    let report = validate(&d);
    assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));

    // A declared plain-text entity produces no diagnostic beyond the DOCTYPE refusal.
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY greet "hi">]><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>&greet;</w:t></w:r></w:p></w:body></w:document>"#
        ),
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert_eq!(report.findings.len(), 1, "{report:?}");
    assert_finding(&report, "XML-DOCTYPE", Some("word/document.xml"));

    // External DTD subset leaves unresolved entity names incomplete instead of XML-MALFORMED.
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document SYSTEM "ext.dtd" [<!ENTITY greet "hi">]><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>&fromExt;</w:t></w:r></w:p></w:body></w:document>"#
        ),
    );
    let report = validate(&d);
    assert!(!has(&report, "XML-MALFORMED"), "{report:?}");
    assert!(report.coverage_notes.iter().any(|note| note.contains("unresolvable DOCTYPE subset")), "{report:?}");
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");

    // Parameter entity in internal subset leaves unresolved entity names incomplete instead of XML-MALFORMED.
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY % pe "<!ENTITY greet 'hi'>">%pe;]><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>&greet;</w:t></w:r></w:p></w:body></w:document>"#
        ),
    );
    let report = validate(&d);
    assert!(!has(&report, "XML-MALFORMED"), "{report:?}");
    assert!(report.coverage_notes.iter().any(|note| note.contains("unresolvable DOCTYPE subset")), "{report:?}");
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");

    // Predefined numeric reference behavior stays intact.
    d.set(
        "word/document.xml",
        format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>&#65;&#x0;</w:t></w:r></w:p></w:body></w:document>"#),
    );
    let report = validate(&d);
    assert_finding(&report, "XML-INVALID-CHAR", Some("word/document.xml"));

    // Direct self-referential DOCTYPE entity reference is XML-MALFORMED.
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY loop "&loop;">]><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>&loop;</w:t></w:r></w:p></w:body></w:document>"#
        ),
    );
    let report = validate(&d);
    assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));

    // Indirectly recursive DOCTYPE entity references are also XML-MALFORMED.
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY a "&b;"><!ENTITY b "&a;">]><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>&a;</w:t></w:r></w:p></w:body></w:document>"#
        ),
    );
    let report = validate(&d);
    assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));

    // Replacement text containing markup or another entity ref leaves a coverage note.
    for entity in [r#"<!ENTITY markup "<w:p/>">"#, r#"<!ENTITY greet "hi"><!ENTITY alias "&greet;">"#] {
        let name = if entity.contains("markup") { "markup" } else { "alias" };
        d.set(
            "word/document.xml",
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [{entity}]><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>&{name};</w:t></w:r></w:p></w:body></w:document>"#
            ),
        );
        let report = validate(&d);
        assert!(!has(&report, "XML-MALFORMED"), "{entity}: {report:?}");
        assert!(report.coverage_notes.iter().any(|note| note.contains("was not expanded")), "{entity}: {report:?}");
        assert_eq!(report.verdict, Verdict::Fail, "{entity}: {report:?}");
    }

    // An entity-supplied field begin leaves field balance unexamined.
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY fbegin "<w:fldChar w:fldCharType='begin'/>">]><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r>&fbegin;<w:fldChar w:fldCharType="end"/></w:r></w:p></w:body></w:document>"#
        ),
    );
    let report = validate(&d);
    assert!(!has(&report, "FLD-UNBALANCED"), "{report:?}");
    assert!(report.coverage_notes.iter().any(|note| note.contains("was not expanded")), "{report:?}");
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
}

/// Generate an original in-memory WordprocessingML fixture with optional compatibility wrapping.
fn geometry_report(geometry: &str, alternate: bool) -> Report {
    let shape = format!(
        r#"<w:drawing><wp:inline><wp:extent cx="100" cy="100"/><wp:docPr id="1" name="Shape"/>
        <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
        <wps:wsp><wps:spPr>{geometry}
        <a:gradFill><a:path path="shape"><a:fillToRect l="12.5%"/></a:path></a:gradFill>
        </wps:spPr><wps:bodyPr/></wps:wsp>
        </a:graphicData></a:graphic></wp:inline></w:drawing>"#
    );
    let drawing = if alternate {
        format!(r#"<mc:AlternateContent><mc:Choice Requires="wps">{shape}</mc:Choice><mc:Fallback/></mc:AlternateContent>"#)
    } else {
        shape
    };
    let mut doc = Doc::minimal();
    doc.set(
        "word/document.xml",
        document_xml(&format!(
            r#"<w:p xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:r>{drawing}</w:r></w:p>"#
        )),
    );
    validate(&doc)
}

#[test]
fn dml_coordinate_arc_radii_inside_alternate_content() {
    let custom = |radius: &str| {
        format!(
            r#"<a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo>
            <a:arcTo wR="{radius}" hR="{radius}" stAng="0" swAng="cd4"/>
            </a:path></a:pathLst></a:custGeom>"#
        )
    };
    let strict_arc = |radius: &str| {
        format!(
            r#"<a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo>
            <sa:arcTo xmlns:sa="http://purl.oclc.org/ooxml/drawingml/main" wR="{radius}" hR="{radius}" stAng="0" swAng="cd4"/>
            </a:path></a:pathLst></a:custGeom>"#
        )
    };
    let strict_geom = |radius: &str| {
        format!(
            r#"<sa:custGeom xmlns:sa="http://purl.oclc.org/ooxml/drawingml/main"><sa:pathLst><sa:path w="100" h="100"><sa:moveTo><sa:pt x="0" y="0"/></sa:moveTo>
            <sa:arcTo wR="{radius}" hR="{radius}" stAng="0" swAng="cd4"/>
            </sa:path></sa:pathLst></sa:custGeom>"#
        )
    };
    // Every measured-refused form (Word for Mac 16.114.4, 2026-12-02) must Fail at Error / Observed:
    // plain decimal fraction, minus-sign-prefixed fraction, space-padded fraction, zero fraction,
    // and Strict-namespace arcTo (purl.oclc.org) in a Transitional package.
    for (label, geometry, alternate) in [
        ("plain inside AlternateContent", custom("12.5"), true),
        ("plain decimal fraction", custom("407.666666666667"), false),
        ("sign-prefixed fraction", custom("-407.666666666667"), true),
        ("space-padded fraction", custom(" 407.666666666667 "), true),
        ("zero fraction", custom("407.0"), true),
        ("strict-namespace arcTo in transitional custGeom", strict_arc("407.666666666667"), true),
        ("strict-namespace custGeom and arcTo in transitional package", strict_geom("407.666666666667"), false),
    ] {
        let report = geometry_report(&geometry, alternate);
        assert_eq!(report.verdict, Verdict::Fail, "{label}: {:?}", report.findings);
        for attr in ["wR", "hR"] {
            assert!(
                report.findings.iter().any(|finding| {
                    finding.rule == "DML-COORDINATE"
                        && finding.part.as_deref() == Some("word/document.xml")
                        && finding.severity == Severity::Error
                        && finding.evidence == Evidence::Observed
                        && finding.message.contains(attr)
                }),
                "{label}/{attr}: {:?}",
                report.findings
            );
        }
    }
    // Measured opening form (integer) and valid DrawingML alternatives must Pass cleanly.
    for (geometry, alternate) in [
        (custom("407"), true),
        (custom("407"), false),
        (strict_arc("407"), true),
        (custom("1.5pt"), false),
        (r#"<a:prstGeom prst="roundRect"><a:avLst/></a:prstGeom>"#.into(), true),
    ] {
        let report = geometry_report(&geometry, alternate);
        assert_eq!(report.verdict, Verdict::Pass, "{:?}", report.findings);
        assert!(report.findings.is_empty(), "{:?}", report.findings);
    }
}

#[test]
fn dml_coordinate_checks_sibling_geometry_attributes() {
    let geometry = r#"<a:custGeom>
        <a:ahLst><a:ahXY minX="1.5"><a:pos x="2.5" y="b"/></a:ahXY>
        <a:ahPolar minAng="3.5"><a:pos x="r" y="b"/></a:ahPolar></a:ahLst>
        <a:cxnLst><a:cxn ang="4.5"><a:pos x="r" y="b"/></a:cxn></a:cxnLst>
        <a:rect l="5.5" t="t" r="r" b="b"/>
        <a:pathLst><a:path w="6.5"><a:moveTo><a:pt x="0" y="7.5"/></a:moveTo>
        <a:arcTo wR="10" hR="10" stAng="8.5" swAng="3cd4"></a:arcTo></a:path></a:pathLst>
        </a:custGeom>"#;
    let report = geometry_report(geometry, false);
    assert_eq!(report.verdict, Verdict::Pass, "unmeasured sibling attributes must not fail: {:?}", report.findings);
    let invalid = [
        "ahXY attribute minX",
        "pos attribute x",
        "ahPolar attribute minAng",
        "cxn attribute ang",
        "rect attribute l",
        "path attribute w",
        "pt attribute y",
        "arcTo attribute stAng",
    ];
    let findings: Vec<_> = report.findings.iter().filter(|finding| finding.rule == "DML-COORDINATE").collect();
    assert_eq!(findings.len(), invalid.len(), "{:?}", report.findings);
    for attr in invalid {
        let finding = findings.iter().find(|finding| finding.message.contains(attr));
        let Some(finding) = finding else {
            panic!("missing {attr}: {findings:?}");
        };
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::MsDocumented), "{attr}: {finding:?}");
    }
    let report = geometry_report(&geometry.replace(".5", ""), false);
    assert_eq!(report.verdict, Verdict::Pass, "{:?}", report.findings);
    assert!(report.findings.is_empty(), "{:?}", report.findings);
}

#[test]
fn dml_coordinate_unmeasured_arc_radii_lexical_classes_warn_without_observed_failure() {
    for raw in [
        // Unmeasured sign (+): only leading `-` was measured.
        "+407.666666666667",
        "+407.0",
        // Unmeasured whitespace padding characters: only ASCII space `' '` was measured.
        "\t407.666666666667\t",
        "\n407.666666666667",
        "407.666666666667\r",
        // Entity / character-reference-encoded spellings (raw XML source is not a plain decimal).
        "&#52;07.666666666667",
        "&#x34;07.666666666667",
        "407&#46;666666666667",
        "&#45;407.666666666667",
        "&#32;407.666666666667&#32;",
        "&#9;407.666666666667&#9;",
        // Empty, whitespace-only, lone signs, leading/trailing/lone dots.
        "",
        " ",
        "   ",
        "\t",
        "+",
        "-",
        ".",
        "+.",
        "-.",
        ".5",
        "-.5",
        "12.",
        "-12.",
        // Exponent forms.
        "1e2",
        "1.5e2",
        "1E-2",
        "407.0e0",
        // Out-of-i64-range integers and whole parts.
        "99999999999999999999",
        "99999999999999999999.5",
        "-99999999999999999999.5",
    ] {
        let geometry = format!(
            r#"<a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo>
            <a:arcTo wR="{raw}" hR="{raw}" stAng="0" swAng="cd4"/>
            </a:path></a:pathLst></a:custGeom>"#
        );
        let report = geometry_report(&geometry, true);
        assert_eq!(report.verdict, Verdict::Pass, "{raw:?}: {:?}", report.findings);
        let findings: Vec<_> = report.findings.iter().filter(|finding| finding.rule == "DML-COORDINATE").collect();
        assert_eq!(findings.len(), 2, "{raw:?}: {findings:?}");
        for attr in ["wR", "hR"] {
            let finding = findings.iter().find(|finding| finding.message.contains(attr));
            let Some(finding) = finding else {
                panic!("missing {attr} for {raw:?}: {findings:?}");
            };
            assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::MsDocumented), "{raw:?}/{attr}: {finding:?}");
        }
    }
    // Non-ASCII whitespace padding (both literal and character-reference) and non-DrawingML
    // arcTo namespaces must never Fail.
    for geometry in [
        r#"<a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo>
        <a:arcTo wR="&#xA0;407.666666666667&#xA0;" hR="&#xA0;407.666666666667&#xA0;" stAng="0" swAng="cd4"/>
        </a:path></a:pathLst></a:custGeom>"#,
        "<a:custGeom><a:pathLst><a:path w=\"100\" h=\"100\"><a:moveTo><a:pt x=\"0\" y=\"0\"/></a:moveTo>\
        <a:arcTo wR=\"\u{00A0}407.666666666667\u{00A0}\" hR=\"\u{00A0}407.666666666667\u{00A0}\" stAng=\"0\" swAng=\"cd4\"/>\
        </a:path></a:pathLst></a:custGeom>",
        r#"<a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo>
        <x:arcTo xmlns:x="urn:example:other" wR="407.666666666667" hR="407.666666666667" stAng="0" swAng="cd4"/>
        </a:path></a:pathLst></a:custGeom>"#,
    ] {
        let report = geometry_report(geometry, true);
        assert_eq!(report.verdict, Verdict::Pass, "{:?}", report.findings);
        assert!(
            !report.findings.iter().any(|f| f.rule == "DML-COORDINATE" && (f.severity == Severity::Error || f.evidence == Evidence::Observed)),
            "{:?}",
            report.findings
        );
    }
}

#[test]
fn dml_coordinate_doctype_entity_spellings_emit_warning_with_raw_text() {
    // DOCTYPE-declared entity radius on a:arcTo wR/hR (and partial entity spelling) must reach
    // classification using the raw text and emit Warning / MsDocumented, never silently dropped
    // and never promoted to Error / Observed. Normalizing decimal radii on the same element must
    // still take the Error / Observed path unchanged.
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE w:document [
  <!ENTITY wR "407.5">
  <!ENTITY frac "5">
  <!ENTITY coord "12.5">
]>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <w:body>
    <w:p><w:r>
      <a:custGeom>
        <a:ahLst>
          <a:ahXY minX="&coord;"><a:pos x="0" y="&coord;"/></a:ahXY>
          <a:ahPolar minAng="&coord;"><a:pos x="r" y="b"/></a:ahPolar>
        </a:ahLst>
        <a:cxnLst><a:cxn ang="&coord;"><a:pos x="r" y="b"/></a:cxn></a:cxnLst>
        <a:rect l="&coord;" t="t" r="r" b="b"/>
        <a:pathLst>
          <a:path w="&coord;" h="100">
            <a:moveTo><a:pt x="&coord;" y="0"/></a:moveTo>
            <a:arcTo wR="&wR;" hR="407.&frac;" stAng="&coord;" swAng="cd4"/>
            <a:arcTo wR="&wR;" hR="407.5" stAng="0" swAng="cd4"/>
          </a:path>
        </a:pathLst>
      </a:custGeom>
    </w:r></w:p>
  </w:body>
</w:document>"#;
    let mut doc = Doc::minimal();
    doc.set("word/document.xml", xml);
    let report = validate(&doc);
    let dml: Vec<_> = report.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();

    let expected_warnings = [
        ("ahXY attribute minX", "\"&coord;\""),
        ("pos attribute y", "\"&coord;\""),
        ("ahPolar attribute minAng", "\"&coord;\""),
        ("cxn attribute ang", "\"&coord;\""),
        ("rect attribute l", "\"&coord;\""),
        ("path attribute w", "\"&coord;\""),
        ("pt attribute x", "\"&coord;\""),
        ("arcTo attribute stAng", "\"&coord;\""),
        ("arcTo attribute wR", "\"&wR;\""),
        ("arcTo attribute hR", "\"407.&frac;\""),
    ];
    for (attr, raw) in expected_warnings {
        let found = dml.iter().find(|f| f.message.contains(attr) && f.message.contains(raw));
        let Some(finding) = found else {
            panic!("missing Warning for {attr} {raw}: {dml:?}");
        };
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::MsDocumented), "{attr}/{raw}: {finding:?}");
    }
    // The second arcTo has wR="&wR;" (Warning) and hR="407.5" (normalizes cleanly -> Error/Observed).
    let dml_errors: Vec<_> = dml.iter().filter(|f| f.severity == Severity::Error || f.evidence == Evidence::Observed).collect();
    assert_eq!(dml_errors.len(), 1, "only normalized decimal hR=\"407.5\" may Fail: {dml:?}");
    assert_eq!((dml_errors[0].severity, dml_errors[0].evidence), (Severity::Error, Evidence::Observed));
    assert!(dml_errors[0].message.contains("arcTo attribute hR") && dml_errors[0].message.contains("\"407.5\""), "{dml_errors:?}");

    // In a part where XML-DOCTYPE is tolerated (word/diagrams/layout1.xml), an entity-encoded
    // radius warns without failing the package.
    let diagram = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE dgm:layoutDef [<!ENTITY wR "407.5">]>
<dgm:layoutDef xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram"
               xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <a:custGeom><a:pathLst><a:path w="100" h="100">
    <a:arcTo wR="&wR;" hR="100" stAng="0" swAng="cd4"/>
  </a:path></a:pathLst></a:custGeom>
</dgm:layoutDef>"#;
    let mut tolerated_doc = Doc::minimal();
    tolerated_doc.set("word/diagrams/layout1.xml", diagram);
    let tolerated_report = validate(&tolerated_doc);
    assert_eq!(tolerated_report.verdict, Verdict::Pass, "{:?}", tolerated_report.findings);
    let diag_dml: Vec<_> = tolerated_report.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
    assert_eq!(diag_dml.len(), 1, "{diag_dml:?}");
    assert_eq!((diag_dml[0].severity, diag_dml[0].evidence), (Severity::Warning, Evidence::MsDocumented));
    assert!(diag_dml[0].message.contains("\"&wR;\""), "{diag_dml:?}");
}

#[test]
fn dml_coordinate_warnings_at_cap_do_not_crowd_out_measured_errors() {
    // 2,500 arcTo elements with Warning radii ("+12.5") produce 5,000 Warnings (the default
    // per-rule finding cap), followed by one arcTo with measured Error radii ("12.5").
    // The measured Errors must survive at the cap and Fail the document while keeping findings bounded.
    let mut arcs = String::with_capacity(2_501 * 64);
    for _ in 0..2_500 {
        arcs.push_str(r#"<a:arcTo wR="+12.5" hR="+12.5" stAng="0" swAng="cd4"/>"#);
    }
    arcs.push_str(r#"<a:arcTo wR="12.5" hR="12.5" stAng="0" swAng="cd4"/>"#);
    let geometry =
        format!(r#"<a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo>{arcs}</a:path></a:pathLst></a:custGeom>"#);
    let report = geometry_report(&geometry, false);

    assert_eq!(report.verdict, Verdict::Fail, "measured Error after cap must Fail: notes={:?}", report.coverage_notes);
    let dml: Vec<_> = report.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
    assert_eq!(dml.len(), 5_000, "DML-COORDINATE findings must stay bounded at the per-rule cap");
    let errors: Vec<_> = dml.iter().filter(|f| f.severity == Severity::Error && f.evidence == Evidence::Observed).collect();
    let warnings: Vec<_> = dml.iter().filter(|f| f.severity == Severity::Warning && f.evidence == Evidence::MsDocumented).collect();
    assert_eq!(errors.len(), 2, "both measured Error radii must be retained: {errors:?}");
    assert_eq!(warnings.len(), 4_998, "remaining cap slots should retain deferred Warnings");
    assert!(errors.iter().any(|f| f.message.contains("arcTo attribute wR") && f.message.contains("\"12.5\"")));
    assert!(errors.iter().any(|f| f.message.contains("arcTo attribute hR") && f.message.contains("\"12.5\"")));
    let cap_notes = report.coverage_notes.iter().filter(|n| n.starts_with("more than 5000 DML-COORDINATE")).count();
    assert_eq!(cap_notes, 1, "truncation note should be emitted once: {:?}", report.coverage_notes);
}

#[test]
fn dml_coordinate_integer_schema_bounds_warn_without_failing() {
    // Repro: one above ST_PositiveCoordinate max (27273042316900) on a:path/@w warns without Failing.
    let repro = r#"<a:custGeom><a:pathLst><a:path w="27273042316901" h="100">
        <a:moveTo><a:pt x="0" y="0"/></a:moveTo>
    </a:path></a:pathLst></a:custGeom>"#;
    let repro_report = geometry_report(repro, false);
    assert_eq!(repro_report.verdict, Verdict::Pass, "{:?}", repro_report.findings);
    let repro_dml: Vec<_> = repro_report.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
    assert_eq!(repro_dml.len(), 1, "{repro_dml:?}");
    assert_eq!((repro_dml[0].severity, repro_dml[0].evidence), (Severity::Warning, Evidence::MsDocumented));
    assert!(repro_dml[0].message.contains("path attribute w") && repro_dml[0].message.contains("\"27273042316901\""), "{repro_dml:?}");

    // Boundary-valid values stay Valid (no findings):
    // - ST_PositiveCoordinate: 0 and 27273042316900
    // - ST_AdjCoordinate: negative coordinates (-100, -27273042329600) and +27273042316900
    // - ST_AdjAngle: i32::MIN (-2147483648) and i32::MAX (2147483647)
    let valid_bounds = r#"<a:custGeom>
        <a:ahLst>
            <a:ahXY minX="-27273042329600" maxX="27273042316900" minY="-100" maxY="0"><a:pos x="-50" y="27273042316900"/></a:ahXY>
            <a:ahPolar minR="-27273042329600" maxR="27273042316900" minAng="-2147483648" maxAng="2147483647"><a:pos x="0" y="0"/></a:ahPolar>
        </a:ahLst>
        <a:cxnLst><a:cxn ang="-2147483648"><a:pos x="-1" y="1"/></a:cxn></a:cxnLst>
        <a:rect l="-27273042329600" t="-100" r="27273042316900" b="0"/>
        <a:pathLst><a:path w="27273042316900" h="0">
            <a:moveTo><a:pt x="-100" y="-27273042329600"/></a:moveTo>
            <a:arcTo wR="-407" hR="27273042316900" stAng="-2147483648" swAng="2147483647"/>
        </a:path></a:pathLst>
    </a:custGeom>"#;
    let valid_report = geometry_report(valid_bounds, false);
    assert_eq!(valid_report.verdict, Verdict::Pass, "{:?}", valid_report.findings);
    assert!(valid_report.findings.is_empty(), "in-range values must stay Valid: {:?}", valid_report.findings);

    // Out-of-range integers per schema type emit Warning / MsDocumented and never Fail:
    // - ST_PositiveCoordinate: -1 and 27273042316901
    // - ST_AdjCoordinate: -27273042329601 and 27273042316901 (including a:arcTo wR/hR!)
    // - ST_AdjAngle: -2147483649 and 2147483648
    let out_of_range = r#"<a:custGeom>
        <a:cxnLst><a:cxn ang="2147483648"><a:pos x="0" y="0"/></a:cxn></a:cxnLst>
        <a:pathLst><a:path w="-1" h="27273042316901">
            <a:moveTo><a:pt x="-27273042329601" y="27273042316901"/></a:moveTo>
            <a:arcTo wR="27273042316901" hR="-27273042329601" stAng="-2147483649" swAng="2147483648"/>
        </a:path></a:pathLst>
    </a:custGeom>"#;
    let oor_report = geometry_report(out_of_range, true);
    assert_eq!(oor_report.verdict, Verdict::Pass, "out-of-range integers must never Fail: {:?}", oor_report.findings);
    let expected = [
        ("cxn attribute ang", "\"2147483648\""),
        ("path attribute w", "\"-1\""),
        ("path attribute h", "\"27273042316901\""),
        ("pt attribute x", "\"-27273042329601\""),
        ("pt attribute y", "\"27273042316901\""),
        ("arcTo attribute wR", "\"27273042316901\""),
        ("arcTo attribute hR", "\"-27273042329601\""),
        ("arcTo attribute stAng", "\"-2147483649\""),
        ("arcTo attribute swAng", "\"2147483648\""),
    ];
    let oor_dml: Vec<_> = oor_report.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
    assert_eq!(oor_dml.len(), expected.len(), "{oor_dml:?}");
    for (attr, raw) in expected {
        let Some(finding) = oor_dml.iter().find(|f| f.message.contains(attr) && f.message.contains(raw)) else {
            panic!("missing Warning for {attr} {raw}: {oor_dml:?}");
        };
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::MsDocumented), "{attr}/{raw}: {finding:?}");
    }
}

#[test]
fn dml_coordinate_context_selection_alternate_content_and_strict_parts() {
    let shape = |radius: &str| {
        format!(
            r#"<w:drawing><wp:inline><wp:extent cx="100" cy="100"/><wp:docPr id="1" name="Shape"/>
            <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
            <wps:wsp><wps:spPr><a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo>
            <a:arcTo wR="{radius}" hR="{radius}" stAng="0" swAng="cd4"/>
            </a:path></a:pathLst></a:custGeom></wps:spPr><wps:bodyPr/></wps:wsp>
            </a:graphicData></a:graphic></wp:inline></w:drawing>"#
        )
    };
    let ok = shape("407");
    let bad = shape("407.666666666667");
    let run_mc = |body: &str| {
        let mut doc = Doc::minimal();
        doc.set(
            "word/document.xml",
            document_xml(&format!(
                r#"<w:p xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
                        xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"
                        xmlns:wpg="http://schemas.microsoft.com/office/word/2010/wordprocessingGroup"
                        xmlns:wp14="http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing"
                        xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml"
                        xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml"
                        xmlns:a14="http://schemas.microsoft.com/office/drawing/2010/main"
                        xmlns:future2099="http://schemas.microsoft.com/office/word/2099/wordprocessingShape"
                        xmlns:sw="http://purl.oclc.org/ooxml/wordprocessingml/main"
                        xmlns:foreign="urn:example:foreign"
                        xmlns:spoof1="http://schemas.openxmlformats.org.evil.example/ns"
                        xmlns:spoof2="http://schemas.microsoft.com/office-fake/ns"
                        xmlns:spoof3="http://purl.oclc.org/ooxml-fake/ns"><w:r>{body}</w:r></w:p>"#
            )),
        );
        validate(&doc)
    };

    let assert_mc_cases = |cases: &[(&str, String)], want_verdict: Verdict, want_sev: Severity, want_ev: Evidence| {
        for (label, body) in cases {
            let report = run_mc(body);
            assert_eq!(report.verdict, want_verdict, "{label}: {:?}", report.findings);
            if want_sev != Severity::Error {
                assert!(!report.findings.iter().any(|f| f.severity == Severity::Error), "{label}: {:?}", report.findings);
            }
            let dml: Vec<_> = report.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
            assert_eq!(dml.len(), 2, "{label}: {dml:?}");
            for attr in ["wR", "hR"] {
                let Some(finding) = dml.iter().find(|f| f.message.contains(attr)) else {
                    panic!("{label}: missing {attr}: {dml:?}");
                };
                assert_eq!((finding.severity, finding.evidence), (want_sev, want_ev), "{label}/{attr}: {finding:?}");
            }
        }
    };

    // Definitively unselected mc:AlternateContent branches: validator grades Warning / Observed
    // (no Error) and returns Verdict::Pass. Under Warning grade precedence, a definitively
    // unselected enclosing branch reports Warning / Observed even if another enclosing
    // AlternateContent has unresolved selection.
    assert_mc_cases(
        &[
            (
                "fallback-only-bad with Supported Choice",
                format!(r#"<mc:AlternateContent><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#),
            ),
            (
                "fallback-only-bad with empty Supported Choice",
                format!(r#"<mc:AlternateContent><mc:Choice Requires="wps"/><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#),
            ),
            (
                "fallback-only-bad with no-Requires Choice",
                format!(r#"<mc:AlternateContent><mc:Choice>{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#),
            ),
            (
                "fallback-only-bad with Requires=\"w wps\" Choice (CodeRabbit 4782348484)",
                format!(r#"<mc:AlternateContent><mc:Choice Requires="w wps">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#),
            ),
            (
                "fallback-only-bad with allowlisted Choice Requires (wpg wp14 w15 a14)",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="wpg wp14 w15 a14">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "fallback-only-bad with prefix declared on Choice itself",
                format!(
                    r#"<mc:AlternateContent><mc:Choice xmlns:localwps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" Requires="localwps">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "second Choice bad after Supported first Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Choice Requires="w14">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "second Choice with unlisted capability bad after Supported first Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Choice Requires="future2099">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "nested: selected outer Choice, unselected inner Fallback",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="wps"><mc:AlternateContent><mc:Choice Requires="w14">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent></mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "nested: unselected outer Fallback, selected inner Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Fallback><mc:AlternateContent><mc:Choice Requires="w14">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent></mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "nested: unselected second outer Choice wrapping inner unresolved AlternateContent",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Choice Requires="w14"><mc:AlternateContent><mc:Choice Requires="foreign">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent></mc:Choice></mc:AlternateContent>"#
                ),
            ),
            (
                "nested: unresolved outer Choice wrapping definitively unselected inner Fallback",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="future2099"><mc:AlternateContent><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent></mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
        ],
        Verdict::Pass,
        Severity::Warning,
        Evidence::Observed,
    );

    // Unresolved mc:AlternateContent branches (unlisted, undeclared, or empty Requires prefix):
    // an Unresolved Choice makes the whole AlternateContent's selection uncertain, so no branch
    // in it (that Choice, later Choices, or Fallback) is treated as selected -> Warning / MsDocumented
    // and Verdict::Pass. In particular, the q1b-shaped case (Fallback behind a foreign-Requires Choice)
    // is Warning rather than Error because Word refuses that file for the MCE construction, not
    // measurably for the geometry.
    assert_mc_cases(
        &[
            (
                "unresolved foreign Choice bad while Fallback valid",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="foreign">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "unresolved family-shaped unmeasured Choice (2099/wordprocessingShape) bad while Fallback valid",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="future2099">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "unresolved unlisted Strict-URI Choice bad while Fallback valid",
                format!(r#"<mc:AlternateContent><mc:Choice Requires="sw">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#),
            ),
            (
                "FredApps R3 regression: unlisted earlier Choice + bad later Supported Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="future2099">{ok}</mc:Choice><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "FredApps R3 regression: empty unlisted earlier Choice + bad later Supported Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="future2099"/><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "later Supported Choice bad after foreign first Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="foreign">{ok}</mc:Choice><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                // q1b-shaped: Word refuses that file for the MCE construction, not measurably for the geometry.
                "q1b-shaped: Fallback bad behind foreign-namespace Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="foreign">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "FredApps R3 regression: Fallback bad behind unlisted family-shaped Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="future2099">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "Fallback bad behind mixed allowlisted+foreign Requires Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="wps foreign">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "Fallback bad behind spoofed OOXML-like namespace URIs",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="spoof1">{ok}</mc:Choice><mc:Choice Requires="spoof2">{ok}</mc:Choice><mc:Choice Requires="spoof3">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "Fallback bad behind undeclared Requires prefix",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="undeclared">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "empty Requires attribute bad in Choice",
                format!(r#"<mc:AlternateContent><mc:Choice Requires="">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#),
            ),
            (
                "Fallback bad behind empty Requires attribute Choice",
                format!(r#"<mc:AlternateContent><mc:Choice Requires="">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#),
            ),
            (
                "nested: unresolved outer Fallback and unresolved inner Fallback",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="foreign">{ok}</mc:Choice><mc:Fallback><mc:AlternateContent><mc:Choice Requires="foreign">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent></mc:Fallback></mc:AlternateContent>"#
                ),
            ),
        ],
        Verdict::Pass,
        Severity::Warning,
        Evidence::MsDocumented,
    );

    // Supported-selected mc:AlternateContent branches and bare drawing: validator grades
    // Error / Observed and returns Verdict::Fail.
    assert_mc_cases(
        &[
            ("bare drawing outside AlternateContent (r2)", bad.clone()),
            (
                "selected first Choice bad (wps)",
                format!(r#"<mc:AlternateContent><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#),
            ),
            (
                "selected Choice with no Requires bad (r1)",
                format!(r#"<mc:AlternateContent><mc:Choice>{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#),
            ),
            (
                "selected Choice with Requires=\"w wps\" bad (CodeRabbit 4782348484)",
                format!(r#"<mc:AlternateContent><mc:Choice Requires="w wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#),
            ),
            (
                "selected Choice with multi-prefix allowlisted Requires bad",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="wps w14">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            ("choice-less Fallback selected bad", format!(r#"<mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#)),
            (
                "nested: selected outer Choice and selected inner Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="wps"><mc:AlternateContent><mc:Choice Requires="w14">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent></mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "nested: selected outer choice-less Fallback and selected inner choice-less Fallback",
                format!(
                    r#"<mc:AlternateContent><mc:Fallback><mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent></mc:Fallback></mc:AlternateContent>"#
                ),
            ),
        ],
        Verdict::Fail,
        Severity::Error,
        Evidence::Observed,
    );

    // Strict parts (root element namespace under http://purl.oclc.org/ooxml/...) emit
    // Warning / Observed for measured fractional radii (never Error), while unmeasured sibling
    // attributes in the same Strict part still emit Warning / MsDocumented.
    let strict_chart = r#"<?xml version="1.0" encoding="UTF-8"?>
<c:chartSpace xmlns:c="http://purl.oclc.org/ooxml/drawingml/chart"
              xmlns:a="http://purl.oclc.org/ooxml/drawingml/main"
              xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"
              xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
  <mc:AlternateContent>
    <mc:Choice Requires="wps">
      <a:custGeom><a:pathLst><a:path w="100" h="100">
        <a:moveTo><a:pt x="0" y="0"/></a:moveTo>
        <a:arcTo wR="407.666666666667" hR="407.666666666667" stAng="8.5" swAng="cd4"/>
      </a:path></a:pathLst></a:custGeom>
    </mc:Choice>
    <mc:Fallback/>
  </mc:AlternateContent>
</c:chartSpace>"#;
    let strict_hdr = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:hdr xmlns:w="http://purl.oclc.org/ooxml/wordprocessingml/main"
       xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <w:p><w:r>
    <a:custGeom><a:pathLst><a:path w="100" h="100">
      <a:moveTo><a:pt x="0" y="0"/></a:moveTo>
      <a:arcTo wR="407.666666666667" hR="407.666666666667" stAng="0" swAng="cd4"/>
    </a:path></a:pathLst></a:custGeom>
  </w:r></w:p>
</w:hdr>"#;
    let mut strict_parts_doc = Doc::minimal();
    strict_parts_doc.set("word/charts/chart1.xml", strict_chart);
    strict_parts_doc.set("word/header1.xml", strict_hdr);
    let strict_parts_report = validate(&strict_parts_doc);
    assert_eq!(strict_parts_report.verdict, Verdict::Pass, "{:?}", strict_parts_report.findings);
    let strict_dml: Vec<_> = strict_parts_report.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
    assert_eq!(strict_dml.len(), 5, "{strict_dml:?}");
    assert!(strict_dml.iter().all(|f| f.severity == Severity::Warning), "Strict parts must never Error: {strict_dml:?}");
    for (part, attr, want_evidence) in [
        ("word/charts/chart1.xml", "arcTo attribute wR", Evidence::Observed),
        ("word/charts/chart1.xml", "arcTo attribute hR", Evidence::Observed),
        ("word/charts/chart1.xml", "arcTo attribute stAng", Evidence::MsDocumented),
        ("word/header1.xml", "arcTo attribute wR", Evidence::Observed),
        ("word/header1.xml", "arcTo attribute hR", Evidence::Observed),
    ] {
        let matching: Vec<_> = strict_dml.iter().filter(|f| f.part.as_deref() == Some(part) && f.message.contains(attr)).collect();
        assert_eq!(matching.len(), 1, "expected exactly one finding for {part}/{attr}: {strict_dml:?}");
        assert_eq!((matching[0].severity, matching[0].evidence), (Severity::Warning, want_evidence), "{part}/{attr}: {:?}", matching[0]);
    }

    // Full Strict package (conformance="strict" + Strict officeDocument relationship): hits the
    // EntryPointProfile::Strict gate (Verdict::Incomplete, document checks skipped, no Error).
    let strict_doc_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://purl.oclc.org/ooxml/wordprocessingml/main"
            xmlns:a="http://purl.oclc.org/ooxml/drawingml/main"
            conformance="strict">
  <w:body><w:p><w:r>
    <a:custGeom><a:pathLst><a:path w="100" h="100">
      <a:moveTo><a:pt x="0" y="0"/></a:moveTo>
      <a:arcTo wR="407.666666666667" hR="407.666666666667" stAng="0" swAng="cd4"/>
    </a:path></a:pathLst></a:custGeom>
  </w:r></w:p></w:body>
</w:document>"#;
    let mut strict_pkg = Doc::minimal();
    strict_pkg.set(
        "_rels/.rels",
        r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
    );
    strict_pkg.set("word/document.xml", strict_doc_xml);
    let strict_pkg_report = validate(&strict_pkg);
    assert_eq!(strict_pkg_report.verdict, Verdict::Incomplete, "{strict_pkg_report:?}");
    assert!(!strict_pkg_report.findings.iter().any(|f| f.severity == Severity::Error), "{:?}", strict_pkg_report.findings);
    assert!(strict_pkg_report.findings.is_empty(), "EntryPointProfile::Strict gate skips document checks: {:?}", strict_pkg_report.findings);
    assert!(
        strict_pkg_report.coverage_notes.iter().any(|n| n.contains("Strict OOXML profile is unsupported")),
        "{:?}",
        strict_pkg_report.coverage_notes
    );

    // When a Strict w:document part IS reached by the XML scanner (e.g. alongside a Transitional
    // main entry point), word/document.xml must report exactly one DML-COORDINATE finding for wR
    // and one for hR, each Warning / Observed, with no Error.
    let mut strict_doc_scanned = Doc::minimal();
    strict_doc_scanned.set(
        "[Content_Types].xml",
        r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/main.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#,
    );
    strict_doc_scanned.set(
        "_rels/.rels",
        r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/main.xml"/></Relationships>"#,
    );
    strict_doc_scanned.set("word/main.xml", document_xml("<w:p/>"));
    strict_doc_scanned.set("word/document.xml", strict_doc_xml);
    let strict_scanned_report = validate(&strict_doc_scanned);
    assert_eq!(strict_scanned_report.verdict, Verdict::Pass, "{strict_scanned_report:?}");
    assert!(!strict_scanned_report.findings.iter().any(|f| f.severity == Severity::Error), "{:?}", strict_scanned_report.findings);
    let strict_doc_dml: Vec<_> =
        strict_scanned_report.findings.iter().filter(|f| f.rule == "DML-COORDINATE" && f.part.as_deref() == Some("word/document.xml")).collect();
    assert_eq!(strict_doc_dml.len(), 2, "Strict word/document.xml must report wR and hR: {strict_doc_dml:?}");
    for attr in ["arcTo attribute wR", "arcTo attribute hR"] {
        let matching: Vec<_> = strict_doc_dml.iter().filter(|f| f.message.contains(attr)).collect();
        assert_eq!(matching.len(), 1, "expected exactly one DML-COORDINATE finding for {attr}: {strict_doc_dml:?}");
        assert_eq!((matching[0].severity, matching[0].evidence), (Severity::Warning, Evidence::Observed), "{attr}: {:?}", matching[0]);
    }
}

#[test]
fn dml_coordinate_signature_8_corpus_shape_fails_and_integer_twin_passes() {
    // Regression fixture matching the corpus signature-8 shape (d60c276dc845):
    // a wps custom-geometry shape inside mc:AlternateContent / selected mc:Choice Requires="wps"
    // with four a:arcTo elements carrying fractional wR/hR radii and a VML mc:Fallback.
    let build = |radius: &str| {
        let mut doc = Doc::minimal();
        doc.set(
            "word/document.xml",
            document_xml(&format!(
                r#"<w:p xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
                        xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"
                        xmlns:v="urn:schemas-microsoft-com:vml">
                  <w:r>
                    <mc:AlternateContent>
                      <mc:Choice Requires="wps">
                        <w:drawing><wp:inline><wp:extent cx="100000" cy="100000"/><wp:docPr id="1" name="RoundedBox"/>
                          <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
                            <wps:wsp><wps:spPr>
                              <a:custGeom><a:avLst/><a:gdLst/><a:ahLst/><a:cxnLst/><a:rect l="0" t="0" r="r" b="b"/>
                                <a:pathLst><a:path w="21600" h="21600">
                                  <a:moveTo><a:pt x="408" y="0"/></a:moveTo>
                                  <a:lnTo><a:pt x="21192" y="0"/></a:lnTo>
                                  <a:arcTo wR="{radius}" hR="{radius}" stAng="16200000" swAng="5400000"/>
                                  <a:lnTo><a:pt x="21600" y="21192"/></a:lnTo>
                                  <a:arcTo wR="{radius}" hR="{radius}" stAng="0" swAng="5400000"/>
                                  <a:lnTo><a:pt x="408" y="21600"/></a:lnTo>
                                  <a:arcTo wR="{radius}" hR="{radius}" stAng="5400000" swAng="5400000"/>
                                  <a:lnTo><a:pt x="0" y="408"/></a:lnTo>
                                  <a:arcTo wR="{radius}" hR="{radius}" stAng="10800000" swAng="5400000"/>
                                  <a:close/>
                                </a:path></a:pathLst>
                              </a:custGeom>
                            </wps:spPr><wps:bodyPr/></wps:wsp>
                          </a:graphicData></a:graphic>
                        </wp:inline></w:drawing>
                      </mc:Choice>
                      <mc:Fallback>
                        <w:pict><v:roundrect style="width:10pt;height:10pt"/></w:pict>
                      </mc:Fallback>
                    </mc:AlternateContent>
                  </w:r>
                </w:p>"#
            )),
        );
        validate(&doc)
    };

    let failing = build("407.666666666667");
    assert_eq!(failing.verdict, Verdict::Fail, "{:?}", failing.findings);
    let dml: Vec<_> = failing.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
    assert_eq!(dml.len(), 8, "four arcTo elements x (wR, hR) = 8 findings: {dml:?}");
    assert!(dml.iter().all(|f| f.severity == Severity::Error && f.evidence == Evidence::Observed), "{dml:?}");

    let passing = build("407");
    assert_eq!(passing.verdict, Verdict::Pass, "{:?}", passing.findings);
    assert!(passing.findings.is_empty(), "{:?}", passing.findings);
}

#[test]
fn dml_coordinate_unresolved_alternate_content_withholds_error() {
    let shape = |radius: &str| {
        format!(
            r#"<a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo>
            <a:arcTo wR="{radius}" hR="{radius}" stAng="0" swAng="cd4"/>
            </a:path></a:pathLst></a:custGeom>"#
        )
    };
    let ok = shape("407");
    let bad = shape("407.666666666667");

    // In a DOCTYPE-tolerated part (word/diagrams/layout1.xml), entity-obscured AlternateContent
    // selection must withhold DML-COORDINATE Error (Warning / MsDocumented only, no Error, never Fail).
    let run_diagram = |body: &str| {
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE dgm:layoutDef [
  <!ENTITY mcns "http://schemas.openxmlformats.org/markup-compatibility/2006">
  <!ENTITY wpsns "http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
  <!ENTITY req "wps">
]>
<dgm:layoutDef xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram"
               xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
               xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"
               xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
  {body}
</dgm:layoutDef>"#
        );
        let mut doc = Doc::minimal();
        doc.set("word/diagrams/layout1.xml", xml);
        validate(&doc)
    };

    for (label, body) in [
        (
            "unresolved AlternateContent with bad Choice",
            format!(
                r#"<mc:AlternateContent xmlns:mc="&mcns;"><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        (
            "unresolved AlternateContent with bad Fallback",
            format!(
                r#"<mc:AlternateContent xmlns:mc="&mcns;"><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        ("unresolved AlternateContent with direct bad geometry", format!(r#"<mc:AlternateContent xmlns:mc="&mcns;">{bad}</mc:AlternateContent>"#)),
        (
            "unresolved AlternateContent with literal-mc Choice child",
            format!(
                r#"<mc:AlternateContent xmlns:mc="&mcns;"><mc:Choice xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        (
            "unresolved outer AlternateContent wrapping resolved selected inner AlternateContent",
            format!(
                r#"<mc:AlternateContent xmlns:mc="&mcns;"><mc:Choice Requires="wps"><mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent></mc:Choice></mc:AlternateContent>"#
            ),
        ),
        (
            "resolved AlternateContent with unresolved Choice before Fallback",
            format!(
                r#"<mc:AlternateContent><q:Choice xmlns:q="&mcns;" Requires="wps">{ok}</q:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        (
            "resolved AlternateContent with entity-obscured Requires prefix before Fallback",
            format!(
                r#"<mc:AlternateContent><mc:Choice xmlns:ewps="&wpsns;" Requires="ewps">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        (
            "resolved AlternateContent with entity-obscured Requires value before Fallback",
            format!(r#"<mc:AlternateContent><mc:Choice Requires="&req;">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#),
        ),
    ] {
        let report = run_diagram(&body);
        assert_ne!(report.verdict, Verdict::Fail, "{label}: {:?}", report.findings);
        assert!(!report.findings.iter().any(|f| f.severity == Severity::Error), "{label}: {:?}", report.findings);
        let dml: Vec<_> = report.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
        assert_eq!(dml.len(), 2, "{label}: {dml:?}");
        for attr in ["arcTo attribute wR", "arcTo attribute hR"] {
            let matching: Vec<_> = dml.iter().filter(|f| f.message.contains(attr)).collect();
            assert_eq!(matching.len(), 1, "{label}/{attr}: {dml:?}");
            assert_eq!(
                (matching[0].severity, matching[0].evidence),
                (Severity::Warning, Evidence::MsDocumented),
                "{label}/{attr}: {:?}",
                matching[0]
            );
        }
    }

    // Established selection in the same DOCTYPE-tolerated part still emits Error / Observed and Fails.
    let established = run_diagram(&format!(
        r#"<mc:AlternateContent><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
    ));
    assert_eq!(established.verdict, Verdict::Fail, "{:?}", established.findings);
    let est_dml: Vec<_> = established.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
    assert_eq!(est_dml.len(), 2, "{est_dml:?}");
    assert!(est_dml.iter().all(|f| f.severity == Severity::Error && f.evidence == Evidence::Observed), "{est_dml:?}");
}

#[test]
fn dml_coordinate_profile_branch_decision_table() {
    #[derive(Clone, Copy)]
    enum ProfileKind {
        Transitional,
        Strict,
        Unresolved,
    }
    #[derive(Clone, Copy)]
    enum BranchKind {
        SupportedSelected,
        Bare,
        Unselected,
        Unresolved,
    }

    let shape = |radius: &str| {
        format!(
            r#"<a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo>
            <a:arcTo wR="{radius}" hR="{radius}" stAng="0" swAng="cd4"/>
            </a:path></a:pathLst></a:custGeom>"#
        )
    };
    let ok = shape("407");
    let bad = shape("407.666666666667");

    let common_ns = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
                xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
                xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"
                xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"
                xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml"
                xmlns:future2099="http://schemas.microsoft.com/office/word/2099/wordprocessingShape""#;

    let wrap_profile = |profile_label: &str, body: &str| -> String {
        match profile_label {
            "transitional" => format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE dgm:layoutDef [
  <!ENTITY mcns "http://schemas.openxmlformats.org/markup-compatibility/2006">
]>
<dgm:layoutDef xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram" {common_ns}>
  {body}
</dgm:layoutDef>"#
            ),
            "strict" => format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE dgm:layoutDef [
  <!ENTITY mcns "http://schemas.openxmlformats.org/markup-compatibility/2006">
]>
<dgm:layoutDef xmlns:dgm="http://purl.oclc.org/ooxml/drawingml/diagram" {common_ns}>
  {body}
</dgm:layoutDef>"#
            ),
            "unresolved-entity-prefix" => format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE dgm:layoutDef [
  <!ENTITY dgmns "http://schemas.openxmlformats.org/drawingml/2006/diagram">
  <!ENTITY mcns "http://schemas.openxmlformats.org/markup-compatibility/2006">
]>
<dgm:layoutDef xmlns:dgm="&dgmns;" {common_ns}>
  {body}
</dgm:layoutDef>"#
            ),
            "unresolved-entity-default" => format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE layoutDef [
  <!ENTITY dgmns "http://schemas.openxmlformats.org/drawingml/2006/diagram">
  <!ENTITY mcns "http://schemas.openxmlformats.org/markup-compatibility/2006">
]>
<layoutDef xmlns="&dgmns;" {common_ns}>
  {body}
</layoutDef>"#
            ),
            "unresolved-unbound-root" => format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE layoutDef [
  <!ENTITY mcns "http://schemas.openxmlformats.org/markup-compatibility/2006">
]>
<layoutDef {common_ns}>
  {body}
</layoutDef>"#
            ),
            other => panic!("unexpected profile label: {other}"),
        }
    };

    let profiles = [
        ("transitional", ProfileKind::Transitional),
        ("strict", ProfileKind::Strict),
        ("unresolved-entity-prefix", ProfileKind::Unresolved),
        ("unresolved-entity-default", ProfileKind::Unresolved),
        ("unresolved-unbound-root", ProfileKind::Unresolved),
    ];

    let branches = [
        (
            "supported-selected: Choice Requires=wps",
            BranchKind::SupportedSelected,
            format!(r#"<mc:AlternateContent><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#),
        ),
        (
            "supported-selected: Choice Requires=w wps",
            BranchKind::SupportedSelected,
            format!(r#"<mc:AlternateContent><mc:Choice Requires="w wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#),
        ),
        (
            "supported-selected: Choice without Requires",
            BranchKind::SupportedSelected,
            format!(r#"<mc:AlternateContent><mc:Choice>{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#),
        ),
        (
            "supported-selected: choice-less Fallback",
            BranchKind::SupportedSelected,
            format!(r#"<mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#),
        ),
        ("bare: outside AlternateContent", BranchKind::Bare, bad.clone()),
        (
            "unselected: Fallback behind Supported Choice",
            BranchKind::Unselected,
            format!(r#"<mc:AlternateContent><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#),
        ),
        (
            "unselected: second Choice behind Supported Choice",
            BranchKind::Unselected,
            format!(
                r#"<mc:AlternateContent><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Choice Requires="w14">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        (
            "unselected: outer unselected Fallback wrapping inner unresolved AlternateContent",
            BranchKind::Unselected,
            format!(
                r#"<mc:AlternateContent><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Fallback><mc:AlternateContent><mc:Choice Requires="future2099">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent></mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        (
            "unselected: outer unresolved AlternateContent wrapping inner unselected Fallback",
            BranchKind::Unselected,
            format!(
                r#"<mc:AlternateContent xmlns:mc="&mcns;"><mc:Choice Requires="wps"><mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent></mc:Choice></mc:AlternateContent>"#
            ),
        ),
        (
            "unresolved: unlisted Choice",
            BranchKind::Unresolved,
            format!(
                r#"<mc:AlternateContent><mc:Choice Requires="future2099">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        (
            "unresolved: later Supported Choice after unlisted Choice",
            BranchKind::Unresolved,
            format!(
                r#"<mc:AlternateContent><mc:Choice Requires="future2099">{ok}</mc:Choice><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        (
            "unresolved: Fallback behind unlisted Choice",
            BranchKind::Unresolved,
            format!(
                r#"<mc:AlternateContent><mc:Choice Requires="future2099">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        (
            "unresolved: entity-obscured AlternateContent",
            BranchKind::Unresolved,
            format!(
                r#"<mc:AlternateContent xmlns:mc="&mcns;"><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
    ];

    for (profile_label, profile_kind) in profiles {
        for (branch_label, branch_kind, body) in &branches {
            let xml = wrap_profile(profile_label, body);
            let mut doc = Doc::minimal();
            doc.set("word/diagrams/layout1.xml", xml);
            let report = validate(&doc);

            let (want_sev, want_ev) = match (profile_kind, branch_kind) {
                (ProfileKind::Transitional, BranchKind::SupportedSelected | BranchKind::Bare) => (Severity::Error, Evidence::Observed),
                (ProfileKind::Strict, _) | (_, BranchKind::Unselected) => (Severity::Warning, Evidence::Observed),
                (ProfileKind::Transitional, BranchKind::Unresolved)
                | (ProfileKind::Unresolved, BranchKind::SupportedSelected | BranchKind::Bare | BranchKind::Unresolved) => {
                    (Severity::Warning, Evidence::MsDocumented)
                }
            };

            if want_sev == Severity::Error {
                assert_eq!(report.verdict, Verdict::Fail, "{profile_label} x {branch_label}: {:?}", report.findings);
            } else {
                assert_ne!(report.verdict, Verdict::Fail, "{profile_label} x {branch_label}: {:?}", report.findings);
                assert!(!report.findings.iter().any(|f| f.severity == Severity::Error), "{profile_label} x {branch_label}: {:?}", report.findings);
            }

            let dml: Vec<_> = report.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
            assert_eq!(dml.len(), 2, "{profile_label} x {branch_label}: {dml:?}");
            for attr in ["arcTo attribute wR", "arcTo attribute hR"] {
                let matching: Vec<_> = dml.iter().filter(|f| f.message.contains(attr)).collect();
                assert_eq!(matching.len(), 1, "{profile_label} x {branch_label} / {attr}: {dml:?}");
                assert_eq!(
                    (matching[0].severity, matching[0].evidence),
                    (want_sev, want_ev),
                    "{profile_label} x {branch_label} / {attr}: {:?}",
                    matching[0]
                );
            }
        }
    }
}
