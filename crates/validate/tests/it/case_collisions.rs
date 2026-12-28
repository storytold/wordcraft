//! Case-colliding ZIP entries must yield deterministic, entry-order-independent reports.
//!
//! Slice S1 tests cover sorted-read determinism, first-wins target alignment for `%20`/literal
//! space twins, exact-duplicate blanking inside a case group, slash-alias preservation outside a
//! case group, and index-free unreadable-entry notes in colliding archives.

use crate::common::*;
use wordcraft_validate::{Evidence, Report, Severity, Verdict, validate_bytes};

struct Record {
    name: Vec<u8>,
    flags: u16,
    extra: Vec<u8>,
    body: Vec<u8>,
}

impl Record {
    fn new(name: impl AsRef<[u8]>, flags: u16, body: impl AsRef<[u8]>) -> Self {
        Self { name: name.as_ref().to_vec(), flags, extra: Vec::new(), body: body.as_ref().to_vec() }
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
        central.extend(0x0201_4b50u32.to_le_bytes());
        for value in [20u16, 20, r.flags, 0, 0, 0] {
            central.extend(value.to_le_bytes());
        }
        for value in [crc, size, size] {
            central.extend(value.to_le_bytes());
        }
        for value in [n, e, 0, 0, 0] {
            central.extend(value.to_le_bytes());
        }
        central.extend(0u32.to_le_bytes());
        central.extend(offset.to_le_bytes());
        central.extend(&r.name);
        central.extend(&r.extra);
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

/// S1: exact duplicates inside a case-colliding group are treated as unavailable so the ZIP
/// reader's last-copy survivor cannot leak order-dependent `NOTE-DUP` or `XML-MALFORMED` findings
/// across any of the 6 central-directory permutations.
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

    let file_reports =
        validate_cd_permutations(&base, &[("word/a.bin", b"a".to_vec()), ("word/A.bin", b"b".to_vec()), ("word/A.bin", b"c".to_vec())]);
    assert_eq!(file_reports.len(), 6);
    assert_all_permutations_invariant(&file_reports, "duplicated file case twin control");
    assert!(
        file_reports[0].findings.iter().any(|f| f.rule == "CT-UNDECLARED" && f.part.as_deref() == Some("word/A.bin")),
        "duplicated non-directory twin must remain registered as a file part: {:?}",
        file_reports[0].findings
    );
}

/// S1 (M1): a stored nested ZIP inside a case-colliding archive must not clear the outer EOCD
/// dispute based on which record sits last in the central directory or local stream, while
/// non-colliding archives preserve the exact `round23` central-and-physically-last clearance rule.
#[test]
fn stored_nested_zip_with_case_twins_is_order_independent() {
    let mut base = Doc::minimal();
    base.set("[Content_Types].xml", content_types_xml(&[("bin", "application/octet-stream")], &[]));
    let inner_zip = build_with_cd_order(&[Record::new("inside", 0, b"x")], &[0]);

    let assert_disputed_incomplete = |r: &Report, label: &str| {
        assert_eq!(r.verdict, Verdict::Incomplete, "{label}: expected Incomplete: {r:?}");
        assert!(r.findings.is_empty(), "{label}: disputed directory must not emit findings: {:?}", r.findings);
        assert_eq!(r.checks_run.len(), 1, "{label}: expected only PKG-NOT-ZIP check: {:?}", r.checks_run);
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
    };

    // 1. Astra M1 reproduction: fixed local headers/payloads, swap only the last two CD records.
    {
        let mut records: Vec<Record> = base.entries.iter().map(|(n, b)| Record::new(n.as_str(), 0, b)).collect();
        records.push(Record::new("word/a.bin", 0, b"a"));
        records.push(Record::new("word/A.bin", 0, &inner_zip));
        let cd_a_last = build_with_cd_order(&records, &[0, 1, 2, 3, 4, 5]);
        let cd_lower_last = build_with_cd_order(&records, &[0, 1, 2, 3, 5, 4]);
        for (label, bytes) in [("CD tail [a.bin, A.bin]", &cd_a_last), ("CD tail [A.bin, a.bin]", &cd_lower_last)] {
            let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes.as_slice())).unwrap();
            assert_eq!(archive.len(), 6, "{label}: zip reader must see all 6 entries");
            for i in 0..archive.len() {
                let mut f = archive.by_index(i).unwrap();
                let mut buf = Vec::new();
                std::io::Read::read_to_end(&mut f, &mut buf).unwrap();
            }
        }
        let r_a_last = validate_bytes(&cd_a_last);
        let r_lower_last = validate_bytes(&cd_lower_last);
        assert_reports_identical(&r_a_last, &r_lower_last, "M1 swapped case-twin CD tail with stored nested ZIP");
        assert_disputed_incomplete(&r_a_last, "M1 CD tail [a.bin, A.bin]");
    }

    // 2. Ordinary-bytes control of identical length: both CD orders Fail with only PKG-CASE-COLLISION.
    {
        let plain = vec![b'z'; inner_zip.len()];
        let reports = validate_cd_permutations(&base, &[("word/a.bin", b"a".to_vec()), ("word/A.bin", plain)]);
        assert_all_permutations_invariant(&reports, "M1 ordinary-bytes control");
        assert_eq!(reports[0].findings.len(), 1, "expected only PKG-CASE-COLLISION: {:?}", reports[0].findings);
        assert_eq!(reports[0].checks_run.len(), 58, "{:?}", reports[0].checks_run);
    }

    // 3. Swapping BOTH local headers and central records of the case twins stays order-independent.
    {
        let mut fwd_records: Vec<Record> = base.entries.iter().map(|(n, b)| Record::new(n.as_str(), 0, b)).collect();
        fwd_records.push(Record::new("word/a.bin", 0, b"a"));
        fwd_records.push(Record::new("word/A.bin", 0, &inner_zip));
        let mut rev_records: Vec<Record> = base.entries.iter().map(|(n, b)| Record::new(n.as_str(), 0, b)).collect();
        rev_records.push(Record::new("word/A.bin", 0, &inner_zip));
        rev_records.push(Record::new("word/a.bin", 0, b"a"));
        let r_fwd = validate_bytes(&build_with_cd_order(&fwd_records, &[0, 1, 2, 3, 4, 5]));
        let r_rev = validate_bytes(&build_with_cd_order(&rev_records, &[0, 1, 2, 3, 4, 5]));
        assert_reports_identical(&r_fwd, &r_rev, "M1 full local+CD swap with stored nested ZIP");
        assert_disputed_incomplete(&r_fwd, "M1 full local+CD swap");
    }

    // 4. Unrelated stored nested ZIP alongside case twins: all 6 CD permutations stay identical.
    {
        let reports = validate_cd_permutations(
            &base,
            &[("word/a.bin", b"a".to_vec()), ("word/A.bin", b"b".to_vec()), ("word/embeddings/pkg.bin", inner_zip.clone())],
        );
        assert_eq!(reports.len(), 6);
        assert_disputed_incomplete(&reports[0], "unrelated nested ZIP with case twins");
        for (idx, other) in reports.iter().enumerate().skip(1) {
            assert_reports_identical(&reports[0], other, &format!("unrelated nested ZIP with case twins (0 vs {idx})"));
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
}
