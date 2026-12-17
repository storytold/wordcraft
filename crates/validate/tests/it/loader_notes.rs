//! The entry loop's coverage notes go to the report as they occur. Past the note cap the report keeps
//! the first notes in entry order and ends with the one truncation marker.
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../common/raw_zip.rs"]
mod raw_zip;

use raw_zip::{Record, build};
use wordcraft_validate::{Verdict, validate_bytes};

#[test]
fn skipped_entries_past_the_note_cap_keep_entry_order_and_one_marker() {
    // The encrypted flag makes every entry fail to open, so each one yields a note naming it.
    let records: Vec<Record> = (0..10_050).map(|i| Record::new(format!("p{i:05}.bin"), 1, b"x")).collect();
    let report = validate_bytes(&build(&records));
    let notes = &report.coverage_notes;
    assert_eq!(notes.len(), 10_000, "notes are capped");
    assert_eq!(notes.iter().filter(|n| n.contains("coverage-note budget exhausted")).count(), 1);
    assert!(notes.last().unwrap().contains("coverage-note budget exhausted"));
    let named: Vec<usize> = notes.iter().filter_map(|n| n.split("(p").nth(1)?.get(..5)?.parse().ok()).collect();
    assert!(named.len() > 9_000 && named.windows(2).all(|w| w[0] < w[1]), "entry notes keep entry order");
    assert_eq!(named[0], 0);
    assert_ne!(report.verdict, Verdict::Pass);
}
