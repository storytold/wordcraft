//! Regression tests for #5985: truncation-bypass hazards in secondary lookups at >20,000 entries.

use std::io::{Cursor, Write};

use wordcraft_validate::{Verdict, validate_bytes};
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
