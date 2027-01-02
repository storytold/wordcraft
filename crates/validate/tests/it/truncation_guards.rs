//! Regression tests for #5985: truncation-bypass hazards in secondary lookups at >20,000 entries.

use std::io::{Cursor, Write};

use wordcraft_validate::{Evidence, Severity, Verdict, validate_bytes};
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
fn hazard3_xml_malformed_requires_observed_reachability() {
    // Subcase A: malformed main part -> Corrupt only with the selecting root visible.
    for rels_past_limit in [true, false] {
        let below = validate_bytes(&hazard3_malformed_main_fixture(0, rels_past_limit));
        assert_eq!(below.verdict, Verdict::Fail, "below main (rels_past={rels_past_limit}): {below:?}");
        let f_below = below.findings.iter().find(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/document.xml")).unwrap();
        assert_eq!(f_below.severity, Severity::Corrupt);

        let above = validate_bytes(&hazard3_malformed_main_fixture(ENTRY_LIMIT, rels_past_limit));
        assert_eq!(
            above.verdict,
            if rels_past_limit { Verdict::Incomplete } else { Verdict::Fail },
            "above main (rels_past={rels_past_limit}): {above:?}"
        );
        let f_above = above.findings.iter().find(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/document.xml")).unwrap();
        assert_eq!(f_above.severity, if rels_past_limit { Severity::Warning } else { Severity::Corrupt });
    }

    // Subcase B: malformed reachable part -> Error only with an observed relationship.
    let below = validate_bytes(&hazard3_malformed_reachable_fixture(0));
    assert_eq!(below.verdict, Verdict::Fail, "below reachable: {below:?}");
    let f_below = below.findings.iter().find(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/header1.xml")).unwrap();
    assert_eq!(f_below.severity, Severity::Error);

    let above = validate_bytes(&hazard3_malformed_reachable_fixture(ENTRY_LIMIT));
    assert_eq!(above.verdict, Verdict::Incomplete, "above reachable: {above:?}");
    let f_above = above.findings.iter().find(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/header1.xml")).unwrap();
    assert_eq!(f_above.severity, Severity::Warning);
}

/// Hazard 4A: DOCTYPE in `word/document.xml` (main part) at >20,000 entries where ordinary
/// `pkg.main` becomes `Unknown` from unrelated padding, while `pkg.observed_main` retains the
/// complete, unambiguous root selection so the `MainDocument` cell keeps its measured `Error` grade.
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
fn hazard4_xml_doctype_requires_observed_roles() {
    // Subcase A: main part DOCTYPE -> Error only with an established main selection.
    let below_main = validate_bytes(&hazard4_doctype_main_fixture(0));
    assert_eq!(below_main.verdict, Verdict::Fail, "below main doctype: {below_main:?}");
    let f = below_main.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/document.xml")).unwrap();
    assert_eq!(f.severity, Severity::Error);

    let above_main = validate_bytes(&hazard4_doctype_main_fixture(ENTRY_LIMIT));
    assert_eq!(above_main.verdict, Verdict::Fail, "above main doctype: {above_main:?}");
    let f = above_main.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/document.xml")).unwrap();
    assert_eq!(
        (f.severity, f.evidence),
        (Severity::Error, Evidence::ByConstruction),
        "main DOCTYPE with proven observed_main retains Error grade under unrelated padding truncation: {f:?}"
    );

    // Subcase B: customXml DOCTYPE with defining .rels past entry 20,000 -> Error below limit,
    // downgraded through XML_DOCTYPE_UNMEASURED + Incomplete once the selecting source crosses the boundary.
    let below_cx = validate_bytes(&hazard4_doctype_custom_xml_fixture(0));
    assert_eq!(below_cx.verdict, Verdict::Fail, "below customXml doctype: {below_cx:?}");
    let f = below_cx.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!(f.severity, Severity::Error);

    let above_cx = validate_bytes(&hazard4_doctype_custom_xml_fixture(ENTRY_LIMIT));
    assert_eq!(above_cx.verdict, Verdict::Incomplete, "above customXml doctype: {above_cx:?}");
    let f = above_cx.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!(
        (f.severity, f.evidence),
        (Severity::Warning, Evidence::ByConstruction),
        "customXml DOCTYPE with unestablished selecting source downgrades through XML_DOCTYPE_UNMEASURED: {f:?}"
    );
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

/// Finding 1: reader multiplicity (before leading-slash trim) and package-name ambiguity (after
/// leading-slash trim / case folding) must be accounted separately.
#[test]
fn finding1_residual_separates_reader_multiplicity_and_package_name_ambiguity() {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[]);
    let doc = common::document_xml(r#"<w:p><w:hyperlink r:id="rId1"><w:r><w:t>Link</w:t></w:r></w:hyperlink></w:p>"#);
    let empty_rels = common::rels_xml("");
    let full_rels =
        common::rels_xml(&format!(r#"<Relationship Id="rId1" Type="{R_NS}/hyperlink" Target="https://example.com" TargetMode="External"/>"#));

    // Variant 1A: 20,001 raw records, 20,000 reader keys, 1 prefix leading-slash pair
    // (`/word/a.xml` + `word/a.xml`), and an exact duplicate `word/_rels/document.xml.rels` at
    // record 20,001. Neither body order may emit REL-REF-MISSING.
    for first_empty in [true, false] {
        let (first, second) = if first_empty { (&empty_rels, &full_rels) } else { (&full_rels, &empty_rels) };
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), doc.clone()),
            ("word/_rels/document.xml.rels".to_string(), first.clone()),
            ("Xword/a.xml".to_string(), b"<r/>".to_vec()),
            ("word/a.xml".to_string(), b"<r/>".to_vec()),
        ];
        push_bin_fillers(&mut entries, ENTRY_LIMIT - 6);
        entries.push(("word/_rels/document.xml.xels".to_string(), second.clone()));
        let bytes = common::replace_all(
            &common::replace_all(&stored_zip(&entries), b"Xword/a.xml", b"/word/a.xml"),
            b"word/_rels/document.xml.xels",
            b"word/_rels/document.xml.rels",
        );
        let r = validate_bytes(&bytes);
        assert!(
            !r.findings.iter().any(|f| f.rule == "REL-REF-MISSING"),
            "variant 1A must not emit REL-REF-MISSING (first_empty={first_empty}): {:?}",
            r.findings
        );
        assert!(r.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"), "expected prefix PKG-DUP-ENTRY for word/a.xml: {:?}", r.findings);
    }

    // Variant 1B: 20,001 distinct reader keys, 0 prefix excess; record 20,001 is a leading-slash
    // spelling `/word/_rels/document.xml.rels` defining `rId1`. Must withhold REL-REF-MISSING.
    {
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), doc.clone()),
            ("word/_rels/document.xml.rels".to_string(), empty_rels.clone()),
        ];
        push_bin_fillers(&mut entries, ENTRY_LIMIT - 4);
        entries.push(("Xword/_rels/document.xml.rels".to_string(), full_rels.clone()));
        let bytes = common::replace_all(&stored_zip(&entries), b"Xword/_rels/document.xml.rels", b"/word/_rels/document.xml.rels");
        let r = validate_bytes(&bytes);
        assert_eq!(r.verdict, Verdict::Incomplete, "variant 1B (20,001 keys, slash rels at 20,001): {r:?}");
        assert!(r.findings.is_empty(), "variant 1B must have zero findings: {:?}", r.findings);
    }

    // Variant 1B control at 20,000 raw records: leading-slash pair is recognized as PKG-DUP-ENTRY,
    // no REL-REF-MISSING.
    {
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), doc.clone()),
            ("word/_rels/document.xml.rels".to_string(), empty_rels.clone()),
        ];
        push_bin_fillers(&mut entries, ENTRY_LIMIT - 5);
        entries.push(("Xword/_rels/document.xml.rels".to_string(), full_rels.clone()));
        let bytes = common::replace_all(&stored_zip(&entries), b"Xword/_rels/document.xml.rels", b"/word/_rels/document.xml.rels");
        let r = validate_bytes(&bytes);
        assert!(r.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"));
        assert!(!r.findings.iter().any(|f| f.rule == "REL-REF-MISSING"), "{:?}", r.findings);
    }

    // Variant 1C: 20,001 distinct reader keys; record 20,001 is a case-variant spelling
    // `WORD/_RELS/DOCUMENT.XML.RELS` defining `rId1`. Must withhold REL-REF-MISSING.
    {
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), doc.clone()),
            ("word/_rels/document.xml.rels".to_string(), empty_rels.clone()),
        ];
        push_bin_fillers(&mut entries, ENTRY_LIMIT - 4);
        entries.push(("WORD/_RELS/DOCUMENT.XML.RELS".to_string(), full_rels.clone()));
        let r = validate_bytes(&stored_zip(&entries));
        assert_eq!(r.verdict, Verdict::Incomplete, "variant 1C (case rels at 20,001): {r:?}");
        assert!(r.findings.is_empty(), "variant 1C must have zero findings: {:?}", r.findings);
    }

    // All reader keys are loaded, and the duplicate affects only padding.
    for dup_pos_1based in [ENTRY_LIMIT - 1, ENTRY_LIMIT, ENTRY_LIMIT + 1] {
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), doc.clone()),
            ("word/_rels/document.xml.rels".to_string(), empty_rels.clone()),
            ("pad/f00000.bin".to_string(), Vec::new()),
        ];
        let before_dup = dup_pos_1based - 1 - entries.len();
        for i in 1..=before_dup {
            entries.push((format!("pad/f{i:05}.bin"), Vec::new()));
        }
        entries.push(("pad/f00000.xix".to_string(), Vec::new()));
        let mut next_i = before_dup + 1;
        while entries.len() < ENTRY_LIMIT + 1 {
            entries.push((format!("pad/f{next_i:05}.bin"), Vec::new()));
            next_i += 1;
        }
        let bytes = common::replace_all(&stored_zip(&entries), b"pad/f00000.xix", b"pad/f00000.bin");
        let r = validate_bytes(&bytes);
        assert!(
            r.findings.iter().any(|f| f.rule == "REL-REF-MISSING"),
            "unrelated dup at {dup_pos_1based} must retain genuine REL-REF-MISSING: {:?}",
            r.findings
        );
    }
}

#[test]
fn loaded_slash_spellings_guard_reference_ids_with_an_independent_duplicate() {
    let empty = common::rels_xml("");
    let full =
        common::rels_xml(&format!(r#"<Relationship Id="rId1" Type="{R_NS}/hyperlink" Target="https://example.invalid" TargetMode="External"/>"#));
    for total in [ENTRY_LIMIT - 1, ENTRY_LIMIT, ENTRY_LIMIT + 1] {
        for (first, slash) in [(&empty, &full), (&full, &empty)] {
            let mut entries = vec![
                ("[Content_Types].xml".into(), common::content_types_xml(&[("bin", "application/octet-stream")], &[])),
                ("_rels/.rels".into(), common::package_rels_xml()),
                ("word/document.xml".into(), common::document_xml(r#"<w:p><w:hyperlink r:id="rId1"/></w:p>"#)),
                ("word/_rels/document.xml.rels".into(), first.clone()),
                ("pad/first.bin".into(), Vec::new()),
                ("pad/other.bin".into(), Vec::new()),
            ];
            push_bin_fillers(&mut entries, total - 7);
            entries.push(("Xword/_rels/document.xml.rels".into(), slash.clone()));
            let bytes = common::replace_all(&stored_zip(&entries), b"Xword/_rels/document.xml.rels", b"/word/_rels/document.xml.rels");
            let bytes = common::replace_all(&bytes, b"pad/other.bin", b"pad/first.bin");
            let report = validate_bytes(&bytes);
            assert!(report.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"));
            assert!(!report.findings.iter().any(|f| f.rule == "REL-REF-MISSING"), "{total}: {report:?}");
        }
    }
}

/// Finding 2: an unrelated duplicate at 20,001 (with all 20,000 distinct keys examined) must not
/// suppress inventory-proven Errors (`PKG-NO-MAIN`, `CT-UNDECLARED`) or unrelated owner checks.
#[test]
fn finding2_unrelated_duplicate_preserves_established_inventory_and_owner_errors() {
    // Form 2A: 20,000 distinct names, readable manifest + document, NO `_rels/.rels`, unrelated
    // padding record duplicated at 20,001 -> PKG-NO-MAIN (Fail).
    {
        let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[]);
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("pad/f00000.bin".to_string(), Vec::new()),
        ];
        for i in 1..(ENTRY_LIMIT - 2) {
            entries.push((format!("pad/f{i:05}.bin"), Vec::new()));
        }
        entries.push(("pad/f00000.xix".to_string(), Vec::new()));
        let bytes = common::replace_all(&stored_zip(&entries), b"pad/f00000.xix", b"pad/f00000.bin");
        let r = validate_bytes(&bytes);
        assert_eq!(r.verdict, Verdict::Fail, "no-root + unrelated dup at 20,001: {r:?}");
        assert!(r.findings.iter().any(|f| f.rule == "PKG-NO-MAIN"), "expected PKG-NO-MAIN: {:?}", r.findings);
    }

    // Form 2B: 20,000 distinct names, readable manifest, undeclared `word/extra.dat`, unrelated
    // padding record duplicated at 20,001 -> CT-UNDECLARED (Fail).
    {
        let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[]);
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
            ("word/extra.dat".to_string(), b"data".to_vec()),
            ("pad/f00000.bin".to_string(), Vec::new()),
        ];
        for i in 1..(ENTRY_LIMIT - 5) {
            entries.push((format!("pad/f{i:05}.bin"), Vec::new()));
        }
        entries.push(("pad/f00000.xix".to_string(), Vec::new()));
        let bytes = common::replace_all(&stored_zip(&entries), b"pad/f00000.xix", b"pad/f00000.bin");
        let r = validate_bytes(&bytes);
        assert_eq!(r.verdict, Verdict::Fail, "undeclared .dat + unrelated dup at 20,001: {r:?}");
        assert!(
            r.findings.iter().any(|f| f.rule == "CT-UNDECLARED" && f.part.as_deref() == Some("word/extra.dat")),
            "expected CT-UNDECLARED: {:?}",
            r.findings
        );
    }

    // Form 2C (Clause 7 scope): 20,000 distinct names + unrelated duplicate at 20,001 keeps
    // CT-MAIN-TYPE, REF-HEADER, NUM-DANGLING (local abstractNumId), and COMMENTEX-LINK (local paraIdParent).
    {
        let ct = format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
                r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
                r#"<Default Extension="xml" ContentType="application/xml"/>"#,
                r#"<Default Extension="bin" ContentType="application/octet-stream"/>"#,
                r#"<Override PartName="/word/numbering.xml" ContentType="{}"/>"#,
                r#"<Override PartName="/word/commentsExtended.xml" ContentType="{}"/>"#,
                r#"</Types>"#,
            ),
            common::CT_NUMBERING,
            common::CT_COMMENTS_EXT,
        )
        .into_bytes();
        let doc = common::document_xml(r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rH"/></w:sectPr>"#);
        let doc_rels = common::rels_xml(&format!(
            concat!(
                r#"<Relationship Id="rN" Type="{r}/numbering" Target="numbering.xml"/>"#,
                r#"<Relationship Id="rCE" Type="http://schemas.microsoft.com/office/2011/relationships/commentsExtended" Target="commentsExtended.xml"/>"#,
            ),
            r = R_NS,
        ));
        let numbering =
            format!(r#"<?xml version="1.0"?><w:numbering {NS}><w:num w:numId="1"><w:abstractNumId w:val="99"/></w:num></w:numbering>"#).into_bytes();
        let comments_ext = concat!(
            r#"<?xml version="1.0"?>"#,
            r#"<w15:commentsEx xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml">"#,
            r#"<w15:commentEx w15:paraId="11111111" w15:paraIdParent="22222222"/>"#,
            r#"</w15:commentsEx>"#,
        )
        .as_bytes()
        .to_vec();
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), doc),
            ("word/_rels/document.xml.rels".to_string(), doc_rels),
            ("word/numbering.xml".to_string(), numbering),
            ("word/commentsExtended.xml".to_string(), comments_ext),
            ("pad/f00000.bin".to_string(), Vec::new()),
        ];
        for i in 1..(ENTRY_LIMIT - 6) {
            entries.push((format!("pad/f{i:05}.bin"), Vec::new()));
        }
        entries.push(("pad/f00000.xix".to_string(), Vec::new()));
        let bytes = common::replace_all(&stored_zip(&entries), b"pad/f00000.xix", b"pad/f00000.bin");
        let r = validate_bytes(&bytes);
        for expected in ["CT-MAIN-TYPE", "REF-HEADER", "NUM-DANGLING", "COMMENTEX-LINK"] {
            assert!(r.findings.iter().any(|f| f.rule == expected), "unrelated dup at 20,001 must keep {expected}: {:?}", r.findings);
        }
    }
}

