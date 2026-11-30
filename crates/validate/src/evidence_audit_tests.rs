//! Pure-Rust machine-checked evidence-grading verifier for `wordcraft-validate`.
//!
//! Validates `RULES ∪ SITE_GRADES ∪ DOCTYPE_CELLS` against the parallel `PROVENANCE` table,
//! the verified run records in `corpus/evidence.json`, the human record in `corpus/EVIDENCE.md`,
//! and the ratcheted `LEGACY_DEBT` table. No subprocesses or external interpreters are invoked.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use serde::Deserialize;

use crate::{DOCTYPE_CELLS, DoctypeCell, DoctypeFormKey, DoctypeRole, Evidence, RULES, SITE_GRADES, Severity};

const EVIDENCE_JSON: &str = include_str!("../corpus/evidence.json");
const EVIDENCE_MD: &str = include_str!("../corpus/EVIDENCE.md");
const LIB_RS: &str = include_str!("lib.rs");
const SCAN_RS: &str = include_str!("scan.rs");
const PACKAGE_RS: &str = include_str!("package.rs");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub(crate) enum Consumer {
    #[serde(rename = "WordWeb")]
    Web,
    #[serde(rename = "WordWindows")]
    Windows,
    #[serde(rename = "WordMac")]
    Mac,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub(crate) enum Outcome {
    RefusedOpen,
    RefusedEdit,
    CorruptionBanner,
    HangOrTimeout,
    SilentContentLoss,
    Tolerated,
    NotJudgeable,
}

impl Outcome {
    fn is_adverse(self) -> bool {
        matches!(self, Self::RefusedOpen | Self::RefusedEdit | Self::CorruptionBanner | Self::HangOrTimeout | Self::SilentContentLoss)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub(crate) enum Control {
    Clean,
    Failed,
    NotApplicable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Isolation {
    OneFactor,
    CombinedSet,
}

/// Closed vocabulary of pure by-construction integrity invariants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConstructionKind {
    UnreadableContainer,
    MissingPackageManifest,
    UnparseableXml,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Basis {
    Measured { probes: &'static [&'static str], isolation: Isolation, spec: Option<&'static str> },
    Spec { citation: &'static str, tolerated_probes: &'static [&'static str] },
    Construction { kind: ConstructionKind, why: &'static str },
    Inferred { rationale: &'static str, field_report: Option<&'static str> },
    Interim { owes: &'static str, added: &'static str, spec: Option<&'static str> },
}

impl Basis {
    fn label(self) -> &'static str {
        match self {
            Self::Measured { .. } => "Measured",
            Self::Spec { .. } => "Spec",
            Self::Construction { .. } => "Construction",
            Self::Inferred { .. } => "Inferred",
            Self::Interim { .. } => "Interim",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct EvidenceRegistry {
    pub schema_version: u32,
    pub records: Vec<EvidenceRecord>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct EvidenceRecord {
    pub id: String,
    pub shape_key: String,
    #[serde(default)]
    pub combined_shapes: Vec<String>,
    pub consumer: Consumer,
    pub build: Option<String>,
    pub date: String,
    pub outcome: Outcome,
    pub control: Control,
    pub fixture_path: Option<String>,
    pub fixture_sha256: Option<String>,
    pub record_ref: Option<String>,
    pub evidence_md_anchor: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GradeEntry {
    pub rule: String,
    pub variant: String,
    pub severity: Severity,
    pub evidence: Evidence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProvenanceEntry {
    pub rule: &'static str,
    pub variant: &'static str,
    pub basis: Basis,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LegacyDebtKind {
    ErrorOnInferred,
    ErrorOnSpec,
    MissingObservedRecord,
    DoctypeByConstructionWarning,
}

impl LegacyDebtKind {
    fn is_error_class(self) -> bool {
        matches!(self, Self::ErrorOnInferred | Self::ErrorOnSpec | Self::MissingObservedRecord)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LegacyDebtEntry {
    pub rule: &'static str,
    pub variant: &'static str,
    pub tracking_issue: &'static str,
    pub added: &'static str,
    pub kind: LegacyDebtKind,
    pub reason: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RatchetPolicy {
    pub cutoff_date: &'static str,
    pub error_cap: usize,
    pub companion_cap: usize,
    pub expected_interim_count: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Violation {
    pub rule: String,
    pub variant: String,
    pub invariant: &'static str,
    pub message: String,
}

impl std::fmt::Display for Violation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] ({}, {}): {}", self.invariant, self.rule, self.variant, self.message)
    }
}

pub(crate) fn doctype_role_slug(role: DoctypeRole) -> &'static str {
    match role {
        DoctypeRole::MainDocument => "main-document",
        DoctypeRole::Settings => "settings",
        DoctypeRole::Styles => "styles",
        DoctypeRole::StylesWithEffects => "styles-with-effects",
        DoctypeRole::FontTable => "font-table",
        DoctypeRole::Theme => "theme",
        DoctypeRole::Numbering => "numbering",
        DoctypeRole::Header => "header",
        DoctypeRole::Footer => "footer",
        DoctypeRole::Footnotes => "footnotes",
        DoctypeRole::Endnotes => "endnotes",
        DoctypeRole::Comments => "comments",
        DoctypeRole::Glossary => "glossary",
        DoctypeRole::Chart => "chart",
        DoctypeRole::CustomXmlItem => "custom-xml-item",
        DoctypeRole::CoreProperties => "core-properties",
        DoctypeRole::CommentsExtended => "comments-extended",
        DoctypeRole::CommentsIds => "comments-ids",
        DoctypeRole::People => "people",
        DoctypeRole::DiagramData => "diagram-data",
        DoctypeRole::LabelInfo => "label-info",
        DoctypeRole::WebExtension => "web-extension",
        DoctypeRole::DiagramLayout => "diagram-layout",
        DoctypeRole::DiagramColors => "diagram-colors",
        DoctypeRole::DiagramQuickStyle => "diagram-quickstyle",
        DoctypeRole::XhtmlAltChunk => "xhtml-altchunk",
        DoctypeRole::PackageRels => "package-rels",
        DoctypeRole::MainDocumentRels => "main-document-rels",
        DoctypeRole::ChartRels => "chart-rels",
        DoctypeRole::CustomXmlItemRels => "custom-xml-item-rels",
        DoctypeRole::HeaderRels => "header-rels",
        DoctypeRole::FooterRels => "footer-rels",
        DoctypeRole::EndnotesRels => "endnotes-rels",
        DoctypeRole::CommentsRels => "comments-rels",
        DoctypeRole::FootnotesRels => "footnotes-rels",
    }
}

pub(crate) fn doctype_form_slug(form: DoctypeFormKey) -> &'static str {
    match form {
        DoctypeFormKey::InternalEntity => "internal-entity",
        DoctypeFormKey::InternalAttlist => "internal-attlist",
        DoctypeFormKey::ExternalSystem => "external-system",
        DoctypeFormKey::ExternalPublic => "external-public",
    }
}

pub(crate) fn doctype_cell_variant(cell: &DoctypeCell) -> String {
    format!("{}/{}", doctype_role_slug(cell.role), doctype_form_slug(cell.form))
}

pub(crate) fn collect_live_grades() -> Vec<GradeEntry> {
    let mut out = Vec::new();
    for spec in RULES {
        // XML-DOCTYPE is 100% cell-graded through DOCTYPE_CELLS + XML_DOCTYPE_UNMEASURED;
        // source_sealing_forbids_unregistered_specs_or_direct_finding_construction verifies zero
        // Acc::add(&XML_DOCTYPE) call sites.
        if spec.id == "XML-DOCTYPE" {
            continue;
        }
        out.push(GradeEntry { rule: spec.id.to_string(), variant: "default".to_string(), severity: spec.severity, evidence: spec.evidence });
    }
    for &(variant, grade) in SITE_GRADES {
        out.push(GradeEntry { rule: grade.rule.to_string(), variant: variant.to_string(), severity: grade.severity, evidence: grade.evidence });
    }
    for cell in DOCTYPE_CELLS {
        out.push(GradeEntry {
            rule: "XML-DOCTYPE".to_string(),
            variant: doctype_cell_variant(cell),
            severity: cell.severity,
            evidence: cell.evidence,
        });
    }
    out
}

fn is_valid_issue_ref(s: &str) -> bool {
    let Some(digits) = s.strip_prefix('#') else { return false };
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn is_valid_iso_date(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let Ok(y) = s[0..4].parse::<u32>() else { return false };
    let Ok(m) = s[5..7].parse::<u32>() else { return false };
    let Ok(d) = s[8..10].parse::<u32>() else { return false };
    (2020..=2100).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d)
}

fn is_valid_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn shape_key(rule: &str, variant: &str) -> String {
    format!("{rule}::{variant}")
}

fn push_violation(out: &mut Vec<Violation>, rule: &str, variant: &str, invariant: &'static str, message: String) {
    out.push(Violation { rule: rule.to_string(), variant: variant.to_string(), invariant, message });
}

/// Validate `evidence.json` structural integrity, anchor presence in `EVIDENCE.md`, and on-disk
/// fixture existence.
pub(crate) fn check_registry(registry: &EvidenceRegistry, evidence_md: &str, crate_root: &Path) -> Vec<Violation> {
    let mut violations = Vec::new();
    if registry.schema_version != 1 {
        push_violation(
            &mut violations,
            "<registry>",
            "schema_version",
            "REG-SCHEMA",
            format!("unsupported evidence.json schema_version {}; expected 1", registry.schema_version),
        );
    }
    let mut seen_ids = HashSet::new();
    for rec in &registry.records {
        check_record(rec, evidence_md, crate_root, &mut seen_ids, &mut violations);
    }
    violations
}

fn check_record<'a>(rec: &'a EvidenceRecord, evidence_md: &str, crate_root: &Path, seen_ids: &mut HashSet<&'a str>, violations: &mut Vec<Violation>) {
    if rec.id.trim().is_empty() || !seen_ids.insert(rec.id.as_str()) {
        push_violation(violations, "<registry>", &rec.id, "REG-ID", format!("duplicate or empty record id {:?} in evidence.json", rec.id));
    }
    if !rec.shape_key.contains("::") {
        push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-SHAPE",
            format!("record {:?} ({:?}) has malformed shape_key {:?}; expected '<rule_id>::<variant>'", rec.id, rec.consumer, rec.shape_key),
        );
    }
    if rec.build.as_deref().is_some_and(|b| b.trim().is_empty()) {
        push_violation(violations, "<registry>", &rec.id, "REG-BUILD", format!("record {:?} has blank build string; use null when unknown", rec.id));
    }
    if !is_valid_iso_date(&rec.date) {
        push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-DATE",
            format!("record {:?} has invalid ISO date {:?}; expected YYYY-MM-DD", rec.id, rec.date),
        );
    }
    if rec.evidence_md_anchor.trim().is_empty() || !evidence_md.contains(&rec.evidence_md_anchor) {
        push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-ANCHOR",
            format!(
                "record {:?} anchor {:?} does not appear in corpus/EVIDENCE.md; remedy: record the real measurement in EVIDENCE.md and match its exact text",
                rec.id, rec.evidence_md_anchor
            ),
        );
    }
    if rec.fixture_path.is_none() && rec.fixture_sha256.is_none() && rec.record_ref.is_none() {
        push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-POINTER",
            format!("record {:?} has none of fixture_path, fixture_sha256, or record_ref", rec.id),
        );
    }
    if let Some(path) = &rec.fixture_path {
        let full = crate_root.join(path);
        if !full.is_file() {
            push_violation(
                violations,
                "<registry>",
                &rec.id,
                "REG-FIXTURE",
                format!("record {:?} fixture_path {:?} does not exist at {}", rec.id, path, full.display()),
            );
        }
    }
    if let Some(sha) = &rec.fixture_sha256
        && !is_valid_sha256(sha)
    {
        push_violation(
            violations,
            "<registry>",
            &rec.id,
            "REG-SHA256",
            format!("record {:?} has invalid fixture_sha256 {:?}; expected 64 lowercase hex chars", rec.id, sha),
        );
    }
}

struct CheckState<'a> {
    records_by_id: HashMap<&'a str, &'a EvidenceRecord>,
    probe_claims: HashMap<&'a str, Vec<(&'a str, &'a str, Isolation)>>,
    debt_used: HashSet<(&'a str, &'a str)>,
    interim_count: usize,
    violations: Vec<Violation>,
}

/// Pure, parameterized evidence-grading checker over grades, provenance, registry, and debt ratchet.
pub(crate) fn check_grades(
    grades: &[GradeEntry],
    provenance: &[ProvenanceEntry],
    registry: &EvidenceRegistry,
    evidence_md: &str,
    legacy_debt: &[LegacyDebtEntry],
    policy: RatchetPolicy,
    crate_root: &Path,
) -> Vec<Violation> {
    let mut state = CheckState {
        records_by_id: registry.records.iter().map(|r| (r.id.as_str(), r)).collect(),
        probe_claims: HashMap::new(),
        debt_used: HashSet::new(),
        interim_count: 0,
        violations: check_registry(registry, evidence_md, crate_root),
    };

    let (grade_map, prov_map) = index_bijection(grades, provenance, &mut state.violations);
    let debt_map = index_and_check_debt(legacy_debt, &grade_map, policy, &mut state.violations);

    for (&(rule, variant), grade) in &grade_map {
        let Some(prov) = prov_map.get(&(rule, variant)) else { continue };
        let debt = debt_map.get(&(rule, variant)).copied();
        check_entry(grade, prov, debt, &mut state);
    }

    check_probe_uniqueness(&state.probe_claims, &state.records_by_id, &mut state.violations);
    check_interim_and_stale_debt(state.interim_count, policy, legacy_debt, &grade_map, &state.debt_used, &mut state.violations);
    state.violations
}

fn index_bijection<'a>(
    grades: &'a [GradeEntry],
    provenance: &'a [ProvenanceEntry],
    violations: &mut Vec<Violation>,
) -> (BTreeMap<(&'a str, &'a str), &'a GradeEntry>, BTreeMap<(&'a str, &'a str), &'a ProvenanceEntry>) {
    let mut grade_map: BTreeMap<(&str, &str), &GradeEntry> = BTreeMap::new();
    for g in grades {
        if grade_map.insert((g.rule.as_str(), g.variant.as_str()), g).is_some() {
            push_violation(violations, &g.rule, &g.variant, "I5-DUP-GRADE", "duplicate (rule, variant) in grade inventory".to_string());
        }
    }
    let mut prov_map: BTreeMap<(&str, &str), &ProvenanceEntry> = BTreeMap::new();
    for p in provenance {
        let key = (p.rule, p.variant);
        if prov_map.insert(key, p).is_some() {
            push_violation(violations, p.rule, p.variant, "I5-DUP-PROV", "duplicate (rule, variant) in PROVENANCE".to_string());
        }
        if !grade_map.contains_key(&key) {
            push_violation(
                violations,
                p.rule,
                p.variant,
                "I5-ORPHAN-PROV",
                "PROVENANCE entry has no matching grade in RULES ∪ SITE_GRADES ∪ DOCTYPE_CELLS; remedy: remove the orphaned entry".to_string(),
            );
        }
    }
    for (&(rule, variant), grade) in &grade_map {
        if !prov_map.contains_key(&(rule, variant)) {
            push_violation(
                violations,
                rule,
                variant,
                "I5-MISSING-PROV",
                format!(
                    "grade ({:?}, {:?}) is missing from PROVENANCE; remedy: add a ProvenanceEntry backed by a real measurement, spec, construction invariant, or Warning-only Interim",
                    grade.severity, grade.evidence
                ),
            );
        }
    }
    (grade_map, prov_map)
}

fn index_and_check_debt<'a>(
    legacy_debt: &'a [LegacyDebtEntry],
    grade_map: &BTreeMap<(&str, &str), &GradeEntry>,
    policy: RatchetPolicy,
    violations: &mut Vec<Violation>,
) -> HashMap<(&'a str, &'a str), &'a LegacyDebtEntry> {
    let mut debt_map: HashMap<(&str, &str), &LegacyDebtEntry> = HashMap::new();
    let mut error_debt_count = 0usize;
    let mut companion_debt_count = 0usize;
    for d in legacy_debt {
        let key = (d.rule, d.variant);
        if !is_valid_issue_ref(d.tracking_issue) {
            push_violation(
                violations,
                d.rule,
                d.variant,
                "DEBT-ISSUE",
                format!("LEGACY_DEBT tracking_issue {:?} must match '#<digits>'", d.tracking_issue),
            );
        }
        if !is_valid_iso_date(d.added) {
            push_violation(violations, d.rule, d.variant, "DEBT-DATE", format!("LEGACY_DEBT added date {:?} must be YYYY-MM-DD", d.added));
        } else if d.added > policy.cutoff_date {
            push_violation(
                violations,
                d.rule,
                d.variant,
                "DEBT-CUTOFF",
                format!(
                    "LEGACY_DEBT entry added on {} is past cutoff {}; new debt is forbidden — measure the rule or downgrade to Warning-only Interim",
                    d.added, policy.cutoff_date
                ),
            );
        }
        if d.reason.trim().is_empty() {
            push_violation(violations, d.rule, d.variant, "DEBT-REASON", "LEGACY_DEBT entry requires a non-empty reason".to_string());
        }
        if debt_map.insert(key, d).is_some() {
            push_violation(violations, d.rule, d.variant, "DEBT-DUP", "duplicate (rule, variant) in LEGACY_DEBT".to_string());
        }
        if !grade_map.contains_key(&key) {
            push_violation(
                violations,
                d.rule,
                d.variant,
                "DEBT-STALE",
                "LEGACY_DEBT entry does not match any live grade; delete it now that the debt is gone".to_string(),
            );
        }
        let grade_is_error = grade_map.get(&key).is_some_and(|g| matches!(g.severity, Severity::Error | Severity::Corrupt));
        if grade_is_error && d.kind.is_error_class() {
            error_debt_count += 1;
        } else {
            companion_debt_count += 1;
        }
    }
    if error_debt_count > policy.error_cap {
        push_violation(
            violations,
            "<legacy-debt>",
            "error_cap",
            "DEBT-CAP",
            format!("Error/Corrupt LEGACY_DEBT count {error_debt_count} exceeds hard cap {}; debt may only shrink", policy.error_cap),
        );
    }
    if companion_debt_count > policy.companion_cap {
        push_violation(
            violations,
            "<legacy-debt>",
            "companion_cap",
            "DEBT-CAP",
            format!("non-Error companion LEGACY_DEBT count {companion_debt_count} exceeds hard cap {}", policy.companion_cap),
        );
    }
    debt_map
}

fn check_entry<'a>(grade: &'a GradeEntry, prov: &'a ProvenanceEntry, debt: Option<&LegacyDebtEntry>, state: &mut CheckState<'a>) {
    let key = (prov.rule, prov.variant);
    let expected_shape = shape_key(prov.rule, prov.variant);
    let is_error_or_corrupt = matches!(grade.severity, Severity::Error | Severity::Corrupt);

    let pair_legal = match (grade.evidence, prov.basis) {
        (Evidence::Observed, Basis::Measured { .. })
        | (Evidence::MsDocumented, Basis::Spec { .. })
        | (Evidence::ByConstruction, Basis::Construction { .. })
        | (Evidence::Inferred, Basis::Inferred { .. })
        | (Evidence::Inferred | Evidence::MsDocumented, Basis::Interim { .. }) => true,
        (Evidence::ByConstruction, Basis::Spec { .. } | Basis::Interim { .. })
            if grade.severity == Severity::Warning && debt.is_some_and(|d| d.kind == LegacyDebtKind::DoctypeByConstructionWarning) =>
        {
            state.debt_used.insert(key);
            true
        }
        _ => false,
    };
    if !pair_legal {
        push_violation(
            &mut state.violations,
            prov.rule,
            prov.variant,
            "PAIR",
            format!(
                "claimed grade ({:?}, {:?}) is incompatible with basis {}; remedy: align the Evidence stamp with the basis or supply the missing basis",
                grade.severity,
                grade.evidence,
                prov.basis.label()
            ),
        );
    }

    match prov.basis {
        Basis::Measured { probes, isolation, .. } => {
            check_measured_basis(grade, prov, probes, isolation, &expected_shape, debt, state);
        }
        Basis::Spec { citation, tolerated_probes } => {
            check_spec_basis(grade, prov, citation, tolerated_probes, &expected_shape, debt, state);
        }
        Basis::Construction { kind: _, why } => {
            if why.trim().is_empty() {
                push_violation(
                    &mut state.violations,
                    prov.rule,
                    prov.variant,
                    "I3-EMPTY-WHY",
                    "Basis::Construction requires a non-empty invariant explanation".to_string(),
                );
            }
        }
        Basis::Inferred { rationale, .. } => {
            if rationale.trim().is_empty() {
                push_violation(
                    &mut state.violations,
                    prov.rule,
                    prov.variant,
                    "I4-EMPTY-RATIONALE",
                    "Basis::Inferred requires a non-empty rationale".to_string(),
                );
            }
            if is_error_or_corrupt {
                if debt.is_some_and(|d| d.kind == LegacyDebtKind::ErrorOnInferred) {
                    state.debt_used.insert(key);
                } else {
                    push_violation(
                        &mut state.violations,
                        prov.rule,
                        prov.variant,
                        "I4-INFERRED-AT-ERROR",
                        format!(
                            "grade ({:?}, Inferred) violates I4: Evidence::Inferred is illegal at Error/Corrupt — add a real adverse measurement or downgrade to Warning",
                            grade.severity
                        ),
                    );
                }
            }
        }
        Basis::Interim { owes, added, .. } => {
            state.interim_count += 1;
            if is_error_or_corrupt {
                push_violation(
                    &mut state.violations,
                    prov.rule,
                    prov.variant,
                    "I4-INTERIM-AT-ERROR",
                    format!(
                        "grade ({:?}, {:?}) rests on Basis::Interim; Interim is Warning-only from day 1 and may never back Error/Corrupt — measure an adverse outcome or downgrade to Warning",
                        grade.severity, grade.evidence
                    ),
                );
            }
            if !is_valid_issue_ref(owes) {
                push_violation(
                    &mut state.violations,
                    prov.rule,
                    prov.variant,
                    "INTERIM-OWES",
                    format!("Basis::Interim owes {:?} must be a concrete issue reference '#<digits>'", owes),
                );
            }
            if !is_valid_iso_date(added) {
                push_violation(
                    &mut state.violations,
                    prov.rule,
                    prov.variant,
                    "INTERIM-DATE",
                    format!("Basis::Interim added {:?} must be YYYY-MM-DD", added),
                );
            }
        }
    }
}

fn check_measured_basis<'a>(
    grade: &GradeEntry,
    prov: &'a ProvenanceEntry,
    probes: &'static [&'static str],
    isolation: Isolation,
    expected_shape: &str,
    debt: Option<&LegacyDebtEntry>,
    state: &mut CheckState<'a>,
) {
    if probes.is_empty() {
        if debt.is_some_and(|d| d.kind == LegacyDebtKind::MissingObservedRecord) {
            state.debt_used.insert((prov.rule, prov.variant));
        } else {
            push_violation(
                &mut state.violations,
                prov.rule,
                prov.variant,
                "I1-EMPTY-PROBES",
                format!(
                    "grade ({:?}, Observed) with Basis::Measured lists zero probes in evidence.json; remedy: add a real run record to corpus/evidence.json or downgrade to Warning-only Interim",
                    grade.severity
                ),
            );
        }
        return;
    }
    let mut any_clean_judgeable = false;
    let mut any_clean_adverse = false;
    for &probe_id in probes {
        state.probe_claims.entry(probe_id).or_default().push((prov.rule, prov.variant, isolation));
        let Some(rec) = state.records_by_id.get(probe_id) else {
            push_violation(
                &mut state.violations,
                prov.rule,
                prov.variant,
                "I1-MISSING-RECORD",
                format!(
                    "Measured probe {:?} does not exist in corpus/evidence.json; remedy: record the real oracle measurement in EVIDENCE.md + evidence.json or downgrade to Warning-only Interim",
                    probe_id
                ),
            );
            continue;
        };
        let shape_matches = match isolation {
            Isolation::OneFactor => rec.shape_key == expected_shape,
            Isolation::CombinedSet => rec.shape_key == expected_shape || rec.combined_shapes.iter().any(|s| s == expected_shape),
        };
        if !shape_matches {
            push_violation(
                &mut state.violations,
                prov.rule,
                prov.variant,
                "I1-SHAPE-MISMATCH",
                format!(
                    "Measured probe {:?} belongs to shape {:?} (combined {:?}), not {:?}; a measurement for another shape cannot satisfy this grade",
                    probe_id, rec.shape_key, rec.combined_shapes, expected_shape
                ),
            );
        }
        if rec.control == Control::Clean && rec.outcome != Outcome::NotJudgeable {
            any_clean_judgeable = true;
            if rec.outcome.is_adverse() {
                any_clean_adverse = true;
            }
        }
    }
    if !any_clean_judgeable {
        push_violation(
            &mut state.violations,
            prov.rule,
            prov.variant,
            "I1b-NOT-JUDGEABLE",
            format!(
                "grade ({:?}, Observed) has no probe with Clean control and a judgeable outcome; NotJudgeable or Failed/NotApplicable controls never satisfy Measured",
                grade.severity
            ),
        );
    } else if matches!(grade.severity, Severity::Error | Severity::Corrupt) && !any_clean_adverse {
        push_violation(
            &mut state.violations,
            prov.rule,
            prov.variant,
            "I1b-TOLERATED-AT-ERROR",
            format!(
                "grade ({:?}, Observed) is backed only by Tolerated probe outcomes; Tolerated backs Warning only — measure an adverse consumer outcome or downgrade to Warning",
                grade.severity
            ),
        );
    }
}

fn check_spec_basis<'a>(
    grade: &GradeEntry,
    prov: &'a ProvenanceEntry,
    citation: &str,
    tolerated_probes: &[&str],
    expected_shape: &str,
    debt: Option<&LegacyDebtEntry>,
    state: &mut CheckState<'a>,
) {
    if citation.trim().is_empty() {
        push_violation(
            &mut state.violations,
            prov.rule,
            prov.variant,
            "I2-EMPTY-CITATION",
            "Basis::Spec requires a non-empty spec citation".to_string(),
        );
    }
    for &probe_id in tolerated_probes {
        let Some(rec) = state.records_by_id.get(probe_id) else {
            push_violation(
                &mut state.violations,
                prov.rule,
                prov.variant,
                "I2-MISSING-TOLERATED",
                format!("Basis::Spec tolerated_probe {:?} does not exist in corpus/evidence.json", probe_id),
            );
            continue;
        };
        if rec.shape_key != expected_shape {
            push_violation(
                &mut state.violations,
                prov.rule,
                prov.variant,
                "I2-SHAPE-MISMATCH",
                format!("Basis::Spec tolerated_probe {:?} has shape_key {:?}, expected {:?}", probe_id, rec.shape_key, expected_shape),
            );
        }
        if rec.control != Control::Clean || rec.outcome != Outcome::Tolerated {
            push_violation(
                &mut state.violations,
                prov.rule,
                prov.variant,
                "I2-NOT-TOLERATED",
                format!(
                    "Basis::Spec tolerated_probe {:?} must have Clean control and Tolerated outcome (got {:?}, {:?})",
                    probe_id, rec.control, rec.outcome
                ),
            );
        }
    }
    if matches!(grade.severity, Severity::Error | Severity::Corrupt) {
        if debt.is_some_and(|d| d.kind == LegacyDebtKind::ErrorOnSpec) {
            state.debt_used.insert((prov.rule, prov.variant));
        } else {
            push_violation(
                &mut state.violations,
                prov.rule,
                prov.variant,
                "I4-SPEC-AT-ERROR",
                format!(
                    "grade ({:?}, {:?}) rests on Basis::Spec alone ({citation}); Error/Corrupt requires Measured or Construction — add a real adverse measurement or downgrade to Warning",
                    grade.severity, grade.evidence
                ),
            );
        }
    }
}

