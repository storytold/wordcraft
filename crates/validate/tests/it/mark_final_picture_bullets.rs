//! Original synthetic OOXML packages built in memory from the #8261 shape.

use crate::common::{CT_CUSTOM_PROPS, CT_NUMBERING, Doc, NS, rels_xml};
use wordcraft_validate::{Evidence, Report, Severity, Verdict, validate_bytes};

const RULE: &str = "NUM-MARK-FINAL-PICTURE-BULLETS";
const NUMBERING: &str = "word/lists/data.xml";
const PROPERTIES: &str = "properties/flags.xml";
const CUSTOM_REL: &str = r#"<Relationship Id="rProps" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/custom-properties" Target="properties/flags.xml"/>"#;
const MAIN_REL: &str = r#"<Relationship Id="rMain" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#;
const TRUE: &str = "<vt:bool>true</vt:bool>";
const FALSE: &str = "<vt:bool>false</vt:bool>";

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
    assert_rule_skipped(report);
}

fn assert_rule_skipped(report: &Report) {
    assert!(!report.findings.iter().any(|finding| finding.rule == RULE), "{report:?}");
    assert!(!report.checks_run.contains(&RULE), "{report:?}");
    assert!(report.coverage_notes.iter().any(|note| note.starts_with(RULE)), "{report:?}");
}

fn assert_independent_failure(doc: Doc, rule: &str) {
    let report = validate_bytes(&doc.build());
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert!(report.findings.iter().any(|finding| finding.rule == rule), "{report:?}");
    assert_rule_skipped(&report);
}

