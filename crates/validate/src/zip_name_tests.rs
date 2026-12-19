use super::*;
#[path = "../tests/common/raw_zip.rs"]
mod raw_zip;
use raw_zip::{Record, build};

#[test]
fn folded_name_collisions_trim_slashes_and_fold_only_ascii() {
    for (names, expected) in [
        (["/A.xml", "a.xml"], true),
        (["/a.xml", "b.xml"], false),
        (["//X", "/x"], true),
        (["//same", "/same"], true),
        (["/", "//"], true),
        (["/Ä.xml", "ä.xml"], false),
    ] {
        let bytes = build(&names.map(|name| Record::new(name, 0x800, b"")));
        let zip = zip::ZipArchive::new(Cursor::new(bytes.as_slice())).unwrap();
        let collides = folded_names_collide(&zip);
        eprintln!("{names:?} -> {collides}");
        assert_eq!(collides, expected, "{names:?}");
    }
}

/// H6-P12: the independent ZIP reader is the oracle for every decoding branch.
#[test]
fn h6_p12_decoder_matches_zip_file_name() {
    let mut records = vec![
        Record::new(b"f\x80.xml", 0, b""),
        Record::new(b"f\x81.xml", 0, b""),
        Record::new("fü.xml", 0x800, b""),
        Record::new(b"f\xff\xff.xml", 0x800, b""),
        Record::new("f�.xml", 0x800, b""),
        Record::new(b"a", 0, b"").unicode(1, b"a", "α".as_bytes()),
        Record::new(b"a", 0, b"").unicode(7, b"a", "β".as_bytes()),
        Record::new("é", 0x800, b"").unicode(1, "é".as_bytes(), "γ".as_bytes()),
        Record::new(b"a", 0, b"").unicode(1, b"a", b"b").unicode(7, b"b", "δ".as_bytes()),
    ];
    // Pin the entire CP437 table, including ASCII/control bytes and its box-drawing range.
    records.extend((0u8..=255).map(|b| Record::new([b], 0, b"")));
    for record in records {
        let bytes = build(std::slice::from_ref(&record));
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let file = archive.by_index(0).unwrap();
        assert_eq!(decode_zip_name(&record.name, record.flags & 0x800 != 0, &record.extra).unwrap(), file.name());
    }
    assert_eq!(name_crc32(b"123456789"), 0xcbf43926);
}

#[test]
fn unicode_path_rejects_bad_crc_and_utf8_like_zip() {
    let mut bad_crc = Record::new(b"a", 0, b"").unicode(1, b"a", b"b");
    bad_crc.extra[5] ^= 1;
    for r in [bad_crc, Record::new(b"a", 0, b"").unicode(1, b"a", b"\xff")] {
        assert!(decode_zip_name(&r.name, false, &r.extra).is_none());
        assert!(zip::ZipArchive::new(Cursor::new(build(&[r]))).is_err());
    }
}

#[test]
fn directory_count_residual_is_signed_and_ignores_truncation() {
    assert_eq!(directory_residual(6, 4, 2, false), Some(0));
    assert_eq!(directory_residual(7, 4, 2, false), Some(1));
    assert_eq!(directory_residual(5, 4, 2, false), Some(-1));
    assert_eq!(directory_residual(7, 4, 2, true), None);
    assert_eq!(directory_residual(5, 4, 2, true), None);
}

/// The planner for the archive of `records`, under `limits`, or `None` when it keeps the old path.
fn planned(records: &[Record], limits: &crate::Limits) -> Option<(usize, Vec<usize>, usize)> {
    let bytes = build(records);
    let zip = zip::ZipArchive::new(Cursor::new(bytes.as_slice())).unwrap();
    let selection = find_eocd(&bytes).unwrap();
    let dir = central_directory(&bytes, limits.entries, &selection).unwrap();
    plan_twins(&bytes, &zip, &dir, limits).map(|p| (p.directory.names.len(), p.read_order, p.counts.len()))
}

/// The singleton directory the twin walk keeps holds one record per reader key, however many raw
/// records repeat one name.
#[test]
fn twin_walk_retains_one_record_per_key() {
    let mut records = vec![Record::new(b"a.xml", 0, b"<a/>"), Record::new(b"b.xml", 0, b"<b/>")];
    records.extend((0..40).map(|_| Record::new(b"c.xml", 0, b"<c/>")));
    let (names, order, groups) = planned(&records, &crate::Limits::default()).expect("one exact group");
    assert_eq!((names, groups), (3, 1));
    // Singles in reader order, then the repeated name.
    assert_eq!(order, vec![0, 1, 2]);
}

/// C1: the walk is refused before any state is built when the raw count or the key count is not
/// at most `cap - 1`, however few keys the records name.
#[test]
fn twin_walk_refuses_counts_past_the_cap_before_any_state() {
    let mut records = vec![Record::new(b"a.xml", 0, b"<a/>")];
    records.extend((0..20_001).map(|_| Record::new(b"c.xml", 0, b"<c/>")));
    assert!(planned(&records, &crate::Limits::default()).is_none(), "20,002 raw records name two keys");
    let at = |raw: usize| {
        let mut records = vec![Record::new(b"a.xml", 0, b"<a/>")];
        records.extend((1..raw).map(|_| Record::new(b"c.xml", 0, b"<c/>")));
        planned(&records, &crate::Limits { entries: 5, ..crate::Limits::default() }).is_some()
    };
    assert!(at(4) && !at(5), "R = cap - 1 is inside, R = cap is not");
}

#[test]
fn canonical_tail_rewrites_a_partial_local_offset() {
    let window = 22 + 0xFFFF + 76;
    let name = [b't'; 64];
    // Synthetic stored data puts the original offset above 16 MiB, so even its highest byte
    // differs from the canonical offset of zero when the second record is moved to the front.
    let body = vec![0; 1 << 24];
    let suffixes = [43, 44, 45].map(|skip| {
        let padding_name = vec![b'p'; window + skip - (22 + 2 * 46 + name.len())];
        let padding_central_len = 46 + padding_name.len();
        let bytes = build(&[Record::new(padding_name, 0, &body), Record::new(name, 0, b"")]);
        let selection = find_eocd(&bytes).unwrap();
        let dir = central_directory(&bytes, 3, &selection).unwrap();
        let first = usize::try_from(dir.start).unwrap();
        let tail = canonical_tail(&bytes, &dir, &[(first, 1), (first + padding_central_len, 1)], &[1, 0]).unwrap();
        assert_eq!(tail.len(), window);
        tail[..46 - skip].to_vec()
    });
    assert_eq!(suffixes, [vec![0; 3], vec![0; 2], vec![0]]);
}