fn check_probe_uniqueness(
    probe_claims: &HashMap<&str, Vec<(&str, &str, Isolation)>>,
    records_by_id: &HashMap<&str, &EvidenceRecord>,
    violations: &mut Vec<Violation>,
) {
    for (&probe_id, claims) in probe_claims {
        let unique_shapes: BTreeSet<(&str, &str)> = claims.iter().map(|&(r, v, _)| (r, v)).collect();
        if unique_shapes.len() <= 1 {
            continue;
        }
        let all_combined = claims.iter().all(|&(_, _, iso)| iso == Isolation::CombinedSet);
        let record_declares_all = records_by_id.get(probe_id).is_some_and(|rec| {
            unique_shapes.iter().all(|&(r, v)| {
                let s = shape_key(r, v);
                rec.shape_key == s || rec.combined_shapes.contains(&s)
            })
        });
        if !all_combined || !record_declares_all {
            for &(r, v) in &unique_shapes {
                push_violation(
                    violations,
                    r,
                    v,
                    "ANTI-GAMING-PROBE-REUSE",
                    format!(
                        "probe {:?} is claimed by multiple shapes {:?} without Isolation::CombinedSet and explicit combined_shapes in evidence.json",
                        probe_id, unique_shapes
                    ),
                );
            }
        }
    }
}

