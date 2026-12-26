//! #10973 rev2 gate identity, mode partition, disclosure identity, shifted-offset, F2, F5, and
//! §6 demonstration tests. All pre-existing integration tests in `commentex_doctype_withdrawal.rs`
//! remain unedited.

use std::collections::HashSet;
use std::io::{Cursor, Write};

use wordcraft_validate::{Evidence, Report, Severity, Verdict, validate_bytes};

const NS_W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const NS_W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";
const NS_W15: &str = "http://schemas.microsoft.com/office/word/2012/wordml";
const NS_W16CID: &str = "http://schemas.microsoft.com/office/word/2016/wordml/cid";
const NS_MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const NS_DS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/customXml";
const NS_R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const NS_REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const NS_STRICT_OFFICE_DOC: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument";

const CT_MAIN: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";
const CT_COMMENTS: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml";
const CT_COMMENTS_EXT: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsExtended+xml";
const CT_COMMENTS_IDS: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsIds+xml";
const CT_GLOSSARY: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document.glossary+xml";
const CT_CUSTOM_XML_PROPS: &str = "application/vnd.openxmlformats-officedocument.customXmlProperties+xml";
const REL_COMMENTS_EXT: &str = "http://schemas.microsoft.com/office/2011/relationships/commentsExtended";
const REL_COMMENTS_IDS: &str = "http://schemas.microsoft.com/office/2016/09/relationships/commentsIds";
const REL_IMAGE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";

const DT_E: &str = "<!DOCTYPE e:commentsEx [<!ELEMENT e:commentsEx ANY>]>";
const DT_C: &str = "<!DOCTYPE c:commentsIds [<!ELEMENT c:commentsIds ANY>]>";

fn e_body(para_id: &str) -> String {
    format!(r#"<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="{para_id}"/></e:commentsEx>"#)
}

fn c_body(para_id: &str) -> String {
    format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="{para_id}"/></c:commentsIds>"#)
}

fn zip_raw(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, body) in entries {
        if let Err(err) = zip.start_file(*name, zip::write::SimpleFileOptions::default()) {
            panic!("failed to start zip entry {name}: {err}");
        }
        if let Err(err) = zip.write_all(body) {
            panic!("failed to write zip entry {name}: {err}");
        }
    }
    match zip.finish() {
        Ok(cursor) => cursor.into_inner(),
        Err(err) => panic!("failed to finish zip: {err}"),
    }
}

fn zip_str(entries: &[(&str, String)]) -> Vec<u8> {
    let raw: Vec<(&str, Vec<u8>)> = entries.iter().map(|(n, b)| (*n, b.as_bytes().to_vec())).collect();
    zip_raw(&raw)
}

fn encode_utf16(text: &str, little_endian: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 2);
    for unit in text.encode_utf16() {
        let bytes = if little_endian { unit.to_le_bytes() } else { unit.to_be_bytes() };
        out.extend_from_slice(&bytes);
    }
    out
}

