#[path = "../common/mod.rs"]
mod common;

use wordcraft_validate::{Report, Severity, Verdict};

/// Non-header coverage notes from `report`, excluding the Sol B header-rule withholdings.
pub(crate) fn non_header_notes(report: &Report) -> Vec<&str> {
    report.coverage_notes.iter().map(String::as_str).filter(|note| !wordcraft_validate::is_header_withholding_note(note)).collect()
}

/// Assert that `report` has no Corrupt/Error findings and zero non-header coverage loss:
/// its `Incomplete` verdict comes strictly from the three withheld Sol B header rules.
pub(crate) fn assert_header_withheld_clean(report: &Report) {
    assert_eq!(report.verdict, Verdict::Incomplete, "expected Incomplete (Sol B header withholding): {report:?}");
    assert!(
        report.findings.iter().all(|f| !matches!(f.severity, Severity::Corrupt | Severity::Error)),
        "unexpected Corrupt/Error findings: {report:?}"
    );
    let extra = non_header_notes(report);
    assert!(extra.is_empty(), "unexpected non-header coverage notes: {extra:?}\n{report:?}");
    assert_eq!(report.header_withholdings.len(), 3, "expected 3 Sol B header withholdings: {report:?}");
}

/// Assert that `report` has no Corrupt/Error findings and its `Incomplete` verdict reflects
/// Sol B header withholding (allowing callers with informational non-header notes to check them).
pub(crate) fn assert_header_withheld_no_errors(report: &Report) {
    assert_eq!(report.verdict, Verdict::Incomplete, "expected Incomplete (Sol B header withholding): {report:?}");
    assert!(
        report.findings.iter().all(|f| !matches!(f.severity, Severity::Corrupt | Severity::Error)),
        "unexpected Corrupt/Error findings: {report:?}"
    );
    assert_eq!(report.header_withholdings.len(), 3, "expected 3 Sol B header withholdings: {report:?}");
}

mod alt_entity_expansion;
mod ambiguous_sources;
mod coreprop_timestamp;
mod doctype_ownership;
mod entry_point_profiles;
mod owner_roles;
mod partial_glossary_discovery;
mod partial_root_discovery;
mod representation;
mod round20;
mod round20_recording;
mod round21;
mod round21_recording;
mod round22;
mod round23;
mod selected_sources;
mod sol_b;
mod validate;
mod whole_surface;