fn check_interim_and_stale_debt(
    interim_count: usize,
    policy: RatchetPolicy,
    legacy_debt: &[LegacyDebtEntry],
    grade_map: &BTreeMap<(&str, &str), &GradeEntry>,
    debt_used: &HashSet<(&str, &str)>,
    violations: &mut Vec<Violation>,
) {
    if let Some(expected) = policy.expected_interim_count
        && interim_count != expected
    {
        push_violation(
            violations,
            "<interim>",
            "count",
            "INTERIM-COUNT",
            format!("Basis::Interim count is {interim_count}, expected visible constant {expected}; update INTERIM_COUNT deliberately in review"),
        );
    }
    for d in legacy_debt {
        let key = (d.rule, d.variant);
        if grade_map.contains_key(&key) && !debt_used.contains(&key) {
            push_violation(
                violations,
                d.rule,
                d.variant,
                "DEBT-STALE",
                format!("LEGACY_DEBT entry ({:?}) is no longer needed; delete it to ratchet debt down", d.kind),
            );
        }
    }
}

/// Strip comments, string literals, and inline `#[cfg(test)] mod ... { ... }` blocks from a
/// Rust source file so static sealing checks inspect production code only.
fn strip_test_modules_and_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut masked = vec![b' '; bytes.len()];
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            let mut depth = 1usize;
            i += 2;
            while i < bytes.len() && depth > 0 {
                if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    if bytes[i] == b'\n' {
                        masked[i] = b'\n';
                    }
                    i += 1;
                }
            }
        } else if bytes[i] == b'"' {
            masked[i] = b'"';
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    masked[i] = b'"';
                    i += 1;
                    break;
                }
                if bytes[i] == b'\n' {
                    masked[i] = b'\n';
                }
                i += 1;
            }
        } else {
            masked[i] = bytes[i];
            i += 1;
        }
    }
    let mut out = String::from_utf8(masked).expect("ASCII-masked UTF-8");
    let mut cursor = 0;
    while let Some(rel) = out[cursor..].find("#[cfg(test)]") {
        let cfg_pos = cursor + rel;
        let mut idx = cfg_pos + "#[cfg(test)]".len();
        // Skip whitespace and any immediately stacked #[...] attributes before the item keyword.
        loop {
            while idx < out.len() && out.as_bytes()[idx].is_ascii_whitespace() {
                idx += 1;
            }
            if out[idx..].starts_with("#[")
                && let Some(close) = out[idx..].find(']')
            {
                idx += close + 1;
                continue;
            }
            break;
        }
        if out[idx..].starts_with("mod ") {
            let after_mod = &out[idx..];
            let brace_rel = after_mod.find('{');
            let semi_rel = after_mod.find(';');
            if let Some(brace) = brace_rel
                && semi_rel.is_none_or(|semi| brace < semi)
            {
                let open = idx + brace;
                let end = find_matching_brace(&out, open);
                blank_range(&mut out, cfg_pos, end + 1);
                cursor = end + 1;
                continue;
            }
        }
        cursor = idx;
    }
    out
}

