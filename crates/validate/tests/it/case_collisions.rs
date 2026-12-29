//! Case-colliding ZIP entries must yield deterministic, entry-order-independent reports for
//! permutations that preserve ZIP central-directory selection and dispute status
//! (`reader_checked_directory`).
//!
//! Slice S1 tests cover sorted-read determinism, first-wins target alignment for `%20`/literal
//! space twins, exact-duplicate blanking inside a case group, slash-alias preservation outside a
//! case group, index-free unreadable-entry notes in colliding archives, and explicit pins for the
//! restored base behaviour and named ZIP-footer exclusions (PR #8128's final-entry stored-nested-
//! ZIP clearance rule, the 64 KiB EOCD search window, and moving central-directory file-comment
//! EOCD candidates; alongside slash-alias order, exact duplicates outside a case group, and the
//! first-20,000-records limit).

use crate::common::*;
use wordcraft_validate::{Evidence, Report, Severity, Verdict, validate_bytes};

struct Record {
    name: Vec<u8>,
    flags: u16,
    extra: Vec<u8>,
    comment: Vec<u8>,
    body: Vec<u8>,
}

impl Record {
    fn new(name: impl AsRef<[u8]>, flags: u16, body: impl AsRef<[u8]>) -> Self {
        Self { name: name.as_ref().to_vec(), flags, extra: Vec::new(), comment: Vec::new(), body: body.as_ref().to_vec() }
    }

    fn with_comment(name: impl AsRef<[u8]>, flags: u16, comment: impl AsRef<[u8]>, body: impl AsRef<[u8]>) -> Self {
        Self { name: name.as_ref().to_vec(), flags, extra: Vec::new(), comment: comment.as_ref().to_vec(), body: body.as_ref().to_vec() }
    }
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 0 { crc >> 1 } else { (crc >> 1) ^ 0xedb8_8320 };
        }
    }
    !crc
}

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
    assert_eq!(&*a.findings, &*b.findings, "{label}: findings depend on ZIP entry order\n  a: {:#?}\n  b: {:#?}", a.findings, b.findings);
    assert_eq!(a.checks_run, b.checks_run, "{label}: checks_run depends on ZIP entry order");
    assert_eq!(a.coverage_notes, b.coverage_notes, "{label}: coverage notes depend on ZIP entry order");
}

fn assert_order_invariant(forward: &Report, reverse: &Report, label: &str) {
    assert_eq!(forward.verdict, Verdict::Fail, "{label}: expected Fail: {forward:?}");
    assert_reports_identical(forward, reverse, label);
    assert!(
        forward.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION" && f.severity == Severity::Error),
        "{label}: missing PKG-CASE-COLLISION: {forward:?}"
    );
}

fn assert_all_permutations_invariant(reports: &[Report], label: &str) {
    assert!(reports.len() >= 2, "{label}: need at least 2 permutations");
    for (idx, other) in reports.iter().enumerate().skip(1) {
        assert_order_invariant(&reports[0], other, &format!("{label} (perm 0 vs {idx})"));
    }
}

/// Build a stored ZIP keeping local headers, offsets, and payloads fixed in `records` order while
/// emitting central-directory headers in `cd_order`.
fn build_with_cd_order(records: &[Record], cd_order: &[usize]) -> Vec<u8> {
    assert_eq!(records.len(), cd_order.len());
    let mut out = Vec::new();
    let mut locals: Vec<(u32, u32, u32)> = Vec::with_capacity(records.len());
    for r in records {
        let offset = u32::try_from(out.len()).unwrap();
        let size = u32::try_from(r.body.len()).unwrap();
        let crc = crc32(&r.body);
        let n = u16::try_from(r.name.len()).unwrap();
        let e = u16::try_from(r.extra.len()).unwrap();
        out.extend(0x0403_4b50u32.to_le_bytes());
        for value in [20u16, r.flags, 0, 0, 0] {
            out.extend(value.to_le_bytes());
        }
        for value in [crc, size, size] {
            out.extend(value.to_le_bytes());
        }
        for value in [n, e] {
            out.extend(value.to_le_bytes());
        }
        out.extend(&r.name);
        out.extend(&r.extra);
        out.extend(&r.body);
        locals.push((offset, size, crc));
    }
    let cd_offset = u32::try_from(out.len()).unwrap();
    let mut central = Vec::new();
    for &idx in cd_order {
        let r = &records[idx];
        let (offset, size, crc) = locals[idx];
        let n = u16::try_from(r.name.len()).unwrap();
        let e = u16::try_from(r.extra.len()).unwrap();
        let c = u16::try_from(r.comment.len()).unwrap();
        central.extend(0x0201_4b50u32.to_le_bytes());
        for value in [20u16, 20, r.flags, 0, 0, 0] {
            central.extend(value.to_le_bytes());
        }
        for value in [crc, size, size] {
            central.extend(value.to_le_bytes());
        }
        for value in [n, e, c, 0, 0] {
            central.extend(value.to_le_bytes());
        }
        central.extend(0u32.to_le_bytes());
        central.extend(offset.to_le_bytes());
        central.extend(&r.name);
        central.extend(&r.extra);
        central.extend(&r.comment);
    }
    let cd_size = u32::try_from(central.len()).unwrap();
    out.extend(central);
    out.extend(0x0605_4b50u32.to_le_bytes());
    let count = u16::try_from(records.len()).unwrap();
    for value in [0u16, 0, count, count] {
        out.extend(value.to_le_bytes());
    }
    for value in [cd_size, cd_offset] {
        out.extend(value.to_le_bytes());
    }
    out.extend(0u16.to_le_bytes());
    out
}

