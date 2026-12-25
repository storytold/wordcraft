//! Regression tests for #8244 Cases 1–2: DOCTYPE measured-adverse grading is gated on
//! part establishment/ownership (consumption-scoped per #9197).

use std::io::{Cursor, Write};

use crate::common::{
    CT_CHART, CT_COMMENTS, CT_COMMENTS_EXT, CT_COMMENTS_IDS, CT_ENDNOTES, CT_FONT_TABLE, CT_FOOTER, CT_FOOTNOTES, CT_GLOSSARY, CT_HEADER,
    CT_NUMBERING, CT_PEOPLE, CT_SETTINGS, CT_STYLES, Doc, NS, content_types_xml, document_xml, package_rels_xml, rels_xml, replace_all,
};
use wordcraft_validate::{Evidence, Severity, Verdict, validate_bytes};
use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const STRICT_OFFICE_DOC: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument";
const ENTRY_LIMIT: usize = 20_000;

fn stored_zip(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for (name, data) in entries {
        w.start_file(name.as_str(), opts).expect("start file");
        w.write_all(data).expect("write file");
    }
    w.finish().expect("finish zip").into_inner()
}

fn push_bin_fillers(entries: &mut Vec<(String, Vec<u8>)>, count: usize) {
    entries.reserve(count);
    for i in 0..count {
        entries.push((format!("pad/f{i:05}.bin"), Vec::new()));
    }
}

#[test]
fn case1_orphan_role_typed_parts_do_not_receive_measured_doctype_grade() {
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
        // Unreferenced orphan typed with a role content type must NOT receive a measured-adverse Error.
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
            "{part}: orphan must stay Warning/ByConstruction: {report:?}"
        );
        assert!(
            !finding.message.contains("see corpus/EVIDENCE.md"),
            "{part}: unestablished orphan must use plain XML_DOCTYPE_UNMEASURED message: {finding:?}"
        );

        // Positive control: the same part reached from the main document's relationships DOES get Error/ByConstruction.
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
            (Severity::Error, Evidence::ByConstruction),
            "{part}: reached part should keep Error/ByConstruction: {reached_report:?}"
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
        "orphan .rels must not confer measured-adverse grade: {orphan_report:?}"
    );
    assert!(
        !orphan_f.message.contains("see corpus/EVIDENCE.md"),
        "orphan-selected customXml item must use plain XML_DOCTYPE_UNMEASURED message: {orphan_f:?}"
    );

    // Positive control: real main-owner relationship selects customXml/item1.xml -> Fail / Error / ByConstruction.
    let mut reached = Doc::minimal();
    reached.add_with_override("customXml/item1.xml", "application/xml", item_xml);
    reached.set_doc_rels(&custom_rel);
    let reached_report = validate_bytes(&reached.build());
    assert_eq!(reached_report.verdict, Verdict::Fail, "{reached_report:?}");
    let reached_f = reached_report.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((reached_f.severity, reached_f.evidence), (Severity::Error, Evidence::ByConstruction));
}

