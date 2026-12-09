//! Integration tests for `wordcraft-validate`, one per contractual rule id. Every negative fixture
//! asserts the rule id **and** the part it is reported against (F11), so a test can never pass on
//! the right rule reported against the wrong part.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use crate::common::{
    CT_CHART, CT_COMMENTS, CT_COMMENTS_EXT, CT_COMMENTS_IDS, CT_CORE_PROPS, CT_CUSTOM_PROPS, CT_CUSTOMXML_PROPS, CT_ENDNOTES, CT_FONT_TABLE,
    CT_FOOTER, CT_FOOTNOTES, CT_GLOSSARY, CT_HEADER, CT_MACRO_MAIN, CT_MACRO_TEMPLATE_MAIN, CT_MAIN, CT_NUMBERING, CT_PEOPLE, CT_SETTINGS, CT_STYLES,
    CT_TEMPLATE_MAIN, CT_WEB_SETTINGS, Doc, REL_CORE_PROPS, add_header, claim_entry_method, content_types_xml, corrupt_entry_data, document_xml, ns,
    rels_xml, replace_all, rich_content_types, utf16_le_with_bom,
};
use wordcraft_validate::{Evidence, Finding, Report, Severity, Verdict, validate_bytes, validate_path};

const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const MC_NS: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const W14_NS: &str = "http://schemas.microsoft.com/office/word/2010/wordml";
const W15_NS: &str = "http://schemas.microsoft.com/office/word/2012/wordml";
const W16CID_NS: &str = "http://schemas.microsoft.com/office/word/2016/wordml/cid";
const DS_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/customXml";

/// Every rule id a minimal, fully checkable package runs, in the documented order.
/// `COMMENTEX-LINK`, `COREPROP-TIMESTAMP`, and `DML-COORDINATE` require their respective input parts/markup.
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

// =========================================================================
// COREPROP-TIMESTAMP (#8425): literal measured-cell table for core.xml
// =========================================================================

fn doc_with_core_xml(core_xml: &str) -> Doc {
    let mut d = Doc::minimal();
    d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml);
    let root_rels = rels_xml(&format!(
        concat!(
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            r#"<Relationship Id="rId2" Type="{}" Target="docProps/core.xml"/>"#,
        ),
        REL_CORE_PROPS,
    ));
    d.set("_rels/.rels", root_rels);
    d
}

fn core_xml_with_pair(created: &str, modified: &str) -> String {
    format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
            r#"xmlns:dc="http://purl.org/dc/elements/1.1/" "#,
            r#"xmlns:dcterms="http://purl.org/dc/terms/" "#,
            r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
            r#"<dc:title>Test</dc:title>"#,
            r#"<dcterms:created xsi:type="dcterms:W3CDTF">{}</dcterms:created>"#,
            r#"<dcterms:modified xsi:type="dcterms:W3CDTF">{}</dcterms:modified>"#,
            r#"</cp:coreProperties>"#,
        ),
        created, modified,
    )
}

fn core_xml_with_modified(value: &str) -> String {
    core_xml_with_pair("2026-12-02T15:04:05Z", value)
}

fn core_xml_with_created(value: &str) -> String {
    core_xml_with_pair(value, "2026-12-02T15:04:05Z")
}

fn core_xml_with_modified_probe(modified_inner: &str) -> String {
    format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
            r#"xmlns:dc="http://purl.org/dc/elements/1.1/" "#,
            r#"xmlns:dcterms="http://purl.org/dc/terms/" "#,
            r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" "#,
            r#"xmlns:probe="urn:wordcraft:probe">"#,
            r#"<dc:title>Test</dc:title>"#,
            r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:created>"#,
            r#"<dcterms:modified xsi:type="dcterms:W3CDTF">{}</dcterms:modified>"#,
            r#"</cp:coreProperties>"#,
        ),
        modified_inner,
    )
}

fn core_xml_with_created_probe(created_inner: &str) -> String {
    format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
            r#"xmlns:dc="http://purl.org/dc/elements/1.1/" "#,
            r#"xmlns:dcterms="http://purl.org/dc/terms/" "#,
            r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" "#,
            r#"xmlns:probe="urn:wordcraft:probe">"#,
            r#"<dc:title>Test</dc:title>"#,
            r#"<dcterms:created xsi:type="dcterms:W3CDTF">{}</dcterms:created>"#,
            r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified>"#,
            r#"</cp:coreProperties>"#,
        ),
        created_inner,
    )
}

/// Campaign tag legend for the `COREPROP-TIMESTAMP` measured tables below (every tag corresponds
/// to a Windows Word probe v2 campaign documented in `crates/validate/corpus/EVIDENCE.md`):
///
/// - `[T]`: Law trial (61 fixtures on `dcterms:modified`: 16 OPEN, 45 REFUSE; refusals re-probed in Tranche A, zero flips).
/// - `[A]`, `[A §6]`: Tranche A finish sweep (43 fixtures, including the 14-form `dcterms:created` suite `[A §6]`).
/// - `[B]`, `[B3]`, `[B10-control]`, `[B25]`, `[B27]`–`[B39]`: Boundary campaign fixtures 1–39 (two independent fresh Word sessions, zero flips); `[A/B]` and `[B/A]` denote rows corroborated across Tranche A and the boundary campaign.
/// - `[T+]`, `[B/T+]`: Positive-offset top-up (and boundary corroboration).
/// - `[N]`: Negative-offset top-up.
/// - `[F: R1]`–`[F: R5]`, `[F: R3 / A]`: Fraction-residual batch (and Tranche A corroboration).
/// - `[M]`, `[M/F]`, `[M/T+]`, `[M/N]`: Offset-minutes batch (and fraction/offset top-up corroborations).
/// - `[Top-up 2026-12-04]`: Fraction-offset and no-timezone top-up (two independent fresh sessions).
/// - `[CTRL]`: Canonical control (`2026-12-02T15:04:05Z`, `RESULTS2` and `RESULTS3`).
/// - `[G01]`–`[G18]`, `[G20]`–`[G89]`: `RESULTS2` generalized-cells campaign (88 numbered cells; no `G19` in record; two fresh sessions, zero flips).
/// - `[H01]`–`[H29]`: `RESULTS3` round-3 boundary-settling campaign (29 numbered cells; two fresh sessions, zero flips).
///
/// `[T]` Law trial: 16 measured OPEN rows on `dcterms:modified`.
const COREPROP_TRIAL_OPENS: &[(&str, &str)] = &[
    ("[T] canonical UTC", "2026-12-02T15:04:05Z"),
    ("[T] date-only bare", "2026-12-02"),
    ("[T] datetime no timezone", "2026-12-02T15:04:05"),
    ("[T] offset +02:00", "2026-12-02T15:04:05+02:00"),
    ("[T] compact offset +0200", "2026-12-02T15:04:05+0200"),
    ("[T] offset -05:00", "2026-12-02T15:04:05-05:00"),
    ("[T] offset +00:00", "2026-12-02T15:04:05+00:00"),
    ("[T] fraction 3 digits with Z", "2026-12-02T15:04:05.123Z"),
    ("[T] fraction 6 digits with Z", "2026-12-02T15:04:05.123456Z"),
    ("[T] fraction 3 digits with +02:00", "2026-12-02T15:04:05.123+02:00"),
    ("[T] Feb 29 leap datetime", "2024-02-29T15:04:05Z"),
    ("[T] year 9999", "9999-12-31T23:59:59Z"),
    ("[T] year-only", "2026"),
    ("[T] year-month", "2026-12"),
    ("[T] time-only", "15:04:05Z"),
    ("[T] offset minute 99 (+02:99)", "2026-12-02T15:04:05+02:99"),
];