fn find_matching_brace(s: &str, open: usize) -> usize {
    let mut depth = 0usize;
    for (offset, ch) in s[open..].char_indices() {
        if ch == '{' {
            depth += 1;
        } else if ch == '}' {
            depth -= 1;
            if depth == 0 {
                return open + offset;
            }
        }
    }
    panic!("unbalanced braces in source sealing check");
}

fn blank_range(s: &mut String, start: usize, end: usize) {
    let replacement: String = s[start..end].chars().map(|c| if c == '\n' { '\n' } else { ' ' }).collect();
    s.replace_range(start..end, &replacement);
}

#[test]
fn evidence_json_registry_is_well_formed_and_anchored_in_evidence_md() {
    let registry: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let violations = check_registry(&registry, EVIDENCE_MD, root);
    assert!(violations.is_empty(), "evidence.json registry violations:\n{}", format_violations(&violations));
    assert!(registry.records.len() >= 160, "expected full verified EVIDENCE.md record inventory, got {}", registry.records.len());
}

#[test]
fn live_grade_inventory_enumerates_rules_sites_and_doctype_cells_uniquely() {
    let grades = collect_live_grades();
    // 58 non-DOCTYPE RULES + 10 SITE_GRADES + 140 DOCTYPE_CELLS = 208
    assert_eq!(grades.len(), (RULES.len() - 1) + SITE_GRADES.len() + DOCTYPE_CELLS.len());
    let mut keys = HashSet::new();
    for g in &grades {
        assert!(keys.insert((g.rule.as_str(), g.variant.as_str())), "duplicate live grade ({}, {})", g.rule, g.variant);
    }
}