#[test]
fn adjacent_other_measured_part_types_stay_warning_when_unreferenced_and_error_when_reached() {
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
        assert_eq!(reached_report.verdict, Verdict::Fail, "reached {part}: {reached_report:?}");
        let rf = reached_report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part))
            .unwrap_or_else(|| panic!("reached {part} ({ct}): {reached_report:?}"));
        assert_eq!((rf.severity, rf.evidence), (Severity::Error, Evidence::ByConstruction), "reached {part}: {reached_report:?}");
    }

    // Content-type identity is case-insensitive (#8182): an uppercase +XML settings orphan is XML-classified
    // exactly like its lowercase spelling (Warning/ByConstruction, Pass); reached grades Error/ByConstruction.
    let upper_ct = "application/vnd.openxmlformats-officedocument.Wordprocessingml.Settings+XML";
    let settings_xml = format!(r#"{}<w:settings xmlns:w="{W_NS}"/>"#, dtd("w:settings"));
    let mut upper_orphan = Doc::minimal();
    upper_orphan.add_with_override("word/settings.xml", upper_ct, settings_xml.clone());
    let uor = validate_bytes(&upper_orphan.build());
    assert_eq!(uor.verdict, Verdict::Pass, "{uor:?}");
    let uorf = uor
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/settings.xml"))
        .unwrap_or_else(|| panic!("uppercase +XML orphan must be XML-classified like its lowercase spelling: {uor:?}"));
    assert_eq!((uorf.severity, uorf.evidence), (Severity::Warning, Evidence::ByConstruction), "{uor:?}");
    let mut upper_reached = Doc::minimal();
    upper_reached.add_with_override("word/settings.xml", upper_ct, settings_xml);
    upper_reached.set_doc_rels(&format!(r#"<Relationship Id="r1" Type="{R_NS}/settings" Target="settings.xml"/>"#));
    let urr = validate_bytes(&upper_reached.build());
    assert_eq!(urr.verdict, Verdict::Fail, "{urr:?}");
    let urf = urr.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/settings.xml")).unwrap();
    assert_eq!((urf.severity, urf.evidence), (Severity::Error, Evidence::ByConstruction), "{urr:?}");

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
        assert_eq!(report.verdict, Verdict::Pass, "orphan {part}: {report:?}");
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
        assert_eq!(reached_report.verdict, Verdict::Fail, "reached {part}: {reached_report:?}");
        let rf = reached_report.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part)).unwrap();
        assert_eq!((rf.severity, rf.evidence), (Severity::Error, Evidence::ByConstruction), "reached {part}: {reached_report:?}");
    }

    // Multi-hop package-root part: _rels/.rels -> taskpanes.xml -> webextension1.xml.
    let webext_xml =
        format!(r#"{}<we:webextension xmlns:we="http://schemas.microsoft.com/office/webextensions/webextension/2010/11"/>"#, dtd("we:webextension"));
    let webext_ct = "application/vnd.ms-office.webextension+xml";
    let mut orphan_we = Doc::minimal();
    orphan_we.add_with_override("word/webextensions/webextension1.xml", webext_ct, webext_xml.clone());
    let orphan_we_report = validate_bytes(&orphan_we.build());
    assert_eq!(orphan_we_report.verdict, Verdict::Pass, "{orphan_we_report:?}");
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
    assert_eq!(reached_we_report.verdict, Verdict::Fail, "{reached_we_report:?}");
    let rf = reached_we_report
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/webextensions/webextension1.xml"))
        .unwrap();
    assert_eq!((rf.severity, rf.evidence), (Severity::Error, Evidence::ByConstruction), "{reached_we_report:?}");
}

#[test]
fn custom_xml_item_rels_doctype_is_gated_on_owner_establishment() {
    let item_xml = r#"<?xml version="1.0"?><item/>"#;
    let rels_doctype = r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ENTITY g "hi">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#;
    let custom_rel = format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#);

    // Selected ONLY by an orphan .rels (word/_rels/unreached.xml.rels): customXml/_rels/item1.xml.rels
    // must be gated to Warning/ByConstruction and must not Fail.
    let mut orphan = Doc::minimal();
    orphan.add_with_override("customXml/item1.xml", "application/xml", item_xml);
    orphan.set("customXml/_rels/item1.xml.rels", rels_doctype);
    orphan.set("word/_rels/unreached.xml.rels", rels_xml(&custom_rel));
    let orphan_report = validate_bytes(&orphan.build());
    assert_eq!(orphan_report.verdict, Verdict::Pass, "orphan-selected customXml item rels must not Fail: {orphan_report:?}");
    let orphan_f = orphan_report
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/_rels/item1.xml.rels"))
        .unwrap_or_else(|| panic!("expected XML-DOCTYPE on customXml/_rels/item1.xml.rels: {orphan_report:?}"));
    assert_eq!((orphan_f.severity, orphan_f.evidence), (Severity::Warning, Evidence::ByConstruction), "{orphan_report:?}");
    assert!(!orphan_f.message.contains("see corpus/EVIDENCE.md"), "{orphan_f:?}");

    // Positive control: customXml/item1.xml reached via established document rels -> Fail / Error / ByConstruction.
    let mut reached = Doc::minimal();
    reached.add_with_override("customXml/item1.xml", "application/xml", item_xml);
    reached.set("customXml/_rels/item1.xml.rels", rels_doctype);
    reached.set_doc_rels(&custom_rel);
    let reached_report = validate_bytes(&reached.build());
    assert_eq!(reached_report.verdict, Verdict::Fail, "reached customXml item rels should Fail: {reached_report:?}");
    let reached_f = reached_report
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/_rels/item1.xml.rels"))
        .unwrap_or_else(|| panic!("expected reached XML-DOCTYPE on customXml/_rels/item1.xml.rels: {reached_report:?}"));
    assert_eq!((reached_f.severity, reached_f.evidence), (Severity::Error, Evidence::ByConstruction), "{reached_report:?}");
}