/// `[T]` Law trial: 45 measured REFUSE rows on `dcterms:modified` (no surplus rows).
const COREPROP_TRIAL_REFUSES: &[(&str, &str, &str)] = &[
    ("[T] hour 25", "2026-12-02T25:04:05Z", "time-range"),
    ("[T] month 13", "2026-13-02T15:04:05Z", "calendar"),
    ("[T] month 00", "2026-00-02T15:04:05Z", "calendar"),
    ("[T] day 32", "2026-12-32T15:04:05Z", "calendar"),
    ("[T] day 00", "2026-12-00T15:04:05Z", "calendar"),
    ("[T] minute 60", "2026-12-02T15:60:05Z", "time-range"),
    ("[T] second 60", "2026-12-02T15:04:60Z", "time-range"),
    ("[T] empty", "", "empty"),
    ("[T] garbage", "garbage", "lexical"),
    ("[T] lowercase z", "2026-12-02T15:04:05z", "timezone"),
    ("[T] missing seconds", "2026-12-02T15:04Z", "lexical"),
    ("[T] space separator", "2026-12-02 15:04:05Z", "lexical"),
    ("[T] UTC suffix", "2026-12-02T15:04:05UTC", "timezone"),
    ("[T] GMT suffix", "2026-12-02T15:04:05GMT", "timezone"),
    ("[T] double ZZ", "2026-12-02T15:04:05ZZ", "timezone"),
    ("[T] basic format", "20261202T150405Z", "lexical"),
    ("[T] no-colons time", "2026-12-02T150405Z", "lexical"),
    ("[T] lowercase t", "2026-12-02t15:04:05Z", "lexical"),
    ("[T] slash separator", "2026/12/02T15:04:05Z", "lexical"),
    ("[T] dot separator", "2026.12.02T15:04:05Z", "lexical"),
    ("[T] US format", "12/02/2026", "lexical"),
    ("[T] week date", "2026-W49-3", "lexical"),
    ("[T] ordinal date", "2026-336", "lexical"),
    ("[T] epoch integer", "1764702245", "lexical"),
    ("[T] 2-digit year", "26-12-02T15:04:05Z", "lexical"),
    ("[T] 5-digit year 02026", "02026-12-02T15:04:05Z", "lexical"),
    ("[T] year 0000", "0000-12-02T15:04:05Z", "calendar"),
    ("[T] single-digit month", "2026-2-02T15:04:05Z", "lexical"),
    ("[T] single-digit day", "2026-12-2T15:04:05Z", "lexical"),
    ("[T] single-digit hour", "2026-12-02T5:04:05Z", "lexical"),
    ("[T] date-only + Z", "2026-12-02Z", "timezone"),
    ("[T] date-only + +02:00", "2026-12-02+02:00", "timezone"),
    ("[T] offset hour-only +02", "2026-12-02T15:04:05+02", "timezone"),
    ("[T] offset single-digit hour +2:00", "2026-12-02T15:04:05+2:00", "timezone"),
    ("[T] offset hour +25:00", "2026-12-02T15:04:05+25:00", "timezone"),
    ("[T] comma fraction", "2026-12-02T15:04:05,123Z", "fraction"),
    ("[T] trailing-dot fraction", "2026-12-02T15:04:05.Z", "fraction"),
    ("[T] 9-digit fraction with Z", "2026-12-02T15:04:05.123456789Z", "fraction"),
    ("[T] Feb 30", "2026-02-30T15:04:05Z", "calendar"),
    ("[T] leap second 23:59:60", "2026-12-02T23:59:60Z", "time-range"),
    ("[T] hour 24:00:00", "2026-12-02T24:00:00Z", "time-range"),
    ("[T] leading space", " 2026-12-02T15:04:05Z", "whitespace"),
    ("[T] trailing space", "2026-12-02T15:04:05Z ", "whitespace"),
    ("[T] all-space", "   ", "whitespace"),
    ("[T] 5-digit year 10000", "10000-01-01T00:00:00Z", "lexical"),
];

/// Post-trial measured OPEN rows on `dcterms:modified` (`[A]`, `[B]`, `[T+]`, `[N]`, `[F]`, `[Top-up 2026-12-04]`): 24 rows.
const COREPROP_POST_TRIAL_MODIFIED_OPENS: &[(&str, &str)] = &[
    ("[B10-control] date-only leap day", "2024-02-29"),
    ("[B] fraction 1 digit with Z", "2026-12-02T15:04:05.1Z"),
    ("[B] fraction 2 digits with Z", "2026-12-02T15:04:05.12Z"),
    ("[B] fraction 4 digits with Z", "2026-12-02T15:04:05.1234Z"),
    ("[B] fraction 5 digits with Z", "2026-12-02T15:04:05.12345Z"),
    ("[B] fraction 7 digits with Z", "2026-12-02T15:04:05.1234567Z"),
    ("[B] fraction 8 digits with Z", "2026-12-02T15:04:05.12345678Z"),
    ("[A] fraction 6 digits no timezone", "2026-12-02T15:04:05.123456"),
    ("[Top-up 2026-12-04] fraction 7 digits no timezone", "2026-12-02T15:04:05.1234567"),
    ("[Top-up 2026-12-04] fraction 8 digits no timezone", "2026-12-02T15:04:05.12345678"),
    ("[B/T+] fraction 1 digit +02:00", "2026-12-02T15:04:05.1+02:00"),
    ("[B/T+] fraction 2 digits +02:00", "2026-12-02T15:04:05.12+02:00"),
    ("[F: R1] fraction 1 digit -05:00", "2026-12-02T15:04:05.1-05:00"),
    ("[F: R2] fraction 2 digits -05:00", "2026-12-02T15:04:05.12-05:00"),
    ("[F: R3 / A] fraction 3 digits -05:00", "2026-12-02T15:04:05.123-05:00"),
    ("[T+] offset +03:00", "2026-12-02T15:04:05+03:00"),
    ("[T+] offset +07:00", "2026-12-02T15:04:05+07:00"),
    ("[T+] offset +10:00", "2026-12-02T15:04:05+10:00"),
    ("[T+] offset +13:00", "2026-12-02T15:04:05+13:00"),
    ("[N] offset -00:00", "2026-12-02T15:04:05-00:00"),
    ("[N] offset -01:00", "2026-12-02T15:04:05-01:00"),
    ("[N] offset -12:00", "2026-12-02T15:04:05-12:00"),
    ("[A] offset minute 60 (+02:60)", "2026-12-02T15:04:05+02:60"),
    ("[B30] time-only 9-digit fraction", "15:04:05.123456789Z"),
];

