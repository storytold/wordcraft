//! Regression tests for #8181: roles conferred and checks suppressed without established identity.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::{CT_CHART, CT_HEADER, CT_SETTINGS, CT_STYLES, Doc, NS, rels_xml};
use wordcraft_validate::{Evidence, Severity, Verdict, validate_bytes};

const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const MC_NS: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";

#[test]
fn case1_orphan_role_typed_parts_do_not_receive_observed_doctype_grade() {
    let entity_dtd = |root: &str| format!(r#"<!DOCTYPE {root} [<!ENTITY g "hi">]>"#);
    let cases = [
        ("word/styles.xml", CT_STYLES, "styles", format!(r#"<?xml version="1.0"?>{}<w:styles xmlns:w="{W_NS}"/>"#, entity_dtd("w:styles"))),
        ("word/settings.xml", CT_SETTINGS, "settings", format!(r#"<?xml version="1.0"?>{}<w:settings xmlns:w="{W_NS}"/>"#, entity_dtd("w:settings"))),
        ("word/header1.xml", CT_HEADER, "header", format!(r#"<?xml version="1.0"?>{}<w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#, entity_dtd("w:hdr"))),
        (
            "word/charts/chart1.xml",
            CT_CHART,
            "chart",
            format!(
                r#"<?xml version="1.0"?>{}<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"/>"#,
                entity_dtd("c:chartSpace")
            ),
        ),
    ];

    for (part, ct, rel_kind, xml) in cases {
        // Unreferenced orphan typed with a role content type must NOT receive Error/Observed.
        let mut orphan = Doc::minimal();
        orphan.add_with_override(part, ct, xml.clone());
        let report = validate_bytes(&orphan.build());
        assert_eq!(report.verdict, Verdict::Pass, "{part}: orphan should not Fail: {report:?}");
        let finding = report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part))
            .unwrap_or_else(|| panic!("{part}: expected XML-DOCTYPE finding: {report:?}"));
        assert_eq!(
            (finding.severity, finding.evidence),
            (Severity::Warning, Evidence::ByConstruction),
            "{part}: orphan must not carry Observed evidence: {report:?}"
        );

        // Positive control: the same part reached from the main document's relationships DOES get Error/Observed.
        let mut reached = Doc::minimal();
        reached.add_with_override(part, ct, xml);
        let rel_target = part.strip_prefix("word/").unwrap();
        reached.set_doc_rels(&format!(r#"<Relationship Id="r1" Type="{R_NS}/{rel_kind}" Target="{rel_target}"/>"#));
        let reached_report = validate_bytes(&reached.build());
        assert_eq!(reached_report.verdict, Verdict::Fail, "{part}: reached part should Fail: {reached_report:?}");
        let reached_finding = reached_report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part))
            .unwrap_or_else(|| panic!("{part}: expected reached XML-DOCTYPE finding: {reached_report:?}"));
        assert_eq!(
            (reached_finding.severity, reached_finding.evidence),
            (Severity::Error, Evidence::Observed),
            "{part}: reached part should carry Error/Observed: {reached_report:?}"
        );
    }
}

#[test]
fn case2_orphan_rels_cannot_select_custom_xml_item() {
    let item_xml = r#"<?xml version="1.0"?><!DOCTYPE item [<!ENTITY g "hi">]><item/>"#;
    let custom_rel = format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#);

    // Baseline: customXml/item1.xml with no relationship -> Pass / Warning / ByConstruction.
    let mut base = Doc::minimal();
    base.add_with_override("customXml/item1.xml", "application/xml", item_xml);
    let base_report = validate_bytes(&base.build());
    assert_eq!(base_report.verdict, Verdict::Pass, "{base_report:?}");
    let base_f = base_report.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((base_f.severity, base_f.evidence), (Severity::Warning, Evidence::ByConstruction));

    // Orphan .rels whose owner (word/unreached.xml) does not exist must NOT select customXml/item1.xml.
    let mut orphan_rels = Doc::minimal();
    orphan_rels.add_with_override("customXml/item1.xml", "application/xml", item_xml);
    orphan_rels.set("word/_rels/unreached.xml.rels", rels_xml(&custom_rel));
    let orphan_report = validate_bytes(&orphan_rels.build());
    assert_eq!(orphan_report.verdict, Verdict::Pass, "orphan .rels must not promote customXml to Fail: {orphan_report:?}");
    let orphan_f = orphan_report.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!(
        (orphan_f.severity, orphan_f.evidence),
        (Severity::Warning, Evidence::ByConstruction),
        "orphan .rels must not confer Observed grade: {orphan_report:?}"
    );

    // Positive control: real main-owner relationship selects customXml/item1.xml -> Fail / Error / Observed.
    let mut reached = Doc::minimal();
    reached.add_with_override("customXml/item1.xml", "application/xml", item_xml);
    reached.set_doc_rels(&custom_rel);
    let reached_report = validate_bytes(&reached.build());
    assert_eq!(reached_report.verdict, Verdict::Fail, "{reached_report:?}");
    let reached_f = reached_report.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((reached_f.severity, reached_f.evidence), (Severity::Error, Evidence::Observed));
}

#[test]
fn case3_foreign_entity_alternate_content_does_not_suppress_cell_or_hyperlink_checks() {
    let dtd = format!(r#"<!DOCTYPE w:document [<!ENTITY other "urn:other"><!ENTITY mcns "{MC_NS}">]>"#);
    let build = |body: &str| {
        let mut doc = Doc::minimal();
        doc.set("word/document.xml", format!(r#"<?xml version="1.0"?>{dtd}<w:document {NS}><w:body>{body}</w:body></w:document>"#));
        validate_bytes(&doc.build())
    };
    let has_rule = |r: &wordcraft_validate::Report, rule: &str| r.findings.iter().any(|f| f.rule == rule);
    let has_mc_note = |r: &wordcraft_validate::Report| r.coverage_notes.iter().any(|n| n.contains("contains mc:AlternateContent"));

    // Literal foreign wrapper lets STRUCT-TC-NO-P run and emits no MC note.
    let lit_cell = build(r#"<w:tbl><w:tr><w:tc><x:AlternateContent xmlns:x="urn:other"><w:p/></x:AlternateContent></w:tc></w:tr></w:tbl>"#);
    assert!(has_rule(&lit_cell, "STRUCT-TC-NO-P"), "{lit_cell:?}");
    assert!(!has_mc_note(&lit_cell), "{lit_cell:?}");

    // Entity-spelled foreign wrapper (expanding to urn:other) must NOT be promoted to MC:
    // no MC note, and STRUCT-TC-NO-P must NOT be silently suppressed.
    let ent_cell = build(r#"<w:tbl><w:tr><w:tc><x:AlternateContent xmlns:x="&other;"><w:p/></x:AlternateContent></w:tc></w:tr></w:tbl>"#);
    assert!(!has_mc_note(&ent_cell), "foreign entity wrapper must not claim mc:AlternateContent: {ent_cell:?}");
    assert!(has_rule(&ent_cell, "STRUCT-TC-NO-P"), "foreign entity wrapper must not suppress STRUCT-TC-NO-P: {ent_cell:?}");

    // Same for a dangling hyperlink wrapped by a foreign AlternateContent.
    let ent_link = build(r#"<x:AlternateContent xmlns:x="&other;"><w:p><w:hyperlink r:id="rAbsent"/></w:p></x:AlternateContent>"#);
    assert!(!has_mc_note(&ent_link), "foreign entity wrapper must not claim mc:AlternateContent: {ent_link:?}");
    assert!(has_rule(&ent_link, "REL-REF-MISSING"), "foreign entity wrapper must not suppress REL-REF-MISSING: {ent_link:?}");

    // Positive control: genuine MC wrapper (entity-spelled) still suppresses both and emits MC note.
    let mc_cell = build(
        r#"<w:tbl><w:tr><w:tc><x:AlternateContent xmlns:x="&mcns;"><x:Choice Requires="w"><w:p/></x:Choice></x:AlternateContent></w:tc></w:tr></w:tbl>"#,
    );
    assert!(has_mc_note(&mc_cell), "{mc_cell:?}");
    assert!(!has_rule(&mc_cell, "STRUCT-TC-NO-P"), "{mc_cell:?}");

    let mc_link =
        build(r#"<x:AlternateContent xmlns:x="&mcns;"><x:Fallback><w:p><w:hyperlink r:id="rAbsent"/></w:p></x:Fallback></x:AlternateContent>"#);
    assert!(has_mc_note(&mc_link), "{mc_link:?}");
    assert!(!has_rule(&mc_link, "REL-REF-MISSING"), "{mc_link:?}");
}
