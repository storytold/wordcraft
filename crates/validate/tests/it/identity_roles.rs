//! Regression tests for #8181: roles conferred and checks suppressed without established identity.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::{
    CT_CHART, CT_COMMENTS, CT_COMMENTS_EXT, CT_COMMENTS_IDS, CT_ENDNOTES, CT_FONT_TABLE, CT_FOOTER, CT_FOOTNOTES, CT_GLOSSARY, CT_HEADER, CT_MAIN,
    CT_NUMBERING, CT_PEOPLE, CT_SETTINGS, CT_STYLES, Doc, NS, rels_xml,
};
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