#[test]
fn source_sealing_forbids_unregistered_specs_or_direct_finding_construction() {
    let prod_lib = strip_test_modules_and_comments(LIB_RS);
    let prod_scan = strip_test_modules_and_comments(SCAN_RS);
    let prod_pkg = strip_test_modules_and_comments(PACKAGE_RS);

    assert_eq!(prod_scan.matches("RuleSpec {").count(), 0, "scan.rs must not construct RuleSpec");
    assert_eq!(prod_pkg.matches("RuleSpec {").count(), 0, "package.rs must not construct RuleSpec");
    let rule_spec_literals = prod_lib.matches("RuleSpec {").count() - prod_lib.matches("struct RuleSpec {").count();
    assert_eq!(rule_spec_literals, RULES.len(), "every production RuleSpec literal must be registered in RULES");

    assert_eq!(prod_scan.matches("SiteGrade {").count(), 0, "scan.rs must not construct SiteGrade");
    assert_eq!(prod_pkg.matches("SiteGrade {").count(), 0, "package.rs must not construct SiteGrade");
    let site_grade_literals = prod_lib.matches("SiteGrade {").count() - prod_lib.matches("struct SiteGrade {").count();
    assert_eq!(site_grade_literals, SITE_GRADES.len(), "every production SiteGrade literal must be registered in SITE_GRADES");

    assert_eq!(prod_scan.matches("Finding {").count(), 0, "scan.rs must not construct Finding directly");
    assert_eq!(prod_pkg.matches("Finding {").count(), 0, "package.rs must not construct Finding directly");
    let finding_literals = prod_lib.matches("Finding {").count() - prod_lib.matches("struct Finding {").count();
    assert_eq!(finding_literals, 4, "Finding construction must remain sealed to Acc::add, add_graded, add_proven, and add_doctype_cell");

    assert_eq!(prod_lib.matches("add(&XML_DOCTYPE").count(), 0, "XML-DOCTYPE must emit through DOCTYPE_CELLS or XML_DOCTYPE_UNMEASURED");
    assert_eq!(prod_scan.matches("XML_DOCTYPE").count(), 0);
    assert_eq!(prod_pkg.matches("XML_DOCTYPE").count(), 0);
}

