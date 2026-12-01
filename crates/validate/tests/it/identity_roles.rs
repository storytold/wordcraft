//! Regression tests for #8181: roles conferred and checks suppressed without established identity.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::{
    CT_CHART, CT_COMMENTS, CT_COMMENTS_EXT, CT_COMMENTS_IDS, CT_ENDNOTES, CT_FONT_TABLE, CT_FOOTER, CT_FOOTNOTES, CT_GLOSSARY, CT_HEADER, CT_MAIN,
    CT_NUMBERING, CT_PEOPLE, CT_SETTINGS, CT_STYLES, Doc, NS, content_types_xml, document_xml, rels_xml,
};
use crate::raw_zip;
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

#[test]
fn adjacent_other_measured_part_types_stay_by_construction_when_unreferenced_and_observed_when_reached() {
    let dtd = |root: &str| format!(r#"<?xml version="1.0"?><!DOCTYPE {root} [<!ENTITY g "hi">]>"#);
    let doc_rel_cases = [
        ("word/footer1.xml", CT_FOOTER, "footer", format!(r#"{}<w:ftr xmlns:w="{W_NS}"><w:p/></w:ftr>"#, dtd("w:ftr"))),
        ("word/footnotes.xml", CT_FOOTNOTES, "footnotes", format!(r#"{}<w:footnotes xmlns:w="{W_NS}"/>"#, dtd("w:footnotes"))),
        ("word/endnotes.xml", CT_ENDNOTES, "endnotes", format!(r#"{}<w:endnotes xmlns:w="{W_NS}"/>"#, dtd("w:endnotes"))),
        ("word/comments.xml", CT_COMMENTS, "comments", format!(r#"{}<w:comments xmlns:w="{W_NS}"/>"#, dtd("w:comments"))),
        (
            "word/glossary/document.xml",
            CT_GLOSSARY,
            "glossaryDocument",
            format!(r#"{}<w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#, dtd("w:glossaryDocument")),
        ),
        ("word/fontTable.xml", CT_FONT_TABLE, "fontTable", format!(r#"{}<w:fonts xmlns:w="{W_NS}"/>"#, dtd("w:fonts"))),
        (
            "word/theme/theme1.xml",
            "application/vnd.openxmlformats-officedocument.theme+xml",
            "theme",
            format!(r#"{}<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"/>"#, dtd("a:theme")),
        ),
        ("word/numbering.xml", CT_NUMBERING, "numbering", format!(r#"{}<w:numbering xmlns:w="{W_NS}"/>"#, dtd("w:numbering"))),
        (
            "word/stylesWithEffects.xml",
            "application/vnd.ms-word.stylesWithEffects+xml",
            "stylesWithEffects",
            format!(r#"{}<w:styles xmlns:w="{W_NS}"/>"#, dtd("w:styles")),
        ),
        (
            "word/commentsExtended.xml",
            CT_COMMENTS_EXT,
            "commentsExtended",
            format!(r#"{}<w15:commentsEx xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml"/>"#, dtd("w15:commentsEx")),
        ),
        (
            "word/commentsIds.xml",
            CT_COMMENTS_IDS,
            "commentsIds",
            format!(r#"{}<w16cid:commentsIds xmlns:w16cid="http://schemas.microsoft.com/office/word/2016/wordml/cid"/>"#, dtd("w16cid:commentsIds")),
        ),
        (
            "word/people.xml",
            CT_PEOPLE,
            "people",
            format!(r#"{}<w15:people xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml"/>"#, dtd("w15:people")),
        ),
        (
            "word/diagrams/data1.xml",
            "application/vnd.openxmlformats-officedocument.drawingml.diagramData+xml",
            "diagramData",
            format!(r#"{}<dgm:dataModel xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram"/>"#, dtd("dgm:dataModel")),
        ),
        (
            "word/settings.xml",
            "application/vnd.openxmlformats-officedocument.Wordprocessingml.Settings+xml",
            "settings",
            format!(r#"{}<w:settings xmlns:w="{W_NS}"/>"#, dtd("w:settings")),
        ),
    ];

    for (part, ct, rel_kind, xml) in doc_rel_cases {
        let mut orphan = Doc::minimal();
        orphan.add_with_override(part, ct, xml.clone());
        let report = validate_bytes(&orphan.build());
        assert_eq!(report.verdict, Verdict::Pass, "orphan {part}: {report:?}");
        let f = report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part))
            .unwrap_or_else(|| panic!("orphan {part} ({ct}): {report:?}"));
        assert_eq!((f.severity, f.evidence), (Severity::Warning, Evidence::ByConstruction), "orphan {part}: {report:?}");

        let mut reached = Doc::minimal();
        reached.add_with_override(part, ct, xml);
        let rel_type = if matches!(rel_kind, "commentsExtended" | "commentsIds" | "people") {
            format!("http://schemas.microsoft.com/office/2011/relationships/{rel_kind}")
        } else if rel_kind == "stylesWithEffects" {
            format!("http://schemas.microsoft.com/office/2007/relationships/{rel_kind}")
        } else {
            format!("{R_NS}/{rel_kind}")
        };
        reached.set_doc_rels(&format!(r#"<Relationship Id="r1" Type="{rel_type}" Target="{}"/>"#, part.strip_prefix("word/").unwrap()));
        let reached_report = validate_bytes(&reached.build());
        let rf = reached_report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part))
            .unwrap_or_else(|| panic!("reached {part} ({ct}): {reached_report:?}"));
        assert_eq!((rf.severity, rf.evidence), (Severity::Error, Evidence::Observed), "reached {part}: {reached_report:?}");
    }

    // Uppercase +XML settings orphan is not even XML-classified (silence, Pass, never Observed); reached still grades Error/Observed.
    let upper_ct = "application/vnd.openxmlformats-officedocument.Wordprocessingml.Settings+XML";
    let settings_xml = format!(r#"{}<w:settings xmlns:w="{W_NS}"/>"#, dtd("w:settings"));
    let mut upper_orphan = Doc::minimal();
    upper_orphan.add_with_override("word/settings.xml", upper_ct, settings_xml.clone());
    let uor = validate_bytes(&upper_orphan.build());
    assert_eq!(uor.verdict, Verdict::Pass, "{uor:?}");
    assert!(!uor.findings.iter().any(|f| f.evidence == Evidence::Observed), "{uor:?}");
    let mut upper_reached = Doc::minimal();
    upper_reached.add_with_override("word/settings.xml", upper_ct, settings_xml);
    upper_reached.set_doc_rels(&format!(r#"<Relationship Id="r1" Type="{R_NS}/settings" Target="settings.xml"/>"#));
    let urr = validate_bytes(&upper_reached.build());
    let urf = urr.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/settings.xml")).unwrap();
    assert_eq!((urf.severity, urf.evidence), (Severity::Error, Evidence::Observed), "{urr:?}");

    // Package-root parts reached directly or transitively from _rels/.rels: core-properties, classificationlabels, webextension.
    let pkg_cases = [
        (
            "docProps/core.xml",
            "application/vnd.openxmlformats-package.core-properties+xml",
            "http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties",
            format!(
                r#"{}<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"/>"#,
                dtd("cp:coreProperties")
            ),
        ),
        (
            "docMetadata/LabelInfo.xml",
            "application/vnd.ms-office.classificationlabels+xml",
            "http://schemas.microsoft.com/office/2020/02/relationships/classificationlabels",
            format!(r#"{}<clbl:labelList xmlns:clbl="http://schemas.microsoft.com/office/2020/mipLabelMetadata"/>"#, dtd("clbl:labelList")),
        ),
    ];
    for (part, ct, rel_type, xml) in pkg_cases {
        let mut orphan = Doc::minimal();
        orphan.add_with_override(part, ct, xml.clone());
        let report = validate_bytes(&orphan.build());
        let f = report.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part)).unwrap();
        assert_eq!((f.severity, f.evidence), (Severity::Warning, Evidence::ByConstruction), "orphan {part}: {report:?}");

        let mut reached = Doc::minimal();
        reached.add_with_override(part, ct, xml);
        reached.set(
            "_rels/.rels",
            rels_xml(&format!(
                r#"<Relationship Id="rId1" Type="{R_NS}/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="{rel_type}" Target="{part}"/>"#
            )),
        );
        let reached_report = validate_bytes(&reached.build());
        let rf = reached_report.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part)).unwrap();
        assert_eq!((rf.severity, rf.evidence), (Severity::Error, Evidence::Observed), "reached {part}: {reached_report:?}");
    }

    // Multi-hop package-root part: _rels/.rels -> taskpanes.xml -> webextension1.xml.
    let webext_xml =
        format!(r#"{}<we:webextension xmlns:we="http://schemas.microsoft.com/office/webextensions/webextension/2010/11"/>"#, dtd("we:webextension"));
    let webext_ct = "application/vnd.ms-office.webextension+xml";
    let mut orphan_we = Doc::minimal();
    orphan_we.add_with_override("word/webextensions/webextension1.xml", webext_ct, webext_xml.clone());
    let orphan_we_report = validate_bytes(&orphan_we.build());
    let f = orphan_we_report
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/webextensions/webextension1.xml"))
        .unwrap();
    assert_eq!((f.severity, f.evidence), (Severity::Warning, Evidence::ByConstruction), "{orphan_we_report:?}");

    let mut reached_we = Doc::minimal();
    reached_we.add_with_override(
        "word/webextensions/taskpanes.xml",
        "application/vnd.ms-office.webextensiontaskpanes+xml",
        "<wetp:taskpanes xmlns:wetp=\"http://schemas.microsoft.com/office/webextensions/taskpanes/2010/11\"/>",
    );
    reached_we.add_with_override("word/webextensions/webextension1.xml", webext_ct, webext_xml);
    reached_we.set(
        "_rels/.rels",
        rels_xml(&format!(
            r#"<Relationship Id="rId1" Type="{R_NS}/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="http://schemas.microsoft.com/office/2011/relationships/webextensiontaskpanes" Target="word/webextensions/taskpanes.xml"/>"#
        )),
    );
    reached_we.set(
        "word/webextensions/_rels/taskpanes.xml.rels",
        rels_xml(r#"<Relationship Id="rWe" Type="http://schemas.microsoft.com/office/2011/relationships/webextension" Target="webextension1.xml"/>"#),
    );
    let reached_we_report = validate_bytes(&reached_we.build());
    let rf = reached_we_report
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/webextensions/webextension1.xml"))
        .unwrap();
    assert_eq!((rf.severity, rf.evidence), (Severity::Error, Evidence::Observed), "{reached_we_report:?}");
}

#[test]
fn adjacent_orphan_rels_chains_and_missing_owners_cannot_confer_roles() {
    let rels_doctype = r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ENTITY g "hi">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#;

    // 1. Orphan .rels part with DOCTYPE whose owner exists (unreached) or is missing (with CT override) must NOT get Observed.
    for (owner_exists, rels_part, owner_part, owner_ct) in [
        (true, "word/_rels/orphan_header.xml.rels", "word/orphan_header.xml", CT_HEADER),
        (true, "word/charts/_rels/orphan_chart.xml.rels", "word/charts/orphan_chart.xml", CT_CHART),
        (false, "word/_rels/missing_comments.xml.rels", "word/missing_comments.xml", CT_COMMENTS),
    ] {
        let mut doc = Doc::minimal();
        if owner_exists {
            doc.add_with_override(owner_part, owner_ct, "<root/>");
        } else {
            let ct_xml = String::from_utf8(doc.get("[Content_Types].xml").to_vec())
                .unwrap()
                .replace("</Types>", &format!(r#"<Override PartName="/{owner_part}" ContentType="{owner_ct}"/></Types>"#));
            doc.set("[Content_Types].xml", ct_xml);
        }
        doc.set(rels_part, rels_doctype);
        let report = validate_bytes(&doc.build());
        assert_eq!(report.verdict, Verdict::Pass, "{rels_part}: {report:?}");
        let f = report.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(rels_part)).unwrap();
        assert_eq!((f.severity, f.evidence), (Severity::Warning, Evidence::ByConstruction), "{rels_part}: {report:?}");
    }

    // 2. Orphan chain (unreached existing owner -> styles.xml & customXml/item1.xml) must NOT establish reachability.
    let item_xml = r#"<?xml version="1.0"?><!DOCTYPE item [<!ENTITY g "hi">]><item/>"#;
    let mut chain = Doc::minimal();
    chain.add_with_override("word/orphan_owner.xml", "application/xml", "<root/>");
    chain.add_with_override("customXml/item1.xml", "application/xml", item_xml);
    chain.set(
        "word/_rels/orphan_owner.xml.rels",
        rels_xml(&format!(r#"<Relationship Id="r1" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#)),
    );
    let chain_report = validate_bytes(&chain.build());
    assert_eq!(chain_report.verdict, Verdict::Pass, "{chain_report:?}");
    let cf = chain_report.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((cf.severity, cf.evidence), (Severity::Warning, Evidence::ByConstruction));

    // 3. Dangling intermediate owner (document.xml -> missing.xml, plus missing.xml.rels -> customXml/item1.xml)
    // must NOT traverse missing.xml.rels or confer Observed on customXml/item1.xml.
    let mut dangling = Doc::minimal();
    dangling.set_doc_rels(&format!(r#"<Relationship Id="rMiss" Type="{R_NS}/header" Target="missing.xml"/>"#));
    dangling.add_with_override("customXml/item1.xml", "application/xml", item_xml);
    dangling
        .set("word/_rels/missing.xml.rels", rels_xml(&format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#)));
    let dangling_report = validate_bytes(&dangling.build());
    let df = dangling_report.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!(
        (df.severity, df.evidence),
        (Severity::Warning, Evidence::ByConstruction),
        "dangling owner must not confer customXml role: {dangling_report:?}"
    );
}

#[test]
fn adjacent_orphan_rels_cannot_confer_story_media_xml_ct_or_dup_main_roles() {
    // 1. story_roles: orphan .rels targeting generic XML as settings must NOT trigger PROTECTION-PASSWORD.
    let mut settings_doc = Doc::minimal();
    settings_doc.add_with_override(
        "word/oddname.xml",
        "application/xml",
        format!(r#"<?xml version="1.0"?><w:settings xmlns:w="{W_NS}"><w:documentProtection w:hashValue="aGFzaA=="/></w:settings>"#),
    );
    settings_doc.set("word/_rels/unreached.xml.rels", rels_xml(&format!(r#"<Relationship Id="rS" Type="{R_NS}/settings" Target="oddname.xml"/>"#)));
    let sr = validate_bytes(&settings_doc.build());
    assert!(!sr.findings.iter().any(|f| f.rule == "PROTECTION-PASSWORD"), "orphan .rels must not confer Settings role: {sr:?}");

    // 2. classified_xml_parts: orphan .rels targeting binary blob as customXml must NOT decode it as XML (no XML-MALFORMED).
    let mut bin_doc = Doc::minimal();
    bin_doc.add_with_override("word/blob.bin", "application/octet-stream", vec![0xff, 0xfe, 0x00, 0xd8]);
    bin_doc.set("word/_rels/unreached.xml.rels", rels_xml(&format!(r#"<Relationship Id="rB" Type="{R_NS}/customXml" Target="blob.bin"/>"#)));
    let br = validate_bytes(&bin_doc.build());
    assert!(!br.findings.iter().any(|f| f.rule == "XML-MALFORMED"), "orphan .rels must not classify binary as XML: {br:?}");

    // 3. check_media: orphan .rels must NOT opt non-media path into MEDIA-MAGIC, nor upgrade unused media Warning to Error.
    let mut media_doc = Doc::minimal();
    media_doc.add_with_override("word/vendor.dat", "image/png", b"not-a-png".to_vec());
    media_doc.add_with_override("word/media/unused.png", "image/png", b"not-a-png".to_vec());
    media_doc.set(
        "word/_rels/unreached.xml.rels",
        rels_xml(&format!(
            r#"<Relationship Id="rI1" Type="{R_NS}/image" Target="vendor.dat"/><Relationship Id="rI2" Type="{R_NS}/image" Target="media/unused.png"/>"#
        )),
    );
    let mr = validate_bytes(&media_doc.build());
    assert_eq!(mr.verdict, Verdict::Pass, "orphan .rels must not upgrade MEDIA-MAGIC to Fail: {mr:?}");
    assert!(
        !mr.findings.iter().any(|f| f.part.as_deref() == Some("word/vendor.dat")),
        "orphan .rels must not opt vendor.dat into MEDIA-MAGIC: {mr:?}"
    );
    let unused_f = mr.findings.iter().find(|f| f.rule == "MEDIA-MAGIC" && f.part.as_deref() == Some("word/media/unused.png")).unwrap();
    assert_eq!(unused_f.severity, Severity::Warning, "{mr:?}");

    // 4. check_typed_content: orphan .rels must NOT emit CT-MISMATCH Error/Observed on target.
    let mut ct_doc = Doc::minimal();
    ct_doc.add_with_override("word/other.xml", "application/xml", "<root/>");
    ct_doc.set(
        "word/_rels/unreached.xml.rels",
        rels_xml(r#"<Relationship Id="rC" Type="http://schemas.microsoft.com/office/2011/relationships/commentsExtended" Target="other.xml"/>"#),
    );
    let cr = validate_bytes(&ct_doc.build());
    assert!(!cr.findings.iter().any(|f| f.rule == "CT-MISMATCH"), "orphan .rels must not fire CT-MISMATCH: {cr:?}");

    // 5. CT-DUP-MAIN: orphan .rels targeting an inert extra main-typed part must NOT turn it into CT-DUP-MAIN Error.
    let mut dup_doc = Doc::minimal();
    dup_doc.add_with_override("word/extra.xml", CT_MAIN, format!(r#"<w:document xmlns:w="{W_NS}"><w:body><w:p/></w:body></w:document>"#));
    dup_doc.set("word/_rels/unreached.xml.rels", rels_xml(r#"<Relationship Id="rE" Type="urn:custom/extra" Target="extra.xml"/>"#));
    let dr = validate_bytes(&dup_doc.build());
    assert_eq!(dr.verdict, Verdict::Pass, "orphan .rels must not promote inert extra main to CT-DUP-MAIN Error: {dr:?}");
    assert!(!dr.findings.iter().any(|f| f.rule == "CT-DUP-MAIN"), "{dr:?}");
}

#[test]
fn adjacent_auxiliary_styles_parser_respects_alternate_content_identity() {
    let build = |dtd: &str, styles_inner: &str, ref_style: &str| {
        let mut doc = Doc::minimal();
        doc.set_document(&format!(r#"<w:p><w:pPr><w:pStyle w:val="{ref_style}"/></w:pPr></w:p>"#));
        doc.set_doc_rels(&format!(r#"<Relationship Id="rSt" Type="{R_NS}/styles" Target="styles.xml"/>"#));
        doc.add_with_override(
            "word/styles.xml",
            CT_STYLES,
            format!(r#"<?xml version="1.0"?>{dtd}<w:styles xmlns:w="{W_NS}">{styles_inner}</w:styles>"#),
        );
        validate_bytes(&doc.build())
    };
    let has_ref_style = |r: &wordcraft_validate::Report| r.findings.iter().any(|f| f.rule == "REF-STYLE");
    let has_mc_note = |r: &wordcraft_validate::Report| r.coverage_notes.iter().any(|n| n.contains("contains mc:AlternateContent"));

    let internal_dtd = format!(r#"<!DOCTYPE w:styles [<!ENTITY other "urn:other"><!ENTITY mcns "{MC_NS}">]>"#);

    // Foreign entity wrapper does NOT skip style definitions inside it.
    let foreign =
        build(&internal_dtd, r#"<x:AlternateContent xmlns:x="&other;"><w:style w:type="paragraph" w:styleId="A"/></x:AlternateContent>"#, "A");
    assert!(!has_ref_style(&foreign), "foreign entity wrapper must not hide style A: {foreign:?}");
    assert!(!has_mc_note(&foreign), "{foreign:?}");

    // Foreign entity wrapper still reports genuinely missing style.
    let foreign_missing =
        build(&internal_dtd, r#"<x:AlternateContent xmlns:x="&other;"><w:style w:type="paragraph" w:styleId="A"/></x:AlternateContent>"#, "Missing");
    assert!(has_ref_style(&foreign_missing), "foreign entity wrapper must let REF-STYLE run: {foreign_missing:?}");

    // Unresolvable external DTD wrapper withholds REF-STYLE (does not fabricate missing style nor claim MC).
    let unresolved = build(
        r#"<!DOCTYPE w:styles SYSTEM "ext.dtd">"#,
        r#"<x:AlternateContent xmlns:x="&ext;"><w:style w:type="paragraph" w:styleId="A"/></x:AlternateContent>"#,
        "Missing",
    );
    assert!(!has_ref_style(&unresolved), "unresolved wrapper must withhold REF-STYLE: {unresolved:?}");
    assert!(!has_mc_note(&unresolved), "{unresolved:?}");
    assert!(unresolved.coverage_notes.iter().any(|n| n.contains("AlternateContent element of unresolved namespace")), "{unresolved:?}");
}

#[test]
fn finding1_established_glossary_owner_keeps_relationships_and_checks() {
    let glossary_xml = format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#);
    let item_xml = r#"<?xml version="1.0"?><!DOCTYPE item [<!ENTITY g "hi">]><item/>"#;

    // 1. Unlinked glossary established by a unique manifest override + header rel to generic XML -> CT-MISMATCH (Fail).
    let mut hdr_doc = Doc::minimal();
    hdr_doc.add_with_override("word/glossary/document.xml", CT_GLOSSARY, glossary_xml.clone());
    hdr_doc.add_with_override("word/glossary/header1.xml", "application/xml", format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#));
    hdr_doc.set("word/glossary/_rels/document.xml.rels", rels_xml(&format!(r#"<Relationship Id="rH1" Type="{R_NS}/header" Target="header1.xml"/>"#)));
    let hdr_report = validate_bytes(&hdr_doc.build());
    assert_eq!(hdr_report.verdict, Verdict::Fail, "established glossary header mismatch must Fail: {hdr_report:?}");
    assert!(
        hdr_report.findings.iter().any(|f| f.rule == "CT-MISMATCH" && f.part.as_deref() == Some("word/glossary/header1.xml")),
        "expected CT-MISMATCH on glossary header: {hdr_report:?}"
    );

    // 2. Unlinked established glossary + customXml rel to internal-entity DOCTYPE item -> Error/Observed (Fail).
    let mut cxml_doc = Doc::minimal();
    cxml_doc.add_with_override("word/glossary/document.xml", CT_GLOSSARY, glossary_xml.clone());
    cxml_doc.add_with_override("customXml/item1.xml", "application/xml", item_xml);
    cxml_doc.set(
        "word/glossary/_rels/document.xml.rels",
        rels_xml(&format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="../../customXml/item1.xml"/>"#)),
    );
    let cxml_report = validate_bytes(&cxml_doc.build());
    assert_eq!(cxml_report.verdict, Verdict::Fail, "established glossary customXml DOCTYPE must Fail: {cxml_report:?}");
    let cxml_f = cxml_report.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!(
        (cxml_f.severity, cxml_f.evidence),
        (Severity::Error, Evidence::Observed),
        "established glossary customXml item must carry Error/Observed: {cxml_report:?}"
    );

    // 3. Adjacent shape: unlinked established glossary + settings rel -> PROTECTION-PASSWORD still fires.
    let mut prot_doc = Doc::minimal();
    prot_doc.add_with_override("word/glossary/document.xml", CT_GLOSSARY, glossary_xml);
    prot_doc.add_with_override(
        "word/glossary/oddsettings.xml",
        "application/xml",
        format!(r#"<?xml version="1.0"?><w:settings xmlns:w="{W_NS}"><w:documentProtection w:hashValue="aGFzaA=="/></w:settings>"#),
    );
    prot_doc.set(
        "word/glossary/_rels/document.xml.rels",
        rels_xml(&format!(r#"<Relationship Id="rS1" Type="{R_NS}/settings" Target="oddsettings.xml"/>"#)),
    );
    let prot_report = validate_bytes(&prot_doc.build());
    assert!(
        prot_report.findings.iter().any(|f| f.rule == "PROTECTION-PASSWORD"),
        "established glossary settings rel should confer Settings role: {prot_report:?}"
    );

    // 4. Negative controls: removing the glossary content type (leaving an unlinked generic-XML part),
    //    or omitting the glossary part entry itself, must keep Pass and withhold roles.
    let mut unestablished = Doc::minimal();
    unestablished.add_with_override("word/glossary/document.xml", "application/xml", "<root/>");
    unestablished.add_with_override("word/glossary/header1.xml", "application/xml", format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#));
    unestablished
        .set("word/glossary/_rels/document.xml.rels", rels_xml(&format!(r#"<Relationship Id="rH1" Type="{R_NS}/header" Target="header1.xml"/>"#)));
    let unestablished_report = validate_bytes(&unestablished.build());
    assert_eq!(unestablished_report.verdict, Verdict::Pass, "{unestablished_report:?}");
    assert!(!unestablished_report.findings.iter().any(|f| f.rule == "CT-MISMATCH"), "{unestablished_report:?}");
}

#[test]
fn finding2_inapplicable_relationships_and_manifest_owner_cannot_confer_roles() {
    let item_xml = r#"<?xml version="1.0"?><!DOCTYPE item [<!ENTITY g "hi">]><item/>"#;
    let settings_xml = format!(r#"<?xml version="1.0"?><!DOCTYPE w:settings [<!ENTITY g "hi">]><w:settings xmlns:w="{W_NS}"/>"#);

    // 1. Direct customXml relationship with empty Id must NOT confer Error/Observed.
    let mut empty_id_direct = Doc::minimal();
    empty_id_direct.add_with_override("customXml/item1.xml", "application/xml", item_xml);
    empty_id_direct.set_doc_rels(&format!(r#"<Relationship Id="" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#));
    let r1 = validate_bytes(&empty_id_direct.build());
    assert_ne!(r1.verdict, Verdict::Fail, "empty-Id customXml row must not Fail: {r1:?}");
    let f1 = r1.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((f1.severity, f1.evidence), (Severity::Warning, Evidence::ByConstruction), "{r1:?}");

    // 2. Direct type-less relationship to settings part must NOT confer reachability / Error/Observed.
    let mut typeless_direct = Doc::minimal();
    typeless_direct.add_with_override("word/settings.xml", CT_SETTINGS, settings_xml.clone());
    typeless_direct.set_doc_rels(r#"<Relationship Id="r1" Target="settings.xml"/>"#);
    let r2 = validate_bytes(&typeless_direct.build());
    assert_ne!(r2.verdict, Verdict::Fail, "type-less direct edge must not Fail: {r2:?}");
    let f2 = r2.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/settings.xml")).unwrap();
    assert_eq!((f2.severity, f2.evidence), (Severity::Warning, Evidence::ByConstruction), "{r2:?}");

    // 3. Type-less edge (and empty-Id edge) to intermediate owner whose .rels selects customXml/item1.xml must NOT promote item1.
    for edge in [
        r#"<Relationship Id="rMid" Target="mid.xml"/>"#,
        r#"<Relationship Id="rMid" Type="" Target="mid.xml"/>"#,
        r#"<Relationship Id="" Type="urn:vendor/mid" Target="mid.xml"/>"#,
    ] {
        let mut via_mid = Doc::minimal();
        via_mid.add_with_override("word/mid.xml", "application/xml", "<mid/>");
        via_mid.add_with_override("customXml/item1.xml", "application/xml", item_xml);
        via_mid.set_doc_rels(edge);
        via_mid.set(
            "word/_rels/mid.xml.rels",
            rels_xml(&format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#)),
        );
        let r = validate_bytes(&via_mid.build());
        assert_ne!(r.verdict, Verdict::Fail, "inapplicable edge `{edge}` via mid must not Fail: {r:?}");
        let f = r.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
        assert_eq!((f.severity, f.evidence), (Severity::Warning, Evidence::ByConstruction), "edge `{edge}`: {r:?}");
    }

    // 4. Link to [Content_Types].xml must NOT let traversal follow _rels/[Content_Types].xml.rels to promote downstream items.
    let mut manifest_rels = Doc::minimal();
    manifest_rels.add_with_override("customXml/item1.xml", "application/xml", item_xml);
    manifest_rels.set_doc_rels(r#"<Relationship Id="rMan" Type="urn:vendor/manifest" Target="/[Content_Types].xml"/>"#);
    manifest_rels.set(
        "_rels/[Content_Types].xml.rels",
        rels_xml(&format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="customXml/item1.xml"/>"#)),
    );
    let r4 = validate_bytes(&manifest_rels.build());
    assert_eq!(r4.verdict, Verdict::Pass, "manifest-rels promotion must stay Pass: {r4:?}");
    let f4 = r4.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((f4.severity, f4.evidence), (Severity::Warning, Evidence::ByConstruction), "{r4:?}");

    // 5. Link to a .rels part must NOT let traversal follow a nested .rels.rels to promote downstream items.
    let mut nested_rels = Doc::minimal();
    nested_rels.add_with_override("customXml/item1.xml", "application/xml", item_xml);
    nested_rels.set_doc_rels(r#"<Relationship Id="rSelf" Type="urn:vendor/rels" Target="_rels/document.xml.rels"/>"#);
    nested_rels.set(
        "word/_rels/_rels/document.xml.rels.rels",
        rels_xml(&format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="../../customXml/item1.xml"/>"#)),
    );
    let r5 = validate_bytes(&nested_rels.build());
    assert_eq!(r5.verdict, Verdict::Pass, ".rels.rels promotion must stay Pass: {r5:?}");
    let f5 = r5.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((f5.severity, f5.evidence), (Severity::Warning, Evidence::ByConstruction), "{r5:?}");

    // 6. Positive control: valid edge via eligible intermediate owner DOES promote item1 to Error/Observed.
    let mut valid_mid = Doc::minimal();
    valid_mid.add_with_override("word/mid.xml", "application/xml", "<mid/>");
    valid_mid.add_with_override("customXml/item1.xml", "application/xml", item_xml);
    valid_mid.set_doc_rels(r#"<Relationship Id="rMid" Type="urn:vendor/mid" Target="mid.xml"/>"#);
    valid_mid
        .set("word/_rels/mid.xml.rels", rels_xml(&format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#)));
    let r_ok = validate_bytes(&valid_mid.build());
    assert_eq!(r_ok.verdict, Verdict::Fail, "{r_ok:?}");
    let f_ok = r_ok.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((f_ok.severity, f_ok.evidence), (Severity::Error, Evidence::Observed), "{r_ok:?}");
}

#[test]
fn finding3_conflicting_manifest_declarations_withhold_measured_grade_independently_of_order() {
    let settings_xml = format!(r#"<?xml version="1.0"?><!DOCTYPE w:settings [<!ENTITY g "hi">]><w:settings xmlns:w="{W_NS}"/>"#);

    // 1. Conflicting Override declarations for a reached part (settings vs application/xml):
    //    BOTH orders must report CT-DUP-OVERRIDE and XML-DOCTYPE Warning/ByConstruction (never Error/Observed),
    //    and both orders must produce the exact same report.
    let mut override_reports = Vec::new();
    for overrides in
        [[("/word/s.xml", CT_SETTINGS), ("/word/s.xml", "application/xml")], [("/word/s.xml", "application/xml"), ("/word/s.xml", CT_SETTINGS)]]
    {
        let mut d = Doc::minimal();
        d.set("[Content_Types].xml", content_types_xml(&[], &overrides));
        d.set("word/s.xml", settings_xml.clone());
        d.set_doc_rels(r#"<Relationship Id="rV" Type="urn:vendor/extra" Target="s.xml"/>"#);
        let report = validate_bytes(&d.build());
        assert_eq!(report.verdict, Verdict::Fail, "{overrides:?}: {report:?}");
        assert!(report.findings.iter().any(|f| f.rule == "CT-DUP-OVERRIDE"), "{overrides:?}: {report:?}");
        assert!(!report.findings.iter().any(|f| f.rule == "CT-UNDECLARED"), "{overrides:?}: {report:?}");
        let f = report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/s.xml"))
            .unwrap_or_else(|| panic!("{overrides:?}: expected XML-DOCTYPE warning: {report:?}"));
        assert_eq!(
            (f.severity, f.evidence),
            (Severity::Warning, Evidence::ByConstruction),
            "conflicted override must withhold measured grade in order {overrides:?}: {report:?}"
        );
        override_reports.push(report);
    }
    assert_eq!(override_reports[0], override_reports[1], "conflicting override reports must not depend on declaration order");

    // 2. Adjacent shape: conflicting Default declarations for extension `.sxml` (no Override) in both orders.
    let mut default_reports = Vec::new();
    for defaults in [[("sxml", CT_SETTINGS), ("sxml", "application/xml")], [("sxml", "application/xml"), ("sxml", CT_SETTINGS)]] {
        let mut d = Doc::minimal();
        d.set("[Content_Types].xml", content_types_xml(&defaults, &[]));
        d.set("word/s.sxml", settings_xml.clone());
        d.set_doc_rels(r#"<Relationship Id="rV" Type="urn:vendor/extra" Target="s.sxml"/>"#);
        let report = validate_bytes(&d.build());
        assert!(report.findings.iter().any(|f| f.rule == "CT-DUP-DEFAULT"), "{defaults:?}: {report:?}");
        let f = report.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/s.sxml")).unwrap();
        assert_eq!((f.severity, f.evidence), (Severity::Warning, Evidence::ByConstruction), "{defaults:?}: {report:?}");
        default_reports.push(report);
    }
    assert_eq!(default_reports[0], default_reports[1], "conflicting default reports must not depend on declaration order");

    // 3. Adjacent shape: conflicting Override between XML and non-XML must also be identical in both orders.
    let mut mixed_reports = Vec::new();
    for overrides in [
        [("/word/s.bin", CT_SETTINGS), ("/word/s.bin", "application/octet-stream")],
        [("/word/s.bin", "application/octet-stream"), ("/word/s.bin", CT_SETTINGS)],
    ] {
        let mut d = Doc::minimal();
        d.set("[Content_Types].xml", content_types_xml(&[], &overrides));
        d.set("word/s.bin", settings_xml.clone());
        d.set_doc_rels(r#"<Relationship Id="rV" Type="urn:vendor/extra" Target="s.bin"/>"#);
        mixed_reports.push(validate_bytes(&d.build()));
    }
    assert_eq!(mixed_reports[0], mixed_reports[1], "mixed XML/binary override conflict must be order-independent");

    // 4. Positive control: single unambiguous settings override still grades Error/Observed.
    let mut ok = Doc::minimal();
    ok.add_with_override("word/s.xml", CT_SETTINGS, settings_xml);
    ok.set_doc_rels(r#"<Relationship Id="rV" Type="urn:vendor/extra" Target="s.xml"/>"#);
    let ok_report = validate_bytes(&ok.build());
    let ok_f = ok_report.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/s.xml")).unwrap();
    assert_eq!((ok_f.severity, ok_f.evidence), (Severity::Error, Evidence::Observed), "{ok_report:?}");
}

#[test]
fn finding4_unresolved_comment_parent_or_id_withholds_absence_without_hiding_proven_links() {
    let w14_ns = "http://schemas.microsoft.com/office/word/2010/wordml";
    let w15_ns = "http://schemas.microsoft.com/office/word/2012/wordml";
    let w16cid_ns = "http://schemas.microsoft.com/office/word/2016/wordml/cid";

    // 1. Astra's exact shape: parent 00000001 inside unresolved wrapper, child 00000002 outside with paraIdParent="00000001",
    //    both paragraph IDs in selected comments.xml -> Incomplete, NO COMMENTEX-LINK.
    let mut wrapped_parent = Doc::minimal();
    wrapped_parent.add_with_override(
        "word/comments.xml",
        CT_COMMENTS,
        format!(
            r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}" xmlns:w14="{w14_ns}"><w:comment w:id="1"><w:p w14:paraId="00000001"/><w:p w14:paraId="00000002"/></w:comment></w:comments>"#
        ),
    );
    wrapped_parent.add_with_override(
        "word/commentsExtended.xml",
        CT_COMMENTS_EXT,
        format!(
            r#"<?xml version="1.0"?><!DOCTYPE w15:commentsEx SYSTEM "ext.dtd"><w15:commentsEx xmlns:w15="{w15_ns}"><x:AlternateContent xmlns:x="&ext;"><w15:commentEx w15:paraId="00000001"/></x:AlternateContent><w15:commentEx w15:paraId="00000002" w15:paraIdParent="00000001"/></w15:commentsEx>"#
        ),
    );
    wrapped_parent.set_doc_rels(&format!(
        r#"<Relationship Id="rC" Type="{R_NS}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="http://schemas.microsoft.com/office/2011/relationships/commentsExtended" Target="commentsExtended.xml"/>"#
    ));
    let r1 = validate_bytes(&wrapped_parent.build());
    assert_eq!(r1.verdict, Verdict::Incomplete, "wrapped comment parent should yield Incomplete: {r1:?}");
    assert!(!r1.findings.iter().any(|f| f.rule == "COMMENTEX-LINK"), "wrapped comment parent must withhold COMMENTEX-LINK missing-parent: {r1:?}");

    // 2. Proven finding whose inputs ARE complete still fires: remove 00000002 from complete comments.xml.
    //    Missing-paragraph for observed 00000002 MUST fire, while missing-parent for 00000001 stays withheld!
    let mut proven_missing_para = wrapped_parent;
    proven_missing_para.set(
        "word/comments.xml",
        format!(r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}" xmlns:w14="{w14_ns}"><w:comment w:id="1"><w:p w14:paraId="00000001"/></w:comment></w:comments>"#),
    );
    let r2 = validate_bytes(&proven_missing_para.build());
    assert!(
        r2.findings.iter().any(|f| f.rule == "COMMENTEX-LINK" && f.message.contains("no paragraph")),
        "fully-observed missing paragraph in complete comments.xml must still fire: {r2:?}"
    );
    assert!(
        !r2.findings.iter().any(|f| f.rule == "COMMENTEX-LINK" && f.message.contains("paraIdParent")),
        "missing-parent claim must remain withheld: {r2:?}"
    );

    // 3. Adjacent shape: commentsIds.xml with an unresolved wrapper hiding commentId 00000001 must withhold
    //    "has no commentsIds paraId counterpart", while still reporting an observed cid missing from complete commentsExtended.
    let mut wrapped_cid = Doc::minimal();
    wrapped_cid.add_with_override(
        "word/comments.xml",
        CT_COMMENTS,
        format!(r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}" xmlns:w14="{w14_ns}"><w:comment w:id="1"><w:p w14:paraId="00000001"/></w:comment></w:comments>"#),
    );
    wrapped_cid.add_with_override(
        "word/commentsExtended.xml",
        CT_COMMENTS_EXT,
        format!(r#"<?xml version="1.0"?><w15:commentsEx xmlns:w15="{w15_ns}"><w15:commentEx w15:paraId="00000001"/></w15:commentsEx>"#),
    );
    wrapped_cid.add_with_override(
        "word/commentsIds.xml",
        CT_COMMENTS_IDS,
        format!(
            r#"<?xml version="1.0"?><!DOCTYPE w16cid:commentsIds SYSTEM "ext.dtd"><w16cid:commentsIds xmlns:w16cid="{w16cid_ns}"><x:AlternateContent xmlns:x="&ext;"><w16cid:commentId w16cid:paraId="00000001"/></x:AlternateContent><w16cid:commentId w16cid:paraId="00000009"/></w16cid:commentsIds>"#
        ),
    );
    wrapped_cid.set_doc_rels(&format!(
        r#"<Relationship Id="rC" Type="{R_NS}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="http://schemas.microsoft.com/office/2011/relationships/commentsExtended" Target="commentsExtended.xml"/><Relationship Id="rCID" Type="http://schemas.microsoft.com/office/2016/09/relationships/commentsIds" Target="commentsIds.xml"/>"#
    ));
    let r3 = validate_bytes(&wrapped_cid.build());
    assert!(
        !r3.findings.iter().any(|f| f.rule == "COMMENTEX-LINK" && f.message.contains("no commentsIds paraId counterpart")),
        "unresolved wrapper in commentsIds must withhold missing commentsIds counterpart: {r3:?}"
    );
    assert!(
        r3.findings.iter().any(|f| f.rule == "COMMENTEX-LINK" && f.message.contains("00000009") && f.message.contains("no commentEx counterpart")),
        "observed commentsIds entry missing from complete commentsExtended must still fire: {r3:?}"
    );
}

#[test]
fn finding5_sibling_unresolved_wrapper_does_not_hide_proven_dangling_hyperlink() {
    let build = |body: &str| {
        let mut d = Doc::minimal();
        d.set(
            "word/document.xml",
            format!(r#"<?xml version="1.0"?><!DOCTYPE w:document SYSTEM "ext.dtd"><w:document {NS}><w:body>{body}</w:body></w:document>"#),
        );
        validate_bytes(&d.build())
    };

    // 1. Astra's exact shape: literal dangling hyperlink BEFORE sibling unresolved wrapper with complete empty .rels -> REL-REF-MISSING (Fail).
    let before = build(r#"<w:p><w:hyperlink r:id="rMissing"/></w:p><x:AlternateContent xmlns:x="&ext;"><w:p/></x:AlternateContent>"#);
    assert_eq!(before.verdict, Verdict::Fail, "proven dangling hyperlink before unresolved wrapper must Fail: {before:?}");
    assert!(before.findings.iter().any(|f| f.rule == "REL-REF-MISSING"), "expected REL-REF-MISSING before wrapper: {before:?}");

    // 2. Adjacent shape: literal dangling hyperlink AFTER sibling unresolved wrapper -> REL-REF-MISSING (Fail).
    let after = build(r#"<x:AlternateContent xmlns:x="&ext;"><w:p/></x:AlternateContent><w:p><w:hyperlink r:id="rMissing"/></w:p>"#);
    assert_eq!(after.verdict, Verdict::Fail, "proven dangling hyperlink after unresolved wrapper must Fail: {after:?}");
    assert!(after.findings.iter().any(|f| f.rule == "REL-REF-MISSING"), "expected REL-REF-MISSING after wrapper: {after:?}");

    // 3. Negative control: dangling hyperlink INSIDE the unresolved wrapper stays withheld (no REL-REF-MISSING).
    let inside = build(r#"<x:AlternateContent xmlns:x="&ext;"><w:p><w:hyperlink r:id="rMissing"/></w:p></x:AlternateContent>"#);
    assert!(!inside.findings.iter().any(|f| f.rule == "REL-REF-MISSING"), "hyperlink inside unresolved wrapper must stay withheld: {inside:?}");
}

#[test]
fn finding6_auxiliary_parser_entity_bound_matches_configured_fact_limit() {
    let build = |n_decls: usize| {
        let mut dtd = String::from(r#"<!DOCTYPE w:styles [<!ENTITY other "urn:other">"#);
        for i in 1..n_decls {
            dtd.push_str(&format!(r#"<!ENTITY e{i} "v">"#));
        }
        dtd.push_str("]>");
        let mut d = Doc::minimal();
        d.set_document(r#"<w:p><w:pPr><w:pStyle w:val="Missing"/></w:pPr></w:p>"#);
        d.set_doc_rels(&format!(r#"<Relationship Id="rSt" Type="{R_NS}/styles" Target="styles.xml"/>"#));
        d.add_with_override(
            "word/styles.xml",
            CT_STYLES,
            format!(
                r#"<?xml version="1.0"?>{dtd}<w:styles xmlns:w="{W_NS}"><x:AlternateContent xmlns:x="&other;"><w:style w:type="paragraph" w:styleId="A"/></x:AlternateContent></w:styles>"#
            ),
        );
        d.build()
    };

    // 1. Astra's exact shape: 4,097 entity declarations in styles.xml must NOT drop REF-STYLE (default facts limit is 200,000),
    //    matching both the 4,096-declaration case and the literal foreign URI spelling.
    let r4096 = validate_bytes(&build(4096));
    assert!(r4096.findings.iter().any(|f| f.rule == "REF-STYLE"), "4,096 declarations should fire REF-STYLE: {r4096:?}");

    let r4097 = validate_bytes(&build(4097));
    assert!(
        r4097.findings.iter().any(|f| f.rule == "REF-STYLE"),
        "4,097 entity declarations must still resolve foreign wrapper and report REF-STYLE: {r4097:?}"
    );
    assert!(
        !r4097.coverage_notes.iter().any(|n| n.contains("AlternateContent element of unresolved namespace")),
        "4,097 declarations must not be treated as unresolved AlternateContent: {r4097:?}"
    );
}

#[test]
fn finding7_observation_register_scope_matches_reached_owner_inventory() {
    let contracts = include_str!("../../observation-contracts.md");
    let row = contracts
        .lines()
        .find(|line| line.starts_with("| lib.rs::complete_internal_targets |"))
        .expect("observation-contracts.md must list lib.rs::complete_internal_targets");
    assert!(!row.contains("all package relationship declarations"), "register row overclaims scope beyond reached/established-owner filter: {row}");
    assert!(row.contains("reached") && row.contains("established-owner"), "register row should state reached and established-owner scope: {row}");
}

#[test]
fn round2_finding1_ordinary_part_named_rels_keeps_outgoing_relationships() {
    let item_xml = r#"<?xml version="1.0"?><!DOCTYPE item [<!ENTITY g "hi">]><item/>"#;
    let build = |owner_file: &str| {
        let mut d = Doc::minimal();
        d.add_with_override(&format!("word/{owner_file}"), "application/xml", "<owner/>");
        d.add_with_override("customXml/item1.xml", "application/xml", item_xml);
        d.set_doc_rels(&format!(r#"<Relationship Id="rOwn" Type="urn:vendor/owner" Target="{owner_file}"/>"#));
        d.set(
            &format!("word/_rels/{owner_file}.rels"),
            rels_xml(&format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#)),
        );
        validate_bytes(&d.build())
    };

    // 1. Astra's exact shape: ordinary part named `word/owner.rels` (not inside `_rels/`) owns
    //    `word/_rels/owner.rels.rels` and confers Error/Observed on customXml/item1.xml.
    let rels_named = build("owner.rels");
    assert_eq!(rels_named.verdict, Verdict::Fail, "word/owner.rels must keep its outgoing relationships: {rels_named:?}");
    let f_rels = rels_named.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((f_rels.severity, f_rels.evidence), (Severity::Error, Evidence::Observed), "{rels_named:?}");
    assert!(rels_named.coverage_notes.is_empty(), "unexpected coverage notes: {rels_named:?}");

    // 2. Rename control: `word/owner.dat` produces the same verdict and measured DOCTYPE grade.
    let dat_named = build("owner.dat");
    assert_eq!(dat_named.verdict, Verdict::Fail, "{dat_named:?}");
    let f_dat = dat_named.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((f_dat.severity, f_dat.evidence), (Severity::Error, Evidence::Observed), "{dat_named:?}");
    assert_eq!(rels_named.findings, dat_named.findings, "word/owner.rels must match word/owner.dat findings");

    // 3. Negative control: a genuine OPC relationships part (`word/_rels/document.xml.rels`) still
    //    cannot own relationships via `word/_rels/_rels/document.xml.rels.rels`.
    let mut nested = Doc::minimal();
    nested.add_with_override("customXml/item1.xml", "application/xml", item_xml);
    nested.set_doc_rels(r#"<Relationship Id="rMeta" Type="urn:vendor/rels" Target="_rels/document.xml.rels"/>"#);
    nested.set(
        "word/_rels/_rels/document.xml.rels.rels",
        rels_xml(&format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="../../customXml/item1.xml"/>"#)),
    );
    let r_meta = validate_bytes(&nested.build());
    assert_eq!(r_meta.verdict, Verdict::Pass, "OPC relationships part must remain ineligible as owner: {r_meta:?}");
    let f_meta = r_meta.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((f_meta.severity, f_meta.evidence), (Severity::Warning, Evidence::ByConstruction), "{r_meta:?}");
}

#[test]
fn round2_disposition2_unrecognized_target_mode_and_whitespace_id_cannot_confer_roles() {
    let item_xml = r#"<?xml version="1.0"?><!DOCTYPE item [<!ENTITY g "hi">]><item/>"#;

    // 1. Direct customXml edge with unrecognized TargetMode="Undecided" or whitespace-containing Id
    //    must NOT confer Error/Observed.
    for edge in [
        format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="../customXml/item1.xml" TargetMode="Undecided"/>"#),
        format!(r#"<Relationship Id="r 1" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#),
    ] {
        let mut d = Doc::minimal();
        d.add_with_override("customXml/item1.xml", "application/xml", item_xml);
        d.set_doc_rels(&edge);
        let r = validate_bytes(&d.build());
        assert_ne!(r.verdict, Verdict::Fail, "inapplicable direct edge `{edge}` must not Fail: {r:?}");
        let f = r.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
        assert_eq!((f.severity, f.evidence), (Severity::Warning, Evidence::ByConstruction), "edge `{edge}`: {r:?}");
    }

    // 2. Through an intermediate owner: TargetMode="Undecided", TargetMode="External", and
    //    whitespace-containing Id must NOT promote the downstream customXml item.
    for edge in [
        r#"<Relationship Id="rMid" Type="urn:vendor/mid" Target="mid.xml" TargetMode="Undecided"/>"#,
        r#"<Relationship Id="rMid" Type="urn:vendor/mid" Target="mid.xml" TargetMode="External"/>"#,
        r#"<Relationship Id="r mid" Type="urn:vendor/mid" Target="mid.xml"/>"#,
    ] {
        let mut d = Doc::minimal();
        d.add_with_override("word/mid.xml", "application/xml", "<mid/>");
        d.add_with_override("customXml/item1.xml", "application/xml", item_xml);
        d.set_doc_rels(edge);
        d.set("word/_rels/mid.xml.rels", rels_xml(&format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#)));
        let r = validate_bytes(&d.build());
        assert_ne!(r.verdict, Verdict::Fail, "inapplicable hop `{edge}` must not Fail: {r:?}");
        let f = r.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
        assert_eq!((f.severity, f.evidence), (Severity::Warning, Evidence::ByConstruction), "hop `{edge}`: {r:?}");
    }

    // 3. Positive control: explicit TargetMode="Internal" with a valid Id retains Error/Observed.
    let mut ok = Doc::minimal();
    ok.add_with_override("customXml/item1.xml", "application/xml", item_xml);
    ok.set_doc_rels(&format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="../customXml/item1.xml" TargetMode="Internal"/>"#));
    let r_ok = validate_bytes(&ok.build());
    assert_eq!(r_ok.verdict, Verdict::Fail, "{r_ok:?}");
    let f_ok = r_ok.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((f_ok.severity, f_ok.evidence), (Severity::Error, Evidence::Observed), "{r_ok:?}");
}

#[test]
fn round2_finding2_duplicate_rels_bodies_withhold_grade_in_both_orders() {
    let glossary_xml = format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#);
    let item_xml = r#"<?xml version="1.0"?><!DOCTYPE item [<!ENTITY g "hi">]><item/>"#;
    let selecting_rels = rels_xml(&format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#));
    let empty_rels = rels_xml("");

    // 1. Astra's exact shape: unique established glossary `word/g.xml` with TWO ZIP records named
    //    `word/_rels/g.xml.rels` (one selecting customXml/item1.xml, one empty). Both ZIP orders
    //    must withhold Error/Observed (emit Warning/ByConstruction + PKG-DUP-ENTRY) and match identically.
    let mut base = Doc::minimal();
    base.add_with_override("word/g.xml", CT_GLOSSARY, glossary_xml.clone());
    base.add_with_override("customXml/item1.xml", "application/xml", item_xml);
    let base_records: Vec<raw_zip::Record> = base.entries.iter().map(|(k, v)| raw_zip::Record::new(k.as_bytes(), 0, v.as_slice())).collect();

    let mut reports = Vec::new();
    for pair in [[selecting_rels.as_slice(), empty_rels.as_slice()], [empty_rels.as_slice(), selecting_rels.as_slice()]] {
        let mut recs: Vec<raw_zip::Record> =
            base_records.iter().map(|r| raw_zip::Record::new(r.name.as_slice(), r.flags, r.body.as_slice())).collect();
        recs.push(raw_zip::Record::new("word/_rels/g.xml.rels", 0, pair[0]));
        recs.push(raw_zip::Record::new("word/_rels/g.xml.rels", 0, pair[1]));
        let report = validate_bytes(&raw_zip::build(&recs));
        assert_eq!(report.verdict, Verdict::Fail, "duplicate rels archive must Fail via PKG-DUP-ENTRY: {report:?}");
        assert!(report.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"), "{report:?}");
        let f = report.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
        assert_eq!(
            (f.severity, f.evidence),
            (Severity::Warning, Evidence::ByConstruction),
            "duplicate word/_rels/g.xml.rels must withhold Error/Observed in both orders: {report:?}"
        );
        assert!(report.coverage_notes.iter().any(|n| n.contains("word/_rels/g.xml.rels")), "{report:?}");
        reports.push(report);
    }
    assert_eq!(reports[0], reports[1], "duplicate word/_rels/g.xml.rels must produce identical reports in both ZIP orders");

    // 2. General duplicate-body rule: duplicate `word/_rels/document.xml.rels` (one selecting item1,
    //    one empty) must likewise withhold Error/Observed and match identically in both ZIP orders.
    let mut main_base = Doc::minimal();
    main_base.remove("word/_rels/document.xml.rels");
    main_base.add_with_override("customXml/item1.xml", "application/xml", item_xml);
    let main_base_records: Vec<raw_zip::Record> =
        main_base.entries.iter().map(|(k, v)| raw_zip::Record::new(k.as_bytes(), 0, v.as_slice())).collect();
    let mut main_reports = Vec::new();
    for pair in [[selecting_rels.as_slice(), empty_rels.as_slice()], [empty_rels.as_slice(), selecting_rels.as_slice()]] {
        let mut recs: Vec<raw_zip::Record> =
            main_base_records.iter().map(|r| raw_zip::Record::new(r.name.as_slice(), r.flags, r.body.as_slice())).collect();
        recs.push(raw_zip::Record::new("word/_rels/document.xml.rels", 0, pair[0]));
        recs.push(raw_zip::Record::new("word/_rels/document.xml.rels", 0, pair[1]));
        let report = validate_bytes(&raw_zip::build(&recs));
        assert!(report.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"), "{report:?}");
        let f = report.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
        assert_eq!((f.severity, f.evidence), (Severity::Warning, Evidence::ByConstruction), "{report:?}");
        main_reports.push(report);
    }
    assert_eq!(main_reports[0], main_reports[1], "duplicate word/_rels/document.xml.rels must produce identical reports in both ZIP orders");

    // 3. Positive control: single non-duplicated `word/_rels/g.xml.rels` retains Error/Observed.
    base.set("word/_rels/g.xml.rels", selecting_rels);
    let ok = validate_bytes(&base.build());
    let f_ok = ok.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((f_ok.severity, f_ok.evidence), (Severity::Error, Evidence::Observed), "{ok:?}");
}

#[test]
fn round2_finding3_mixed_manifest_conflict_does_not_manufacture_ct_mismatch() {
    let owner_xml = format!(r#"<?xml version="1.0"?><w:document {NS}><w:body><w:contentPart r:id="rC1"/></w:body></w:document>"#);
    let build = |owner_overrides: &[(&str, &str)]| {
        let mut d = Doc::minimal();
        let mut overrides: Vec<(&str, &str)> = owner_overrides.to_vec();
        overrides.push(("/customXml/item1.xml", "text/xml"));
        d.set("[Content_Types].xml", content_types_xml(&[], &overrides));
        d.set("word/owner.dat", owner_xml.clone());
        d.set("customXml/item1.xml", "<item/>");
        d.set_doc_rels(r#"<Relationship Id="rOwn" Type="urn:vendor/owner" Target="owner.dat"/>"#);
        d.set("word/_rels/owner.dat.rels", rels_xml(&format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#)));
        validate_bytes(&d.build())
    };

    // 1. Positive control: single XML override -> w:contentPart consumes rC1, package passes.
    let single_xml = build(&[("/word/owner.dat", "application/xml")]);
    assert_eq!(single_xml.verdict, Verdict::Pass, "single XML override with contentPart consumption must Pass: {single_xml:?}");
    assert!(!single_xml.findings.iter().any(|f| f.rule == "CT-MISMATCH"), "{single_xml:?}");

    // 2. Astra's exact shape: mixed XML + binary overrides on owner.dat in BOTH declaration orders
    //    must emit CT-DUP-OVERRIDE ONLY, never a spurious CT-MISMATCH, and match identically.
    let mut mixed_reports = Vec::new();
    for overrides in [
        [("/word/owner.dat", "application/xml"), ("/word/owner.dat", "application/octet-stream")],
        [("/word/owner.dat", "application/octet-stream"), ("/word/owner.dat", "application/xml")],
    ] {
        let r = build(&overrides);
        assert_eq!(r.verdict, Verdict::Fail, "{overrides:?}: {r:?}");
        assert!(r.findings.iter().any(|f| f.rule == "CT-DUP-OVERRIDE"), "{overrides:?}: {r:?}");
        assert!(
            !r.findings.iter().any(|f| f.rule == "CT-MISMATCH"),
            "mixed manifest conflict must not manufacture CT-MISMATCH in order {overrides:?}: {r:?}"
        );
        mixed_reports.push(r);
    }
    assert_eq!(mixed_reports[0], mixed_reports[1], "mixed manifest conflict must produce identical reports in both declaration orders");

    // 3. Negative control: unambiguous single binary override still emits CT-MISMATCH on text/xml target.
    let single_bin = build(&[("/word/owner.dat", "application/octet-stream")]);
    assert!(
        single_bin.findings.iter().any(|f| f.rule == "CT-MISMATCH" && f.part.as_deref() == Some("customXml/item1.xml")),
        "unambiguous binary owner cannot consume w:contentPart and should still emit CT-MISMATCH: {single_bin:?}"
    );
}

#[test]
fn round2_finding4_identical_duplicate_override_keeps_established_grade_and_roles() {
    let settings_xml = format!(r#"<?xml version="1.0"?><!DOCTYPE w:settings [<!ENTITY g "hi">]><w:settings xmlns:w="{W_NS}"/>"#);

    // 1. Astra's exact shape: vendor-linked settings part with TWO identical CT_SETTINGS overrides
    //    draws CT-DUP-OVERRIDE AND keeps XML-DOCTYPE Error/Observed.
    let mut dup_settings = Doc::minimal();
    dup_settings.set("[Content_Types].xml", content_types_xml(&[], &[("/word/s.xml", CT_SETTINGS), ("/word/s.xml", CT_SETTINGS)]));
    dup_settings.set("word/s.xml", settings_xml.clone());
    dup_settings.set_doc_rels(r#"<Relationship Id="rV" Type="urn:vendor/extra" Target="s.xml"/>"#);
    let r_settings = validate_bytes(&dup_settings.build());
    assert_eq!(r_settings.verdict, Verdict::Fail, "{r_settings:?}");
    assert!(r_settings.findings.iter().any(|f| f.rule == "CT-DUP-OVERRIDE"), "{r_settings:?}");
    let f_settings = r_settings.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/s.xml")).unwrap();
    assert_eq!(
        (f_settings.severity, f_settings.evidence),
        (Severity::Error, Evidence::Observed),
        "identical duplicate settings override must keep Error/Observed: {r_settings:?}"
    );

    // 2. Adjacent shape: unlinked glossary with TWO identical CT_GLOSSARY overrides still gains
    //    established-owner checks (header CT-MISMATCH) alongside CT-DUP-OVERRIDE.
    let mut dup_gloss = Doc::minimal();
    dup_gloss.set(
        "[Content_Types].xml",
        content_types_xml(
            &[],
            &[
                ("/word/glossary/document.xml", CT_GLOSSARY),
                ("/word/glossary/document.xml", CT_GLOSSARY),
                ("/word/glossary/header1.xml", "application/xml"),
            ],
        ),
    );
    dup_gloss.set(
        "word/glossary/document.xml",
        format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#),
    );
    dup_gloss.set("word/glossary/header1.xml", format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#));
    dup_gloss
        .set("word/glossary/_rels/document.xml.rels", rels_xml(&format!(r#"<Relationship Id="rH1" Type="{R_NS}/header" Target="header1.xml"/>"#)));
    let r_gloss = validate_bytes(&dup_gloss.build());
    assert!(r_gloss.findings.iter().any(|f| f.rule == "CT-DUP-OVERRIDE"), "{r_gloss:?}");
    assert!(
        r_gloss.findings.iter().any(|f| f.rule == "CT-MISMATCH" && f.part.as_deref() == Some("word/glossary/header1.xml")),
        "identical duplicate glossary override must keep owner header CT-MISMATCH: {r_gloss:?}"
    );

    // 3. Adjacent shape: identical duplicate Default declarations keep the agreed content type.
    let mut dup_def = Doc::minimal();
    dup_def.set("[Content_Types].xml", content_types_xml(&[("sxml", CT_SETTINGS), ("sxml", CT_SETTINGS)], &[]));
    dup_def.set("word/s.sxml", settings_xml);
    dup_def.set_doc_rels(r#"<Relationship Id="rV" Type="urn:vendor/extra" Target="s.sxml"/>"#);
    let r_def = validate_bytes(&dup_def.build());
    assert!(r_def.findings.iter().any(|f| f.rule == "CT-DUP-DEFAULT"), "{r_def:?}");
    let f_def = r_def.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/s.sxml")).unwrap();
    assert_eq!((f_def.severity, f_def.evidence), (Severity::Error, Evidence::Observed), "{r_def:?}");
}

#[test]
fn round2_finding5_empty_unresolved_wrapper_and_unrelated_comment_attrs_do_not_suppress_checks() {
    let w14_ns = "http://schemas.microsoft.com/office/word/2010/wordml";
    let w15_ns = "http://schemas.microsoft.com/office/word/2012/wordml";

    let build = |comments_ext_xml: String| {
        let mut d = Doc::minimal();
        d.set_document(r#"<w:p><w:r><w:commentReference w:id="1"/></w:r></w:p>"#);
        d.add_with_override(
            "word/comments.xml",
            CT_COMMENTS,
            format!(
                r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}" xmlns:w14="{w14_ns}"><w:comment w:id="1"><w:p w14:paraId="00000001"/><w:p w14:paraId="00000002"/></w:comment></w:comments>"#
            ),
        );
        d.add_with_override("word/commentsExtended.xml", CT_COMMENTS_EXT, comments_ext_xml);
        d.set_doc_rels(&format!(
            r#"<Relationship Id="rC" Type="{R_NS}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="http://schemas.microsoft.com/office/2011/relationships/commentsExtended" Target="commentsExtended.xml"/>"#
        ));
        validate_bytes(&d.build())
    };

    // 1. `thread_parent_outside` control: parent and child visible outside a paired empty wrapper
    //    and a self-closing empty wrapper -> Pass, no unresolved-definition note.
    for empty_wrapper in [r#"<x:AlternateContent xmlns:x="&ext;"></x:AlternateContent>"#, r#"<x:AlternateContent xmlns:x="&ext;"/>"#] {
        let r = build(format!(
            r#"<?xml version="1.0"?><!DOCTYPE w15:commentsEx SYSTEM "ext.dtd"><w15:commentsEx xmlns:w15="{w15_ns}">{empty_wrapper}<w15:commentEx w15:paraId="00000001"/><w15:commentEx w15:paraId="00000002" w15:paraIdParent="00000001"/></w15:commentsEx>"#
        ));
        assert_eq!(r.verdict, Verdict::Pass, "empty wrapper `{empty_wrapper}` with visible parent must Pass: {r:?}");
        assert!(!r.coverage_notes.iter().any(|n| n.contains("not resolved")), "{r:?}");
        assert!(!r.findings.iter().any(|f| f.rule == "COMMENTEX-LINK"), "{r:?}");
    }

    // 2. Empty wrapper alongside a genuinely missing parent MUST still emit COMMENTEX-LINK.
    for empty_wrapper in [r#"<x:AlternateContent xmlns:x="&ext;"></x:AlternateContent>"#, r#"<x:AlternateContent xmlns:x="&ext;"/>"#] {
        let r = build(format!(
            r#"<?xml version="1.0"?><!DOCTYPE w15:commentsEx SYSTEM "ext.dtd"><w15:commentsEx xmlns:w15="{w15_ns}">{empty_wrapper}<w15:commentEx w15:paraId="00000002" w15:paraIdParent="99999999"/></w15:commentsEx>"#
        ));
        assert!(
            r.findings.iter().any(|f| f.rule == "COMMENTEX-LINK" && f.message.contains("paraIdParent")),
            "empty wrapper `{empty_wrapper}` must not suppress genuine missing-parent COMMENTEX-LINK: {r:?}"
        );
    }

    // 3. Entity-spelled unrelated attributes (`w15:done` or vendor attribute) on a commentEx whose
    //    `w15:paraId` and `w15:paraIdParent` are literal must NOT suppress genuine missing-parent warning.
    for extra_attr in [r#"w15:done="&d;""#, r#"v:flag="&d;""#] {
        let r = build(format!(
            r#"<?xml version="1.0"?><!DOCTYPE w15:commentsEx [<!ENTITY d "1">]><w15:commentsEx xmlns:w15="{w15_ns}" xmlns:v="urn:vendor"><w15:commentEx w15:paraId="00000002" w15:paraIdParent="99999999" {extra_attr}/></w15:commentsEx>"#
        ));
        assert!(
            r.findings.iter().any(|f| f.rule == "COMMENTEX-LINK" && f.message.contains("paraIdParent")),
            "unrelated attribute `{extra_attr}` must not suppress genuine missing-parent COMMENTEX-LINK: {r:?}"
        );
    }

    // 4. Positive control: entity-spelled `w15:paraId` on the parent still withholds missing-parent warning.
    let entity_parent = build(format!(
        r#"<?xml version="1.0"?><!DOCTYPE w15:commentsEx SYSTEM "ext.dtd"><w15:commentsEx xmlns:w15="{w15_ns}"><w15:commentEx w15:paraId="&p;"/><w15:commentEx w15:paraId="00000002" w15:paraIdParent="00000001"/></w15:commentsEx>"#
    ));
    assert_eq!(entity_parent.verdict, Verdict::Incomplete, "{entity_parent:?}");
    assert!(!entity_parent.findings.iter().any(|f| f.rule == "COMMENTEX-LINK"), "{entity_parent:?}");
    assert!(entity_parent.coverage_notes.iter().any(|n| n.contains("commentEx definition absence was not checked")), "{entity_parent:?}");
}

#[test]
fn round2_finding6_foreign_namespace_style_with_entity_attr_does_not_suppress_ref_style() {
    let w15_ns = "http://schemas.microsoft.com/office/word/2012/wordml";
    let w16cid_ns = "http://schemas.microsoft.com/office/word/2016/wordml/cid";

    let build = |styles_inner: &str| {
        let mut d = Doc::minimal();
        d.set_document(r#"<w:p><w:pPr><w:pStyle w:val="Missing"/></w:pPr></w:p>"#);
        d.set_doc_rels(&format!(r#"<Relationship Id="rSt" Type="{R_NS}/styles" Target="styles.xml"/>"#));
        d.add_with_override(
            "word/styles.xml",
            CT_STYLES,
            format!(
                r#"<?xml version="1.0"?><!DOCTYPE w:styles [<!ENTITY e "x">]><w:styles xmlns:w="{W_NS}" xmlns:w15="{w15_ns}" xmlns:w16cid="{w16cid_ns}">{styles_inner}</w:styles>"#
            ),
        );
        validate_bytes(&d.build())
    };

    // 1. Astra's exact shapes: foreign `w15:style` and `w16cid:style` with entity-spelled
    //    attributes cannot define a WordprocessingML style and must NOT suppress REF-STYLE.
    for foreign in [
        r#"<w15:style w15:foo="&e;"/>"#,
        r#"<w15:style w15:styleId="&e;"/>"#,
        r#"<w16cid:style w16cid:paraId="&e;"/>"#,
        r#"<w:style w:type="paragraph" w:styleId="A" w:customStyle="&e;"/>"#,
    ] {
        let r = build(foreign);
        assert!(r.findings.iter().any(|f| f.rule == "REF-STYLE"), "foreign or unconsumed attribute `{foreign}` must not suppress REF-STYLE: {r:?}");
        assert!(
            !r.coverage_notes.iter().any(|n| n.contains("style-reference absence was not checked")),
            "unexpected style-unresolved note for `{foreign}`: {r:?}"
        );
    }

    // 2. Positive control: genuine `w:style` with entity-spelled `w:styleId` still withholds REF-STYLE.
    let real_entity_style = build(r#"<w:style w:type="paragraph" w:styleId="&e;"/>"#);
    assert!(!real_entity_style.findings.iter().any(|f| f.rule == "REF-STYLE"), "{real_entity_style:?}");
    assert!(real_entity_style.coverage_notes.iter().any(|n| n.contains("style-reference absence was not checked")), "{real_entity_style:?}");
}

// These packages are generated here from synthetic XML and ZIP records.
fn with_zip_twins(doc: &Doc, twins: [(&str, &[u8]); 2], reverse: bool) -> wordcraft_validate::Report {
    let mut records: Vec<_> = doc.entries.iter().map(|(name, body)| raw_zip::Record::new(name.as_bytes(), 0, body.as_slice())).collect();
    let order = if reverse { [1, 0] } else { [0, 1] };
    records.extend(order.map(|i| raw_zip::Record::new(twins[i].0, 0, twins[i].1)));
    validate_bytes(&raw_zip::build(&records))
}

fn custom_xml_grade(report: &wordcraft_validate::Report) -> (Severity, Evidence) {
    let finding = report.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    (finding.severity, finding.evidence)
}

fn custom_xml_item() -> Doc {
    let mut doc = Doc::minimal();
    doc.add_with_override("customXml/item1.xml", "application/xml", "<!DOCTYPE item [<!ENTITY g 'hi'>]><item/>");
    doc
}

#[test]
fn round3_case_variant_rels_twins_withhold_grade_in_both_orders() {
    let selects = rels_xml(&format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#));
    let empty = rels_xml("");
    for (lower, upper) in
        [("word/_rels/document.xml.rels", "word/_rels/DOCUMENT.xml.rels"), ("word/_rels/owner.xml.rels", "word/_rels/OWNER.xml.rels")]
    {
        let mut doc = custom_xml_item();
        doc.remove(lower);
        if lower.contains("owner") {
            doc.add_with_override("word/owner.xml", "application/xml", "<owner/>");
            doc.set_doc_rels(r#"<Relationship Id="rOwn" Type="urn:vendor/owner" Target="owner.xml"/>"#);
        }
        let twins = [(lower, selects.as_slice()), (upper, empty.as_slice())];
        let forward = with_zip_twins(&doc, twins, false);
        let reverse = with_zip_twins(&doc, twins, true);
        assert_eq!(custom_xml_grade(&forward), custom_xml_grade(&reverse), "{lower}: ZIP order decided the grade");
        assert_eq!(custom_xml_grade(&forward), (Severity::Warning, Evidence::ByConstruction), "{lower}: {forward:?}");
    }
}

fn grade_with_relationship_id(id: &str, via_owner: bool) -> (Severity, Evidence) {
    let mut doc = custom_xml_item();
    if via_owner {
        doc.add_with_override("word/owner.xml", "application/xml", "<owner/>");
        doc.set_doc_rels(&format!(r#"<Relationship Id="{id}" Type="urn:vendor/owner" Target="owner.xml"/>"#));
        doc.set(
            "word/_rels/owner.xml.rels",
            rels_xml(&format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#)),
        );
    } else {
        doc.set_doc_rels(&format!(r#"<Relationship Id="{id}" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#));
    }
    custom_xml_grade(&validate_bytes(&doc.build()))
}

#[test]
fn round3_padded_relationship_id_still_confers_grade() {
    for via_owner in [false, true] {
        for id in [" r1 ", "&#x9;_edge&#xA;&#xD;", "é2"] {
            assert_eq!(grade_with_relationship_id(id, via_owner), (Severity::Error, Evidence::Observed), "{id}, via owner: {via_owner}");
        }
    }
}

#[test]
fn round3_non_ncname_relationship_ids_confer_nothing() {
    let grades: Vec<_> = [false, true]
        .into_iter()
        .flat_map(|via_owner| ["1edge", "w:edge", "r  1", "&#xA0;r1"].map(|id| (id, via_owner, grade_with_relationship_id(id, via_owner))))
        .filter(|(_, _, grade)| *grade != (Severity::Warning, Evidence::ByConstruction))
        .collect();
    assert!(grades.is_empty(), "invalid IDs conferred a grade: {grades:?}");
}

fn round3_comment_thread(doctype: &str, inner: &str) -> wordcraft_validate::Report {
    let mut doc = Doc::minimal();
    doc.set_document(r#"<w:p><w:r><w:commentReference w:id="1"/></w:r></w:p>"#);
    doc.add_with_override(
        "word/comments.xml",
        CT_COMMENTS,
        format!(
            r#"<w:comments xmlns:w="{W_NS}" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml"><w:comment w:id="1"><w:p w14:paraId="00000001"/><w:p w14:paraId="00000002"/></w:comment></w:comments>"#
        ),
    );
    doc.add_with_override(
        "word/commentsExtended.xml",
        CT_COMMENTS_EXT,
        format!(r#"{doctype}<w15:commentsEx xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml">{inner}</w15:commentsEx>"#),
    );
    doc.set_doc_rels(&format!(
        r#"<Relationship Id="rC" Type="{R_NS}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="http://schemas.microsoft.com/office/2011/relationships/commentsExtended" Target="commentsExtended.xml"/>"#
    ));
    validate_bytes(&doc.build())
}

#[test]
fn round3_entity_event_withholds_comment_parent_absence() {
    let dtd = r#"<!DOCTYPE w15:commentsEx [<!ELEMENT w15:commentsEx ANY><!ENTITY ext 'urn:foreign'><!ENTITY parent '<w15:commentEx w15:paraId="00000001"/>'>]>"#;
    let child = r#"<w15:commentEx w15:paraId="00000002" w15:paraIdParent="00000001"/>"#;
    for parent in [r#"<x:AlternateContent xmlns:x="&ext;">&parent;</x:AlternateContent>"#, "&parent;"] {
        let report = round3_comment_thread(dtd, &format!("{parent}{child}"));
        assert!(!report.findings.iter().any(|f| f.rule == "COMMENTEX-LINK"), "{parent}: {report:?}");
        assert_eq!(report.verdict, Verdict::Incomplete, "{parent}: {report:?}");
    }
}

#[test]
fn round3_entity_event_withholds_style_absence() {
    for style in [r#"<x:AlternateContent xmlns:x="&ext;">&style;</x:AlternateContent>"#, "&style;"] {
        let mut doc = Doc::minimal();
        doc.set_document(r#"<w:p><w:pPr><w:pStyle w:val="Present"/></w:pPr></w:p>"#);
        doc.set_doc_rels(&format!(r#"<Relationship Id="rSt" Type="{R_NS}/styles" Target="styles.xml"/>"#));
        doc.add_with_override(
            "word/styles.xml",
            CT_STYLES,
            format!(
                r#"<!DOCTYPE w:styles [<!ELEMENT w:styles ANY><!ENTITY ext 'urn:foreign'><!ENTITY style '<w:style w:type="paragraph" w:styleId="Present"/>'>]><w:styles xmlns:w="{W_NS}">{style}</w:styles>"#
            ),
        );
        let report = validate_bytes(&doc.build());
        assert!(!report.findings.iter().any(|f| f.rule == "REF-STYLE"), "{style}: {report:?}");
        assert_eq!(report.verdict, Verdict::Incomplete, "{style}: {report:?}");
    }
}

#[test]
fn round3_unread_parent_without_para_id_does_not_hide_independent_warning() {
    let child = r#"<w15:commentEx w15:paraId="00000002" w15:paraIdParent="99999999"/>"#;
    let dtd = r#"<!DOCTYPE w15:commentsEx [<!ENTITY parent '00000001'>]>"#;
    for parent in ["00000001", "&parent;"] {
        let report = round3_comment_thread(dtd, &format!(r#"{child}<w15:commentEx w15:paraIdParent="{parent}"/>"#));
        assert!(report.findings.iter().any(|f| f.rule == "COMMENTEX-LINK" && f.message.contains("paraIdParent")), "{parent}: {report:?}");
    }
}

#[test]
fn round4_unread_comment_parent_preserves_independent_warning() {
    let dtd = r#"<!DOCTYPE w15:commentsEx SYSTEM "absent.dtd">"#;
    let child = r#"<w15:commentEx w15:paraId="00000002" w15:paraIdParent="DEADBEEF"/>"#;
    let base = round3_comment_thread(dtd, &format!(r#"<w15:commentEx w15:paraId="00000001"/>{child}"#));
    let unread = round3_comment_thread(dtd, &format!(r#"<w15:commentEx w15:paraId="00000001" w15:paraIdParent="&unknown;"/>{child}"#));
    assert_eq!(unread.verdict, Verdict::Incomplete, "{unread:?}");
    let thread_findings = |report: wordcraft_validate::Report| report.findings.into_iter().filter(|f| f.rule == "COMMENTEX-LINK").collect::<Vec<_>>();
    let expected = thread_findings(base);
    assert_eq!(expected.len(), 1, "{expected:?}");
    assert_eq!(expected[0].severity, Severity::Warning);
    assert!(expected[0].message.contains("paraId 00000002 has paraIdParent DEADBEEF"), "{expected:?}");
    assert_eq!(thread_findings(unread), expected);
}

#[test]
fn round4_internal_comment_parent_entity_preserves_full_report() {
    let child = r#"<w15:commentEx w15:paraId="00000002" w15:paraIdParent="DEADBEEF"/>"#;
    for parent in ["00000002", "FEEDFACE"] {
        let dtd = format!(r#"<!DOCTYPE w15:commentsEx [<!ENTITY parent '{parent}'>]>"#);
        let report = |value| round3_comment_thread(&dtd, &format!(r#"<w15:commentEx w15:paraId="00000001" w15:paraIdParent="{value}"/>{child}"#));
        assert_eq!(report("&parent;"), report(parent), "parent {parent}");
    }
}

#[test]
fn round3_duplicate_owner_bodies_withhold_ct_mismatch_in_both_orders() {
    let mut doc = Doc::minimal();
    doc.add_with_override("word/own.bin", "application/xml", "");
    doc.remove("word/own.bin");
    doc.add_with_override("customXml/item1.xml", "text/xml", "<item/>");
    doc.set_doc_rels(r#"<Relationship Id="rOwn" Type="urn:vendor/owner" Target="own.bin"/>"#);
    doc.set("word/_rels/own.bin.rels", rels_xml(&format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#)));
    let consumes = format!(r#"<w:document {NS}><w:body><w:contentPart r:id="rC"/></w:body></w:document>"#);
    let empty = format!(r#"<w:document {NS}><w:body/></w:document>"#);
    let twins = [("word/own.bin", consumes.as_bytes()), ("word/own.bin", empty.as_bytes())];
    let mismatch = |report: &wordcraft_validate::Report| report.findings.iter().any(|f| f.rule == "CT-MISMATCH");
    let forward = with_zip_twins(&doc, twins, false);
    let reverse = with_zip_twins(&doc, twins, true);
    assert_eq!(mismatch(&forward), mismatch(&reverse), "ZIP order decided target CT-MISMATCH");
    assert!(!mismatch(&forward), "{forward:?}");
}

#[test]
fn round3_manifest_twins_withhold_type_in_both_orders() {
    let mut doc = Doc::minimal();
    doc.set_doc_rels(r#"<Relationship Id="rV" Type="urn:vendor/settings" Target="settings.xml"/>"#);
    doc.set("word/settings.xml", format!(r#"<!DOCTYPE w:settings [<!ENTITY g "hi">]><w:settings xmlns:w="{W_NS}"/>"#));
    let typed = content_types_xml(&[], &[("/word/settings.xml", CT_SETTINGS)]);
    let generic = content_types_xml(&[], &[("/word/settings.xml", "application/xml")]);
    doc.set("[Content_Types].xml", typed.clone());
    let established = validate_bytes(&doc.build());
    assert!(established.findings.iter().any(|f| f.rule == "XML-DOCTYPE" && f.evidence == Evidence::Observed), "{established:?}");
    doc.remove("[Content_Types].xml");
    for alias in ["[Content_Types].xml", "[content_types].xml", "/[Content_Types].xml"] {
        let twins = [("[Content_Types].xml", typed.as_slice()), (alias, generic.as_slice())];
        let forward = with_zip_twins(&doc, twins, false);
        let reverse = with_zip_twins(&doc, twins, true);
        assert_eq!(forward, reverse, "{alias}: ZIP order changed the report");
        assert!(!forward.findings.iter().any(|f| f.rule == "XML-DOCTYPE" && f.evidence == Evidence::Observed), "{alias}: {forward:?}");
    }
}

#[test]
fn round3_target_twins_withhold_body_findings_and_type_pairing() {
    let mut doc = Doc::minimal();
    doc.set_doc_rels(&format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="../customXml/item.xml"/>"#));
    let declaration = b"<!DOCTYPE item [<!ENTITY g 'hi'>]><item/>";
    let clean = b"<item/>";
    doc.add_with_override("customXml/item.xml", "text/xml", declaration.to_vec());
    let unique = validate_bytes(&doc.build());
    for rule in ["CT-MISMATCH", "XML-DOCTYPE"] {
        assert!(unique.findings.iter().any(|f| f.rule == rule && f.part.as_deref() == Some("customXml/item.xml")), "{unique:?}");
    }
    doc.remove("customXml/item.xml");
    for alias in ["customXml/item.xml", "customXml/ITEM.xml", "/customXml/item.xml"] {
        let twins = [("customXml/item.xml", declaration.as_slice()), (alias, clean.as_slice())];
        let forward = with_zip_twins(&doc, twins, false);
        let reverse = with_zip_twins(&doc, twins, true);
        assert_eq!(forward, reverse, "{alias}: ZIP order changed the report");
        assert!(!forward.findings.iter().any(|f| matches!(f.rule, "CT-MISMATCH" | "XML-DOCTYPE")), "{alias}: {forward:?}");
    }
}

#[test]
fn round3_main_twins_keep_independent_supporting_declarations() {
    let mut doc = Doc::minimal();
    doc.add_with_override(
        "word/footnotes.xml",
        CT_FOOTNOTES,
        format!(r#"<w:footnotes {NS}><w:footnote w:id="0" w:type="separator"><w:p/></w:footnote></w:footnotes>"#),
    );
    doc.set_doc_rels(&format!(r#"<Relationship Id="rF" Type="{R_NS}/footnotes" Target="footnotes.xml"/>"#));
    doc.remove("word/document.xml");
    let valid = document_xml(r#"<w:p><w:hyperlink r:id="rMissing"/></w:p>"#);
    let malformed = format!(r#"<w:document {NS}><w:body><w:p>"#);
    let twins = [("word/document.xml", valid.as_slice()), ("word/Document.xml", malformed.as_bytes())];
    let forward = with_zip_twins(&doc, twins, false);
    let reverse = with_zip_twins(&doc, twins, true);
    assert_eq!(forward, reverse);
    assert!(!forward.findings.iter().any(|f| matches!(f.rule, "XML-MALFORMED" | "REL-REF-MISSING")), "{forward:?}");
    assert!(forward.findings.iter().any(|f| f.rule == "NOTE-PR-LISTING" && f.part.as_deref() == Some("word/footnotes.xml")), "{forward:?}");
}