/// Post-trial measured REFUSE rows on `dcterms:modified` (`[A]`, `[B]`, `[T+]`, `[N]`, `[F]`, `[M]`, `[Top-up 2026-12-04]`): 57 rows.
const COREPROP_POST_TRIAL_MODIFIED_REFUSES: &[(&str, &str, &str)] = &[
    // Nonexistent calendar dates (4)
    ("[B] century non-leap 1900-02-29 datetime", "1900-02-29T15:04:05Z", "calendar"),
    ("[B] non-leap 2025-02-29 datetime", "2025-02-29T15:04:05Z", "calendar"),
    ("[B3] non-leap 2025-02-29 date-only", "2025-02-29", "calendar"),
    ("[B] April 31 datetime", "2026-04-31T15:04:05Z", "calendar"),
    // Range / width (6)
    ("[B] hour 26", "2026-12-02T26:04:05Z", "time-range"),
    ("[B] second 61", "2026-12-02T15:04:61Z", "time-range"),
    ("[B] single-digit minute", "2026-12-02T15:4:05Z", "lexical"),
    ("[B] year-month 0000-01", "0000-01", "calendar"),
    ("[B] year-month 2026-00", "2026-00", "calendar"),
    ("[B] year-month 2026-13", "2026-13", "calendar"),
    // Fractions (13)
    ("[B] 10-digit fraction with Z", "2026-12-02T15:04:05.1234567890Z", "fraction"),
    ("[A/B] 7-digit fraction with lowercase z", "2026-12-02T15:04:05.1234567z", "timezone"),
    ("[A/B] 7-digit fraction with +25:00", "2026-12-02T15:04:05.1234567+25:00", "timezone"),
    ("[F: R4] 4-digit fraction -05:00", "2026-12-02T15:04:05.1234-05:00", "fraction"),
    ("[F: R5] 5-digit fraction -05:00", "2026-12-02T15:04:05.12345-05:00", "fraction"),
    ("[A] 6-digit fraction -05:00", "2026-12-02T15:04:05.123456-05:00", "fraction"),
    ("[Top-up 2026-12-04] 4-digit fraction +02:00", "2026-12-02T15:04:05.1234+02:00", "fraction"),
    ("[Top-up 2026-12-04] 5-digit fraction +02:00", "2026-12-02T15:04:05.12345+02:00", "fraction"),
    ("[Top-up 2026-12-04] 6-digit fraction +02:00", "2026-12-02T15:04:05.123456+02:00", "fraction"),
    ("[Top-up 2026-12-04] 7-digit fraction +02:00", "2026-12-02T15:04:05.1234567+02:00", "fraction"),
    ("[Top-up 2026-12-04] 8-digit fraction +02:00", "2026-12-02T15:04:05.12345678+02:00", "fraction"),
    ("[Top-up 2026-12-04] 6-digit fraction +02:60", "2026-12-02T15:04:05.123456+02:60", "fraction"),
    ("[Top-up 2026-12-04] 6-digit fraction +02:99", "2026-12-02T15:04:05.123456+02:99", "fraction"),
    // Offsets outside [-12:00, +13:00] (18)
    ("[M/F] offset +13:01", "2026-12-02T15:04:05+13:01", "timezone"),
    ("[M/F] offset +13:30", "2026-12-02T15:04:05+13:30", "timezone"),
    ("[M/F] offset +13:45", "2026-12-02T15:04:05+13:45", "timezone"),
    ("[M/F] offset +13:59", "2026-12-02T15:04:05+13:59", "timezone"),
    ("[T+] offset +14:00", "2026-12-02T15:04:05+14:00", "timezone"),
    ("[M/T+] offset +14:59", "2026-12-02T15:04:05+14:59", "timezone"),
    ("[B/A] offset +15:00", "2026-12-02T15:04:05+15:00", "timezone"),
    ("[B/A] offset +24:00", "2026-12-02T15:04:05+24:00", "timezone"),
    ("[B/A] offset +25:99", "2026-12-02T15:04:05+25:99", "timezone"),
    ("[B/A] offset +26:00", "2026-12-02T15:04:05+26:00", "timezone"),
    ("[M] offset -12:01", "2026-12-02T15:04:05-12:01", "timezone"),
    ("[M] offset -12:30", "2026-12-02T15:04:05-12:30", "timezone"),
    ("[M] offset -12:59", "2026-12-02T15:04:05-12:59", "timezone"),
    ("[N] offset -13:00", "2026-12-02T15:04:05-13:00", "timezone"),
    ("[M/N] offset -13:59", "2026-12-02T15:04:05-13:59", "timezone"),
    ("[N] offset -14:00", "2026-12-02T15:04:05-14:00", "timezone"),
    ("[N] offset -20:00", "2026-12-02T15:04:05-20:00", "timezone"),
    ("[B/A] offset -25:00", "2026-12-02T15:04:05-25:00", "timezone"),
    // Offset spellings (3)
    ("[B/A] compact offset +2500", "2026-12-02T15:04:05+2500", "timezone"),
    ("[B/A] 3-digit minute +02:100", "2026-12-02T15:04:05+02:100", "timezone"),
    ("[B/A] offset +99:99", "2026-12-02T15:04:05+99:99", "timezone"),
    // Reduced precision with timezone designator (6)
    ("[A/B] year-only + Z", "2026Z", "timezone"),
    ("[A/B] year-month + Z", "2026-12Z", "timezone"),
    ("[A/B] year-month + +02:00", "2026-12+02:00", "timezone"),
    ("[B25] date-only + +0200", "2026-12-02+0200", "timezone"),
    ("[A/B] date-only + lowercase z", "2026-12-02z", "timezone"),
    ("[B27] year-month + -05:00 tail", "2026-12-05:00", "timezone"),
    // Whitespace (5)
    ("[B31] leading TAB", "\t2026-12-02T15:04:05Z", "whitespace"),
    ("[B32] trailing TAB", "2026-12-02T15:04:05Z\t", "whitespace"),
    ("[B33] TAB separator", "2026-12-02\t15:04:05Z", "whitespace"),
    ("[A] newline-wrapped with indent", "\n  2026-12-02T15:04:05Z\n", "whitespace"),
    ("[A] single leading newline", "\n2026-12-02T15:04:05Z", "whitespace"),
    // Time-only malformed (2)
    ("[B28] time-only hour 25 +02:00", "25:04:05+02:00", "time-range"),
    ("[B29] time-only lowercase z", "15:04:05z", "timezone"),
];

/// `dcterms:created` measured OPEN rows (`[A §6]`): 6 rows.
const COREPROP_CREATED_OPENS: &[(&str, &str)] = &[
    ("[A §6] created canonical Z", "2026-12-02T15:04:05Z"),
    ("[A §6] created fractional seconds", "2026-12-02T15:04:05.123Z"),
    ("[A §6] created offset +02:00", "2026-12-02T15:04:05+02:00"),
    ("[A §6] created compact +0200", "2026-12-02T15:04:05+0200"),
    ("[A §6] created no timezone", "2026-12-02T15:04:05"),
    ("[A §6] created date-only", "2026-12-02"),
];

/// `dcterms:created` measured REFUSE rows (`[A §6]` 8 rows, with `[B34]`/`[B35]` confirming two, plus `[B36]`): 9 distinct rows.
const COREPROP_CREATED_REFUSES: &[(&str, &str, &str)] = &[
    ("[A §6 / B35] created bad hour 25", "2026-12-02T25:04:05Z", "time-range"),
    ("[A §6] created bad month 13", "2026-13-02T15:04:05Z", "calendar"),
    ("[A §6] created missing seconds", "2026-12-02T15:04Z", "lexical"),
    ("[A §6] created space separator", "2026-12-02 15:04:05Z", "lexical"),
    ("[A §6] created lowercase z", "2026-12-02T15:04:05z", "timezone"),
    ("[A §6] created UTC suffix", "2026-12-02T15:04:05UTC", "timezone"),
    ("[A §6] created empty", "", "empty"),
    ("[A §6 / B34] created garbage", "garbage", "lexical"),
    ("[B36] created 9-digit fraction", "2026-12-02T15:04:05.123456789Z", "fraction"),
];

/// `RESULTS2` measured OPEN rows on `dcterms:modified` (`[G87]`, `[G89]`): 2 rows.
const COREPROP_RESULTS2_MODIFIED_OPENS: &[(&str, &str)] =
    &[("[G87] G87-timeonly-offset", "15:04:05+02:00"), ("[G89] G89-timeonly-frac3", "15:04:05.123Z")];

/// `RESULTS2` measured OPEN rows on `dcterms:created` (`[G80]`): 1 row.
const COREPROP_RESULTS2_CREATED_OPENS: &[(&str, &str)] = &[("[G80] G80-cre-frac5", "2026-12-02T15:04:05.12345Z")];

