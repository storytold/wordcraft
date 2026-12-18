//! PKG-CONCATENATED: only a verified archive footer bounds the scan, and an invalid content-types inventory
//! cannot certify a standalone package.
use crate::common::*;
use crate::round20::raw_zip::{self, Record};
use wordcraft_validate::{Report, Verdict, validate_bytes, validate_path};

const NOTE: &str = "could not resolve a candidate boundary";

fn concatenated(report: &Report) -> bool {
    report.findings.iter().any(|f| f.rule == "PKG-CONCATENATED")
}

fn noted(report: &Report) -> bool {
    report.coverage_notes.iter().any(|n| n.contains(NOTE))
}

fn records(doc: Doc) -> Vec<Record> {
    doc.entries.into_iter().map(|(name, body)| Record::new(name, 0, body)).collect()
}

/// The footer record of a built archive: (footer offset, first central record).
fn first_central_record(zip: &[u8]) -> Vec<u8> {
    let footer = zip.len() - 22;
    let start = u32::from_le_bytes(zip[footer + 16..footer + 20].try_into().unwrap()) as usize;
    let name = u16::from_le_bytes(zip[start + 28..start + 30].try_into().unwrap()) as usize;
    zip[start..start + 46 + name].to_vec()
}

#[derive(Clone, Copy)]
enum Fake {
    /// A central header signature followed by zeros.
    Zeroed,
    /// A copy of the real first central record: well formed, but the entries do not tile up to it.
    Copied,
    /// A ZIP64-shaped record: saturated compressed size and no extra field to resolve it.
    Wide,
    /// A ZIP64-shaped record whose extra field resolves, to an offset that holds a different entry.
    WideResolved,
}

const FAKES: [Fake; 4] = [Fake::Zeroed, Fake::Copied, Fake::Wide, Fake::WideResolved];

/// A first archive whose entry data holds an EOCD-like record declaring a `long` comment that
/// ends `tail` bytes before the end of the `rest`-extended file; returns (first archive, whole file).
fn with_fake_footer(fake: Fake, rest: &[u8], tail: i64) -> (Vec<u8>, Vec<u8>) {
    let plain = raw_zip::build(&records(Doc::minimal()));
    let central = match fake {
        Fake::Zeroed => [b"PK\x01\x02".to_vec(), vec![0; 42]].concat(),
        Fake::Copied => first_central_record(&plain),
        Fake::Wide | Fake::WideResolved => {
            let mut record = [b"PK\x01\x02".to_vec(), vec![0; 42]].concat();
            record[20..24].copy_from_slice(&u32::MAX.to_le_bytes());
            record[28..30].copy_from_slice(&1u16.to_le_bytes());
            record.push(b'a');
            if matches!(fake, Fake::WideResolved) {
                record[24..28].copy_from_slice(&u32::MAX.to_le_bytes());
                record[42..46].copy_from_slice(&u32::MAX.to_le_bytes());
                record[30..32].copy_from_slice(&28u16.to_le_bytes());
                record.extend([1, 0, 24, 0]);
                record.extend([0; 24]);
            }
            record
        }
    };
    let make = |start: u32, comment: u16| {
        let mut blob = central.clone();
        blob.extend(*b"PK\x05\x06");
        for value in [0u16, 0, 1, 1] {
            blob.extend(value.to_le_bytes());
        }
        blob.extend((central.len() as u32).to_le_bytes());
        blob.extend(start.to_le_bytes());
        blob.extend(comment.to_le_bytes());
        blob
    };
    let build = |blob: &[u8]| {
        let mut recs = records(Doc::minimal());
        recs.push(Record::new("word/media/blob.bin", 0, blob));
        raw_zip::build(&recs)
    };
    let probe = build(&make(0, 0));
    // The blob is the last entry; its data starts right after its local header's name.
    let name = b"word/media/blob.bin";
    let blob_at = probe.windows(name.len()).position(|w| w == name).unwrap() + name.len();
    let fake_footer = blob_at + central.len();
    let total = (probe.len() + rest.len()) as i64;
    let comment = u16::try_from(total - (fake_footer as i64 + 22) - tail).unwrap();
    let first = build(&make(blob_at as u32, comment));
    assert_eq!(first.len(), probe.len());
    let whole = [first.as_slice(), rest].concat();
    (first, whole)
}

#[test]
fn a_footer_copied_into_entry_data_does_not_hide_a_real_concatenation() {
    let second = Doc::minimal().build();
    for fake in FAKES {
        // The fake comment runs past the real first footer, into the second archive.
        let (_, whole) = with_fake_footer(fake, &second, 5);
        let report = validate_bytes(&whole);
        match fake {
            // A rejected fake hides nothing: the real split is still certified.
            Fake::Zeroed | Fake::WideResolved => {
                assert!(concatenated(&report), "{report:?}");
                assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
            }
            // A fake whose directory parses is not rejected, and its comment
            // holds the real footer: the boundary is unresolved, never
            // silently awarded to either record.
            Fake::Copied | Fake::Wide => {
                assert!(!concatenated(&report), "{report:?}");
                assert!(noted(&report), "{report:?}");
                assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
            }
        }
    }
}

#[test]
fn a_fake_footer_comment_ending_at_the_real_boundary_is_never_silent() {
    let second = Doc::minimal().build();
    for fake in FAKES {
        let (first, whole) = with_fake_footer(fake, &second, second.len() as i64);
        assert_eq!(whole.len(), first.len() + second.len());
        let report = validate_bytes(&whole);
        match fake {
            Fake::Copied | Fake::Wide => {
                assert!(!concatenated(&report), "{report:?}");
                assert!(noted(&report), "{report:?}");
                assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
            }
            Fake::Zeroed | Fake::WideResolved => {
                assert!(concatenated(&report) || noted(&report), "{report:?}");
                assert_ne!(report.verdict, Verdict::Pass, "{report:?}");
            }
        }
    }
}

#[test]
fn a_fake_footer_comment_short_of_the_real_footer_is_never_silent() {
    let second = Doc::minimal().build();
    for fake in FAKES {
        let (first, whole) = with_fake_footer(fake, &second, (second.len() + 40) as i64);
        assert!(whole.len() > first.len());
        let report = validate_bytes(&whole);
        assert!(concatenated(&report) || noted(&report), "{report:?}");
        assert_ne!(report.verdict, Verdict::Pass, "{report:?}");
    }
}

#[test]
fn a_fake_footer_alone_is_not_a_concatenation() {
    for fake in FAKES {
        let (first, _) = with_fake_footer(fake, &[], 0);
        let report = validate_bytes(&first);
        assert!(!concatenated(&report), "{report:?}");
    }
}

fn archive_with_content_types(content_types: &str) -> Vec<u8> {
    let mut doc = Doc::minimal();
    doc.set("[Content_Types].xml", content_types);
    doc.build()
}

fn valid_content_types() -> String {
    String::from_utf8(content_types_xml(&[], &[])).unwrap()
}