fn assert_ambiguous_owner(report: &Report) {
    assert_rule_skipped(report);
    assert!(report.coverage_notes.iter().any(|note| note.starts_with(RULE) && note.contains("main document owner is ambiguous")), "{report:?}");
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
    assert_clean(package(2, true, Some(&property("_MarkAsFinal", FALSE)), true));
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
fn recognized_non_boolean_types_complete_the_check() {
    for value in ["<vt:lpwstr>true</vt:lpwstr>", "<vt:empty/>", r#"<vt:cf format="1" size="1">AA==</vt:cf>"#] {
        let doc = package(2, true, Some(&property("_MarkAsFinal", value)), true);
        let report = validate_bytes(&doc.build());
        assert_eq!(report.verdict, Verdict::Pass, "{value}: {report:?}");
        assert!(report.findings.is_empty(), "{value}: {report:?}");
        assert!(report.checks_run.contains(&RULE), "{value}: {report:?}");
        assert!(report.coverage_notes.is_empty(), "{value}: {report:?}");
    }
}

fn assert_unrecognized_value_type(value: &str, element: &str) {
    let doc = package(2, true, Some(&property("_MarkAsFinal", value)), true);
    let report = validate_bytes(&doc.build());
    assert_withheld(&report);
    assert!(report.findings.is_empty(), "{report:?}");
    assert!(
        report.coverage_notes.iter().any(|note| note.starts_with(RULE)
            && note.contains("the _MarkAsFinal property could not be established")
            && note.contains("unrecognized value type")
            && note.contains(element)),
        "{report:?}"
    );
}

#[test]
fn an_unrecognized_value_type_withholds_the_check() {
    assert_unrecognized_value_type("<vt:bogus/>", "vt:bogus");
}

#[test]
fn a_wrong_case_boolean_type_withholds_the_check() {
    assert_unrecognized_value_type("<vt:Bool>true</vt:Bool>", "vt:Bool");
}

#[test]
fn an_empty_or_invalid_boolean_value_withholds_the_check() {
    for value in ["<vt:bool/>", "<vt:bool>yes</vt:bool>"] {
        let doc = package(2, true, Some(&property("_MarkAsFinal", value)), true);
        assert_withheld(&validate_bytes(&doc.build()));
    }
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
    for value in [TRUE, FALSE] {
        let mut doc = package(2, true, Some(&property("_MarkAsFinal", value)), true);
        doc.add_with_override("word/lists/other.xml", CT_NUMBERING, format!("<w:numbering {NS}/>"));
        doc.set_doc_rels(concat!(
            r#"<Relationship Id="rNum" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="lists/data.xml"/>"#,
            r#"<Relationship Id="rOther" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="lists/other.xml"/>"#,
        ));
        assert_withheld(&validate_bytes(&doc.build()));
    }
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

#[test]
fn an_override_without_part_name_cannot_declare_custom_properties() {
    let mut doc = marked(2, true);
    let manifest = std::str::from_utf8(doc.get("[Content_Types].xml"))
        .unwrap()
        .replace(&format!(r#"PartName="/{PROPERTIES}""#), &format!(r#"Extension="/{PROPERTIES}""#));
    doc.set("[Content_Types].xml", manifest);
    assert_withheld(&validate_bytes(&doc.build()));
}

#[test]
fn a_custom_properties_default_requires_the_extension_attribute() {
    for (attribute, should_establish) in [("Extension", true), ("PartName", false)] {
        let mut doc = marked(2, true);
        let props = doc.get(PROPERTIES).to_vec();
        doc.remove(PROPERTIES);
        doc.set("properties/flags.props", props);
        let manifest = std::str::from_utf8(doc.get("[Content_Types].xml")).unwrap().replace(
            &format!(r#"<Override PartName="/{PROPERTIES}" ContentType="{CT_CUSTOM_PROPS}"/>"#),
            &format!(r#"<Default {attribute}="props" ContentType="{CT_CUSTOM_PROPS}"/>"#),
        );
        doc.set("[Content_Types].xml", manifest);
        let custom_rel = CUSTOM_REL.replace("flags.xml", "flags.props");
        doc.set("_rels/.rels", rels_xml(&format!("{MAIN_REL}{custom_rel}")));
        if should_establish {
            assert_observed_error(doc);
        } else {
            // Main's OPC-schema content-type parser ignores `<Default PartName=...>`, leaving
            // `properties/flags.props` undeclared (CT-UNDECLARED -> Fail) while still withholding
            // NUM-MARK-FINAL-PICTURE-BULLETS.
            assert_independent_failure(doc, "CT-UNDECLARED");
        }
    }
}

#[test]
fn conflicting_custom_properties_overrides_withhold_the_check() {
    let mut doc = marked(2, true);
    let conflict = format!(r#"<Override PartName="/{PROPERTIES}" ContentType="application/xml"/>"#);
    let manifest = std::str::from_utf8(doc.get("[Content_Types].xml")).unwrap().replace("</Types>", &format!("{conflict}</Types>"));
    doc.set("[Content_Types].xml", manifest);
    assert_independent_failure(doc, "CT-DUP-OVERRIDE");
}

#[test]
fn entity_obscured_property_name_withholds_the_check() {
    let mut doc = marked(2, true);
    let custom = concat!(
        r#"<!DOCTYPE Properties [<!ENTITY p "_MarkAsFinal">]>"#,
        r#"<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/custom-properties" "#,
        r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes">"#,
        r#"<property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="2" name="&p;"><vt:bool>true</vt:bool></property>"#,
        r#"</Properties>"#,
    );
    doc.set(PROPERTIES, custom);
    let report = validate_bytes(&doc.build());
    assert_rule_skipped(&report);
}

#[test]
fn equivalent_xml_whitespace_before_the_boolean_gives_the_same_finding() {
    for space in [" ", "&#x20;", "&#32;", "<![CDATA[ ]]>"] {
        let value = format!("{space}{TRUE}");
        assert_observed_error(package(2, true, Some(&property("_MarkAsFinal", &value)), true));
    }
}

#[test]
fn an_unexpected_numbering_root_withholds_regardless_of_the_flag() {
    for value in [TRUE, FALSE] {
        let mut doc = package(2, true, Some(&property("_MarkAsFinal", value)), true);
        doc.set(NUMBERING, format!("<w:styles {NS}/>"));
        assert_withheld(&validate_bytes(&doc.build()));
    }
}

#[test]
fn a_colliding_custom_properties_id_withholds_in_either_relationship_order() {
    let competing_id = CUSTOM_REL.replace("rProps", "rAmb");
    let unrelated = r#"<Relationship Id="rAmb" Type="urn:other" Target="word/document.xml"/>"#;
    for [first, second] in [[CUSTOM_REL, competing_id.as_str()], [competing_id.as_str(), CUSTOM_REL]] {
        let mut doc = marked(2, true);
        doc.set("_rels/.rels", rels_xml(&format!("{MAIN_REL}{first}{second}{unrelated}")));
        assert_independent_failure(doc, "REL-DUP-ID");
    }
}

#[test]
fn a_colliding_office_document_id_withholds_in_either_order_for_both_flag_values() {
    let collision = r#"<Relationship Id="rMain" Type="urn:other" Target="properties/flags.xml"/>"#;
    for value in [TRUE, FALSE] {
        let mut doc = package(2, true, Some(&property("_MarkAsFinal", value)), true);
        let control = validate_bytes(&doc.build());
        assert!(control.checks_run.contains(&RULE), "{control:?}");
        assert!(control.coverage_notes.is_empty(), "{control:?}");
        for [first, second] in [[MAIN_REL, collision], [collision, MAIN_REL]] {
            doc.set("_rels/.rels", rels_xml(&format!("{first}{second}{CUSTOM_REL}")));
            let report = validate_bytes(&doc.build());
            assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
            assert_eq!(
                report.findings.first().map(|finding| (finding.rule, finding.severity, finding.evidence)),
                Some(("REL-DUP-ID", Severity::Error, Evidence::ByConstruction)),
                "{report:?}"
            );
            assert_ambiguous_owner(&report);
            assert_eq!(report.findings.len(), 1, "{report:?}");
        }
    }
}

#[test]
fn all_office_document_ids_selecting_the_same_target_must_be_unambiguous() {
    let alias = MAIN_REL.replace("rMain", "rAlias").replace("word/document.xml", "word/./document.xml");
    for rels in [format!("{MAIN_REL}{alias}"), format!("{alias}{MAIN_REL}")] {
        let mut doc = marked(2, true);
        doc.set("_rels/.rels", rels_xml(&format!("{rels}{CUSTOM_REL}")));
        assert_observed_error(Doc { entries: doc.entries.clone() });

        // Repeating the alias makes its ID ambiguous even though another ID selects the same part.
        doc.set("_rels/.rels", rels_xml(&format!("{rels}{CUSTOM_REL}{alias}")));
        let report = validate_bytes(&doc.build());
        assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
        assert!(report.findings.iter().any(|finding| finding.rule == "REL-DUP-ID"), "{report:?}");
        assert_ambiguous_owner(&report);
    }
}

#[test]
fn competing_office_document_targets_withhold_with_an_owner_note() {
    let mut doc = marked(2, true);
    doc.set("word/other.xml", doc.get("word/document.xml").to_vec());
    let other = MAIN_REL.replace("rMain", "rOther").replace("word/document.xml", "word/other.xml");
    doc.set("_rels/.rels", rels_xml(&format!("{MAIN_REL}{other}{CUSTOM_REL}")));
    let report = validate_bytes(&doc.build());
    assert_ambiguous_owner(&report);
}

#[test]
fn an_ambiguous_office_document_id_is_disclosed_when_the_profile_is_unsupported() {
    let mut doc = marked(2, true);
    let strict = MAIN_REL
        .replace("http://schemas.openxmlformats.org/officeDocument/2006/relationships", "http://purl.oclc.org/ooxml/officeDocument/relationships");
    let collision = r#"<Relationship Id="rMain" Type="urn:other" Target="properties/flags.xml"/>"#;
    doc.set("_rels/.rels", rels_xml(&format!("{strict}{collision}{CUSTOM_REL}")));
    let report = validate_bytes(&doc.build());
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(report.coverage_notes.iter().any(|note| note.contains("Strict OOXML profile is unsupported")), "{report:?}");
    assert_ambiguous_owner(&report);
}

#[test]
fn different_relationship_ids_to_the_same_properties_part_establish_one_target() {
    let mut doc = marked(2, true);
    let repeat = CUSTOM_REL.replace("rProps", "rOther");
    doc.set("_rels/.rels", rels_xml(&format!("{MAIN_REL}{CUSTOM_REL}{repeat}")));
    assert_observed_error(doc);
}

#[test]
fn conflicting_mark_as_final_properties_withhold_the_check() {
    let other = property("_MarkAsFinal", FALSE).replace(r#"pid="2""#, r#"pid="3""#);
    let children = format!("{}{other}", property("_MarkAsFinal", TRUE));
    assert_independent_failure(package(2, true, Some(&children), true), "PROP-DUP-NAME");
}

#[test]
fn a_repeated_custom_properties_relationship_withholds_the_check() {
    let mut doc = marked(2, true);
    doc.set("_rels/.rels", rels_xml(&format!("{MAIN_REL}{CUSTOM_REL}{CUSTOM_REL}")));
    assert_independent_failure(doc, "REL-DUP-ID");
}

#[test]
fn a_foreign_num_pic_bullet_does_not_reach_the_threshold() {
    let mut doc = marked(1, true);
    let numbering =
        std::str::from_utf8(doc.get(NUMBERING)).unwrap().replace("</w:numbering>", r#"<other:numPicBullet xmlns:other="urn:other"/></w:numbering>"#);
    doc.set(NUMBERING, numbering);
    let report = validate_bytes(&doc.build());
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert!(report.findings.is_empty(), "{report:?}");
    assert!(report.checks_run.contains(&RULE), "{report:?}");
}

#[test]
fn a_malformed_suffix_withholds_even_after_two_picture_bullets() {
    let mut doc = marked(2, true);
    let numbering = std::str::from_utf8(doc.get(NUMBERING)).unwrap().replace("</w:numbering>", "<w:num></w:other></w:numbering>");
    doc.set(NUMBERING, numbering);
    assert_independent_failure(doc, "XML-MALFORMED");
}