/// `RESULTS2` measured REFUSE text rows on `dcterms:modified` (`[G01-G18]`, `[G20-G69]`, `[G88]`): 69 rows.
const COREPROP_RESULTS2_MODIFIED_REFUSES: &[(&str, &str, &str)] = &[
    // CAL (11)
    ("[G01] G01-cal-apr31-y2027", "2027-04-31T15:04:05Z", "calendar"),
    ("[G02] G02-cal-feb30-leap2024", "2024-02-30T15:04:05Z", "calendar"),
    ("[G03] G03-cal-feb30-y1999-t0", "1999-02-30T00:00:00Z", "calendar"),
    ("[G04] G04-cal-day32-jan2027", "2027-01-32T15:04:05Z", "calendar"),
    ("[G05] G05-cal-day32-apr", "2026-04-32T15:04:05Z", "calendar"),
    ("[G06] G06-cal-day00-jun2027", "2027-06-00T15:04:05Z", "calendar"),
    ("[G07] G07-cal-month00-y2027-d31", "2027-00-31T15:04:05Z", "calendar"),
    ("[G08] G08-cal-month13-y2027-t0", "2027-13-01T00:00:00Z", "calendar"),
    ("[G09] G09-cal-month13-d31-tmax", "2026-13-31T23:59:59Z", "calendar"),
    ("[G10] G10-cal-year0000-jun15", "0000-06-15T15:04:05Z", "calendar"),
    ("[G11] G11-cal-year0000-jan31-tmax", "0000-01-31T23:59:59Z", "calendar"),
    // CAL-A (7)
    ("[G12] G12-cala-feb29-y2026-dt", "2026-02-29T15:04:05Z", "calendar"),
    ("[G13] G13-cala-feb29-y2023-dt", "2023-02-29T23:59:59Z", "calendar"),
    ("[G14] G14-cala-feb29-y2100-dt", "2100-02-29T15:04:05Z", "calendar"),
    ("[G15] G15-cala-feb29-y1900-dateonly", "1900-02-29", "calendar"),
    ("[G16] G16-cala-feb29-y2026-dateonly", "2026-02-29", "calendar"),
    ("[G17] G17-cala-feb30-dateonly", "2026-02-30", "calendar"),
    ("[G18] G18-cala-apr31-dateonly", "2026-04-31", "calendar"),
    // CLK (6)
    ("[G20] G20-clk-hour25-t0", "2026-12-02T25:00:00Z", "time-range"),
    ("[G21] G21-clk-hour25-y2027-tmax", "2027-01-15T25:59:59Z", "time-range"),
    ("[G22] G22-clk-hour26-y2027-tmax", "2027-01-15T26:59:59Z", "time-range"),
    ("[G23] G23-clk-min60-variant", "2027-03-01T00:60:00Z", "time-range"),
    ("[G24] G24-clk-sec60-variant", "2027-03-01T00:00:60Z", "time-range"),
    ("[G25] G25-clk-sec61-variant", "2026-06-15T12:30:61Z", "time-range"),
    // FRAC-SYNTAX (4)
    ("[G26] G26-comma-1digit", "2026-12-02T15:04:05,1Z", "fraction"),
    ("[G27] G27-comma-2digit", "2026-12-02T15:04:05,12Z", "fraction"),
    ("[G28] G28-comma-4digit", "2026-12-02T15:04:05,1234Z", "fraction"),
    ("[G29] G29-comma-9digit", "2026-12-02T15:04:05,123456789Z", "fraction"),
    // TOZ (3)
    ("[G30] G30-timeonly-z-150406", "15:04:06z", "timezone"),
    ("[G31] G31-timeonly-z-000000", "00:00:00z", "timezone"),
    ("[G32] G32-timeonly-z-235959", "23:59:59z", "timezone"),
    // WS (4)
    ("[G33] G33-ws-nl-wrap-0sp", "\n2026-12-02T15:04:05Z\n", "whitespace"),
    ("[G34] G34-ws-nl-wrap-2sp", "\n  2026-12-02T15:04:05Z\n", "whitespace"),
    ("[G35] G35-ws-nl-wrap-4sp", "\n    2026-12-02T15:04:05Z\n", "whitespace"),
    ("[G36] G36-ws-nl-wrap-8sp", "\n        2026-12-02T15:04:05Z\n", "whitespace"),
    // FRAC-EXT (13)
    ("[G37] G37-frac7-negoffset", "2026-12-02T15:04:05.1234567-05:00", "fraction"),
    ("[G38] G38-frac8-negoffset", "2026-12-02T15:04:05.12345678-05:00", "fraction"),
    ("[G39] G39-frac9-posoffset", "2026-12-02T15:04:05.123456789+02:00", "fraction"),
    ("[G40] G40-frac9-negoffset", "2026-12-02T15:04:05.123456789-05:00", "fraction"),
    ("[G41] G41-frac3-lowerz", "2026-12-02T15:04:05.123z", "timezone"),
    ("[G42] G42-frac8-lowerz", "2026-12-02T15:04:05.12345678z", "timezone"),
    ("[G43] G43-frac1-offset25", "2026-12-02T15:04:05.1+25:00", "timezone"),
    ("[G44] G44-frac4-offset25", "2026-12-02T15:04:05.1234+25:00", "timezone"),
    ("[G45] G45-offset-2630", "2026-12-02T15:04:05+26:30", "timezone"),
    ("[G46] G46-offset-2639", "2026-12-02T15:04:05+26:39", "timezone"),
    ("[G47] G47-frac11-z", "2026-12-02T15:04:05.12345678901Z", "fraction"),
    ("[G48] G48-frac4-offset13", "2026-12-02T15:04:05.1234+13:00", "fraction"),
    ("[G49] G49-frac4-offsetneg12", "2026-12-02T15:04:05.1234-12:00", "fraction"),
    // RP (3)
    ("[G50] G50-ym-year0000-dec", "0000-12", "calendar"),
    ("[G51] G51-ym-month13-y1999", "1999-13", "calendar"),
    ("[G52] G52-ym-month00-y2027", "2027-00", "calendar"),
    // LEX (17)
    ("[G53] G53-lex-nosec-variant", "2027-01-31T23:59Z", "lexical"),
    ("[G54] G54-lex-space-leap", "2024-02-29 15:04:05Z", "lexical"),
    ("[G55] G55-lex-lowert-variant", "2027-06-30t00:00:00Z", "lexical"),
    ("[G56] G56-lex-basic-leap", "20240229T150405Z", "lexical"),
    ("[G57] G57-lex-nocolons-variant", "2027-01-01T150405Z", "lexical"),
    ("[G58] G58-lex-slash-variant", "2027/01/31T15:04:05Z", "lexical"),
    ("[G59] G59-lex-dot-leap", "2024.02.29T15:04:05Z", "lexical"),
    ("[G60] G60-lex-epoch-zeros", "0000000000", "lexical"),
    ("[G61] G61-lex-epoch-nines", "9999999999", "lexical"),
    ("[G62] G62-lex-us-leap", "02/29/2024", "lexical"),
    ("[G63] G63-lex-week-variant", "2027-W01-1", "lexical"),
    ("[G64] G64-lex-ordinal-leap366", "2024-366", "lexical"),
    ("[G65] G65-lex-year2-variant", "27-01-31T15:04:05Z", "lexical"),
    ("[G66] G66-lex-year5-variant", "12026-01-31T15:04:05Z", "lexical"),
    ("[G67] G67-lex-1digit-month-variant", "2027-1-31T15:04:05Z", "lexical"),
    ("[G68] G68-lex-1digit-hour-variant", "2027-12-31T5:04:05Z", "lexical"),
    ("[G69] G69-lex-1digit-minute-variant", "2027-01-31T23:5:59Z", "lexical"),
    // TO-EXT (1)
    ("[G88] G88-timeonly-comma-frac", "15:04:05,123Z", "fraction"),
];

/// `RESULTS2` measured REFUSE rows on `dcterms:created` (`[G70-G79]`, `[G81]`): 11 rows.
const COREPROP_RESULTS2_CREATED_REFUSES: &[(&str, &str, &str)] = &[
    ("[G70] G70-cre-hour25-t0", "2026-12-02T25:00:00Z", "time-range"),
    ("[G71] G71-cre-hour25-variant", "2027-01-15T25:59:59Z", "time-range"),
    ("[G72] G72-cre-hour25-leap", "2024-02-29T25:30:30Z", "time-range"),
    ("[G73] G73-cre-month13-variant", "2027-13-01T00:00:00Z", "calendar"),
    ("[G74] G74-cre-month13-d31-tmax", "2026-13-31T23:59:59Z", "calendar"),
    ("[G75] G75-cre-month13-y1999", "1999-13-15T12:00:00Z", "calendar"),
    ("[G76] G76-cre-nosec-variant", "2027-01-31T23:59Z", "lexical"),
    ("[G77] G77-cre-space-leap", "2024-02-29 15:04:05Z", "lexical"),
    ("[G78] G78-cre-lowerz-variant", "2027-01-31T23:59:59z", "timezone"),
    ("[G79] G79-cre-utc-variant", "2024-02-29T00:00:00UTC", "timezone"),
    ("[G81] G81-cre-leading-space", " 2026-12-02T15:04:05Z", "whitespace"),
];

/// `RESULTS3` measured OPEN rows on `dcterms:modified` (`[H12]`): 1 row.
const COREPROP_RESULTS3_MODIFIED_OPENS: &[(&str, &str)] = &[("[H12] H12-frac9-notz", "2026-12-02T15:04:05.123456789")];

/// `RESULTS3` measured OPEN rows on `dcterms:created` (`[H27-H29]`): 3 rows.
const COREPROP_RESULTS3_CREATED_OPENS: &[(&str, &str)] = &[
    ("[H27] H27-cre-frac6-z", "2026-12-02T15:04:05.123456Z"),
    ("[H28] H28-cre-frac7-z", "2026-12-02T15:04:05.1234567Z"),
    ("[H29] H29-cre-frac8-z", "2026-12-02T15:04:05.12345678Z"),
];

/// `RESULTS3` measured REFUSE rows on `dcterms:modified` (`[H01-H11]`, `[H13-H21]`): 20 rows.
const COREPROP_RESULTS3_MODIFIED_REFUSES: &[(&str, &str, &str)] = &[
    // FRAC-Z (5)
    ("[H01] H01-frac10-z", "2026-12-02T15:04:05.1234567890Z", "fraction"),
    ("[H02] H02-frac11-z", "2026-12-02T15:04:05.12345678901Z", "fraction"),
    ("[H03] H03-frac12-z", "2026-12-02T15:04:05.123456789012Z", "fraction"),
    ("[H04] H04-frac13-z", "2026-12-02T15:04:05.1234567890123Z", "fraction"),
    ("[H05] H05-frac16-z", "2026-12-02T15:04:05.1234567890123456Z", "fraction"),
    // FRAC-POS (3)
    ("[H06] H06-frac10-posoffset", "2026-12-02T15:04:05.1234567890+02:00", "fraction"),
    ("[H07] H07-frac11-posoffset", "2026-12-02T15:04:05.12345678901+02:00", "fraction"),
    ("[H08] H08-frac16-posoffset", "2026-12-02T15:04:05.1234567890123456+02:00", "fraction"),
    // FRAC-NEG (3)
    ("[H09] H09-frac10-negoffset", "2026-12-02T15:04:05.1234567890-05:00", "fraction"),
    ("[H10] H10-frac11-negoffset", "2026-12-02T15:04:05.12345678901-05:00", "fraction"),
    ("[H11] H11-frac16-negoffset", "2026-12-02T15:04:05.1234567890123456-05:00", "fraction"),
    // FRAC-NOTZ (2)
    ("[H13] H13-frac10-notz", "2026-12-02T15:04:05.1234567890", "fraction"),
    ("[H14] H14-frac16-notz", "2026-12-02T15:04:05.1234567890123456", "fraction"),
    // FRAC-LOWZ (4)
    ("[H15] H15-frac1-lowerz", "2026-12-02T15:04:05.1z", "timezone"),
    ("[H16] H16-frac2-lowerz", "2026-12-02T15:04:05.12z", "timezone"),
    ("[H17] H17-frac9-lowerz", "2026-12-02T15:04:05.123456789z", "timezone"),
    ("[H18] H18-frac16-lowerz", "2026-12-02T15:04:05.1234567890123456z", "timezone"),
    // FRAC-TOCOMMA (3)
    ("[H19] H19-timeonly-comma-1digit", "15:04:05,1Z", "fraction"),
    ("[H20] H20-timeonly-comma-2digit", "15:04:05,12Z", "fraction"),
    ("[H21] H21-timeonly-comma-9digit", "15:04:05,123456789Z", "fraction"),
];

