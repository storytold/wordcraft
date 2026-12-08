//! Unit tests for the shared MCE namespace classification tables and streaming projector (#8848).

use std::collections::HashSet;

use crate::mce::{
    IGNORABLE_KEPT, IGNORABLE_STRIP_MEASURED, IgnorableAction, REQUIRES_SUPPORTED, REQUIRES_UNSUPPORTED_MEASURED, RequiresSupport,
    classify_ignorable, classify_requires,
};

/// All 35 measured `mc:Choice/@Requires` census rows from 2026-12-04
/// (`verdicts2-run-20261204-133051.jsonl` + refusal re-probe `verdicts2-run-20261204-133709.jsonl`),
/// pairing `(row_number, uri, supported)`.
const CENSUS_ROWS: &[(u8, &str, bool)] = &[
    (1, "http://schemas.openxmlformats.org/drawingml/2006/main", true),
    (2, "http://schemas.openxmlformats.org/drawingml/2006/picture", true),
    (3, "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing", true),
    (4, "http://schemas.openxmlformats.org/wordprocessingml/2006/main", true),
    (5, "http://schemas.microsoft.com/office/word/2010/wordprocessingCanvas", true),
    (6, "http://schemas.microsoft.com/office/word/2010/wordprocessingShape", true),
    (7, "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup", true),
    (8, "http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing", true),
    (9, "http://schemas.microsoft.com/office/word/2010/wordml", true),
    (10, "http://schemas.microsoft.com/office/word/2012/wordml", true),
    (11, "http://schemas.microsoft.com/office/word/2015/wordml/symex", true),
    (12, "http://schemas.microsoft.com/office/word/2016/wordml/cid", true),
    (13, "http://schemas.microsoft.com/office/drawing/2010/slicer", true),
    (14, "http://schemas.microsoft.com/office/drawing/2012/chartStyle", true),
    (15, "http://schemas.microsoft.com/office/drawing/2013/main/command", true),
    (16, "http://schemas.microsoft.com/office/drawing/2014/chartex", true),
    (17, "http://schemas.microsoft.com/office/drawing/2015/9/8/chartex", true),
    (18, "http://schemas.microsoft.com/office/drawing/2016/5/9/chartex", true),
    (19, "http://schemas.microsoft.com/office/drawing/2016/5/10/chartex", true),
    (20, "http://schemas.microsoft.com/office/drawing/2016/5/11/chartex", false),
    (21, "http://schemas.microsoft.com/office/drawing/2016/5/12/chartex", true),
    (22, "http://schemas.microsoft.com/office/drawing/2016/5/13/chartex", true),
    (23, "http://schemas.microsoft.com/office/drawing/2017/3/21/chartex", false),
    (24, "http://schemas.microsoft.com/office/drawing/2008/1/11/chartex", false),
    (25, "http://schemas.microsoft.com/office/word/2006/wordml12", false),
    (26, "http://schemas.openxmlformats.org/drawingml/2006/chart", true),
    (27, "http://schemas.openxmlformats.org/drawingml/2006/chartDrawing", true),
    (28, "http://schemas.openxmlformats.org/drawingml/2006/diagram", true),
    (29, "http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing", true),
    (30, "http://schemas.openxmlformats.org/officeDocument/2006/relationships", true),
    (31, "http://schemas.microsoft.com/office/mac/word/2011/1", false),
    (32, "http://schemas.microsoft.com/office/mac/word/2012/1", false),
    (33, "http://schemas.microsoft.com/office/powerpoint/2010/main", true),
    (34, "http://schemas.microsoft.com/office/excel/2010/spreadsheetDrawing", true),
    (35, "urn:example.com/definitely-not-a-word-namespace", false),
];

const CHARTEX_2016_5_11: &str = "http://schemas.microsoft.com/office/drawing/2016/5/11/chartex";

