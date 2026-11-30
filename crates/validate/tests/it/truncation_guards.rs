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

/// Hazard 4A: DOCTYPE in `word/document.xml` (main part) at >20,000 entries where `pkg.main` becomes `Unknown`.
fn hazard4_doctype_main_fixture(filler_count: usize) -> Vec<u8> {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[]);
    let doc = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><!DOCTYPE w:document [<!ENTITY greeting "hello">]><w:document {NS}><w:body><w:p><w:r><w:t>hello</w:t></w:r></w:p></w:body></w:document>"#
    )
    .into_bytes();
    let mut entries = vec![
        ("[Content_Types].xml".to_string(), ct),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), doc),
        ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
    ];
    push_bin_fillers(&mut entries, filler_count);
    stored_zip(&entries)
}

/// Hazard 4B: InternalEntity DOCTYPE in `customXml/item1.xml` with `word/_rels/document.xml.rels`
/// past entry 20,000 so `relationship_targets(pkg, "customXml")` is truncated.
fn hazard4_doctype_custom_xml_fixture(filler_count: usize) -> Vec<u8> {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[]);
    let item = br#"<?xml version="1.0"?><!DOCTYPE root [<!ENTITY greeting "hello">]><root/>"#.to_vec();
    let doc_rels = common::rels_xml(&format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#));
    let mut entries = vec![
        ("[Content_Types].xml".to_string(), ct),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("customXml/item1.xml".to_string(), item),
    ];
    push_bin_fillers(&mut entries, filler_count);
    entries.push(("word/_rels/document.xml.rels".to_string(), doc_rels));
    stored_zip(&entries)
}

#[test]
fn hazard4_xml_doctype_does_not_downgrade_when_main_or_relationship_targets_truncated() {
    // Subcase A: main part DOCTYPE -> Error (Fail) both below and above threshold.
    let below_main = validate_bytes(&hazard4_doctype_main_fixture(0));
    assert_eq!(below_main.verdict, Verdict::Fail, "below main doctype: {below_main:?}");
    let f = below_main.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/document.xml")).unwrap();
    assert_eq!(f.severity, Severity::Error);

    let above_main = validate_bytes(&hazard4_doctype_main_fixture(ENTRY_LIMIT));
    assert_eq!(above_main.verdict, Verdict::Fail, "above main doctype: {above_main:?}");
    let f = above_main.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/document.xml")).unwrap();
    assert_eq!(f.severity, Severity::Error, "main DOCTYPE must not downgrade to Warning: {f:?}");

    // Subcase B: customXml DOCTYPE with defining .rels past entry 20,000 -> Error (Fail) both below and above threshold.
    let below_cx = validate_bytes(&hazard4_doctype_custom_xml_fixture(0));
    assert_eq!(below_cx.verdict, Verdict::Fail, "below customXml doctype: {below_cx:?}");
    let f = below_cx.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!(f.severity, Severity::Error);

    let above_cx = validate_bytes(&hazard4_doctype_custom_xml_fixture(ENTRY_LIMIT));
    assert_eq!(above_cx.verdict, Verdict::Fail, "above customXml doctype: {above_cx:?}");
    let f = above_cx.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!(f.severity, Severity::Error, "customXml DOCTYPE must not downgrade to Warning: {f:?}");
}

