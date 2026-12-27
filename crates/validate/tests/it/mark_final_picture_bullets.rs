//! Original synthetic OOXML packages built in memory from the #8261 shape.

use std::io::{Cursor, Read};

use crate::common::{CT_CUSTOM_PROPS, CT_GLOSSARY, CT_NUMBERING, Doc, NS, rels_xml, replace_all};
use wordcraft_validate::{Evidence, Report, Severity, Verdict, validate_bytes};

const RULE: &str = "NUM-MARK-FINAL-PICTURE-BULLETS";
const S1_BYTES: &[u8] = include_bytes!("../../corpus/calibration/30-markfinal-2bullets.docx");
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

fn assert_clean_withheld(report: &Report, expected_reason: &str) {
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(report.findings.is_empty(), "expected no independent findings on clean control: {report:?}");
    assert!(!report.checks_run.contains(&RULE), "{report:?}");
    let rule_notes: Vec<&str> = report.coverage_notes.iter().map(String::as_str).filter(|note| note.starts_with(RULE)).collect();
    assert_eq!(rule_notes.len(), 1, "expected exactly one rule-specific skip note: {report:?}");
    assert!(rule_notes[0].contains(expected_reason), "expected reason containing {expected_reason:?}, got {:?} in {report:?}", rule_notes[0]);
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

fn s1_fixture() -> Doc {
    let mut archive = zip::ZipArchive::new(Cursor::new(S1_BYTES)).expect("valid S1 zip");
    let mut entries = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).expect("readable S1 entry");
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).expect("read S1 entry");
        entries.push((entry.name().to_string(), bytes));
    }
    Doc { entries }
}

fn replace_part_text(doc: &mut Doc, part: &str, from: &str, to: &str) {
    let original = std::str::from_utf8(doc.get(part)).expect("utf-8 part").to_string();
    assert!(original.contains(from), "{part} did not contain {from:?}");
    doc.set(part, original.replacen(from, to, 1));
}

fn set_s1_flag(doc: &mut Doc, value: bool) {
    let custom = std::str::from_utf8(doc.get("docProps/custom.xml")).expect("utf-8 custom.xml").to_string();
    let updated = if value {
        custom.replace("<vt:bool>false</vt:bool>", "<vt:bool>true</vt:bool>")
    } else {
        custom.replace("<vt:bool>true</vt:bool>", "<vt:bool>false</vt:bool>")
    };
    doc.set("docProps/custom.xml", updated);
}

fn assert_s1_observed_error(report: &Report) {
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert_eq!(report.findings.len(), 1, "{report:?}");
    let finding = &report.findings[0];
    assert_eq!((finding.rule, finding.severity, finding.evidence), (RULE, Severity::Error, Evidence::Observed));
    assert_eq!(finding.part.as_deref(), Some("word/numbering.xml"));
    assert!(report.checks_run.contains(&RULE), "{report:?}");
    assert!(report.coverage_notes.is_empty(), "{report:?}");
}

