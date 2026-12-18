// Original package declarations and synthetic ZIP records. The ZIP reader supplies the
// retained-body oracle independently of the validator's directory inspection.
const MANIFEST_A: &str = "[Content_Types].xml";
const MANIFEST_B: &str = "[content_types].xml";
const SLASH_B: &str = "/[content_types].xml";
const WITHHELD: &str = "exact-duplicate case-colliding record for ";
const XML: &str = "application/xml";
const DEFAULT_DAT: &str = r#"<Default Extension="dat" ContentType="application/xml"/>"#;
const OVERRIDE_DAT: &str = r#"<Override PartName="/word/q.dat" ContentType="application/xml"/>"#;

#[derive(Clone, Copy)]
enum ManifestRecord {
    A,
    BClean,
    BDup,
    BDup2,
    Slash,
    Unicode,
}

impl ManifestRecord {
    fn key(self) -> &'static str {
        match self {
            Self::A => MANIFEST_A,
            Self::Slash => SLASH_B,
            _ => MANIFEST_B,
        }
    }

    fn body(self) -> String {
        let declarations = match self {
            Self::A | Self::Slash => DEFAULT_DAT.to_string(),
            Self::BDup => DEFAULT_DAT.repeat(2),
            Self::BDup2 | Self::Unicode => OVERRIDE_DAT.repeat(2),
            Self::BClean => String::new(),
        };
        format!(r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">{declarations}</Types>"#)
    }

    fn record(self) -> Record {
        let body = self.body();
        match self {
            Self::Unicode => Record::new("unicode-alias.xml", 0x800, body).unicode(1, b"unicode-alias.xml", MANIFEST_B.as_bytes()),
            _ => Record::new(self.key(), 0, body),
        }
    }
}

/// Equalize central records with comment padding so a permutation only moves whole
/// fixed-width records. Even identical names and bodies have distinct local offsets.
struct ManifestOrbit {
    bytes: Vec<u8>,
    start: usize,
    width: usize,
}

impl ManifestOrbit {
    fn new(records: &[Record]) -> Self {
        let bytes = build(records);
        let footer = bytes.len() - 22;
        let start = u32_at(&bytes, footer + 16).unwrap() as usize;
        let mut offset = start;
        let mut ranges = Vec::with_capacity(records.len());
        for _ in records {
            let central = central_record(&bytes, offset).unwrap();
            ranges.push(offset..central.next);
            offset = central.next;
        }
        assert_eq!(offset, footer);
        let width = ranges.iter().map(|range| range.len()).max().unwrap();
        let mut padded = bytes[..start].to_vec();
        for range in ranges {
            let padding = width - range.len();
            let position = padded.len();
            padded.extend_from_slice(&bytes[range]);
            padded[position + 32..position + 34].copy_from_slice(&u16::try_from(padding).unwrap().to_le_bytes());
            padded.resize(position + width, b' ');
        }
        padded.extend_from_slice(&bytes[footer..]);
        let footer = padded.len() - 22;
        padded[footer + 12..footer + 16].copy_from_slice(&u32::try_from(width * records.len()).unwrap().to_le_bytes());
        Self { bytes: padded, start, width }
    }

    fn permute(&self, fixed: usize, order: &[usize], bytes: &mut [u8]) {
        for (position, &index) in order.iter().enumerate() {
            let target = self.start + self.width * (fixed + position);
            let source = self.start + self.width * (fixed + index);
            bytes[target..target + self.width].copy_from_slice(&self.bytes[source..source + self.width]);
        }
    }
}

fn next_order(order: &mut [usize]) -> bool {
    let Some(pivot) = order.windows(2).rposition(|pair| pair[0] < pair[1]) else { return false };
    let successor = order.iter().rposition(|&index| index > order[pivot]).unwrap();
    order.swap(pivot, successor);
    order[pivot + 1..].reverse();
    true
}

fn ct_dup_rule(rule: &str) -> bool {
    rule.starts_with("CT-DUP-")
}

fn withheld_note(name: &str) -> String {
    format!("{WITHHELD}{name}: its reader-retained body was not examined")
}