/// Build a ZIP with per-record compression methods (stored local/CD bodies), emitting central
/// directory headers in `cd_order` while keeping local headers, offsets, and payloads fixed.
fn build_with_cd_order_and_methods(records: &[(&str, u16, &[u8])], cd_order: &[usize]) -> Vec<u8> {
    assert_eq!(records.len(), cd_order.len());
    let mut out = Vec::new();
    let mut locals: Vec<(u32, u32, u32)> = Vec::with_capacity(records.len());
    for &(name, method, body) in records {
        let offset = u32::try_from(out.len()).unwrap();
        let size = u32::try_from(body.len()).unwrap();
        let crc = crc32(body);
        let n = u16::try_from(name.len()).unwrap();
        out.extend(0x0403_4b50u32.to_le_bytes());
        for value in [20u16, 0, method, 0, 0] {
            out.extend(value.to_le_bytes());
        }
        for value in [crc, size, size] {
            out.extend(value.to_le_bytes());
        }
        for value in [n, 0u16] {
            out.extend(value.to_le_bytes());
        }
        out.extend(name.as_bytes());
        out.extend(body);
        locals.push((offset, size, crc));
    }
    let cd_offset = u32::try_from(out.len()).unwrap();
    let mut central = Vec::new();
    for &idx in cd_order {
        let (name, method, _) = records[idx];
        let (offset, size, crc) = locals[idx];
        let n = u16::try_from(name.len()).unwrap();
        central.extend(0x0201_4b50u32.to_le_bytes());
        for value in [20u16, 20, 0, method, 0, 0] {
            central.extend(value.to_le_bytes());
        }
        for value in [crc, size, size] {
            central.extend(value.to_le_bytes());
        }
        for value in [n, 0u16, 0, 0, 0] {
            central.extend(value.to_le_bytes());
        }
        central.extend(0u32.to_le_bytes());
        central.extend(offset.to_le_bytes());
        central.extend(name.as_bytes());
    }
    let cd_size = u32::try_from(central.len()).unwrap();
    out.extend(central);
    out.extend(0x0605_4b50u32.to_le_bytes());
    let count = u16::try_from(records.len()).unwrap();
    for value in [0u16, 0, count, count] {
        out.extend(value.to_le_bytes());
    }
    for value in [cd_size, cd_offset] {
        out.extend(value.to_le_bytes());
    }
    out.extend(0u16.to_le_bytes());
    out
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

/// S1: percent-encoded `%20` and literal-space case twins produce one report per case across both
/// archive orders under first-wins `align_targets_with_entries`.
#[test]
fn encoded_space_target_alignment_is_entry_order_independent() {
    let styles = |ids: &[&str]| -> Vec<u8> {
        let items: String =
            ids.iter().map(|id| format!(r#"<w:style w:type="paragraph" w:styleId="{id}"><w:name w:val="{id}"/></w:style>"#)).collect();
        format!(r#"<w:styles {NS}>{items}</w:styles>"#).into_bytes()
    };
    for target in ["s%20x.xml", "s x.xml"] {
        for stored in [("word/s%20x.xml", "word/S%20x.xml"), ("word/s x.xml", "word/S x.xml")] {
            let mut base = Doc::minimal();
            base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/s%20x.xml", CT_STYLES)]));
            base.set_document(r#"<w:p><w:pPr><w:pStyle w:val="A"/></w:pPr></w:p><w:p><w:pPr><w:pStyle w:val="Z"/></w:pPr></w:p>"#);
            base.set_doc_rels(&rel("rSty", "styles", target));

            let reports = validate_cd_permutations(&base, &[(stored.0, styles(&["A"])), (stored.1, styles(&["A", "B"]))]);
            assert_all_permutations_invariant(&reports, &format!("encoded alignment target={target} stored={stored:?}"));
        }
    }

    // Directly pin first-wins target alignment (L1): an uppercase encoded target `S%20x.xml` must
    // align to the first-wins sorted spelling `word/s%20x.xml`, not overwrite to `word/S%20x.xml`.
    let mut base = Doc::minimal();
    base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/s%20x.xml", "application/xml")]));
    base.set_doc_rels(&rel("rHdr", "header", "S%20x.xml"));
    let hdr = format!(r#"<w:hdr {NS}/>"#).into_bytes();
    let reports = validate_cd_permutations(&base, &[("word/s%20x.xml", hdr.clone()), ("word/S%20x.xml", hdr)]);
    assert_all_permutations_invariant(&reports, "encoded alignment first-wins spelling");
    assert!(
        reports[0].findings.iter().any(|f| f.rule == "REL-TYPED" && f.message.contains("word/s%20x.xml")),
        "expected REL-TYPED target aligned to first-wins spelling word/s%20x.xml: {:?}",
        reports[0].findings
    );
    assert!(
        !reports[0].findings.iter().any(|f| f.rule == "REL-TYPED" && f.message.contains("word/S%20x.xml")),
        "encoded target must not align last-wins to word/S%20x.xml: {:?}",
        reports[0].findings
    );
}

fn assert_blanked_all_note(report: &Report, name: &str, label: &str) {
    let expected = format!(
        "duplicate records for {name}: no copy was examined because it is duplicated in a case-colliding group; dependent absence checks were skipped"
    );
    assert!(
        report.coverage_notes.iter().any(|n| n == &expected),
        "{label}: expected blanked-duplicate note {expected:?}, got: {:?}",
        report.coverage_notes
    );
    assert!(
        !report.coverage_notes.iter().any(|n| n.contains(&format!("duplicate records for {name}:")) && n.contains("the other record")),
        "{label}: blanked name must not emit generic other-record note: {:?}",
        report.coverage_notes
    );
}

/// S1: exact duplicates inside a case-colliding group are treated as unavailable so the ZIP
/// reader's last-copy survivor cannot leak order-dependent `NOTE-DUP` or `XML-MALFORMED` findings
/// across any of the 6 central-directory permutations, and report that no copy was examined.
#[test]
fn exact_duplicates_inside_case_group_all_six_permutations() {
    let fn_xml = |ids: &[u32]| -> Vec<u8> {
        let items: String = ids.iter().map(|id| format!(r#"<w:footnote w:id="{id}"><w:p/></w:footnote>"#)).collect();
        format!(r#"<w:footnotes {NS}>{items}</w:footnotes>"#).into_bytes()
    };

    // 1. Retained-facts duplicate (`NOTE-DUP`) in one of two exact uppercase copies.
    {
        let mut base = Doc::minimal();
        base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES)]));
        base.set_doc_rels(&rel("rFn", "footnotes", "footnotes.xml"));
        let reports = validate_cd_permutations(
            &base,
            &[("word/footnotes.xml", fn_xml(&[2])), ("word/Footnotes.xml", fn_xml(&[1, 1])), ("word/Footnotes.xml", fn_xml(&[3]))],
        );
        assert_eq!(reports.len(), 6);
        assert_all_permutations_invariant(&reports, "exact dup inside case group (NOTE-DUP)");
        assert!(reports[0].findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"), "{:?}", reports[0]);
        assert!(!reports[0].findings.iter().any(|f| f.rule == "NOTE-DUP"), "arbitrary survivor NOTE-DUP must not leak: {:?}", reports[0]);
        assert_blanked_all_note(&reports[0], "word/Footnotes.xml", "exact dup inside case group (NOTE-DUP)");
    }

    // 2. Streaming check (`XML-MALFORMED`) in one of two exact uppercase copies.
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
        assert_all_permutations_invariant(&reports, "exact dup inside case group (XML-MALFORMED)");
        assert!(!reports[0].findings.iter().any(|f| f.rule == "XML-MALFORMED"), "arbitrary survivor XML-MALFORMED must not leak: {:?}", reports[0]);
        assert_blanked_all_note(&reports[0], "word/Footnotes.xml", "exact dup inside case group (XML-MALFORMED)");
    }

    // 3. One method-12 exact uppercase copy alongside a readable copy: no survivor open-failure note.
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
        assert_all_permutations_invariant(&reports, "exact dup inside case group (method 12)");
        assert!(
            !reports[0].coverage_notes.iter().any(|n| n.contains("word/Footnotes.xml") && n.contains("could not be read")),
            "blanked exact-duplicate survivor must not emit open-failure note: {:?}",
            reports[0].coverage_notes
        );
        assert_blanked_all_note(&reports[0], "word/Footnotes.xml", "exact dup inside case group (method 12)");
    }
}

/// S1: slash aliases inside a case group keep a deterministic sorted order across all 6
/// permutations and preserve independent malformed-XML checks on distinct reader keys.
#[test]
fn slash_alias_inside_case_group_is_order_independent() {
    let fn_xml = |ids: &[u32]| -> Vec<u8> {
        let items: String = ids.iter().map(|id| format!(r#"<w:footnote w:id="{id}"><w:p/></w:footnote>"#)).collect();
        format!(r#"<w:footnotes {NS}>{items}</w:footnotes>"#).into_bytes()
    };

    let mut base = Doc::minimal();
    base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES)]));
    base.set_doc_rels(&rel("rFn", "footnotes", "footnotes.xml"));
    let reports = validate_cd_permutations(
        &base,
        &[("word/footnotes.xml", fn_xml(&[2])), ("word/Footnotes.xml", b"<broken>".to_vec()), ("/word/Footnotes.xml", fn_xml(&[3]))],
    );
    assert_eq!(reports.len(), 6);
    assert_all_permutations_invariant(&reports, "slash alias inside case group");
    assert!(
        reports[0]
            .findings
            .iter()
            .any(|f| f.rule == "XML-MALFORMED" && f.severity == Severity::Error && f.part.as_deref() == Some("word/Footnotes.xml")),
        "expected XML-MALFORMED Error on word/Footnotes.xml: {:?}",
        reports[0]
    );
    assert!(reports[0].findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"));
    assert!(
        reports[0].coverage_notes.iter().any(|n| {
            n == "duplicate records for word/Footnotes.xml: the other record's content was not examined; dependent absence checks were skipped"
        }),
        "non-blanked pure slash alias must keep generic duplicate note: {:?}",
        reports[0].coverage_notes
    );
}

/// S1: unrelated case collision (`A.dat`/`a.dat`) preserves archive-order lookup semantics for
/// non-colliding slash aliases (`cr5_4903320484`), and non-colliding slash-alias packages stay
/// byte-identical to main (`major4`, `round3_major_a`).
#[test]
fn non_colliding_and_unrelated_slash_aliases_keep_archive_order() {
    // 1. Unrelated case collision preserves archive-order slash-alias reachability.
    {
        let mut base = Doc::minimal();
        base.remove("word/_rels/document.xml.rels");
        base.set("word/bad.xml", "<broken>");
        base.entries.push(("/word/_rels/document.xml.rels".to_string(), rels_xml("")));
        base.entries.push(("word/_rels/document.xml.rels".to_string(), rels_xml(&rel("rBad", "header", "bad.xml"))));

        let control = validate_bytes(&base.build());
        assert!(
            control.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/bad.xml") && f.severity == Severity::Error),
            "control must grade reachable word/bad.xml as Error: {:?}",
            control.findings
        );

        let reports = validate_cd_permutations(&base, &[("A.dat", b"x".to_vec()), ("a.dat", b"y".to_vec())]);
        assert_all_permutations_invariant(&reports, "unrelated collision preserves slash-alias rels order");
        assert!(
            reports[0]
                .findings
                .iter()
                .any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/bad.xml") && f.severity == Severity::Error),
            "unrelated A.dat/a.dat collision must keep word/bad.xml reachable (Error): {:?}",
            reports[0].findings
        );
    }

    // 2. Non-colliding slash aliases keep base last-wins behavior.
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
        assert_eq!(mal_a.severity, Severity::Warning);

        let mut order_b_first: Vec<usize> = (0..records.len() - 2).collect();
        order_b_first.push(records.len() - 1);
        order_b_first.push(records.len() - 2);
        let report_b_first = validate_bytes(&build_with_cd_order(&records, &order_b_first));
        let mal_a2 = report_b_first
            .findings
            .iter()
            .find(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/a.xml"))
            .expect("expected XML-MALFORMED on word/a.xml");
        assert_eq!(mal_a2.severity, Severity::Error);
    }

    // 3. Non-colliding `_rels/.rels` + `/_rels/.rels` keeps reachability of both roots.
    {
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
        for cd_order in [[0, 1, 2, 3, 4], [0, 1, 2, 4, 3]] {
            let report = validate_bytes(&build_with_cd_order(&records, &cd_order));
            assert!(!report.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION"));
            let mal = report
                .findings
                .iter()
                .find(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/a.xml"))
                .expect("expected XML-MALFORMED on word/a.xml");
            assert_eq!((mal.severity, mal.evidence), (Severity::Error, Evidence::Inferred));
        }
    }
}

/// S1: unreadable entries in a colliding archive omit the archive index from their coverage note,
/// while non-colliding archives preserve the indexed `entry N (name)` wording and note order.
#[test]
fn unreadable_entry_notes_omit_archive_index_only_when_collided() {
    // 1. Unreadable collided entry omits archive index.
    {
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
        assert_order_invariant(&f, &r, "unreadable collided entry note");
        assert!(
            f.coverage_notes.iter().any(|n| n == "entry (word/Footnotes.xml) could not be read from the archive and was not checked"),
            "expected index-free note: {:?}",
            f.coverage_notes
        );
        assert!(
            !f.coverage_notes.iter().any(|n| n.starts_with("entry ") && !n.starts_with("entry (")),
            "collided note must not embed archive index: {:?}",
            f.coverage_notes
        );
    }

    // 2. Unrelated unreadable entry in a colliding archive also omits archive index; non-colliding keeps index.
    {
        let base = Doc::minimal();
        let mut records: Vec<Record> = base.entries.iter().map(|(name, body)| Record::new(name.as_str(), 0, body)).collect();
        let prefix_len = records.len();
        records.push(Record::new("A.dat", 0, b"a"));
        records.push(Record::new("a.dat", 0, b"b"));
        records.push(Record::new("word/u.xml", 0, b"<u/>"));
        let extra: Vec<usize> = (prefix_len..records.len()).collect();
        let reports: Vec<Report> = permutations(&extra)
            .into_iter()
            .map(|perm| {
                let mut order: Vec<usize> = (0..prefix_len).collect();
                order.extend(perm);
                validate_bytes(&claim_entry_method(&build_with_cd_order(&records, &order), "word/u.xml", 12))
            })
            .collect();
        assert_all_permutations_invariant(&reports, "unrelated unreadable entry in colliding archive");
        assert!(
            reports[0].coverage_notes.iter().any(|n| n == "entry (word/u.xml) could not be read from the archive and was not checked"),
            "expected index-free note for word/u.xml: {:?}",
            reports[0].coverage_notes
        );

        let mut non_colliding = Doc::minimal();
        non_colliding.set("word/u.xml", "<u/>");
        let control = validate_bytes(&claim_entry_method(&non_colliding.build(), "word/u.xml", 12));
        assert!(
            control.coverage_notes.iter().any(|n| n.starts_with("entry ") && n.contains(" (word/u.xml)")),
            "non-colliding archive must keep indexed note format: {:?}",
            control.coverage_notes
        );
    }

    // 3. Non-colliding archive keeps read-loop unreadable note before duplicate/directory notes.
    {
        let base = Doc::minimal();
        let mut recs: Vec<(&str, u16, &[u8])> = base.entries.iter().map(|(n, b)| (n.as_str(), 0u16, b.as_slice())).collect();
        recs.push(("err.xml", 12, b"<ok/>"));
        recs.push(("val.xml", 0, b"<ok/>"));
        recs.push(("val.xml", 0, b"<ok/>"));
        let order: Vec<usize> = (0..recs.len()).collect();
        let report = validate_bytes(&build_with_cd_order_and_methods(&recs, &order));
        assert!(!report.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION"));
        let err_pos = report.coverage_notes.iter().position(|n| n.contains("err.xml") && n.contains("could not be read")).unwrap();
        let dup_pos = report.coverage_notes.iter().position(|n| n.contains("duplicate records for val.xml")).unwrap();
        assert!(err_pos < dup_pos);
    }
}

/// S1: duplicated case twins whose names end in a backslash are treated as directories by the ZIP
/// reader, so duplicate blanking must keep `is_dir = true` and must not invent `CT-UNDECLARED` on
/// the duplicated backslash entry, while ordinary duplicated file twins remain registered as files.
#[test]
fn duplicated_backslash_case_twin_does_not_invent_ct_undeclared() {
    let base = Doc::minimal();
    let dir_reports = validate_cd_permutations(&base, &[("word/a\\", b"a".to_vec()), ("word/A\\", b"b".to_vec()), ("word/A\\", b"c".to_vec())]);
    assert_eq!(dir_reports.len(), 6);
    assert_all_permutations_invariant(&dir_reports, "duplicated backslash case twin");
    assert!(dir_reports[0].findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"), "{:?}", dir_reports[0]);
    assert!(
        !dir_reports[0].findings.iter().any(|f| f.rule == "CT-UNDECLARED"),
        "duplicated backslash directory entry must not invent CT-UNDECLARED: {:?}",
        dir_reports[0].findings
    );
    assert!(
        !dir_reports[0].findings.iter().any(|f| f.part.as_deref() == Some("word/A\\")),
        "duplicated backslash directory entry must not produce a part finding: {:?}",
        dir_reports[0].findings
    );
    assert_blanked_all_note(&dir_reports[0], "word/A\\", "duplicated backslash case twin");

    let file_reports =
        validate_cd_permutations(&base, &[("word/a.bin", b"a".to_vec()), ("word/A.bin", b"b".to_vec()), ("word/A.bin", b"c".to_vec())]);
    assert_eq!(file_reports.len(), 6);
    assert_all_permutations_invariant(&file_reports, "duplicated file case twin control");
    assert!(
        file_reports[0].findings.iter().any(|f| f.rule == "CT-UNDECLARED" && f.part.as_deref() == Some("word/A.bin")),
        "duplicated non-directory twin must remain registered as a file part: {:?}",
        file_reports[0].findings
    );
    assert_blanked_all_note(&file_reports[0], "word/A.bin", "duplicated file case twin control");
}

fn assert_zip_readable(bytes: &[u8], expected_entries: usize, label: &str) {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    assert_eq!(archive.len(), expected_entries, "{label}: zip reader must see all {expected_entries} entries");
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).unwrap();
        let mut buf = Vec::new();
        std::io::Read::read_to_end(&mut f, &mut buf).unwrap();
    }
}

fn assert_disputed_incomplete(r: &Report, label: &str) {
    assert_eq!(r.verdict, Verdict::Incomplete, "{label}: expected Incomplete: {r:?}");
    assert!(r.findings.is_empty(), "{label}: disputed directory must not emit findings: {:?}", r.findings);
    assert_eq!(r.checks_run, ["PKG-NOT-ZIP"], "{label}: expected only PKG-NOT-ZIP check: {:?}", r.checks_run);
    assert!(
        r.coverage_notes.iter().any(|n| n.contains("selection or decoded names disagree")),
        "{label}: missing directory disagreement note: {:?}",
        r.coverage_notes
    );
    assert!(
        r.coverage_notes.iter().any(|n| n.contains("selected entry bodies were not checked")),
        "{label}: missing unchecked-bodies note: {:?}",
        r.coverage_notes
    );
}

fn assert_collision_only_fail(r: &Report, label: &str) {
    assert_eq!(r.verdict, Verdict::Fail, "{label}: expected Fail: {r:?}");
    assert_eq!(r.checks_run.len(), 58, "{label}: expected 58 checks: {:?}", r.checks_run);
    assert!(r.coverage_notes.is_empty(), "{label}: expected no coverage notes: {:?}", r.coverage_notes);
    assert_eq!(r.findings.len(), 1, "{label}: expected only PKG-CASE-COLLISION: {:?}", r.findings);
    assert_eq!(r.findings[0].rule, "PKG-CASE-COLLISION", "{label}: {:?}", r.findings);
    assert_eq!(r.findings[0].severity, Severity::Error, "{label}: {:?}", r.findings);
}

fn eocd_sig_positions(bytes: &[u8]) -> Vec<usize> {
    bytes.windows(4).enumerate().filter_map(|(pos, w)| (w == [0x50, 0x4b, 0x05, 0x06]).then_some(pos)).collect()
}

fn minimal_bin_doc() -> Doc {
    let mut base = Doc::minimal();
    base.set("[Content_Types].xml", content_types_xml(&[("bin", "application/octet-stream")], &[]));
    base
}

/// S1 (M1 named exclusion — PR #8128 final-entry stored-nested-ZIP clearance rule):
///
/// Option A restores base behaviour in `reader_checked_directory` (no `!collided` guard):
/// - When a stored nested ZIP is both central-last and physically last, `competing_footers_unreachable`
///   clears the EOCD dispute and colliding archives preserve Invariant 5 (`Fail`, 58 checks,
///   `PKG-CASE-COLLISION`).
/// - Permutations that move the stored nested ZIP out of the central-and-physically-last slot change
///   directory dispute status (`Fail` vs `Incomplete`) and are a named exclusion from Invariant 1.
/// - Permutations that preserve dispute status remain order-independent (identical `Fail` across
///   cleared orders; identical `Incomplete` across disputed orders).
/// - Non-colliding archives preserve `round23` clearance byte-identically (Invariant 4).
#[test]
fn stored_nested_zip_m1_clearance_boundary_restores_base_fail() {
    let base = minimal_bin_doc();
    let inner_zip = build_with_cd_order(&[Record::new("inside", 0, b"x")], &[0]);

    // 1. M1 swapped CD tail with fixed local headers/payloads:
    //    - [a.bin, A.bin]: A.bin is central-and-physically-last -> dispute cleared -> Fail (58 checks).
    //    - [A.bin, a.bin]: A.bin is physically last but not central-last -> disputed -> Incomplete.
    {
        let mut records: Vec<Record> = base.entries.iter().map(|(n, b)| Record::new(n.as_str(), 0, b)).collect();
        records.push(Record::new("word/a.bin", 0, b"a"));
        records.push(Record::new("word/A.bin", 0, &inner_zip));
        let cd_a_last = build_with_cd_order(&records, &[0, 1, 2, 3, 4, 5]);
        let cd_lower_last = build_with_cd_order(&records, &[0, 1, 2, 3, 5, 4]);
        assert_zip_readable(&cd_a_last, 6, "M1 CD tail [a.bin, A.bin]");
        assert_zip_readable(&cd_lower_last, 6, "M1 CD tail [A.bin, a.bin]");
        assert_collision_only_fail(&validate_bytes(&cd_a_last), "M1 provable final-payload case restores Fail");
        assert_disputed_incomplete(&validate_bytes(&cd_lower_last), "M1 CD-swapped non-central-last boundary");
    }

    // 2. Ordinary-bytes control of identical length: both CD orders Fail identically with only PKG-CASE-COLLISION.
    {
        let plain = vec![b'z'; inner_zip.len()];
        let reports = validate_cd_permutations(&base, &[("word/a.bin", b"a".to_vec()), ("word/A.bin", plain)]);
        assert_all_permutations_invariant(&reports, "M1 ordinary-bytes control");
        assert_collision_only_fail(&reports[0], "M1 ordinary-bytes control");
    }

    // 3. Small local+CD swap crosses PR #8128 final-entry clearance: [a.bin, A.bin] clears to Fail,
    //    while [A.bin, a.bin] leaves the inner footer in the 64 KiB search window (non-final) -> Incomplete.
    {
        let mut fwd_records: Vec<Record> = base.entries.iter().map(|(n, b)| Record::new(n.as_str(), 0, b)).collect();
        fwd_records.push(Record::new("word/a.bin", 0, b"a"));
        fwd_records.push(Record::new("word/A.bin", 0, &inner_zip));
        let mut rev_records: Vec<Record> = base.entries.iter().map(|(n, b)| Record::new(n.as_str(), 0, b)).collect();
        rev_records.push(Record::new("word/A.bin", 0, &inner_zip));
        rev_records.push(Record::new("word/a.bin", 0, b"a"));
        let fwd_bytes = build_with_cd_order(&fwd_records, &[0, 1, 2, 3, 4, 5]);
        let rev_bytes = build_with_cd_order(&rev_records, &[0, 1, 2, 3, 4, 5]);
        assert_zip_readable(&fwd_bytes, 6, "M1 small local+CD [a.bin, A.bin]");
        assert_zip_readable(&rev_bytes, 6, "M1 small local+CD [A.bin, a.bin]");
        assert_collision_only_fail(&validate_bytes(&fwd_bytes), "M1 small local+CD [a.bin, A.bin] restores Fail");
        assert_disputed_incomplete(&validate_bytes(&rev_bytes), "M1 small local+CD [A.bin, a.bin] non-final boundary");
    }

    // 4. Unrelated stored nested ZIP (`word/embeddings/pkg.bin`, physically last) alongside case twins:
    //    the 2 cleared orders (pkg.bin central-last) agree on Fail; the 4 disputed orders agree on Incomplete.
    {
        let mut records: Vec<Record> = base.entries.iter().map(|(n, b)| Record::new(n.as_str(), 0, b)).collect();
        let prefix_len = records.len();
        records.push(Record::new("word/a.bin", 0, b"a"));
        records.push(Record::new("word/A.bin", 0, b"b"));
        records.push(Record::new("word/embeddings/pkg.bin", 0, &inner_zip));
        let pkg_idx = records.len() - 1;
        let tail: Vec<usize> = (prefix_len..records.len()).collect();
        let mut cleared = Vec::new();
        let mut disputed = Vec::new();
        for perm in permutations(&tail) {
            let mut order: Vec<usize> = (0..prefix_len).collect();
            order.extend(&perm);
            let report = validate_bytes(&build_with_cd_order(&records, &order));
            if perm.last() == Some(&pkg_idx) {
                cleared.push(report);
            } else {
                disputed.push(report);
            }
        }
        assert_eq!(cleared.len(), 2);
        assert_all_permutations_invariant(&cleared, "unrelated nested ZIP cleared orders");
        assert_collision_only_fail(&cleared[0], "unrelated nested ZIP cleared order");
        assert_eq!(disputed.len(), 4);
        assert_disputed_incomplete(&disputed[0], "unrelated nested ZIP disputed order");
        for (idx, other) in disputed.iter().enumerate().skip(1) {
            assert_reports_identical(&disputed[0], other, &format!("unrelated nested ZIP disputed (0 vs {idx})"));
        }
    }

    // 5. Non-colliding control: preserves central-and-physically-last clearance (Pass) and keeps
    //    CD-swapped non-colliding Q4 disputed (Incomplete), maintaining Invariant 4.
    {
        let mut records: Vec<Record> = base.entries.iter().map(|(n, b)| Record::new(n.as_str(), 0, b)).collect();
        records.push(Record::new("word/a.bin", 0, b"a"));
        records.push(Record::new("word/b.bin", 0, &inner_zip));
        let r_final = validate_bytes(&build_with_cd_order(&records, &[0, 1, 2, 3, 4, 5]));
        assert_eq!(r_final.verdict, Verdict::Pass, "non-colliding final nested ZIP must still Pass: {r_final:?}");
        assert!(r_final.findings.is_empty() && r_final.coverage_notes.is_empty(), "{r_final:?}");
        let r_swapped = validate_bytes(&build_with_cd_order(&records, &[0, 1, 2, 3, 5, 4]));
        assert_disputed_incomplete(&r_swapped, "non-colliding CD-swapped nested ZIP stays disputed");
    }
}

/// S1 (70,000-byte twin pair base pin + 64 KiB EOCD search-window named exclusion):
///
/// With `word/a.bin` (70,000 `'a'` bytes) and stored nested-ZIP `word/A.bin`:
/// - Local+CD tail `[a.bin, A.bin]` has the inner footer inside the 64 KiB EOCD search window, cleared
///   as the central-and-physically-last entry's payload -> `Fail` (58 checks, `PKG-CASE-COLLISION`).
/// - Local+CD tail `[A.bin, a.bin]` places the inner footer strictly before the 64 KiB search window
///   start (`len - 65,557`), so `find_eocd` never sees it -> `Fail` (58 checks, `PKG-CASE-COLLISION`).
///
/// Both orders match base behaviour (`Fail`/`Fail`, identical reports). Contrasting 60,000 bytes in
/// `[A.bin, a.bin]` keeps the non-final inner footer inside the 64 KiB window (`Incomplete`), pinning
/// the 64 KiB EOCD search-window boundary directly.
#[test]
fn stored_nested_zip_70k_twin_pair_pins_base_fail_and_64k_window_boundary() {
    let base = minimal_bin_doc();
    let inner_zip = build_with_cd_order(&[Record::new("inside", 0, b"x")], &[0]);

    let build_pair = |pad_len: usize, nested_first: bool, swap_cd: bool| -> Vec<u8> {
        let mut records: Vec<Record> = base.entries.iter().map(|(n, b)| Record::new(n.as_str(), 0, b)).collect();
        let pad = vec![b'a'; pad_len];
        if nested_first {
            records.push(Record::new("word/A.bin", 0, &inner_zip));
            records.push(Record::new("word/a.bin", 0, &pad));
        } else {
            records.push(Record::new("word/a.bin", 0, &pad));
            records.push(Record::new("word/A.bin", 0, &inner_zip));
        }
        let cd_order = if swap_cd { [0, 1, 2, 3, 5, 4] } else { [0, 1, 2, 3, 4, 5] };
        build_with_cd_order(&records, &cd_order)
    };

    // 1. 70,000-byte twin pair: both local+CD orders match base Fail/Fail identically.
    let fwd_70k = build_pair(70_000, false, false);
    let rev_70k = build_pair(70_000, true, false);
    assert_zip_readable(&fwd_70k, 6, "70k pair [a.bin, A.bin]");
    assert_zip_readable(&rev_70k, 6, "70k pair [A.bin, a.bin]");

    let fwd_sigs = eocd_sig_positions(&fwd_70k);
    let rev_sigs = eocd_sig_positions(&rev_70k);
    assert_eq!(fwd_sigs.len(), 2, "expected inner + outer EOCD in 70k fwd: {fwd_sigs:?}");
    assert_eq!(rev_sigs.len(), 2, "expected inner + outer EOCD in 70k rev: {rev_sigs:?}");
    let fwd_window = fwd_70k.len().saturating_sub(22 + 0xFFFF);
    let rev_window = rev_70k.len().saturating_sub(22 + 0xFFFF);
    assert!(fwd_sigs[0] >= fwd_window, "inner footer {} should be inside 64 KiB window >= {fwd_window}", fwd_sigs[0]);
    assert!(rev_sigs[0] < rev_window, "inner footer {} should sit before 64 KiB window < {rev_window}", rev_sigs[0]);

    let r_fwd_70k = validate_bytes(&fwd_70k);
    let r_rev_70k = validate_bytes(&rev_70k);
    assert_collision_only_fail(&r_fwd_70k, "70k pair [a.bin, A.bin] restores base Fail");
    assert_collision_only_fail(&r_rev_70k, "70k pair [A.bin, a.bin] keeps base Fail");
    assert_order_invariant(&r_fwd_70k, &r_rev_70k, "70k twin pair Fail/Fail parity");

    // Swapping CD tail alone while inner footer stays before the 64 KiB window preserves undisputed Fail.
    let rev_70k_cd_swap = build_pair(70_000, true, true);
    assert_zip_readable(&rev_70k_cd_swap, 6, "70k [A.bin, a.bin] CD-swapped");
    assert_order_invariant(&r_rev_70k, &validate_bytes(&rev_70k_cd_swap), "70k outside-window CD swap");

    // 2. 64 KiB EOCD search-window boundary contrast: at 60,000 bytes, [A.bin, a.bin] keeps the
    //    non-final inner footer inside the search window (Incomplete), while [a.bin, A.bin] clears it (Fail).
    let fwd_60k = build_pair(60_000, false, false);
    let rev_60k = build_pair(60_000, true, false);
    assert_zip_readable(&fwd_60k, 6, "60k contrast [a.bin, A.bin]");
    assert_zip_readable(&rev_60k, 6, "60k contrast [A.bin, a.bin]");
    let rev_60k_sigs = eocd_sig_positions(&rev_60k);
    assert_eq!(rev_60k_sigs.len(), 2, "expected inner + outer EOCD in 60k rev: {rev_60k_sigs:?}");
    let rev_60k_window = rev_60k.len().saturating_sub(22 + 0xFFFF);
    assert!(rev_60k_sigs[0] >= rev_60k_window, "60k non-final inner footer {} must stay inside 64 KiB window >= {rev_60k_window}", rev_60k_sigs[0]);
    assert_collision_only_fail(&validate_bytes(&fwd_60k), "60k [a.bin, A.bin] final clearance");
    assert_disputed_incomplete(&validate_bytes(&rev_60k), "60k [A.bin, a.bin] inside 64 KiB window boundary");
}

/// S1 (M2 named exclusion — moving central-directory file-comment EOCD candidates):
///
/// `find_eocd` / `eocd_candidate_at` scan central-directory bytes as well as payloads. Swapping two
/// central-directory records with fixed local headers/offsets moves file comments, which can flip
/// whether an EOCD signature inside a comment qualifies before EOF or falls inside the 64 KiB search
/// window. Because dispute status genuinely changes between orders, these permutations are named
/// exclusions from Invariant 1; equal-length ordinary comments stay invariant (`Fail`/`Fail`).
#[test]
fn moving_cd_comment_eocd_boundary_m2_is_excluded() {
    let base = minimal_bin_doc();

    // 1. M2 EOF comment-length overflow on CD swap (fixed locals, short archive well inside 64 KiB):
    //    `word/a.bin`'s 22-byte CD file comment is an empty EOCD with declared comment length 32.
    //    CD tail [a.bin, A.bin] fits before EOF -> Incomplete; CD tail [A.bin, a.bin] overflows EOF -> Fail.
    {
        let mut fake_eocd = build_with_cd_order(&[], &[]);
        assert_eq!(fake_eocd.len(), 22);
        fake_eocd[20] = 32;
        fake_eocd[21] = 0;

        let mut records: Vec<Record> = base.entries.iter().map(|(n, b)| Record::new(n.as_str(), 0, b)).collect();
        records.push(Record::with_comment("word/a.bin", 0, &fake_eocd, b"a"));
        records.push(Record::new("word/A.bin", 0, b"b"));

        let cd_a_first = build_with_cd_order(&records, &[0, 1, 2, 3, 4, 5]);
        let cd_upper_first = build_with_cd_order(&records, &[0, 1, 2, 3, 5, 4]);
        assert_eq!(cd_a_first.len(), cd_upper_first.len());
        let cd_start = zip::ZipArchive::new(std::io::Cursor::new(cd_a_first.as_slice())).unwrap().central_directory_start() as usize;
        assert_eq!(cd_a_first[..cd_start], cd_upper_first[..cd_start], "M2 EOF local headers and payloads must be byte-identical");
        assert!(cd_a_first.len() < 22 + 0xFFFF, "M2 EOF fixture must stay well inside 64 KiB window");
        assert_zip_readable(&cd_a_first, 6, "M2 EOF CD tail [a.bin, A.bin]");
        assert_zip_readable(&cd_upper_first, 6, "M2 EOF CD tail [A.bin, a.bin]");

        let sigs_a_first = eocd_sig_positions(&cd_a_first);
        let sigs_upper_first = eocd_sig_positions(&cd_upper_first);
        assert_eq!(sigs_a_first.len(), 2, "{sigs_a_first:?}");
        assert_eq!(sigs_upper_first.len(), 2, "{sigs_upper_first:?}");
        assert!(
            sigs_a_first[0] + 22 + 32 <= cd_a_first.len(),
            "CD tail [a.bin, A.bin] comment EOCD must fit before EOF: {} vs {}",
            sigs_a_first[0] + 22 + 32,
            cd_a_first.len()
        );
        assert!(
            sigs_upper_first[0] + 22 + 32 > cd_upper_first.len(),
            "CD tail [A.bin, a.bin] comment EOCD must overflow EOF: {} vs {}",
            sigs_upper_first[0] + 22 + 32,
            cd_upper_first.len()
        );

        assert_disputed_incomplete(&validate_bytes(&cd_a_first), "M2 EOF CD tail [a.bin, A.bin] disputed");
        assert_collision_only_fail(&validate_bytes(&cd_upper_first), "M2 EOF CD tail [A.bin, a.bin] undisputed Fail");

        // Equal-length ordinary comment control: both CD orders Fail identically.
        let mut plain_records: Vec<Record> = base.entries.iter().map(|(n, b)| Record::new(n.as_str(), 0, b)).collect();
        plain_records.push(Record::with_comment("word/a.bin", 0, vec![b'z'; fake_eocd.len()], b"a"));
        plain_records.push(Record::new("word/A.bin", 0, b"b"));
        let r_plain_1 = validate_bytes(&build_with_cd_order(&plain_records, &[0, 1, 2, 3, 4, 5]));
        let r_plain_2 = validate_bytes(&build_with_cd_order(&plain_records, &[0, 1, 2, 3, 5, 4]));
        assert_collision_only_fail(&r_plain_1, "M2 EOF ordinary-comment control");
        assert_order_invariant(&r_plain_1, &r_plain_2, "M2 EOF ordinary-comment control");
    }

    // 2. M2 64 KiB search-window crossing via central file comment on CD swap (fixed locals):
    //    `word/a.bin` carries a complete stored nested ZIP as its CD file comment; `word/A.bin`
    //    carries 65,500 ordinary bytes as its CD file comment. Swapping only the last two CD records
    //    moves the comment's EOCD across `len - 65,557`, flipping Fail <-> Incomplete.
    {
        let inner_zip = build_with_cd_order(&[Record::new("inside", 0, b"x")], &[0]);
        let pad_comment = vec![b'z'; 65_500];

        let mut records: Vec<Record> = base.entries.iter().map(|(n, b)| Record::new(n.as_str(), 0, b)).collect();
        records.push(Record::with_comment("word/a.bin", 0, &inner_zip, b"a"));
        records.push(Record::with_comment("word/A.bin", 0, &pad_comment, b"b"));

        let cd_a_first = build_with_cd_order(&records, &[0, 1, 2, 3, 4, 5]);
        let cd_upper_first = build_with_cd_order(&records, &[0, 1, 2, 3, 5, 4]);
        assert_eq!(cd_a_first.len(), cd_upper_first.len());
        let cd_start = zip::ZipArchive::new(std::io::Cursor::new(cd_a_first.as_slice())).unwrap().central_directory_start() as usize;
        assert_eq!(cd_a_first[..cd_start], cd_upper_first[..cd_start], "M2 64k local headers and payloads must be byte-identical");
        assert_zip_readable(&cd_a_first, 6, "M2 64k comment CD tail [a.bin, A.bin]");
        assert_zip_readable(&cd_upper_first, 6, "M2 64k comment CD tail [A.bin, a.bin]");

        let window_start = cd_a_first.len().saturating_sub(22 + 0xFFFF);
        let sigs_a_first = eocd_sig_positions(&cd_a_first);
        let sigs_upper_first = eocd_sig_positions(&cd_upper_first);
        assert_eq!(sigs_a_first.len(), 2, "{sigs_a_first:?}");
        assert_eq!(sigs_upper_first.len(), 2, "{sigs_upper_first:?}");
        assert!(sigs_a_first[0] < window_start, "CD tail [a.bin, A.bin] comment EOCD {} must precede window {window_start}", sigs_a_first[0]);
        assert!(
            sigs_upper_first[0] >= window_start,
            "CD tail [A.bin, a.bin] comment EOCD {} must enter window >= {window_start}",
            sigs_upper_first[0]
        );

        assert_collision_only_fail(&validate_bytes(&cd_a_first), "M2 64k comment CD tail [a.bin, A.bin] outside window Fail");
        assert_disputed_incomplete(&validate_bytes(&cd_upper_first), "M2 64k comment CD tail [A.bin, a.bin] inside window Incomplete");

        // Equal-length ordinary comment control: both CD orders Fail identically.
        let mut plain_records: Vec<Record> = base.entries.iter().map(|(n, b)| Record::new(n.as_str(), 0, b)).collect();
        plain_records.push(Record::with_comment("word/a.bin", 0, vec![b'y'; inner_zip.len()], b"a"));
        plain_records.push(Record::with_comment("word/A.bin", 0, &pad_comment, b"b"));
        let r_plain_1 = validate_bytes(&build_with_cd_order(&plain_records, &[0, 1, 2, 3, 4, 5]));
        let r_plain_2 = validate_bytes(&build_with_cd_order(&plain_records, &[0, 1, 2, 3, 5, 4]));
        assert_collision_only_fail(&r_plain_1, "M2 64k ordinary-comment control");
        assert_order_invariant(&r_plain_1, &r_plain_2, "M2 64k ordinary-comment control");
    }
}

/// S1 (m1): on an unparseable central directory (trailing data or prepended stub), colliding
/// archives must fail directory verification before opening entries so a method-12 exact-duplicate
/// survivor cannot leak an order-dependent unreadable-entry note.
#[test]
fn unparseable_directory_with_duplicated_case_twins_is_order_independent() {
    let base = Doc::minimal();
    let mut recs: Vec<(&str, u16, &[u8])> = base.entries.iter().map(|(n, b)| (n.as_str(), 0u16, b.as_slice())).collect();
    let fixed_len = recs.len();
    recs.push(("word/a.bin", 0, b"a"));
    recs.push(("word/A.bin", 0, b"b"));
    recs.push(("word/A.bin", 12, b"c"));
    let tail: Vec<usize> = (fixed_len..recs.len()).collect();

    for (label, wrap) in [
        (
            "trailing byte",
            (|z: Vec<u8>| {
                let mut out = z;
                out.push(b'x');
                out
            }) as fn(Vec<u8>) -> Vec<u8>,
        ),
        (
            "prepended stub",
            (|z: Vec<u8>| {
                let mut out = vec![b'x'];
                out.extend(z);
                out
            }) as fn(Vec<u8>) -> Vec<u8>,
        ),
    ] {
        let reports: Vec<Report> = permutations(&tail)
            .into_iter()
            .map(|p| {
                let mut order: Vec<usize> = (0..fixed_len).collect();
                order.extend(p);
                validate_bytes(&wrap(build_with_cd_order_and_methods(&recs, &order)))
            })
            .collect();
        assert_eq!(reports.len(), 6);
        assert_eq!(reports[0].verdict, Verdict::Incomplete, "{label}: {:?}", reports[0]);
        assert!(reports[0].findings.is_empty(), "{label}: {:?}", reports[0].findings);
        assert!(
            reports[0].coverage_notes.iter().any(|n| n.contains("could not be parsed")),
            "{label}: missing unparseable-directory note: {:?}",
            reports[0].coverage_notes
        );
        assert!(
            !reports[0].coverage_notes.iter().any(|n| n.contains("could not be read")),
            "{label}: method-12 survivor note must not leak on unparseable directory: {:?}",
            reports[0].coverage_notes
        );
        for (idx, other) in reports.iter().enumerate().skip(1) {
            assert_reports_identical(&reports[0], other, &format!("m1 {label} (0 vs {idx})"));
        }
    }

    // Control without trailing or prepended bytes: all 6 permutations agree on Fail with
    // PKG-CASE-COLLISION and PKG-DUP-ENTRY, and no survivor read-loop note leaks.
    let clean_reports: Vec<Report> = permutations(&tail)
        .into_iter()
        .map(|p| {
            let mut order: Vec<usize> = (0..fixed_len).collect();
            order.extend(p);
            validate_bytes(&build_with_cd_order_and_methods(&recs, &order))
        })
        .collect();
    assert_eq!(clean_reports.len(), 6);
    assert_all_permutations_invariant(&clean_reports, "m1 clean control");
    assert!(clean_reports[0].findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"), "{:?}", clean_reports[0]);
    assert!(
        !clean_reports[0].coverage_notes.iter().any(|n| n.contains("could not be read")),
        "clean control must not emit method-12 survivor note: {:?}",
        clean_reports[0].coverage_notes
    );
    assert_blanked_all_note(&clean_reports[0], "word/A.bin", "m1 clean control");
}

/// S1: blanked exact-duplicate coverage notes distinguish when every copy of a trimmed name was
/// blanked (including leading-slash-only duplicates and multi-spelling blanking) from mixed
/// slash-alias cases where an unblanked alias was still examined, while leaving unrelated
/// non-colliding duplicates untouched.
#[test]
fn blanked_exact_duplicate_coverage_notes_cover_slash_variants() {
    let fn_xml = |ids: &[u32]| -> Vec<u8> {
        let items: String = ids.iter().map(|id| format!(r#"<w:footnote w:id="{id}"><w:p/></w:footnote>"#)).collect();
        format!(r#"<w:footnotes {NS}>{items}</w:footnotes>"#).into_bytes()
    };
    let mut base = Doc::minimal();
    base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES)]));
    base.set_doc_rels(&rel("rFn", "footnotes", "footnotes.xml"));

    // 1. Leading-slash-only exact duplicate inside a case group: zero copies examined.
    let leading_only = validate_cd_permutations(
        &base,
        &[("word/footnotes.xml", fn_xml(&[2])), ("/word/Footnotes.xml", b"<broken>".to_vec()), ("/word/Footnotes.xml", fn_xml(&[3]))],
    );
    assert_all_permutations_invariant(&leading_only, "leading-slash exact dup in case group");
    assert!(!leading_only[0].findings.iter().any(|f| f.rule == "XML-MALFORMED"), "{:?}", leading_only[0]);
    assert_blanked_all_note(&leading_only[0], "word/Footnotes.xml", "leading-slash exact dup");

    // 2. Mixed slash alias + exact dup: unblanked `word/Footnotes.xml` is examined (XML-MALFORMED
    //    preserved) while `/word/Footnotes.xml` is blanked and named explicitly.
    let mixed_slash_blanked = validate_cd_permutations(
        &base,
        &[
            ("word/footnotes.xml", fn_xml(&[2])),
            ("word/Footnotes.xml", b"<broken>".to_vec()),
            ("/word/Footnotes.xml", fn_xml(&[1, 1])),
            ("/word/Footnotes.xml", fn_xml(&[3])),
        ],
    );
    assert_all_permutations_invariant(&mixed_slash_blanked, "mixed slash-blanked exact dup");
    assert!(
        mixed_slash_blanked[0].findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/Footnotes.xml")),
        "unblanked word/Footnotes.xml must still be examined: {:?}",
        mixed_slash_blanked[0]
    );
    assert!(
        mixed_slash_blanked[0].coverage_notes.iter().any(|n| {
            n == "duplicate records for word/Footnotes.xml: no copy with exact entry name /word/Footnotes.xml was examined because it is duplicated in a case-colliding group; dependent absence checks were skipped"
        }),
        "expected exact-entry-name note for /word/Footnotes.xml: {:?}",
        mixed_slash_blanked[0].coverage_notes
    );

    // 3. Symmetric mixed case: bare `word/Footnotes.xml` is blanked (malformed survivor withheld),
    //    while `/word/Footnotes.xml` is examined.
    let mixed_bare_blanked = validate_cd_permutations(
        &base,
        &[
            ("word/footnotes.xml", fn_xml(&[2])),
            ("word/Footnotes.xml", b"<broken>".to_vec()),
            ("word/Footnotes.xml", fn_xml(&[3])),
            ("/word/Footnotes.xml", fn_xml(&[4])),
        ],
    );
    assert_all_permutations_invariant(&mixed_bare_blanked, "mixed bare-blanked exact dup");
    assert!(!mixed_bare_blanked[0].findings.iter().any(|f| f.rule == "XML-MALFORMED"), "{:?}", mixed_bare_blanked[0]);
    assert!(
        mixed_bare_blanked[0].coverage_notes.iter().any(|n| {
            n == "duplicate records for word/Footnotes.xml: no copy with exact entry name word/Footnotes.xml was examined because it is duplicated in a case-colliding group; dependent absence checks were skipped"
        }),
        "expected exact-entry-name note for word/Footnotes.xml: {:?}",
        mixed_bare_blanked[0].coverage_notes
    );

    // 4. Two blanked slash spellings alongside an unblanked alias: names both in sorted order.
    let multi_mixed = validate_bytes(&build_with_cd_order(
        &base
            .entries
            .iter()
            .map(|(n, b)| Record::new(n.as_str(), 0, b))
            .chain([
                Record::new("word/footnotes.xml", 0, fn_xml(&[2])),
                Record::new("word/Footnotes.xml", 0, fn_xml(&[4])),
                Record::new("/word/Footnotes.xml", 0, fn_xml(&[1, 1])),
                Record::new("/word/Footnotes.xml", 0, fn_xml(&[3])),
                Record::new("//word/Footnotes.xml", 0, b"<broken>"),
                Record::new("//word/Footnotes.xml", 0, fn_xml(&[5])),
            ])
            .collect::<Vec<_>>(),
        &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
    ));
    assert!(
        multi_mixed.coverage_notes.iter().any(|n| {
            n == "duplicate records for word/Footnotes.xml: no copy with exact entry names //word/Footnotes.xml, /word/Footnotes.xml was examined because they are duplicated in a case-colliding group; dependent absence checks were skipped"
        }),
        "expected sorted plural exact-entry-names note: {:?}",
        multi_mixed.coverage_notes
    );

    // 5. Both bare and leading-slash spellings blanked (zero copies examined).
    let both_blanked = validate_bytes(&build_with_cd_order(
        &base
            .entries
            .iter()
            .map(|(n, b)| Record::new(n.as_str(), 0, b))
            .chain([
                Record::new("word/footnotes.xml", 0, fn_xml(&[2])),
                Record::new("word/Footnotes.xml", 0, b"<broken>"),
                Record::new("word/Footnotes.xml", 0, fn_xml(&[3])),
                Record::new("/word/Footnotes.xml", 0, b"<broken>"),
                Record::new("/word/Footnotes.xml", 0, fn_xml(&[4])),
            ])
            .collect::<Vec<_>>(),
        &[0, 1, 2, 3, 4, 5, 6, 7, 8],
    ));
    assert!(!both_blanked.findings.iter().any(|f| f.rule == "XML-MALFORMED"), "{:?}", both_blanked);
    assert_blanked_all_note(&both_blanked, "word/Footnotes.xml", "both bare and slashed blanked");

    // 6. Non-colliding exact duplicate alongside an unrelated case collision keeps existing note
    //    and still examines the retained non-colliding body.
    let mut unrelated = Doc::minimal();
    unrelated.set("[Content_Types].xml", content_types_xml(&[("bin", "application/octet-stream")], &[("/word/extra.xml", "application/xml")]));
    let unrelated_reports = validate_cd_permutations(
        &unrelated,
        &[
            ("word/a.bin", b"a".to_vec()),
            ("word/A.bin", b"b".to_vec()),
            ("word/extra.xml", b"<ok/>".to_vec()),
            ("word/extra.xml", b"<broken>".to_vec()),
        ],
    );
    assert!(
        unrelated_reports.iter().all(|r| {
            r.coverage_notes.iter().any(|n| {
                n == "duplicate records for word/extra.xml: the other record's content was not examined; dependent absence checks were skipped"
            })
        }),
        "non-colliding duplicate beside unrelated case collision must keep existing note: {:?}",
        unrelated_reports[0].coverage_notes
    );
    assert!(
        unrelated_reports.iter().any(|r| r.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/extra.xml"))),
        "non-colliding duplicate beside unrelated case collision must still have its retained copy examined"
    );
}

/// S1: `_rels/.rels` duplicated inside a case-colliding group must not contradict its blanked
/// duplicate note with the generic "the other record was not examined" main-unproven wording,
/// while non-colliding `_rels/.rels` duplicates keep the exact base wording.
#[test]
fn blanked_package_rels_coverage_notes_distinguish_partial_all_and_non_colliding() {
    let ct = content_types_xml(&[], &[]);
    let doc_xml = format!(r#"<w:document {NS}><w:body><w:p/></w:body></w:document>"#);
    let pkg_rels = rels_xml(&rel("rDoc", "officeDocument", "word/document.xml"));

    // 1. Partial blanking (single blanked spelling): `_rels/.rels` (x2, blanked) + `_RELS/.RELS` (x1, examined).
    let partial_records = [
        Record::new("[Content_Types].xml", 0, &ct),
        Record::new("word/document.xml", 0, &doc_xml),
        Record::new("_rels/.rels", 0, &pkg_rels),
        Record::new("_rels/.rels", 0, &pkg_rels),
        Record::new("_RELS/.RELS", 0, &pkg_rels),
    ];
    let partial_tail = [2usize, 3, 4];
    let partial_reports: Vec<Report> =
        permutations(&partial_tail).into_iter().map(|p| validate_bytes(&build_with_cd_order(&partial_records, &[0, 1, p[0], p[1], p[2]]))).collect();
    assert_all_permutations_invariant(&partial_reports, "blanked _rels/.rels partial");
    assert_blanked_all_note(&partial_reports[0], "_rels/.rels", "blanked _rels/.rels partial");
    assert!(
        partial_reports[0].coverage_notes.iter().any(|n| {
            n == "the package main is unproven because _rels/.rels is duplicated in a case-colliding group; no copy with exact entry name _rels/.rels was examined"
        }),
        "expected partial blanked main-unproven note naming _rels/.rels: {:?}",
        partial_reports[0].coverage_notes
    );
    assert!(
        !partial_reports[0].coverage_notes.iter().any(|n| n.contains("the other record")),
        "blanked _rels/.rels must not claim only the other record was not examined: {:?}",
        partial_reports[0].coverage_notes
    );

    // 1b. Partial blanking (multiple blanked spellings): `_rels/.rels` (x2) + `/_rels/.rels` (x2)
    //     alongside examined `_RELS/.RELS` (x1) names both blanked spellings in sorted order.
    let multi_partial_records = [
        Record::new("[Content_Types].xml", 0, &ct),
        Record::new("word/document.xml", 0, &doc_xml),
        Record::new("_rels/.rels", 0, &pkg_rels),
        Record::new("_rels/.rels", 0, &pkg_rels),
        Record::new("/_rels/.rels", 0, &pkg_rels),
        Record::new("/_rels/.rels", 0, &pkg_rels),
        Record::new("_RELS/.RELS", 0, &pkg_rels),
    ];
    let multi_partial = validate_bytes(&build_with_cd_order(&multi_partial_records, &[0, 1, 2, 3, 4, 5, 6]));
    assert!(
        multi_partial.coverage_notes.iter().any(|n| {
            n == "the package main is unproven because _rels/.rels is duplicated in a case-colliding group; no copy with exact entry names /_rels/.rels, _rels/.rels was examined"
        }),
        "expected plural partial blanked main-unproven note: {:?}",
        multi_partial.coverage_notes
    );

    // 2. All blanked: `_rels/.rels` (x2, blanked) + `_RELS/.RELS` (x2, blanked).
    let all_records = [
        Record::new("[Content_Types].xml", 0, &ct),
        Record::new("word/document.xml", 0, &doc_xml),
        Record::new("_rels/.rels", 0, &pkg_rels),
        Record::new("_rels/.rels", 0, &pkg_rels),
        Record::new("_RELS/.RELS", 0, &pkg_rels),
        Record::new("_RELS/.RELS", 0, &pkg_rels),
    ];
    let all_report = validate_bytes(&build_with_cd_order(&all_records, &[0, 1, 2, 3, 4, 5]));
    assert_blanked_all_note(&all_report, "_RELS/.RELS", "blanked _rels/.rels all");
    assert_blanked_all_note(&all_report, "_rels/.rels", "blanked _rels/.rels all");
    assert!(
        all_report
            .coverage_notes
            .iter()
            .any(|n| { n == "the package main is unproven because _rels/.rels is duplicated in a case-colliding group; no copy was examined" }),
        "expected all-blanked main-unproven note: {:?}",
        all_report.coverage_notes
    );
    assert!(
        !all_report.coverage_notes.iter().any(|n| n.contains("the other record")),
        "all-blanked _rels/.rels must not claim only the other record was not examined: {:?}",
        all_report.coverage_notes
    );

    // 3. Non-colliding control: `_rels/.rels` (x2) preserves exact base wording.
    let non_colliding = validate_bytes(&build_with_cd_order(
        &[
            Record::new("[Content_Types].xml", 0, &ct),
            Record::new("word/document.xml", 0, &doc_xml),
            Record::new("_rels/.rels", 0, &pkg_rels),
            Record::new("_rels/.rels", 0, &pkg_rels),
        ],
        &[0, 1, 2, 3],
    ));
    assert!(
        non_colliding.coverage_notes.iter().any(|n| {
            n == "duplicate records for _rels/.rels: the other record's content was not examined; dependent absence checks were skipped"
        }),
        "non-colliding _rels/.rels must keep base duplicate note: {:?}",
        non_colliding.coverage_notes
    );
    assert!(
        non_colliding
            .coverage_notes
            .iter()
            .any(|n| { n == "the package main is unproven because _rels/.rels is duplicated; the other record was not examined" }),
        "non-colliding _rels/.rels must keep base main-unproven note: {:?}",
        non_colliding.coverage_notes
    );
}

/// S1 (P2): the canonical manifest spelling `[Content_Types].xml` must always beat lowercase or
/// other case-variant manifest twins (`[content_types].xml`, `[CONTENT_TYPES].XML`), in every
/// archive order, so a stray twin cannot manufacture false `CT-UNDECLARED`/`CT-MAIN-TYPE` or hide
/// real `CT-DUP-DEFAULT`/`CT-DUP-OVERRIDE` findings in `[Content_Types].xml`.
#[test]
fn canonical_content_types_spelling_beats_case_twins_in_both_orders() {
    let empty_manifest = br#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#;

    // 1. Real `[Content_Types].xml` + stray empty `[content_types].xml`: both orders yield only
    //    `PKG-CASE-COLLISION`, with no false `CT-UNDECLARED` or `CT-MAIN-TYPE`.
    {
        let mut base = Doc::minimal();
        let real_ct = base.entries.iter().find(|(n, _)| n == "[Content_Types].xml").unwrap().1.clone();
        base.remove("[Content_Types].xml");

        let reports = validate_cd_permutations(&base, &[("[Content_Types].xml", real_ct), ("[content_types].xml", empty_manifest.to_vec())]);
        assert_eq!(reports.len(), 2);
        assert_all_permutations_invariant(&reports, "manifest twin real vs empty");
        assert_collision_only_fail(&reports[0], "manifest twin real vs empty");
        assert!(
            !reports[0].findings.iter().any(|f| matches!(f.rule, "CT-UNDECLARED" | "CT-MAIN-TYPE")),
            "stray [content_types].xml must not cause false CT-UNDECLARED/CT-MAIN-TYPE: {:?}",
            reports[0].findings
        );
    }

    // 2. Real `[Content_Types].xml` with `CT-DUP-DEFAULT` and `CT-DUP-OVERRIDE` + stray empty
    //    `[content_types].xml`: both orders preserve the real CT-DUP findings from `[Content_Types].xml`.
    {
        let mut base = Doc::minimal();
        base.remove("[Content_Types].xml");
        // `content_types_xml` already emits the `xml` default and `/word/document.xml` override,
        // so passing them again intentionally triggers `CT-DUP-DEFAULT` and `CT-DUP-OVERRIDE`.
        let dup_ct = content_types_xml(&[("xml", "application/xml")], &[("/word/document.xml", CT_MAIN)]);

        let reports = validate_cd_permutations(&base, &[("[Content_Types].xml", dup_ct), ("[content_types].xml", empty_manifest.to_vec())]);
        assert_eq!(reports.len(), 2);
        assert_all_permutations_invariant(&reports, "manifest twin preserves CT-DUP");
        assert!(
            reports[0].findings.iter().any(|f| f.rule == "CT-DUP-DEFAULT"),
            "real CT-DUP-DEFAULT in [Content_Types].xml must survive lowercase twin: {:?}",
            reports[0].findings
        );
        assert!(
            reports[0].findings.iter().any(|f| f.rule == "CT-DUP-OVERRIDE"),
            "real CT-DUP-OVERRIDE in [Content_Types].xml must survive lowercase twin: {:?}",
            reports[0].findings
        );
        assert!(
            !reports[0].findings.iter().any(|f| matches!(f.rule, "CT-UNDECLARED" | "CT-MAIN-TYPE")),
            "canonical manifest must prevent false CT-UNDECLARED/CT-MAIN-TYPE: {:?}",
            reports[0].findings
        );
    }

    // 3. Three-way manifest permutation (`[Content_Types].xml`, `/[Content_Types].xml`,
    //    `[content_types].xml`): bare `[Content_Types].xml` wins across all 6 CD permutations.
    {
        let mut base = Doc::minimal();
        let real_ct = base.entries.iter().find(|(n, _)| n == "[Content_Types].xml").unwrap().1.clone();
        base.remove("[Content_Types].xml");
        let reports = validate_cd_permutations(
            &base,
            &[("[Content_Types].xml", real_ct), ("/[Content_Types].xml", empty_manifest.to_vec()), ("[content_types].xml", empty_manifest.to_vec())],
        );
        assert_eq!(reports.len(), 6);
        assert_all_permutations_invariant(&reports, "manifest three-way with leading slash");
        assert!(
            !reports[0].findings.iter().any(|f| matches!(f.rule, "CT-UNDECLARED" | "CT-MAIN-TYPE")),
            "bare [Content_Types].xml must beat both /[Content_Types].xml and [content_types].xml: {:?}",
            reports[0].findings
        );
    }
}

/// S1 (#8184): populated/empty footnotes case twins (`word/footnotes.xml` vs `word/Footnotes.xml`)
/// produce identical `REF-NOTE` outcomes across both archive orders under sorted read. Because
/// `xml.parts` (`lib.rs`) stays last-wins in S1 while `read_order` places `word/footnotes.xml`
/// before `word/Footnotes.xml`, both archive orders deterministically read `word/Footnotes.xml`'s
/// facts from `xml.parts`.
#[test]
fn issue_8184_footnotes_case_twins_ref_note_is_order_independent() {
    let populated = format!(r#"<w:footnotes {NS}><w:footnote w:id="1"><w:p/></w:footnote></w:footnotes>"#).into_bytes();
    let empty = format!(r#"<w:footnotes {NS}/>"#).into_bytes();

    let mut base = Doc::minimal();
    base.set("[Content_Types].xml", content_types_xml(&[], &[("/word/footnotes.xml", CT_FOOTNOTES)]));
    base.set_document(r#"<w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p>"#);
    base.set_doc_rels(&rel("rFn", "footnotes", "footnotes.xml"));

    // 1. Lowercase `word/footnotes.xml` populated, uppercase `word/Footnotes.xml` empty:
    //    both archive orders produce identical reports (`xml.parts` retains the second sorted twin
    //    `word/Footnotes.xml`, so `REF-NOTE` fires deterministically in both orders).
    let lower_populated = validate_cd_permutations(&base, &[("word/footnotes.xml", populated.clone()), ("word/Footnotes.xml", empty.clone())]);
    assert_eq!(lower_populated.len(), 2);
    assert_all_permutations_invariant(&lower_populated, "#8184 footnotes lowercase populated");
    assert!(lower_populated[0].checks_run.contains(&"REF-NOTE"), "{:?}", lower_populated[0]);
    assert!(
        lower_populated[0].findings.iter().any(|f| f.rule == "REF-NOTE" && f.part.as_deref() == Some("word/document.xml")),
        "expected deterministic REF-NOTE under S1 last-wins xml.parts in both orders: {:?}",
        lower_populated[0].findings
    );

    // 2. Lowercase `word/footnotes.xml` empty, uppercase `word/Footnotes.xml` populated:
    //    both archive orders produce identical reports (`xml.parts` retains populated
    //    `word/Footnotes.xml`, so no `REF-NOTE` fires in either order and `REF-NOTE` still ran).
    let lower_empty = validate_cd_permutations(&base, &[("word/footnotes.xml", empty), ("word/Footnotes.xml", populated)]);
    assert_eq!(lower_empty.len(), 2);
    assert_all_permutations_invariant(&lower_empty, "#8184 footnotes lowercase empty");
    assert!(lower_empty[0].checks_run.contains(&"REF-NOTE"), "{:?}", lower_empty[0]);
    assert!(
        !lower_empty[0].findings.iter().any(|f| f.rule == "REF-NOTE"),
        "populated last-wins word/Footnotes.xml must satisfy footnote ref in both orders: {:?}",
        lower_empty[0].findings
    );
}

/// S1: main document (`word/document.xml` vs `word/Document.xml`) and document `.rels`
/// (`word/_rels/document.xml.rels` vs `word/_rels/Document.xml.rels`) case twins are order-
/// independent across both archive orders, and `reachability` agrees first-wins with `rels_part`
/// on `.rels` case twins.
#[test]
fn main_document_and_document_rels_case_twins_are_order_independent() {
    // 1. Main document twins: `word/document.xml` vs `word/Document.xml`.
    {
        let mut base = Doc::minimal();
        base.remove("word/document.xml");
        let valid_doc = document_xml(r#"<w:p><w:r><w:t>ok</w:t></w:r></w:p>"#);
        let dangling_doc = document_xml(r#"<w:p><w:r><w:footnoteReference w:id="9"/></w:r></w:p>"#);

        // Lowercase valid, uppercase dangling: both orders produce identical reports (`xml.parts`
        // stays last-wins in S1, retaining `word/Document.xml`'s dangling reference in both orders).
        let lower_valid = validate_cd_permutations(&base, &[("word/document.xml", valid_doc.clone()), ("word/Document.xml", dangling_doc.clone())]);
        assert_eq!(lower_valid.len(), 2);
        assert_all_permutations_invariant(&lower_valid, "main document twins lowercase valid");
        assert!(
            lower_valid[0].findings.iter().any(|f| f.rule == "REF-NOTE" && f.part.as_deref() == Some("word/Document.xml")),
            "expected deterministic REF-NOTE on word/Document.xml in both orders: {:?}",
            lower_valid[0].findings
        );

        // Lowercase dangling, uppercase valid: both orders produce identical reports (last-wins
        // `xml.parts` retains valid `word/Document.xml`, so no `REF-NOTE` fires in either order).
        let lower_dangling = validate_cd_permutations(&base, &[("word/document.xml", dangling_doc), ("word/Document.xml", valid_doc)]);
        assert_eq!(lower_dangling.len(), 2);
        assert_all_permutations_invariant(&lower_dangling, "main document twins lowercase dangling");
        assert!(
            !lower_dangling[0].findings.iter().any(|f| f.rule == "REF-NOTE"),
            "valid last-wins word/Document.xml must suppress REF-NOTE in both orders: {:?}",
            lower_dangling[0].findings
        );
    }

    // 2. Document `.rels` twins: `word/_rels/document.xml.rels` pointing at malformed `word/bad.xml`
    //    vs empty `word/_rels/Document.xml.rels`. `reachability` must be first-wins for case twins
    //    (matching `rels_part`), grading `word/bad.xml` as reachable `Error` in both archive orders.
    {
        let mut base = Doc::minimal();
        base.remove("word/_rels/document.xml.rels");
        base.set("word/bad.xml", "<broken>");
        let rels_to_bad = rels_xml(&rel("rBad", "header", "bad.xml"));
        let rels_empty = rels_xml("");

        let lower_points = validate_cd_permutations(
            &base,
            &[("word/_rels/document.xml.rels", rels_to_bad.clone()), ("word/_rels/Document.xml.rels", rels_empty.clone())],
        );
        assert_eq!(lower_points.len(), 2);
        assert_all_permutations_invariant(&lower_points, "document.xml.rels twins lowercase points to bad.xml");
        let mal = lower_points[0]
            .findings
            .iter()
            .find(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/bad.xml"))
            .expect("expected XML-MALFORMED on word/bad.xml");
        assert_eq!(
            mal.severity,
            Severity::Error,
            "reachability must follow first-wins lowercase document.xml.rels and grade word/bad.xml as Error: {:?}",
            lower_points[0].findings
        );

        // Converse: lowercase empty, uppercase points to bad.xml -> lowercase wins, so `word/bad.xml`
        // is unreachable (Warning) in both orders.
        let lower_empty =
            validate_cd_permutations(&base, &[("word/_rels/document.xml.rels", rels_empty), ("word/_rels/Document.xml.rels", rels_to_bad)]);
        assert_eq!(lower_empty.len(), 2);
        assert_all_permutations_invariant(&lower_empty, "document.xml.rels twins lowercase empty");
        let mal_warn = lower_empty[0]
            .findings
            .iter()
            .find(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/bad.xml"))
            .expect("expected XML-MALFORMED on word/bad.xml");
        assert_eq!(
            mal_warn.severity,
            Severity::Warning,
            "when lowercase document.xml.rels is empty, word/bad.xml must be unreachable (Warning): {:?}",
            lower_empty[0].findings
        );
    }
}