#[test]
fn main_document_doctype_grading_unchanged() {
    let mut doc = Doc::minimal();
    doc.set(
        "word/document.xml",
        format!(r#"<?xml version="1.0"?><!DOCTYPE w:document [<!ENTITY g "hi">]><w:document {NS}><w:body><w:p/></w:body></w:document>"#),
    );
    let report = validate_bytes(&doc.build());
    assert_eq!(report.verdict, Verdict::Fail, "main document DOCTYPE must Fail: {report:?}");
    let f = report
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/document.xml"))
        .unwrap_or_else(|| panic!("expected XML-DOCTYPE on word/document.xml: {report:?}"));
    assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::ByConstruction), "{report:?}");
    assert!(f.message.contains("see corpus/EVIDENCE.md"), "{f:?}");
}

#[test]
fn main_rels_doctype_stays_established_for_encoded_root_target() {
    // A root officeDocument target `/%2Fword/document.xml` percent-decodes
    // during resolution to a leading-slash spelling (`/word/document.xml`) in
    // pkg.reachable, while the loader resolves the main part as `word/document.xml`.
    // The main document's relationships part must stay established, so its
    // internal-entity DOCTYPE keeps the measured-adverse Error grade.
    let rels_doctype = r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ENTITY g "hi">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#;
    let root_rels = |target: &str| rels_xml(&format!(r#"<Relationship Id="rId1" Type="{R_NS}/officeDocument" Target="{target}"/>"#));
    let build = |target: &str| {
        let mut doc = Doc::minimal();
        doc.set("_rels/.rels", root_rels(target));
        doc.set("word/_rels/document.xml.rels", rels_doctype);
        validate_bytes(&doc.build())
    };
    let finding_of = |report: &wordcraft_validate::Report| {
        report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/_rels/document.xml.rels"))
            .unwrap_or_else(|| panic!("expected XML-DOCTYPE on word/_rels/document.xml.rels: {report:?}"))
            .clone()
    };

    // Ordinary spellings (controls): plain and leading-slash targets grade Error.
    for target in ["word/document.xml", "/word/document.xml"] {
        let report = build(target);
        assert_eq!(report.verdict, Verdict::Fail, "control {target}: {report:?}");
        let f = finding_of(&report);
        assert_eq!(
            (f.severity, f.evidence),
            (Severity::Error, Evidence::ByConstruction),
            "control {target} must keep Error/ByConstruction: {report:?}"
        );
        assert!(f.message.contains("see corpus/EVIDENCE.md"), "control {target}: {f:?}");
    }

    // Encoded spelling: same package, only the root target is percent-encoded.
    let report = build("/%2Fword/document.xml");
    assert_eq!(report.verdict, Verdict::Fail, "encoded target must Fail: {report:?}");
    let f = finding_of(&report);
    assert_eq!(
        (f.severity, f.evidence),
        (Severity::Error, Evidence::ByConstruction),
        "encoded target must keep the resolved main's rels established (Error/ByConstruction): {report:?}"
    );
    assert!(f.message.contains("see corpus/EVIDENCE.md"), "encoded target: {f:?}");
}

fn doctype_finding(report: &wordcraft_validate::Report, part: &str) -> wordcraft_validate::Finding {
    report
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part))
        .unwrap_or_else(|| panic!("expected XML-DOCTYPE on {part}: {report:?}"))
        .clone()
}