/// Compare every order to the multiset oracle, including manifest inputs to the merge and
/// effective types. The report goes through the public validator with the test entry limit.
fn assert_manifest_orbit(label: &str, orbit: &ManifestOrbit, manifests: &[ManifestRecord], fixed: usize, cap: usize) -> (usize, usize) {
    let record_count = (orbit.bytes.len() - orbit.start - 22) / orbit.width;
    let mut identities = BTreeMap::<_, Vec<_>>::new();
    for &manifest in manifests {
        identities.entry(manifest.key()).or_default().push(manifest.body());
    }
    let expected_notes: Vec<_> = identities.iter().filter(|(_, bodies)| bodies.len() > 1).map(|(name, _)| withheld_note(name)).collect();
    let mut expected_inputs: Vec<_> =
        identities.iter().filter(|(_, bodies)| bodies.len() == 1).map(|(&name, bodies)| (name, bodies[0].as_str())).collect();
    expected_inputs.sort_by_key(|(name, _)| reader_name_key(name));
    let expected_findings: Vec<_> = [
        (crate::CT_DUP_DEFAULT, DEFAULT_DAT, "[Content_Types].xml declares two Default entries for extension dat"),
        (crate::CT_DUP_OVERRIDE, OVERRIDE_DAT, "[Content_Types].xml declares two Override entries for part word/q.dat"),
    ]
    .into_iter()
    .filter(|(_, declaration, _)| expected_inputs.iter().any(|(_, body)| body.matches(declaration).count() == 2))
    .collect();

    let limits = crate::Limits { entries: cap, ..crate::Limits::default() };
    let mut bytes = orbit.bytes.clone();
    let mut order: Vec<_> = (0..record_count - fixed).collect();
    let mut baseline = None;
    let mut orders = 0;
    let mut pad_duplicates = 0;
    loop {
        orbit.permute(fixed, &order, &mut bytes);
        let mut zip = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
        let mut retained = BTreeMap::new();
        for (&name, possible) in &identities {
            let mut body = String::new();
            zip.by_name(name).unwrap().read_to_string(&mut body).unwrap();
            assert!(possible.contains(&body), "{label} {order:?}: unexpected zip reader body for {name}");
            retained.insert(name, body);
        }

        let report = crate::validate_bytes_limited(&bytes, limits);
        let findings: Vec<_> = report.findings.iter().filter(|finding| ct_dup_rule(finding.rule)).collect();
        let credit: Vec<_> = report.checks_run.iter().copied().filter(|rule| ct_dup_rule(rule)).collect();
        let notes: Vec<_> = report
            .coverage_notes
            .iter()
            .filter(|note| {
                note.as_str() == COUNT_FAILED || note.strip_prefix(WITHHELD)
                    .and_then(|rest| rest.strip_suffix(": its reader-retained body was not examined"))
                    .is_some_and(|name| name.trim_start_matches('/').eq_ignore_ascii_case(MANIFEST_A))
            })
            .collect();
        let want_findings: Vec<_> = expected_findings.iter().map(|(spec, _, message)| (spec.id(), *message)).collect();
        assert_eq!(
            findings.iter().map(|finding| (finding.rule, finding.message.as_str())).collect::<Vec<_>>(),
            want_findings,
            "{label} {order:?}"
        );
        assert_eq!(credit, want_findings.iter().map(|(rule, _)| *rule).collect::<Vec<_>>(), "{label} {order:?}");
        assert_eq!(notes, expected_notes.iter().collect::<Vec<_>>(), "{label} {order:?}");
        for (finding, (spec, declaration, _)) in findings.iter().zip(&expected_findings) {
            assert_eq!((finding.part.as_deref(), finding.severity, finding.evidence), (Some(MANIFEST_A), spec.severity(), spec.evidence()));
            assert!(
                expected_inputs.iter().any(|(key, _)| retained[key].matches(declaration).count() == 2),
                "{label} {order:?}: {} is missing from every unique retained body",
                finding.rule
            );
        }

        let package = load(&bytes, &mut Acc::with_limits(limits)).unwrap();
        let inputs: Vec<_> = collided_manifest_entries(&package.entries)
            .into_iter()
            .filter_map(|entry| entry.decoded.as_deref().map(|body| (reader_key(&entry.name, entry.leading_slashes), body)))
            .collect();
        assert_eq!(
            inputs.iter().map(|(name, body)| (name.as_str(), *body)).collect::<Vec<_>>(),
            expected_inputs,
            "{label} {order:?}: merge input identity/body"
        );
        let content_types = package.manifest_content_types();
        let datatype = (zip.len() <= cap
            && expected_inputs.len() == identities.len()
            && expected_inputs.iter().all(|(_, body)| body.contains(DEFAULT_DAT)))
        .then_some(XML);
        assert_eq!(content_types.of("probe.dat"), datatype, "{label} {order:?}: effective content type");
        let projection = serde_json::to_vec(&(
            findings,
            credit,
            notes,
            inputs,
            content_types.incomplete,
            content_types.defaults.iter().collect::<BTreeMap<_, _>>(),
            content_types.overrides.iter().collect::<BTreeMap<_, _>>(),
            content_types.unanimous_defaults.iter().collect::<BTreeMap<_, _>>(),
        ))
        .unwrap();
        assert_eq!(&projection, baseline.get_or_insert(projection.clone()), "{label} {order:?}: report projection");
        pad_duplicates += usize::from(report.findings.iter().any(|finding| finding.rule == "PKG-DUP-ENTRY" && finding.message.contains("pad1/")));
        orders += 1;
        if !next_order(&mut order) {
            break;
        }
    }
    assert_eq!(orders, (1..=record_count - fixed).product::<usize>(), "{label}");
    eprintln!("{label}: {record_count} records, {orders} orders, {pad_duplicates} with the pad1/ duplicate finding");
    (orders, pad_duplicates)
}