/// `RESULTS3` measured REFUSE rows on `dcterms:created` (`[H22-H26]`): 5 rows.
const COREPROP_RESULTS3_CREATED_REFUSES: &[(&str, &str, &str)] = &[
    ("[H22] H22-cre-leading-tab", "\t2026-12-02T15:04:05Z", "whitespace"),
    ("[H23] H23-cre-trailing-space", "2026-12-02T15:04:05Z ", "whitespace"),
    ("[H24] H24-cre-leading-newline", "\n2026-12-02T15:04:05Z", "whitespace"),
    ("[H25] H25-cre-trailing-newline", "2026-12-02T15:04:05Z\n", "whitespace"),
    ("[H26] H26-cre-leading-space-ctrl", " 2026-12-02T15:04:05Z", "whitespace"),
];

/// Every non-numbered tag allowed by the campaign tag legend above.
const DOCUMENTED_CAMPAIGN_TAGS: &[&str] = &[
    "T",
    "A",
    "A §6",
    "A §6 / B34",
    "A §6 / B35",
    "A/B",
    "B",
    "B/A",
    "B/T+",
    "B3",
    "B10-control",
    "B25",
    "B27",
    "B28",
    "B29",
    "B30",
    "B31",
    "B32",
    "B33",
    "B36",
    "T+",
    "N",
    "F: R1",
    "F: R2",
    "F: R3 / A",
    "F: R4",
    "F: R5",
    "M",
    "M/F",
    "M/T+",
    "M/N",
    "Top-up 2026-12-04",
    "CTRL",
];

const COREPROP_RESULTS2_PREC_LABELS: [&str; 5] = [
    "[G82] G82-prec-long300-nochild",
    "[G83] G83-prec-long300-child",
    "[G84] G84-prec-canon-child",
    "[G85] G85-prec-child-only",
    "[G86] G86-prec-longtail",
];

fn extract_campaign_tag(label: &str) -> &str {
    label
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
        .map(|(tag, _)| tag)
        .unwrap_or_else(|| panic!("missing bracketed campaign/fixture ID on {label:?}"))
}

fn is_exact_two_digit_tag(tag: &str, prefix: u8, lo: u8, hi: u8) -> bool {
    let b = tag.as_bytes();
    if b.len() != 3 || b[0] != prefix || !b[1].is_ascii_digit() || !b[2].is_ascii_digit() {
        return false;
    }
    let n = (b[1] - b'0') * 10 + (b[2] - b'0');
    (lo..=hi).contains(&n)
}

fn assert_documented_campaign_tag(label: &str) {
    let tag = extract_campaign_tag(label);
    let is_numbered_g = is_exact_two_digit_tag(tag, b'G', 1, 89) && tag != "G19";
    let is_numbered_h = is_exact_two_digit_tag(tag, b'H', 1, 29);
    assert!(is_numbered_g || is_numbered_h || DOCUMENTED_CAMPAIGN_TAGS.contains(&tag), "undocumented campaign/fixture tag [{tag}] on {label:?}");
}

fn assert_unique_exact_tags<'a>(labels: impl IntoIterator<Item = &'a str>, prefix: u8, lo: u8, hi: u8, exclude: Option<&str>, expected: usize) {
    let mut seen = std::collections::BTreeSet::new();
    for label in labels {
        let tag = extract_campaign_tag(label);
        assert!(is_exact_two_digit_tag(tag, prefix, lo, hi) && exclude != Some(tag), "invalid campaign tag [{tag}] on {label:?}");
        assert!(seen.insert(tag), "duplicate campaign tag [{tag}] on {label:?}");
    }
    assert_eq!(seen.len(), expected);
}

fn assert_coreprop_opens(rows: &[(&str, &str)], build_xml: impl Fn(&str) -> String) {
    for &(label, val) in rows {
        assert_documented_campaign_tag(label);
        let report = validate(&doc_with_core_xml(&build_xml(val)));
        assert_eq!(report.verdict, Verdict::Pass, "OPENS {label} ({val:?}): {report:?}");
        assert!(report.findings.is_empty(), "OPENS {label} ({val:?}): {:?}", report.findings);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "OPENS {label}");
    }
}

fn assert_coreprop_refuses(rows: &[(&str, &str, &str)], carrier_seg: &str, build_xml: impl Fn(&str) -> String) {
    for &(label, val, reason_leaf) in rows {
        assert_documented_campaign_tag(label);
        let report = validate(&doc_with_core_xml(&build_xml(val)));
        assert_eq!(report.verdict, Verdict::Fail, "REFUSES {label} ({val:?}): {report:?}");
        let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!(f.severity, Severity::Error, "REFUSES {label}");
        assert_eq!(f.evidence, Evidence::Observed, "REFUSES {label}");
        let prefix = format!("coreprops/{carrier_seg}/{reason_leaf}:");
        assert!(f.message.starts_with(&prefix), "REFUSES {label}: expected prefix {prefix:?}, got {:?}", f.message);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "REFUSES {label}");
    }
}

fn assert_coreprop_measured_row_counts() {
    // Exact auditable row counts matching RESULTS.md / BRIEF.md §3 (160) + RESULTS2.md (88 G-cells + CTRL) + RESULTS3.md (29 H-cells).
    assert_eq!(COREPROP_TRIAL_OPENS.len(), 16);
    assert_eq!(COREPROP_TRIAL_REFUSES.len(), 45);
    assert_eq!(COREPROP_TRIAL_OPENS.len() + COREPROP_TRIAL_REFUSES.len(), 61);
    assert_eq!(COREPROP_POST_TRIAL_MODIFIED_OPENS.len(), 24);
    assert_eq!(COREPROP_POST_TRIAL_MODIFIED_REFUSES.len(), 57);
    assert_eq!(COREPROP_CREATED_OPENS.len(), 6);
    assert_eq!(COREPROP_CREATED_REFUSES.len(), 9);
    let package_level_rows = 3; // [B37], [B38], [B39]
    let round1_total = COREPROP_TRIAL_OPENS.len()
        + COREPROP_TRIAL_REFUSES.len()
        + COREPROP_POST_TRIAL_MODIFIED_OPENS.len()
        + COREPROP_POST_TRIAL_MODIFIED_REFUSES.len()
        + COREPROP_CREATED_OPENS.len()
        + COREPROP_CREATED_REFUSES.len()
        + package_level_rows;
    assert_eq!(round1_total, 160);

    assert_eq!(COREPROP_RESULTS2_MODIFIED_OPENS.len(), 2);
    assert_eq!(COREPROP_RESULTS2_CREATED_OPENS.len(), 1);
    assert_eq!(COREPROP_RESULTS2_MODIFIED_REFUSES.len(), 69);
    assert_eq!(COREPROP_RESULTS2_CREATED_REFUSES.len(), 11);
    let prec_rows = COREPROP_RESULTS2_PREC_LABELS.len(); // [G82], [G83], [G84], [G85], [G86]
    let round2_cells = COREPROP_RESULTS2_MODIFIED_OPENS.len()
        + COREPROP_RESULTS2_CREATED_OPENS.len()
        + COREPROP_RESULTS2_MODIFIED_REFUSES.len()
        + COREPROP_RESULTS2_CREATED_REFUSES.len()
        + prec_rows;
    assert_eq!(round2_cells, 88);
    assert_unique_exact_tags(
        COREPROP_RESULTS2_MODIFIED_OPENS
            .iter()
            .chain(COREPROP_RESULTS2_CREATED_OPENS)
            .map(|&(label, _)| label)
            .chain(COREPROP_RESULTS2_MODIFIED_REFUSES.iter().chain(COREPROP_RESULTS2_CREATED_REFUSES).map(|&(label, _, _)| label))
            .chain(COREPROP_RESULTS2_PREC_LABELS),
        b'G',
        1,
        89,
        Some("G19"),
        88,
    );

    assert_eq!(COREPROP_RESULTS3_MODIFIED_OPENS.len(), 1);
    assert_eq!(COREPROP_RESULTS3_CREATED_OPENS.len(), 3);
    assert_eq!(COREPROP_RESULTS3_MODIFIED_REFUSES.len(), 20);
    assert_eq!(COREPROP_RESULTS3_CREATED_REFUSES.len(), 5);
    let round3_cells = COREPROP_RESULTS3_MODIFIED_OPENS.len()
        + COREPROP_RESULTS3_CREATED_OPENS.len()
        + COREPROP_RESULTS3_MODIFIED_REFUSES.len()
        + COREPROP_RESULTS3_CREATED_REFUSES.len();
    assert_eq!(round3_cells, 29);
    assert_unique_exact_tags(
        COREPROP_RESULTS3_MODIFIED_OPENS
            .iter()
            .chain(COREPROP_RESULTS3_CREATED_OPENS)
            .map(|&(label, _)| label)
            .chain(COREPROP_RESULTS3_MODIFIED_REFUSES.iter().chain(COREPROP_RESULTS3_CREATED_REFUSES).map(|&(label, _, _)| label)),
        b'H',
        1,
        29,
        None,
        29,
    );
    assert_eq!(round1_total + round2_cells + round3_cells, 277);
}

