#[path = "../common/mod.rs"]
mod common;

use wordcraft_validate::{OUTSIDE_MEASURED_SCOPE_REASON, Report, Severity, Verdict, format_header_withholding};

/// Non-header coverage notes from `report`, excluding the Sol B header-rule withholdings.
pub(crate) fn non_header_notes(report: &Report) -> Vec<&str> {
    report.coverage_notes.iter().map(String::as_str).filter(|note| !wordcraft_validate::is_header_withholding_note(note)).collect()
}

/// Assert the exact ordered three unmeasured Sol B header withholdings (with matching coverage
/// notes, zero header findings, and zero `checks_run` credit).
pub(crate) fn assert_unmeasured_header_withholdings(report: &Report) {
    let rules: Vec<&str> = report.header_withholdings.iter().map(|w| w.rule).collect();
    assert_eq!(
        rules,
        ["PKG-ZIP-VERSION-NEEDED", "PKG-DUP-ENTRY", "PKG-CASE-COLLISION"],
        "expected exact ordered Sol B header withholdings: {report:?}"
    );
    for w in &report.header_withholdings {
        assert_eq!(w.row, None, "expected unmeasured miss (row=None): {w:?}");
        assert_eq!(w.reason, OUTSIDE_MEASURED_SCOPE_REASON, "expected outside-scope reason: {w:?}");
        assert!(!report.checks_run.contains(&w.rule), "withheld rule must not receive checks_run credit: {report:?}");
        assert!(!report.findings.iter().any(|f| f.rule == w.rule), "withheld rule must not emit a finding: {report:?}");
        let formatted = format_header_withholding(w);
        assert!(report.coverage_notes.contains(&formatted), "missing formatted withholding note {formatted:?}: {report:?}");
    }
}

/// Assert that a complete unmeasured control returns `Verdict::Pass` with zero Corrupt/Error
/// findings, zero non-header coverage notes, and exact rule-scoped Sol B header withholdings.
pub(crate) fn assert_header_withheld_pass_clean(report: &Report) {
    assert_eq!(report.verdict, Verdict::Pass, "expected Pass with rule-scoped header withholding: {report:?}");
    assert!(
        report.findings.iter().all(|f| !matches!(f.severity, Severity::Corrupt | Severity::Error)),
        "unexpected Corrupt/Error findings: {report:?}"
    );
    let extra = non_header_notes(report);
    assert!(extra.is_empty(), "unexpected non-header coverage notes: {extra:?}\n{report:?}");
    assert_unmeasured_header_withholdings(report);
}

/// Assert that an unmeasured archive returns `Verdict::Pass` with zero Corrupt/Error findings and
/// exact rule-scoped Sol B header withholdings, allowing informational non-header notes.
pub(crate) fn assert_header_withheld_pass(report: &Report) {
    assert_eq!(report.verdict, Verdict::Pass, "expected Pass with rule-scoped header withholding: {report:?}");
    assert!(
        report.findings.iter().all(|f| !matches!(f.severity, Severity::Corrupt | Severity::Error)),
        "unexpected Corrupt/Error findings: {report:?}"
    );
    assert_unmeasured_header_withholdings(report);
}

/// Assert that an unmeasured archive with a real coverage gap returns `Verdict::Incomplete`, zero
/// Corrupt/Error findings, at least one non-header coverage note, and exact header withholdings.
pub(crate) fn assert_header_withheld_incomplete(report: &Report) {
    assert_eq!(report.verdict, Verdict::Incomplete, "expected Incomplete from real coverage gap: {report:?}");
    assert!(
        report.findings.iter().all(|f| !matches!(f.severity, Severity::Corrupt | Severity::Error)),
        "unexpected Corrupt/Error findings: {report:?}"
    );
    assert!(!non_header_notes(report).is_empty(), "Incomplete must carry a non-header gap explanation: {report:?}");
    assert_unmeasured_header_withholdings(report);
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