#[test]
fn collided_manifest_exact_multiplicity_small_orbits() {
    use ManifestRecord::{A, BClean, BDup, BDup2, Slash, Unicode};
    let cases = [
        ("within cap", &[A, BDup][..], &["pad1/", "pad1/"][..]),
        ("padding straddles cap", &[A, BDup], &["pad1/", "pad1/", "pad2/"]),
        ("three copies of padding", &[A, BClean, BDup], &["pad1/", "pad1/", "pad1/"]),
        ("Unicode alias repeats B", &[A, BDup, Unicode, Slash], &["pad1/", "pad2/"]),
        ("Unicode alias alone supplies B", &[A, Unicode], &["pad1/", "pad1/", "pad2/"]),
        ("reader prefix excludes a manifest", &[A, BDup2, Slash], &["pad1/", "pad1/", "pad1/", "pad2/", "pad3/"]),
    ];
    for (label, manifests, pads) in cases {
        let records: Vec<_> = manifests.iter().map(|m| m.record()).chain(pads.iter().map(|p| Record::new(p, 0, b""))).collect();
        let (orders, pad_duplicates) = assert_manifest_orbit(label, &ManifestOrbit::new(&records), manifests, 0, 4);
        if label == "padding straddles cap" {
            assert!((1..orders).contains(&pad_duplicates), "PKG-DUP-ENTRY must still change when the padding repeat crosses the cap");
        }
    }
}

#[test]
fn manifest_fix2_repeated_suffix_keeps_prefix_defaults_out_of_the_merge() {
    use ManifestRecord::{A, BClean, BDup};
    let manifests = [A, BClean, BDup];
    let records: Vec<_> = manifests.iter().map(|m| m.record()).chain(["pad1/", "pad2/", "pad3/"].map(|p| Record::new(p, 0, b""))).collect();
    assert_manifest_orbit("repeated suffix keeps prefix defaults out of the merge", &ManifestOrbit::new(&records), &manifests, 0, 4);
}

#[test]
fn manifest_fix2_repeated_suffix_keeps_prefix_overrides_out_of_the_merge() {
    use ManifestRecord::{A, BDup2, Slash};
    let manifests = [A, A, BDup2, Slash];
    let records: Vec<_> = manifests.iter().map(|m| m.record()).chain(["pad1/", "pad2/"].map(|p| Record::new(p, 0, b""))).collect();
    assert_manifest_orbit("repeated suffix keeps prefix overrides out of the merge", &ManifestOrbit::new(&records), &manifests, 0, 4);
}

