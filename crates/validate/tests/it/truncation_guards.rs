//! Regression tests for #5985: truncation-bypass hazards in secondary lookups at >20,000 entries.

use std::io::{Cursor, Write};

use wordcraft_validate::{Severity, Verdict, validate_bytes};
use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

use crate::common::{self, NS};

const R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const ENTRY_LIMIT: usize = 20_000;

/// Build an uncompressed zip quickly so >20,000-entry fixtures run in milliseconds.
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

/// Hazard 1: CT-MISMATCH via truncated `role_targets`.
///
/// `word/owner.bin` carries a non-XML content type (`application/octet-stream`) and is only
/// classified as XML because `word/_rels/extra.xml.rels` targets it via an XML relationship role
/// (`header`). It consumes its own `customXml` relationship (`rId1` -> `customXml/item1.xml`,
/// `text/xml`) via `<w:contentPart r:id="rId1"/>`. When `word/_rels/extra.xml.rels` lies beyond
/// the 20,000-entry limit, `role_targets` is truncated and must not conclude `word/owner.bin` is
/// non-XML and manufacture a `CT-MISMATCH` Error.
fn hazard1_ct_mismatch_fixture(filler_count: usize) -> Vec<u8> {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/customXml/item1.xml", "text/xml")]);
    let owner_xml = format!(r#"<?xml version="1.0"?><w:hdr {NS}><w:p><w:contentPart r:id="rId1"/></w:p></w:hdr>"#).into_bytes();
    let owner_rels = common::rels_xml(&format!(r#"<Relationship Id="rId1" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#));
    let extra_rels = common::rels_xml(&format!(r#"<Relationship Id="rH" Type="{R_NS}/header" Target="owner.bin"/>"#));
    let mut entries = vec![
        ("[Content_Types].xml".to_string(), ct),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
        ("word/owner.bin".to_string(), owner_xml),
        ("word/_rels/owner.bin.rels".to_string(), owner_rels),
        ("customXml/item1.xml".to_string(), b"<root/>".to_vec()),
    ];
    push_bin_fillers(&mut entries, filler_count);
    entries.push(("word/_rels/extra.xml.rels".to_string(), extra_rels));
    stored_zip(&entries)
}

#[test]
fn hazard1_ct_mismatch_withholds_error_when_role_targets_truncated() {
    let below = validate_bytes(&hazard1_ct_mismatch_fixture(0));
    assert_eq!(below.verdict, Verdict::Pass, "below threshold: {below:?}");
    assert!(below.findings.is_empty(), "below threshold findings: {:?}", below.findings);

    let above = validate_bytes(&hazard1_ct_mismatch_fixture(ENTRY_LIMIT));
    assert_eq!(above.verdict, Verdict::Incomplete, "above threshold: {above:?}");
    assert!(!above.findings.iter().any(|f| f.rule == "CT-MISMATCH"), "truncated role_targets must not manufacture CT-MISMATCH: {:?}", above.findings);
    assert!(
        above.coverage_notes.iter().any(|n| n.contains("contentPart pairing")),
        "expected contentPart pairing coverage note: {:?}",
        above.coverage_notes
    );
}

/// Hazard 2: REL-REF-MISSING via truncated `collapsed_names`.
///
/// `word/document.xml` references `r:id="rId1"`. The archive holds two records for
/// `word/_rels/document.xml.rels`: one defines `rId1` (external hyperlink) and one is empty.
/// When the second `.rels` record lies past central-directory record 20,000, `collapsed_names`
/// stops at 20,000 and never sees the duplicate, so `check_part_refs` must not manufacture
/// `REL-REF-MISSING` from the retained empty record.
fn hazard2_duplicate_rels_fixture(filler_count: usize, first_empty: bool) -> Vec<u8> {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[]);
    let doc = common::document_xml(r#"<w:p><w:hyperlink r:id="rId1"><w:r><w:t>Link</w:t></w:r></w:hyperlink></w:p>"#);
    let empty_rels = common::rels_xml("");
    let full_rels =
        common::rels_xml(&format!(r#"<Relationship Id="rId1" Type="{R_NS}/hyperlink" Target="https://example.com" TargetMode="External"/>"#));
    let (first, second) = if first_empty { (empty_rels, full_rels) } else { (full_rels, empty_rels) };
    let mut entries = vec![
        ("[Content_Types].xml".to_string(), ct),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), doc),
        ("word/_rels/document.xml.rels".to_string(), first),
    ];
    push_bin_fillers(&mut entries, filler_count);
    entries.push(("word/_rels/document.xml.xels".to_string(), second));
    common::replace_all(&stored_zip(&entries), b"word/_rels/document.xml.xels", b"word/_rels/document.xml.rels")
}

#[test]
fn hazard2_rel_ref_missing_withholds_error_when_collapsed_names_truncated() {
    for first_empty in [true, false] {
        // Below threshold: duplicate is observed -> PKG-DUP-ENTRY (Fail), NO REL-REF-MISSING.
        let below = validate_bytes(&hazard2_duplicate_rels_fixture(0, first_empty));
        assert_eq!(below.verdict, Verdict::Fail, "below threshold (first_empty={first_empty}): {below:?}");
        assert!(below.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"), "expected PKG-DUP-ENTRY below threshold: {:?}", below.findings);
        assert!(!below.findings.iter().any(|f| f.rule == "REL-REF-MISSING"), "must not fire REL-REF-MISSING below threshold: {:?}", below.findings);

        // Above threshold (both dir.total == 20_001 with zip.len() == 20_000, and zip.len() > 20_000):
        // duplicate sits past record 20,000 -> must be Incomplete, never manufactured REL-REF-MISSING.
        for filler_count in [ENTRY_LIMIT - 4, ENTRY_LIMIT] {
            let above = validate_bytes(&hazard2_duplicate_rels_fixture(filler_count, first_empty));
            assert_eq!(above.verdict, Verdict::Incomplete, "above threshold (fillers={filler_count}, first_empty={first_empty}): {above:?}");
            assert!(
                !above.findings.iter().any(|f| f.rule == "REL-REF-MISSING"),
                "truncated collapsed_names must not manufacture REL-REF-MISSING (fillers={filler_count}, first_empty={first_empty}): {:?}",
                above.findings
            );
        }
    }
}

/// Hazard 3A: malformed main part with `_rels/.rels` either in the prefix or past entry 20,000.
fn hazard3_malformed_main_fixture(filler_count: usize, rels_past_limit: bool) -> Vec<u8> {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[]);
    let bad_doc = format!(r#"<?xml version="1.0"?><w:document {NS}><w:body></w:document>"#).into_bytes();
    let mut entries = vec![("[Content_Types].xml".to_string(), ct)];
    if !rels_past_limit {
        entries.push(("_rels/.rels".to_string(), common::package_rels_xml()));
    }
    entries.push(("word/document.xml".to_string(), bad_doc));
    entries.push(("word/_rels/document.xml.rels".to_string(), common::rels_xml("")));
    push_bin_fillers(&mut entries, filler_count);
    if rels_past_limit {
        entries.push(("_rels/.rels".to_string(), common::package_rels_xml()));
    }
    stored_zip(&entries)
}

/// Hazard 3B: malformed reachable header part with `word/_rels/document.xml.rels` past entry 20,000.
fn hazard3_malformed_reachable_fixture(filler_count: usize) -> Vec<u8> {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/word/header1.xml", common::CT_HEADER)]);
    let bad_hdr = format!(r#"<?xml version="1.0"?><w:hdr {NS}><w:p></w:hdr>"#).into_bytes();
    let doc_rels = common::rels_xml(&format!(r#"<Relationship Id="rIdH" Type="{R_NS}/header" Target="header1.xml"/>"#));
    let mut entries = vec![
        ("[Content_Types].xml".to_string(), ct),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/header1.xml".to_string(), bad_hdr),
    ];
    push_bin_fillers(&mut entries, filler_count);
    entries.push(("word/_rels/document.xml.rels".to_string(), doc_rels));
    stored_zip(&entries)
}

#[test]
fn hazard3_xml_malformed_does_not_downgrade_when_reachable_or_main_truncated() {
    // Subcase A: malformed main part -> Corrupt (Fail) both below and above threshold.
    for rels_past_limit in [true, false] {
        let below = validate_bytes(&hazard3_malformed_main_fixture(0, rels_past_limit));
        assert_eq!(below.verdict, Verdict::Fail, "below main (rels_past={rels_past_limit}): {below:?}");
        let f_below = below.findings.iter().find(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/document.xml")).unwrap();
        assert_eq!(f_below.severity, Severity::Corrupt);

        let above = validate_bytes(&hazard3_malformed_main_fixture(ENTRY_LIMIT, rels_past_limit));
        assert_eq!(above.verdict, Verdict::Fail, "above main (rels_past={rels_past_limit}): {above:?}");
        let f_above = above.findings.iter().find(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/document.xml")).unwrap();
        assert_eq!(f_above.severity, Severity::Corrupt, "main part must not downgrade from Corrupt: {f_above:?}");
    }

    // Subcase B: malformed reachable part -> Error (Fail) both below and above threshold.
    let below = validate_bytes(&hazard3_malformed_reachable_fixture(0));
    assert_eq!(below.verdict, Verdict::Fail, "below reachable: {below:?}");
    let f_below = below.findings.iter().find(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/header1.xml")).unwrap();
    assert_eq!(f_below.severity, Severity::Error);

    let above = validate_bytes(&hazard3_malformed_reachable_fixture(ENTRY_LIMIT));
    assert_eq!(above.verdict, Verdict::Fail, "above reachable: {above:?}");
    let f_above = above.findings.iter().find(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/header1.xml")).unwrap();
    assert_eq!(f_above.severity, Severity::Error, "reachable part must not downgrade to Warning: {f_above:?}");
}