/// Finding 3: XML grading must not promote provably unselectable or potentially tolerated parts.
#[test]
fn finding3_xml_grading_does_not_promote_unselectable_or_tolerated_parts() {
    let bad_xml = format!(r#"<?xml version="1.0"?><w:document {NS}><w:body></w:document>"#).into_bytes();
    let entity_doctype = br#"<?xml version="1.0"?><!DOCTYPE root [<!ENTITY greeting "hello">]><root/>"#.to_vec();

    // Form 3A: complete-name/no-root archive (20,000 keys, NO `_rels/.rels`, unrelated dup at
    // 20,001) with an unused malformed part — both plain XML and main-typed stay Warning/Observed.
    for main_typed in [false, true] {
        let overrides: &[(&str, &str)] = if main_typed { &[("/word/unused.xml", common::CT_MAIN)] } else { &[] };
        let ct = common::content_types_xml(&[("bin", "application/octet-stream")], overrides);
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct),
            ("word/unused.xml".to_string(), bad_xml.clone()),
            ("pad/f00000.bin".to_string(), Vec::new()),
        ];
        for i in 1..(ENTRY_LIMIT - 2) {
            entries.push((format!("pad/f{i:05}.bin"), Vec::new()));
        }
        entries.push(("pad/f00000.xix".to_string(), Vec::new()));
        let bytes = common::replace_all(&stored_zip(&entries), b"pad/f00000.xix", b"pad/f00000.bin");
        let r = validate_bytes(&bytes);
        let f = r
            .findings
            .iter()
            .find(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/unused.xml"))
            .expect("expected XML-MALFORMED on word/unused.xml");
        assert_eq!(
            (f.severity, f.evidence),
            (Severity::Warning, Evidence::Observed),
            "no-root unused malformed part (main_typed={main_typed}) must stay Warning/Observed: {f:?}"
        );
    }

    // Form 3B: passive `misc/passive.rels` with internal-entity DOCTYPE in a package with no
    // manifest, no root, and no recognized `.rels` source among 20,000 names + unrelated dup at 20,001.
    {
        let passive_rels = br#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ENTITY greeting "hello">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#.to_vec();
        let mut entries = vec![("misc/passive.rels".to_string(), passive_rels), ("pad/f00000.bin".to_string(), Vec::new())];
        for i in 1..(ENTRY_LIMIT - 1) {
            entries.push((format!("pad/f{i:05}.bin"), Vec::new()));
        }
        entries.push(("pad/f00000.xix".to_string(), Vec::new()));
        let bytes = common::replace_all(&stored_zip(&entries), b"pad/f00000.xix", b"pad/f00000.bin");
        let r = validate_bytes(&bytes);
        let f = r
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("misc/passive.rels"))
            .expect("expected XML-DOCTYPE on misc/passive.rels");
        assert_eq!(
            (f.severity, f.evidence),
            (Severity::Warning, Evidence::ByConstruction),
            "passive noncanonical .rels must keep Warning/ByConstruction: {f:?}"
        );
    }

    // Form 3C: ordinary document with complete `_rels/.rels` and complete `word/_rels/document.xml.rels`,
    // two unused malformed XML parts, and one trailing binary (20,001 total entries).
    {
        let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[]);
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
            ("word/unused1.xml".to_string(), bad_xml.clone()),
            ("word/unused2.xml".to_string(), bad_xml.clone()),
        ];
        push_bin_fillers(&mut entries, ENTRY_LIMIT - 6);
        entries.push(("pad/trailing.bin".to_string(), Vec::new()));
        let r = validate_bytes(&stored_zip(&entries));
        assert_eq!(r.verdict, Verdict::Incomplete, "ordinary doc + 2 unused malformed parts + 1 trailing bin: {r:?}");
        let malformed: Vec<_> = r.findings.iter().filter(|f| f.rule == "XML-MALFORMED").collect();
        assert_eq!(malformed.len(), 2, "{malformed:?}");
        for f in malformed {
            assert_eq!((f.severity, f.evidence), (Severity::Warning, Evidence::Observed), "{f:?}");
        }

        // Same closed-frontier shape with two unused DOCTYPE parts stays Incomplete + 2 Warnings.
        entries[4].1 = entity_doctype.clone();
        entries[5].1 = entity_doctype.clone();
        let r_dt = validate_bytes(&stored_zip(&entries));
        assert_eq!(r_dt.verdict, Verdict::Incomplete, "ordinary doc + 2 unused DOCTYPE parts + 1 trailing bin: {r_dt:?}");
        let doctypes: Vec<_> = r_dt.findings.iter().filter(|f| f.rule == "XML-DOCTYPE").collect();
        assert_eq!(doctypes.len(), 2, "{doctypes:?}");
        for f in doctypes {
            assert_eq!((f.severity, f.evidence), (Severity::Warning, Evidence::ByConstruction), "{f:?}");
        }
    }

    // Form 3D: footnotes owner identified only by relationship, with InternalEntity or
    // InternalAttlist DOCTYPE in its own `.rels`. Must remain Warning/ByConstruction both when the
    // `footnotes` relationship is at 20,000 and when it is pushed to 20,001.
    for (label, doctype) in [
        ("entity", r#"<!DOCTYPE Relationships [<!ENTITY greeting "hello">]>"#),
        ("attlist", r#"<!DOCTYPE Relationships [<!ATTLIST Relationship probe CDATA #IMPLIED>]>"#),
    ] {
        let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[]);
        let fn_part = format!(r#"<?xml version="1.0"?><w:footnotes {NS}/>"#).into_bytes();
        let fn_rels =
            format!(r#"<?xml version="1.0"?>{doctype}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#)
                .into_bytes();
        let doc_rels = common::rels_xml(&format!(r#"<Relationship Id="rFn" Type="{R_NS}/footnotes" Target="fn.xml"/>"#));

        for total in [ENTRY_LIMIT, ENTRY_LIMIT + 1] {
            let mut entries = vec![
                ("[Content_Types].xml".to_string(), ct.clone()),
                ("_rels/.rels".to_string(), common::package_rels_xml()),
                ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
                ("word/fn.xml".to_string(), fn_part.clone()),
                ("word/_rels/fn.xml.rels".to_string(), fn_rels.clone()),
            ];
            push_bin_fillers(&mut entries, total - 6);
            entries.push(("word/_rels/document.xml.rels".to_string(), doc_rels.clone()));
            let r = validate_bytes(&stored_zip(&entries));
            if total > ENTRY_LIMIT {
                assert_eq!(r.verdict, Verdict::Incomplete, "footnotes rels ({label}, total={total}): {r:?}");
                let f = r
                    .findings
                    .iter()
                    .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/_rels/fn.xml.rels"))
                    .expect("expected XML-DOCTYPE on word/_rels/fn.xml.rels");
                assert_eq!(
                    (f.severity, f.evidence),
                    (Severity::Warning, Evidence::ByConstruction),
                    "unestablished footnotes .rels ({label}, total={total}) downgrades through XML_DOCTYPE_UNMEASURED: {f:?}"
                );
            } else {
                let f = r
                    .findings
                    .iter()
                    .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/_rels/fn.xml.rels"))
                    .expect("expected XML-DOCTYPE on word/_rels/fn.xml.rels");
                assert_eq!(
                    (f.severity, f.evidence),
                    (Severity::Warning, Evidence::ByConstruction),
                    "tolerated footnotes .rels ({label}, total={total}) must stay Warning/ByConstruction: {f:?}"
                );
            }
        }
    }
}

/// Finding 4: per-part incompleteness (`rp.incomplete`) inside a single readable relationships
/// part (declaration 20,000 vs 20,001) must retain adverse XML grades.
#[test]
fn finding4_per_part_incomplete_rels_grades_observed_edges() {
    let make_rels = |filler_decls: usize, decisive: &str| {
        let mut s = String::with_capacity(filler_decls * 110 + 256);
        for i in 0..filler_decls {
            s.push_str(&format!(r#"<Relationship Id="rP{i}" Type="{R_NS}/hyperlink" Target="https://example.invalid/{i}" TargetMode="External"/>"#));
        }
        s.push_str(decisive);
        common::rels_xml(&s)
    };

    // Form 4A: 5-entry archive, malformed header with decisive `header` rel at decl 20,000 vs 20,001.
    let bad_hdr = format!(r#"<?xml version="1.0"?><w:hdr {NS}><w:p></w:hdr>"#).into_bytes();
    let header_ct = common::content_types_xml(&[], &[("/word/header1.xml", common::CT_HEADER)]);
    let header_rel = format!(r#"<Relationship Id="rH" Type="{R_NS}/header" Target="header1.xml"/>"#);
    for decl_pos in [ENTRY_LIMIT - 1, ENTRY_LIMIT, ENTRY_LIMIT + 1] {
        let entries = vec![
            ("[Content_Types].xml".to_string(), header_ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/header1.xml".to_string(), bad_hdr.clone()),
            ("word/_rels/document.xml.rels".to_string(), make_rels(decl_pos - 1, &header_rel)),
        ];
        let r = validate_bytes(&stored_zip(&entries));
        assert_eq!(r.verdict, if decl_pos > ENTRY_LIMIT { Verdict::Incomplete } else { Verdict::Fail });
        let f = r
            .findings
            .iter()
            .find(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/header1.xml"))
            .expect("expected XML-MALFORMED on word/header1.xml");
        assert_eq!(
            (f.severity, f.evidence),
            if decl_pos > ENTRY_LIMIT { (Severity::Warning, Evidence::Observed) } else { (Severity::Error, Evidence::Inferred) }
        );
    }

    // Form 4B: 5-entry archive, customXml DOCTYPE with decisive `customXml` rel at decl 20,000 vs 20,001.
    let item = br#"<?xml version="1.0"?><!DOCTYPE root [<!ENTITY greeting "hello">]><root/>"#.to_vec();
    let base_ct = common::content_types_xml(&[], &[]);
    let cx_rel = format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#);
    for decl_pos in [ENTRY_LIMIT - 1, ENTRY_LIMIT, ENTRY_LIMIT + 1] {
        let entries = vec![
            ("[Content_Types].xml".to_string(), base_ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("customXml/item1.xml".to_string(), item.clone()),
            ("word/_rels/document.xml.rels".to_string(), make_rels(decl_pos - 1, &cx_rel)),
        ];
        let r = validate_bytes(&stored_zip(&entries));
        assert_eq!(r.verdict, if decl_pos > ENTRY_LIMIT { Verdict::Incomplete } else { Verdict::Fail });
        if decl_pos > ENTRY_LIMIT {
            let f = r
                .findings
                .iter()
                .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml"))
                .expect("expected XML-DOCTYPE on customXml/item1.xml");
            assert_eq!(
                (f.severity, f.evidence),
                (Severity::Warning, Evidence::ByConstruction),
                "decl_pos={decl_pos}: unestablished customXml target downgrades through XML_DOCTYPE_UNMEASURED: {f:?}"
            );
        } else {
            let f = r
                .findings
                .iter()
                .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml"))
                .expect("expected XML-DOCTYPE on customXml/item1.xml");
            assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::ByConstruction), "decl_pos={decl_pos}: {f:?}");
        }
    }
}

/// Finding 5: known duplicate XML-role `.rels` bodies (second copy at 19,999, 20,000, or 20,001)
/// must withhold `CT-MISMATCH` in both body orders.
#[test]
fn finding5_known_duplicate_xml_role_rels_withholds_ct_mismatch_in_both_orders() {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/customXml/item1.xml", "text/xml")]);
    let owner_xml = format!(r#"<?xml version="1.0"?><w:hdr {NS}><w:p><w:contentPart r:id="rId1"/></w:p></w:hdr>"#).into_bytes();
    let owner_rels = common::rels_xml(&format!(r#"<Relationship Id="rId1" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#));
    let empty_extra = common::rels_xml("");
    let role_extra = common::rels_xml(&format!(r#"<Relationship Id="rH" Type="{R_NS}/header" Target="owner.bin"/>"#));

    for second_pos_1based in [19_999usize, 20_000, 20_001] {
        for first_empty in [true, false] {
            let (first, second) = if first_empty { (&empty_extra, &role_extra) } else { (&role_extra, &empty_extra) };
            let mut entries = vec![
                ("[Content_Types].xml".to_string(), ct.clone()),
                ("_rels/.rels".to_string(), common::package_rels_xml()),
                ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
                ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
                ("word/owner.bin".to_string(), owner_xml.clone()),
                ("word/_rels/owner.bin.rels".to_string(), owner_rels.clone()),
                ("customXml/item1.xml".to_string(), b"<root/>".to_vec()),
                ("word/_rels/extra.xml.rels".to_string(), first.clone()),
            ];
            let before_second = second_pos_1based - 1 - entries.len();
            for i in 0..before_second {
                entries.push((format!("pad/f{i:05}.bin"), Vec::new()));
            }
            entries.push(("word/_rels/extra.xml.xels".to_string(), second.clone()));
            let mut next_i = before_second;
            while entries.len() < ENTRY_LIMIT + 1 {
                entries.push((format!("pad/f{next_i:05}.bin"), Vec::new()));
                next_i += 1;
            }
            let bytes = common::replace_all(&stored_zip(&entries), b"word/_rels/extra.xml.xels", b"word/_rels/extra.xml.rels");
            let r = validate_bytes(&bytes);
            assert!(
                !r.findings.iter().any(|f| f.rule == "CT-MISMATCH"),
                "duplicate XML-role rels at pos={second_pos_1based} (first_empty={first_empty}) must withhold CT-MISMATCH: {:?}",
                r.findings
            );
            if second_pos_1based <= ENTRY_LIMIT {
                assert!(r.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"));
            } else {
                assert_eq!(r.verdict, Verdict::Incomplete, "pos={second_pos_1based}, first_empty={first_empty}: {r:?}");
                assert!(r.findings.is_empty(), "{:?}", r.findings);
            }
        }
    }
}

/// Finding 6: below the entry limit with a fully enumerated directory, duplicate `word/CASE.xml`
/// must not suppress base's `REL-REF-MISSING` on distinct `word/case.xml`.
#[test]
fn finding6_below_limit_case_pair_preserves_base_rel_ref_missing() {
    let ct = common::content_types_xml(&[], &[]);
    let case_upper = format!(r#"<?xml version="1.0"?><w:hdr {NS}><w:p/></w:hdr>"#).into_bytes();
    let case_lower =
        format!(r#"<?xml version="1.0"?><w:hdr {NS}><w:p><w:hyperlink r:id="rMissing"><w:r><w:t>x</w:t></w:r></w:hyperlink></w:p></w:hdr>"#)
            .into_bytes();
    let entries = vec![
        ("[Content_Types].xml".to_string(), ct),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
        ("word/CASE.xml".to_string(), case_upper.clone()),
        ("word/CASE.xmx".to_string(), case_upper),
        ("word/case.xml".to_string(), case_lower),
        ("word/_rels/case.xml.rels".to_string(), common::rels_xml("")),
    ];
    let bytes = common::replace_all(&stored_zip(&entries), b"word/CASE.xmx", b"word/CASE.xml");
    let r = validate_bytes(&bytes);
    assert_eq!(r.verdict, Verdict::Fail, "{r:?}");
    assert!(
        r.findings.iter().any(|f| f.rule == "REL-REF-MISSING" && f.part.as_deref() == Some("word/case.xml")),
        "8-record CASE/case package must keep base REL-REF-MISSING on word/case.xml: {:?}",
        r.findings
    );
}

/// Item 7: evidence stamps for retained XML grades and compat scope + wording.
#[test]
fn item7_evidence_stamps_and_compat_scope_and_wording() {
    // Evidence stamps on malformed main: ByConstruction when `_rels/.rels` is observed in prefix,
    // Warning when `_rels/.rels` sits past entry 20,000.
    {
        let r_in_prefix = validate_bytes(&hazard3_malformed_main_fixture(ENTRY_LIMIT, false));
        let f = r_in_prefix.findings.iter().find(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/document.xml")).unwrap();
        assert_eq!((f.severity, f.evidence), (Severity::Corrupt, Evidence::ByConstruction), "{f:?}");

        let r_past = validate_bytes(&hazard3_malformed_main_fixture(ENTRY_LIMIT, true));
        let f = r_past.findings.iter().find(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/document.xml")).unwrap();
        assert_eq!((f.severity, f.evidence), (Severity::Warning, Evidence::Observed), "{f:?}");
    }

    // Evidence stamps on DOCTYPE main under the DOCTYPE_CELLS matrix: Error/ByConstruction when
    // `_rels/.rels` is observed in prefix (proven `observed_main`), Warning/ByConstruction when
    // `_rels/.rels` sits past entry 20,000.
    {
        let r_in_prefix = validate_bytes(&hazard4_doctype_main_fixture(ENTRY_LIMIT));
        let f = r_in_prefix.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/document.xml")).unwrap();
        assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::ByConstruction), "{f:?}");

        let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[]);
        let doc = format!(
            r#"<?xml version="1.0"?><!DOCTYPE w:document [<!ENTITY greeting "hello">]><w:document {NS}><w:body><w:p/></w:body></w:document>"#
        )
        .into_bytes();
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct),
            ("word/document.xml".to_string(), doc),
            ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
        ];
        push_bin_fillers(&mut entries, ENTRY_LIMIT - 2);
        entries.push(("_rels/.rels".to_string(), common::package_rels_xml()));
        let r_past = validate_bytes(&stored_zip(&entries));
        assert_eq!(r_past.verdict, Verdict::Incomplete, "{r_past:?}");
        let f = r_past.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/document.xml")).unwrap();
        assert_eq!(
            (f.severity, f.evidence),
            (Severity::Warning, Evidence::ByConstruction),
            "main DOCTYPE with _rels/.rels past cap downgrades through XML_DOCTYPE_UNMEASURED: {f:?}"
        );
    }

    // Compat scope and wording with 16,381 paired bookmarks (in a header story so bookmark
    // counting remains active even when archive truncation leaves `pkg.main` Unknown):
    let mut bm = String::with_capacity(16_381 * 64);
    bm.push_str(&format!(r#"<?xml version="1.0"?><w:hdr {NS}><w:p>"#));
    for i in 0..16_381 {
        bm.push_str(&format!(r#"<w:bookmarkStart w:id="{i}" w:name="b{i}"/><w:bookmarkEnd w:id="{i}"/>"#));
    }
    bm.push_str("</w:p></w:hdr>");
    let bm_hdr = bm.into_bytes();
    let settings_on = format!(r#"<?xml version="1.0"?><w:settings {NS}><w:uiCompat97to2003/></w:settings>"#).into_bytes();
    let settings_off = format!(r#"<?xml version="1.0"?><w:settings {NS}/>"#).into_bytes();
    let doc_rels_with_settings = common::rels_xml(&format!(r#"<Relationship Id="rS" Type="{R_NS}/settings" Target="settings.xml"/>"#));
    let ct_with_settings = common::content_types_xml(
        &[("bin", "application/octet-stream")],
        &[("/word/settings.xml", common::CT_SETTINGS), ("/word/header1.xml", common::CT_HEADER)],
    );
    let ct_no_settings = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/word/header1.xml", common::CT_HEADER)]);

    // Positive control for the unlinked cases below: with a header relationship the
    // header part is reachable and carries a story role, so the same 20,001-entry
    // package with readable settings at 20,000 fires BOOKMARK-COUNT with On only
    // (16,381 paired bookmarks exceed the On limit) — the distinction a regression
    // treating readable On as Off at the entry cap would erase.
    let doc_rels_with_settings_and_header = common::rels_xml(&format!(
        r#"<Relationship Id="rS" Type="{R_NS}/settings" Target="settings.xml"/><Relationship Id="rH" Type="{R_NS}/header" Target="header1.xml"/>"#
    ));
    for (label, settings, fires) in [("on", settings_on.clone(), true), ("off", settings_off.clone(), false)] {
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct_with_settings.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), doc_rels_with_settings_and_header.clone()),
            ("word/header1.xml".to_string(), bm_hdr.clone()),
        ];
        push_bin_fillers(&mut entries, ENTRY_LIMIT - 6);
        entries.push(("word/settings.xml".to_string(), settings));
        entries.push(("pad/trailing.bin".to_string(), Vec::new()));
        let r = validate_bytes(&stored_zip(&entries));
        assert_eq!(
            r.findings.iter().any(|f| f.rule == "BOOKMARK-COUNT"),
            fires,
            "reachable header with {label} settings at 20,000: {:?}",
            r.findings
        );
        assert!(!r.coverage_notes.iter().any(|n| n.contains("compatibility limits")), "{label}: {:?}", r.coverage_notes);
    }

    // 20,001 entries with readable Off settings at 20,000: NO BOOKMARK-COUNT and NO compat note.
    {
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct_with_settings.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), doc_rels_with_settings.clone()),
            ("word/header1.xml".to_string(), bm_hdr.clone()),
        ];
        push_bin_fillers(&mut entries, ENTRY_LIMIT - 6);
        entries.push(("word/settings.xml".to_string(), settings_off));
        entries.push(("pad/trailing.bin".to_string(), Vec::new()));
        let r = validate_bytes(&stored_zip(&entries));
        assert_eq!(r.verdict, Verdict::Incomplete, "{r:?}");
        assert!(!r.findings.iter().any(|f| f.rule == "BOOKMARK-COUNT"), "{:?}", r.findings);
        assert!(
            !r.coverage_notes.iter().any(|n| n.contains("compatibility limits")),
            "readable Off settings must not emit unknown compat note: {:?}",
            r.coverage_notes
        );
    }

    // 20,001 entries with no settings part at all: NO BOOKMARK-COUNT and NO compat note.
    {
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct_no_settings),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
            ("word/header1.xml".to_string(), bm_hdr.clone()),
        ];
        push_bin_fillers(&mut entries, ENTRY_LIMIT - 4);
        let r = validate_bytes(&stored_zip(&entries));
        assert_eq!(r.verdict, Verdict::Incomplete, "{r:?}");
        assert!(!r.findings.iter().any(|f| f.rule == "BOOKMARK-COUNT"), "{:?}", r.findings);
        assert!(
            !r.coverage_notes.iter().any(|n| n.contains("compatibility limits")),
            "package with no settings part must not emit unknown compat note: {:?}",
            r.coverage_notes
        );
    }

    // 20,001 entries with readable On settings at 20,000: no compat note; BOOKMARK-COUNT
    // still does not fire because the header part is not reachable from the package root
    // (no relationship targets it), so it carries no story role under the merged
    // reachability-gated story_roles.
    {
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct_with_settings.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), doc_rels_with_settings.clone()),
            ("word/header1.xml".to_string(), bm_hdr.clone()),
        ];
        push_bin_fillers(&mut entries, ENTRY_LIMIT - 6);
        entries.push(("word/settings.xml".to_string(), settings_on.clone()));
        entries.push(("pad/trailing.bin".to_string(), Vec::new()));
        let r = validate_bytes(&stored_zip(&entries));
        assert!(!r.findings.iter().any(|f| f.rule == "BOOKMARK-COUNT"), "unreachable header must not be bookmark-counted: {:?}", r.findings);
        assert!(!r.coverage_notes.iter().any(|n| n.contains("compatibility limits")), "{:?}", r.coverage_notes);
    }

    // 20,001 entries with hidden On settings at 20,001: NO BOOKMARK-COUNT, accurate discovery note.
    {
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct_with_settings),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), doc_rels_with_settings),
            ("word/header1.xml".to_string(), bm_hdr),
        ];
        push_bin_fillers(&mut entries, ENTRY_LIMIT - 5);
        entries.push(("word/settings.xml".to_string(), settings_on));
        let r = validate_bytes(&stored_zip(&entries));
        assert_eq!(r.verdict, Verdict::Incomplete, "{r:?}");
        assert!(!r.findings.iter().any(|f| f.rule == "BOOKMARK-COUNT"), "{:?}", r.findings);
        assert!(
            r.coverage_notes.iter().any(|n| n.contains("settings part discovery was incomplete")),
            "expected discovery-incomplete compat wording: {:?}",
            r.coverage_notes
        );
        assert!(
            !r.coverage_notes.iter().any(|n| n.contains("a settings part could not be read")),
            "must not claim settings could not be read when discovery was incomplete: {:?}",
            r.coverage_notes
        );
    }
}

const GUARD_BOUNDARY_TOTALS: [usize; 3] = [ENTRY_LIMIT - 1, ENTRY_LIMIT, ENTRY_LIMIT + 1];

#[test]
fn ct_mismatch_guard_at_entry_boundary() {
    for total in GUARD_BOUNDARY_TOTALS {
        let truncated = total > ENTRY_LIMIT;

        // CT-MISMATCH (base entries = 8)
        let r1 = validate_bytes(&hazard1_ct_mismatch_fixture(total - 8));
        assert_eq!(r1.verdict, if truncated { Verdict::Incomplete } else { Verdict::Pass }, "H1 total={total}: {r1:?}");
        assert!(!r1.findings.iter().any(|f| f.rule == "CT-MISMATCH"), "H1 total={total}: {:?}", r1.findings);
    }
}

#[test]
fn rel_ref_missing_guard_at_entry_boundary() {
    for total in GUARD_BOUNDARY_TOTALS {
        let truncated = total > ENTRY_LIMIT;

        // REL-REF-MISSING (base raw records = 5, exact duplicate at final position)
        for first_empty in [true, false] {
            let r2 = validate_bytes(&hazard2_duplicate_rels_fixture(total - 5, first_empty));
            if truncated {
                assert_eq!(r2.verdict, Verdict::Incomplete, "H2 total={total}, first_empty={first_empty}: {r2:?}");
                assert!(r2.findings.is_empty(), "H2 total={total}: {:?}", r2.findings);
            } else {
                assert_eq!(r2.verdict, Verdict::Fail, "H2 total={total}, first_empty={first_empty}: {r2:?}");
                assert!(r2.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"));
                assert!(!r2.findings.iter().any(|f| f.rule == "REL-REF-MISSING"));
            }
        }
    }
}

#[test]
fn xml_malformed_guard_at_entry_boundary() {
    for total in GUARD_BOUNDARY_TOTALS {
        let truncated = total > ENTRY_LIMIT;

        // XML-MALFORMED main (base entries = 4) and reachable header (base entries = 5)
        let r3a = validate_bytes(&hazard3_malformed_main_fixture(total - 4, true));
        assert_eq!(r3a.verdict, if truncated { Verdict::Incomplete } else { Verdict::Fail }, "H3a total={total}: {r3a:?}");
        let f3a = r3a.findings.iter().find(|f| f.rule == "XML-MALFORMED").unwrap();
        assert_eq!(f3a.severity, if truncated { Severity::Warning } else { Severity::Corrupt }, "H3a total={total}: {f3a:?}");
        assert_eq!(f3a.evidence, if truncated { Evidence::Observed } else { Evidence::ByConstruction }, "H3a total={total}: {f3a:?}");

        let r3b = validate_bytes(&hazard3_malformed_reachable_fixture(total - 5));
        assert_eq!(r3b.verdict, if truncated { Verdict::Incomplete } else { Verdict::Fail }, "H3b total={total}: {r3b:?}");
        let f3b = r3b.findings.iter().find(|f| f.rule == "XML-MALFORMED").unwrap();
        assert_eq!(
            (f3b.severity, f3b.evidence),
            if truncated { (Severity::Warning, Evidence::Observed) } else { (Severity::Error, Evidence::Inferred) },
            "H3b total={total}: {f3b:?}"
        );
    }
}

#[test]
fn xml_doctype_guard_at_entry_boundary() {
    for total in GUARD_BOUNDARY_TOTALS {
        let truncated = total > ENTRY_LIMIT;

        // XML-DOCTYPE main (base entries = 4) and customXml (base entries = 5)
        let r4a = validate_bytes(&hazard4_doctype_main_fixture(total - 4));
        assert_eq!(r4a.verdict, Verdict::Fail, "H4a total={total}: {r4a:?}");
        let f4a = r4a.findings.iter().find(|f| f.rule == "XML-DOCTYPE").unwrap();
        assert_eq!((f4a.severity, f4a.evidence), (Severity::Error, Evidence::ByConstruction), "H4a total={total}: {f4a:?}");

        let r4b = validate_bytes(&hazard4_doctype_custom_xml_fixture(total - 5));
        assert_eq!(r4b.verdict, if truncated { Verdict::Incomplete } else { Verdict::Fail }, "H4b total={total}: {r4b:?}");
        if truncated {
            let f4b = r4b.findings.iter().find(|f| f.rule == "XML-DOCTYPE").unwrap();
            assert_eq!(
                (f4b.severity, f4b.evidence),
                (Severity::Warning, Evidence::ByConstruction),
                "H4b total={total}: unestablished customXml role downgrades through XML_DOCTYPE_UNMEASURED: {f4b:?}"
            );
        } else {
            let f4b = r4b.findings.iter().find(|f| f.rule == "XML-DOCTYPE").unwrap();
            assert_eq!((f4b.severity, f4b.evidence), (Severity::Error, Evidence::ByConstruction), "H4b total={total}: {f4b:?}");
        }
    }
}

#[test]
fn compat_settings_guard_at_entry_boundary() {
    for total in GUARD_BOUNDARY_TOTALS {
        let truncated = total > ENTRY_LIMIT;

        // Compat (base entries = 5, settings at final position)
        let r5 = validate_bytes(&hazard5_compat_settings_past_limit_fixture(total - 5));
        assert_eq!(r5.verdict, if truncated { Verdict::Incomplete } else { Verdict::Pass }, "H5 total={total}: {r5:?}");
        assert_eq!(
            r5.coverage_notes.iter().any(|n| n.contains("settings part discovery was incomplete")),
            truncated,
            "H5 total={total}: {:?}",
            r5.coverage_notes
        );
    }
}

#[test]
fn no_selecting_relationship_keeps_xml_warnings() {
    for total in [6, ENTRY_LIMIT - 1, ENTRY_LIMIT, ENTRY_LIMIT + 1] {
        for reverse in [false, true] {
            let mut parts = [
                ("word/document.xml".into(), b"<document>".to_vec()),
                ("word/unused.xml".into(), b"<unused>".to_vec()),
                ("word/other.xml".into(), br#"<!DOCTYPE root [<!ENTITY greeting "hello">]><root/>"#.to_vec()),
            ];
            if reverse {
                parts.reverse();
            }
            let mut entries = vec![(
                "[Content_Types].xml".into(),
                common::content_types_xml(&[("bin", "application/octet-stream")], &[("/word/document.xml", common::CT_MAIN)]),
            )];
            entries.extend(parts);
            entries.extend([("pad/first.bin".into(), Vec::new()), ("Xpad/first.bin".into(), Vec::new())]);
            push_bin_fillers(&mut entries, total - 6);
            let bytes = common::replace_all(&stored_zip(&entries), b"Xpad/first.bin", b"/pad/first.bin");
            let report = validate_bytes(&bytes);
            let grades: Vec<_> = report.findings.iter().filter(|f| f.rule == "XML-MALFORMED" || f.rule == "XML-DOCTYPE").collect();
            assert_eq!(grades.len(), 3, "{report:?}");
            assert!(grades.iter().all(|f| f.severity == Severity::Warning), "{grades:?}");
        }
    }
}

#[test]
fn partial_root_never_upgrades_a_visible_main_candidate() {
    for position in [ENTRY_LIMIT - 1, ENTRY_LIMIT, ENTRY_LIMIT + 1] {
        for (first, second) in [("document.xml", "other.xml"), ("other.xml", "document.xml")] {
            let mut declarations = format!(r#"<Relationship Id="first" Type="{R_NS}/officeDocument" Target="word/{first}"/>"#);
            for i in 1..position - 1 {
                declarations.push_str(&format!(
                    r#"<Relationship Id="p{i}" Type="{R_NS}/hyperlink" Target="https://example.invalid" TargetMode="External"/>"#
                ));
            }
            declarations.push_str(&format!(r#"<Relationship Id="second" Type="{R_NS}/officeDocument" Target="word/{second}"/>"#));
            for (body, rule, grade) in [
                (b"<document>".as_slice(), "XML-MALFORMED", (Severity::Error, Evidence::Inferred)),
                (
                    br#"<!DOCTYPE document [<!ENTITY greeting "hello">]><document/>"#.as_slice(),
                    "XML-DOCTYPE",
                    (Severity::Warning, Evidence::ByConstruction),
                ),
            ] {
                let entries = vec![
                    ("[Content_Types].xml".into(), common::content_types_xml(&[], &[("/word/other.xml", common::CT_MAIN)])),
                    ("_rels/.rels".into(), common::rels_xml(&declarations)),
                    (format!("word/{first}"), body.to_vec()),
                    (format!("word/{second}"), common::document_xml("<w:p/>")),
                ];
                let report = validate_bytes(&stored_zip(&entries));
                let part = format!("word/{first}");
                if rule == "XML-DOCTYPE" && position > ENTRY_LIMIT {
                    let finding = report.findings.iter().find(|f| f.rule == rule && f.part.as_deref() == Some(part.as_str())).unwrap();
                    assert_eq!(
                        (finding.severity, finding.evidence),
                        (Severity::Warning, Evidence::ByConstruction),
                        "{position}: partial root must downgrade XML-DOCTYPE through XML_DOCTYPE_UNMEASURED rather than upgrade: {finding:?}"
                    );
                } else {
                    let finding = report.findings.iter().find(|f| f.rule == rule && f.part.as_deref() == Some(part.as_str())).unwrap();
                    assert_eq!((finding.severity, finding.evidence), grade, "{position}: {finding:?}");
                }
            }
        }
    }
}

#[test]
fn an_unexamined_root_spelling_cannot_establish_unique_main_selection() {
    for total in [ENTRY_LIMIT - 1, ENTRY_LIMIT, ENTRY_LIMIT + 1] {
        for (first, second) in [("document.xml", "other.xml"), ("other.xml", "document.xml")] {
            let root = |target| common::rels_xml(&format!(r#"<Relationship Id="main" Type="{R_NS}/officeDocument" Target="word/{target}"/>"#));
            let mut entries = vec![
                ("[Content_Types].xml".into(), common::content_types_xml(&[("bin", "application/octet-stream")], &[])),
                ("_rels/.rels".into(), root(first)),
                (format!("word/{first}"), b"<document>".to_vec()),
                (format!("word/{second}"), common::document_xml("<w:p/>")),
            ];
            push_bin_fillers(&mut entries, total - 5);
            entries.push(("X_rels/.rels".into(), root(second)));
            let bytes = common::replace_all(&stored_zip(&entries), b"X_rels/.rels", b"/_rels/.rels");
            let report = validate_bytes(&bytes);
            let finding = report.findings.iter().find(|f| f.rule == "XML-MALFORMED").unwrap();
            assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::Inferred), "{total}: {finding:?}");
        }
    }
}

#[test]
fn custom_xml_doctype_grading_follows_the_matrix_target_set_at_the_entry_boundary() {
    for total in [ENTRY_LIMIT - 1, ENTRY_LIMIT, ENTRY_LIMIT + 1] {
        for (dtd, root) in [(r#"<!ENTITY greeting "hello">"#, "Relationships"), (r#"<!ATTLIST Relationships value CDATA "hello">"#, "Relationships")]
        {
            for on_graph in [true, false] {
                for reverse in [false, true] {
                    let owner_rels = common::rels_xml("").into_iter().skip_while(|b| *b != b'>').skip(1).collect::<Vec<_>>();
                    let mut doctype = format!("<!DOCTYPE {root} [{dtd}]>").into_bytes();
                    doctype.extend(owner_rels);
                    let selection = common::rels_xml(&format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="../customXml/item.xml"/>"#));
                    let rels_name = "word/_rels/document.xml.rels";
                    let mut entries = vec![
                        (
                            "[Content_Types].xml".into(),
                            common::content_types_xml(&[("bin", "application/octet-stream")], &[("/customXml/item.xml", "application/xml")]),
                        ),
                        ("_rels/.rels".into(), common::package_rels_xml()),
                        ("word/document.xml".into(), common::document_xml("<w:p/>")),
                        (
                            "customXml/item.xml".into(),
                            if dtd.starts_with("<!ENTITY") { format!("<!DOCTYPE root [{dtd}]><root/>").into_bytes() } else { b"<root/>".to_vec() },
                        ),
                        ("customXml/_rels/item.xml.rels".into(), doctype),
                        (rels_name.into(), if on_graph { selection.clone() } else { common::rels_xml("") }),
                    ];
                    if reverse {
                        entries.reverse();
                    }
                    let filler_count = total - entries.len() - usize::from(!on_graph);
                    push_bin_fillers(&mut entries, filler_count);
                    if !on_graph {
                        entries.push(("word/_rels/off-graph.xml.rels".into(), selection));
                    }
                    let report = validate_bytes(&stored_zip(&entries));
                    let findings: Vec<_> = report.findings.iter().filter(|f| f.rule == "XML-DOCTYPE").collect();
                    assert_eq!(findings.len(), if dtd.starts_with("<!ENTITY") { 2 } else { 1 }, "{total}: {report:?}");
                    // Matrix grading: CustomXmlItem/CustomXmlItemRels roles come from the rooted
                    // reachability walk's customXml targets, so only on-graph selections grade
                    // Error/ByConstruction while off-graph (disconnected) selections stay
                    // Warning/ByConstruction. Incomplete unique-owner discovery under entry
                    // truncation still downgrades the item's own `.rels` sidecar.
                    let truncated = total > ENTRY_LIMIT;
                    let item_grade =
                        if on_graph { (Severity::Error, Evidence::ByConstruction) } else { (Severity::Warning, Evidence::ByConstruction) };
                    let rels_grade = if truncated { (Severity::Warning, Evidence::ByConstruction) } else { item_grade };
                    // Require exactly one finding for each expected path before checking
                    // its grade: deriving the expectation from each returned path would
                    // let two item errors and a missing sidecar finding pass.
                    let expected: &[(&str, (Severity, Evidence))] = if dtd.starts_with("<!ENTITY") {
                        &[("customXml/item.xml", item_grade), ("customXml/_rels/item.xml.rels", rels_grade)]
                    } else {
                        &[("customXml/_rels/item.xml.rels", rels_grade)]
                    };
                    for (part, grade) in expected {
                        let matches: Vec<_> = findings.iter().filter(|f| f.part.as_deref() == Some(*part)).collect();
                        assert_eq!(matches.len(), 1, "{total}: exactly one XML-DOCTYPE finding required for {part}: {report:?}");
                        assert_eq!((matches[0].severity, matches[0].evidence), *grade, "{total}: {:?}", matches[0]);
                    }
                }
            }
        }
    }
}

#[test]
fn case_variant_duplicate_preserves_the_scanned_owners_ct_mismatch() {
    for total in [8, ENTRY_LIMIT - 1, ENTRY_LIMIT, ENTRY_LIMIT + 1] {
        for reverse in [false, true] {
            let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/customXml/item.xml", "text/xml")]);
            let rels = common::rels_xml(&format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="../customXml/item.xml"/>"#));
            let mut entries = vec![
                ("[Content_Types].xml".into(), ct),
                ("_rels/.rels".into(), common::package_rels_xml()),
                ("word/document.xml".into(), common::document_xml("<w:p/>")),
                ("word/_rels/case.xml.rels".into(), rels),
                ("customXml/item.xml".into(), b"<root/>".to_vec()),
                ("word/CASE.xml".into(), b"<root/>".to_vec()),
                ("word/CASE.xmx".into(), b"<other/>".to_vec()),
                ("word/case.xml".into(), b"<root/>".to_vec()),
            ];
            if reverse {
                entries[5].1 = b"<other/>".to_vec();
                entries[6].1 = b"<root/>".to_vec();
            }
            push_bin_fillers(&mut entries, total - 8);
            let check = |entries: &[(String, Vec<u8>)]| {
                let bytes = common::replace_all(&stored_zip(entries), b"word/CASE.xmx", b"word/CASE.xml");
                let report = validate_bytes(&bytes);
                assert!(report.findings.iter().any(|f| f.rule == "CT-MISMATCH"), "{total}: {report:?}");
            };
            check(&entries);
            if total > ENTRY_LIMIT {
                let duplicate = entries.remove(6);
                entries.push(duplicate);
                check(&entries);
            }
        }
    }
}

#[test]
fn settings_default_has_the_same_discovery_coverage_as_an_override() {
    let mut bookmarks = format!(r#"<w:hdr {NS}><w:p>"#);
    for i in 0..16_381 {
        bookmarks.push_str(&format!(r#"<w:bookmarkStart w:id="{i}" w:name="b{i}"/><w:bookmarkEnd w:id="{i}"/>"#));
    }
    bookmarks.push_str("</w:p></w:hdr>");
    for position in [ENTRY_LIMIT - 1, ENTRY_LIMIT, ENTRY_LIMIT + 1] {
        for enabled in [true, false] {
            let mut entries = vec![
                (
                    "[Content_Types].xml".into(),
                    common::content_types_xml(
                        &[("bin", "application/octet-stream"), ("settings", common::CT_SETTINGS)],
                        &[("/word/header.xml", common::CT_HEADER)],
                    ),
                ),
                ("_rels/.rels".into(), common::package_rels_xml()),
                ("word/document.xml".into(), common::document_xml("<w:p/>")),
                ("word/_rels/document.xml.rels".into(), common::rels_xml("")),
                ("word/header.xml".into(), bookmarks.as_bytes().to_vec()),
            ];
            push_bin_fillers(&mut entries, ENTRY_LIMIT - 5);
            let flag = if enabled { "<w:uiCompat97to2003/>" } else { "" };
            entries.insert(position - 1, ("word/compat.settings".into(), format!("<w:settings {NS}>{flag}</w:settings>").into_bytes()));
            let report = validate_bytes(&stored_zip(&entries));
            assert!(
                !report.findings.iter().any(|f| f.rule == "BOOKMARK-COUNT"),
                "unreachable header must not be bookmark-counted (enabled={enabled}, position={position}): {report:?}"
            );
            assert_eq!(
                report.coverage_notes.iter().any(|note| note.contains("settings part discovery was incomplete")),
                position > ENTRY_LIMIT,
                "{position}: {report:?}"
            );
        }
    }

    // Positive control: the same positions with settings and header relationships,
    // so both parts carry story roles (the settings part content type still comes
    // from the extension Default — the subject of this test). BOOKMARK-COUNT now
    // fires exactly when the settings part is discovered and On — a regression
    // treating readable On as Off at the entry cap would pass the unlinked loop above.
    for position in [ENTRY_LIMIT - 1, ENTRY_LIMIT, ENTRY_LIMIT + 1] {
        for enabled in [true, false] {
            let mut entries = vec![
                (
                    "[Content_Types].xml".into(),
                    common::content_types_xml(
                        &[("bin", "application/octet-stream"), ("settings", common::CT_SETTINGS)],
                        &[("/word/header.xml", common::CT_HEADER)],
                    ),
                ),
                ("_rels/.rels".into(), common::package_rels_xml()),
                ("word/document.xml".into(), common::document_xml("<w:p/>")),
                (
                    "word/_rels/document.xml.rels".into(),
                    common::rels_xml(&format!(
                        r#"<Relationship Id="rS" Type="{R_NS}/settings" Target="compat.settings"/><Relationship Id="rH" Type="{R_NS}/header" Target="header.xml"/>"#
                    )),
                ),
                ("word/header.xml".into(), bookmarks.as_bytes().to_vec()),
            ];
            push_bin_fillers(&mut entries, ENTRY_LIMIT - 5);
            let flag = if enabled { "<w:uiCompat97to2003/>" } else { "" };
            entries.insert(position - 1, ("word/compat.settings".into(), format!("<w:settings {NS}>{flag}</w:settings>").into_bytes()));
            let report = validate_bytes(&stored_zip(&entries));
            assert_eq!(
                report.findings.iter().any(|f| f.rule == "BOOKMARK-COUNT"),
                enabled && position <= ENTRY_LIMIT,
                "reachable header (enabled={enabled}, position={position}): {report:?}"
            );
            assert_eq!(
                report.coverage_notes.iter().any(|note| note.contains("settings part discovery was incomplete")),
                position > ENTRY_LIMIT,
                "{position}: {report:?}"
            );
        }
    }
}

#[test]
fn unrelated_padding_duplicate_keeps_owned_note_and_comment_checks() {
    for position in [ENTRY_LIMIT - 1, ENTRY_LIMIT, ENTRY_LIMIT + 1] {
        for reverse in [false, true] {
            let mut rels = format!(r#"<Relationship Id="notes" Type="{R_NS}/footnotes" Target="footnotes.xml"/>"#);
            rels.push_str(&format!(r#"<Relationship Id="comments" Type="{R_NS}/comments" Target="comments.xml"/>"#));
            let mut entries = vec![
                (
                    "[Content_Types].xml".into(),
                    common::content_types_xml(
                        &[("bin", "application/octet-stream")],
                        &[("/word/footnotes.xml", common::CT_FOOTNOTES), ("/word/comments.xml", common::CT_COMMENTS)],
                    ),
                ),
                ("_rels/.rels".into(), common::package_rels_xml()),
                (
                    "word/document.xml".into(),
                    common::document_xml(r#"<w:p><w:r><w:footnoteReference w:id="11"/><w:commentReference w:id="12"/></w:r></w:p>"#),
                ),
                ("word/_rels/document.xml.rels".into(), common::rels_xml(&rels)),
                ("word/footnotes.xml".into(), format!("<w:footnotes {NS}/>").into_bytes()),
                ("word/comments.xml".into(), format!("<w:comments {NS}/>").into_bytes()),
                ("pad/first.bin".into(), vec![u8::from(reverse)]),
            ];
            push_bin_fillers(&mut entries, ENTRY_LIMIT - 7);
            entries.insert(position - 1, ("pad/other.bin".into(), vec![u8::from(!reverse)]));
            let bytes = common::replace_all(&stored_zip(&entries), b"pad/other.bin", b"pad/first.bin");
            let report = validate_bytes(&bytes);
            for rule in ["REF-NOTE", "ID-COMMENT-REF"] {
                let finding = report.findings.iter().find(|f| f.rule == rule).unwrap_or_else(|| panic!("{rule}: {report:?}"));
                assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::ByConstruction));
                assert!(report.checks_run.contains(&rule), "{rule}: {report:?}");
            }
        }
    }
}

fn h4_owner_rels_doctype_bytes(dtd: &str) -> Vec<u8> {
    format!(r#"<?xml version="1.0"?><!DOCTYPE Relationships [{dtd}]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#)
        .into_bytes()
}

fn h4_assert_outcome(report: &wordcraft_validate::Report, crossed: bool, ctx: &str) {
    if crossed {
        assert_eq!(report.verdict, Verdict::Incomplete, "{ctx}: {report:?}");
        let finding = report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/_rels/item1.xml.rels"))
            .unwrap_or_else(|| panic!("{ctx}: missing XML-DOCTYPE: {report:?}"));
        assert_eq!(
            (finding.severity, finding.evidence),
            (Severity::Warning, Evidence::ByConstruction),
            "{ctx}: crossed boundary must downgrade through XML_DOCTYPE_UNMEASURED: {finding:?}"
        );
    } else {
        assert_eq!(report.verdict, Verdict::Fail, "{ctx}: {report:?}");
        let finding = report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/_rels/item1.xml.rels"))
            .unwrap_or_else(|| panic!("{ctx}: missing XML-DOCTYPE: {report:?}"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::ByConstruction), "{ctx}: {finding:?}");
    }
}

/// Round-3 H4 matrix: entity and ATTLIST DOCTYPEs on the custom XML owner's own `.rels` at
/// N in {19,999; 20,000; 20,001; 20,002} — Error/ByConstruction while unique-owner discovery
/// is complete, downgrading through XML_DOCTYPE_UNMEASURED (Warning/ByConstruction,
/// Incomplete) whenever the entry cap, the selecting declaration, or the whole selecting
/// source crosses the boundary.
#[test]
fn h4_doctype_on_owners_own_rels_boundary_matrix() {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/customXml/item1.xml", "application/xml")]);
    let cx_rel = format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#);
    let forms = [("entity", r#"<!ENTITY greeting "hello">"#), ("attlist", r#"<!ATTLIST Relationships value CDATA "hello">"#)];
    let totals = [ENTRY_LIMIT - 1, ENTRY_LIMIT, ENTRY_LIMIT + 1, ENTRY_LIMIT + 2];

    for (label, dtd) in forms {
        let owner_rels = h4_owner_rels_doctype_bytes(dtd);
        for n in totals {
            // 1. Selecting source in prefix, padding drives archive entry count across 20,000.
            let mut entries = vec![
                ("[Content_Types].xml".into(), ct.clone()),
                ("_rels/.rels".into(), common::package_rels_xml()),
                ("word/document.xml".into(), common::document_xml("<w:p/>")),
                ("word/_rels/document.xml.rels".into(), common::rels_xml(&cx_rel)),
                ("customXml/item1.xml".into(), b"<root/>".to_vec()),
                ("customXml/_rels/item1.xml.rels".into(), owner_rels.clone()),
            ];
            let fillers = n - entries.len();
            push_bin_fillers(&mut entries, fillers);
            h4_assert_outcome(&validate_bytes(&stored_zip(&entries)), n > ENTRY_LIMIT, &format!("{label} prefix-selected N={n}"));

            // 2. Whole-selecting-source-shifts-by-one: document.xml.rels sits at entry N.
            let mut shifted = vec![
                ("[Content_Types].xml".into(), ct.clone()),
                ("_rels/.rels".into(), common::package_rels_xml()),
                ("word/document.xml".into(), common::document_xml("<w:p/>")),
                ("customXml/item1.xml".into(), b"<root/>".to_vec()),
                ("customXml/_rels/item1.xml.rels".into(), owner_rels.clone()),
            ];
            let shifted_fillers = n - shifted.len() - 1;
            push_bin_fillers(&mut shifted, shifted_fillers);
            shifted.push(("word/_rels/document.xml.rels".into(), common::rels_xml(&cx_rel)));
            h4_assert_outcome(&validate_bytes(&stored_zip(&shifted)), n > ENTRY_LIMIT, &format!("{label} source-at-{n}"));

            // 3. Selecting declaration inside document.xml.rels at position 1 vs position N.
            let mut prefix_decls = String::with_capacity(n * 100);
            prefix_decls.push_str(&cx_rel);
            let mut tail_decls = String::with_capacity(n * 100);
            for i in 1..n {
                let filler =
                    format!(r#"<Relationship Id="rP{i}" Type="{R_NS}/hyperlink" Target="https://example.invalid/{i}" TargetMode="External"/>"#);
                prefix_decls.push_str(&filler);
                tail_decls.push_str(&filler);
            }
            tail_decls.push_str(&cx_rel);
            for (tag, decls, crossed) in [("decl-at-1", prefix_decls, false), ("decl-at-N", tail_decls, n > ENTRY_LIMIT)] {
                let decl_entries = vec![
                    ("[Content_Types].xml".into(), ct.clone()),
                    ("_rels/.rels".into(), common::package_rels_xml()),
                    ("word/document.xml".into(), common::document_xml("<w:p/>")),
                    ("word/_rels/document.xml.rels".into(), common::rels_xml(&decls)),
                    ("customXml/item1.xml".into(), b"<root/>".to_vec()),
                    ("customXml/_rels/item1.xml.rels".into(), owner_rels.clone()),
                ];
                h4_assert_outcome(&validate_bytes(&stored_zip(&decl_entries)), crossed, &format!("{label} {tag} N={n}"));
            }
        }
    }
}

fn m6_build_case_package(lowercase_first: bool, dup_upper: bool, total: usize, consume_id: bool) -> Vec<u8> {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/customXml/item.xml", "text/xml")]);
    let rels = common::rels_xml(&format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="../customXml/item.xml"/>"#));
    let owner_body = if consume_id {
        format!(r#"<?xml version="1.0"?><w:hdr {NS}><w:p><w:contentPart r:id="rC"/></w:p></w:hdr>"#).into_bytes()
    } else {
        b"<root/>".to_vec()
    };
    let mut entries = vec![
        ("[Content_Types].xml".into(), ct),
        ("_rels/.rels".into(), common::package_rels_xml()),
        ("word/document.xml".into(), common::document_xml("<w:p/>")),
        ("word/_rels/case.xml.rels".into(), rels),
        ("customXml/item.xml".into(), b"<root/>".to_vec()),
    ];
    if lowercase_first {
        entries.push(("word/case.xml".into(), owner_body.clone()));
        entries.push(("word/CASE.xml".into(), owner_body.clone()));
    } else {
        entries.push(("word/CASE.xml".into(), owner_body.clone()));
        entries.push(("word/case.xml".into(), owner_body.clone()));
    }
    let fillers = total - entries.len() - usize::from(dup_upper);
    push_bin_fillers(&mut entries, fillers);
    if dup_upper {
        entries.push(("word/CASE.xmx".into(), owner_body));
    }
    let bytes = stored_zip(&entries);
    if dup_upper { common::replace_all(&bytes, b"word/CASE.xmx", b"word/CASE.xml") } else { bytes }
}

/// Round-3 M6 matrix: 2 (lowercase-first / uppercase-first) x 2 (single / duplicated uppercase)
/// x N in {19,999; 20,000; 20,001} = 12 cells all reporting CT-MISMATCH, plus the no-mismatch
/// control (zero false positives).
#[test]
fn m6_case_distinct_owner_set_matrix_and_no_mismatch_control() {
    for lowercase_first in [true, false] {
        for dup_upper in [false, true] {
            for total in [ENTRY_LIMIT - 1, ENTRY_LIMIT, ENTRY_LIMIT + 1] {
                let report = validate_bytes(&m6_build_case_package(lowercase_first, dup_upper, total, false));
                assert!(
                    report.findings.iter().any(|f| f.rule == "CT-MISMATCH"),
                    "lowercase_first={lowercase_first}, dup_upper={dup_upper}, total={total}: expected CT-MISMATCH: {report:?}"
                );

                let control = validate_bytes(&m6_build_case_package(lowercase_first, dup_upper, total, true));
                assert!(
                    !control.findings.iter().any(|f| f.rule == "CT-MISMATCH"),
                    "control lowercase_first={lowercase_first}, dup_upper={dup_upper}, total={total}: false positive CT-MISMATCH: {control:?}"
                );
            }
        }
    }
}

/// Round-3 M6: a case collision straddling the 20,000 entry boundary yields Incomplete naming
/// the collided names (never Pass), and two case-variant owners declaring different types emit
/// a finding independent of declaration order.
#[test]
fn m6_straddling_collision_and_conflicting_case_variant_types() {
    // Straddling collision: word/case.xml in prefix (consuming rC), word/CASE.xml at entry 20,001.
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/customXml/item.xml", "text/xml")]);
    let rels = common::rels_xml(&format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="../customXml/item.xml"/>"#));
    let consumer = format!(r#"<?xml version="1.0"?><w:hdr {NS}><w:p><w:contentPart r:id="rC"/></w:p></w:hdr>"#).into_bytes();
    let mut entries = vec![
        ("[Content_Types].xml".into(), ct),
        ("_rels/.rels".into(), common::package_rels_xml()),
        ("word/document.xml".into(), common::document_xml("<w:p/>")),
        ("word/_rels/case.xml.rels".into(), rels),
        ("customXml/item.xml".into(), b"<root/>".to_vec()),
        ("word/case.xml".into(), consumer.clone()),
    ];
    let fillers = ENTRY_LIMIT - entries.len();
    push_bin_fillers(&mut entries, fillers);
    entries.push(("word/CASE.xml".into(), consumer));
    let report = validate_bytes(&stored_zip(&entries));
    assert_eq!(report.verdict, Verdict::Incomplete, "straddling collision must yield Incomplete, never Pass: {report:?}");
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("word/CASE.xml") && n.contains("word/case.xml")),
        "expected coverage note naming both collided spellings: {:?}",
        report.coverage_notes
    );

    // Conflicting declared content types on two case-variant owners/targets emit findings in both orders.
    for reversed in [false, true] {
        let overrides: &[(&str, &str)] = if reversed {
            &[
                ("/word/CASE.xml", common::CT_FOOTER),
                ("/word/case.xml", common::CT_HEADER),
                ("/customXml/ITEM.xml", "text/xml"),
                ("/customXml/item.xml", "application/xml"),
            ]
        } else {
            &[
                ("/word/case.xml", common::CT_HEADER),
                ("/word/CASE.xml", common::CT_FOOTER),
                ("/customXml/item.xml", "application/xml"),
                ("/customXml/ITEM.xml", "text/xml"),
            ]
        };
        let conflict_ct = common::content_types_xml(&[], overrides);
        let conflict_rels = common::rels_xml(&format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="../customXml/item.xml"/>"#));
        let conflict_entries = vec![
            ("[Content_Types].xml".into(), conflict_ct),
            ("_rels/.rels".into(), common::package_rels_xml()),
            ("word/document.xml".into(), common::document_xml("<w:p/>")),
            ("word/_rels/case.xml.rels".into(), conflict_rels),
            ("customXml/item.xml".into(), b"<root/>".to_vec()),
            ("word/case.xml".into(), b"<root/>".to_vec()),
            ("word/CASE.xml".into(), b"<root/>".to_vec()),
        ];
        let r = validate_bytes(&stored_zip(&conflict_entries));
        assert_eq!(r.verdict, Verdict::Fail, "reversed={reversed}: {r:?}");
        assert!(r.findings.iter().any(|f| f.rule == "CT-DUP-OVERRIDE"), "reversed={reversed}: {:?}", r.findings);
        assert!(r.findings.iter().any(|f| f.rule == "CT-MISMATCH"), "reversed={reversed}: {:?}", r.findings);
    }
}

fn clause7_base_entries() -> Vec<(String, Vec<u8>)> {
    let mut rels = format!(r#"<Relationship Id="notes" Type="{R_NS}/footnotes" Target="footnotes.xml"/>"#);
    rels.push_str(&format!(r#"<Relationship Id="comments" Type="{R_NS}/comments" Target="comments.xml"/>"#));
    vec![
        (
            "[Content_Types].xml".into(),
            common::content_types_xml(
                &[("bin", "application/octet-stream")],
                &[("/word/footnotes.xml", common::CT_FOOTNOTES), ("/word/comments.xml", common::CT_COMMENTS)],
            ),
        ),
        ("_rels/.rels".into(), common::package_rels_xml()),
        (
            "word/document.xml".into(),
            common::document_xml(r#"<w:p><w:r><w:footnoteReference w:id="11"/><w:commentReference w:id="12"/></w:r></w:p>"#),
        ),
        ("word/_rels/document.xml.rels".into(), common::rels_xml(&rels)),
        ("word/footnotes.xml".into(), format!("<w:footnotes {NS}/>").into_bytes()),
        ("word/comments.xml".into(), format!("<w:comments {NS}/>").into_bytes()),
    ]
}

/// Round-3 Clause 7 matrix: at both N=100 and N=20,001, missing-ID keeps Error/ByConstruction
/// under an unrelated padding duplicate while the root-duplicate converse (`_rels/.rels`
/// duplicated) withholds REF-NOTE and ID-COMMENT-REF and marks Incomplete (owner-unresolved).
#[test]
fn clause7_note_and_comment_owner_missing_id_and_root_duplicate_converse() {
    let totals = [100usize, ENTRY_LIMIT + 1];

    for total in totals {
        // Direction 1: missing-ID with unrelated padding duplicate -> keeps Error/ByConstruction.
        for reverse in [false, true] {
            let mut entries = clause7_base_entries();
            entries.push(("pad/first.bin".into(), vec![u8::from(reverse)]));
            let fillers = total - entries.len() - 1;
            push_bin_fillers(&mut entries, fillers);
            entries.push(("pad/other.bin".into(), vec![u8::from(!reverse)]));
            let bytes = common::replace_all(&stored_zip(&entries), b"pad/other.bin", b"pad/first.bin");
            let report = validate_bytes(&bytes);
            assert_eq!(report.verdict, Verdict::Fail, "missing-ID total={total}, reverse={reverse}: {report:?}");
            for rule in ["REF-NOTE", "ID-COMMENT-REF"] {
                let finding = report.findings.iter().find(|f| f.rule == rule).unwrap_or_else(|| panic!("{rule} total={total}: {report:?}"));
                assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::ByConstruction), "{rule} total={total}: {finding:?}");
                assert!(report.checks_run.contains(&rule), "{rule} total={total}: {report:?}");
            }
        }

        // Direction 2: root-duplicate converse -> withholds REF-NOTE & ID-COMMENT-REF, marks Incomplete (owner-unresolved).
        for first_valid in [true, false] {
            let valid_root = common::package_rels_xml();
            let empty_root = common::rels_xml("");
            let (first, second) = if first_valid { (valid_root, empty_root) } else { (empty_root, valid_root) };
            let mut entries = clause7_base_entries();
            entries[1].1 = first;
            let fillers = total - entries.len() - 1;
            push_bin_fillers(&mut entries, fillers);
            entries.push(("_rels/.xels".into(), second));
            let bytes = common::replace_all(&stored_zip(&entries), b"_rels/.xels", b"_rels/.rels");
            let report = validate_bytes(&bytes);
            for rule in ["REF-NOTE", "ID-COMMENT-REF"] {
                assert!(
                    !report.findings.iter().any(|f| f.rule == rule),
                    "root-dup converse total={total}, first_valid={first_valid} must withhold {rule}: {:?}",
                    report.findings
                );
                assert!(
                    !report.checks_run.contains(&rule),
                    "root-dup converse total={total}, first_valid={first_valid} must not credit {rule}: {:?}",
                    report.checks_run
                );
            }
            assert!(
                report.coverage_notes.iter().any(|n| n.contains("_rels/.rels") && n.contains("package main is unproven")),
                "root-dup converse total={total}, first_valid={first_valid} must explain owner-unresolved: {:?}",
                report.coverage_notes
            );
            if total > ENTRY_LIMIT {
                assert_eq!(report.verdict, Verdict::Incomplete, "root-dup converse total={total}, first_valid={first_valid}: {report:?}");
                assert!(report.findings.is_empty(), "root-dup converse total={total}: {:?}", report.findings);
            }
        }

        // Case-variant roots are not a root duplicate: `PKG-CASE-COLLISION` names both records, the
        // main is still selected over them, and the owner checks run. Only the entry cap withholds.
        let mut case_entries = clause7_base_entries();
        let fillers = total - case_entries.len() - 1;
        push_bin_fillers(&mut case_entries, fillers);
        case_entries.push(("_RELS/.RELS".into(), common::rels_xml("")));
        let case_report = validate_bytes(&stored_zip(&case_entries));
        if total > ENTRY_LIMIT {
            for rule in ["REF-NOTE", "ID-COMMENT-REF"] {
                assert!(!case_report.findings.iter().any(|f| f.rule == rule), "case root-dup total={total}: {:?}", case_report.findings);
            }
            assert!(
                case_report.coverage_notes.iter().any(|n| n.contains("_rels/.rels") && n.contains("_RELS/.RELS")),
                "case root-dup total={total} must name both root records: {:?}",
                case_report.coverage_notes
            );
            assert_eq!(case_report.verdict, Verdict::Incomplete, "case root-dup total={total}: {case_report:?}");
            assert_eq!(case_report.checks_run.len(), 49, "case root-dup total={total}: {:?}", case_report.checks_run);
        } else {
            assert_eq!(case_report.verdict, Verdict::Fail, "case root-dup total={total}: {case_report:?}");
            let collision = case_report
                .findings
                .iter()
                .find(|f| f.rule == "PKG-CASE-COLLISION")
                .unwrap_or_else(|| panic!("PKG-CASE-COLLISION total={total}: {case_report:?}"));
            assert!(collision.message.contains("_rels/.rels") && collision.message.contains("_RELS/.RELS"), "{collision:?}");
            for rule in ["REF-NOTE", "ID-COMMENT-REF"] {
                let finding = case_report.findings.iter().find(|f| f.rule == rule).unwrap_or_else(|| panic!("{rule} total={total}: {case_report:?}"));
                assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::ByConstruction), "{rule} total={total}: {finding:?}");
            }
            assert_eq!(case_report.checks_run.len(), 58, "case root-dup total={total}: {:?}", case_report.checks_run);
        }
    }
}

/// PR #8303 item 1: an unrelated binary suffix past the entry budget must not hide
/// `REL-REF-MISSING` when the part and its complete `.rels` are loaded, while an unexamined
/// suffix spelling of either the source part or its `.rels` must still withhold it.
#[test]
fn cr8303_item1_unrelated_suffix_preserves_rel_ref_missing_while_suffix_spelling_withholds() {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[]);
    let doc = common::document_xml(r#"<w:p><w:hyperlink r:id="rMissing"><w:r><w:t>x</w:t></w:r></w:hyperlink></w:p>"#);
    let base = || {
        vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), doc.clone()),
            ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
        ]
    };

    // Distinct binary filler beyond the body limit preserves REL-REF-MISSING.
    let mut unrelated = base();
    let unrelated_fillers = ENTRY_LIMIT + 1 - unrelated.len();
    push_bin_fillers(&mut unrelated, unrelated_fillers);
    let report = validate_bytes(&stored_zip(&unrelated));
    assert_eq!(report.verdict, Verdict::Fail, "unrelated suffix: {report:?}");
    assert!(
        report.findings.iter().any(|f| f.rule == "REL-REF-MISSING" && f.part.as_deref() == Some("word/document.xml")),
        "unrelated suffix must preserve REL-REF-MISSING: {:?}",
        report.findings
    );

    // Unexamined suffix spellings of either the source part or its `.rels` still withhold it.
    for (label, tail_name, tail_body) in [
        ("case-variant rels", "word/_rels/DOCUMENT.XML.RELS", common::rels_xml("")),
        ("slash-variant rels", "/word/_rels/document.xml.rels", common::rels_xml("")),
        ("case-variant source", "word/DOCUMENT.XML", common::document_xml("<w:p/>")),
    ] {
        let mut entries = base();
        let fillers = ENTRY_LIMIT - entries.len();
        push_bin_fillers(&mut entries, fillers);
        entries.push((tail_name.to_string(), tail_body));
        let r = validate_bytes(&stored_zip(&entries));
        assert_eq!(r.verdict, Verdict::Incomplete, "{label}: {r:?}");
        assert!(!r.findings.iter().any(|f| f.rule == "REL-REF-MISSING"), "{label} in suffix must withhold REL-REF-MISSING: {:?}", r.findings);
    }
}

/// PR #8303 item 3: pins the three-way DOCTYPE grading contract for an internal-entity generic XML
/// part under the DOCTYPE_CELLS matrix — Error/ByConstruction when selected at 20,000, downgraded
/// through XML_DOCTYPE_UNMEASURED (Warning/ByConstruction) + Incomplete when selecting discovery
/// is truncated at 20,001, and Warning/ByConstruction with a readable empty selector — and checks
/// that the rendered observation contract documents the matrix grading and the fallback.
#[test]
fn cr8303_item3_doctype_three_way_grading_and_contract_row() {
    let item = br#"<?xml version="1.0"?><!DOCTYPE root [<!ENTITY greeting "hello">]><root/>"#.to_vec();
    let base_ct = common::content_types_xml(&[], &[]);
    let cx_rel = format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#);
    let make_rels = |filler_decls: usize, decisive: &str| {
        let mut s = String::with_capacity(filler_decls * 110 + 256);
        for i in 0..filler_decls {
            s.push_str(&format!(r#"<Relationship Id="rP{i}" Type="{R_NS}/hyperlink" Target="https://example.invalid/{i}" TargetMode="External"/>"#));
        }
        s.push_str(decisive);
        common::rels_xml(&s)
    };
    let run = |rels_bytes: Vec<u8>| {
        validate_bytes(&stored_zip(&[
            ("[Content_Types].xml".to_string(), base_ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("customXml/item1.xml".to_string(), item.clone()),
            ("word/_rels/document.xml.rels".to_string(), rels_bytes),
        ]))
    };

    // 1. Selected at declaration 20,000 -> Error/ByConstruction (matrix cell).
    let r_selected = run(make_rels(ENTRY_LIMIT - 1, &cx_rel));
    assert_eq!(r_selected.verdict, Verdict::Fail, "{r_selected:?}");
    let f_sel = r_selected.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((f_sel.severity, f_sel.evidence), (Severity::Error, Evidence::ByConstruction));

    // 2. Selecting declaration pushed past 20,000 -> role unestablished, so the matrix
    // downgrades through XML_DOCTYPE_UNMEASURED (Warning/ByConstruction) + Incomplete.
    let r_unmeasured = run(make_rels(ENTRY_LIMIT, &cx_rel));
    assert_eq!(r_unmeasured.verdict, Verdict::Incomplete, "{r_unmeasured:?}");
    let f_unm = r_unmeasured.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((f_unm.severity, f_unm.evidence), (Severity::Warning, Evidence::ByConstruction));

    // 3. Readable empty selector -> no remaining uncertainty -> Warning/ByConstruction.
    let r_empty = run(common::rels_xml(""));
    assert_eq!(r_empty.verdict, Verdict::Pass, "{r_empty:?}");
    let f_warn = r_empty.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((f_warn.severity, f_warn.evidence), (Severity::Warning, Evidence::ByConstruction));

    // Rendered contract row documents the establishment gate, matrix grading, and UNMEASURED fallback.
    let md = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/observation-contracts.md")).unwrap();
    let row = md.lines().find(|l| l.starts_with("| lib.rs::check_doctypes |")).expect("check_doctypes row");
    assert!(row.contains("measured-adverse grading is gated on part establishment"), "{row}");
    assert!(row.contains("grading otherwise resolves every (role, declaration form) pair through the shared DOCTYPE_CELLS const table"), "{row}");
    assert!(row.contains("All unmeasured part-role and declaration-form combinations receive a Warning with ByConstruction evidence"), "{row}");
}

/// PR #8303 item 4: when an owner has two loaded case spellings of its `.rels` part that disagree
/// on a supporting role (e.g. comments A vs comments B), the join for that role must be withheld
/// regardless of archive order, while identical selections on the same owner (footnotes) and
/// independent owners (glossary) are preserved.
#[test]
fn cr8303_item4_owner_rel_part_withholds_spelling_dependent_join_and_preserves_agreed_and_independent() {
    let ct = common::content_types_xml(
        &[],
        &[
            ("/word/commentsA.xml", common::CT_COMMENTS),
            ("/word/commentsB.xml", common::CT_COMMENTS),
            ("/word/footnotes.xml", common::CT_FOOTNOTES),
            ("/word/header1.xml", common::CT_HEADER),
            ("/word/glossary/document.xml", common::CT_GLOSSARY),
            ("/word/glossary/comments.xml", common::CT_COMMENTS),
        ],
    );
    let doc = common::document_xml(r#"<w:p><w:r><w:footnoteReference w:id="7"/></w:r></w:p>"#);
    let header = format!(r#"<?xml version="1.0"?><w:hdr {NS}><w:p><w:r><w:commentReference w:id="12"/></w:r></w:p></w:hdr>"#).into_bytes();
    let comments_empty = format!(r#"<?xml version="1.0"?><w:comments {NS}/>"#).into_bytes();
    let comments_def_12 = format!(r#"<?xml version="1.0"?><w:comments {NS}><w:comment w:id="12"><w:p/></w:comment></w:comments>"#).into_bytes();
    let footnotes_empty = format!(r#"<?xml version="1.0"?><w:footnotes {NS}/>"#).into_bytes();
    let glossary_doc = format!(
        r#"<?xml version="1.0"?><w:glossaryDocument {NS}><w:docParts><w:docPart><w:docPartBody><w:p><w:r><w:commentReference w:id="99"/></w:r></w:p></w:docPartBody></w:docPart></w:docParts></w:glossaryDocument>"#
    )
    .into_bytes();
    let glossary_rels = common::rels_xml(&format!(r#"<Relationship Id="rGC" Type="{R_NS}/comments" Target="comments.xml"/>"#));

    let shared_rels = format!(
        r#"<Relationship Id="rF" Type="{R_NS}/footnotes" Target="footnotes.xml"/>
           <Relationship Id="rG" Type="{R_NS}/glossaryDocument" Target="glossary/document.xml"/>"#
    );
    let rels_a = common::rels_xml(&format!(r#"{shared_rels}<Relationship Id="rC" Type="{R_NS}/comments" Target="commentsA.xml"/>"#));
    let rels_b = common::rels_xml(&format!(
        r#"{shared_rels}<Relationship Id="rC" Type="{R_NS}/comments" Target="commentsB.xml"/>
           <Relationship Id="rH" Type="{R_NS}/header" Target="header1.xml"/>"#
    ));

    for a_first in [true, false] {
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), doc.clone()),
            ("word/header1.xml".to_string(), header.clone()),
            ("word/commentsA.xml".to_string(), comments_empty.clone()),
            ("word/commentsB.xml".to_string(), comments_def_12.clone()),
            ("word/footnotes.xml".to_string(), footnotes_empty.clone()),
            ("word/glossary/document.xml".to_string(), glossary_doc.clone()),
            ("word/glossary/comments.xml".to_string(), comments_empty.clone()),
            ("word/glossary/_rels/document.xml.rels".to_string(), glossary_rels.clone()),
        ];
        if a_first {
            entries.push(("word/_rels/document.xml.rels".to_string(), rels_a.clone()));
            entries.push(("word/_rels/DOCUMENT.XML.RELS".to_string(), rels_b.clone()));
        } else {
            entries.push(("word/_rels/DOCUMENT.XML.RELS".to_string(), rels_b.clone()));
            entries.push(("word/_rels/document.xml.rels".to_string(), rels_a.clone()));
        }

        let report = validate_bytes(&stored_zip(&entries));
        // Main owner's header comment reference (id=12) must be withheld in both orders.
        assert!(
            !report.findings.iter().any(|f| f.rule == "ID-COMMENT-REF" && f.part.as_deref() == Some("word/header1.xml")),
            "a_first={a_first}: spelling-dependent comments join must be withheld on word/header1.xml: {:?}",
            report.findings
        );
        // Agreed footnotes target across both spellings still flags missing footnote 7 on main.
        assert!(
            report.findings.iter().any(|f| f.rule == "REF-NOTE" && f.part.as_deref() == Some("word/document.xml")),
            "a_first={a_first}: identical footnotes selection across spellings must be preserved: {:?}",
            report.findings
        );
        // Independent glossary owner still flags missing comment 99 on word/glossary/document.xml.
        assert!(
            report.findings.iter().any(|f| f.rule == "ID-COMMENT-REF" && f.part.as_deref() == Some("word/glossary/document.xml")),
            "a_first={a_first}: independent glossary owner join must be preserved: {:?}",
            report.findings
        );
    }
}

/// PR #8303 item 4 narrowing: multi-spelling owner resolution applies only to note/comment joins
/// (`check_owned_ids`). Outside that scope, two complete loaded `.rels` spellings selecting
/// distinct styles parts that each contain a duplicate style ID must still emit `STYLE-DUP-ID`
/// on the archive-first selected styles part, matching `f59047a5`.
#[test]
fn cr8303_item4_narrowing_preserves_style_dup_id_outside_note_comment_scope() {
    let ct = common::content_types_xml(&[], &[("/word/stylesA.xml", common::CT_STYLES), ("/word/stylesB.xml", common::CT_STYLES)]);
    let doc = common::document_xml(r#"<w:p><w:r><w:t>plain</w:t></w:r></w:p>"#);
    let dup_styles = format!(
        r#"<?xml version="1.0"?><w:styles {NS}><w:style w:type="paragraph" w:styleId="DupStyle"><w:name w:val="Dup A"/></w:style><w:style w:type="paragraph" w:styleId="DupStyle"><w:name w:val="Dup B"/></w:style></w:styles>"#
    )
    .into_bytes();
    let rels_a = common::rels_xml(&format!(r#"<Relationship Id="rS" Type="{R_NS}/styles" Target="stylesA.xml"/>"#));
    let rels_b = common::rels_xml(&format!(r#"<Relationship Id="rS" Type="{R_NS}/styles" Target="stylesB.xml"/>"#));

    for a_first in [true, false] {
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), doc.clone()),
            ("word/stylesA.xml".to_string(), dup_styles.clone()),
            ("word/stylesB.xml".to_string(), dup_styles.clone()),
        ];
        let expected_part = if a_first {
            entries.push(("word/_rels/document.xml.rels".to_string(), rels_a.clone()));
            entries.push(("word/_rels/DOCUMENT.XML.RELS".to_string(), rels_b.clone()));
            "word/stylesA.xml"
        } else {
            entries.push(("word/_rels/DOCUMENT.XML.RELS".to_string(), rels_b.clone()));
            entries.push(("word/_rels/document.xml.rels".to_string(), rels_a.clone()));
            "word/stylesB.xml"
        };

        let report = validate_bytes(&stored_zip(&entries));
        assert!(
            report.findings.iter().any(|f| f.rule == "STYLE-DUP-ID" && f.part.as_deref() == Some(expected_part)),
            "a_first={a_first}: STYLE-DUP-ID must still fire on {expected_part} outside note/comment scope: {:?}",
            report.findings
        );
        assert!(
            !report.coverage_notes.iter().any(|c| c.contains("ambiguous styles selection")),
            "a_first={a_first}: unrelated styles selection must not be marked ambiguous: {:?}",
            report.coverage_notes
        );
    }
}

/// PR #8303 item 7: when all unique entries fit inside the body limit and settings is readable Off,
/// an unrelated raw duplicate beyond the central-directory scan must not manufacture
/// `DiscoveryIncomplete` or a spurious compatibility coverage note, whereas a raw duplicate of
/// `word/settings.xml` itself still triggers `DiscoveryIncomplete`.
#[test]
fn cr8303_item7_unrelated_raw_duplicate_preserves_established_off_settings() {
    let ct = common::content_types_xml(
        &[("bin", "application/octet-stream")],
        &[("/word/settings.xml", common::CT_SETTINGS), ("/word/header1.xml", common::CT_HEADER)],
    );
    let mut bm = String::with_capacity(16_381 * 64);
    bm.push_str(&format!(r#"<?xml version="1.0"?><w:hdr {NS}><w:p>"#));
    for i in 0..16_381 {
        bm.push_str(&format!(r#"<w:bookmarkStart w:id="{i}" w:name="b{i}"/><w:bookmarkEnd w:id="{i}"/>"#));
    }
    bm.push_str("</w:p></w:hdr>");
    let bm_hdr = bm.into_bytes();
    let settings_off = format!(r#"<?xml version="1.0"?><w:settings {NS}/>"#).into_bytes();
    let settings_on = format!(r#"<?xml version="1.0"?><w:settings {NS}><w:uiCompat97to2003/></w:settings>"#).into_bytes();
    let doc_rels = common::rels_xml(&format!(
        r#"<Relationship Id="rS" Type="{R_NS}/settings" Target="settings.xml"/><Relationship Id="rH" Type="{R_NS}/header" Target="header1.xml"/>"#
    ));

    let base_with_20000_unique = || {
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), doc_rels.clone()),
            ("word/settings.xml".to_string(), settings_off.clone()),
            ("word/header1.xml".to_string(), bm_hdr.clone()),
        ];
        let fillers = ENTRY_LIMIT - entries.len();
        push_bin_fillers(&mut entries, fillers);
        entries
    };

    // Unrelated padding duplicate at raw record 20,001 (unique count stays 20,000).
    let mut unrelated = base_with_20000_unique();
    unrelated.push(("pad/x00000.bin".to_string(), Vec::new()));
    let unrelated_bytes = common::replace_all(&stored_zip(&unrelated), b"pad/x00000.bin", b"pad/f00000.bin");
    let r_unrelated = validate_bytes(&unrelated_bytes);
    assert_eq!(r_unrelated.verdict, Verdict::Incomplete, "{r_unrelated:?}");
    assert!(!r_unrelated.findings.iter().any(|f| f.rule == "BOOKMARK-COUNT"), "{:?}", r_unrelated.findings);
    assert!(
        !r_unrelated.coverage_notes.iter().any(|n| n.contains("compatibility limits")),
        "unrelated raw duplicate must not emit compat coverage note: {:?}",
        r_unrelated.coverage_notes
    );

    // Control: exact settings duplicate at raw record 20,001 (unique count stays 20,000).
    // With On first and Off last, the zip reader retains Off while the competing On record sits in
    // the raw duplicate, so settings_discovery_incomplete must yield DiscoveryIncomplete.
    let mut settings_dup = base_with_20000_unique();
    settings_dup[4].1 = settings_on;
    settings_dup.push(("word/settingx.xml".to_string(), settings_off));
    let settings_dup_bytes = common::replace_all(&stored_zip(&settings_dup), b"word/settingx.xml", b"word/settings.xml");
    let r_settings_dup = validate_bytes(&settings_dup_bytes);
    assert_eq!(r_settings_dup.verdict, Verdict::Incomplete, "{r_settings_dup:?}");
    assert!(
        r_settings_dup.coverage_notes.iter().any(|n| n.contains("compatibility limits")),
        "settings raw duplicate must trigger DiscoveryIncomplete compat note: {:?}",
        r_settings_dup.coverage_notes
    );
}

/// PR #8303 item 6: when BOTH entry body truncation and unexamined raw-directory duplicates are
/// present, a competing exact settings duplicate beyond the raw scan must still trigger
/// `DiscoveryIncomplete` (never manufacturing `Off`), while established `On` precedence and
/// mixed-loss packages with only an unrelated padding duplicate stay intact.
#[test]
fn cr8303_item6_simultaneous_body_and_raw_loss_tests_settings_duplicates_independently() {
    let ct = common::content_types_xml(
        &[("bin", "application/octet-stream")],
        &[("/word/settings.xml", common::CT_SETTINGS), ("/word/header1.xml", common::CT_HEADER)],
    );
    let mut bm = String::with_capacity(16_381 * 64);
    bm.push_str(&format!(r#"<?xml version="1.0"?><w:hdr {NS}><w:p>"#));
    for i in 0..16_381 {
        bm.push_str(&format!(r#"<w:bookmarkStart w:id="{i}" w:name="b{i}"/><w:bookmarkEnd w:id="{i}"/>"#));
    }
    bm.push_str("</w:p></w:hdr>");
    let bm_hdr = bm.into_bytes();
    let settings_off = format!(r#"<?xml version="1.0"?><w:settings {NS}/>"#).into_bytes();
    let settings_on = format!(r#"<?xml version="1.0"?><w:settings {NS}><w:uiCompat97to2003/></w:settings>"#).into_bytes();
    let doc_rels = common::rels_xml(&format!(r#"<Relationship Id="rS" Type="{R_NS}/settings" Target="settings.xml"/>"#));
    // The Off controls link the header, so their BOOKMARK-COUNT assertions would see it counted.
    let doc_rels_with_header = common::rels_xml(&format!(
        r#"<Relationship Id="rS" Type="{R_NS}/settings" Target="settings.xml"/><Relationship Id="rH" Type="{R_NS}/header" Target="header1.xml"/>"#
    ));

    let base_with_20001_unique = |first_settings: Vec<u8>| {
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), doc_rels.clone()),
            ("word/settings.xml".to_string(), first_settings),
            ("word/header1.xml".to_string(), bm_hdr.clone()),
        ];
        let fillers = ENTRY_LIMIT + 1 - entries.len();
        push_bin_fillers(&mut entries, fillers);
        entries
    };

    // 1. Reader retains Off while competing exact settings record has On -> DiscoveryIncomplete.
    let mut mixed_off_retained = base_with_20001_unique(settings_on.clone());
    mixed_off_retained[3].1 = doc_rels_with_header.clone();
    mixed_off_retained.push(("word/settingx.xml".to_string(), settings_off.clone()));
    let bytes_off = common::replace_all(&stored_zip(&mixed_off_retained), b"word/settingx.xml", b"word/settings.xml");
    let r_off = validate_bytes(&bytes_off);
    assert_eq!(r_off.verdict, Verdict::Incomplete, "{r_off:?}");
    assert!(!r_off.findings.iter().any(|f| f.rule == "BOOKMARK-COUNT"), "{:?}", r_off.findings);
    assert!(
        r_off.coverage_notes.iter().any(|n| n.contains("compatibility limits")),
        "simultaneous body+raw loss with competing settings must emit compat note: {:?}",
        r_off.coverage_notes
    );

    // 2. Reader retains On -> compat is established On (no compat note, as in
    // case 1's converse), but BOOKMARK-COUNT does not fire: under the merged
    // reachability-gated story_roles, the header part is targeted by no
    // relationship and so carries no story role to count bookmarks in.
    let mut mixed_on_retained = base_with_20001_unique(settings_off.clone());
    mixed_on_retained.push(("word/settingx.xml".to_string(), settings_on));
    let bytes_on = common::replace_all(&stored_zip(&mixed_on_retained), b"word/settingx.xml", b"word/settings.xml");
    let r_on = validate_bytes(&bytes_on);
    assert!(
        !r_on.findings.iter().any(|f| f.rule == "BOOKMARK-COUNT"),
        "unreachable header must not be bookmark-counted even with established On settings: {:?}",
        r_on.findings
    );
    assert!(
        r_on.coverage_notes.iter().any(|n| n.contains("story reachability for word/header1.xml is unknown")),
        "the story-reachability coverage note must name the unreachable header: {:?}",
        r_on.coverage_notes
    );

    // 2b. Positive control for case 2: with a header relationship the header part is
    // reachable, so the same competing-duplicate package with established On settings
    // DOES fire BOOKMARK-COUNT and the story-reachability note disappears.
    let settings_on_bytes = format!(r#"<?xml version="1.0"?><w:settings {NS}><w:uiCompat97to2003/></w:settings>"#).into_bytes();
    let mut linked_on_retained = vec![
        ("[Content_Types].xml".to_string(), ct.clone()),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), doc_rels_with_header.clone()),
        ("word/settings.xml".to_string(), settings_off.clone()),
        ("word/header1.xml".to_string(), bm_hdr.clone()),
    ];
    let linked_filler_count = ENTRY_LIMIT + 1 - linked_on_retained.len();
    push_bin_fillers(&mut linked_on_retained, linked_filler_count);
    linked_on_retained.push(("word/settingx.xml".to_string(), settings_on_bytes));
    let bytes_linked = common::replace_all(&stored_zip(&linked_on_retained), b"word/settingx.xml", b"word/settings.xml");
    let r_linked = validate_bytes(&bytes_linked);
    assert!(
        r_linked.findings.iter().any(|f| f.rule == "BOOKMARK-COUNT"),
        "reachable header with established On settings must be bookmark-counted: {:?}",
        r_linked.findings
    );
    assert!(
        !r_linked.coverage_notes.iter().any(|n| n.contains("story reachability for word/header1.xml is unknown")),
        "reachable header must not emit the story-reachability note: {:?}",
        r_linked.coverage_notes
    );
    assert!(
        !r_linked.coverage_notes.iter().any(|n| n.contains("compatibility limits")),
        "established On settings must not emit the compat note: {:?}",
        r_linked.coverage_notes
    );

    // 3. Mixed loss with ONLY an unrelated padding duplicate preserves established Off.
    let mut mixed_unrelated = base_with_20001_unique(settings_off);
    mixed_unrelated[3].1 = doc_rels_with_header;
    mixed_unrelated.push(("pad/x00000.bin".to_string(), Vec::new()));
    let bytes_unrelated = common::replace_all(&stored_zip(&mixed_unrelated), b"pad/x00000.bin", b"pad/f00000.bin");
    let r_unrelated = validate_bytes(&bytes_unrelated);
    assert_eq!(r_unrelated.verdict, Verdict::Incomplete, "{r_unrelated:?}");
    assert!(!r_unrelated.findings.iter().any(|f| f.rule == "BOOKMARK-COUNT"), "{:?}", r_unrelated.findings);
    assert!(
        !r_unrelated.coverage_notes.iter().any(|n| n.contains("compatibility limits")),
        "mixed loss with only unrelated padding duplicate must not emit compat note: {:?}",
        r_unrelated.coverage_notes
    );
}

/// PR #8303 item 8: an unreadable reached `.rels` body leaves the customXml role unestablished,
/// so the matrix downgrades the DOCTYPE through XML_DOCTYPE_UNMEASURED (Warning/ByConstruction,
/// verdict Incomplete); a readable empty `.rels` and an off-graph unreadable `.rels` likewise
/// leave the role unestablished (Warning/ByConstruction), and a selected adverse `customXml`
/// edge keeps its matrix grade `Error / ByConstruction`.
#[test]
fn cr8303_item8_unreadable_reached_rels_downgrades_doctype_grade_while_empty_offgraph_and_selected_keep_theirs() {
    let ct = common::content_types_xml(&[], &[("/word/header1.xml", common::CT_HEADER)]);
    let item = br#"<?xml version="1.0"?><!DOCTYPE root [<!ENTITY greeting "hello">]><root/>"#.to_vec();
    let unreadable_rels =
        br#"<?xml version="1.0" encoding="Shift_JIS"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#
            .to_vec();
    let header = format!(r#"<?xml version="1.0"?><w:hdr {NS}><w:p/></w:hdr>"#).into_bytes();

    // 1. Reached unreadable `word/_rels/document.xml.rels` -> role unestablished -> downgrade + Incomplete.
    let r_reached = validate_bytes(&stored_zip(&[
        ("[Content_Types].xml".to_string(), ct.clone()),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), unreadable_rels.clone()),
        ("customXml/item1.xml".to_string(), item.clone()),
    ]));
    assert_eq!(r_reached.verdict, Verdict::Incomplete, "{r_reached:?}");
    let f_reached = r_reached.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!(
        (f_reached.severity, f_reached.evidence),
        (Severity::Warning, Evidence::ByConstruction),
        "unreadable reached .rels must downgrade XML-DOCTYPE through XML_DOCTYPE_UNMEASURED: {f_reached:?}"
    );

    // 2. Readable empty `word/_rels/document.xml.rels` -> closes branch -> Warning/ByConstruction.
    let r_empty = validate_bytes(&stored_zip(&[
        ("[Content_Types].xml".to_string(), ct.clone()),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
        ("customXml/item1.xml".to_string(), item.clone()),
    ]));
    let f_empty = r_empty.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((f_empty.severity, f_empty.evidence), (Severity::Warning, Evidence::ByConstruction));

    // 3. Off-graph unreadable `.rels` cannot open the frontier -> Warning/ByConstruction preserved.
    let r_offgraph = validate_bytes(&stored_zip(&[
        ("[Content_Types].xml".to_string(), ct.clone()),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
        ("word/_rels/orphan.xml.rels".to_string(), unreadable_rels.clone()),
        ("customXml/item1.xml".to_string(), item.clone()),
    ]));
    let f_offgraph = r_offgraph.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((f_offgraph.severity, f_offgraph.evidence), (Severity::Warning, Evidence::ByConstruction));

    // 4. Selected adverse customXml edge keeps Error/ByConstruction even when another reached `.rels` is unreadable.
    let doc_rels = common::rels_xml(&format!(
        r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>
           <Relationship Id="rH" Type="{R_NS}/header" Target="header1.xml"/>"#
    ));
    let r_observed = validate_bytes(&stored_zip(&[
        ("[Content_Types].xml".to_string(), ct),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), doc_rels),
        ("word/header1.xml".to_string(), header),
        ("word/_rels/header1.xml.rels".to_string(), unreadable_rels),
        ("customXml/item1.xml".to_string(), item),
    ]));
    let f_obs = r_observed.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((f_obs.severity, f_obs.evidence), (Severity::Error, Evidence::ByConstruction));
}

/// PR #8303 round-2 item 1 (CodeRabbit 4765717021): native InkML and skipped `w:contentPart`
/// candidates must be qualified per loaded relationships body (first binding and effective target
/// content type) before intersecting across owner variants, never folded across case-spelling
/// relationships bodies in ZIP load order.
#[test]
fn cr8303_r2_item1_candidates_qualify_per_relationships_body_in_both_load_orders() {
    const NS_W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";

    let cases = [
        (
            "native-ink",
            format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {NS} xmlns:w14="{NS_W14}"><w:body><w:p><w14:contentPart r:id="rC"/></w:p></w:body></w:document>"#
            ),
            "application/inkml+xml",
            "word/ink1.xml",
            r#"<ink xmlns="http://www.w3.org/2003/InkML"/>"#.as_bytes().to_vec(),
        ),
        (
            "skipped-contentpart",
            format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {NS}><w:body><mc:AlternateContent><mc:Choice Requires="w99"><w:p><w:r><w:contentPart r:id="rC"/></w:r></w:p></mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:body></w:document>"#
            ),
            "text/xml",
            "word/text1.xml",
            b"<root/>".to_vec(),
        ),
    ];

    for (label, doc_xml, exempt_ct, exempt_part, exempt_bytes) in cases {
        let exempt_rel_target = exempt_part.strip_prefix("word/").unwrap();
        let ct = common::content_types_xml(&[("png", "image/png")], &[(format!("/{exempt_part}").as_str(), exempt_ct)]);
        let exempt_rels = common::rels_xml(&format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="{exempt_rel_target}"/>"#));
        let png_rels = common::rels_xml(&format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="media/pic.png"/>"#));

        for exempt_first in [true, false] {
            let mut entries = vec![
                ("[Content_Types].xml".to_string(), ct.clone()),
                ("_rels/.rels".to_string(), common::package_rels_xml()),
                ("word/document.xml".to_string(), doc_xml.as_bytes().to_vec()),
                (exempt_part.to_string(), exempt_bytes.clone()),
                ("word/media/pic.png".to_string(), b"\x89PNG\r\n\x1a\n".to_vec()),
            ];
            let pair =
                [("word/_rels/document.xml.rels".to_string(), exempt_rels.clone()), ("WORD/_RELS/DOCUMENT.XML.RELS".to_string(), png_rels.clone())];
            if exempt_first {
                entries.extend(pair);
            } else {
                entries.extend(pair.into_iter().rev());
            }

            let report = validate_bytes(&stored_zip(&entries));
            let ct_mismatches: Vec<_> = report.findings.iter().filter(|f| f.rule == "CT-MISMATCH").collect();
            assert_eq!(
                ct_mismatches.len(),
                1,
                "{label} exempt_first={exempt_first}: expected only PNG target to draw CT-MISMATCH, got: {ct_mismatches:?}"
            );
            assert_eq!(
                ct_mismatches[0].part.as_deref(),
                Some("word/media/pic.png"),
                "{label} exempt_first={exempt_first}: wrong CT-MISMATCH part: {:?}",
                ct_mismatches[0]
            );
        }
    }
}

/// PR #8303 round-2 item 2 (CodeRabbit 4765717032): a reached `.rels` body whose parse returns
/// `incomplete` (e.g., an unresolved-prefix `Relationship`) leaves the customXml role
/// unestablished, so the matrix downgrades the DOCTYPE through XML_DOCTYPE_UNMEASURED
/// (Warning/ByConstruction), while retained edges still establish proven adverse roles at
/// `Error / ByConstruction`; a complete-empty control and a disconnected incomplete body keep
/// `Warning / ByConstruction`.
#[test]
fn cr8303_r2_item2_incomplete_reached_rels_downgrades_doctype_grade_while_empty_offgraph_and_retained_keep_theirs() {
    let ct = common::content_types_xml(&[], &[("/word/header1.xml", common::CT_HEADER)]);
    let item = br#"<?xml version="1.0"?><!DOCTYPE root [<!ENTITY greeting "hello">]><root/>"#.to_vec();
    let header = format!(r#"<?xml version="1.0"?><w:hdr {NS}><w:p/></w:hdr>"#).into_bytes();
    let unresolved_rel = format!(r#"<u:Relationship Id="rU" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#);
    let incomplete_rels = common::rels_xml(&unresolved_rel);

    // 1. Reached incomplete `word/_rels/document.xml.rels` -> role unestablished -> matrix downgrade.
    let r_incomplete = validate_bytes(&stored_zip(&[
        ("[Content_Types].xml".to_string(), ct.clone()),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), incomplete_rels.clone()),
        ("customXml/item1.xml".to_string(), item.clone()),
    ]));
    let f_incomplete = r_incomplete.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!(
        (f_incomplete.severity, f_incomplete.evidence),
        (Severity::Warning, Evidence::ByConstruction),
        "incomplete reached .rels must downgrade XML-DOCTYPE through XML_DOCTYPE_UNMEASURED: {f_incomplete:?}"
    );

    // 2. Complete-empty control -> closes frontier -> Warning/ByConstruction.
    let r_empty = validate_bytes(&stored_zip(&[
        ("[Content_Types].xml".to_string(), ct.clone()),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
        ("customXml/item1.xml".to_string(), item.clone()),
    ]));
    let f_empty = r_empty.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((f_empty.severity, f_empty.evidence), (Severity::Warning, Evidence::ByConstruction));

    // 3. Disconnected incomplete body has no effect on the frontier -> Warning/ByConstruction.
    let r_offgraph = validate_bytes(&stored_zip(&[
        ("[Content_Types].xml".to_string(), ct.clone()),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
        ("word/_rels/orphan.xml.rels".to_string(), incomplete_rels),
        ("customXml/item1.xml".to_string(), item.clone()),
    ]));
    let f_offgraph = r_offgraph.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((f_offgraph.severity, f_offgraph.evidence), (Severity::Warning, Evidence::ByConstruction));

    // 4. Retained edges from an incomplete reached `.rels` still establish the role -> Error/ByConstruction.
    let mixed_doc_rels = common::rels_xml(&format!(r#"{unresolved_rel}<Relationship Id="rH" Type="{R_NS}/header" Target="header1.xml"/>"#));
    let header_rels = common::rels_xml(&format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#));
    let r_retained = validate_bytes(&stored_zip(&[
        ("[Content_Types].xml".to_string(), ct.clone()),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), mixed_doc_rels),
        ("word/header1.xml".to_string(), header),
        ("word/_rels/header1.xml.rels".to_string(), header_rels),
        ("customXml/item1.xml".to_string(), item.clone()),
    ]));
    let f_retained = r_retained.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!((f_retained.severity, f_retained.evidence), (Severity::Error, Evidence::ByConstruction));

    // 5. ATTLIST default supplying omitted Type/Target on a reached Relationship is not applied
    //    by the parser, so the role stays unestablished and the grade downgrades.
    let attlist_missing_attrs = format!(
        r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ATTLIST Relationship Type CDATA "{R_NS}/customXml" Target CDATA "../customXml/item1.xml">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rD"/></Relationships>"#
    )
    .into_bytes();
    let r_attlist = validate_bytes(&stored_zip(&[
        ("[Content_Types].xml".to_string(), ct),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), attlist_missing_attrs),
        ("customXml/item1.xml".to_string(), item),
    ]));
    let f_attlist = r_attlist.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml")).unwrap();
    assert_eq!(
        (f_attlist.severity, f_attlist.evidence),
        (Severity::Warning, Evidence::ByConstruction),
        "reached .rels with ATTLIST-defaulted Relationship attrs must downgrade XML-DOCTYPE through XML_DOCTYPE_UNMEASURED: {f_attlist:?}"
    );
}

/// PR #8303 fix round 5 (Astra THIRD-PREDICATE disposition):
/// - Fixture 122 shape (`<!ATTLIST Relationship TargetMode CDATA "External">` / `'External'` with
///   XML whitespace) keeps the exemption and preserves `Warning / ByConstruction`.
/// - Padded NMTOKEN `Target` on a reached non-empty `<Relationships>` leaves the role
///   unestablished and downgrades `XML-DOCTYPE` on `word/item.xml` to `Warning / ByConstruction`,
///   while the explicit unpadded control keeps `Error / ByConstruction`.
/// - The valid empty `<Relationships/>` container control with an unevaluated ATTLIST has no
///   depth-1 `Relationship` destination to lose and preserves `Warning / ByConstruction`.
/// - Non-`"External"` defaults, `#FIXED`, external DTD identifiers, additional declaration kinds,
///   and exhausted classification budgets get no exemption; the unselected item still grades
///   `Warning / ByConstruction` through the matrix fallback.
#[test]
fn cr8303_r2_item2_third_predicate_nmtoken_exemption_and_controls() {
    let ct = common::content_types_xml(&[], &[("/word/item.xml", "application/xml")]);
    let item = br#"<?xml version="1.0"?><!DOCTYPE root [<!ENTITY greeting "hello">]><root/>"#.to_vec();
    let hyperlink_rel = format!(r#"<Relationship Id="rLink" Type="{R_NS}/hyperlink" Target="other.docx"/>"#);
    let rels_with_dtd = |dtd: &str, body: &str| {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>{dtd}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{body}</Relationships>"#
        )
        .into_bytes()
    };
    let run_pkg = |doc_rels: Vec<u8>| {
        validate_bytes(&stored_zip(&[
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), doc_rels),
            ("word/item.xml".to_string(), item.clone()),
        ]))
    };

    // 1. Fixture 122 shape (double-quoted and single-quoted + XML whitespace): Warning/ByConstruction preserved.
    for (label, dtd) in [
        ("fixture122-double-quote", r#"<!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]>"#),
        ("fixture122-single-quote-ws", "<!DOCTYPE Relationships\n[\t<!ATTLIST\r\nRelationship\tTargetMode  CDATA\n'External' >\n]>"),
    ] {
        let report = run_pkg(rels_with_dtd(dtd, &hyperlink_rel));
        let rels_finding = report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/_rels/document.xml.rels"))
            .unwrap_or_else(|| panic!("{label}: expected XML-DOCTYPE on rels part: {report:?}"));
        assert_eq!((rels_finding.severity, rels_finding.evidence), (Severity::Warning, Evidence::ByConstruction), "{label}: {rels_finding:?}");
        let item_finding = report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/item.xml"))
            .unwrap_or_else(|| panic!("{label}: expected XML-DOCTYPE on word/item.xml: {report:?}"));
        assert_eq!((item_finding.severity, item_finding.evidence), (Severity::Warning, Evidence::ByConstruction), "{label}: {item_finding:?}");
    }

    // 2. Deciding regression: padded NMTOKEN Target leaves word/item.xml unestablished, so its
    //    XML-DOCTYPE downgrades to Warning/ByConstruction; unpadded explicit Target keeps
    //    Error/ByConstruction.
    let nmtoken_dtd = r#"<!DOCTYPE Relationships [<!ATTLIST Relationship Target NMTOKEN #IMPLIED>]>"#;
    let padded_rel = format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="  item.xml  "/>"#);
    let unpadded_rel = format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="item.xml"/>"#);

    let r_padded = run_pkg(rels_with_dtd(nmtoken_dtd, &padded_rel));
    let f_padded = r_padded
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/item.xml"))
        .unwrap_or_else(|| panic!("padded NMTOKEN target must downgrade XML-DOCTYPE on word/item.xml: {r_padded:?}"));
    assert_eq!((f_padded.severity, f_padded.evidence), (Severity::Warning, Evidence::ByConstruction), "{f_padded:?}");

    let r_unpadded = run_pkg(rels_with_dtd(nmtoken_dtd, &unpadded_rel));
    let f_unpadded = r_unpadded
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/item.xml"))
        .unwrap_or_else(|| panic!("unpadded NMTOKEN control must keep Error/ByConstruction: {r_unpadded:?}"));
    assert_eq!((f_unpadded.severity, f_unpadded.evidence), (Severity::Error, Evidence::ByConstruction), "{f_unpadded:?}");

    // 3. Empty-container control: valid empty <Relationships/> with unevaluated ATTLIST has no
    //    depth-1 Relationship destination to lose -> keeps Warning/ByConstruction.
    let r_empty_attlist = run_pkg(rels_with_dtd(r#"<!DOCTYPE Relationships [<!ATTLIST Relationships probe CDATA "x">]>"#, ""));
    let f_empty_attlist = r_empty_attlist
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/item.xml"))
        .unwrap_or_else(|| panic!("empty-container control must keep Warning/ByConstruction: {r_empty_attlist:?}"));
    assert_eq!((f_empty_attlist.severity, f_empty_attlist.evidence), (Severity::Warning, Evidence::ByConstruction), "{f_empty_attlist:?}");

    // 4. Non-exemption cases on a non-empty reached rels body: non-"External" default, #FIXED,
    //    external DTD identifier, additional declaration kinds, and exhausted classification budget.
    let ext_rel = format!(r#"<Relationship Id="rExt" Type="{R_NS}/hyperlink" Target="https://example.invalid/" TargetMode="External"/>"#);
    let over_budget_dtd = format!("<!DOCTYPE Relationships [{}]>", r#"<!ATTLIST Relationship TargetMode CDATA "External">"#.repeat(4097));
    let non_exempt_cases: Vec<(&str, String)> = vec![
        ("non-external-default", r#"<!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "Internal">]>"#.into()),
        ("fixed-default", r#"<!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA #FIXED "External">]>"#.into()),
        ("external-system-dtd", r#"<!DOCTYPE Relationships SYSTEM "external.dtd">"#.into()),
        (
            "external-public-plus-subset",
            r#"<!DOCTYPE Relationships PUBLIC "-//W//D//EN" "external.dtd" [<!ATTLIST Relationship TargetMode CDATA "External">]>"#.into(),
        ),
        (
            "extra-element-decl",
            r#"<!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External"><!ELEMENT Relationships ANY>]>"#.into(),
        ),
        ("extra-entity-decl", r#"<!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External"><!ENTITY unused "x">]>"#.into()),
        (
            "extra-attlist-decl",
            r#"<!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External"><!ATTLIST Relationship probe CDATA #IMPLIED>]>"#.into(),
        ),
        (
            "extra-attdef-same-attlist",
            r#"<!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External" Target NMTOKEN #IMPLIED>]>"#.into(),
        ),
        ("exhausted-classification-budget", over_budget_dtd),
    ];

    for (label, dtd) in non_exempt_cases {
        let report = run_pkg(rels_with_dtd(&dtd, &ext_rel));
        // The verdict follows the rels part own matrix grade: the external SYSTEM
        // identifier form is measured adverse for a package rels part (Error -> Fail);
        // every other non-exempt form stays unmeasured (Warning) and the unexamined
        // declarations keep the verdict Incomplete.
        let expected_verdict = if label == "external-system-dtd" { Verdict::Fail } else { Verdict::Incomplete };
        assert_eq!(report.verdict, expected_verdict, "{label}: {report:?}");
        let f = report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/item.xml"))
            .unwrap_or_else(|| panic!("{label}: non-exempt DTD must still grade XML-DOCTYPE on word/item.xml: {report:?}"));
        assert_eq!(
            (f.severity, f.evidence),
            (Severity::Warning, Evidence::ByConstruction),
            "{label}: unselected item downgrades through XML_DOCTYPE_UNMEASURED: {f:?}"
        );
    }
}

/// PR #8303 review 6210005610 finding 1: a mixed- or upper-case `.rels` part for a reachable
/// `customXml` owner containing an `InternalEntity` (or `InternalAttlist`) DOCTYPE must grade
/// `Error / ByConstruction` under the DOCTYPE_CELLS matrix, never `Warning / ByConstruction`.
#[test]
fn cr8303_r3_finding1_mixed_case_custom_xml_owner_rels_doctype_grades_error_by_construction() {
    let ct = common::content_types_xml(&[], &[("/customXml/Item1.xml", "application/xml")]);
    let doc_rels = common::rels_xml(&format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="../customXml/Item1.xml"/>"#));
    let rels_cases = [
        ("mixed-case-entity", "CustomXml/_rels/Item1.xml.rels", r#"<!DOCTYPE Relationships [<!ENTITY greeting "hello">]>"#),
        ("upper-case-entity", "CUSTOMXML/_RELS/ITEM1.XML.RELS", r#"<!DOCTYPE Relationships [<!ENTITY greeting "hello">]>"#),
        ("mixed-case-attlist", "CustomXml/_rels/Item1.xml.rels", r#"<!DOCTYPE Relationships [<!ATTLIST Relationships probe CDATA "x">]>"#),
    ];

    for (label, rels_name, dtd) in rels_cases {
        let rels_body = format!(r#"<?xml version="1.0"?>{dtd}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#)
            .into_bytes();

        let reached = validate_bytes(&stored_zip(&[
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), doc_rels.clone()),
            ("customXml/Item1.xml".to_string(), b"<root/>".to_vec()),
            (rels_name.to_string(), rels_body.clone()),
        ]));
        assert_eq!(reached.verdict, Verdict::Fail, "{label}: expected Fail: {reached:?}");
        let f_reached = reached
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(rels_name))
            .unwrap_or_else(|| panic!("{label}: expected XML-DOCTYPE on {rels_name}: {reached:?}"));
        assert_eq!(
            (f_reached.severity, f_reached.evidence),
            (Severity::Error, Evidence::ByConstruction),
            "{label}: mixed-case customXml owner .rels must grade Error/ByConstruction: {f_reached:?}"
        );

        let unreached = validate_bytes(&stored_zip(&[
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
            ("customXml/Item1.xml".to_string(), b"<root/>".to_vec()),
            (rels_name.to_string(), rels_body),
        ]));
        let f_unreached = unreached
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(rels_name))
            .unwrap_or_else(|| panic!("{label} unreached control: expected XML-DOCTYPE on {rels_name}: {unreached:?}"));
        assert_eq!(
            (f_unreached.severity, f_unreached.evidence),
            (Severity::Warning, Evidence::ByConstruction),
            "{label} unreached control must stay Warning/ByConstruction: {f_unreached:?}"
        );
    }
}

/// PR #8303 review 6210005610 finding 2: when both `_rels/.rels` and `_RELS/.RELS` are present in
/// the examined prefix and name one main, that main stays selected. Under the DOCTYPE_CELLS matrix
/// the main document (or its `.rels`) carrying an `InternalEntity` DOCTYPE keeps its measured
/// `Error / ByConstruction` grade, while an unreached non-main XML part keeps
/// `Warning / ByConstruction`. Empty directory records then pad each arrangement to the entry limit,
/// where the main is still selected, and one past it, where selection is incomplete and the main
/// takes the unmeasured `Warning / ByConstruction` too.
#[test]
fn cr8303_r3_finding2_duplicate_root_variants_in_prefix_downgrade_main_typed_doctype() {
    let ct = common::content_types_xml(&[], &[]);
    let doc_with_doctype = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><!DOCTYPE w:document [<!ENTITY greeting "hello">]><w:document {NS}><w:body><w:p/></w:body></w:document>"#
    )
    .into_bytes();
    let doc_rels_with_doctype =
        br#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ENTITY greeting "hello">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#
            .to_vec();
    let unused_with_doctype = br#"<?xml version="1.0"?><!DOCTYPE root [<!ENTITY greeting "hello">]><root/>"#.to_vec();
    let valid_root = common::package_rels_xml();
    let empty_root = common::rels_xml("");

    for (label, first_root, second_root) in [
        ("lower-valid-upper-empty", ("_rels/.rels", &valid_root), ("_RELS/.RELS", &empty_root)),
        ("upper-empty-lower-valid", ("_RELS/.RELS", &empty_root), ("_rels/.rels", &valid_root)),
        ("both-valid", ("_rels/.rels", &valid_root), ("_RELS/.RELS", &valid_root)),
    ] {
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            (first_root.0.to_string(), first_root.1.clone()),
            (second_root.0.to_string(), second_root.1.clone()),
            ("word/document.xml".to_string(), doc_with_doctype.clone()),
            ("word/_rels/document.xml.rels".to_string(), doc_rels_with_doctype.clone()),
            ("word/unused.xml".to_string(), unused_with_doctype.clone()),
        ];
        for (total, main_severity) in [(entries.len(), Severity::Error), (ENTRY_LIMIT, Severity::Error), (ENTRY_LIMIT + 1, Severity::Warning)] {
            entries.extend((entries.len()..total).map(|i| (format!("d/{i:05}/"), Vec::new())));
            let report = validate_bytes(&stored_zip(&entries));
            // The unreached non-main part is the control: it stays Warning at every size.
            for (part, severity) in
                [("word/document.xml", main_severity), ("word/_rels/document.xml.rels", main_severity), ("word/unused.xml", Severity::Warning)]
            {
                let finding = report
                    .findings
                    .iter()
                    .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part))
                    .unwrap_or_else(|| panic!("{label}, {total} entries: expected XML-DOCTYPE on {part}: {report:?}"));
                assert_eq!(
                    (finding.severity, finding.evidence),
                    (severity, Evidence::ByConstruction),
                    "{label}, {total} entries: {part}: {finding:?}"
                );
            }
        }
    }

    // Single-root control: without duplicate root variants, word/document.xml and its .rels still grade Error/ByConstruction.
    let single = validate_bytes(&stored_zip(&[
        ("[Content_Types].xml".to_string(), ct),
        ("_rels/.rels".to_string(), valid_root),
        ("word/document.xml".to_string(), doc_with_doctype),
        ("word/_rels/document.xml.rels".to_string(), doc_rels_with_doctype),
    ]));
    for part in ["word/document.xml", "word/_rels/document.xml.rels"] {
        let f_single = single
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part))
            .unwrap_or_else(|| panic!("single-root control: expected XML-DOCTYPE on {part}: {single:?}"));
        assert_eq!((f_single.severity, f_single.evidence), (Severity::Error, Evidence::ByConstruction), "{part}: {f_single:?}");
    }
}

/// PR #8303 round-2 review (Astra finding 2): `_rels/.rels` case variants that agree on one main
/// keep it selected, so that main and its `.rels` sidecar keep their measured DOCTYPE_CELLS grade
/// (`Error / ByConstruction`). Every other main-typed part and sidecar downgrades through
/// XML_DOCTYPE_UNMEASURED (`Warning / ByConstruction`): candidates of variants naming different
/// mains, main-typed parts absent from every root's targets (`word/secondary.xml`), and parts under
/// genuinely evidence-missing roots (reader-collapsed duplicate, malformed/edge-incomplete or
/// truncated root variant) alike.
#[test]
fn cr8303_r4_finding2_complete_duplicate_roots_downgrade_all_main_typed_doctypes() {
    let ct = common::content_types_xml(&[], &[("/word/secondary.xml", common::CT_MAIN), ("/word/alt.xml", common::CT_MAIN)]);
    let doc_rels_with_entity =
        br#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ENTITY greeting "hello">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#
            .to_vec();
    let valid_root = common::package_rels_xml();
    let alt_root = common::rels_xml(&format!(r#"<Relationship Id="rId1" Type="{R_NS}/officeDocument" Target="word/ALT.xml"/>"#));

    let doctype_forms = [
        ("InternalEntity", r#"<!DOCTYPE w:document [<!ENTITY greeting "hello">]>"#),
        ("InternalAttlist", r#"<!DOCTYPE w:document [<!ATTLIST w:document probe CDATA "x">]>"#),
        ("ExternalOnly", r#"<!DOCTYPE w:document SYSTEM "http://example.invalid/doc.dtd">"#),
    ];

    // 1. Astra's counterexample: both `_rels/.rels` case variants fully examined and both target
    //    `word/document.xml`; the selected `word/document.xml` and its `.rels` grade
    //    Error/ByConstruction, while the unselected main-typed `word/secondary.xml` and its `.rels`
    //    downgrade to Warning/ByConstruction, all with no per-part coverage notes.
    for (form_label, dtd) in doctype_forms {
        let xml_with_dtd =
            format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>{dtd}<w:document {NS}><w:body><w:p/></w:body></w:document>"#)
                .into_bytes();
        let report = validate_bytes(&stored_zip(&[
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), valid_root.clone()),
            ("_RELS/.RELS".to_string(), valid_root.clone()),
            ("word/document.xml".to_string(), xml_with_dtd.clone()),
            ("word/_rels/document.xml.rels".to_string(), doc_rels_with_entity.clone()),
            ("word/secondary.xml".to_string(), xml_with_dtd),
            ("word/_rels/secondary.xml.rels".to_string(), doc_rels_with_entity.clone()),
        ]));

        // The selected main and its .rels keep their measured grade.
        for candidate in ["word/document.xml", "word/_rels/document.xml.rels"] {
            let finding = report
                .findings
                .iter()
                .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(candidate))
                .unwrap_or_else(|| panic!("{form_label}: expected XML-DOCTYPE on candidate {candidate}: {report:?}"));
            assert_eq!(
                (finding.severity, finding.evidence),
                (Severity::Error, Evidence::ByConstruction),
                "{form_label}: selected main {candidate} must keep its measured grade: {finding:?}"
            );
            assert!(
                !report.coverage_notes.iter().any(|n| n.contains("XML-DOCTYPE") && n.contains(candidate)),
                "{form_label}: candidate {candidate} must not emit a per-part XML-DOCTYPE note: {:?}",
                report.coverage_notes
            );
        }

        // Unselected main-typed part and its .rels retain Warning/ByConstruction with no withholding notes.
        for non_candidate in ["word/secondary.xml", "word/_rels/secondary.xml.rels"] {
            let finding = report
                .findings
                .iter()
                .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(non_candidate))
                .unwrap_or_else(|| panic!("{form_label}: expected XML-DOCTYPE Warning on {non_candidate}: {report:?}"));
            assert_eq!(
                (finding.severity, finding.evidence),
                (Severity::Warning, Evidence::ByConstruction),
                "{form_label}: non-candidate {non_candidate} must retain Warning/ByConstruction: {finding:?}"
            );
            assert!(
                !report.coverage_notes.iter().any(|n| n.contains("XML-DOCTYPE") && n.contains(non_candidate)),
                "{form_label}: non-candidate {non_candidate} must not emit XML-DOCTYPE withholding note: {:?}",
                report.coverage_notes
            );
        }
    }

    // 2. Union across examined root variants (case-insensitive): `_rels/.rels` targets
    //    `word/document.xml` and `_RELS/.RELS` targets `word/ALT.xml`. Both candidates and their
    //    `.rels` withhold; `word/secondary.xml` and its `.rels` retain Warning/ByConstruction.
    let entity_doc = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><!DOCTYPE w:document [<!ENTITY greeting "hello">]><w:document {NS}><w:body><w:p/></w:body></w:document>"#
    )
    .into_bytes();
    let union_report = validate_bytes(&stored_zip(&[
        ("[Content_Types].xml".to_string(), ct.clone()),
        ("_rels/.rels".to_string(), valid_root.clone()),
        ("_RELS/.RELS".to_string(), alt_root),
        ("word/document.xml".to_string(), entity_doc.clone()),
        ("word/_rels/document.xml.rels".to_string(), doc_rels_with_entity.clone()),
        ("word/alt.xml".to_string(), entity_doc.clone()),
        ("word/_rels/alt.xml.rels".to_string(), doc_rels_with_entity.clone()),
        ("word/secondary.xml".to_string(), entity_doc.clone()),
        ("word/_rels/secondary.xml.rels".to_string(), doc_rels_with_entity.clone()),
    ]));
    for candidate in ["word/document.xml", "word/_rels/document.xml.rels", "word/alt.xml", "word/_rels/alt.xml.rels"] {
        let finding = union_report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(candidate))
            .unwrap_or_else(|| panic!("union: expected downgraded XML-DOCTYPE on candidate {candidate}: {union_report:?}"));
        assert_eq!(
            (finding.severity, finding.evidence),
            (Severity::Warning, Evidence::ByConstruction),
            "union: candidate {candidate} must downgrade through XML_DOCTYPE_UNMEASURED: {finding:?}"
        );
        assert!(
            !union_report.coverage_notes.iter().any(|n| n.contains("XML-DOCTYPE") && n.contains(candidate)),
            "union: candidate {candidate} must not emit a per-part XML-DOCTYPE note: {:?}",
            union_report.coverage_notes
        );
    }
    for non_candidate in ["word/secondary.xml", "word/_rels/secondary.xml.rels"] {
        let finding = union_report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(non_candidate))
            .unwrap_or_else(|| panic!("union: expected Warning on {non_candidate}: {union_report:?}"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction), "{non_candidate}: {finding:?}");
        assert!(
            !union_report.coverage_notes.iter().any(|n| n.contains("XML-DOCTYPE") && n.contains(non_candidate)),
            "union: unexpected withholding note for {non_candidate}: {:?}",
            union_report.coverage_notes
        );
    }

    // 3. Evidence-missing controls: the downgrade is type-wide, covering `word/secondary.xml`
    //    carrying ExternalOnly and its `.rels` as well.
    let external_doc = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><!DOCTYPE w:document SYSTEM "http://example.invalid/doc.dtd"><w:document {NS}><w:body><w:p/></w:body></w:document>"#
    )
    .into_bytes();

    // 3a. Reader-collapsed exact-name duplicate `_rels/.rels` (a body may be hidden).
    let collapsed_zip = common::replace_all(
        &stored_zip(&[
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), valid_root.clone()),
            ("_rels/.xels".to_string(), valid_root.clone()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/secondary.xml".to_string(), external_doc.clone()),
            ("word/_rels/secondary.xml.rels".to_string(), doc_rels_with_entity.clone()),
        ]),
        b"_rels/.xels",
        b"_rels/.rels",
    );
    let collapsed = validate_bytes(&collapsed_zip);
    for part in ["word/secondary.xml", "word/_rels/secondary.xml.rels"] {
        let finding = collapsed
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part))
            .unwrap_or_else(|| panic!("collapsed root must downgrade {part} type-wide: {collapsed:?}"));
        assert_eq!(
            (finding.severity, finding.evidence),
            (Severity::Warning, Evidence::ByConstruction),
            "collapsed root: {part} must downgrade through XML_DOCTYPE_UNMEASURED: {finding:?}"
        );
    }

    // 3b. Malformed (edge-incomplete) second root variant `_RELS/.RELS`.
    let malformed_second_root = br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#.to_vec();
    let malformed_dup = validate_bytes(&stored_zip(&[
        ("[Content_Types].xml".to_string(), ct.clone()),
        ("_rels/.rels".to_string(), valid_root.clone()),
        ("_RELS/.RELS".to_string(), malformed_second_root),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/secondary.xml".to_string(), external_doc.clone()),
        ("word/_rels/secondary.xml.rels".to_string(), doc_rels_with_entity.clone()),
    ]));
    for part in ["word/secondary.xml", "word/_rels/secondary.xml.rels"] {
        let finding = malformed_dup
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part))
            .unwrap_or_else(|| panic!("malformed second root variant must downgrade {part} type-wide: {malformed_dup:?}"));
        assert_eq!(
            (finding.severity, finding.evidence),
            (Severity::Warning, Evidence::ByConstruction),
            "malformed second root variant: {part} must downgrade through XML_DOCTYPE_UNMEASURED: {finding:?}"
        );
    }

    // 3c. Truncated second root variant (> ENTRY_LIMIT relationships).
    let mut many_rels = String::new();
    for i in 0..=ENTRY_LIMIT {
        many_rels.push_str(&format!(r#"<Relationship Id="r{i}" Type="{R_NS}/hyperlink" Target="https://example.invalid" TargetMode="External"/>"#));
    }
    let truncated_second_root = common::rels_xml(&many_rels);
    let truncated_dup = validate_bytes(&stored_zip(&[
        ("[Content_Types].xml".to_string(), ct),
        ("_rels/.rels".to_string(), valid_root),
        ("_RELS/.RELS".to_string(), truncated_second_root),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/secondary.xml".to_string(), external_doc),
        ("word/_rels/secondary.xml.rels".to_string(), doc_rels_with_entity),
    ]));
    for part in ["word/secondary.xml", "word/_rels/secondary.xml.rels"] {
        let finding = truncated_dup
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part))
            .unwrap_or_else(|| panic!("truncated second root variant must downgrade {part} type-wide: {truncated_dup:?}"));
        assert_eq!(
            (finding.severity, finding.evidence),
            (Severity::Warning, Evidence::ByConstruction),
            "truncated second root variant: {part} must downgrade through XML_DOCTYPE_UNMEASURED: {finding:?}"
        );
    }
}

/// PR #8303 round-3 review (Astra finding 1): `_rels/.rels` and `/_rels/.rels` are distinct ZIP
/// reader keys whose bodies are both read and parsed. When no exact reader-key duplicate or body
/// suffix hides a root record, `word/secondary.xml` (unselected main-typed) must warn in all three
/// ordinary DOCTYPE forms and its `.rels` must warn for internal entity and ATTLIST (plus external),
/// in both the uncapped and capped-directory variants, while candidate targets (`word/document.xml`
/// and `word/alt.xml`) keep candidate-scoped withholding. An exact-name duplicate alongside the
/// slash variants really can hide a body and must retain type-wide withholding.
#[test]
fn cr8303_r5_finding1_complete_slash_variant_roots_downgrade_main_typed_doctypes() {
    let ct = common::content_types_xml(
        &[("bin", "application/octet-stream")],
        &[("/word/alt.xml", common::CT_MAIN), ("/word/secondary.xml", common::CT_MAIN)],
    );
    let root_doc = common::package_rels_xml();
    let root_alt = common::rels_xml(&format!(r#"<Relationship Id="rId1" Type="{R_NS}/officeDocument" Target="word/alt.xml"/>"#));

    let ordinary_forms = [
        ("InternalEntity", r#"<!DOCTYPE w:document [<!ENTITY greeting "hello">]>"#),
        ("InternalAttlist", r#"<!DOCTYPE w:document [<!ATTLIST w:document probe CDATA "x">]>"#),
        ("ExternalOnly", r#"<!DOCTYPE w:document SYSTEM "http://example.invalid/doc.dtd">"#),
    ];
    let rels_forms = [
        ("rels-InternalEntity", r#"<!DOCTYPE Relationships [<!ENTITY greeting "hello">]>"#, true),
        ("rels-InternalAttlist", r#"<!DOCTYPE Relationships [<!ATTLIST Relationships probe CDATA "x">]>"#, false),
        ("rels-ExternalOnly", r#"<!DOCTYPE Relationships SYSTEM "http://example.invalid/rels.dtd">"#, false),
    ];
    let make_doc = |dtd: &str| {
        format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>{dtd}<w:document {NS}><w:body><w:p/></w:body></w:document>"#).into_bytes()
    };
    let make_rels_dtd = |dtd: &str| {
        format!(r#"<?xml version="1.0"?>{dtd}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#).into_bytes()
    };

    let assert_warns = |report: &wordcraft_validate::Report, label: &str, part: &str| {
        let finding = report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part))
            .unwrap_or_else(|| panic!("{label}: expected XML-DOCTYPE Warning on {part}: {report:?}"));
        assert_eq!(
            (finding.severity, finding.evidence),
            (Severity::Warning, Evidence::ByConstruction),
            "{label}: {part} must warn by construction: {finding:?}"
        );
        assert!(
            !report.coverage_notes.iter().any(|n| n.contains("XML-DOCTYPE") && n.contains(part)),
            "{label}: unexpected XML-DOCTYPE withholding note for {part}: {:?}",
            report.coverage_notes
        );
    };
    let assert_downgrades = |report: &wordcraft_validate::Report, label: &str, part: &str| {
        let finding = report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part))
            .unwrap_or_else(|| panic!("{label}: expected downgraded XML-DOCTYPE on {part}: {report:?}"));
        assert_eq!(
            (finding.severity, finding.evidence),
            (Severity::Warning, Evidence::ByConstruction),
            "{label}: {part} must downgrade through XML_DOCTYPE_UNMEASURED: {finding:?}"
        );
        assert!(
            !report.coverage_notes.iter().any(|n| n.contains("XML-DOCTYPE") && n.contains(part)),
            "{label}: unexpected per-part XML-DOCTYPE note for {part}: {:?}",
            report.coverage_notes
        );
    };

    // 1. Uncapped slash variants: `_rels/.rels` -> `word/document.xml`, `/_rels/.rels` -> `word/alt.xml`.
    for ((ord_label, ord_dtd), (rels_label, rels_dtd, candidate_rels_withheld)) in ordinary_forms.into_iter().zip(rels_forms) {
        let doc_bytes = make_doc(ord_dtd);
        let rels_bytes = make_rels_dtd(rels_dtd);
        let zip_bytes = common::replace_all(
            &stored_zip(&[
                ("[Content_Types].xml".to_string(), ct.clone()),
                ("_rels/.rels".to_string(), root_doc.clone()),
                ("X_rels/.rels".to_string(), root_alt.clone()),
                ("word/document.xml".to_string(), doc_bytes.clone()),
                ("word/_rels/document.xml.rels".to_string(), rels_bytes.clone()),
                ("word/alt.xml".to_string(), doc_bytes.clone()),
                ("word/_rels/alt.xml.rels".to_string(), rels_bytes.clone()),
                ("word/secondary.xml".to_string(), doc_bytes),
                ("word/_rels/secondary.xml.rels".to_string(), rels_bytes),
            ]),
            b"X_rels/.rels",
            b"/_rels/.rels",
        );
        let report = validate_bytes(&zip_bytes);

        // Candidates downgrade in all three ordinary forms, as do candidate `.rels`.
        for cand in ["word/document.xml", "word/alt.xml"] {
            assert_downgrades(&report, ord_label, cand);
        }
        for cand_rels in ["word/_rels/document.xml.rels", "word/_rels/alt.xml.rels"] {
            if candidate_rels_withheld {
                assert_downgrades(&report, rels_label, cand_rels);
            } else {
                assert_warns(&report, rels_label, cand_rels);
            }
        }
        // Unselected main-typed part and its `.rels` warn across all forms.
        assert_warns(&report, ord_label, "word/secondary.xml");
        assert_warns(&report, rels_label, "word/_rels/secondary.xml.rels");
    }

    // 2a. Capped-directory variant (20,001 unique entries; both slash roots in prefix, filler at 20,001).
    for (ord_label, ord_dtd) in ordinary_forms {
        let doc_bytes = make_doc(ord_dtd);
        let sec_rels = make_rels_dtd(if ord_label == "InternalAttlist" {
            r#"<!DOCTYPE Relationships [<!ATTLIST Relationships probe CDATA "x">]>"#
        } else {
            r#"<!DOCTYPE Relationships [<!ENTITY greeting "hello">]>"#
        });
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), root_doc.clone()),
            ("X_rels/.rels".to_string(), root_alt.clone()),
            ("word/document.xml".to_string(), doc_bytes.clone()),
            ("word/alt.xml".to_string(), doc_bytes.clone()),
            ("word/secondary.xml".to_string(), doc_bytes),
            ("word/_rels/secondary.xml.rels".to_string(), sec_rels),
        ];
        let fillers = ENTRY_LIMIT + 1 - entries.len();
        push_bin_fillers(&mut entries, fillers);
        let zip_bytes = common::replace_all(&stored_zip(&entries), b"X_rels/.rels", b"/_rels/.rels");
        let report = validate_bytes(&zip_bytes);

        for cand in ["word/document.xml", "word/alt.xml"] {
            assert_downgrades(&report, &format!("capped-unique/{ord_label}"), cand);
        }
        assert_warns(&report, &format!("capped-unique/{ord_label}"), "word/secondary.xml");
        assert_warns(&report, &format!("capped-unique/{ord_label}"), "word/_rels/secondary.xml.rels");
    }

    // 2b. Capped-directory variant where `/_rels/.rels` is record 20,001 in raw CD (past the raw prefix)
    //     while an unrelated prefix duplicate collapses unique count to 20,000 so both root bodies are loaded.
    {
        let doc_bytes = make_doc(r#"<!DOCTYPE w:document SYSTEM "http://example.invalid/doc.dtd">"#);
        let sec_rels_attlist = make_rels_dtd(r#"<!DOCTYPE Relationships [<!ATTLIST Relationships probe CDATA "x">]>"#);
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), root_doc.clone()),
            ("word/document.xml".to_string(), doc_bytes.clone()),
            ("word/alt.xml".to_string(), doc_bytes.clone()),
            ("word/secondary.xml".to_string(), doc_bytes),
            ("word/_rels/secondary.xml.rels".to_string(), sec_rels_attlist),
            ("pad/first.bin".to_string(), Vec::new()),
            ("pad/other.bin".to_string(), Vec::new()),
        ];
        let fillers = ENTRY_LIMIT - entries.len();
        push_bin_fillers(&mut entries, fillers);
        entries.push(("X_rels/.rels".to_string(), root_alt.clone()));
        let zip_bytes =
            common::replace_all(&common::replace_all(&stored_zip(&entries), b"pad/other.bin", b"pad/first.bin"), b"X_rels/.rels", b"/_rels/.rels");
        let report = validate_bytes(&zip_bytes);

        for cand in ["word/document.xml", "word/alt.xml"] {
            assert_downgrades(&report, "capped-loaded-slash", cand);
        }
        assert_warns(&report, "capped-loaded-slash", "word/secondary.xml");
        assert_warns(&report, "capped-loaded-slash", "word/_rels/secondary.xml.rels");
    }

    // 3. Controls: an exact-name duplicate alongside the slash variants can hide a body and must
    //    keep type-wide withholding (ordinary all three + rels entity & ATTLIST withheld; rels external warns).
    for (ctrl_label, placeholder, dup_target) in
        [("exact-dup-unslashed", "_rels/.xels", b"_rels/.rels" as &[u8]), ("exact-dup-slashed", "Y_rels/.rels", b"/_rels/.rels" as &[u8])]
    {
        for ((ord_label, ord_dtd), (rels_label, rels_dtd, _)) in ordinary_forms.into_iter().zip(rels_forms) {
            let doc_bytes = make_doc(ord_dtd);
            let rels_bytes = make_rels_dtd(rels_dtd);
            let zip_bytes = common::replace_all(
                &common::replace_all(
                    &stored_zip(&[
                        ("[Content_Types].xml".to_string(), ct.clone()),
                        ("_rels/.rels".to_string(), root_doc.clone()),
                        (placeholder.to_string(), root_doc.clone()),
                        ("X_rels/.rels".to_string(), root_alt.clone()),
                        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
                        ("word/alt.xml".to_string(), common::document_xml("<w:p/>")),
                        ("word/secondary.xml".to_string(), doc_bytes),
                        ("word/_rels/secondary.xml.rels".to_string(), rels_bytes),
                    ]),
                    b"X_rels/.rels",
                    b"/_rels/.rels",
                ),
                placeholder.as_bytes(),
                dup_target,
            );
            let report = validate_bytes(&zip_bytes);
            assert_downgrades(&report, &format!("{ctrl_label}/{ord_label}"), "word/secondary.xml");
            if rels_label == "rels-ExternalOnly" {
                assert_warns(&report, &format!("{ctrl_label}/{rels_label}"), "word/_rels/secondary.xml.rels");
            } else {
                assert_downgrades(&report, &format!("{ctrl_label}/{rels_label}"), "word/_rels/secondary.xml.rels");
            }
        }
    }

    // 3c. Capped-directory control: exact-name duplicate `_rels/.rels` in raw suffix alongside slash variants.
    {
        let doc_bytes = make_doc(r#"<!DOCTYPE w:document SYSTEM "http://example.invalid/doc.dtd">"#);
        let rels_attlist = make_rels_dtd(r#"<!DOCTYPE Relationships [<!ATTLIST Relationships probe CDATA "x">]>"#);
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct),
            ("_rels/.rels".to_string(), root_doc.clone()),
            ("X_rels/.rels".to_string(), root_alt),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/alt.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/secondary.xml".to_string(), doc_bytes),
            ("word/_rels/secondary.xml.rels".to_string(), rels_attlist),
        ];
        let fillers = ENTRY_LIMIT - entries.len();
        push_bin_fillers(&mut entries, fillers);
        entries.push(("_rels/.xels".to_string(), root_doc));
        let zip_bytes =
            common::replace_all(&common::replace_all(&stored_zip(&entries), b"X_rels/.rels", b"/_rels/.rels"), b"_rels/.xels", b"_rels/.rels");
        let report = validate_bytes(&zip_bytes);
        assert_downgrades(&report, "capped-exact-dup-suffix", "word/secondary.xml");
        assert_downgrades(&report, "capped-exact-dup-suffix", "word/_rels/secondary.xml.rels");
    }
}

/// PR #8303 round-3 review (Astra finding 2): with two fully examined root case variants where the
/// second names `word/alt.xml` in an unprefixed `<Relationship>` with no explicit `TargetMode`
/// under `<!ATTLIST Relationship TargetMode CDATA "External">`, the effective mode is external, so
/// `word/alt.xml` must not enter `duplicate_root_main_candidates` and must warn across all three
/// ordinary DOCTYPE forms plus its sidecar's internal-entity form. Explicit `TargetMode="Internal"`
/// (and prefixed `<r:Relationship>`, which does not match `<!ATTLIST Relationship ...>`) remain
/// candidates and downgrade through XML_DOCTYPE_UNMEASURED; explicit `TargetMode="External"` warns; unrelated `word/secondary.xml`
/// keeps warning throughout.
#[test]
fn cr8303_r5_finding2_dtd_defaulted_external_relationship_not_main_candidate() {
    let ct = common::content_types_xml(&[], &[("/word/alt.xml", common::CT_MAIN), ("/word/secondary.xml", common::CT_MAIN)]);
    let root_doc = common::package_rels_xml();
    let dtd_double = r#"<!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]>"#;
    let dtd_single = "<!DOCTYPE Relationships\n[\t<!ATTLIST\r\nRelationship\tTargetMode  CDATA\n'External' >\n]>";

    let ordinary_forms = [
        ("InternalEntity", r#"<!DOCTYPE w:document [<!ENTITY greeting "hello">]>"#),
        ("InternalAttlist", r#"<!DOCTYPE w:document [<!ATTLIST w:document probe CDATA "x">]>"#),
        ("ExternalOnly", r#"<!DOCTYPE w:document SYSTEM "http://example.invalid/doc.dtd">"#),
    ];
    let make_doc = |dtd: &str| {
        format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>{dtd}<w:document {NS}><w:body><w:p/></w:body></w:document>"#).into_bytes()
    };
    let rels_entity =
        br#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ENTITY greeting "hello">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#
            .to_vec();
    let make_root_with_dtd = |dtd: &str, body: &str| {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>{dtd}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{body}</Relationships>"#
        )
        .into_bytes()
    };

    let assert_warns = |report: &wordcraft_validate::Report, label: &str, part: &str| {
        let finding = report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part))
            .unwrap_or_else(|| panic!("{label}: expected XML-DOCTYPE Warning on {part}: {report:?}"));
        assert_eq!(
            (finding.severity, finding.evidence),
            (Severity::Warning, Evidence::ByConstruction),
            "{label}: {part} must warn by construction: {finding:?}"
        );
        assert!(
            !report.coverage_notes.iter().any(|n| n.contains("XML-DOCTYPE") && n.contains(part)),
            "{label}: unexpected XML-DOCTYPE withholding note for {part}: {:?}",
            report.coverage_notes
        );
    };
    let assert_downgrades = |report: &wordcraft_validate::Report, label: &str, part: &str| {
        let finding = report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part))
            .unwrap_or_else(|| panic!("{label}: expected downgraded XML-DOCTYPE on {part}: {report:?}"));
        assert_eq!(
            (finding.severity, finding.evidence),
            (Severity::Warning, Evidence::ByConstruction),
            "{label}: {part} must downgrade through XML_DOCTYPE_UNMEASURED: {finding:?}"
        );
        assert!(
            !report.coverage_notes.iter().any(|n| n.contains("XML-DOCTYPE") && n.contains(part)),
            "{label}: unexpected per-part XML-DOCTYPE note for {part}: {:?}",
            report.coverage_notes
        );
    };

    let run = |second_root: Vec<u8>, ord_dtd: &str| {
        let doc_bytes = make_doc(ord_dtd);
        validate_bytes(&stored_zip(&[
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), root_doc.clone()),
            ("_RELS/.RELS".to_string(), second_root),
            ("word/document.xml".to_string(), doc_bytes.clone()),
            ("word/_rels/document.xml.rels".to_string(), rels_entity.clone()),
            ("word/alt.xml".to_string(), doc_bytes.clone()),
            ("word/_rels/alt.xml.rels".to_string(), rels_entity.clone()),
            ("word/secondary.xml".to_string(), doc_bytes),
            ("word/_rels/secondary.xml.rels".to_string(), rels_entity.clone()),
        ]))
    };

    let omitted_mode_rel = format!(r#"<Relationship Id="rId1" Type="{R_NS}/officeDocument" Target="word/alt.xml"/>"#);
    let explicit_ext_rel = format!(r#"<Relationship Id="rId1" Type="{R_NS}/officeDocument" Target="word/alt.xml" TargetMode="External"/>"#);
    let explicit_int_rel = format!(r#"<Relationship Id="rId1" Type="{R_NS}/officeDocument" Target="word/alt.xml" TargetMode="Internal"/>"#);
    let prefixed_root = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>{dtd_double}<r:Relationships xmlns:r="http://schemas.openxmlformats.org/package/2006/relationships"><r:Relationship Id="rId1" Type="{R_NS}/officeDocument" Target="word/alt.xml"/></r:Relationships>"#
    )
    .into_bytes();

    // 1. Finding-2 construction (double-quoted and single-quoted DTD defaults): `word/alt.xml` is
    //    effectively external and warns across all three ordinary forms + sidecar internal-entity.
    for (dtd_label, dtd) in [("dtd-default-double", dtd_double), ("dtd-default-single", dtd_single)] {
        let second_root = make_root_with_dtd(dtd, &omitted_mode_rel);
        for (ord_label, ord_dtd) in ordinary_forms {
            let label = format!("{dtd_label}/{ord_label}");
            let report = run(second_root.clone(), ord_dtd);
            assert_downgrades(&report, &label, "word/document.xml");
            assert_downgrades(&report, &label, "word/_rels/document.xml.rels");
            assert_warns(&report, &label, "word/alt.xml");
            assert_warns(&report, &label, "word/_rels/alt.xml.rels");
            assert_warns(&report, &label, "word/secondary.xml");
            assert_warns(&report, &label, "word/_rels/secondary.xml.rels");
        }
    }

    // 2. Explicit TargetMode="External" control (under the same DTD): warns in all four cases.
    let explicit_ext_root = make_root_with_dtd(dtd_double, &explicit_ext_rel);
    for (ord_label, ord_dtd) in ordinary_forms {
        let label = format!("explicit-external/{ord_label}");
        let report = run(explicit_ext_root.clone(), ord_dtd);
        assert_downgrades(&report, &label, "word/document.xml");
        assert_downgrades(&report, &label, "word/_rels/document.xml.rels");
        assert_warns(&report, &label, "word/alt.xml");
        assert_warns(&report, &label, "word/_rels/alt.xml.rels");
        assert_warns(&report, &label, "word/secondary.xml");
    }

    // 3. Explicit TargetMode="Internal" control (under the same DTD): overrides default -> stays a candidate.
    let explicit_int_root = make_root_with_dtd(dtd_double, &explicit_int_rel);
    for (ord_label, ord_dtd) in ordinary_forms {
        let label = format!("explicit-internal/{ord_label}");
        let report = run(explicit_int_root.clone(), ord_dtd);
        assert_downgrades(&report, &label, "word/document.xml");
        assert_downgrades(&report, &label, "word/_rels/document.xml.rels");
        assert_downgrades(&report, &label, "word/alt.xml");
        assert_downgrades(&report, &label, "word/_rels/alt.xml.rels");
        assert_warns(&report, &label, "word/secondary.xml");
        assert_warns(&report, &label, "word/_rels/secondary.xml.rels");
    }

    // 4. Prefixed `<r:Relationship>` control (under the same DTD, no explicit TargetMode):
    //    `<!ATTLIST Relationship ...>` matches only unprefixed `Relationship`, so `<r:Relationship>`
    //    stays internal (candidate) and withholds, while unrelated `word/secondary.xml` warns.
    for (ord_label, ord_dtd) in ordinary_forms {
        let label = format!("prefixed-relationship/{ord_label}");
        let report = run(prefixed_root.clone(), ord_dtd);
        assert_downgrades(&report, &label, "word/document.xml");
        assert_downgrades(&report, &label, "word/alt.xml");
        assert_downgrades(&report, &label, "word/_rels/alt.xml.rels");
        assert_warns(&report, &label, "word/secondary.xml");
        assert_warns(&report, &label, "word/_rels/secondary.xml.rels");
    }
}

/// Astra delta review of the merged head (High): a customXml relationship whose TargetMode
/// defaults to External through a DTD ATTLIST default is effectively external, so it must not
/// select the local item into the DOCTYPE matrix. Explicit Internal errors on the item and its
/// sidecar; explicit External warns on both; the DTD-defaulted mode must match explicit External.
#[test]
fn cr8303_astra_high_dtd_defaulted_external_custom_xml_link_does_not_select_item() {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/word/item.xml", "application/xml")]);
    let item = br#"<?xml version="1.0"?><!DOCTYPE root [<!ENTITY greeting "hello">]><root/>"#.to_vec();
    let sidecar =
        br#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ENTITY greeting "hello">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#
            .to_vec();
    let rel = |mode: &str| format!(r#"<Relationship Id="c" Type="{R_NS}/customXml" Target="item.xml"{mode}/>"#);
    let modes: [(&str, Vec<u8>, (Severity, Evidence)); 3] = [
        (
            "explicit-internal",
            common::rels_xml(&rel(r#" TargetMode="Internal""#)),
            (Severity::Error, Evidence::ByConstruction),
        ),
        (
            "explicit-external",
            common::rels_xml(&rel(r#" TargetMode="External""#)),
            (Severity::Warning, Evidence::ByConstruction),
        ),
        (
            "dtd-defaulted-external",
            format!(
                r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{}</Relationships>"#,
                rel("")
            )
            .into_bytes(),
            (Severity::Warning, Evidence::ByConstruction),
        ),
    ];
    for (label, doc_rels, grade) in modes {
        let entries = vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), doc_rels),
            ("word/item.xml".to_string(), item.clone()),
            ("word/_rels/item.xml.rels".to_string(), sidecar.clone()),
        ];
        let report = validate_bytes(&stored_zip(&entries));
        for part in ["word/item.xml", "word/_rels/item.xml.rels"] {
            let finding = report
                .findings
                .iter()
                .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part))
                .unwrap_or_else(|| panic!("{label}: expected XML-DOCTYPE finding on {part}: {report:?}"));
            assert_eq!((finding.severity, finding.evidence), grade, "{label}: {part}: {finding:?}");
        }
    }
}

/// Astra delta review of the merged head (High, second variant): the same effectively-external
/// filter governs aFChunk target collection. An XHTML part carrying a PUBLIC DOCTYPE is graded
/// through the XhtmlAltChunk cell (Warning) only when an effectively internal aFChunk link
/// selects it; with the aFChunk link external — explicitly or by DTD default — selection falls
/// to the explicitly internal customXml link and the CustomXmlItem cell grades Error.
#[test]
fn cr8303_astra_high_dtd_defaulted_external_afchunk_link_does_not_select_xhtml() {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/word/altchunk.html", "application/xhtml+xml")]);
    let xhtml =
        br#"<?xml version="1.0"?><!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Strict//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd"><html xmlns="http://www.w3.org/1999/xhtml"><body/></html>"#
            .to_vec();
    let custom_xml_rel = format!(r#"<Relationship Id="cx" Type="{R_NS}/customXml" Target="altchunk.html" TargetMode="Internal"/>"#);
    let af_rel = |mode: &str| format!(r#"<Relationship Id="af" Type="{R_NS}/aFChunk" Target="altchunk.html"{mode}/>"#);
    let modes: [(&str, Vec<u8>, (Severity, Evidence)); 3] = [
        (
            "explicit-internal",
            common::rels_xml(&format!("{}{}", custom_xml_rel, af_rel(r#" TargetMode="Internal""#))),
            (Severity::Warning, Evidence::ByConstruction),
        ),
        (
            "explicit-external",
            common::rels_xml(&format!("{}{}", custom_xml_rel, af_rel(r#" TargetMode="External""#))),
            (Severity::Error, Evidence::ByConstruction),
        ),
        (
            "dtd-defaulted-external",
            format!(
                r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{}{}</Relationships>"#,
                custom_xml_rel,
                af_rel("")
            )
            .into_bytes(),
            (Severity::Error, Evidence::ByConstruction),
        ),
    ];
    for (label, doc_rels, grade) in modes {
        let entries = vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), doc_rels),
            ("word/altchunk.html".to_string(), xhtml.clone()),
        ];
        let report = validate_bytes(&stored_zip(&entries));
        let finding = report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/altchunk.html"))
            .unwrap_or_else(|| panic!("{label}: expected XML-DOCTYPE finding on word/altchunk.html: {report:?}"));
        assert_eq!((finding.severity, finding.evidence), grade, "{label}: {finding:?}");
    }
}

/// Astra fix-round-2 review (High): crossing the per-part relationship limit must not erase the
/// DTD-defaulted mode evidence of retained declarations. At 20,000 relationships in the main
/// part's `.rels` the defaulted customXml link grades Warning (as explicit External); at 20,001
/// the cap is crossed by a later padding declaration and the retained selector must STILL grade
/// Warning — before the fix, `parse_rels` erased every retained `dtd_defaulted_external` flag
/// once the cap poisoned edge completeness, flipping item and sidecar to Error.
#[test]
fn cr8303_fix2_relationship_limit_preserves_dtd_defaulted_external_mode() {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/word/item.xml", "application/xml")]);
    let item = br#"<?xml version="1.0"?><!DOCTYPE root [<!ENTITY greeting "hello">]><root/>"#.to_vec();
    let sidecar =
        br#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ENTITY greeting "hello">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#
            .to_vec();
    // Padding declarations: distinct IDs, an unrecognized type, HTTPS targets, explicit External.
    // Only their count changes between runs; the ZIP entry count stays at six.
    let doc_rels = |selector_mode: &str, pads: usize| {
        let mut body = format!(r#"<Relationship Id="c" Type="{R_NS}/customXml" Target="item.xml"{selector_mode}/>"#);
        for i in 0..pads {
            body.push_str(&format!(r#"<Relationship Id="pad{i}" Type="urn:pad" Target="https://example.invalid/{i}" TargetMode="External"/>"#));
        }
        format!(
            r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{body}</Relationships>"#
        )
        .into_bytes()
    };
    let run = |doc_rels: Vec<u8>| {
        validate_bytes(&stored_zip(&[
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), doc_rels),
            ("word/item.xml".to_string(), item.clone()),
            ("word/_rels/item.xml.rels".to_string(), sidecar.clone()),
        ]))
    };
    let grade = |report: &wordcraft_validate::Report, label: &str, part: &str| {
        let finding = report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part))
            .unwrap_or_else(|| panic!("{label}: expected XML-DOCTYPE finding on {part}: {report:?}"));
        (finding.severity, finding.evidence)
    };
    // (label, selector mode attribute, pads, expected grade for item and sidecar)
    let cases: [(&str, &str, usize, (Severity, Evidence)); 4] = [
        ("internal at cap", r#" TargetMode="Internal""#, 19_999, (Severity::Error, Evidence::ByConstruction)),
        ("external at cap+1", r#" TargetMode="External""#, 20_000, (Severity::Warning, Evidence::ByConstruction)),
        ("defaulted at cap", "", 19_999, (Severity::Warning, Evidence::ByConstruction)),
        ("defaulted at cap+1", "", 20_000, (Severity::Warning, Evidence::ByConstruction)),
    ];
    for (label, mode, pads, expected) in cases {
        let report = run(doc_rels(mode, pads));
        for part in ["word/item.xml", "word/_rels/item.xml.rels"] {
            assert_eq!(grade(&report, label, part), expected, "{label}: {part}");
        }
    }
}

/// Astra fix-round-2 review (High, aFChunk variant at the limit): the same preservation holds
/// for the aFChunk selector — at 20,001 relationships the DTD-defaulted aFChunk link must stay
/// effectively external, so selection falls to the internal customXml link and the XHTML part
/// grades Error through the CustomXmlItem cell (before the fix the erased flag let the aFChunk
/// link select it and it graded Warning through XhtmlAltChunk).
#[test]
fn cr8303_fix2_relationship_limit_preserves_dtd_defaulted_afchunk_mode() {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/word/altchunk.html", "application/xhtml+xml")]);
    let xhtml =
        br#"<?xml version="1.0"?><!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Strict//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd"><html xmlns="http://www.w3.org/1999/xhtml"><body/></html>"#
            .to_vec();
    let doc_rels = |pads: usize| {
        let mut body = format!(
            r#"<Relationship Id="cx" Type="{R_NS}/customXml" Target="altchunk.html" TargetMode="Internal"/><Relationship Id="af" Type="{R_NS}/aFChunk" Target="altchunk.html"/>"#
        );
        for i in 0..pads {
            body.push_str(&format!(r#"<Relationship Id="pad{i}" Type="urn:pad" Target="https://example.invalid/{i}" TargetMode="External"/>"#));
        }
        format!(
            r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{body}</Relationships>"#
        )
        .into_bytes()
    };
    for (label, pads) in [("at cap", 19_998usize), ("at cap+1", 19_999usize)] {
        let report = validate_bytes(&stored_zip(&[
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), doc_rels(pads)),
            ("word/altchunk.html".to_string(), xhtml.clone()),
        ]));
        let finding = report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/altchunk.html"))
            .unwrap_or_else(|| panic!("{label}: expected XML-DOCTYPE finding on word/altchunk.html: {report:?}"));
        assert_eq!(
            (finding.severity, finding.evidence),
            (Severity::Error, Evidence::ByConstruction),
            "{label}: defaulted aFChunk link must not select the XHTML part: {finding:?}"
        );
    }
}

/// Astra fix-round-2 review (High): `story_roles`' relationship pass must skip effectively
/// external edges. The rooted reachability walk already does, but the role-merge pass read
/// `target_abs` alone, so a DTD-defaulted External footnotes link re-added the Footnotes role
/// for its owner and the owner's `.rels` sidecar graded Error through the FootnotesRels cell,
/// exactly as explicit Internal — while explicit External grades Warning (unmeasured fallback).
#[test]
fn cr8303_fix2_story_roles_skip_dtd_defaulted_external_footnotes_link() {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/word/item.xml", common::CT_FOOTNOTES)]);
    let item = format!(r#"<?xml version="1.0"?><w:footnotes {NS}/>"#).into_bytes();
    // The sidecar carries an external SYSTEM DOCTYPE: the (FootnotesRels, ExternalSystem) cell
    // is adverse, so the grade turns entirely on whether the footnotes role is established.
    let sidecar = br#"<?xml version="1.0"?><!DOCTYPE Relationships SYSTEM "urn:test"><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#.to_vec();
    let rel = |mode: &str| format!(r#"<Relationship Id="f" Type="{R_NS}/footnotes" Target="item.xml"{mode}/>"#);
    let modes: [(&str, Vec<u8>, (Severity, Evidence)); 3] = [
        ("explicit-internal", common::rels_xml(&rel(r#" TargetMode="Internal""#)), (Severity::Error, Evidence::ByConstruction)),
        ("explicit-external", common::rels_xml(&rel(r#" TargetMode="External""#)), (Severity::Warning, Evidence::ByConstruction)),
        (
            "dtd-defaulted-external",
            format!(
                r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{}</Relationships>"#,
                rel("")
            )
            .into_bytes(),
            (Severity::Warning, Evidence::ByConstruction),
        ),
    ];
    for (label, doc_rels, grade) in modes {
        let report = validate_bytes(&stored_zip(&[
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), doc_rels),
            ("word/item.xml".to_string(), item.clone()),
            ("word/_rels/item.xml.rels".to_string(), sidecar.clone()),
        ]));
        let finding = report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/_rels/item.xml.rels"))
            .unwrap_or_else(|| panic!("{label}: expected XML-DOCTYPE finding on the sidecar: {report:?}"));
        assert_eq!((finding.severity, finding.evidence), grade, "{label}: {finding:?}");
    }
}

/// Astra fix-round-2 review (High, displacement case): the spurious Footnotes role also
/// displaced the adverse custom XML grade when an internal customXml link targeted the same
/// owner. With the footnotes link effectively external, the sidecar's internal-ENTITY DOCTYPE
/// grades Error through CustomXmlItemRels; only a genuinely internal footnotes link earns the
/// tolerated FootnotesRels cell.
#[test]
fn cr8303_fix2_spurious_footnotes_role_does_not_displace_custom_xml_grade() {
    // The owner is a generic XML part: its content type confers no story role, so any Footnotes
    // role can only come from the footnotes relationship itself.
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/word/item.xml", "application/xml")]);
    let item = format!(r#"<?xml version="1.0"?><w:footnotes {NS}/>"#).into_bytes();
    let sidecar =
        br#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ENTITY greeting "hello">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#
            .to_vec();
    let custom_xml_rel = format!(r#"<Relationship Id="cx" Type="{R_NS}/customXml" Target="item.xml" TargetMode="Internal"/>"#);
    let footnotes_rel = |mode: &str| format!(r#"<Relationship Id="f" Type="{R_NS}/footnotes" Target="item.xml"{mode}/>"#);
    let modes: [(&str, Vec<u8>, (Severity, Evidence)); 3] = [
        (
            "explicit-internal",
            common::rels_xml(&format!("{}{}", custom_xml_rel, footnotes_rel(r#" TargetMode="Internal""#))),
            (Severity::Warning, Evidence::ByConstruction),
        ),
        (
            "explicit-external",
            common::rels_xml(&format!("{}{}", custom_xml_rel, footnotes_rel(r#" TargetMode="External""#))),
            (Severity::Error, Evidence::ByConstruction),
        ),
        (
            "dtd-defaulted-external",
            format!(
                r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{}{}</Relationships>"#,
                custom_xml_rel,
                footnotes_rel("")
            )
            .into_bytes(),
            (Severity::Error, Evidence::ByConstruction),
        ),
    ];
    for (label, doc_rels, grade) in modes {
        let report = validate_bytes(&stored_zip(&[
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), doc_rels),
            ("word/item.xml".to_string(), item.clone()),
            ("word/_rels/item.xml.rels".to_string(), sidecar.clone()),
        ]));
        let finding = report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/_rels/item.xml.rels"))
            .unwrap_or_else(|| panic!("{label}: expected XML-DOCTYPE finding on the sidecar: {report:?}"));
        assert_eq!((finding.severity, finding.evidence), grade, "{label}: {finding:?}");
    }
}

/// Astra fix-round-2 review (Medium): XML discovery must build `role_targets` from effectively
/// internal edges only so an effectively external (explicit or DTD-defaulted External) link
/// cannot admit a non-XML-typed part to the XML scan.
///
/// With #8182 manifest normalization, both uppercase (`+XML`) and lowercase (`+xml`) Settings
/// content types classify the part as XML directly regardless of link mode; under #8244 part
/// establishment, an unreached Settings part with complete discovery grades Warning/ByConstruction
/// while reached or incomplete-discovery cases keep Error/ByConstruction.
#[test]
fn cr8303_fix2_xml_discovery_skips_dtd_defaulted_external_role_targets() {
    const NON_XML_CT: &str = "application/octet-stream";
    const SETTINGS_UPPER: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.settings+XML";
    const SETTINGS_LOWER: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml";
    let item = format!(r#"<?xml version="1.0"?><!DOCTYPE w:settings [<!ENTITY greeting "hello">]><w:settings {NS}/>"#).into_bytes();
    let rel = |kind: &str, mode: &str| format!(r#"<Relationship Id="m" Type="{R_NS}/{kind}" Target="item.xml"{mode}/>"#);
    let run = |ct_value: &str, doc_rels: Vec<u8>| {
        let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/word/item.xml", ct_value)]);
        validate_bytes(&stored_zip(&[
            ("[Content_Types].xml".to_string(), ct),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), doc_rels),
            ("word/item.xml".to_string(), item.clone()),
        ]))
    };
    let doctype_finding = |report: &wordcraft_validate::Report| {
        report.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/item.xml")).map(|f| (f.severity, f.evidence))
    };
    let make_modes = |kind: &str| -> [(&str, Vec<u8>); 3] {
        [
            ("explicit-internal", common::rels_xml(&rel(kind, r#" TargetMode="Internal""#))),
            ("explicit-external", common::rels_xml(&rel(kind, r#" TargetMode="External""#))),
            (
                "dtd-defaulted-external",
                format!(
                    r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{}</Relationships>"#,
                    rel(kind, "")
                )
                .into_bytes(),
            ),
        ]
    };
    // Non-XML content type: only an effectively internal XML-role link admits the part to the
    // XML scan, so only explicit Internal produces a finding. The defaulted run's verdict is
    // Incomplete because its own ATTLIST-bearing rels part is incomplete — not because the part
    // was admitted.
    for (label, doc_rels) in &make_modes("customXml") {
        let report = run(NON_XML_CT, doc_rels.clone());
        if *label == "explicit-internal" {
            assert_eq!(doctype_finding(&report), Some((Severity::Error, Evidence::ByConstruction)), "{label}: {report:?}");
            assert_eq!(report.verdict, Verdict::Fail, "{label}: {report:?}");
        } else {
            assert_eq!(doctype_finding(&report), None, "{label}: effectively external link must not admit the part: {report:?}");
        }
        if *label == "dtd-defaulted-external" {
            assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {report:?}");
        }
    }
    // Normalized Settings controls (#8182): both `+XML` and `+xml` classify the part as XML by
    // content type alone in every mode; under #8244, an unreached part under complete discovery
    // (`explicit-external`) downgrades to Warning/ByConstruction, while established or
    // incomplete-discovery modes retain Error/ByConstruction.
    let modes = make_modes("officeDocument");
    for (ct_label, ct_value) in [("upper", SETTINGS_UPPER), ("lower", SETTINGS_LOWER)] {
        for (label, doc_rels) in &modes {
            let report = run(ct_value, doc_rels.clone());
            if *label == "explicit-external" {
                assert_eq!(doctype_finding(&report), Some((Severity::Warning, Evidence::ByConstruction)), "{ct_label} control {label}: {report:?}");
            } else {
                assert_eq!(doctype_finding(&report), Some((Severity::Error, Evidence::ByConstruction)), "{ct_label} control {label}: {report:?}");
                assert_eq!(report.verdict, Verdict::Fail, "{ct_label} control {label}: {report:?}");
            }
        }
    }
}

/// Enumeration fix (package.rs `entry_point_profile`): the profile is resolved across
/// recognized INTERNAL entry points, but the walk filtered only the explicit mode, so a
/// DTD-defaulted External officeDocument link counted toward the profile. A defaulted Strict
/// link beside an internal Transitional one manufactured a mixed-profile ambiguity (document
/// checks skipped); a lone defaulted Strict link manufactured the unsupported-Strict outcome.
#[test]
fn cr8303_fix2_entry_point_profile_ignores_dtd_defaulted_external_links() {
    let ct = common::content_types_xml(&[], &[]);
    let malformed_main = format!(r#"<?xml version="1.0"?><w:document {NS}><w:body></w:document>"#).into_bytes();
    let transitional = format!(r#"<Relationship Id="t" Type="{R_NS}/officeDocument" Target="word/document.xml" TargetMode="Internal"/>"#);
    let strict_defaulted =
        r#"<Relationship Id="s" Type="http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" Target="word/document.xml"/>"#
            .to_string();
    let root_rels = |body: &str| {
        format!(
            r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{body}</Relationships>"#
        )
        .into_bytes()
    };
    let run = |root: Vec<u8>| {
        validate_bytes(&stored_zip(&[
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), root),
            ("word/document.xml".to_string(), malformed_main.clone()),
        ]))
    };
    // Mixed shape: the defaulted Strict link must not compete with the internal Transitional
    // entry point, so document checks run and the malformed main is reported.
    let mixed = run(root_rels(&format!("{transitional}{strict_defaulted}")));
    assert!(
        !mixed.coverage_notes.iter().any(|n| n.contains("mixed Transitional/Strict")),
        "defaulted Strict link must not manufacture a mixed profile: {mixed:?}"
    );
    assert!(
        mixed.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/document.xml")),
        "document checks must run under the Transitional profile: {mixed:?}"
    );
    // Lone defaulted Strict link: no internal entry point declares Strict, so the unsupported
    // profile outcome must not fire either.
    let lone = run(root_rels(&strict_defaulted));
    assert!(
        !lone.coverage_notes.iter().any(|n| n.contains("Strict OOXML profile is unsupported")),
        "defaulted Strict link must not establish the Strict profile: {lone:?}"
    );
    assert!(
        lone.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/document.xml")),
        "document checks must run when no internal entry point is Strict: {lone:?}"
    );
}

/// Shared three-mode `.rels` builder for the fix-round-2 enumeration tests: `rel_template`
/// carries a `{mode}` placeholder where the TargetMode attribute goes. The defaulted mode
/// wraps the part in the recognized ATTLIST External default instead.
fn fix2_modes(rel_template: &str) -> [(&'static str, Vec<u8>); 3] {
    let with_mode = |mode: &str| rel_template.replace("{mode}", mode);
    [
        ("explicit-internal", common::rels_xml(&with_mode(r#" TargetMode="Internal""#))),
        ("explicit-external", common::rels_xml(&with_mode(r#" TargetMode="External""#))),
        (
            "dtd-defaulted-external",
            format!(
                r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{}</Relationships>"#,
                with_mode("")
            )
            .into_bytes(),
        ),
    ]
}

fn fix2_cases(rel_template: &str, expects: [bool; 3]) -> [(&'static str, Vec<u8>, bool); 3] {
    let mut iter = fix2_modes(rel_template).into_iter().zip(expects).map(|((label, rels), expect)| (label, rels, expect));
    [iter.next().unwrap(), iter.next().unwrap(), iter.next().unwrap()]
}

fn fix2_has_rule(report: &wordcraft_validate::Report, rule: &str) -> bool {
    report.findings.iter().any(|f| f.rule == rule)
}

/// Enumeration fix (check_rels): REL-DANGLING judged the local target of a DTD-defaulted
/// External relationship, manufacturing a dangling finding for a link Word treats as external.
/// Explicit External was already skipped (no local target); the defaulted mode must match.
#[test]
fn cr8303_fix2_rel_dangling_skips_dtd_defaulted_external_links() {
    let ct = common::content_types_xml(&[], &[]);
    let template = format!(r#"<Relationship Id="c" Type="{R_NS}/customXml" Target="missing.xml"{{mode}}/>"#);
    for (label, doc_rels, expect) in fix2_cases(&template, [true, false, false]) {
        let report = validate_bytes(&stored_zip(&[
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), doc_rels),
        ]));
        assert_eq!(fix2_has_rule(&report, "REL-DANGLING"), expect, "{label}: {report:?}");
    }
}

/// Enumeration fix (check_content_part_types): a `w:contentPart` reference resolving to a
/// DTD-defaulted External relationship judged the local target's content type and manufactured
/// CONTENTPART-TYPE. The relationship selects no local part, so no type judgment applies —
/// exactly as with explicit External, whose target never resolves locally.
#[test]
fn cr8303_fix2_contentpart_type_skips_dtd_defaulted_external_links() {
    let ct = common::content_types_xml(
        &[("bin", "application/octet-stream")],
        &[("/word/header1.xml", common::CT_HEADER), ("/customXml/item1.xml", "application/octet-stream")],
    );
    let header = format!(r#"<?xml version="1.0"?><w:hdr {NS}><w:p><w:contentPart r:id="rId1"/></w:p></w:hdr>"#).into_bytes();
    let header_link = format!(r#"<Relationship Id="rH" Type="{R_NS}/header" Target="header1.xml"/>"#);
    let template = format!(r#"<Relationship Id="rId1" Type="{R_NS}/customXml" Target="../customXml/item1.xml"{{mode}}/>"#);
    for (label, header_rels, expect) in fix2_cases(&template, [true, false, false]) {
        let report = validate_bytes(&stored_zip(&[
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), common::rels_xml(&header_link)),
            ("word/header1.xml".to_string(), header.clone()),
            ("word/_rels/header1.xml.rels".to_string(), header_rels),
            ("customXml/item1.xml".to_string(), b"<root/>".to_vec()),
        ]));
        assert_eq!(fix2_has_rule(&report, "CONTENTPART-TYPE"), expect, "{label}: {report:?}");
    }
}

/// Enumeration fix (check_typed_image_refs): an embedded image reference resolving to a
/// DTD-defaulted External image relationship took the internal-target branch and silently
/// passed its content-type check, where explicit External reports the external relationship.
/// The defaulted mode must reach the same external arm.
#[test]
fn cr8303_fix2_typed_image_refs_treat_dtd_defaulted_external_as_external() {
    let ct = common::content_types_xml(&[("png", "image/png")], &[]);
    let doc =
        common::document_xml(r#"<w:p xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><w:r><a:blip r:embed="rId9"/></w:r></w:p>"#);
    let png: &[u8] = b"\x89PNG\r\n\x1a\n";
    let template = format!(r#"<Relationship Id="rId9" Type="{R_NS}/image" Target="media/image1.png"{{mode}}/>"#);
    for (label, doc_rels, expect_external) in fix2_cases(&template, [false, true, true]) {
        let report = validate_bytes(&stored_zip(&[
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), doc.clone()),
            ("word/_rels/document.xml.rels".to_string(), doc_rels),
            ("word/media/image1.png".to_string(), png.to_vec()),
        ]));
        let external_finding =
            report.findings.iter().any(|f| f.rule == "REL-TYPED" && f.message.contains("external relationship with no internal image target"));
        assert_eq!(external_finding, expect_external, "{label}: {report:?}");
        if label == "explicit-internal" {
            assert!(!fix2_has_rule(&report, "REL-TYPED"), "{label}: internal image link to an image part must be clean: {report:?}");
        }
    }
}

/// Enumeration fix (check_typed_targets): typed relationships in the main part's `.rels` were
/// judged by their local target's content type even when DTD-defaulted External, manufacturing
/// REL-TYPED for a part Word never loads through that link. Explicit External was skipped.
#[test]
fn cr8303_fix2_typed_targets_skip_dtd_defaulted_external_links() {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/word/header1.xml", "application/octet-stream")]);
    let header = format!(r#"<?xml version="1.0"?><w:hdr {NS}/>"#).into_bytes();
    let template = format!(r#"<Relationship Id="rH" Type="{R_NS}/header" Target="header1.xml"{{mode}}/>"#);
    for (label, doc_rels, expect) in fix2_cases(&template, [true, false, false]) {
        let report = validate_bytes(&stored_zip(&[
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), doc_rels),
            ("word/header1.xml".to_string(), header.clone()),
        ]));
        assert_eq!(fix2_has_rule(&report, "REL-TYPED"), expect, "{label}: {report:?}");
    }
}

/// Enumeration fix (check_typed_content): CT-MISMATCH judged the local target of a
/// DTD-defaulted External settings relationship against the fixed settings content type.
/// The relationship selects no local part; explicit External was skipped at the same read.
#[test]
fn cr8303_fix2_ct_mismatch_skips_dtd_defaulted_external_links() {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/word/settings.xml", "application/octet-stream")]);
    let settings = format!(r#"<?xml version="1.0"?><w:settings {NS}/>"#).into_bytes();
    let template = format!(r#"<Relationship Id="rS" Type="{R_NS}/settings" Target="settings.xml"{{mode}}/>"#);
    for (label, doc_rels, expect) in fix2_cases(&template, [true, false, false]) {
        let report = validate_bytes(&stored_zip(&[
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), doc_rels),
            ("word/settings.xml".to_string(), settings.clone()),
        ]));
        assert_eq!(fix2_has_rule(&report, "CT-MISMATCH"), expect, "{label}: {report:?}");
    }
}

/// Enumeration outcome (check_header_footer_refs): NOT a leak. The check returns early
/// whenever the main part's relationships are incomplete, and a `.rels` part carrying the
/// recognized ATTLIST is incomplete by construction, so a DTD-defaulted External header
/// relationship can never reach the reference arms: the external-relationship finding is
/// withheld and coverage is Incomplete, rather than the local target being judged. This test
/// pins that gate: internal is clean, explicit External reports the external relationship,
/// and the defaulted mode reports nothing under REF-HEADER with an Incomplete verdict.
#[test]
fn cr8303_fix2_header_refs_withheld_for_dtd_defaulted_external_links() {
    let ct = common::content_types_xml(&[], &[("/word/header1.xml", common::CT_HEADER)]);
    let doc = common::document_xml(r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr>"#);
    let header = format!(r#"<?xml version="1.0"?><w:hdr {NS}/>"#).into_bytes();
    let template = format!(r#"<Relationship Id="rIdH" Type="{R_NS}/header" Target="header1.xml"{{mode}}/>"#);
    for (label, doc_rels, expect_external) in fix2_cases(&template, [false, true, false]) {
        let report = validate_bytes(&stored_zip(&[
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), doc.clone()),
            ("word/_rels/document.xml.rels".to_string(), doc_rels),
            ("word/header1.xml".to_string(), header.clone()),
        ]));
        let external_finding =
            report.findings.iter().any(|f| f.rule == "REF-HEADER" && f.message.contains("external relationship with no internal target"));
        assert_eq!(external_finding, expect_external, "{label}: {report:?}");
        if label == "dtd-defaulted-external" {
            assert!(
                !fix2_has_rule(&report, "REF-HEADER"),
                "{label}: the incomplete-relationships gate must withhold REF-HEADER entirely: {report:?}"
            );
            assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {report:?}");
        }
        if label == "explicit-internal" {
            assert!(!fix2_has_rule(&report, "REF-HEADER"), "{label}: internal header link to a header part must be clean: {report:?}");
        }
    }
}

/// PR #8303 CR fix item 4: conflicting Override types for a `customXml` target must each be
/// evaluated with their own consumption exemption (independent of Override declaration order).
/// Exempt types (`application/inkml+xml` via native `w14:contentPart`, `text/xml` via skipped
/// `w:contentPart`) must never draw `CT-MISMATCH` in either order, non-exempt mismatches
/// (`image/png`) must still be reported in every order, and `CT-DUP-OVERRIDE` is preserved.
#[test]
fn cr8303_cr4_ct_conflict_applies_consumption_exemption_per_type_in_both_orders() {
    const NS_W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";
    let native_doc = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {NS} xmlns:w14="{NS_W14}"><w:body><w:p><w14:contentPart r:id="rC"/></w:p></w:body></w:document>"#
    )
    .into_bytes();
    let skipped_doc = common::document_xml(
        r#"<mc:AlternateContent><mc:Choice Requires="w99"><w:p><w:r><w:contentPart r:id="rC"/></w:r></w:p></mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent>"#,
    );
    let doc_rels = common::rels_xml(&format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="ink1.xml"/>"#));
    let ink_bytes = br#"<ink xmlns="http://www.w3.org/2003/InkML"/>"#.to_vec();

    // Case 1: {application/xml, exempt_ct} in both orders -> NO CT-MISMATCH, YES CT-DUP-OVERRIDE.
    for (label, doc, exempt_ct) in [("native-inkml", &native_doc, "application/inkml+xml"), ("skipped-text-xml", &skipped_doc, "text/xml")] {
        for reversed in [false, true] {
            let overrides: &[(&str, &str)] = if reversed {
                &[("/word/ink1.xml", exempt_ct), ("/word/ink1.xml", "application/xml")]
            } else {
                &[("/word/ink1.xml", "application/xml"), ("/word/ink1.xml", exempt_ct)]
            };
            let report = validate_bytes(&stored_zip(&[
                ("[Content_Types].xml".to_string(), common::content_types_xml(&[], overrides)),
                ("_rels/.rels".to_string(), common::package_rels_xml()),
                ("word/document.xml".to_string(), doc.clone()),
                ("word/_rels/document.xml.rels".to_string(), doc_rels.clone()),
                ("word/ink1.xml".to_string(), ink_bytes.clone()),
            ]));
            assert!(
                report.findings.iter().any(|f| f.rule == "CT-DUP-OVERRIDE"),
                "{label} reversed={reversed}: CT-DUP-OVERRIDE must be preserved: {:?}",
                report.findings
            );
            assert!(
                !report.findings.iter().any(|f| f.rule == "CT-MISMATCH"),
                "{label} reversed={reversed}: exempt conflicting override must not emit CT-MISMATCH: {:?}",
                report.findings
            );
        }
    }

    // Case 2: {exempt_ct, image/png} and {application/xml, exempt_ct, image/png} -> YES CT-MISMATCH for image/png, YES CT-DUP-OVERRIDE.
    for (label, doc, exempt_ct) in [("native-inkml", &native_doc, "application/inkml+xml"), ("skipped-text-xml", &skipped_doc, "text/xml")] {
        let orderings: Vec<Vec<(&str, &str)>> = vec![
            vec![("/word/ink1.xml", exempt_ct), ("/word/ink1.xml", "image/png")],
            vec![("/word/ink1.xml", "image/png"), ("/word/ink1.xml", exempt_ct)],
            vec![("/word/ink1.xml", "application/xml"), ("/word/ink1.xml", "image/png"), ("/word/ink1.xml", exempt_ct)],
            vec![("/word/ink1.xml", "image/png"), ("/word/ink1.xml", exempt_ct), ("/word/ink1.xml", "application/xml")],
        ];
        for (idx, overrides) in orderings.iter().enumerate() {
            let report = validate_bytes(&stored_zip(&[
                ("[Content_Types].xml".to_string(), common::content_types_xml(&[], overrides)),
                ("_rels/.rels".to_string(), common::package_rels_xml()),
                ("word/document.xml".to_string(), doc.clone()),
                ("word/_rels/document.xml.rels".to_string(), doc_rels.clone()),
                ("word/ink1.xml".to_string(), ink_bytes.clone()),
            ]));
            assert!(
                report.findings.iter().any(|f| f.rule == "CT-DUP-OVERRIDE"),
                "{label} order={idx}: CT-DUP-OVERRIDE must be preserved: {:?}",
                report.findings
            );
            assert!(
                report.findings.iter().any(|f| f.rule == "CT-MISMATCH" && f.message.contains("image/png")),
                "{label} order={idx}: non-exempt image/png override must emit CT-MISMATCH: {:?}",
                report.findings
            );
        }
    }
}

/// PR #8303 CR fix item 7 (MAJOR) + #8244 establishment reconciliation: `classify_doctype_entry`
/// must require a reached, established selecting relationships source for both `CustomXmlItem`
/// and `CustomXmlItemRels` grading. A disconnected part's sidecar and a reached-but-missing
/// (dangling) owner's sidecar must not promote a generic XML item or its sidecar to measured
/// `Error` under complete discovery, while a present reached owner's edge still selects the
/// measured cell (`Error / ByConstruction`) and incomplete discovery preserves #8244's
/// conservative owner-existence fallback without admitting unreached sidecars.
#[test]
fn cr8303_cr7_doctype_custom_xml_requires_reached_owner_edge() {
    let ct = common::content_types_xml(&[], &[("/word/orphan.xml", common::CT_HEADER), ("/customXml/item1.xml", "application/xml")]);
    let orphan_hdr = format!(r#"<?xml version="1.0"?><w:hdr {NS}><w:p/></w:hdr>"#).into_bytes();
    let orphan_rels = common::rels_xml(&format!(r#"<Relationship Id="rCx" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#));
    let item = br#"<?xml version="1.0"?><!DOCTYPE root [<!ENTITY greeting "hello">]><root/>"#.to_vec();
    let item_sidecar =
        br#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ENTITY greeting "hello">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#
            .to_vec();

    // 1. Disconnected owner `word/orphan.xml` (unreached from `_rels/.rels`) -> Warning for both item and sidecar.
    let disconnected = validate_bytes(&stored_zip(&[
        ("[Content_Types].xml".to_string(), ct.clone()),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
        ("word/orphan.xml".to_string(), orphan_hdr.clone()),
        ("word/_rels/orphan.xml.rels".to_string(), orphan_rels.clone()),
        ("customXml/item1.xml".to_string(), item.clone()),
        ("customXml/_rels/item1.xml.rels".to_string(), item_sidecar.clone()),
    ]));
    for part in ["customXml/item1.xml", "customXml/_rels/item1.xml.rels"] {
        let f = disconnected
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part))
            .unwrap_or_else(|| panic!("disconnected: expected XML-DOCTYPE on {part}: {disconnected:?}"));
        assert_eq!(
            (f.severity, f.evidence),
            (Severity::Warning, Evidence::ByConstruction),
            "disconnected orphan sidecar must not promote {part} to Error: {f:?}"
        );
    }

    // 2. Control: reached present owner (`word/document.xml` links present `word/orphan.xml`) -> Error for both item and sidecar.
    let reached_doc_rels = common::rels_xml(&format!(r#"<Relationship Id="rH" Type="{R_NS}/header" Target="orphan.xml"/>"#));
    let reached = validate_bytes(&stored_zip(&[
        ("[Content_Types].xml".to_string(), ct.clone()),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), reached_doc_rels.clone()),
        ("word/orphan.xml".to_string(), orphan_hdr),
        ("word/_rels/orphan.xml.rels".to_string(), orphan_rels.clone()),
        ("customXml/item1.xml".to_string(), item.clone()),
        ("customXml/_rels/item1.xml.rels".to_string(), item_sidecar.clone()),
    ]));
    for part in ["customXml/item1.xml", "customXml/_rels/item1.xml.rels"] {
        let f = reached
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part))
            .unwrap_or_else(|| panic!("reached: expected XML-DOCTYPE on {part}: {reached:?}"));
        assert_eq!(
            (f.severity, f.evidence),
            (Severity::Error, Evidence::ByConstruction),
            "reached owner customXml edge must grade {part} as measured Error: {f:?}"
        );
    }

    // 3. Dangling owner (`word/document.xml` links missing `word/header.xml`, whose orphaned
    //    `word/_rels/header.xml.rels` selects `customXml/item1.xml`): under complete discovery,
    //    the missing owner cannot establish its sidecar, so both item and sidecar stay Warning
    //    (while `REL-DANGLING` reports the missing header).
    let dangling_ct = common::content_types_xml(&[], &[("/customXml/item1.xml", "application/xml")]);
    let dangling_doc_rels = common::rels_xml(&format!(r#"<Relationship Id="rH" Type="{R_NS}/header" Target="header.xml"/>"#));
    let dangling_zip = stored_zip(&[
        ("[Content_Types].xml".to_string(), dangling_ct),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), dangling_doc_rels),
        ("word/_rels/header.xml.rels".to_string(), orphan_rels.clone()),
        ("customXml/item1.xml".to_string(), item.clone()),
        ("customXml/_rels/item1.xml.rels".to_string(), item_sidecar.clone()),
    ]);
    let dangling = validate_bytes(&dangling_zip);
    assert!(
        dangling.findings.iter().any(|f| f.rule == "REL-DANGLING" && f.message.contains("word/header.xml")),
        "dangling header must still report REL-DANGLING: {dangling:?}"
    );
    for part in ["customXml/item1.xml", "customXml/_rels/item1.xml.rels"] {
        let f = dangling
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part))
            .unwrap_or_else(|| panic!("dangling: expected XML-DOCTYPE on {part}: {dangling:?}"));
        assert_eq!(
            (f.severity, f.evidence),
            (Severity::Warning, Evidence::ByConstruction),
            "dangling owner sidecar must not promote {part} to Error: {f:?}"
        );
        assert!(!f.message.contains("see corpus/EVIDENCE.md"), "dangling owner finding must route through XML_DOCTYPE_UNMEASURED: {f:?}");
    }

    // 4. Incomplete-discovery control: when entry truncation (past `ENTRY_LIMIT`) hides whether
    //    `word/orphan.xml` exists beyond the cap, the reached `word/_rels/orphan.xml.rels` keeps
    //    the measured Error grade for `customXml/item1.xml` (#8244 incomplete-discovery policy),
    //    while an unreached disconnected sidecar still stays Warning under the same entry cap.
    let trunc_ct = common::content_types_xml(
        &[("bin", "application/octet-stream")],
        &[("/word/orphan.xml", common::CT_HEADER), ("/customXml/item1.xml", "application/xml")],
    );
    let mut trunc_dangling_entries = vec![
        ("[Content_Types].xml".to_string(), trunc_ct.clone()),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), reached_doc_rels),
        ("word/_rels/orphan.xml.rels".to_string(), orphan_rels.clone()),
        ("customXml/item1.xml".to_string(), item.clone()),
    ];
    let pad = ENTRY_LIMIT - trunc_dangling_entries.len();
    push_bin_fillers(&mut trunc_dangling_entries, pad);
    trunc_dangling_entries.push(("word/orphan.xml".to_string(), format!(r#"<?xml version="1.0"?><w:hdr {NS}><w:p/></w:hdr>"#).into_bytes()));
    let truncated_dangling = validate_bytes(&stored_zip(&trunc_dangling_entries));
    let f_td = truncated_dangling
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml"))
        .unwrap_or_else(|| panic!("truncated_dangling: expected XML-DOCTYPE on customXml/item1.xml: {truncated_dangling:?}"));
    assert_eq!(
        (f_td.severity, f_td.evidence),
        (Severity::Error, Evidence::ByConstruction),
        "reached owner past entry cap must retain measured Error under incomplete discovery: {f_td:?}"
    );

    let mut trunc_disc_entries = vec![
        ("[Content_Types].xml".to_string(), trunc_ct),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
        ("word/_rels/orphan.xml.rels".to_string(), orphan_rels),
        ("customXml/item1.xml".to_string(), item),
    ];
    let pad = ENTRY_LIMIT - trunc_disc_entries.len();
    push_bin_fillers(&mut trunc_disc_entries, pad);
    trunc_disc_entries.push(("word/orphan.xml".to_string(), format!(r#"<?xml version="1.0"?><w:hdr {NS}><w:p/></w:hdr>"#).into_bytes()));
    let truncated_disconnected = validate_bytes(&stored_zip(&trunc_disc_entries));
    let f_tdisc = truncated_disconnected
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml"))
        .unwrap_or_else(|| panic!("truncated_disconnected: expected XML-DOCTYPE on customXml/item1.xml: {truncated_disconnected:?}"));
    assert_eq!(
        (f_tdisc.severity, f_tdisc.evidence),
        (Severity::Warning, Evidence::ByConstruction),
        "disconnected sidecar must stay Warning even under entry truncation: {f_tdisc:?}"
    );
}

/// Major 4: a hidden (raw record 20,001) or reader-collapsed twin of a reached `.rels` source
/// (`word/_rels/document.xml.rels`) must mark DOCTYPE discovery incomplete so a measured Settings
/// DOCTYPE keeps `Error / ByConstruction` (`Verdict::Fail`) in both ZIP orders. Duplicating
/// unrelated padding past record 20,000 must leave an unreached Settings DOCTYPE at `Warning`,
/// and the same hidden `.rels` twin must not escalate an unreached `XML-MALFORMED` part past
/// `Warning / Incomplete` (commit-3 yield untouched).
#[test]
fn hidden_rels_twin_keeps_measured_doctype_grade_in_both_orders_without_tainting_padding_or_malformed() {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/word/settings.xml", common::CT_SETTINGS)]);
    let settings_xml = format!(r#"<?xml version="1.0"?><!DOCTYPE w:settings [<!ENTITY g "hi">]><w:settings {NS}/>"#).into_bytes();
    let linked_rels = common::rels_xml(&format!(r#"<Relationship Id="rS" Type="{R_NS}/settings" Target="settings.xml"/>"#));
    let empty_rels = common::rels_xml("");

    // 1. Hidden `.rels` twin at raw record 20,001 (20,000 distinct entries) AND reader-collapsed
    //    prefix twin (5 distinct entries), in both ZIP orders -> Error / ByConstruction + Fail.
    for (mode, pad_count) in [("record-20001 hidden twin", ENTRY_LIMIT - 5), ("prefix reader-collapsed twin", 0usize)] {
        for swap in [false, true] {
            let (first, second) = if swap { (&empty_rels, &linked_rels) } else { (&linked_rels, &empty_rels) };
            let mut entries = vec![
                ("[Content_Types].xml".to_string(), ct.clone()),
                ("_rels/.rels".to_string(), common::package_rels_xml()),
                ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
                ("word/_rels/document.xml.rels".to_string(), first.clone()),
                ("word/settings.xml".to_string(), settings_xml.clone()),
            ];
            push_bin_fillers(&mut entries, pad_count);
            entries.push(("word/_rels/document.xml.xels".to_string(), second.clone()));
            let zip = common::replace_all(&stored_zip(&entries), b"word/_rels/document.xml.xels", b"word/_rels/document.xml.rels");
            let report = validate_bytes(&zip);
            assert_eq!(report.verdict, Verdict::Fail, "{mode} swap={swap}: expected Fail: {report:?}");
            let f = report
                .findings
                .iter()
                .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/settings.xml"))
                .unwrap_or_else(|| panic!("{mode} swap={swap}: expected XML-DOCTYPE on word/settings.xml: {report:?}"));
            assert_eq!(
                (f.severity, f.evidence),
                (Severity::Error, Evidence::ByConstruction),
                "{mode} swap={swap}: hidden/collapsed rels twin must keep measured Error grade: {f:?}"
            );
            assert!(f.message.contains("see corpus/EVIDENCE.md"), "{mode} swap={swap}: {f:?}");
        }
    }

    // 2. Control: duplicating unrelated padding at raw record 20,001 leaves the rooted frontier
    //    complete, so an unreached Settings DOCTYPE stays Warning (not Fail).
    let mut pad_entries = vec![
        ("[Content_Types].xml".to_string(), ct),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), empty_rels.clone()),
        ("word/settings.xml".to_string(), settings_xml),
    ];
    push_bin_fillers(&mut pad_entries, ENTRY_LIMIT - 5);
    pad_entries.push(("pad/f00000.xin".to_string(), b"dup-padding".to_vec()));
    let pad_zip = common::replace_all(&stored_zip(&pad_entries), b"pad/f00000.xin", b"pad/f00000.bin");
    let pad_report = validate_bytes(&pad_zip);
    assert_eq!(pad_report.verdict, Verdict::Incomplete, "unrelated padding dup must not Fail: {pad_report:?}");
    let f_pad = pad_report
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/settings.xml"))
        .unwrap_or_else(|| panic!("padding control: expected XML-DOCTYPE on word/settings.xml: {pad_report:?}"));
    assert_eq!(
        (f_pad.severity, f_pad.evidence),
        (Severity::Warning, Evidence::ByConstruction),
        "unrelated padding dup must leave unreached Settings DOCTYPE at Warning: {f_pad:?}"
    );
    assert!(!f_pad.message.contains("see corpus/EVIDENCE.md"), "padding control must use UNMEASURED message: {f_pad:?}");

    // 3. Hard boundary control: the same hidden `.rels` twin at record 20,001 (empty retained,
    //    linking hidden) must NOT escalate an unreached `XML-MALFORMED` part beyond Warning/Incomplete.
    let malformed_ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/word/broken.xml", common::CT_HEADER)]);
    let linked_broken = common::rels_xml(&format!(r#"<Relationship Id="rB" Type="{R_NS}/header" Target="broken.xml"/>"#));
    let mut mal_entries = vec![
        ("[Content_Types].xml".to_string(), malformed_ct),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), linked_broken),
        ("word/broken.xml".to_string(), b"<broken>".to_vec()),
    ];
    push_bin_fillers(&mut mal_entries, ENTRY_LIMIT - 5);
    mal_entries.push(("word/_rels/document.xml.xels".to_string(), empty_rels));
    let mal_zip = common::replace_all(&stored_zip(&mal_entries), b"word/_rels/document.xml.xels", b"word/_rels/document.xml.rels");
    let mal_report = validate_bytes(&mal_zip);
    assert_eq!(mal_report.verdict, Verdict::Incomplete, "XML-MALFORMED must stay Incomplete under hidden rels twin: {mal_report:?}");
    let f_mal = mal_report
        .findings
        .iter()
        .find(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/broken.xml"))
        .unwrap_or_else(|| panic!("malformed control: expected XML-MALFORMED on word/broken.xml: {mal_report:?}"));
    assert_eq!(
        (f_mal.severity, f_mal.evidence),
        (Severity::Warning, Evidence::Observed),
        "XML-MALFORMED must not adopt DOCTYPE's adverse-grade policy under hidden rels twin: {f_mal:?}"
    );
}

/// PR #8303 fix round 2, finding 6: when `_rels/.rels` cannot be decompressed (or lies past the
/// entry cap), `established_custom_xml_targets` must seed its walk from canonical relationships
/// parts so a `customXml` item reached through a readable `.rels` part keeps its measured
/// `Error / ByConstruction` (`Verdict::Fail`) DOCTYPE grade instead of dropping to `Warning`.
/// Controls: a readable `_rels/.rels` keeps the same `Error / Fail` grade, and an unreadable
/// `_rels/.rels` with no `customXml` link anywhere keeps `Warning / Incomplete`.
#[test]
fn fix2_finding6_unreadable_root_rels_preserves_custom_xml_doctype_error() {
    let item = br#"<?xml version="1.0"?><!DOCTYPE root [<!ENTITY greeting "hello">]><root/>"#.to_vec();
    let cx_rel = format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#);

    let mut linked_doc = common::Doc::minimal();
    linked_doc.set_doc_rels(&cx_rel);
    linked_doc.set("customXml/item1.xml", item.clone());
    let readable_zip = linked_doc.build();

    // 1. Corrupt `_rels/.rels` so it cannot be decompressed: customXml item must keep Error / Fail.
    let corrupt_root_zip = common::corrupt_entry_data(&readable_zip, "_rels/.rels");
    let corrupt_report = validate_bytes(&corrupt_root_zip);
    assert!(
        corrupt_report.coverage_notes.iter().any(|n| n.contains("_rels/.rels") && n.contains("could not be decompressed")),
        "expected unreadable _rels/.rels coverage note: {:?}",
        corrupt_report.coverage_notes
    );
    let f_corrupt = corrupt_report
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml"))
        .unwrap_or_else(|| panic!("expected XML-DOCTYPE on customXml/item1.xml: {corrupt_report:?}"));
    assert_eq!(
        (f_corrupt.severity, f_corrupt.evidence),
        (Severity::Error, Evidence::ByConstruction),
        "unreadable _rels/.rels must preserve measured Error grade for customXml/item1.xml: {f_corrupt:?}"
    );
    assert!(f_corrupt.message.contains("see corpus/EVIDENCE.md"), "expected measured cell message: {f_corrupt:?}");
    assert_eq!(corrupt_report.verdict, Verdict::Fail, "expected Fail with unreadable _rels/.rels: {corrupt_report:?}");

    // 1b. `_rels/.rels` beyond the 20,000-entry cap (unexamined root in archive suffix): same Error / Fail.
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[]);
    let mut suffix_root_entries = vec![
        ("[Content_Types].xml".to_string(), ct),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), common::rels_xml(&cx_rel)),
        ("customXml/item1.xml".to_string(), item.clone()),
    ];
    let pad = ENTRY_LIMIT - suffix_root_entries.len();
    push_bin_fillers(&mut suffix_root_entries, pad);
    suffix_root_entries.push(("_rels/.rels".to_string(), common::package_rels_xml()));
    let suffix_report = validate_bytes(&stored_zip(&suffix_root_entries));
    let f_suffix = suffix_report
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml"))
        .unwrap_or_else(|| panic!("suffix root: expected XML-DOCTYPE on customXml/item1.xml: {suffix_report:?}"));
    assert_eq!(
        (f_suffix.severity, f_suffix.evidence),
        (Severity::Error, Evidence::ByConstruction),
        "suffix _rels/.rels must preserve measured Error grade for customXml/item1.xml: {f_suffix:?}"
    );
    assert_eq!(suffix_report.verdict, Verdict::Fail, "suffix root: {suffix_report:?}");

    // 2. Control: readable `_rels/.rels` keeps the same Error / Fail grade.
    let readable_report = validate_bytes(&readable_zip);
    let f_readable = readable_report
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml"))
        .unwrap_or_else(|| panic!("readable control: expected XML-DOCTYPE: {readable_report:?}"));
    assert_eq!((f_readable.severity, f_readable.evidence), (Severity::Error, Evidence::ByConstruction));
    assert_eq!(readable_report.verdict, Verdict::Fail);

    // 3. Control: unreadable `_rels/.rels` with NO customXml link anywhere stays Warning / Incomplete.
    let mut unlinked_doc = common::Doc::minimal();
    unlinked_doc.set("customXml/item1.xml", item);
    let unlinked_corrupt = common::corrupt_entry_data(&unlinked_doc.build(), "_rels/.rels");
    let unlinked_report = validate_bytes(&unlinked_corrupt);
    let f_unlinked = unlinked_report
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml"))
        .unwrap_or_else(|| panic!("unlinked control: expected XML-DOCTYPE: {unlinked_report:?}"));
    assert_eq!((f_unlinked.severity, f_unlinked.evidence), (Severity::Warning, Evidence::ByConstruction));
    assert!(!f_unlinked.message.contains("see corpus/EVIDENCE.md"), "unlinked control must use UNMEASURED: {f_unlinked:?}");
    assert_eq!(unlinked_report.verdict, Verdict::Incomplete, "unlinked control: {unlinked_report:?}");
}

/// PR #8303 fix round 2, finding 7: `check_typed_targets` must skip relationships whose
/// `TargetMode` is unresolved (`Rel::mode_unresolved`), matching `REL-DANGLING`, while an explicit
/// `TargetMode="Internal"` control under the same malformed DTD still emits `REL-TYPED`.
#[test]
fn fix2_finding7_unresolved_target_mode_skips_typed_targets() {
    let rels_with_unresolved_dtd = |rel_body: &str| {
        format!(
            r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ELEMENT Relationships GARBAGE>]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rel_body}</Relationships>"#
        )
        .into_bytes()
    };
    let ct_hdr = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/word/header1.xml", "application/octet-stream")]);
    let hdr_body = format!(r#"<?xml version="1.0"?><w:hdr {NS}/>"#).into_bytes();
    let run_typed_targets = |mode_attr: &str| {
        validate_bytes(&stored_zip(&[
            ("[Content_Types].xml".to_string(), ct_hdr.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            (
                "word/_rels/document.xml.rels".to_string(),
                rels_with_unresolved_dtd(&format!(r#"<Relationship Id="rH" Type="{R_NS}/header" Target="header1.xml"{mode_attr}/>"#)),
            ),
            ("word/header1.xml".to_string(), hdr_body.clone()),
        ]))
    };
    let tt_unresolved = run_typed_targets("");
    assert!(!fix2_has_rule(&tt_unresolved, "REL-TYPED"), "check_typed_targets must skip mode_unresolved: {tt_unresolved:?}");
    assert_eq!(tt_unresolved.verdict, Verdict::Incomplete, "check_typed_targets unresolved: {tt_unresolved:?}");
    let tt_internal = run_typed_targets(r#" TargetMode="Internal""#);
    assert!(fix2_has_rule(&tt_internal, "REL-TYPED"), "check_typed_targets internal control must error: {tt_internal:?}");
    assert_eq!(tt_internal.verdict, Verdict::Fail, "check_typed_targets internal: {tt_internal:?}");
}

/// PR #8303 fix round 2, finding 7: `check_typed_content` must skip relationships whose
/// `TargetMode` is unresolved (`Rel::mode_unresolved`), matching `REL-DANGLING`, while an explicit
/// `TargetMode="Internal"` control under the same malformed DTD still emits `CT-MISMATCH`.
#[test]
fn fix2_finding7_unresolved_target_mode_skips_typed_content() {
    let rels_with_unresolved_dtd = |rel_body: &str| {
        format!(
            r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ELEMENT Relationships GARBAGE>]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rel_body}</Relationships>"#
        )
        .into_bytes()
    };
    let ct_set = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/word/settings.xml", "application/octet-stream")]);
    let set_body = format!(r#"<?xml version="1.0"?><w:settings {NS}/>"#).into_bytes();
    let run_typed_content = |mode_attr: &str| {
        validate_bytes(&stored_zip(&[
            ("[Content_Types].xml".to_string(), ct_set.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            (
                "word/_rels/document.xml.rels".to_string(),
                rels_with_unresolved_dtd(&format!(r#"<Relationship Id="rS" Type="{R_NS}/settings" Target="settings.xml"{mode_attr}/>"#)),
            ),
            ("word/settings.xml".to_string(), set_body.clone()),
        ]))
    };
    let tc_unresolved = run_typed_content("");
    assert!(!fix2_has_rule(&tc_unresolved, "CT-MISMATCH"), "check_typed_content must skip mode_unresolved: {tc_unresolved:?}");
    assert_eq!(tc_unresolved.verdict, Verdict::Incomplete, "check_typed_content unresolved: {tc_unresolved:?}");
    let tc_internal = run_typed_content(r#" TargetMode="Internal""#);
    assert!(fix2_has_rule(&tc_internal, "CT-MISMATCH"), "check_typed_content internal control must error: {tc_internal:?}");
    assert_eq!(tc_internal.verdict, Verdict::Fail, "check_typed_content internal: {tc_internal:?}");
}

/// PR #8303 fix round 2, finding 7: `check_typed_image_refs` (isolated on a header part so
/// `check_typed_targets` does not participate) must skip image relationships whose `TargetMode` is
/// unresolved (`Rel::mode_unresolved`) — emitting neither the mistyped-target `REL-TYPED` Error
/// nor the external-relationship `REL-TYPED` Error — while explicit `Internal` / `External`
/// controls under the same malformed DTD still emit their respective `REL-TYPED` Errors. A
/// relationship of another type is wrong in either mode and keeps its Error.
#[test]
fn fix2_finding7_unresolved_target_mode_skips_typed_image_refs() {
    let rels_with_unresolved_dtd = |rel_body: &str| {
        format!(
            r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ELEMENT Relationships GARBAGE>]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rel_body}</Relationships>"#
        )
        .into_bytes()
    };
    let ct_img = common::content_types_xml(&[("bin", "application/octet-stream"), ("png", "image/png")], &[("/word/header1.xml", common::CT_HEADER)]);
    let hdr_blip = format!(
        r#"<?xml version="1.0"?><w:hdr {NS} xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><w:p><w:r><a:blip r:embed="rImg"/></w:r></w:p></w:hdr>"#
    )
    .into_bytes();
    let doc_rels_hdr = common::rels_xml(&format!(r#"<Relationship Id="rH" Type="{R_NS}/header" Target="header1.xml"/>"#));
    let png = b"\x89PNG\r\n\x1a\n".to_vec();
    let run_image_refs = |kind: &str, target: &str, mode_attr: &str| {
        validate_bytes(&stored_zip(&[
            ("[Content_Types].xml".to_string(), ct_img.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), doc_rels_hdr.clone()),
            ("word/header1.xml".to_string(), hdr_blip.clone()),
            (
                "word/_rels/header1.xml.rels".to_string(),
                rels_with_unresolved_dtd(&format!(r#"<Relationship Id="rImg" Type="{R_NS}/{kind}" Target="{target}"{mode_attr}/>"#)),
            ),
            ("word/media/not_image.bin".to_string(), b"not-an-image".to_vec()),
            ("word/media/pic.png".to_string(), png.clone()),
        ]))
    };
    let img_unresolved_bad = run_image_refs("image", "media/not_image.bin", "");
    assert!(!fix2_has_rule(&img_unresolved_bad, "REL-TYPED"), "check_typed_image_refs must skip mode_unresolved: {img_unresolved_bad:?}");
    assert_eq!(img_unresolved_bad.verdict, Verdict::Incomplete, "check_typed_image_refs unresolved bad: {img_unresolved_bad:?}");
    let img_internal_bad = run_image_refs("image", "media/not_image.bin", r#" TargetMode="Internal""#);
    assert!(fix2_has_rule(&img_internal_bad, "REL-TYPED"), "check_typed_image_refs internal control must error: {img_internal_bad:?}");
    assert_eq!(img_internal_bad.verdict, Verdict::Fail, "check_typed_image_refs internal bad: {img_internal_bad:?}");
    let img_unresolved_ok = run_image_refs("image", "media/pic.png", "");
    assert!(!fix2_has_rule(&img_unresolved_ok, "REL-TYPED"), "mode_unresolved must not draw external-image REL-TYPED: {img_unresolved_ok:?}");
    assert_eq!(img_unresolved_ok.verdict, Verdict::Incomplete, "check_typed_image_refs unresolved ok: {img_unresolved_ok:?}");
    let img_external = run_image_refs("image", "media/pic.png", r#" TargetMode="External""#);
    assert!(
        img_external.findings.iter().any(|f| f.rule == "REL-TYPED" && f.message.contains("external relationship")),
        "explicit External control must still draw external-image REL-TYPED: {img_external:?}"
    );
    let link_unresolved = run_image_refs("hyperlink", "media/pic.png", "");
    assert!(
        link_unresolved.findings.iter().any(|f| f.rule == "REL-TYPED" && f.message.contains("not an image relationship")),
        "a non-image relationship is wrong whatever its unresolved mode: {link_unresolved:?}"
    );
    assert_eq!(link_unresolved.verdict, Verdict::Fail, "{link_unresolved:?}");
}

/// PR #8303 fix round 2, finding 9: a past-cap duplicate of `word/settings.xml` (or
/// `word/footnotes.xml`) must withhold `NOTE-PR-LISTING` (resp. `NOTE-PR-DANGLING`) in both ZIP
/// orders, while an unrelated padding duplicate past the cap leaves the note join active.
#[test]
fn fix2_finding9_past_cap_duplicate_settings_and_footnotes_withhold_note_pr() {
    let ct_notes = common::content_types_xml(
        &[("bin", "application/octet-stream")],
        &[("/word/settings.xml", common::CT_SETTINGS), ("/word/footnotes.xml", common::CT_FOOTNOTES)],
    );
    let doc_rels_notes = common::rels_xml(&format!(
        r#"<Relationship Id="rS" Type="{R_NS}/settings" Target="settings.xml"/>
           <Relationship Id="rF" Type="{R_NS}/footnotes" Target="footnotes.xml"/>"#
    ));
    let settings_unlisted = format!(r#"<?xml version="1.0"?><w:settings {NS}/>"#).into_bytes();
    let settings_listed =
        format!(r#"<?xml version="1.0"?><w:settings {NS}><w:footnotePr><w:footnote w:id="-1"/></w:footnotePr></w:settings>"#).into_bytes();
    let footnotes_special =
        format!(r#"<?xml version="1.0"?><w:footnotes {NS}><w:footnote w:type="separator" w:id="-1"><w:p/></w:footnote></w:footnotes>"#).into_bytes();

    for swap in [false, true] {
        let (first, second) = if swap { (&settings_listed, &settings_unlisted) } else { (&settings_unlisted, &settings_listed) };
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct_notes.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), doc_rels_notes.clone()),
            ("word/settings.xml".to_string(), first.clone()),
            ("word/footnotes.xml".to_string(), footnotes_special.clone()),
        ];
        let pad = ENTRY_LIMIT - entries.len();
        push_bin_fillers(&mut entries, pad);
        entries.push(("word/settingx.xml".to_string(), second.clone()));
        let zip = common::replace_all(&stored_zip(&entries), b"word/settingx.xml", b"word/settings.xml");
        let report = validate_bytes(&zip);
        assert_eq!(report.verdict, Verdict::Incomplete, "dup settings swap={swap}: expected Incomplete: {report:?}");
        assert!(
            !fix2_has_rule(&report, "NOTE-PR-LISTING"),
            "dup settings swap={swap}: past-cap duplicate settings.xml must withhold NOTE-PR-LISTING: {:?}",
            report.findings
        );
    }
    let mut ctrl_notes = vec![
        ("[Content_Types].xml".to_string(), ct_notes.clone()),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), doc_rels_notes.clone()),
        ("word/settings.xml".to_string(), settings_unlisted),
        ("word/footnotes.xml".to_string(), footnotes_special),
    ];
    let pad = ENTRY_LIMIT - ctrl_notes.len();
    push_bin_fillers(&mut ctrl_notes, pad);
    ctrl_notes.push(("pad/f00000.xin".to_string(), b"dup".to_vec()));
    let ctrl_notes_report = validate_bytes(&common::replace_all(&stored_zip(&ctrl_notes), b"pad/f00000.xin", b"pad/f00000.bin"));
    assert!(fix2_has_rule(&ctrl_notes_report, "NOTE-PR-LISTING"), "unrelated padding dup must keep NOTE-PR-LISTING: {ctrl_notes_report:?}");
    assert_eq!(ctrl_notes_report.verdict, Verdict::Fail, "unrelated padding dup notes control: {ctrl_notes_report:?}");

    let settings_ref =
        format!(r#"<?xml version="1.0"?><w:settings {NS}><w:footnotePr><w:footnote w:id="5"/></w:footnotePr></w:settings>"#).into_bytes();
    let footnotes_empty = format!(r#"<?xml version="1.0"?><w:footnotes {NS}/>"#).into_bytes();
    let footnotes_with_5 = format!(r#"<?xml version="1.0"?><w:footnotes {NS}><w:footnote w:id="5"><w:p/></w:footnote></w:footnotes>"#).into_bytes();
    for swap in [false, true] {
        let (first, second) = if swap { (&footnotes_with_5, &footnotes_empty) } else { (&footnotes_empty, &footnotes_with_5) };
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct_notes.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), doc_rels_notes.clone()),
            ("word/settings.xml".to_string(), settings_ref.clone()),
            ("word/footnotes.xml".to_string(), first.clone()),
        ];
        let pad = ENTRY_LIMIT - entries.len();
        push_bin_fillers(&mut entries, pad);
        entries.push(("word/footnotez.xml".to_string(), second.clone()));
        let zip = common::replace_all(&stored_zip(&entries), b"word/footnotez.xml", b"word/footnotes.xml");
        let report = validate_bytes(&zip);
        assert_eq!(report.verdict, Verdict::Incomplete, "dup footnotes swap={swap}: expected Incomplete: {report:?}");
        assert!(
            !fix2_has_rule(&report, "NOTE-PR-DANGLING"),
            "dup footnotes swap={swap}: past-cap duplicate footnotes.xml must withhold NOTE-PR-DANGLING: {:?}",
            report.findings
        );
    }
}

/// PR #8303 fix round 2, finding 9: a past-cap duplicate of `word/styles.xml` must withhold
/// `REF-STYLE` in both ZIP orders, while an unrelated padding duplicate past the cap leaves
/// `REF-STYLE` active.
#[test]
fn fix2_finding9_past_cap_duplicate_styles_withholds_ref_style() {
    let ct_styles = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/word/styles.xml", common::CT_STYLES)]);
    let doc_style_ref = common::document_xml(r#"<w:p><w:pPr><w:pStyle w:val="CustomHeading"/></w:pPr></w:p>"#);
    let doc_rels_styles = common::rels_xml(&format!(r#"<Relationship Id="rSt" Type="{R_NS}/styles" Target="styles.xml"/>"#));
    let styles_missing = format!(r#"<?xml version="1.0"?><w:styles {NS}/>"#).into_bytes();
    let styles_present =
        format!(r#"<?xml version="1.0"?><w:styles {NS}><w:style w:type="paragraph" w:styleId="CustomHeading"/></w:styles>"#).into_bytes();

    for swap in [false, true] {
        let (first, second) = if swap { (&styles_present, &styles_missing) } else { (&styles_missing, &styles_present) };
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), ct_styles.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), doc_style_ref.clone()),
            ("word/_rels/document.xml.rels".to_string(), doc_rels_styles.clone()),
            ("word/styles.xml".to_string(), first.clone()),
        ];
        let pad = ENTRY_LIMIT - entries.len();
        push_bin_fillers(&mut entries, pad);
        entries.push(("word/stylex.xml".to_string(), second.clone()));
        let zip = common::replace_all(&stored_zip(&entries), b"word/stylex.xml", b"word/styles.xml");
        let report = validate_bytes(&zip);
        assert_eq!(report.verdict, Verdict::Incomplete, "dup styles swap={swap}: expected Incomplete: {report:?}");
        assert!(
            !fix2_has_rule(&report, "REF-STYLE"),
            "dup styles swap={swap}: past-cap duplicate styles.xml must withhold REF-STYLE: {:?}",
            report.findings
        );
    }
    let mut ctrl_styles = vec![
        ("[Content_Types].xml".to_string(), ct_styles),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), doc_style_ref),
        ("word/_rels/document.xml.rels".to_string(), doc_rels_styles),
        ("word/styles.xml".to_string(), styles_missing),
    ];
    let pad = ENTRY_LIMIT - ctrl_styles.len();
    push_bin_fillers(&mut ctrl_styles, pad);
    ctrl_styles.push(("pad/f00000.xin".to_string(), b"dup".to_vec()));
    let ctrl_styles_report = validate_bytes(&common::replace_all(&stored_zip(&ctrl_styles), b"pad/f00000.xin", b"pad/f00000.bin"));
    assert!(fix2_has_rule(&ctrl_styles_report, "REF-STYLE"), "unrelated padding dup must keep REF-STYLE: {ctrl_styles_report:?}");
    assert_eq!(ctrl_styles_report.verdict, Verdict::Incomplete, "unrelated padding dup styles control: {ctrl_styles_report:?}");
}

/// Shared fixture entries for PR #8303 fix round 3 finding-6 root-selection probes:
/// a main document with empty relationships, a disconnected `word/orphan.xml`, and
/// `word/_rels/orphan.xml.rels` as the only source of a `customXml` link to
/// `../customXml/item1.xml` (generic `application/xml` with an internal-entity DOCTYPE).
/// Caller supplies whichever root `_rels/.rels` entries (if any) and padding to include.
fn fix3_disconnected_orphan_custom_xml_base() -> Vec<(String, Vec<u8>)> {
    let ct = common::content_types_xml(
        &[("bin", "application/octet-stream")],
        &[("/word/orphan.xml", common::CT_HEADER), ("/customXml/item1.xml", "application/xml")],
    );
    let item = br#"<?xml version="1.0"?><!DOCTYPE root [<!ENTITY greeting "hello">]><root/>"#.to_vec();
    let orphan_xml = format!(r#"<?xml version="1.0"?><w:hdr {NS}><w:p/></w:hdr>"#).into_bytes();
    let orphan_rels = common::rels_xml(&format!(r#"<Relationship Id="rC" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#));
    vec![
        ("[Content_Types].xml".to_string(), ct),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
        ("word/orphan.xml".to_string(), orphan_xml),
        ("word/_rels/orphan.xml.rels".to_string(), orphan_rels),
        ("customXml/item1.xml".to_string(), item),
    ]
}

/// PR #8303 fix round 3, Probe A (Major): omitting `_rels/.rels` entirely and padding to 20,001
/// distinct entries with only a `.bin` file past the entry cap must NOT seed canonical sidecars.
/// The loader indexes every suffix `.rels` spelling, proving `_rels/.rels` is absent rather than
/// unexamined, so `customXml/item1.xml`'s `XML-DOCTYPE` must stay `Warning / Incomplete` (matching
/// base `ca71bcc95` and the unpadded control).
#[test]
fn fix3_finding6_probe_a_omitted_root_under_unrelated_truncation_stays_warning() {
    // 1. Unpadded baseline (no `_rels/.rels` anywhere): DOCTYPE stays Warning.
    let unpadded_entries = fix3_disconnected_orphan_custom_xml_base();
    let unpadded = validate_bytes(&stored_zip(&unpadded_entries));
    let f_unpadded = unpadded
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml"))
        .unwrap_or_else(|| panic!("unpadded: expected XML-DOCTYPE on customXml/item1.xml: {unpadded:?}"));
    assert_eq!(
        (f_unpadded.severity, f_unpadded.evidence),
        (Severity::Warning, Evidence::ByConstruction),
        "unpadded omitted root must keep Warning for disconnected customXml/item1.xml: {f_unpadded:?}"
    );
    assert!(!f_unpadded.message.contains("see corpus/EVIDENCE.md"), "unpadded must use UNMEASURED: {f_unpadded:?}");

    // 2. Probe A: omitted `_rels/.rels`, padded to 20,001 distinct entries with only a `.bin`
    //    entry past the 20,000-entry cap -> DOCTYPE stays Warning and verdict stays Incomplete.
    let mut padded_entries = fix3_disconnected_orphan_custom_xml_base();
    let pad = ENTRY_LIMIT + 1 - padded_entries.len();
    push_bin_fillers(&mut padded_entries, pad);
    assert_eq!(padded_entries.len(), ENTRY_LIMIT + 1);
    let padded = validate_bytes(&stored_zip(&padded_entries));
    let f_padded = padded
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml"))
        .unwrap_or_else(|| panic!("probe A: expected XML-DOCTYPE on customXml/item1.xml: {padded:?}"));
    assert_eq!(
        (f_padded.severity, f_padded.evidence),
        (Severity::Warning, Evidence::ByConstruction),
        "probe A: known-missing _rels/.rels under unrelated entry truncation must keep Warning: {f_padded:?}"
    );
    assert!(!f_padded.message.contains("see corpus/EVIDENCE.md"), "probe A must use UNMEASURED: {f_padded:?}");
    assert_eq!(padded.verdict, Verdict::Incomplete, "probe A: expected Incomplete verdict: {padded:?}");
}

/// PR #8303 fix round 3, Probe B (Minor): including both `_rels/.rels` and `/_rels/.rels`, each
/// readable and pointing only to `word/document.xml`, delivers both bodies with no reader-collapsed
/// body loss and must NOT seed canonical sidecars. `customXml/item1.xml`'s `XML-DOCTYPE` must stay
/// `Warning` both without padding and with unrelated past-cap padding (the package still Fails on
/// `PKG-DUP-ENTRY`). A case-only pair (`_rels/.rels` + `_RELS/.RELS`) also stays `Warning`.
#[test]
fn fix3_finding6_probe_b_fully_read_slash_root_pair_stays_warning() {
    let root_xml = common::package_rels_xml();

    // 1. Probe B: `_rels/.rels` + `/_rels/.rels`, both readable, unpadded and padded past cap.
    for (label, pad_to_cap_plus_one) in [("unpadded", false), ("padded past cap", true)] {
        let mut entries = fix3_disconnected_orphan_custom_xml_base();
        entries.push(("_rels/.rels".to_string(), root_xml.clone()));
        entries.push(("/_rels/.rels".to_string(), root_xml.clone()));
        if pad_to_cap_plus_one {
            let pad = ENTRY_LIMIT + 1 - entries.len();
            push_bin_fillers(&mut entries, pad);
            assert_eq!(entries.len(), ENTRY_LIMIT + 1);
        }
        let report = validate_bytes(&stored_zip(&entries));
        assert!(fix2_has_rule(&report, "PKG-DUP-ENTRY"), "probe B ({label}): expected PKG-DUP-ENTRY for slash-colliding root pair: {report:?}");
        assert_eq!(report.verdict, Verdict::Fail, "probe B ({label}): package still fails on PKG-DUP-ENTRY: {report:?}");
        let f = report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml"))
            .unwrap_or_else(|| panic!("probe B ({label}): expected XML-DOCTYPE on customXml/item1.xml: {report:?}"));
        assert_eq!(
            (f.severity, f.evidence),
            (Severity::Warning, Evidence::ByConstruction),
            "probe B ({label}): fully read slash-collision root pair must keep DOCTYPE Warning: {f:?}"
        );
        assert!(!f.message.contains("see corpus/EVIDENCE.md"), "probe B ({label}) must use UNMEASURED: {f:?}");
    }

    // 2. Control: case-only pair (`_rels/.rels` + `_RELS/.RELS`), unpadded and padded past cap.
    for (label, pad_to_cap_plus_one) in [("case-pair unpadded", false), ("case-pair padded", true)] {
        let mut entries = fix3_disconnected_orphan_custom_xml_base();
        entries.push(("_rels/.rels".to_string(), root_xml.clone()));
        entries.push(("_RELS/.RELS".to_string(), root_xml.clone()));
        if pad_to_cap_plus_one {
            let pad = ENTRY_LIMIT + 1 - entries.len();
            push_bin_fillers(&mut entries, pad);
            assert_eq!(entries.len(), ENTRY_LIMIT + 1);
        }
        let report = validate_bytes(&stored_zip(&entries));
        let f = report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml"))
            .unwrap_or_else(|| panic!("{label}: expected XML-DOCTYPE on customXml/item1.xml: {report:?}"));
        assert_eq!(
            (f.severity, f.evidence),
            (Severity::Warning, Evidence::ByConstruction),
            "{label}: case-only root pair must keep DOCTYPE Warning: {f:?}"
        );
        assert!(!f.message.contains("see corpus/EVIDENCE.md"), "{label} must use UNMEASURED: {f:?}");
    }
}

/// PR #8303 fix round 3 positive controls: narrowing `root_unexamined` must preserve seeding for
/// genuinely unexamined or unreadable root records while still restricting seeding to canonical
/// `.rels` parts.
#[test]
fn fix3_finding6_root_loss_and_malformed_root_controls() {
    let item = br#"<?xml version="1.0"?><!DOCTYPE root [<!ENTITY greeting "hello">]><root/>"#.to_vec();
    let orphan_xml = format!(r#"<?xml version="1.0"?><w:hdr {NS}><w:p/></w:hdr>"#).into_bytes();
    let cx1_rels = common::rels_xml(&format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#));
    let cx2_rels = common::rels_xml(&format!(r#"<Relationship Id="rC2" Type="{R_NS}/customXml" Target="../customXml/item2.xml"/>"#));

    // 1. Malformed `_rels/.rels`: canonical `word/_rels/orphan.xml.rels` promotes `customXml/item1.xml`
    //    to Error / Fail, while non-canonical `word/_rels/sub/orphan.xml.rels` keeps `customXml/item2.xml` Warning.
    let ct_mal = common::content_types_xml(
        &[("bin", "application/octet-stream")],
        &[
            ("/word/orphan.xml", common::CT_HEADER),
            ("/word/sub/orphan.xml", common::CT_HEADER),
            ("/customXml/item1.xml", "application/xml"),
            ("/customXml/item2.xml", "application/xml"),
        ],
    );
    let mal_report = validate_bytes(&stored_zip(&[
        ("[Content_Types].xml".to_string(), ct_mal),
        ("_rels/.rels".to_string(), b"<Relationships><broken".to_vec()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
        ("word/orphan.xml".to_string(), orphan_xml.clone()),
        ("word/_rels/orphan.xml.rels".to_string(), cx1_rels),
        ("word/sub/orphan.xml".to_string(), orphan_xml),
        ("word/_rels/sub/orphan.xml.rels".to_string(), cx2_rels),
        ("customXml/item1.xml".to_string(), item.clone()),
        ("customXml/item2.xml".to_string(), item),
    ]));
    assert_eq!(mal_report.verdict, Verdict::Fail, "malformed root: {mal_report:?}");
    let f_canon = mal_report
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml"))
        .unwrap_or_else(|| panic!("malformed root: expected XML-DOCTYPE on customXml/item1.xml: {mal_report:?}"));
    assert_eq!((f_canon.severity, f_canon.evidence), (Severity::Error, Evidence::ByConstruction), "canonical sidecar must Error: {f_canon:?}");
    assert!(f_canon.message.contains("see corpus/EVIDENCE.md"), "{f_canon:?}");
    let f_noncanon = mal_report
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item2.xml"))
        .unwrap_or_else(|| panic!("malformed root: expected XML-DOCTYPE on customXml/item2.xml: {mal_report:?}"));
    assert_eq!(
        (f_noncanon.severity, f_noncanon.evidence),
        (Severity::Warning, Evidence::ByConstruction),
        "non-canonical word/_rels/sub/orphan.xml.rels must stay Warning: {f_noncanon:?}"
    );
    assert!(!f_noncanon.message.contains("see corpus/EVIDENCE.md"), "{f_noncanon:?}");

    // 2. Exact reader-collapsed duplicate `_rels/.rels` in prefix (actual body loss): must Error / Fail.
    let mut dup_prefix_entries = fix3_disconnected_orphan_custom_xml_base();
    dup_prefix_entries.push(("_rels/.rels".to_string(), common::package_rels_xml()));
    dup_prefix_entries.push(("_rels/.xels".to_string(), common::rels_xml("")));
    let dup_prefix_zip = common::replace_all(&stored_zip(&dup_prefix_entries), b"_rels/.xels", b"_rels/.rels");
    let dup_prefix_report = validate_bytes(&dup_prefix_zip);
    let f_dup_prefix = dup_prefix_report
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml"))
        .unwrap_or_else(|| panic!("reader-collapsed prefix root: expected XML-DOCTYPE: {dup_prefix_report:?}"));
    assert_eq!(
        (f_dup_prefix.severity, f_dup_prefix.evidence),
        (Severity::Error, Evidence::ByConstruction),
        "reader-collapsed duplicate _rels/.rels must preserve Error: {f_dup_prefix:?}"
    );
    assert_eq!(dup_prefix_report.verdict, Verdict::Fail);

    // 3. Split slash pair across the 20,000-entry cap (`_rels/.rels` in prefix, `/_rels/.rels` past cap):
    //    second root body is unexamined in the suffix -> must Error / Fail.
    let mut split_slash_entries = fix3_disconnected_orphan_custom_xml_base();
    split_slash_entries.push(("_rels/.rels".to_string(), common::package_rels_xml()));
    let pad = ENTRY_LIMIT - split_slash_entries.len();
    push_bin_fillers(&mut split_slash_entries, pad);
    split_slash_entries.push(("/_rels/.rels".to_string(), common::package_rels_xml()));
    let split_slash_report = validate_bytes(&stored_zip(&split_slash_entries));
    let f_split = split_slash_report
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml"))
        .unwrap_or_else(|| panic!("split slash root: expected XML-DOCTYPE: {split_slash_report:?}"));
    assert_eq!(
        (f_split.severity, f_split.evidence),
        (Severity::Error, Evidence::ByConstruction),
        "unexamined suffix /_rels/.rels must preserve Error: {f_split:?}"
    );
    assert_eq!(split_slash_report.verdict, Verdict::Fail);

    // 4. Hidden exact duplicate `_rels/.rels` past raw CD record 20,000 (`has_unexamined_duplicate`):
    //    must Error / Fail.
    let mut hidden_root_entries = fix3_disconnected_orphan_custom_xml_base();
    hidden_root_entries.push(("_rels/.rels".to_string(), common::package_rels_xml()));
    let pad = ENTRY_LIMIT - hidden_root_entries.len();
    push_bin_fillers(&mut hidden_root_entries, pad);
    hidden_root_entries.push(("_rels/.xels".to_string(), common::rels_xml("")));
    let hidden_root_zip = common::replace_all(&stored_zip(&hidden_root_entries), b"_rels/.xels", b"_rels/.rels");
    let hidden_root_report = validate_bytes(&hidden_root_zip);
    let f_hidden = hidden_root_report
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml"))
        .unwrap_or_else(|| panic!("hidden suffix root dup: expected XML-DOCTYPE: {hidden_root_report:?}"));
    assert_eq!(
        (f_hidden.severity, f_hidden.evidence),
        (Severity::Error, Evidence::ByConstruction),
        "hidden suffix duplicate _rels/.rels must preserve Error: {f_hidden:?}"
    );
    assert_eq!(hidden_root_report.verdict, Verdict::Fail);

    // 5. Slash pair where `_rels/.rels` is readable and `/_rels/.rels` is malformed (`edges_incomplete`):
    //    must Error / Fail even though the first root spelling is readable.
    let mut mixed_slash_entries = fix3_disconnected_orphan_custom_xml_base();
    mixed_slash_entries.push(("_rels/.rels".to_string(), common::package_rels_xml()));
    mixed_slash_entries.push(("/_rels/.rels".to_string(), b"<Relationships><broken".to_vec()));
    let mixed_slash_report = validate_bytes(&stored_zip(&mixed_slash_entries));
    let f_mixed = mixed_slash_report
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml"))
        .unwrap_or_else(|| panic!("mixed slash root: expected XML-DOCTYPE: {mixed_slash_report:?}"));
    assert_eq!(
        (f_mixed.severity, f_mixed.evidence),
        (Severity::Error, Evidence::ByConstruction),
        "malformed second slash-colliding root body must preserve Error: {f_mixed:?}"
    );
    assert_eq!(mixed_slash_report.verdict, Verdict::Fail);
}

/// PR #8303 fix round 4: with `_rels/.rels` omitted, two fully read unrelated padding files
/// differing only by a leading slash (`pad/a.bin` and `/pad/a.bin`, in either order) must keep
/// `customXml/item1.xml`'s `XML-DOCTYPE` at `Warning` across 8 records, 20,000 distinct keys
/// (complete directory), and 20,001 distinct keys (truncated directory), matching base `ca71bcc95`
/// and two exact copies of `pad/a.bin`. Actual root loss alongside the same unrelated slash pair
/// must still grade `Error / Fail`.
#[test]
fn fix4_finding6_omitted_root_unrelated_slash_pair_and_cap_controls() {
    let assert_item_warning = |label: &str, report: &wordcraft_validate::Report| {
        assert!(fix2_has_rule(report, "PKG-DUP-ENTRY"), "{label}: expected PKG-DUP-ENTRY: {report:?}");
        assert_eq!(report.verdict, Verdict::Fail, "{label}: package still fails on PKG-DUP-ENTRY: {report:?}");
        let f = report
            .findings
            .iter()
            .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml"))
            .unwrap_or_else(|| panic!("{label}: expected XML-DOCTYPE on customXml/item1.xml: {report:?}"));
        assert_eq!(
            (f.severity, f.evidence),
            (Severity::Warning, Evidence::ByConstruction),
            "{label}: unrelated slash collision with omitted root must keep DOCTYPE Warning: {f:?}"
        );
        assert!(!f.message.contains("see corpus/EVIDENCE.md"), "{label}: must use UNMEASURED message: {f:?}");
    };

    // 1. 8-record slash pair in both orders (no `_rels/.rels`).
    for (label, first, second) in [("8-record plain-then-slash", "pad/a.bin", "/pad/a.bin"), ("8-record slash-then-plain", "/pad/a.bin", "pad/a.bin")]
    {
        let mut entries = fix3_disconnected_orphan_custom_xml_base();
        entries.push((first.to_string(), Vec::new()));
        entries.push((second.to_string(), Vec::new()));
        assert_eq!(entries.len(), 8);
        assert_item_warning(label, &validate_bytes(&stored_zip(&entries)));
    }

    // 2. Filled to 20,000 distinct keys (complete directory) and 20,001 distinct keys (truncated).
    for (label, target_len) in [("20000-record slash pair", ENTRY_LIMIT), ("20001-record slash pair", ENTRY_LIMIT + 1)] {
        let mut entries = fix3_disconnected_orphan_custom_xml_base();
        entries.push(("pad/a.bin".to_string(), Vec::new()));
        entries.push(("/pad/a.bin".to_string(), Vec::new()));
        let pad = target_len - entries.len();
        push_bin_fillers(&mut entries, pad);
        assert_eq!(entries.len(), target_len);
        assert_item_warning(label, &validate_bytes(&stored_zip(&entries)));
    }

    // 3. Control: two exact copies of `pad/a.bin` (8 records total) keeps Warning.
    let mut exact_dup_entries = fix3_disconnected_orphan_custom_xml_base();
    exact_dup_entries.push(("pad/a.bin".to_string(), Vec::new()));
    exact_dup_entries.push(("pad/b.bin".to_string(), Vec::new()));
    let exact_dup_zip = common::replace_all(&stored_zip(&exact_dup_entries), b"pad/b.bin", b"pad/a.bin");
    assert_item_warning("8-record exact pad/a.bin dup", &validate_bytes(&exact_dup_zip));

    // 4. Control: unrelated slash pair + exact duplicate of `pad/a.bin` (9 records, complete
    //    directory) also keeps Warning (no 20,000 -> 20,001 cap-crossing discontinuity).
    let mut mixed_pad_entries = fix3_disconnected_orphan_custom_xml_base();
    mixed_pad_entries.push(("pad/a.bin".to_string(), Vec::new()));
    mixed_pad_entries.push(("/pad/a.bin".to_string(), Vec::new()));
    mixed_pad_entries.push(("pad/b.bin".to_string(), Vec::new()));
    let mixed_pad_zip = common::replace_all(&stored_zip(&mixed_pad_entries), b"pad/b.bin", b"pad/a.bin");
    assert_item_warning("9-record slash pair + exact pad/a.bin dup", &validate_bytes(&mixed_pad_zip));

    // 5. Positive control: unrelated slash pair + exact reader-collapsed duplicate `_rels/.rels`
    //    must still seed and grade Error / Fail.
    let mut root_dup_entries = fix3_disconnected_orphan_custom_xml_base();
    root_dup_entries.push(("pad/a.bin".to_string(), Vec::new()));
    root_dup_entries.push(("/pad/a.bin".to_string(), Vec::new()));
    root_dup_entries.push(("_rels/.rels".to_string(), common::package_rels_xml()));
    root_dup_entries.push(("_rels/.xels".to_string(), common::rels_xml("")));
    let root_dup_zip = common::replace_all(&stored_zip(&root_dup_entries), b"_rels/.xels", b"_rels/.rels");
    let root_dup_report = validate_bytes(&root_dup_zip);
    let f_root_dup = root_dup_report
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml"))
        .unwrap_or_else(|| panic!("slash pair + root dup: expected XML-DOCTYPE: {root_dup_report:?}"));
    assert_eq!(
        (f_root_dup.severity, f_root_dup.evidence),
        (Severity::Error, Evidence::ByConstruction),
        "unrelated slash pair + reader-collapsed _rels/.rels must preserve Error: {f_root_dup:?}"
    );
    assert!(f_root_dup.message.contains("see corpus/EVIDENCE.md"), "{f_root_dup:?}");
    assert_eq!(root_dup_report.verdict, Verdict::Fail);

    // 6. Positive control: unrelated slash pair + suffix `///_ReLs/.rELS` (20,001 keys) must
    //    still seed and grade Error / Fail.
    let mut suffix_root_entries = fix3_disconnected_orphan_custom_xml_base();
    suffix_root_entries.push(("pad/a.bin".to_string(), Vec::new()));
    suffix_root_entries.push(("/pad/a.bin".to_string(), Vec::new()));
    let pad = ENTRY_LIMIT - suffix_root_entries.len();
    push_bin_fillers(&mut suffix_root_entries, pad);
    suffix_root_entries.push(("///_ReLs/.rELS".to_string(), common::package_rels_xml()));
    assert_eq!(suffix_root_entries.len(), ENTRY_LIMIT + 1);
    let suffix_root_report = validate_bytes(&stored_zip(&suffix_root_entries));
    let f_suffix_root = suffix_root_report
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("customXml/item1.xml"))
        .unwrap_or_else(|| panic!("slash pair + suffix root: expected XML-DOCTYPE: {suffix_root_report:?}"));
    assert_eq!(
        (f_suffix_root.severity, f_suffix_root.evidence),
        (Severity::Error, Evidence::ByConstruction),
        "unrelated slash pair + suffix ///_ReLs/.rELS must preserve Error: {f_suffix_root:?}"
    );
    assert!(f_suffix_root.message.contains("see corpus/EVIDENCE.md"), "{f_suffix_root:?}");
    assert_eq!(suffix_root_report.verdict, Verdict::Fail);
}
