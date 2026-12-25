//! #10973 withdrawal invariants: for any commentsExtended/commentsIds counterpart pair where
//! either part contains a DOCTYPE declaration, COMMENTEX-LINK counterpart checks in both
//! directions are withheld, disclosed via one pair withdrawal notice naming only DOCTYPE presence,
//! with verdict Incomplete subject to Fail precedence.

use std::io::{Cursor, Write};

use wordcraft_validate::{Evidence, Report, Severity, Verdict, validate_bytes};

const NS_W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const NS_W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";
const NS_W15: &str = "http://schemas.microsoft.com/office/word/2012/wordml";
const NS_W16CID: &str = "http://schemas.microsoft.com/office/word/2016/wordml/cid";
const NS_R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const NS_REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const CT_MAIN: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";
const CT_COMMENTS: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml";
const CT_COMMENTS_EXT: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsExtended+xml";
const CT_COMMENTS_IDS: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsIds+xml";
const CT_GLOSSARY: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document.glossary+xml";
const REL_COMMENTS_EXT: &str = "http://schemas.microsoft.com/office/2011/relationships/commentsExtended";
const REL_COMMENTS_IDS: &str = "http://schemas.microsoft.com/office/2016/09/relationships/commentsIds";

fn zip_entries(entries: &[(&str, String)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, body) in entries {
        if let Err(err) = zip.start_file(*name, zip::write::SimpleFileOptions::default()) {
            panic!("failed to start zip entry {name}: {err}");
        }
        if let Err(err) = zip.write_all(body.as_bytes()) {
            panic!("failed to write zip entry {name}: {err}");
        }
    }
    match zip.finish() {
        Ok(cursor) => cursor.into_inner(),
        Err(err) => panic!("failed to finish zip: {err}"),
    }
}