fn default_comments_xml(count: usize) -> String {
    let mut s = format!(
        r#"<?xml version="1.0"?><w:comments xmlns:w="{NS_W}" xmlns:w14="{NS_W14}"><w:comment w:id="1"><w:p w14:paraId="00000001"/><w:p w14:paraId="00000002"/></w:comment>"#
    );
    for id in 2..=count {
        s.push_str(&format!(r#"<w:comment w:id="{id}"><w:p/></w:comment>"#));
    }
    s.push_str("</w:comments>");
    s
}

fn commentex_pkg_raw(comments_ext: Option<Vec<u8>>, comments_ids: Option<Vec<u8>>, extras: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut overrides = format!(
        r#"<Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/><Override PartName="/word/comments.xml" ContentType="{CT_COMMENTS}"/>"#
    );
    let mut rel_entries = format!(r#"<Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/>"#);
    let mut parts: Vec<(&str, Vec<u8>)> = vec![
        (
            "_rels/.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rId1" Type="{NS_R}/officeDocument" Target="word/document.xml"/></Relationships>"#
            )
            .into_bytes(),
        ),
        ("word/document.xml", format!(r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}"><w:body><w:p/></w:body></w:document>"#).into_bytes()),
        ("word/comments.xml", default_comments_xml(1).into_bytes()),
    ];
    if let Some(ext) = comments_ext {
        overrides.push_str(&format!(r#"<Override PartName="/word/commentsExtended.xml" ContentType="{CT_COMMENTS_EXT}"/>"#));
        rel_entries.push_str(&format!(r#"<Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="commentsExtended.xml"/>"#));
        parts.push(("word/commentsExtended.xml", ext));
    }
    if let Some(cids) = comments_ids {
        overrides.push_str(&format!(r#"<Override PartName="/word/commentsIds.xml" ContentType="{CT_COMMENTS_IDS}"/>"#));
        rel_entries.push_str(&format!(r#"<Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="commentsIds.xml"/>"#));
        parts.push(("word/commentsIds.xml", cids));
    }
    parts.push((
        "word/_rels/document.xml.rels",
        format!(r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}">{rel_entries}</Relationships>"#).into_bytes(),
    ));
    parts.push((
        "[Content_Types].xml",
        format!(
            r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>{overrides}</Types>"#
        )
        .into_bytes(),
    ));
    for (name, body) in extras {
        parts.push((*name, body.clone()));
    }
    zip_raw(&parts)
}

fn commentex_pkg(comments_ext: Option<&str>, comments_ids: Option<&str>, extras: &[(&str, String)]) -> Vec<u8> {
    let raw_extras: Vec<(&str, Vec<u8>)> = extras.iter().map(|(n, b)| (*n, b.as_bytes().to_vec())).collect();
    commentex_pkg_raw(comments_ext.map(|s| s.as_bytes().to_vec()), comments_ids.map(|s| s.as_bytes().to_vec()), &raw_extras)
}

fn counterpart_findings(report: &Report) -> Vec<&str> {
    report.findings.iter().filter(|f| f.rule == "COMMENTEX-LINK" && f.message.contains("counterpart")).map(|f| f.message.as_str()).collect()
}

fn all_commentex_findings(report: &Report) -> Vec<(Option<&str>, &str)> {
    report.findings.iter().filter(|f| f.rule == "COMMENTEX-LINK").map(|f| (f.part.as_deref(), f.message.as_str())).collect()
}

fn withdrawal_notices(report: &Report) -> Vec<&str> {
    report.coverage_notes.iter().filter(|n| n.contains("DOCTYPE") && n.contains("COMMENTEX-LINK counterpart")).map(String::as_str).collect()
}

fn selected_part_notes<'a>(report: &'a Report, selected_parts: &[&str]) -> Vec<&'a str> {
    report.coverage_notes.iter().filter(|n| selected_parts.iter().any(|p| n.contains(p))).map(String::as_str).collect()
}

fn serialize_report(report: &Report) -> String {
    match serde_json::to_string(report) {
        Ok(json) => json,
        Err(err) => panic!("failed to serialize Report: {err}"),
    }
}

/// Design §6 item 3: on a DOCTYPE-path twin cell (without ordinary note truncation),
/// COMMENTEX-LINK findings and notes about the selected parts MUST equal those of the same
/// package without the twin.
fn assert_matches_no_twin(label: &str, with_twin: &Report, without_twin: &Report, selected_parts: &[&str]) {
    assert_eq!(
        all_commentex_findings(with_twin),
        all_commentex_findings(without_twin),
        "{label}: COMMENTEX-LINK findings with twin must equal no-twin package\nwith_twin={with_twin:?}\nwithout_twin={without_twin:?}"
    );
    assert_eq!(
        selected_part_notes(with_twin, selected_parts),
        selected_part_notes(without_twin, selected_parts),
        "{label}: selected-part notes with twin must equal no-twin package\nwith_twin={with_twin:?}\nwithout_twin={without_twin:?}"
    );
}

fn build_note_budget_custom_pkg(unreferenced_comments: usize, ext: &str, cids: &str, include_unowned_props: bool) -> Vec<u8> {
    let mut overrides = format!(
        r#"<Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/><Override PartName="/word/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/commentsExtended.xml" ContentType="{CT_COMMENTS_EXT}"/><Override PartName="/word/commentsIds.xml" ContentType="{CT_COMMENTS_IDS}"/>"#
    );
    let mut parts: Vec<(&str, String)> = vec![
        (
            "_rels/.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rId1" Type="{NS_R}/officeDocument" Target="word/document.xml"/></Relationships>"#
            ),
        ),
        ("word/document.xml", format!(r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}"><w:body><w:p/></w:body></w:document>"#)),
        ("word/comments.xml", default_comments_xml(unreferenced_comments)),
        ("word/commentsExtended.xml", ext.to_string()),
        ("word/commentsIds.xml", cids.to_string()),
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
    zip_str(&parts)
}

fn xml_nesting(depth: usize) -> String {
    let mut s = String::with_capacity(depth * 14);
    for _ in 0..depth {
        s.push_str("<x>");
    }
    for _ in 0..depth {
        s.push_str("</x>");
    }
    s
}

// =================================================================================================
// §3.2 Entry identity (R2-1 to R2-9)
// =================================================================================================

fn assert_r2_failed_c_stop(label: &str, ext: &str, cids: &str) {
    let c1 = c_body("00000001");
    let selected = ["word/commentsExtended.xml", "word/commentsIds.xml"];
    let with_twin = validate_bytes(&commentex_pkg(Some(ext), Some(cids), &[("WORD/COMMENTSIDS.XML", c1)]));
    let without_twin = validate_bytes(&commentex_pkg(Some(ext), Some(cids), &[]));

    assert_eq!(with_twin.verdict, Verdict::Fail, "{label}: {with_twin:?}");
    assert!(counterpart_findings(&with_twin).is_empty(), "{label}: no counterparts may leak: {with_twin:?}");
    assert!(withdrawal_notices(&with_twin).is_empty(), "{label}: Stopped pair must emit zero withdrawal disclosures: {with_twin:?}");
    assert!(
        with_twin.coverage_notes.iter().any(|n| n == "word/commentsIds.xml was not fully examined; commentsIds definition absence was not checked"),
        "{label}: expected selected C skip note: {with_twin:?}"
    );
    assert_matches_no_twin(label, &with_twin, &without_twin, &selected);
}

/// R2-1: Declaring E + failed selected C (`c2<x/>`) + clean later C twin (`c1`).
#[test]
fn r2_1_declaring_e_failed_selected_c_with_clean_twin_stops() {
    let ext = format!("{DT_E}{}", e_body("00000001"));
    let cids = format!("{}<x/>", c_body("00000002"));
    assert_r2_failed_c_stop("R2-1", &ext, &cids);
}

/// R2-2: Clean E + declaring failed selected C (`d+c2<x/>`) + clean later C twin (`c1`).
#[test]
fn r2_2_declaring_failed_selected_c_with_clean_twin_stops() {
    let ext = e_body("00000001");
    let cids = format!("{DT_C}{}<x/>", c_body("00000002"));
    assert_r2_failed_c_stop("R2-2", &ext, &cids);
}

/// R2-3: Readable declaring selected E (with missing-paragraph & dangling-parent findings) + clean
/// C + malformed later E twin `<bad>`: withdraws with 1 disclosure and retains E's findings.
#[test]
fn r2_3_malformed_later_e_twin_still_withdraws_and_retains_e_findings() {
    let ext = format!(r#"{DT_E}<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000003" e:paraIdParent="00000099"/></e:commentsEx>"#);
    let c2 = c_body("00000002");
    let selected = ["word/commentsExtended.xml", "word/commentsIds.xml"];
    let without_twin = validate_bytes(&commentex_pkg(Some(&ext), Some(&c2), &[]));
    let r2_3 = validate_bytes(&commentex_pkg(Some(&ext), Some(&c2), &[("WORD/COMMENTSEXTENDED.XML", "<bad>".to_string())]));

    assert_eq!(r2_3.verdict, Verdict::Fail, "R2-3: {r2_3:?}");
    assert_eq!(withdrawal_notices(&r2_3).len(), 1, "R2-3 must disclose withdrawal: {r2_3:?}");
    assert!(
        !r2_3.coverage_notes.iter().any(|n| n.starts_with("word/commentsExtended.xml was not fully examined")),
        "R2-3 must not falsely mark selected E unexamined: {r2_3:?}"
    );
    assert!(
        r2_3.findings.iter().any(|f| f.rule == "COMMENTEX-LINK" && f.message.contains("00000003")),
        "R2-3 must retain missing-paragraph finding: {r2_3:?}"
    );
    assert!(
        r2_3.findings.iter().any(|f| f.rule == "COMMENTEX-LINK" && f.message.contains("paraIdParent 00000099")),
        "R2-3 must retain dangling-parent finding: {r2_3:?}"
    );
    assert_matches_no_twin("R2-3", &r2_3, &without_twin, &selected);
}

/// R2-4: Readable declaring selected E + clean C + depth-514 later E twin: withdraws with 1
/// disclosure, retains E's findings, and keeps the twin's own depth note against the twin.
#[test]
fn r2_4_deep_later_e_twin_still_withdraws_and_keeps_twin_depth_note() {
    let ext = format!(r#"{DT_E}<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000003" e:paraIdParent="00000099"/></e:commentsEx>"#);
    let c2 = c_body("00000002");
    let selected = ["word/commentsExtended.xml", "word/commentsIds.xml"];
    let without_twin = validate_bytes(&commentex_pkg(Some(&ext), Some(&c2), &[]));
    let deep_twin = format!(r#"<e:commentsEx xmlns:e="{NS_W15}">{}</e:commentsEx>"#, xml_nesting(513));
    let r2_4 = validate_bytes(&commentex_pkg(Some(&ext), Some(&c2), &[("WORD/COMMENTSEXTENDED.XML", deep_twin)]));

    assert_eq!(r2_4.verdict, Verdict::Fail, "R2-4: {r2_4:?}");
    assert_eq!(withdrawal_notices(&r2_4).len(), 1, "R2-4 must disclose withdrawal: {r2_4:?}");
    assert!(
        r2_4.coverage_notes.iter().any(|n| n.starts_with("WORD/COMMENTSEXTENDED.XML nests deeper than 512 elements")),
        "R2-4 must keep the twin's own depth note against the twin: {r2_4:?}"
    );
    assert_matches_no_twin("R2-4", &r2_4, &without_twin, &selected);
}

/// R2-5 to R2-9 controls: bad C twin, 3 spellings (positions 1/2/3), mixed leading slashes and
/// case, simultaneous E & C collisions, and exact leading-slash duplicate (`PKG-DUP-ENTRY`).
#[test]
fn r2_5_to_r2_9_collision_controls() {
    let e1 = e_body("00000001");
    let e2 = e_body("00000002");
    let c1 = c_body("00000001");
    let c2 = c_body("00000002");
    let selected = ["word/commentsExtended.xml", "word/commentsIds.xml"];

    // R2-5: declaring E + clean C + malformed later C twin `<bad>`.
    let r2_5_no_twin = validate_bytes(&commentex_pkg(Some(&format!("{DT_E}{e1}")), Some(&c2), &[]));
    let r2_5 = validate_bytes(&commentex_pkg(Some(&format!("{DT_E}{e1}")), Some(&c2), &[("WORD/COMMENTSIDS.XML", "<bad>".to_string())]));
    assert_eq!(withdrawal_notices(&r2_5).len(), 1, "R2-5: {r2_5:?}");
    assert_matches_no_twin("R2-5", &r2_5, &r2_5_no_twin, &selected);

    // R2-6: three spellings on E, declaration at position 1, 2, or 3.
    for pos in 1..=3usize {
        let p1 = if pos == 1 { format!("{DT_E}{e1}") } else { e1.clone() };
        let p2 = if pos == 2 { format!("{DT_E}{e2}") } else { e2.clone() };
        let p3 = if pos == 3 { format!("{DT_E}{e2}") } else { e2.clone() };
        let rep = validate_bytes(&commentex_pkg(Some(&p1), Some(&c2), &[("WORD/COMMENTSEXTENDED.XML", p2), ("Word/CommentsExtended.Xml", p3)]));
        if pos == 1 {
            assert_eq!(withdrawal_notices(&rep).len(), 1, "R2-6 pos 1 withdraws: {rep:?}");
            assert!(counterpart_findings(&rep).is_empty(), "R2-6 pos 1: {rep:?}");
        } else {
            assert!(withdrawal_notices(&rep).is_empty(), "R2-6 pos {pos} stays Base: {rep:?}");
            assert_eq!(counterpart_findings(&rep).len(), 2, "R2-6 pos {pos}: {rep:?}");
        }
    }

    // R2-7: mixed leading slashes and case — first selected entry governs.
    let rels_root = format!(
        r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rId1" Type="{NS_R}/officeDocument" Target="word/document.xml"/></Relationships>"#
    );
    let doc = format!(r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}"><w:body><w:p/></w:body></w:document>"#);
    let doc_rels = format!(
        r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="commentsExtended.xml"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="commentsIds.xml"/></Relationships>"#
    );
    let ct = format!(
        r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/><Override PartName="/word/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/commentsExtended.xml" ContentType="{CT_COMMENTS_EXT}"/><Override PartName="/word/commentsIds.xml" ContentType="{CT_COMMENTS_IDS}"/></Types>"#
    );
    let r2_7 = validate_bytes(&zip_str(&[
        ("_rels/.rels", rels_root.clone()),
        ("word/document.xml", doc.clone()),
        ("word/comments.xml", default_comments_xml(1)),
        ("/word/commentsExtended.xml", format!("{DT_E}{e1}")),
        ("word/commentsIds.xml", c2.clone()),
        ("word/_rels/document.xml.rels", doc_rels.clone()),
        ("[Content_Types].xml", ct.clone()),
        ("WORD/COMMENTSEXTENDED.XML", e2.clone()),
    ]));
    assert_eq!(withdrawal_notices(&r2_7).len(), 1, "R2-7: {r2_7:?}");
    assert!(counterpart_findings(&r2_7).is_empty(), "R2-7: {r2_7:?}");

    // R2-8: simultaneous E and C collisions (readable Withdrawn + mixed-readiness Stopped).
    let r2_8_withdrawn = validate_bytes(&commentex_pkg(
        Some(&format!("{DT_E}{e1}")),
        Some(&c2),
        &[("WORD/COMMENTSEXTENDED.XML", "<bad>".to_string()), ("WORD/COMMENTSIDS.XML", format!("{DT_C}{c1}"))],
    ));
    assert_eq!(withdrawal_notices(&r2_8_withdrawn).len(), 1, "R2-8 withdrawn: {r2_8_withdrawn:?}");
    assert!(
        withdrawal_notices(&r2_8_withdrawn)[0].starts_with("word/commentsExtended.xml contains a DOCTYPE declaration;"),
        "R2-8 withdrawn must name only selected E, not twin C: {:?}",
        withdrawal_notices(&r2_8_withdrawn)
    );
    let r2_8_stopped = validate_bytes(&commentex_pkg(
        Some(&format!("{DT_E}{e1}")),
        Some(&format!("{c2}<x/>")),
        &[("WORD/COMMENTSEXTENDED.XML", "<bad>".to_string()), ("WORD/COMMENTSIDS.XML", c1.clone())],
    ));
    assert!(withdrawal_notices(&r2_8_stopped).is_empty(), "R2-8 stopped: {r2_8_stopped:?}");
    assert!(counterpart_findings(&r2_8_stopped).is_empty(), "R2-8 stopped: {r2_8_stopped:?}");

    // R2-9: exact leading-slash duplicate (`PKG-DUP-ENTRY`, ambiguous fallback, no case-collision, no join).
    let r2_9 = validate_bytes(&commentex_pkg(Some(&format!("{DT_E}{e1}")), Some(&c2), &[("/word/commentsExtended.xml", e2)]));
    assert_eq!(r2_9.verdict, Verdict::Fail, "R2-9: {r2_9:?}");
    assert!(r2_9.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"), "R2-9 must emit PKG-DUP-ENTRY: {r2_9:?}");
    assert!(!r2_9.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION"), "R2-9 must NOT emit PKG-CASE-COLLISION: {r2_9:?}");
    assert!(counterpart_findings(&r2_9).is_empty(), "R2-9 must not join: {r2_9:?}");
    assert!(withdrawal_notices(&r2_9).is_empty(), "R2-9 must stay Base (ambiguous): {r2_9:?}");
    assert!(
        r2_9.coverage_notes.iter().any(|n| n.contains("ambiguous commentsExtended selection")),
        "R2-9 must record ambiguous selection note: {r2_9:?}"
    );
}

// =================================================================================================
// §3.3 Adjacent cells (A1a–A1e, A2–A8)
// =================================================================================================

fn assert_a1_c_stop(label: &str, cids: &str, expect_xml_doctype: bool) {
    let e1 = e_body("00000001");
    let c1 = c_body("00000001");
    let selected = ["word/commentsExtended.xml", "word/commentsIds.xml"];
    let with_twin = validate_bytes(&commentex_pkg(Some(&e1), Some(cids), &[("WORD/COMMENTSIDS.XML", c1)]));
    let without_twin = validate_bytes(&commentex_pkg(Some(&e1), Some(cids), &[]));

    assert!(counterpart_findings(&with_twin).is_empty(), "{label}: no counterparts may leak: {with_twin:?}");
    assert!(withdrawal_notices(&with_twin).is_empty(), "{label}: Stopped must not disclose withdrawal: {with_twin:?}");
    assert!(
        with_twin.coverage_notes.iter().any(|n| n == "word/commentsIds.xml was not fully examined; commentsIds definition absence was not checked"),
        "{label}: expected selected C skip note: {with_twin:?}"
    );
    if expect_xml_doctype {
        assert!(
            with_twin.findings.iter().any(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/commentsIds.xml")),
            "{label}: XML-DOCTYPE must remain graded on selected C: {with_twin:?}"
        );
    }
    assert_matches_no_twin(label, &with_twin, &without_twin, &selected);
}

/// A1a: Pre-root junk text before genuine DOCTYPE on selected C with clean C twin -> Stopped.
#[test]
fn a1a_pre_root_junk_then_genuine_doctype_on_c_stops() {
    let c2 = c_body("00000002");
    assert_a1_c_stop("A1a-junk", &format!("junk{DT_C}{c2}"), true);
}

/// A1b: Pre-root CDATA, `&amp;`, numeric ref `&#65;` between PIs, or misplaced/malformed XML
/// declaration (#11240) before genuine DOCTYPE on selected C with clean C twin -> Stopped.
#[test]
fn a1b_pre_root_cdata_or_ref_then_genuine_doctype_on_c_stops() {
    let c2 = c_body("00000002");
    assert_a1_c_stop("A1b-cdata", &format!("<![CDATA[x]]>{DT_C}{c2}"), false);
    assert_a1_c_stop("A1b-amp", &format!("&amp;{DT_C}{c2}"), false);
    assert_a1_c_stop("A1b-numref-between-pis", &format!("<!-- c --><?a x?>&#65;<?b y?>{DT_C}{c2}"), false);
    assert_a1_c_stop("A1b-misplaced-decl", &format!("<!-- c --><?xml version=\"1.0\"?>{DT_C}{c2}"), true);
    assert_a1_c_stop("A1b-malformed-decl", &format!("<?xml version=\"2.0\"?>{DT_C}{c2}"), true);
}

/// A1c: Named lowercase `<!doctype x>` (and two permissive declarations `<!doctype x><!DocType y>`)
/// before genuine DOCTYPE on selected C with clean C twin -> Stopped.
#[test]
fn a1c_named_permissive_doctype_then_genuine_doctype_on_c_stops() {
    let c2 = c_body("00000002");
    assert_a1_c_stop("A1c-named-lowercase", &format!("<!doctype x>{DT_C}{c2}"), false);
    assert_a1_c_stop("A1c-two-permissive", &format!("<!doctype x><!DocType y>{DT_C}{c2}"), false);
}

/// A1d: E-side mirror (`junk + d + e1` with clean E twin `e2`) -> Stopped with E's skip note.
#[test]
fn a1d_pre_root_junk_then_genuine_doctype_on_e_stops() {
    let e1 = e_body("00000001");
    let e2 = e_body("00000002");
    let c2 = c_body("00000002");
    let selected = ["word/commentsExtended.xml", "word/commentsIds.xml"];
    let e_a1d = format!("junk{DT_E}{e1}");
    let with_twin = validate_bytes(&commentex_pkg(Some(&e_a1d), Some(&c2), &[("WORD/COMMENTSEXTENDED.XML", e2)]));
    let without_twin = validate_bytes(&commentex_pkg(Some(&e_a1d), Some(&c2), &[]));
    assert!(counterpart_findings(&with_twin).is_empty(), "A1d: {with_twin:?}");
    assert!(withdrawal_notices(&with_twin).is_empty(), "A1d: {with_twin:?}");
    assert!(
        with_twin
            .coverage_notes
            .iter()
            .any(|n| n == "word/commentsExtended.xml was not fully examined; commentEx definition absence was not checked"),
        "A1d: expected selected E skip note: {with_twin:?}"
    );
    assert_matches_no_twin("A1d", &with_twin, &without_twin, &selected);
}

/// A1e: Nameless `<!doctype>` before a genuine declaration ends the scan with a reader error;
/// no continuation runs, bit stays false, Base mode, `XML-MALFORMED`, zero counterparts, zero
/// disclosures (tested on both C and E sides with clean twins).
#[test]
fn a1e_nameless_doctype_reader_error_does_not_continue_and_stays_base() {
    let e1 = e_body("00000001");
    let e2 = e_body("00000002");
    let c1 = c_body("00000001");
    let c2 = c_body("00000002");

    let c_rep = validate_bytes(&commentex_pkg(Some(&e1), Some(&format!("<!doctype>{DT_C}{c2}")), &[("WORD/COMMENTSIDS.XML", c1)]));
    assert!(c_rep.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/commentsIds.xml")), "A1e-C: {c_rep:?}");
    assert!(counterpart_findings(&c_rep).is_empty(), "A1e-C: {c_rep:?}");
    assert!(withdrawal_notices(&c_rep).is_empty(), "A1e-C: {c_rep:?}");

    let e_rep = validate_bytes(&commentex_pkg(Some(&format!("<!doctype>{DT_E}{e1}")), Some(&c2), &[("WORD/COMMENTSEXTENDED.XML", e2)]));
    assert!(e_rep.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/commentsExtended.xml")), "A1e-E: {e_rep:?}");
    assert!(counterpart_findings(&e_rep).is_empty(), "A1e-E: {e_rep:?}");
    assert!(withdrawal_notices(&e_rep).is_empty(), "A1e-E: {e_rep:?}");
}

/// A2: Selected declaring E fails (`d+e1<x/>`) while a clean later E twin exists (`e2`): must
/// stop with E's skip note, no withdrawal disclosure, and no paragraph/parent findings from the
/// failed E, matching the no-twin package.
#[test]
fn a2_failed_selected_e_with_clean_twin_stops_without_disclosure_or_e_findings() {
    let ext = format!(r#"{DT_E}<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000003" e:paraIdParent="00000099"/></e:commentsEx><x/>"#);
    let e2 = e_body("00000002");
    let c2 = c_body("00000002");
    let selected = ["word/commentsExtended.xml", "word/commentsIds.xml"];

    let with_twin = validate_bytes(&commentex_pkg(Some(&ext), Some(&c2), &[("WORD/COMMENTSEXTENDED.XML", e2)]));
    let without_twin = validate_bytes(&commentex_pkg(Some(&ext), Some(&c2), &[]));

    assert!(withdrawal_notices(&with_twin).is_empty(), "A2 must not disclose withdrawal: {with_twin:?}");
    assert!(all_commentex_findings(&with_twin).is_empty(), "A2 must not parse failed E or emit any COMMENTEX-LINK: {with_twin:?}");
    assert!(
        with_twin
            .coverage_notes
            .iter()
            .any(|n| n == "word/commentsExtended.xml was not fully examined; commentEx definition absence was not checked"),
        "A2 must emit selected E skip note: {with_twin:?}"
    );
    assert_matches_no_twin("A2", &with_twin, &without_twin, &selected);
}

/// A3: Selected declaring E has a dangling parent `00000009`, while a later E twin holds (1) an
/// unexamined external-entity reference, (2) an `mc:AlternateContent` containing a `commentEx`, or
/// (3) an unchecked markup-replacement entity (which marks `syntax_complete = false` on the twin):
/// selected E must read its own concrete scan record, keep the dangling-parent finding, avoid
/// false notes against selected E, and emit 1 withdrawal disclosure.
#[test]
fn a3_twin_e_entity_or_alternate_content_does_not_poison_selected_e() {
    let ext = format!(r#"{DT_E}<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000001" e:paraIdParent="00000009"/></e:commentsEx>"#);
    let c2 = c_body("00000002");
    let selected = ["word/commentsExtended.xml", "word/commentsIds.xml"];
    let without_twin = validate_bytes(&commentex_pkg(Some(&ext), Some(&c2), &[]));

    let twin_entity = format!(
        r#"<!DOCTYPE e:commentsEx [<!ENTITY ext SYSTEM "urn:external">]><e:commentsEx xmlns:e="{NS_W15}">&ext;<e:commentEx e:paraId="00000002"/></e:commentsEx>"#
    );
    let twin_unchecked_entity = format!(
        r#"<!DOCTYPE e:commentsEx [<!ENTITY entry '<e:commentEx e:paraId="00000002"/>'>]><e:commentsEx xmlns:e="{NS_W15}">&entry;</e:commentsEx>"#
    );
    let twin_alt = format!(
        r#"<e:commentsEx xmlns:e="{NS_W15}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Fallback><e:commentEx e:paraId="00000002"/></mc:Fallback></mc:AlternateContent></e:commentsEx>"#
    );

    for (label, twin) in [("A3-entity-twin", twin_entity), ("A3-unchecked-entity-twin", twin_unchecked_entity), ("A3-altcontent-twin", twin_alt)] {
        let with_twin = validate_bytes(&commentex_pkg(Some(&ext), Some(&c2), &[("WORD/COMMENTSEXTENDED.XML", twin)]));
        assert_eq!(withdrawal_notices(&with_twin).len(), 1, "{label}: {with_twin:?}");
        assert!(
            with_twin.findings.iter().any(|f| f.rule == "COMMENTEX-LINK" && f.message.contains("paraIdParent 00000009")),
            "{label}: dangling parent finding must survive: {with_twin:?}"
        );
        assert!(
            !with_twin.coverage_notes.iter().any(|n| n.starts_with("word/commentsExtended.xml uses a named entity")
                || n.starts_with("word/commentsExtended.xml was not fully examined")
                || n.starts_with("word/commentsExtended.xml contains an element treated as mc:AlternateContent")),
            "{label}: twin's entity/alt note must not attach to selected E: {with_twin:?}"
        );
        assert_matches_no_twin(label, &with_twin, &without_twin, &selected);
    }
}

/// A4 + Astra R3 charge-2 three-owner mixed-mode isolation:
/// - Main: shared clean E (with failed later E twin `<bad>`) + declaring C (with failed twin) -> Withdrawn, 1 disclosure.
/// - Glossary 1: shared clean E + declaring C with `<x/>` (with clean twin) -> Stopped on C's skip note, no disclosure, no join.
/// - Glossary 2: shared clean E + clean C (with declaring twin) -> Base, keeps base's borrowed E skip note (S1).
#[test]
fn a4_mixed_mode_shared_e_with_failed_twin_and_three_owner_isolation() {
    let e1 = e_body("00000001");
    let c1 = c_body("00000001");
    let c2 = c_body("00000002");
    let comments = default_comments_xml(1);

    let ct = format!(
        r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/><Override PartName="/word/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/commentsExtended.xml" ContentType="{CT_COMMENTS_EXT}"/><Override PartName="/word/commentsIds.xml" ContentType="{CT_COMMENTS_IDS}"/><Override PartName="/word/glossary1/document.xml" ContentType="{CT_GLOSSARY}"/><Override PartName="/word/glossary1/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/glossary1/commentsIds.xml" ContentType="{CT_COMMENTS_IDS}"/><Override PartName="/word/glossary2/document.xml" ContentType="{CT_GLOSSARY}"/><Override PartName="/word/glossary2/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/glossary2/commentsIds.xml" ContentType="{CT_COMMENTS_IDS}"/></Types>"#
    );
    let doc_rels = format!(
        r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="commentsExtended.xml"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="commentsIds.xml"/><Relationship Id="rG1" Type="{NS_R}/glossaryDocument" Target="glossary1/document.xml"/></Relationships>"#
    );
    let g_rels = format!(
        r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="../commentsExtended.xml"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="commentsIds.xml"/></Relationships>"#
    );

    let rep = validate_bytes(&zip_str(&[
        ("[Content_Types].xml", ct),
        (
            "_rels/.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rId1" Type="{NS_R}/officeDocument" Target="word/document.xml"/></Relationships>"#
            ),
        ),
        ("word/document.xml", format!(r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}"><w:body><w:p/></w:body></w:document>"#)),
        ("word/_rels/document.xml.rels", doc_rels),
        ("word/comments.xml", comments.clone()),
        ("word/commentsExtended.xml", e1),
        ("word/commentsIds.xml", format!("{DT_C}{c2}")),
        ("word/glossary1/document.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{NS_W}"><w:docParts/></w:glossaryDocument>"#)),
        ("word/glossary1/_rels/document.xml.rels", g_rels.clone()),
        ("word/glossary1/comments.xml", comments.clone()),
        ("word/glossary1/commentsIds.xml", format!("{DT_C}{c2}<x/>")),
        ("word/glossary2/document.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{NS_W}"><w:docParts/></w:glossaryDocument>"#)),
        ("word/glossary2/_rels/document.xml.rels", g_rels),
        ("word/glossary2/comments.xml", comments),
        ("word/glossary2/commentsIds.xml", c2),
        // Twins appended later in ZIP order:
        ("WORD/COMMENTSEXTENDED.XML", "<bad>".to_string()),
        ("WORD/COMMENTSIDS.XML", "<bad>".to_string()),
        ("WORD/GLOSSARY1/COMMENTSIDS.XML", c1.clone()),
        ("WORD/GLOSSARY2/COMMENTSIDS.XML", format!("{DT_C}{c1}")),
    ]));

    // Only main withdraws -> exactly 1 withdrawal disclosure naming word/commentsIds.xml.
    let notices = withdrawal_notices(&rep);
    assert_eq!(notices.len(), 1, "only main pair withdraws: {rep:?}");
    assert!(
        notices[0].starts_with("word/commentsIds.xml contains a DOCTYPE declaration;"),
        "main notice must name word/commentsIds.xml: {:?}",
        notices[0]
    );
    // Glossary 1 stops on its own C -> emits C skip note, no counterparts for glossary 1.
    assert!(
        rep.coverage_notes
            .iter()
            .any(|n| n == "word/glossary1/commentsIds.xml was not fully examined; commentsIds definition absence was not checked"),
        "glossary 1 must stop on its own C: {rep:?}"
    );
    // Glossary 2 is Base -> keeps S1 borrowed skip note on shared E, and emits no counterparts
    // because E was skipped under folded readiness.
    assert!(
        rep.coverage_notes.iter().any(|n| n == "word/commentsExtended.xml was not fully examined; commentEx definition absence was not checked"),
        "glossary 2 in Base mode keeps S1 borrowed skip note for shared E: {rep:?}"
    );
    assert!(counterpart_findings(&rep).is_empty(), "no owner should emit counterpart warnings: {rep:?}");
}

/// A5, A6, A7 (S1 surrendered cells): pairs with no prolog DOCTYPE on either selected entry and
/// singletons stay in Base mode, matching base behavior.
#[test]
fn a5_a6_a7_s1_surrendered_cells_keep_base_behavior() {
    let e1 = e_body("00000001");
    let c1 = c_body("00000001");
    let c2 = c_body("00000002");

    // A5: no DOCTYPE, C = c2<x/>, clean C twin c1 -> Base (borrows twin readability, emits both warnings).
    let a5 = validate_bytes(&commentex_pkg(Some(&e1), Some(&format!("{c2}<x/>")), &[("WORD/COMMENTSIDS.XML", c1.clone())]));
    assert!(withdrawal_notices(&a5).is_empty(), "A5: {a5:?}");
    assert_eq!(counterpart_findings(&a5).len(), 2, "A5 keeps Base behavior (S1): {a5:?}");

    // A6: post-root DOCTYPE (`c2 + d`), clean C twin `c1` -> Base, no XML-DOCTYPE finding.
    let a6 = validate_bytes(&commentex_pkg(Some(&e1), Some(&format!("{c2}{DT_C}")), &[("WORD/COMMENTSIDS.XML", c1)]));
    assert!(withdrawal_notices(&a6).is_empty(), "A6: {a6:?}");
    assert!(!a6.findings.iter().any(|f| f.rule == "XML-DOCTYPE"), "A6 has no prolog XML-DOCTYPE: {a6:?}");
    assert_eq!(counterpart_findings(&a6).len(), 2, "A6 keeps Base behavior (S1): {a6:?}");

    // A7: single-part E = d+e1, no C, twin E `<bad>` -> Base, keeps base's borrowed skip note.
    let a7 = validate_bytes(&commentex_pkg(Some(&format!("{DT_E}{e1}")), None, &[("WORD/COMMENTSEXTENDED.XML", "<bad>".to_string())]));
    assert!(withdrawal_notices(&a7).is_empty(), "A7 singleton must not withdraw: {a7:?}");
    assert!(
        a7.coverage_notes.iter().any(|n| n == "word/commentsExtended.xml was not fully examined; commentEx definition absence was not checked"),
        "A7 singleton keeps base's borrowed skip note (S1): {a7:?}"
    );
}

/// A8: Selected C cannot be decoded (invalid UTF-8 after a readable DOCTYPE prefix), with a clean
/// C twin: no scan record exists for C -> no join and C's own skip note is emitted (both when E is
/// clean -> Base, and when E declares -> Stopped).
#[test]
fn a8_undecodable_selected_c_with_doctype_prefix_and_clean_twin_does_not_join() {
    let e1 = e_body("00000001");
    let c1 = c_body("00000001").into_bytes();
    let mut bad_c = format!("{DT_C}{}", c_body("00000002")).into_bytes();
    bad_c.push(0xFF); // invalid UTF-8

    for (label, ext) in [("A8-E-clean", e1.as_bytes().to_vec()), ("A8-E-declares", format!("{DT_E}{e1}").into_bytes())] {
        let rep = validate_bytes(&commentex_pkg_raw(Some(ext), Some(bad_c.clone()), &[("WORD/COMMENTSIDS.XML", c1.clone())]));
        assert!(counterpart_findings(&rep).is_empty(), "{label}: must not join: {rep:?}");
        assert!(withdrawal_notices(&rep).is_empty(), "{label}: must not emit withdrawal disclosure: {rep:?}");
        assert!(
            rep.coverage_notes.iter().any(|n| n == "word/commentsIds.xml was not fully examined; commentsIds definition absence was not checked"),
            "{label}: expected C skip note: {rep:?}"
        );
    }
}

// =================================================================================================
// §3.5 Disclosure identity (M2-2 to M2-7)
// =================================================================================================

/// M2-2: Three owners where main and glossary1 share (E, C), and glossary2 shares E while its C is
/// named `word/commentsIds.xml for word/document.xml` (with literal spaces): all 3 owners must
/// receive distinct disclosures, and the third quotes the non-plain C path.
#[test]
fn m2_2_three_owner_embedded_for_collision_emits_three_distinct_quoted_notices() {
    let ext = format!("{DT_E}{}", e_body("00000001"));
    let c2 = c_body("00000002");
    let comments = default_comments_xml(1);

    let ct = format!(
        r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="{CT_COMMENTS_IDS}"/><Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/><Override PartName="/word/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/commentsExtended.xml" ContentType="{CT_COMMENTS_EXT}"/><Override PartName="/word/glossary/document.xml" ContentType="{CT_GLOSSARY}"/><Override PartName="/word/glossary/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/glossary2/document.xml" ContentType="{CT_GLOSSARY}"/><Override PartName="/word/glossary2/comments.xml" ContentType="{CT_COMMENTS}"/></Types>"#
    );
    let doc_rels = format!(
        r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="commentsExtended.xml"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="commentsIds.xml"/><Relationship Id="rG" Type="{NS_R}/glossaryDocument" Target="glossary/document.xml"/></Relationships>"#
    );
    let g1_rels = format!(
        r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="../commentsExtended.xml"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="../commentsIds.xml"/></Relationships>"#
    );
    let g2_rels = format!(
        r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="../commentsExtended.xml"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="../commentsIds.xml for word/document.xml"/></Relationships>"#
    );

    let rep = validate_bytes(&zip_str(&[
        ("[Content_Types].xml", ct),
        (
            "_rels/.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rId1" Type="{NS_R}/officeDocument" Target="word/document.xml"/></Relationships>"#
            ),
        ),
        ("word/document.xml", format!(r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}"><w:body><w:p/></w:body></w:document>"#)),
        ("word/_rels/document.xml.rels", doc_rels),
        ("word/comments.xml", comments.clone()),
        ("word/commentsExtended.xml", ext),
        ("word/commentsIds.xml", c2.clone()),
        ("word/commentsIds.xml for word/document.xml", c2),
        ("word/glossary/document.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{NS_W}"><w:docParts/></w:glossaryDocument>"#)),
        ("word/glossary/_rels/document.xml.rels", g1_rels),
        ("word/glossary/comments.xml", comments.clone()),
        ("word/glossary2/document.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{NS_W}"><w:docParts/></w:glossaryDocument>"#)),
        ("word/glossary2/_rels/document.xml.rels", g2_rels),
        ("word/glossary2/comments.xml", comments),
    ]));

    assert_eq!(rep.verdict, Verdict::Incomplete, "M2-2: {rep:?}");
    assert!(counterpart_findings(&rep).is_empty(), "M2-2: {rep:?}");
    let notices = withdrawal_notices(&rep);
    assert_eq!(notices.len(), 3, "M2-2 must emit 3 disclosures for 3 withdrawn owners: {notices:?}");
    let unique: HashSet<&str> = notices.iter().copied().collect();
    assert_eq!(unique.len(), 3, "M2-2 all 3 disclosures must have distinct text: {notices:?}");
    assert!(
        notices.iter().any(|n| n.ends_with(r#"and "word/commentsIds.xml for word/document.xml" were not run"#)),
        "M2-2 third owner must quote non-plain C path: {notices:?}"
    );
}

/// M2-3: Two independent owners whose part names contain `" and "` such that raw rendering would
/// collapse both pairs into `word/a.ex and word/b.ex and word/c.cid`: must emit 2 distinct quoted
/// disclosures.
#[test]
fn m2_3_two_owner_embedded_and_collision_emits_two_distinct_quoted_notices() {
    let e_dt = format!("{DT_E}{}", e_body("00000001"));
    let c_dt = format!("{DT_C}{}", c_body("00000002"));
    let comments = default_comments_xml(1);

    let ct = format!(
        r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="ex" ContentType="{CT_COMMENTS_EXT}"/><Default Extension="cid" ContentType="{CT_COMMENTS_IDS}"/><Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/><Override PartName="/word/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/glossary/document.xml" ContentType="{CT_GLOSSARY}"/><Override PartName="/word/glossary/comments.xml" ContentType="{CT_COMMENTS}"/></Types>"#
    );
    let doc_rels = format!(
        r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="/word/a.ex"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="/word/b.ex and word/c.cid"/><Relationship Id="rG" Type="{NS_R}/glossaryDocument" Target="glossary/document.xml"/></Relationships>"#
    );
    let g_rels = format!(
        r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="/word/a.ex and word/b.ex"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="/word/c.cid"/></Relationships>"#
    );

    let rep = validate_bytes(&zip_str(&[
        ("[Content_Types].xml", ct),
        (
            "_rels/.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rId1" Type="{NS_R}/officeDocument" Target="word/document.xml"/></Relationships>"#
            ),
        ),
        ("word/document.xml", format!(r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}"><w:body><w:p/></w:body></w:document>"#)),
        ("word/_rels/document.xml.rels", doc_rels),
        ("word/comments.xml", comments.clone()),
        ("word/a.ex", e_dt.clone()),
        ("word/b.ex and word/c.cid", c_dt.clone()),
        ("word/a.ex and word/b.ex", e_dt),
        ("word/c.cid", c_dt),
        ("word/glossary/document.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{NS_W}"><w:docParts/></w:glossaryDocument>"#)),
        ("word/glossary/_rels/document.xml.rels", g_rels),
        ("word/glossary/comments.xml", comments),
    ]));

    assert_eq!(rep.verdict, Verdict::Incomplete, "M2-3: {rep:?}");
    assert!(counterpart_findings(&rep).is_empty(), "M2-3: {rep:?}");
    let notices = withdrawal_notices(&rep);
    assert_eq!(notices.len(), 2, "M2-3 must emit 2 disclosures: {notices:?}");
    assert_eq!(
        notices[0],
        r#"word/a.ex and "word/b.ex and word/c.cid" contain DOCTYPE declarations; COMMENTEX-LINK counterpart checks between word/a.ex and "word/b.ex and word/c.cid" were not run"#
    );
    assert_eq!(
        notices[1],
        r#""word/a.ex and word/b.ex" and word/c.cid contain DOCTYPE declarations; COMMENTEX-LINK counterpart checks between "word/a.ex and word/b.ex" and word/c.cid were not run"#
    );
}

/// M2-4 & M2-5: Plain-name 2-owner matrix (all 12 combinations of share {neither, E, C, both} x
/// decl {E, C, both}) and 3-owner sharing controls emit one unquoted disclosure per owner.
#[test]
fn m2_4_and_m2_5_two_and_three_owner_plain_sharing_matrix() {
    let e1 = e_body("00000001");
    let c2 = c_body("00000002");
    let comments = default_comments_xml(1);

    for share_e in [false, true] {
        for share_c in [false, true] {
            for (decl_e, decl_c) in [(true, false), (false, true), (true, true)] {
                let main_e = if decl_e { format!("{DT_E}{e1}") } else { e1.clone() };
                let main_c = if decl_c { format!("{DT_C}{c2}") } else { c2.clone() };
                let g_e_target = if share_e { "../commentsExtended.xml" } else { "commentsExtended.xml" };
                let g_c_target = if share_c { "../commentsIds.xml" } else { "commentsIds.xml" };

                let mut overrides = format!(
                    r#"<Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/><Override PartName="/word/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/commentsExtended.xml" ContentType="{CT_COMMENTS_EXT}"/><Override PartName="/word/commentsIds.xml" ContentType="{CT_COMMENTS_IDS}"/><Override PartName="/word/glossary/document.xml" ContentType="{CT_GLOSSARY}"/><Override PartName="/word/glossary/comments.xml" ContentType="{CT_COMMENTS}"/>"#
                );
                let mut parts: Vec<(&str, String)> = vec![
                    (
                        "_rels/.rels",
                        format!(
                            r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rId1" Type="{NS_R}/officeDocument" Target="word/document.xml"/></Relationships>"#
                        ),
                    ),
                    ("word/document.xml", format!(r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}"><w:body><w:p/></w:body></w:document>"#)),
                    (
                        "word/_rels/document.xml.rels",
                        format!(
                            r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="commentsExtended.xml"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="commentsIds.xml"/><Relationship Id="rG" Type="{NS_R}/glossaryDocument" Target="glossary/document.xml"/></Relationships>"#
                        ),
                    ),
                    ("word/comments.xml", comments.clone()),
                    ("word/commentsExtended.xml", main_e.clone()),
                    ("word/commentsIds.xml", main_c.clone()),
                    (
                        "word/glossary/document.xml",
                        format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{NS_W}"><w:docParts/></w:glossaryDocument>"#),
                    ),
                    (
                        "word/glossary/_rels/document.xml.rels",
                        format!(
                            r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="{g_e_target}"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="{g_c_target}"/></Relationships>"#
                        ),
                    ),
                    ("word/glossary/comments.xml", comments.clone()),
                ];
                if !share_e {
                    overrides.push_str(&format!(r#"<Override PartName="/word/glossary/commentsExtended.xml" ContentType="{CT_COMMENTS_EXT}"/>"#));
                    parts.push(("word/glossary/commentsExtended.xml", main_e));
                }
                if !share_c {
                    overrides.push_str(&format!(r#"<Override PartName="/word/glossary/commentsIds.xml" ContentType="{CT_COMMENTS_IDS}"/>"#));
                    parts.push(("word/glossary/commentsIds.xml", main_c));
                }
                parts.push((
                    "[Content_Types].xml",
                    format!(
                        r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>{overrides}</Types>"#
                    ),
                ));
                let rep = validate_bytes(&zip_str(&parts));
                let notices = withdrawal_notices(&rep);
                assert_eq!(notices.len(), 2, "M2-4 ({share_e},{share_c},{decl_e},{decl_c}): {notices:?}");
                assert!(notices.iter().all(|n| !n.contains('"')), "M2-4 plain names stay unquoted: {notices:?}");
                assert_eq!(
                    notices.iter().all(|n| n.contains(" for ")),
                    share_e && share_c,
                    "M2-4 scope only when both E and C are shared: {notices:?}"
                );
            }
        }
    }

    // M2-5: three owners sharing both E and C -> 3 distinct unquoted owner-qualified notices.
    let ct3 = format!(
        r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/><Override PartName="/word/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/commentsExtended.xml" ContentType="{CT_COMMENTS_EXT}"/><Override PartName="/word/commentsIds.xml" ContentType="{CT_COMMENTS_IDS}"/><Override PartName="/word/g1/document.xml" ContentType="{CT_GLOSSARY}"/><Override PartName="/word/g1/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/g2/document.xml" ContentType="{CT_GLOSSARY}"/><Override PartName="/word/g2/comments.xml" ContentType="{CT_COMMENTS}"/></Types>"#
    );
    let g_rels = format!(
        r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="../commentsExtended.xml"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="../commentsIds.xml"/></Relationships>"#
    );
    let rep3 = validate_bytes(&zip_str(&[
        ("[Content_Types].xml", ct3),
        (
            "_rels/.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rId1" Type="{NS_R}/officeDocument" Target="word/document.xml"/></Relationships>"#
            ),
        ),
        ("word/document.xml", format!(r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}"><w:body><w:p/></w:body></w:document>"#)),
        (
            "word/_rels/document.xml.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="commentsExtended.xml"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="commentsIds.xml"/><Relationship Id="rG" Type="{NS_R}/glossaryDocument" Target="g1/document.xml"/></Relationships>"#
            ),
        ),
        ("word/comments.xml", comments.clone()),
        ("word/commentsExtended.xml", format!("{DT_E}{e1}")),
        ("word/commentsIds.xml", c2),
        ("word/g1/document.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{NS_W}"><w:docParts/></w:glossaryDocument>"#)),
        ("word/g1/_rels/document.xml.rels", g_rels.clone()),
        ("word/g1/comments.xml", comments.clone()),
        ("word/g2/document.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{NS_W}"><w:docParts/></w:glossaryDocument>"#)),
        ("word/g2/_rels/document.xml.rels", g_rels),
        ("word/g2/comments.xml", comments),
    ]));
    let notices3 = withdrawal_notices(&rep3);
    assert_eq!(notices3.len(), 3, "M2-5: {notices3:?}");
    let unique3: HashSet<&str> = notices3.iter().copied().collect();
    assert_eq!(unique3.len(), 3, "M2-5 distinct notices: {notices3:?}");
    assert!(notices3.iter().all(|n| !n.contains('"')), "M2-5 plain names stay unquoted: {notices3:?}");
}

/// M2-6, M2-7, and same-entry E=C:
/// - `W = 1` (single owner OR multi-owner with only 1 withdrawn pair): raw text even with space/`"`/`\`.
/// - `W >= 2`: non-plain names (including shared owner roots) are quoted with `\` and `"` escaped;
///   plain names remain raw.
/// - Same concrete entry selected for both E and C: singular template.
#[test]
fn m2_6_and_m2_7_quoting_threshold_and_escaping_rules() {
    let e_dt = format!("{DT_E}{}", e_body("00000001"));
    let e_clean = e_body("00000001");
    let c_clean = c_body("00000002");
    let comments = default_comments_xml(1);

    let build_two_owner_quoting = |glossary_withdrawn: bool| -> Report {
        let g_e = if glossary_withdrawn { e_dt.clone() } else { e_clean.clone() };
        let ct = format!(
            r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="ex" ContentType="{CT_COMMENTS_EXT}"/><Default Extension="cid" ContentType="{CT_COMMENTS_IDS}"/><Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/><Override PartName="/word/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/glossary/document.xml" ContentType="{CT_GLOSSARY}"/><Override PartName="/word/glossary/comments.xml" ContentType="{CT_COMMENTS}"/></Types>"#
        );
        let doc_rels = format!(
            r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="/word/a %22q%22%5cb.ex"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="/word/plain.cid"/><Relationship Id="rG" Type="{NS_R}/glossaryDocument" Target="glossary/document.xml"/></Relationships>"#
        );
        let g_rels = format!(
            r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="/word/g.ex"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="/word/g.cid"/></Relationships>"#
        );
        validate_bytes(&zip_str(&[
            ("[Content_Types].xml", ct),
            (
                "_rels/.rels",
                format!(
                    r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rId1" Type="{NS_R}/officeDocument" Target="word/document.xml"/></Relationships>"#
                ),
            ),
            ("word/document.xml", format!(r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}"><w:body><w:p/></w:body></w:document>"#)),
            ("word/_rels/document.xml.rels", doc_rels),
            ("word/comments.xml", comments.clone()),
            (r#"word/a "q"\b.ex"#, e_dt.clone()),
            ("word/plain.cid", c_clean.clone()),
            (
                "word/glossary/document.xml",
                format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{NS_W}"><w:docParts/></w:glossaryDocument>"#),
            ),
            ("word/glossary/_rels/document.xml.rels", g_rels),
            ("word/glossary/comments.xml", comments.clone()),
            ("word/g.ex", g_e),
            ("word/g.cid", c_clean.clone()),
        ]))
    };

    // M2-6: W = 1 among two owners -> raw name (no quoting/escaping).
    let rep_w1 = build_two_owner_quoting(false);
    let notices_w1 = withdrawal_notices(&rep_w1);
    assert_eq!(notices_w1.len(), 1, "M2-6: {notices_w1:?}");
    assert_eq!(
        notices_w1[0],
        r#"word/a "q"\b.ex contains a DOCTYPE declaration; COMMENTEX-LINK counterpart checks between word/a "q"\b.ex and word/plain.cid were not run"#
    );

    // M2-7: W = 2 -> non-plain name quoted with `\` and `"` escaped; plain second pair raw.
    let rep_w2 = build_two_owner_quoting(true);
    let notices_w2 = withdrawal_notices(&rep_w2);
    assert_eq!(notices_w2.len(), 2, "M2-7: {notices_w2:?}");
    assert_eq!(
        notices_w2[0],
        r#""word/a \"q\"\\b.ex" contains a DOCTYPE declaration; COMMENTEX-LINK counterpart checks between "word/a \"q\"\\b.ex" and word/plain.cid were not run"#
    );
    assert_eq!(
        notices_w2[1],
        "word/g.ex contains a DOCTYPE declaration; COMMENTEX-LINK counterpart checks between word/g.ex and word/g.cid were not run"
    );

    // M2-7 shared owner root with whitespace -> owner root quoted under W >= 2.
    let ct_space_root = format!(
        r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/><Override PartName="/word/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/commentsExtended.xml" ContentType="{CT_COMMENTS_EXT}"/><Override PartName="/word/commentsIds.xml" ContentType="{CT_COMMENTS_IDS}"/><Override PartName="/word/glossary%201/document.xml" ContentType="{CT_GLOSSARY}"/><Override PartName="/word/glossary 1/document.xml" ContentType="{CT_GLOSSARY}"/><Override PartName="/word/glossary 1/comments.xml" ContentType="{CT_COMMENTS}"/></Types>"#
    );
    let rep_root = validate_bytes(&zip_str(&[
        ("[Content_Types].xml", ct_space_root),
        (
            "_rels/.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rId1" Type="{NS_R}/officeDocument" Target="word/document.xml"/></Relationships>"#
            ),
        ),
        ("word/document.xml", format!(r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}"><w:body><w:p/></w:body></w:document>"#)),
        (
            "word/_rels/document.xml.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="commentsExtended.xml"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="commentsIds.xml"/></Relationships>"#
            ),
        ),
        ("word/comments.xml", comments.clone()),
        ("word/commentsExtended.xml", e_dt.clone()),
        ("word/commentsIds.xml", c_clean.clone()),
        ("word/glossary 1/document.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{NS_W}"><w:docParts/></w:glossaryDocument>"#)),
        (
            "word/glossary 1/_rels/document.xml.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="../commentsExtended.xml"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="../commentsIds.xml"/></Relationships>"#
            ),
        ),
        ("word/glossary 1/comments.xml", comments.clone()),
    ]));
    let root_notices = withdrawal_notices(&rep_root);
    assert_eq!(root_notices.len(), 2, "M2-7 space owner root: {root_notices:?}");
    assert!(
        root_notices.iter().any(|n| n.ends_with(r#"for "word/glossary 1/document.xml" were not run"#)),
        "M2-7 non-plain owner root must be quoted: {root_notices:?}"
    );

    // Same entry selected for both E and C -> singular template ("contains a DOCTYPE declaration").
    let same_entry_rep = validate_bytes(&zip_str(&[
        (
            "_rels/.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rId1" Type="{NS_R}/officeDocument" Target="word/document.xml"/></Relationships>"#
            ),
        ),
        ("word/document.xml", format!(r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}"><w:body><w:p/></w:body></w:document>"#)),
        ("word/comments.xml", comments),
        ("word/shared.xml", e_dt),
        (
            "word/_rels/document.xml.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="shared.xml"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="shared.xml"/></Relationships>"#
            ),
        ),
        (
            "[Content_Types].xml",
            format!(
                r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/><Override PartName="/word/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/shared.xml" ContentType="{CT_COMMENTS_EXT}"/></Types>"#
            ),
        ),
    ]));
    let same_notices = withdrawal_notices(&same_entry_rep);
    assert_eq!(
        same_notices,
        vec![
            "word/shared.xml contains a DOCTYPE declaration; COMMENTEX-LINK counterpart checks between word/shared.xml and word/shared.xml were not run"
        ]
    );
}

// =================================================================================================
// §3.6 Closed-mechanism constraint cells (M1-1 to M1-4, M3-4, M3-5, F5)
// =================================================================================================

/// M1-1 (36 malformed-keyword reports), M1-2 (60 whitespace controls + UTF-16LE/BE + UTF-8 BOM),
/// and M1-3 (comment/PI lookalikes).
#[test]
fn m1_1_to_m1_3_full_malformed_36_and_whitespace_60_grids_plus_lookalikes() {
    let e1 = e_body("00000001");
    let c2 = c_body("00000002");
    let clean_json = serialize_report(&validate_bytes(&commentex_pkg(Some(&e1), Some(&c2), &[])));

    let prefixes = [
        ("start", ""),
        ("decl", r#"<?xml version="1.0"?>"#),
        ("comment", "<!-- prolog -->"),
        ("pi", "<?pi x?>"),
        ("ws", " \t\r\n "),
        ("bom", "\u{feff}"),
    ];

    // M1-1: 3 malformed spellings x 6 prefixes x 2 sides = 36 reports, all byte-identical to clean Base.
    let mut m1_1_count = 0usize;
    for (p_name, prefix) in prefixes {
        for (k_name, e_kw, c_kw) in [
            ("lower", "<!doctype e:commentsEx [<!ELEMENT e:commentsEx ANY>]>", "<!doctype c:commentsIds [<!ELEMENT c:commentsIds ANY>]>"),
            ("mixed", "<!DocType e:commentsEx [<!ELEMENT e:commentsEx ANY>]>", "<!DocType c:commentsIds [<!ELEMENT c:commentsIds ANY>]>"),
            ("nospace", "<!DOCTYPEe:commentsEx [<!ELEMENT e:commentsEx ANY>]>", "<!DOCTYPEc:commentsIds [<!ELEMENT c:commentsIds ANY>]>"),
        ] {
            let rep_e = validate_bytes(&commentex_pkg(Some(&format!("{prefix}{e_kw}{e1}")), Some(&c2), &[]));
            assert_eq!(serialize_report(&rep_e), clean_json, "M1-1 E {p_name}/{k_name}");
            let rep_c = validate_bytes(&commentex_pkg(Some(&e1), Some(&format!("{prefix}{c_kw}{c2}")), &[]));
            assert_eq!(serialize_report(&rep_c), clean_json, "M1-1 C {p_name}/{k_name}");
            m1_1_count += 2;
        }
    }
    assert_eq!(m1_1_count, 36);

    // M1-2: 5 whitespace chars x 6 prefixes x 2 sides = 60 controls, all Withdrawn with 1 notice.
    let mut m1_2_count = 0usize;
    for (p_name, prefix) in prefixes {
        for (w_name, ws) in [("sp", " "), ("tab", "\t"), ("cr", "\r"), ("lf", "\n"), ("crlf", "\r\n")] {
            let e_dt = format!("{prefix}<!DOCTYPE{ws}e:commentsEx [<!ELEMENT e:commentsEx ANY>]>{e1}");
            let rep_e = validate_bytes(&commentex_pkg(Some(&e_dt), Some(&c2), &[]));
            assert_eq!(rep_e.verdict, Verdict::Incomplete, "M1-2 E {p_name}/{w_name}");
            assert!(counterpart_findings(&rep_e).is_empty(), "M1-2 E {p_name}/{w_name}");
            assert_eq!(withdrawal_notices(&rep_e).len(), 1, "M1-2 E {p_name}/{w_name}");

            let c_dt = format!("{prefix}<!DOCTYPE{ws}c:commentsIds [<!ELEMENT c:commentsIds ANY>]>{c2}");
            let rep_c = validate_bytes(&commentex_pkg(Some(&e1), Some(&c_dt), &[]));
            assert_eq!(rep_c.verdict, Verdict::Incomplete, "M1-2 C {p_name}/{w_name}");
            assert!(counterpart_findings(&rep_c).is_empty(), "M1-2 C {p_name}/{w_name}");
            assert_eq!(withdrawal_notices(&rep_c).len(), 1, "M1-2 C {p_name}/{w_name}");
            m1_2_count += 2;
        }
    }
    assert_eq!(m1_2_count, 60);

    // M1-3: comment and PI lookalikes stay Base.
    for (label, lookalike) in [("comment", "<!-- <!DOCTYPE x [<!ELEMENT x ANY>]> -->"), ("pi", "<?pi <!DOCTYPE x [<!ELEMENT x ANY>]> ?>")] {
        let rep_e = validate_bytes(&commentex_pkg(Some(&format!("{lookalike}{e1}")), Some(&c2), &[]));
        assert_eq!(serialize_report(&rep_e), clean_json, "M1-3 E {label}");
        let rep_c = validate_bytes(&commentex_pkg(Some(&e1), Some(&format!("{lookalike}{c2}")), &[]));
        assert_eq!(serialize_report(&rep_c), clean_json, "M1-3 C {label}");
    }
}

/// M1-4: Entity-used lowercase (`<!doctype`) and mixed-case (`<!DocType`) declarations resolve the
/// entity as on base (Pass, both warnings, no withdrawal); uppercase `<!DOCTYPE` is the contrast
/// (Withdrawn, Fail from `XML-DOCTYPE` Error).
#[test]
fn m1_4_entity_used_lowercase_and_mixed_case_keep_base_versus_uppercase_withdraws() {
    let e1 = e_body("00000001");
    let c2 = c_body("00000002");
    let e_with_ref = format!(r#"<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000001"/>&hello;</e:commentsEx>"#);
    let c_with_ref = format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000002"/>&hello;</c:commentsIds>"#);

    for (label, kw) in [("lower", "<!doctype"), ("mixed", "<!DocType")] {
        let c_xml = format!(r#"{kw} c:commentsIds [<!ENTITY hello "World">]>{c_with_ref}"#);
        let rep_c = validate_bytes(&commentex_pkg(Some(&e1), Some(&c_xml), &[]));
        assert_eq!(rep_c.verdict, Verdict::Pass, "M1-4 C {label}: {rep_c:?}");
        assert_eq!(counterpart_findings(&rep_c).len(), 2, "M1-4 C {label}: {rep_c:?}");
        assert!(withdrawal_notices(&rep_c).is_empty(), "M1-4 C {label}: {rep_c:?}");

        let e_xml = format!(r#"{kw} e:commentsEx [<!ENTITY hello "World">]>{e_with_ref}"#);
        let rep_e = validate_bytes(&commentex_pkg(Some(&e_xml), Some(&c2), &[]));
        assert_eq!(rep_e.verdict, Verdict::Pass, "M1-4 E {label}: {rep_e:?}");
        assert_eq!(counterpart_findings(&rep_e).len(), 2, "M1-4 E {label}: {rep_e:?}");
        assert!(withdrawal_notices(&rep_e).is_empty(), "M1-4 E {label}: {rep_e:?}");
    }

    // Uppercase contrast: Withdrawn + Fail from XML-DOCTYPE Error.
    let c_upper = format!(r#"<!DOCTYPE c:commentsIds [<!ENTITY hello "World">]>{c_with_ref}"#);
    let rep_c_up = validate_bytes(&commentex_pkg(Some(&e1), Some(&c_upper), &[]));
    assert_eq!(rep_c_up.verdict, Verdict::Fail, "M1-4 C upper: {rep_c_up:?}");
    assert!(counterpart_findings(&rep_c_up).is_empty(), "M1-4 C upper: {rep_c_up:?}");
    assert_eq!(withdrawal_notices(&rep_c_up).len(), 1, "M1-4 C upper: {rep_c_up:?}");
    assert!(rep_c_up.findings.iter().any(|f| f.rule == "XML-DOCTYPE" && f.severity == Severity::Error), "M1-4 C upper: {rep_c_up:?}");

    let e_upper = format!(r#"<!DOCTYPE e:commentsEx [<!ENTITY hello "World">]>{e_with_ref}"#);
    let rep_e_up = validate_bytes(&commentex_pkg(Some(&e_upper), Some(&c2), &[]));
    assert_eq!(rep_e_up.verdict, Verdict::Fail, "M1-4 E upper: {rep_e_up:?}");
    assert!(counterpart_findings(&rep_e_up).is_empty(), "M1-4 E upper: {rep_e_up:?}");
    assert_eq!(withdrawal_notices(&rep_e_up).len(), 1, "M1-4 E upper: {rep_e_up:?}");
    assert!(rep_e_up.findings.iter().any(|f| f.rule == "XML-DOCTYPE" && f.severity == Severity::Error), "M1-4 E upper: {rep_e_up:?}");
}

/// M3-4: Order control (1 comment + unowned `word/props.xml` schema ref + withdrawal):
/// exact order is `[comment note, schema note, disclosure]`.
#[test]
fn m3_4_one_comment_schema_note_precedes_disclosure() {
    let ext = format!("{DT_E}{}", e_body("00000001"));
    let cids = c_body("00000002");
    let rep = validate_bytes(&build_note_budget_custom_pkg(1, &ext, &cids, true));
    assert_eq!(rep.verdict, Verdict::Incomplete, "M3-4: {rep:?}");
    assert_eq!(rep.coverage_notes.len(), 3, "M3-4: {rep:?}");
    assert!(rep.coverage_notes[0].contains("w:comment id 1"), "M3-4 note 0: {:?}", rep.coverage_notes);
    assert!(
        rep.coverage_notes[1].contains("word/props.xml") && rep.coverage_notes[1].contains("urn:Missing"),
        "M3-4 note 1: {:?}",
        rep.coverage_notes
    );
    assert!(
        rep.coverage_notes[2].contains("DOCTYPE") && rep.coverage_notes[2].contains("COMMENTEX-LINK counterpart"),
        "M3-4 note 2: {:?}",
        rep.coverage_notes
    );
}

/// M3-5: Truncated Stopped skip note variants (10,000 comments + C malformed; 10,000 comments + E
/// malformed; 9,999 comments + schema note displacing skip note).
#[test]
fn m3_5_truncated_stopped_skip_note_variants() {
    let e_dt = format!("{DT_E}{}", e_body("00000001"));
    let e_dt_bad = format!("{DT_E}{}<x/>", e_body("00000001"));
    let c_clean = c_body("00000002");
    let c_bad = format!("{}<x/>", c_body("00000002"));

    for (label, comments, ext, cids, props) in [
        ("M3-5-C-bad-10000", 10_000, e_dt.as_str(), c_bad.as_str(), false),
        ("M3-5-E-bad-10000", 10_000, e_dt_bad.as_str(), c_clean.as_str(), false),
        ("M3-5-displaced-9999", 9_999, e_dt.as_str(), c_bad.as_str(), true),
    ] {
        let rep = validate_bytes(&build_note_budget_custom_pkg(comments, ext, cids, props));
        assert_eq!(rep.verdict, Verdict::Fail, "{label}: {rep:?}");
        assert!(rep.findings.iter().any(|f| f.rule == "XML-MALFORMED"), "{label}: {rep:?}");
        assert!(counterpart_findings(&rep).is_empty(), "{label}: no counterparts: {rep:?}");
        assert!(withdrawal_notices(&rep).is_empty(), "{label}: no disclosure: {rep:?}");
        assert_eq!(rep.coverage_notes.len(), 10_000, "{label}: ordinary budget cap");
        assert!(
            rep.coverage_notes[9_999].contains("coverage-note budget exhausted"),
            "{label}: truncation marker expected in slot 10,000: {:?}",
            rep.coverage_notes[9_999]
        );
    }
}

/// F5 (Astra rev2 review — I8 qualification, updated post-#11900):
/// 1. 9,998 unreferenced comments + unowned `word/props.xml` referencing `urn:Missing`,
///    `E = BB + d + e1` (UTF-8), `C = c2` with an `mc:AlternateContent` fallback: post-#11900
///    `DT_E` (`DoctypeForm::Other`) grades `XML-DOCTYPE` Warning (`ByConstruction`), verdict is
///    `Incomplete`, main-scan AlternateContent note (#10765 wording) survives, schema note sits at
///    slot 10,000, disclosure follows at slot 10,001, matching unshifted withdrawal exactly.
/// 2. Main-substrate C auxiliary-note slot-freeing contrast: 9,999 unreferenced comments +
///    unowned `word/props.xml` + `C` with 200,001 `commentId` entries (triggering main's
///    `read_comments_ids` 200,000-entry budget note), using matching `paraId="00000001"` across
///    E and C for all three variants so Base emits zero counterpart findings and cannot
///    substitute `Acc::allow`'s 5,000-finding overflow note for C's entry-budget note. Without
///    withdrawal (clean E), C's exact entry-budget note occupies slot 10,000 when `word/props.xml`
///    is omitted and triggers truncation when `word/props.xml` is present; with shifted-offset
///    withdrawal (both `DT_E` Warning/Incomplete and measured-adverse `InternalEntity` Error/Fail),
///    skipping `read_comments_ids` frees slot 10,000 so the schema note survives with no
///    truncation marker and the disclosure follows at slot 10,001.
#[test]
fn f5_i8_shifted_offset_withdrawal_frees_c_auxiliary_note_slot_for_schema_note() {
    let e_clean = e_body("00000001");
    let e_unshifted = format!("{DT_E}{e_clean}");
    let e_shifted = format!("\u{feff}\u{feff}{e_unshifted}");
    let c_alt = format!(
        r#"<c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000002"/><mc:AlternateContent xmlns:mc="{NS_MC}"><mc:Fallback><c:commentId c:paraId="00000003"/></mc:Fallback></mc:AlternateContent></c:commentsIds>"#
    );

    let rep_shifted = validate_bytes(&build_note_budget_custom_pkg(9_998, &e_shifted, &c_alt, true));
    let rep_unshifted = validate_bytes(&build_note_budget_custom_pkg(9_998, &e_unshifted, &c_alt, true));

    assert_eq!(rep_shifted.verdict, Verdict::Incomplete, "F5 verdict");
    assert!(counterpart_findings(&rep_shifted).is_empty(), "F5 zero counterparts");
    assert!(
        rep_shifted.findings.iter().any(|f| f.rule == "XML-DOCTYPE"
            && f.severity == Severity::Warning
            && f.evidence == Evidence::ByConstruction
            && f.part.as_deref() == Some("word/commentsExtended.xml")),
        "F5 shifted-offset DT_E must grade XML-DOCTYPE Warning (ByConstruction) per #11900"
    );
    assert_eq!(rep_shifted.coverage_notes.len(), 10_001, "F5: 10,000 ordinary notes + 1 disclosure");
    assert!(
        rep_shifted.coverage_notes.iter().any(|n| n.starts_with("word/commentsIds.xml contains an element treated as mc:AlternateContent")),
        "F5 main-scan AlternateContent note (#10765 wording) must survive"
    );
    assert!(
        !rep_shifted.coverage_notes.iter().any(|n| n.contains("commentsIds definition absence was not checked")),
        "F5 skipped C reader must not emit C auxiliary note"
    );
    assert!(
        rep_shifted.coverage_notes[9_999].contains("word/props.xml") && rep_shifted.coverage_notes[9_999].contains("urn:Missing"),
        "F5 schema note must survive in slot 10,000: {:?}",
        rep_shifted.coverage_notes[9_999]
    );
    assert!(!rep_shifted.coverage_notes.iter().any(|n| n.contains("coverage-note budget exhausted")), "F5 must not emit truncation marker");
    assert!(
        rep_shifted.coverage_notes[10_000].starts_with("word/commentsExtended.xml contains a DOCTYPE declaration;"),
        "F5 disclosure follows at slot 10,001: {:?}",
        rep_shifted.coverage_notes[10_000]
    );
    assert_eq!(rep_shifted.coverage_notes, rep_unshifted.coverage_notes, "F5 shifted-offset note sequence must match unshifted withdrawal exactly");

    // Main-substrate C auxiliary-note slot-freeing contrast (200,001-entry C budget note):
    // Matching `paraId="00000001"` across E and C in all three variants produces zero counterpart
    // findings in Base, preventing `Acc::allow`'s 5,000-finding overflow note from substituting
    // for C's 200,000-entry budget note.
    let big_c = format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}">{}</c:commentsIds>"#, r#"<c:commentId c:paraId="00000001"/>"#.repeat(200_001));
    let rep_base_no_props = validate_bytes(&build_note_budget_custom_pkg(9_999, &e_clean, &big_c, false));
    assert_eq!(rep_base_no_props.verdict, Verdict::Incomplete, "F5-cap base without props verdict");
    assert!(counterpart_findings(&rep_base_no_props).is_empty(), "F5-cap base without props must emit zero counterpart findings");
    assert_eq!(rep_base_no_props.coverage_notes.len(), 10_000, "F5-cap base without props fills slot 10,000 with C budget note");
    assert_eq!(
        rep_base_no_props.coverage_notes[9_999],
        "word/commentsIds.xml exceeded the 200000-entry budget; later paraIds were not recorded and commentsIds definition absence was not checked",
        "F5-cap base without props must expose the exact C entry-budget note in slot 10,000"
    );

    let rep_base_overflow = validate_bytes(&build_note_budget_custom_pkg(9_999, &e_clean, &big_c, true));
    assert_eq!(rep_base_overflow.verdict, Verdict::Incomplete, "F5-cap base overflow verdict");
    assert!(counterpart_findings(&rep_base_overflow).is_empty(), "F5-cap base overflow must emit zero counterpart findings");
    assert_eq!(rep_base_overflow.coverage_notes.len(), 10_000, "F5-cap base overflow fills ordinary budget");
    assert!(
        rep_base_overflow.coverage_notes[9_999].contains("coverage-note budget exhausted"),
        "F5-cap base overflow must truncate slot 10,000 when C auxiliary budget note runs: {:?}",
        rep_base_overflow.coverage_notes[9_999]
    );
    assert!(
        !rep_base_overflow.coverage_notes.iter().any(|n| n.contains("word/props.xml") && n.contains("urn:Missing")),
        "F5-cap base overflow loses schema note to C auxiliary budget note"
    );

    let e_shifted_entity = format!("\u{feff}\u{feff}<!DOCTYPE e:commentsEx [<!ENTITY s \"x\">]>{e_clean}");
    for (label, ext_xml, expected_verdict, expected_sev) in [
        ("F5-cap-other", e_shifted.as_str(), Verdict::Incomplete, Severity::Warning),
        ("F5-cap-entity", e_shifted_entity.as_str(), Verdict::Fail, Severity::Error),
    ] {
        let rep = validate_bytes(&build_note_budget_custom_pkg(9_999, ext_xml, &big_c, true));
        assert_eq!(rep.verdict, expected_verdict, "{label} verdict");
        assert!(counterpart_findings(&rep).is_empty(), "{label} zero counterparts");
        assert!(
            rep.findings.iter().any(|f| f.rule == "XML-DOCTYPE"
                && f.severity == expected_sev
                && f.evidence == Evidence::ByConstruction
                && f.part.as_deref() == Some("word/commentsExtended.xml")),
            "{label} post-#11900 XML-DOCTYPE grade"
        );
        assert_eq!(rep.coverage_notes.len(), 10_001, "{label}: 10,000 ordinary notes + 1 disclosure");
        assert!(
            !rep.coverage_notes.iter().any(|n| n.contains("word/commentsIds.xml exceeded the 200000-entry budget")),
            "{label}: skipped C reader must not emit C entry-budget note"
        );
        assert!(
            rep.coverage_notes[9_999].contains("word/props.xml") && rep.coverage_notes[9_999].contains("urn:Missing"),
            "{label}: freed slot 10,000 must preserve schema note: {:?}",
            rep.coverage_notes[9_999]
        );
        assert!(
            !rep.coverage_notes.iter().any(|n| n.contains("coverage-note budget exhausted")),
            "{label}: freeing C auxiliary note slot prevents truncation"
        );
        assert!(
            rep.coverage_notes[10_000].starts_with("word/commentsExtended.xml contains a DOCTYPE declaration;"),
            "{label}: disclosure follows at slot 10,001: {:?}",
            rep.coverage_notes[10_000]
        );
    }
}

// =================================================================================================
// §3.6 Shifted-offset cells (O1–O12)
// =================================================================================================

fn assert_shifted_withdraw(
    label: &str,
    ext: Vec<u8>,
    cids: Vec<u8>,
    declaring_part: &str,
    expected_verdict: Verdict,
    expected_doctype_sev: Severity,
) {
    let rep = validate_bytes(&commentex_pkg_raw(Some(ext), Some(cids), &[]));
    assert_eq!(rep.verdict, expected_verdict, "{label}: {rep:?}");
    assert!(counterpart_findings(&rep).is_empty(), "{label}: no counterparts: {rep:?}");
    assert!(
        rep.findings.iter().any(|f| f.rule == "XML-DOCTYPE"
            && f.severity == expected_doctype_sev
            && f.evidence == Evidence::ByConstruction
            && f.part.as_deref() == Some(declaring_part)),
        "{label}: post-#11900 XML-DOCTYPE ({expected_doctype_sev:?}, ByConstruction) must be graded on {declaring_part}: {rep:?}"
    );
    assert!(!rep.findings.iter().any(|f| f.rule == "XML-MALFORMED"), "{label}: NO XML-MALFORMED: {rep:?}");
    let notices = withdrawal_notices(&rep);
    assert_eq!(notices.len(), 1, "{label}: expected 1 disclosure: {rep:?}");
    assert!(notices[0].starts_with(&format!("{declaring_part} contains a DOCTYPE declaration;")), "{label}: unexpected notice {:?}", notices[0]);
}

/// O1: `BB + d + part` in UTF-8 (both C and E) grades `XML-DOCTYPE` per #11900 (`Other` ->
/// Warning/Incomplete; `InternalEntity` -> Error/Fail with Fail precedence) and withdraws
/// counterparts with no `XML-MALFORMED`.
#[test]
fn o1_shifted_double_bom_utf8_withdraws_with_xml_doctype() {
    let e1 = e_body("00000001");
    let c2 = c_body("00000002");
    assert_shifted_withdraw(
        "O1-C",
        e1.as_bytes().to_vec(),
        format!("\u{feff}\u{feff}{DT_C}{c2}").into_bytes(),
        "word/commentsIds.xml",
        Verdict::Incomplete,
        Severity::Warning,
    );
    assert_shifted_withdraw(
        "O1-E",
        format!("\u{feff}\u{feff}{DT_E}{e1}").into_bytes(),
        c2.as_bytes().to_vec(),
        "word/commentsExtended.xml",
        Verdict::Incomplete,
        Severity::Warning,
    );
    // Measured-adverse InternalEntity form under UTF-8 double BOM -> Error/Fail precedence + withdrawal.
    assert_shifted_withdraw(
        "O1-C-entity",
        e1.as_bytes().to_vec(),
        format!("\u{feff}\u{feff}<!DOCTYPE c:commentsIds [<!ENTITY s \"x\">]>{c2}").into_bytes(),
        "word/commentsIds.xml",
        Verdict::Fail,
        Severity::Error,
    );
    assert_shifted_withdraw(
        "O1-E-entity",
        format!("\u{feff}\u{feff}<!DOCTYPE e:commentsEx [<!ENTITY s \"x\">]>{e1}").into_bytes(),
        c2.as_bytes().to_vec(),
        "word/commentsExtended.xml",
        Verdict::Fail,
        Severity::Error,
    );
}

/// O2: `BB + d + part` in UTF-16LE and UTF-16BE (both C and E) grades `XML-DOCTYPE` per #11900
/// (`Other` -> Warning/Incomplete; `InternalEntity` -> Error/Fail) and withdraws counterparts.
#[test]
fn o2_shifted_double_bom_utf16_le_and_be_withdraw_with_xml_doctype() {
    let e1 = e_body("00000001");
    let c2 = c_body("00000002");
    for (enc_label, le) in [("UTF16LE", true), ("UTF16BE", false)] {
        assert_shifted_withdraw(
            &format!("O2-C-{enc_label}"),
            e1.as_bytes().to_vec(),
            encode_utf16(&format!("\u{feff}\u{feff}{DT_C}{c2}"), le),
            "word/commentsIds.xml",
            Verdict::Incomplete,
            Severity::Warning,
        );
        assert_shifted_withdraw(
            &format!("O2-E-{enc_label}"),
            encode_utf16(&format!("\u{feff}\u{feff}{DT_E}{e1}"), le),
            c2.as_bytes().to_vec(),
            "word/commentsExtended.xml",
            Verdict::Incomplete,
            Severity::Warning,
        );
        assert_shifted_withdraw(
            &format!("O2-C-{enc_label}-entity"),
            e1.as_bytes().to_vec(),
            encode_utf16(&format!("\u{feff}\u{feff}<!DOCTYPE c:commentsIds [<!ENTITY s \"x\">]>{c2}"), le),
            "word/commentsIds.xml",
            Verdict::Fail,
            Severity::Error,
        );
        assert_shifted_withdraw(
            &format!("O2-E-{enc_label}-entity"),
            encode_utf16(&format!("\u{feff}\u{feff}<!DOCTYPE e:commentsEx [<!ENTITY s \"x\">]>{e1}"), le),
            c2.as_bytes().to_vec(),
            "word/commentsExtended.xml",
            Verdict::Fail,
            Severity::Error,
        );
    }
}

/// O3: `BB` + comment, PI, whitespace, XML declaration (#11240), or multibyte UTF-8 comment +
/// CRLF + Greek PI before `d` (both C and E) grades `XML-DOCTYPE` per #11900 and withdraws with
/// no `XML-MALFORMED`.
#[test]
fn o3_shifted_double_bom_after_prolog_nodes_withdraws_with_xml_doctype() {
    let e1 = e_body("00000001");
    let c2 = c_body("00000002");
    for (p_label, mid) in [
        ("comment", "<!-- prolog -->"),
        ("pi", "<?pi x?>"),
        ("ws", " \t\r\n "),
        ("decl", r#"<?xml version="1.0"?>"#),
        ("multibyte-greek", "<!-- café 日本語 -->\r\n<?pi αβγ?>"),
    ] {
        assert_shifted_withdraw(
            &format!("O3-C-{p_label}"),
            e1.as_bytes().to_vec(),
            format!("\u{feff}\u{feff}{mid}{DT_C}{c2}").into_bytes(),
            "word/commentsIds.xml",
            Verdict::Incomplete,
            Severity::Warning,
        );
        assert_shifted_withdraw(
            &format!("O3-E-{p_label}"),
            format!("\u{feff}\u{feff}{mid}{DT_E}{e1}").into_bytes(),
            c2.as_bytes().to_vec(),
            "word/commentsExtended.xml",
            Verdict::Incomplete,
            Severity::Warning,
        );
    }
    // #11240 + #11900 + #10973: double BOM + valid XML declaration + measured-adverse InternalEntity ->
    // no XML-MALFORMED, XML-DOCTYPE Error/Fail precedence, AND counterpart withdrawal.
    assert_shifted_withdraw(
        "O3-C-decl-entity",
        e1.as_bytes().to_vec(),
        format!("\u{feff}\u{feff}<?xml version=\"1.0\"?><!DOCTYPE c:commentsIds [<!ENTITY s \"x\">]>{c2}").into_bytes(),
        "word/commentsIds.xml",
        Verdict::Fail,
        Severity::Error,
    );
    assert_shifted_withdraw(
        "O3-E-decl-entity",
        format!("\u{feff}\u{feff}<?xml version=\"1.0\"?><!DOCTYPE e:commentsEx [<!ENTITY s \"x\">]>{e1}").into_bytes(),
        c2.as_bytes().to_vec(),
        "word/commentsExtended.xml",
        Verdict::Fail,
        Severity::Error,
    );
}

/// O4: `BB` + entity declaration used via `&hello;` (both C and E) grades `XML-DOCTYPE` Error
/// (`ByConstruction`) and `Verdict::Fail` per #11900 with Fail precedence AND counterpart
/// withdrawal (no `XML-MALFORMED`); removing only the declaration gives `XML-MALFORMED`.
#[test]
fn o4_shifted_double_bom_used_entity_withdraws_with_xml_doctype() {
    let e1 = e_body("00000001");
    let c2 = c_body("00000002");
    let c_ent = format!(
        "\u{feff}\u{feff}<!DOCTYPE c:commentsIds [<!ENTITY hello \"World\">]><c:commentsIds xmlns:c=\"{NS_W16CID}\"><c:commentId c:paraId=\"00000002\"/>&hello;</c:commentsIds>"
    );
    assert_shifted_withdraw("O4-C", e1.as_bytes().to_vec(), c_ent.into_bytes(), "word/commentsIds.xml", Verdict::Fail, Severity::Error);
    let c_no_dt = format!("\u{feff}\u{feff}<c:commentsIds xmlns:c=\"{NS_W16CID}\"><c:commentId c:paraId=\"00000002\"/>&hello;</c:commentsIds>");
    let rep_c_no_dt = validate_bytes(&commentex_pkg(Some(&e1), Some(&c_no_dt), &[]));
    assert!(rep_c_no_dt.findings.iter().any(|f| f.rule == "XML-MALFORMED"), "O4-C control without decl must be XML-MALFORMED: {rep_c_no_dt:?}");

    let e_ent = format!(
        "\u{feff}\u{feff}<!DOCTYPE e:commentsEx [<!ENTITY hello \"World\">]><e:commentsEx xmlns:e=\"{NS_W15}\"><e:commentEx e:paraId=\"00000001\"/>&hello;</e:commentsEx>"
    );
    assert_shifted_withdraw("O4-E", e_ent.into_bytes(), c2.as_bytes().to_vec(), "word/commentsExtended.xml", Verdict::Fail, Severity::Error);
    let e_no_dt = format!("\u{feff}\u{feff}<e:commentsEx xmlns:e=\"{NS_W15}\"><e:commentEx e:paraId=\"00000001\"/>&hello;</e:commentsEx>");
    let rep_e_no_dt = validate_bytes(&commentex_pkg(Some(&e_no_dt), Some(&c2), &[]));
    assert!(rep_e_no_dt.findings.iter().any(|f| f.rule == "XML-MALFORMED"), "O4-E control without decl must be XML-MALFORMED: {rep_e_no_dt:?}");
}

/// O5 (control): Zero or one BOM in UTF-8/UTF-16LE/UTF-16BE withdraws on both fix1 and build.
#[test]
fn o5_zero_or_single_bom_control_withdraws() {
    let e1 = e_body("00000001");
    let c2 = c_body("00000002");

    for (label, c_bytes) in [
        ("utf8-0", format!("{DT_C}{c2}").into_bytes()),
        ("utf8-1", format!("\u{feff}{DT_C}{c2}").into_bytes()),
        ("utf16le-1", encode_utf16(&format!("\u{feff}{DT_C}{c2}"), true)),
        ("utf16be-1", encode_utf16(&format!("\u{feff}{DT_C}{c2}"), false)),
    ] {
        let rep = validate_bytes(&commentex_pkg_raw(Some(e1.as_bytes().to_vec()), Some(c_bytes), &[]));
        assert_eq!(rep.verdict, Verdict::Incomplete, "O5-C-{label}: {rep:?}");
        assert_eq!(withdrawal_notices(&rep).len(), 1, "O5-C-{label}: {rep:?}");
        assert!(counterpart_findings(&rep).is_empty(), "O5-C-{label}: {rep:?}");
    }
    for (label, e_bytes) in [
        ("utf8-0", format!("{DT_E}{e1}").into_bytes()),
        ("utf8-1", format!("\u{feff}{DT_E}{e1}").into_bytes()),
        ("utf16le-1", encode_utf16(&format!("\u{feff}{DT_E}{e1}"), true)),
        ("utf16be-1", encode_utf16(&format!("\u{feff}{DT_E}{e1}"), false)),
    ] {
        let rep = validate_bytes(&commentex_pkg_raw(Some(e_bytes), Some(c2.as_bytes().to_vec()), &[]));
        assert_eq!(rep.verdict, Verdict::Incomplete, "O5-E-{label}: {rep:?}");
        assert_eq!(withdrawal_notices(&rep).len(), 1, "O5-E-{label}: {rep:?}");
        assert!(counterpart_findings(&rep).is_empty(), "O5-E-{label}: {rep:?}");
    }
}

/// O6: `E = d+e1`, `C = BB+d+c2` -> plural notice naming BOTH declaring parts.
#[test]
fn o6_ordinary_e_and_shifted_c_plural_notice_names_both() {
    let e1 = e_body("00000001");
    let c2 = c_body("00000002");
    let rep_o6 = validate_bytes(&commentex_pkg(Some(&format!("{DT_E}{e1}")), Some(&format!("\u{feff}\u{feff}{DT_C}{c2}")), &[]));
    assert_eq!(rep_o6.verdict, Verdict::Incomplete, "O6: {rep_o6:?}");
    assert!(counterpart_findings(&rep_o6).is_empty(), "O6: {rep_o6:?}");
    assert_eq!(
        withdrawal_notices(&rep_o6),
        vec![
            "word/commentsExtended.xml and word/commentsIds.xml contain DOCTYPE declarations; COMMENTEX-LINK counterpart checks between word/commentsExtended.xml and word/commentsIds.xml were not run"
        ]
    );
}

fn assert_shifted_stop_c(label: &str, cids: &str) {
    let e1 = e_body("00000001");
    let c1 = c_body("00000001");
    let selected = ["word/commentsExtended.xml", "word/commentsIds.xml"];
    let with_twin = validate_bytes(&commentex_pkg(Some(&e1), Some(cids), &[("WORD/COMMENTSIDS.XML", c1)]));
    let without_twin = validate_bytes(&commentex_pkg(Some(&e1), Some(cids), &[]));
    assert!(
        with_twin.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/commentsIds.xml")),
        "{label}: {with_twin:?}"
    );
    assert!(counterpart_findings(&with_twin).is_empty(), "{label}: {with_twin:?}");
    assert!(withdrawal_notices(&with_twin).is_empty(), "{label}: {with_twin:?}");
    assert!(
        with_twin.coverage_notes.iter().any(|n| n == "word/commentsIds.xml was not fully examined; commentsIds definition absence was not checked"),
        "{label}: expected C skip note: {with_twin:?}"
    );
    assert_matches_no_twin(label, &with_twin, &without_twin, &selected);
}

fn assert_shifted_stop_e(label: &str, ext: &str) {
    let e2 = e_body("00000002");
    let c2 = c_body("00000002");
    let selected = ["word/commentsExtended.xml", "word/commentsIds.xml"];
    let with_twin = validate_bytes(&commentex_pkg(Some(ext), Some(&c2), &[("WORD/COMMENTSEXTENDED.XML", e2)]));
    let without_twin = validate_bytes(&commentex_pkg(Some(ext), Some(&c2), &[]));
    assert!(
        with_twin.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/commentsExtended.xml")),
        "{label}: {with_twin:?}"
    );
    assert!(counterpart_findings(&with_twin).is_empty(), "{label}: {with_twin:?}");
    assert!(withdrawal_notices(&with_twin).is_empty(), "{label}: {with_twin:?}");
    assert!(
        with_twin
            .coverage_notes
            .iter()
            .any(|n| n == "word/commentsExtended.xml was not fully examined; commentEx definition absence was not checked"),
        "{label}: expected E skip note: {with_twin:?}"
    );
    assert_matches_no_twin(label, &with_twin, &without_twin, &selected);
}

/// O7 (plus rev2 charge-5 positive preservation across a later nameless `<!doctype>` error):
/// `BB + junk + d + part` with a clean twin stops on both C and E sides.
#[test]
fn o7_shifted_junk_then_doctype_with_clean_twin_stops() {
    let e1 = e_body("00000001");
    let c2 = c_body("00000002");
    assert_shifted_stop_c("O7-C", &format!("\u{feff}\u{feff}junk{DT_C}{c2}"));
    assert_shifted_stop_c("O7-C-preserve-before-error", &format!("\u{feff}\u{feff}junk{DT_C}<!doctype>{c2}"));
    assert_shifted_stop_e("O7-E", &format!("\u{feff}\u{feff}junk{DT_E}{e1}"));
}

/// O8: `BBB + d + part` with a clean twin (3rd BOM is text; continuation reaches `d`) stops on
/// both C and E sides.
#[test]
fn o8_triple_bom_then_doctype_with_clean_twin_stops() {
    let e1 = e_body("00000001");
    let c2 = c_body("00000002");
    assert_shifted_stop_c("O8-C", &format!("\u{feff}\u{feff}\u{feff}{DT_C}{c2}"));
    assert_shifted_stop_e("O8-E", &format!("\u{feff}\u{feff}\u{feff}{DT_E}{e1}"));
}

/// O9: `BB + <!doctype x> + d + c2` with a clean C twin: rejected second event passes at its true
/// shifted offset -> Stopped.
#[test]
fn o9_shifted_rejected_second_doctype_with_clean_twin_stops() {
    let c2 = c_body("00000002");
    assert_shifted_stop_c("O9-C", &format!("\u{feff}\u{feff}<!doctype x>{DT_C}{c2}"));
}

/// O10 (control): `BB` + malformed keywords stay Base unchanged on both C and E sides.
#[test]
fn o10_shifted_malformed_keywords_stay_base() {
    let e1 = e_body("00000001");
    let c2 = c_body("00000002");
    let clean_json = serialize_report(&validate_bytes(&commentex_pkg(Some(&e1), Some(&c2), &[])));

    for (label, kw) in [
        ("lower-bare", "<!doctype x>"),
        ("lower-sub", "<!doctype e:commentsEx [<!ELEMENT e:commentsEx ANY>]>"),
        ("mixed-sub", "<!DocType e:commentsEx [<!ELEMENT e:commentsEx ANY>]>"),
        ("nospace", "<!DOCTYPEe:commentsEx [<!ELEMENT e:commentsEx ANY>]>"),
    ] {
        let rep = validate_bytes(&commentex_pkg(Some(&format!("\u{feff}\u{feff}{kw}{e1}")), Some(&c2), &[]));
        assert_eq!(serialize_report(&rep), clean_json, "O10-E-{label}");
    }
    for (label, kw) in [
        ("lower-bare", "<!doctype x>"),
        ("lower-sub", "<!doctype c:commentsIds [<!ELEMENT c:commentsIds ANY>]>"),
        ("mixed-sub", "<!DocType c:commentsIds [<!ELEMENT c:commentsIds ANY>]>"),
        ("nospace", "<!DOCTYPEc:commentsIds [<!ELEMENT c:commentsIds ANY>]>"),
    ] {
        let rep = validate_bytes(&commentex_pkg(Some(&e1), Some(&format!("\u{feff}\u{feff}{kw}{c2}")), &[]));
        assert_eq!(serialize_report(&rep), clean_json, "O10-C-{label}");
    }
}

/// O11 (control): `BB` + comment or PI containing `<!DOCTYPE x` stays Base on both sides.
#[test]
fn o11_shifted_comment_and_pi_lookalikes_stay_base() {
    let e1 = e_body("00000001");
    let c2 = c_body("00000002");
    let clean_json = serialize_report(&validate_bytes(&commentex_pkg(Some(&e1), Some(&c2), &[])));

    for (label, look) in [("comment", "<!-- <!DOCTYPE x -->"), ("pi", "<?pi <!DOCTYPE x ?>")] {
        let rep_e = validate_bytes(&commentex_pkg(Some(&format!("\u{feff}\u{feff}{look}{e1}")), Some(&c2), &[]));
        assert_eq!(serialize_report(&rep_e), clean_json, "O11-E-{label}");
        let rep_c = validate_bytes(&commentex_pkg(Some(&e1), Some(&format!("\u{feff}\u{feff}{look}{c2}")), &[]));
        assert_eq!(serialize_report(&rep_c), clean_json, "O11-C-{label}");
    }
}

/// O12 (control): Shifted DOCTYPE confined to a later C twin leaves the clean pair in Base mode.
#[test]
fn o12_shifted_doctype_in_later_twin_stays_base() {
    let e1 = e_body("00000001");
    let c1 = c_body("00000001");
    let c2 = c_body("00000002");
    let rep_o12 = validate_bytes(&commentex_pkg(Some(&e1), Some(&c2), &[("WORD/COMMENTSIDS.XML", format!("\u{feff}\u{feff}{DT_C}{c1}"))]));
    assert_eq!(counterpart_findings(&rep_o12).len(), 2, "O12: {rep_o12:?}");
    assert!(withdrawal_notices(&rep_o12).is_empty(), "O12: {rep_o12:?}");
}

// =================================================================================================
// §3.6 Review 1 controls (C1–C10)
// =================================================================================================

/// C1: Selected part over depth 512 (512 nested elements inside root = depth 513) stops with
/// depth note + skip note, zero counterparts, zero disclosures.
#[test]
fn c1_selected_over_depth_513_stops() {
    let e1 = e_body("00000001");
    let c2 = c_body("00000002");
    let deep = xml_nesting(512);
    let deep_c = format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}">{deep}<c:commentId c:paraId="00000002"/></c:commentsIds>"#);
    let deep_e = format!(r#"<e:commentsEx xmlns:e="{NS_W15}">{deep}<e:commentEx e:paraId="00000001"/></e:commentsEx>"#);

    for (label, ext, cids, skip_part) in [
        ("C1-E-dt-C-deep", format!("{DT_E}{e1}"), deep_c.clone(), "word/commentsIds.xml"),
        ("C1-C-dt-C-deep", e1.clone(), format!("{DT_C}{deep_c}"), "word/commentsIds.xml"),
        ("C1-E-dt-E-deep", format!("{DT_E}{deep_e}"), c2.clone(), "word/commentsExtended.xml"),
    ] {
        let rep = validate_bytes(&commentex_pkg(Some(&ext), Some(&cids), &[]));
        assert_eq!(rep.verdict, Verdict::Incomplete, "{label}: {rep:?}");
        assert!(counterpart_findings(&rep).is_empty(), "{label}: {rep:?}");
        assert!(withdrawal_notices(&rep).is_empty(), "{label}: {rep:?}");
        assert!(rep.coverage_notes.iter().any(|n| n.starts_with(&format!("{skip_part} nests deeper than 512 elements"))), "{label}: {rep:?}");
        assert!(rep.coverage_notes.iter().any(|n| n.starts_with(&format!("{skip_part} was not fully examined;"))), "{label}: {rep:?}");
    }
}

/// C2: Selected part over 2,000,000 events (2,000,001 comments inside selected C, and inside
/// selected E) stops with event-limit note + skip note, zero counterparts, zero disclosures.
#[test]
fn c2_selected_over_event_limit_stops() {
    let e1 = e_body("00000001");
    let c2 = c_body("00000002");
    let many_comments = "<!---->".repeat(2_000_001);
    let big_c = format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}">{many_comments}<c:commentId c:paraId="00000002"/></c:commentsIds>"#);
    let big_e = format!(r#"<e:commentsEx xmlns:e="{NS_W15}">{many_comments}<e:commentEx e:paraId="00000001"/></e:commentsEx>"#);

    let rep_c = validate_bytes(&commentex_pkg(Some(&format!("{DT_E}{e1}")), Some(&big_c), &[]));
    assert_eq!(rep_c.verdict, Verdict::Incomplete, "C2-C: {rep_c:?}");
    assert!(counterpart_findings(&rep_c).is_empty(), "C2-C: {rep_c:?}");
    assert!(withdrawal_notices(&rep_c).is_empty(), "C2-C: {rep_c:?}");
    assert!(rep_c.coverage_notes.iter().any(|n| n.contains("word/commentsIds.xml has more than 2000000 XML events")), "C2-C: {rep_c:?}");
    assert!(rep_c.coverage_notes.iter().any(|n| n.starts_with("word/commentsIds.xml was not fully examined;")), "C2-C: {rep_c:?}");

    let rep_e = validate_bytes(&commentex_pkg(Some(&format!("{DT_E}{big_e}")), Some(&c2), &[]));
    assert_eq!(rep_e.verdict, Verdict::Incomplete, "C2-E: {rep_e:?}");
    assert!(counterpart_findings(&rep_e).is_empty(), "C2-E: {rep_e:?}");
    assert!(withdrawal_notices(&rep_e).is_empty(), "C2-E: {rep_e:?}");
    assert!(rep_e.coverage_notes.iter().any(|n| n.contains("word/commentsExtended.xml has more than 2000000 XML events")), "C2-E: {rep_e:?}");
    assert!(rep_e.coverage_notes.iter().any(|n| n.starts_with("word/commentsExtended.xml was not fully examined;")), "C2-E: {rep_e:?}");
}

/// C3: Readable 200,001-entry prefix does not fail the main scan: Withdrawn with 1 disclosure;
/// on E its own entry-budget note stays, on C the part is not parsed so no C entry-budget note.
#[test]
fn c3_readable_200001_entry_prefix_withdraws() {
    let e1 = e_body("00000001");
    let c2 = c_body("00000002");
    let big_c = format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}">{}</c:commentsIds>"#, r#"<c:commentId c:paraId="00000002"/>"#.repeat(200_001));
    let rep_c = validate_bytes(&commentex_pkg(Some(&format!("{DT_E}{e1}")), Some(&big_c), &[]));
    assert_eq!(rep_c.verdict, Verdict::Incomplete, "C3-C: {rep_c:?}");
    assert!(counterpart_findings(&rep_c).is_empty(), "C3-C: {rep_c:?}");
    assert_eq!(withdrawal_notices(&rep_c).len(), 1, "C3-C: {rep_c:?}");
    assert!(
        !rep_c.coverage_notes.iter().any(|n| n.contains("word/commentsIds.xml exceeded the 200000-entry budget")),
        "C3-C skips C parser: {rep_c:?}"
    );

    let big_e = format!(r#"{DT_E}<e:commentsEx xmlns:e="{NS_W15}">{}</e:commentsEx>"#, r#"<e:commentEx e:paraId="00000001"/>"#.repeat(200_001));
    let rep_e = validate_bytes(&commentex_pkg(Some(&big_e), Some(&c2), &[]));
    assert_eq!(rep_e.verdict, Verdict::Incomplete, "C3-E: {rep_e:?}");
    assert!(counterpart_findings(&rep_e).is_empty(), "C3-E: {rep_e:?}");
    assert_eq!(withdrawal_notices(&rep_e).len(), 1, "C3-E: {rep_e:?}");
    assert!(
        rep_e.coverage_notes.iter().any(|n| n.contains("word/commentsExtended.xml exceeded the 200000-entry budget")),
        "C3-E keeps E budget note: {rep_e:?}"
    );
}

/// C4 (no-root fallback), C5 (independently typed glossary), and C6 (Strict profile early return).
#[test]
fn c4_c5_c6_no_root_fallback_independent_glossary_and_strict_profile() {
    let e1 = e_body("00000001");
    let c2 = c_body("00000002");
    let comments = default_comments_xml(1);

    // C4: no word/document.xml, no rels, no main override -> fallback owner withdraws with Fail from PKG-NO-MAIN.
    let rep_c4 = validate_bytes(&zip_str(&[
        (
            "[Content_Types].xml",
            format!(
                r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/commentsExtended.xml" ContentType="{CT_COMMENTS_EXT}"/><Override PartName="/word/commentsIds.xml" ContentType="{CT_COMMENTS_IDS}"/></Types>"#
            ),
        ),
        ("word/comments.xml", comments.clone()),
        ("word/commentsExtended.xml", format!("{DT_E}{e1}")),
        ("word/commentsIds.xml", c2.clone()),
    ]));
    assert_eq!(rep_c4.verdict, Verdict::Fail, "C4: {rep_c4:?}");
    assert!(rep_c4.findings.iter().any(|f| f.rule == "PKG-NO-MAIN"), "C4: {rep_c4:?}");
    assert!(counterpart_findings(&rep_c4).is_empty(), "C4: {rep_c4:?}");
    assert_eq!(withdrawal_notices(&rep_c4).len(), 1, "C4: {rep_c4:?}");

    // C5: independently typed glossary (no relationship from main) -> main and glossary both withdraw.
    let rep_c5 = validate_bytes(&zip_str(&[
        (
            "[Content_Types].xml",
            format!(
                r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/><Override PartName="/word/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/commentsExtended.xml" ContentType="{CT_COMMENTS_EXT}"/><Override PartName="/word/commentsIds.xml" ContentType="{CT_COMMENTS_IDS}"/><Override PartName="/word/glossary/document.xml" ContentType="{CT_GLOSSARY}"/><Override PartName="/word/glossary/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/glossary/commentsExtended.xml" ContentType="{CT_COMMENTS_EXT}"/><Override PartName="/word/glossary/commentsIds.xml" ContentType="{CT_COMMENTS_IDS}"/></Types>"#
            ),
        ),
        (
            "_rels/.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rId1" Type="{NS_R}/officeDocument" Target="word/document.xml"/></Relationships>"#
            ),
        ),
        ("word/document.xml", format!(r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}"><w:body><w:p/></w:body></w:document>"#)),
        (
            "word/_rels/document.xml.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="commentsExtended.xml"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="commentsIds.xml"/></Relationships>"#
            ),
        ),
        ("word/comments.xml", comments.clone()),
        ("word/commentsExtended.xml", format!("{DT_E}{e1}")),
        ("word/commentsIds.xml", c2.clone()),
        ("word/glossary/document.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{NS_W}"><w:docParts/></w:glossaryDocument>"#)),
        (
            "word/glossary/_rels/document.xml.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="commentsExtended.xml"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="commentsIds.xml"/></Relationships>"#
            ),
        ),
        ("word/glossary/comments.xml", comments.clone()),
        ("word/glossary/commentsExtended.xml", e1.clone()),
        ("word/glossary/commentsIds.xml", format!("{DT_C}{c2}")),
    ]));
    assert_eq!(rep_c5.verdict, Verdict::Incomplete, "C5: {rep_c5:?}");
    assert!(counterpart_findings(&rep_c5).is_empty(), "C5: {rep_c5:?}");
    assert_eq!(withdrawal_notices(&rep_c5).len(), 2, "C5: {rep_c5:?}");

    // C6: Strict officeDocument root rel -> exits before COMMENTEX-LINK; XML-DOCTYPE still graded.
    let rep_c6 = validate_bytes(&zip_str(&[
        (
            "[Content_Types].xml",
            format!(
                r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/><Override PartName="/word/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/commentsExtended.xml" ContentType="{CT_COMMENTS_EXT}"/><Override PartName="/word/commentsIds.xml" ContentType="{CT_COMMENTS_IDS}"/></Types>"#
            ),
        ),
        (
            "_rels/.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rId1" Type="{NS_STRICT_OFFICE_DOC}" Target="word/document.xml"/></Relationships>"#
            ),
        ),
        ("word/document.xml", format!(r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}"><w:body><w:p/></w:body></w:document>"#)),
        (
            "word/_rels/document.xml.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="commentsExtended.xml"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="commentsIds.xml"/></Relationships>"#
            ),
        ),
        ("word/comments.xml", comments),
        ("word/commentsExtended.xml", format!("{DT_E}{e1}")),
        ("word/commentsIds.xml", c2),
    ]));
    assert_eq!(rep_c6.verdict, Verdict::Incomplete, "C6: {rep_c6:?}");
    assert!(rep_c6.coverage_notes.iter().any(|n| n.contains("Strict OOXML profile")), "C6: {rep_c6:?}");
    assert!(!rep_c6.checks_run.contains(&"COMMENTEX-LINK"), "C6: {rep_c6:?}");
    assert!(withdrawal_notices(&rep_c6).is_empty(), "C6: {rep_c6:?}");
    assert!(rep_c6.findings.iter().any(|f| f.rule == "XML-DOCTYPE"), "C6 XML-DOCTYPE still graded: {rep_c6:?}");
}

/// C7 (`baseline-paragraph`), C8 (`baseline-parent`), C9 (both CE-5 orientations, earlier Error),
/// and C10 (referenced invalid PNG `no`, later `MEDIA-MAGIC` Error).
#[test]
fn c7_c8_c9_c10_retained_findings_and_earlier_or_later_error_precedence() {
    // C7: baseline-paragraph -> Withdrawn, missing-paragraph-3 kept, Fail.
    let c7_ext = format!(
        "<!DOCTYPE e:commentsEx [<!ENTITY s \"x\"><!ATTLIST commentEx xmlns CDATA \"urn:vendor:x\">]>\n<e:commentsEx xmlns:e=\"{NS_W15}\" xmlns=\"{NS_W15}\">\n  <commentEx e:paraId=\"00000003\"/>\n  <commentEx e:paraId=\"00000002\"/>\n</e:commentsEx>"
    );
    let c7_cid = format!(
        "<!DOCTYPE c:commentsIds [<!ENTITY s \"x\">]>\n<c:commentsIds xmlns:c=\"{NS_W16CID}\">\n  <commentId xmlns=\"urn:vendor:&s;\" c:paraId=\"00000001\"/>\n  <commentId c:paraId=\"00000002\"/>\n</c:commentsIds>"
    );
    let rep_c7 = validate_bytes(&commentex_pkg(Some(&c7_ext), Some(&c7_cid), &[]));
    assert_eq!(rep_c7.verdict, Verdict::Fail, "C7: {rep_c7:?}");
    assert!(counterpart_findings(&rep_c7).is_empty(), "C7: {rep_c7:?}");
    assert_eq!(withdrawal_notices(&rep_c7).len(), 1, "C7: {rep_c7:?}");
    assert!(rep_c7.findings.iter().any(|f| f.rule == "COMMENTEX-LINK" && f.message.contains("00000003")), "C7: {rep_c7:?}");

    // C8: baseline-parent -> Withdrawn, dangling-parent-1 kept, Incomplete.
    let c8_ext = format!(
        "<!DOCTYPE e:commentsEx [\n  <!ENTITY s \"x\">\n  <!ATTLIST e:commentEx e:paraId CDATA \"00000001\">\n]>\n<e:commentsEx xmlns:e=\"{NS_W15}\">\n  <e:commentEx/>\n  <e:commentEx e:paraId=\"00000002\" e:paraIdParent=\"00000001\"/>\n</e:commentsEx>"
    );
    let c8_cid =
        format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000001"/><c:commentId c:paraId="00000002"/></c:commentsIds>"#);
    let rep_c8 = validate_bytes(&commentex_pkg(Some(&c8_ext), Some(&c8_cid), &[]));
    assert_eq!(rep_c8.verdict, Verdict::Incomplete, "C8: {rep_c8:?}");
    assert!(counterpart_findings(&rep_c8).is_empty(), "C8: {rep_c8:?}");
    assert_eq!(withdrawal_notices(&rep_c8).len(), 1, "C8: {rep_c8:?}");
    assert!(rep_c8.findings.iter().any(|f| f.rule == "COMMENTEX-LINK" && f.message.contains("paraIdParent 00000001")), "C8: {rep_c8:?}");

    // C9: both literal CE-5 orientations -> Withdrawn, 1 disclosure, Fail (earlier XML-DOCTYPE Error).
    let e_12 = format!(r#"<e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000001"/><e:commentEx e:paraId="00000002"/></e:commentsEx>"#);
    let c_12 =
        format!(r#"<c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000001"/><c:commentId c:paraId="00000002"/></c:commentsIds>"#);
    let ce5_e = format!(
        r#"<!DOCTYPE e:commentsEx [<!ATTLIST e:commentEx display CDATA #IMPLIED>]><e:commentsEx xmlns:e="{NS_W15}"><e:commentEx e:paraId="00000002"/></e:commentsEx>"#
    );
    let ce5_c = format!(
        r#"<!DOCTYPE c:commentsIds [<!ATTLIST c:commentId display CDATA #IMPLIED>]><c:commentsIds xmlns:c="{NS_W16CID}"><c:commentId c:paraId="00000002"/></c:commentsIds>"#
    );
    for (label, ext, cids) in [("C9-CE5", ce5_e, c_12), ("C9-CE5-mirror", e_12, ce5_c)] {
        let rep = validate_bytes(&commentex_pkg(Some(&ext), Some(&cids), &[]));
        assert_eq!(rep.verdict, Verdict::Fail, "{label}: {rep:?}");
        assert!(counterpart_findings(&rep).is_empty(), "{label}: {rep:?}");
        assert_eq!(withdrawal_notices(&rep).len(), 1, "{label}: {rep:?}");
        assert!(
            rep.findings.iter().any(|f| f.rule == "XML-DOCTYPE" && f.severity == Severity::Error && f.evidence == Evidence::ByConstruction),
            "{label}: {rep:?}"
        );
    }

    // C10: later MEDIA-MAGIC Error (`word/media/a.png` holding `no`) takes precedence -> Fail + 1 disclosure.
    let rep_c10 = validate_bytes(&zip_str(&[
        (
            "_rels/.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rId1" Type="{NS_R}/officeDocument" Target="word/document.xml"/></Relationships>"#
            ),
        ),
        (
            "word/document.xml",
            format!(
                r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}" xmlns:r="{NS_R}"><w:body><w:p><w:r><w:drawing><a:blip xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" r:embed="rImg"/></w:drawing></w:r></w:p></w:body></w:document>"#
            ),
        ),
        ("word/comments.xml", default_comments_xml(1)),
        ("word/commentsExtended.xml", format!("{DT_E}{}", e_body("00000001"))),
        ("word/commentsIds.xml", c_body("00000002")),
        ("word/media/a.png", "no".to_string()),
        (
            "word/_rels/document.xml.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="commentsExtended.xml"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="commentsIds.xml"/><Relationship Id="rImg" Type="{REL_IMAGE}" Target="media/a.png"/></Relationships>"#
            ),
        ),
        (
            "[Content_Types].xml",
            format!(
                r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/><Override PartName="/word/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/word/commentsExtended.xml" ContentType="{CT_COMMENTS_EXT}"/><Override PartName="/word/commentsIds.xml" ContentType="{CT_COMMENTS_IDS}"/></Types>"#
            ),
        ),
    ]));
    assert_eq!(rep_c10.verdict, Verdict::Fail, "C10: {rep_c10:?}");
    assert!(rep_c10.findings.iter().any(|f| f.rule == "MEDIA-MAGIC" && f.severity == Severity::Error), "C10: {rep_c10:?}");
    assert!(counterpart_findings(&rep_c10).is_empty(), "C10: {rep_c10:?}");
    assert_eq!(withdrawal_notices(&rep_c10).len(), 1, "C10: {rep_c10:?}");
}

// =================================================================================================
// §4.2 Disclosure size bounds (Fallback cell F4 + 128-owner cell)
// =================================================================================================

/// §4.2 fallback cell (R3 F4) and 128-owner shared-pair cell: exact notice counts and byte bounds.
#[test]
fn perf_fallback_cell_and_128_owner_disclosure_byte_bounds() {
    let e_dt = format!("{DT_E}{}", e_body("00000001"));
    let c_dt = format!("{DT_C}{}", c_body("00000002"));

    // Fallback cell: no roots, no rels, only extension defaults `ex` and `cid`.
    let ct_fb = format!(
        r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="ex" ContentType="{CT_COMMENTS_EXT}"/><Default Extension="cid" ContentType="{CT_COMMENTS_IDS}"/></Types>"#
    );
    for (n, expected_len) in [(1usize, 114usize), (4_096usize, 16_494usize)] {
        let ex_name = format!("{}.ex", "a".repeat(n));
        let cid_name = format!("{}.cid", "b".repeat(n));
        let rep =
            validate_bytes(&zip_str(&[("[Content_Types].xml", ct_fb.clone()), (ex_name.as_str(), e_dt.clone()), (cid_name.as_str(), c_dt.clone())]));
        assert_eq!(rep.verdict, Verdict::Fail, "fallback n={n}: {rep:?}");
        assert!(rep.findings.iter().any(|f| f.rule == "PKG-NO-MAIN"), "fallback n={n}: {rep:?}");
        let notices = withdrawal_notices(&rep);
        assert_eq!(notices.len(), 1, "fallback n={n}: {notices:?}");
        assert_eq!(notices[0].len(), expected_len, "fallback n={n}: notice byte length");
    }

    // 128-owner cell: main + word/glossary/document.xml + word/glossary2..=127/document.xml sharing
    // two declaring targets named `word/` + 4,096 chars + `.xml` (4,105 bytes each).
    let long_e = format!("word/{}.xml", "e".repeat(4_096));
    let long_c = format!("word/{}.xml", "c".repeat(4_096));
    let rel_e = format!("{}.xml", "e".repeat(4_096));
    let rel_c = format!("{}.xml", "c".repeat(4_096));
    let comments = default_comments_xml(1);

    let mut overrides = format!(
        r#"<Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/><Override PartName="/word/comments.xml" ContentType="{CT_COMMENTS}"/><Override PartName="/{long_e}" ContentType="{CT_COMMENTS_EXT}"/><Override PartName="/{long_c}" ContentType="{CT_COMMENTS_IDS}"/>"#
    );
    let mut owned_entries: Vec<(String, String)> = vec![
        (
            "_rels/.rels".to_string(),
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rId1" Type="{NS_R}/officeDocument" Target="word/document.xml"/></Relationships>"#
            ),
        ),
        ("word/document.xml".to_string(), format!(r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}"><w:body><w:p/></w:body></w:document>"#)),
        (
            "word/_rels/document.xml.rels".to_string(),
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rC" Type="{NS_R}/comments" Target="comments.xml"/><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="{rel_e}"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="{rel_c}"/><Relationship Id="rG" Type="{NS_R}/glossaryDocument" Target="glossary/document.xml"/></Relationships>"#
            ),
        ),
        ("word/comments.xml".to_string(), comments.clone()),
        (long_e, e_dt),
        (long_c, c_dt),
    ];
    for idx in 1..=127usize {
        let dir = if idx == 1 { "glossary".to_string() } else { format!("glossary{idx}") };
        overrides.push_str(&format!(r#"<Override PartName="/word/{dir}/document.xml" ContentType="{CT_GLOSSARY}"/>"#));
        owned_entries.push((
            format!("word/{dir}/document.xml"),
            format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{NS_W}"><w:docParts/></w:glossaryDocument>"#),
        ));
        owned_entries.push((
            format!("word/{dir}/_rels/document.xml.rels"),
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{NS_REL}"><Relationship Id="rCE" Type="{REL_COMMENTS_EXT}" Target="../{rel_e}"/><Relationship Id="rCID" Type="{REL_COMMENTS_IDS}" Target="../{rel_c}"/></Relationships>"#
            ),
        ));
    }
    owned_entries.push((
        "[Content_Types].xml".to_string(),
        format!(
            r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>{overrides}</Types>"#
        ),
    ));
    let refs: Vec<(&str, String)> = owned_entries.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
    let rep_128 = validate_bytes(&zip_str(&refs));
    assert_eq!(rep_128.verdict, Verdict::Incomplete, "128-owner verdict");
    assert!(counterpart_findings(&rep_128).is_empty(), "128-owner zero counterparts");
    let notices_128 = withdrawal_notices(&rep_128);
    assert_eq!(notices_128.len(), 128, "128-owner must emit 128 disclosures");
    let total_bytes: usize = notices_128.iter().map(|n| n.len()).sum();
    assert_eq!(total_bytes, 2_118_279, "128-owner total disclosure bytes");
}
