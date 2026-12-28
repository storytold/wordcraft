use super::*;
#[path = "../tests/common/raw_zip.rs"]
mod raw_zip;
use raw_zip::{Record, build};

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
        let mut archive = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
        let start = archive.central_directory_start();
        let file = archive.by_index(0).unwrap();
        let central = central_record(&bytes, start as usize).unwrap();
        let (_, _, name, utf8) = reader_accepts_central_record(&central, start).unwrap();
        assert_eq!(decode_zip_name(name, utf8), file.name());
    }
    assert_eq!(name_crc32(b"123456789"), 0xcbf43926);
}

#[test]
fn unicode_path_rejects_bad_crc_and_utf8_like_zip() {
    let mut bad_crc = Record::new(b"a", 0, b"").unicode(1, b"a", b"b");
    bad_crc.extra[5] ^= 1;
    for r in [bad_crc, Record::new(b"a", 0, b"").unicode(1, b"a", b"\xff")] {
        let bytes = build(&[r]);
        let start = u32_at(&bytes, bytes.len() - 6).unwrap();
        let central = central_record(&bytes, start as usize).unwrap();
        assert!(reader_accepts_central_record(&central, u64::from(start)).is_none());
        assert!(zip::ZipArchive::new(Cursor::new(bytes)).is_err());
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

#[test]
fn unicode_comment_crc_matches_the_decoded_reader_bytes() {
    let raw: Vec<u8> = (0..=255).cycle().take(777).collect();
    for utf8 in [false, true] {
        let decoded = decode_zip_name(&raw, utf8);
        assert_eq!(decoded_comment_crc32(&raw, utf8), raw_zip::crc32(decoded.as_bytes()));
    }
    for end in [0, 1, 7, 8, 9, 255, 256, 257, raw.len()] {
        assert_eq!(name_crc32(&raw[..end]), raw_zip::crc32(&raw[..end]));
    }
}

/// Each Unicode Comment field checks the comment as the earlier ones replaced it, as the reader does.
#[test]
fn unicode_comment_fields_chain_like_zip() {
    for (second_checks, accepted) in [(b"b", true), (b"a", false)] {
        let mut record = Record::new(b"n", 0, b"");
        for (current, replacement) in [(b"a", b"b"), (second_checks, b"c")] {
            record.extra.extend(0x6375u16.to_le_bytes());
            record.extra.extend(6u16.to_le_bytes());
            record.extra.push(1);
            record.extra.extend(raw_zip::crc32(current).to_le_bytes());
            record.extra.extend(replacement);
        }
        // The writer emits no comments: splice one byte in after the single central record.
        let mut bytes = build(&[record]);
        let start = u32_at(&bytes, bytes.len() - 6).unwrap();
        bytes.insert(bytes.len() - 22, b'a');
        bytes[start as usize + 32] = 1;
        let size_at = bytes.len() - 10;
        let size = u32_at(&bytes, size_at).unwrap() + 1;
        bytes[size_at..size_at + 4].copy_from_slice(&size.to_le_bytes());

        let central = central_record(&bytes, start as usize).unwrap();
        assert_eq!(reader_accepts_central_record(&central, u64::from(start)).is_some(), accepted);
        assert_eq!(zip::ZipArchive::new(Cursor::new(bytes)).is_ok(), accepted);
    }
}
