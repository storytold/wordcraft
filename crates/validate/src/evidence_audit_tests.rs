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
const GRADES_RS: &str = include_str!("grades.rs");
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
    format!("{}/{}", doctype_role_slug(cell.role()), doctype_form_slug(cell.form()))
}

pub(crate) fn collect_live_grades() -> Vec<GradeEntry> {
    let mut out = Vec::new();
    for spec in RULES {
        // XML-DOCTYPE is 100% cell-graded through DOCTYPE_CELLS + XML_DOCTYPE_UNMEASURED;
        // XML_DOCTYPE is private inside `mod grades`, so Acc::add(&XML_DOCTYPE) cannot compile.
        if spec.id() == "XML-DOCTYPE" {
            continue;
        }
        out.push(GradeEntry { rule: spec.id().to_string(), variant: "default".to_string(), severity: spec.severity(), evidence: spec.evidence() });
    }
    for &(variant, grade) in SITE_GRADES {
        out.push(GradeEntry { rule: grade.rule().to_string(), variant: variant.to_string(), severity: grade.severity(), evidence: grade.evidence() });
    }
    for cell in DOCTYPE_CELLS {
        out.push(GradeEntry {
            rule: "XML-DOCTYPE".to_string(),
            variant: doctype_cell_variant(cell),
            severity: cell.severity(),
            evidence: cell.evidence(),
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
    // Primary sealing is type-real: `RuleSpec`, `SiteGrade`, and `DoctypeCell` live inside the
    // private `grades` module with private fields and zero constructors exposed outside `grades.rs`.
    // No other module in the crate (including `lib.rs`, `ownership.rs`, `scan.rs`, `package.rs`)
    // can compile a `RuleSpec`, `SiteGrade`, or `DoctypeCell` literal. This test adds defense-in-depth
    // inside `grades.rs` itself and checks `Finding` construction remains sealed to `Acc`.
    let prod_lib = strip_test_modules_and_comments(LIB_RS);
    let prod_grades = strip_test_modules_and_comments(GRADES_RS);
    let prod_scan = strip_test_modules_and_comments(SCAN_RS);
    let prod_pkg = strip_test_modules_and_comments(PACKAGE_RS);

    assert_eq!(prod_lib.matches("RuleSpec {").count(), 0, "lib.rs must not construct RuleSpec");
    assert_eq!(prod_scan.matches("RuleSpec {").count(), 0, "scan.rs must not construct RuleSpec");
    assert_eq!(prod_pkg.matches("RuleSpec {").count(), 0, "package.rs must not construct RuleSpec");
    let rule_spec_literals =
        prod_grades.matches("RuleSpec {").count() - prod_grades.matches("struct RuleSpec {").count() - prod_grades.matches("impl RuleSpec {").count();
    assert_eq!(rule_spec_literals, RULES.len(), "every RuleSpec literal in grades.rs must be registered in RULES");

    assert_eq!(prod_lib.matches("SiteGrade {").count(), 0, "lib.rs must not construct SiteGrade");
    assert_eq!(prod_scan.matches("SiteGrade {").count(), 0, "scan.rs must not construct SiteGrade");
    assert_eq!(prod_pkg.matches("SiteGrade {").count(), 0, "package.rs must not construct SiteGrade");
    let site_grade_literals = prod_grades.matches("SiteGrade {").count()
        - prod_grades.matches("struct SiteGrade {").count()
        - prod_grades.matches("impl SiteGrade {").count();
    assert_eq!(site_grade_literals, SITE_GRADES.len(), "every SiteGrade literal in grades.rs must be registered in SITE_GRADES");

    assert_eq!(prod_grades.matches("Finding {").count(), 0, "grades.rs must not construct Finding directly");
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

// ---------------------------------------------------------------------------
// Live-tree PROVENANCE bijection (208 entries) and ratcheted LEGACY_DEBT table
// ---------------------------------------------------------------------------

/// Hard ratchet ceiling on Error/Corrupt LEGACY_DEBT entries (matches log/8079-audit.md §4A).
pub(crate) const LEGACY_DEBT_ERROR_CAP: usize = 18;
/// Hard ratchet ceiling on non-Error companion LEGACY_DEBT entries
/// (2 missing-record Warning/Observed rules W1–W2 + 22 DOCTYPE Warning/ByConstruction cells W6).
pub(crate) const LEGACY_DEBT_COMPANION_CAP: usize = 24;
/// No LEGACY_DEBT entry may carry an `added` date past this PR1 cutoff.
pub(crate) const LEGACY_DEBT_CUTOFF: &str = "2026-11-30";
/// Visible constant asserting the exact number of Warning-only `Basis::Interim` entries
/// (7 unmeasured DOCTYPE matrix cells + 1 open-set `XML-DOCTYPE::unmeasured` fallback).
pub(crate) const INTERIM_COUNT: usize = 8;

const LIVE_POLICY: RatchetPolicy = RatchetPolicy {
    cutoff_date: LEGACY_DEBT_CUTOFF,
    error_cap: LEGACY_DEBT_ERROR_CAP,
    companion_cap: LEGACY_DEBT_COMPANION_CAP,
    expected_interim_count: Some(INTERIM_COUNT),
};

const PROVENANCE: &[ProvenanceEntry] = &[
    ProvenanceEntry {
        rule: "PKG-NOT-ZIP",
        variant: "default",
        basis: Basis::Construction { kind: ConstructionKind::UnreadableContainer, why: "input bytes cannot be opened as a ZIP container" },
    },
    ProvenanceEntry {
        rule: "PKG-DUP-ENTRY",
        variant: "default",
        basis: Basis::Measured { probes: &["02-dup-entry"], isolation: Isolation::OneFactor, spec: None },
    },
    ProvenanceEntry {
        rule: "PKG-CASE-COLLISION",
        variant: "default",
        basis: Basis::Measured { probes: &["03-case-collision"], isolation: Isolation::OneFactor, spec: None },
    },
    ProvenanceEntry {
        rule: "PKG-NO-CONTENT-TYPES",
        variant: "default",
        basis: Basis::Construction { kind: ConstructionKind::MissingPackageManifest, why: "OPC package has no [Content_Types].xml manifest" },
    },
    ProvenanceEntry {
        rule: "PKG-NO-MAIN",
        variant: "default",
        basis: Basis::Measured { probes: &["05-no-main"], isolation: Isolation::OneFactor, spec: None },
    },
    ProvenanceEntry {
        rule: "CT-UNDECLARED",
        variant: "default",
        basis: Basis::Measured { probes: &["06-ct-undeclared"], isolation: Isolation::OneFactor, spec: None },
    },
    ProvenanceEntry {
        rule: "CT-MAIN-TYPE",
        variant: "default",
        basis: Basis::Measured { probes: &["07-ct-main-type"], isolation: Isolation::OneFactor, spec: None },
    },
    ProvenanceEntry {
        rule: "CT-DUP-MAIN",
        variant: "default",
        basis: Basis::Measured { probes: &["small-valid-glossary-main-ct"], isolation: Isolation::CombinedSet, spec: Some("ECMA-376-1 §11.3.10") },
    },
    ProvenanceEntry { rule: "CT-DUP-DEFAULT", variant: "default", basis: Basis::Spec { citation: "OPC §7.2.3.2.1", tolerated_probes: &[] } },
    ProvenanceEntry { rule: "CT-DUP-OVERRIDE", variant: "default", basis: Basis::Spec { citation: "OPC §7.2.3.2.1", tolerated_probes: &[] } },
    ProvenanceEntry {
        rule: "XML-MALFORMED",
        variant: "default",
        basis: Basis::Construction { kind: ConstructionKind::UnparseableXml, why: "main document part is not well-formed XML" },
    },
    ProvenanceEntry {
        rule: "XML-UNDECLARED-PREFIX",
        variant: "default",
        basis: Basis::Construction {
            kind: ConstructionKind::UnparseableXml,
            why: "XML Namespaces 1.0 well-formedness violation (undeclared prefix)",
        },
    },
    ProvenanceEntry {
        rule: "XML-INVALID-CHAR",
        variant: "default",
        basis: Basis::Construction { kind: ConstructionKind::UnparseableXml, why: "XML 1.0 §2.2 illegal character or numeric character reference" },
    },
    ProvenanceEntry {
        rule: "STRUCT-END-P",
        variant: "default",
        basis: Basis::Measured { probes: &[], isolation: Isolation::OneFactor, spec: Some("ECMA-376-1 §17.4.65") },
    },
    ProvenanceEntry {
        rule: "MATH-PLACEMENT",
        variant: "default",
        basis: Basis::Spec { citation: "MS-OI29500 Part 1 §22.1.2.77(b),(d),(e),(f), §22.1.2.78(b),(c),(d)", tolerated_probes: &[] },
    },
    ProvenanceEntry {
        rule: "COMMENT-RANGE-COUNT",
        variant: "default",
        basis: Basis::Spec { citation: "MS-OI29500 Part 1 §17.13.4.4(a)", tolerated_probes: &[] },
    },
    ProvenanceEntry {
        rule: "BOOKMARK-COUNT",
        variant: "default",
        basis: Basis::Spec { citation: "MS-OI29500 Part 1 §17.13.6(b)", tolerated_probes: &[] },
    },
    ProvenanceEntry {
        rule: "PERM-COUNT",
        variant: "default",
        basis: Basis::Spec { citation: "MS-OI29500 Part 1 §17.13.7.1(b), §17.13.7.2(d)", tolerated_probes: &[] },
    },
    ProvenanceEntry {
        rule: "MOVE-RANGE-COUNT",
        variant: "default",
        basis: Basis::Measured { probes: &[], isolation: Isolation::OneFactor, spec: Some("MS-OI29500 Part 1 §17.13.5.24(a)") },
    },
    ProvenanceEntry {
        rule: "NOTE-PR-LISTING",
        variant: "default",
        basis: Basis::Measured { probes: &[], isolation: Isolation::OneFactor, spec: Some("ECMA-376-1 §17.11.9") },
    },
    ProvenanceEntry {
        rule: "NOTE-PR-DANGLING",
        variant: "default",
        basis: Basis::Inferred { rationale: "dead footnotePr/endnotePr configuration listing an undefined note id", field_report: None },
    },
    ProvenanceEntry {
        rule: "PROTECTION-PASSWORD",
        variant: "default",
        basis: Basis::Spec { citation: "MS-OI29500 Part 1 §17.15.1.93(c)", tolerated_probes: &[] },
    },
    ProvenanceEntry {
        rule: "HEADERSOURCE-PRESENT",
        variant: "default",
        basis: Basis::Measured { probes: &[], isolation: Isolation::OneFactor, spec: Some("MS-OI29500 Part 1 §17.14.16(a)") },
    },
    ProvenanceEntry {
        rule: "CONTENTPART-TYPE",
        variant: "default",
        basis: Basis::Measured { probes: &[], isolation: Isolation::OneFactor, spec: Some("MS-OI29500 Part 1 §17.3.3.2(a)") },
    },
    ProvenanceEntry {
        rule: "REL-DUP-ID",
        variant: "default",
        basis: Basis::Measured { probes: &["11-rel-dup-id"], isolation: Isolation::OneFactor, spec: None },
    },
    ProvenanceEntry {
        rule: "REL-DANGLING",
        variant: "default",
        basis: Basis::Measured { probes: &["12-rel-dangling"], isolation: Isolation::OneFactor, spec: None },
    },
    ProvenanceEntry {
        rule: "REL-TYPED",
        variant: "default",
        basis: Basis::Measured { probes: &["13-rel-typed"], isolation: Isolation::OneFactor, spec: None },
    },
    ProvenanceEntry {
        rule: "REL-REF-MISSING",
        variant: "default",
        basis: Basis::Inferred { rationale: "element-side counterpart of REL-DANGLING; unprobed on Word consumers", field_report: None },
    },
    ProvenanceEntry {
        rule: "CT-MISMATCH",
        variant: "default",
        basis: Basis::Spec { citation: "ECMA-376-1 §11.3, §15.2 (15 unprobed fixed-relationship rows)", tolerated_probes: &[] },
    },
    ProvenanceEntry {
        rule: "ID-COMMENT-DUP",
        variant: "default",
        basis: Basis::Measured { probes: &["14-comment-dup"], isolation: Isolation::OneFactor, spec: Some("ECMA-376-1 §17.13.4.2") },
    },
    ProvenanceEntry {
        rule: "ID-COMMENT-REF",
        variant: "default",
        basis: Basis::Measured { probes: &["15-comment-ref"], isolation: Isolation::OneFactor, spec: None },
    },
    ProvenanceEntry {
        rule: "ID-DOCPR-DUP",
        variant: "default",
        basis: Basis::Measured { probes: &["16-docpr-dup"], isolation: Isolation::OneFactor, spec: None },
    },
    ProvenanceEntry {
        rule: "ID-BOOKMARK-DUP",
        variant: "default",
        basis: Basis::Measured { probes: &["17-bookmark-dup"], isolation: Isolation::OneFactor, spec: None },
    },
    ProvenanceEntry {
        rule: "BOOKMARK-UNPAIRED",
        variant: "default",
        basis: Basis::Inferred {
            rationale: "unpaired bookmark markup inside comments.xml can hide comments",
            field_report: Some("field reports of comments silently emptied"),
        },
    },
    ProvenanceEntry {
        rule: "COMMENT-RANGE-UNPAIRED",
        variant: "default",
        basis: Basis::Spec { citation: "MS-OI29500 Part 1 §17.13.4.3(a)-(b), §17.13.4.4(b)-(c)", tolerated_probes: &[] },
    },
    ProvenanceEntry { rule: "PARAID-DUP", variant: "default", basis: Basis::Spec { citation: "MS-DOCX §2.6.2.3", tolerated_probes: &[] } },
    ProvenanceEntry {
        rule: "PARAID-VALUE",
        variant: "default",
        basis: Basis::Spec { citation: "MS-DOCX §2.6.2.3, §2.6.2.4", tolerated_probes: &[] },
    },
    ProvenanceEntry {
        rule: "ID-REVISION-DUP",
        variant: "default",
        basis: Basis::Measured { probes: &["18-revision-dup"], isolation: Isolation::OneFactor, spec: None },
    },
    ProvenanceEntry { rule: "NOTE-DUP", variant: "default", basis: Basis::Spec { citation: "ECMA-376-1 §17.11.10", tolerated_probes: &[] } },
    ProvenanceEntry {
        rule: "REF-NOTE",
        variant: "default",
        basis: Basis::Measured { probes: &["19-note-ref"], isolation: Isolation::OneFactor, spec: None },
    },
    ProvenanceEntry {
        rule: "REF-HEADER",
        variant: "default",
        basis: Basis::Measured { probes: &["20-header-ref"], isolation: Isolation::OneFactor, spec: None },
    },
    ProvenanceEntry {
        rule: "REF-STYLE",
        variant: "default",
        basis: Basis::Measured { probes: &["21-style-ref"], isolation: Isolation::OneFactor, spec: None },
    },
    ProvenanceEntry {
        rule: "STYLE-DUP-ID",
        variant: "default",
        basis: Basis::Measured { probes: &[], isolation: Isolation::OneFactor, spec: Some("ECMA-376-1 §17.7.4.17") },
    },
    ProvenanceEntry {
        rule: "STYLE-DUP-NAME",
        variant: "default",
        basis: Basis::Measured { probes: &[], isolation: Isolation::OneFactor, spec: Some("MS-OI29500 §17.7.4.9(c)") },
    },
    ProvenanceEntry {
        rule: "STYLE-RESERVED-NAME",
        variant: "default",
        basis: Basis::Spec { citation: "MS-OI29500 §17.7.4.9(d)", tolerated_probes: &[] },
    },
    ProvenanceEntry {
        rule: "STYLE-RESERVED-ID",
        variant: "default",
        basis: Basis::Spec { citation: "MS-OI29500 §17.7.4.17(a)", tolerated_probes: &[] },
    },
    ProvenanceEntry { rule: "STYLE-COUNT", variant: "default", basis: Basis::Spec { citation: "MS-OI29500 §17.7.4.17(c)", tolerated_probes: &[] } },
    ProvenanceEntry {
        rule: "STYLE-ID-LENGTH",
        variant: "default",
        basis: Basis::Inferred {
            rationale: "MS-OI29500 §17.7.4.17(b) says Word ignores styleIds over 253 chars; web applied 254-char id",
            field_report: None,
        },
    },
    ProvenanceEntry {
        rule: "FONT-DUP-NAME",
        variant: "default",
        basis: Basis::Measured {
            probes: &["probe-fontcase-mac", "probe-fontcase-web"],
            isolation: Isolation::OneFactor,
            spec: Some("MS-OI29500 §17.8.3.10(b)"),
        },
    },
    ProvenanceEntry {
        rule: "PROP-DUP-NAME",
        variant: "default",
        basis: Basis::Measured { probes: &[], isolation: Isolation::OneFactor, spec: Some("MS-OI29500 §22.3.2.2(g)") },
    },
    ProvenanceEntry {
        rule: "NUM-DANGLING",
        variant: "default",
        basis: Basis::Inferred { rationale: "compare/merge residue class with missing list numbering definition", field_report: None },
    },
    ProvenanceEntry {
        rule: "COMMENTEX-LINK",
        variant: "default",
        basis: Basis::Inferred {
            rationale: "broken commentEx/commentsIds link silently drops resolved state or reply threading",
            field_report: None,
        },
    },
    ProvenanceEntry {
        rule: "FLD-UNBALANCED",
        variant: "default",
        basis: Basis::Measured { probes: &["22-fld-unbalanced"], isolation: Isolation::OneFactor, spec: Some("ECMA-376-1 §17.16.18") },
    },
    ProvenanceEntry {
        rule: "STRUCT-TC-NO-P",
        variant: "default",
        basis: Basis::Inferred {
            rationale: "ECMA-376-1 §17.4.65 requires block content; web tolerated 23-tc-no-p while desktop repair prompts are reported in this family",
            field_report: Some("desktop field reports in cell-structure family"),
        },
    },
    ProvenanceEntry {
        rule: "STRUCT-DELTEXT",
        variant: "default",
        basis: Basis::Measured { probes: &["24-deltext"], isolation: Isolation::OneFactor, spec: None },
    },
    ProvenanceEntry {
        rule: "STRUCT-MOVE-UNPAIRED",
        variant: "default",
        basis: Basis::Measured { probes: &["25-move-unpaired"], isolation: Isolation::OneFactor, spec: None },
    },
    ProvenanceEntry {
        rule: "CUSTOMXML-SCHEMA",
        variant: "default",
        basis: Basis::Spec { citation: "MS-OI29500 (inline w:customXml inside revision or move wrapper)", tolerated_probes: &[] },
    },
    ProvenanceEntry {
        rule: "MEDIA-MAGIC",
        variant: "default",
        basis: Basis::Measured {
            probes: &["26-media-magic", "probe-media-drawn-stub", "probe-media-drawn-text"],
            isolation: Isolation::OneFactor,
            spec: None,
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "unmeasured",
        basis: Basis::Interim { owes: "#7735", added: "2026-11-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-MALFORMED",
        variant: "reachable",
        basis: Basis::Inferred { rationale: "reachable non-main malformed XML part; unprobed on Word consumers", field_report: None },
    },
    ProvenanceEntry {
        rule: "XML-MALFORMED",
        variant: "unused",
        basis: Basis::Measured { probes: &["09-xml-malformed-unused"], isolation: Isolation::OneFactor, spec: None },
    },
    ProvenanceEntry {
        rule: "CT-MISMATCH",
        variant: "glossary",
        basis: Basis::Measured { probes: &["small-valid-glossary-main-ct"], isolation: Isolation::CombinedSet, spec: Some("ECMA-376-1 §11.3.10") },
    },
    ProvenanceEntry {
        rule: "CT-MISMATCH",
        variant: "extension",
        basis: Basis::Measured { probes: &["spelling-msword"], isolation: Isolation::CombinedSet, spec: Some("MS-DOCX §2.5") },
    },
    ProvenanceEntry {
        rule: "MEDIA-MAGIC",
        variant: "probed-warn",
        basis: Basis::Measured {
            probes: &["probe-media-drawn-jpeg", "probe-mediamagic-bin", "probe-mediamagic-text"],
            isolation: Isolation::OneFactor,
            spec: None,
        },
    },
    ProvenanceEntry {
        rule: "MEDIA-MAGIC",
        variant: "unprobed-warn",
        basis: Basis::Inferred { rationale: "unused non-PNG parts and unprobed usable alternate raster encodings", field_report: None },
    },
    ProvenanceEntry {
        rule: "MEDIA-MAGIC",
        variant: "unprobed-error",
        basis: Basis::Inferred {
            rationale: "drawn unusable payloads for non-PNG expected kinds or unprobed alternate-codec failures",
            field_report: None,
        },
    },
    ProvenanceEntry {
        rule: "MATH-PLACEMENT",
        variant: "prohibited-parent",
        basis: Basis::Spec { citation: "MS-OI29500 Part 1 §22.1.2.77, §22.1.2.78 (prohibited direct parent)", tolerated_probes: &[] },
    },
    ProvenanceEntry {
        rule: "MATH-PLACEMENT",
        variant: "stray-warn",
        basis: Basis::Spec { citation: "MS-OI29500 Part 1 §22.1.2.77 (stray math outside m:oMath)", tolerated_probes: &[] },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document/internal-entity",
        basis: Basis::Measured { probes: &["doctype-iso-main-document-internal-entity"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document/internal-attlist",
        basis: Basis::Measured {
            probes: &["doctype-forms-main-document-internal-attlist"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document/external-system",
        basis: Basis::Measured {
            probes: &["doctype-expa-main-document-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2")
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document/external-public",
        basis: Basis::Measured { probes: &["doctype-b4-main-document-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "settings/internal-entity",
        basis: Basis::Measured { probes: &["doctype-iso-settings-internal-entity"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "settings/internal-attlist",
        basis: Basis::Measured { probes: &["doctype-forms-settings-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "settings/external-system",
        basis: Basis::Measured { probes: &["doctype-forms-settings-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "settings/external-public",
        basis: Basis::Measured { probes: &["doctype-b4-settings-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "styles/internal-entity",
        basis: Basis::Measured { probes: &["doctype-iso-styles-internal-entity"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "styles/internal-attlist",
        basis: Basis::Measured { probes: &["doctype-forms-styles-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "styles/external-system",
        basis: Basis::Measured { probes: &["doctype-forms-styles-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "styles/external-public",
        basis: Basis::Measured { probes: &["doctype-b4-styles-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "styles-with-effects/internal-entity",
        basis: Basis::Measured {
            probes: &["doctype-closure-styles-with-effects-internal-entity"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "styles-with-effects/internal-attlist",
        basis: Basis::Measured {
            probes: &["doctype-forms-styles-with-effects-internal-attlist"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "styles-with-effects/external-system",
        basis: Basis::Measured {
            probes: &["doctype-forms-styles-with-effects-external-system"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "styles-with-effects/external-public",
        basis: Basis::Measured {
            probes: &["doctype-b4-styles-with-effects-external-public"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "font-table/internal-entity",
        basis: Basis::Measured { probes: &["doctype-iso-font-table-internal-entity"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "font-table/internal-attlist",
        basis: Basis::Measured { probes: &["doctype-forms-font-table-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "font-table/external-system",
        basis: Basis::Measured { probes: &["doctype-forms-font-table-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "font-table/external-public",
        basis: Basis::Measured { probes: &["doctype-b4-font-table-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "theme/internal-entity",
        basis: Basis::Measured { probes: &["doctype-iso-theme-internal-entity"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "theme/internal-attlist",
        basis: Basis::Measured { probes: &["doctype-forms-theme-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "theme/external-system",
        basis: Basis::Measured { probes: &["doctype-forms-theme-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "theme/external-public",
        basis: Basis::Measured { probes: &["doctype-b4-theme-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "numbering/internal-entity",
        basis: Basis::Measured { probes: &["doctype-iso-numbering-internal-entity"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "numbering/internal-attlist",
        basis: Basis::Measured { probes: &["doctype-forms-numbering-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "numbering/external-system",
        basis: Basis::Measured { probes: &["doctype-forms-numbering-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "numbering/external-public",
        basis: Basis::Measured { probes: &["doctype-b4-numbering-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "header/internal-entity",
        basis: Basis::Measured { probes: &["doctype-iso-header-internal-entity"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "header/internal-attlist",
        basis: Basis::Measured { probes: &["doctype-b1-header-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "header/external-system",
        basis: Basis::Measured { probes: &["doctype-b1-header-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "header/external-public",
        basis: Basis::Measured { probes: &["doctype-b3-header-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footer/internal-entity",
        basis: Basis::Measured { probes: &["doctype-iso-footer-internal-entity"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footer/internal-attlist",
        basis: Basis::Measured { probes: &["doctype-b1-footer-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footer/external-system",
        basis: Basis::Measured { probes: &["doctype-b1-footer-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footer/external-public",
        basis: Basis::Measured { probes: &["doctype-b3-footer-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footnotes/internal-entity",
        basis: Basis::Measured { probes: &["doctype-iso-footnotes-internal-entity"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footnotes/internal-attlist",
        basis: Basis::Measured { probes: &["doctype-b1-footnotes-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footnotes/external-system",
        basis: Basis::Measured { probes: &["doctype-b1-footnotes-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footnotes/external-public",
        basis: Basis::Measured { probes: &["doctype-b3-footnotes-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "endnotes/internal-entity",
        basis: Basis::Measured { probes: &["doctype-iso-endnotes-internal-entity"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "endnotes/internal-attlist",
        basis: Basis::Measured { probes: &["doctype-b1-endnotes-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "endnotes/external-system",
        basis: Basis::Measured { probes: &["doctype-b1-endnotes-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "endnotes/external-public",
        basis: Basis::Measured { probes: &["doctype-b3-endnotes-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments/internal-entity",
        basis: Basis::Measured { probes: &["doctype-iso-comments-internal-entity"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments/internal-attlist",
        basis: Basis::Measured { probes: &["doctype-b1-comments-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments/external-system",
        basis: Basis::Measured { probes: &["doctype-b1-comments-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments/external-public",
        basis: Basis::Measured { probes: &["doctype-b3-comments-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "glossary/internal-entity",
        basis: Basis::Measured { probes: &["doctype-iso-glossary-internal-entity"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "glossary/internal-attlist",
        basis: Basis::Measured { probes: &["doctype-b1-glossary-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "glossary/external-system",
        basis: Basis::Measured { probes: &["doctype-b1-glossary-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "glossary/external-public",
        basis: Basis::Measured { probes: &["doctype-b3-glossary-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "chart/internal-entity",
        basis: Basis::Measured { probes: &["doctype-iso-chart-internal-entity"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "chart/internal-attlist",
        basis: Basis::Measured { probes: &["doctype-b1-chart-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "chart/external-system",
        basis: Basis::Measured { probes: &["doctype-b1-chart-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "chart/external-public",
        basis: Basis::Measured { probes: &["doctype-b3-chart-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "custom-xml-item/internal-entity",
        basis: Basis::Measured {
            probes: &["doctype-iso-custom-xml-item-internal-entity"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "custom-xml-item/internal-attlist",
        basis: Basis::Measured {
            probes: &["doctype-b1-custom-xml-item-internal-attlist"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "custom-xml-item/external-system",
        basis: Basis::Measured {
            probes: &["doctype-b1-custom-xml-item-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2")
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "custom-xml-item/external-public",
        basis: Basis::Measured {
            probes: &["doctype-b3-custom-xml-item-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2")
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "core-properties/internal-entity",
        basis: Basis::Measured {
            probes: &["doctype-iso-core-properties-internal-entity"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "core-properties/internal-attlist",
        basis: Basis::Measured {
            probes: &["doctype-b1-core-properties-internal-attlist"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "core-properties/external-system",
        basis: Basis::Measured {
            probes: &["doctype-b1-core-properties-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2")
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "core-properties/external-public",
        basis: Basis::Measured {
            probes: &["doctype-b3-core-properties-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2")
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-extended/internal-entity",
        basis: Basis::Measured {
            probes: &["doctype-closure-comments-extended-internal-entity"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-extended/internal-attlist",
        basis: Basis::Measured {
            probes: &["doctype-b2a-comments-extended-internal-attlist"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-extended/external-system",
        basis: Basis::Measured {
            probes: &["doctype-b2a-comments-extended-external-system"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-extended/external-public",
        basis: Basis::Measured {
            probes: &["doctype-b3-comments-extended-external-public"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-ids/internal-entity",
        basis: Basis::Measured {
            probes: &["doctype-closure-comments-ids-internal-entity"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-ids/internal-attlist",
        basis: Basis::Measured { probes: &["doctype-b2a-comments-ids-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-ids/external-system",
        basis: Basis::Measured { probes: &["doctype-b2a-comments-ids-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-ids/external-public",
        basis: Basis::Measured { probes: &["doctype-b3-comments-ids-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "people/internal-entity",
        basis: Basis::Measured { probes: &["doctype-closure-people-internal-entity"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "people/internal-attlist",
        basis: Basis::Measured { probes: &["doctype-b2a-people-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "people/external-system",
        basis: Basis::Measured { probes: &["doctype-b2a-people-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "people/external-public",
        basis: Basis::Measured { probes: &["doctype-b3-people-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-data/internal-entity",
        basis: Basis::Measured {
            probes: &["doctype-closure-diagram-data-internal-entity"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-data/internal-attlist",
        basis: Basis::Measured { probes: &["doctype-b2b-diagram-data-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-data/external-system",
        basis: Basis::Measured { probes: &["doctype-b2b-diagram-data-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-data/external-public",
        basis: Basis::Measured { probes: &["doctype-b3-diagram-data-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "label-info/internal-entity",
        basis: Basis::Measured {
            probes: &["doctype-closure-label-info-internal-entity"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2")
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "label-info/internal-attlist",
        basis: Basis::Measured { probes: &["doctype-b2a-label-info-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "label-info/external-system",
        basis: Basis::Measured { probes: &["doctype-b2a-label-info-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "label-info/external-public",
        basis: Basis::Spec { citation: "OPC §9.1.2 (prohibits DTD in XML parts)", tolerated_probes: &["doctype-b3-label-info-external-public"] },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "web-extension/internal-entity",
        basis: Basis::Measured {
            probes: &["doctype-closure-web-extension-internal-entity"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "web-extension/internal-attlist",
        basis: Basis::Measured {
            probes: &["doctype-b2a-web-extension-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2")
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "web-extension/external-system",
        basis: Basis::Measured { probes: &["doctype-b2a-web-extension-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "web-extension/external-public",
        basis: Basis::Spec { citation: "OPC §9.1.2 (prohibits DTD in XML parts)", tolerated_probes: &["doctype-b3-web-extension-external-public"] },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-layout/internal-entity",
        basis: Basis::Spec {
            citation: "OPC §9.1.2 (prohibits DTD in XML parts)",
            tolerated_probes: &["doctype-closure-diagram-layout-internal-entity"],
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-layout/internal-attlist",
        basis: Basis::Spec {
            citation: "OPC §9.1.2 (prohibits DTD in XML parts)",
            tolerated_probes: &["doctype-forms-diagram-layout-internal-attlist"],
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-layout/external-system",
        basis: Basis::Spec {
            citation: "OPC §9.1.2 (prohibits DTD in XML parts)", tolerated_probes: &["doctype-b2b-diagram-layout-external-system"]
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-layout/external-public",
        basis: Basis::Interim { owes: "#7735", added: "2026-11-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-colors/internal-entity",
        basis: Basis::Spec {
            citation: "OPC §9.1.2 (prohibits DTD in XML parts)",
            tolerated_probes: &["doctype-closure-diagram-colors-internal-entity"],
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-colors/internal-attlist",
        basis: Basis::Spec {
            citation: "OPC §9.1.2 (prohibits DTD in XML parts)",
            tolerated_probes: &["doctype-forms-diagram-colors-internal-attlist"],
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-colors/external-system",
        basis: Basis::Spec {
            citation: "OPC §9.1.2 (prohibits DTD in XML parts)", tolerated_probes: &["doctype-b2b-diagram-colors-external-system"]
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-colors/external-public",
        basis: Basis::Interim { owes: "#7735", added: "2026-11-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-quickstyle/internal-entity",
        basis: Basis::Spec {
            citation: "OPC §9.1.2 (prohibits DTD in XML parts)",
            tolerated_probes: &["doctype-closure-diagram-quickstyle-internal-entity"],
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-quickstyle/internal-attlist",
        basis: Basis::Spec {
            citation: "OPC §9.1.2 (prohibits DTD in XML parts)",
            tolerated_probes: &["doctype-forms-diagram-quickstyle-internal-attlist"],
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-quickstyle/external-system",
        basis: Basis::Spec {
            citation: "OPC §9.1.2 (prohibits DTD in XML parts)",
            tolerated_probes: &["doctype-b2b-diagram-quickstyle-external-system"],
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-quickstyle/external-public",
        basis: Basis::Interim { owes: "#7735", added: "2026-11-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "xhtml-altchunk/internal-entity",
        basis: Basis::Interim { owes: "#7735", added: "2026-11-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "xhtml-altchunk/internal-attlist",
        basis: Basis::Interim { owes: "#7735", added: "2026-11-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "xhtml-altchunk/external-system",
        basis: Basis::Interim { owes: "#7735", added: "2026-11-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "xhtml-altchunk/external-public",
        basis: Basis::Spec {
            citation: "OPC §9.1.2 (prohibits DTD in XML parts)",
            tolerated_probes: &["doctype-closure-xhtml-altchunk-external-public"],
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "package-rels/internal-entity",
        basis: Basis::Measured { probes: &["doctype-iso-package-rels-internal-entity"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "package-rels/internal-attlist",
        basis: Basis::Measured { probes: &["doctype-iso-package-rels-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "package-rels/external-system",
        basis: Basis::Measured { probes: &["doctype-b2a-package-rels-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "package-rels/external-public",
        basis: Basis::Measured { probes: &["doctype-b3-package-rels-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document-rels/internal-entity",
        basis: Basis::Measured {
            probes: &["doctype-iso-main-document-rels-internal-entity"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document-rels/internal-attlist",
        basis: Basis::Interim { owes: "#7735", added: "2026-11-30", spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document-rels/external-system",
        basis: Basis::Measured {
            probes: &["doctype-b2a-main-document-rels-external-system"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document-rels/external-public",
        basis: Basis::Measured {
            probes: &["doctype-b3-main-document-rels-external-public"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "chart-rels/internal-entity",
        basis: Basis::Measured { probes: &["doctype-iso-chart-rels-internal-entity"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "chart-rels/internal-attlist",
        basis: Basis::Measured { probes: &["doctype-iso-chart-rels-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "chart-rels/external-system",
        basis: Basis::Measured { probes: &["doctype-b2a-chart-rels-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "chart-rels/external-public",
        basis: Basis::Measured { probes: &["doctype-b3-chart-rels-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "custom-xml-item-rels/internal-entity",
        basis: Basis::Measured {
            probes: &["doctype-iso-custom-xml-item-rels-internal-entity"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "custom-xml-item-rels/internal-attlist",
        basis: Basis::Measured {
            probes: &["doctype-iso-custom-xml-item-rels-internal-attlist"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "custom-xml-item-rels/external-system",
        basis: Basis::Measured {
            probes: &["doctype-b2a-custom-xml-item-rels-external-system"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "custom-xml-item-rels/external-public",
        basis: Basis::Measured {
            probes: &["doctype-b3-custom-xml-item-rels-external-public"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "header-rels/internal-entity",
        basis: Basis::Measured {
            probes: &["doctype-closure-header-rels-internal-entity"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "header-rels/internal-attlist",
        basis: Basis::Measured { probes: &["doctype-b2a-header-rels-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "header-rels/external-system",
        basis: Basis::Measured { probes: &["doctype-b2a-header-rels-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "header-rels/external-public",
        basis: Basis::Measured { probes: &["doctype-b3-header-rels-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footer-rels/internal-entity",
        basis: Basis::Measured {
            probes: &["doctype-closure-footer-rels-internal-entity"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footer-rels/internal-attlist",
        basis: Basis::Measured { probes: &["doctype-b2a-footer-rels-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footer-rels/external-system",
        basis: Basis::Measured { probes: &["doctype-b2a-footer-rels-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footer-rels/external-public",
        basis: Basis::Measured { probes: &["doctype-b3-footer-rels-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "endnotes-rels/internal-entity",
        basis: Basis::Measured {
            probes: &["doctype-closure-endnotes-rels-internal-entity"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "endnotes-rels/internal-attlist",
        basis: Basis::Measured {
            probes: &["doctype-b2a-endnotes-rels-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2")
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "endnotes-rels/external-system",
        basis: Basis::Measured { probes: &["doctype-b2a-endnotes-rels-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "endnotes-rels/external-public",
        basis: Basis::Measured { probes: &["doctype-b3-endnotes-rels-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-rels/internal-entity",
        basis: Basis::Measured {
            probes: &["doctype-closure-comments-rels-internal-entity"],
            isolation: Isolation::OneFactor,
            spec: Some("OPC §9.1.2"),
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-rels/internal-attlist",
        basis: Basis::Measured {
            probes: &["doctype-b2a-comments-rels-internal-attlist"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2")
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-rels/external-system",
        basis: Basis::Measured { probes: &["doctype-b2a-comments-rels-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "comments-rels/external-public",
        basis: Basis::Measured { probes: &["doctype-b3-comments-rels-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footnotes-rels/internal-entity",
        basis: Basis::Spec {
            citation: "OPC §9.1.2 (prohibits DTD in XML parts)", tolerated_probes: &["doctype-iso-footnotes-rels-internal-entity"]
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footnotes-rels/internal-attlist",
        basis: Basis::Spec {
            citation: "OPC §9.1.2 (prohibits DTD in XML parts)",
            tolerated_probes: &["doctype-iso-footnotes-rels-internal-attlist"],
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footnotes-rels/external-system",
        basis: Basis::Measured {
            probes: &["doctype-b2a-footnotes-rels-external-system"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2")
        },
    },
    ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "footnotes-rels/external-public",
        basis: Basis::Measured { probes: &["doctype-b3-footnotes-rels-external-public"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    },
];

const LEGACY_DEBT: &[LegacyDebtEntry] = &[
    LegacyDebtEntry {
        rule: "REL-REF-MISSING",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::ErrorOnInferred,
        reason: "audit §4A #1: Error/Inferred (I4 violation); PR3 measure or downgrade",
    },
    LegacyDebtEntry {
        rule: "STRUCT-TC-NO-P",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::ErrorOnInferred,
        reason: "audit §4A #2: Error/Inferred (I4 violation; web probe 23-tc-no-p tolerated); PR3 measure desktop or downgrade",
    },
    LegacyDebtEntry {
        rule: "XML-MALFORMED",
        variant: "reachable",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::ErrorOnInferred,
        reason: "audit §4A #3: reachable non-main malformed part Error/Inferred (I4 violation); PR3 measure or downgrade",
    },
    LegacyDebtEntry {
        rule: "MATH-PLACEMENT",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::ErrorOnSpec,
        reason: "audit §4A #4: Error/MsDocumented Batch-b6-probed branches; PR2 backfill Batch b6 to Measured",
    },
    LegacyDebtEntry {
        rule: "MATH-PLACEMENT",
        variant: "prohibited-parent",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::ErrorOnSpec,
        reason: "audit §4A #5: Error/MsDocumented unprobed prohibited-parent branches; PR3 measure or downgrade",
    },
    LegacyDebtEntry {
        rule: "COMMENT-RANGE-COUNT",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::ErrorOnSpec,
        reason: "audit §4A #6: Error/MsDocumented with no probe; PR3 measure or downgrade",
    },
    LegacyDebtEntry {
        rule: "CT-MISMATCH",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::ErrorOnSpec,
        reason: "audit §4A #7: Error/MsDocumented on 15 unprobed FIXED_REL_CONTENT_TYPES rows; PR3 measure or downgrade",
    },
    LegacyDebtEntry {
        rule: "NOTE-DUP",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::ErrorOnSpec,
        reason: "audit §4A #8: Error/MsDocumented with no probe; PR3 measure or downgrade",
    },
    LegacyDebtEntry {
        rule: "CUSTOMXML-SCHEMA",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::ErrorOnSpec,
        reason: "audit §4A #9: Error/MsDocumented with no probe; PR3 measure or downgrade",
    },
    LegacyDebtEntry {
        rule: "CT-DUP-DEFAULT",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::ErrorOnSpec,
        reason: "audit §4A #10: reclassified from ByConstruction to MsDocumented (OPC §7.2.3.2.1); PR3 measure or downgrade",
    },
    LegacyDebtEntry {
        rule: "CT-DUP-OVERRIDE",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::ErrorOnSpec,
        reason: "audit §4A #11: reclassified from ByConstruction to MsDocumented (OPC §7.2.3.2.1); PR3 measure or downgrade",
    },
    LegacyDebtEntry {
        rule: "STRUCT-END-P",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::MissingObservedRecord,
        reason: "audit §4A #12: Error/Observed missing EVIDENCE.md record (fixture 32/33); PR2 backfill",
    },
    LegacyDebtEntry {
        rule: "MOVE-RANGE-COUNT",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::MissingObservedRecord,
        reason: "audit §4A #13: Error/Observed missing EVIDENCE.md record (Batch b6 + Batch Mac-2); PR2 backfill",
    },
    LegacyDebtEntry {
        rule: "NOTE-PR-LISTING",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::MissingObservedRecord,
        reason: "audit §4A #14: Error/Observed missing EVIDENCE.md record (Batch b6 + Batch Mac-2); PR2 backfill",
    },
    LegacyDebtEntry {
        rule: "HEADERSOURCE-PRESENT",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::MissingObservedRecord,
        reason: "audit §4A #15: Error/Observed missing EVIDENCE.md record (Batch b6); PR2 backfill",
    },
    LegacyDebtEntry {
        rule: "CONTENTPART-TYPE",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::MissingObservedRecord,
        reason: "audit §4A #16: Error/Observed missing EVIDENCE.md record (Batch b6); PR2 backfill",
    },
    LegacyDebtEntry {
        rule: "PROP-DUP-NAME",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::MissingObservedRecord,
        reason: "audit §4A #17: Error/Observed missing EVIDENCE.md record (Batch 5); PR2 backfill",
    },
    LegacyDebtEntry {
        rule: "MEDIA-MAGIC",
        variant: "unprobed-error",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::ErrorOnInferred,
        reason: "audit §4A #18: unprobed non-PNG expected kinds / alternate codec errors split from PNG probe; PR3 measure or downgrade",
    },
    LegacyDebtEntry {
        rule: "STYLE-DUP-ID",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::MissingObservedRecord,
        reason: "audit §4B W1: Warning/Observed missing EVIDENCE.md record (Batch 5); PR2 backfill",
    },
    LegacyDebtEntry {
        rule: "STYLE-DUP-NAME",
        variant: "default",
        tracking_issue: "#8079",
        added: "2026-11-30",
        kind: LegacyDebtKind::MissingObservedRecord,
        reason: "audit §4B W2: Warning/Observed missing EVIDENCE.md record (Batch 5); PR2 backfill",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "unmeasured",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "open-set DOCTYPE fallback keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "label-info/external-public",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "measured-tolerated DOCTYPE cell keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "web-extension/external-public",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "measured-tolerated DOCTYPE cell keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-layout/internal-entity",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "measured-tolerated DOCTYPE cell keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-layout/internal-attlist",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "measured-tolerated DOCTYPE cell keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-layout/external-system",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "measured-tolerated DOCTYPE cell keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-layout/external-public",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured DOCTYPE matrix cell keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-colors/internal-entity",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "measured-tolerated DOCTYPE cell keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-colors/internal-attlist",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "measured-tolerated DOCTYPE cell keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-colors/external-system",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "measured-tolerated DOCTYPE cell keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-colors/external-public",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured DOCTYPE matrix cell keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-quickstyle/internal-entity",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "measured-tolerated DOCTYPE cell keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-quickstyle/internal-attlist",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "measured-tolerated DOCTYPE cell keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-quickstyle/external-system",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "measured-tolerated DOCTYPE cell keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "diagram-quickstyle/external-public",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured DOCTYPE matrix cell keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "xhtml-altchunk/internal-entity",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured DOCTYPE matrix cell keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "xhtml-altchunk/internal-attlist",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured DOCTYPE matrix cell keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "xhtml-altchunk/external-system",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured DOCTYPE matrix cell keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "xhtml-altchunk/external-public",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "measured-tolerated DOCTYPE cell keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document-rels/internal-attlist",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "unmeasured DOCTYPE matrix cell keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "footnotes-rels/internal-entity",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "measured-tolerated DOCTYPE cell keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
    LegacyDebtEntry {
        rule: "XML-DOCTYPE",
        variant: "footnotes-rels/internal-attlist",
        tracking_issue: "#7735",
        added: "2026-11-30",
        kind: LegacyDebtKind::DoctypeByConstructionWarning,
        reason: "measured-tolerated DOCTYPE cell keeps Warning/ByConstruction stamp in PR1 pending #7735",
    },
];

#[test]
fn live_tree_evidence_grades_satisfy_all_invariants() {
    let grades = collect_live_grades();
    let registry: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let violations = check_grades(&grades, PROVENANCE, &registry, EVIDENCE_MD, LEGACY_DEBT, LIVE_POLICY, root);
    assert!(violations.is_empty(), "live-tree evidence-grading violations ({}):\n{}", violations.len(), format_violations(&violations));
    assert_eq!(PROVENANCE.len(), 208);
    assert_eq!(LEGACY_DEBT.len(), LEGACY_DEBT_ERROR_CAP + LEGACY_DEBT_COMPANION_CAP);
}

#[test]
fn live_tree_excludes_historical_dtd_attlist_from_measured() {
    // Verify dtd-attlist.docx is recorded in evidence.json with Control::NotApplicable and
    // rejected if any provenance entry tries to claim it as Measured.
    let registry: EvidenceRegistry = serde_json::from_str(EVIDENCE_JSON).expect("valid corpus/evidence.json");
    let rec = registry
        .records
        .iter()
        .find(|r| r.id == "doctype-historical-dtd-attlist-excluded")
        .expect("historical dtd-attlist.docx exclusion must be recorded");
    assert_eq!(rec.control, Control::NotApplicable);
    let grades = [GradeEntry {
        rule: "XML-DOCTYPE".into(),
        variant: "main-document-rels/internal-attlist".into(),
        severity: Severity::Error,
        evidence: Evidence::Observed,
    }];
    let prov = [ProvenanceEntry {
        rule: "XML-DOCTYPE",
        variant: "main-document-rels/internal-attlist",
        basis: Basis::Measured { probes: &["doctype-historical-dtd-attlist-excluded"], isolation: Isolation::OneFactor, spec: Some("OPC §9.1.2") },
    }];
    let vs = check_grades(&grades, &prov, &registry, EVIDENCE_MD, &[], default_policy(), Path::new(env!("CARGO_MANIFEST_DIR")));
    assert!(vs.iter().any(|v| v.invariant == "I1b-NOT-JUDGEABLE"), "{vs:?}");
}