#[test]
fn an_invalid_content_types_inventory_does_not_certify_a_second_archive() {
    let valid = valid_content_types();
    let ordinary = Doc::minimal().build();
    let control = validate_bytes(&[ordinary.as_slice(), ordinary.as_slice()].concat());
    assert!(concatenated(&control), "{control:?}");

    let second_root = format!(r#"{valid}<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#);
    let doctype = valid.replacen("?><Types", "?><!DOCTYPE Types><Types", 1);
    let dashes = valid.replace("</Types>", "<!-- a -- b --></Types>");
    for (label, ct) in [("second root", second_root), ("doctype", doctype), ("double hyphen in a comment", dashes)] {
        assert_ne!(ct, valid, "{label}");
        let bad = archive_with_content_types(&ct);
        for (first, second) in [(&ordinary, &bad), (&bad, &ordinary)] {
            let report = validate_bytes(&[first.as_slice(), second.as_slice()].concat());
            assert!(!concatenated(&report), "{label}: {report:?}");
            assert!(noted(&report), "{label}: {report:?}");
            assert_ne!(report.verdict, Verdict::Pass, "{label}: {report:?}");
        }
    }
}

/// How an archive is written: the size representation in local headers and in the directory, and a
/// prefix that shifts every offset (offsets stay measured from byte zero of the whole file).
#[derive(Clone, Copy, Default)]
struct Shape {
    local_zip64: bool,
    central_zip64: bool,
    stub: usize,
}

fn shaped(doc: Doc, shape: Shape) -> Vec<u8> {
    let mut out = vec![0u8; shape.stub];
    let mut central = Vec::new();
    let count = doc.entries.len();
    for (name, body) in doc.entries {
        let (name, body) = (name.as_bytes().to_vec(), body.to_vec());
        let offset = out.len() as u64;
        let size = body.len() as u64;
        let crc = raw_zip::crc32(&body);
        let local_extra = if shape.local_zip64 { [&[1u8, 0, 16, 0][..], &size.to_le_bytes(), &size.to_le_bytes()].concat() } else { Vec::new() };
        let sat = |wide: bool, v: u64| if wide { u32::MAX } else { v as u32 };
        out.extend(0x04034b50u32.to_le_bytes());
        for value in [20u16, 0, 0, 0, 0] {
            out.extend(value.to_le_bytes());
        }
        out.extend(crc.to_le_bytes());
        out.extend(sat(shape.local_zip64, size).to_le_bytes());
        out.extend(sat(shape.local_zip64, size).to_le_bytes());
        out.extend((name.len() as u16).to_le_bytes());
        out.extend((local_extra.len() as u16).to_le_bytes());
        out.extend(&name);
        out.extend(&local_extra);
        out.extend(&body);
        let central_extra = if shape.central_zip64 {
            [&[1u8, 0, 24, 0][..], &size.to_le_bytes(), &size.to_le_bytes(), &offset.to_le_bytes()].concat()
        } else {
            Vec::new()
        };
        central.extend(0x02014b50u32.to_le_bytes());
        for value in [20u16, 20, 0, 0, 0, 0] {
            central.extend(value.to_le_bytes());
        }
        central.extend(crc.to_le_bytes());
        central.extend(sat(shape.central_zip64, size).to_le_bytes());
        central.extend(sat(shape.central_zip64, size).to_le_bytes());
        for value in [name.len() as u16, central_extra.len() as u16, 0, 0, 0] {
            central.extend(value.to_le_bytes());
        }
        central.extend(0u32.to_le_bytes());
        central.extend(sat(shape.central_zip64, offset).to_le_bytes());
        central.extend(&name);
        central.extend(&central_extra);
    }
    let start = out.len() as u64;
    out.extend(&central);
    if shape.central_zip64 {
        let at = out.len() as u64;
        out.extend(0x06064b50u32.to_le_bytes());
        out.extend(44u64.to_le_bytes());
        out.extend([45u8, 0, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        for value in [count as u64, count as u64, central.len() as u64, start] {
            out.extend(value.to_le_bytes());
        }
        out.extend(0x07064b50u32.to_le_bytes());
        out.extend(0u32.to_le_bytes());
        out.extend(at.to_le_bytes());
        out.extend(1u32.to_le_bytes());
        out.extend(0x06054b50u32.to_le_bytes());
        out.extend([0u8; 4]);
        out.extend(u16::MAX.to_le_bytes());
        out.extend(u16::MAX.to_le_bytes());
        out.extend(u32::MAX.to_le_bytes());
        out.extend(u32::MAX.to_le_bytes());
    } else {
        out.extend(0x06054b50u32.to_le_bytes());
        out.extend([0u8; 4]);
        out.extend((count as u16).to_le_bytes());
        out.extend((count as u16).to_le_bytes());
        out.extend((central.len() as u32).to_le_bytes());
        out.extend((start as u32).to_le_bytes());
    }
    out.extend(0u16.to_le_bytes());
    out
}

const LOCAL64: Shape = Shape { local_zip64: true, central_zip64: false, stub: 0 };
const FULL64: Shape = Shape { local_zip64: true, central_zip64: true, stub: 0 };
const STUBBED: Shape = Shape { local_zip64: false, central_zip64: false, stub: 128 };
const STUBBED_FULL64: Shape = Shape { local_zip64: true, central_zip64: true, stub: 128 };

fn pair(first: &[u8], second: &[u8]) -> Report {
    validate_bytes(&[first, second].concat())
}

#[test]
fn shaped_archives_alone_pass_clean() {
    for (label, shape) in [("local zip64", LOCAL64), ("full zip64", FULL64), ("stub", STUBBED), ("stub + zip64", STUBBED_FULL64)] {
        let report = validate_bytes(&shaped(Doc::minimal(), shape));
        assert!(!concatenated(&report) && !noted(&report), "{label}: {report:?}");
        assert_eq!(report.verdict, Verdict::Pass, "{label}: {report:?}");
    }
}

#[test]
fn a_local_zip64_archive_followed_by_an_ordinary_archive_is_concatenated() {
    let ordinary = Doc::minimal().build();
    for (label, shape) in [("local zip64", LOCAL64), ("full zip64", FULL64)] {
        let first = shaped(Doc::minimal(), shape);
        for report in [pair(&first, &ordinary), pair(&first, &first)] {
            assert!(concatenated(&report), "{label}: {report:?}");
            assert_eq!(report.verdict, Verdict::Fail, "{label}: {report:?}");
        }
    }
}

#[test]
fn a_stub_prefixed_archive_followed_by_an_ordinary_archive_is_concatenated() {
    let ordinary = Doc::minimal().build();
    for (label, shape) in [("stub", STUBBED), ("stub + zip64", STUBBED_FULL64)] {
        let first = shaped(Doc::minimal(), shape);
        let report = pair(&first, &ordinary);
        assert!(concatenated(&report), "{label}: {report:?}");
        assert_eq!(report.verdict, Verdict::Fail, "{label}: {report:?}");
    }
}

// ---- Data descriptors: the directory alone never establishes one, and slack is never granted unproven. ----

#[derive(Clone, Copy)]
enum Descriptor {
    Signed32,
    Bare32,
    Signed64,
    Bare64,
}

const DESCRIPTORS: [(&str, Descriptor); 4] =
    [("signed", Descriptor::Signed32), ("bare", Descriptor::Bare32), ("signed zip64", Descriptor::Signed64), ("bare zip64", Descriptor::Bare64)];

/// A streamed archive: every local header defers its checksum and sizes to a descriptor after the data.
fn streamed(doc: Doc, kind: Descriptor) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    let count = doc.entries.len();
    for (name, body) in doc.entries {
        let (name, body) = (name.as_bytes().to_vec(), body.to_vec());
        let offset = out.len() as u32;
        let (crc, size) = (raw_zip::crc32(&body), body.len() as u32);
        out.extend(0x04034b50u32.to_le_bytes());
        for value in [20u16, 8, 0, 0, 0] {
            out.extend(value.to_le_bytes());
        }
        out.extend([0u8; 12]);
        out.extend((name.len() as u16).to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend(&name);
        out.extend(&body);
        if matches!(kind, Descriptor::Signed32 | Descriptor::Signed64) {
            out.extend(0x08074b50u32.to_le_bytes());
        }
        out.extend(crc.to_le_bytes());
        if matches!(kind, Descriptor::Signed32 | Descriptor::Bare32) {
            out.extend(size.to_le_bytes());
            out.extend(size.to_le_bytes());
        } else {
            out.extend(u64::from(size).to_le_bytes());
            out.extend(u64::from(size).to_le_bytes());
        }
        central.extend(0x02014b50u32.to_le_bytes());
        for value in [20u16, 20, 8, 0, 0, 0] {
            central.extend(value.to_le_bytes());
        }
        for value in [crc, size, size] {
            central.extend(value.to_le_bytes());
        }
        for value in [name.len() as u16, 0, 0, 0, 0] {
            central.extend(value.to_le_bytes());
        }
        central.extend(0u32.to_le_bytes());
        central.extend(offset.to_le_bytes());
        central.extend(&name);
    }
    let start = out.len() as u32;
    out.extend(&central);
    out.extend(0x06054b50u32.to_le_bytes());
    out.extend([0u8; 4]);
    out.extend((count as u16).to_le_bytes());
    out.extend((count as u16).to_le_bytes());
    out.extend((central.len() as u32).to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

#[test]
fn streamed_archives_with_real_descriptors_pass_alone_and_still_concatenate() {
    let ordinary = Doc::minimal().build();
    for (label, kind) in DESCRIPTORS {
        let first = streamed(Doc::minimal(), kind);
        let alone = validate_bytes(&first);
        assert!(!concatenated(&alone) && !noted(&alone), "{label}: {alone:?}");
        assert_eq!(alone.verdict, Verdict::Pass, "{label}: {alone:?}");
        for report in [pair(&first, &ordinary), pair(&ordinary, &first)] {
            assert!(concatenated(&report), "{label}: {report:?}");
            assert_eq!(report.verdict, Verdict::Fail, "{label}: {report:?}");
        }
    }
}

/// An archive whose first entry is a blob holding a record set that claims a directory of one entry: the
/// blob itself, with a data descriptor the central record asserts. `local_flag` says whether the blob's
/// real local header agrees; `pad` bytes separate the claimed entry end from the claimed directory.
/// The fake footer's comment runs 5 bytes short of the end of `rest`, across the real archive boundary.
fn descriptor_decoy(rest: &[u8], local_flag: bool, pad: usize, pad_byte: u8) -> (Vec<u8>, Vec<u8>) {
    const NAME: &str = "word/media/blob.bin";
    let blob_at = 30 + NAME.len();
    let make = |comment: u16| {
        let mut blob = vec![pad_byte; pad];
        let directory = blob_at + pad;
        let mut central = 0x02014b50u32.to_le_bytes().to_vec();
        for value in [20u16, 20, 8, 0, 0, 0] {
            central.extend(value.to_le_bytes());
        }
        central.extend([0u8; 12]);
        for value in [NAME.len() as u16, 0, 0, 0, 0] {
            central.extend(value.to_le_bytes());
        }
        central.extend([0u8; 4]);
        central.extend(0u32.to_le_bytes());
        central.extend(NAME.as_bytes());
        blob.extend(&central);
        blob.extend(0x06054b50u32.to_le_bytes());
        for value in [0u16, 0, 1, 1] {
            blob.extend(value.to_le_bytes());
        }
        blob.extend((central.len() as u32).to_le_bytes());
        blob.extend((directory as u32).to_le_bytes());
        blob.extend(comment.to_le_bytes());
        let mut recs = vec![Record::new(NAME, 0, &blob)];
        recs.extend(records(Doc::minimal()));
        let mut zip = raw_zip::build(&recs);
        if local_flag {
            zip[6] |= 8;
        }
        zip
    };
    let probe = make(0);
    let fake_footer = blob_at + pad + 46 + NAME.len();
    let total = probe.len() + rest.len();
    let comment = u16::try_from(total - (fake_footer + 22) - 5).unwrap();
    let first = make(comment);
    assert_eq!(first.len(), probe.len());
    let whole = [first.as_slice(), rest].concat();
    (first, whole)
}

#[test]
fn a_central_descriptor_claim_the_local_header_lacks_cannot_hide_a_boundary() {
    let second = Doc::minimal().build();
    for pad in [0, 10, 24] {
        let (_, whole) = descriptor_decoy(&second, false, pad, 0);
        let report = validate_bytes(&whole);
        assert!(!concatenated(&report), "pad {pad}: {report:?}");
        assert!(noted(&report), "pad {pad}: {report:?}");
        assert_eq!(report.verdict, Verdict::Incomplete, "pad {pad}: {report:?}");
    }
}

#[test]
fn a_descriptor_both_records_claim_but_the_bytes_do_not_hold_cannot_hide_a_boundary() {
    let second = Doc::minimal().build();
    for pad in [0, 10, 24] {
        let (_, whole) = descriptor_decoy(&second, true, pad, 0xA5);
        let report = validate_bytes(&whole);
        assert!(!concatenated(&report), "pad {pad}: {report:?}");
        assert!(noted(&report), "pad {pad}: {report:?}");
        assert_eq!(report.verdict, Verdict::Incomplete, "pad {pad}: {report:?}");
    }
}

#[test]
fn a_local_descriptor_flag_the_directory_lacks_still_leaves_the_archive_splittable() {
    let ordinary = Doc::minimal().build();
    let mut first = Doc::minimal().build();
    first[6] |= 8;
    let report = pair(&first, &ordinary);
    assert!(concatenated(&report) || noted(&report), "{report:?}");
    assert_ne!(report.verdict, Verdict::Pass, "{report:?}");
}

/// `zip` with `comment` as its archive comment.
fn with_comment(mut zip: Vec<u8>, comment: &[u8]) -> Vec<u8> {
    let at = zip.len() - 2;
    zip[at..].copy_from_slice(&u16::try_from(comment.len()).unwrap().to_le_bytes());
    zip.extend(comment);
    zip
}

/// An EOCD-like record with one 46-byte directory at `start`.
fn implausible_footer(start: u32) -> Vec<u8> {
    let mut record = b"PK\x05\x06".to_vec();
    for value in [0u16, 0, 1, 1] {
        record.extend(value.to_le_bytes());
    }
    record.extend(46u32.to_le_bytes());
    record.extend(start.to_le_bytes());
    record.extend(0u16.to_le_bytes());
    record
}

/// A lookalike in the last comment whose directory start is beyond itself (no reader accepts it) or zero (a
/// local header, which the reader still treats as a competing footer): the real second footer's comment
/// holds an EOCD signature start, so which record owns the comment cannot be resolved and certification
/// is withheld — the boundary is reported, and a single archive carrying the lookalike is likewise
/// unresolved rather than silently passed.
#[test]
fn a_footer_lookalike_in_the_last_comment_does_not_hide_the_real_second_footer() {
    let ordinary = Doc::minimal().build();
    for start in [1_000_000u32, 0] {
        for padding in [0usize, 10] {
            let comment = [vec![b'y'; padding], implausible_footer(start)].concat();
            let second = with_comment(ordinary.clone(), &comment);
            let report = validate_bytes(&[ordinary.as_slice(), second.as_slice()].concat());
            assert!(!concatenated(&report), "start {start} padding {padding}: {report:?}");
            assert!(noted(&report), "start {start} padding {padding}: {report:?}");
            assert_eq!(report.verdict, Verdict::Incomplete, "start {start} padding {padding}: {report:?}");
        }
        // A single archive carrying the same lookalike has no second archive to find.
        let single = validate_bytes(&with_comment(ordinary.clone(), &implausible_footer(start)));
        assert!(!concatenated(&single), "start {start}: {single:?}");
        assert!(noted(&single), "start {start}: {single:?}");
        assert_eq!(single.verdict, Verdict::Incomplete, "start {start}: {single:?}");
    }
}

/// Identical slices share one load, which must not skip the relationships check the second archive needs.
#[test]
fn identical_archives_with_a_malformed_relationships_part_are_not_certified_complete() {
    let mut doc = Doc::minimal();
    doc.set("_rels/.rels", [package_rels_xml(), b"trailing text".to_vec()].concat());
    let bad = doc.build();
    let report = validate_bytes(&[bad.as_slice(), bad.as_slice()].concat());
    assert!(!concatenated(&report), "{report:?}");
    assert!(report.findings.iter().any(|f| f.rule == "XML-MALFORMED"), "{report:?}");
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
}

/// The first slice clears the same bar as the second: an archive whose package relationships
/// part is malformed loads, but is not a complete OPC package, whichever side of the boundary
/// it sits on.
#[test]
fn a_first_archive_with_a_malformed_relationships_part_is_not_certified_complete() {
    let ordinary = Doc::minimal().build();
    let mut doc = Doc::minimal();
    doc.set("_rels/.rels", [package_rels_xml(), b"trailing text".to_vec()].concat());
    let bad = doc.build();
    let report = validate_bytes(&[bad.as_slice(), ordinary.as_slice()].concat());
    assert!(!concatenated(&report), "{report:?}");
    assert!(noted(&report), "{report:?}");
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
}

#[test]
fn a_second_archive_with_a_malformed_relationships_part_is_not_certified_complete() {
    let ordinary = Doc::minimal().build();
    let control = validate_bytes(&[ordinary.as_slice(), ordinary.as_slice()].concat());
    assert!(concatenated(&control), "{control:?}");
    for trailer in ["<Relationships/>", "trailing text"] {
        let mut doc = Doc::minimal();
        doc.set("_rels/.rels", [package_rels_xml(), trailer.as_bytes().to_vec()].concat());
        let bad = doc.build();
        let report = validate_bytes(&[ordinary.as_slice(), bad.as_slice()].concat());
        assert!(!concatenated(&report), "{trailer}: {report:?}");
        assert!(noted(&report), "{trailer}: {report:?}");
        assert_eq!(report.verdict, Verdict::Incomplete, "{trailer}: {report:?}");
    }
}

/// One entry `a` whose directory and local header both claim a data descriptor, with a ZIP64 compressed
/// size of `size` (so the descriptor is looked for `size` bytes into the file) and `comment` as the archive
/// comment. An EOCD-bearing comment triggers `overlaps_eocd`, so the scan walks its directory instead of skipping it.
fn descriptor_claim_with(size: u64, descriptor: bool, zip64: bool, comment: &[u8]) -> Vec<u8> {
    let flags: u16 = if descriptor { 8 } else { 0 };
    let mut out = b"PK\x03\x04".to_vec();
    for value in [20u16, flags, 0, 0, 0] {
        out.extend(value.to_le_bytes());
    }
    for value in [0u32, 0, 0] {
        out.extend(value.to_le_bytes());
    }
    for value in [1u16, 0] {
        out.extend(value.to_le_bytes());
    }
    out.push(b'a');
    out.extend(b"xyz");
    let start = out.len();
    let extra = if zip64 { [&[1u8, 0, 8, 0][..], &size.to_le_bytes()].concat() } else { Vec::new() };
    let sized = if zip64 { u32::MAX } else { size as u32 };
    let mut central = b"PK\x01\x02".to_vec();
    for value in [20u16, 20, flags, 0, 0, 0] {
        central.extend(value.to_le_bytes());
    }
    for value in [0u32, sized, 0] {
        central.extend(value.to_le_bytes());
    }
    for value in [1u16, extra.len() as u16, 0, 0, 0] {
        central.extend(value.to_le_bytes());
    }
    central.extend([0u8; 8]);
    central.push(b'a');
    central.extend(&extra);
    out.extend(&central);
    out.extend(b"PK\x05\x06");
    for value in [0u16, 0, 1, 1] {
        out.extend(value.to_le_bytes());
    }
    out.extend((central.len() as u32).to_le_bytes());
    out.extend((start as u32).to_le_bytes());
    out.extend(u16::try_from(comment.len()).unwrap().to_le_bytes());
    out.extend(comment);
    out
}

#[test]
fn a_data_descriptor_far_beyond_the_file_never_overflows_the_offset_arithmetic() {
    // Run in an overflow-checked build, an offset that wraps would panic; it must only mean "no descriptor".
    // `""` and `b"c"` are controls (a lone footer with no EOCD in its comment is skipped); the 22-byte
    // empty-footer comment triggers `overlaps_eocd` so `verify_footer` and `descriptor_lengths` actually run.
    let end_of_space = u64::MAX - 1 - 31;
    let eocd_comment = empty_footer();
    for comment in [&b""[..], b"c", eocd_comment.as_slice()] {
        let control = validate_bytes(&descriptor_claim_with(3, true, true, comment));
        let huge = validate_bytes(&descriptor_claim_with(end_of_space, true, true, comment));
        assert_eq!(huge.verdict, control.verdict, "comment {comment:?}: {huge:?}");
        assert_ne!(huge.verdict, Verdict::Pass);
    }
}

/// Hostile-input sweep for the footer walk: descriptor claims at every size near the ends of the address
/// space and around the file length never panic and never pass.
#[test]
fn descriptor_size_sweep_never_panics_or_passes() {
    let edges = [0u64, 1, 3, 4, 31, 32, u32::MAX as u64 - 1, u32::MAX as u64, 1 << 32, 1 << 40, 1 << 62, u64::MAX / 2];
    let eocd_comment = empty_footer();
    for base in edges.into_iter().chain((0..64).map(|k| u64::MAX - k)) {
        for (descriptor, zip64) in [(true, true), (true, false), (false, true)] {
            // `""` and `b"c"` are controls skipped by the scan; `eocd_comment` triggers `overlaps_eocd`
            // so the footer actually enters `verify_footer` and `descriptor_lengths`.
            for comment in [&b""[..], b"c", eocd_comment.as_slice()] {
                let report = validate_bytes(&descriptor_claim_with(base, descriptor, zip64, comment));
                assert_ne!(report.verdict, Verdict::Pass, "size {base} descriptor {descriptor} zip64 {zip64} comment {comment:?}: {report:?}");
            }
        }
    }
}

/// A footer lookalike in entry data that only a shortened view's wider scan window reaches. The whole slice
/// leaves it outside the window, so the whole-slice load must still be tried when the bounded view does not
/// certify.
/// An EOCD-like record claiming no entries: the finder keeps it as a competing candidate wherever it sits.
fn empty_footer() -> Vec<u8> {
    let mut record = b"PK\x05\x06".to_vec();
    record.extend([0u8; 18]);
    record
}

#[test]
fn a_lookalike_only_the_shortened_view_can_see_does_not_hide_a_real_concatenation() {
    let ordinary = raw_zip::build(&records(Doc::minimal()));
    let comment = vec![b'c'; 4000];
    // Offsets inside the second archive: the lookalike sits in the band the view scans and the whole slice does not.
    let build = |filler: usize, at: usize| {
        let mut body = vec![b'x'; filler];
        body[at..at + 22].copy_from_slice(&empty_footer());
        let mut recs = records(Doc::minimal());
        recs.push(Record::new("word/media/pad.bin", 0, body));
        with_comment(raw_zip::build(&recs), &comment)
    };
    let probe = build(70_000, 0);
    let base = probe.windows(22).position(|w| w == empty_footer().as_slice()).expect("lookalike present");
    // Want: whole_start = len - 22 - 65535 > base >= whole_start - comment.len().
    let whole_start = probe.len() - 22 - 0xFFFF;
    let at = (whole_start - 2000).checked_sub(base).expect("room before the band");
    let second = build(70_000, at);
    let position = second.windows(22).position(|w| w == empty_footer().as_slice()).unwrap();
    assert!(position < second.len() - 22 - 0xFFFF && position + comment.len() >= second.len() - 22 - 0xFFFF, "band {position}");
    let report = validate_bytes(&[ordinary.as_slice(), second.as_slice()].concat());
    assert!(concatenated(&report), "{report:?}");
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
}

#[test]
fn a_stub_prefixed_trailing_archive_is_concatenated_like_a_stub_prefixed_first_one() {
    let ordinary = Doc::minimal().build();
    for (label, shape) in [("stub", STUBBED), ("stub + zip64", STUBBED_FULL64)] {
        let trailing = shaped(Doc::minimal(), shape);
        for (name, first) in [("plain first", ordinary.clone()), ("commented first", with_comment(ordinary.clone(), b"note"))] {
            let report = pair(&first, &trailing);
            assert!(concatenated(&report), "{label}, {name}: {report:?}");
            assert_eq!(report.verdict, Verdict::Fail, "{label}, {name}: {report:?}");
        }
    }
}

/// The footer of `zip` as a comment-sized copy whose record counts are replaced by `count`.
fn footer_copy_with_count(zip: &[u8], count: u16) -> Vec<u8> {
    let mut copy = zip[zip.len() - 22..].to_vec();
    copy[8..10].copy_from_slice(&count.to_le_bytes());
    copy[10..12].copy_from_slice(&count.to_le_bytes());
    copy
}

#[test]
fn a_footer_copy_in_the_trailing_comment_does_not_shadow_the_real_footer() {
    let ordinary = Doc::minimal().build();
    let real = ordinary.len() - 22;
    let real_count = u16::from_le_bytes(ordinary[real + 10..real + 12].try_into().unwrap());
    for count in [1, real_count - 1] {
        assert_ne!(count, real_count);
        let lookalike = footer_copy_with_count(&ordinary, count);
        for padding in [0usize, 2] {
            let comment = [lookalike.clone(), vec![b'p'; padding]].concat();
            let second = with_comment(ordinary.clone(), &comment);
            let report = pair(&ordinary, &second);
            assert!(!concatenated(&report), "count {count}, padding {padding}: {report:?}");
            assert!(noted(&report), "count {count}, padding {padding}: {report:?}");
            assert_eq!(report.verdict, Verdict::Incomplete, "count {count}, padding {padding}: {report:?}");
        }
    }
}

/// A copy of `zip`'s footer record with only the ignored directory-size
/// field changed: a duplicate pointer to the same directory (start, count).
fn duplicate_footer(zip: &[u8]) -> Vec<u8> {
    let mut copy = zip[zip.len() - 22..].to_vec();
    copy[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
    copy
}

#[test]
fn a_duplicate_pointer_comment_is_the_same_selection_on_both_sides_of_a_split() {
    let ordinary = Doc::minimal().build();
    let commented = with_comment(ordinary.clone(), &duplicate_footer(&ordinary));
    // Alone, the comment is a duplicate pointer to the archive's own
    // directory: not a second archive and no alternative boundary, so the
    // archive passes with no boundary note.
    let alone = validate_bytes(&commented);
    assert!(!concatenated(&alone) && !noted(&alone), "{alone:?}");
    assert_eq!(alone.verdict, Verdict::Pass, "{alone:?}");
    // Doubled, both slices certify through the exemption: the split is a
    // concatenation, not an unresolved boundary.
    let doubled = pair(&commented, &commented);
    assert!(concatenated(&doubled), "{doubled:?}");
    assert_eq!(doubled.verdict, Verdict::Fail, "{doubled:?}");
    // As the first slice of a split with a plain second archive.
    let leading = pair(&commented, &ordinary);
    assert!(concatenated(&leading), "{leading:?}");
    assert_eq!(leading.verdict, Verdict::Fail, "{leading:?}");
    // As the trailing slice of a split behind a different first archive.
    // Either record may be the one a reader selects here — the copy is
    // itself an exact-end candidate — so the outer footer's own exemption
    // path in `standalone_trailing` is pinned directly in `zip_name_tests`.
    let mut recs = records(Doc::minimal());
    recs.push(Record::new("word/media/blob.bin", 0, b"payload"));
    let other = raw_zip::build(&recs);
    let other_commented = with_comment(other.clone(), &duplicate_footer(&other));
    let trailing = pair(&ordinary, &other_commented);
    assert!(concatenated(&trailing), "{trailing:?}");
    assert_eq!(trailing.verdict, Verdict::Fail, "{trailing:?}");
}

#[test]
fn a_comment_that_is_not_a_duplicate_pointer_stays_unresolved() {
    let ordinary = Doc::minimal().build();
    // The duplicate record with one extra byte after it is not exactly one
    // record: the boundary stays unresolved.
    let mut padded = duplicate_footer(&ordinary);
    padded.push(b'x');
    let report = validate_bytes(&with_comment(ordinary.clone(), &padded));
    assert!(!concatenated(&report), "{report:?}");
    assert!(noted(&report), "{report:?}");
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    // A lone record declaring a different directory — another count, or a
    // directory that is not there at all — is not a duplicate pointer.
    let real = ordinary.len() - 22;
    let real_count = u16::from_le_bytes(ordinary[real + 10..real + 12].try_into().unwrap());
    for (label, comment) in
        [("different count", footer_copy_with_count(&ordinary, real_count - 1)), ("implausible directory", implausible_footer(1_000_000))]
    {
        let report = validate_bytes(&with_comment(ordinary.clone(), &comment));
        assert!(!concatenated(&report), "{label}: {report:?}");
        assert!(noted(&report), "{label}: {report:?}");
        assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {report:?}");
    }
}

/// A stub-prefixed archive is one archive, but comment ownership is never
/// adjudicated: a declared comment holding an EOCD signature start (a footer
/// record, or archive bytes carrying one) leaves the boundary unresolved,
/// whether the archive stands alone or a real archive follows it. A comment
/// holding no signature start hides no candidate and the archive passes
/// clean.
#[test]
fn a_stub_prefixed_archives_comment_is_never_adjudicated() {
    let stubbed = shaped(Doc::minimal(), STUBBED);
    let eocd = stubbed[stubbed.len() - 22..].to_vec();
    for (label, comment) in [
        ("footer then archive", [eocd.as_slice(), stubbed.as_slice()].concat()),
        ("archive twice", [stubbed.as_slice(), stubbed.as_slice()].concat()),
    ] {
        let report = validate_bytes(&with_comment(stubbed.clone(), &comment));
        assert!(!concatenated(&report), "{label}: {report:?}");
        assert!(noted(&report), "{label}: {report:?}");
        assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {report:?}");
    }
    let report = validate_bytes(&with_comment(stubbed.clone(), b"note"));
    assert!(!concatenated(&report), "{report:?}");
    assert!(!noted(&report), "{report:?}");
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    let comment = [eocd.as_slice(), stubbed.as_slice()].concat();
    let commented = with_comment(stubbed.clone(), &comment);
    let ordinary = Doc::minimal().build();
    let report = validate_bytes(&[commented.as_slice(), ordinary.as_slice()].concat());
    assert!(!concatenated(&report), "{report:?}");
    assert!(noted(&report), "{report:?}");
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
}

#[test]
fn archives_in_the_comment_of_a_disk_inconsistent_footer_are_still_probed() {
    let ordinary = Doc::minimal().build();
    let inner = [ordinary.as_slice(), ordinary.as_slice()].concat();
    let control = validate_bytes(&inner);
    assert!(concatenated(&control), "{control:?}");
    // (offset in the footer, replacement): disk number, central-directory disk, this-disk record count.
    let real_count = u16::from_le_bytes(ordinary[ordinary.len() - 12..ordinary.len() - 10].try_into().unwrap());
    for (label, at, value) in [("disk", 4, 1), ("directory disk", 6, 1), ("this-disk count", 8, real_count + 1)] {
        let mut outer = ordinary.clone();
        let footer = outer.len() - 22;
        outer[footer + at..footer + at + 2].copy_from_slice(&u16::to_le_bytes(value));
        let report = validate_bytes(&with_comment(outer, &inner));
        assert!(concatenated(&report), "{label}: {report:?}");
        assert_eq!(report.verdict, Verdict::Fail, "{label}: {report:?}");
    }
    // A consistent footer's comment holds a full archive — an EOCD-bearing
    // comment is never adjudicated, so the boundary is unresolved: what it
    // hides is not certified as a concatenation, and not silently passed.
    let hidden = validate_bytes(&with_comment(ordinary.clone(), &inner));
    assert!(!concatenated(&hidden), "{hidden:?}");
    assert!(noted(&hidden), "{hidden:?}");
    assert_eq!(hidden.verdict, Verdict::Incomplete, "{hidden:?}");
}

#[test]
fn a_content_type_declaration_without_its_key_does_not_certify_a_second_archive() {
    let valid = valid_content_types();
    let ordinary = Doc::minimal().build();
    let keyed_by_extension = valid.replace(r#"<Override PartName="/word/document.xml""#, r#"<Override Extension="/word/document.xml""#);
    let default_without_extension = valid.replace(r#"<Default Extension="xml" "#, "<Default ");
    let default_keyed_by_part_name = valid.replace(r#"<Default Extension="xml" "#, r#"<Default PartName="xml" Extension="xml" "#);
    for (label, ct) in [
        ("override without PartName", keyed_by_extension),
        ("default without Extension", default_without_extension),
        ("default with a substituted PartName key", default_keyed_by_part_name.clone()),
    ] {
        assert_ne!(ct, valid, "{label}");
        let bad = archive_with_content_types(&ct);
        for (first, second) in [(&ordinary, &bad), (&bad, &ordinary)] {
            let report = validate_bytes(&[first.as_slice(), second.as_slice()].concat());
            assert!(!concatenated(&report), "{label}: {report:?}");
            assert!(noted(&report), "{label}: {report:?}");
            assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {report:?}");
        }
    }
    // The shared single-archive reading is unchanged by the stricter certification gate.
    let alone = validate_bytes(&archive_with_content_types(
        &valid.replace(r#"<Override PartName="/word/document.xml""#, r#"<Override Extension="/word/document.xml""#),
    ));
    assert_eq!(alone.verdict, Verdict::Pass, "{alone:?}");
    let alone_default = validate_bytes(&archive_with_content_types(&default_keyed_by_part_name));
    let plain = validate_bytes(&Doc::minimal().build());
    assert_eq!(alone_default.verdict, plain.verdict, "{alone_default:?}");
}

#[test]
fn a_content_type_declaration_without_content_type_does_not_certify_a_second_archive() {
    let valid = valid_content_types();
    let ordinary = Doc::minimal().build();
    let control = validate_bytes(&[ordinary.as_slice(), ordinary.as_slice()].concat());
    assert!(concatenated(&control), "{control:?}");
    assert_eq!(control.verdict, Verdict::Fail, "{control:?}");

    let default_without_ct = valid.replace("</Types>", r#"<Default Extension="bin"/></Types>"#);
    let override_without_ct = valid.replace("</Types>", r#"<Override PartName="/word/unused.xml"/></Types>"#);
    for (label, ct) in [("default without ContentType", default_without_ct), ("override without ContentType", override_without_ct)] {
        assert_ne!(ct, valid, "{label}");
        let bad = archive_with_content_types(&ct);
        for (first, second) in [(&ordinary, &bad), (&bad, &ordinary)] {
            let report = validate_bytes(&[first.as_slice(), second.as_slice()].concat());
            assert!(!concatenated(&report), "{label}: {report:?}");
            assert!(noted(&report), "{label}: {report:?}");
            assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {report:?}");
        }
        // Single-archive lenient reading is unchanged by the certification gate.
        let alone = validate_bytes(&bad);
        assert_eq!(alone.verdict, Verdict::Pass, "{label}: {alone:?}");
    }
}

fn validate_as_docx(bytes: &[u8], tag: &str) -> Report {
    let path = std::env::temp_dir().join(format!("wordcraft-validate-cr7924-{}-{tag}.docx", std::process::id()));
    std::fs::write(&path, bytes).unwrap();
    let result = validate_path(&path);
    let _ = std::fs::remove_file(&path);
    result.unwrap()
}

#[test]
fn filename_main_type_requires_a_valid_main_type_declaration() {
    let valid = valid_content_types();
    let valid_template = valid.replace(CT_MAIN, CT_TEMPLATE_MAIN);
    assert_ne!(valid_template, valid);
    let extension_keyed_template =
        valid_template.replace(r#"<Override PartName="/word/document.xml""#, r#"<Override Extension="/word/document.xml""#);
    assert_ne!(extension_keyed_template, valid_template);

    let malformed_bytes = archive_with_content_types(&extension_keyed_template);
    let valid_bytes = archive_with_content_types(&valid_template);

    // An Extension-keyed Override is malformed and must not grade CT-FILENAME-MAIN-TYPE.
    let malformed_report = validate_as_docx(&malformed_bytes, "extension-keyed-template");
    assert!(!malformed_report.findings.iter().any(|f| f.rule == "CT-FILENAME-MAIN-TYPE"), "{malformed_report:?}");
    assert!(!malformed_report.checks_run.contains(&"CT-FILENAME-MAIN-TYPE"), "{malformed_report:?}");
    assert_eq!(malformed_report.verdict, Verdict::Pass, "{malformed_report:?}");

    // A valid PartName-keyed template Override presented as .docx still fires CT-FILENAME-MAIN-TYPE.
    let valid_report = validate_as_docx(&valid_bytes, "valid-template");
    assert!(valid_report.findings.iter().any(|f| f.rule == "CT-FILENAME-MAIN-TYPE"), "{valid_report:?}");
    assert_eq!(valid_report.verdict, Verdict::Fail, "{valid_report:?}");

    // Single-archive lenient reading via validate_bytes still passes for the malformed manifest.
    let alone = validate_bytes(&malformed_bytes);
    assert_eq!(alone.verdict, Verdict::Pass, "{alone:?}");
}

/// A one-member stored archive (`x` holding `y`) whose records declare absolute
/// offsets, as a record embedded in another archive's bytes: the local record at
/// `at`, the central record and footer right after it, the footer declaring
/// `comment` bytes of comment. Only the 101 record bytes are returned; the
/// declared comment is whatever follows them in the host.
fn embedded_archive(at: usize, comment: u16) -> Vec<u8> {
    let crc = raw_zip::crc32(b"y");
    let mut blob = Vec::new();
    blob.extend(0x0403_4B50u32.to_le_bytes());
    for value in [20u16, 0, 0, 0, 0] {
        blob.extend(value.to_le_bytes());
    }
    blob.extend(crc.to_le_bytes());
    blob.extend(1u32.to_le_bytes());
    blob.extend(1u32.to_le_bytes());
    blob.extend(1u16.to_le_bytes());
    blob.extend(0u16.to_le_bytes());
    blob.push(b'x');
    blob.push(b'y');
    blob.extend(0x0201_4B50u32.to_le_bytes());
    for value in [20u16, 20, 0, 0, 0, 0] {
        blob.extend(value.to_le_bytes());
    }
    blob.extend(crc.to_le_bytes());
    blob.extend(1u32.to_le_bytes());
    blob.extend(1u32.to_le_bytes());
    for value in [1u16, 0, 0, 0, 0] {
        blob.extend(value.to_le_bytes());
    }
    blob.extend(0u32.to_le_bytes());
    blob.extend((at as u32).to_le_bytes());
    blob.push(b'x');
    blob.extend(0x0605_4B50u32.to_le_bytes());
    blob.extend([0u8; 4]);
    blob.extend(1u16.to_le_bytes());
    blob.extend(1u16.to_le_bytes());
    blob.extend(47u32.to_le_bytes());
    blob.extend(((at + 32) as u32).to_le_bytes());
    blob.extend(comment.to_le_bytes());
    assert_eq!(blob.len(), 101);
    blob
}

/// A complete archive whose first entry's local extra field embeds a one-member
/// archive whose declared comment runs one byte past the end of the archive
/// itself, covering the archive's real footer. Returns (archive, the embedded
/// local record's offset).
fn archive_with_embedded_in_extra() -> (Vec<u8>, usize) {
    let plain = Doc::minimal().build();
    let name_len = u16::from_le_bytes(plain[26..28].try_into().unwrap()) as usize;
    let ins = 30 + name_len;
    let embedded_at = ins + 4;
    let build = |comment: u16| {
        let mut extra = Vec::new();
        extra.extend(0xcafeu16.to_le_bytes());
        extra.extend(101u16.to_le_bytes());
        extra.extend(embedded_archive(embedded_at, comment));
        let mut out = Vec::with_capacity(plain.len() + extra.len());
        out.extend(&plain[..ins]);
        out.extend(&extra);
        out.extend(&plain[ins..]);
        // The first entry's local extra field grew by the inserted bytes.
        let grown = u16::from_le_bytes(out[28..30].try_into().unwrap()) + extra.len() as u16;
        out[28..30].copy_from_slice(&grown.to_le_bytes());
        // Every later local header and the directory moved by the insertion.
        let footer = out.len() - 22;
        let start = u32::from_le_bytes(out[footer + 16..footer + 20].try_into().unwrap()) as usize;
        let count = u16::from_le_bytes(out[footer + 10..footer + 12].try_into().unwrap()) as usize;
        let mut at = start + extra.len();
        for _ in 0..count {
            let offset = u32::from_le_bytes(out[at + 42..at + 46].try_into().unwrap());
            if offset != 0 {
                out[at + 42..at + 46].copy_from_slice(&(offset + extra.len() as u32).to_le_bytes());
            }
            let lengths = u16::from_le_bytes(out[at + 28..at + 30].try_into().unwrap()) as usize
                + u16::from_le_bytes(out[at + 30..at + 32].try_into().unwrap()) as usize
                + u16::from_le_bytes(out[at + 32..at + 34].try_into().unwrap()) as usize;
            at += 46 + lengths;
        }
        out[footer + 16..footer + 20].copy_from_slice(&((start + extra.len()) as u32).to_le_bytes());
        out
    };
    let probe = build(0);
    let comment = u16::try_from(probe.len() + 1 - (embedded_at + 101)).unwrap();
    let out = build(comment);
    assert_eq!(out.len(), probe.len());
    (out, embedded_at)
}

/// A complete archive whose stored `word/embeddings/blob.bin` part holds the
/// same embedded archive in its data. Returns (archive, the embedded local
/// record's offset).
fn archive_with_embedded_in_part(clear: bool) -> (Vec<u8>, usize) {
    let build = |comment: u16| {
        let mut doc = Doc::minimal();
        doc.set("[Content_Types].xml", content_types_xml(&[("bin", "application/octet-stream")], &[]));
        // The blob is the last entry; its data starts after every earlier
        // entry's local record and its own local header.
        let name = "word/embeddings/blob.bin";
        let mut data_at = 30 + name.len();
        for (entry, body) in &doc.entries {
            data_at += 30 + entry.len() + body.len();
        }
        let mut blob = embedded_archive(data_at, comment);
        if clear {
            // The one-byte control, applied before the archive is written so
            // the stored checksums of the part cover the cleared bytes.
            blob[0] = 0;
        }
        doc.set(name, blob);
        (shaped(doc, Shape::default()), data_at)
    };
    let (probe, at) = build(0);
    let comment = u16::try_from(probe.len() + 1 - (at + 101)).unwrap();
    let (out, _) = build(comment);
    assert_eq!(out.len(), probe.len());
    (out, at)
}

/// An embedded archive is a record inside an enclosing entry: its footer is
/// prefix-anchored, and its declared comment runs across the enclosing
/// archive's real footer. Comment ownership is never adjudicated, so the
/// embedded record's EOCD-bearing comment leaves every boundary it spans
/// unresolved: the host alone passes (its comment runs past the end of the
/// input, so nothing is in bounds to dispute), but two copies of the host —
/// or the host followed by a clean archive — are reported unresolved rather
/// than certified at the real boundary the comment covers.
#[test]
fn an_embedded_archive_cannot_claim_the_enclosing_footer_as_its_comment() {
    let ordinary = Doc::minimal().build();
    for (label, (host, embedded_at), cleared) in [
        ("extra field", archive_with_embedded_in_extra(), None),
        ("embedded part", archive_with_embedded_in_part(false), Some(archive_with_embedded_in_part(true).0)),
    ] {
        let alone = validate_bytes(&host);
        assert_eq!(alone.verdict, Verdict::Pass, "{label}: {alone:?}");
        assert!(!concatenated(&alone), "{label}: {alone:?}");
        assert!(!noted(&alone), "{label}: {alone:?}");
        let doubled = pair(&host, &host);
        assert!(!concatenated(&doubled), "{label}: {doubled:?}");
        assert!(noted(&doubled), "{label}: {doubled:?}");
        assert_eq!(doubled.verdict, Verdict::Incomplete, "{label}: {doubled:?}");
        // A clean archive after the host is likewise not certified at the
        // boundary the embedded comment covers.
        let mixed = pair(&host, &ordinary);
        assert!(!concatenated(&mixed), "{label}: {mixed:?}");
        assert!(noted(&mixed), "{label}: {mixed:?}");
        assert_eq!(mixed.verdict, Verdict::Incomplete, "{label}: {mixed:?}");
        // One-byte control: clearing the embedded local signature removes the
        // claim; the doubled host is still a concatenation, the host alone
        // still passes. (For the stored-part embedding the cleared host is
        // rebuilt with the byte cleared before writing, so the stored
        // checksums of the part still match its data.)
        let cleared = match cleared {
            Some(cleared) => cleared,
            None => {
                let mut cleared = host.clone();
                cleared[embedded_at] = 0;
                cleared
            }
        };
        let alone = validate_bytes(&cleared);
        assert_eq!(alone.verdict, Verdict::Pass, "{label} control: {alone:?}");
        let doubled = pair(&cleared, &cleared);
        assert!(concatenated(&doubled), "{label} control: {doubled:?}");
        assert_eq!(doubled.verdict, Verdict::Fail, "{label} control: {doubled:?}");
    }
}

/// Insert a gap of zero bytes between the first and second entries of a built
/// archive, shifting every later local offset and the directory start by the
/// gap: the archive still loads (a reader follows the directory), but its
/// entries no longer tile up to the directory, so its footer walk is
/// unanchored.
fn gapped_archive(zip: &[u8], gap: usize) -> Vec<u8> {
    let footer = zip.len() - 22;
    let cd_start = u32::from_le_bytes(zip[footer + 16..footer + 20].try_into().unwrap()) as usize;
    let count = u16::from_le_bytes(zip[footer + 10..footer + 12].try_into().unwrap()) as usize;
    let mut records = Vec::new();
    let mut at = cd_start;
    for _ in 0..count {
        let name = u16::from_le_bytes(zip[at + 28..at + 30].try_into().unwrap()) as usize;
        let extra = u16::from_le_bytes(zip[at + 30..at + 32].try_into().unwrap()) as usize;
        let comment = u16::from_le_bytes(zip[at + 32..at + 34].try_into().unwrap()) as usize;
        records.push((at, u32::from_le_bytes(zip[at + 42..at + 46].try_into().unwrap()) as usize));
        at += 46 + name + extra + comment;
    }
    let split = records[1].1;
    let mut out = zip.to_vec();
    out.splice(split..split, vec![0; gap]);
    for (position, offset) in records {
        if offset >= split {
            let shifted = (offset + gap) as u32;
            out[position + gap + 42..position + gap + 46].copy_from_slice(&shifted.to_le_bytes());
        }
    }
    let new_footer = footer + gap;
    out[new_footer + 16..new_footer + 20].copy_from_slice(&((cd_start + gap) as u32).to_le_bytes());
    out
}

/// Seam: an inter-entry gap leaves the footer's entries untiled, so the walk
/// is unanchored and the footer never owned its declared comment — yet a scan
/// that enters the comment anyway finds the archive copy inside it and
/// certifies the single archive as a concatenation (the Delta-1 false Fail
/// through the unanchored door). The kernel adjudicates nothing: a comment
/// holding an EOCD signature start leaves the boundary unresolved.
#[test]
fn a_gapped_archive_with_an_archive_copy_in_its_comment_is_unresolved() {
    let gapped = gapped_archive(&Doc::minimal().build(), 16);
    // The gap alone is tolerated: the directory still describes every entry.
    let alone = validate_bytes(&gapped);
    assert_eq!(alone.verdict, Verdict::Pass, "{alone:?}");

    let footer = gapped.len() - 22;
    let comment = [gapped[footer..].to_vec(), gapped.clone()].concat();
    let mut commented = gapped.clone();
    commented[footer + 20..footer + 22].copy_from_slice(&(comment.len() as u16).to_le_bytes());
    commented.extend_from_slice(&comment);
    let report = validate_bytes(&commented);
    assert!(!concatenated(&report), "{report:?}");
    assert!(noted(&report), "{report:?}");
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
}

/// A host whose stored part holds two archives back to back: the first is
/// written with offsets absolute to the host (a stub-prefixed build minus its
/// stub), so it certifies standalone at its boundary; the second uses ordinary
/// relative offsets and declares a comment that reaches the host's end of
/// file, so the bytes of its "comment" are the host's own directory and
/// footer.
fn host_with_embedded_pair() -> Vec<u8> {
    let name = "word/embeddings/blob.bin";
    let build = |second_comment: u16| {
        let mut doc = Doc::minimal();
        doc.set("[Content_Types].xml", content_types_xml(&[("bin", "application/octet-stream")], &[]));
        let mut data_at = 30 + name.len();
        for (entry, body) in &doc.entries {
            data_at += 30 + entry.len() + body.len();
        }
        let stubbed = shaped(Doc::minimal(), Shape { local_zip64: false, central_zip64: false, stub: data_at });
        let first = stubbed[data_at..].to_vec();
        let mut second = Doc::minimal().build();
        let second_footer = second.len() - 22;
        second[second_footer + 20..second_footer + 22].copy_from_slice(&second_comment.to_le_bytes());
        let blob = [first, second].concat();
        doc.set(name, blob);
        shaped(doc, Shape { local_zip64: false, central_zip64: false, stub: 0 })
    };
    let probe = build(0);
    // The second archive's footer sits at a fixed offset in the host; its
    // declared comment must cover exactly the host bytes that follow it (the
    // comment length is a field only — the bytes it spans are the host's own
    // directory and footer, so the host's length never changes).
    let mut doc = Doc::minimal();
    doc.set("[Content_Types].xml", content_types_xml(&[("bin", "application/octet-stream")], &[]));
    let mut data_at = 30 + name.len();
    for (entry, body) in &doc.entries {
        data_at += 30 + entry.len() + body.len();
    }
    let first_len = shaped(Doc::minimal(), Shape { local_zip64: false, central_zip64: false, stub: data_at }).len() - data_at;
    let second_eocd = data_at + first_len + Doc::minimal().build().len() - 22;
    let comment = (probe.len() - (second_eocd + 22)) as u16;
    build(comment)
}

/// Seam: the pair above is one stored part of one archive, not two packages.
/// The second archive's footer can only be certified by erasing its declared
/// comment — the bytes after it are the host's directory and footer, whose
/// EOCD signature the comment span contains — so certification must be
/// withheld and the inner boundary reported unresolved instead.
#[test]
fn an_embedded_pair_in_a_stored_part_is_not_certified_at_the_inner_boundary() {
    let host = host_with_embedded_pair();
    let report = validate_bytes(&host);
    assert!(!concatenated(&report), "{report:?}");
    assert!(noted(&report), "{report:?}");
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
}

/// A 101-byte one-member stored archive (`x` -> `y`) whose local header sits
/// at `at` in the enclosing file, so its directory declares offsets measured
/// from the start of that file; its EOCD declares `comment`. With
/// `clear_local_sig`, the local header signature is zeroed before the
/// archive is written, so the record's directory does not verify and the
/// footer walk rejects it.
fn embedded_member_archive(at: usize, comment: u16, clear_local_sig: bool) -> Vec<u8> {
    let crc = raw_zip::crc32(b"y");
    let mut blob = Vec::new();
    blob.extend(0x04034b50u32.to_le_bytes());
    for value in [20u16, 0, 0, 0, 0] {
        blob.extend(value.to_le_bytes());
    }
    blob.extend(crc.to_le_bytes());
    blob.extend(1u32.to_le_bytes());
    blob.extend(1u32.to_le_bytes());
    blob.extend(1u16.to_le_bytes());
    blob.extend(0u16.to_le_bytes());
    blob.push(b'x');
    blob.push(b'y');
    blob.extend(0x02014b50u32.to_le_bytes());
    for value in [20u16, 20, 0, 0, 0, 0] {
        blob.extend(value.to_le_bytes());
    }
    blob.extend(crc.to_le_bytes());
    blob.extend(1u32.to_le_bytes());
    blob.extend(1u32.to_le_bytes());
    for value in [1u16, 0, 0, 0, 0] {
        blob.extend(value.to_le_bytes());
    }
    blob.extend(0u32.to_le_bytes());
    blob.extend((at as u32).to_le_bytes());
    blob.push(b'x');
    blob.extend(0x06054b50u32.to_le_bytes());
    blob.extend([0u8; 4]);
    blob.extend(1u16.to_le_bytes());
    blob.extend(1u16.to_le_bytes());
    blob.extend(47u32.to_le_bytes());
    blob.extend(((at + 32) as u32).to_le_bytes());
    blob.extend(comment.to_le_bytes());
    assert_eq!(blob.len(), 101);
    if clear_local_sig {
        blob[0] = 0;
    }
    blob
}

/// Blocking is transitive across overlapping comments: an embedded record
/// whose declared comment straddles the host's real outer footer leaves that
/// footer inside the blocked span, but the outer footer must still be
/// walked so its own EOCD-bearing comment — holding two complete archives —
/// extends the span to the end of the file. Skipping the outer footer
/// outright would let the pair inside its comment certify the single host
/// as a concatenation.
#[test]
fn an_overlapped_outer_footer_still_blocks_its_own_comment() {
    let blob_name = "word/embeddings/blob.bin";
    let mut probe_doc = Doc::minimal();
    probe_doc.set("[Content_Types].xml", content_types_xml(&[("bin", "application/octet-stream")], &[]));
    // The blob entry's data offset in the host: every earlier entry's local
    // header and body, then the blob entry's own local header.
    let mut data_at = 30 + blob_name.len();
    for (name, body) in &probe_doc.entries {
        data_at += 30 + name.len() + body.len();
    }
    let footer_0 = data_at + 79;
    let host = |comment_0: u16, cleared: bool| {
        let mut blob = embedded_member_archive(data_at, comment_0, cleared);
        blob.extend(vec![0u8; 8_000]);
        let mut doc = Doc::minimal();
        doc.set("[Content_Types].xml", content_types_xml(&[("bin", "application/octet-stream")], &[]));
        doc.set(blob_name, blob);
        shaped(doc, Shape::default())
    };
    let base = host(0, false);
    let base_report = validate_bytes(&base);
    assert_eq!(base_report.verdict, Verdict::Pass, "{base_report:?}");
    let footer_x = base.len() - 22;
    let comment_start_x = base.len();

    // The host's own declared comment: a first archive written with offsets
    // absolute to the host (a stub build minus its stub), padded so the
    // embedded record falls outside the first slice's EOCD finder window,
    // followed by a plain second archive.
    let mut first_doc = Doc::minimal();
    first_doc.set("[Content_Types].xml", content_types_xml(&[("bin", "application/octet-stream")], &[]));
    first_doc.set("word/embeddings/pad.bin", vec![b'p'; 56_000]);
    let stubbed = shaped(first_doc, Shape { stub: comment_start_x, ..Shape::default() });
    let first = stubbed[comment_start_x..].to_vec();
    let second = Doc::minimal().build();
    let outer_comment = [first.as_slice(), second.as_slice()].concat();
    assert!(outer_comment.len() <= usize::from(u16::MAX), "outer comment fits u16: {}", outer_comment.len());
    let boundary_first = comment_start_x + first.len();
    assert!(boundary_first - 22 - 0xFFFF > footer_0 + 22, "embedded record outside the first slice's finder window");

    for straddle in [1usize, 10, 21, 22] {
        let comment_0 = u16::try_from(footer_x + straddle - (footer_0 + 22)).unwrap();
        // Control: with the embedded record's local signature cleared, its
        // footer is rejected, the outer footer is visited directly, and the
        // boundary is likewise unresolved.
        for cleared in [true, false] {
            let whole = with_comment(host(comment_0, cleared), &outer_comment);
            let report = validate_bytes(&whole);
            assert!(!concatenated(&report), "straddle {straddle}, cleared {cleared}: {report:?}");
            assert!(noted(&report), "straddle {straddle}, cleared {cleared}: {report:?}");
            assert_eq!(report.verdict, Verdict::Incomplete, "straddle {straddle}, cleared {cleared}: {report:?}");
        }
    }
}

/// A duplicate pointer must agree on every field a reader selects by, not
/// just the directory start and total count: a copied record that declares
/// a comment of its own ends at a different boundary than the footer that
/// carries it, a copied record whose comment runs past the end of the file
/// selects nothing at all, and a copied record whose this-disk count
/// differs selects a different number of entries. None of them is the same
/// selection, so each leaves the boundary unresolved.
#[test]
fn a_duplicate_pointer_must_agree_on_every_selection_field() {
    let ordinary = Doc::minimal().build();
    let footer = ordinary.len() - 22;
    let real_count = u16::from_le_bytes(ordinary[footer + 10..footer + 12].try_into().unwrap());

    // Swapped comment lengths: the record in the comment declares a comment
    // of its own reaching a whole second archive, so it is an exact-end
    // outer footer claiming that archive as its comment — an alternative
    // boundary, not a duplicate pointer.
    let mut swapped = ordinary[footer..].to_vec();
    swapped[20..22].copy_from_slice(&(ordinary.len() as u16).to_le_bytes());
    let mut whole = with_comment(ordinary.clone(), &swapped);
    whole.extend_from_slice(&ordinary);
    let report = validate_bytes(&whole);
    assert!(!concatenated(&report), "{report:?}");
    assert!(noted(&report), "{report:?}");
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(report.findings.is_empty(), "{report:?}");

    // A record whose own declared comment runs past the end of the file is
    // selected by no reader: the carrying footer stays unresolved rather
    // than passing silently.
    let mut past_eof = ordinary[footer..].to_vec();
    past_eof[20..22].copy_from_slice(&500u16.to_le_bytes());
    let report = validate_bytes(&with_comment(ordinary.clone(), &past_eof));
    assert!(!concatenated(&report), "{report:?}");
    assert!(noted(&report), "{report:?}");
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");

    // The this-disk count is the count a reader selects by: a record whose
    // this-disk count differs from its total is a different selection.
    let mut disk_count = ordinary[footer..].to_vec();
    disk_count[8..10].copy_from_slice(&(real_count - 1).to_le_bytes());
    let report = validate_bytes(&with_comment(ordinary.clone(), &disk_count));
    assert!(!concatenated(&report), "{report:?}");
    assert!(noted(&report), "{report:?}");
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");

    // A second signature start hidden in the size field: with a further
    // archive behind the comment, the signature completes a 22-byte record
    // start inside the comment span, so the comment holds more than the one
    // record and is not a duplicate pointer.
    let mut size_sig = ordinary[footer..].to_vec();
    size_sig[12..16].copy_from_slice(&0x06054b50u32.to_le_bytes());
    let commented = with_comment(ordinary.clone(), &size_sig);
    let report = pair(&commented, &ordinary);
    assert!(!concatenated(&report), "{report:?}");
    assert!(noted(&report), "{report:?}");
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
}

/// ZIP64 sentinel fields are not a selection: a FULL64 footer's count and
/// start are resolved through the ZIP64 locator before it, and a bare copy
/// of the record as the archive's comment carries no locator, so raw field
/// equality between the two records does not make the copy a duplicate
/// pointer — alone, leading, or trailing. The same holds under partial
/// saturation, where only the count is a sentinel: the real footer resolves
/// its count through its locator, while the copy would be read as a ZIP32
/// record with count 65535.
#[test]
fn a_zip64_sentinel_comment_is_not_a_duplicate_pointer() {
    let ordinary = Doc::minimal().build();
    let full64 = shaped(Doc::minimal(), FULL64);
    let mut bare = full64[full64.len() - 22..].to_vec();
    bare[12..16].copy_from_slice(&0x1234_5678u32.to_le_bytes());
    let commented = with_comment(full64, &bare);
    let alone = validate_bytes(&commented);
    assert!(!concatenated(&alone), "{alone:?}");
    assert!(noted(&alone), "{alone:?}");
    assert_eq!(alone.verdict, Verdict::Incomplete, "{alone:?}");
    for (label, report) in [("leading", pair(&commented, &ordinary)), ("trailing", pair(&ordinary, &commented))] {
        assert!(!concatenated(&report), "{label}: {report:?}");
        assert!(noted(&report), "{label}: {report:?}");
        assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {report:?}");
    }

    // Partial saturation: the start field holds the real directory start
    // and only the count is a sentinel.
    let mut partial = shaped(Doc::minimal(), FULL64);
    let pfooter = partial.len() - 22;
    let cd_start = partial.windows(4).position(|w| w == b"PK\x01\x02").unwrap() as u32;
    partial[pfooter + 16..pfooter + 20].copy_from_slice(&cd_start.to_le_bytes());
    let bare_partial = partial[pfooter..].to_vec();
    let report = validate_bytes(&with_comment(partial, &bare_partial));
    assert!(!concatenated(&report), "{report:?}");
    assert!(noted(&report), "{report:?}");
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
}
