//! Synthetic settings and notes packages built in memory with the shared DOCX builder.

use crate::common::{CT_FOOTNOTES, CT_SETTINGS, Doc, NS, corrupt_entry_data};
use wordcraft_validate::{Evidence, Report, Severity, Verdict, validate_bytes};

const RULE: &str = "NOTE-PR-MISSING-PART";
const SETTINGS: &str = "word/settings.xml";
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
