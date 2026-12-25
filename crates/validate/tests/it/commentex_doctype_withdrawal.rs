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
const NS_DS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/customXml";
const NS_R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const NS_REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const CT_MAIN: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";
const CT_COMMENTS: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml";
const CT_COMMENTS_EXT: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsExtended+xml";
const CT_COMMENTS_IDS: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsIds+xml";
const CT_GLOSSARY: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document.glossary+xml";
const CT_CUSTOM_XML_PROPS: &str = "application/vnd.openxmlformats-officedocument.customXmlProperties+xml";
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

    // Single-part E with DOCTYPE (`default-ns` — original `7faebd0b5` mixed-namespace input,
    // byte-identical to main `2ae361dd8` base). The first child is unprefixed in the unresolved
    // default namespace, while the second child is explicitly W15 (`e:commentEx`), so main's
    // `push_comment_ex` records `00000002` and reports its missing parent `00000001`.
    let ext_default_ns = format!(
        "<!DOCTYPE e:commentsEx [\n  <!ENTITY s \"x\">\n  <!ATTLIST commentEx xmlns CDATA \"{NS_W15}\">\n]>\n<e:commentsEx xmlns:e=\"{NS_W15}\" xmlns=\"urn:vendor:&s;\">\n  <commentEx e:paraId=\"00000001\"/>\n  <e:commentEx e:paraId=\"00000002\" e:paraIdParent=\"00000001\"/>\n</e:commentsEx>"
    );
    let expected_default_ns = concat!(
        r#"{"verdict":"Pass","findings":[{"rule":"COMMENTEX-LINK","severity":"Warning","evidence":"Inferred","part":"word/commentsExtended.xml","message":"w15:commentEx paraId 00000002 has paraIdParent 00000001, which matches no commentEx paraId"},{"rule":"XML-DOCTYPE","severity":"Warning","evidence":"ByConstruction","part":"word/commentsExtended.xml","message":"word/commentsExtended.xml contains a DOCTYPE declaration"}],"coverage_notes":["w:comment id 1 in word/comments.xml is never referenced"],"checks_run":["#,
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

/// (f, additional case) Single-part E with DOCTYPE where both children are unprefixed in the
/// unresolved default namespace -> base behaviour unchanged (byte-identical to pinned base
/// `2ae361dd8`, `XML-DOCTYPE` warning only).
#[test]
fn inv_f_single_part_doctype_unprefixed_default_ns_unchanged_from_base() {
    let ext_default_ns_unprefixed = format!(
        "<!DOCTYPE e:commentsEx [\n  <!ENTITY s \"x\">\n  <!ATTLIST commentEx xmlns CDATA \"{NS_W15}\">\n]>\n<e:commentsEx xmlns:e=\"{NS_W15}\" xmlns=\"urn:vendor:&s;\">\n  <commentEx e:paraId=\"00000001\"/>\n  <commentEx e:paraId=\"00000002\" e:paraIdParent=\"00000001\"/>\n</e:commentsEx>"
    );
    let expected_default_ns_unprefixed = concat!(
        r#"{"verdict":"Pass","findings":[{"rule":"XML-DOCTYPE","severity":"Warning","evidence":"ByConstruction","part":"word/commentsExtended.xml","message":"word/commentsExtended.xml contains a DOCTYPE declaration"}],"coverage_notes":["w:comment id 1 in word/comments.xml is never referenced"],"checks_run":["#,
        r#""PKG-NOT-ZIP","PKG-DUP-ENTRY","PKG-CASE-COLLISION","PKG-NO-CONTENT-TYPES","PKG-NO-MAIN","XML-DOCTYPE","CT-UNDECLARED","CT-MAIN-TYPE","CT-DUP-MAIN","CT-DUP-DEFAULT","CT-DUP-OVERRIDE","XML-MALFORMED","XML-UNDECLARED-PREFIX","XML-INVALID-CHAR","STRUCT-END-P","MATH-PLACEMENT","PROTECTION-PASSWORD","HEADERSOURCE-PRESENT","REL-DUP-ID","REL-DANGLING","REL-TYPED","REL-REF-MISSING","CT-MISMATCH","CONTENTPART-TYPE","COMMENT-RANGE-COUNT","BOOKMARK-COUNT","PERM-COUNT","MOVE-RANGE-COUNT","ID-COMMENT-DUP","ID-COMMENT-REF","ID-DOCPR-DUP","ID-BOOKMARK-DUP","BOOKMARK-UNPAIRED","COMMENT-RANGE-UNPAIRED","PARAID-DUP","PARAID-VALUE","ID-REVISION-DUP","NOTE-DUP","REF-NOTE","REF-HEADER","REF-STYLE","STYLE-DUP-ID","STYLE-DUP-NAME","STYLE-RESERVED-NAME","STYLE-RESERVED-ID","STYLE-COUNT","STYLE-ID-LENGTH","FONT-DUP-NAME","PROP-DUP-NAME","NUM-DANGLING","COMMENTEX-LINK","FLD-UNBALANCED","STRUCT-TC-NO-P","STRUCT-DELTEXT","STRUCT-MOVE-UNPAIRED","CUSTOMXML-SCHEMA","NOTE-PR-LISTING","NOTE-PR-DANGLING","MEDIA-MAGIC"]}"#
    );
    let rep_default_ns_unprefixed = validate_bytes(&commentex_package(Some(&ext_default_ns_unprefixed), None));
    assert_eq!(serialize_report(&rep_default_ns_unprefixed), expected_default_ns_unprefixed);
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

/// Build `commentex_package` with extra trailing ZIP entries appended in exact order.
fn commentex_package_with_extras(comments_ext: Option<&str>, comments_ids: Option<&str>, extras: &[(&str, String)]) -> Vec<u8> {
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
    for (name, body) in extras {
        parts.push((*name, body.clone()));
    }
    zip_entries(&parts)
}

/// B1 (Blocker) — E selected has DOCTYPE, later case-colliding twin is clean: both counterpart
/// warnings must be withdrawn and 1 notice naming the selected E entry emitted, preserving
/// `PKG-CASE-COLLISION` and `XML-DOCTYPE`.
#[test]
fn b1_case_collision_selected_e_doctype_withholds_counterparts() {
    let e_1 = format!(r#"<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000001"/></e:commentsEx>"#);
    let e_2 = format!(r#"<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000002"/></e:commentsEx>"#);
    let c_2 = format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000002"/></c:commentsIds>"#);
    let dt_e = "<!DOCTYPE e:commentsEx [<!ELEMENT e:commentsEx ANY>]>";

    let bytes = commentex_package_with_extras(Some(&format!("{dt_e}{e_1}")), Some(&c_2), &[("WORD/COMMENTSEXTENDED.XML", e_2)]);
    let rep = validate_bytes(&bytes);
    assert_eq!(rep.verdict, Verdict::Fail, "PKG-CASE-COLLISION must keep Fail: {rep:?}");
    assert!(
        rep.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION" && f.severity == Severity::Error),
        "PKG-CASE-COLLISION must be preserved: {rep:?}"
    );
    assert!(
        rep.findings.iter().any(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/commentsExtended.xml")),
        "XML-DOCTYPE on selected E must be preserved: {rep:?}"
    );
    assert!(counterpart_findings(&rep).is_empty(), "selected DOCTYPE E must withdraw both counterpart warnings: {rep:?}");
    let notices = withdrawal_notices(&rep);
    assert_eq!(notices.len(), 1, "expected 1 withdrawal notice for selected DOCTYPE E: {rep:?}");
    assert!(notices[0].starts_with("word/commentsExtended.xml contains a DOCTYPE declaration;"), "notice must name selected E: {:?}", notices[0]);
}

/// B1 (Blocker) — Mirrored E: clean selected E, later case-colliding twin carries DOCTYPE.
/// Clean selected pair must NOT be withdrawn and zero withdrawal notices may name the selected entry.
#[test]
fn b1_case_collision_mirrored_e_twin_doctype_keeps_clean_pair() {
    let e_1 = format!(r#"<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000001"/></e:commentsEx>"#);
    let e_2 = format!(r#"<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000002"/></e:commentsEx>"#);
    let c_2 = format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000002"/></c:commentsIds>"#);
    let dt_e = "<!DOCTYPE e:commentsEx [<!ELEMENT e:commentsEx ANY>]>";

    let bytes = commentex_package_with_extras(Some(&e_1), Some(&c_2), &[("WORD/COMMENTSEXTENDED.XML", format!("{dt_e}{e_2}"))]);
    let rep = validate_bytes(&bytes);
    assert_eq!(rep.verdict, Verdict::Fail, "PKG-CASE-COLLISION must keep Fail: {rep:?}");
    assert!(
        rep.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION" && f.severity == Severity::Error),
        "PKG-CASE-COLLISION must be preserved: {rep:?}"
    );
    assert!(
        rep.findings.iter().any(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("WORD/COMMENTSEXTENDED.XML")),
        "XML-DOCTYPE on later twin E must be preserved: {rep:?}"
    );
    let cp = counterpart_findings(&rep);
    assert_eq!(cp.len(), 2, "clean selected E pair must NOT be withdrawn by later DOCTYPE twin: {rep:?}");
    assert!(cp.iter().any(|m| m.contains("00000001")), "E->C warning must survive: {rep:?}");
    assert!(cp.iter().any(|m| m.contains("00000002")), "C->E warning must survive: {rep:?}");
    assert!(withdrawal_notices(&rep).is_empty(), "clean selected pair must emit zero withdrawal notices: {rep:?}");
}

/// B1 (Blocker) — C selected has DOCTYPE, later case-colliding twin is clean.
#[test]
fn b1_case_collision_selected_c_doctype_withholds_counterparts() {
    let e_1 = format!(r#"<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000001"/></e:commentsEx>"#);
    let c_1 = format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000001"/></c:commentsIds>"#);
    let c_2 = format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000002"/></c:commentsIds>"#);
    let dt_c = "<!DOCTYPE c:commentsIds [<!ELEMENT c:commentsIds ANY>]>";

    let bytes = commentex_package_with_extras(Some(&e_1), Some(&format!("{dt_c}{c_2}")), &[("WORD/COMMENTSIDS.XML", c_1)]);
    let rep = validate_bytes(&bytes);
    assert_eq!(rep.verdict, Verdict::Fail, "PKG-CASE-COLLISION must keep Fail: {rep:?}");
    assert!(
        rep.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION" && f.severity == Severity::Error),
        "PKG-CASE-COLLISION must be preserved: {rep:?}"
    );
    assert!(
        rep.findings.iter().any(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/commentsIds.xml")),
        "XML-DOCTYPE on selected C must be preserved: {rep:?}"
    );
    assert!(counterpart_findings(&rep).is_empty(), "selected DOCTYPE C must withdraw both counterpart warnings: {rep:?}");
    let notices = withdrawal_notices(&rep);
    assert_eq!(notices.len(), 1, "expected 1 withdrawal notice for selected DOCTYPE C: {rep:?}");
    assert!(notices[0].starts_with("word/commentsIds.xml contains a DOCTYPE declaration;"), "notice must name selected C: {:?}", notices[0]);
}

/// B1 (Blocker) — Mirrored C: clean selected C, later case-colliding twin carries DOCTYPE.
#[test]
fn b1_case_collision_mirrored_c_twin_doctype_keeps_clean_pair() {
    let e_1 = format!(r#"<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000001"/></e:commentsEx>"#);
    let c_1 = format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000001"/></c:commentsIds>"#);
    let c_2 = format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000002"/></c:commentsIds>"#);
    let dt_c = "<!DOCTYPE c:commentsIds [<!ELEMENT c:commentsIds ANY>]>";

    let bytes = commentex_package_with_extras(Some(&e_1), Some(&c_2), &[("WORD/COMMENTSIDS.XML", format!("{dt_c}{c_1}"))]);
    let rep = validate_bytes(&bytes);
    assert_eq!(rep.verdict, Verdict::Fail, "PKG-CASE-COLLISION must keep Fail: {rep:?}");
    assert!(
        rep.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION" && f.severity == Severity::Error),
        "PKG-CASE-COLLISION must be preserved: {rep:?}"
    );
    assert!(
        rep.findings.iter().any(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("WORD/COMMENTSIDS.XML")),
        "XML-DOCTYPE on later twin C must be preserved: {rep:?}"
    );
    let cp = counterpart_findings(&rep);
    assert_eq!(cp.len(), 2, "clean selected C pair must NOT be withdrawn by later DOCTYPE twin: {rep:?}");
    assert!(cp.iter().any(|m| m.contains("00000001")), "E->C warning must survive: {rep:?}");
    assert!(cp.iter().any(|m| m.contains("00000002")), "C->E warning must survive: {rep:?}");
    assert!(withdrawal_notices(&rep).is_empty(), "clean selected pair must emit zero withdrawal notices: {rep:?}");
}

/// M1 (Major) — Malformed case variants (`<!doctype`, `<!DocType`) must NOT assert a DOCTYPE;
/// reports must match base byte-for-byte (Pass with both counterpart warnings, zero notices).
#[test]
fn m1_malformed_doctype_case_variants_match_base() {
    let e_body = format!(r#"<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000001"/></e:commentsEx>"#);
    let c_body = format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000002"/></c:commentsIds>"#);
    let clean_expected = serialize_report(&validate_bytes(&commentex_package(Some(&e_body), Some(&c_body))));

    for (label, ext, cids) in [
        ("e-lowercase", format!("<!doctype e:commentsEx [<!ELEMENT e:commentsEx ANY>]>{e_body}"), c_body.clone()),
        ("e-mixed-case", format!("<!DocType e:commentsEx [<!ELEMENT e:commentsEx ANY>]>{e_body}"), c_body.clone()),
        (
            "e-after-decl-lowercase",
            format!("<?xml version=\"1.0\"?>\n  <!doctype e:commentsEx [<!ELEMENT e:commentsEx ANY>]>{e_body}"),
            c_body.clone(),
        ),
        ("c-lowercase", e_body.clone(), format!("<!doctype c:commentsIds [<!ELEMENT c:commentsIds ANY>]>{c_body}")),
        ("c-mixed-case", e_body.clone(), format!("<!DocType c:commentsIds [<!ELEMENT c:commentsIds ANY>]>{c_body}")),
    ] {
        let rep = validate_bytes(&commentex_package(Some(&ext), Some(&cids)));
        assert_eq!(rep.verdict, Verdict::Pass, "{label}: malformed keyword must stay Pass: {rep:?}");
        assert_eq!(counterpart_findings(&rep).len(), 2, "{label}: both counterpart warnings must survive: {rep:?}");
        assert!(withdrawal_notices(&rep).is_empty(), "{label}: must emit zero withdrawal notices: {rep:?}");
        assert!(!rep.findings.iter().any(|f| f.rule == "XML-DOCTYPE"), "{label}: XML-DOCTYPE must stay absent: {rep:?}");
        assert_eq!(serialize_report(&rep), clean_expected, "{label}: report must match base byte-for-byte");
    }
}

/// M1 (Major) — Missing whitespace after `<!DOCTYPE` (`<!DOCTYPEe:commentsEx ...>`) must NOT
/// assert a DOCTYPE, while genuine `<!DOCTYPE` + XML whitespace (`\t`, `\r\n`) must withdraw.
#[test]
fn m1_malformed_doctype_missing_space_matches_base_and_whitespace_withdraws() {
    let e_body = format!(r#"<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000001"/></e:commentsEx>"#);
    let c_body = format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000002"/></c:commentsIds>"#);
    let clean_expected = serialize_report(&validate_bytes(&commentex_package(Some(&e_body), Some(&c_body))));

    for (label, ext, cids) in [
        ("e-missing-space", format!("<!DOCTYPEe:commentsEx [<!ELEMENT e:commentsEx ANY>]>{e_body}"), c_body.clone()),
        ("c-missing-space", e_body.clone(), format!("<!DOCTYPEc:commentsIds [<!ELEMENT c:commentsIds ANY>]>{c_body}")),
    ] {
        let rep = validate_bytes(&commentex_package(Some(&ext), Some(&cids)));
        assert_eq!(rep.verdict, Verdict::Pass, "{label}: missing space must stay Pass: {rep:?}");
        assert_eq!(counterpart_findings(&rep).len(), 2, "{label}: both counterpart warnings must survive: {rep:?}");
        assert!(withdrawal_notices(&rep).is_empty(), "{label}: must emit zero withdrawal notices: {rep:?}");
        assert!(!rep.findings.iter().any(|f| f.rule == "XML-DOCTYPE"), "{label}: XML-DOCTYPE must stay absent: {rep:?}");
        assert_eq!(serialize_report(&rep), clean_expected, "{label}: report must match base byte-for-byte");
    }

    for (label, prefix) in [
        ("valid-tab", "<?xml version=\"1.0\"?>\n<!-- prolog -->\n<!DOCTYPE\te:commentsEx [<!ELEMENT e:commentsEx ANY>]>"),
        ("valid-crlf", "<?xml version=\"1.0\"?><?pi x?><!DOCTYPE\r\ne:commentsEx [<!ELEMENT e:commentsEx ANY>]>"),
    ] {
        let rep = validate_bytes(&commentex_package(Some(&format!("{prefix}{e_body}")), Some(&c_body)));
        assert_eq!(rep.verdict, Verdict::Incomplete, "{label}: genuine DOCTYPE must withdraw: {rep:?}");
        assert!(counterpart_findings(&rep).is_empty(), "{label}: counterpart warnings must be withheld: {rep:?}");
        assert_eq!(withdrawal_notices(&rep).len(), 1, "{label}: expected 1 withdrawal notice: {rep:?}");
    }
}

/// M2 (Major): When two owners share the same E and C targets, each owner pair receives its own
/// withdrawal notice naming that owner; collapsing both owners into one notice is a defect.
#[test]
fn m2_shared_targets_across_owners_emit_per_owner_withdrawal_notices() {
    let shared_ext = format!(
        r#"<!DOCTYPE e:commentsEx [<!ELEMENT e:commentsEx ANY>]><e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000001"/></e:commentsEx>"#
    );
    let shared_cids = format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000002"/></c:commentsIds>"#);
    let comments = format!(
        r#"<?xml version="1.0"?><w:comments xmlns:w="{NS_W}" xmlns:w14="{NS_W14}"><w:comment w:id="1"><w:p w14:paraId="00000001"/><w:p w14:paraId="00000002"/></w:comment></w:comments>"#
    );

    let content_types = format!(
        r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/><Override PartName="/word/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/commentsExtended.xml" ContentType="{CT_COMMENTS_EXT}"/><Override PartName="/word/commentsIds.xml" ContentType="{CT_COMMENTS_IDS}"/><Override PartName="/word/glossary/document.xml" ContentType="{CT_GLOSSARY}"/><Override PartName="/word/glossary/comments.xml" ContentType="{CT_COMMENTS}"/></Types>"#,
    );
    let doc_rels = format!(
        r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="commentsExtended.xml"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="commentsIds.xml"/><Relationship Id="rG" Type="{NS_R}/glossaryDocument" Target="glossary/document.xml"/></Relationships>"#,
    );
    let gloss_rels = format!(
        r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="../commentsExtended.xml"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="../commentsIds.xml"/></Relationships>"#,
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
        ("word/comments.xml", comments.clone()),
        ("word/commentsExtended.xml", shared_ext),
        ("word/commentsIds.xml", shared_cids),
        ("word/glossary/document.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{NS_W}"><w:docParts/></w:glossaryDocument>"#)),
        ("word/glossary/_rels/document.xml.rels", gloss_rels),
        ("word/glossary/comments.xml", comments),
    ]);

    let report = validate_bytes(&bytes);
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(counterpart_findings(&report).is_empty(), "all four counterpart warnings must be withheld: {report:?}");
    let notices = withdrawal_notices(&report);
    assert_eq!(notices.len(), 2, "two owners sharing E and C must emit TWO withdrawal notices: {report:?}");
    assert!(
        notices.iter().any(|n| n.contains("for word/document.xml")),
        "expected a withdrawal notice naming main owner word/document.xml: {notices:?}"
    );
    assert!(
        notices.iter().any(|n| n.contains("for word/glossary/document.xml")),
        "expected a withdrawal notice naming glossary owner word/glossary/document.xml: {notices:?}"
    );
}

fn build_note_budget_pkg(unreferenced_comments: usize, include_unowned_props: bool) -> Vec<u8> {
    let mut comments_xml = format!(
        r#"<?xml version="1.0"?><w:comments xmlns:w="{NS_W}" xmlns:w14="{NS_W14}"><w:comment w:id="1"><w:p w14:paraId="00000001"/><w:p w14:paraId="00000002"/></w:comment>"#
    );
    for id in 2..=unreferenced_comments {
        comments_xml.push_str(&format!(r#"<w:comment w:id="{id}"><w:p/></w:comment>"#));
    }
    comments_xml.push_str("</w:comments>");

    let ext = format!(
        r#"<!DOCTYPE e:commentsEx [<!ELEMENT e:commentsEx ANY>]><e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000001"/></e:commentsEx>"#
    );
    let cids = format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000002"/></c:commentsIds>"#);
    let mut overrides = format!(
        r#"<Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/><Override PartName="/word/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/commentsExtended.xml" ContentType="{CT_COMMENTS_EXT}"/><Override PartName="/word/commentsIds.xml" ContentType="{CT_COMMENTS_IDS}"/>"#,
    );
    let mut parts: Vec<(&str, String)> = vec![
        (
            "_rels/.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rId1" Type="{NS_R}/officeDocument" Target="word/document.xml"/></Relationships>"#
            ),
        ),
        ("word/document.xml", format!(r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}"><w:body><w:p/></w:body></w:document>"#)),
        ("word/comments.xml", comments_xml),
        ("word/commentsExtended.xml", ext),
        ("word/commentsIds.xml", cids),
        (
            "word/_rels/document.xml.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="commentsExtended.xml"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="commentsIds.xml"/></Relationships>"#
            ),
        ),
    ];
    if include_unowned_props {
        overrides.push_str(&format!(r#"<Override PartName="/word/props.xml" ContentType="{CT_CUSTOM_XML_PROPS}"/>"#));
        parts.push((
            "word/props.xml",
            format!(
                r#"<?xml version="1.0"?><ds:datastoreItem xmlns:ds="{NS_DS}" ds:itemID="{{00000000-0000-0000-0000-000000000001}}"><ds:schemaRefs><ds:schemaRef ds:uri="urn:Missing"/></ds:schemaRefs></ds:datastoreItem>"#
            ),
        ));
    }
    parts.push((
        "[Content_Types].xml",
        format!(
            r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>{overrides}</Types>"#
        ),
    ));
    zip_entries(&parts)
}

/// M3(a) (Major): Withdrawal disclosure survives 10,000+ unreferenced comments exhausting the
/// shared ordinary coverage-note budget.
#[test]
fn m3_a_withdrawal_disclosure_survives_10000_unreferenced_comments() {
    let rep_a = validate_bytes(&build_note_budget_pkg(10_000, false));
    assert_eq!(rep_a.verdict, Verdict::Incomplete, "M3(a) verdict");
    assert!(counterpart_findings(&rep_a).is_empty(), "M3(a) counterpart findings must be withheld");
    let notices_a = withdrawal_notices(&rep_a);
    assert_eq!(notices_a.len(), 1, "M3(a) withdrawal notice must survive 10,000 unreferenced comments");
    assert!(notices_a[0].starts_with("word/commentsExtended.xml contains a DOCTYPE declaration;"), "M3(a) notice text: {:?}", notices_a[0]);

    let rep_over = validate_bytes(&build_note_budget_pkg(10_001, false));
    assert_eq!(rep_over.verdict, Verdict::Incomplete, "M3(a-overflow) verdict");
    assert_eq!(withdrawal_notices(&rep_over).len(), 1, "M3(a-overflow) withdrawal notice must survive ordinary note overflow");
    assert!(
        rep_over.coverage_notes.iter().any(|n| n.contains("coverage-note budget exhausted")),
        "M3(a-overflow) ordinary note budget overflow must still emit its truncation marker"
    );
}

/// M3(b) (Major): At 9,999 unreferenced comments plus an unowned `word/props.xml` custom XML
/// schema ref, BOTH the withdrawal disclosure AND the schema-ref coverage note survive.
#[test]
fn m3_b_withdrawal_disclosure_and_schema_note_both_survive_at_9999_comments() {
    let rep_b = validate_bytes(&build_note_budget_pkg(9_999, true));
    assert_eq!(rep_b.verdict, Verdict::Incomplete, "M3(b) verdict");
    assert!(counterpart_findings(&rep_b).is_empty(), "M3(b) counterpart findings must be withheld");
    let notices_b = withdrawal_notices(&rep_b);
    assert_eq!(notices_b.len(), 1, "M3(b) withdrawal notice must survive at 9,999 comments + schema note");
    assert!(
        rep_b.coverage_notes.iter().any(|n| n.contains("word/props.xml") && n.contains("urn:Missing")),
        "M3(b) unattached schema-ref coverage note must not be displaced by withdrawal notice"
    );
    assert!(
        !rep_b.coverage_notes.iter().any(|n| n.contains("coverage-note budget exhausted")),
        "M3(b) withdrawal notice must not consume an ordinary note slot and trigger spurious truncation"
    );
}

/// N1 (Minor — boundary pinned, behaviour kept): In a mixed package, withdrawing a noisy DOCTYPE
/// pair can free per-rule finding slots (`findings_per_rule = 5,000`) so valid clean warnings from
/// another owner that were truncated on base become visible.
#[test]
fn n1_mixed_package_withdrawal_frees_per_rule_slots_for_clean_owner() {
    let main_ext = format!(
        r#"<!DOCTYPE e:commentsEx [<!ELEMENT e:commentsEx ANY>]><e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000001"/></e:commentsEx>"#
    );
    let mut main_cids = format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}">"#);
    for _ in 0..5_001 {
        main_cids.push_str(r#"<c:commentId c:paraId="00000002"/>"#);
    }
    main_cids.push_str("</c:commentsIds>");

    let comments = format!(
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
        ("word/comments.xml", comments.clone()),
        ("word/commentsExtended.xml", main_ext),
        ("word/commentsIds.xml", main_cids),
        ("word/glossary/document.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{NS_W}"><w:docParts/></w:glossaryDocument>"#)),
        ("word/glossary/_rels/document.xml.rels", gloss_rels),
        ("word/glossary/comments.xml", comments),
        ("word/glossary/commentsExtended.xml", gloss_ext),
        ("word/glossary/commentsIds.xml", gloss_cids),
    ]);

    let report = validate_bytes(&bytes);
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert_eq!(withdrawal_notices(&report).len(), 1, "main DOCTYPE pair must emit 1 withdrawal notice: {report:?}");
    assert!(
        !report
            .findings
            .iter()
            .any(|f| f.rule == "COMMENTEX-LINK" && matches!(f.part.as_deref(), Some("word/commentsExtended.xml" | "word/commentsIds.xml"))),
        "main DOCTYPE pair counterpart warnings must be withheld: {report:?}"
    );
    assert!(
        report.findings.iter().any(|f| f.rule == "COMMENTEX-LINK"
            && f.part.as_deref() == Some("word/glossary/commentsExtended.xml")
            && f.message.contains("00000001")
            && f.message.contains("counterpart")),
        "glossary E->C clean warning must become visible once main DOCTYPE pair is withdrawn: {report:?}"
    );
    assert!(
        report.findings.iter().any(|f| f.rule == "COMMENTEX-LINK"
            && f.part.as_deref() == Some("word/glossary/commentsIds.xml")
            && f.message.contains("00000002")
            && f.message.contains("counterpart")),
        "glossary C->E clean warning must become visible once main DOCTYPE pair is withdrawn: {report:?}"
    );
}
