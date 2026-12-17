//! #11190 review: an exact-twin package is admitted only if the canonical singleton it collapses to
//! has an undisputed directory. The singleton is shorter, so its tail search window can reach
//! bytes the original's window did not (an embedded archive's footer).
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../common/raw_zip.rs"]
mod raw_zip;

use raw_zip::{Record, build};
use wordcraft_validate::{Report, validate_bytes};

/// An ordinary small ZIP, stored as one member of the outer package.
fn embedded() -> Vec<u8> {
    build(&[Record::new("e.txt", 0, b"hello")])
}

fn outer(twin: bool, body_len: usize) -> Vec<u8> {
    let x: Vec<u8> = (0..body_len).map(|i| b'a' + (i % 7) as u8).collect();
    let mut records = vec![Record::new("inner.zip", 0, embedded()), Record::new("x.bin", 0, &x)];
    if twin {
        records.push(Record::new("x.bin", 0, &x));
    }
    build(&records)
}

fn notes(r: &Report) -> Vec<String> {
    r.coverage_notes.clone()
}

const ADMITTED: &str = "duplicate records for x.bin: both records were examined and are byte-identical";
const BASE_PATH: &str = "duplicate records for x.bin: the other record's content was not examined; dependent absence checks were skipped";

/// The singleton's footer search reaches the embedded archive's footer (the original's did not), so
/// the singleton's directory is disputed. The twin package is then not admitted: it takes the path
/// it always took (the oracle, `fad5d0021`, reports the base-path note and `PKG-NO-CONTENT-TYPES`).
#[test]
fn twin_package_whose_singleton_directory_is_disputed_keeps_the_base_path() {
    let single = validate_bytes(&outer(false, 40 * 1024));
    assert!(notes(&single).iter().any(|n| n.contains("disagree with the reader")), "the construction must dispute the singleton: {single:?}");
    let twin = validate_bytes(&outer(true, 40 * 1024));
    assert_eq!(notes(&twin), vec![BASE_PATH.to_string()], "{twin:?}");
    assert!(twin.findings.iter().any(|f| f.rule == "PKG-NO-CONTENT-TYPES"), "{twin:?}");
}

/// Control: with the footer outside the singleton's window too, the singleton is undisputed and the
/// twin package is still admitted.
#[test]
fn twin_package_whose_singleton_directory_is_undisputed_is_admitted() {
    let single = validate_bytes(&outer(false, 70 * 1024));
    assert!(!notes(&single).iter().any(|n| n.contains("disagree with the reader")), "{single:?}");
    let twin = validate_bytes(&outer(true, 70 * 1024));
    assert_eq!(notes(&twin), vec![ADMITTED.to_string()], "{twin:?}");
}