fn header_with_doctype() -> String {
    format!(r#"<?xml version="1.0"?><!DOCTYPE w:hdr [<!ENTITY g "hi">]><w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#)
}

#[test]
fn encoded_leading_slash_target_keeps_the_measured_grade_of_the_part_and_its_rels() {
    let rels_doctype = r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ENTITY g "hi">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#;
    for target in ["header1.xml", "/%2Fword/header1.xml"] {
        let mut doc = Doc::minimal();
        doc.add_with_override("word/header1.xml", CT_HEADER, header_with_doctype());
        doc.set("word/_rels/header1.xml.rels", rels_doctype);
        doc.set_doc_rels(&format!(r#"<Relationship Id="r1" Type="{R_NS}/header" Target="{target}"/>"#));
        let report = validate_bytes(&doc.build());
        assert_eq!(report.verdict, Verdict::Fail, "{target}: {report:?}");
        for part in ["word/header1.xml", "word/_rels/header1.xml.rels"] {
            let f = doctype_finding(&report, part);
            assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::ByConstruction), "{target} {part}: {report:?}");
            assert!(f.message.contains("see corpus/EVIDENCE.md"), "{target} {part}: {f:?}");
        }
    }
}

#[test]
fn encoded_leading_slash_custom_xml_target_agrees_with_relative_spelling() {
    // Leading-slash normalization in `established_custom_xml_targets` aligns `/%2FcustomXml/item1.xml`
    // (percent-decoded to `/customXml/item1.xml`) with `../customXml/item1.xml`, matching
    // `part_reached` for both the custom-XML item and its sidecar relationships part.
    let item_doctype = r#"<?xml version="1.0"?><!DOCTYPE item [<!ENTITY g "hi">]><item/>"#;
    let rels_doctype = r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ENTITY g "hi">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#;

    let mut outcomes = Vec::new();
    for target in ["../customXml/item1.xml", "/%2FcustomXml/item1.xml"] {
        let mut doc = Doc::minimal();
        doc.add_with_override("customXml/item1.xml", "application/xml", item_doctype);
        doc.set("customXml/_rels/item1.xml.rels", rels_doctype);
        doc.set_doc_rels(&format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="{target}"/>"#));
        let report = validate_bytes(&doc.build());
        assert_eq!(report.verdict, Verdict::Fail, "{target}: {report:?}");
        let item_f = doctype_finding(&report, "customXml/item1.xml");
        let rels_f = doctype_finding(&report, "customXml/_rels/item1.xml.rels");
        for (part, f) in [("customXml/item1.xml", &item_f), ("customXml/_rels/item1.xml.rels", &rels_f)] {
            assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::ByConstruction), "{target} {part}: {report:?}");
            assert!(f.message.contains("see corpus/EVIDENCE.md"), "{target} {part}: {f:?}");
        }
        outcomes.push((report.verdict, (item_f.severity, item_f.evidence), (rels_f.severity, rels_f.evidence)));
    }
    assert_eq!(outcomes[0], outcomes[1], "ordinary relative and encoded-leading-slash spellings must agree");

    // Control: the same encoded-leading-slash target from an unreached orphan sidecar still
    // stays Warning / ByConstruction / Pass (owner-establishment policy unchanged).
    let mut orphan = Doc::minimal();
    orphan.add_with_override("customXml/item1.xml", "application/xml", item_doctype);
    orphan.set("customXml/_rels/item1.xml.rels", rels_doctype);
    orphan.set(
        "word/_rels/unreached.xml.rels",
        rels_xml(&format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="/%2FcustomXml/item1.xml"/>"#)),
    );
    let orphan_report = validate_bytes(&orphan.build());
    assert_eq!(orphan_report.verdict, Verdict::Pass, "orphan encoded customXml target must not Fail: {orphan_report:?}");
    for part in ["customXml/item1.xml", "customXml/_rels/item1.xml.rels"] {
        let f = doctype_finding(&orphan_report, part);
        assert_eq!((f.severity, f.evidence), (Severity::Warning, Evidence::ByConstruction), "orphan {part}: {orphan_report:?}");
        assert!(!f.message.contains("see corpus/EVIDENCE.md"), "orphan {part}: {f:?}");
    }
}

#[test]
fn incomplete_relationship_discovery_keeps_the_measured_grade() {
    // A mismatched end tag leaves the document relationships only partly read, so the header
    // relationship after it is unseen: the header is not proven unreached.
    let mut doc = Doc::minimal();
    doc.add_with_override("word/header1.xml", CT_HEADER, header_with_doctype());
    doc.set_doc_rels(&format!(r#"</bad><Relationship Id="r1" Type="{R_NS}/header" Target="header1.xml"/>"#));
    let report = validate_bytes(&doc.build());
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    let f = doctype_finding(&report, "word/header1.xml");
    assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::ByConstruction), "{report:?}");

    // A malformed element name swallows the header relationship without marking the part incomplete;
    // the part is still not a well-formed inventory, so the header is not proven unreached.
    let mut swallowed = Doc::minimal();
    swallowed.add_with_override("word/header1.xml", CT_HEADER, header_with_doctype());
    swallowed.set_doc_rels(&format!(r#"<<<bad<Relationship Id="r1" Type="{R_NS}/header" Target="header1.xml"/>"#));
    let swallowed_report = validate_bytes(&swallowed.build());
    assert_eq!(swallowed_report.verdict, Verdict::Fail, "{swallowed_report:?}");
    let f = doctype_finding(&swallowed_report, "word/header1.xml");
    assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::ByConstruction), "{swallowed_report:?}");

    // Control: the same package with complete discovery and no relationship stays unestablished.
    let mut orphan = Doc::minimal();
    orphan.add_with_override("word/header1.xml", CT_HEADER, header_with_doctype());
    let orphan_report = validate_bytes(&orphan.build());
    assert_eq!(orphan_report.verdict, Verdict::Pass, "{orphan_report:?}");
    assert_eq!(doctype_finding(&orphan_report, "word/header1.xml").severity, Severity::Warning);
}

#[test]
fn orphan_rels_cannot_opt_a_part_into_media_magic() {
    let not_png = b"this is not a png file at all".to_vec();
    let image_rel = format!(r#"<Relationship Id="rI" Type="{R_NS}/image" Target="other/pic.png"/>"#);
    let media_magic_on_pic = |report: &wordcraft_validate::Report| {
        report.findings.iter().any(|f| f.rule == "MEDIA-MAGIC" && f.part.as_deref() == Some("word/other/pic.png"))
    };
    let build = |orphan: bool| {
        let mut doc = Doc::minimal();
        doc.set("[Content_Types].xml", crate::common::content_types_xml(&[("png", "image/png")], &[]));
        doc.set("word/other/pic.png", not_png.clone());
        if orphan {
            doc.set("word/_rels/unreached.xml.rels", rels_xml(&image_rel));
        } else {
            doc.set_doc_rels(&image_rel);
        }
        validate_bytes(&doc.build())
    };

    // Positive control: an image relationship of the main document selects a part outside word/media/.
    let reached = build(false);
    assert!(media_magic_on_pic(&reached), "{reached:?}");
    // A relationships part whose owner is not in the package confers nothing.
    let orphan = build(true);
    assert!(!media_magic_on_pic(&orphan), "{orphan:?}");
}

#[test]
fn orphan_rels_cannot_confer_the_alt_chunk_role() {
    // An XHTML part reached as customXml and, for the external-SYSTEM form, also named by an aFChunk
    // relationship. Established aFChunk wins the role (unmeasured, Warning); an orphan one must not,
    // leaving the measured-adverse customXml grade.
    let xhtml = r#"<?xml version="1.0"?><!DOCTYPE html SYSTEM "x.dtd"><html/>"#;
    let custom = format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="chunk.xhtml"/>"#);
    let chunk = format!(r#"<Relationship Id="rA" Type="{R_NS}/aFChunk" Target="chunk.xhtml"/>"#);

    let mut established = Doc::minimal();
    established.add_with_override("word/chunk.xhtml", "application/xhtml+xml", xhtml);
    established.set_doc_rels(&format!("{custom}{chunk}"));
    let established_report = validate_bytes(&established.build());
    assert_eq!(doctype_finding(&established_report, "word/chunk.xhtml").severity, Severity::Warning, "{established_report:?}");

    let mut orphan = Doc::minimal();
    orphan.add_with_override("word/chunk.xhtml", "application/xhtml+xml", xhtml);
    orphan.set_doc_rels(&custom);
    orphan.set("word/_rels/unreached.xml.rels", rels_xml(&chunk));
    let orphan_report = validate_bytes(&orphan.build());
    assert_eq!(doctype_finding(&orphan_report, "word/chunk.xhtml").severity, Severity::Error, "{orphan_report:?}");
}

#[test]
fn orphan_rels_cannot_opt_a_part_into_media_magic_under_reachability_frontier_loss() {
    // Reachability frontier loss from a hidden (raw record 20,001) or reader-collapsed
    // `word/_rels/document.xml.rels` twin applies only to measured-adverse DOCTYPE retention
    // and must not qualify an orphan sidecar (`word/_rels/unreached.xml.rels` without
    // `word/unreached.xml`) for `MEDIA-MAGIC` image selection.
    let ct = content_types_xml(&[("png", "image/png"), ("bin", "application/octet-stream")], &[]);
    let empty_rels = rels_xml("");
    let orphan_rels = rels_xml(&format!(r#"<Relationship Id="rI" Type="{R_NS}/image" Target="other/pic.png"/>"#));

    for (mode, pad_count, expect_dup_entry) in [("record-20001 hidden twin", ENTRY_LIMIT - 6, false), ("prefix reader-collapsed twin", 0usize, true)]
    {
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), package_rels_xml()),
            ("word/document.xml".to_string(), document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), empty_rels.clone()),
            ("word/_rels/unreached.xml.rels".to_string(), orphan_rels.clone()),
            ("word/other/pic.png".to_string(), b"bad".to_vec()),
        ];
        push_bin_fillers(&mut entries, pad_count);
        entries.push(("word/_rels/document.xml.xels".to_string(), empty_rels.clone()));
        let zip = replace_all(&stored_zip(&entries), b"word/_rels/document.xml.xels", b"word/_rels/document.xml.rels");
        let report = validate_bytes(&zip);
        assert!(
            !report.findings.iter().any(|f| f.rule == "MEDIA-MAGIC"),
            "{mode}: orphan image sidecar must not manufacture MEDIA-MAGIC: {:?}",
            report.findings
        );
        if expect_dup_entry {
            assert_eq!(report.verdict, Verdict::Fail, "{mode}: in-budget duplicate should still report PKG-DUP-ENTRY: {report:?}");
            assert!(
                report.findings.len() == 1 && report.findings[0].rule == "PKG-DUP-ENTRY",
                "{mode}: expected only PKG-DUP-ENTRY (no MEDIA-MAGIC): {:?}",
                report.findings
            );
        } else {
            assert_eq!(report.verdict, Verdict::Incomplete, "{mode}: orphan image sidecar must not Fail: {report:?}");
            assert!(report.findings.is_empty(), "{mode}: expected no findings (no manufactured MEDIA-MAGIC): {:?}", report.findings);
        }
    }

    // Padding-duplicate control: duplicating `pad/f00000.bin` at record 20,001 preserves Incomplete / no findings.
    let mut pad_entries = vec![
        ("[Content_Types].xml".to_string(), ct),
        ("_rels/.rels".to_string(), package_rels_xml()),
        ("word/document.xml".to_string(), document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), empty_rels),
        ("word/_rels/unreached.xml.rels".to_string(), orphan_rels),
        ("word/other/pic.png".to_string(), b"bad".to_vec()),
    ];
    push_bin_fillers(&mut pad_entries, ENTRY_LIMIT - 6);
    pad_entries.push(("pad/f00000.xin".to_string(), b"dup-padding".to_vec()));
    let pad_zip = replace_all(&stored_zip(&pad_entries), b"pad/f00000.xin", b"pad/f00000.bin");
    let pad_report = validate_bytes(&pad_zip);
    assert_eq!(pad_report.verdict, Verdict::Incomplete, "padding control: {pad_report:?}");
    assert!(pad_report.findings.is_empty(), "padding control: {:?}", pad_report.findings);
}

