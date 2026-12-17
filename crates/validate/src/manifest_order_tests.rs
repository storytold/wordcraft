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
    matches!(rule, "CT-DUP-DEFAULT" | "CT-DUP-OVERRIDE")
}

fn withheld_note(name: &str) -> String {
    format!("{WITHHELD}{name}: its reader-retained body was not examined")
}

/// Compare every order to the multiset oracle, including manifest inputs to the merge and
/// effective types. The report goes through the public validator with the test entry limit.
fn assert_manifest_orbit(label: &str, records: Vec<Record>, manifests: &[ManifestRecord], fixed: usize, cap: usize) -> (usize, usize) {
    let mut identities = BTreeMap::<_, Vec<_>>::new();
    for &manifest in manifests {
        identities.entry(manifest.key()).or_default().push(manifest.body());
    }
    let expected_notes: Vec<_> = identities.iter().filter(|(_, bodies)| bodies.len() > 1).map(|(name, _)| withheld_note(name)).collect();
    let mut expected_inputs: Vec<_> =
        identities.iter().filter(|(_, bodies)| bodies.len() == 1).map(|(&name, bodies)| (name, bodies[0].as_str())).collect();
    expected_inputs.sort_by_key(|(name, _)| manifest_key(name));
    let expected_findings: Vec<_> = [
        (crate::CT_DUP_DEFAULT, DEFAULT_DAT, "[Content_Types].xml declares two Default entries for extension dat"),
        (crate::CT_DUP_OVERRIDE, OVERRIDE_DAT, "[Content_Types].xml declares two Override entries for part word/q.dat"),
    ]
    .into_iter()
    .filter(|(_, declaration, _)| expected_inputs.iter().any(|(_, body)| body.matches(declaration).count() == 2))
    .collect();

    let limits = crate::Limits { entries: cap, ..crate::Limits::default() };
    let orbit = ManifestOrbit::new(&records);
    let mut bytes = orbit.bytes.clone();
    let mut order: Vec<_> = (0..records.len() - fixed).collect();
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
                note.strip_prefix(WITHHELD)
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
        let inputs: Vec<_> = diagnostic_entries(&package)
            .filter(|entry| entry.name.eq_ignore_ascii_case(MANIFEST_A))
            .filter_map(|entry| entry.decoded.as_deref().map(|body| (reader_key(&entry.name, entry.leading_slashes), body)))
            .collect();
        assert_eq!(
            inputs.iter().map(|(name, body)| (name.as_str(), *body)).collect::<Vec<_>>(),
            expected_inputs,
            "{label} {order:?}: merge input identity/body"
        );
        let content_types = &package.content_types;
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
    assert_eq!(orders, (1..=records.len() - fixed).product::<usize>(), "{label}");
    eprintln!("{label}: {} records, {orders} orders, {pad_duplicates} with the pad1/ duplicate finding", records.len());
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
        let records = manifests.iter().map(|m| m.record()).chain(pads.iter().map(|p| Record::new(p, 0, b""))).collect();
        let (orders, pad_duplicates) = assert_manifest_orbit(label, records, manifests, 0, 4);
        if label == "padding straddles cap" {
            assert!((1..orders).contains(&pad_duplicates), "PKG-DUP-ENTRY must still change when the padding repeat crosses the cap");
        }
    }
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
        ("R3 control with padded pad2 / T2", 20_000, None, &[None, None, Some(BDup), None], &["pad1/", "pad2/", "", "pad2/"]),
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
        assert_manifest_orbit(label, records, &manifests, fixed, 20_000);
    }
}
