//! Case-colliding ZIP entries must yield deterministic, entry-order-independent reports.
//!
//! For fixed package content, reversing or permuting the archive order of ASCII case-colliding
//! twins (e.g. `word/footnotes.xml` vs `word/Footnotes.xml`) must produce the exact same
//! verdict, finding multiset `(rule, part, message)`, `checks_run`, and coverage-note outcome.

use crate::common::*;
use crate::raw_zip::{self, Record, build_with_cd_order};
use wordcraft_validate::{Evidence, Report, Severity, Verdict, validate_bytes};

fn rel(id: &str, kind: &str, target: &str) -> String {
    let ns = match kind {
        "commentsExtended" => "http://schemas.microsoft.com/office/2011/relationships",
        "commentsIds" => "http://schemas.microsoft.com/office/2016/09/relationships",
        _ => "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
    };
    format!(r#"<Relationship Id="{id}" Type="{ns}/{kind}" Target="{target}"/>"#)
}

fn assert_reports_identical(a: &Report, b: &Report, label: &str) {
    assert_eq!(a.verdict, b.verdict, "{label}: verdict depends on ZIP entry order\n  a: {a:?}\n  b: {b:?}");
    assert_eq!(
        &*a.findings, &*b.findings,
        "{label}: findings (rule/severity/evidence/part/message) depend on ZIP entry order\n  a: {:#?}\n  b: {:#?}",
        a.findings, b.findings
    );
    assert_eq!(a.checks_run, b.checks_run, "{label}: checks_run depends on ZIP entry order");
    assert_eq!(a.coverage_notes, b.coverage_notes, "{label}: coverage notes (content or emission order) depend on ZIP entry order");
}

fn assert_order_invariant(forward: &Report, reverse: &Report, label: &str) {
    assert_eq!(forward.verdict, Verdict::Fail, "{label}: expected Fail (forward): {forward:?}");
    assert_reports_identical(forward, reverse, label);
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

fn assert_all_permutations_invariant(reports: &[Report], label: &str) {
    assert!(reports.len() >= 2, "{label}: need at least 2 permutations");
    for (idx, other) in reports.iter().enumerate().skip(1) {
        assert_order_invariant(&reports[0], other, &format!("{label} (perm 0 vs {idx})"));
    }
}

#[test]
fn suffix_manifest_displacement_keeps_prefix_relationships_in_both_orders() {
    // Exercise the production entry cap with synthetic ZIP records.
    const PREFIX_LEN: usize = 20_000;
    const RELS: &str = "word/_rels/document.xml.rels";
    let mut records = vec![Record::new(RELS, 0, b"<Relationships><Relationship Id='rId1'")];
    records.extend((0..PREFIX_LEN - 1).map(|i| Record::new(format!("word/f{i:05}.xml"), 0, b"<a/>")));
    let types = br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#;
    records.extend([Record::new("[Content_Types].xml", 0, types), Record::new("[content_types].xml", 0, types)]);

    let first = validate_bytes(&raw_zip::build(&records));
    records[..PREFIX_LEN].rotate_left(1);
    let last = validate_bytes(&raw_zip::build(&records));

    assert_eq!(first, last, "full report depends on the position of the relationships part in the same prefix");
    for report in [&first, &last] {
        assert!(report.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some(RELS)));
    }
}

fn permutations(items: &[usize]) -> Vec<Vec<usize>> {
    if items.len() <= 1 {
        return vec![items.to_vec()];
    }
    let mut out = Vec::new();
    for (i, &first) in items.iter().enumerate() {
        let mut rest = items.to_vec();
        rest.remove(i);
        for mut tail in permutations(&rest) {
            tail.insert(0, first);
            out.push(tail);
        }
    }
    out
}

/// Validate every central-directory permutation of `extra` appended to `base`, keeping local
/// headers, offsets, and payloads fixed.
fn validate_cd_permutations(base: &Doc, extra: &[(&str, Vec<u8>)]) -> Vec<Report> {
    let mut records: Vec<Record> = base.entries.iter().map(|(name, body)| Record::new(name.as_str(), 0, body)).collect();
    let prefix_len = records.len();
    for (name, body) in extra {
        records.push(Record::new(*name, 0, body));
    }
    let extra_indices: Vec<usize> = (prefix_len..records.len()).collect();
    permutations(&extra_indices)
        .into_iter()
        .map(|perm| {
            let mut order: Vec<usize> = (0..prefix_len).collect();
            order.extend(perm);
            validate_bytes(&build_with_cd_order(&records, &order))
        })
        .collect()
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
    assert!(forward.findings.iter().all(|f| f.rule == "PKG-CASE-COLLISION"), "PKG-CASE-COLLISION must be the only finding: {:?}", forward.findings);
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

/// With no selected package root, colliding comments twins each fail the comment-threading
/// paragraph check. The per-twin coverage notes must be emitted in the same order whatever the
/// archive order, not merely contain the same set of messages.
#[test]
fn colliding_comments_threading_notes_without_root_are_emitted_in_stable_order() {
    let mut base = Doc::minimal();
    base.set("_rels/.rels", rels_xml(""));
    base.set(
        "[Content_Types].xml",
        content_types_xml(
            &[],
            &[("/word/comments.xml", CT_COMMENTS), ("/word/Comments.xml", CT_COMMENTS), ("/word/commentsExtended.xml", CT_COMMENTS_EXT)],
        ),
    );
    base.set("word/commentsExtended.xml", r#"<w15:commentsEx xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml"/>"#);
    let comments = format!(r#"<w:comments {NS}/>"#).into_bytes();
    let reports = validate_cd_permutations(&base, &[("word/comments.xml", comments.clone()), ("word/Comments.xml", comments)]);

    assert_all_permutations_invariant(&reports, "comments threading notes without a root");
    let source_notes: Vec<&String> =
        reports[0].coverage_notes.iter().filter(|n| n.contains("comment-threading") && n.contains("contributing source")).collect();
    assert!(source_notes.len() >= 2, "each colliding twin must be named in a per-source note: {:?}", reports[0].coverage_notes);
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

    // 2. Positive within-body duplicate NOTE-DUP inside either twin must be preserved in both
    // archive orders (per-source duplicate check before discarding non-selected collided facts).
    let mut dup_base = Doc::minimal();
    dup_base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES)]));
    dup_base.set_doc_rels(&rel("rFn", "footnotes", "footnotes.xml"));
    let dup_notes =
        format!(r#"<w:footnotes {NS}><w:footnote w:id="1"><w:p/></w:footnote><w:footnote w:id="1"><w:p/></w:footnote></w:footnotes>"#).into_bytes();
    let f2 = validate_bytes(&build_with_pair(&dup_base, ("word/footnotes.xml", dup_notes.clone()), ("word/Footnotes.xml", empty.clone()), false));
    let r2 = validate_bytes(&build_with_pair(&dup_base, ("word/footnotes.xml", dup_notes.clone()), ("word/Footnotes.xml", empty.clone()), true));
    assert_order_invariant(&f2, &r2, "footnotes NOTE-DUP in lowercase twin");
    assert!(
        f2.findings.iter().any(|f| f.rule == "NOTE-DUP" && f.part.as_deref() == Some("word/footnotes.xml")),
        "within-body duplicate in lowercase `word/footnotes.xml` must emit NOTE-DUP in both orders: {f2:?}"
    );

    let f2b = validate_bytes(&build_with_pair(&dup_base, ("word/Footnotes.xml", dup_notes.clone()), ("word/footnotes.xml", empty.clone()), false));
    let r2b = validate_bytes(&build_with_pair(&dup_base, ("word/Footnotes.xml", dup_notes), ("word/footnotes.xml", empty.clone()), true));
    assert_order_invariant(&f2b, &r2b, "footnotes NOTE-DUP in uppercase twin");
    assert!(
        f2b.findings.iter().any(|f| f.rule == "NOTE-DUP" && f.part.as_deref() == Some("word/Footnotes.xml")),
        "ASCII-first `word/Footnotes.xml` must retain NOTE-DUP in both orders: {f2b:?}"
    );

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
    base.set_document(
        r#"<w:p><w:r><w:footnoteReference w:id="1"/></w:r><w:hyperlink r:id="rLink"><w:r><w:t>x</w:t></w:r></w:hyperlink></w:p><w:sectPr><w:headerReference w:type="default" r:id="rHdr"/></w:sectPr>"#,
    );
    base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES), ("/word/header1.xml", CT_HEADER)]));
    base.set("word/footnotes.xml", format!(r#"<w:footnotes {NS}><w:footnote w:id="1"><w:p/></w:footnote></w:footnotes>"#));
    base.set("word/header1.xml", format!(r#"<w:hdr {NS}><w:p/></w:hdr>"#));

    let populated_rels = rels_xml(
        &(rel("rFn", "footnotes", "footnotes.xml")
            + &rel("rHdr", "header", "header1.xml")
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
    assert!(!f.findings.iter().any(|x| matches!(x.rule, "REF-NOTE" | "REL-REF-MISSING" | "REF-HEADER")), "{f:?}");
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

/// Blocker 1a: a case-colliding main twin with an unexpected root (`<other/>`) must not veto
/// independent document checks (`REL-DANGLING`, `REL-TYPED`) depending on archive order.
#[test]
fn blocker1a_collided_main_root_gate_keeps_independent_checks() {
    let mut base = Doc::minimal();
    base.remove("word/document.xml");
    base.set_doc_rels(&rel("rImg", "image", "media/lost.png"));

    let valid_main = document_xml("<w:p/>");
    let foreign_main = b"<other/>".to_vec();
    let reports = validate_cd_permutations(&base, &[("word/document.xml", valid_main), ("word/Document.xml", foreign_main)]);

    assert_all_permutations_invariant(&reports, "Blocker 1a main root gate");
    assert!(reports[0].findings.iter().any(|f| f.rule == "REL-DANGLING"), "expected REL-DANGLING: {:?}", reports[0]);
    assert!(reports[0].findings.iter().any(|f| f.rule == "REL-TYPED"), "expected REL-TYPED: {:?}", reports[0]);
    assert!(
        reports[0].coverage_notes.iter().any(|n| n.contains("owner root word/document.xml has case-colliding entries")),
        "expected collided owner-root coverage note: {:?}",
        reports[0].coverage_notes
    );
}

/// Blocker 1b: an unreadable main twin (`0xFF`) alongside a readable main twin referencing a
/// missing footnote must withhold `REF-NOTE` and omit it from `checks_run` in both archive orders.
#[test]
fn blocker1b_collided_main_readability_gate_withholds_ref_note() {
    let mut base = Doc::minimal();
    base.remove("word/document.xml");
    base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES)]));
    base.set("word/footnotes.xml", format!(r#"<w:footnotes {NS}><w:footnote w:id="8"><w:p/></w:footnote></w:footnotes>"#));
    base.set_doc_rels(&rel("rFn", "footnotes", "footnotes.xml"));

    let unreadable_main = vec![0xFF];
    let readable_main = document_xml(r#"<w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p>"#);
    let reports = validate_cd_permutations(&base, &[("word/document.xml", unreadable_main), ("word/Document.xml", readable_main)]);

    assert_all_permutations_invariant(&reports, "Blocker 1b main readability gate");
    assert!(
        reports[0].findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/document.xml")),
        "expected XML-MALFORMED on unreadable main: {:?}",
        reports[0]
    );
    assert!(!reports[0].findings.iter().any(|f| f.rule == "REF-NOTE"), "REF-NOTE must be withheld: {:?}", reports[0]);
    assert!(!reports[0].checks_run.contains(&"REF-NOTE"), "REF-NOTE must not be in checks_run: {:?}", reports[0].checks_run);
}

/// Major 2: first-match main spelling must not leak into `CT-MAIN-TYPE` part/message, `REF-HEADER`
/// message, or the missing-relationships coverage note.
#[test]
fn major2_collided_main_diagnostic_spelling_is_stable() {
    // 1. Mistyped main + missing document rels + header reference rH in uppercase main.
    {
        let mut base = Doc::minimal();
        base.remove("word/document.xml");
        base.remove("word/_rels/document.xml.rels");
        let ct = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="{CT_STYLES}"/></Types>"#
        )
        .into_bytes();
        base.set("[Content_Types].xml", ct);

        let lower_main = document_xml("<w:p/>");
        let upper_main = document_xml(r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rH"/></w:sectPr>"#);
        let reports = validate_cd_permutations(&base, &[("word/document.xml", lower_main), ("word/Document.xml", upper_main)]);

        assert_all_permutations_invariant(&reports, "Major 2 mistyped collided main + REF-HEADER");
        let ct_finding = reports[0].findings.iter().find(|f| f.rule == "CT-MAIN-TYPE").expect("expected CT-MAIN-TYPE");
        assert_eq!(ct_finding.part.as_deref(), Some("word/document.xml"));
        assert!(ct_finding.message.contains("word/document.xml"), "{ct_finding:?}");
        let hdr_finding = reports[0].findings.iter().find(|f| f.rule == "REF-HEADER").expect("expected REF-HEADER");
        assert_eq!(hdr_finding.part.as_deref(), Some("word/Document.xml"));
        assert!(hdr_finding.message.contains("the main part word/document.xml"), "{hdr_finding:?}");
        assert!(
            reports[0].coverage_notes.iter().any(|n| n.contains("the main part word/document.xml has no relationships part")),
            "{:?}",
            reports[0].coverage_notes
        );
    }

    // 2. Identical correctly-typed mains + missing document rels: note spelling stays stable.
    {
        let mut base = Doc::minimal();
        base.remove("word/document.xml");
        base.remove("word/_rels/document.xml.rels");
        let doc = document_xml("<w:p/>");
        let reports = validate_cd_permutations(&base, &[("word/document.xml", doc.clone()), ("word/Document.xml", doc)]);

        assert_all_permutations_invariant(&reports, "Major 2 identical collided mains missing rels note");
        assert!(
            reports[0].coverage_notes.iter().any(|n| n.contains("the main part word/document.xml has no relationships part")),
            "{:?}",
            reports[0].coverage_notes
        );
    }
}

/// Major 3: exact duplicates inside a case-colliding group must produce identical reports across
/// all six central-directory permutations, for both retained facts (`NOTE-DUP`) and streaming
/// checks (`XML-MALFORMED`).
#[test]
fn major3_exact_duplicates_inside_case_group_all_six_permutations() {
    let fn_xml = |ids: &[u32]| -> Vec<u8> {
        let items: String = ids.iter().map(|id| format!(r#"<w:footnote w:id="{id}"><w:p/></w:footnote>"#)).collect();
        format!(r#"<w:footnotes {NS}>{items}</w:footnotes>"#).into_bytes()
    };

    // 1. Lowercase [2] + two exact uppercase [1, 1] and [3] across all 6 permutations.
    {
        let mut base = Doc::minimal();
        base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES)]));
        base.set_doc_rels(&rel("rFn", "footnotes", "footnotes.xml"));
        let reports = validate_cd_permutations(
            &base,
            &[("word/footnotes.xml", fn_xml(&[2])), ("word/Footnotes.xml", fn_xml(&[1, 1])), ("word/Footnotes.xml", fn_xml(&[3]))],
        );
        assert_eq!(reports.len(), 6);
        assert_all_permutations_invariant(&reports, "Major 3 exact dup inside case group (NOTE-DUP)");
        assert!(reports[0].findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"), "{:?}", reports[0]);
        assert!(!reports[0].findings.iter().any(|f| f.rule == "NOTE-DUP"), "arbitrary survivor NOTE-DUP must not leak: {:?}", reports[0]);
        assert!(
            reports[0].coverage_notes.iter().any(|n| n.contains("exact-duplicate case-colliding record for word/Footnotes.xml")),
            "{:?}",
            reports[0].coverage_notes
        );
    }

    // 2. Streaming check: one exact uppercase twin is malformed XML and the other is well-formed.
    {
        let mut base = Doc::minimal();
        base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES)]));
        base.set_doc_rels(&rel("rFn", "footnotes", "footnotes.xml"));
        let malformed = format!(r#"<w:footnotes {NS}><w:footnote w:id="1"><w:p>"#).into_bytes();
        let reports = validate_cd_permutations(
            &base,
            &[("word/footnotes.xml", fn_xml(&[2])), ("word/Footnotes.xml", malformed), ("word/Footnotes.xml", fn_xml(&[3]))],
        );
        assert_eq!(reports.len(), 6);
        assert_all_permutations_invariant(&reports, "Major 3 exact dup inside case group (streaming XML-MALFORMED)");
        assert!(!reports[0].findings.iter().any(|f| f.rule == "XML-MALFORMED"), "arbitrary survivor XML-MALFORMED must not leak: {:?}", reports[0]);
    }
}

/// Major 4: when the case-collision set is empty, equal normalized names (leading-slash twins)
/// must retain exact base last-wins behavior for both `record_part_facts` (`NOTE-DUP`) and
/// relationship reachability/ownership (`XML-MALFORMED` severity).
#[test]
fn major4_non_colliding_equal_normalized_names_match_base() {
    // 1. `word/footnotes.xml` [2] followed by `/word/footnotes.xml` [1, 1]: no case collision ->
    // base reports PKG-DUP-ENTRY + count disagreement + NOTE-DUP (last-wins).
    {
        let mut base = Doc::minimal();
        base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES)]));
        base.set_doc_rels(&rel("rFn", "footnotes", "footnotes.xml"));
        let mut records: Vec<Record> = base.entries.iter().map(|(n, b)| Record::new(n.as_str(), 0, b)).collect();
        records.push(Record::new("word/footnotes.xml", 0, format!(r#"<w:footnotes {NS}><w:footnote w:id="2"><w:p/></w:footnote></w:footnotes>"#)));
        records.push(Record::new(
            "/word/footnotes.xml",
            0,
            format!(r#"<w:footnotes {NS}><w:footnote w:id="1"><w:p/></w:footnote><w:footnote w:id="1"><w:p/></w:footnote></w:footnotes>"#),
        ));
        let order: Vec<usize> = (0..records.len()).collect();
        let report = validate_bytes(&build_with_cd_order(&records, &order));
        assert_eq!(report.verdict, Verdict::Fail);
        assert!(!report.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION"), "{report:?}");
        assert!(report.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"), "{report:?}");
        assert!(
            report.findings.iter().any(|f| f.rule == "NOTE-DUP" && f.part.as_deref() == Some("word/footnotes.xml")),
            "non-colliding leading-slash duplicate must preserve base last-wins NOTE-DUP: {report:?}"
        );
    }

    // 2. Equal-normalized relationship keys without case collision (`word/_rels/document.xml.rels`
    // targeting `a.xml`, followed by `/word/_rels/document.xml.rels` targeting `b.xml`):
    // base last-wins reachability does NOT reach `a.xml`, so malformed `a.xml` stays Warning.
    {
        let mut base = Doc::minimal();
        base.remove("word/_rels/document.xml.rels");
        base.set("word/a.xml", "<broken>");
        base.set("word/b.xml", "<ok/>");
        let mut records: Vec<Record> = base.entries.iter().map(|(n, b)| Record::new(n.as_str(), 0, b)).collect();
        let rels_a = rels_xml(&rel("rA", "header", "a.xml"));
        let rels_b = rels_xml(&rel("rB", "header", "b.xml"));
        records.push(Record::new("word/_rels/document.xml.rels", 0, &rels_a));
        records.push(Record::new("/word/_rels/document.xml.rels", 0, &rels_b));

        let order_a_first: Vec<usize> = (0..records.len()).collect();
        let report_a_first = validate_bytes(&build_with_cd_order(&records, &order_a_first));
        let mal_a = report_a_first
            .findings
            .iter()
            .find(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/a.xml"))
            .expect("expected XML-MALFORMED on word/a.xml");
        assert_eq!(
            mal_a.severity,
            Severity::Warning,
            "base last-wins reachability leaves a.xml unreached (Warning) when /word/_rels/document.xml.rels is last: {report_a_first:?}"
        );

        let mut order_b_first: Vec<usize> = (0..records.len() - 2).collect();
        order_b_first.push(records.len() - 1);
        order_b_first.push(records.len() - 2);
        let report_b_first = validate_bytes(&build_with_cd_order(&records, &order_b_first));
        let mal_a2 = report_b_first
            .findings
            .iter()
            .find(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/a.xml"))
            .expect("expected XML-MALFORMED on word/a.xml");
        assert_eq!(
            mal_a2.severity,
            Severity::Error,
            "base last-wins reachability reaches a.xml (Error) when word/_rels/document.xml.rels is last: {report_b_first:?}"
        );
    }
}

/// Major 5: a case-colliding document relationships part must not set `roots_ambiguous` or
/// suppress independent package-wide positive findings (`ID-BOOKMARK-DUP`) from the unique main.
#[test]
fn major5_collided_document_rels_preserves_independent_positives() {
    let mut base = Doc::minimal();
    base.remove("word/_rels/document.xml.rels");
    base.set_document(
        r#"<w:p><w:bookmarkStart w:id="5" w:name="b1"/><w:bookmarkEnd w:id="5"/><w:bookmarkStart w:id="5" w:name="b2"/><w:bookmarkEnd w:id="5"/></w:p>"#,
    );
    let empty_rels = rels_xml("");
    let reports =
        validate_cd_permutations(&base, &[("word/_rels/document.xml.rels", empty_rels.clone()), ("word/_rels/Document.xml.rels", empty_rels)]);

    assert_all_permutations_invariant(&reports, "Major 5 collided document rels keeps ID-BOOKMARK-DUP");
    assert!(
        reports[0].findings.iter().any(|f| f.rule == "ID-BOOKMARK-DUP"),
        "independent ID-BOOKMARK-DUP from unique main must survive document.xml.rels collision: {:?}",
        reports[0]
    );
}

/// Major 6: when `[Content_Types].xml` has an unreadable case-colliding twin (`0xFF`), manifest
/// availability must be consistently ambiguous in both archive orders (no order-dependent
/// `CT-*` credits in `checks_run` or missing-relationships note).
#[test]
fn major6_collided_manifest_availability_is_order_independent() {
    let mut base = Doc::minimal();
    base.remove("[Content_Types].xml");
    base.remove("word/_rels/document.xml.rels");

    let valid_ct = content_types_xml(&[], &[]);
    let unreadable_ct = vec![0xFF];
    let reports = validate_cd_permutations(&base, &[("[Content_Types].xml", valid_ct), ("[content_types].xml", unreadable_ct)]);

    assert_all_permutations_invariant(&reports, "Major 6 collided manifest availability");
    assert!(
        reports[0].findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("[content_types].xml")),
        "expected XML-MALFORMED on [content_types].xml: {:?}",
        reports[0]
    );
    for rule in ["CT-UNDECLARED", "CT-MAIN-TYPE", "CT-DUP-MAIN", "CT-DUP-DEFAULT", "CT-DUP-OVERRIDE"] {
        assert!(!reports[0].checks_run.contains(&rule), "{rule} must not be credited when manifest is case-collided: {:?}", reports[0].checks_run);
    }
    assert!(
        !reports[0].coverage_notes.iter().any(|n| n.contains("has no relationships part; typed targets were not checked")),
        "missing-relationships note must not depend on manifest readability: {:?}",
        reports[0].coverage_notes
    );
}

/// Major 7a: the 200k pooled story-facts budget must be consumed in canonical order for collided
/// footnotes twins so neither `NOTE-DUP` nor the pooled-loss coverage note flips with archive order.
#[test]
fn major7a_pooled_facts_budget_is_order_independent() {
    let mut base = Doc::minimal();
    base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES)]));
    base.set_doc_rels(&rel("rFn", "footnotes", "footnotes.xml"));

    let mut body = String::with_capacity(2_600_000);
    body.push_str(&format!(r#"<w:footnotes {NS}>"#));
    for i in 0..100_000u32 {
        use std::fmt::Write as _;
        let _ = write!(body, r#"<w:footnote w:id="{i}"/>"#);
    }
    let mut lower = body.clone();
    lower.push_str("</w:footnotes>");
    let mut upper = body;
    upper.push_str(r#"<w:footnote w:id="0"/></w:footnotes>"#);

    let reports = validate_cd_permutations(&base, &[("word/footnotes.xml", lower.into_bytes()), ("word/Footnotes.xml", upper.into_bytes())]);

    assert_all_permutations_invariant(&reports, "Major 7a pooled story facts budget");
    assert!(
        reports[0].findings.iter().any(|f| f.rule == "NOTE-DUP" && f.part.as_deref() == Some("word/Footnotes.xml")),
        "ASCII-first word/Footnotes.xml must retain NOTE-DUP in both orders: {:?}",
        reports[0].findings
    );
    assert!(
        reports[0].coverage_notes.iter().any(|n| n.contains("pooled story facts exceeded") && n.contains("word/footnotes.xml")),
        "pooled-loss note must name word/footnotes.xml in both orders: {:?}",
        reports[0].coverage_notes
    );
}

/// Major 7b: the 200k ownership-graph step budget must traverse collided `.rels` twins in
/// canonical order so retained memberships and `REF-NOTE` do not flip with archive order.
#[test]
fn major7b_ownership_graph_budget_is_order_independent() {
    let mut base = Doc::minimal();
    base.set(
        "[Content_Types].xml",
        content_types_xml(
            &[],
            &[
                ("/word/footnotes.xml", CT_FOOTNOTES),
                ("/word/h.xml", CT_HEADER),
                ("/word/z.xml", CT_HEADER),
                ("/word/c0.xml", CT_HEADER),
                ("/word/c1.xml", CT_HEADER),
                ("/word/c2.xml", CT_HEADER),
                ("/word/c3.xml", CT_HEADER),
                ("/word/c4.xml", CT_HEADER),
            ],
        ),
    );
    base.set_doc_rels(&(rel("rFn", "footnotes", "footnotes.xml") + &rel("rH", "header", "h.xml")));
    base.set("word/footnotes.xml", format!(r#"<w:footnotes {NS}><w:footnote w:id="8"><w:p/></w:footnote></w:footnotes>"#));
    base.set("word/h.xml", format!(r#"<w:hdr {NS}><w:p/></w:hdr>"#));
    base.set("word/z.xml", format!(r#"<w:hdr {NS}><w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p></w:hdr>"#));
    for k in 0..5usize {
        base.set(&format!("word/c{k}.xml"), format!(r#"<w:hdr {NS}><w:p/></w:hdr>"#));
        let next = (k + 1) % 5;
        let mut rels = String::with_capacity(20_000 * 110);
        for j in 0..20_000u32 {
            use std::fmt::Write as _;
            let _ = write!(
                rels,
                r#"<Relationship Id="r{j}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="c{next}.xml"/>"#
            );
        }
        base.set(&format!("word/_rels/c{k}.xml.rels"), rels_xml(&rels));
    }

    let both_z_first = rels_xml(&(rel("rZ", "header", "z.xml") + &rel("rC", "header", "c0.xml")));
    let both_c_first = rels_xml(&(rel("rC", "header", "c0.xml") + &rel("rZ", "header", "z.xml")));

    // Orientation 1: unanimous edges `{c0.xml, z.xml}` across colliding twins (in opposite XML
    // orders inside the twins). Deterministic `PartId` order pushes `c0.xml` then `z.xml`, so LIFO
    // pops `z.xml` first and reports `REF-NOTE` before exhausting the 200k step budget on `c0..c4`.
    let reports = validate_cd_permutations(&base, &[("word/_rels/h.xml.rels", both_z_first), ("word/_rels/H.xml.rels", both_c_first)]);
    assert_all_permutations_invariant(&reports, "Major 7b ownership graph budget (unanimous z.xml)");
    assert!(
        reports[0].coverage_notes.iter().any(|n| n.contains("ownership graph memberships are incomplete")),
        "expected graph budget exhaustion note: {:?}",
        reports[0].coverage_notes
    );
    assert!(
        reports[0].findings.iter().any(|f| f.rule == "REF-NOTE" && f.part.as_deref() == Some("word/z.xml")),
        "expected deterministic REF-NOTE on word/z.xml in both orders: {:?}",
        reports[0].findings
    );

    // Orientation 2: unanimous edges `{a.xml, c0.xml}` where `a.xml` sorts before `c0.xml`, so LIFO
    // pops `c0.xml` first and deterministically exhausts the budget before reaching `a.xml`.
    let mut base_a = base;
    base_a.set(
        "[Content_Types].xml",
        content_types_xml(
            &[],
            &[
                ("/word/footnotes.xml", CT_FOOTNOTES),
                ("/word/h.xml", CT_HEADER),
                ("/word/a.xml", CT_HEADER),
                ("/word/c0.xml", CT_HEADER),
                ("/word/c1.xml", CT_HEADER),
                ("/word/c2.xml", CT_HEADER),
                ("/word/c3.xml", CT_HEADER),
                ("/word/c4.xml", CT_HEADER),
            ],
        ),
    );
    base_a.remove("word/z.xml");
    base_a.set("word/a.xml", format!(r#"<w:hdr {NS}><w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p></w:hdr>"#));
    let both_a_first = rels_xml(&(rel("rA", "header", "a.xml") + &rel("rC", "header", "c0.xml")));
    let both_c_first_a = rels_xml(&(rel("rC", "header", "c0.xml") + &rel("rA", "header", "a.xml")));
    let reports_swapped = validate_cd_permutations(&base_a, &[("word/_rels/H.xml.rels", both_a_first), ("word/_rels/h.xml.rels", both_c_first_a)]);
    assert_all_permutations_invariant(&reports_swapped, "Major 7b ownership graph budget (unanimous a.xml)");
    assert!(
        !reports_swapped[0].findings.iter().any(|f| f.rule == "REF-NOTE"),
        "expected deterministic exhaustion before word/a.xml in both orders: {:?}",
        reports_swapped[0].findings
    );
}

/// Major 7c: the 5,000 per-rule finding cap must drop the exact same overflow `REL-DANGLING`
/// findings across archive orders when colliding orphan `.rels` twins exceed the cap together.
#[test]
fn major7c_finding_cap_is_order_independent() {
    let base = Doc::minimal();
    // Each twin alone fits under the per-rule finding cap; together they exceed it.
    const PER_TWIN: usize = 2_501;
    let mut children = String::with_capacity(PER_TWIN * 120);
    for i in 0..PER_TWIN {
        use std::fmt::Write as _;
        let _ = write!(
            children,
            r#"<Relationship Id="r{i}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="missing_{i}.png"/>"#
        );
    }
    let rels = rels_xml(&children);
    let reports = validate_cd_permutations(&base, &[("word/_rels/a.xml.rels", rels.clone()), ("word/_rels/A.xml.rels", rels)]);

    assert_all_permutations_invariant(&reports, "Major 7c REL-DANGLING finding cap");
    let dangling: Vec<_> = reports[0].findings.iter().filter(|f| f.rule == "REL-DANGLING").collect();
    let from_upper = dangling.iter().filter(|f| f.part.as_deref() == Some("word/_rels/A.xml.rels")).count();
    let from_lower = dangling.iter().filter(|f| f.part.as_deref() == Some("word/_rels/a.xml.rels")).count();
    assert_eq!(from_upper + from_lower, dangling.len(), "every REL-DANGLING finding names one of the twins");
    assert!(dangling.len() < 2 * PER_TWIN, "the per-rule finding cap must drop some of the twins' findings: {}", dangling.len());
    assert_eq!(dangling.len(), 5_000, "expected capped 5,000 REL-DANGLING findings");
    assert_eq!(from_upper, 2_501);
    assert_eq!(from_lower, 2_499);
}

/// Minor 1: an unreadable named case-colliding record (e.g., unsupported compression method) must
/// report a stable part name without an archive-index `entry N` prefix.
#[test]
fn minor1_unreadable_collided_entry_note_has_no_archive_index() {
    let mut base = Doc::minimal();
    base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES)]));
    base.set_doc_rels(&rel("rFn", "footnotes", "footnotes.xml"));
    let body = format!(r#"<w:footnotes {NS}/>"#).into_bytes();

    let f_bytes = claim_entry_method(
        &build_with_pair(&base, ("word/footnotes.xml", body.clone()), ("word/Footnotes.xml", body.clone()), false),
        "word/Footnotes.xml",
        12,
    );
    let r_bytes = claim_entry_method(
        &build_with_pair(&base, ("word/footnotes.xml", body.clone()), ("word/Footnotes.xml", body), true),
        "word/Footnotes.xml",
        12,
    );
    let f = validate_bytes(&f_bytes);
    let r = validate_bytes(&r_bytes);

    assert_order_invariant(&f, &r, "Minor 1 unreadable collided entry note");
    assert!(
        f.coverage_notes.iter().any(|n| n == "part word/Footnotes.xml could not be read from the archive and was not checked"),
        "expected stable part-named unreadable note: {:?}",
        f.coverage_notes
    );
    assert!(
        !f.coverage_notes.iter().any(|n| n.contains("entry ") && n.contains("word/Footnotes.xml")),
        "unreadable note for collided part must not include archive index: {:?}",
        f.coverage_notes
    );
}

/// Minor 2: verify `checks_run` separately for sole-obligation skips (`REF-NOTE`, `REF-STYLE`,
/// `NUM-DANGLING`) vs partial coverage (colliding footnotes alongside active non-colliding
/// endnotes).
#[test]
fn minor2_checks_run_sole_obligation_vs_partial_coverage() {
    // 1. Sole ambiguous styles source: `REF-STYLE` records execution in `checks_run` (matching
    // base), emits no `REF-STYLE` findings, and records an ambiguity coverage note.
    {
        let mut base = Doc::minimal();
        base.set_document(r#"<w:p><w:pPr><w:pStyle w:val="CustomStyle"/></w:pPr></w:p>"#);
        base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/styles.xml", CT_STYLES)]));
        base.set_doc_rels(&rel("rSty", "styles", "styles.xml"));
        let empty = format!(r#"<w:styles {NS}/>"#).into_bytes();
        let reports = validate_cd_permutations(&base, &[("word/styles.xml", empty.clone()), ("word/Styles.xml", empty)]);
        assert_all_permutations_invariant(&reports, "Minor 2 sole ambiguous styles");
        assert!(reports[0].checks_run.contains(&"REF-STYLE"));
        assert!(!reports[0].findings.iter().any(|f| f.rule == "REF-STYLE"));
        assert!(reports[0].coverage_notes.iter().any(|n| n.contains("ambiguous styles selection")));
    }

    // 2. Sole ambiguous numbering source: `NUM-DANGLING` records execution in `checks_run`
    // (matching base), emits no `NUM-DANGLING` findings, and records an ambiguity coverage note.
    {
        let mut base = Doc::minimal();
        base.set_document(r#"<w:p><w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr></w:p>"#);
        base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/numbering.xml", CT_NUMBERING)]));
        base.set_doc_rels(&rel("rNum", "numbering", "numbering.xml"));
        let empty = format!(r#"<w:numbering {NS}/>"#).into_bytes();
        let reports = validate_cd_permutations(&base, &[("word/numbering.xml", empty.clone()), ("word/Numbering.xml", empty)]);
        assert_all_permutations_invariant(&reports, "Minor 2 sole ambiguous numbering");
        assert!(reports[0].checks_run.contains(&"NUM-DANGLING"));
        assert!(!reports[0].findings.iter().any(|f| f.rule == "NUM-DANGLING"));
        assert!(reports[0].coverage_notes.iter().any(|n| n.contains("ambiguous numbering selection")));
    }

    // 3. Partial coverage for `REF-NOTE`: colliding footnotes alongside an active non-colliding
    // endnotes source still credits `REF-NOTE` in `checks_run` (independent active scope
    // completed) while withholding footnote absence findings in both orders.
    {
        let mut base = Doc::minimal();
        base.set_document(r#"<w:p><w:r><w:footnoteReference w:id="1"/><w:endnoteReference w:id="2"/></w:r></w:p>"#);
        base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES), ("/word/endnotes.xml", CT_ENDNOTES)]));
        base.set("word/endnotes.xml", format!(r#"<w:endnotes {NS}><w:endnote w:id="2"><w:p/></w:endnote></w:endnotes>"#));
        base.set_doc_rels(&(rel("rFn", "footnotes", "footnotes.xml") + &rel("rEn", "endnotes", "endnotes.xml")));
        let pop = format!(r#"<w:footnotes {NS}><w:footnote w:id="1"><w:p/></w:footnote></w:footnotes>"#).into_bytes();
        let empty = format!(r#"<w:footnotes {NS}/>"#).into_bytes();
        let reports = validate_cd_permutations(&base, &[("word/footnotes.xml", pop), ("word/Footnotes.xml", empty)]);
        assert_all_permutations_invariant(&reports, "Minor 2 partial coverage REF-NOTE");
        assert!(reports[0].checks_run.contains(&"REF-NOTE"), "active non-colliding endnotes must keep REF-NOTE in checks_run");
        assert!(!reports[0].findings.iter().any(|f| f.rule == "REF-NOTE"), "colliding footnotes must not emit REF-NOTE: {:?}", reports[0]);
    }
}

/// Build a ZIP with per-record compression methods, emitting central directory headers in
/// `cd_order`.
fn build_with_cd_order_and_methods(records: &[(&str, u16, &[u8])], cd_order: &[usize]) -> Vec<u8> {
    let records: Vec<Record> = records.iter().map(|&(name, method, body)| Record { method, ..Record::new(name, 0, body) }).collect();
    build_with_cd_order(&records, cd_order)
}

/// Round-3 Major A: package relationships (`_rels/.rels` + `/_rels/.rels`, no case collision) must
/// iterate every matching root in `reachability`, keeping `XML-MALFORMED` on `word/a.xml` at
/// Error / Inferred in both central-directory orders (matching base).
#[test]
fn round3_major_a_package_rels_reachability_no_case_collision() {
    let ct = content_types_xml(&[("xml", "application/xml")], &[]);
    let rels_a = rels_xml(&rel("rDoc", "officeDocument", "word/a.xml"));
    let rels_b = rels_xml(&rel("rDoc", "officeDocument", "word/b.xml"));
    let records = [
        Record::new("[Content_Types].xml", 0, &ct),
        Record::new("word/a.xml", 0, "<broken>"),
        Record::new("word/b.xml", 0, "<ok/>"),
        Record::new("_rels/.rels", 0, &rels_a),
        Record::new("/_rels/.rels", 0, &rels_b),
    ];

    for (label, cd_order) in [("_rels/.rels first", [0, 1, 2, 3, 4]), ("/_rels/.rels first", [0, 1, 2, 4, 3])] {
        let report = validate_bytes(&build_with_cd_order(&records, &cd_order));
        assert!(!report.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION"), "{label}: unexpected PKG-CASE-COLLISION: {report:?}");
        assert!(report.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"), "{label}: expected PKG-DUP-ENTRY: {report:?}");
        assert!(
            report.coverage_notes.iter().any(|n| n.contains("zip directory record count disagrees")),
            "{label}: expected count disagreement note: {:?}",
            report.coverage_notes
        );
        let mal = report
            .findings
            .iter()
            .find(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/a.xml"))
            .unwrap_or_else(|| panic!("{label}: expected XML-MALFORMED on word/a.xml: {report:?}"));
        assert_eq!(mal.severity, Severity::Error, "{label}: word/a.xml must be reachable (Error): {report:?}");
        assert_eq!(mal.evidence, Evidence::Inferred, "{label}: word/a.xml evidence must be Inferred: {report:?}");
    }
}

/// Round-3 Major B: distinct reader keys that only alias after leading-slash trimming
/// (`word/Footnotes.xml` vs `/word/Footnotes.xml`) inside a case group must NOT be blanked as
/// reader-collapsed exact duplicates; each independent body must reach streaming checks and the
/// retained alias must follow a deterministic `(name, leading_slashes)` secondary key.
#[test]
fn round3_major_b_slash_alias_inside_case_group_preserves_independent_xml() {
    let fn_xml = |ids: &[u32]| -> Vec<u8> {
        let items: String = ids.iter().map(|id| format!(r#"<w:footnote w:id="{id}"><w:p/></w:footnote>"#)).collect();
        format!(r#"<w:footnotes {NS}>{items}</w:footnotes>"#).into_bytes()
    };

    // 1. Astra delta-2 probe B: `word/footnotes.xml` [2], `word/Footnotes.xml` `<broken>`,
    // `/word/Footnotes.xml` [3] across all 6 permutations -> XML-MALFORMED Error in 6/6 and no
    // false exact-duplicate survivor blanking note.
    {
        let mut base = Doc::minimal();
        base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES)]));
        base.set_doc_rels(&rel("rFn", "footnotes", "footnotes.xml"));
        let reports = validate_cd_permutations(
            &base,
            &[("word/footnotes.xml", fn_xml(&[2])), ("word/Footnotes.xml", b"<broken>".to_vec()), ("/word/Footnotes.xml", fn_xml(&[3]))],
        );
        assert_eq!(reports.len(), 6);
        assert_all_permutations_invariant(&reports, "Major B slash alias preserves XML-MALFORMED");
        for (idx, report) in reports.iter().enumerate() {
            assert_eq!(report.coverage_notes, reports[0].coverage_notes, "Major B raw note order differed at perm {idx}");
            assert!(
                report
                    .findings
                    .iter()
                    .any(|f| f.rule == "XML-MALFORMED" && f.severity == Severity::Error && f.part.as_deref() == Some("word/Footnotes.xml")),
                "perm {idx}: expected XML-MALFORMED Error on word/Footnotes.xml: {report:?}"
            );
            assert!(report.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"), "perm {idx}: expected PKG-DUP-ENTRY");
            assert!(
                !report.coverage_notes.iter().any(|n| n.contains("exact-duplicate case-colliding record")),
                "perm {idx}: distinct reader keys must not emit exact-duplicate blanking note: {:?}",
                report.coverage_notes
            );
        }
    }

    // 2. Deterministic secondary key `(name, leading_slashes)` for retained `PartFacts` (`NOTE-DUP`):
    // unslashed `word/Footnotes.xml` (`leading_slashes = 0`) consistently wins over `/word/Footnotes.xml` (`leading_slashes = 1`).
    {
        let mut base = Doc::minimal();
        base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES)]));
        base.set_doc_rels(&rel("rFn", "footnotes", "footnotes.xml"));
        let dup_on_unslashed = validate_cd_permutations(
            &base,
            &[("word/footnotes.xml", fn_xml(&[2])), ("word/Footnotes.xml", fn_xml(&[1, 1])), ("/word/Footnotes.xml", fn_xml(&[3]))],
        );
        assert_all_permutations_invariant(&dup_on_unslashed, "Major B NOTE-DUP on unslashed alias");
        assert!(dup_on_unslashed[0].findings.iter().any(|f| f.rule == "NOTE-DUP" && f.part.as_deref() == Some("word/Footnotes.xml")));

        let dup_on_slashed = validate_cd_permutations(
            &base,
            &[("word/footnotes.xml", fn_xml(&[2])), ("word/Footnotes.xml", fn_xml(&[3])), ("/word/Footnotes.xml", fn_xml(&[1, 1]))],
        );
        assert_all_permutations_invariant(&dup_on_slashed, "Major B NOTE-DUP on slashed alias");
        assert!(
            dup_on_slashed[0].findings.iter().any(|f| f.rule == "NOTE-DUP" && f.part.as_deref() == Some("word/Footnotes.xml")),
            "within-body duplicate in distinct `/word/Footnotes.xml` alias must also emit NOTE-DUP: {:?}",
            dup_on_slashed[0].findings
        );
    }

    // 3. Real reader collapse on `/word/Footnotes.xml` (2 copies) alongside distinct `word/Footnotes.xml`
    // (`<broken>`) and `word/footnotes.xml`: across all 24 permutations, only `/word/Footnotes.xml`
    // is blanked while `word/Footnotes.xml` retains its `XML-MALFORMED` Error.
    {
        let mut base = Doc::minimal();
        base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES)]));
        base.set_doc_rels(&rel("rFn", "footnotes", "footnotes.xml"));
        let reports = validate_cd_permutations(
            &base,
            &[
                ("word/footnotes.xml", fn_xml(&[2])),
                ("word/Footnotes.xml", b"<broken>".to_vec()),
                ("/word/Footnotes.xml", fn_xml(&[1, 1])),
                ("/word/Footnotes.xml", fn_xml(&[3])),
            ],
        );
        assert_eq!(reports.len(), 24);
        assert_all_permutations_invariant(&reports, "Major B mixed exact collapse + distinct slash alias");
        assert!(
            reports[0]
                .findings
                .iter()
                .any(|f| f.rule == "XML-MALFORMED" && f.severity == Severity::Error && f.part.as_deref() == Some("word/Footnotes.xml"))
        );
        assert!(!reports[0].findings.iter().any(|f| f.rule == "NOTE-DUP"));
        assert!(
            reports[0]
                .coverage_notes
                .iter()
                .any(|n| n == "exact-duplicate case-colliding record for /word/Footnotes.xml: its reader-retained body was not examined"),
            "{:?}",
            reports[0].coverage_notes
        );
    }
}

/// Round-3 Minor C:
/// (i) An exact-duplicate case-colliding entry with one method-12 copy and one readable copy must
///     not emit survivor-dependent unreadable notes across all 6 permutations.
/// (ii) Unreadable case-colliding pairs exceeding the 10,000-note cap must order pending read
///      notes deterministically before spending the cap.
#[test]
fn round3_minor_c_unreadable_notes_exact_case_and_note_cap() {
    let fn_xml = |ids: &[u32]| -> Vec<u8> {
        let items: String = ids.iter().map(|id| format!(r#"<w:footnote w:id="{id}"><w:p/></w:footnote>"#)).collect();
        format!(r#"<w:footnotes {NS}>{items}</w:footnotes>"#).into_bytes()
    };

    // (i) Delta-1 probe 3 with one exact `word/Footnotes.xml` using unsupported compression method 12.
    {
        let mut base = Doc::minimal();
        base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES)]));
        base.set_doc_rels(&rel("rFn", "footnotes", "footnotes.xml"));
        let fn2 = fn_xml(&[2]);
        let fn3 = fn_xml(&[3]);
        let fn11 = fn_xml(&[1, 1]);
        let mut recs: Vec<(&str, u16, &[u8])> = base.entries.iter().map(|(n, b)| (n.as_str(), 0u16, b.as_slice())).collect();
        let fixed_len = recs.len();
        recs.push(("word/footnotes.xml", 0, &fn2));
        recs.push(("word/Footnotes.xml", 12, &fn11));
        recs.push(("word/Footnotes.xml", 0, &fn3));

        let tail: Vec<usize> = (fixed_len..recs.len()).collect();
        let reports: Vec<Report> = permutations(&tail)
            .into_iter()
            .map(|p| {
                let mut order: Vec<usize> = (0..fixed_len).collect();
                order.extend(p);
                validate_bytes(&build_with_cd_order_and_methods(&recs, &order))
            })
            .collect();
        assert_eq!(reports.len(), 6);
        assert_all_permutations_invariant(&reports, "Minor C(i) exact-case method 12");
        for (idx, report) in reports.iter().enumerate() {
            assert_eq!(report.coverage_notes, reports[0].coverage_notes, "Minor C(i) raw note order differed at perm {idx}");
            assert!(
                !report.coverage_notes.iter().any(|n| n.contains("part word/Footnotes.xml could not be read")),
                "perm {idx}: blanked exact-duplicate survivor must not emit open-failure note: {:?}",
                report.coverage_notes
            );
            assert!(
                report
                    .coverage_notes
                    .iter()
                    .any(|n| n == "exact-duplicate case-colliding record for word/Footnotes.xml: its reader-retained body was not examined"),
                "perm {idx}: missing blanking note: {:?}",
                report.coverage_notes
            );
        }
    }

    // (ii) 3,334 method-12 pairs `X0.dat`/`x0.dat` .. `X3333.dat`/`x3333.dat`: swapping pair 3332
    // must keep the exact same surviving notes and raw note order at the 10,000-note cap.
    {
        let mut names: Vec<String> = Vec::with_capacity(6_668);
        for i in 0..3_334usize {
            names.push(format!("X{i}.dat"));
            names.push(format!("x{i}.dat"));
        }
        let recs: Vec<(&str, u16, &[u8])> = names.iter().map(|n| (n.as_str(), 12u16, b"x".as_slice())).collect();
        let order_a: Vec<usize> = (0..recs.len()).collect();
        let mut order_b = order_a.clone();
        order_b.swap(3_332 * 2, 3_332 * 2 + 1);

        let a = validate_bytes(&build_with_cd_order_and_methods(&recs, &order_a));
        let b = validate_bytes(&build_with_cd_order_and_methods(&recs, &order_b));
        assert_order_invariant(&a, &b, "Minor C(ii) 10,000-note cap on collided method-12 pairs");
        assert_eq!(a.coverage_notes, b.coverage_notes, "Minor C(ii) raw coverage note sequence must be identical across pair swap");
        assert_eq!(a.coverage_notes.len(), 10_000);
        assert_eq!(a.coverage_notes.last().map(String::as_str), Some("coverage-note budget exhausted; additional explanations omitted"));
        assert!(
            a.coverage_notes.iter().any(|n| n == "part X3332.dat could not be read from the archive and was not checked"),
            "expected X3332.dat note to survive deterministically"
        );
        assert!(
            a.coverage_notes.iter().any(|n| n == "part x3332.dat could not be read from the archive and was not checked"),
            "expected x3332.dat note to survive deterministically in lexicographic order"
        );
        assert!(
            !a.coverage_notes.iter().any(|n| n == "part x999.dat could not be read from the archive and was not checked"),
            "expected lexicographically last x999.dat note to be past the deterministic cap"
        );
    }
}

/// Round-3 Minor D: when the case-collision set is empty, read-loop open failures must be emitted
/// in place (before directory and duplicate notes), matching base note order and cap survival.
#[test]
fn round3_minor_d_non_colliding_note_order_and_cap_match_base() {
    // 1. One method-12 `err.xml` followed by two readable `val.xml` records: unreadable note precedes
    // duplicate note (exact base sequence).
    {
        let base = Doc::minimal();
        let mut recs: Vec<(&str, u16, &[u8])> = base.entries.iter().map(|(n, b)| (n.as_str(), 0u16, b.as_slice())).collect();
        recs.push(("err.xml", 12, b"<ok/>"));
        recs.push(("val.xml", 0, b"<ok/>"));
        recs.push(("val.xml", 0, b"<ok/>"));
        let order: Vec<usize> = (0..recs.len()).collect();
        let report = validate_bytes(&build_with_cd_order_and_methods(&recs, &order));
        assert!(!report.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION"));
        let err_pos = report
            .coverage_notes
            .iter()
            .position(|n| n.contains("err.xml") && n.contains("could not be read"))
            .unwrap_or_else(|| panic!("missing err.xml unreadable note: {:?}", report.coverage_notes));
        let dup_pos = report
            .coverage_notes
            .iter()
            .position(|n| n.contains("duplicate records for val.xml"))
            .unwrap_or_else(|| panic!("missing val.xml duplicate note: {:?}", report.coverage_notes));
        assert!(err_pos < dup_pos, "non-colliding unreadable note must precede duplicate note (base order): {:?}", report.coverage_notes);
    }

    // 2. Trailing data with a method-12 entry: unreadable note precedes directory-parse note.
    {
        let base = Doc::minimal();
        let mut recs: Vec<(&str, u16, &[u8])> = base.entries.iter().map(|(n, b)| (n.as_str(), 0u16, b.as_slice())).collect();
        recs.push(("err.xml", 12, b"<ok/>"));
        let order: Vec<usize> = (0..recs.len()).collect();
        let mut zip = build_with_cd_order_and_methods(&recs, &order);
        zip.extend_from_slice(b"trailing");
        let report = validate_bytes(&zip);
        let err_pos = report
            .coverage_notes
            .iter()
            .position(|n| n.contains("err.xml") && n.contains("could not be read"))
            .unwrap_or_else(|| panic!("missing err.xml unreadable note: {:?}", report.coverage_notes));
        let dir_pos = report
            .coverage_notes
            .iter()
            .position(|n| n.contains("zip central directory could not be parsed"))
            .unwrap_or_else(|| panic!("missing directory-parse note: {:?}", report.coverage_notes));
        assert!(err_pos < dir_pos, "trailing-data unreadable note must precede directory-parse note (base order): {:?}", report.coverage_notes);
    }

    // 3. 10,000 unreadable unique entries followed by two readable `x.xml` records: entry 9998's
    // unreadable note survives at the 10,000-note cap and the duplicate note is omitted (base priority).
    {
        let names: Vec<String> = (0..10_000usize).map(|i| format!("u{i:05}.dat")).collect();
        let mut recs: Vec<(&str, u16, &[u8])> = names.iter().map(|n| (n.as_str(), 12u16, b"x".as_slice())).collect();
        recs.push(("x.xml", 0, b"<a/>"));
        recs.push(("x.xml", 0, b"<b/>"));
        let order: Vec<usize> = (0..recs.len()).collect();
        let report = validate_bytes(&build_with_cd_order_and_methods(&recs, &order));
        assert_eq!(report.coverage_notes.len(), 10_000);
        assert_eq!(report.coverage_notes[9_998], "entry 9998 (u09998.dat) could not be read from the archive and was not checked");
        assert_eq!(report.coverage_notes[9_999], "coverage-note budget exhausted; additional explanations omitted");
        assert!(
            !report.coverage_notes.iter().any(|n| n.contains("duplicate records for x.xml")),
            "duplicate note must not displace entry 9998 on non-colliding archive"
        );
    }
}

/// Round-3 Minor E: case-colliding `_rels/.rels` / `_RELS/.RELS` must report that competing
/// records cannot establish a unique package root rather than claiming a twin was unexamined.
#[test]
fn round3_minor_e_package_root_collision_note_wording() {
    let mut base = Doc::minimal();
    base.remove("_rels/.rels");
    let pkg_rels = rels_xml(&rel("rId1", "officeDocument", "word/document.xml"));
    let reports = validate_cd_permutations(&base, &[("_rels/.rels", pkg_rels.clone()), ("_RELS/.RELS", pkg_rels)]);
    assert_all_permutations_invariant(&reports, "Minor E package root collision note");
    assert!(
        reports[0].coverage_notes.iter().any(|n| n.contains("competing records cannot establish a unique package root")),
        "expected accurate package-root collision note: {:?}",
        reports[0].coverage_notes
    );
    assert!(
        !reports[0].coverage_notes.iter().any(|n| n.contains("the colliding twin was not examined")),
        "package-root collision note must not falsely claim a twin was unexamined: {:?}",
        reports[0].coverage_notes
    );
}

/// Round-4 Major F: when exact duplicates inside the first 20,000 raw central-directory records
/// pull a case-colliding twin past raw record 20,000 into the bounded 20,000-entry reader window,
/// `case_collided_names` must still include it (emitting a reader-only collision coverage note
/// without expanding `PKG-CASE-COLLISION` findings past the raw directory prefix) so dependent
/// checks like `NOTE-PR-LISTING` cannot flip with central-directory order.
#[test]
fn round4_major_f_reader_visible_collision_past_raw_directory_prefix() {
    let mut base = Doc::minimal();
    base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/settings.xml", CT_SETTINGS), ("/word/footnotes.xml", CT_FOOTNOTES)]));
    base.set_doc_rels(&(rel("rSet", "settings", "settings.xml") + &rel("rFn", "footnotes", "footnotes.xml")));
    assert_eq!(base.entries.len(), 4);

    let fn_sep = format!(r#"<w:footnotes {NS}><w:footnote w:type="separator" w:id="1"><w:p/></w:footnote></w:footnotes>"#).into_bytes();
    let fn_ord = format!(r#"<w:footnotes {NS}><w:footnote w:id="1"><w:p/></w:footnote></w:footnotes>"#).into_bytes();
    let settings_listed = format!(r#"<w:settings {NS}><w:footnotePr><w:footnote w:id="1"/></w:footnotePr></w:settings>"#).into_bytes();
    let settings_empty = format!(r#"<w:settings {NS}/>"#).into_bytes();
    let expected_collision_note = "case-colliding records for word/Settings.xml, word/settings.xml: the colliding twin's content was not the selected record; dependent absence checks were skipped";

    // Probe F1: fixed-suffix footnote-duplicate swap at raw records 19,998 and 19,999 with
    // `word/settings.xml` / `word/Settings.xml` at raw records 20,000 and 20,001.
    {
        let mut records: Vec<Record> = base.entries.iter().map(|(n, b)| Record::new(n.as_str(), 0, b)).collect();
        for i in 0..19_993usize {
            records.push(Record::new(format!("d{i:05}/"), 0, b""));
        }
        assert_eq!(records.len(), 19_997);
        records.push(Record::new("word/footnotes.xml", 0, &fn_sep)); // record 19,998 (idx 19,997)
        records.push(Record::new("word/footnotes.xml", 0, &fn_ord)); // record 19,999 (idx 19,998)
        records.push(Record::new("word/settings.xml", 0, &settings_listed)); // record 20,000 (idx 19,999)
        records.push(Record::new("word/Settings.xml", 0, &settings_empty)); // record 20,001 (idx 20,000)
        assert_eq!(records.len(), 20_001);

        let order_a: Vec<usize> = (0..records.len()).collect();
        let mut order_b = order_a.clone();
        order_b.swap(19_997, 19_998);

        let a = validate_bytes(&build_with_cd_order(&records, &order_a));
        let b = validate_bytes(&build_with_cd_order(&records, &order_b));

        assert_reports_identical(&a, &b, "Major F Probe F1 (footnote-duplicate swap)");
        assert_eq!(a.coverage_notes, b.coverage_notes, "Major F Probe F1: raw coverage_notes must match");
        assert_eq!(a.verdict, Verdict::Fail, "Major F Probe F1: expected Fail: {a:?}");
        assert_eq!(a.findings.len(), 1, "Major F Probe F1: expected sole finding PKG-DUP-ENTRY: {:?}", a.findings);
        assert_eq!(a.findings[0].rule, "PKG-DUP-ENTRY", "Major F Probe F1: expected PKG-DUP-ENTRY: {:?}", a.findings);
        assert!(!a.findings.iter().any(|f| f.rule == "NOTE-PR-LISTING"), "Major F Probe F1: unexpected NOTE-PR-LISTING: {:?}", a.findings);
        assert!(!a.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION"), "Major F Probe F1: unexpected PKG-CASE-COLLISION: {:?}", a.findings);
        assert!(
            a.coverage_notes.iter().any(|n| n == expected_collision_note),
            "Major F Probe F1: missing reader-only collision note: {:?}",
            a.coverage_notes
        );
    }

    // Probe F2: settings-pair swap at raw records 20,000 and 20,001, isolated from footnotes via
    // duplicate empty directory `y/` inside the first 19,999 records.
    {
        let mut records: Vec<Record> = base.entries.iter().map(|(n, b)| Record::new(n.as_str(), 0, b)).collect();
        records.push(Record::new("word/footnotes.xml", 0, &fn_sep));
        records.push(Record::new("y/", 0, b""));
        records.push(Record::new("y/", 0, b""));
        for i in 0..19_992usize {
            records.push(Record::new(format!("d{i:05}/"), 0, b""));
        }
        assert_eq!(records.len(), 19_999);
        records.push(Record::new("word/settings.xml", 0, &settings_listed)); // record 20,000 (idx 19,999)
        records.push(Record::new("word/Settings.xml", 0, &settings_empty)); // record 20,001 (idx 20,000)
        assert_eq!(records.len(), 20_001);

        let order_a: Vec<usize> = (0..records.len()).collect();
        let mut order_b = order_a.clone();
        order_b.swap(19_999, 20_000);

        let a = validate_bytes(&build_with_cd_order(&records, &order_a));
        let b = validate_bytes(&build_with_cd_order(&records, &order_b));

        assert_reports_identical(&a, &b, "Major F Probe F2 (settings-pair swap)");
        assert_eq!(a.coverage_notes, b.coverage_notes, "Major F Probe F2: raw coverage_notes must match");
        assert_eq!(a.verdict, Verdict::Fail, "Major F Probe F2: expected Fail: {a:?}");
        assert_eq!(a.findings.len(), 1, "Major F Probe F2: expected sole finding PKG-DUP-ENTRY on y/: {:?}", a.findings);
        assert_eq!(a.findings[0].rule, "PKG-DUP-ENTRY", "Major F Probe F2: expected PKG-DUP-ENTRY: {:?}", a.findings);
        assert!(
            a.findings[0].part.as_deref() == Some("y/") || a.findings[0].message.contains("y/"),
            "Major F Probe F2: expected PKG-DUP-ENTRY on y/: {:?}",
            a.findings[0]
        );
        assert!(!a.findings.iter().any(|f| f.rule == "NOTE-PR-LISTING"), "Major F Probe F2: unexpected NOTE-PR-LISTING: {:?}", a.findings);
        assert!(!a.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION"), "Major F Probe F2: unexpected PKG-CASE-COLLISION: {:?}", a.findings);
        assert!(
            a.coverage_notes.iter().any(|n| n == expected_collision_note),
            "Major F Probe F2: missing reader-only collision note: {:?}",
            a.coverage_notes
        );
    }
}

/// Round-4 Minor E: mixed slash-alias and case-colliding package roots (`_rels/.rels`,
/// `/_rels/.rels`, `_RELS/.RELS`) targeting three distinct malformed parts must produce identical
/// reports across all 6 permutations, keep all three `XML-MALFORMED` Error/Inferred findings, and
/// emit the neutral competing-root main-selection note rather than the single-unexamined-record note.
#[test]
fn round4_minor_e_mixed_slash_and_case_package_roots() {
    let ct = concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
        r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
        r#"<Default Extension="xml" ContentType="application/xml"/>"#,
        r#"</Types>"#,
    )
    .as_bytes()
    .to_vec();
    let base = Doc {
        entries: vec![
            ("[Content_Types].xml".to_string(), ct),
            ("word/a.xml".to_string(), b"<broken>".to_vec()),
            ("word/b.xml".to_string(), b"<broken>".to_vec()),
            ("word/c.xml".to_string(), b"<broken>".to_vec()),
        ],
    };
    let rels_a = rels_xml(&rel("rId1", "officeDocument", "word/a.xml"));
    let rels_b = rels_xml(&rel("rId1", "officeDocument", "word/b.xml"));
    let rels_c = rels_xml(&rel("rId1", "officeDocument", "word/c.xml"));

    let reports = validate_cd_permutations(&base, &[("_rels/.rels", rels_a), ("/_rels/.rels", rels_b), ("_RELS/.RELS", rels_c)]);
    assert_eq!(reports.len(), 6);
    assert_all_permutations_invariant(&reports, "Minor E mixed slash + case 3-root");

    let expected_note =
        "the package main is unproven because _rels/.rels has case-colliding records; competing records cannot establish a unique package root";
    let old_note = "the package main is unproven because _rels/.rels is duplicated; the other record was not examined";

    for (idx, report) in reports.iter().enumerate() {
        let mut malformed_parts: Vec<&str> = report
            .findings
            .iter()
            .filter(|f| f.rule == "XML-MALFORMED" && f.severity == Severity::Error && f.evidence == Evidence::Inferred)
            .filter_map(|f| f.part.as_deref())
            .collect();
        malformed_parts.sort_unstable();
        assert_eq!(
            malformed_parts,
            vec!["word/a.xml", "word/b.xml", "word/c.xml"],
            "perm {idx}: expected three XML-MALFORMED Error/Inferred findings: {:?}",
            report.findings
        );
        assert!(
            report.coverage_notes.iter().any(|n| n == expected_note),
            "perm {idx}: missing neutral competing-root main note: {:?}",
            report.coverage_notes
        );
        assert!(
            !report.coverage_notes.iter().any(|n| n == old_note),
            "perm {idx}: must not emit stale duplicated-main note: {:?}",
            report.coverage_notes
        );
    }
}

/// CR 4903320484: adding an unrelated case-colliding pair (`A.dat`/`a.dat`) must not alter
/// archive-order lookup semantics for non-colliding slash aliases (e.g. `/word/_rels/document.xml.rels`
/// before `word/_rels/document.xml.rels`), keeping `XML-MALFORMED` at `Error` (matching base).
#[test]
fn cr5_4903320484_unrelated_collision_preserves_archive_order_slash_alias_lookup() {
    let mut base = Doc::minimal();
    base.remove("word/_rels/document.xml.rels");
    base.set("word/bad.xml", "<broken>");
    // Archive order: empty `/word/_rels/document.xml.rels` first, then linking `word/_rels/document.xml.rels` last.
    // On base, last-wins in `reachability` selects the linking record, so `word/bad.xml` is reachable (Error).
    base.entries.push(("/word/_rels/document.xml.rels".to_string(), rels_xml("")));
    base.entries.push(("word/_rels/document.xml.rels".to_string(), rels_xml(&rel("rBad", "header", "bad.xml"))));

    let control = validate_bytes(&base.build());
    assert!(
        control.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/bad.xml") && f.severity == Severity::Error),
        "control (no case collision) must grade reachable word/bad.xml as Error: {:?}",
        control.findings
    );

    let reports = validate_cd_permutations(&base, &[("A.dat", b"x".to_vec()), ("a.dat", b"y".to_vec())]);
    assert_all_permutations_invariant(&reports, "CR 4903320484 unrelated collision + slash-alias rels");
    assert!(
        reports[0].findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/bad.xml") && f.severity == Severity::Error),
        "unrelated A.dat/a.dat collision must not drop word/bad.xml XML-MALFORMED from Error to Warning: {:?}",
        reports[0].findings
    );
}

/// CR 4903320492: in a colliding archive, even an unrelated named unreadable entry (`word/u.xml`)
/// must emit a stable part-named note without an order-dependent `entry {index}` prefix, while a
/// non-colliding archive retains the original `entry {index} ({name})` text.
#[test]
fn cr5_4903320492_unrelated_unreadable_entry_note_is_order_independent_in_colliding_archive() {
    let base = Doc::minimal();
    let records: Vec<Record> = {
        let mut r: Vec<Record> = base.entries.iter().map(|(name, body)| Record::new(name.as_str(), 0, body)).collect();
        r.push(Record::new("A.dat", 0, b"a"));
        r.push(Record::new("a.dat", 0, b"b"));
        r.push(Record::new("word/u.xml", 0, b"<u/>"));
        r
    };
    let prefix_len = base.entries.len();
    let extra_indices: Vec<usize> = (prefix_len..records.len()).collect();
    let reports: Vec<Report> = permutations(&extra_indices)
        .into_iter()
        .map(|perm| {
            let mut order: Vec<usize> = (0..prefix_len).collect();
            order.extend(perm);
            let bytes = claim_entry_method(&build_with_cd_order(&records, &order), "word/u.xml", 12);
            validate_bytes(&bytes)
        })
        .collect();

    assert_all_permutations_invariant(&reports, "CR 4903320492 unrelated unreadable entry in colliding archive");
    assert!(
        reports[0].coverage_notes.iter().any(|n| n == "part word/u.xml could not be read from the archive and was not checked"),
        "expected stable part-named note for word/u.xml: {:?}",
        reports[0].coverage_notes
    );
    assert!(
        !reports[0].coverage_notes.iter().any(|n| n.contains("entry ") && n.contains("word/u.xml")),
        "colliding archive must not embed archive index in word/u.xml note: {:?}",
        reports[0].coverage_notes
    );

    // Non-colliding control retains the indexed format `entry {index} (word/u.xml)`.
    let mut non_colliding = Doc::minimal();
    non_colliding.set("word/u.xml", "<u/>");
    let control = validate_bytes(&claim_entry_method(&non_colliding.build(), "word/u.xml", 12));
    assert!(
        control.coverage_notes.iter().any(|n| n.starts_with("entry ") && n.contains("(word/u.xml)")),
        "non-colliding archive must keep indexed note format: {:?}",
        control.coverage_notes
    );
}

/// CR 4903320486: when `[Content_Types].xml` itself case-collides, competing readable manifests
/// must be parsed under a bound and unanimous content-type evidence retained so parts both twins
/// classify as XML still run XML checks (`XML-MALFORMED`), while disagreement or an unreadable
/// twin leaves type classification and manifest-dependent absence unestablished.
#[test]
fn cr5_4903320486_colliding_content_types_retains_unanimous_type_evidence() {
    // 1. Unanimous Override declaring `word/custom.dat` as `application/xml` (and Default variant).
    for ct_pair in [
        (content_types_xml(&[], &[("/word/custom.dat", "application/xml")]), content_types_xml(&[], &[("/word/custom.dat", "application/xml")])),
        (content_types_xml(&[("dat", "application/xml")], &[]), content_types_xml(&[("dat", "application/xml")], &[])),
        (content_types_xml(&[], &[("/word/custom.dat", "application/xml")]), content_types_xml(&[("dat", "application/xml")], &[])),
    ] {
        let mut base = Doc::minimal();
        base.remove("[Content_Types].xml");
        base.set("word/custom.dat", "<broken>");
        base.set("word/undeclared.bin", "raw");
        let reports = validate_cd_permutations(&base, &[("[Content_Types].xml", ct_pair.0), ("[content_types].xml", ct_pair.1)]);
        assert_all_permutations_invariant(&reports, "CR 4903320486 unanimous colliding manifests");
        assert!(
            reports[0].findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/custom.dat")),
            "unanimous application/xml declaration must classify word/custom.dat as XML and report XML-MALFORMED: {:?}",
            reports[0].findings
        );
        assert!(
            !reports[0].findings.iter().any(|f| f.rule == "CT-UNDECLARED"),
            "colliding manifests must not establish CT-UNDECLARED absence: {:?}",
            reports[0].findings
        );
    }

    // 2. Disagreeing manifests must not classify `word/custom.dat` as XML or emit `CT-UNDECLARED`.
    {
        let mut base = Doc::minimal();
        base.remove("[Content_Types].xml");
        base.set("word/custom.dat", "<broken>");
        let xml_ct = content_types_xml(&[], &[("/word/custom.dat", "application/xml")]);
        let bin_ct = content_types_xml(&[], &[("/word/custom.dat", "application/octet-stream")]);
        let reports = validate_cd_permutations(&base, &[("[Content_Types].xml", xml_ct), ("[content_types].xml", bin_ct)]);
        assert_all_permutations_invariant(&reports, "CR 4903320486 disagreeing colliding manifests");
        assert!(
            !reports[0].findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/custom.dat")),
            "disagreeing manifests must not classify word/custom.dat as XML: {:?}",
            reports[0].findings
        );
        assert!(!reports[0].findings.iter().any(|f| f.rule == "CT-UNDECLARED"), "{:?}", reports[0].findings);
    }

    // 3. One unreadable manifest twin leaves type evidence unestablished.
    {
        let mut base = Doc::minimal();
        base.remove("[Content_Types].xml");
        base.set("word/custom.dat", "<broken>");
        let xml_ct = content_types_xml(&[], &[("/word/custom.dat", "application/xml")]);
        let unreadable = vec![0xFF];
        let reports = validate_cd_permutations(&base, &[("[Content_Types].xml", xml_ct), ("[content_types].xml", unreadable)]);
        assert_all_permutations_invariant(&reports, "CR 4903320486 unreadable colliding manifest twin");
        assert!(
            !reports[0].findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/custom.dat")),
            "unreadable manifest twin must prevent inferring word/custom.dat type: {:?}",
            reports[0].findings
        );
    }
}

#[test]
fn collided_manifest_duplicates_survive_shared_declaration_cap() {
    let mut base = Doc::minimal();
    base.remove("[Content_Types].xml");
    let manifest = content_types_xml(&[], &vec![("/word/Custom.dat", "application/xml"); 10_001]);
    let reports = validate_cd_permutations(&base, &[("[Content_Types].xml", manifest.clone()), ("[content_types].xml", manifest)]);
    assert_all_permutations_invariant(&reports, "identical manifests with repeated Overrides");
    for report in &reports {
        let duplicates: Vec<_> = report.findings.iter().filter(|f| f.rule == "CT-DUP-OVERRIDE").collect();
        assert_eq!(duplicates.len(), 1, "expected one finding for the repeated Override: {duplicates:?}");
        assert_eq!(duplicates[0].part.as_deref(), Some("[Content_Types].xml"));
        assert_eq!(duplicates[0].message, "[Content_Types].xml declares two Override entries for part word/custom.dat");
    }
}

#[test]
fn collided_manifest_duplicates_survive_default_disagreement() {
    let mut base = Doc::minimal();
    base.remove("[Content_Types].xml");
    base.set("word/custom.dat", "<broken>");
    let xml = content_types_xml(&[("DAT", "application/xml"), ("dat", "application/xml")], &[]);
    let binary = content_types_xml(&[("dat", "application/octet-stream")], &[]);
    let reports = validate_cd_permutations(&base, &[("[Content_Types].xml", binary), ("[content_types].xml", xml)]);
    assert_all_permutations_invariant(&reports, "one manifest with repeated Defaults");
    for report in &reports {
        let duplicates: Vec<_> = report.findings.iter().filter(|f| f.rule == "CT-DUP-DEFAULT").collect();
        assert_eq!(duplicates.len(), 1, "expected one finding for the repeated Default: {duplicates:?}");
        assert_eq!(duplicates[0].part.as_deref(), Some("[Content_Types].xml"));
        assert_eq!(duplicates[0].message, "[Content_Types].xml declares two Default entries for extension dat");
        assert!(!report.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/custom.dat")));
    }
}

#[test]
fn collided_manifest_duplicates_require_the_proving_twin_to_parse_completely() {
    let mut base = Doc::minimal();
    base.remove("[Content_Types].xml");
    let mut malformed = content_types_xml(&[("broken", "application/xml"); 2], &[]);
    malformed.pop(); // Remove the final '>' from the closing Types tag.
    let complete = content_types_xml(&[("dat", "application/xml"); 2], &[]);
    let reports = validate_cd_permutations(&base, &[("[Content_Types].xml", malformed), ("[content_types].xml", complete)]);
    assert_all_permutations_invariant(&reports, "malformed manifest followed by a complete one");
    for report in &reports {
        let duplicates: Vec<_> = report.findings.iter().filter(|f| f.rule == "CT-DUP-DEFAULT").map(|f| f.message.as_str()).collect();
        assert_eq!(duplicates, ["[Content_Types].xml declares two Default entries for extension dat"]);
    }
}

#[test]
fn collided_manifest_disagreement_without_duplicates_stays_ambiguous() {
    let mut base = Doc::minimal();
    base.remove("[Content_Types].xml");
    base.set("word/custom.dat", "<broken>");
    let xml = content_types_xml(&[("dat", "application/xml")], &[]);
    let binary = content_types_xml(&[("dat", "application/octet-stream")], &[]);
    let reports = validate_cd_permutations(&base, &[("[Content_Types].xml", xml), ("[content_types].xml", binary)]);
    assert_all_permutations_invariant(&reports, "disagreeing Defaults without duplicates");
    for report in &reports {
        assert!(!report.findings.iter().any(|f| f.rule.starts_with("CT-DUP") || f.rule == "CT-UNDECLARED"));
        assert!(!report.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/custom.dat")));
        assert!(!report.checks_run.iter().any(|rule| rule.starts_with("CT-DUP")));
    }
}

// These regressions generate their ZIPs from original XML and synthetic padding in the test.
#[test]
fn fix2_collided_manifest_duplicate_evidence_requires_a_stable_record() {
    let mut base = Doc::minimal();
    base.remove("word/_rels/document.xml.rels");
    let clean = content_types_xml(&[], &[]);
    let repeated = content_types_xml(&[("dat", "application/xml"); 2], &[]);
    let stable = content_types_xml(&[("bin", "application/xml"); 2], &[]);
    let mut records: Vec<_> = base.entries.iter().map(|(name, body)| Record::new(name.as_str(), 0, body)).collect();
    records.push(Record::new("[content_types].xml", 0, &clean));
    for i in 0..19_996 {
        records.push(Record::new(format!("pad{i}/"), 0, b""));
    }
    records.push(Record::new("[content_types].xml", 0, &clean));
    records.push(Record::new("[content_types].xml", 0, &repeated));
    let mut order: Vec<_> = (0..records.len()).collect();
    for (body, expected) in [(&clean, &[][..]), (&stable, &["[Content_Types].xml declares two Default entries for extension bin"][..])] {
        records[0].body.clone_from(body);
        let repeated_last = validate_bytes(&build_with_cd_order(&records, &order));
        order.swap(20_000, 20_001);
        let clean_last = validate_bytes(&build_with_cd_order(&records, &order));
        order.swap(20_000, 20_001);
        assert_order_invariant(&repeated_last, &clean_last, "swap only central records 20,001 and 20,002");
        let duplicates: Vec<_> = repeated_last.findings.iter().filter(|f| f.rule == "CT-DUP-DEFAULT").map(|f| f.message.as_str()).collect();
        assert_eq!(duplicates, expected, "only a demonstrably unique twin can prove duplicates");
    }

    // A collapsed twin that sorts first cannot spend the stable twin's declaration budget.
    records[3].body.clone_from(&stable);
    records[20_000] = Record::new("[Content_Types].xml", 0, &clean);
    let over_budget = content_types_xml(&[("dat", "application/xml"); 20_000], &[]);
    records[20_001] = Record::new("[Content_Types].xml", 0, over_budget);
    let large_last = validate_bytes(&build_with_cd_order(&records, &order));
    order.swap(20_000, 20_001);
    let small_last = validate_bytes(&build_with_cd_order(&records, &order));
    order.swap(20_000, 20_001);
    assert_order_invariant(&large_last, &small_last, "an unproven twin cannot use up the stable twin's evidence budget");
    assert!(large_last.findings.iter().any(|f| f.rule == "CT-DUP-DEFAULT" && f.message.ends_with("extension bin")));

    // A suffix survivor is also stable if the prefix accounts for every exact repeat.
    records[0].body.clone_from(&clean);
    records[3].body.clone_from(&repeated);
    records[20_000] = Record::new("pad0/", 0, b"");
    records[20_001] = Record::new("pad1/", 0, b"");
    order.swap(3, 20_000);
    order.swap(6, 20_001);
    let report = validate_bytes(&build_with_cd_order(&records, &order));
    assert!(report.findings.iter().any(|f| f.rule == "CT-DUP-DEFAULT" && f.message.ends_with("extension dat")));
}

#[test]
fn fix3_collided_manifest_duplicate_evidence_proves_unique_suffix_twins() {
    let mut base = Doc::minimal();
    base.remove("word/_rels/document.xml.rels");
    let mut records: Vec<_> = base.entries.iter().map(|(name, body)| Record::new(name.as_str(), 0, body)).collect();
    for i in 0..19_995 {
        records.push(Record::new(format!("pad{i}/"), 0, b""));
    }
    records.push(Record::new("pad0/", 0, b"")); // Record 19,999.
    let padding = records.len();
    let twin = padding + 1;
    let fresh = padding + 2;
    let repeated = content_types_xml(&[("dat", "application/xml"); 2], &[]);
    records.extend([Record::new("pad0/", 0, b""), Record::new("[content_types].xml", 0, &repeated), Record::new("new0/", 0, b"")]);

    let validate = |records: &[Record], tail: [usize; 3]| {
        let order: Vec<_> = (0..padding).chain(tail).collect();
        validate_bytes(&build_with_cd_order(records, &order))
    };
    let duplicate_evidence = |report: &Report| {
        (
            report.findings.iter().filter(|f| f.rule == "CT-DUP-DEFAULT" && f.message.ends_with("extension dat")).count(),
            report.checks_run.iter().filter(|&&rule| rule == "CT-DUP-DEFAULT").count(),
        )
    };
    // Swap the two padding records with the twin fixed first at 20,001, then at 20,002.
    let reports = [[padding, twin, fresh], [fresh, twin, padding], [padding, fresh, twin], [fresh, padding, twin]];
    let reports = reports.map(|tail| validate(&records, tail));
    assert_eq!(reports.each_ref().map(duplicate_evidence), [(1, 1); 4], "every order must report and credit the dat duplicate");
    for [first, second] in reports.as_chunks::<2>().0 {
        assert_eq!(serde_json::to_string(first).unwrap(), serde_json::to_string(second).unwrap(), "swapping padding must preserve the report");
    }

    // Now B's last record is still 20,002, but record 20,001 is another B rather than pad0.
    records[padding] = Record::new("[content_types].xml", 0, content_types_xml(&[], &[]));
    let report = validate(&records, [fresh, padding, twin]);
    assert_eq!(duplicate_evidence(&report), (0, 0), "an earlier suffix record could use the manifest key");
}

#[test]
fn fix3_collided_manifest_duplicate_extension_normalization_keeps_slashes() {
    let base = Doc::minimal();
    let evidence = [("/dat", "//DAT"), ("/dat", "dat"), ("dat", "DAT")].map(|(first, second)| {
        let children = format!(
            r#"<Default Extension="{first}" PartName="foo" ContentType="application/xml"/>
               <Default Extension="{second}" PartName="bar" ContentType="application/xml"/>"#
        );
        let twin = String::from_utf8(content_types_xml(&[], &[])).unwrap().replace("</Types>", &format!("{children}</Types>"));
        let reports = validate_cd_permutations(&base, &[("[content_types].xml", twin.into_bytes())]);
        let report = &reports[0];
        let findings: Vec<_> = report.findings.iter().filter(|f| f.rule.starts_with("CT-DUP-")).map(|f| f.message.clone()).collect();
        let credits = report.checks_run.iter().filter(|rule| rule.starts_with("CT-DUP-")).count();
        (findings, credits)
    });
    let dat = "[Content_Types].xml declares two Default entries for extension dat";
    assert_eq!(evidence, [(vec![], 0), (vec![], 0), (vec![dat.to_string()], 1)]);
}

#[test]
fn fix2_collided_manifest_nesting_is_local_to_each_twin() {
    let mut base = Doc::minimal();
    base.remove("[Content_Types].xml");
    let open_types = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#;
    let unclosed = format!("{open_types}{}", "<x>".repeat(511));
    let complete = content_types_xml(&[("dat", "application/xml"); 2], &[]);
    let reports = validate_cd_permutations(&base, &[("[Content_Types].xml", unclosed.into_bytes()), ("[content_types].xml", complete)]);
    assert_all_permutations_invariant(&reports, "unclosed depth-512 twin followed by a complete twin");
    assert!(reports[0].findings.iter().any(|f| f.rule == "CT-DUP-DEFAULT" && f.message.ends_with("extension dat")));
}

#[test]
fn fix2_collided_manifest_duplicate_identity_uses_the_required_attribute() {
    let base = Doc::minimal();
    let probes = [
        (
            r#"<Default Extension="dat" PartName="foo" ContentType="application/xml"/>
               <Default Extension="bin" PartName="foo" ContentType="application/xml"/>"#,
            &[][..],
        ),
        (
            r#"<Default Extension="dat" PartName="foo" ContentType="application/xml"/>
               <Default Extension="DAT" PartName="bar" ContentType="application/xml"/>"#,
            &[("CT-DUP-DEFAULT", "[Content_Types].xml declares two Default entries for extension dat")][..],
        ),
        (r#"<Override Extension="dat" ContentType="application/xml"/><Override Extension="dat" ContentType="application/xml"/>"#, &[][..]),
    ];
    for (children, expected) in probes {
        let twin = String::from_utf8(content_types_xml(&[], &[])).unwrap().replace("</Types>", &format!("{children}</Types>"));
        let reports = validate_cd_permutations(&base, &[("[content_types].xml", twin.into_bytes())]);
        let duplicates: Vec<_> = reports[0]
            .findings
            .iter()
            .filter(|f| matches!(f.rule, "CT-DUP-DEFAULT" | "CT-DUP-OVERRIDE"))
            .map(|f| (f.rule, f.message.as_str()))
            .collect();
        assert_eq!(duplicates, expected, "{children}");
    }
}

#[test]
fn fix2_collided_manifest_duplicates_survive_document_gates() {
    let mut base = Doc::minimal();
    base.set_document_raw("<other/>");
    let twin = content_types_xml(&[("dat", "application/xml"); 2], &[]);
    let reports = validate_cd_permutations(&base, &[("[content_types].xml", twin.clone())]);
    assert!(reports[0].coverage_notes.iter().any(|n| n.contains("has root {}other; document checks require")));
    assert!(reports[0].findings.iter().any(|f| f.rule == "CT-DUP-DEFAULT" && f.message.ends_with("extension dat")));
    assert!(!reports[0].checks_run.contains(&"CT-UNDECLARED"));

    let strict =
        r#"<Relationship Id="rId1" Type="http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" Target="word/document.xml"/>"#;
    base.set("_rels/.rels", rels_xml(strict));
    let reports = validate_cd_permutations(&base, &[("[content_types].xml", twin)]);
    assert!(reports[0].coverage_notes.iter().any(|n| n.contains("Strict OOXML profile is unsupported")));
    assert!(reports[0].findings.iter().any(|f| f.rule == "CT-DUP-DEFAULT" && f.message.ends_with("extension dat")));
    assert!(!reports[0].checks_run.contains(&"CT-UNDECLARED"));
}

/// A competing manifest twin that cannot be fully parsed is dropped from the merge, and the report
/// says so in both archive orders instead of leaving only the generic examination note.
#[test]
fn malformed_collided_manifest_twin_is_named_in_a_coverage_note() {
    let mut base = Doc::minimal();
    base.remove("[Content_Types].xml");
    let good = content_types_xml(&[], &[]);
    let reports = validate_cd_permutations(&base, &[("[Content_Types].xml", good), ("[content_types].xml", b"<Types".to_vec())]);
    assert_all_permutations_invariant(&reports, "malformed collided manifest twin");
    assert!(
        reports[0].coverage_notes.iter().any(|n| n.contains("competing [Content_Types].xml is malformed or incomplete")),
        "expected a note naming the dropped twin: {:?}",
        reports[0].coverage_notes
    );
}

#[test]
fn fix2_collided_manifest_duplicates_credit_each_rule_once() {
    let base = Doc::minimal();
    let twin = content_types_xml(&[("dat", "application/xml"); 2], &[("/word/q.dat", "application/xml"); 2]);
    let reports = validate_cd_permutations(&base, &[("[content_types].xml", twin)]);
    for rule in ["CT-DUP-DEFAULT", "CT-DUP-OVERRIDE"] {
        assert!(reports[0].findings.iter().any(|f| f.rule == rule), "missing finding for {rule}");
        assert_eq!(reports[0].checks_run.iter().filter(|&&r| r == rule).count(), 1, "missing or repeated checks_run credit for {rule}");
    }
}

#[test]
fn fix2_collided_manifest_duplicate_overflow_keeps_independent_coverage() {
    let mut base = Doc::minimal();
    let empty = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#;
    let mut repeated = empty.replace("/>", ">");
    const DUPLICATED_EXTENSIONS: usize = 10_000;
    for i in 0..DUPLICATED_EXTENSIONS {
        let decl = format!(r#"<Default Extension="e{i}" ContentType="application/xml"/>"#);
        repeated.push_str(&decl);
        repeated.push_str(&decl);
    }
    repeated.push_str("</Types>");
    base.set("[Content_Types].xml", repeated);
    base.set("[content_types].xml", empty);
    for unreadable_count in [0, 5_000] {
        let mut records: Vec<_> = base.entries.iter().map(|(name, body)| (name.as_str(), 0, body.as_slice())).collect();
        let unreadable: Vec<_> = (0..unreadable_count).map(|i| format!("unreadable{i}.dat")).collect();
        records.extend(unreadable.iter().map(|name| (name.as_str(), 12, &b"x"[..])));
        let report = validate_bytes(&build_with_cd_order_and_methods(&records, &(0..records.len()).collect::<Vec<_>>()));
        let reported = report.findings.iter().filter(|f| f.rule == "CT-DUP-DEFAULT").count();
        assert!(reported < DUPLICATED_EXTENSIONS, "the per-rule finding cap must truncate the duplicates: {reported}");
        assert_eq!(reported, 5_000);
        let overflow = report.coverage_notes.iter().filter(|n| n.contains("CT-DUP-DEFAULT findings were found")).count();
        assert_eq!(overflow, 1, "repeated overflow notes crowd out other coverage");
        if unreadable_count > 0 {
            assert!(report.coverage_notes.iter().any(|n| n.contains("PROP-DUP-NAME was not checked")));
        }
    }
}

/// CR 4903320488: when `_rels/.rels` twins case-collide, keep root identity ambiguous but evaluate
/// entry-point profile evidence separately: unanimous complete Strict twins must still trigger the
/// Strict unsupported gate and skip Transitional checks, while disagreeing or unavailable twins
/// must never infer a profile.
#[test]
fn cr5_4903320488_colliding_package_rels_preserves_unanimous_strict_gate() {
    let strict_rels = rels_xml(
        r#"<Relationship Id="rId1" Type="http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" Target="word/document.xml"/>"#,
    );
    let strict_doc = r#"<w:document xmlns:w="http://purl.oclc.org/ooxml/wordprocessingml/main"><w:body><w:p/></w:body></w:document>"#;

    // 1. Unanimous complete Strict twins: must hit the Strict gate and skip Transitional checks.
    {
        let mut base = Doc::minimal();
        base.remove("_rels/.rels");
        base.set_document_raw(strict_doc);
        base.set("word/undeclared.bin", "raw");
        let reports = validate_cd_permutations(&base, &[("_rels/.rels", strict_rels.clone()), ("_Rels/.rels", strict_rels.clone())]);
        assert_all_permutations_invariant(&reports, "CR 4903320488 unanimous Strict colliding _rels/.rels");
        assert!(
            reports[0].coverage_notes.iter().any(|n| n.contains("Strict OOXML profile is unsupported")),
            "unanimous complete Strict twins must trigger the Strict unsupported gate: {:?}",
            reports[0].coverage_notes
        );
        assert!(
            !reports[0].checks_run.contains(&"XML-MALFORMED") && !reports[0].checks_run.contains(&"CT-UNDECLARED"),
            "Strict gate must skip Transitional document checks: {:?}",
            reports[0].checks_run
        );
        assert!(
            !reports[0].findings.iter().any(|f| f.rule == "CT-UNDECLARED"),
            "Strict gate must not emit Transitional CT-UNDECLARED findings: {:?}",
            reports[0].findings
        );
    }

    // 2. Disagreeing twins (Strict vs Transitional, and Strict vs empty): never infer Strict.
    for other_rels in [package_rels_xml(), rels_xml("")] {
        let mut base = Doc::minimal();
        base.remove("_rels/.rels");
        let reports = validate_cd_permutations(&base, &[("_rels/.rels", strict_rels.clone()), ("_Rels/.rels", other_rels)]);
        assert_all_permutations_invariant(&reports, "CR 4903320488 disagreeing colliding _rels/.rels");
        assert!(
            !reports[0].coverage_notes.iter().any(|n| n.contains("Strict OOXML profile is unsupported")),
            "disagreeing twins must not infer Strict profile: {:?}",
            reports[0].coverage_notes
        );
        assert!(reports[0].checks_run.contains(&"XML-MALFORMED"), "disagreeing twins must still run independent checks: {:?}", reports[0].checks_run);
    }

    // 3. Unavailable twin (Strict vs unreadable 0xFF): never infer Strict.
    {
        let mut base = Doc::minimal();
        base.remove("_rels/.rels");
        let reports = validate_cd_permutations(&base, &[("_rels/.rels", strict_rels), ("_Rels/.rels", vec![0xFF])]);
        assert_all_permutations_invariant(&reports, "CR 4903320488 unreadable colliding _rels/.rels twin");
        assert!(
            !reports[0].coverage_notes.iter().any(|n| n.contains("Strict OOXML profile is unsupported")),
            "unreadable twin must not infer Strict profile: {:?}",
            reports[0].coverage_notes
        );
        assert!(reports[0].checks_run.contains(&"XML-MALFORMED"), "unreadable twin must still run independent checks: {:?}", reports[0].checks_run);
    }
}

/// CR 4903320480: a one-sided edge through case-colliding `.rels` twins stays possible
/// reachability (grading malformed XML as reachable Error) without establishing proven story
/// ownership for owner-local absence checks (`REF-NOTE`), while an independent unambiguous path
/// or unanimous complete twins still establish membership.
#[test]
fn cr5_4903320480_one_sided_colliding_rels_edge_does_not_establish_ownership() {
    let make_base = || {
        let mut base = Doc::minimal();
        base.set(
            "[Content_Types].xml",
            content_types_xml(
                &[],
                &[("/word/footnotes.xml", CT_FOOTNOTES), ("/word/h.xml", CT_HEADER), ("/word/z.xml", CT_HEADER), ("/word/z_bad.xml", CT_HEADER)],
            ),
        );
        base.set_doc_rels(&(rel("rFn", "footnotes", "footnotes.xml") + &rel("rH", "header", "h.xml")));
        base.set("word/footnotes.xml", format!(r#"<w:footnotes {NS}><w:footnote w:id="8"><w:p/></w:footnote></w:footnotes>"#));
        base.set("word/h.xml", format!(r#"<w:hdr {NS}><w:p/></w:hdr>"#));
        base.set("word/z.xml", format!(r#"<w:hdr {NS}><w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p></w:hdr>"#));
        base.set("word/z_bad.xml", "<broken>");
        base
    };

    let z_rels = rels_xml(&(rel("rZ", "header", "z.xml") + &rel("rBad", "header", "z_bad.xml")));
    let empty_rels = rels_xml("");

    // 1. One-sided edge: `h.xml.rels` -> `z.xml` + `z_bad.xml`, `H.xml.rels` -> empty.
    // Must NOT emit REF-NOTE on unproven ownership, but z_bad.xml stays reachable (Error).
    {
        let base = make_base();
        let reports = validate_cd_permutations(&base, &[("word/_rels/h.xml.rels", z_rels.clone()), ("word/_rels/H.xml.rels", empty_rels.clone())]);
        assert_all_permutations_invariant(&reports, "CR 4903320480 one-sided colliding rels edge");
        assert!(
            !reports[0].findings.iter().any(|f| f.rule == "REF-NOTE"),
            "one-sided colliding .rels edge must not establish ownership for REF-NOTE: {:?}",
            reports[0].findings
        );
        assert!(
            reports[0]
                .findings
                .iter()
                .any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/z_bad.xml") && f.severity == Severity::Error),
            "one-sided edge must remain possible reachability for XML-MALFORMED: {:?}",
            reports[0].findings
        );
    }

    // 2. Independent unambiguous path from `document.xml.rels` -> `z.xml` still establishes ownership.
    {
        let mut base = make_base();
        base.set_doc_rels(&(rel("rFn", "footnotes", "footnotes.xml") + &rel("rH", "header", "h.xml") + &rel("rZ", "header", "z.xml")));
        let reports = validate_cd_permutations(&base, &[("word/_rels/h.xml.rels", z_rels.clone()), ("word/_rels/H.xml.rels", empty_rels)]);
        assert_all_permutations_invariant(&reports, "CR 4903320480 independent unambiguous path");
        assert!(
            reports[0].findings.iter().any(|f| f.rule == "REF-NOTE" && f.part.as_deref() == Some("word/z.xml")),
            "independent unambiguous path must still establish ownership and emit REF-NOTE: {:?}",
            reports[0].findings
        );
    }

    // 3. Unanimous complete twins both linking to `z.xml` establish ownership (matching base in both orders).
    {
        let base = make_base();
        let reports = validate_cd_permutations(&base, &[("word/_rels/h.xml.rels", z_rels.clone()), ("word/_rels/H.xml.rels", z_rels)]);
        assert_all_permutations_invariant(&reports, "CR 4903320480 unanimous colliding rels twins");
        assert!(
            reports[0].findings.iter().any(|f| f.rule == "REF-NOTE" && f.part.as_deref() == Some("word/z.xml")),
            "unanimous complete .rels twins must preserve REF-NOTE: {:?}",
            reports[0].findings
        );
    }
}

/// CR 4903320465: an unrelated case collision between ordinary data parts (`word/foo.bin` /
/// `word/Foo.bin`) cannot hide a relationship declaration, so `complete_internal_targets` must
/// keep the complete inventory and keep an unreferenced tombstone `[trash]/0001.dat` as a
/// coverage note rather than escalating it to a `CT-UNDECLARED` Error.
#[test]
fn cr5_4903320465_unrelated_data_collision_preserves_tombstone_coverage_note() {
    let mut base = Doc::minimal();
    base.set("[Content_Types].xml", content_types_xml(&[("bin", "application/octet-stream")], &[]));
    base.set("[trash]/0001.dat", vec![0xff, 0xff, 0xff, 0xff]);

    let control = validate_bytes(&base.build());
    assert!(
        !control.findings.iter().any(|f| f.rule == "CT-UNDECLARED"),
        "control must not emit CT-UNDECLARED Error for unreferenced tombstone: {:?}",
        control.findings
    );
    assert!(
        control.coverage_notes.iter().any(|n| n.contains("CT-UNDECLARED:") && n.contains("[trash]/0001.dat")),
        "control must record tombstone coverage note: {:?}",
        control.coverage_notes
    );

    let reports = validate_cd_permutations(&base, &[("word/foo.bin", b"a".to_vec()), ("word/Foo.bin", b"b".to_vec())]);
    assert_all_permutations_invariant(&reports, "CR 4903320465 unrelated data collision + tombstone");
    assert!(
        !reports[0].findings.iter().any(|f| f.rule == "CT-UNDECLARED"),
        "unrelated data-part collision must not turn tombstone coverage note into CT-UNDECLARED Error: {:?}",
        reports[0].findings
    );
    assert!(
        reports[0].coverage_notes.iter().any(|n| n.contains("CT-UNDECLARED:") && n.contains("[trash]/0001.dat")),
        "unrelated data-part collision must preserve tombstone coverage note: {:?}",
        reports[0].coverage_notes
    );
}

/// CR 4903320477: an unrelated data-part collision must not discard `possible_drawing_targets` and
/// escalate an unused media part's `MEDIA-MAGIC` Warning into an Error, while an ambiguous
/// (case-colliding) drawing owner still keeps all its `.rels` targets possible (`Error`).
#[test]
fn cr5_4903320477_unrelated_data_collision_preserves_unused_media_magic_warning() {
    // 1. Unrelated data-part collision keeps unused media downgraded to Warning.
    {
        let mut base = Doc::minimal();
        base.set("[Content_Types].xml", content_types_xml(&[("bin", "application/octet-stream"), ("png", "image/png")], &[]));
        base.set("word/media/unused.png", b"not a png".to_vec());

        let control = validate_bytes(&base.build());
        assert!(
            control
                .findings
                .iter()
                .any(|f| f.rule == "MEDIA-MAGIC" && f.part.as_deref() == Some("word/media/unused.png") && f.severity == Severity::Warning),
            "control must grade unused media mismatch as Warning: {:?}",
            control.findings
        );

        let reports = validate_cd_permutations(&base, &[("word/foo.bin", b"a".to_vec()), ("word/Foo.bin", b"b".to_vec())]);
        assert_all_permutations_invariant(&reports, "CR 4903320477 unrelated data collision + unused media");
        assert!(
            reports[0]
                .findings
                .iter()
                .any(|f| f.rule == "MEDIA-MAGIC" && f.part.as_deref() == Some("word/media/unused.png") && f.severity == Severity::Warning),
            "unrelated data-part collision must not escalate unused MEDIA-MAGIC Warning to Error: {:?}",
            reports[0].findings
        );
    }

    // 2. Ambiguous drawing owner (`word/document.xml` vs `word/Document.xml`) keeps declared targets
    // possible so `word/media/declared.png` retains `Error` in both archive orders.
    {
        let mut base = Doc::minimal();
        base.remove("word/document.xml");
        base.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[]));
        base.set_doc_rels(&rel("rImg", "image", "media/declared.png"));
        base.set("word/media/declared.png", b"not a png".to_vec());
        let plain_doc = document_xml("<w:p/>");
        let reports = validate_cd_permutations(&base, &[("word/document.xml", plain_doc.clone()), ("word/Document.xml", plain_doc)]);
        assert_all_permutations_invariant(&reports, "CR 4903320477 ambiguous drawing owner keeps targets possible");
        assert!(
            reports[0]
                .findings
                .iter()
                .any(|f| f.rule == "MEDIA-MAGIC" && f.part.as_deref() == Some("word/media/declared.png") && f.severity == Severity::Error),
            "ambiguous drawing owner must keep declared target possible (MEDIA-MAGIC Error): {:?}",
            reports[0].findings
        );
    }
}

/// CR 4903320472: `CONTENTPART-TYPE` must not be credited in `checks_run` when the collision guard
/// skips the only owner before any type comparison, and must retain credit when an independent
/// owner completes a comparison.
#[test]
fn cr5_4903320472_contentpart_type_omits_credit_when_sole_owner_skips() {
    let cp_rel = r#"<Relationship Id="rCp" Type="http://example.com/contentPartTarget" Target="data/item.xml"/>"#;
    let cp_markup = r#"<w:p><w:sdt><w:sdtContent><w:r><w:contentPart r:id="rCp"/></w:r></w:sdtContent></w:sdt></w:p>"#;

    // 1. Sole contentPart owner skips due to collided `word/_rels/document.xml.rels`.
    {
        let mut base = Doc::minimal();
        base.remove("word/_rels/document.xml.rels");
        base.set_document(cp_markup);
        base.add_with_override("word/data/item.xml", "application/xml", b"<root/>".to_vec());
        let reports =
            validate_cd_permutations(&base, &[("word/_rels/document.xml.rels", rels_xml(cp_rel)), ("word/_rels/Document.xml.rels", rels_xml(""))]);
        assert_all_permutations_invariant(&reports, "CR 4903320472 sole contentPart owner skipped");
        assert!(
            !reports[0].checks_run.contains(&"CONTENTPART-TYPE"),
            "CONTENTPART-TYPE must not be in checks_run when sole owner skipped: {:?}",
            reports[0].checks_run
        );
    }

    // 2. Independent owner (`word/header1.xml`) completes a comparison alongside the skipped owner.
    {
        let mut base = Doc::minimal();
        base.remove("word/_rels/document.xml.rels");
        base.set_document(cp_markup);
        base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/data/item.xml", "text/xml"), ("/word/header1.xml", CT_HEADER)]));
        base.set("word/data/item.xml", "<root/>");
        base.set("word/header1.xml", format!(r#"<w:hdr {NS}>{cp_markup}</w:hdr>"#));
        base.set("word/_rels/header1.xml.rels", rels_xml(cp_rel));
        let reports =
            validate_cd_permutations(&base, &[("word/_rels/document.xml.rels", rels_xml(cp_rel)), ("word/_rels/Document.xml.rels", rels_xml(""))]);
        assert_all_permutations_invariant(&reports, "CR 4903320472 independent contentPart owner completes");
        assert!(
            reports[0].checks_run.contains(&"CONTENTPART-TYPE"),
            "CONTENTPART-TYPE must remain in checks_run when an independent owner completes a comparison: {:?}",
            reports[0].checks_run
        );
    }
}

/// CR 4903320475: `REL-TYPED` must not be credited in `checks_run` when both typed-target and
/// image-reference comparisons skip due to collided `.rels` twins, and must retain credit when an
/// independent source completes either path.
#[test]
fn cr5_4903320475_rel_typed_omits_credit_when_both_paths_skip() {
    let a_ns = "http://schemas.openxmlformats.org/drawingml/2006/main";
    let blip_doc = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><w:document {NS} xmlns:a="{a_ns}"><w:body><w:p><w:r><w:drawing><a:blip r:embed="rImg"/></w:drawing></w:r></w:p></w:body></w:document>"#
    );
    let img_rel = rel("rImg", "image", "media/pic.png");
    let png_bytes = b"\x89PNG\r\n\x1a\npng body".to_vec();

    // 1. Both typed-target and image-reference paths skip due to collided `document.xml.rels`.
    {
        let mut base = Doc::minimal();
        base.remove("word/_rels/document.xml.rels");
        base.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[]));
        base.set("word/media/pic.png", png_bytes.clone());
        base.set("word/document.xml", blip_doc.clone());
        let reports =
            validate_cd_permutations(&base, &[("word/_rels/document.xml.rels", rels_xml(&img_rel)), ("word/_rels/Document.xml.rels", rels_xml(""))]);
        assert_all_permutations_invariant(&reports, "CR 4903320475 both REL-TYPED paths skipped");
        assert!(
            !reports[0].checks_run.contains(&"REL-TYPED"),
            "REL-TYPED must not be in checks_run when both paths skipped: {:?}",
            reports[0].checks_run
        );
    }

    // 2. Independent image-reference source (`word/header1.xml`) completes while `document.xml.rels` skips.
    {
        let mut base = Doc::minimal();
        base.remove("word/_rels/document.xml.rels");
        base.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[("/word/header1.xml", CT_HEADER)]));
        base.set("word/media/pic.png", png_bytes.clone());
        base.set("word/document.xml", blip_doc.clone());
        base.set(
            "word/header1.xml",
            format!(r#"<w:hdr {NS} xmlns:a="{a_ns}"><w:p><w:r><w:drawing><a:blip r:embed="rImg"/></w:drawing></w:r></w:p></w:hdr>"#),
        );
        base.set("word/_rels/header1.xml.rels", rels_xml(&img_rel));
        let reports =
            validate_cd_permutations(&base, &[("word/_rels/document.xml.rels", rels_xml(&img_rel)), ("word/_rels/Document.xml.rels", rels_xml(""))]);
        assert_all_permutations_invariant(&reports, "CR 4903320475 independent image-ref source completes");
        assert!(
            reports[0].checks_run.contains(&"REL-TYPED"),
            "REL-TYPED must stay in checks_run when an independent image-ref source completes: {:?}",
            reports[0].checks_run
        );
    }

    // 3. Independent typed-target source (`word/_rels/document.xml.rels`) completes while `header1.xml.rels` skips.
    {
        let mut base = Doc::minimal();
        base.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[("/word/header1.xml", CT_HEADER)]));
        base.set("word/media/pic.png", png_bytes);
        base.set_doc_rels(&img_rel);
        base.set(
            "word/header1.xml",
            format!(r#"<w:hdr {NS} xmlns:a="{a_ns}"><w:p><w:r><w:drawing><a:blip r:embed="rImg"/></w:drawing></w:r></w:p></w:hdr>"#),
        );
        let reports =
            validate_cd_permutations(&base, &[("word/_rels/header1.xml.rels", rels_xml(&img_rel)), ("word/_rels/Header1.xml.rels", rels_xml(""))]);
        assert_all_permutations_invariant(&reports, "CR 4903320475 independent typed-target source completes");
        assert!(
            reports[0].checks_run.contains(&"REL-TYPED"),
            "REL-TYPED must stay in checks_run when main typed-target check completes: {:?}",
            reports[0].checks_run
        );
    }
}

/// CR 4903320466: per-source within-body definition duplicates (`NOTE-DUP`, `ID-COMMENT-DUP`) in
/// non-selected collided twins must still be reported without combining definitions across twins,
/// while ambiguous absence checks (`REF-NOTE`, `ID-COMMENT-REF`) remain withheld.
#[test]
fn cr5_4903320466_within_body_definition_duplicates_survive_collided_discard() {
    let empty_fn = format!(r#"<w:footnotes {NS}/>"#).into_bytes();
    let one_fn = format!(r#"<w:footnotes {NS}><w:footnote w:id="1"><w:p/></w:footnote></w:footnotes>"#).into_bytes();
    let dup_fn =
        format!(r#"<w:footnotes {NS}><w:footnote w:id="1"><w:p/></w:footnote><w:footnote w:id="1"><w:p/></w:footnote></w:footnotes>"#).into_bytes();

    // 1. Within-body duplicate in lowercase `word/footnotes.xml` alongside empty `word/Footnotes.xml`:
    // must report `NOTE-DUP` on `word/footnotes.xml` while still withholding `REF-NOTE`.
    {
        let mut base = Doc::minimal();
        base.set_document(r#"<w:p><w:r><w:footnoteReference w:id="99"/></w:r></w:p>"#);
        base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES)]));
        base.set_doc_rels(&rel("rFn", "footnotes", "footnotes.xml"));
        let reports = validate_cd_permutations(&base, &[("word/footnotes.xml", dup_fn), ("word/Footnotes.xml", empty_fn.clone())]);
        assert_all_permutations_invariant(&reports, "CR 4903320466 lowercase twin NOTE-DUP");
        assert!(
            reports[0].findings.iter().any(|f| f.rule == "NOTE-DUP" && f.part.as_deref() == Some("word/footnotes.xml")),
            "within-body duplicate in word/footnotes.xml must still emit NOTE-DUP: {:?}",
            reports[0].findings
        );
        assert!(
            !reports[0].findings.iter().any(|f| f.rule == "REF-NOTE"),
            "REF-NOTE must stay withheld when footnotes source is ambiguous: {:?}",
            reports[0].findings
        );
    }

    // 2. One definition of ID 1 in each twin (and slash alias): must NEVER combine across twins.
    {
        let mut base = Doc::minimal();
        base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES)]));
        base.set_doc_rels(&rel("rFn", "footnotes", "footnotes.xml"));
        let reports = validate_cd_permutations(
            &base,
            &[("word/Footnotes.xml", one_fn.clone()), ("word/footnotes.xml", one_fn.clone()), ("/word/footnotes.xml", one_fn)],
        );
        assert_all_permutations_invariant(&reports, "CR 4903320466 never combine across twins");
        assert!(
            !reports[0].findings.iter().any(|f| f.rule == "NOTE-DUP"),
            "definitions in distinct twins must never combine into NOTE-DUP: {:?}",
            reports[0].findings
        );
    }

    // 3. Within-body `ID-COMMENT-DUP` in lowercase `word/comments.xml` alongside empty `word/Comments.xml`.
    {
        let mut base = Doc::minimal();
        base.set_document(r#"<w:p><w:r><w:commentReference w:id="99"/></w:r></w:p>"#);
        base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/comments.xml", CT_COMMENTS)]));
        base.set_doc_rels(&rel("rCm", "comments", "comments.xml"));
        let dup_cm =
            format!(r#"<w:comments {NS}><w:comment w:id="1"><w:p/></w:comment><w:comment w:id="1"><w:p/></w:comment></w:comments>"#).into_bytes();
        let empty_cm = format!(r#"<w:comments {NS}/>"#).into_bytes();
        let reports = validate_cd_permutations(&base, &[("word/comments.xml", dup_cm), ("word/Comments.xml", empty_cm)]);
        assert_all_permutations_invariant(&reports, "CR 4903320466 lowercase twin ID-COMMENT-DUP");
        assert!(
            reports[0].findings.iter().any(|f| f.rule == "ID-COMMENT-DUP" && f.part.as_deref() == Some("word/comments.xml")),
            "within-body duplicate in word/comments.xml must still emit ID-COMMENT-DUP: {:?}",
            reports[0].findings
        );
        assert!(
            !reports[0].findings.iter().any(|f| f.rule == "ID-COMMENT-REF"),
            "ID-COMMENT-REF must stay withheld when comments source is ambiguous: {:?}",
            reports[0].findings
        );
    }
}

/// Astra delta-5 finding 1: Strict profile gating must not regress non-colliding packages whose
/// root selection is ambiguous (slash aliases or competing Strict main targets), and collided
/// Strict twins must require `inventory_complete` (e.g. a discarded Transitional declaration
/// missing `Id` must prevent unanimous Strict).
#[test]
fn fix6_finding1_strict_profile_respects_non_colliding_ambiguity_and_inventory_complete() {
    let strict_type = "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument";
    let trans_type = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
    let strict_rels = rels_xml(&format!(r#"<Relationship Id="rId1" Type="{strict_type}" Target="word/document.xml"/>"#));
    let trans_rels = rels_xml(&format!(r#"<Relationship Id="rId1" Type="{trans_type}" Target="word/document.xml"/>"#));

    // (i) Non-colliding slash aliases: Strict `_rels/.rels` + Transitional `/_rels/.rels` with
    // malformed XML. Must emit `XML-MALFORMED` in both orders (matching previous head/base).
    {
        let mut base = Doc::minimal();
        base.remove("_rels/.rels");
        base.set("word/document.xml", "<broken>");
        let reports = validate_cd_permutations(&base, &[("_rels/.rels", strict_rels.clone()), ("/_rels/.rels", trans_rels)]);
        for (idx, r) in reports.iter().enumerate() {
            assert!(
                r.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/document.xml")),
                "order {idx}: slash-alias Strict+Transitional _rels/.rels must not lose XML-MALFORMED: {:?}",
                r.findings
            );
            assert!(
                !r.coverage_notes.iter().any(|n| n.contains("Strict OOXML profile is unsupported")),
                "order {idx}: slash-alias root ambiguity must not gate on Strict: {:?}",
                r.coverage_notes
            );
        }
    }

    // (ii) Single `_rels/.rels` with two distinct Strict main targets, one malformed:
    // must Fail with `XML-MALFORMED` Error (not Incomplete with zero findings).
    {
        let mut base = Doc::minimal();
        base.set(
            "_rels/.rels",
            rels_xml(&format!(
                r#"<Relationship Id="rId1" Type="{strict_type}" Target="word/document.xml"/><Relationship Id="rId2" Type="{strict_type}" Target="word/doc2.xml"/>"#
            )),
        );
        base.set("word/doc2.xml", "<broken>");
        let r = validate_bytes(&base.build());
        assert_eq!(r.verdict, Verdict::Fail, "two competing Strict main targets with malformed target must Fail: {:?}", r);
        assert!(
            r.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/doc2.xml") && f.severity == Severity::Error),
            "expected XML-MALFORMED Error on word/doc2.xml: {:?}",
            r.findings
        );
    }

    // (iii) Collided Strict twins where one twin also has a discarded Transitional declaration
    // without an `Id` attribute (`inventory_complete == false`, `incomplete == false`):
    // must NOT establish unanimous Strict.
    {
        let mut base = Doc::minimal();
        base.remove("_rels/.rels");
        base.set("word/document.xml", "<broken>");
        let strict_with_discarded_trans = rels_xml(&format!(
            r#"<Relationship Id="rId1" Type="{strict_type}" Target="word/document.xml"/><Relationship Type="{trans_type}" Target="word/document.xml"/>"#
        ));
        let reports = validate_cd_permutations(&base, &[("_rels/.rels", strict_rels), ("_Rels/.rels", strict_with_discarded_trans)]);
        assert_all_permutations_invariant(&reports, "Astra delta-5 finding 1 collided Strict + discarded Transitional");
        assert!(
            !reports[0].coverage_notes.iter().any(|n| n.contains("Strict OOXML profile is unsupported")),
            "discarded Transitional declaration (inventory_complete=false) must not establish unanimous Strict: {:?}",
            reports[0].coverage_notes
        );
        assert!(
            reports[0].findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/document.xml")),
            "must run independent XML check when Strict unanimity is not complete: {:?}",
            reports[0].findings
        );
    }
}

/// Astra delta-5 finding 2: `check_custom_xml` must iterate entries through the canonical
/// diagnostic entry view so colliding custom XML properties parts produce identical coverage
/// notes in both orders, including under the default 10,000-note cap.
#[test]
fn fix6_finding2_check_custom_xml_uses_diagnostic_entry_order() {
    let ct_custom_props = "application/vnd.openxmlformats-officedocument.customXmlProperties+xml";
    let ns_ds = "http://schemas.openxmlformats.org/officeDocument/2006/customXml";
    let make_props = |prefix: &str, count: usize| {
        let mut s = format!(r#"<ds:datastoreItem xmlns:ds="{ns_ds}" ds:itemID="{{00000000-0000-0000-0000-000000000001}}"><ds:schemaRefs>"#);
        for i in 0..count {
            use std::fmt::Write;
            let _ = write!(s, r#"<ds:schemaRef ds:uri="urn:{prefix}:{i}"/>"#);
        }
        s.push_str("</ds:schemaRefs></ds:datastoreItem>");
        s.into_bytes()
    };

    let mut base = Doc::minimal();
    base.set("[Content_Types].xml", content_types_xml(&[], &[("/customXml/X.xml", ct_custom_props)]));
    // 5,001 distinct declarations per twin: the two twins together exceed the default 10,000-note
    // cap (neither does alone), so archive-order iteration would change both the order and the
    // retained set of coverage notes.
    let upper = make_props("upper", 5_001);
    let lower = make_props("lower", 5_001);
    let reports = validate_cd_permutations(&base, &[("customXml/X.xml", upper), ("customXml/x.xml", lower)]);
    assert_all_permutations_invariant(&reports, "Astra delta-5 finding 2 customXml diagnostic entry order");
    assert!(
        reports[0].coverage_notes.iter().any(|n| n.contains("urn:upper:0")),
        "expected unattached custom XML schema note: {:?}",
        reports[0].coverage_notes.iter().take(5).collect::<Vec<_>>()
    );
}

/// Astra delta-5 finding 3:
/// (i) Unrelated discovery loss (an unreachable malformed `.rels`) must not block positively
/// established unanimous edges across complete colliding `.rels` twins.
/// (ii) Complete agreement across colliding `.rels` twins (e.g. both identically empty) is not
/// ownership loss and must not convert unowned parts (such as custom XML properties) to unknown.
#[test]
fn fix6_finding3_ownership_unanimity_ignores_unrelated_loss_and_complete_agreement() {
    // (i) Unanimous complete twins `h.xml.rels` / `H.xml.rels` -> `z.xml` (dangling endnote ref),
    // plus an unreachable malformed `unrelated/_rels/d.xml.rels`: `REF-NOTE` must survive.
    {
        let mut base = Doc::minimal();
        base.set(
            "[Content_Types].xml",
            content_types_xml(&[], &[("/word/endnotes.xml", CT_ENDNOTES), ("/word/h.xml", CT_HEADER), ("/word/z.xml", CT_HEADER)]),
        );
        base.set_doc_rels(&(rel("rEn", "endnotes", "endnotes.xml") + &rel("rH", "header", "h.xml")));
        base.set("word/endnotes.xml", format!(r#"<w:endnotes {NS}><w:endnote w:id="8"><w:p/></w:endnote></w:endnotes>"#));
        base.set("word/h.xml", format!(r#"<w:hdr {NS}><w:p/></w:hdr>"#));
        base.set("word/z.xml", format!(r#"<w:hdr {NS}><w:p><w:r><w:endnoteReference w:id="1"/></w:r></w:p></w:hdr>"#));
        base.set("unrelated/_rels/d.xml.rels", "<broken>");
        let z_rels = rels_xml(&rel("rZ", "header", "z.xml"));
        let reports = validate_cd_permutations(&base, &[("word/_rels/h.xml.rels", z_rels.clone()), ("word/_rels/H.xml.rels", z_rels)]);
        assert_all_permutations_invariant(&reports, "Astra delta-5 finding 3(i) unanimous edge + unrelated malformed rels");
        assert!(
            reports[0].findings.iter().any(|f| f.rule == "REF-NOTE" && f.part.as_deref() == Some("word/z.xml")),
            "unrelated malformed unreachable .rels must not suppress unanimous REF-NOTE: {:?}",
            reports[0].findings
        );
    }

    // (ii) Both reachable colliding `.rels` twins are identically empty (complete agreement):
    // must NOT mark unowned custom XML properties unknown and drop its schema diagnostic.
    {
        let ct_custom_props = "application/vnd.openxmlformats-officedocument.customXmlProperties+xml";
        let ns_ds = "http://schemas.openxmlformats.org/officeDocument/2006/customXml";
        let mut base = Doc::minimal();
        base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/h.xml", CT_HEADER), ("/customXml/itemProps1.xml", ct_custom_props)]));
        base.set_doc_rels(&rel("rH", "header", "h.xml"));
        base.set("word/h.xml", format!(r#"<w:hdr {NS}><w:p/></w:hdr>"#));
        base.set(
            "customXml/itemProps1.xml",
            format!(
                r#"<ds:datastoreItem xmlns:ds="{ns_ds}" ds:itemID="{{00000000-0000-0000-0000-000000000001}}"><ds:schemaRefs><ds:schemaRef ds:uri="urn:example:unattached"/></ds:schemaRefs></ds:datastoreItem>"#
            ),
        );
        let empty_rels = rels_xml("");
        let reports = validate_cd_permutations(&base, &[("word/_rels/h.xml.rels", empty_rels.clone()), ("word/_rels/H.xml.rels", empty_rels)]);
        assert_all_permutations_invariant(&reports, "Astra delta-5 finding 3(ii) identically empty colliding rels");
        assert!(
            reports[0].coverage_notes.iter().any(|n| n.contains("urn:example:unattached")),
            "identically empty agreeing colliding .rels twins must preserve unowned custom XML schema note: {:?}",
            reports[0].coverage_notes
        );
    }
}

/// Astra delta-5 finding 4:
/// (i) Collided-manifest shared declaration budget must charge every declaration consumed
/// (including repeated keys), so two manifests with 10,001 repeated declarations each exceed
/// the default 20,000 allowance and do not establish XML classification.
/// (ii) Unanimous Default + Override/Default blocking must preserve agreement for untouched parts
/// while blocking parts where any competing manifest overrides with a different type.
#[test]
fn fix6_finding4_collided_manifest_declaration_budget_and_default_blocking() {
    // (i) Two manifests with 10,001 repeated declarations each (20,002 > default 20,000 limit).
    {
        let mut s = String::from(r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#);
        for _ in 0..10_001 {
            s.push_str(r#"<Override PartName="/word/custom.dat" ContentType="application/xml"/>"#);
        }
        s.push_str("</Types>");
        let manifest = s.into_bytes();

        let mut base = Doc::minimal();
        base.remove("[Content_Types].xml");
        base.set("word/custom.dat", "<broken>");
        let reports = validate_cd_permutations(&base, &[("[Content_Types].xml", manifest.clone()), ("[content_types].xml", manifest)]);
        assert_all_permutations_invariant(&reports, "Astra delta-5 finding 4(i) repeated declarations budget");
        assert!(
            !reports[0].findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/custom.dat")),
            "20,002 repeated declarations across two collided manifests must exceed default 20,000 budget and withhold XML classification: {:?}",
            reports[0].findings
        );
    }

    // (ii) Unanimous Default(.dat -> application/xml) with one twin overriding `word/blocked.dat`
    // to `application/octet-stream`: `word/other.dat` retains unanimous XML classification while
    // `word/blocked.dat` is blocked from falling back to the unanimous Default.
    {
        let m1 = content_types_xml(&[("dat", "application/xml")], &[]);
        let m2 = content_types_xml(&[("dat", "application/xml")], &[("/word/blocked.dat", "application/octet-stream")]);
        let mut base = Doc::minimal();
        base.remove("[Content_Types].xml");
        base.set("word/other.dat", "<broken>");
        base.set("word/blocked.dat", "<broken>");
        let reports = validate_cd_permutations(&base, &[("[Content_Types].xml", m1), ("[content_types].xml", m2)]);
        assert_all_permutations_invariant(&reports, "Astra delta-5 finding 4(ii) unanimous default blocking");
        assert!(
            reports[0].findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/other.dat")),
            "unanimous Default must still classify word/other.dat as XML: {:?}",
            reports[0].findings
        );
        assert!(
            !reports[0].findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/blocked.dat")),
            "disagreeing Override must block unanimous Default fallback for word/blocked.dat: {:?}",
            reports[0].findings
        );
    }

    // (iii) Symmetric Override + Default agreement regardless of which twin holds the Override.
    {
        let m_def = content_types_xml(&[("dat", "application/xml")], &[]);
        let m_ovr = content_types_xml(&[], &[("/word/custom.dat", "application/xml")]);
        let mut base = Doc::minimal();
        base.remove("[Content_Types].xml");
        base.set("word/custom.dat", "<broken>");
        base.set("word/other.dat", "<broken>");
        let reports = validate_cd_permutations(&base, &[("[Content_Types].xml", m_def), ("[content_types].xml", m_ovr)]);
        assert_all_permutations_invariant(&reports, "Astra delta-5 finding 4(iii) Override+Default agreement");
        assert!(
            reports[0].findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/custom.dat")),
            "Override+Default agreement must classify word/custom.dat as XML: {:?}",
            reports[0].findings
        );
        assert!(
            !reports[0].findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/other.dat")),
            "one-sided Default must not classify word/other.dat as XML: {:?}",
            reports[0].findings
        );
    }
}

/// Astra delta-5 finding 5: caching per-folded-owner drawing reference sets across competing
/// `.rels` spellings must preserve consumed (`Error`) vs unconsumed (`Warning`) `MEDIA-MAGIC`
/// grading across all archive permutations without rebuilding the owner's reference set per twin.
#[test]
fn fix6_finding5_drawing_target_inventory_caches_owner_reference_set() {
    let a_ns = "http://schemas.openxmlformats.org/drawingml/2006/main";
    let mut base = Doc::minimal();
    base.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[]));
    base.set(
        "word/document.xml",
        format!(r#"<w:document {NS} xmlns:a="{a_ns}"><w:body><w:p><w:r><w:drawing><a:blip r:embed="rUsed"/></w:drawing></w:r></w:p></w:body></w:document>"#),
    );
    base.set("word/media/used.png", b"not a png".to_vec());
    base.set("word/media/unused.png", b"not a png".to_vec());
    base.remove("word/_rels/document.xml.rels");

    let r1 = rels_xml(&rel("rUsed", "image", "media/used.png"));
    let r2 = rels_xml(&rel("rUnused", "image", "media/unused.png"));
    let reports = validate_cd_permutations(&base, &[("word/_rels/document.xml.rels", r1), ("word/_rels/Document.xml.rels", r2)]);
    assert_all_permutations_invariant(&reports, "Astra delta-5 finding 5 cached drawing target reference set");
    assert!(
        reports[0]
            .findings
            .iter()
            .any(|f| f.rule == "MEDIA-MAGIC" && f.part.as_deref() == Some("word/media/used.png") && f.severity == Severity::Error),
        "consumed drawing target across colliding .rels must retain Error grade: {:?}",
        reports[0].findings
    );
    assert!(
        reports[0]
            .findings
            .iter()
            .any(|f| f.rule == "MEDIA-MAGIC" && f.part.as_deref() == Some("word/media/unused.png") && f.severity == Severity::Warning),
        "unconsumed drawing target declared only under unreferenced ID must keep Warning grade: {:?}",
        reports[0].findings
    );
}

/// Astra delta-6 finding 1: collided Strict profile unanimity must require directory completeness
/// (`!directory_truncated`). With 20,002 raw central-directory records collapsing to exactly 20,000
/// distinct reader keys (`entries_truncated == false`, `directory_truncated == true`), swapping
/// only records 20,001 and 20,002 (exact duplicates of `_rels/.rels`, Strict vs Transitional) must
/// not flip between the Strict gate and `XML-MALFORMED`; both orders must withhold Strict unanimity
/// and emit `XML-MALFORMED`.
#[test]
fn fix7_finding1_strict_profile_requires_directory_completeness() {
    let strict_type = "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument";
    let trans_type = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
    let strict_rels = rels_xml(&format!(r#"<Relationship Id="root" Type="{strict_type}" Target="word/document.xml"/>"#));
    let trans_rels = rels_xml(&format!(r#"<Relationship Id="root" Type="{trans_type}" Target="word/document.xml"/>"#));

    let mut records: Vec<Record> = Vec::with_capacity(20_002);
    records.push(Record::new("[Content_Types].xml", 0, content_types_xml(&[], &[])));
    records.push(Record::new("word/document.xml", 0, b"<oops>"));
    records.push(Record::new("_RELS/.rels", 0, &strict_rels));
    records.push(Record::new("_rels/.rels", 0, &trans_rels));
    for i in 0..19_996 {
        records.push(Record::new(format!("pad{i}/"), 0, b""));
    }
    // Records 20,001 and 20,002: exact duplicates of `_rels/.rels` beyond the 20,000 raw-directory cap.
    records.push(Record::new("_rels/.rels", 0, &trans_rels));
    records.push(Record::new("_rels/.rels", 0, &strict_rels));
    assert_eq!(records.len(), 20_002);

    let strict_last_order: Vec<usize> = (0..20_002).collect();
    let mut trans_last_order = strict_last_order.clone();
    trans_last_order.swap(20_000, 20_001);

    let strict_last = validate_bytes(&build_with_cd_order(&records, &strict_last_order));
    let trans_last = validate_bytes(&build_with_cd_order(&records, &trans_last_order));

    assert_reports_identical(&strict_last, &trans_last, "Astra delta-6 finding 1 truncated directory Strict vs Transitional last duplicate");
    assert!(
        !strict_last.coverage_notes.iter().any(|n| n.contains("Strict OOXML profile is unsupported")),
        "truncated central directory must not establish unanimous Strict profile: {:?}",
        strict_last.coverage_notes
    );
    assert!(
        strict_last.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/document.xml")),
        "must run independent XML check when central directory is truncated: {:?}",
        strict_last.findings
    );
}

/// Astra delta-6 finding 2: incomplete relationship twins (`rp.incomplete || !rp.inventory_complete`)
/// must not establish unanimous ownership in `PartGraph::with_budget`.
/// - Competing twin with a missing `Target` (resolved against source dir `word` -> `word`) and
///   either an unclosed container (`incomplete=true`) or closed container (`inventory_complete=false`)
///   must withhold ownership of `word` (no `REF-NOTE`).
/// - Empty competing twin control still withholds ownership; two complete agreeing twins still
///   establish ownership and emit `REF-NOTE`.
#[test]
fn fix7_finding2_incomplete_collided_rels_twins_do_not_establish_ownership() {
    let footer_ns = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer";
    let mut base = Doc::minimal();
    base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/h.xml", CT_FOOTER), ("/word", CT_FOOTER)]));
    base.set_doc_rels(&rel("rH", "footer", "h.xml"));
    base.set("word/h.xml", format!(r#"<w:ftr {NS}/>"#));
    base.set("word", format!(r#"<w:ftr {NS}><w:p><w:r><w:endnoteReference w:id="792"/></w:r></w:p></w:ftr>"#));

    let explicit_target = rels_xml(&format!(r#"<Relationship Type="{footer_ns}" Target="/word" Id="a"/>"#));
    let missing_target_closed = rels_xml(&format!(r#"<Relationship Type="{footer_ns}" Id="b"/>"#));
    let missing_target_unclosed =
        format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Type="{footer_ns}" Id="b"/>"#)
            .into_bytes();
    let empty_rels = rels_xml("");

    // (i) Unclosed competing twin with missing Target (Astra delta-6 construction).
    {
        let reports = validate_cd_permutations(
            &base,
            &[("word/_rels/h.xml.rels", explicit_target.clone()), ("word/_rels/H.xml.rels", missing_target_unclosed)],
        );
        assert_all_permutations_invariant(&reports, "Astra delta-6 finding 2(i) unclosed twin no Target");
        assert!(
            !reports[0].findings.iter().any(|f| f.rule == "REF-NOTE" && f.part.as_deref() == Some("word")),
            "incomplete unclosed twin without Target must not establish ownership of `word`: {:?}",
            reports[0].findings
        );
    }

    // (ii) Closed competing twin with missing Target (`inventory_complete == false`, `incomplete == false`).
    {
        let reports =
            validate_cd_permutations(&base, &[("word/_rels/h.xml.rels", explicit_target.clone()), ("word/_rels/H.xml.rels", missing_target_closed)]);
        assert_all_permutations_invariant(&reports, "Astra delta-6 finding 2(ii) closed twin no Target");
        assert!(
            !reports[0].findings.iter().any(|f| f.rule == "REF-NOTE" && f.part.as_deref() == Some("word")),
            "twin with missing Target (inventory_complete=false) must not establish ownership of `word`: {:?}",
            reports[0].findings
        );
    }

    // (iii) Empty competing twin control: withholds ownership.
    {
        let reports = validate_cd_permutations(&base, &[("word/_rels/h.xml.rels", explicit_target.clone()), ("word/_rels/H.xml.rels", empty_rels)]);
        assert_all_permutations_invariant(&reports, "Astra delta-6 finding 2(iii) empty twin control");
        assert!(
            !reports[0].findings.iter().any(|f| f.rule == "REF-NOTE" && f.part.as_deref() == Some("word")),
            "empty competing twin must withhold ownership of `word`: {:?}",
            reports[0].findings
        );
    }

    // (iv) Complete unanimous agreement control: establishes ownership and emits REF-NOTE.
    {
        let reports =
            validate_cd_permutations(&base, &[("word/_rels/h.xml.rels", explicit_target.clone()), ("word/_rels/H.xml.rels", explicit_target)]);
        assert_all_permutations_invariant(&reports, "Astra delta-6 finding 2(iv) complete agreement control");
        assert!(
            reports[0].findings.iter().any(|f| f.rule == "REF-NOTE" && f.part.as_deref() == Some("word")),
            "two complete agreeing twins must establish ownership and emit REF-NOTE on `word`: {:?}",
            reports[0].findings
        );
    }
}

/// Astra delta-6 finding 3: unanimous `Default` content types resolved against missing relationship
/// targets must keep emitting `CT-MISMATCH` findings while bounding rendered content-type values in
/// diagnostic messages so a single ~32 KiB `Default` across 800 relationships cannot amplify memory
/// or JSON output into tens of megabytes. Normal content types (<= 256 bytes) remain verbatim, and
/// multi-byte UTF-8 values truncate cleanly at a character boundary.
#[test]
fn fix7_finding3_bounded_content_type_diagnostic_rendering() {
    // (i) Astra's exact amplification construction: two agreeing colliding manifests with a ~32 KiB
    // Default for `.dat` and 800 `styles` relationships targeting missing `.dat` parts.
    {
        let huge_ct = format!("application/{}", "x".repeat(32_768));
        let manifest = content_types_xml(&[("dat", &huge_ct)], &[]);
        let mut rels_body = String::new();
        for i in 0..800 {
            use std::fmt::Write;
            let _ = write!(rels_body, "{}", rel(&format!("r{i}"), "styles", &format!("lost{i}.dat")));
        }
        let mut base = Doc::minimal();
        base.remove("[Content_Types].xml");
        base.set_doc_rels(&rels_body);

        let reports = validate_cd_permutations(&base, &[("[Content_Types].xml", manifest.clone()), ("[content_types].xml", manifest)]);
        assert_all_permutations_invariant(&reports, "Astra delta-6 finding 3(i) huge Default across 800 missing targets");
        let ct_findings: Vec<_> = reports[0].findings.iter().filter(|f| f.rule == "CT-MISMATCH").collect();
        assert_eq!(ct_findings.len(), 800, "all 800 CT-MISMATCH findings must still be emitted");
        let total_msg_bytes: usize = ct_findings.iter().map(|f| f.message.len()).sum();
        assert!(total_msg_bytes < 512_000, "total CT-MISMATCH message bytes must be bounded (got {total_msg_bytes} bytes; unbounded is ~26.4 MB)");
        assert!(
            ct_findings.iter().all(|f| f.message.contains('…') && f.message.len() < 640),
            "each huge content-type message must be truncated with an elision marker: {:?}",
            ct_findings.first()
        );
    }

    // (ii) Normal-length content type (<= 256 bytes) renders verbatim without elision, while
    // multi-byte UTF-8 over the cap truncates cleanly at a UTF-8 boundary.
    {
        let mut base = Doc::minimal();
        base.set("[Content_Types].xml", content_types_xml(&[("dat", "application/octet-stream")], &[]));
        base.set_doc_rels(&rel("r0", "styles", "lost0.dat"));
        let report = validate_bytes(&base.build());
        let finding = report.findings.iter().find(|f| f.rule == "CT-MISMATCH").expect("expected CT-MISMATCH");
        assert!(
            finding.message.contains("application/octet-stream") && !finding.message.contains('…'),
            "normal content type must render verbatim without elision: {}",
            finding.message
        );

        let utf8_ct = format!("application/{}", "é".repeat(200));
        let mut utf8_doc = Doc::minimal();
        utf8_doc.set("[Content_Types].xml", content_types_xml(&[("dat", &utf8_ct)], &[]));
        utf8_doc.set_doc_rels(&rel("r0", "styles", "lost0.dat"));
        let utf8_report = validate_bytes(&utf8_doc.build());
        let utf8_finding = utf8_report.findings.iter().find(|f| f.rule == "CT-MISMATCH").expect("expected CT-MISMATCH");
        assert!(
            utf8_finding.message.contains('…') && utf8_finding.message.len() < 640,
            "long multi-byte UTF-8 content type must truncate cleanly: {}",
            utf8_finding.message
        );
    }
}

/// Astra delta-7 finding (CR 4903320486 follow-through): the `REF-HEADER` site in
/// `check_header_footer_refs` must bound rendered content types exactly like the other six
/// diagnostic sites. Two agreeing colliding manifests with a ~32 KiB unanimous `Default` for
/// `.dat`, plus 800 header (resp. footer) relationships and 800 matching
/// `w:headerReference` (resp. `w:footerReference`) elements targeting missing `.dat` parts,
/// must still emit all 800 `REF-HEADER` findings without amplifying retained message bytes.
#[test]
fn fix8_ref_header_bounded_content_type_rendering() {
    for kind in ["header", "footer"] {
        let huge_ct = format!("application/{}", "x".repeat(32_768));
        let manifest = content_types_xml(&[("dat", &huge_ct)], &[]);
        let mut rels_body = String::new();
        let mut refs_body = String::new();
        for i in 0..800 {
            use std::fmt::Write;
            let _ = write!(rels_body, "{}", rel(&format!("r{i}"), kind, &format!("lost{i}.dat")));
            let _ = write!(refs_body, r#"<w:{kind}Reference w:type="default" r:id="r{i}"/>"#);
        }
        let mut base = Doc::minimal();
        base.remove("[Content_Types].xml");
        base.set_doc_rels(&rels_body);
        base.set_document(&format!("<w:p/><w:sectPr>{refs_body}</w:sectPr>"));
        let reports = validate_cd_permutations(&base, &[("[Content_Types].xml", manifest.clone()), ("[content_types].xml", manifest)]);
        assert_all_permutations_invariant(&reports, "fix8 REF-HEADER bounded rendering");
        let findings: Vec<_> = reports[0].findings.iter().filter(|f| f.rule == "REF-HEADER").collect();
        assert_eq!(
            findings.len(),
            800,
            "{kind}: all 800 REF-HEADER findings must still be emitted: {:?}",
            reports[0].findings.iter().filter(|f| f.rule == "REF-HEADER").count()
        );
        let total_msg_bytes: usize = findings.iter().map(|f| f.message.len()).sum();
        assert!(
            total_msg_bytes <= 320_000,
            "{kind}: total REF-HEADER message bytes must be bounded (got {total_msg_bytes} bytes; unbounded is ~26 MB)"
        );
        assert!(
            findings.iter().all(|f| f.message.contains('…') && f.message.len() < 640),
            "{kind}: each huge content-type message must be truncated with an elision marker: {:?}",
            findings.first()
        );
    }
}

/// Validate `twins` after `base` in both archive orders and require one report.
fn twin_report(base: &Doc, twins: [(&str, Vec<u8>); 2], label: &str) -> Report {
    let [first, second] = twins;
    let forward = validate_bytes(&build_with_pair(base, first.clone(), second.clone(), false));
    let reverse = validate_bytes(&build_with_pair(base, first, second, true));
    assert_order_invariant(&forward, &reverse, label);
    forward
}

fn found(report: &Report, rule: &str) -> bool {
    report.findings.iter().any(|f| f.rule == rule)
}

/// What one body of a colliding main part proves on its own is reported even when the other,
/// empty body is the selected one (`word/Document.xml` sorts first).
#[test]
fn non_selected_twin_keeps_its_own_positive_evidence() {
    let r = r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
    let drawing = r#"<w:r><w:drawing><wp:inline xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"><wp:docPr id="1" name="x"/></wp:inline></w:drawing></w:r>"#;
    let blip = format!(
        r#"<w:p><w:r><w:drawing><a:blip xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" {r} r:embed="rH"/></w:drawing></w:r></w:p>"#
    );
    let cases = [
        ("ID-DOCPR-DUP", format!("<w:p>{drawing}{drawing}</w:p>")),
        (
            "ID-BOOKMARK-DUP",
            r#"<w:p><w:bookmarkStart w:id="5" w:name="a"/><w:bookmarkEnd w:id="5"/><w:bookmarkStart w:id="5" w:name="b"/><w:bookmarkEnd w:id="5"/></w:p>"#
                .to_string(),
        ),
        (
            "ID-REVISION-DUP",
            r#"<w:p><w:ins w:id="7" w:author="a"><w:r><w:t>x</w:t></w:r></w:ins><w:ins w:id="7" w:author="a"><w:r><w:t>y</w:t></w:r></w:ins></w:p>"#
                .to_string(),
        ),
        ("REL-TYPED", blip),
        ("CONTENTPART-TYPE", format!(r#"<w:p><w:r><w:contentPart {r} r:id="rC"/></w:r></w:p>"#)),
        ("REF-HEADER", format!(r#"<w:sectPr><w:headerReference {r} w:type="default" r:id="rC"/></w:sectPr>"#)),
    ];
    let mut base = Doc::minimal();
    base.set("word/data.xml", b"<a/>".to_vec());
    base.set_doc_rels(
        &(rel("rC", "customXml", "data.xml")
            + r#"<Relationship Id="rH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="http://example.com/" TargetMode="External"/>"#),
    );
    for (rule, body) in cases {
        let report = twin_report(&base, [("word/document.xml", document_xml(&body)), ("word/Document.xml", document_xml("<w:p/>"))], rule);
        assert!(found(&report, rule), "{rule} proven by the non-selected body must be reported: {report:?}");
    }
}

/// Colliding package relationships leave the document roots unproven, but a duplicate id inside
/// one notes part needs no root.
#[test]
fn colliding_package_relationships_keep_within_part_duplicates() {
    let mut base = Doc::minimal();
    base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES)]));
    base.set_doc_rels(&rel("rFn", "footnotes", "footnotes.xml"));
    let notes = r#"<w:footnote w:id="1"><w:p/></w:footnote>"#.repeat(2);
    base.set("word/footnotes.xml", format!("<w:footnotes {NS}>{notes}</w:footnotes>"));
    let root = rels_xml(&rel("rDoc", "officeDocument", "word/document.xml"));

    let report = twin_report(&base, [("_rels/.rels", root.clone()), ("_rels/.Rels", root)], "root twins");

    assert!(found(&report, "NOTE-DUP") && report.checks_run.contains(&"NOTE-DUP"), "{report:?}");
    assert!(!report.checks_run.contains(&"REF-NOTE"), "owner joins stay skipped: {report:?}");
}

/// The main document is scanned for its own duplicate ids even though colliding package
/// relationships select no main: the part every twin declares, and the part only one twin does.
#[test]
fn colliding_package_relationships_keep_main_document_duplicates() {
    let wp = r#"xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing""#;
    let docpr = format!(r#"<w:r><w:drawing><wp:inline {wp}><wp:docPr id="1" name="x"/></wp:inline></w:drawing></w:r>"#).repeat(2);
    let bookmarks =
        r#"<w:bookmarkStart w:id="4" w:name="a"/><w:bookmarkEnd w:id="4"/><w:bookmarkStart w:id="4" w:name="b"/><w:bookmarkEnd w:id="4"/>"#;
    let revisions = r#"<w:ins w:id="7" w:author="a"><w:r><w:t>x</w:t></w:r></w:ins><w:ins w:id="7" w:author="a"><w:r><w:t>y</w:t></w:r></w:ins>"#;
    let mut base = Doc::minimal();
    base.set_document(&format!("<w:p>{docpr}{bookmarks}{revisions}</w:p>"));
    let declared = rels_xml(&rel("rDoc", "officeDocument", "word/document.xml"));
    let rules = ["ID-DOCPR-DUP", "ID-BOOKMARK-DUP", "ID-REVISION-DUP"];

    let identical = twin_report(&base, [("_rels/.rels", declared.clone()), ("_rels/.Rels", declared.clone())], "identical root twins");
    let one_sided = twin_report(&base, [("_rels/.rels", declared), ("_rels/.Rels", rels_xml(""))], "one-sided root twins");

    for rule in rules {
        for report in [&identical, &one_sided] {
            assert!(found(report, rule) && report.checks_run.contains(&rule), "{rule}: {report:?}");
        }
    }
    assert!(!identical.checks_run.contains(&"REF-NOTE"), "owner joins stay skipped: {identical:?}");
}

/// Checks confined to the part that both `.rels` twins name still run; twins that disagree select
/// nothing.
#[test]
fn agreeing_relationship_twins_keep_checks_confined_to_the_named_part() {
    let mut base = Doc::minimal();
    base.set(
        "[Content_Types].xml",
        content_types_xml(
            &[],
            &[
                ("/word/styles.xml", CT_STYLES),
                ("/word/fontTable.xml", CT_FONT_TABLE),
                ("/word/numbering.xml", CT_NUMBERING),
                ("/word/commentsExtended.xml", CT_COMMENTS_EXT),
            ],
        ),
    );
    base.set("word/styles.xml", format!(r#"<w:styles {NS}><w:style w:styleId="a"/><w:style w:styleId="a"/></w:styles>"#));
    base.set("word/fontTable.xml", format!(r#"<w:fonts {NS}><w:font w:name="F"/><w:font w:name="F"/></w:fonts>"#));
    base.set("word/numbering.xml", format!(r#"<w:numbering {NS}><w:num w:numId="1"><w:abstractNumId w:val="9"/></w:num></w:numbering>"#));
    base.set(
        "word/commentsExtended.xml",
        r#"<w15:commentsEx xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml"><w15:commentEx w15:paraId="00000001" w15:paraIdParent="00000002"/></w15:commentsEx>"#,
    );
    let all = rels_xml(
        &(rel("rS", "styles", "styles.xml")
            + &rel("rF", "fontTable", "fontTable.xml")
            + &rel("rN", "numbering", "numbering.xml")
            + &rel("rX", "commentsExtended", "commentsExtended.xml")),
    );
    let rules = ["STYLE-DUP-ID", "FONT-DUP-NAME", "NUM-DANGLING", "COMMENTEX-LINK"];
    let names = ["word/_rels/document.xml.rels", "word/_rels/Document.xml.rels"];

    let agreeing = twin_report(&base, [(names[0], all.clone()), (names[1], all.clone())], "agreeing twins");
    let disagreeing = twin_report(&base, [(names[0], all), (names[1], rels_xml(""))], "disagreeing twins");

    for rule in rules {
        assert!(found(&agreeing, rule), "{rule}: {agreeing:?}");
        assert!(!found(&disagreeing, rule), "{rule}: {disagreeing:?}");
    }
}

/// An edge only one `.rels` twin declares leaves the footer's owner unknown, so its note
/// references were never joined. With no such edge the empty scope is established.
#[test]
fn references_behind_a_one_sided_edge_withhold_the_note_join_credit() {
    let mut base = Doc::minimal();
    base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER), ("/word/footer1.xml", CT_FOOTER)]));
    base.set_doc_rels(&rel("rH", "header", "header1.xml"));
    base.set("word/header1.xml", format!(r#"<w:hdr {NS}><w:p/></w:hdr>"#));
    base.set("word/footer1.xml", format!(r#"<w:ftr {NS}><w:p><w:r><w:endnoteReference w:id="3"/></w:r></w:p></w:ftr>"#));
    let names = ["word/_rels/header1.xml.rels", "word/_rels/Header1.xml.rels"];
    let linked = rels_xml(&rel("rF", "footer", "footer1.xml"));

    let one_sided = twin_report(&base, [(names[0], linked), (names[1], rels_xml(""))], "one-sided edge");
    let unlinked = twin_report(&base, [(names[0], rels_xml("")), (names[1], rels_xml(""))], "no edge");

    assert!(!one_sided.checks_run.contains(&"REF-NOTE"), "{one_sided:?}");
    assert!(unlinked.checks_run.contains(&"REF-NOTE"), "{unlinked:?}");
}

/// Competing manifests that give a part the same type still establish it. Where they disagree the
/// type is unknown, and a rule that could make no comparison is not credited.
#[test]
fn competing_manifests_type_only_what_they_agree_on() {
    let r = r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
    let mut base = Doc::minimal();
    base.set_doc_rels(&(rel("rI", "image", "media/a.png") + &rel("rC", "customXml", "data.dat")));
    base.set("word/media/a.png", b"\x89PNG\r\n\x1a\n".to_vec());
    base.set("word/data.dat", b"<a/>".to_vec());
    base.set_document(&format!(
        r#"<w:p><w:r><w:drawing><a:blip xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" {r} r:embed="rI"/></w:drawing><w:contentPart {r} r:id="rC"/></w:r></w:p>"#
    ));
    let manifest = |main: &str, png: &str, dat: &str| {
        String::from_utf8(content_types_xml(&[("png", png), ("dat", dat)], &[])).unwrap().replace(CT_MAIN, main).into_bytes()
    };
    let names = ["[Content_Types].xml", "[content_types].xml"];
    let wrong = manifest("application/xml", "application/xml", "application/xml");
    let right = manifest(CT_MAIN, "image/png", "text/xml");

    let agreeing = twin_report(&base, [(names[0], wrong.clone()), (names[1], wrong.clone())], "agreeing manifests");
    let disagreeing = twin_report(&base, [(names[0], right), (names[1], wrong)], "disagreeing manifests");

    for rule in ["CT-MAIN-TYPE", "REL-TYPED", "CONTENTPART-TYPE"] {
        assert!(found(&agreeing, rule) && agreeing.checks_run.contains(&rule), "{rule}: {agreeing:?}");
        assert!(!found(&disagreeing, rule) && !disagreeing.checks_run.contains(&rule), "{rule}: {disagreeing:?}");
    }
    assert!(!agreeing.checks_run.contains(&"CT-UNDECLARED"), "absence checks stay withheld: {agreeing:?}");
}

/// A manifest twin with a second `Types` root has no certified inventory, so it proves no
/// duplicate declaration.
#[test]
fn competing_manifest_with_a_second_root_supplies_no_duplicate_evidence() {
    let dup = r#"<Default Extension="dat" ContentType="a/b"/>"#.repeat(2);
    let one_root = String::from_utf8(content_types_xml(&[], &[])).unwrap().replace("</Types>", &format!("{dup}</Types>"));
    let two_roots = format!("{one_root}<Types/>");
    let base = Doc::minimal();
    let names = ["[Content_Types].xml", "[content_types].xml"];
    let clean = content_types_xml(&[], &[]);

    let certified = twin_report(&base, [(names[0], clean.clone()), (names[1], one_root.into_bytes())], "one root");
    let uncertified = twin_report(&base, [(names[0], clean), (names[1], two_roots.into_bytes())], "two roots");

    assert!(found(&certified, "CT-DUP-DEFAULT"), "{certified:?}");
    assert!(!found(&uncertified, "CT-DUP-DEFAULT") && !uncertified.checks_run.contains(&"CT-DUP-DEFAULT"), "{uncertified:?}");
}