fn format_violations(vs: &[Violation]) -> String {
    vs.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n")
}

// ---------------------------------------------------------------------------
// Hostile mutation tests (proving the checker catches the NEXT violation)
// ---------------------------------------------------------------------------

fn sample_registry() -> EvidenceRegistry {
    EvidenceRegistry {
        schema_version: 1,
        records: vec![
            EvidenceRecord {
                id: "probe-adverse".into(),
                shape_key: "FAKE-RULE::default".into(),
                combined_shapes: vec![],
                consumer: Consumer::Web,
                build: None,
                date: "2026-11-30".into(),
                outcome: Outcome::RefusedOpen,
                control: Control::Clean,
                fixture_path: Some("corpus/calibration/01-not-zip.docx".into()),
                fixture_sha256: None,
                record_ref: Some("test-run".into()),
                evidence_md_anchor: "01-not-zip".into(),
            },
            EvidenceRecord {
                id: "probe-tolerated".into(),
                shape_key: "FAKE-RULE::default".into(),
                combined_shapes: vec![],
                consumer: Consumer::Web,
                build: None,
                date: "2026-11-30".into(),
                outcome: Outcome::Tolerated,
                control: Control::Clean,
                fixture_path: None,
                fixture_sha256: None,
                record_ref: Some("test-run".into()),
                evidence_md_anchor: "01-not-zip".into(),
            },
            EvidenceRecord {
                id: "probe-nj".into(),
                shape_key: "FAKE-RULE::default".into(),
                combined_shapes: vec![],
                consumer: Consumer::Web,
                build: None,
                date: "2026-11-30".into(),
                outcome: Outcome::NotJudgeable,
                control: Control::Clean,
                fixture_path: None,
                fixture_sha256: None,
                record_ref: Some("test-run".into()),
                evidence_md_anchor: "01-not-zip".into(),
            },
            EvidenceRecord {
                id: "probe-failed-control".into(),
                shape_key: "FAKE-RULE::default".into(),
                combined_shapes: vec![],
                consumer: Consumer::Web,
                build: None,
                date: "2026-11-30".into(),
                outcome: Outcome::RefusedOpen,
                control: Control::Failed,
                fixture_path: None,
                fixture_sha256: None,
                record_ref: Some("test-run".into()),
                evidence_md_anchor: "01-not-zip".into(),
            },
            EvidenceRecord {
                id: "probe-other-shape".into(),
                shape_key: "OTHER-RULE::default".into(),
                combined_shapes: vec![],
                consumer: Consumer::Web,
                build: None,
                date: "2026-11-30".into(),
                outcome: Outcome::RefusedOpen,
                control: Control::Clean,
                fixture_path: None,
                fixture_sha256: None,
                record_ref: Some("test-run".into()),
                evidence_md_anchor: "01-not-zip".into(),
            },
            EvidenceRecord {
                id: "probe-combined".into(),
                shape_key: "RULE-A::default".into(),
                combined_shapes: vec!["RULE-A::default".into(), "RULE-B::default".into()],
                consumer: Consumer::Web,
                build: None,
                date: "2026-11-30".into(),
                outcome: Outcome::RefusedEdit,
                control: Control::Clean,
                fixture_path: None,
                fixture_sha256: None,
                record_ref: Some("test-run".into()),
                evidence_md_anchor: "01-not-zip".into(),
            },
        ],
    }
}

