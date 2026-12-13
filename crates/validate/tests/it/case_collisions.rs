//! Case-colliding ZIP entries must yield deterministic, entry-order-independent reports.
//!
//! For fixed package content, reversing or permuting the archive order of ASCII case-colliding
//! twins (e.g. `word/footnotes.xml` vs `word/Footnotes.xml`) must produce the exact same
//! verdict, finding multiset `(rule, part, message)`, `checks_run`, and coverage-note outcome.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::*;
use wordcraft_validate::{Report, Severity, Verdict, validate_bytes};

fn rel(id: &str, kind: &str, target: &str) -> String {
    let ns = match kind {
        "commentsExtended" => "http://schemas.microsoft.com/office/2011/relationships",
        "commentsIds" => "http://schemas.microsoft.com/office/2016/09/relationships",
        _ => "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
    };
    format!(r#"<Relationship Id="{id}" Type="{ns}/{kind}" Target="{target}"/>"#)
}

fn finding_multiset(report: &Report) -> Vec<(&'static str, Option<String>, String)> {
    let mut items: Vec<_> = report.findings.iter().map(|f| (f.rule, f.part.clone(), f.message.clone())).collect();
    items.sort();
    items
}

fn sorted_notes(report: &Report) -> Vec<String> {
    let mut notes = report.coverage_notes.clone();
    notes.sort();
    notes
}

fn assert_order_invariant(forward: &Report, reverse: &Report, label: &str) {
    assert_eq!(forward.verdict, Verdict::Fail, "{label}: expected Fail (forward): {forward:?}");
    assert_eq!(reverse.verdict, Verdict::Fail, "{label}: expected Fail (reverse): {reverse:?}");
    assert_eq!(
        finding_multiset(forward),
        finding_multiset(reverse),
        "{label}: finding set depends on ZIP entry order\n  forward: {:#?}\n  reverse: {:#?}",
        forward.findings,
        reverse.findings
    );
    assert_eq!(forward.checks_run, reverse.checks_run, "{label}: checks_run depends on ZIP entry order");
    assert_eq!(sorted_notes(forward), sorted_notes(reverse), "{label}: coverage notes depend on ZIP entry order");
    assert!(
        forward.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION" && f.severity == Severity::Error),
        "{label}: missing PKG-CASE-COLLISION: {forward:?}"
    );
    assert!(
        forward.coverage_notes.iter().any(|n| n.contains("case-colliding") && n.contains("dependent absence checks were skipped")),
        "{label}: missing case-collision coverage note: {:?}",
        forward.coverage_notes
    );
}

fn build_with_pair(base: &Doc, first: (&str, Vec<u8>), second: (&str, Vec<u8>), reverse: bool) -> Vec<u8> {
    let mut d = Doc { entries: base.entries.clone() };
    if reverse {
        d.set(second.0, second.1);
        d.set(first.0, first.1);
    } else {
        d.set(first.0, first.1);
        d.set(second.0, second.1);
    }
    d.build()
}

/// Issue #8184 exact reproduction: footnotes part has a case-colliding twin (populated vs empty).
/// Both archive orders must produce identical findings (PKG-CASE-COLLISION only, no order-dependent
/// REF-NOTE), identical verdict (Fail), identical coverage notes, and omit REF-NOTE from checks_run.
#[test]
fn issue_8184_footnotes_case_collision_is_entry_order_independent() {
    let mut base = Doc::minimal();
    base.set_document(r#"<w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p>"#);
    base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES)]));
    base.set_doc_rels(&rel("rFn", "footnotes", "footnotes.xml"));

    let populated =
        format!(r#"<w:footnotes {NS}><w:footnote w:id="1"><w:p><w:r><w:t>Note 1</w:t></w:r></w:p></w:footnote></w:footnotes>"#).into_bytes();
    let empty = format!(r#"<w:footnotes {NS}/>"#).into_bytes();

    let forward = validate_bytes(&build_with_pair(&base, ("word/footnotes.xml", populated.clone()), ("word/Footnotes.xml", empty.clone()), false));
    let reverse = validate_bytes(&build_with_pair(&base, ("word/footnotes.xml", populated), ("word/Footnotes.xml", empty), true));

    assert_order_invariant(&forward, &reverse, "footnotes populated vs empty");
    assert!(!forward.findings.iter().any(|f| f.rule == "REF-NOTE"), "REF-NOTE must be skipped for case-colliding footnotes: {forward:?}");
    assert!(!forward.checks_run.contains(&"REF-NOTE"), "REF-NOTE must not be marked fully run when footnotes collide: {:?}", forward.checks_run);
}

/// Sibling `check_owned_ids` kinds: endnotes (`REF-NOTE`) and comments (`ID-COMMENT-REF`) with
/// populated vs empty case-colliding twins must be entry-order independent.
#[test]
fn endnotes_and_comments_case_collisions_are_entry_order_independent() {
    let cases = [
        ("endnotes", "endnote", CT_ENDNOTES, "word/endnotes.xml", "word/Endnotes.xml", "endnotes.xml", "REF-NOTE"),
        ("comments", "comment", CT_COMMENTS, "word/comments.xml", "word/Comments.xml", "comments.xml", "ID-COMMENT-REF"),
    ];
    for (kind, elem, ct, lower, upper, target, rule) in cases {
        let mut base = Doc::minimal();
        base.set_document(&format!(r#"<w:p><w:r><w:{elem}Reference w:id="1"/></w:r></w:p>"#));
        base.set("[Content_Types].xml", content_types_xml(&[], &[(&format!("/{lower}"), ct)]));
        base.set_doc_rels(&rel("r1", kind, target));

        let populated = format!(r#"<w:{kind} {NS}><w:{elem} w:id="1"><w:p/></w:{elem}></w:{kind}>"#).into_bytes();
        let empty = format!(r#"<w:{kind} {NS}/>"#).into_bytes();

        let forward = validate_bytes(&build_with_pair(&base, (lower, populated.clone()), (upper, empty.clone()), false));
        let reverse = validate_bytes(&build_with_pair(&base, (lower, populated), (upper, empty), true));

        assert_order_invariant(&forward, &reverse, kind);
        assert!(!forward.findings.iter().any(|f| f.rule == rule), "{kind}: {rule} must be skipped: {forward:?}");
        assert!(!forward.checks_run.contains(&rule), "{kind}: {rule} must not be in checks_run: {:?}", forward.checks_run);
    }
}

/// Other dependent findings reachable from a colliding footnotes part:
/// - `NOTE-PR-LISTING` and `NOTE-PR-DANGLING` (special notes & settings footnotePr listings)
/// - `NOTE-DUP` (positive duplicate within one twin, previously order-dependent via `xml.parts` overwrite)
/// - `XML-MALFORMED` (positive streaming finding in one twin, must fire in both orders)
#[test]
fn colliding_footnotes_note_pr_and_positive_findings_are_entry_order_independent() {
    // 1. NOTE-PR-LISTING & NOTE-PR-DANGLING with colliding footnotes.
    let mut base = Doc::minimal();
    base.add_with_override(
        "word/settings.xml",
        CT_SETTINGS,
        format!(r#"<w:settings {NS}><w:footnotePr><w:footnote w:id="7"/></w:footnotePr></w:settings>"#),
    );
    base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/settings.xml", CT_SETTINGS), ("/word/footnotes.xml", CT_FOOTNOTES)]));
    base.set_doc_rels(&(rel("rSet", "settings", "settings.xml") + &rel("rFn", "footnotes", "footnotes.xml")));

    let with_special = format!(
        r#"<w:footnotes {NS}><w:footnote w:type="separator" w:id="-1"><w:p/></w:footnote><w:footnote w:id="7"><w:p/></w:footnote></w:footnotes>"#
    )
    .into_bytes();
    let empty = format!(r#"<w:footnotes {NS}/>"#).into_bytes();

    let f1 = validate_bytes(&build_with_pair(&base, ("word/footnotes.xml", with_special.clone()), ("word/Footnotes.xml", empty.clone()), false));
    let r1 = validate_bytes(&build_with_pair(&base, ("word/footnotes.xml", with_special), ("word/Footnotes.xml", empty.clone()), true));
    assert_order_invariant(&f1, &r1, "footnotes NOTE-PR");
    assert!(!f1.findings.iter().any(|f| matches!(f.rule, "NOTE-PR-LISTING" | "NOTE-PR-DANGLING")), "{f1:?}");

    // 2. Positive duplicate NOTE-DUP inside one twin (tests xml.parts scan-layer determinism for both spellings).
    let mut dup_base = Doc::minimal();
    dup_base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES)]));
    dup_base.set_doc_rels(&rel("rFn", "footnotes", "footnotes.xml"));
    let dup_notes =
        format!(r#"<w:footnotes {NS}><w:footnote w:id="1"><w:p/></w:footnote><w:footnote w:id="1"><w:p/></w:footnote></w:footnotes>"#).into_bytes();
    let f2 = validate_bytes(&build_with_pair(&dup_base, ("word/footnotes.xml", dup_notes.clone()), ("word/Footnotes.xml", empty.clone()), false));
    let r2 = validate_bytes(&build_with_pair(&dup_base, ("word/footnotes.xml", dup_notes.clone()), ("word/Footnotes.xml", empty.clone()), true));
    assert_order_invariant(&f2, &r2, "footnotes NOTE-DUP in lowercase twin");

    let f2b = validate_bytes(&build_with_pair(&dup_base, ("word/Footnotes.xml", dup_notes.clone()), ("word/footnotes.xml", empty.clone()), false));
    let r2b = validate_bytes(&build_with_pair(&dup_base, ("word/Footnotes.xml", dup_notes), ("word/footnotes.xml", empty.clone()), true));
    assert_order_invariant(&f2b, &r2b, "footnotes NOTE-DUP in uppercase twin");

    // 3. Positive streaming finding XML-MALFORMED in one twin must survive in both orders.
    let malformed = format!(r#"<w:footnotes {NS}><w:footnote w:id="1"><w:p>"#).into_bytes();
    let f3 = validate_bytes(&build_with_pair(&dup_base, ("word/footnotes.xml", malformed.clone()), ("word/Footnotes.xml", empty.clone()), false));
    let r3 = validate_bytes(&build_with_pair(&dup_base, ("word/footnotes.xml", malformed), ("word/Footnotes.xml", empty), true));
    assert_order_invariant(&f3, &r3, "footnotes XML-MALFORMED twin");
    assert!(
        f3.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/footnotes.xml")),
        "malformed twin must still emit XML-MALFORMED: {f3:?}"
    );
}

/// Other supporting parts selected through `supporting_part` (`styles`, `numbering`, `fontTable`,
/// `settings`, `commentsExtended`, `commentsIds`) must be entry-order independent under case collision.
#[test]
fn supporting_part_case_collisions_are_entry_order_independent() {
    // styles: REF-STYLE and STYLE-DUP-ID
    {
        let mut base = Doc::minimal();
        base.set_document(r#"<w:p><w:pPr><w:pStyle w:val="CustomStyle"/></w:pPr></w:p>"#);
        base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/styles.xml", CT_STYLES)]));
        base.set_doc_rels(&rel("rSty", "styles", "styles.xml"));
        let pop = format!(
            r#"<w:styles {NS}><w:style w:type="paragraph" w:styleId="CustomStyle"/><w:style w:type="paragraph" w:styleId="CustomStyle"/></w:styles>"#
        )
        .into_bytes();
        let emp = format!(r#"<w:styles {NS}/>"#).into_bytes();
        let f = validate_bytes(&build_with_pair(&base, ("word/styles.xml", pop.clone()), ("word/Styles.xml", emp.clone()), false));
        let r = validate_bytes(&build_with_pair(&base, ("word/styles.xml", pop), ("word/Styles.xml", emp), true));
        assert_order_invariant(&f, &r, "styles collision");
        assert!(!f.findings.iter().any(|x| matches!(x.rule, "REF-STYLE" | "STYLE-DUP-ID")), "{f:?}");
    }

    // numbering: NUM-DANGLING
    {
        let mut base = Doc::minimal();
        base.set_document(r#"<w:p><w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr></w:p>"#);
        base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/numbering.xml", CT_NUMBERING)]));
        base.set_doc_rels(&rel("rNum", "numbering", "numbering.xml"));
        let pop =
            format!(r#"<w:numbering {NS}><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#)
                .into_bytes();
        let emp = format!(r#"<w:numbering {NS}/>"#).into_bytes();
        let f = validate_bytes(&build_with_pair(&base, ("word/numbering.xml", pop.clone()), ("word/Numbering.xml", emp.clone()), false));
        let r = validate_bytes(&build_with_pair(&base, ("word/numbering.xml", pop), ("word/Numbering.xml", emp), true));
        assert_order_invariant(&f, &r, "numbering collision");
        assert!(!f.findings.iter().any(|x| x.rule == "NUM-DANGLING"), "{f:?}");
    }

    // fontTable: FONT-DUP-NAME
    {
        let mut base = Doc::minimal();
        base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/fontTable.xml", CT_FONT_TABLE)]));
        base.set_doc_rels(&rel("rFnt", "fontTable", "fontTable.xml"));
        let pop = format!(r#"<w:fonts {NS}><w:font w:name="Arial"/><w:font w:name="Arial"/></w:fonts>"#).into_bytes();
        let emp = format!(r#"<w:fonts {NS}/>"#).into_bytes();
        let f = validate_bytes(&build_with_pair(&base, ("word/fontTable.xml", pop.clone()), ("word/FontTable.xml", emp.clone()), false));
        let r = validate_bytes(&build_with_pair(&base, ("word/fontTable.xml", pop), ("word/FontTable.xml", emp), true));
        assert_order_invariant(&f, &r, "fontTable collision");
        assert!(!f.findings.iter().any(|x| x.rule == "FONT-DUP-NAME"), "{f:?}");
    }

    // settings: CUSTOMXML-SCHEMA coverage note
    {
        let mut base = Doc::minimal();
        base.set(
            "[Content_Types].xml",
            content_types_xml(&[], &[("/word/settings.xml", CT_SETTINGS), ("/customXml/itemProps1.xml", CT_CUSTOMXML_PROPS)]),
        );
        base.set(
            "customXml/itemProps1.xml",
            r#"<ds:datastoreItem xmlns:ds="http://schemas.openxmlformats.org/officeDocument/2006/customXml"><ds:schemaRefs><ds:schemaRef ds:uri="urn:example:schema"/></ds:schemaRefs></ds:datastoreItem>"#,
        );
        base.set_doc_rels(&rel("rSet", "settings", "settings.xml"));
        let pop = format!(r#"<w:settings {NS}><w:attachedSchema w:val="urn:example:schema"/></w:settings>"#).into_bytes();
        let emp = format!(r#"<w:settings {NS}/>"#).into_bytes();
        let f = validate_bytes(&build_with_pair(&base, ("word/settings.xml", pop.clone()), ("word/Settings.xml", emp.clone()), false));
        let r = validate_bytes(&build_with_pair(&base, ("word/settings.xml", pop), ("word/Settings.xml", emp), true));
        assert_order_invariant(&f, &r, "settings collision");
        assert!(!f.coverage_notes.iter().any(|n| n.contains("not attached in settings.xml")), "{f:?}");
    }

    // commentsExtended: COMMENTEX-LINK
    {
        let mut base = Doc::minimal();
        base.set(
            "[Content_Types].xml",
            content_types_xml(&[], &[("/word/comments.xml", CT_COMMENTS), ("/word/commentsExtended.xml", CT_COMMENTS_EXT)]),
        );
        base.set(
            "word/comments.xml",
            format!(r#"<w:comments {NS} xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml"><w:comment w:id="1"><w:p w14:paraId="00000001"/></w:comment></w:comments>"#),
        );
        base.set_doc_rels(&(rel("rCmt", "comments", "comments.xml") + &rel("rExt", "commentsExtended", "commentsExtended.xml")));
        let bad = r#"<w15:commentsEx xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml"><w15:commentEx w15:paraId="00000099"/></w15:commentsEx>"#.as_bytes().to_vec();
        let good = r#"<w15:commentsEx xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml"><w15:commentEx w15:paraId="00000001"/></w15:commentsEx>"#.as_bytes().to_vec();
        let f =
            validate_bytes(&build_with_pair(&base, ("word/commentsExtended.xml", bad.clone()), ("word/CommentsExtended.xml", good.clone()), false));
        let r = validate_bytes(&build_with_pair(&base, ("word/commentsExtended.xml", bad), ("word/CommentsExtended.xml", good), true));
        assert_order_invariant(&f, &r, "commentsExtended collision");
        assert!(!f.findings.iter().any(|x| x.rule == "COMMENTEX-LINK"), "{f:?}");
    }
}

/// Case-colliding relationships part (`word/_rels/document.xml.rels` vs `word/_rels/Document.xml.rels`)
/// must not flip REF-NOTE, REL-REF-MISSING, or REF-HEADER with archive order.
#[test]
fn colliding_document_rels_is_entry_order_independent() {
    let mut base = Doc::minimal();
    base.remove("word/_rels/document.xml.rels");
    base.set_document(r#"<w:p><w:r><w:footnoteReference w:id="1"/></w:r><w:hyperlink r:id="rLink"><w:r><w:t>x</w:t></w:r></w:hyperlink></w:p>"#);
    base.add_with_override(
        "word/footnotes.xml",
        CT_FOOTNOTES,
        format!(r#"<w:footnotes {NS}><w:footnote w:id="1"><w:p/></w:footnote></w:footnotes>"#),
    );

    let populated_rels = rels_xml(
        &(rel("rFn", "footnotes", "footnotes.xml")
            + r#"<Relationship Id="rLink" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com" TargetMode="External"/>"#),
    );
    let empty_rels = rels_xml("");

    let f = validate_bytes(&build_with_pair(
        &base,
        ("word/_rels/document.xml.rels", populated_rels.clone()),
        ("word/_rels/Document.xml.rels", empty_rels.clone()),
        false,
    ));
    let r =
        validate_bytes(&build_with_pair(&base, ("word/_rels/document.xml.rels", populated_rels), ("word/_rels/Document.xml.rels", empty_rels), true));

    assert_order_invariant(&f, &r, "document.xml.rels collision");
    assert!(!f.findings.iter().any(|x| matches!(x.rule, "REF-NOTE" | "REL-REF-MISSING")), "{f:?}");
}

/// Control: the same package WITHOUT the case twin keeps producing REF-NOTE exactly as before,
/// and an unrelated non-colliding style absence still fires when only footnotes collide.
#[test]
fn controls_non_colliding_ref_note_and_unrelated_style_ref_unchanged() {
    // 1. Without the case twin, empty footnotes.xml still produces REF-NOTE.
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p>"#);
    d.add_with_override("word/footnotes.xml", CT_FOOTNOTES, format!(r#"<w:footnotes {NS}/>"#));
    d.set_doc_rels(&rel("rFn", "footnotes", "footnotes.xml"));
    let report = validate_bytes(&d.build());
    assert_eq!(report.verdict, Verdict::Fail);
    assert!(report.findings.iter().any(|f| f.rule == "REF-NOTE"), "{report:?}");
    assert!(report.checks_run.contains(&"REF-NOTE"));

    // 2. When only footnotes collide, an unrelated non-colliding REF-STYLE still fires in both orders.
    let mut base = Doc::minimal();
    base.set_document(r#"<w:p><w:pPr><w:pStyle w:val="NoSuch"/></w:pPr><w:r><w:footnoteReference w:id="1"/></w:r></w:p>"#);
    base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES), ("/word/styles.xml", CT_STYLES)]));
    base.set("word/styles.xml", format!(r#"<w:styles {NS}/>"#));
    base.set_doc_rels(&(rel("rFn", "footnotes", "footnotes.xml") + &rel("rSty", "styles", "styles.xml")));
    let populated = format!(r#"<w:footnotes {NS}><w:footnote w:id="1"><w:p/></w:footnote></w:footnotes>"#).into_bytes();
    let empty = format!(r#"<w:footnotes {NS}/>"#).into_bytes();

    let f = validate_bytes(&build_with_pair(&base, ("word/footnotes.xml", populated.clone()), ("word/Footnotes.xml", empty.clone()), false));
    let r = validate_bytes(&build_with_pair(&base, ("word/footnotes.xml", populated), ("word/Footnotes.xml", empty), true));
    assert_order_invariant(&f, &r, "unrelated REF-STYLE survives footnotes collision");
    assert!(f.findings.iter().any(|x| x.rule == "REF-STYLE"), "unrelated REF-STYLE must survive: {f:?}");
    assert!(!f.findings.iter().any(|x| x.rule == "REF-NOTE"), "colliding REF-NOTE must be skipped: {f:?}");
}

/// Package-level metadata case collisions (`_rels/.rels` and `[Content_Types].xml`) and
/// `commentsIds` must also be entry-order independent.
#[test]
fn package_metadata_and_comments_ids_case_collisions_are_entry_order_independent() {
    // 1. `_rels/.rels` vs `_Rels/.rels`
    {
        let mut base = Doc::minimal();
        base.remove("_rels/.rels");
        let f = validate_bytes(&build_with_pair(&base, ("_rels/.rels", package_rels_xml()), ("_Rels/.rels", rels_xml("")), false));
        let r = validate_bytes(&build_with_pair(&base, ("_rels/.rels", package_rels_xml()), ("_Rels/.rels", rels_xml("")), true));
        assert_order_invariant(&f, &r, "_rels/.rels collision");
        assert!(!f.findings.iter().any(|x| x.rule == "PKG-NO-MAIN"), "{f:?}");
    }

    // 2. `[Content_Types].xml` vs `[content_types].xml`
    {
        let mut base = Doc::minimal();
        base.remove("[Content_Types].xml");
        let good_ct = content_types_xml(&[], &[]);
        let empty_ct =
            br#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#.to_vec();
        let f = validate_bytes(&build_with_pair(&base, ("[Content_Types].xml", good_ct.clone()), ("[content_types].xml", empty_ct.clone()), false));
        let r = validate_bytes(&build_with_pair(&base, ("[Content_Types].xml", good_ct), ("[content_types].xml", empty_ct), true));
        assert_order_invariant(&f, &r, "[Content_Types].xml collision");
        assert!(!f.findings.iter().any(|x| matches!(x.rule, "CT-UNDECLARED" | "CT-MAIN-TYPE")), "{f:?}");
    }

    // 3. `word/commentsIds.xml` vs `word/CommentsIds.xml`
    {
        let mut base = Doc::minimal();
        base.set(
            "[Content_Types].xml",
            content_types_xml(
                &[],
                &[("/word/comments.xml", CT_COMMENTS), ("/word/commentsExtended.xml", CT_COMMENTS_EXT), ("/word/commentsIds.xml", CT_COMMENTS_IDS)],
            ),
        );
        base.set(
            "word/comments.xml",
            format!(r#"<w:comments {NS} xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml"><w:comment w:id="1"><w:p w14:paraId="00000001"/></w:comment></w:comments>"#),
        );
        base.set(
            "word/commentsExtended.xml",
            r#"<w15:commentsEx xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml"><w15:commentEx w15:paraId="00000001"/></w15:commentsEx>"#,
        );
        base.set_doc_rels(
            &(rel("rCmt", "comments", "comments.xml")
                + &rel("rExt", "commentsExtended", "commentsExtended.xml")
                + &rel("rCid", "commentsIds", "commentsIds.xml")),
        );
        let good_cid = r#"<w16cid:commentsIds xmlns:w16cid="http://schemas.microsoft.com/office/word/2016/wordml/cid"><w16cid:commentId w16cid:paraId="00000001" w16cid:durableId="00000001"/></w16cid:commentsIds>"#.as_bytes().to_vec();
        let bad_cid = r#"<w16cid:commentsIds xmlns:w16cid="http://schemas.microsoft.com/office/word/2016/wordml/cid"><w16cid:commentId w16cid:paraId="00000099" w16cid:durableId="00000001"/></w16cid:commentsIds>"#.as_bytes().to_vec();
        let f = validate_bytes(&build_with_pair(&base, ("word/commentsIds.xml", good_cid.clone()), ("word/CommentsIds.xml", bad_cid.clone()), false));
        let r = validate_bytes(&build_with_pair(&base, ("word/commentsIds.xml", good_cid), ("word/CommentsIds.xml", bad_cid), true));
        assert_order_invariant(&f, &r, "commentsIds collision");
        assert!(!f.findings.iter().any(|x| x.rule == "COMMENTEX-LINK"), "{f:?}");
    }

    // 4. Exact-duplicate footnotes control: existing `PKG-DUP-ENTRY` semantics are unchanged.
    {
        let mut d = Doc::minimal();
        d.set_document(r#"<w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p>"#);
        d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotesA.xml", CT_FOOTNOTES)]));
        d.set_doc_rels(&rel("rFn", "footnotes", "footnotesA.xml"));
        d.set("word/footnotesA.xml", format!(r#"<w:footnotes {NS}><w:footnote w:id="1"><w:p/></w:footnote></w:footnotes>"#));
        d.set("word/footnotesB.xml", format!(r#"<w:footnotes {NS}/>"#));
        let dup_zip = replace_all(&d.build(), b"word/footnotesB.xml", b"word/footnotesA.xml");
        let report = validate_bytes(&dup_zip);
        assert_eq!(report.verdict, Verdict::Fail);
        assert!(report.findings.iter().any(|x| x.rule == "PKG-DUP-ENTRY"), "{report:?}");
        assert!(!report.findings.iter().any(|x| x.rule == "REF-NOTE"), "{report:?}");
        assert!(!report.checks_run.contains(&"REF-NOTE"), "{report:?}");
    }
}