fn assert_coreprop_prec_and_package_rows() {
    // RESULTS2 PREC structural shapes [G82]–[G86] on dcterms:modified.
    let digits_300 = "1".repeat(300);
    let prec_cases: &[(&str, String, &str)] = &[
        (COREPROP_RESULTS2_PREC_LABELS[0], digits_300.clone(), "overlong"),
        (COREPROP_RESULTS2_PREC_LABELS[1], format!("{digits_300}<probe:child/>"), "nested-child"),
        (COREPROP_RESULTS2_PREC_LABELS[2], "2026-12-02T15:04:05Z<probe:child/>".to_string(), "nested-child"),
        (COREPROP_RESULTS2_PREC_LABELS[3], "<probe:child/>".to_string(), "nested-child"),
        (COREPROP_RESULTS2_PREC_LABELS[4], format!("2026-12-02T15:04:05Z{}", "1".repeat(260)), "overlong"),
    ];
    assert_eq!(prec_cases.len(), 5);
    for (label, inner, reason_leaf) in prec_cases {
        assert_documented_campaign_tag(label);
        let report = validate(&doc_with_core_xml(&core_xml_with_modified_probe(inner)));
        assert_eq!(report.verdict, Verdict::Fail, "PREC {label}: {report:?}");
        let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "PREC {label}");
        let prefix = format!("coreprops/dcterms-modified/{reason_leaf}:");
        assert!(f.message.starts_with(&prefix), "PREC {label}: expected {prefix:?}, got {:?}", f.message);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "PREC {label}");
    }

    // §3.4 [B37] Duplicate dcterms:modified: canonical first sibling does not clear refused second sibling.
    let dup_modified = concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
        r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified>"#,
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF">garbage</dcterms:modified>"#,
        r#"</cp:coreProperties>"#,
    );
    let b37 = validate(&doc_with_core_xml(dup_modified));
    assert_eq!(b37.verdict, Verdict::Fail, "[B37]: {b37:?}");
    let f = assert_finding(&b37, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
    assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed));
    assert!(b37.checks_run.contains(&"COREPROP-TIMESTAMP"));

    // §3.4 [B38] Unlinked core-properties lookalike alongside real linked canonical core.xml is ignored.
    let mut b38_doc = doc_with_core_xml(&core_xml_with_modified("2026-12-02T15:04:05Z"));
    b38_doc.add_with_override("docProps/unlinked-core.xml", CT_CORE_PROPS, core_xml_with_modified("garbage"));
    let b38 = validate(&b38_doc);
    assert_eq!(b38.verdict, Verdict::Pass, "[B38]: {b38:?}");
    assert!(b38.findings.is_empty(), "[B38]: {:?}", b38.findings);
    assert!(b38.checks_run.contains(&"COREPROP-TIMESTAMP"), "[B38]");

    // §3.4 [B39] Unlinked core-properties lookalike as only candidate (no package relationship) is ignored.
    let mut b39_doc = Doc::minimal();
    b39_doc.add_with_override("docProps/unlinked-core.xml", CT_CORE_PROPS, core_xml_with_modified("garbage"));
    let b39 = validate(&b39_doc);
    assert_eq!(b39.verdict, Verdict::Pass, "[B39]: {b39:?}");
    assert!(b39.findings.is_empty(), "[B39]: {:?}", b39.findings);
    assert!(!b39.checks_run.contains(&"COREPROP-TIMESTAMP"), "[B39] must not claim check ran");
}

#[test]
fn coreprop_timestamp_exact_measured_table_end_to_end() {
    assert_coreprop_measured_row_counts();

    // §3.1 + §3.2 dcterms:modified trial [T] (61 rows) and post-trial campaigns (81 rows).
    assert_coreprop_opens(COREPROP_TRIAL_OPENS, core_xml_with_modified);
    assert_coreprop_refuses(COREPROP_TRIAL_REFUSES, "dcterms-modified", core_xml_with_modified);
    assert_coreprop_opens(COREPROP_POST_TRIAL_MODIFIED_OPENS, core_xml_with_modified);
    assert_coreprop_refuses(COREPROP_POST_TRIAL_MODIFIED_REFUSES, "dcterms-modified", core_xml_with_modified);

    // §3.3 dcterms:created measured rows (15 distinct rows).
    assert_coreprop_opens(COREPROP_CREATED_OPENS, core_xml_with_created);
    assert_coreprop_refuses(COREPROP_CREATED_REFUSES, "dcterms-created", core_xml_with_created);

    // RESULTS2 control [CTRL] + all 88 G01–G89 cells (no G19 in campaign).
    assert_coreprop_opens(&[("[CTRL] control-canon", "2026-12-02T15:04:05Z")], core_xml_with_modified);
    assert_coreprop_opens(COREPROP_RESULTS2_MODIFIED_OPENS, core_xml_with_modified);
    assert_coreprop_opens(COREPROP_RESULTS2_CREATED_OPENS, core_xml_with_created);
    assert_coreprop_refuses(COREPROP_RESULTS2_MODIFIED_REFUSES, "dcterms-modified", core_xml_with_modified);
    assert_coreprop_refuses(COREPROP_RESULTS2_CREATED_REFUSES, "dcterms-created", core_xml_with_created);

    // RESULTS3 all 29 H01–H29 cells.
    assert_coreprop_opens(COREPROP_RESULTS3_MODIFIED_OPENS, core_xml_with_modified);
    assert_coreprop_opens(COREPROP_RESULTS3_CREATED_OPENS, core_xml_with_created);
    assert_coreprop_refuses(COREPROP_RESULTS3_MODIFIED_REFUSES, "dcterms-modified", core_xml_with_modified);
    assert_coreprop_refuses(COREPROP_RESULTS3_CREATED_REFUSES, "dcterms-created", core_xml_with_created);

    assert_coreprop_prec_and_package_rows();
}

