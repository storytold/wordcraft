//! Synthetic OOXML fixtures made here; no consumer-generated document or assets are used.
//! Missing parts and missing IDs in existing parts have different measured impact.
#![allow(clippy::unwrap_used, clippy::unreachable)]

use crate::common::{CT_ENDNOTES, CT_FOOTNOTES, CT_GLOSSARY, CT_SETTINGS, Doc, NS, rels_xml};
use wordcraft_validate::{Evidence, Report, Severity, validate_bytes};

fn rel(kind: &str, target: &str) -> String {
    format!(r#"<Relationship Id="{target}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/>"#)
}

fn settings(foot: bool, end: bool) -> String {
    let foot = if foot { r#"<w:footnote w:id="-1"/>"# } else { "" };
    let end = if end { r#"<w:endnote w:id="-1"/>"# } else { "" };
    format!(r#"<w:settings {NS}><w:footnotePr>{foot}</w:footnotePr><w:endnotePr>{end}</w:endnotePr></w:settings>"#)
}

fn fixture(foot: bool, end: bool) -> Doc {
    let mut doc = Doc::minimal();
    doc.add_with_override("word/settings.xml", CT_SETTINGS, settings(foot, end));
    doc.set_doc_rels(&rel("settings", "settings.xml"));
    doc
}

fn add_notes(doc: &mut Doc, end: bool, id: i32) -> String {
    let (note, ct) = if end { ("endnote", CT_ENDNOTES) } else { ("footnote", CT_FOOTNOTES) };
    let file = format!("{note}s.xml");
    doc.add_with_override(&format!("word/{file}"), ct, format!(r#"<w:{note}s {NS}><w:{note} w:id="{id}"><w:p/></w:{note}></w:{note}s>"#));
    rel(&format!("{note}s"), &file)
}

fn dangling(report: &Report) -> Vec<(Severity, Evidence)> {
    report.findings.iter().filter(|f| f.rule == "NOTE-PR-DANGLING").map(|f| (f.severity, f.evidence)).collect()
}

#[test]
fn settings_references_to_an_established_missing_notes_part_are_errors() {
    for (foot, end) in [(true, false), (false, true), (true, true)] {
        let report = validate_bytes(&fixture(foot, end).build());
        assert_eq!(dangling(&report), vec![(Severity::Error, Evidence::Observed); usize::from(foot) + usize::from(end)], "{report:?}");
    }
}

#[test]
fn empty_note_properties_do_not_require_notes_parts() {
    let report = validate_bytes(&fixture(false, false).build());
    assert!(dangling(&report).is_empty(), "{report:?}");
}

#[test]
fn present_parts_keep_matching_ids_clean_and_missing_ids_inferred() {
    for end in [false, true] {
        for id in [-1, 7] {
            let mut doc = fixture(!end, end);
            let notes_rel = add_notes(&mut doc, end, id);
            doc.set_doc_rels(&(rel("settings", "settings.xml") + &notes_rel));
            let report = validate_bytes(&doc.build());
            let expected = if id == -1 { vec![] } else { vec![(Severity::Warning, Evidence::Inferred)] };
            assert_eq!(dangling(&report), expected, "{report:?}");
        }
    }
}

#[test]
fn a_present_sibling_does_not_hide_the_missing_family() {
    for end in [false, true] {
        let mut doc = fixture(true, true);
        let notes_rel = add_notes(&mut doc, end, -1);
        doc.set_doc_rels(&(rel("settings", "settings.xml") + &notes_rel));
        let report = validate_bytes(&doc.build());
        assert_eq!(dangling(&report), vec![(Severity::Error, Evidence::Observed)], "{report:?}");
        let finding = report.findings.iter().find(|f| f.rule == "NOTE-PR-DANGLING").unwrap();
        assert!(finding.message.contains(if end { "footnote" } else { "endnote" }));
    }
}

#[test]
fn an_ambiguous_sibling_does_not_withhold_a_proven_missing_family() {
    let mut doc = fixture(true, true);
    let end_rel = add_notes(&mut doc, true, -1);
    doc.add_with_override("word/other.xml", CT_ENDNOTES, format!(r#"<w:endnotes {NS}/>"#));
    doc.set_doc_rels(&(rel("settings", "settings.xml") + &end_rel + &rel("endnotes", "other.xml")));
    let report = validate_bytes(&doc.build());
    assert_eq!(dangling(&report), vec![(Severity::Error, Evidence::Observed)], "{report:?}");
    assert!(report.coverage_notes.iter().any(|n| n.contains("footnotePr/endnotePr")), "{report:?}");
}

#[test]
fn main_notes_do_not_supply_a_glossary_owners_settings() {
    let mut doc = fixture(true, false);
    let notes_rel = add_notes(&mut doc, false, -1);
    doc.add_with_override("word/glossary/document.xml", CT_GLOSSARY, format!(r#"<w:glossaryDocument {NS}><w:docParts/></w:glossaryDocument>"#));
    doc.add_with_override("word/glossary/settings.xml", CT_SETTINGS, settings(true, false));
    doc.set("word/glossary/_rels/document.xml.rels", rels_xml(&rel("settings", "settings.xml")));
    doc.set_doc_rels(&(rel("settings", "settings.xml") + &notes_rel + &rel("glossaryDocument", "glossary/document.xml")));
    let report = validate_bytes(&doc.build());
    assert_eq!(dangling(&report), vec![(Severity::Error, Evidence::Observed)], "{report:?}");
}

#[test]
fn ambiguous_and_unreadable_sources_withhold_missing_part_conclusions() {
    for shape in ["competing settings", "competing notes", "truncated settings", "truncated notes", "truncated relationships"] {
        let mut doc = fixture(true, false);
        let mut relationships = rel("settings", "settings.xml");
        match shape {
            "competing settings" => {
                doc.add_with_override("word/other.xml", CT_SETTINGS, settings(false, false));
                relationships += &rel("settings", "other.xml");
            }
            "competing notes" => {
                relationships += &add_notes(&mut doc, false, -1);
                doc.add_with_override("word/other.xml", CT_FOOTNOTES, format!(r#"<w:footnotes {NS}/>"#));
                relationships += &rel("footnotes", "other.xml");
            }
            "truncated settings" => doc.set("word/settings.xml", format!(r#"<w:settings {NS}><w:footnotePr><w:footnote w:id="-1"/>"#)),
            "truncated notes" => {
                relationships += &add_notes(&mut doc, false, 7);
                doc.set("word/footnotes.xml", format!(r#"<w:footnotes {NS}><w:footnote w:id="7"/>"#));
            }
            "truncated relationships" => {}
            _ => unreachable!(),
        }
        doc.set_doc_rels(&relationships);
        if shape == "truncated relationships" {
            let bytes = doc.get("word/_rels/document.xml.rels");
            let xml = String::from_utf8_lossy(bytes).replace("</Relationships>", "");
            doc.set("word/_rels/document.xml.rels", xml.into_bytes());
        }
        let report = validate_bytes(&doc.build());
        assert!(dangling(&report).is_empty(), "{shape}: {report:?}");
        assert!(report.coverage_notes.iter().any(|n| n.contains("footnotePr/endnotePr")), "{shape}: {report:?}");
    }
}

#[test]
fn unrelated_settings_do_not_prove_a_missing_notes_part() {
    for shape in ["orphan", "custom relationship", "unestablished main"] {
        let mut doc = fixture(true, false);
        match shape {
            "orphan" => doc.set_doc_rels(""),
            "custom relationship" => doc.set_doc_rels(r#"<Relationship Id="settings" Type="urn:custom/settings" Target="settings.xml"/>"#),
            "unestablished main" => doc.set_document_raw(&format!(r#"<w:unknown {NS}/>"#)),
            _ => unreachable!(),
        }
        let report = validate_bytes(&doc.build());
        assert!(!dangling(&report).contains(&(Severity::Error, Evidence::Observed)), "{shape}: {report:?}");
    }
}