/// Package builder for commentex counterpart withdrawal tests.
fn commentex_package(comments_ext: Option<&str>, comments_ids: Option<&str>) -> Vec<u8> {
    let comments_xml = format!(
        r#"<?xml version="1.0"?><w:comments xmlns:w="{NS_W}" xmlns:w14="{NS_W14}"><w:comment w:id="1"><w:p w14:paraId="00000001"/><w:p w14:paraId="00000002"/></w:comment></w:comments>"#
    );
    let mut overrides = format!(
        r#"<Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/><Override PartName="/word/comments.xml" ContentType="{CT_COMMENTS}"/>"#,
    );
    let mut rel_entries = format!(r#"<Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/>"#);
    let mut parts: Vec<(&str, String)> = vec![
        (
            "_rels/.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rId1" Type="{NS_R}/officeDocument" Target="word/document.xml"/></Relationships>"#
            ),
        ),
        ("word/document.xml", format!(r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}"><w:body><w:p/></w:body></w:document>"#)),
        ("word/comments.xml", comments_xml),
    ];
    if let Some(ext) = comments_ext {
        overrides.push_str(&format!(r#"<Override PartName="/word/commentsExtended.xml" ContentType="{CT_COMMENTS_EXT}"/>"#));
        rel_entries.push_str(&format!(r#"<Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="commentsExtended.xml"/>"#));
        parts.push(("word/commentsExtended.xml", ext.to_string()));
    }
    if let Some(cids) = comments_ids {
        overrides.push_str(&format!(r#"<Override PartName="/word/commentsIds.xml" ContentType="{CT_COMMENTS_IDS}"/>"#));
        rel_entries.push_str(&format!(r#"<Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="commentsIds.xml"/>"#));
        parts.push(("word/commentsIds.xml", cids.to_string()));
    }
    parts.push(("word/_rels/document.xml.rels", format!(r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}">{rel_entries}</Relationships>"#)));
    parts.push((
        "[Content_Types].xml",
        format!(
            r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>{overrides}</Types>"#
        ),
    ));
    zip_entries(&parts)
}

fn counterpart_findings(report: &Report) -> Vec<&str> {
    report.findings.iter().filter(|f| f.rule == "COMMENTEX-LINK" && f.message.contains("counterpart")).map(|f| f.message.as_str()).collect()
}

fn withdrawal_notices(report: &Report) -> Vec<&str> {
    report.coverage_notes.iter().filter(|n| n.contains("DOCTYPE") && n.contains("COMMENTEX-LINK counterpart")).map(String::as_str).collect()
}

fn serialize_report(report: &Report) -> String {
    match serde_json::to_string(report) {
        Ok(json) => json,
        Err(err) => panic!("failed to serialize Report: {err}"),
    }
}

/// (a) DOCTYPE in the E part only -> both directions withheld, one notice naming E, Incomplete.
#[test]
fn inv_a_doctype_in_e_only_withholds_both_directions_with_one_notice_incomplete() {
    let ext = format!(
        r#"<!DOCTYPE e:commentsEx [<!ELEMENT e:commentsEx ANY>]><e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000001"/></e:commentsEx>"#
    );
    let cids = format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000002"/></c:commentsIds>"#);

    let report = validate_bytes(&commentex_package(Some(&ext), Some(&cids)));

    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(counterpart_findings(&report).is_empty(), "both E->C and C->E findings must be withheld: {report:?}");
    let notices = withdrawal_notices(&report);
    assert_eq!(notices.len(), 1, "expected exactly one withdrawal notice: {report:?}");
    assert!(notices[0].starts_with("word/commentsExtended.xml contains a DOCTYPE declaration;"), "notice must name E only: {:?}", notices[0]);
    assert!(
        report.findings.iter().any(|f| f.rule == "XML-DOCTYPE"
            && f.severity == Severity::Warning
            && f.evidence == Evidence::ByConstruction
            && f.part.as_deref() == Some("word/commentsExtended.xml")),
        "XML-DOCTYPE grading must remain untouched: {report:?}"
    );
}

/// (b) DOCTYPE in the C part only -> both directions withheld, one notice naming C, Incomplete.
#[test]
fn inv_b_doctype_in_c_only_withholds_both_directions_with_one_notice_incomplete() {
    let ext = format!(r#"<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000001"/></e:commentsEx>"#);
    let cids = format!(
        r#"<!DOCTYPE c:commentsIds [<!ELEMENT c:commentsIds ANY>]><c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000002"/></c:commentsIds>"#
    );

    let report = validate_bytes(&commentex_package(Some(&ext), Some(&cids)));

    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(counterpart_findings(&report).is_empty(), "both E->C and C->E findings must be withheld: {report:?}");
    let notices = withdrawal_notices(&report);
    assert_eq!(notices.len(), 1, "expected exactly one withdrawal notice: {report:?}");
    assert!(notices[0].starts_with("word/commentsIds.xml contains a DOCTYPE declaration;"), "notice must name C only: {:?}", notices[0]);
    assert!(
        report.findings.iter().any(|f| f.rule == "XML-DOCTYPE"
            && f.severity == Severity::Warning
            && f.evidence == Evidence::ByConstruction
            && f.part.as_deref() == Some("word/commentsIds.xml")),
        "XML-DOCTYPE grading must remain untouched: {report:?}"
    );
}

/// (c) DOCTYPE in both parts -> both directions withheld, one notice naming both parts, Incomplete.
#[test]
fn inv_c_doctype_in_both_parts_withholds_both_directions_with_one_notice_incomplete() {
    let ext = format!(
        r#"<!DOCTYPE e:commentsEx [<!ELEMENT e:commentsEx ANY>]><e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000001"/></e:commentsEx>"#
    );
    let cids = format!(
        r#"<!DOCTYPE c:commentsIds [<!ELEMENT c:commentsIds ANY>]><c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000002"/></c:commentsIds>"#
    );

    let report = validate_bytes(&commentex_package(Some(&ext), Some(&cids)));

    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(counterpart_findings(&report).is_empty(), "both E->C and C->E findings must be withheld: {report:?}");
    let notices = withdrawal_notices(&report);
    assert_eq!(notices.len(), 1, "expected exactly one pair notice even when both parts have DOCTYPE: {report:?}");
    assert!(
        notices[0].starts_with("word/commentsExtended.xml and word/commentsIds.xml contain DOCTYPE declarations;"),
        "notice must name both parts: {:?}",
        notices[0]
    );
    let dt_count = report.findings.iter().filter(|f| f.rule == "XML-DOCTYPE" && f.severity == Severity::Warning).count();
    assert_eq!(dt_count, 2, "both XML-DOCTYPE warnings must remain untouched: {report:?}");
}

/// (d) A DOCTYPE pair whose base outcome is Fail -> stays Fail with counterpart findings withheld.
#[test]
fn inv_d_doctype_pair_with_base_fail_stays_fail_and_withholds_counterpart_findings() {
    // Measured-adverse internal entity DOCTYPE in C grades XML-DOCTYPE Error -> Fail precedence.
    let ext = format!(r#"<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000001"/></e:commentsEx>"#);
    let cids = format!(
        r#"<!DOCTYPE c:commentsIds [<!ENTITY s "x">]><c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000002"/></c:commentsIds>"#
    );

    let report = validate_bytes(&commentex_package(Some(&ext), Some(&cids)));

    assert_eq!(report.verdict, Verdict::Fail, "Fail precedence must hold over Incomplete: {report:?}");
    assert!(counterpart_findings(&report).is_empty(), "counterpart findings must be withheld on Fail pair: {report:?}");
    let notices = withdrawal_notices(&report);
    assert_eq!(notices.len(), 1, "withdrawal notice must still be emitted on Fail pair: {report:?}");
    assert!(
        report.findings.iter().any(|f| f.rule == "XML-DOCTYPE"
            && f.severity == Severity::Error
            && f.evidence == Evidence::ByConstruction
            && f.part.as_deref() == Some("word/commentsIds.xml")),
        "XML-DOCTYPE Error grading must remain untouched: {report:?}"
    );
}

/// (e) A no-DOCTYPE pair -> report byte-identical to pinned base (`2ae361dd8`).
#[test]
fn inv_e_no_doctype_pair_report_byte_identical_to_base() {
    let e_src_clean_ext =
        format!(r#"<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000001"/><e:commentEx e:paraId="00000002"/></e:commentsEx>"#);
    let e_src_clean_cid = format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000002"/></c:commentsIds>"#);
    let expected_e_src_clean = concat!(
        r#"{"verdict":"Pass","findings":[{"rule":"COMMENTEX-LINK","severity":"Warning","evidence":"Inferred","part":"word/commentsExtended.xml","message":"commentEx paraId 00000001 has no commentsIds paraId counterpart"}],"coverage_notes":["w:comment id 1 in word/comments.xml is never referenced"],"checks_run":["#,
        r#""PKG-NOT-ZIP","PKG-DUP-ENTRY","PKG-CASE-COLLISION","PKG-NO-CONTENT-TYPES","PKG-NO-MAIN","XML-DOCTYPE","CT-UNDECLARED","CT-MAIN-TYPE","CT-DUP-MAIN","CT-DUP-DEFAULT","CT-DUP-OVERRIDE","XML-MALFORMED","XML-UNDECLARED-PREFIX","XML-INVALID-CHAR","STRUCT-END-P","MATH-PLACEMENT","PROTECTION-PASSWORD","HEADERSOURCE-PRESENT","REL-DUP-ID","REL-DANGLING","REL-TYPED","REL-REF-MISSING","CT-MISMATCH","CONTENTPART-TYPE","COMMENT-RANGE-COUNT","BOOKMARK-COUNT","PERM-COUNT","MOVE-RANGE-COUNT","ID-COMMENT-DUP","ID-COMMENT-REF","ID-DOCPR-DUP","ID-BOOKMARK-DUP","BOOKMARK-UNPAIRED","COMMENT-RANGE-UNPAIRED","PARAID-DUP","PARAID-VALUE","ID-REVISION-DUP","NOTE-DUP","REF-NOTE","REF-HEADER","REF-STYLE","STYLE-DUP-ID","STYLE-DUP-NAME","STYLE-RESERVED-NAME","STYLE-RESERVED-ID","STYLE-COUNT","STYLE-ID-LENGTH","FONT-DUP-NAME","PROP-DUP-NAME","NUM-DANGLING","COMMENTEX-LINK","FLD-UNBALANCED","STRUCT-TC-NO-P","STRUCT-DELTEXT","STRUCT-MOVE-UNPAIRED","CUSTOMXML-SCHEMA","NOTE-PR-LISTING","NOTE-PR-DANGLING","MEDIA-MAGIC"]}"#
    );
    let report = validate_bytes(&commentex_package(Some(&e_src_clean_ext), Some(&e_src_clean_cid)));
    assert_eq!(serialize_report(&report), expected_e_src_clean);

    let c_src_clean_ext = format!(r#"<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000002"/></e:commentsEx>"#);
    let c_src_clean_cid =
        format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000001"/><c:commentId c:paraId="00000002"/></c:commentsIds>"#);
    let expected_c_src_clean = concat!(
        r#"{"verdict":"Pass","findings":[{"rule":"COMMENTEX-LINK","severity":"Warning","evidence":"Inferred","part":"word/commentsIds.xml","message":"commentsIds paraId 00000001 has no commentEx counterpart"}],"coverage_notes":["w:comment id 1 in word/comments.xml is never referenced"],"checks_run":["#,
        r#""PKG-NOT-ZIP","PKG-DUP-ENTRY","PKG-CASE-COLLISION","PKG-NO-CONTENT-TYPES","PKG-NO-MAIN","XML-DOCTYPE","CT-UNDECLARED","CT-MAIN-TYPE","CT-DUP-MAIN","CT-DUP-DEFAULT","CT-DUP-OVERRIDE","XML-MALFORMED","XML-UNDECLARED-PREFIX","XML-INVALID-CHAR","STRUCT-END-P","MATH-PLACEMENT","PROTECTION-PASSWORD","HEADERSOURCE-PRESENT","REL-DUP-ID","REL-DANGLING","REL-TYPED","REL-REF-MISSING","CT-MISMATCH","CONTENTPART-TYPE","COMMENT-RANGE-COUNT","BOOKMARK-COUNT","PERM-COUNT","MOVE-RANGE-COUNT","ID-COMMENT-DUP","ID-COMMENT-REF","ID-DOCPR-DUP","ID-BOOKMARK-DUP","BOOKMARK-UNPAIRED","COMMENT-RANGE-UNPAIRED","PARAID-DUP","PARAID-VALUE","ID-REVISION-DUP","NOTE-DUP","REF-NOTE","REF-HEADER","REF-STYLE","STYLE-DUP-ID","STYLE-DUP-NAME","STYLE-RESERVED-NAME","STYLE-RESERVED-ID","STYLE-COUNT","STYLE-ID-LENGTH","FONT-DUP-NAME","PROP-DUP-NAME","NUM-DANGLING","COMMENTEX-LINK","FLD-UNBALANCED","STRUCT-TC-NO-P","STRUCT-DELTEXT","STRUCT-MOVE-UNPAIRED","CUSTOMXML-SCHEMA","NOTE-PR-LISTING","NOTE-PR-DANGLING","MEDIA-MAGIC"]}"#
    );
    let report_c = validate_bytes(&commentex_package(Some(&c_src_clean_ext), Some(&c_src_clean_cid)));
    assert_eq!(serialize_report(&report_c), expected_c_src_clean);
}

/// (f) A single-part DOCTYPE case -> base behaviour unchanged (byte-identical to pinned base `2ae361dd8`).
#[test]
fn inv_f_single_part_doctype_case_unchanged_from_base() {
    // Single-part E with DOCTYPE and dangling paraIdParent (`original-ex-literal`).
    let ext_fail = format!(
        r#"<?xml version="1.0"?><!DOCTYPE w15:commentsEx [<!ENTITY suffix "x">]><w15:commentsEx xmlns:w15="{NS_W15}" xmlns:e="{NS_W15}"><commentEx xmlns="urn:vendor:x" e:paraId="00000009"/><w15:commentEx w15:paraId="00000001"/><w15:commentEx w15:paraId="00000002" w15:paraIdParent="00000099"/></w15:commentsEx>"#
    );
    let expected_ex_literal = concat!(
        r#"{"verdict":"Fail","findings":[{"rule":"COMMENTEX-LINK","severity":"Warning","evidence":"Inferred","part":"word/commentsExtended.xml","message":"w15:commentEx paraId 00000002 has paraIdParent 00000099, which matches no commentEx paraId"},{"rule":"XML-DOCTYPE","severity":"Error","evidence":"ByConstruction","part":"word/commentsExtended.xml","message":"word/commentsExtended.xml contains a DOCTYPE declaration; see corpus/EVIDENCE.md for measured outcomes"}],"coverage_notes":["w:comment id 1 in word/comments.xml is never referenced"],"checks_run":["#,
        r#""PKG-NOT-ZIP","PKG-DUP-ENTRY","PKG-CASE-COLLISION","PKG-NO-CONTENT-TYPES","PKG-NO-MAIN","XML-DOCTYPE","CT-UNDECLARED","CT-MAIN-TYPE","CT-DUP-MAIN","CT-DUP-DEFAULT","CT-DUP-OVERRIDE","XML-MALFORMED","XML-UNDECLARED-PREFIX","XML-INVALID-CHAR","STRUCT-END-P","MATH-PLACEMENT","PROTECTION-PASSWORD","HEADERSOURCE-PRESENT","REL-DUP-ID","REL-DANGLING","REL-TYPED","REL-REF-MISSING","CT-MISMATCH","CONTENTPART-TYPE","COMMENT-RANGE-COUNT","BOOKMARK-COUNT","PERM-COUNT","MOVE-RANGE-COUNT","ID-COMMENT-DUP","ID-COMMENT-REF","ID-DOCPR-DUP","ID-BOOKMARK-DUP","BOOKMARK-UNPAIRED","COMMENT-RANGE-UNPAIRED","PARAID-DUP","PARAID-VALUE","ID-REVISION-DUP","NOTE-DUP","REF-NOTE","REF-HEADER","REF-STYLE","STYLE-DUP-ID","STYLE-DUP-NAME","STYLE-RESERVED-NAME","STYLE-RESERVED-ID","STYLE-COUNT","STYLE-ID-LENGTH","FONT-DUP-NAME","PROP-DUP-NAME","NUM-DANGLING","COMMENTEX-LINK","FLD-UNBALANCED","STRUCT-TC-NO-P","STRUCT-DELTEXT","STRUCT-MOVE-UNPAIRED","CUSTOMXML-SCHEMA","NOTE-PR-LISTING","NOTE-PR-DANGLING","MEDIA-MAGIC"]}"#
    );
    let rep_ex = validate_bytes(&commentex_package(Some(&ext_fail), None));
    assert_eq!(serialize_report(&rep_ex), expected_ex_literal);

    // Single-part E with DOCTYPE (`default-ns` — unchanged from main `2ae361dd8` base).
    let ext_default_ns = format!(
        "<!DOCTYPE e:commentsEx [\n  <!ENTITY s \"x\">\n  <!ATTLIST commentEx xmlns CDATA \"{NS_W15}\">\n]>\n<e:commentsEx xmlns:e=\"{NS_W15}\" xmlns=\"urn:vendor:&s;\">\n  <commentEx e:paraId=\"00000001\"/>\n  <commentEx e:paraId=\"00000002\" e:paraIdParent=\"00000001\"/>\n</e:commentsEx>"
    );
    let expected_default_ns = concat!(
        r#"{"verdict":"Pass","findings":[{"rule":"XML-DOCTYPE","severity":"Warning","evidence":"ByConstruction","part":"word/commentsExtended.xml","message":"word/commentsExtended.xml contains a DOCTYPE declaration"}],"coverage_notes":["w:comment id 1 in word/comments.xml is never referenced"],"checks_run":["#,
        r#""PKG-NOT-ZIP","PKG-DUP-ENTRY","PKG-CASE-COLLISION","PKG-NO-CONTENT-TYPES","PKG-NO-MAIN","XML-DOCTYPE","CT-UNDECLARED","CT-MAIN-TYPE","CT-DUP-MAIN","CT-DUP-DEFAULT","CT-DUP-OVERRIDE","XML-MALFORMED","XML-UNDECLARED-PREFIX","XML-INVALID-CHAR","STRUCT-END-P","MATH-PLACEMENT","PROTECTION-PASSWORD","HEADERSOURCE-PRESENT","REL-DUP-ID","REL-DANGLING","REL-TYPED","REL-REF-MISSING","CT-MISMATCH","CONTENTPART-TYPE","COMMENT-RANGE-COUNT","BOOKMARK-COUNT","PERM-COUNT","MOVE-RANGE-COUNT","ID-COMMENT-DUP","ID-COMMENT-REF","ID-DOCPR-DUP","ID-BOOKMARK-DUP","BOOKMARK-UNPAIRED","COMMENT-RANGE-UNPAIRED","PARAID-DUP","PARAID-VALUE","ID-REVISION-DUP","NOTE-DUP","REF-NOTE","REF-HEADER","REF-STYLE","STYLE-DUP-ID","STYLE-DUP-NAME","STYLE-RESERVED-NAME","STYLE-RESERVED-ID","STYLE-COUNT","STYLE-ID-LENGTH","FONT-DUP-NAME","PROP-DUP-NAME","NUM-DANGLING","COMMENTEX-LINK","FLD-UNBALANCED","STRUCT-TC-NO-P","STRUCT-DELTEXT","STRUCT-MOVE-UNPAIRED","CUSTOMXML-SCHEMA","NOTE-PR-LISTING","NOTE-PR-DANGLING","MEDIA-MAGIC"]}"#
    );
    let rep_default_ns = validate_bytes(&commentex_package(Some(&ext_default_ns), None));
    assert_eq!(serialize_report(&rep_default_ns), expected_default_ns);

    // Single-part C with DOCTYPE (no commentsExtended part): no pair -> no withdrawal notice, Pass.
    let cids_only = format!(
        r#"<!DOCTYPE c:commentsIds [<!ELEMENT c:commentsIds ANY>]><c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000001"/></c:commentsIds>"#
    );
    let rep_cid_only = validate_bytes(&commentex_package(None, Some(&cids_only)));
    assert_eq!(rep_cid_only.verdict, Verdict::Pass, "single-part C with Warning DOCTYPE must stay Pass: {rep_cid_only:?}");
    assert!(withdrawal_notices(&rep_cid_only).is_empty(), "single-part C must not emit pair withdrawal notice: {rep_cid_only:?}");
}

/// (g) The withdrawal notice asserts only DOCTYPE presence in the named part(s) and that
/// counterpart checks were not run — never claiming lost coverage, DOCTYPE contents, or Word behavior.
#[test]
fn inv_g_withdrawal_notice_asserts_only_doctype_presence_in_named_part() {
    let cases = [
        (
            "e-attlist",
            format!(
                r#"<!DOCTYPE e:commentsEx [<!ENTITY s "x"><!ATTLIST e:commentEx e:paraId CDATA "00000001">]><e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000001"/></e:commentsEx>"#
            ),
            format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000002"/></c:commentsIds>"#),
            "word/commentsExtended.xml contains a DOCTYPE declaration; COMMENTEX-LINK counterpart checks between word/commentsExtended.xml and word/commentsIds.xml were not run",
        ),
        (
            "c-external-pe",
            format!(r#"<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000001"/></e:commentsEx>"#),
            format!(
                r#"<!DOCTYPE c:commentsIds SYSTEM "urn:external" [<!ENTITY % pe ""><!NOTATION n PUBLIC "p">]><c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000002"/></c:commentsIds>"#
            ),
            "word/commentsIds.xml contains a DOCTYPE declaration; COMMENTEX-LINK counterpart checks between word/commentsExtended.xml and word/commentsIds.xml were not run",
        ),
        (
            "both-empty-pair",
            format!(r#"<!DOCTYPE e:commentsEx [<!ELEMENT g (%)>]><e:commentsEx xmlns:e="{NS_W15}"/>"#),
            format!(r#"<!DOCTYPE c:commentsIds SYSTEM><c:commentsIds xmlns:c="{NS_W16CID}"/>"#),
            "word/commentsExtended.xml and word/commentsIds.xml contain DOCTYPE declarations; COMMENTEX-LINK counterpart checks between word/commentsExtended.xml and word/commentsIds.xml were not run",
        ),
    ];

    let forbidden_claims = [
        "ATTLIST",
        "ENTITY",
        "NOTATION",
        "SYSTEM",
        "PUBLIC",
        "default",
        "parameter",
        "external",
        "subset",
        "paraId",
        "00000001",
        "00000002",
        "lost",
        "hidden",
        "missed",
        "unmatched",
        "entry",
        "entries",
        "applied",
        "Word",
        "open",
        "reject",
        "render",
        "expand",
    ];

    for (label, ext, cids, expected_notice) in cases {
        let report = validate_bytes(&commentex_package(Some(&ext), Some(&cids)));
        let notices = withdrawal_notices(&report);
        assert_eq!(notices, vec![expected_notice], "case {label}: unexpected withdrawal notice: {report:?}");
        // Strip the part paths before scanning prose tokens so `"word/"` does not match `"Word"`.
        let prose = notices[0].replace("word/commentsExtended.xml", "<E>").replace("word/commentsIds.xml", "<C>").to_ascii_lowercase();
        for forbidden in forbidden_claims {
            assert!(
                !prose.contains(&forbidden.to_ascii_lowercase()),
                "case {label}: withdrawal notice must not make unestablished claim `{forbidden}`: {:?}",
                notices[0]
            );
        }
    }
}

/// Supplementary invariant check: withdrawing a DOCTYPE pair preserves non-counterpart
/// COMMENTEX-LINK checks (paragraph + paraIdParent) and isolates clean pairs in other owners.
#[test]
fn inv_supplementary_parent_paragraph_and_clean_glossary_pair_preserved() {
    let main_ext = format!(
        r#"<!DOCTYPE e:commentsEx [<!ELEMENT e:commentsEx ANY>]><e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000003" e:paraIdParent="00000099"/></e:commentsEx>"#
    );
    let main_cids = format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000001"/></c:commentsIds>"#);
    let gloss_comments = format!(
        r#"<?xml version="1.0"?><w:comments xmlns:w="{NS_W}" xmlns:w14="{NS_W14}"><w:comment w:id="1"><w:p w14:paraId="00000001"/><w:p w14:paraId="00000002"/></w:comment></w:comments>"#
    );
    let gloss_ext = format!(r#"<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000001"/></e:commentsEx>"#);
    let gloss_cids = format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000002"/></c:commentsIds>"#);

    let content_types = format!(
        r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/><Override PartName="/word/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/commentsExtended.xml" ContentType="{CT_COMMENTS_EXT}"/><Override PartName="/word/commentsIds.xml" ContentType="{CT_COMMENTS_IDS}"/><Override PartName="/word/glossary/document.xml" ContentType="{CT_GLOSSARY}"/><Override PartName="/word/glossary/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/glossary/commentsExtended.xml" ContentType="{CT_COMMENTS_EXT}"/><Override PartName="/word/glossary/commentsIds.xml" ContentType="{CT_COMMENTS_IDS}"/></Types>"#,
    );
    let doc_rels = format!(
        r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="commentsExtended.xml"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="commentsIds.xml"/><Relationship Id="rG" Type="{NS_R}/glossaryDocument" Target="glossary/document.xml"/></Relationships>"#,
    );
    let gloss_rels = format!(
        r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="commentsExtended.xml"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="commentsIds.xml"/></Relationships>"#,
    );

    let bytes = zip_entries(&[
        ("[Content_Types].xml", content_types),
        (
            "_rels/.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rId1" Type="{NS_R}/officeDocument" Target="word/document.xml"/></Relationships>"#
            ),
        ),
        ("word/document.xml", format!(r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}"><w:body><w:p/></w:body></w:document>"#)),
        ("word/_rels/document.xml.rels", doc_rels),
        ("word/comments.xml", gloss_comments.clone()),
        ("word/commentsExtended.xml", main_ext),
        ("word/commentsIds.xml", main_cids),
        ("word/glossary/document.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{NS_W}"><w:docParts/></w:glossaryDocument>"#)),
        ("word/glossary/_rels/document.xml.rels", gloss_rels),
        ("word/glossary/comments.xml", gloss_comments),
        ("word/glossary/commentsExtended.xml", gloss_ext),
        ("word/glossary/commentsIds.xml", gloss_cids),
    ]);

    let report = validate_bytes(&bytes);
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    // Main owner's non-counterpart paragraph and parent findings still run.
    assert!(
        report.findings.iter().any(|f| f.rule == "COMMENTEX-LINK"
            && f.part.as_deref() == Some("word/commentsExtended.xml")
            && f.message.contains("00000003")
            && f.message.contains("comments.xml")),
        "missing paragraph finding on main E must survive withdrawal: {report:?}"
    );
    assert!(
        report.findings.iter().any(|f| f.rule == "COMMENTEX-LINK"
            && f.part.as_deref() == Some("word/commentsExtended.xml")
            && f.message.contains("paraIdParent 00000099")),
        "dangling parent finding on main E must survive withdrawal: {report:?}"
    );
    // Main owner's counterpart findings are withheld in both directions.
    assert!(
        !report.findings.iter().any(|f| f.rule == "COMMENTEX-LINK"
            && matches!(f.part.as_deref(), Some("word/commentsExtended.xml" | "word/commentsIds.xml"))
            && f.message.contains("counterpart")),
        "main owner counterpart findings must be withheld: {report:?}"
    );
    // Glossary owner's clean no-DOCTYPE pair still emits both counterpart findings.
    assert!(
        report.findings.iter().any(|f| f.rule == "COMMENTEX-LINK"
            && f.part.as_deref() == Some("word/glossary/commentsExtended.xml")
            && f.message.contains("00000001")
            && f.message.contains("counterpart")),
        "clean glossary E->C counterpart must still run: {report:?}"
    );
    assert!(
        report.findings.iter().any(|f| f.rule == "COMMENTEX-LINK"
            && f.part.as_deref() == Some("word/glossary/commentsIds.xml")
            && f.message.contains("00000002")
            && f.message.contains("counterpart")),
        "clean glossary C->E counterpart must still run: {report:?}"
    );
    // Exactly one withdrawal notice for the main pair only.
    assert_eq!(withdrawal_notices(&report).len(), 1, "{report:?}");
}
