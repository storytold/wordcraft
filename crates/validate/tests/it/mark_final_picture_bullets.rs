//! Original synthetic OOXML packages built in memory from the #8261 shape.

use crate::common::{CT_CUSTOM_PROPS, CT_NUMBERING, Doc, NS, rels_xml};
use wordcraft_validate::{Evidence, Report, Severity, Verdict, validate_bytes};

const RULE: &str = "NUM-MARK-FINAL-PICTURE-BULLETS";
const NUMBERING: &str = "word/lists/data.xml";
const PROPERTIES: &str = "properties/flags.xml";
const CUSTOM_REL: &str = r#"<Relationship Id="rProps" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/custom-properties" Target="properties/flags.xml"/>"#;
const MAIN_REL: &str = r#"<Relationship Id="rMain" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#;
const TRUE: &str = "<vt:bool>true</vt:bool>";

fn property(name: &str, value: &str) -> String {
    format!(r#"<property fmtid="{{D5CDD505-2E9C-101B-9397-08002B2CF9AE}}" pid="2" name="{name}">{value}</property>"#)
}

fn properties(children: &str) -> String {
    format!(
        r#"<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/custom-properties" xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes">{children}</Properties>"#,
    )
}

fn package(count: usize, referenced: bool, custom: Option<&str>, wired: bool) -> Doc {
    let pictures: String = (1..=count)
        .map(|id| format!(r#"<w:numPicBullet w:numPicBulletId="{id}"><w:pict><v:oval style="width:6pt;height:6pt"/></w:pict></w:numPicBullet>"#,))
        .collect();
    let levels: String = (1..=count)
        .map(|id| {
            let level = id - 1;
            let picture_ref = if referenced { format!(r#"<w:lvlPicBulletId w:val="{id}"/>"#) } else { String::new() };
            format!(r#"<w:lvl w:ilvl="{level}"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="*"/>{picture_ref}</w:lvl>"#)
        })
        .collect();
    let mut doc = Doc::minimal();
    doc.add_with_override(
        NUMBERING,
        CT_NUMBERING,
        format!(
            r#"<w:numbering {NS} xmlns:v="urn:schemas-microsoft-com:vml">{pictures}<w:abstractNum w:abstractNumId="0">{levels}</w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#,
        ),
    );
    doc.set_doc_rels(
        r#"<Relationship Id="rNum" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="lists/data.xml"/>"#,
    );
    if let Some(children) = custom {
        doc.add_with_override(PROPERTIES, CT_CUSTOM_PROPS, properties(children));
    }
    if wired {
        doc.set("_rels/.rels", rels_xml(&format!("{MAIN_REL}{CUSTOM_REL}")));
    }
    doc
}

fn marked(count: usize, referenced: bool) -> Doc {
    package(count, referenced, Some(&property("_MarkAsFinal", TRUE)), true)
}

fn assert_observed_error(doc: Doc) {
    let report = validate_bytes(&doc.build());
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert_eq!(report.findings.len(), 1, "{report:?}");
    let finding = &report.findings[0];
    assert_eq!((finding.rule, finding.severity, finding.evidence), (RULE, Severity::Error, Evidence::Observed));
    assert_eq!(finding.part.as_deref(), Some(NUMBERING));
    assert!(report.checks_run.contains(&RULE), "{report:?}");
}

fn assert_clean(doc: Doc) {
    let report = validate_bytes(&doc.build());
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert!(report.findings.is_empty(), "{report:?}");
}

fn assert_withheld(report: &Report) {
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(!report.findings.iter().any(|finding| finding.rule == RULE), "{report:?}");
    assert!(!report.checks_run.contains(&RULE), "{report:?}");
}

#[test]
fn two_picture_bullets_and_boolean_true_fail() {
    assert_observed_error(marked(2, true));
}

#[test]
fn seven_picture_bullets_and_boolean_true_fail() {
    assert_observed_error(marked(7, true));
}

#[test]
fn two_unreferenced_picture_bullets_and_boolean_true_fail() {
    assert_observed_error(marked(2, false));
}

#[test]
fn one_picture_bullet_and_boolean_true_pass() {
    assert_clean(marked(1, true));
}

#[test]
fn two_picture_bullets_without_mark_as_final_pass() {
    assert_clean(package(2, true, Some(&property("Other", TRUE)), true));
}

#[test]
fn two_picture_bullets_and_boolean_false_pass() {
    assert_clean(package(2, true, Some(&property("_MarkAsFinal", "<vt:bool>false</vt:bool>")), true));
}

#[test]
fn two_picture_bullets_with_empty_custom_properties_pass() {
    assert_clean(package(2, true, Some(""), true));
}

#[test]
fn two_picture_bullets_with_an_orphan_mark_as_final_pass() {
    assert_clean(package(2, true, Some(&property("_MarkAsFinal", TRUE)), false));
}

#[test]
fn unreadable_numbering_withholds_the_check() {
    let mut doc = marked(2, true);
    doc.set(NUMBERING, r#"<?xml version="1.0" encoding="unsupported-test-encoding"?><w:numbering/>"#);
    assert_withheld(&validate_bytes(&doc.build()));
}

#[test]
fn two_picture_bullets_and_string_true_pass() {
    assert_clean(package(2, true, Some(&property("_MarkAsFinal", "<vt:lpwstr>true</vt:lpwstr>")), true));
}

#[test]
fn an_invalid_boolean_value_withholds_the_check() {
    let doc = package(2, true, Some(&property("_MarkAsFinal", "<vt:bool>yes</vt:bool>")), true);
    assert_withheld(&validate_bytes(&doc.build()));
}

#[test]
fn competing_package_custom_properties_targets_withhold_the_check() {
    let mut doc = marked(2, true);
    doc.add_with_override("properties/other.xml", CT_CUSTOM_PROPS, properties(""));
    let other_rel = CUSTOM_REL.replace("rProps", "rOther").replace("flags.xml", "other.xml");
    doc.set("_rels/.rels", rels_xml(&format!("{MAIN_REL}{CUSTOM_REL}{other_rel}")));
    assert_withheld(&validate_bytes(&doc.build()));
}

#[test]
fn competing_main_numbering_targets_withhold_the_check() {
    let mut doc = marked(2, true);
    doc.add_with_override("word/lists/other.xml", CT_NUMBERING, format!("<w:numbering {NS}/>"));
    doc.set_doc_rels(concat!(
        r#"<Relationship Id="rNum" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="lists/data.xml"/>"#,
        r#"<Relationship Id="rOther" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="lists/other.xml"/>"#,
    ));
    assert_withheld(&validate_bytes(&doc.build()));
}

#[test]
fn a_relationship_without_the_custom_properties_content_type_withholds_the_check() {
    let mut doc = marked(2, true);
    let manifest = std::str::from_utf8(doc.get("[Content_Types].xml")).unwrap().replace(CT_CUSTOM_PROPS, "application/xml");
    doc.set("[Content_Types].xml", manifest);
    assert_withheld(&validate_bytes(&doc.build()));
}

#[test]
fn two_picture_bullets_and_numeric_boolean_true_fail() {
    let doc = package(2, true, Some(&property("_MarkAsFinal", "<vt:bool> &#x31; </vt:bool>")), true);
    assert_observed_error(doc);
}

#[test]
fn the_custom_properties_media_type_is_case_insensitive() {
    let mut doc = marked(2, true);
    let manifest = std::str::from_utf8(doc.get("[Content_Types].xml")).unwrap().replace(CT_CUSTOM_PROPS, &CT_CUSTOM_PROPS.to_ascii_uppercase());
    doc.set("[Content_Types].xml", manifest);
    assert_observed_error(doc);
}