#[test]
fn requires_census_all_35_rows_match_measured_verdicts() {
    assert_eq!(CENSUS_ROWS.len(), 35);
    assert_eq!(REQUIRES_SUPPORTED.len(), 28);
    assert_eq!(REQUIRES_UNSUPPORTED_MEASURED.len(), 7);

    let supported_set: HashSet<&str> = REQUIRES_SUPPORTED.iter().copied().collect();
    let unsupported_set: HashSet<&str> = REQUIRES_UNSUPPORTED_MEASURED.iter().copied().collect();
    assert_eq!(supported_set.len(), 28, "REQUIRES_SUPPORTED must have no duplicates");
    assert_eq!(unsupported_set.len(), 7, "REQUIRES_UNSUPPORTED_MEASURED must have no duplicates");
    assert!(supported_set.is_disjoint(&unsupported_set), "supported and unsupported tables must be disjoint");

    let mut supported_count = 0usize;
    let mut unsupported_count = 0usize;
    for &(row, uri, expected_supported) in CENSUS_ROWS {
        let got = classify_requires(uri.as_bytes());
        if expected_supported {
            supported_count += 1;
            assert!(got == RequiresSupport::Supported, "census row #{row} ({uri}) must be Supported");
            assert!(supported_set.contains(uri), "census row #{row} ({uri}) missing from REQUIRES_SUPPORTED");
        } else {
            unsupported_count += 1;
            assert!(got == RequiresSupport::Unsupported, "census row #{row} ({uri}) must be Unsupported");
            assert!(unsupported_set.contains(uri), "census row #{row} ({uri}) missing from REQUIRES_UNSUPPORTED_MEASURED");
        }
    }
    assert_eq!(supported_count, 28);
    assert_eq!(unsupported_count, 7);
}

#[test]
fn unlisted_uris_are_definite_unsupported_for_requires_and_strip_for_ignorable() {
    for uri in [
        "urn:example:unknown",
        "urn:example:invented-namespace",
        "http://example.com/custom/ns",
        // Case-mismatched variant of a supported URI must not match.
        "http://schemas.openxmlformats.org/wordprocessingml/2006/MAIN",
        // Prefix-extended variant of a supported URI must not match.
        "http://schemas.openxmlformats.org/wordprocessingml/2006/main/extra",
        // Empty URI.
        "",
    ] {
        assert!(classify_requires(uri.as_bytes()) == RequiresSupport::Unsupported, "unlisted URI {uri:?} must be Unsupported for Requires");
        assert!(classify_ignorable(uri.as_bytes()) == IgnorableAction::Strip, "unlisted URI {uri:?} must Strip under mc:Ignorable");
    }
}

#[test]
fn ignorable_table_splits_from_requires_on_chartex_2016_5_11_only() {
    let kept_set: HashSet<&str> = IGNORABLE_KEPT.iter().copied().collect();
    let strip_set: HashSet<&str> = IGNORABLE_STRIP_MEASURED.iter().copied().collect();
    assert_eq!(IGNORABLE_KEPT.len(), 29);
    assert_eq!(kept_set.len(), 29, "IGNORABLE_KEPT must have no duplicates");
    assert_eq!(IGNORABLE_STRIP_MEASURED.len(), 6);
    assert_eq!(strip_set.len(), 6, "IGNORABLE_STRIP_MEASURED must have no duplicates");
    assert!(kept_set.is_disjoint(&strip_set), "IGNORABLE_KEPT and IGNORABLE_STRIP_MEASURED must be disjoint");

    // Critic-probe P2/P2c exception: unsupported in Requires, KEPT in Ignorable.
    assert!(classify_requires(CHARTEX_2016_5_11.as_bytes()) == RequiresSupport::Unsupported);
    assert!(classify_ignorable(CHARTEX_2016_5_11.as_bytes()) == IgnorableAction::Keep);

    // Every Requires-supported URI is also kept under mc:Ignorable.
    for &uri in REQUIRES_SUPPORTED {
        assert!(classify_ignorable(uri.as_bytes()) == IgnorableAction::Keep, "supported URI {uri} must be Keep under mc:Ignorable");
    }

    // All 6 other census-unsupported URIs (N1-N6) strip under mc:Ignorable.
    for &uri in IGNORABLE_STRIP_MEASURED {
        assert!(classify_requires(uri.as_bytes()) == RequiresSupport::Unsupported, "N1-N6 URI {uri} must be Unsupported for Requires");
        assert!(classify_ignorable(uri.as_bytes()) == IgnorableAction::Strip, "N1-N6 URI {uri} must Strip under mc:Ignorable");
    }

    // The 7 measured unsupported URIs partition into {chartex 2016/5/11} and the 6 N1-N6 strip URIs.
    let mut partition = strip_set;
    partition.insert(CHARTEX_2016_5_11);
    let req_unsup: HashSet<&str> = REQUIRES_UNSUPPORTED_MEASURED.iter().copied().collect();
    assert_eq!(partition, req_unsup);
}