fn default_policy() -> RatchetPolicy {
    RatchetPolicy { cutoff_date: "2026-11-30", error_cap: 5, companion_cap: 5, expected_interim_count: None }
}

fn run_synthetic(
    grades: &[GradeEntry],
    prov: &[ProvenanceEntry],
    reg: &EvidenceRegistry,
    debt: &[LegacyDebtEntry],
    policy: RatchetPolicy,
) -> Vec<Violation> {
    check_grades(grades, prov, reg, "01-not-zip", debt, policy, Path::new(env!("CARGO_MANIFEST_DIR")))
}

#[test]
fn mutation_observed_error_without_record_is_rejected() {
    let grades = [GradeEntry { rule: "FAKE-RULE".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed }];
    let prov = [ProvenanceEntry {
        rule: "FAKE-RULE",
        variant: "default",
        basis: Basis::Measured { probes: &["nonexistent-probe"], isolation: Isolation::OneFactor, spec: None },
    }];
    let vs = run_synthetic(&grades, &prov, &sample_registry(), &[], default_policy());
    assert!(vs.iter().any(|v| v.invariant == "I1-MISSING-RECORD"), "{vs:?}");
}

#[test]
fn mutation_observed_error_pointing_at_wrong_shape_is_rejected() {
    let grades = [GradeEntry { rule: "FAKE-RULE".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed }];
    let prov = [ProvenanceEntry {
        rule: "FAKE-RULE",
        variant: "default",
        basis: Basis::Measured { probes: &["probe-other-shape"], isolation: Isolation::OneFactor, spec: None },
    }];
    let vs = run_synthetic(&grades, &prov, &sample_registry(), &[], default_policy());
    assert!(vs.iter().any(|v| v.invariant == "I1-SHAPE-MISMATCH"), "{vs:?}");
}

#[test]
fn mutation_probe_reused_by_two_shapes_with_one_factor_is_rejected() {
    let grades = [
        GradeEntry { rule: "RULE-A".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed },
        GradeEntry { rule: "RULE-B".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed },
    ];
    let prov = [
        ProvenanceEntry {
            rule: "RULE-A",
            variant: "default",
            basis: Basis::Measured { probes: &["probe-combined"], isolation: Isolation::OneFactor, spec: None },
        },
        ProvenanceEntry {
            rule: "RULE-B",
            variant: "default",
            basis: Basis::Measured { probes: &["probe-combined"], isolation: Isolation::OneFactor, spec: None },
        },
    ];
    let vs = run_synthetic(&grades, &prov, &sample_registry(), &[], default_policy());
    assert!(vs.iter().any(|v| v.invariant == "ANTI-GAMING-PROBE-REUSE"), "{vs:?}");
}

#[test]
fn mutation_probe_reused_by_two_shapes_with_combined_set_is_accepted() {
    let grades = [
        GradeEntry { rule: "RULE-A".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed },
        GradeEntry { rule: "RULE-B".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed },
    ];
    let prov = [
        ProvenanceEntry {
            rule: "RULE-A",
            variant: "default",
            basis: Basis::Measured { probes: &["probe-combined"], isolation: Isolation::CombinedSet, spec: None },
        },
        ProvenanceEntry {
            rule: "RULE-B",
            variant: "default",
            basis: Basis::Measured { probes: &["probe-combined"], isolation: Isolation::CombinedSet, spec: None },
        },
    ];
    let vs = run_synthetic(&grades, &prov, &sample_registry(), &[], default_policy());
    assert!(vs.is_empty(), "{vs:?}");
}

#[test]
fn mutation_tolerated_probe_cannot_back_error() {
    let grades = [GradeEntry { rule: "FAKE-RULE".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed }];
    let prov = [ProvenanceEntry {
        rule: "FAKE-RULE",
        variant: "default",
        basis: Basis::Measured { probes: &["probe-tolerated"], isolation: Isolation::OneFactor, spec: None },
    }];
    let vs = run_synthetic(&grades, &prov, &sample_registry(), &[], default_policy());
    assert!(vs.iter().any(|v| v.invariant == "I1b-TOLERATED-AT-ERROR"), "{vs:?}");
}

#[test]
fn mutation_not_judgeable_or_failed_control_never_satisfies_measured() {
    let grades = [GradeEntry { rule: "FAKE-RULE".into(), variant: "default".into(), severity: Severity::Warning, evidence: Evidence::Observed }];
    for probes in [&["probe-nj"][..], &["probe-failed-control"][..]] {
        let prov = [ProvenanceEntry {
            rule: "FAKE-RULE",
            variant: "default",
            basis: Basis::Measured { probes, isolation: Isolation::OneFactor, spec: None },
        }];
        let vs = run_synthetic(&grades, &prov, &sample_registry(), &[], default_policy());
        assert!(vs.iter().any(|v| v.invariant == "I1b-NOT-JUDGEABLE"), "{probes:?}: {vs:?}");
    }
}

#[test]
fn mutation_construction_requires_non_empty_why_and_accepts_closed_kinds() {
    for kind in [ConstructionKind::UnreadableContainer, ConstructionKind::MissingPackageManifest, ConstructionKind::UnparseableXml] {
        let grades =
            [GradeEntry { rule: "FAKE-RULE".into(), variant: "default".into(), severity: Severity::Corrupt, evidence: Evidence::ByConstruction }];
        let ok_prov =
            [ProvenanceEntry { rule: "FAKE-RULE", variant: "default", basis: Basis::Construction { kind, why: "structural impossibility" } }];
        assert!(run_synthetic(&grades, &ok_prov, &sample_registry(), &[], default_policy()).is_empty());

        let bad_prov = [ProvenanceEntry { rule: "FAKE-RULE", variant: "default", basis: Basis::Construction { kind, why: "   " } }];
        let vs = run_synthetic(&grades, &bad_prov, &sample_registry(), &[], default_policy());
        assert!(vs.iter().any(|v| v.invariant == "I3-EMPTY-WHY"), "{vs:?}");
    }
}

