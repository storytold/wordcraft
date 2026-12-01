//! Synthetic settings and notes packages built in memory with the shared DOCX builder.

use crate::common::{CT_FOOTNOTES, CT_SETTINGS, Doc, NS, corrupt_entry_data, rels_xml};
use crate::raw_zip;
use wordcraft_validate::{Evidence, Report, Severity, Verdict, validate_bytes};

const RULE: &str = "NOTE-PR-MISSING-PART";
const SETTINGS: &str = "word/settings.xml";
const DOC_RELS: &str = "word/_rels/document.xml.rels";
const OFFICE_2011_REL: &str = "http://schemas.microsoft.com/office/2011/relationships";
const SEPARATOR: &str = r#"<w:footnotePr><w:footnote w:id="-1"/></w:footnotePr>"#;
const SEPARATOR_PART: &str = r#"<w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:footnote>"#;

fn rel(kind: &str, target: &str) -> String {
    format!(r#"<Relationship Id="{target}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/>"#)
}

fn settings_doc(body: &str) -> Doc {
    let mut doc = Doc::minimal();
    doc.add_with_override(SETTINGS, CT_SETTINGS, format!(r#"<w:settings {NS}>{body}</w:settings>"#));
    doc.set_doc_rels(&rel("settings", "settings.xml"));
    doc
}

fn add_footnotes(doc: &mut Doc, part: &str) {
    doc.add_with_override(part, CT_FOOTNOTES, format!(r#"<w:footnotes {NS}>{SEPARATOR_PART}</w:footnotes>"#));
}

fn assert_missing_part(doc: &Doc, kind: &str) {
    let report = validate_bytes(&doc.build());
    let findings: Vec<_> = report.findings.iter().filter(|f| f.rule == RULE).collect();
    assert_eq!(findings.len(), 1, "{report:?}");
    let finding = findings[0];
    assert_eq!(finding.part.as_deref(), Some(SETTINGS));
    assert_eq!(finding.severity, Severity::Error);
    assert_eq!(finding.evidence, Evidence::Observed);
    assert!(finding.message.contains(kind), "{finding:?}");
    assert!(report.checks_run.contains(&RULE));
    assert_eq!(report.verdict, Verdict::Fail);
}

fn assert_no_missing_part(report: &Report, verdict: Verdict) {
    assert!(report.findings.iter().all(|f| f.rule != RULE), "{report:?}");
    assert_eq!(report.verdict, verdict, "{report:?}");
}

#[test]
fn a_separator_reference_requires_a_footnotes_part() {
    assert_missing_part(&settings_doc(SEPARATOR), "footnotes");
}

#[test]
fn b_endnote_references_require_an_endnotes_part() {
    let doc = settings_doc(r#"<w:endnotePr><w:endnote w:id="-1"/><w:endnote w:id="0"/></w:endnotePr>"#);
    assert_missing_part(&doc, "endnotes");
}

#[test]
fn c_multiple_footnote_references_report_one_missing_part() {
    let doc = settings_doc(r#"<w:footnotePr><w:footnote w:id="-1"/><w:footnote w:id="0"/></w:footnotePr>"#);
    assert_missing_part(&doc, "footnotes");
}

#[test]
fn d_empty_footnote_properties_need_no_part() {
    assert_no_missing_part(&validate_bytes(&settings_doc("<w:footnotePr/>").build()), Verdict::Pass);
}

#[test]
fn e_wired_footnotes_part_satisfies_the_settings_reference() {
    let mut doc = settings_doc(SEPARATOR);
    add_footnotes(&mut doc, "word/notes.xml");
    doc.set_doc_rels(&(rel("settings", "settings.xml") + &rel("footnotes", "notes.xml")));
    assert_no_missing_part(&validate_bytes(&doc.build()), Verdict::Pass);
}

#[test]
fn f_settings_without_note_properties_need_no_parts() {
    assert_no_missing_part(&validate_bytes(&settings_doc("<w:compat/>").build()), Verdict::Pass);
}

#[test]
fn g_unreadable_settings_withhold_the_finding() {
    let bytes = corrupt_entry_data(&settings_doc(SEPARATOR).build(), SETTINGS);
    let report = validate_bytes(&bytes);
    assert_no_missing_part(&report, Verdict::Incomplete);
    assert!(report.coverage_notes.iter().any(|note| note.contains(SETTINGS)), "{report:?}");
}

#[test]
fn an_orphan_footnotes_part_does_not_satisfy_the_reference() {
    let mut doc = settings_doc(SEPARATOR);
    add_footnotes(&mut doc, "word/footnotes.xml");
    assert_missing_part(&doc, "footnotes");
}

#[test]
fn competing_footnotes_targets_withhold_the_finding() {
    let mut doc = settings_doc(SEPARATOR);
    add_footnotes(&mut doc, "word/footnotes.xml");
    add_footnotes(&mut doc, "word/other.xml");
    doc.set_doc_rels(&(rel("settings", "settings.xml") + &rel("footnotes", "footnotes.xml") + &rel("footnotes", "other.xml")));
    let report = validate_bytes(&doc.build());
    assert_no_missing_part(&report, Verdict::Incomplete);
    assert!(report.coverage_notes.iter().any(|note| note.contains("ambiguous footnotes selection")), "{report:?}");
}

#[test]
fn a_note_reference_element_without_an_id_still_requires_a_part() {
    assert_missing_part(&settings_doc("<w:footnotePr><w:footnote/></w:footnotePr>"), "footnotes");
}

#[test]
fn skipped_alternate_settings_content_withholds_the_finding() {
    let doc = settings_doc(&format!("<mc:AlternateContent><mc:Fallback>{SEPARATOR}</mc:Fallback></mc:AlternateContent>"));
    let report = validate_bytes(&doc.build());
    assert_no_missing_part(&report, Verdict::Incomplete);
    assert!(report.coverage_notes.iter().any(|note| note.contains("mc:AlternateContent")), "{report:?}");
}

/// Rebuild a synthetic package with conflicting records under the same OPC name.
fn assert_colliding_records_withhold(doc: &Doc, part: &str, other: &[u8]) {
    let original = doc.get(part);
    for spelling in [part.to_string(), part.to_ascii_uppercase(), format!("/{part}")] {
        // A slash alias can make the archive identities incomplete before owner selection runs.
        let coverage = if spelling.starts_with('/') { format!("duplicate records for {part}") } else { "archive records compete".to_string() };
        for (first, second) in [(original, other), (other, original)] {
            let mut records: Vec<_> =
                doc.entries.iter().map(|(name, data)| raw_zip::Record::new(name, 0, if name == part { first } else { data })).collect();
            records.push(raw_zip::Record::new(&spelling, 0, second));
            let report = validate_bytes(&raw_zip::build(&records));
            assert_no_missing_part(&report, Verdict::Fail);
            assert!(report.findings.iter().any(|f| matches!(f.rule, "PKG-DUP-ENTRY" | "PKG-CASE-COLLISION")), "{report:?}");
            assert!(report.coverage_notes.iter().any(|note| note.contains(&coverage)), "{spelling}: {report:?}");
        }
    }
}

#[test]
fn colliding_document_relationships_withhold_in_both_orders() {
    let mut doc = settings_doc(SEPARATOR);
    add_footnotes(&mut doc, "word/notes.xml");
    let wired = rels_xml(&(rel("settings", "settings.xml") + &rel("footnotes", "notes.xml")));
    assert_colliding_records_withhold(&doc, DOC_RELS, &wired);
}

#[test]
fn colliding_settings_withhold_in_both_orders() {
    let doc = settings_doc(SEPARATOR);
    assert_colliding_records_withhold(&doc, SETTINGS, format!("<w:settings {NS}/>").as_bytes());
}

#[test]
fn an_extension_relationship_does_not_supply_the_standard_notes_role() {
    let mut doc = settings_doc(SEPARATOR);
    add_footnotes(&mut doc, "word/notes.xml");
    let extension = format!(r#"<Relationship Id="notes" Type="{OFFICE_2011_REL}/footnotes" Target="notes.xml"/>"#);
    doc.set_doc_rels(&(rel("settings", "settings.xml") + &extension));
    assert_missing_part(&doc, "footnotes");
}

#[test]
fn an_extension_relationship_does_not_select_settings_for_the_check() {
    let mut doc = settings_doc(SEPARATOR);
    doc.set_doc_rels(&format!(r#"<Relationship Id="settings" Type="{OFFICE_2011_REL}/settings" Target="settings.xml"/>"#));
    assert_no_missing_part(&validate_bytes(&doc.build()), Verdict::Pass);
}

#[test]
fn visible_references_survive_a_skipped_sibling_in_both_orders() {
    let zoom = "<mc:AlternateContent><mc:Choice Requires=\"w\"><w:zoom w:percent=\"100\"/></mc:Choice><mc:Fallback><w:zoom w:percent=\"100\"/></mc:Fallback></mc:AlternateContent>";
    for body in [format!("{zoom}{SEPARATOR}"), format!("{SEPARATOR}{zoom}")] {
        assert_missing_part(&settings_doc(&body), "footnotes");
    }
}

#[test]
fn a_skipped_reference_in_one_family_does_not_hide_the_other_family() {
    let endnote = r#"<w:endnotePr><w:endnote w:id="-1"/></w:endnotePr>"#;
    for (visible, skipped, family) in [(SEPARATOR, endnote, "footnotes"), (endnote, SEPARATOR, "endnotes")] {
        let doc = settings_doc(&format!("{visible}<mc:AlternateContent><mc:Fallback>{skipped}</mc:Fallback></mc:AlternateContent>"));
        assert_missing_part(&doc, family);
        let report = validate_bytes(&doc.build());
        assert!(report.coverage_notes.iter().any(|note| note.contains("note references") && note.contains("mc:AlternateContent")), "{report:?}");
    }
}