/// Hazard 5: `Compat` flag defaults to `Off` instead of `Unknown` when `word/settings.xml` lies
/// past entry 20,000.
fn hazard5_compat_settings_past_limit_fixture(filler_count: usize) -> Vec<u8> {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/word/settings.xml", common::CT_SETTINGS)]);
    let settings = format!(r#"<?xml version="1.0"?><w:settings {NS}><w:uiCompat97to2003/></w:settings>"#).into_bytes();
    let doc_rels = common::rels_xml(&format!(r#"<Relationship Id="rS" Type="{R_NS}/settings" Target="settings.xml"/>"#));
    let mut entries = vec![
        ("[Content_Types].xml".to_string(), ct),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), doc_rels),
    ];
    push_bin_fillers(&mut entries, filler_count);
    entries.push(("word/settings.xml".to_string(), settings));
    stored_zip(&entries)
}

#[test]
fn hazard5_compat_flag_is_unknown_under_archive_truncation() {
    let below = validate_bytes(&hazard5_compat_settings_past_limit_fixture(0));
    assert_eq!(below.verdict, Verdict::Pass, "below compat: {below:?}");
    assert!(
        !below.coverage_notes.iter().any(|n| n.contains("compatibility limits")),
        "below should not report unknown compat: {:?}",
        below.coverage_notes
    );

    let above = validate_bytes(&hazard5_compat_settings_past_limit_fixture(ENTRY_LIMIT));
    assert_eq!(above.verdict, Verdict::Incomplete, "above compat: {above:?}");
    assert!(
        above.coverage_notes.iter().any(|n| n.contains("compatibility limits")),
        "truncated archive must treat unobserved compat flag as Unknown: {:?}",
        above.coverage_notes
    );
}

/// Audited neighbour A: `PKG-NO-MAIN` via duplicate `_rels/.rels` past record 20,000 when
/// `zip.len() == 20_000` (`entries_truncated == false`, `directory_truncated == true`).
fn audited_duplicate_package_rels_fixture(filler_count: usize, first_empty: bool) -> Vec<u8> {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[]);
    let empty_rels = common::rels_xml("");
    let full_rels = common::package_rels_xml();
    let (first, second) = if first_empty { (empty_rels, full_rels) } else { (full_rels, empty_rels) };
    let mut entries = vec![
        ("[Content_Types].xml".to_string(), ct),
        ("_rels/.rels".to_string(), first),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
    ];
    push_bin_fillers(&mut entries, filler_count);
    entries.push(("_rels/.xels".to_string(), second));
    common::replace_all(&stored_zip(&entries), b"_rels/.xels", b"_rels/.rels")
}

/// Audited neighbour B: `CT-UNDECLARED` via duplicate `[Content_Types].xml` past record 20,000.
fn audited_duplicate_content_types_fixture(filler_count: usize, first_omits_extra: bool) -> Vec<u8> {
    let ct_with_extra = common::content_types_xml(&[("bin", "application/octet-stream"), ("dat", "application/octet-stream")], &[]);
    let ct_without_extra = common::content_types_xml(&[("bin", "application/octet-stream")], &[]);
    let (first, second) = if first_omits_extra { (ct_without_extra, ct_with_extra) } else { (ct_with_extra, ct_without_extra) };
    let mut entries = vec![
        ("[Content_Types].xml".to_string(), first),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
        ("word/extra.dat".to_string(), b"data".to_vec()),
    ];
    push_bin_fillers(&mut entries, filler_count);
    entries.push(("[Content_Types].xmx".to_string(), second));
    common::replace_all(&stored_zip(&entries), b"[Content_Types].xmx", b"[Content_Types].xml")
}