#[test]
fn f1_encoded_separator_custom_case_collision_withholds_in_both_orders() {
    let true_custom = s1_fixture().get("docProps/custom.xml").to_vec();
    let false_custom = std::str::from_utf8(&true_custom).unwrap().replace("<vt:bool>true</vt:bool>", "<vt:bool>false</vt:bool>").into_bytes();

    for first_is_true in [true, false] {
        let mut doc = s1_fixture();
        replace_part_text(&mut doc, "_rels/.rels", r#"Target="docProps/custom.xml""#, r#"Target="%2FdocProps/custom.xml""#);
        doc.remove("docProps/custom.xml");
        if first_is_true {
            doc.entries.push(("docProps/custom.xml".to_string(), true_custom.clone()));
            doc.entries.push(("DOCPROPS/CUSTOM.XML".to_string(), false_custom.clone()));
        } else {
            doc.entries.push(("DOCPROPS/CUSTOM.XML".to_string(), false_custom.clone()));
            doc.entries.push(("docProps/custom.xml".to_string(), true_custom.clone()));
        }
        let report = validate_bytes(&doc.build());
        assert_eq!(report.verdict, Verdict::Fail, "first_is_true={first_is_true}: {report:?}");
        assert!(report.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION"), "first_is_true={first_is_true}: {report:?}");
        assert_rule_skipped(&report);
    }

    // Collapsed duplicate ZIP records with the same encoded target must also withhold.
    let mut dup_doc = s1_fixture();
    replace_part_text(&mut dup_doc, "_rels/.rels", r#"Target="docProps/custom.xml""#, r#"Target="%2FdocProps/custom.xml""#);
    dup_doc.entries.push(("docProps/custox.xml".to_string(), false_custom));
    let dup_bytes = replace_all(&dup_doc.build(), b"docProps/custox.xml", b"docProps/custom.xml");
    let dup_report = validate_bytes(&dup_bytes);
    assert_eq!(dup_report.verdict, Verdict::Fail, "{dup_report:?}");
    assert!(dup_report.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"), "{dup_report:?}");
    assert_rule_skipped(&dup_report);
}

#[test]
fn f1_encoded_separator_numbering_case_collision_withholds_in_both_orders() {
    let two_bullets = s1_fixture().get("word/numbering.xml").to_vec();
    let empty_numbering = format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:numbering {NS}/>"#).into_bytes();

    for first_has_bullets in [true, false] {
        let mut doc = s1_fixture();
        replace_part_text(&mut doc, "word/_rels/document.xml.rels", r#"Target="numbering.xml""#, r#"Target="/%2Fword/numbering.xml""#);
        doc.remove("word/numbering.xml");
        if first_has_bullets {
            doc.entries.push(("word/numbering.xml".to_string(), two_bullets.clone()));
            doc.entries.push(("WORD/NUMBERING.XML".to_string(), empty_numbering.clone()));
        } else {
            doc.entries.push(("WORD/NUMBERING.XML".to_string(), empty_numbering.clone()));
            doc.entries.push(("word/numbering.xml".to_string(), two_bullets.clone()));
        }
        let report = validate_bytes(&doc.build());
        assert_eq!(report.verdict, Verdict::Fail, "first_has_bullets={first_has_bullets}: {report:?}");
        assert!(report.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION"), "first_has_bullets={first_has_bullets}: {report:?}");
        assert_rule_skipped(&report);
    }
}

#[test]
fn f2_non_canonical_override_part_name_withholds() {
    for (orig, bad) in [
        (r#"PartName="/docProps/custom.xml""#, r#"PartName="docProps/custom.xml""#),
        (r#"PartName="/docProps/custom.xml""#, r#"PartName="//docProps/custom.xml""#),
        (r#"PartName="/word/numbering.xml""#, r#"PartName="word/numbering.xml""#),
        (r#"PartName="/word/numbering.xml""#, r#"PartName="//word/numbering.xml""#),
    ] {
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            replace_part_text(&mut doc, "[Content_Types].xml", orig, bad);
            let report = validate_bytes(&doc.build());
            assert_withheld(&report);
        }
    }
}

#[test]
fn f2_malformed_competing_override_withholds_for_both_flag_values() {
    let malformed_siblings = [
        r#"<Override PartName="/docProps/custom.xml" ContentType="application/xml" extra="x"/>"#,
        r#"<Override extra="x" PartName="/docProps/custom.xml" ContentType="application/xml"/>"#,
        r#"<Override PartName="/docProps/custom.xml" ContentType="application/xml"><child/></Override>"#,
        r#"<Override PartName="/word/numbering.xml" ContentType="application/xml" extra="x"/>"#,
    ];
    for sibling in malformed_siblings {
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            replace_part_text(&mut doc, "[Content_Types].xml", "</Types>", &format!("{sibling}</Types>"));
            let report = validate_bytes(&doc.build());
            assert_withheld(&report);
        }
    }

    // An unrelated malformed Override must leave the selected custom/numbering keys unaffected.
    let mut unrelated = s1_fixture();
    replace_part_text(
        &mut unrelated,
        "[Content_Types].xml",
        "</Types>",
        r#"<Override PartName="/word/unrelated.xml" ContentType="application/xml" extra="x"/></Types>"#,
    );
    assert_s1_observed_error(&validate_bytes(&unrelated.build()));
}

#[test]
fn f2_malformed_override_cannot_expose_matching_default() {
    let build_default_doc = || {
        let mut doc = s1_fixture();
        let custom = doc.get("docProps/custom.xml").to_vec();
        doc.remove("docProps/custom.xml");
        doc.set("docProps/custom.props", custom);
        replace_part_text(&mut doc, "_rels/.rels", r#"Target="docProps/custom.xml""#, r#"Target="docProps/custom.props""#);
        replace_part_text(
            &mut doc,
            "[Content_Types].xml",
            &format!(r#"<Override PartName="/docProps/custom.xml" ContentType="{CT_CUSTOM_PROPS}"/>"#),
            &format!(r#"<Default Extension="props" ContentType="{CT_CUSTOM_PROPS}"/>"#),
        );
        doc
    };

    // Control: valid Default establishes the custom-properties type.
    assert_s1_observed_error(&validate_bytes(&build_default_doc().build()));

    for bad in [
        r#"<Override PartName="/docProps/custom.props" ContentType="application/xml" extra="x"/>"#,
        r#"<Default Extension="props" ContentType="application/xml" extra="x"/>"#,
    ] {
        let mut doc = build_default_doc();
        replace_part_text(&mut doc, "[Content_Types].xml", "</Types>", &format!("{bad}</Types>"));
        assert_withheld(&validate_bytes(&doc.build()));
    }
}

#[test]
fn f3_unreadable_main_document_withholds_for_both_flag_values() {
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        replace_part_text(&mut doc, "word/document.xml", r#"encoding="UTF-8""#, r#"encoding="unsupported-test-encoding""#);
        let report = validate_bytes(&doc.build());
        assert_withheld(&report);
        assert!(report.findings.is_empty(), "flag={flag}: {report:?}");
    }
}

#[test]
fn f3_competing_glossary_cannot_bypass_strict_main_or_wrong_main_root() {
    let add_competing_glossaries = |doc: &mut Doc| {
        let glossary_xml = format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:glossaryDocument {NS}/>"#);
        doc.add_with_override("word/g0.xml", CT_GLOSSARY, glossary_xml.clone());
        doc.add_with_override("word/g1.xml", CT_GLOSSARY, glossary_xml);
        replace_part_text(
            doc,
            "word/_rels/document.xml.rels",
            "</Relationships>",
            concat!(
                r#"<Relationship Id="rG0" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="g0.xml"/>"#,
                r#"<Relationship Id="rG1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="g1.xml"/>"#,
                "</Relationships>",
            ),
        );
    };

    for flag in [true, false] {
        // Strict officeDocument + competing Transitional glossaries.
        let mut strict_doc = s1_fixture();
        set_s1_flag(&mut strict_doc, flag);
        replace_part_text(
            &mut strict_doc,
            "_rels/.rels",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument",
            "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument",
        );
        add_competing_glossaries(&mut strict_doc);
        let strict_report = validate_bytes(&strict_doc.build());
        assert_withheld(&strict_report);
        assert!(strict_report.findings.is_empty(), "strict flag={flag}: {strict_report:?}");

        // Transitional officeDocument with w:styles main root + competing glossaries.
        let mut wrong_root = s1_fixture();
        set_s1_flag(&mut wrong_root, flag);
        wrong_root.set("word/document.xml", format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:styles {NS}/>"#));
        add_competing_glossaries(&mut wrong_root);
        let root_report = validate_bytes(&wrong_root.build());
        assert_withheld(&root_report);
        assert!(root_report.findings.is_empty(), "wrong_root flag={flag}: {root_report:?}");
    }
}

#[test]
fn f4_unknown_target_mode_withholds_on_all_three_edges_while_explicit_internal_succeeds() {
    let edges = [
        ("word/_rels/document.xml.rels", r#"Target="numbering.xml""#),
        ("_rels/.rels", r#"Target="docProps/custom.xml""#),
        ("_rels/.rels", r#"Target="word/document.xml""#),
    ];
    for (rels_part, target_attr) in edges {
        for flag in [true, false] {
            // Explicit TargetMode="Internal" control establishes the internal edge.
            let mut internal = s1_fixture();
            set_s1_flag(&mut internal, flag);
            replace_part_text(&mut internal, rels_part, target_attr, &format!(r#"{target_attr} TargetMode="Internal""#));
            let internal_report = validate_bytes(&internal.build());
            if flag {
                assert_s1_observed_error(&internal_report);
            } else {
                assert_eq!(internal_report.verdict, Verdict::Pass, "{rels_part} {target_attr}: {internal_report:?}");
                assert!(internal_report.findings.is_empty(), "{rels_part} {target_attr}: {internal_report:?}");
                assert!(internal_report.checks_run.contains(&RULE), "{rels_part} {target_attr}: {internal_report:?}");
                assert!(internal_report.coverage_notes.is_empty(), "{rels_part} {target_attr}: {internal_report:?}");
            }

            // Unknown TargetMode="Other" must withhold for both flag values.
            let mut other = s1_fixture();
            set_s1_flag(&mut other, flag);
            replace_part_text(&mut other, rels_part, target_attr, &format!(r#"{target_attr} TargetMode="Other""#));
            let other_report = validate_bytes(&other.build());
            assert_withheld(&other_report);
            assert!(other_report.findings.is_empty(), "{rels_part} {target_attr} flag={flag}: {other_report:?}");
        }
    }
}

#[test]
fn f5_mutually_exclusive_alternate_content_bullets_do_not_sum() {
    let mut one_bullet_doc = s1_fixture();
    let orig = std::str::from_utf8(one_bullet_doc.get("word/numbering.xml")).unwrap().to_string();
    let b0_start = orig.find(r#"<w:numPicBullet w:numPicBulletId="0">"#).expect("bullet 0 start");
    let b1_start = orig.find(r#"<w:numPicBullet w:numPicBulletId="1">"#).expect("bullet 1 start");
    let b1_end_rel = orig[b1_start..].find("</w:numPicBullet>").expect("bullet 1 end") + "</w:numPicBullet>".len();
    let b0 = &orig[b0_start..b1_start];
    let prefix = &orig[..b0_start];
    let suffix = orig[b1_start + b1_end_rel..].replace(r#"<w:lvlPicBulletId w:val="1"/>"#, r#"<w:lvlPicBulletId w:val="0"/>"#);

    // Control: one bullet referenced by both levels passes.
    one_bullet_doc.set("word/numbering.xml", format!("{prefix}{b0}{suffix}"));
    let control = validate_bytes(&one_bullet_doc.build());
    assert_eq!(control.verdict, Verdict::Pass, "{control:?}");
    assert!(control.findings.is_empty(), "{control:?}");
    assert!(control.checks_run.contains(&RULE), "{control:?}");

    // Mutually exclusive copies in mc:Choice and mc:Fallback are undecided under the conservative
    // View (E1/E2) and withhold for both flag values.
    let alt_numbering = format!(
        r#"{prefix}<mc:AlternateContent><mc:Choice Requires="w14">{b0}</mc:Choice><mc:Fallback>{b0}</mc:Fallback></mc:AlternateContent>{suffix}"#
    );
    for flag in [true, false] {
        let mut alt_doc = s1_fixture();
        set_s1_flag(&mut alt_doc, flag);
        alt_doc.set("word/numbering.xml", alt_numbering.clone());
        assert_clean_withheld(&validate_bytes(&alt_doc.build()), "a possible <w:numPicBullet> under <mc:Choice> was not decided");
    }
}

#[test]
fn f5_alternate_content_crossing_threshold_withholds() {
    let orig = std::str::from_utf8(s1_fixture().get("word/numbering.xml")).unwrap().to_string();
    let b0_start = orig.find(r#"<w:numPicBullet w:numPicBulletId="0">"#).expect("bullet 0 start");
    let b1_start = orig.find(r#"<w:numPicBullet w:numPicBulletId="1">"#).expect("bullet 1 start");
    let b1_end_rel = orig[b1_start..].find("</w:numPicBullet>").expect("bullet 1 end") + "</w:numPicBullet>".len();
    let b0 = &orig[b0_start..b1_start];
    let b1 = &orig[b1_start..b1_start + b1_end_rel];
    let prefix = &orig[..b0_start];
    let suffix = &orig[b1_start + b1_end_rel..];

    let cases = [
        // Choice has 2 bullets, Fallback has 1.
        format!(
            r#"{prefix}<mc:AlternateContent><mc:Choice Requires="w14">{b0}{b1}</mc:Choice><mc:Fallback>{b0}</mc:Fallback></mc:AlternateContent>{suffix}"#
        ),
        // Choice has 2 bullets, no Fallback (so 0 or 2).
        format!(r#"{prefix}<mc:AlternateContent><mc:Choice Requires="w14">{b0}{b1}</mc:Choice></mc:AlternateContent>{suffix}"#),
        // 1 bullet outside + Choice has 1, Fallback has 0.
        format!(r#"{prefix}{b0}<mc:AlternateContent><mc:Choice Requires="w14">{b1}</mc:Choice><mc:Fallback/></mc:AlternateContent>{suffix}"#),
    ];
    for numbering in cases {
        let mut doc = s1_fixture();
        doc.set("word/numbering.xml", numbering);
        assert_withheld(&validate_bytes(&doc.build()));
    }
}

#[test]
fn f6_non_package_custom_properties_relationship_to_png_leaves_whole_report_clean() {
    let mut doc = s1_fixture();
    let custom_rel = r#"<Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/custom-properties" Target="docProps/custom.xml"/>"#;
    replace_part_text(&mut doc, "_rels/.rels", custom_rel, "");
    replace_part_text(
        &mut doc,
        "word/_rels/document.xml.rels",
        "</Relationships>",
        r#"<Relationship Id="rCustomPng" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/custom-properties" Target="media/image1.png"/></Relationships>"#,
    );
    let report = validate_bytes(&doc.build());
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert!(report.findings.is_empty(), "{report:?}");
    assert!(report.coverage_notes.is_empty(), "{report:?}");
    assert!(report.checks_run.contains(&RULE), "{report:?}");
}

#[test]
fn f7_xml_corruption_in_numbering_withholds_mark_final_rule() {
    for (injection, expected_rule) in [("\u{0001}", "XML-INVALID-CHAR"), ("<u:other/>", "XML-UNDECLARED-PREFIX"), ("&#x0001;", "XML-INVALID-CHAR")] {
        let mut doc = s1_fixture();
        replace_part_text(&mut doc, "word/numbering.xml", "</w:numbering>", &format!("{injection}</w:numbering>"));
        let report = validate_bytes(&doc.build());
        assert_eq!(report.verdict, Verdict::Fail, "injection={injection:?}: {report:?}");
        assert!(report.findings.iter().any(|f| f.rule == expected_rule), "injection={injection:?}: {report:?}");
        assert_rule_skipped(&report);
    }
}

fn s1_numbering_parts() -> (String, String, String, String) {
    let orig = std::str::from_utf8(s1_fixture().get("word/numbering.xml")).unwrap().to_string();
    let b0_start = orig.find(r#"<w:numPicBullet w:numPicBulletId="0">"#).expect("bullet 0 start");
    let b1_start = orig.find(r#"<w:numPicBullet w:numPicBulletId="1">"#).expect("bullet 1 start");
    let b1_end = b1_start + orig[b1_start..].find("</w:numPicBullet>").expect("bullet 1 end") + "</w:numPicBullet>".len();
    (orig[..b0_start].to_string(), orig[b0_start..b1_start].to_string(), orig[b1_start..b1_end].to_string(), orig[b1_end..].to_string())
}

fn assert_s1_fires_without_rule_skip(report: &Report) {
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert_eq!(report.findings.len(), 1, "{report:?}");
    let finding = &report.findings[0];
    assert_eq!((finding.rule, finding.severity, finding.evidence), (RULE, Severity::Error, Evidence::Observed));
    assert_eq!(finding.part.as_deref(), Some("word/numbering.xml"));
    assert!(report.checks_run.contains(&RULE), "{report:?}");
    assert!(!report.coverage_notes.iter().any(|note| note.starts_with(RULE)), "{report:?}");
}

fn assert_s1_credited_negative_without_rule_skip(report: &Report) {
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert!(report.findings.is_empty(), "{report:?}");
    assert!(report.checks_run.contains(&RULE), "{report:?}");
    assert!(!report.coverage_notes.iter().any(|note| note.starts_with(RULE)), "{report:?}");
}

fn assert_s1_established_for_flag(report: &Report, flag: bool) {
    if flag {
        assert_s1_fires_without_rule_skip(report);
    } else {
        assert_s1_credited_negative_without_rule_skip(report);
    }
}

#[test]
fn n1_shadowed_duplicate_choice_withholds() {
    let (prefix, b0, b1, suffix) = s1_numbering_parts();

    // First Choice requires w14 (2 bullets), second Choice requires the same w14 binding (1 bullet,
    // unreachable because first-match always picks Choice 1 when w14 holds), Fallback has 2 bullets.
    let same_prefix = format!(
        r#"{prefix}<mc:AlternateContent><mc:Choice Requires="w14">{b0}{b1}</mc:Choice><mc:Choice Requires="w14">{b0}</mc:Choice><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>{suffix}"#
    );
    // Same resolved w14 namespace URI via a distinct prefix on the second Choice is also unreachable.
    let alias_prefix = format!(
        r#"{prefix}<mc:AlternateContent><mc:Choice Requires="w14">{b0}{b1}</mc:Choice><mc:Choice xmlns:alt="http://schemas.microsoft.com/office/word/2010/wordml" Requires="alt">{b0}</mc:Choice><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>{suffix}"#
    );
    // Second Choice requiring a strict superset {w14, w15} is likewise subsumed by Choice 1 {w14}.
    let subsumed_superset = format!(
        r#"{prefix}<mc:AlternateContent><mc:Choice Requires="w14">{b0}{b1}</mc:Choice><mc:Choice xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml" Requires="w14 w15">{b0}</mc:Choice><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>{suffix}"#
    );

    for numbering in [same_prefix, alias_prefix, subsumed_superset] {
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            doc.set("word/numbering.xml", numbering.clone());
            assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <w:numPicBullet> under <mc:Choice> was not decided");
        }
    }

    // Control: rebinding `w14` to a different namespace URI on the second Choice makes it
    // genuinely reachable, so it must still withhold for both flag values.
    let rebound_second = format!(
        r#"{prefix}<mc:AlternateContent><mc:Choice Requires="w14">{b0}{b1}</mc:Choice><mc:Choice xmlns:w14="urn:other-capability" Requires="w14">{b0}</mc:Choice><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>{suffix}"#
    );
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        doc.set("word/numbering.xml", rebound_second.clone());
        assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <w:numPicBullet> under <mc:Choice> was not decided");
    }
}

#[test]
fn n1_complementary_sibling_and_nested_alternate_blocks_withhold_pair() {
    let (prefix, b0, b1, suffix) = s1_numbering_parts();

    // Two sibling blocks sharing w14: one supplies the pair in Choice and empty Fallback, the other
    // supplies empty Choice and the pair in Fallback. The actual total is always 2.
    let complementary_siblings = format!(
        concat!(
            r#"{prefix}"#,
            r#"<mc:AlternateContent><mc:Choice Requires="w14">{b0}{b1}</mc:Choice><mc:Fallback/></mc:AlternateContent>"#,
            r#"<mc:AlternateContent><mc:Choice Requires="w14"/><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>"#,
            r#"{suffix}"#,
        ),
        prefix = prefix,
        b0 = b0,
        b1 = b1,
        suffix = suffix,
    );
    // Nested block sharing the outer Choice's w14 requirement: when outer Choice wins, inner w14
    // Choice also holds, so every assignment yields 2 bullets.
    let nested_shared = format!(
        concat!(
            r#"{prefix}<mc:AlternateContent>"#,
            r#"<mc:Choice Requires="w14"><mc:AlternateContent><mc:Choice Requires="w14">{b0}{b1}</mc:Choice><mc:Fallback/></mc:AlternateContent></mc:Choice>"#,
            r#"<mc:Fallback>{b0}{b1}</mc:Fallback>"#,
            r#"</mc:AlternateContent>{suffix}"#,
        ),
        prefix = prefix,
        b0 = b0,
        b1 = b1,
        suffix = suffix,
    );

    for numbering in [complementary_siblings, nested_shared] {
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            doc.set("word/numbering.xml", numbering.clone());
            assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <w:numPicBullet> under <mc:Choice> was not decided");
        }
    }

    // Control: two sibling blocks with distinct requirements (w14 vs w15) can sum to 0 when
    // w14 is unsupported and w15 is supported, so this must still withhold.
    let independent_siblings = format!(
        concat!(
            r#"{prefix}"#,
            r#"<mc:AlternateContent><mc:Choice Requires="w14">{b0}{b1}</mc:Choice><mc:Fallback/></mc:AlternateContent>"#,
            r#"<mc:AlternateContent xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml"><mc:Choice Requires="w15"/><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>"#,
            r#"{suffix}"#,
        ),
        prefix = prefix,
        b0 = b0,
        b1 = b1,
        suffix = suffix,
    );
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        doc.set("word/numbering.xml", independent_siblings.clone());
        assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <w:numPicBullet> under <mc:Choice> was not decided");
    }
}

/// Reporting-scope regression for N2 (`docProps/custom.xml` Markup Compatibility in an unrelated
/// custom property).
///
/// Both halves of production's current reporting-scope decision for `docProps/custom.xml` are
/// pinned here:
///
/// 1. Establishment of a present `_MarkAsFinal` flag (`true` or `false`) is scoped to the whole
///    `docProps/custom.xml` part: any `mc:AlternateContent` anywhere in the part — inside an
///    unrelated `Other` property or wrapping `Other` — demotes the direct flag to undecided and
///    withholds `NUM-MARK-FINAL-PICTURE-BULLETS` cleanly (`Verdict::Incomplete`, no findings, no
///    credit, exact skip note).
/// 2. Where no `_MarkAsFinal` candidate exists anywhere in `docProps/custom.xml`, the negative is
///    credited (`Verdict::Pass`, rule in `checks_run`, zero rule skip notes): Markup Compatibility
///    content elsewhere in the part does not manufacture doubt about an absent flag.
///
/// Measurement item MF-5 stays queued as the item that can reopen this scope once these N2
/// placements are measured.
#[test]
fn n2_alternate_markup_in_unrelated_custom_property_withholds_direct_flag() {
    let bind_mc_w14 = |doc: &mut Doc| {
        replace_part_text(
            doc,
            "docProps/custom.xml",
            r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes""#,
            concat!(
                r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes" "#,
                r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" "#,
                r#"xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#,
            ),
        );
    };
    let assert_exact_withheld = |report: &Report, expected_note: &str| {
        assert_clean_withheld(report, expected_note);
        let rule_notes: Vec<&str> = report.coverage_notes.iter().map(String::as_str).filter(|note| note.starts_with(RULE)).collect();
        assert_eq!(rule_notes, [expected_note], "{report:?}");
    };

    let other_with_inner_alt = concat!(
        r#"<property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="Other">"#,
        r#"<mc:AlternateContent><mc:Choice Requires="w14"><vt:bool>true</vt:bool></mc:Choice><mc:Fallback><vt:bool>false</vt:bool></mc:Fallback></mc:AlternateContent>"#,
        r#"</property>"#,
    );
    let whole_other_in_alt = concat!(
        r#"<mc:AlternateContent>"#,
        r#"<mc:Choice Requires="w14"><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="Other"><vt:bool>true</vt:bool></property></mc:Choice>"#,
        r#"<mc:Fallback><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="Other"><vt:bool>false</vt:bool></property></mc:Fallback>"#,
        r#"</mc:AlternateContent>"#,
    );

    // 1. Direct _MarkAsFinal (true or false) + AlternateContent inside Other OR wrapping Other ->
    // withholds cleanly under the current reporting scope until MF-5 measures these placements.
    const EXTERNAL_MCE_NOTE: &str = concat!(
        "NUM-MARK-FINAL-PICTURE-BULLETS was skipped because the _MarkAsFinal property ",
        "could not be established (unsupported Markup Compatibility context at <mc:AlternateContent>)",
    );
    for extra in [other_with_inner_alt, whole_other_in_alt] {
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            bind_mc_w14(&mut doc);
            replace_part_text(&mut doc, "docProps/custom.xml", "</Properties>", &format!("{extra}</Properties>"));
            assert_exact_withheld(&validate_bytes(&doc.build()), EXTERNAL_MCE_NOTE);
        }
    }

    // 2. Neither property named _MarkAsFinal (no _MarkAsFinal candidate anywhere in the part) ->
    // credited negative in both shapes (Other with inner AlternateContent; whole Other wrapped in
    // AlternateContent).
    let direct_mark = r#"<property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="2" name="_MarkAsFinal"><vt:bool>true</vt:bool></property>"#;
    for extra in [other_with_inner_alt, whole_other_in_alt] {
        let mut doc = s1_fixture();
        bind_mc_w14(&mut doc);
        replace_part_text(&mut doc, "docProps/custom.xml", direct_mark, extra);
        assert_s1_credited_negative_without_rule_skip(&validate_bytes(&doc.build()));
    }

    // 3. Control: one arm genuinely introduces a second _MarkAsFinal property -> withholds cleanly.
    const COMPETING_FLAG_NOTE: &str = concat!(
        "NUM-MARK-FINAL-PICTURE-BULLETS was skipped because the _MarkAsFinal property ",
        "could not be established (a possible <property> under <mc:Choice> was not decided)",
    );
    let competing_second_flag = concat!(
        r#"<mc:AlternateContent>"#,
        r#"<mc:Choice Requires="w14"><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="_MarkAsFinal"><vt:bool>false</vt:bool></property></mc:Choice>"#,
        r#"<mc:Fallback><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="Other"><vt:bool>false</vt:bool></property></mc:Fallback>"#,
        r#"</mc:AlternateContent>"#,
    );
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        bind_mc_w14(&mut doc);
        replace_part_text(&mut doc, "docProps/custom.xml", "</Properties>", &format!("{competing_second_flag}</Properties>"));
        assert_exact_withheld(&validate_bytes(&doc.build()), COMPETING_FLAG_NOTE);
    }

    // 4. Control: AlternateContent directly inside _MarkAsFinal alters the selected property -> withholds cleanly.
    const INNER_MCE_NOTE: &str = concat!(
        "NUM-MARK-FINAL-PICTURE-BULLETS was skipped because the _MarkAsFinal property ",
        "could not be established (unsupported Markup Compatibility context on or inside <mc:AlternateContent>)",
    );
    let mut alt_in_selected = s1_fixture();
    bind_mc_w14(&mut alt_in_selected);
    replace_part_text(
        &mut alt_in_selected,
        "docProps/custom.xml",
        "<vt:bool>true</vt:bool>",
        r#"<mc:AlternateContent><mc:Choice Requires="w14"><vt:bool>true</vt:bool></mc:Choice><mc:Fallback><vt:bool>false</vt:bool></mc:Fallback></mc:AlternateContent>"#,
    );
    assert_exact_withheld(&validate_bytes(&alt_in_selected.build()), INNER_MCE_NOTE);
}

#[test]
fn n3_whitespace_character_data_inside_alternate_content_withholds_pair() {
    let (prefix, b0, b1, suffix) = s1_numbering_parts();

    // Whitespace-only direct content in any XML serialization withholds under the conservative
    // View (E1/E2) for both flag values.
    for ws in [" ", "&#32;", "&#x20;", "<![CDATA[ ]]>", "<![CDATA[\t\r\n]]>"] {
        let numbering = format!(
            r#"{prefix}<mc:AlternateContent>{ws}<mc:Choice Requires="w14">{b0}{b1}</mc:Choice><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>{suffix}"#
        );
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            doc.set("word/numbering.xml", numbering.clone());
            assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <w:numPicBullet> under <mc:Choice> was not decided");
        }
    }

    // N3b positive control: direct Boolean equivalence across text, CDATA, numeric references,
    // and comments/PIs through the single character adapter.
    for true_spelling in [
        "<vt:bool>true</vt:bool>",
        "<vt:bool><![CDATA[true]]></vt:bool>",
        "<vt:bool>&#x74;rue</vt:bool>",
        "<vt:bool>&#116;rue</vt:bool>",
        "<vt:bool>tr<!-- -->ue</vt:bool>",
        "<vt:bool>tr<?pi?>ue</vt:bool>",
        "<vt:bool>1</vt:bool>",
        "<vt:bool>&#x31;</vt:bool>",
        "<vt:bool><![CDATA[ 1 ]]></vt:bool>",
    ] {
        let mut doc = s1_fixture();
        replace_part_text(&mut doc, "docProps/custom.xml", "<vt:bool>true</vt:bool>", true_spelling);
        assert_s1_observed_error(&validate_bytes(&doc.build()));
    }
    for false_spelling in [
        "<vt:bool>false</vt:bool>",
        "<vt:bool><![CDATA[false]]></vt:bool>",
        "<vt:bool>&#x66;alse</vt:bool>",
        "<vt:bool>fa<!-- -->lse</vt:bool>",
        "<vt:bool>fa<?pi?>lse</vt:bool>",
        "<vt:bool>0</vt:bool>",
        "<vt:bool>&#48;</vt:bool>",
        "<vt:bool><![CDATA[\t0\n]]></vt:bool>",
    ] {
        let mut doc = s1_fixture();
        replace_part_text(&mut doc, "docProps/custom.xml", "<vt:bool>true</vt:bool>", false_spelling);
        let report = validate_bytes(&doc.build());
        assert_s1_credited_negative_without_rule_skip(&report);
        assert!(report.coverage_notes.is_empty(), "{false_spelling}: {report:?}");
    }
}

#[test]
fn n3_non_whitespace_character_data_inside_alternate_content_withholds() {
    let (prefix, b0, b1, suffix) = s1_numbering_parts();

    // Non-whitespace or unreadable direct content in any XML serialization consistently withholds.
    for non_ws in ["A", "<![CDATA[A]]>", "&#65;", "&#x41;", "&amp;"] {
        let numbering = format!(
            r#"{prefix}<mc:AlternateContent>{non_ws}<mc:Choice Requires="w14">{b0}{b1}</mc:Choice><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>{suffix}"#
        );
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            doc.set("word/numbering.xml", numbering.clone());
            assert_withheld(&validate_bytes(&doc.build()));
        }
    }
}

#[test]
fn reverse_direction_controls_remain_unchanged() {
    // Original S1 bytes fire exactly once with no coverage notes.
    assert_s1_observed_error(&validate_bytes(S1_BYTES));

    // Appending a 25,000-PartName Override in S1 still reports XML-MALFORMED and withholds.
    {
        let mut doc = s1_fixture();
        let mut repeated = String::from("<Override");
        for i in 0..25_000usize {
            use std::fmt::Write;
            let _ = write!(repeated, r#" PartName="/k{i}""#);
        }
        repeated.push_str(r#" ContentType="application/xml"/>"#);
        replace_part_text(&mut doc, "[Content_Types].xml", "</Types>", &format!("{repeated}</Types>"));
        let report = validate_bytes(&doc.build());
        assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
        assert!(report.findings.iter().any(|f| f.rule == "XML-MALFORMED"), "{report:?}");
        assert_rule_skipped(&report);
    }

    // Numeric-reference TargetMode="Int&#101;rnal" establishes the internal edge.
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        replace_part_text(&mut doc, "_rels/.rels", r#"Target="docProps/custom.xml""#, r#"Target="docProps/custom.xml" TargetMode="Int&#101;rnal""#);
        let report = validate_bytes(&doc.build());
        if flag {
            assert_s1_observed_error(&report);
        } else {
            assert_s1_credited_negative_without_rule_skip(&report);
            assert!(report.coverage_notes.is_empty(), "{report:?}");
        }
    }

    // Rejected Default shadowed by canonical Overrides still establishes custom and numbering.
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        replace_part_text(
            &mut doc,
            "[Content_Types].xml",
            "</Types>",
            r#"<Default Extension="xml" ContentType="application/xml" extra="x"/></Types>"#,
        );
        let report = validate_bytes(&doc.build());
        if flag {
            assert_s1_observed_error(&report);
        } else {
            assert_s1_credited_negative_without_rule_skip(&report);
            assert!(report.coverage_notes.is_empty(), "{report:?}");
        }
    }

    // Unique Transitional main with default namespace and case-varied absolute target.
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        replace_part_text(&mut doc, "_rels/.rels", r#"Target="word/document.xml""#, r#"Target="/WORD/DOCUMENT.XML""#);
        let main = std::str::from_utf8(doc.get("word/document.xml"))
            .unwrap()
            .replace("<w:document ", r#"<document xmlns="http://schemas.openxmlformats.org/wordprocessingml/2006/main" "#)
            .replace("</w:document>", "</document>");
        doc.set("word/document.xml", main);
        let report = validate_bytes(&doc.build());
        if flag {
            assert_s1_observed_error(&report);
        } else {
            assert_s1_credited_negative_without_rule_skip(&report);
            assert!(report.coverage_notes.is_empty(), "{report:?}");
        }
    }

    // Coexisting definitions: one outside + one in each arm, and two in each arm (E2).
    let (prefix, b0, b1, suffix) = s1_numbering_parts();
    for numbering in [
        format!(
            r#"{prefix}{b0}<mc:AlternateContent><mc:Choice Requires="w14">{b1}</mc:Choice><mc:Fallback>{b1}</mc:Fallback></mc:AlternateContent>{suffix}"#
        ),
        format!(
            r#"{prefix}<mc:AlternateContent><mc:Choice Requires="w14">{b0}{b1}</mc:Choice><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>{suffix}"#
        ),
    ] {
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            doc.set("word/numbering.xml", numbering.clone());
            assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <w:numPicBullet> under <mc:Choice> was not decided");
        }
    }
}

#[test]
fn u1_n2_separate_replay_and_controls() {
    let bind_mc_w14 = |doc: &mut Doc| {
        replace_part_text(
            doc,
            "docProps/custom.xml",
            r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes""#,
            concat!(
                r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes" "#,
                r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" "#,
                r#"xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#,
            ),
        );
    };

    let other_with_inner_alt = concat!(
        r#"<property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="Other">"#,
        r#"<mc:AlternateContent><mc:Choice Requires="w14"><vt:bool>true</vt:bool></mc:Choice><mc:Fallback><vt:bool>false</vt:bool></mc:Fallback></mc:AlternateContent>"#,
        r#"</property>"#,
    );
    let whole_other_in_alt = concat!(
        r#"<mc:AlternateContent>"#,
        r#"<mc:Choice Requires="w14"><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="Other"><vt:bool>true</vt:bool></property></mc:Choice>"#,
        r#"<mc:Fallback><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="Other"><vt:bool>false</vt:bool></property></mc:Fallback>"#,
        r#"</mc:AlternateContent>"#,
    );

    // U-1 / D3 pending-MF-5 replay: all four N2a/N2b reports withhold cleanly (E:66-68).
    for extra in [other_with_inner_alt, whole_other_in_alt] {
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            bind_mc_w14(&mut doc);
            replace_part_text(&mut doc, "docProps/custom.xml", "</Properties>", &format!("{extra}</Properties>"));
            assert_clean_withheld(&validate_bytes(&doc.build()), "unsupported Markup Compatibility context");
        }
    }

    // T:954-961 control (N2c): neither property named _MarkAsFinal -> credited negative in both shapes.
    let direct_mark = r#"<property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="2" name="_MarkAsFinal"><vt:bool>true</vt:bool></property>"#;
    for extra in [other_with_inner_alt, whole_other_in_alt] {
        let mut doc = s1_fixture();
        bind_mc_w14(&mut doc);
        replace_part_text(&mut doc, "docProps/custom.xml", direct_mark, extra);
        assert_s1_credited_negative_without_rule_skip(&validate_bytes(&doc.build()));
    }

    // T:963-976 control (N2d): competing second _MarkAsFinal in one arm -> W/W.
    let competing_second_flag = concat!(
        r#"<mc:AlternateContent>"#,
        r#"<mc:Choice Requires="w14"><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="_MarkAsFinal"><vt:bool>false</vt:bool></property></mc:Choice>"#,
        r#"<mc:Fallback><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="Other"><vt:bool>false</vt:bool></property></mc:Fallback>"#,
        r#"</mc:AlternateContent>"#,
    );
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        bind_mc_w14(&mut doc);
        replace_part_text(&mut doc, "docProps/custom.xml", "</Properties>", &format!("{competing_second_flag}</Properties>"));
        assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <property> under <mc:Choice> was not decided");
    }

    // T:978-988 control: AlternateContent directly inside _MarkAsFinal -> W.
    let mut alt_in_selected = s1_fixture();
    bind_mc_w14(&mut alt_in_selected);
    replace_part_text(
        &mut alt_in_selected,
        "docProps/custom.xml",
        "<vt:bool>true</vt:bool>",
        r#"<mc:AlternateContent><mc:Choice Requires="w14"><vt:bool>true</vt:bool></mc:Choice><mc:Fallback><vt:bool>false</vt:bool></mc:Fallback></mc:AlternateContent>"#,
    );
    assert_clean_withheld(&validate_bytes(&alt_in_selected.build()), "unsupported Markup Compatibility context");
}

#[test]
fn n5_ignorable_box_inside_fallback_withholds_for_both_flag_values() {
    let (prefix, b0, b1, suffix) = s1_numbering_parts();
    let prefix_with_x = prefix.replacen("mc:Ignorable=\"w14 w15\"", "xmlns:x=\"urn:example-x\" mc:Ignorable=\"w14 w15 x\"", 1);
    let suffix_both_zero = suffix.replace(r#"<w:lvlPicBulletId w:val="1"/>"#, r#"<w:lvlPicBulletId w:val="0"/>"#);

    // Original N5 construction (both levels pointing at bullet 0 so Fallback omitting bullet 1 has no dangling ref).
    let numbering_both_zero = format!(
        concat!(
            r#"{prefix}"#,
            r#"<mc:AlternateContent><mc:Choice Requires="x">{b0}{b1}</mc:Choice><mc:Fallback/></mc:AlternateContent>"#,
            r#"<mc:AlternateContent><mc:Choice Requires="x"/><mc:Fallback>{b0}<x:box>{b1}</x:box></mc:Fallback></mc:AlternateContent>"#,
            r#"{suffix}"#,
        ),
        prefix = prefix_with_x,
        b0 = b0,
        b1 = b1,
        suffix = suffix_both_zero,
    );
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        doc.set("word/numbering.xml", numbering_both_zero.clone());
        assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <w:numPicBullet> under <mc:Choice> was not decided");
    }

    // Controls with both levels pointing at bullet 0: direct pair fires / negative; sole-0 is credited negative.
    for flag in [true, false] {
        let mut pair_doc = s1_fixture();
        set_s1_flag(&mut pair_doc, flag);
        pair_doc.set("word/numbering.xml", format!("{prefix_with_x}{b0}{b1}{suffix_both_zero}"));
        let pair_report = validate_bytes(&pair_doc.build());
        assert_s1_established_for_flag(&pair_report, flag);
        assert!(pair_report.coverage_notes.is_empty(), "direct pair flag={flag}: {pair_report:?}");

        let mut sole_doc = s1_fixture();
        set_s1_flag(&mut sole_doc, flag);
        sole_doc.set("word/numbering.xml", format!("{prefix_with_x}{b0}{suffix_both_zero}"));
        let sole_report = validate_bytes(&sole_doc.build());
        assert_s1_credited_negative_without_rule_skip(&sole_report);
        assert!(sole_report.coverage_notes.is_empty(), "sole-0 flag={flag}: {sole_report:?}");
    }

    // Retain the level-1-referenced variant as well -> W/W.
    let numbering = format!(
        concat!(
            r#"{prefix}"#,
            r#"<mc:AlternateContent><mc:Choice Requires="x">{b0}{b1}</mc:Choice><mc:Fallback/></mc:AlternateContent>"#,
            r#"<mc:AlternateContent><mc:Choice Requires="x"/><mc:Fallback>{b0}<x:box>{b1}</x:box></mc:Fallback></mc:AlternateContent>"#,
            r#"{suffix}"#,
        ),
        prefix = prefix_with_x,
        b0 = b0,
        b1 = b1,
        suffix = suffix,
    );
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        doc.set("word/numbering.xml", numbering.clone());
        assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <w:numPicBullet> under <mc:Choice> was not decided");
    }
}

#[test]
fn n6_process_content_wrapper_flag_withholds_with_and_without_direct_flag() {
    let bind_process_content = |doc: &mut Doc| {
        replace_part_text(
            doc,
            "docProps/custom.xml",
            r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes""#,
            concat!(
                r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes" "#,
                r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" "#,
                r#"xmlns:x="urn:example-x" "#,
                r#"mc:Ignorable="x" mc:ProcessContent="x:wrap""#,
            ),
        );
    };
    let wrapped_flag_empty_choice = |val: &str| {
        format!(
            concat!(
                r#"<mc:AlternateContent><mc:Choice Requires="x"/>"#,
                r#"<mc:Fallback><x:wrap><property fmtid="{{D5CDD505-2E9C-101B-9397-08002B2CF9AE}}" pid="3" name="_MarkAsFinal"><vt:bool>{val}</vt:bool></property></x:wrap></mc:Fallback>"#,
                r#"</mc:AlternateContent>"#,
            ),
            val = val,
        )
    };
    let wrapped_flag_other_choice = |val: &str| {
        format!(
            concat!(
                r#"<mc:AlternateContent>"#,
                r#"<mc:Choice Requires="x"><property fmtid="{{D5CDD505-2E9C-101B-9397-08002B2CF9AE}}" pid="3" name="Other"><vt:bool>false</vt:bool></property></mc:Choice>"#,
                r#"<mc:Fallback><x:wrap><property fmtid="{{D5CDD505-2E9C-101B-9397-08002B2CF9AE}}" pid="3" name="_MarkAsFinal"><vt:bool>{val}</vt:bool></property></x:wrap></mc:Fallback>"#,
                r#"</mc:AlternateContent>"#,
            ),
            val = val,
        )
    };
    let direct_mark = r#"<property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="2" name="_MarkAsFinal"><vt:bool>true</vt:bool></property>"#;

    // N6a: direct flag (true/false) + second flag in Fallback wrapper named by mc:ProcessContent,
    // covering both the original Other-Choice + boxed true pid 3 shape and empty-Choice + boxed false.
    for block in [wrapped_flag_other_choice("true"), wrapped_flag_other_choice("false"), wrapped_flag_empty_choice("false")] {
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            bind_process_content(&mut doc);
            replace_part_text(&mut doc, "docProps/custom.xml", "</Properties>", &format!("{block}</Properties>"));
            assert_clean_withheld(&validate_bytes(&doc.build()), "root element has an unsettled Markup Compatibility context");
        }
    }

    // N6b: N6a without the direct flag (original Other-Choice + boxed true pid 3 and both empty-Choice values).
    for block in
        [wrapped_flag_other_choice("true"), wrapped_flag_other_choice("false"), wrapped_flag_empty_choice("true"), wrapped_flag_empty_choice("false")]
    {
        let mut doc = s1_fixture();
        bind_process_content(&mut doc);
        replace_part_text(&mut doc, "docProps/custom.xml", direct_mark, &block);
        assert_clean_withheld(&validate_bytes(&doc.build()), "root element has an unsettled Markup Compatibility context");
    }

    // Control: unwrapped duplicate _MarkAsFinal (pid 2 + pid 3) retains independent PROP-DUP-NAME Fail + rule skipped.
    let unwrapped_dup = r#"<property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="_MarkAsFinal"><vt:bool>true</vt:bool></property>"#;
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        replace_part_text(&mut doc, "docProps/custom.xml", "</Properties>", &format!("{unwrapped_dup}</Properties>"));
        assert_independent_failure(doc, "PROP-DUP-NAME");
    }
}

#[test]
fn n7_malformed_alternate_content_variants_withhold_for_both_flag_values() {
    let bind_mc = |doc: &mut Doc| {
        replace_part_text(
            doc,
            "docProps/custom.xml",
            r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes""#,
            concat!(
                r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes" "#,
                r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006""#,
            ),
        );
    };
    let direct_mark = r#"<property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="2" name="_MarkAsFinal"><vt:bool>true</vt:bool></property>"#;

    for val in ["true", "false"] {
        let prop =
            format!(r#"<property fmtid="{{D5CDD505-2E9C-101B-9397-08002B2CF9AE}}" pid="2" name="_MarkAsFinal"><vt:bool>{val}</vt:bool></property>"#);
        let custom_variants = [
            // No Choice at all.
            format!(r#"<mc:AlternateContent><mc:Fallback>{prop}</mc:Fallback></mc:AlternateContent>"#),
            // Missing Requires.
            format!(r#"<mc:AlternateContent><mc:Choice>{prop}</mc:Choice><mc:Fallback>{prop}</mc:Fallback></mc:AlternateContent>"#),
            // Empty Requires.
            format!(r#"<mc:AlternateContent><mc:Choice Requires="">{prop}</mc:Choice><mc:Fallback>{prop}</mc:Fallback></mc:AlternateContent>"#),
            // Unbound Requires prefix.
            format!(
                r#"<mc:AlternateContent><mc:Choice Requires="unbound">{prop}</mc:Choice><mc:Fallback>{prop}</mc:Fallback></mc:AlternateContent>"#
            ),
            // Invalid NCName Requires.
            format!(r#"<mc:AlternateContent><mc:Choice Requires="1bad">{prop}</mc:Choice><mc:Fallback>{prop}</mc:Fallback></mc:AlternateContent>"#),
            // Reserved xmlns prefix in Requires.
            format!(r#"<mc:AlternateContent><mc:Choice Requires="xmlns">{prop}</mc:Choice><mc:Fallback>{prop}</mc:Fallback></mc:AlternateContent>"#),
        ];
        for block in custom_variants {
            let mut doc = s1_fixture();
            bind_mc(&mut doc);
            replace_part_text(&mut doc, "docProps/custom.xml", direct_mark, &block);
            assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <property> under <mc:");
        }
    }

    // Same malformed block shapes in numbering with both flag values.
    let (prefix, b0, b1, suffix) = s1_numbering_parts();
    let numbering_variants = [
        format!(r#"{prefix}<mc:AlternateContent><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>{suffix}"#),
        format!(r#"{prefix}<mc:AlternateContent><mc:Choice>{b0}{b1}</mc:Choice><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>{suffix}"#),
        format!(
            r#"{prefix}<mc:AlternateContent><mc:Choice Requires="">{b0}{b1}</mc:Choice><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>{suffix}"#
        ),
        format!(
            r#"{prefix}<mc:AlternateContent><mc:Choice Requires="unbound">{b0}{b1}</mc:Choice><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>{suffix}"#
        ),
        format!(
            r#"{prefix}<mc:AlternateContent><mc:Choice Requires="1bad">{b0}{b1}</mc:Choice><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>{suffix}"#
        ),
        format!(
            r#"{prefix}<mc:AlternateContent><mc:Choice Requires="xmlns">{b0}{b1}</mc:Choice><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>{suffix}"#
        ),
    ];
    for numbering in numbering_variants {
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            doc.set("word/numbering.xml", numbering.clone());
            assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <w:numPicBullet> under <mc:");
        }
    }
}

#[test]
fn n8_long_uri_required_many_times_withholds_across_series() {
    use std::fmt::Write;
    let (prefix, b0, b1, suffix) = s1_numbering_parts();
    let long_uri = format!("http://example.invalid/{}", "a".repeat(16_384));
    let prefix_with_long = prefix.replacen("mc:Ignorable=", &format!(r#"xmlns:p="{long_uri}" mc:Ignorable="#), 1);

    // 1. Actual N8 repeated-token single-Requires shape (L=16,384, T=1,024 / 2,048 / 4,096) for both flags.
    for tokens in [1_024usize, 2_048, 4_096] {
        let mut req = String::with_capacity(tokens * 2);
        for i in 0..tokens {
            if i > 0 {
                req.push(' ');
            }
            req.push('p');
        }
        let numbering = format!(
            r#"{prefix_with_long}<mc:AlternateContent><mc:Choice Requires="{req}">{b0}{b1}</mc:Choice><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>{suffix}"#
        );
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            doc.set("word/numbering.xml", numbering.clone());
            assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <w:numPicBullet> under <mc:Choice> was not decided");
        }
    }

    // 2. Varying-arms series (1,024 / 2,048 / 4,096 Choice arms) for both flags.
    for arms in [1_024usize, 2_048, 4_096] {
        let mut numbering = String::with_capacity(prefix_with_long.len() + arms * 40 + b0.len() * 2 + b1.len() * 2 + suffix.len() + 128);
        numbering.push_str(&prefix_with_long);
        numbering.push_str("<mc:AlternateContent>");
        let _ = write!(numbering, r#"<mc:Choice Requires="p">{b0}{b1}</mc:Choice>"#);
        for _ in 1..arms {
            numbering.push_str(r#"<mc:Choice Requires="p"/>"#);
        }
        let _ = write!(numbering, "<mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>");
        numbering.push_str(&suffix);

        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            doc.set("word/numbering.xml", numbering.clone());
            assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <w:numPicBullet> under <mc:Choice> was not decided");
        }
    }
}

#[test]
fn n9_preceding_shadow_arm_namespaces_do_not_change_outcome() {
    use std::fmt::Write;
    let (prefix, b0, b1, suffix) = s1_numbering_parts();
    let mut ns_decls = String::new();
    for i in 0..8 {
        let _ = write!(ns_decls, r#" xmlns:u{i}="urn:example-n9-cap-{i}""#);
    }
    let prefix_with_caps = prefix.replacen("mc:Ignorable=", &format!("{ns_decls} mc:Ignorable="), 1);

    // 1. Original N9 slot-exhaustion fixture: empty first w15 Choice and Fallback, second (shadowed)
    // w15 Choice holding a nested pair-versus-empty block requiring 8 fresh URIs u0..u7, followed by
    // the w14 complementary siblings -> W/W (no slots remain).
    let original_n9 = format!(
        concat!(
            r#"{prefix}"#,
            r#"<mc:AlternateContent>"#,
            r#"<mc:Choice Requires="w15"/>"#,
            r#"<mc:Choice Requires="w15"><mc:AlternateContent><mc:Choice Requires="u0 u1 u2 u3 u4 u5 u6 u7">{b0}{b1}</mc:Choice><mc:Fallback/></mc:AlternateContent></mc:Choice>"#,
            r#"<mc:Fallback/>"#,
            r#"</mc:AlternateContent>"#,
            r#"<mc:AlternateContent><mc:Choice Requires="w14">{b0}{b1}</mc:Choice><mc:Fallback/></mc:AlternateContent>"#,
            r#"<mc:AlternateContent><mc:Choice Requires="w14"/><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>"#,
            r#"{suffix}"#,
        ),
        prefix = prefix_with_caps,
        b0 = b0,
        b1 = b1,
        suffix = suffix,
    );

    // 2. Reverse control 1: nested 8-URI block replaced by the raw pair in the shadowed w15 Choice -> W/W.
    let reverse_raw_pair = format!(
        concat!(
            r#"{prefix}"#,
            r#"<mc:AlternateContent>"#,
            r#"<mc:Choice Requires="w15"/>"#,
            r#"<mc:Choice Requires="w15">{b0}{b1}</mc:Choice>"#,
            r#"<mc:Fallback/>"#,
            r#"</mc:AlternateContent>"#,
            r#"<mc:AlternateContent><mc:Choice Requires="w14">{b0}{b1}</mc:Choice><mc:Fallback/></mc:AlternateContent>"#,
            r#"<mc:AlternateContent><mc:Choice Requires="w14"/><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>"#,
            r#"{suffix}"#,
        ),
        prefix = prefix_with_caps,
        b0 = b0,
        b1 = b1,
        suffix = suffix,
    );

    // 3. Reverse control 2: preceding w15 block empty in both arms -> W/W.
    let reverse_empty_preceding = format!(
        concat!(
            r#"{prefix}"#,
            r#"<mc:AlternateContent><mc:Choice Requires="w15"/><mc:Fallback/></mc:AlternateContent>"#,
            r#"<mc:AlternateContent><mc:Choice Requires="w14">{b0}{b1}</mc:Choice><mc:Fallback/></mc:AlternateContent>"#,
            r#"<mc:AlternateContent><mc:Choice Requires="w14"/><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>"#,
            r#"{suffix}"#,
        ),
        prefix = prefix_with_caps,
        b0 = b0,
        b1 = b1,
        suffix = suffix,
    );

    for numbering in [original_n9, reverse_raw_pair, reverse_empty_preceding] {
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            doc.set("word/numbering.xml", numbering.clone());
            assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <w:numPicBullet> under <mc:Choice> was not decided");
        }
    }
}

/// Restored 12-prefix N9 shape from build head `6a005434a` (T:1399-1432): an empty second Choice
/// requiring `w14 c0 .. c11` placed after an empty `w14` Choice before complementary `w14` siblings.
#[test]
fn n9_twelve_prefix_unreachable_choice_withholds_for_both_flag_values() {
    use std::fmt::Write;
    let (prefix, b0, b1, suffix) = s1_numbering_parts();
    let mut ns_decls = String::new();
    for i in 0..12 {
        let _ = write!(ns_decls, r#" xmlns:c{i}="urn:example-cap-{i}""#);
    }
    let prefix_with_caps = prefix.replacen("mc:Ignorable=", &format!("{ns_decls} mc:Ignorable="), 1);
    let shadow_block = concat!(
        r#"<mc:AlternateContent>"#,
        r#"<mc:Choice Requires="w14"/>"#,
        r#"<mc:Choice Requires="w14 c0 c1 c2 c3 c4 c5 c6 c7 c8 c9 c10 c11"/>"#,
        r#"<mc:Fallback/>"#,
        r#"</mc:AlternateContent>"#,
    );
    let numbering = format!(
        concat!(
            r#"{prefix}{shadow}"#,
            r#"<mc:AlternateContent><mc:Choice Requires="w14">{b0}{b1}</mc:Choice><mc:Fallback/></mc:AlternateContent>"#,
            r#"<mc:AlternateContent><mc:Choice Requires="w14"/><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>"#,
            r#"{suffix}"#,
        ),
        prefix = prefix_with_caps,
        shadow = shadow_block,
        b0 = b0,
        b1 = b1,
        suffix = suffix,
    );
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        doc.set("word/numbering.xml", numbering.clone());
        assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <w:numPicBullet> under <mc:Choice> was not decided");
    }
}

#[test]
fn e2_whole_property_agreement_complementary_siblings_and_first_plus_other() {
    let bind_mc_w14 = |doc: &mut Doc| {
        replace_part_text(
            doc,
            "docProps/custom.xml",
            r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes""#,
            concat!(
                r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes" "#,
                r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" "#,
                r#"xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#,
            ),
        );
    };
    let direct_mark = r#"<property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="2" name="_MarkAsFinal"><vt:bool>true</vt:bool></property>"#;

    // 1. Whole-property agreement (including N3 whitespace spellings around Choice) -> W/W.
    for val in ["true", "false"] {
        let prop =
            format!(r#"<property fmtid="{{D5CDD505-2E9C-101B-9397-08002B2CF9AE}}" pid="2" name="_MarkAsFinal"><vt:bool>{val}</vt:bool></property>"#);
        for ws in ["", " ", "&#32;", "<![CDATA[ ]]>"] {
            let block = format!(
                r#"<mc:AlternateContent>{ws}<mc:Choice Requires="w14">{prop}</mc:Choice><mc:Fallback>{prop}</mc:Fallback></mc:AlternateContent>"#
            );
            let mut doc = s1_fixture();
            bind_mc_w14(&mut doc);
            replace_part_text(&mut doc, "docProps/custom.xml", direct_mark, &block);
            assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <property> under <mc:Choice> was not decided");
        }

        // 2. Complementary property siblings supplying one flag -> W/W.
        let siblings = format!(
            concat!(
                r#"<mc:AlternateContent><mc:Choice Requires="w14">{prop}</mc:Choice><mc:Fallback/></mc:AlternateContent>"#,
                r#"<mc:AlternateContent><mc:Choice Requires="w14"/><mc:Fallback>{prop}</mc:Fallback></mc:AlternateContent>"#,
            ),
            prop = prop,
        );
        let mut doc = s1_fixture();
        bind_mc_w14(&mut doc);
        replace_part_text(&mut doc, "docProps/custom.xml", direct_mark, &siblings);
        assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <property> under <mc:Choice> was not decided");
    }

    // 3. First-plus-Other negative (no _MarkAsFinal anywhere) -> credited negative.
    let first_plus_other = concat!(
        r#"<property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="2" name="First"><vt:bool>true</vt:bool></property>"#,
        r#"<mc:AlternateContent>"#,
        r#"<mc:Choice Requires="w14"><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="Other"><vt:bool>true</vt:bool></property></mc:Choice>"#,
        r#"<mc:Fallback><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="Other"><vt:bool>false</vt:bool></property></mc:Fallback>"#,
        r#"</mc:AlternateContent>"#,
    );
    let mut doc = s1_fixture();
    bind_mc_w14(&mut doc);
    replace_part_text(&mut doc, "docProps/custom.xml", direct_mark, first_plus_other);
    assert_s1_credited_negative_without_rule_skip(&validate_bytes(&doc.build()));
}

#[test]
fn addendum_1_approved_losses_withhold_conservatively() {
    let bind_mc_w14 = |doc: &mut Doc| {
        replace_part_text(
            doc,
            "docProps/custom.xml",
            r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes""#,
            concat!(
                r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes" "#,
                r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" "#,
                r#"xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#,
            ),
        );
    };
    let direct_mark = r#"<property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="2" name="_MarkAsFinal"><vt:bool>true</vt:bool></property>"#;

    // (i) Asymmetric whole-flag negatives (in one arm, absent in the other, both orders) -> W/W.
    for val in ["true", "false"] {
        let prop =
            format!(r#"<property fmtid="{{D5CDD505-2E9C-101B-9397-08002B2CF9AE}}" pid="2" name="_MarkAsFinal"><vt:bool>{val}</vt:bool></property>"#);
        for block in [
            format!(r#"<mc:AlternateContent><mc:Choice Requires="w14">{prop}</mc:Choice><mc:Fallback/></mc:AlternateContent>"#),
            format!(r#"<mc:AlternateContent><mc:Choice Requires="w14"/><mc:Fallback>{prop}</mc:Fallback></mc:AlternateContent>"#),
        ] {
            let mut doc = s1_fixture();
            bind_mc_w14(&mut doc);
            replace_part_text(&mut doc, "docProps/custom.xml", direct_mark, &block);
            assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <property> under <mc:");
        }
    }

    // (ii) Extra root directives mc:PreserveElements / mc:PreserveAttributes on numbering and custom roots -> W/W.
    for directive in [r#"mc:PreserveElements="w14:*""#, r#"mc:PreserveAttributes="w14:*""#] {
        for flag in [true, false] {
            let mut num_doc = s1_fixture();
            set_s1_flag(&mut num_doc, flag);
            replace_part_text(&mut num_doc, "word/numbering.xml", r#"mc:Ignorable="w14 w15""#, &format!(r#"mc:Ignorable="w14 w15" {directive}"#));
            assert_clean_withheld(&validate_bytes(&num_doc.build()), "unsettled Markup Compatibility context");

            let mut custom_doc = s1_fixture();
            set_s1_flag(&mut custom_doc, flag);
            bind_mc_w14(&mut custom_doc);
            replace_part_text(
                &mut custom_doc,
                "docProps/custom.xml",
                r#"xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#,
                &format!(r#"xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" {directive}"#),
            );
            assert_clean_withheld(&validate_bytes(&custom_doc.build()), "unsettled Markup Compatibility context");
        }
    }

    // (iii) MCE attribute on a selected non-Boolean value -> Withheld (plain non-Boolean stays Pass).
    let mut mce_non_bool = s1_fixture();
    bind_mc_w14(&mut mce_non_bool);
    replace_part_text(&mut mce_non_bool, "docProps/custom.xml", "<vt:bool>true</vt:bool>", r#"<vt:lpwstr mc:Ignorable="w14">true</vt:lpwstr>"#);
    assert_clean_withheld(&validate_bytes(&mce_non_bool.build()), "unsupported Markup Compatibility context");
}

#[test]
fn e3_d5_case_variant_and_type_boundaries() {
    // Case-variant with readable Boolean false -> credited negative.
    for val in ["false", "0"] {
        let mut doc = s1_fixture();
        replace_part_text(&mut doc, "docProps/custom.xml", r#"name="_MarkAsFinal""#, r#"name="_markasfinal""#);
        replace_part_text(&mut doc, "docProps/custom.xml", "<vt:bool>true</vt:bool>", &format!("<vt:bool>{val}</vt:bool>"));
        let report = validate_bytes(&doc.build());
        assert_s1_credited_negative_without_rule_skip(&report);
        assert!(report.coverage_notes.is_empty(), "{val}: {report:?}");
    }

    // Case-variant with readable Boolean true -> Withheld pending MF-7.
    for val in ["true", "1"] {
        let mut doc = s1_fixture();
        replace_part_text(&mut doc, "docProps/custom.xml", r#"name="_MarkAsFinal""#, r#"name="_markasfinal""#);
        replace_part_text(&mut doc, "docProps/custom.xml", "<vt:bool>true</vt:bool>", &format!("<vt:bool>{val}</vt:bool>"));
        assert_clean_withheld(&validate_bytes(&doc.build()), "case-variant boolean true is unmeasured");
    }

    // Case-variant with recognized non-Boolean variant type -> credited negative.
    {
        let mut doc = s1_fixture();
        replace_part_text(&mut doc, "docProps/custom.xml", r#"name="_MarkAsFinal""#, r#"name="_markasfinal""#);
        replace_part_text(&mut doc, "docProps/custom.xml", "<vt:bool>true</vt:bool>", "<vt:lpwstr>true</vt:lpwstr>");
        let report = validate_bytes(&doc.build());
        assert_s1_credited_negative_without_rule_skip(&report);
        assert!(report.coverage_notes.is_empty(), "{report:?}");
    }

    // Case-variant with unrecognized value type -> Withheld naming the element.
    {
        let mut doc = s1_fixture();
        replace_part_text(&mut doc, "docProps/custom.xml", r#"name="_MarkAsFinal""#, r#"name="_markasfinal""#);
        replace_part_text(&mut doc, "docProps/custom.xml", "<vt:bool>true</vt:bool>", "<vt:bogus/>");
        assert_clean_withheld(&validate_bytes(&doc.build()), "unrecognized value type <vt:bogus>");
    }

    // Case-variant competes with exact _MarkAsFinal -> independent PROP-DUP-NAME Fail + rule skipped.
    {
        let mut doc = s1_fixture();
        replace_part_text(
            &mut doc,
            "docProps/custom.xml",
            "</Properties>",
            r#"<property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="_markasfinal"><vt:bool>false</vt:bool></property></Properties>"#,
        );
        assert_independent_failure(doc, "PROP-DUP-NAME");
    }
}

#[test]
fn e4_deeper_bullets_without_mce_are_undecided() {
    let (prefix, b0, b1, suffix) = s1_numbering_parts();
    let suffix_one = suffix.replace(r#"<w:lvlPicBulletId w:val="1"/>"#, r#"<w:lvlPicBulletId w:val="0"/>"#);

    // 1 direct + 1 ordinary wrapped bullet -> W/W.
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        doc.set("word/numbering.xml", format!("{prefix}{b0}<w:extra>{b1}</w:extra>{suffix}"));
        assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <w:numPicBullet> under <w:extra> was not decided");
    }

    // 2 ordinary wrapped bullets -> W/W.
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        doc.set("word/numbering.xml", format!("{prefix}<w:extra>{b0}{b1}</w:extra>{suffix}"));
        assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <w:numPicBullet> under <w:extra> was not decided");
    }

    // 2 direct + 1 ordinary wrapped bullet -> fires / credited negative.
    let b2 = b1.replace(r#"w:numPicBulletId="1""#, r#"w:numPicBulletId="2""#);
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        doc.set("word/numbering.xml", format!("{prefix}{b0}{b1}<w:extra>{b2}</w:extra>{suffix}"));
        assert_s1_established_for_flag(&validate_bytes(&doc.build()), flag);
    }

    // 1 ordinary wrapped bullet total (0 direct, 1 undecided -> upper count < 2) -> credited negative.
    let mut doc = s1_fixture();
    doc.set("word/numbering.xml", format!("{prefix}<w:extra>{b0}</w:extra>{suffix_one}"));
    let report = validate_bytes(&doc.build());
    assert_s1_credited_negative_without_rule_skip(&report);
    assert!(report.coverage_notes.is_empty(), "{report:?}");
}

#[test]
fn e6_pinned_conservative_owner_alias_veto() {
    let encoded_alias = r#"<Relationship Id="rAlias" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="%2Fword/document.xml"/>"#;
    let plain_alias = r#"<Relationship Id="rAlias" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#;

    // Pinned conservative loss: %2Fword/document.xml competes with word/document.xml -> W/W.
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        replace_part_text(&mut doc, "_rels/.rels", "</Relationships>", &format!("{encoded_alias}</Relationships>"));
        assert_clean_withheld(&validate_bytes(&doc.build()), "main document owner is ambiguous because distinct officeDocument targets compete");
    }

    // Control: fresh ID with identical target word/document.xml -> fires / credited negative.
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        replace_part_text(&mut doc, "_rels/.rels", "</Relationships>", &format!("{plain_alias}</Relationships>"));
        assert_s1_established_for_flag(&validate_bytes(&doc.build()), flag);
    }
}

#[test]
fn e7_unsupported_mce_context_and_s2_attributes() {
    let (prefix, b0, b1, suffix) = s1_numbering_parts();
    let suffix_one = suffix.replace(r#"<w:lvlPicBulletId w:val="1"/>"#, r#"<w:lvlPicBulletId w:val="0"/>"#);

    // R Major 1 required construction: S1 + <mc:AlternateContent>A<mc:Fallback/></mc:AlternateContent> appended.
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        replace_part_text(
            &mut doc,
            "word/numbering.xml",
            "</w:numbering>",
            "<mc:AlternateContent>A<mc:Fallback/></mc:AlternateContent></w:numbering>",
        );
        assert_clean_withheld(&validate_bytes(&doc.build()), "unsupported Markup Compatibility context");
    }

    // MF-6 shape: block inside direct bullet.
    let inner_block = r#"<mc:AlternateContent><mc:Choice Requires="w14"/><mc:Fallback/></mc:AlternateContent>"#;
    let b0_with_block = b0.replacen("</w:numPicBullet>", &format!("{inner_block}</w:numPicBullet>"), 1);
    let b1_with_block = b1.replacen("</w:numPicBullet>", &format!("{inner_block}</w:numPicBullet>"), 1);

    // 2 direct bullets each containing a block -> W/W.
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        doc.set("word/numbering.xml", format!("{prefix}{b0_with_block}{b1_with_block}{suffix}"));
        assert_clean_withheld(&validate_bytes(&doc.build()), "unsupported Markup Compatibility context");
    }

    // 1 bullet total containing a block -> credited negative (structural exclusion 2).
    {
        let mut doc = s1_fixture();
        doc.set("word/numbering.xml", format!("{prefix}{b0_with_block}{suffix_one}"));
        assert_s1_credited_negative_without_rule_skip(&validate_bytes(&doc.build()));
    }

    // 2 clean direct bullets + 1 direct bullet containing a block (no external MCE) -> fires / negative.
    let b2_with_block = b1_with_block.replace(r#"w:numPicBulletId="1""#, r#"w:numPicBulletId="2""#);
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        doc.set("word/numbering.xml", format!("{prefix}{b0}{b1}{b2_with_block}{suffix}"));
        assert_s1_established_for_flag(&validate_bytes(&doc.build()), flag);
    }

    // 0 bullets + block inside <w:lvl> (corpus shape) -> credited negative (structural exclusion 2).
    {
        let mut doc = s1_fixture();
        let suffix_no_pic = suffix.replace(r#"<w:lvlPicBulletId w:val="0"/>"#, "").replace(r#"<w:lvlPicBulletId w:val="1"/>"#, "").replacen(
            "</w:lvl>",
            &format!("{inner_block}</w:lvl>"),
            1,
        );
        doc.set("word/numbering.xml", format!("{prefix}{suffix_no_pic}"));
        assert_s1_credited_negative_without_rule_skip(&validate_bytes(&doc.build()));
    }

    // S-2: MCE attribute on unrelated element below root -> W/W.
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        replace_part_text(
            &mut doc,
            "word/numbering.xml",
            r#"<w:abstractNum w:abstractNumId="0">"#,
            r#"<w:abstractNum w:abstractNumId="0" mc:Ignorable="w14">"#,
        );
        assert_clean_withheld(&validate_bytes(&doc.build()), "unsupported Markup Compatibility context");
    }

    // E1(5): MCE attribute on direct bullet, on direct property, and on vt:bool -> W/W.
    for flag in [true, false] {
        let mut bullet_attr = s1_fixture();
        set_s1_flag(&mut bullet_attr, flag);
        replace_part_text(
            &mut bullet_attr,
            "word/numbering.xml",
            r#"<w:numPicBullet w:numPicBulletId="0">"#,
            r#"<w:numPicBullet w:numPicBulletId="0" mc:Ignorable="w14">"#,
        );
        assert_clean_withheld(&validate_bytes(&bullet_attr.build()), "unsupported Markup Compatibility context");

        let mut prop_attr = s1_fixture();
        set_s1_flag(&mut prop_attr, flag);
        replace_part_text(
            &mut prop_attr,
            "docProps/custom.xml",
            r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes""#,
            concat!(
                r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes" "#,
                r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" "#,
                r#"xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#,
            ),
        );
        replace_part_text(&mut prop_attr, "docProps/custom.xml", r#"name="_MarkAsFinal">"#, r#"name="_MarkAsFinal" mc:Ignorable="w14">"#);
        assert_clean_withheld(&validate_bytes(&prop_attr.build()), "unsupported Markup Compatibility context");

        let mut bool_attr = s1_fixture();
        set_s1_flag(&mut bool_attr, flag);
        replace_part_text(
            &mut bool_attr,
            "docProps/custom.xml",
            r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes""#,
            concat!(
                r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes" "#,
                r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" "#,
                r#"xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#,
            ),
        );
        replace_part_text(&mut bool_attr, "docProps/custom.xml", "<vt:bool>", r#"<vt:bool mc:Ignorable="w14">"#);
        assert_clean_withheld(&validate_bytes(&bool_attr.build()), "unsupported Markup Compatibility context");
    }

    // E1(6): Extra nested _MarkAsFinal inside unrelated property (no MCE):
    // (a) alongside direct _MarkAsFinal -> independent PROP-DUP-NAME Fail + rule skipped;
    // (b) without direct _MarkAsFinal -> clean W/W.
    let direct_mark = r#"<property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="2" name="_MarkAsFinal"><vt:bool>true</vt:bool></property>"#;
    for val in ["true", "false"] {
        let nested_in_other = format!(
            concat!(
                r#"<property fmtid="{{D5CDD505-2E9C-101B-9397-08002B2CF9AE}}" pid="3" name="Other">"#,
                r#"<property fmtid="{{D5CDD505-2E9C-101B-9397-08002B2CF9AE}}" pid="4" name="_MarkAsFinal"><vt:bool>{val}</vt:bool></property>"#,
                r#"</property>"#,
            ),
            val = val,
        );
        let mut with_direct = s1_fixture();
        set_s1_flag(&mut with_direct, val == "true");
        replace_part_text(&mut with_direct, "docProps/custom.xml", "</Properties>", &format!("{nested_in_other}</Properties>"));
        let rep = validate_bytes(&with_direct.build());
        assert_eq!(rep.verdict, Verdict::Fail, "{rep:?}");
        assert!(rep.findings.iter().any(|f| f.rule == "PROP-DUP-NAME"), "{rep:?}");
        assert_rule_skipped(&rep);
        assert!(rep.coverage_notes.iter().any(|n| n.contains("a possible <property> under <property> was not decided")), "{rep:?}");

        let mut nested_only = s1_fixture();
        replace_part_text(&mut nested_only, "docProps/custom.xml", direct_mark, &nested_in_other);
        assert_clean_withheld(&validate_bytes(&nested_only.build()), "a possible <property> under <property> was not decided");
    }
}

#[test]
fn e8_root_ignorable_cap_boundaries_and_protected_namespaces() {
    use std::fmt::Write;

    // 1,024 vs 1,025 raw Ignorable bytes with bound prefix name (numbering root and custom root).
    for (len, should_settle) in [(1_024usize, true), (1_025, false)] {
        let pfx = "a".repeat(len);
        for flag in [true, false] {
            let mut num_doc = s1_fixture();
            set_s1_flag(&mut num_doc, flag);
            replace_part_text(
                &mut num_doc,
                "word/numbering.xml",
                r#"mc:Ignorable="w14 w15""#,
                &format!(r#"xmlns:{pfx}="urn:example-bound" mc:Ignorable="{pfx}""#),
            );
            let report = validate_bytes(&num_doc.build());
            if should_settle {
                assert_s1_established_for_flag(&report, flag);
                assert!(report.coverage_notes.is_empty(), "len={len} flag={flag}: {report:?}");
            } else {
                assert_clean_withheld(&report, "unsettled Markup Compatibility context");
            }

            let mut custom_doc = s1_fixture();
            set_s1_flag(&mut custom_doc, flag);
            replace_part_text(
                &mut custom_doc,
                "docProps/custom.xml",
                r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes""#,
                &format!(
                    r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:{pfx}="urn:example-bound" mc:Ignorable="{pfx}""#
                ),
            );
            let report = validate_bytes(&custom_doc.build());
            if should_settle {
                assert_s1_established_for_flag(&report, flag);
                assert!(report.coverage_notes.is_empty(), "custom len={len} flag={flag}: {report:?}");
            } else {
                assert_clean_withheld(&report, "unsettled Markup Compatibility context");
            }
        }
    }

    // 64 vs 65 bound prefixes in mc:Ignorable (numbering root and custom root).
    for (count, should_settle) in [(64usize, true), (65, false)] {
        let mut decls = String::new();
        let mut list = String::new();
        for i in 0..count {
            let _ = write!(decls, r#" xmlns:p{i}="urn:example-p-{i}""#);
            if i > 0 {
                list.push(' ');
            }
            let _ = write!(list, "p{i}");
        }
        assert!(list.len() <= 1_024, "prefix list must stay under byte cap to isolate prefix-count cap");
        for flag in [true, false] {
            let mut num_doc = s1_fixture();
            set_s1_flag(&mut num_doc, flag);
            replace_part_text(&mut num_doc, "word/numbering.xml", r#"mc:Ignorable="w14 w15""#, &format!(r#"{decls} mc:Ignorable="{list}""#));
            let report = validate_bytes(&num_doc.build());
            if should_settle {
                assert_s1_established_for_flag(&report, flag);
                assert!(report.coverage_notes.is_empty(), "count={count} flag={flag}: {report:?}");
            } else {
                assert_clean_withheld(&report, "unsettled Markup Compatibility context");
            }

            let mut custom_doc = s1_fixture();
            set_s1_flag(&mut custom_doc, flag);
            replace_part_text(
                &mut custom_doc,
                "docProps/custom.xml",
                r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes""#,
                &format!(
                    r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"{decls} mc:Ignorable="{list}""#
                ),
            );
            let report = validate_bytes(&custom_doc.build());
            if should_settle {
                assert_s1_established_for_flag(&report, flag);
                assert!(report.coverage_notes.is_empty(), "custom count={count} flag={flag}: {report:?}");
            } else {
                assert_clean_withheld(&report, "unsettled Markup Compatibility context");
            }
        }
    }

    // Protected namespaces in numbering mc:Ignorable: w, v, o, r (E8 S-1).
    for pfx in ["w", "v", "o", "r"] {
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            replace_part_text(&mut doc, "word/numbering.xml", r#"mc:Ignorable="w14 w15""#, &format!(r#"mc:Ignorable="w14 {pfx}""#));
            assert_clean_withheld(&validate_bytes(&doc.build()), "unsettled Markup Compatibility context");
        }
    }

    // Protected namespaces in custom mc:Ignorable: custom-properties and variant types.
    for (decl, pfx) in [(r#"xmlns:cp="http://schemas.openxmlformats.org/officeDocument/2006/custom-properties""#, "cp"), ("", "vt")] {
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            replace_part_text(
                &mut doc,
                "docProps/custom.xml",
                r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes""#,
                &format!(
                    r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" {decl} mc:Ignorable="{pfx}""#
                ),
            );
            assert_clean_withheld(&validate_bytes(&doc.build()), "unsettled Markup Compatibility context");
        }
    }

    // Unbound or reserved prefix in mc:Ignorable -> independent XML-UNDECLARED-PREFIX Fail + rule skipped.
    for replacement in [r#"mc:Ignorable="w14 unbound""#, r#"mc:Ignorable="w14 xmlns""#] {
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            replace_part_text(&mut doc, "word/numbering.xml", r#"mc:Ignorable="w14 w15""#, replacement);
            assert_independent_failure(doc, "XML-UNDECLARED-PREFIX");
        }
    }

    // mc:MustUnderstand and duplicate mc:Ignorable via aliased mc prefix -> clean W/W.
    for replacement in [
        r#"mc:Ignorable="w14 w15" mc:MustUnderstand="w14""#,
        r#"xmlns:mc2="http://schemas.openxmlformats.org/markup-compatibility/2006" mc:Ignorable="w14" mc2:Ignorable="w15""#,
    ] {
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            replace_part_text(&mut doc, "word/numbering.xml", r#"mc:Ignorable="w14 w15""#, replacement);
            assert_clean_withheld(&validate_bytes(&doc.build()), "unsettled Markup Compatibility context");
        }
    }

    // Sentinel root context matching known corpus hit acdf18f541...: mc:Ignorable="w14 w15 w16se wp14".
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        replace_part_text(
            &mut doc,
            "word/numbering.xml",
            r#"mc:Ignorable="w14 w15""#,
            concat!(
                r#"xmlns:w16se="http://schemas.microsoft.com/office/word/2015/wordml/symex" "#,
                r#"xmlns:wp14="http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing" "#,
                r#"mc:Ignorable="w14 w15 w16se wp14""#,
            ),
        );
        let report = validate_bytes(&doc.build());
        assert_s1_established_for_flag(&report, flag);
        assert!(report.coverage_notes.is_empty(), "{report:?}");
    }
}

#[test]
fn e13_depth_512_vs_513_start_and_empty_probes() {
    let build_nested = |containers: usize, leaf: &str| -> String {
        let mut s = String::with_capacity(containers * 11 + leaf.len());
        for _ in 0..containers {
            s.push_str("<w:x>");
        }
        s.push_str(leaf);
        for _ in 0..containers {
            s.push_str("</w:x>");
        }
        s
    };

    // 510 containers -> leaf is at logical level 512 (root=1 + 510 + 1) -> fires / negative for both spellings.
    for leaf in ["<w:leaf></w:leaf>", "<w:leaf/>"] {
        let nested = build_nested(510, leaf);
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            replace_part_text(&mut doc, "word/numbering.xml", "</w:numbering>", &format!("{nested}</w:numbering>"));
            let report = validate_bytes(&doc.build());
            assert_s1_established_for_flag(&report, flag);
            assert!(report.coverage_notes.is_empty(), "leaf={leaf} flag={flag}: {report:?}");
        }
    }

    // 511 containers -> leaf is at logical level 513 -> W/W for BOTH Start/End and Empty spellings!
    for leaf in ["<w:leaf></w:leaf>", "<w:leaf/>"] {
        let nested = build_nested(511, leaf);
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            replace_part_text(&mut doc, "word/numbering.xml", "</w:numbering>", &format!("{nested}</w:numbering>"));
            assert_clean_withheld(&validate_bytes(&doc.build()), "numbering");
        }
    }

    // Going past depth 512 on an Empty leaf is a View failure: no structural exclusion even with 0 bullets.
    {
        let (prefix, _b0, _b1, suffix) = s1_numbering_parts();
        let suffix_no_pic = suffix.replace(r#"<w:lvlPicBulletId w:val="0"/>"#, "").replace(r#"<w:lvlPicBulletId w:val="1"/>"#, "");
        let nested = build_nested(511, "<w:leaf/>");
        let mut doc = s1_fixture();
        doc.set("word/numbering.xml", format!("{prefix}{nested}{suffix_no_pic}"));
        assert_clean_withheld(&validate_bytes(&doc.build()), "the numbering picture-bullet count could not be established");
    }

    // Custom properties at level 512 vs 513 (Start/End and Empty).
    let build_custom_nested = |containers: usize, leaf: &str| -> String {
        let mut s = String::with_capacity(containers * 7 + leaf.len());
        for _ in 0..containers {
            s.push_str("<x>");
        }
        s.push_str(leaf);
        for _ in 0..containers {
            s.push_str("</x>");
        }
        s
    };
    for (containers, should_pass) in [(510usize, true), (511, false)] {
        for leaf in ["<leaf></leaf>", "<leaf/>"] {
            let nested = build_custom_nested(containers, leaf);
            for flag in [true, false] {
                let mut doc = s1_fixture();
                set_s1_flag(&mut doc, flag);
                replace_part_text(&mut doc, "docProps/custom.xml", "</Properties>", &format!("{nested}</Properties>"));
                let report = validate_bytes(&doc.build());
                if should_pass {
                    assert_s1_established_for_flag(&report, flag);
                } else {
                    assert_clean_withheld(
                        &report,
                        "custom-properties XML was not fully examined|the _MarkAsFinal property could not be established"
                            .split('|')
                            .nth(usize::from(leaf == "<leaf/>"))
                            .unwrap(),
                    );
                }
            }
        }
    }
}

#[test]
fn e10_generic_early_exits_and_absent_main_behavior() {
    // 1. Generic Strict profile (no owner conflict): existing general note ONLY, no rule-specific note.
    {
        let mut doc = s1_fixture();
        replace_part_text(
            &mut doc,
            "_rels/.rels",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument",
            "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument",
        );
        let report = validate_bytes(&doc.build());
        assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
        assert!(report.coverage_notes.iter().any(|n| n.contains("Strict OOXML profile is unsupported")), "{report:?}");
        assert!(!report.coverage_notes.iter().any(|n| n.starts_with(RULE)), "must not emit rule note on generic exit: {report:?}");
        assert!(!report.checks_run.contains(&RULE), "{report:?}");
    }

    // 2. Generic unsupported owner root (no owner conflict): existing general note ONLY, no rule-specific note.
    {
        let mut doc = s1_fixture();
        doc.set("word/document.xml", format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:styles {NS}/>"#));
        let report = validate_bytes(&doc.build());
        assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
        assert!(!report.coverage_notes.is_empty(), "{report:?}");
        assert!(!report.coverage_notes.iter().any(|n| n.starts_with(RULE)), "must not emit rule note on generic exit: {report:?}");
        assert!(!report.checks_run.contains(&RULE), "{report:?}");
    }

    // 3. Main proven absent (NotEstablished) + custom clean -> rule credited (NoOwner answers False).
    {
        let mut doc = s1_fixture();
        replace_part_text(
            &mut doc,
            "_rels/.rels",
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            "",
        );
        let report = validate_bytes(&doc.build());
        assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
        assert!(report.findings.iter().any(|f| f.rule == "PKG-NO-MAIN"), "{report:?}");
        assert!(report.checks_run.contains(&RULE), "clean custom with proven-absent main must credit rule: {report:?}");
        assert!(!report.coverage_notes.iter().any(|n| n.starts_with(RULE)), "{report:?}");
    }

    // 4. Main proven absent (NotEstablished) + custom withheld -> rule still withholds (E10).
    {
        let mut doc = s1_fixture();
        replace_part_text(
            &mut doc,
            "_rels/.rels",
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            "",
        );
        replace_part_text(&mut doc, "docProps/custom.xml", "<vt:bool>true</vt:bool>", "<vt:bogus/>");
        let report = validate_bytes(&doc.build());
        assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
        assert!(report.findings.iter().any(|f| f.rule == "PKG-NO-MAIN"), "{report:?}");
        assert_rule_skipped(&report);
    }
}

#[test]
fn malformed_custom_suffix_f7_custom_main_and_clean_room_controls() {
    // Malformed suffix in custom.xml after valid _MarkAsFinal -> XML-MALFORMED Fail + rule skipped.
    {
        let mut doc = s1_fixture();
        replace_part_text(&mut doc, "docProps/custom.xml", "</Properties>", "<extra></wrong></Properties>");
        assert_independent_failure(doc, "XML-MALFORMED");
    }

    // F7 in custom.xml and main document with both flag values.
    for part in ["docProps/custom.xml", "word/document.xml"] {
        let close = if part.ends_with("custom.xml") { "</Properties>" } else { "</w:document>" };
        for (injection, expected_rule) in
            [("\u{0001}", "XML-INVALID-CHAR"), ("<u:other/>", "XML-UNDECLARED-PREFIX"), ("&#x0001;", "XML-INVALID-CHAR")]
        {
            for flag in [true, false] {
                let mut doc = s1_fixture();
                set_s1_flag(&mut doc, flag);
                replace_part_text(&mut doc, part, close, &format!("{injection}{close}"));
                let report = validate_bytes(&doc.build());
                assert_eq!(report.verdict, Verdict::Fail, "{part} {injection:?} flag={flag}: {report:?}");
                assert!(report.findings.iter().any(|f| f.rule == expected_rule), "{part} {injection:?} flag={flag}: {report:?}");
                assert_rule_skipped(&report);
            }
        }
    }

    // Predefined entity (&amp;) beside or inside vt:bool is normalized to non-whitespace '&' -> Withheld.
    for replacement in ["&amp;<vt:bool>true</vt:bool>", "<vt:bool>&amp;</vt:bool>"] {
        let mut doc = s1_fixture();
        replace_part_text(&mut doc, "docProps/custom.xml", "<vt:bool>true</vt:bool>", replacement);
        assert_clean_withheld(&validate_bytes(&doc.build()), "the _MarkAsFinal property could not be established");
    }

    // Clean-room controls derived from S1: S2 (flag false), S3 (0 bullets), M2 (1 bullet), M3c (no numbering part).
    {
        let mut s2 = s1_fixture();
        set_s1_flag(&mut s2, false);
        let report = validate_bytes(&s2.build());
        assert_s1_credited_negative_without_rule_skip(&report);
        assert!(report.coverage_notes.is_empty(), "S2: {report:?}");
    }
    {
        let (prefix, _b0, _b1, suffix) = s1_numbering_parts();
        let suffix_no_pic = suffix.replace(r#"<w:lvlPicBulletId w:val="0"/>"#, "").replace(r#"<w:lvlPicBulletId w:val="1"/>"#, "");
        let mut s3 = s1_fixture();
        s3.set("word/numbering.xml", format!("{prefix}{suffix_no_pic}"));
        let report = validate_bytes(&s3.build());
        assert_s1_credited_negative_without_rule_skip(&report);
        assert!(report.coverage_notes.is_empty(), "S3: {report:?}");
    }
    {
        let (prefix, b0, _b1, suffix) = s1_numbering_parts();
        let suffix_one = suffix.replace(r#"<w:lvlPicBulletId w:val="1"/>"#, r#"<w:lvlPicBulletId w:val="0"/>"#);
        let mut m2 = s1_fixture();
        m2.set("word/numbering.xml", format!("{prefix}{b0}{suffix_one}"));
        let report = validate_bytes(&m2.build());
        assert_s1_credited_negative_without_rule_skip(&report);
        assert!(report.coverage_notes.is_empty(), "M2: {report:?}");
    }
    {
        let mut m3c = s1_fixture();
        m3c.remove("word/numbering.xml");
        replace_part_text(
            &mut m3c,
            "word/_rels/document.xml.rels",
            r#"<Relationship Id="rId6" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
            "",
        );
        replace_part_text(
            &mut m3c,
            "[Content_Types].xml",
            r#"<Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/>"#,
            "",
        );
        // Also remove numbering references in document.xml so NUM-DANGLING does not fire on M3c.
        let doc_xml = std::str::from_utf8(m3c.get("word/document.xml")).unwrap().to_string();
        if let (Some(start), Some(end)) = (doc_xml.find("<w:numPr>"), doc_xml.rfind("</w:numPr>")) {
            let mut cleaned = String::new();
            let mut rest = doc_xml.as_str();
            while let Some(s) = rest.find("<w:numPr>") {
                cleaned.push_str(&rest[..s]);
                let after = &rest[s..];
                if let Some(e) = after.find("</w:numPr>") {
                    rest = &after[e + "</w:numPr>".len()..];
                } else {
                    break;
                }
            }
            cleaned.push_str(rest);
            let _ = (start, end);
            m3c.set("word/document.xml", cleaned);
        }
        let report = validate_bytes(&m3c.build());
        assert_s1_credited_negative_without_rule_skip(&report);
        assert!(report.coverage_notes.is_empty(), "M3c: {report:?}");
    }
}

/// Addendum §5 boundary probes — NO advance approval for credit loss; recorded explicitly in REPORT.md.
#[test]
fn addendum_5_boundary_case_probes_withhold_conservatively() {
    // §5(a): unnamed root MCE attribute (mc:Other) on numbering root -> W/W under E8.
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        replace_part_text(&mut doc, "word/numbering.xml", r#"mc:Ignorable="w14 w15""#, r#"mc:Ignorable="w14 w15" mc:Other="x""#);
        assert_clean_withheld(&validate_bytes(&doc.build()), "unsettled Markup Compatibility context");
    }

    // §5(b): MCE block nested inside a non-Boolean value (vt:vector) -> W under E7.
    let mut vec_doc = s1_fixture();
    replace_part_text(
        &mut vec_doc,
        "docProps/custom.xml",
        r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes""#,
        concat!(
            r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes" "#,
            r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" "#,
            r#"xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#,
        ),
    );
    replace_part_text(
        &mut vec_doc,
        "docProps/custom.xml",
        "<vt:bool>true</vt:bool>",
        r#"<vt:vector size="1" baseType="lpstr"><mc:AlternateContent><mc:Choice Requires="w14"><vt:lpstr>a</vt:lpstr></mc:Choice><mc:Fallback><vt:lpstr>b</vt:lpstr></mc:Fallback></mc:AlternateContent></vt:vector>"#,
    );
    assert_clean_withheld(&validate_bytes(&vec_doc.build()), "unsupported Markup Compatibility context");
}

/// Blocker 1 — four orchestrator-approved enumerated synthetic losses (2026-12-24 ruling).
/// Closed set, no open class; pins exact conservative withholding outcomes and clean controls.
#[test]
fn blocker_1_enumerated_synthetic_losses_withhold_conservatively() {
    let bind_mc_w14 = |doc: &mut Doc| {
        replace_part_text(
            doc,
            "docProps/custom.xml",
            r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes""#,
            concat!(
                r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes" "#,
                r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" "#,
                r#"xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#,
            ),
        );
    };
    let direct_mark = r#"<property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="2" name="_MarkAsFinal"><vt:bool>true</vt:bool></property>"#;

    // (i) Property pairs differing in value or type across both AlternateContent arms -> W,
    // retaining general AlternateContent note; plain non-Boolean controls retain credit.
    for (choice_val, fallback_val) in
        [("<vt:lpwstr>red</vt:lpwstr>", "<vt:lpwstr>blue</vt:lpwstr>"), ("<vt:bool>false</vt:bool>", "<vt:i4>1</vt:i4>")]
    {
        let choice_prop =
            format!(r#"<property fmtid="{{D5CDD505-2E9C-101B-9397-08002B2CF9AE}}" pid="2" name="_MarkAsFinal">{choice_val}</property>"#);
        let fallback_prop =
            format!(r#"<property fmtid="{{D5CDD505-2E9C-101B-9397-08002B2CF9AE}}" pid="2" name="_MarkAsFinal">{fallback_val}</property>"#);
        let block = format!(
            r#"<mc:AlternateContent><mc:Choice Requires="w14">{choice_prop}</mc:Choice><mc:Fallback>{fallback_prop}</mc:Fallback></mc:AlternateContent>"#
        );
        let mut doc = s1_fixture();
        bind_mc_w14(&mut doc);
        replace_part_text(&mut doc, "docProps/custom.xml", direct_mark, &block);
        let report = validate_bytes(&doc.build());
        assert_clean_withheld(&report, "a possible <property> under <mc:Choice> was not decided");
        assert!(
            report.coverage_notes.iter().any(|n| n.contains("docProps/custom.xml contains an element treated as mc:AlternateContent")),
            "expected general AlternateContent note retained: {report:?}"
        );
    }
    for plain in ["<vt:lpwstr>red</vt:lpwstr>", "<vt:lpwstr>blue</vt:lpwstr>", "<vt:i4>1</vt:i4>"] {
        let mut doc = s1_fixture();
        replace_part_text(&mut doc, "docProps/custom.xml", "<vt:bool>true</vt:bool>", plain);
        let report = validate_bytes(&doc.build());
        assert_s1_credited_negative_without_rule_skip(&report);
        assert!(report.coverage_notes.is_empty(), "{plain}: {report:?}");
    }

    // (ii) The only flag in a shadowed arm (empty first w14 Choice + empty Fallback, or Other in both) -> W,
    // retaining general AlternateContent note; Other-only negative control retains credit.
    let other_prop = r#"<property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="Other"><vt:bool>false</vt:bool></property>"#;
    for arm_fill in ["", other_prop] {
        let block = format!(
            concat!(
                r#"<mc:AlternateContent>"#,
                r#"<mc:Choice Requires="w14">{arm_fill}</mc:Choice>"#,
                r#"<mc:Choice Requires="w14">{direct_mark}</mc:Choice>"#,
                r#"<mc:Fallback>{arm_fill}</mc:Fallback>"#,
                r#"</mc:AlternateContent>"#,
            ),
            arm_fill = arm_fill,
            direct_mark = direct_mark,
        );
        let mut doc = s1_fixture();
        bind_mc_w14(&mut doc);
        replace_part_text(&mut doc, "docProps/custom.xml", direct_mark, &block);
        let report = validate_bytes(&doc.build());
        assert_clean_withheld(&report, "a possible <property> under <mc:Choice> was not decided");
        assert!(
            report.coverage_notes.iter().any(|n| n.contains("docProps/custom.xml contains an element treated as mc:AlternateContent")),
            "expected general AlternateContent note retained: {report:?}"
        );
    }
    {
        let mut control = s1_fixture();
        bind_mc_w14(&mut control);
        replace_part_text(
            &mut control,
            "docProps/custom.xml",
            direct_mark,
            &format!(
                r#"<mc:AlternateContent><mc:Choice Requires="w14">{other_prop}</mc:Choice><mc:Fallback>{other_prop}</mc:Fallback></mc:AlternateContent>"#
            ),
        );
        assert_s1_credited_negative_without_rule_skip(&validate_bytes(&control.build()));
    }

    // (iii) Duplicate Ignorable spelled under two prefixes resolving to one name -> W/W, unsettled root.
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        replace_part_text(
            &mut doc,
            "word/numbering.xml",
            r#"mc:Ignorable="w14 w15""#,
            r#"xmlns:mc2="http://schemas.openxmlformats.org/markup-compatibility/2006" mc:Ignorable="w14" mc2:Ignorable="w15""#,
        );
        let report = validate_bytes(&doc.build());
        assert_clean_withheld(&report, "root element has an unsettled Markup Compatibility context");
        assert_eq!(report.coverage_notes.len(), 1, "expected sole rule-specific note: {report:?}");
    }

    // (iv) Single-bullet sibling blocks (both levels pointed at 0; two w14 siblings with b0/empty and empty/b0) -> W/W.
    let (prefix, b0, _b1, suffix) = s1_numbering_parts();
    let suffix_both_zero = suffix.replace(r#"<w:lvlPicBulletId w:val="1"/>"#, r#"<w:lvlPicBulletId w:val="0"/>"#);
    let single_bullet_siblings = format!(
        concat!(
            r#"{prefix}"#,
            r#"<mc:AlternateContent><mc:Choice Requires="w14">{b0}</mc:Choice><mc:Fallback/></mc:AlternateContent>"#,
            r#"<mc:AlternateContent><mc:Choice Requires="w14"/><mc:Fallback>{b0}</mc:Fallback></mc:AlternateContent>"#,
            r#"{suffix}"#,
        ),
        prefix = prefix,
        b0 = b0,
        suffix = suffix_both_zero,
    );
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        doc.set("word/numbering.xml", single_bullet_siblings.clone());
        assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <w:numPicBullet> under <mc:Choice> was not decided");

        // Control: single direct bullet 0 with both levels pointing at 0 -> credited Pass.
        let mut control = s1_fixture();
        set_s1_flag(&mut control, flag);
        control.set("word/numbering.xml", format!("{prefix}{b0}{suffix_both_zero}"));
        let control_report = validate_bytes(&control.build());
        assert_s1_credited_negative_without_rule_skip(&control_report);
        assert!(control_report.coverage_notes.is_empty(), "single-bullet control flag={flag}: {control_report:?}");
    }
}

/// Minor 1 — diagnostic QNames truncate at 80 Unicode characters, not 80 UTF-8 bytes (D§3.5 / E11).
#[test]
fn minor1_diagnostic_names_truncate_at_80_characters_not_bytes() {
    // 1. Review's discriminating case: `vt:` + 30 copies of `界` + `A`/`B` (34 chars, 94 bytes).
    let name_a = format!("vt:{}A", "界".repeat(30));
    let name_b = format!("vt:{}B", "界".repeat(30));
    assert!(name_a.len() > 80 && name_a.chars().count() == 34);
    let mut reports = Vec::new();
    for name in [&name_a, &name_b] {
        let mut doc = s1_fixture();
        replace_part_text(&mut doc, "docProps/custom.xml", "<vt:bool>true</vt:bool>", &format!("<{name}/>"));
        let report = validate_bytes(&doc.build());
        assert_clean_withheld(&report, &format!("unrecognized value type <{name}>"));
        reports.push(report.coverage_notes);
    }
    assert_ne!(reports[0], reports[1], "names diverging after byte 80 within 80 chars must remain distinguishable");

    // 2. Exact 80-character boundary (char 80 distinguishes) vs 81-character truncation.
    let name_80_a = format!("vt:{}A", "界".repeat(76));
    let name_80_b = format!("vt:{}B", "界".repeat(76));
    assert_eq!(name_80_a.chars().count(), 80);
    for name in [&name_80_a, &name_80_b] {
        let mut doc = s1_fixture();
        replace_part_text(&mut doc, "docProps/custom.xml", "<vt:bool>true</vt:bool>", &format!("<{name}/>"));
        assert_clean_withheld(&validate_bytes(&doc.build()), &format!("unrecognized value type <{name}>"));
    }

    let prefix_80 = format!("vt:{}", "界".repeat(77));
    assert_eq!(prefix_80.chars().count(), 80);
    for suffix_char in ['A', 'B'] {
        let mut doc = s1_fixture();
        replace_part_text(&mut doc, "docProps/custom.xml", "<vt:bool>true</vt:bool>", &format!("<{prefix_80}{suffix_char}/>"));
        assert_clean_withheld(&validate_bytes(&doc.build()), &format!("unrecognized value type <{prefix_80}>"));
    }

    // 3. Nested parent diagnostic site also preserves full 80 Unicode characters.
    let (prefix, b0, b1, suffix) = s1_numbering_parts();
    let wrap_a = format!("w:{}A", "界".repeat(30));
    let wrap_b = format!("w:{}B", "界".repeat(30));
    for wrap in [&wrap_a, &wrap_b] {
        let mut doc = s1_fixture();
        doc.set("word/numbering.xml", format!("{prefix}<{wrap}>{b0}{b1}</{wrap}>{suffix}"));
        assert_clean_withheld(&validate_bytes(&doc.build()), &format!("a possible <w:numPicBullet> under <{wrap}> was not decided"));
    }
}

/// Major 1 (F1) — missing numbering false-flag case twins and collapsed duplicate orders on both roles.
#[test]
fn major1_f1_missing_numbering_false_and_collapsed_duplicate_cells() {
    let true_custom = s1_fixture().get("docProps/custom.xml").to_vec();
    let false_custom = std::str::from_utf8(&true_custom).unwrap().replace("<vt:bool>true</vt:bool>", "<vt:bool>false</vt:bool>").into_bytes();
    let two_bullets = s1_fixture().get("word/numbering.xml").to_vec();
    let empty_numbering = format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:numbering {NS}/>"#).into_bytes();

    // 1. Numbering case collision in BOTH ZIP orders at flag=false (and flag=true).
    for flag in [true, false] {
        for first_has_bullets in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            replace_part_text(&mut doc, "word/_rels/document.xml.rels", r#"Target="numbering.xml""#, r#"Target="/%2Fword/numbering.xml""#);
            doc.remove("word/numbering.xml");
            if first_has_bullets {
                doc.entries.push(("word/numbering.xml".to_string(), two_bullets.clone()));
                doc.entries.push(("WORD/NUMBERING.XML".to_string(), empty_numbering.clone()));
            } else {
                doc.entries.push(("WORD/NUMBERING.XML".to_string(), empty_numbering.clone()));
                doc.entries.push(("word/numbering.xml".to_string(), two_bullets.clone()));
            }
            let report = validate_bytes(&doc.build());
            assert_eq!(report.verdict, Verdict::Fail, "flag={flag} first_has_bullets={first_has_bullets}: {report:?}");
            assert!(report.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION"), "{report:?}");
            assert_rule_skipped(&report);
        }
    }

    // 2. Numbering collapsed duplicate ZIP records in BOTH duplicate orders for BOTH flag values.
    for flag in [true, false] {
        for first_has_bullets in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            replace_part_text(&mut doc, "word/_rels/document.xml.rels", r#"Target="numbering.xml""#, r#"Target="/%2Fword/numbering.xml""#);
            doc.remove("word/numbering.xml");
            if first_has_bullets {
                doc.entries.push(("word/numbering.xml".to_string(), two_bullets.clone()));
                doc.entries.push(("word/numberinx.xml".to_string(), empty_numbering.clone()));
            } else {
                doc.entries.push(("word/numbering.xml".to_string(), empty_numbering.clone()));
                doc.entries.push(("word/numberinx.xml".to_string(), two_bullets.clone()));
            }
            let bytes = replace_all(&doc.build(), b"word/numberinx.xml", b"word/numbering.xml");
            let report = validate_bytes(&bytes);
            assert_eq!(report.verdict, Verdict::Fail, "dup num flag={flag} first_has_bullets={first_has_bullets}: {report:?}");
            assert!(report.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"), "{report:?}");
            assert_rule_skipped(&report);
        }
    }

    // 3. Custom collapsed duplicate ZIP records in BOTH duplicate orders (true-first and false-first).
    for first_is_true in [true, false] {
        let mut doc = s1_fixture();
        replace_part_text(&mut doc, "_rels/.rels", r#"Target="docProps/custom.xml""#, r#"Target="%2FdocProps/custom.xml""#);
        doc.remove("docProps/custom.xml");
        if first_is_true {
            doc.entries.push(("docProps/custom.xml".to_string(), true_custom.clone()));
            doc.entries.push(("docProps/custox.xml".to_string(), false_custom.clone()));
        } else {
            doc.entries.push(("docProps/custom.xml".to_string(), false_custom.clone()));
            doc.entries.push(("docProps/custox.xml".to_string(), true_custom.clone()));
        }
        let bytes = replace_all(&doc.build(), b"docProps/custox.xml", b"docProps/custom.xml");
        let report = validate_bytes(&bytes);
        assert_eq!(report.verdict, Verdict::Fail, "dup custom first_is_true={first_is_true}: {report:?}");
        assert!(report.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"), "{report:?}");
        assert_rule_skipped(&report);
    }
}

/// Major 1 (F2) — false Default-exposure twins, affirmative false controls, and mixed-case Default exposure.
#[test]
fn major1_f2_missing_false_controls_and_mixed_case_default_exposure() {
    // 1. Unrelated malformed Override affirmative control at flag=false (and true).
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        replace_part_text(
            &mut doc,
            "[Content_Types].xml",
            "</Types>",
            r#"<Override PartName="/word/unrelated.xml" ContentType="application/xml" extra="x"/></Types>"#,
        );
        let report = validate_bytes(&doc.build());
        assert_s1_established_for_flag(&report, flag);
        assert!(report.coverage_notes.is_empty(), "unrelated override flag={flag}: {report:?}");
    }

    // 2. Default-backed custom part (both exact-case and mixed-case Extension/filename) across both flags.
    let build_default_doc = |part_name: &str, ext_decl: &str, flag: bool| {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        let custom = doc.get("docProps/custom.xml").to_vec();
        doc.remove("docProps/custom.xml");
        doc.set(part_name, custom);
        replace_part_text(&mut doc, "_rels/.rels", r#"Target="docProps/custom.xml""#, &format!(r#"Target="{part_name}""#));
        replace_part_text(
            &mut doc,
            "[Content_Types].xml",
            &format!(r#"<Override PartName="/docProps/custom.xml" ContentType="{CT_CUSTOM_PROPS}"/>"#),
            &format!(r#"<Default Extension="{ext_decl}" ContentType="{CT_CUSTOM_PROPS}"/>"#),
        );
        doc
    };

    for (part_name, ext_decl) in [("docProps/custom.props", "props"), ("docProps/custom.PrOpS", "PROPS")] {
        for flag in [true, false] {
            // Affirmative Default control.
            let control = validate_bytes(&build_default_doc(part_name, ext_decl, flag).build());
            assert_s1_established_for_flag(&control, flag);
            assert!(control.coverage_notes.is_empty(), "default control {part_name}/{ext_decl} flag={flag}: {control:?}");

            // Rejected competing Override (lowercase or matching case) and rejected matching Default -> W/W.
            for bad in [
                r#"<Override PartName="/docProps/custom.props" ContentType="application/xml" extra="x"/>"#,
                r#"<Override PartName="/DOCPROPS/CUSTOM.PROPS" ContentType="application/xml" extra="x"/>"#,
                r#"<Default Extension="props" ContentType="application/xml" extra="x"/>"#,
                r#"<Default Extension="PROPS" ContentType="application/xml" extra="x"/>"#,
            ] {
                let mut doc = build_default_doc(part_name, ext_decl, flag);
                replace_part_text(&mut doc, "[Content_Types].xml", "</Types>", &format!("{bad}</Types>"));
                assert_clean_withheld(&validate_bytes(&doc.build()), "the related part's content type could not be established");
            }
        }
    }
}

/// Major 1 (F3) — mixed same-main edges with competing glossaries, sound main with competing glossaries,
/// and generic early exits at flag=false.
#[test]
fn major1_f3_mixed_same_main_and_sound_main_with_competing_glossaries() {
    let add_competing_glossaries = |doc: &mut Doc| {
        let glossary_xml = format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:glossaryDocument {NS}/>"#);
        doc.add_with_override("word/g0.xml", CT_GLOSSARY, glossary_xml.clone());
        doc.add_with_override("word/g1.xml", CT_GLOSSARY, glossary_xml);
        replace_part_text(
            doc,
            "word/_rels/document.xml.rels",
            "</Relationships>",
            concat!(
                r#"<Relationship Id="rG0" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="g0.xml"/>"#,
                r#"<Relationship Id="rG1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="g1.xml"/>"#,
                "</Relationships>",
            ),
        );
    };

    for flag in [true, false] {
        // 1. Mixed Transitional + Strict edges to the same word/document.xml + competing glossaries -> W/W.
        let mut mixed = s1_fixture();
        set_s1_flag(&mut mixed, flag);
        replace_part_text(
            &mut mixed,
            "_rels/.rels",
            "</Relationships>",
            r#"<Relationship Id="rStrictSame" Type="http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
        );
        add_competing_glossaries(&mut mixed);
        assert_clean_withheld(&validate_bytes(&mixed.build()), "Strict OOXML profile is unsupported");

        // 2. Sound Transitional main + competing glossaries still fires / credits negative without rule skip
        // (general glossary ambiguity note keeps flag=false Incomplete while crediting #8261).
        let mut sound = s1_fixture();
        set_s1_flag(&mut sound, flag);
        add_competing_glossaries(&mut sound);
        let sound_rep = validate_bytes(&sound.build());
        if flag {
            assert_s1_fires_without_rule_skip(&sound_rep);
        } else {
            assert_eq!(sound_rep.verdict, Verdict::Incomplete, "sound main + competing glossaries flag=false: {sound_rep:?}");
            assert!(sound_rep.findings.is_empty(), "{sound_rep:?}");
            assert!(sound_rep.checks_run.contains(&RULE), "{sound_rep:?}");
            assert!(!sound_rep.coverage_notes.iter().any(|n| n.starts_with(RULE)), "{sound_rep:?}");
            assert!(sound_rep.coverage_notes.iter().any(|n| n.contains("ambiguous glossaryDocument selection")), "{sound_rep:?}");
        }

        // 3. Generic exits alone (Strict main alone, wrong root alone) retain generic exits with no rule note.
        let mut strict_alone = s1_fixture();
        set_s1_flag(&mut strict_alone, flag);
        replace_part_text(
            &mut strict_alone,
            "_rels/.rels",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument",
            "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument",
        );
        let strict_rep = validate_bytes(&strict_alone.build());
        assert_eq!(strict_rep.verdict, Verdict::Incomplete, "strict alone flag={flag}: {strict_rep:?}");
        assert!(strict_rep.findings.is_empty(), "{strict_rep:?}");
        assert!(!strict_rep.checks_run.contains(&RULE), "{strict_rep:?}");
        assert!(!strict_rep.coverage_notes.iter().any(|n| n.starts_with(RULE)), "{strict_rep:?}");

        let mut wrong_root_alone = s1_fixture();
        set_s1_flag(&mut wrong_root_alone, flag);
        wrong_root_alone.set("word/document.xml", format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:styles {NS}/>"#));
        let root_rep = validate_bytes(&wrong_root_alone.build());
        assert_eq!(root_rep.verdict, Verdict::Incomplete, "wrong root alone flag={flag}: {root_rep:?}");
        assert!(root_rep.findings.is_empty(), "{root_rep:?}");
        assert!(!root_rep.checks_run.contains(&RULE), "{root_rep:?}");
        assert!(!root_rep.coverage_notes.iter().any(|n| n.starts_with(RULE)), "{root_rep:?}");
    }
}

/// Major 1 (F4) — all 8 omitted/Internal combinations, numeric spelling on all 3 edges, unknown beside
/// valid on each role, and exact External alone or beside valid.
#[test]
fn major1_f4_full_target_mode_matrix_and_reverse_series() {
    let edges = [
        ("_rels/.rels", r#"Target="word/document.xml""#, "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument"),
        ("_rels/.rels", r#"Target="docProps/custom.xml""#, "http://schemas.openxmlformats.org/officeDocument/2006/relationships/custom-properties"),
        (
            "word/_rels/document.xml.rels",
            r#"Target="numbering.xml""#,
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering",
        ),
    ];

    // 1. All 8 combinations of {omitted, Internal} across (main, custom, numbering) x {true, false}.
    for mask in 0u8..8 {
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            for (bit, (rels_part, target_attr, _)) in edges.iter().enumerate() {
                if (mask & (1 << bit)) != 0 {
                    replace_part_text(&mut doc, rels_part, target_attr, &format!(r#"{target_attr} TargetMode="Internal""#));
                }
            }
            let report = validate_bytes(&doc.build());
            assert_s1_established_for_flag(&report, flag);
            assert!(report.coverage_notes.is_empty(), "mask={mask:03b} flag={flag}: {report:?}");
        }
    }

    // 2. Numeric-reference TargetMode="Int&#101;rnal" on all three edges x {true, false}.
    for (rels_part, target_attr, _) in edges {
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            replace_part_text(&mut doc, rels_part, target_attr, &format!(r#"{target_attr} TargetMode="Int&#101;rnal""#));
            let report = validate_bytes(&doc.build());
            assert_s1_established_for_flag(&report, flag);
            assert!(report.coverage_notes.is_empty(), "numeric {rels_part} {target_attr} flag={flag}: {report:?}");
        }
    }

    // 3. Unknown TargetMode="Other" beside a valid internal edge (same target so only TargetMode
    // is unknown, no competing target or REL-DANGLING) on each role -> clean W/W.
    for (rels_part, target_attr, rel_type) in edges {
        let extra = format!(r#"<Relationship Id="rUnknownMode" Type="{rel_type}" {target_attr} TargetMode="Other"/>"#);
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            replace_part_text(&mut doc, rels_part, "</Relationships>", &format!("{extra}</Relationships>"));
            assert_clean_withheld(&validate_bytes(&doc.build()), "unknown TargetMode");
        }
    }

    // 4. Exact TargetMode="External" beside a valid internal edge on each role -> fires / credited negative.
    for (rels_part, _, rel_type) in edges {
        let extra = format!(r#"<Relationship Id="rExtMode" Type="{rel_type}" Target="https://example.invalid/x" TargetMode="External"/>"#);
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            replace_part_text(&mut doc, rels_part, "</Relationships>", &format!("{extra}</Relationships>"));
            let report = validate_bytes(&doc.build());
            assert_s1_established_for_flag(&report, flag);
            assert!(report.coverage_notes.is_empty(), "external beside {rel_type} flag={flag}: {report:?}");
        }
    }

    // 5. Exact TargetMode="External" alone on each role -> NotEstablished (NoRelationship) -> credited negative
    // (with PKG-NO-MAIN on main; clean Pass on custom; NUM-DANGLING or clean Pass on numbering once level refs removed).
    for flag in [true, false] {
        // Main External alone: no internal officeDocument edge -> PKG-NO-MAIN Fail, #8261 still credited negative.
        let mut main_ext = s1_fixture();
        set_s1_flag(&mut main_ext, flag);
        replace_part_text(
            &mut main_ext,
            "_rels/.rels",
            r#"Target="word/document.xml""#,
            r#"Target="https://example.invalid/doc" TargetMode="External""#,
        );
        let main_rep = validate_bytes(&main_ext.build());
        assert_eq!(main_rep.verdict, Verdict::Fail, "main external flag={flag}: {main_rep:?}");
        assert!(main_rep.findings.iter().any(|f| f.rule == "PKG-NO-MAIN"), "{main_rep:?}");
        assert!(!main_rep.findings.iter().any(|f| f.rule == RULE), "{main_rep:?}");
        assert!(main_rep.checks_run.contains(&RULE), "{main_rep:?}");

        // Custom External alone: no internal custom-properties edge -> credited Pass, zero notes.
        let mut custom_ext = s1_fixture();
        set_s1_flag(&mut custom_ext, flag);
        replace_part_text(
            &mut custom_ext,
            "_rels/.rels",
            r#"Target="docProps/custom.xml""#,
            r#"Target="https://example.invalid/custom" TargetMode="External""#,
        );
        let custom_rep = validate_bytes(&custom_ext.build());
        assert_s1_credited_negative_without_rule_skip(&custom_rep);
        assert!(custom_rep.coverage_notes.is_empty(), "custom external flag={flag}: {custom_rep:?}");

        // Numbering External alone: no internal numbering edge -> NotEstablished(NoRelationship) ->
        // clean Pass, credited negative, zero findings, zero notes.
        let mut num_ext = s1_fixture();
        set_s1_flag(&mut num_ext, flag);
        replace_part_text(
            &mut num_ext,
            "word/_rels/document.xml.rels",
            r#"Target="numbering.xml""#,
            r#"Target="https://example.invalid/num" TargetMode="External""#,
        );
        let num_rep = validate_bytes(&num_ext.build());
        assert_s1_credited_negative_without_rule_skip(&num_rep);
        assert!(num_rep.coverage_notes.is_empty(), "num external flag={flag}: {num_rep:?}");
    }
}

/// Major 1 (F5) — false twins for all threshold-crossing AlternateContent shapes and shared-ref control.
#[test]
fn major1_f5_threshold_crossing_false_twins_and_shared_ref_false() {
    let (prefix, b0, b1, suffix) = s1_numbering_parts();
    let suffix_both_zero = suffix.replace(r#"<w:lvlPicBulletId w:val="1"/>"#, r#"<w:lvlPicBulletId w:val="0"/>"#);

    let cases = [
        format!(
            r#"{prefix}<mc:AlternateContent><mc:Choice Requires="w14">{b0}{b1}</mc:Choice><mc:Fallback>{b0}</mc:Fallback></mc:AlternateContent>{suffix}"#
        ),
        format!(r#"{prefix}<mc:AlternateContent><mc:Choice Requires="w14">{b0}{b1}</mc:Choice></mc:AlternateContent>{suffix}"#),
        format!(r#"{prefix}{b0}<mc:AlternateContent><mc:Choice Requires="w14">{b1}</mc:Choice><mc:Fallback/></mc:AlternateContent>{suffix}"#),
    ];
    for numbering in cases {
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            doc.set("word/numbering.xml", numbering.clone());
            assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <w:numPicBullet> under <mc:Choice> was not decided");
        }
    }

    // Shared-reference 1-bullet control at flag=false (and true) -> credited Pass, zero notes.
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        doc.set("word/numbering.xml", format!("{prefix}{b0}{suffix_both_zero}"));
        let report = validate_bytes(&doc.build());
        assert_s1_credited_negative_without_rule_skip(&report);
        assert!(report.coverage_notes.is_empty(), "shared-ref flag={flag}: {report:?}");
    }
}

/// Major 1 (F7) — full 24-cell matrix (3 roles x 2 flags x 4 corruptions incl. attribute numeric ref)
/// plus malformed custom and numbering suffixes for both flag values.
#[test]
fn major1_f7_complete_24_cell_matrix_and_malformed_suffix_false_twins() {
    let roles = [
        ("word/numbering.xml", "</w:numbering>", r#"<w:x a="&#x0001;"/>"#),
        ("docProps/custom.xml", "</Properties>", r#"<x a="&#x0001;"/>"#),
        ("word/document.xml", "</w:document>", r#"<w:x a="&#x0001;"/>"#),
    ];
    for (part, close, attr_char_ref) in roles {
        let corruptions = [
            ("\u{0001}", "XML-INVALID-CHAR"),
            ("<u:other/>", "XML-UNDECLARED-PREFIX"),
            ("&#x0001;", "XML-INVALID-CHAR"),
            (attr_char_ref, "XML-INVALID-CHAR"),
        ];
        for (injection, expected_rule) in corruptions {
            for flag in [true, false] {
                let mut doc = s1_fixture();
                set_s1_flag(&mut doc, flag);
                replace_part_text(&mut doc, part, close, &format!("{injection}{close}"));
                let report = validate_bytes(&doc.build());
                assert_eq!(report.verdict, Verdict::Fail, "{part} {injection:?} flag={flag}: {report:?}");
                assert!(report.findings.iter().any(|f| f.rule == expected_rule), "{part} {injection:?} flag={flag}: {report:?}");
                assert_rule_skipped(&report);
            }
        }
    }

    // Malformed custom and numbering suffixes for both flag values -> independent XML-MALFORMED Fail + skipped.
    for (part, close, bad_suffix) in
        [("docProps/custom.xml", "</Properties>", "<extra></wrong>"), ("word/numbering.xml", "</w:numbering>", "<w:num></w:other>")]
    {
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            replace_part_text(&mut doc, part, close, &format!("{bad_suffix}{close}"));
            assert_independent_failure(doc, "XML-MALFORMED");
        }
    }
}

/// Major 1 (N3) — complete whole-property whitespace, non-whitespace, predefined, and invalid reference
/// series in custom.xml and invalid reference in numbering.xml.
#[test]
fn major1_n3_complete_custom_and_numbering_serialization_series() {
    let bind_mc_w14 = |doc: &mut Doc| {
        replace_part_text(
            doc,
            "docProps/custom.xml",
            r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes""#,
            concat!(
                r#"xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes" "#,
                r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" "#,
                r#"xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#,
            ),
        );
    };
    let direct_mark = r#"<property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="2" name="_MarkAsFinal"><vt:bool>true</vt:bool></property>"#;

    // 1. Custom whole-property AlternateContent: all 5 whitespace + all 5 non-whitespace/predefined spellings -> W/W.
    for val in ["true", "false"] {
        let prop =
            format!(r#"<property fmtid="{{D5CDD505-2E9C-101B-9397-08002B2CF9AE}}" pid="2" name="_MarkAsFinal"><vt:bool>{val}</vt:bool></property>"#);
        for token in [" ", "&#32;", "&#x20;", "<![CDATA[ ]]>", "<![CDATA[\t\r\n]]>", "A", "<![CDATA[A]]>", "&#65;", "&#x41;", "&amp;"] {
            let block = format!(
                r#"<mc:AlternateContent>{token}<mc:Choice Requires="w14">{prop}</mc:Choice><mc:Fallback>{prop}</mc:Fallback></mc:AlternateContent>"#
            );
            let mut doc = s1_fixture();
            bind_mc_w14(&mut doc);
            replace_part_text(&mut doc, "docProps/custom.xml", direct_mark, &block);
            assert_clean_withheld(&validate_bytes(&doc.build()), "a possible <property> under <mc:Choice> was not decided");
        }

        // Invalid numeric character reference inside custom AlternateContent -> XML-INVALID-CHAR Fail + skipped.
        let invalid_block = format!(
            r#"<mc:AlternateContent>&#x0001;<mc:Choice Requires="w14">{prop}</mc:Choice><mc:Fallback>{prop}</mc:Fallback></mc:AlternateContent>"#
        );
        let mut doc = s1_fixture();
        bind_mc_w14(&mut doc);
        replace_part_text(&mut doc, "docProps/custom.xml", direct_mark, &invalid_block);
        assert_independent_failure(doc, "XML-INVALID-CHAR");
    }

    // 2. Numbering AlternateContent with invalid numeric character reference -> XML-INVALID-CHAR Fail + skipped.
    let (prefix, b0, b1, suffix) = s1_numbering_parts();
    let invalid_num = format!(
        r#"{prefix}<mc:AlternateContent>&#x0001;<mc:Choice Requires="w14">{b0}{b1}</mc:Choice><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>{suffix}"#
    );
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        doc.set("word/numbering.xml", invalid_num.clone());
        assert_independent_failure(doc, "XML-INVALID-CHAR");
    }
}

/// Major 1 (N4) — 25,000-PartName false twin plus 19,999 / 20,000 / 20,001 declaration cap boundaries,
/// late competing keys, and effective Defaults across both flag values.
#[test]
fn major1_n4_false_twin_and_declaration_cap_boundaries() {
    use std::fmt::Write;

    // 1. 25,000-PartName Override at BOTH flag=true and flag=false -> XML-MALFORMED Fail + rule skipped.
    let mut repeated = String::from("<Override");
    for i in 0..25_000usize {
        let _ = write!(repeated, r#" PartName="/k{i}""#);
    }
    repeated.push_str(r#" ContentType="application/xml"/>"#);
    for flag in [true, false] {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        replace_part_text(&mut doc, "[Content_Types].xml", "</Types>", &format!("{repeated}</Types>"));
        assert_independent_failure(doc, "XML-MALFORMED");
    }

    // Count S1's baseline manifest declarations (3 Defaults + 5 Overrides = 8).
    let base_ct = std::str::from_utf8(s1_fixture().get("[Content_Types].xml")).unwrap().to_string();
    let base_decls = base_ct.matches("<Default ").count() + base_ct.matches("<Override ").count();
    assert_eq!(base_decls, 8);

    let make_unrelated_malformed = |count: usize| -> String {
        let mut s = String::with_capacity(count * 72);
        for i in 0..count {
            let _ = write!(s, r#"<Override PartName="/word/u{i}.xml" ContentType="application/xml" extra="x"/>"#);
        }
        s
    };

    // 2. Declaration cap boundaries at 19,999, 20,000, and 20,001 total declarations (unrelated keys).
    // Through 20,000, unrelated malformed keys retain credit; at 20,001, cap exhaustion withholds W/W.
    for total in [19_999usize, 20_000, 20_001] {
        let extra = make_unrelated_malformed(total - base_decls);
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            replace_part_text(&mut doc, "[Content_Types].xml", "</Types>", &format!("{extra}</Types>"));
            let report = validate_bytes(&doc.build());
            if total <= 20_000 {
                assert_s1_established_for_flag(&report, flag);
                assert!(report.coverage_notes.is_empty(), "total={total} flag={flag}: {report:?}");
            } else {
                assert_clean_withheld(&report, "the related part's content type could not be established");
            }
        }
    }

    // 3. Late competing malformed Override at declaration #20,000 (within cap) withholds W/W.
    let prefix_19999 = make_unrelated_malformed(20_000 - base_decls - 1);
    for competitor in [
        r#"<Override PartName="/docProps/custom.xml" ContentType="application/xml" extra="x"/>"#,
        r#"<Override PartName="/word/numbering.xml" ContentType="application/xml" extra="x"/>"#,
    ] {
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            replace_part_text(&mut doc, "[Content_Types].xml", "</Types>", &format!("{prefix_19999}{competitor}</Types>"));
            assert_clean_withheld(&validate_bytes(&doc.build()), "the related part's content type could not be established");
        }
    }

    // 4. Effective Default (`docProps/custom.props`) across 19,999 / 20,000 / 20,001 boundaries and late competitor.
    let build_default_s1 = |flag: bool| {
        let mut doc = s1_fixture();
        set_s1_flag(&mut doc, flag);
        let custom = doc.get("docProps/custom.xml").to_vec();
        doc.remove("docProps/custom.xml");
        doc.set("docProps/custom.props", custom);
        replace_part_text(&mut doc, "_rels/.rels", r#"Target="docProps/custom.xml""#, r#"Target="docProps/custom.props""#);
        replace_part_text(
            &mut doc,
            "[Content_Types].xml",
            &format!(r#"<Override PartName="/docProps/custom.xml" ContentType="{CT_CUSTOM_PROPS}"/>"#),
            &format!(r#"<Default Extension="props" ContentType="{CT_CUSTOM_PROPS}"/>"#),
        );
        doc
    };

    for total in [19_999usize, 20_000, 20_001] {
        let extra = make_unrelated_malformed(total - base_decls);
        for flag in [true, false] {
            let mut doc = build_default_s1(flag);
            replace_part_text(&mut doc, "[Content_Types].xml", "</Types>", &format!("{extra}</Types>"));
            let report = validate_bytes(&doc.build());
            if total <= 20_000 {
                assert_s1_established_for_flag(&report, flag);
                assert!(report.coverage_notes.is_empty(), "default total={total} flag={flag}: {report:?}");
            } else {
                assert_clean_withheld(&report, "the related part's content type could not be established");
            }
        }
    }
    for competitor in [
        r#"<Override PartName="/docProps/custom.props" ContentType="application/xml" extra="x"/>"#,
        r#"<Default Extension="props" ContentType="application/xml" extra="x"/>"#,
    ] {
        for flag in [true, false] {
            let mut doc = build_default_s1(flag);
            replace_part_text(&mut doc, "[Content_Types].xml", "</Types>", &format!("{prefix_19999}{competitor}</Types>"));
            assert_clean_withheld(&validate_bytes(&doc.build()), "the related part's content type could not be established");
        }
    }
}