#[test]
fn orphan_rels_cannot_confer_the_alt_chunk_role_under_reachability_frontier_loss() {
    // Reachability frontier loss from a hidden (raw record 20,001) or reader-collapsed
    // `word/_rels/document.xml.rels` twin must not qualify an orphan `aFChunk` sidecar
    // (`word/_rels/unreached.xml.rels` without `word/unreached.xml`) to displace an established
    // adverse `customXml` DOCTYPE role on an XHTML part.
    let ct = content_types_xml(&[("bin", "application/octet-stream")], &[("/word/chunk.xhtml", "application/xhtml+xml")]);
    let strict_root = rels_xml(&format!(r#"<Relationship Id="rId1" Type="{STRICT_OFFICE_DOC}" Target="word/document.xml"/>"#));
    let xhtml = br#"<?xml version="1.0"?><!DOCTYPE html SYSTEM "x.dtd"><html/>"#.to_vec();
    let custom_rels = rels_xml(&format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="chunk.xhtml"/>"#));
    let orphan_chunk_rels = rels_xml(&format!(r#"<Relationship Id="rA" Type="{R_NS}/aFChunk" Target="chunk.xhtml"/>"#));

    for (mode, root_rels, pad_count, expected_rules) in [
        ("record-20001 hidden twin (Strict)", &strict_root, ENTRY_LIMIT - 6, Some(&["XML-DOCTYPE"][..])),
        ("prefix reader-collapsed twin (Strict)", &strict_root, 0usize, Some(&["PKG-DUP-ENTRY", "XML-DOCTYPE"][..])),
        ("record-20001 hidden twin (Transitional)", &package_rels_xml(), ENTRY_LIMIT - 6, None),
    ] {
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), root_rels.clone()),
            ("word/document.xml".to_string(), document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), custom_rels.clone()),
            ("word/_rels/unreached.xml.rels".to_string(), orphan_chunk_rels.clone()),
            ("word/chunk.xhtml".to_string(), xhtml.clone()),
        ];
        push_bin_fillers(&mut entries, pad_count);
        entries.push(("word/_rels/document.xml.xels".to_string(), custom_rels.clone()));
        let zip = replace_all(&stored_zip(&entries), b"word/_rels/document.xml.xels", b"word/_rels/document.xml.rels");
        let report = validate_bytes(&zip);
        assert_eq!(report.verdict, Verdict::Fail, "{mode}: orphan aFChunk must not displace adverse customXml role: {report:?}");
        if let Some(rules) = expected_rules {
            let actual: Vec<&str> = report.findings.iter().map(|f| f.rule).collect();
            assert_eq!(actual, rules, "{mode}: unexpected findings: {:?}", report.findings);
        }
        let f = doctype_finding(&report, "word/chunk.xhtml");
        assert_eq!(
            (f.severity, f.evidence),
            (Severity::Error, Evidence::ByConstruction),
            "{mode}: expected Error/ByConstruction on word/chunk.xhtml: {f:?}"
        );
        assert!(f.message.contains("see corpus/EVIDENCE.md"), "{mode}: {f:?}");
    }

    // Padding-duplicate control: duplicating `pad/f00000.bin` at record 20,001 preserves Fail + Error/ByConstruction.
    let mut pad_entries = vec![
        ("[Content_Types].xml".to_string(), ct),
        ("_rels/.rels".to_string(), strict_root),
        ("word/document.xml".to_string(), document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), custom_rels),
        ("word/_rels/unreached.xml.rels".to_string(), orphan_chunk_rels),
        ("word/chunk.xhtml".to_string(), xhtml),
    ];
    push_bin_fillers(&mut pad_entries, ENTRY_LIMIT - 6);
    pad_entries.push(("pad/f00000.xin".to_string(), b"dup-padding".to_vec()));
    let pad_zip = replace_all(&stored_zip(&pad_entries), b"pad/f00000.xin", b"pad/f00000.bin");
    let pad_report = validate_bytes(&pad_zip);
    assert_eq!(pad_report.verdict, Verdict::Fail, "padding control: {pad_report:?}");
    assert_eq!(pad_report.findings.len(), 1, "padding control: {:?}", pad_report.findings);
    let f_pad = doctype_finding(&pad_report, "word/chunk.xhtml");
    assert_eq!((f_pad.severity, f_pad.evidence), (Severity::Error, Evidence::ByConstruction), "padding control: {f_pad:?}");
    assert!(f_pad.message.contains("see corpus/EVIDENCE.md"), "padding control: {f_pad:?}");
}