/// Audited neighbour C: `ID-COMMENT-REF` via duplicate `word/comments.xml` past record 20,000 when
/// `zip.len() == 20_000` (`entries_truncated == false`, `directory_truncated == true`).
fn audited_duplicate_comments_fixture(filler_count: usize, first_empty: bool) -> Vec<u8> {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/word/comments.xml", common::CT_COMMENTS)]);
    let doc = common::document_xml(r#"<w:p><w:r><w:commentReference w:id="1"/></w:r></w:p>"#);
    let doc_rels = common::rels_xml(&format!(r#"<Relationship Id="rC" Type="{R_NS}/comments" Target="comments.xml"/>"#));
    let empty_comments = format!(r#"<?xml version="1.0"?><w:comments {NS}/>"#).into_bytes();
    let full_comments = format!(r#"<?xml version="1.0"?><w:comments {NS}><w:comment w:id="1"><w:p/></w:comment></w:comments>"#).into_bytes();
    let (first, second) = if first_empty { (empty_comments, full_comments) } else { (full_comments, empty_comments) };
    let mut entries = vec![
        ("[Content_Types].xml".to_string(), ct),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), doc),
        ("word/_rels/document.xml.rels".to_string(), doc_rels),
        ("word/comments.xml".to_string(), first),
    ];
    push_bin_fillers(&mut entries, filler_count);
    entries.push(("word/comments.xmx".to_string(), second));
    common::replace_all(&stored_zip(&entries), b"word/comments.xmx", b"word/comments.xml")
}

#[test]
fn audited_directory_truncation_guards_neighboring_absence_checks() {
    for first_missing in [true, false] {
        // Neighbour A: duplicate _rels/.rels at dir record 20,001 (zip.len() == 20,000).
        let below_main = validate_bytes(&audited_duplicate_package_rels_fixture(0, first_missing));
        assert!(below_main.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"));
        assert!(!below_main.findings.iter().any(|f| f.rule == "PKG-NO-MAIN"));

        let above_main = validate_bytes(&audited_duplicate_package_rels_fixture(ENTRY_LIMIT - 4, first_missing));
        assert_eq!(above_main.verdict, Verdict::Incomplete, "above dup _rels/.rels (first_missing={first_missing}): {above_main:?}");
        assert!(!above_main.findings.iter().any(|f| f.rule == "PKG-NO-MAIN"), "{:?}", above_main.findings);

        // Neighbour B: duplicate [Content_Types].xml at dir record 20,001 (zip.len() == 20,000).
        let below_ct = validate_bytes(&audited_duplicate_content_types_fixture(0, first_missing));
        assert!(below_ct.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"));

        let above_ct = validate_bytes(&audited_duplicate_content_types_fixture(ENTRY_LIMIT - 5, first_missing));
        assert_eq!(above_ct.verdict, Verdict::Incomplete, "above dup [Content_Types].xml (first_missing={first_missing}): {above_ct:?}");
        assert!(!above_ct.findings.iter().any(|f| f.rule == "CT-UNDECLARED"), "{:?}", above_ct.findings);

        // Neighbour C: duplicate word/comments.xml at dir record 20,001 (zip.len() == 20,000).
        let below_com = validate_bytes(&audited_duplicate_comments_fixture(0, first_missing));
        assert!(below_com.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"));
        assert!(!below_com.findings.iter().any(|f| f.rule == "ID-COMMENT-REF"));

        let above_com = validate_bytes(&audited_duplicate_comments_fixture(ENTRY_LIMIT - 5, first_missing));
        assert_eq!(above_com.verdict, Verdict::Incomplete, "above dup comments.xml (first_missing={first_missing}): {above_com:?}");
        assert!(!above_com.findings.iter().any(|f| f.rule == "ID-COMMENT-REF"), "{:?}", above_com.findings);

        // Neighbour D: duplicate word/document.xml at dir record 20,001 (contentPart consumption).
        let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/customXml/item1.xml", "text/xml")]);
        let doc_with_cp = common::document_xml(r#"<w:p><w:r><w:contentPart r:id="rId1"/></w:r></w:p>"#);
        let doc_without_cp = common::document_xml("<w:p/>");
        let (first_doc, second_doc) = if first_missing { (doc_without_cp, doc_with_cp) } else { (doc_with_cp, doc_without_cp) };
        let doc_rels = common::rels_xml(&format!(r#"<Relationship Id="rId1" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#));
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), first_doc),
            ("word/_rels/document.xml.rels".to_string(), doc_rels),
            ("customXml/item1.xml".to_string(), b"<root/>".to_vec()),
        ];
        push_bin_fillers(&mut entries, ENTRY_LIMIT - 5);
        entries.push(("word/document.xmx".to_string(), second_doc));
        let dup_doc_zip = common::replace_all(&stored_zip(&entries), b"word/document.xmx", b"word/document.xml");
        let above_cp = validate_bytes(&dup_doc_zip);
        assert_eq!(above_cp.verdict, Verdict::Incomplete, "above dup document.xml (first_missing={first_missing}): {above_cp:?}");
        assert!(!above_cp.findings.iter().any(|f| f.rule == "CT-MISMATCH"), "{:?}", above_cp.findings);
    }
}