#[test]
fn coreprop_timestamp_abstains_outside_measured_table() {
    let unmeasured_modified = [
        // Unmeasured calendar / clock extrapolations & unprobed-suffix combinations (§4)
        "2026-06-31T15:04:05Z",
        "2026-14-02T15:04:05Z",
        "2026-12-33T15:04:05Z",
        "2026-12-02T27:04:05Z",
        "2026-12-02T15:61:05Z",
        "2026-12-02T15:04:62Z",
        "2026-12-02T25:04:05+02:00",
        // Unmeasured malformed fraction shapes (§4)
        "2026-12-02T15:04:05.",
        "2026-12-02T15:04:05.abcZ",
        // Unmeasured offset spellings (§4)
        "2026-12-02T15:04:05+0500",
        "2026-12-02T15:04:05-0500",
        "2026-12-02T15:04:05+",
        "2026-12-02T15:04:05+5:00",
        "2026-12-02T15:04:05-2:00",
        "2026-12-02T15:04:05+02:",
        "2026-12-02T15:04:05+02:0",
        "2026-12-02T15:04:05\u{2212}05:00",
        "2026-12-02T15:04:05+27:00",
        "2026-12-02T15:04:05-26:00",
        // Unmeasured reduced-precision suffixes (§4)
        "2026+02:00",
        "2026z",
        "2026-12z",
        "2026-12+0200",
        "2026-12-02-05:00",
        // Unmeasured time-only forms (§4)
        "15:04:05",
        "25:04:05Z",
        // Unmeasured whitespace shapes (§4)
        "\r\n2026-12-02T15:04:05Z",
        "2026-12-02T15:04:05Z\n",
        "2026-12-02T15:04:05Z\r",
        "\u{00A0}2026-12-02T15:04:05Z",
        " 2026-12-02T15:04:05+02:00",
        " 2026-12-02T25:04:05Z",
        " 2026-12-02",
        // Arbitrary unmeasured non-date text (no catch-all lexical fallback)
        "not-a-timestamp",
        "N/A",
    ];
    for val in unmeasured_modified {
        let report = validate(&doc_with_core_xml(&core_xml_with_modified(val)));
        assert_eq!(report.verdict, Verdict::Pass, "unmeasured modified {val:?}: {report:?}");
        assert!(!has(&report, "COREPROP-TIMESTAMP"), "unmeasured modified {val:?}: {:?}", report.findings);
    }

    // dcterms:created must abstain outside its measured rows even on values refused for dcterms:modified.
    let unmeasured_created = [
        "2026-12-02T24:00:00Z",
        "2026-12-02T15:04:60Z",
        "2026-12-02T15:04:05+25:00",
        "2026-12-02T15:04:05+14:00",
        "2026-12-02T15:04:05GMT",
        "2026-12-02T15:04:05,123Z",
        "\r\n2026-12-02T15:04:05Z",
        "\u{00A0}2026-12-02T15:04:05Z",
        "2026-12-02Z",
        "2025-02-29",
        "2026-12-02T15:04:05.1234Z",
        "2026-12-02T15:04:05.1234567890Z",
        "2026-12-02T15:04:05.1234+02:00",
        "   ",
        "2026-12-02T15:04:05Z\t",
        "2026-12-02\t15:04:05Z",
        "\n  2026-12-02T15:04:05Z\n",
    ];
    for val in unmeasured_created {
        let report = validate(&doc_with_core_xml(&core_xml_with_created(val)));
        assert_eq!(report.verdict, Verdict::Pass, "unmeasured created {val:?}: {report:?}");
        assert!(!has(&report, "COREPROP-TIMESTAMP"), "unmeasured created {val:?}: {:?}", report.findings);
    }
}

#[test]
fn coreprop_timestamp_truncated_and_structural_shapes_match_measured_boundaries() {
    // On dcterms:modified, >256-byte values are measured refusals ([G82], [G86]).
    for oversized in [" ".repeat(300), "1".repeat(300), format!("2026-12-02T15:04:05Z{}", "x".repeat(300))] {
        let report = validate(&doc_with_core_xml(&core_xml_with_modified(&oversized)));
        assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
        let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed));
        assert!(f.message.starts_with("coreprops/dcterms-modified/overlong:"), "{:?}", f.message);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{report:?}");
    }

    // On dcterms:created, >256-byte values and nested children are unmeasured -> Incomplete (never silent Pass).
    for (label, inner, expected_note) in [
        ("created oversized", "1".repeat(300), "capture budget"),
        ("created oversized + child", format!("{}<probe:child/>", "1".repeat(300)), "capture budget"),
        ("created nested child", "2026-12-02T15:04:05Z<probe:child/>".to_string(), "nested child"),
    ] {
        let report = validate(&doc_with_core_xml(&core_xml_with_created_probe(&inner)));
        assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {report:?}");
        assert!(!has(&report, "COREPROP-TIMESTAMP"), "{label}: {:?}", report.findings);
        assert!(!report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {report:?}");
        assert!(
            report.coverage_notes.iter().any(|n| n.contains("COREPROP-TIMESTAMP") && n.contains(expected_note)),
            "{label}: {:?}",
            report.coverage_notes
        );
    }
}

#[test]
fn coreprop_timestamp_carriers_xml_features_and_self_closing_empty() {
    // Out-of-scope carriers: cp:lastPrinted, untyped dcterms:modified, non-W3CDTF xsi:type, dc:description, and w:date.
    let core_out_of_scope = concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
        r#"xmlns:dc="http://purl.org/dc/elements/1.1/" "#,
        r#"xmlns:dcterms="http://purl.org/dc/terms/" "#,
        r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
        r#"<dc:description>garbage</dc:description>"#,
        r#"<cp:lastPrinted>2026-12-02T25:04:05Z</cp:lastPrinted>"#,
        r#"<dcterms:modified>2026-12-02T25:04:05Z</dcterms:modified>"#,
        r#"<dcterms:modified xsi:type="dc:other">2026-12-02T25:04:05Z</dcterms:modified>"#,
        r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:created>"#,
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified>"#,
        r#"</cp:coreProperties>"#,
    );
    let mut doc = doc_with_core_xml(core_out_of_scope);
    doc.set_document(r#"<w:p><w:ins w:id="1" w:author="A" w:date="2026-12-02T25:04:05Z"><w:r><w:t>x</w:t></w:r></w:ins></w:p>"#);
    let report = validate(&doc);
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert!(!has(&report, "COREPROP-TIMESTAMP"), "{:?}", report.findings);

    // Self-closing empty dcterms:modified refuses as empty.
    let self_closing = concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
        r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF"/>"#,
        r#"</cp:coreProperties>"#,
    );
    let report = validate(&doc_with_core_xml(self_closing));
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
    assert!(f.message.starts_with("coreprops/dcterms-modified/empty:"), "{:?}", f.message);

    // Prefix-agnostic recognition (custom prefixes + default dcterms namespace on child).
    let custom_prefixes = concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<p:coreProperties xmlns:p="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
        r#"xmlns:x="http://www.w3.org/2001/XMLSchema-instance">"#,
        r#"<modified xmlns="http://purl.org/dc/terms/" x:type="W3CDTF">2026-12-02T25:04:05Z</modified>"#,
        r#"</p:coreProperties>"#,
    );
    let report = validate(&doc_with_core_xml(custom_prefixes));
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
    assert!(f.message.starts_with("coreprops/dcterms-modified/time-range:"), "{:?}", f.message);

    // Character references and CDATA inside dcterms:modified are decoded without trimming.
    let char_ref_ok = core_xml_with_modified("&#x32;026-12-02T15:04:05Z");
    assert_eq!(validate(&doc_with_core_xml(&char_ref_ok)).verdict, Verdict::Pass);
    let cdata_bad = core_xml_with_modified("<![CDATA[2026-12-02T25:04:05Z]]>");
    let report = validate(&doc_with_core_xml(&cdata_bad));
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
}

#[test]
fn coreprop_timestamp_xsi_type_trims_xml_space_only() {
    let make_core = |xsi_type: &str, value: &str| {
        format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
                r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
                r#"<dcterms:modified xsi:type="{}">{}</dcterms:modified>"#,
                r#"</cp:coreProperties>"#,
            ),
            xsi_type, value
        )
    };

    // Non-XML Unicode whitespace (e.g. NBSP U+00A0 or EM SPACE U+2003 via character reference) must
    // NOT be trimmed from `xsi:type`: the element is out of scope, never a W3CDTF timestamp carrier.
    for xsi_type in ["&#xA0;dcterms:W3CDTF", "dcterms:W3CDTF&#xA0;", "&#x2003;dcterms:W3CDTF"] {
        let report = validate(&doc_with_core_xml(&make_core(xsi_type, "garbage")));
        assert_eq!(report.verdict, Verdict::Pass, "non-XML whitespace in xsi:type={xsi_type:?}: {report:?}");
        assert!(!has(&report, "COREPROP-TIMESTAMP"), "xsi:type={xsi_type:?}: {:?}", report.findings);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "xsi:type={xsi_type:?}: {report:?}");
    }

    // Ordinary XML 1.0 whitespace (SP, TAB, CR, LF) padding around `xsi:type` still trims and grades.
    for xsi_type in [" dcterms:W3CDTF ", "\t\r\ndcterms:W3CDTF\t ", "&#x9;&#xA;dcterms:W3CDTF&#xD; "] {
        let report = validate(&doc_with_core_xml(&make_core(xsi_type, "garbage")));
        assert_eq!(report.verdict, Verdict::Fail, "XML-space padding in xsi:type={xsi_type:?}: {report:?}");
        let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed));
        assert!(f.message.starts_with("coreprops/dcterms-modified/lexical:"), "{:?}", f.message);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{report:?}");
    }
}