#[test]
fn collided_manifest_exact_multiplicity_real_cap_tails() {
    use ManifestRecord::{A, BClean, BDup};
    let cases = [
        ("R1-1", 20_000, Some(BClean), &[Some(BClean), Some(BDup)][..], &["", ""][..]),
        ("R2-I/II", 19_999, None, &[None, Some(BDup), None], &["pad0/", "", "new0/"]),
        ("R2 fixed-B variant", 19_999, None, &[None, None, Some(BDup)], &["pad0/", "new0/", ""]),
        ("R3-I and R3-II", 19_999, None, &[None, None, Some(BDup), None, None], &["pad0/", "pad1/", "", "new0/", "new0/"]),
        ("R3 forced first appearance", 20_000, None, &[None, Some(BDup), None], &["new0/", "", "new0/"]),
        ("R3 control with repeated B / T1", 20_000, None, &[None, Some(BClean), Some(BDup), None], &["pad1/", "", "", "pad2/"]),
        ("R1 no repeats", 19_999, None, &[None, Some(BDup), None], &["new0/", "", "new1/"]),
    ];
    for (label, fixed, prefix_twin, tail, pads) in cases {
        let mut records = vec![
            A.record(),
            Record::new("_rels/.rels", 0, br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#),
            Record::new("word/document.xml", 0, br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body/></w:document>"#),
        ];
        let mut manifests = vec![A];
        if let Some(twin) = prefix_twin {
            records.push(twin.record());
            manifests.push(twin);
        }
        let no_repeats = label == "R1 no repeats";
        let fixed_repeats = if no_repeats || prefix_twin.is_some() { 0 } else { fixed - 19_998 };
        let distinct = fixed - records.len() - fixed_repeats;
        records.extend((0..distinct).map(|i| Record::new(format!("pad{i}/"), 0, b"")));
        records.extend((0..fixed_repeats).map(|_| Record::new("pad0/", 0, b"")));
        for (&manifest, pad) in tail.iter().zip(pads) {
            if let Some(manifest) = manifest {
                records.push(manifest.record());
                manifests.push(manifest);
            } else {
                records.push(Record::new(pad, 0, b""));
            }
        }
        let orbit = ManifestOrbit::new(&records);
        assert_manifest_orbit(label, &orbit, &manifests, fixed, 20_000);
        if label == "R3 control with repeated B / T1" {
            let pad2 = records[..fixed].iter().position(|record| record.name == b"pad2/").unwrap();
            let source = orbit.start + orbit.width * pad2;
            let target = orbit.start + orbit.width * (fixed + 1);
            let mut t2 = ManifestOrbit { bytes: orbit.bytes.clone(), ..orbit };
            // Replace only the central record in slot two. Its padded prefix counterpart
            // already refers to the local pad2/ header, so no local bytes or offsets move.
            t2.bytes.copy_within(source..source + orbit.width, target);
            assert_retained_witness_pair(&orbit.bytes, &t2.bytes, fixed);
            assert_manifest_orbit("R3 control with padded pad2 / T2", &t2, &[A, BDup], fixed, 20_000);
        }
    }
}

/// The unpermuted T1 and T2 rows have the same bounded observations. The
/// exact count must distinguish a change hidden by the reader's last survivor.
fn assert_retained_witness_pair(t1: &[u8], t2: &[u8], cap: usize) {
    let mut t1_zip = zip::ZipArchive::new(Cursor::new(t1)).unwrap();
    let mut t2_zip = zip::ZipArchive::new(Cursor::new(t2)).unwrap();
    let t1_dir = central_directory(t1, cap, &find_eocd(t1).unwrap()).unwrap();
    let t2_dir = central_directory(t2, cap, &find_eocd(t2).unwrap()).unwrap();
    assert_eq!(t1_dir.start, t2_dir.start);
    assert_eq!(t1_zip.central_directory_start(), t2_zip.central_directory_start());
    assert_eq!(t1_dir.examined_end, t2_dir.examined_end);
    assert_eq!(t1_dir.total, t2_dir.total);
    assert_eq!(t1[..t1_dir.examined_end], t2[..t2_dir.examined_end]);
    assert!(t1_zip.file_names().eq(t2_zip.file_names()));
    for i in 0..t1_zip.len() {
        let left = t1_zip.by_index_raw(i).unwrap();
        let right = t2_zip.by_index_raw(i).unwrap();
        assert_eq!(left.name(), right.name());
        assert_eq!((left.header_start(), left.data_start(), left.central_header_start()), (right.header_start(), right.data_start(), right.central_header_start()));
    }
}

const MANIFEST_ENTRY_CAP: usize = 20_000;
const COUNT_FAILED: &str = "case-colliding [Content_Types].xml records could not be counted; their bodies were not examined";

fn assert_dat_duplicate(report: &crate::Report, expected: bool) {
    assert_eq!(
        report.findings.iter().filter(|finding| finding.rule == "CT-DUP-DEFAULT").map(|finding| finding.message.as_str()).collect::<Vec<_>>(),
        if expected { vec!["[Content_Types].xml declares two Default entries for extension dat"] } else { vec![] },
    );
    assert_eq!(report.checks_run.contains(&"CT-DUP-DEFAULT"), expected);
}

fn clean_manifest_variants(count: usize) -> Vec<Record> {
    // Enumerate the 15 letter positions in byte order. The all-lowercase B sorts last.
    (0..count)
        .map(|mask| {
            let mut letter = 15;
            let name: Vec<_> = MANIFEST_B
                .bytes()
                .map(|byte| {
                    if !byte.is_ascii_alphabetic() {
                        return byte;
                    }
                    letter -= 1;
                    if mask & (1 << letter) == 0 { byte.to_ascii_uppercase() } else { byte }
                })
                .collect();
            Record::new(name, 0, ManifestRecord::BClean.body())
        })
        .collect()
}

#[test]
fn manifest_fix1_last_sorted_unique_manifest_survives_body_cap() {
    // B is the all-lowercase variant. In the larger archive every spelling appears.
    for count in [MANIFEST_ENTRY_CAP, (1 << 15) - 1] {
        let mut records = vec![ManifestRecord::BDup.record()];
        records.extend(clean_manifest_variants(count));
        let orbit = ManifestOrbit::new(&records);
        let mut bytes = orbit.bytes.clone();
        let mut order: Vec<_> = (0..records.len()).collect();
        for _ in 0..2 {
            orbit.permute(0, &order, &mut bytes);
            let report = crate::validate_bytes(&bytes);
            assert_dat_duplicate(&report, true);
            let omitted = records.len() - MANIFEST_ENTRY_CAP;
            assert!(report.coverage_notes.iter().any(|note| {
                note.contains("unique case-colliding [Content_Types].xml") && note.ends_with(&format!("({omitted} total)"))
            }));
            order.swap(0, records.len() - 1);
        }
    }
}

#[test]
fn manifest_fix1_repeated_keys_spend_no_manifest_body_slots() {
    let mut records = vec![ManifestRecord::BDup.record()];
    records.extend(clean_manifest_variants(MANIFEST_ENTRY_CAP));
    records.extend(clean_manifest_variants(MANIFEST_ENTRY_CAP));
    let report = crate::validate_bytes(&build(&records));
    assert_dat_duplicate(&report, true);
}

#[test]
fn manifest_fix1_repeated_key_outside_body_cap_has_exact_note() {
    let mut records = vec![ManifestRecord::BDup.record()];
    records.extend(clean_manifest_variants(MANIFEST_ENTRY_CAP));
    records.push(ManifestRecord::BClean.record());
    let report = crate::validate_bytes(&build(&records));
    assert_dat_duplicate(&report, false);
    assert!(report.coverage_notes.contains(&withheld_note(MANIFEST_B)));
}

fn short_manifest_extra_orders(repeated: bool) -> [crate::Report; 2] {
    let mut records = vec![ManifestRecord::A.record(), ManifestRecord::BDup.record()];
    if repeated {
        records.push(ManifestRecord::BClean.record());
    }
    records.extend((records.len()..MANIFEST_ENTRY_CAP).map(|_| Record::new("pad/", 0, b"")));
    let mut odd = Record::new("odd/", 0, b"");
    odd.extra.push(0x58);
    records.push(odd);
    let orbit = ManifestOrbit::new(&records);
    let mut bytes = orbit.bytes.clone();
    [[0, 1], [1, 0]].map(|order| {
        orbit.permute(MANIFEST_ENTRY_CAP - 1, &order, &mut bytes);
        let zip = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
        assert!(zip.file_names().any(|name| name == "odd/"));
        crate::validate_bytes(&bytes)
    })
}

#[test]
fn manifest_fix1_short_extra_in_prefix_or_suffix_keeps_unique_evidence() {
    for report in short_manifest_extra_orders(false) {
        assert_dat_duplicate(&report, true);
        assert!(!report.coverage_notes.iter().any(|note| note == COUNT_FAILED));
    }
}

#[test]
fn manifest_fix1_short_extra_keeps_the_known_prefix_repeat_note() {
    for report in short_manifest_extra_orders(true) {
        assert_dat_duplicate(&report, false);
        assert!(report.coverage_notes.contains(&withheld_note(MANIFEST_B)));
        assert!(!report.coverage_notes.iter().any(|note| note == COUNT_FAILED));
    }
}

#[test]
fn manifest_fix1_short_extra_keeps_earlier_unicode_path_replacement() {
    let mut alias = ManifestRecord::Unicode.record();
    alias.extra.push(0x58);
    let records = [Record::new(MANIFEST_A, 0, ManifestRecord::BClean.body()), Record::new("pad/", 0, b""), alias];
    let orbit = ManifestOrbit::new(&records);
    let limits = crate::Limits { entries: 2, ..crate::Limits::default() };
    for order in [[0, 1, 2], [0, 2, 1]] {
        let mut bytes = orbit.bytes.clone();
        orbit.permute(0, &order, &mut bytes);
        let report = crate::validate_bytes_limited(&bytes, limits);
        assert!(report.checks_run.contains(&"CT-DUP-OVERRIDE"));
        assert!(report.findings.iter().any(|finding| finding.rule == "CT-DUP-OVERRIDE" && finding.message.ends_with("word/q.dat")));
        assert!(!report.coverage_notes.iter().any(|note| note == COUNT_FAILED));
    }
}

fn manifest_after_prefix(second: Record, last: &str, repeated: bool) -> crate::Report {
    let mut records = vec![Record::new(MANIFEST_A, 0, ManifestRecord::BClean.body()), second];
    records.extend((0..MANIFEST_ENTRY_CAP - 3).map(|i| Record::new(format!("p{i}/"), 0, b"")));
    records.push(Record::new(last, 0, b"<x></y>"));
    records.push(ManifestRecord::BDup.record());
    if repeated {
        records.push(ManifestRecord::BClean.record());
    }
    crate::validate_bytes(&build(&records))
}

#[test]
fn manifest_fix1_withheld_suffix_preserves_last_prefix_relationships_check() {
    let report = manifest_after_prefix(Record::new("[CONTENT_TYPES].XML", 0, ManifestRecord::BClean.body()), "test.rels", true);
    assert!(report.findings.iter().any(|finding| finding.rule == "XML-MALFORMED" && finding.part.as_deref() == Some("test.rels")));
    assert_dat_duplicate(&report, false);
    assert!(report.coverage_notes.contains(&withheld_note(MANIFEST_B)));
}

#[test]
fn manifest_fix1_withheld_suffix_preserves_last_prefix_typing_and_xml_checks() {
    let rels = Record::new(
        "_rels/.rels",
        0,
        br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="r1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="broken.xml"/></Relationships>"#,
    );
    let report = manifest_after_prefix(rels, "broken.xml", true);
    assert_eq!(report.verdict, crate::Verdict::Fail);
    for rule in ["CT-UNDECLARED", "XML-MALFORMED"] {
        assert!(report.findings.iter().any(|finding| finding.rule == rule && finding.part.as_deref() == Some("broken.xml")), "{rule}");
    }
    assert_dat_duplicate(&report, false);
    assert!(report.coverage_notes.contains(&withheld_note(MANIFEST_B)));
}

#[test]
fn manifest_fix1_unique_suffix_displacement_has_accurate_coverage() {
    let report = manifest_after_prefix(Record::new("[CONTENT_TYPES].XML", 0, ManifestRecord::BClean.body()), "test.rels", false);
    assert_dat_duplicate(&report, true);
    assert!(report.coverage_notes.iter().any(|note| note.contains("The 20000-entry body budget selected manifest bodies beyond the reader prefix (1 total)")
        && note.contains("displaced other prefix entries (1 total)")));
    assert!(!report.coverage_notes.iter().any(|note| note.contains("only the first 20000 were examined")));
}

#[test]
fn manifest_fix2_repeated_twin_crosses_the_body_cap() {
    let a = ManifestRecord::A.body().replace(
        DEFAULT_DAT,
        &format!(
            r#"<Default Extension="doc" ContentType="{MAIN_CONTENT_TYPE}"/><Override PartName="/probe.dat" ContentType="{XML}"/>{DEFAULT_DAT}{DEFAULT_DAT}"#
        ),
    );
    let mut records = vec![Record::new(MANIFEST_A, 0, &a), Record::new("one.doc", 0, b"<x/>"), Record::new("two.doc", 0, b"<x/>")];
    records.extend((0..MANIFEST_ENTRY_CAP - 4).map(|i| Record::new(format!("p{i:05}/"), 0, b"")));
    records.push(Record::new("xxxxxxxxxxxxxxxxxx/", 0, b""));
    records.extend([ManifestRecord::BClean.record(), ManifestRecord::BDup.record()]);
    let orbit = ManifestOrbit::new(&records);
    let mut bytes = orbit.bytes.clone();
    let limits = crate::Limits::default();
    let observations = [[0, 1, 2], [1, 0, 2]].map(|order| {
        orbit.permute(MANIFEST_ENTRY_CAP - 1, &order, &mut bytes);
        let mut acc = Acc::with_limits(limits);
        let pkg = load(&bytes, &mut acc).expect("directory accepted");
        assert!(pkg.entries_truncated && pkg.directory_truncated);
        let decoded: Vec<_> = pkg.entries.iter().filter(|entry| entry.name.eq_ignore_ascii_case(MANIFEST_A)).filter_map(|entry| entry.decoded.as_deref()).collect();
        assert_eq!(decoded, [a.as_str()]);
        let report = crate::validate_bytes(&bytes);
        assert_dat_duplicate(&report, true);
        assert!(report.coverage_notes.contains(&withheld_note(MANIFEST_B)));
        (
            pkg.manifest_content_types().of("probe.dat").map(str::to_string),
            report.findings.iter().filter(|finding| finding.rule == "CT-DUP-MAIN").count(),
            report.checks_run.contains(&"CT-DUP-MAIN"),
        )
    });
    assert_eq!(observations[0], observations[1]);
    assert_eq!(observations[0], (None, 0, false));
}

#[test]
fn manifest_fix2_suffix_selection_counts_an_omitted_prefix_manifest() {
    let mut records = clean_manifest_variants(MANIFEST_ENTRY_CAP);
    let zzz = ManifestRecord::BDup.body().replace("dat", "zzz");
    records.last_mut().unwrap().body = zzz.into_bytes();
    let control = crate::validate_bytes(&build(&records));
    assert!(control.findings.iter().any(|f| f.rule == "CT-DUP-DEFAULT" && f.message.ends_with("extension zzz")));

    records.push(ManifestRecord::BDup.record());
    let report = crate::validate_bytes(&build(&records));
    assert_dat_duplicate(&report, true);
    assert!(report.coverage_notes.iter().any(|note| note.contains("omitted unique case-colliding [Content_Types].xml bodies (1 total)")));
    let entry_limit = report.coverage_notes.iter().find(|note| note.contains("selected manifest bodies beyond the reader prefix (1 total)"));
    assert!(entry_limit.is_some_and(|note| note.contains("displaced other prefix entries (1 total)")), "{entry_limit:?}");
}

#[test]
fn manifest_fix2_interrupted_count_blocks_all_body_reads() {
    let bytes = build(&[ManifestRecord::A.record(), ManifestRecord::BClean.record(), ManifestRecord::BDup.record(), Record::new("pad/", 0, b"")]);
    let zip = zip::ZipArchive::new(Cursor::new(bytes.as_slice())).unwrap();
    let footer = find_eocd(&bytes).unwrap();
    let dir = central_directory(&bytes, 3, &footer).unwrap();
    let interrupted = &bytes[..dir.examined_end + 3];
    for cap in [2, 3] {
        let dir = central_directory(&bytes, cap, &footer).unwrap();
        let counts = collided_manifest_counts(interrupted, &dir, &zip).unwrap();
        assert!(!counts.complete);
        assert_eq!(counts.by_index[&0], 1);
        assert_eq!(counts.by_index[&1], 2);
        assert_eq!(counts.body_is_unique(0), Some(false));
        assert_eq!(counts.body_is_unique(1), Some(false));

        let mut schedule = build_read_schedule(&zip, 2, &HashSet::new());
        let mut acc = Acc::with_limits(crate::Limits::default());
        schedule_collided_manifests(&zip, &counts, &mut schedule, &mut acc);
        assert_eq!(schedule, [0, 1]); // Both prefix identities remain as blank entries.
        let report = acc.finish();
        assert!(report.coverage_notes.contains(&withheld_note(MANIFEST_B)));
        assert!(report.coverage_notes.iter().any(|note| note == COUNT_FAILED));
    }
}