#[test]
fn mutation_error_on_interim_inferred_or_spec_is_rejected_by_i4() {
    let reg = sample_registry();
    let cases = [
        (Severity::Error, Evidence::Inferred, Basis::Interim { owes: "#8079", added: "2026-11-30", spec: None }, "I4-INTERIM-AT-ERROR"),
        (Severity::Error, Evidence::Inferred, Basis::Inferred { rationale: "theory only", field_report: None }, "I4-INFERRED-AT-ERROR"),
        (Severity::Error, Evidence::MsDocumented, Basis::Spec { citation: "ECMA-376 §1.1", tolerated_probes: &[] }, "I4-SPEC-AT-ERROR"),
        (Severity::Corrupt, Evidence::Inferred, Basis::Interim { owes: "#8079", added: "2026-11-30", spec: None }, "I4-INTERIM-AT-ERROR"),
    ];
    for (severity, evidence, basis, want) in cases {
        let grades = [GradeEntry { rule: "FAKE-RULE".into(), variant: "default".into(), severity, evidence }];
        let prov = [ProvenanceEntry { rule: "FAKE-RULE", variant: "default", basis }];
        let vs = run_synthetic(&grades, &prov, &reg, &[], default_policy());
        assert!(vs.iter().any(|v| v.invariant == want), "expected {want}, got {vs:?}");
    }
}

#[test]
fn mutation_interim_requires_valid_issue_and_date_and_count() {
    let grades = [GradeEntry { rule: "FAKE-RULE".into(), variant: "default".into(), severity: Severity::Warning, evidence: Evidence::Inferred }];
    let bad_prov =
        [ProvenanceEntry { rule: "FAKE-RULE", variant: "default", basis: Basis::Interim { owes: "TBD", added: "2026-13-99", spec: None } }];
    let vs = run_synthetic(&grades, &bad_prov, &sample_registry(), &[], default_policy());
    assert!(vs.iter().any(|v| v.invariant == "INTERIM-OWES"), "{vs:?}");
    assert!(vs.iter().any(|v| v.invariant == "INTERIM-DATE"), "{vs:?}");

    let good_prov =
        [ProvenanceEntry { rule: "FAKE-RULE", variant: "default", basis: Basis::Interim { owes: "#8079", added: "2026-11-30", spec: None } }];
    let mut policy = default_policy();
    policy.expected_interim_count = Some(0);
    let vs_count = run_synthetic(&grades, &good_prov, &sample_registry(), &[], policy);
    assert!(vs_count.iter().any(|v| v.invariant == "INTERIM-COUNT"), "{vs_count:?}");
}

#[test]
fn mutation_missing_or_orphaned_provenance_fails_bijection() {
    let grades = [GradeEntry { rule: "FAKE-RULE".into(), variant: "default".into(), severity: Severity::Warning, evidence: Evidence::Inferred }];
    let vs_missing = run_synthetic(&grades, &[], &sample_registry(), &[], default_policy());
    assert!(vs_missing.iter().any(|v| v.invariant == "I5-MISSING-PROV"), "{vs_missing:?}");

    let orphan_prov =
        [ProvenanceEntry { rule: "ORPHAN-RULE", variant: "default", basis: Basis::Inferred { rationale: "stale", field_report: None } }];
    let vs_orphan = run_synthetic(&[], &orphan_prov, &sample_registry(), &[], default_policy());
    assert!(vs_orphan.iter().any(|v| v.invariant == "I5-ORPHAN-PROV"), "{vs_orphan:?}");
}

#[test]
fn mutation_missing_fixture_path_and_broken_anchor_are_rejected() {
    let mut reg = sample_registry();
    reg.records[0].fixture_path = Some("corpus/calibration/does-not-exist.docx".into());
    reg.records[0].evidence_md_anchor = "anchor-not-in-evidence-md".into();
    let vs = check_registry(&reg, "01-not-zip", Path::new(env!("CARGO_MANIFEST_DIR")));
    assert!(vs.iter().any(|v| v.invariant == "REG-FIXTURE"), "{vs:?}");
    assert!(vs.iter().any(|v| v.invariant == "REG-ANCHOR"), "{vs:?}");
}

#[test]
fn mutation_legacy_debt_ratchet_rejects_post_cutoff_over_cap_and_stale_entries() {
    let grades = [GradeEntry { rule: "FAKE-RULE".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::MsDocumented }];
    let prov = [ProvenanceEntry { rule: "FAKE-RULE", variant: "default", basis: Basis::Spec { citation: "ECMA-376 §1.1", tolerated_probes: &[] } }];
    let post_cutoff = [LegacyDebtEntry {
        rule: "FAKE-RULE",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-12-01",
        kind: LegacyDebtKind::ErrorOnSpec,
        reason: "post-cutoff debt",
    }];
    let vs = run_synthetic(&grades, &prov, &sample_registry(), &post_cutoff, default_policy());
    assert!(vs.iter().any(|v| v.invariant == "DEBT-CUTOFF"), "{vs:?}");

    let cap_zero = RatchetPolicy { error_cap: 0, ..default_policy() };
    let valid_debt = [LegacyDebtEntry {
        rule: "FAKE-RULE",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::ErrorOnSpec,
        reason: "pre-existing",
    }];
    let vs_cap = run_synthetic(&grades, &prov, &sample_registry(), &valid_debt, cap_zero);
    assert!(vs_cap.iter().any(|v| v.invariant == "DEBT-CAP"), "{vs_cap:?}");

    let clean_grades = [GradeEntry { rule: "FAKE-RULE".into(), variant: "default".into(), severity: Severity::Error, evidence: Evidence::Observed }];
    let clean_prov = [ProvenanceEntry {
        rule: "FAKE-RULE",
        variant: "default",
        basis: Basis::Measured { probes: &["probe-adverse"], isolation: Isolation::OneFactor, spec: None },
    }];
    let vs_stale = run_synthetic(&clean_grades, &clean_prov, &sample_registry(), &valid_debt, default_policy());
    assert!(vs_stale.iter().any(|v| v.invariant == "DEBT-STALE"), "{vs_stale:?}");
}