#[test]
fn coreprop_timestamp_no_timezone_fraction_cliff_is_ten_digits() {
    // RESULTS3 [H12]: 9-digit fraction with no timezone OPENS (separate cliff from Z >= 9).
    let open_notz_9 = validate(&doc_with_core_xml(&core_xml_with_modified("2026-12-02T15:04:05.123456789")));
    assert_eq!(open_notz_9.verdict, Verdict::Pass, "[H12]: {open_notz_9:?}");
    assert!(open_notz_9.findings.is_empty(), "[H12]: {:?}", open_notz_9.findings);
    assert!(open_notz_9.checks_run.contains(&"COREPROP-TIMESTAMP"), "[H12]");

    // RESULTS3 [H13], [H14]: 10-digit and 16-digit fractions with no timezone REFUSE.
    for (id, val) in [("[H13]", "2026-12-02T15:04:05.1234567890"), ("[H14]", "2026-12-02T15:04:05.1234567890123456")] {
        let report = validate(&doc_with_core_xml(&core_xml_with_modified(val)));
        assert_eq!(report.verdict, Verdict::Fail, "{id}: {report:?}");
        let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "{id}");
        assert!(f.message.starts_with("coreprops/dcterms-modified/fraction:"), "{id}: {:?}", f.message);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{id}");
    }
}

#[test]
fn coreprop_timestamp_non_ascii_abstains_without_panicking() {
    let inputs = [
        "2026-12-0\u{00E9}Z",
        "202\u{00E9}-13-02T15:04:05Z",
        "2026-12-02T15:04:0\u{00E9}Z",
        "\u{2603}\u{2603}\u{2603}\u{2603}\u{2603}\u{2603}ab",
        "2026-12-02T15:04:05\u{2212}05:00",
    ];
    for val in inputs {
        for xml in [core_xml_with_modified(val), core_xml_with_created(val)] {
            let report = validate(&doc_with_core_xml(&xml));
            assert_eq!(report.verdict, Verdict::Pass, "non-ASCII {val:?}: {report:?}");
            assert!(!has(&report, "COREPROP-TIMESTAMP"), "non-ASCII {val:?}: {:?}", report.findings);
            assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "non-ASCII {val:?}");
        }
    }

    // Structural overlong (>256-byte) check runs before lexical non-ASCII abstention on dcterms:modified.
    let overlong_unicode = "\u{00E9}".repeat(130); // 260 UTF-8 bytes
    let mod_report = validate(&doc_with_core_xml(&core_xml_with_modified(&overlong_unicode)));
    assert_eq!(mod_report.verdict, Verdict::Fail, "overlong non-ASCII modified: {mod_report:?}");
    let f = assert_finding(&mod_report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
    assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed));
    assert!(f.message.starts_with("coreprops/dcterms-modified/overlong:"), "{:?}", f.message);

    // On dcterms:created, >256-byte non-ASCII abstains as Incomplete without panicking.
    let cre_report = validate(&doc_with_core_xml(&core_xml_with_created(&overlong_unicode)));
    assert_eq!(cre_report.verdict, Verdict::Incomplete, "overlong non-ASCII created: {cre_report:?}");
    assert!(!cre_report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{cre_report:?}");
}

#[test]
fn coreprop_timestamp_out_of_window_dot_fraction_offsets_refuse() {
    // Clean-carrier control from RESULTS4/RESULTS5 opens cleanly.
    let control = validate(&doc_with_core_xml(&core_xml_with_modified("2026-12-02T15:04:05.1+05:00")));
    assert_eq!(control.verdict, Verdict::Pass, "clean control: {control:?}");
    assert!(control.findings.is_empty(), "clean control: {:?}", control.findings);
    assert!(control.checks_run.contains(&"COREPROP-TIMESTAMP"));

    // RESULTS5 (13 contested cells, incl. total-840 pins +13:60 and +14:00),
    // RESULTS4 outer cells (incl. +25:00 lengths 1,2,3,4,5,7,8 and ±99:99),
    // and previously abstained out-of-window dot-fraction offsets all refuse as timezone.
    for val in [
        "2026-12-02T15:04:05.1+12:61",
        "2026-12-02T15:04:05.1+13:01",
        "2026-12-02T15:04:05.1+13:60",
        "2026-12-02T15:04:05.1+13:61",
        "2026-12-02T15:04:05.1+14:00",
        "2026-12-02T15:04:05.1234+14:00",
        "2026-12-02T15:04:05.1+14:01",
        "2026-12-02T15:04:05.1+15:00",
        "2026-12-02T15:04:05.1-12:01",
        "2026-12-02T15:04:05.1-12:61",
        "2026-12-02T15:04:05.1-13:00",
        "2026-12-02T15:04:05.1-13:61",
        "2026-12-02T15:04:05.1-14:00",
        "2026-12-02T15:04:05.1234-14:00",
        "2026-12-02T15:04:05.1-14:01",
        "2026-12-02T15:04:05.1-15:00",
        "2026-12-02T15:04:05.1+24:59",
        "2026-12-02T15:04:05.1-24:59",
        "2026-12-02T15:04:05.1+24:60",
        "2026-12-02T15:04:05.1-24:60",
        "2026-12-02T15:04:05.1+25:00",
        "2026-12-02T15:04:05.12+25:00",
        "2026-12-02T15:04:05.123+25:00",
        "2026-12-02T15:04:05.1234+25:00",
        "2026-12-02T15:04:05.12345+25:00",
        "2026-12-02T15:04:05.1234567+25:00",
        "2026-12-02T15:04:05.12345678+25:00",
        "2026-12-02T15:04:05.1+25:01",
        "2026-12-02T15:04:05.1+25:61",
        "2026-12-02T15:04:05.1+26:39",
        "2026-12-02T15:04:05.1+26:40",
        "2026-12-02T15:04:05.1+99:99",
        "2026-12-02T15:04:05.1-25:00",
        "2026-12-02T15:04:05.1-25:01",
        "2026-12-02T15:04:05.1-26:39",
        "2026-12-02T15:04:05.1-99:99",
    ] {
        let report = validate(&doc_with_core_xml(&core_xml_with_modified(val)));
        assert_eq!(report.verdict, Verdict::Fail, "{val}: {report:?}");
        let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "{val}");
        assert!(f.message.starts_with("coreprops/dcterms-modified/timezone:"), "{val}: {:?}", f.message);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{val}");
    }
}

#[test]
fn coreprop_timestamp_results6_dot_fraction_window_edges() {
    // RESULTS6 (two fresh Word sessions, zero flips): 1-digit dot-fraction window-edge opens
    // at -720 (.1-12:00) and +780 (.1+13:00, minute-overflow .1+12:60).
    for (id, val) in [
        ("[RESULTS6 H01]", "2016-01-01T00:00:00.1-12:00"),
        ("[RESULTS6 H06]", "2016-01-01T00:00:00.1+13:00"),
        ("[RESULTS6 H07]", "2016-01-01T00:00:00.1+12:60"),
    ] {
        let report = validate(&doc_with_core_xml(&core_xml_with_modified(val)));
        assert_eq!(report.verdict, Verdict::Pass, "{id} ({val}): {report:?}");
        assert!(report.findings.is_empty(), "{id} ({val}): {:?}", report.findings);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{id}");
    }

    // RESULTS6: 1-digit dot-fraction refusals just past both edges and at measured inner-negative totals
    // (-12:01 / -11:61 at -721, -12:59 at -779, -12:60 at -780, +12:61 at +781).
    for (id, val) in [
        ("[RESULTS6 H02]", "2016-01-01T00:00:00.1-12:01"),
        ("[RESULTS6 H03]", "2016-01-01T00:00:00.1-11:61"),
        ("[RESULTS6 H04]", "2016-01-01T00:00:00.1-12:59"),
        ("[RESULTS6 H05]", "2016-01-01T00:00:00.1-12:60"),
        ("[RESULTS6 H08]", "2016-01-01T00:00:00.1+12:61"),
    ] {
        let report = validate(&doc_with_core_xml(&core_xml_with_modified(val)));
        assert_eq!(report.verdict, Verdict::Fail, "{id} ({val}): {report:?}");
        let f = assert_finding(&report, "COREPROP-TIMESTAMP", Some("docProps/core.xml"));
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::Observed), "{id}");
        assert!(f.message.starts_with("coreprops/dcterms-modified/timezone:"), "{id} ({val}): {:?}", f.message);
        assert!(report.checks_run.contains(&"COREPROP-TIMESTAMP"), "{id}");
    }
}
