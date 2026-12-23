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

    // Mutually exclusive copies in mc:Choice and mc:Fallback each supply only one bullet.
    let mut alt_doc = s1_fixture();
    alt_doc.set(
        "word/numbering.xml",
        format!(
            r#"{prefix}<mc:AlternateContent><mc:Choice Requires="w14">{b0}</mc:Choice><mc:Fallback>{b0}</mc:Fallback></mc:AlternateContent>{suffix}"#
        ),
    );
    let report = validate_bytes(&alt_doc.build());
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert!(report.findings.is_empty(), "{report:?}");
    assert!(report.checks_run.contains(&RULE), "{report:?}");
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
fn n1_shadowed_duplicate_choice_preserves_established_pair() {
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
            assert_s1_established_for_flag(&validate_bytes(&doc.build()), flag);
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
        assert_withheld(&validate_bytes(&doc.build()));
    }
}

#[test]
fn n1_complementary_sibling_and_nested_alternate_blocks_establish_pair() {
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
            assert_s1_established_for_flag(&validate_bytes(&doc.build()), flag);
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
        assert_withheld(&validate_bytes(&doc.build()));
    }
}

#[test]
fn n2_alternate_markup_in_unrelated_custom_property_preserves_direct_flag_and_negative_credit() {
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

    // 1. Direct _MarkAsFinal (true or false) + AlternateContent inside Other OR wrapping Other.
    for extra in [other_with_inner_alt, whole_other_in_alt] {
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            bind_mc_w14(&mut doc);
            replace_part_text(&mut doc, "docProps/custom.xml", "</Properties>", &format!("{extra}</Properties>"));
            assert_s1_established_for_flag(&validate_bytes(&doc.build()), flag);
        }
    }

    // 2. Neither property named _MarkAsFinal -> credited negative in both shapes.
    let direct_mark = r#"<property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="2" name="_MarkAsFinal"><vt:bool>true</vt:bool></property>"#;
    for extra in [other_with_inner_alt, whole_other_in_alt] {
        let mut doc = s1_fixture();
        bind_mc_w14(&mut doc);
        replace_part_text(&mut doc, "docProps/custom.xml", direct_mark, extra);
        assert_s1_credited_negative_without_rule_skip(&validate_bytes(&doc.build()));
    }

    // 3. Control: one arm genuinely introduces a second _MarkAsFinal property -> must still withhold.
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
        assert_withheld(&validate_bytes(&doc.build()));
    }

    // 4. Control: AlternateContent directly inside _MarkAsFinal alters the selected property -> withholds.
    let mut alt_in_selected = s1_fixture();
    bind_mc_w14(&mut alt_in_selected);
    replace_part_text(
        &mut alt_in_selected,
        "docProps/custom.xml",
        "<vt:bool>true</vt:bool>",
        r#"<mc:AlternateContent><mc:Choice Requires="w14"><vt:bool>true</vt:bool></mc:Choice><mc:Fallback><vt:bool>false</vt:bool></mc:Fallback></mc:AlternateContent>"#,
    );
    assert_withheld(&validate_bytes(&alt_in_selected.build()));
}

#[test]
fn n3_whitespace_character_data_inside_alternate_content_preserves_pair() {
    let (prefix, b0, b1, suffix) = s1_numbering_parts();

    // Whitespace-only direct content in any XML serialization preserves the established pair.
    for ws in [" ", "&#32;", "&#x20;", "<![CDATA[ ]]>", "<![CDATA[\t\r\n]]>"] {
        let numbering = format!(
            r#"{prefix}<mc:AlternateContent>{ws}<mc:Choice Requires="w14">{b0}{b1}</mc:Choice><mc:Fallback>{b0}{b1}</mc:Fallback></mc:AlternateContent>{suffix}"#
        );
        for flag in [true, false] {
            let mut doc = s1_fixture();
            set_s1_flag(&mut doc, flag);
            doc.set("word/numbering.xml", numbering.clone());
            assert_s1_established_for_flag(&validate_bytes(&doc.build()), flag);
        }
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

    // Coexisting definitions: one outside + one in each arm, and two in each arm.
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
            assert_s1_established_for_flag(&validate_bytes(&doc.build()), flag);
        }
    }
}
